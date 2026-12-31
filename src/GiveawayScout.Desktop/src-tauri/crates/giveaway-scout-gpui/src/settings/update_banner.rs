use super::*;
use crate::backend::Phase;

// Keep the text paired with the version the user opened, even if a scheduled
// check finishes while the dialog is visible.
pub(crate) struct ReleaseNotes {
    pub(crate) version: String,
    pub(crate) text: SharedString,
    scroll: ScrollHandle,
    close: FocusHandle,
}

impl Scout {
    pub(crate) fn update_banner(&self, compact: bool, cx: &mut Context<Self>) -> Option<Div> {
        let ui = &self.backend.updates;
        let item = ui.candidate.as_ref().filter(|_| !ui.dismissed)?;
        let version = item.version.clone();
        let busy = ui.busy();
        let message = match ui.phase {
            Phase::Failed => self.t("updateRetry"),
            _ if busy => self.update_status(),
            #[cfg(target_os = "linux")]
            Phase::AuthorizationRequired => self.update_status(),
            _ => self.t(if cfg!(target_os = "linux") {
                "aptRestartHint"
            } else {
                "updateRestartHint"
            }),
        };
        let mut banner = row(10.)
            .w_full()
            .flex_shrink_0()
            .px(px(15.))
            .py(px(if compact { 8. } else { 11. }))
            .rounded(px(14.))
            .border_1()
            .border_color(rgb(0x465990))
            .bg(rgb(0x222e50))
            .child(icon("bell", 19., ACCENT))
            .child(
                col(3.)
                    .flex_1()
                    .child(
                        title(self.t("updateAvailable").replace("{{version}}", &version))
                            .truncate(),
                    )
                    .child(caption(message, 12., ACCENT, false)),
            );
        if !busy {
            banner = banner.child(
                action("banner-install", self.t("updateNow"), true, true)
                    .debug_selector(|| "banner-install".into())
                    .accessibility_id("banner-install")
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.backend.install_update(&version);
                        cx.notify();
                    })),
            );
        }
        let notes = action("release-notes", self.t("releaseNotes"), false, true)
            .debug_selector(|| "release-notes".into())
            .accessibility_id("release-notes")
            .on_click(cx.listener(|s, _, w, cx| {
                let ui = &s.backend.updates;
                let Some(item) = &ui.candidate else { return };
                s.release_notes = Some(ReleaseNotes {
                    version: item.version.clone(),
                    text: ui
                        .notes(s.ru())
                        .map(str::trim)
                        .filter(|text| !text.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| s.t("releaseNotesEmpty"))
                        .into(),
                    scroll: ScrollHandle::new(),
                    close: cx.focus_handle(),
                });
                s.bar = None;
                cx.on_next_frame(w, |_, _, cx| cx.notify());
                cx.notify();
            }));
        let dismiss = icon_button("dismiss-update", "x", !busy)
            .role(gpui::accesskit::Role::Button)
            .aria_label(self.t("dismissUpdateNotification"))
            .accessibility_id("dismiss-update")
            .debug_selector(|| "dismiss-update".into())
            .when(!busy, |button| {
                button.on_click(cx.listener(|s, _, _, cx| {
                    s.backend.dismiss_update();
                    cx.notify();
                }))
            });
        Some(banner.child(notes).child(dismiss))
    }

    fn close_release_notes(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.release_notes = None;
        self.bar = None;
        w.focus(&self.focus, cx);
        cx.notify();
    }

    pub(crate) fn release_notes_key(&mut self, key: &str, w: &mut Window, cx: &mut Context<Self>) {
        let Some(notes) = &self.release_notes else {
            return;
        };
        let scroll = &notes.scroll;
        let y = scroll.offset().y;
        let end = -scroll.max_offset().y;
        let next = match key {
            "escape" | "enter" | "return" | "space" => return self.close_release_notes(w, cx),
            "up" => y + px(36.),
            "down" => y - px(36.),
            "pageup" => y + scroll.bounds().size.height,
            "pagedown" => y - scroll.bounds().size.height,
            "home" => px(0.),
            "end" => end,
            _ => return,
        };
        scroll.set_offset(point(px(0.), next.clamp(end, px(0.))));
        cx.notify();
    }

    pub(crate) fn release_notes_dialog(
        &self,
        notes: &ReleaseNotes,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if !notes.close.is_focused(w) {
            w.focus(&notes.close, cx);
        }
        let size = w.viewport_size();
        let heading = format!("{} · {}", self.t("releaseNotes"), notes.version);
        let body = div()
            .relative()
            .w_full()
            .child(
                div()
                    .id("release-notes-body")
                    .debug_selector(|| "release-notes-body".into())
                    .max_h(px((f32::from(size.height) - 200.).min(380.)))
                    .overflow_y_scroll()
                    .track_scroll(&notes.scroll)
                    .pr(px(14.))
                    .child(caption(notes.text.clone(), 14., INK, false).line_height(px(21.))),
            )
            .child(scrollbar("release-notes-scroll", &notes.scroll, cx));
        let close = action("close-notes", self.t("close"), true, true)
            .debug_selector(|| "close-notes".into())
            .accessibility_id("close-notes")
            .track_focus(&notes.close)
            .on_click(cx.listener(|s, _, w, cx| s.close_release_notes(w, cx)));
        backdrop()
            .occlude()
            .capture_key_down(cx.listener(|_, e: &KeyDownEvent, w, cx| {
                if e.keystroke.key == "tab" {
                    w.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .child(
                dialog()
                    .w(px((f32::from(size.width) - 48.).min(580.)))
                    .p(px(22.))
                    .gap(px(16.))
                    .child(caption(heading, 18., INK, true).truncate())
                    .child(body)
                    .child(row(0.).justify_end().child(close)),
            )
    }
}
