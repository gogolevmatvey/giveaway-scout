#!/usr/bin/env bash
# Ubuntu Desktop guest, inside a fresh, isolated D-Bus session.
# Dependencies: xvfb xauth xdotool weston python3-pil mesa-vulkan-drivers
# Run from the guest with dbus-run-session -- bash check-desktop.sh /tmp/scout-visual-ID
set -euo pipefail
umask 077
if [[ $# != 1 || $EUID == 0 || ! "$1" =~ ^/tmp/scout-visual-[0-9a-zA-Z]+$ ]]; then
    echo "Expected a new /tmp/scout-visual-ID directory, as a non-root user" >&2
    exit 64
fi
systemd-detect-virt --vm >/dev/null
test -n "${DBUS_SESSION_BUS_ADDRESS:-}"
test -x /usr/bin/giveaway-scout
work="$1"
mkdir "$work"
export XDG_RUNTIME_DIR="$work/runtime"
export XDG_DATA_HOME="$work/data"
export XDG_CONFIG_HOME="$work/config"
export XDG_CACHE_HOME="$work/cache"
export HOME="$work/home"
mkdir "$HOME" "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME" "$XDG_CONFIG_HOME" "$XDG_CACHE_HOME"
cd "$work"
unset WAYLAND_DISPLAY WAYLAND_SOCKET DISPLAY XAUTHORITY
export XDG_SESSION_TYPE=x11
# The VM has no physical GPU. The Vulkan driver for the virtual desktop
# resolves to Mesa lavapipe. Keep the two compositor sessions independent.
xvfb-run -a -s '-screen 0 1366x850x24 -nolisten tcp' bash -se <<'INNER'
set -euo pipefail
compositor=''
app=''
finish(){
    if [[ -n "$app" ]]; then kill "$app" 2>/dev/null || true; wait "$app" || true; fi
    if [[ -n "$compositor" ]]; then kill "$compositor" 2>/dev/null || true; wait "$compositor" || true; fi
}
trap finish EXIT
function close_app() {
    kill "$app"
    wait "$app" || test $? = 143
    app=''
}
function capture() {
    kill -0 "$app"
    python3 - "$1" <<'PY'
from PIL import Image, ImageGrab
import os,sys
im = ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).convert("RGB")
name = sys.argv[1]
im.save(name + ".png")
# A Weston wallpaper alone also has many colours. Verify the dialog panel
# and the primary choice rendered by the onboarding view in both sessions.
def pixels(rgb):
    return sum(count for count, value in colors if max(abs(x-y) for x,y in zip(rgb,value)) <= 3)
if name in ("wayland", "x11"):
    sample = im.resize((im.width//2, im.height//2), Image.Resampling.NEAREST)
    colors = sample.getcolors(sample.width * sample.height)
    if pixels((29,35,49)) < 750 or pixels((83,111,212)) < 225:
        raise SystemExit("Missing Scout onboarding panel or primary action in " + name)
PY
}
for protocol in x11 x11-offline wayland; do
    if [[ $protocol == wayland ]]; then
        weston --backend=x11 --width=1280 --height=770 --socket=scout-wayland --renderer=pixman --idle-time=0 >weston.log 2>&1 &
        compositor=$!
        for n in {1..80}; do
            [[ ! -S "$XDG_RUNTIME_DIR/scout-wayland" ]] || break
            kill -0 "$compositor"
            sleep .25
        done
        test -S "$XDG_RUNTIME_DIR/scout-wayland"
        # Hide X11 from this child to rule out a silent X11 fallback.
        env -u DISPLAY XDG_SESSION_TYPE=wayland WAYLAND_DISPLAY=scout-wayland \
            /usr/bin/giveaway-scout --data-dir "$PWD/$protocol" >"$protocol.log" 2>&1 &
    else
        if [[ $protocol == x11-offline ]]; then
            # Use SQLite backup so the first-run capture stays untouched and
            # committed WAL records survive. No CLI installation is required.
            mkdir "$protocol"
            python3 - <<'PY'
import sqlite3
with sqlite3.connect("file:x11/giveaway-scout.db?mode=ro", uri=True) as src, \
     sqlite3.connect("x11-offline/giveaway-scout.db") as dst:
    src.backup(dst)
    if dst.execute("""UPDATE settings SET language_code='en', initial_sync_mode='silent',
        automatic_update_checks=0, keep_running_in_tray=0, start_at_login=0, start_in_tray=0,
        givee_club_enabled=0, games_for_farm_enabled=0, zeros_enabled=0, free_steam_keys_enabled=0,
        gamer_power_enabled=0, epic_games_store_enabled=0, steam_db_enabled=0, fanatical_enabled=0,
        steam_country='RU', epic_games_country='RU'""").rowcount != 1:
        raise SystemExit("Missing settings row")
PY
        fi
        /usr/bin/giveaway-scout --data-dir "$PWD/$protocol" >"$protocol.log" 2>&1 &
    fi
    app=$!
    for n in {1..90}; do
        kill -0 "$app"
        if [[ -f "$protocol/giveaway-scout.db" ]]; then break; fi
        sleep .25
    done
    test -f "$protocol/giveaway-scout.db"
    sleep 6
    kill -0 "$app"
    awk '/^(Name|VmRSS|VmHWM|RssAnon):/' "/proc/$app/status" >"$protocol.txt"
    capture "$protocol"
    if [[ $protocol != wayland ]]; then
        # _NET_WM_PID is optional in bare Xvfb. Require exactly one match
        # on this private X server, then direct keyboard events to its focus.
        xdotool search --onlyvisible --name '^Giveaway Scout$' >"$protocol-window.txt"
        [[ $(wc -l <"$protocol-window.txt") == 1 ]]
    fi
    if [[ $protocol == x11-offline ]]; then
        window=$(<"$protocol-window.txt")
        xdotool windowfocus "$window"
        for action in sources notifications closed; do
            [[ $(xdotool getwindowfocus -f) == "$window" ]]
            case "$action" in
                sources) xdotool key ctrl+comma ;;
                notifications) xdotool key ctrl+Tab ;;
                closed) xdotool key Escape ;;
            esac
            sleep 1
            capture "x11-$action"
        done
        python3 - <<'PY'
from PIL import Image, ImageChops
def active_y(name):
    with Image.open("x11-" + name + ".png") as im:
        diff = ImageChops.difference(im, Image.new("RGB", im.size, (42,54,86)))
        r,g,b = diff.split()
        mask = ImageChops.lighter(ImageChops.lighter(r,g),b).point(lambda v: 255 if v<=2 else 0)
        # Ignore isolated antialiasing pixels above the selected sidebar row.
        rows = [y for y in range(mask.height)
                if mask.crop((0,y,mask.width,y+1)).histogram()[255] >= 60]
        return rows[0] if len(rows) >= 16 else None
first, second = active_y("sources"), active_y("notifications")
if first is None or second is None or second < first+24 or active_y("closed") is not None:
    raise SystemExit("Expected Sources, Notifications, then a closed settings dialog")
PY
    fi
    close_app
done
INNER
sha256sum x11*.png wayland.png
