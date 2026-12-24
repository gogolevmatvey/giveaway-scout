//! Compiled only with ui-tests; all OS effects stay inside a runner-created temp root.
use std::{
    cell::RefCell,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock, mpsc},
    time::{Duration, Instant},
};

use giveaway_scout_core::sources::{
    EPIC_GAMES_STORE_FEED_ENDPOINT, FREE_STEAM_KEYS_DLC_FEED_URL, GAMER_POWER_DLC_FEED_URL,
    GAMER_POWER_FEED_URL, GAMES_FOR_FARM_FEED_URL, STEAM_DB_FEED_URL, STEAM_DB_STORE_REGION_URL,
    ZEROS_FEED_URL, epic_games_store_feed_url,
};
use giveaway_scout_core::{
    AppSettings, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, InitialSyncMode,
    PageFetchError, PageFetcher, SourceFailure, SourceFailureReason,
};
use serde::{Deserialize, Serialize};
use tauri::Manager;

pub(crate) const IDENTIFIER: &str = "com.giveawayscout.desktop.e2e.dev";
const MARKER: &str = "Giveaway Scout isolated UI tests v1\n";
static PROFILE: OnceLock<Profile> = OnceLock::new();
static ATTENTION_RACE_CLAIM: Mutex<()> = Mutex::new(());

struct AttentionRace {
    token: String,
    finished: mpsc::Sender<()>,
}

thread_local! {
    // sync_attention has no await points, so its before/after hooks always run
    // on this same worker. Other source completions cannot satisfy its guard.
    static ATTENTION_RACE: RefCell<Option<AttentionRace>> = const { RefCell::new(None) };
}

pub(crate) struct Profile {
    pub root: PathBuf,
    pub port: u16,
    events_lock: Mutex<()>,
    preview_diagnostic: Option<PreviewDiagnostic>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PreviewDiagnosticConfig {
    token: String,
    ttl_seconds: u64,
    #[serde(default)]
    taskbar_preview: bool,
}

struct PreviewDiagnostic {
    config: PreviewDiagnosticConfig,
    started: Instant,
    phase: Mutex<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewCheck {
    token: String,
    phase: String,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Scenario {
    Baseline,
    NewGiveaway,
    SourceFailure,
    GamesForFarmFailure,
    GamesForFarmInvalidFeed,
    GamesForFarmEmpty,
    GamesForFarmHiddenAdult,
    GamesForFarmTurtle,
    GamesForFarmTurtleArchived,
    ZerosGiveaway,
    ZerosConnectionLimit,
    OrderFirst,
    OrderSecond,
    FreeSteamKeysGiveaway,
    FreeSteamKeysFailure,
    CrossSourceGiveaway,
    GamerPowerGiveaways,
    EpicGamesStoreGiveaways,
    EpicStoreOverlap,
    SteamDbGiveaways,
    SlowGivee,
    NotificationTitles,
    SteamPairs,
    MobileSkipped,
    MobileEnabled,
    DlcGiveaway,
    FanaticalGamerPower,
    FanaticalOverlap,
    FanaticalDirect,
    FanaticalAll,
    FanaticalFailure,
    FanaticalTimeout,
    FanaticalConnection,
    LargeHistory,
    LargeHistoryNew,
}

const LETTER_QUEST_GAMER_POWER: &str =
    "https://www.gamerpower.com/open/letter-quest-grimm-s-journey-remastered-steam-key-giveaway";
const LETTER_QUEST_FREE_STEAM_KEYS: &str =
    "https://www.freesteamkeys.com/open/letter-quest-grimm-s-journey-remastered";
const LETTER_QUEST_SLUG: &str = "letter-quest-grimms-journey-remastered";
const LETTER_QUEST_END: &str = "2099-12-15T14:00:00Z";
const VAMPIRE_GAMER_POWER: &str = "https://www.gamerpower.com/open/vampire-party-steam-giveaway";
const VAMPIRE_FREE_STEAM_KEYS: &str = "https://www.freesteamkeys.com/open/vampire-party";
const BREATHEDGE_GAMER_POWER: &str =
    "https://www.gamerpower.com/open/breathedge-steam-key-giveaway";
const BREATHEDGE_FREE_STEAM_KEYS: &str = "https://www.freesteamkeys.com/open/breathedge-steam-keys";

fn read_scenario(root: &Path) -> Result<Scenario, String> {
    let bytes = fs::read(root.join("scenario.json")).map_err(|error| error.to_string())?;
    serde_json::from_slice(&bytes).map_err(|error| error.to_string())
}

pub(crate) fn fanatical_deadline(slug: &str) -> Option<String> {
    match slug {
        LETTER_QUEST_SLUG => Some(LETTER_QUEST_END.to_owned()),
        "breathedge" => Some("2099-12-20T14:00:00Z".into()),
        _ => None,
    }
}

pub(crate) fn fanatical_items() -> Result<Vec<GiveawayItem>, SourceFailure> {
    let failure = |reason, message| SourceFailure {
        source: GiveawaySource::Fanatical,
        reason,
        message,
    };
    let scenario = read_scenario(&profile().root)
        .map_err(|message| failure(SourceFailureReason::Unknown, message))?;
    match scenario {
        Scenario::FanaticalDirect | Scenario::FanaticalAll => Ok(vec![GiveawayItem {
            source: GiveawaySource::Fanatical,
            source_id: format!("{LETTER_QUEST_SLUG}:{LETTER_QUEST_END}"),
            title: "Letter Quest: Grimm's Journey Remastered".into(),
            url: format!("https://www.fanatical.com/en/game/{LETTER_QUEST_SLUG}"),
            store: GameStore::Steam,
            kind: GiveawayKind::Giveaway,
            mobile_platforms: Default::default(),
            is_dlc: false,
            details: Some(LETTER_QUEST_END.into()),
        }]),
        Scenario::FanaticalFailure => Err(failure(
            SourceFailureReason::InvalidFeed,
            "UI_TEST_FANATICAL_INVALID".into(),
        )),
        Scenario::FanaticalTimeout => Err(failure(
            SourceFailureReason::Timeout,
            "UI_TEST_FANATICAL_TIMEOUT".into(),
        )),
        Scenario::FanaticalConnection => Err(failure(
            SourceFailureReason::Connection,
            "UI_TEST_FANATICAL_CONNECTION".into(),
        )),
        _ => Ok(Vec::new()),
    }
}

#[derive(Serialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum Event<'a> {
    PreviewDiagnostic {
        token: &'a str,
        stage: &'a str,
        phase: &'a str,
        utc: String,
        elapsed_ms: u128,
        details: serde_json::Value,
    },
    Notification {
        title: &'a str,
        activation: Option<&'a str>,
        sound: bool,
    },
    OpenUrl {
        url: &'a str,
    },
    Attention {
        unread: u64,
    },
    AttentionWindowQuery {
        focused: bool,
    },
    AttentionRaceStarted {
        token: &'a str,
    },
    AttentionRaceMainThreadEntered {
        token: &'a str,
        background_worker: bool,
    },
    AttentionRaceMainThreadPolled {
        token: &'a str,
        unread: u64,
        history_records: usize,
    },
    AttentionRaceCompleted {
        token: &'a str,
        focused: bool,
    },
    AttentionRaceFailed {
        token: &'a str,
        message: &'a str,
    },
}

pub(crate) fn validate_root(root: &Path, temp: &Path) -> Result<PathBuf, String> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let temp = temp.canonicalize().map_err(|e| e.to_string())?;
    let name = root
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("invalid test root")?;
    let suffix = name
        .strip_prefix("giveaway-scout-e2e-")
        .ok_or("invalid test root prefix")?;
    uuid::Uuid::parse_str(suffix).map_err(|_| "test root must contain a UUID")?;
    if root.parent() != Some(temp.as_path()) || !root.is_dir() {
        return Err("test root must be an immediate child of the OS temp directory".into());
    }
    let marker = root.join(".giveaway-scout-ui-test");
    if fs::symlink_metadata(&marker)
        .map_err(|e| e.to_string())?
        .file_type()
        .is_symlink()
        || fs::read_to_string(marker).map_err(|e| e.to_string())? != MARKER
    {
        return Err("missing test root ownership marker".into());
    }
    // Never follow pre-existing profile subdirectory links into a real profile.
    for name in [
        "data",
        "logs",
        "webview",
        "events.jsonl",
        "scenario.json",
        "preview-diagnostic.json",
        "preview-check.json",
        "preview-capture.json",
    ] {
        let path = root.join(name);
        if path.exists()
            && (fs::symlink_metadata(&path)
                .map_err(|e| e.to_string())?
                .file_type()
                .is_symlink()
                || !path
                    .canonicalize()
                    .map_err(|e| e.to_string())?
                    .starts_with(&root))
        {
            return Err("test profile contains a link outside its root".into());
        }
    }
    Ok(root)
}

pub(crate) fn initialize(identifier: &str) -> Result<&'static Profile, String> {
    if identifier != IDENTIFIER {
        return Err("ui-tests requires the dedicated Tauri config".into());
    }
    let root =
        std::env::var_os("GIVEAWAY_SCOUT_UI_ROOT").ok_or("missing GIVEAWAY_SCOUT_UI_ROOT")?;
    let root = validate_root(Path::new(&root), &std::env::temp_dir())?;
    let port: u16 = std::env::var("TAURI_WEBDRIVER_PORT")
        .map_err(|_| "missing test WebDriver port")?
        .parse()
        .map_err(|_| "invalid test WebDriver port")?;
    if port < 1024 {
        return Err("test WebDriver port must be unprivileged".into());
    }
    for name in ["data", "logs", "webview"] {
        fs::create_dir_all(root.join(name)).map_err(|e| e.to_string())?;
    }
    let preview_diagnostic = match read_preview_file(&root.join("preview-diagnostic.json"))? {
        Some(contents) => {
            let config = parse_preview_diagnostic_config(&contents)?;
            Some(PreviewDiagnostic {
                config,
                started: Instant::now(),
                phase: Mutex::new("startup".into()),
            })
        }
        None => None,
    };
    PROFILE
        .set(Profile {
            root,
            port,
            events_lock: Mutex::new(()),
            preview_diagnostic,
        })
        .map_err(|_| "test profile already initialized")?;
    preview_diagnostic_record("diagnostic-started", serde_json::json!({}));
    Ok(profile())
}

fn parse_preview_diagnostic_config(contents: &[u8]) -> Result<PreviewDiagnosticConfig, String> {
    let config: PreviewDiagnosticConfig =
        serde_json::from_slice(contents).map_err(|error| error.to_string())?;
    uuid::Uuid::parse_str(&config.token).map_err(|_| "invalid preview diagnostic token")?;
    if !(1..=600).contains(&config.ttl_seconds) {
        return Err("preview diagnostic lifetime must be between 1 and 600 seconds".into());
    }
    Ok(config)
}

fn parse_preview_check(contents: &[u8], token: &str, active: bool) -> Result<PreviewCheck, String> {
    let request: PreviewCheck =
        serde_json::from_slice(contents).map_err(|error| error.to_string())?;
    if !active
        || request.token != token
        || request.phase.is_empty()
        || request.phase.len() > 64
        || !request
            .phase
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err("expired diagnostic, invalid token or phase".into());
    }
    Ok(request)
}

fn read_preview_file(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    if !metadata.file_type().is_file() || metadata.file_type().is_symlink() || metadata.len() > 1024
    {
        return Err("preview diagnostic input must be a small owned regular file".into());
    }
    fs::read(path).map(Some).map_err(|error| error.to_string())
}

pub(crate) fn preview_diagnostic_enabled() -> bool {
    profile().preview_diagnostic.is_some()
}

pub(crate) fn taskbar_preview_enabled() -> bool {
    profile()
        .preview_diagnostic
        .as_ref()
        .is_some_and(|diagnostic| diagnostic.config.taskbar_preview)
}

/// Inserted before application JS only in an explicitly opted-in, owned UI-test profile.
pub(crate) fn preview_diagnostic_init_script() -> String {
    let diagnostic = profile().preview_diagnostic.as_ref().unwrap();
    format!(
        "window.__GIVEAWAY_SCOUT_PREVIEW_DIAGNOSTIC__ = {};",
        serde_json::json!({
            "token": diagnostic.config.token,
            "ttlSeconds": diagnostic.config.ttl_seconds,
        })
    )
}

pub(crate) fn preview_diagnostic_record(stage: &str, details: serde_json::Value) {
    let Some(diagnostic) = profile().preview_diagnostic.as_ref() else {
        return;
    };
    if diagnostic.started.elapsed() >= Duration::from_secs(diagnostic.config.ttl_seconds) {
        return;
    }
    let Ok(phase) = diagnostic.phase.lock() else {
        return;
    };
    if let Err(error) = record(Event::PreviewDiagnostic {
        token: &diagnostic.config.token,
        stage,
        phase: &phase,
        utc: giveaway_scout_runtime::now_utc(),
        elapsed_ms: diagnostic.started.elapsed().as_millis(),
        details,
    }) {
        log::warn!("preview diagnostic could not write its trace: {error}");
    }
}

#[tauri::command]
pub(crate) fn record_preview_diagnostic(token: String, stage: String, details: serde_json::Value) {
    let Some(diagnostic) = profile().preview_diagnostic.as_ref() else {
        return;
    };
    if token == diagnostic.config.token
        && stage.starts_with("frontend-")
        && stage.len() <= 80
        && serde_json::to_vec(&details).is_ok_and(|value| value.len() <= 16_384)
    {
        preview_diagnostic_record(&stage, details);
    }
}

/// Observe a bounded file trigger without evaluating JS, querying a native window,
/// or connecting WebDriver. It uses the same runtime entry point as Check now.
pub(crate) fn start_preview_diagnostic_watcher(app: &tauri::AppHandle) {
    if !preview_diagnostic_enabled() {
        return;
    }
    #[cfg(windows)]
    start_webview_capture_watcher(app.clone());
    let runtime = app.state::<crate::MonitorState>().runtime.clone();
    tauri::async_runtime::spawn(async move {
        let diagnostic = profile().preview_diagnostic.as_ref().unwrap();
        let trigger_path = profile().root.join("preview-check.json");
        preview_diagnostic_record("watcher-ready", serde_json::json!({}));
        while diagnostic.started.elapsed() < Duration::from_secs(diagnostic.config.ttl_seconds) {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let contents = match read_preview_file(&trigger_path) {
                Ok(Some(contents)) => contents,
                Ok(None) => continue,
                Err(error) => {
                    preview_diagnostic_record(
                        "backend-check-rejected",
                        serde_json::json!({"error":error}),
                    );
                    return;
                }
            };
            let request = parse_preview_check(
                &contents,
                &diagnostic.config.token,
                diagnostic.started.elapsed() < Duration::from_secs(diagnostic.config.ttl_seconds),
            );
            // Claim each request once; malformed requests stop the watcher too.
            if let Err(error) = fs::remove_file(&trigger_path) {
                preview_diagnostic_record(
                    "backend-check-rejected",
                    serde_json::json!({"error":error.to_string()}),
                );
                return;
            }
            let request = match request {
                Ok(request) => request,
                Err(error) => {
                    preview_diagnostic_record(
                        "backend-check-rejected",
                        serde_json::json!({"error":error}),
                    );
                    return;
                }
            };
            if let Ok(mut phase) = diagnostic.phase.lock() {
                *phase = request.phase;
            }
            preview_diagnostic_record("backend-check-request", serde_json::json!({}));
            let result = runtime.check_now().await;
            preview_diagnostic_record(
                "backend-check-start-result",
                serde_json::json!({"result":result}),
            );
        }
    });
}

#[cfg(windows)]
fn start_webview_capture_watcher(app: tauri::AppHandle) {
    tauri::async_runtime::spawn(async move {
        let diagnostic = profile().preview_diagnostic.as_ref().unwrap();
        let lifetime = Duration::from_secs(diagnostic.config.ttl_seconds);
        let trigger = profile().root.join("preview-capture.json");
        while diagnostic.started.elapsed() < lifetime {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let capture = || -> Result<bool, String> {
                let Some(contents) = read_preview_file(&trigger)? else {
                    return Ok(false);
                };
                fs::remove_file(&trigger).map_err(|error| error.to_string())?;
                let request = parse_preview_check(
                    &contents,
                    &diagnostic.config.token,
                    diagnostic.started.elapsed() < lifetime,
                )?;
                if !diagnostic
                    .phase
                    .lock()
                    .is_ok_and(|phase| *phase == request.phase)
                {
                    return Err("preview capture request did not match the current phase".into());
                }
                let window = app
                    .get_webview_window("main")
                    .ok_or("missing main webview")?;
                preview_diagnostic_record("webview-capture-request", serde_json::json!({}));
                window
                    .with_webview(|platform| {
                        crate::windows_taskbar_preview::capture_png(platform, |result| {
                            match result.and_then(|png| save_webview_capture(&png)) {
                                Ok(bytes) => preview_diagnostic_record(
                                    "webview-capture-completed",
                                    serde_json::json!({"file":"webview-capture.png", "bytes":bytes}),
                                ),
                                Err(error) => record_webview_capture_error(error),
                            }
                        });
                    })
                    .map_err(|error| error.to_string())?;
                Ok(true)
            };
            match capture() {
                Ok(false) => continue,
                Ok(true) => return,
                Err(error) => {
                    record_webview_capture_error(error);
                    return;
                }
            }
        }
    });
}

#[cfg(windows)]
fn record_webview_capture_error(error: String) {
    preview_diagnostic_record("webview-capture-error", serde_json::json!({"error":error}));
}

#[cfg(windows)]
fn save_webview_capture(png: &[u8]) -> Result<usize, String> {
    if !png.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("WebView2 capture did not return a complete PNG".into());
    }

    let temporary = profile().root.join("webview-capture.pending");
    let output = profile().root.join("webview-capture.png");
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|error| error.to_string())?;
    file.write_all(png).map_err(|error| error.to_string())?;
    drop(file);
    fs::rename(temporary, output).map_err(|error| error.to_string())?;
    Ok(png.len())
}

pub(crate) fn profile() -> &'static Profile {
    PROFILE
        .get()
        .expect("test profile must be validated before app startup")
}

pub(crate) fn log_directory(settings: &AppSettings) -> PathBuf {
    owned_log_directory(&profile().root, settings.log_directory.as_deref())
}

fn owned_log_directory(root: &Path, requested: Option<&str>) -> PathBuf {
    // A native picker may select another directory in this owned profile, but
    // test settings can never redirect a writer into the installed app's data.
    if let Some(requested) = requested {
        let requested = Path::new(requested);
        if requested.is_absolute()
            && let Ok(resolved) = requested.canonicalize()
            && resolved.starts_with(root)
        {
            return resolved;
        }
    }
    root.join("logs")
}

#[tauri::command]
pub(crate) fn get_ui_test_identity() -> serde_json::Value {
    serde_json::json!({
        "processId": std::process::id(),
        "profileId": profile().root.file_name().unwrap().to_str().unwrap(),
    })
}

pub(crate) fn epic_games_region() -> Option<String> {
    std::env::var("GIVEAWAY_SCOUT_UI_EPIC_GAMES_REGION")
        .ok()
        .filter(|value| !value.is_empty())
}

pub(crate) fn offer_startup_setup() -> bool {
    std::env::var("GIVEAWAY_SCOUT_UI_OFFER_STARTUP_SETUP").as_deref() == Ok("1")
        && std::env::var("GIVEAWAY_SCOUT_UI_UNCONFIGURED").as_deref() == Ok("1")
}

pub(crate) fn seed_settings() -> AppSettings {
    AppSettings {
        initial_sync_mode: if std::env::var("GIVEAWAY_SCOUT_UI_UNCONFIGURED").as_deref() == Ok("1")
        {
            None
        } else {
            Some(InitialSyncMode::Silent)
        },
        language_code: Some("en".into()),
        steam_country: epic_games_region(),
        ..AppSettings::defaults_for_epic_country(epic_games_region().as_deref())
    }
}

pub(crate) fn record(event: Event<'_>) -> Result<(), String> {
    let profile = profile();
    let _guard = profile
        .events_lock
        .lock()
        .map_err(|_| "test events lock unavailable")?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(profile.root.join("events.jsonl"))
        .map_err(|e| e.to_string())?;
    let line = serde_json::to_vec(&event).map_err(|e| e.to_string())?;
    file.write_all(&line)
        .and_then(|()| file.write_all(b"\n"))
        .map_err(|e| e.to_string())
}

/// Arrange the exact historic lock inversion in a real Tauri event loop. The
/// runner arms this only after the silent baseline in an isolated profile.
/// The main thread starts the real storage/history/logging commands before the
/// source worker proceeds to the production is_focused getter. A caller still
/// holding the database would block both threads. No timing sleeps decide the
/// ordering, and a watchdog terminates only this validated test process if the
/// old cycle is reintroduced.
pub(crate) fn before_attention_window_query(app: &tauri::AppHandle) -> Result<(), String> {
    let token = {
        let _claim = ATTENTION_RACE_CLAIM
            .lock()
            .map_err(|_| "attention regression claim lock unavailable")?;
        let arm = profile().root.join("attention-race-arm.json");
        let contents = match fs::read(&arm) {
            Ok(contents) => contents,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.to_string()),
        };
        let token: String = serde_json::from_slice(&contents).map_err(|e| e.to_string())?;
        uuid::Uuid::parse_str(&token).map_err(|_| "invalid attention regression token")?;
        fs::remove_file(arm).map_err(|e| e.to_string())?;
        token
    };
    record(Event::AttentionRaceStarted { token: &token })?;
    let (finished, watchdog) = mpsc::channel();
    let watchdog_token = token.clone();
    std::thread::spawn(move || {
        if matches!(
            watchdog.recv_timeout(Duration::from_secs(20)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            let message = "real window attention/storage regression timed out";
            let _ = record(Event::AttentionRaceFailed {
                token: &watchdog_token,
                message,
            });
            eprintln!("UI_TEST_ATTENTION_DEADLOCK: {message} ({watchdog_token})");
            std::process::exit(86);
        }
    });
    ATTENTION_RACE.with(|race| {
        *race.borrow_mut() = Some(AttentionRace {
            token: token.clone(),
            finished,
        });
    });
    let (entered, main_thread_entered) = mpsc::sync_channel(1);
    let main_app = app.clone();
    let source_thread = std::thread::current().id();
    app.run_on_main_thread(move || {
        let result = (|| {
            let background_worker = source_thread != std::thread::current().id();
            record(Event::AttentionRaceMainThreadEntered {
                token: &token,
                background_worker,
            })?;
            // This acknowledgement precedes the storage lock. If the source
            // worker owns it, this main thread cannot service is_focused.
            entered.send(()).map_err(|error| error.to_string())?;
            if !background_worker {
                return Err("attention regression must start on a background worker".to_owned());
            }
            let snapshot = crate::get_storage_snapshot(main_app.state(), main_app.state())?;
            let history = crate::get_notification_history(main_app.state())?;
            crate::get_logging_state(main_app.state(), main_app.state())?;
            record(Event::AttentionRaceMainThreadPolled {
                token: &token,
                unread: snapshot.counts.unread_notifications,
                history_records: history.len(),
            })
        })();
        if let Err(message) = result {
            let _ = record(Event::AttentionRaceFailed {
                token: &token,
                message: &message,
            });
        }
    })
    .map_err(|error| error.to_string())?;
    main_thread_entered
        .recv_timeout(Duration::from_secs(5))
        .map_err(|error| error.to_string())
}

pub(crate) fn after_attention_window_query(focused: bool) -> Result<(), String> {
    record(Event::AttentionWindowQuery { focused })?;
    ATTENTION_RACE.with(|race| {
        if let Some(race) = race.borrow_mut().take() {
            record(Event::AttentionRaceCompleted {
                token: &race.token,
                focused,
            })?;
            race.finished.send(()).map_err(|error| error.to_string())?;
        }
        Ok(())
    })
}

#[derive(Clone)]
pub(crate) struct UiPageFetcher {
    root: PathBuf,
}

impl UiPageFetcher {
    pub(crate) fn with_policy(_timeout: u32, _retries: u32) -> Result<Self, PageFetchError> {
        Ok(Self {
            root: profile().root.clone(),
        })
    }
}

fn large_history_page(include_new: bool) -> String {
    let mut html = include_str!("../ui-fixtures/givee-baseline.html").to_owned();
    if include_new {
        html.push_str("<a class=\"event-card\" href=\"/event/990240\"><div class=\"event-title\">New arrival while reading older history</div><i class=\"event-platform-steam\"></i></a>");
    }
    for index in 0..240 {
        let extra = if index % 5 == 0 {
            " — A long title with spaces для проверки переноса".repeat(7)
        } else {
            String::new()
        };
        html.push_str(&format!(
            "<a class=\"event-card\" href=\"/event/{}\"><div class=\"event-title\">History fixture {index}{extra}</div><i class=\"event-platform-steam\"></i></a>",
            990000 + index
        ));
    }
    html
}

impl PageFetcher for UiPageFetcher {
    async fn get_text(&self, url: &str) -> Result<String, PageFetchError> {
        let scenario = read_scenario(&self.root).map_err(PageFetchError::Message)?;
        if url == "https://givee.club/ru" && matches!(scenario, Scenario::SlowGivee) {
            tokio::time::sleep(std::time::Duration::from_secs(4)).await;
        }
        match url {
            url if url.starts_with(EPIC_GAMES_STORE_FEED_ENDPOINT) => {
                let product = if url == epic_games_store_feed_url("US") {
                    match scenario {
                        Scenario::EpicGamesStoreGiveaways | Scenario::MobileEnabled => {
                            Some(("bread-and-fred", "Bread and Fred", "bread-and-fred-1db362"))
                        }
                        Scenario::EpicStoreOverlap => {
                            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                            Some(("strange-antiquities", "Strange Antiquities", "strange-antiquities"))
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                let offers = match product {
                    Some((id, title, slug)) => serde_json::json!([{
                        "id": id,
                        "namespace": "fixture",
                        "title": title,
                        "offerType": "BASE_GAME",
                        "catalogNs": {
                            "mappings": [{"pageSlug": slug, "pageType": "productHome"}]
                        },
                        "price": {"totalPrice": {"originalPrice": 1499, "discountPrice": 0}},
                        "promotions": {"promotionalOffers": [{"promotionalOffers": [{
                            "startDate": "2024-01-01T00:00:00Z",
                            "endDate": "2099-01-01T00:00:00Z",
                            "discountSetting": {"discountType": "PERCENTAGE", "discountPercentage": 0}
                        }]}]}
                    }]),
                    None => serde_json::json!([]),
                };
                Ok(
                    serde_json::json!({"data": {"Catalog": {"searchStore": {"elements": offers}}}})
                        .to_string(),
                )
            }
            STEAM_DB_FEED_URL if matches!(scenario, Scenario::SteamDbGiveaways) => {
                Ok(serde_json::json!({"feed": [{
                    "post": {
                        "author": {"did": "did:plc:5rpt2nfpjlfmrncbbrgoucm5"},
                        "record": {
                            "text": "Hexologic is free to keep on Steam",
                            "createdAt": giveaway_scout_runtime::now_utc(),
                            "facets": [{"features": [{
                                "$type": "app.bsky.richtext.facet#link",
                                "uri": "https://store.steampowered.com/app/785890/"
                            }]}]
                        }
                    }
                }]})
                .to_string())
            }
            STEAM_DB_FEED_URL => Ok(r#"{"feed":[]}"#.into()),
            STEAM_DB_STORE_REGION_URL => {
                Ok(r#"<div id="application_config" data-config='{"COUNTRY":"US"}'></div>"#.into())
            }
            url if url
                .starts_with("https://api.steampowered.com/IStoreBrowseService/GetItems/v1/") =>
            {
                let expires = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("current time is after the Unix epoch")
                    .as_secs()
                    + 2 * 86_400;
                Ok(serde_json::json!({"response": {"store_items": [{
                    "item_type": 0, "id": 785890, "success": 1, "visible": true,
                    "name": "Hexologic", "appid": 785890, "type": 0,
                    "purchase_options": [{
                        "packageid": 2000001, "final_price_in_cents": "0",
                        "is_free_to_keep": true, "free_to_keep_ends": expires
                    }]
                }]}})
                .to_string())
            }
            GAMER_POWER_DLC_FEED_URL if matches!(scenario, Scenario::DlcGiveaway) => Ok(
                serde_json::json!([{
                    "id": 9989, "type": "DLC", "status": "Active", "title": "Cosmetic Pack",
                    "platforms": "PC, Steam",
                    "instructions": "Activate a Product on Steam to redeem your Steam key.",
                    "open_giveaway_url": "https://www.gamerpower.com/open/cosmetic-pack"
                }]).to_string(),
            ),
            FREE_STEAM_KEYS_DLC_FEED_URL | GAMER_POWER_DLC_FEED_URL => Ok("[]".into()),
            GAMER_POWER_FEED_URL
                if matches!(
                    scenario,
                    Scenario::FanaticalGamerPower | Scenario::FanaticalOverlap | Scenario::FanaticalAll
                ) =>
            {
                Ok(serde_json::json!([{
                    "id": 3843,
                    "title": "Letter Quest: Grimm's Journey Remastered Steam Key Giveaway",
                    "type": "Game",
                    "platforms": "PC, Steam",
                    "status": "Active",
                    "open_giveaway_url": LETTER_QUEST_GAMER_POWER
                }])
                .to_string())
            }
            GAMER_POWER_FEED_URL if matches!(scenario, Scenario::SteamPairs) => Ok(
                serde_json::json!([{
                    "id": 3896, "title": "Vampire Party (Steam) Giveaway",
                    "type": "Game", "platforms": "PC, Steam", "status": "Active",
                    "open_giveaway_url": VAMPIRE_GAMER_POWER
                }, {
                    "id": 2994, "title": "Breathedge (Steam) Key Giveaway",
                    "type": "Game", "platforms": "PC, Steam", "status": "Active",
                    "open_giveaway_url": BREATHEDGE_GAMER_POWER
                }]).to_string(),
            ),
            GAMER_POWER_FEED_URL if matches!(scenario, Scenario::MobileSkipped | Scenario::MobileEnabled) => {
                let mut offers = vec![serde_json::json!({
                    "id": 3887, "title": "Horn (Mobile) Giveaway", "type": "Game",
                    "platforms": "Android, iOS", "status": "Active",
                    "open_giveaway_url": "https://www.gamerpower.com/open/horn-mobile-giveaway"
                })];
                if matches!(scenario, Scenario::MobileEnabled) {
                    offers.push(serde_json::json!({
                        "id": 3889, "title": "The Dark Meadow (Mobile) Giveaway", "type": "Game",
                        "platforms": "Epic Games Store, Android, iOS", "status": "Active",
                        "open_giveaway_url": "https://www.gamerpower.com/open/the-dark-meadow-mobile-giveaway"
                    }));
                }
                Ok(serde_json::Value::Array(offers).to_string())
            }
            GAMER_POWER_FEED_URL if matches!(scenario, Scenario::EpicStoreOverlap) => Ok(
                serde_json::json!([{
                    "id": 903003,
                    "title": "STRANGE ANTIQUITIES (Epic Games) Giveaway",
                    "type": "Game",
                    "platforms": "PC, Epic Games Store",
                    "status": "Active",
                    "open_giveaway_url": "https://www.gamerpower.com/open/strange-antiquities-giveaway"
                }])
                .to_string(),
            ),
            GAMER_POWER_FEED_URL => Ok(if matches!(scenario, Scenario::GamerPowerGiveaways) {
                include_str!("../ui-fixtures/gamer-power-games.json").into()
            } else {
                "[]".into()
            }),
            "https://givee.club/ru"
                if matches!(scenario, Scenario::LargeHistory | Scenario::LargeHistoryNew) =>
            {
                Ok(large_history_page(matches!(
                    scenario,
                    Scenario::LargeHistoryNew
                )))
            }
            "https://givee.club/ru" if matches!(scenario, Scenario::SourceFailure) => Err(
                PageFetchError::Connection("UI_TEST_SOURCE_UNAVAILABLE".into()),
            ),
            "https://givee.club/ru"
                if matches!(scenario, Scenario::OrderFirst | Scenario::OrderSecond) =>
            {
                let first = include_str!("../ui-fixtures/givee-order-first.html");
                Ok(if matches!(scenario, Scenario::OrderSecond) {
                    format!(
                        "{}{first}",
                        include_str!("../ui-fixtures/givee-order-second.html")
                    )
                } else {
                    first.into()
                })
            }
            "https://givee.club/ru" => {
                let base = include_str!("../ui-fixtures/givee-baseline.html");
                if matches!(scenario, Scenario::NotificationTitles) {
                    return Ok(format!(
                        "{base}{}",
                        include_str!("../ui-fixtures/givee-notification-titles.html")
                    ));
                }
                if matches!(scenario, Scenario::EpicStoreOverlap) {
                    return Ok(format!(
                        "{base}{}",
                        r#"<a class="event-card" href="/event/900004"><div class="event-title">STRANGE ANTIQUITIES</div><i class="event-platform-epicgames"></i></a>"#
                    ));
                }
                Ok(
                    if matches!(
                        scenario,
                        Scenario::NewGiveaway | Scenario::CrossSourceGiveaway | Scenario::SlowGivee
                    ) {
                        format!("{base}{}", include_str!("../ui-fixtures/givee-new.html"))
                    } else {
                        base.into()
                    },
                )
            }
            "https://give.gamesforfarm.com/game?n=700"
            | "https://give.gamesforfarm.com/game?n=3"
            | "https://give.gamesforfarm.com/game?n=900"
            | "https://give.gamesforfarm.com/game?n=1"
                if matches!(scenario, Scenario::OrderFirst | Scenario::OrderSecond) =>
            {
                Ok(r#"<div class="game__content__vertical-buttons"><a class="vertical-button" href="https://store.steampowered.com/app/100/">Steam</a></div>"#.into())
            }
            GAMES_FOR_FARM_FEED_URL
                if matches!(scenario, Scenario::OrderFirst | Scenario::OrderSecond) =>
            {
                let first = include_str!("../ui-fixtures/gff-order-first.html");
                Ok(if matches!(scenario, Scenario::OrderSecond) {
                    format!(
                        "{}{first}",
                        include_str!("../ui-fixtures/gff-order-second.html")
                    )
                } else {
                    first.into()
                })
            }
            GAMES_FOR_FARM_FEED_URL if matches!(scenario, Scenario::GamesForFarmFailure) => {
                Err(PageFetchError::Connection(format!(
                    "{GAMES_FOR_FARM_FEED_URL}: error sending request: connection reset by peer (os error 10054)"
                )))
            }
            GAMES_FOR_FARM_FEED_URL if matches!(scenario, Scenario::GamesForFarmInvalidFeed) => {
                Ok("<html><body>UI_TEST_UNRECOGNIZED_FEED</body></html>".into())
            }
            GAMES_FOR_FARM_FEED_URL if matches!(scenario, Scenario::GamesForFarmEmpty) => {
                Ok(include_str!(
                    "../crates/giveaway-scout-core/tests/fixtures/html/games-for-farm-empty-en.html"
                )
                .into())
            }
            "https://give.gamesforfarm.com/game?n=206" => match scenario {
                Scenario::GamesForFarmTurtleArchived => Ok(include_str!(
                    "../crates/giveaway-scout-core/tests/fixtures/html/games-for-farm-206.html"
                )
                .into()),
                _ => Err(PageFetchError::Timeout("Detail unavailable".into())),
            },
            GAMES_FOR_FARM_FEED_URL => {
                let baseline = include_str!("../ui-fixtures/gff-baseline.html");
                Ok(if matches!(scenario, Scenario::GamesForFarmHiddenAdult) {
                    format!(
                        "{baseline}{}",
                        include_str!("../ui-fixtures/gff-hidden-adult.html")
                    )
                } else if matches!(scenario, Scenario::GamesForFarmTurtle) {
                    format!(
                        r#"{baseline}<div class="razdachi__card">
                        <a class="card-content__title" href="/game?n=206">Catch the Turtle</a>
                        <div class="card-content__platforms"><img alt="vk"><img alt="site"></div>
                        </div>"#
                    )
                } else {
                    baseline.into()
                })
            }
            ZEROS_FEED_URL if matches!(scenario, Scenario::ZerosConnectionLimit) => {
                Err(PageFetchError::ZerosConnectionLimit)
            }
            ZEROS_FEED_URL => Ok(if matches!(scenario, Scenario::ZerosGiveaway) {
                include_str!("../ui-fixtures/zeros-new.json").into()
            } else {
                include_str!("../ui-fixtures/zeros-baseline.json").into()
            }),
            "https://www.freesteamkeys.com/api/giveaways?type=game&sort=date"
                if matches!(scenario, Scenario::FreeSteamKeysFailure) =>
            {
                Err(PageFetchError::Http {
                    status: 503,
                    message: "UI_TEST_FREESTEAMKEYS_UNAVAILABLE".into(),
                })
            }
            "https://www.freesteamkeys.com/api/giveaways?type=game&sort=date" => {
                Ok(if matches!(scenario, Scenario::FanaticalOverlap | Scenario::FanaticalAll) {
                    serde_json::json!([{
                        "id": 256,
                        "title": "Letter Quest: Grimm's Journey Remastered",
                        "type": "Game",
                        "status": "Active",
                        "giveaway_url": LETTER_QUEST_FREE_STEAM_KEYS
                    }])
                    .to_string()
                } else if matches!(scenario, Scenario::SteamPairs) {
                    serde_json::json!([{
                        "id": 299, "title": "Vampire Party", "type": "Game",
                        "status": "Active", "giveaway_url": VAMPIRE_FREE_STEAM_KEYS
                    }, {
                        "id": 298, "title": "Breathedge", "type": "Game",
                        "status": "Active", "giveaway_url": BREATHEDGE_FREE_STEAM_KEYS
                    }])
                    .to_string()
                } else if matches!(scenario, Scenario::CrossSourceGiveaway) {
                    include_str!("../ui-fixtures/free-steam-keys-givee.json").into()
                } else if matches!(
                    scenario,
                    Scenario::FreeSteamKeysGiveaway | Scenario::SlowGivee
                ) {
                    include_str!("../ui-fixtures/free-steam-keys-new.json").into()
                } else {
                    "[]".into()
                })
            }
            _ => Err(PageFetchError::Message(
                "network is forbidden in UI tests".into(),
            )),
        }
    }
}

/// Every test redirect is an explicit local fixture. Unlisted addresses never
/// leave the isolated test process or contact the live source.
pub(crate) async fn resolve_redirect(url: &str) -> Result<String, String> {
    match url {
        "https://www.gamerpower.com/open/cosmetic-pack" => {
            Ok("https://store.steampowered.com/app/9989/Cosmetic_Pack/".into())
        }
        LETTER_QUEST_GAMER_POWER | LETTER_QUEST_FREE_STEAM_KEYS => Ok(format!(
            "https://www.fanatical.com/en/game/{LETTER_QUEST_SLUG}"
        )),
        VAMPIRE_GAMER_POWER | VAMPIRE_FREE_STEAM_KEYS => {
            Ok("https://store.steampowered.com/app/5711280/Vampire_Party/".into())
        }
        BREATHEDGE_GAMER_POWER | BREATHEDGE_FREE_STEAM_KEYS => {
            Ok("https://www.fanatical.com/en/game/breathedge".into())
        }
        "https://www.freesteamkeys.com/open/e2e-givee-900003" => {
            Ok("https://givee.club/en/event/900003".into())
        }
        _ => Err("UI_TEST_REDIRECT_NOT_RESOLVED".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_diagnostics_require_a_valid_token_and_bounded_lifetime() {
        let token = uuid::Uuid::new_v4().to_string();
        for ttl in [1, 600] {
            let value =
                serde_json::to_vec(&serde_json::json!({"token":token,"ttlSeconds":ttl})).unwrap();
            assert!(parse_preview_diagnostic_config(&value).is_ok());
        }
        for value in [
            serde_json::json!({"token":"not-a-uuid","ttlSeconds":60}),
            serde_json::json!({"token":token,"ttlSeconds":0}),
            serde_json::json!({"token":token,"ttlSeconds":601}),
            serde_json::json!({"token":token,"ttlSeconds":60,"command":"anything"}),
        ] {
            assert!(parse_preview_diagnostic_config(&serde_json::to_vec(&value).unwrap()).is_err());
        }
    }

    #[test]
    fn preview_check_cannot_start_after_expiry_or_with_another_runs_token() {
        let token = uuid::Uuid::new_v4().to_string();
        let contents =
            serde_json::to_vec(&serde_json::json!({"token":token,"phase":"minimized"})).unwrap();
        assert!(parse_preview_check(&contents, &token, true).is_ok());
        assert!(parse_preview_check(&contents, &token, false).is_err());
        assert!(parse_preview_check(&contents, &uuid::Uuid::new_v4().to_string(), true).is_err());
        let contents =
            serde_json::to_vec(&serde_json::json!({"token":token,"phase":"../outside"})).unwrap();
        assert!(parse_preview_check(&contents, &token, true).is_err());
    }

    #[test]
    fn preview_input_is_a_small_regular_file_and_does_not_follow_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        assert!(read_preview_file(temp.path()).is_err());
        let regular = temp.path().join("regular.json");
        fs::write(&regular, b"{}").unwrap();
        assert_eq!(read_preview_file(&regular).unwrap(), Some(b"{}".to_vec()));
        let link = temp.path().join("link.json");
        // A Windows worker may lack CreateSymbolicLink privilege; when available,
        // check the actual reparse-point behavior rather than mocking metadata.
        if std::os::windows::fs::symlink_file(&regular, &link).is_ok() {
            assert!(read_preview_file(&link).is_err());
        }
        fs::write(&regular, vec![b' '; 1025]).unwrap();
        assert!(read_preview_file(&regular).is_err());
    }
    #[test]
    fn log_folder_selection_stays_inside_the_owned_test_profile() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let custom = root.join("custom logs");
        fs::create_dir(&custom).unwrap();
        assert_eq!(
            owned_log_directory(&root, custom.to_str()),
            custom.canonicalize().unwrap()
        );
        let outside = tempfile::tempdir().unwrap();
        for requested in [None, Some("relative"), outside.path().to_str()] {
            assert_eq!(owned_log_directory(&root, requested), root.join("logs"));
        }
        let traversal = custom.join("..").join("..");
        assert_eq!(
            owned_log_directory(&root, traversal.to_str()),
            root.join("logs")
        );
    }

    #[test]
    fn only_owned_direct_temp_children_are_accepted() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp
            .path()
            .join(format!("giveaway-scout-e2e-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        assert!(validate_root(&root, temp.path()).is_err());
        fs::write(root.join(".giveaway-scout-ui-test"), MARKER).unwrap();
        assert!(validate_root(&root, temp.path()).is_ok());
        assert!(validate_root(temp.path(), temp.path()).is_err());
        let other = tempfile::tempdir().unwrap();
        assert!(validate_root(&root, other.path()).is_err());
    }
    #[test]
    fn fixture_pages_use_the_production_parsers() {
        let mut html = include_str!("../ui-fixtures/givee-baseline.html").to_owned();
        assert_eq!(
            giveaway_scout_core::parse_givee_club(&html).unwrap().len(),
            1
        );
        html.push_str(include_str!("../ui-fixtures/givee-new.html"));
        assert_eq!(
            giveaway_scout_core::parse_givee_club(&html).unwrap().len(),
            2
        );
        assert_eq!(
            giveaway_scout_core::parse_games_for_farm(include_str!(
                "../ui-fixtures/gff-baseline.html"
            ))
            .unwrap()
            .len(),
            1
        );
        let large = giveaway_scout_core::parse_givee_club(&large_history_page(false)).unwrap();
        assert_eq!(large.len(), 241);
        assert!(large[1].title.len() > 300);
        let added = giveaway_scout_core::parse_givee_club(&large_history_page(true)).unwrap();
        assert_eq!(added.len(), 242);
        assert_eq!(added[1].title, "New arrival while reading older history");
    }

    #[test]
    fn production_identifier_is_rejected_before_any_profile_access() {
        assert!(initialize("com.giveawayscout.desktop").is_err());
        assert!(initialize("com.giveawayscout.desktop.dev").is_err());
    }

    #[test]
    fn wrong_marker_and_nested_roots_are_rejected() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp
            .path()
            .join(format!("giveaway-scout-e2e-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        fs::write(
            root.join(".giveaway-scout-ui-test"),
            "not owned by the UI runner",
        )
        .unwrap();
        assert!(validate_root(&root, temp.path()).is_err());
        fs::write(root.join(".giveaway-scout-ui-test"), MARKER).unwrap();
        let nested = root.join(format!("giveaway-scout-e2e-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join(".giveaway-scout-ui-test"), MARKER).unwrap();
        assert!(validate_root(&nested, temp.path()).is_err());
    }
}
