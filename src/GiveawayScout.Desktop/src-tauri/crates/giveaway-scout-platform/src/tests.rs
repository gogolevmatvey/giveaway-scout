use super::*;

#[test]
fn reset_defaults_prioritize_the_saved_epic_country() {
    let settings = default_settings_for_profile(Some("FR"));
    assert_eq!(settings.epic_games_country.as_deref(), Some("FR"));
    assert!(settings.epic_games_store_enabled);
    assert!(settings.gamer_power_enabled);
    assert!(settings.steam_db_enabled);
    assert_eq!(
        settings.fanatical_enabled,
        cfg!(any(windows, target_os = "linux"))
    );
    assert_eq!(settings.source_check_intervals.fanatical, 60);
    assert_eq!(
        settings.log_levels,
        giveaway_scout_core::LogLevels::default()
    );
    assert_eq!(settings.log_max_file_size_mb, 5);
    assert_eq!(settings.log_file_count, 3);
    assert!(settings.zeros_enabled);
    assert!(!settings.mobile_games_notifications_enabled);
    assert_eq!(settings.source_display_order, Some(Vec::new()));
}

#[test]
fn regional_defaults_are_shared_by_reset_and_new_profiles_only() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("profile.db");
    let (database, _) = open_profile_database(&path).unwrap();
    let defaults = default_settings_for_profile(Some("US"));
    let mut settings = database.settings().unwrap();
    assert_eq!(settings.date_format, defaults.date_format);
    assert_eq!(settings.time_format, defaults.time_format);
    settings.date_format = match settings.date_format {
        DateFormat::Dmy => DateFormat::Mdy,
        _ => DateFormat::Dmy,
    };
    settings.time_format = match settings.time_format {
        TimeFormat::H12 => TimeFormat::H24,
        TimeFormat::H24 => TimeFormat::H12,
    };
    settings.mobile_games_notifications_enabled = true;
    database.update_settings(&settings).unwrap();
    drop(database);
    let (database, _) = open_profile_database(&path).unwrap();
    assert_eq!(database.settings().unwrap(), settings);
}

#[test]
fn regional_fallbacks_follow_the_locale_region() {
    assert_eq!(locale_formats("ru-RU"), (DateFormat::Dmy, TimeFormat::H24));
    assert_eq!(locale_formats("en-GB"), (DateFormat::Dmy, TimeFormat::H24));
    assert_eq!(locale_formats("en-US"), (DateFormat::Mdy, TimeFormat::H12));
    assert_eq!(
        locale_formats("zh-Hans-CN"),
        (DateFormat::Ymd, TimeFormat::H24)
    );
}

#[test]
fn profile_lock_excludes_another_owner_and_releases_on_drop() {
    let directory = tempfile::tempdir().unwrap();
    let guard = ProfileGuard::acquire(directory.path()).unwrap();
    assert!(matches!(
        ProfileGuard::acquire(directory.path()),
        Err(PlatformError::ProfileBusy(_))
    ));
    let different = tempfile::tempdir().unwrap();
    assert!(ProfileGuard::acquire(different.path()).is_ok());
    drop(guard);
    assert!(ProfileGuard::acquire(directory.path()).is_ok());
}

#[cfg(target_os = "linux")]
#[test]
fn profile_lock_is_released_even_if_a_child_is_between_fork_and_exec() {
    let directory = tempfile::tempdir().unwrap();
    let owner = ProfileGuard::acquire(directory.path()).unwrap();
    // dup and fork both share the open file description. Keep the extra
    // descriptor live to reproduce the short pre-exec interval deterministically.
    let inherited = owner._file.try_clone().unwrap();
    assert!(matches!(
        ProfileGuard::acquire(directory.path()),
        Err(PlatformError::ProfileBusy(_))
    ));
    drop(owner);
    let next = ProfileGuard::acquire(directory.path()).unwrap();
    drop(inherited);
    assert!(matches!(
        ProfileGuard::acquire(directory.path()),
        Err(PlatformError::ProfileBusy(_))
    ));
    drop(next);
}

#[test]
fn settings_accept_all_existing_fields_and_reject_unknown_or_invalid_changes() {
    let baseline = AppSettings::default();
    for (key, input) in [
        ("autostartTarget", "cli"),
        ("startAtLogin", "true"),
        ("initialSyncMode", "notifyCurrent"),
        ("languageCode", "ru"),
        ("dateFormat", "dmy"),
        ("dateFormat", "mdy"),
        ("dateFormat", "ymd"),
        ("timeFormat", "h12"),
        ("timeFormat", "h24"),
        ("mobileGamesNotificationsEnabled", "true"),
        ("logLevels.error", "false"),
        ("logLevels.warn", "false"),
        ("logLevels.info", "false"),
        ("logLevels.debug", "false"),
        ("verboseLogging", "false"),
        ("sourceCheckIntervals.giveeClub", "15"),
        ("sourceCheckIntervals.fanatical", "5"),
        ("sourceCheckIntervals.fanatical", "1440"),
        ("sourceCheckIntervals.steamNews", "60"),
        ("steamNewsEnabled", "true"),
        ("fanaticalEnabled", "true"),
        ("httpTimeoutSeconds", "45"),
    ] {
        assert!(settings_with_value(&baseline, key, input).is_ok(), "{key}");
    }
    let legacy = settings_with_value(&baseline, "checkIntervalMinutes", "30").unwrap();
    for source in giveaway_scout_core::GiveawaySource::ALL {
        assert_eq!(legacy.check_interval_for(source), 30);
    }
    for (key, input) in [
        ("unknown", "true"),
        ("dateFormat", "yyyy"),
        ("timeFormat", "24"),
        ("mobileGamesNotificationsEnabled", "1"),
        ("logLevels", "{}"),
        ("logLevels.trace", "true"),
        ("logLevels.info.enabled", "true"),
        ("logLevels.warn", "1"),
        ("verboseLogging", "yes"),
        ("sourceCheckIntervals.other", "15"),
        ("sourceCheckIntervals.giveeClub.other", "15"),
        ("sourceCheckIntervals.fanatical", "4"),
        ("sourceCheckIntervals.fanatical", "1441"),
        ("sourceCheckIntervals.steamNews", "4"),
        ("sourceCheckIntervals.steamNews", "1441"),
        ("steamNewsEnabled", "sometimes"),
        ("fanaticalEnabled", "sometimes"),
        ("autostartTarget", "other"),
        ("startAtLogin", "yes"),
        ("httpTimeoutSeconds", "0"),
    ] {
        assert!(settings_with_value(&baseline, key, input).is_err(), "{key}");
    }
}

#[test]
fn failed_os_change_preserves_database_and_validation_runs_first() {
    let database = Database::open_in_memory().unwrap();
    let previous = database.settings().unwrap();
    let mut settings = previous.clone();
    settings.start_at_login = true;
    let result = update_settings_with(&database, &settings, |_| {
        Err(PlatformError::System("mock registry failure".into()))
    });
    assert!(result.is_err());
    assert_eq!(database.settings().unwrap(), previous);
    settings.http_timeout_seconds = 0;
    assert!(
        update_settings_with(&database, &settings, |_| panic!(
            "invalid settings reached the OS"
        ))
        .is_err()
    );
}

#[test]
fn selecting_a_new_target_updates_os_and_keeps_other_settings() {
    let database = Database::open_in_memory().unwrap();
    let mut previous = database.settings().unwrap();
    previous.start_at_login = true;
    previous.keep_running_in_tray = true;
    database.update_settings(&previous).unwrap();
    let mut settings = previous.clone();
    settings.autostart_target = AutostartTarget::Cli;
    let mut calls = Vec::new();
    update_settings_with(&database, &settings, |value| {
        calls.push(value.autostart_target);
        Ok(())
    })
    .unwrap();
    assert_eq!(calls, [AutostartTarget::Cli]);
    assert_eq!(database.settings().unwrap(), settings);
}

#[test]
fn failed_database_commit_restores_the_previous_os_target() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("profile.db");
    let database = Database::open(&path).unwrap();
    let previous = database.settings().unwrap();
    rusqlite::Connection::open(&path).unwrap().execute_batch(
        "CREATE TRIGGER fail_settings BEFORE UPDATE ON settings BEGIN SELECT RAISE(FAIL, 'mock storage failure'); END;"
    ).unwrap();
    let mut settings = previous.clone();
    settings.start_at_login = true;
    settings.autostart_target = AutostartTarget::Cli;
    let mut calls = Vec::new();
    assert!(
        update_settings_with(&database, &settings, |settings| {
            calls.push((settings.start_at_login, settings.autostart_target));
            Ok(())
        })
        .is_err()
    );
    assert_eq!(
        calls,
        [(true, AutostartTarget::Cli), (false, AutostartTarget::Gui)]
    );
    assert_eq!(database.settings().unwrap(), previous);
}

#[test]
fn removing_selected_component_disables_autostart_and_preserves_target() {
    for (target, required) in [
        (AutostartTarget::Gui, GUI_COMPONENT),
        (AutostartTarget::Cli, CLI_COMPONENT),
    ] {
        let previous = AppSettings {
            start_at_login: true,
            autostart_target: target,
            ..AppSettings::default()
        };
        for components in [GUI_COMPONENT, CLI_COMPONENT, GUI_COMPONENT | CLI_COMPONENT] {
            let settings = settings_for_components(&previous, components, false);
            assert_eq!(settings.autostart_target, target);
            assert_eq!(settings.start_at_login, components & required != 0);
            let removed = settings_for_components(&previous, components, true);
            assert!(!removed.start_at_login);
            assert_eq!(removed.autostart_target, target);
        }
    }
}

#[test]
fn desktop_autostart_choice_requires_both_components_in_the_same_installation() {
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let gui = target_executable(dir, AutostartTarget::Gui);
    let cli = target_executable(dir, AutostartTarget::Cli);
    let both = Some(GUI_COMPONENT | CLI_COMPONENT);
    std::fs::write(&gui, b"fixture").unwrap();
    assert!(!has_autostart_choice(dir, None));
    assert!(!has_autostart_choice(dir, both));
    std::fs::write(&cli, b"fixture").unwrap();
    assert!(!has_autostart_choice(dir, Some(GUI_COMPONENT)));
    assert!(!has_autostart_choice(dir, Some(CLI_COMPONENT)));
    assert!(has_autostart_choice(dir, both));
    assert!(has_autostart_choice(dir, None));
    std::fs::remove_file(cli).unwrap();
    assert!(!has_autostart_choice(dir, both));
}

#[test]
fn autostart_targets_use_exact_binary_and_argument_and_require_component() {
    let directory = tempfile::tempdir().unwrap();
    for (target, argument) in [
        (AutostartTarget::Gui, "--autostart"),
        (AutostartTarget::Cli, "watch"),
    ] {
        assert!(autostart_command(directory.path(), target).is_err());
        let executable = target_executable(directory.path(), target);
        std::fs::write(&executable, b"fixture").unwrap();
        assert_eq!(
            autostart_command(directory.path(), target).unwrap(),
            format!("\"{}\" {argument}", executable.display())
        );
    }
}

#[test]
fn path_ownership_preserves_existing_entries_and_expandable_long_paths() {
    let original = format!("%USERPROFILE%\\bin;{}", "C:\\existing;".repeat(1_000));
    let (path, owned) = add_path_entry(&original, "C:\\Giveaway Scout");
    assert!(owned);
    assert!(path.len() > 10_000);
    assert!(path.starts_with(&original));
    assert_eq!(
        remove_owned_path_entry(&path, "c:\\giveaway scout\\", true),
        original.trim_end_matches(';')
    );
    let existing = "C:\\bin;\"c:\\Giveaway Scout\\\";C:\\other";
    let (path, owned) = add_path_entry(existing, "C:\\GIVEAWAY SCOUT");
    assert_eq!(path, existing);
    assert!(!owned);
    assert_eq!(
        remove_owned_path_entry(existing, "C:\\Giveaway Scout", false),
        existing
    );
    assert_eq!(
        remove_owned_path_entry("C:\\Scout;C:\\Scout", "C:\\Scout", true),
        "C:\\Scout"
    );
}

#[test]
fn installation_identity_requires_the_exact_existing_file() {
    let installed = tempfile::tempdir().unwrap();
    let portable = tempfile::tempdir().unwrap();
    let current = installed.path().join("giveaway-scout-cli.exe");
    let other = portable.path().join("giveaway-scout-cli.exe");
    std::fs::write(&current, b"fixture").unwrap();
    std::fs::write(&other, b"fixture").unwrap();
    assert!(same_executable(&current, &current));
    assert!(!same_executable(&current, &other));
    assert!(!same_executable(
        &current,
        &installed.path().join("missing.exe")
    ));
}

#[cfg(target_os = "linux")]
#[test]
fn chromium_install_only_requests_the_stable_snap() {
    let gui = super::chromium_install_command(true);
    let cli = super::chromium_install_command(false);
    assert_eq!(gui.get_program(), "/usr/bin/pkexec");
    assert_eq!(cli.get_program(), "/usr/bin/sudo");
    assert!(gui.get_args().eq([
        "--disable-internal-agent",
        "/usr/bin/snap",
        "install",
        "chromium"
    ]));
    assert!(cli.get_args().eq(["/usr/bin/snap", "install", "chromium"]));
}
