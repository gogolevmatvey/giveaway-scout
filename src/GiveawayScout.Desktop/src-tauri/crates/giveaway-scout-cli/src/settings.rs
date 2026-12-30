use giveaway_scout_core::AppSettings;

pub fn changed(settings: &AppSettings, key: &str, value: &str) -> Result<AppSettings, String> {
    if key == "sourceDisplayOrder" && value.trim() == "null" {
        return Err("sourceDisplayOrder expects a JSON array. Use [] to reset.".into());
    }
    giveaway_scout_platform::settings_with_value(settings, key, value)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use giveaway_scout_core::GiveawaySource;
    use giveaway_scout_runtime::source_enabled;

    #[test]
    fn automatic_cleanup_accepts_only_booleans_and_preserves_other_settings() {
        let current = AppSettings {
            automatic_update_checks: false,
            ..AppSettings::default()
        };
        assert!(current.auto_cleanup_enabled);
        let key = "autoCleanupEnabled";
        let disabled = changed(&current, key, "false").unwrap();
        assert!(!disabled.auto_cleanup_enabled);
        assert_eq!(changed(&disabled, key, "true").unwrap(), current);
        for value in ["null", "0", "never"] {
            assert!(changed(&current, key, value).is_err());
        }
    }

    #[test]
    fn source_preference_can_be_set_before_or_after_its_store() {
        let current = AppSettings {
            steam_country: Some("RU".into()),
            ..AppSettings::defaults_for_epic_country(Some("RO"))
        };
        for source in GiveawaySource::ALL {
            let Some(store) = source.exclusive_store() else {
                continue;
            };
            let preference = format!("{}Enabled", source.storage_name());
            let notifications = format!("{}NotificationsEnabled", store.storage_name());
            let paused = changed(&current, &notifications, "false").unwrap();
            let off = changed(&paused, &preference, "false").unwrap();
            let first = changed(&off, &preference, "true").unwrap();
            assert!(!first.allows_store(store));
            assert!(!source_enabled(&first, source));
            let resumed = changed(&first, &notifications, "true").unwrap();
            let manual = changed(&off, &notifications, "true").unwrap();
            assert!(!source_enabled(&manual, source));
            assert_eq!(resumed, changed(&manual, &preference, "true").unwrap());
            assert_eq!(
                source_enabled(&resumed, source),
                source != GiveawaySource::Fanatical || cfg!(any(windows, target_os = "linux"))
            );
        }
    }

    #[test]
    fn store_toggles_preserve_manual_sources_and_countries() {
        let current = AppSettings {
            steam_country: Some("RU".into()),
            zeros_enabled: false,
            ..AppSettings::defaults_for_epic_country(Some("RO"))
        };
        let paused = changed(&current, "steamNotificationsEnabled", "false").unwrap();
        assert!(paused.steam_db_enabled);
        assert!(!paused.allows_source(GiveawaySource::SteamDb));
        assert!(paused.allows_source(GiveawaySource::EpicGamesStore));
        let both = changed(&paused, "epicGamesNotificationsEnabled", "false").unwrap();
        assert!(!both.allows_source(GiveawaySource::EpicGamesStore));
        assert!(both.allows_source(GiveawaySource::GamerPower));
        let epic = changed(&both, "epicGamesNotificationsEnabled", "true").unwrap();
        assert_eq!(epic, paused);
        assert_eq!(
            changed(&epic, "steamNotificationsEnabled", "true").unwrap(),
            current
        );
    }

    #[test]
    fn steam_country_can_be_set_independently() {
        let original = AppSettings::defaults_for_epic_country(Some("RO"));
        let settings = changed(&original, "steamCountry", "RU").unwrap();
        assert_eq!(settings.steam_country.as_deref(), Some("RU"));
        assert_eq!(settings.epic_games_country.as_deref(), Some("RO"));
        assert!(changed(&original, "steamCountry", "XX").is_err());
    }

    #[test]
    fn preserves_settings_and_updates_legacy_interval_for_all_sources() {
        let current = AppSettings::default();
        let next = changed(&current, "sourceCheckIntervals.giveeClub", "30").unwrap();
        assert_eq!(next.source_check_intervals.givee_club, 30);
        assert_eq!(next.zeros_enabled, current.zeros_enabled);
        let next = changed(&next, "checkIntervalMinutes", "45").unwrap();
        assert_eq!(next.source_check_intervals.givee_club, 45);
        assert_eq!(next.source_check_intervals.free_steam_keys, 45);
        assert_eq!(next.source_check_intervals.games_for_farm, 45);
        assert_eq!(next.source_check_intervals.zeros, 45);
        assert_eq!(next.source_check_intervals.fanatical, 45);
        assert_eq!(next.source_check_intervals.steam_news, 45);
        assert!(changed(&next, "missing", "true").is_err());
        assert!(changed(&next, "startAtLogin", "sometimes").is_err());
        assert_eq!(
            changed(&next, "languageCode", "ru")
                .unwrap()
                .language_code
                .as_deref(),
            Some("ru")
        );
        assert!(
            changed(&next, "languageCode", "null")
                .unwrap()
                .language_code
                .is_none()
        );
    }

    #[test]
    fn hidden_games_for_farm_notifications_can_be_disabled_and_reenabled() {
        let settings = AppSettings::default();
        assert!(settings.games_for_farm_adult_notifications_enabled);
        let key = "gamesForFarmAdultNotificationsEnabled";
        let disabled = changed(&settings, key, "false").unwrap();
        assert!(!disabled.games_for_farm_adult_notifications_enabled);
        assert_eq!(changed(&disabled, key, "true").unwrap(), settings);
        assert!(changed(&settings, key, "18+").is_err());
    }
}
