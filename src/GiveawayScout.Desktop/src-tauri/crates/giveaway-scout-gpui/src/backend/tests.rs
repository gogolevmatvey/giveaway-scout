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
    model.visit(&first, HistoryAction::MarkRead).unwrap();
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
fn epic_fallback_uses_the_store_in_history_and_system_notifications() {
    for (ru, label) in [
        (false, "Epic Games Store · Giveaway"),
        (true, "Epic Games Store · Раздача"),
    ] {
        let mut model = Backend::demo_profile(ru, false);
        model.demo_epic_fallback(false);
        let card = &model.history[0];
        assert_eq!(crate::format::describe(card, ru), label);
        let toast = notifications::request(card, &model.settings);
        assert!(toast.body.contains("Epic Games Store"));
        assert!(!toast.body.contains("GamerPower"));
        assert!(!toast.body.contains("Givee Club"));
    }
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
fn steam_news_links_are_checked_against_the_game_and_steam_origin() {
    let mut profile = Backend::demo_profile(true, false);
    profile.demo_steam_news();
    let game = &mut profile.history[0];
    assert!(checked_announcement(game).is_ok());
    let valid = "https://steamcommunity.com/ogg/3751810/announcements/detail/759583093144160201";
    game.steam_news.as_mut().unwrap().announcement_url = valid.into();
    assert_eq!(checked_announcement(game).unwrap().as_str(), valid);
    for bad in [
        valid.replace("3751810", "3751811"),
        valid.replace("https:", "http:"),
        valid.replace("steamcommunity.com", "steamcommunity.com.example.com"),
        valid.replace("steamcommunity.com", "fake@steamcommunity.com"),
        valid.replace("detail", "redirect"),
        format!("{valid}?redirect=elsewhere"),
        "https://store.steampowered.com/news/externalpost/steam_community_announcements/not-an-id"
            .into(),
    ] {
        game.steam_news.as_mut().unwrap().announcement_url = bad;
        assert!(checked_announcement(game).is_err());
    }
}

#[test]
fn steam_news_cards_and_system_notifications_share_the_date_and_status() {
    for (ru, day, heading, overdue) in [
        (
            true,
            "Предварительно 29.12.2026",
            "Станет платной",
            "игра пока бесплатна",
        ),
        (
            false,
            "Tentatively 12/29/2026",
            "Going paid",
            "game is still free",
        ),
    ] {
        let mut profile = Backend::demo_profile(ru, false);
        profile.demo_steam_news();
        let request = notifications::request(&profile.history[0], &profile.settings);
        assert_eq!(request.title, "CyberArena");
        assert!(
            request
                .body
                .contains(&format!("Steam · Steam News · {heading}"))
        );
        assert!(request.body.ends_with(day));
        let exact = notifications::request(&profile.history[1], &profile.settings);
        assert!(exact.body.ends_with(&crate::format::stamp(
            "2026-12-29T18:00:00Z",
            &profile.settings
        )));
        let late = notifications::request(&profile.history[2], &profile.settings);
        assert!(late.body.contains(overdue));
        for row in &profile.history[2..6] {
            let body = notifications::request(row, &profile.settings).body;
            assert!(
                !body.contains("steamNews.") && !body.contains(heading) && !body.contains("2026")
            );
        }
    }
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
    let request = notifications::request(giveaway, &model.settings);
    assert_eq!(request.title, "Новая раздача: Breathedge");
    assert!(request.body.contains("Источник: Fanatical"));
    assert!(request.play_sound);
    let mut english = model.settings.clone();
    english.language_code = Some("en".into());
    english.notification_sound_enabled = false;
    let mobile = notifications::request(&model.history[6], &english);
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
