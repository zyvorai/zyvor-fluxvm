#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Boot test for a guest image built by scripts/build-guest-image.sh: boot it under QEMU/KVM with a NoCloud seed that carries
# the agent token, then talk to the agent over vsock the way the daemon does: `ping`, an `exec`, and a request with a wrong
# token that must be refused. Passes only if all three behave. Nothing touches a running FluxVM daemon: the VM is private to
# this script and is removed when it exits.
#
#   scripts/test-guest-image-boot.sh IMAGE.raw [--bios] [--timeout SECS] [--expect SUBSTRING]
#
#   --bios         boot with SeaBIOS instead of UEFI (OVMF)
#   --timeout N    seconds to wait for the agent to answer (default 240)
#   --expect S     the guest's /etc/os-release must contain S (for example "Ubuntu" or "Fedora")
#   KEEP=1         keep the temporary directory (overlay disk and console log) for inspection
#
# Needs Linux on x86_64 with KVM and /dev/vhost-vsock (`sudo modprobe vhost_vsock`), qemu-system-x86_64, qemu-img,
# cloud-localds (cloud-image-utils), python3 and, for UEFI, OVMF. aarch64 images need an arm64 host and are not covered here.
set -euo pipefail

IMG="${1:-}"; shift || true
UEFI=1; TIMEOUT=240; EXPECT=""
while [ $# -gt 0 ]; do
  case "$1" in
    --bios) UEFI=0 ;;
    --timeout) TIMEOUT="${2:?--timeout needs a value}"; shift ;;
    --expect) EXPECT="${2:?--expect needs a value}"; shift ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
  shift
done
[ -f "$IMG" ] || { echo "usage: $0 IMAGE.raw [--bios] [--timeout SECS] [--expect SUBSTRING]" >&2; exit 2; }
[ "$(uname -s)" = Linux ] && [ "$(uname -m)" = x86_64 ] || { echo "needs Linux on x86_64 (KVM)" >&2; exit 2; }
for t in qemu-system-x86_64 qemu-img cloud-localds python3; do
  command -v "$t" >/dev/null || { echo "missing tool: $t" >&2; exit 2; }
done
[ -w /dev/kvm ] || { echo "/dev/kvm is not writable by this user" >&2; exit 2; }
[ -w /dev/vhost-vsock ] || { echo "/dev/vhost-vsock is not writable (sudo modprobe vhost_vsock; add yourself to kvm)" >&2; exit 2; }

CODE=""; VARS_SRC=""
if [ "$UEFI" = 1 ]; then
  for d in /usr/share/OVMF /usr/share/edk2/ovmf /usr/share/qemu; do
    [ -f "$d/OVMF_CODE_4M.fd" ] && { CODE="$d/OVMF_CODE_4M.fd"; VARS_SRC="$d/OVMF_VARS_4M.fd"; break; }
    [ -f "$d/OVMF_CODE.fd" ] && { CODE="$d/OVMF_CODE.fd"; VARS_SRC="$d/OVMF_VARS.fd"; break; }
  done
  [ -n "$CODE" ] && [ -f "$VARS_SRC" ] || { echo "UEFI firmware (OVMF) not found; use --bios" >&2; exit 2; }
fi

T="$(mktemp -d "${TMPDIR:-/tmp}/fluxvm-bootimg.XXXXXX")"
QPID=""
cleanup() {
  [ -n "$QPID" ] && kill "$QPID" 2>/dev/null || true
  sleep 1; [ -n "$QPID" ] && kill -9 "$QPID" 2>/dev/null || true
  if [ "${KEEP:-0}" = 1 ]; then echo "kept $T (overlay.qcow2, console.log)"; else rm -rf "$T"; fi
}
trap cleanup EXIT

TOKEN="$(python3 -c 'import secrets;print(secrets.token_hex(16))')"
cat > "$T/user-data" <<EOF
#cloud-config
write_files:
  - path: /etc/fluxvm-guest-agent.token
    permissions: '0600'
    content: "${TOKEN}"
EOF
printf 'instance-id: boot-test-%s\nlocal-hostname: bootimg\n' "$$" > "$T/meta-data"
cloud-localds "$T/seed.img" "$T/user-data" "$T/meta-data"
qemu-img create -q -f qcow2 -F raw -b "$(readlink -f "$IMG")" "$T/overlay.qcow2"

CID=$(( 4000 + RANDOM % 20000 ))
ARGS=(-machine "q35,accel=kvm" -cpu host -m 1536 -smp 2 -display none -serial "file:$T/console.log"
      -drive "file=$T/overlay.qcow2,if=virtio,format=qcow2"
      -drive "file=$T/seed.img,if=virtio,format=raw,readonly=on"
      -nic "user,model=virtio-net-pci"
      -device "vhost-vsock-pci,guest-cid=$CID"
      -pidfile "$T/qemu.pid" -daemonize)
if [ "$UEFI" = 1 ]; then
  cp "$VARS_SRC" "$T/vars.fd"
  ARGS+=(-drive "if=pflash,format=raw,readonly=on,file=$CODE" -drive "if=pflash,format=raw,file=$T/vars.fd")
fi
echo "==> booting $(basename "$IMG") (cid $CID, $([ "$UEFI" = 1 ] && echo UEFI || echo BIOS))"
qemu-system-x86_64 "${ARGS[@]}"
QPID="$(cat "$T/qemu.pid")"

set +e
python3 - "$CID" "$TOKEN" "$TIMEOUT" "$EXPECT" <<'PY'
import json, socket, sys, time

cid, token, timeout, expect = int(sys.argv[1]), sys.argv[2], float(sys.argv[3]), sys.argv[4]
PORT = 17777

def call(req, wait=15):
    s = socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM)
    s.settimeout(wait)
    s.connect((cid, PORT))
    s.sendall((json.dumps(req) + "\n").encode())
    buf = b""
    while not buf.endswith(b"\n"):
        chunk = s.recv(65536)
        if not chunk:
            break
        buf += chunk
    s.close()
    return json.loads(buf.decode() or "{}")

start = time.time()
pong = None
while time.time() - start < timeout:
    try:
        pong = call({"token": token, "op": "ping"}, wait=4)
        if pong:
            break
    except (OSError, ValueError):
        pass
    time.sleep(2)
if not pong:
    print(f"FAIL: the agent did not answer a ping within {int(timeout)}s")
    sys.exit(1)
took = time.time() - start
print(f"ok   ping answered after {took:.0f}s: {json.dumps(pong)[:120]}")
if "error" in pong and pong.get("type") == "error":
    print("FAIL: ping returned an error")
    sys.exit(1)

r = call({"token": token, "op": "exec", "command": "cat /etc/os-release; uname -m", "timeout_seconds": 30}, wait=40)
out = json.dumps(r)
pretty = next((l.split("=", 1)[1].strip().strip('"') for l in str(r.get("stdout", "")).splitlines() if l.startswith("PRETTY_NAME=")), "?")
if r.get("type") == "error" or "PRETTY_NAME" not in str(r.get("stdout", "")):
    print("FAIL: exec did not run: " + out[:200])
    sys.exit(1)
print(f"ok   exec ran in the guest: {pretty}; arch {str(r.get('stdout','')).strip().splitlines()[-1]}")
if expect and expect.lower() not in str(r.get("stdout", "")).lower():
    print(f"FAIL: /etc/os-release does not contain {expect!r}")
    sys.exit(1)

bad = call({"token": "wrong-" + token, "op": "ping"}, wait=10)
if "unauthorized" not in json.dumps(bad).lower():
    print("FAIL: a wrong token was not refused: " + json.dumps(bad)[:160])
    sys.exit(1)
print("ok   a wrong token is refused")
PY
rc=$?
set -e
if [ "$rc" != 0 ]; then
  echo "--- last of the guest console:"
  tail -n 25 "$T/console.log" 2>/dev/null | cut -c1-160 || true
  echo "FAIL $(basename "$IMG")"
  exit 1
fi
echo "PASS $(basename "$IMG")"
