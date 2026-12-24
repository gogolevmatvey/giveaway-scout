//! Fanatical renders its live giveaway block after the initial HTML response.
//! Only a confirmed offer on the exact product page can supply a deadline.
#[cfg(any(windows, target_os = "linux"))]
use crate::isolated_webview as webview;

use giveaway_scout_core::{GiveawayItem, GiveawaySource, SourceFailure, SourceFailureReason};
#[cfg(any(windows, target_os = "linux", test))]
use std::collections::{HashMap, VecDeque, hash_map::Entry};
#[cfg(any(windows, target_os = "linux", test))]
use time::{
    OffsetDateTime, PrimitiveDateTime, format_description, format_description::well_known::Rfc3339,
};
#[cfg(any(windows, target_os = "linux", test))]
use tokio::time::{Duration, Instant, timeout_at};

#[cfg(any(windows, target_os = "linux", test))]
const OFFER_SCRIPT: &str = include_str!("fanatical_page/offer.js");

#[cfg(any(windows, target_os = "linux"))]
pub(crate) async fn lookup(slug: &str) -> Option<String> {
    let url = format!("https://www.fanatical.com/en/game/{slug}");
    if giveaway_scout_core::fanatical_game_slug(&url).as_deref() != Some(slug)
        || !webview::available()
    {
        return None;
    }
    // Keep redirect checks on their own budget, including the browser queue.
    let deadline = Instant::now() + Duration::from_secs(18);
    let raw = webview::read(url, OFFER_SCRIPT.into(), deadline)
        .await
        .ok()?;
    parse_offer(&raw, OffsetDateTime::now_utc())
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) async fn lookup(_slug: &str) -> Option<String> {
    None
}

#[cfg(any(windows, target_os = "linux", test))]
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

fn failure(reason: SourceFailureReason, message: impl Into<String>) -> SourceFailure {
    SourceFailure {
        source: GiveawaySource::Fanatical,
        message: message.into(),
        reason,
    }
}

// A partial scan can confirm both active and sold-out offers. An empty scan
// with an error must never be treated as a successful silent baseline.
type Scan = (Vec<GiveawayItem>, Option<SourceFailure>, Vec<String>);

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) async fn scan_catalogue() -> Scan {
    (
        Vec::new(),
        Some(failure(
            SourceFailureReason::Unknown,
            "Fanatical is unavailable on this platform",
        )),
        Vec::new(),
    )
}

#[cfg(feature = "fanatical-diagnostics")]
pub async fn check() -> Result<Vec<GiveawayItem>, String> {
    // The VM probe requires two complete scans, including both sort orders.
    let (items, error, _) = scan_catalogue().await;
    match error {
        Some(error) => Err(error.message),
        None => Ok(items),
    }
}

#[cfg(any(windows, target_os = "linux", test))]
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

#[cfg(any(windows, target_os = "linux"))]
pub(crate) async fn scan_catalogue() -> Scan {
    if !webview::available() {
        let reader = if cfg!(windows) {
            "Microsoft Edge WebView2 Runtime"
        } else {
            "giveaway-scout-wpe"
        };
        return (
            Vec::new(),
            Some(failure(
                SourceFailureReason::Unknown,
                format!("Install {reader} to check Fanatical"),
            )),
            Vec::new(),
        );
    }
    // Leave time to return verified items before the runtime's 90 s limit.
    let deadline = Instant::now() + Duration::from_secs(88);
    discover(deadline, |url, script, end| async move {
        webview::read(url, script, end)
            .await
            .map_err(webview::ReadError::reason)
    })
    .await
}

#[cfg(any(windows, target_os = "linux", test))]
fn temporary(reason: &SourceFailureReason) -> bool {
    matches!(
        reason,
        SourceFailureReason::Timeout | SourceFailureReason::Connection
    )
}

#[cfg(any(windows, target_os = "linux", test))]
fn record_failure(current: &mut Option<SourceFailure>, error: SourceFailure) {
    log::debug!("Fanatical scan error={:?} {}", error.reason, error.message);
    // A later malformed product must not cancel the shorter retry interval.
    if current.is_none() || temporary(&error.reason) {
        *current = Some(error);
    }
}

#[cfg(any(windows, target_os = "linux", test))]
async fn discover<F>(deadline: Instant, mut read: impl FnMut(String, String, Instant) -> F) -> Scan
where
    F: Future<Output = Result<String, SourceFailureReason>>,
{
    const ORDERS: [&str; 2] = ["Top Discount", "Price: Low to High"];
    enum Page {
        Catalogue(usize),
        Product(String),
    }

    // Read each sort once and verify known products before retrying a failed
    // sort. New candidates from a retry still receive their own first attempt.
    let mut pending: VecDeque<_> = (0..ORDERS.len()).map(Page::Catalogue).collect();
    let mut retries = VecDeque::new();
    let mut catalogues = [Vec::new(), Vec::new()];
    let mut pages = HashMap::new();
    let mut error = None;
    while let Some((page, retry)) = pending
        .pop_front()
        .map(|page| (page, false))
        .or_else(|| retries.pop_front().map(|page| (page, true)))
    {
        if Instant::now() >= deadline {
            error = Some(failure(
                SourceFailureReason::Timeout,
                "Fanatical scan timed out",
            ));
            break;
        }
        let (url, script, label) = match &page {
            Page::Catalogue(index) => (
                "https://www.fanatical.com/en/all-games".to_owned(),
                include_str!("fanatical_page/catalog.js").replace("__ORDER__", ORDERS[*index]),
                ORDERS[*index],
            ),
            Page::Product(slug) => (
                format!("https://www.fanatical.com/en/game/{slug}"),
                OFFER_SCRIPT.to_owned(),
                "product",
            ),
        };
        let raw = match timeout_at(deadline, read(url, script, deadline)).await {
            Ok(Ok(raw)) => raw,
            Ok(Err(reason)) if !retry && temporary(&reason) => {
                log::debug!("Fanatical page={label} error={reason:?} queued for retry");
                retries.push_back(page);
                continue;
            }
            Ok(Err(reason)) => {
                let message = format!("Fanatical {label} failed: {reason:?}");
                record_failure(&mut error, failure(reason, message));
                continue;
            }
            Err(_) => {
                error = Some(failure(
                    SourceFailureReason::Timeout,
                    "Fanatical scan timed out",
                ));
                break;
            }
        };
        match page {
            Page::Catalogue(index) => match candidates(&raw, label) {
                Ok(slugs) => {
                    log::debug!("Fanatical order={label} candidates={}", slugs.len());
                    for slug in &slugs {
                        if let Entry::Vacant(slot) = pages.entry(slug.clone()) {
                            slot.insert(None);
                            pending.push_back(Page::Product(slug.clone()));
                        }
                    }
                    catalogues[index] = slugs;
                }
                Err(message) => record_failure(
                    &mut error,
                    failure(SourceFailureReason::InvalidFeed, message),
                ),
            },
            Page::Product(slug) => {
                pages.insert(slug, Some(raw));
            }
        }
    }

    // Use the time at the end of the scan so a promotion that ended during
    // another product's retry cannot invalidate the whole batch in storage.
    let now = OffsetDateTime::now_utc();
    let count = pages.len();
    let mut items = Vec::new();
    let mut sold_out = Vec::new();
    for slug in catalogues.into_iter().flatten() {
        let Some(Some(raw)) = pages.remove(&slug) else {
            continue;
        };
        match product(&slug, &raw, now) {
            Ok(Product::Active(item)) => items.push(item),
            Ok(Product::SoldOut) => sold_out.push(slug),
            Ok(Product::Unrelated) => (),
            Err(message) => record_failure(
                &mut error,
                failure(SourceFailureReason::InvalidFeed, message),
            ),
        }
    }
    log::debug!("Fanatical products={count} verified={}", items.len());
    (items, error, sold_out)
}

#[cfg(any(windows, target_os = "linux", test))]
enum Product {
    Active(GiveawayItem),
    SoldOut,
    Unrelated,
}

#[cfg(any(windows, target_os = "linux", test))]
fn product(slug: &str, raw: &str, now: OffsetDateTime) -> Result<Product, String> {
    let data: serde_json::Value =
        serde_json::from_str(raw).map_err(|_| "Invalid Fanatical game page")?;
    if data["unrelated"] == true {
        return Ok(Product::Unrelated);
    }
    let end = parse_offer(raw, now).ok_or("Could not verify Fanatical giveaway")?;
    if end == "sold_out" {
        return Ok(Product::SoldOut);
    }
    let title = data["title"]
        .as_str()
        .ok_or("Missing Fanatical game title")?;
    giveaway_scout_core::sources::fanatical_giveaway(slug, title, &end, now)
        .map(|item| item.map_or(Product::SoldOut, Product::Active))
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
        pages: impl IntoIterator<Item = (&'static str, Result<String, SourceFailureReason>)>,
    ) -> Scan {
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
        let (items, error, _) = scan([
            ("Top Discount", Ok(first)),
            ("Price: Low to High", Ok(second)),
            ("slow", Err(SourceFailureReason::Timeout)),
            ("breathedge", Ok(active())),
            ("paid", Ok(r#"{"unrelated":true}"#.into())),
            ("slow", Err(SourceFailureReason::Timeout)),
        ])
        .await;
        assert_eq!(error.unwrap().reason, SourceFailureReason::Timeout);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].source_id, "breathedge:2099-12-15T14:00:00Z");
    }

    #[tokio::test]
    async fn successful_retry_preserves_distinct_products_and_catalogue_priority() {
        let first = catalogue("Top Discount", &["first", "breathedge"]);
        let second = catalogue("Price: Low to High", &["breathedge", "first"]);
        let (items, error, _) = scan([
            ("Top Discount", Ok(first)),
            ("Price: Low to High", Ok(second)),
            ("first", Err(SourceFailureReason::Connection)),
            ("breathedge", Ok(active())),
            ("first", Ok(active())),
        ])
        .await;
        assert_eq!(error, None);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].source_id, "first:2099-12-15T14:00:00Z");
        assert_eq!(items[1].source_id, "breathedge:2099-12-15T14:00:00Z");
    }

    #[tokio::test]
    async fn only_fully_verified_negative_results_initialize_an_empty_baseline() {
        let first = catalogue("Top Discount", &["sold-out", "paid"]);
        let second = catalogue("Price: Low to High", &["paid"]);
        let (items, error, sold_out) = scan([
            ("Top Discount", Ok(first)),
            ("Price: Low to High", Ok(second)),
            ("sold-out", Err(SourceFailureReason::Timeout)),
            ("paid", Ok(r#"{"unrelated":true}"#.into())),
            (
                "sold-out",
                Ok(r#"{"steam":true,"text":"All keys have been claimed!"}"#.into()),
            ),
        ])
        .await;
        assert_eq!(error, None);
        assert_eq!(sold_out, ["sold-out"]);
        assert!(items.is_empty());

        for (page, expected) in [
            (
                Err(SourceFailureReason::Unknown),
                SourceFailureReason::Unknown,
            ),
            (Ok("{}".into()), SourceFailureReason::InvalidFeed),
        ] {
            let (items, error, sold_out) = scan([
                ("Top Discount", Ok(catalogue("Top Discount", &["unknown"]))),
                (
                    "Price: Low to High",
                    Ok(catalogue("Price: Low to High", &[])),
                ),
                ("unknown", page),
            ])
            .await;
            assert!(items.is_empty() && sold_out.is_empty());
            assert_eq!(error.unwrap().reason, expected);
        }
    }

    #[tokio::test]
    async fn each_sort_has_one_retry_and_new_products_keep_their_own_retry() {
        let top = "Top Discount";
        let low = "Price: Low to High";
        let (items, error, _) = scan([
            (top, Err(SourceFailureReason::Timeout)),
            (low, Err(SourceFailureReason::Connection)),
            (top, Ok(catalogue(top, &["first"]))),
            ("first", Err(SourceFailureReason::Connection)),
            (low, Ok(catalogue(low, &["first", "second"]))),
            ("second", Ok(active())),
            ("first", Ok(active())),
        ])
        .await;
        assert_eq!(error, None);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].source_id, "first:2099-12-15T14:00:00Z");
        assert_eq!(items[1].source_id, "second:2099-12-15T14:00:00Z");
    }

    #[tokio::test]
    async fn retry_only_the_failed_sort_without_duplicate_product_requests() {
        let top = "Top Discount";
        let low = "Price: Low to High";
        let (items, error, _) = scan([
            (top, Err(SourceFailureReason::Timeout)),
            (low, Ok(catalogue(low, &["second"]))),
            ("second", Ok(active())),
            (top, Ok(catalogue(top, &["first", "second"]))),
            ("first", Ok(active())),
        ])
        .await;
        assert_eq!(error, None);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].source_id, "first:2099-12-15T14:00:00Z");
        assert_eq!(items[1].source_id, "second:2099-12-15T14:00:00Z");

        let (items, error, _) = scan([
            (top, Ok(catalogue(top, &[]))),
            (low, Err(SourceFailureReason::Connection)),
            (low, Err(SourceFailureReason::Connection)),
        ])
        .await;
        assert!(items.is_empty());
        let error = error.unwrap();
        assert_eq!(error.source, GiveawaySource::Fanatical);
        assert_eq!(error.reason, SourceFailureReason::Connection);
    }

    #[tokio::test]
    async fn malformed_or_unavailable_catalogue_is_not_retried() {
        let top = "Top Discount";
        let low = "Price: Low to High";
        for (page, expected) in [
            (
                Err(SourceFailureReason::Unknown),
                SourceFailureReason::Unknown,
            ),
            (Ok(catalogue(low, &[])), SourceFailureReason::InvalidFeed),
        ] {
            let (items, error, _) = scan([
                (top, page),
                (low, Ok(catalogue(low, &["breathedge"]))),
                ("breathedge", Ok(active())),
            ])
            .await;
            assert_eq!(items.len(), 1);
            assert_eq!(error.unwrap().reason, expected);
        }
    }

    #[tokio::test]
    async fn repeated_timeout_survives_partial_success_and_invalid_product() {
        let top = "Top Discount";
        let low = "Price: Low to High";
        let (items, error, sold_out) = scan([
            (top, Err(SourceFailureReason::Timeout)),
            (low, Ok(catalogue(low, &["breathedge", "bad", "gone"]))),
            ("breathedge", Ok(active())),
            ("bad", Ok("{}".into())),
            (
                "gone",
                Ok(r#"{"steam":true,"text":"This giveaway has ended"}"#.into()),
            ),
            (top, Err(SourceFailureReason::Timeout)),
        ])
        .await;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Breathedge");
        assert_eq!(error.unwrap().reason, SourceFailureReason::Timeout);
        assert_eq!(sold_out, ["gone"]);
    }

    #[tokio::test]
    async fn exhausted_budget_preserves_confirmed_items_and_stops_before_retries() {
        let deadline = Instant::now() + Duration::from_millis(100);
        let mut calls = 0;
        let (items, error, _) = discover(deadline, |_, _, limit| {
            assert_eq!(limit, deadline);
            calls += 1;
            let call = calls;
            async move {
                match call {
                    1 => Err(SourceFailureReason::Connection),
                    2 => Ok(catalogue(
                        "Price: Low to High",
                        &["breathedge", "slow", "unread"],
                    )),
                    3 => Ok(active()),
                    4 => std::future::pending().await,
                    _ => panic!("a new page started after the global timeout"),
                }
            }
        })
        .await;
        assert_eq!(calls, 4);
        assert_eq!(items.len(), 1);
        assert_eq!(error.unwrap().reason, SourceFailureReason::Timeout);
    }

    #[tokio::test]
    async fn expired_budget_starts_no_browser() {
        let mut calls = 0;
        let (items, error, _) = discover(Instant::now(), |_, _, _| {
            calls += 1;
            std::future::ready(Err(SourceFailureReason::Timeout))
        })
        .await;
        assert!(items.is_empty());
        assert_eq!(error.unwrap().reason, SourceFailureReason::Timeout);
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
        assert!(matches!(
            product("breathedge", ended, now),
            Ok(Product::SoldOut)
        ));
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
