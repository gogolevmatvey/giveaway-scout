#!/usr/bin/env python3
"""Offline end-to-end checks for the Ubuntu amd64 release channel, without sudo."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import unittest
from unittest.mock import patch

import apt_pages
import build
import test_packages
from verify_apt_channel import verify


def pages(channel, directory, *arguments):
    argv = ["apt_pages.py", "--channel", channel, "--packages", directory, *arguments]
    with patch.object(sys, "argv", list(map(str, argv))):
        apt_pages.main()


class PagesTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if os.geteuid() == 0:
            raise RuntimeError("Run as a regular user without sudo")
        if subprocess.check_output(["dpkg", "--print-architecture"], text=True).strip() != "amd64":
            raise unittest.SkipTest("The public Ubuntu channel targets amd64")

        fixture = test_packages.PackageTests()
        cls.addClassCleanup(fixture.doCleanups)
        fixture.setUp()
        gpg = fixture.public_fixture()
        args = fixture.args
        cls.root = fixture.root
        cls.keyring = args.public_keyring
        cls.packages = build.build(args)
        cls.pins = cls.root / "pins.json"
        notes = cls.root / "notes.ru"
        notes.write_text("Обновление Scout\nВторая строка.", encoding="utf-8")
        pages(cls.pins, cls.packages, "pin", "--keyring", cls.keyring,
              "--version", args.version,
              "--primary", args.primary_fingerprint, "--signing", args.signing_fingerprint,
              "--notes-ru", notes)
        cls.channel = json.loads(cls.pins.read_text(encoding="utf-8"))

        # Simulate the signing job with only the temporary signing subkey.
        cls.home = cls.root / "online"
        cls.home.mkdir(mode=0o700)
        cls.addClassCleanup(subprocess.run, ["gpgconf", "--homedir", cls.home, "--kill", "gpg-agent"],
                            check=False)
        subprocess.run(["gpg", "--no-options", "--batch", "--homedir", cls.home, "--import"],
                       input=gpg("--export-secret-subkeys", args.signing_fingerprint + "!"),
                       capture_output=True, check=True)
        cls.site = cls.root / "pages"
        pages(cls.pins, cls.packages, "sign", "--output", cls.site, "--gpg-home", cls.home)
        cls.repo = cls.site / "apt"

    def fetch(self, pins, destination):
        # Mock only the release transport. dpkg-deb still reads every downloaded file.
        urls = []

        def download(command, *, check):
            self.assertTrue(check)
            self.assertEqual(command[0], "curl")
            output = Path(command[command.index("--output") + 1])
            self.assertEqual(output.parent, destination)
            self.assertIn(output.name, self.channel["sha256"])
            urls.append(command[-1])
            self.assertEqual(command[-1], f"{apt_pages.ROOT}/v1.6.0/{output.name}")
            shutil.copyfile(self.packages / output.name, output)

        with patch.object(apt_pages, "subprocess") as transport:
            transport.run.side_effect = download
            pages(pins, destination, "fetch")
        self.assertEqual(len(set(urls)), 3)

    def test_shared_release_tag_keeps_debian_revision_in_package_names_only(self):
        for version, tag in (("1.7.0-1", "v1.7.0"), ("1.7.0-12", "v1.7.0"), ("2.10.3-1", "v2.10.3")):
            with self.subTest(version=version):
                pins = {**self.channel, "version": version}
                names = {f"{package}_{version}_amd64.deb" for package in (build.GUI, build.CLI, build.REPO)}
                pins["sha256"] = dict.fromkeys(names, "0" * 64)
                destination = self.root / f"fetch-{version}"
                with patch.object(apt_pages, "subprocess") as transport, patch.object(apt_pages, "check_inputs") as check:
                    apt_pages.fetch(pins, destination)
                self.assertCountEqual([call.args[0][-1] for call in transport.run.call_args_list],
                                      [f"{apt_pages.ROOT}/{tag}/{name}" for name in names])
                check.assert_called_once_with(pins, destination)

    def test_pinned_release_and_real_apt_downloads(self):
        fetched = self.root / "downloads"
        self.fetch(self.pins, fetched)
        self.assertEqual({path.name: build.repository.digest(path) for path in fetched.iterdir()},
                         self.channel["sha256"])
        self.assertEqual(self.channel["notes"], {"ru": "Обновление Scout\nВторая строка."})
        # apt-get update and download use only the signed file: tree. Capture
        # the files before verify() clears the isolated APT state.
        downloaded = {}
        check_inputs = apt_pages.check_inputs

        def inspect(channel, directory):
            files = check_inputs(channel, directory)
            downloaded.update({path.name: build.repository.digest(path) for path in files})
            return files

        with patch.object(apt_pages, "check_inputs", inspect):
            digest = build.repository.digest(self.repo / "dists/resolute/InRelease")
            verify(self.channel, self.keyring, self.repo, digest)
        self.assertEqual(len(downloaded), 3)
        self.assertEqual(downloaded, self.channel["sha256"])

    def test_old_signed_deployment_rejected_even_with_the_same_packages(self):
        with self.assertRaisesRegex(ValueError, "does not match this deployment"):
            verify(self.channel, self.keyring, self.repo, "0" * 64)

    def test_channel_rejects_browser_pins_and_additional_packages(self):
        self.assertEqual(set(apt_pages.packages(self.channel).values()), {build.GUI, build.CLI, build.REPO})
        with self.assertRaisesRegex(ValueError, "Invalid Scout release pins"):
            apt_pages.validate({**self.channel, "wpe": "2.54.5-1"})
        for name in ("giveaway-scout-wpe", "chromium-browser"):
            checksums = {**self.channel["sha256"], f"{name}_1.6.0-2_amd64.deb": "0" * 64}
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "Invalid Scout release pins"):
                apt_pages.validate({**self.channel, "sha256": checksums})

    def test_signing_job_rejects_primary_secret_key(self):
        output = self.root / "unsafe"
        with self.assertRaisesRegex(ValueError, "isolated signing subkey"):
            pages(self.pins, self.packages, "sign", "--output", output,
                  "--gpg-home", self.root / "isolated-gpg")
        self.assertFalse(output.exists())

    def test_modified_pins_rejected_by_fetch_sign_and_verify(self):
        channel = json.loads(self.pins.read_text(encoding="utf-8"))
        name = next(iter(channel["sha256"]))
        channel["sha256"][name] = "0" * 64
        altered = self.root / "modified.json"
        altered.write_text(json.dumps(channel), encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "checksum mismatch"):
            self.fetch(altered, self.root / "bad-downloads")
        with self.assertRaisesRegex(ValueError, "checksum mismatch"):
            pages(altered, self.packages, "sign", "--output", self.root / "bad", "--gpg-home", self.home)
        with self.assertRaisesRegex(ValueError, "Unexpected signed index record"):
            verify(channel, self.keyring, self.repo)

    def test_mixed_versions_rejected_even_with_matching_hashes(self):
        directory = shutil.copytree(self.packages, self.root / "mixed")
        package, = directory.glob(f"{build.CLI}_*.deb")
        stage = self.root / "old-cli"
        subprocess.run(["dpkg-deb", "--raw-extract", package, stage], check=True)
        control = stage / "DEBIAN/control"
        control.write_text(control.read_text().replace("Version: 1.6.0-2", "Version: 1.6.0-1"))
        subprocess.run(["dpkg-deb", "--root-owner-group", "--build", stage, package],
                       check=True, stdout=subprocess.DEVNULL)
        channel = json.loads(self.pins.read_text(encoding="utf-8"))
        channel["sha256"][package.name] = build.repository.digest(package)
        with self.assertRaisesRegex(ValueError, "Unexpected package identity"):
            apt_pages.prepare(channel, directory, self.root / "mixed-site", self.home)

    def test_apt_rejects_modified_signature_input(self):
        repository = shutil.copytree(self.repo, self.root / "bad-release")
        release = repository / "dists/resolute/InRelease"
        release.write_bytes(release.read_bytes().replace(b"Label: Giveaway Scout", b"Label: Altered"))
        with self.assertRaisesRegex(ValueError, "apt-get update failed"):
            verify(self.channel, self.keyring, repository)

    def test_signed_index_requires_an_expiry(self):
        repository = shutil.copytree(self.repo, self.root / "no-expiry")
        distribution = repository / "dists/resolute"
        release = (distribution / "Release").read_bytes()
        unsigned = b"".join(line for line in release.splitlines(keepends=True)
                            if not line.startswith(b"Valid-Until:"))
        signed = subprocess.run(["gpg", "--no-options", "--batch", "--homedir", self.home,
                                 "--local-user", self.channel["signing"] + "!", "--clearsign"],
                                check=True, input=unsigned, capture_output=True)
        (distribution / "InRelease").write_bytes(signed.stdout)
        with self.assertRaisesRegex(ValueError, "Valid-Until"):
            verify(self.channel, self.keyring, repository)

    def test_minimal_apt_host_pins_keyring_and_exact_subkey_without_gpg(self):
        with patch("verify_apt_channel.shutil.which", return_value=None):
            verify(self.channel, self.keyring, self.repo)
            with self.assertRaisesRegex(ValueError, "keyring SHA256 mismatch"):
                verify({**self.channel, "keyring": "0" * 64}, self.keyring, self.repo)
            with self.assertRaisesRegex(ValueError, "apt-get update failed"):
                verify({**self.channel, "signing": "F" * 40}, self.keyring, self.repo)

    def test_apt_rejects_modified_cli(self):
        repository = shutil.copytree(self.repo, self.root / "bad-package")
        package, = repository.rglob(f"{build.CLI}_*.deb")
        original = package.read_bytes()
        package.write_bytes(original[:-1] + bytes([original[-1] ^ 1]))
        with self.assertRaisesRegex(ValueError, "apt-get download failed|checksum mismatch"):
            verify(self.channel, self.keyring, repository)


if __name__ == "__main__":
    unittest.main()
