//! Observations belong to one read on its WebView2 apartment. Never log the
//! page, an arbitrary error message, a script result or an unfiltered header.
use super::*;
use crate::epic_catalog::{GraphqlDiagnostic, graphql_diagnostic};
use std::sync::{
    OnceLock,
    atomic::{AtomicU64, Ordering},
};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) fn next_id() -> u64 {
    static SEQUENCE: OnceLock<AtomicU64> = OnceLock::new();
    SEQUENCE
        .get_or_init(|| {
            AtomicU64::new(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_micros() as u64,
            )
        })
        .fetch_add(1, Ordering::Relaxed)
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mitigation {
    #[default]
    Unobserved,
    Absent,
    Challenge,
}

impl Mitigation {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Unobserved => "unobserved",
            Self::Absent => "absent",
            Self::Challenge => "challenge",
        }
    }
}

#[derive(Default)]
pub(super) struct Document {
    pub id: u64,
    pub uri: String,
    pub policy: &'static str,
    pub completed: bool,
    pub http: u16,
    pub web: Option<COREWEBVIEW2_WEB_ERROR_STATUS>,
    pub failed: bool,
    pub observed: Option<(u16, Mitigation)>,
    // Same URL, but no Fetch destination. Keep the clue for diagnostics
    // only. A matching subresource must never decide the document verdict.
    pub unclassified: Option<(u16, Mitigation)>,
    pub ambiguous: bool,
    pub finished_at: Option<Instant>,
}

impl Document {
    pub fn status(&self) -> u16 {
        if self.http != 0 {
            self.http
        } else {
            self.observed.map_or(0, |x| x.0)
        }
    }

    pub fn mitigation(&self) -> Mitigation {
        self.observed
            .filter(|&(status, _)| status == self.status())
            .map_or(Mitigation::Unobserved, |x| x.1)
    }

    pub fn observe(&mut self, uri: &str, destination: &str, http: u16, mitigation: Mitigation) {
        // ResponseReceived doesn't expose NavigationId. A URL alone could
        // also match an image, frame or fetch, including a late response.
        if self.ambiguous || self.uri.is_empty() || self.uri != uri {
            return;
        }
        if destination.is_empty() && http >= 400 {
            self.unclassified = Some((http, mitigation));
        }
        if destination != "document" {
            return;
        }
        if self.observed.is_some() {
            self.ambiguous = true;
            self.observed = None;
        } else {
            self.observed = Some((http, mitigation));
        }
    }

    pub fn complete(
        &mut self,
        id: u64,
        ok: bool,
        code: Option<COREWEBVIEW2_WEB_ERROR_STATUS>,
        http: u16,
    ) -> bool {
        if id != self.id {
            return false;
        }
        self.completed = true;
        self.finished_at = Some(Instant::now());
        self.web = code;
        self.http = http;
        self.failed = !ok || http >= 400;
        true
    }

    pub fn failure(&self, now: Instant, deadline: Instant) -> Option<InspectError> {
        if self.policy == "blocked" {
            return Some(InspectError::Windows(E_ABORT.into()));
        }
        let status = self.status();
        let challenge = self.mitigation() == Mitigation::Challenge;
        if !self.failed && status < 400 && !challenge {
            return None;
        }
        // A response notification can arrive shortly after NavigationCompleted.
        // Never extend a page deadline or replace the first error with a timeout.
        if self.observed.is_none()
            && (status >= 400 || status == 0)
            && now < deadline
            && self
                .finished_at
                .is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(150))
        {
            return None;
        }
        if status >= 400 || challenge {
            return Some(InspectError::Refusal(ReadError::Http { status, challenge }));
        }
        Some(InspectError::Windows(
            self.web.map_or(E_FAIL, navigation_error).into(),
        ))
    }
}

#[derive(Default)]
pub(super) struct Trace {
    pub generation: u64,
    pub progress: Option<tokio::sync::watch::Sender<String>>,
    pub id: u64,
    pub doc: Document,
    pub redirects: u32,
    pub pid: u32,
    pub process: Option<String>,
    pub fatal: bool,
    pub scripts: u32,
    pub responses: u32,
    pub call_started: Option<Instant>,
    pub last_ms: u128,
    pub total_ms: u128,
    pub pending: Option<&'static str>,
    pub graphql: Option<GraphqlDiagnostic>,
    pub nav_ms: Option<u128>,
    pub navigation_started: Option<Instant>,
}

impl Trace {
    // Persist only a sanitized checkpoint outside the apartment. If a
    // synchronous COM call stalls, the outer deadline can still report it.
    pub fn checkpoint(&self, stage: &'static str) {
        if let Some(sender) = &self.progress {
            sender.send_replace(format!("last_stage={stage} {}", self.summary()));
        }
    }

    pub fn navigate(&mut self, doc: Document) {
        self.navigation_started.get_or_insert_with(Instant::now);
        self.generation += 1;
        self.doc = doc;
        self.nav_ms = None;
        self.pending = None;
        self.graphql = None;
        if let Some(started) = self.call_started.take() {
            log::debug!(
                "WebView2 check={} script={} event=superseded elapsed_ms={}",
                self.id,
                self.scripts,
                started.elapsed().as_millis()
            );
        }
        self.checkpoint("navigation");
    }

    pub fn script_started(&mut self) {
        self.scripts += 1;
        self.call_started = Some(Instant::now());
        log::debug!(
            "WebView2 check={} nav={} script={} event=sent",
            self.id,
            self.doc.id,
            self.scripts
        );
    }

    pub fn script_returned(&mut self, value: &Result<String>) {
        self.responses += 1;
        self.last_ms = self
            .call_started
            .take()
            .map_or(0, |t| t.elapsed().as_millis());
        self.total_ms += self.last_ms;
        log::debug!(
            "WebView2 check={} nav={} script={} event=callback elapsed_ms={} ok={}",
            self.id,
            self.doc.id,
            self.scripts,
            self.last_ms,
            value.is_ok()
        );
    }

    pub fn payload(&mut self, raw: &str, site: Site) -> Option<&'static str> {
        if site == Site::Epic
            && let Some(diag) = graphql_diagnostic(raw)
        {
            if self.graphql != Some(diag) {
                log::debug!("Epic check={} script={} {diag}", self.id, self.scripts);
            }
            self.graphql = Some(diag);
        }
        let pending = pending_reason(raw);
        if pending.is_some() && self.pending != pending {
            self.pending = pending;
            log::debug!(
                "WebView2 check={} stage=await-content pending={}",
                self.id,
                pending.unwrap_or_default()
            );
        }
        pending
    }

    pub fn summary(&self) -> String {
        let doc = &self.doc;
        let web = doc.web.map_or_else(
            || "unobserved".to_owned(),
            |code| format!("{}({})", web_name(code), code.0),
        );
        let graphql = self.graphql.map_or_else(String::new, |v| format!(" {v}"));
        let unclassified = doc.unclassified.map_or_else(String::new, |(status, cf)| {
            format!(" unclassified_http={status} unclassified_cf={}", cf.label())
        });
        format!(
            "check={} pid={} nav={} policy={} redirects={} completed={} nav_ms={} web_error={} http={} cf={} process={} scripts={} callbacks={} script_ms={} last_ms={} in_flight={} wait_ms={} last_pending={}{}{unclassified}",
            self.id,
            self.pid,
            doc.id,
            doc.policy,
            self.redirects,
            doc.completed,
            self.nav_ms
                .or_else(|| {
                    Some(
                        doc.finished_at?
                            .saturating_duration_since(self.navigation_started?)
                            .as_millis(),
                    )
                })
                .map_or_else(|| "unknown".into(), |ms| ms.to_string()),
            web,
            doc.status(),
            doc.mitigation().label(),
            self.process.as_deref().unwrap_or("no-failure-observed"),
            self.scripts,
            self.responses,
            self.total_ms,
            self.last_ms,
            self.call_started.is_some(),
            self.call_started.map_or(0, |t| t.elapsed().as_millis()),
            self.pending.unwrap_or("none"),
            graphql
        )
    }
}

fn web_name(status: COREWEBVIEW2_WEB_ERROR_STATUS) -> &'static str {
    match status {
        COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED => "dns",
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT => "tls-name",
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED => "tls-expired",
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID => "tls-invalid",
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED => "tls-revoked",
        COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS => "tls-client",
        COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT => "timeout",
        COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT => "cannot-connect",
        COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED => "connection-aborted",
        COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET => "connection-reset",
        COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED => "disconnected",
        COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE => "unreachable",
        COREWEBVIEW2_WEB_ERROR_STATUS_ERROR_HTTP_INVALID_SERVER_RESPONSE => "invalid-http-response",
        COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED => "cancelled",
        COREWEBVIEW2_WEB_ERROR_STATUS_REDIRECT_FAILED => "redirect",
        COREWEBVIEW2_WEB_ERROR_STATUS_VALID_AUTHENTICATION_CREDENTIALS_REQUIRED => "authentication",
        COREWEBVIEW2_WEB_ERROR_STATUS_VALID_PROXY_AUTHENTICATION_REQUIRED => "proxy-authentication",
        COREWEBVIEW2_WEB_ERROR_STATUS_UNEXPECTED_ERROR => "unexpected",
        _ => "unknown",
    }
}

// Obtain only the challenge marker. Access denied or missing response
// metadata must not be reported as a negative observation.
fn challenge(headers: &ICoreWebView2HttpResponseHeaders) -> Result<Mitigation> {
    let mut present = Default::default();
    let mut value = PWSTR::null();
    // SAFETY: headers and all returned strings belong to this callback's STA.
    unsafe {
        headers.Contains(w!("cf-mitigated"), &mut present)?;
        if !present.as_bool() {
            return Ok(Mitigation::Absent);
        }
        headers.GetHeader(w!("cf-mitigated"), &mut value)?;
        Ok(
            if take_pwstr(value).trim().eq_ignore_ascii_case("challenge") {
                Mitigation::Challenge
            } else {
                Mitigation::Absent
            },
        )
    }
}

fn http_status(status: i32) -> u16 {
    if (100..=599).contains(&status) {
        status as u16
    } else {
        0
    }
}

fn observe_response(
    trace: &RefCell<Trace>,
    event: &ICoreWebView2WebResourceResponseReceivedEventArgs,
    site: Site,
) -> Result<()> {
    // SAFETY: use only the request and response for this event on its STA.
    unsafe {
        let request = event.Request()?;
        let mut uri = PWSTR::null();
        request.Uri(&mut uri)?;
        let uri = take_pwstr(uri);
        let graphql = site == Site::Epic && uri == "https://store.epicgames.com/graphql";
        if !graphql && uri != trace.borrow().doc.uri {
            return Ok(());
        }
        let response = event.Response()?;
        let mut status = 0;
        response.StatusCode(&mut status)?;
        let http = http_status(status);
        let cf = response
            .Headers()
            .and_then(|headers| challenge(&headers))
            .unwrap_or_default();
        if graphql {
            // The storefront itself calls this endpoint too. Only the
            // reader's own request metadata belongs in the failure summary.
            let trace = trace.borrow();
            log::debug!(
                "WebView2 check={} nav={} resource=page-graphql http={http} cf={}",
                trace.id,
                trace.doc.id,
                cf.label()
            );
        } else {
            let headers = request.Headers()?;
            let mut present = Default::default();
            headers.Contains(w!("Sec-Fetch-Dest"), &mut present)?;
            let dest = if present.as_bool() {
                let mut dest = PWSTR::null();
                headers.GetHeader(w!("Sec-Fetch-Dest"), &mut dest)?;
                take_pwstr(dest)
            } else {
                String::new()
            };
            let mut trace = trace.borrow_mut();
            trace.doc.observe(&uri, &dest, http, cf);
            if dest == "document" {
                log::debug!(
                    "WebView2 check={} nav={} resource=document http={http} cf={}",
                    trace.id,
                    trace.doc.id,
                    cf.label()
                );
            }
        }
        Ok(())
    }
}

fn process_name(kind: COREWEBVIEW2_PROCESS_FAILED_KIND) -> &'static str {
    match kind {
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_UNRESPONSIVE => "renderer-unresponsive",
        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => "renderer-exited",
        COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => "browser-exited",
        COREWEBVIEW2_PROCESS_FAILED_KIND_GPU_PROCESS_EXITED => "gpu-exited",
        COREWEBVIEW2_PROCESS_FAILED_KIND_FRAME_RENDER_PROCESS_EXITED => "frame-exited",
        COREWEBVIEW2_PROCESS_FAILED_KIND_UTILITY_PROCESS_EXITED => "utility-exited",
        _ => "other",
    }
}

pub(super) fn observe(view: &ICoreWebView2, site: Site, trace: Rc<RefCell<Trace>>) -> Result<()> {
    let mut token = 0;
    let responses = trace.clone();
    let processes = trace.clone();
    // SAFETY: WebView2 calls all handlers on this STA. No handler retains
    // the browser, executes script, or borrows state across a COM call.
    unsafe {
        view.cast::<ICoreWebView2_2>()?
            .add_WebResourceResponseReceived(
                &WebResourceResponseReceivedEventHandler::create(Box::new(move |_, event| {
                    if let Some(event) = event
                        && let Err(error) = observe_response(&responses, &event, site)
                    {
                        log::debug!(
                            "WebView2 check={} stage=response-metadata code={}",
                            responses.borrow().id,
                            error.code()
                        );
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        view.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, event| {
                if let Some(event) = event {
                    let mut kind = COREWEBVIEW2_PROCESS_FAILED_KIND_UNKNOWN_PROCESS_EXITED;
                    event.ProcessFailedKind(&mut kind)?;
                    let mut reason = COREWEBVIEW2_PROCESS_FAILED_REASON(-1);
                    let mut code = 0;
                    let exit = event
                        .cast::<ICoreWebView2ProcessFailedEventArgs2>()
                        .ok()
                        .and_then(|details| {
                            let _ = details.Reason(&mut reason);
                            details.ExitCode(&mut code).ok().map(|_| code)
                        });
                    let mut trace = processes.borrow_mut();
                    let name = process_name(kind);
                    let detail = format!(
                        "{name}({}) process_reason={} exit_code={exit:?}",
                        kind.0, reason.0
                    );
                    log::warn!(
                        "WebView2 check={} nav={} event=process-failed process={detail}",
                        trace.id,
                        trace.doc.id
                    );
                    // GPU and subframe processes can be recovered by the runtime.
                    if !trace.fatal {
                        trace.process = Some(detail);
                    }
                    trace.fatal |= matches!(
                        kind,
                        COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED
                            | COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED
                    );
                }
                Ok(())
            })),
            &mut token,
        )?;
        view.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |_, event| {
                if let Some(event) = event {
                    let mut success = Default::default();
                    let mut web = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
                    let mut id = 0;
                    event.NavigationId(&mut id)?;
                    event.IsSuccess(&mut success)?;
                    let code = if success.as_bool() {
                        None
                    } else {
                        event.WebErrorStatus(&mut web).ok().map(|_| web)
                    };
                    let mut http = 0;
                    if let Ok(details) = event.cast::<ICoreWebView2NavigationCompletedEventArgs2>() {
                        let _ = details.HttpStatusCode(&mut http);
                    }
                    let mut trace = trace.borrow_mut();
                    let current = trace.doc.complete(id, success.as_bool(), code, http_status(http));
                    if current {
                        trace.checkpoint("navigation-completed");
                    }
                    log::debug!(
                        "WebView2 check={} nav={id} event=completed current={current} success={} web_error={:?} http={http}",
                        trace.id, success.as_bool(), code.map(|value| value.0)
                    );
                }
                Ok(())
            })), &mut token)?;
    }
    Ok(())
}
