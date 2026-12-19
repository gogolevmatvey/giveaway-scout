use giveaway_scout_core::{
    GameStore, GiveawayKind, GiveawaySource, MobilePlatforms, SourceParseError,
    sources::{GAMER_POWER_FEED_URL, parse_gamer_power},
};
use serde_json::{Value, json};

fn offer(id: u64, title: &str, platforms: &str) -> Value {
    let url = format!("https://www.gamerpower.com/open/offer-{id}");
    json!({
        "id": id,
        "type": "Game",
        "status": "Active",
        "title": title,
        "platforms": platforms,
        "open_giveaway_url": url,
        "open_giveaway": url,
        "gamerpower_url": format!("https://www.gamerpower.com/offer-{id}-giveaway"),
        "published_date": "2026-11-27 06:19:05",
        "end_date": "N/A",
    })
}

#[test]
fn extracts_active_pc_store_games_with_stable_ids_and_claim_wrappers() {
    assert_eq!(
        GAMER_POWER_FEED_URL,
        "https://www.gamerpower.com/api/giveaways?type=game"
    );
    let mut steam = offer(
        3859,
        "Vertical Drop Heroes HD Steam Key Giveaway",
        "PC, Steam",
    );
    let steam_url = "https://www.gamerpower.com/open/vertical-drop-heroes-hd-steam-key-giveaway";
    steam["open_giveaway_url"] = json!(steam_url);
    steam["open_giveaway"] = json!(steam_url);
    steam["description"] = json!("Claim your free key via Fanatical.");
    let mut epic = offer(
        3857,
        "Bread and Fred (Epic Games) Giveaway",
        "PC, Epic Games Store",
    );
    epic.as_object_mut().unwrap().remove("open_giveaway_url");
    let mut gog = offer(1312, "  A GOG   Game ", "PC, GOG");
    gog["open_giveaway"] = json!("https://gamerpower.com/open/offer-1312#details");
    let items = parse_gamer_power(&json!([steam, epic, gog]).to_string()).unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0].source, GiveawaySource::GamerPower);
    assert_eq!(items[0].tracking_key(), "GamerPower:3859");
    assert_eq!(items[0].url, steam_url);
    assert_eq!(items[0].title, "Vertical Drop Heroes HD Steam Key Giveaway");
    assert_eq!(
        items[0].details.as_deref(),
        Some("Claim your free key via Fanatical.")
    );
    assert!(items.iter().all(|item| item.kind == GiveawayKind::Giveaway));
    assert_eq!(
        items.iter().map(|item| item.store).collect::<Vec<_>>(),
        [GameStore::Steam, GameStore::EpicGames, GameStore::Gog]
    );
    assert_eq!(items[1].url, "https://www.gamerpower.com/open/offer-3857");
    assert_eq!(items[2].url, "https://www.gamerpower.com/open/offer-1312");
    assert_eq!(items[2].title, "A GOG Game");
}

#[test]
fn skips_loot_beta_expired_adult_and_unsupported_platform_offers() {
    let mut dlc = offer(1, "Expansion", "PC, Steam");
    dlc["type"] = json!("DLC");
    let mut early = offer(2, "New Game", "Steam");
    early["type"] = json!("Early Access");
    let mut expired = offer(3, "Once Available", "PC, Steam");
    expired["status"] = json!("Expired");
    let mut adult = offer(4, "Night Story", "GOG");
    adult["description"] = json!("Contains 18+ adult content.");
    let rows = json!([
        dlc,
        early,
        expired,
        adult,
        offer(5, "Paid Quest", "Steam, Epic Games Store"),
        offer(6, "Mobile Game", "AndroidTV, iOSTest"),
        offer(7, "VR Game", "VR"),
        offer(8, "DRM-Free Game", "PC, DRM-Free"),
        offer(9, "Test Realm Play-Test", "Steam"),
        offer(10, "Rental: Free Weekend", "Steam"),
        offer(11, "Some Game Raffle", "Steam"),
        offer(12, "Not Actually A Store", "Steampunk Network"),
    ]);
    assert!(parse_gamer_power(&rows.to_string()).unwrap().is_empty());
}

#[test]
fn distinguishes_phone_only_offers_from_pc_offers_using_device_tokens() {
    let rows = json!([
        offer(
            3889,
            "The Dark Meadow (Mobile) Giveaway",
            "Epic Games Store, Android, iOS"
        ),
        offer(2, "Android game", "android"),
        offer(3, "iOS game", "IOS"),
        offer(4, "Both devices", "iOS, Android, android"),
        offer(
            5,
            "The Darkside Detective (Epic Games) Giveaway",
            "PC, Epic Games Store, Android, iOS"
        ),
        offer(6, "Mobile Suit Gundam", "Steam"),
        offer(7, "Mixed", "Android, epic games store, pc"),
        offer(8, "PC game with no supported store", "Android, iOS, PC"),
        offer(9, "The Dark Meadow (MOBILE) Giveaway", "Epic Games Store"),
        offer(
            10,
            "The Dark Meadow (Mobile) Giveaway",
            "Epic Games Store, PC"
        ),
        offer(11, "Mobile Suit Gundam", "Epic Games Store"),
        offer(
            12,
            "Unrelated (Mobile) Giveaway",
            "Epic Games Store, Switch"
        ),
    ]);
    let items = parse_gamer_power(&rows.to_string()).unwrap();
    assert_eq!(
        items
            .iter()
            .map(|item| (item.store, item.mobile_platforms))
            .collect::<Vec<_>>(),
        [
            (GameStore::EpicGames, MobilePlatforms::Both),
            (GameStore::Unknown, MobilePlatforms::Android),
            (GameStore::Unknown, MobilePlatforms::Ios),
            (GameStore::Unknown, MobilePlatforms::Both),
            (GameStore::EpicGames, MobilePlatforms::None),
            (GameStore::Steam, MobilePlatforms::StoreOnly),
            (GameStore::EpicGames, MobilePlatforms::None),
            (GameStore::EpicGames, MobilePlatforms::Mobile),
            (GameStore::EpicGames, MobilePlatforms::None),
            (GameStore::EpicGames, MobilePlatforms::StoreOnly),
            (GameStore::EpicGames, MobilePlatforms::None),
        ]
    );
    assert_eq!(items[0].tracking_key(), "GamerPower:mobile:3889");
    assert_eq!(items[0].title, "The Dark Meadow (Mobile) Giveaway");
}

#[test]
fn accepts_only_the_actual_no_active_offers_response_or_an_empty_array() {
    for body in [
        "[]",
        r#"{"status":0,"status_message":"No active giveaways available at the moment, please try again later."}"#,
    ] {
        assert!(parse_gamer_power(body).unwrap().is_empty());
    }
    for body in [
        "{}",
        "null",
        "<html>Just a moment...</html>",
        r#"{"status":0,"status_message":"Upstream timeout"}"#,
        r#"{"status":1,"status_message":"No active giveaways available at the moment, please try again later."}"#,
        r#"{"status":0,"status_message":"No active giveaways available at the moment, please try again later.","error":"rate limit"}"#,
    ] {
        assert!(parse_gamer_power(body).is_err(), "{body}");
    }
}

#[test]
fn rejects_malformed_or_untrusted_claim_links() {
    for url in [
        "https://example.com/open/offer",
        "https://www.gamerpower.com.example.net/open/offer",
        "http://www.gamerpower.com/open/offer",
        "https://user@www.gamerpower.com/open/offer",
        "https://www.gamerpower.com:8443/open/offer",
        "https://www.gamerpower.com/open/",
        "https://www.gamerpower.com/open/dir/offer",
        "https://www.gamerpower.com/offer",
        "https://www.gamerpower.com/open/offer?url=https://example.com",
        "https://www.gamerpower.com/open/%2Foffer",
    ] {
        let mut row = offer(1, "A Game", "Steam");
        row["open_giveaway_url"] = json!(url);
        assert!(
            parse_gamer_power(&json!([row]).to_string()).is_err(),
            "{url}"
        );
    }
    let mut conflict = offer(1, "A Game", "Steam");
    conflict["open_giveaway"] = json!("https://www.gamerpower.com/open/different");
    assert!(parse_gamer_power(&json!([conflict]).to_string()).is_err());
    let mut missing = offer(1, "A Game", "Steam");
    missing.as_object_mut().unwrap().remove("open_giveaway_url");
    missing.as_object_mut().unwrap().remove("open_giveaway");
    missing.as_object_mut().unwrap().remove("gamerpower_url");
    assert!(matches!(
        parse_gamer_power(&json!([missing]).to_string()),
        Err(SourceParseError::IncompleteCard {
            field: "open giveaway URL",
            ..
        })
    ));
}

#[test]
fn falls_back_to_a_gamer_power_article_when_claim_links_are_absent() {
    let mut row = offer(1, "A Game", "Steam");
    row["open_giveaway_url"] = json!(null);
    row["open_giveaway"] = json!(" ");
    let claim = parse_gamer_power(&json!([row.clone()]).to_string()).unwrap();
    assert_eq!(claim[0].url, "https://www.gamerpower.com/offer-1-giveaway");

    for url in [
        "https://www.gamerpower.com/api-read",
        "https://www.gamerpower.com//offer-1-giveaway",
        "https://www.gamerpower.com/open/offer-1-giveaway",
        "https://example.com/offer-1-giveaway",
    ] {
        row["gamerpower_url"] = json!(url);
        assert!(parse_gamer_power(&json!([row.clone()]).to_string()).is_err());
    }
}

#[test]
fn validates_ids_and_status_and_preserves_distinct_offers_for_the_same_game() {
    let first = offer(1, "Same Game", "Steam");
    let second = offer(2, "Same Game", "Steam");
    let items =
        parse_gamer_power(&json!([first.clone(), first.clone(), second]).to_string()).unwrap();
    assert_eq!(
        items
            .iter()
            .map(|item| item.source_id.as_str())
            .collect::<Vec<_>>(),
        ["1", "2"]
    );
    assert!(parse_gamer_power(&json!([offer(0, "Zero", "Steam")]).to_string()).is_err());
    assert!(
        parse_gamer_power(&json!([first, offer(1, "Conflicting", "Steam")]).to_string()).is_err()
    );
    let mut unknown = offer(3, "Unknown Status", "Steam");
    unknown["status"] = json!("Unexpected");
    assert!(parse_gamer_power(&json!([unknown]).to_string()).is_err());
}
