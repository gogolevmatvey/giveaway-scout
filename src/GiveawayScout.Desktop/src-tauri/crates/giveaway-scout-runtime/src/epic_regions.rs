use std::{
    collections::{HashMap, HashSet},
    future::Future,
    pin::Pin,
    sync::Arc,
    time::Duration,
};

#[cfg(any(windows, target_os = "linux", test))]
use giveaway_scout_core::models::valid_epic_games_country;
use giveaway_scout_core::{GiveawayItem, SourceFailure, is_gamer_power_redirect};
use reqwest::{
    Client, Response, StatusCode, Url,
    header::{HeaderMap, LOCATION},
};
use scraper::{Html, Selector};
#[cfg(any(windows, target_os = "linux", test))]
use serde_json::Value;

const EPIC_HOST: &str = "store.epicgames.com";
const GIVEE_HOST: &str = "givee.club";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_EVENT_BYTES: usize = 512 * 1024;
const MAX_GIVEE_REDIRECTS: usize = 3;

pub(crate) type RegionFuture<'a, T> = Pin<Box<dyn Future<Output = Option<T>> + Send + 'a>>;

#[derive(Debug, Default)]
pub(crate) struct ProductCheck {
    pub restrictions: HashMap<String, Restrictions>,
    pub items: Vec<GiveawayItem>,
    /// Only canonical URLs with an explicit negative for the requested country.
    pub rejected: HashSet<String>,
    /// A failed batch or an unverified product does not erase its verified peers.
    pub failure: Option<SourceFailure>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Restrictions {
    allowed: Option<Vec<String>>,
    denied: Vec<String>,
}

impl Restrictions {
    // Both fields must be explicitly present. Null means no restriction;
    // missing or malformed data is not evidence of availability.
    #[cfg(any(windows, target_os = "linux", test))]
    pub(super) fn from_offer(offer: &Value) -> Option<Self> {
        Self::from_country_lists(
            serde_json::from_value(offer.get("countriesWhitelist")?.clone()).ok()?,
            serde_json::from_value(offer.get("countriesBlacklist")?.clone()).ok()?,
        )
    }

    #[cfg(any(windows, target_os = "linux", test))]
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
            || allowed
                .iter()
                .flatten()
                .any(|country| denied.contains(country))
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
    fn supports_products(&self) -> bool {
        false
    }

    fn product_offers<'a>(
        &'a self,
        _products: &'a [String],
        _country: &'a str,
    ) -> RegionFuture<'a, Result<ProductCheck, SourceFailure>> {
        Box::pin(async { None })
    }

    /// Return the observed destination without following links off the source site.
    /// A failed or ambiguous lookup has no destination.
    fn resolve<'a>(&'a self, original: &'a str) -> RegionFuture<'a, String>;
    fn restrictions<'a>(&'a self, _product_url: &'a str) -> RegionFuture<'a, Restrictions> {
        Box::pin(async { None })
    }

    fn product_regions<'a>(
        &'a self,
        products: &'a [String],
    ) -> RegionFuture<'a, HashMap<String, Restrictions>> {
        Box::pin(async move {
            let mut result = HashMap::new();
            for url in products {
                if let Some(rules) = self.restrictions(url).await {
                    result.insert(url.clone(), rules);
                }
            }
            Some(result)
        })
    }
}

struct EpicCatalogLookup {
    client: Option<Client>,
}

pub(super) fn lookup_client() -> reqwest::Result<Client> {
    Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(REQUEST_TIMEOUT)
        .timeout(REQUEST_TIMEOUT)
        .user_agent(concat!("GiveawayScout/", env!("CARGO_PKG_VERSION")))
        .build()
}

pub(crate) fn production_epic_region_lookup() -> Arc<dyn EpicRegionLookup> {
    let client = lookup_client();
    if let Err(error) = &client {
        log::warn!("Epic region lookup client unavailable: {error}");
    }
    Arc::new(EpicCatalogLookup {
        client: client.ok(),
    })
}

impl EpicRegionLookup for EpicCatalogLookup {
    #[cfg(any(windows, target_os = "linux"))]
    fn supports_products(&self) -> bool {
        // The platform supports this check even when its optional browser is
        // missing. A nonempty lookup must then report an incomplete check.
        true
    }

    #[cfg(any(windows, target_os = "linux"))]
    fn product_offers<'a>(
        &'a self,
        products: &'a [String],
        country: &'a str,
    ) -> RegionFuture<'a, Result<ProductCheck, SourceFailure>> {
        Box::pin(async move { Some(crate::epic_catalog::check(products, country).await) })
    }

    fn resolve<'a>(&'a self, original: &'a str) -> RegionFuture<'a, String> {
        Box::pin(async move {
            if let Some(product) = canonical_epic_product_url(original) {
                return Some(product);
            }
            source_destination(
                self.client.as_ref()?,
                original,
                |href| Some(href.to_owned()),
                givee_destination,
            )
            .await
        })
    }

    #[cfg(any(windows, target_os = "linux"))]
    fn product_regions<'a>(
        &'a self,
        products: &'a [String],
    ) -> RegionFuture<'a, HashMap<String, Restrictions>> {
        Box::pin(async move { Some(crate::epic_catalog::product_regions(products).await) })
    }
}

/// Inspect only the first GamerPower redirect or the links inside the same
/// Givee event. Never follow a destination supplied by either source.
pub(super) async fn source_destination(
    client: &Client,
    original: &str,
    classify: fn(&str) -> Option<String>,
    parse_event: fn(&str) -> Option<String>,
) -> Option<String> {
    if let Some(wrapper) = gamer_power_wrapper(original) {
        let response = client.get(wrapper.clone()).send().await.ok()?;
        let target = redirect_url(&wrapper, response.status(), response.headers())?;
        return classify(target.as_str());
    }

    let event = GiveeEvent::parse(original)?;
    tokio::time::timeout(REQUEST_TIMEOUT, event.destination(client, parse_event))
        .await
        .ok()?
}

pub(super) async fn read_bounded(mut response: Response, limit: usize) -> Option<Vec<u8>> {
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

#[cfg(any(windows, target_os = "linux", test))]
pub(super) fn mapped_restrictions(mapping: &Value, slug: &str) -> Option<Restrictions> {
    let offer = mapping.get("offer")?;
    let id = mapping.get("offerId")?.as_str()?;
    if !valid_catalog_segment(id)
        || offer["id"] != id
        || !offer.get("offerMappings")?.as_array()?.iter().any(|entry| {
            matches!(entry["pageType"].as_str(), Some("productHome" | "offer"))
                && entry["pageSlug"]
                    .as_str()
                    .is_some_and(|value| value.eq_ignore_ascii_case(slug))
        })
    {
        return None;
    }
    Restrictions::from_offer(offer)
}

fn valid_catalog_segment(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn official_https(url: &Url, host: &str) -> bool {
    url.host_str() == Some(host) && plain_https(url)
}

fn plain_https(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
}

pub(super) fn locale_segment(value: &str) -> bool {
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

pub(super) fn requires_link_resolution(original: &str) -> bool {
    gamer_power_wrapper(original).is_some() || GiveeEvent::parse(original).is_some()
}

fn gamer_power_wrapper(original: &str) -> Option<Url> {
    let mut url = Url::parse(original).ok()?;
    // The feed can supply only an article URL. Its slug is also used by
    // /open/. Validate the final request with the same rules in both cases.
    if !url.path().starts_with("/open/") {
        if !url.path().ends_with("-giveaway") {
            return None;
        }
        url.set_path(&format!("/open{}", url.path()));
    }
    url.set_fragment(None);
    is_gamer_power_redirect(url.as_str()).then_some(url)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ResolvedLink {
    Product(String),
    External,
}

impl ResolvedLink {
    pub(super) fn from_url(value: &str) -> Option<Self> {
        if let Some(product) = canonical_epic_product_url(value) {
            return Some(Self::Product(product));
        }
        // A publisher's own claim page is distinct from an unknown product.
        // An intermediate hop or a non-product page on Epic provides no such evidence.
        let url = Url::parse(value).ok()?;
        let domain = url.domain()?.trim_end_matches('.');
        if !plain_https(&url)
            || !domain.contains('.')
            || ["epicgames.com", "gamerpower.com", GIVEE_HOST]
                .into_iter()
                .any(|host| {
                    domain == host || domain.strip_suffix(host).is_some_and(|s| s.ends_with('.'))
                })
        {
            return None;
        }
        Some(Self::External)
    }
}

fn redirect_url(base: &Url, status: StatusCode, headers: &HeaderMap) -> Option<Url> {
    if !matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
        return None;
    }
    let mut locations = headers.get_all(LOCATION).iter();
    let location = locations.next()?.to_str().ok()?.trim();
    if locations.next().is_some() || location.is_empty() {
        return None;
    }
    let target = base.join(location).ok()?;
    plain_https(&target).then_some(target)
}

struct GiveeEvent {
    id: u64,
    url: Url,
    previous: Vec<Url>,
}

impl GiveeEvent {
    fn parse(original: &str) -> Option<Self> {
        let url = Url::parse(original).ok()?;
        if !official_https(&url, GIVEE_HOST) {
            return None;
        }
        let mut parts = url.path_segments()?.collect::<Vec<_>>();
        if parts.last() == Some(&"") {
            parts.pop();
        }
        let (locale, id) = match parts.as_slice() {
            ["event", id] => ("en", *id),
            [locale, "event", id] if locale_segment(locale) => (*locale, *id),
            _ => return None,
        };
        if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let id = id.parse::<u64>().ok()?;
        if id == 0 {
            return None;
        }
        let url = Url::parse(&format!("https://{GIVEE_HOST}/{locale}/event/{id}")).ok()?;
        Some(Self {
            id,
            url,
            previous: Vec::new(),
        })
    }

    fn redirect(&mut self, status: StatusCode, headers: &HeaderMap) -> Option<()> {
        if self.previous.len() >= MAX_GIVEE_REDIRECTS {
            return None;
        }
        let target = redirect_url(&self.url, status, headers)?;
        let next = Self::parse(target.as_str())?;
        if next.id != self.id || next.url == self.url || self.previous.contains(&next.url) {
            return None;
        }
        self.previous
            .push(std::mem::replace(&mut self.url, next.url));
        Some(())
    }

    async fn destination(
        mut self,
        client: &Client,
        parse_event: fn(&str) -> Option<String>,
    ) -> Option<String> {
        loop {
            let response = client.get(self.url.clone()).send().await.ok()?;
            if response.status() == StatusCode::OK {
                let body = read_bounded(response, MAX_EVENT_BYTES).await?;
                return parse_event(std::str::from_utf8(&body).ok()?);
            }
            self.redirect(response.status(), response.headers())?;
        }
    }
}

fn epic_link(href: &str) -> Option<String> {
    Some(match ResolvedLink::from_url(href)? {
        ResolvedLink::Product(url) => url,
        ResolvedLink::External => href.to_owned(),
    })
}

// Only the current event's reward identifies the product. The redesigned page
// also contains instructions, a screenshot gallery and neighboring events.
pub(super) fn givee_reward_links() -> Selector {
    Selector::parse(
        "#event .content-links a[href], main.event-main .reward-card .reward-links a[href]",
    )
    .expect("valid Givee Club selector")
}

fn givee_destination(html: &str) -> Option<String> {
    let selector = givee_reward_links();
    let document = Html::parse_document(html);
    let mut destination = None;
    for anchor in document.select(&selector) {
        let href = anchor.value().attr("href")?;
        let link = epic_link(href)?;
        if destination.as_ref().is_some_and(|first| first != &link) {
            return None;
        }
        destination = Some(link);
    }
    destination
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    const SKULL: &str = "https://store.epicgames.com/p/skull-and-bones--deluxe-edition";
    const MAHJONG: &str = "https://store.epicgames.com/p/demonic-mahjong-b2778d";
    const GIVEE: &str = "https://givee.club/event/1551";
    const GIVEE_EN: &str = "https://givee.club/en/event/1551";
    const GIVEE_RU: &str = "https://givee.club/ru/event/1551";
    const GAMER_POWER: &str = "https://www.gamerpower.com/open/demonic-mahjong-epic-games-giveaway";
    const GAMER_POWER_ARTICLE: &str =
        "https://www.gamerpower.com/demonic-mahjong-epic-games-giveaway";

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn product_support_does_not_require_an_installed_browser() {
        assert!(EpicCatalogLookup { client: None }.supports_products());
    }

    fn location(target: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(LOCATION, HeaderValue::from_str(target).unwrap());
        headers
    }

    #[tokio::test]
    #[ignore = "requires live Givee Club and GamerPower pages for Demonic Mahjong"]
    async fn live_demonic_mahjong_links_resolve_to_one_epic_product() {
        let lookup = production_epic_region_lookup();
        for source in [GIVEE, GIVEE_EN, GIVEE_RU, GAMER_POWER, GAMER_POWER_ARTICLE] {
            let destination = lookup.resolve(source).await.expect(source);
            assert_eq!(
                product_slug(&destination).as_deref(),
                Some("demonic-mahjong-b2778d"),
                "{source}"
            );
            assert_eq!(
                canonical_epic_product_url(&destination).as_deref(),
                Some(MAHJONG),
                "{source}"
            );
        }
    }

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
    fn givee_preserves_explicit_locale_and_defaults_to_english() {
        for (original, expected) in [
            (GIVEE, GIVEE_EN),
            (GIVEE_EN, GIVEE_EN),
            (GIVEE_RU, GIVEE_RU),
            ("https://givee.club/ru/event/1551/?ad=1#test", GIVEE_RU),
        ] {
            assert_eq!(GiveeEvent::parse(original).unwrap().url.as_str(), expected);
        }
        for invalid in [
            "https://givee.club/ru/event/not-an-event",
            "https://givee.club/event/0",
            "https://givee.club/en/event/1551/unrelated",
            "http://givee.club/event/1551",
            "https://user@givee.club/ru/event/1551",
            "https://givee.club:8443/event/1551",
            "https://givee.club.example/event/1551",
        ] {
            assert!(GiveeEvent::parse(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn givee_redirects_stay_on_the_same_event_and_stop_at_three_hops() {
        let mut event = GiveeEvent::parse(GIVEE).unwrap();
        event
            .redirect(StatusCode::FOUND, &location("/ru/event/1551"))
            .unwrap();
        assert_eq!(event.url.as_str(), GIVEE_RU);
        for invalid in [
            GIVEE_EN,
            GIVEE,
            GIVEE_RU,
            "/ru/event/1551?tracking=1",
            "/ru/event/1552",
            "/login",
            "http://givee.club/fr/event/1551",
            "https://givee.club:1234/fr/event/1551",
            "https://user@givee.club/fr/event/1551",
            "//example.com/fr/event/1551",
            MAHJONG,
        ] {
            assert!(
                event
                    .redirect(StatusCode::FOUND, &location(invalid))
                    .is_none(),
                "{invalid}"
            );
        }
        let mut repeated = location("/fr/event/1551");
        repeated.append(LOCATION, HeaderValue::from_static("/es/event/1551"));
        assert!(event.redirect(StatusCode::FOUND, &repeated).is_none());
        assert!(
            event
                .redirect(StatusCode::FOUND, &HeaderMap::new())
                .is_none()
        );
        assert!(
            event
                .redirect(StatusCode::NOT_MODIFIED, &location("/fr/event/1551"))
                .is_none()
        );
        event
            .redirect(
                StatusCode::PERMANENT_REDIRECT,
                &location("https://givee.club/fr/event/1551"),
            )
            .unwrap();
        event
            .redirect(StatusCode::TEMPORARY_REDIRECT, &location("/es/event/1551"))
            .unwrap();
        assert!(
            event
                .redirect(StatusCode::SEE_OTHER, &location("/de/event/1551"))
                .is_none()
        );
    }

    #[test]
    fn givee_catalog_event_ignores_neighboring_games_and_rejects_conflicting_rewards() {
        let html = format!(
            r#"<main class="event-main">
                <aside class="reward-card">
                  <a href="/assets/screenshot.jpg">Screenshot</a>
                  <div class="reward-links"><a href="{SKULL}">Epic Games</a></div>
                </aside>
                <aside class="neighbor-events">
                  <div class="reward-links"><a href="{MAHJONG}">Other game</a></div>
                </aside>
            </main>"#
        );
        assert_eq!(givee_destination(&html).as_deref(), Some(SKULL));
        let conflict = html.replace(
            "Epic Games</a>",
            &format!(r#"Epic Games</a><a href="{MAHJONG}">Other</a>"#),
        );
        assert_eq!(givee_destination(&conflict), None);
        assert_eq!(
            givee_destination(&html.replace("reward-card", "advertisement")),
            None
        );
    }

    #[test]
    fn givee_uses_one_distinct_product_from_the_event_links_only() {
        let html = format!(
            r#"
            <a href="https://store.epicgames.com/p/unrelated">Outside link</a>
            <div id="event"><div class="content-links"><a href="{SKULL}">Link</a>
            <a href="{SKULL}?tracking=1">Same link</a></div></div>"#
        );
        assert_eq!(givee_destination(&html).as_deref(), Some(SKULL));
        let conflicting = html.replace(
            &format!("{SKULL}?tracking=1"),
            "https://store.epicgames.com/p/different-edition",
        );
        assert!(givee_destination(&conflicting).is_none());
        assert!(
            givee_destination(&format!(r#"<a href="{SKULL}">Only an article link</a>"#)).is_none()
        );
        let external = "https://publisher.example/claim";
        assert!(
            givee_destination(&html.replace(&format!("{SKULL}?tracking=1"), external)).is_none()
        );
        let publisher = format!(
            r#"<div id="event"><div class="content-links"><a href="{external}">Claim</a></div></div>"#
        );
        assert_eq!(givee_destination(&publisher).as_deref(), Some(external));
    }

    #[test]
    fn gamer_power_article_uses_the_same_validated_claim_url() {
        for original in [GAMER_POWER_ARTICLE, GAMER_POWER] {
            assert!(requires_link_resolution(original));
            assert_eq!(gamer_power_wrapper(original).unwrap().as_str(), GAMER_POWER);
        }
        assert_eq!(
            gamer_power_wrapper("https://gamerpower.com/game-giveaway#info")
                .unwrap()
                .as_str(),
            "https://gamerpower.com/open/game-giveaway"
        );
        for invalid in [
            "https://www.gamerpower.com/foo",
            "https://www.gamerpower.com/news/game-giveaway",
            "https://www.gamerpower.com/foo%2Fgame-giveaway",
            "http://www.gamerpower.com/game-giveaway",
            "https://www.gamerpower.com/game-giveaway?next=1",
            "https://www.gamerpower.com:8443/game-giveaway",
            "https://name@www.gamerpower.com/game-giveaway",
            "https://www.gamerpower.com.example/game-giveaway",
        ] {
            assert!(gamer_power_wrapper(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn gamer_power_classifies_only_the_first_hop() {
        let wrapper = Url::parse(GAMER_POWER).unwrap();
        let resolve = |target: &str| {
            let url = redirect_url(&wrapper, StatusCode::MOVED_PERMANENTLY, &location(target))?;
            ResolvedLink::from_url(url.as_str())
        };
        assert_eq!(
            resolve(MAHJONG),
            Some(ResolvedLink::Product(MAHJONG.into()))
        );
        assert_eq!(
            resolve("https://publisher.example/claim"),
            Some(ResolvedLink::External)
        );
        assert!(redirect_url(&wrapper, StatusCode::OK, &location(SKULL)).is_none());
        for invalid in [
            "/login",
            GIVEE,
            GAMER_POWER,
            "https://store.epicgames.com/free-games",
            "https://www.epicgames.com/login",
            "https://store.epicgames.com/p/untrusted/path",
            "http://store.epicgames.com/p/game",
            "https://user@publisher.example/claim",
            "https://publisher.example:8443/claim",
            "https://127.0.0.1/claim",
        ] {
            assert!(resolve(invalid).is_none(), "{invalid}");
        }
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
        mapped_restrictions(
            &serde_json::json!({"offerId": "deluxe", "offer": body}),
            "game-deluxe",
        )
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
}
