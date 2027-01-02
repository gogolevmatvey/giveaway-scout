use std::collections::HashSet;

use scraper::{Html, Selector};
use url::Url;

use crate::campaign_identity::givee_event_id;
use crate::models::{GameStore, GiveawayItem, GiveawayKind, GiveawaySource};

use super::{SourceParseError, item_url, normalize_text};

pub const GIVEE_CLUB_FEED_URL: &str = "https://givee.club/ru";

pub fn parse_givee_club(html: &str) -> Result<Vec<GiveawayItem>, SourceParseError> {
    let document = Html::parse_document(html);
    // The featured carousel and its navigation repeat links from the catalog.
    let card_selector = selector(".giveaway-card, .event-card");
    let title_selector = selector(".card-game-name, .event-title");
    let raffle_selector =
        selector(".event-mark use[href$='#gv-raffle'], .event-type-icon[class*='raffle' i]");
    let details_selector = selector(".event-mark-copy, .event-type-label");
    // Key giveaways have only the platform icon, not a store badge. Icons in
    // requirements (e.g. a Steam task for a GOG key) don't identify the store.
    let epic_selector = platform_selector("epicgames");
    let steam_selector = platform_selector("steam");
    let gog_selector = platform_selector("gog");
    let base_url = Url::parse(GIVEE_CLUB_FEED_URL).expect("Givee Club feed URL is valid");
    let mut items = Vec::new();
    let mut seen = HashSet::new();

    for card in document.select(&card_selector) {
        let relative_url = card
            .value()
            .attr("href")
            .filter(|href| !href.trim().is_empty())
            .ok_or(SourceParseError::IncompleteCard {
                feed: "Givee Club",
                field: "link",
            })?;
        let title = card
            .select(&title_selector)
            .next()
            .and_then(|element| normalize_text(element.text()))
            .ok_or(SourceParseError::IncompleteCard {
                feed: "Givee Club",
                field: "title",
            })?;
        let url = item_url(&base_url, relative_url, "Givee Club")?;
        let id = givee_event_id(&url).ok_or_else(|| SourceParseError::InvalidData {
            feed: "Givee Club",
            message: "expected a Givee Club event link".to_owned(),
        })?;
        if !seen.insert(id) {
            continue;
        }
        let is_raffle = card.value().classes().any(|name| name == "card-raffle")
            || card.select(&raffle_selector).next().is_some();

        items.push(GiveawayItem {
            source: GiveawaySource::GiveeClub,
            mobile_platforms: Default::default(),
            is_dlc: false,
            // Keep the tracking key used before the site added /ru/ to hrefs.
            source_id: format!("event/{id}"),
            store: if card.select(&epic_selector).next().is_some() {
                GameStore::EpicGames
            } else if card.select(&steam_selector).next().is_some() {
                GameStore::Steam
            } else if card.select(&gog_selector).next().is_some() {
                GameStore::Gog
            } else {
                GameStore::Unknown
            },
            title,
            url: url.to_string(),
            kind: if is_raffle {
                GiveawayKind::Raffle
            } else {
                GiveawayKind::Giveaway
            },
            details: card
                .select(&details_selector)
                .next()
                .and_then(|element| normalize_text(element.text())),
        });
    }

    if items.is_empty() {
        return Err(SourceParseError::UnrecognizedFeed { feed: "Givee Club" });
    }
    Ok(items)
}

fn platform_selector(platform: &str) -> Selector {
    selector(&format!(
        ".card-header-line .gv-icon-platforms use[href$='#gv-{platform}'], \
         .store-badge.store-{platform}, .event-platform-{platform}"
    ))
}

fn selector(value: &str) -> Selector {
    Selector::parse(value).expect("hard-coded selector should be valid")
}
