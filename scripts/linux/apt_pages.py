#!/usr/bin/env python3
"""Pin accepted Ubuntu packages, fetch those exact bytes and sign an APT tree for Pages."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile

import build
from build import GUI, CLI, REPO, KEYRING, repository


ROOT = "https://github.com/gogolevmatvey/giveaway-scout/releases/download"
LIMIT = 950_000_000  # Leave room for indexes within the Pages site limit.


def packages(channel):
    return {f"{name}_{channel['version']}_amd64.deb": name for name in (GUI, CLI, REPO)}


def validate(channel):
    if (set(channel) != {"version", "primary", "signing", "keyring", "sha256", "notes"}
            or not build.STABLE_VERSION.fullmatch(channel["version"])
            or not all(re.fullmatch(r"(?:[A-F0-9]{40}|[A-F0-9]{64})", channel[k])
                       for k in ("primary", "signing"))
            or channel["primary"] == channel["signing"]
            or set(channel["sha256"]) != set(packages(channel))
            or not all(re.fullmatch(r"[a-f0-9]{64}", digest)
                       for digest in [channel["keyring"], *channel["sha256"].values()])
            or not set(channel["notes"]) <= {"en", "ru"}
            or not all(isinstance(s, str) and s.strip() and len(s) <= repository.MAX_NOTES_CHARS
                       and "\0" not in s for s in channel["notes"].values())):
        raise ValueError("Invalid Scout release pins")
    return channel


def check_inputs(channel, directory):
    result = []
    total = 0
    for filename, name in packages(validate(channel)).items():
        path = directory / filename
        if path.is_symlink() or not path.is_file():
            raise ValueError(f"Expected regular file {filename}")
        total += path.stat().st_size
        if total > LIMIT or repository.digest(path) != channel["sha256"][filename]:
            raise ValueError(f"Size limit or checksum mismatch for {filename}")
        if repository.inspect_package(path) != (name, channel["version"], "amd64"):
            raise ValueError(f"Unexpected package identity for {filename}")
        result.append(path)
    return result


def pin(args):
    # Run only on a locally accepted set, never on a URL or a mutable 'latest' release.
    channel = dict(version=args.version, primary=args.primary.upper(),
                   signing=args.signing.upper(), keyring=repository.digest(args.keyring),
                   notes={}, sha256={})
    for lang in ("en", "ru"):
        notes = getattr(args, "notes_" + lang)
        if notes:
            channel["notes"][lang] = notes.read_text(encoding="utf-8-sig")
    channel["sha256"] = dict.fromkeys(packages(channel), "0" * 64)
    validate(channel)
    public = build.validate_public_keyring(args.keyring, channel["keyring"],
                                          channel["primary"], channel["signing"])
    for filename in packages(channel):
        channel["sha256"][filename] = repository.digest(args.packages / filename)
    for path in check_inputs(channel, args.packages):
        if path.name.startswith(REPO + "_"):
            repository.check_repository_deb(path, "resolute", "amd64", public)
    # The wizard and APT must install the exact same GUI, CLI and repository DEBs.
    expected = channel["sha256"]
    stem = f"{GUI}_{args.version}_amd64"
    with tarfile.open(args.packages / (stem + ".tar.xz"), "r:xz") as archive:
        members = archive.getmembers()
        names = {f"{stem}/{name}" for name in (*expected, "packages.json", "install.py", "service.txt")}
        if (len(members) != len(names) or {m.name for m in members} != names
                or not all(m.isfile() and m.uid == m.gid == 0
                           and m.mode == (0o755 if m.name.endswith("/install.py") else 0o644)
                           for m in members)):
            raise ValueError("Unexpected wizard contents or permissions")
        for name in ("install.py", "service.txt"):
            data = archive.extractfile(f"{stem}/{name}").read()
            if data.replace(b"\r\n", b"\n") != (build.HERE / name).read_bytes().replace(b"\r\n", b"\n"):
                raise ValueError("Wizard files do not match this checkout")
        manifest = json.load(archive.extractfile(stem + "/packages.json"))
        if manifest != expected:
            raise ValueError("Wizard package selection does not match the repository")
        for name, checksum in expected.items():
            if hashlib.file_digest(archive.extractfile(f"{stem}/{name}"), "sha256").hexdigest() != checksum:
                raise ValueError("Wizard package checksum mismatch")
    with args.channel.open("x", encoding="utf-8") as output:
        json.dump(channel, output, ensure_ascii=False, indent=2, sort_keys=True)
        output.write("\n")


def fetch(channel, directory):
    validate(channel)
    # Windows and Ubuntu share vX.Y.Z. Only DEB filenames include the Debian revision.
    version, _ = channel["version"].rsplit("-", 1)
    directory.mkdir()
    for filename in packages(channel):
        url = f"{ROOT}/v{version}/{filename}"
        subprocess.run(["curl", "--disable", "--fail", "--silent", "--show-error", "--location",
                        "--proto", "=https", "--proto-redir", "=https", "--max-redirs", "4",
                        "--max-time", "300", "--max-filesize", str(LIMIT), "--retry", "2",
                        "--output", str(directory / filename), url], check=True)
    check_inputs(channel, directory)


def assert_signer(home, channel):
    # --export-secret-subkeys leaves a dummy primary (#) and one usable signing subkey (+).
    entries = repository.run(["gpg", "--no-options", "--batch", "--homedir", str(home),
                              "--with-colons", "--list-secret-keys"]).decode().splitlines()
    rows = [line.split(":") for line in entries]
    if ([(r[0], r[14]) for r in rows if r[0] in ("sec", "ssb")] != [("sec", "#"), ("ssb", "+")]
            or [r[9] for r in rows if r[0] == "fpr"] != [channel["primary"], channel["signing"]]):
        raise ValueError("An isolated signing subkey is required. Do not use the primary secret key.")


def prepare(channel, directory, output, home):
    inputs = check_inputs(channel, directory)
    assert_signer(home, channel)
    with tempfile.TemporaryDirectory(dir=output.parent) as temp:
        temp = Path(temp)
        public = temp / KEYRING
        public.write_bytes(repository.run(["gpg", "--no-options", "--batch", "--homedir", str(home),
                                           "--export-options", "export-minimal", "--export", channel["primary"]]))
        build.validate_public_keyring(public, channel["keyring"], channel["primary"], channel["signing"])
        notes = {}
        for language, text in channel["notes"].items():
            filename = temp / language
            filename.write_text(text, encoding="utf-8")
            notes["notes_" + language] = filename
        destination = repository.prepare(argparse.Namespace(
            suite="resolute", deb=inputs, output=temp / "apt", gpg_home=home,
            signing_key=channel["signing"], valid_days=30, epoch=None, **notes))
        meta = json.loads((destination / "repository.json").read_text())
        actual = {Path(p["file"]).name: p["sha256"] for p in meta["packages"]}
        if (actual != channel["sha256"] or (destination / KEYRING).read_bytes() != public.read_bytes()
                or any(p.is_symlink() for p in destination.rglob("*"))):
            raise ValueError("Signed snapshot differs from the accepted package set")
        output.mkdir()
        destination.rename(output / "apt")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--channel", type=Path, required=True)
    parser.add_argument("--packages", type=Path, required=True)
    commands = parser.add_subparsers(dest="action", required=True)
    freeze = commands.add_parser("pin", help="Create a new release pin file for review")
    freeze.add_argument("--keyring", type=Path, required=True)
    for name in ("version", "primary", "signing"):
        freeze.add_argument("--" + name, required=True)
    for lang in ("en", "ru"):
        freeze.add_argument("--notes-" + lang, type=Path)
    commands.add_parser("fetch", help="Download and verify the pinned GitHub Release DEBs")
    sign = commands.add_parser("sign", help="Generate a fresh local Pages artifact")
    sign.add_argument("--output", type=Path, required=True)
    sign.add_argument("--gpg-home", type=Path, required=True)
    args = parser.parse_args()
    if args.action == "pin":
        pin(args)
        return
    channel = validate(json.loads(args.channel.read_text(encoding="utf-8")))
    if args.action == "fetch":
        fetch(channel, args.packages)
    else:
        prepare(channel, args.packages, args.output, args.gpg_home)


if __name__ == "__main__":
    main()
