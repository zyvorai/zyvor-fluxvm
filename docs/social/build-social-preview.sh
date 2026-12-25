#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

# Render the 1280x640 social preview with Google Chrome and copy it to the website.
#   ./docs/social/build-social-preview.sh
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
CHROME="${CHROME:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
[[ -x "$CHROME" ]] || { echo "Google Chrome not found (set CHROME=...)" >&2; exit 1; }
OUT="$HERE/fluxvm-social-preview.png"

"$CHROME" --headless=new --disable-gpu --hide-scrollbars --force-device-scale-factor=1 \
  --window-size=1280,640 --screenshot="$OUT" "file://$HERE/fluxvm-social-preview.html" >/dev/null 2>&1
cp "$OUT" "$HERE/../../website/static/img/fluxvm-social-preview.png"
echo "wrote $OUT ($(wc -c < "$OUT" | tr -d ' ') bytes)"
