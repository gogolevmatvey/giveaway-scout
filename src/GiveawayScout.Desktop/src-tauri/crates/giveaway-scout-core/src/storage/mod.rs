mod campaigns;
mod cleanup;
mod epic_fallback;
mod games_for_farm;
mod games_for_farm_adult;
mod history;
mod mobile;
mod origin_waits;
mod source_status;
mod steam_news;
mod store_filters;
mod update_announcements;
mod usage_statistics;

pub use campaigns::RedirectCacheEntry;
pub use campaigns::fanatical::FanaticalRetry;
pub use campaigns::gog::{GogOffer, GogRetry, is_listing as is_gog_listing};
use campaigns::steam_packages;
pub use cleanup::CleanupReport;
pub use epic_fallback::EpicProductStatus;
pub use steam_packages::SteamCandidate;
pub use usage_statistics::UsageStatisticsRequest;

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{
    Connection, ErrorCode, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde::Serialize;
use thiserror::Error;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::models::{
    AppSettings, AutostartTarget, DataCounts, DateFormat, DiscoveryResult, GameStore, GiveawayItem,
    GiveawaySource, InitialSyncMode, LogLevels, NotificationRecord, TimeFormat,
    valid_epic_games_country, valid_store_country,
};

const TRACKING_INITIALIZED_KEY: &str = "tracking_initialized";
const FORCE_SILENT_BASELINE_KEY: &str = "force_silent_baseline";
const SOURCE_DISPLAY_ORDER_KEY: &str = "source_display_order";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FeedCoverage {
    Primary,
    Partial,
    Supplement(GiveawaySource),
    PartialSupplement(GiveawaySource),
}
const STARTUP_SETUP_PENDING_KEY: &str = "startup_setup_pending";

// A single policy for both queue snapshots and the final per-record recheck.
// Read records retain their actual delivery state, but are no longer retried.
// Parameter ?1 gates the Fanatical member on platforms with a reader adapter.
const ELIGIBLE_NOTIFICATION_SELECT: &str = r#"
SELECT history.id, history.tracking_key, history.source, history.kind,
       history.title, history.url, history.received_at_utc, history.read_at_utc,
       history.delivery_state, history.delivery_attempts, history.last_delivery_error, history.store
FROM notification_history AS history
JOIN notification_campaigns aliases ON aliases.notification_id=history.id
JOIN campaigns campaign ON campaign.id=aliases.campaign_id AND campaign.anchor_history_id=history.id
CROSS JOIN settings AS prefs
WHERE prefs.id = 1 AND history.delivery_state NOT IN ('delivered', 'suppressed')
    AND history.read_at_utc IS NULL
    AND (campaign.expires_at_utc IS NULL OR julianday(campaign.expires_at_utc) > julianday('now'))
    AND EXISTS (SELECT 1 FROM campaign_members member WHERE member.campaign_id=campaign.id
        AND ((member.source = 'giveeClub' AND prefs.givee_club_enabled)
        OR (member.source = 'gamesForFarm' AND prefs.games_for_farm_enabled)
        OR (member.source = 'zeros' AND prefs.zeros_enabled AND prefs.steam_notifications_enabled)
        OR (member.source = 'freeSteamKeys' AND prefs.free_steam_keys_enabled AND prefs.steam_notifications_enabled)
        OR (member.source = 'gamerPower' AND prefs.gamer_power_enabled)
        OR (member.source = 'epicGamesStore' AND prefs.epic_games_store_enabled
            AND prefs.epic_games_notifications_enabled AND prefs.epic_games_country IS NOT NULL)
        OR (member.source = 'fanatical' AND prefs.fanatical_enabled AND prefs.steam_notifications_enabled AND ?1)
        OR (member.source = 'steamNews' AND prefs.steam_news_enabled AND prefs.steam_notifications_enabled
            AND EXISTS (SELECT 1 FROM steam_news_offers news WHERE news.campaign_id=campaign.id
                AND news.country=prefs.steam_country AND news.status IN ('planned','overdue')))
        OR (member.source = 'steamDb' AND prefs.steam_db_enabled AND prefs.steam_notifications_enabled)))
    AND (history.store != 'steam' OR prefs.steam_notifications_enabled)
    AND (history.store != 'epicGames' OR prefs.epic_games_notifications_enabled)
    AND (campaign.epic_country IS NULL OR campaign.epic_country = prefs.epic_games_country)
    AND (history.store != 'gog' OR prefs.gog_notifications_enabled)
    AND NOT EXISTS (SELECT 1 FROM steam_package_offers p
        WHERE p.campaign_id=campaign.id AND p.country IS NOT prefs.steam_country)
    AND (prefs.dlc_notifications_enabled OR EXISTS (
        SELECT 1 FROM steam_package_offers p WHERE p.campaign_id=campaign.id AND p.claim_page_title IS NOT NULL)
        OR NOT EXISTS (
        SELECT 1 FROM campaign_members m WHERE m.campaign_id=campaign.id AND m.is_dlc))
    AND (prefs.mobile_games_notifications_enabled OR NOT EXISTS (
        SELECT 1 FROM campaign_members m WHERE m.campaign_id=campaign.id AND m.mobile_platforms!='none'))
    AND (prefs.mobile_games_notifications_enabled OR history.source!='gamerPower'
        OR NOT EXISTS (SELECT 1 FROM legacy_gamer_power_devices d WHERE d.tracking_key=history.tracking_key)
        OR EXISTS (SELECT 1 FROM campaign_members other
                   WHERE other.campaign_id=campaign.id AND other.tracking_key!=history.tracking_key))
    AND (COALESCE(history.tracking_key, '') NOT GLOB 'GamesForFarm:hidden18:*'
         OR prefs.games_for_farm_adult_notifications_enabled)
"#;

const SCHEMA: &str = r#"
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at_utc TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS app_metadata (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    check_interval_minutes INTEGER NOT NULL CHECK (check_interval_minutes >= 5),
    source_check_intervals_json TEXT NOT NULL DEFAULT '{"freeSteamKeys":60,"giveeClub":60,"gamesForFarm":60,"zeros":60}',
    http_timeout_seconds INTEGER NOT NULL DEFAULT 30 CHECK (http_timeout_seconds BETWEEN 5 AND 120),
    http_retry_count INTEGER NOT NULL DEFAULT 2 CHECK (http_retry_count BETWEEN 0 AND 5),
    givee_club_enabled INTEGER NOT NULL CHECK (givee_club_enabled IN (0, 1)),
    games_for_farm_enabled INTEGER NOT NULL CHECK (games_for_farm_enabled IN (0, 1)),
    games_for_farm_adult_notifications_enabled INTEGER NOT NULL DEFAULT 1 CHECK (games_for_farm_adult_notifications_enabled IN (0, 1)),
    zeros_enabled INTEGER NOT NULL DEFAULT 1 CHECK (zeros_enabled IN (0, 1)),
    free_steam_keys_enabled INTEGER NOT NULL DEFAULT 1 CHECK (free_steam_keys_enabled IN (0, 1)),
    gamer_power_enabled INTEGER NOT NULL DEFAULT 1 CHECK (gamer_power_enabled IN (0, 1)),
    epic_games_store_enabled INTEGER NOT NULL DEFAULT 0 CHECK (epic_games_store_enabled IN (0, 1)),
    epic_games_country TEXT,
    steam_country TEXT,
    steam_db_enabled INTEGER NOT NULL DEFAULT 1 CHECK (steam_db_enabled IN (0, 1)),
    steam_news_enabled INTEGER NOT NULL DEFAULT 0 CHECK (steam_news_enabled IN (0, 1)),
    fanatical_enabled INTEGER NOT NULL DEFAULT 0 CHECK (fanatical_enabled IN (0, 1)),
    steam_notifications_enabled INTEGER NOT NULL DEFAULT 1 CHECK (steam_notifications_enabled IN (0, 1)),
    epic_games_notifications_enabled INTEGER NOT NULL DEFAULT 1 CHECK (epic_games_notifications_enabled IN (0, 1)),
    gog_notifications_enabled INTEGER NOT NULL DEFAULT 1 CHECK (gog_notifications_enabled IN (0, 1)),
    mobile_games_notifications_enabled INTEGER NOT NULL DEFAULT 0 CHECK (mobile_games_notifications_enabled IN (0, 1)),
    dlc_notifications_enabled INTEGER NOT NULL DEFAULT 0 CHECK (dlc_notifications_enabled IN (0, 1)),
    notification_sound_enabled INTEGER NOT NULL CHECK (notification_sound_enabled IN (0, 1)),
    automatic_update_checks INTEGER NOT NULL DEFAULT 1 CHECK (automatic_update_checks IN (0, 1)),
    auto_cleanup_enabled INTEGER NOT NULL DEFAULT 1 CHECK (auto_cleanup_enabled IN (0, 1)),
    start_at_login INTEGER NOT NULL CHECK (start_at_login IN (0, 1)),
    autostart_target TEXT NOT NULL DEFAULT 'gui' CHECK (autostart_target IN ('gui', 'cli')),
    start_in_tray INTEGER NOT NULL DEFAULT 0 CHECK (start_in_tray IN (0, 1)),
    keep_running_in_tray INTEGER NOT NULL CHECK (keep_running_in_tray IN (0, 1)),
    language_code TEXT CHECK (language_code IS NULL OR language_code IN ('ru', 'en')),
    date_format TEXT NOT NULL DEFAULT 'dmy' CHECK (date_format IN ('dmy', 'mdy', 'ymd')),
    time_format TEXT NOT NULL DEFAULT 'h24' CHECK (time_format IN ('h24', 'h12')),
    verbose_logging INTEGER NOT NULL CHECK (verbose_logging IN (0, 1)),
    log_error_enabled INTEGER NOT NULL DEFAULT 1 CHECK (log_error_enabled IN (0, 1)),
    log_warn_enabled INTEGER NOT NULL DEFAULT 1 CHECK (log_warn_enabled IN (0, 1)),
    log_info_enabled INTEGER NOT NULL DEFAULT 1 CHECK (log_info_enabled IN (0, 1)),
    log_max_file_size_mb INTEGER NOT NULL DEFAULT 5 CHECK (log_max_file_size_mb BETWEEN 1 AND 100),
    log_file_count INTEGER NOT NULL DEFAULT 3 CHECK (log_file_count BETWEEN 1 AND 10),
    log_directory TEXT,
    initial_sync_mode TEXT CHECK (initial_sync_mode IS NULL OR initial_sync_mode IN ('silent', 'notifyCurrent')),
    updated_at_utc TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS tracked_giveaways (
    tracking_key TEXT PRIMARY KEY,
    source TEXT NOT NULL,
    source_id TEXT NOT NULL,
    title TEXT NOT NULL,
    first_seen_utc TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_tracked_giveaways_source
    ON tracked_giveaways(source);

CREATE TABLE IF NOT EXISTS notification_history (
    id TEXT PRIMARY KEY,
    tracking_key TEXT,
    source TEXT NOT NULL,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    url TEXT NOT NULL,
    received_at_utc TEXT NOT NULL,
    read_at_utc TEXT,
    delivery_state TEXT NOT NULL DEFAULT 'delivered',
    delivery_attempts INTEGER NOT NULL DEFAULT 1 CHECK (delivery_attempts >= 0),
    last_delivery_error TEXT,
    store TEXT NOT NULL DEFAULT 'unknown',
    discovery_batch INTEGER CHECK (discovery_batch > 0),
    source_position INTEGER CHECK (source_position >= 0)
);

CREATE INDEX IF NOT EXISTS idx_notification_history_received
    ON notification_history(received_at_utc DESC);

CREATE INDEX IF NOT EXISTS idx_notification_history_unread
    ON notification_history(read_at_utc) WHERE read_at_utc IS NULL;
"#;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("could not create data directory {path}: {source}")]
    CreateDataDirectory {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("could not format timestamp: {0}")]
    FormatTimestamp(#[from] time::error::Format),
    #[error("invalid stored JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid settings: {0}")]
    InvalidSettings(String),
    #[error("invalid notification history cursor")]
    InvalidHistoryCursor,
    #[error("discovered items must be valid offers from successfully checked sources")]
    InvalidDiscoveryBatch,
    #[error("database integrity check failed: {0}")]
    IntegrityCheckFailed(String),
    #[error("could not back up damaged database from {path} to {backup_path}: {source}")]
    BackupDamagedDatabase {
        path: PathBuf,
        backup_path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("could not remove damaged database file {path}: {source}")]
    RemoveDamagedDatabase {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

impl StorageError {
    fn is_database_corruption(&self) -> bool {
        match self {
            Self::IntegrityCheckFailed(_) => true,
            Self::Database(rusqlite::Error::SqliteFailure(error, _)) => matches!(
                error.code,
                ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase
            ),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseRecoveryReport {
    pub backup_path: String,
    pub original_error: String,
}

pub struct Database {
    connection: Connection,
    observation_session: Uuid,
}

impl Database {
    /// Flush committed WAL records before an explicitly confirmed application update.
    /// Never removes settings/history or changes the schema.
    pub fn checkpoint_before_update(&self) -> Result<bool, StorageError> {
        let busy: i32 =
            self.connection
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
        Ok(busy == 0)
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        Self::open_path(path.as_ref(), true, &AppSettings::default(), false)
    }

    fn open_path(
        path: &Path,
        allow_startup_setup: bool,
        defaults: &AppSettings,
        legacy_russian: bool,
    ) -> Result<Self, StorageError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| StorageError::CreateDataDirectory {
                path: parent.to_path_buf(),
                source,
            })?;
        }

        let connection = Connection::open(path)?;
        Self::prepare(connection, allow_startup_setup, defaults, legacy_russian)
    }

    pub fn open_with_recovery(
        path: impl AsRef<Path>,
    ) -> Result<(Self, Option<DatabaseRecoveryReport>), StorageError> {
        Self::open_with_recovery_and_epic_country(path, None)
    }

    /// Apply the suggested country only when creating a new profile.
    pub fn open_with_recovery_and_epic_country(
        path: impl AsRef<Path>,
        epic_country: Option<&str>,
    ) -> Result<(Self, Option<DatabaseRecoveryReport>), StorageError> {
        Self::open_with_profile_defaults(
            path,
            &AppSettings::defaults_for_epic_country(epic_country),
            false,
        )
    }

    /// Use regional defaults for new profiles. Existing profiles only need
    /// the former UI language once, when splitting off date and time options.
    pub fn open_with_profile_defaults(
        path: impl AsRef<Path>,
        defaults: &AppSettings,
        legacy_russian: bool,
    ) -> Result<(Self, Option<DatabaseRecoveryReport>), StorageError> {
        let path = path.as_ref();
        match Self::open_path(path, true, defaults, legacy_russian) {
            Ok(database) => Ok((database, None)),
            Err(error) if path.is_file() && error.is_database_corruption() => {
                let report = back_up_and_remove_damaged_database(path, &error)?;
                let recovery = AppSettings {
                    date_format: defaults.date_format,
                    time_format: defaults.time_format,
                    ..AppSettings::default()
                };
                let database = Self::open_path(path, false, &recovery, legacy_russian)?;
                Ok((database, Some(report)))
            }
            Err(error) => Err(error),
        }
    }

    pub fn open_in_memory() -> Result<Self, StorageError> {
        Self::prepare(
            Connection::open_in_memory()?,
            true,
            &AppSettings::default(),
            false,
        )
    }

    fn prepare(
        mut connection: Connection,
        allow_startup_setup: bool,
        defaults: &AppSettings,
        legacy_russian: bool,
    ) -> Result<Self, StorageError> {
        connection.busy_timeout(Duration::from_secs(5))?;
        let integrity: String =
            connection.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        if integrity != "ok" {
            return Err(StorageError::IntegrityCheckFailed(integrity));
        }
        connection.pragma_update(None, "foreign_keys", true)?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let new_profile = transaction.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*')",
            [],
            |row| row.get::<_, bool>(0),
        )?;
        transaction.execute_batch(SCHEMA)?;
        if new_profile {
            Self::ensure_default_settings(&transaction, defaults)?;
        }
        if allow_startup_setup && new_profile {
            set_metadata(&transaction, STARTUP_SETUP_PENDING_KEY, "true")?;
        }
        transaction.commit()?;

        let database = Self {
            connection,
            observation_session: Uuid::new_v4(),
        };
        database.ensure_schema_version(
            legacy_russian,
            new_profile,
            defaults.steam_country.as_deref(),
        )?;
        history::ensure_indexes(&database.connection)?;
        if !new_profile {
            Self::ensure_default_settings(&database.connection, &AppSettings::default())?;
            store_filters::cancel_legacy_pending(&database)?;
            // Reuse previously recorded promotion periods before either client
            // reads the first history page. No network or delivery at startup.
            database.reconcile_epic_history(&[])?;
        }
        Ok(database)
    }

    fn ensure_schema_version(
        &self,
        legacy_russian: bool,
        new_profile: bool,
        default_steam_country: Option<&str>,
    ) -> Result<(), StorageError> {
        let applied_at_utc = now_utc()?;
        self.connection.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (1, ?1)",
            [&applied_at_utc],
        )?;

        let add_timeout = !self.settings_column_exists("http_timeout_seconds")?;
        let add_retries = !self.settings_column_exists("http_retry_count")?;
        let add_initial_sync_mode = !self.settings_column_exists("initial_sync_mode")?;
        let add_steam = !self.settings_column_exists("steam_notifications_enabled")?;
        let add_steam_country = !self.settings_column_exists("steam_country")?;
        let add_steam_news = !self.settings_column_exists("steam_news_enabled")?;
        let add_cleanup = !self.settings_column_exists("auto_cleanup_enabled")?;
        let add_epic = !self.settings_column_exists("epic_games_notifications_enabled")?;
        let add_gog = !self.settings_column_exists("gog_notifications_enabled")?;
        let add_mobile = !self.settings_column_exists("mobile_games_notifications_enabled")?;
        let add_dlc = !self.settings_column_exists("dlc_notifications_enabled")?;
        let add_date_format = !self.settings_column_exists("date_format")?;
        let add_time_format = !self.settings_column_exists("time_format")?;
        let add_zeros = !self.settings_column_exists("zeros_enabled")?;
        let add_free_steam_keys = !self.settings_column_exists("free_steam_keys_enabled")?;
        let add_gamer_power = !self.settings_column_exists("gamer_power_enabled")?;
        let add_fanatical = !self.settings_column_exists("fanatical_enabled")?;
        let add_start_in_tray = !self.settings_column_exists("start_in_tray")?;
        let add_autostart_target = !self.settings_column_exists("autostart_target")?;
        let add_automatic_update_checks =
            !self.settings_column_exists("automatic_update_checks")?;
        let add_games_for_farm_adult_notifications =
            !self.settings_column_exists("games_for_farm_adult_notifications_enabled")?;
        let add_log_max_file_size = !self.settings_column_exists("log_max_file_size_mb")?;
        let add_log_file_count = !self.settings_column_exists("log_file_count")?;
        let add_log_directory = !self.settings_column_exists("log_directory")?;
        let add_source_check_intervals =
            !self.settings_column_exists("source_check_intervals_json")?;
        let add_notification_store = !self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('notification_history') WHERE name = 'store')",
            [],
            |row| row.get::<_, bool>(0),
        )?;
        let add_discovery_batch = !self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('notification_history') WHERE name = 'discovery_batch')",
            [],
            |row| row.get::<_, bool>(0),
        )?;
        let add_source_position = !self.connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('notification_history') WHERE name = 'source_position')",
            [],
            |row| row.get::<_, bool>(0),
        )?;
        let transaction = self.connection.unchecked_transaction()?;
        transaction.execute_batch(
            "CREATE TABLE IF NOT EXISTS usage_statistics_state (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                installation_id TEXT NOT NULL,
                last_attempt_at INTEGER,
                last_success_day TEXT
            );",
        )?;
        if add_start_in_tray {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN start_in_tray INTEGER NOT NULL DEFAULT 0 CHECK (start_in_tray IN (0, 1))", [],
            )?;
            // Preserve the old coupled autostart behavior exactly once.
            transaction.execute(
                "UPDATE settings SET start_in_tray = keep_running_in_tray",
                [],
            )?;
        }
        if add_zeros {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN zeros_enabled INTEGER NOT NULL DEFAULT 0 CHECK (zeros_enabled IN (0, 1))", [],
            )?;
        }
        if add_free_steam_keys {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN free_steam_keys_enabled INTEGER NOT NULL DEFAULT 1 CHECK (free_steam_keys_enabled IN (0, 1))", [],
            )?;
        }
        if add_timeout {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN http_timeout_seconds INTEGER NOT NULL DEFAULT 30 CHECK (http_timeout_seconds BETWEEN 5 AND 120)",
                [],
            )?;
        }
        if add_retries {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN http_retry_count INTEGER NOT NULL DEFAULT 2 CHECK (http_retry_count BETWEEN 0 AND 5)",
                [],
            )?;
        }
        if add_initial_sync_mode {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN initial_sync_mode TEXT CHECK (initial_sync_mode IS NULL OR initial_sync_mode IN ('silent', 'notifyCurrent'))",
                [],
            )?;
        }
        if add_steam {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN steam_notifications_enabled INTEGER NOT NULL DEFAULT 1 CHECK (steam_notifications_enabled IN (0, 1))", [],
            )?;
        }
        if add_epic {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN epic_games_notifications_enabled INTEGER NOT NULL DEFAULT 1 CHECK (epic_games_notifications_enabled IN (0, 1))", [],
            )?;
        }
        if add_gog {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN gog_notifications_enabled INTEGER NOT NULL DEFAULT 1 CHECK (gog_notifications_enabled IN (0, 1))", [],
            )?;
        }
        if add_log_max_file_size {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN log_max_file_size_mb INTEGER NOT NULL DEFAULT 5 CHECK (log_max_file_size_mb BETWEEN 1 AND 100)", [],
            )?;
        }
        if add_log_file_count {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN log_file_count INTEGER NOT NULL DEFAULT 3 CHECK (log_file_count BETWEEN 1 AND 10)", [],
            )?;
        }
        if add_log_directory {
            transaction.execute("ALTER TABLE settings ADD COLUMN log_directory TEXT", [])?;
        }
        if add_notification_store {
            transaction.execute(
                "ALTER TABLE notification_history ADD COLUMN store TEXT NOT NULL DEFAULT 'unknown'",
                [],
            )?;
        }
        // Leave older records unranked: their original timestamp/UUID order
        // cannot be reconstructed from source page positions collected now.
        if add_discovery_batch {
            transaction.execute(
                "ALTER TABLE notification_history ADD COLUMN discovery_batch INTEGER CHECK (discovery_batch > 0)",
                [],
            )?;
        }
        if add_source_position {
            transaction.execute(
                "ALTER TABLE notification_history ADD COLUMN source_position INTEGER CHECK (source_position >= 0)",
                [],
            )?;
        }
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (4, ?1)",
            [now_utc()?],
        )?;
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (2, ?1)",
            [now_utc()?],
        )?;
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (3, ?1)",
            [now_utc()?],
        )?;
        let source_baselines_migrated = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version = 5)",
            [],
            |row| row.get::<_, bool>(0),
        )?;
        if !source_baselines_migrated {
            import_known_source_baselines(&transaction)?;
            transaction.execute(
                "INSERT INTO schema_migrations(version, applied_at_utc) VALUES (5, ?1)",
                [now_utc()?],
            )?;
        }
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (6, ?1)",
            [now_utc()?],
        )?;
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (7, ?1)",
            [now_utc()?],
        )?;
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (8, ?1)",
            [now_utc()?],
        )?;
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (9, ?1)",
            [now_utc()?],
        )?;
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (10, ?1)",
            [now_utc()?],
        )?;
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (11, ?1)",
            [now_utc()?],
        )?;
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (12, ?1)",
            [now_utc()?],
        )?;
        let campaigns_migrated = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version=13)",
            [],
            |row| row.get::<_, bool>(0),
        )?;
        if !campaigns_migrated {
            campaigns::migrate(&transaction)?;
            transaction.execute(
                "INSERT INTO schema_migrations(version,applied_at_utc) VALUES(13,?1)",
                [now_utc()?],
            )?;
        }
        if add_source_check_intervals {
            transaction.execute(
                r#"ALTER TABLE settings ADD COLUMN source_check_intervals_json TEXT NOT NULL DEFAULT '{"freeSteamKeys":60,"giveeClub":60,"gamesForFarm":60,"zeros":60}'"#,
                [],
            )?;
            // Preserve an existing profile's shared interval exactly once. New
            // profiles have no settings row yet and retain the one-hour default.
            transaction.execute(
                "UPDATE settings SET source_check_intervals_json = json_object(
                    'freeSteamKeys', check_interval_minutes,
                    'giveeClub', check_interval_minutes,
                    'gamesForFarm', check_interval_minutes,
                    'zeros', check_interval_minutes
                )",
                [],
            )?;
        }
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (14, ?1)",
            [now_utc()?],
        )?;
        if add_autostart_target {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN autostart_target TEXT NOT NULL DEFAULT 'gui' CHECK (autostart_target IN ('gui', 'cli'))",
                [],
            )?;
        }
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (15, ?1)",
            [now_utc()?],
        )?;
        if add_automatic_update_checks {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN automatic_update_checks INTEGER NOT NULL DEFAULT 1 CHECK (automatic_update_checks IN (0, 1))",
                [],
            )?;
        }
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (16, ?1)",
            [now_utc()?],
        )?;
        if add_games_for_farm_adult_notifications {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN games_for_farm_adult_notifications_enabled INTEGER NOT NULL DEFAULT 1 CHECK (games_for_farm_adult_notifications_enabled IN (0, 1))",
                [],
            )?;
        }
        transaction.execute_batch(games_for_farm_adult::SCHEMA)?;
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (17, ?1)",
            [now_utc()?],
        )?;
        if add_gamer_power {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN gamer_power_enabled INTEGER NOT NULL DEFAULT 0 CHECK (gamer_power_enabled IN (0, 1))",
                [],
            )?;
        }
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (19, ?1)",
            [now_utc()?],
        )?;
        for (table, column, migration) in [
            (
                "settings",
                "epic_games_store_enabled",
                "ALTER TABLE settings ADD COLUMN epic_games_store_enabled INTEGER NOT NULL DEFAULT 0 CHECK (epic_games_store_enabled IN (0, 1))",
            ),
            (
                "settings",
                "epic_games_country",
                "ALTER TABLE settings ADD COLUMN epic_games_country TEXT",
            ),
            (
                "settings",
                "steam_db_enabled",
                "ALTER TABLE settings ADD COLUMN steam_db_enabled INTEGER NOT NULL DEFAULT 0 CHECK (steam_db_enabled IN (0, 1))",
            ),
            (
                "campaigns",
                "expires_at_utc",
                "ALTER TABLE campaigns ADD COLUMN expires_at_utc TEXT",
            ),
            (
                "campaigns",
                "epic_country",
                "ALTER TABLE campaigns ADD COLUMN epic_country TEXT",
            ),
        ] {
            let exists: bool = transaction.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
                params![table, column],
                |row| row.get(0),
            )?;
            if !exists {
                transaction.execute(migration, [])?;
            }
        }
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (20, ?1)",
            [&applied_at_utc],
        )?;
        // Old Epic reconciliation may visit members during the same migration.
        // Provide the device information before it can match a PC campaign.
        if add_mobile {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN mobile_games_notifications_enabled INTEGER NOT NULL DEFAULT 0 CHECK (mobile_games_notifications_enabled IN (0, 1))",
                [],
            )?;
        }
        if add_date_format {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN date_format TEXT NOT NULL DEFAULT 'dmy' CHECK (date_format IN ('dmy','mdy','ymd'))",
                [],
            )?;
            transaction.execute(
                "UPDATE settings SET date_format='mdy' WHERE NOT COALESCE(language_code='ru',?1)",
                [legacy_russian],
            )?;
        }
        if add_time_format {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN time_format TEXT NOT NULL DEFAULT 'h24' CHECK (time_format IN ('h24','h12'))",
                [],
            )?;
            transaction.execute(
                "UPDATE settings SET time_format='h12' WHERE NOT COALESCE(language_code='ru',?1)",
                [legacy_russian],
            )?;
        }
        // Older migrations can rewrite members, so install the new column first.
        if !transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('campaign_members') WHERE name='is_dlc')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            transaction.execute(
                "ALTER TABLE campaign_members ADD COLUMN is_dlc INTEGER NOT NULL DEFAULT 0 CHECK(is_dlc IN (0,1))",
                [],
            )?;
        }
        mobile::migrate(&transaction)?;
        let migrated = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version=21)",
            [],
            |row| row.get::<_, bool>(0),
        )?;
        if !migrated {
            campaigns::epic::migrate(&transaction)?;
            transaction.execute(
                "INSERT INTO schema_migrations(version, applied_at_utc) VALUES (21, ?1)",
                [&applied_at_utc],
            )?;
        }
        transaction.execute_batch(campaigns::steam::SCHEMA)?;
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (22, ?1)",
            [&applied_at_utc],
        )?;
        let migrated_titles = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migrations WHERE version=23)",
            [],
            |row| row.get::<_, bool>(0),
        )?;
        if !migrated_titles {
            campaigns::titles::migrate_givee_club_titles(&transaction)?;
            transaction.execute(
                "INSERT INTO schema_migrations(version, applied_at_utc) VALUES (23, ?1)",
                [&applied_at_utc],
            )?;
        }
        transaction.execute_batch(campaigns::fanatical::SCHEMA)?;
        transaction.execute_batch(origin_waits::SCHEMA)?;
        if transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (24, ?1)",
            [&applied_at_utc],
        )? != 0
        {
            campaigns::titles::migrate_gamer_power_titles(&transaction)?;
            // Before v24 a successful GamerPower lookup of a non-Steam URL
            // was cached as a redirect to itself. Resolve those wrappers once.
            transaction.execute(
                "DELETE FROM redirect_cache WHERE resolved_url=original_url AND original_url IN
                    (SELECT url FROM campaign_members WHERE source='gamerPower'
                     AND store='steam' AND kind='giveaway' AND url LIKE '%gamerpower.com/open/%')",
                [],
            )?;
        }
        if add_fanatical {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN fanatical_enabled INTEGER NOT NULL DEFAULT 0 CHECK (fanatical_enabled IN (0, 1))",
                [],
            )?;
            if cfg!(any(windows, target_os = "linux")) {
                transaction.execute("UPDATE settings SET fanatical_enabled = 1", [])?;
                // A newly introduced source must not announce already active offers.
                transaction.execute(
                    "INSERT INTO source_initial_policy(source, mode) VALUES(?1, 'silent')
                     ON CONFLICT(source) DO UPDATE SET mode = 'silent'",
                    [GiveawaySource::Fanatical.storage_name()],
                )?;
            }
        }
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (25, ?1)",
            [&applied_at_utc],
        )?;
        // Existing Games for Farm stores came from task icons, not verified pages.
        transaction.execute_batch(games_for_farm::SCHEMA)?;
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (26, ?1)",
            [&applied_at_utc],
        )?;
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (27, ?1)",
            [&applied_at_utc],
        )?;
        if transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (28, ?1)",
            [&applied_at_utc],
        )? != 0
            && !new_profile
        {
            for column in ["log_error_enabled", "log_warn_enabled", "log_info_enabled"] {
                if !self.settings_column_exists(column)? {
                    transaction.execute(
                        &format!(
                            "ALTER TABLE settings ADD COLUMN {column} INTEGER NOT NULL DEFAULT 1 CHECK ({column} IN (0, 1))"
                        ),
                        [],
                    )?;
                }
            }
            // Reuse the old verbose flag for DEBUG. Reset it only on upgrade.
            transaction.execute(
                "UPDATE settings SET verbose_logging = 1, log_error_enabled = 1,
                    log_warn_enabled = 1, log_info_enabled = 1",
                [],
            )?;
        }
        if transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (29, ?1)",
            [&applied_at_utc],
        )? != 0
        {
            campaigns::titles::migrate_gamer_power_titles(&transaction)?;
            campaigns::pairs::migrate(&transaction)?;
        }
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (30, ?1)",
            [&applied_at_utc],
        )?;
        if add_dlc {
            transaction.execute(
                "ALTER TABLE settings ADD COLUMN dlc_notifications_enabled INTEGER NOT NULL DEFAULT 0 CHECK(dlc_notifications_enabled IN (0,1))",
                [],
            )?;
        }
        if transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (31, ?1)",
            [&applied_at_utc],
        )? != 0
            && !new_profile
        {
            for source in [
                GiveawaySource::FreeSteamKeys,
                GiveawaySource::GamerPower,
                GiveawaySource::EpicGamesStore,
            ] {
                set_metadata(&transaction, &supplement_baseline_key(source), "silent")?;
            }
        }
        if add_steam_country {
            transaction.execute("ALTER TABLE settings ADD COLUMN steam_country TEXT", [])?;
            transaction.execute(
                "UPDATE settings SET steam_country=?1",
                [default_steam_country.filter(|country| valid_store_country(country))],
            )?;
        }
        transaction.execute_batch(steam_packages::SCHEMA)?;
        if transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (32, ?1)",
            [&applied_at_utc],
        )? != 0
            && !new_profile
        {
            steam_packages::reset(&transaction)?;
        }
        transaction.execute_batch(campaigns::gog::SCHEMA)?;
        transaction.execute(
            "INSERT OR IGNORE INTO schema_migrations(version, applied_at_utc) VALUES (33, ?1)",
            [&applied_at_utc],
        )?;
        if add_cleanup {
            transaction.execute_batch("ALTER TABLE settings ADD COLUMN auto_cleanup_enabled INTEGER NOT NULL DEFAULT 1 CHECK (auto_cleanup_enabled IN (0, 1))")?;
        }
        cleanup::migrate(&transaction, &applied_at_utc)?;
        steam_news::migrate(&transaction, &applied_at_utc, add_steam_news)?;
        epic_fallback::migrate(&transaction, &applied_at_utc)?;
        transaction.commit()?;
        Ok(())
    }

    fn settings_column_exists(&self, name: &str) -> Result<bool, StorageError> {
        let mut statement = self.connection.prepare("PRAGMA table_info(settings)")?;
        let columns = statement.query_map([], |row| row.get::<_, String>(1))?;
        for column in columns {
            if column? == name {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn ensure_default_settings(
        connection: &Connection,
        defaults: &AppSettings,
    ) -> Result<(), StorageError> {
        connection.execute(
            r#"INSERT OR IGNORE INTO settings(
                id, check_interval_minutes, http_timeout_seconds, http_retry_count,
                givee_club_enabled, games_for_farm_enabled,
                notification_sound_enabled, start_at_login, keep_running_in_tray,
                language_code, verbose_logging, initial_sync_mode, updated_at_utc, start_in_tray,
                log_max_file_size_mb, log_file_count, log_directory, automatic_update_checks,
                games_for_farm_adult_notifications_enabled, zeros_enabled, free_steam_keys_enabled,
                gamer_power_enabled, steam_db_enabled, epic_games_store_enabled, epic_games_country,
                fanatical_enabled, mobile_games_notifications_enabled, date_format, time_format,
                log_error_enabled, log_warn_enabled, log_info_enabled, dlc_notifications_enabled, steam_country, auto_cleanup_enabled,
                steam_news_enabled
            ) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18,
                ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33, ?34, ?35)"#,
            params![
                defaults.check_interval_minutes,
                defaults.http_timeout_seconds,
                defaults.http_retry_count,
                defaults.givee_club_enabled,
                defaults.games_for_farm_enabled,
                defaults.notification_sound_enabled,
                defaults.start_at_login,
                defaults.keep_running_in_tray,
                defaults.language_code,
                defaults.log_levels.debug,
                defaults
                    .initial_sync_mode
                    .map(InitialSyncMode::storage_name),
                now_utc()?,
                defaults.start_in_tray,
                defaults.log_max_file_size_mb,
                defaults.log_file_count,
                defaults.log_directory,
                defaults.automatic_update_checks,
                defaults.games_for_farm_adult_notifications_enabled,
                defaults.zeros_enabled,
                defaults.free_steam_keys_enabled,
                defaults.gamer_power_enabled,
                defaults.steam_db_enabled,
                defaults.epic_games_store_enabled,
                defaults.epic_games_country,
                defaults.fanatical_enabled,
                defaults.mobile_games_notifications_enabled,
                defaults.date_format.storage_name(),
                defaults.time_format.storage_name(),
                defaults.log_levels.error,
                defaults.log_levels.warn,
                defaults.log_levels.info,
                defaults.dlc_notifications_enabled,
                defaults.steam_country.as_deref().filter(|country| valid_store_country(country)),
                defaults.auto_cleanup_enabled,
                defaults.steam_news_enabled,
            ],
        )?;
        Ok(())
    }

    pub fn settings(&self) -> Result<AppSettings, StorageError> {
        self.connection
            .query_row(
                r#"SELECT check_interval_minutes, givee_club_enabled, games_for_farm_enabled,
                    notification_sound_enabled, start_at_login, keep_running_in_tray, language_code,
                    verbose_logging, http_timeout_seconds, http_retry_count, initial_sync_mode,
                    steam_notifications_enabled, epic_games_notifications_enabled, zeros_enabled,
                    start_in_tray, gog_notifications_enabled,
                    log_max_file_size_mb, log_file_count, log_directory, free_steam_keys_enabled,
                    source_check_intervals_json, autostart_target, automatic_update_checks,
                    games_for_farm_adult_notifications_enabled, gamer_power_enabled,
                    epic_games_store_enabled, epic_games_country, steam_db_enabled,
                    (SELECT value FROM app_metadata WHERE key = ?1), fanatical_enabled,
                    mobile_games_notifications_enabled, date_format, time_format,
                    log_error_enabled, log_warn_enabled, log_info_enabled, dlc_notifications_enabled, steam_country, auto_cleanup_enabled,
                    steam_news_enabled
                FROM settings WHERE id = 1"#,
                [SOURCE_DISPLAY_ORDER_KEY],
                |row| {
                    let initial_sync_mode = row
                        .get::<_, Option<String>>(10)?
                        .and_then(|value| InitialSyncMode::from_storage_name(&value));
                    Ok(AppSettings {
                        check_interval_minutes: row.get(0)?,
                        source_check_intervals: serde_json::from_str(&row.get::<_, String>(20)?)
                            .map_err(|error| {
                                rusqlite::Error::FromSqlConversionFailure(
                                    20,
                                    rusqlite::types::Type::Text,
                                    Box::new(error),
                                )
                            })?,
                        source_display_order: Some(
                            row.get_ref(28)?
                                .as_str()
                                .map(source_display_order_from_json)
                                .unwrap_or_default(),
                        ),
                        http_timeout_seconds: row.get(8)?,
                        http_retry_count: row.get(9)?,
                        givee_club_enabled: row.get(1)?,
                        games_for_farm_enabled: row.get(2)?,
                        games_for_farm_adult_notifications_enabled: row.get(23)?,
                        zeros_enabled: row.get(13)?,
                        free_steam_keys_enabled: row.get(19)?,
                        gamer_power_enabled: row.get(24)?,
                        epic_games_store_enabled: row.get(25)?,
                        epic_games_country: row.get(26)?,
                        steam_country: row.get(37)?,
                        steam_db_enabled: row.get(27)?,
                        steam_news_enabled: row.get(39)?,
                        fanatical_enabled: row.get(29)?,
                        mobile_games_notifications_enabled: row.get(30)?,
                        dlc_notifications_enabled: row.get(36)?,
                        date_format: match row.get::<_, String>(31)?.as_str() {
                            "mdy" => DateFormat::Mdy,
                            "ymd" => DateFormat::Ymd,
                            _ => DateFormat::Dmy,
                        },
                        time_format: match row.get::<_, String>(32)?.as_str() {
                            "h12" => TimeFormat::H12,
                            _ => TimeFormat::H24,
                        },
                        steam_notifications_enabled: row.get(11)?,
                        epic_games_notifications_enabled: row.get(12)?,
                        gog_notifications_enabled: row.get(15)?,
                        notification_sound_enabled: row.get(3)?,
                        automatic_update_checks: row.get(22)?,
                        auto_cleanup_enabled: row.get(38)?,
                        start_at_login: row.get(4)?,
                        autostart_target: match row.get::<_, String>(21)?.as_str() {
                            "cli" => AutostartTarget::Cli,
                            _ => AutostartTarget::Gui,
                        },
                        start_in_tray: row.get(14)?,
                        keep_running_in_tray: row.get(5)?,
                        language_code: row.get(6)?,
                        log_levels: LogLevels {
                            error: row.get(33)?,
                            warn: row.get(34)?,
                            info: row.get(35)?,
                            debug: row.get(7)?,
                        },
                        log_max_file_size_mb: row.get(16)?,
                        log_file_count: row.get(17)?,
                        log_directory: row.get(18)?,
                        initial_sync_mode,
                    })
                },
            )
            .map_err(StorageError::from)
    }

    pub fn update_settings(&self, settings: &AppSettings) -> Result<(), StorageError> {
        Self::validate_settings(settings)?;
        self.save_settings(settings)
    }

    pub fn validate_settings(settings: &AppSettings) -> Result<(), StorageError> {
        if settings
            .steam_country
            .as_deref()
            .is_some_and(|country| !valid_store_country(country))
        {
            return Err(StorageError::InvalidSettings(
                "select a valid Steam country using an uppercase ISO country code".to_owned(),
            ));
        }
        if settings
            .epic_games_country
            .as_deref()
            .is_some_and(|country| !valid_epic_games_country(country))
            || (settings.epic_games_notifications_enabled
                && settings.epic_games_store_enabled
                && settings.epic_games_country.is_none())
        {
            return Err(StorageError::InvalidSettings(
                "select a valid Epic Games Store country using an uppercase ISO country code"
                    .to_owned(),
            ));
        }
        if !(5..=1_440).contains(&settings.check_interval_minutes) {
            return Err(StorageError::InvalidSettings(
                "check interval must be between 5 and 1440 minutes".to_owned(),
            ));
        }
        for source in GiveawaySource::ALL {
            if !(5..=1_440).contains(&settings.check_interval_for(source)) {
                return Err(StorageError::InvalidSettings(format!(
                    "{} check interval must be between 5 and 1440 minutes",
                    source.storage_name()
                )));
            }
        }
        if !(5..=120).contains(&settings.http_timeout_seconds) {
            return Err(StorageError::InvalidSettings(
                "HTTP timeout must be between 5 and 120 seconds".to_owned(),
            ));
        }
        if settings.http_retry_count > 5 {
            return Err(StorageError::InvalidSettings(
                "HTTP retry count must be between 0 and 5".to_owned(),
            ));
        }
        if !(1..=100).contains(&settings.log_max_file_size_mb) {
            return Err(StorageError::InvalidSettings(
                "log file size must be between 1 and 100 MB".to_owned(),
            ));
        }
        if !(1..=10).contains(&settings.log_file_count) {
            return Err(StorageError::InvalidSettings(
                "log file count must be between 1 and 10, including the current file".to_owned(),
            ));
        }
        if settings.log_directory.as_deref().is_some_and(|directory| {
            directory.trim().is_empty()
                || directory.contains('\0')
                || !Path::new(directory).is_absolute()
        }) {
            return Err(StorageError::InvalidSettings(
                "log directory must be an absolute path or unset".to_owned(),
            ));
        }
        if settings
            .language_code
            .as_deref()
            .is_some_and(|value| !matches!(value, "ru" | "en"))
        {
            return Err(StorageError::InvalidSettings(
                "language must be ru, en, or unset".to_owned(),
            ));
        }

        Ok(())
    }

    fn save_settings(&self, settings: &AppSettings) -> Result<(), StorageError> {
        let previous = self.settings()?;
        let transaction = self.connection.unchecked_transaction()?;
        transaction.execute(
            r#"UPDATE settings SET
                check_interval_minutes = ?1,
                http_timeout_seconds = ?2,
                http_retry_count = ?3,
                givee_club_enabled = ?4,
                games_for_farm_enabled = ?5,
                notification_sound_enabled = ?6,
                start_at_login = ?7,
                keep_running_in_tray = ?8,
                language_code = ?9,
                verbose_logging = ?10,
                initial_sync_mode = ?11,
                updated_at_utc = ?12,
                steam_notifications_enabled = ?13,
                epic_games_notifications_enabled = ?14,
                zeros_enabled = ?15,
                start_in_tray = ?16,
                gog_notifications_enabled = ?17,
                log_max_file_size_mb = ?18,
                log_file_count = ?19,
                log_directory = ?20,
                free_steam_keys_enabled = ?21,
                source_check_intervals_json = ?22,
                autostart_target = ?23,
                automatic_update_checks = ?24,
                games_for_farm_adult_notifications_enabled = ?25,
                gamer_power_enabled = ?26,
                epic_games_store_enabled = ?27,
                epic_games_country = ?28,
                steam_db_enabled = ?29,
                fanatical_enabled = ?30,
                mobile_games_notifications_enabled = ?31,
                date_format = ?32,
                time_format = ?33,
                log_error_enabled = ?34,
                log_warn_enabled = ?35,
                log_info_enabled = ?36,
                dlc_notifications_enabled = ?37,
                steam_country = ?38,
                auto_cleanup_enabled = ?39,
                steam_news_enabled = ?40
            WHERE id = 1"#,
            params![
                settings.check_interval_minutes,
                settings.http_timeout_seconds,
                settings.http_retry_count,
                settings.givee_club_enabled,
                settings.games_for_farm_enabled,
                settings.notification_sound_enabled,
                settings.start_at_login,
                settings.keep_running_in_tray,
                settings.language_code,
                settings.log_levels.debug,
                settings
                    .initial_sync_mode
                    .map(InitialSyncMode::storage_name),
                now_utc()?,
                settings.steam_notifications_enabled,
                settings.epic_games_notifications_enabled,
                settings.zeros_enabled,
                settings.start_in_tray,
                settings.gog_notifications_enabled,
                settings.log_max_file_size_mb,
                settings.log_file_count,
                settings.log_directory,
                settings.free_steam_keys_enabled,
                serde_json::to_string(&settings.source_check_intervals)?,
                settings.autostart_target.storage_name(),
                settings.automatic_update_checks,
                settings.games_for_farm_adult_notifications_enabled,
                settings.gamer_power_enabled,
                settings.epic_games_store_enabled,
                settings.epic_games_country,
                settings.steam_db_enabled,
                settings.fanatical_enabled,
                settings.mobile_games_notifications_enabled,
                settings.date_format.storage_name(),
                settings.time_format.storage_name(),
                settings.log_levels.error,
                settings.log_levels.warn,
                settings.log_levels.info,
                settings.dlc_notifications_enabled,
                settings.steam_country,
                settings.auto_cleanup_enabled,
                settings.steam_news_enabled,
            ],
        )?;
        if previous.mobile_games_notifications_enabled
            && !settings.mobile_games_notifications_enabled
        {
            mobile::suppress_pending(&transaction)?;
        }
        if previous.dlc_notifications_enabled && !settings.dlc_notifications_enabled {
            transaction.execute(
                "UPDATE notification_history SET delivery_state='suppressed'
                 WHERE delivery_state NOT IN ('delivered','suppressed') AND id IN (
                     SELECT n.notification_id FROM notification_campaigns n
                     JOIN campaign_members m ON m.campaign_id=n.campaign_id WHERE m.is_dlc
                     AND NOT EXISTS (SELECT 1 FROM steam_package_offers p
                                     WHERE p.campaign_id=n.campaign_id AND p.claim_page_title IS NOT NULL))",
                [],
            )?;
            transaction.execute(
                "DELETE FROM origin_waits WHERE tracking_key IN (SELECT tracking_key FROM campaign_members WHERE is_dlc)",
                [],
            )?;
        }
        origin_waits::cancel_disabled(&transaction, settings)?;
        campaigns::gog::cancel_disabled(&transaction, settings)?;
        store_filters::settings_changed(&transaction, &previous, settings)?;
        steam_packages::settings_changed(&transaction, &previous, settings)?;
        steam_news::settings_changed(&transaction, &previous, settings)?;
        if let Some(order) = &settings.source_display_order {
            let order = unique_source_display_order(order.iter().copied());
            if order.is_empty() {
                transaction.execute(
                    "DELETE FROM app_metadata WHERE key = ?1",
                    [SOURCE_DISPLAY_ORDER_KEY],
                )?;
            } else {
                set_metadata(
                    &transaction,
                    SOURCE_DISPLAY_ORDER_KEY,
                    &serde_json::to_string(&order)?,
                )?;
            }
        }
        if previous.allows_hidden_games_for_farm_adult()
            != settings.allows_hidden_games_for_farm_adult()
        {
            games_for_farm_adult::reset(&transaction)?;
        }
        let initial_mode_pending = previous.initial_sync_mode.is_none()
            && !metadata_value(&transaction, TRACKING_INITIALIZED_KEY)?
                .is_some_and(|value| value == "true")
            && !metadata_value(&transaction, FORCE_SILENT_BASELINE_KEY)?
                .is_some_and(|value| value == "true");
        let initial_mode = settings.initial_sync_mode.filter(|_| initial_mode_pending);
        if previous.dlc_notifications_enabled != settings.dlc_notifications_enabled
            && metadata_value(&transaction, TRACKING_INITIALIZED_KEY)?.as_deref() == Some("true")
        {
            // A profile may have requested current games months ago. That choice
            // must not replay old DLC when this filter is enabled later.
            for source in [GiveawaySource::FreeSteamKeys, GiveawaySource::GamerPower] {
                set_metadata(&transaction, &supplement_baseline_key(source), "silent")?;
            }
        }
        let startup_settings_changed = previous.start_at_login != settings.start_at_login
            || previous.autostart_target != settings.autostart_target
            || previous.start_in_tray != settings.start_in_tray
            || previous.keep_running_in_tray != settings.keep_running_in_tray;
        if initial_mode.is_some() || startup_settings_changed {
            transaction.execute(
                "DELETE FROM app_metadata WHERE key = ?1",
                [STARTUP_SETUP_PENDING_KEY],
            )?;
        }
        for source in GiveawaySource::ALL {
            if !settings.allows_source(source) {
                continue;
            }
            if let Some(mode) = initial_mode {
                // Preserve a silent first check assigned by a profile migration.
                transaction.execute(
                    "INSERT OR IGNORE INTO source_initial_policy(source, mode) VALUES(?1, ?2)",
                    params![source.storage_name(), mode.storage_name()],
                )?;
            } else if !initial_mode_pending && !previous.allows_source(source) {
                transaction.execute(
                    "INSERT OR IGNORE INTO source_initial_policy(source,mode) VALUES(?1,'silent')",
                    [source.storage_name()],
                )?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn data_size_bytes(&self) -> Result<u64, StorageError> {
        let path = self.connection.query_row(
            "SELECT file FROM pragma_database_list WHERE name = 'main'",
            [],
            |row| row.get::<_, String>(0),
        )?;
        if path.is_empty() {
            return Ok(0);
        }

        let mut size = fs::metadata(&path).map_or(0, |metadata| metadata.len());
        for suffix in ["-wal", "-shm"] {
            let sidecar = format!("{path}{suffix}");
            size += fs::metadata(sidecar).map_or(0, |metadata| metadata.len());
        }
        Ok(size)
    }

    pub fn counts(&self) -> Result<DataCounts, StorageError> {
        let tracked_giveaways: i64 =
            self.connection
                .query_row("SELECT COUNT(*) FROM tracked_giveaways", [], |row| {
                    row.get(0)
                })?;
        let notification_history: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM campaigns WHERE anchor_history_id IS NOT NULL",
            [],
            |row| row.get(0),
        )?;
        let unread_notifications: i64 = self.connection.query_row(
            "SELECT COUNT(*) FROM campaigns c JOIN notification_history h ON h.id=c.anchor_history_id WHERE h.read_at_utc IS NULL",
            [],
            |row| row.get(0),
        )?;

        Ok(DataCounts {
            tracked_giveaways: tracked_giveaways as u64,
            notification_history: notification_history as u64,
            unread_notifications: unread_notifications as u64,
        })
    }

    pub fn tracking_initialized(&self) -> Result<bool, StorageError> {
        Ok(self
            .connection
            .query_row(
                "SELECT value FROM app_metadata WHERE key = ?1",
                [TRACKING_INITIALIZED_KEY],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .is_some_and(|value| value == "true"))
    }

    pub fn startup_setup_pending(&self) -> Result<bool, StorageError> {
        Ok(metadata_value(&self.connection, STARTUP_SETUP_PENDING_KEY)?.as_deref() == Some("true"))
    }

    pub fn record_startup_setup_choice(&self) -> Result<(), StorageError> {
        self.connection.execute(
            "DELETE FROM app_metadata WHERE key = ?1",
            [STARTUP_SETUP_PENDING_KEY],
        )?;
        Ok(())
    }

    pub fn initial_sync_choice_required(&self) -> Result<bool, StorageError> {
        let force_silent_baseline = self
            .connection
            .query_row(
                "SELECT value FROM app_metadata WHERE key = ?1",
                [FORCE_SILENT_BASELINE_KEY],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .is_some_and(|value| value == "true");
        Ok(!self.tracking_initialized()?
            && !force_silent_baseline
            && self.settings()?.initial_sync_mode.is_none())
    }

    pub fn source_tracking_initialized(
        &self,
        source: GiveawaySource,
    ) -> Result<bool, StorageError> {
        if let Some(store) = source.exclusive_store()
            && store_filters::pending(&self.connection, source, store, FeedCoverage::Primary)?
        {
            return Ok(false);
        }
        Ok(self
            .connection
            .query_row(
                "SELECT value FROM app_metadata WHERE key = ?1",
                [source_baseline_key(source)],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .is_some_and(|value| value == "true"))
    }

    /// Each source must have completed a successful fetch and parse, even when
    /// it legitimately returned no public items. Failed/disabled sources must
    /// not be passed: their first successful baseline remains pending.
    pub fn process_discovered_items(
        &mut self,
        items: &[GiveawayItem],
        successful_sources: &[GiveawaySource],
    ) -> Result<DiscoveryResult, StorageError> {
        // Standalone imports have no monitor to schedule follow-up checks.
        self.process_discovered_items_in_batch(
            items,
            successful_sources,
            None,
            None,
            FeedCoverage::Primary,
        )
    }

    pub(crate) fn process_discovered_items_in_batch(
        &mut self,
        items: &[GiveawayItem],
        successful_sources: &[GiveawaySource],
        batch: Option<u64>,
        mut confirmation_checks: Option<&mut Vec<GiveawaySource>>,
        coverage: FeedCoverage,
    ) -> Result<DiscoveryResult, StorageError> {
        let successful_sources: HashSet<_> = successful_sources.iter().copied().collect();
        if items.iter().any(|item| {
            !successful_sources.contains(&item.source)
                // Only apply_steam_news can verify a post's activation boundary
                // and persist the announcement evidence with its cursor.
                || item.source == GiveawaySource::SteamNews
                || item.kind == crate::GiveawayKind::GoingPaid
                || (item.source == GiveawaySource::Fanatical
                    && campaigns::fanatical::identity(item).is_none())
        }) {
            return Err(StorageError::InvalidDiscoveryBatch);
        }
        if successful_sources.is_empty() {
            return Ok(DiscoveryResult {
                is_initial_synchronization: false,
                new_items: Vec::new(),
            });
        }
        let settings = self.settings()?;
        let observation_batch = batch.map(|batch| format!("{}:{batch}", self.observation_session));
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut seen_keys = HashSet::new();
        let observed_at = OffsetDateTime::now_utc().unix_timestamp();
        let has_retired: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM retired_publications)",
            [],
            |r| r.get(0),
        )?;
        let mut unique_items = Vec::new();
        let epic_country = settings
            .epic_games_country
            .as_deref()
            .filter(|_| settings.allows_source(GiveawaySource::EpicGamesStore));
        let mut promotions = epic_country
            .filter(|_| {
                items
                    .iter()
                    .any(|item| item.source == GiveawaySource::EpicGamesStore)
            })
            .map(|country| campaigns::epic::PromotionIds::load(&transaction, country))
            .transpose()?;
        for (position, item) in items.iter().enumerate() {
            let mut item = mobile::resolve(&transaction, item)?;
            if let Some(promotions) = &mut promotions {
                promotions.resolve(&mut item);
            }
            if seen_keys.insert(item.tracking_key())
                && !(has_retired && cleanup::skip_item(&transaction, &item, observed_at)?)
            {
                unique_items.push((position, item));
            }
        }
        if coverage == FeedCoverage::Primary
            && successful_sources.contains(&GiveawaySource::GamerPower)
        {
            // Only hold legacy delivery until this source completes a check.
            // Absent listings keep their old delivery policy.
            transaction.execute("DELETE FROM legacy_gamer_power_devices", [])?;
        }
        let is_initialized = capture_initial_modes(&transaction, &settings)?;
        let supplement_baseline = match coverage {
            FeedCoverage::Supplement(source) | FeedCoverage::PartialSupplement(source) => {
                metadata_value(&transaction, &supplement_baseline_key(source))?
            }
            _ => None,
        };
        let mut initialized_sources = HashSet::new();
        for source in &successful_sources {
            if metadata_value(&transaction, &source_baseline_key(*source))?
                .is_some_and(|value| value == "true")
            {
                initialized_sources.insert(*source);
            }
        }
        let first_seen_utc = now_utc()?;
        origin_waits::expire(&transaction)?;
        if coverage == FeedCoverage::Primary {
            for source in [GiveawaySource::GamerPower, GiveawaySource::GiveeClub] {
                if successful_sources.contains(&source) {
                    epic_fallback::begin_feed(&transaction, source)?;
                }
            }
        }
        let mut steam_discoveries = HashMap::new();
        if settings.allows_source(GiveawaySource::SteamDb)
            && successful_sources.contains(&GiveawaySource::SteamDb)
        {
            for (_, item) in &unique_items {
                if campaigns::steam::identity(item).is_none() {
                    continue;
                }
                campaigns::steam::roll_over_ended_offer(&transaction, item, &first_seen_utc)?;
                let (_, newly_created) = campaigns::upsert_member(&transaction, item)?;
                let tracking = item.tracking_key();
                campaigns::steam::observe(
                    &transaction,
                    &tracking,
                    &first_seen_utc,
                    observation_batch.as_deref(),
                )?;
                steam_discoveries.insert(tracking, newly_created);
            }
            campaigns::steam::forget_missing(
                &transaction,
                GiveawaySource::SteamDb,
                &first_seen_utc,
            )?;
            if !steam_discoveries.is_empty() {
                for tracking in campaigns::steam::reconcile_existing(&transaction, &first_seen_utc)?
                {
                    if let Some(newly_created) = steam_discoveries.get_mut(&tracking) {
                        *newly_created = false;
                    }
                }
            }
        }
        let mut epic_discoveries = HashMap::new();
        if let Some(country) = epic_country {
            // Confirm all offers before checking title uniqueness or emitting
            // history for this batch.
            for (_, item) in &unique_items {
                if campaigns::epic::identity(item).is_none() {
                    continue;
                }
                let (campaign_id, newly_created) = campaigns::upsert_member(&transaction, item)?;
                campaigns::epic::record_country(&transaction, &campaign_id, country)?;
                epic_discoveries.insert(item.tracking_key(), newly_created);
            }
            if !epic_discoveries.is_empty() {
                for tracking in campaigns::epic::reconcile_existing(&transaction, Some(country))? {
                    if let Some(newly_created) = epic_discoveries.get_mut(&tracking) {
                        *newly_created = false;
                    }
                }
            }
        }
        let discovery_batch: i64 = transaction.query_row(
            "SELECT COALESCE(MAX(discovery_batch),0)+1 FROM notification_history",
            [],
            |row| row.get(0),
        )?;
        let adult_baseline = if successful_sources.contains(&GiveawaySource::GamesForFarm)
            && settings.allows_hidden_games_for_farm_adult()
        {
            Some(games_for_farm_adult::begin_check(&transaction)?)
        } else {
            None
        };
        let silent = store_filters::resume_baselines(
            &transaction,
            &settings,
            &successful_sources,
            coverage,
        )?;
        let mut new_items = Vec::new();
        for (position, item) in unique_items {
            let item = item.as_ref();
            let adult_item;
            let item = if item.is_hidden_games_for_farm_adult() {
                let Some(notify) = adult_baseline else {
                    continue;
                };
                adult_item = games_for_farm_adult::observe(
                    &transaction,
                    item,
                    notify,
                    settings.language_code.as_deref() == Some("ru"),
                )?;
                let Some(item) = &adult_item else {
                    continue;
                };
                seen_keys.insert(item.tracking_key());
                item
            } else {
                item
            };
            let tracking_key = item.tracking_key();
            if campaigns::steam::is_listing(item) {
                campaigns::fanatical::roll_over(&transaction, item, &first_seen_utc)?;
            }
            if is_gog_listing(item) {
                campaigns::gog::roll_over(&transaction, item, &first_seen_utc)?;
            }
            let tracked = tracking_key_exists(&transaction, &tracking_key)?;
            // Existing silent baseline entries are enriched too, because v12
            // only retained a title/tracking key and cannot identify duplicates.
            let (mut campaign_id, mut new_campaign) = if let Some(newly_created) = epic_discoveries
                .get(&tracking_key)
                .or_else(|| steam_discoveries.get(&tracking_key))
            {
                let campaign_id = transaction.query_row(
                    "SELECT campaign_id FROM campaign_members WHERE tracking_key=?1",
                    [&tracking_key],
                    |row| row.get::<_, String>(0),
                )?;
                (campaign_id, *newly_created)
            } else {
                campaigns::upsert_member(&transaction, item)?
            };
            transaction.execute("INSERT INTO tracked_giveaways(tracking_key,source,source_id,title,first_seen_utc) VALUES(?1,?2,?3,?4,?5) ON CONFLICT(tracking_key) DO UPDATE SET title=excluded.title",params![tracking_key,item.source.storage_name(),item.source_id,item.title,first_seen_utc])?;
            let mut fanatical = campaigns::fanatical::Decision::Ordinary;
            if campaigns::steam::is_listing(item) {
                campaigns::steam::observe(
                    &transaction,
                    &tracking_key,
                    &first_seen_utc,
                    observation_batch.as_deref(),
                )?;
                if settings.allows_source(GiveawaySource::SteamDb)
                    && let Some((id, _)) = campaigns::steam::reconcile_listing(
                        &transaction,
                        &tracking_key,
                        &first_seen_utc,
                    )?
                {
                    campaign_id = id;
                    new_campaign = false;
                } else {
                    fanatical = campaigns::fanatical::reconcile(
                        &transaction,
                        &tracking_key,
                        &first_seen_utc,
                    )?;
                    if matches!(
                        fanatical,
                        campaigns::fanatical::Decision::Merged
                            | campaigns::fanatical::Decision::Ended
                    ) || (new_campaign
                        && campaigns::pairs::reconcile(
                            &transaction,
                            &tracking_key,
                            campaigns::pairs::Check::Discovery,
                        )?)
                    {
                        new_campaign = false;
                    }
                }
            }
            if item.is_dlc
                && item.store == GameStore::Steam
                && new_campaign
                && campaigns::pairs::reconcile(
                    &transaction,
                    &tracking_key,
                    campaigns::pairs::Check::Discovery,
                )?
            {
                new_campaign = false;
            }
            if let Some(country) = epic_country
                && campaigns::epic::is_listing(item)
            {
                (campaign_id, new_campaign) = campaigns::epic::reconcile_listing(
                    &transaction,
                    item,
                    campaign_id,
                    new_campaign,
                    country,
                )?;
            }
            let mode: Option<String> = transaction
                .query_row(
                    "SELECT mode FROM source_initial_policy WHERE source=?1",
                    [item.source.storage_name()],
                    |row| row.get(0),
                )
                .optional()?;
            let notify = match coverage {
                FeedCoverage::Supplement(_) | FeedCoverage::PartialSupplement(_) => {
                    match supplement_baseline.as_deref() {
                        Some("true") => true,
                        None => mode.as_deref() == Some("notifyCurrent"),
                        _ => false,
                    }
                }
                _ => {
                    initialized_sources.contains(&item.source)
                        || mode.as_deref() == Some("notifyCurrent")
                }
            };
            let allowed = settings.allows_source(item.source)
                && settings.allows_store(item.store)
                && (!item.is_dlc || settings.dlc_notifications_enabled)
                && (!item.mobile_platforms.is_mobile()
                    || settings.mobile_games_notifications_enabled);
            let resuming = silent.contains(&(
                item.source,
                item.source.exclusive_store().unwrap_or(item.store),
            ));
            let mut publish = !resuming && !tracked && new_campaign && notify && allowed;
            let mut gog_partner = None;
            if is_gog_listing(item) && settings.gog_notifications_enabled {
                campaigns::gog::observe(&transaction, &tracking_key, &first_seen_utc)?;
                match campaigns::gog::reconcile(&transaction, &tracking_key, publish)? {
                    campaigns::gog::Decision::Merged => continue,
                    campaigns::gog::Decision::Wait(partner) => gog_partner = Some(partner),
                    campaigns::gog::Decision::Ordinary => {}
                }
            }
            if let Some(checks) = confirmation_checks.as_deref_mut() {
                if !tracked
                    && allowed
                    && !matches!(fanatical, campaigns::fanatical::Decision::Ended)
                {
                    let confirmed = origin_waits::confirm(&transaction, item, &campaign_id)?;
                    publish |= !resuming
                        && confirmed
                        && (notify
                            || matches!(coverage, FeedCoverage::Primary | FeedCoverage::Partial));
                }
                let deferred =
                    publish && origin_waits::defer(&transaction, item, &settings, checks)?;
                if allowed && epic_country.is_some() && campaigns::epic::is_listing(item) {
                    epic_fallback::observe(&transaction, &tracking_key)?;
                }
                if deferred {
                    continue;
                }
            }
            if publish {
                let partner = match &fanatical {
                    campaigns::fanatical::Decision::Wait(partner) => Some(partner.as_str()),
                    _ => gog_partner.as_deref(),
                };
                enqueue_notification(
                    &transaction,
                    item,
                    &campaign_id,
                    &first_seen_utc,
                    discovery_batch,
                    position,
                    partner,
                )?;
                if partner.is_some() {
                    continue;
                }
                let mut canonical = item.clone();
                (canonical.title, canonical.url) = transaction.query_row(
                    "SELECT title,url FROM campaigns WHERE id=?1",
                    [&campaign_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )?;
                new_items.push(canonical);
            }
        }
        if adult_baseline.is_some() {
            games_for_farm_adult::finish_check(&transaction)?;
        }
        // Confirmations can also attach to an already tracked weekly offer.
        // Retire its provisional links in the same transaction.
        if epic_country.is_some() {
            origin_waits::expire(&transaction)?;
        }
        cleanup::observe(
            &transaction,
            seen_keys.iter().map(String::as_str),
            observed_at,
        )?;
        if successful_sources.contains(&GiveawaySource::GamesForFarm) {
            games_for_farm_adult::refresh_presence(&transaction, items, observed_at)?;
        }
        for &source in &successful_sources {
            cleanup::finish_feed(&transaction, &settings, source, coverage, observed_at)?;
        }
        for source in [GiveawaySource::FreeSteamKeys, GiveawaySource::GamerPower] {
            if coverage == FeedCoverage::Primary && successful_sources.contains(&source) {
                campaigns::steam::forget_missing(&transaction, source, &first_seen_utc)?;
            }
        }
        // A partial catalogue can contribute verified items, but cannot tell us
        // which other offers already existed during a silent first sync.
        if let FeedCoverage::Supplement(source) = coverage {
            set_metadata(&transaction, &supplement_baseline_key(source), "true")?;
        } else if coverage == FeedCoverage::Primary {
            mark_baseline(&transaction, successful_sources)?;
        }
        transaction.commit()?;
        Ok(DiscoveryResult {
            is_initial_synchronization: !is_initialized,
            new_items,
        })
    }

    pub fn notification(&self, id: &str) -> Result<Option<NotificationRecord>, StorageError> {
        let record=self.connection.query_row(
            "SELECT id,tracking_key,source,kind,title,url,received_at_utc,read_at_utc,delivery_state,delivery_attempts,last_delivery_error,store FROM notification_history WHERE id=?1",
            [id],notification_from_row).optional()?;
        record
            .map(|record| campaigns::enrich(&self.connection, record))
            .transpose()
    }

    pub fn notifications(&self) -> Result<Vec<NotificationRecord>, StorageError> {
        let mut statement=self.connection.prepare(
            "SELECT h.id,h.tracking_key,h.source,h.kind,h.title,h.url,h.received_at_utc,h.read_at_utc,h.delivery_state,h.delivery_attempts,h.last_delivery_error,h.store
             FROM notification_history h JOIN campaigns c ON c.anchor_history_id=h.id
             ORDER BY h.discovery_batch IS NULL,h.discovery_batch DESC,
                CASE WHEN h.discovery_batch IS NOT NULL THEN
                    CASE h.source WHEN 'freeSteamKeys' THEN 0 WHEN 'giveeClub' THEN 1 WHEN 'gamesForFarm' THEN 2 WHEN 'zeros' THEN 3 ELSE 4 END END,
                CASE WHEN h.discovery_batch IS NOT NULL THEN h.source_position END,
                h.received_at_utc DESC,h.id DESC")?;
        let records = statement
            .query_map([], notification_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        records
            .into_iter()
            .map(|record| campaigns::enrich(&self.connection, record))
            .collect()
    }

    pub fn pending_notifications(&self) -> Result<Vec<NotificationRecord>, StorageError> {
        let query=format!("{ELIGIBLE_NOTIFICATION_SELECT}
             ORDER BY history.discovery_batch IS NOT NULL,history.discovery_batch,
                CASE WHEN history.discovery_batch IS NOT NULL THEN
                    CASE history.source WHEN 'freeSteamKeys' THEN 0 WHEN 'giveeClub' THEN 1 WHEN 'gamesForFarm' THEN 2 WHEN 'zeros' THEN 3 ELSE 4 END END,
                CASE WHEN history.discovery_batch IS NOT NULL THEN history.source_position END DESC,
                history.received_at_utc,history.id");
        let mut statement = self.connection.prepare(&query)?;
        let records = statement
            .query_map(
                [cfg!(any(windows, target_os = "linux"))],
                notification_from_row,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        records
            .into_iter()
            .map(|record| campaigns::enrich(&self.connection, record))
            .collect()
    }

    /// Rechecked immediately before delivery. Aliases are never independent
    /// queue entries; any enabled detecting source can make a campaign eligible.
    pub fn notification_for_delivery(
        &self,
        id: &str,
    ) -> Result<Option<NotificationRecord>, StorageError> {
        let query = format!("{ELIGIBLE_NOTIFICATION_SELECT} AND history.id=?2");
        let record = self
            .connection
            .query_row(
                &query,
                params![cfg!(any(windows, target_os = "linux")), id],
                notification_from_row,
            )
            .optional()?;
        record
            .map(|record| campaigns::enrich(&self.connection, record))
            .transpose()
    }

    pub fn record_notification_delivered(&self, id: &str) -> Result<bool, StorageError> {
        Ok(self.connection.execute("UPDATE notification_history SET delivery_state='delivered',delivery_attempts=delivery_attempts+1,last_delivery_error=NULL
            WHERE id IN(SELECT notification_id FROM notification_campaigns WHERE campaign_id=(SELECT campaign_id FROM notification_campaigns WHERE notification_id=?1))",[id])?>0)
    }

    pub fn record_notification_delivery_failure(
        &self,
        id: &str,
        error: &str,
    ) -> Result<bool, StorageError> {
        // A late failed response must never undo another alias' successful OS
        // delivery recorded while a campaign was being merged.
        Ok(self.connection.execute("UPDATE notification_history SET delivery_state='pending',delivery_attempts=delivery_attempts+1,last_delivery_error=?1
            WHERE id=?2 AND delivery_state NOT IN ('delivered','suppressed')",params![error,id])?>0)
    }

    pub fn mark_notification_read(&self, id: &str) -> Result<bool, StorageError> {
        Ok(self.connection.execute("UPDATE notification_history SET read_at_utc=COALESCE(read_at_utc,?1)
            WHERE id IN(SELECT notification_id FROM notification_campaigns WHERE campaign_id=(SELECT campaign_id FROM notification_campaigns WHERE notification_id=?2))",params![now_utc()?,id])?>0)
    }

    pub fn mark_all_notifications_read(&self) -> Result<u64, StorageError> {
        let count = self.counts()?.unread_notifications;
        self.connection.execute(
            "UPDATE notification_history SET read_at_utc=?1 WHERE read_at_utc IS NULL
             AND id NOT IN (SELECT notification_id FROM fanatical_waits)
             AND id NOT IN (SELECT notification_id FROM gog_waits)",
            [now_utc()?],
        )?;
        Ok(count)
    }

    pub fn clear_giveaway_data(&mut self) -> Result<(), StorageError> {
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute("DELETE FROM retired_publications", [])?;
        steam_news::reset_monitor(&transaction)?;
        transaction.execute("DELETE FROM origin_waits", [])?;
        steam_packages::reset(&transaction)?;
        transaction.execute("DELETE FROM fanatical_waits", [])?;
        transaction.execute("DELETE FROM fanatical_pages", [])?;
        transaction.execute_batch(
            "DELETE FROM gog_waits; DELETE FROM gog_links;
            DELETE FROM gog_offers; DELETE FROM gog_banner;",
        )?;
        transaction.execute("DELETE FROM games_for_farm_pages", [])?;
        transaction.execute("DELETE FROM notification_campaigns", [])?;
        transaction.execute("DELETE FROM campaign_members", [])?;
        transaction.execute("DELETE FROM campaigns", [])?;
        transaction.execute("DELETE FROM redirect_cache", [])?;
        transaction.execute("DELETE FROM source_status", [])?;
        transaction.execute("DELETE FROM source_initial_policy", [])?;
        transaction.execute(
            "DELETE FROM app_metadata WHERE key GLOB 'store.resume.*'",
            [],
        )?;
        transaction.execute("DELETE FROM notification_history", [])?;
        transaction.execute("DELETE FROM tracked_giveaways", [])?;
        games_for_farm_adult::reset(&transaction)?;
        for source in GiveawaySource::ALL {
            transaction.execute(
                "INSERT INTO source_initial_policy(source,mode) VALUES(?1,'silent')",
                [source.storage_name()],
            )?;
            transaction.execute(
                "DELETE FROM app_metadata WHERE key = ?1",
                [source_baseline_key(source)],
            )?;
            set_metadata(&transaction, &supplement_baseline_key(source), "silent")?;
        }
        set_metadata(&transaction, TRACKING_INITIALIZED_KEY, "false")?;
        set_metadata(&transaction, FORCE_SILENT_BASELINE_KEY, "true")?;
        transaction.execute(
            "DELETE FROM app_metadata WHERE key = ?1",
            [STARTUP_SETUP_PENDING_KEY],
        )?;
        transaction.commit()?;
        self.connection
            .execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }
}

fn capture_initial_modes(
    transaction: &Transaction<'_>,
    settings: &AppSettings,
) -> Result<bool, StorageError> {
    let is_initialized =
        metadata_value(transaction, TRACKING_INITIALIZED_KEY)?.is_some_and(|value| value == "true");
    let force_silent = metadata_value(transaction, FORCE_SILENT_BASELINE_KEY)?
        .is_some_and(|value| value == "true");
    // Capture the choice for every currently enabled source before the first
    // independent completion changes the global initialization marker.
    if !is_initialized {
        for source in GiveawaySource::ALL {
            if force_silent || settings.allows_source(source) {
                let mode = if force_silent {
                    InitialSyncMode::Silent
                } else {
                    settings
                        .initial_sync_mode
                        .unwrap_or(InitialSyncMode::Silent)
                };
                transaction.execute(
                    "INSERT OR IGNORE INTO source_initial_policy(source,mode) VALUES(?1,?2)",
                    params![source.storage_name(), mode.storage_name()],
                )?;
            }
        }
    }
    Ok(is_initialized)
}

fn mark_baseline(
    tx: &Transaction<'_>,
    sources: impl IntoIterator<Item = GiveawaySource>,
) -> Result<(), StorageError> {
    set_metadata(tx, TRACKING_INITIALIZED_KEY, "true")?;
    tx.execute(
        "DELETE FROM app_metadata WHERE key=?1",
        [FORCE_SILENT_BASELINE_KEY],
    )?;
    for source in sources {
        set_metadata(tx, &source_baseline_key(source), "true")?;
        tx.execute(
            "INSERT OR IGNORE INTO source_initial_policy(source,mode) VALUES(?1,'silent')",
            [source.storage_name()],
        )?;
    }
    Ok(())
}

fn source_display_order_from_json(value: &str) -> Vec<GiveawaySource> {
    let entries: Vec<serde_json::Value> = serde_json::from_str(value).unwrap_or_default();
    unique_source_display_order(
        entries
            .into_iter()
            .filter_map(|entry| serde_json::from_value(entry).ok()),
    )
}

fn unique_source_display_order(
    sources: impl IntoIterator<Item = GiveawaySource>,
) -> Vec<GiveawaySource> {
    let mut seen = HashSet::new();
    sources
        .into_iter()
        .filter(|source| seen.insert(*source))
        .collect()
}

fn supplement_baseline_key(source: GiveawaySource) -> String {
    format!("supplement.baseline.{}", source.storage_name())
}

fn source_baseline_key(source: GiveawaySource) -> String {
    format!("tracking_initialized:{}", source.storage_name())
}

/// Older profiles had only a global flag. Infer source baselines only from
/// actual stored items/history; enabled settings alone do not prove a check.
fn import_known_source_baselines(transaction: &Transaction<'_>) -> Result<(), StorageError> {
    if !metadata_value(transaction, TRACKING_INITIALIZED_KEY)?.is_some_and(|value| value == "true")
    {
        return Ok(());
    }
    for source in GiveawaySource::ALL {
        let has_evidence = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM tracked_giveaways WHERE source = ?1)
                 OR EXISTS(SELECT 1 FROM notification_history WHERE source = ?1)",
            [source.storage_name()],
            |row| row.get::<_, bool>(0),
        )?;
        if has_evidence {
            set_metadata(transaction, &source_baseline_key(source), "true")?;
        }
    }
    Ok(())
}

fn back_up_and_remove_damaged_database(
    path: &Path,
    original_error: &StorageError,
) -> Result<DatabaseRecoveryReport, StorageError> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("giveaway-scout.db");
    let backup_path = path.with_file_name(format!(
        "{file_name}.corrupt-{}-{}.backup",
        OffsetDateTime::now_utc().unix_timestamp(),
        Uuid::new_v4().simple()
    ));

    copy_database_file(path, &backup_path, path, &backup_path)?;
    for suffix in ["-wal", "-shm"] {
        let source = database_sidecar_path(path, suffix);
        if source.is_file() {
            let backup = database_sidecar_path(&backup_path, suffix);
            copy_database_file(&source, &backup, path, &backup_path)?;
        }
    }

    for file in [
        database_sidecar_path(path, "-wal"),
        database_sidecar_path(path, "-shm"),
        path.to_path_buf(),
    ] {
        if file.exists() {
            fs::remove_file(&file)
                .map_err(|source| StorageError::RemoveDamagedDatabase { path: file, source })?;
        }
    }

    Ok(DatabaseRecoveryReport {
        backup_path: backup_path.to_string_lossy().into_owned(),
        original_error: original_error.to_string(),
    })
}

fn copy_database_file(
    source_path: &Path,
    destination_path: &Path,
    database_path: &Path,
    backup_path: &Path,
) -> Result<(), StorageError> {
    fs::copy(source_path, destination_path).map_err(|source| {
        StorageError::BackupDamagedDatabase {
            path: database_path.to_path_buf(),
            backup_path: backup_path.to_path_buf(),
            source,
        }
    })?;
    Ok(())
}

fn database_sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut value = path.as_os_str().to_os_string();
    value.push(suffix);
    value.into()
}

fn enqueue_notification(
    tx: &Transaction<'_>,
    item: &GiveawayItem,
    campaign: &str,
    received_at: &str,
    batch: i64,
    position: usize,
    partner: Option<&str>,
) -> Result<String, StorageError> {
    let id = Uuid::new_v4().to_string();
    let position = i64::try_from(position).map_err(|_| StorageError::InvalidDiscoveryBatch)?;
    tx.execute(
        "INSERT INTO notification_history(id,tracking_key,source,kind,title,url,received_at_utc,read_at_utc,delivery_state,delivery_attempts,last_delivery_error,store,discovery_batch,source_position)
         VALUES(?1,?2,?3,?4,?5,?6,?7,NULL,'pending',0,NULL,?8,?9,?10)",
        params![id,item.tracking_key(),item.source.storage_name(),item.kind.storage_name(),item.title,item.url,received_at,item.store.storage_name(),batch,position],
    )?;
    tx.execute(
        "INSERT INTO notification_campaigns(notification_id,campaign_id) VALUES(?1,?2)",
        params![id, campaign],
    )?;
    if let Some(partner) = partner {
        // A non-anchor alias is invisible both to history and delivery.
        if item.store == GameStore::Gog {
            campaigns::gog::defer(tx, &id, partner, received_at)?;
        } else {
            campaigns::fanatical::defer(tx, &id, partner, received_at)?;
        }
    } else {
        tx.execute(
            "UPDATE campaigns SET anchor_history_id=?1 WHERE id=?2",
            params![id, campaign],
        )?;
    }
    campaigns::synchronize(tx, campaign)?;
    Ok(id)
}

fn notification_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<NotificationRecord> {
    Ok(NotificationRecord {
        campaign_id: None,
        origin_source: None,
        origin_name: None,
        detected_sources: Vec::new(),
        store: GameStore::from_storage_name(&row.get::<_, String>(11)?),
        mobile_platforms: Default::default(),
        is_dlc: false,
        id: row.get(0)?,
        tracking_key: row.get(1)?,
        source: row.get(2)?,
        kind: row.get(3)?,
        title: row.get(4)?,
        url: row.get(5)?,
        received_at_utc: row.get(6)?,
        read_at_utc: row.get(7)?,
        delivery_state: row.get(8)?,
        delivery_attempts: row.get(9)?,
        last_delivery_error: row.get(10)?,
        expires_at_utc: None,
        claim_page_title: None,
        steam_news: None,
    })
}

fn tracking_key_exists(
    transaction: &Transaction<'_>,
    tracking_key: &str,
) -> Result<bool, StorageError> {
    Ok(transaction
        .query_row(
            "SELECT 1 FROM tracked_giveaways WHERE tracking_key = ?1",
            [tracking_key],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

fn set_metadata(transaction: &Transaction<'_>, key: &str, value: &str) -> Result<(), StorageError> {
    transaction.execute(
        r#"INSERT INTO app_metadata(key, value) VALUES (?1, ?2)
        ON CONFLICT(key) DO UPDATE SET value = excluded.value"#,
        params![key, value],
    )?;
    Ok(())
}

fn metadata_value(connection: &Connection, key: &str) -> Result<Option<String>, StorageError> {
    connection
        .query_row(
            "SELECT value FROM app_metadata WHERE key = ?1",
            [key],
            |row| row.get(0),
        )
        .optional()
        .map_err(StorageError::from)
}

fn now_utc() -> Result<String, StorageError> {
    Ok(OffsetDateTime::now_utc().format(&Rfc3339)?)
}
