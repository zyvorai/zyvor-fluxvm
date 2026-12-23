#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
# Static checks on deploy/apparmor/fluxvm: rules the Kairon node and
# storage=shared disks depend on must stay in both enforced profiles.
set -euo pipefail
PROFILE="$(cd "$(dirname "$0")/.." && pwd)/deploy/apparmor/fluxvm"
fail=0

# Prints the body of one profile.
body() { awk -v n="$1" '$1=="profile" && $2==n {p=1} p {print} p && /^}/ {exit}' "$PROFILE"; }

for prof in fluxctl fluxvm; do
    b="$(body "$prof")"
    [ -n "$b" ] || { echo "FAIL: profile $prof not found"; fail=1; continue; }
    # kairon-node image cache is read by FluxVM as the disk's backing file
    if grep -qE '^\s*/var/lib/kairon-node/image-cache/\*\* r?k?[rk]+,' <<<"$b"; then
        echo "ok:   $prof reads the kairon-node image cache"
    else
        echo "FAIL: $prof lacks /var/lib/kairon-node/image-cache/** rk"; fail=1
    fi
    # pause, resume and snapshot of a Cloud Hypervisor VM run `ch-remote`
    if grep -qE '^\s*/usr/local/bin/ch-remote Pix,' <<<"$b"; then
        echo "ok:   $prof may exec ch-remote"
    else
        echo "FAIL: $prof lacks an exec rule for /usr/local/bin/ch-remote (Cloud Hypervisor pause/resume fail with Permission denied)"; fail=1
    fi
    # image lock on a storage=shared disk
    if grep -qE '^\s*owner /\*\* rwk,' <<<"$b"; then
        echo "ok:   $prof allows file locks on owner files"
    else
        echo "FAIL: $prof lacks 'owner /** rwk'"; fail=1
    fi
done

# Detection runs `<tool> --version`; the enforced profile must let the daemon exec those tools.
b="$(body fluxctl)"
for t in podman k3s kubectl docker; do
    if grep -qE "^\s*/usr/(local/)?bin/\{[^}]*\b$t\b[^}]*\} rix," <<<"$b"; then
        echo "ok:   fluxctl may exec $t for its version probe"
    else
        echo "FAIL: fluxctl lacks an exec rule for $t (Studio would say version unknown)"; fail=1
    fi
done
# The daemon stops a VM by signalling its hypervisor; the hypervisor profile has to accept it.
hv="$(body fluxvm-hypervisor)"
[ -n "$hv" ] || { echo "FAIL: profile fluxvm-hypervisor not found"; fail=1; }
for daemon in fluxctl fluxvm; do
    if grep -qE "^\s*signal \(receive\) peer=$daemon," <<<"$hv"; then
        echo "ok:   fluxvm-hypervisor accepts signals from $daemon"
    else
        echo "FAIL: fluxvm-hypervisor lacks 'signal (receive) peer=$daemon'"; fail=1
    fi
done

# Native Linux containers: the daemon starts a container with `systemd-run` and stops it with `systemctl`, talks to systemd over its
# private socket / the system bus, and unpacks image layers (and copies a writable rootfs) with hard links. Without these rules every
# `--runtime container` start fails with "systemd-run: Permission denied" or "hard link ...: Permission denied" (found on Ubuntu 26.04).
for prof in fluxctl fluxvm; do
    b="$(body "$prof")"
    for rule in '/usr/bin/systemd-run rix,' '/usr/bin/systemctl rix,' '/run/systemd/private rw,' '/run/dbus/system_bus_socket rw,' \
                'dbus \(send, receive\) bus=system,' '/var/lib/fluxvm/ctr/\*\* l,' '/var/lib/fluxvm/instances/\*\* l,'; do
        if grep -qE "^\s*$rule" <<<"$b"; then
            echo "ok:   $prof has '${rule//\\/}' (native containers)"
        else
            echo "FAIL: $prof lacks '${rule//\\/}' (native containers cannot start)"; fail=1
        fi
    done
done

# Every VMM and storage tool the daemon starts is named by a `<tool>_binary` default in crates/fluxvm-core/src/config.rs
# (the code calls them through config, so grepping for `Command::new("...")` misses them: that is how ch-remote slipped
# through). Each one needs an exec rule in both daemon profiles, or the daemon gets "Permission denied" when it starts it.
CONFIG="$(cd "$(dirname "$0")/.." && pwd)/crates/fluxvm-core/src/config.rs"
for prof in fluxctl fluxvm; do
    python3 -I - "$PROFILE" "$CONFIG" "$prof" <<'PY' || fail=1
import os, re, sys
profile, config, name = sys.argv[1:4]
tools = sorted(set(re.findall(r'^\s*\w+_binary: "([^"/]+)"\.into\(\)', open(config).read(), re.M)))
if not tools:
    print("FAIL: found no *_binary defaults in config.rs (the check needs updating)"); sys.exit(1)
m = re.search(r"^profile %s .*?^}" % re.escape(name), open(profile).read(), re.S | re.M)
if not m:
    print("FAIL: profile %s not found" % name); sys.exit(1)
def expand(p):
    b = re.search(r"\{([^}]*)\}", p)
    if not b:
        return [p]
    return [r for alt in b.group(1).split(",") for r in expand(p[:b.start()] + alt + p[b.end():])]
have = set()
for line in m.group(0).splitlines():
    r = re.match(r"\s*(/\S+)\s+\w*x,\s*(#.*)?$", line)
    if r:
        have.update(os.path.basename(path) for path in expand(r.group(1)))
bad = [t for t in tools if t not in have]
for t in tools:
    if t in bad:
        print("FAIL: %s has no exec rule for %s (a *_binary default in config.rs; the daemon would be denied)" % (name, t))
    else:
        print("ok:   %s may exec %s" % (name, t))
sys.exit(1 if bad else 0)
PY
done

if command -v apparmor_parser >/dev/null 2>&1; then
    # -K: this check runs unprivileged, so it must not try to write the policy cache in /var/cache/apparmor
    apparmor_parser -QK "$PROFILE" && echo "ok:   apparmor_parser accepts the profile" \
        || { echo "FAIL: apparmor_parser rejected the profile"; fail=1; }
fi
exit $fail
