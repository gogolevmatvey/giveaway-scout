#!/usr/bin/env python3
"""Test Gio cold/warm activation without installing the app or opening user data."""

import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import time

PROJECT = Path(__file__).resolve().parent.parent
WORKSPACE = PROJECT / "src" / "GiveawayScout.Desktop" / "src-tauri"
APP_ID = "com.giveawayscout.desktop.activationtest"
OBJECT = "/com/giveawayscout/desktop/activationtest"
TEST = "shell::linux_activation::tests::dbus_activation_fixture"
TRAY_TEST = "shell::linux::tests::dbus_indicator_fixture"
FIRST = "550e8400-e29b-41d4-a716-446655440000"
SECOND = "550e8400-e29b-41d4-a716-446655440001"


def build_test_binary():
    build = subprocess.run(
        ["cargo", "test", "--locked", "-p", "giveaway-scout-gpui", "--bin", "giveaway-scout", "--no-run", "--message-format=json"],
        cwd=WORKSPACE, check=True, text=True, stdout=subprocess.PIPE,
    )
    for line in build.stdout.splitlines():
        artifact = json.loads(line)
        if (artifact.get("reason") == "compiler-artifact"
                and artifact.get("target", {}).get("name") == "giveaway-scout"
                and artifact.get("executable")):
            return artifact["executable"]
    raise RuntimeError("Cargo did not report the GPUI test executable")


def private_session(binary):
    original = os.environ.get("GIVEAWAY_SCOUT_ORIGINAL_BUS")
    if original is None or os.environ.get("DBUS_SESSION_BUS_ADDRESS", "") == original:
        raise RuntimeError("Refusing to use the original desktop bus")
    import gi
    gi.require_version("Gio", "2.0")
    from gi.repository import Gio, GLib

    connection = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    log = Path(os.environ["GIVEAWAY_SCOUT_ACTIVATION_LOG"])

    def lines():
        return log.read_text().splitlines() if log.exists() else []

    def wait_for(predicate, message):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            while GLib.MainContext.default().pending():
                GLib.MainContext.default().iteration(False)
            if predicate():
                return
            time.sleep(0.025)
        raise AssertionError(f"{message}: {lines()}")

    def bus_call(method, argument):
        return connection.call_sync(
            "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
            method, GLib.Variant("(s)", (argument,)), None,
            Gio.DBusCallFlags.NONE, 10000, None,
        ).unpack()[0]

    def action(name, target):
        connection.call_sync(
            APP_ID, OBJECT, "org.freedesktop.Application", "ActivateAction",
            GLib.Variant("(sava{sv})", (name, [GLib.Variant("s", target)], {})),
            None, Gio.DBusCallFlags.NONE, 10000, None,
        )

    pids = []
    for generation in (1, 2):
        assert not bus_call("NameHasOwner", APP_ID), "the previous process must be closed"
        previous = lines()
        action("open-notification", FIRST)
        wait_for(lambda: len(lines()) == len(previous) + 2, "cold activation did not deliver the UUID")
        startup = lines()[-2:]
        ready = next(line for line in startup if line.startswith("ready:"))
        pids.append(int(ready.split(":")[1]))
        assert "notification:" + FIRST in startup, startup
        owner = bus_call("GetNameOwner", APP_ID)

        unchanged = lines()
        for value in ("https://untrusted.invalid/", "../settings.json", FIRST + "?url=other"):
            action("open-notification", value)
        try:
            action("unknown-action", FIRST)
        except GLib.Error as error:
            if not error.matches(Gio.dbus_error_quark(), Gio.DBusError.INVALID_ARGS):
                raise
        else:
            raise AssertionError("unknown actions must be rejected by D-Bus")
        time.sleep(0.1)
        assert lines() == unchanged, "invalid input must never reach the app callback"

        action("open-notification", SECOND.upper())
        wait_for(lambda: lines()[-1] == "notification:" + SECOND, "warm activation did not normalize the UUID")
        assert bus_call("GetNameOwner", APP_ID) == owner, "warm activation must reuse the process"
        assert len([line for line in lines() if line.startswith("ready:")]) == generation

        connection.call_sync(
            APP_ID, OBJECT, "org.freedesktop.Application", "Activate",
            GLib.Variant("(a{sv})", ({},)), None, Gio.DBusCallFlags.NONE, 10000, None,
        )
        wait_for(lambda: lines()[-1] == "show", "generic activation must show the app")
        wait_for(lambda: not bus_call("NameHasOwner", APP_ID), "fixture process did not shut down")
        print(f"PASS: cold/warm activation, invalid input and shutdown (generation {generation})", flush=True)
    assert pids[0] != pids[1], "activation after exit must start a new process"

    # Start Scout's real status notifier first, then simulate a late GNOME
    # indicator extension, one click and the extension disappearing again.
    watcher = "org.kde.StatusNotifierWatcher"
    info = Gio.DBusNodeInfo.new_for_xml(f"""<node><interface name="{watcher}">
      <method name="RegisterStatusNotifierItem"><arg type="s" direction="in"/></method>
      <property name="IsStatusNotifierHostRegistered" type="b" access="read"/>
    </interface></node>""")
    registered = []

    def register(_bus, _sender, _path, _interface, _method, parameters, invocation):
        registered.append(parameters.unpack()[0])
        invocation.return_value(GLib.Variant("()", ()))

    def get_property(_bus, _sender, _path, _interface, name):
        assert name == "IsStatusNotifierHostRegistered"
        return GLib.Variant("b", True)

    register_object = getattr(connection, "register_object_with_closures2", connection.register_object)
    registration = register_object("/StatusNotifierWatcher", info.interfaces[0], register, get_property, None)
    state = log.with_name("tray")
    with subprocess.Popen([binary, "--ignored", "--exact", TRAY_TEST, "--nocapture"]) as process:
        wait_for(lambda: state.exists() and state.read_text() == "offline", "missing tray fallback")
        connection.call_sync(
            "org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus",
            "RequestName", GLib.Variant("(su)", (watcher, 0)), None,
            Gio.DBusCallFlags.NONE, 5000, None,
        )
        wait_for(lambda: registered, "the indicator was not registered")
        # ksni checks the host after registering the item. Wait for Scout to
        # observe the reply before sending a click on the indicator.
        wait_for(lambda: state.read_text() == "online", "the tray host was not detected")
        connection.call_sync(
            registered[0], "/StatusNotifierItem", "org.kde.StatusNotifierItem",
            "Activate", GLib.Variant("(ii)", (0, 0)), None, Gio.DBusCallFlags.NONE, 5000, None,
        )
        wait_for(lambda: state.read_text() == "activated", "click failed")
        released = bus_call("ReleaseName", watcher)
        assert released == 1
        result = process.wait(timeout=12)
        assert result == 0
    connection.unregister_object(registration)
    print("PASS: missing tray, late registration, activation and loss of the tray host")
    print("Linux D-Bus activation passed. No app window, browser, HTTP request or user database was used.")


if __name__ == "__main__":
    if sys.platform != "linux":
        raise SystemExit("This check requires Linux")
    if len(sys.argv) == 3 and sys.argv[1] == "--private":
        private_session(sys.argv[2])
    elif len(sys.argv) == 1:
        binary = build_test_binary()
        with tempfile.TemporaryDirectory(prefix="giveaway-scout-activation-") as temporary:
            root = Path(temporary)
            services = root / "data" / "dbus-1" / "services"
            services.mkdir(parents=True)
            (root / "empty").mkdir()
            command = shlex.join([binary, "--ignored", "--exact", TEST, "--nocapture"])
            (services / (APP_ID + ".service")).write_text(
                f"[D-BUS Service]\nName={APP_ID}\nExec={command}\n"
            )
            subprocess.run(
                ["dbus-run-session", "--", sys.executable, str(Path(__file__).resolve()), "--private", binary],
                check=True,
                env={
                    **os.environ,
                    "XDG_DATA_HOME": str(root / "data"),
                    "XDG_DATA_DIRS": str(root / "empty"),
                    "GIVEAWAY_SCOUT_ACTIVATION_LOG": str(root / "activation.log"),
                    "GIVEAWAY_SCOUT_ORIGINAL_BUS": os.environ.get("DBUS_SESSION_BUS_ADDRESS", ""),
                },
            )
    else:
        raise SystemExit("Usage: /usr/bin/python3 scripts/check-linux-activation.py")
