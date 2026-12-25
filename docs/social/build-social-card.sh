#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

# Render the FluxVM LinkedIn / X card with Google Chrome + macOS `sips` (nothing to install).
#   ./docs/social/build-social-card.sh
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
CHROME="${CHROME:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
[[ -x "$CHROME" ]] || { echo "Google Chrome not found (set CHROME=...)" >&2; exit 1; }

SOCIAL_OUT="${1:-$HERE/fluxvm-social-card.jpg}"

PNG="$(mktemp "${TMPDIR:-/tmp}/fluxvm-social.XXXXXX.png")"
trap 'rm -f "$PNG"' EXIT

"$CHROME" --headless=new --disable-gpu --hide-scrollbars --force-device-scale-factor=1 \
  --window-size=1600,900 --screenshot="$PNG" "file://$HERE/fluxvm-social-card.html" >/dev/null 2>&1
sips -s format jpeg -s formatOptions 92 "$PNG" --out "$SOCIAL_OUT" >/dev/null
echo "wrote $SOCIAL_OUT ($(sips -g pixelWidth -g pixelHeight "$SOCIAL_OUT" | awk '/pixel/{printf "%s ", $2}')px, $(du -k "$SOCIAL_OUT" | cut -f1) KB)"

