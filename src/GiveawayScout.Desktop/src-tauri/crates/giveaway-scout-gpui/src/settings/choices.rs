use super::*;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Choice {
    Date,
    Time,
    Steam,
    Epic,
    EnableEpic,
}

pub(super) struct Menu {
    choice: Choice,
    trigger: Bounds<Pixels>,
    prefix: String,
    last_key: Instant,
}

fn country_results(ru: bool, input: &str) -> Vec<(String, String)> {
    let mut options = countries(ru);
    let query = input.trim().to_lowercase();
    if query.is_empty() {
        return options;
    }
    if let Some(exact) = options
        .iter()
        .position(|(code, _)| code.eq_ignore_ascii_case(&query))
    {
        return vec![options.swap_remove(exact)];
    }
    options.retain(|(code, name)| {
        code.to_lowercase().contains(&query) || name.to_lowercase().contains(&query)
    });
    options
}

impl Choice {
    pub(super) fn value(self, s: &AppSettings) -> &str {
        match self {
            Self::Date => s.date_format.storage_name(),
            Self::Time => s.time_format.storage_name(),
            Self::Steam => s.steam_country.as_deref().unwrap_or(""),
            Self::Epic | Self::EnableEpic => s.epic_games_country.as_deref().unwrap_or(""),
        }
    }
    fn options(self, s: &Scout, setup: bool) -> Vec<(String, String)> {
        match self {
            Self::Date => [
                ("dmy", "18.12.2026"),
                ("mdy", "12/18/2026"),
                ("ymd", "2026-12-18"),
            ]
            .map(|(k, t)| (k.to_owned(), t.to_owned()))
            .to_vec(),
            Self::Time => [("h24", "18:05"), ("h12", "6:05 PM")]
                .map(|(k, t)| (k.to_owned(), t.to_owned()))
                .to_vec(),
            _ if setup => country_results(s.ru(), &s.prefs.query),
            _ => {
                let mut out = countries(s.ru());
                out.insert(0, (String::new(), s.t("storeCountryPlaceholder")));
                out
            }
        }
    }
    pub(super) fn label(self, s: &Scout) -> String {
        let v = self.value(&s.draft);
        self.options(s, false)
            .into_iter()
            .find(|(k, _)| k == v)
            .map(|p| p.1)
            .unwrap_or_else(|| s.t("storeCountryPlaceholder"))
    }
}

impl Scout {
    fn choose(&mut self, c: Choice, key: String) {
        match c {
            Choice::Date => {
                self.draft.date_format = match key.as_str() {
                    "mdy" => DateFormat::Mdy,
                    "ymd" => DateFormat::Ymd,
                    _ => DateFormat::Dmy,
                }
            }
            Choice::Time => {
                self.draft.time_format = if key == "h12" {
                    TimeFormat::H12
                } else {
                    TimeFormat::H24
                }
            }
            Choice::Steam => self.draft.steam_country = (!key.is_empty()).then_some(key),
            Choice::Epic | Choice::EnableEpic => {
                self.draft.epic_games_country = (!key.is_empty()).then_some(key);
                if c == Choice::EnableEpic {
                    self.draft.epic_games_store_enabled = true;
                }
            }
        }
        self.prefs.menu = None;
        self.prefs.onboarding_picker = None;
        self.prefs.refresh_picker = true;
        self.prefs.query.clear();
    }
    pub(super) fn show_picker(&mut self, choice: Choice, trigger: Option<Bounds<Pixels>>) {
        self.prefs.query.clear();
        self.prefs.options_scroll = ScrollHandle::new();
        let idx = choice
            .options(self, trigger.is_none())
            .iter()
            .position(|(key, _)| key == choice.value(&self.draft))
            .unwrap_or_default();
        self.prefs.active = idx;
        self.prefs.refresh_picker = true;
        self.prefs.picker_navigated = false;
        if let Some(trigger) = trigger {
            self.prefs.options_scroll.scroll_to_item(idx);
            self.prefs.menu = Some(Menu {
                choice,
                trigger,
                prefix: String::new(),
                last_key: Instant::now(),
            });
        } else {
            // The setup picker shows up to nine rows, centered around the saved country.
            self.prefs
                .options_scroll
                .set_offset(point(px(0.), px(-34. * idx.saturating_sub(4) as f32)));
            self.prefs.onboarding_picker = Some(choice);
        }
    }
    pub(super) fn choice_key(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let picker = self.prefs.onboarding_picker;
        let Some(c) = self.prefs.menu.as_ref().map(|m| m.choice).or(picker) else {
            return false;
        };
        let items = c.options(self, picker.is_some());
        if items.is_empty() {
            return false;
        }
        let n = items.len();
        let i = self.prefs.active.min(n - 1);
        let starting =
            picker.is_some() && self.prefs.query.trim().is_empty() && !self.prefs.picker_navigated;
        let next = match e.keystroke.key.as_str() {
            "up" | "down" if starting => items
                .iter()
                .position(|(code, _)| code == c.value(&self.draft))
                .unwrap_or(if e.keystroke.key == "up" { n - 1 } else { 0 }),
            "enter" | "return" if starting => return true,
            "up" => (i + n - 1) % n,
            "down" => (i + 1) % n,
            "pageup" => i.saturating_sub(7),
            "pagedown" => (i + 7).min(n - 1),
            "home" if picker.is_none() => 0,
            "end" if picker.is_none() => n - 1,
            "enter" | "return" => {
                self.choose(c, items[i].0.clone());
                cx.notify();
                return true;
            }
            "tab" if picker.is_none() => {
                self.prefs.menu = None;
                cx.notify();
                return false;
            }
            key if picker.is_none() && key.chars().count() == 1 => {
                let menu = self.prefs.menu.as_mut().unwrap();
                if menu.last_key.elapsed() > Duration::from_millis(800) {
                    menu.prefix.clear();
                }
                menu.prefix.push_str(&key.to_lowercase());
                menu.last_key = Instant::now();
                items
                    .iter()
                    .position(|(code, label)| {
                        label.to_lowercase().starts_with(&menu.prefix)
                            || code.to_lowercase() == menu.prefix
                    })
                    .unwrap_or(i)
            }
            _ => return false,
        };
        self.prefs.picker_navigated = true;
        self.prefs.active = next;
        self.prefs.options_scroll.scroll_to_item(next);
        cx.notify();
        true
    }
    pub(super) fn select(&self, choice: Choice, label: String, cx: &mut Context<Self>) -> Div {
        let open = self.prefs.menu.as_ref().is_some_and(|m| m.choice == choice);
        let invalid = choice == Choice::Epic
            && self.draft.epic_games_store_enabled
            && self.draft.epic_games_country.is_none();
        let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let dest = bounds.clone();
        let mut d = col(6.)
            .flex_1()
            .child(caption(label, 12., INK, true))
            .child(
                row(8.)
                    .relative()
                    .id(("prefs-select", choice as usize))
                    .keyboard()
                    .w_full()
                    .min_h(px(32.))
                    .px(px(9.))
                    .py(px(7.))
                    .justify_between()
                    .border_1()
                    .border_color(rgb(if invalid {
                        0xd96a73
                    } else if open {
                        0x7889db
                    } else {
                        0x465066
                    }))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .bg(rgb(if open { 0x202838 } else { 0x191f2c }))
                    .when(open, |s| {
                        s.shadow(vec![
                            BoxShadow::new(px(0.), px(0.), rgb(0x7889db).into())
                                .spread_radius(px(3.)),
                            BoxShadow::new(px(0.), px(0.), rgb(0x222938).into())
                                .spread_radius(px(1.)),
                        ])
                    })
                    .hover(|el| el.bg(rgb(0x202838)).border_color(rgb(0x7888a6)))
                    .child(
                        caption(choice.label(self), 12., 0xedf1f8, false)
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(icon(
                        if open { "chevron-up" } else { "chevron-down" },
                        14.,
                        0xb9c3d8,
                    ))
                    .child(
                        canvas(move |b, _, _| dest.set(b), |_, _, _, _| {})
                            .absolute()
                            .inset_0(),
                    )
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.show_picker(choice, Some(bounds.get()));
                        cx.notify();
                    })),
            );
        if invalid {
            d = d.child(caption(
                self.t("epicGamesCountryRequired"),
                12.,
                ERROR,
                false,
            ));
        }
        d
    }
    pub(super) fn render_menu(&self, m: &Menu, w: &Window, cx: &mut Context<Self>) -> Div {
        let items = m.choice.options(self, false);
        let h = (items.len() as f32 * 33. + 7.).min(256.);
        // The layout probe measures the inside edge of the one-pixel trigger border.
        let y = f32::from(m.trigger.bottom()) + 7.;
        let top = if y + h > f32::from(w.viewport_size().height) - 8. {
            (f32::from(m.trigger.top()) - 7. - h).max(8.)
        } else {
            y
        };
        let popup = div()
            .absolute()
            .occlude()
            .left(m.trigger.left() - px(1.))
            .top(px(top))
            .w(m.trigger.size.width + px(2.))
            .h(px(h))
            .rounded(px(9.))
            .border_1()
            .border_color(rgb(0x465066))
            .bg(rgb(0x191f2c))
            .shadow_lg()
            .when(items.len() > 7, |s| s.pb(px(3.)))
            .when(items.len() <= 7, |s| s.p(px(4.)))
            .child(self.choice_list(m.choice, items, false, cx));
        div()
            .absolute()
            .inset_0()
            .occlude()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .id("options-dismiss")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|s, _, _, cx| {
                            s.prefs.menu = None;
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ),
            )
            .child(popup)
    }
    fn choice_list(
        &self,
        c: Choice,
        items: Vec<(String, String)>,
        setup: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut opts = col(if setup { 2. } else { 3. })
            .size_full()
            .id("picker-list")
            .when(setup && items.len() > 7, |s| s.pr(px(12.)))
            // Scroll the top padding together with the rows, so the first visible
            // country is clipped by the actual menu border, not by the padding.
            .when(!setup && items.len() > 7, |s| {
                s.pt(px(4.)).pl(px(4.)).pr(px(16.))
            })
            .overflow_y_scroll()
            .track_scroll(&self.prefs.options_scroll);
        for (i, (code, label)) in items.into_iter().enumerate() {
            let active = i == self.prefs.active
                && (self.prefs.picker_navigated || !self.prefs.query.trim().is_empty());
            let selected = !setup && code == c.value(&self.draft);
            let mut item = row(8.)
                .id(("option", i))
                .w_full()
                .h(px(if setup { 32. } else { 30. }))
                .px(px(7.))
                .flex_shrink_0()
                .rounded(px(5.))
                .cursor_pointer()
                .border_1()
                .border_color(if active { rgb(0x7889db) } else { rgba(0) })
                .bg(if selected {
                    rgb(0x283455)
                } else if active {
                    rgb(0x293249)
                } else {
                    rgba(0)
                })
                .hover(|e| e.bg(rgb(0x293249)).border_color(rgb(0x6076cf)))
                .child(
                    caption(label, if setup { 16. } else { 12. }, 0xedf1f8, false)
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                );
            if setup {
                item = item.child(caption(code.clone(), 12., 0xb6bfd1, false));
            } else if selected {
                item = item.child(icon("check", 14., 0xabbcff));
            }
            opts = opts.child(item.on_click(cx.listener(move |s, _, _, cx| {
                s.choose(c, code.clone());
                cx.notify();
            })));
        }
        div().relative().size_full().child(opts).child(scrollbar(
            "options-scroll",
            &self.prefs.options_scroll,
            cx,
        ))
    }
    pub(super) fn country_picker(
        &mut self,
        c: Choice,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let items = c.options(self, true);
        let empty = items.is_empty();
        let mut d = col(10.)
            .w_full()
            .child(caption(
                self.t(if c == Choice::Steam {
                    "steamCountry"
                } else {
                    "epicGamesCountry"
                }),
                18.,
                0xe8ecf6,
                true,
            ))
            .child(hint(self.t("firstLaunchCountryHint")))
            .child(caption(self.t("firstLaunchCountrySearch"), 12., INK, false))
            .child(self.input(
                "country-search",
                self.prefs.query.clone(),
                width,
                |s, v| {
                    s.prefs.query = v;
                    s.prefs.active = 0;
                    s.prefs.picker_navigated = false;
                    s.prefs.options_scroll.scroll_to_item(0);
                },
                cx,
            ))
            .child(
                div()
                    .w_full()
                    .h(px((((height - 230.) / 34.).floor() * 34. - 2.)
                        .clamp(32., 304.)
                        + 12.))
                    .p(px(5.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(0x394255))
                    .bg(rgb(0x191f2c))
                    .child(self.choice_list(c, items, true, cx)),
            );
        if empty {
            d = d.child(hint(self.t("firstLaunchCountryNoResults")));
        }
        d.child(
            row(0.).child(
                action("picker-back", self.t("firstLaunchBack"), false, true)
                    .on_key_down(|e, _, cx| {
                        if e.keystroke.key == "enter" {
                            cx.stop_propagation();
                        }
                    })
                    .on_click(cx.listener(|s, _, _, cx| s.settings_escape(cx))),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::country_results;

    #[test]
    fn search_prefers_a_complete_iso_code_and_handles_localized_names() {
        assert_eq!(
            country_results(false, " us "),
            [("US".into(), "United States".into())]
        );
        assert_eq!(
            country_results(true, "рОсСиЯ"),
            [("RU".into(), "Россия".into())]
        );
        assert!(country_results(false, "no such place").is_empty());
    }
}
