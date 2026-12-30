#!/usr/bin/env python3
"""Verify the Scout Pages channel or a staged apt/ tree without installing anything."""

import argparse
import base64
from datetime import datetime, timedelta, timezone
from email.parser import BytesHeaderParser
from email.utils import parsedate_to_datetime
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

import apt_pages
from build import GUI, KEYRING, PUBLIC_APT_URL, REPO, repository, validate_public_keyring


def apt_environment(work, uri, signing):
    # APT_CONFIG is read before apt.conf.d. Keep even hooks, credentials, preferences,
    # dpkg status and trust roots independent of the machine running this check.
    for folder in ("empty", "lists/partial", "cache/archives/partial", "log"):
        (work / folder).mkdir(parents=True)
    (work / "status").touch()
    (work / "scout.sources").write_text(
        f"Types: deb\nURIs: {uri}\nSuites: resolute\nComponents: main\nArchitectures: amd64\n"
        f"Signed-By: {work / KEYRING} {signing}!\n", encoding="ascii")
    options = {
        "Dir::Etc": work, "Dir::Etc::parts": work / "empty", "Dir::Etc::main": "-",
        "Dir::Etc::sourceparts": work / "empty", "Dir::Etc::sourcelist": work / "scout.sources",
        "Dir::Etc::trustedparts": work / "empty", "Dir::Etc::preferencesparts": work / "empty",
        "Dir::Etc::netrcparts": work / "empty", "Dir::State": work, "Dir::State::status": work / "status",
        "Dir::State::lists": work / "lists", "Dir::Cache": work / "cache", "Dir::Log": work / "log",
        "Dir::Cache::pkgcache": "", "Dir::Cache::srcpkgcache": "", "APT::Architecture": "amd64",
        "Acquire::Languages": "none", "Acquire::Retries": "0", "Acquire::https::Timeout": "30",
        "Acquire::http::AllowRedirect": "false", "Acquire::https::AllowRedirect": "false",
        "Acquire::Check-Date": "true", "Acquire::Check-Valid-Until": "true",
        "Acquire::Max-ValidTime": "2592000", "APT::Update::Error-Mode": "any",
    }
    config = work / "apt.conf"
    config.write_text("".join(f'{name} "{value}";\n' for name, value in options.items()), encoding="ascii")
    return {"APT_CONFIG": str(config), "HOME": str(work), "PATH": "/usr/bin:/bin", "LC_ALL": "C"}


def check_release(lists, expected_digest=None):
    # APT has authenticated the cached file. Additionally require explicit expiry:
    # Check-Valid-Until on its own accepts a Release with no Valid-Until field.
    release, = lists.glob("*_InRelease")
    if expected_digest is not None and repository.digest(release) != expected_digest:
        raise ValueError("The published InRelease does not match this deployment")
    body = release.read_bytes().replace(b"\r\n", b"\n").partition(b"\n\n")[2]
    fields = BytesHeaderParser().parsebytes(body.partition(b"\n-----BEGIN PGP SIGNATURE-----")[0])
    expected = {"Origin": "Giveaway Scout", "Suite": "resolute", "Codename": "resolute",
                "Components": "main", "Architectures": "amd64"}
    if any(fields.get_all(k) != [v] for k, v in expected.items()):
        raise ValueError("Unexpected Scout release identity")
    if any(len(fields.get_all(k, [])) != 1 for k in ("Date", "Valid-Until")):
        raise ValueError("Expected one Date and Valid-Until in InRelease")
    start = parsedate_to_datetime(fields["Date"])
    end = parsedate_to_datetime(fields["Valid-Until"])
    now = datetime.now(timezone.utc)
    if (start.tzinfo is None or end.tzinfo is None or not start <= now < end
            or end - start > timedelta(days=30)):
        raise ValueError("Scout InRelease is outside its permitted validity period")


def verify(channel: dict, keyring: Path, local_repository: Path | None = None,
           inrelease_sha256: str | None = None) -> None:
    if os.geteuid() == 0:
        raise ValueError("Run as a regular user without sudo")
    apt_pages.validate(channel)
    if shutil.which("gpg"):
        public = validate_public_keyring(keyring, channel["keyring"], channel["primary"], channel["signing"])
    else:
        # Minimal APT hosts may have only sqv. Still pin both the keyring bytes
        # and the exact signing subkey via Signed-By.
        if keyring.is_symlink() or not keyring.is_file() or not 0 < keyring.stat().st_size <= 128 * 1024:
            raise ValueError("Expected a small regular public keyring")
        public = keyring.read_bytes()

    uri = PUBLIC_APT_URL
    if local_repository is not None:
        if not local_repository.is_dir():
            raise ValueError("Expected the local apt/ directory")
        uri = local_repository.resolve(strict=True).as_uri() + "/"

    with tempfile.TemporaryDirectory(prefix="scout-channel-", dir="/tmp") as directory:
        work = Path(directory)
        (work / KEYRING).write_bytes(public)
        if repository.digest(work / KEYRING) != channel["keyring"]:
            raise ValueError("Public keyring SHA256 mismatch")
        env = apt_environment(work, uri, channel["signing"])

        def apt(tool, *args):
            result = subprocess.run([f"/usr/bin/apt-{tool}", *args], cwd=work, env=env,
                                    stdin=subprocess.DEVNULL, capture_output=True, timeout=600)
            if result.returncode:
                raise ValueError(f"apt-{tool} {args[0]} failed: {result.stderr.decode(errors='replace').strip()}")
            return result.stdout

        apt("get", "update")
        check_release(work / "lists", inrelease_sha256)
        requested = []
        total = 0
        for filename, name in apt_pages.packages(channel).items():
            version = channel["version"]
            # Validate the signed index before letting APT use the package path.
            raw, = apt("cache", "show", f"{name}:amd64").strip().split(b"\n\n")
            fields = BytesHeaderParser().parsebytes(raw)
            expected = {"Package": name, "Version": version, "Architecture": "amd64",
                        "Filename": f"pool/main/g/{GUI}/amd64/{filename}",
                        "SHA256": channel["sha256"][filename]}
            if any(fields.get_all(k) != [v] for k, v in expected.items()):
                raise ValueError(f"Unexpected signed index record for {name}")
            if name == GUI:
                for lang in ("en", "ru"):
                    note = channel["notes"].get(lang)
                    encoded = [base64.b64encode(note.encode()).decode()] if note else []
                    if fields.get_all(f"X-Scout-Notes-{lang}", []) != encoded:
                        raise ValueError(f"Unexpected {lang} release notes")
            size, = fields.get_all("Size", [])
            if not size.isdecimal() or not 0 < int(size) <= apt_pages.LIMIT - total:
                raise ValueError("Unexpected package size")
            total += int(size)
            requested.append(f"{name}:amd64={version}")

        apt("get", "download", *requested)
        for path in apt_pages.check_inputs(channel, work):
            if path.name.startswith(REPO + "_"):
                repository.check_repository_deb(path, "resolute", "amd64", public)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--channel", type=Path, required=True)
    parser.add_argument("--keyring", type=Path, required=True)
    parser.add_argument("--inrelease-sha256", help="Require this exact deployment, even for weekly renewals")
    parser.add_argument("--local-repository", type=Path, help="Local apt/ directory instead of GitHub Pages")
    args = parser.parse_args()
    try:
        channel = json.loads(args.channel.read_text(encoding="utf-8"))
        verify(channel, args.keyring, args.local_repository, args.inrelease_sha256)
    except (OSError, ValueError, TypeError, KeyError, subprocess.SubprocessError) as error:
        parser.exit(1, f"APT channel verification failed: {error}\n")
    print("PASS: verified the signed resolute/amd64 index and all pinned DEBs using APT.")


if __name__ == "__main__":
    main()
