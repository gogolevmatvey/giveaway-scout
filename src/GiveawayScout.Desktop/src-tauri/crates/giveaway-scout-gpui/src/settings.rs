//! Draft-only edits in the modal. The live profile changes only on Save.
use super::*;
use giveaway_scout_core::{
    AppSettings, AutostartTarget, DateFormat, GameStore, GiveawaySource, InitialSyncMode,
    TimeFormat,
};
use gpui::{prelude::*, *};

mod choices;
#[cfg(target_os = "linux")]
mod chromium;
#[cfg(target_os = "linux")]
pub(super) use chromium::ChromiumAction;
mod onboarding;
mod panels;
mod sources;

use choices::{Choice, Menu};
use sources::change_interval;
pub(crate) use sources::order;

const TABS: [&str; 6] = [
    "sources",
    "notifications",
    "application",
    "network",
    "diagnostics",
    "updatesData",
];
const INK: u32 = 0xd8deeb;
const MUTED: u32 = 0xa3acbe;
const ACCENT: u32 = 0xc7d0ff;
const ERROR: u32 = 0xff99a3;

#[derive(Default)]
pub(super) struct SettingsUi {
    #[cfg(target_os = "linux")]
    pub(super) chromium: Option<chromium::Prompt>,
    pub(super) tab: usize,
    scroll: ScrollHandle,
    menu: Option<Menu>,
    onboarding_picker: Option<Choice>,
    setup_attempted: bool,
    query: String,
    refresh_picker: bool,
    picker_navigated: bool,
    options_scroll: ScrollHandle,
    active: usize,
    pub(super) editing_order: bool,
    technical: bool,
    confirm_close: bool,
    confirm_clear: bool,
    pub(super) cleared: bool,
    invalid: std::collections::BTreeMap<&'static str, String>,
    local_error: Option<String>,
    tab_focus: bool,
    move_to_tab: bool,
    tab_handles: Option<[FocusHandle; TABS.len()]>,
    dialog_focus: Option<FocusHandle>,
    clear_buttons: Option<[FocusHandle; 2]>,
}

trait KeyboardActivation {
    fn keyboard(self) -> Self;
}
impl KeyboardActivation for Stateful<Div> {
    fn keyboard(self) -> Self {
        self.tab_index(0).focus_visible(|s| {
            s.shadow(vec![
                BoxShadow::new(px(0.), px(0.), rgb(0x9aabff).into()).spread_radius(px(2.)),
            ])
        })
    }
}
fn col(gap: f32) -> Div {
    div().flex().flex_col().gap(px(gap)).min_w_0()
}
fn row(gap: f32) -> Div {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(gap))
        .min_w_0()
}
fn caption(text: impl Into<SharedString>, size: f32, color: u32, bold: bool) -> Div {
    div()
        .text_size(px(size))
        .line_height(px((size * 1.3).round()))
        .text_color(rgb(color))
        .font_weight(if bold {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        })
        .child(text.into())
}
fn hint(t: impl Into<SharedString>) -> Div {
    caption(t, 12., MUTED, false).line_height(px(17.))
}
fn title(t: impl Into<SharedString>) -> Div {
    caption(t, 13., INK, true)
}
fn surface() -> Div {
    div()
        .w_full()
        .flex_shrink_0()
        .min_w_0()
        .px(px(16.))
        .py(px(14.))
        .bg(rgb(0x222938))
        .border_1()
        .border_color(rgb(0x343d50))
        .rounded(px(9.))
        .text_color(rgb(INK))
}
fn panel() -> Div {
    surface().flex().flex_col().gap(px(12.))
}
fn check(on: bool) -> Div {
    let edge = if on { 0x536fd4 } else { 0x465066 };
    let d = div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(17.))
        .rounded(px(5.))
        .bg(rgb(if on { 0x536fd4 } else { 0x191f2c }))
        .border_1()
        .border_color(rgb(edge));
    if on {
        d.child(icon("check", 15., 0xffffff))
    } else {
        d
    }
}
fn action(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
    enabled: bool,
) -> Stateful<Div> {
    let (fg, bg, border, hover) = match (primary, enabled) {
        (true, true) => (0xffffff, 0x536fd4, 0x536fd4, 0x4863c4),
        (true, false) => (0x96a2ba, 0x303a50, 0x303a50, 0x303a50),
        (false, true) => (ACCENT, 0x252e50, 0x46547e, 0x303b62),
        (false, false) => (0x6f788c, 0x202634, 0x353d50, 0x202634),
    };
    let label: SharedString = label.into();
    let btn = row(7.)
        .id(id)
        .role(gpui::accesskit::Role::Button)
        .aria_label(label.clone())
        .flex_shrink_0()
        .justify_center()
        .min_h(px(if primary { 38. } else { 32. }))
        .px(px(10.))
        .py(px(6.))
        .text_size(px(12.))
        .line_height(px(16.))
        .font_weight(FontWeight::BOLD)
        .rounded(px(if primary { 10. } else { 8. }))
        .border_1()
        .border_color(rgb(border))
        .text_color(rgb(fg))
        .bg(rgb(bg))
        .child(label);
    if enabled {
        btn.keyboard()
            .cursor_pointer()
            .hover(move |e| e.bg(rgb(hover)))
    } else {
        btn
    }
}
fn icon_button(id: impl Into<ElementId>, name: &'static str, enabled: bool) -> Stateful<Div> {
    let b = row(0.)
        .id(id)
        .size(px(34.))
        .flex_shrink_0()
        .justify_center()
        .border_1()
        .border_color(rgb(0x394255))
        .bg(rgb(0x222938))
        .rounded(px(9.))
        .child(icon(name, 18., INK));
    if enabled {
        b.keyboard().cursor_pointer().hover(|d| d.bg(rgb(0x293249)))
    } else {
        b.opacity(0.45)
    }
}
fn backdrop() -> Div {
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(0x12192a7a))
        .text_color(rgb(0xe8ecf6))
        .text_size(px(12.))
        .line_height(px(16.))
        .font_weight(FontWeight::NORMAL)
}
fn dialog() -> Div {
    col(0.)
        .relative()
        .border_1()
        .border_color(rgb(0x343d50))
        .rounded(px(17.))
        .bg(rgb(0x1d2331))
        .overflow_hidden()
        .shadow_lg()
}
fn check_label(id: impl Into<ElementId>, label: String, on: bool) -> Stateful<Div> {
    row(9.)
        .id(id)
        .keyboard()
        .cursor_pointer()
        .child(check(on))
        .child(caption(label, 12., INK, true))
}

#[derive(Clone, Copy)]
enum NumberSetting {
    Interval(GiveawaySource),
    Timeout,
    Retries,
    Size,
    Count,
}
impl NumberSetting {
    fn spec(
        self,
        s: &AppSettings,
    ) -> (
        &'static str,
        u32,
        std::ops::RangeInclusive<u32>,
        &'static str,
        usize,
    ) {
        match self {
            Self::Interval(src) => (
                src.storage_name(),
                s.check_interval_for(src),
                5..=1440,
                "intervalError",
                0,
            ),
            Self::Timeout => (
                "http-timeout",
                s.http_timeout_seconds,
                5..=120,
                "httpTimeoutError",
                3,
            ),
            Self::Retries => (
                "http-retries",
                s.http_retry_count,
                0..=5,
                "httpRetryError",
                3,
            ),
            Self::Size => (
                "log-file-size",
                s.log_max_file_size_mb,
                1..=100,
                "logFileSizeError",
                4,
            ),
            Self::Count => (
                "log-file-count",
                s.log_file_count,
                1..=10,
                "logFileCountError",
                4,
            ),
        }
    }
    fn set(self, s: &mut AppSettings, value: u32) {
        match self {
            Self::Interval(src) => change_interval(s, src, value),
            Self::Timeout => s.http_timeout_seconds = value,
            Self::Retries => s.http_retry_count = value,
            Self::Size => s.log_max_file_size_mb = value,
            Self::Count => s.log_file_count = value,
        }
    }
}
impl Scout {
    fn store_checkbox(&self, store: GameStore, cx: &mut Context<Self>) -> Stateful<Div> {
        let key = match store {
            GameStore::Steam => "steamNotifications",
            GameStore::EpicGames => "epicGamesNotifications",
            GameStore::Gog => "gogNotifications",
            GameStore::Unknown => unreachable!("Unidentified stores are not configurable"),
        };
        check_label(key, self.t(key), self.draft.allows_store(store))
            .debug_selector(move || key.into())
            .on_click(cx.listener(move |s, _, _, cx| {
                let d = &mut s.draft;
                let flag = match store {
                    GameStore::Steam => &mut d.steam_notifications_enabled,
                    GameStore::EpicGames => &mut d.epic_games_notifications_enabled,
                    GameStore::Gog => &mut d.gog_notifications_enabled,
                    GameStore::Unknown => return,
                };
                *flag = !*flag;
                cx.notify();
            }))
    }

    pub(super) fn source_lock_reason(
        &self,
        settings: &AppSettings,
        src: GiveawaySource,
    ) -> Option<String> {
        match settings.source_blocked_by_store(src)? {
            GameStore::Steam => Some(self.t("steamNotificationsOff")),
            GameStore::EpicGames => Some(self.t("epicNotificationsOff")),
            _ => None,
        }
    }

    fn country_problem(&self) -> Option<&'static str> {
        [Choice::Steam, Choice::Epic]
            .into_iter()
            .find_map(|c| c.country_error(self))
    }

    fn login_available(&self) -> bool {
        self.backend.demo
            || self.backend.installed
            || (cfg!(feature = "ui-tests")
                && self.backend.full_setup
                && self.screen == Screen::Onboarding)
    }

    fn modal_layer(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let handle = self
            .prefs
            .dialog_focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        if self.prefs.confirm_clear {
            let buttons = self
                .prefs
                .clear_buttons
                .get_or_insert_with(|| [cx.focus_handle(), cx.focus_handle()]);
            if !buttons.iter().any(|button| button.is_focused(w)) {
                // Do not put focus on the destructive action when opening the confirmation.
                w.focus(&buttons[0], cx);
            }
        } else if !handle.is_focused(w) && !handle.contains_focused(w, cx) {
            w.focus(&handle, cx);
        }
        backdrop()
            .occlude()
            .track_focus(&handle)
            .tab_group()
            .capture_key_down(cx.listener(|s, e: &KeyDownEvent, w, cx| {
                let stroke = &e.keystroke;
                if stroke.key != "tab" || stroke.modifiers.control {
                    return;
                }
                w.prevent_default();
                cx.stop_propagation();
                if s.prefs.confirm_clear
                    && let Some(buttons) = &s.prefs.clear_buttons
                {
                    let index = usize::from(buttons[0].is_focused(w));
                    w.focus(&buttons[index], cx);
                    return;
                }
                s.prefs.tab_focus = false;
                s.prefs.menu = None;
                if stroke.modifiers.shift {
                    w.focus_prev(cx);
                } else {
                    w.focus_next(cx);
                }
                cx.notify();
            }))
    }
    fn number_entry(
        &mut self,
        field: NumberSetting,
        width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (id, initial, range, _, _) = field.spec(&self.draft);
        let text = self
            .prefs
            .invalid
            .get(id)
            .cloned()
            .unwrap_or_else(|| initial.to_string());
        self.input(
            id,
            text,
            width,
            move |s, text| {
                if let Some(n) = text.parse::<u32>().ok().filter(|n| range.contains(n)) {
                    s.prefs.invalid.remove(id);
                    field.set(&mut s.draft, n);
                } else {
                    s.prefs.invalid.insert(id, text);
                }
            },
            cx,
        )
    }
    fn validation_problem(&self) -> Option<(&'static str, usize)> {
        let d = &self.draft;
        for n in order(d).into_iter().map(NumberSetting::Interval).chain([
            NumberSetting::Timeout,
            NumberSetting::Retries,
            NumberSetting::Size,
            NumberSetting::Count,
        ]) {
            let (id, _, _, error, tab) = n.spec(d);
            if self.prefs.invalid.contains_key(id) {
                return Some((error, tab));
            }
        }
        self.country_problem().map(|message| (message, 0))
    }
    fn settings_dirty(&self) -> bool {
        self.backend.settings != self.draft || !self.prefs.invalid.is_empty()
    }
    fn switch_section(&mut self, i: usize) {
        self.backend.updates.confirm = false;
        self.prefs.tab = i;
        self.prefs.scroll = ScrollHandle::new();
        self.prefs.menu = None;
        self.prefs.editing_order = false;
        self.prefs.local_error = None;
        self.prefs.tab_focus = true;
    }
    pub(super) fn settings_escape(&mut self, cx: &mut Context<Self>) {
        if self.backend.saving {
            return;
        }
        if self.prefs.menu.take().is_some() || self.prefs.onboarding_picker.take().is_some() {
            self.prefs.query.clear();
            self.prefs.refresh_picker = true;
        } else if matches!(self.screen, Screen::Onboarding) {
            return;
        } else if self.backend.updates.confirm {
            self.backend.updates.confirm = false;
        } else if self.prefs.confirm_clear {
            self.prefs.confirm_clear = false;
            self.prefs.refresh_picker = true;
        } else if self.prefs.confirm_close {
            self.prefs.confirm_close = false;
        } else if self.settings_dirty() {
            self.prefs.confirm_close = true;
        } else {
            self.cancel_settings(cx);
        }
        cx.notify();
    }
    pub(super) fn settings_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let k = &event.keystroke;
        if k.key == "escape" {
            self.settings_escape(cx);
            return true;
        }
        if self.prefs.menu.is_some() || self.prefs.onboarding_picker.is_some() {
            return self.choice_key(event, cx);
        }
        if !matches!(self.screen, Screen::Settings)
            || self.prefs.confirm_clear
            || self.prefs.confirm_close
        {
            return false;
        }
        if k.modifiers.control && k.key == "s" {
            if self.settings_dirty() && self.validation_problem().is_none() {
                self.save_settings(cx);
            }
            return true;
        }
        if !(self.prefs.tab_focus || k.modifiers.control && k.key == "tab") {
            return false;
        }
        let current = self.prefs.tab;
        let next = match k.key.as_str() {
            "home" => 0,
            "end" => TABS.len() - 1,
            "up" => (current + TABS.len() - 1) % TABS.len(),
            "down" => (current + 1) % TABS.len(),
            "tab" if k.modifiers.control => {
                (current + if k.modifiers.shift { TABS.len() - 1 } else { 1 }) % TABS.len()
            }
            _ => return false,
        };
        self.switch_section(next);
        self.prefs.move_to_tab = true;
        cx.notify();
        true
    }
    fn footer(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let dirty = self.settings_dirty();
        let problem = self.validation_problem();
        let ok = dirty && problem.is_none();
        let mut status = col(6.).flex_1().child(caption(
            self.t(if dirty {
                "settingsUnsaved"
            } else {
                "settingsUnchanged"
            }),
            12.,
            0xe8ecf6,
            false,
        ));
        if let Some((key, i)) = problem {
            status = status.child(
                caption(self.t(key), 12., ERROR, false)
                    .id("validation")
                    .keyboard()
                    .cursor_pointer()
                    .underline()
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.switch_section(i);
                        cx.notify();
                    })),
            );
        }
        let restore = action(
            "defaults",
            self.t("restoreDefaultSettings"),
            false,
            !self.prefs.confirm_close,
        )
        .debug_selector(|| "defaults".into())
        .min_w(px(112.))
        .min_h(px(38.))
        .on_click(cx.listener(|s, _, _, cx| {
            if s.prefs.confirm_close {
                return;
            }
            s.restore_preferences();
            s.prefs.invalid.clear();
            s.prefs.local_error = None;
            cx.notify();
        }));
        let cancel = action("cancel", self.t("cancel"), false, true)
            .min_w(px(112.))
            .min_h(px(38.))
            .on_click(cx.listener(|s, _, _, cx| s.settings_escape(cx)));
        let accept = action("apply", self.t("save"), true, ok)
            .debug_selector(|| "apply".into())
            .min_w(px(112.))
            .on_click(cx.listener(move |s, _, _, cx| {
                if ok {
                    s.save_settings(cx);
                }
            }));
        let actions = row(18.)
            .justify_end()
            .flex_wrap()
            .child(restore)
            .child(row(9.).child(cancel).child(accept));
        let content = if width < 625. { col(10.) } else { row(18.) };
        let mut footer = col(10.)
            .flex_shrink_0()
            .px(px(22.))
            .py(px(12.))
            .border_t_1()
            .border_color(rgb(0x343d50))
            .child(content.child(status).child(actions));
        if let Some(err) = self
            .prefs
            .local_error
            .as_ref()
            .or(self.backend.error.as_ref())
        {
            footer = footer.child(caption(err.clone(), 11., ERROR, false));
        }
        if self.prefs.confirm_close {
            footer = footer
                .child(caption(self.t("settingsClosePrompt"), 12., INK, false).mt(px(10.)))
                .child(
                    row(8.)
                        .flex_wrap()
                        .child(
                            action(
                                "keep-editing",
                                self.t("settingsContinueEditing"),
                                false,
                                true,
                            )
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.prefs.confirm_close = false;
                                cx.notify();
                            })),
                        )
                        .child(
                            action("discard", self.t("settingsDiscard"), false, true)
                                .debug_selector(|| "discard".into())
                                .on_click(cx.listener(|s, _, _, cx| s.cancel_settings(cx))),
                        ),
                );
        }
        footer
    }
    pub(super) fn settings_view(&mut self, w: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let vw = f32::from(w.viewport_size().width);
        if std::mem::take(&mut self.prefs.refresh_picker) {
            w.focus(&self.focus, cx);
            cx.on_next_frame(w, |_, _, cx| cx.notify());
        }
        let width = (vw - 32.).min(800.);
        let height = (f32::from(w.viewport_size().height) - 32.).min(700.);
        let (nav, left, right, pad) = if vw <= 560. {
            (120., 6., 6., 14.)
        } else if vw <= 820. {
            (148., 10., 10., 14.)
        } else {
            (164., 16., 12., 18.)
        };
        let inner = width - 2. - nav - pad * 2. - 12.;
        let header = row(20.)
            .flex_shrink_0()
            .items_start()
            .justify_between()
            .px(px(22.))
            .pt(px(18.))
            .pb(px(14.))
            .child(caption(self.t("settings"), 18., 0xe8ecf6, true).mt(px(3.)))
            .child(
                icon_button("close-settings", "x", true)
                    .on_click(cx.listener(|s, _, _, cx| s.settings_escape(cx))),
            );
        let mut sidebar = col(4.)
            .flex_shrink_0()
            .w(px(nav))
            .pt(px(6.))
            .pb(px(18.))
            .pl(px(left))
            .pr(px(right))
            .border_r_1()
            .border_color(rgb(0x30384a))
            .id("tabs")
            .overflow_y_scroll()
            .on_key_down(cx.listener(|s, e: &KeyDownEvent, _, _| {
                if matches!(e.keystroke.key.as_str(), "up" | "down" | "home" | "end") {
                    s.prefs.tab_focus = true;
                }
            }));
        let handles = self
            .prefs
            .tab_handles
            .get_or_insert_with(|| std::array::from_fn(|_| cx.focus_handle()))
            .clone();
        if std::mem::take(&mut self.prefs.move_to_tab) {
            w.focus(&handles[self.prefs.tab], cx);
        }
        for (i, key) in TABS.iter().enumerate() {
            let active = self.prefs.tab == i;
            let mut btn = div()
                .id(("tab", i))
                .track_focus(&handles[i].clone().tab_stop(active))
                .focus_visible(|s| {
                    s.shadow(vec![
                        BoxShadow::new(px(0.), px(0.), rgb(0x7889db).into())
                            .inset()
                            .spread_radius(px(2.)),
                    ])
                })
                .w_full()
                .flex_shrink_0()
                .min_h(px(38.))
                .px(px(if vw <= 560. { 6. } else { 10. }))
                .py(px(9.))
                .rounded(px(8.))
                .border_1()
                .cursor_pointer()
                .child(
                    caption(
                        self.t(&format!("settingsSections.{key}")),
                        12.,
                        if active { 0xedf1fa } else { 0xb2bbcd },
                        active,
                    )
                    .line_height(px(16.8)),
                );
            btn = if active {
                btn.bg(rgb(0x2a3656)).border_color(rgb(0x485a8b))
            } else {
                btn.border_color(rgba(0)).hover(|e| e.bg(rgb(0x252d40)))
            };
            sidebar = sidebar.child(btn.on_click(cx.listener(move |s, _, _, cx| {
                s.switch_section(i);
                cx.notify();
            })));
        }
        let pane = match self.prefs.tab {
            0 => self.sources_panel(inner, height <= 628., cx),
            1 => self.notifications_panel(cx),
            2 => self.application_panel(inner, cx),
            3 => self.network_panel(inner, cx),
            4 => self.diagnostics_panel(inner, cx),
            _ => self.updates_panel(cx),
        };
        let handle = self.prefs.scroll.clone();
        let content = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                div()
                    .id(("content", self.prefs.tab))
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&handle)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, _, _, _| s.prefs.tab_focus = false),
                    )
                    .child(
                        pane.w_full()
                            .pt(px(6.))
                            .pb(px(18.))
                            .pl(px(pad))
                            .pr(px(pad + 12.)),
                    ),
            )
            .child(scrollbar("settings-scroll", &handle, cx));
        let modal = dialog()
            .w(px(width))
            .h(px(height))
            .occlude()
            .child(header)
            .child(
                row(0.)
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(sidebar)
                    .child(content),
            )
            .child(self.footer(width, cx));
        let mut root = self
            .modal_layer(w, cx)
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .id("scrim")
                    .on_click(cx.listener(|s, _, _, cx| s.settings_escape(cx))),
            )
            .child(modal);
        if let Some(menu) = &self.prefs.menu {
            root = root.child(self.render_menu(menu, w, cx));
        }
        if self.prefs.confirm_clear {
            root = root.child(self.clear_prompt(cx));
        }
        root.into_any_element()
    }
}
