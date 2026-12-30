use super::*;
use crate::backend::DEFAULT_ORDER;
use crate::format::name;
use GiveawaySource as Source;

pub(crate) fn order(s: &AppSettings) -> Vec<Source> {
    let mut list = Vec::with_capacity(DEFAULT_ORDER.len());
    for src in s
        .source_display_order
        .as_deref()
        .unwrap_or_default()
        .iter()
        .chain(DEFAULT_ORDER.iter())
    {
        if !list.contains(src) {
            list.push(*src);
        }
    }
    list
}

pub(super) fn change_interval(s: &mut AppSettings, src: Source, n: u32) {
    let i = &mut s.source_check_intervals;
    match src {
        Source::FreeSteamKeys => i.free_steam_keys = n,
        Source::GamerPower => i.gamer_power = n,
        Source::GiveeClub => i.givee_club = n,
        Source::GamesForFarm => i.games_for_farm = n,
        Source::Zeros => i.zeros = n,
        Source::EpicGamesStore => i.epic_games_store = n,
        Source::SteamDb => i.steam_db = n,
        Source::SteamNews => i.steam_news = n,
        Source::Fanatical => i.fanatical = n,
    }
}
fn toggle(s: &mut AppSettings, src: Source) {
    let val = match src {
        Source::FreeSteamKeys => &mut s.free_steam_keys_enabled,
        Source::GamerPower => &mut s.gamer_power_enabled,
        Source::GiveeClub => &mut s.givee_club_enabled,
        Source::GamesForFarm => &mut s.games_for_farm_enabled,
        Source::Zeros => &mut s.zeros_enabled,
        Source::EpicGamesStore => &mut s.epic_games_store_enabled,
        Source::SteamDb => &mut s.steam_db_enabled,
        Source::SteamNews => &mut s.steam_news_enabled,
        Source::Fanatical => &mut s.fanatical_enabled,
    };
    *val = !*val;
}
struct DragSource(Source);
impl Render for DragSource {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        row(8.)
            .rounded(px(9.))
            .bg(rgb(0x293249))
            .py(px(8.))
            .px(px(12.))
            .child(icon("grip-vertical", 16., INK))
            .child(caption(name(self.0), 13., INK, true))
    }
}
impl Scout {
    fn reposition(&mut self, source: Source, index: usize) {
        let mut keys = order(&self.draft);
        let Some(old) = keys.iter().position(|k| *k == source) else {
            return;
        };
        if index >= keys.len() || old == index {
            return;
        }
        keys.remove(old);
        keys.insert(index, source);
        self.draft.source_display_order = if keys == order(&self.backend.settings) {
            self.backend.settings.source_display_order.clone()
        } else if keys == DEFAULT_ORDER {
            Some(vec![])
        } else {
            Some(keys)
        };
    }
    fn edit_order(&self, compact: bool, cx: &mut Context<Self>) -> Div {
        let sources = order(&self.draft);
        let (button, height, pad, gap) = if compact {
            (30., 34., 1., 3.)
        } else {
            (32., 40., 3., 5.)
        };
        let mut list = col(gap).child(hint(self.t("sourceOrderHint")).mb(px(3.)));
        for (i, key) in sources.iter().copied().enumerate() {
            let item = row(8.)
                .w_full()
                .min_h(px(height))
                .py(px(pad))
                .px(px(8.))
                .border_1()
                .border_color(rgb(0x343d50))
                .bg(rgb(0x222938))
                .rounded(px(9.))
                .child(
                    icon_button(("grip", i), "grip-vertical", true)
                        .size(px(button))
                        .cursor_grab()
                        .on_drag(key, |what, _, _, app| app.new(|_| DragSource(*what))),
                )
                .child(
                    caption(name(key), 16., INK, true)
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex_1()
                        .min_w_0(),
                )
                .child(
                    icon_button(("move-up", i), "chevron-up", i > 0)
                        .size(px(button))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.reposition(key, i.saturating_sub(1));
                            cx.notify();
                        })),
                )
                .child(
                    icon_button(("move-down", i), "chevron-down", i + 1 < sources.len())
                        .size(px(button))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.reposition(key, i + 1);
                            cx.notify();
                        })),
                )
                .drag_over::<Source>(|style, _, _, _| style.border_color(rgb(0x7889db)))
                .on_drop(cx.listener(move |s, source: &Source, _, cx| {
                    s.reposition(*source, i);
                    cx.notify();
                }));
            list = list.child(item);
        }
        list.child(
            row(10.)
                .justify_end()
                .flex_wrap()
                .mt(px(3.))
                .child(
                    action("order-defaults", self.t("sourceOrderReset"), false, true).on_click(
                        cx.listener(|s, _, _, cx| {
                            s.draft.source_display_order = Some(vec![]);
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    action("order-finish", self.t("sourceOrderDone"), false, true).on_click(
                        cx.listener(|s, _, _, cx| {
                            s.prefs.editing_order = false;
                            s.prefs.scroll = ScrollHandle::new();
                            cx.notify();
                        }),
                    ),
                ),
        )
    }
    pub(super) fn sources_panel(
        &mut self,
        width: f32,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut content = col(16.);
        let header = title(self.t("sourcesAndIntervals"));
        if self.prefs.editing_order {
            return col(12.).child(header).child(self.edit_order(compact, cx));
        }
        let countries = if width < 346. {
            col(12.)
        } else {
            row(12.).items_start()
        };
        content = content.child(
            panel().child(title(self.t("storeCountries"))).child(
                countries
                    .child(self.select(Choice::Steam, cx))
                    .child(self.select(Choice::Epic, cx)),
            ),
        );
        let toolbar = row(10.)
            .flex_wrap()
            .child(hint(self.t("intervalHint")).flex_1())
            .child(
                action("edit-order", self.t("sourceOrderEdit"), false, true).on_click(cx.listener(
                    |s, _, _, cx| {
                        s.prefs.editing_order = true;
                        s.prefs.scroll = ScrollHandle::new();
                        cx.notify();
                    },
                )),
            );
        let mut list = col(8.).child(header.mb(px(4.))).child(toolbar.mb(px(10.)));
        for (i, src) in order(&self.draft).into_iter().enumerate() {
            let reason = self.source_lock_reason(&self.draft, src);
            let mut left = col(5.).flex_1();
            if let Some(reason) = reason.as_ref() {
                left = left
                    .child(row(9.).opacity(0.65).child(check(false)).child(caption(
                        name(src),
                        12.,
                        INK,
                        true,
                    )))
                    .child(hint(reason.clone()).ml(px(26.)));
            } else {
                let enabled = match src {
                    Source::EpicGamesStore => self.draft.epic_games_store_enabled,
                    Source::SteamNews => self.draft.steam_news_enabled,
                    _ => self.draft.allows_source(src),
                };
                left = left.child(
                    check_label(("source-enabled", i), name(src).to_string(), enabled)
                        .debug_selector(move || format!("source-{}", src.storage_name()))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            #[cfg(target_os = "linux")]
                            if !enabled && s.offer_chromium(ChromiumAction::Enable(src), cx) {
                                return;
                            }
                            toggle(&mut s.draft, src);
                            cx.notify();
                        })),
                );
            }
            if reason.is_none()
                && matches!(src, Source::Fanatical | Source::EpicGamesStore)
                && !self.backend.browser
            {
                let key = if src == Source::Fanatical {
                    "browserRequired"
                } else {
                    "browserOptional"
                };
                left = left.child(hint(self.t(key).replace(
                    "{{engine}}",
                    if cfg!(windows) {
                        "Microsoft Edge WebView2"
                    } else {
                        "Chromium Snap"
                    },
                )));
                #[cfg(target_os = "linux")]
                {
                    left = left.child(
                        row(0.).child(
                            action(
                                ("install-chromium", i),
                                self.t("chromiumInstall"),
                                false,
                                true,
                            )
                            .debug_selector(move || format!("install-{}", src.storage_name()))
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.offer_chromium(ChromiumAction::Install, cx);
                            })),
                        ),
                    );
                }
            }
            if src == Source::SteamNews && reason.is_none() {
                left = left.child(hint(self.t("steamNewsHint")).ml(px(26.)));
            }
            if src == Source::GamerPower {
                left = left.child(
                    caption(self.t("gamerPowerAttribution"), 12., ACCENT, false)
                        .underline()
                        .ml(px(26.))
                        .mt(px(7.))
                        .id("gamerpower-attribution")
                        .keyboard()
                        .cursor_pointer()
                        .on_click(|_, _, _| {
                            let _ = open::that_detached("https://www.gamerpower.com/");
                        }),
                );
            }
            if self.prefs.invalid.contains_key(src.storage_name()) {
                left = left.child(caption(self.t("intervalError"), 12., ERROR, false));
            }
            let right = row(7.)
                .flex_shrink_0()
                .child(self.number_entry(NumberSetting::Interval(src), 82., cx))
                .child(caption(self.t("minutesUnit"), 12., 0xb2bbcd, false));
            let card = surface().flex().min_h(px(62.)).gap(px(20.));
            let card = if width < 324. {
                card.flex_col().gap(px(8.))
            } else {
                card.items_center()
            };
            list = list.child(card.child(left).child(right));
        }
        content.child(list)
    }
}

#[cfg(test)]
mod tests {
    use super::{AppSettings, DEFAULT_ORDER, Source, change_interval, order};

    #[test]
    fn previously_unavailable_sources_appear_only_once() {
        let s = AppSettings {
            source_display_order: Some(vec![Source::GamerPower, Source::Zeros, Source::Zeros]),
            ..AppSettings::default()
        };
        let o = order(&s);
        assert_eq!(&o[..2], &[Source::GamerPower, Source::Zeros]);
        assert_eq!(o.len(), Source::ALL.len());
        for src in Source::ALL {
            assert!(o.contains(&src));
        }
    }
    #[test]
    fn every_interval_maps_to_its_own_setting() {
        let mut s = AppSettings::default();
        for (n, src) in DEFAULT_ORDER.into_iter().enumerate() {
            change_interval(&mut s, src, 15 + n as u32);
        }
        for (n, src) in DEFAULT_ORDER.into_iter().enumerate() {
            assert_eq!(s.check_interval_for(src), 15 + n as u32);
        }
    }
}
