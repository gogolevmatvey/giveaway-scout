use super::*;

fn box_panel() -> Div {
    col(10.)
        .w_full()
        .flex_shrink_0()
        .p(px(12.))
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(0x394255))
        .bg(rgb(0x222938))
}
fn radio(on: bool) -> Div {
    let circle = row(0.)
        .flex_shrink_0()
        .size(px(14.))
        .justify_center()
        .rounded_full()
        .border_1()
        .border_color(rgb(if on { 0x8ca3fc } else { 0x8997ae }))
        .bg(rgb(0x191f2c));
    if on {
        circle.child(div().size(px(6.)).rounded_full().bg(rgb(0x8ca3fc)))
    } else {
        circle
    }
}

impl Scout {
    fn radio_set(&self, start: bool, columns: bool, cx: &mut Context<Self>) -> Div {
        let d = &self.draft;
        let (heading, labels, first) = if start {
            (
                if cfg!(windows) {
                    "firstLaunchWindowMode"
                } else {
                    "firstLaunchSystemLogin"
                },
                ["firstLaunchOpenWindow", "firstLaunchStartInTray"],
                !d.start_in_tray,
            )
        } else {
            (
                "firstLaunchCloseBehavior",
                ["firstLaunchHideInTray", "firstLaunchQuit"],
                d.keep_running_in_tray,
            )
        };
        let enabled = !start || (self.login_available() && d.start_at_login);
        let mut group = col(6.).child(caption(self.t(heading), 11., 0xb6bfd1, true));
        if columns {
            group = group.flex_1();
        }
        for (i, key) in labels.into_iter().enumerate() {
            let active = (i == 0) == first;
            let mut item = row(8.)
                .id(key)
                .min_h(px(17.))
                .child(radio(active))
                .child(caption(self.t(key), 12., 0xe8ecf6, false).flex_1());
            if enabled {
                item =
                    item.keyboard()
                        .cursor_pointer()
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if start {
                                s.draft.start_in_tray = i == 1;
                            } else {
                                s.draft.keep_running_in_tray = i == 0;
                            }
                            cx.notify();
                        }));
            }
            group = group.child(item);
        }
        if enabled { group } else { group.opacity(0.65) }
    }
    fn store_row(&self, choice: Choice, cx: &mut Context<Self>) -> Div {
        let enabled = choice.enabled(&self.draft);
        let invalid = self.prefs.setup_attempted && choice.country_error(self).is_some();
        let left = self
            .store_checkbox(choice.store().expect("store country"), cx)
            .flex_1();
        let button = row(8.)
            .id(("onboard-country", choice as usize))
            .debug_selector(move || {
                if choice == Choice::Steam {
                    "steam-country".into()
                } else {
                    "epic-country".into()
                }
            })
            .w_full()
            .min_h(px(32.))
            .px(px(10.))
            .py(px(7.))
            .border_1()
            .border_color(rgb(if invalid { 0xd96a73 } else { 0x46547e }))
            .bg(rgb(0x252e50))
            .rounded(px(8.))
            .child(
                caption(choice.label(self), 12., ACCENT, true)
                    .flex_1()
                    .min_w_0(),
            )
            .child(icon("chevron-right", 15., ACCENT))
            .when(!enabled, |b| b.opacity(0.55))
            .when(enabled, |b| {
                b.keyboard()
                    .cursor_pointer()
                    .hover(|e| e.bg(rgb(0x303b62)).border_color(rgb(0x6172a7)))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.show_picker(choice, None);
                        cx.notify();
                    }))
            });
        row(8.)
            .w_full()
            .min_h(px(32.))
            .child(left)
            .child(div().flex_1().min_w_0().child(button))
    }
    fn setup_choices(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let columns = width > 400.;
        let radio_cols = if columns {
            row(10.).items_start()
        } else {
            col(10.)
        };
        let login_label = self.t(if cfg!(windows) {
            "firstLaunchWindowsLogin"
        } else {
            "startAtLogin"
        });
        let login = if self.login_available() {
            check_label("start-windows", login_label, self.draft.start_at_login)
                .on_click(cx.listener(|s, _, _, cx| {
                    s.draft.start_at_login ^= true;
                    s.draft.autostart_target = AutostartTarget::Gui;
                    cx.notify();
                }))
                .into_any_element()
        } else {
            row(9.)
                .opacity(0.65)
                .child(check(false))
                .child(caption(login_label, 12., INK, true))
                .into_any_element()
        };
        let startup = box_panel()
            .child(title(self.t("systemBehavior")))
            .child(login)
            .child(
                radio_cols
                    .child(self.radio_set(true, columns, cx))
                    .child(self.radio_set(false, columns, cx)),
            );
        let stores = box_panel()
            .child(title(self.t("storeCountries")))
            .child(self.store_row(Choice::Steam, cx))
            .child(self.store_row(Choice::Epic, cx))
            .when_some(
                self.country_problem()
                    .filter(|_| self.prefs.setup_attempted),
                |panel, key| {
                    panel.child(
                        caption(self.t(key), 12., ERROR, false)
                            .debug_selector(|| "country-error".into()),
                    )
                },
            );
        let mut initial = col(8.)
            .w_full()
            .flex_shrink_0()
            .child(title(self.t("firstLaunchNotifications")))
            .child(
                caption(self.t("firstLaunchStartHint"), 13., INK, false)
                    .font_weight(FontWeight::MEDIUM)
                    .line_height(px(19.5)),
            );
        for mode in [InitialSyncMode::Silent, InitialSyncMode::NotifyCurrent] {
            let key = mode.storage_name();
            initial = initial.child(
                action(
                    key,
                    self.t(&format!("initialSyncModeName.{key}")),
                    mode == InitialSyncMode::Silent,
                    true,
                )
                .w_full()
                .justify_start()
                .debug_selector(move || key.into())
                .min_h(px(40.))
                .py(px(8.))
                .px(px(12.))
                .on_click(cx.listener(move |s, _, _, cx| {
                    if s.backend.saving {
                        return;
                    }
                    s.prefs.setup_attempted = true;
                    if s.country_problem().is_some() {
                        s.prefs.scroll.scroll_to_item(0);
                        cx.notify();
                        return;
                    }
                    #[cfg(target_os = "linux")]
                    if s.offer_chromium(ChromiumAction::Setup(mode), cx) {
                        return;
                    }
                    s.complete_setup(mode, cx);
                })),
            );
        }
        let mut body = col(12.)
            .w_full()
            .child(caption(
                self.t("firstLaunchSetupTitle"),
                18.,
                0xe8ecf6,
                true,
            ))
            .when_some(self.backend.recovery.as_ref(), |el, backup| {
                el.child(title(self.t("databaseRecoveryTitle")))
                    .child(hint(self.t("databaseRecoveryDescription")))
                    .child(hint(format!(
                        "{} {}",
                        self.t("databaseRecoveryBackup"),
                        backup
                    )))
                    .child(hint(self.t("databaseRecoveryAction")))
            })
            .when(self.backend.full_setup, |el| el.child(startup))
            .child(stores)
            .child(initial);
        if !self.error.is_empty() {
            body = body.child(caption(self.error.clone(), 12., ERROR, false));
        } else if let Some(e) = &self.backend.error {
            body = body.child(caption(e.clone(), 12., ERROR, false));
        }
        body
    }
    pub(super) fn complete_setup(&mut self, mode: InitialSyncMode, cx: &mut Context<Self>) {
        self.draft.initial_sync_mode = Some(mode);
        if !self.save_settings(cx) {
            self.draft.initial_sync_mode = None;
            cx.notify();
        }
    }
    pub(crate) fn onboarding_view(&mut self, w: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let width = (f32::from(w.viewport_size().width) - 32.).min(520.);
        let height = f32::from(w.viewport_size().height);
        let pad = if f32::from(w.viewport_size().width) <= 600. {
            16.
        } else {
            22.
        };
        let content = if let Some(c) = self.prefs.onboarding_picker {
            self.country_picker(c, width - pad * 2. - 2., height, cx)
        } else {
            self.setup_choices(width, cx)
        };
        if std::mem::take(&mut self.prefs.refresh_picker) {
            cx.on_next_frame(w, |s, w, cx| {
                if s.prefs.onboarding_picker.is_some()
                    && let Some(input) = s.inputs.get("country-search")
                {
                    let focus = input.read(cx).focus_handle(cx);
                    w.focus(&focus, cx);
                } else {
                    w.focus(&s.focus, cx);
                }
                cx.notify();
            });
        }
        let body = div()
            .w_full()
            .max_h(px(height - 34.))
            .p(px(pad))
            .id("setup-view")
            .overflow_y_scroll()
            .track_scroll(&self.prefs.scroll)
            .child(content);
        self.modal_layer(w, cx)
            .child(
                dialog()
                    .w(px(width))
                    .max_h(px(height - 32.))
                    .child(body)
                    .child(scrollbar("setup-scroll", &self.prefs.scroll, cx)),
            )
            .into_any_element()
    }
}
