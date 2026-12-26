#!/bin/sh
# Takes a picture of each scene of the mobile app's demo (--demo <scene>), in the window of a
# phone's size: target/mobile-screenshots/<scene>.png. Nothing reaches a network.
#
#   just mobile-screenshots              every scene
#   just mobile-screenshots machines     one
#
# Needs a debug build, Xvfb, openbox, wmctrl, xdotool and ImageMagick (magick or import).
set -eu

target=${CARGO_TARGET_DIR:-target}
app=$target/debug/yetack-mobile
out=$target/mobile-screenshots
scenes=${*:-agents filtered grouping project empty connecting nothing machines add-server \
add-server-error ssh-key host-key-first host-key-changed key-refused sign-failed sign-timeout \
no-key agent banner menu projects edit-project new-project temporary-project project-rule \
delete-project profiles profiles-machine profile profile-sign-in profile-billing \
profile-code profile-server pick-server model-server model-server-failed add-profile \
profile-program add-model-server remove-profile profiles-menu profile-order copy-profiles \
copy-target blocks mcp-servers mcp-server mcp-sign-in problem \
working-folder move move-far move-folder folder-gone settings lock-times no-pin locked}
[ -x "$app" ] || { echo "build $app first: cargo build -p cockpit_mobile --features app" >&2; exit 1; }

# Other sessions may take screenshots on this machine, so use the first free display from 160.
display=160
while [ -e "/tmp/.X$display-lock" ]; do display=$((display + 1)); done
work=$(mktemp -d)
pids=""
stop() {
    # shellcheck disable=SC2086
    [ -z "$pids" ] || kill $pids 2>/dev/null || true
    rm -rf "$work"
}
trap stop EXIT
# dash, which is sh on Debian and Ubuntu, skips the EXIT trap when a signal ends the script.
trap 'exit 130' INT
trap 'exit 143' TERM HUP

# A phone's page at two pixels for each of CSS.
Xvfb ":$display" -screen 0 1200x2000x24 >/dev/null 2>&1 &
pids="$!"
sleep 1.5
kill -0 "$pids" 2>/dev/null || { echo "Xvfb did not start on :$display" >&2; exit 1; }
export DISPLAY=":$display" GDK_SCALE=2
openbox >/dev/null 2>&1 &
pids="$pids $!"
sleep 1

mkdir -p "$out"
for scene in $scenes; do
    # The app's folders point at the scratch folder, so the app leaves no files behind.
    WEBKIT_DISABLE_COMPOSITING_MODE=1 XDG_CONFIG_HOME="$work" XDG_STATE_HOME="$work" \
        XDG_DATA_HOME="$work" XDG_CACHE_HOME="$work" \
        "$app" --demo "$scene" >"$work/$scene.log" 2>&1 &
    app_pid=$!
    pids="$pids $app_pid"
    window=""
    tries=0
    while [ -z "$window" ] && [ "$tries" -lt 240 ]; do
        sleep 0.5
        window=$(wmctrl -l | awk 'NR == 1 { print $1 }')
        tries=$((tries + 1))
    done
    [ -n "$window" ] || { echo "the app opened no window:" >&2; cat "$work/$scene.log" >&2; exit 1; }
    # The pointer rests where it hovers nothing.
    xdotool mousemove 1199 1999
    # A window that has not drawn its page has few colors. Then its animations end.
    tries=0
    while [ "$(import -window "$window" png:- | identify -format %k -)" -lt 60 ] && [ "$tries" -lt 60 ]; do
        sleep 1
        tries=$((tries + 1))
    done
    sleep 2
    import -window "$window" "$out/$scene.png"
    wmctrl -i -c "$window"
    sleep 1
    kill "$app_pid" 2>/dev/null || true
    echo "wrote $out/$scene.png"
done
