use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use giveaway_scout_core::{
    GiveawaySource, SourceCheckResult, SourceFailure, SourceFailureReason,
    storage::EpicProductStatus,
};
use tokio::{
    sync::{OnceCell, Semaphore},
    task::JoinSet,
};

use crate::epic_regions::{
    EpicRegionLookup, ResolvedLink, Restrictions, canonical_epic_product_url,
    requires_link_resolution,
};

const MAX_CACHE_ENTRIES: usize = 512;
pub(super) const MAX_BATCH_URLS: usize = 64;
const CHECK_BUDGET: Duration = Duration::from_secs(5);
const KNOWN_LIFETIME: Duration = Duration::from_secs(60 * 60);
const UNKNOWN_LIFETIME: Duration = Duration::from_secs(60);

struct CacheEntry<T> {
    started: Instant,
    value: Arc<OnceCell<Option<T>>>,
}

impl<T> CacheEntry<T> {
    fn fresh(&self) -> bool {
        let lifetime = if self.value.get().is_some_and(Option::is_none) {
            UNKNOWN_LIFETIME
        } else {
            KNOWN_LIFETIME
        };
        self.started.elapsed() < lifetime
    }
}

struct Cache<T>(Mutex<HashMap<String, CacheEntry<T>>>);

impl<T: Clone> Cache<T> {
    fn new() -> Self {
        Self(Mutex::new(HashMap::new()))
    }

    fn cell(&self, key: &str) -> Arc<OnceCell<Option<T>>> {
        let mut entries = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(entry) = entries.get(key).filter(|entry| entry.fresh()) {
            return entry.value.clone();
        }
        entries.retain(|_, entry| entry.fresh());
        if entries.len() >= MAX_CACHE_ENTRIES
            && let Some(oldest) = entries.iter().min_by_key(|(_, entry)| entry.started)
        {
            let key = oldest.0.clone();
            entries.remove(&key);
        }
        let value = Arc::new(OnceCell::new());
        entries.insert(
            key.to_owned(),
            CacheEntry {
                started: Instant::now(),
                value: value.clone(),
            },
        );
        value
    }

    fn get(&self, key: &str) -> Option<T> {
        self.0
            .lock()
            .ok()?
            .get(key)
            .filter(|entry| entry.fresh())?
            .value
            .get()?
            .clone()
    }

    // Drop results for cells evicted or cleared while the browser was running.
    fn refresh(&self, key: &str, cell: &Arc<OnceCell<Option<T>>>, value: T) {
        let mut entries = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(entry) = entries.get_mut(key)
            && Arc::ptr_eq(&entry.value, cell)
        {
            entry.value = Arc::new(OnceCell::from(Some(value)));
            entry.started = Instant::now();
        }
    }

    fn clear(&self) {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }
}

pub(crate) struct EpicRegionChecks {
    lookup: Option<Arc<dyn EpicRegionLookup>>,
    links: Cache<ResolvedLink>,
    restrictions: Cache<Restrictions>,
    permits: Semaphore,
    region_batch: tokio::sync::Mutex<()>,
}

impl EpicRegionChecks {
    pub(crate) fn new(lookup: Option<Arc<dyn EpicRegionLookup>>) -> Self {
        Self {
            lookup,
            links: Cache::new(),
            restrictions: Cache::new(),
            permits: Semaphore::new(2),
            region_batch: tokio::sync::Mutex::new(()),
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.lookup.is_some()
    }

    pub(super) fn supports_products(&self) -> bool {
        self.lookup
            .as_ref()
            .is_some_and(|lookup| lookup.supports_products())
    }

    /// Prices and promotion periods belong to one country and one run. Only
    /// the country lists may be shared with the existing region filter.
    pub(super) async fn products(
        &self,
        urls: Vec<String>,
        country: &str,
    ) -> (SourceCheckResult, Vec<(String, EpicProductStatus)>) {
        let source = GiveawaySource::EpicGamesStore;
        let mut feed = SourceCheckResult {
            checked_sources: vec![source],
            ..Default::default()
        };
        if urls.is_empty() {
            return (feed, Vec::new());
        }
        let request = async {
            let _guard = self.region_batch.lock().await;
            let lookup = self.lookup.as_ref()?;
            let cells: Vec<_> = urls.iter().map(|url| self.restrictions.cell(url)).collect();
            let checked = lookup.product_offers(&urls, country).await?;
            Some(checked.map(|mut checked| {
                for (url, cell) in urls.iter().zip(cells) {
                    if let Some(rules) = checked.restrictions.remove(url) {
                        if rules.blocks(country) {
                            checked.rejected.insert(url.clone());
                        }
                        self.restrictions.refresh(url, &cell, rules);
                    }
                }
                checked
            }))
        };
        let mut rejected = HashSet::new();
        match tokio::time::timeout(Duration::from_secs(90), request).await {
            Ok(Some(Ok(checked))) => {
                feed.items = checked.items;
                feed.failures.extend(checked.failure);
                rejected = checked.rejected;
            }
            Ok(Some(Err(failure))) => feed.failures.push(failure),
            Ok(None) => feed.failures.push(SourceFailure {
                source,
                reason: SourceFailureReason::EpicCatalogUnavailable,
                message: "Epic product lookup unavailable".into(),
            }),
            Err(_) => feed.failures.push(SourceFailure {
                source,
                reason: SourceFailureReason::Timeout,
                message: "Epic product check timed out".into(),
            }),
        }
        let confirmed: HashSet<_> = feed
            .items
            .iter()
            .filter_map(|item| canonical_epic_product_url(&item.url))
            .collect();
        // A missing price or mapping is inconclusive, even when the regional
        // rules are present. Only settle the URLs actually sent in this run.
        let decisions = urls
            .into_iter()
            .map(|url| {
                let status = if confirmed.contains(&url) {
                    EpicProductStatus::Confirmed
                } else if rejected.contains(&url) {
                    EpicProductStatus::Rejected
                } else {
                    EpicProductStatus::Unavailable
                };
                (url, status)
            })
            .collect();
        (feed, decisions)
    }

    pub(crate) fn clear(&self) {
        self.links.clear();
        self.restrictions.clear();
    }

    pub(crate) fn product_url(&self, original: &str) -> Option<String> {
        canonical_epic_product_url(original).or_else(|| match self.links.get(original)? {
            ResolvedLink::Product(url) => Some(url),
            ResolvedLink::External => None,
        })
    }

    pub(crate) fn unresolved(&self, original: &str) -> bool {
        self.enabled() && requires_link_resolution(original) && self.links.get(original).is_none()
    }

    pub(crate) fn external(&self, original: &str) -> bool {
        matches!(self.links.get(original), Some(ResolvedLink::External))
    }

    pub(crate) fn blocked(&self, original: &str, country: Option<&str>) -> bool {
        country.is_some_and(|country| {
            self.product_url(original)
                .and_then(|url| self.restrictions.get(&url))
                .is_some_and(|rules| rules.blocks(country))
        })
    }

    /// Resolve source links without starting a regional catalog check.
    pub(crate) async fn prepare_links(self: &Arc<Self>, urls: &[String]) {
        self.resolve_links(urls, CHECK_BUDGET).await;
    }

    /// Dropping this batch on timeout or cancellation aborts its tasks and
    /// leaves unfinished entries retryable.
    async fn resolve_links(self: &Arc<Self>, urls: &[String], budget: Duration) {
        let Some(lookup) = &self.lookup else { return };
        let mut seen = HashSet::new();
        let mut tasks = JoinSet::new();
        for original in urls
            .iter()
            .filter(|url| requires_link_resolution(url) && seen.insert(url.as_str()))
            .take(MAX_BATCH_URLS)
        {
            let checks = self.clone();
            let lookup = lookup.clone();
            let cell = self.links.cell(original);
            let original = original.clone();
            tasks.spawn(async move {
                cell.get_or_init(|| async {
                    let _permit = checks.permits.acquire().await.ok()?;
                    ResolvedLink::from_url(&lookup.resolve(&original).await?)
                })
                .await;
            });
        }
        let _ = tokio::time::timeout(budget, async { while tasks.join_next().await.is_some() {} })
            .await;
    }

    pub(crate) async fn prepare(self: &Arc<Self>, urls: Vec<String>, timeout_seconds: u32) {
        let Some(lookup) = &self.lookup else { return };
        let budget = CHECK_BUDGET.min(Duration::from_secs(u64::from(timeout_seconds)));
        self.resolve_links(&urls, budget).await;

        // Only one browser per batch of distinct known product pages. Cache
        // sharing also deduplicates parallel GamerPower and Givee Club checks.
        let mut products = HashSet::new();
        for product in urls.iter().filter_map(|url| self.product_url(url)) {
            products.insert(product);
            if products.len() == MAX_BATCH_URLS {
                break;
            }
        }
        if products.is_empty() {
            return;
        }
        let _ = tokio::time::timeout(Duration::from_secs(62), async {
            let _guard = self.region_batch.lock().await;
            let pending: Vec<_> = products
                .into_iter()
                .filter_map(|url| {
                    let cell = self.restrictions.cell(&url);
                    cell.get().is_none().then_some((url, cell))
                })
                .collect();
            if pending.is_empty() {
                return;
            }
            let keys: Vec<_> = pending.iter().map(|(url, _)| url.clone()).collect();
            let Some(mut found) = lookup.product_regions(&keys).await else {
                return;
            };
            for (url, cell) in pending {
                let _ = cell.set(found.remove(&url));
            }
        })
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::epic_regions::RegionFuture;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const GIVEE: &str = "https://givee.club/event/1551";
    const GAMER_POWER: &str = "https://www.gamerpower.com/open/demonic-mahjong-epic-games-giveaway";
    const PRODUCT: &str = "https://store.epicgames.com/p/demonic-mahjong-b2778d";
    const EXTERNAL: &str = "https://givee.club/ru/event/2000";
    const FAILED: &str = "https://givee.club/event/2001";
    const AMBIGUOUS: &str = "https://www.gamerpower.com/open/ambiguous-giveaway";

    #[derive(Default)]
    struct Lookup(AtomicUsize);

    impl EpicRegionLookup for Lookup {
        fn resolve<'a>(&'a self, original: &'a str) -> RegionFuture<'a, String> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                match original {
                    GIVEE | GAMER_POWER => Some(format!("{PRODUCT}?tracking=1")),
                    EXTERNAL => Some("https://publisher.example/claim".into()),
                    AMBIGUOUS => Some("https://store.epicgames.com/free-games".into()),
                    FAILED => None,
                    _ => panic!("unexpected lookup for {original}"),
                }
            })
        }

        fn product_regions<'a>(
            &'a self,
            _: &'a [String],
        ) -> RegionFuture<'a, HashMap<String, Restrictions>> {
            panic!("resolving links should not open the catalog")
        }
    }

    #[tokio::test]
    async fn link_only_checks_distinguish_unknown_from_external_and_share_the_cache() {
        let lookup = Arc::new(Lookup::default());
        let checks = Arc::new(EpicRegionChecks::new(Some(lookup.clone())));
        assert!(!EpicRegionChecks::new(None).unresolved(GIVEE));
        assert!(!checks.unresolved(PRODUCT));
        assert!(!checks.unresolved("https://publisher.example/claim"));
        assert!(checks.unresolved(GIVEE));
        assert!(checks.unresolved(GAMER_POWER));
        let urls = [
            GIVEE,
            GAMER_POWER,
            GIVEE,
            EXTERNAL,
            FAILED,
            AMBIGUOUS,
            PRODUCT,
        ]
        .map(str::to_owned);
        checks.prepare_links(&urls).await;
        checks.prepare_links(&urls).await;
        assert_eq!(lookup.0.load(Ordering::SeqCst), 5);
        for original in [GIVEE, GAMER_POWER, PRODUCT] {
            assert!(!checks.unresolved(original));
            assert_eq!(checks.product_url(original).as_deref(), Some(PRODUCT));
        }
        assert!(!checks.unresolved(EXTERNAL));
        assert!(checks.product_url(EXTERNAL).is_none());
        for original in [FAILED, AMBIGUOUS] {
            assert!(checks.unresolved(original));
            assert!(checks.product_url(original).is_none());
        }
        checks.clear();
        assert!(checks.unresolved(GIVEE));
        checks.prepare_links(&[GIVEE.to_owned()]).await;
        assert_eq!(lookup.0.load(Ordering::SeqCst), 6);
    }
}
