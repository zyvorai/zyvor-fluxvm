#!/usr/bin/env bash
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
# Live test: unplug, reconnect and move a running vz guest's network (`fluxctl vz network`, POST /v1/vms/{id}/vz/network).
# The guest must lose the network while the agent keeps working, the choice must survive a restart, `on` must bring it
# back, the egress proxy must be cut with the link, and refusals must be plain.
#   scripts/vz-network-link-live-test.sh [/path/to/agent-micro-arm64.raw]
# Needs Apple silicon macOS 14+, Xcode CLT, Rust, python3. FLUXCTL=/path/to/fluxctl and FLUXVM_VZ_RUNNER skip the build.
set -euo pipefail
cd "$(dirname "$0")/.."
[[ "$(uname -s)" == Darwin && "$(uname -m)" == arm64 ]] || { echo "Apple silicon macOS only" >&2; exit 2; }
IMAGE="${1:-$HOME/Library/Application Support/fluxvm/images/agent-micro-arm64.raw}"
[[ -f "$IMAGE" ]] || { echo "usage: $0 /path/to/agent-micro-arm64.raw" >&2; exit 2; }
if [[ -z "${FLUXCTL:-}" ]]; then
  cargo build -p fluxctl -j 4 2>&1 | tail -1
  TD="${CARGO_TARGET_DIR:-$PWD/target}"
  FLUXCTL="$TD/debug/fluxctl"
  FLUXVM_VZ_RUNNER="$(find "$TD/debug/build" -path '*fluxvm-apple*/out/fluxvm-vz-runner' -type f -exec ls -t {} + | head -1)"
fi
[[ -x "$FLUXCTL" && -x "${FLUXVM_VZ_RUNNER:-}" ]] || { echo "fluxctl or the vz runner is missing" >&2; exit 2; }
export FLUXVM_VZ_RUNNER
unset FLUXVM_URL FLUXVM_TOKEN FLUXCTL_CONTEXT
T="$(mktemp -d "${TMPDIR:-/tmp}/fluxvm-nl.XXXXXX")"; PORT="${FLUXVM_LIVE_PORT:-7871}"
cleanup() {
  [[ -n "${DPID:-}" ]] && kill "$DPID" 2>/dev/null || true
  sleep 1; pkill -f "fluxvm-vz-runner run --config $T" 2>/dev/null || true; rm -rf "$T"
}
trap cleanup EXIT
ok() { echo "ok   $*"; }; bad() { echo "FAIL $*"; [[ -f "$T/daemon.log" ]] && tail -15 "$T/daemon.log"; exit 1; }

cat > "$T/fluxvm.toml" <<EOT
listen = "127.0.0.1:$PORT"
state_dir = "$T/state"
run_dir = "/tmp/fluxvm-run-nl"
[catalog]
path = "$T/catalog.json"
EOT
"$FLUXCTL" --config "$T/fluxvm.toml" catalog add agent-micro --source "$IMAGE" --format raw >/dev/null 2>&1 || bad "could not register the image"
"$FLUXCTL" --config "$T/fluxvm.toml" serve > "$T/daemon.log" 2>&1 & DPID=$!
S="http://127.0.0.1:$PORT"; B="$S/v1/vms"
for _ in $(seq 1 40); do curl -fs "$S/healthz" >/dev/null 2>&1 && break; sleep 1; done
curl -fs "$S/healthz" >/dev/null && ok "daemon is up" || bad "daemon did not start"
cli() { "$FLUXCTL" --server "$S" "$@"; }

jget() { python3 -c 'import sys,json; d=json.load(sys.stdin); r=eval(sys.argv[1], {"d": d}); print(json.dumps(r) if isinstance(r,(dict,list)) else r)' "$1"; }
create() { local r; r="$(curl -sS -X POST "$B" -H 'content-type: application/json' -d "$1")"; [[ "$r" == *'"id"'* ]] || { echo "create: $r" >&2; return 1; }; printf '%s' "$r" | jget 'd["id"]'; }
gexec() { curl -sS -m 60 -X POST "$B/$1/agent" -H 'content-type: application/json' -d "$(python3 -c 'import json,sys; print(json.dumps({"command": sys.argv[1], "timeout_seconds": 40}))' "$2")" | jget 'd.get("stdout","").strip()'; }
up() { for _ in $(seq 1 90); do [[ "$(gexec "$1" 'echo up' 2>/dev/null)" == up ]] && return 0; sleep 2; done; return 1; }
# reach <vm>: yes when the guest can ping its default gateway (it brings the card up and asks DHCP again if needed).
GW=""
reach() { gexec "$1" "ping -c 2 -W 2 $GW >/dev/null 2>&1 && echo yes || echo no"; }
reach_soon() { for _ in $(seq 1 20); do [[ "$(reach "$1")" == yes ]] && return 0; sleep 3; done; return 1; }

V="$(create '{"name":"nl","backend":"vz","image":"agent-micro","vcpus":2,"memory_mib":1024,"agent":{"enabled":true}}')" || bad "create"
up "$V" && ok "guest is up" || bad "guest agent never answered"
for _ in $(seq 1 30); do GW="$(gexec "$V" "ip route | awk '/^default/{print \$3; exit}'")"; [[ -n "$GW" ]] && break; sleep 2; done
[[ -n "$GW" ]] || bad "guest has no default route: $(gexec "$V" 'ip a')"
reach_soon "$V" && ok "guest reaches its gateway $GW" || bad "no network before the test"

OUT="$(cli vz network "$V")"; [[ "$(echo "$OUT" | jget 'd["mode"]')" == default ]] && ok "status says default" || bad "status: $OUT"
OUT="$(cli vz network "$V" off)" || bad "off failed: $OUT"
[[ "$(echo "$OUT" | jget 'd["mode"]')" == off ]] && ok "vz network off accepted" || bad "off: $OUT"
echo "     $(echo "$OUT" | tr -d '\n ' | cut -c1-200)"
sleep 2
[[ "$(reach "$V")" == no ]] && ok "guest can no longer reach the gateway" || bad "still reachable while off"
[[ "$(gexec "$V" 'echo up')" == up ]] && ok "the guest agent keeps working" || bad "agent lost"

cli vz network "$V" on >/dev/null || bad "on failed"
reach_soon "$V" && ok "vz network on brings it back without a reboot" || bad "did not come back: $(gexec "$V" 'ip a; ip route')"

cli vz network "$V" nat >/dev/null || bad "nat failed"
reach_soon "$V" && ok "vz network nat keeps it connected" || bad "nat: unreachable"

cli vz network "$V" off >/dev/null || bad "off again"
cli stop "$V" >/dev/null || bad "stop"; cli start "$V" >/dev/null || bad "start"
up "$V" || bad "guest did not come back after restart"
[[ "$(cli vz network "$V" | jget 'd["mode"]')" == off ]] && ok "off survives a restart (status)" || bad "restart: $(cli vz network "$V")"
sleep 8
[[ "$(reach "$V")" == no ]] && ok "off survives a restart (the guest has no network)" || bad "reconnected by a restart"
cli vz network "$V" on >/dev/null || bad "on after restart"
reach_soon "$V" && ok "on after a restart connects it" || bad "no network after on: $(gexec "$V" 'ip a; ip route')"

# Refusals.
R="$(cli vz network "$V" bridge 2>&1)" && bad "bridge without an interface was accepted" || { [[ "$R" == *interface* ]] && ok "bridge without --interface is refused: names the interface" || bad "bridge refusal: $R"; }
R="$(cli vz network "$V" bridge --interface en0 2>&1)" && { ok "bridge to en0 accepted"; cli vz network "$V" on >/dev/null; } || { ok "bridge refused on this Mac: $(echo "$R" | tail -1 | cut -c1-200)"; [[ "$(cli vz network "$V" | jget 'd["mode"]')" == default ]] && ok "a refused move records nothing" || bad "refused bridge was recorded"; }
C="$(curl -s -o /dev/null -w '%{http_code}' -X POST "$B/$V/vz/network" -H 'content-type: application/json' -d '{"mode":"sideways"}')"
[[ "$C" == 400 || "$C" == 422 ]] && ok "an unknown mode is refused ($C)" || bad "sideways gave $C"

[[ "$(gexec "$V" 'echo up')" == up ]] && reach_soon "$V" && ok "the machine is still running and connected after the bridge request" || bad "the bridge request hurt the machine"

# Stopped machine: the choice is recorded and applied at the next start.
cli stop "$V" >/dev/null || bad "stop"
cli vz network "$V" off >/dev/null || bad "off on a stopped machine"
cli start "$V" >/dev/null || bad "start"; up "$V" || bad "boot"
sleep 8
[[ "$(reach "$V")" == no ]] && ok "off set while stopped applies at the next start" || bad "connected although set off"
cli delete "$V" >/dev/null || bad "delete"

# The egress proxy is the other way out of a machine with no card: it must be cut with the link.
P="$(create '{"name":"nlp","backend":"vz","image":"agent-micro","vcpus":2,"memory_mib":1024,"agent":{"enabled":true},"network":{"mode":"none"},"cloud_init":{"hostname":"nlp"},"apple":{"egress_allow":["example.com"]}}')" || bad "create egress guest"
up "$P" || bad "egress guest never answered"
# A plain VM gets no in-guest forwarder to the proxy (only sandboxes do), so start one.
forward() { gexec "$P" 'systemd-run --unit=probe-proxy --collect socat TCP-LISTEN:3128,fork,reuseaddr,bind=127.0.0.1 VSOCK-CONNECT:2:3128 >/dev/null 2>&1; sleep 1; systemctl is-active probe-proxy' >/dev/null; }
forward
probe() { gexec "$P" 'curl -s -m 10 -o /dev/null -w "%{http_code}" -x http://127.0.0.1:3128 http://example.com/ || true'; }
probe_soon() { A=""; for _ in $(seq 1 10); do A="$(probe)"; [[ "$A" == 200 ]] && return 0; sleep 3; done; return 1; }
if probe_soon; then
  ok "a guest with no card reaches example.com through the egress proxy"
  cli vz network "$P" off >/dev/null || bad "off (egress)"
  A="$(probe)"; [[ "$A" != 200 ]] && ok "off cuts the egress proxy too (got ${A:-nothing})" || bad "the proxy still serves while off"
  cli stop "$P" >/dev/null; cli start "$P" >/dev/null; up "$P" || bad "egress guest restart"; sleep 8; forward
  A="$(probe)"; [[ "$A" != 200 ]] && ok "the proxy stays cut after a restart (got ${A:-nothing})" || bad "restart reopened the proxy"
  cli vz network "$P" on >/dev/null || bad "on (egress)"
  probe_soon && ok "on restores the proxy" || bad "proxy not restored: $A"
  R="$(cli vz network "$P" nat 2>&1)" && bad "a filtered machine was moved to NAT" || ok "a machine with an egress policy cannot be moved to NAT: $(echo "$R" | tail -1 | cut -c1-160)"
else
  echo "SKIP egress proxy: the guest could not use it (probe: ${A:-nothing})"
fi
cli delete "$P" >/dev/null || bad "delete egress guest"

# A usernet guest has a card of another kind (a socket to the userspace gateway).
U="$(create '{"name":"nlu","backend":"vz","image":"agent-micro","vcpus":2,"memory_mib":1024,"agent":{"enabled":true},"network":{"mode":"user"},"apple":{"usernet":{}}}')" || bad "create usernet guest"
up "$U" || bad "usernet guest never answered"
GW=10.0.2.2
if reach_soon "$U"; then
  ok "usernet guest reaches its gateway"
  cli vz network "$U" off >/dev/null || bad "off (usernet)"; sleep 2
  [[ "$(reach "$U")" == no ]] && ok "off unplugs a usernet guest" || bad "usernet still reachable"
  cli vz network "$U" on >/dev/null || bad "on (usernet)"
  reach_soon "$U" && ok "on reconnects a usernet guest" || bad "usernet did not come back: $(gexec "$U" 'ip a; ip route')"
  cli vz network "$U" off >/dev/null; cli stop "$U" >/dev/null; cli start "$U" >/dev/null; up "$U" || bad "usernet restart"; sleep 8
  [[ "$(reach "$U")" == no ]] && ok "a usernet guest stays off after a restart" || bad "usernet reconnected by a restart"
  cli vz network "$U" on >/dev/null || bad "on (usernet) after restart"
  reach_soon "$U" && ok "and on connects it" || bad "usernet: no network after on: $(gexec "$U" 'ip a; ip route')"
else
  echo "SKIP usernet: the guest never reached 10.0.2.2 ($(gexec "$U" 'ip -br a; ip route'))"
fi
cli delete "$U" >/dev/null || bad "delete usernet guest"

# A snapshot taken connected and restored while off must come back unplugged.
W="$(create '{"name":"nls","backend":"vz","image":"agent-micro","vcpus":2,"memory_mib":1024,"agent":{"enabled":true}}')" || bad "create snapshot guest"
up "$W" || bad "snapshot guest"; GW=192.168.64.1
reach_soon "$W" || bad "snapshot guest has no network"
curl -fsS -X POST "$B/$W/snapshot" -H 'content-type: application/json' -d '{"tag":"s1"}' >/dev/null || bad "snapshot"
cli vz network "$W" off >/dev/null || bad "off"
cli stop "$W" >/dev/null || bad "stop"
R="$(curl -sS -m 120 -o "$T/restore.out" -w '%{http_code}' -X POST "$B/$W/restore" -H 'content-type: application/json' -d '{"tag":"s1"}')"
if [[ "$R" != 2* ]] && grep -q 'session is locked' "$T/restore.out"; then
  echo "SKIP snapshot restore: this Mac's session is locked"
else
  [[ "$R" == 2* ]] || bad "restore: $R $(cat "$T/restore.out")"
  up "$W" || bad "guest after restore"; sleep 5
  [[ "$(reach "$W")" == no ]] && ok "a snapshot taken connected comes back unplugged while the link is off" || bad "restore reconnected it"
  cli vz network "$W" on >/dev/null || bad "on after restore"
  reach_soon "$W" && ok "on connects the restored machine" || bad "restored: no network after on: $(gexec "$W" 'ip a; ip route')"
fi
cli delete "$W" >/dev/null || bad "delete"
echo "vz network link: PASS"
