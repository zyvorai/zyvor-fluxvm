#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Verifier-complexity guard for the shipped TC, XDP and cgroup_skb objects. Linux root + bpftool.
#
# Why this exists: on Linux 7.0.0-31 the VM-edge program (fluxvm_tc.bpf.o) was
# rejected outright -- "processed 1000001 insns (limit 1000000)" -- because its
# pod-policy rule scan (a 64-iteration loop) inlined the whole rule match at every
# iteration and in both address-family paths. It was fixed by making the per-rule
# match a global BPF function (verified once) and removing the per-byte branches
# from the prefix compare. Verifier complexity is kernel- and compiler-dependent,
# so this loads each object and fails when it uses more than a budget of the
# 1,000,000-insn limit, catching a regression long before a kernel rejects it.
#
# The QEMU egress filter hit the same limit with clang 21, and the XDP service program went over the 512-byte
# stack, so both are loaded here too. For the XDP objects the stack of each call chain is also added up the way
# older kernels (5.15) do it, in 32-byte steps, which is stricter than newer ones.
#
#   sudo ./scripts/test-verifier-budget.sh
#   FLUXVM_VERIFIER_BUDGET=400000 FLUXVM_BPF_DIR=dist/bpf sudo ./scripts/test-verifier-budget.sh
#
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIMIT=1000000
# 65% of the limit. fluxvm_tc uses 548,638 (55%) since the VM-edge program (243240df) and the pod-policy perf work (36759554):
# 650,000 leaves about 18% for kernel and compiler drift while still failing long before the 1,000,000 rejection.
BUDGET="${FLUXVM_VERIFIER_BUDGET:-650000}"
say()  { echo "test-verifier-budget: $*"; }
skip() { say "SKIP: $*"; exit 0; }
FAILS=0

[[ "$(uname -s)" == "Linux" ]] || skip "Linux required"
[[ "$(id -u)" -eq 0 ]] || skip "root required (run with sudo)"
command -v bpftool >/dev/null || skip "bpftool not found"
[[ "$(findmnt -n -o FSTYPE /sys/fs/bpf 2>/dev/null)" == "bpf" ]] || skip "bpffs is not mounted at /sys/fs/bpf"

WORK="$(mktemp -d "${TMPDIR:-/tmp}/verifier-budget.XXXXXX")"
PIN="/sys/fs/bpf/fvvb$$"
trap 'rm -rf "$PIN" "$WORK"' EXIT INT TERM

if [[ -n "${FLUXVM_BPF_DIR:-}" ]]; then
  BPF="$FLUXVM_BPF_DIR"
else
  command -v clang >/dev/null || skip "clang not found (set FLUXVM_BPF_DIR to prebuilt objects)"
  BPF="$WORK/bpf"
  bash "$ROOT/scripts/build-ebpf.sh" "$BPF" >/dev/null 2>&1 || { say "FAIL: build-ebpf.sh"; exit 1; }
fi

echo "== verifier budget: <= ${BUDGET} of ${LIMIT} processed insns per object =="
echo "   kernel: $(uname -r)"
# stack_bytes LOG: bytes the verifier counts for the deepest main -> subprogram chain, each frame rounded up to 32.
# The XDP service program calls its subprograms from the main program only.
stack_bytes() {
  grep -E '^stack depth [0-9]' "$1" | tail -1 | awk '{
    n = split($3, d, "+")
    for (i = 1; i <= n; i++) { r = int(((d[i] > 0 ? d[i] : 1) + 31) / 32) * 32; if (i == 1) main = r; else if (r > sub_) sub_ = r }
    print main + sub_
  }'
}

for entry in fluxvm_tc:classifier fluxvm_pod_ingress:classifier fluxvm_direct:classifier \
  fluxvm_qemu_egress:cgroup_skb/egress fluxvm_service_xdp:xdp \
  fluxvm_service_xdp_tier_S:xdp fluxvm_service_xdp_tier_M:xdp fluxvm_service_xdp_tier_L:xdp; do
  obj="${entry%%:*}"
  type="${entry#*:}"
  f="$BPF/${obj}.bpf.o"
  [[ -f "$f" ]] || { echo "  ❌ $obj: object missing at $f" >&2; FAILS=$((FAILS + 1)); continue; }
  rm -rf "$PIN"; mkdir -p "$PIN/maps"
  if bpftool -d prog load "$f" "$PIN/prog" type "$type" pinmaps "$PIN/maps" >"$WORK/$obj.log" 2>&1; then
    n=$(grep -oE '^processed [0-9]+ insns' "$WORK/$obj.log" | tail -1 | awk '{print $2}')
    if [[ -z "$n" ]]; then
      echo "  ❌ $obj loads but the verifier log has no 'processed N insns' line; cannot check the budget" >&2
      FAILS=$((FAILS + 1))
    elif [[ "$n" -le "$BUDGET" ]]; then
      echo "  ✅ $obj: $n insns ($((n * 100 / LIMIT))% of the limit)"
    else
      echo "  ❌ $obj: $n insns exceeds the ${BUDGET} budget ($((n * 100 / LIMIT))% of the limit)" >&2
      FAILS=$((FAILS + 1))
    fi
    if [[ "$type" == xdp ]]; then
      s=$(stack_bytes "$WORK/$obj.log")
      if [[ -z "$s" ]]; then
        echo "  ❌ $obj: the verifier log has no 'stack depth' line; cannot check the stack" >&2
        FAILS=$((FAILS + 1))
      elif [[ "$s" -le 512 ]]; then
        echo "  ✅ $obj: $s of 512 stack bytes"
      else
        echo "  ❌ $obj: $s stack bytes over the 512 that kernels rounding to 32 bytes allow" >&2
        FAILS=$((FAILS + 1))
      fi
    fi
  else
    why=$(grep -oE 'processed [0-9]+ insns \(limit [0-9]+\)|too large|invalid[^:]*' "$WORK/$obj.log" | tail -1)
    echo "  ❌ $obj: rejected by this kernel's verifier (${why:-see log})" >&2
    FAILS=$((FAILS + 1))
  fi
done

echo
if [[ "$FAILS" -eq 0 ]]; then echo "🎉 verifier budget PASS"; else echo "verifier budget: $FAILS FAILED" >&2; exit 1; fi
