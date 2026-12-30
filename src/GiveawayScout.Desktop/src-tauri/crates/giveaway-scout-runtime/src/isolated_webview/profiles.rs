//! Every slot leases a unique WebView2 data folder. The lease lives outside
//! the folder, so a crash or a partial delete cannot erase ownership evidence.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{OnceLock, mpsc},
    time::{Duration, Instant, SystemTime},
};

use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_INVALID_PARAMETER, ERROR_SHARING_VIOLATION, FILETIME, WAIT_OBJECT_0,
            WAIT_TIMEOUT,
        },
        System::Threading::{
            GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            WaitForSingleObject,
        },
    },
    core::{GUID, HRESULT},
};

use super::Site;

const SLOTS: usize = 8;
const SWEEP: Duration = Duration::from_secs(300);
const QUIET: Duration = Duration::from_secs(30);
const RETRY_SECONDS: [u64; 3] = [5, 30, 120];
const FILE_SHARE_DELETE: u32 = 4;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

fn root() -> PathBuf {
    std::env::temp_dir().join("GiveawayScout").join("WebView2")
}

fn plain(path: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other("profile reparse point"));
    }
    Ok(meta)
}

fn validate_root(root: &Path) -> io::Result<()> {
    if !root.is_absolute() {
        return Err(io::Error::other("relative profile root"));
    }
    for path in root.ancestors() {
        if !plain(path)?.is_dir() {
            return Err(io::Error::other("invalid profile root"));
        }
    }
    Ok(())
}

// Check the whole tree before deleting anything. This also covers a crash
// during controller creation, before the PID could be recorded.
fn check_tree(path: &Path) -> io::Result<SystemTime> {
    let mut latest = SystemTime::UNIX_EPOCH;
    let mut dirs = vec![path.to_owned()];
    while let Some(dir) = dirs.pop() {
        let meta = plain(&dir)?;
        if !meta.is_dir() {
            return Err(io::Error::other("invalid profile directory"));
        }
        latest = latest.max(meta.modified()?);
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            let meta = plain(&path)?;
            latest = latest.max(meta.modified()?);
            if meta.is_dir() {
                dirs.push(path);
            } else {
                OpenOptions::new()
                    .read(true)
                    .share_mode(0)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(path)?;
            }
        }
    }
    Ok(latest)
}

// Avoid confusing a recycled PID with the original browser. An inaccessible
// process is not proof of exit; leave its profile alone and check later.
fn live_process_start(pid: u32) -> io::Result<Option<u64>> {
    // SAFETY: this is a query-only process handle. All outputs live through
    // the synchronous call and the handle is closed on every return path.
    unsafe {
        let process = match OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            false,
            pid,
        ) {
            Ok(process) => process,
            Err(error) if error.code() == HRESULT::from_win32(ERROR_INVALID_PARAMETER.0) => {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        let result = match WaitForSingleObject(process, 0) {
            WAIT_OBJECT_0 => Ok(None),
            WAIT_TIMEOUT => {
                let mut start = FILETIME::default();
                GetProcessTimes(
                    process,
                    &mut start,
                    &mut FILETIME::default(),
                    &mut FILETIME::default(),
                    &mut FILETIME::default(),
                )
                .map(|()| {
                    Some((u64::from(start.dwHighDateTime) << 32) | u64::from(start.dwLowDateTime))
                })
            }
            _ => Err(windows::core::Error::from_thread()),
        };
        let _ = CloseHandle(process);
        result.map_err(Into::into)
    }
}

// A lease supplies only typed numbers and the site. No path read from disk
// is ever passed to remove_dir_all.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Owner {
    epic: bool,
    check_id: u64,
    nonce: u128,
}

impl Owner {
    fn site(&self) -> Site {
        if self.epic {
            Site::Epic
        } else {
            Site::Fanatical
        }
    }

    fn directory(&self, root: &Path, slot: usize) -> PathBuf {
        let site = self.site().name().to_ascii_lowercase();
        root.join(format!("{site}-{slot}-{:032x}", self.nonce))
    }
}

fn marker(root: &Path, slot: usize) -> PathBuf {
    root.join(format!("slot-{slot}.scout-v1"))
}

pub(super) struct Profile {
    path: PathBuf,
    marker: PathBuf,
    lease: File,
    owner: Owner,
    browser: Option<(u32, u64)>,
    exited: bool,
    recovered: bool,
}

impl Profile {
    pub(super) fn create(site: Site, check_id: u64) -> io::Result<Self> {
        start();
        let root = root();
        validate_root(&std::env::temp_dir())?;
        for dir in [root.parent().unwrap(), &root] {
            match fs::create_dir(dir) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
            validate_root(dir)?;
        }
        Self::create_in(&root, site, check_id)
    }

    fn create_in(root: &Path, site: Site, check_id: u64) -> io::Result<Self> {
        validate_root(root)?;
        let owner = Owner {
            epic: site == Site::Epic,
            check_id,
            nonce: GUID::new()?.to_u128(),
        };
        let contents = serde_json::to_vec(&owner)?;
        for slot in 0..SLOTS {
            // CREATE_NEW bounds active + abandoned sessions across GUI and
            // CLI. Deny other readers/writers until removal of this lease.
            let marker = marker(root, slot);
            let mut lease = match OpenOptions::new()
                .write(true)
                .create_new(true)
                .share_mode(FILE_SHARE_DELETE)
                .open(&marker)
            {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            };
            let path = owner.directory(root, slot);
            if let Err(e) = lease
                .write_all(&contents)
                .and_then(|_| fs::create_dir(&path))
            {
                let _ = fs::remove_file(&marker);
                return Err(e);
            }
            return Ok(Self {
                path,
                marker,
                lease,
                owner,
                browser: None,
                exited: false,
                recovered: false,
            });
        }
        log::warn!(
            "{} check={check_id} stage=profile-capacity limit={SLOTS}",
            site.name()
        );
        Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "profile capacity exhausted",
        ))
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn browser_started(&mut self, pid: u32) -> io::Result<()> {
        if let Some(created) = live_process_start(pid)? {
            self.browser = Some((pid, created));
            // Never truncate the owner record. A short second record must
            // fail closed: it may represent a still-running browser.
            self.lease
                .write_all(format!("\n[{pid},{created}]\n").as_bytes())?;
        }
        Ok(())
    }

    fn recover(root: &Path, slot: usize) -> io::Result<Self> {
        validate_root(root)?;
        let marker = marker(root, slot);
        let mut lease = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&marker)?;
        let meta = lease.metadata()?;
        if !meta.is_file()
            || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || meta.len() > 512
        {
            return Err(io::Error::other("invalid profile lease"));
        }
        let mut contents = String::new();
        lease.read_to_string(&mut contents)?;
        let (owner, browser) = match contents.split_once('\n') {
            Some((owner, value)) => {
                let record = value
                    .strip_suffix('\n')
                    .ok_or_else(|| io::Error::other("incomplete browser record"))?;
                (owner, Some(serde_json::from_str(record)?))
            }
            None => (contents.as_str(), None),
        };
        let owner: Owner = serde_json::from_str(owner)?;
        log::debug!(
            "{} check={} stage=profile-recovered",
            owner.site().name(),
            owner.check_id
        );
        let path = owner.directory(root, slot);
        Ok(Self {
            path,
            marker,
            lease,
            owner,
            browser,
            exited: false,
            recovered: true,
        })
    }

    fn unknown_browser(&self) -> bool {
        !self.exited && self.browser.is_none()
    }

    // On a controller creation timeout the browser can still be launching.
    // Defer even an empty directory and restart the quiet period after writes.
    fn remove_at(&self, now: SystemTime) -> io::Result<Duration> {
        validate_root(self.path.parent().unwrap())?;
        let quiet_remaining =
            |last_write| QUIET.saturating_sub(now.duration_since(last_write).unwrap_or_default());
        if self.unknown_browser() {
            let wait = quiet_remaining(self.lease.metadata()?.modified()?);
            if !wait.is_zero() {
                return Ok(wait);
            }
        }
        if !self.exited
            && let Some((pid, created)) = self.browser
            && live_process_start(pid)? == Some(created)
        {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "browser still running",
            ));
        }
        // symlink_metadata also sees dangling reparse points. Never remove a
        // lease on an ambiguous or partly inaccessible tree.
        match plain(&self.path) {
            Ok(_) => {
                let latest = check_tree(&self.path)?;
                if self.unknown_browser() {
                    let wait = quiet_remaining(latest);
                    if !wait.is_zero() {
                        return Ok(wait);
                    }
                }
                fs::remove_dir_all(&self.path)?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        fs::remove_file(&self.marker)?;
        Ok(Duration::ZERO)
    }

    pub(super) fn finish(mut self, exited: bool) {
        self.exited = exited;
        // Preserve the start of the grace period across a host restart.
        if self.unknown_browser()
            && let Err(e) = self.lease.set_modified(SystemTime::now())
        {
            log::warn!(
                "{} check={} stage=profile-timestamp code={:?}",
                self.owner.site().name(),
                self.owner.check_id,
                e.raw_os_error()
            );
        }
        let mut job = Pending::new(self);
        if (job.next > Instant::now() || !job.attempt())
            && let Some(worker) = worker()
        {
            // On shutdown the lease remains on disk for the next process.
            let _ = worker.send(job);
        }
    }
}

struct Pending {
    profile: Profile,
    started: Instant,
    retry_base: Instant,
    next: Instant,
    attempts: usize,
}

impl Pending {
    fn new(profile: Profile) -> Self {
        let started = Instant::now();
        let next = if !profile.recovered && profile.unknown_browser() {
            started + QUIET
        } else {
            started
        };
        Self {
            profile,
            started,
            retry_base: next,
            next,
            attempts: 0,
        }
    }

    fn attempt(&mut self) -> bool {
        let name = self.profile.owner.site().name();
        let id = self.profile.owner.check_id;
        let result = self.profile.remove_at(SystemTime::now());
        if let Ok(wait) = result
            && !wait.is_zero()
        {
            self.next = Instant::now() + wait;
            self.retry_base = self.next;
            log::debug!(
                "{name} check={id} stage=profile-quiet wait_ms={}",
                wait.as_millis()
            );
            return false;
        }
        self.attempts += 1;
        let attempts = self.attempts;
        let elapsed = self.started.elapsed().as_millis();
        if let Err(e) = result {
            self.next = match RETRY_SECONDS.get(attempts - 1) {
                Some(&secs) => self.retry_base + Duration::from_secs(secs),
                None => Instant::now() + SWEEP,
            };
            log::warn!(
                "{name} check={id} stage=profile-cleanup deferred attempt={attempts} elapsed_ms={elapsed} kind={:?} code={:?}",
                e.kind(),
                e.raw_os_error()
            );
            false
        } else {
            let level = if attempts > 1 {
                log::Level::Warn
            } else if self.profile.recovered {
                log::Level::Info
            } else {
                log::Level::Debug
            };
            log::log!(
                level,
                "{name} check={id} stage=profile-removed attempts={attempts} elapsed_ms={elapsed} recovered={}",
                self.profile.recovered
            );
            true
        }
    }
}

pub(super) fn start() {
    let _ = worker();
}

fn worker() -> Option<&'static mpsc::Sender<Pending>> {
    static WORKER: OnceLock<Option<mpsc::Sender<Pending>>> = OnceLock::new();
    WORKER
        .get_or_init(|| {
            let (tx, rx) = mpsc::channel();
            match std::thread::Builder::new()
                .name("webview-profile-cleanup".into())
                .spawn(move || clean(root(), rx))
            {
                Ok(_) => Some(tx),
                Err(e) => {
                    log::warn!("WebView2 stage=profile-worker code={:?}", e.raw_os_error());
                    None
                }
            }
        })
        .as_ref()
}

fn clean(root: PathBuf, rx: mpsc::Receiver<Pending>) {
    let mut pending = Vec::new();
    let mut sweep = Instant::now();
    let mut startup = true;
    loop {
        if Instant::now() >= sweep {
            // Leases held by other processes, active workers or this queue
            // cannot be opened. No filename glob or recursive TEMP scan.
            if let Err(e) = validate_root(&root) {
                if startup && unexpected(&e) {
                    log::warn!(
                        "WebView2 stage=profile-root kind={:?} code={:?}",
                        e.kind(),
                        e.raw_os_error()
                    );
                }
            } else {
                for slot in 0..SLOTS {
                    match Profile::recover(&root, slot) {
                        Ok(profile) => pending.push(Pending::new(profile)),
                        Err(e) if startup && unexpected(&e) => {
                            log::warn!(
                                "WebView2 stage=profile-lease-invalid slot={slot} kind={:?} code={:?}",
                                e.kind(),
                                e.raw_os_error()
                            );
                        }
                        Err(_) => {}
                    }
                }
            }
            startup = false;
            sweep = Instant::now() + SWEEP;
        }
        pending.retain_mut(|job| job.next > Instant::now() || !job.attempt());
        let next = pending.iter().fold(sweep, |next, job| next.min(job.next));
        match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
            Ok(job) => pending.push(job),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn unexpected(error: &io::Error) -> bool {
    error.kind() != io::ErrorKind::NotFound
        && error.raw_os_error() != Some(ERROR_SHARING_VIOLATION.0 as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn startup(root: &Path) {
        let (tx, rx) = mpsc::channel();
        drop(tx);
        clean(root.to_owned(), rx);
    }

    fn assert_empty(root: &Path) {
        assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    }

    fn retired_browser(mut profile: Profile) {
        // Simulate an exited browser, with an old creation time for a reused PID.
        writeln!(profile.lease, "\n[{},1]", std::process::id()).unwrap();
    }

    #[test]
    fn unfinished_controller_keeps_its_lease_until_quiet_even_across_restart() {
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::create_in(root.path(), Site::Epic, 1).unwrap();
        let path = profile.path().to_owned();
        let job = Pending::new(profile);
        assert_eq!(job.next - job.started, QUIET);
        drop(job);
        startup(root.path());
        assert!(path.is_dir());
        let recovered = Profile::recover(root.path(), 0).unwrap();
        let now = SystemTime::now();
        let cache = path.join("cache");
        let writer = File::create(&cache).unwrap();
        assert!(recovered.remove_at(now + QUIET + QUIET).is_err());
        writer.set_modified(now + Duration::from_secs(20)).unwrap();
        drop(writer);
        assert!(!recovered.remove_at(now + QUIET).unwrap().is_zero());
        assert!(cache.is_file());
        assert!(recovered.remove_at(now + QUIET + QUIET).unwrap().is_zero());
        drop(recovered);
        assert_empty(root.path());
    }

    #[test]
    fn startup_reports_malformed_leases_but_skips_absent_and_busy_slots() {
        assert!(!unexpected(&io::ErrorKind::NotFound.into()));
        assert!(!unexpected(&io::Error::from_raw_os_error(32)));
        assert!(unexpected(&io::ErrorKind::InvalidData.into()));
    }

    #[test]
    fn one_hundred_isolated_sessions_leave_no_folders_or_leases() {
        let root = tempfile::tempdir().unwrap();
        let mut paths = std::collections::HashSet::new();
        for id in 0..100 {
            let site = if id % 2 == 0 {
                Site::Epic
            } else {
                Site::Fanatical
            };
            let mut profile = Profile::create_in(root.path(), site, id).unwrap();
            assert!(paths.insert(profile.path().to_owned()));
            let cache = profile.path().join("EBWebView/ShaderCache");
            fs::create_dir_all(&cache).unwrap();
            fs::write(cache.join("data_1"), b"cache").unwrap();
            profile.exited = true;
            assert!(profile.remove_at(SystemTime::now()).unwrap().is_zero());
        }
        assert_empty(root.path());
    }

    #[test]
    fn locked_files_defer_the_whole_profile_then_release_without_network_retries() {
        let root = tempfile::tempdir().unwrap();
        let mut profile = Profile::create_in(root.path(), Site::Fanatical, 1).unwrap();
        profile.exited = true;
        let unlocked = profile.path().join("earlier-file");
        fs::write(&unlocked, b"untouched").unwrap();
        let held = OpenOptions::new()
            .create_new(true)
            .write(true)
            .share_mode(0)
            .open(profile.path().join("locked"))
            .unwrap();
        let mut job = Pending::new(profile);
        for after in [5, 30, 120] {
            assert!(!job.attempt());
            assert_eq!(job.next - job.started, Duration::from_secs(after));
            assert!(unlocked.is_file());
        }
        assert!(!job.attempt());
        assert!(job.next >= job.started + SWEEP);
        drop(held);
        assert!(job.attempt());
        drop(job);
        assert_empty(root.path());
    }

    #[test]
    fn restart_checks_the_browser_even_after_the_owning_host_has_gone() {
        let root = tempfile::tempdir().unwrap();
        let mut profile = Profile::create_in(root.path(), Site::Epic, 77).unwrap();
        let path = profile.path().to_owned();
        profile.browser_started(std::process::id()).unwrap();
        assert!(Profile::recover(root.path(), 0).is_err());
        drop(profile);
        startup(root.path());
        assert!(path.is_dir());
        let mut recovered = Profile::recover(root.path(), 0).unwrap();
        assert_eq!(recovered.owner.check_id, 77);
        assert_eq!(
            recovered.remove_at(SystemTime::now()).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        // Same numerical PID, different Windows creation time.
        recovered.browser.as_mut().unwrap().1 += 1;
        assert!(recovered.remove_at(SystemTime::now()).unwrap().is_zero());
        drop(recovered);
        assert_empty(root.path());
    }

    #[test]
    fn startup_preserves_foreign_content_and_other_running_sessions() {
        let root = tempfile::tempdir().unwrap();
        let active = Profile::create_in(root.path(), Site::Epic, 1).unwrap();
        let stale = Profile::create_in(root.path(), Site::Fanatical, 2).unwrap();
        let path = stale.path().to_owned();
        retired_browser(stale);
        let unrelated = root.path().join("epic-2-unowned");
        fs::create_dir(&unrelated).unwrap();
        let invalid = marker(root.path(), 2);
        fs::write(&invalid, r#"{"path":"../unowned"}"#).unwrap();
        startup(root.path());
        assert!(active.path().is_dir());
        assert!(!path.exists());
        assert!(unrelated.is_dir());
        assert!(invalid.is_file());
    }

    #[test]
    fn incomplete_browser_record_cannot_authorize_deletion_after_restart() {
        let root = tempfile::tempdir().unwrap();
        let mut partial = Profile::create_in(root.path(), Site::Epic, 3).unwrap();
        let path = partial.path().to_owned();
        partial.lease.write_all(b"\n[123,4").unwrap();
        drop(partial);
        startup(root.path());
        assert!(path.is_dir());
        assert!(marker(root.path(), 0).is_file());
    }

    #[test]
    fn no_ninth_session_while_eight_leases_are_busy() {
        let root = tempfile::tempdir().unwrap();
        let mut busy = Vec::new();
        for check in 0..SLOTS {
            busy.push(Profile::create_in(root.path(), Site::Epic, check as u64).unwrap());
        }
        let result = Profile::create_in(root.path(), Site::Fanatical, 9);
        assert!(matches!(result, Err(e) if e.kind() == io::ErrorKind::WouldBlock));
        assert!(
            busy.pop()
                .unwrap()
                .remove_at(SystemTime::now() + QUIET)
                .unwrap()
                .is_zero()
        );
        let replacement = Profile::create_in(root.path(), Site::Fanatical, 10).unwrap();
        busy.into_iter().for_each(retired_browser);
        startup(root.path());
        assert!(replacement.path().is_dir());
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 2);
    }

    #[test]
    fn refuses_junctions_in_the_profile_and_its_ancestors() {
        use std::{os::windows::process::CommandExt, process::Command};
        let root = tempfile::tempdir().unwrap();
        let profile = Profile::create_in(root.path(), Site::Epic, 1).unwrap();
        let outside = root.path().join("unrelated");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep"), b"keep").unwrap();
        let powershell = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let result = Command::new(powershell)
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .current_dir(profile.path())
            .args(["-NoProfile", "-NonInteractive", "-Command",
                "New-Item -ItemType Junction -Path child -Target (Resolve-Path '..\\unrelated').Path -ErrorAction Stop"])
            .output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let link = profile.path().join("child");
        assert!(profile.remove_at(SystemTime::now() + QUIET).is_err());
        assert!(Profile::create_in(&link, Site::Fanatical, 2).is_err());
        assert_eq!(fs::read(outside.join("keep")).unwrap(), b"keep");
        fs::remove_dir(&link).unwrap();
        assert!(
            profile
                .remove_at(SystemTime::now() + QUIET)
                .unwrap()
                .is_zero()
        );
        assert_eq!(fs::read(outside.join("keep")).unwrap(), b"keep");
    }
}
