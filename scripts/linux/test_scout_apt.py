#!/usr/bin/env python3
"""Offline tests for the Ubuntu GUI helper. No root privileges or package installs."""

import base64
import importlib.util
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch


spec = importlib.util.spec_from_file_location("scout_apt", Path(__file__).with_name("scout-apt.py"))
apt = importlib.util.module_from_spec(spec)
spec.loader.exec_module(apt)
OLD = "1.5.0~test1"
NEW = "1.5.0~test2"
SHA = "a" * 64
AVAILABLE = {"status": "available", "installed": OLD, "version": NEW, "sha256": SHA, "notes": {}}
PREVIEW = f"Inst giveaway-scout [{OLD}] ({NEW} Giveaway Scout:resolute [amd64])\nConf giveaway-scout ({NEW})"
INDEX = (f"Package: giveaway-scout\nArchitecture: amd64\nVersion: {NEW}\nSHA256: {SHA}\n"
         f"Filename: pool/main/g/giveaway-scout/amd64/giveaway-scout_{NEW}_amd64.deb")


class ConfigurationTests(unittest.TestCase):
    def test_only_six_fields_with_scoped_key(self):
        template = ("Types: deb\nURIs: https://example.org/scout\nSuites: resolute\n"
                    f"Components: main\nArchitectures: amd64\nSigned-By: {apt.KEY}\n")
        with patch.object(apt, "system_file"), patch.object(Path, "read_text") as read:
            for uri in ("https://example.org/scout", "file:///srv/testing", "http://127.0.0.1:8080/scout"):
                read.return_value = template.replace("https://example.org/scout", uri)
                self.assertEqual(apt.source("amd64"), f"deb [arch=amd64 signed-by={apt.KEY}] {uri} resolute main\n")
            for wrong in ("http://example.org", "https://example.org/ https://extra.org/", "file://evil/path",
                          "https://user@host/path", "http://127.0.0.1.example.org:8080/"):
                read.return_value = template.replace("https://example.org/scout", wrong)
                with self.assertRaises(ValueError):
                    apt.source("amd64")
            for wrong in (template + "Trusted: yes\n", template + template, template.replace("amd64", "arm64"),
                          template.replace(str(apt.KEY), "/tmp/key.gpg"), template.replace("resolute", "unstable")):
                read.return_value = wrong
                with self.assertRaises(ValueError):
                    apt.source("amd64")

    def test_no_inherited_apt_config_or_caches(self):
        with tempfile.TemporaryDirectory() as work, patch.dict(os.environ, {"APT_CONFIG": "/tmp/injected"}):
            env = apt.apt_environment(Path(work), "deb [signed-by=/keys/test] file:///test resolute main\n")
            self.assertEqual(set(env), {"PATH", "LC_ALL", "DEBIAN_FRONTEND", "APT_CONFIG"})
            config = Path(env["APT_CONFIG"])
            self.assertEqual(config.parent, Path(work))
            text = config.read_text()
            for entry in ("Dir::Etc::parts", "Dir::Etc::sourceparts", "Dir::State::lists",
                          "Dir::Cache", "Dir::Etc::sourcelist"):
                self.assertIn(f'{entry} "{work}/', text)
            self.assertIn('Acquire::Check-Valid-Until "true"', text)
            self.assertIn('APT::Update::Error-Mode "any"', text)

    def test_held_or_no_repository_does_not_fetch(self):
        with patch("os.geteuid", return_value=1000), patch.object(apt, "run") as run, \
                patch.object(apt, "source", return_value=None), patch.object(apt, "check") as check:
            for state, result in (("hold", "held"), ("install", "unconfigured")):
                run.side_effect = ["amd64", f"{state} ok installed\t{OLD}\tamd64"]
                self.assertEqual(apt.main(["check"]), {"status": result, "installed": OLD})
            check.assert_not_called()

    def test_rejects_non_native_and_partial_installations(self):
        with patch.object(apt, "run") as run:
            for metadata in ("install ok installed\t1.0\tarm64", "install ok unpacked\t1.0\tamd64",
                             "install ok installed\t1.0\tamd64\ninstall ok installed\t1.0\tarm64"):
                run.return_value = metadata
                with self.assertRaises(ValueError):
                    apt.installed("amd64")


class SignedUpdateTests(unittest.TestCase):
    def test_archive_version_and_translated_notes(self):
        notes = {"en": "Release notes\nSecond line", "ru": "Новое в версии"}
        index = INDEX + "".join(f"\nX-Scout-Notes-{lang.title()}: {base64.b64encode(text.encode()).decode()}"
                                for lang, text in notes.items())
        local = f"Package: giveaway-scout\nArchitecture: amd64\nVersion: {OLD}"
        self.assertEqual(apt.package_record(index + "\n\n" + local, "amd64"), (NEW, SHA, notes))

    def test_rejects_mismatched_metadata(self):
        for bad in (INDEX.replace("amd64", "arm64"), INDEX.replace("giveaway-scout", "giveaway-scout-cli"),
                    INDEX.replace(NEW + "_", OLD + "_"), INDEX.replace(SHA, SHA[:-1]),
                    INDEX + "\nSHA256: " + SHA, INDEX + "\n\n" + INDEX, INDEX + "\nX-Scout-Notes-En: ***",
                    INDEX + "\nX-Scout-Notes-En: " + base64.b64encode(b"a" * 20001).decode()):
            with self.assertRaises(ValueError):
                apt.package_record(bad, "amd64")

    def test_refresh_failure_does_not_consult_cache(self):
        with patch.object(apt, "run", side_effect=subprocess.CalledProcessError(100, "apt-get")) as run:
            with self.assertRaises(subprocess.CalledProcessError):
                apt.check("amd64", OLD, {})
            run.assert_called_once_with("/usr/bin/apt-get", "update", env={}, timeout=60)

    @unittest.skipUnless(Path("/usr/bin/dpkg").exists(), "Uses real Debian version comparison")
    def test_debian_order_and_pin(self):
        with patch.object(apt, "run") as run:
            for current, candidate, expected in ((OLD, NEW, "available"), (NEW, NEW, "current"),
                                                 ("1.5.0", NEW, "current"), (OLD, OLD, "held")):
                run.side_effect = ["", INDEX, f"giveaway-scout:\n  Installed: {current}\n  Candidate: {candidate}"]
                self.assertEqual(apt.check("amd64", current, {})["status"], expected)

    def test_root_accepts_only_fixed_install_arguments(self):
        with patch("os.geteuid", return_value=0), patch.object(apt, "run") as run:
            for args in (["check"], ["install", "-oBad=1", SHA], ["install", NEW, "bad"],
                         ["install", NEW, SHA, "/tmp/file.deb"]):
                with self.assertRaises(ValueError):
                    apt.main(args)
            run.assert_not_called()
        with patch("os.geteuid", return_value=1000), self.assertRaises(ValueError):
            apt.main(["install", NEW, SHA])

    def test_install_rechecks_version_digest_hold_and_transaction(self):
        with patch.object(apt, "run") as run, patch.object(apt, "installed") as installed:
            for requested in ([NEW, "b" * 64], ["2", SHA]):
                with self.assertRaises(ValueError):
                    apt.install("amd64", AVAILABLE, requested, {})
            run.assert_not_called()
            for change in ("", "Remv unrelated", "Conf other", "Inst giveaway-scout-cli", "Inst unrelated"):
                run.return_value = (PREVIEW + "\n" + change) if change else ""
                with self.assertRaises(ValueError):
                    apt.install("amd64", AVAILABLE, [NEW, SHA], {})
            installed.return_value = (OLD, True)
            run.return_value = PREVIEW
            with self.assertRaises(ValueError):
                apt.install("amd64", AVAILABLE, [NEW, SHA], {})
            for call in run.call_args_list:
                self.assertIn("--simulate", call.args)

    def test_exact_upgrade_and_postcondition(self):
        for after in (NEW, OLD):
            with patch.object(apt, "run", return_value=PREVIEW) as run, \
                    patch.object(apt, "installed", side_effect=[(OLD, False), (after, False)]):
                if after == NEW:
                    apt.install("amd64", AVAILABLE, [NEW, SHA], {})
                else:
                    with self.assertRaisesRegex(ValueError, "Installed version mismatch"):
                        apt.install("amd64", AVAILABLE, [NEW, SHA], {})
                self.assertEqual(run.call_count, 2)
                preview, apply = run.call_args_list
                self.assertEqual(preview.args, (*apply.args, "--simulate"))
                self.assertEqual(apply.args[-2:], ("install", f"giveaway-scout:amd64={NEW}"))
                self.assertTrue({"--no-remove", "--only-upgrade", "--no-install-recommends"} <= set(apply.args))
                self.assertIsNone(apply.kwargs["timeout"])


if __name__ == "__main__":
    unittest.main()
