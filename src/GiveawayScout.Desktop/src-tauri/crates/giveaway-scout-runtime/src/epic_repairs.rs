//! Repair already delivered pairs separately from discovery. Only the normal
//! selected-country check is ever passed to the source ingestion pipeline.
use std::time::{Duration, Instant};

use giveaway_scout_core::{AppSettings, Database, GiveawayItem, GiveawaySource, StorageError};
use time::OffsetDateTime;

use crate::{Runtime, SourceFetcher};

pub(super) struct HistoryEvidence {
    links: Vec<(String, Option<String>)>,
    periods: Vec<GiveawayItem>,
}

impl HistoryEvidence {
    pub(super) fn cache_links(&self, db: &Database) -> Result<(), StorageError> {
        for (original, product) in &self.links {
            if let Some(product) = product {
                db.cache_epic_product_link(original, product)?;
            } else {
                db.postpone_epic_link(original)?;
            }
        }
        Ok(())
    }

    pub(super) fn reconcile(self, db: &Database) -> Result<usize, StorageError> {
        db.reconcile_epic_history(&self.periods)
    }
}

impl Runtime {
    pub(super) async fn epic_history_evidence(
        &self,
        fetcher: &dyn SourceFetcher,
        settings: &AppSettings,
    ) -> Option<HistoryEvidence> {
        let country = settings.epic_games_country.as_deref()?;
        if !self.epic_regions.enabled()
            || !settings.epic_games_store_enabled
            || !settings.epic_games_notifications_enabled
        {
            return None;
        }
        let urls = {
            let mut next = self.next_history_lookup.lock().ok()?;
            if next.is_some_and(|at| at > Instant::now()) {
                return None;
            }
            let db = self.database.lock().ok()?;
            let urls = db.epic_history_lookup().ok()??;
            *next = Some(Instant::now() + Duration::from_secs(15 * 60));
            urls
        };
        self.epic_regions.prepare_links(&urls).await;
        let links = urls
            .into_iter()
            .filter(|url| !self.epic_regions.external(url))
            .map(|original| {
                let product = self.epic_regions.product_url(&original);
                (original, product)
            })
            .collect();

        // One public promotion feed, never a second regional WebView. A failed
        // request must not affect source status, local catalog or delivery.
        let reference = if country == "US" { "RO" } else { "US" };
        let periods = tokio::time::timeout(
            Duration::from_secs(8),
            fetcher.check(GiveawaySource::EpicGamesStore, Some(reference.to_owned())),
        )
        .await
        .ok()
        .filter(|feed| feed.failures.is_empty())
        .map(|feed| feed.items)
        .unwrap_or_default();
        Some(HistoryEvidence { links, periods })
    }

    pub(super) fn next_epic_retry(&self, now: Instant) -> Option<Instant> {
        if !self.epic_regions.enabled() {
            return None;
        }
        let due = self.database.lock().ok()?.next_epic_link_retry().ok()??;
        let seconds = due
            .saturating_sub(OffsetDateTime::now_utc().unix_timestamp())
            .clamp(0, 900);
        Some(now + Duration::from_secs(seconds as u64))
    }

    pub(super) async fn retry_epic_links(&self) -> Vec<String> {
        let urls = self
            .database
            .lock()
            .ok()
            .filter(|db| {
                db.settings()
                    .is_ok_and(|s| s.epic_games_notifications_enabled)
            })
            .and_then(|db| db.due_epic_links().ok())
            .unwrap_or_default();
        self.epic_regions.prepare_links(&urls).await;
        urls
    }

    pub(super) fn apply_epic_retry(&self, urls: &[String]) -> Result<bool, String> {
        let db = self
            .database
            .lock()
            .map_err(|_| "database lock is unavailable")?;
        // A reset, country change, source toggle or successful feed poll may
        // have invalidated some of these waits while the requests were in flight.
        if !db
            .settings()
            .map_err(|e| e.to_string())?
            .epic_games_notifications_enabled
        {
            return Ok(false);
        }
        let due = db.due_epic_links().map_err(|e| e.to_string())?;
        let mut request = false;
        let mut released = Vec::new();
        let mut changed = false;
        for original in urls.iter().filter(|url| due.contains(url)) {
            if let Some(product) = self.epic_regions.product_url(original) {
                request |= db
                    .resolve_epic_link(original, &product)
                    .map_err(|e| e.to_string())?;
                changed = true;
            } else if self.epic_regions.external(original) {
                changed = true;
                released.extend(
                    db.finish_external_epic_link(original)
                        .map_err(|e| e.to_string())?,
                );
            } else {
                db.postpone_epic_link(original).map_err(|e| e.to_string())?;
            }
        }
        drop(db);
        if changed {
            self.emit(crate::RuntimeEvent::HistoryChanged);
        }
        if !released.is_empty() {
            let (_, error) = self.deliver_pending(|record| released.contains(&record.id));
            if self.dependencies.fail_on_delivery_error
                && let Some(error) = error
            {
                return Err(error);
            }
        }
        Ok(request)
    }
}
