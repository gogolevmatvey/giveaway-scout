//! Coordinate short Steam Store/PICS checks across otherwise independent feeds.
use super::{DeliveryWait, MonitoringOutcome, Runtime, RuntimeEvent, SourceCompletion, steam_pics};
use giveaway_scout_core::{
    AppSettings, Database, GameStore, GiveawayItem, GiveawaySource, HttpPageFetcher,
    SourceCheckResult, SteamCandidate, is_free_steam_keys_redirect, is_gamer_power_redirect,
    steam_offers::{
        PicsPackage, SteamCatalog, SteamStoreResult, candidate_app_id, store_offers_in_batch,
    },
};
use std::{
    collections::HashMap,
    sync::atomic::AtomicUsize,
    time::{Duration, Instant},
};
use time::OffsetDateTime;

pub(super) fn relevant(source: GiveawaySource) -> bool {
    matches!(
        source,
        GiveawaySource::SteamDb | GiveawaySource::FreeSteamKeys | GiveawaySource::GamerPower
    )
}

type PackageEntries = HashMap<(String, u32), (Instant, Option<PicsPackage>)>;

#[derive(Default)]
pub(super) struct PackageCache {
    // Shares a single in-flight lookup for the same package, including simultaneous
    // FSK and GamerPower checks. The lock never guards SQLite or normal source work.
    entries: tokio::sync::Mutex<PackageEntries>,
}
impl PackageCache {
    async fn packages(
        &self,
        http: &HttpPageFetcher,
        country: &str,
        ids: Vec<u32>,
        interval: Duration,
    ) -> HashMap<u32, PicsPackage> {
        let mut entries = self.entries.lock().await;
        let now = OffsetDateTime::now_utc().unix_timestamp();
        entries.retain(|_, (until, p)| {
            *until > Instant::now() && p.as_ref().is_none_or(|p| p.expiry > now)
        });
        let mut result = HashMap::new();
        let mut missing = Vec::new();
        for id in ids {
            match entries.get(&(country.to_owned(), id)) {
                Some((_, Some(p))) => {
                    result.insert(id, p.clone());
                }
                Some((_, None)) => {}
                None => missing.push(id),
            }
        }
        if !missing.is_empty() {
            let mut found = steam_pics::lookup(http, &missing)
                .await
                .unwrap_or_else(|reason| {
                    log::warn!("Steam PICS: {reason}");
                    HashMap::new()
                });
            for id in missing {
                let value = found.remove(&id);
                if let Some(p) = &value {
                    log::debug!(
                        "Steam package {id}, change {}, {} apps",
                        p.change_number,
                        p.appids.len()
                    );
                    result.insert(id, p.clone());
                } else {
                    log::debug!("No complete PICS response for Steam package {id}");
                }
                // A short failure memo coalesces concurrent calls without delaying the next retry.
                let ttl = if value.is_some() {
                    interval
                } else {
                    Duration::from_secs(15)
                };
                if entries.len() >= 512 {
                    entries.clear();
                }
                entries.insert((country.to_owned(), id), (Instant::now() + ttl, value));
            }
        }
        result
    }
}

pub(super) struct SteamBatch {
    pub country: String,
    pub candidates: Vec<SteamCandidate>,
}

fn app_ids(db: &Database, items: &[GiveawayItem]) -> Vec<Option<u32>> {
    items
        .iter()
        .map(|item| {
            if !item.is_dlc || item.store != GameStore::Steam {
                return None;
            }
            let resolved = db
                .cached_redirect(&item.url)
                .ok()
                .flatten()
                .and_then(|r| r.url);
            candidate_app_id(item, resolved.as_deref())
        })
        .collect()
}

fn candidate(
    item: GiveawayItem,
    listing: SteamStoreResult,
    packages: &HashMap<u32, PicsPackage>,
    now: i64,
) -> SteamCandidate {
    let mut entry = SteamCandidate {
        item,
        offer: None,
        start: None,
        game: None,
        package: None,
    };
    match listing {
        SteamStoreResult::Active(offer) => {
            if let Some(p) = packages.get(&offer.package_id)
                && let Some(game) = offer.verify(p, now)
            {
                entry.start = Some(p.start);
                entry.game = Some(game);
                entry.package = Some(p.clone());
            }
            entry.offer = Some(offer);
        }
        SteamStoreResult::Unavailable | SteamStoreResult::Other => entry.game = Some(false),
        SteamStoreResult::Unknown => {}
    }
    entry
}

impl Runtime {
    pub(super) fn apply_steam_retry(
        &self,
        source: GiveawaySource,
        batch: SteamBatch,
        waiting: &DeliveryWait,
    ) -> Result<Option<SourceCompletion>, String> {
        // Storage rechecks the current country, filters and pending discovery
        // before accepting an asynchronous result. Release the DB before delivery.
        let new_items = self
            .database
            .lock()
            .map_err(|_| "database lock is unavailable")?
            .apply_steam_offers(source, &batch.country, &batch.candidates, false)
            .map_err(|e| e.to_string())?;
        self.emit(RuntimeEvent::HistoryChanged);
        if new_items.is_empty() {
            return Ok(None);
        }
        let (delivery, error) = self.deliver_pending(|record| {
            record.store == GameStore::Steam
                && new_items.iter().any(|item| item.url == record.url)
                && record
                    .tracking_key
                    .as_ref()
                    .is_none_or(|key| !waiting.contains_key(key))
        });
        if self.dependencies.fail_on_delivery_error
            && let Some(error) = error
        {
            return Err(error);
        }
        let completed = SourceCompletion {
            source,
            steam_news_catch_up_pending: None,
            outcome: Ok(MonitoringOutcome {
                new_items,
                ..Default::default()
            }),
            delivery,
            unresolved_links: 0,
        };
        self.emit(RuntimeEvent::SourceCompleted(completed.clone()));
        Ok(Some(completed))
    }

    pub(super) async fn prepare_steam(
        &self,
        http: &HttpPageFetcher,
        settings: &AppSettings,
        feed: &mut SourceCheckResult,
        retry: bool,
        catalog: &SteamCatalog,
        saved: &AtomicUsize,
    ) -> Option<SteamBatch> {
        let country = settings.steam_country.as_deref()?;
        if !settings.steam_notifications_enabled || !feed.failures.is_empty() {
            return None;
        }
        let source = *feed.checked_sources.first()?;
        if !relevant(source) || !settings.allows_source(source) {
            return None;
        }
        let cache = self.steam_cache.lock().ok()?.clone();
        let appids = app_ids(&*self.database.lock().ok()?, &feed.items);
        let mut ids = appids.iter().flatten().copied().collect::<Vec<_>>();
        ids.sort_unstable();
        ids.dedup();
        let mut listings = HashMap::new();
        let mut packages = HashMap::new();
        for chunk in ids.chunks(10) {
            match store_offers_in_batch(http, country, chunk, catalog, saved).await {
                Ok(found) => {
                    let mut requested = found
                        .values()
                        .filter_map(|value| match value {
                            SteamStoreResult::Active(o) => Some(o.package_id),
                            _ => None,
                        })
                        .collect::<Vec<_>>();
                    requested.sort_unstable();
                    requested.dedup();
                    if !requested.is_empty() {
                        let ttl = GiveawaySource::ALL
                            .into_iter()
                            .filter(|s| relevant(*s) && settings.allows_source(*s))
                            .map(|s| settings.check_interval_for(s))
                            .min()
                            .unwrap_or(5);
                        packages.extend(
                            cache
                                .packages(
                                    http,
                                    country,
                                    requested,
                                    Duration::from_secs(u64::from(ttl) * 60),
                                )
                                .await,
                        );
                    }
                    listings.extend(found);
                }
                Err(reason) => log::warn!("Steam regional package lookup: {reason}"),
            }
        }
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let mut candidates = Vec::new();
        let all = std::mem::take(&mut feed.items);
        for (item, app) in all.into_iter().zip(appids) {
            let listing = if let Some(app) = app {
                listings
                    .get(&app)
                    .cloned()
                    .unwrap_or(SteamStoreResult::Unknown)
            } else {
                let unresolved = item.is_dlc
                    && item.store == GameStore::Steam
                    && !item.mobile_platforms.is_mobile()
                    && item.kind == giveaway_scout_core::GiveawayKind::Giveaway
                    && (is_free_steam_keys_redirect(&item.url)
                        || is_gamer_power_redirect(&item.url))
                    && self
                        .database
                        .lock()
                        .ok()
                        .and_then(|db| db.cached_redirect(&item.url).ok().flatten())
                        .and_then(|r| r.url)
                        .is_none();
                if unresolved {
                    SteamStoreResult::Unknown
                } else {
                    SteamStoreResult::Other
                }
            };
            if listing == SteamStoreResult::Other && !retry {
                // Non-store key giveaways retain their original source semantics.
                if source != GiveawaySource::SteamDb || !item.is_dlc {
                    feed.items.push(item)
                }
                continue;
            }
            let entry = candidate(item, listing, &packages, now);
            if entry.game.is_none()
                && let Some(offer) = &entry.offer
                && packages.contains_key(&offer.package_id)
            {
                // Never let an inconsistent result prevent a fresh query at the 15 minute retry.
                cache
                    .entries
                    .lock()
                    .await
                    .remove(&(country.to_owned(), offer.package_id));
            }
            candidates.push(entry);
        }
        Some(SteamBatch {
            country: country.into(),
            candidates,
        })
    }

    pub(super) async fn retry_steam(&self) -> Vec<(GiveawaySource, SteamBatch)> {
        let Some((settings, due)) = self
            .database
            .lock()
            .ok()
            .and_then(|db| Some((db.settings().ok()?, db.due_steam_checks().ok()?)))
        else {
            return Vec::new();
        };
        if !settings.steam_notifications_enabled || settings.steam_country.is_none() {
            return Vec::new();
        }
        let Some(fetcher) = self.fetcher.lock().ok().map(|f| f.clone()) else {
            return Vec::new();
        };
        let Some(http) = fetcher.steam_pages() else {
            return Vec::new();
        };
        let mut batches = Vec::new();
        let catalog = SteamCatalog::default();
        let saved = AtomicUsize::default();
        for source in GiveawaySource::ALL
            .into_iter()
            .filter(|s| relevant(*s) && settings.allows_source(*s))
        {
            let items: Vec<_> = due
                .iter()
                .filter(|item| item.source == source)
                .cloned()
                .collect();
            if items.is_empty() {
                continue;
            }
            let (mut feed, _) = self
                .redirects
                .prepare_source_check(SourceCheckResult {
                    items,
                    checked_sources: vec![source],
                    failures: vec![],
                })
                .await;
            if let Some(batch) = self
                .prepare_steam(http, &settings, &mut feed, true, &catalog, &saved)
                .await
            {
                batches.push((source, batch));
            }
        }
        log::debug!("Steam retry shared {} catalog requests", saved.into_inner());
        batches
    }
}
