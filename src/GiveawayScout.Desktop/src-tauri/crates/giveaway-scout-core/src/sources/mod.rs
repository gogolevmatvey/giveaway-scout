mod dlc;
mod epic_games_store;
mod fanatical;
mod free_steam_keys;
mod gamer_power;
mod games_for_farm;
mod givee_club;
mod steam_db;
mod zeros;

pub use crate::campaign_identity::games_for_farm_page_url;
pub use epic_games_store::{
    EPIC_GAMES_STORE_FEED_ENDPOINT, epic_games_store_feed_url, parse_epic_games_store,
};
pub use fanatical::fanatical_giveaway;
pub use free_steam_keys::{
    FREE_STEAM_KEYS_DLC_FEED_URL, FREE_STEAM_KEYS_FEED_URL, parse_free_steam_keys,
    parse_free_steam_keys_dlc,
};
pub(crate) use gamer_power::mobile_title;
pub use gamer_power::{
    GAMER_POWER_DLC_FEED_URL, GAMER_POWER_FEED_URL, parse_gamer_power, parse_gamer_power_dlc,
};
pub use games_for_farm::{
    GAMES_FOR_FARM_FEED_URL, parse_games_for_farm, parse_games_for_farm_store,
};
pub use givee_club::{GIVEE_CLUB_FEED_URL, parse_givee_club};
pub(crate) use steam_db::parse_steam_db_offer;
pub use steam_db::{
    STEAM_DB_FEED_URL, STEAM_DB_STORE_REGION_URL, SteamDbCandidate, parse_steam_db_feed,
    parse_steam_db_store_page, parse_steam_db_store_region,
};
pub(crate) use zeros::fetch_zeros;
pub use zeros::{ZEROS_FEED_URL, parse_zeros};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum SourceParseError {
    #[error("{feed}: invalid giveaway data: {message}")]
    InvalidData { feed: &'static str, message: String },
    #[error("{feed}: no recognizable giveaway cards; cannot confirm an empty feed")]
    UnrecognizedFeed { feed: &'static str },
    #[error("{feed}: incomplete giveaway card (missing {field}); page was not processed")]
    IncompleteCard {
        feed: &'static str,
        field: &'static str,
    },
    #[error("{feed}: giveaway link must use HTTP or HTTPS")]
    NonWebItemUrl { feed: &'static str },
    #[error("invalid item URL {href}: {source}")]
    InvalidItemUrl {
        href: String,
        #[source]
        source: url::ParseError,
    },
}

pub(super) fn item_url(
    base_url: &url::Url,
    href: &str,
    feed: &'static str,
) -> Result<url::Url, SourceParseError> {
    let url = base_url
        .join(href)
        .map_err(|source| SourceParseError::InvalidItemUrl {
            href: href.to_owned(),
            source,
        })?;
    if !matches!(url.scheme(), "https" | "http") || url.host_str().is_none() {
        return Err(SourceParseError::NonWebItemUrl { feed });
    }
    Ok(url)
}

pub(super) fn normalize_text<'a>(parts: impl Iterator<Item = &'a str>) -> Option<String> {
    let normalized = parts
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ");
    (!normalized.is_empty()).then_some(normalized)
}
