//! Fanatical renders its live giveaway block after the initial HTML response.
//! Only a confirmed offer on the exact product page can supply a deadline.
#[cfg(windows)]
mod webview;

#[cfg(any(windows, test))]
use giveaway_scout_core::GiveawayItem;
#[cfg(any(windows, test))]
use std::collections::{HashSet, VecDeque};
#[cfg(any(windows, test))]
use time::{
    OffsetDateTime, PrimitiveDateTime, format_description, format_description::well_known::Rfc3339,
};
#[cfg(any(windows, test))]
use tokio::time::{Duration, Instant, timeout_at};

#[cfg(any(windows, test))]
const OFFER_SCRIPT: &str = include_str!("fanatical_page/offer.js");

#[cfg(windows)]
pub(crate) async fn lookup(slug: &str) -> Option<String> {
    let url = format!("https://www.fanatical.com/en/game/{slug}");
    if giveaway_scout_core::fanatical_game_slug(&url).as_deref() != Some(slug) {
        return None;
    }
    // Keep redirect checks on their own budget, including the browser queue.
    let deadline = Instant::now() + Duration::from_secs(18);
    let raw = webview::read(url, OFFER_SCRIPT.into(), deadline)
        .await
        .ok()?;
    parse_offer(&raw, OffsetDateTime::now_utc())
}

#[cfg(not(windows))]
pub(crate) async fn lookup(_slug: &str) -> Option<String> {
    None
}

#[cfg(any(windows, test))]
fn parse_offer(raw: &str, now: OffsetDateTime) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Offer {
        steam: bool,
        text: String,
    }

    if raw.len() > 64 * 1024 {
        return None;
    }
    let offer: Offer = serde_json::from_str(raw).ok()?;
    if !offer.steam {
        return None;
    }
    let text = offer
        .text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    // "or until sold out" is printed on the active promotion too.
    if text.contains("this giveaway has ended")
        || text.contains("this giveaway is sold out")
        || text.contains("all keys have been claimed")
        || text.contains("all keys have been redeemed")
        || text.contains("we have run out of keys")
    {
        return Some("sold_out".into());
    }
    let (price, claim) = text.split_once("complete a few quick steps to claim this game")?;
    if !price.ends_with("-100% ") || claim.matches("this deal ends ").count() != 1 {
        return None;
    }
    let (_, deadline) = claim.split_once("this deal ends ")?;
    let (date, rest) = deadline.split_once(' ')?;
    let (clock, rest) = rest.split_once(' ')?;
    let zone = rest.split_whitespace().next()?.trim_end_matches('.');
    let stamp = format!("{date} {clock}");
    let offset = match zone {
        "utc" | "gmt" => time::UtcOffset::UTC,
        _ => {
            let suffix = zone
                .strip_prefix("gmt")
                .or_else(|| zone.strip_prefix("utc"))?;
            let sign = match suffix.as_bytes().first()? {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let (h, m) = suffix[1..].split_once(':').unwrap_or((&suffix[1..], "00"));
            if h.is_empty()
                || h.len() > 2
                || m.len() != 2
                || !h.bytes().chain(m.bytes()).all(|b| b.is_ascii_digit())
            {
                return None;
            }
            let minutes = h.parse::<i32>().ok()? * 60 + m.parse::<i32>().ok()?;
            if m.parse::<i32>().ok()? >= 60 || minutes > 14 * 60 {
                return None;
            }
            time::UtcOffset::from_whole_seconds(sign * minutes * 60).ok()?
        }
    };
    let format =
        format_description::parse_borrowed::<2>("[day]/[month]/[year] [hour]:[minute]").ok()?;
    let end = PrimitiveDateTime::parse(&stamp, &format)
        .ok()?
        .assume_offset(offset)
        .to_offset(time::UtcOffset::UTC);
    if end <= now {
        return Some("sold_out".into());
    }
    end.format(&Rfc3339).ok()
}

#[cfg(not(windows))]
pub async fn check() -> Result<Vec<giveaway_scout_core::GiveawayItem>, String> {
    Err("Fanatical requires Windows WebView2".into())
}

#[cfg(any(windows, test))]
fn candidates(raw: &str, expected_order: &str) -> Result<Vec<String>, String> {
    #[derive(serde::Deserialize)]
    struct Catalogue {
        status: String,
        order: String,
        games: usize,
        free: Vec<String>,
    }
    let catalogue: Catalogue =
        serde_json::from_str(raw).map_err(|_| "Invalid Fanatical catalogue")?;
    if catalogue.status != "loaded"
        || catalogue.games < 12
        || catalogue.order != expected_order
        || catalogue.free.len() > catalogue.games
        || catalogue.free.len() > 12
    {
        return Err("Missing or incomplete sorted Fanatical catalogue".into());
    }
    for slug in &catalogue.free {
        let url = format!("https://www.fanatical.com/en/game/{slug}");
        if slug.len() > 256 || giveaway_scout_core::fanatical_game_slug(&url).as_ref() != Some(slug)
        {
            return Err("Invalid Fanatical game URL".into());
        }
    }
    Ok(catalogue.free)
}

#[cfg(any(windows, test))]
#[derive(Debug)]
enum ReadFailure {
    Temporary,
    Permanent,
    OutOfTime,
}

#[cfg(windows)]
pub async fn check() -> Result<Vec<GiveawayItem>, String> {
    // Leave time to return verified items before the runtime's 90 s limit.
    let deadline = Instant::now() + Duration::from_secs(88);
    discover(deadline, |url, script, end| async move {
        webview::read(url, script, end).await.map_err(|error| {
            if error.is_transient() {
                ReadFailure::Temporary
            } else {
                ReadFailure::Permanent
            }
        })
    })
    .await
}

#[cfg(any(windows, test))]
async fn discover<F>(
    deadline: Instant,
    mut read: impl FnMut(String, String, Instant) -> F,
) -> Result<Vec<GiveawayItem>, String>
where
    F: Future<Output = Result<String, ReadFailure>>,
{
    let mut fetch = async |url, script| {
        if Instant::now() >= deadline {
            return Err(ReadFailure::OutOfTime);
        }
        timeout_at(deadline, read(url, script, deadline))
            .await
            .unwrap_or(Err(ReadFailure::OutOfTime))
    };
    let mut seen = HashSet::new();
    let mut products = Vec::new();
    let mut failure = None;
    for order in ["Top Discount", "Price: Low to High"] {
        let script = include_str!("fanatical_page/catalog.js").replace("__ORDER__", order);
        let result = fetch("https://www.fanatical.com/en/all-games".into(), script)
            .await
            .map_err(|_| "Fanatical catalogue unavailable".to_owned())
            .and_then(|raw| candidates(&raw, order));
        match result {
            Ok(slugs) => {
                log::debug!("Fanatical order={order} candidates={}", slugs.len());
                for slug in slugs {
                    if seen.insert(slug.clone()) {
                        products.push((slug, None));
                    }
                }
            }
            Err(message) => {
                log::debug!("Fanatical order={order} error={message}");
                failure = Some(message);
            }
        }
    }

    // Keep catalogue order even if a product succeeds only on its second try.
    // All first attempts precede retries, including candidates from the other sort.
    let mut queue: VecDeque<_> = (0..products.len()).map(|index| (index, false)).collect();
    while let Some((index, retry)) = queue.pop_front() {
        let (slug, page) = &mut products[index];
        let url = format!("https://www.fanatical.com/en/game/{slug}");
        match fetch(url, OFFER_SCRIPT.into()).await {
            Ok(raw) => *page = Some(raw),
            Err(ReadFailure::Temporary) if !retry => {
                log::debug!("Fanatical temporarily unavailable product queued for retry");
                queue.push_back((index, true));
            }
            Err(ReadFailure::OutOfTime) => {
                failure = Some("Fanatical product verification timed out".into());
                break;
            }
            Err(_) => {
                failure = Some("Fanatical offer unavailable".into());
            }
        }
    }

    // Use the time at the end of the scan so a promotion that ended during
    // another product's retry cannot invalidate the whole batch in storage.
    let now = OffsetDateTime::now_utc();
    let mut items = Vec::new();
    for (slug, page) in products {
        let Some(raw) = page else { continue };
        match product(&slug, &raw, now) {
            Ok(Some(item)) => items.push(item),
            Ok(None) => (),
            Err(message) => failure = Some(message),
        }
    }
    log::debug!("Fanatical products={} verified={}", seen.len(), items.len());
    // Report partial success only when we can return a confirmed giveaway.
    // An inconclusive empty scan must never initialize the silent baseline.
    if let Some(message) = failure {
        if items.is_empty() {
            return Err(message);
        }
        log::warn!("Fanatical: incomplete scan: {message}");
    }
    Ok(items)
}

#[cfg(any(windows, test))]
fn product(slug: &str, raw: &str, now: OffsetDateTime) -> Result<Option<GiveawayItem>, String> {
    let data: serde_json::Value =
        serde_json::from_str(raw).map_err(|_| "Invalid Fanatical game page")?;
    if data["unrelated"] == true {
        return Ok(None);
    }
    let end = parse_offer(raw, now).ok_or("Could not verify Fanatical giveaway")?;
    if end == "sold_out" {
        return Ok(None);
    }
    let title = data["title"]
        .as_str()
        .ok_or("Missing Fanatical game title")?;
    giveaway_scout_core::sources::fanatical_giveaway(slug, title, &end, now)
        .map_err(|_| "Invalid Fanatical giveaway".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFFER: &str = "£0.00 £5.59 -100%\n Complete a few quick steps to claim this game\nSubscribe to our Email Newsletter\nThis deal ends 15/12/2026 14:00 UTC or until sold out.";

    fn parse(text: &str, steam: bool) -> Option<String> {
        let raw = serde_json::json!({"steam":steam, "text":text}).to_string();
        let now = OffsetDateTime::parse("2026-12-14T15:02:05Z", &Rfc3339).unwrap();
        parse_offer(&raw, now)
    }

    #[test]
    fn only_a_loaded_sorted_catalogue_can_report_no_giveaways() {
        let order = "Price: Low to High";
        let valid = r#"{"status":"loaded","order":"Price: Low to High","games":50,"free":["letter-quest"]}"#;
        assert_eq!(candidates(valid, order).unwrap(), ["letter-quest"]);
        assert!(candidates(valid, "Top Discount").is_err());
        assert!(
            candidates(&valid.replace("\"letter-quest\"", ""), order)
                .unwrap()
                .is_empty()
        );
        for invalid in [
            valid.replace("50", "0"),
            valid.replace("50", "11"),
            valid.replace("loaded", "unknown"),
            valid.replace("Low to High", "High to Low"),
            valid.replace("letter-quest", "example.com/other"),
        ] {
            assert!(candidates(&invalid, order).is_err());
        }
    }

    fn catalogue(order: &str, free: &[&str]) -> String {
        serde_json::json!({"status":"loaded", "order":order, "games":50, "free":free}).to_string()
    }

    fn active() -> String {
        serde_json::json!({
            "title": "Breathedge", "steam": true, "text": OFFER.replace("2026", "2099")
        })
        .to_string()
    }

    async fn scan(
        pages: impl IntoIterator<Item = (&'static str, Result<String, ReadFailure>)>,
    ) -> Result<Vec<GiveawayItem>, String> {
        let mut pages = pages.into_iter();
        let deadline = Instant::now() + Duration::from_secs(88);
        let result = discover(deadline, |url, script, limit| {
            assert_eq!(limit, deadline);
            let (page, response) = pages.next().expect("unexpected page request");
            if matches!(page, "Top Discount" | "Price: Low to High") {
                assert_eq!(url, "https://www.fanatical.com/en/all-games");
                assert!(script.contains(page));
            } else {
                assert_eq!(url, format!("https://www.fanatical.com/en/game/{page}"));
                assert_eq!(script, OFFER_SCRIPT);
            }
            std::future::ready(response)
        })
        .await;
        assert!(pages.next().is_none(), "skipped expected page");
        result
    }

    #[tokio::test]
    async fn unique_products_from_both_sorts_precede_a_single_temporary_retry() {
        let first = catalogue("Top Discount", &["slow", "breathedge", "slow"]);
        let second = catalogue("Price: Low to High", &["breathedge", "paid"]);
        let items = scan([
            ("Top Discount", Ok(first)),
            ("Price: Low to High", Ok(second)),
            ("slow", Err(ReadFailure::Temporary)),
            ("breathedge", Ok(active())),
            ("paid", Ok(r#"{"unrelated":true}"#.into())),
            ("slow", Err(ReadFailure::Temporary)),
        ])
        .await
        .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].source_id, "breathedge:2099-12-15T14:00:00Z");
    }

    #[tokio::test]
    async fn successful_retry_preserves_distinct_products_and_catalogue_priority() {
        let first = catalogue("Top Discount", &["first", "breathedge"]);
        let second = catalogue("Price: Low to High", &["breathedge", "first"]);
        let items = scan([
            ("Top Discount", Ok(first)),
            ("Price: Low to High", Ok(second)),
            ("first", Err(ReadFailure::Temporary)),
            ("breathedge", Ok(active())),
            ("first", Ok(active())),
        ])
        .await
        .unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].source_id, "first:2099-12-15T14:00:00Z");
        assert_eq!(items[1].source_id, "breathedge:2099-12-15T14:00:00Z");
    }

    #[tokio::test]
    async fn only_fully_verified_negative_results_initialize_an_empty_baseline() {
        let first = catalogue("Top Discount", &["sold-out", "paid"]);
        let second = catalogue("Price: Low to High", &["paid"]);
        let items = scan([
            ("Top Discount", Ok(first)),
            ("Price: Low to High", Ok(second)),
            ("sold-out", Err(ReadFailure::Temporary)),
            ("paid", Ok(r#"{"unrelated":true}"#.into())),
            (
                "sold-out",
                Ok(r#"{"steam":true,"text":"All keys have been claimed!"}"#.into()),
            ),
        ])
        .await
        .unwrap();
        assert!(items.is_empty());

        for error in [Err(ReadFailure::Permanent), Ok("{}".into())] {
            let result = scan([
                ("Top Discount", Ok(catalogue("Top Discount", &["unknown"]))),
                (
                    "Price: Low to High",
                    Ok(catalogue("Price: Low to High", &[])),
                ),
                ("unknown", error),
            ])
            .await;
            assert!(result.is_err());
        }
    }

    #[tokio::test]
    async fn an_incomplete_sort_or_exhausted_budget_keeps_only_confirmed_products() {
        let empty = scan([
            ("Top Discount", Err(ReadFailure::Temporary)),
            (
                "Price: Low to High",
                Ok(catalogue("Price: Low to High", &[])),
            ),
        ])
        .await;
        assert!(empty.is_err());
        let second = catalogue("Price: Low to High", &["breathedge", "slow", "unread"]);
        let items = scan([
            ("Top Discount", Err(ReadFailure::Temporary)),
            ("Price: Low to High", Ok(second)),
            ("breathedge", Ok(active())),
            ("slow", Err(ReadFailure::OutOfTime)),
        ])
        .await
        .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Breathedge");
    }

    #[tokio::test]
    async fn expired_budget_starts_no_browser() {
        let mut calls = 0;
        let result = discover(Instant::now(), |_, _, _| {
            calls += 1;
            std::future::ready(Err(ReadFailure::Temporary))
        })
        .await;
        assert!(result.is_err());
        assert_eq!(calls, 0);
    }

    #[test]
    fn reads_only_the_live_steam_claim_deadline_in_utc() {
        assert_eq!(parse(OFFER, true).as_deref(), Some("2026-12-15T14:00:00Z"));
        assert_eq!(parse(OFFER, false), None);
        for local in ["17:00 GMT+3", "09:00 GMT-5", "19:30 GMT+05:30"] {
            assert_eq!(
                parse(&OFFER.replace("14:00 UTC", local), true),
                parse(OFFER, true)
            );
        }
        for bad in ["GMT+25", "GMT+3:70", "UTC+", "GMT+0:3"] {
            assert_eq!(parse(&OFFER.replace("UTC", bad), true), None);
        }
        for (original, replacement) in [
            ("-100%", "-90%"),
            (" UTC ", " PST "),
            ("15/12", "31/11"),
            ("claim this game", "receive a gift with purchase"),
        ] {
            assert_eq!(parse(&OFFER.replace(original, replacement), true), None);
        }
        assert_eq!(parse(&format!("{OFFER} {OFFER}"), true), None);
        assert_eq!(parse(&"x".repeat(65536), true), None);
    }

    #[test]
    fn distinguishes_a_sold_out_offer_from_a_conditional_warning() {
        // The confirmed SOLD OUT notice on Breathedge can precede its deadline.
        let ended = r#"{"steam":true,"title":"Breathedge","text":"This giveaway is sold out"}"#;
        let now = OffsetDateTime::parse("2026-12-19T10:00:00Z", &Rfc3339).unwrap();
        assert_eq!(parse_offer(ended, now).as_deref(), Some("sold_out"));
        assert_eq!(product("breathedge", ended, now).unwrap(), None);
        assert_eq!(
            parse("All keys have been claimed!", true).as_deref(),
            Some("sold_out")
        );
        assert_eq!(
            parse(&OFFER.replace("15/12", "13/12"), true).as_deref(),
            Some("sold_out")
        );
        assert_eq!(parse("Other games sold out", true), None);
    }
}
