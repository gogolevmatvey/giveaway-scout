//! The system helper owns APT policy, package selection and signature checks.
//! Only the exact version and SHA-256 shown by the last check can be requested.
use super::{Check, Phase};
use serde::Deserialize;
use std::{collections::BTreeMap, process::Stdio};
use tokio::process::Command;

const HELPER: &str = "/usr/lib/giveaway-scout/scout-apt.py";

// Show the packaging revision even offline or with update checks disabled.
// The helper independently queries dpkg before offering or installing updates.
pub(super) fn package_version() -> Option<String> {
    let version = std::fs::read_to_string("/usr/lib/giveaway-scout/version").ok()?;
    let version = version.trim();
    version_ok(version).then(|| version.to_owned())
}

#[derive(Clone, Deserialize)]
pub struct Candidate {
    pub version: String,
    sha256: String,
    #[serde(rename = "notes", default)]
    pub notes_by_language: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Response {
    installed: String,
    #[serde(flatten)]
    status: Status,
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
enum Status {
    Available(Candidate),
    Current,
    Unconfigured,
    Held,
}

fn version_ok(version: &str) -> bool {
    version.len() <= 128
        && version.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".+:~-".contains(&b))
}

fn parse(data: &[u8]) -> Result<Check, String> {
    let response: Response = serde_json::from_slice(data).map_err(|e| e.to_string())?;
    if !version_ok(&response.installed) {
        return Err("Invalid installed DEB version".into());
    }
    let (phase, candidate) = match response.status {
        Status::Current => (Phase::Current, None),
        Status::Unconfigured => (Phase::NoRepository, None),
        Status::Held => (Phase::Held, None),
        Status::Available(item) => {
            if !version_ok(&item.version)
                || item.version == response.installed
                || item.sha256.len() != 64
                || !item.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err("Invalid APT candidate".into());
            }
            (Phase::Available, Some(item))
        }
    };
    Ok(Check {
        candidate,
        phase,
        installed: response.installed,
    })
}

pub(super) async fn check() -> Result<Check, String> {
    let response = Command::new(HELPER)
        .arg("check")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if !response.status.success() {
        return Err(format!("APT check failed ({})", response.status));
    }
    parse(&response.stdout)
}

pub(super) async fn install(item: &Candidate) -> Result<Phase, String> {
    // Let the system authentication agent ask for credentials. Do not start a
    // textual prompt in an invisible terminal, or kill a running dpkg on exit.
    let status = Command::new("/usr/bin/pkexec")
        .args([
            "--disable-internal-agent",
            HELPER,
            "install",
            &item.version,
            &item.sha256,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .map_err(|e| e.to_string())?;
    match status.code() {
        Some(0) => Ok(Phase::RestartRequired),
        Some(126) => Ok(Phase::Available),
        Some(127) => Ok(Phase::AuthorizationRequired),
        _ => Err(format!("APT installation failed ({status})")),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Change, UpdateUi};
    use super::*;

    #[test]
    fn dismissed_cancelled_and_installed_states_are_distinct() {
        let mut ui = UpdateUi::new(true);
        let reply = serde_json::json!({
            "installed":"1.5.0-1","status":"available","sha256":"e".repeat(64),
            "version":"1.5.0-2","notes":{"en":"Fallback"}
        });
        let result = parse(reply.to_string().as_bytes()).unwrap();
        assert!(!ui.apply(Change::Checked(0, Ok((Box::new(result), false)))));
        assert_eq!(ui.notes(true), Some("Fallback"));
        assert_eq!(ui.installed_version, "1.5.0-1");
        ui.apply(Change::Dismissed("1.5.0-1".into()));
        assert!(!ui.dismissed);
        ui.apply(Change::Dismissed("1.5.0-2".into()));
        assert!(ui.dismissed);
        assert!(!ui.apply(Change::AptInstalled(Ok(Phase::Available))));
        assert!(ui.candidate.is_some());
        assert!(!ui.apply(Change::AptInstalled(Ok(Phase::RestartRequired))));
        assert!(ui.candidate.is_none());
        assert_eq!(ui.phase, Phase::RestartRequired);
        assert_eq!(ui.installed_version, "1.5.0-2");
    }

    #[test]
    fn signed_package_revision_and_localized_notes() {
        let mut reply = serde_json::json!({
            "installed":"1.5.0~test1", "status":"available",
            "version":"1.5.0~test2", "sha256":"d".repeat(64),
            "notes":{"ru":"Исправления", "en":"Fixes"}
        });
        let checked = parse(reply.to_string().as_bytes()).unwrap();
        assert_eq!(checked.installed, "1.5.0~test1");
        let found = checked.candidate.unwrap();
        assert_eq!(found.version, "1.5.0~test2");
        assert_eq!(found.notes_by_language["ru"], "Исправления");
        reply["version"] = "--help".into();
        assert!(parse(reply.to_string().as_bytes()).is_err());
        reply["version"] = "1.5.0-2".into();
        reply["sha256"] = "".into();
        assert!(parse(reply.to_string().as_bytes()).is_err());
    }

    #[test]
    fn only_a_successful_check_means_up_to_date() {
        for (status, phase) in [
            ("held", Phase::Held),
            ("unconfigured", Phase::NoRepository),
            ("current", Phase::Current),
        ] {
            let reply = serde_json::json!({"installed":"1:2.0-4", "status":status});
            let checked = parse(reply.to_string().as_bytes()).unwrap();
            assert_eq!(checked.phase, phase);
            assert!(checked.candidate.is_none());
        }
        assert!(parse(b"{}").is_err());
    }
}
