use giveaway_scout_core::{
    AppSettings, AutostartTarget, DataCounts, Database, GiveawaySource, InitialSyncMode,
    StorageError, parse_givee_club,
};
use rusqlite::Connection;

#[test]
fn marks_all_notifications_read() {
    let (_directory, database) = populated_database();
    let count = database.counts().unwrap().unread_notifications;
    assert!(count > 0);
    assert_eq!(database.mark_all_notifications_read().unwrap(), count);
    assert_eq!(database.counts().unwrap().unread_notifications, 0);
    assert_eq!(database.mark_all_notifications_read().unwrap(), 0);
}

#[test]
fn clearing_giveaway_data_keeps_settings_and_allows_a_fresh_baseline() {
    let (_directory, mut database) = populated_database();
    let mut settings_before = database.settings().unwrap();
    settings_before.source_display_order = Some(vec![GiveawaySource::SteamDb]);
    database.update_settings(&settings_before).unwrap();
    assert!(database.data_size_bytes().unwrap() > 0);

    database.clear_giveaway_data().unwrap();

    assert_eq!(database.counts().unwrap(), DataCounts::default());
    assert_eq!(database.settings().unwrap(), settings_before);
    assert!(database.data_size_bytes().unwrap() > 0);
    assert!(!database.initial_sync_choice_required().unwrap());
}

#[test]
fn fresh_profile_source_defaults_require_a_valid_country_for_epic() {
    for (suggested_country, expected_country) in [
        (Some("FR"), Some("FR")),
        (Some("001"), None),
        (Some("ZZ"), None),
        (None, None),
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("giveaway-scout.db");
        let (database, recovery) =
            Database::open_with_recovery_and_epic_country(&path, suggested_country).unwrap();
        assert!(recovery.is_none());
        let settings = database.settings().unwrap();
        assert_eq!(settings.epic_games_country.as_deref(), expected_country);
        for source in GiveawaySource::ALL {
            let enabled = match source {
                GiveawaySource::EpicGamesStore => expected_country.is_some(),
                GiveawaySource::SteamNews => false,
                GiveawaySource::Fanatical => cfg!(any(windows, target_os = "linux")),
                _ => true,
            };
            assert_eq!(settings.allows_source(source), enabled, "{source:?}");
        }
    }
}

#[test]
fn reopening_with_another_region_keeps_stored_source_choices() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("giveaway-scout.db");
    let (database, _) = Database::open_with_recovery_and_epic_country(&path, Some("FR")).unwrap();
    let mut settings = database.settings().unwrap();
    settings.gamer_power_enabled = false;
    settings.steam_db_enabled = false;
    settings.fanatical_enabled = false;
    settings.epic_games_store_enabled = false;
    settings.zeros_enabled = true;
    database.update_settings(&settings).unwrap();
    drop(database);

    let (database, _) = Database::open_with_recovery_and_epic_country(&path, Some("DE")).unwrap();
    assert_eq!(database.settings().unwrap(), settings);
}

#[test]
fn new_profile_startup_setup_survives_reopen_until_the_first_check_choice() {
    for mode in [InitialSyncMode::Silent, InitialSyncMode::NotifyCurrent] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("giveaway-scout.db");
        let database = Database::open(&path).unwrap();
        assert!(database.startup_setup_pending().unwrap());
        let mut settings = database.settings().unwrap();
        assert!(!settings.start_at_login);
        assert!(!settings.start_in_tray);
        assert!(!settings.keep_running_in_tray);
        settings.language_code = Some("en".to_owned());
        database.update_settings(&settings).unwrap();
        drop(database);

        let database = Database::open(&path).unwrap();
        assert!(database.startup_setup_pending().unwrap());
        assert!(database.initial_sync_choice_required().unwrap());
        settings.initial_sync_mode = Some(mode);
        database.update_settings(&settings).unwrap();
        drop(database);

        let database = Database::open(&path).unwrap();
        assert!(!database.startup_setup_pending().unwrap());
        assert!(!database.initial_sync_choice_required().unwrap());
        assert_eq!(database.settings().unwrap(), settings);
        database.update_settings(&AppSettings::default()).unwrap();
        assert!(!database.startup_setup_pending().unwrap());
    }
}

#[test]
fn startup_setting_changes_consume_pending_setup() {
    for settings in [
        AppSettings {
            start_at_login: true,
            ..AppSettings::default()
        },
        AppSettings {
            autostart_target: AutostartTarget::Cli,
            ..AppSettings::default()
        },
        AppSettings {
            start_in_tray: true,
            ..AppSettings::default()
        },
        AppSettings {
            keep_running_in_tray: true,
            ..AppSettings::default()
        },
    ] {
        let database = Database::open_in_memory().unwrap();
        assert!(database.startup_setup_pending().unwrap());
        database.update_settings(&settings).unwrap();
        assert!(!database.startup_setup_pending().unwrap());
        assert!(database.initial_sync_choice_required().unwrap());
    }
}

#[test]
fn failed_first_check_choice_keeps_startup_setup_pending() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("giveaway-scout.db");
    let database = Database::open(&path).unwrap();
    let original = database.settings().unwrap();
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER reject_initial_policy BEFORE INSERT ON source_initial_policy
             BEGIN SELECT RAISE(FAIL, 'test policy write failure'); END;",
        )
        .unwrap();
    let mut attempted = original.clone();
    attempted.initial_sync_mode = Some(InitialSyncMode::Silent);
    assert!(database.update_settings(&attempted).is_err());
    assert_eq!(database.settings().unwrap(), original);
    assert!(database.startup_setup_pending().unwrap());
}

#[test]
fn clearing_giveaway_data_consumes_pending_setup_without_a_first_check_choice() {
    let mut database = Database::open_in_memory().unwrap();
    assert!(database.startup_setup_pending().unwrap());
    database.clear_giveaway_data().unwrap();
    assert!(!database.startup_setup_pending().unwrap());
    assert!(!database.initial_sync_choice_required().unwrap());
}

#[test]
fn source_display_order_survives_reopen_and_settings_updates_without_the_field() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("giveaway-scout.db");
    let database = Database::open(&path).unwrap();
    let mut settings = database.settings().unwrap();
    assert_eq!(settings.source_display_order, Some(Vec::new()));

    let order = vec![GiveawaySource::SteamDb, GiveawaySource::FreeSteamKeys];
    let mut with_duplicate = order.clone();
    with_duplicate.push(GiveawaySource::SteamDb);
    settings.source_display_order = Some(with_duplicate);
    settings.source_check_intervals.givee_club = 47;
    settings.zeros_enabled = false;
    database.update_settings(&settings).unwrap();
    drop(database);

    let database = Database::open(&path).unwrap();
    let saved = database.settings().unwrap();
    assert_eq!(saved.source_display_order, Some(order.clone()));
    assert_eq!(saved.source_check_intervals.givee_club, 47);
    assert!(!saved.zeros_enabled);

    let mut legacy_json = serde_json::to_value(&saved).unwrap();
    legacy_json
        .as_object_mut()
        .unwrap()
        .remove("sourceDisplayOrder");
    legacy_json["languageCode"] = "en".into();
    let legacy: AppSettings = serde_json::from_value(legacy_json).unwrap();
    assert_eq!(legacy.source_display_order, None);
    database.update_settings(&legacy).unwrap();
    let mut saved = database.settings().unwrap();
    assert_eq!(saved.source_display_order, Some(order));
    assert_eq!(saved.language_code.as_deref(), Some("en"));

    saved.source_display_order = Some(Vec::new());
    database.update_settings(&saved).unwrap();
    drop(database);
    let connection = Connection::open(&path).unwrap();
    let has_saved_order: bool = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM app_metadata WHERE key = 'source_display_order')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(!has_saved_order);
    let reopened = Database::open(&path).unwrap();
    assert_eq!(reopened.settings().unwrap(), saved);
}

#[test]
fn source_display_order_ignores_invalid_entries_in_existing_profiles() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("giveaway-scout.db");
    let database = Database::open(&path).unwrap();
    let connection = Connection::open(&path).unwrap();
    for (raw, expected) in [
        (
            r#"["steamDb","retiredSource",false,"freeSteamKeys","steamDb"]"#,
            vec![GiveawaySource::SteamDb, GiveawaySource::FreeSteamKeys],
        ),
        (r#"{"steamDb":1}"#, Vec::new()),
        ("[", Vec::new()),
    ] {
        connection
            .execute(
                "INSERT OR REPLACE INTO app_metadata(key,value) VALUES ('source_display_order', ?1)",
                [raw],
            )
            .unwrap();
        assert_eq!(
            database.settings().unwrap().source_display_order,
            Some(expected)
        );
    }
    connection
        .execute(
            "UPDATE app_metadata SET value = X'FF' WHERE key = 'source_display_order'",
            [],
        )
        .unwrap();
    assert_eq!(
        database.settings().unwrap().source_display_order,
        Some(Vec::new())
    );
}

fn populated_database() -> (tempfile::TempDir, Database) {
    let directory = tempfile::tempdir().unwrap();
    let mut database = Database::open(directory.path().join("giveaway-scout.db")).unwrap();
    let mut settings = database.settings().unwrap();
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    database.update_settings(&settings).unwrap();
    let items = parse_givee_club(include_str!("fixtures/html/givee-club.html")).unwrap();
    database
        .process_discovered_items(&items, &[GiveawaySource::GiveeClub])
        .unwrap();
    (directory, database)
}

#[test]
fn updates_settings_and_rejects_invalid_values() {
    let database = Database::open_in_memory().unwrap();
    let mut settings = database.settings().unwrap();
    settings.check_interval_minutes = 45;
    settings.http_timeout_seconds = 60;
    settings.http_retry_count = 3;
    settings.givee_club_enabled = false;
    settings.language_code = Some("en".to_owned());

    database.update_settings(&settings).unwrap();
    assert_eq!(database.settings().unwrap(), settings);

    settings.check_interval_minutes = 4;
    assert!(matches!(
        database.update_settings(&settings),
        Err(StorageError::InvalidSettings(_))
    ));
    settings.check_interval_minutes = 45;
    settings.http_timeout_seconds = 4;
    assert!(matches!(
        database.update_settings(&settings),
        Err(StorageError::InvalidSettings(_))
    ));
    settings.http_timeout_seconds = 60;
    settings.http_retry_count = 6;
    assert!(matches!(
        database.update_settings(&settings),
        Err(StorageError::InvalidSettings(_))
    ));
    settings.http_retry_count = 3;
    settings.language_code = Some("de".to_owned());
    assert!(matches!(
        database.update_settings(&settings),
        Err(StorageError::InvalidSettings(_))
    ));
}

#[test]
fn migrates_existing_settings_to_network_policy_defaults() {
    let temp = tempfile::tempdir().unwrap();
    let database_path = temp.path().join("giveaway-scout.db");
    let connection = Connection::open(&database_path).unwrap();
    connection
        .execute_batch(
            r#"
            CREATE TABLE settings (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                check_interval_minutes INTEGER NOT NULL,
                givee_club_enabled INTEGER NOT NULL,
                games_for_farm_enabled INTEGER NOT NULL,
                notification_sound_enabled INTEGER NOT NULL,
                start_at_login INTEGER NOT NULL,
                keep_running_in_tray INTEGER NOT NULL,
                language_code TEXT,
                verbose_logging INTEGER NOT NULL,
                updated_at_utc TEXT NOT NULL
            );
            INSERT INTO settings VALUES (1, 45, 1, 0, 1, 0, 1, 'ru', 1, '2026-01-01T00:00:00Z');
            "#,
        )
        .unwrap();
    drop(connection);

    let (database, _) =
        Database::open_with_recovery_and_epic_country(&database_path, Some("FR")).unwrap();
    let settings = database.settings().unwrap();
    assert_eq!(settings.check_interval_minutes, 45);
    assert_eq!(settings.source_display_order, Some(Vec::new()));
    assert_eq!(settings.http_timeout_seconds, 30);
    assert_eq!(settings.http_retry_count, 2);
    assert!(settings.givee_club_enabled);
    assert!(!settings.games_for_farm_enabled);
    assert!(!settings.gamer_power_enabled);
    assert!(!settings.steam_db_enabled);
    assert!(!settings.epic_games_store_enabled);
    assert_eq!(settings.epic_games_country, None);
    assert!(settings.keep_running_in_tray);
    assert_eq!(
        settings.log_levels,
        giveaway_scout_core::LogLevels::default()
    );
    assert_eq!(
        settings.fanatical_enabled,
        cfg!(any(windows, target_os = "linux"))
    );
    assert_eq!(settings.initial_sync_mode, None);
    assert!(database.initial_sync_choice_required().unwrap());
    assert!(!database.startup_setup_pending().unwrap());
}
