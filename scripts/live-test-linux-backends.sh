#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
# Live test of the Linux VM backends (qemu, cloud-hypervisor, firecracker) against a RUNNING FluxVM daemon, modeled on
# scripts/macos-live-test.sh. For each backend it creates one machine, then start/stop, pause/resume, snapshot/restore, and
# deletes it, printing PASS or FAIL per check. A backend the daemon reports unavailable (firecracker without a guest kernel),
# or that has no image, is SKIPPED with the reason, not failed. The daemon does not probe the qemu and cloud-hypervisor
# binaries; a host without one answers the create with "spawning <binary>: No such file or directory", which is SKIPPED too.
#
#   scripts/live-test-linux-backends.sh [--check] [--only qemu,cloud-hypervisor,firecracker]
#
# Safety: every machine this script makes is named nc-<backend>-<pid>, and it only ever acts on the ids it created itself,
# checking the name prefix before each change. It never lists-and-deletes, so other machines (for example a demo host's
# `fresh-1`) are never touched. It does not start a daemon and downloads nothing. `--check` only reads the capabilities.
#
# Environment:
#   FLUXVM_URL        daemon address (default http://127.0.0.1:7788)
#   FLUXVM_TOKEN      bearer token, if the daemon requires one
#   NC_QEMU_IMAGE     disk image for qemu (and cloud-hypervisor unless NC_CH_IMAGE is set); a built-in image name also works
#   NC_CH_IMAGE       disk image for cloud-hypervisor; NC_CH_KERNEL optionally passes a kernel/firmware (hypervisor-fw) in `kernel`
#   NC_FC_IMAGE       whole-disk ext4 raw rootfs for firecracker (no partition table; see docs/operations.md)
#   NC_FC_KERNEL      guest kernel passed as `kernel`; default is the daemon's firecracker_kernel
#                     (`sudo fluxctl kernel fetch` installs a pinned one; this script never fetches it)
#   NC_WAIT           seconds to wait for a state change (default 90)
#   NC_CURL           curl command (tests substitute a stub)
# Exit status: 0 when nothing failed (skips allowed), 1 on any FAIL.
# shellcheck disable=SC2015
set -uo pipefail

URL="${FLUXVM_URL:-http://127.0.0.1:7788}"; WAIT="${NC_WAIT:-90}"; CURL="${NC_CURL:-curl}"
ONLY="qemu,cloud-hypervisor,firecracker"; CHECK=false
while [[ $# -gt 0 ]]; do
  case "$1" in
    --check) CHECK=true; shift ;;
    --only) ONLY="${2:?--only needs a list}"; shift 2 ;;
    -h|--help) sed -n '2,24p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

PASS=0; FAILS=0; SKIPS=0; CREATED=()   # CREATED: "id name" pairs this run made
pass() { echo "PASS $*"; PASS=$((PASS+1)); }
fail() { echo "FAIL $*"; FAILS=$((FAILS+1)); }
skip() { echo "SKIP $*"; SKIPS=$((SKIPS+1)); }

AUTH=(); [[ -n "${FLUXVM_TOKEN:-}" ]] && AUTH=(-H "Authorization: Bearer ${FLUXVM_TOKEN}")
# api METHOD PATH [BODY]: prints the response body; returns non-zero on a non-2xx answer.
api() {
  local m="$1" p="$2" b="${3:-}" out code
  if [[ -n "$b" ]]; then out="$($CURL -sS -w '\n%{http_code}' -X "$m" "${AUTH[@]+"${AUTH[@]}"}" -H 'Content-Type: application/json' -d "$b" "$URL$p" 2>&1)"
  else out="$($CURL -sS -w '\n%{http_code}' -X "$m" "${AUTH[@]+"${AUTH[@]}"}" "$URL$p" 2>&1)"; fi
  code="${out##*$'\n'}"; printf '%s' "${out%$'\n'*}"
  [[ "$code" =~ ^2[0-9][0-9]$ ]]
}
jq_() { python3 -c "import sys,json
try: d=json.load(sys.stdin)
except Exception: sys.exit(0)
$1"; }

# Every change goes through guard: the id must be one this run created and its name must start with nc-.
is_ours() { local e; for e in "${CREATED[@]+"${CREATED[@]}"}"; do [[ "${e%% *}" == "$1" && "${e#* }" == nc-* ]] && return 0; done; return 1; }
vm() { # vm ID ACTION [BODY]: POST /v1/vms/ID/ACTION, only on our own nc- machines
  is_ours "$1" || { echo "refusing to touch $1: not an nc- machine created by this run" >&2; return 99; }
  api POST "/v1/vms/$1/$2" "${3:-}"
}
status_of() { api GET "/v1/vms/$1" | jq_ "print(d.get('status') or '')"; }
wait_status() { local i; for ((i=0;i<WAIT;i+=2)); do [[ "$(status_of "$1")" == "$2" ]] && return 0; sleep 2; done; return 1; }

cleanup() {
  local e id name
  for e in "${CREATED[@]+"${CREATED[@]}"}"; do
    id="${e%% *}"; name="${e#* }"
    [[ "$name" == nc-* ]] || continue
    api POST "/v1/vms/$id/stop" >/dev/null 2>&1 || true
    api DELETE "/v1/vms/$id" >/dev/null 2>&1 || true
  done
}
trap cleanup EXIT

CAPS="$(api GET /v1/runtime/capabilities)" || { echo "FAIL cannot reach the daemon at $URL (GET /v1/runtime/capabilities): $CAPS"; exit 1; }
# The daemon lists a backend under `backends` only when it gates it (today firecracker and flux-vm, which need a guest
# kernel). qemu and cloud-hypervisor have no such gate, so they are absent there; they are still offered by the daemon
# when it describes their snapshot or migration support, so that counts as available.
available() { jq_ "
for b in d.get('backends',[]):
    if b.get('backend')=='$1':
        print('yes' if b.get('available') else 'no: '+str(b.get('reason') or 'unavailable')); break
else:
    offered=[e.get('backend') for k in ('snapshot','migration') for e in d.get(k,[])]
    print('yes' if '$1' in offered else 'no: not reported by the daemon')" <<<"$CAPS"; }

run_backend() { # run_backend BACKEND IMAGE [KERNEL]
  local be="$1" img="$2" kernel="${3:-}" name id body st
  name="nc-${be}-$$"
  body="{\"name\":\"$name\",\"backend\":\"$be\",\"image\":\"$img\",\"vcpus\":1,\"memory_mib\":512,\"network\":{\"mode\":\"none\"},\"ttl_seconds\":1800"
  [[ -n "$kernel" ]] && body+=",\"kernel\":\"$kernel\""
  body+="}"
  local resp
  if ! resp="$(api POST /v1/vms "$body")"; then
    # The daemon does not probe the qemu and cloud-hypervisor binaries, so a host without one answers the create with
    # "spawning <binary>: No such file or directory". That is a backend this host lacks, not a failed check. Anything else
    # (a missing image included) stays a FAIL.
    if [[ "$resp" =~ spawning\ [^:]+:\ No\ such\ file\ or\ directory ]]; then
      skip "$be: its binary is not installed on this host ($resp)"
    else
      fail "$be: create: $resp"
    fi
    return
  fi
  id="$(jq_ "print(d.get('id',''))" <<<"$resp")"
  [[ -n "$id" ]] || { fail "$be: create returned no id: $resp"; return; }
  CREATED+=("$id $name")
  wait_status "$id" running && pass "$be: create -> running" || { fail "$be: create -> running (status '$(status_of "$id")')"; return; }

  local r
  r="$(vm "$id" stop)" && wait_status "$id" stopped && pass "$be: stop" || fail "$be: stop: ${r:-status $(status_of "$id")}"
  r="$(vm "$id" start)" && wait_status "$id" running && pass "$be: start" || { fail "$be: start: ${r:-status $(status_of "$id")}"; return; }
  r="$(vm "$id" pause)" && wait_status "$id" paused && pass "$be: pause" || fail "$be: pause: ${r:-status $(status_of "$id")}"
  r="$(vm "$id" resume)" && wait_status "$id" running && pass "$be: resume" || { fail "$be: resume: ${r:-status $(status_of "$id")}"; return; }
  r="$(vm "$id" snapshot '{"tag":"nc-s1"}')" && pass "$be: snapshot" || { fail "$be: snapshot: $r"; return; }
  [[ "$(api GET "/v1/vms/$id/snapshots")" == *nc-s1* ]] && pass "$be: snapshot is listed" || fail "$be: snapshot is not listed"
  r="$(vm "$id" stop)"; wait_status "$id" stopped >/dev/null
  r="$(vm "$id" restore '{"tag":"nc-s1"}')" && pass "$be: restore accepted" || { fail "$be: restore: $r"; return; }
  st="$(status_of "$id")"
  { [[ "$st" == running ]] || wait_status "$id" running; } && pass "$be: running after restore" || fail "$be: not running after restore (status '$(status_of "$id")')"
  # Delete: stop, delete, and confirm the machine is gone.
  vm "$id" stop >/dev/null; wait_status "$id" stopped >/dev/null
  if api DELETE "/v1/vms/$id" >/dev/null; then
    [[ -z "$(status_of "$id")" ]] && pass "$be: delete" || fail "$be: delete (machine still present)"
    CREATED=("${CREATED[@]/$id $name}")
  else fail "$be: delete"; fi
}

for be in ${ONLY//,/ }; do
  avail="$(available "$be")"
  case "$be" in
    qemu) img="${NC_QEMU_IMAGE:-}"; kernel="" ;;
    cloud-hypervisor) img="${NC_CH_IMAGE:-${NC_QEMU_IMAGE:-}}"; kernel="${NC_CH_KERNEL:-}" ;;
    firecracker) img="${NC_FC_IMAGE:-}"; kernel="${NC_FC_KERNEL:-}" ;;
    *) echo "unknown backend: $be" >&2; exit 2 ;;
  esac
  # A kernel in the request (NC_FC_KERNEL) works even when the daemon has none configured.
  [[ "$be" == firecracker && -n "$kernel" && "$avail" == *kernel* ]] && avail=yes
  if [[ "$avail" != yes ]]; then
    skip "$be: ${avail#no: }"
    [[ "$be" == firecracker && "$avail" == *kernel* ]] && echo "     fix: sudo fluxctl kernel fetch, then restart FluxVM"
    continue
  fi
  [[ -n "$img" ]] || { skip "$be: no image (set $( [[ $be == firecracker ]] && echo NC_FC_IMAGE || echo NC_QEMU_IMAGE ))"; continue; }
  if $CHECK; then pass "$be: available (--check, nothing created)"; continue; fi
  run_backend "$be" "$img" "$kernel"
done

echo "---- $PASS passed, $FAILS failed, $SKIPS skipped"
[[ "$FAILS" -eq 0 ]] && echo "RESULT PASS" || echo "RESULT FAIL"
[[ "$FAILS" -eq 0 ]]
