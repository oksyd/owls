#!/bin/sh
# Compare both feature sets with the same fonts, clock and simulated hardware.
set -eu
unset DISPLAY WAYLAND_DISPLAY WAYLAND_SOCKET
work=$(mktemp -d)
trap 'rm -r -- "$work"' EXIT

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
for page in overview monitoring settings updates tray all tray-gpu review share share-memory share-card share-memory-card 2x/tray; do
    test -s "$work/headless/$page.png"
    cmp "$work/headless/$page.png" "$work/desktop/$page.png"
done
