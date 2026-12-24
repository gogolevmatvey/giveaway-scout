use giveaway_scout_core::{
    GiveawaySource, fanatical_game_slug, identify_campaign, is_free_steam_keys_redirect,
    known_destination,
};

#[test]
fn fanatical_game_pages_identify_a_product_but_never_a_giveaway_period() {
    for url in [
        "https://www.fanatical.com/en/game/letter-quest-2",
        "https://fanatical.com/game/letter-quest-2/",
        "https://www.fanatical.com/fr/game/letter-quest-2?ref=source#claim",
        "https://www.fanatical.com/zh-hans/game/letter-quest-2",
    ] {
        assert_eq!(fanatical_game_slug(url).as_deref(), Some("letter-quest-2"));
        assert!(known_destination(url).is_none());
    }

    for url in [
        "http://www.fanatical.com/en/game/letter-quest",
        "https://www.fanatical.com.example.org/en/game/letter-quest",
        "https://www.www.fanatical.com/en/game/letter-quest",
        "https://user@fanatical.com/en/game/letter-quest",
        "https://fanatical.com@other.example.org/en/game/letter-quest",
        "https://fanatical.com:8080/en/game/letter-quest",
        "https://fanatical.com/en/game/",
        "https://fanatical.com/en/game/-",
        "https://fanatical.com/en/game/letter-quest/extra",
        "https://fanatical.com/en/game/letter-quest%2Fextra",
        "https://fanatical.com/en/bundle/letter-quest",
        "https://fanatical.com/en/deals/game/letter-quest",
        "https://fanatical.com/en/deals?next=/game/letter-quest",
    ] {
        assert!(fanatical_game_slug(url).is_none(), "{url}");
    }
}

#[test]
fn alienware_requires_a_concrete_giveaway_post_on_a_known_https_host() {
    let path = "/ucf/show/2176307/boards/contest-and-giveaways-global/Giveaway/everwind-exclusive-aw-51-game-pack-key-giveaway";
    for host in [
        "www.alienwarearena.com",
        "na.alienwarearena.com",
        "eu.alienwarearena.com",
    ] {
        let url = format!("https://{host}{path}");
        let identity = known_destination(&format!("{url}#claim")).unwrap();
        assert_eq!(identity.key, "alienwareArena:giveaway:2176307");
        assert_eq!(identity.origin_source, None);
        assert_eq!(identity.origin_name.as_deref(), Some("Alienware Arena"));
        assert_eq!(identity.url, url);
    }
    let url = format!("https://www.alienwarearena.com{path}");
    for address in [
        format!("http://www.alienwarearena.com{path}"),
        format!("https://user@www.alienwarearena.com{path}"),
        format!("https://www.alienwarearena.com:8080{path}"),
        format!("https://www.alienwarearena.com.example.org{path}"),
        format!("https://www.na.alienwarearena.com{path}"),
        format!("https://unverified.alienwarearena.com{path}"),
        format!("{url}?redirect=elsewhere"),
        format!("{url}/other"),
        format!("{url}%2Fother"),
        url.replace("2176307", "0"),
        url.replace("2176307", "2176307a"),
        url.replace("/show/", "/show//"),
        url.replace("/Giveaway/", "/ForumPost/"),
        url.replace("contest-and-giveaways-global", "general"),
        "https://www.alienwarearena.com/ucf/show/2176307/".into(),
        "https://www.alienwarearena.com/ucf/show/2176307/boards/contest-and-giveaways-global/Giveaway/".into(),
    ] {
        assert!(known_destination(&address).is_none(), "{address}");
    }
}

#[test]
fn givee_languages_and_formatting_share_the_event_number() {
    let addresses = [
        "https://givee.club/event/42",
        "https://givee.club/ru/event/42",
        "https://www.givee.club/en/event/00042/?from=aggregator#claim",
    ];
    for address in addresses {
        let identity = known_destination(address).unwrap();
        assert_eq!(identity.key, "givee:event:42");
        assert_eq!(identity.origin_source, Some(GiveawaySource::GiveeClub));
        assert_eq!(identity.origin_name.as_deref(), Some("Givee Club"));
        assert!(!identity.url.contains('#'));
    }
    let recovered = identify_campaign(
        GiveawaySource::GiveeClub,
        "ru/event/42",
        "https://givee.club/ru",
    )
    .unwrap();
    assert_eq!(recovered.key, "givee:event:42");
    assert!(identify_campaign(GiveawaySource::FreeSteamKeys, "42", addresses[0]).is_some());
}

#[test]
fn gleam_variants_share_case_sensitive_campaign_codes() {
    for address in [
        "https://gleam.io/4cb3E",
        "https://gleam.io/4cb3E/free-steam-keys-of-one-gun-guy",
        "https://gleam.io/rewards/4cb3E-free-steam-keys-of-one-gun-guy",
        "https://gleam.io/competitions/4cb3E-free-steam-keys-of-one-gun-guy",
    ] {
        let identity = known_destination(address).unwrap();
        assert_eq!(identity.key, "gleam:4cb3E", "{address}");
        assert_eq!(identity.origin_source, None);
        assert_eq!(identity.origin_name.as_deref(), Some("Gleam"));
    }
    let differently_cased = known_destination("https://gleam.io/4cb3e/game").unwrap();
    assert_eq!(differently_cased.key, "gleam:4cb3e");
    assert_ne!(differently_cased.key, "gleam:4cb3E");
    for non_campaign in [
        "https://gleam.io/login",
        "https://gleam.io/about/product",
        "https://gleam.io/terms/privacy",
        "https://gleam.io/giveaways",
        "https://gleam.io/abc_1/game",
        "https://gleam.io/ABC123/game",
        "https://gleam.io/AbC12/game/extra",
    ] {
        assert!(known_destination(non_campaign).is_none(), "{non_campaign}");
    }
}

#[test]
fn farm_aliases_require_one_concrete_giveaway_or_raffle_identifier() {
    let first =
        known_destination("https://freeanywhere.net/game?n=00091&from=scout#claim").unwrap();
    assert_eq!(first.key, "gamesForFarm:game:91");
    assert_eq!(
        first.url,
        "https://give.gamesforfarm.com/game?n=00091&from=scout"
    );
    assert_eq!(first.origin_source, Some(GiveawaySource::GamesForFarm));
    assert_eq!(first.origin_name.as_deref(), Some("Games for Farm"));
    for alias in [
        "https://gamesforfarm.com/game?n=91",
        "https://give.gamesforfarm.com/game?n=91",
    ] {
        assert_eq!(known_destination(alias).unwrap().key, first.key);
    }
    for raffle in [
        "https://freeanywhere.net/raffle?n=91",
        "https://gamesforfarm.com/raffle?n=91",
        "https://give.gamesforfarm.com/raffle?n=91",
    ] {
        assert_eq!(
            known_destination(raffle).unwrap().key,
            "gamesForFarm:raffle:91"
        );
    }
    for non_campaign in [
        "https://gamesforfarm.com/",
        "https://gamesforfarm.com/game",
        "https://gamesforfarm.com/game?n=0",
        "https://gamesforfarm.com/game?n=%2B91",
        "https://gamesforfarm.com/game?n=91&n=92",
        "https://gamesforfarm.com/game?n=91&n=91",
        "https://gamesforfarm.com/game?n=word",
        "https://gamesforfarm.com/page?n=91",
        "https://freeanywhere.net/user?n=91",
        "https://freeanywhere.net/game?n=91&n=92",
        "https://give.gamesforfarm.com/game?n=0",
        "https://give.gamesforfarm.com.evil.example/game?n=91",
        "https://user@freeanywhere.net/game?n=91",
        "https://freeanywhere.net:8443/game?n=91",
    ] {
        assert!(known_destination(non_campaign).is_none(), "{non_campaign}");
    }
}

#[test]
fn similar_hosts_credentials_invalid_numbers_and_product_pages_are_not_identity_evidence() {
    for non_campaign in [
        "https://www.www.givee.club/event/42",
        "https://givee.club.evil.example/event/42",
        "https://givee.club@evil.example/event/42",
        "https://user:pass@givee.club/event/42",
        "https://givee.club:8443/event/42",
        "https://givee.club/event/0",
        "https://givee.club/event/+42",
        "https://givee.club/event/18446744073709551616",
        "file:///event/42",
        "https://store.steampowered.com/app/440/",
        "http://zeros.group/free/",
    ] {
        assert!(known_destination(non_campaign).is_none(), "{non_campaign}");
    }
    for period in ["2026_1106", "2026_1107"] {
        assert!(
            identify_campaign(GiveawaySource::Zeros, period, "http://zeros.group/free/").is_none()
        );
    }
}

#[test]
fn only_exact_https_free_steam_keys_open_addresses_are_fetched() {
    for accepted in [
        "https://www.freesteamkeys.com/open/game",
        "https://freesteamkeys.com/open/game/?from=scout#claim",
    ] {
        assert!(is_free_steam_keys_redirect(accepted), "{accepted}");
    }
    for rejected in [
        "http://www.freesteamkeys.com/open/game",
        "https://www.freesteamkeys.com/api/giveaways",
        "https://www.freesteamkeys.com/open/",
        "https://www.freesteamkeys.com.evil.example/open/game",
        "https://www.www.freesteamkeys.com/open/game",
        "https://user@freesteamkeys.com/open/game",
        "https://freesteamkeys.com:8443/open/game",
        "https://gleam.io/AbC12/game",
    ] {
        assert!(!is_free_steam_keys_redirect(rejected), "{rejected}");
    }
}
