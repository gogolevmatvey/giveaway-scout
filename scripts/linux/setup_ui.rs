//! Component selection and confirmation run as the user, before any APT transaction.

use super::NAMES;
use std::io::{self, Write};
use std::process::{Command, Stdio};

pub struct Ui {
    pub ru: bool,
    pub graphical: bool,
}

impl Ui {
    pub fn tr(&self, en: &'static str, ru: &'static str) -> &'static str {
        if self.ru { ru } else { en }
    }

    fn title(&self) -> &'static str {
        self.tr("Giveaway Scout Setup", "Установка Giveaway Scout")
    }

    pub fn label(&self, index: usize) -> &'static str {
        match index {
            0 => self.tr("Desktop application", "Графическое приложение"),
            1 => self.tr(
                "Console and optional systemd user service",
                "Консоль и служба systemd",
            ),
            2 => self.tr(
                "Add the Giveaway Scout repository for updates via APT",
                "Подключить репозиторий Giveaway Scout для обновлений через APT",
            ),
            _ => self.tr("Unknown component", "Неизвестный компонент"),
        }
    }

    fn prompt(&self, has_repo: bool, test_repo: bool) -> String {
        let mut text = self.tr(
            "Select components. Unchecking an installed component removes it.",
            "Выберите компоненты. Снимите отметку с установленного компонента для его удаления.",
        ).to_owned();
        if has_repo {
            text.push('\n');
            text.push_str(if test_repo {
                self.tr(
                    "This test repository expires in three days. Automatic installation stays off.",
                    "Тестовый репозиторий действует три дня. Автоматическая установка не включается.",
                )
            } else {
                self.tr(
                    "APT checks for signed updates. Setup does not enable automatic installation.",
                    "APT проверяет подписанные обновления. Мастер не включает автоматическую установку.",
                )
            });
        }
        text
    }

    fn ask(&self, prompt: &str) -> Result<Option<String>, String> {
        let mut out = io::stdout().lock();
        out.write_all(prompt.as_bytes())
            .and_then(|_| out.flush())
            .map_err(|e| {
                format!(
                    "{}: {e}",
                    self.tr("Cannot display the prompt", "Не удалось вывести запрос")
                )
            })?;
        drop(out);
        let mut line = String::new();
        let size = io::stdin().read_line(&mut line).map_err(|e| {
            format!(
                "{}: {e}",
                self.tr("Cannot read the answer", "Не удалось прочитать ответ")
            )
        })?;
        // EOF is cancellation, not Enter (accept defaults).
        Ok((size != 0).then_some(line))
    }

    fn dialog(&self, kind: &str, text: &str) -> Command {
        let mut cmd = Command::new("/usr/bin/zenity");
        // GLib decodes command-line arguments using the process locale.
        // A requested language need not have its own locale installed.
        cmd.env("LC_ALL", "C.UTF-8")
            .env("LANGUAGE", self.tr("en", "ru"))
            .args([kind, "--title", self.title()])
            .arg(format!("--text={text}"));
        if matches!(kind, "--question" | "--error" | "--info") {
            cmd.arg("--no-markup");
        }
        cmd
    }

    fn run_dialog(&self, cmd: &mut Command) -> Result<Option<String>, String> {
        let failure = self.tr(
            "Cannot open the setup dialog.",
            "Не удалось открыть окно установки.",
        );
        let output = cmd.output().map_err(|e| format!("{failure} {e}"))?;
        match output.status.code() {
            Some(0) => String::from_utf8(output.stdout)
                .map(Some)
                .map_err(|_| failure.to_owned()),
            Some(1) => Ok(None), // Cancel, Escape or window closed
            _ => Err(failure.to_owned()),
        }
    }

    fn parse_selection(
        &self,
        input: &str,
        checked: [bool; 3],
        count: usize,
    ) -> Result<Option<[bool; 3]>, String> {
        let invalid = || {
            self.tr(
                "Invalid component selection.",
                "Недопустимый выбор компонентов.",
            )
            .to_owned()
        };
        let mut selected = [false; 3];
        if self.graphical {
            // Only the hidden package IDs are accepted; never interpret translated labels.
            let ids = input.trim_end_matches(['\r', '\n']);
            if !ids.is_empty() {
                for id in ids.split('|') {
                    let index = NAMES[..count]
                        .iter()
                        .position(|name| *name == id)
                        .ok_or_else(invalid)?;
                    if selected[index] {
                        return Err(invalid());
                    }
                    selected[index] = true;
                }
            }
        } else {
            let input = input.trim();
            if input.eq_ignore_ascii_case("q") {
                return Ok(None);
            }
            if input.is_empty() {
                selected[..count].copy_from_slice(&checked[..count]);
            } else {
                for group in input.split(',') {
                    if group.trim().is_empty() {
                        return Err(invalid());
                    }
                    for number in group.split_whitespace() {
                        let index = match number {
                            "1" => 0,
                            "2" => 1,
                            "3" if count == 3 => 2,
                            _ => return Err(invalid()),
                        };
                        selected[index] = true;
                    }
                }
            }
        }
        if !selected[0] && !selected[1] {
            return Err(self
                .tr(
                    "Select the desktop app or the CLI.",
                    "Выберите приложение или консоль.",
                )
                .to_owned());
        }
        Ok(Some(selected))
    }

    pub fn select(
        &self,
        checked: [bool; 3],
        has_repo: bool,
        test_repo: bool,
    ) -> Result<Option<[bool; 3]>, String> {
        let count = if has_repo { 3 } else { 2 };
        let mut prompt = self.prompt(has_repo, test_repo);
        let reply = if self.graphical {
            let mut list = self.dialog("--list", &prompt);
            list.args([
                "--checklist",
                "--width",
                "650",
                "--height",
                if has_repo { "400" } else { "340" },
                "--ok-label",
                self.tr("Continue", "Продолжить"),
                "--cancel-label",
                self.tr("Cancel", "Отмена"),
                "--column",
                "",
                "--column",
                "ID",
                "--column",
                self.tr("Component", "Компонент"),
                "--hide-column",
                "2",
                "--print-column",
                "2",
                "--separator",
                "|",
            ]);
            for (i, &id) in NAMES[..count].iter().enumerate() {
                list.args([if checked[i] { "TRUE" } else { "FALSE" }, id, self.label(i)]);
            }
            self.run_dialog(&mut list)?
        } else {
            prompt = format!("{}\n{prompt}\n", self.title());
            for (i, &on) in checked[..count].iter().enumerate() {
                let mark = if on { 'x' } else { ' ' };
                prompt.push_str(&format!("  {} [{mark}] {}\n", i + 1, self.label(i)));
            }
            prompt.push_str(self.tr(
                "Component numbers, Enter for selection or q to cancel: ",
                "Номера компонентов, Enter для текущего выбора, q для выхода: ",
            ));
            self.ask(&prompt)?
        };
        match reply {
            None => Ok(None),
            Some(input) => self.parse_selection(&input, checked, count),
        }
    }

    pub fn confirm(&self, summary: &str) -> Result<bool, String> {
        let instructions = self.tr(
            "Close the app and stop the console monitor first.\nYour system may ask for your password to apply these changes.\n\nContinue?",
            "Сначала закройте приложение и остановите консольный монитор.\nДля применения изменений система может запросить пароль.\n\nПродолжить?",
        );
        let mut prompt = format!("{summary}\n\n{instructions}");
        if self.graphical {
            let mut question = self.dialog("--question", &prompt);
            question.args([
                "--default-cancel",
                "--width",
                "520",
                "--ok-label",
                self.tr("Apply", "Применить"),
                "--cancel-label",
                self.tr("Cancel", "Отмена"),
            ]);
            Ok(self.run_dialog(&mut question)?.is_some())
        } else {
            prompt.push_str(self.tr(" [y/N] ", " [д/Н] "));
            Ok(self.ask(&prompt)?.as_deref().is_some_and(affirmative))
        }
    }

    pub fn with_progress<T>(&self, apply: impl FnOnce() -> T) -> T {
        let progress = self
            .dialog(
                "--progress",
                self.tr(
                    "Applying changes… Your system may ask for your password.",
                    "Применяем изменения… Система может запросить пароль.",
                ),
            )
            .args(["--pulsate", "--no-cancel", "--auto-close", "--width", "480"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn();
        let result = apply();
        if let Ok(mut child) = progress {
            // End the dialog even if authentication was cancelled or APT failed.
            if let Some(mut input) = child.stdin.take() {
                let _ = writeln!(input, "100");
            }
            let _ = child.wait();
        }
        result
    }

    pub fn message(&self, text: &str, error: bool) {
        if self.graphical {
            let mut cmd = self.dialog(if error { "--error" } else { "--info" }, text);
            cmd.args(["--width", "520", "--ok-label", self.tr("Close", "Закрыть")]);
            if self.run_dialog(&mut cmd).is_ok() {
                return;
            }
            // A minimal desktop might have installed Setup without its Recommends.
            let _ = Command::new("/usr/bin/notify-send").args([
                self.title(), self.tr(
                    "The graphical installer requires Zenity and pkexec. Install the recommended packages or use giveaway-scout-setup --terminal.",
                    "Для графической установки нужны Zenity и pkexec. Установите рекомендуемые пакеты или запустите giveaway-scout-setup --terminal.",
                ),
            ]).status();
        }
        if error {
            let _ = writeln!(io::stderr().lock(), "{text}");
        } else {
            let _ = writeln!(io::stdout().lock(), "{text}");
        }
    }
}

fn affirmative(line: &str) -> bool {
    matches!(
        line.trim().to_lowercase().as_str(),
        "y" | "yes" | "д" | "да"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_selection_respects_defaults_and_cancellation() {
        let ui = Ui {
            ru: false,
            graphical: false,
        };
        let defaults = [true, false, true];
        assert_eq!(ui.parse_selection("Q\n", defaults, 3), Ok(None));
        assert_eq!(ui.parse_selection("\n", defaults, 3), Ok(Some(defaults)));
        assert_eq!(
            ui.parse_selection("\n", defaults, 2),
            Ok(Some([true, false, false]))
        );
        assert_eq!(
            ui.parse_selection("2, 1\n", defaults, 3),
            Ok(Some([true, true, false]))
        );
        assert_eq!(
            ui.parse_selection("2 3\n", defaults, 3),
            Ok(Some([false, true, true]))
        );
        assert!(ui.parse_selection("1 3", defaults, 2).is_err());
        for value in ["3", "1,q", "01", "0", "1,,2", "1 +2", "1 4"] {
            assert!(ui.parse_selection(value, defaults, 3).is_err());
        }
    }

    #[test]
    fn zenity_only_accepts_available_package_ids_in_both_languages() {
        for ru in [false, true] {
            let ui = Ui {
                ru,
                graphical: true,
            };
            let parse = |s| ui.parse_selection(s, [true; 3], 3);
            assert_eq!(
                parse("giveaway-scout-cli|giveaway-scout\n"),
                Ok(Some([true, true, false]))
            );
            assert_eq!(
                parse("giveaway-scout-repository|giveaway-scout-cli"),
                Ok(Some([false, true, true]))
            );
            for text in [
                "",
                "q",
                "1",
                "giveaway-scout-repository",
                "giveaway-scout|unknown",
                "giveaway-scout|giveaway-scout",
                "giveaway-scout|",
                ui.label(0),
            ] {
                assert!(parse(text).is_err());
            }
            assert!(
                ui.parse_selection("giveaway-scout|giveaway-scout-repository", [true; 3], 2)
                    .is_err()
            );
        }
    }

    #[test]
    fn only_explicit_confirmation_proceeds() {
        for value in ["y", "Yes\r\n", " Д ", "ДА"] {
            assert!(affirmative(value));
        }
        for value in ["", "\n", "N", "нет", "y n", "1"] {
            assert!(!affirmative(value));
        }
    }

    #[test]
    fn localized_dialogs_use_plain_text_and_distinguish_test_repositories() {
        let ru = Ui {
            ru: true,
            graphical: true,
        };
        let en = Ui {
            ru: false,
            graphical: true,
        };
        assert_eq!(ru.title(), "Установка Giveaway Scout");
        assert_eq!(en.title(), "Giveaway Scout Setup");
        for index in 0..3 {
            assert_ne!(ru.label(index), en.label(index));
        }
        for ui in [ru, en] {
            assert!(!ui.prompt(false, false).contains("APT"));
            assert!(ui.prompt(true, false).contains("APT"));
            assert_ne!(ui.prompt(true, false), ui.prompt(true, true));
            let cmd = ui.dialog("--question", "--help <b> &");
            let env: std::collections::BTreeMap<_, _> = cmd.get_envs().collect();
            assert_eq!(
                env[std::ffi::OsStr::new("LC_ALL")],
                Some(std::ffi::OsStr::new("C.UTF-8"))
            );
            assert_eq!(
                env[std::ffi::OsStr::new("LANGUAGE")],
                Some(std::ffi::OsStr::new(if ui.ru { "ru" } else { "en" }))
            );
            assert_eq!(cmd.get_program(), "/usr/bin/zenity");
            assert!(cmd.get_args().any(|arg| arg == "--no-markup"));
            assert!(cmd.get_args().any(|arg| arg == "--text=--help <b> &"));
        }
    }
}
