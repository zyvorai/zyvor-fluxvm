#!/usr/bin/env bash
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
# Live test on a Debian guest: `rosetta` sets itself up (an x86-64 program runs with no manual step), virtio-flux shared
# memory works in both directions (also after a device reset and a snapshot restore), a root disk grown under
# `asif_overlay` is seen by the guest, and `create --secure-boot` boots with Secure Boot on.
#   scripts/vz-mac-features-live-test.sh /path/to/debian-13-arm64.raw
# Needs macOS 27+ on Apple silicon with Rosetta installed, Internet access from the guest, Rust, python3.
# FLUXCTL=/path/to/fluxctl and FLUXVM_VZ_RUNNER skip the build.
set -euo pipefail
cd "$(dirname "$0")/.."
[[ "$(uname -s)" == Darwin && "$(uname -m)" == arm64 ]] || { echo "Apple silicon macOS only" >&2; exit 2; }
IMAGE="${1:-}"; [[ -f "$IMAGE" ]] || { echo "usage: $0 /path/to/debian-13-arm64.raw" >&2; exit 2; }
if [[ -z "${FLUXCTL:-}" ]]; then
  cargo build -p fluxctl -j 4 2>&1 | tail -1
  TD="${CARGO_TARGET_DIR:-$PWD/target}"; FLUXCTL="$TD/debug/fluxctl"
  FLUXVM_VZ_RUNNER="$(find "$TD/debug/build" -path '*fluxvm-apple*/out/fluxvm-vz-runner' -type f -exec ls -t {} + | head -1)"
fi
[[ -x "$FLUXCTL" && -x "${FLUXVM_VZ_RUNNER:-}" ]] || { echo "fluxctl or the vz runner is missing" >&2; exit 2; }
export FLUXVM_VZ_RUNNER
unset FLUXVM_URL FLUXVM_TOKEN FLUXCTL_CONTEXT
T="$(mktemp -d "${TMPDIR:-/tmp}/fluxvm-mf.XXXXXX")"; PORT="${FLUXVM_LIVE_PORT:-7873}"
cleanup() {
  [[ -n "${DPID:-}" ]] && kill "$DPID" 2>/dev/null || true
  sleep 1; pkill -f "fluxvm-vz-runner run --config $T" 2>/dev/null || true; rm -rf "$T"
}
trap cleanup EXIT
ok() { echo "ok   $*"; }; bad() { echo "FAIL $*"; [[ -f "$T/daemon.log" ]] && grep -v fluxvm_audit "$T/daemon.log" | tail -15; exit 1; }

cat > "$T/fluxvm.toml" <<EOT
listen = "127.0.0.1:$PORT"
state_dir = "$T/state"
run_dir = "/tmp/fluxvm-run-mf"
[catalog]
path = "$T/catalog.json"
EOT
"$FLUXCTL" --config "$T/fluxvm.toml" catalog add debian --source "$IMAGE" --format raw >/dev/null 2>&1 || bad "could not register the image"
"$FLUXCTL" --config "$T/fluxvm.toml" serve > "$T/daemon.log" 2>&1 & DPID=$!
S="http://127.0.0.1:$PORT"; B="$S/v1/vms"
for _ in $(seq 1 40); do curl -fs "$S/healthz" >/dev/null 2>&1 && break; sleep 1; done
curl -fs "$S/healthz" >/dev/null && ok "daemon is up" || bad "daemon did not start"
cli() { "$FLUXCTL" --server "$S" "$@"; }
jget() { python3 -c 'import sys,json; d=json.load(sys.stdin); r=eval(sys.argv[1], {"d": d}); print(json.dumps(r) if isinstance(r,(dict,list)) else r)' "$1"; }

ssh-keygen -q -t ed25519 -N '' -f "$T/key"
SSHO=(-i "$T/key" -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o LogLevel=ERROR -o ConnectTimeout=5 -o BatchMode=yes)
IP=""
g() { ssh "${SSHO[@]}" "root@$IP" "$@"; }
wait_ssh() { for _ in $(seq 1 90); do IP="$(curl -fs "$B/$1" | jget 'd.get("guest_ip") or ""')"; [[ -n "$IP" ]] && g true 2>/dev/null && return 0; sleep 3; done; return 1; }
spec() { python3 -c 'import json,sys; print(json.dumps({"name": sys.argv[1], "backend": "vz", "image": "debian", "vcpus": 4, "memory_mib": 3072, "disk_size_gib": 8, "cloud_init": {"hostname": sys.argv[1], "user": "root", "ssh_authorized_keys": [open(sys.argv[2]).read().strip()]}}))' "$1" "$T/key.pub" > "$T/$1.json"; }

spec mf
V="$(cli create --spec "$T/mf.json" --rosetta --custom-virtio --asif-overlay | jget 'd["id"]')" || bad "create"
wait_ssh "$V" || bad "no SSH to the guest"
g 'cloud-init status --wait >/dev/null 2>&1; true'
ok "guest is up at $IP (created with --rosetta --custom-virtio --asif-overlay)"

# Rosetta, with nothing done by hand.
for _ in $(seq 1 20); do [[ "$(g 'ls /proc/sys/fs/binfmt_misc/ | grep -c -i rosetta' || true)" -ge 1 ]] && break; sleep 2; done
g 'test -e /proc/sys/fs/binfmt_misc/rosetta' && ok "Rosetta is registered with binfmt_misc" || bad "no binfmt entry: $(g 'systemctl status fluxvm-rosetta --no-pager | tail -5; mount | grep rosetta')"
[[ "$(g 'systemctl is-active fluxvm-rosettad')" == active ]] && ok "rosettad (the translation cache) is running" || bad "rosettad: $(g 'systemctl status fluxvm-rosettad --no-pager | tail -8; ls /mnt/rosetta')"
g 'dpkg --add-architecture amd64 && apt-get update -qq >/dev/null && cd /root && rm -rf x && apt-get download -qq busybox-static:amd64 >/dev/null && dpkg-deb -x busybox-static_*amd64.deb x' || bad "could not fetch an x86-64 program"
[[ "$(g '/root/x/usr/bin/busybox uname -m')" == x86_64 ]] && ok "an x86-64 program runs (uname -m says x86_64)" || bad "x86-64 program did not run"

# virtio-flux shared memory.
g 'DEBIAN_FRONTEND=noninteractive apt-get install -y -qq build-essential linux-headers-$(uname -r) >/dev/null' || bad "could not install the kernel headers"
scp "${SSHO[@]}" -q -r guest/virtio-flux "root@$IP:/root/virtio-flux" || bad "scp"
g 'cd /root/virtio-flux && make >/tmp/make.log 2>&1 && cc -O2 -Wall -Wextra fluxvm_virtioctl.c -o fluxvm-virtioctl' || bad "build: $(g 'tail -20 /tmp/make.log')"
ok "guest driver and tool build on $(g uname -r)"
load() { g 'cd /root/virtio-flux && (lsmod | grep -q "^virtio_flux" || insmod virtio_flux.ko) && sleep 1 && test -c /dev/fluxvm && test -c /dev/fluxvm-shm'; }
load && ok "driver bound: /dev/fluxvm and /dev/fluxvm-shm" || bad "no devices: $(g 'dmesg | grep -i -E "fluxvm|virtio" | tail -8')"
vctl() { g "/root/virtio-flux/fluxvm-virtioctl $*"; }
OUT="$(vctl shm-test)" && ok "$OUT" || bad "shm-test: $OUT"
OUT="$(vctl shm-test 4186112)" && ok "largest range: $OUT" || bad "shm-test (largest): $OUT"
vctl ping | grep -q '"ok":true' && vctl bulk-test 65536 90 >/dev/null && ok "ping and the bulk queue still work" || bad "ping/bulk: $(vctl ping)"
ST="$(cli vz custom-virtio "$V")"; [[ "$ST" == *'"shared_memory_bytes": 4194304'* || "$ST" == *'"shared_memory_bytes":4194304'* ]] && ok "host status reports 4 MiB of shared memory" || bad "status: $ST"
cli vz custom-virtio "$V" --reset >/dev/null || bad "reset"; sleep 5
OUT="$(vctl shm-test)" && ok "after a device reset: $OUT" || bad "shm after reset: $OUT"

curl -fsS -m 180 -X POST "$B/$V/snapshot" -H 'content-type: application/json' -d '{"tag":"s1"}' >"$T/snap.out" || bad "snapshot: $(curl -sS -m 180 -X POST "$B/$V/snapshot" -H 'content-type: application/json' -d '{"tag":"s2"}')"
ok "memory snapshot of a guest with the shared region"
cli stop "$V" >/dev/null || bad "stop"
R="$(curl -sS -m 180 -X POST "$B/$V/restore" -H 'content-type: application/json' -d '{"tag":"s1"}')"
if [[ "$R" == *"session is locked"* ]]; then
  echo "SKIP snapshot restore: this Mac's session is locked"
  cli start "$V" >/dev/null || bad "start"; wait_ssh "$V" || bad "no SSH after start"; load || bad "driver after start"
else
  wait_ssh "$V" || bad "no SSH after restore: $(echo "$R" | cut -c1-300)"
  OUT="$(vctl shm-test)" && ok "after a snapshot restore: $OUT" || bad "shm after restore: $OUT"
fi

# A root disk grown under asif_overlay.
BEFORE="$(g 'blockdev --getsize64 /dev/vda')"
cli stop "$V" >/dev/null || bad "stop"
cli disk resize "$V" root --size-gib 10 >/dev/null || bad "resize"
cli start "$V" >/dev/null || bad "start"; wait_ssh "$V" || bad "no SSH after the resize"
AFTER="$(g 'blockdev --getsize64 /dev/vda')"
[[ "$AFTER" == "$((10 << 30))" ]] && ok "the guest sees the grown disk under asif_overlay ($BEFORE -> $AFTER bytes)" || bad "disk is $AFTER (was $BEFORE)"
cli delete "$V" >/dev/null || bad "delete"

# Secure Boot from the CLI flag.
spec sb
V="$(cli create --spec "$T/sb.json" --secure-boot | jget 'd["id"]')" || bad "create --secure-boot"
wait_ssh "$V" || bad "no SSH with Secure Boot"
SB="$(g 'od -An -t u1 /sys/firmware/efi/efivars/SecureBoot-* | awk "{print \$NF}"')"
[[ "$SB" == 1 ]] && ok "create --secure-boot: the guest firmware reports SecureBoot=1" || bad "SecureBoot=$SB"
echo "     $(cli vz secure-boot "$V" | tr -d '\n ' | cut -c1-200)"
cli delete "$V" >/dev/null || bad "delete"
echo "vz mac features: PASS"
