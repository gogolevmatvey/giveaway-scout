#!/usr/bin/env python3
"""Check signed APT downloads locally. --install-in-vm also installs on a disposable SSH guest."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import pwd
import re
import subprocess
import tempfile
import time

GUI = "giveaway-scout"
CLI = GUI + "-cli"
UNIT = GUI + ".service"
CTL = ["systemctl", "--user"]


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def output(*args, **kwargs):
    return subprocess.check_output(args, text=True, timeout=30, **kwargs).strip()


def download(repository, directory, component):
    """Use a private source list and verify the signed indexes before any sudo step."""
    arch = output("dpkg", "--print-architecture")
    manifest = json.loads((repository / "repository.json").read_text())
    package, = [pkg for pkg in manifest["packages"]
                if pkg["name"] == component and pkg["architecture"] == arch]
    version = package["version"]
    require(re.fullmatch(r"[0-9][0-9A-Za-z.+~-]*", version), "Invalid package version")
    key = repository / "giveaway-scout-archive-keyring.gpg"
    require(not any(c.isspace() for c in str(key)), "Use a temporary path without spaces")
    for path in ("lists/partial", "cache/archives/partial", "empty"):
        (directory / path).mkdir(parents=True)
    sources = directory / "sources.list"
    sources.write_text(f"deb [arch={arch} signed-by={key}] {repository.as_uri()} resolute main\n")
    config = directory / "apt.conf"
    options = {
        "Dir::Etc::parts": str(directory / "empty"), "Dir::Etc::main": "-",
        "Dir::Etc::sourceparts": str(directory / "empty"),
        "Dir::Etc::sourcelist": str(sources), "Dir::State::lists": str(directory / "lists"),
        "Dir::Cache": str(directory / "cache"), "Dir::Cache::pkgcache": "", "Dir::Cache::srcpkgcache": "",
        "APT::Sandbox::User": pwd.getpwuid(os.getuid()).pw_name, "Acquire::Languages": "none",
        "Acquire::Retries": "0", "Acquire::Check-Valid-Until": "true", "APT::Update::Error-Mode": "any",
    }
    config.write_text("".join(f'{name} "{value}";\n' for name, value in options.items()))
    env = {**os.environ, "APT_CONFIG": str(config), "LC_ALL": "C"}
    for arguments in (["update"], ["download", f"{component}={version}"]):
        output("/usr/bin/apt-get", *arguments, cwd=directory, env=env)
    deb, = directory.glob("*.deb")
    with deb.open("rb") as stream:
        require(hashlib.file_digest(stream, "sha256").hexdigest() == package["sha256"], "DEB mismatch")
    require(output("dpkg-deb", "-f", deb, "Package") == component, "Wrong DEB component")
    require(output("dpkg-deb", "-f", deb, "Version") == version, "Wrong DEB version")
    return version, deb


def installed(name):
    result = subprocess.run(["dpkg-query", "-W", "-f", "${Status}\t${Version}", name],
                            capture_output=True, text=True, check=False)
    if result.returncode == 0 and result.stdout.startswith("install ok installed\t"):
        return result.stdout.split("\t")[1]
    return None


def binary_hash(path):
    require(path.is_file() and not path.is_symlink(), f"Missing or redirected binary: {path}")
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def package_hash(package, component):
    version, deb = package
    with tempfile.TemporaryDirectory(dir=deb.parent) as stage:
        output("dpkg-deb", "--extract", str(deb), stage)
        path = Path(stage) / "usr/bin" / component
        require(path.resolve() == path, "DEB path is redirected")
        digest = binary_hash(path)
        print(f"{component} {version}: {path.stat().st_size} bytes, SHA256 {digest}", flush=True)
        return digest


def require_stopped():
    if output(*CTL, "show", UNIT, "-p", "LoadState", "--value") != "not-found":
        require(output(*CTL, "show", UNIT, "-p", "ActiveState", "--value") == "inactive",
                "The Scout user service must be stopped before changing installed files")
        state = subprocess.run([*CTL, "is-enabled", UNIT], text=True, capture_output=True)
        require(state.stdout.strip() == "disabled", "Use a VM with the Scout service disabled")
        require(not output(*CTL, "show", UNIT, "-p", "DropInPaths", "--value"),
                "Custom systemd overrides are not supported in this test")
    for link in Path("/proc").glob("[0-9]*/exe"):
        try:
            target = os.readlink(link).removesuffix(" (deleted)")
        except (FileNotFoundError, PermissionError, ProcessLookupError):
            continue
        require(target not in (f"/usr/bin/{GUI}", f"/usr/bin/{CLI}"),
                f"Close {target} before continuing")


def preflight(component, upgrade_from, previous_version, previous_hash, current_hash):
    os_release = platform.freedesktop_os_release()
    require(os_release.get("ID") == "ubuntu" and os_release.get("VERSION_ID") == "26.04",
            "Use Ubuntu 26.04")
    require(os.getenv("SSH_CONNECTION") and os.geteuid() and os.isatty(0), "Use an interactive, non-root SSH account")
    output("systemd-detect-virt", "--vm")
    if upgrade_from is not None:
        output("dpkg", "--compare-versions", upgrade_from, "lt", previous_version)
        require(previous_hash != current_hash, "This upgrade must test two different builds")
        require(installed(component) == upgrade_from, "Unexpected installed version")
        require(binary_hash(Path("/usr/bin") / component) == previous_hash,
                "The installed executable does not match the previous test build")
        require_stopped()
    for name in (GUI, CLI):
        if upgrade_from is None or name != component:
            require(not installed(name), f"Unexpected installed package {name}")
            require(not os.path.lexists("/usr/bin/" + name), "Unexpected existing executable")
    expected = "loaded" if upgrade_from is not None and component == CLI else "not-found"
    require(output(*CTL, "show", UNIT, "-p", "LoadState", "--value") == expected,
            "Unexpected user service or the user manager is unavailable")


def apply(component, package, digest, *flags):
    version, deb = package
    chromium = Path("/snap/bin/chromium")
    had_chromium = chromium.exists()
    args = ["/usr/bin/apt-get", "-o", "DPkg::Lock::Timeout=180", "--no-install-recommends", "--no-remove", "--assume-yes", *flags, "install", str(deb)]
    simulation = output(*args, "--simulate", env={**os.environ, "LC_ALL": "C"})
    for line in simulation.splitlines():
        require(not line.startswith(("Remv ", "Purg ")), "Unexpected package removal")
        if line.startswith("Inst "):
            name = line.split()[1].split(":")[0]
            require(name == component or (not flags and "[" not in line.split("(", 1)[0]
                                          and name not in (GUI, "chromium", "chromium-browser")
                                          and not name.startswith(GUI + "-")),
                    f"Unexpected dependency change: {line}")
    # Ubuntu resolves dependencies from its normal archives. Only the exact
    # local DEB verified by the private APT client is passed to the live system.
    require_stopped()
    subprocess.run(["sudo", "--", *args], check=True)
    require(installed(component) == version, f"Expected {component} {version}")
    require(binary_hash(Path("/usr/bin") / component) == digest, "Installed binary hash mismatch")
    require(chromium.exists() == had_chromium, "Installation changed the Chromium Snap")
    require(not installed(CLI if component == GUI else GUI), "The other app was implicitly installed")
    require("not found" not in output("ldd", f"/usr/bin/{component}"), "Missing runtime library")
    if component == GUI:
        desktop = Path("/usr/share/applications/com.giveawayscout.desktop.desktop").read_text()
        service = Path("/usr/share/dbus-1/services/com.giveawayscout.desktop.service").read_text()
        require("DBusActivatable=true" in desktop and "NoDisplay=true" not in desktop, "Invalid launcher")
        require("Exec=/usr/bin/giveaway-scout --notification-service" in service, "Invalid D-Bus service")
    print(f"Installed and verified {component} {version}", flush=True)


def check_monitor(work, first):
    runtime = Path(os.environ["XDG_RUNTIME_DIR"])
    env = {"XDG_DATA_HOME": str(work / "data"), "XDG_CONFIG_HOME": str(work / "config")}
    cli = ["/usr/bin/" + CLI, "--json", "config"]
    isolated = {**os.environ, **env}
    if first:
        # A dev build appends .dev to the data directory. Point both builds
        # at the same isolated fixture without touching the actual profile.
        data = Path(env["XDG_DATA_HOME"])
        (data / "com.giveawayscout.desktop").mkdir(parents=True)
        (data / "com.giveawayscout.desktop.dev").symlink_to("com.giveawayscout.desktop", target_is_directory=True)
        output(*cli, "set", "steamCountry", "DE", env=isolated)
        output(*cli, "set", "epicGamesCountry", "FR", env=isolated)
    saved = json.loads(output(*cli, "show", env=isolated))
    require((saved["steamCountry"], saved["epicGamesCountry"]) == ("DE", "FR"), "Profile not preserved")
    output(*CTL, "daemon-reload")
    state = subprocess.run([*CTL, "is-enabled", UNIT], text=True, capture_output=True)
    require(state.stdout.strip() == "disabled", "Service must be disabled initially")
    require(output(*CTL, "show", UNIT, "-p", "ActiveState", "--value") == "inactive",
            "Installation unexpectedly started monitoring")
    dropins = runtime / "systemd/user" / (UNIT + ".d")
    dropins.mkdir(parents=True, exist_ok=False)
    override = dropins / "acceptance.conf"
    try:
        # Keep the installed ExecStart, isolate profile writes and block external sockets.
        override.write_text("[Service]\nNoNewPrivileges=yes\nRestrictAddressFamilies=AF_UNIX\n" +
                            "".join(f"Environment={k}={v}\n" for k, v in env.items()))
        output(*CTL, "daemon-reload")
        effective = output(*CTL, "show", UNIT, "-p", "Environment", "--value")
        require(all(f"{k}={v}" in effective for k, v in env.items()), "Missing test profile override")
        try:
            output(*CTL, "start", UNIT)
            for _ in range(50):
                if subprocess.run([*cli, "show"], env=isolated, capture_output=True, timeout=5).returncode == 3:
                    break
                time.sleep(0.1)
            else:
                raise RuntimeError("Monitor did not acquire the isolated profile")
            output(*CTL, "is-active", UNIT)
        finally:
            output(*CTL, "stop", UNIT)
        require(output(*CTL, "show", UNIT, "-p", "Result", "--value") == "success", "Unclean SIGTERM")
        output(*cli, "show", env=isolated)
    finally:
        override.unlink(missing_ok=True)
        dropins.rmdir()
        output(*CTL, "daemon-reload")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--role", choices=["desktop", "server"], required=True)
    parser.add_argument("--packages", type=Path, required=True)
    parser.add_argument("--install-in-vm", action="store_true", help="Install, upgrade, roll back and upgrade again")
    parser.add_argument("--upgrade-from", help="Existing exact version with the previous build's executable")
    args = parser.parse_args()
    if args.upgrade_from is not None and (
        not args.install_in_vm or not re.fullmatch(r"[0-9][0-9A-Za-z.+~-]*", args.upgrade_from)
    ):
        parser.error("--upgrade-from needs --install-in-vm and an exact version")
    require(os.geteuid() != 0, "Run this script as an unprivileged user")
    component = GUI if args.role == "desktop" else CLI
    old, new = [args.packages.resolve() / path for path in ("apt-before", "apt-test")]
    key = "giveaway-scout-archive-keyring.gpg"
    require((old / key).read_bytes() == (new / key).read_bytes(), "Repository signing keys differ")
    with tempfile.TemporaryDirectory(prefix="scout-accept-", dir="/tmp") as directory:
        work = Path(directory)
        previous = download(old, work / "old", component)
        current = download(new, work / "new", component)
        output("dpkg", "--compare-versions", previous[0], "lt", current[0])
        previous_hash = package_hash(previous, component)
        current_hash = package_hash(current, component)
        print(f"Signed APT downloads verified for {component} {previous[0]} and {current[0]}", flush=True)
        if args.install_in_vm:
            preflight(component, args.upgrade_from, previous[0], previous_hash, current_hash)
            for index, (package, digest, flags) in enumerate((
                (previous, previous_hash, ["--only-upgrade"] if args.upgrade_from else []),
                (current, current_hash, ["--only-upgrade"]),
                (previous, previous_hash, ["--allow-downgrades"]),
                (current, current_hash, ["--only-upgrade"]),
            )):
                apply(component, package, digest, *flags)
                if component == CLI:
                    check_monitor(work, index == 0)
            print("Installation, upgrade, rollback and re-upgrade passed. Latest test package remains installed.")


if __name__ == "__main__":
    main()
