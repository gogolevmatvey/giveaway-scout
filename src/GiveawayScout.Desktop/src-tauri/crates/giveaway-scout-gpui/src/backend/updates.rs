//! The UI can request a version displayed by this process, never an installer URL.
use super::*;
use giveaway_scout_notifications::NotificationRequest;
#[cfg(target_os = "linux")]
mod apt;
#[cfg(target_os = "linux")]
use apt::Candidate as UpdateCandidate;
#[cfg(not(target_os = "linux"))]
use giveaway_scout_updater::{self as updater, COMPILED_CONFIG, UpdateCandidate};

const INTERVAL: Duration = Duration::from_secs(86_400);
#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum Phase {
    Idle,
    Checking,
    Current,
    Available,
    #[cfg(not(target_os = "linux"))]
    Downloading,
    Installing,
    Failed,
    #[cfg(target_os = "linux")]
    NoRepository,
    #[cfg(target_os = "linux")]
    Held,
    #[cfg(target_os = "linux")]
    AuthorizationRequired,
    #[cfg(target_os = "linux")]
    RestartRequired,
    #[cfg(target_os = "linux")]
    InstallFailed,
}

pub(super) struct Check {
    candidate: Option<UpdateCandidate>,
    phase: Phase,
    installed: String,
}

#[cfg(not(target_os = "linux"))]
async fn check_channel() -> Result<Check, String> {
    let config = COMPILED_CONFIG.ok_or("Missing update configuration")?;
    let candidate = updater::check(config, env!("CARGO_PKG_VERSION")).await?;
    Ok(Check {
        phase: if candidate.is_some() {
            Phase::Available
        } else {
            Phase::Current
        },
        candidate,
        installed: env!("CARGO_PKG_VERSION").into(),
    })
}

#[cfg(target_os = "linux")]
use apt::check as check_channel;

pub struct UpdateUi {
    pub unavailable: Option<&'static str>,
    pub installed_version: String,
    pub phase: Phase,
    pub candidate: Option<UpdateCandidate>,
    pub dismissed: bool,
    #[cfg(not(target_os = "linux"))]
    pub progress: (u64, Option<u64>),
    generation: u64,
    due: Option<Instant>,
    automatic: Option<tokio::task::JoinHandle<()>>,
}
pub(super) enum Change {
    Checked(u64, Result<(Box<Check>, bool), String>),
    Dismissed(String),
    #[cfg(not(target_os = "linux"))]
    Bytes(u64, Option<u64>),
    #[cfg(not(target_os = "linux"))]
    Verified,
    #[cfg(not(target_os = "linux"))]
    Launched(Result<(), String>),
    #[cfg(target_os = "linux")]
    AptInstalled(Result<Phase, String>),
}

fn installed() -> bool {
    cfg!(any(
        target_os = "linux",
        all(windows, target_arch = "x86_64")
    )) && !crate::development()
        && env::current_exe().is_ok_and(|exe| platform::is_current_installation(&exe))
}

impl UpdateUi {
    pub(super) fn new(registered: bool) -> Self {
        let unavailable = if crate::development() {
            Some("updatesDevelopment")
        } else if !registered {
            Some("updatesManual")
        } else {
            #[cfg(not(target_os = "linux"))]
            if !cfg!(all(windows, target_arch = "x86_64")) {
                Some("updatesManual")
            } else if COMPILED_CONFIG.is_none() {
                Some("updatesNotConfigured")
            } else {
                None
            }
            #[cfg(target_os = "linux")]
            None
        };
        let version = env!("CARGO_PKG_VERSION").to_owned();
        #[cfg(target_os = "linux")]
        let version = if unavailable.is_none() {
            apt::package_version().unwrap_or(version)
        } else {
            version
        };
        Self {
            unavailable,
            installed_version: version,
            phase: Phase::Idle,
            candidate: None,
            dismissed: false,
            #[cfg(not(target_os = "linux"))]
            progress: (0, None),
            generation: 0,
            due: None,
            automatic: None,
        }
    }
    pub fn busy(&self) -> bool {
        match self.phase {
            Phase::Checking | Phase::Installing => true,
            #[cfg(not(target_os = "linux"))]
            Phase::Downloading => true,
            #[cfg(target_os = "linux")]
            Phase::RestartRequired => true,
            _ => false,
        }
    }
    pub fn notes(&self, ru: bool) -> Option<&str> {
        let item = self.candidate.as_ref()?;
        if let Some(notes) = item.notes_by_language.get(if ru { "ru" } else { "en" }) {
            return Some(notes);
        }
        #[cfg(not(target_os = "linux"))]
        return Some(&item.notes);
        #[cfg(target_os = "linux")]
        item.notes_by_language.get("en").map(String::as_str)
    }
    pub(super) fn apply(&mut self, change: Change) -> bool {
        match change {
            Change::Checked(epoch, result) if epoch == self.generation => {
                self.automatic = None;
                match result {
                    Ok((check, dismissed)) => {
                        self.phase = check.phase;
                        self.installed_version = check.installed;
                        self.candidate = check.candidate;
                        self.dismissed = dismissed;
                    }
                    Err(e) => {
                        log::warn!("Update check failed: {e}");
                        #[cfg(target_os = "linux")]
                        {
                            self.candidate = None;
                        }
                        self.phase = Phase::Failed;
                    }
                }
            }
            Change::Dismissed(version)
                if self
                    .candidate
                    .as_ref()
                    .is_some_and(|c| c.version == version) =>
            {
                self.dismissed = true
            }
            #[cfg(not(target_os = "linux"))]
            Change::Bytes(n, len) => self.progress = (n, len),
            #[cfg(not(target_os = "linux"))]
            Change::Verified => self.phase = Phase::Installing,
            #[cfg(not(target_os = "linux"))]
            Change::Launched(Ok(())) => return true,
            #[cfg(not(target_os = "linux"))]
            Change::Launched(Err(e)) => {
                log::error!("Update failed: {e}");
                self.phase = Phase::Failed;
            }
            #[cfg(target_os = "linux")]
            Change::AptInstalled(result) => {
                self.phase = match result {
                    Ok(Phase::RestartRequired) => {
                        if let Some(item) = self.candidate.take() {
                            self.installed_version = item.version;
                        }
                        Phase::RestartRequired
                    }
                    Ok(phase) => phase,
                    Err(error) => {
                        log::warn!("APT update failed: {error}");
                        self.candidate = None;
                        Phase::InstallFailed
                    }
                };
            }
            _ => {}
        }
        false
    }
    pub(super) fn tick(&mut self, engine: &Engine, settings: &AppSettings) -> bool {
        if self.unavailable.is_some() {
            return false;
        }
        if !settings.automatic_update_checks {
            self.due = None;
            if let Some(task) = self.automatic.take() {
                task.abort();
                self.generation += 1;
                self.phase = Phase::Idle;
                return true;
            }
        } else if self.due.is_none_or(|t| Instant::now() >= t) && !self.busy() {
            self.check(engine, true);
            return true;
        }
        false
    }
    fn current_installation(&mut self) -> bool {
        let current = installed();
        // A system upgrade can replace the binary while this process is open.
        // The registered process then refers to an unlinked, older executable.
        #[cfg(target_os = "linux")]
        if !current && self.unavailable.is_none() {
            self.phase = Phase::RestartRequired;
            self.candidate = None;
            if let Some(version) = apt::package_version() {
                self.installed_version = version;
            }
        }
        current
    }
    fn check(&mut self, engine: &Engine, auto: bool) {
        if self.busy() || self.unavailable.is_some() || !self.current_installation() {
            return;
        }
        let Some(worker) = &engine.worker else {
            return;
        };
        self.phase = Phase::Checking;
        self.due = Some(Instant::now() + INTERVAL);
        self.generation += 1;
        let epoch = self.generation;
        let monitor = engine.monitor.clone();
        let tx = engine.tx.clone();
        let folder = engine.directory.clone();
        let task = worker.spawn(async move {
            let result = async {
                let check = check_channel().await?;
                let mut dismissed = false;
                if let Some(candidate) = &check.candidate {
                    let db = monitor.database().lock().map_err(message)?;
                    let settings = db.settings().map_err(message)?;
                    dismissed = db
                        .update_banner_was_dismissed(&candidate.version)
                        .map_err(message)?;
                    if auto
                        && settings.automatic_update_checks
                        && !dismissed
                        && !db
                            .update_was_announced(&candidate.version)
                            .map_err(message)?
                    {
                        let ru = language(&settings) == "ru";
                        let request = NotificationRequest {
                            title: "Giveaway Scout".to_owned(),
                            body: crate::format::tr(ru, "updateAvailable")
                                .replace("{{version}}", &candidate.version),
                            action_label: if ru { "Открыть" } else { "Open" }.to_owned(),
                            play_sound: settings.notification_sound_enabled,
                        };
                        if notifications::show(&request, &folder, tx.clone(), Event::Show).is_ok() {
                            db.mark_update_announced(&candidate.version)
                                .map_err(message)?;
                        }
                    }
                }
                Ok((Box::new(check), dismissed))
            }
            .await;
            let _ = tx.send(Event::Update(Change::Checked(epoch, result)));
        });
        if auto {
            self.automatic = Some(task);
        }
    }
}
impl Backend {
    pub fn check_update(&mut self) {
        if let Some(e) = &self.engine {
            self.updates.check(e, false);
        }
    }
    pub fn dismiss_update(&mut self) {
        if self.updates.busy() {
            return;
        }
        if self.demo {
            self.updates.dismissed = true;
            return;
        }
        if let (Some(e), Some(item)) = (&self.engine, &self.updates.candidate)
            && let Err(error) = e.send(Command::Dismiss(item.version.clone()))
        {
            self.error = Some(error);
        }
    }
    pub fn install_update(&mut self, version: &str) {
        let ui = &mut self.updates;
        if ui.busy() || ui.unavailable.is_some() {
            return;
        }
        let Some(item) = ui
            .candidate
            .as_ref()
            .filter(|v| v.version == version)
            .cloned()
        else {
            return;
        };
        if self.demo {
            ui.phase = Phase::Installing;
            return;
        }
        let Some(engine) = &self.engine else { return };
        if !ui.current_installation() {
            return;
        }
        let Some(worker) = &engine.worker else {
            return;
        };
        let tx = engine.tx.clone();
        let monitor = engine.monitor.clone();
        #[cfg(target_os = "linux")]
        {
            ui.phase = Phase::Installing;
            worker.spawn(async move {
                let result = async {
                    let gate = monitor.data_operation();
                    let _guard = gate.try_acquire().ok_or("Profile busy")?;
                    if !monitor
                        .database()
                        .lock()
                        .map_err(message)?
                        .checkpoint_before_update()
                        .map_err(message)?
                    {
                        return Err(
                            "Cannot prepare the installed profile for the update".to_owned()
                        );
                    }
                    apt::install(&item).await
                }
                .await;
                let _ = tx.send(Event::Update(Change::AptInstalled(result)));
            });
        }
        #[cfg(not(target_os = "linux"))]
        {
            let Some(config) = COMPILED_CONFIG else {
                return;
            };
            ui.phase = Phase::Downloading;
            ui.progress = (0, None);
            worker.spawn(async move {
                let result = async {
                    let gate = monitor.data_operation();
                    let _guard = gate.try_acquire().ok_or("Profile busy")?;
                    let mut last = 0;
                    let bytes = updater::download_with_progress(config, &item, |n, len| {
                        if n - last >= 64 * 1024 || Some(n) == len {
                            last = n;
                            let _ = tx.send(Event::Update(Change::Bytes(n, len)));
                        }
                    })
                    .await?;
                    let setup = updater::stage_installer(
                        config.public_key,
                        &item.signature,
                        &item.version,
                        &item.filename,
                        &bytes,
                    )?;
                    if !installed()
                        || !monitor
                            .database()
                            .lock()
                            .map_err(message)?
                            .checkpoint_before_update()
                            .map_err(message)?
                    {
                        return Err(
                            "Cannot prepare the installed profile for the update".to_owned()
                        );
                    }
                    let _ = tx.send(Event::Update(Change::Verified));
                    setup.launch(std::process::id(), true)?;
                    monitor.request_shutdown();
                    Ok(())
                }
                .await;
                let _ = tx.send(Event::Update(Change::Launched(result)));
            });
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_and_failed_updates_cannot_exit() {
        let mut ui = UpdateUi::new(false);
        assert!(ui.unavailable.is_some());
        assert!(!ui.apply(Change::Checked(22, Err("stale".into()))));
        assert_eq!(ui.phase, Phase::Idle);
        #[cfg(not(target_os = "linux"))]
        assert!(!ui.apply(Change::Launched(Err("cancelled".into()))));
        #[cfg(target_os = "linux")]
        assert!(!ui.apply(Change::AptInstalled(Err("failed".into()))));
        #[cfg(target_os = "linux")]
        assert_eq!(ui.phase, Phase::InstallFailed);
        #[cfg(not(target_os = "linux"))]
        assert_eq!(ui.phase, Phase::Failed);
    }
}
