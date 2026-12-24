use std::collections::{HashMap, hash_map::Entry};

use serde::Deserialize;
use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};
use url::Url;

use crate::{GameStore, GiveawayItem, GiveawayKind, GiveawaySource};

use super::{SourceParseError, normalize_text};

pub const EPIC_GAMES_STORE_FEED_ENDPOINT: &str =
    "https://store-site-backend-static.ak.epicgames.com/freeGamesPromotions";

const FEED: &str = "Epic Games Store";

#[derive(Deserialize)]
struct FeedResponse {
    data: FeedData,
    #[serde(default)]
    errors: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct FeedData {
    #[serde(rename = "Catalog")]
    catalog: Catalog,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    search_store: Store,
}

#[derive(Deserialize)]
struct Store {
    elements: Vec<Offer>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Offer {
    id: Option<String>,
    namespace: Option<String>,
    title: Option<String>,
    offer_type: String,
    categories: Option<Vec<OfferCategory>>,
    promotions: Option<Promotions>,
    price: Option<Price>,
    catalog_ns: Option<CatalogNamespace>,
    product_slug: Option<String>,
    #[serde(default)]
    offer_mappings: Vec<PageMapping>,
}

#[derive(Deserialize)]
struct OfferCategory {
    path: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Promotions {
    promotional_offers: Vec<PromotionGroup>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromotionGroup {
    promotional_offers: Vec<Promotion>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Promotion {
    start_date: String,
    end_date: String,
    discount_setting: Discount,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Discount {
    discount_type: String,
    discount_percentage: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Price {
    total_price: TotalPrice,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TotalPrice {
    original_price: u64,
    discount_price: u64,
}

#[derive(Deserialize)]
struct CatalogNamespace {
    #[serde(default)]
    mappings: Vec<PageMapping>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageMapping {
    page_slug: String,
    page_type: String,
}

pub fn epic_games_store_feed_url(country: &str) -> String {
    let mut url =
        Url::parse(EPIC_GAMES_STORE_FEED_ENDPOINT).expect("valid Epic Games Store endpoint");
    url.query_pairs_mut()
        .append_pair("locale", "en-US")
        .append_pair("country", country)
        .append_pair("allowCountries", country);
    url.into()
}

pub fn parse_epic_games_store(
    page: &str,
    now: OffsetDateTime,
) -> Result<Vec<GiveawayItem>, SourceParseError> {
    let response: FeedResponse = serde_json::from_str(page)
        .map_err(|error| invalid(format!("unexpected JSON offer response: {error}")))?;
    if !response.errors.is_empty() {
        return Err(invalid("the store reported catalog errors"));
    }

    let mut seen = HashMap::new();
    let mut items = Vec::<GiveawayItem>::new();
    for offer in &response.data.catalog.search_store.elements {
        for item in parse_offer(offer, now)? {
            match seen.entry(item.source_id.clone()) {
                Entry::Vacant(entry) => {
                    entry.insert(items.len());
                    items.push(item);
                }
                Entry::Occupied(entry) => {
                    let previous = &items[*entry.get()];
                    if previous.title != item.title
                        || previous.url != item.url
                        || previous.details != item.details
                    {
                        return Err(invalid(format!("conflicting offer {}", item.source_id)));
                    }
                }
            }
        }
    }
    Ok(items)
}

fn parse_offer(offer: &Offer, now: OffsetDateTime) -> Result<Vec<GiveawayItem>, SourceParseError> {
    let Some(promotions) = &offer.promotions else {
        return Ok(Vec::new());
    };
    let vaulted_slug = match offer.offer_type.as_str() {
        "BASE_GAME" => None,
        "OTHERS"
            if offer.categories.as_deref().is_some_and(|categories| {
                categories
                    .iter()
                    .any(|category| category.path.as_deref() == Some("freegames/vaulted"))
            }) =>
        {
            // Unrevealed cards have no usable product slug. Their campaign slug
            // leads to the holiday placeholder instead of the game or edition.
            let Some(slug) = product_slug(offer) else {
                return Ok(Vec::new());
            };
            Some(slug)
        }
        _ => return Ok(Vec::new()),
    };

    let mut items = Vec::new();
    for promotion in promotions
        .promotional_offers
        .iter()
        .flat_map(|group| &group.promotional_offers)
    {
        // The field describes the remaining price percentage in this feed.
        if promotion.discount_setting.discount_type != "PERCENTAGE"
            || promotion.discount_setting.discount_percentage != 0
        {
            continue;
        }
        let start = parse_date(&promotion.start_date)?;
        let end = parse_date(&promotion.end_date)?;
        if end <= start {
            return Err(invalid("offer end must follow its start"));
        }
        if now < start || now >= end {
            continue;
        }
        let price = &offer
            .price
            .as_ref()
            .ok_or_else(|| incomplete("price"))?
            .total_price;
        if price.discount_price != 0 || (price.original_price == 0 && vaulted_slug.is_none()) {
            continue;
        }
        let namespace = identifier(offer.namespace.as_deref(), "namespace")?;
        let offer_id = identifier(offer.id.as_deref(), "id")?;
        let title = offer
            .title
            .as_deref()
            .and_then(|title| normalize_text(std::iter::once(title)))
            .ok_or_else(|| incomplete("title"))?;
        let slug = vaulted_slug
            .or_else(|| {
                offer
                    .catalog_ns
                    .iter()
                    .flat_map(|catalog| &catalog.mappings)
                    .chain(&offer.offer_mappings)
                    .find_map(|entry| {
                        (entry.page_type == "productHome" && valid_slug(&entry.page_slug))
                            .then_some(entry.page_slug.as_str())
                    })
            })
            .or_else(|| product_slug(offer))
            .ok_or_else(|| incomplete("product link"))?;

        items.push(GiveawayItem {
            source: GiveawaySource::EpicGamesStore,
            mobile_platforms: Default::default(),
            is_dlc: false,
            source_id: format!("{namespace}:{offer_id}:{}", start.unix_timestamp()),
            title,
            url: format!("https://store.epicgames.com/p/{slug}"),
            kind: GiveawayKind::Giveaway,
            store: GameStore::EpicGames,
            details: Some(
                end.to_offset(UtcOffset::UTC)
                    .format(&Rfc3339)
                    .map_err(|error| invalid(format!("invalid UTC deadline: {error}")))?,
            ),
        });
    }
    Ok(items)
}

fn parse_date(date: &str) -> Result<OffsetDateTime, SourceParseError> {
    OffsetDateTime::parse(date, &Rfc3339)
        .map_err(|error| invalid(format!("invalid promotion time: {error}")))
}

fn identifier<'a>(
    value: Option<&'a str>,
    field: &'static str,
) -> Result<&'a str, SourceParseError> {
    value
        .filter(|value| valid_slug(value))
        .ok_or_else(|| incomplete(field))
}

fn product_slug(offer: &Offer) -> Option<&str> {
    let slug = offer.product_slug.as_deref()?;
    let slug = slug.strip_suffix("/home").unwrap_or(slug);
    valid_slug(slug).then_some(slug)
}

fn valid_slug(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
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
