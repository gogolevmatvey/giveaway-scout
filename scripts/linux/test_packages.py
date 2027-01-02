#!/usr/bin/env python3
"""Offline packaging and installer tests. Run using python3 -B scripts/linux/test_packages.py."""

import argparse
import hashlib
import io
import json
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import accept_vm
import build
from build import GUI, CLI, REPO, SETUP


class UpgradeAcceptanceTests(unittest.TestCase):
    def test_running_service_or_package_removal_blocks_installation(self):
        with patch("accept_vm.output", side_effect=["loaded", "active"]), \
                self.assertRaisesRegex(RuntimeError, "must be stopped"):
            accept_vm.require_stopped()
        with patch("accept_vm.output", return_value="Remv unrelated [123]"), \
                patch("accept_vm.subprocess.run") as run, \
                self.assertRaisesRegex(RuntimeError, "package removal"):
            accept_vm.apply(GUI, ("2", Path("/test.deb")), "digest", "--only-upgrade")
        run.assert_not_called()

    def test_existing_package_requires_exact_version_and_two_distinct_verified_binaries(self):
        with patch("accept_vm.platform.freedesktop_os_release", return_value={"ID": "ubuntu", "VERSION_ID": "26.04"}), \
                patch.dict("os.environ", SSH_CONNECTION="test"), patch("accept_vm.os.geteuid", return_value=1000), \
                patch("accept_vm.os.isatty", return_value=True), patch("accept_vm.os.path.lexists", return_value=False), \
                patch("accept_vm.output", return_value="not-found"), patch("accept_vm.require_stopped") as stopped, \
                patch("accept_vm.binary_hash", return_value="debug"), \
                patch("accept_vm.installed", side_effect=lambda name: "1" if name == GUI else None):
            with self.assertRaisesRegex(RuntimeError, "installed version"):
                accept_vm.preflight(GUI, "0", "2", "debug", "release")
            with self.assertRaisesRegex(RuntimeError, "does not match"):
                accept_vm.preflight(GUI, "1", "2", "other", "release")
            with self.assertRaisesRegex(RuntimeError, "different builds"):
                accept_vm.preflight(GUI, "1", "2", "debug", "debug")
            accept_vm.preflight(GUI, "1", "2", "debug", "release")
            stopped.assert_called_once()


class PackageTests(unittest.TestCase):
    """Use a system ELF fixture. Tests never install packages or run a GUI."""

    def setUp(self):
        root = tempfile.TemporaryDirectory(prefix="scout-package-check-")
        self.addCleanup(root.cleanup)
        self.root = Path(root.name)
        binary = Path("/usr/bin/true")
        self.args = argparse.Namespace(gui=binary, cli=binary, wizard=False, previous=None,
                                       local_test_repo=True, sysroot=None,
                                       output=self.root / "packages", version="1.5.0~test1")

    def extract(self, path):
        target = self.root / "extract" / path.stem
        target.parent.mkdir(exist_ok=True)
        build.repository.run(["dpkg-deb", "--extract", str(path), str(target)])
        return target

    def public_fixture(self):
        home = self.root / "isolated-gpg"
        home.mkdir(mode=0o700)
        self.addCleanup(subprocess.run, ["gpgconf", "--homedir", str(home), "--kill", "gpg-agent"],
                        check=False)

        def gpg(*options):
            return build.repository.run(["gpg", "--no-options", "--homedir", str(home), "--batch",
                                         "--pinentry-mode", "loopback", "--passphrase", "", *options])

        def fingerprints():
            return [line.split(":")[9] for line in gpg("--with-colons", "--list-keys").decode().splitlines()
                    if line.startswith("fpr:")]

        gpg("--quick-generate-key", build.PUBLIC_APT_UID, "ed25519", "cert", "7d")
        primary, = fingerprints()
        gpg("--quick-add-key", primary, "ed25519", "sign", "7d")
        primary, signing = fingerprints()
        self.args.local_test_repo = False
        self.args.version = "1.6.0-2"
        self.args.public_keyring = self.root / "public.gpg"
        self.args.public_keyring.write_bytes(gpg("--export-options", "export-minimal", "--export", primary))
        self.args.keyring_sha256 = build.repository.digest(self.args.public_keyring)
        self.args.primary_fingerprint = primary
        self.args.signing_fingerprint = signing
        return gpg

    def setup_contents(self, directory, expected):
        package, = directory.glob(f"{SETUP}_*.deb")
        arch = subprocess.check_output(["dpkg", "--print-architecture"], text=True).strip()
        self.assertEqual(package.name, f"{SETUP}_{self.args.version}_{arch}.deb")
        control = build.repository.run(["dpkg-deb", "--ctrl-tarfile", str(package)])
        with tarfile.open(fileobj=io.BytesIO(control)) as members:
            self.assertEqual([m.name for m in members if not m.isdir()], ["./control"])
        metadata = build.repository.run(["dpkg-deb", "-f", str(package)]).decode()
        self.assertIn(f"Package: {SETUP}\n", metadata)
        self.assertIn(f"Architecture: {arch}\n", metadata)
        self.assertIn(f"Version: {self.args.version}\n", metadata)
        self.assertNotRegex(metadata, r"python|chromium|snapd")
        self.assertFalse(list(directory.glob("*.tar.xz")))
        extracted = self.extract(package)
        binary = extracted / "usr/bin" / SETUP
        self.assertEqual(binary.stat().st_mode & 0o777, 0o755)
        self.assertEqual(binary.read_bytes()[:4], b"\x7fELF")
        self.assertFalse(list(extracted.rglob("*.py")))
        desktop = extracted / "usr/share/applications/com.giveawayscout.setup.desktop"
        self.assertIn(f"Exec=/usr/bin/{SETUP}\n", desktop.read_text())
        self.assertIn("Terminal=false\n", desktop.read_text())
        self.assertNotIn("python", desktop.read_text().lower())
        self.assertTrue((extracted / "usr/share/icons/hicolor/128x128/apps" / f"{SETUP}.png").is_file())
        self.assertFalse((extracted / "etc/apt").exists())
        self.assertFalse((extracted / "usr/share/keyrings").exists())
        build.repository.run([str(binary), "--check"])
        components = {}
        for file in (extracted / "usr/lib" / SETUP / "packages").iterdir():
            name, version, machine = build.repository.inspect_package(file)
            self.assertEqual((version, machine), (self.args.version, arch))
            self.assertNotIn(name, components)
            self.assertEqual(file.name, f"{name}_{version}_{arch}.deb")
            components[name] = (version, file)
        self.assertEqual(set(components), expected)
        return binary, components

    def test_public_wizard_is_pinned_and_shares_its_repository_package_with_apt(self):
        if subprocess.check_output(["dpkg", "--print-architecture"], text=True).strip() != "amd64":
            self.skipTest("Public Ubuntu channel is amd64 only")
        self.public_fixture()
        directory = build.build(self.args)
        version = self.args.version
        self.assertEqual({entry.name for entry in directory.iterdir()},
                         {f"{name}_{version}_amd64.deb" for name in (SETUP, GUI, CLI, REPO)})
        binary, packages = self.setup_contents(directory, {GUI, CLI, REPO})
        for _, path in packages.values():
            self.assertEqual(path.read_bytes(), (directory / path.name).read_bytes())
        package = packages[REPO][1]
        build.repository.check_repository_deb(package, "resolute", "amd64", self.args.public_keyring.read_bytes())
        config = self.extract(package)
        self.assertEqual(build.setup_channel_hashes(package, "amd64", build.PUBLIC_APT_URL), (
            build.repository.digest(config / "etc/apt/sources.list.d/giveaway-scout.sources"),
            self.args.keyring_sha256,
        ))
        for _, path in packages.values():
            with self.subTest(path=path.name):
                original = path.read_bytes()
                path.write_bytes(b"corrupt")
                with self.assertRaisesRegex(ValueError, "corrupt package"):
                    build.repository.run([str(binary), "--check"], env={"LC_ALL": "C"})
                path.unlink()
                path.symlink_to(directory / path.name)
                with self.assertRaisesRegex(ValueError, "corrupt package"):
                    build.repository.run([str(binary), "--check"], env={"LC_ALL": "C"})
                path.unlink()
                path.write_bytes(original)

    def test_public_wizard_rejects_mixed_channels_and_incomplete_pins_before_building(self):
        args = self.args
        args.public_keyring = self.root / "missing.gpg"
        args.local_test_repo = False
        with self.assertRaisesRegex(ValueError, "together"):
            build.build(args)
        args.keyring_sha256 = "0" * 64
        args.primary_fingerprint, args.signing_fingerprint = "1" * 40, "2" * 40
        for version in ("1.5.0~test.1", "1.5.0", "1.5.0-0", "1.5.0-1ubuntu1"):
            with self.subTest(version=version), self.assertRaisesRegex(ValueError, "stable version"):
                args.version = version
                build.build(args)
        args.version = "1.6.0-1"
        for option, value in (("local_test_repo", True), ("apt_url", build.PUBLIC_APT_URL),
                              ("previous", self.root), ("notes_en", self.root)):
            with self.subTest(option=option), patch.object(args, option, value, create=True), \
                    self.assertRaisesRegex(ValueError, "Do not mix"):
                build.build(args)
        with patch.object(build.repository, "run", return_value=b"arm64\n"), \
                self.assertRaisesRegex(ValueError, "amd64"):
            build.build(args)
        self.assertFalse(args.output.exists())

    def test_public_keyring_rejects_secret_extra_local_or_mismatched_keys(self):
        gpg = self.public_fixture()
        args = self.args
        ring = args.public_keyring
        original = ring.read_bytes()
        primary, signing = args.primary_fingerprint, args.signing_fingerprint
        self.assertEqual(build.validate_public_keyring(ring, args.keyring_sha256, primary, signing), original)
        for digest, master, subkey in (("a" * 64, primary, signing), (args.keyring_sha256, signing, primary),
                                       (args.keyring_sha256, primary, primary),
                                       (args.keyring_sha256, primary, signing[-16:])):
            with self.assertRaises(ValueError):
                build.validate_public_keyring(ring, digest, master, subkey)
        # A separate, otherwise usable signing pair with the local test identity
        # must fail even when the caller supplied its own matching pins.
        gpg("--quick-generate-key", "Local Scout test <test@example.invalid>", "ed25519", "cert", "7d")
        local = gpg("--with-colons", "--list-keys", "test@example.invalid").decode().splitlines()
        local_primary, = [line.split(":")[9] for line in local if line.startswith("fpr:")]
        gpg("--quick-add-key", local_primary, "ed25519", "sign", "7d")
        local = gpg("--with-colons", "--list-keys", local_primary).decode().splitlines()
        _, local_subkey = [line.split(":")[9] for line in local if line.startswith("fpr:")]
        ring.write_bytes(gpg("--export-options", "export-minimal", "--export", local_primary))
        with self.assertRaisesRegex(ValueError, "identity"):
            build.validate_public_keyring(ring, build.repository.digest(ring), local_primary, local_subkey)
        for data in (b"not a key", original + b"trailing bytes", gpg("--export"),
                     gpg("--export", "test@example.invalid"), gpg("--export-secret-subkeys", primary)):
            ring.write_bytes(data)
            with self.assertRaises(ValueError):
                build.validate_public_keyring(ring, hashlib.sha256(data).hexdigest(), primary, signing)
        gpg("--quick-add-key", primary, "ed25519", "sign", "7d")
        ring.write_bytes(gpg("--export", primary))
        with self.assertRaises(ValueError):
            build.validate_public_keyring(ring, build.repository.digest(ring), primary, signing)

    def test_wizard_registers_only_its_signed_channel_and_packages_only_scout(self):
        self.args.version = "1.5.0~test.42.2"
        self.args.apt_url = "http://127.0.0.1:18765/"
        self.args.notes_en = self.root / "notes.txt"
        self.args.notes_en.write_text("Test release")
        directory = build.build(self.args)
        manifest = json.loads((directory / "apt-test/repository.json").read_text())
        self.assertEqual(manifest["suite"], "resolute")
        self.assertEqual({p["name"] for p in manifest["packages"]}, {GUI, CLI})
        binary, packages = self.setup_contents(directory, {GUI, CLI, REPO})
        arch = manifest["architectures"][0]
        index = directory / "apt-test/dists/resolute/main" / f"binary-{arch}" / "Packages"
        self.assertIn(b"X-Scout-Notes-En: ", index.read_bytes())
        config = self.extract(packages[REPO][1])
        source = config / "etc/apt/sources.list.d/giveaway-scout.sources"
        key = config / "usr/share/keyrings/giveaway-scout-archive-keyring.gpg"
        self.assertEqual(source.read_text(), f"Types: deb\nURIs: {self.args.apt_url}\nSuites: resolute\n"
                         f"Components: main\nArchitectures: {arch}\n"
                         "Signed-By: /usr/share/keyrings/giveaway-scout-archive-keyring.gpg\n")
        self.assertEqual(key.read_bytes(), (directory / "apt-test" / build.KEYRING).read_bytes())
        self.assertEqual({p for p in config.rglob("*") if p.is_file()}, {key, source})
        self.assertFalse(list(directory.glob(f"{REPO}_*.deb")))
        self.assertEqual(source.stat().st_mode & 0o777, 0o644)
        self.assertEqual(key.stat().st_mode & 0o777, 0o644)
        self.assertEqual(build.setup_channel_hashes(packages[REPO][1], arch, self.args.apt_url),
                         (build.repository.digest(source), build.repository.digest(key)))
        for package in manifest["packages"]:
            version, path = packages[package["name"]]
            self.assertEqual(package["version"], version)
            self.assertEqual(package["sha256"], build.repository.digest(path))
            self.assertEqual(package["sha256"], build.repository.digest(directory / path.name))

        gui = self.extract(packages[GUI][1])
        helper = gui / "usr/lib/giveaway-scout/scout-apt.py"
        self.assertEqual(helper.stat().st_mode & 0o777, 0o755)
        self.assertNotIn(b"\r", helper.read_bytes())
        self.assertEqual(helper.read_text(), (build.HERE / "scout-apt.py").read_text())
        dependencies = subprocess.check_output(
            ["dpkg-deb", "-f", str(packages[GUI][1]), "Depends"], text=True).strip().split(", ")
        self.assertTrue({"python3", "apt", "pkexec"}.issubset(dependencies))
        desktop = (gui / f"usr/share/applications/{build.APP_ID}.desktop").read_text()
        self.assertIn("DBusActivatable=true", desktop)
        self.assertNotIn("NoDisplay=true", desktop)
        service = (gui / f"usr/share/dbus-1/services/{build.APP_ID}.service").read_text()
        self.assertIn("Exec=/usr/bin/giveaway-scout --notification-service", service)
        self.assertFalse((gui / "usr/bin/giveaway-scout-cli").exists())
        cli = self.extract(packages[CLI][1])
        self.assertFalse((cli / "usr/bin/giveaway-scout").exists())
        self.assertFalse((cli / "usr/lib/giveaway-scout/scout-apt.py").exists())
        unit = (cli / "usr/lib/systemd/user/giveaway-scout.service").read_text()
        self.assertIn("ExecStart=/usr/bin/giveaway-scout-cli --json watch", unit)
        self.assertFalse(list(cli.rglob("*.wants")))

        with self.assertRaises(ValueError):
            build.build(self.args)
        packages[REPO][1].write_bytes(b"corrupted")
        with self.assertRaisesRegex(ValueError, "corrupt package"):
            build.repository.run([str(binary), "--check"], env={"LC_ALL": "C"})

    def test_apt_url_requires_a_signed_snapshot_and_rejects_unsafe_sources(self):
        for url in ("file:///srv/scout", "https://example.org/scout/", "http://127.0.0.1:8000/"):
            build.validate_test_url(url)
        for url in ("", "file://evil/path", "http://example.org/", "http://127.0.0.1:0/",
                    build.PUBLIC_APT_URL, "https://GOGOLEVMATVEY.github.io.:443/giveaway-scout/apt",
                    "https://host/\nTrusted: yes", "https://host/?x=1", "https://user:pass@host/",
                    "file:///a/../b", "file:///a%0Ab", "http://127.0.0.1:70000/"):
            with self.subTest(url=url), self.assertRaises(ValueError):
                build.validate_test_url(url)
        self.args.apt_url = "https://example.org/scout/"
        self.args.local_test_repo = False
        with self.assertRaisesRegex(ValueError, "require --local-test-repo"):
            build.build(self.args)

    def test_standalone_packages_require_python_but_no_browser(self):
        self.args.local_test_repo = False
        directory = build.build(self.args)
        self.assertEqual(len(list(directory.glob("*.deb"))), 2)
        for package in directory.glob("*.deb"):
            depends = subprocess.check_output(["dpkg-deb", "-f", package, "Depends"], text=True)
            self.assertIn("python3", depends.strip().split(", "))
            control = subprocess.check_output(["dpkg-deb", "-f", package], text=True)
            self.assertNotRegex(control.lower(), r"chromium|snapd|wpe|webkit")
            files = subprocess.check_output(["dpkg-deb", "-c", package], text=True)
            self.assertNotRegex(files.lower(), r"chromium|wpe|webkit|webdriver")
        self.assertFalse(list(directory.glob("*.tar.xz")))
        self.assertFalse((directory / "apt-test").exists())

    def test_two_component_setup_without_a_repository(self):
        self.args.wizard = True
        directory = build.build(self.args)
        self.setup_contents(directory, {GUI, CLI})

    def test_setup_rejects_duplicate_wrong_or_missing_components(self):
        self.args.local_test_repo = False
        directory = build.build(self.args)
        gui, = directory.glob(f"{GUI}_*.deb")
        cli, = directory.glob(f"{CLI}_*.deb")
        arch = build.repository.inspect_package(gui)[2]
        for files, version in (([cli], self.args.version), ([gui, gui], self.args.version),
                               ([gui, cli], "1.2.3-1")):
            with self.subTest(version=version, files=files), self.assertRaises(ValueError):
                build.setup_deb(directory, files, version, arch)
            self.assertFalse(list(directory.glob(f"{SETUP}_*.deb")))

    def test_upgrade_and_rollback_share_one_temporary_signing_identity(self):
        self.args.local_test_repo = False
        self.args.previous = build.build(self.args)
        self.args.output = self.root / "current"
        self.args.local_test_repo = True
        with self.assertRaises(ValueError):
            build.build(self.args)
        self.args.version = "1.5.0~test2"
        current = build.build(self.args)
        old, new = [json.loads((current / name / "repository.json").read_text())
                    for name in ("apt-before", "apt-test")]
        self.assertEqual(old["signingFingerprint"], new["signingFingerprint"])
        self.assertEqual({p["version"] for p in old["packages"]}, {"1.5.0~test1"})
        self.assertEqual({p["version"] for p in new["packages"]}, {self.args.version})
        for role in ("desktop", "server"):
            result = build.repository.run([sys.executable, "-B", str(build.HERE / "accept_vm.py"),
                                           "--packages", str(current), "--role", role])
            self.assertIn(b"Signed APT downloads verified", result)

    def test_rejects_non_elf_and_invalid_version(self):
        self.args.version = "../../escape"
        with self.assertRaises(ValueError):
            build.build(self.args)
        self.args.version = "1.5.0-1"
        self.args.cli = Path(__file__)
        with self.assertRaises(ValueError):
            build.build(self.args)
        self.assertFalse(self.args.output.exists())


if __name__ == "__main__":
    unittest.main(verbosity=2)
