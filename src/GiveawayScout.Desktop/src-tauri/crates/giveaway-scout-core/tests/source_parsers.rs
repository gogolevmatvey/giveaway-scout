use giveaway_scout_core::{
    GameStore, GiveawayKind, GiveawaySource, parse_games_for_farm, parse_givee_club,
    sources::{games_for_farm_page_url, parse_games_for_farm_store},
};

#[test]
fn givee_catalog_reads_cards_in_order_without_the_featured_carousel() {
    let items = parse_givee_club(include_str!("fixtures/html/givee-club-catalog.html")).unwrap();
    assert_eq!(
        items
            .iter()
            .map(|item| (item.source_id.as_str(), item.store, item.kind))
            .collect::<Vec<_>>(),
        [
            ("event/101", GameStore::Steam, GiveawayKind::Raffle),
            ("event/100", GameStore::Steam, GiveawayKind::Giveaway),
            ("event/1560", GameStore::EpicGames, GiveawayKind::Giveaway),
            ("event/389", GameStore::Gog, GiveawayKind::Giveaway),
        ]
    );
    assert_eq!(items[0].details.as_deref(), Some("RAFFLE шанс выиграть"));
    assert_eq!(items[1].title, "Test game");
    assert_eq!(items[1].details.as_deref(), Some("PROMO награда сразу"));
    assert_eq!(items[2].url, "https://givee.club/ru/event/1560");
    assert_eq!(items[2].tracking_key(), "GiveeClub:event/1560");
}

#[test]
fn givee_catalog_uses_platform_markers_not_tasks_and_deduplicates_by_event() {
    let items = parse_givee_club(
        r##"
        <a class="giveaway-card card-raffle" href="/ru/event/42">
          <span class="card-game-name">Steam in title</span>
          <svg class="gv-icon-requirements"><use href="#gv-steam"></use></svg>
        </a>
        <a class="event-card" href="/event/42"><span class="event-title">Old label</span></a>
        <a class="giveaway-card" href="/en/event/0042/?ref=share#top"><span class="card-game-name">Copy</span></a>
        <a class="giveaway-card card-store" href="/ru/event/43">
          <span class="card-game-name">Steam in title</span>
          <span class="store-badge store-gog">GOG</span>
        </a>
        <a class="giveaway-card" href="/ru/event/44">
          <div class="card-header-line">
            <svg class="gv-icon-platforms"><use href="#gv-epicgames"></use></svg>
            <span class="card-game-name">Another game</span>
          </div>
        </a>
        "##,
    ).unwrap();
    assert_eq!(items.len(), 3);
    assert_eq!(items[0].kind, GiveawayKind::Raffle);
    assert_eq!(items[0].store, GameStore::Unknown);
    assert_eq!(items[0].title, "Steam in title");
    assert_eq!(items[1].store, GameStore::Gog);
    assert_eq!(items[2].store, GameStore::EpicGames);
}

#[test]
fn givee_catalog_rejects_missing_or_unrelated_events_even_after_a_valid_card() {
    let showcase = r#"<a class="showcase-link" href="/ru/event/1">Featured</a>"#;
    assert!(parse_givee_club(showcase).is_err());
    for bad in [
        r#"<a class="giveaway-card"><span class="card-game-name">Game</span></a>"#,
        r#"<a class="giveaway-card" href="/ru/event/1"><span class="card-game-name"> </span></a>"#,
        r#"<a class="giveaway-card" href="/ru/event/0"><span class="card-game-name">Game</span></a>"#,
        r#"<a class="giveaway-card" href="/ru/event/2/other"><span class="card-game-name">Game</span></a>"#,
        r#"<a class="giveaway-card" href="https://example.org/ru/event/2"><span class="card-game-name">Game</span></a>"#,
    ] {
        let valid = include_str!("fixtures/html/givee-club-catalog.html");
        assert!(parse_givee_club(&format!("{valid}{bad}")).is_err(), "{bad}");
    }
}

#[test]
fn givee_store_uses_platform_marker_instead_of_title_or_steam_tasks() {
    let items = parse_givee_club(
        r#"
        <a class="event-card" href="/event/1">
          <span class="event-title">Steam in a game title</span>
          <i class="event-platform event-platform-epicgames"></i>
          <i class="event-requirement-steam"></i>
        </a>
        <a class="event-card" href="/event/2">
          <span class="event-title">A game</span>
          <i class="event-platform event-platform-steam"></i>
        </a>
        <a class="event-card" href="/event/3">
          <span class="event-title">Another game</span>
          <i class="event-platform event-platform-gog"></i>
          <i class="event-requirement-steam"></i>
        </a>
        <a class="event-card" href="/event/4">
          <span class="event-title">GOG in a title without a platform marker</span>
        </a>
    "#,
    )
    .unwrap();
    assert_eq!(
        items.iter().map(|item| item.store).collect::<Vec<_>>(),
        [
            GameStore::EpicGames,
            GameStore::Steam,
            GameStore::Gog,
            GameStore::Unknown
        ]
    );
}

#[test]
fn games_for_farm_feed_does_not_infer_the_store_from_tasks_artwork_or_titles() {
    let items = parse_games_for_farm(r#"
        <div class="razdachi__card">
          <a class="card-content__title" href="/game?n=1">A game</a>
          <div class="card-content__platforms"><img alt="steam" src="/assets/images/icons-2/steam.png"></div>
        </div>
        <div class="rozygryshi__card">
          <img alt="Steam" src="https://shared.fastly.steamstatic.com/header.jpg">
          <a class="card-content__title" href="/game?n=2">Epic giveaway</a>
          <div class="card-content__platforms"><img alt="vk"><img alt="Epic Games"></div>
        </div>
        <div class="razdachi__card">
          <a class="card-content__title" href="/game?n=3">Steam in a title</a>
          <img alt="steam">
        </div>
        <div class="razdachi__card">
          <a class="card-content__title" href="/game?n=4">Steam in a GOG game title</a>
          <div class="card-content__platforms"><img alt="vk"><img alt=" GOG "></div>
        </div>
        <div class="rozygryshi__card">
          <a class="card-content__title" href="/game?n=5">Another game</a>
          <div class="card-content__platforms"><img alt="gog.com"></div>
        </div>
    "#).unwrap();
    assert_eq!(items.len(), 5);
    assert!(items.iter().all(|item| item.store == GameStore::Unknown));
}

#[test]
fn games_for_farm_detail_requests_use_only_the_trusted_campaign_path_and_id() {
    for (input, canonical) in [
        (
            "https://give.gamesforfarm.com/game?n=000206&from=scout#open",
            "https://give.gamesforfarm.com/game?n=206",
        ),
        (
            "http://freeanywhere.net/game?from=scout&n=211",
            "https://give.gamesforfarm.com/game?n=211",
        ),
        (
            "https://freeanywhere.net/raffle/?n=225",
            "https://give.gamesforfarm.com/raffle?n=225",
        ),
    ] {
        assert_eq!(games_for_farm_page_url(input).as_deref(), Some(canonical));
        assert_eq!(
            games_for_farm_page_url(canonical).as_deref(),
            Some(canonical)
        );
    }

    for input in [
        "/game?n=206",
        "http://give.gamesforfarm.com/game?n=206",
        "https://gamesforfarm.com/game?n=206",
        "https://give.gamesforfarm.com.example.org/game?n=206",
        "https://freeanywhere.net.example.org/game?n=206",
        "https://user:pass@give.gamesforfarm.com/game?n=206",
        "https://give.gamesforfarm.com:8443/game?n=206",
        "https://give.gamesforfarm.com/",
        "https://give.gamesforfarm.com/user#settings",
        "https://give.gamesforfarm.com/game/extra?n=206",
        "https://give.gamesforfarm.com/game?id=206",
        "https://give.gamesforfarm.com/game?n=0",
        "https://give.gamesforfarm.com/game?n=-1",
        "https://give.gamesforfarm.com/game?n=18446744073709551616",
        "https://give.gamesforfarm.com/game?n=206&n=211",
    ] {
        assert_eq!(games_for_farm_page_url(input), None, "{input}");
    }
}

#[test]
fn games_for_farm_finds_steam_product_buttons_even_alongside_the_internal_shop() {
    for page in [
        include_str!("fixtures/html/games-for-farm-204.html"),
        include_str!("fixtures/html/games-for-farm-206.html"),
        include_str!("fixtures/html/games-for-farm-211.html"),
        include_str!("fixtures/html/games-for-farm-225.html"),
    ] {
        assert_eq!(parse_games_for_farm_store(page), GameStore::Steam, "{page}");
    }
}

fn store_from_buttons(links: &[&str]) -> GameStore {
    let buttons: String = links
        .iter()
        .map(|link| format!(r#"<a class="vertical-button" href="{link}">Details</a>"#))
        .collect();
    parse_games_for_farm_store(&format!(
        r#"<div class="game__content__vertical-buttons">{buttons}</div>"#
    ))
}

#[test]
fn games_for_farm_requires_one_unambiguous_product_store() {
    let steam = "https://store.steampowered.com/app/4335910";
    let epic = "https://store.epicgames.com/en-US/p/example-game";
    let gog = "https://www.gog.com/en/game/example_game/";
    assert_eq!(store_from_buttons(&[steam, steam]), GameStore::Steam);
    assert_eq!(store_from_buttons(&[epic]), GameStore::EpicGames);
    assert_eq!(store_from_buttons(&[gog]), GameStore::Gog);
    assert_eq!(store_from_buttons(&[epic, steam]), GameStore::Unknown);
    assert_eq!(store_from_buttons(&[steam, gog]), GameStore::Unknown);
}

#[test]
fn games_for_farm_ignores_tasks_untrusted_links_and_non_product_buttons() {
    let page = r#"
        <a class="vertical-button" href="https://store.steampowered.com/app/42">Join</a>
        <div class="game__content__vertical-buttons">
          <a href="https://store.steampowered.com/app/42">Add to wishlist</a>
          <a class="vertical-button">Steam</a>
        </div>"#;
    assert_eq!(parse_games_for_farm_store(page), GameStore::Unknown);
    for href in [
        "https://gamesforfarm.com/goods/info/4303862-catch-the-turtle",
        "https://steamcommunity.com/groups/example",
        "https://store.steampowered.com.example.org/app/42",
        "http://store.steampowered.com/app/42",
        "https://store.steampowered.com/app/0",
        "https://store.steampowered.com/search/?term=42",
        "https://store.epicgames.com:8443/p/example",
        "https://store.epicgames.com/en-US/free-games",
        "https://user@www.gog.com/game/example",
        "https://www.gog.com/en/game/example/extra",
        "https://www.gog.com.example.org/game/example",
        "javascript:void(0)",
    ] {
        assert_eq!(store_from_buttons(&[href]), GameStore::Unknown, "{href}");
    }
}

#[test]
fn givee_club_preserves_page_order_across_kinds_and_nonsequential_identifiers() {
    let items = parse_givee_club(
        r#"
        <a class="event-card" href="/event/30">
          <span class="event-title">First on page</span>
          <i class="event-type-icon raffle"></i>
        </a>
        <a class="event-card" href="/event/900">
          <span class="event-title">Second on page</span>
        </a>
        <a class="event-card" href="/event/2">
          <span class="event-title">Third on page</span>
          <i class="event-type-icon raffle"></i>
        </a>
        "#,
    )
    .unwrap();

    assert_eq!(
        items
            .iter()
            .map(|item| (item.source_id.as_str(), item.title.as_str(), item.kind))
            .collect::<Vec<_>>(),
        [
            ("event/30", "First on page", GiveawayKind::Raffle),
            ("event/900", "Second on page", GiveawayKind::Giveaway),
            ("event/2", "Third on page", GiveawayKind::Raffle),
        ]
    );
}

#[test]
fn games_for_farm_preserves_mixed_card_order_while_skipping_service_cards() {
    let items = parse_games_for_farm(
        r#"
        <div class="rozygryshi__card extra-class">
          <a class="card-content__title" href="/game?n=30">First on page</a>
        </div>
        <div class="razdachi__card">
          <a class="card-content__title" href="/user#settings">Content 18+</a>
        </div>
        <div class="razdachi__card">
          <a class="card-content__title" href="/game?n=900">Second on page</a>
        </div>
        <div class="rozygryshi__card">
          <a class="card-content__title" href="https://freeanywhere.net/user#settings"> </a>
        </div>
        <div class="razdachi__card">
          <a class="card-content__title" href="https://freeanywhere.net/user/profile">Account</a>
        </div>
        <div class="extra-class rozygryshi__card">
          <a class="card-content__title" href="/game?n=2">Third on page</a>
        </div>
        <div class="razdachi__card">
          <a class="card-content__title" href="/game?n=501">Fourth on page</a>
        </div>
        "#,
    )
    .unwrap();

    assert_eq!(
        items
            .iter()
            .map(|item| (item.source_id.as_str(), item.title.as_str(), item.kind))
            .collect::<Vec<_>>(),
        [
            ("/game?n=30", "First on page", GiveawayKind::Raffle),
            ("/game?n=900", "Second on page", GiveawayKind::Giveaway),
            ("/game?n=2", "Third on page", GiveawayKind::Raffle),
            ("/game?n=501", "Fourth on page", GiveawayKind::Giveaway),
        ]
    );
}

#[test]
fn games_for_farm_reads_hidden_cards_as_neutral_notices_alongside_ordinary_giveaways() {
    let items = parse_games_for_farm(
        r#"
        <div class="razdachi__card">
          <div class="razdachi__card-image adult">
            <img alt="Content 18+" src="https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1077410/header.jpg?t=1615895565">
          </div>
          <a class="card-content__title" href="/user#settings">Content 18+</a>
          <div class="card-content__feature">Adult content is present</div>
        </div>
        <div class="razdachi__card">
          <a class="card-content__title" href="/game?n=42">Ordinary game</a>
          <div class="card-content__platforms"><img alt="steam"></div>
        </div>
        <div class="rozygryshi__card">
          <div class="rozygryshi__card-image adult">
            <img alt="Content 18+" src="https://shared.fastly.steamstatic.com/store_item_assets/steam/apps/1077410/abc/header.jpg">
          </div>
          <a class="card-content__title" href="https://give.gamesforfarm.com/user#settings">Контент 18+</a>
        </div>
        "#,
    )
    .unwrap();
    assert_eq!(
        items
            .iter()
            .map(|item| (item.source_id.as_str(), item.title.as_str(), item.kind))
            .collect::<Vec<_>>(),
        [
            (
                "hidden18:giveaway:1077410",
                "New 18+ giveaway",
                GiveawayKind::Giveaway
            ),
            ("/game?n=42", "Ordinary game", GiveawayKind::Giveaway),
            (
                "hidden18:raffle:1077410",
                "New 18+ raffle",
                GiveawayKind::Raffle
            ),
        ]
    );
    assert_eq!(items[1].url, "https://give.gamesforfarm.com/game?n=42");
    assert_eq!(items[1].store, GameStore::Unknown);
    for item in [&items[0], &items[2]] {
        assert_eq!(item.source, GiveawaySource::GamesForFarm);
        assert_eq!(item.store, GameStore::Steam);
        assert_eq!(item.url, "https://give.gamesforfarm.com/");
        assert_eq!(item.details, None);
    }
}

#[test]
fn games_for_farm_ignores_hidden_cards_without_a_trusted_steam_app_id_or_settings_link() {
    const STEAM_IMAGE: &str =
        "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1077410/header.jpg";
    for (image, marker, link) in [
        (STEAM_IMAGE, "", "/user#settings"),
        (STEAM_IMAGE, "adult", "/user#profile"),
        (STEAM_IMAGE, "adult", "https://example.test/user#settings"),
        (
            "https://shared.akamai.steamstatic.com.example.test/store_item_assets/steam/apps/1077410/header.jpg",
            "adult",
            "/user#settings",
        ),
        (
            "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/0/header.jpg",
            "adult",
            "/user#settings",
        ),
        (
            "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/not-an-id/header.jpg",
            "adult",
            "/user#settings",
        ),
    ] {
        let card = format!(
            r#"<div class="razdachi__card">
              <div class="razdachi__card-image {marker}"><img src="{image}"></div>
              <a class="card-content__title" href="{link}">Content 18+</a>
            </div>"#,
        );
        assert!(parse_games_for_farm(&card).unwrap().is_empty(), "{card}");
    }
}

#[test]
fn givee_club_parser_extracts_giveaway_and_raffle() {
    let items = parse_givee_club(include_str!("fixtures/html/givee-club.html")).unwrap();

    assert_eq!(items.len(), 2);
    assert_eq!(items[0].source, GiveawaySource::GiveeClub);
    assert_eq!(items[0].source_id, "event/100");
    assert_eq!(items[0].tracking_key(), "GiveeClub:event/100");
    assert_eq!(items[0].title, "Test game");
    assert_eq!(items[0].kind, GiveawayKind::Giveaway);
    assert_eq!(items[0].url, "https://givee.club/event/100");
    assert_eq!(items[0].details.as_deref(), Some("Раздача награда сразу"));
    assert_eq!(items[1].kind, GiveawayKind::Raffle);
}

#[test]
fn games_for_farm_parser_skips_service_cards_and_uses_stable_link_key() {
    let items = parse_games_for_farm(include_str!("fixtures/html/games-for-farm.html")).unwrap();

    assert_eq!(items.len(), 2);
    assert_eq!(items[0].source, GiveawaySource::GamesForFarm);
    assert_eq!(items[0].kind, GiveawayKind::Giveaway);
    assert_eq!(items[0].title, "First game");
    assert_eq!(items[0].url, "https://give.gamesforfarm.com/game?n=42");
    assert_eq!(items[0].details.as_deref(), Some("Steam"));
    assert_eq!(items[1].kind, GiveawayKind::Raffle);
    assert_eq!(items[1].details.as_deref(), Some("Two keys"));

    for item in &items {
        assert_eq!(item.source_id, "/game?n=42");
        assert_eq!(item.tracking_key(), "GamesForFarm:/game?n=42");
    }
}

#[test]
fn games_for_farm_keeps_an_absolute_href_as_the_source_id() {
    let items = parse_games_for_farm(
        r#"<div class="razdachi__card">
            <a class="card-content__title" href="https://freeanywhere.net/game?n=42&amp;from=scout">Game</a>
        </div>
        <div class="rozygryshi__card">
            <a class="card-content__title" href="https://give.gamesforfarm.com/raffle?n=42">Raffle</a>
        </div>"#,
    )
    .unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(
        items[0].source_id,
        "https://freeanywhere.net/game?n=42&from=scout"
    );
    assert_eq!(
        items[0].url,
        "https://give.gamesforfarm.com/game?n=42&from=scout"
    );
    assert_eq!(
        items[1].source_id,
        "https://give.gamesforfarm.com/raffle?n=42"
    );
    assert_eq!(items[1].url, items[1].source_id);
}

#[test]
fn games_for_farm_tracking_key_does_not_depend_on_kind_or_image() {
    let items = parse_games_for_farm(include_str!("fixtures/html/games-for-farm.html")).unwrap();

    assert_ne!(items[0].kind, items[1].kind);
    assert_eq!(items[0].tracking_key(), items[1].tracking_key());
}

#[test]
fn unrecognized_pages_are_errors_not_verified_empty_feeds() {
    for html in [
        "",
        "<html><body>Maintenance</body></html>",
        "<form>Verify you are human</form>",
        "<main><a href='/event/1'>A renamed layout</a></main>",
    ] {
        assert!(parse_givee_club(html).is_err(), "Givee: {html}");
        assert!(
            parse_games_for_farm(html).is_err(),
            "Games for Farm: {html}"
        );
    }
}

#[test]
fn incomplete_givee_card_rejects_the_whole_page_instead_of_silently_skipping_a_baseline_item() {
    for incomplete in [
        r#"<a class="event-card"><span class="event-title">Missing link</span></a>"#,
        r#"<a class="event-card" href=" "><span class="event-title">Empty link</span></a>"#,
        r#"<a class="event-card" href="/event/empty"><span class="event-title"> </span></a>"#,
        r#"<a class="event-card" href="/event/renamed"><span class="new-title">Changed title</span></a>"#,
    ] {
        let page = format!(
            "{}{incomplete}",
            include_str!("fixtures/html/givee-club.html")
        );
        assert!(parse_givee_club(&page).is_err(), "{incomplete}");
    }
}

#[test]
fn incomplete_games_for_farm_card_rejects_the_whole_page_including_other_valid_cards() {
    for incomplete in [
        r#"<div class="rozygryshi__card"><span class="card-content__title">Missing link</span></div>"#,
        r#"<div class="razdachi__card"><a class="card-content__title">Missing href</a></div>"#,
        r#"<div class="razdachi__card"><a class="card-content__title" href="">Empty link</a></div>"#,
        r#"<div class="razdachi__card"><a class="card-content__title" href="/game?n=123"> </a></div>"#,
    ] {
        let page = format!(
            "{}{incomplete}",
            include_str!("fixtures/html/games-for-farm.html")
        );
        assert!(parse_games_for_farm(&page).is_err(), "{incomplete}");
    }
}

#[test]
fn non_web_links_are_parse_errors_before_they_can_enter_tracking_or_history() {
    for url in [
        "javascript:alert(1)",
        "file:///tmp/game",
        "data:text/plain,game",
    ] {
        let givee = format!(
            r#"<a class="event-card" href="{url}"><span class="event-title">Game</span></a>"#
        );
        let games_for_farm = format!(
            r#"<div class="razdachi__card"><a class="card-content__title" href="{url}">Game</a></div>"#
        );
        assert!(parse_givee_club(&givee).is_err(), "{url}");
        assert!(parse_games_for_farm(&games_for_farm).is_err(), "{url}");
    }
}

#[test]
fn known_service_cards_are_ignored_even_with_absolute_links_or_no_display_title() {
    let service = r#"
      <div class="razdachi__card"><a class="card-content__title" href="/user#settings">Content 18+</a></div>
      <div class="rozygryshi__card"><a class="card-content__title" href="https://freeanywhere.net/user#settings"> </a></div>
    "#;
    assert!(parse_games_for_farm(service).unwrap().is_empty());
    let page = format!(
        "{}{service}",
        include_str!("fixtures/html/games-for-farm.html")
    );
    assert_eq!(parse_games_for_farm(&page).unwrap().len(), 2);
}
