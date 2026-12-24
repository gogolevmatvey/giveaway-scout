use super::*;
use giveaway_scout_core::SourcePhase;

#[test]
fn demo_opens_locally_and_keeps_counts_consistent() {
    let mut model = Backend::demo_profile(false, false);
    assert!(model.demo && model.engine.is_none());
    assert_eq!(model.unread, 3);
    assert_eq!(
        model.counts.notification_history,
        model.history.len() as u64
    );
    assert_eq!(model.history[0].title, "1000xRESIST");
    assert_eq!(
        model.history[5].origin_source,
        Some(GiveawaySource::Fanatical)
    );
    let first = model.history[0].id.clone();
    model.open(&first).unwrap();
    model.mark(&first).unwrap();
    assert_eq!(model.unread, 2);
    model.mark_all().unwrap();
    assert_eq!(model.unread, 0);
    assert!(model.history.iter().all(|n| n.read_at_utc.is_some()));
    model.clear().unwrap();
    assert!(model.history.is_empty());
    assert_eq!(model.counts, DataCounts::default());
    assert!(!model.has_more);
}

#[test]
fn both_first_launch_policies_use_the_same_isolated_demo() {
    for mode in [InitialSyncMode::Silent, InitialSyncMode::NotifyCurrent] {
        let mut model = Backend::demo_profile(true, true);
        let mut draft = model.settings.clone();
        assert_eq!(draft.language_code.as_deref(), Some("ru"));
        assert_eq!(draft.initial_sync_mode, None);
        assert!(model.history.is_empty());
        draft.initial_sync_mode = Some(mode);
        draft.source_display_order = Some(vec![GiveawaySource::EpicGamesStore]);
        draft.zeros_enabled = false;
        model.save(draft).unwrap();
        assert_eq!(model.history.is_empty(), mode == InitialSyncMode::Silent);
        assert_eq!(model.statuses[0].source, GiveawaySource::EpicGamesStore);
        model.check().unwrap();
        assert_eq!(model.statuses[0].phase, SourcePhase::Checking);
        model.demo_check_until = Some(Instant::now());
        assert!(model.poll());
        assert_eq!(model.statuses[0].phase, SourcePhase::Ok);
        assert_eq!(
            model
                .statuses
                .iter()
                .find(|s| s.source == GiveawaySource::Zeros)
                .unwrap()
                .phase,
            SourcePhase::Disabled
        );
    }
}

#[test]
fn invalid_setting_does_not_replace_active_configuration() {
    let mut model = Backend::demo_profile(false, false);
    let unchanged = model.settings.clone();
    let mut draft = unchanged.clone();
    draft.http_timeout_seconds = 0;
    assert!(model.save(draft).is_err());
    assert_eq!(model.settings, unchanged);
}

#[test]
fn links_must_be_http_without_credentials() {
    assert!(checked_url("https://store.steampowered.com/app/123/").is_ok());
    for url in [
        "file:///C:/Windows",
        "javascript:void(0)",
        "https://guest@example.org",
        "data:text/html,test",
        "invalid",
    ] {
        assert!(checked_url(url).is_err());
    }
}

#[test]
fn live_profile_is_separate_from_existing_application() {
    let profile = data_directory(None).unwrap();
    assert_eq!(profile, platform::default_data_directory(true).unwrap());
    for dev in [true, false] {
        let original = platform::default_data_directory(dev).unwrap();
        assert!(data_directory(Some(original)).is_err());
    }
}

#[test]
fn desktop_notifications_follow_display_language_and_platform() {
    let model = Backend::demo_profile(true, false);
    let giveaway = &model.history[5];
    let request = notifications::request(giveaway, "ru", true);
    assert_eq!(request.title, "Новая раздача: Breathedge");
    assert!(request.body.contains("Источник: Fanatical"));
    assert!(request.play_sound);
    let mobile = notifications::request(&model.history[6], "en", false);
    assert_eq!(mobile.title, "The Dark Meadow");
    assert!(mobile.body.contains("Epic Games · Android, iOS"));
    assert!(!mobile.play_sound);
}

#[test]
fn explicit_profile_cannot_silently_fall_back_to_default() {
    let parse = |args: &[&str]| {
        let args = args
            .iter()
            .map(std::ffi::OsString::from)
            .collect::<Vec<_>>();
        custom_data_directory(&args)
    };
    assert_eq!(parse(&["--autostart"]).unwrap(), None);
    for args in [
        vec!["--data-dir", "V:\\Test Profile"],
        vec!["--data-dir=V:\\Test Profile"],
    ] {
        assert_eq!(
            parse(&args).unwrap(),
            Some(PathBuf::from("V:\\Test Profile"))
        );
    }
    for args in [
        vec!["--data-dir"],
        vec!["--data-dir="],
        vec!["--data-dir", "--autostart"],
        vec!["--data-dir=foo", "--data-dir=bar"],
    ] {
        assert!(parse(&args).is_err());
    }
}
