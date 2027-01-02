//! Public GOG promotion evidence. Never visit a claim or redemption URL.
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use giveaway_scout_core::campaign_identity::gog_store_product_slug;
pub(crate) use giveaway_scout_core::storage::GogOffer;
use reqwest::{Client, Url};
use scraper::{Html, Selector};
use serde_json::Value;
use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};
use tokio::sync::Mutex;

use crate::epic_regions::{
    RegionFuture, givee_reward_links, lookup_client, read_bounded, source_destination,
};

const HOME: &str = "https://www.gog.com/en";
const MAX_HOME_BYTES: usize = 3 * 1024 * 1024;
const CACHE_TTL: Duration = Duration::from_secs(300);
const UNAVAILABLE_TTL: Duration = Duration::from_secs(60);

pub(crate) trait GogLookup: Send + Sync {
    /// A canonical product slug, an empty string for a separate redemption
    /// (e.g. keys on a publisher site), or None for an inconclusive lookup.
    fn resolve<'a>(&'a self, original: &'a str) -> RegionFuture<'a, String>;
    fn active(&self) -> RegionFuture<'_, GogOffer>;
}

struct PublicGog {
    client: Option<Client>,
    cached: Mutex<Option<(Instant, Option<GogOffer>)>>,
}

pub(crate) fn production_gog_lookup() -> Arc<dyn GogLookup> {
    let client = lookup_client();
    if let Err(error) = &client {
        log::warn!("GOG lookup client unavailable: {error}");
    }
    Arc::new(PublicGog {
        client: client.ok(),
        cached: Mutex::new(None),
    })
}

impl GogLookup for PublicGog {
    fn resolve<'a>(&'a self, original: &'a str) -> RegionFuture<'a, String> {
        Box::pin(async move {
            if let Some(slug) = gog_store_product_slug(original) {
                return Some(slug);
            }
            source_destination(
                self.client.as_ref()?,
                original,
                gamer_power_link,
                givee_event,
            )
            .await
        })
    }

    fn active(&self) -> RegionFuture<'_, GogOffer> {
        Box::pin(async move {
            // Feed checks and history repairs share a single home page request.
            let mut cached = self.cached.lock().await;
            if let Some((at, offer)) = cached.as_ref() {
                match offer {
                    None if at.elapsed() < UNAVAILABLE_TTL => return None,
                    Some(current)
                        if at.elapsed() < CACHE_TTL
                            && OffsetDateTime::parse(&current.expires_at_utc, &Rfc3339)
                                .is_ok_and(|end| end > OffsetDateTime::now_utc()) =>
                    {
                        return Some(current.clone());
                    }
                    _ => {}
                }
            }
            let offer = fetch_home(self.client.as_ref()?).await;
            *cached = Some((Instant::now(), offer.clone()));
            offer
        })
    }
}

async fn fetch_home(client: &Client) -> Option<GogOffer> {
    let response = client.get(HOME).send().await.ok()?;
    let body = read_bounded(response, MAX_HOME_BYTES).await?;
    parse_home(std::str::from_utf8(&body).ok()?, OffsetDateTime::now_utc())
}

fn gamer_power_link(href: &str) -> Option<String> {
    if let Some(slug) = gog_store_product_slug(href) {
        return Some(slug);
    }
    let url = Url::parse(href).ok()?;
    if separate_redemption(&url) {
        return Some(String::new());
    }
    None
}

fn separate_redemption(url: &Url) -> bool {
    let Some(domain) = url.domain() else {
        return false;
    };
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return false;
    }
    if matches!(domain, "gog.com" | "www.gog.com") {
        return url
            .path_segments()
            .is_some_and(|mut path| path.any(|part| part == "redeem"));
    }
    domain.contains('.')
        && !["gog.com", "gamerpower.com", "givee.club"]
            .iter()
            .any(|host| {
                domain == *host || domain.strip_suffix(*host).is_some_and(|s| s.ends_with('.'))
            })
}

fn givee_event(html: &str) -> Option<String> {
    // The product in the reward column can also be advertised by an
    // independent key distribution. Inspect the event instructions separately.
    let doc = Html::parse_document(html);
    let links = givee_reward_links();
    let mut product = None;
    for anchor in doc.select(&links) {
        let slug = gog_store_product_slug(anchor.value().attr("href")?)?;
        if product.as_ref().is_some_and(|first| first != &slug) {
            return None;
        }
        product = Some(slug);
    }
    let product = product?;
    let instructions = Selector::parse(
        "#event .event-description a[href], main.event-main .task-workspace .external-instructions a[href]",
    ).unwrap();
    // Archived direct-to-library events lose their action link. Only accept
    // the dedicated GOG library instructions on an explicitly ended event;
    // a product link or a generic GOG badge alone is not redemption evidence.
    let mut links = doc.select(&instructions).peekable();
    if links.peek().is_none() {
        return archived_gog_library(&doc).then_some(product);
    }
    let mut direct = false;
    let mut separate = false;
    for anchor in links {
        let href = anchor.value().attr("href")?.trim();
        if href.starts_with('#') {
            continue;
        }
        if let Some(slug) = gog_store_product_slug(href) {
            if slug != product {
                return None;
            }
            direct = true;
            continue;
        }
        let url = Url::parse(href).ok()?;
        if separate_redemption(&url) {
            separate = true;
        } else if url.scheme() == "https"
            && matches!(url.host_str(), Some("www.gog.com" | "gog.com"))
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
        {
            let path = url.path().trim_matches('/');
            let home = path.is_empty()
                || (path.len() == 2 && path.bytes().all(|b| b.is_ascii_alphabetic()));
            direct |= (home && url.fragment() == Some("giveaway")) || path == "giveaway/claim";
        } else {
            return None;
        }
    }
    match (direct, separate) {
        (true, false) => Some(product),
        (false, true) => Some(String::new()),
        _ => None,
    }
}

fn archived_gog_library(doc: &Html) -> bool {
    let guide = Selector::parse(
        "main.event-main .event-ended-note[data-event-status]:not([hidden]) ~ .event-layout \
         .task-workspace .external-instructions .instruction-image \
         img[src^='https://givee.club/assets/user/images/howto/gog/giveaway-library/']",
    )
    .unwrap();
    doc.select(&guide).next().is_some()
}

fn one<T>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

fn parse_home(html: &str, now: OffsetDateTime) -> Option<GogOffer> {
    let doc = Html::parse_document(html);
    let banner = one(doc.select(&Selector::parse("#giveaway[data-sid]").unwrap()))?;
    let sid = banner.value().attr("data-sid")?;
    if sid.is_empty() || !sid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return None;
    }
    let product_link =
        one(banner.select(&Selector::parse("a.giveaway__overlay-link[href]").unwrap()))?;
    let slug = gog_store_product_slug(product_link.value().attr("href")?)?;
    let script = one(doc.select(&Selector::parse("script#gogcom-store-state").unwrap()))?;
    let state: Value = serde_json::from_str(&script.text().collect::<String>()).ok()?;

    // Link the visible promotion to its own page and locale, not a random
    // product or discount with a matching slug somewhere in the store state.
    let object = state.as_object()?;
    let (page_key, _) = one(object.iter().filter(|(key, value)| {
        key.split('?').next().is_some_and(|path| {
            path.strip_prefix("sections.gog/v1/pages/")
                .is_some_and(|id| !id.is_empty() && !id.contains('/'))
        }) && value["status"] == 200
            && value["body"]["sections"]
                .as_array()
                .is_some_and(|sections| {
                    sections.iter().any(|section| {
                        section["sectionId"] == sid
                            && section["sectionType"] == "GIVEAWAY_SECTION"
                            && section["hideOnLoad"] != true
                    })
                })
    }))?;
    let (path, params) = page_key.split_at(page_key.find('?').unwrap_or(page_key.len()));
    let details = object.get(&format!("{path}/sections/{sid}{params}"))?;
    if details["status"] != 200 {
        return None;
    }
    let properties = &details["body"]["properties"];
    let product = &properties["product"];
    if product["productType"] != "game" || !product["slug"].as_str()?.eq_ignore_ascii_case(&slug) {
        return None;
    }
    let id = &product["id"];
    let product_id = id.as_u64().or_else(|| id.as_str()?.parse::<u64>().ok())?;
    let end = OffsetDateTime::parse(properties["endDate"].as_str()?, &Rfc3339).ok()?;
    if product_id == 0 || end <= now {
        return None;
    }
    Some(GogOffer {
        slug,
        product_id: product_id.to_string(),
        expires_at_utc: end.to_offset(UtcOffset::UTC).format(&Rfc3339).ok()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const PRODUCT: &str = "https://www.gog.com/en/game/memoria";
    const GIVEE: &str = r##"<div id="event">
        <div class="content-links"><a href="https://www.gog.com/en/game/memoria">Game</a></div>
        <div class="event-description">
            <a href="#event-description-carousel">Next</a>
            <a href="https://www.gog.com/#giveaway">Giveaway</a>
            <a href="https://www.gog.com/giveaway/claim">Extra link</a>
        </div></div>"##;

    #[test]
    fn only_a_gog_product_redirect_establishes_a_game() {
        for link in [
            PRODUCT,
            "https://gog.com/game/memoria/",
            "https://www.gog.com/de/game/MEMORIA/?ref=tracking#game",
        ] {
            assert_eq!(gamer_power_link(link).as_deref(), Some("memoria"));
        }
        for link in [
            "https://www.gog.com/#giveaway",
            "https://www.gog.com/giveaway/claim",
            "https://www.gamerpower.com/open/memoria-gog-giveaway",
            "https://user@www.gog.com/game/memoria",
            "https://gog.com:8443/game/memoria",
            "http://www.gog.com/game/memoria",
            "https://gog.com/game/memoria/edition",
            "https://127.0.0.1/game/memoria",
        ] {
            assert_eq!(gamer_power_link(link), None, "{link}");
        }
        for link in [
            "https://publisher.example/keys",
            "https://www.gog.com/redeem",
        ] {
            assert_eq!(gamer_power_link(link).as_deref(), Some(""));
        }
    }

    #[test]
    fn givee_catalog_reward_still_requires_matching_redemption_instructions() {
        let html = format!(
            r#"<main class="event-main">
                <aside class="reward-card">
                  <div class="reward-links"><a href="{PRODUCT}">GOG</a></div>
                </aside>
                <section class="task-workspace">
                  <div class="external-instructions"><li class="external-action">
                    <a class="external-cta" href="https://www.gog.com/game/memoria">Open</a>
                  </li></div>
                </section>
                <aside class="neighbor-events"><a href="https://www.gog.com/game/other">Other</a></aside>
            </main>"#
        );
        assert_eq!(givee_event(&html).as_deref(), Some("memoria"));
        assert_eq!(
            givee_event(&html.replace("game/memoria\">Open", "game/other\">Open")),
            None
        );
        assert_eq!(
            givee_event(&html.replace("external-instructions", "unrelated")),
            None
        );
        let keys = html.replace(
            "https://www.gog.com/game/memoria",
            "https://publisher.example/keys",
        );
        assert_eq!(givee_event(&keys).as_deref(), Some(""));
    }

    #[test]
    fn archived_givee_gog_library_instructions_are_not_a_generic_key_offer() {
        let html = format!(
            r#"<main class="event-main">
                <p class="event-ended-note" data-event-status>Ended</p>
                <div class="event-layout">
                  <aside class="reward-card"><div class="reward-links"><a href="{PRODUCT}">GOG</a></div></aside>
                  <section class="task-workspace"><div class="external-instructions">
                    <span class="instruction-image"><img src="https://givee.club/assets/user/images/howto/gog/giveaway-library/en.gif"></span>
                  </div></section>
                </div>
            </main>"#
        );
        assert_eq!(givee_event(&html).as_deref(), Some("memoria"));
        assert_eq!(
            givee_event(&html.replace("giveaway-library", "redeem")),
            None
        );
        assert_eq!(
            givee_event(&html.replace("data-event-status", "data-event-status hidden")),
            None
        );
        let separate = html.replace(
            "</span>",
            r#"</span><a href="https://publisher.example/keys">Keys</a>"#,
        );
        assert_eq!(givee_event(&separate).as_deref(), Some(""));
    }

    #[test]
    fn givee_requires_one_product_and_its_own_direct_store_instructions() {
        assert_eq!(givee_event(GIVEE).as_deref(), Some("memoria"));
        let extra = r#"<a href="https://gog.com/ru/game/MEMORIA?utm=2">Second</a>"#;
        let duplicate = GIVEE.replace("Game</a>", &format!("Game</a>{extra}"));
        assert_eq!(givee_event(&duplicate).as_deref(), Some("memoria"));
        assert_eq!(
            givee_event(&duplicate.replace("MEMORIA", "memoria_deluxe")),
            None
        );
        assert_eq!(
            givee_event(&GIVEE.replace("event-description", "other")),
            None
        );
        let keys = GIVEE.replace(
            "https://www.gog.com/#giveaway",
            "https://publisher.example/keys",
        );
        assert_eq!(givee_event(&keys), None);
        assert_eq!(
            givee_event(&keys.replace("giveaway/claim", "redeem")).as_deref(),
            Some("")
        );
    }

    fn home() -> String {
        let state = json!({
            "sections.gog/v1/pages/2f?countryCode=IS&locale=en-US&currencyCode=USD": {
                "status": 200, "body": {"sections": [
                    {"sectionId":"5fc1","sectionType":"GIVEAWAY_SECTION","hideOnLoad": false}
                ]}
            },
            "sections.gog/v1/pages/2f/sections/5fc1?countryCode=IS&locale=en-US&currencyCode=USD": {
                "status": 200, "body": {"properties": {
                    "product": {"id":"1207659803","slug":"memoria","productType":"game"},
                    "endDate": "2026-12-28T16:00:59.000+02:00"
                }}
            }
        });
        format!(
            r#"<div id="giveaway" data-sid="5fc1">
                <a class="giveaway__overlay-link" href="{PRODUCT}"></a>
            </div><script id="gogcom-store-state" type="application/json">{state}</script>"#
        )
    }

    #[test]
    fn the_visible_giveaway_and_its_own_section_must_agree_and_be_active() {
        let html = home();
        let end = OffsetDateTime::parse("2026-12-28T14:00:59Z", &Rfc3339).unwrap();
        let now = end - time::Duration::seconds(1);
        let active = parse_home(&html, now).unwrap();
        assert_eq!(active.slug, "memoria");
        assert_eq!(active.product_id, "1207659803");
        assert_eq!(active.expires_at_utc, "2026-12-28T14:00:59Z");
        assert!(parse_home(&html, end).is_none());
        for case in [
            html.replace(PRODUCT, "https://www.gog.com/game/memoria_deluxe"),
            html.replace("sections/5fc1", "sections/5fc2"),
            html.replace("GIVEAWAY_SECTION", "SALE_SECTION"),
            html.replace("1207659803", "0"),
            html.replace("2026-12-28T16:00:59.000+02:00", "2026-12-28T16:00:59"),
            html.replace("\"game\"", "\"dlc\""),
            html.replace("\"hideOnLoad\":false", "\"hideOnLoad\":true"),
            html.replace(":200", ":500"),
            format!("{html}{html}"),
        ] {
            assert!(parse_home(&case, now).is_none(), "{case}");
        }
    }

    #[tokio::test]
    #[ignore = "requires live Givee Club and GamerPower pages for Memoria"]
    async fn live_memoria_links_resolve_to_one_gog_product() {
        let lookup = production_gog_lookup();
        let offer = lookup.active().await;
        eprintln!("Current GOG promotion: {offer:?}");
        if let Some(offer) = offer
            && offer.slug == "memoria"
        {
            assert_eq!(offer.product_id, "1207659803");
        }
        for url in [
            "https://www.gamerpower.com/open/memoria-gog-giveaway",
            "https://givee.club/event/1555",
        ] {
            assert_eq!(
                lookup.resolve(url).await.as_deref(),
                Some("memoria"),
                "{url}"
            );
        }
    }
}
