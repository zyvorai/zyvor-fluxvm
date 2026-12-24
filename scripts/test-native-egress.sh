#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# End to end: a native container with `allow_hosts`, through a real daemon. Needs root, systemd, python3, curl and jq.
# It adds a dummy interface and lines to /etc/hosts and removes both. For CI runners and throwaway VMs.
#
#   cargo build -p fluxctl -p fluxvm-ctr && sudo ./scripts/test-native-egress.sh target/debug/fluxctl
set -euo pipefail
FLUXCTL=$(readlink -f "${1:?path to fluxctl}")
HERE=$(cd "$(dirname "$0")" && pwd)
WORK=$(mktemp -d /var/tmp/fx-egress.XXXXXX)
API=http://127.0.0.1:7791
IF=fxegress0
DAEMON=
SERVERS=
IDS=()

cleanup() {
    status=$?
    if [ "$status" != 0 ]; then
        echo "--- daemon log"; tail -n 80 "$WORK/daemon.log" || true
        echo "--- consoles"; tail -n 20 "$WORK"/state/instances/*/console.log 2>/dev/null || true
    fi
    for id in "${IDS[@]}"; do curl -sS -m 30 -X DELETE "$API/v1/vms/$id" >/dev/null 2>&1 || true; done
    [ -z "$DAEMON" ] || kill "$DAEMON" 2>/dev/null || true
    [ -z "$SERVERS" ] || kill "$SERVERS" 2>/dev/null || true
    ip link del "$IF" 2>/dev/null || true
    sed -i '/# fx-egress-test$/d' /etc/hosts
    rm -rf "$WORK"
    exit "$status"
}
trap cleanup EXIT

ip link add "$IF" type dummy
ip link set "$IF" up
for a in 10 11; do
    ip addr add "203.0.113.$a/32" dev "$IF"
    ip -6 addr add "2001:db8:f::$a/128" dev "$IF" nodad
done
while read -r addr name; do
    echo "$addr $name # fx-egress-test" >>/etc/hosts
done <<'HOSTS'
203.0.113.10 allowed.test
2001:db8:f::10 allowed6.test
203.0.113.11 blocked.test
127.0.0.1 rebind.test
169.254.169.254 metadata.test
203.0.113.11 wild.test
HOSTS

python3 -I "$HERE/e2e/native-egress-servers.py" "$WORK/hits.log" &
SERVERS=$!
for _ in $(seq 50); do grep -q ready "$WORK/hits.log" 2>/dev/null && break; sleep 0.1; done
# The targets the container must not reach do answer from the host; otherwise "blocked" would prove nothing.
curl -fsS -m 5 http://203.0.113.11/control >/dev/null
curl -fsS -m 5 -g 'http://[2001:db8:f::11]/control' >/dev/null
: >"$WORK/hits.log"

cat >"$WORK/fluxvm.toml" <<TOML
state_dir = "$WORK/state"
run_dir = "$WORK/run"
listen = "127.0.0.1:7791"
TOML

start_daemon() {
    "$FLUXCTL" --config "$WORK/fluxvm.toml" serve >>"$WORK/daemon.log" 2>&1 &
    DAEMON=$!
    for _ in $(seq 100); do curl -fsS -m 2 "$API/v1/sandboxes" >/dev/null 2>&1 && return 0; sleep 0.2; done
    echo "the daemon did not start"; return 1
}
start_daemon

api() { curl -sS -m 600 -H 'content-type: application/json' "$@"; }

create() { # extra JSON merged over the base request
    jq -n --argjson extra "$1" '{runtime: "container", trust: "dev", allow_hosts:
        ["allowed.test", "allowed6.test", "rebind.test", "metadata.test", "*.wild.test"],
        oci: {image: "python:3.12-alpine", user: "0", command: ["sleep", "900"]}} * $extra' |
        api -X POST "$API/v1/sandboxes" --data-binary @-
}

probe() { # id
    local out
    out=$(jq -n --rawfile p "$HERE/e2e/native-egress-probe.py" '{process: {argv: ["python3", "-c", $p]}, timeout_seconds: 300}' |
        api -X POST "$API/v1/sandboxes/$1/process" --data-binary @-)
    echo "$out" | jq -r '.stdout // ., .stderr // empty'
    [ "$(echo "$out" | jq -r .exit_code)" = 0 ]
}

fetch() { # id path: a request from inside, as a workload would make it
    api -X POST "$API/v1/sandboxes/$1/process" --data-binary \
        "{\"process\":{\"argv\":[\"wget\",\"-q\",\"-T\",\"10\",\"-O\",\"-\",\"http://allowed.test/$2\"]}}" | jq -r .stdout
}

echo "=== a request made by the very first process is served (the workload waits for the proxy)"
boot=$(create '{"oci": {"command": ["sh", "-c", "wget -q -O - http://allowed.test/boot && sleep 900"]}}')
id=$(echo "$boot" | jq -re .id) || { echo "$boot"; exit 1; }
IDS+=("$id")
for _ in $(seq 100); do grep -q ' GET /boot$' "$WORK/hits.log" && break; sleep 0.1; done
grep -q ' GET /boot$' "$WORK/hits.log"
curl -fsS "$API/v1/sandboxes/$id/inspect" | jq -e '.allow_hosts | index("allowed.test")' >/dev/null

echo "=== allowed traffic passes; unlisted and roundabout traffic fails"
probe "$id"

echo "=== stop and start: a new namespace, the same policy"
api -X POST "$API/v1/vms/$id/stop" >/dev/null
api -X POST "$API/v1/vms/$id/start" >/dev/null
probe "$id"

echo "=== daemon restart: the proxy comes back for the running container"
kill "$DAEMON"; wait "$DAEMON" 2>/dev/null || true
start_daemon
for _ in $(seq 60); do [ "$(fetch "$id" restart)" = served ] && break; sleep 0.5; done
probe "$id"

echo "=== nothing blocked ever arrived"
cat "$WORK/hits.log"
if grep -E '^(203\.0\.113\.11|2001:db8:f::11|127\.0\.0\.1):|:8080 |/smuggled|/x$' "$WORK/hits.log"; then
    echo "FAIL: blocked traffic reached a server"; exit 1
fi
grep -q '^2001:db8:f::10:80 GET /v6$' "$WORK/hits.log"

echo "=== a container without allow_hosts has no way out at all"
plain=$(api -X POST "$API/v1/sandboxes" --data-binary \
    '{"runtime":"container","trust":"dev","oci":{"image":"python:3.12-alpine","command":["sleep","900"]}}' | jq -re .id)
IDS+=("$plain")
[ -z "$(fetch "$plain" none)" ]
if grep -q ' GET /none$' "$WORK/hits.log"; then exit 1; fi

echo "=== requests whose policy could not hold are refused, not run without it"
for extra in '{"container":{"net":"host"}}' '{"container":{"seccomp":"unconfined"}}' \
    '{"container":{"capabilities":["CAP_NET_ADMIN"]}}' '{"allow_hosts":["not a host"]}'; do
    out=$(create "$extra")
    if echo "$out" | jq -e .id >/dev/null 2>&1; then
        IDS+=("$(echo "$out" | jq -r .id)")
        echo "FAIL: $extra was accepted: $out"; exit 1
    fi
    echo "refused $extra: $(echo "$out" | jq -r '.error // .')"
done
echo "PASS"
