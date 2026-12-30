//! Per-user XDG integration. The headless systemd unit is managed separately.
use super::{AppSettings, AutostartTarget, PlatformError, autostart_command, target_executable};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// Only called after a separate installation confirmation. Neither a profile
/// nor the environment supplies the privileged executable or package name.
pub fn chromium_install_command(graphical: bool) -> std::process::Command {
    use std::process::{Command, Stdio};
    let mut command = if graphical {
        let mut pkexec = Command::new("/usr/bin/pkexec");
        pkexec
            .arg("--disable-internal-agent")
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        pkexec
    } else {
        Command::new("/usr/bin/sudo")
    };
    command
        .args(["/usr/bin/snap", "install", "chromium"])
        .stdout(Stdio::null());
    command
}

pub(super) fn system_region() -> Option<String> {
    // LC_MESSAGES / LANGUAGE can differ from the user's territory.
    let locale = ["LC_ALL", "LC_ADDRESS", "LANG"]
        .into_iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|value| !value.is_empty())?;
    territory(&locale)
}

fn territory(locale: &str) -> Option<String> {
    let mut fields = locale.split(['.', '@']).next()?.split(['_', '-']);
    let language = fields.next()?;
    if !(2..=3).contains(&language.len()) || !language.bytes().all(|c| c.is_ascii_alphabetic()) {
        return None;
    }
    let mut code = fields.next()?;
    if code.len() == 4 {
        code = fields.next()?;
    }
    let code = code.to_ascii_uppercase();
    giveaway_scout_core::models::valid_store_country(&code).then_some(code)
}

pub(super) fn sync_autostart(settings: &AppSettings) -> Result<(), PlatformError> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|root| root.is_absolute())
                .map(|home| home.join(".config"))
        })
        .ok_or_else(|| PlatformError::System("cannot locate XDG configuration".into()))?;
    sync_at(settings, &config.join("autostart"), Path::new("/usr/bin"))
}

const NAME: &str = "com.giveawayscout.desktop.desktop";
const OWNER: &str = "X-GiveawayScout-Managed=true";

fn sync_at(settings: &AppSettings, directory: &Path, bin: &Path) -> Result<(), PlatformError> {
    let path = directory.join(NAME);
    let previous = match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_file() => {
            let text = fs::read_to_string(&path)?;
            if !text.lines().any(|line| line == OWNER) {
                return Err(PlatformError::System(
                    "unmanaged XDG autostart entry".into(),
                ));
            }
            Some(text)
        }
        Ok(_) => return Err(PlatformError::System("unsafe XDG autostart entry".into())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    if !settings.start_at_login {
        if previous.is_some() {
            fs::remove_file(path)?;
        }
        return Ok(());
    }

    let target = settings.autostart_target;
    let command = autostart_command(bin, target)?;
    let executable = target_executable(bin, target);
    let terminal = target == AutostartTarget::Cli;
    // TryExec hides the entry when its target package is removed.
    let text = format!(
        "[Desktop Entry]\nType=Application\nName=Giveaway Scout\n{OWNER}\nTryExec={}\nExec={command}\nTerminal={terminal}\n",
        executable.display()
    );
    if previous.as_deref() == Some(&text) {
        return Ok(());
    }
    fs::create_dir_all(directory)?;
    let temp_path = directory.join(format!(".{NAME}.{}", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp_path)?;
    let result = file
        .write_all(text.as_bytes())
        .and_then(|_| file.sync_all())
        .and_then(|_| fs::rename(&temp_path, path));
    if result.is_err() {
        let _ = fs::remove_file(temp_path);
    }
    result.map_err(PlatformError::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_real_territory_can_select_a_store() {
        for (locale, region) in [
            ("ru_RU.UTF-8", "RU"),
            ("en_GB", "GB"),
            ("zh-Hans-CN", "CN"),
            ("sr_RS@latin", "RS"),
            ("en-us", "US"),
        ] {
            assert_eq!(territory(locale).as_deref(), Some(region));
        }
        for locale in ["C.UTF-8", "POSIX", "ru", "en-ZZ", "en-u-ca-gregory", "_gb"] {
            assert_eq!(territory(locale), None);
        }
    }

    #[test]
    fn xdg_targets_are_independent_of_the_server_unit_and_missing_components() {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path();
        let autostart = bin.join("autostart");
        let entry = autostart.join(NAME);
        let mut settings = AppSettings {
            start_at_login: true,
            autostart_target: AutostartTarget::Gui,
            ..AppSettings::default()
        };
        fs::write(target_executable(bin, AutostartTarget::Gui), "test").unwrap();
        sync_at(&settings, &autostart, bin).unwrap();
        let gui = fs::read_to_string(&entry).unwrap();
        assert!(gui.contains(" --autostart\nTerminal=false"));
        settings.autostart_target = AutostartTarget::Cli;
        assert!(sync_at(&settings, &autostart, bin).is_err());
        assert_eq!(fs::read_to_string(&entry).unwrap(), gui);
        fs::write(target_executable(bin, AutostartTarget::Cli), "test").unwrap();
        sync_at(&settings, &autostart, bin).unwrap();
        assert!(
            fs::read_to_string(&entry)
                .unwrap()
                .contains(" watch\nTerminal=true")
        );
        settings.start_at_login = false;
        sync_at(&settings, &autostart, bin).unwrap();
        assert!(!entry.exists());
        fs::write(&entry, "user-owned").unwrap();
        assert!(sync_at(&settings, &autostart, bin).is_err());
        assert_eq!(fs::read_to_string(&entry).unwrap(), "user-owned");
    }
}
