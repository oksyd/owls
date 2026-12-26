#!/bin/sh
# Compare both feature sets with the same fonts, clock and simulated hardware.
set -eu
unset DISPLAY WAYLAND_DISPLAY WAYLAND_SOCKET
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
for page in overview monitoring settings about tray-rog rog-performance rog-light tray-authorize tray-auto tray-undo tray-keyboard graphics-review shortcuts updates profiles profile-editor automation rule-editor charge-editor color-editor brightness-review last-change diagnostics level-editor power-editor tray all tray-gpu review quit settings-error profile-recovery share share-memory share-card share-memory-card 2x/tray; do
    test -s "$work/headless/$page.png"
    cmp "$work/headless/$page.png" "$work/desktop/$page.png"
done
