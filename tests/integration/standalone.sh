#!/bin/sh
# For an isolated Linux container, with neither a service nor a display.
set -eu
owls=${1:-${CARGO_TARGET_DIR:-target}/debug}/owls
unset DISPLAY WAYLAND_DISPLAY OWLS_SESSION
export DBUS_SYSTEM_BUS_ADDRESS=unix:path=/dev/null

overview=$("$owls")
echo "$overview" | grep -Fq 'local'
for query in status probe doctor; do
    response=$("$owls" "$query" --json)
    echo "$response" | grep -Fq '"service":"local"'
    echo "$response" | grep -Fq '"simulated":false'
    if echo "$response" | grep -Fq '"writable":true'; then
        echo "Local reader advertised a writable control" >&2
        exit 1
    fi
done

requires_service() {
    code=0
    "$owls" --json "$@" >/dev/null || code=$?
    [ "$code" = 5 ] || { echo "Expected service unavailable for $*" >&2; exit 1; }
}
requires_service service status
requires_service mode quiet --dry-run
requires_service mode quiet
echo 'Owls standalone read-only checks passed'
