use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use giveaway_scout_core::{is_gamer_power_redirect, models::valid_epic_games_country};
use reqwest::{
    Client, Response, StatusCode, Url,
    header::{HeaderValue, LOCATION, RETRY_AFTER},
};
use scraper::{Html, Selector};
use serde::Deserialize;
use serde_json::Value;
use time::{OffsetDateTime, format_description::well_known::Rfc2822};

const CATALOG: &str = "https://api.egdata.app";
const EPIC_HOST: &str = "store.epicgames.com";
const GIVEE_HOST: &str = "givee.club";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_RETRY_AFTER: Duration = Duration::from_secs(15 * 60);
const MAX_EVENT_BYTES: usize = 512 * 1024;
const MAX_CATALOG_BYTES: usize = 256 * 1024;

pub(crate) type RegionFuture<'a, T> = Pin<Box<dyn Future<Output = Option<T>> + Send + 'a>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Restrictions {
    allowed: Option<Vec<String>>,
    denied: Vec<String>,
}

impl Restrictions {
    pub(crate) fn from_country_lists(
        allowed: Option<Vec<String>>,
        denied: Option<Vec<String>>,
    ) -> Option<Self> {
        let allowed = allowed.filter(|countries| !countries.is_empty());
        let denied = denied.unwrap_or_default();
        if !allowed
            .iter()
            .flatten()
            .chain(&denied)
            .all(|country| valid_epic_games_country(country))
        {
            return None;
        }
        Some(Self { allowed, denied })
    }

    pub(crate) fn blocks(&self, country: &str) -> bool {
        self.denied.iter().any(|denied| denied == country)
            || self
                .allowed
                .as_ref()
                .is_some_and(|allowed| !allowed.iter().any(|allowed| allowed == country))
    }
}

pub(crate) trait EpicRegionLookup: Send + Sync {
    fn resolve<'a>(&'a self, original: &'a str) -> RegionFuture<'a, String>;
    fn restrictions<'a>(&'a self, product_url: &'a str) -> RegionFuture<'a, Restrictions>;
}

struct EpicCatalogLookup {
    client: Option<Client>,
    catalog_retry_at: Mutex<Option<Instant>>,
}

pub(crate) fn production_epic_region_lookup() -> Arc<dyn EpicRegionLookup> {
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(REQUEST_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .user_agent(concat!("GiveawayScout/", env!("CARGO_PKG_VERSION")))
        .build();
    if let Err(error) = &client {
        log::warn!("Epic region lookup client unavailable: {error}");
    }
    Arc::new(EpicCatalogLookup {
        client: client.ok(),
        catalog_retry_at: Mutex::new(None),
    })
}

impl EpicRegionLookup for EpicCatalogLookup {
    fn resolve<'a>(&'a self, original: &'a str) -> RegionFuture<'a, String> {
        Box::pin(async move {
            if let Some(product) = canonical_epic_product_url(original) {
                return Some(product);
            }
            let client = self.client.as_ref()?;
            if is_gamer_power_redirect(original) {
                let wrapper = Url::parse(original).ok()?;
                let response = client.get(wrapper.clone()).send().await.ok()?;
                return redirect_product(
                    &wrapper,
                    response.status(),
                    response.headers().get(LOCATION),
                );
            }

            let event_url = givee_event_url(original)?;
            let response = client.get(event_url).send().await.ok()?;
            let body = read_bounded(response, MAX_EVENT_BYTES).await?;
            givee_product(std::str::from_utf8(&body).ok()?)
        })
    }

    fn restrictions<'a>(&'a self, product_url: &'a str) -> RegionFuture<'a, Restrictions> {
        Box::pin(async move {
            let slug = product_slug(product_url)?;
            let mapped: MappedOffer = self.catalog_json(&format!("/offer-by-slug/{slug}")).await?;
            if !valid_catalog_segment(&mapped.id) {
                return None;
            }
            let details: CatalogOffer =
                self.catalog_json(&format!("/offers/{}", mapped.id)).await?;
            details.restrictions(&mapped.id, &slug)
        })
    }
}

impl EpicCatalogLookup {
    async fn catalog_json<T: serde::de::DeserializeOwned>(&self, path: &str) -> Option<T> {
        if self
            .catalog_retry_at
            .lock()
            .ok()?
            .is_some_and(|retry_at| Instant::now() < retry_at)
        {
            return None;
        }
        let response = self
            .client
            .as_ref()?
            .get(format!("{CATALOG}{path}"))
            .send()
            .await
            .ok()?;
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            let delay = retry_after(
                response.headers().get(RETRY_AFTER),
                OffsetDateTime::now_utc(),
            );
            let now = Instant::now();
            let deadline = now
                .checked_add(delay)
                .unwrap_or(now + Duration::from_secs(24 * 60 * 60));
            let mut retry_at = self.catalog_retry_at.lock().ok()?;
            *retry_at = Some(retry_at.map_or(deadline, |prior| prior.max(deadline)));
            return None;
        }
        let body = read_bounded(response, MAX_CATALOG_BYTES).await?;
        serde_json::from_slice(&body).ok()
    }
}

fn retry_after(value: Option<&HeaderValue>, now: OffsetDateTime) -> Duration {
    value
        .and_then(|header| header.to_str().ok())
        .and_then(|value| {
            let value = value.trim();
            value.parse().ok().map(Duration::from_secs).or_else(|| {
                let deadline = OffsetDateTime::parse(value, &Rfc2822).ok()?;
                Some(Duration::try_from(deadline - now).unwrap_or_default())
            })
        })
        .unwrap_or(DEFAULT_RETRY_AFTER)
        .max(Duration::from_secs(1))
}

async fn read_bounded(mut response: Response, limit: usize) -> Option<Vec<u8>> {
    if response.status() != StatusCode::OK
        || response
            .content_length()
            .is_some_and(|length| length > limit as u64)
    {
        return None;
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > limit - body.len() {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    Some(body)
}

#[derive(Deserialize)]
struct MappedOffer {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogOffer {
    id: String,
    offer_mappings: Vec<OfferMapping>,
    countries_blacklist: Value,
    countries_whitelist: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OfferMapping {
    page_slug: String,
    page_type: String,
}

impl CatalogOffer {
    fn restrictions(self, expected_id: &str, expected_slug: &str) -> Option<Restrictions> {
        if self.id != expected_id
            || !self.offer_mappings.iter().any(|mapping| {
                matches!(mapping.page_type.as_str(), "productHome" | "offer")
                    && mapping.page_slug.eq_ignore_ascii_case(expected_slug)
            })
        {
            return None;
        }
        Restrictions::from_country_lists(
            serde_json::from_value(self.countries_whitelist).ok()?,
            serde_json::from_value(self.countries_blacklist).ok()?,
        )
    }
}

fn valid_catalog_segment(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn official_https(url: &Url, host: &str) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some(host)
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
}

fn locale_segment(value: &str) -> bool {
    let alphabetic_pair =
        |segment: &str| segment.len() == 2 && segment.bytes().all(|b| b.is_ascii_alphabetic());
    alphabetic_pair(value)
        || value.split_once('-').is_some_and(|(language, country)| {
            alphabetic_pair(language) && alphabetic_pair(country)
        })
}

/// Accept only Epic's HTTPS product paths, with an optional locale, query or fragment.
pub(crate) fn product_slug(value: &str) -> Option<String> {
    let url = Url::parse(value.trim()).ok()?;
    if !official_https(&url, EPIC_HOST) {
        return None;
    }
    let mut parts = url.path_segments()?.collect::<Vec<_>>();
    if parts.last() == Some(&"") {
        parts.pop();
    }
    let slug = match parts.as_slice() {
        ["p", slug] => *slug,
        [locale, "p", slug] if locale_segment(locale) => *slug,
        _ => return None,
    };
    valid_catalog_segment(slug).then(|| slug.to_ascii_lowercase())
}

pub(crate) fn canonical_epic_product_url(value: &str) -> Option<String> {
    product_slug(value).map(|slug| product_url(&slug))
}

fn product_url(slug: &str) -> String {
    format!("https://{EPIC_HOST}/p/{slug}")
}

fn redirect_product(
    wrapper: &Url,
    status: StatusCode,
    location: Option<&HeaderValue>,
) -> Option<String> {
    if !matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
        return None;
    }
    let destination = wrapper.join(location?.to_str().ok()?).ok()?;
    canonical_epic_product_url(destination.as_str())
}

fn givee_event_url(original: &str) -> Option<String> {
    let url = Url::parse(original).ok()?;
    if !official_https(&url, GIVEE_HOST) {
        return None;
    }
    let mut parts = url.path_segments()?.collect::<Vec<_>>();
    if parts.last() == Some(&"") {
        parts.pop();
    }
    let id = match parts.as_slice() {
        ["event", id] => *id,
        [locale, "event", id] if locale_segment(locale) => *id,
        _ => return None,
    };
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let id = id.parse::<u64>().ok()?;
    (id != 0).then(|| format!("https://{GIVEE_HOST}/event/{id}"))
}

fn givee_product(html: &str) -> Option<String> {
    let selector =
        Selector::parse("#event .content-links a[href]").expect("valid Givee Club selector");
    let document = Html::parse_document(html);
    let mut slugs = document
        .select(&selector)
        .filter_map(|anchor| product_slug(anchor.value().attr("href")?));
    let first = slugs.next()?;
    slugs.all(|slug| slug == first).then(|| product_url(&first))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SKULL: &str = "https://store.epicgames.com/p/skull-and-bones--deluxe-edition";

    #[test]
    fn only_a_verified_product_address_is_used() {
        assert_eq!(
            product_slug(SKULL).as_deref(),
            Some("skull-and-bones--deluxe-edition")
        );
        assert_eq!(
            product_slug("https://store.epicgames.com/en-US/p/SKULL/?campaign=anything#info")
                .as_deref(),
            Some("skull")
        );
        for invalid in [
            "http://store.epicgames.com/p/skull",
            "https://store.epicgames.com.fake.example/p/skull",
            "https://name@store.epicgames.com/p/skull",
            "https://store.epicgames.com:8443/p/skull",
            "https://store.epicgames.com/free-games",
            "https://store.epicgames.com/p/skull/other",
            "https://store.epicgames.com/p/skull%2Fother",
        ] {
            assert!(product_slug(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn givee_uses_one_distinct_product_from_the_event_links_only() {
        assert_eq!(
            givee_event_url("https://givee.club/ru/event/1537").as_deref(),
            Some("https://givee.club/event/1537")
        );
        assert!(givee_event_url("https://givee.club/ru/event/not-an-event").is_none());
        let html = format!(
            r#"
            <a href="https://store.epicgames.com/p/unrelated">Outside link</a>
            <div id="event"><div class="content-links"><a href="{SKULL}">Link</a>
            <a href="{SKULL}?tracking=1">Same link</a></div></div>"#
        );
        assert_eq!(givee_product(&html).as_deref(), Some(SKULL));
        let conflicting = html.replace(
            &format!("{SKULL}?tracking=1"),
            "https://store.epicgames.com/p/different-edition",
        );
        assert!(givee_product(&conflicting).is_none());
        assert!(givee_product(&format!(r#"<a href="{SKULL}">Only an article link</a>"#)).is_none());
    }

    #[test]
    fn gamer_power_requires_an_epic_first_hop() {
        let wrapper = Url::parse(
            "https://www.gamerpower.com/open/skull-and-bones-deluxe-edition-epic-games-giveaway",
        )
        .unwrap();
        let location = HeaderValue::from_str(SKULL).unwrap();
        assert_eq!(
            redirect_product(&wrapper, StatusCode::MOVED_PERMANENTLY, Some(&location)).as_deref(),
            Some(SKULL)
        );
        assert!(redirect_product(&wrapper, StatusCode::OK, Some(&location)).is_none());
        let unrelated = HeaderValue::from_static("https://example.com/p/skull");
        assert!(redirect_product(&wrapper, StatusCode::FOUND, Some(&unrelated)).is_none());
    }

    fn catalog_fixture() -> Value {
        serde_json::json!({
            "id": "deluxe",
            "offerMappings": [{"pageSlug": "game-deluxe", "pageType": "offer"}],
            "countriesBlacklist": ["RU", "BY", "CN"],
            "countriesWhitelist": null
        })
    }

    fn fixture_restrictions(body: Value) -> Option<Restrictions> {
        serde_json::from_value::<CatalogOffer>(body)
            .ok()?
            .restrictions("deluxe", "game-deluxe")
    }

    #[test]
    fn catalog_requires_the_exact_id_and_product_mapping() {
        let valid = catalog_fixture();
        assert!(fixture_restrictions(valid.clone()).is_some());

        let mut mismatch = valid.clone();
        mismatch["id"] = Value::from("different");
        assert!(fixture_restrictions(mismatch).is_none());

        let mut wrong_slug = valid.clone();
        wrong_slug["offerMappings"][0]["pageSlug"] = Value::from("game-base");
        assert!(fixture_restrictions(wrong_slug).is_none());

        let mut wrong_type = valid.clone();
        wrong_type["offerMappings"][0]["pageType"] = Value::from("landingPage");
        assert!(fixture_restrictions(wrong_type).is_none());

        let mut missing = valid.clone();
        missing.as_object_mut().unwrap().remove("offerMappings");
        assert!(fixture_restrictions(missing).is_none());

        let mut empty = valid.clone();
        empty["offerMappings"] = serde_json::json!([]);
        assert!(fixture_restrictions(empty).is_none());

        let mut product_home = valid;
        product_home["offerMappings"][0]["pageType"] = Value::from("productHome");
        assert!(fixture_restrictions(product_home).is_some());
    }

    #[test]
    fn catalog_requires_explicit_country_fields() {
        let valid = catalog_fixture();
        let restrictions = fixture_restrictions(valid.clone()).unwrap();
        assert!(restrictions.blocks("RU"));
        assert!(!restrictions.blocks("US"));

        let mut missing = valid.clone();
        missing
            .as_object_mut()
            .unwrap()
            .remove("countriesBlacklist");
        assert!(fixture_restrictions(missing).is_none());
        for invalid in [serde_json::json!(["Russia"]), Value::from("RU")] {
            let mut malformed = valid.clone();
            malformed["countriesBlacklist"] = invalid;
            assert!(fixture_restrictions(malformed).is_none());
        }

        let mut list = valid;
        list["countriesBlacklist"] = Value::Null;
        list["countriesWhitelist"] = serde_json::json!(["DE", "US"]);
        let allowed = fixture_restrictions(list.clone()).unwrap();
        assert!(allowed.blocks("RU"));
        assert!(!allowed.blocks("US"));
        list["countriesWhitelist"] = serde_json::json!([]);
        assert!(!fixture_restrictions(list).unwrap().blocks("US"));
    }

    #[test]
    fn retry_after_supports_seconds_dates_and_fallback() {
        let now = OffsetDateTime::from_unix_timestamp(1_797_000_000).unwrap();
        let future = (now + time::Duration::minutes(2))
            .format(&Rfc2822)
            .unwrap()
            .replace("+0000", "GMT");
        let delta = HeaderValue::from_static("60");
        let date = HeaderValue::from_str(&future).unwrap();
        assert_eq!(retry_after(Some(&delta), now), Duration::from_secs(60));
        assert_eq!(retry_after(Some(&date), now), Duration::from_secs(120));
        assert_eq!(retry_after(None, now), DEFAULT_RETRY_AFTER);
    }
}
