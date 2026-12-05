#!/usr/bin/env bash
# shellcheck disable=SC2034,SC2154
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# The fleet Studio (central's /console/) in a headless browser (Linux and macOS): central + two simulated Macs + a tenant with a
# lease and a VM, then scripts/e2e/console-ui.mjs signs in as operator and tenant and opens every page. The browser is a separate
# headless instance with an empty profile. Needs node, npm, curl, jq, Google Chrome (or PW_CHROME=/path/to/chromium) and
# target/release/fluxvm-agent (or BIN; the UI is embedded in it, so rebuild after changing ui/). playwright-core is installed once
# into the cache that ui/e2e uses. Exit status = failed checks.
set -uo pipefail
cd "$(dirname "$0")/../.." || exit 1
BIN="${BIN:-target/release/fluxvm-agent}"
[[ -x "$BIN" ]] || { echo "build $BIN first" >&2; exit 2; }
for c in node npm curl jq; do command -v "$c" >/dev/null || { echo "needs $c" >&2; exit 2; }; done
CACHE="${FLUXVM_E2E_CACHE:-${TMPDIR:-/tmp}/fluxvm-ui-e2e}"
PW_VERSION="${PW_VERSION:-1.60.0}"
if [[ ! -d "$CACHE/node_modules/playwright-core" ]]; then
  mkdir -p "$CACHE"
  (cd "$CACHE" && npm init -y >/dev/null 2>&1 && npm install "playwright-core@$PW_VERSION" >/dev/null 2>&1) || { echo "could not install playwright-core into $CACHE" >&2; exit 2; }
fi
D="$(mktemp -d)"; PORT=$((20000 + RANDOM % 20000)); URL="http://127.0.0.1:$PORT"; PIDS=()
# Wait for each process to exit before removing the directory it writes its state into.
cleanup() { for p in ${PIDS[@]+"${PIDS[@]}"}; do kill "$p" 2>/dev/null; wait "$p" 2>/dev/null; done; rm -rf "$D"; }
trap cleanup EXIT
die() { echo "setup: $1" >&2; tail -n 20 "$D/central.log" >&2; exit 2; }
H=(-H 'authorization: Bearer adm' -H 'content-type: application/json')
"$BIN" central --listen "127.0.0.1:$PORT" --state-dir "$D/c" --token adm >"$D/central.log" 2>&1 & PIDS+=($!)
for _ in $(seq 1 40); do curl -sf "$URL/healthz" >/dev/null && break; sleep 0.5; done
for n in sim-mac sim-mac2; do "$BIN" sim-node --name "$n" --central "$URL" --token adm --interval-secs 2 >"$D/$n.log" 2>&1 & PIDS+=($!); done
for _ in $(seq 1 40); do [[ "$(curl -s "${H[@]}" "$URL/fleet/nodes" | jq '.items|length')" == 2 ]] && break; sleep 0.5; done
[[ "$(curl -s "${H[@]}" "$URL/fleet/nodes" | jq '.items|length')" == 2 ]] || die "the two simulated Macs did not register"
TK="$(curl -sf "${H[@]}" -XPOST -d '{"id":"acme","display_name":"Acme"}' "$URL/fleet/tenants" | jq -r '.token // empty')"
[[ -n "$TK" ]] || die "no tenant token"
T=(-H "authorization: Bearer $TK" -H 'content-type: application/json')
curl -sf -o /dev/null "${T[@]}" -XPOST -d '{}' "$URL/fleet/leases" || die "the tenant could not lease a Mac"
curl -sf -o /dev/null "${T[@]}" -XPOST -d '{"backend":"vz","name":"web1","apple":{"guest_os":"macos"}}' "$URL/fleet/vms" || die "the tenant could not launch a VM"
PW_CORE="$CACHE/node_modules/playwright-core" node scripts/e2e/console-ui.mjs "$URL" adm "$TK"
