//! Ephemeral WebView2 host. No UI, account or browser profile is shared.
use std::{
    cell::RefCell,
    path::Path,
    rc::Rc,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

mod diagnostics;
mod profiles;
use diagnostics::{Document, Trace};
use giveaway_scout_core::SourceFailureReason;
use tokio::sync::{Semaphore, oneshot};
use webview2_com::{
    BasicAuthenticationRequestedEventHandler, BrowserProcessExitedEventHandler,
    ClientCertificateRequestedEventHandler, CoreWebView2EnvironmentOptions,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    DownloadStartingEventHandler, ExecuteScriptCompletedHandler,
    LaunchingExternalUriSchemeEventHandler, Microsoft::Web::WebView2::Win32::*,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, PermissionRequestedEventHandler, ProcessFailedEventHandler,
    WebResourceResponseReceivedEventHandler, take_pwstr,
};
use windows::{
    Win32::{
        Foundation::{
            E_ABORT, E_FAIL, ERROR_CANCELLED, ERROR_NETWORK_UNREACHABLE, ERROR_TIMEOUT, HWND, RECT,
            WAIT_FAILED,
        },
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

pub(super) fn available() -> bool {
    // SAFETY: the WebView2 loader allocates the result with CoTaskMemAlloc.
    // take_pwstr consumes and frees the pointer before we return.
    unsafe {
        let mut version = PWSTR::null();
        GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &mut version).is_ok()
            && !version.is_null()
            && !take_pwstr(version).is_empty()
    }
}
const CLOSE_TIMEOUT: Duration = Duration::from_secs(15);
// Each site has its own queue. A series of product lookups must not use up
// the Epic product deadline, or vice versa.
static FANATICAL_BROWSER: Semaphore = Semaphore::const_new(1);
static EPIC_BROWSER: Semaphore = Semaphore::const_new(1);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Site {
    Fanatical,
    Epic,
}

impl Site {
    fn name(self) -> &'static str {
        match self {
            Self::Fanatical => "Fanatical",
            Self::Epic => "Epic",
        }
    }

    fn ready(self, current: &str, expected: &str) -> bool {
        match self {
            Self::Fanatical => same_page(current, expected),
            Self::Epic => crate::epic_catalog::is_store_page(current, expected),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReadError {
    QueueTimeout,
    Deadline,
    Connection,
    Http { status: u16, challenge: bool },
    Cancelled,
    Browser,
    Unavailable,
    InvalidResult,
}

impl ReadError {
    pub(super) fn reason(self) -> SourceFailureReason {
        match self {
            Self::QueueTimeout | Self::Deadline => SourceFailureReason::Timeout,
            Self::Connection => SourceFailureReason::Connection,
            Self::Http {
                status,
                challenge: true,
            } => SourceFailureReason::CloudflareChallenge { status },
            Self::Http { status, .. } => SourceFailureReason::Http { status },
            Self::InvalidResult => SourceFailureReason::InvalidFeed,
            Self::Cancelled | Self::Browser | Self::Unavailable => SourceFailureReason::Unknown,
        }
    }
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Http { status, challenge } => {
                return write!(f, "http-{status} cloudflare_challenge={challenge}");
            }
            Self::QueueTimeout => "browser-queue-timeout",
            Self::Deadline => "deadline",
            Self::Connection => "connection",
            Self::Cancelled => "caller-cancelled",
            Self::Browser => "browser-error",
            Self::Unavailable => "browser-unavailable",
            Self::InvalidResult => "unexpected-result",
        })
    }
}

type PageResult = std::result::Result<String, ReadError>;

// Keep a refusal separate from COM errors through browser/profile cleanup.
enum InspectError {
    Windows(Error),
    Refusal(ReadError),
}

impl From<Error> for InspectError {
    fn from(error: Error) -> Self {
        Self::Windows(error)
    }
}

type InspectResult = std::result::Result<String, InspectError>;

// Queue and page time are bounded by the enclosing scan. Teardown runs independently.
pub(super) async fn read(
    url: String,
    script: String,
    deadline: tokio::time::Instant,
) -> PageResult {
    let (site, browser, page, timeout) = if url == crate::epic_catalog::HOME {
        (
            Site::Epic,
            &EPIC_BROWSER,
            "products",
            Duration::from_secs(90),
        )
    } else if url.ends_with("/all-games") {
        (
            Site::Fanatical,
            &FANATICAL_BROWSER,
            "catalogue",
            Duration::from_secs(22),
        )
    } else {
        (Site::Fanatical, &FANATICAL_BROWSER, "product", TIMEOUT)
    };
    let name = site.name();
    let page = if site == Site::Fanatical && page == "catalogue" {
        if script.contains("Top Discount") {
            "discount"
        } else {
            "low-price"
        }
    } else {
        page
    };
    let id = diagnostics::next_id();
    let queued = Instant::now();
    let until = deadline.into_std();
    let queue_budget = if site == Site::Epic {
        Duration::from_secs(37)
    } else {
        TIMEOUT
    };
    let queue_limit = until.min(queued + queue_budget);
    let Ok(Ok(permit)) = tokio::time::timeout_at(queue_limit.into(), browser.acquire()).await
    else {
        log::warn!(
            "{name} check={id} page={page} stage=browser-queue queue_ms={}",
            queued.elapsed().as_millis()
        );
        return Err(ReadError::QueueTimeout);
    };
    let started = Instant::now();
    if started >= until {
        log::warn!("{name} check={id} page={page} stage=preflight reason=deadline");
        return Err(ReadError::Deadline);
    }
    let deadline = until.min(started + timeout);
    let (tx, rx) = oneshot::channel();
    let (progress, last) = tokio::sync::watch::channel("last_stage=preflight".to_owned());
    std::thread::Builder::new()
        .name(format!("{}-webview", name.to_ascii_lowercase()))
        .spawn(move || {
            // The page result is delivered before teardown. Keep the per-site
            // permit until close so slow exits cannot spawn unlimited workers.
            let _permit = permit;
            let tx = RefCell::new(Some(tx));
            let trace = Rc::new(RefCell::new(Trace {
                id,
                progress: Some(progress),
                ..Default::default()
            }));
            let budget = Budget {
                site,
                page,
                started,
                deadline,
                tx: &tx,
                trace: &trace,
            };
            log::debug!(
                "{name} check={id} page={page} queue_ms={} budget_ms={}",
                started.duration_since(queued).as_millis(),
                deadline.duration_since(started).as_millis()
            );
            let mut stage = "preflight";
            if let Err(error) = run(&url, &script, budget, &mut stage) {
                budget.deliver(Err(error), stage);
            }
        })
        .map_err(|error| {
            log::warn!(
                "{name} check={id} page={page} stage=worker os_code={:?}",
                error.raw_os_error()
            );
            ReadError::Unavailable
        })?;
    // A synchronous COM method can stall even though the STA normally checks
    // the deadline. The caller must not wait for a stuck worker or its cleanup.
    match tokio::time::timeout_at((deadline + Duration::from_millis(250)).into(), rx).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => {
            log::warn!("{name} check={id} page={page} stage=worker-disconnected");
            Err(ReadError::Browser)
        }
        Err(_) => {
            log::warn!(
                "{name} check={id} page={page} stage=worker-no-reply elapsed_ms={} {}",
                started.elapsed().as_millis(),
                last.borrow().as_str()
            );
            Err(ReadError::Deadline)
        }
    }
}

// Internal HRESULTs distinguish time spent waiting from a real COM E_ABORT.
const WAIT_EXPIRED: windows::core::HRESULT = windows::core::HRESULT::from_win32(ERROR_TIMEOUT.0);
const CALL_CANCELLED: windows::core::HRESULT =
    windows::core::HRESULT::from_win32(ERROR_CANCELLED.0);
const CONNECTION_FAILED: windows::core::HRESULT =
    windows::core::HRESULT::from_win32(ERROR_NETWORK_UNREACHABLE.0);

fn navigation_error(status: COREWEBVIEW2_WEB_ERROR_STATUS) -> windows::core::HRESULT {
    match status {
        COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT => WAIT_EXPIRED,
        COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT
        | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED
        | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET
        | COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED
        | COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED
        | COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE => CONNECTION_FAILED,
        _ => E_FAIL,
    }
}

#[derive(Clone, Copy)]
struct Budget<'a> {
    site: Site,
    page: &'static str,
    started: Instant,
    deadline: Instant,
    tx: &'a RefCell<Option<oneshot::Sender<PageResult>>>,
    trace: &'a Rc<RefCell<Trace>>,
}

impl Budget<'_> {
    fn deliver(self, result: InspectResult, stage: &'static str) {
        let Some(tx) = self.tx.borrow_mut().take() else {
            return;
        };
        let name = self.site.name();
        let trace = self.trace.borrow();
        let mut code = None;
        let result = result.map_err(|error| match error {
            InspectError::Refusal(reason) => reason,
            InspectError::Windows(error) => {
                code = Some(error.code());
                match error.code() {
                    WAIT_EXPIRED => ReadError::Deadline,
                    CONNECTION_FAILED => ReadError::Connection,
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
                }
            }
        });
        let page = self.page;
        let elapsed = self.started.elapsed().as_millis();
        let limit = self.deadline.duration_since(self.started).as_millis();
        let (stage, failure) = if let Err(reason) = result.as_ref() {
            (stage, Some(reason.to_string()))
        } else if trace.graphql.as_ref().is_some_and(|d| d.is_failure()) {
            ("graphql", Some("request-failed".into()))
        } else {
            (stage, None)
        };
        if let Some(reason) = failure {
            log::warn!(
                "{name} page={page} stage={stage} reason={reason} code={code:?} elapsed_ms={elapsed} budget_ms={limit} {}",
                trace.summary()
            );
        } else {
            log::debug!(
                "{name} page={page} stage=ready elapsed_ms={elapsed} budget_ms={limit} {}",
                trace.summary()
            );
        }
        let _ = tx.send(result);
    }

    fn check(&self) -> Result<()> {
        if self
            .tx
            .borrow()
            .as_ref()
            .is_none_or(oneshot::Sender::is_closed)
        {
            Err(CALL_CANCELLED.into())
        } else if Instant::now() >= self.deadline {
            Err(WAIT_EXPIRED.into())
        } else {
            Ok(())
        }
    }

    // Poll all sources of failure while waiting for JS as well as between
    // polls. A missing callback must not hide a navigation or renderer error.
    fn events(&self, stage: &mut &'static str) -> std::result::Result<(), InspectError> {
        let trace = self.trace.borrow();
        if let Some(error) = trace.doc.failure(Instant::now(), self.deadline) {
            *stage = "navigation";
            return Err(error);
        }
        if trace.fatal {
            *stage = "process-failed";
            return Err(InspectError::Refusal(ReadError::Browser));
        }
        self.check()?;
        Ok(())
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

#[cfg(not(test))]
pub(super) fn start_cleanup() {
    profiles::start();
}

fn run(
    url: &str,
    script: &str,
    budget: Budget<'_>,
    stage: &mut &'static str,
) -> std::result::Result<(), InspectError> {
    budget.check()?;
    *stage = "profile-isolation";
    if std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_some() {
        return Err(Error::from(E_ABORT).into());
    }
    let id = budget.trace.borrow().id;
    let mut profile = profiles::Profile::create(budget.site, id).map_err(|err| {
        log::warn!(
            "WebView2 check={id} stage=profile-create kind={:?} code={:?}",
            err.kind(),
            err.raw_os_error()
        );
        Error::from(E_FAIL)
    })?;
    let result = inspect_profile(&mut profile, url, script, budget, stage);
    // The STA, environment and window have all been released. No implicit
    // TempDir cleanup is allowed to race a still-running browser.
    match result {
        Ok(exited) => profile.finish(exited),
        Err(error) => {
            budget.deliver(Err(error), stage);
            profile.finish(false);
        }
    }
    Ok(())
}

fn inspect_profile(
    profile: &mut profiles::Profile,
    url: &str,
    script: &str,
    budget: Budget<'_>,
    stage: &mut &'static str,
) -> std::result::Result<bool, InspectError> {
    let id = budget.trace.borrow().id;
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
        budget.trace.borrow().checkpoint(stage);
        let env = environment(profile.path(), budget, stage)?;
        budget.check()?;
        *stage = "controller";
        budget.trace.borrow().checkpoint(stage);
        let (exited, exit) = mpsc::channel();
        let mut token = 0;
        let process_trace = budget.trace.clone();
        env.add_BrowserProcessExited(
            &BrowserProcessExitedEventHandler::create(Box::new(move |_, event| {
                let mut kind = COREWEBVIEW2_BROWSER_PROCESS_EXIT_KIND(-1);
                let mut pid = 0;
                if let Some(event) = event {
                    let _ = event.BrowserProcessExitKind(&mut kind);
                    let _ = event.BrowserProcessId(&mut pid);
                }
                let mut trace = process_trace.borrow_mut();
                if pid != 0 && trace.pid != 0 && pid != trace.pid {
                    return Ok(());
                }
                if kind != COREWEBVIEW2_BROWSER_PROCESS_EXIT_KIND_NORMAL {
                    log::warn!(
                        "WebView2 check={id} pid={pid} event=browser-exit kind={}",
                        kind.0
                    );
                }
                trace
                    .process
                    .get_or_insert_with(|| format!("browser-exit({})", kind.0));
                trace.fatal = true;
                let _ = exited.send(());
                Ok(())
            })),
            &mut token,
        )?;
        let options = env.CreateCoreWebView2ControllerOptions()?;
        let name = budget.site.name();
        options.SetProfileName(&HSTRING::from(name))?;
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
        let result = (|| -> InspectResult {
            *stage = "profile-identity";
            let mut pid = 0;
            controller.CoreWebView2()?.BrowserProcessId(&mut pid)?;
            budget.trace.borrow_mut().pid = pid;
            profile.browser_started(pid).map_err(|err| {
                log::warn!(
                    "WebView2 check={id} stage=profile-identity code={:?}",
                    err.raw_os_error()
                );
                Error::from(E_FAIL)
            })?;
            log::debug!(
                "{name} check={id} pid={pid} stage=controller-ready setup_ms={}",
                budget.started.elapsed().as_millis()
            );
            inspect(&controller, url, script, budget, stage)
        })();
        budget.deliver(result, stage);
        let closing = Instant::now();
        if let Err(error) = controller.Close() {
            log::warn!(
                "{name} check={id} stage=controller-close code={}",
                error.code()
            );
        }
        drop(controller);
        let close_deadline = closing + CLOSE_TIMEOUT;
        let exited = loop {
            match exit.try_recv() {
                Ok(()) => break true,
                Err(TryRecvError::Disconnected) => break false,
                Err(TryRecvError::Empty) => {
                    if Instant::now() >= close_deadline || pump(close_deadline).is_err() {
                        break false;
                    }
                }
            }
        };
        let elapsed = closing.elapsed().as_millis();
        if exited {
            log::debug!("{name} check={id} stage=browser-close exited=true elapsed_ms={elapsed}");
        } else {
            log::warn!("{name} check={id} stage=browser-close exited=false elapsed_ms={elapsed}");
        }
        Ok(exited)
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
        if budget.site == Site::Epic {
            options.SetAdditionalBrowserArguments(w!("--blink-settings=imagesEnabled=false"))?;
        }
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

fn restrict(
    view: &ICoreWebView2,
    expected: &str,
    site: Site,
    trace: Rc<RefCell<Trace>>,
) -> Result<()> {
    let expected = expected.to_owned();
    let redirects = std::cell::Cell::new(0);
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
        diagnostics::observe(view, site, trace.clone())?;
        let mut seen = std::collections::HashSet::new();
        view.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, event| {
                if let Some(event) = event {
                    let mut value = PWSTR::null();
                    let mut id = 0;
                    let mut redirected = Default::default();
                    let uri = event.Uri(&mut value).map(|_| take_pwstr(value)).unwrap_or_default();
                    let identified = event.NavigationId(&mut id).is_ok();
                    let redirect = event.IsRedirected(&mut redirected).is_ok() && redirected.as_bool();
                    redirects.set(redirects.get() + 1);
                    let page = site.ready(&uri, &expected);
                    let session = site == Site::Epic && redirect
                        && crate::epic_catalog::is_session_redirect(&uri);
                    let allowed = identified && (page || session)
                        && (site != Site::Epic || redirects.get() <= 10);
                    let policy = if !allowed { "blocked" } else if page { "store" } else { "session" };
                    let repeated = seen.len() >= 16 || !seen.insert(uri.clone());
                    {
                        let mut trace = trace.borrow_mut();
                        trace.redirects += u32::from(redirect);
                        trace.navigate(Document {
                            id, uri, policy, ambiguous: repeated, ..Default::default()
                        });
                        log::debug!(
                            "WebView2 check={} nav={id} event=navigation-start redirect={redirect} policy={policy}",
                            trace.id
                        );
                    }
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
) -> InspectResult {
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
        let site = budget.site;
        restrict(&view, url, site, budget.trace.clone())?;
        *stage = "navigation";
        let navigation = Instant::now();
        budget.check()?;
        budget.trace.borrow().checkpoint(stage);
        view.Navigate(&HSTRING::from(url))?;
        let script = HSTRING::from(script);
        *stage = "await-page";
        'page: loop {
            let next_read = budget
                .deadline
                .min(Instant::now() + Duration::from_millis(250));
            while Instant::now() < next_read {
                budget.events(stage)?;
                pump(next_read)?;
            }
            budget.events(stage)?;
            let mut source = PWSTR::null();
            view.Source(&mut source)?;
            if !site.ready(&take_pwstr(source), url) {
                *stage = "await-page";
                continue;
            }
            budget
                .trace
                .borrow_mut()
                .nav_ms
                .get_or_insert_with(|| navigation.elapsed().as_millis());
            *stage = "execute-script";
            let (done, rx) = mpsc::channel();
            let generation = {
                let mut trace = budget.trace.borrow_mut();
                trace.script_started();
                trace.checkpoint(stage);
                trace.generation
            };
            view.ExecuteScript(
                &script,
                &ExecuteScriptCompletedHandler::create(Box::new(move |hr, value| {
                    let _ = done.send(hr.map(|_| value));
                    Ok(())
                })),
            )?;
            *stage = "script-callback";
            budget.trace.borrow().checkpoint(stage);
            let result = loop {
                budget.events(stage)?;
                if budget.trace.borrow().generation != generation {
                    *stage = "await-page";
                    continue 'page;
                }
                // A failed navigation takes precedence over script errors on
                // the browser's own error page. Allow the response metadata
                // to arrive without extending the deadline.
                if budget.trace.borrow().doc.failed {
                    pump(budget.deadline)?;
                    continue;
                }
                match rx.try_recv() {
                    Ok(value) => {
                        budget.trace.borrow_mut().script_returned(&value);
                        break value?;
                    }
                    Err(TryRecvError::Disconnected) => return Err(Error::from(E_FAIL).into()),
                    Err(TryRecvError::Empty) => pump(budget.deadline)?,
                }
            };
            *stage = "validate-result";
            let mut source = PWSTR::null();
            view.Source(&mut source)?;
            let source = take_pwstr(source);
            if budget.trace.borrow().generation != generation {
                *stage = "await-page";
                continue;
            }
            if !site.ready(&source, url) || result.len() > 65536 {
                return Err(Error::from(E_ABORT).into());
            }
            if budget.trace.borrow_mut().payload(&result, site).is_some() {
                *stage = "await-content";
                budget.trace.borrow().checkpoint(stage);
                continue;
            }
            *stage = "ready";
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
            "regional-catalogue",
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
    use diagnostics::Mitigation;
    include!("isolated_webview/vm_test.rs");

    #[test]
    fn missing_destination_is_diagnostic_only_and_cannot_confirm_a_challenge() {
        let mut trace = Trace::default();
        trace.navigate(Document {
            id: 8,
            uri: "store".into(),
            ..Default::default()
        });
        trace.doc.observe("store", "", 403, Mitigation::Challenge);
        assert_eq!(trace.doc.status(), 0);
        trace.doc.complete(8, false, None, 403);
        let summary = trace.summary();
        assert!(summary.contains("http=403 cf=unobserved"));
        assert!(summary.contains("unclassified_http=403 unclassified_cf=challenge"));
        assert!(!summary.contains("nav_ms=unknown"));
        let finished = trace.doc.finished_at.unwrap();
        let deadline = finished + Duration::from_millis(100);
        assert!(trace.doc.failure(finished, deadline).is_none());
        assert!(matches!(
            trace.doc.failure(deadline, deadline),
            Some(InspectError::Refusal(ReadError::Http {
                status: 403,
                challenge: false
            }))
        ));
        trace.navigate(Document::default());
        assert!(!trace.summary().contains("unclassified_"));
    }

    #[test]
    fn only_a_matching_document_can_confirm_a_challenge_in_either_event_order() {
        for first in [true, false] {
            let mut doc = Document {
                id: 42,
                uri: "store".into(),
                ..Default::default()
            };
            if first {
                doc.observe("store", "document", 403, Mitigation::Challenge);
            }
            assert!(!doc.complete(41, false, None, 429));
            assert!(doc.complete(42, false, None, 403));
            if !first {
                doc.observe("store", "document", 403, Mitigation::Challenge);
            }
            assert!(matches!(
                doc.failure(Instant::now(), Instant::now()),
                Some(InspectError::Refusal(ReadError::Http {
                    status: 403,
                    challenge: true
                }))
            ));
        }
        let mut doc = Document {
            id: 42,
            uri: "store".into(),
            ..Default::default()
        };
        doc.observe("store", "iframe", 403, Mitigation::Challenge);
        doc.observe("store", "empty", 403, Mitigation::Challenge);
        doc.observe("other", "document", 403, Mitigation::Challenge);
        assert!(doc.observed.is_none());
        doc.observe("store", "document", 403, Mitigation::Challenge);
        doc.complete(42, false, None, 429);
        assert!(matches!(
            doc.failure(Instant::now(), Instant::now()),
            Some(InspectError::Refusal(ReadError::Http {
                status: 429,
                challenge: false
            }))
        ));
    }

    #[test]
    fn navigation_and_process_failures_are_kept_while_waiting_for_script() {
        let (tx, _rx) = oneshot::channel();
        let tx = RefCell::new(Some(tx));
        let trace = Rc::new(RefCell::new(Trace::default()));
        let budget = Budget {
            site: Site::Epic,
            page: "catalogue",
            started: Instant::now(),
            deadline: Instant::now(),
            tx: &tx,
            trace: &trace,
        };
        let mut stage = "script-callback";
        trace.borrow_mut().script_started();
        trace.borrow_mut().doc.complete(
            0,
            false,
            Some(COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED),
            0,
        );
        assert!(
            matches!(budget.events(&mut stage), Err(InspectError::Windows(error)) if error.code()==CONNECTION_FAILED)
        );
        assert_eq!(stage, "navigation");
        let text = trace.borrow().summary();
        assert!(text.contains("in_flight=true") && text.contains("web_error=dns("));
        trace.borrow_mut().doc = Document::default();
        trace.borrow_mut().fatal = true;
        assert!(matches!(
            budget.events(&mut stage),
            Err(InspectError::Refusal(ReadError::Browser))
        ));
        assert_eq!(stage, "process-failed");
    }

    #[test]
    fn a_deadline_identifies_content_wait_vs_missing_callback_without_page_data() {
        let mut trace = Trace::default();
        trace.doc.uri = "https://invalid/private".to_string();
        trace.script_started();
        trace.script_returned(&Ok(String::new()));
        trace.payload(r#"{"pending":"grid","token":"secret"}"#, Site::Epic);
        let text = trace.summary();
        assert!(text.contains("in_flight=false") && text.contains("last_pending=grid"));
        assert!(!text.contains("private") && !text.contains("secret"));
        trace.script_started();
        assert!(trace.summary().contains("scripts=2 callbacks=1"));
        assert!(trace.summary().contains("in_flight=true"));
    }

    #[test]
    fn redirected_document_supersedes_a_pending_script_and_its_diagnostics() {
        let (progress, last) = tokio::sync::watch::channel(String::new());
        let mut trace = Trace {
            progress: Some(progress),
            ..Default::default()
        };
        trace.navigate(Document {
            id: 5,
            ..Default::default()
        });
        let first = trace.generation;
        trace.payload(
            r#"{"pending":"regional-catalogue","graphql":{"stage":"body","request":1,"ms":42}}"#,
            Site::Epic,
        );
        assert!(trace.graphql.is_some());
        trace.script_started();
        trace.checkpoint("script-callback");
        assert!(last.borrow().contains("in_flight=true"));
        // HTTP redirects may reuse the same navigation ID.
        trace.navigate(Document {
            id: 5,
            ..Default::default()
        });
        assert_ne!(trace.generation, first);
        assert!(trace.graphql.is_none() && trace.pending.is_none() && trace.call_started.is_none());
        assert!(!last.borrow().contains("regional-catalogue"));
    }

    #[test]
    fn offline_diagnosis_survives_profile_removal_and_log_reopen_without_debug() {
        use giveaway_scout_core::{AppSettings, LogLevels};
        use log::{Level, Record};
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("logs");
        let profile = tempfile::tempdir_in(root.path()).unwrap();
        let settings = AppSettings {
            log_levels: LogLevels {
                debug: false,
                warn: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let open =
            || crate::logging::initialize(&settings, directory.clone(), Some(directory.clone()));
        let mut trace = Trace {
            id: 42,
            ..Default::default()
        };
        trace.doc.uri = "https://invalid/private".into();
        trace.doc.complete(
            0,
            false,
            Some(COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED),
            0,
        );
        trace.payload(r#"{"pending":"grid","token":"secret"}"#, Site::Epic);
        trace.script_started();
        let summary = trace.summary();
        {
            let (state, file) = open();
            let (_, logger) = fern::Dispatch::new()
                .filter(state.record_filter())
                .chain(file)
                .into_log();
            let emit = |level| {
                logger.log(
                    &Record::builder()
                        .level(level)
                        .args(format_args!("{summary}"))
                        .build(),
                )
            };
            emit(Level::Debug);
            emit(Level::Warn);
            state.set_levels(LogLevels {
                debug: false,
                warn: false,
                ..Default::default()
            });
            emit(Level::Warn);
            logger.flush();
        }
        profile.close().unwrap();
        let (_state, _file) = open();
        let text = std::fs::read_to_string(directory.join("Giveaway Scout.log")).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert!(text.contains("check=42") && text.contains("web_error=tls-expired("));
        assert!(text.contains("in_flight=true") && text.contains("last_pending=grid"));
        assert!(!text.contains("private") && !text.contains("secret"));
    }

    #[test]
    fn cancellation_and_missing_headers_do_not_imply_a_challenge() {
        let now = Instant::now();
        let mut doc = Document {
            id: 11,
            uri: "page".into(),
            ..Default::default()
        };
        doc.complete(
            11,
            false,
            Some(COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED),
            0,
        );
        assert!(matches!(
            doc.failure(now, now),
            Some(InspectError::Windows(_))
        ));
        doc.policy = "blocked";
        assert!(
            matches!(doc.failure(now,now),Some(InspectError::Windows(error)) if error.code()==E_ABORT)
        );
        doc.policy = "store";
        doc.complete(11, false, None, 403);
        assert!(doc.failure(now, now + Duration::from_secs(1)).is_none());
        assert_eq!(doc.mitigation().label(), "unobserved");
        doc.observe("page", "document", 403, Mitigation::Absent);
        assert_eq!(doc.mitigation().label(), "absent");
        doc.observe("page", "document", 403, Mitigation::Challenge);
        assert_eq!(doc.mitigation().label(), "unobserved");
    }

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
        let tx = RefCell::new(Some(tx));
        let trace = Rc::new(RefCell::new(Trace::default()));
        let budget = Budget {
            site: Site::Fanatical,
            page: "product",
            started: Instant::now(),
            deadline: Instant::now(),
            tx: &tx,
            trace: &trace,
        };
        assert_eq!(budget.check().unwrap_err().code(), WAIT_EXPIRED);
        drop(rx);
        assert_eq!(budget.check().unwrap_err().code(), CALL_CANCELLED);
        assert_eq!(ReadError::Cancelled.reason(), SourceFailureReason::Unknown);
    }

    #[test]
    fn webview_failures_distinguish_navigation_timeout_format_and_setup() {
        assert_eq!(
            navigation_error(COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT),
            WAIT_EXPIRED
        );
        for status in [
            COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED,
            COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT,
            COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED,
        ] {
            assert_eq!(navigation_error(status), CONNECTION_FAILED);
        }
        assert_eq!(
            ReadError::Connection.reason(),
            SourceFailureReason::Connection
        );
        assert_eq!(ReadError::Deadline.reason(), SourceFailureReason::Timeout);
        assert_eq!(
            ReadError::QueueTimeout.reason(),
            SourceFailureReason::Timeout
        );
        assert_eq!(
            ReadError::InvalidResult.reason(),
            SourceFailureReason::InvalidFeed
        );
        assert_eq!(
            ReadError::Unavailable.reason(),
            SourceFailureReason::Unknown
        );
        assert_eq!(ReadError::Browser.reason(), SourceFailureReason::Unknown);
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
