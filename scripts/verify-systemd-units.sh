#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Runs `systemd-analyze verify` over the host units this repo ships (packaging/systemd and deploy/systemd) and
# fails on anything real: unknown directives, bad values, a Requires=/After= on a unit that is not shipped.
#
# Two kinds of output are expected in CI and ignored:
#   - "Command /usr/bin/x is not executable": the binaries are not installed where this runs;
#   - lines about the build host's own units under /usr/lib/systemd or /lib/systemd.
#
#   scripts/verify-systemd-units.sh [UNIT_DIR...]      (default: packaging/systemd deploy/systemd)
#
# It also fails a ReadWritePaths=/ReadOnlyPaths= entry that may be missing on a fresh install or after a boot
# (systemd-analyze does not see this; the unit dies with 226/NAMESPACE). An entry must be optional ("-"),
# created by the unit's StateDirectory=/RuntimeDirectory=, or /sys/fs/bpf or /var/lock. This part runs anywhere.
#
# And it fails a unit with RuntimeDirectory= but no RuntimeDirectoryPreserve=yes: systemd deletes the directory on
# every stop and restart, under processes that outlive the unit (KillMode=process keeps the VMs running and would
# take their QMP sockets away). This part runs anywhere too.
#
# The rest needs systemd-analyze (Linux). Elsewhere it prints a notice and skips it, failing only if
# REQUIRE_SYSTEMD_ANALYZE=1.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
dirs=("$@")
[[ ${#dirs[@]} -eq 0 ]] && dirs=("$ROOT/packaging/systemd" "$ROOT/deploy/systemd")

# Verify against a scratch directory holding every shipped unit side by side, so dependencies between units
# that ship together (fluxvm-memprof -> fluxvm-intelligence) resolve.
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
for d in "${dirs[@]}"; do
  [[ -d "$d" ]] || { echo "verify-systemd-units: no such directory: $d" >&2; exit 2; }
  find "$d" -maxdepth 1 -type f \( -name '*.service' -o -name '*.timer' \) -exec cp {} "$scratch"/ \;
done

missing=0
for unit in "$scratch"/*.service; do
  [[ -e "$unit" ]] || continue
  problems="$(awk -F= '
    $1 == "StateDirectory" || $1 == "RuntimeDirectory" {
      base = $1 == "StateDirectory" ? "/var/lib/" : "/run/"
      n = split($2, a, " "); for (i = 1; i <= n; i++) made[base a[i]] = 1
    }
    $1 == "ReadWritePaths" || $1 == "ReadOnlyPaths" { n = split($2, a, " "); for (i = 1; i <= n; i++) want[a[i]] = $1 }
    END {
      for (p in want) {
        if (p ~ /^-/ || p == "/sys/fs/bpf" || p == "/var/lock") continue
        ok = 0; for (m in made) if (m == p || index(m, p "/") == 1) ok = 1
        if (!ok) print want[p] "=" p " may not exist when the unit starts (226/NAMESPACE)"
      }
    }' "$unit")"
  if [[ -n "$problems" ]]; then
    missing=$((missing + 1))
    echo "FAIL $(basename "$unit")"
    # shellcheck disable=SC2001
    echo "$problems" | sed 's/^/     /'
  fi
done
if [[ $missing -ne 0 ]]; then
  echo "verify-systemd-units: $missing units list paths that may be missing"
  exit 1
fi

wiped=0
for unit in "$scratch"/*.service; do
  [[ -e "$unit" ]] || continue
  # The last assignment wins, as in systemd.
  if ! awk -F= '
    $1 == "RuntimeDirectory" { has = $2 != "" }
    $1 == "RuntimeDirectoryPreserve" { keep = $2 }
    END { exit has && keep != "yes" }' "$unit"; then
    wiped=$((wiped + 1))
    echo "FAIL $(basename "$unit")"
    echo "     RuntimeDirectory= without RuntimeDirectoryPreserve=yes: a stop or restart deletes it"
  fi
done
if [[ $wiped -ne 0 ]]; then
  echo "verify-systemd-units: $wiped units delete their runtime directory on stop"
  exit 1
fi

if ! command -v systemd-analyze >/dev/null 2>&1; then
  echo "verify-systemd-units: systemd-analyze not found; skipped" >&2
  [[ "${REQUIRE_SYSTEMD_ANALYZE:-0}" == 1 ]] && exit 2
  exit 0
fi

fail=0
count=0
for unit in "$scratch"/*.service "$scratch"/*.timer; do
  [[ -e "$unit" ]] || continue
  count=$((count + 1))
  problems="$(systemd-analyze verify "$unit" 2>&1 \
    | grep -Ev '^/(usr/)?lib/systemd/' \
    | grep -Ev 'is not executable: No such file or directory' \
    | grep -v '^[[:space:]]*$' || true)"
  if [[ -n "$problems" ]]; then
    fail=$((fail + 1))
    echo "FAIL $(basename "$unit")"
    # shellcheck disable=SC2001
    echo "$problems" | sed 's/^/     /'
  fi
done

if [[ $count -eq 0 ]]; then
  echo "verify-systemd-units: no units found in: ${dirs[*]}" >&2
  exit 2
fi
if [[ $fail -ne 0 ]]; then
  echo "verify-systemd-units: $fail of $count units have problems"
  exit 1
fi
echo "verify-systemd-units: $count units verified"
