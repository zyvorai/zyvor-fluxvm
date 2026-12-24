#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Real native containers through a real daemon: exit status on the record, max_restarts, health checks, named volumes.
# Needs root, cgroup v2, curl and jq; pulls alpine from Docker Hub. Runs once per container manager.
#
# usage: sudo scripts/native-containers-live-test.sh BIN_DIR [systemd|direct]
set -euo pipefail

BIN=$(realpath "${1:?usage: $0 BIN_DIR [systemd|direct]}")
MANAGER=${2:-systemd}
PORT=${PORT:-7799}
API="http://127.0.0.1:$PORT"
ROOT=$(mktemp -d /var/tmp/fx-live.XXXXXX)
IMAGE=alpine:3.22
DAEMON=

cat >"$ROOT/config.toml" <<CFG
listen = "127.0.0.1:$PORT"
state_dir = "$ROOT/state"
run_dir = "$ROOT/run"

[sandbox.container]
default_trust = "dev"
manager = "$MANAGER"
launcher = "$BIN/fluxvm-container-run"
CFG

start_daemon() {
    # In the root cgroup, which may hand its controllers to children while holding processes: the direct manager
    # makes each container's cgroup below the daemon's own.
    bash -c 'echo $$ >/sys/fs/cgroup/cgroup.procs; exec "$0" --config "$1" serve' \
        "$BIN/fluxctl" "$ROOT/config.toml" >>"$ROOT/daemon.log" 2>&1 &
    DAEMON=$!
    for _ in $(seq 100); do
        curl -fsS "$API/v1/sandboxes" >/dev/null 2>&1 && return 0
        sleep 0.2
    done
    fail "the daemon did not come up"
}

cleanup() {
    local code=$?
    for id in $(curl -fsS "$API/v1/sandboxes" 2>/dev/null | jq -r '(.sandboxes? // .vms? // .)[]?.id' 2>/dev/null); do
        curl -fsS -X DELETE "$API/v1/vms/$id" >/dev/null 2>&1 || true
    done
    [ -n "$DAEMON" ] && kill "$DAEMON" 2>/dev/null || true
    if [ "$code" != 0 ]; then
        echo "---- daemon log"
        tail -n 100 "$ROOT/daemon.log" || true
        journalctl --no-pager -n 60 2>/dev/null | grep -i fx- || true
    fi
    rm -rf "$ROOT"
}
trap cleanup EXIT

fail() {
    echo "FAIL ($MANAGER): $*" >&2
    exit 1
}
pass() { echo "ok ($MANAGER): $*"; }

# create NAME SHELL-SCRIPT [JQ-FILTER applied to the request] -> id
create() {
    local body out
    body=$(jq -n --arg name "$1" --arg image "$IMAGE" --arg script "$2" \
        '{name: $name, runtime: "container", trust: "dev", oci: {image: $image, command: ["sh", "-c", $script]}}' |
        jq -c "${3:-.}")
    out=$(curl -sS -X POST "$API/v1/sandboxes" -H 'content-type: application/json' -d "$body")
    jq -er .id <<<"$out" || fail "create $1: $out"
}
vm() { curl -fsS "$API/v1/vms/$1"; }
status() { vm "$1" | jq -r '.status | ascii_downcase'; }
logs() { curl -fsS "$API/v1/sandboxes/$1/logs?lines=200"; }
run_in() {
    curl -sS -X POST "$API/v1/sandboxes/$1/process" -H 'content-type: application/json' \
        -d "$(jq -nc --arg c "$2" '{command: $c}')"
}
delete() { curl -fsS -X DELETE "$API/v1/vms/$1" >/dev/null; }
# until_is SECONDS WANT COMMAND...
until_is() {
    local deadline=$((SECONDS + $1)) want=$2 got=
    shift 2
    while [ "$SECONDS" -lt "$deadline" ]; do
        got=$("$@")
        [ "$got" = "$want" ] && return 0
        sleep 0.3
    done
    fail "$*: wanted '$want', got '$got'"
}
exit_label() { vm "$1" | jq -r '.labels["fluxvm.runtime.exit_code"] // empty'; }
restarts() { logs "$1" | jq -r .restarts; }
health() { logs "$1" | jq -r '.health // "none"'; }
runs() { grep -c run "$ROOT/state/volumes/$(cd "$ROOT/state/volumes" && find . -type d -name "$1" | head -1)/runs"; }

start_daemon

# -- exit status reaches the record
for code in 0 3; do
    id=$(create "exit-$code" "exit $code")
    until_is 20 stopped status "$id"
    until_is 5 "$code" exit_label "$id"
    delete "$id"
done
pass "an exited container is recorded as stopped with its exit code"

# -- max_restarts
vol='.volumes = [{name: "counter", guest_path: "/data"}]'
id=$(create capped 'echo run >>/data/runs; exit 1' "$vol | .oci.restart = \"on-failure\" | .oci.max_restarts = 2")
until_is 40 stopped status "$id"
[ "$(restarts "$id")" = 2 ] || fail "restarts: $(logs "$id")"
[ "$(runs counter)" = 3 ] || fail "max_restarts=2 means three runs, got $(runs counter)"
[ "$(exit_label "$id")" = 1 ] || fail "exit label: $(vm "$id")"
sleep 6
[ "$(runs counter)" = 3 ] || fail "restarted past the cap: $(runs counter)"
pass "max_restarts=2 gives three runs, then stopped with exit 1"

curl -fsS -X POST "$API/v1/vms/$id/start" >/dev/null
until_is 40 stopped status "$id"
[ "$(runs counter)" = 6 ] || fail "a start counts restarts again, got $(runs counter) runs"
delete "$id"
pass "start resets the restart count"

id=$(create stop-loop 'echo run >>/data/runs; exit 1' \
    '.volumes = [{name: "loop", guest_path: "/data"}] | .oci.restart = "always" | .oci.max_restarts = 50')
sleep 2
curl -fsS -X POST "$API/v1/vms/$id/stop" >/dev/null
n=$(runs loop)
sleep 8
[ "$(status "$id")" = stopped ] && [ "$(runs loop)" = "$n" ] || fail "restarted after stop: $n then $(runs loop)"
delete "$id"
pass "stop ends the restarts"

id=$(create plain 'sleep 4; exit 1' '.oci.restart = "on-failure"')
sleep 11
[ "$(status "$id")" = running ] || fail "a container under a restart policy was recorded as $(status "$id")"
delete "$id"
pass "a plain restart policy keeps the record running across restarts"

# -- health checks
id=$(create checked 'sleep 600' \
    '.oci.healthcheck = {command: ["test", "-f", "/tmp/ok"], interval_seconds: 1, retries: 2}')
until_is 20 unhealthy health "$id"
[ "$(status "$id")" = running ] || fail "no restart policy: an unhealthy container keeps running"
run_in "$id" 'touch /tmp/ok' >/dev/null
until_is 20 healthy health "$id"
delete "$id"
pass "health goes unhealthy, then healthy, from a command run inside the container"

id=$(create sick 'trap "exit 0" TERM; sleep 600 & wait' \
    '.oci.restart = "on-failure" | .oci.max_restarts = 1 | .oci.healthcheck = {command: ["false"], interval_seconds: 1, retries: 2}')
until_is 60 1 restarts "$id"
until_is 20 unhealthy health "$id"
sleep 5
[ "$(status "$id")" = running ] && [ "$(restarts "$id")" = 1 ] || fail "past the cap it is left running: $(logs "$id")"
delete "$id"
pass "an unhealthy container is restarted, up to max_restarts, even though it exits 0"

id=$(create slow 'sleep 600' \
    '.oci.healthcheck = {command: ["sleep", "317"], interval_seconds: 3, timeout_seconds: 1, retries: 1}')
until_is 30 unhealthy health "$id"
until_is 10 0 sh -c 'pgrep -fxc "sleep 317" || true'
delete "$id"
pass "a check over its timeout fails and leaves no process behind"

# -- named volumes
shared='.volumes = [{name: "shared", guest_path: "/data"}] | .oci.user = "65534"'
a=$(create writer 'echo hello >/data/file && sleep 600' "$shared")
until_is 10 hello sh -c "cat $ROOT/state/volumes/\$(cd $ROOT/state/volumes && find . -type d -name shared)/file 2>/dev/null || true"
body=$(jq -nc --arg image "$IMAGE" "{name: \"second\", runtime: \"container\", trust: \"dev\", oci: {image: \$image, command: [\"true\"]}} | $shared")
out=$(curl -sS -X POST "$API/v1/sandboxes" -H 'content-type: application/json' -d "$body")
grep -q "already attached" <<<"$out" || fail "a volume was attached twice: $out"
delete "$a"
b=$(create reader 'cat /data/file; sleep 600' "$shared")
until_is 10 hello sh -c "curl -fsS '$API/v1/sandboxes/$b/logs' | jq -r .log | tail -n1"
delete "$b"
c=$(create readonly 'if echo x >/data/file; then exit 1; else cat /data/file; fi' \
    '.volumes = [{name: "shared", guest_path: "/data", read_only: true}]')
until_is 20 stopped status "$c"
[ "$(exit_label "$c")" = 0 ] || fail "read-only volume: $(logs "$c")"
delete "$c"
[ "$(stat -c %a "$ROOT/state/volumes")" = 700 ] || fail "host users can walk into the volumes"
pass "named volumes persist, are exclusive, and can be read-only"

# -- supervision survives a daemon restart
id=$(create outlive 'sleep 600' '.oci.restart = "always" | .oci.max_restarts = 3')
kill "$DAEMON"
wait "$DAEMON" 2>/dev/null || true
start_daemon
pid=$(cat "$ROOT/state/instances/$id/pid")
kill -9 "$pid" 2>/dev/null || true
until_is 30 1 restarts "$id"
until_is 10 running status "$id"
delete "$id"
pass "a restarted daemon still supervises"

echo "PASS ($MANAGER)"
