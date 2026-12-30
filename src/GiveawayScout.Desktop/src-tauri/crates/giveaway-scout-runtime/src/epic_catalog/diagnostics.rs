//! Never forward text supplied by a store page to the log.
use std::fmt;

use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GraphqlDiagnostic {
    result: &'static str,
    stage: &'static str,
    request: u8,
    http: Option<u16>,
    challenge: Option<bool>,
    ms: u32,
}

impl GraphqlDiagnostic {
    pub(crate) fn is_failure(&self) -> bool {
        !matches!(self.result, "pending" | "loaded")
    }
}

impl fmt::Display for GraphqlDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "graphql_result={}", self.result)?;
        // Successful results carry no trace. HTTP details come from WebView2 events.
        if self.request == 0 {
            return Ok(());
        }
        write!(
            f,
            " graphql_stage={} graphql_request={} graphql_ms={}",
            self.stage, self.request, self.ms,
        )?;
        match self.http {
            Some(status) => write!(f, " graphql_http={status}")?,
            None => f.write_str(" graphql_http=unknown")?,
        }
        let cf = match self.challenge {
            Some(true) => "challenge",
            Some(false) => "no-challenge",
            None => "unknown",
        };
        write!(f, " graphql_cf={cf}")
    }
}

pub(crate) fn graphql_diagnostic(raw: &str) -> Option<GraphqlDiagnostic> {
    #[derive(Deserialize)]
    struct Observation<'a> {
        status: Option<&'a str>,
        pending: Option<&'a str>,
        #[serde(borrow)]
        graphql: Option<Trace<'a>>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Trace<'a> {
        stage: &'a str,
        request: u8,
        http: Option<u16>,
        challenge: Option<bool>,
        ms: u32,
    }

    let report: Observation<'_> = serde_json::from_str(raw).ok()?;
    let result = match (report.status, report.pending) {
        (None, Some("regional-catalogue")) => "pending",
        (Some("loaded"), None) => "loaded",
        (Some("timeout"), None) => "timeout",
        (Some("connection"), None) => "connection",
        (Some("challenge"), None) => "challenge",
        (Some("failed"), None) => "failed",
        (Some("invalid"), None) => "invalid",
        _ => return None,
    };
    let mut diagnostic = GraphqlDiagnostic {
        result,
        stage: "unknown",
        request: 0,
        ms: 0,
        http: None,
        challenge: None,
    };
    if let Some(trace) = report.graphql {
        if result == "loaded" {
            return None;
        }
        diagnostic.stage = ["fetch", "headers", "body", "size", "json", "validate"]
            .into_iter()
            .find(|&stage| stage == trace.stage)?;
        // At most eight batches of eight products.
        if !(1..=8).contains(&trace.request)
            || trace.http.is_some_and(|s| !(100..=599).contains(&s))
        {
            return None;
        }
        diagnostic.request = trace.request;
        diagnostic.ms = trace.ms;
        diagnostic.http = trace.http;
        diagnostic.challenge = trace.http.and(trace.challenge);
    }
    Some(diagnostic)
}
