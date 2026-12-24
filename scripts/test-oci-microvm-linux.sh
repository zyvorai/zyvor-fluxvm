#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Live test of "one microVM per container image" on Linux: a real registry pull, a real builder VM and real
# guest boots on KVM. Run as root on x86_64 with QEMU, e2fsprogs and /dev/kvm.
#
#   scripts/test-oci-microvm-linux.sh FLUXCTL BOOT_DIR
#
# BOOT_DIR holds oci-kernel and oci-initrd from scripts/build-oci-boot.sh. There is no SKIP: a missing
# prerequisite is a failure.
set -euo pipefail

FLUXCTL="$(readlink -f "${1:?usage: $0 FLUXCTL BOOT_DIR}")"
BOOT="$(readlink -f "${2:?usage: $0 FLUXCTL BOOT_DIR}")"
IMAGE="${IMAGE:-alpine:3.22}"
[ "$(id -u)" = 0 ] || { echo "run as root" >&2; exit 1; }
modprobe vhost_vsock
ls -l /dev/kvm /dev/vhost-vsock

work="$(mktemp -d /var/tmp/fxoci.XXXXXX)"
export FLUXVM_STATE_DIR="$work/state"
mkdir -p "$FLUXVM_STATE_DIR/oci/boot"
cp "$BOOT"/oci-kernel* "$BOOT"/oci-initrd* "$FLUXVM_STATE_DIR/oci/boot/"
printf 'state_dir = "%s"\nrun_dir = "%s"\n' "$FLUXVM_STATE_DIR" "$work/run" >"$work/config.toml"
export FLUXVM_CONFIG="$work/config.toml"

cleanup() {
  rc=$?
  if [ "$rc" != 0 ]; then
    for f in "$work"/state/instances/*/console.log "$work"/state/oci/build/*/serial.log; do
      [ -f "$f" ] && { echo "--- $f"; tail -n 60 "$f"; }
    done
  fi
  [ -z "${bg:-}" ] || kill "$bg" 2>/dev/null || true
  pkill -f "$work/state/instances" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

fail() { echo "FAIL: $*" >&2; exit 1; }
pass() { echo "PASS: $*"; }
# run NAME ARGS... -> $out (the container's stdout), $err, $rc
run() {
  local name="$1"; shift
  set +e
  timeout 900 "$FLUXCTL" sandbox run "$IMAGE" --name "$name" "$@" >"$work/$name.out" 2>"$work/$name.err"
  rc=$?
  set -e
  out="$(tr -d '\r' <"$work/$name.out")"
  err="$(tr -d '\r' <"$work/$name.err")"
  printf '=== %s (exit %s)\n--- stdout\n%s\n--- stderr\n%s\n' "$name" "$rc" "$out" "$err"
}
value() { sed -n "s/^$1=//p" <<<"$out" | head -n1; }

host_kernel="$(uname -r)"
host_boot_id="$(cat /proc/sys/kernel/random/boot_id)"

# 1. Boot the image: its own exit code, its own userland, its own kernel. No --runtime: an untrusted image
#    must land in a microVM by itself.
# shellcheck disable=SC2016
run boot --rm -- sh -c 'echo kernel=$(uname -r); echo boot_id=$(cat /proc/sys/kernel/random/boot_id); . /etc/os-release; echo os=$ID; echo nics=$(ls /sys/class/net | tr "\n" " "); echo uid=$(id -u); touch /etc/x 2>/dev/null && echo root=writable || echo root=readonly; exit 7'
[ "$rc" = 7 ] || fail "expected exit code 7, got $rc"
grep -q 'runtime: vm' <<<"$err" || fail "the default for an untrusted image was not a microVM"
[ "$(value os)" = alpine ] || fail "not the image's userland"
guest_kernel="$(value kernel)"
[ -n "$guest_kernel" ] && [ "$guest_kernel" != "$host_kernel" ] || fail "guest kernel '$guest_kernel' vs host '$host_kernel'"
[ -n "$(value boot_id)" ] && [ "$(value boot_id)" != "$host_boot_id" ] || fail "same boot_id as the host"
[ "$(value nics | xargs)" = lo ] || fail "expected only loopback, got '$(value nics)'"
[ "$(value root)" = readonly ] || fail "the image root was writable"
pass "exit code 7; guest kernel $guest_kernel, host $host_kernel; own boot_id; only lo; read-only root"

# 2. Writes stay in the sandbox: the cached image is not changed.
run writer --rm --writable-root -u 0 --runtime vm -- sh -c 'echo mark >/etc/mark; cat /etc/mark'
[ "$rc" = 0 ] && grep -qx mark <<<"$out" || fail "writable root"
run reader --rm --runtime vm -- sh -c 'test ! -e /etc/mark && echo clean'
[ "$rc" = 0 ] && grep -qx clean <<<"$out" || fail "a write leaked into the next sandbox"
pass "a write in one sandbox is not seen by the next"

# 3. Logs and exit code stay readable after the run; exec and file access go over vsock to a running one.
run kept --runtime vm -- sh -c 'echo from-the-guest; exit 3'
[ "$rc" = 3 ] || fail "expected exit code 3, got $rc"
id="$(sed -n 's/^sandbox \([0-9a-f-]*\) started.*/\1/p' <<<"$err")"
logs="$("$FLUXCTL" sandbox logs "$id")"
echo "$logs" | head -c 3000; echo
grep -q '"exit_code": *3' <<<"$logs" || fail "sandbox logs has no exit code"
grep -q 'from-the-guest' <<<"$logs" || fail "sandbox logs has no output"
"$FLUXCTL" delete "$id" >/dev/null
pass "sandbox logs returns the output and exit code after the VM stopped"

"$FLUXCTL" sandbox run "$IMAGE" --runtime vm --name live -- sleep 120 >"$work/live.out" 2>"$work/live.err" &
bg=$!
for _ in $(seq 1 120); do
  id="$(sed -n 's/^sandbox \([0-9a-f-]*\) started.*/\1/p' "$work/live.err")"
  [ -n "$id" ] && break
  sleep 1
done
[ -n "${id:-}" ] || { cat "$work/live.err"; fail "the long-running sandbox did not start"; }
exec_out="$("$FLUXCTL" exec "$id" -- uname -r)"
echo "$exec_out"
grep -qF "$guest_kernel" <<<"$exec_out" || fail "exec did not run in the guest"
pass "exec reaches the running microVM over vsock"
kill "$bg"; wait "$bg" 2>/dev/null || true; bg=
"$FLUXCTL" delete "$id" >/dev/null

# 4. What is not implemented is refused.
run ports --rm -p 8080:80 -- true
[ "$rc" != 0 ] && grep -q 'does not have published ports' <<<"$err" || fail "ports were not refused"
pass "published ports are refused"

[ "$(find "$work/state/oci/rootfs" -name '*.ext4' | wc -l)" = 1 ] || fail "expected one cached rootfs"
pass "one rootfs built and reused"
