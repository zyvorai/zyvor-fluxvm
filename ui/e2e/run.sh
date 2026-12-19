#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

# Smoke-test the built UI against its mock API: ./run.sh node|fleet [--widths 390,1280]
# ./run.sh vmtools drives a fleet VM's screen, snapshots and commands against the same mock.
# ./run.sh nav checks the top-bar menus (click, hover, keyboard, Escape, navigation, 360 px burger).
# ./run.sh catalog drives the sizes, device defaults, stack template and image build flows (mock-catalog.mjs).
# ./run.sh machines drives the Machine drawer tools (guest command, import hibernated, power reasons, diagnostics bundle) against the node mock.
# ./run.sh platform drives the Host, Network (observe, capture, details) and Kubernetes (upgrade, backups) changes against the node mock, confirmations included.
# ./run.sh detect checks Detected on this host and Host details (Linux and Mac shapes, light/dark, 360-1280 px).
# ./run.sh session checks the session-ending banner, Stay signed in and the 401 redirect that keeps the route (the test answers /v1/auth/session).
# ./run.sh selftest presses Run self-test in Studio and fails on any failed probe or console error.
# ./run.sh agents drives the agent session and sandbox pages (files, workbench, history, access, sandbox tools, read-only role) against the node mock.
# ./run.sh studio checks Home (Self-test, cluster operations), Events, Audit, Usage, Mac, Apps and the Mac fleet against the node mock.
# Needs node, npm and Google Chrome (playwright-core drives the installed Chrome; no browser download), or set PW_CHROME=/path/to/chrome.
set -euo pipefail
cd "$(dirname "$0")"
APP="${1:?usage: run.sh node|fleet|vmtools}"; shift || true
MOCK="$APP"; SCRIPT=smoke.cjs; ARGS=("$APP")
if [[ "$APP" == vmtools ]]; then MOCK=fleet; SCRIPT=vmtools.cjs; ARGS=(); fi
if [[ "$APP" == studio ]]; then MOCK=node; SCRIPT=studio.cjs; ARGS=(); fi
if [[ "$APP" == nav ]]; then MOCK=node; SCRIPT=nav.cjs; ARGS=(); fi
if [[ "$APP" == catalog ]]; then MOCK=node; SCRIPT=catalog.cjs; ARGS=(); fi
if [[ "$APP" == detect ]]; then MOCK=node; SCRIPT=detect.cjs; ARGS=(); fi
if [[ "$APP" == agents ]]; then MOCK=node; SCRIPT=agents.cjs; ARGS=(); fi
if [[ "$APP" == selftest ]]; then MOCK=node; SCRIPT=selftest.cjs; ARGS=(); fi
if [[ "$APP" == platform ]]; then MOCK=node; SCRIPT=platform.cjs; ARGS=(); fi
if [[ "$APP" == session ]]; then MOCK=node; SCRIPT=session.cjs; ARGS=(); fi
if [[ "$APP" == machines ]]; then MOCK=node; SCRIPT=machines.cjs; ARGS=(); fi
CACHE="${FLUXVM_E2E_CACHE:-${TMPDIR:-/tmp}/fluxvm-ui-e2e}"
PW_VERSION="${PW_VERSION:-1.60.0}"
if [[ ! -d "$CACHE/node_modules/playwright-core" ]]; then
  mkdir -p "$CACHE"; (cd "$CACHE" && npm init -y >/dev/null 2>&1 && npm install "playwright-core@$PW_VERSION" >/dev/null 2>&1)
fi
PORT="${PORT:-$((20000 + RANDOM % 20000))}"
PORT="$PORT" node "mock-$MOCK.mjs" >/dev/null & MOCKPID=$!
trap 'kill $MOCKPID 2>/dev/null || true' EXIT
for _ in $(seq 50); do curl -sf "http://127.0.0.1:$PORT/console/" >/dev/null && break; sleep 0.1; done
PW_CORE="$CACHE/node_modules/playwright-core" node "$SCRIPT" ${ARGS[@]+"${ARGS[@]}"} "http://127.0.0.1:$PORT" "$@"
