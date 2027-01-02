#!/bin/sh
# Compare both feature sets with the same fonts, clock and simulated hardware.
set -eu
unset DISPLAY WAYLAND_DISPLAY WAYLAND_SOCKET
export TZ=UTC
work=$(mktemp -d)
trap 'rm -r -- "$work"' EXIT

# Restrict both Slint and the share card renderer to fonts without Han
# coverage, even if the runner has a Chinese language pack installed.
export FONTCONFIG_FILE="$work/fonts.conf"
cat > "$FONTCONFIG_FILE" <<EOF
<fontconfig>
  <dir>/usr/share/fonts/truetype/dejavu</dir>
  <cachedir>$work/cache</cachedir>
  <alias><family>sans-serif</family><prefer><family>DejaVu Sans</family></prefer></alias>
</fontconfig>
EOF

render() {
    output=$1
    shift
    cargo run --locked "$@" --features snapshot --example snapshot -- --output-dir "$output"
    cargo run --locked "$@" --features snapshot --example snapshot -- \
        --page tray --expanded --scale 2 --language zh --output-dir "$output/2x"
}

cargo test --locked --no-default-features --features snapshot --example snapshot
render "$work/headless" --no-default-features
render "$work/desktop"
for page in overview monitoring monitoring-battery settings settings-windows about tray-hidden tray-busy tray-applied tray-rog tray-rog-battery rog-performance rog-light rog-backlight tray-authorize tray-local tray-offline tools-offline search-offline tray-empty tray-other tray-auto tray-rule-error tray-undo tray-keyboard tray-drag graphics-review graphics-blocked gpu-processes shortcuts updates updates-proxy updates-repair profiles profiles-local profiles-denied profile-editor profile-limits discard restart automation rule-error rule-editor charge-editor charge-recovery color-editor brightness-review last-change recent-changes diagnostics level-editor power-editor tray tray-gpu-options tray-level-editor tray-backlight-options all search tray-gpu review profile-review quit settings-error profile-recovery share share-text share-essentials share-essentials-card share-options share-memory share-empty share-mixed share-mixed-card share-card share-memory-card 2x/tray; do
    test -s "$work/headless/$page.png"
    cmp "$work/headless/$page.png" "$work/desktop/$page.png"
done
