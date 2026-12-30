//! Windows integration for the installed and portable executable. Demo windows never
//! join an existing session, install a tray icon, or write a login command.
use super::{Action, at_login, enqueue, isolated_profile, labels, start_hidden};
use crate::backend::Backend;
use gpui::{App, ForegroundExecutor, Task, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{cell::Cell, env};
use tray_icon::{
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem},
};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HINSTANCE, HWND, LPARAM, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            FLASHW_STOP, FLASHW_TRAY, FLASHWINFO, FlashWindowEx, GetSystemMetrics, ICON_BIG,
            ICON_SMALL, IMAGE_ICON, IsIconic, IsWindowVisible, LR_SHARED, LoadImageW, SM_CXICON,
            SM_CXSMICON, SM_CYICON, SM_CYSMICON, SW_HIDE, SW_RESTORE, SW_SHOW, SendMessageW,
            SetForegroundWindow, ShowWindow, WM_SETICON,
        },
    },
    core::{PCWSTR, w},
};

const ICON_ID: u16 = 1;

fn caption_icons(window: &Window) -> Option<HWND> {
    let RawWindowHandle::Win32(native) = HasWindowHandle::window_handle(window).ok()?.as_raw()
    else {
        return None;
    };
    let hwnd = HWND(native.hwnd.get() as *mut std::ffi::c_void);
    // The executable owns the shared icons. The GPUI window owns hwnd and
    // remains alive until the root view (and this shell) is released.
    unsafe {
        // Scout uses a dark caption even when Windows is set to light mode.
        use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            std::ptr::addr_of!(dark).cast(),
            std::mem::size_of_val(&dark) as u32,
        );
        if let Ok(module) = GetModuleHandleW(None) {
            for (kind, width, height) in [
                (ICON_SMALL, SM_CXSMICON, SM_CYSMICON),
                (ICON_BIG, SM_CXICON, SM_CYICON),
            ] {
                let icon = LoadImageW(
                    Some(HINSTANCE(module.0)),
                    PCWSTR(ICON_ID as *const u16),
                    IMAGE_ICON,
                    GetSystemMetrics(width),
                    GetSystemMetrics(height),
                    LR_SHARED,
                );
                if let Ok(icon) = icon {
                    let _ = SendMessageW(
                        hwnd,
                        WM_SETICON,
                        Some(WPARAM(kind as usize)),
                        Some(LPARAM(icon.0 as isize)),
                    );
                }
            }
        }
    }
    Some(hwnd)
}

struct Tray {
    icon: TrayIcon,
    open: MenuItem,
    check: MenuItem,
    quit: MenuItem,
    ru: bool,
}

impl Tray {
    fn new(ru: bool) -> anyhow::Result<Self> {
        let [open, check, quit] = labels(ru).map(|name| MenuItem::new(name, true, None));
        let menu = Menu::with_items(&[&open, &check, &quit])?;
        let icon = TrayIconBuilder::new()
            .with_tooltip("Giveaway Scout")
            .with_icon(Icon::from_resource(ICON_ID, None)?)
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()?;
        Ok(Self {
            icon,
            open,
            check,
            quit,
            ru,
        })
    }

    fn set_language(&mut self, ru: bool) {
        if self.ru != ru {
            self.ru = ru;
            let [open, check, quit] = labels(ru);
            self.open.set_text(open);
            self.check.set_text(check);
            self.quit.set_text(quit);
        }
    }
}

// A single request for the entire time Scout is waiting for attention.
// In particular, another delivery must not restart Explorer's animation.
#[derive(Default)]
struct TaskbarAttention(Cell<bool>);

impl TaskbarAttention {
    fn transition(&self, eligible: bool, arrived: bool) -> Option<bool> {
        let next = eligible && (arrived || self.0.get());
        (self.0.replace(next) != next).then_some(next)
    }

    fn update(&self, hwnd: HWND, eligible: bool, arrived: bool) {
        let Some(highlight) = self.transition(eligible, arrived) else {
            return;
        };
        let info = FLASHWINFO {
            cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
            hwnd,
            dwFlags: if highlight { FLASHW_TRAY } else { FLASHW_STOP },
            uCount: u32::from(highlight),
            dwTimeout: 0,
        };
        unsafe {
            let _ = FlashWindowEx(&info);
        }
    }
}

pub(super) struct Native {
    hwnd: Option<HWND>,
    executor: ForegroundExecutor,
    restore_task: Option<Task<()>>,
    tray: Option<Tray>,
    placement_pending: bool,
    unread: super::Unread,
    attention: TaskbarAttention,
}

impl Native {
    pub fn new(window: &Window, backend: &Backend, cx: &App) -> Self {
        let hwnd = caption_icons(window);
        let settings = &backend.settings;
        let tray = if !backend.demo && !isolated_profile() && hwnd.is_some() {
            Tray::new(settings.language_code.as_deref() == Some("ru"))
                .map_err(|error| log::warn!("Notification area: {error}"))
                .ok()
        } else {
            None
        };
        let mut unread = super::Unread::default();
        unread.update(backend);
        Self {
            hwnd,
            executor: cx.foreground_executor().clone(),
            restore_task: None,
            tray,
            placement_pending: start_hidden(backend),
            unread,
            attention: TaskbarAttention::default(),
        }
    }

    pub fn clear_attention(&self) {
        if let Some(hwnd) = self.hwnd {
            self.attention.update(hwnd, false, false);
        }
    }

    /// Never leave an invisible process without an accessible tray menu.
    pub fn hide(&self, _window: &Window) -> bool {
        let (Some(hwnd), Some(_)) = (self.hwnd, &self.tray) else {
            return false;
        };
        self.clear_attention();
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
            !IsWindowVisible(hwnd).as_bool()
        }
    }

    /// Drain native events from GPUI's main thread. A true result requests quit.
    pub fn poll(&mut self, window: &mut Window, backend: &mut Backend, mut show: bool) -> bool {
        if let Some(tray) = &mut self.tray {
            tray.set_language(backend.settings.language_code.as_deref() == Some("ru"));
            while let Ok(event) = TrayIconEvent::receiver().try_recv() {
                if event.id() == tray.icon.id()
                    && matches!(
                        event,
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        }
                    )
                {
                    show = true;
                }
            }
            while let Ok(event) = MenuEvent::receiver().try_recv() {
                if event.id() == tray.quit.id() {
                    return true;
                }
                if event.id() == tray.open.id() {
                    show = true;
                } else if event.id() == tray.check.id() {
                    if let Err(error) = backend.check() {
                        backend.error = Some(error);
                        show = true;
                    }
                    window.refresh();
                }
            }
        }
        show |= self.placement_pending && self.tray.is_none();
        if show {
            if std::mem::take(&mut self.placement_pending) {
                // GPUI defers native window placement until its first activation.
                window.activate_window();
            } else if let Some(hwnd) = self.hwnd {
                // Showing a window synchronously dispatches WM_ACTIVATE and
                // WM_SHOWWINDOW. Leave the current GPUI view update first.
                // Holding the task here cancels queued work if the shell drops.
                self.restore_task = Some(self.executor.spawn(async move {
                    unsafe {
                        let cmd = if IsIconic(hwnd).as_bool() {
                            SW_RESTORE
                        } else {
                            SW_SHOW
                        };
                        let _ = ShowWindow(hwnd, cmd);
                        let _ = SetForegroundWindow(hwnd);
                    }
                }));
            }
            window.refresh();
        }
        let arrived = self.unread.update(backend);
        if let Some(hwnd) = self.hwnd {
            let enabled = !backend.demo;
            #[cfg(feature = "ui-tests")]
            let enabled = enabled || backend.taskbar_step.is_some();
            let eligible = enabled
                && !show
                && !window.is_window_active()
                && backend.unread > 0
                && unsafe { IsWindowVisible(hwnd).as_bool() };
            self.attention.update(hwnd, eligible, arrived);
        }
        false
    }
}

use std::{
    ffi::OsString,
    io,
    os::windows::{ffi::OsStringExt, io::AsRawHandle},
    path::{Path, PathBuf},
    sync::{OnceLock, mpsc},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions},
    time::timeout,
};
use windows::Win32::{
    Foundation::ERROR_PIPE_BUSY,
    System::{
        Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId},
        Threading::{
            OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
    },
    UI::Shell::SetCurrentProcessExplicitAppUserModelID,
};
use windows::core::PWSTR;

const IO_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_MESSAGE: usize = 96;
static COLD_NOTIFICATION: OnceLock<bool> = OnceLock::new();

pub(super) fn notification_launch() -> bool {
    COLD_NOTIFICATION.get().copied().unwrap_or_default()
}

pub(crate) fn protocol_registered() -> bool {
    if crate::development() || isolated_profile() {
        return false;
    }
    let Ok(exe) = env::current_exe() else {
        return false;
    };
    giveaway_scout_platform::is_current_installation(&exe)
        && windows_registry::CLASSES_ROOT
            .open(r"giveaway-scout\shell\open\command")
            .ok()
            .and_then(|key| key.get_string("").ok())
            .is_some_and(|command| protocol_matches(&exe, &command))
}

fn protocol_matches(exe: &Path, command: &str) -> bool {
    let Some((registered, arguments)) = command
        .trim()
        .strip_prefix('"')
        .and_then(|s| s.split_once('"'))
    else {
        return false;
    };
    arguments.trim() == "\"%1\""
        && giveaway_scout_platform::same_executable(exe, Path::new(registered))
}

fn pipe_name() -> String {
    // Named pipes are global on Windows. Do not mix users, profiles or sessions.
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut key = DefaultHasher::new();
    env::var_os("LOCALAPPDATA").hash(&mut key);
    env::var_os("SESSIONNAME").hash(&mut key);
    crate::development().hash(&mut key);
    format!(r"\\.\pipe\com.giveawayscout.desktop.{:016x}", key.finish())
}

fn same_process_image(pipe: &impl AsRawHandle, client: bool) -> bool {
    let mut pid = 0;
    let mut name = vec![0u16; 32768];
    let mut len = name.len() as u32;
    // The pipe outlives the borrowed handle. The process handle is owned
    // locally and is closed on both success and failure.
    unsafe {
        let handle = HANDLE(pipe.as_raw_handle());
        let peer = if client {
            GetNamedPipeClientProcessId(handle, &mut pid)
        } else {
            GetNamedPipeServerProcessId(handle, &mut pid)
        };
        if peer.is_err() {
            return false;
        }
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_FORMAT(0),
            PWSTR(name.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        if result.is_err() {
            return false;
        }
    }
    let path = PathBuf::from(OsString::from_wide(&name[..len as usize]));
    env::current_exe().is_ok_and(|exe| giveaway_scout_platform::same_executable(&exe, &path))
}

async fn forward(name: &str, action: Option<Action>) -> io::Result<bool> {
    let mut pipe = loop {
        match ClientOptions::new().open(name) {
            Ok(pipe) => break pipe,
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) => {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Err(error) => return Err(error),
        }
    };
    if !same_process_image(&pipe, false) {
        return Ok(false);
    }
    // A second automatic login must not bring a hidden app to the front.
    let payload = action.as_ref().map(super::action_uri).unwrap_or_default();
    pipe.write_u8(payload.len() as u8).await?;
    pipe.write_all(payload.as_bytes()).await?;
    let accepted = pipe.read_u8().await? == 1;
    pipe.write_u8(1).await?;
    Ok(accepted)
}

async fn receive(pipe: &mut NamedPipeServer) -> io::Result<()> {
    if !same_process_image(pipe, true) {
        return Ok(());
    }
    let len = pipe.read_u8().await? as usize;
    if len > MAX_MESSAGE {
        return Ok(());
    }
    let mut buffer = [0; MAX_MESSAGE];
    pipe.read_exact(&mut buffer[..len]).await?;
    let accepted = len == 0
        || std::str::from_utf8(&buffer[..len])
            .ok()
            .and_then(super::protocol_action)
            .is_some_and(|action| {
                (matches!(action, Action::Show) || protocol_registered()) && enqueue(action)
            });
    pipe.write_u8(u8::from(accepted)).await?;
    // DisconnectNamedPipe discards unread data. Wait for the caller to consume the ACK.
    let _ = pipe.read_u8().await?;
    Ok(())
}

pub(super) fn activate_existing() -> bool {
    if !crate::development() {
        // Set the installed identity before creating any top-level window.
        unsafe {
            let _ = SetCurrentProcessExplicitAppUserModelID(w!("com.giveawayscout.desktop"));
        }
    }
    let mut args = env::args_os().skip(1);
    let supplied = args
        .next()
        .and_then(|arg| arg.to_str().and_then(super::protocol_action))
        .filter(|_| args.next().is_none() && protocol_registered());
    let _ = COLD_NOTIFICATION.set(matches!(supplied, Some(Action::Notification(_))));
    let remote = supplied.clone();
    let (ready, result) = mpsc::sync_channel(1);
    let login = at_login();
    // Bind before opening SQLite. A second launcher can queue its UUID while
    // profile recovery and the first frame are still in progress.
    let spawned = std::thread::Builder::new()
        .name("scout-activation".into())
        .spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            runtime.block_on(async move {
                let name = pipe_name();
                let server = ServerOptions::new()
                    .first_pipe_instance(true)
                    .max_instances(1)
                    .reject_remote_clients(true)
                    .in_buffer_size(256)
                    .out_buffer_size(256)
                    .create(&name);
                let mut pipe = match server {
                    Ok(pipe) => pipe,
                    Err(_) => {
                        let action = remote.or_else(|| (!login).then_some(Action::Show));
                        let sent = matches!(
                            timeout(IO_TIMEOUT, forward(&name, action)).await,
                            Ok(Ok(true))
                        );
                        let _ = ready.send(sent);
                        return;
                    }
                };
                let _ = ready.send(false);
                loop {
                    match pipe.connect().await {
                        Ok(()) => {
                            let _ = timeout(IO_TIMEOUT, receive(&mut pipe)).await;
                        }
                        Err(error) => {
                            log::warn!("Failed to accept activation: {error}");
                            tokio::time::sleep(Duration::from_millis(250)).await;
                        }
                    }
                    let _ = pipe.disconnect();
                }
            });
        });
    let forwarded = spawned.is_ok()
        && result
            .recv_timeout(IO_TIMEOUT + Duration::from_secs(1))
            .unwrap_or(false);
    // Keep a valid cold notification even when IPC is unavailable. The
    // process must still acquire the exclusive profile lock before opening it.
    if !forwarded && let Some(action) = supplied {
        enqueue(action);
    }
    forwarded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taskbar_highlights_only_once_until_acknowledged() {
        let attention = TaskbarAttention::default();
        assert_eq!(attention.transition(true, false), None);
        assert_eq!(attention.transition(true, true), Some(true));
        assert_eq!(attention.transition(true, false), None);
        assert_eq!(attention.transition(true, true), None);
        assert_eq!(attention.transition(false, false), Some(false));
        assert_eq!(attention.transition(false, false), None);
        assert_eq!(attention.transition(true, false), None);
        assert_eq!(attention.transition(true, true), Some(true));
    }

    #[test]
    fn active_or_hidden_window_consumes_new_arrivals_without_deferred_highlight() {
        let attention = TaskbarAttention::default();
        assert_eq!(attention.transition(false, true), None);
        assert_eq!(attention.transition(true, false), None);
        assert_eq!(attention.transition(true, true), Some(true));
        assert_eq!(attention.transition(false, true), Some(false));
        assert_eq!(attention.transition(true, false), None);
    }

    #[tokio::test]
    async fn warm_launch_acknowledges_show_but_another_autostart_stays_hidden() {
        let name = format!(r"\\.\pipe\com.giveawayscout.test.{}", std::process::id());
        let mut server = ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .create(&name)
            .unwrap();
        let exchange = async {
            for action in [None, Some(Action::Show)] {
                let accepted = async {
                    server.connect().await.unwrap();
                    receive(&mut server).await.unwrap();
                    server.disconnect().unwrap();
                };
                let (_, response) = tokio::join!(accepted, forward(&name, action.clone()));
                assert!(response.unwrap());
                let mut queue = super::super::PENDING.lock().unwrap();
                assert_eq!(queue.pop_front(), action);
                assert!(queue.is_empty());
            }
        };
        timeout(Duration::from_secs(5), exchange)
            .await
            .expect("activation IPC stalled");
    }

    #[test]
    fn only_the_current_installers_exact_protocol_command_is_accepted() {
        let exe = env::current_exe().unwrap();
        assert!(protocol_matches(
            &exe,
            &format!("\"{}\" \"%1\"", exe.display())
        ));
        assert!(!protocol_matches(
            &exe,
            &format!("\"{}\" %1", exe.display())
        ));
        assert!(!protocol_matches(
            &exe,
            &format!("\"{}\" \"%1\" --extra", exe.display())
        ));
        assert!(!protocol_matches(&exe, "\"other.exe\" \"%1\""));
    }
}
