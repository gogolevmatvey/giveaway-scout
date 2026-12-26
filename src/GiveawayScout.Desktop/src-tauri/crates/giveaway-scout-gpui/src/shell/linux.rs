//! Use the same GPUI entity across Linux window lifetimes. GPUI 0.3's
//! Application::hide is a no-op on Linux. Dropping just the surface also avoids
//! an inaccessible Wayland window when the status notifier watcher disappears.
pub(super) use super::linux_activation::{activate_existing, notification_launch};
use super::{Shell, isolated_profile, labels, start_hidden};
use crate::{Scout, Screen, backend::Backend};
use gpui::{
    App, Bounds, Entity, QuitMode, TitlebarOptions, Window, WindowBounds, WindowHandle,
    WindowOptions, prelude::*, px, size,
};
use ksni::blocking::TrayMethods;
use std::{
    io::Cursor,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

static ONLINE: AtomicBool = AtomicBool::new(false);
static HIDE: AtomicBool = AtomicBool::new(false);
static CHECK: AtomicBool = AtomicBool::new(false);
static QUIT: AtomicBool = AtomicBool::new(false);

#[derive(Copy, Clone, PartialEq, Eq)]
struct Indicator {
    ru: bool,
    unread: bool,
}

impl Indicator {
    fn from_backend(backend: &Backend) -> Self {
        Self {
            ru: backend.settings.language_code.as_deref() == Some("ru"),
            unread: backend.unread > 0,
        }
    }
}

fn pixmap(unread: bool) -> Option<ksni::Icon> {
    let source = include_bytes!("../../assets/icon.png");
    let mut reader = png::Decoder::new(Cursor::new(source)).read_info().ok()?;
    let mut pixels = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut pixels).ok()?;
    if frame.bit_depth != png::BitDepth::Eight || frame.color_type != png::ColorType::Rgba {
        return None;
    }
    let source = image::RgbaImage::from_raw(frame.width, frame.height, pixels)?;
    let icon = image::imageops::resize(&source, 48, 48, image::imageops::FilterType::Triangle);
    let mut data = icon.into_raw();
    for (i, value) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        // StatusNotifierItem expects network-order ARGB.
        value.rotate_right(1);
        let x = (i % 48) as i32 - 36;
        let y = (i / 48) as i32 - 36;
        let distance = x * x + y * y;
        if unread && distance <= 11 * 11 {
            value.copy_from_slice(if distance <= 8 * 8 {
                &[255, 234, 76, 96]
            } else {
                &[255; 4]
            });
        }
    }
    Some(ksni::Icon {
        width: 48,
        height: 48,
        data,
    })
}

impl ksni::Tray for Indicator {
    fn id(&self) -> String {
        "giveaway-scout".into()
    }
    fn title(&self) -> String {
        "Giveaway Scout".into()
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        pixmap(self.unread).into_iter().collect()
    }
    fn attention_icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icon_pixmap()
    }
    fn status(&self) -> ksni::Status {
        if self.unread {
            ksni::Status::NeedsAttention
        } else {
            ksni::Status::Active
        }
    }
    fn activate(&mut self, _: i32, _: i32, _: Option<String>) {
        super::enqueue(super::Action::Show);
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        let [open, check, quit] = labels(self.ru);
        vec![
            StandardItem {
                label: open.into(),
                activate: Box::new(|_, _| {
                    super::enqueue(super::Action::Show);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: check.into(),
                activate: Box::new(|_, _| CHECK.store(true, Ordering::Release)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: quit.into(),
                activate: Box::new(|_, _| QUIT.store(true, Ordering::Release)),
                ..Default::default()
            }
            .into(),
        ]
    }
    fn tray_unavailable(&self, _: ksni::Error) -> bool {
        ONLINE.store(false, Ordering::Release);
        true
    }
    fn tray_available(&self) {
        ONLINE.store(true, Ordering::Release);
    }
}

pub(super) struct Native {
    unread: super::Unread,
}
impl Native {
    pub fn new(_: &Window, backend: &Backend, _: &App) -> Self {
        let mut unread = super::Unread::default();
        unread.update(backend);
        Self { unread }
    }

    pub fn hide(&self, _: &Window) -> bool {
        if !ONLINE.load(Ordering::Acquire) {
            return false;
        }
        HIDE.store(true, Ordering::Release);
        true
    }

    pub fn poll(&mut self, window: &mut Window, backend: &mut Backend, show: bool) -> bool {
        let arrived = self.unread.update(backend);
        if show {
            HIDE.store(false, Ordering::Release);
            window.activate_window();
            window.refresh();
        } else if !backend.demo && arrived && !window.is_window_active() {
            window.request_attention();
        }
        QUIT.load(Ordering::Acquire)
    }
}

enum Surface {
    Startup(Box<Backend>),
    Open(WindowHandle<Scout>),
    Hidden(Entity<Scout>),
}

fn handle_tray(backend: &mut Backend, parked: bool) -> (Indicator, bool, bool) {
    if CHECK.swap(false, Ordering::AcqRel)
        && let Err(error) = backend.check()
    {
        backend.error = Some(error);
        backend.show_requested = true;
    }
    let show = parked && (Shell::activate_pending(backend) || !ONLINE.load(Ordering::Acquire));
    (
        Indicator::from_backend(backend),
        show,
        backend.exit_requested || QUIT.load(Ordering::Acquire),
    )
}

fn start_tray(indicator: Indicator) -> Result<ksni::blocking::Handle<Indicator>, ksni::Error> {
    // A login command can run before the GNOME indicator extension.
    // tray_unavailable prevents hiding until the host actually appears.
    ONLINE.store(true, Ordering::Release);
    indicator
        .assume_sni_available(true)
        .spawn()
        .inspect_err(|_| ONLINE.store(false, Ordering::Release))
}

pub(crate) fn run_linux(cx: &mut App, backend: Backend, screen: String, width: f32, height: f32) {
    cx.set_quit_mode(QuitMode::Explicit);
    let mut indicator = Indicator::from_backend(&backend);
    let tray = if backend.demo || isolated_profile() {
        None
    } else {
        start_tray(indicator)
            .inspect_err(|error| log::warn!("Status notifier unavailable: {error}"))
            .ok()
    };
    let mut open = !start_hidden(&backend);
    let mut surface = Surface::Startup(Box::new(backend));
    let mut bounds =
        WindowBounds::Windowed(Bounds::centered(None, size(px(width), px(height)), cx));
    cx.spawn(async move |cx| {
        loop {
            if tray.as_ref().is_none_or(ksni::blocking::Handle::is_stopped) {
                ONLINE.store(false, Ordering::Release);
            }
            let state = match &mut surface {
                Surface::Startup(backend) => {
                    backend.poll();
                    Some(handle_tray(backend, true))
                }
                Surface::Open(handle) => handle
                    .update(cx, |view, _, _| handle_tray(&mut view.backend, false))
                    .ok(),
                Surface::Hidden(entity) => Some(entity.update(cx, |view, cx| {
                    Scout::poll_backend(view, cx);
                    handle_tray(&mut view.backend, true)
                })),
            };
            let Some((new_state, show, false)) = state else {
                break;
            };
            if let Some(tray) = &tray
                && new_state != indicator
            {
                indicator = new_state;
                if tray.update(|icon| *icon = indicator).is_none() {
                    ONLINE.store(false, Ordering::Release);
                }
            }

            if let Surface::Open(handle) = &surface {
                if HIDE.swap(false, Ordering::AcqRel) && ONLINE.load(Ordering::Acquire) {
                    let Ok(entity) = handle.update(cx, |_, window, cx| {
                        bounds = window.window_bounds();
                        window.remove_window();
                        cx.entity()
                    }) else {
                        break;
                    };
                    surface = Surface::Hidden(entity);
                }
            } else if open || show {
                open = false;
                let options = WindowOptions {
                    window_bounds: Some(bounds),
                    window_min_size: Some(size(px(760.), px(600.))),
                    app_id: Some("com.giveawayscout.desktop".to_owned()),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Giveaway Scout".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                };
                let initial_screen = screen.clone();
                let result = cx
                    .open_window(options, move |window, cx| {
                        window.set_window_title("Giveaway Scout");
                        match surface {
                            Surface::Startup(backend) => {
                                cx.new(|cx| Scout::new(*backend, &initial_screen, window, cx))
                            }
                            Surface::Hidden(entity) => {
                                entity.update(cx, |v, cx| {
                                    v.shell.0.unread.update(&v.backend);
                                    if v.screen == Screen::Home {
                                        v.draft = v.backend.settings.clone();
                                    }
                                    window.focus(&v.focus, cx);
                                    Scout::bind_window(window, cx);
                                    cx.notify();
                                });
                                entity
                            }
                            Surface::Open(_) => {
                                unreachable!("only a closed surface can be restored")
                            }
                        }
                    })
                    .await;
                match result {
                    Ok(handle) => surface = Surface::Open(handle),
                    Err(error) => {
                        rfd::MessageDialog::new()
                            .set_title("Giveaway Scout")
                            .set_description(error.to_string())
                            .set_level(rfd::MessageLevel::Error)
                            .show();
                        break;
                    }
                }
            }
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
        }
        if let Some(tray) = tray {
            let _ = tray.shutdown();
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unread_badge_is_opaque_and_does_not_change_base_icon() {
        let normal = pixmap(false).unwrap();
        let unread = pixmap(true).unwrap();
        let start = (36 * 48 + 36) * 4;
        assert_eq!(&unread.data[start..start + 4], &[255, 234, 76, 96]);
        assert_ne!(unread.data, normal.data);
        assert_eq!(normal.data, pixmap(false).unwrap().data);
    }

    #[test]
    #[ignore = "run scripts/check-linux-activation.py on a private D-Bus session"]
    fn dbus_indicator_fixture() {
        let original = std::env::var("GIVEAWAY_SCOUT_ORIGINAL_BUS").unwrap();
        assert_ne!(std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap(), original);
        let signal =
            std::path::PathBuf::from(std::env::var_os("GIVEAWAY_SCOUT_ACTIVATION_LOG").unwrap())
                .with_file_name("tray");
        let mut backend = Backend::demo_profile(false, false);
        let tray = start_tray(Indicator::from_backend(&backend)).unwrap();
        let wait_for = |ready: &dyn Fn() -> bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !ready() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "tray fixture timed out"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        assert!(!ONLINE.load(Ordering::Acquire));
        assert!(handle_tray(&mut backend, true).1);
        std::fs::write(&signal, "offline").unwrap();
        wait_for(&|| ONLINE.load(Ordering::Acquire));
        assert!(!handle_tray(&mut backend, true).1);
        std::fs::write(&signal, "online").unwrap();
        wait_for(&|| !super::super::PENDING.lock().unwrap().is_empty());
        assert!(ONLINE.load(Ordering::Acquire));
        assert!(handle_tray(&mut backend, true).1);
        assert!(!handle_tray(&mut backend, true).1);
        std::fs::write(signal, "activated").unwrap();
        wait_for(&|| !ONLINE.load(Ordering::Acquire));
        assert!(handle_tray(&mut backend, true).1);
        let _ = tray.shutdown();
    }
}
