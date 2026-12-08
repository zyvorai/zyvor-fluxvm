#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
# Install the guest kernel the firecracker and flux-vm backends boot: an uncompressed vmlinux from Firecracker's CI
# artifacts, verified against the SHA-256 pinned below. It installs the file only; /etc/fluxvm.toml is not edited.
#
# Usage:
#   sudo ./scripts/install-guest-kernel.sh
#   sudo ./scripts/install-guest-kernel.sh --from-file vmlinux-5.10.225-no-acpi   # already downloaded, no network
#   --dry-run prints what would be installed and exits (any OS; --arch x86_64|aarch64).
#
# Env:
#   KERNEL_DIR   Where to install (default /var/lib/fluxvm/kernels)
set -euo pipefail

KERNEL_DIR="${KERNEL_DIR:-/var/lib/fluxvm/kernels}"
BASE="https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/v1.11"
FROM_FILE=""; DRY_RUN=false; ARCH=""

while [ $# -gt 0 ]; do
    case "$1" in
        -h|--help) sed -n '2,13p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        --from-file) FROM_FILE="${2:?--from-file needs a file}"; shift 2 ;;
        --arch) ARCH="${2:?--arch needs a value}"; shift 2 ;;
        --dry-run) DRY_RUN=true; shift ;;
        *) echo "unknown option: $1" >&2; exit 2 ;;
    esac
done
fail() { echo "  [FAIL] $*" >&2; exit 1; }

# The digests were computed over the downloaded files; the bucket publishes none to compare with.
case "${ARCH:-$(uname -m)}" in
    x86_64)  ARCH=x86_64;  NAME=vmlinux-5.10.225-no-acpi; SHA=3aef288d1707aff40ba21b262fddc0bf217a7b5cb5337da06b65782ec2984328 ;;
    aarch64) ARCH=aarch64; NAME=vmlinux-5.10.225;         SHA=9e15da2a198d36187554d822a5a0fbde14e6c4fd936648aaa4faa6d1a44c50c6 ;;
    *) fail "unsupported architecture: ${ARCH:-$(uname -m)}" ;;
esac
URL="${BASE}/${ARCH}/${NAME}"

if [ "$DRY_RUN" = true ]; then
    echo "dry run: ${NAME} sha256=${SHA} source=${FROM_FILE:-$URL} -> ${KERNEL_DIR}/vmlinux"
    exit 0
fi

if command -v sha256sum >/dev/null; then sha_of() { sha256sum "$1" | awk '{print $1}'; }
else sha_of() { shasum -a 256 "$1" | awk '{print $1}'; }; fi

mkdir -p "$KERNEL_DIR"
DEST="${KERNEL_DIR}/${NAME}"
if [ ! -f "$DEST" ] || [ "$(sha_of "$DEST")" != "$SHA" ]; then
    TMP="$(mktemp "${KERNEL_DIR}/.${NAME}.XXXXXX")"
    trap 'rm -f "$TMP"' EXIT
    if [ -n "$FROM_FILE" ]; then
        cp "$FROM_FILE" "$TMP"
    else
        curl -fsSL --retry 3 -o "$TMP" "$URL"
    fi
    GOT="$(sha_of "$TMP")"
    [ "$GOT" = "$SHA" ] || fail "checksum mismatch for ${NAME}: expected ${SHA}, got ${GOT}"
    chmod 0644 "$TMP"
    mv -f "$TMP" "$DEST"
fi
# A kernel an operator put at the stable name is left alone.
if [ ! -e "${KERNEL_DIR}/vmlinux" ] || [ -L "${KERNEL_DIR}/vmlinux" ]; then
    ln -sfn "$NAME" "${KERNEL_DIR}/vmlinux"
fi
echo "  [ok] ${DEST} (verified)"
echo "  Set this in /etc/fluxvm.toml and restart FluxVM:"
echo "      firecracker_kernel = \"${KERNEL_DIR}/vmlinux\""
