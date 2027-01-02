#!/usr/bin/env python3
"""Pin accepted Ubuntu packages, fetch those exact bytes and sign an APT tree for Pages."""

import argparse
from contextlib import nullcontext
from email.parser import BytesParser
import hashlib
import json
from pathlib import Path, PurePosixPath
import re
import subprocess
import tarfile
import tempfile

import build
from build import GUI, CLI, REPO, SETUP, KEYRING, repository


ROOT = "https://github.com/gogolevmatvey/giveaway-scout/releases/download"
LIMIT = 950_000_000  # Leave room for indexes within the Pages site limit.
COMPONENTS = f"./usr/lib/{SETUP}/packages/"
EXECUTABLE = f"./usr/bin/{SETUP}"
DESKTOP = "./usr/share/applications/com.giveawayscout.setup.desktop"
PIN_FIELDS = {"version", "primary", "signing", "keyring", "sha256", "notes"}


def packages(channel):
    return {f"{name}_{channel['version']}_amd64.deb": name for name in (GUI, CLI, REPO)}


def setup_filename(channel):
    return f"{SETUP}_{channel['version']}_amd64.deb"


def validate(channel):
    # Only the historical three-asset releases have no setup digest. Neither
    # null nor an invalid digest can switch a new release to that transport.
    if (not isinstance(channel, dict) or set(channel) not in (PIN_FIELDS, PIN_FIELDS | {"setup_sha256"})
            or not isinstance(channel["version"], str)
            or not build.STABLE_VERSION.fullmatch(channel["version"])
            or not all(isinstance(channel[k], str) and re.fullmatch(r"(?:[A-F0-9]{40}|[A-F0-9]{64})", channel[k])
                       for k in ("primary", "signing"))
            or channel["primary"] == channel["signing"]
            or not isinstance(channel["sha256"], dict) or set(channel["sha256"]) != set(packages(channel))
            or not all(isinstance(digest, str) and re.fullmatch(r"[a-f0-9]{64}", digest)
                       for digest in [channel["keyring"], *channel["sha256"].values()])
            or ("setup_sha256" in channel and (not isinstance(channel["setup_sha256"], str)
                                              or not re.fullmatch(r"[a-f0-9]{64}", channel["setup_sha256"])))
            or not isinstance(channel["notes"], dict) or not set(channel["notes"]) <= {"en", "ru"}
            or not all(isinstance(s, str) and s.strip() and len(s) <= repository.MAX_NOTES_CHARS
                       and "\0" not in s for s in channel["notes"].values())):
        raise ValueError("Invalid Scout release pins")
    return channel


def bounded_digest(path):
    if path.is_symlink() or not path.is_file() or not 0 < path.stat().st_size <= LIMIT:
        raise ValueError(f"Expected a bounded regular file: {path.name}")
    return repository.digest(path)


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


def read_setup_tar(stream, layout, targets):
    """Only plain dpkg-deb tar entries; never pass a member name to the filesystem."""
    directories = {"." if str(parent) == "." else "./" + str(parent)
                   for name in layout for parent in PurePosixPath(name).parents}
    seen = set()
    headers = {}
    total = 0
    while True:
        # Inspect a single fixed-size header *before* tarfile could consume
        # extended/PAX metadata or follow a link. All expected paths fit.
        block = stream.read(tarfile.BLOCKSIZE)
        if block == bytes(tarfile.BLOCKSIZE):
            padding = stream.read(65537)
            if not 512 <= len(padding) <= 65536 or len(padding) % 512 or any(padding):
                raise ValueError("Invalid setup archive terminator")
            break
        try:
            member = tarfile.TarInfo.frombuf(block, "utf-8", "strict")
        except (tarfile.HeaderError, UnicodeError) as error:
            raise ValueError("Invalid setup archive header") from error
        name = member.name
        if name in seen or member.uid or member.gid or member.mode & 0o7022 or member.linkname:
            raise ValueError("Duplicate or unsafe setup archive member")
        seen.add(name)
        if member.isdir() and name in directories and member.size == 0:
            continue
        if member.type not in (tarfile.REGTYPE, tarfile.AREGTYPE) or name not in layout:
            raise ValueError("Unexpected setup archive member")
        mode, limit = layout[name]
        total += member.size
        if member.mode != mode or not 0 < member.size <= limit or total > repository.MAX_UNPACKED_BYTES:
            raise ValueError("Unsafe setup file permissions or size")
        # Write exclusively to the three paths derived from validated pins.
        # Keep small metadata (or just the ELF prefix) for inspection only.
        keep = 65536 if name in ("./control", DESKTOP) else 20 if name == EXECUTABLE else 0
        headers[name] = b""
        remaining = member.size
        sink = targets[name].open("xb") if name in targets else nullcontext()
        with sink as output:
            while remaining:
                data = stream.read(min(remaining, 1024 * 1024))
                if not data:
                    raise ValueError("Truncated setup payload")
                if output is not None:
                    output.write(data)
                if len(headers[name]) < keep:
                    headers[name] += data[:keep - len(headers[name])]
                remaining -= len(data)
        pad = -member.size % tarfile.BLOCKSIZE
        if stream.read(pad) != bytes(pad):
            raise ValueError("Invalid setup archive padding")
    if set(headers) != set(layout):
        raise ValueError("Incomplete setup archive")
    return headers


def setup_tar(path, option, layout, targets):
    # dpkg-deb emits an uncompressed stream. Do not execute package scripts,
    # unpack a filesystem tree, or buffer the entire installer in memory.
    with subprocess.Popen(["dpkg-deb", option, str(path)], stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, stdin=subprocess.DEVNULL) as proc:
        try:
            with proc.stdout:
                entries = read_setup_tar(proc.stdout, layout, targets)
            if proc.wait(timeout=10):
                raise ValueError("Invalid setup DEB")
            return entries
        finally:
            if proc.poll() is None:
                proc.kill()


def unpack_setup(channel, setup, destination, *, local=False):
    validate(channel)
    if setup.name != setup_filename(channel) or bounded_digest(setup) != channel["setup_sha256"]:
        raise ValueError("Setup checksum mismatch")
    control = setup_tar(setup, "--ctrl-tarfile", {"./control": (0o644, 65536)}, {})
    fields = BytesParser().parsebytes(control["./control"])
    expected = {"Package": SETUP, "Version": channel["version"], "Architecture": "amd64"}
    if (fields.defects or fields.get_payload() or
            any(fields.get_all(k) != [v] for k, v in expected.items())):
        raise ValueError("Unexpected setup package identity")
    destination.mkdir()
    targets = {COMPONENTS + name: destination / name for name in packages(channel)}
    layout = {EXECUTABLE: (0o755, repository.MAX_ELF_BYTES), DESKTOP: (0o644, 65536),
              f"./usr/share/icons/hicolor/128x128/apps/{SETUP}.png": (0o644, 1024 * 1024),
              f"./usr/share/doc/{SETUP}/copyright": (0o644, 1024 * 1024),
              **{name: (0o644, LIMIT) for name in targets}}
    data = setup_tar(setup, "--fsys-tarfile", layout, targets)
    elf = data[EXECUTABLE]
    if (len(elf) < 20 or elf[:7] != b"\x7fELF\x02\x01\x01" or int.from_bytes(elf[16:18], "little") not in (2, 3)
            or int.from_bytes(elf[18:20], "little") != repository.MACHINES["amd64"]):
        raise ValueError("Expected a native amd64 setup executable")
    if local:
        desktop = build.HERE / PurePosixPath(DESKTOP).name
        if data[DESKTOP].replace(b"\r\n", b"\n") != desktop.read_bytes().replace(b"\r\n", b"\n"):
            raise ValueError("Setup launcher differs from this checkout")
    check_inputs(channel, destination)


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
        channel["sha256"][filename] = bounded_digest(args.packages / filename)
    for path in check_inputs(channel, args.packages):
        if path.name.startswith(REPO + "_"):
            repository.check_repository_deb(path, "resolute", "amd64", public)
    setup = args.packages / setup_filename(channel)
    channel["setup_sha256"] = bounded_digest(setup)
    with tempfile.TemporaryDirectory(prefix="scout-pin-") as work:
        unpack_setup(channel, setup, Path(work) / "components", local=True)
    with args.channel.open("x", encoding="utf-8") as output:
        json.dump(channel, output, ensure_ascii=False, indent=2, sort_keys=True)
        output.write("\n")


def download(url, path):
    subprocess.run(["curl", "--disable", "--fail", "--silent", "--show-error", "--location",
                    "--proto", "=https", "--proto-redir", "=https", "--max-redirs", "4",
                    "--max-time", "300", "--max-filesize", str(LIMIT), "--retry", "2",
                    "--output", str(path), url], check=True)


def fetch(channel, directory):
    validate(channel)
    # Windows and Ubuntu share vX.Y.Z. Only DEB filenames include the Debian revision.
    version, _ = channel["version"].rsplit("-", 1)
    release = f"{ROOT}/v{version}"
    if "setup_sha256" in channel:
        if directory.exists() or directory.is_symlink():
            raise FileExistsError(directory)
        with tempfile.TemporaryDirectory(dir=directory.parent, prefix=".scout-fetch-") as work:
            setup = Path(work) / setup_filename(channel)
            download(f"{release}/{setup.name}", setup)
            components = Path(work) / "components"
            unpack_setup(channel, setup, components)
            components.rename(directory)
        return
    directory.mkdir()
    for filename in packages(channel):
        download(f"{release}/{filename}", directory / filename)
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
    commands.add_parser("fetch", help="Fetch the pinned setup and verify its three APT packages")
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
