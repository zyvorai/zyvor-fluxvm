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
# prerequisite is a failure. The allow-list checks reach example.com, so the host needs the internet.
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
  [ -z "${daemon:-}" ] || kill "$daemon" 2>/dev/null || true
  [ "$rc" = 0 ] || tail -n 80 "$work/daemon.log" 2>/dev/null || true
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

# 6. Without allow_hosts there is no way out: no relay, no proxy settings.
# shellcheck disable=SC2016
run closed --rm --runtime vm -- sh -c 'echo proxies=$(env | grep -ci _proxy); wget -q -T 5 -O - http://example.com >/dev/null 2>&1 && echo wget=reached || echo wget=failed; nc -w 5 127.0.0.1 3128 </dev/null && echo relay=open || echo relay=closed'
[ "$rc" = 0 ] || fail "the closed sandbox did not run"
[ "$(value proxies)" = 0 ] && [ "$(value wget)" = failed ] && [ "$(value relay)" = closed ] || fail "a sandbox that asked for nothing has a way out"
pass "without --allow-host: no proxy, no relay, nothing reachable"

# 7. With allow_hosts: still no network card; the listed names through the proxy, and nothing else by any route.
# shellcheck disable=SC2016
cat >"$work/egress.sh" <<'GUEST'
connect() { (printf 'CONNECT %s HTTP/1.1\r\n\r\n' "$1"; sleep 3) | timeout 20 nc 127.0.0.1 3128 | head -n1 | cut -d' ' -f2; }
echo nics=$(ls /sys/class/net | tr "\n" " ")
echo routes=$(tail -n +2 /proc/net/route | wc -l)
wget -q -T 30 -O - http://example.com | grep -qi 'example domain' && echo http=served || echo http=failed
wget -T 30 -O /dev/null http://www.iana.org 2>&1 | grep -q '403 Forbidden' && echo unlisted=403 || echo unlisted=other
echo tunnel=$(connect example.com:443)
echo tunnel_unlisted=$(connect www.iana.org:443)
echo tunnel_port=$(connect example.com:22)
echo loopback_name=$(connect localhost:80)
echo metadata=$(connect 169.254.169.254:80)
nslookup example.com >/dev/null 2>&1 && echo dns=resolved || echo dns=none
nc -w 5 1.1.1.1 80 </dev/null >/dev/null 2>&1 && echo direct=reached || echo direct=failed
unset http_proxy https_proxy HTTP_PROXY HTTPS_PROXY
wget -q -T 5 -O /dev/null http://example.com 2>/dev/null && echo noproxy=reached || echo noproxy=failed
GUEST
run allowed --rm --runtime vm --allow-host example.com --allow-host localhost -- sh -c "$(cat "$work/egress.sh")"
[ "$rc" = 0 ] || fail "the allow-list sandbox did not run"
grep -q 'runtime: vm' <<<"$err" || fail "not a microVM"
[ "$(value nics | xargs)" = lo ] || fail "expected only loopback, got '$(value nics)'"
for want in routes=0 http=served unlisted=403 tunnel=200 tunnel_unlisted=403 tunnel_port=403 loopback_name=403 \
  metadata=403 dns=none direct=failed noproxy=failed; do
  grep -qx "$want" <<<"$out" || fail "expected $want"
done
pass "allow-list: listed name served over HTTP and CONNECT; other names, ports, private addresses and direct routes refused"

# 8. A host vsock port can be dialled by any guest: only the sandbox it belongs to is served.
cat >"$work/vsock.py" <<'GUEST'
import socket
connected = answered = 0
for port in range(0x10000000 + 3, 0x10000000 + 40):
    s = socket.socket(socket.AF_VSOCK, socket.SOCK_STREAM)
    s.settimeout(10)
    try:
        s.connect((2, port))
        connected += 1
        s.sendall(b"CONNECT example.com:443 HTTP/1.1\r\n\r\n")
        answered += s.recv(64).startswith(b"HTTP/1.1 200")
    except OSError:
        pass
    finally:
        s.close()
print(f"connected={connected} answered={answered}")
GUEST
PY_IMAGE=python:3.12-alpine
"$FLUXCTL" sandbox run "$PY_IMAGE" --runtime vm --name owner --allow-host example.com -- sleep 600 >"$work/owner.out" 2>"$work/owner.err" &
bg=$!
id=
for _ in $(seq 1 900); do
  id="$(sed -n 's/^sandbox \([0-9a-f-]*\) started.*/\1/p' "$work/owner.err")"
  [ -n "$id" ] && break
  kill -0 "$bg" 2>/dev/null || break
  sleep 1
done
[ -n "$id" ] || { cat "$work/owner.err"; fail "the allow-list sandbox did not start"; }
own="$("$FLUXCTL" exec "$id" -- python3 -c "$(cat "$work/vsock.py")")"
echo "owner: $own"
grep -q 'connected=1 answered=1' <<<"$own" || fail "the owner should reach exactly its own port"
IMAGE="$PY_IMAGE" run intruder --rm --runtime vm -- python3 -c "$(cat "$work/vsock.py")"
[ "$rc" = 0 ] && grep -qx 'connected=1 answered=0' <<<"$out" || fail "another guest was served by the owner's proxy (or never reached it)"
pass "another microVM can dial the port but is not served"
kill "$bg"; wait "$bg" 2>/dev/null || true; bg=
"$FLUXCTL" delete "$id" >/dev/null

# 9. Under the daemon: the proxy follows stop, start, a daemon restart and delete.
modprobe vsock_diag
API=http://127.0.0.1:7792
printf 'listen = "127.0.0.1:7792"\n' >>"$work/config.toml"
start_daemon() {
  "$FLUXCTL" serve >>"$work/daemon.log" 2>&1 &
  daemon=$!
  for _ in $(seq 100); do curl -fsS -m 2 "$API/v1/sandboxes" >/dev/null 2>&1 && return 0; sleep 0.2; done
  fail "the daemon did not start"
}
api() { curl -sS -m 900 -H 'content-type: application/json' "$@"; }
# ports N WHAT: N egress ports listen on the host's vsock (closing one takes a moment).
ports() {
  local n=
  for _ in $(seq 50); do
    n="$(ss -lnH --vsock | grep -c ':26843[0-9]*' || true)"
    [ "$n" = "$1" ] && return 0
    sleep 0.1
  done
  fail "$2: $(ss -lnH --vsock)"
}
fetch() { # id: the HTTP status of a listed and of an unlisted name, asked from inside
  api -X POST "$API/v1/sandboxes/$1/process" --data-binary @- <<'JSON' | jq -r '.stdout // .error // .'
{"process":{"argv":["sh","-c","wget -q -T 30 -O - http://example.com | grep -qi 'example domain' && echo listed=served; wget -T 30 -O /dev/null http://www.iana.org 2>&1 | grep -q '403 Forbidden' && echo unlisted=403"]},"timeout_seconds":90}
JSON
}
enforced() { # id what
  local got=
  for _ in $(seq 90); do
    got="$(fetch "$1")"
    [ "$(xargs <<<"$got")" = "listed=served unlisted=403" ] && { pass "allow-list enforced $2"; return 0; }
    sleep 1
  done
  fail "allow-list $2: $got"
}
ports 0 "an egress port is still open"
start_daemon
created="$(api -X POST "$API/v1/sandboxes" --data-binary \
  '{"runtime":"vm","allow_hosts":["example.com"],"oci":{"image":"alpine:3.22","command":["sleep","900"]}}')"
id="$(jq -re .id <<<"$created")" || fail "create: $created"
enforced "$id" "for a sandbox created by the daemon"
ports 1 "expected one egress port"
api -X POST "$API/v1/vms/$id/stop" >/dev/null
ports 0 "the port stayed open after stop"
api -X POST "$API/v1/vms/$id/start" >/dev/null
enforced "$id" "after stop and start"
kill "$daemon"; wait "$daemon" 2>/dev/null || true
ports 0 "a port outlived the daemon"
start_daemon
enforced "$id" "after a daemon restart, for the VM that kept running"
api -X DELETE "$API/v1/vms/$id" >/dev/null
ports 0 "the port stayed open after delete"
pass "stop and delete close the sandbox's port"
kill "$daemon"; wait "$daemon" 2>/dev/null || true; daemon=
