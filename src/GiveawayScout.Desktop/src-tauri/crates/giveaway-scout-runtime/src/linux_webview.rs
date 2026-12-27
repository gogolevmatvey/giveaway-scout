//! Optional, out-of-process Linux readers. No WebKit/GTK linkage in Scout itself.
use std::{os::unix::fs::PermissionsExt, path::Path, process::Stdio, time::Duration};

use giveaway_scout_core::{SourceFailureReason, fanatical_game_slug};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    sync::Semaphore,
    time::{Instant, timeout_at},
};

use crate::epic_catalog::{CATALOG, HOME, is_store_page};

const WPE: &str = "/usr/lib/giveaway-scout/wpe-reader";
const CHROMIUM: &str = "/usr/lib/giveaway-scout/chromium-reader";
const FANATICAL: &str = "https://www.fanatical.com/en/all-games";
const MAX_RESULT: usize = 65_536;
static FANATICAL_QUEUE: Semaphore = Semaphore::const_new(1);
static EPIC_QUEUE: Semaphore = Semaphore::const_new(1);

pub(super) fn available() -> bool {
    executable(WPE)
}

fn executable(path: &str) -> bool {
    Path::new(path)
        .metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReadError {
    Timeout,
    Connection,
    Http(u16),
    InvalidResult,
    Unavailable,
    Incompatible,
}

impl ReadError {
    pub(super) fn reason(self) -> SourceFailureReason {
        match self {
            Self::Timeout => SourceFailureReason::Timeout,
            Self::Connection => SourceFailureReason::Connection,
            Self::Http(status) => SourceFailureReason::Http { status },
            Self::InvalidResult => SourceFailureReason::InvalidFeed,
            Self::Unavailable | Self::Incompatible => SourceFailureReason::Unknown,
        }
    }
}

fn request(url: &str) -> Option<(&'static Semaphore, u64)> {
    match url {
        CATALOG => Some((&EPIC_QUEUE, 35)),
        HOME => Some((&EPIC_QUEUE, 24)),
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
        CATALOG | HOME => is_store_page(url, expected),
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
// stop its WebKit network/render processes as well, before removing the profile.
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
    url: &str,
    script: &str,
    deadline: Instant,
) -> Result<String, ReadError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining < Duration::from_millis(500) {
        return Err(ReadError::Timeout);
    }
    let profile = tempfile::Builder::new()
        .prefix("scout-browser-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .map_err(|_| ReadError::Unavailable)?;
    let mut command = Command::new(helper);
    command
        .arg(url)
        .arg(remaining.as_millis().saturating_sub(250).to_string())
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
        Some(69) => Err(ReadError::Incompatible),
        Some(75) => Err(ReadError::Timeout),
        Some(77) => Err(ReadError::Http(403)),
        Some(78) => Err(ReadError::Http(429)),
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
        .map_err(|_| ReadError::Timeout)?
        .map_err(|_| ReadError::Unavailable)?;
    let end = deadline.min(Instant::now() + Duration::from_secs(seconds));
    read_with_readers(WPE, CHROMIUM, &url, &script, end).await
}

async fn read_with_readers(
    wpe: &str,
    chromium: &str,
    url: &str,
    script: &str,
    end: Instant,
) -> Result<String, ReadError> {
    timeout_at(end, async {
        match inspect(wpe, url, script, end).await {
            // Only a missing browser feature may select Chromium. A site
            // error, denied redirect, challenge, or timeout never triggers it.
            Err(ReadError::Incompatible) if executable(chromium) => {
                log::info!("WPE lacks a required browser feature, trying Chromium");
                inspect(chromium, url, script, end).await
            }
            result => result,
        }
    })
    .await
    .map_err(|_| ReadError::Timeout)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn helper_receives_only_the_isolated_profile_and_script() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("reader");
        std::fs::write(
            &path,
            r#"#!/bin/sh
set -eu
test "$HOME" = "$PWD"
test -z "${DISPLAY-}${WAYLAND_DISPLAY-}"
test "$(cat)" = fixture
printf '%s\n{"verified":true}\n' "$1"
"#,
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        assert_eq!(
            inspect(path.to_str().unwrap(), FANATICAL, "fixture", until)
                .await
                .unwrap(),
            r#"{"verified":true}"#
        );
        std::fs::write(&path, "#!/bin/sh\ncat >/dev/null\nexit 69\n").unwrap();
        assert_eq!(
            inspect(path.to_str().unwrap(), FANATICAL, "fixture", until).await,
            Err(ReadError::Incompatible)
        );
    }

    #[test]
    fn only_known_entry_points_are_accepted() {
        for url in [
            CATALOG,
            HOME,
            FANATICAL,
            "https://www.fanatical.com/en/game/breathedge",
        ] {
            assert!(request(url).is_some());
        }
        for url in [
            "https://www.fanatical.com/en/game/a?next=1",
            "https://www.fanatical.com/en/game/b/../a",
            "http://www.fanatical.com/en/all-games",
            "https://store.epicgames.com/auth/login",
            "https://example.com/",
        ] {
            assert!(request(url).is_none());
        }
    }

    #[tokio::test]
    async fn only_missing_web_apis_can_trigger_chromium() {
        let directory = tempfile::tempdir().unwrap();
        let reader = |name: &str, body: &str| {
            let path = directory.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            path.to_str().unwrap().to_owned()
        };
        let wpe = reader("wpe", r#"exit "$(cat)""#);
        let chromium = reader(
            "chromium",
            r#"cat >/dev/null
printf '%s\n{"fallback":true}\n' "$1""#,
        );
        let until = Instant::now() + Duration::from_secs(8);
        for (code, expected) in [
            ("0", ReadError::InvalidResult),
            ("65", ReadError::InvalidResult),
            ("68", ReadError::Connection),
            ("70", ReadError::Unavailable),
            ("75", ReadError::Timeout),
            ("77", ReadError::Http(403)),
            ("78", ReadError::Http(429)),
        ] {
            assert_eq!(
                read_with_readers(&wpe, &chromium, CATALOG, code, until).await,
                Err(expected)
            );
        }
        assert_eq!(
            read_with_readers(&wpe, &chromium, CATALOG, "69", until)
                .await
                .unwrap(),
            r#"{"fallback":true}"#
        );
        assert_eq!(
            read_with_readers(&wpe, "missing-reader", CATALOG, "69", until).await,
            Err(ReadError::Incompatible)
        );
        assert_eq!(
            read_with_readers(&wpe, &chromium, CATALOG, "69", Instant::now()).await,
            Err(ReadError::Timeout)
        );
    }

    #[test]
    fn distinct_product_and_auth_redirects_are_never_inspected() {
        let response = |url: &str| format!("{url}\n{{\"ok\":true}}");
        assert!(
            validate(
                CATALOG,
                response("https://store.epicgames.com/en-US/browse").as_bytes()
            )
            .is_ok()
        );
        assert!(
            validate(
                CATALOG,
                response("https://store.epicgames.com/auth/login").as_bytes()
            )
            .is_err()
        );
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
