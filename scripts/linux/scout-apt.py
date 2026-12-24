#!/usr/bin/python3 -IB
"""Check one configured Scout archive, or upgrade its installed GUI after pkexec."""

import base64
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tempfile
from urllib.parse import urlsplit


PACKAGE = "giveaway-scout"
SOURCE = Path("/etc/apt/sources.list.d/giveaway-scout.sources")
KEY = Path("/usr/share/keyrings/giveaway-scout-archive-keyring.gpg")
VERSION = re.compile(r"[0-9][0-9A-Za-z.+:~-]{0,127}")
DIGEST = re.compile(r"[0-9a-f]{64}")
ENV = {"PATH": "/usr/sbin:/usr/bin:/sbin:/bin", "LC_ALL": "C", "DEBIAN_FRONTEND": "noninteractive"}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def run(*command, env=ENV, timeout=30):
    return subprocess.run(command, cwd="/", env=env, stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=True,
                          text=True, encoding="utf-8", timeout=timeout).stdout.strip()


def installed(arch):
    data = run("/usr/bin/dpkg-query", "-W", "-f", "${Status}\\t${Version}\\t${Architecture}", PACKAGE)
    state, version, native = data.split("\t")
    require(state in ("install ok installed", "hold ok installed")
            and native == arch and VERSION.fullmatch(version), "Not a native installed Scout package")
    return version, state.startswith("hold ")


def system_file(path):
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_uid == 0 and not info.st_mode & 0o022
            and path.resolve(strict=True) == path, "Unsafe APT configuration file")


def source(arch):
    try:
        system_file(SOURCE)
    except FileNotFoundError:
        return None
    system_file(KEY)
    fields = {}
    for line in SOURCE.read_text(encoding="ascii").strip().splitlines():
        name, sep, value = line.partition(":")
        require(sep and name not in fields, "Invalid Scout source")
        fields[name] = value.strip()
    uri = fields.pop("URIs", "")
    require(fields == {"Types": "deb", "Suites": "resolute", "Components": "main",
                       "Architectures": arch, "Signed-By": str(KEY)}, "Unexpected Scout source options")
    url = urlsplit(uri)
    # Test archives can also be hosted locally. All transports require the same signature.
    require(re.fullmatch(r"[a-z]+://[A-Za-z0-9._~:/-]+", uri) and url.port != 0
            and ".." not in url.path.split("/") and (
                (url.scheme == "https" and url.hostname)
                or (url.scheme == "file" and not url.netloc and not url.path.startswith("//"))
                or (url.scheme == "http" and url.hostname == "127.0.0.1" and url.port)
            ), "Unsupported Scout archive URI")
    return f"deb [arch={arch} signed-by={KEY}] {uri} resolute main\n"


def apt_environment(work, entry):
    # Never reuse the system lists, another user's apt.conf or an unprivileged
    # check's download cache. Allow APT's _apt sandbox to traverse the root-owned workdir.
    if os.geteuid() == 0:
        work.chmod(0o711)
    for path in ("lists/partial", "cache/archives/partial", "empty"):
        (work / path).mkdir(parents=True)
    sources = work / "sources.list"
    sources.write_text(entry, encoding="ascii")
    options = {
        "Dir::Etc::parts": work / "empty", "Dir::Etc::main": "-",
        "Dir::Etc::sourceparts": work / "empty", "Dir::Etc::sourcelist": sources,
        "Dir::State::lists": work / "lists", "Dir::Cache": work / "cache",
        "Dir::Cache::pkgcache": "", "Dir::Cache::srcpkgcache": "",
        "Acquire::Languages": "none", "Acquire::Retries": "0", "Acquire::http::Timeout": "15",
        "Acquire::Check-Valid-Until": "true", "Acquire::Max-ValidTime": "2592000",
        "APT::Update::Error-Mode": "any", "DPkg::Lock::Timeout": "15",
    }
    config = work / "apt.conf"
    config.write_text("".join(f'{name} "{value}";\n' for name, value in options.items()), encoding="ascii")
    return {**ENV, "APT_CONFIG": str(config)}


def package_record(output, arch):
    # apt-cache may include a second record for the locally installed version.
    # Only the signed archive supplies the Filename and SHA256 fields.
    records = []
    for block in output.split("\n\n"):
        fields = {}
        for line in block.splitlines():
            if line.startswith((" ", "\t")):
                continue
            name, sep, value = line.partition(":")
            name = name.lower()
            require(sep and name not in fields, "Malformed package record")
            fields[name] = value.strip()
        if "filename" in fields:
            records.append(fields)
    require(len(records) == 1, "Expected one Scout archive version")
    record = records[0]
    version, digest = record.get("version", ""), record.get("sha256", "")
    require(record.get("package") == PACKAGE and record.get("architecture") == arch
            and VERSION.fullmatch(version) and DIGEST.fullmatch(digest)
            and record["filename"] == f"pool/main/g/{PACKAGE}/{arch}/{PACKAGE}_{version}_{arch}.deb",
            "Invalid Scout package identity")
    notes = {}
    for lang in ("en", "ru"):
        encoded = record.get(f"x-scout-notes-{lang}")
        if encoded:
            require(len(encoded) <= 106668, "Release notes too large")
            text = base64.b64decode(encoded, validate=True).decode("utf-8")
            require(len(text) <= 20_000 and "\0" not in text, "Invalid release notes")
            notes[lang] = text
    return version, digest, notes


def check(arch, current, env):
    run("/usr/bin/apt-get", "update", env=env, timeout=60)
    version, digest, notes = package_record(
        run("/usr/bin/apt-cache", "show", f"{PACKAGE}:{arch}", env=env), arch)
    compare = subprocess.run(["/usr/bin/dpkg", "--compare-versions", current, "lt", version],
                             env=ENV, cwd="/", timeout=10)
    require(compare.returncode in (0, 1), "Invalid Debian version comparison")
    if compare.returncode == 1:
        return {"status": "current", "installed": current}
    policy = run("/usr/bin/apt-cache", "policy", f"{PACKAGE}:{arch}", env=env)
    if re.findall(r"^\s*Candidate: (\S+)$", policy, re.MULTILINE) != [version]:
        return {"status": "held", "installed": current}
    return {"status": "available", "installed": current, "version": version,
            "sha256": digest, "notes": notes}


def install(arch, candidate, requested, env):
    require(candidate["status"] == "available"
            and requested == [candidate["version"], candidate["sha256"]], "The update has changed")
    version = candidate["version"]
    command = ["/usr/bin/apt-get", "--only-upgrade", "--no-remove", "--no-install-recommends",
               "--assume-yes", "install", f"{PACKAGE}:{arch}={version}"]
    preview = run(*command, "--simulate", env=env)
    changes = re.findall(r"^(Inst|Conf|Purg|Remv) (\S+)", preview, re.MULTILINE)
    require([action for action, _ in changes] == ["Inst", "Conf"]
            and all(name in (PACKAGE, f"{PACKAGE}:{arch}") for _, name in changes),
            "Unexpected APT transaction")
    require(installed(arch) == (candidate["installed"], False), "Installed version or hold has changed")
    # Never interrupt an active dpkg transaction. APT verifies the downloaded
    # package against the same freshly authenticated index used for the preview.
    run(*command, env=env, timeout=None)
    require(installed(arch)[0] == version, "Installed version mismatch")


def main(args):
    upgrading = os.geteuid() == 0
    if upgrading:
        require(len(args) == 3 and args[0] == "install" and VERSION.fullmatch(args[1])
                and DIGEST.fullmatch(args[2]), "Expected install VERSION SHA256")
    else:
        require(args == ["check"], "Run check without privileges or install via pkexec")
    arch = run("/usr/bin/dpkg", "--print-architecture")
    require(arch in ("amd64", "arm64"), "Unsupported architecture")
    current, held = installed(arch)
    entry = source(arch)
    if held or not entry:
        require(not upgrading, "Scout is held or its archive is not configured")
        return {"status": "held" if held else "unconfigured", "installed": current}
    with tempfile.TemporaryDirectory(prefix="scout-apt-", dir="/var/lib/apt" if upgrading else "/tmp") as name:
        env = apt_environment(Path(name), entry)
        candidate = check(arch, current, env)
        if upgrading:
            install(arch, candidate, args[1:], env)
            return None
        return candidate


if __name__ == "__main__":
    try:
        result = main(sys.argv[1:])
        if result is not None:
            print(json.dumps(result, ensure_ascii=False))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        print(f"Scout APT operation failed: {error}", file=sys.stderr)
        sys.exit(1)
