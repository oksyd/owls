#!/usr/bin/env bash
# Run the native integration test outside the user's desktop and D-Bus session.
# Optional argument: a different Owls executable to exercise.
set -euo pipefail

binary=
if [[ $# -gt 0 ]]; then
    binary=$(realpath -e -- "$1")
fi
cd "$(dirname "$0")/../.."
# Build before isolating HOME. Cargo supplies the exact test path, including
# custom target directories and the compiler's test artifact hash.
runner=$(cargo test --locked --test tray --no-run --message-format=json-render-diagnostics |
    jq -er 'select(.reason == "compiler-artifact" and .target.name == "tray" and .executable != null) | .executable')
home=$(mktemp -d /tmp/owls-tray.XXXXXXXX)
trap 'rm -r -- "$home"' EXIT
trap 'exit 1' HUP INT TERM

# Only this private bus allows the test watcher and the item's unique name.
sed '/<\/policy>/i\    <allow own_prefix="org.kde"/><allow send_destination="*"/>' \
    tests/integration/session.conf >"$home/bus.conf"
cd "$home"
env -i PATH="$PATH" LD_LIBRARY_PATH="${LD_LIBRARY_PATH:-}" LANG=C.UTF-8 \
    HOME="$home" TMPDIR="$home" XDG_RUNTIME_DIR="$home" XDG_CONFIG_HOME="$home/config" \
    XDG_CACHE_HOME="$home/cache" XDG_DATA_HOME="$home/data" XDG_CURRENT_DESKTOP=ubuntu:GNOME \
    WAYLAND_DISPLAY=wayland-unavailable WINIT_X11_SCALE_FACTOR=1 OWLS_SESSION=1 \
    DBUS_SYSTEM_BUS_ADDRESS="unix:path=$home/no-system-bus" OWLS_TRAY_TEST_BIN="$binary" \
    xvfb-run -a -s '-screen 0 1280x800x24 -nolisten tcp' \
    dbus-run-session --config-file="$home/bus.conf" -- "$runner" --ignored --nocapture
