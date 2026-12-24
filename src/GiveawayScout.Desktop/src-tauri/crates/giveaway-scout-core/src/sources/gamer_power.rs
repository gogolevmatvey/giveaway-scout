use std::collections::HashMap;

use serde::Deserialize;
use url::Url;

use crate::campaign_identity::gamer_power_giveaway_slug;
use crate::{GameStore, GiveawayItem, GiveawayKind, GiveawaySource, MobilePlatforms};

use super::{SourceParseError, dlc::library_dlc, normalize_text};

pub const GAMER_POWER_FEED_URL: &str = "https://www.gamerpower.com/api/giveaways?type=game";
pub const GAMER_POWER_DLC_FEED_URL: &str = "https://www.gamerpower.com/api/giveaways?type=loot";

const FEED: &str = "GamerPower";
const NO_ACTIVE_MESSAGE: &str =
    "No active giveaways available at the moment, please try again later.";

#[derive(Deserialize)]
#[serde(untagged)]
enum FeedResponse {
    Giveaways(Vec<FeedItem>),
    Empty(EmptyFeed),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyFeed {
    status: u32,
    status_message: String,
}

#[derive(Deserialize, PartialEq, Eq)]
struct FeedItem {
    id: u64,
    #[serde(rename = "type")]
    giveaway_type: String,
    status: String,
    platforms: Option<String>,
    title: Option<String>,
    description: Option<String>,
    instructions: Option<String>,
    open_giveaway_url: Option<String>,
    open_giveaway: Option<String>,
    gamerpower_url: Option<String>,
}

pub fn parse_gamer_power(page: &str) -> Result<Vec<GiveawayItem>, SourceParseError> {
    parse_feed(page, false)
}

pub fn parse_gamer_power_dlc(page: &str) -> Result<Vec<GiveawayItem>, SourceParseError> {
    parse_feed(page, true)
}

fn parse_feed(page: &str, is_dlc: bool) -> Result<Vec<GiveawayItem>, SourceParseError> {
    let response = serde_json::from_str(page)
        .map_err(|error| invalid(format!("unexpected JSON giveaway response: {error}")))?;
    let rows = match response {
        FeedResponse::Giveaways(rows) => rows,
        FeedResponse::Empty(empty)
            if empty.status == 0 && empty.status_message == NO_ACTIVE_MESSAGE =>
        {
            return Ok(Vec::new());
        }
        FeedResponse::Empty(_) => return Err(invalid("unexpected empty-feed response")),
    };

    let mut seen = HashMap::new();
    let mut items = Vec::new();
    for row in &rows {
        if row.id == 0 {
            return Err(invalid("giveaway ID must be a positive integer"));
        }
        if let Some(previous) = seen.insert(row.id, row) {
            if previous != row {
                return Err(invalid(format!("conflicting giveaway ID: {}", row.id)));
            }
            continue;
        }
        if let Some(item) = parse_item(row, is_dlc)? {
            items.push(item);
        }
    }
    Ok(items)
}

fn parse_item(row: &FeedItem, is_dlc: bool) -> Result<Option<GiveawayItem>, SourceParseError> {
    let expected_type = if is_dlc { "dlc" } else { "game" };
    if !row.giveaway_type.trim().eq_ignore_ascii_case(expected_type) {
        return Ok(None);
    }
    // The API marks active offers explicitly. Its date fields have no documented timezone.
    match row.status.trim().to_ascii_lowercase().as_str() {
        "active" => {}
        "expired" | "ended" | "inactive" | "closed" => return Ok(None),
        _ => return Err(invalid(format!("unknown giveaway status: {}", row.status))),
    }

    let platforms = text(row.platforms.as_deref()).ok_or_else(|| incomplete("platforms"))?;
    let Some((store, mut mobile_platforms)) = supported_platforms(&platforms) else {
        return Ok(None);
    };
    let title = text(row.title.as_deref()).ok_or_else(|| incomplete("title"))?;
    // Some Epic listings only name the store. Never let a label override
    // an explicit PC edition or a contradictory list of devices.
    if platforms.eq_ignore_ascii_case("Epic Games Store") && mobile_title(&title).is_some() {
        mobile_platforms = MobilePlatforms::Mobile;
    }
    let description = text(row.description.as_deref());
    if excluded_offer(&title, description.as_deref().unwrap_or_default(), is_dlc) {
        return Ok(None);
    }
    if is_dlc
        && !library_dlc(
            store,
            &title,
            description.as_deref(),
            row.instructions.as_deref(),
            false,
        )
    {
        return Ok(None);
    }

    let primary = row
        .open_giveaway_url
        .as_deref()
        .filter(|url| !url.trim().is_empty());
    let legacy = row
        .open_giveaway
        .as_deref()
        .filter(|url| !url.trim().is_empty());
    let url = match primary.or(legacy) {
        Some(href) => claim_url(href)?,
        None => {
            let href = row
                .gamerpower_url
                .as_deref()
                .filter(|url| !url.trim().is_empty())
                .ok_or_else(|| incomplete("open giveaway URL"))?;
            article_url(href)?
        }
    };
    if let Some(legacy) = legacy
        && primary.is_some()
        && claim_url(legacy)?.path() != url.path()
    {
        return Err(invalid(format!(
            "conflicting claim URLs for giveaway {}",
            row.id
        )));
    }

    Ok(Some(GiveawayItem {
        source: GiveawaySource::GamerPower,
        source_id: row.id.to_string(),
        title,
        url: url.into(),
        kind: GiveawayKind::Giveaway,
        store,
        mobile_platforms,
        is_dlc,
        details: description,
    }))
}

fn text(value: Option<&str>) -> Option<String> {
    value.and_then(|value| normalize_text(std::iter::once(value)))
}

pub(crate) fn mobile_title(title: &str) -> Option<&str> {
    const SUFFIX: &str = " (Mobile) Giveaway";
    let trimmed = title.trim_end();
    let split = trimmed.len().checked_sub(SUFFIX.len())?;
    let name = trimmed.get(..split)?.trim_end();
    (!name.is_empty() && trimmed[split..].eq_ignore_ascii_case(SUFFIX)).then_some(name)
}

// A storefront is not a device. In particular Epic Games Store publishes
// phone-only offers and offers that include both PC and phone editions.
fn supported_platforms(platforms: &str) -> Option<(GameStore, MobilePlatforms)> {
    let mut store = None;
    let (mut pc, mut android, mut ios) = (false, false, false);
    for platform in platforms.split(',').map(str::trim) {
        let recognized = match platform.to_ascii_lowercase().as_str() {
            "pc" => {
                pc = true;
                continue;
            }
            "android" => {
                android = true;
                continue;
            }
            "ios" => {
                ios = true;
                continue;
            }
            "steam" => GameStore::Steam,
            "epic games store" => GameStore::EpicGames,
            "gog" | "gog.com" => GameStore::Gog,
            _ => continue,
        };
        if store.is_some_and(|current| current != recognized) {
            return None;
        }
        store = Some(recognized);
    }
    let mobile = match (pc, android, ios) {
        (false, true, true) => MobilePlatforms::Both,
        (false, true, false) => MobilePlatforms::Android,
        (false, false, true) => MobilePlatforms::Ios,
        (false, false, false) if !platforms.contains(',') => {
            return store.map(|store| (store, MobilePlatforms::StoreOnly));
        }
        _ => return store.map(|store| (store, MobilePlatforms::None)),
    };
    Some((store.unwrap_or(GameStore::Unknown), mobile))
}

fn excluded_offer(title: &str, description: &str, is_dlc: bool) -> bool {
    let title = title.to_ascii_lowercase();
    let description = description.to_ascii_lowercase();
    let adult = [
        "18+",
        "18 plus",
        "nsfw",
        "adult only",
        "adult-only",
        "adult content",
    ];
    adult
        .iter()
        .any(|marker| title.contains(marker) || description.contains(marker))
        || title
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| {
                matches!(
                    word,
                    "playtest" | "beta" | "demo" | "trial" | "f2p" | "raffle"
                ) || (!is_dlc && word == "dlc")
            })
        || [
            "play test",
            "play-test",
            "free to play",
            "free-to-play",
            "free weekend",
            "play for free",
            "enter to win",
        ]
        .iter()
        .any(|marker| title.contains(marker))
}

fn claim_url(href: &str) -> Result<Url, SourceParseError> {
    let url = gamer_power_url(href)?;
    let valid_path =
        url.path().starts_with("/open/") && gamer_power_giveaway_slug(url.path()).is_some();
    if !valid_path {
        return Err(invalid("expected a GamerPower /open/ giveaway URL"));
    }
    Ok(url)
}

fn article_url(href: &str) -> Result<Url, SourceParseError> {
    let url = gamer_power_url(href)?;
    let valid_path =
        !url.path().starts_with("/open/") && gamer_power_giveaway_slug(url.path()).is_some();
    if !valid_path {
        return Err(invalid("expected a GamerPower giveaway article URL"));
    }
    Ok(url)
}

fn gamer_power_url(href: &str) -> Result<Url, SourceParseError> {
    let mut url = Url::parse(href.trim()).map_err(|source| SourceParseError::InvalidItemUrl {
        href: href.to_owned(),
        source,
    })?;
    if url.scheme() != "https"
        || !matches!(
            url.host_str(),
            Some("www.gamerpower.com" | "gamerpower.com")
        )
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || url.query().is_some()
    {
        return Err(invalid("expected an HTTPS GamerPower giveaway URL"));
    }
    url.set_fragment(None);
    Ok(url)
}

fn invalid(message: impl Into<String>) -> SourceParseError {
    SourceParseError::InvalidData {
        feed: FEED,
        message: message.into(),
    }
}

fn incomplete(field: &'static str) -> SourceParseError {
    SourceParseError::IncompleteCard { feed: FEED, field }
}
