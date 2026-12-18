//! Fanatical renders its live giveaway block after the initial HTML response.
//! Only a confirmed offer on the exact product page can supply a deadline.
#[cfg(windows)]
mod webview;

#[cfg(any(windows, test))]
use time::{
    OffsetDateTime, PrimitiveDateTime, format_description, format_description::well_known::Rfc3339,
};

#[cfg(windows)]
pub(crate) async fn lookup(slug: &str) -> Option<String> {
    let url = format!("https://www.fanatical.com/en/game/{slug}");
    if giveaway_scout_core::fanatical_game_slug(&url).as_deref() != Some(slug) {
        return None;
    }
    let raw = webview::read(url, include_str!("fanatical_page/offer.js").into()).await?;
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
fn candidates(raw: &str) -> Result<Vec<String>, String> {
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
        || catalogue.games == 0
        || !matches!(
            catalogue.order.as_str(),
            "Price: Low to High" | "Top Discount"
        )
        || catalogue.free.len() > catalogue.games
        || catalogue.free.len() > 12
    {
        return Err("Missing or incomplete sorted Fanatical catalogue".into());
    }
    let mut products = catalogue.free;
    products.sort();
    products.dedup();
    for slug in &products {
        let url = format!("https://www.fanatical.com/en/game/{slug}");
        if slug.len() > 256 || giveaway_scout_core::fanatical_game_slug(&url).as_ref() != Some(slug)
        {
            return Err("Invalid Fanatical game URL".into());
        }
    }
    Ok(products)
}

#[cfg(windows)]
pub async fn check() -> Result<Vec<giveaway_scout_core::GiveawayItem>, String> {
    let mut empty = false;
    let mut failure = None;
    // Both public sorts surface 100%-off products on the first page. A
    // timeout or an unexpected layout must not initialize an empty baseline.
    for order in ["Top Discount", "Price: Low to High"] {
        let script = include_str!("fanatical_page/catalog.js").replace("__ORDER__", order);
        if let Some(raw) =
            webview::read("https://www.fanatical.com/en/all-games".into(), script).await
            && let Ok(slugs) = candidates(&raw)
        {
            match verify_products(slugs).await {
                Ok(items) if !items.is_empty() => return Ok(items),
                Ok(_) => empty = true,
                Err(message) => failure = Some(message),
            }
        }
    }
    match (failure, empty) {
        (Some(message), _) => Err(message),
        (_, true) => Ok(Vec::new()),
        _ => Err("Fanatical catalogue unavailable".into()),
    }
}

#[cfg(windows)]
async fn verify_products(
    slugs: Vec<String>,
) -> Result<Vec<giveaway_scout_core::GiveawayItem>, String> {
    let mut items = Vec::new();
    let mut failure = None;
    for slug in slugs {
        match product(&slug).await {
            Ok(Some(item)) => items.push(item),
            Ok(None) => (),
            Err(message) => {
                log::warn!("Fanatical: {message}");
                failure = Some(message);
            }
        }
    }
    // A broken recommendation must not hide a different, verified giveaway.
    // Never mark an inconclusive scan as a successful empty baseline.
    if items.is_empty()
        && let Some(message) = failure
    {
        return Err(message);
    }
    Ok(items)
}

#[cfg(windows)]
async fn product(slug: &str) -> Result<Option<giveaway_scout_core::GiveawayItem>, String> {
    let url = format!("https://www.fanatical.com/en/game/{slug}");
    let script = include_str!("fanatical_page/offer.js");
    let raw = match webview::read(url.clone(), script.into()).await {
        Some(raw) => raw,
        None => webview::read(url, script.into())
            .await
            .ok_or_else(|| format!("Fanatical offer unavailable: {slug}"))?,
    };
    let now = OffsetDateTime::now_utc();
    let data: serde_json::Value =
        serde_json::from_str(&raw).map_err(|_| "Invalid Fanatical game page")?;
    if data["unrelated"] == true {
        return Ok(None);
    }
    let end = parse_offer(&raw, now).ok_or("Could not verify Fanatical giveaway")?;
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
        let valid = r#"{"status":"loaded","order":"Price: Low to High","games":50,"free":["letter-quest"]}"#;
        assert_eq!(candidates(valid).unwrap(), ["letter-quest"]);
        assert!(
            candidates(&valid.replace("\"letter-quest\"", ""))
                .unwrap()
                .is_empty()
        );
        for invalid in [
            valid.replace("50", "0"),
            valid.replace("loaded", "unknown"),
            valid.replace("Low to High", "High to Low"),
            valid.replace("letter-quest", "example.com/other"),
        ] {
            assert!(candidates(&invalid).is_err());
        }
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
