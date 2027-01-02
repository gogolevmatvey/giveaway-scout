//! Native Linux component installer. The outer DEB installs this program and
//! read-only payloads. Never invoke APT from inside a dpkg maintainer script.

#[path = "setup_ui.rs"]
mod ui;

use std::env;
use std::fs;
use std::io::{self, IsTerminal};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output};
use ui::Ui;

const NAMES: [&str; 3] = [
    "giveaway-scout",
    "giveaway-scout-cli",
    "giveaway-scout-repository",
];
const REPO: usize = 2;
const CHANNEL: [&str; 2] = [
    "/etc/apt/sources.list.d/giveaway-scout.sources",
    "/usr/share/keyrings/giveaway-scout-archive-keyring.gpg",
];
const APT: &str = "/usr/bin/apt-get";
const PAYLOAD: &str = "/usr/lib/giveaway-scout-setup/packages";
type Versions = [Option<String>; 3];
type Result<T> = std::result::Result<T, String>;

struct Bundle {
    version: &'static str,
    arch: &'static str,
    hashes: [&'static str; 3],
    channel_hashes: [&'static str; 2],
    test_repo: bool,
}

// The compiler receives hashes of the exact DEBs after their identities
// have been checked. No runtime manifest or URL supplied by the user.
#[cfg(not(test))]
const BUNDLE: Bundle = Bundle {
    version: env!("SCOUT_SETUP_VERSION"),
    arch: env!("SCOUT_SETUP_ARCH"),
    hashes: [
        env!("SCOUT_SETUP_GUI"),
        env!("SCOUT_SETUP_CLI"),
        env!("SCOUT_SETUP_REPO"),
    ],
    channel_hashes: [env!("SCOUT_SETUP_SOURCE"), env!("SCOUT_SETUP_KEY")],
    test_repo: env!("SCOUT_SETUP_TEST").as_bytes()[0] == b'1',
};

#[cfg(test)]
const BUNDLE: Bundle = Bundle {
    version: "1.7.0-1",
    arch: "amd64",
    hashes: ["gui", "cli", "repo"],
    channel_hashes: ["source", "key"],
    test_repo: false,
};

fn output(cmd: &mut Command) -> Result<Output> {
    cmd.output()
        .map_err(|error| format!("{}: {error}", cmd.get_program().to_string_lossy()))
}

fn checked(cmd: &mut Command) -> Result<String> {
    let result = output(cmd)?;
    if !result.status.success() {
        return Err(format!(
            "{}: {}",
            cmd.get_program().to_string_lossy(),
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&result.stdout).trim().to_owned())
}

fn matches_hash(path: &Path, digest: &str) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
        && checked(Command::new("/usr/bin/sha256sum").arg("--").arg(path))
            .is_ok_and(|value| value.split_whitespace().next() == Some(digest))
}

impl Bundle {
    fn has_repo(&self) -> bool {
        !self.hashes[REPO].is_empty()
    }

    fn component(&self, dir: &Path, index: usize) -> PathBuf {
        dir.join(format!(
            "{}_{}_{}.deb",
            NAMES[index], self.version, self.arch
        ))
    }

    fn verify(&self, dir: &Path, ui: &Ui) -> Result<()> {
        if checked(Command::new("/usr/bin/dpkg").arg("--print-architecture"))? != self.arch {
            return Err(ui
                .tr(
                    "This installer is for a different architecture.",
                    "Установщик предназначен для другой архитектуры.",
                )
                .into());
        }
        for (i, hash) in self.hashes.iter().enumerate() {
            if !hash.is_empty() && !matches_hash(&self.component(dir, i), hash) {
                return Err(format!(
                    "{}: {}",
                    ui.tr(
                        "Missing or corrupt package",
                        "Пакет отсутствует или повреждён"
                    ),
                    NAMES[i]
                ));
            }
        }
        Ok(())
    }

    fn channel_ok(&self, previous: &Versions, paths: [&Path; 2]) -> bool {
        paths
            .into_iter()
            .zip(self.channel_hashes)
            .all(|(path, hash)| {
                if previous[REPO].is_some() {
                    matches_hash(path, hash)
                } else {
                    // A broken link is also existing, unmanaged configuration.
                    fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
                }
            })
    }
}

fn installed() -> Result<Versions> {
    let mut versions = [None, None, None];
    for (i, name) in NAMES.iter().enumerate() {
        let reply = output(Command::new("/usr/bin/dpkg-query").args([
            "-W",
            "-f",
            "${db:Status-Status}\t${Version}",
            name,
        ]))?;
        let text = String::from_utf8_lossy(&reply.stdout);
        match (reply.status.code(), text.split_once('\t')) {
            (Some(0), Some(("installed", version))) if !version.is_empty() => {
                versions[i] = Some(version.to_owned());
            }
            (Some(1), None) if text.is_empty() => {}
            (Some(0), Some(("config-files" | "not-installed", _))) => {}
            _ => {
                return Err(format!(
                    "dpkg-query: {name}: {}",
                    String::from_utf8_lossy(&reply.stderr).trim()
                ));
            }
        }
    }
    Ok(versions)
}

fn defaults(previous: &Versions, desktop: bool, has_repo: bool) -> [bool; 3] {
    if previous[0].is_none() && previous[1].is_none() {
        [desktop, !desktop, has_repo]
    } else {
        [
            previous[0].is_some(),
            previous[1].is_some(),
            has_repo && previous[REPO].is_some(),
        ]
    }
}

fn newer(candidate: &str, current: &str) -> Result<bool> {
    let result = output(Command::new("/usr/bin/dpkg").args([
        "--compare-versions",
        candidate,
        "gt",
        current,
    ]))?;
    match result.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(String::from_utf8_lossy(&result.stderr).into_owned()),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Change {
    Keep,
    Install,
    Upgrade,
    Remove,
}

fn plan(bundle: &Bundle, previous: &Versions, selected: [bool; 3], ui: &Ui) -> Result<[Change; 3]> {
    if !selected[0] && !selected[1] || !bundle.has_repo() && selected[REPO] {
        return Err(ui.tr("Invalid selection.", "Недопустимый выбор.").into());
    }
    let mut changes = [Change::Keep; 3];
    for (i, slot) in changes.iter_mut().enumerate() {
        if i == REPO && !bundle.has_repo() {
            continue;
        }
        *slot = match (&previous[i], selected[i]) {
            (None, true) => Change::Install,
            (Some(_), false) => Change::Remove,
            // A different channel must be explicitly removed first.
            (Some(version), true) if i != REPO && newer(bundle.version, version)? => {
                Change::Upgrade
            }
            _ => Change::Keep,
        };
    }
    // Both apps use the same profile. An old Setup must not add an older
    // client after the other component has already upgraded via APT.
    if changes[..REPO]
        .iter()
        .any(|c| matches!(c, Change::Install | Change::Upgrade))
    {
        for i in 0..REPO {
            if let Some(version) = &previous[i]
                && newer(version, bundle.version)?
            {
                return Err(ui.tr("A newer Scout is installed. Download the latest Giveaway Scout Setup.",
                                 "Уже установлена более новая версия Scout. Скачайте последнюю версию установщика.").into());
            }
        }
    }
    Ok(changes)
}

fn arguments(changes: &[Change; 3]) -> Vec<String> {
    let mut args = vec!["--no-install-recommends".into()];
    if !changes.contains(&Change::Remove) {
        args.push("--no-remove".into());
    }
    args.push("install".into());
    for (i, change) in changes.iter().enumerate() {
        match change {
            Change::Keep => {}
            Change::Remove => args.push(format!("{}-", NAMES[i])),
            Change::Install | Change::Upgrade => {
                args.push(
                    BUNDLE
                        .component(Path::new(PAYLOAD), i)
                        .display()
                        .to_string(),
                );
            }
        }
    }
    args
}

fn safe_preview(changes: &[Change; 3], preview: &str) -> bool {
    let mut seen = [false; 3];
    for line in preview.lines() {
        let mut words = line.split_whitespace();
        let kind = match words.next() {
            Some(kind @ ("Inst" | "Remv" | "Purg")) => kind,
            _ => continue,
        };
        let Some(package) = words.next() else {
            return false;
        };
        let (name, arch) = package.split_once(':').unwrap_or((package, BUNDLE.arch));
        if let Some(i) = NAMES.iter().position(|&n| n == name) {
            let allowed = match kind {
                "Inst" => {
                    matches!(changes[i], Change::Install | Change::Upgrade)
                        && words.find_map(|s| s.strip_prefix('(')) == Some(BUNDLE.version)
                }
                "Remv" => changes[i] == Change::Remove,
                _ => false,
            };
            if arch != BUNDLE.arch || !allowed || seen[i] {
                return false;
            }
            seen[i] = true;
        } else if kind != "Inst"
            || name.starts_with("giveaway-scout-")
            || matches!(name, "chromium" | "chromium-browser")
        {
            return false;
        }
    }
    changes
        .iter()
        .enumerate()
        .all(|(i, change)| *change == Change::Keep || seen[i])
}

fn validate_transaction(
    ui: &Ui,
    previous: &Versions,
    selected: [bool; 3],
    changes: &[Change; 3],
    args: &[String],
) -> Result<()> {
    if selected[REPO] && !BUNDLE.channel_ok(previous, CHANNEL.map(Path::new)) {
        return Err(ui.tr(
            "The existing APT source or signing key differs. Remove the old channel before switching.",
            "Адрес или ключ APT отличается. Чтобы сменить репозиторий, сначала отключите прежний.",
        ).into());
    }
    if changes.iter().all(|c| *c == Change::Keep) {
        return Ok(());
    }
    let preview = checked(
        Command::new(APT)
            .env("LC_ALL", "C")
            .env_remove("APT_CONFIG")
            .arg("--simulate")
            .args(args),
    )?;
    if !safe_preview(changes, &preview) {
        return Err(ui
            .tr(
                "APT proposed unexpected package changes. Nothing was installed.",
                "APT предложил непредусмотренные изменения. Установка отменена.",
            )
            .into());
    }
    Ok(())
}

fn install(ui: &Ui, desktop: bool) -> Result<()> {
    let dir = Path::new(PAYLOAD);
    BUNDLE.verify(dir, ui)?;
    let previous = installed()?;
    let Some(selected) = ui.select(
        defaults(&previous, desktop, BUNDLE.has_repo()),
        BUNDLE.has_repo(),
        BUNDLE.test_repo,
    )?
    else {
        return Ok(());
    };
    let changes = plan(&BUNDLE, &previous, selected, ui)?;
    let args = arguments(&changes);
    validate_transaction(ui, &previous, selected, &changes, &args)?;
    let mut summary = Vec::new();
    for (i, change) in changes.iter().enumerate() {
        let action = match change {
            Change::Keep => continue,
            Change::Install => ui.tr("Install", "Установить"),
            Change::Upgrade => ui.tr("Update", "Обновить"),
            Change::Remove => ui.tr("Remove", "Удалить"),
        };
        let name = if i == REPO {
            ui.tr("APT repository", "Репозиторий APT")
        } else {
            ui.label(i)
        };
        summary.push(if *change == Change::Remove {
            format!("{action} — {name}")
        } else {
            format!("{action} — {name} ({})", BUNDLE.version)
        });
    }
    if summary.is_empty() {
        ui.message(ui.tr("No changes.", "Изменений нет."), false);
        return Ok(());
    }
    if !ui.confirm(&summary.join("\n"))? {
        return Ok(());
    }
    // Recheck after the interactive pause. Only APT itself is elevated, never
    // this UI or a script from the download directory.
    let trusted = |path: &Path| {
        fs::symlink_metadata(path).is_ok_and(|m| m.uid() == 0 && m.mode() & 0o022 == 0)
    };
    if installed()? != previous
        || !trusted(dir)
        || !dir.canonicalize().is_ok_and(|p| p == dir)
        || BUNDLE
            .hashes
            .iter()
            .enumerate()
            .any(|(i, h)| !h.is_empty() && !trusted(&BUNDLE.component(dir, i)))
    {
        return Err(ui
            .tr(
                "The installation changed. Reopen Setup.",
                "Состав установки изменился. Откройте мастер заново.",
            )
            .into());
    }
    BUNDLE.verify(dir, ui)?;
    validate_transaction(ui, &previous, selected, &changes, &args)?;
    let mut command = if !ui.graphical && checked(Command::new("/usr/bin/id").arg("-u"))? == "0" {
        Command::new(APT)
    } else {
        let helper = if ui.graphical {
            "/usr/bin/pkexec"
        } else {
            "/usr/bin/sudo"
        };
        if !Path::new(helper).is_file() {
            return Err(format!(
                "{}: {helper}",
                ui.tr(
                    "Required program not found",
                    "Не найдена необходимая программа"
                )
            ));
        }
        let mut elevated = Command::new(helper);
        elevated.arg(APT);
        elevated
    };
    command.env_remove("APT_CONFIG");
    if ui.graphical {
        let result = ui.with_progress(|| output(command.arg("-y").args(&args)))?;
        if result.status.code() == Some(126) {
            return Ok(());
        }
        if !result.status.success() {
            let detail = String::from_utf8_lossy(&result.stderr);
            return Err(format!(
                "{}\n{}",
                ui.tr("Installation failed.", "Не удалось завершить установку."),
                detail.trim()
            ));
        }
    } else if !command
        .args(&args)
        .status()
        .map_err(|e| e.to_string())?
        .success()
    {
        return Err(ui
            .tr("Installation failed.", "Не удалось завершить установку.")
            .into());
    }
    let actual = installed()?;
    for (i, change) in changes.iter().enumerate() {
        let expected = match change {
            Change::Keep => previous[i].as_deref(),
            Change::Remove => None,
            Change::Install | Change::Upgrade => Some(BUNDLE.version),
        };
        if actual[i].as_deref() != expected {
            return Err(format!(
                "{}: {}",
                ui.tr(
                    "Could not verify installation",
                    "Не удалось проверить установку"
                ),
                NAMES[i]
            ));
        }
    }
    if BUNDLE.has_repo()
        && (selected[REPO] || previous[REPO].is_some())
        && !BUNDLE.channel_ok(&actual, CHANNEL.map(Path::new))
    {
        return Err(ui
            .tr(
                "Could not verify APT configuration.",
                "Не удалось проверить настройки APT.",
            )
            .into());
    }
    ui.message(
        if selected[0] {
            ui.tr(
                "Done. Open Giveaway Scout from the applications menu.",
                "Готово. Откройте Giveaway Scout в меню приложений.",
            )
        } else {
            ui.tr(
                "Done. Run giveaway-scout-cli in a terminal.",
                "Готово. Запустите giveaway-scout-cli в терминале.",
            )
        },
        false,
    );
    Ok(())
}

fn main() -> ExitCode {
    let mut ru = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .filter_map(|k| env::var(k).ok())
        .find(|v| !v.is_empty())
        .is_some_and(|v| v.starts_with("ru"));
    let desktop = ["WAYLAND_DISPLAY", "DISPLAY"]
        .iter()
        .any(|k| env::var_os(k).is_some_and(|v| !v.is_empty()));
    let mut graphical = desktop;
    let mut check = false;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--terminal" => graphical = false,
            "--lang" => match args.next().as_deref() {
                Some("ru") => ru = true,
                Some("en") => ru = false,
                _ => return ExitCode::from(2),
            },
            "--check" => check = true,
            "--help" | "-h" => {
                println!("giveaway-scout-setup [--terminal] [--lang en|ru] [--check]");
                return ExitCode::SUCCESS;
            }
            _ => return ExitCode::from(2),
        }
    }
    let ui = Ui {
        ru,
        graphical: graphical && !check,
    };
    let result = if check {
        // Also works on a DEB extracted in an unprivileged build directory.
        env::current_exe()
            .map_err(|e| e.to_string())
            .and_then(|exe| {
                let usr = exe
                    .parent()
                    .and_then(Path::parent)
                    .ok_or("Missing usr directory")?;
                BUNDLE.verify(&usr.join("lib/giveaway-scout-setup/packages"), &ui)
            })
    } else if !graphical && !io::stdin().is_terminal() {
        Err(ui
            .tr(
                "Open Setup in a desktop session or an interactive terminal.",
                "Запустите мастер из меню приложений или в интерактивном терминале.",
            )
            .into())
    } else {
        install(&ui, desktop)
    };
    if let Err(e) = result {
        ui.message(&e, true);
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Change::*;
    use std::os::unix::fs::symlink;

    const UI: Ui = Ui {
        ru: false,
        graphical: false,
    };

    #[test]
    fn new_and_existing_selections_preserve_opt_out() {
        let empty = [None, None, None];
        assert_eq!(defaults(&empty, true, true), [true, false, true]);
        assert_eq!(defaults(&empty, false, true), [false, true, true]);
        assert_eq!(defaults(&empty, false, false), [false, true, false]);
        let cli = [None, Some("1".into()), None];
        assert_eq!(defaults(&cli, true, true), [false, true, false]);
        let both = [Some("1".into()), Some("1".into()), Some("1".into())];
        assert_eq!(defaults(&both, false, true), [true; 3]);
        assert_eq!(defaults(&both, true, false), [true, true, false]);
    }

    #[test]
    fn one_transaction_for_the_selected_components_only() {
        let empty = [None, None, None];
        assert!(plan(&BUNDLE, &empty, [false, false, true], &UI).is_err());
        let fresh = plan(&BUNDLE, &empty, [true; 3], &UI).unwrap();
        assert_eq!(fresh, [Install; 3]);
        let command = arguments(&fresh);
        assert_eq!(
            &command[..3],
            ["--no-install-recommends", "--no-remove", "install"]
        );
        for i in 0..3 {
            assert_eq!(
                Path::new(&command[i + 3]),
                BUNDLE.component(Path::new(PAYLOAD), i)
            );
        }
        let previous = [Some("1.6.0-1".into()), None, Some("1".into())];
        let changes = plan(&BUNDLE, &previous, [false, true, false], &UI).unwrap();
        assert_eq!(changes, [Remove, Install, Remove]);
        assert_eq!(
            arguments(&changes),
            [
                "--no-install-recommends",
                "install",
                "giveaway-scout-",
                "/usr/lib/giveaway-scout-setup/packages/giveaway-scout-cli_1.7.0-1_amd64.deb",
                "giveaway-scout-repository-"
            ]
        );
    }

    #[test]
    fn two_component_installer_leaves_existing_channel_untouched() {
        let pair = Bundle {
            hashes: ["a", "b", ""],
            ..BUNDLE
        };
        let previous = [Some(BUNDLE.version.into()), None, Some("1".into())];
        assert_eq!(
            plan(&pair, &previous, [true, false, false], &UI).unwrap(),
            [Keep; 3]
        );
        assert!(plan(&pair, &previous, [true, false, true], &UI).is_err());
    }

    #[test]
    fn upgrades_follow_debian_order_and_never_downgrade() {
        for (installed, action) in [
            ("1.7.0~test.42.2", Upgrade),
            ("1.7.0-1~ui1", Upgrade),
            ("1.7.0-1", Keep),
            ("1.7.0-2", Keep),
            ("1.8.0-1", Keep),
        ] {
            let previous = [
                Some(installed.into()),
                Some(installed.into()),
                Some("1".into()),
            ];
            assert_eq!(
                plan(&BUNDLE, &previous, [true; 3], &UI).unwrap(),
                [action, action, Keep]
            );
        }
    }

    #[test]
    fn old_setup_cannot_install_a_client_behind_the_current_profile() {
        let newer = [Some("1.8.0-1".into()), None, Some("1".into())];
        assert!(plan(&BUNDLE, &newer, [true; 3], &UI).is_err());
        assert!(plan(&BUNDLE, &newer, [false, true, true], &UI).is_err());
        assert_eq!(
            plan(&BUNDLE, &newer, [true, false, false], &UI).unwrap(),
            [Keep, Keep, Remove]
        );
    }

    #[test]
    fn checks_apt_plan_before_elevation() {
        let changes = [Remove, Install, Keep];
        let ok = "Remv giveaway-scout [1]\nInst libgcc-s1 (1.0)\nInst giveaway-scout-cli:amd64 (1.7.0-1 local-deb)";
        assert!(safe_preview(&changes, ok));
        assert!(!safe_preview(&changes, &ok.replace("1.7.0-1", "1.7.0-2")));
        assert!(!safe_preview(&changes, &ok.replace(":amd64", ":arm64")));
        for extra in [
            "Remv unrelated",
            "Remv giveaway-scout-repository",
            "Purg giveaway-scout",
            "Inst chromium-browser",
            "Inst chromium:amd64",
            "Inst giveaway-scout-wpe",
            "Inst giveaway-scout-repository",
            "Inst giveaway-scout",
            "Inst giveaway-scout-cli",
        ] {
            assert!(
                !safe_preview(&changes, &format!("{ok}\n{extra}")),
                "{extra}"
            );
        }
        assert!(!safe_preview(&changes, "Inst giveaway-scout-cli"));
        assert!(!safe_preview(&changes, ""));
    }

    #[test]
    fn unmanaged_and_mismatched_channel_files_are_not_replaced() {
        let path = env::temp_dir().join(format!("scout-setup-check-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let src = path.join("source");
        let key = path.join("keyring");
        let files = [src.as_path(), key.as_path()];
        let empty = [None, None, None];
        let managed = [None, None, Some("1".into())];
        let bundle = Bundle {
            channel_hashes: [
                "ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb",
                "3e23e8160039594a33894f6564e1b1348bbd7a0088d42c4acb73eeaed59c009d",
            ],
            ..BUNDLE
        };
        assert!(bundle.channel_ok(&empty, files));
        symlink(&src, &key).unwrap();
        assert!(!bundle.channel_ok(&empty, files));
        fs::remove_file(&key).unwrap();
        fs::write(&src, "a").unwrap();
        fs::write(&key, "b").unwrap();
        assert!(!bundle.channel_ok(&empty, files));
        assert!(bundle.channel_ok(&managed, files));
        fs::write(&key, "other").unwrap();
        assert!(!bundle.channel_ok(&managed, files));
        fs::remove_file(&key).unwrap();
        fs::remove_file(&src).unwrap();
        fs::remove_dir(&path).unwrap();
    }
}
