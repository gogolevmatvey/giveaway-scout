//! One coordinator launch owns these lookups. Keep GOG's product slugs
//! separate from Steam redirect destinations even for identical source URLs.
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use tokio::sync::{Mutex as AsyncMutex, OnceCell};

type GogLink = Arc<OnceCell<Option<String>>>;

#[derive(Default)]
pub(super) struct UrlBatch {
    gog: Mutex<HashMap<String, GogLink>>,
    redirects: Mutex<HashMap<String, Arc<AsyncMutex<bool>>>>,
}

impl UrlBatch {
    pub(super) async fn gog_link<F: Future<Output = Option<String>>>(
        &self,
        url: &str,
        shared: &AtomicUsize,
        request: impl FnOnce() -> F,
    ) -> Option<String> {
        let link = self
            .gog
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(url.to_owned())
            .or_default()
            .clone();
        let mut started = false;
        let result = link
            .get_or_init(|| {
                started = true;
                request()
            })
            .await;
        if !started {
            shared.fetch_add(1, Ordering::Relaxed);
        }
        result.clone()
    }

    // Keep the resolver's single deadline and permit limits for each group
    // of new URLs. Only wait for peers after releasing all our own claims.
    pub(super) async fn redirects<F: Future<Output = ()>>(
        &self,
        mut urls: Vec<String>,
        shared: &AtomicUsize,
        resolve_and_save: impl Fn(Vec<String>) -> F,
    ) {
        while !urls.is_empty() {
            let mut owners = Vec::new();
            let mut waiting = Vec::new();
            let mut due = Vec::new();
            {
                let mut entries = self.redirects.lock().unwrap_or_else(|e| e.into_inner());
                for url in urls.drain(..) {
                    let cell = entries.entry(url.clone()).or_default();
                    match cell.clone().try_lock_owned() {
                        Ok(done) if *done => {
                            shared.fetch_add(1, Ordering::Relaxed);
                        }
                        Ok(guard) => {
                            owners.push(guard);
                            due.push(url);
                        }
                        Err(_) => waiting.push((url, cell.clone())),
                    }
                }
            }
            if !due.is_empty() {
                resolve_and_save(due).await;
                for mut done in owners {
                    *done = true;
                }
            }
            for (url, cell) in waiting {
                if *cell.lock().await {
                    shared.fetch_add(1, Ordering::Relaxed);
                } else {
                    // A cancelled owner releases its locks without publishing.
                    // Take over just the URLs that this source needs.
                    urls.push(url);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{future::pending, time::Duration};
    use tokio::{sync::Notify, time::timeout};

    #[tokio::test]
    async fn concurrent_gog_links_share_the_result_only_for_this_run() {
        let batch = UrlBatch::default();
        let shared = AtomicUsize::new(0);
        let calls = AtomicUsize::new(0);
        let request = || {
            calls.fetch_add(1, Ordering::Relaxed);
            async {
                tokio::task::yield_now().await;
                Some("memoria".to_owned())
            }
        };
        let (a, b) = tokio::join!(
            batch.gog_link("post", &shared, request),
            batch.gog_link("post", &shared, request),
        );
        assert_eq!(a.as_deref(), Some("memoria"));
        assert_eq!(a, b);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(
            UrlBatch::default().gog_link("post", &shared, request).await,
            a
        );
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert_eq!(shared.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn overlapping_redirect_batches_start_unrelated_urls_without_waiting() {
        let batch = UrlBatch::default();
        let shared = AtomicUsize::new(0);
        let ready = Notify::new();
        let first = batch.redirects(vec!["a".into(), "b".into()], &shared, |urls| {
            assert_eq!(urls, ["a", "b"]);
            ready.notified()
        });
        let second = batch.redirects(vec!["b".into(), "c".into()], &shared, |urls| {
            assert_eq!(urls, ["c"]);
            ready.notify_one();
            async {}
        });
        timeout(Duration::from_secs(2), async {
            tokio::join!(biased; first, second);
        })
        .await
        .unwrap();
        batch
            .redirects(vec!["c".into()], &shared, |_| async {
                panic!("resolved twice")
            })
            .await;
        assert_eq!(shared.load(Ordering::Relaxed), 2);
    }

    #[tokio::test]
    async fn cancellation_releases_redirect_and_gog_waiters() {
        let batch = UrlBatch::default();
        let shared = AtomicUsize::new(0);
        let called = AtomicUsize::new(0);
        let mut next = std::pin::pin!(batch.redirects(vec!["b".into()], &shared, |urls| {
            assert_eq!(urls, ["b"]);
            called.fetch_add(1, Ordering::Relaxed);
            async {}
        }));
        let mut gog =
            std::pin::pin!(batch.gog_link("b", &shared, || async { Some("slug".into()) }));
        {
            let mut first = std::pin::pin!(batch.redirects(
                vec!["a".into(), "b".into()],
                &shared,
                |_| pending()
            ));
            let mut initial = std::pin::pin!(batch.gog_link("b", &shared, pending));
            assert!(futures_util::poll!(&mut first).is_pending());
            assert!(futures_util::poll!(&mut initial).is_pending());
            assert!(futures_util::poll!(&mut next).is_pending());
            assert!(futures_util::poll!(&mut gog).is_pending());
        }
        let (_, slug) = timeout(Duration::from_secs(2), async { tokio::join!(next, gog) })
            .await
            .unwrap();
        assert_eq!(slug.as_deref(), Some("slug"));
        assert_eq!(called.load(Ordering::Relaxed), 1);
        assert_eq!(shared.load(Ordering::Relaxed), 0);
    }
}
