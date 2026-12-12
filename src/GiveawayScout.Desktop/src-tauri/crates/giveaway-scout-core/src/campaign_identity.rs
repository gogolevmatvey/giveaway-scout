use url::Url;

use crate::GiveawaySource;

pub(crate) const GAMES_FOR_FARM_HOST: &str = "give.gamesforfarm.com";
pub(crate) const LEGACY_GAMES_FOR_FARM_HOST: &str = "freeanywhere.net";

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

pub fn known_destination(value: &str) -> Option<CampaignIdentity> {
    let url = Url::parse(value.trim()).ok()?;
    if !is_web_campaign_address(&url) {
        return None;
    }
    let host = url.host_str()?;
    let host = host.strip_prefix("www.").unwrap_or(host);
    let parts: Vec<_> = url
        .path_segments()?
        .filter(|part| !part.is_empty())
        .collect();
    let (key, origin_source, name) = match host {
        "givee.club" => {
            let event = match parts.as_slice() {
                ["event", id] => *id,
                [language, "event", id]
                    if language.len() == 2
                        && language.bytes().all(|byte| byte.is_ascii_alphabetic()) =>
                {
                    *id
                }
                _ => return None,
            };
            let id = numeric_identifier(event)?;
            (
                format!("givee:event:{id}"),
                Some(GiveawaySource::GiveeClub),
                "Givee Club",
            )
        }
        "gleam.io" => {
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
