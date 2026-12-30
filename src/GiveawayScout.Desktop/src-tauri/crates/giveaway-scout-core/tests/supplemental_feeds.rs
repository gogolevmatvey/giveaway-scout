use giveaway_scout_core::{
    Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, InitialSyncMode,
    SourceCheckResult, SourceFailure, SourceFailureReason, StorageError,
    apply_source_check_in_batch, apply_supplement_in_batch,
    monitoring::apply_source_feeds_in_batch,
};
use rusqlite::Connection;
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

const GP: GiveawaySource = GiveawaySource::GamerPower;
const EPIC: GiveawaySource = GiveawaySource::EpicGamesStore;

#[tokio::test]
#[ignore = "manual read-only check of the public DLC feeds"]
async fn live_dlc_feeds_parse_without_a_profile() {
    let fetcher = giveaway_scout_core::HttpPageFetcher::new().unwrap();
    for source in [GP, GiveawaySource::FreeSteamKeys] {
        let feed = giveaway_scout_core::monitoring::check_dlc_feed(&fetcher, source).await;
        assert_eq!(feed.checked_sources, [source]);
        assert!(feed.failures.is_empty(), "{:?}", feed.failures);
        assert!(
            feed.items
                .iter()
                .all(|item| item.source == source && item.is_dlc)
        );
        println!("{source:?}: {} eligible", feed.items.len());
        for item in feed.items {
            println!("{:?} {:?}", item.store, item.title);
        }
    }
}

fn configure(db: &Database, dlc: bool) {
    configure_with_mode(db, dlc, InitialSyncMode::NotifyCurrent);
}

fn configure_with_mode(db: &Database, dlc: bool, mode: InitialSyncMode) {
    let mut settings = db.settings().unwrap();
    settings.initial_sync_mode = Some(mode);
    settings.gamer_power_enabled = true;
    settings.epic_games_country = Some("RU".into());
    settings.epic_games_store_enabled = true;
    settings.dlc_notifications_enabled = dlc;
    db.update_settings(&settings).unwrap();
}

fn item(id: &str, dlc: bool) -> GiveawayItem {
    GiveawayItem {
        source: GP,
        source_id: id.into(),
        title: format!("Product {id}"),
        url: format!("https://www.gamerpower.com/open/product-{id}"),
        kind: GiveawayKind::Giveaway,
        store: GameStore::Steam,
        mobile_platforms: Default::default(),
        is_dlc: dlc,
        details: None,
    }
}

fn success(source: GiveawaySource, items: &[GiveawayItem]) -> SourceCheckResult {
    SourceCheckResult {
        checked_sources: vec![source],
        items: items.to_vec(),
        failures: vec![],
    }
}

fn failure(source: GiveawaySource) -> SourceCheckResult {
    SourceCheckResult {
        failures: vec![SourceFailure {
            source,
            reason: SourceFailureReason::Timeout,
            message: "timeout".into(),
        }],
        ..success(source, &[])
    }
}

#[test]
fn resuming_steam_waits_for_each_gamer_power_feed_without_muting_other_stores() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("test.db");
    let mut db = Database::open(&path).unwrap();
    configure(&db, true);
    apply_source_feeds_in_batch(&mut db, success(GP, &[]), Some(success(GP, &[])), 1).unwrap();
    let mut settings = db.settings().unwrap();
    settings.steam_notifications_enabled = false;
    db.update_settings(&settings).unwrap();
    settings.steam_notifications_enabled = true;
    db.update_settings(&settings).unwrap();
    let result =
        apply_source_feeds_in_batch(&mut db, success(GP, &[]), Some(failure(GP)), 2).unwrap();
    assert_eq!(result.failures.len(), 1);
    drop(db);
    let mut db = Database::open(&path).unwrap();
    let mut gog = item("103", true);
    gog.store = GameStore::Gog;
    let result = apply_source_feeds_in_batch(
        &mut db,
        success(GP, &[item("101", false)]),
        Some(success(GP, &[item("102", true), gog.clone()])),
        3,
    )
    .unwrap();
    assert_eq!(result.new_items, [item("101", false), gog]);
    let result = apply_source_feeds_in_batch(
        &mut db,
        success(GP, &[]),
        Some(success(GP, &[item("102", true), item("104", true)])),
        4,
    )
    .unwrap();
    assert_eq!(result.new_items, [item("104", true)]);
}

#[test]
fn v29_and_v30_upgrades_baseline_new_feeds_only_after_success() {
    for version in [29, 30] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("test.db");
        let mut db = Database::open(&path).unwrap();
        configure(&db, false);
        db.process_discovered_items(&[item("1", false)], &[GP])
            .unwrap();
        let record = db.notifications().unwrap().remove(0);
        db.mark_notification_read(&record.id).unwrap();
        let history = db.notifications().unwrap();
        drop(db);
        let sql = Connection::open(&path).unwrap();
        sql.execute_batch(
            "ALTER TABLE settings DROP COLUMN dlc_notifications_enabled;
                           ALTER TABLE campaign_members DROP COLUMN is_dlc;",
        )
        .unwrap();
        sql.execute("DELETE FROM schema_migrations WHERE version>?1", [version])
            .unwrap();
        if version == 29 {
            sql.execute_batch("DROP TABLE origin_waits;").unwrap();
        }
        drop(sql);
        let mut db = Database::open(&path).unwrap();
        assert_eq!(db.notifications().unwrap(), history);
        assert!(!db.settings().unwrap().dlc_notifications_enabled);
        configure(&db, true);
        let result = apply_source_feeds_in_batch(
            &mut db,
            success(GP, &[item("2", false)]),
            Some(failure(GP)),
            1,
        )
        .unwrap();
        assert_eq!(result.new_items.len(), 1);
        assert_eq!(result.failures.len(), 1);
        let old = item("3", true);
        let result = apply_source_feeds_in_batch(
            &mut db,
            failure(GP),
            Some(success(GP, std::slice::from_ref(&old))),
            2,
        )
        .unwrap();
        assert!(result.new_items.is_empty());
        drop(db);
        let mut db = Database::open(&path).unwrap();
        assert!(db.settings().unwrap().dlc_notifications_enabled);
        let result = apply_source_feeds_in_batch(
            &mut db,
            failure(GP),
            Some(success(GP, &[old, item("4", true)])),
            3,
        )
        .unwrap();
        assert_eq!(result.new_items, [item("4", true)]);
        assert_eq!(db.notifications().unwrap().len(), 3);
    }
}

#[test]
fn disabled_dlc_does_not_queue_or_replay_and_preserves_history() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db, false);
    let skipped = item("1", true);
    db.process_discovered_items(std::slice::from_ref(&skipped), &[GP])
        .unwrap();
    assert!(db.notifications().unwrap().is_empty());
    configure(&db, true);
    let found = db
        .process_discovered_items(&[skipped, item("2", true), item("3", false)], &[GP])
        .unwrap();
    assert_eq!(found.new_items.len(), 2);
    let receipt = db
        .pending_notifications()
        .unwrap()
        .into_iter()
        .find(|r| r.is_dlc)
        .unwrap();
    assert_eq!(
        receipt.platform_display_name(false).as_deref(),
        Some("Steam · DLC")
    );
    configure(&db, false);
    assert!(db.notification_for_delivery(&receipt.id).unwrap().is_none());
    configure(&db, true);
    assert_eq!(db.pending_notifications().unwrap().len(), 1);
    assert_eq!(
        db.notification(&receipt.id)
            .unwrap()
            .unwrap()
            .delivery_state,
        "suppressed"
    );
    let caught_up = apply_source_feeds_in_batch(
        &mut db,
        success(GP, &[]),
        Some(success(GP, &[item("4", true)])),
        4,
    )
    .unwrap();
    assert!(caught_up.new_items.is_empty());
    assert_eq!(db.notifications().unwrap().len(), 2);
}

#[test]
fn enabling_dlc_after_initial_sync_does_not_replay_existing_addons() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db, false);
    db.process_discovered_items(&[], &[GP]).unwrap();
    configure(&db, true);
    let current = item("1", true);
    let first = apply_source_feeds_in_batch(
        &mut db,
        success(GP, &[item("1", false)]),
        Some(success(GP, std::slice::from_ref(&current))),
        1,
    )
    .unwrap();
    assert_eq!(first.new_items, [item("1", false)]);
    let next = apply_source_feeds_in_batch(
        &mut db,
        success(GP, &[]),
        Some(success(GP, &[current, item("2", true)])),
        2,
    )
    .unwrap();
    assert_eq!(next.new_items, [item("2", true)]);
    let history = db.notifications().unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history.iter().filter(|n| n.is_dlc).count(), 1);
}

fn epic_offer(id: &str, now: OffsetDateTime) -> GiveawayItem {
    GiveawayItem {
        source: EPIC,
        store: GameStore::EpicGames,
        source_id: format!(
            "namespace:{id}:{}",
            (now - Duration::hours(2)).unix_timestamp()
        ),
        url: format!("https://store.epicgames.com/p/game-{id}"),
        details: Some((now + Duration::hours(2)).format(&Rfc3339).unwrap()),
        ..item(id, false)
    }
}

#[test]
fn epic_supplement_rejects_mismatched_results_before_recording_a_baseline() {
    let mut db = Database::open_in_memory().unwrap();
    configure_with_mode(&db, false, InitialSyncMode::Silent);
    let first = apply_source_check_in_batch(&mut db, success(EPIC, &[]), Some(1)).unwrap();
    for extra in [
        SourceCheckResult::default(),
        success(GP, &[]),
        success(EPIC, &[item("1", false)]),
        SourceCheckResult {
            checked_sources: vec![EPIC, GP],
            ..Default::default()
        },
        SourceCheckResult {
            checked_sources: vec![EPIC],
            ..failure(GP)
        },
    ] {
        assert!(matches!(
            apply_supplement_in_batch(&mut db, first.clone(), extra, EPIC, 1),
            Err(StorageError::InvalidDiscoveryBatch)
        ));
    }
    let active = success(EPIC, &[epic_offer("1", OffsetDateTime::now_utc())]);
    let applied = apply_supplement_in_batch(&mut db, first, active, EPIC, 1).unwrap();
    assert!(applied.new_items.is_empty());
    assert!(db.notifications().unwrap().is_empty());
}

#[test]
fn epic_silent_baseline_advances_on_empty_or_populated_supplement_but_not_failure() {
    let now = OffsetDateTime::now_utc();
    for extra in [
        success(EPIC, &[]),
        success(EPIC, &[epic_offer("1", now)]),
        SourceCheckResult {
            items: vec![epic_offer("partial", now)],
            ..failure(EPIC)
        },
        failure(EPIC),
    ] {
        let mut db = Database::open_in_memory().unwrap();
        configure_with_mode(&db, false, InitialSyncMode::Silent);
        let first = apply_source_check_in_batch(
            &mut db,
            success(EPIC, &[epic_offer("weekly", now)]),
            Some(1),
        )
        .unwrap();
        let first = apply_supplement_in_batch(&mut db, first, extra, EPIC, 1).unwrap();
        assert!(first.new_items.is_empty());
        assert!(db.notifications().unwrap().is_empty());
        let next = apply_source_check_in_batch(&mut db, success(EPIC, &[]), Some(2)).unwrap();
        let next = apply_supplement_in_batch(
            &mut db,
            next,
            success(EPIC, &[epic_offer("2", now)]),
            EPIC,
            2,
        )
        .unwrap();
        assert_eq!(next.new_items.len(), usize::from(first.failures.is_empty()));
        assert_eq!(db.notifications().unwrap().len(), next.new_items.len());
    }
}

#[test]
fn epic_products_and_weekly_feed_share_one_notification_and_survive_independent_failures() {
    let mut db = Database::open_in_memory().unwrap();
    configure(&db, true);
    let now = OffsetDateTime::now_utc();
    let epic = |id: &str| epic_offer(id, now);
    let primary = success(EPIC, &[epic("1")]);
    let result = apply_source_feeds_in_batch(&mut db, primary.clone(), Some(primary), 1).unwrap();
    assert_eq!(result.new_items.len(), 1);
    for (primary, extra) in [
        (success(EPIC, &[epic("2")]), failure(EPIC)),
        (failure(EPIC), success(EPIC, &[epic("3")])),
    ] {
        let result = apply_source_feeds_in_batch(&mut db, primary, Some(extra), 2).unwrap();
        assert_eq!(result.new_items.len(), 1);
        assert_eq!(result.failures.len(), 1);
    }
    assert_eq!(db.pending_notifications().unwrap().len(), 3);

    let mut settings = db.settings().unwrap();
    settings.epic_games_notifications_enabled = false;
    db.update_settings(&settings).unwrap();
    settings.epic_games_notifications_enabled = true;
    db.update_settings(&settings).unwrap();
    assert!(db.pending_notifications().unwrap().is_empty());
    let resumed =
        apply_source_feeds_in_batch(&mut db, failure(EPIC), Some(success(EPIC, &[epic("4")])), 3)
            .unwrap();
    assert!(resumed.new_items.is_empty());
    let next = apply_source_feeds_in_batch(
        &mut db,
        success(EPIC, &[epic("5")]),
        Some(success(EPIC, &[epic("6")])),
        4,
    )
    .unwrap();
    assert_eq!(next.new_items, [epic("6")]);
    assert_eq!(db.notifications().unwrap().len(), 4);
}

#[test]
fn vaulted_weekly_offer_and_product_offer_share_only_the_same_product_and_period() {
    let start = OffsetDateTime::now_utc() - Duration::hours(2);
    let weekly = GiveawayItem {
        source: EPIC,
        store: GameStore::EpicGames,
        source_id: format!("vault:card:{}", start.unix_timestamp()),
        url: "https://store.epicgames.com/p/game-1".into(),
        details: Some((start + Duration::days(1)).format(&Rfc3339).unwrap()),
        ..item("1", false)
    };
    let product = GiveawayItem {
        source_id: format!("publisher:game:{}", start.unix_timestamp()),
        ..weekly.clone()
    };
    for product_first in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("test.db");
        let mut db = Database::open(&path).unwrap();
        configure(&db, false);
        let primary = success(EPIC, std::slice::from_ref(&weekly));
        let extra = success(EPIC, std::slice::from_ref(&product));
        let weekly_feed = if product_first {
            failure(EPIC)
        } else {
            primary.clone()
        };
        let first = apply_source_check_in_batch(&mut db, weekly_feed, Some(1)).unwrap();
        if !product_first {
            let pending = db.pending_notifications().unwrap();
            assert_eq!(pending.len(), 1);
            db.record_notification_delivered(&pending[0].id).unwrap();
        }
        let first = apply_supplement_in_batch(&mut db, first, extra.clone(), EPIC, 1).unwrap();
        assert_eq!(first.new_items.len(), 1);
        assert_eq!(
            db.pending_notifications().unwrap().len(),
            usize::from(product_first)
        );
        let original = db.notifications().unwrap().remove(0);
        db.mark_notification_read(&original.id).unwrap();
        drop(db);
        let mut db = Database::open(&path).unwrap();
        let again = apply_source_feeds_in_batch(&mut db, primary, Some(extra), 2).unwrap();
        assert!(again.new_items.is_empty());
        let history = db.notifications().unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].id, original.id);
        assert!(history[0].read_at_utc.is_some());

        let distinct = [
            GiveawayItem {
                source_id: format!("publisher:other:{}", start.unix_timestamp()),
                url: "https://store.epicgames.com/p/game-2".into(),
                ..weekly.clone()
            },
            GiveawayItem {
                source_id: format!("publisher:later:{}", start.unix_timestamp() + 1),
                ..weekly.clone()
            },
            GiveawayItem {
                source_id: format!("publisher:short:{}", start.unix_timestamp()),
                details: Some((start + Duration::hours(12)).format(&Rfc3339).unwrap()),
                ..weekly.clone()
            },
        ];
        assert_eq!(
            db.process_discovered_items(&distinct, &[EPIC])
                .unwrap()
                .new_items
                .len(),
            3
        );
    }
}
