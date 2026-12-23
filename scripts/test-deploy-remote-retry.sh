#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
# Offline check of the retry and step handling in scripts/deploy-remote.sh, against a stub `ssh` (no host, network or root).
# A failed remote build used to print "done" and carry on to restart the service: the retry re-ran the heredoc script with
# an empty stdin, which "succeeds". It must instead: retry only a lost connection (ssh exit 255), send the script again in
# full on that retry, not retry a command that failed on the host, and stop the deploy at a failed step.
# shellcheck disable=SC2034  # the variables below are read by the functions taken from deploy-remote.sh
set -euo pipefail
cd "$(dirname "$0")/.."
T="$(mktemp -d)"; trap 'rm -rf "$T"' EXIT
mkdir "$T/bin"
cat > "$T/bin/ssh" <<'STUB'
#!/usr/bin/env bash
# stub ssh: exit codes come one per call from $STUB_CODES (space separated; the last one repeats), stdin is saved per call
n=$(( $(cat "$STUB_DIR/calls" 2>/dev/null || echo 0) + 1 )); echo "$n" > "$STUB_DIR/calls"
cat > "$STUB_DIR/in.$n"
read -r -a codes < "$STUB_DIR/codes"
i=$(( n - 1 )); [ "$i" -ge "${#codes[@]}" ] && i=$(( ${#codes[@]} - 1 ))
exit "${codes[$i]}"
STUB
chmod +x "$T/bin/ssh"
export PATH="$T/bin:$PATH" STUB_DIR="$T"

# the functions under test, taken from the script itself (it runs main on load, so it cannot be sourced)
for f in _ssh_once _ssh_retry _ssh _ssh_script step_begin step_end run_step; do
    eval "$(awk -v n="$f" 'index($0, n "() {") == 1 {p=1} p {print} p && (/^}/ || /; }$/) {exit}' scripts/deploy-remote.sh)"
done
SSH_OPTS="" TARGET_PASS="" TARGET_USER=u TARGET_HOST=h SSH_RETRIES=3 DRY_RUN=false STEP_IDX=0 STEP_T0=0
C_BOLD="" C_CYAN="" C_OK="" C_RST="" DEPLOY_LOG=/dev/null
_log_file() { :; }; warn() { echo "warn: $*"; }; sleep() { :; }
fail() { echo "FAIL: $*" >&2; exit 1; }

failcount=0
check() { if "$@"; then :; else echo "FAIL: $CASE"; failcount=1; fi; }
reset() { rm -f "$T"/calls "$T"/in.*; echo "$1" > "$T/codes"; }
calls() { cat "$T/calls" 2>/dev/null || echo 0; }

CASE="a dropped connection is retried and the script is sent again in full"
reset "255 0"
rc=0; _ssh_script bash <<'S' >/dev/null || rc=$?
echo build
S
check test "$rc" -eq 0
check test "$(calls)" -eq 2
check cmp -s "$T/in.1" "$T/in.2"
check test "$(cat "$T/in.2")" = "echo build"

CASE="a command that failed on the host is not retried and its status is kept"
reset "1 0"
rc=0; _ssh_script bash <<'S' >/dev/null || rc=$?
cargo build
S
check test "$rc" -eq 1
check test "$(calls)" -eq 1

CASE="a connection that never comes up stops after SSH_RETRIES attempts"
reset "255"
rc=0; _ssh_script bash <<'S' >/dev/null || rc=$?
true
S
check test "$rc" -ne 0
check test "$(calls)" -eq 3

CASE="a plain _ssh command behaves the same"
reset "255 0"
rc=0; _ssh "mkdir -p /x" </dev/null || rc=$?
check test "$rc" -eq 0
check test "$(calls)" -eq 2

CASE="a failed step stops the deploy"
reset "1"
fake_build() { _ssh_script bash <<'S'
cargo build
S
}
out="$( ( run_step "Build and install" fake_build; echo AFTER ) 2>&1 )" && rc=0 || rc=$?
check test "$rc" -ne 0
check grep -q "Step 1 failed: Build and install" <<<"$out"
check test -z "$(grep -x AFTER <<<"$out" || true)"

[ "$failcount" -eq 0 ] && echo "ok: deploy-remote.sh retry and step handling (stub ssh; no host involved)"
exit "$failcount"
