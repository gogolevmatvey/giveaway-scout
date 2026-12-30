//! Tauri-independent scheduling, ingestion and notification delivery.
mod cleanup;
mod coordinator;
#[cfg(any(windows, target_os = "linux", test))]
mod epic_catalog;
mod epic_products;
mod epic_region_checks;
mod epic_regions;
mod epic_repairs;
mod fanatical_page;
mod gog_checks;
mod gog_fetch;
#[cfg(windows)]
mod isolated_webview;
#[cfg(target_os = "linux")]
#[path = "linux_webview.rs"]
mod isolated_webview;
#[cfg(feature = "fanatical-diagnostics")]
pub use fanatical_page::check as discover_fanatical;
#[cfg(feature = "fanatical-diagnostics")]
pub async fn lookup_fanatical(slug: &str) -> Option<String> {
    fanatical_page::lookup(slug).await
}
pub mod logging;
pub mod operations;
mod redirects;
mod steam_checks;
mod steam_news;
mod steam_pics;
mod url_batch;
pub mod usage_statistics;

/// Re-check at the point of use. Installing a reader does not require restarting
/// Scout or changing the user's source preferences.
pub fn browser_available() -> bool {
    #[cfg(any(windows, target_os = "linux"))]
    return isolated_webview::available();
    #[cfg(not(any(windows, target_os = "linux")))]
    false
}

use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use giveaway_scout_core::{
    AppSettings, Database, DeliveryReport, GameStore, GiveawayKind, HttpPageFetcher,
    MonitoringOutcome, NotificationRecord, PageFetcher, SourceCheckResult, SourceFailure,
    SourceFailureReason, SourceStatus, check_source_in_region,
    dispatch_pending_notifications_with_settings,
    monitoring::{
        FeedCache, FeedUpdate, GamesForFarmCheck, apply_source_feeds_in_batch, check_dlc_feed,
    },
    steam_offers::SteamCatalog,
    steam_store_app_id,
};
use serde::Serialize;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{
    sync::{Notify, mpsc},
    task::JoinHandle,
};

use coordinator::{CheckIssue, Coordinator, PreferredCheck, RunToken};
pub use coordinator::{CheckStartResult, enabled as source_enabled};
use epic_products::{EpicBatch, EpicStep, Weekly};
use epic_region_checks::EpicRegionChecks;
use epic_regions::EpicRegionLookup;
pub use giveaway_scout_core::GiveawaySource;
use operations::DataOperationGate;
use redirects::RedirectPipeline;
pub use redirects::{RedirectLookup, RedirectResolver, resolver_from_transport};

pub type SharedDatabase = Arc<Mutex<Database>>;
pub type NotificationSink =
    Arc<dyn Fn(&NotificationRecord, &AppSettings) -> Result<(), String> + Send + Sync>;
pub type RuntimeObserver = Arc<dyn Fn(RuntimeEvent) + Send + Sync>;
pub type SourceFuture<'a> = Pin<Box<dyn Future<Output = SourceCheckResult> + Send + 'a>>;
pub type FanaticalSource = fn() -> Pin<
    Box<dyn Future<Output = Result<Vec<giveaway_scout_core::GiveawayItem>, SourceFailure>> + Send>,
>;

/// Object-safe boundary used by the native fixture harness and runtime tests.
pub trait SourceFetcher: Send + Sync {
    // Custom sources supply their own parsed lists and must never fall back to live HTTP.
    fn aggregator_http(&self) -> Option<&HttpPageFetcher> {
        None
    }
    // Fixture transports must never reach live Steam servers.
    fn steam_pages(&self) -> Option<&HttpPageFetcher> {
        None
    }
    fn check(&self, source: GiveawaySource, epic_country: Option<String>) -> SourceFuture<'_>;

    fn dlc_feed(&self, _source: GiveawaySource) -> Option<SourceFuture<'_>> {
        None
    }

    fn check_games_for_farm<'a>(&'a self, _pages: &'a mut GamesForFarmCheck) -> SourceFuture<'a> {
        self.check(GiveawaySource::GamesForFarm, None)
    }
}

struct PageFetcherAdapter<F> {
    pages: F,
    http: Option<HttpPageFetcher>,
}
impl<F: PageFetcher + Send + Sync> SourceFetcher for PageFetcherAdapter<F> {
    fn aggregator_http(&self) -> Option<&HttpPageFetcher> {
        self.http.as_ref()
    }
    fn steam_pages(&self) -> Option<&HttpPageFetcher> {
        self.http.as_ref()
    }
    fn check(&self, source: GiveawaySource, epic_country: Option<String>) -> SourceFuture<'_> {
        Box::pin(async move {
            check_source_in_region(&self.pages, source, epic_country.as_deref()).await
        })
    }

    fn check_games_for_farm<'a>(&'a self, pages: &'a mut GamesForFarmCheck) -> SourceFuture<'a> {
        Box::pin(pages.check(&self.pages))
    }

    fn dlc_feed(&self, source: GiveawaySource) -> Option<SourceFuture<'_>> {
        Some(Box::pin(check_dlc_feed(&self.pages, source)))
    }
}

pub fn source_fetcher<F: PageFetcher + Send + Sync + 'static>(
    fetcher: F,
) -> Arc<dyn SourceFetcher> {
    Arc::new(PageFetcherAdapter {
        pages: fetcher,
        http: None,
    })
}

pub type FetcherFactory =
    Arc<dyn Fn(&AppSettings) -> Result<Arc<dyn SourceFetcher>, String> + Send + Sync>;

pub struct RuntimeDependencies {
    pub fetcher_factory: FetcherFactory,
    pub resolver: Arc<dyn RedirectResolver>,
    pub(crate) epic_region_lookup: Option<Arc<dyn EpicRegionLookup>>,
    pub(crate) gog_lookup: Option<Arc<dyn gog_fetch::GogLookup>>,
    pub(crate) fanatical_lookup: Option<redirects::PageLookup>,
    fanatical_source: Option<FanaticalSource>,
    pub notification_sink: NotificationSink,
    pub observer: RuntimeObserver,
    /// Console output failures must terminate a pipe. Desktop transports keep
    /// their existing retryable pending-notification behavior.
    pub fail_on_delivery_error: bool,
}

impl RuntimeDependencies {
    pub fn production(notification_sink: NotificationSink, observer: RuntimeObserver) -> Self {
        Self {
            fetcher_factory: Arc::new(|settings| {
                HttpPageFetcher::with_policy(
                    settings.http_timeout_seconds,
                    settings.http_retry_count,
                )
                .map(|pages| {
                    Arc::new(PageFetcherAdapter {
                        http: Some(pages.clone()),
                        pages,
                    }) as Arc<dyn SourceFetcher>
                })
                .map_err(|error| error.to_string())
            }),
            resolver: redirects::production_resolver(),
            epic_region_lookup: Some(epic_regions::production_epic_region_lookup()),
            gog_lookup: Some(gog_fetch::production_gog_lookup()),
            fanatical_lookup: None,
            fanatical_source: None,
            notification_sink,
            observer,
            fail_on_delivery_error: false,
        }
    }

    /// Fixture profiles have deterministic transports and never use the public catalog.
    pub fn disable_epic_region_lookup_for_fixtures(&mut self) {
        self.epic_region_lookup = None;
        self.gog_lookup = None;
    }

    pub fn set_fanatical_lookup(&mut self, lookup: redirects::PageLookup) {
        self.fanatical_lookup = Some(lookup);
    }

    pub fn set_fanatical_source(&mut self, source: FanaticalSource) {
        self.fanatical_source = Some(source);
    }

    async fn check_fanatical(&self) -> (SourceCheckResult, Vec<String>) {
        let source = GiveawaySource::Fanatical;
        let scan = async {
            if let Some(fixture) = self.fanatical_source {
                match fixture().await {
                    Ok(items) => (items, None, Vec::new()),
                    Err(failure) => (Vec::new(), Some(failure), Vec::new()),
                }
            } else {
                fanatical_page::scan_catalogue().await
            }
        };
        let (items, failure, ended) = tokio::time::timeout(Duration::from_secs(90), scan)
            .await
            .unwrap_or_else(|_| {
                (
                    Vec::new(),
                    Some(SourceFailure {
                        source,
                        message: "Fanatical catalogue timed out".into(),
                        reason: SourceFailureReason::Timeout,
                    }),
                    Vec::new(),
                )
            });
        (
            SourceCheckResult {
                checked_sources: vec![source],
                items,
                failures: failure.into_iter().collect(),
            },
            ended,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    Once,
    Watch,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceCompletion {
    pub source: GiveawaySource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub steam_news_catch_up_pending: Option<bool>,
    pub outcome: Result<MonitoringOutcome, String>,
    pub unresolved_links: u64,
    pub delivery: DeliveryReport,
}

#[derive(Debug, Clone)]
pub enum RuntimeEvent {
    HistoryChanged,
    MonitorChanged,
    SourceCompleted(SourceCompletion),
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReport {
    pub completions: Vec<SourceCompletion>,
    pub interrupted: bool,
}

/// Dropped with the last worker of a single scheduler launch.
#[derive(Default)]
struct RequestBatch {
    manual: bool,
    catalog: SteamCatalog,
    urls: url_batch::UrlBatch,
}

struct CompletedCheck {
    news: Option<steam_news::Scan>,
    feeds: [FeedUpdate; 2],
    epic_step: EpicStep,
    token: RunToken,
    steam: Option<steam_checks::SteamBatch>,
    epic_history: Option<epic_repairs::HistoryEvidence>,
    gog: Option<gog_checks::Evidence>,
    epic_country: Option<String>,
    result: SourceCheckResult,
    supplement: Option<SourceCheckResult>,
    unresolved_links: u64,
    games_for_farm: Option<GamesForFarmCheck>,
    ended_fanatical: Vec<String>,
}

// Holds are local to the current monitor loop. The notification remains
// pending in SQLite, so cancellation or process exit cannot lose it.
type DeliveryWait = HashMap<String, PreferredCheck>;
type PreferredChecks = [Option<PreferredCheck>; 2];

fn is_waiting(check: PreferredCheck, active: PreferredChecks, now: Instant) -> bool {
    active.contains(&Some(check)) && now < check.deadline
}

/// One profile owner. The application must hold its ProfileGuard until this
/// runtime and all users of `database` have been dropped.
pub struct Runtime {
    database: SharedDatabase,
    feeds: FeedCache,
    steam_cache: Mutex<Arc<steam_checks::PackageCache>>,
    dependencies: RuntimeDependencies,
    fetcher: Mutex<Arc<dyn SourceFetcher>>,
    coordinator: Mutex<Coordinator>,
    data_operation: Arc<DataOperationGate>,
    redirects: Arc<RedirectPipeline>,
    epic_regions: Arc<EpicRegionChecks>,
    epic_filter_changed: Notify,
    next_history_lookup: Mutex<Option<Instant>>,
    next_gog_history: Mutex<Option<Instant>>,
    completions: mpsc::UnboundedSender<CompletedCheck>,
    completion_receiver: Mutex<Option<mpsc::UnboundedReceiver<CompletedCheck>>>,
    schedule_changed: Notify,
    stop_requested: AtomicBool,
    stopped: AtomicBool,
    running: AtomicBool,
    stop_changed: Notify,
    stopped_changed: Notify,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    // Dropped after the database even if the host's managed-state drop order
    // differs from declaration order. The runtime needs no platform dependency.
    profile_owner: Mutex<Option<Arc<dyn Send + Sync>>>,
}

impl Runtime {
    pub fn new(
        database: SharedDatabase,
        dependencies: RuntimeDependencies,
    ) -> Result<Arc<Self>, String> {
        let (settings, source_states, ready) = {
            let database = database
                .lock()
                .map_err(|_| "database lock is unavailable")?;
            (
                database.settings().map_err(|error| error.to_string())?,
                database
                    .source_statuses()
                    .map_err(|error| error.to_string())?,
                !database
                    .initial_sync_choice_required()
                    .map_err(|error| error.to_string())?,
            )
        };
        let fetcher = (dependencies.fetcher_factory)(&settings)?;
        // Recover interrupted WebView2 sessions even if both sources are now disabled.
        #[cfg(all(windows, not(test)))]
        isolated_webview::start_cleanup();
        let mut redirects = RedirectPipeline::new(
            database.clone(),
            dependencies.resolver.clone(),
            dependencies.observer.clone(),
        );
        if let Some(lookup) = dependencies.fanatical_lookup {
            redirects.page_lookup = lookup;
        }
        let redirects = Arc::new(redirects);
        let epic_regions = Arc::new(EpicRegionChecks::new(
            dependencies.epic_region_lookup.clone(),
        ));
        let (completions, completion_receiver) = mpsc::unbounded_channel();
        Ok(Arc::new(Self {
            database,
            feeds: FeedCache::default(),
            steam_cache: Mutex::default(),
            dependencies,
            fetcher: Mutex::new(fetcher),
            coordinator: Mutex::new(Coordinator::new(
                &settings,
                source_states,
                ready,
                Instant::now(),
            )),
            data_operation: Arc::new(DataOperationGate::default()),
            redirects,
            epic_regions,
            epic_filter_changed: Notify::new(),
            next_history_lookup: Mutex::default(),
            next_gog_history: Mutex::default(),
            completions,
            completion_receiver: Mutex::new(Some(completion_receiver)),
            schedule_changed: Notify::new(),
            stop_requested: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            running: AtomicBool::new(false),
            stop_changed: Notify::new(),
            stopped_changed: Notify::new(),
            tasks: Mutex::new(Vec::new()),
            profile_owner: Mutex::new(None),
        }))
    }

    pub fn database(&self) -> &SharedDatabase {
        &self.database
    }

    pub fn retain_profile_guard<G: Send + Sync + 'static>(&self, guard: Arc<G>) {
        *self
            .profile_owner
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(guard);
    }

    pub fn data_operation(&self) -> Arc<DataOperationGate> {
        self.data_operation.clone()
    }

    pub fn source_states(&self) -> Result<Vec<SourceStatus>, String> {
        Ok(self
            .coordinator
            .lock()
            .map_err(|_| "monitor status lock is unavailable")?
            .states())
    }

    pub fn validate_settings(&self, settings: &AppSettings) -> Result<(), String> {
        (self.dependencies.fetcher_factory)(settings).map(|_| ())
    }

    /// Rebuild the HTTP client only after settings have been validated/committed
    /// by the platform settings service. Existing in-flight checks retain theirs.
    pub fn reconfigure(&self) -> Result<(), String> {
        let (settings, ready) = {
            let database = self
                .database
                .lock()
                .map_err(|_| "database lock is unavailable")?;
            (
                database.settings().map_err(|error| error.to_string())?,
                !database
                    .initial_sync_choice_required()
                    .map_err(|error| error.to_string())?,
            )
        };
        let fetcher = (self.dependencies.fetcher_factory)(&settings)?;
        *self
            .fetcher
            .lock()
            .map_err(|_| "HTTP client lock is unavailable")? = fetcher;
        self.update_schedule(&settings, ready)?;
        self.schedule_changed.notify_one();
        self.emit(RuntimeEvent::MonitorChanged);
        Ok(())
    }

    pub async fn check_now(self: &Arc<Self>) -> Result<CheckStartResult, String> {
        self.start_source_checks(true)
    }

    /// Installation unblocks Fanatical. Do not disturb the normal Epic
    /// schedule or trigger a manual refresh of unrelated sources.
    #[cfg(target_os = "linux")]
    pub fn browser_installed(&self) {
        if let Ok(mut coordinator) = self.coordinator.lock() {
            coordinator.request_retry_confirmation(GiveawaySource::Fanatical, Instant::now());
            self.schedule_changed.notify_one();
        }
    }

    pub fn clear_giveaway_data(&self) -> Result<(), String> {
        let _guard = self
            .data_operation
            .try_acquire()
            .ok_or("data operation is already running")?;
        self.redirects.invalidate();
        self.epic_regions.clear();
        *self
            .steam_cache
            .lock()
            .map_err(|_| "Steam cache unavailable")? = Arc::default();
        let mut coordinator = self
            .coordinator
            .lock()
            .map_err(|_| "monitor status lock is unavailable")?;
        coordinator.reset(Instant::now());
        self.feeds.clear();
        let mut database = self
            .database
            .lock()
            .map_err(|_| "database lock is unavailable")?;
        database
            .clear_giveaway_data()
            .map_err(|error| error.to_string())?;
        self.redirects.invalidate();
        for status in coordinator.states() {
            database
                .save_source_status(&status)
                .map_err(|error| error.to_string())?;
        }
        drop(database);
        drop(coordinator);
        self.schedule_changed.notify_one();
        self.emit(RuntimeEvent::HistoryChanged);
        self.emit(RuntimeEvent::MonitorChanged);
        Ok(())
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    pub fn request_shutdown(&self) {
        self.stop_requested.store(true, Ordering::Release);
        self.stop_changed.notify_waiters();
        self.schedule_changed.notify_one();
    }

    pub async fn shutdown(&self) {
        self.request_shutdown();
        loop {
            let stopped = self.stopped_changed.notified();
            tokio::pin!(stopped);
            stopped.as_mut().enable();
            if self.is_stopped() {
                return;
            }
            // A not-yet-started runtime has no network tasks to stop. Its future
            // will observe stop_requested before launching any work.
            if !self.running.load(Ordering::Acquire) {
                return;
            }
            stopped.await;
        }
    }

    pub async fn run(self: Arc<Self>, mode: RunMode) -> Result<RunReport, String> {
        if self.running.swap(true, Ordering::AcqRel) {
            return Err("monitor loop is already running".to_owned());
        }
        let receiver = self
            .completion_receiver
            .lock()
            .map_err(|_| "completion queue is unavailable")?
            .take();
        let Some(mut receiver) = receiver else {
            self.running.store(false, Ordering::Release);
            return Err("monitor loop cannot be restarted".to_owned());
        };
        let result = self.run_loop(mode, &mut receiver).await;
        self.stop_requested.store(true, Ordering::Release);
        self.redirects.invalidate();
        if let Ok(mut coordinator) = self.coordinator.lock() {
            coordinator.stop();
            self.persist_source_states(coordinator.states());
        }
        let tasks = self
            .tasks
            .lock()
            .map(|mut tasks| std::mem::take(&mut *tasks))
            .unwrap_or_default();
        for task in &tasks {
            task.abort();
        }
        for task in tasks {
            let _ = task.await;
        }
        self.stopped.store(true, Ordering::Release);
        self.running.store(false, Ordering::Release);
        self.stopped_changed.notify_waiters();
        result
    }

    async fn run_loop(
        self: &Arc<Self>,
        mode: RunMode,
        receiver: &mut mpsc::UnboundedReceiver<CompletedCheck>,
    ) -> Result<RunReport, String> {
        let mut report = RunReport::default();
        let mut waiting = DeliveryWait::new();
        let mut retry = None;
        let mut retry_not_before = Instant::now();
        let mut steam_retry = None;
        let mut steam_not_before = Instant::now();
        let mut epic_retry = None;
        let mut epic_not_before = Instant::now();
        let mut gog_retry = None;
        let mut gog_not_before = Instant::now();
        let mut cleanup_not_before = Instant::now();
        if mode == RunMode::Once && !self.stop_requested.load(Ordering::Acquire) {
            self.start_source_checks(true)?;
        }
        let mut enrich_tick = tokio::time::interval(Duration::from_secs(60));
        enrich_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            if self.stop_requested.load(Ordering::Acquire) {
                report.interrupted = true;
                return Ok(report);
            }
            if mode == RunMode::Watch {
                self.start_source_checks(false)?;
            }
            let (running, next, active_preferred, steam, epic) = {
                let coordinator = self
                    .coordinator
                    .lock()
                    .map_err(|_| "monitor status lock is unavailable")?;
                (
                    coordinator.has_running(),
                    coordinator.next_deadline(),
                    coordinator.active_preferred_checks(),
                    coordinator.steam_notifications,
                    coordinator.epic_notifications,
                )
            };
            // Retries run outside source workers. Drop their network futures
            // on a store change, just as reconfigure cancels source workers.
            if !steam {
                retry = None;
                steam_retry = None;
            }
            if !epic {
                epic_retry = None;
            }
            let now = Instant::now();
            let release_due = waiting
                .values()
                .any(|check| !is_waiting(*check, active_preferred, now));
            let fanatical_due = self
                .database
                .lock()
                .ok()
                .filter(|_| steam)
                .and_then(|db| db.next_fanatical_retry().ok().flatten())
                .map(|at| {
                    now + Duration::try_from(at - OffsetDateTime::now_utc())
                        .unwrap_or(Duration::ZERO)
                })
                .map(|at| at.max(retry_not_before));
            if retry.is_none() && fanatical_due.is_some_and(|at| at <= now) {
                retry = Some(Box::pin(self.redirects.retry_fanatical()));
            }
            let steam_due = self
                .database
                .lock()
                .ok()
                .filter(|_| steam)
                .and_then(|db| db.next_steam_check().ok().flatten())
                .map(|epoch| {
                    now + Duration::from_secs(
                        epoch
                            .saturating_sub(OffsetDateTime::now_utc().unix_timestamp())
                            .clamp(0, 900) as u64,
                    )
                })
                .map(|at| at.max(steam_not_before));
            if steam_retry.is_none() && steam_due.is_some_and(|at| at <= now) {
                steam_retry = Some(Box::pin(self.retry_steam()));
            }
            let epic_due = epic
                .then(|| self.next_epic_retry(now))
                .flatten()
                .map(|at| at.max(epic_not_before));
            if epic_retry.is_none() && epic_due.is_some_and(|at| at <= now) {
                epic_retry = Some(Box::pin(self.retry_epic_links()));
            }
            let gog_due = self
                .dependencies
                .gog_lookup
                .as_ref()
                .and_then(|_| self.database.lock().ok()?.next_gog_retry().ok().flatten())
                .map(|at| {
                    now + Duration::try_from(at - OffsetDateTime::now_utc()).unwrap_or_default()
                })
                .map(|at| at.max(gog_not_before));
            if gog_due.is_none() {
                gog_retry = None;
            } else if gog_retry.is_none() && gog_due.is_some_and(|at| at <= now) {
                gog_retry = Some(Box::pin(self.retry_gog()));
            }
            // Let the first checks refresh the profile before considering old
            // records. One-shot CLI runs and monitors with no enabled sources
            // also reach this idle point.
            let idle = !running
                && waiting.is_empty()
                && retry.is_none()
                && steam_retry.is_none()
                && epic_retry.is_none()
                && gog_retry.is_none();
            if idle && now >= cleanup_not_before {
                cleanup_not_before = self.check_cleanup().await;
            }
            if mode == RunMode::Once && idle {
                return Ok(report);
            }
            let delivery_deadline = waiting.values().map(|check| check.deadline).min();
            let delay = next
                .filter(|_| mode == RunMode::Watch)
                .into_iter()
                .chain(delivery_deadline)
                .chain(fanatical_due.filter(|_| retry.is_none()))
                .chain(steam_due.filter(|_| steam_retry.is_none()))
                .chain(epic_due.filter(|_| epic_retry.is_none()))
                .chain(gog_due.filter(|_| gog_retry.is_none()))
                .chain(idle.then_some(cleanup_not_before))
                .min()
                .map_or(Duration::from_secs(60), |due| {
                    due.saturating_duration_since(Instant::now())
                });
            tokio::select! {
                biased;
                () = self.stop_changed.notified() => {},
                () = self.schedule_changed.notified() => {},
                result = async { gog_retry.as_mut().expect("active GOG retry").await }, if gog_retry.is_some() => {
                    gog_retry = None;
                    gog_not_before = Instant::now() + Duration::from_secs(1);
                    let Some(_guard) = self.data_operation.try_acquire() else { continue };
                    if let Some((jobs,evidence)) = result {
                        self.apply_gog_retries(jobs,evidence)?;
                    }
                },
                urls = async { epic_retry.as_mut().expect("active Epic retry").await }, if epic_retry.is_some() => {
                    epic_retry = None;
                    epic_not_before = Instant::now() + Duration::from_secs(2);
                    let Some(_guard) = self.data_operation.try_acquire() else { continue };
                    if self.apply_epic_retry(&urls)? && mode == RunMode::Watch {
                        self.coordinator.lock().map_err(|_| "monitor status lock is unavailable")?
                            .request_retry_confirmation(GiveawaySource::EpicGamesStore, Instant::now());
                    }
                },
                batches = async { steam_retry.as_mut().expect("active Steam retry").await }, if steam_retry.is_some() => {
                    steam_retry = None;
                    steam_not_before = Instant::now() + Duration::from_secs(5);
                    let Some(_guard) = self.data_operation.try_acquire() else { continue };
                    for (source, batch) in batches {
                        if let Some(result) = self.apply_steam_retry(source, batch, &waiting)?
                            && mode == RunMode::Once
                        {
                            report.completions.push(result);
                        }
                    }
                },
                (ids, checks) = async { retry.as_mut().expect("active retry").await }, if retry.is_some() => {
                    retry = None;
                    retry_not_before = Instant::now() + Duration::from_secs(1);
                    if mode == RunMode::Watch && !checks.is_empty() {
                        let mut coordinator = self.coordinator.lock().map_err(|_| "monitor status lock is unavailable")?;
                        for target in checks {
                            coordinator.request_retry_confirmation(target, Instant::now());
                        }
                    }
                    let (_, error) = self.deliver_pending(|record| ids.contains(&record.id));
                    self.emit(RuntimeEvent::HistoryChanged);
                    self.emit(RuntimeEvent::MonitorChanged);
                    if self.dependencies.fail_on_delivery_error && let Some(error) = error {
                        return Err(error);
                    }
                },
                completed = receiver.recv() => {
                    let Some(completed) = completed else { return Ok(report); };
                    let mut ready = vec![completed];
                    while let Ok(completed) = receiver.try_recv() { ready.push(completed); }
                    ready.sort_by_key(|completed| (
                        completed.token.source != GiveawaySource::SteamDb,
                        coordinator::priority(completed.token.source),
                    ));
                    if !self.data_operation.is_available() {
                        for completed in ready { let _ = self.completions.send(completed); }
                        // Updates may hold the short-commit gate during their
                        // download. Do not spin on our own completion queue.
                        self.wait_for_data_operation_or_shutdown().await;
                        continue;
                    }
                    // This result is already available. Prefer it to a
                    // fallback even if the data-operation gate just reopened
                    // after the wait's deadline.
                    let ready_preferred = self
                        .coordinator
                        .lock()
                        .map_err(|_| "monitor status lock is unavailable")?
                        .active_preferred_checks()
                        .map(|check| check.filter(|check| ready.iter().any(|completed| completed.token == check.token)));
                    for completed in ready {
                        if let Some(completed) = self.apply_completed_check(completed, &mut waiting, ready_preferred)? {
                            report.completions.push(completed);
                        }
                    }
                    // Watch is unbounded; the observer owns streaming output.
                    if mode == RunMode::Watch { report.completions.clear(); }
                },
                () = std::future::ready(()), if release_due => {
                    let Some(_guard) = self.data_operation.try_acquire() else {
                        self.wait_for_data_operation_or_shutdown().await;
                        continue;
                    };
                    let (delivery, error) = self.deliver_pending(|record| {
                        record.tracking_key.as_ref().is_some_and(|key| {
                            waiting.get(key).is_some_and(|check| {
                                !is_waiting(*check, active_preferred, now)
                            })
                        })
                    });
                    waiting.retain(|_, check| is_waiting(*check, active_preferred, now));
                    if let Some(completed) = report.completions.last_mut() {
                        completed.delivery.attempted += delivery.attempted;
                        completed.delivery.delivered += delivery.delivered;
                        completed.delivery.failed += delivery.failed;
                        completed.delivery.skipped += delivery.skipped;
                    }
                    self.emit(RuntimeEvent::HistoryChanged);
                    if self.dependencies.fail_on_delivery_error && let Some(error) = error {
                        return Err(error);
                    }
                },
                () = tokio::time::sleep(delay), if mode == RunMode::Watch || delivery_deadline.is_some() => {},
                _ = enrich_tick.tick(), if mode == RunMode::Watch && steam => {
                    let redirects = self.redirects.clone();
                    self.spawn(async move { redirects.enrich_history().await; });
                },
            }
        }
    }

    async fn wait_for_data_operation_or_shutdown(&self) {
        let stopped = self.stop_changed.notified();
        tokio::pin!(stopped);
        stopped.as_mut().enable();
        if !self.stop_requested.load(Ordering::Acquire) {
            tokio::select! {
                biased;
                () = stopped => {},
                () = self.data_operation.wait_available() => {}
            }
        }
    }

    fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        let mut tasks = self.tasks.lock().unwrap_or_else(|error| error.into_inner());
        if self.stop_requested.load(Ordering::Acquire) {
            return;
        }
        tasks.retain(|task| !task.is_finished());
        tasks.push(tokio::spawn(task));
    }

    fn start_source_checks(self: &Arc<Self>, manual: bool) -> Result<CheckStartResult, String> {
        if self.stop_requested.load(Ordering::Acquire) {
            return Err("monitor is shutting down".to_owned());
        }
        let (settings, ready) = self.reconcile_monitor()?;
        if manual && !ready {
            return Err("initial synchronization mode must be selected first".to_owned());
        }
        let fetcher = self
            .fetcher
            .lock()
            .map_err(|_| "HTTP client lock is unavailable")?
            .clone();
        let (report, launches) = {
            let mut coordinator = self
                .coordinator
                .lock()
                .map_err(|_| "monitor status lock is unavailable")?;
            if self.stop_requested.load(Ordering::Acquire) {
                return Err("monitor is shutting down".to_owned());
            }
            let (report, launches) = coordinator.start(manual, Instant::now());
            if !launches.is_empty() {
                self.persist_source_states(coordinator.states());
            }
            (report, launches)
        };
        let mut batch = EpicBatch::new(self, &launches);
        if launches.is_empty() {
            return Ok(report);
        }
        let requests = Arc::new(RequestBatch {
            manual,
            ..Default::default()
        });
        for launch in launches {
            let requests = requests.clone();
            let (listings, products) = batch.for_source(launch.token.source);
            let settings = settings.clone();
            let fetcher = fetcher.clone();
            let sender = self.completions.clone();
            let runtime = self.clone();
            self.spawn(async move {
                let _slot = tokio::select! {
                    biased;
                    () = launch.cancel.notified() => return,
                    slot = launch.request_slot.acquire() => match slot { Ok(slot) => slot, Err(_) => return },
                };
                tokio::select! {
                    biased;
                    () = launch.cancel.notified() => {},
                    () = async {
                        if let Some(products) = products {
                            let started = Instant::now();
                            runtime.run_epic_products(fetcher.as_ref(), launch.token, &settings, products).await;
                            log::debug!("Epic product check batch={} elapsed_ms={}", launch.token.batch, started.elapsed().as_millis());
                        } else {
                            let mut completed = runtime.fetch_check(fetcher.as_ref(), launch.token, launch.epic_country, &settings, &requests).await;
                            if let Some(listings) = listings {
                                completed.epic_step = EpicStep::Listings(listings);
                            }
                            let _ = sender.send(completed);
                        }
                    } => {}
                }
            });
        }
        if !report.started_sources.is_empty() {
            self.emit(RuntimeEvent::MonitorChanged);
            self.schedule_changed.notify_one();
        }
        Ok(report)
    }

    async fn fetch_check(
        &self,
        fetcher: &dyn SourceFetcher,
        token: RunToken,
        epic_country: Option<String>,
        settings: &AppSettings,
        requests: &RequestBatch,
    ) -> CompletedCheck {
        let started = Instant::now();
        let shared = AtomicUsize::new(0);
        let source = token.source;
        if source == GiveawaySource::SteamNews {
            return self
                .check_steam_news(fetcher, token, settings, &requests.catalog)
                .await;
        }
        let packages = settings.steam_notifications_enabled && settings.steam_country.is_some();
        let dlc_enabled = settings.dlc_notifications_enabled;
        let aggregator = matches!(
            source,
            GiveawaySource::FreeSteamKeys | GiveawaySource::GamerPower
        );
        let http = fetcher.aggregator_http().filter(|_| aggregator);
        let [mut main_update, mut dlc_update]: [FeedUpdate; 2] = Default::default();
        let mut games_for_farm = None;
        let mut ended_fanatical = Vec::new();
        let primary = async {
            if let Some(http) = http {
                let (result, update) = self.feeds.check(http, source, false, requests.manual).await;
                main_update = update;
                return result;
            }
            match source {
                GiveawaySource::SteamDb => {
                    if let Some(http) = fetcher.steam_pages() {
                        giveaway_scout_core::monitoring::check_steam_db_in_batch(
                            http,
                            settings.steam_country.as_deref().unwrap_or_default(),
                            &requests.catalog,
                            &shared,
                        )
                        .await
                    } else {
                        fetcher.check(source, None).await
                    }
                }
                GiveawaySource::Fanatical => {
                    let (result, ended) = self.dependencies.check_fanatical().await;
                    ended_fanatical = ended;
                    result
                }
                GiveawaySource::GamesForFarm => {
                    let mut pages = self.games_for_farm_pages();
                    let result = fetcher.check_games_for_farm(&mut pages).await;
                    games_for_farm = Some(pages);
                    result
                }
                source => fetcher.check(source, epic_country.clone()).await,
            }
        };
        let (result, extra, epic_history) = tokio::join!(
            primary,
            async {
                if !aggregator || !(dlc_enabled || packages) {
                    return None;
                }
                if let Some(http) = http {
                    let (result, update) =
                        self.feeds.check(http, source, true, requests.manual).await;
                    dlc_update = update;
                    return Some(result);
                }
                match fetcher.dlc_feed(source) {
                    Some(check) => Some(check.await),
                    None => None,
                }
            },
            async {
                if source == GiveawaySource::EpicGamesStore {
                    self.epic_history_evidence(fetcher, settings).await
                } else {
                    None
                }
            }
        );
        let (mut result, mut unresolved_links) = self
            .redirects
            .prepare_source_check_in_batch(result, &requests.urls, &shared)
            .await;
        let (_, gog) = tokio::join!(
            self.prepare_epic_regions(&result),
            self.prepare_gog(source, &result, settings, &requests.urls, &shared)
        );
        let mut supplement = if let Some(mut extra) = extra {
            if !dlc_enabled {
                extra
                    .items
                    .retain(|i| i.store == GameStore::Steam && !i.mobile_platforms.is_mobile());
            }
            let (extra, count) = self
                .redirects
                .prepare_source_check_in_batch(extra, &requests.urls, &shared)
                .await;
            unresolved_links += count;
            self.prepare_epic_regions(&extra).await;
            Some(extra)
        } else {
            None
        };
        let mut steam = None;
        if packages
            && steam_checks::relevant(source)
            && let Some(pages) = fetcher.steam_pages()
        {
            let feed = if source == GiveawaySource::SteamDb {
                Some(&mut result)
            } else {
                supplement.as_mut()
            };
            if let Some(feed) = feed {
                steam = self
                    .prepare_steam(pages, settings, feed, false, &requests.catalog, &shared)
                    .await;
            }
        }
        if source == GiveawaySource::SteamDb {
            result.items.retain(|i| !i.is_dlc);
        }
        let feeds = [main_update, dlc_update];
        log::debug!(
            "Source {source:?} batch={} feed_full={} feed_304={} feed_bytes={} shared_lookups={} elapsed_ms={}",
            token.batch,
            feeds.iter().filter(|update| update.full()).count(),
            feeds.iter().map(|u| u.not_modified).sum::<usize>(),
            feeds.iter().map(|u| u.bytes).sum::<usize>(),
            shared.load(Ordering::Relaxed),
            started.elapsed().as_millis()
        );
        CompletedCheck {
            news: None,
            feeds,
            epic_step: EpicStep::Single,
            steam,
            epic_history,
            gog,
            token,
            epic_country,
            result,
            supplement,
            unresolved_links,
            games_for_farm,
            ended_fanatical,
        }
    }

    fn games_for_farm_pages(&self) -> GamesForFarmCheck {
        let Ok(database) = self.database.lock() else {
            return GamesForFarmCheck::default();
        };
        GamesForFarmCheck::from_database(&database).unwrap_or_else(|error| {
            log::warn!("Failed to read Games for Farm store cache: {error}");
            GamesForFarmCheck::default()
        })
    }

    async fn prepare_epic_regions(&self, result: &SourceCheckResult) {
        if !self.epic_regions.enabled() {
            return;
        }
        // Even a Steam-only worker may be checking previously pending Epic
        // notifications. Cancel that part without cancelling the Steam feed.
        let changed = self.epic_filter_changed.notified();
        let (links, urls, timeout) = {
            let Ok(database) = self.database.lock() else {
                return;
            };
            let Ok(settings) = database.settings() else {
                return;
            };
            if !settings.epic_games_notifications_enabled || settings.epic_games_country.is_none() {
                return;
            }
            let targeted =
                settings.epic_games_store_enabled && self.epic_regions.supports_products();
            let (links, ordinary): (Vec<_>, Vec<_>) = result
                .items
                .iter()
                .filter(|item| {
                    item.store == GameStore::EpicGames
                        && item.kind == GiveawayKind::Giveaway
                        && item.source != GiveawaySource::EpicGamesStore
                        && (!settings.epic_games_store_enabled
                            || database
                                .cached_redirect(&item.url)
                                .ok()
                                .flatten()
                                .is_none_or(|entry| {
                                    redirects::retry_due(entry.retry_after_utc.as_deref())
                                }))
                })
                .partition(|item| targeted && epic_products::is_listing(item));
            let links: Vec<_> = links.into_iter().map(|item| item.url.clone()).collect();
            let mut urls: Vec<_> = ordinary.into_iter().map(|item| item.url.clone()).collect();
            if let Ok(pending) = database.pending_notifications() {
                urls.extend(
                    pending
                        .into_iter()
                        .filter(|record| {
                            record.store == GameStore::EpicGames
                                && record.kind == "giveaway"
                                && !(targeted
                                    && record.origin_source == Some(GiveawaySource::EpicGamesStore))
                        })
                        .map(|record| record.url),
                );
            }
            (links, urls, settings.http_timeout_seconds)
        };
        tokio::select! {
            biased;
            () = changed => {},
            _ = async { tokio::join!(
                self.epic_regions.prepare_links(&links),
                self.epic_regions.prepare(urls, timeout)
            ) } => {}
        }
    }

    fn reconcile_monitor(&self) -> Result<(AppSettings, bool), String> {
        let (settings, ready) = {
            let database = self
                .database
                .lock()
                .map_err(|_| "database lock is unavailable")?;
            (
                database.settings().map_err(|error| error.to_string())?,
                !database
                    .initial_sync_choice_required()
                    .map_err(|error| error.to_string())?,
            )
        };
        self.update_schedule(&settings, ready)?;
        Ok((settings, ready))
    }

    fn update_schedule(&self, settings: &AppSettings, ready: bool) -> Result<(), String> {
        let mut coordinator = self
            .coordinator
            .lock()
            .map_err(|_| "monitor status lock is unavailable")?;
        if coordinator.steam_notifications != settings.steam_notifications_enabled {
            self.redirects.invalidate();
            *self
                .steam_cache
                .lock()
                .map_err(|_| "Steam cache unavailable")? = Arc::default();
        }
        if coordinator.epic_notifications != settings.epic_games_notifications_enabled {
            self.epic_filter_changed.notify_waiters();
            self.epic_regions.clear();
        }
        if coordinator.reconfigure(settings, ready, Instant::now()) {
            self.persist_source_states(coordinator.states());
        }
        Ok(())
    }

    fn persist_source_states(&self, states: Vec<SourceStatus>) {
        match self.database.lock() {
            Ok(database) => {
                for state in states {
                    if let Err(error) = database.save_source_status(&state) {
                        log::error!("could not persist source status: {error}");
                    }
                }
            }
            Err(error) => log::error!("could not lock database to persist source status: {error}"),
        }
    }

    fn apply_completed_check(
        &self,
        completed: CompletedCheck,
        waiting: &mut DeliveryWait,
        ready_preferred: PreferredChecks,
    ) -> Result<Option<SourceCompletion>, String> {
        let Some(_guard) = self.data_operation.try_acquire() else {
            let _ = self.completions.send(completed);
            return Ok(None);
        };
        let mut coordinator = self
            .coordinator
            .lock()
            .map_err(|_| "monitor status lock is unavailable")?;
        if !coordinator.accepts(completed.token) {
            return Ok(None);
        }
        // Keep the source running between the weekly result and the product
        // response. Neither a second schedule nor a second primary ingestion
        // is needed, even for one-shot CLI checks.
        let mut early_delivery = DeliveryReport::default();
        let mut weekly_ack = None;
        let resume_archive = completed.news.as_ref().is_some_and(|news| news.more);
        let partial_news = completed.news.as_ref().is_some_and(|news| news.partial);
        let result = match self.database.lock() {
            Ok(mut database) => {
                match database.settings() {
                    Ok(settings) if !coordinator::enabled(&settings, completed.token.source) => {
                        return Ok(None);
                    }
                    // Settings can commit before reconfigure cancels mixed workers.
                    // Their old responses must not consume a new store baseline.
                    Ok(settings)
                        if completed.token.source.exclusive_store().is_none()
                            && coordinator.stores_changed(&settings) =>
                    {
                        return Ok(None);
                    }
                    Ok(settings)
                        if completed.token.source == GiveawaySource::EpicGamesStore
                            && settings.epic_games_country != completed.epic_country =>
                    {
                        return Ok(None);
                    }
                    Err(error) => Err(error.to_string()),
                    Ok(settings) if completed.token.source == GiveawaySource::SteamNews => {
                        if let Some(news) = completed.news {
                            if settings.steam_country.as_deref() != Some(&news.country) {
                                return Ok(None);
                            }
                            news.apply(&mut database, completed.result.failures)
                        } else {
                            Ok(MonitoringOutcome {
                                check_performed: true,
                                failures: completed.result.failures,
                                ..Default::default()
                            })
                        }
                    }
                    Ok(settings) => {
                        let mut source_result = completed.result;
                        if settings.gog_notifications_enabled
                            && let Some(evidence) = completed.gog
                            && let Err(error) = evidence.save(&database)
                        {
                            log::warn!("Failed to save GOG evidence: {error}");
                        }
                        let mut supplement = completed.supplement.filter(|_| {
                            completed.token.source == GiveawaySource::EpicGamesStore
                                || settings.dlc_notifications_enabled
                        });
                        let country = settings
                            .epic_games_country
                            .as_deref()
                            .filter(|_| settings.epic_games_notifications_enabled);
                        let mut filtered = Vec::new();
                        for feed in std::iter::once(&mut source_result).chain(supplement.iter_mut())
                        {
                            feed.items.retain(|item| {
                                if item.store == GameStore::EpicGames
                                    && item.kind == GiveawayKind::Giveaway
                                    && item.source != GiveawaySource::EpicGamesStore
                                    && self.epic_regions.blocked(&item.url, country)
                                {
                                    filtered.push(item.clone());
                                    return false;
                                }
                                true
                            });
                        }
                        // Settle wrapper identities before matching local offers.
                        // Otherwise an old unresolved post could attach by title.
                        if let Some(evidence) = &completed.epic_history
                            && let Err(error) = evidence.cache_links(&database)
                        {
                            log::warn!("Failed to cache Epic history links: {error}");
                        }
                        let mut request_epic = false;
                        source_result
                        .items
                        .iter()
                        .chain(supplement.iter().flat_map(|feed| &feed.items))
                        .filter(|item| {
                            settings.epic_games_notifications_enabled
                                && item.store == GameStore::EpicGames
                                && item.kind == GiveawayKind::Giveaway
                                && item.source != GiveawaySource::EpicGamesStore
                        })
                        .try_for_each(|item| {
                            if let Some(product) = self.epic_regions.product_url(&item.url) {
                                request_epic |= database.resolve_epic_link(&item.url, &product)?;
                            } else if self.epic_regions.external(&item.url) {
                                database.finish_external_epic_link(&item.url)?;
                            } else if settings.allows_source(GiveawaySource::EpicGamesStore)
                                && !item.is_dlc
                                && !item.mobile_platforms.is_mobile()
                                && matches!(
                                    item.source,
                                    GiveawaySource::GiveeClub | GiveawaySource::GamerPower
                                )
                                && self.epic_regions.unresolved(&item.url)
                            {
                                database.postpone_epic_link(&item.url)?;
                            }
                            Ok::<_, giveaway_scout_core::StorageError>(())
                        })
                        .and_then(|_| {
                            if let Some(pages) = completed.games_for_farm {
                                pages.apply(&mut database)?;
                            }
                            for slug in completed.ended_fanatical {
                                database.record_fanatical_page(&slug, Some("sold_out"))?;
                            }
                            Ok(())
                        })
                        .and_then(|_| {
                            let mut grants = Vec::new();
                            if let Some(steam) = completed.steam
                                && settings.steam_notifications_enabled
                                && settings.steam_country.as_deref() == Some(steam.country.as_str())
                            {
                                grants = database.apply_steam_offers(
                                    completed.token.source,
                                    &steam.country,
                                    &steam.candidates,
                                    true,
                                )?;
                            }
                            let mut outcome = match completed.epic_step {
                                EpicStep::Products(weekly, decisions) => {
                                    early_delivery = weekly.delivery;
                                    // Technical link failures are diagnostic only. They
                                    // must neither mask a weekly error nor turn a healthy
                                    // weekly feed into a partial source or a failed CLI run.
                                    let weekly_errors = weekly.outcome.failures.len();
                                    for failure in &source_result.failures {
                                        log::warn!("Epic product verification: {:?}: {}", failure.reason, failure.message);
                                    }
                                    let mut outcome = giveaway_scout_core::monitoring::apply_supplement_in_batch(
                                        &mut database,
                                        weekly.outcome,
                                        source_result,
                                        GiveawaySource::EpicGamesStore,
                                        completed.token.batch,
                                    )?;
                                    outcome.failures.truncate(weekly_errors);
                                    if let Some(country) = country {
                                        outcome.new_items.extend(database.settle_epic_products(country, &decisions)?);
                                    }
                                    outcome
                                }
                                step => {
                                    let listings = match step {
                                        EpicStep::Listings(sender) => {
                                            let urls = source_result
                                                .items
                                                .iter()
                                                .filter(|item| epic_products::is_listing(item))
                                                .filter_map(|item| {
                                                    self.epic_regions.product_url(&item.url)
                                                })
                                                .collect::<Vec<_>>();
                                            Some((sender, urls))
                                        }
                                        EpicStep::Weekly(ack) => {
                                            weekly_ack = Some(ack);
                                            None
                                        }
                                        _ => None,
                                    };
                                    let mut outcome = apply_source_feeds_in_batch(
                                        &mut database,
                                        source_result,
                                        supplement,
                                        completed.token.batch,
                                    )?;
                                    database.observe_filtered_publications(&filtered)?;
                                    if let Some(country) = country
                                        && self.epic_regions.supports_products()
                                        && settings.allows_source(GiveawaySource::EpicGamesStore)
                                        && matches!(completed.token.source, GiveawaySource::GamerPower | GiveawaySource::GiveeClub)
                                        && outcome.failures.is_empty()
                                    {
                                        outcome.new_items.extend(database.publish_unresolved_epic_links(country, completed.token.source)?);
                                    }
                                    if let Some((sender, urls)) = listings {
                                        let _ = sender.send((completed.token.source, urls));
                                    }
                                    outcome
                                }
                            };
                            outcome.new_items.extend(grants);
                            if request_epic
                                && !outcome
                                    .confirmation_checks
                                    .contains(&GiveawaySource::EpicGamesStore)
                            {
                                outcome
                                    .confirmation_checks
                                    .push(GiveawaySource::EpicGamesStore);
                            }
                            if let Some(evidence) = completed.epic_history
                                && let Err(error) = evidence.reconcile(&database)
                            {
                                log::warn!("Failed to reconcile Epic history: {error}");
                            }
                            Ok(outcome)
                        })
                        .map_err(|error| error.to_string())
                    }
                }
            }
            Err(_) => Err("database lock is unavailable".to_owned()),
        };
        if result.is_ok() {
            for update in completed.feeds {
                self.feeds.accept(update);
            }
        }
        if let Some(ack) = weekly_ack
            && let Ok(outcome) = result
        {
            drop(coordinator);
            let (delivery, error) = self.deliver_pending(|record| {
                record.origin_source == Some(GiveawaySource::EpicGamesStore)
                    && outcome
                        .new_items
                        .iter()
                        .any(|item| record.tracking_key.as_deref() == Some(&item.tracking_key()))
            });
            self.emit(RuntimeEvent::HistoryChanged);
            if self.dependencies.fail_on_delivery_error
                && let Some(error) = error
            {
                return Err(error);
            }
            let _ = ack.send(Weekly { outcome, delivery });
            return Ok(None);
        }
        let issue = match &result {
            Ok(outcome) => outcome.failures.first().cloned().map(|failure| {
                if partial_news {
                    CheckIssue::Warning(failure)
                } else {
                    CheckIssue::Error(failure)
                }
            }),
            Err(message) => Some(CheckIssue::Error(SourceFailure {
                source: completed.token.source,
                message: message.clone(),
                reason: SourceFailureReason::Unknown,
            })),
        };
        let new_items = result
            .as_ref()
            .map_or(0, |outcome| outcome.new_items.len() as u64);
        let now = Instant::now();
        if let Ok(outcome) = &result {
            for &target in &outcome.confirmation_checks {
                coordinator.request_confirmation(target, completed.token.batch, now);
            }
            let checks = coordinator.active_preferred_checks();
            for item in &outcome.new_items {
                if item.kind != GiveawayKind::Giveaway || item.is_dlc {
                    continue;
                }
                let preferred = match (item.store, item.source) {
                    (
                        GameStore::EpicGames,
                        GiveawaySource::GamerPower | GiveawaySource::GiveeClub,
                    ) => Some(GiveawaySource::EpicGamesStore),
                    (
                        GameStore::Steam,
                        GiveawaySource::FreeSteamKeys | GiveawaySource::GamerPower,
                    ) if steam_store_app_id(&item.url).is_some()
                        || self
                            .database
                            .lock()
                            .ok()
                            .and_then(|db| db.cached_redirect(&item.url).ok().flatten())
                            .and_then(|entry| entry.url)
                            .as_deref()
                            .and_then(steam_store_app_id)
                            .is_some() =>
                    {
                        Some(GiveawaySource::SteamDb)
                    }
                    _ => None,
                };
                if let Some(check) = checks.into_iter().flatten().find(|check| {
                    Some(check.token.source) == preferred
                        && check.shares_batch(completed.token)
                        && (now < check.deadline || ready_preferred.contains(&Some(*check)))
                }) {
                    waiting.insert(item.tracking_key(), check);
                }
            }
        }
        coordinator.finish(
            completed.token,
            issue,
            new_items,
            completed.unresolved_links,
            now,
        );
        if result.is_ok() && resume_archive {
            coordinator.resume_archive(now);
        }
        self.persist_source_states(coordinator.states());
        let active_preferred = coordinator.active_preferred_checks();
        drop(coordinator);
        let before = waiting.len();
        waiting.retain(|_, check| {
            active_preferred.contains(&Some(*check))
                && (now < check.deadline || ready_preferred.contains(&Some(*check)))
        });
        let (mut delivery, delivery_error) = if result.is_ok() || waiting.len() < before {
            self.deliver_pending(|record| {
                matches!(
                    record.origin_source,
                    Some(GiveawaySource::EpicGamesStore | GiveawaySource::SteamDb)
                ) || record
                    .tracking_key
                    .as_ref()
                    .is_none_or(|key| !waiting.contains_key(key))
            })
        } else {
            (DeliveryReport::default(), None)
        };
        delivery.attempted += early_delivery.attempted;
        delivery.delivered += early_delivery.delivered;
        delivery.skipped += early_delivery.skipped;
        delivery.failed += early_delivery.failed;
        for (level, message) in check_result_diagnostics(&result) {
            log::log!(level, "{message}");
        }
        let result = SourceCompletion {
            source: completed.token.source,
            steam_news_catch_up_pending: (completed.token.source == GiveawaySource::SteamNews
                && result.is_ok())
            .then_some(resume_archive),
            outcome: result,
            unresolved_links: completed.unresolved_links,
            delivery,
        };
        self.emit(RuntimeEvent::HistoryChanged);
        self.emit(RuntimeEvent::MonitorChanged);
        self.emit(RuntimeEvent::SourceCompleted(result.clone()));
        if self.dependencies.fail_on_delivery_error
            && let Some(error) = delivery_error
        {
            return Err(error);
        }
        Ok(Some(result))
    }

    fn deliver_pending(
        &self,
        mut include: impl FnMut(&NotificationRecord) -> bool,
    ) -> (DeliveryReport, Option<String>) {
        let mut delivery_error = None;
        let delivery = match dispatch_pending_notifications_with_settings(
            &self.database,
            |record, settings| {
                include(record)
                    && (record.store != GameStore::EpicGames
                        || record.kind != "giveaway"
                        || !self
                            .epic_regions
                            .blocked(&record.url, settings.epic_games_country.as_deref()))
            },
            |record, settings| {
                let delivered = (self.dependencies.notification_sink)(record, settings);
                if let Err(error) = &delivered {
                    delivery_error = Some(error.clone());
                }
                delivered
            },
        ) {
            Ok(report) => report,
            Err(error) => {
                log::error!("pending notification delivery could not complete: {error}");
                delivery_error = Some(error.to_string());
                DeliveryReport::default()
            }
        };
        (delivery, delivery_error)
    }

    fn emit(&self, event: RuntimeEvent) {
        (self.dependencies.observer)(event);
    }
}

pub fn now_utc() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .expect("RFC 3339 timestamp formatting should succeed")
}

pub fn source_failure_description(failure: &SourceFailure) -> String {
    let source = match failure.source {
        GiveawaySource::GiveeClub => "Givee Club",
        GiveawaySource::GamesForFarm => "Games for Farm",
        GiveawaySource::Zeros => "Zeros",
        GiveawaySource::FreeSteamKeys => "FreeSteamKeys",
        GiveawaySource::GamerPower => "GamerPower",
        GiveawaySource::EpicGamesStore => "Epic Games Store",
        GiveawaySource::SteamDb => "SteamDB",
        GiveawaySource::SteamNews => "Steam News",
        GiveawaySource::Fanatical => "Fanatical",
    };
    let mut message = String::with_capacity(failure.message.len());
    for character in failure.message.chars() {
        if character.is_control() {
            message.extend(character.escape_debug());
        } else {
            message.push(character);
        }
    }
    format!("{source}: {message}")
}

pub fn check_result_diagnostics(
    result: &Result<MonitoringOutcome, String>,
) -> Vec<(log::Level, String)> {
    match result {
        Ok(outcome) => {
            let mut messages: Vec<_> = outcome
                .failures
                .iter()
                .map(|failure| {
                    (
                        log::Level::Warn,
                        format!(
                            "giveaway source check failed: {}",
                            source_failure_description(failure)
                        ),
                    )
                })
                .collect();
            messages.push((log::Level::Info, format!("giveaway check finished: new_items={}, failures={}, initial_sync={}, baseline_deferred={}", outcome.new_items.len(), outcome.failures.len(), outcome.is_initial_synchronization, outcome.baseline_deferred)));
            messages
        }
        Err(error) => vec![(log::Level::Error, format!("giveaway check failed: {error}"))],
    }
}

#[cfg(test)]
mod tests;
