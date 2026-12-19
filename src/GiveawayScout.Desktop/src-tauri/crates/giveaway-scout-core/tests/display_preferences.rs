use giveaway_scout_core::{AppSettings, Database, DateFormat, TimeFormat};
use rusqlite::Connection;

#[test]
fn profile_defaults_are_used_only_once_and_formats_survive_language_switches() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("preferences.sqlite");
    let new_profile = AppSettings {
        date_format: DateFormat::Ymd,
        time_format: TimeFormat::H12,
        ..AppSettings::default()
    };
    let (db, _) = Database::open_with_profile_defaults(&path, &new_profile, true).unwrap();
    let mut settings = db.settings().unwrap();
    assert_eq!(settings, new_profile);
    assert!(!settings.mobile_games_notifications_enabled);
    settings.date_format = DateFormat::Mdy;
    settings.time_format = TimeFormat::H24;
    settings.mobile_games_notifications_enabled = true;
    for language in ["ru", "en"] {
        settings.language_code = Some(language.into());
        db.update_settings(&settings).unwrap();
        assert_eq!(db.settings().unwrap(), settings);
    }
    drop(db);
    let db = Database::open(&path).unwrap();
    assert_eq!(db.settings().unwrap(), settings);
    let json = serde_json::to_value(&settings).unwrap();
    assert_eq!(json["mobileGamesNotificationsEnabled"], true);
    assert_eq!(json["dateFormat"], "mdy");
    assert_eq!(json["timeFormat"], "h24");
}

#[test]
fn v26_migration_freezes_the_previous_language_based_format_only_once() {
    for (language, system_ru, expected_date, expected_time) in [
        (Some("ru"), false, DateFormat::Dmy, TimeFormat::H24),
        (Some("en"), true, DateFormat::Mdy, TimeFormat::H12),
        (None, false, DateFormat::Mdy, TimeFormat::H12),
        (None, true, DateFormat::Dmy, TimeFormat::H24),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.sqlite");
        let db = Database::open(&path).unwrap();
        let mut settings = db.settings().unwrap();
        settings.language_code = language.map(str::to_owned);
        settings.notification_sound_enabled = false;
        settings.epic_games_country = Some("FR".into());
        db.update_settings(&settings).unwrap();
        drop(db);
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "ALTER TABLE settings DROP COLUMN date_format;
             ALTER TABLE settings DROP COLUMN time_format;
             ALTER TABLE settings DROP COLUMN mobile_games_notifications_enabled;
             DELETE FROM schema_migrations WHERE version=27;",
            )
            .unwrap();
        let defaults = AppSettings {
            date_format: DateFormat::Ymd,
            ..AppSettings::default()
        };
        let (db, _) = Database::open_with_profile_defaults(&path, &defaults, system_ru).unwrap();
        settings.date_format = expected_date;
        settings.time_format = expected_time;
        assert_eq!(db.settings().unwrap(), settings);
        drop(db);
        let (db, _) = Database::open_with_profile_defaults(&path, &defaults, !system_ru).unwrap();
        assert_eq!(db.settings().unwrap(), settings);
    }
}
