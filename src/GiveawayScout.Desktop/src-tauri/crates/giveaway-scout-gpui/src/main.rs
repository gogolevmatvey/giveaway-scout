#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

const fn development() -> bool {
    cfg!(test) || cfg!(debug_assertions) || cfg!(feature = "ui-tests")
}

mod backdrop;
mod backend;
mod format;
mod home;
mod input;
mod settings;
mod shell;
#[cfg(test)]
mod ui_tests;
use backend::{Backend, HistoryAction};
use format::{countries, default_settings};
use giveaway_scout_core::{
    AppSettings, DateFormat, GiveawaySource, NotificationRecord, SourcePhase, TimeFormat,
};
use gpui::{prelude::*, *};
use std::{borrow::Cow, collections::HashMap, time::Duration};

struct Artwork;
impl AssetSource for Artwork {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        let data: Option<&'static [u8]> = include!(concat!(env!("OUT_DIR"), "/icons.rs"));
        Ok(data.map(Cow::Borrowed))
    }
    fn list(&self, _: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(vec![])
    }
}
fn icon(name: &'static str, size: f32, color: u32) -> impl IntoElement {
    svg()
        .path(format!("{name}.svg"))
        .size(px(size))
        .flex_shrink_0()
        .text_color(rgb(color))
}
#[derive(Copy, Clone, PartialEq, Eq)]
enum Screen {
    Home,
    Settings,
    Onboarding,
}
#[derive(Clone)]
enum Track {
    Fixed(ScrollHandle),
    History(ListState),
}
const HISTORY_ROW_ESTIMATE: Pixels = px(82.);
impl Track {
    fn bounds(&self) -> Bounds<Pixels> {
        match self {
            Self::Fixed(h) => h.bounds(),
            Self::History(h) => h.viewport_bounds(),
        }
    }
    fn offset(&self) -> Point<Pixels> {
        match self {
            Self::Fixed(h) => h.offset(),
            Self::History(h) => h.scroll_px_offset_for_scrollbar(),
        }
    }
    fn max_offset(&self) -> Point<Pixels> {
        match self {
            Self::Fixed(h) => h.max_offset(),
            Self::History(h) => h.max_offset_for_scrollbar(),
        }
    }
    fn set_offset(&self, pos: Point<Pixels>) {
        match self {
            Self::Fixed(h) => h.set_offset(pos),
            // Off-screen cards have estimated heights. At either end, anchor
            // to the actual first/last item rather than an estimated pixel.
            Self::History(h) if pos.y >= px(0.) => h.scroll_to(ListOffset::default()),
            Self::History(h) if pos.y <= -h.max_offset_for_scrollbar().y => h.scroll_to_end(),
            Self::History(h) => h.set_offset_from_scrollbar(pos),
        }
    }
}
struct DragBar {
    handle: Track,
    start: f32,
    offset: f32,
    scale: f32,
}
impl Drop for DragBar {
    fn drop(&mut self) {
        if let Track::History(list) = &self.handle {
            list.scrollbar_drag_ended();
        }
    }
}
struct Scout {
    backend: Backend,
    shell: shell::Shell,
    draft: AppSettings,
    prefs: settings::SettingsUi,
    release_notes: Option<settings::ReleaseNotes>,
    screen: Screen,
    inputs: HashMap<String, Entity<input::TextInput>>,
    focus: FocusHandle,
    source_scroll: ScrollHandle,
    history_scroll: ListState,
    glow: std::sync::Arc<RenderImage>,
    backdrop: Option<std::sync::Arc<RenderImage>>,
    modal_ready: bool,
    capture_attempt: u8,
    modal_geometry: Option<(Size<Pixels>, f32)>,
    bar: Option<DragBar>,
    expanded: Option<GiveawaySource>,
    error: String,
    check_text: String,
    test_text: String,
    keyboard: Option<usize>,
    keyboard_action: HistoryAction,
    last_view: Option<(Size<Pixels>, Screen, usize, bool)>,
}
impl Scout {
    fn new(mut backend: Backend, screen_arg: &str, w: &mut Window, cx: &mut Context<Self>) -> Self {
        if backend.demo && matches!(screen_arg, "steam-news" | "steam-news-settings") {
            backend.demo_steam_news();
        }
        let expanded = if backend.demo && matches!(screen_arg, "epic-warning" | "epic-mixed") {
            let mixed = screen_arg == "epic-mixed";
            backend.demo_epic_fallback(mixed);
            mixed.then_some(GiveawaySource::EpicGamesStore)
        } else {
            None
        };
        let show_epic_component = backend.demo && screen_arg == "epic-component";
        if show_epic_component {
            // Keep the optional component hint visible without scrolling at 760 × 600.
            let mut order = vec![GiveawaySource::EpicGamesStore];
            if cfg!(target_os = "linux") {
                order.push(GiveawaySource::Fanatical);
            }
            backend.settings.source_display_order = Some(order);
            backend.browser = false;
        }
        let mut prefs = settings::SettingsUi::default();
        #[cfg(target_os = "linux")]
        if backend.demo && matches!(screen_arg, "chromium-install" | "chromium-missing") {
            backend.browser = false;
            backend.settings.fanatical_enabled = true;
            backend.settings.source_display_order = Some(vec![GiveawaySource::Fanatical]);
            backend
                .save(backend.settings.clone())
                .expect("demo profile");
        }
        let mut draft = backend.settings.clone();
        let screen =
            if draft.initial_sync_mode.is_none() || (backend.demo && screen_arg == "onboarding") {
                // Without a system region the direct Epic source starts off.
                // Retain the default opt-in even if the shop is disabled before
                // a country is chosen. It cannot run until both are enabled.
                if draft.epic_games_country.is_none() {
                    draft.epic_games_store_enabled = true;
                }
                if backend.full_setup {
                    draft.start_at_login = true;
                    draft.keep_running_in_tray = true;
                }
                Screen::Onboarding
            } else if show_epic_component || (backend.demo && screen_arg == "steam-news-settings") {
                Screen::Settings
            } else if backend.demo && screen_arg == "order" {
                prefs.editing_order = true;
                Screen::Settings
            } else if let Some(ix) = [
                "sources",
                "notifications",
                "application",
                "network",
                "diagnostics",
                "updates",
            ]
            .iter()
            .position(|v| *v == screen_arg)
            {
                prefs.tab = ix;
                Screen::Settings
            } else {
                Screen::Home
            };
        let focus = cx.focus_handle();
        w.focus(&focus, cx);
        let shell = shell::Shell::new(w, &backend, cx);
        Self::bind_window(w, cx);
        let history_scroll = ListState::new(0, ListAlignment::Top, px(240.));
        history_scroll.reset_with_uniform_height(backend.history.len(), HISTORY_ROW_ESTIMATE);
        let weak = cx.weak_entity();
        history_scroll.set_scroll_handler(move |event, _, cx| {
            let _ = weak.update(cx, |v, cx| {
                v.keyboard = None;
                if event.visible_range.end + 5 >= v.backend.history.len()
                    && let Err(e) = v.backend.load_more()
                {
                    v.error = e;
                }
                cx.notify();
            });
        });
        let scout = Scout {
            backend,
            shell,
            screen,
            prefs,
            release_notes: None,
            draft,
            focus,
            source_scroll: Default::default(),
            history_scroll,
            glow: backdrop::glow(),
            backdrop: None,
            modal_ready: false,
            capture_attempt: 0,
            modal_geometry: None,
            inputs: HashMap::new(),
            bar: None,
            expanded,
            error: String::new(),
            check_text: String::new(),
            test_text: String::new(),
            keyboard: None,
            keyboard_action: HistoryAction::Open,
            last_view: None,
        };
        #[cfg(target_os = "linux")]
        if scout.backend.demo && screen_arg == "chromium-install" {
            let mut scout = scout;
            scout.offer_chromium(
                settings::ChromiumAction::Enable(GiveawaySource::EpicGamesStore),
                cx,
            );
            return scout;
        }
        scout
    }
    fn poll_backend(v: &mut Self, cx: &mut Context<Self>) -> bool {
        let focused = v
            .keyboard
            .and_then(|i| v.backend.history.get(i))
            .map(|n| n.id.clone());
        let top = v.history_scroll.logical_scroll_top();
        let anchor = v.backend.history.get(top.item_ix).map(|row| row.id.clone());
        let changed = v.backend.poll();
        if changed && std::mem::take(&mut v.backend.history_changed) {
            v.history_scroll
                .reset_with_uniform_height(v.backend.history.len(), HISTORY_ROW_ESTIMATE);
            if (top.item_ix != 0 || top.offset_in_item > px(0.))
                && let Some(id) = anchor
                && let Some(index) = v.backend.history.iter().position(|row| row.id == id)
            {
                v.history_scroll.scroll_to(ListOffset {
                    item_ix: index,
                    offset_in_item: top.offset_in_item,
                });
            }
        }
        if changed && let Some(id) = focused {
            v.keyboard = v.backend.history.iter().position(|row| row.id == id);
            if let Some(ix) = v.keyboard {
                let row = &v.backend.history[ix];
                if (v.keyboard_action == HistoryAction::MarkRead && row.read_at_utc.is_some())
                    || (v.keyboard_action == HistoryAction::Announcement
                        && row.steam_news.is_none())
                {
                    v.keyboard_action = HistoryAction::Open;
                }
            }
        }
        if let Some((started, running)) = v.backend.check_result.take() {
            v.check_text = v
                .t("checkStarted")
                .replace("{{count}}", &started.to_string())
                .replace("{{running}}", &running.to_string());
        }
        if let Some(result) = v.backend.saved.take() {
            match result {
                Ok(()) if v.screen != Screen::Home => v.cancel_settings(cx),
                Err(err) => {
                    if v.screen == Screen::Onboarding {
                        v.draft.initial_sync_mode = None;
                    }
                    v.error = err;
                }
                _ => {}
            }
        }
        if std::mem::take(&mut v.backend.cleared) {
            v.data_cleared();
        }
        changed
    }
    fn bind_window(w: &mut Window, cx: &mut Context<Self>) {
        cx.observe_window_activation(w, |view, window, cx| {
            #[cfg(target_os = "linux")]
            if window.is_window_active() && view.prefs.chromium.is_none() {
                let old = view.backend.browser;
                view.backend.refresh_browser();
                if view.backend.browser != old {
                    cx.notify();
                }
            }
            // A quick switch to Scout and back can fit between two shell polls.
            #[cfg(windows)]
            if window.is_window_active() {
                view.shell.clear_attention();
            }
            if !window.is_window_active() && view.bar.take().is_some() {
                cx.notify();
            }
        })
        .detach();
        let weak = cx.weak_entity();
        w.on_window_should_close(cx, move |window, cx| {
            let Some(view) = weak.upgrade() else {
                return true;
            };
            let app = view.read(cx);
            !(!app.backend.demo
                && app.backend.settings.keep_running_in_tray
                && app.screen != Screen::Onboarding
                && app.shell.hide(window))
        });
        cx.spawn_in(w, async move |viewer, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(350))
                    .await;
                if viewer
                    .update_in(cx, |v, w, cx| {
                        let changed = Self::poll_backend(v, cx);
                        if v.backend.exit_requested || v.shell.poll(w, &mut v.backend) {
                            cx.quit();
                            return;
                        }
                        if changed {
                            if v.screen == Screen::Home {
                                v.draft = v.backend.settings.clone();
                            }
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }
    fn ru(&self) -> bool {
        self.draft.language_code.as_deref() == Some("ru")
    }
    fn t(&self, key: &str) -> String {
        format::tr(self.ru(), key)
    }
    fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.screen = Screen::Settings;
        self.draft = self.backend.settings.clone();
        self.prefs = Default::default();
        self.test_text.clear();
        self.error.clear();
        self.keyboard = None;
        self.inputs.clear();
        cx.notify();
    }
    fn save_settings(&mut self, cx: &mut Context<Self>) -> bool {
        if self.backend.saving {
            return false;
        }
        let result = self.backend.save(self.draft.clone());
        if let Err(e) = result {
            self.error = e;
            cx.notify();
            return false;
        }
        if !self.backend.saving {
            self.cancel_settings(cx);
        }
        true
    }
    fn cancel_settings(&mut self, cx: &mut Context<Self>) {
        self.draft = self.backend.settings.clone();
        self.screen = Screen::Home;
        self.inputs.clear();
        self.error.clear();
        self.bar = None;
        cx.notify();
    }
    fn test_notification(&mut self, cx: &mut Context<Self>) {
        self.test_text = self.t(if self.backend.test_notification(&self.draft).is_ok() {
            "testNotificationSent"
        } else {
            "testNotificationError"
        });
        cx.notify()
    }
    fn data_cleared(&mut self) {
        self.prefs.cleared = true;
        self.history_scroll.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: px(0.),
        });
    }
    fn clear_history(&mut self, cx: &mut Context<Self>) {
        self.error = self.backend.clear().err().unwrap_or_default();
        self.history_scroll.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: px(0.),
        });
        cx.notify()
    }
    fn key(&mut self, e: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        let key = e.keystroke.key.as_str();
        if self.release_notes.is_some() {
            self.release_notes_key(key, w, cx);
            return;
        }
        #[cfg(target_os = "linux")]
        if self.prefs.chromium.is_some() {
            if key == "escape" {
                self.cancel_chromium(cx);
            }
            return;
        }
        if self.screen != Screen::Home {
            if key == "escape" {
                self.settings_escape(cx);
            } else {
                self.settings_key(e, cx);
            }
            return;
        }
        if self.backend.has_more
            && (key == "down" || key == "end" || key == "tab" && !e.keystroke.modifiers.shift)
            && self
                .keyboard
                .is_some_and(|i| i + 1 >= self.backend.history.len())
            && let Err(e) = self.backend.load_more()
        {
            self.error = e;
        }
        let count = self.backend.history.len();
        match key {
            "," if e.keystroke.modifiers.control => self.open_settings(cx),
            "f5" => self.run_check(cx),
            "escape" => {
                self.keyboard = None;
                self.keyboard_action = HistoryAction::Open;
            }
            "enter" | "space" if self.keyboard.is_some() => {
                if let Some(record) = self.keyboard.and_then(|i| self.backend.history.get(i)) {
                    let id = record.id.clone();
                    self.visit(&id, self.keyboard_action, cx);
                    self.keyboard_action = HistoryAction::Open;
                }
            }
            "tab" | "up" | "down" | "home" | "end" if count > 0 => {
                let pos = self.keyboard.map(|ix| ix.min(count - 1));
                let prev = key == "up" || (key == "tab" && e.keystroke.modifiers.shift);
                let mut action = HistoryAction::Open;
                let next = if key == "home" {
                    0
                } else if key == "end" {
                    count - 1
                } else if let Some(i) = pos {
                    let row = &self.backend.history[i];
                    if key == "tab"
                        && !prev
                        && self.keyboard_action == HistoryAction::Open
                        && row.steam_news.is_some()
                    {
                        action = HistoryAction::Announcement;
                        i
                    } else if key == "tab"
                        && !prev
                        && self.keyboard_action != HistoryAction::MarkRead
                        && row.read_at_utc.is_none()
                    {
                        action = HistoryAction::MarkRead;
                        i
                    } else if prev && self.keyboard_action != HistoryAction::Open {
                        if key == "tab"
                            && self.keyboard_action == HistoryAction::MarkRead
                            && row.steam_news.is_some()
                        {
                            action = HistoryAction::Announcement;
                        }
                        i
                    } else if prev {
                        if key == "tab" && i > 0 {
                            let previous = &self.backend.history[i - 1];
                            if previous.read_at_utc.is_none() {
                                action = HistoryAction::MarkRead;
                            } else if previous.steam_news.is_some() {
                                action = HistoryAction::Announcement;
                            }
                        }
                        i.saturating_sub(1)
                    } else {
                        (i + 1).min(count - 1)
                    }
                } else {
                    0
                };
                self.keyboard = Some(next);
                self.keyboard_action = action;
                self.history_scroll.scroll_to_reveal_item(next);
            }
            _ => return,
        }
        w.focus(&self.focus, cx);
        cx.notify();
    }
}
impl Render for Scout {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.history_scroll.item_count() != self.backend.history.len() {
            self.history_scroll
                .reset_with_uniform_height(self.backend.history.len(), HISTORY_ROW_ESTIMATE);
        }
        let size = w.viewport_size();
        let first_draw = self.last_view.is_none();
        let modal = self.screen != Screen::Home;
        let geometry = modal.then(|| (size, w.scale_factor()));
        if self.modal_geometry != geometry {
            self.modal_geometry = geometry;
            self.capture_attempt = 0;
            self.modal_ready = false;
            if let Some(texture) = self.backdrop.take() {
                let _ = w.drop_image(texture);
            }
        }
        // The modal is measured only after its backdrop is ready. Refresh the
        // thumbs once that layout has populated the scroll handles.
        let state = (size, self.screen, self.prefs.tab, self.modal_ready);
        if self.last_view != Some(state) {
            self.bar = None;
            self.last_view = Some(state);
            if self.screen == Screen::Home {
                w.focus(&self.focus, cx);
            }
            cx.on_next_frame(w, |view, _, cx| {
                if view.screen == Screen::Home {
                    // GPUI discards height hints on the first layout and width changes.
                    // Restore estimates for unseen cards without rendering the entire list.
                    view.history_scroll = view
                        .history_scroll
                        .clone()
                        .with_uniform_item_height(HISTORY_ROW_ESTIMATE);
                }
                cx.notify();
            });
        }
        if modal && !self.modal_ready && !first_draw {
            // Complete the home frame first, including on an initial profile.
            cx.on_next_frame(w, |app, w, cx| {
                if app.screen != Screen::Home && !app.modal_ready {
                    app.backdrop = backdrop::blur(w);
                    app.capture_attempt += 1;
                    app.modal_ready =
                        app.backdrop.is_some() || app.capture_attempt >= 3 || !cfg!(windows);
                    cx.notify();
                }
            });
        }
        let home = if let Some(texture) = &self.backdrop {
            img(texture.clone())
                .size_full()
                .object_fit(ObjectFit::Fill)
                .into_any_element()
        } else {
            self.home(size, cx)
        };
        let mut view = div()
            .id("scout")
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(0x151925))
            .font_family(if cfg!(target_os = "linux") {
                "Ubuntu"
            } else {
                "Segoe UI"
            })
            .text_color(rgb(0xe8ecf6))
            .text_size(px(12.))
            .line_height(px(16.))
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|view, ev: &KeyDownEvent, _, cx| {
                // Dialogs may consume Tab before it reaches the root key handler.
                if matches!(
                    ev.keystroke.key.as_str(),
                    "escape" | "tab" | "enter" | "return"
                ) && view.bar.take().is_some()
                {
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(Self::key))
            .child(scrollbar_events(cx))
            .child(home);
        if modal && !self.modal_ready {
            view = view.child(div().absolute().inset_0().occlude());
        }
        if let Some(notes) = &self.release_notes {
            return view.child(self.release_notes_dialog(notes, w, cx));
        }
        #[cfg(target_os = "linux")]
        if self.prefs.chromium.is_some() {
            return view.child(self.chromium_prompt(w, cx));
        }
        if modal && self.modal_ready {
            let layer = if self.screen == Screen::Settings {
                self.settings_view(w, cx)
            } else {
                self.onboarding_view(w, cx)
            };
            view = view.child(div().absolute().inset_0().occlude().child(layer));
        }
        if self.screen != Screen::Home && !self.error.is_empty() {
            view = view.child(
                div()
                    .absolute()
                    .bottom(px(76.))
                    .left(px(30.))
                    .right(px(30.))
                    .p(px(12.))
                    .rounded(px(9.))
                    .bg(rgb(0x452a35))
                    .text_color(rgb(0xffc5cb))
                    .child(self.error.clone()),
            );
        }
        view
    }
}

// A modal or popup occludes the root div, so its hover-based mouse listeners
// cannot follow the thumb. Observe moves and releases during window capture.
fn scrollbar_events(cx: &Context<Scout>) -> AnyElement {
    let move_thumb = cx.listener(|view, ev: &MouseMoveEvent, _, cx| {
        let Some(drag) = &view.bar else { return };
        if ev.dragging() {
            let pos = (drag.offset - (f32::from(ev.position.y) - drag.start) * drag.scale)
                .clamp(-f32::from(drag.handle.max_offset().y), 0.);
            drag.handle.set_offset(point(px(0.), px(pos)));
            cx.stop_propagation();
        } else {
            // The button may have been released outside the window.
            view.bar = None;
        }
        cx.notify();
    });
    let release = cx.listener(|view, _: &MouseUpEvent, _, cx| {
        let Some(drag) = view.bar.take() else { return };
        // Programmatic list offsets don't invoke the wheel's paging callback.
        if matches!(drag.handle, Track::History(_))
            && view.backend.has_more
            && -drag.handle.offset().y >= drag.handle.max_offset().y - px(1.)
            && let Err(error) = view.backend.load_more()
        {
            view.error = error;
        }
        cx.notify();
    });
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture {
                    move_thumb(ev, window, cx);
                }
            });
            window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && ev.button == MouseButton::Left {
                    release(ev, window, cx);
                }
            });
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}
fn scrollbar(id: &'static str, h: &ScrollHandle, cx: &mut Context<Scout>) -> AnyElement {
    track_bar(id, &Track::Fixed(h.clone()), cx)
}
fn track_bar(id: &'static str, h: &Track, cx: &mut Context<Scout>) -> AnyElement {
    let visible = f32::from(h.bounds().size.height);
    let extent = f32::from(h.max_offset().y);
    if extent <= 0.5 || visible <= 4. {
        return div().absolute().into_any_element();
    }
    let length = (visible * visible / (visible + extent))
        .max(32.)
        .min(visible);
    let anchor = (-f32::from(h.offset().y) / extent).clamp(0., 1.) * (visible - length);
    let grab = h.clone();
    div()
        .id(id)
        .debug_selector(move || id.into())
        .absolute()
        .top(px(anchor + 2.))
        .h(px((length - 4.).max(1.)))
        .w(px(8.))
        .right(px(2.))
        .bg(rgb(0x59667e))
        .rounded(px(4.))
        .hover(|s| s.bg(rgb(0x7888a6)))
        .active(|s| s.bg(rgb(0x94a4c2)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v, e: &MouseDownEvent, _, cx| {
                v.bar = None;
                if let Track::History(list) = &grab {
                    list.scrollbar_drag_started();
                    v.keyboard = None;
                }
                v.bar = Some(DragBar {
                    handle: grab.clone(),
                    start: f32::from(e.position.y),
                    offset: f32::from(grab.offset().y),
                    scale: extent / (visible - length).max(1.),
                });
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .into_any_element()
}
fn flag(key: &str) -> Option<String> {
    std::env::args().skip_while(|s| s != key).nth(1)
}
fn main() {
    if !cfg!(feature = "ui-tests")
        && std::env::args_os().skip(1).any(|s| {
            matches!(
                s.to_str(),
                Some("--demo" | "--screen" | "--first-launch" | "--size")
            )
        })
    {
        return;
    }
    if !shell::isolated_profile() && shell::activate_existing() {
        return;
    }
    let backend = match Backend::new() {
        Ok(b) => b,
        Err(message) => {
            rfd::MessageDialog::new()
                .set_title("Giveaway Scout")
                .set_description(&message)
                .set_level(rfd::MessageLevel::Error)
                .show();
            return;
        }
    };
    let screen = if backend.demo {
        flag("--screen").unwrap_or_default()
    } else {
        String::new()
    };
    let (width, height) = cfg!(feature = "ui-tests")
        .then(|| flag("--size"))
        .flatten()
        .and_then(|s| {
            let (w, h) = s.split_once('x')?;
            Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?))
        })
        .filter(|(w, h)| (760.0..=5000.0).contains(w) && (600.0..=5000.0).contains(h))
        .unwrap_or((1100., 740.));
    gpui_platform::application()
        .with_assets(Artwork)
        .run(move |cx: &mut App| {
            input::bind(cx);
            #[cfg(target_os = "linux")]
            shell::run_linux(cx, backend, screen, width, height);
            #[cfg(not(target_os = "linux"))]
            {
                let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
                let visible = !shell::start_hidden(&backend);
                let options = WindowOptions {
                    show: visible,
                    app_id: Some("com.giveawayscout.desktop".to_owned()),
                    focus: visible,
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(760.), px(600.))),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Giveaway Scout".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                cx.on_window_closed(|cx, _| {
                    if cx.windows().is_empty() {
                        cx.quit()
                    }
                })
                .detach();
                let opening = cx.open_window(options, move |w, cx| {
                    w.set_window_title("Giveaway Scout");
                    cx.new(|cx| Scout::new(backend, &screen, w, cx))
                });
                cx.spawn(async move |cx| {
                    if let Err(error) = opening.await {
                        rfd::MessageDialog::new()
                            .set_title("Giveaway Scout")
                            .set_description(error.to_string())
                            .set_level(rfd::MessageLevel::Error)
                            .show();
                        cx.update(|cx| cx.quit());
                    }
                })
                .detach();
            }
        });
}
