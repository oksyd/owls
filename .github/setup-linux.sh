#!/usr/bin/env bash
set -euo pipefail

# Slint needs fontconfig.pc for both desktop and headless snapshot builds.
packages=(pkg-config libfontconfig-dev)
if [[ ${1:-} == --tray ]]; then
    shift
    packages+=(
        dbus-daemon fonts-dejavu-core dpkg-dev xvfb xauth xdotool xclip x11-utils jq
        libxkbcommon-x11-0 libx11-xcb1 libxrandr2 libxi6 libxcursor1
    )
fi
packages+=("$@")

for package in "${packages[@]}"; do
    if ! dpkg-query -W -f='${db:Status-Status}' "$package" 2>/dev/null | grep -qx installed; then
        apt-get update -qq
        DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends "${packages[@]}"
        break
    fi
done
pkg-config --modversion fontconfig
