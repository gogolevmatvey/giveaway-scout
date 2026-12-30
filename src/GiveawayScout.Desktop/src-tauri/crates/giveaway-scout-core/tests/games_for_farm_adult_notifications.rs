use giveaway_scout_core::{
    AppSettings, Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, InitialSyncMode,
    SourceCheckResult, SourceFailure, SourceFailureReason, apply_source_check,
};
use rusqlite::Connection;

const SOURCE: GiveawaySource = GiveawaySource::GamesForFarm;
const LIST_URL: &str = "https://give.gamesforfarm.com/";

fn hidden_card(app_id: u32, kind: GiveawayKind) -> GiveawayItem {
    GiveawayItem {
        source: SOURCE,
        source_id: format!("hidden18:{}:{app_id}", kind.storage_name()),
        title: kind.hidden_games_for_farm_title(false).to_owned(),
        url: LIST_URL.to_owned(),
        kind,
        store: GameStore::Steam,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    }
}

fn normal_card() -> GiveawayItem {
    GiveawayItem {
        source: SOURCE,
        source_id: "/game?n=1".to_owned(),
        title: "Public giveaway".to_owned(),
        url: format!("{LIST_URL}game?n=1"),
        kind: GiveawayKind::Giveaway,
        store: GameStore::Steam,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    }
}

fn notify_current_in_russian(database: &Database) {
    let mut settings = database.settings().unwrap();
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    settings.language_code = Some("ru".to_owned());
    database.update_settings(&settings).unwrap();
}

#[test]
fn migration_enables_missing_alert_preference_and_preserves_saved_opt_out_and_history() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("profile.db");
    let mut database = Database::open(&path).unwrap();
    let mut settings = database.settings().unwrap();
    assert!(settings.games_for_farm_adult_notifications_enabled);
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    settings.source_check_intervals.games_for_farm = 42;
    database.update_settings(&settings).unwrap();
    database
        .process_discovered_items(&[normal_card()], &[SOURCE])
        .unwrap();
    let history = database.notifications().unwrap();
    drop(database);
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "ALTER TABLE settings DROP COLUMN games_for_farm_adult_notifications_enabled;
             DROP TABLE games_for_farm_adult_seen;
             DELETE FROM schema_migrations WHERE version=17;",
        )
        .unwrap();
    let database = Database::open(&path).unwrap();
    assert_eq!(database.settings().unwrap(), settings);
    assert_eq!(database.notifications().unwrap(), history);
    settings.games_for_farm_adult_notifications_enabled = false;
    database.update_settings(&settings).unwrap();
    drop(database);
    let database = Database::open(&path).unwrap();
    assert_eq!(database.settings().unwrap(), settings);
    assert_eq!(database.notifications().unwrap(), history);
}

#[test]
fn legacy_settings_payload_that_omits_alert_preference_still_deserializes_as_off() {
    let mut old_json = serde_json::to_value(AppSettings::default()).unwrap();
    old_json
        .as_object_mut()
        .unwrap()
        .remove("gamesForFarmAdultNotificationsEnabled");
    assert!(
        !serde_json::from_value::<AppSettings>(old_json)
            .unwrap()
            .games_for_farm_adult_notifications_enabled
    );
}

#[test]
fn baseline_is_silent_and_reappearance_notifies_after_two_successful_misses() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("profile.db");
    let mut database = Database::open(&path).unwrap();
    notify_current_in_russian(&database);
    let baseline = hidden_card(100, GiveawayKind::Giveaway);
    let public = normal_card();
    let first = database
        .process_discovered_items(&[baseline.clone(), public.clone()], &[SOURCE])
        .unwrap();
    assert_eq!(first.new_items, [public]);

    let card = hidden_card(1077410, GiveawayKind::Giveaway);
    let raffle = hidden_card(1077410, GiveawayKind::Raffle);
    let cards = [baseline, card.clone(), card, raffle];
    let new = database
        .process_discovered_items(&cards, &[SOURCE])
        .unwrap()
        .new_items;
    assert_eq!(new.len(), 2);
    assert_eq!(new[0].title, "Новая раздача 18+");
    assert_eq!(new[1].title, "Новый розыгрыш 18+");
    for item in &new {
        assert_eq!(item.url, LIST_URL);
        uuid::Uuid::parse_str(item.source_id.strip_prefix("hidden18:").unwrap()).unwrap();
    }
    assert_eq!(database.notifications().unwrap().len(), 3);
    drop(database);

    let mut database = Database::open(&path).unwrap();
    assert!(
        database
            .process_discovered_items(&cards, &[SOURCE])
            .unwrap()
            .new_items
            .is_empty()
    );
    database.process_discovered_items(&[], &[SOURCE]).unwrap();
    apply_source_check(
        &mut database,
        SourceCheckResult {
            checked_sources: vec![SOURCE],
            failures: vec![SourceFailure {
                source: SOURCE,
                message: "fixture timeout".to_owned(),
                reason: SourceFailureReason::Timeout,
            }],
            ..Default::default()
        },
    )
    .unwrap();
    database
        .process_discovered_items(&[], &[GiveawaySource::GiveeClub])
        .unwrap();
    assert!(
        database
            .process_discovered_items(&cards, &[SOURCE])
            .unwrap()
            .new_items
            .is_empty()
    );
    for _ in 0..2 {
        database.process_discovered_items(&[], &[SOURCE]).unwrap();
    }
    let reappeared = database
        .process_discovered_items(&cards[1..2], &[SOURCE])
        .unwrap();
    assert_eq!(reappeared.new_items.len(), 1);
    assert_ne!(reappeared.new_items[0].source_id, new[0].source_id);
}

#[test]
fn presence_of_a_hidden_kind_protects_only_its_unconfirmed_history() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("profile.db");
    let mut database = Database::open(&path).unwrap();
    notify_current_in_russian(&database);
    database.process_discovered_items(&[], &[SOURCE]).unwrap();
    let cards = [
        hidden_card(100, GiveawayKind::Giveaway),
        hidden_card(101, GiveawayKind::Giveaway),
        hidden_card(102, GiveawayKind::Raffle),
        normal_card(),
    ];
    let new = database
        .process_discovered_items(&cards, &[SOURCE])
        .unwrap()
        .new_items;
    assert_eq!(new.len(), 4);
    for row in database.notifications().unwrap() {
        database.record_notification_delivered(&row.id).unwrap();
        database.mark_notification_read(&row.id).unwrap();
    }

    // The last full check missed all four cards. Seeing just one hidden
    // giveaway cannot tell us which of the two anonymous UUIDs it belongs to.
    let sql = Connection::open(&path).unwrap();
    sql.execute_batch(
        "UPDATE campaign_members SET last_seen=unixepoch('now','-100 days'),
             missing_since=unixepoch('now','-95 days');
         UPDATE cleanup_schedule SET due_at=0;",
    )
    .unwrap();
    let result = database
        .process_discovered_items(&cards[..1], &[SOURCE])
        .unwrap();
    assert!(result.new_items.is_empty());
    assert_eq!(database.cleanup_due().unwrap().unwrap().campaigns, 2);
    let remaining = database.notifications().unwrap();
    assert_eq!(remaining.len(), 2);
    assert!(
        remaining
            .iter()
            .all(|row| row.is_hidden_games_for_farm_adult()
                && row.kind == GiveawayKind::Giveaway.storage_name())
    );

    // A later hidden giveaway should not extend a previously confirmed absence.
    sql.execute_batch(
        "UPDATE campaign_members SET last_seen=unixepoch('now','-100 days'),
             missing_since=unixepoch('now','-95 days'),absent_at=unixepoch('now','-94 days');
         UPDATE cleanup_schedule SET due_at=0;",
    )
    .unwrap();
    let next = hidden_card(103, GiveawayKind::Giveaway);
    let result = database
        .process_discovered_items(&[next], &[SOURCE])
        .unwrap();
    assert_eq!(result.new_items.len(), 1);
    assert_eq!(database.cleanup_due().unwrap().unwrap().campaigns, 2);
    assert_eq!(database.notifications().unwrap().len(), 1);
}

#[test]
fn settings_gate_delivery_and_reset_baseline_without_erasing_history() {
    let mut database = Database::open_in_memory().unwrap();
    notify_current_in_russian(&database);
    database.process_discovered_items(&[], &[SOURCE]).unwrap();
    database
        .process_discovered_items(&[hidden_card(100, GiveawayKind::Giveaway)], &[SOURCE])
        .unwrap();
    let record = database.pending_notifications().unwrap().remove(0);
    assert!(record.is_hidden_games_for_farm_adult());
    assert_eq!(
        record.hidden_games_for_farm_title(false),
        Some("New 18+ giveaway")
    );
    let enabled = database.settings().unwrap();
    for disabled in [
        AppSettings {
            games_for_farm_adult_notifications_enabled: false,
            ..enabled.clone()
        },
        AppSettings {
            games_for_farm_enabled: false,
            ..enabled.clone()
        },
        AppSettings {
            steam_notifications_enabled: false,
            ..enabled.clone()
        },
    ] {
        database.update_settings(&disabled).unwrap();
        assert!(database.pending_notifications().unwrap().is_empty());
        assert!(
            database
                .notification_for_delivery(&record.id)
                .unwrap()
                .is_none()
        );
        let mut expected = record.clone();
        if !disabled.steam_notifications_enabled {
            expected.delivery_state = "suppressed".into();
        }
        assert_eq!(
            database.notifications().unwrap(),
            std::slice::from_ref(&expected)
        );
        database.update_settings(&enabled).unwrap();
        assert_eq!(
            database
                .notification_for_delivery(&record.id)
                .unwrap()
                .is_some(),
            disabled.steam_notifications_enabled
        );
        let id = if disabled.steam_notifications_enabled {
            200
        } else {
            201
        };
        assert!(
            database
                .process_discovered_items(&[hidden_card(id, GiveawayKind::Giveaway)], &[SOURCE])
                .unwrap()
                .new_items
                .is_empty()
        );
        assert_eq!(database.notifications().unwrap(), [expected]);
    }

    let next = database
        .process_discovered_items(
            &[
                hidden_card(201, GiveawayKind::Giveaway),
                hidden_card(202, GiveawayKind::Giveaway),
            ],
            &[SOURCE],
        )
        .unwrap();
    assert_eq!(next.new_items.len(), 1);
    assert!(next.new_items[0].is_hidden_games_for_farm_adult());
    assert_eq!(database.notifications().unwrap().len(), 2);
    assert_eq!(database.pending_notifications().unwrap().len(), 1);

    database.clear_giveaway_data().unwrap();
    assert!(
        database
            .process_discovered_items(&[hidden_card(300, GiveawayKind::Giveaway)], &[SOURCE])
            .unwrap()
            .new_items
            .is_empty()
    );
    assert!(database.notifications().unwrap().is_empty());
}
