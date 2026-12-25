#!/bin/sh
# Run both modes of owls on a private bus. Tests never use the system bus or native provider.
set -eu

if [ "${1:-}" != --private-bus ]; then
    bins=${1:-${CARGO_TARGET_DIR:-target}/debug}
    exec dbus-run-session --config-file="$(dirname "$0")/session.conf" -- sh "$0" --private-bus "$bins"
fi

: "${DBUS_SESSION_BUS_ADDRESS:?private D-Bus session required}"
bins=$2
cli=$bins/owls
export OWLS_SESSION=1
work=$(mktemp -d)
export HOME=$work XDG_CONFIG_HOME=$work/config XDG_CACHE_HOME=$work/cache XDG_DATA_HOME=$work/data
pid=
stop() {
    if [ -n "$pid" ]; then
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
        pid=
    fi
}
cleanup() {
    stop
    rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

fail() {
    echo "FAIL: $*" >&2
    if [ -f "$work/log" ]; then cat "$work/log" >&2; fi
    if [ -f "$work/response" ]; then cat "$work/response" >&2; fi
    exit 1
}
contains() {
    grep -aFq -- "$1" "${2:-$work/response}" || fail "missing $1"
}
omits() {
    if grep -aFq -- "$1" "${2:-$work/response}"; then fail "unexpected $1"; fi
}
request() {
    expected=$1
    shift
    actual=0
    "$cli" --json "$@" >"$work/response" || actual=$?
    [ "$actual" = "$expected" ] || fail "owls $* exited $actual (expected $expected)"
    contains '"schema_version":1'
    contains "\"code\":$expected"
    if [ "$expected" = 0 ]; then contains '"success":true'; else contains '"success":false'; fi
}
start() {
    "$cli" daemon --mock "$@" >"$work/log" 2>&1 &
    pid=$!
    attempt=0
    until "$cli" status --json >"$work/response"; do
        attempt=$((attempt + 1))
        if [ "$attempt" -ge 50 ] || ! kill -0 "$pid" 2>/dev/null; then
            fail "owls daemon --mock $1 did not start"
        fi
        sleep 0.1
    done
    contains '"simulated":true'
}

request 5 status
request 5 doctor --export "$work/offline.zip"
contains '"service":"unavailable"'
[ -s "$work/offline.zip" ] || fail 'missing offline diagnostic report'
omits "$DBUS_SESSION_BUS_ADDRESS" "$work/offline.zip"
start rog --config "$work/config.toml"
request 0
contains '"mode":"balanced"'
request 0 mode quiet --dry-run
contains '"status":"preview"'
contains '"desired":"quiet"'
contains '"actual":"balanced"'
request 0 status
contains '"mode":"balanced"'
request 0 mode quiet
contains '"status":"verified"'
contains '"previous":"balanced"'
contains '"actual":"quiet"'
request 0 mode quiet
contains '"status":"unchanged"'
request 0 status
contains '"mode":"quiet"'

# A second process cannot replace the first endpoint or run a competing policy.
duplicate=0
timeout 3 "$cli" daemon --mock desktop >"$work/duplicate" 2>&1 || duplicate=$?
[ "$duplicate" = 1 ] || fail "second daemon was not rejected ($duplicate)"
request 0 probe
contains '"mode":"quiet"'

request 0 sensors list --type temperature
contains '"type":"temperature"'
request 0 monitor cpu --count 1
contains '"cpu":'
request 0 fan curve apply silent --device cpu-fan
request 0 fan status --device cpu-fan
contains '"curve":"silent"'
request 0 fan auto --device cpu-fan
request 0 fan status --device cpu-fan
contains '"mode":"auto"'
request 3 fan auto --device nonexistent

request 0 battery limit 75
request 0 battery full
request 0 battery
contains '"end":100'
request 6 battery limit 80
request 0 battery restore
request 0 battery
contains '"end":75'
request 0 light brightness 1 --device keyboard
request 0 light color '#334455'
request 0 display refresh 60 --dry-run
request 0 display brightness 35
request 0 display list
contains '"current":35'
request 2 display brightness 0
request 0 system boot-sound enable
request 0 system boot-sound status
contains '"current":true'
request 0 system mcu-powersave enable
request 0 system lid-resume enable
request 0 display overdrive enable
request 0 display mini-led 2
request 0 light bar disable
request 11 firmware set wake-on-lan enabled --yes
request 0 firmware pending
contains '"pending":[]'
request 11 gpu eco
request 0 gpu eco --yes
request 0 gpu status --device dgpu
contains '"state":"disabled"'
request 6 gpu ultimate --yes
request 0 gpu hybrid --yes
request 0 gpu optimized --dry-run
contains '"target":"hybrid"'
request 0 gpu optimized --yes
request 0 gpu status
contains '"gpu_mode":"hybrid"'
contains '"gpu_policy":"auto"'
request 0 gpu standard --yes
request 0 gpu status
contains '"gpu_policy":"manual"'
request 0 gpu ultimate --yes
request 6 gpu optimized --yes
request 0 gpu standard --yes

request 0 profile apply gaming --dry-run
contains '"status":"preview"'
request 0 profile export gaming --output "$work/gaming.toml"
[ -s "$work/gaming.toml" ] || fail 'empty profile export'
cat > "$work/office.toml" <<'TOML'
version = 1
name = "office"
[performance]
mode = "balanced"
TOML
request 0 profile import "$work/office.toml"
request 0 profile apply office
request 0 status
contains '"mode":"balanced"'
contains '"profile":"office"'
request 0 automation enable
request 0 automation pause
request 0 automation status
contains '"paused":true'
request 0 automation resume
request 0 automation disable
request 0 alert test --dry-run
request 0 doctor --export "$work/report.zip" --dry-run
[ ! -e "$work/report.zip" ] || fail 'preview wrote a diagnostic archive'
request 0 doctor --export "$work/report.zip"
[ -s "$work/report.zip" ] || fail 'empty report'
# The CLI stores diagnostic.json uncompressed, so no unzip tool is required.
contains '"configuration"' "$work/report.zip"
contains '"sensors"' "$work/report.zip"
for secret in office '"history"' '"profiles"' '"rules"' "$work" "$DBUS_SESSION_BUS_ADDRESS"; do
    omits "$secret" "$work/report.zip"
done
request 1 doctor --export "$work/report.zip"
stop

start rog --config "$work/config.toml"
request 0 profile list
contains '"office"'
request 0 profile delete office
request 0 profile list
omits '"office"'
[ -s "$work/config.toml.bak" ] || fail 'missing last valid configuration'
stop

echo "version = 999" > "$work/config.toml"
start rog --config "$work/config.toml"
request 0 status
contains '"service":"degraded"'
request 2 profile import "$work/office.toml"
contains 'version = 999' "$work/config.toml"
stop

start thinkpad-dual
request 0 firmware get KeyboardBeep
contains '"current":"Enable"'
request 0 firmware set KeyboardBeep Disable --dry-run
request 0 firmware set StartupOptionKeys Disable --dry-run
request 0 firmware set CPUPowerManagement Disable --dry-run
request 2 firmware set CPUPowerManagement Enable --dry-run
request 11 firmware set KeyboardBeep Disable --yes
request 0 display brightness 60
request 3 system boot-sound enable
request 3 display mini-led 2
request 2 battery pause
request 0 battery pause --device BAT0
request 6 battery full --device BAT0
request 0 battery full --device BAT1
request 6 battery pause --device BAT1
request 0 battery resume --device BAT0
request 0 battery restore --device BAT1
request 0 display privacy-guard enable
request 0 display privacy-guard status
contains '"kind":"display_privacy_guard"'
contains '"current":true'
request 0 display privacy-guard disable
request 2 battery threshold 45 85
request 0 battery threshold 45 85 --device BAT1
request 0 battery list --device BAT1
contains '"id":"BAT1"'
contains '"start":45'
contains '"end":85'
request 0 battery list --device BAT0
contains '"id":"BAT0"'
contains '"start":40'
contains '"end":80'
request 3 battery limit 80 --device nonexistent
stop

start sleeping-gpu
request 0 gpu status --device dgpu
contains '"state":"suspended"'
contains '"temperature_celsius":null'
stop

start external-display
request 6 gpu eco --yes
stop

start gpu-busy
request 6 gpu eco --yes
request 0 gpu processes
contains '"name":"mock-game"'
request 0 gpu status
omits 'mock-game'
stop

start on-battery
request 0 gpu optimized --yes
request 0 gpu status
contains '"gpu_mode":"eco"'
contains '"gpu_policy":"auto"'
stop

cp "$(dirname "$0")/../fixtures/config.toml" "$work/rules.toml"
start low-battery --config "$work/rules.toml"
request 0 fan curve show office
contains 'hysteresis'
attempt=0
until "$cli" automation status --json | grep -Fq '"active_rule":"Low charge"'; do
    attempt=$((attempt + 1))
    [ "$attempt" -lt 50 ] || fail 'low battery rule did not fire'
    sleep 0.1
done
request 0 status
contains '"mode":"quiet"'
contains '"profile":"silent"'
attempt=0
until "$cli" alert status --json | grep -Fq "BAT0.capacity low"; do
    attempt=$((attempt + 1))
    [ "$attempt" -lt 50 ] || fail "low charge alert did not fire"
    sleep 0.1
done
request 0 profile apply desk
request 0 fan status --device cpu-fan
contains '"curve":"office"'
stop

start strix
request 0 board info
contains 'ROG STRIX B550-I GAMING'
request 0 board sensors
contains '"type":"current"'
request 0 board fans
contains 'aio-pump'
request 11 fan curve apply airflow --device cpu-fan
contains '"pwm_points":'
request 0 fan curve apply airflow --device cpu-fan --dry-run
contains '"desired":90'
request 0 fan curve apply airflow --device cpu-fan --yes
contains '"actual":"airflow"'
request 2 fan curve apply airflow --device cpu-fan
request 0 fan auto --device cpu-fan --yes
request 0 pump boost --device aio-pump --dry-run
contains '"desired":255'
request 0 pump boost --device aio-pump --yes
request 0 pump status
contains '"mode":"boost"'
request 0 pump auto --device aio-pump --yes
request 3 fan curve apply airflow --device aio-pump
request 0 light effect breathing --device motherboard
request 0 light color '#006699' --device motherboard
request 0 light list
contains '#006699'
request 0 light off --device motherboard
contains '"desired":"off"'
request 0 light on --device motherboard
contains '"desired":"static"'
stop

start sensor-fault
request 0 status
contains '"temperature_celsius":null'
request 3 fan curve apply silent --device cpu-fan
stop

start denied
request 4 mode quiet
stop

start conflict
request 6 mode quiet
stop

start timeout
request 9 mode quiet
stop

start partial
request 10 profile apply gaming
contains '"status":"restored"'
contains '"desired":"performance"'
contains '"actual":"balanced"'
contains '"status":"failed"'
contains '"status":"skipped"'
request 0 status
contains '"mode":"balanced"'
contains '"profile":null'
request 0 fan status --device cpu-fan
contains '"mode":"auto"'
stop

request 5 status
echo 'Owls mock IPC and CLI integration passed'
