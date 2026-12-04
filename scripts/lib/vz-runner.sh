# shellcheck shell=bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Which fluxvm-vz-runner a live test uses. Taking whatever is newest under target/ can silently test an old runner
# (a build that skipped it, another target directory), so the one found must be newer than its sources.
#
#   RUNNER="$(vz_runner [TARGET_DIR])" || exit 2     # prints an absolute path; TARGET_DIR defaults to <repo>/target
#
# FLUXVM_VZ_RUNNER, when set, is the caller's choice: it is used as given (it must be executable), with a warning if it
# is older than the sources. Works with the /bin/bash 3.2 of macOS.

_vz_repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

# Prints one source of the runner that is newer than $1, nothing if there is none. Hidden files (.DS_Store, editor swap
# files) do not count.
_vz_newer_source() {
  local found
  found="$(find "$_vz_repo/crates/fluxvm-apple/runner" "$_vz_repo/crates/fluxvm-apple/build.rs" \
    -type f ! -name '.*' -newer "$1")" || return 1
  printf '%s' "${found%%$'\n'*}"
}

vz_runner() {
  local td="${1:-$_vz_repo/target}" runner="" f newer
  if [ -n "${FLUXVM_VZ_RUNNER:-}" ]; then
    runner="$FLUXVM_VZ_RUNNER"
    [ -f "$runner" ] && [ -x "$runner" ] || { echo "FLUXVM_VZ_RUNNER=$runner is not an executable file" >&2; return 1; }
    newer="$(_vz_newer_source "$runner")" || return 1
    [ -z "$newer" ] || echo "warning: using FLUXVM_VZ_RUNNER=$runner, which is older than $newer" >&2
  else
    case "$td" in /*) ;; *) td="$PWD/$td" ;; esac
    # cargo 1.100 moved build output to build/<crate>/<hash>/out; look in both layouts and take the newest.
    for f in "$td"/debug/build/fluxvm-apple/*/out/fluxvm-vz-runner "$td"/debug/build/fluxvm-apple-*/out/fluxvm-vz-runner; do
      [ -f "$f" ] || continue
      if [ -z "$runner" ] || [ "$f" -nt "$runner" ]; then runner="$f"; fi
    done
    [ -n "$runner" ] && [ -x "$runner" ] || { echo "vz runner not built (nothing under $td/debug/build)" >&2; return 1; }
    newer="$(_vz_newer_source "$runner")" || return 1
    if [ -n "$newer" ]; then
      echo "stale vz runner: $runner is older than $newer" >&2
      echo "rebuild it (cargo build -p fluxvm-apple) with the same target directory, or set FLUXVM_VZ_RUNNER" >&2
      return 1
    fi
  fi
  case "$runner" in /*) printf '%s\n' "$runner" ;; *) printf '%s\n' "$PWD/$runner" ;; esac
}
