#!/usr/bin/env python3
"""Offline end-to-end checks for the Ubuntu amd64 release channel, without sudo."""

import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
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
        cls.setup = cls.packages / "giveaway-scout-setup_1.6.0-2_amd64.deb"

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

        def download(url, output):
            self.assertEqual(output.name, self.setup.name)
            self.assertNotEqual(output.parent, destination)
            urls.append(url)
            shutil.copyfile(self.setup, output)

        with patch.object(apt_pages, "download", side_effect=download):
            pages(pins, destination, "fetch")
        self.assertEqual(urls, [f"{apt_pages.ROOT}/v1.6.0/{self.setup.name}"])

    def test_release_transport_limits_protocols_and_size(self):
        url = f"{apt_pages.ROOT}/v1.6.0/{self.setup.name}"
        with patch.object(apt_pages, "subprocess") as transport:
            apt_pages.download(url, self.setup)
        transport.run.assert_called_once()
        command = transport.run.call_args.args[0]
        self.assertTrue(transport.run.call_args.kwargs["check"])
        self.assertEqual(command[:2], ["curl", "--disable"])
        self.assertEqual(command[-1], url)
        for flag, value in (("--proto", "=https"), ("--proto-redir", "=https"),
                            ("--max-filesize", str(apt_pages.LIMIT)), ("--output", str(self.setup))):
            self.assertEqual(command[command.index(flag) + 1], value)

    def test_legacy_pins_download_three_debs_without_setup(self):
        legacy = dict(self.channel)
        del legacy["setup_sha256"]
        destination = self.root / "legacy"

        def download(url, output):
            self.assertEqual(output.parent, destination)
            self.assertIn(output.name, legacy["sha256"])
            self.assertEqual(url, f"{apt_pages.ROOT}/v1.6.0/{output.name}")
            shutil.copyfile(self.packages / output.name, output)

        with patch.object(apt_pages, "download", side_effect=download) as transport:
            apt_pages.fetch(legacy, destination)
        self.assertEqual(transport.call_count, 3)
        self.assertEqual({p.name: build.repository.digest(p) for p in destination.iterdir()}, legacy["sha256"])

    def test_shared_release_tag_keeps_debian_revision_in_package_names_only(self):
        for version, tag in (("1.7.0-1", "v1.7.0"), ("1.7.0-12", "v1.7.0"), ("2.10.3-1", "v2.10.3")):
            with self.subTest(version=version):
                pins = {**self.channel, "version": version}
                names = {f"{package}_{version}_amd64.deb" for package in (build.GUI, build.CLI, build.REPO)}
                pins["sha256"] = dict.fromkeys(names, "0" * 64)
                destination = self.root / f"fetch-{version}"
                with patch.object(apt_pages, "download") as transport, patch.object(apt_pages, "unpack_setup") as unpack:
                    unpack.side_effect = lambda channel, setup, folder: folder.mkdir()
                    apt_pages.fetch(pins, destination)
                transport.assert_called_once()
                setup = f"giveaway-scout-setup_{version}_amd64.deb"
                self.assertEqual(transport.call_args.args[0], f"{apt_pages.ROOT}/{tag}/{setup}")
                self.assertEqual(transport.call_args.args[1].name, setup)
                del pins["setup_sha256"]
                legacy = self.root / f"legacy-{version}"
                with patch.object(apt_pages, "download") as transport, patch.object(apt_pages, "check_inputs") as check:
                    apt_pages.fetch(pins, legacy)
                self.assertCountEqual([call.args[0] for call in transport.call_args_list],
                                      [f"{apt_pages.ROOT}/{tag}/{name}" for name in names])
                check.assert_called_once_with(pins, legacy)

    def test_pinned_release_and_real_apt_downloads(self):
        fetched = self.root / "downloads"
        self.assertEqual(self.channel["setup_sha256"], build.repository.digest(self.setup))
        # A weekly refresh of a previously pinned release must not depend on
        # the currently checked-out launcher's contents or build tools.
        with patch.object(build, "HERE", self.root / "missing-checkout"):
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

    def test_invalid_setup_digest_never_selects_legacy(self):
        with patch.object(apt_pages, "download") as transport:
            for value in (None, False, [], "", "0" * 63, "A" * 64, "-" * 64):
                with self.subTest(value=value), self.assertRaisesRegex(ValueError, "Invalid Scout release pins"):
                    apt_pages.fetch({**self.channel, "setup_sha256": value}, self.root / "invalid-pin")
            transport.assert_not_called()

    def test_setup_digest_checked_before_parsing_and_no_fallback(self):
        destination = self.root / "wrong-setup"
        with patch.object(apt_pages, "download", side_effect=lambda url, target: target.write_bytes(b"not a deb")) as get, \
                patch.object(apt_pages, "setup_tar") as parse, self.assertRaisesRegex(ValueError, "Setup checksum"):
            apt_pages.fetch(self.channel, destination)
        get.assert_called_once()
        parse.assert_not_called()
        self.assertFalse(destination.exists())
        with patch.object(apt_pages, "download", side_effect=OSError("download failed")) as get, \
                self.assertRaisesRegex(OSError, "download failed"):
            apt_pages.fetch(self.channel, destination)
        get.assert_called_once()
        self.assertFalse(destination.exists())

    def test_fetch_requires_a_fresh_directory_and_regular_setup(self):
        occupied = self.root / "occupied"
        occupied.mkdir()
        (occupied / "old").write_bytes(b"keep")
        with patch.object(apt_pages, "download") as get, self.assertRaises(FileExistsError):
            apt_pages.fetch(self.channel, occupied)
        get.assert_not_called()
        self.assertEqual((occupied / "old").read_bytes(), b"keep")
        with patch.object(apt_pages, "download", side_effect=lambda url, target: target.symlink_to(self.setup)), \
                self.assertRaisesRegex(ValueError, "bounded regular file"):
            apt_pages.fetch(self.channel, self.root / "link")
        with patch.object(apt_pages, "LIMIT", self.setup.stat().st_size - 1), \
                self.assertRaisesRegex(ValueError, "bounded regular file"):
            self.fetch(self.pins, self.root / "large")

    def repin(self, directory, output):
        pages(output, directory, "pin", "--keyring", self.keyring,
              "--version", self.channel["version"], "--primary", self.channel["primary"],
              "--signing", self.channel["signing"])

    def test_pin_requires_setup_and_matching_sibling_packages(self):
        with tempfile.TemporaryDirectory(dir=self.root) as tmp:
            directory = Path(tmp)
            for name in self.channel["sha256"]:
                shutil.copyfile(self.packages / name, directory / name)
            output = directory / "pins.json"
            with self.assertRaisesRegex(ValueError, "bounded regular file"):
                self.repin(directory, output)
            shutil.copyfile(self.setup, directory / self.setup.name)
            # The neighbouring CLI remains a genuine DEB with the same version
            # but different bytes, not the one contained in the reviewed setup.
            cli, = directory.glob("giveaway-scout-cli_*.deb")
            stage = directory / "stage"
            subprocess.run(["dpkg-deb", "--raw-extract", cli, stage], check=True)
            (stage / "usr/share/doc/giveaway-scout-cli/service.txt").write_text("different")
            self.build_fixture(stage, cli)
            with self.assertRaisesRegex(ValueError, "checksum mismatch"):
                self.repin(directory, output)
            self.assertFalse(output.exists())

    def build_fixture(self, stage, output):
        subprocess.run(["dpkg-deb", "--root-owner-group", "--build", stage, output],
                       check=True, stdout=subprocess.DEVNULL)

    def test_setup_control_payload_and_nested_package_identities(self):
        def edit_control(stage, field, value):
            path = stage / "DEBIAN/control"
            lines = path.read_text().splitlines()
            self.assertEqual(sum(line.startswith(field + ":") for line in lines), 1)
            path.write_text("".join((f"{field}: {value}" if line.startswith(field + ":") else line) + "\n"
                                    for line in lines))

        for change in ("Package", "Architecture", "Version", "postinst", "extra", "removed", "corrupt",
                       "link", "non-elf", "wrong-architecture", "changed-launcher", "wrong-inner-version"):
            with self.subTest(change=change), tempfile.TemporaryDirectory(dir=self.root) as tmp:
                directory = Path(tmp)
                stage = directory / "stage"
                # Only a locally built, trusted fixture is unpacked by the test.
                subprocess.run(["dpkg-deb", "--raw-extract", self.setup, stage], check=True)
                channel = {**self.channel, "sha256": self.channel["sha256"].copy()}
                components = stage / apt_pages.COMPONENTS
                cli, = components.glob("giveaway-scout-cli_*.deb")
                exe = stage / apt_pages.EXECUTABLE
                if change in ("Package", "Architecture", "Version"):
                    edit_control(stage, change, {"Package": "unexpected", "Architecture": "arm64",
                                                 "Version": "1.6.0-3"}[change])
                elif change == "postinst":
                    post = stage / "DEBIAN/postinst"
                    post.write_text("#!/bin/sh\nexit 1\n")
                    post.chmod(0o755)
                elif change == "extra":
                    (components / "extra.deb").write_bytes(b"extra")
                elif change == "removed":
                    cli.unlink()
                elif change == "corrupt":
                    cli.write_bytes(b"corrupt")
                elif change == "link":
                    cli.unlink()
                    cli.symlink_to(self.packages / cli.name)
                elif change == "non-elf":
                    exe.write_bytes(b"not a native executable")
                elif change == "wrong-architecture":
                    with exe.open("r+b") as output:
                        output.seek(18)
                        output.write((183).to_bytes(2, "little"))
                elif change == "changed-launcher":
                    (stage / apt_pages.DESKTOP).write_text("[Desktop Entry]\nExec=other\n")
                elif change == "wrong-inner-version":
                    nested = directory / "nested"
                    subprocess.run(["dpkg-deb", "--raw-extract", cli, nested], check=True)
                    edit_control(nested, "Version", "1.6.0-3")
                    self.build_fixture(nested, cli)
                    channel["sha256"][cli.name] = build.repository.digest(cli)
                altered = directory / self.setup.name
                self.build_fixture(stage, altered)
                channel["setup_sha256"] = build.repository.digest(altered)
                if change == "changed-launcher":
                    for name in self.channel["sha256"]:
                        shutil.copyfile(self.packages / name, directory / name)
                    with self.assertRaisesRegex(ValueError, "launcher differs"):
                        self.repin(directory, directory / "pins.json")
                    continue
                destination = directory / "fetched"
                with patch.object(apt_pages, "download", side_effect=lambda url, target: shutil.copyfile(altered, target)) as get, \
                        self.assertRaises(ValueError):
                    apt_pages.fetch(channel, destination)
                get.assert_called_once()
                self.assertFalse(destination.exists())

    def test_strict_tar_member_allowlist_and_stream_limits(self):
        name = "./usr/bin/sample"
        layout = {name: (0o755, 4)}
        for case in ("../sample", "/usr/bin/sample", "./usr/../sample", "./usr//bin/sample", "duplicate",
                     "symlink", "hardlink", "fifo", "size", "oversize", "suid", "owner", "trailing", "truncated"):
            with self.subTest(case=case):
                content = io.BytesIO()
                with tarfile.open(fileobj=content, mode="w") as archive:
                    item = tarfile.TarInfo(case if "/" in case else name)
                    item.uid = 1 if case == "owner" else 0
                    item.mode = 0o4755 if case == "suid" else 0o755
                    item.type = {"symlink": tarfile.SYMTYPE, "hardlink": tarfile.LNKTYPE,
                                 "fifo": tarfile.FIFOTYPE}.get(case, tarfile.REGTYPE)
                    if item.issym() or item.islnk():
                        item.linkname = "target"
                    item.size = 0 if case == "size" else 5 if case == "oversize" else 4
                    archive.addfile(item, io.BytesIO(b"sample"))
                    if case == "duplicate":
                        archive.addfile(item, io.BytesIO(b"sample"))
                raw = content.getvalue()
                if case == "trailing":
                    raw += b"unexpected"
                if case == "truncated":
                    raw = raw[:514]
                with self.assertRaises(ValueError):
                    apt_pages.read_setup_tar(io.BytesIO(raw), layout, {})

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
