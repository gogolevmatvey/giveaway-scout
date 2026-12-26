use giveaway_scout_core::{
    Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, InitialSyncMode,
    MobilePlatforms, sources::parse_gamer_power,
};
use rusqlite::Connection;
use serde_json::json;
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

fn offer(id: u64, platforms: &str) -> GiveawayItem {
    named_offer(id, platforms, "The Dark Meadow (Mobile) Giveaway")
}

fn named_offer(id: u64, platforms: &str, title: &str) -> GiveawayItem {
    let rows = json!([{
        "id": id, "type": "Game", "status": "Active",
        "title": title, "platforms": platforms,
        "open_giveaway_url": format!("https://www.gamerpower.com/open/mobile-{id}-giveaway"),
    }]);
    parse_gamer_power(&rows.to_string()).unwrap().remove(0)
}

fn enable(db: &Database, mobile: bool, epic: bool) {
    let mut settings = db.settings().unwrap();
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    settings.epic_games_country = Some("US".into());
    settings.epic_games_store_enabled = true;
    settings.mobile_games_notifications_enabled = mobile;
    settings.epic_games_notifications_enabled = epic;
    db.update_settings(&settings).unwrap();
}

fn discover(db: &mut Database, item: &GiveawayItem) -> Vec<GiveawayItem> {
    db.process_discovered_items(std::slice::from_ref(item), &[item.source])
        .unwrap()
        .new_items
}

#[test]
fn disabled_by_default_tracks_without_alerts_then_only_new_offers_notify() {
    let mut db = Database::open_in_memory().unwrap();
    assert!(!db.settings().unwrap().mobile_games_notifications_enabled);
    enable(&db, false, true);
    let old = offer(1, "Epic Games Store, Android, iOS");
    assert!(discover(&mut db, &old).is_empty());
    assert!(discover(&mut db, &offer(2, "iOS")).is_empty());
    assert_eq!(db.counts().unwrap().tracked_giveaways, 2);
    assert_eq!(db.counts().unwrap().unread_notifications, 0);
    assert!(db.notifications().unwrap().is_empty());
    assert!(db.pending_notifications().unwrap().is_empty());
    enable(&db, true, true);
    assert!(discover(&mut db, &old).is_empty());
    assert!(discover(&mut db, &offer(2, "Android, iOS")).is_empty());
    let new = offer(3, "Epic Games Store, Android, iOS");
    let found = discover(&mut db, &new);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].title, "The Dark Meadow");
    assert_eq!(found[0].mobile_platforms, MobilePlatforms::Both);
    assert!(discover(&mut db, &new).is_empty());
    // A feed refresh with the store alone must not erase the known devices.
    assert!(discover(&mut db, &offer(3, "Epic Games Store")).is_empty());
    let mut saved = db.pending_notifications().unwrap().remove(0);
    assert_eq!(saved.title, "The Dark Meadow");
    assert_eq!(saved.store, GameStore::EpicGames);
    assert_eq!(saved.mobile_platforms, MobilePlatforms::Both);
    enable(&db, true, false);
    assert!(discover(&mut db, &offer(3, "Android, iOS")).is_empty());
    assert!(db.pending_notifications().unwrap().is_empty());
    enable(&db, true, true);
    assert!(db.pending_notifications().unwrap().is_empty());
    assert!(db.notification_for_delivery(&saved.id).unwrap().is_none());
    saved.delivery_state = "suppressed".into();
    assert_eq!(db.notification_history_page(None).unwrap().items, [saved]);
    assert!(discover(&mut db, &offer(4, "Epic Games Store, Android")).is_empty());
    assert_eq!(
        discover(&mut db, &offer(5, "Epic Games Store, Android")).len(),
        1
    );
    assert_eq!(db.pending_notifications().unwrap().len(), 1);
    assert_eq!(db.notifications().unwrap().len(), 2);
}

#[test]
fn mobile_titles_keep_the_game_name_and_leave_ordinary_pc_names_alone() {
    let mut db = Database::open_in_memory().unwrap();
    enable(&db, true, true);
    for (index, (title, platforms, expected)) in [
        ("Mobile Suit (Android) Giveaway", "Android", "Mobile Suit"),
        ("A Game (iOS) Giveaway", "iOS", "A Game"),
        ("Game X Giveaway", "Android, iOS", "Game X"),
        ("The Giveaway", "Steam, PC", "The Giveaway"),
    ]
    .into_iter()
    .enumerate()
    {
        let item = named_offer(100 + index as u64, platforms, title);
        assert_eq!(discover(&mut db, &item)[0].title, expected);
    }
}

#[test]
fn store_filters_and_mobile_filter_both_apply_and_disabled_alerts_do_not_resume() {
    let mut db = Database::open_in_memory().unwrap();
    enable(&db, true, false);
    assert!(discover(&mut db, &offer(1, "Epic Games Store, Android")).is_empty());
    let ios = offer(2, "iOS");
    let found = discover(&mut db, &ios);
    assert_eq!(found[0].store, GameStore::Unknown);
    assert_eq!(found[0].mobile_platforms, MobilePlatforms::Ios);
    db.apply_resolved_url(&ios.url, "https://store.epicgames.com/p/the-dark-meadow")
        .unwrap();
    let record = db.pending_notifications().unwrap().remove(0);
    assert_eq!(record.mobile_platforms, MobilePlatforms::Ios);
    assert_eq!(record.url, ios.url);
    assert!(
        db.record_notification_delivery_failure(&record.id, "offline")
            .unwrap()
    );
    let pc = offer(3, "PC, Steam, Android");
    assert_eq!(discover(&mut db, &pc).len(), 1);
    enable(&db, false, true);
    assert!(db.notification_for_delivery(&record.id).unwrap().is_none());
    assert!(
        !db.record_notification_delivery_failure(&record.id, "late failure")
            .unwrap()
    );
    enable(&db, true, true);
    assert!(db.notification_for_delivery(&record.id).unwrap().is_none());
    assert!(discover(&mut db, &offer(1, "Epic Games Store, Android")).is_empty());
    let pending = db.pending_notifications().unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].store, GameStore::Steam);
    assert_eq!(db.notifications().unwrap().len(), 2);
    assert_eq!(db.counts().unwrap().unread_notifications, 2);
}

#[test]
fn a_new_pc_edition_is_not_silenced_by_the_phone_edition_even_on_the_same_id() {
    let mut db = Database::open_in_memory().unwrap();
    enable(&db, false, true);
    let phone = offer(3889, "Epic Games Store, Android, iOS");
    let mut mixed = offer(3889, "PC, Epic Games Store, Android, iOS");
    mixed.title = "The Dark Meadow (Epic Games) Giveaway".into();
    assert!(discover(&mut db, &phone).is_empty());
    assert_eq!(discover(&mut db, &mixed).len(), 1);
    enable(&db, true, true);
    assert!(discover(&mut db, &phone).is_empty());
    assert!(discover(&mut db, &mixed).is_empty());
    let history = db.notifications().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].mobile_platforms, MobilePlatforms::None);
}

fn epic_offer() -> GiveawayItem {
    let now = OffsetDateTime::now_utc();
    GiveawayItem {
        source: GiveawaySource::EpicGamesStore,
        source_id: format!("game:offer:{}", (now - Duration::days(1)).unix_timestamp()),
        title: "The Dark Meadow".into(),
        url: "https://store.epicgames.com/p/the-dark-meadow".into(),
        kind: GiveawayKind::Giveaway,
        store: GameStore::EpicGames,
        mobile_platforms: MobilePlatforms::None,
        is_dlc: false,
        details: Some((now + Duration::days(1)).format(&Rfc3339).unwrap()),
    }
}

#[test]
fn shared_epic_product_and_title_do_not_merge_pc_and_phone_in_either_order() {
    let epic = epic_offer();
    let mut phone = offer(3889, "Epic Games Store, Android, iOS");
    phone.title.clone_from(&epic.title);
    for (first, second) in [(&phone, &epic), (&epic, &phone)] {
        for resolved in [false, true] {
            let mut db = Database::open_in_memory().unwrap();
            enable(&db, false, true);
            if resolved {
                db.cache_epic_product_link(&phone.url, &epic.url).unwrap();
            }
            for item in [first, second] {
                assert_eq!(discover(&mut db, item).len(), usize::from(item == &epic));
            }
            let history = db.notifications().unwrap();
            assert_eq!(history.len(), 1);
            assert_eq!(
                history[0].detected_sources,
                [GiveawaySource::EpicGamesStore]
            );
            assert_eq!(history[0].mobile_platforms, MobilePlatforms::None);
            assert_eq!(db.pending_notifications().unwrap(), history);
        }
    }
}

fn downgrade(path: &std::path::Path) {
    Connection::open(path)
        .unwrap()
        .execute_batch(
            "DROP TABLE legacy_gamer_power_devices;
         ALTER TABLE campaign_members DROP COLUMN mobile_platforms;
         ALTER TABLE settings DROP COLUMN mobile_games_notifications_enabled;
         DELETE FROM schema_migrations WHERE version=27;",
        )
        .unwrap();
}

#[test]
fn migration_does_not_repeat_a_delivered_pc_offer_with_a_misleading_mobile_title() {
    for platforms in ["Epic Games Store, PC", "Steam, PC", "Steam"] {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("profile.db");
        let pc = offer(10, platforms);
        let mut db = Database::open(&path).unwrap();
        enable(&db, false, true);
        assert_eq!(discover(&mut db, &pc).len(), 1);
        let id = db.pending_notifications().unwrap().remove(0).id;
        db.record_notification_delivered(&id).unwrap();
        drop(db);
        downgrade(&path);
        let mut db = Database::open(&path).unwrap();
        assert!(discover(&mut db, &pc).is_empty());
        let history = db.notifications().unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].id, id);
        assert_eq!(history[0].delivery_state, "delivered");
        assert_eq!(history[0].mobile_platforms, MobilePlatforms::None);
        assert_eq!(db.counts().unwrap().tracked_giveaways, 1);
        assert!(db.pending_notifications().unwrap().is_empty());
    }
}

#[test]
fn fresh_devices_correct_an_unlabelled_legacy_offer_without_replaying_it() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("profile.db");
    let mut db = Database::open(&path).unwrap();
    enable(&db, false, true);
    let phone = named_offer(99, "Epic Games Store, Android", "Game X");
    let old = GiveawayItem {
        mobile_platforms: MobilePlatforms::None,
        is_dlc: false,
        ..phone.clone()
    };
    assert_eq!(discover(&mut db, &old).len(), 1);
    let id = db.pending_notifications().unwrap().remove(0).id;
    drop(db);
    downgrade(&path);
    let mut db = Database::open(&path).unwrap();
    assert!(db.pending_notifications().unwrap().is_empty());
    db.process_discovered_items(&[], &[GiveawaySource::GiveeClub])
        .unwrap();
    assert!(db.notification_for_delivery(&id).unwrap().is_none());
    assert!(discover(&mut db, &phone).is_empty());
    enable(&db, true, true);
    assert!(discover(&mut db, &phone).is_empty());
    let history = db.notifications().unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].id, id);
    assert_eq!(history[0].mobile_platforms, MobilePlatforms::Android);
    assert_eq!(history[0].delivery_state, "suppressed");
    assert_eq!(db.counts().unwrap().tracked_giveaways, 1);
    assert!(db.pending_notifications().unwrap().is_empty());
}

#[test]
fn legacy_pending_pc_items_are_released_after_the_first_successful_gamer_power_poll() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("profile.db");
    let pc = named_offer(1, "PC, Steam", "Game X");
    let mut db = Database::open(&path).unwrap();
    enable(&db, false, true);
    assert_eq!(discover(&mut db, &pc).len(), 1);
    let record = db.pending_notifications().unwrap().remove(0);
    drop(db);
    downgrade(&path);
    let mut db = Database::open(&path).unwrap();
    assert!(db.pending_notifications().unwrap().is_empty());
    enable(&db, true, true);
    assert_eq!(
        db.pending_notifications().unwrap(),
        std::slice::from_ref(&record)
    );
    enable(&db, false, true);
    assert!(db.notification_for_delivery(&record.id).unwrap().is_none());
    db.process_discovered_items(&[], &[GiveawaySource::GamerPower])
        .unwrap();
    drop(db);
    let db = Database::open(&path).unwrap();
    assert_eq!(db.pending_notifications().unwrap(), [record]);
}

#[test]
fn clearing_history_also_clears_legacy_device_hints_across_restarts() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("profile.db");
    let mut db = Database::open(&path).unwrap();
    enable(&db, false, true);
    let pc = named_offer(99, "PC, Epic Games Store", "Game X");
    assert_eq!(discover(&mut db, &pc).len(), 1);
    drop(db);
    downgrade(&path);
    let mut db = Database::open(&path).unwrap();
    db.clear_giveaway_data().unwrap();
    drop(db);
    let mut db = Database::open(&path).unwrap();
    let stale = Connection::open(&path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM legacy_gamer_power_devices",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap();
    assert_eq!(stale, 0);
    let phone = named_offer(99, "Android", "Game X");
    assert!(discover(&mut db, &phone).is_empty());
    assert_eq!(db.counts().unwrap().tracked_giveaways, 1);
    assert!(db.notifications().unwrap().is_empty());
}

#[test]
fn missing_devices_keep_the_phone_edition_until_the_feed_explicitly_adds_pc() {
    let mut db = Database::open_in_memory().unwrap();
    enable(&db, false, true);
    let phone = named_offer(99, "Epic Games Store, Android", "Game X");
    let store_only = named_offer(99, "Epic Games Store", "Game X");
    assert!(discover(&mut db, &phone).is_empty());
    assert!(discover(&mut db, &store_only).is_empty());
    enable(&db, true, true);
    assert!(discover(&mut db, &store_only).is_empty());
    assert_eq!(db.counts().unwrap().tracked_giveaways, 1);
    assert!(db.notifications().unwrap().is_empty());
    let pc = named_offer(99, "Epic Games Store, PC", "Game X");
    assert_eq!(discover(&mut db, &pc).len(), 1);
    assert!(discover(&mut db, &store_only).is_empty());
    assert_eq!(db.notifications().unwrap().len(), 1);
}

#[test]
fn migration_separates_an_old_mobile_alias_without_suppressing_the_pc_card() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("profile.db");
    let mut db = Database::open(&path).unwrap();
    enable(&db, false, true);
    let epic = epic_offer();
    let phone = offer(3889, "Epic Games Store, Android, iOS");
    let legacy = GiveawayItem {
        mobile_platforms: MobilePlatforms::None,
        is_dlc: false,
        ..phone.clone()
    };
    db.cache_epic_product_link(&legacy.url, &epic.url).unwrap();
    assert_eq!(discover(&mut db, &legacy).len(), 1);
    assert!(discover(&mut db, &epic).is_empty());
    let original = db.pending_notifications().unwrap().remove(0);
    assert_eq!(original.detected_sources.len(), 2);
    drop(db);
    downgrade(&path);
    let mut db = Database::open(&path).unwrap();
    let pc = db.notification_for_delivery(&original.id).unwrap().unwrap();
    assert_eq!(pc.url, epic.url);
    assert_eq!(pc.mobile_platforms, MobilePlatforms::None);
    assert_eq!(pc.detected_sources, [GiveawaySource::EpicGamesStore]);
    enable(&db, true, true);
    assert!(discover(&mut db, &phone).is_empty());
    assert!(discover(&mut db, &epic).is_empty());
    assert_eq!(db.notifications().unwrap(), [pc]);
}

#[test]
fn migration_keeps_ids_read_status_and_silent_history_then_enriches_from_fresh_feed() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("profile.db");
    let phone = offer(3889, "Epic Games Store, Android, iOS");
    let legacy = GiveawayItem {
        mobile_platforms: MobilePlatforms::None,
        is_dlc: false,
        ..phone.clone()
    };
    let mut db = Database::open(&path).unwrap();
    enable(&db, false, true);
    assert_eq!(discover(&mut db, &legacy).len(), 1);
    let pending_id = db.pending_notifications().unwrap().remove(0).id;
    let old = GiveawayItem {
        mobile_platforms: MobilePlatforms::None,
        is_dlc: false,
        ..offer(2, "Epic Games Store")
    };
    assert_eq!(discover(&mut db, &old).len(), 1);
    let old_id = db.notifications().unwrap().remove(0).id;
    db.record_notification_delivered(&old_id).unwrap();
    db.mark_notification_read(&old_id).unwrap();
    let read = db.notification(&old_id).unwrap().unwrap().read_at_utc;
    assert!(read.is_some());
    drop(db);
    downgrade(&path);
    let mut db = Database::open(&path).unwrap();
    assert!(!db.settings().unwrap().mobile_games_notifications_enabled);
    assert_eq!(db.notifications().unwrap().len(), 2);
    let receipt = db.notification(&old_id).unwrap().unwrap();
    assert_eq!(receipt.read_at_utc, read);
    assert_eq!(receipt.delivery_state, "delivered");
    assert_eq!(receipt.mobile_platforms, MobilePlatforms::Mobile);
    assert_eq!(receipt.title, "The Dark Meadow");
    enable(&db, true, true);
    assert!(db.pending_notifications().unwrap().is_empty());
    assert!(discover(&mut db, &phone).is_empty());
    drop(db);
    let db = Database::open(&path).unwrap();
    let refreshed = db.notification(&pending_id).unwrap().unwrap();
    assert_eq!(refreshed.mobile_platforms, MobilePlatforms::Both);
    assert_eq!(refreshed.delivery_state, "suppressed");
    assert!(refreshed.read_at_utc.is_none());
    assert_eq!(db.counts().unwrap().tracked_giveaways, 2);
    assert!(db.pending_notifications().unwrap().is_empty());
}
