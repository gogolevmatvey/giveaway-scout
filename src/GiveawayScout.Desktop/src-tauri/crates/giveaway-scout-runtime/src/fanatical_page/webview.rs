//! Ephemeral WebView2 host. Nothing from this browser is registered with Tauri.
use std::{
    path::Path,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

use tokio::sync::{Semaphore, oneshot};
use webview2_com::{
    BasicAuthenticationRequestedEventHandler, BrowserProcessExitedEventHandler,
    ClientCertificateRequestedEventHandler, CoreWebView2EnvironmentOptions,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    DownloadStartingEventHandler, ExecuteScriptCompletedHandler,
    LaunchingExternalUriSchemeEventHandler, Microsoft::Web::WebView2::Win32::*,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler,
    PermissionRequestedEventHandler, take_pwstr,
};
use windows::{
    Win32::{
        Foundation::{E_ABORT, E_FAIL, HWND, RECT, WAIT_FAILED},
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, DispatchMessageW, MSG, MWMO_INPUTAVAILABLE,
            MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_ALLINPUT, TranslateMessage,
            WM_QUIT, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
        },
    },
    core::{Error, HSTRING, Interface, PCWSTR, PWSTR, Result, w},
};

const TIMEOUT: Duration = Duration::from_secs(15);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
static BROWSER: Semaphore = Semaphore::const_new(1);

pub(super) async fn read(url: String, script: String) -> Option<String> {
    let (page, timeout) = if url.ends_with("/all-games") {
        ("catalogue", Duration::from_secs(22))
    } else {
        ("product", TIMEOUT)
    };
    let Ok(Ok(permit)) = tokio::time::timeout(TIMEOUT, BROWSER.acquire()).await else {
        log::debug!("Fanatical page unavailable: page={page} stage=browser-queue");
        return None;
    };
    let started = Instant::now();
    let deadline = started + timeout;
    let (tx, rx) = oneshot::channel();
    std::thread::Builder::new()
        .name("fanatical-webview".into())
        .spawn(move || {
            // Keep the permit until the worker has closed the browser even if
            // the caller cancels an in-flight check or clears its profile.
            let _permit = permit;
            // E_ABORT covers several unrelated failures. Identify the operation
            // without logging the requested URL, profile path or page contents.
            let mut stage = "preflight";
            let result = run(&url, &script, deadline, &tx, &mut stage);
            if let Err(error) = &result {
                log::debug!(
                    "Fanatical page unavailable: {} page={page} stage={stage} elapsed_ms={}",
                    error.code(),
                    started.elapsed().as_millis()
                );
            }
            let _ = tx.send(result.ok());
        })
        .inspect_err(|_| log::debug!("Fanatical page unavailable: page={page} stage=worker-start"))
        .ok()?;
    tokio::time::timeout_at((deadline + CLOSE_TIMEOUT).into(), rx)
        .await
        .ok()?
        .ok()?
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: created only after successful CoInitializeEx on this thread.
        unsafe { CoUninitialize() };
    }
}

struct HiddenParent(HWND);
impl Drop for HiddenParent {
    fn drop(&mut self) {
        // SAFETY: exclusively owned by the STA that created the HWND.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

fn run(
    url: &str,
    script: &str,
    deadline: Instant,
    tx: &oneshot::Sender<Option<String>>,
    stage: &mut &'static str,
) -> Result<String> {
    if tx.is_closed() || Instant::now() >= deadline {
        return Err(E_ABORT.into());
    }
    *stage = "profile-isolation";
    if std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_some() {
        return Err(E_ABORT.into());
    }
    let folder = tempfile::Builder::new()
        .prefix("giveaway-scout-fanatical-")
        .tempdir()
        .map_err(|_| Error::from(E_FAIL))?;
    // SAFETY: a dedicated thread owns every COM object, HWND and callback.
    // The STATIC parent has no WS_VISIBLE flag and is never shown or focused.
    unsafe {
        *stage = "host-window";
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let _apartment = Apartment;
        let parent = HiddenParent(CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            w!("STATIC"),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            1200,
            860,
            None,
            None,
            None,
            None,
        )?);
        *stage = "environment";
        let env = environment(folder.path(), deadline, stage)?;
        *stage = "controller";
        let (exited, exit) = mpsc::channel();
        let mut token = 0;
        env.add_BrowserProcessExited(
            &BrowserProcessExitedEventHandler::create(Box::new(move |_, _| {
                let _ = exited.send(());
                Ok(())
            })),
            &mut token,
        )?;
        let options = env.CreateCoreWebView2ControllerOptions()?;
        options.SetProfileName(w!("Fanatical"))?;
        options.SetIsInPrivateModeEnabled(true)?;
        let (made, controller) = mpsc::channel();
        env.CreateCoreWebView2ControllerWithOptions(
            parent.0,
            &options,
            &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |hr, value| {
                let _ = made.send(hr.and_then(|_| value.ok_or_else(|| Error::from(E_FAIL))));
                Ok(())
            })),
        )?;
        let controller = receive(controller, deadline)??;
        let result = inspect(&controller, url, script, deadline, tx, stage);
        let _ = controller.Close();
        drop(controller);
        // Wait for WebView2 to release its files before TempDir is dropped.
        let _ = receive(exit, Instant::now() + CLOSE_TIMEOUT);
        result
    }
}

fn environment(
    folder: &Path,
    deadline: Instant,
    stage: &mut &'static str,
) -> Result<ICoreWebView2Environment10> {
    let (ready, rx) = mpsc::channel();
    let options: ICoreWebView2EnvironmentOptions = CoreWebView2EnvironmentOptions::default().into();
    // SAFETY: strings live through the synchronous call and the COM callback
    // owns only a channel sender. No interface crosses an apartment boundary.
    unsafe {
        // The English offer parser expects a day/month/year UTC timestamp.
        options.SetLanguage(w!("en-GB"))?;
        options.SetAllowSingleSignOnUsingOSPrimaryAccount(false)?;
        options
            .cast::<ICoreWebView2EnvironmentOptions2>()?
            .SetExclusiveUserDataFolderAccess(true)?;
        CreateCoreWebView2EnvironmentWithOptions(
            PCWSTR::null(),
            &HSTRING::from(folder.as_os_str()),
            &options,
            &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |hr, value| {
                let _ = ready.send(hr.and_then(|_| value.ok_or_else(|| Error::from(E_FAIL))));
                Ok(())
            })),
        )?;
        let env: ICoreWebView2Environment10 = receive(rx, deadline)??.cast()?;
        // System policies can override the requested folder. Reject such a
        // profile before creating a controller or loading the remote page.
        *stage = "verify-profile-folder";
        let mut actual = PWSTR::null();
        env.UserDataFolder(&mut actual)?;
        let actual = take_pwstr(actual);
        let actual = std::fs::canonicalize(actual).map_err(|_| Error::from(E_FAIL))?;
        if actual != folder.canonicalize().map_err(|_| Error::from(E_FAIL))? {
            return Err(E_ABORT.into());
        }
        Ok(env)
    }
}

fn same_page(url: &str, expected: &str) -> bool {
    url.split(['?', '#'])
        .next()
        .is_some_and(|path| path.trim_end_matches('/') == expected)
}

fn restrict(view: &ICoreWebView2, expected: &str) -> Result<()> {
    let expected = expected.to_owned();
    let mut token = 0;
    // SAFETY: callbacks are retained by the local WebView2 instance. They
    // capture neither the view itself nor references to stack-owned data.
    unsafe {
        let settings = view.Settings()?;
        settings.SetAreDefaultScriptDialogsEnabled(false)?;
        settings.SetAreDefaultContextMenusEnabled(false)?;
        settings.SetAreDevToolsEnabled(false)?;
        settings.SetAreHostObjectsAllowed(false)?;
        settings.SetIsWebMessageEnabled(false)?;
        let settings: ICoreWebView2Settings4 = settings.cast()?;
        settings.SetIsGeneralAutofillEnabled(false)?;
        settings.SetIsPasswordAutosaveEnabled(false)?;
        view.cast::<ICoreWebView2_8>()?.SetIsMuted(true)?;
        view.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, event| {
                if let Some(event) = event {
                    let mut uri = PWSTR::null();
                    let allowed =
                        event.Uri(&mut uri).is_ok() && same_page(&take_pwstr(uri), &expected);
                    event.SetCancel(!allowed)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        view.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(|_, event| {
                if let Some(event) = event {
                    event.SetHandled(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        view.add_PermissionRequested(
            &PermissionRequestedEventHandler::create(Box::new(|_, event| {
                if let Some(event) = event {
                    event.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        view.cast::<ICoreWebView2_4>()?.add_DownloadStarting(
            &DownloadStartingEventHandler::create(Box::new(|_, event| {
                if let Some(event) = event {
                    event.SetCancel(true)?;
                    event.SetHandled(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        view.cast::<ICoreWebView2_5>()?
            .add_ClientCertificateRequested(
                &ClientCertificateRequestedEventHandler::create(Box::new(|_, event| {
                    if let Some(event) = event {
                        event.SetCancel(true)?;
                        event.SetHandled(true)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        view.cast::<ICoreWebView2_10>()?
            .add_BasicAuthenticationRequested(
                &BasicAuthenticationRequestedEventHandler::create(Box::new(|_, event| {
                    if let Some(event) = event {
                        event.SetCancel(true)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        view.cast::<ICoreWebView2_18>()?
            .add_LaunchingExternalUriScheme(
                &LaunchingExternalUriSchemeEventHandler::create(Box::new(|_, event| {
                    if let Some(event) = event {
                        event.SetCancel(true)?;
                    }
                    Ok(())
                })),
                &mut token,
            )?;
    }
    Ok(())
}

fn inspect(
    controller: &ICoreWebView2Controller,
    url: &str,
    script: &str,
    deadline: Instant,
    tx: &oneshot::Sender<Option<String>>,
    stage: &mut &'static str,
) -> Result<String> {
    // SAFETY: the controller is alive on its STA, with no pending callbacks
    // accessing the view by reference.
    unsafe {
        *stage = "configure-view";
        controller.SetIsVisible(false)?;
        controller.SetBounds(RECT {
            left: 0,
            top: 0,
            right: 1200,
            bottom: 860,
        })?;
        let view = controller.CoreWebView2()?;
        restrict(&view, url)?;
        *stage = "navigation";
        view.Navigate(&HSTRING::from(url))?;
        let script = HSTRING::from(script);
        *stage = "await-page";
        while Instant::now() < deadline && !tx.is_closed() {
            let next_read = deadline.min(Instant::now() + Duration::from_millis(250));
            while Instant::now() < next_read {
                pump(next_read)?;
            }
            let mut source = PWSTR::null();
            view.Source(&mut source)?;
            if !same_page(&take_pwstr(source), url) {
                *stage = "await-page";
                continue;
            }
            *stage = "execute-script";
            let (done, rx) = mpsc::channel();
            view.ExecuteScript(
                &script,
                &ExecuteScriptCompletedHandler::create(Box::new(move |hr, value| {
                    let _ = done.send(hr.map(|_| value));
                    Ok(())
                })),
            )?;
            let result = receive(rx, deadline)??;
            if result != "null" && !result.is_empty() {
                *stage = "validate-result";
                let mut source = PWSTR::null();
                view.Source(&mut source)?;
                if same_page(&take_pwstr(source), url) && result.len() <= 65536 {
                    return Ok(result);
                }
                break;
            }
            *stage = "await-content";
        }
        if tx.is_closed() {
            *stage = "caller-cancelled";
        }
        Err(E_ABORT.into())
    }
}

fn receive<T>(rx: Receiver<T>, deadline: Instant) -> Result<T> {
    loop {
        match rx.try_recv() {
            Ok(value) => return Ok(value),
            Err(TryRecvError::Disconnected) => return Err(E_FAIL.into()),
            Err(TryRecvError::Empty) if Instant::now() >= deadline => return Err(E_ABORT.into()),
            Err(TryRecvError::Empty) => pump(deadline)?,
        }
    }
}

fn pump(deadline: Instant) -> Result<()> {
    let wait = deadline
        .saturating_duration_since(Instant::now())
        .as_millis()
        .min(100) as u32;
    // SAFETY: this dispatches only the current thread's Win32 messages. A
    // bounded wait also covers failures where WebView2 never calls back.
    unsafe {
        if MsgWaitForMultipleObjectsEx(None, wait, QS_ALLINPUT, MWMO_INPUTAVAILABLE) == WAIT_FAILED
        {
            return Err(Error::from_thread());
        }
        let mut msg = MSG::default();
        if PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                return Err(E_ABORT.into());
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_requested_product_can_supply_the_deadline() {
        let url = "https://www.fanatical.com/en/game/example";
        assert!(same_page(url, url));
        assert!(same_page(&format!("{url}/?a=1"), url));
        assert!(!same_page(
            "https://www.fanatical.com.evil.example/en/game/example",
            url
        ));
        assert!(!same_page(&format!("{url}-other"), url));
        assert!(!same_page("file:///C:/test", url));
    }
}
