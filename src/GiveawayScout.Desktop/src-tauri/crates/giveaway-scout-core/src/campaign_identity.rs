use url::Url;

use crate::GiveawaySource;

pub(crate) const GAMES_FOR_FARM_HOST: &str = "give.gamesforfarm.com";
pub(crate) const LEGACY_GAMES_FOR_FARM_HOST: &str = "freeanywhere.net";
pub(crate) const ALIENWARE_GIVEAWAY_PREFIX: &str = "alienwareArena:giveaway:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CampaignIdentity {
    pub key: String,
    pub url: String,
    pub origin_source: Option<GiveawaySource>,
    pub origin_name: Option<String>,
}

/// Only campaign-specific addresses are evidence of equality. Product pages,
/// names and the shared Zeros homepage deliberately cannot identify a campaign.
pub fn identify_campaign(
    source: GiveawaySource,
    source_id: &str,
    url: &str,
) -> Option<CampaignIdentity> {
    if source == GiveawaySource::Zeros {
        return None;
    }
    known_destination(url).or_else(|| {
        if source != GiveawaySource::GiveeClub {
            return None;
        }
        let path = source_id.trim_matches('/');
        known_destination(&format!("https://givee.club/{path}"))
    })
}

/// The localized catalog and old unprefixed links refer to the same event.
pub(crate) fn givee_event_id(url: &Url) -> Option<u64> {
    if !is_web_campaign_address(url)
        || !matches!(url.host_str(), Some("givee.club" | "www.givee.club"))
    {
        return None;
    }
    let parts: Vec<_> = url
        .path_segments()?
        .filter(|part| !part.is_empty())
        .collect();
    match parts.as_slice() {
        ["event", id] => numeric_identifier(id),
        [language, "event", id]
            if language.len() == 2 && language.bytes().all(|byte| byte.is_ascii_alphabetic()) =>
        {
            numeric_identifier(id)
        }
        _ => None,
    }
}

pub fn known_destination(value: &str) -> Option<CampaignIdentity> {
    let url = Url::parse(value.trim()).ok()?;
    if !is_web_campaign_address(&url) {
        return None;
    }
    let host = url.host_str()?;
    let host = host.strip_prefix("www.").unwrap_or(host);
    let (key, origin_source, name) = match host {
        "givee.club" => {
            let id = givee_event_id(&url)?;
            (
                format!("givee:event:{id}"),
                Some(GiveawaySource::GiveeClub),
                "Givee Club",
            )
        }
        "gleam.io" => {
            let parts: Vec<_> = url
                .path_segments()?
                .filter(|part| !part.is_empty())
                .collect();
            let code = match parts.as_slice() {
                [code] | [code, _] if valid_gleam_code(code) => *code,
                ["rewards" | "competitions", slug] => {
                    let code = slug.split('-').next()?;
                    if !valid_gleam_code(code) {
                        return None;
                    }
                    code
                }
                _ => return None,
            };
            (format!("gleam:{code}"), None, "Gleam")
        }
        _ if matches!(
            url.host_str(),
            Some("www.alienwarearena.com" | "na.alienwarearena.com" | "eu.alienwarearena.com")
        ) =>
        {
            let id = alienware_giveaway_id(&url)?;
            (
                format!("{ALIENWARE_GIVEAWAY_PREFIX}{id}"),
                None,
                "Alienware Arena",
            )
        }
        LEGACY_GAMES_FOR_FARM_HOST | GAMES_FOR_FARM_HOST | "gamesforfarm.com" => {
            let (kind, id) = games_for_farm_campaign(&url)?;
            (
                format!("gamesForFarm:{kind}:{id}"),
                Some(GiveawaySource::GamesForFarm),
                "Games for Farm",
            )
        }
        "gamerpower.com" if url.scheme() == "https" && url.query().is_none() => {
            let slug = gamer_power_giveaway_slug(url.path())?;
            (
                format!("gamerPower:{slug}"),
                Some(GiveawaySource::GamerPower),
                "GamerPower",
            )
        }
        _ => return None,
    };
    let mut destination = canonical_legacy_games_for_farm_url(&url).unwrap_or(url);
    destination.set_fragment(None);
    Some(CampaignIdentity {
        key,
        url: destination.to_string(),
        origin_source,
        origin_name: Some(name.to_owned()),
    })
}

fn is_web_campaign_address(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
}

// Alienware also uses /ucf/show/ for ordinary forum posts. Only the giveaway
// board identifies a distribution, and its numeric ID is shared across regions.
fn alienware_giveaway_id(url: &Url) -> Option<u64> {
    if url.scheme() != "https" || url.query().is_some() {
        return None;
    }
    let (id, rest) = url.path().strip_prefix("/ucf/show/")?.split_once('/')?;
    let slug = rest.strip_prefix("boards/contest-and-giveaways-global/Giveaway/")?;
    let slug = slug.strip_suffix('/').unwrap_or(slug);
    if slug.is_empty()
        || !slug.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        || !slug.bytes().any(|c| c.is_ascii_alphanumeric())
    {
        return None;
    }
    numeric_identifier(id)
}

fn games_for_farm_campaign(url: &Url) -> Option<(&str, u64)> {
    let mut parts = url.path_segments()?.filter(|part| !part.is_empty());
    let kind = parts.next()?;
    if !matches!(kind, "game" | "raffle") || parts.next().is_some() {
        return None;
    }
    let mut ids = url.query_pairs().filter(|(key, _)| key == "n");
    let (_, id) = ids.next()?;
    if ids.next().is_some() {
        return None;
    }
    Some((kind, numeric_identifier(&id)?))
}

/// Rebuild the detail request from the campaign identity. Never send tracking
/// parameters or contact the legacy site, including for old HTTP links.
pub fn games_for_farm_page_url(value: &str) -> Option<String> {
    let url = Url::parse(value.trim()).ok()?;
    if !is_web_campaign_address(&url)
        || !matches!(
            (url.scheme(), url.host_str()?),
            ("https", GAMES_FOR_FARM_HOST) | (_, LEGACY_GAMES_FOR_FARM_HOST)
        )
        || !matches!(url.path(), "/game" | "/raffle" | "/game/" | "/raffle/")
    {
        return None;
    }
    let (kind, id) = games_for_farm_campaign(&url)?;
    Some(format!("https://{GAMES_FOR_FARM_HOST}/{kind}?n={id}"))
}

pub(crate) fn canonical_legacy_games_for_farm_url(url: &Url) -> Option<Url> {
    if url.host_str() != Some(LEGACY_GAMES_FOR_FARM_HOST) || !is_web_campaign_address(url) {
        return None;
    }
    games_for_farm_campaign(url)?;
    let mut destination = url.clone();
    destination.set_scheme("https").ok()?;
    destination.set_host(Some(GAMES_FOR_FARM_HOST)).ok()?;
    Some(destination)
}

pub(crate) fn gamer_power_giveaway_slug(path: &str) -> Option<&str> {
    let slug = if let Some(slug) = path.strip_prefix("/open/") {
        slug
    } else {
        path.strip_prefix('/')
            .filter(|slug| slug.ends_with("-giveaway"))?
    };
    (!slug.is_empty()
        && slug
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')))
    .then_some(slug)
}

fn numeric_identifier(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let id = value.parse().ok()?;
    (id > 0).then_some(id)
}

fn valid_gleam_code(value: &str) -> bool {
    value.len() == 5
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
        && !matches!(
            value.to_ascii_lowercase().as_str(),
            "login" | "about" | "terms" | "admin" | "users" | "sites"
        )
}

pub fn is_free_steam_keys_redirect(value: &str) -> bool {
    Url::parse(value).is_ok_and(|url| {
        url.scheme() == "https"
            && matches!(
                url.host_str(),
                Some("www.freesteamkeys.com" | "freesteamkeys.com")
            )
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
            && url.path().starts_with("/open/")
            && url.path().len() > "/open/".len()
    })
}

pub fn is_gamer_power_redirect(value: &str) -> bool {
    Url::parse(value).is_ok_and(|url| {
        is_web_campaign_address(&url)
            && url.scheme() == "https"
            && matches!(
                url.host_str(),
                Some("www.gamerpower.com" | "gamerpower.com")
            )
            && url.query().is_none()
            && url.path().starts_with("/open/")
            && gamer_power_giveaway_slug(url.path()).is_some()
    })
}

/// A Fanatical game can be given away more than once. Its slug identifies the
/// product page only. The giveaway period must be confirmed independently.
pub fn fanatical_game_slug(value: &str) -> Option<String> {
    let url = Url::parse(value).ok()?;
    if !is_web_campaign_address(&url)
        || url.scheme() != "https"
        || !matches!(url.host_str(), Some("www.fanatical.com" | "fanatical.com"))
    {
        return None;
    }

    let path = url.path().strip_prefix('/')?;
    let path = path.strip_suffix('/').unwrap_or(path);
    let slug = if let Some(slug) = path.strip_prefix("game/") {
        slug
    } else {
        let (locale, slug) = path.split_once("/game/")?;
        let is_language = locale.len() == 2 && locale.bytes().all(|c| c.is_ascii_alphabetic());
        if !is_language && !matches!(locale, "zh-hans" | "zh-hant" | "pt-br") {
            return None;
        }
        slug
    };
    (!slug.is_empty()
        && !slug.starts_with('-')
        && !slug.ends_with('-')
        && slug
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'))
    .then(|| slug.to_owned())
}

/// A product URL can corroborate an active offer, never identify its period.
pub fn steam_store_app_id(value: &str) -> Option<u64> {
    let url = Url::parse(value).ok()?;
    if !is_web_campaign_address(&url)
        || url.scheme() != "https"
        || url.host_str() != Some("store.steampowered.com")
    {
        return None;
    }
    let mut parts = url.path().trim_end_matches('/').split('/');
    if !parts.next()?.is_empty() || parts.next()? != "app" {
        return None;
    }
    let id = numeric_identifier(parts.next()?)?;
    if parts.next().is_some_and(str::is_empty) || parts.next().is_some() {
        return None;
    }
    Some(id)
}

fn valid_store_slug(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(crate) fn epic_store_product_slug(value: &str) -> Option<String> {
    let url = Url::parse(value.trim()).ok()?;
    if !is_web_campaign_address(&url)
        || url.scheme() != "https"
        || url.host_str() != Some("store.epicgames.com")
    {
        return None;
    }
    let mut parts = url.path_segments()?.collect::<Vec<_>>();
    if parts.last() == Some(&"") {
        parts.pop();
    }
    let slug = match parts.as_slice() {
        ["p", slug] => *slug,
        [locale, "p", slug]
            if locale.split_once('-').is_some_and(|(language, country)| {
                language.len() == 2
                    && country.len() == 2
                    && locale
                        .bytes()
                        .all(|byte| byte.is_ascii_alphabetic() || byte == b'-')
            }) =>
        {
            *slug
        }
        _ => return None,
    };
    valid_store_slug(slug).then(|| slug.to_ascii_lowercase())
}

/// A GOG product page identifies the game but not which promotion offered it.
pub fn gog_store_product_slug(value: &str) -> Option<String> {
    let url = Url::parse(value.trim()).ok()?;
    if !is_web_campaign_address(&url)
        || url.scheme() != "https"
        || !matches!(url.host_str(), Some("www.gog.com" | "gog.com"))
    {
        return None;
    }
    let mut parts = url.path_segments()?.collect::<Vec<_>>();
    if parts.last() == Some(&"") {
        parts.pop();
    }
    let slug = match parts.as_slice() {
        ["game", slug] => *slug,
        [locale, "game", slug]
            if locale.len() == 2 && locale.bytes().all(|byte| byte.is_ascii_alphabetic()) =>
        {
            *slug
        }
        _ => return None,
    };
    valid_store_slug(slug).then(|| slug.to_ascii_lowercase())
}
