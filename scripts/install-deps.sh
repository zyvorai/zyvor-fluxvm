#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Installs what building and installing FluxVM needs on Debian or Ubuntu, in one run:
# apt packages, plus Rust. Tools already present and new enough are left alone.
# Downloads come from each project's official site and are checked against its published SHA-256.
set -euo pipefail

APT_PACKAGES="git curl ca-certificates build-essential pkg-config libssl-dev libsystemd-dev libhivex-dev clang llvm libbpf-dev linux-libc-dev jq xz-utils"

say() { printf '==> %s\n' "$*"; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }
command -v apt-get >/dev/null || die "only Debian and Ubuntu are supported; see the README for the package list"
if [ "$(id -u)" = 0 ]; then SUDO=""; else command -v sudo >/dev/null || die "run as root or install sudo"; SUDO=sudo; fi
# shellcheck disable=SC2034  # not every tool list uses every variable
case "$(uname -m)" in
  x86_64) ARCH=amd64; NODE_ARCH=x64; RUST_ARCH=x86_64 ;;
  aarch64|arm64) ARCH=arm64; NODE_ARCH=arm64; RUST_ARCH=aarch64 ;;
  *) die "unsupported architecture $(uname -m)" ;;
esac
# shellcheck disable=SC2034
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
fetch() { curl -fsSL --retry 3 -o "$2" "$1"; }
verify() { printf '%s  %s\n' "$1" "$2" | sha256sum -c --quiet - || die "checksum mismatch for $2"; }
# true when version $1 is at least $2
at_least() { [ "$(printf '%s\n%s\n' "$2" "$1" | sort -V | head -n1)" = "$2" ]; }

say "apt packages: $APT_PACKAGES"
$SUDO apt-get update -qq
# shellcheck disable=SC2086
$SUDO env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq $APT_PACKAGES >/dev/null

install_rust() {
  local need=1.85 have url
  export PATH="$HOME/.cargo/bin:$PATH"
  have="$(command -v rustc >/dev/null && rustc --version 2>/dev/null | awk '{print $2}' || true)"
  if [ -n "$have" ] && at_least "$have" "$need" && command -v cargo >/dev/null; then say "Rust $have present"; return; fi
  if command -v rustup >/dev/null; then say "updating Rust with rustup"; rustup toolchain install stable --profile minimal; rustup default stable; return; fi
  url="https://static.rust-lang.org/rustup/dist/$RUST_ARCH-unknown-linux-gnu/rustup-init"
  say "installing Rust (stable) with rustup for $(id -un)"
  fetch "$url" "$TMP/rustup-init"; fetch "$url.sha256" "$TMP/rustup-init.sha256"
  verify "$(awk '{print $1}' "$TMP/rustup-init.sha256")" "$TMP/rustup-init"
  chmod +x "$TMP/rustup-init"; "$TMP/rustup-init" -y -q --profile minimal
}
install_rust

echo
say "done. Open a new shell, or run: . \"$HOME/.cargo/env\""
