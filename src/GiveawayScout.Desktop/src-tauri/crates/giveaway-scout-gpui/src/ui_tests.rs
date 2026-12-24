//! Exercise the real Scout view on GPUI's in-memory TestWindow. The demo
//! backend never starts a monitor, saves to disk or launches a browser.
use super::{Backend, Scout, Screen, input};
#[cfg(debug_assertions)]
use giveaway_scout_core::{DateFormat, InitialSyncMode, TimeFormat};
use gpui::{
    Entity, Focusable, Modifiers, ScrollDelta, ScrollEvent, ScrollSource, TestAppContext,
    TouchPhase, VisualTestContext, point, px, size,
};

fn window<'a>(
    cx: &'a mut TestAppContext,
    screen: &str,
    ru: bool,
) -> (Entity<Scout>, &'a mut VisualTestContext) {
    cx.update(input::bind);
    let demo = Backend::demo_profile(ru, screen == "onboarding");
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
        assert!(scout.keyboard_read);
    });
    press(cx, "shift-tab");
    cx.read(|app| assert!(!view.read(app).keyboard_read));
    press(cx, "tab enter");
    cx.read(|app| {
        let scout = view.read(app);
        assert_eq!(scout.backend.unread, 2);
        assert!(scout.backend.history[0].read_at_utc.is_some());
        assert!(scout.backend.history[1].read_at_utc.is_none());
        assert!(!scout.keyboard_read);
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
    cx.simulate_mouse_move(position, None, Modifiers::default());
    cx.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(-240.))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    draw(cx);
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
