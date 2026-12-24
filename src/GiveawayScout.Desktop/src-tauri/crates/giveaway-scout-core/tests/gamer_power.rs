use giveaway_scout_core::{
    GameStore, GiveawayKind, GiveawaySource, MobilePlatforms, SourceParseError,
    sources::{
        GAMER_POWER_DLC_FEED_URL, GAMER_POWER_FEED_URL, parse_gamer_power, parse_gamer_power_dlc,
    },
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

fn dlc(id: u64, title: &str, platforms: &str, instructions: &str) -> Value {
    let mut row = offer(id, title, platforms);
    row["type"] = json!("DLC");
    row["instructions"] = json!(instructions);
    row
}

#[test]
fn loot_feed_accepts_library_dlc_including_cosmetics_and_keeps_device_information() {
    assert_eq!(
        GAMER_POWER_DLC_FEED_URL,
        "https://www.gamerpower.com/api/giveaways?type=loot"
    );
    let rows = json!([
        offer(9, "Full game", "Steam"),
        dlc(
            3891,
            "Train Simulator Classic: The Holiday Express (Steam) DLC Giveaway",
            "PC, Steam",
            "Click \"Add to Library\" to claim it for free."
        ),
        dlc(
            3892,
            "Train Sim World 7: Metrolink Holiday Train Pack (Steam) Giveaway",
            "PC, Steam",
            "Click \"Add to Library\"."
        ),
        dlc(
            3488,
            "Deadswitch Combat: Weapons Skins Steam Key Giveaway",
            "PC, Steam",
            "Choose Activate a Product on Steam."
        ),
        dlc(
            4,
            "Expansion",
            "Epic Games Store, Android, iOS",
            "Add to your Epic library."
        ),
        dlc(5, "Outfit", "PC, GOG.com", "Claim the DLC on GOG."),
        dlc(6, "Outfit", "Android", "Claim the add-on on Google Play.")
    ])
    .to_string();
    let games = parse_gamer_power(&rows).unwrap();
    assert_eq!(games.len(), 1);
    assert!(!games[0].is_dlc);
    let items = parse_gamer_power_dlc(&rows).unwrap();
    assert_eq!(items.len(), 6);
    assert!(
        items
            .iter()
            .all(|item| item.is_dlc && item.kind == GiveawayKind::Giveaway)
    );
    assert_eq!(items[0].source_id, "3891");
    assert_eq!(items[0].store, GameStore::Steam);
    assert_eq!(items[1].source_id, "3892");
    assert_eq!(items[2].source_id, "3488");
    assert_eq!(items[3].store, GameStore::EpicGames);
    assert_eq!(items[3].mobile_platforms, MobilePlatforms::Both);
    assert_eq!(items[4].store, GameStore::Gog);
    assert_eq!(items[5].store, GameStore::Unknown);
    assert_eq!(items[5].mobile_platforms, MobilePlatforms::Android);
}

#[test]
fn loot_tag_or_store_alone_do_not_make_a_reward_a_library_dlc() {
    let mut expired = dlc(1, "Expired", "Steam", "Click Add to Library.");
    expired["status"] = json!("Expired");
    let mut currency = dlc(
        1498,
        "Free Points Key Giveaway",
        "PC, Steam",
        "Use your Steam key.",
    );
    currency["description"] = json!("1,000 Thunder Points (in-game currency).");
    let rows = json!([
        expired,
        currency,
        dlc(
            3482,
            "Endless Space 2 - Untold Tales DLC (Steam) Giveaway",
            "PC, Steam",
            "Link your Steam account to get it on Steam."
        ),
        dlc(
            3704,
            "Kit Steam Key Giveaway",
            "Steam",
            "Connect one account to your AMD account."
        ),
        dlc(
            157,
            "Gift Pack Steam Key Giveaway",
            "PC, Steam, Android, iOS",
            "Redeem the key inside the game."
        ),
        dlc(
            42,
            "Skin Giveaway",
            "Steam",
            "Download on Steam and redeem this key in-game."
        ),
        dlc(
            3373,
            "Gift Pack Key Giveaway",
            "PC, Epic Games Store",
            "Follow the giveaway instructions to redeem your key."
        ),
        dlc(
            3890,
            "Epic Extras (Epic Games) Giveaway",
            "PC, Epic Games Store",
            "Free on the Epic Games Store. Games with free add-ons: Game 1, Game 2."
        ),
        dlc(
            12,
            "Unspecified reward",
            "Steam",
            "Requires the base game on Steam."
        ),
        dlc(7, "Bonus DLC", "PC", "Add to Library."),
        dlc(8, "Trial Steam DLC", "Steam", "Add to Library."),
        dlc(9, "18+ DLC", "Steam", "Add to Library."),
        dlc(10, "Gift", "Steam, GOG", "Add to Library.")
    ]);
    assert!(parse_gamer_power_dlc(&rows.to_string()).unwrap().is_empty());
    let mut invalid = dlc(11, "Invalid", "Steam", "Add to Library.");
    invalid["open_giveaway_url"] = json!("https://example.com/open/offer-11");
    assert!(parse_gamer_power_dlc(&json!([invalid]).to_string()).is_err());
}
