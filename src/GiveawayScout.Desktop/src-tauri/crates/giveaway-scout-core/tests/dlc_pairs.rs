use giveaway_scout_core::{
    Database, GiveawayItem, GiveawaySource, InitialSyncMode,
    sources::{parse_free_steam_keys_dlc, parse_gamer_power_dlc},
};
use serde_json::json;

const HOLIDAY: &str = "https://store.steampowered.com/app/222621/";
const METROLINK: &str = "https://store.steampowered.com/app/4680240/";
const SOLDIER: &str = "https://www.alienwarearena.com/ucf/show/2174365/boards/contest-and-giveaways-global/Giveaway/deadswitch-combat-soldier-bundle-key-giveaway";

fn listings(page: &str) -> [GiveawayItem; 2] {
    let (id, name, slug, gp_id, gp_name, gp_slug) = match page {
        HOLIDAY => (
            295,
            "Train Simulator Classic - The Holiday Express",
            "train-simulator-classic-the-holiday-express",
            3891,
            "Train Simulator Classic: The Holiday Express (Steam) DLC Giveaway",
            "train-simulator-classic-the-holiday-express-steam-dlc-giveaway",
        ),
        METROLINK => (
            296,
            "Train Sim World 7: Metrolink Holiday Train Pack",
            "train-sim-world-7-metrolink-holiday-train-pack",
            3892,
            "Train Sim World 7: Metrolink Holiday Train Pack (Steam) Giveaway",
            "train-sim-world-7-metrolink-holiday-train-pack-steam-giveaway",
        ),
        SOLDIER => (
            11,
            "Deadswitch Combat: Soldier Bundle (DLC)",
            "deadswitch-combat-soldier-bundle-dlc",
            3568,
            "Deadswitch Combat Soldier Bundle (Steam) Giveaway",
            "deadswitch-combat-soldier-bundle-steam-giveaway",
        ),
        _ => unreachable!(),
    };
    let (redemption, instructions) = if page == SOLDIER {
        ("Steam Key", "Choose Activate a Product on Steam.")
    } else {
        (
            "Steam Activation",
            "Open the Steam page and click Add to Library.",
        )
    };
    let fsk = json!([{
        "id": id, "type": "DLC", "status": "Active", "title": name,
        "redemption": redemption, "description": instructions,
        "giveaway_url": format!("https://www.freesteamkeys.com/open/{slug}")
    }]);
    let gp = json!([{
        "id": gp_id, "type": "DLC", "status": "Active", "title": gp_name,
        "platforms": "PC, Steam", "instructions": instructions,
        "open_giveaway_url": format!("https://www.gamerpower.com/open/{gp_slug}")
    }]);
    [
        parse_free_steam_keys_dlc(&fsk.to_string())
            .unwrap()
            .remove(0),
        parse_gamer_power_dlc(&gp.to_string()).unwrap().remove(0),
    ]
}

fn configured() -> Database {
    let db = Database::open_in_memory().unwrap();
    let mut settings = db.settings().unwrap();
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    settings.free_steam_keys_enabled = true;
    settings.gamer_power_enabled = true;
    settings.dlc_notifications_enabled = true;
    db.update_settings(&settings).unwrap();
    db
}

fn discover(db: &mut Database, item: &GiveawayItem) -> Vec<GiveawayItem> {
    db.process_discovered_items(std::slice::from_ref(item), &[item.source])
        .unwrap()
        .new_items
}

#[test]
fn matching_steam_dlc_keeps_one_card_and_one_delivery_in_either_order() {
    for (page, expected) in [
        (HOLIDAY, "Train Simulator Classic: The Holiday Express"),
        (METROLINK, "Train Sim World 7: Metrolink Holiday Train Pack"),
    ] {
        let [fsk, gp] = listings(page);
        for (first, second) in [(&fsk, &gp), (&gp, &fsk)] {
            let mut db = configured();
            db.cache_redirect(&first.url, Some(page), None).unwrap();
            db.cache_redirect(&second.url, Some(&format!("{page}Game_Name/")), None)
                .unwrap();
            assert_eq!(discover(&mut db, first)[0].title, expected);
            let original = db.pending_notifications().unwrap().remove(0);
            assert!(original.is_dlc);
            db.record_notification_delivered(&original.id).unwrap();
            db.mark_notification_read(&original.id).unwrap();
            for listing in [second, first, second] {
                assert!(discover(&mut db, listing).is_empty());
                let cards = db.notifications().unwrap();
                assert_eq!(cards.len(), 1);
                assert_eq!(cards[0].id, original.id);
                assert_eq!(cards[0].title, expected);
                assert_eq!(cards[0].url, page);
                assert!(cards[0].is_dlc);
                assert_eq!(
                    cards[0].detected_sources,
                    [GiveawaySource::FreeSteamKeys, GiveawaySource::GamerPower]
                );
                assert_eq!(db.counts().unwrap().unread_notifications, 0);
                assert!(db.pending_notifications().unwrap().is_empty());
            }
        }
    }
}

#[test]
fn omitted_subtitle_needs_the_same_dlc_page_series_and_addon_in_either_order() {
    let [mut fsk, mut gp] = listings(HOLIDAY);
    fsk.title = "Series: Full Game Name - Character Pack".into();
    for (name, destination, expected) in [
        ("Series: Character Pack", HOLIDAY, 1),
        ("Series: Character Pack", METROLINK, 2),
        ("Series: Costume Pack", HOLIDAY, 2),
        ("Other: Character Pack", HOLIDAY, 2),
    ] {
        gp.title = format!("{name} (Steam) DLC Giveaway");
        for (first, second) in [(&fsk, &gp), (&gp, &fsk)] {
            let mut db = configured();
            db.cache_redirect(&fsk.url, Some(HOLIDAY), None).unwrap();
            db.cache_redirect(&gp.url, Some(destination), None).unwrap();
            assert_eq!(discover(&mut db, first).len(), 1);
            assert_eq!(discover(&mut db, second).len(), expected - 1);
            assert!(discover(&mut db, first).is_empty());
            assert_eq!(db.pending_notifications().unwrap().len(), expected);
        }
    }
}

#[test]
fn alienware_dlc_uses_the_post_id_even_if_titles_differ_and_keeps_separate_posts() {
    let [fsk, gp] = listings(SOLDIER);
    for (first, second) in [(&fsk, &gp), (&gp, &fsk)] {
        let mut db = configured();
        db.cache_redirect(&first.url, Some(SOLDIER), None).unwrap();
        db.cache_redirect(&second.url, Some(&SOLDIER.replace("www.", "na.")), None)
            .unwrap();
        assert_eq!(discover(&mut db, first).len(), 1);
        assert!(discover(&mut db, second).is_empty());
        let cards = db.pending_notifications().unwrap();
        assert_eq!(cards.len(), 1);
        assert!(cards[0].is_dlc);
        assert_eq!(cards[0].origin_name.as_deref(), Some("Alienware Arena"));
        assert_eq!(cards[0].origin_source, None);
        assert_eq!(
            cards[0].detected_sources,
            [GiveawaySource::FreeSteamKeys, GiveawaySource::GamerPower]
        );
        let other = GiveawayItem {
            source_id: "99".into(),
            url: format!("{}-other", second.url),
            title: first.title.clone(),
            ..second.clone()
        };
        db.cache_redirect(
            &other.url,
            Some(&SOLDIER.replace("2174365", "2174366")),
            None,
        )
        .unwrap();
        assert_eq!(discover(&mut db, &other).len(), 1);
        assert_eq!(db.pending_notifications().unwrap().len(), 2);
    }
}

#[test]
fn late_redirect_requires_the_same_product_and_does_not_merge_games_with_dlc() {
    let [fsk, gp] = listings(METROLINK);
    for (is_dlc, page, count) in [
        (true, METROLINK, 1),
        (false, METROLINK, 2),
        (true, HOLIDAY, 2),
    ] {
        let mut db = configured();
        let second = GiveawayItem {
            is_dlc,
            ..gp.clone()
        };
        db.cache_redirect(&fsk.url, Some(METROLINK), None).unwrap();
        assert_eq!(discover(&mut db, &fsk).len(), 1);
        assert_eq!(discover(&mut db, &second).len(), 1);
        db.apply_resolved_url(&second.url, page).unwrap();
        assert_eq!(db.notifications().unwrap().len(), count);
        assert_eq!(db.pending_notifications().unwrap().len(), count);
    }
}
