//! Native launch, activation and tray interactions. OS callbacks can precede
//! the database and the first frame. Never open a URL received through IPC.
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod linux_activation;
#[cfg(target_os = "linux")]
mod linux_notifications;
#[cfg(target_os = "linux")]
use linux as native;
#[cfg(target_os = "linux")]
pub(crate) use linux::run_linux;
#[cfg(windows)]
mod win;
use crate::backend::Backend;
use giveaway_scout_core::AppSettings;
use giveaway_scout_notifications::activation::{self, Activation as Action};
use gpui::{App, Window};
use std::{collections::VecDeque, env, sync::Mutex};
#[cfg(windows)]
use win as native;

static PENDING: Mutex<VecDeque<Action>> = Mutex::new(VecDeque::new());

fn enqueue(action: Action) -> bool {
    let Ok(mut pending) = PENDING.lock() else {
        return false;
    };
    if pending.len() >= 64 {
        return false;
    }
    pending.push_back(action);
    true
}

pub(crate) fn isolated_profile() -> bool {
    env::args_os().skip(1).any(|s| {
        (cfg!(feature = "ui-tests") && s == "--demo")
            || s == "--data-dir"
            || s.to_string_lossy().starts_with("--data-dir=")
    })
}

fn at_login() -> bool {
    env::args_os().skip(1).any(|s| s == "--autostart")
}

pub(crate) fn protocol_action(value: &str) -> Option<Action> {
    let id = activation::request_id(value).ok()?;
    let action = activation::response_action(activation::OPEN_ACTION, &id)?;
    // Reject paths that the URL parser would shorten, userinfo, trailing
    // segments and alternate syntaxes. The installer hands us just one URI.
    let canonical = action_uri(&action);
    value.eq_ignore_ascii_case(&canonical).then_some(action)
}

pub(crate) fn action_uri(action: &Action) -> String {
    match action {
        Action::Show => "giveaway-scout://show".to_owned(),
        Action::Notification(id) => format!("giveaway-scout://notification/{id}"),
    }
}

pub(crate) fn activate_existing() -> bool {
    if isolated_profile() {
        return false;
    }
    native::activate_existing()
}

fn labels(ru: bool) -> [&'static str; 3] {
    if ru {
        ["Открыть", "Проверить сейчас", "Выйти"]
    } else {
        ["Open", "Check now", "Quit"]
    }
}

fn configured_for_tray(settings: &AppSettings) -> bool {
    settings.start_at_login && settings.start_in_tray && settings.initial_sync_mode.is_some()
}

// History arrives asynchronously, including on the very first frame. The first
// successful snapshot establishes the baseline even when the window is hidden.
#[derive(Default)]
struct Unread(Option<u64>);

impl Unread {
    fn observe(&mut self, loaded: bool, count: u64) -> bool {
        loaded
            && self
                .0
                .replace(count)
                .is_some_and(|previous| count > previous)
    }

    fn update(&mut self, backend: &Backend) -> bool {
        self.observe(backend.history_loaded, backend.unread)
    }
}

pub(crate) fn start_hidden(backend: &Backend) -> bool {
    !backend.demo
        && !isolated_profile()
        && backend.settings.initial_sync_mode.is_some()
        && ((at_login() && configured_for_tray(&backend.settings)) || native::notification_launch())
}

#[cfg(target_os = "linux")]
pub(crate) use linux_activation::try_persistent;
#[cfg(windows)]
pub(crate) use win::protocol_registered;

pub(crate) struct Shell(native::Native);
impl Shell {
    pub fn new(window: &Window, backend: &Backend, cx: &App) -> Self {
        Self(native::Native::new(window, backend, cx))
    }

    pub fn hide(&self, window: &Window) -> bool {
        self.0.hide(window)
    }

    #[cfg(windows)]
    pub fn clear_attention(&self) {
        self.0.clear_attention();
    }

    pub fn poll(&mut self, window: &mut Window, backend: &mut Backend) -> bool {
        let show = Self::activate_pending(backend);
        self.0.poll(window, backend, show)
    }

    fn activate_pending(backend: &mut Backend) -> bool {
        let mut show = std::mem::take(&mut backend.show_requested);
        // Release the queue before running database operations or opening a browser.
        let actions = PENDING
            .lock()
            .map(|mut pending| std::mem::take(&mut *pending))
            .unwrap_or_default();
        for action in actions {
            match action {
                Action::Show => show = true,
                Action::Notification(id) => {
                    if let Err(error) = backend.open(&id) {
                        backend.error = Some(error);
                        show = true;
                    }
                }
            }
        }
        show
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use giveaway_scout_core::InitialSyncMode;

    #[test]
    fn an_async_history_load_does_not_flash_old_notifications() {
        let mut unread = Unread::default();
        assert!(!unread.observe(false, 0));
        assert!(!unread.observe(true, 12));
        assert!(!unread.observe(true, 12));
        assert!(unread.observe(true, 13));
        assert!(!unread.observe(true, 0));
        assert!(unread.observe(true, 1));
    }

    #[test]
    fn onboarding_always_remains_accessible() {
        let mut settings = AppSettings {
            start_at_login: true,
            start_in_tray: true,
            initial_sync_mode: None,
            ..AppSettings::defaults_for_epic_country(Some("RU"))
        };
        assert!(!configured_for_tray(&settings));
        settings.initial_sync_mode = Some(InitialSyncMode::Silent);
        assert!(configured_for_tray(&settings));
        settings.start_at_login = false;
        assert!(!configured_for_tray(&settings));
        settings.start_at_login = true;
        settings.start_in_tray = false;
        assert!(!configured_for_tray(&settings));
    }

    #[test]
    fn only_a_single_uuid_or_show_can_cross_the_activation_boundary() {
        let id = "550e8400-e29b-41d4-a716-446655440000";
        let action = Action::Notification(id.into());
        assert_eq!(protocol_action(&action_uri(&action)), Some(action));
        assert_eq!(protocol_action("giveaway-scout://show"), Some(Action::Show));
        for url in [
            "https://example.com",
            "giveaway-scout://show?url=example",
            "giveaway-scout://show/ignored/..",
            "giveaway-scout://@show",
            "giveaway-scout://notification/invalid",
            "giveaway-scout://notification/https://example.com",
            "giveaway-scout://notification//550e8400-e29b-41d4-a716-446655440000",
            "giveaway-scout://notification/550e8400-e29b-41d4-a716-446655440000#more",
        ] {
            assert_eq!(protocol_action(url), None, "{url}");
        }
    }
}
