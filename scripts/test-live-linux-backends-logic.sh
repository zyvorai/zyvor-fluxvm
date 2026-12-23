#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
# Offline check of scripts/live-test-linux-backends.sh: runs it against a stub `curl` that plays a daemon, so no VM, daemon,
# root or network is involved. It proves the script's logic, not any backend: it must PASS qemu, SKIP a backend the daemon
# reports unavailable (with the reason), and never send a request that names a machine it did not create (the stub's
# protected `fresh-1`).
set -euo pipefail
cd "$(dirname "$0")/.."
T="$(mktemp -d)"; trap 'rm -rf "$T"' EXIT
FRESH=11111111-1111-1111-1111-111111111111; NEW=22222222-2222-2222-2222-222222222222
cat > "$T/curl" <<STUB
#!/usr/bin/env bash
# stub daemon: args as the script passes them (-sS -w FMT -X METHOD ... URL)
m=GET; url=""
while [ \$# -gt 0 ]; do case "\$1" in -X) m="\$2"; shift 2;; -d|-w|-H) shift 2;; -*) shift;; *) url="\$1"; shift;; esac; done
p="\${url#http://stub}"; echo "\$m \$p" >> "$T/log"
S="$T/status"; reply() { printf '%s\n%s' "\$1" "\$2"; exit 0; }
case "\$m \$p" in
  "GET /v1/runtime/capabilities") reply "\$(cat "$T/caps")" 200;;
  "POST /v1/vms") if [ -f "$T/postfail" ]; then reply "\$(cat "$T/postfail")" 500; fi
                  echo running > "\$S"; : > "$T/snaps"; reply '{"id":"$NEW"}' 201;;
  "GET /v1/vms/$NEW") [ -f "\$S" ] && reply "{\"id\":\"$NEW\",\"status\":\"\$(cat "\$S")\"}" 200; reply '{}' 404;;
  "GET /v1/vms/$NEW/snapshots") reply "[\$(sed 's/.*/{"tag":"&"}/' "$T/snaps" | paste -sd, -)]" 200;;
  "POST /v1/vms/$NEW/stop") echo stopped > "\$S"; reply '{}' 200;;
  "POST /v1/vms/$NEW/start"|"POST /v1/vms/$NEW/resume"|"POST /v1/vms/$NEW/restore") echo running > "\$S"; reply '{}' 200;;
  "POST /v1/vms/$NEW/pause") echo paused > "\$S"; reply '{}' 200;;
  "POST /v1/vms/$NEW/snapshot") echo nc-s1 > "$T/snaps"; reply '{"ok":true}' 200;;
  "DELETE /v1/vms/$NEW") rm -f "\$S"; reply '{}' 200;;
  *) reply '{"error":"stub: unexpected request"}' 500;;
esac
STUB
chmod +x "$T/curl"
cat > "$T/caps" <<'CAPS'
{"backends":[{"backend":"qemu","available":true},{"backend":"cloud-hypervisor","available":false,"reason":"cloud-hypervisor not on PATH"},{"backend":"firecracker","available":false,"reason":"no guest kernel configured"}]}
CAPS
fail() { echo "FAIL: $*"; exit 1; }
OUT="$(NC_CURL="$T/curl" FLUXVM_URL=http://stub NC_WAIT=4 NC_QEMU_IMAGE=/x/disk.qcow2 NC_FC_IMAGE=/x/root.raw bash scripts/live-test-linux-backends.sh 2>&1)" || { echo "$OUT"; fail "script failed against the stub"; }
echo "$OUT"
grep -q '^PASS qemu: create -> running' <<<"$OUT" || fail "qemu create"
for c in stop start pause resume snapshot restore delete; do grep -q "^PASS qemu: $c" <<<"$OUT" || fail "qemu $c"; done
grep -q '^SKIP cloud-hypervisor: cloud-hypervisor not on PATH' <<<"$OUT" || fail "cloud-hypervisor not skipped with its reason"
grep -q '^SKIP firecracker: no guest kernel configured' <<<"$OUT" || fail "firecracker not skipped with its reason"
grep -q 'fluxctl kernel fetch' <<<"$OUT" || fail "no kernel fix hint"
if grep -q "$FRESH" "$T/log"; then fail "the script named a machine it did not create"; fi
if grep -E '^(POST|DELETE) ' "$T/log" | grep -v "$NEW" | grep -qv '^POST /v1/vms$'; then fail "a change request went to another machine"; fi
# The daemon's real shape: `backends` lists only the kernel-gated backends; qemu is offered under snapshot/migration and
# cloud-hypervisor is not reported at all. qemu must run, cloud-hypervisor must skip, firecracker must run once it is available.
cat > "$T/caps" <<'CAPS'
{"backends":[{"backend":"firecracker","available":true},{"backend":"flux-vm","available":true}],"snapshot":[{"backend":"qemu"},{"backend":"firecracker"}],"migration":[{"backend":"qemu"}]}
CAPS
rm -f "$T/status" "$T/log"
OUT2="$(NC_CURL="$T/curl" FLUXVM_URL=http://stub NC_WAIT=4 NC_QEMU_IMAGE=/x/disk.qcow2 NC_FC_IMAGE=/x/root.raw bash scripts/live-test-linux-backends.sh 2>&1)" || { echo "$OUT2"; fail "script failed against the real-shape stub"; }
grep -q '^PASS qemu: create -> running' <<<"$OUT2" || fail "qemu not run when absent from backends but offered under snapshot"
grep -q '^PASS firecracker: delete' <<<"$OUT2" || fail "firecracker not run when available"
grep -q '^SKIP cloud-hypervisor: not reported by the daemon' <<<"$OUT2" || fail "unreported cloud-hypervisor not skipped"
# A create the daemon refuses because the VMM binary is missing is a SKIP (the daemon does not probe qemu or cloud-hypervisor
# in capabilities); any other failed create, a missing image for one, is still a FAIL.
cat > "$T/caps" <<'CAPS'
{"backends":[],"snapshot":[{"backend":"qemu"},{"backend":"cloud-hypervisor"}],"migration":[]}
CAPS
rm -f "$T/status" "$T/log"
echo '{"error":"creating machine: spawning cloud-hypervisor: No such file or directory (os error 2)","code":"INTERNAL"}' > "$T/postfail"
OUT3="$(NC_CURL="$T/curl" FLUXVM_URL=http://stub NC_WAIT=4 NC_QEMU_IMAGE=/x/disk.qcow2 bash scripts/live-test-linux-backends.sh --only qemu,cloud-hypervisor 2>&1)" || { echo "$OUT3"; fail "a missing VMM binary made the script fail"; }
grep -q '^SKIP cloud-hypervisor: its binary is not installed on this host' <<<"$OUT3" || fail "missing binary not skipped"
if grep -q '^FAIL' <<<"$OUT3"; then fail "missing binary reported as FAIL"; fi
echo '{"error":"opening image /x/disk.qcow2: No such file or directory (os error 2)","code":"NOT_FOUND"}' > "$T/postfail"
if OUT4="$(NC_CURL="$T/curl" FLUXVM_URL=http://stub NC_WAIT=4 NC_QEMU_IMAGE=/x/disk.qcow2 bash scripts/live-test-linux-backends.sh --only qemu 2>&1)"; then echo "$OUT4"; fail "a missing image passed"; fi
grep -q '^FAIL qemu: create' <<<"$OUT4" || fail "missing image not reported as FAIL"
rm -f "$T/postfail" "$T/status" "$T/log"
# The guard rejects an id this run did not create, and a machine whose name lacks the nc- prefix.
bash -c 'source <(sed -n "/^is_ours()/p" scripts/live-test-linux-backends.sh); CREATED=("'"$FRESH"' fresh-1"); is_ours '"$FRESH"'' && fail "guard allowed a machine not named nc-"
bash -c 'source <(sed -n "/^is_ours()/p" scripts/live-test-linux-backends.sh); CREATED=(); is_ours '"$FRESH"'' && fail "guard allowed a foreign id"
echo "ok: live-test-linux-backends.sh logic (stub daemon; no real backend ran)"
