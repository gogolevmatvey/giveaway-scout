use std::{
    collections::HashSet,
    future::Future,
    pin::Pin,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
};

use giveaway_scout_core::{
    GameStore, GiveawayKind, GiveawaySource, OriginResolver, RedirectTransport, SourceCheckResult,
    is_free_steam_keys_redirect, is_gamer_power_redirect,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::sync::{Mutex as AsyncMutex, Notify};

pub(crate) type PageLookup = fn(String) -> Pin<Box<dyn Future<Output = Option<String>> + Send>>;

use crate::{RuntimeEvent, RuntimeObserver, SharedDatabase, url_batch::UrlBatch};

pub type RedirectLookup<'a> =
    Pin<Box<dyn Future<Output = Vec<(String, Result<String, String>)>> + Send + 'a>>;

pub trait RedirectResolver: Send + Sync {
    fn resolve_batch(&self, urls: Vec<String>) -> RedirectLookup<'_>;
}

struct ResolverAdapter<T>(OriginResolver<T>);

impl<T: RedirectTransport> RedirectResolver for ResolverAdapter<T> {
    fn resolve_batch(&self, urls: Vec<String>) -> RedirectLookup<'_> {
        Box::pin(async move {
            self.0
                .resolve_batch(urls)
                .await
                .into_iter()
                .map(|(url, result)| (url, result.map_err(|error| error.to_string())))
                .collect()
        })
    }
}

pub fn resolver_from_transport<T: RedirectTransport + 'static>(
    transport: T,
) -> Arc<dyn RedirectResolver> {
    Arc::new(ResolverAdapter(OriginResolver::with_transport(transport)))
}

struct ProductionResolver(
    OnceLock<Result<OriginResolver, giveaway_scout_core::OriginResolveError>>,
);

impl RedirectResolver for ProductionResolver {
    fn resolve_batch(&self, urls: Vec<String>) -> RedirectLookup<'_> {
        Box::pin(async move {
            match self.0.get_or_init(OriginResolver::new) {
                Ok(resolver) => resolver
                    .resolve_batch(urls)
                    .await
                    .into_iter()
                    .map(|(url, result)| (url, result.map_err(|error| error.to_string())))
                    .collect(),
                Err(error) => urls
                    .into_iter()
                    .map(|url| (url, Err(error.to_string())))
                    .collect(),
            }
        })
    }
}

pub(crate) fn production_resolver() -> Arc<dyn RedirectResolver> {
    Arc::new(ProductionResolver(OnceLock::new()))
}

/// All counters and cancellation generations belong to one profile runtime.
/// A fixture or another profile never shares the production resolver permits.
pub(crate) struct RedirectPipeline {
    database: SharedDatabase,
    resolver: Arc<dyn RedirectResolver>,
    observer: RuntimeObserver,
    generation: AtomicU64,
    background_running: AtomicBool,
    active_feeds: AtomicUsize,
    feed_started: Notify,
    pub(crate) page_lookup: PageLookup,
    page_lock: AsyncMutex<()>,
}

struct FeedGuard<'a>(&'a AtomicUsize);
impl Drop for FeedGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

struct BackgroundGuard<'a>(&'a AtomicBool);
impl Drop for BackgroundGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl RedirectPipeline {
    pub(crate) fn new(
        database: SharedDatabase,
        resolver: Arc<dyn RedirectResolver>,
        observer: RuntimeObserver,
    ) -> Self {
        Self {
            database,
            resolver,
            observer,
            generation: AtomicU64::new(0),
            background_running: AtomicBool::new(false),
            active_feeds: AtomicUsize::new(0),
            feed_started: Notify::new(),
            page_lookup: |slug| Box::pin(async move { super::fanatical_page::lookup(&slug).await }),
            page_lock: AsyncMutex::new(()),
        }
    }

    pub(crate) fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.feed_started.notify_waiters();
    }

    pub(crate) fn enriching_history(&self) -> bool {
        self.background_running.load(Ordering::Acquire)
    }

    pub(crate) async fn prepare_source_check(
        &self,
        result: SourceCheckResult,
    ) -> (SourceCheckResult, u64) {
        self.prepare_source_check_in_batch(result, &UrlBatch::default(), &AtomicUsize::new(0))
            .await
    }

    pub(crate) async fn prepare_source_check_in_batch(
        &self,
        result: SourceCheckResult,
        batch: &UrlBatch,
        shared: &AtomicUsize,
    ) -> (SourceCheckResult, u64) {
        if !result.failures.is_empty() {
            return (result, 0);
        }
        let gamer_power = result.checked_sources.contains(&GiveawaySource::GamerPower);
        let mut seen = HashSet::new();
        let urls: Vec<_> = result
            .items
            .iter()
            .filter(|item| {
                is_free_steam_keys_redirect(&item.url)
                    || (gamer_power
                        && item.source == GiveawaySource::GamerPower
                        && item.kind == GiveawayKind::Giveaway
                        && item.store == GameStore::Steam
                        && is_gamer_power_redirect(&item.url))
            })
            .map(|item| item.url.clone())
            .filter(|url| seen.insert(url.clone()))
            .collect();
        let listings: Vec<_> = result
            .items
            .iter()
            .filter(|item| {
                matches!(
                    item.source,
                    GiveawaySource::FreeSteamKeys | GiveawaySource::GamerPower
                ) && item.kind == GiveawayKind::Giveaway
                    && item.store == GameStore::Steam
            })
            .map(|item| item.url.clone())
            .collect();
        if urls.is_empty() && listings.is_empty() {
            return (result, 0);
        }
        self.active_feeds.fetch_add(1, Ordering::AcqRel);
        self.feed_started.notify_waiters();
        let _active = FeedGuard(&self.active_feeds);
        let generation = self.generation.load(Ordering::Acquire);
        let due: Vec<String> = match self.database.lock() {
            Ok(database) if !steam_enabled(&database) => return (result, 0),
            Ok(database) => urls
                .iter()
                .filter(|url| match database.cached_redirect(url) {
                    Ok(Some(entry)) if entry.url.is_some() => false,
                    Ok(Some(entry)) => retry_due(entry.retry_after_utc.as_deref()),
                    _ => true,
                })
                .cloned()
                .collect(),
            Err(_) => return (result, urls.len() as u64),
        };
        batch
            .redirects(due, shared, |urls| async move {
                let resolved = self.resolver.resolve_batch(urls).await;
                self.store_results(generation, resolved);
            })
            .await;
        // The enabled catalogue verifies its own products. A competing page
        // lookup cannot confirm discovery and may starve the shared WebView.
        let verify_individually = self
            .database
            .lock()
            .ok()
            .and_then(|db| db.settings().ok())
            .is_some_and(|s| {
                s.steam_notifications_enabled && !s.allows_source(GiveawaySource::Fanatical)
            });
        if verify_individually {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(18),
                self.verify_fanatical(&listings, generation, false),
            )
            .await;
        }
        let unresolved = match self.database.lock() {
            Ok(database) => urls.iter().filter(|url| !matches!(database.cached_redirect(url), Ok(Some(entry)) if entry.url.is_some())).count() as u64,
            Err(_) => urls.len() as u64,
        };
        (result, unresolved)
    }

    async fn verify_fanatical(&self, urls: &[String], generation: u64, force: bool) {
        let slugs: HashSet<_> = match self.database.lock() {
            Ok(db) => urls
                .iter()
                .filter_map(|url| db.fanatical_slug(url).ok().flatten())
                .collect(),
            Err(_) => return,
        };
        // Co-launched feeds share the lookup. Never keep a database lock
        // while waiting for the external browser or another source.
        for slug in slugs {
            let _slot = self.page_lock.lock().await;
            if self.generation.load(Ordering::Acquire) != generation {
                return;
            }
            if !force
                && !self
                    .database
                    .lock()
                    .ok()
                    .is_some_and(|db| db.fanatical_lookup_due(&slug).unwrap_or(false))
            {
                continue;
            }
            let page = (self.page_lookup)(slug.clone()).await;
            let Ok(mut db) = self.database.lock() else {
                return;
            };
            if self.generation.load(Ordering::Acquire) != generation {
                return;
            }
            if let Err(e) = db.record_fanatical_page(&slug, page.as_deref()) {
                log::warn!("could not save Fanatical verification: {e}");
            }
        }
    }

    pub(crate) async fn retry_fanatical(&self) -> (Vec<String>, Vec<GiveawaySource>) {
        let generation = self.generation.load(Ordering::Acquire);
        let due = self
            .database
            .lock()
            .ok()
            .filter(|db| steam_enabled(db))
            .and_then(|db| db.due_fanatical_retries().ok())
            .unwrap_or_default();
        let mut urls: Vec<_> = due
            .iter()
            .flat_map(|job| job.urls.iter().cloned())
            .collect();
        urls.sort();
        urls.dedup();
        let unresolved: Vec<_> = match self.database.lock() {
            Ok(db) => urls
                .iter()
                .filter(|url| {
                    (is_free_steam_keys_redirect(url) || is_gamer_power_redirect(url))
                        && db
                            .cached_redirect(url)
                            .ok()
                            .flatten()
                            .is_none_or(|entry| entry.url.is_none())
                })
                .cloned()
                .collect(),
            Err(_) => return Default::default(),
        };
        if !unresolved.is_empty() {
            let results = self.resolver.resolve_batch(unresolved).await;
            self.store_results(generation, results);
        }
        self.verify_fanatical(&urls, generation, true).await;
        let Ok(mut db) = self.database.lock() else {
            return Default::default();
        };
        if self.generation.load(Ordering::Acquire) != generation {
            return Default::default();
        }
        let mut released = vec![];
        let mut checks = vec![];
        for job in due {
            match db.finish_fanatical_retry(&job.id) {
                Ok(Some(target)) => checks.push(target),
                Ok(None) => released.push(job.id),
                Err(e) => log::warn!("could not finish Fanatical retry: {e}"),
            }
        }
        (released, checks)
    }

    pub(crate) async fn enrich_history(&self) {
        if self.active_feeds.load(Ordering::Acquire) > 0
            || self
                .background_running
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return;
        }
        let _background = BackgroundGuard(&self.background_running);
        let feed_started = self.feed_started.notified();
        tokio::pin!(feed_started);
        feed_started.as_mut().enable();
        let generation = self.generation.load(Ordering::Acquire);
        let urls = {
            let Ok(database) = self.database.lock() else {
                return;
            };
            if !steam_enabled(&database) {
                return;
            }
            match database.pending_redirects(2) {
                Ok(urls) => urls
                    .into_iter()
                    .filter(|url| is_free_steam_keys_redirect(url) || is_gamer_power_redirect(url))
                    .collect::<Vec<_>>(),
                Err(error) => {
                    log::warn!("could not load pending origin lookups: {error}");
                    return;
                }
            }
        };
        if urls.is_empty() || self.active_feeds.load(Ordering::Acquire) > 0 {
            return;
        }
        let resolved = tokio::select! {
            biased;
            () = &mut feed_started => return,
            resolved = self.resolver.resolve_batch(urls) => resolved,
        };
        self.store_results(generation, resolved);
    }

    fn store_results(&self, generation: u64, resolved: Vec<(String, Result<String, String>)>) {
        let Ok(mut database) = self.database.lock() else {
            return;
        };
        // Cleanup invalidates before taking this same DB mutex, and again before
        // releasing it. A source commit only makes us wait; it cannot drop URLs.
        if self.generation.load(Ordering::Acquire) != generation || !steam_enabled(&database) {
            return;
        }
        let retry_after = (OffsetDateTime::now_utc() + time::Duration::minutes(15))
            .format(&Rfc3339)
            .ok();
        let mut changed = false;
        for (url, result) in resolved {
            let outcome = match result {
                Ok(destination) => {
                    changed = true;
                    database.apply_resolved_url(&url, &destination)
                }
                Err(error) => {
                    log::debug!("origin lookup deferred for {url}: {error}");
                    database.cache_redirect(&url, None, retry_after.as_deref())
                }
            };
            if let Err(error) = outcome {
                log::warn!("could not save origin lookup: {error}");
            }
        }
        drop(database);
        if changed {
            (self.observer)(RuntimeEvent::HistoryChanged);
        }
    }
}

fn steam_enabled(database: &giveaway_scout_core::Database) -> bool {
    database
        .settings()
        .is_ok_and(|settings| settings.steam_notifications_enabled)
}

pub(crate) fn retry_due(value: Option<&str>) -> bool {
    value
        .and_then(|value| OffsetDateTime::parse(value, &Rfc3339).ok())
        .is_none_or(|deadline| deadline <= OffsetDateTime::now_utc())
}
