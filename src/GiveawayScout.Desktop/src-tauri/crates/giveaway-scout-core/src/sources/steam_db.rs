use std::{collections::HashSet, sync::LazyLock};

use scraper::{Html, Selector};
use serde::Deserialize;
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

use crate::{
    GameStore, GiveawayItem, GiveawayKind, GiveawaySource,
    steam_offers::{catalog_url, single_app},
    steam_store_app_id,
};

use super::SourceParseError;

pub const STEAM_DB_FEED_URL: &str = "https://public.api.bsky.app/xrpc/app.bsky.feed.getAuthorFeed?actor=did%3Aplc%3A5rpt2nfpjlfmrncbbrgoucm5&filter=posts_no_replies&limit=60";
pub const STEAM_DB_STORE_REGION_URL: &str = "https://store.steampowered.com/?l=english";

const FEED: &str = "SteamDB";
const AUTHOR: &str = "did:plc:5rpt2nfpjlfmrncbbrgoucm5";
const STORE_HOST: &str = "store.steampowered.com";
const MAX_ANNOUNCEMENT_AGE: Duration = Duration::days(30);
static STORE_CONFIG: LazyLock<Selector> = LazyLock::new(|| {
    Selector::parse("#application_config[data-config]").expect("valid storefront config selector")
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamDbCandidate {
    pub app_id: u64,
    pub announced_at: OffsetDateTime,
}

impl SteamDbCandidate {
    pub fn store_url(&self) -> String {
        format!("https://{STORE_HOST}/app/{}/", self.app_id)
    }

    pub fn verification_url(&self, country: &str) -> String {
        catalog_url(&[self.app_id], country)
    }
}

#[derive(Deserialize)]
struct AuthorFeed {
    feed: Vec<FeedEntry>,
}

#[derive(Deserialize)]
struct FeedEntry {
    reason: Option<serde_json::Value>,
    post: Post,
}

#[derive(Deserialize)]
struct Post {
    author: Author,
    record: PostRecord,
}

#[derive(Deserialize)]
struct Author {
    did: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PostRecord {
    text: String,
    created_at: String,
    #[serde(default)]
    facets: Vec<Facet>,
    embed: Option<Embed>,
}

#[derive(Deserialize)]
struct Facet {
    features: Vec<FacetFeature>,
}

#[derive(Deserialize)]
struct FacetFeature {
    #[serde(rename = "$type")]
    feature_type: String,
    uri: Option<String>,
}

#[derive(Deserialize)]
struct Embed {
    external: Option<ExternalLink>,
}

#[derive(Deserialize)]
struct ExternalLink {
    uri: String,
}

#[derive(Deserialize)]
struct StoreConfig {
    #[serde(rename = "COUNTRY")]
    country: String,
}

pub fn parse_steam_db_feed(
    page: &str,
    now: OffsetDateTime,
) -> Result<Vec<SteamDbCandidate>, SourceParseError> {
    let feed: AuthorFeed = serde_json::from_str(page)
        .map_err(|error| invalid(format!("unexpected Bluesky author feed: {error}")))?;
    let mut candidates = Vec::new();
    for entry in feed.feed {
        let post = entry.post.record;
        if entry.reason.is_some() || entry.post.author.did != AUTHOR || !is_announcement(&post.text)
        {
            continue;
        }
        let announced_at = OffsetDateTime::parse(&post.created_at, &Rfc3339)
            .map_err(|error| invalid(format!("invalid announcement time: {error}")))?;
        if announced_at > now || now - announced_at > MAX_ANNOUNCEMENT_AGE {
            continue;
        }

        let links = post
            .facets
            .iter()
            .flat_map(|facet| &facet.features)
            .filter(|feature| feature.feature_type == "app.bsky.richtext.facet#link")
            .filter_map(|feature| feature.uri.as_deref());
        let embedded_link = post
            .embed
            .as_ref()
            .and_then(|embed| embed.external.as_ref())
            .map(|link| link.uri.as_str());
        candidates.extend(
            links
                .chain(embedded_link)
                .filter_map(steam_store_app_id)
                .filter(|&id| u32::try_from(id).is_ok())
                .map(|app_id| SteamDbCandidate {
                    app_id,
                    announced_at,
                }),
        );
    }

    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.announced_at));
    let mut seen = HashSet::new();
    candidates.retain(|candidate| seen.insert(candidate.app_id));
    Ok(candidates)
}

pub fn parse_steam_db_store_region(page: &str) -> Result<String, SourceParseError> {
    let document = Html::parse_document(page);
    let config = document
        .select(&STORE_CONFIG)
        .next()
        .and_then(|element| element.attr("data-config"))
        .ok_or(SourceParseError::UnrecognizedFeed { feed: FEED })?;
    let config = serde_json::from_str::<StoreConfig>(config)
        .map_err(|error| invalid(format!("invalid Steam storefront configuration: {error}")))?;
    if config.country.len() != 2 || !config.country.bytes().all(|byte| byte.is_ascii_uppercase()) {
        return Err(invalid("invalid Steam storefront country"));
    }
    Ok(config.country)
}

pub fn parse_steam_db_store_page(
    candidate: &SteamDbCandidate,
    page: &str,
    now: OffsetDateTime,
) -> Result<Option<GiveawayItem>, SourceParseError> {
    parse_steam_db_offer(candidate, page, now, false)
}

pub(crate) fn parse_steam_db_offer(
    candidate: &SteamDbCandidate,
    page: &str,
    now: OffsetDateTime,
    include_dlc: bool,
) -> Result<Option<GiveawayItem>, SourceParseError> {
    let app = single_app(page)?;
    let is_dlc = match app.available_type(candidate.app_id)? {
        Some(0) => false,
        Some(4) if include_dlc => true,
        _ => return Ok(None),
    };
    let Some((package_id, deadline)) = app.free_to_keep(now)? else {
        return Ok(None);
    };
    let title = app.title()?;
    Ok(Some(GiveawayItem {
        source: GiveawaySource::SteamDb,
        mobile_platforms: Default::default(),
        is_dlc,
        source_id: format!("{}:{package_id}", candidate.app_id),
        title,
        url: candidate.store_url(),
        kind: GiveawayKind::Giveaway,
        store: GameStore::Steam,
        details: Some(
            deadline
                .format(&Rfc3339)
                .map_err(|error| invalid(format!("invalid UTC deadline: {error}")))?,
        ),
    }))
}

fn is_announcement(text: &str) -> bool {
    let text = text
        .trim()
        .trim_start_matches('🆓')
        .trim()
        .to_ascii_lowercase();
    text.starts_with("new free to keep game giveaway on steam:")
        || text.starts_with("new free to keep dlc giveaway on steam:")
        || text.contains(" is free to keep on steam")
}

fn invalid(message: impl Into<String>) -> SourceParseError {
    SourceParseError::InvalidData {
        feed: FEED,
        message: message.into(),
    }
}
