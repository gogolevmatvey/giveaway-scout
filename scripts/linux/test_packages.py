#!/usr/bin/env python3
"""Offline packaging and installer tests. Run using python3 -B scripts/linux/test_packages.py."""

import argparse
import contextlib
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
import install
from build import WPE
from install import GUI, CLI, REPO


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


class WizardTests(unittest.TestCase):
    def setUp(self):
        install.RU = False
        self.packages = {name: ("1.5.0-1", Path("/local files") / f"{name}.deb")
                         for name in install.NAMES}
        self.channel = patch.object(install, "CHANNEL_FILES", ())
        self.channel.start()
        self.addCleanup(self.channel.stop)

    def tearDown(self):
        install.RU = False

    def test_new_and_existing_selection(self):
        self.assertEqual(install.defaults({}, True), {GUI, REPO})
        self.assertEqual(install.defaults({}, False), {CLI, REPO})
        for installed in ({GUI: "1"}, {CLI: "1", REPO: "2"}, {GUI: "1", CLI: "1"}):
            self.assertEqual(install.defaults(installed, True), set(installed))
            self.assertEqual(install.defaults(installed, False), set(installed))
        self.assertEqual(install.defaults({GUI: "1", WPE: "2"}, True), {GUI})
        self.assertNotIn(WPE, install.labels())

    def test_terminal_choice_both_languages(self):
        for ru in (False, True):
            install.RU = ru
            for reply, want in (("", {GUI, REPO}), ("1, 2", {GUI, CLI}), ("2", {CLI}),
                                ("2,3", {CLI, REPO}), ("q", None)):
                with patch("builtins.input", return_value=reply), contextlib.redirect_stdout(io.StringIO()):
                    self.assertEqual(install.selection({GUI, REPO}, False), want)
        with patch("builtins.input", return_value="1 delete"), contextlib.redirect_stdout(io.StringIO()):
            with self.assertRaises(ValueError):
                install.selection({GUI, REPO}, False)

    def test_zenity_component_ids_do_not_depend_on_labels(self):
        result = subprocess.CompletedProcess("zenity", 0, stdout=f"{CLI}|{REPO}\n")
        for ru in (False, True):
            install.RU = ru
            with patch("install.subprocess.run", return_value=result) as invoke:
                self.assertEqual(install.selection({GUI, REPO}, True), {CLI, REPO})
                argv = invoke.call_args.args[0]
                self.assertIn(install.labels()[REPO], argv)
                self.assertNotIn("WPE", " ".join(argv))
                self.assertEqual(argv[argv.index(GUI)-1], "TRUE")
                self.assertEqual(argv[argv.index(CLI)-1], "FALSE")
                self.assertEqual(argv[argv.index(REPO)-1], "TRUE")

    def test_two_component_wizard_leaves_separate_wpe_untouched(self):
        packages = {name: self.packages[name] for name in (GUI, CLI)}
        self.assertEqual(install.defaults({}, True, packages), {GUI})
        self.assertEqual(install.defaults({}, False, packages), {CLI})
        previous = {CLI: "1.5.0-1", WPE: "2.54.6-1", REPO: "1"}
        self.assertEqual(install.defaults(previous, True, packages), {CLI})
        self.assertEqual(install.transaction({CLI}, packages, previous), ([], ""))
        with patch("builtins.input", return_value="3"), contextlib.redirect_stdout(io.StringIO()):
            with self.assertRaises(ValueError):
                install.selection({GUI}, False, packages)
        with self.assertRaises(ValueError):
            install.transaction({GUI, WPE}, packages, previous)

    def test_builds_one_transaction_and_never_downgrades(self):
        choice = {GUI, CLI, REPO}
        command, summary = install.transaction(choice, self.packages, {})
        self.assertEqual(command[:3], [install.APT, "--no-remove", "install"])
        self.assertEqual(len(command), 6)
        self.assertIn("/local files/giveaway-scout-repository.deb", command)
        installed = {CLI: "1.5.0-1", REPO: "1.0", WPE: "2.0.0"}
        self.assertEqual(install.transaction({CLI, REPO}, self.packages, installed), ([], ""))
        command, summary = install.transaction({CLI}, self.packages, installed)
        self.assertEqual(command, [install.APT, "install", REPO + "-"])
        self.assertIn("Remove", summary)
        with self.assertRaises(ValueError):
            install.transaction({REPO}, self.packages, installed)
        with self.assertRaises(ValueError):
            install.transaction({GUI, "other"}, self.packages, installed)

    def test_existing_unmanaged_configuration_is_not_overwritten(self):
        with patch.object(install, "CHANNEL_FILES", (__file__,)):
            with self.assertRaisesRegex(ValueError, "cannot be overwritten"):
                install.transaction({CLI, REPO}, self.packages, {})
            command, _ = install.transaction({GUI}, self.packages, {})
            self.assertEqual(command[3:], [str(self.packages[GUI][1])])

    def test_no_elevation_on_cancel_or_unrelated_removal(self):
        with patch("install.inspect", return_value=self.packages), \
                patch("install.installed_versions", return_value={GUI: "1"}), \
                patch("install.selection", return_value={CLI}), \
                patch("install.confirm", return_value=False), \
                patch("install.subprocess.run") as run:
            run.return_value = subprocess.CompletedProcess("apt", 0, stdout="")
            install.install(True, True)
            run.assert_called_once()
            self.assertEqual(run.call_args.args[0][1], "--simulate")
            run.reset_mock()
            run.return_value = subprocess.CompletedProcess("apt", 0, stdout="Remv unrelated [123]\n")
            with self.assertRaises(ValueError):
                install.install(True, True)
            run.assert_called_once()
            run.reset_mock()
            run.return_value = subprocess.CompletedProcess("apt", 0, stdout=f"Inst {WPE}:amd64 (2.54.6)\n")
            with self.assertRaisesRegex(ValueError, "WPE"):
                install.install(True, True)
            run.assert_called_once()


class PackageTests(unittest.TestCase):
    """Use a system ELF fixture. Tests never install packages or run a GUI."""

    def setUp(self):
        root = tempfile.TemporaryDirectory(prefix="scout-package-check-")
        self.addCleanup(root.cleanup)
        self.root = Path(root.name)
        arch = subprocess.check_output(["dpkg", "--print-architecture"], text=True).strip()
        stage = self.root / "browser"
        control = stage / "DEBIAN/control"
        control.parent.mkdir(parents=True)
        control.write_text(f"Package: {WPE}\nVersion: 2.54.5-1\nArchitecture: {arch}\n"
                           "Maintainer: Test <test@example.invalid>\nDescription: Test fixture\n")
        binary = Path("/usr/bin/true")
        build.copy(binary, stage / build.repository.EXECUTABLES[WPE], 0o755)
        browser = self.root / "wpe.deb"
        build.repository.run(["dpkg-deb", "--root-owner-group", "--build", str(stage), str(browser)])
        self.args = argparse.Namespace(gui=binary, cli=binary, wpe=browser, wizard=False, previous=None,
                                       local_test_repo=True, sysroot=None,
                                       output=self.root / "packages", version="1.5.0~test1")

    def extract(self, path):
        target = self.root / "extract" / path.stem
        target.parent.mkdir(exist_ok=True)
        build.repository.run(["dpkg-deb", "--extract", str(path), str(target)])
        return target

    def test_wizard_registers_only_its_signed_channel_and_leaves_wpe_in_apt(self):
        self.args.version = "1.5.0~test.42.2"
        self.args.apt_url = "http://127.0.0.1:18765/"
        self.args.notes_en = self.root / "notes.txt"
        self.args.notes_en.write_text("Test release")
        directory = build.build(self.args)
        manifest = json.loads((directory / "apt-test/repository.json").read_text())
        self.assertEqual(manifest["suite"], "resolute")
        self.assertEqual({p["name"] for p in manifest["packages"]}, {GUI, CLI, WPE})
        archive, = directory.glob("*.tar.xz")
        with tarfile.open(archive, "r:xz") as bundle:
            bundle.extractall(self.root / "bundle", filter="data")
        extracted, = (self.root / "bundle").iterdir()
        self.assertTrue((extracted / "install.py").stat().st_mode & 0o111)
        packages = install.inspect(extracted)
        self.assertEqual(archive.name, f"{GUI}_{self.args.version}_{manifest['architectures'][0]}.tar.xz")
        self.assertEqual({name: package[0] for name, package in packages.items()},
                         {GUI: self.args.version, CLI: self.args.version, REPO: self.args.version})
        self.assertFalse(list(extracted.glob(f"{WPE}_*.deb")))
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
        with patch.object(install, "Path", side_effect=lambda p: config / p.lstrip("/")):
            self.assertTrue(install.same_channel(packages[REPO][1]))
            key.write_bytes(b"other test channel")
            self.assertFalse(install.same_channel(packages[REPO][1]))
        for installed, changed in (("1.5.0~test.41.99", True), ("1.5.0~test.42.1", True),
                                   (self.args.version, False), ("1.5.0~test.43.1", False),
                                   ("1.5.0", False), ("1.5.0-1", False)):
            previous = {GUI: installed, CLI: installed, REPO: "1", WPE: "2.54.5-1"}
            command, _ = install.transaction(set(packages), packages, previous)
            self.assertEqual(bool(command), changed, installed)
            if changed:
                self.assertEqual(command[3:], [str(packages[name][1]) for name in (GUI, CLI)])
        for package in manifest["packages"]:
            if package["name"] == WPE:
                self.assertEqual(package["version"], "2.54.5-1")
                path, = directory.glob(f"{WPE}_*.deb")
                self.assertEqual(package["sha256"], build.repository.digest(path))
                continue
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
        self.assertNotIn("giveaway-scout-wpe", subprocess.check_output(
            ["dpkg-deb", "-f", str(packages[CLI][1]), "Depends"], text=True))

        with self.assertRaises(ValueError):
            build.build(self.args)
        packages[REPO][1].write_bytes(b"corrupted")
        with self.assertRaisesRegex(ValueError, "Checksum"):
            install.inspect(extracted)

    def test_apt_url_requires_a_signed_snapshot_and_rejects_unsafe_sources(self):
        for url in ("file:///srv/scout", "https://example.org/scout/", "http://127.0.0.1:8000/"):
            build.validate_test_url(url)
        for url in ("", "file://evil/path", "http://example.org/", "http://127.0.0.1:0/",
                    "https://host/\nTrusted: yes", "https://host/?x=1", "https://user:pass@host/",
                    "file:///a/../b", "file:///a%0Ab", "http://127.0.0.1:70000/"):
            with self.subTest(url=url), self.assertRaises(ValueError):
                build.validate_test_url(url)
        self.args.apt_url = "https://example.org/scout/"
        self.args.local_test_repo = False
        with self.assertRaisesRegex(ValueError, "require --local-test-repo"):
            build.build(self.args)

    def test_wpe_is_optional_for_standalone_packages(self):
        self.args.wpe = None
        self.args.local_test_repo = False
        directory = build.build(self.args)
        self.assertEqual(len(list(directory.glob("*.deb"))), 2)
        self.assertFalse(list(directory.glob("*.tar.xz")))
        self.assertFalse((directory / "apt-test").exists())

    def test_two_component_archive_with_no_wpe(self):
        self.args.wpe = None
        self.args.wizard = True
        directory = build.build(self.args)
        archive, = directory.glob("*.tar.xz")
        with tarfile.open(archive, "r:xz") as bundle:
            bundle.extractall(self.root / "bundle", filter="data")
        extracted, = (self.root / "bundle").iterdir()
        self.assertEqual(set(install.inspect(extracted)), {GUI, CLI})

    def test_upgrade_and_rollback_share_one_temporary_signing_identity(self):
        self.args.wpe = None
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
