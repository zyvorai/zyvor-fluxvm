#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: Apache-2.0
# Live test of every FluxVM LaunchAgent command on a real Mac: `fluxctl agents` (list, show, logs, restart, stop, repair, repoint) and the `status`
# command of each agent family (daemon `service`, `kube agent`, `kube agent node`, `node-agent`, `helper-agent vmnet|usb`).
# With --install it also runs one real install -> loaded -> listed -> restart -> logs -> show -> stop -> restart ->
# make it stale -> repoint (dry run, then --yes, with the .bak) -> uninstall cycle for the node agent (dev.zyvor.fluxvm-agent)
# against a central URL that does not exist, so nothing is registered anywhere.
#
# It never edits, loads or deletes an agent that was already installed: `repair` is only run with --dry-run, an agent that
# is already installed is left alone and its install cycle is skipped, and the uninstall only removes what this script made.
#
# Needs: macOS, a built fluxctl (FLUXCTL=path, absolute), python3. No VM, no cluster, no sudo.
#
# Usage:
#   FLUXCTL=$PWD/target/debug/fluxctl scripts/agents-live-test.sh [--install --yes]
#   scripts/agents-live-test.sh --self-test      # offline: runs this script against a fake fluxctl; no Mac needed
#
# Exit status: 0 every check passed, 1 any failed, 2 a precondition is missing. Skipped checks are listed.
set -uo pipefail

FLUXCTL="${FLUXCTL:-fluxctl}"
NODE_LABEL="dev.zyvor.fluxvm-agent"
DO_INSTALL=0 YES=0 SELF_TEST=0
for a in "$@"; do
    case "$a" in
        --install) DO_INSTALL=1 ;;
        --yes) YES=1 ;;
        --self-test) SELF_TEST=1 ;;
        -h|--help) sed -n '2,17p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "unknown option: $a" >&2; exit 2 ;;
    esac
done

PASS=0 FAILN=0
SKIPS=() FAILS=()
pass() { PASS=$((PASS + 1)); echo "  ok    $1"; }
fail() { FAILN=$((FAILN + 1)); FAILS+=("$1: $2"); echo "  FAIL  $1: $2"; }
skip() { SKIPS+=("$1: $2"); echo "  skip  $1: $2"; }
# check NAME CMD...: passes when the command exits 0.
check() { local n="$1" out; shift; if out="$("$@" 2>&1)"; then pass "$n"; else fail "$n" "$(echo "$out" | tail -2 | tr '\n' ' ')"; fi; }
# json_ok TEXT: valid JSON on stdin.
valid_json() { python3 -I -c 'import sys,json; json.load(sys.stdin)' 2>/dev/null; }

# ---- offline self-test ----------------------------------------------------------------------------------------------------
if [ "$SELF_TEST" = 1 ]; then
    SELF="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/$(basename "${BASH_SOURCE[0]}")"
    T="$(mktemp -d)"; trap 'rm -rf "$T"' EXIT
    mkdir -p "$T/bin"
    cat > "$T/bin/fluxctl" <<'SH'
#!/bin/sh
echo "$*" >> "$FAKE_LOG"
case "$*" in
  "agents list --json") echo '{"headline":"1 of 1 background services OK.","agents":[{"label":"dev.zyvor.fluxvm","name":"FluxVM daemon","health":"ok","pid":1,"last_exit":0,"what_to_do":null}]}' ;;
  "agents list") echo "1 of 1 background services OK."; exit 0 ;;
  "agents repair --dry-run") echo "nothing to repair: every installed agent is loaded" ;;
  "agents show no-such-agent"*|"agents stop no-such-agent"*|"agents repoint no-such-agent"*) echo "no agent matches" >&2; exit 1 ;;
  "agents show "*) echo '{"label":"x","health":"ok"}' ;;
  "agents restart no-such-agent") echo "no agent matches" >&2; exit 1 ;;
  "agents logs no-such-agent"*) echo "no agent matches" >&2; exit 1 ;;
  *"status"*) echo '{"installed": false, "loaded": false}' ;;
esac
exit 0
SH
    # The runs below are against fakes, so they work on any host: a fake uname answers the macOS precondition.
    cat > "$T/bin/uname" <<'SH'
#!/bin/sh
echo "${FAKE_UNAME:-Darwin}"
SH
    chmod +x "$T/bin/fluxctl" "$T/bin/uname"
    PATH="$T/bin:$PATH"
    : > "$T/log"
    OUT="$(FAKE_LOG="$T/log" FLUXCTL="$T/bin/fluxctl" "$SELF" 2>&1)"; RC=$?
    BAD=0
    [ "$RC" -eq 0 ] || { echo "FAIL a full read-only run against healthy fakes exits 0 (got $RC)"; echo "$OUT" | tail -8; BAD=1; }
    grep -q "agents repair --dry-run" "$T/log" || { echo "FAIL repair was not run with --dry-run"; BAD=1; }
    ! grep -qE "agents repair$|agents repair --yes" "$T/log" || { echo "FAIL repair ran without --dry-run"; BAD=1; }
    ! grep -qE "install|uninstall" "$T/log" || { echo "FAIL a run without --install installed something"; BAD=1; }
    FAKE_LOG="$T/log" FLUXCTL="$T/bin/fluxctl" "$SELF" --install >/dev/null 2>&1; RC2=$?
    [ "$RC2" -eq 2 ] || { echo "FAIL --install without --yes must exit 2 (got $RC2)"; BAD=1; }
    FAKE_LOG="$T/log" FLUXCTL="/nonexistent/fluxctl" "$SELF" >/dev/null 2>&1; RC3=$?
    [ "$RC3" -eq 2 ] || { echo "FAIL a missing fluxctl must exit 2 (got $RC3)"; BAD=1; }
    FAKE_UNAME=Linux FAKE_LOG="$T/log" FLUXCTL="$T/bin/fluxctl" "$SELF" >/dev/null 2>&1; RC4=$?
    [ "$RC4" -eq 2 ] || { echo "FAIL a host that is not macOS must exit 2 (got $RC4)"; BAD=1; }
    [ "$BAD" -eq 0 ] && { echo "self-test: all passed"; exit 0; }
    echo "self-test: failed"; exit 1
fi

# ---- preconditions --------------------------------------------------------------------------------------------------------
[ "$(uname -s)" = Darwin ] || { echo "needs macOS (LaunchAgents)" >&2; exit 2; }
command -v "$FLUXCTL" >/dev/null 2>&1 || [ -x "$FLUXCTL" ] || { echo "fluxctl not found (set FLUXCTL to an absolute path)" >&2; exit 2; }
command -v python3 >/dev/null 2>&1 || { echo "python3 not found" >&2; exit 2; }
if [ "$DO_INSTALL" = 1 ] && [ "$YES" != 1 ]; then echo "--install changes launchd on this Mac: add --yes" >&2; exit 2; fi

# ---- fluxctl agents -------------------------------------------------------------------------------------------------------
echo "== fluxctl agents"
LIST="$("$FLUXCTL" agents list --json 2>/dev/null)"
if echo "$LIST" | valid_json; then pass "agents list --json is valid JSON"; else fail "agents list --json" "not JSON: $(echo "$LIST" | head -c 120)"; fi
if echo "$LIST" | python3 -I -c '
import sys, json
d = json.load(sys.stdin)
need = {"label", "name", "health"}
bad = [a for a in d.get("agents", []) if not need <= set(a)]
sys.exit(1 if bad or "headline" not in d else 0)' 2>/dev/null; then pass "every listed agent has a label, a name and a health"; else fail "agents list shape" "missing label/name/health/headline"; fi
if echo "$LIST" | python3 -I -c '
import sys, json
d = json.load(sys.stdin)
sys.exit(1 if any(a["health"] != "ok" and not a.get("what_to_do") for a in d.get("agents", [])) else 0)' 2>/dev/null; then pass "every agent that needs attention says what to do"; else fail "what_to_do" "an unhealthy agent has no advice"; fi
# Exit status follows health: 0 only when every agent is OK.
UNHEALTHY="$(echo "$LIST" | python3 -I -c 'import sys,json; print(sum(1 for a in json.load(sys.stdin).get("agents",[]) if a["health"]!="ok"))' 2>/dev/null)"
"$FLUXCTL" agents list >/dev/null 2>&1; RC=$?
if { [ "${UNHEALTHY:-0}" -eq 0 ] && [ "$RC" -eq 0 ]; } || { [ "${UNHEALTHY:-0}" -gt 0 ] && [ "$RC" -eq 1 ]; }; then pass "agents list exits $RC with $UNHEALTHY unhealthy"; else fail "agents list exit code" "exit $RC with ${UNHEALTHY:-?} unhealthy"; fi
check "agents repair --dry-run loads nothing and never fails" "$FLUXCTL" agents repair --dry-run
R="$("$FLUXCTL" agents restart no-such-agent 2>&1)"; RC=$?
[ "$RC" -eq 1 ] && pass "restart of an unknown name exits 1" || fail "restart unknown" "exit $RC: $(echo "$R" | head -c 100)"
R="$("$FLUXCTL" agents logs no-such-agent 2>&1)"; RC=$?
[ "$RC" -eq 1 ] && pass "logs of an unknown name exits 1" || fail "logs unknown" "exit $RC: $(echo "$R" | head -c 100)"
# logs for every agent that is installed (the file its plist writes to may not exist yet: that is a clear message, not a crash)
for L in $(echo "$LIST" | python3 -I -c 'import sys,json; print(" ".join(a["label"] for a in json.load(sys.stdin).get("agents",[])))' 2>/dev/null); do
    R="$("$FLUXCTL" agents logs "$L" -n 5 2>&1)"; RC=$?
    if [ "$RC" -le 1 ] && ! echo "$R" | grep -qi "panicked"; then pass "logs $L answers (exit $RC)"; else fail "logs $L" "exit $RC: $(echo "$R" | head -c 100)"; fi
done

for L in $(echo "$LIST" | python3 -I -c 'import sys,json; print(" ".join(a["label"] for a in json.load(sys.stdin).get("agents",[])))' 2>/dev/null); do
    R="$("$FLUXCTL" agents show "$L" --json 2>/dev/null)"
    if echo "$R" | valid_json; then pass "show $L is valid JSON"; else fail "show $L" "not JSON: $(echo "$R" | head -c 100)"; fi
done
R="$("$FLUXCTL" agents show no-such-agent 2>&1)"; RC=$?
[ "$RC" -eq 1 ] && pass "show of an unknown name exits 1" || fail "show unknown" "exit $RC: $(echo "$R" | head -c 100)"
R="$("$FLUXCTL" agents stop no-such-agent 2>&1)"; RC=$?
[ "$RC" -eq 1 ] && pass "stop of an unknown name exits 1" || fail "stop unknown" "exit $RC: $(echo "$R" | head -c 100)"
R="$("$FLUXCTL" agents repoint no-such-agent 2>&1)"; RC=$?
[ "$RC" -eq 1 ] && pass "repoint of an unknown name exits 1" || fail "repoint unknown" "exit $RC: $(echo "$R" | head -c 100)"

# ---- the status command of each agent family -------------------------------------------------------------------------------
echo "== status of each agent family"
for cmd in "service status" "kube agent status" "node-agent status" "helper-agent vmnet status" "helper-agent usb status"; do
    # shellcheck disable=SC2086
    OUT="$("$FLUXCTL" $cmd 2>/dev/null)"
    if [ -n "$OUT" ] && echo "$OUT" | grep -qE '"installed"|installed|not installed' ; then pass "fluxctl $cmd answers"; else fail "fluxctl $cmd" "no answer: $(echo "$OUT" | head -c 100)"; fi
done
# kube agent node needs a worker number
OUT="$("$FLUXCTL" kube agent node status --name agents-e2e --worker 1 2>/dev/null)"
if echo "$OUT" | valid_json; then pass "kube agent node status is JSON"; else fail "kube agent node status" "$(echo "$OUT" | head -c 100)"; fi

# ---- one real install cycle ------------------------------------------------------------------------------------------------
echo "== node agent install cycle"
if [ "$DO_INSTALL" = 1 ]; then
    S0="$("$FLUXCTL" node-agent status 2>/dev/null)"
    if [[ "$S0" == *'"installed": true'* ]]; then
        skip "node agent cycle" "$NODE_LABEL is already installed here; not replacing it"
    else
        STATE="$(mktemp -d -t fluxvm-agents-e2e)"
        PLIST="$HOME/Library/LaunchAgents/$NODE_LABEL.plist"
        trap '"$FLUXCTL" node-agent uninstall >/dev/null 2>&1; rm -f "$PLIST.bak"; rm -rf "$STATE"' EXIT
        check "node-agent install" "$FLUXCTL" node-agent install --name agents-e2e --central http://127.0.0.1:9 --state-dir "$STATE"
        sleep 5
        S1="$("$FLUXCTL" node-agent status 2>/dev/null)"
        case "$S1" in *'"loaded": true'*) pass "node-agent status reports loaded" ;; *) fail "node-agent loaded" "$(echo "$S1" | head -c 120)" ;; esac
        # Capture first: `cmd | grep -q` fails under pipefail when grep exits early and the writer gets a broken pipe.
        L1="$("$FLUXCTL" agents list --json 2>/dev/null)"
        case "$L1" in *"$NODE_LABEL"*) pass "agents list shows $NODE_LABEL" ;; *) fail "agents list" "$NODE_LABEL is not listed" ;; esac
        check "agents restart $NODE_LABEL" "$FLUXCTL" agents restart "$NODE_LABEL"
        check "agents logs $NODE_LABEL" "$FLUXCTL" agents logs "$NODE_LABEL" -n 5
        check "agents show $NODE_LABEL" "$FLUXCTL" agents show "$NODE_LABEL"
        # stop unloads it and keeps the plist; restart loads it again
        check "agents stop $NODE_LABEL" "$FLUXCTL" agents stop "$NODE_LABEL"
        sleep 2
        S3="$("$FLUXCTL" agents show "$NODE_LABEL" --json 2>/dev/null)"
        case "$S3" in *'"loaded": false'*) pass "a stopped agent is not loaded" ;; *) fail "stop" "still loaded: $(echo "$S3" | tr -d '\n ' | head -c 160)" ;; esac
        [ -f "$PLIST" ] && pass "stop kept the plist" || fail "stop" "the plist is gone"
        check "agents restart loads a stopped agent again" "$FLUXCTL" agents restart "$NODE_LABEL"
        sleep 2
        # a healthy agent has nothing to repoint
        R2="$("$FLUXCTL" agents repoint "$NODE_LABEL" --yes 2>&1)"; RC2=$?
        { [ "$RC2" -eq 1 ] && [[ "$R2" == *"nothing to repoint"* ]]; } && pass "repoint refuses a healthy agent" || fail "repoint healthy" "exit $RC2: $(echo "$R2" | head -c 120)"
        # make our own agent stale, then repoint it
        "$FLUXCTL" agents stop "$NODE_LABEL" >/dev/null 2>&1
        sed -i '' 's#<string>/[^<]*fluxvm-agent</string>#<string>/nonexistent/fluxvm-agent</string>#' "$PLIST"
        S4="$("$FLUXCTL" agents show "$NODE_LABEL" --json 2>/dev/null)"
        case "$S4" in *'"stale_program"'*) pass "an agent whose program is gone reads as stale" ;; *) fail "stale" "$(echo "$S4" | tr -d '\n ' | head -c 200)" ;; esac
        R3="$("$FLUXCTL" agents repoint "$NODE_LABEL" 2>&1)"; RC3=$?
        { [ "$RC3" -eq 0 ] && [[ "$R3" == *"would point"* ]] && grep -q "/nonexistent/fluxvm-agent" "$PLIST"; } && pass "repoint without --yes only says what it would do" || fail "repoint dry run" "exit $RC3: $(echo "$R3" | head -c 160)"
        R4="$("$FLUXCTL" agents repoint "$NODE_LABEL" --yes 2>&1)"; RC4=$?
        [ "$RC4" -eq 0 ] && pass "repoint --yes" || fail "repoint --yes" "exit $RC4: $(echo "$R4" | head -c 160)"
        [ -f "$PLIST.bak" ] && grep -q "/nonexistent/fluxvm-agent" "$PLIST.bak" && pass "the old plist was kept as .bak" || fail "repoint backup" "no $PLIST.bak with the old program"
        ! grep -q "/nonexistent/" "$PLIST" && pass "the plist runs a real program again" || fail "repoint" "the plist still names /nonexistent"
        sleep 3
        S5="$("$FLUXCTL" agents show "$NODE_LABEL" --json 2>/dev/null)"
        case "$S5" in *'"loaded": true'*) pass "the repointed agent is loaded again" ;; *) fail "repoint reload" "$(echo "$S5" | tr -d '\n ' | head -c 160)" ;; esac
        rm -f "$PLIST.bak"
        check "node-agent uninstall" "$FLUXCTL" node-agent uninstall
        sleep 2
        L2="$("$FLUXCTL" agents list --json 2>/dev/null)"
        case "$L2" in *"$NODE_LABEL"*) fail "uninstall" "$NODE_LABEL is still listed" ;; *) pass "$NODE_LABEL is gone after uninstall" ;; esac
    fi
else
    skip "node agent cycle" "pass --install --yes to install, restart and remove $NODE_LABEL"
fi

echo
echo "passed $PASS, failed $FAILN, skipped ${#SKIPS[@]}"
if [ "${#SKIPS[@]}" -gt 0 ]; then for s in "${SKIPS[@]}"; do echo "  skipped: $s"; done; fi
if [ "${#FAILS[@]}" -gt 0 ]; then for f in "${FAILS[@]}"; do echo "  FAILED:  $f"; done; fi
[ "$FAILN" -eq 0 ]
