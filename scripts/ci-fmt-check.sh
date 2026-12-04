#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
# rustfmt-check only this repo's workspace members. Sibling path deps
# (guestkit) have their own CI and must not fail FluxVM fmt gates.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
# No `mapfile`: macOS ships bash 3.2. Command substitutions (not a process substitution) so a failing
# `cargo metadata` stops the script.
metadata="$(cargo metadata --no-deps --format-version 1)"
names="$(printf '%s' "$metadata" \
  | python3 -c 'import json,sys; [print(p["name"]) for p in json.load(sys.stdin)["packages"]]')"
args=()
while IFS= read -r p; do
  args+=(-p "$p")
done <<<"$names"
cargo fmt "${args[@]}" -- --check
