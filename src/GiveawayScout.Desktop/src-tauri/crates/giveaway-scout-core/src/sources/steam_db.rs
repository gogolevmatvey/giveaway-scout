use std::{collections::HashSet, sync::LazyLock};

use scraper::{Html, Selector};
use serde::Deserialize;
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};
use url::Url;

use crate::{GameStore, GiveawayItem, GiveawayKind, GiveawaySource};

use super::{SourceParseError, normalize_text};

pub const STEAM_DB_FEED_URL: &str = "https://public.api.bsky.app/xrpc/app.bsky.feed.getAuthorFeed?actor=did%3Aplc%3A5rpt2nfpjlfmrncbbrgoucm5&filter=posts_no_replies&limit=60";
pub const STEAM_DB_STORE_REGION_URL: &str = "https://store.steampowered.com/?l=english";

const FEED: &str = "SteamDB";
const AUTHOR: &str = "did:plc:5rpt2nfpjlfmrncbbrgoucm5";
const STORE_HOST: &str = "store.steampowered.com";
const STORE_ITEMS_URL: &str = "https://api.steampowered.com/IStoreBrowseService/GetItems/v1/";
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
        let query = serde_json::json!({
            "ids": [{ "appid": self.app_id }],
            "context": { "language": "english", "country_code": country },
            "data_request": { "include_all_purchase_options": true },
        });
        let mut url = Url::parse(STORE_ITEMS_URL).expect("valid Steam catalog endpoint");
        url.query_pairs_mut()
            .append_pair("input_json", &query.to_string());
        url.into()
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

#[derive(Deserialize)]
struct StoreResponse {
    response: StoreItems,
}

#[derive(Deserialize)]
struct StoreItems {
    store_items: Vec<StoreItem>,
}

#[derive(Deserialize)]
struct StoreItem {
    id: u64,
    item_type: u32,
    appid: Option<u64>,
    success: u32,
    visible: bool,
    #[serde(rename = "type")]
    app_type: Option<u32>,
    name: Option<String>,
    #[serde(
        default,
        rename = "unvailable_for_country_restriction",
        alias = "unavailable_for_country_restriction"
    )]
    unavailable_for_country_restriction: bool,
    #[serde(default)]
    is_coming_soon: bool,
    best_purchase_option: Option<PurchaseOption>,
    #[serde(default)]
    purchase_options: Vec<PurchaseOption>,
}

#[derive(Deserialize)]
struct PurchaseOption {
    packageid: Option<u64>,
    #[serde(default)]
    is_free_to_keep: bool,
    free_to_keep_ends: Option<i64>,
    final_price_in_cents: Option<StorePrice>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StorePrice {
    Integer(i64),
    Text(String),
}

impl StorePrice {
    fn is_zero(&self) -> bool {
        match self {
            Self::Integer(price) => *price == 0,
            Self::Text(price) => price == "0",
        }
    }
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
                .filter_map(steam_app_id)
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
    let reply: StoreResponse = serde_json::from_str(page)
        .map_err(|error| invalid(format!("unexpected Steam catalog response: {error}")))?;
    let [app] = reply.response.store_items.as_slice() else {
        return Err(invalid("expected one Steam catalog item"));
    };
    if app.item_type != 0 || app.id != candidate.app_id {
        return Err(invalid("Steam catalog item did not match the announcement"));
    }
    if app.unavailable_for_country_restriction || (!app.visible && app.success == 15) {
        return Ok(None);
    }
    if app.success != 1 || app.appid != Some(candidate.app_id) {
        return Err(invalid("Steam did not return the announced application"));
    }
    if !app.visible || app.is_coming_soon {
        return Ok(None);
    }
    let app_type = app
        .app_type
        .ok_or_else(|| invalid("Steam did not report an application type"))?;
    if app_type != 0 {
        return Ok(None);
    }

    let mut active = None;
    for option in app
        .purchase_options
        .iter()
        .chain(app.best_purchase_option.iter())
    {
        if !option.is_free_to_keep {
            continue;
        }
        let deadline = option
            .free_to_keep_ends
            .and_then(|epoch| OffsetDateTime::from_unix_timestamp(epoch).ok())
            .ok_or_else(|| invalid("Steam did not report a valid Free to Keep deadline"))?;
        if deadline <= now {
            continue;
        }
        if !option
            .final_price_in_cents
            .as_ref()
            .is_some_and(StorePrice::is_zero)
        {
            return Err(invalid(
                "Steam Free to Keep package does not have a zero price",
            ));
        }
        let package_id = option
            .packageid
            .filter(|&id| id > 0)
            .ok_or_else(|| invalid("Steam did not identify the Free to Keep package"))?;
        let offer = (package_id, deadline);
        if active.is_some_and(|previous| previous != offer) {
            return Err(invalid("conflicting active Steam Free to Keep packages"));
        }
        active = Some(offer);
    }

    let Some((package_id, deadline)) = active else {
        return Ok(None);
    };
    let title = app
        .name
        .as_deref()
        .and_then(|name| normalize_text(std::iter::once(name)))
        .ok_or_else(|| invalid("Steam did not report a game title"))?;
    Ok(Some(GiveawayItem {
        source: GiveawaySource::SteamDb,
        mobile_platforms: Default::default(),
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
        || text.contains(" is free to keep on steam")
}

fn steam_app_id(link: &str) -> Option<u64> {
    let url = Url::parse(link).ok()?;
    if url.scheme() != "https"
        || url.host_str() != Some(STORE_HOST)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let mut path = url.path_segments()?;
    if path.next()? != "app" {
        return None;
    }
    positive_id(path.next()?)
}

fn positive_id(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value
        .parse::<u32>()
        .ok()
        .filter(|&id| id > 0)
        .map(u64::from)
}

fn invalid(message: impl Into<String>) -> SourceParseError {
    SourceParseError::InvalidData {
        feed: FEED,
        message: message.into(),
    }
}
