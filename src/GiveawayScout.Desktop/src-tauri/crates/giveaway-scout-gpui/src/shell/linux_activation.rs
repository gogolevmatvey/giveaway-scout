//! Keep Gio's Application and callbacks on their own GLib main context. Only
//! a thread-safe bus connection crosses into the monitoring worker.
use super::{enqueue, linux_notifications, protocol_action};
use gio::prelude::*;
use giveaway_scout_notifications::{NotificationRequest, activation::Activation};
use std::{
    ffi::OsStr,
    rc::Rc,
    sync::{OnceLock, mpsc},
    time::Duration,
};

pub(crate) const SERVICE_ARGUMENT: &str = "--notification-service";
const OPEN_ACTION: &str = "open-notification";
const APP_ID: &str = "com.giveawayscout.desktop";
static CONNECTION: OnceLock<gio::DBusConnection> = OnceLock::new();

pub(crate) fn try_persistent(request: &NotificationRequest, url: &str) -> Result<bool, String> {
    let Some(connection) = CONNECTION.get() else {
        return Ok(false);
    };
    linux_notifications::try_show(connection, APP_ID, request, url)
}

pub(super) fn notification_launch() -> bool {
    is_service_launch(std::env::args_os())
        || matches!(requested_action(), Some(Activation::Notification(_)))
}

fn requested_action() -> Option<Activation> {
    let mut args = std::env::args_os().skip(1);
    let value = args.next()?;
    if args.next().is_some() {
        return None;
    }
    protocol_action(value.to_str()?)
}

pub(super) fn activate_existing() -> bool {
    let (ready, result) = mpsc::sync_channel(1);
    let launched = std::thread::Builder::new()
        .name("scout-session-bus".into())
        .spawn(move || {
            let context = glib::MainContext::new();
            let _ = context.with_thread_default(|| {
                let id = if crate::development() {
                    "com.giveawayscout.desktop.dev"
                } else {
                    APP_ID
                };
                let Ok(application) = register_actions(id, |action| {
                    if !enqueue(action) {
                        log::warn!("Too many pending activation requests");
                    }
                }) else {
                    return;
                };
                let Some(connection) = application.dbus_connection() else {
                    return;
                };
                let action = requested_action();
                if application.is_remote() {
                    if let Some(Activation::Notification(id)) = action {
                        application.activate_action(OPEN_ACTION, Some(&id.to_variant()));
                    } else if !super::at_login() {
                        application.activate();
                    }
                    let _ = ready.send(connection.flush_sync(None::<&gio::Cancellable>).is_ok());
                    return;
                }
                if linux_notifications::installed_registration_available(id) {
                    let _ = CONNECTION.set(connection);
                }
                if let Some(action) = action {
                    enqueue(action);
                }
                let _ = ready.send(false);
                glib::MainLoop::new(Some(&context), false).run();
                drop(application);
            });
        });
    launched.is_ok() && result.recv_timeout(Duration::from_secs(8)).unwrap_or(false)
}
pub(crate) fn is_service_launch<I, S>(arguments: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    arguments
        .into_iter()
        .any(|value| value.as_ref() == SERVICE_ARGUMENT)
}

fn notification_id(value: &str) -> Option<String> {
    // No URL, path or shell command can cross this entry point.
    uuid::Uuid::parse_str(value).ok().map(|id| id.to_string())
}

fn register_actions(
    application_id: &str,
    on_activation: impl Fn(Activation) + 'static,
) -> Result<gio::Application, String> {
    if !gio::Application::id_is_valid(application_id) {
        return Err("invalid D-Bus application ID".to_owned());
    }
    let application = gio::Application::new(Some(application_id), gio::ApplicationFlags::empty());
    let callback = Rc::new(on_activation);
    let show = Rc::clone(&callback);
    application.connect_activate(move |_| show(Activation::Show));
    let show = Rc::clone(&callback);
    let show_action = gio::SimpleAction::new("show", None);
    show_action.connect_activate(move |_, _| show(Activation::Show));
    application.add_action(&show_action);

    let open = gio::SimpleAction::new(OPEN_ACTION, Some(glib::VariantTy::STRING));
    open.connect_activate(move |_, parameter| {
        if let Some(id) = parameter
            .and_then(glib::Variant::str)
            .and_then(notification_id)
        {
            callback(Activation::Notification(id));
        } else {
            log::warn!("ignored invalid notification UUID from D-Bus activation");
        }
    });
    application.add_action(&open);
    // Register actions before acquiring the bus name so queued calls cannot race setup.
    application
        .register(None::<&gio::Cancellable>)
        .map_err(|error| error.to_string())?;
    Ok(application)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_launch_requires_the_exact_argument() {
        assert!(is_service_launch(["giveaway-scout", SERVICE_ARGUMENT]));
        assert!(!is_service_launch(["giveaway-scout", "--autostart"]));
        assert!(!is_service_launch(["--notification-service=other"]));
    }

    #[test]
    fn notification_activation_accepts_uuid_but_not_external_input() {
        assert_eq!(
            notification_id("550E8400-E29B-41D4-A716-446655440000").as_deref(),
            Some("550e8400-e29b-41d4-a716-446655440000")
        );
        for value in [
            "",
            "https://example.org",
            "file:///tmp/test",
            "giveaway-scout://show",
            "../settings.json",
            "id; command",
            "550e8400-e29b-41d4-a716-446655440000?url=other",
        ] {
            assert!(notification_id(value).is_none(), "{value}");
        }
    }

    #[test]
    #[ignore = "run scripts/check-linux-activation.py on a private D-Bus session"]
    fn dbus_activation_fixture() {
        use std::{cell::Cell, io::Write};
        let original =
            std::env::var("GIVEAWAY_SCOUT_ORIGINAL_BUS").expect("use the private-bus script");
        assert_ne!(std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap(), original);
        let log_path =
            std::env::var("GIVEAWAY_SCOUT_ACTIVATION_LOG").expect("missing isolated test log");
        let append = move |line: &str| {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)
                .unwrap();
            writeln!(file, "{line}").unwrap();
        };
        let write = Rc::new(append);
        let count = Rc::new(Cell::new(0));
        let main_loop = glib::MainLoop::new(None, false);
        let callback_loop = main_loop.clone();
        let callback_count = Rc::clone(&count);
        let callback_write = Rc::clone(&write);
        let application =
            register_actions("com.giveawayscout.desktop.activationtest", move |action| {
                match action {
                    Activation::Show => callback_write("show"),
                    Activation::Notification(id) => callback_write(&format!("notification:{id}")),
                }
                callback_count.set(callback_count.get() + 1);
                if callback_count.get() == 3 {
                    let exit_loop = callback_loop.clone();
                    glib::timeout_add_local_once(
                        std::time::Duration::from_millis(100),
                        move || exit_loop.quit(),
                    );
                }
            })
            .unwrap();
        write(&format!("ready:{}", std::process::id()));
        let watchdog_loop = main_loop.clone();
        let watchdog = glib::timeout_add_seconds_local_once(15, move || watchdog_loop.quit());
        main_loop.run();
        if count.get() == 3 {
            watchdog.remove();
        }
        assert_eq!(count.get(), 3, "activation fixture timed out");
        drop(application);
    }
}
