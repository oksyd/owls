#!/usr/bin/env bash
# Linux mock-only CLI latency and daemon memory check. Optional argument: binary directory.
set -euo pipefail

if [[ ${1:-} != --private-bus ]]; then
    config="$(dirname "$0")/../integration/session.conf"
    exec dbus-run-session --config-file="$config" -- bash "$0" --private-bus "${1:-${CARGO_TARGET_DIR:-target}/release}"
fi

: "${DBUS_SESSION_BUS_ADDRESS:?private D-Bus session required}"
cli=$2/owls
work=$(mktemp -d)
export LC_ALL=C OWLS_SESSION=1 HOME=$work
export XDG_CONFIG_HOME=$work/config XDG_CACHE_HOME=$work/cache XDG_DATA_HOME=$work/data
pid=
cleanup() {
    if [[ -n $pid ]] && kill "$pid" 2>/dev/null; then
        timeout 10 tail --pid="$pid" -s 0.05 -f /dev/null || kill -KILL "$pid" 2>/dev/null || true
        wait "$pid" || true
    fi
    rm -r -- "$work"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

fail() {
    echo "$*" >&2
    exit 1
}

"$cli" daemon --mock rog >&2 &
pid=$!
status=(timeout -k 1 6 "$cli" status --json)
attempt=0
until "${status[@]}" >/dev/null 2>&1; do
    kill -0 "$pid" 2>/dev/null || fail "Mock daemon failed to start"
    (( ++attempt < 50 )) || fail "Mock daemon unreachable"
    sleep 0.1
done

# Bash 5 provides microsecond timestamps without spawning a clock process.
# Validate each response outside the timed interval.
for ((i=0; i<40; i++)); do
    start=$EPOCHREALTIME
    "${status[@]}" >"$work/response"
    end=$EPOCHREALTIME
    elapsed=$(( ${end/./} - ${start/./} ))
    (( elapsed >= 0 )) || fail "Clock moved backwards during benchmark"
    echo "$elapsed" >>"$work/times"
    jq -se 'length == 1 and .[0].simulated == true' "$work/response" >/dev/null ||
        fail "Expected simulated data"
done

rss=$(awk '/^VmRSS:/ {print $2}' "/proc/$pid/status")
[[ $rss =~ ^[0-9]+$ ]] || fail "Cannot read daemon RSS"
# Average the two middle samples and convert microseconds to milliseconds.
sort -n "$work/times" | awk -v rss="$rss" '
    NR == 20 { first = $1 }
    NR == 21 { median = (first + $1) / 2000 }
    END {
        if (NR != 40) exit 1
        printf "{\"cli_median_ms\": %.4f, \"daemon_rss_kib\": %d}\n", median, rss
        if (median > 100 || rss > 20 * 1024) exit 1
    }
' || fail "Mock performance regression"
