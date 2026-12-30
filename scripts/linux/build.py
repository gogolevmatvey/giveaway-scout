#!/usr/bin/env python3
"""Build Ubuntu DEBs and an optional component wizard.

Run after a locked release build on Ubuntu 26.04, passing the two Linux executables.
Example:
  python3 -B scripts/linux/build.py --gui /build/giveaway-scout \
      --cli /build/giveaway-scout-cli \
      --version 1.5.0-1 --output /build/scout-debs --wizard \
      --local-test-repo --apt-url http://127.0.0.1:18765/

Serve apt-test at the selected URL inside the test VM. For a stable amd64
wizard, supply --public-keyring, --keyring-sha256, --primary-fingerprint and
--signing-fingerprint instead of the test options. The repository DEB also
goes next to the GUI and CLI DEBs for inclusion in the signed APT index.
The optional Chromium Snap is managed outside APT. This script never installs or publishes files.
"""

import argparse
import hashlib
import importlib.util
import json
import os
import re
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
from urllib.parse import urlsplit


HERE = Path(__file__).resolve().parent
PROJECT = HERE.parents[1]
RUST = PROJECT / "src/GiveawayScout.Desktop/src-tauri"
APP_ID = "com.giveawayscout.desktop"
spec = importlib.util.spec_from_file_location("repository", HERE.parent / "prepare-apt-repository.py")
repository = importlib.util.module_from_spec(spec)
spec.loader.exec_module(repository)
GUI = repository.PACKAGE
CLI = GUI + "-cli"
REPO = repository.REPOSITORY
KEYRING = repository.KEYRING
PUBLIC_APT_URL = repository.PUBLIC_APT_URL
PUBLIC_APT_UID = "Giveaway Scout Archive Signing Key"
STABLE_VERSION = re.compile(r"(?:(?:0|[1-9][0-9]*)\.){2}(?:0|[1-9][0-9]*)-[1-9][0-9]*")


def copy(source, destination, mode=0o644):
    destination.parent.mkdir(exist_ok=True, parents=True)
    shutil.copyfile(source, destination)
    destination.chmod(mode)


def dependencies(executable, package, temporary, sysroot=None):
    # Resolve the actual link dependencies of each binary from the native
    # package database. Keep GUI-only libraries out of the headless CLI.
    debian = temporary / "debian"
    debian.mkdir()
    (debian / "control").write_text(
        f"Source: {package}\nSection: utils\nPriority: optional\n"
        f"Maintainer: Giveaway Scout <gogolevmatvey@users.noreply.github.com>\n\n"
        f"Package: {package}\nArchitecture: any\nDescription: Giveaway Scout\n"
    )
    options = []
    if sysroot and package == GUI:
        # Native test builds may link against Ubuntu packages extracted into a
        # user directory. Use their actual metadata without installing them.
        triplet = repository.run(["dpkg-architecture", "-qDEB_HOST_MULTIARCH"]).decode().strip()
        options.append("-l" + str(sysroot.resolve(strict=True) / "usr/lib" / triplet))
        with (debian / "shlibs.local").open("wb") as stream:
            for name in ("libxcb-xkb1", "libxkbcommon-x11-0"):
                library, = sysroot.glob(f"{name}_*.deb")
                stream.write(repository.run(["dpkg-deb", "--info", str(library), "shlibs"]))
    fields = repository.run(["dpkg-shlibdeps", "-O", *options, str(executable)], cwd=temporary).decode()
    linked = next((line.split("=", 1)[1] for line in fields.splitlines()
                   if line.startswith("shlibs:Depends=")), "")
    if not linked:
        raise ValueError(f"No native library dependencies found for {package}")
    # Both binaries run their embedded Chromium helper using /usr/bin/python3.
    packages = [linked, "ca-certificates", "python3"]
    if package == GUI:
        for extra in ("apt", "pkexec", "xdg-utils", "gnome-session-canberra", "libwayland-client0",
                      "libxkbcommon0", "libxkbcommon-x11-0", "libx11-6",
                      "libvulkan1 | libegl1", "fonts-dejavu-core"):
            if not any(value.split()[0] == extra for value in linked.split(",")):
                packages.append(extra)
    else:
        for lib in ("libgtk", "libx11", "libwayland", "libwebkit", "libvulkan"):
            if lib in linked:
                raise ValueError(f"Unexpected GUI dependency in CLI: {lib}")
    return ", ".join(packages)


def build_deb(source, package, version, arch, directory, sysroot=None):
    with tempfile.TemporaryDirectory(prefix="scout-deb-") as work:
        temporary = Path(work)
        stage = temporary / package
        exe = stage / repository.EXECUTABLES[package]
        copy(source, exe, 0o755)
        share = stage / "usr/share"
        doc = share / "doc" / package
        copy(PROJECT / "LICENSE", doc / "copyright")
        if package == GUI:
            helper = stage / "usr/lib/giveaway-scout/scout-apt.py"
            helper.parent.mkdir(parents=True)
            helper.write_text((HERE / helper.name).read_text(encoding="utf-8"), encoding="utf-8", newline="\n")
            helper.chmod(0o755)
            (helper.parent / "version").write_text(version + "\n", encoding="ascii")
            for size, name in [(32, "32x32"), (64, "64x64"), (128, "128x128"), (256, "128x128@2x")]:
                copy(RUST / "icons" / f"{name}.png",
                     share / "icons/hicolor" / f"{size}x{size}" / "apps/giveaway-scout.png")
            for name in ("LICENSE-gpui", "LICENSE-lucide"):
                copy(RUST / "crates/giveaway-scout-gpui/assets" / name, doc / name)
            # One visible entry owns both app launch and notification activation.
            service = share / "dbus-1/services" / f"{APP_ID}.service"
            service.parent.mkdir(parents=True)
            service.write_text((RUST / "linux" / service.name).read_text())
            desktop = share / "applications" / f"{APP_ID}.desktop"
            desktop.parent.mkdir()
            template = (RUST / "linux" / desktop.name).read_text()
            desktop.write_text(template.replace("NoDisplay=true\n", "").rstrip() + "\nCategories=Utility;\n")
            description = "Desktop giveaway and raffle monitor"
        else:
            unit = stage / "usr/lib/systemd/user/giveaway-scout.service"
            unit.parent.mkdir(parents=True)
            unit.write_text((HERE / unit.name).read_text())
            copy(HERE / "service.txt", doc / "service.txt")
            description = "Console giveaway and raffle monitor"

        depends = dependencies(exe, package, temporary, sysroot)
        control = stage / "DEBIAN"
        control.mkdir()
        (control / "control").write_text(
            f"Package: {package}\nVersion: {version}\nArchitecture: {arch}\n"
            "Maintainer: Giveaway Scout <gogolevmatvey@users.noreply.github.com>\n"
            "Section: utils\nPriority: optional\n"
            "Homepage: https://github.com/gogolevmatvey/giveaway-scout\n"
            f"Depends: {depends}\nDescription: {description}\n"
        )
        output = directory / f"{package}_{version}_{arch}.deb"
        repository.run(["dpkg-deb", "--root-owner-group", "--threads-max=1", "--build", str(stage), str(output)])
        repository.inspect_abi(output, arch, repository.SUITES["resolute"], package)
        return output


def validate_test_url(url):
    # Keep deb822 delimiters, extra fields, apt options and credentials out.
    if not re.fullmatch(r"[a-z]+://[A-Za-z0-9._~:/-]+", url):
        raise ValueError("Invalid APT URL")
    parsed = urlsplit(url)
    if parsed.hostname and parsed.hostname.rstrip(".") == urlsplit(PUBLIC_APT_URL).hostname:
        raise ValueError("The public APT host cannot be used with a local test key")
    if parsed.port == 0 or ".." in parsed.path.split("/"):
        raise ValueError("Invalid APT URL")
    if parsed.scheme == "https" and parsed.hostname:
        return
    if parsed.scheme == "http" and parsed.hostname == "127.0.0.1" and parsed.port:
        return
    if parsed.scheme == "file" and not parsed.netloc and parsed.path.startswith("/") and not parsed.path.startswith("//"):
        return
    raise ValueError("Use HTTPS, a loopback test server with an explicit port or a local file URL")


def validate_public_keyring(path, sha256, primary_fingerprint, signing_fingerprint):
    """Return precisely the pinned public bytes. Never consult a personal GnuPG home."""
    path = Path(path)
    if path.is_symlink() or not path.is_file() or not 0 < path.stat().st_size <= 128 * 1024:
        raise ValueError("Expected a small regular public keyring file")
    if not re.fullmatch(r"[a-fA-F0-9]{64}", sha256):
        raise ValueError("Expected a complete keyring SHA256")
    fingerprints = [primary_fingerprint.upper(), signing_fingerprint.upper()]
    if (fingerprints[0] == fingerprints[1]
            or not all(re.fullmatch(r"(?:[A-F0-9]{40}|[A-F0-9]{64})", f) for f in fingerprints)):
        raise ValueError("Expected two distinct full key fingerprints")
    data = path.read_bytes()
    if hashlib.sha256(data).hexdigest() != sha256.lower():
        raise ValueError("Public keyring SHA256 mismatch")

    with tempfile.TemporaryDirectory(prefix="scout-public-key-") as home:
        def gpg(*options, contents=None):
            # Do not log user IDs, packet contents or secret material on malformed input.
            command = ["gpg", "--no-options", "--homedir", home, "--batch", "--no-autostart",
                       "--no-auto-key-retrieve", *options]
            result = subprocess.run(command, input=contents, stdout=subprocess.PIPE,
                                    stderr=subprocess.DEVNULL, timeout=30)
            if result.returncode:
                raise ValueError("GnuPG rejected the public keyring")
            return result.stdout

        listing = gpg("--with-colons", "--show-keys", contents=data)
        records = [line.split(":") for line in listing.decode("utf-8", "replace").splitlines()]
        keys = [entry for entry in records if entry[0] in ("pub", "sub", "sec", "ssb")]
        if ([entry[0] for entry in keys] != ["pub", "sub"]
                or [entry[9] for entry in records if entry[0] == "fpr"] != fingerprints):
            raise ValueError("Expected exactly the pinned public primary key and signing subkey")
        if [entry[9] for entry in records if entry[0] in ("uid", "uat")] != [PUBLIC_APT_UID]:
            raise ValueError("Expected the dedicated Giveaway Scout archive identity")
        now = int(time.time())
        for key, capability in zip(keys, ("c", "s")):
            if (key[1] in ("r", "e", "d", "i") or "D" in key[11]
                    or set(key[11]).intersection("cesa") != {capability}
                    or int(key[5]) > now or (key[6] and int(key[6]) <= now)):
                raise ValueError("Expected an active certification key and a dedicated signing subkey")
        # A parser may accept trailing packets or ignore extra data. Only the
        # canonical minimal export of the validated public certificate is allowed.
        gpg("--import-options", "import-minimal", "--import", contents=data)
        if gpg("--export-options", "export-minimal", "--export", fingerprints[0]) != data:
            raise ValueError("Expected an exact minimal binary public key export")
    return data


def repository_deb(directory, url, key, version, arch, *, output_dir=None):
    """Data-only package. APT installs/removes both files together on explicit selection."""
    stage = directory / REPO
    key_path = stage / "usr/share/keyrings" / KEYRING
    key_path.parent.mkdir(parents=True)
    key_path.write_bytes(key)
    key_path.chmod(0o644)
    source = stage / "etc/apt/sources.list.d/giveaway-scout.sources"
    source.parent.mkdir(parents=True)
    source.write_bytes(repository.repository_source(url, arch))
    source.chmod(0o644)
    control = stage / "DEBIAN/control"
    control.parent.mkdir()
    channel = "stable" if url == PUBLIC_APT_URL else "test"
    control.write_text(
        f"Package: {REPO}\nVersion: {version}\nArchitecture: {arch}\n"
        "Maintainer: Giveaway Scout <gogolevmatvey@users.noreply.github.com>\n"
        "Section: admin\nPriority: optional\nDepends: apt, ca-certificates\n"
        f"Description: Signed Giveaway Scout {channel} repository for Ubuntu 26.04\n"
    )
    output = (output_dir or directory) / f"{REPO}_{version}_{arch}.deb"
    repository.run(["dpkg-deb", "--root-owner-group", "--build", str(stage), str(output)])
    return output


def archive(directory, debs, version, arch, apt_url=None):
    prefix = f"{GUI}_{version}_{arch}"
    with tempfile.TemporaryDirectory(prefix="scout-wizard-") as work:
        if apt_url:
            key = (directory / "apt-test" / KEYRING).read_bytes()
            debs = [*debs, repository_deb(Path(work), apt_url, key, version, arch)]
        hashes = {path.name: repository.digest(path) for path in debs}
        manifest = Path(work) / "packages.json"
        manifest.write_text(json.dumps(hashes, indent=2, sort_keys=True) + "\n")
        # Normalize the shebang even when packaging from a Windows checkout.
        wizard = Path(work) / "install.py"
        wizard.write_text((HERE / wizard.name).read_text())
        with tarfile.open(directory / f"{prefix}.tar.xz", "x:xz", preset=1) as bundle:
            for path in [*debs, wizard, HERE / "service.txt", manifest]:
                info = bundle.gettarinfo(str(path), arcname=f"{prefix}/{path.name}")
                info.mode = 0o755 if path.name == "install.py" else 0o644
                info.uid = info.gid = 0
                info.uname = info.gname = "root"
                if "SOURCE_DATE_EPOCH" in os.environ:
                    info.mtime = int(os.environ["SOURCE_DATE_EPOCH"])
                with path.open("rb") as stream:
                    bundle.addfile(info, stream)


def make_test_repo(debs, destination, previous=None, notes_en=None, notes_ru=None):
    with tempfile.TemporaryDirectory(prefix="scout-local-apt-") as temp:
        gpg = ["gpg", "--no-options", "--homedir", temp, "--batch"]
        try:
            repository.run([*gpg, "--pinentry-mode", "loopback", "--passphrase", "",
                            "--quick-generate-key", "Local Scout test <test@example.invalid>",
                            "ed25519", "sign", "7d"])
            records = repository.run([*gpg, "--with-colons", "--list-secret-keys"]).decode()
            fingerprint, = [line.split(":")[9] for line in records.splitlines() if line.startswith("fpr:")]
            snapshots = [(debs, destination)]
            if previous:
                snapshots.append((previous, destination.with_name("apt-before")))
            for packages, output in snapshots:
                repository.prepare(argparse.Namespace(
                    suite="resolute", deb=packages, output=output,
                    gpg_home=Path(temp), signing_key=fingerprint, epoch=None, valid_days=3,
                    notes_en=notes_en if output == destination else None,
                    notes_ru=notes_ru if output == destination else None,
                ))
        finally:
            subprocess.run(["gpgconf", "--homedir", temp, "--kill", "gpg-agent"], check=False)


def build(args):
    apt_url = getattr(args, "apt_url", None)
    notes_en, notes_ru = getattr(args, "notes_en", None), getattr(args, "notes_ru", None)
    pins = [getattr(args, name, None) for name in
            ("public_keyring", "keyring_sha256", "primary_fingerprint", "signing_fingerprint")]
    stable = any(value is not None for value in pins)
    if stable:
        if not all(pins):
            raise ValueError("Provide the public keyring, SHA256 and both key fingerprints together")
        if args.local_test_repo or apt_url is not None or args.previous or notes_en or notes_ru:
            raise ValueError("Do not mix public packages and local APT test options")
        if not STABLE_VERSION.fullmatch(args.version):
            raise ValueError("Expected a stable version with a Debian revision, e.g. 1.6.0-1")
    if apt_url is not None:
        validate_test_url(apt_url)
    if (apt_url or notes_en or notes_ru) and not args.local_test_repo:
        raise ValueError("APT URL and release notes require --local-test-repo")
    arch = repository.run(["dpkg", "--print-architecture"]).decode().strip()
    if arch not in repository.MACHINES:
        raise ValueError("Build on amd64 or arm64 Ubuntu")
    if stable and arch != "amd64":
        raise ValueError("Public APT packages require Ubuntu amd64")
    public_key = validate_public_keyring(*pins) if stable else None
    if not re.fullmatch(r"[0-9][0-9A-Za-z.+~\-]*", args.version):
        raise ValueError("Invalid package version")
    repository.run(["dpkg", "--validate-version", args.version])
    previous = []
    if args.previous:
        if not args.local_test_repo:
            raise ValueError("Use --previous with --local-test-repo")
        for component in (GUI, CLI):
            older, = args.previous.glob(f"{component}_*_{arch}.deb")
            package, version, architecture = repository.inspect_package(older)
            if package != component or architecture != arch:
                raise ValueError(f"Expected previous {component} {arch}")
            repository.run(["dpkg", "--compare-versions", version, "lt", args.version])
            previous.append(older)
    directory = args.output.absolute()
    if directory.exists() or directory.is_symlink():
        raise ValueError("Use a new output directory")
    directory.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=directory.parent, prefix=".scout-stage-") as tmp:
        stage = Path(tmp)
        apps = [build_deb(path, name, args.version, arch, stage, args.sysroot)
                for path, name in ((args.gui, GUI), (args.cli, CLI))]
        if args.local_test_repo:
            make_test_repo(apps, stage / "apt-test", previous, notes_en, notes_ru)
        if public_key is not None:
            # Include the exact same data-only DEB in the wizard and in the
            # publication inputs. APT can then deliver a later keyring update.
            with tempfile.TemporaryDirectory(prefix="scout-channel-") as work:
                channel = repository_deb(Path(work), PUBLIC_APT_URL, public_key, args.version, arch,
                                         output_dir=stage)
                repository.check_repository_deb(channel, "resolute", arch, public_key)
                apps.append(channel)
        if args.wizard or apt_url or stable:
            archive(stage, apps, args.version, arch, apt_url)
        directory.mkdir()
        os.replace(stage, directory)
    return directory


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", required=True, help="GUI and CLI Debian version, e.g. 1.5.0~test.42.2 in CI")
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--gui", required=True, type=Path)
    parser.add_argument("--cli", required=True, type=Path)
    parser.add_argument("--wizard", action="store_true", help="Create a desktop and CLI installer archive")
    parser.add_argument("--local-test-repo", action="store_true", help="Create a short-lived local APT snapshot")
    parser.add_argument("--apt-url", help="Offer this test snapshot in the wizard using its generated public key")
    parser.add_argument("--public-keyring", type=Path, help="Stable wizard: minimal binary public GnuPG export")
    parser.add_argument("--keyring-sha256", help="Pinned SHA256 of the stable public keyring")
    parser.add_argument("--primary-fingerprint", help="Full primary certification key fingerprint")
    parser.add_argument("--signing-fingerprint", help="Full release signing subkey fingerprint")
    parser.add_argument("--notes-en", type=Path, help="English text for the current signed APT index")
    parser.add_argument("--notes-ru", type=Path, help="Russian text for the current signed APT index")
    parser.add_argument("--previous", type=Path, help="Sign an older pair of DEBs for the upgrade and rollback test")
    parser.add_argument("--sysroot", type=Path, help="XKB runtime DEBs and extracted usr/lib for native test builds")
    if sys.platform != "linux":
        parser.error("Build on Ubuntu 26.04")
    try:
        print(build(parser.parse_args()))
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        parser.exit(1, f"Could not package Giveaway Scout: {error}\n")
