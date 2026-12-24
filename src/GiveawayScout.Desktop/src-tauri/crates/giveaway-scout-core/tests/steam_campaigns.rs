use giveaway_scout_core::{
    Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, InitialSyncMode,
    SourceCheckResult, apply_source_check_in_batch,
};
use rusqlite::Connection;
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

const TITLE: &str = "Call of Juarez: Gunslinger";
const STEAM: &str = "https://store.steampowered.com/app/204450/";
const DESTINATION: &str = "https://store.steampowered.com/app/204450/Call_of_Juarez_Gunslinger/";
const FSK: &str = "https://www.freesteamkeys.com/open/call-of-juarez-gunslinger";
const GP: &str = "https://www.gamerpower.com/open/call-of-juarez-gunslinger";

fn configure(database: &Database) {
    let mut settings = database.settings().unwrap();
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    settings.steam_db_enabled = true;
    settings.free_steam_keys_enabled = true;
    settings.gamer_power_enabled = true;
    database.update_settings(&settings).unwrap();
}

fn listing(source: GiveawaySource, id: &str, url: &str) -> GiveawayItem {
    GiveawayItem {
        source,
        source_id: id.to_owned(),
        title: format!("{TITLE} (Steam) Giveaway"),
        url: url.to_owned(),
        kind: GiveawayKind::Giveaway,
        store: GameStore::Steam,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    }
}

fn offer(package: u64) -> GiveawayItem {
    let mut item = listing(GiveawaySource::SteamDb, &format!("204450:{package}"), STEAM);
    item.title = TITLE.to_owned();
    item.details = Some(
        (OffsetDateTime::now_utc() + Duration::days(1))
            .format(&Rfc3339)
            .unwrap(),
    );
    item
}

fn discover(database: &mut Database, batch: u64, item: &GiveawayItem) -> Vec<GiveawayItem> {
    apply_source_check_in_batch(
        database,
        SourceCheckResult {
            checked_sources: vec![item.source],
            items: vec![item.clone()],
            failures: vec![],
        },
        Some(batch),
    )
    .unwrap()
    .new_items
}

#[test]
fn gunslinger_uses_steamdb_link_and_deadline_in_both_arrival_orders() {
    let official = offer(1_929_633);
    let fsk = listing(GiveawaySource::FreeSteamKeys, "288", FSK);
    let gp = listing(GiveawaySource::GamerPower, "1302", GP);
    for aggregate_first in [false, true] {
        let mut database = Database::open_in_memory().unwrap();
        configure(&database);
        for item in [&fsk, &gp] {
            database
                .cache_redirect(&item.url, Some(DESTINATION), None)
                .unwrap();
        }
        let (first, second) = if aggregate_first {
            (&fsk, &official)
        } else {
            (&official, &fsk)
        };
        assert_eq!(discover(&mut database, 1, first).len(), 1);
        let original_id = database.notifications().unwrap()[0].id.clone();
        if aggregate_first {
            assert!(
                database
                    .record_notification_delivered(&original_id)
                    .unwrap()
            );
        }
        assert!(discover(&mut database, 1, second).is_empty());
        assert!(discover(&mut database, 1, &gp).is_empty());
        for item in [&fsk, &gp, &official] {
            assert!(discover(&mut database, 2, item).is_empty());
        }

        assert_eq!(
            database.pending_notifications().unwrap().len(),
            usize::from(!aggregate_first)
        );
        assert!(database.mark_notification_read(&original_id).unwrap());
        let records = database.notifications().unwrap();
        let [record] = records.as_slice() else {
            panic!("expected one notification, got {records:?}")
        };
        assert_eq!(record.id, original_id);
        assert_eq!(record.title, TITLE);
        assert_eq!(record.url, STEAM);
        assert_eq!(record.origin_source, Some(GiveawaySource::SteamDb));
        assert_eq!(record.expires_at_utc, official.details);
        assert_eq!(record.detected_sources.len(), 3);
        assert!(record.read_at_utc.is_some());
    }
}

#[test]
fn matching_aggregators_can_gain_a_steamdb_deadline_without_another_delivery() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db);
    let fsk = GiveawayItem {
        title: TITLE.into(),
        ..listing(GiveawaySource::FreeSteamKeys, "288", FSK)
    };
    let gp = listing(GiveawaySource::GamerPower, "1302", GP);
    let official = offer(1_929_633);
    for url in [FSK, GP] {
        db.cache_redirect(url, Some(DESTINATION), None).unwrap();
    }

    assert_eq!(discover(&mut db, 1, &gp).len(), 1);
    let first = db.pending_notifications().unwrap().remove(0);
    db.record_notification_delivered(&first.id).unwrap();
    assert!(discover(&mut db, 1, &fsk).is_empty());
    assert_eq!(db.notifications().unwrap()[0].expires_at_utc, None);
    assert!(discover(&mut db, 1, &official).is_empty());
    assert!(discover(&mut db, 2, &gp).is_empty());
    let cards = db.notifications().unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].id, first.id);
    assert_eq!(cards[0].detected_sources.len(), 3);
    assert_eq!(cards[0].origin_source, Some(GiveawaySource::SteamDb));
    assert_eq!(cards[0].expires_at_utc, official.details);
    assert!(db.pending_notifications().unwrap().is_empty());
}

#[test]
fn a_late_proven_link_reuses_both_activation_ids_and_delivered_state() {
    let mut database = Database::open_in_memory().unwrap();
    configure(&database);
    let gp = listing(GiveawaySource::GamerPower, "1302", GP);
    assert_eq!(discover(&mut database, 1, &gp)[0].url, GP);
    let oldest_id = database.notifications().unwrap()[0].id.clone();
    assert!(database.record_notification_delivered(&oldest_id).unwrap());
    let official = offer(1_929_633);
    assert_eq!(discover(&mut database, 1, &official).len(), 1);
    let official_id = database
        .notifications()
        .unwrap()
        .into_iter()
        .find(|record| record.origin_source == Some(GiveawaySource::SteamDb))
        .unwrap()
        .id;
    assert!(database.mark_notification_read(&official_id).unwrap());
    database.apply_resolved_url(GP, DESTINATION).unwrap();
    assert_eq!(database.notifications().unwrap().len(), 1);
    assert_eq!(database.notifications().unwrap()[0].id, oldest_id);
    assert!(database.pending_notifications().unwrap().is_empty());
    for id in [&oldest_id, &official_id] {
        let record = database.notification(id).unwrap().unwrap();
        assert_eq!(record.url, STEAM);
        assert!(record.read_at_utc.is_some());
        assert_eq!(record.delivery_state, "delivered");
    }
}

#[test]
fn a_reclassified_aggregator_listing_keeps_the_confirmed_steam_history() {
    let mut database = Database::open_in_memory().unwrap();
    configure(&database);
    let official = offer(1_929_633);
    let mut gp = listing(GiveawaySource::GamerPower, "1302", GP);
    database
        .cache_redirect(GP, Some(DESTINATION), None)
        .unwrap();
    assert_eq!(discover(&mut database, 1, &official).len(), 1);
    assert!(discover(&mut database, 1, &gp).is_empty());
    let id = database.notifications().unwrap()[0].id.clone();
    assert!(database.record_notification_delivered(&id).unwrap());

    gp.store = GameStore::Gog;
    gp.url = "https://www.gamerpower.com/open/other-platform-giveaway".to_owned();
    assert!(discover(&mut database, 2, &gp).is_empty());
    let record = database.notification(&id).unwrap().unwrap();
    assert_eq!(record.url, STEAM);
    assert_eq!(record.origin_source, Some(GiveawaySource::SteamDb));
    assert_eq!(record.expires_at_utc, official.details);
    assert_eq!(record.delivery_state, "delivered");
}

#[test]
fn same_app_distinct_packages_and_unproven_destinations_stay_separate() {
    let mut database = Database::open_in_memory().unwrap();
    configure(&database);
    let first = offer(1_929_633);
    let second = offer(999_999);
    let gp = listing(GiveawaySource::GamerPower, "1302", GP);
    let fsk = GiveawayItem {
        title: TITLE.into(),
        ..listing(GiveawaySource::FreeSteamKeys, "288", FSK)
    };
    let other = listing(
        GiveawaySource::FreeSteamKeys,
        "other",
        "https://www.freesteamkeys.com/open/other",
    );
    database
        .cache_redirect(GP, Some(DESTINATION), None)
        .unwrap();
    database
        .cache_redirect(FSK, Some(DESTINATION), None)
        .unwrap();
    database
        .cache_redirect(
            &other.url,
            Some("https://gleam.io/4cb3E/call-of-juarez"),
            None,
        )
        .unwrap();
    database
        .process_discovered_items(&[first, second], &[GiveawaySource::SteamDb])
        .unwrap();
    assert_eq!(discover(&mut database, 1, &gp)[0].url, GP);
    // Both links resolve to the same Steam AppID, but two packages are live.
    assert_eq!(discover(&mut database, 1, &fsk).len(), 1);
    assert_eq!(discover(&mut database, 1, &other).len(), 1);
    let records = database.notifications().unwrap();
    assert_eq!(records.len(), 5);
    assert_eq!(
        records
            .iter()
            .filter(|record| record.origin_source == Some(GiveawaySource::SteamDb))
            .count(),
        2
    );
}

#[test]
fn legacy_history_waits_for_current_evidence_before_reconciling() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("profile.db");
    let mut database = Database::open(&path).unwrap();
    configure(&database);
    let official = offer(1_929_633);
    assert_eq!(discover(&mut database, 1, &official).len(), 1);
    let oldest_id = database.notifications().unwrap()[0].id.clone();
    drop(database);
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "DROP TABLE steam_campaign_observations;
         DELETE FROM schema_migrations WHERE version=22;",
        )
        .unwrap();

    let mut database = Database::open(&path).unwrap();
    let gp = listing(GiveawaySource::GamerPower, "1302", GP);
    database
        .cache_redirect(GP, Some(DESTINATION), None)
        .unwrap();
    assert_eq!(discover(&mut database, 2, &gp).len(), 1);
    assert_eq!(database.notifications().unwrap().len(), 2);
    assert!(discover(&mut database, 2, &official).is_empty());
    assert_eq!(database.notifications().unwrap().len(), 1);
    assert_eq!(database.notifications().unwrap()[0].id, oldest_id);
}

#[test]
fn same_package_after_confirmed_expired_absence_gets_a_new_notification() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("profile.db");
    let mut database = Database::open(&path).unwrap();
    configure(&database);
    let mut old = offer(1_929_633);
    assert_eq!(discover(&mut database, 1, &old).len(), 1);
    let oldest_id = database.notifications().unwrap()[0].id.clone();
    assert!(database.record_notification_delivered(&oldest_id).unwrap());
    // A changed deadline by itself renews current metadata.
    let extended = offer(1_929_633);
    assert!(discover(&mut database, 2, &extended).is_empty());
    drop(database);
    let expired = (OffsetDateTime::now_utc() - Duration::days(1))
        .format(&Rfc3339)
        .unwrap();
    Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE campaigns SET expires_at_utc=?1 WHERE origin_source='steamDb'",
            [&expired],
        )
        .unwrap();
    old.details = Some(expired);
    let mut database = Database::open(&path).unwrap();
    database
        .process_discovered_items(&[], &[GiveawaySource::SteamDb])
        .unwrap();
    assert_eq!(discover(&mut database, 4, &extended).len(), 1);
    let records = database.notifications().unwrap();
    assert_eq!(records.len(), 2);
    let previous = database.notification(&oldest_id).unwrap().unwrap();
    assert_eq!(previous.expires_at_utc, old.details);
    assert_eq!(previous.delivery_state, "delivered");
    let pending = database.pending_notifications().unwrap();
    assert_eq!(pending.len(), 1);
    assert_ne!(pending[0].id, oldest_id);
}
