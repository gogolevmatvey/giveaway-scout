use super::*;
use crate::format::{describe, failure, name, stamp};

const TEXT: u32 = 0xe7ebf5;
const SUB: u32 = 0xb2bbcd;
const WEAK: u32 = 0xaeb6c8;
fn text(value: impl Into<SharedString>, size: f32, lh: f32, color: u32, bold: bool) -> Div {
    div()
        .text_size(px(size))
        .text_color(rgb(color))
        .line_height(px(lh))
        .when(bold, |s| s.font_weight(FontWeight::BOLD))
        .child(value.into())
}
fn row() -> Div {
    div().flex().flex_row().items_center().min_w_0()
}
fn column() -> Div {
    div().flex().flex_col().min_w_0().min_h_0()
}
fn panel(pad: f32) -> Div {
    column()
        .p(px(pad))
        .border_1()
        .border_color(rgb(0x293141))
        .bg(rgba(0x1f2534eb))
        .rounded(px(16.))
        .shadow(vec![
            BoxShadow::new(px(0.), px(8.), rgba(0x2c355212).into()).blur_radius(px(30.)),
        ])
        .overflow_hidden()
}
fn action(label: String, short: bool, disabled: bool) -> Div {
    row()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .border_1()
        .rounded(px(8.))
        .px(px(if short { 7. } else { 10. }))
        .h(px(if short { 26. } else { 32. }))
        .border_color(rgb(if disabled { 0x353d50 } else { 0x46547e }))
        .bg(rgb(if disabled { 0x202634 } else { 0x252e50 }))
        .when(!disabled, |s| {
            s.hover(|s| s.bg(rgb(0x303b62)).border_color(rgb(0x6172a7)))
        })
        .when(disabled, |s| s.cursor_default())
        .child(
            text(
                label,
                12.,
                16.,
                if disabled { 0x6f788c } else { 0xc7d0ff },
                true,
            )
            .whitespace_nowrap(),
        )
}
fn heading(label: String, symbol: &'static str, margin: f32) -> Div {
    row()
        .justify_between()
        .h(px(27.))
        .mb(px(margin))
        .flex_shrink_0()
        .child(text(label, 18., 23., 0xecf0f9, true).mt(px(2.)))
        .child(icon(symbol, 20., WEAK))
}
fn set_source(v: &mut AppSettings, s: GiveawaySource, on: bool) {
    use GiveawaySource::*;
    *match s {
        SteamDb => &mut v.steam_db_enabled,
        FreeSteamKeys => &mut v.free_steam_keys_enabled,
        GamerPower => &mut v.gamer_power_enabled,
        GiveeClub => &mut v.givee_club_enabled,
        GamesForFarm => &mut v.games_for_farm_enabled,
        Zeros => &mut v.zeros_enabled,
        Fanatical => &mut v.fanatical_enabled,
        EpicGamesStore => &mut v.epic_games_store_enabled,
    } = on;
}
impl Scout {
    pub(super) fn visit(&mut self, id: &str, mark: bool, cx: &mut Context<Self>) {
        let res = if mark {
            self.backend.mark(id)
        } else {
            self.backend.open(id)
        };
        self.error = res.err().unwrap_or_default();
        cx.notify();
    }
    pub(super) fn run_check(&mut self, cx: &mut Context<Self>) {
        self.error = self.backend.check().err().unwrap_or_default();
        self.check_text.clear();
        cx.notify();
    }
    fn switch(&mut self, s: GiveawaySource, cx: &mut Context<Self>) {
        if self.backend.saving || self.backend.settings.source_blocked_by_store(s).is_some() {
            return;
        }
        let mut value = self.backend.settings.clone();
        let on = !value.allows_source(s);
        if on
            && ((s == GiveawaySource::EpicGamesStore && value.epic_games_country.is_none())
                || (s == GiveawaySource::SteamDb && value.steam_country.is_none()))
        {
            self.open_settings(cx);
            set_source(&mut self.draft, s, true);
            return;
        }
        set_source(&mut value, s, on);
        self.error = self.backend.save(value).err().unwrap_or_default();
        self.draft = self.backend.settings.clone();
        self.check_text.clear();
        cx.notify()
    }
    fn status(&self, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        let list = &self.backend.statuses;
        let failed = list
            .iter()
            .filter(|s| s.phase == SourcePhase::Error)
            .count();
        let checking = list.iter().any(|s| s.phase == SourcePhase::Checking);
        let last = list
            .iter()
            .filter_map(|s| s.last_successful_check_utc.as_deref())
            .max();
        let mut notes = Vec::new();
        if failed > 0 {
            notes.push(
                self.t("sourceProblemCount")
                    .replace("{{count}}", &failed.to_string()),
            );
        }
        if let Some(path) = &self.backend.recovery {
            notes.push(format!(
                "{} {} {}",
                self.t("databaseRecoveryTitle"),
                self.t("databaseRecoveryBackup"),
                path
            ));
        }
        if self.backend.log_restart {
            notes.push(self.t("logRestartRequired"));
        }
        if let Some(e) = &self.backend.error {
            notes.push(e.clone());
        }
        if !self.error.is_empty() && self.screen == Screen::Home {
            notes.push(self.error.clone());
        }
        let bad = failed > 0 || self.backend.error.is_some();
        let label = self.t(if self.backend.settings.initial_sync_mode.is_none() {
            "statusWaitingInitialMode"
        } else if checking {
            "statusChecking"
        } else if failed > 0 {
            "statusPartial"
        } else if bad {
            "statusUnavailable"
        } else {
            "statusActive"
        });
        let mut title = row()
            .flex_wrap()
            .gap_x(px(12.))
            .gap_y(px(7.))
            .child(text(label, 13., 18., TEXT, true));
        if let Some(date) = last {
            title = title.child(text(
                format!(
                    "{}: {}",
                    self.t("lastSuccessfulCheck"),
                    stamp(date, &self.backend.settings)
                ),
                12.,
                16.,
                WEAK,
                false,
            ));
        }
        row()
            .flex_shrink_0()
            .w_full()
            .gap(px(11.))
            .rounded(px(14.))
            .border_1()
            .border_color(rgb(0x30384a))
            .shadow(vec![
                BoxShadow::new(px(0.), px(6.), rgba(0x2d37550f).into()).blur_radius(px(24.)),
            ])
            .bg(rgba(0x1f2534eb))
            .px(px(16.))
            .py(px(if compact { 9. } else { 12. }))
            .min_h(px(58.))
            .child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .size(px(9.))
                    .rounded_full()
                    .bg(rgb(if bad { 0xdf5b66 } else { 0x3fb27f }))
                    .child(
                        div()
                            .absolute()
                            .left(px(-4.))
                            .top(px(-4.))
                            .rounded_full()
                            .size(px(17.))
                            .bg(rgba(if bad { 0xdf5b6621 } else { 0x3fb27f21 })),
                    ),
            )
            .child(
                column()
                    .flex_1()
                    .gap(px(7.))
                    .child(title)
                    .children(notes.into_iter().map(|n| text(n, 12., 17., WEAK, false))),
            )
            .child(
                row()
                    .id("settings")
                    .role(gpui::accesskit::Role::Button)
                    .accessibility_id("settings")
                    .aria_label(self.t("settings"))
                    .debug_selector(|| "settings".into())
                    .gap(px(7.))
                    .flex_shrink_0()
                    .px(px(12.))
                    .h(px(38.))
                    .rounded(px(10.))
                    .cursor_pointer()
                    .border_1()
                    .border_color(rgb(0x30384a))
                    .bg(rgb(0x1f2534))
                    .hover(|s| s.bg(rgb(0x293249)).border_color(rgb(0x526184)))
                    .child(icon("settings", 17., 0xd9dfec))
                    .child(text(self.t("settings"), 12., 16., 0xd9dfec, true))
                    .on_click(cx.listener(|me, _, _, cx| me.open_settings(cx))),
            )
            .into_any_element()
    }
    fn sources(
        &self,
        width: f32,
        pad: f32,
        gap: f32,
        narrow: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut items = column()
            .id("sources")
            .flex_1()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.source_scroll)
            .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
            .pr(px(if self.source_scroll.max_offset().y > px(0.) {
                12.
            } else {
                0.
            }));
        for (ix, s) in self.backend.statuses.iter().enumerate() {
            let src = s.source;
            let on = self.backend.settings.allows_source(src);
            let reason = self.source_lock_reason(&self.backend.settings, src);
            let blocked = reason.is_some();
            let (key, color) = match s.phase {
                SourcePhase::Ok => ("ok", 0x7fd6ac),
                SourcePhase::Checking => ("checking", 0xabbcff),
                SourcePhase::Error => ("error", 0xffa2aa),
                SourcePhase::Disabled => ("disabled", SUB),
                SourcePhase::Waiting => ("waiting", SUB),
            };
            let mut item = column()
                .flex_shrink_0()
                .w_full()
                .when(ix > 0, |s| s.border_t_1().border_color(rgb(0x292f3f)));
            let check = row()
                .size(px(23.))
                .flex_shrink_0()
                .rounded(px(7.))
                .when(blocked, |el| el.opacity(0.5))
                .justify_center()
                .border_1()
                .bg(rgb(if on { 0x536fd4 } else { 0x191f2c }))
                .border_color(rgb(if on { 0x536fd4 } else { 0x7b88a3 }))
                .when(on, |s| s.child(icon("check", 15., 0xffffff)));
            let label = column()
                .flex_1()
                .gap(px(3.))
                .pt(px(1.))
                .child(
                    row()
                        .justify_between()
                        .gap(px(5.))
                        .child(text(name(src), 14., 19., TEXT, true))
                        .child(text(
                            self.t(&format!("sourcePhase.{key}")),
                            12.,
                            16.,
                            color,
                            false,
                        )),
                )
                .child(text(
                    reason.unwrap_or_else(|| self.t(&format!("{}Description", src.storage_name()))),
                    12.,
                    18.,
                    SUB,
                    false,
                ));
            item = item.child(
                row()
                    .id(("source", ix))
                    .debug_selector(move || format!("home-source-{}", src.storage_name()))
                    .min_h(px(62.))
                    .px(px(if narrow { 6. } else { 8. }))
                    .py(px(10.))
                    .gap(px(if narrow { 8. } else { 10. }))
                    .child(check)
                    .child(label)
                    .when(!blocked, |item| {
                        item.cursor_pointer()
                            .hover(|s| s.bg(rgb(0x252d40)))
                            .active(|s| s.bg(rgb(0x2b354b)))
                            .on_click(cx.listener(move |v, _, _, cx| v.switch(src, cx)))
                    }),
            );
            if !blocked && (s.last_error.is_some() || s.unresolved_links > 0) {
                let expanded = self.expanded == Some(src);
                let mut detail = column()
                    .pl(px(41.))
                    .pr(px(8.))
                    .pb(px(10.))
                    .gap(px(4.))
                    .child(
                        row()
                            .id(("details", ix))
                            .cursor_pointer()
                            .child(icon(
                                if expanded {
                                    "chevron-down"
                                } else {
                                    "chevron-right"
                                },
                                13.,
                                0xc7d0ff,
                            ))
                            .child(text(self.t("sourceDetails"), 12., 18., 0xc7d0ff, false))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.expanded = if expanded { None } else { Some(src) };
                                cx.notify();
                            })),
                    );
                if expanded {
                    if let Some(error) = &s.last_error {
                        detail = detail.child(text(
                            failure(&error.reason, self.ru()),
                            12.,
                            18.,
                            0xffa2aa,
                            false,
                        ));
                    }
                    if s.unresolved_links > 0 {
                        detail = detail.child(text(
                            self.t("sourceUnresolvedLinks")
                                .replace("{{count}}", &s.unresolved_links.to_string()),
                            12.,
                            18.,
                            SUB,
                            false,
                        ));
                    }
                }
                item = item.child(detail);
            }
            items = items.child(item);
        }
        let disabled = !self
            .backend
            .statuses
            .iter()
            .any(|s| self.backend.settings.allows_source(s.source));
        let button = row()
            .id("check-now")
            .role(gpui::accesskit::Role::Button)
            .accessibility_id("check-now")
            .aria_label(self.t("checkNow"))
            .debug_selector(|| "check-now".into())
            .w_full()
            .h(px(40.))
            .flex_shrink_0()
            .rounded(px(10.))
            .justify_center()
            .mt(px(12.))
            .bg(rgb(if disabled { 0x303a50 } else { 0x536fd4 }))
            .when(!disabled, |s| {
                s.cursor_pointer()
                    .hover(|s| s.bg(rgb(0x4863c4)))
                    .active(|s| s.bg(rgb(0x4059b4)))
                    .on_click(cx.listener(|v, _, _, cx| v.run_check(cx)))
            })
            .child(text(
                self.t("checkNow"),
                12.,
                16.,
                if disabled { 0x96a2ba } else { 0xffffff },
                true,
            ));
        panel(pad)
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .child(heading(self.t("sources"), "radio-tower", gap))
            .child(
                column()
                    .relative()
                    .flex_1()
                    .rounded(px(10.))
                    .overflow_hidden()
                    .child(items)
                    .child(scrollbar("sources-track", &self.source_scroll, cx)),
            )
            .child(button)
            .when(!self.check_text.is_empty(), |el| {
                el.child(
                    text(self.check_text.clone(), 11., 16., 0x7687a5, false)
                        .mt(px(10.))
                        .flex_shrink_0(),
                )
            })
            .into_any_element()
    }

    fn card(
        &self,
        ix: usize,
        r: &NotificationRecord,
        stack: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let unread = r.read_at_utc.is_none();
        let focused = self.keyboard == Some(ix);
        let id = r.id.clone();
        let read_id = id.clone();
        let title = r
            .hidden_games_for_farm_title(self.ru())
            .map(str::to_owned)
            .unwrap_or_else(|| r.title.clone());
        let mut info = column()
            .gap(px(3.))
            .when(!stack, |el| el.flex_1())
            .when(stack, |el| el.w_full())
            .child(
                row()
                    .items_start()
                    .gap(px(7.))
                    .when(unread, |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .size(px(7.))
                                .mt(px(5.))
                                .rounded_full()
                                .bg(rgb(0x536fd4)),
                        )
                    })
                    .child(text(title.clone(), 14., 19., TEXT, true).min_w_0()),
            )
            .child(text(describe(r, self.ru()), 12., 18., SUB, false));
        if let Some(page) = &r.claim_page_title {
            info = info.child(
                text(
                    self.t("claimOnPage").replace("{{title}}", page),
                    12.,
                    18.,
                    0xbfcaff,
                    false,
                )
                .mt(px(-2.)),
            );
        }
        if let Some(date) = &r.expires_at_utc {
            info = info.child(
                text(
                    self.t("giveawayExpiresAt")
                        .replace("{{date}}", &stamp(date, &self.backend.settings)),
                    12.,
                    18.,
                    0xbfcaff,
                    false,
                )
                .mt(px(-2.)),
            );
        }
        let mut tools = if stack {
            row().justify_between().w_full()
        } else {
            column().items_end().pt(px(1.))
        };
        tools = tools.flex_shrink_0().gap(px(8.)).child(
            text(
                stamp(&r.received_at_utc, &self.backend.settings),
                12.,
                16.,
                SUB,
                false,
            )
            .whitespace_nowrap(),
        );
        if unread {
            tools = tools.child(
                action(self.t("markRead"), true, false)
                    .id(("mark", ix))
                    .role(gpui::accesskit::Role::Button)
                    .accessibility_id(format!("mark-{}", r.id))
                    .aria_label(self.t("markRead"))
                    .when(focused && self.keyboard_read, |e| {
                        e.border_color(rgb(0x9caeff))
                    })
                    .on_click(cx.listener(move |v, _, _, cx| {
                        cx.stop_propagation();
                        v.visit(&read_id, true, cx);
                    })),
            );
        }
        let body = if stack {
            column().gap(px(8.))
        } else {
            row().items_start().gap(px(12.))
        };
        body.id(("card", ix))
            .role(gpui::accesskit::Role::Button)
            .accessibility_id(format!("history-{}", r.id))
            .aria_label(title)
            .flex_shrink_0()
            .w_full()
            .cursor_pointer()
            .border_1()
            .border_color(rgba(if focused && !self.keyboard_read {
                0x9caeffff
            } else {
                0x00000000
            }))
            .rounded(px(11.))
            .bg(rgb(if unread { 0x29344e } else { 0x232a39 }))
            .px(px(14.))
            .py(px(12.))
            .hover(move |e| {
                e.bg(rgb(if unread { 0x303e5a } else { 0x2a3347 }))
                    .border_color(rgb(0x3e4b68))
            })
            .child(info)
            .child(tools)
            .on_click(cx.listener(move |v, _, _, cx| {
                v.keyboard = None;
                v.visit(&id, false, cx);
            }))
            .into_any_element()
    }
    fn history(&self, pad: f32, gap: f32, stack: bool, cx: &mut Context<Self>) -> AnyElement {
        let n = self.backend.unread;
        let one = if self.ru() {
            n % 10 == 1 && n % 100 != 11
        } else {
            n == 1
        };
        let unread = self
            .t(if one {
                "unreadCount_one"
            } else {
                "unreadCount_other"
            })
            .replace("{{count}}", &n.to_string());
        let caption = row()
            .justify_between()
            .h(px(32.))
            .mb(px(12.))
            .flex_shrink_0()
            .child(text(unread, 12., 16., SUB, false))
            .child(
                action(self.t("markAllRead"), false, n == 0)
                    .id("read-all")
                    .role(gpui::accesskit::Role::Button)
                    .accessibility_id("read-all")
                    .aria_label(self.t("markAllRead"))
                    .debug_selector(|| "read-all".into())
                    .when(n > 0, |el| {
                        el.on_click(cx.listener(|me, _, _, cx| {
                            me.error = me.backend.mark_all().err().unwrap_or_default();
                            cx.notify()
                        }))
                    }),
            );
        let mut section = panel(pad)
            .h_full()
            .flex_1()
            .child(heading(self.t("history"), "history", gap - 4.))
            .child(caption);
        if self.backend.history_error {
            let key = if self.backend.history_loaded {
                "historyPageUnavailable"
            } else {
                "historyUnavailable"
            };
            section = section.child(
                row()
                    .gap(px(8.))
                    .child(text(self.t(key), 12., 16., SUB, false).flex_1())
                    .child(
                        action(self.t("historyRetry"), true, self.backend.reading)
                            .id("history-retry")
                            .on_click(cx.listener(|me, _, _, cx| {
                                if let Err(e) = me.backend.reload_history() {
                                    me.error = e;
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        if self.backend.history.is_empty() {
            if self.backend.history_error {
                return section.into_any_element();
            }
            section = section.child(
                column()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap(px(12.))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(rgb(0x3b4458))
                    .bg(rgb(0x1b2130))
                    .child(icon("history", 28., 0x7687a5))
                    .child(text(
                        self.t(if self.backend.history_loaded {
                            "emptyHistory"
                        } else {
                            "historyLoading"
                        }),
                        12.,
                        18.,
                        0xa3acbe,
                        false,
                    )),
            );
        } else {
            let weak = cx.weak_entity();
            let list = list(self.history_scroll.clone(), move |ix, _, cx| {
                weak.update(cx, |v, cx| {
                    let Some(record) = v.backend.history.get(ix) else {
                        return div().into_any_element();
                    };
                    div()
                        .w_full()
                        .pb(px(8.))
                        .child(v.card(ix, record, stack, cx))
                        .into_any_element()
                })
                .unwrap_or_else(|_| div().into_any_element())
            })
            .size_full()
            .pr(px(20.));
            section = section.child(
                column()
                    .id("history-list")
                    .accessibility_id("history-list")
                    .role(gpui::accesskit::Role::List)
                    .flex_1()
                    .relative()
                    .overflow_hidden()
                    .child(list)
                    .child(track_bar(
                        "history-track",
                        &Track::History(self.history_scroll.clone()),
                        cx,
                    )),
            );
        }
        section.into_any_element()
    }
    pub(super) fn home(&self, size: Size<Pixels>, cx: &mut Context<Self>) -> AnyElement {
        let width = f32::from(size.width).min(1120.);
        let narrow = width <= 820.;
        let compact = f32::from(size.height) <= 680.;
        let x = if narrow { 14. } else { 28. };
        let y = if compact || narrow { 14. } else { 28. };
        let pad = if compact || narrow { 14. } else { 20. };
        let hgap = if narrow { 12. } else { 16. };
        let gap = if compact { 10. } else { 16. };
        let inner = width - x * 2. - hgap;
        let left = if narrow {
            (inner * 0.85 / 2.2).max(260.)
        } else {
            (inner * 0.8 / 2.6).max(280.)
        };
        let stack = inner - left - pad * 2. - 52. <= 440.;
        let body = column()
            .w_full()
            .h_full()
            .max_w(px(1120.))
            .px(px(x))
            .py(px(y))
            .gap(px(if compact { 10. } else { 16. }))
            .child(self.status(compact, cx))
            .when_some(
                self.backend
                    .updates
                    .candidate
                    .as_ref()
                    .filter(|_| !self.backend.updates.dismissed),
                |el, item| {
                    el.child(
                        row()
                            .gap(px(8.))
                            .child(text(
                                self.t("updateAvailable")
                                    .replace("{{version}}", &item.version),
                                13.,
                                18.,
                                TEXT,
                                true,
                            ))
                            .child(
                                action(self.t("updateNow"), false, false)
                                    .id("review-update")
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.open_settings(cx);
                                        s.prefs.tab = 5;
                                    })),
                            )
                            .child(
                                action(self.t("dismissUpdateNotification"), false, false)
                                    .id("dismiss-update")
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        s.backend.dismiss_update();
                                        cx.notify();
                                    })),
                            ),
                    )
                },
            )
            .child(
                row()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .gap(px(hgap))
                    .child(self.sources(left, pad, gap, narrow, cx))
                    .child(self.history(pad, gap, stack, cx)),
            );
        column()
            .relative()
            .size_full()
            .items_center()
            .child(
                img(self.glow.clone())
                    .absolute()
                    .top_0()
                    .left_0()
                    .size(px(512.)),
            )
            .child(body)
            .into_any_element()
    }
}
