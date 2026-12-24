#!/usr/bin/python3 -I
"""Component wizard for a local Giveaway Scout archive. Run as the desktop/SSH user."""

import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile


HERE = Path(__file__).resolve().parent
GUI = "giveaway-scout"
CLI = GUI + "-cli"
REPO = GUI + "-repository"
NAMES = (GUI, CLI, REPO)
CHANNEL_FILES = ("/etc/apt/sources.list.d/giveaway-scout.sources",
                 "/usr/share/keyrings/giveaway-scout-archive-keyring.gpg")
TITLE = "Giveaway Scout"
APT = "/usr/bin/apt-get"
RU = False


def tr(en, ru):
    return ru if RU else en


def labels():
    return {
        GUI: tr("Desktop application", "Графическое приложение"),
        CLI: tr("Console and optional systemd user service", "Консоль и служба systemd"),
        REPO: tr("Add the Giveaway Scout repository for updates via APT",
                 "Подключить репозиторий Giveaway Scout для обновлений через APT"),
    }


def defaults(installed, desktop, available=NAMES):
    if GUI in installed or CLI in installed:
        return set(installed).intersection(available)
    return {GUI if desktop else CLI, REPO}.intersection(available)


def inspect(directory):
    manifest = json.loads((directory / "packages.json").read_text())
    if not isinstance(manifest, dict) or len(manifest) not in (2, 3):
        raise ValueError(tr("Invalid package manifest.", "Повреждён список пакетов."))
    arch = subprocess.check_output(["/usr/bin/dpkg", "--print-architecture"], text=True).strip()
    packages = {}
    for filename, digest in manifest.items():
        path = directory / filename
        if not re.fullmatch(r"giveaway-scout(?:-cli|-repository)?_[0-9][A-Za-z0-9.+:~\-]*_(amd64|arm64)\.deb",
                            filename) or path.is_symlink() or not path.is_file():
            raise ValueError(tr("Missing or invalid package.", "Пакет отсутствует или повреждён."))
        with path.open("rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != digest:
                raise ValueError(tr("Checksum mismatch", "Не совпала контрольная сумма") + f" ({filename})")
        name, version, architecture = [
            subprocess.check_output(["/usr/bin/dpkg-deb", "-f", str(path), field], text=True).strip()
            for field in ("Package", "Version", "Architecture")
        ]
        if (name not in NAMES or architecture != arch or name in packages
                or filename != f"{name}_{version}_{arch}.deb"):
            raise ValueError(tr("Incompatible package", "Несовместимый пакет") + f" ({filename})")
        packages[name] = (version, path)
    if GUI not in packages or CLI not in packages or len({v for v, _ in packages.values()}) != 1:
        raise ValueError(tr("Expected matching installer packages.", "Версии пакетов должны совпадать."))
    return packages


def installed_versions():
    versions = {}
    for name in NAMES:
        info = subprocess.run(["/usr/bin/dpkg-query", "-W", "-f", "${Status}\\t${Version}", name],
                              text=True, capture_output=True)
        if info.returncode == 0:
            status, version = info.stdout.split("\t")
            if status.endswith(" ok installed"):
                versions[name] = version
    return versions


def selection(checked, graphical, available=NAMES):
    names = labels()
    options = [name for name in NAMES if name in available]
    prompt = tr("Select components. Unchecking an installed component removes it.",
                "Выберите компоненты. Снимите отметку с установленного компонента для его удаления.")
    if REPO in options:
        prompt += tr("\nThis test repository expires in three days. Automatic installation stays off.",
                     "\nТестовый репозиторий действует три дня. Автоматическая установка не включается.")
    if graphical:
        rows = [field for name in options for field in
                ("TRUE" if name in checked else "FALSE", name, names[name])]
        dialog = subprocess.run([
            "zenity", "--list", "--checklist", "--title", TITLE, "--text", prompt,
            "--width", "650", "--height", "400" if REPO in options else "340",
            "--ok-label", tr("Continue", "Продолжить"), "--cancel-label", tr("Cancel", "Отмена"),
            "--column", "", "--column", "ID",
            "--column", tr("Component", "Компонент"), "--hide-column", "2", "--print-column", "2",
            "--separator", "|", *rows,
        ], text=True, capture_output=True)
        if dialog.returncode == 1:
            return None
        dialog.check_returncode()
        return set(dialog.stdout.strip().split("|")) - {""}
    print(TITLE + "\n" + prompt)
    for index, name in enumerate(options, 1):
        print(f"  {index} [{'x' if name in checked else ' '}] {names[name]}")
    value = input(tr("Component numbers, Enter for selection or q to cancel: ",
                     "Номера компонентов, Enter для текущего выбора, q для выхода: "))
    value = value.strip().replace(",", " ")
    if value.lower() == "q":
        return None
    if not value:
        return checked
    if not value.split() or any(item not in ("1", "2", "3") or int(item) > len(options)
                                for item in value.split()):
        raise ValueError(tr("Unknown component.", "Неизвестный компонент."))
    return {options[int(item) - 1] for item in value.split()}


def transaction(checked, packages, installed):
    if not checked <= packages.keys() or not checked <= set(NAMES) or not checked.intersection((GUI, CLI)):
        raise ValueError(tr("Select the desktop app or the CLI.", "Выберите приложение или консоль."))
    if REPO in checked and REPO not in installed and any(os.path.lexists(p) for p in CHANNEL_FILES):
        raise ValueError(tr("Existing APT configuration for Scout cannot be overwritten.",
                            "Нельзя перезаписать существующие настройки APT для Scout."))
    args, summary = [], []
    names = labels()
    removals = (installed.keys() & packages.keys() & set(NAMES)) - checked
    for name in NAMES:
        if name not in packages:
            continue
        version, filename = packages[name]
        if name in checked:
            if name in installed:
                # A newer wizard must not silently replace the existing repository or its key.
                if name == REPO:
                    continue
                if subprocess.run(["/usr/bin/dpkg", "--compare-versions",
                                   version, "le", installed[name]]).returncode == 0:
                    continue
                action = tr("Update", "Обновить")
            else:
                action = tr("Install", "Установить")
            args.append(str(filename))
            summary.append(f"{action} — {names[name]} ({version})")
        elif name in removals:
            args.append(name + "-")
            summary.append(tr("Remove", "Удалить") + " — " + names[name])
    options = [] if removals else ["--no-remove"]
    return ([APT, *options, "install", *args] if args else []), "\n".join(summary)


def message(text, graphical, error=False):
    if graphical:
        subprocess.run(["zenity", "--error" if error else "--info", "--title", TITLE,
                        "--no-markup", "--text", text, "--width", "500"], check=False)
    else:
        print(text, file=sys.stderr if error else sys.stdout)


def confirm(summary, graphical):
    summary += tr("\n\nClose the app and stop the console monitor first. Continue?",
                  "\n\nСначала закройте приложение и остановите консольный монитор. Продолжить?")
    if graphical:
        return subprocess.run(["zenity", "--question", "--title", TITLE, "--no-markup", "--text",
                               summary, "--default-cancel", "--width", "500"]).returncode == 0
    return input(summary + tr(" [y/N] ", " [д/Н] ")).strip().casefold() in {"y", "yes", "д", "да"}


def same_channel(package):
    """Compare only data files. Do not extract an archive into the user's filesystem."""
    data = subprocess.check_output(["/usr/bin/dpkg-deb", "--fsys-tarfile", str(package)])
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:") as archive:
        for path in CHANNEL_FILES:
            local = Path(path)
            member = archive.getmember("." + path)
            if (not member.isfile() or not local.is_file() or local.is_symlink()
                    or archive.extractfile(member).read() != local.read_bytes()):
                return False
    return True


def install(graphical, desktop):
    packages = inspect(HERE)
    previous = installed_versions()
    selected = selection(defaults(previous, desktop, packages), graphical, packages)
    if selected is None:
        return
    if REPO in selected and REPO in previous and not same_channel(packages[REPO][1]):
        raise ValueError(tr(
            "The repository address or signing key differs. To switch test channels, uncheck the existing repository first and then run the wizard again.",
            "Адрес репозитория или ключ подписи отличается. Чтобы сменить тестовый канал, сначала снимите галочку репозитория и завершите установку. Затем запустите мастер ещё раз."))
    command, summary = transaction(selected, packages, previous)
    if not command:
        message(tr("No changes.", "Изменений нет."), graphical)
        return
    preview = subprocess.run([APT, "--simulate", *command[1:]], text=True, capture_output=True,
                             env={**os.environ, "LC_ALL": "C"})
    if preview.returncode:
        raise ValueError(preview.stderr.strip() or preview.stdout.strip())
    for line in preview.stdout.splitlines():
        if line.startswith("Inst ") and line.split()[1].partition(":")[0] == "giveaway-scout-wpe":
            raise ValueError(tr("WPE must be installed separately.", "WPE устанавливается отдельно."))
        if line.startswith("Remv ") and line.split()[1] not in (previous.keys() & packages.keys() & set(NAMES)) - selected:
            raise ValueError(tr("APT would remove another package.", "APT хочет удалить другой пакет."))
    if not confirm(summary, graphical):
        return
    # Ask for elevation only for this APT transaction. Never execute a shell,
    # package hook or copy of this user-writable installer as administrator.
    if graphical:
        command.insert(1, "-y")
    if os.geteuid() != 0:
        command.insert(0, "/usr/bin/pkexec" if graphical else "/usr/bin/sudo")
    result = subprocess.run(command, capture_output=graphical, text=True)
    if result.returncode:
        raise ValueError(result.stderr or tr("Installation failed.", "Установка не удалась."))
    message(tr("Components updated.", "Состав компонентов обновлён."), graphical)


def main():
    global RU
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--terminal", action="store_true", help="Use the terminal checklist")
    parser.add_argument("--lang", choices=["ru", "en"])
    args = parser.parse_args()
    language = args.lang or os.getenv("LC_ALL") or os.getenv("LC_MESSAGES") or os.getenv("LANG", "")
    RU = language.lower().startswith("ru")
    desktop = bool(os.getenv("DISPLAY") or os.getenv("WAYLAND_DISPLAY"))
    graphical = bool(desktop and not args.terminal and shutil.which("zenity") and shutil.which("pkexec"))
    if not graphical and not sys.stdin.isatty():
        parser.exit(2, tr("Run python3 install.py --terminal in a terminal or install Zenity and pkexec.\n",
                          "Запустите python3 install.py --terminal в терминале или установите Zenity и pkexec.\n"))
    try:
        install(graphical, desktop)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        message(str(error), graphical, error=True)
        return 1
    except (KeyboardInterrupt, EOFError):
        return 130
    return 0


if __name__ == "__main__":
    sys.exit(main())
