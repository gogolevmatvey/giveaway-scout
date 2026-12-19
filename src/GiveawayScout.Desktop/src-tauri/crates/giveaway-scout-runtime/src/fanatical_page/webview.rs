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
        Foundation::{E_ABORT, E_FAIL, ERROR_CANCELLED, ERROR_TIMEOUT, HWND, RECT, WAIT_FAILED},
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReadError {
    QueueTimeout,
    Deadline,
    Cancelled,
    Browser,
    Unavailable,
    InvalidResult,
}

impl ReadError {
    pub(super) fn is_transient(self) -> bool {
        matches!(self, Self::QueueTimeout | Self::Deadline | Self::Browser)
    }
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::QueueTimeout => "browser-queue-timeout",
            Self::Deadline => "deadline",
            Self::Cancelled => "caller-cancelled",
            Self::Browser => "browser-error",
            Self::Unavailable => "browser-unavailable",
            Self::InvalidResult => "unexpected-result",
        })
    }
}

type PageResult = std::result::Result<String, ReadError>;

// Reserve cleanup time before joining the queue. Never let a queued product
// start a fresh 15-second attempt after the enclosing scan has expired.
pub(super) async fn read(
    url: String,
    script: String,
    deadline: tokio::time::Instant,
) -> PageResult {
    let (page, timeout) = if url.ends_with("/all-games") {
        ("catalogue", Duration::from_secs(22))
    } else {
        ("product", TIMEOUT)
    };
    let queued = Instant::now();
    let Some(until) = deadline
        .into_std()
        .checked_sub(CLOSE_TIMEOUT)
        .filter(|t| *t > queued)
    else {
        return Err(ReadError::Deadline);
    };
    let queue_limit = until.min(queued + TIMEOUT);
    let Ok(Ok(permit)) = tokio::time::timeout_at(queue_limit.into(), BROWSER.acquire()).await
    else {
        log::debug!(
            "Fanatical page={page} stage=browser-queue queue_ms={}",
            queued.elapsed().as_millis()
        );
        return Err(ReadError::QueueTimeout);
    };
    let started = Instant::now();
    if started >= until {
        return Err(ReadError::Deadline);
    }
    let deadline = until.min(started + timeout);
    let (tx, rx) = oneshot::channel();
    std::thread::Builder::new()
        .name("fanatical-webview".into())
        .spawn(move || {
            // Keep the permit until the worker has closed the browser even if
            // the caller cancels an in-flight check or clears its profile.
            let _permit = permit;
            let mut stage = "preflight";
            let budget = Budget { deadline, tx: &tx };
            log::debug!(
                "Fanatical page={page} queue_ms={} budget_ms={}",
                started.duration_since(queued).as_millis(),
                deadline.duration_since(started).as_millis()
            );
            let result = run(&url, &script, budget, &mut stage).map_err(|error| {
                let reason = match error.code() {
                    WAIT_EXPIRED => ReadError::Deadline,
                    CALL_CANCELLED => ReadError::Cancelled,
                    _ if stage == "validate-result" => ReadError::InvalidResult,
                    _ if matches!(
                        stage,
                        "profile-isolation" | "verify-profile-folder" | "configure-view"
                    ) =>
                    {
                        ReadError::Unavailable
                    }
                    _ => ReadError::Browser,
                };
                log::debug!(
                    "Fanatical page={page} stage={stage} reason={reason} code={} elapsed_ms={}",
                    error.code(),
                    started.elapsed().as_millis()
                );
                reason
            });
            let _ = tx.send(result);
        })
        .map_err(|_| ReadError::Unavailable)?;
    tokio::time::timeout_at((deadline + CLOSE_TIMEOUT).into(), rx)
        .await
        .map_err(|_| ReadError::Deadline)?
        .map_err(|_| ReadError::Browser)?
}

// Internal HRESULTs distinguish time spent waiting from a real COM E_ABORT.
const WAIT_EXPIRED: windows::core::HRESULT = windows::core::HRESULT::from_win32(ERROR_TIMEOUT.0);
const CALL_CANCELLED: windows::core::HRESULT =
    windows::core::HRESULT::from_win32(ERROR_CANCELLED.0);

#[derive(Clone, Copy)]
struct Budget<'a> {
    deadline: Instant,
    tx: &'a oneshot::Sender<PageResult>,
}

impl Budget<'_> {
    fn check(&self) -> Result<()> {
        if self.tx.is_closed() {
            Err(CALL_CANCELLED.into())
        } else if Instant::now() >= self.deadline {
            Err(WAIT_EXPIRED.into())
        } else {
            Ok(())
        }
    }

    fn receive<T>(self, rx: Receiver<T>) -> Result<T> {
        loop {
            self.check()?;
            match rx.try_recv() {
                Ok(value) => return Ok(value),
                Err(TryRecvError::Disconnected) => return Err(E_FAIL.into()),
                Err(TryRecvError::Empty) => pump(self.deadline)?,
            }
        }
    }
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

fn run(url: &str, script: &str, budget: Budget<'_>, stage: &mut &'static str) -> Result<String> {
    budget.check()?;
    let started = Instant::now();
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
        let env = environment(folder.path(), budget, stage)?;
        budget.check()?;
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
        let controller = budget.receive(controller)??;
        log::debug!(
            "Fanatical stage=controller-ready setup_ms={}",
            started.elapsed().as_millis()
        );
        let result = inspect(&controller, url, script, budget, stage);
        let _ = controller.Close();
        drop(controller);
        // Wait for WebView2 to release its files before TempDir is dropped.
        let close_deadline = Instant::now() + CLOSE_TIMEOUT;
        while matches!(exit.try_recv(), Err(TryRecvError::Empty)) && Instant::now() < close_deadline
        {
            if pump(close_deadline).is_err() {
                break;
            }
        }
        result
    }
}

fn environment(
    folder: &Path,
    budget: Budget<'_>,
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
        let env: ICoreWebView2Environment10 = budget.receive(rx)??.cast()?;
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
    budget: Budget<'_>,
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
        let navigation = Instant::now();
        budget.check()?;
        view.Navigate(&HSTRING::from(url))?;
        let script = HSTRING::from(script);
        *stage = "await-page";
        let mut last_pending = "";
        let mut attempts = 0;
        let mut script_time = Duration::ZERO;
        loop {
            let next_read = budget
                .deadline
                .min(Instant::now() + Duration::from_millis(250));
            while Instant::now() < next_read {
                budget.check()?;
                pump(next_read)?;
            }
            // In particular, do not report the last poll as a failed
            // ExecuteScript when the page never supplied the required data.
            budget.check()?;
            let mut source = PWSTR::null();
            view.Source(&mut source)?;
            if !same_page(&take_pwstr(source), url) {
                *stage = "await-page";
                continue;
            }
            let started = Instant::now();
            if attempts == 0 {
                log::debug!(
                    "Fanatical stage=page-arrived navigation_ms={}",
                    navigation.elapsed().as_millis()
                );
            }
            budget.check()?;
            *stage = "execute-script";
            let (done, rx) = mpsc::channel();
            view.ExecuteScript(
                &script,
                &ExecuteScriptCompletedHandler::create(Box::new(move |hr, value| {
                    let _ = done.send(hr.map(|_| value));
                    Ok(())
                })),
            )?;
            let result = budget.receive(rx)??;
            attempts += 1;
            script_time += started.elapsed();
            *stage = "validate-result";
            let mut source = PWSTR::null();
            view.Source(&mut source)?;
            if !same_page(&take_pwstr(source), url) || result.len() > 65536 {
                return Err(E_ABORT.into());
            }
            if let Some(reason) = pending_reason(&result) {
                *stage = "await-content";
                if last_pending != reason {
                    log::debug!(
                        "Fanatical stage=await-content pending={reason} attempts={attempts} elapsed_ms={} script_ms={}",
                        navigation.elapsed().as_millis(),
                        script_time.as_millis()
                    );
                    last_pending = reason;
                }
                continue;
            }
            log::debug!(
                "Fanatical stage=ready attempts={attempts} elapsed_ms={} script_ms={}",
                navigation.elapsed().as_millis(),
                script_time.as_millis()
            );
            return Ok(result);
        }
    }
}

// Treat the page as untrusted. Only fixed diagnostic labels may enter logs.
fn pending_reason(raw: &str) -> Option<&'static str> {
    if raw.is_empty() || raw == "null" {
        return Some("no-result");
    }
    #[derive(serde::Deserialize)]
    struct Pending<'a> {
        pending: &'a str,
    }
    let pending = serde_json::from_str::<Pending<'_>>(raw).ok()?.pending;
    Some(
        [
            "document",
            "sort",
            "grid",
            "price",
            "title",
            "platform",
            "purchase",
            "giveaway",
            "stable",
            "price-link",
            "product-path",
        ]
        .into_iter()
        .find(|&label| label == pending)
        .unwrap_or("unknown"),
    )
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
    fn only_known_wait_labels_are_logged() {
        assert_eq!(
            pending_reason(r#"{"pending":"purchase"}"#),
            Some("purchase")
        );
        assert_eq!(
            pending_reason(r#"{"pending":"https://example.com/secret"}"#),
            Some("unknown")
        );
        assert_eq!(pending_reason("null"), Some("no-result"));
        assert_eq!(pending_reason(r#"{"unrelated":true}"#), None);
        assert_eq!(
            pending_reason(r#"{"status":"loaded","games":12,"free":[]}"#),
            None
        );
    }

    #[test]
    fn cancellation_and_expiry_stop_polling_before_the_next_script() {
        let (tx, rx) = oneshot::channel();
        let budget = Budget {
            deadline: Instant::now(),
            tx: &tx,
        };
        assert_eq!(budget.check().unwrap_err().code(), WAIT_EXPIRED);
        drop(rx);
        assert_eq!(budget.check().unwrap_err().code(), CALL_CANCELLED);
        assert!(!ReadError::Cancelled.is_transient());
        assert!(!ReadError::InvalidResult.is_transient());
        assert!(ReadError::Deadline.is_transient());
    }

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
