use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use tokio::{
    sync::{OnceCell, Semaphore},
    task::JoinSet,
};

use crate::epic_regions::{EpicRegionLookup, Restrictions, canonical_epic_product_url};

const MAX_CACHE_ENTRIES: usize = 512;
const MAX_BATCH_URLS: usize = 64;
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

    fn clear(&self) {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }
}

pub(crate) struct EpicRegionChecks {
    lookup: Option<Arc<dyn EpicRegionLookup>>,
    links: Cache<String>,
    restrictions: Cache<Restrictions>,
    permits: Semaphore,
}

impl EpicRegionChecks {
    pub(crate) fn new(lookup: Option<Arc<dyn EpicRegionLookup>>) -> Self {
        Self {
            lookup,
            links: Cache::new(),
            restrictions: Cache::new(),
            permits: Semaphore::new(2),
        }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.lookup.is_some()
    }

    pub(crate) fn clear(&self) {
        self.links.clear();
        self.restrictions.clear();
    }

    pub(crate) fn product_url(&self, original: &str) -> Option<String> {
        canonical_epic_product_url(original).or_else(|| self.links.get(original))
    }

    pub(crate) fn blocked(&self, original: &str, country: Option<&str>) -> bool {
        country.is_some_and(|country| {
            self.product_url(original)
                .and_then(|url| self.restrictions.get(&url))
                .is_some_and(|rules| rules.blocks(country))
        })
    }

    /// Fetch evidence before applying a check. Dropping this batch on timeout
    /// or cancellation aborts its tasks and leaves unfinished entries retryable.
    pub(crate) async fn prepare(self: &Arc<Self>, urls: Vec<String>, timeout_seconds: u32) {
        if !self.enabled() {
            return;
        }
        let mut seen = HashSet::new();
        let mut tasks = JoinSet::new();
        for original in urls
            .into_iter()
            .filter(|url| seen.insert(url.clone()))
            .take(MAX_BATCH_URLS)
        {
            let checks = self.clone();
            tasks.spawn(async move { checks.prepare_one(&original).await });
        }
        let budget = CHECK_BUDGET.min(Duration::from_secs(u64::from(timeout_seconds)));
        let _ = tokio::time::timeout(budget, async { while tasks.join_next().await.is_some() {} })
            .await;
    }

    async fn prepare_one(&self, original: &str) {
        let Some(lookup) = &self.lookup else { return };
        let product_url = if let Some(product) = canonical_epic_product_url(original) {
            Some(product)
        } else {
            self.links
                .cell(original)
                .get_or_init(|| async {
                    let _permit = self.permits.acquire().await.ok()?;
                    canonical_epic_product_url(&lookup.resolve(original).await?)
                })
                .await
                .clone()
        };
        if let Some(product_url) = product_url {
            self.restrictions
                .cell(&product_url)
                .get_or_init(|| async {
                    let _permit = self.permits.acquire().await.ok()?;
                    lookup.restrictions(&product_url).await
                })
                .await;
        }
    }
}
