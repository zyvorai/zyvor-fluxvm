#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
# Install the boot artifacts container sandboxes need on a Mac (`oci-kernel`, `oci-initrd`) into <state_dir>/oci/boot,
# where `apple.oci_kernel` and `apple.oci_initrd` find them by default. Each file is checked against its .sha256 first.
# They are built on Linux arm64 by scripts/build-oci-boot.sh; the `oci-boot` workflow uploads them as the `oci-boot` artifact.
#
# Usage:
#   scripts/install-oci-boot.sh                    # newest successful oci-boot run on main (needs the gh CLI, logged in)
#   scripts/install-oci-boot.sh --run 123456789    # a specific workflow run
#   scripts/install-oci-boot.sh --from dist/oci-boot   # a directory you already have, no network
#
# Env:
#   FLUXVM_STATE_DIR   State directory (default ~/Library/Application Support/FluxVM on macOS, /var/lib/fluxvm elsewhere)
#   FLUXVM_REPO        GitHub repository to download from (default zyvorai/zyvor-fluxvm)
set -euo pipefail

REPO="${FLUXVM_REPO:-zyvorai/zyvor-fluxvm}"
if [ "$(uname -s)" = Darwin ]; then DEF_STATE="${HOME}/Library/Application Support/FluxVM"; else DEF_STATE=/var/lib/fluxvm; fi
DEST="${FLUXVM_STATE_DIR:-$DEF_STATE}/oci/boot"
FROM=""; RUN=""

while [ $# -gt 0 ]; do
    case "$1" in
        -h|--help) sed -n '5,14p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        --from) FROM="${2:?--from needs a directory}"; shift 2 ;;
        --run) RUN="${2:?--run needs a run id}"; shift 2 ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done
fail() { echo "  [FAIL] $*" >&2; exit 1; }

if command -v sha256sum >/dev/null; then sha_of() { sha256sum "$1" | awk '{print $1}'; }
else sha_of() { shasum -a 256 "$1" | awk '{print $1}'; }; fi

WORK=""
if [ -z "$FROM" ]; then
    command -v gh >/dev/null || fail "the gh CLI is needed to download the artifact; or build them (scripts/build-oci-boot.sh on Linux arm64) and use --from DIR"
    if [ -z "$RUN" ]; then
        RUN="$(gh run list -R "$REPO" --workflow oci-boot.yml --branch main --status success --limit 1 --json databaseId -q '.[0].databaseId')"
        [ -n "$RUN" ] || fail "no successful oci-boot run on main in $REPO; build the files and use --from DIR"
    fi
    WORK="$(mktemp -d)"
    trap 'rm -rf "$WORK"' EXIT
    gh run download "$RUN" -R "$REPO" -n oci-boot -D "$WORK" || fail "could not download the oci-boot artifact of run $RUN (artifacts expire after a while)"
    FROM="$WORK"
fi

for f in oci-kernel oci-initrd; do
    [ -f "$FROM/$f" ] || fail "$FROM/$f is missing"
    [ -f "$FROM/$f.sha256" ] || fail "$FROM/$f.sha256 is missing; refusing to install an unchecked file"
    want="$(awk '{print tolower($1); exit}' "$FROM/$f.sha256")"
    got="$(sha_of "$FROM/$f")"
    [ "$want" = "$got" ] || fail "checksum mismatch for $f: expected $want, got $got"
done

mkdir -p "$DEST"
for f in oci-kernel oci-initrd; do
    cp "$FROM/$f" "$DEST/.$f.tmp" && mv -f "$DEST/.$f.tmp" "$DEST/$f"
    cp "$FROM/$f.sha256" "$DEST/$f.sha256"
    echo "  [ok] $DEST/$f (verified)"
done
echo "  No config change is needed; restart the daemon if it is running."
