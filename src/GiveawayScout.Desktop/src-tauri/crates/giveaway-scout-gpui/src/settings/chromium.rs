//! Ubuntu installs Chromium only after a separate choice. Until then an
//! attempted source switch changes neither the draft nor the saved profile.
use super::*;
use GiveawaySource::{EpicGamesStore, Fanatical};

#[derive(Clone, Copy)]
pub(crate) enum ChromiumAction {
    Setup(InitialSyncMode),
    Enable(GiveawaySource),
    Install,
}

pub(crate) struct Prompt {
    action: ChromiumAction,
    busy: bool,
    error: Option<&'static str>,
    buttons: [FocusHandle; 2],
}

impl Scout {
    pub(crate) fn offer_chromium(
        &mut self,
        action: ChromiumAction,
        cx: &mut Context<Self>,
    ) -> bool {
        match action {
            ChromiumAction::Setup(_)
                if !self.draft.allows_source(Fanatical)
                    && !self.draft.allows_source(EpicGamesStore) =>
            {
                return false;
            }
            ChromiumAction::Enable(src) if !matches!(src, Fanatical | EpicGamesStore) => {
                return false;
            }
            _ => {}
        }
        self.backend.refresh_browser();
        if self.backend.browser {
            return false;
        }
        self.bar = None;
        self.prefs.chromium = Some(Prompt {
            action,
            busy: false,
            error: None,
            buttons: [cx.focus_handle(), cx.focus_handle()],
        });
        cx.notify();
        true
    }

    pub(crate) fn cancel_chromium(&mut self, cx: &mut Context<Self>) {
        if self.prefs.chromium.as_ref().is_some_and(|p| !p.busy) {
            self.prefs.chromium = None;
            cx.notify();
        }
    }

    fn finish_chromium(&mut self, installed: bool, cx: &mut Context<Self>) {
        let Some(prompt) = self.prefs.chromium.take() else {
            return;
        };
        match prompt.action {
            ChromiumAction::Setup(mode) => self.complete_setup(mode, cx),
            ChromiumAction::Enable(Fanatical) if !installed => {}
            ChromiumAction::Enable(src) if self.screen == Screen::Home => {
                self.apply_home_source(src, true, cx);
            }
            ChromiumAction::Enable(Fanatical) => self.draft.fanatical_enabled = true,
            ChromiumAction::Enable(EpicGamesStore) => self.draft.epic_games_store_enabled = true,
            _ => {}
        }
        cx.notify();
    }

    fn install_chromium(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.prefs.chromium.as_mut().filter(|p| !p.busy) else {
            return;
        };
        if self.backend.demo {
            self.backend.browser = true;
            self.finish_chromium(true, cx);
            return;
        }
        let Some(task) = self.backend.install_chromium() else {
            prompt.error = Some("chromiumFailed");
            cx.notify();
            return;
        };
        prompt.busy = true;
        prompt.error = None;
        cx.notify();
        cx.spawn_in(w, async move |view, cx| {
            let result = task.await.unwrap_or(Err("chromiumFailed"));
            let _ = view.update_in(cx, |s, _, cx| {
                s.backend.refresh_browser();
                if s.backend.browser {
                    s.finish_chromium(true, cx);
                } else if let Some(prompt) = s.prefs.chromium.as_mut() {
                    prompt.busy = false;
                    prompt.error = Some(result.err().unwrap_or("chromiumFailed"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn chromium_prompt(&self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let prompt = self
            .prefs
            .chromium
            .as_ref()
            .expect("active Chromium prompt");
        let can_skip = matches!(
            prompt.action,
            ChromiumAction::Setup(_) | ChromiumAction::Enable(EpicGamesStore)
        );
        if !prompt.buttons.iter().any(|button| button.is_focused(w)) {
            w.focus(&prompt.buttons[0], cx);
        }
        let mut content = dialog()
            .w(px((f32::from(w.viewport_size().width) - 32.).min(480.)))
            .p(px(22.))
            .gap(px(14.))
            .child(caption(self.t("chromiumTitle"), 18., INK, true))
            .child(caption(self.t("chromiumPurpose"), 13., INK, false))
            .child(hint(self.t("chromiumPermission")));
        if let Some(error) = prompt.error {
            content = content.child(caption(self.t(error), 13., ERROR, false));
        }
        let back = if can_skip { "chromiumSkip" } else { "cancel" };
        let install = if prompt.busy {
            "chromiumBusy"
        } else {
            "chromiumInstall"
        };
        let buttons = row(9.)
            .flex_wrap()
            .justify_end()
            .child(
                action("chromium-back", self.t(back), false, !prompt.busy)
                    .debug_selector(|| "chromium-back".into())
                    .track_focus(&prompt.buttons[0])
                    .when(!prompt.busy, |btn| {
                        btn.on_click(cx.listener(|s, _, _, cx| s.finish_chromium(false, cx)))
                    }),
            )
            .child(
                action("chromium-install", self.t(install), true, !prompt.busy)
                    .debug_selector(|| "chromium-install".into())
                    .track_focus(&prompt.buttons[1])
                    .when(!prompt.busy, |btn| {
                        btn.on_click(cx.listener(|s, _, w, cx| s.install_chromium(w, cx)))
                    }),
            );
        backdrop()
            .occlude()
            .capture_key_down(cx.listener(|s, ev: &KeyDownEvent, w, cx| {
                if ev.keystroke.key == "tab"
                    && let Some(prompt) = &s.prefs.chromium
                {
                    w.prevent_default();
                    cx.stop_propagation();
                    let index = usize::from(prompt.buttons[0].is_focused(w));
                    w.focus(&prompt.buttons[index], cx);
                }
            }))
            .child(content.child(buttons))
    }
}
