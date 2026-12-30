//! GPUI's bridge to Scout's native monitor. All network and delivery work stays
//! on a Tokio runtime. The GPUI thread consumes coalesced state changes only.
mod changes;
mod demo;
mod notifications;
mod updates;
use changes::{Command, Snapshot};
pub use updates::{Phase, UpdateUi};
#[cfg(test)]
mod tests;

use giveaway_scout_core::{
    AppSettings, DataCounts, Database, GiveawaySource, InitialSyncMode, NotificationRecord,
    SourceStatus,
};
use giveaway_scout_platform::{self as platform, ProfileGuard};
use giveaway_scout_runtime::{
    RunMode, Runtime, RuntimeDependencies, RuntimeEvent,
    logging::{self, LoggingState},
    now_utc,
};
use std::{
    env,
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

pub(crate) const DEFAULT_ORDER: [GiveawaySource; GiveawaySource::ALL.len()] = {
    use GiveawaySource::*;
    [
        SteamDb,
        FreeSteamKeys,
        GamerPower,
        GiveeClub,
        GamesForFarm,
        Zeros,
        Fanatical,
        EpicGamesStore,
        SteamNews,
    ]
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HistoryAction {
    Open,
    Announcement,
    MarkRead,
}

pub struct Backend {
    pub settings: AppSettings,
    pub installed: bool,
    pub full_setup: bool,
    pub browser: bool,
    pub saving: bool,
    pub history_changed: bool,
    pub history_loaded: bool,
    pub saved: Option<Result<(), String>>,
    pub cleared: bool,
    pub check_result: Option<(usize, usize)>,
    pub recovery: Option<String>,
    pub log_file: Option<String>,
    pub updates: UpdateUi,
    pub exit_requested: bool,
    pub reading: bool,
    pub history_error: bool,
    refresh_pending: bool,
    pub statuses: Vec<SourceStatus>,
    pub history: Vec<NotificationRecord>,
    pub counts: DataCounts,
    pub unread: u64,
    pub has_more: bool,
    pub data_bytes: u64,
    pub error: Option<String>,
    pub log_dir: PathBuf,
    pub log_restart: bool,
    pub demo: bool,
    #[cfg(all(windows, feature = "ui-tests"))]
    pub taskbar_step: Option<usize>,
    pub show_requested: bool,
    engine: Option<Engine>,
    cursor: Option<String>,
    demo_check_until: Option<Instant>,
    demo_last_check: String,
}

struct Engine {
    monitor: Arc<Runtime>,
    worker: Option<tokio::runtime::Runtime>,
    logger: LoggingState,
    queue: Option<mpsc::SyncSender<Command>>,
    writer: Option<std::thread::JoinHandle<()>>,
    full_setup: bool,
    recovery: Option<String>,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    directory: PathBuf,
}

enum Event {
    Status,
    Page(Result<Snapshot, String>),
    Settings(Result<Box<AppSettings>, String>),
    Cleared,
    Checked(usize, usize),
    Update(updates::Change),
    Counts,
    History,
    Error(String),
    Open(String),
    Show,
}

fn message(err: impl std::fmt::Display) -> String {
    err.to_string()
}

fn language(settings: &AppSettings) -> &'static str {
    match settings.language_code.as_deref() {
        Some("ru") => "ru",
        None if sys_locale::get_locale().is_some_and(|s| s.to_lowercase().starts_with("ru")) => {
            "ru"
        }
        _ => "en",
    }
}

fn custom_data_directory(args: &[std::ffi::OsString]) -> Result<Option<PathBuf>, String> {
    let mut profile = None;
    for (index, arg) in args.iter().enumerate() {
        let path = if arg == "--data-dir" {
            args.get(index + 1)
                .filter(|value| !value.to_string_lossy().starts_with("--"))
                .map(PathBuf::from)
                .ok_or("Missing --data-dir argument")?
        } else if let Some(value) = arg.to_str().and_then(|s| s.strip_prefix("--data-dir=")) {
            PathBuf::from(value)
        } else {
            continue;
        };
        if path.as_os_str().is_empty() {
            return Err("Missing --data-dir argument".into());
        }
        if profile.replace(path).is_some() {
            return Err("Use only one --data-dir argument".into());
        }
    }
    Ok(profile)
}

fn data_directory(custom: Option<PathBuf>) -> Result<PathBuf, String> {
    let production = platform::default_data_directory(false).map_err(message)?;
    let Some(dir) = custom else {
        return platform::default_data_directory(crate::development()).map_err(message);
    };
    if dir.as_os_str().is_empty() {
        return Err("Missing profile path".into());
    }
    let dir = std::path::absolute(dir).map_err(message)?;
    // An explicit --data-dir must never point the development build at the
    // regular application. Resolve aliases when comparing existing folders.
    for original in [
        production,
        platform::default_data_directory(true).map_err(message)?,
    ] {
        let same = dir
            .to_string_lossy()
            .eq_ignore_ascii_case(&original.to_string_lossy())
            || platform::same_executable(&dir, &original);
        let db_path = "giveaway-scout.db";
        if same || platform::same_executable(&dir.join(db_path), &original.join(db_path)) {
            return Err(
                "Choose a separate GPUI profile, outside the installed Scout profile.".into(),
            );
        }
    }
    Ok(dir)
}

impl Engine {
    fn new(
        directory: PathBuf,
        installed: bool,
        isolated: bool,
    ) -> Result<(Self, AppSettings), String> {
        let guard = ProfileGuard::acquire(&directory).map_err(message)?;
        let (db, recovery) = platform::open_profile_database(directory.join("giveaway-scout.db"))
            .map_err(message)?;
        let mut settings = db.settings().map_err(message)?;
        settings.language_code = Some(language(&settings).to_owned());
        if settings.initial_sync_mode.is_none()
            && !db.initial_sync_choice_required().map_err(message)?
        {
            settings.initial_sync_mode = Some(InitialSyncMode::Silent);
        }

        let full_setup = installed
            && db.initial_sync_choice_required().map_err(message)?
            && db.startup_setup_pending().map_err(message)?;
        let (logger, output) = logging::initialize(&settings, directory.join("logs"), None);
        let logging = fern::Dispatch::new()
            .level(log::LevelFilter::Debug)
            .filter(logger.record_filter())
            .format(|out, text, record| {
                out.finish(format_args!(
                    "[{}][{}][{}] {}",
                    now_utc(),
                    record.target(),
                    record.level(),
                    text
                ))
            })
            .chain(output)
            .apply();
        let (tx, rx) = mpsc::channel();
        if let Err(error) = logging {
            let _ = tx.send(Event::Error(message(error)));
        }
        let recovery = recovery.map(|report| report.backup_path);
        if installed && let Err(error) = platform::sync_autostart(&settings, false) {
            let _ = tx.send(Event::Error(message(error)));
        }
        let worker = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("scout-monitor")
            .enable_all()
            .build()
            .map_err(message)?;
        let sink_tx = tx.clone();
        let sink_dir = directory.clone();
        let changes = tx.clone();
        let deps = RuntimeDependencies::production(
            Arc::new(move |item, settings| {
                let request = notifications::request(item, settings);
                notifications::show(
                    &request,
                    &sink_dir,
                    sink_tx.clone(),
                    Event::Open(item.id.clone()),
                )
            }),
            Arc::new(move |event| {
                let event = match event {
                    RuntimeEvent::MonitorChanged => Event::Status,
                    RuntimeEvent::HistoryChanged => Event::History,
                    RuntimeEvent::SourceCompleted(completion) => {
                        if let Err(error) = completion.outcome {
                            let _ = changes.send(Event::Error(error));
                        }
                        Event::Counts
                    }
                };
                let _ = changes.send(event);
            }),
        );
        let monitor = {
            let _entered = worker.enter();
            Runtime::new(Arc::new(Mutex::new(db)), deps)?
        };
        monitor.retain_profile_guard(Arc::new(guard));
        {
            let _entered = worker.enter();
            giveaway_scout_runtime::usage_statistics::start(
                &monitor,
                env!("CARGO_PKG_VERSION"),
                crate::development() || isolated,
                cfg!(feature = "ui-tests"),
            );
        }
        let (queue, writer) = changes::start(&worker, &monitor, &tx, installed)?;
        let running = monitor.clone();
        let errors = tx.clone();
        worker.spawn(async move {
            if let Err(error) = running.run(RunMode::Watch).await {
                let _ = errors.send(Event::Error(error));
            }
        });
        Ok((
            Self {
                monitor,
                full_setup,
                recovery,
                queue: Some(queue),
                writer: Some(writer),
                worker: Some(worker),
                logger,
                tx,
                rx,
                directory,
            },
            settings,
        ))
    }

    fn send(&self, command: Command) -> Result<(), String> {
        self.queue
            .as_ref()
            .ok_or("Worker closed")?
            .try_send(command)
            .map_err(message)
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        self.queue.take();
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
        self.monitor.request_shutdown();
        if let Some(worker) = self.worker.take() {
            worker.block_on(self.monitor.shutdown());
            worker.shutdown_timeout(Duration::from_secs(5));
        }
    }
}

impl Backend {
    pub fn new() -> Result<Self, String> {
        let args: Vec<_> = env::args_os().skip(1).collect();
        let flag = |name: &str| args.iter().any(|a| a == name);
        let value = |name: &str| args.windows(2).find(|a| a[0] == name).map(|p| &p[1]);
        if cfg!(feature = "ui-tests") && flag("--demo") {
            let screen = value("--screen");
            let recovery = screen.is_some_and(|s| s == "onboarding-recovery");
            let mut demo = Self::demo_profile(
                value("--lang").is_some_and(|l| l == "ru"),
                recovery || flag("--first-launch") || screen.is_some_and(|s| s == "onboarding"),
            );
            if recovery {
                demo.recovery = Some("scout-backup.db".into());
            }
            #[cfg(all(windows, feature = "ui-tests"))]
            if screen.is_some_and(|s| s == "taskbar-attention") {
                demo.taskbar_step = Some(0);
            }
            return Ok(demo);
        }
        let custom = custom_data_directory(&args)?;
        let installed = !crate::development()
            && custom.is_none()
            && env::current_exe().is_ok_and(|path| platform::is_current_installation(&path));
        let (mut engine, settings) =
            Engine::new(data_directory(custom.clone())?, installed, custom.is_some())?;
        let logs = engine.logger.snapshot(&settings);
        let mut backend = Self::empty(settings);
        backend.installed = installed;
        backend.full_setup = engine.full_setup
            || (cfg!(feature = "ui-tests") && custom.is_some() && flag("--first-launch"));
        backend.browser = giveaway_scout_runtime::browser_available();
        backend.error = logs.last_error;
        backend.log_dir = logs
            .effective_directory
            .map(PathBuf::from)
            .unwrap_or_default();
        backend.log_file = logs.active_file_path;
        backend.recovery = engine.recovery.take();
        backend.updates = UpdateUi::new(installed);
        backend.engine = Some(engine);
        backend.refresh_status()?;
        backend.reload_history()?;
        Ok(backend)
    }

    fn empty(settings: AppSettings) -> Self {
        Self {
            settings,
            installed: false,
            full_setup: true,
            browser: true,
            saving: false,
            history_changed: false,
            history_loaded: false,
            saved: None,
            cleared: false,
            check_result: None,
            recovery: None,
            log_file: None,
            updates: UpdateUi::new(false),
            exit_requested: false,
            reading: false,
            history_error: false,
            refresh_pending: false,
            statuses: vec![],
            history: vec![],
            counts: DataCounts::default(),
            unread: 0,
            has_more: false,
            data_bytes: 0,
            error: None,
            log_dir: PathBuf::new(),
            log_restart: false,
            demo: false,
            #[cfg(all(windows, feature = "ui-tests"))]
            taskbar_step: None,
            show_requested: false,
            engine: None,
            cursor: None,
            demo_check_until: None,
            demo_last_check: String::new(),
        }
    }

    fn refresh_status(&mut self) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        self.refresh_browser();
        if let Some(engine) = &self.engine {
            self.statuses = engine.monitor.source_states()?;
        } else {
            self.demo_refresh_status();
        }
        let order = self
            .settings
            .source_display_order
            .as_deref()
            .unwrap_or_default();
        self.statuses.sort_by_key(|s| {
            order
                .iter()
                .chain(DEFAULT_ORDER.iter())
                .position(|&id| id == s.source)
        });
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub fn refresh_browser(&mut self) {
        let Some(engine) = &self.engine else { return };
        let available = giveaway_scout_runtime::browser_available();
        if available && !self.browser {
            engine.monitor.browser_installed();
        }
        self.browser = available;
    }

    #[cfg(target_os = "linux")]
    pub fn install_chromium(&self) -> Option<tokio::task::JoinHandle<Result<(), &'static str>>> {
        let worker = self.engine.as_ref()?.worker.as_ref()?;
        Some(worker.spawn(async {
            if giveaway_scout_runtime::browser_available() {
                return Ok(());
            }
            if !std::path::Path::new("/usr/bin/snap").is_file() {
                return Err("chromiumNoSnap");
            }
            let status = tokio::process::Command::from(platform::chromium_install_command(true))
                .status()
                .await
                .map_err(|_| "chromiumFailed")?;
            match status.code() {
                Some(0) if giveaway_scout_runtime::browser_available() => Ok(()),
                Some(126) => Err("chromiumCancelled"),
                Some(127) => Err("chromiumDenied"),
                _ => Err("chromiumFailed"),
            }
        }))
    }

    pub fn reload_history(&mut self) -> Result<(), String> {
        if let Some(engine) = &self.engine {
            if self.reading {
                self.refresh_pending = true;
                return Ok(());
            }
            engine.send(Command::Read(None, self.history.len()))?;
            self.reading = true;
            return Ok(());
        } else {
            self.counts.notification_history = self.history.len() as u64;
            self.counts.unread_notifications = self
                .history
                .iter()
                .filter(|n| n.read_at_utc.is_none())
                .count() as u64;
        }
        self.unread = self.counts.unread_notifications;
        Ok(())
    }

    pub fn load_more(&mut self) -> Result<bool, String> {
        let (Some(engine), Some(cursor)) = (&self.engine, self.cursor.as_deref()) else {
            return Ok(false);
        };
        if self.reading {
            return Ok(false);
        }
        engine.send(Command::Read(Some(cursor.to_owned()), 0))?;
        self.reading = true;
        Ok(true)
    }

    pub fn poll(&mut self) -> bool {
        #[cfg(all(windows, feature = "ui-tests"))]
        if self.poll_taskbar_fixture() {
            return true;
        }
        let mut status = false;
        let mut counts = false;
        let mut history = false;
        let mut changed = false;
        if self.demo_check_until.is_some_and(|t| t <= Instant::now()) {
            self.demo_check_until = None;
            self.demo_last_check = now_utc();
            status = true;
        }
        while let Some(event) = self.engine.as_ref().and_then(|e| e.rx.try_recv().ok()) {
            changed = true;
            match event {
                Event::Status => status = true,
                Event::Page(result) => {
                    self.reading = false;
                    match result {
                        Err(e) => {
                            log::warn!("History read failed: {e}");
                            self.history_error = true;
                        }
                        Ok(page) => {
                            self.history_error = false;
                            self.history_loaded = true;
                            self.history_changed = true;
                            self.counts = page.counts;
                            self.unread = self.counts.unread_notifications;
                            self.data_bytes = page.bytes;
                            self.cursor = page.cursor;
                            self.has_more = self.cursor.is_some();
                            if page.append {
                                let mut seen: std::collections::HashSet<_> =
                                    self.history.iter().map(|n| n.id.clone()).collect();
                                self.history.extend(
                                    page.items.into_iter().filter(|n| seen.insert(n.id.clone())),
                                );
                            } else {
                                self.history = page.items;
                            }
                        }
                    }
                    history |= std::mem::take(&mut self.refresh_pending);
                }
                Event::Settings(result) => {
                    self.saving = false;
                    self.saved = Some(result.map(|settings| {
                        self.settings = *settings;
                        if let Some(engine) = &self.engine {
                            engine.logger.set_levels(self.settings.log_levels);
                            self.log_restart =
                                engine.logger.snapshot(&self.settings).restart_required;
                        }
                        self.error = None;
                        status = true;
                    }));
                }
                Event::Cleared => {
                    self.cleared = true;
                    history = true;
                    status = true;
                }
                Event::Checked(a, b) => self.check_result = Some((a, b)),
                Event::Update(change) => {
                    self.exit_requested |= self.updates.apply(change);
                }
                Event::Counts => {
                    status = true;
                    counts = true;
                }
                Event::History => history = true,
                Event::Error(e) => self.error = Some(e),
                Event::Show => self.show_requested = true,
                Event::Open(id) => {
                    if let Err(e) = self.open(&id) {
                        self.show_requested = true;
                        self.error = Some(e);
                    }
                }
            }
        }
        if status && let Err(e) = self.refresh_status() {
            self.error = Some(e);
        }
        if (counts || history)
            && let Err(e) = self.reload_history()
        {
            self.error = Some(e);
        }
        if let Some(engine) = &self.engine {
            changed |= self.updates.tick(engine, &self.settings);
        }
        changed || status || history
    }

    pub fn save(&mut self, settings: AppSettings) -> Result<(), String> {
        Database::validate_settings(&settings).map_err(message)?;
        if let Some(engine) = &self.engine {
            if self.saving {
                return Err("Settings are being saved".into());
            }
            engine.send(Command::Save(Box::new(settings)))?;
            self.saving = true;
            return Ok(());
        } else {
            self.log_restart = logging::LogConfiguration::from(&self.settings)
                != logging::LogConfiguration::from(&settings)
                || self.log_restart;
        }
        let show_current = self.settings.initial_sync_mode.is_none()
            && settings.initial_sync_mode == Some(InitialSyncMode::NotifyCurrent);
        self.settings = settings;
        if show_current {
            self.populate_demo();
        }
        self.refresh_status()?;
        self.error = None;
        Ok(())
    }

    pub fn check(&mut self) -> Result<(), String> {
        self.error = None;
        if let Some(engine) = &self.engine {
            let monitor = engine.monitor.clone();
            let errors = engine.tx.clone();
            engine
                .worker
                .as_ref()
                .ok_or("Monitor has stopped")?
                .spawn(async move {
                    let _ = errors.send(match monitor.check_now().await {
                        Ok(result) => Event::Checked(
                            result.started_sources.len(),
                            result.already_running_sources.len(),
                        ),
                        Err(e) => Event::Error(e),
                    });
                });
        } else {
            self.demo_check_until = Some(Instant::now() + Duration::from_millis(650));
            self.refresh_status()?;
        }
        Ok(())
    }

    pub fn visit(&mut self, id: &str, action: HistoryAction) -> Result<(), String> {
        if let Some(engine) = &self.engine {
            return engine.send(Command::Mark(id.to_owned(), action));
        }
        if let Some(item) = self.history.iter_mut().find(|r| r.id == id) {
            if action == HistoryAction::Announcement {
                checked_announcement(item)?;
            }
            item.read_at_utc.get_or_insert_with(now_utc);
        }
        if self.demo {
            self.reload_history()?;
        }
        Ok(())
    }

    pub fn mark_all(&mut self) -> Result<(), String> {
        if let Some(engine) = &self.engine {
            return engine.send(Command::ReadAll);
        }
        let now = now_utc();
        for row in &mut self.history {
            row.read_at_utc.get_or_insert_with(|| now.clone());
        }
        self.counts.unread_notifications = 0;
        self.unread = 0;
        Ok(())
    }

    pub fn clear(&mut self) -> Result<(), String> {
        if let Some(engine) = &self.engine {
            return engine.send(Command::Clear);
        } else {
            self.history.clear();
            self.counts = DataCounts::default();
            self.data_bytes = 0;
        }
        self.refresh_status()?;
        self.reload_history()
    }

    pub fn open(&mut self, id: &str) -> Result<(), String> {
        self.visit(id, HistoryAction::Open)
    }

    pub fn test_notification(&self, settings: &AppSettings) -> Result<(), String> {
        let Some(engine) = &self.engine else {
            return Ok(());
        };
        let request =
            notifications::test_request(language(settings), settings.notification_sound_enabled);
        notifications::show(&request, &engine.directory, engine.tx.clone(), Event::Show)
    }
}

fn checked_announcement(record: &NotificationRecord) -> Result<url::Url, String> {
    const INVALID: &str = "Invalid Steam announcement link";
    let news = record.steam_news.as_ref().ok_or(INVALID)?;
    let url = checked_url(&news.announcement_url)?;
    let app = giveaway_scout_core::steam_store_app_id(&record.url).ok_or(INVALID)?;
    let numeric = |id: &str| {
        id.bytes().all(|b| b.is_ascii_digit()) && id.parse::<u64>().is_ok_and(|n| n != 0)
    };
    let path: Vec<_> = url.path().split('/').collect();
    let valid_path = match (url.host_str(), path.as_slice()) {
        (Some("steamcommunity.com"), ["", "ogg", game, "announcements", "detail", id]) => {
            numeric(game) && game.parse::<u64>() == Ok(app) && numeric(id)
        }
        (
            Some("store.steampowered.com"),
            [
                "",
                "news",
                "externalpost",
                "steam_community_announcements",
                id,
            ],
        ) => numeric(id),
        _ => false,
    };
    if !valid_path
        || url.scheme() != "https"
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(INVALID.into());
    }
    Ok(url)
}

fn checked_url(value: &str) -> Result<url::Url, String> {
    let url = url::Url::parse(value).map_err(message)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(
            "Only HTTP and HTTPS giveaway links without credentials can be opened".to_owned(),
        );
    }
    Ok(url)
}
