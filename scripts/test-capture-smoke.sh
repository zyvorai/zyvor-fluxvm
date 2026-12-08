#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Real packet capture of a QEMU guest with user-mode (NAT) networking, through the API of a throwaway daemon:
# start, download, filter, refusals. The guest has a blank disk, so its firmware network-boots and produces DHCP
# traffic; no guest image is needed. Needs qemu-system-x86_64 with its network boot ROM, qemu-img, tcpdump, curl,
# python3 and /dev/kvm (run as root on Linux, as the service does).
#
#   FLUXCTL=target/debug/fluxctl scripts/test-capture-smoke.sh
#
# QEMU_BINARY=<path> replaces qemu-system-x86_64 (and skips the /dev/kvm check), e.g. a wrapper that selects TCG.
set -euo pipefail

FLUXCTL=${FLUXCTL:-target/debug/fluxctl}
PORT=${PORT:-17788}
API="http://127.0.0.1:$PORT"

if [[ -z ${QEMU_BINARY:-} && ! -w /dev/kvm ]]; then
  echo "SKIP: /dev/kvm is not usable"
  exit 0
fi
for tool in "${QEMU_BINARY:-qemu-system-x86_64}" qemu-img tcpdump curl python3; do
  command -v "$tool" >/dev/null || { echo "SKIP: $tool is not installed"; exit 0; }
done
[[ -x $FLUXCTL ]] || { echo "missing $FLUXCTL" >&2; exit 1; }
FLUXCTL=$(cd "$(dirname "$FLUXCTL")" && pwd)/$(basename "$FLUXCTL")

# Short path: unix socket names are limited to about 100 bytes.
dir=$(mktemp -d /tmp/fvcap.XXXXXX)
daemon=""
vm=""
cleanup() {
  rc=$?
  [[ -z $vm ]] || curl -s -o /dev/null -X DELETE "$API/v1/vms/$vm" || true
  [[ -z $daemon ]] || kill "$daemon" 2>/dev/null || true
  if [[ $rc != 0 ]]; then
    echo "--- daemon log"
    tail -60 "$dir/serve.log" || true
  fi
  rm -rf "$dir"
}
trap cleanup EXIT

fail() { echo "FAIL: $*" >&2; exit 1; }
# json EXPRESSION: evaluate it against the JSON document on stdin, bound to `d`.
json() { python3 -c 'import json,sys; d=json.load(sys.stdin); print(eval(sys.argv[1]))' "$1"; }

cat >"$dir/config.toml" <<CONF
listen = "127.0.0.1:$PORT"
state_dir = "$dir/state"
run_dir = "$dir/run"
qemu_binary = "${QEMU_BINARY:-qemu-system-x86_64}"
CONF
qemu-img create -q -f qcow2 "$dir/blank.qcow2" 64M

"$FLUXCTL" --config "$dir/config.toml" serve >"$dir/serve.log" 2>&1 &
daemon=$!
curl -sf -o /dev/null --retry 60 --retry-delay 1 --retry-connrefused "$API/healthz" || fail "daemon did not start"

created=$(curl -s -X POST "$API/v1/vms" -H 'content-type: application/json' -d "{\"name\":\"capture-smoke\",
  \"backend\":\"qemu\",\"image\":\"$dir/blank.qcow2\",\"vcpus\":1,\"memory_mib\":256,\"network\":{\"mode\":\"user\"}}")
vm=$(json 'd["id"]' <<<"$created") || fail "create: $created"
qmp=$(json 'd["control_socket"]' <<<"$created")
captures="$API/v1/vms/$vm/network/capture"

support=$(curl -sf "$captures" | json '(d["support"]["supported"], d["support"].get("method"), d["support"]["filter"])')
[[ $support == "(True, 'qemu-filter-dump', True)" ]] || fail "support: $support"

# Reboot the guest so the network boot happens inside the capture window.
reset_guest() {
  python3 - "$qmp" <<'PY'
import socket, sys
s = socket.socket(socket.AF_UNIX)
s.connect(sys.argv[1])
f = s.makefile("rw")
f.readline()
for command in ("qmp_capabilities", "system_reset"):
    f.write('{"execute":"%s"}\n' % command)
    f.flush()
    f.readline()
PY
}

# start TOKEN SECONDS FILTER: prints the HTTP status; the body is left in $dir/answer.
start() {
  curl -s -o "$dir/answer" -w '%{http_code}' -X POST "$captures" -H 'content-type: application/json' \
    -d "{\"token\":\"$1\",\"namespace\":\"ci\",\"machine\":\"smoke\",\"seconds\":$2,\"filter\":\"$3\",\"expiresAt\":\"\"}"
}

# finished TOKEN: waits for the session to stop and prints "state packets".
finished() {
  local out
  for _ in $(seq 120); do
    out=$(curl -sf "$captures" | json "next(' '.join([c['state'], str(c.get('packets', 0)), c.get('error', '')]) for c in d['items'] if c['token'] == '$1')")
    [[ $out == running* ]] || { echo "$out"; return; }
    sleep 0.5
  done
  fail "capture $1 never finished"
}

capture() {
  local token=$1 filter=$2 code state packets
  code=$(start "$token" 20 "$filter")
  [[ $code == 200 ]] || fail "start $token: $code $(cat "$dir/answer")"
  code=$(curl -s -o /dev/null -w '%{http_code}' "$captures/$token")
  [[ $code == 409 ]] || fail "download of a running capture: $code"
  reset_guest
  read -r state packets <<<"$(finished "$token")"
  [[ $state == "done" ]] || fail "capture $token ended '$state' '$packets'"
  [[ ${packets%% *} -gt 0 ]] || fail "capture $token has no packets"
  curl -sf -o "$dir/$token.pcap" "$captures/$token" || fail "download $token"
  tcpdump -tt -nr "$dir/$token.pcap" >"$dir/$token.txt" 2>/dev/null || fail "tcpdump cannot read $token"
  [[ $(wc -l <"$dir/$token.txt") -eq ${packets%% *} ]] || fail "$token: packet count differs from the file"
  grep -q 'BOOTP/DHCP, Request' "$dir/$token.txt" || fail "$token has no DHCP request: $(head -5 "$dir/$token.txt")"
  echo "ok: $token captured ${packets%% *} packets"
}

capture all ""
capture dhcp "udp port 67"
if grep -vq 'BOOTP/DHCP' "$dir/dhcp.txt"; then fail "the filter let other packets through"; fi

# Timestamps are on the host clock, not QEMU's.
python3 - "$dir/dhcp.txt" <<'PY' || fail "packet timestamps are far from the host clock"
import sys, time
stamp = float(open(sys.argv[1]).readline().split()[0])
sys.exit(0 if abs(time.time() - stamp) < 60 else "first packet %.0f s away" % (time.time() - stamp))
PY

# The stored pcaps and their directory are private.
python3 - "$dir/state/network-edge/captures/$vm" <<'PY' || fail "capture files are not private"
import os, stat, sys
d = sys.argv[1]
modes = [stat.S_IMODE(os.stat(d).st_mode)] + [stat.S_IMODE(os.stat(os.path.join(d, f)).st_mode) for f in os.listdir(d)]
sys.exit(0 if modes[0] == 0o700 and len(modes) > 1 and all(m == 0o600 for m in modes[1:]) else str([oct(m) for m in modes]))
PY

code=$(start bad 3 "not a ( filter")
[[ $code == 400 ]] || fail "a bad filter was accepted: $code"

curl -sf -o /dev/null -X POST "$API/v1/vms/$vm/stop" || fail "stop"
code=$(start stopped 3 "")
[[ $code == 400 ]] && grep -q 'needs a running VM' "$dir/answer" || fail "stopped VM: $code $(cat "$dir/answer")"

echo "PASS: user-NAT packet capture"
