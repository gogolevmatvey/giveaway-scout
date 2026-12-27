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

use crate::epic_regions::{Restrictions, mapped_restrictions, product_slug};

pub(super) const CATALOG: &str = "https://store.epicgames.com/browse?category=Game&priceTier=tierDiscouted&sortBy=currentPrice&sortDir=ASC";
pub(super) const HOME: &str = "https://store.epicgames.com/en-US/";
const SCRIPT: &str = include_str!("epic_catalog/reader.js");
const DISCOUNTS: &str = include_str!("epic_catalog/discounts.graphql");
const REGIONS: &str = include_str!("epic_catalog/region-fields.graphql");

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
    let path = url.path().trim_end_matches('/');
    match expected {
        HOME => matches!(path, "" | "/en-US"),
        CATALOG => {
            path == "/browse"
                || path
                    .strip_prefix('/')
                    .and_then(|path| path.strip_suffix("/browse"))
                    .is_some_and(crate::epic_regions::locale_segment)
        }
        _ => false,
    }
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
async fn read(page: &str, query: &str, input: Value) -> Result<String, SourceFailure> {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(60);
    crate::isolated_webview::read(page.to_owned(), script(query, input), deadline)
        .await
        .map_err(page_failure)
}

#[cfg(any(windows, target_os = "linux"))]
fn page_failure(error: crate::isolated_webview::ReadError) -> SourceFailure {
    match error.reason() {
        SourceFailureReason::Http { status } => http_failure("page", status),
        _ => unavailable(),
    }
}

#[cfg(any(windows, target_os = "linux"))]
pub(super) async fn check(country: &str) -> Result<Vec<GiveawayItem>, SourceFailure> {
    if !valid_epic_games_country(country) {
        return Err(unverified());
    }
    let raw = read(CATALOG, DISCOUNTS, json!({"country": country})).await?;
    parse(&raw, country, OffsetDateTime::now_utc())
}

fn unavailable() -> SourceFailure {
    SourceFailure {
        source: GiveawaySource::EpicGamesStore,
        reason: SourceFailureReason::EpicCatalogUnavailable,
        message: "Epic discount catalogue unavailable or incomplete".into(),
    }
}

fn http_failure(stage: &'static str, status: u16) -> SourceFailure {
    if !matches!(status, 403 | 429) {
        return unavailable();
    }
    SourceFailure {
        source: GiveawaySource::EpicGamesStore,
        reason: SourceFailureReason::Http { status },
        message: format!("Epic discount catalogue {stage} returned HTTP {status}"),
    }
}

fn unverified() -> SourceFailure {
    SourceFailure {
        source: GiveawaySource::EpicGamesStore,
        reason: SourceFailureReason::EpicCatalogRegionUnverified,
        message: "Epic catalogue country could not be verified".into(),
    }
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "lowercase", deny_unknown_fields)]
enum Snapshot {
    Loaded {
        country: String,
        offers: Vec<Value>,
    },
    Failed {
        #[serde(rename = "httpStatus")]
        http_status: u16,
    },
}

fn parse(
    raw: &str,
    country: &str,
    now: OffsetDateTime,
) -> Result<Vec<GiveawayItem>, SourceFailure> {
    let (reported_country, offers) = match serde_json::from_str(raw).map_err(|_| unavailable())? {
        Snapshot::Loaded { country, offers } => (country, offers),
        Snapshot::Failed { http_status } => {
            return Err(http_failure("GraphQL request", http_status));
        }
    };
    if offers.len() > 60 {
        return Err(unavailable());
    }
    if !valid_epic_games_country(country) || reported_country != country {
        return Err(unverified());
    }

    let mut verified = Vec::new();
    let mut uncertain = false;
    for mut offer in offers {
        if offer["offerType"].as_str().ok_or_else(unavailable)? != "BASE_GAME" {
            continue;
        }
        let price = &offer["price"]["totalPrice"];
        if price["discountPrice"].as_u64().ok_or_else(unavailable)? != 0
            || price["originalPrice"].as_u64().ok_or_else(unavailable)? == 0
        {
            continue;
        }
        let Some(rules) = Restrictions::from_offer(&offer) else {
            uncertain = true;
            continue;
        };
        if rules.blocks(country) {
            continue;
        }
        // A scheduled promotion can coexist with a different price rule.
        // Match both timestamps against the actually applied regional rule.
        let lines = offer["price"]["lineOffers"]
            .as_array()
            .ok_or_else(unavailable)?;
        let mut periods = Vec::new();
        for line in lines {
            for rule in line["appliedRules"].as_array().ok_or_else(unavailable)? {
                if let Some(period) = period(rule) {
                    periods.push(period);
                }
            }
        }
        let groups = offer
            .pointer_mut("/promotions/promotionalOffers")
            .and_then(Value::as_array_mut)
            .ok_or_else(unavailable)?;
        for group in groups {
            group
                .get_mut("promotionalOffers")
                .and_then(Value::as_array_mut)
                .ok_or_else(unavailable)?
                .retain(|promo| period(promo).is_some_and(|period| periods.contains(&period)));
        }
        verified.push(offer);
    }

    // One parser owns the percentage convention, active period, URL and
    // namespace:offerId:start identity for both store feeds.
    let response = json!({"data":{"Catalog":{"searchStore":{"elements":verified}}}});
    let items = parse_epic_games_store(&response.to_string(), now).map_err(|_| unavailable())?;
    if uncertain && items.is_empty() {
        return Err(unverified());
    }
    Ok(items)
}

fn period(rule: &Value) -> Option<(OffsetDateTime, OffsetDateTime)> {
    let timestamp = |key: &str| {
        OffsetDateTime::parse(
            rule[key].as_str()?,
            &time::format_description::well_known::Rfc3339,
        )
        .ok()
    };
    Some((timestamp("startDate")?, timestamp("endDate")?))
}

// Resolving existing links never invokes discovery or returns giveaway items.
#[cfg(any(windows, target_os = "linux"))]
pub(super) async fn product_regions(products: &[String]) -> HashMap<String, Restrictions> {
    let slugs: Vec<_> = products
        .iter()
        .filter_map(|url| product_slug(url))
        .collect();
    if slugs.is_empty() || slugs.len() > 64 || !crate::browser_available() {
        return HashMap::new();
    }
    let Ok(raw) = read(HOME, REGIONS, json!({"slugs":slugs})).await else {
        return HashMap::new();
    };
    parse_mappings(&raw, products).unwrap_or_default()
}

fn parse_mappings(raw: &str, products: &[String]) -> Option<HashMap<String, Restrictions>> {
    let payload: Value = serde_json::from_str(raw).ok()?;
    let mappings = payload["mappings"].as_array()?;
    if payload["status"] != "loaded" || mappings.len() > products.len() {
        return None;
    }
    let mut result = HashMap::new();
    for product in products {
        let slug = product_slug(product)?;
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
        if let Some(rules) = mapped_restrictions(&mapping["mappings"], &slug) {
            result.insert(product.clone(), rules);
        }
    }
    Some(result)
}

#[cfg(test)]
mod tests;
