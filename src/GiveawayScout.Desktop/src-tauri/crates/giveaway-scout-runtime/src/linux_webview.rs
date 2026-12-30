//! A private Chromium Snap session per read. No shared profile or listening port.
use std::{os::unix::fs::PermissionsExt, path::Path, process::Stdio, time::Duration};

use giveaway_scout_core::{SourceFailureReason, fanatical_game_slug};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    sync::Semaphore,
    time::{Instant, timeout_at},
};

use crate::epic_catalog::{HOME, is_store_page};

const PYTHON: &str = "/usr/bin/python3";
const READER: &str = include_str!("../../../../../../scripts/linux-chromium/chromium-reader.py");
const FANATICAL: &str = "https://www.fanatical.com/en/all-games";
const MAX_RESULT: usize = 65_536;
static FANATICAL_QUEUE: Semaphore = Semaphore::const_new(1);
static EPIC_QUEUE: Semaphore = Semaphore::const_new(1);

pub(super) fn available() -> bool {
    executable(PYTHON)
        && executable("/snap/bin/chromium")
        && Path::new("/snap/chromium/current/meta/snap.yaml").is_file()
}

fn executable(path: &str) -> bool {
    Path::new(path)
        .metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReadError {
    Deadline,
    Connection,
    Http { status: u16, challenge: bool },
    InvalidResult,
    Unavailable,
}

impl ReadError {
    pub(super) fn reason(self) -> SourceFailureReason {
        match self {
            Self::Deadline => SourceFailureReason::Timeout,
            Self::Connection => SourceFailureReason::Connection,
            Self::Http {
                status,
                challenge: true,
            } => SourceFailureReason::CloudflareChallenge { status },
            Self::Http { status, .. } => SourceFailureReason::Http { status },
            Self::InvalidResult => SourceFailureReason::InvalidFeed,
            Self::Unavailable => SourceFailureReason::Unknown,
        }
    }
}

fn request(url: &str) -> Option<(&'static Semaphore, u64)> {
    match url {
        HOME => Some((&EPIC_QUEUE, 90)),
        FANATICAL => Some((&FANATICAL_QUEUE, 22)),
        _ => {
            let slug = fanatical_game_slug(url)?;
            (slug.len() <= 256 && url == format!("https://www.fanatical.com/en/game/{slug}"))
                .then_some((&FANATICAL_QUEUE, 15))
        }
    }
}

// Re-check the actual final document at the host boundary. Neither the URI nor
// data from the web page is ever written to Scout's diagnostic log.
fn validate(expected: &str, output: &[u8]) -> Result<String, ReadError> {
    let (url, json) = std::str::from_utf8(output)
        .ok()
        .and_then(|s| s.split_once('\n'))
        .ok_or(ReadError::InvalidResult)?;
    let allowed = match expected {
        HOME => is_store_page(url, expected),
        _ => url
            .split(['?', '#'])
            .next()
            .is_some_and(|p| p.trim_end_matches('/') == expected),
    };
    let json = json.trim();
    if !allowed || url.len() > 4096 || json.len() > MAX_RESULT {
        return Err(ReadError::InvalidResult);
    }
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|_| ReadError::InvalidResult)?;
    if !value.is_object() || value.get("pending").is_some() {
        return Err(ReadError::InvalidResult);
    }
    Ok(json.to_owned())
}

// process_group(0) makes the helper leader of a fresh group. On cancellation
// stop its Chromium children as well, before removing the profile.
struct Reader(Child);

impl Drop for Reader {
    fn drop(&mut self) {
        if let Some(pid) = self.0.id().filter(|pid| *pid > 1) {
            // SAFETY: this is our unreaped child's own process group.
            unsafe { libc::killpg(pid as libc::pid_t, libc::SIGKILL) };
        }
    }
}

async fn inspect(
    helper: &str,
    parent: &Path,
    url: &str,
    script: &str,
    deadline: Instant,
) -> Result<String, ReadError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining < Duration::from_secs(1) {
        return Err(ReadError::Deadline);
    }
    let profile = tempfile::Builder::new()
        .prefix("scout-browser-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)
        .map_err(|_| ReadError::Unavailable)?;
    let mut command = Command::new(PYTHON);
    command
        .args(["-I", "-c", helper])
        .arg(url)
        .arg(remaining.as_millis().saturating_sub(800).to_string())
        .current_dir(profile.path())
        .process_group(0)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env_clear()
        .env("LANG", "C.UTF-8")
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", profile.path())
        .env("XDG_RUNTIME_DIR", profile.path())
        .env("XDG_CACHE_HOME", profile.path().join("cache"))
        .env("XDG_DATA_HOME", profile.path().join("data"))
        .env("XDG_CONFIG_HOME", profile.path().join("config"));
    let mut child = Reader(command.spawn().map_err(|_| ReadError::Unavailable)?);
    let mut input = child.0.stdin.take().ok_or(ReadError::Unavailable)?;
    input
        .write_all(script.as_bytes())
        .await
        .map_err(|_| ReadError::Unavailable)?;
    drop(input);
    let mut output = Vec::new();
    child
        .0
        .stdout
        .take()
        .ok_or(ReadError::Unavailable)?
        .take((MAX_RESULT + 4096 + 3) as u64)
        .read_to_end(&mut output)
        .await
        .map_err(|_| ReadError::Unavailable)?;
    if output.len() > MAX_RESULT + 4096 + 2 {
        return Err(ReadError::InvalidResult);
    }
    let status = child.0.wait().await.map_err(|_| ReadError::Unavailable)?;
    match status.code() {
        Some(0) => validate(url, &output),
        Some(65) => Err(ReadError::InvalidResult),
        Some(68) => Err(ReadError::Connection),
        Some(75) => Err(ReadError::Deadline),
        Some(code @ 77..=80) => Err(ReadError::Http {
            status: if code % 2 == 1 { 403 } else { 429 },
            challenge: code >= 79,
        }),
        Some(81) => {
            let status = std::str::from_utf8(&output)
                .ok()
                .and_then(|s| s.trim().parse::<u16>().ok())
                .filter(|s| (400..=599).contains(s))
                .ok_or(ReadError::InvalidResult)?;
            Err(ReadError::Http {
                status,
                challenge: false,
            })
        }
        _ => Err(ReadError::Unavailable),
    }
}

pub(super) async fn read(
    url: String,
    script: String,
    deadline: Instant,
) -> Result<String, ReadError> {
    let (queue, seconds) = request(&url).ok_or(ReadError::InvalidResult)?;
    if !available() {
        return Err(ReadError::Unavailable);
    }
    let _permit = timeout_at(deadline, queue.acquire())
        .await
        .map_err(|_| ReadError::Deadline)?
        .map_err(|_| ReadError::Unavailable)?;
    let end = deadline.min(Instant::now() + Duration::from_secs(seconds));
    // The Snap has its own /tmp. Only this shared directory is visible to
    // both the launching process and the confined browser, even on Server.
    let parent = std::env::home_dir()
        .filter(|home| home.is_absolute())
        .ok_or(ReadError::Unavailable)?
        .join("snap/chromium/common");
    std::fs::create_dir_all(&parent).map_err(|_| ReadError::Unavailable)?;
    timeout_at(end, inspect(READER, &parent, &url, &script, end))
        .await
        .map_err(|_| ReadError::Deadline)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn helper_receives_only_the_isolated_profile_and_script() {
        let directory = tempfile::tempdir().unwrap();
        let helper = r#"import os, sys
assert os.getcwd() == os.environ["HOME"]
assert "DISPLAY" not in os.environ and "WAYLAND_DISPLAY" not in os.environ
assert sys.stdin.read() == "fixture"
assert sys.flags.isolated
print(sys.argv[1])
print('{"verified":true}')"#;
        let until = Instant::now() + Duration::from_secs(5);
        assert_eq!(
            inspect(helper, directory.path(), FANATICAL, "fixture", until)
                .await
                .unwrap(),
            r#"{"verified":true}"#
        );
        assert_eq!(directory.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn only_known_entry_points_are_accepted() {
        assert_eq!(request(HOME).unwrap().1, 90);
        for url in [FANATICAL, "https://www.fanatical.com/en/game/breathedge"] {
            assert!(request(url).is_some());
        }
        for url in [
            "https://www.fanatical.com/en/game/a?next=1",
            "https://www.fanatical.com/en/game/b/../a",
            "http://www.fanatical.com/en/all-games",
            "https://store.epicgames.com/auth/login",
            "https://store.epicgames.com/browse",
            "https://store.epicgames.com/en-US/p/bunnyhop-a179fb",
            "https://example.com/",
        ] {
            assert!(request(url).is_none());
        }
    }

    #[tokio::test]
    async fn document_refusals_and_timeouts_are_reported_without_retries() {
        let directory = tempfile::tempdir().unwrap();
        let helper = "import sys; sys.exit(int(sys.stdin.read()))";
        let until = Instant::now() + Duration::from_secs(8);
        for (code, expected) in [
            ("0", ReadError::InvalidResult),
            ("65", ReadError::InvalidResult),
            ("68", ReadError::Connection),
            ("70", ReadError::Unavailable),
            ("75", ReadError::Deadline),
            ("81", ReadError::InvalidResult),
            (
                "77",
                ReadError::Http {
                    status: 403,
                    challenge: false,
                },
            ),
            (
                "78",
                ReadError::Http {
                    status: 429,
                    challenge: false,
                },
            ),
            (
                "79",
                ReadError::Http {
                    status: 403,
                    challenge: true,
                },
            ),
            (
                "80",
                ReadError::Http {
                    status: 429,
                    challenge: true,
                },
            ),
        ] {
            assert_eq!(
                inspect(helper, directory.path(), HOME, code, until).await,
                Err(expected)
            );
        }
        for status in [404, 500] {
            assert_eq!(
                inspect(
                    "import sys; print(sys.stdin.read()); sys.exit(81)",
                    directory.path(),
                    HOME,
                    &status.to_string(),
                    until,
                )
                .await,
                Err(ReadError::Http {
                    status,
                    challenge: false,
                })
            );
        }
        assert_eq!(
            inspect(helper, directory.path(), HOME, "0", Instant::now()).await,
            Err(ReadError::Deadline)
        );
        assert_eq!(directory.path().read_dir().unwrap().count(), 0);
    }

    #[tokio::test]
    async fn cancelled_read_removes_its_private_profile() {
        let directory = tempfile::tempdir().unwrap();
        let helper = "import time; time.sleep(20)";
        let now = Instant::now();
        let result = timeout_at(
            now + Duration::from_millis(120),
            inspect(
                helper,
                directory.path(),
                HOME,
                "fixture",
                now + Duration::from_secs(5),
            ),
        )
        .await;
        assert!(result.is_err());
        assert_eq!(directory.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn distinct_product_and_auth_redirects_are_never_inspected() {
        let response = |url: &str| format!("{url}\n{{\"ok\":true}}");
        assert!(validate(HOME, response("https://store.epicgames.com/").as_bytes()).is_ok());
        for url in [
            "https://store.epicgames.com/auth/login",
            "https://store.epicgames.com/en-US/browse",
            "https://store.epicgames.com/en-US/p/bunnyhop-a179fb",
        ] {
            assert!(validate(HOME, response(url).as_bytes()).is_err());
        }
        assert!(
            validate(
                "https://www.fanatical.com/en/game/a",
                response("https://www.fanatical.com/en/game/b").as_bytes()
            )
            .is_err()
        );
        assert!(
            validate(
                FANATICAL,
                format!("{FANATICAL}\n{{\"pending\":\"grid\"}}").as_bytes()
            )
            .is_err()
        );
        assert!(
            validate(
                HOME,
                format!("{HOME}\n{{\"x\":\"{}\"}}", "x".repeat(MAX_RESULT)).as_bytes()
            )
            .is_err()
        );
    }
}
