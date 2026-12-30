//! Read Epic's public store in an empty, short-lived browser profile.
//! The storefront can show prices for a VPN exit. Ask for the selected country
//! explicitly, and also enforce the offer's own distribution restrictions.
use std::collections::HashMap;

use giveaway_scout_core::{
    GiveawayItem, GiveawaySource, SourceFailure, SourceFailureReason,
    models::valid_epic_games_country, sources::parse_epic_games_store,
};
use reqwest::Url;
use serde::Deserialize;
use serde_json::{Value, json};
use time::OffsetDateTime;

use crate::epic_regions::{
    ProductCheck, Restrictions, canonical_epic_product_url, mapped_restrictions, product_slug,
};

pub(super) const HOME: &str = "https://store.epicgames.com/en-US/";
const SCRIPT: &str = include_str!("epic_catalog/reader.js");
const PRODUCTS: &str = include_str!("epic_catalog/products.graphql");
const MAX_PRODUCTS: usize = 64;
const REGIONS: &str = include_str!("epic_catalog/region-fields.graphql");

#[cfg(any(windows, test))]
mod diagnostics;
#[cfg(any(windows, test))]
pub(super) use diagnostics::{GraphqlDiagnostic, graphql_diagnostic};

fn secure_url(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    (url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none())
    .then_some(url)
}

pub(super) fn is_store_page(current: &str, expected: &str) -> bool {
    let Some(url) = secure_url(current) else {
        return false;
    };
    if url.host_str() != Some("store.epicgames.com") {
        return false;
    }
    expected == HOME && matches!(url.path().trim_end_matches('/'), "" | "/en-US")
}

#[cfg(any(windows, test))]
pub(super) fn is_session_redirect(value: &str) -> bool {
    secure_url(value).is_some_and(|url| {
        matches!(
            (url.host_str(), url.path()),
            (
                Some("store.epicgames.com"),
                "/auth/login" | "/auth/callback"
            ) | (Some("www.epicgames.com"), "/id/api/login")
        )
    })
}

fn script(query: &str, input: Value) -> String {
    SCRIPT
        .replace("__QUERY__", &Value::from(query).to_string())
        .replace("__INPUT__", &input.to_string())
}

#[cfg(any(windows, target_os = "linux"))]
async fn read(query: &str, input: Value) -> Result<String, SourceFailure> {
    // Eight sequential requests can take up to 56 seconds in addition to
    // browser startup. Both platforms share one deadline for all batches.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(90);
    #[cfg(windows)]
    let input = {
        let mut input = input;
        input["diagnostics"] = json!(true);
        input
    };
    crate::isolated_webview::read(HOME.to_owned(), script(query, input), deadline)
        .await
        .map_err(page_failure)
}

#[cfg(any(windows, target_os = "linux"))]
fn page_failure(error: crate::isolated_webview::ReadError) -> SourceFailure {
    let reason = error.reason();
    // The browser supplies the document status directly. Keep the stricter
    // checks on status codes reported by the GraphQL script.
    if let SourceFailureReason::Http {
        status: status @ 400..=599,
    } = reason
    {
        return SourceFailure {
            source: GiveawaySource::EpicGamesStore,
            reason,
            message: format!("Epic product check page returned HTTP {status}"),
        };
    }
    read_failure("page", reason)
}

#[cfg(any(windows, target_os = "linux"))]
pub(super) async fn check(
    products: &[String],
    country: &str,
) -> Result<ProductCheck, SourceFailure> {
    if !valid_epic_games_country(country) {
        return Err(unverified());
    }
    lookup(products, Some(country)).await
}

// Region-only checks never request prices or produce notifications.
#[cfg(any(windows, target_os = "linux"))]
pub(super) async fn product_regions(products: &[String]) -> HashMap<String, Restrictions> {
    lookup(products, None)
        .await
        .map(|result| result.restrictions)
        .unwrap_or_default()
}

#[cfg(any(windows, target_os = "linux"))]
async fn lookup(products: &[String], country: Option<&str>) -> Result<ProductCheck, SourceFailure> {
    if products.is_empty() {
        return Ok(ProductCheck::default());
    }
    let slugs = requested_slugs(products)?;
    if !crate::browser_available() {
        return Err(unavailable());
    }
    let (query, input) = match country {
        Some(country) => (PRODUCTS, json!({"country":country, "slugs":slugs})),
        None => (REGIONS, json!({"slugs":slugs})),
    };
    let raw = read(query, input).await?;
    parse_products(&raw, products, country, OffsetDateTime::now_utc())
}

fn requested_slugs(products: &[String]) -> Result<Vec<String>, SourceFailure> {
    if products.len() > MAX_PRODUCTS {
        return Err(unavailable());
    }
    let mut slugs = Vec::new();
    for slug in products.iter().filter_map(|url| product_slug(url)) {
        if !slugs.contains(&slug) {
            slugs.push(slug);
        }
    }
    if slugs.is_empty() {
        return Err(unverified());
    }
    Ok(slugs)
}

fn unavailable() -> SourceFailure {
    SourceFailure {
        source: GiveawaySource::EpicGamesStore,
        reason: SourceFailureReason::EpicCatalogUnavailable,
        message: "Epic product check unavailable or incomplete".into(),
    }
}

fn read_failure(stage: &'static str, reason: SourceFailureReason) -> SourceFailure {
    let detail = match reason {
        SourceFailureReason::Http {
            status: status @ (403 | 429),
        } => format!("returned HTTP {status}"),
        SourceFailureReason::CloudflareChallenge {
            status: status @ (403 | 429),
        } => {
            format!("returned a Cloudflare challenge (HTTP {status})")
        }
        SourceFailureReason::Timeout => "timed out".into(),
        SourceFailureReason::Connection => "connection failed".into(),
        SourceFailureReason::InvalidFeed => "returned invalid data".into(),
        _ => return unavailable(),
    };
    SourceFailure {
        source: GiveawaySource::EpicGamesStore,
        reason,
        message: format!("Epic product check {stage} {detail}"),
    }
}

fn unverified() -> SourceFailure {
    SourceFailure {
        source: GiveawaySource::EpicGamesStore,
        reason: SourceFailureReason::EpicCatalogRegionUnverified,
        message: "Epic product or country could not be verified".into(),
    }
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "lowercase", deny_unknown_fields)]
enum Snapshot {
    Loaded(ProductMappings),
    Failed(Refusal),
    Challenge(Refusal),
    Timeout(Transport),
    Connection(Transport),
    Invalid(Transport),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProductMappings {
    country: Option<String>,
    mappings: Vec<Value>,
}

// Diagnostic metadata is never used to classify a result or accept offers.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Refusal {
    #[serde(rename = "httpStatus")]
    status: Option<u16>,
    previous: Option<ProductMappings>,
    #[serde(rename = "graphql")]
    _trace: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Transport {
    previous: Option<ProductMappings>,
    #[serde(rename = "graphql")]
    _trace: Option<serde::de::IgnoredAny>,
}

fn parse_products(
    raw: &str,
    products: &[String],
    country: Option<&str>,
    now: OffsetDateTime,
) -> Result<ProductCheck, SourceFailure> {
    let mut result = ProductCheck::default();
    let mut partial = |reason, previous: Option<ProductMappings>| {
        let failure = read_failure("GraphQL request", reason);
        let Some(previous) = previous else {
            return Err(failure);
        };
        result.failure = Some(failure);
        Ok(previous)
    };
    let ProductMappings {
        country: reported_country,
        mappings,
    } = match serde_json::from_str(raw).map_err(|_| unavailable())? {
        Snapshot::Loaded(data) => data,
        Snapshot::Failed(refusal) => partial(
            refusal
                .status
                .map_or(SourceFailureReason::Unknown, |status| {
                    SourceFailureReason::Http { status }
                }),
            refusal.previous,
        )?,
        Snapshot::Challenge(refusal) => partial(
            SourceFailureReason::CloudflareChallenge {
                status: refusal.status.ok_or_else(unavailable)?,
            },
            refusal.previous,
        )?,
        Snapshot::Timeout(error) => partial(SourceFailureReason::Timeout, error.previous)?,
        Snapshot::Connection(error) => partial(SourceFailureReason::Connection, error.previous)?,
        Snapshot::Invalid(error) => partial(SourceFailureReason::InvalidFeed, error.previous)?,
    };
    if mappings.len() > MAX_PRODUCTS || mappings.len() > products.len() {
        return Err(unavailable());
    }
    if reported_country.as_deref() != country {
        return Err(unverified());
    }

    for product in products {
        let Some(slug) = product_slug(product) else {
            continue;
        };
        let mut matches = mappings
            .iter()
            .filter(|mapping| mapping["pageSlug"] == slug);
        let Some(mapping) = matches.next() else {
            continue;
        };
        if matches.next().is_some()
            || !matches!(mapping["pageType"].as_str(), Some("offer" | "productHome"))
        {
            continue;
        }
        let Some(rules) = mapped_restrictions(&mapping["mappings"], &slug) else {
            continue;
        };
        // A regional ban is a definitive answer even if Epic withholds the
        // price. Isolate malformed offers so other products can still pass.
        if let Some(country) = country {
            let offer = &mapping["mappings"]["offer"];
            let verdict = if rules.blocks(country) {
                Ok(None)
            } else {
                active_giveaway(offer, &slug, now)
            };
            match verdict {
                Ok(Some(item)) => {
                    if !result
                        .items
                        .iter()
                        .any(|other| other.source_id == item.source_id)
                    {
                        result.items.push(item);
                    }
                }
                Ok(None) => {
                    if let Some(url) = canonical_epic_product_url(product) {
                        result.rejected.insert(url);
                    }
                }
                Err(error) => {
                    result.failure.get_or_insert(error);
                    continue;
                }
            }
        }
        result.restrictions.insert(product.clone(), rules);
    }
    if result.restrictions.is_empty() {
        return Err(result.failure.unwrap_or_else(unverified));
    }
    if products
        .iter()
        .any(|url| !result.restrictions.contains_key(url))
    {
        result.failure.get_or_insert_with(unverified);
    }
    Ok(result)
}

fn active_giveaway(
    offer: &Value,
    slug: &str,
    now: OffsetDateTime,
) -> Result<Option<GiveawayItem>, SourceFailure> {
    if offer["offerType"].as_str().ok_or_else(unavailable)? != "BASE_GAME" {
        return Err(unverified());
    }
    let price = &offer["price"]["totalPrice"];
    let original = price["originalPrice"].as_u64().ok_or_else(unavailable)?;
    let current = price["discountPrice"].as_u64().ok_or_else(unavailable)?;
    if current > original
        || !price["currencyCode"]
            .as_str()
            .is_some_and(|code| code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase()))
    {
        return Err(unverified());
    }
    if current > 0 {
        return Ok(None);
    }

    // Promotion dates alone may describe another region. Match both
    // boundaries to a rule applied to the price for the selected country.
    let lines = offer["price"]["lineOffers"]
        .as_array()
        .ok_or_else(unavailable)?;
    let mut periods = Vec::new();
    for line in lines {
        for rule in line["appliedRules"].as_array().ok_or_else(unavailable)? {
            periods.push(period(rule).ok_or_else(unverified)?);
        }
    }
    let promotions = offer.get("promotions").ok_or_else(unavailable)?;
    let groups = if promotions.is_null() {
        &[][..]
    } else {
        promotions["promotionalOffers"]
            .as_array()
            .ok_or_else(unavailable)?
            .as_slice()
    };
    if original == 0 {
        // A missing price or a conflicting campaign is not evidence that a
        // title is permanently free.
        return if periods.is_empty() && groups.is_empty() {
            Ok(None)
        } else {
            Err(unverified())
        };
    }
    let mut matched = None;
    let mut inactive = false;
    for group in groups {
        for promo in group["promotionalOffers"]
            .as_array()
            .ok_or_else(unavailable)?
        {
            let discount = &promo["discountSetting"];
            if discount["discountType"] != "PERCENTAGE"
                || discount["discountPercentage"].as_u64() != Some(0)
            {
                continue;
            }
            let (start, end) = period(promo).ok_or_else(unverified)?;
            if !periods.contains(&(start, end)) {
                return Err(unverified());
            }
            if now < start || now >= end {
                inactive = true;
                continue;
            }
            if matched.replace(promo).is_some() {
                return Err(unavailable());
            }
        }
    }
    let Some(promo) = matched else {
        // Never reinterpret an unexplained zero or mismatched dates as a
        // confirmed end. Only a matching, inactive campaign is conclusive.
        return if inactive
            && !periods
                .iter()
                .any(|&(start, end)| start <= now && now < end)
        {
            Ok(None)
        } else {
            Err(unverified())
        };
    };

    // Use the weekly feed parser for exactly the verified product and
    // campaign so both paths produce the same identity and deadline.
    let element = json!({
        "id":offer["id"], "namespace":offer["namespace"], "title":offer["title"],
        "offerType":offer["offerType"], "productSlug":slug,
        "price":{"totalPrice":price},
        "promotions":{"promotionalOffers":[{"promotionalOffers":[promo]}]},
    });
    let response = json!({"data":{"Catalog":{"searchStore":{"elements":[element]}}}});
    let mut items =
        parse_epic_games_store(&response.to_string(), now).map_err(|_| unavailable())?;
    items.pop().map(Some).ok_or_else(unverified)
}

fn period(rule: &Value) -> Option<(OffsetDateTime, OffsetDateTime)> {
    let timestamp = |key: &str| {
        OffsetDateTime::parse(
            rule[key].as_str()?,
            &time::format_description::well_known::Rfc3339,
        )
        .ok()
    };
    let start = timestamp("startDate")?;
    let end = timestamp("endDate")?;
    (start < end).then_some((start, end))
}

#[cfg(test)]
mod tests;
