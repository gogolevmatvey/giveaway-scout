use super::*;

fn size_label(bytes: u64, ru: bool) -> String {
    let labels = if ru {
        ["Б", "КБ", "МБ", "ГБ"]
    } else {
        ["B", "KB", "MB", "GB"]
    };
    let mut unit = 0;
    let bytes = u128::from(bytes);
    let mut divisor = 1;
    while unit < 3 && bytes >= divisor * 1000 {
        divisor *= 1000;
        unit += 1;
    }
    let tenths = (bytes * 10 + divisor / 2) / divisor;
    let mut value = (tenths / 10).to_string();
    let mut end = value.len();
    while end > 3 {
        end -= 3;
        value.insert(end, if ru { '\u{a0}' } else { ',' });
    }
    if tenths % 10 != 0 {
        value.push(if ru { ',' } else { '.' });
        value.push_str(&(tenths % 10).to_string());
    }
    format!("{} {}", value, labels[unit])
}
fn count_key(n: u64, ru: bool) -> &'static str {
    match (n % 10, n % 100) {
        (1, k) if ru && k != 11 => "savedGiveawaysCount_one",
        (2..=4, k) if ru && !(12..=14).contains(&k) => "savedGiveawaysCount_few",
        _ if ru => "savedGiveawaysCount_many",
        _ if n == 1 => "savedGiveawaysCount_one",
        _ => "savedGiveawaysCount_other",
    }
}
fn path_display(path: String) -> Div {
    caption(path, 11., 0xc5cede, false)
        .w_full()
        .px(px(9.))
        .py(px(8.))
        .border_1()
        .border_color(rgb(0x465066))
        .rounded(px(8.))
        .line_height(px(16.))
        .bg(rgb(0x191f2c))
}
fn danger(id: &'static str, text: String) -> Stateful<Div> {
    row(7.)
        .id(id)
        .keyboard()
        .min_h(px(36.))
        .justify_center()
        .rounded(px(9.))
        .bg(rgb(0x35242b))
        .border_1()
        .border_color(rgb(0x653b43))
        .px(px(10.))
        .cursor_pointer()
        .hover(|e| e.bg(rgb(0x50303b)).border_color(rgb(0xb46675)))
        .child(icon("trash-2", 16., 0xffb6bd))
        .child(caption(text, 11., 0xffb6bd, true))
}
impl Scout {
    pub(super) fn restore_preferences(&mut self) {
        let sync = self.backend.settings.initial_sync_mode;
        self.draft = default_settings();
        self.draft.initial_sync_mode = sync;
        self.draft.steam_country = self.backend.settings.steam_country.clone();
        self.draft.epic_games_country = self.backend.settings.epic_games_country.clone();
        self.draft.epic_games_store_enabled = self.draft.epic_games_country.is_some();
        if !self.login_available() {
            self.draft.start_at_login = false;
            self.draft.start_in_tray = false;
        }
    }
    fn check_card(
        &self,
        key: &'static str,
        sub: &'static str,
        value: bool,
        enabled: bool,
        toggle: fn(&mut AppSettings),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut description = if key == "startAtLogin" && !enabled {
            self.t("loginUnavailable")
        } else {
            self.t(sub)
        };
        if self.prefs.tab == 1
            && let Some(space) = description.rfind(' ')
        {
            // Keep the final word with the preceding one, like text-wrap: pretty.
            description.replace_range(space..space + 1, "\u{a0}");
        }
        let copy = col(3.)
            .flex_1()
            .child(caption(self.t(key), 12., INK, true))
            .child(hint(description).line_height(px(16.8)));
        let card = surface()
            .flex()
            .min_h(px(70.))
            .items_center()
            .gap(px(20.))
            .child(copy)
            .child(check(value));
        if !enabled {
            return card.opacity(0.65).into_any_element();
        }
        card.id(key)
            .keyboard()
            .cursor_pointer()
            .hover(|e| e.border_color(rgb(0x46547e)))
            .on_click(cx.listener(move |s, _, _, cx| {
                toggle(&mut s.draft);
                cx.notify();
            }))
            .into_any_element()
    }
    fn number_card(
        &mut self,
        key: &'static str,
        desc: &'static str,
        kind: NumberSetting,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let (id, _, _, error, _) = kind.spec(&self.draft);
        let invalid = self.prefs.invalid.contains_key(id);
        let info = if invalid {
            caption(self.t(error), 12., ERROR, false)
        } else {
            hint(self.t(desc))
        };
        let card = surface().flex().min_h(px(70.));
        let (card, copy) = if width <= 480. {
            (card.flex_col().gap(px(12.)), col(5.))
        } else {
            (card.items_center().gap(px(20.)), col(5.).flex_1())
        };
        card.child(copy.child(caption(self.t(key), 12., INK, true)).child(info))
            .child(self.number_entry(kind, 110., cx))
    }
    pub(super) fn network_panel(&mut self, width: f32, cx: &mut Context<Self>) -> Div {
        col(8.)
            .child(title(self.t("network")).mb(px(4.)))
            .child(self.number_card(
                "httpTimeoutSeconds",
                "httpTimeoutHint",
                NumberSetting::Timeout,
                width,
                cx,
            ))
            .child(self.number_card(
                "httpRetryCount",
                "httpRetryHint",
                NumberSetting::Retries,
                width,
                cx,
            ))
    }
    pub(super) fn notifications_panel(&self, cx: &mut Context<Self>) -> Div {
        let d = &self.draft;
        let mut stores = row(24.).flex_wrap();
        for (i, key) in [
            "steamNotifications",
            "epicGamesNotifications",
            "gogNotifications",
        ]
        .into_iter()
        .enumerate()
        {
            let on = [
                d.steam_notifications_enabled,
                d.epic_games_notifications_enabled,
                d.gog_notifications_enabled,
            ][i];
            stores = stores.child(check_label(key, self.t(key), on).on_click(cx.listener(
                move |s, _, _, cx| {
                    let flag = match i {
                        0 => &mut s.draft.steam_notifications_enabled,
                        1 => &mut s.draft.epic_games_notifications_enabled,
                        _ => &mut s.draft.gog_notifications_enabled,
                    };
                    *flag = !*flag;
                    cx.notify();
                },
            )));
        }
        let test = row(7.)
            .id("test-notifications")
            .keyboard()
            .px(px(10.))
            .min_h(px(38.))
            .cursor_pointer()
            .rounded(px(8.))
            .bg(rgb(0x252e50))
            .border_1()
            .border_color(rgb(0x46547e))
            .hover(|e| e.bg(rgb(0x303b62)))
            .child(icon("bell", 16., ACCENT))
            .child(caption(self.t("testNotification"), 12., ACCENT, true))
            .on_click(cx.listener(|s, _, _, cx| s.test_notification(cx)));
        let mut test_panel = panel()
            .child(row(0.).child(test))
            .child(hint(self.t("testNotificationSettingsHint")));
        if !self.test_text.is_empty() {
            test_panel = test_panel.child(hint(self.test_text.clone()));
        }
        col(8.)
            .child(title(self.t("notifications")).mb(px(4.)))
            .child(
                panel()
                    .child(hint(self.t("notificationsHint")))
                    .child(stores),
            )
            .child(self.check_card(
                "mobileGamesNotifications",
                "mobileGamesNotificationsHint",
                d.mobile_games_notifications_enabled,
                true,
                |s| s.mobile_games_notifications_enabled ^= true,
                cx,
            ))
            .child(self.check_card(
                "dlcNotifications",
                "dlcNotificationsHint",
                d.dlc_notifications_enabled,
                true,
                |s| s.dlc_notifications_enabled ^= true,
                cx,
            ))
            .child(self.check_card(
                "hiddenAdultNotifications",
                "hiddenAdultNotificationsHint",
                d.games_for_farm_adult_notifications_enabled,
                true,
                |s| s.games_for_farm_adult_notifications_enabled ^= true,
                cx,
            ))
            .child(self.check_card(
                "notificationSound",
                "notificationSoundDescription",
                d.notification_sound_enabled,
                true,
                |s| s.notification_sound_enabled ^= true,
                cx,
            ))
            .child(test_panel)
    }
    pub(super) fn application_panel(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let d = &self.draft;
        let mut langs = row(5.)
            .w_full()
            .p(px(4.))
            .bg(rgb(0x181e2b))
            .rounded(px(10.));
        for code in ["en", "ru"] {
            let active = d.language_code.as_deref() == Some(code);
            let fg = if active { 0xced6ff } else { 0x667085 };
            let btn = row(0.)
                .id(code)
                .debug_selector(move || code.into())
                .keyboard()
                .flex_1()
                .h(px(34.))
                .justify_center()
                .rounded(px(7.))
                .cursor_pointer()
                .bg(if active { rgb(0x2b3556) } else { rgba(0) })
                .child(caption(
                    self.t(&format!("languageName.{code}")),
                    11.,
                    fg,
                    true,
                ))
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.draft.language_code = Some(code.to_string());
                    cx.notify();
                }));
            langs = langs.child(btn);
        }
        let formats = if width < 346. {
            col(12.)
        } else {
            row(12.).items_start()
        };
        let example = format!("{}, {}", Choice::Date.label(self), Choice::Time.label(self));
        let dates = panel()
            .child(title(self.t("dateTime")))
            .child(
                formats
                    .child(self.select(Choice::Date, self.t("dateFormat"), cx))
                    .child(self.select(Choice::Time, self.t("timeFormat"), cx)),
            )
            .child(
                row(8.)
                    .flex_wrap()
                    .child(hint(self.t("dateTimeExample")))
                    .child(caption(example, 12., INK, false)),
            );
        let login = self.login_available()
            && d.start_at_login
            && d.autostart_target == AutostartTarget::Gui;
        let cli = self.login_available() && giveaway_scout_platform::cli_autostart_available();
        let enabled = self.login_available() && d.start_at_login;
        let mut behavior = col(8.)
            .child(title(self.t("systemBehavior")).mb(px(4.)))
            .child(self.check_card(
                "startAtLogin",
                "startAtLoginDescription",
                enabled,
                self.login_available(),
                |s| {
                    s.start_at_login ^= true;
                    if !giveaway_scout_platform::cli_autostart_available() {
                        s.autostart_target = AutostartTarget::Gui;
                    }
                },
                cx,
            ));
        if cli && enabled {
            let mut choices = row(8.).flex_wrap();
            for (key, value) in [
                ("autostartTargetGui", AutostartTarget::Gui),
                ("autostartTargetCli", AutostartTarget::Cli),
            ] {
                choices = choices.child(
                    action(key, self.t(key), d.autostart_target == value, true).on_click(
                        cx.listener(move |v, _, _, cx| {
                            v.draft.autostart_target = value;
                            cx.notify();
                        }),
                    ),
                );
            }
            behavior = behavior.child(
                panel()
                    .child(title(self.t("autostartTarget")))
                    .child(choices)
                    .child(hint(self.t("autostartTargetHint"))),
            );
        }
        let behavior = behavior
            .child(self.check_card(
                "startInTray",
                "startInTrayDescription",
                self.login_available() && d.start_in_tray,
                login,
                |s| s.start_in_tray ^= true,
                cx,
            ))
            .child(self.check_card(
                "keepRunningInTray",
                "keepRunningInTrayDescription",
                d.keep_running_in_tray,
                true,
                |s| s.keep_running_in_tray ^= true,
                cx,
            ));
        col(16.)
            .child(panel().child(title(self.t("language"))).child(langs))
            .child(dates)
            .child(behavior)
    }
    pub(super) fn diagnostics_panel(&mut self, width: f32, cx: &mut Context<Self>) -> Div {
        let logs = self.draft.log_levels;
        let levels = [logs.error, logs.warn, logs.info, logs.debug];
        let mut choices = col(12.);
        let cols = if width >= 458. { 2 } else { 1 };
        for section in (0..4).step_by(cols) {
            let mut strip = row(16.).items_start();
            for i in section..section + cols {
                let key = ["error", "warn", "info", "debug"][i];
                let item = row(9.)
                    .id(("level", i))
                    .keyboard()
                    .flex_1()
                    .cursor_pointer()
                    .child(check(levels[i]))
                    .child(caption(key.to_uppercase(), 12., INK, true).min_w(px(48.)))
                    .child(hint(self.t(&format!("logLevelLabels.{key}"))).flex_1())
                    .on_click(cx.listener(move |s, _, _, cx| {
                        let levels = &mut s.draft.log_levels;
                        let on = match i {
                            0 => &mut levels.error,
                            1 => &mut levels.warn,
                            2 => &mut levels.info,
                            _ => &mut levels.debug,
                        };
                        *on = !*on;
                        cx.notify();
                    }));
                strip = strip.child(item);
            }
            choices = choices.child(strip);
        }
        let level_box = panel()
            .child(title(self.t("logLevels")))
            .child(choices)
            .child(hint(self.t(if levels.iter().any(|b| *b) {
                "logLevelsHint"
            } else {
                "logLevelsOffHint"
            })));
        let path = self
            .draft
            .log_directory
            .clone()
            .unwrap_or_else(|| self.t("logDirectoryDefault"));
        let custom = self.draft.log_directory.is_some();
        let log_dir = panel()
            .child(caption(self.t("logDirectory"), 12., INK, true))
            .child(path_display(path))
            .child(
                row(8.)
                    .flex_wrap()
                    .child(
                        action("choose-log-dir", self.t("browse"), false, true).on_click(
                            cx.listener(|s, _, window, cx| {
                                let mut dialog = rfd::AsyncFileDialog::new()
                                    .set_parent(window)
                                    .set_title(s.t("logDirectory"));
                                if let Some(dir) = &s.draft.log_directory {
                                    dialog = dialog.set_directory(dir);
                                }
                                let picker = dialog.pick_folder();
                                cx.spawn_in(window, async move |view, cx| {
                                    if let Some(selected) = picker.await {
                                        let _ = view.update_in(cx, |s, _, cx| {
                                            if s.screen == Screen::Settings && s.prefs.tab == 4 {
                                                s.draft.log_directory =
                                                    Some(selected.path().display().to_string());
                                                cx.notify();
                                            }
                                        });
                                    }
                                })
                                .detach();
                            }),
                        ),
                    )
                    .child(
                        action("default-log-dir", self.t("useDefault"), false, custom).on_click(
                            cx.listener(|s, _, _, cx| {
                                s.draft.log_directory = None;
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .child(hint(self.t("logDirectoryHint")));
        let mut details = col(12.).child(
            row(2.)
                .id("technical")
                .keyboard()
                .cursor_pointer()
                .child(icon(
                    if self.prefs.technical {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    13.,
                    ACCENT,
                ))
                .child(caption(self.t("technicalDetails"), 12., ACCENT, false))
                .on_click(cx.listener(|s, _, _, cx| {
                    s.prefs.technical ^= true;
                    cx.notify();
                })),
        );
        if self.prefs.technical {
            let has_dir = !self.backend.log_dir.as_os_str().is_empty();
            let active = self
                .backend
                .log_file
                .clone()
                .unwrap_or_else(|| self.t("logNoActiveFile"));
            details = details.child(
                col(7.)
                    .child(caption(self.t("logActiveFile"), 12., INK, true))
                    .child(path_display(active))
                    .child(row(0.).child(
                        action("open-logs", self.t("openFolder"), false, has_dir).on_click(
                            cx.listener(move |s, _, _, cx| {
                                if has_dir && open::that_detached(&s.backend.log_dir).is_err() {
                                    s.prefs.local_error = Some(s.t("logOpenDirectoryError"));
                                    cx.notify();
                                }
                            }),
                        ),
                    )),
            );
        }
        let restart = if self.backend.log_restart {
            caption(self.t("logRestartRequired"), 11., 0xf5d58a, false)
        } else {
            hint(self.t("logRestartHint"))
        };
        col(8.)
            .child(title(self.t("diagnostics")).mb(px(4.)))
            .child(level_box)
            .child(self.number_card(
                "logFileSize",
                "logFileSizeHint",
                NumberSetting::Size,
                width,
                cx,
            ))
            .child(self.number_card(
                "logFileCount",
                "logFileCountHint",
                NumberSetting::Count,
                width,
                cx,
            ))
            .child(log_dir)
            .child(details)
            .child(restart)
    }
    pub(super) fn updates_panel(&self, cx: &mut Context<Self>) -> Div {
        let ui = &self.backend.updates;
        let mut updates = panel().child(title(self.t("appUpdates"))).child(caption(
            self.t("installedVersion")
                .replace("{{version}}", &ui.installed_version),
            16.,
            INK,
            false,
        ));
        if let Some(key) = ui.unavailable {
            updates = updates.child(hint(self.t(key)));
        } else {
            use crate::backend::Phase;
            let busy = ui.busy();
            updates = updates
                .child(self.check_card(
                    "automaticUpdateChecks",
                    "automaticUpdateChecksDescription",
                    self.draft.automatic_update_checks,
                    true,
                    |s| s.automatic_update_checks ^= true,
                    cx,
                ))
                .child(
                    action("update-check", self.t("checkUpdates"), false, !busy).when(
                        !busy,
                        |el| {
                            el.on_click(cx.listener(|s, _, _, cx| {
                                s.backend.check_update();
                                cx.notify();
                            }))
                        },
                    ),
                );
            let state = match ui.phase {
                Phase::Checking => self.t("checkingUpdates"),
                #[cfg(not(target_os = "linux"))]
                Phase::Downloading => {
                    let (n, len) = ui.progress;
                    let mut progress = size_label(n, self.ru());
                    if let Some(total) = len {
                        progress.push_str(&format!(" / {}", size_label(total, self.ru())));
                    }
                    self.t("downloadingUpdate")
                        .replace("{{progress}}", &progress)
                }
                #[cfg(target_os = "linux")]
                Phase::NoRepository => self.t("aptNotConfigured"),
                #[cfg(target_os = "linux")]
                Phase::Held => self.t("aptHeld"),
                #[cfg(target_os = "linux")]
                Phase::AuthorizationRequired => self.t("aptAuthorizationRequired"),
                #[cfg(target_os = "linux")]
                Phase::RestartRequired => self.t("aptRestart"),
                Phase::Installing => self.t(if cfg!(target_os = "linux") {
                    "aptInstalling"
                } else {
                    "installingUpdate"
                }),
                Phase::Current => self.t("updatesUpToDate"),
                Phase::Failed => self.t(if cfg!(target_os = "linux") {
                    "aptFailed"
                } else {
                    "updateFailed"
                }),
                _ => String::new(),
            };
            if !state.is_empty() {
                updates = updates.child(hint(state));
            }
            if let Some(item) = ui.candidate.as_ref().filter(|_| !busy) {
                let version = item.version.clone();
                updates = updates.child(title(
                    self.t("updateAvailable").replace("{{version}}", &version),
                ));
                if let Some(notes) = ui.notes(self.ru()).filter(|s| !s.is_empty()) {
                    updates = updates.child(hint(notes.to_owned()));
                }
                if ui.confirm {
                    updates = updates
                        .child(hint(
                            self.t(if cfg!(target_os = "linux") {
                                "aptConfirm"
                            } else {
                                "confirmInstallUpdate"
                            })
                            .replace("{{version}}", &version),
                        ))
                        .child(
                            action("update-cancel", self.t("cancel"), false, true).on_click(
                                cx.listener(|s, _, _, cx| {
                                    s.backend.updates.confirm = false;
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            action("update-install", self.t("installUpdate"), true, true).on_click(
                                cx.listener(move |s, _, _, cx| {
                                    s.backend.install_update(&version);
                                    cx.notify();
                                }),
                            ),
                        );
                } else {
                    updates = updates.child(
                        action("update-start", self.t("updateNow"), true, true).on_click(
                            cx.listener(|s, _, _, cx| {
                                s.backend.updates.confirm = true;
                                cx.notify();
                            }),
                        ),
                    );
                }
            }
        }
        let n = self.backend.counts.tracked_giveaways;
        let text = format!(
            "{} · {}",
            size_label(self.backend.data_bytes, self.ru()),
            self.t(count_key(n, self.ru()))
                .replace("{{count}}", &n.to_string())
        );
        let mut summary = panel()
            .child(
                row(10.).child(icon("hard-drive", 19., 0x536fd4)).child(
                    col(2.)
                        .child(caption(self.t("savedData"), 12., INK, true))
                        .child(caption(text, 10., MUTED, false)),
                ),
            )
            .child(caption(self.t("clearDataDescription"), 11., MUTED, false).line_height(px(16.5)))
            .child(
                danger("clear-data", self.t("clearData")).on_click(cx.listener(|s, _, _, cx| {
                    s.prefs.confirm_clear = true;
                    cx.notify();
                })),
            );
        if self.prefs.cleared {
            summary = summary.child(caption(self.t("clearDataSuccess"), 12., 0x7fd6ac, false));
        }
        col(16.).child(updates).child(summary)
    }
    pub(super) fn clear_prompt(&self, cx: &mut Context<Self>) -> Div {
        let Some([cancel, delete]) = &self.prefs.clear_buttons else {
            return div();
        };
        backdrop().occlude().child(
            dialog()
                .max_w(px(480.))
                .p(px(22.))
                .gap(px(16.))
                .child(caption(self.t("clearData"), 18., INK, true))
                .child(caption(self.t("clearDataConfirm"), 13., INK, false))
                .child(
                    row(9.)
                        .flex_wrap()
                        .justify_end()
                        .child(
                            action("cancel-clear", self.t("cancel"), false, true)
                                .track_focus(cancel)
                                .min_h(px(36.))
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.prefs.confirm_clear = false;
                                    s.prefs.refresh_picker = true;
                                    cx.notify();
                                })),
                        )
                        .child(
                            danger("confirm-clear", self.t("clearData"))
                                .track_focus(delete)
                                .on_click(cx.listener(|s, _, _, cx| {
                                    s.prefs.confirm_clear = false;
                                    s.prefs.refresh_picker = true;
                                    s.clear_history(cx);
                                    s.prefs.cleared = s.error.is_empty()
                                        && s.backend.counts.tracked_giveaways == 0;
                                    cx.notify();
                                })),
                        ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{count_key, size_label};
    #[test]
    fn decimal_sizes_and_localized_counts() {
        assert_eq!(size_label(999, false), "999 B");
        assert_eq!(size_label(1000, true), "1 КБ");
        assert_eq!(size_label(999_999, false), "1,000 KB");
        assert_eq!(size_label(999_999_999, true), "1\u{a0}000 МБ");
        assert_eq!(size_label(1_500_000, false), "1.5 MB");
        assert_eq!(size_label(1_500_000_000, true), "1,5 ГБ");
        assert_eq!(count_key(112, true), "savedGiveawaysCount_many");
        assert_eq!(count_key(121, true), "savedGiveawaysCount_one");
        assert_eq!(count_key(222, true), "savedGiveawaysCount_few");
    }
}
