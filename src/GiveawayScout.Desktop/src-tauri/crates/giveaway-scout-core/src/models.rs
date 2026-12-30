use serde::{Deserialize, Serialize};

pub(crate) const HIDDEN_GAMES_FOR_FARM_ID_PREFIX: &str = "hidden18:";
pub(crate) const GAMES_FOR_FARM_GIVEAWAYS_URL: &str = "https://give.gamesforfarm.com/";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GiveawaySource {
    GiveeClub,
    GamesForFarm,
    Zeros,
    FreeSteamKeys,
    GamerPower,
    EpicGamesStore,
    SteamDb,
    Fanatical,
    SteamNews,
}

impl GiveawaySource {
    pub const ALL: [Self; 9] = [
        Self::FreeSteamKeys,
        Self::GiveeClub,
        Self::GamesForFarm,
        Self::Zeros,
        Self::GamerPower,
        Self::EpicGamesStore,
        Self::SteamDb,
        Self::Fanatical,
        Self::SteamNews,
    ];

    /// Only single-store sources can be paused as a whole by a store filter.
    /// Mixed feeds still need to record skipped offers and detect other stores.
    pub const fn exclusive_store(self) -> Option<GameStore> {
        match self {
            Self::SteamDb
            | Self::SteamNews
            | Self::FreeSteamKeys
            | Self::Zeros
            | Self::Fanatical => Some(GameStore::Steam),
            Self::EpicGamesStore => Some(GameStore::EpicGames),
            Self::GiveeClub | Self::GamesForFarm | Self::GamerPower => None,
        }
    }

    pub const fn tracking_prefix(self) -> &'static str {
        match self {
            Self::GiveeClub => "GiveeClub",
            Self::GamesForFarm => "GamesForFarm",
            Self::Zeros => "Zeros",
            Self::FreeSteamKeys => "FreeSteamKeys",
            Self::GamerPower => "GamerPower",
            Self::EpicGamesStore => "EpicGamesStore",
            Self::SteamDb => "SteamDb",
            Self::SteamNews => "SteamNews",
            Self::Fanatical => "Fanatical",
        }
    }

    pub const fn storage_name(self) -> &'static str {
        match self {
            Self::GiveeClub => "giveeClub",
            Self::GamesForFarm => "gamesForFarm",
            Self::Zeros => "zeros",
            Self::FreeSteamKeys => "freeSteamKeys",
            Self::GamerPower => "gamerPower",
            Self::EpicGamesStore => "epicGamesStore",
            Self::SteamDb => "steamDb",
            Self::SteamNews => "steamNews",
            Self::Fanatical => "fanatical",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GiveawayKind {
    Giveaway,
    Raffle,
    GoingPaid,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GameStore {
    Steam,
    EpicGames,
    Gog,
    #[default]
    Unknown,
}

impl GameStore {
    pub fn from_storage_name(value: &str) -> Self {
        match value {
            "steam" => Self::Steam,
            "epicGames" => Self::EpicGames,
            "gog" => Self::Gog,
            _ => Self::Unknown,
        }
    }

    pub const fn display_name(self) -> Option<&'static str> {
        match self {
            Self::Steam => Some("Steam"),
            Self::EpicGames => Some("Epic Games"),
            Self::Gog => Some("GOG"),
            Self::Unknown => None,
        }
    }

    pub const fn storage_name(self) -> &'static str {
        match self {
            Self::Steam => "steam",
            Self::EpicGames => "epicGames",
            Self::Gog => "gog",
            Self::Unknown => "unknown",
        }
    }
}

/// A mobile-only offer. A promotion that also includes PC uses `None`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MobilePlatforms {
    #[default]
    None,
    /// Feed-only hint. A storefront alone does not confirm a new PC edition.
    #[serde(rename(serialize = "none"), skip_deserializing)]
    StoreOnly,
    Android,
    Ios,
    Both,
    /// Older data may identify a mobile offer without naming either OS.
    Mobile,
}

impl MobilePlatforms {
    pub const fn is_mobile(self) -> bool {
        !matches!(self, Self::None | Self::StoreOnly)
    }

    pub const fn storage_name(self) -> &'static str {
        match self {
            Self::None | Self::StoreOnly => "none",
            Self::Android => "android",
            Self::Ios => "ios",
            Self::Both => "both",
            Self::Mobile => "mobile",
        }
    }

    pub fn from_storage_name(value: &str) -> Self {
        match value {
            "android" => Self::Android,
            "ios" => Self::Ios,
            "both" => Self::Both,
            "mobile" => Self::Mobile,
            _ => Self::None,
        }
    }

    pub const fn display_name(self) -> Option<&'static str> {
        match self {
            Self::Android => Some("Android"),
            Self::Ios => Some("iOS"),
            Self::Both => Some("Android, iOS"),
            Self::Mobile => Some("Mobile"),
            Self::None | Self::StoreOnly => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DateFormat {
    #[default]
    Dmy,
    Mdy,
    Ymd,
}

impl DateFormat {
    pub const fn storage_name(self) -> &'static str {
        match self {
            Self::Dmy => "dmy",
            Self::Mdy => "mdy",
            Self::Ymd => "ymd",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TimeFormat {
    #[default]
    H24,
    H12,
}

impl TimeFormat {
    pub const fn storage_name(self) -> &'static str {
        match self {
            Self::H24 => "h24",
            Self::H12 => "h12",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InitialSyncMode {
    Silent,
    NotifyCurrent,
}

impl InitialSyncMode {
    pub const fn storage_name(self) -> &'static str {
        match self {
            Self::Silent => "silent",
            Self::NotifyCurrent => "notifyCurrent",
        }
    }

    pub fn from_storage_name(value: &str) -> Option<Self> {
        match value {
            "silent" => Some(Self::Silent),
            "notifyCurrent" => Some(Self::NotifyCurrent),
            _ => None,
        }
    }
}

impl GiveawayKind {
    pub const fn storage_name(self) -> &'static str {
        match self {
            Self::Giveaway => "giveaway",
            Self::Raffle => "raffle",
            Self::GoingPaid => "goingPaid",
        }
    }

    pub const fn hidden_games_for_farm_title(self, russian: bool) -> &'static str {
        match (self, russian) {
            (Self::Giveaway, true) => "Новая раздача 18+",
            (Self::Raffle, true) => "Новый розыгрыш 18+",
            (Self::Giveaway, false) => "New 18+ giveaway",
            (Self::Raffle, false) => "New 18+ raffle",
            (Self::GoingPaid, true) => "Игра станет платной",
            (Self::GoingPaid, false) => "Game going paid",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GiveawayItem {
    pub source: GiveawaySource,
    pub source_id: String,
    pub title: String,
    pub url: String,
    pub kind: GiveawayKind,
    #[serde(default)]
    pub store: GameStore,
    #[serde(default)]
    pub mobile_platforms: MobilePlatforms,
    #[serde(default)]
    pub is_dlc: bool,
    pub details: Option<String>,
}

impl GiveawayItem {
    pub fn tracking_key(&self) -> String {
        let content = if self.is_dlc { "dlc:" } else { "" };
        let device = if self.mobile_platforms.is_mobile() {
            "mobile:"
        } else {
            ""
        };
        format!(
            "{}:{content}{device}{}",
            self.source.tracking_prefix(),
            self.source_id
        )
    }

    pub fn is_hidden_games_for_farm_adult(&self) -> bool {
        self.source == GiveawaySource::GamesForFarm
            && self.source_id.starts_with(HIDDEN_GAMES_FOR_FARM_ID_PREFIX)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryResult {
    pub is_initial_synchronization: bool,
    pub new_items: Vec<GiveawayItem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LogLevels {
    pub error: bool,
    pub warn: bool,
    pub info: bool,
    pub debug: bool,
}

impl Default for LogLevels {
    fn default() -> Self {
        Self {
            error: true,
            warn: true,
            info: true,
            debug: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSettings {
    /// Retained for older settings clients; scheduling uses per-source intervals.
    pub check_interval_minutes: u32,
    #[serde(default)]
    pub source_check_intervals: SourceCheckIntervals,
    /// An empty list uses the default display order. Older updates may omit this field.
    #[serde(default)]
    pub source_display_order: Option<Vec<GiveawaySource>>,
    pub http_timeout_seconds: u32,
    pub http_retry_count: u32,
    pub givee_club_enabled: bool,
    pub games_for_farm_enabled: bool,
    #[serde(default)]
    pub games_for_farm_adult_notifications_enabled: bool,
    /// Settings sent by an older client may omit this source; keep it disabled in that case.
    #[serde(default)]
    pub zeros_enabled: bool,
    #[serde(default = "enabled_by_default")]
    pub free_steam_keys_enabled: bool,
    #[serde(default)]
    pub gamer_power_enabled: bool,
    #[serde(default)]
    pub epic_games_store_enabled: bool,
    #[serde(default)]
    pub epic_games_country: Option<String>,
    #[serde(default)]
    pub steam_country: Option<String>,
    #[serde(default)]
    pub steam_db_enabled: bool,
    #[serde(default)]
    pub steam_news_enabled: bool,
    #[serde(default = "default_fanatical_enabled")]
    pub fanatical_enabled: bool,
    #[serde(default = "enabled_by_default")]
    pub steam_notifications_enabled: bool,
    #[serde(default = "enabled_by_default")]
    pub epic_games_notifications_enabled: bool,
    #[serde(default = "enabled_by_default")]
    pub gog_notifications_enabled: bool,
    #[serde(default)]
    pub mobile_games_notifications_enabled: bool,
    #[serde(default)]
    pub dlc_notifications_enabled: bool,
    pub notification_sound_enabled: bool,
    /// Applies only to background application update checks in the GUI.
    #[serde(default = "enabled_by_default")]
    pub automatic_update_checks: bool,
    #[serde(default = "enabled_by_default")]
    pub auto_cleanup_enabled: bool,
    pub start_at_login: bool,
    #[serde(default)]
    pub autostart_target: AutostartTarget,
    /// Applies only to OS autostart; ordinary launches still open the window.
    #[serde(default)]
    pub start_in_tray: bool,
    pub keep_running_in_tray: bool,
    pub language_code: Option<String>,
    #[serde(default)]
    pub date_format: DateFormat,
    #[serde(default)]
    pub time_format: TimeFormat,
    #[serde(default)]
    pub log_levels: LogLevels,
    #[serde(default = "default_log_max_file_size_mb")]
    pub log_max_file_size_mb: u32,
    /// Total number of log files, including the current file.
    #[serde(default = "default_log_file_count")]
    pub log_file_count: u32,
    /// An absolute native path; unset means the application's standard log directory.
    #[serde(default)]
    pub log_directory: Option<String>,
    pub initial_sync_mode: Option<InitialSyncMode>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SourceCheckIntervals {
    pub free_steam_keys: u32,
    pub givee_club: u32,
    pub games_for_farm: u32,
    pub zeros: u32,
    pub gamer_power: u32,
    pub epic_games_store: u32,
    pub steam_db: u32,
    pub steam_news: u32,
    pub fanatical: u32,
}

impl SourceCheckIntervals {
    pub const fn for_source(&self, source: GiveawaySource) -> u32 {
        match source {
            GiveawaySource::FreeSteamKeys => self.free_steam_keys,
            GiveawaySource::GiveeClub => self.givee_club,
            GiveawaySource::GamesForFarm => self.games_for_farm,
            GiveawaySource::Zeros => self.zeros,
            GiveawaySource::GamerPower => self.gamer_power,
            GiveawaySource::EpicGamesStore => self.epic_games_store,
            GiveawaySource::SteamDb => self.steam_db,
            GiveawaySource::SteamNews => self.steam_news,
            GiveawaySource::Fanatical => self.fanatical,
        }
    }
}

impl Default for SourceCheckIntervals {
    fn default() -> Self {
        Self {
            free_steam_keys: 60,
            givee_club: 60,
            games_for_farm: 60,
            zeros: 60,
            gamer_power: 60,
            epic_games_store: 60,
            steam_db: 60,
            steam_news: 60,
            fanatical: 60,
        }
    }
}

fn enabled_by_default() -> bool {
    true
}

fn default_fanatical_enabled() -> bool {
    cfg!(any(windows, target_os = "linux"))
}

fn default_log_max_file_size_mb() -> u32 {
    5
}

fn default_log_file_count() -> u32 {
    3
}

impl AppSettings {
    pub fn defaults_for_epic_country(country: Option<&str>) -> Self {
        let country = country.filter(|country| valid_epic_games_country(country));
        Self {
            epic_games_store_enabled: country.is_some(),
            epic_games_country: country.map(str::to_owned),
            ..Self::default()
        }
    }

    pub(crate) const fn allows_hidden_games_for_farm_adult(&self) -> bool {
        self.games_for_farm_enabled
            && self.steam_notifications_enabled
            && self.games_for_farm_adult_notifications_enabled
    }

    pub const fn check_interval_for(&self, source: GiveawaySource) -> u32 {
        self.source_check_intervals.for_source(source)
    }

    pub const fn source_blocked_by_store(&self, source: GiveawaySource) -> Option<GameStore> {
        match source.exclusive_store() {
            Some(store) if !self.allows_store(store) => Some(store),
            _ => None,
        }
    }

    /// Source preferences survive store toggles. Use this for scheduling and
    /// delivery, and the individual preference for saving a user's choice.
    pub const fn allows_source(&self, source: GiveawaySource) -> bool {
        if self.source_blocked_by_store(source).is_some() {
            return false;
        }
        match source {
            GiveawaySource::GiveeClub => self.givee_club_enabled,
            GiveawaySource::GamesForFarm => self.games_for_farm_enabled,
            GiveawaySource::Zeros => self.zeros_enabled,
            GiveawaySource::FreeSteamKeys => self.free_steam_keys_enabled,
            GiveawaySource::GamerPower => self.gamer_power_enabled,
            GiveawaySource::EpicGamesStore => {
                self.epic_games_store_enabled && self.epic_games_country.is_some()
            }
            GiveawaySource::SteamDb => self.steam_db_enabled,
            GiveawaySource::SteamNews => self.steam_news_enabled && self.steam_country.is_some(),
            // Runtime availability is independent of the preference. A missing
            // reader must not mark the source successfully synchronized.
            GiveawaySource::Fanatical => {
                cfg!(any(windows, target_os = "linux")) && self.fanatical_enabled
            }
        }
    }

    pub const fn allows_store(&self, store: GameStore) -> bool {
        match store {
            GameStore::Steam => self.steam_notifications_enabled,
            GameStore::EpicGames => self.epic_games_notifications_enabled,
            GameStore::Gog => self.gog_notifications_enabled,
            GameStore::Unknown => true,
        }
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            check_interval_minutes: 60,
            source_check_intervals: SourceCheckIntervals::default(),
            source_display_order: Some(Vec::new()),
            http_timeout_seconds: 30,
            http_retry_count: 2,
            givee_club_enabled: true,
            games_for_farm_enabled: true,
            games_for_farm_adult_notifications_enabled: true,
            zeros_enabled: true,
            free_steam_keys_enabled: true,
            gamer_power_enabled: true,
            epic_games_store_enabled: false,
            epic_games_country: None,
            steam_country: None,
            steam_db_enabled: true,
            steam_news_enabled: false,
            fanatical_enabled: default_fanatical_enabled(),
            steam_notifications_enabled: true,
            epic_games_notifications_enabled: true,
            gog_notifications_enabled: true,
            mobile_games_notifications_enabled: false,
            dlc_notifications_enabled: false,
            notification_sound_enabled: true,
            automatic_update_checks: true,
            auto_cleanup_enabled: true,
            start_at_login: false,
            autostart_target: AutostartTarget::Gui,
            start_in_tray: false,
            keep_running_in_tray: false,
            language_code: None,
            date_format: DateFormat::default(),
            time_format: TimeFormat::default(),
            log_levels: LogLevels::default(),
            log_max_file_size_mb: default_log_max_file_size_mb(),
            log_file_count: default_log_file_count(),
            log_directory: None,
            initial_sync_mode: None,
        }
    }
}

pub fn valid_epic_games_country(country: &str) -> bool {
    valid_store_country(country)
}

pub fn valid_store_country(country: &str) -> bool {
    // ISO 3166-1 alpha-2. Region is a separate preference from the UI language.
    const COUNTRIES: &str = "AD AE AF AG AI AL AM AO AQ AR AS AT AU AW AX AZ \
        BA BB BD BE BF BG BH BI BJ BL BM BN BO BQ BR BS BT BV BW BY BZ \
        CA CC CD CF CG CH CI CK CL CM CN CO CR CU CV CW CX CY CZ \
        DE DJ DK DM DO DZ EC EE EG EH ER ES ET FI FJ FK FM FO FR \
        GA GB GD GE GF GG GH GI GL GM GN GP GQ GR GS GT GU GW GY \
        HK HM HN HR HT HU ID IE IL IM IN IO IQ IR IS IT JE JM JO JP \
        KE KG KH KI KM KN KP KR KW KY KZ LA LB LC LI LK LR LS LT LU LV LY \
        MA MC MD ME MF MG MH MK ML MM MN MO MP MQ MR MS MT MU MV MW MX MY MZ \
        NA NC NE NF NG NI NL NO NP NR NU NZ OM PA PE PF PG PH PK PL PM PN PR PS PT PW PY \
        QA RE RO RS RU RW SA SB SC SD SE SG SH SI SJ SK SL SM SN SO SR SS ST SV SX SY SZ \
        TC TD TF TG TH TJ TK TL TM TN TO TR TT TV TW TZ UA UG UM US UY UZ \
        VA VC VE VG VI VN VU WF WS YE YT ZA ZM ZW";
    COUNTRIES
        .split_ascii_whitespace()
        .any(|code| code == country)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AutostartTarget {
    #[default]
    Gui,
    Cli,
}

impl AutostartTarget {
    pub const fn storage_name(self) -> &'static str {
        match self {
            Self::Gui => "gui",
            Self::Cli => "cli",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataCounts {
    pub tracked_giveaways: u64,
    pub notification_history: u64,
    pub unread_notifications: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SteamNewsStatus {
    Planned,
    Overdue,
    Cancelled,
    Paid,
    Undated,
}

/// Author's calendar day, optionally refined to an instant when a time zone is known.
/// A planned price change is never the expiry of a Free to Keep package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteamNewsDetails {
    pub date: String,
    pub at_utc: Option<String>,
    pub tentative: bool,
    pub announcement_url: String,
    pub status: SteamNewsStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteamNewsUpdate {
    pub app_id: u32,
    pub gid: String,
    pub published: i64,
    pub title: String,
    pub details: SteamNewsDetails,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steam_news: Option<SteamNewsDetails>,
    #[serde(default)]
    pub campaign_id: Option<String>,
    #[serde(default)]
    pub origin_source: Option<GiveawaySource>,
    #[serde(default)]
    pub origin_name: Option<String>,
    #[serde(default)]
    pub detected_sources: Vec<GiveawaySource>,
    #[serde(default)]
    pub store: GameStore,
    #[serde(default)]
    pub mobile_platforms: MobilePlatforms,
    #[serde(default)]
    pub is_dlc: bool,
    pub id: String,
    pub tracking_key: Option<String>,
    pub source: String,
    pub kind: String,
    pub title: String,
    pub url: String,
    pub received_at_utc: String,
    pub read_at_utc: Option<String>,
    pub delivery_state: String,
    pub delivery_attempts: u32,
    pub last_delivery_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_utc: Option<String>,
    /// Name of the DLC page on which a confirmed base game is claimed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_page_title: Option<String>,
}

impl NotificationRecord {
    pub fn platform_display_name(&self, russian: bool) -> Option<String> {
        let devices = match self.mobile_platforms {
            MobilePlatforms::Mobile if russian => Some("Мобильные устройства"),
            platforms => platforms.display_name(),
        };
        let platform = match (self.store.display_name(), devices) {
            (Some(store), Some(devices)) => Some(format!("{store} · {devices}")),
            (store, devices) => store.or(devices).map(str::to_owned),
        };
        if self.is_dlc {
            Some(platform.map_or_else(|| "DLC".into(), |label| format!("{label} · DLC")))
        } else {
            platform
        }
    }

    pub fn is_hidden_games_for_farm_adult(&self) -> bool {
        self.source == GiveawaySource::GamesForFarm.storage_name()
            && self.tracking_key.as_deref().is_some_and(|key| {
                key.strip_prefix("GamesForFarm:")
                    .is_some_and(|id| id.starts_with(HIDDEN_GAMES_FOR_FARM_ID_PREFIX))
            })
    }

    pub fn hidden_games_for_farm_title(&self, russian: bool) -> Option<&'static str> {
        self.is_hidden_games_for_farm_adult().then(|| {
            let kind = if self.kind == GiveawayKind::Raffle.storage_name() {
                GiveawayKind::Raffle
            } else {
                GiveawayKind::Giveaway
            };
            kind.hidden_games_for_farm_title(russian)
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationHistoryPage {
    pub items: Vec<NotificationRecord>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SourcePhase {
    Disabled,
    Waiting,
    Checking,
    Ok,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceStatus {
    pub source: GiveawaySource,
    pub phase: SourcePhase,
    pub last_started_at_utc: Option<String>,
    pub last_completed_at_utc: Option<String>,
    pub last_successful_check_utc: Option<String>,
    pub next_check_at_utc: Option<String>,
    pub last_error: Option<crate::monitoring::SourceFailure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_warning: Option<crate::monitoring::SourceFailure>,
    pub last_new_items: u64,
    pub unresolved_links: u64,
}

impl SourceStatus {
    pub fn new(source: GiveawaySource) -> Self {
        Self {
            source,
            phase: SourcePhase::Waiting,
            last_started_at_utc: None,
            last_completed_at_utc: None,
            last_successful_check_utc: None,
            next_check_at_utc: None,
            last_error: None,
            last_warning: None,
            last_new_items: 0,
            unresolved_links: 0,
        }
    }
}
