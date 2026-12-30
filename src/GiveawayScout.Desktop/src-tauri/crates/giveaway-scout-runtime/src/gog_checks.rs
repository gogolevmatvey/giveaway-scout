//! Coalesce store evidence outside SQLite transactions. Network failures are
//! advisory and cannot turn a successful aggregator poll into a failed one.
use futures_util::{StreamExt, stream};
use giveaway_scout_core::{
    AppSettings, Database, GiveawaySource, SourceCheckResult, StorageError,
    storage::{GogOffer, GogRetry, is_gog_listing},
};
use std::{
    sync::{Arc, atomic::AtomicUsize},
    time::{Duration, Instant},
};

use crate::{Runtime, RuntimeEvent, gog_fetch::GogLookup, url_batch::UrlBatch};

#[derive(Default)]
pub(super) struct Evidence {
    links: Vec<(String, Option<String>)>,
    active: Option<GogOffer>,
    checked_banner: bool,
    repair: bool,
}

impl Evidence {
    pub(super) fn save(self, db: &Database) -> Result<(), StorageError> {
        if self.checked_banner {
            db.record_gog_checks(&self.links, self.active.as_ref())?;
        }
        if self.repair {
            db.reconcile_gog_history()?;
        }
        Ok(())
    }
}

async fn check(
    lookup: &Arc<dyn GogLookup>,
    urls: Vec<String>,
    banner: bool,
    batch: &UrlBatch,
    shared: &AtomicUsize,
) -> Evidence {
    let mut links = Vec::new();
    let mut active = None;
    let lookup_links = async {
        let requests = stream::iter(urls.clone())
            .map(|url: String| async move {
                let slug = batch.gog_link(&url, shared, || lookup.resolve(&url)).await;
                (url, slug)
            })
            .buffer_unordered(3);
        tokio::pin!(requests);
        while let Some(result) = requests.next().await {
            links.push(result);
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(lookup_links, async {
            if banner {
                active = lookup.active().await;
            }
        });
    })
    .await;
    for url in urls {
        if !links.iter().any(|(key, _)| key == &url) {
            links.push((url, None));
        }
    }
    Evidence {
        links,
        active,
        checked_banner: banner,
        repair: false,
    }
}

impl Runtime {
    pub(super) async fn prepare_gog(
        &self,
        source: GiveawaySource,
        result: &SourceCheckResult,
        settings: &AppSettings,
        batch: &UrlBatch,
        shared: &AtomicUsize,
    ) -> Option<Evidence> {
        let lookup = self.dependencies.gog_lookup.as_ref()?;
        if !settings.gog_notifications_enabled
            || !result.failures.is_empty()
            || !matches!(
                source,
                GiveawaySource::GamerPower | GiveawaySource::GiveeClub
            )
        {
            return None;
        }
        let mut urls = Vec::new();
        let mut banner = false;
        let mut repair = false;
        {
            let mut next = self.next_gog_history.lock().ok()?;
            let db = self.database.lock().ok()?;
            for post in result.items.iter().filter(|post| is_gog_listing(post)) {
                banner = true;
                if urls.len() < 10
                    && !urls.contains(&post.url)
                    && db.gog_lookup_due(&post.url).ok()?
                {
                    urls.push(post.url.clone());
                }
            }
            if settings.givee_club_enabled
                && settings.gamer_power_enabled
                && next.is_none_or(|at| at <= Instant::now())
            {
                for url in db.gog_history_urls().ok()? {
                    if !urls.contains(&url) {
                        urls.push(url);
                    }
                }
                *next = Some(Instant::now() + Duration::from_secs(900));
                repair = true;
            }
        }
        if !banner && !repair {
            return None;
        }
        let check_banner = banner || !urls.is_empty();
        let mut evidence = check(lookup, urls, check_banner, batch, shared).await;
        evidence.repair = repair;
        Some(evidence)
    }

    pub(super) async fn retry_gog(&self) -> Option<(Vec<GogRetry>, Evidence)> {
        let lookup = self.dependencies.gog_lookup.as_ref()?;
        let jobs = self.database.lock().ok()?.due_gog_retries().ok()?;
        if jobs.is_empty() {
            return None;
        }
        let mut urls = jobs
            .iter()
            .flat_map(|job| job.urls.iter().cloned())
            .collect::<Vec<_>>();
        urls.sort();
        urls.dedup();
        let evidence = check(
            lookup,
            urls,
            true,
            &UrlBatch::default(),
            &AtomicUsize::new(0),
        )
        .await;
        Some((jobs, evidence))
    }

    pub(super) fn apply_gog_retries(
        &self,
        jobs: Vec<GogRetry>,
        evidence: Evidence,
    ) -> Result<(), String> {
        let released = {
            let db = self
                .database
                .lock()
                .map_err(|_| "database lock is unavailable")?;
            if !db
                .settings()
                .map_err(|e| e.to_string())?
                .gog_notifications_enabled
            {
                return Ok(());
            }
            let due = db.due_gog_retries().map_err(|e| e.to_string())?;
            let mut jobs = jobs
                .into_iter()
                .filter(|j| due.iter().any(|d| d.id == j.id && d.urls == j.urls))
                .peekable();
            if jobs.peek().is_none() {
                return Ok(());
            }
            evidence.save(&db).map_err(|e| e.to_string())?;
            let mut ids = Vec::new();
            for job in jobs {
                if db.finish_gog_retry(&job.id).map_err(|e| e.to_string())? {
                    ids.push(job.id);
                }
            }
            ids
        };
        let (_, error) = self.deliver_pending(|record| released.contains(&record.id));
        self.emit(RuntimeEvent::HistoryChanged);
        self.emit(RuntimeEvent::MonitorChanged);
        if self.dependencies.fail_on_delivery_error
            && let Some(error) = error
        {
            return Err(error);
        }
        Ok(())
    }
}
