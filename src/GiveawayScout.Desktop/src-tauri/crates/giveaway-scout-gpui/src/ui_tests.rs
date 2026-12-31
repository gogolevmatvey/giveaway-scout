//! Exercise the real Scout view on GPUI's in-memory TestWindow. The demo
//! backend never starts a monitor, saves to disk or launches a browser.
use super::{Backend, HistoryAction, Scout, Screen, input};
#[cfg(debug_assertions)]
use giveaway_scout_core::{DateFormat, GameStore, GiveawaySource, InitialSyncMode, TimeFormat};
use gpui::{
    Entity, Focusable, Modifiers, Pixels, Point, ScrollDelta, ScrollEvent, ScrollSource,
    TestAppContext, TouchPhase, VisualTestContext, point, px, size,
};

fn window<'a>(
    cx: &'a mut TestAppContext,
    screen: &str,
    ru: bool,
) -> (Entity<Scout>, &'a mut VisualTestContext) {
    let demo = Backend::demo_profile(ru, screen == "onboarding");
    window_with_profile(cx, screen, demo)
}

fn window_with_profile<'a>(
    cx: &'a mut TestAppContext,
    screen: &str,
    demo: Backend,
) -> (Entity<Scout>, &'a mut VisualTestContext) {
    cx.update(input::bind);
    let (view, cx) = cx.add_window_view(|w, cx| Scout::new(demo, screen, w, cx));
    cx.simulate_resize(size(px(1100.), px(740.)));
    draw(cx);
    (view, cx)
}

// TestWindow has no compositor. Drive next-frame focus and layout callbacks
// explicitly, including the bounded backdrop retries when there is no HWND.
fn draw(cx: &mut VisualTestContext) {
    for frame in 0..8 {
        cx.run_until_parked();
        let callbacks = cx.update(|w, app| {
            let count = w.simulate_next_frame(app);
            w.draw(app).clear(app);
            count
        });
        if frame > 0 && callbacks == 0 {
            break;
        }
    }
}

fn press(cx: &mut VisualTestContext, keys: &str) {
    cx.simulate_keystrokes(keys);
    draw(cx);
}

fn wheel_down(cx: &mut VisualTestContext, position: Point<Pixels>) {
    cx.simulate_mouse_move(position, None, Modifiers::default());
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(-240.))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    draw(cx);
}

// GPUI only records debug selectors in debug builds. Derive hit targets from
// the rendered geometry instead of assuming a font, scale or screen position.
#[cfg(debug_assertions)]
#[track_caller]
fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing visible control {selector}"));
    assert!(bounds.size.width > px(0.) && bounds.size.height > px(0.));
    let center = bounds.center();
    cx.simulate_mouse_move(center, None, Modifiers::default());
    cx.simulate_click(center, Modifiers::default());
    draw(cx);
}

#[cfg(debug_assertions)]
mod scrollbars {
    use super::*;
    use crate::Track;
    use gpui::MouseButton::Left;

    fn grab(view: &Entity<Scout>, cx: &mut VisualTestContext, id: &'static str) -> Track {
        let thumb = cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("missing {id}"));
        cx.simulate_mouse_move(thumb.center(), None, Modifiers::default());
        cx.simulate_mouse_down(thumb.center(), Left, Modifiers::default());
        draw(cx);
        cx.read(|app| {
            let drag = view
                .read(app)
                .bar
                .as_ref()
                .unwrap_or_else(|| panic!("missed {id}"));
            drag.handle.clone()
        })
    }

    // Leave the thumb horizontally and cross both ends of the viewport
    // before releasing over an unrelated control or outside the menu.
    fn drag_to_edges(view: &Entity<Scout>, cx: &mut VisualTestContext, id: &'static str) -> Track {
        let track = grab(view, cx, id);
        let bounds = track.bounds();
        let bottom = point(bounds.center().x, bounds.bottom() + px(5.));
        let top = point(bounds.center().x, bounds.top() - px(5.));
        assert!(track.max_offset().y > px(0.));
        cx.simulate_mouse_move(bottom, Left, Modifiers::default());
        draw(cx);
        assert!(
            (track.offset().y + track.max_offset().y).abs() <= px(1.),
            "{id}"
        );
        cx.simulate_mouse_move(top, Left, Modifiers::default());
        draw(cx);
        assert_eq!(track.offset().y, px(0.), "{id}");
        cx.simulate_mouse_up(top, Left, Modifiers::default());
        draw(cx);
        cx.read(|app| assert!(view.read(app).bar.is_none()));
        cx.simulate_mouse_move(bottom, None, Modifiers::default());
        draw(cx);
        assert_eq!(track.offset().y, px(0.), "{id}");
        track
    }

    #[gpui::test]
    fn country_drag_preserves_the_open_menu_selection_and_background(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, "sources", false);
        let background = cx.debug_bounds("settings-scroll").unwrap();
        for country in ["steam-country", "epic-country"] {
            click(cx, country);
            let options = drag_to_edges(&view, cx, "options-scroll");
            wheel_down(cx, options.bounds().center());
            let after_wheel = options.offset().y;
            assert!(after_wheel < px(0.));
            press(cx, "end");
            assert!(options.offset().y < after_wheel);
            assert_eq!(cx.debug_bounds("settings-scroll").unwrap(), background);
            cx.read(|app| {
                let scout = view.read(app);
                assert!(scout.draft == scout.backend.settings);
                assert_eq!(scout.source_scroll.offset().y, px(0.));
            });
            press(cx, "escape");
        }
        drag_to_edges(&view, cx, "settings-scroll");
    }

    #[gpui::test]
    fn narrow_setup_scroll_and_country_picker_do_not_commit_choices(cx: &mut TestAppContext) {
        let mut profile = Backend::demo_profile(true, true);
        // The extra recovery notice makes the initial setup itself overflow.
        profile.recovery = Some("scout-backup.db".into());
        let (view, cx) = window_with_profile(cx, "onboarding", profile);
        cx.simulate_resize(size(px(760.), px(600.)));
        draw(cx);
        drag_to_edges(&view, cx, "setup-scroll");
        click(cx, "steam-country");
        drag_to_edges(&view, cx, "options-scroll");
        press(cx, "escape");
        cx.read(|app| {
            let scout = view.read(app);
            assert!(scout.screen == Screen::Onboarding);
            assert!(scout.draft.initial_sync_mode.is_none());
            assert_eq!(scout.draft.steam_country.as_deref(), Some("RU"));
        });
    }

    #[gpui::test]
    fn narrow_home_tracks_scroll_independently_and_release_on_blur(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, "home", true);
        cx.update(|w, _| w.activate_window());
        cx.simulate_resize(size(px(760.), px(600.)));
        draw(cx);
        drag_to_edges(&view, cx, "sources-track");
        let history = grab(&view, cx, "history-track");
        cx.read(|app| assert!(view.read(app).history_scroll.is_scrollbar_dragging()));
        let end = history.bounds().bottom_right();
        cx.simulate_mouse_move(end, Left, Modifiers::default());
        draw(cx);
        cx.read(|app| {
            let scout = view.read(app);
            let last = scout
                .history_scroll
                .bounds_for_item(scout.backend.history.len() - 1)
                .expect("dragging to the end should reveal the last notification");
            assert!((last.bottom() - history.bounds().bottom()).abs() <= px(1.));
            assert_eq!(scout.source_scroll.offset().y, px(0.));
            assert_eq!(scout.backend.unread, 3);
        });
        cx.simulate_mouse_move(history.bounds().origin, Left, Modifiers::default());
        draw(cx);
        cx.read(|app| {
            let first = view.read(app).history_scroll.logical_scroll_top();
            assert_eq!(first.item_ix, 0);
            assert_eq!(first.offset_in_item, px(0.));
        });
        cx.deactivate_window();
        draw(cx);
        cx.read(|app| {
            let scout = view.read(app);
            assert!(scout.bar.is_none());
            assert!(!scout.history_scroll.is_scrollbar_dragging());
        });
    }

    #[gpui::test]
    fn returning_without_the_left_button_cancels_a_missed_release(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, "sources", false);
        click(cx, "steam-country");
        let menu = grab(&view, cx, "options-scroll");
        let before = menu.offset();
        // The native window never received mouse-up outside its client area.
        cx.simulate_mouse_move(menu.bounds().origin, None, Modifiers::default());
        draw(cx);
        cx.read(|app| assert!(view.read(app).bar.is_none()));
        cx.simulate_mouse_move(menu.bounds().bottom_right(), Left, Modifiers::default());
        cx.simulate_mouse_up(menu.bounds().center(), Left, Modifiers::default());
        draw(cx);
        assert_eq!(menu.offset(), before);
        assert!(cx.debug_bounds("options-scroll").is_some());
        cx.read(|app| assert!(view.read(app).draft == view.read(app).backend.settings));
    }

    #[gpui::test]
    fn closing_a_popup_or_switching_tabs_releases_the_thumb(cx: &mut TestAppContext) {
        let (view, cx) = window(cx, "sources", false);
        for key in ["escape", "tab"] {
            click(cx, "steam-country");
            let menu = grab(&view, cx, "options-scroll");
            press(cx, key);
            cx.read(|app| assert!(view.read(app).bar.is_none()));
            cx.simulate_mouse_up(menu.bounds().center(), Left, Modifiers::default());
            draw(cx);
        }
        grab(&view, cx, "settings-scroll");
        press(cx, "ctrl-tab");
        cx.read(|app| {
            let scout = view.read(app);
            assert_eq!(scout.prefs.tab, 1);
            assert!(scout.bar.is_none());
        });
    }
}

#[gpui::test]
fn steam_news_tab_cycle_opens_announcement_separately(cx: &mut TestAppContext) {
    let (view, cx) = window(cx, "steam-news", false);
    press(cx, "tab tab");
    cx.read(|app| assert_eq!(view.read(app).keyboard_action, HistoryAction::Announcement));
    press(cx, "tab");
    cx.read(|app| assert_eq!(view.read(app).keyboard_action, HistoryAction::MarkRead));
    press(cx, "shift-tab");
    cx.read(|app| assert_eq!(view.read(app).keyboard_action, HistoryAction::Announcement));
    press(cx, "enter");
    cx.read(|app| {
        let scout = view.read(app);
        assert_eq!(scout.backend.unread, 2);
        assert!(scout.backend.history[0].read_at_utc.is_some());
        assert_eq!(scout.keyboard_action, HistoryAction::Open);
    });
    press(cx, "tab tab");
    cx.read(|app| assert_eq!(view.read(app).keyboard, Some(1)));
    press(cx, "shift-tab");
    cx.read(|app| {
        let scout = view.read(app);
        assert_eq!(scout.keyboard, Some(0));
        assert_eq!(scout.keyboard_action, HistoryAction::Announcement);
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn steam_news_announcement_click_does_not_activate_store_link(cx: &mut TestAppContext) {
    let (view, cx) = window(cx, "steam-news", true);
    cx.simulate_resize(size(px(760.), px(600.)));
    view.update(cx, |scout, cx| {
        scout.backend.history[0]
            .steam_news
            .as_mut()
            .unwrap()
            .announcement_url = "https://example.com/".into();
        cx.notify();
    });
    draw(cx);
    // The failed announcement must leave the item unread. A bubbling click
    // would activate the valid game URL and inadvertently mark the card read.
    click(cx, "announcement-0");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(!scout.error.is_empty());
        assert_eq!(scout.backend.unread, 3);
    });
    click(cx, "announcement-1");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(scout.error.is_empty());
        assert_eq!(scout.backend.unread, 2);
        assert!(scout.backend.history[0].read_at_utc.is_none());
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn steam_news_obeys_the_store_filter_and_keeps_its_preference(cx: &mut TestAppContext) {
    let (view, cx) = window(cx, "steam-news-settings", false);
    click(cx, "source-steamNews");
    cx.read(|app| assert!(!view.read(app).draft.steam_news_enabled));
    click(cx, "source-steamNews");
    click(cx, "steamNotifications");
    assert!(cx.debug_bounds("source-steamNews").is_none());
    click(cx, "apply");
    cx.read(|app| {
        let saved = &view.read(app).backend.settings;
        assert!(saved.steam_news_enabled);
        assert!(!saved.allows_source(GiveawaySource::SteamNews));
    });
}

#[gpui::test]
fn keyboard_distinguishes_notification_from_its_read_button(cx: &mut TestAppContext) {
    let (view, cx) = window(cx, "home", false);
    cx.update(|w, app| {
        let scout = view.read(app);
        assert!(scout.backend.demo && scout.focus.is_focused(w));
        assert_eq!(scout.backend.unread, 3);
        assert_eq!(scout.keyboard, None);
    });
    press(cx, "tab tab");
    cx.read(|app| {
        let scout = view.read(app);
        assert_eq!(scout.keyboard, Some(0));
        assert_eq!(scout.keyboard_action, HistoryAction::MarkRead);
    });
    press(cx, "shift-tab");
    cx.read(|app| assert_eq!(view.read(app).keyboard_action, HistoryAction::Open));
    press(cx, "tab enter");
    cx.read(|app| {
        let scout = view.read(app);
        assert_eq!(scout.backend.unread, 2);
        assert!(scout.backend.history[0].read_at_utc.is_some());
        assert!(scout.backend.history[1].read_at_utc.is_none());
        assert_eq!(scout.keyboard_action, HistoryAction::Open);
    });
    press(cx, "tab");
    cx.read(|app| assert_eq!(view.read(app).keyboard, Some(1)));
    press(cx, "escape");
    cx.read(|app| assert_eq!(view.read(app).keyboard, None));
}

#[gpui::test]
fn narrow_history_reveals_selection_and_scroll_clears_keyboard_focus(cx: &mut TestAppContext) {
    let (view, cx) = window(cx, "home", true);
    cx.simulate_resize(size(px(760.), px(600.)));
    draw(cx);
    press(cx, "end");
    cx.read(|app| {
        let scout = view.read(app);
        assert_eq!(scout.keyboard, Some(scout.backend.history.len() - 1));
        assert!(scout.history_scroll.logical_scroll_top().item_ix > 0);
    });
    press(cx, "home");
    let position = cx.read(|app| {
        let scout = view.read(app);
        assert_eq!(scout.keyboard, Some(0));
        assert_eq!(scout.history_scroll.logical_scroll_top().item_ix, 0);
        scout.history_scroll.viewport_bounds().center()
    });
    wheel_down(cx, position);
    cx.read(|app| {
        let scout = view.read(app);
        assert!(scout.history_scroll.logical_scroll_top().item_ix > 0);
        assert_eq!(scout.keyboard, None);
        assert_eq!(scout.backend.unread, 3);
        assert_eq!(scout.source_scroll.offset().y, px(0.));
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn read_all_click_updates_every_record_including_offscreen_items(cx: &mut TestAppContext) {
    let (view, cx) = window(cx, "home", false);
    // Ensure an item outside the viewport needs marking too.
    view.update(cx, |scout, cx| {
        scout.backend.history.last_mut().unwrap().read_at_utc = None;
        scout.backend.reload_history().unwrap();
        cx.notify();
    });
    draw(cx);
    cx.read(|app| assert_eq!(view.read(app).backend.unread, 4));
    click(cx, "read-all");
    cx.read(|app| {
        let scout = view.read(app);
        assert_eq!(scout.backend.unread, 0);
        assert!(
            scout
                .backend
                .history
                .iter()
                .all(|n| n.read_at_utc.is_some())
        );
        assert!(scout.screen == Screen::Home);
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn closing_dirty_settings_asks_before_discard_and_restores_home_focus(cx: &mut TestAppContext) {
    let (view, cx) = window(cx, "home", false);
    click(cx, "settings");
    press(cx, "ctrl-tab");
    press(cx, "ctrl-tab");
    cx.read(|app| assert_eq!(view.read(app).prefs.tab, 2));
    click(cx, "ru");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(scout.ru());
        assert_eq!(scout.backend.settings.language_code.as_deref(), Some("en"));
    });
    press(cx, "escape");
    assert!(cx.debug_bounds("discard").is_some());
    press(cx, "escape");
    assert!(cx.debug_bounds("discard").is_none());
    cx.read(|app| assert!(view.read(app).ru()));
    press(cx, "escape");
    click(cx, "discard");
    cx.update(|w, app| {
        let scout = view.read(app);
        assert!(scout.screen == Screen::Home && scout.focus.is_focused(w));
        assert!(!scout.ru());
        assert!(scout.draft == scout.backend.settings);
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn banner_precedes_monitoring_and_installs_without_settings(cx: &mut TestAppContext) {
    use crate::backend::Phase;

    let (view, cx) = window_with_profile(cx, "home", update_profile(true));
    cx.simulate_resize(size(px(760.), px(600.)));
    draw(cx);
    let install = cx.debug_bounds("banner-install").unwrap();
    let notes = cx.debug_bounds("release-notes").unwrap();
    let dismiss = cx.debug_bounds("dismiss-update").unwrap();
    assert!(install.bottom() < cx.debug_bounds("settings").unwrap().top());
    assert!(install.right() < notes.left() && notes.right() < dismiss.left());
    assert!(dismiss.right() < px(760.));
    click(cx, "banner-install");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(scout.screen == Screen::Home && scout.release_notes.is_none());
        assert_eq!(scout.backend.updates.phase, Phase::Installing);
    });
    assert!(cx.debug_bounds("banner-install").is_none());
    click(cx, "dismiss-update");
    cx.read(|app| assert!(!view.read(app).backend.updates.dismissed));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn notes_are_modal_localized_and_do_not_install_or_dismiss(cx: &mut TestAppContext) {
    let (view, cx) = window_with_profile(cx, "home", update_profile(true));
    let before = cx.debug_bounds("settings").unwrap();
    click(cx, "release-notes");
    press(cx, "tab ctrl-,");
    click(cx, "banner-install");
    cx.read(|app| {
        let scout = view.read(app);
        let notes = scout.release_notes.as_ref().unwrap();
        assert_eq!(notes.text.as_ref(), "Исправления");
        assert_eq!(
            notes.version,
            scout.backend.updates.candidate.as_ref().unwrap().version
        );
        assert_eq!(
            scout.backend.updates.phase,
            crate::backend::Phase::Available
        );
        assert!(scout.screen == Screen::Home);
    });
    press(cx, "escape");
    assert!(cx.debug_bounds("close-notes").is_none());
    click(cx, "release-notes");
    click(cx, "close-notes");
    cx.update(|w, app| {
        let scout = view.read(app);
        assert!(scout.release_notes.is_none() && scout.focus.is_focused(w));
        assert!(!scout.backend.updates.dismissed);
    });
    click(cx, "dismiss-update");
    assert!(cx.debug_bounds("release-notes").is_none());
    assert!(cx.debug_bounds("banner-install").is_none());
    assert!(cx.debug_bounds("settings").unwrap().top() < before.top());
}

#[cfg(debug_assertions)]
#[gpui::test]
fn long_notes_scroll_in_a_small_window_and_missing_notes_have_a_fallback(cx: &mut TestAppContext) {
    let mut profile = update_profile(false);
    let item = profile.updates.candidate.as_mut().unwrap();
    item.notes_by_language
        .insert("en".into(), "Item\n".repeat(150));
    let (view, cx) = window_with_profile(cx, "home", profile);
    cx.simulate_resize(size(px(760.), px(600.)));
    draw(cx);
    click(cx, "release-notes");
    let start = cx.debug_bounds("release-notes-scroll").unwrap();
    press(cx, "end");
    assert!(cx.debug_bounds("release-notes-scroll").unwrap().top() > start.top());
    assert!(cx.debug_bounds("close-notes").unwrap().bottom() <= px(600.));
    click(cx, "close-notes");
    view.update(cx, |scout, cx| {
        scout
            .backend
            .updates
            .candidate
            .as_mut()
            .unwrap()
            .notes_by_language
            .clear();
        cx.notify();
    });
    draw(cx);
    click(cx, "release-notes");
    cx.read(|app| {
        let scout = view.read(app);
        assert_eq!(
            scout.release_notes.as_ref().unwrap().text.as_ref(),
            scout.t("releaseNotesEmpty")
        );
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn settings_offer_install_immediately_and_hide_it_while_busy(cx: &mut TestAppContext) {
    let (view, cx) = window_with_profile(cx, "updates", update_profile(false));
    click(cx, "update-install");
    cx.read(|app| {
        assert_eq!(
            view.read(app).backend.updates.phase,
            crate::backend::Phase::Installing
        )
    });
    assert!(cx.debug_bounds("update-install").is_none());
}

#[cfg(debug_assertions)]
fn update_profile(ru: bool) -> Backend {
    let mut profile = Backend::demo_profile(ru, false);
    profile.updates.unavailable = None;
    profile.updates.phase = crate::backend::Phase::Available;
    let notes = std::collections::BTreeMap::from([
        ("ru".to_owned(), "Исправления".to_owned()),
        ("en".to_owned(), "Fixes".to_owned()),
    ]);
    #[cfg(target_os = "linux")]
    let candidate = serde_json::from_value(serde_json::json!({
        "version": "2.0.0-1", "sha256": "a".repeat(64), "notes": notes
    }))
    .unwrap();
    #[cfg(not(target_os = "linux"))]
    let candidate = giveaway_scout_updater::UpdateCandidate {
        version: "2.0.0".into(),
        notes: String::new(),
        notes_by_language: notes,
        url: "https://example.invalid/setup.exe".parse().unwrap(),
        signature: String::new(),
        filename: "setup.exe".into(),
    };
    profile.updates.candidate = Some(candidate);
    profile
}

#[cfg(debug_assertions)]
#[gpui::test]
fn cleanup_is_enabled_by_default_and_changes_only_on_save(cx: &mut TestAppContext) {
    let (view, cx) = window(cx, "updates", true);
    cx.simulate_resize(size(px(760.), px(600.)));
    draw(cx);
    click(cx, "autoCleanupEnabled");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(scout.backend.settings.auto_cleanup_enabled);
        assert!(!scout.draft.auto_cleanup_enabled);
    });
    click(cx, "autoCleanupEnabled");
    cx.read(|app| {
        let scout = view.read(app);
        assert_eq!(scout.draft, scout.backend.settings);
    });
    click(cx, "autoCleanupEnabled");
    click(cx, "apply");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(scout.screen == Screen::Home);
        assert!(!scout.backend.settings.auto_cleanup_enabled);
    });
    click(cx, "settings");
    click(cx, "defaults");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(scout.draft.auto_cleanup_enabled);
        assert!(!scout.backend.settings.auto_cleanup_enabled);
    });
    press(cx, "escape");
    click(cx, "discard");
    cx.read(|app| assert!(!view.read(app).backend.settings.auto_cleanup_enabled));
}

#[cfg(debug_assertions)]
#[gpui::test]
fn saving_language_keeps_independent_formats_across_dialogs(cx: &mut TestAppContext) {
    let (view, cx) = window(cx, "application", true);
    cx.simulate_resize(size(px(760.), px(600.)));
    draw(cx);
    let english = cx.debug_bounds("en").unwrap();
    let russian = cx.debug_bounds("ru").unwrap();
    assert!(english.center().x < russian.center().x);
    click(cx, "en");
    click(cx, "apply");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(scout.screen == Screen::Home);
        assert!(scout.error.is_empty());
        assert_eq!(scout.backend.settings.language_code.as_deref(), Some("en"));
        assert!(scout.backend.settings.date_format == DateFormat::Dmy);
        assert!(scout.backend.settings.time_format == TimeFormat::H24);
    });
    click(cx, "settings");
    cx.read(|app| assert!(!view.read(app).ru()));
    press(cx, "escape");
    cx.read(|app| assert!(view.read(app).screen == Screen::Home));
    assert!(cx.simulate_close());
}

#[gpui::test]
fn network_editor_blocks_invalid_input_then_accepts_a_valid_timeout(cx: &mut TestAppContext) {
    let (view, cx) = window(cx, "network", false);
    let original = cx.update(|w, app| {
        let scout = view.read(app);
        let focus = scout.inputs["http-timeout"].read(app).focus_handle(app);
        let original = scout.backend.settings.http_timeout_seconds;
        w.focus(&focus, app);
        original
    });
    draw(cx);
    press(cx, "ctrl-a 0");
    press(cx, "ctrl-s");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(scout.screen == Screen::Settings);
        assert_eq!(scout.backend.settings.http_timeout_seconds, original);
    });
    press(cx, "ctrl-a 4 7");
    cx.read(|app| assert_eq!(view.read(app).draft.http_timeout_seconds, 47));
    press(cx, "ctrl-s");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(scout.screen == Screen::Home);
        assert_eq!(scout.backend.settings.http_timeout_seconds, 47);
        assert!(scout.inputs.is_empty());
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn onboarding_waits_for_explicit_choice_before_showing_existing_giveaways(cx: &mut TestAppContext) {
    let (view, cx) = window(cx, "onboarding", false);
    press(cx, "escape");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(scout.screen == Screen::Onboarding);
        assert!(scout.backend.settings.initial_sync_mode.is_none());
        assert!(scout.backend.history.is_empty());
    });
    click(cx, "notifyCurrent");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(scout.screen == Screen::Home);
        assert!(scout.backend.settings.initial_sync_mode == Some(InitialSyncMode::NotifyCurrent));
        assert!(!scout.backend.history.is_empty());
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn onboarding_requires_countries_only_for_enabled_stores(cx: &mut TestAppContext) {
    let mut profile = Backend::demo_profile(true, true);
    profile.settings.steam_country = None;
    profile.settings.epic_games_country = None;
    profile.settings.epic_games_store_enabled = false;
    let (view, cx) = window_with_profile(cx, "onboarding", profile);
    click(cx, "silent");
    assert!(cx.debug_bounds("country-error").is_some());
    click(cx, "steamNotifications");
    click(cx, "notifyCurrent");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(scout.screen == Screen::Onboarding);
        assert!(scout.backend.settings.initial_sync_mode.is_none());
        assert!(scout.backend.settings.steam_notifications_enabled);
    });
    click(cx, "epicGamesNotifications");
    assert!(cx.debug_bounds("country-error").is_none());
    click(cx, "silent");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(scout.screen == Screen::Home);
        let saved = &scout.backend.settings;
        assert!(!saved.epic_games_notifications_enabled && !saved.steam_notifications_enabled);
        assert!(saved.steam_db_enabled && saved.epic_games_store_enabled);
        assert!(saved.allows_source(GiveawaySource::GamerPower));
    });
    click(cx, "settings");
    click(cx, "epicGamesNotifications");
    press(cx, "ctrl-s");
    cx.read(|app| assert!(view.read(app).screen == Screen::Settings));
    click(cx, "epic-country");
    press(cx, "down enter");
    press(cx, "ctrl-s");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(scout.screen == Screen::Home);
        assert!(
            scout
                .backend
                .settings
                .allows_source(GiveawaySource::EpicGamesStore)
        );
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn disabled_store_keeps_its_country_and_ignores_picker_clicks(cx: &mut TestAppContext) {
    let (view, cx) = window(cx, "onboarding", false);
    cx.simulate_resize(size(px(760.), px(600.)));
    draw(cx);
    click(cx, "steamNotifications");
    click(cx, "steam-country");
    assert!(cx.debug_bounds("epic-country").is_some());
    click(cx, "epic-country");
    assert!(cx.debug_bounds("steam-country").is_none());
    press(cx, "escape");
    click(cx, "notifyCurrent");
    cx.read(|app| {
        let backend = &view.read(app).backend;
        let saved = &backend.settings;
        assert_eq!(saved.steam_country.as_deref(), Some("RU"));
        assert_eq!(saved.epic_games_country.as_deref(), Some("RU"));
        assert!(!saved.steam_notifications_enabled && saved.epic_games_notifications_enabled);
        assert!(backend.history.iter().all(|n| n.store != GameStore::Steam));
        assert!(
            backend
                .history
                .iter()
                .any(|n| n.store == GameStore::EpicGames)
        );
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn store_switches_share_a_draft_and_keep_manual_source_preferences(cx: &mut TestAppContext) {
    let (view, cx) = window(cx, "home", false);
    click(cx, "settings");
    click(cx, "source-steamDb");
    click(cx, "steamNotifications");
    assert!(cx.debug_bounds("source-steamDb").is_none());
    press(cx, "ctrl-tab");
    click(cx, "epicGamesNotifications");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(!scout.draft.steam_notifications_enabled);
        assert!(!scout.draft.epic_games_notifications_enabled);
        assert!(scout.backend.settings.steam_notifications_enabled);
    });
    click(cx, "apply");
    click(cx, "home-source-steamDb");
    click(cx, "home-source-freeSteamKeys");
    cx.read(|app| {
        let saved = &view.read(app).backend.settings;
        assert!(!saved.steam_db_enabled && saved.free_steam_keys_enabled);
        assert!(!saved.allows_source(GiveawaySource::FreeSteamKeys));
        assert!(saved.allows_source(GiveawaySource::GamesForFarm));
    });
    click(cx, "settings");
    click(cx, "steamNotifications");
    press(cx, "escape");
    click(cx, "discard");
    cx.read(|app| assert!(!view.read(app).backend.settings.steam_notifications_enabled));
    click(cx, "settings");
    press(cx, "ctrl-tab");
    click(cx, "steamNotifications");
    press(cx, "ctrl-shift-tab");
    assert!(cx.debug_bounds("source-steamDb").is_some());
    click(cx, "apply");
    cx.read(|app| {
        let saved = &view.read(app).backend.settings;
        assert!(!saved.allows_source(GiveawaySource::SteamDb));
        assert!(saved.allows_source(GiveawaySource::FreeSteamKeys));
        assert!(!saved.allows_source(GiveawaySource::EpicGamesStore));
    });
}

#[cfg(debug_assertions)]
#[gpui::test]
fn silent_onboarding_leaves_history_empty(cx: &mut TestAppContext) {
    let (view, cx) = window(cx, "onboarding", true);
    click(cx, "silent");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(scout.screen == Screen::Home);
        assert!(scout.backend.settings.initial_sync_mode == Some(InitialSyncMode::Silent));
        assert!(scout.backend.history.is_empty());
        assert_eq!(scout.backend.unread, 0);
    });
}

#[cfg(all(debug_assertions, target_os = "linux"))]
#[gpui::test]
fn chromium_first_setup_can_continue_without_installing(cx: &mut TestAppContext) {
    let mut demo = Backend::demo_profile(true, true);
    demo.browser = false;
    let (view, cx) = window_with_profile(cx, "onboarding", demo);
    click(cx, "silent");
    press(cx, "escape");
    cx.read(|app| assert!(view.read(app).backend.settings.initial_sync_mode.is_none()));
    click(cx, "silent");
    click(cx, "chromium-back");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(scout.screen == Screen::Home);
        assert!(scout.backend.settings.fanatical_enabled);
        assert!(!scout.backend.browser);
    });
}

#[cfg(all(debug_assertions, target_os = "linux"))]
#[gpui::test]
fn chromium_manual_source_switches_do_not_install_implicitly(cx: &mut TestAppContext) {
    let mut demo = Backend::demo_profile(false, false);
    demo.browser = false;
    demo.settings.fanatical_enabled = false;
    demo.settings.epic_games_store_enabled = false;
    demo.settings.source_display_order = Some(vec![
        GiveawaySource::Fanatical,
        GiveawaySource::EpicGamesStore,
    ]);
    demo.save(demo.settings.clone()).unwrap();
    let (view, cx) = window_with_profile(cx, "home", demo);
    click(cx, "home-source-fanatical");
    click(cx, "chromium-back");
    click(cx, "home-source-epicGamesStore");
    click(cx, "chromium-back");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(!scout.backend.settings.fanatical_enabled);
        assert!(scout.backend.settings.epic_games_store_enabled);
        assert!(!scout.backend.browser);
    });
    click(cx, "settings");
    click(cx, "source-fanatical");
    click(cx, "chromium-install");
    cx.read(|app| {
        let scout = view.read(app);
        assert!(scout.backend.browser);
        assert!(scout.draft.fanatical_enabled);
        assert!(!scout.backend.settings.fanatical_enabled);
    });
    click(cx, "apply");
    cx.read(|app| assert!(view.read(app).backend.settings.fanatical_enabled));
}
