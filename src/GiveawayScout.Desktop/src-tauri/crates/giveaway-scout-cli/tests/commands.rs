//! CLI subprocess checks use only isolated profiles and never access a feed,
//! the installed profile, Windows autostart or the user's PATH.
use giveaway_scout_core::{
    Database, GameStore, GiveawayItem, GiveawayKind, GiveawaySource, InitialSyncMode,
    MobilePlatforms, NotificationRecord,
};
use giveaway_scout_platform::ProfileGuard;
use serde_json::Value;
use std::{
    path::Path,
    process::{Command, Output, Stdio},
};

fn cli(profile: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_giveaway-scout-cli"))
        .args(["--json", "--data-dir"])
        .arg(profile)
        .args(arguments)
        .output()
        .unwrap()
}

fn document(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn chromium_install_without_confirmation_does_not_open_a_profile() {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path().join("not-created");
    let result = cli(&profile, &["browser", "install"]);
    assert_eq!(result.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&result.stderr).contains("browser install --confirm"));
    assert!(result.stdout.is_empty());
    assert!(!profile.exists());
}

#[cfg(target_os = "linux")]
#[test]
fn ubuntu_updates_are_managed_by_apt_without_opening_a_profile() {
    let temp = tempfile::tempdir().unwrap();
    let profile = temp.path().join("not-created");
    let check = document(&cli(&profile, &["update", "check"]));
    assert_eq!(check["status"], "managedByApt");
    assert_eq!(check["package"], "giveaway-scout-cli");
    let install = cli(&profile, &["update", "install"]);
    assert_eq!(install.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&install.stderr).contains("APT"));
    assert!(!profile.exists());
}

#[cfg(target_os = "linux")]
#[test]
fn ubuntu_uses_territory_only_when_creating_the_profile() {
    let temp = tempfile::tempdir().unwrap();
    let show = |profile: &str, locale: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_giveaway-scout-cli"))
            .env("LC_ALL", locale)
            .env("LANGUAGE", "en")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .args(["--json", "--data-dir"])
            .arg(temp.path().join(profile))
            .args(["config", "show"])
            .output()
            .unwrap();
        document(&output)
    };
    let neutral = show("empty", "C.UTF-8");
    assert!(neutral["steamCountry"].is_null());
    assert!(neutral["epicGamesCountry"].is_null());
    let selected = show("configured", "ru_RU.UTF-8");
    assert_eq!(selected["steamCountry"], "RU");
    assert_eq!(selected["epicGamesCountry"], "RU");
    document(&cli(
        &temp.path().join("configured"),
        &["config", "set", "steamCountry", "FR"],
    ));
    let later = show("configured", "ro_RO.UTF-8");
    assert_eq!(later["steamCountry"], "FR");
    assert_eq!(later["epicGamesCountry"], "RU");
}

#[test]
fn explicit_startup_choice_counts_even_when_the_setting_already_matches() {
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path();
    let database_path = profile.join("giveaway-scout.db");
    document(&cli(profile, &["config", "set", "verboseLogging", "false"]));
    assert!(
        Database::open(&database_path)
            .unwrap()
            .startup_setup_pending()
            .unwrap()
    );

    let saved = document(&cli(profile, &["config", "set", "startAtLogin", "false"]));
    assert_eq!(saved["startAtLogin"], false);
    let database = Database::open(database_path).unwrap();
    assert!(!database.startup_setup_pending().unwrap());
    assert!(database.initial_sync_choice_required().unwrap());
}

fn notifying_database(profile: &Path) -> Database {
    let database = Database::open(profile.join("giveaway-scout.db")).unwrap();
    let mut settings = database.settings().unwrap();
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    database.update_settings(&settings).unwrap();
    database
}

fn item(source: GiveawaySource, id: &str, store: GameStore, url: &str) -> GiveawayItem {
    GiveawayItem {
        source,
        store,
        source_id: id.into(),
        title: format!("Игра {id}"),
        url: url.into(),
        kind: GiveawayKind::Giveaway,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    }
}

fn discover(database: &mut Database, item: &GiveawayItem) -> NotificationRecord {
    database
        .process_discovered_items(std::slice::from_ref(item), &[item.source])
        .unwrap();
    database.notifications().unwrap().remove(0)
}

fn assert_only_read_changed(before: &NotificationRecord, after: &NotificationRecord) {
    assert!(after.read_at_utc.is_some());
    let mut normalized = after.clone();
    normalized.read_at_utc = before.read_at_utc.clone();
    assert_eq!(&normalized, before);
}

#[test]
fn hidden_games_for_farm_records_use_the_current_language_in_cli_output() {
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path();
    let mut database = notifying_database(profile);
    let mut settings = database.settings().unwrap();
    settings.games_for_farm_adult_notifications_enabled = true;
    settings.language_code = Some("en".to_owned());
    database.update_settings(&settings).unwrap();
    database
        .process_discovered_items(&[], &[GiveawaySource::GamesForFarm])
        .unwrap();
    let record = discover(
        &mut database,
        &item(
            GiveawaySource::GamesForFarm,
            "hidden18:giveaway:1077410",
            GameStore::Steam,
            "https://give.gamesforfarm.com/",
        ),
    );
    assert_eq!(record.title, "New 18+ giveaway");
    drop(database);

    document(&cli(profile, &["config", "set", "languageCode", "ru"]));
    let output = cli(profile, &["history"]);
    let history = document(&output);
    let entry = &history["items"][0];
    assert_eq!(entry["title"], "Новая раздача 18+");
    assert_eq!(entry["url"], "https://give.gamesforfarm.com/");
    assert!(!String::from_utf8_lossy(&output.stdout).contains("1077410"));
    let plain = Command::new(env!("CARGO_BIN_EXE_giveaway-scout-cli"))
        .arg("--data-dir")
        .arg(profile)
        .arg("history")
        .output()
        .unwrap();
    assert!(plain.status.success());
    let plain = String::from_utf8(plain.stdout).unwrap();
    assert!(plain.contains("Новая раздача 18+ (Steam, Games for Farm)"));
    assert_eq!(
        document(&cli(profile, &["read", &record.id]))["title"],
        "Новая раздача 18+"
    );
}

#[test]
fn help_version_and_errors_do_not_open_a_profile() {
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path().join("не созданный профиль");
    let output = cli(&profile, &["--help"]);
    assert!(output.status.success());
    let help = String::from_utf8_lossy(&output.stdout);
    assert!(help.contains("Fanatical is enabled by default on Windows"));
    assert!(help.contains("config set logLevels.debug false"));
    assert!(!profile.exists());
    let output = cli(&profile, &["--version"]);
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        concat!("giveaway-scout-cli ", env!("CARGO_PKG_VERSION"))
    );
    assert!(!profile.exists());
    assert_eq!(cli(&profile, &["not-a-command"]).status.code(), Some(2));
    assert!(!profile.exists());
}

#[test]
fn settings_round_trip_utf8_nested_intervals_and_validation() {
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path().join("Профиль CLI с пробелами");
    let before = document(&cli(&profile, &["config", "show"]));
    assert_eq!(before["autostartTarget"], "gui");
    assert_eq!(before["startAtLogin"], false);
    assert_eq!(before["automaticUpdateChecks"], true);
    for enabled in ["false", "true"] {
        let changed = document(&cli(
            &profile,
            &["config", "set", "automaticUpdateChecks", enabled],
        ));
        assert_eq!(changed["automaticUpdateChecks"], enabled == "true");
        assert_eq!(
            document(&cli(&profile, &["config", "show"]))["automaticUpdateChecks"],
            enabled == "true"
        );
    }
    assert_eq!(
        document(&cli(
            &profile,
            &["config", "set", "sourceCheckIntervals.giveeClub", "15"]
        ))["sourceCheckIntervals"]["giveeClub"],
        15
    );
    let all = document(&cli(
        &profile,
        &["config", "set", "checkIntervalMinutes", "30"],
    ));
    for source in [
        "freeSteamKeys",
        "giveeClub",
        "gamesForFarm",
        "zeros",
        "gamerPower",
        "epicGamesStore",
        "steamDb",
        "steamNews",
        "fanatical",
    ] {
        assert_eq!(all["sourceCheckIntervals"][source], 30);
    }
    assert_eq!(
        cli(
            &profile,
            &["config", "set", "sourceCheckIntervals.giveeClub", "1"]
        )
        .status
        .code(),
        Some(2)
    );
    assert_eq!(
        document(&cli(&profile, &["config", "show"]))["sourceCheckIntervals"]["giveeClub"],
        30
    );
    assert_eq!(
        document(&cli(&profile, &["config", "set", "autostartTarget", "cli"]))["autostartTarget"],
        "cli"
    );
    assert_eq!(
        cli(&profile, &["config", "set", "startAtLogin", "true"])
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn steam_news_is_opt_in_and_has_an_independent_interval() {
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path();
    let initial = document(&cli(profile, &["config", "show"]));
    assert_eq!(initial["steamNewsEnabled"], false);
    assert_eq!(initial["sourceCheckIntervals"]["steamNews"], 60);
    for (name, value) in [
        ("steamCountry", "RU"),
        ("steamNewsEnabled", "true"),
        ("sourceCheckIntervals.steamNews", "75"),
    ] {
        document(&cli(profile, &["config", "set", name, value]));
    }
    let saved = document(&cli(profile, &["config", "show"]));
    assert_eq!(saved["steamNewsEnabled"], true);
    assert_eq!(saved["sourceCheckIntervals"]["steamNews"], 75);
    assert_eq!(saved["sourceCheckIntervals"]["steamDb"], 60);
    document(&cli(profile, &["history", "--source", "steamNews"]));
}

#[test]
fn dlc_setting_and_history_survive_cli_restarts() {
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path();
    let key = "dlcNotificationsEnabled";
    assert_eq!(document(&cli(profile, &["config", "show"]))[key], false);
    document(&cli(profile, &["config", "set", key, "true"]));
    assert_eq!(document(&cli(profile, &["config", "show"]))[key], true);
    let offer = GiveawayItem {
        is_dlc: true,
        ..item(
            GiveawaySource::GamerPower,
            "901",
            GameStore::Steam,
            "https://www.gamerpower.com/open/test-901-dlc-giveaway",
        )
    };
    let record = discover(&mut notifying_database(profile), &offer);
    assert!(record.is_dlc);
    let output = Command::new(env!("CARGO_BIN_EXE_giveaway-scout-cli"))
        .arg("--data-dir")
        .arg(profile)
        .arg("history")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("Steam · DLC"));
    document(&cli(profile, &["config", "set", key, "false"]));
    let history = document(&cli(profile, &["history"]));
    assert_eq!(history["items"][0]["isDlc"], true);
    assert_eq!(history["items"][0]["deliveryState"], "suppressed");
}

#[test]
fn mobile_and_local_time_preferences_reach_history_and_read_without_changing_json_dates() {
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path();
    let initial = document(&cli(profile, &["config", "show"]));
    assert_eq!(initial["mobileGamesNotificationsEnabled"], false);
    for (name, value) in [
        ("mobileGamesNotificationsEnabled", "true"),
        ("dateFormat", "ymd"),
        ("timeFormat", "h12"),
        ("languageCode", "ru"),
    ] {
        document(&cli(profile, &["config", "set", name, value]));
    }
    let saved = document(&cli(profile, &["config", "show"]));
    assert_eq!(saved["mobileGamesNotificationsEnabled"], true);
    assert_eq!(saved["dateFormat"], "ymd");
    assert_eq!(saved["timeFormat"], "h12");
    let mut database = notifying_database(profile);
    let offer = GiveawayItem {
        title: "The Dark Meadow (Mobile) Giveaway".into(),
        mobile_platforms: MobilePlatforms::Both,
        is_dlc: false,
        ..item(
            GiveawaySource::GamerPower,
            "3889",
            GameStore::EpicGames,
            "https://www.gamerpower.com/open/the-dark-meadow-mobile-giveaway",
        )
    };
    let record = discover(&mut database, &offer);
    drop(database);
    let history = document(&cli(profile, &["history"]));
    assert_eq!(history["items"][0]["receivedAtUtc"], record.received_at_utc);
    assert_eq!(history["items"][0]["mobilePlatforms"], "both");
    let local = chrono::DateTime::parse_from_rfc3339(&record.received_at_utc)
        .unwrap()
        .with_timezone(&chrono::Local)
        .format("%Y-%m-%d, %-I:%M %p")
        .to_string();
    for args in [&["history"][..], &["read", record.id.as_str()][..]] {
        let result = Command::new(env!("CARGO_BIN_EXE_giveaway-scout-cli"))
            .arg("--data-dir")
            .arg(profile)
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success());
        let text = String::from_utf8(result.stdout).unwrap();
        assert!(
            text.contains(&format!(
                "[{local}] The Dark Meadow (Epic Games · Android, iOS,"
            )),
            "{text}"
        );
        assert!(!text.contains(&record.received_at_utc));
        assert!(!text.contains("(Mobile) Giveaway"));
    }
}

#[test]
fn log_levels_are_independent_and_verbose_logging_only_changes_debug() {
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path();
    let initial = document(&cli(profile, &["config", "show"]));
    let mut expected = serde_json::json!({"error":true,"warn":true,"info":true,"debug":true});
    assert_eq!(initial["logLevels"], expected);
    assert!(initial.get("verboseLogging").is_none());
    assert_eq!(initial["logFileCount"], 3);
    assert_eq!(initial["logMaxFileSizeMb"], 5);
    for level in ["error", "info", "warn", "debug"] {
        let key = format!("logLevels.{level}");
        let saved = document(&cli(profile, &["config", "set", &key, "false"]));
        expected[level] = false.into();
        assert_eq!(saved["logLevels"], expected);
    }
    assert_eq!(
        document(&cli(profile, &["config", "show"]))["logLevels"],
        expected
    );
    for input in ["true", "false"] {
        let saved = document(&cli(profile, &["config", "set", "verboseLogging", input]));
        expected["debug"] = (input == "true").into();
        assert_eq!(saved["logLevels"], expected);
    }
    for (key, value) in [("logLevels.trace", "true"), ("logLevels.warn", "1")] {
        assert_eq!(
            cli(profile, &["config", "set", key, value]).status.code(),
            Some(2)
        );
    }
    assert_eq!(
        document(&cli(profile, &["config", "show"]))["logLevels"],
        expected
    );
}

#[test]
fn check_refuses_when_only_store_blocked_sources_are_selected() {
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path();
    for (name, value) in [
        ("languageCode", "en"),
        ("giveeClubEnabled", "false"),
        ("gamesForFarmEnabled", "false"),
        ("gamerPowerEnabled", "false"),
        ("steamNotificationsEnabled", "false"),
        ("epicGamesNotificationsEnabled", "false"),
        ("steamDbEnabled", "false"),
        ("steamDbEnabled", "true"),
        ("epicGamesStoreEnabled", "true"),
    ] {
        document(&cli(profile, &["config", "set", name, value]));
    }
    let result = cli(profile, &["check"]);
    assert_eq!(result.status.code(), Some(2));
    let errors = String::from_utf8(result.stderr).unwrap();
    assert!(errors.contains("No sources are enabled"), "{errors}");
    for hint in [
        "steamCountry",
        "epicGamesCountry",
        "WebView2",
        "Chromium Snap",
    ] {
        assert!(!errors.contains(hint), "{errors}");
    }
    let saved = document(&cli(profile, &["config", "show"]));
    assert_eq!(saved["steamDbEnabled"], true);
    assert_eq!(saved["steamNotificationsEnabled"], false);
    assert_eq!(saved["epicGamesStoreEnabled"], true);
    assert_eq!(saved["epicGamesNotificationsEnabled"], false);
}

#[test]
fn fanatical_uses_platform_defaults_and_keeps_user_choice_after_invalid_input() {
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path();
    let before = document(&cli(profile, &["config", "show"]));
    assert_eq!(
        before["fanaticalEnabled"],
        cfg!(any(windows, target_os = "linux"))
    );
    assert_eq!(before["sourceCheckIntervals"]["fanatical"], 60);
    document(&cli(
        profile,
        &["config", "set", "fanaticalEnabled", "false"],
    ));
    let interval = "sourceCheckIntervals.fanatical";
    document(&cli(profile, &["config", "set", interval, "5"]));
    assert_eq!(
        cli(profile, &["config", "set", interval, "1441"])
            .status
            .code(),
        Some(2)
    );
    let saved = document(&cli(profile, &["config", "show"]));
    assert_eq!(saved["fanaticalEnabled"], false);
    assert_eq!(saved["sourceCheckIntervals"]["fanatical"], 5);
}

#[test]
fn fanatical_history_filter_includes_confirmed_feed_links_without_direct_monitoring() {
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path();
    document(&cli(
        profile,
        &["config", "set", "fanaticalEnabled", "false"],
    ));
    let mut database = notifying_database(profile);
    let slug = "letter-quest-grimms-journey-remastered";
    let listing = "https://www.freesteamkeys.com/open/letter-quest-grimm-s-journey-remastered";
    let product = format!("https://www.fanatical.com/en/game/{slug}");
    database
        .cache_redirect(listing, Some(&product), None)
        .unwrap();
    database
        .record_fanatical_page(slug, Some("2099-12-15T14:00:00Z"))
        .unwrap();
    let record = discover(
        &mut database,
        &item(
            GiveawaySource::FreeSteamKeys,
            "256",
            GameStore::Steam,
            listing,
        ),
    );
    drop(database);
    for source in ["fanatical", "freeSteamKeys"] {
        let history = document(&cli(profile, &["history", "--source", source]));
        assert_eq!(history["items"][0]["id"], record.id);
        assert_eq!(history["items"][0]["url"], product);
    }
    let other = document(&cli(profile, &["history", "--source", "giveeClub"]));
    assert!(other["items"].as_array().unwrap().is_empty());
}

#[test]
fn source_display_order_is_shared_and_survives_unrelated_cli_settings_changes() {
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path();
    let expected = serde_json::json!(["steamDb", "fanatical", "freeSteamKeys"]);
    let saved = document(&cli(
        profile,
        &[
            "config",
            "set",
            "sourceDisplayOrder",
            r#"["steamDb","fanatical","freeSteamKeys","steamDb"]"#,
        ],
    ));
    assert_eq!(saved["sourceDisplayOrder"], expected);

    let rejected = cli(profile, &["config", "set", "sourceDisplayOrder", "null"]);
    assert_eq!(rejected.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&rejected.stderr)
            .contains("expects a JSON array. Use [] to reset.")
    );
    assert_eq!(
        document(&cli(profile, &["config", "show"]))["sourceDisplayOrder"],
        expected
    );

    let saved = document(&cli(profile, &["config", "set", "languageCode", "ru"]));
    assert_eq!(saved["sourceDisplayOrder"], expected);
    let database = Database::open(profile.join("giveaway-scout.db")).unwrap();
    let settings = database.settings().unwrap();
    assert_eq!(
        settings.source_display_order,
        Some(vec![
            GiveawaySource::SteamDb,
            GiveawaySource::Fanatical,
            GiveawaySource::FreeSteamKeys,
        ])
    );
    assert_eq!(settings.language_code.as_deref(), Some("ru"));
    drop(database);

    let reset = document(&cli(
        profile,
        &["config", "set", "sourceDisplayOrder", "[]"],
    ));
    assert_eq!(reset["sourceDisplayOrder"], serde_json::json!([]));
}

#[test]
fn occupied_profile_is_refused_then_reopens_after_owner_exits() {
    let directory = tempfile::tempdir().unwrap();
    let guard = ProfileGuard::acquire(directory.path()).unwrap();
    let output = cli(directory.path(), &["config", "show"]);
    assert_eq!(
        output.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!directory.path().join("giveaway-scout.db").exists());
    drop(guard);
    document(&cli(directory.path(), &["config", "show"]));
}

#[test]
fn closed_diagnostic_pipe_preserves_the_usage_exit_code() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_giveaway-scout-cli"))
        .arg("not-a-command")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stderr.take());
    assert_eq!(child.wait().unwrap().code(), Some(2));
}

#[test]
fn history_filters_match_origin_detectors_store_search_and_unread_without_delivery() {
    let directory = tempfile::tempdir().unwrap();
    let mut database = Database::open(directory.path().join("giveaway-scout.db")).unwrap();
    let mut settings = database.settings().unwrap();
    settings.initial_sync_mode = Some(InitialSyncMode::NotifyCurrent);
    database.update_settings(&settings).unwrap();
    let items = [GameStore::Steam, GameStore::Gog].map(|store| GiveawayItem {
        source: GiveawaySource::GiveeClub,
        store,
        source_id: format!("fixture/{}", store.storage_name()),
        title: format!("Игра {}", store.storage_name()),
        url: format!("https://example.invalid/{}", store.storage_name()),
        kind: GiveawayKind::Giveaway,
        mobile_platforms: Default::default(),
        is_dlc: false,
        details: None,
    });
    database
        .process_discovered_items(&items, &[GiveawaySource::GiveeClub])
        .unwrap();
    let records = database.notifications().unwrap();
    database
        .mark_notification_read(
            &records
                .iter()
                .find(|record| record.store == GameStore::Gog)
                .unwrap()
                .id,
        )
        .unwrap();
    let saved = database.notifications().unwrap();
    drop(database);
    let history = document(&cli(
        directory.path(),
        &[
            "history",
            "--source",
            "giveeClub",
            "--store",
            "steam",
            "--search",
            "ИГРА",
            "--unread",
        ],
    ));
    assert_eq!(history["items"].as_array().unwrap().len(), 1);
    assert_eq!(history["items"][0]["store"], "steam");
    let database = Database::open(directory.path().join("giveaway-scout.db")).unwrap();
    assert_eq!(database.notifications().unwrap(), saved);
}

#[test]
fn read_displays_one_record_then_persists_read_without_recording_delivery() {
    let directory = tempfile::tempdir().unwrap();
    let mut database = notifying_database(directory.path());
    let record = discover(
        &mut database,
        &item(
            GiveawaySource::GiveeClub,
            "read-one",
            GameStore::Steam,
            "https://example.invalid/read-one",
        ),
    );
    let other = discover(
        &mut database,
        &item(
            GiveawaySource::GiveeClub,
            "leave-unread",
            GameStore::Gog,
            "https://example.invalid/leave-unread",
        ),
    );
    database
        .record_notification_delivery_failure(&record.id, "previous delivery failure")
        .unwrap();
    let before = database.notification(&record.id).unwrap().unwrap();
    drop(database);

    let shown = document(&cli(directory.path(), &["read", &record.id]));
    assert_eq!(shown["id"], record.id);
    assert_eq!(shown["title"], record.title);
    assert_eq!(shown["url"], record.url);
    let database = Database::open(directory.path().join("giveaway-scout.db")).unwrap();
    let saved = database.notification(&record.id).unwrap().unwrap();
    assert_only_read_changed(&before, &saved);
    assert_eq!(database.notification(&other.id).unwrap().unwrap(), other);
    assert_eq!(database.pending_notifications().unwrap(), vec![other]);
    drop(database);

    document(&cli(directory.path(), &["read", &record.id]));
    let database = Database::open(directory.path().join("giveaway-scout.db")).unwrap();
    assert_eq!(database.notification(&record.id).unwrap().unwrap(), saved);
}

#[test]
fn read_all_marks_all_sources_and_stores_and_is_idempotent() {
    let directory = tempfile::tempdir().unwrap();
    let mut database = notifying_database(directory.path());
    let mut saved = Vec::new();
    for (source, id, store) in [
        (GiveawaySource::GiveeClub, "steam", GameStore::Steam),
        (GiveawaySource::GiveeClub, "gog", GameStore::Gog),
        (
            GiveawaySource::FreeSteamKeys,
            "other-source",
            GameStore::Steam,
        ),
    ] {
        saved.push(discover(
            &mut database,
            &item(source, id, store, &format!("https://example.invalid/{id}")),
        ));
    }
    database.mark_notification_read(&saved[0].id).unwrap();
    let already_read = database.notification(&saved[0].id).unwrap().unwrap();
    let mut settings = database.settings().unwrap();
    settings.free_steam_keys_enabled = false;
    settings.gog_notifications_enabled = false;
    database.update_settings(&settings).unwrap();
    drop(database);

    assert_eq!(
        document(&cli(directory.path(), &["read", "--all"]))["markedRead"],
        2
    );
    let database = Database::open(directory.path().join("giveaway-scout.db")).unwrap();
    assert_eq!(database.counts().unwrap().unread_notifications, 0);
    assert_eq!(
        database.notification(&saved[0].id).unwrap().unwrap(),
        already_read
    );
    for before in &saved[1..] {
        assert_only_read_changed(before, &database.notification(&before.id).unwrap().unwrap());
    }
    let after = database.notifications().unwrap();
    drop(database);

    assert_eq!(
        document(&cli(directory.path(), &["read", "--all"]))["markedRead"],
        0
    );
    let database = Database::open(directory.path().join("giveaway-scout.db")).unwrap();
    assert_eq!(database.notifications().unwrap(), after);
}

#[test]
fn read_by_a_saved_alias_marks_the_merged_campaign_once() {
    let directory = tempfile::tempdir().unwrap();
    let mut database = notifying_database(directory.path());
    let aggregate_item = item(
        GiveawaySource::FreeSteamKeys,
        "aggregate",
        GameStore::Steam,
        "https://www.freesteamkeys.com/open/aggregate/",
    );
    let aggregate = discover(&mut database, &aggregate_item);
    let origin_item = item(
        GiveawaySource::GiveeClub,
        "event/42",
        GameStore::Steam,
        "https://givee.club/event/42",
    );
    let origin = discover(&mut database, &origin_item);
    assert_ne!(origin.id, aggregate.id);
    database
        .apply_resolved_url(&aggregate_item.url, &origin_item.url)
        .unwrap();
    assert_eq!(database.notifications().unwrap().len(), 1);
    drop(database);

    document(&cli(directory.path(), &["read", &origin.id]));
    let database = Database::open(directory.path().join("giveaway-scout.db")).unwrap();
    let aggregate = database.notification(&aggregate.id).unwrap().unwrap();
    let origin = database.notification(&origin.id).unwrap().unwrap();
    assert!(aggregate.read_at_utc.is_some());
    assert_eq!(aggregate.read_at_utc, origin.read_at_utc);
    assert_eq!(database.counts().unwrap().unread_notifications, 0);
    assert!(database.pending_notifications().unwrap().is_empty());
}

#[test]
fn unknown_ids_and_unsafe_open_urls_leave_history_unchanged() {
    let directory = tempfile::tempdir().unwrap();
    let mut database = notifying_database(directory.path());
    // Every open request in this test is rejected before launching a browser.
    let unsafe_record = discover(
        &mut database,
        &item(
            GiveawaySource::FreeSteamKeys,
            "unsafe",
            GameStore::Steam,
            "file:///C:/should-not-open.txt",
        ),
    );
    assert_eq!(unsafe_record.url, "file:///C:/should-not-open.txt");
    let saved = database.notifications().unwrap();
    drop(database);

    for arguments in [
        ["read", "missing-id"],
        ["open", "missing-id"],
        ["open", unsafe_record.id.as_str()],
    ] {
        let output = cli(directory.path(), &arguments);
        assert_eq!(
            output.status.code(),
            Some(1),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
    }
    let database = Database::open(directory.path().join("giveaway-scout.db")).unwrap();
    assert_eq!(database.notifications().unwrap(), saved);
}

#[test]
fn invalid_read_open_arguments_do_not_create_a_profile() {
    let directory = tempfile::tempdir().unwrap();
    let profile = directory.path().join("not-created");
    for arguments in [
        vec!["read"],
        vec!["open"],
        vec!["read", "first", "second"],
        vec!["open", "first", "second"],
        vec!["read", "first", "--all"],
        vec!["read", "--all", "--unread"],
        vec!["read", "--all", "--source", "giveeClub"],
        vec!["open", "--all"],
    ] {
        let output = cli(&profile, &arguments);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!profile.exists());
    }
}

#[test]
fn read_and_open_refuse_an_occupied_profile_before_accessing_history() {
    let directory = tempfile::tempdir().unwrap();
    let _guard = ProfileGuard::acquire(directory.path()).unwrap();
    for arguments in [
        ["read", "missing-id"],
        ["read", "--all"],
        ["open", "missing-id"],
    ] {
        let output = cli(directory.path(), &arguments);
        assert_eq!(
            output.status.code(),
            Some(3),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!directory.path().join("giveaway-scout.db").exists());
    }
}

#[test]
fn text_history_includes_full_ids_and_localized_read_status_without_changing_records() {
    let directory = tempfile::tempdir().unwrap();
    let mut database = notifying_database(directory.path());
    let read = discover(
        &mut database,
        &item(
            GiveawaySource::GiveeClub,
            "already-read",
            GameStore::Steam,
            "https://example.invalid/already-read",
        ),
    );
    database.mark_notification_read(&read.id).unwrap();
    let unread = discover(
        &mut database,
        &item(
            GiveawaySource::GiveeClub,
            "still-unread",
            GameStore::Steam,
            "https://example.invalid/still-unread",
        ),
    );
    let saved = database.notifications().unwrap();
    drop(database);

    for (language, read_label, unread_label) in [
        ("en", "[read]", "[unread]"),
        ("ru", "[прочитано]", "[не прочитано]"),
    ] {
        document(&cli(
            directory.path(),
            &["config", "set", "languageCode", language],
        ));
        let output = Command::new(env!("CARGO_BIN_EXE_giveaway-scout-cli"))
            .arg("--data-dir")
            .arg(directory.path())
            .arg("history")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains(&read.id), "{text}");
        assert!(text.contains(&unread.id), "{text}");
        assert!(text.contains(read_label), "{text}");
        assert!(text.contains(unread_label), "{text}");
    }
    let database = Database::open(directory.path().join("giveaway-scout.db")).unwrap();
    assert_eq!(database.notifications().unwrap(), saved);
}
