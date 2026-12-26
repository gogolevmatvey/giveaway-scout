"""Check the merged Memoria profile with both Linux binaries on a private Xvfb.

dbus-run-session -- xvfb-run -a -s '-screen 0 1366x850x24 -nolisten tcp' \
    python3 scripts/linux/check-gog.py memoria.db /path/to/debug /new/reports
"""

import ctypes
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time

from PIL import ImageGrab


def scout_windows():
    tree = subprocess.check_output(["xwininfo", "-root", "-tree"], text=True)
    return re.findall(r'^\s*(0x[\da-fA-F]+) "Giveaway Scout":.*? (\d+x\d+[+-]\d+[+-]\d+)', tree, re.M)


def resize(window, width, height):
    # Stock Ubuntu WSL includes Xlib even when xdotool isn't installed.
    x11 = ctypes.CDLL("libX11.so.6")
    x11.XOpenDisplay.restype = ctypes.c_void_p
    display = ctypes.c_void_p(x11.XOpenDisplay(None))
    if not display:
        raise RuntimeError("Cannot connect to Xvfb")
    try:
        x11.XMoveResizeWindow(display, ctypes.c_ulong(int(window, 16)), 0, 0, width, height)
    finally:
        x11.XCloseDisplay(display)


def capture(app, language, output):
    for _ in range(120):
        if app.poll() is not None:
            raise RuntimeError("GPUI exited during startup")
        matches = scout_windows()
        if matches:
            break
        time.sleep(0.25)
    if len(matches) != 1:
        raise RuntimeError("Expected one Scout window on a private X server")
    window = matches[0][0]
    for width, height in ((1100, 740), (760, 600)):
        resize(window, width, height)
        time.sleep(2)
        if app.poll() is not None or scout_windows() != [(window, f"{width}x{height}+0+0")]:
            raise RuntimeError("Unexpected Scout window geometry")
        image = ImageGrab.grab(bbox=(0, 0, width, height), xdisplay=os.environ["DISPLAY"])
        image.save(output / f"{language}-{width}x{height}-home.png")


def check(fixture, binaries, output):
    if os.geteuid() == 0 or not os.environ.get("DBUS_SESSION_BUS_ADDRESS") or not os.environ.get("DISPLAY"):
        raise SystemExit("Run as a regular user inside dbus-run-session and Xvfb")
    if not fixture.is_file() or Path(str(fixture) + "-wal").exists():
        raise SystemExit("Use the standalone demo database from the GOG test")
    output.mkdir()
    with tempfile.TemporaryDirectory(prefix="scout-gog-") as work:
        for key in ("HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_RUNTIME_DIR"):
            directory = Path(work) / key
            directory.mkdir(mode=0o700)
            os.environ[key] = str(directory)
        for key in ("WAYLAND_DISPLAY", "WAYLAND_SOCKET"):
            os.environ.pop(key, None)
        os.environ["XDG_SESSION_TYPE"] = "x11"
        for language in ("en", "ru"):
            if scout_windows():
                raise RuntimeError("Xvfb already contains a Scout window")
            profile = Path(work) / language
            profile.mkdir()
            shutil.copyfile(fixture, profile / "giveaway-scout.db")
            args = ["--data-dir", profile]
            cli = [binaries / "giveaway-scout-cli", "--json", *args]
            subprocess.run([*cli, "config", "set", "languageCode", language], check=True, stdout=subprocess.DEVNULL)
            data = subprocess.check_output([*cli, "history"])
            (output / f"{language}-history.json").write_bytes(data)
            cards = json.loads(data)["items"]
            if (len(cards) != 1 or cards[0]["title"] != "Memoria" or cards[0]["store"] != "gog"
                    or not cards[0]["readAtUtc"] or set(cards[0]["detectedSources"]) != {"giveeClub", "gamerPower"}):
                raise RuntimeError("Expected one read GOG card for Memoria with both sources")
            with (output / f"{language}.log").open("w") as log:
                app = subprocess.Popen([binaries / "giveaway-scout", *args], stdout=log, stderr=subprocess.STDOUT)
                try:
                    capture(app, language, output)
                finally:
                    app.terminate()
                    try:
                        app.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        app.kill()
                        app.wait()


if __name__ == "__main__":
    check(*map(Path, sys.argv[1:]))
