pub mod campaign_identity;
pub mod delivery;
pub mod models;
pub mod monitoring;
pub mod redirects;
pub mod sources;
pub mod steam_news;
pub mod steam_offers;
pub mod storage;

pub use campaign_identity::{
    CampaignIdentity, fanatical_game_slug, identify_campaign, is_free_steam_keys_redirect,
    is_gamer_power_redirect, known_destination, steam_store_app_id,
};

use serde::Serialize;

pub use delivery::{
    DeliveryError, DeliveryReport, dispatch_pending_notifications,
    dispatch_pending_notifications_where, dispatch_pending_notifications_with_settings,
};

pub use models::{
    AppSettings, AutostartTarget, DataCounts, DateFormat, DiscoveryResult, GameStore, GiveawayItem,
    GiveawayKind, GiveawaySource, InitialSyncMode, LogLevels, MobilePlatforms, NotificationRecord,
    SourceCheckIntervals, SourcePhase, SourceStatus, SteamNewsDetails, SteamNewsStatus,
    SteamNewsUpdate, TimeFormat,
};
pub use monitoring::{
    HttpPageFetcher, MonitoringOutcome, PageFetchError, PageFetcher, SourceCheckResult,
    SourceFailure, SourceFailureReason, apply_source_check, apply_source_check_in_batch,
    apply_supplement_in_batch, check_source, check_source_in_region, check_sources,
    check_steam_db_with_dlc,
};
pub use redirects::{
    HttpRedirectTransport, OriginResolveError, OriginResolver, RedirectResponse, RedirectTransport,
};
pub use sources::{
    FREE_STEAM_KEYS_DLC_FEED_URL, FREE_STEAM_KEYS_FEED_URL, GAMER_POWER_DLC_FEED_URL,
    GAMES_FOR_FARM_FEED_URL, GIVEE_CLUB_FEED_URL, SourceParseError, ZEROS_FEED_URL,
    parse_free_steam_keys, parse_free_steam_keys_dlc, parse_gamer_power_dlc, parse_games_for_farm,
    parse_givee_club, parse_zeros,
};
pub use storage::{Database, DatabaseRecoveryReport, SteamCandidate, StorageError};

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppState {
    pub app_name: &'static str,
    pub version: &'static str,
    pub platform: &'static str,
    pub architecture: &'static str,
    pub is_development: bool,
    pub cli_autostart_available: bool,
}

impl AppState {
    pub const fn new(
        version: &'static str,
        platform: &'static str,
        architecture: &'static str,
        is_development: bool,
        cli_autostart_available: bool,
    ) -> Self {
        Self {
            app_name: "Giveaway Scout",
            version,
            platform,
            architecture,
            is_development,
            cli_autostart_available,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::AppState;

    #[test]
    fn app_state_serializes_with_the_frontend_contract() {
        let state = AppState::new("0.1.0", "linux", "x86_64", true, false);
        let json = serde_json::to_value(state).expect("app state should serialize");

        assert_eq!(json["appName"], "Giveaway Scout");
        assert_eq!(json["version"], "0.1.0");
        assert_eq!(json["platform"], "linux");
        assert_eq!(json["architecture"], "x86_64");
        assert_eq!(json["isDevelopment"], true);
        assert_eq!(json["cliAutostartAvailable"], false);
    }
}
