# From install to production: the whole path on one page

A map for someone new to FluxVM: install it, run it, drive it, test it, debug it and take it to production. Each step
gives the shortest working commands and links to the page that has the details. Where a step differs by platform, both
paths are shown.

## 1. Install

| You have | Do this | Details |
|---|---|---|
| Linux x86_64 (arm64 is experimental) | `curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh \| bash` (add `--dry-run` first to see what it changes; `--version X.Y.Z` pins) | [install.md](install.md) |
| Several Linux machines | `install.sh --server` on the first, `install.sh --join URL` on the others | [install.md](install.md) |
| Linux, offline | Populate a mirror and set `FLUXVM_RELEASE_BASE=file:///path`, then run `install.sh` | [install.md](install.md) |
| Apple silicon Mac | Build from source (`cargo build -p fluxctl`), or use the FluxVM for Mac app. The Homebrew formula and prebuilt macOS tarballs were withdrawn after 0.4.21. | [macos.md](macos.md), [install-macos.md](install-macos.md) |
| Source build on Linux | Clone the repo and the sibling `guestkit` checkout at `packaging/guestkit.ref`, then `sudo ./scripts/bootstrap-host.sh vmbr0` and `cargo build --release` | [getting-started.md](getting-started.md) |

Releases are tarball-only: there is no `.deb` or `.rpm` ([linux-package.md](linux-package.md)).

Guests are separate: a stock cloud image has no FluxVM agent, so `exec` and `ping` need an agent-ready guest image
([guest-images.md](guest-images.md)), or SSH.

Check the host before and after installing:

```bash
./scripts/preflight.sh      # Linux: KVM, cgroup v2, tun, vhost-net, eBPF objects
fluxctl doctor              # any host: daemon, binaries, disk, /dev/kvm, cgroups, login session on a Mac
fluxctl doctor --fix        # applies the fixes that are safe to apply for you
```

On a Mac, `fluxctl apple status` gives the same check in plain English ([mac-ux.md](mac-ux.md)).

## 2. Run

```bash
fluxctl serve                         # the daemon; API on 127.0.0.1:7788. Linux service installs start it for you.
fluxctl dashboard                     # opens FluxVM Studio (the web UI)
```

Studio asks for a bearer token. It is an `[[auth.tokens]]` entry in `/etc/fluxvm.toml` on the daemon's machine, or, for a
fleet, `<state-dir>/operator-token` on central. The login screen explains this under "Where do I get this token?".

Create a first VM from a spec (Linux, see the worked example in the README) or through the API (Mac):

```bash
sudo fluxctl --config /etc/fluxvm.toml create --spec /var/lib/fluxvm/qemu.json
fluxctl list
```

## 3. Command it

```bash
fluxctl exec <id> -- hostname          # run a command; exit code is the command's
fluxctl copy-to <id> ./f /etc/f        # and copy-from
fluxctl pause <id> && fluxctl resume <id>
fluxctl backup <id> --all-disks --compress
fluxctl vm clone <stopped-id> web-2
fluxctl events -f                      # live lifecycle stream
fluxctl context add lab --server http://10.0.0.5:7788 --token "$TOKEN" && fluxctl context use lab   # drive a remote daemon with the same verbs
```

More: [getting-started.md](getting-started.md#linux) (day-2 verbs), [operations.md](operations.md) (everything
else), `fluxctl --help`, and `fluxctl completions` for shell completion. The same operations are in Studio and over MCP
(`fluxctl mcp serve`, [mcp.md](mcp.md)) and the REST API ([api.md](api.md)). Mac guests and fleets:
[macos-containers.md](macos-containers.md), [mac-cloud.md](mac-cloud.md).

## 4. Test

| What | Command |
|---|---|
| The code | `cargo test --workspace` (Linux; some tests need `localhost` in `/etc/hosts`) |
| Is this host ready? | `./scripts/preflight.sh`, `fluxctl doctor` |
| A feature on real VMs | the `scripts/test-*.sh` live scripts; see [operations.md](operations.md#testing-networking-and-lifecycle-end-to-end) |
| The Mac backend | `scripts/vz-*-live-test.sh` and `scripts/macos-*-live-test.sh`, one at a time (they share a port); needs Apple silicon and an unlocked screen |
| A fleet or Kubernetes | [tutorial-mac-fleet-k3s.md](tutorial-mac-fleet-k3s.md) and the `scripts/test-kube-*.sh` scripts |

Live scripts start their own daemon with a private state directory. On a host that already runs a daemon, give them a
private `pin_root` and BPF meta root so they do not treat the other daemon's VMs as orphans.

## 5. Debug

Start with the cheapest tool and work down:

1. `fluxctl doctor` names the failing check and, usually, the fix.
2. `fluxctl explain CODE` (or `explain --list`) looks up any error code printed by `fluxctl` or Studio, such as
   `DAEMON_DOWN` or `MAC_SSH_KEY_REFUSED`.
3. `fluxctl events -f` shows what the daemon is doing to a VM, live.
4. `fluxctl serial <id>` opens a QEMU guest's serial console (Ctrl-] quits). The daemon log is the unit's journal
   (`journalctl -u fluxvm`) or, on a Mac, `~/Library/Logs/fluxvm.log`.
5. `fluxctl support-bundle` writes a redacted archive to share with support. `--list` shows what it would contain and
   `--yes` skips the prompt ([support-bundle.md](support-bundle.md)).

Common failures by symptom: [troubleshooting.md](troubleshooting.md) (installing, mTLS, the daemon on a Mac, guests and
images, exit codes). Exit codes: 0 success, 1 an error or a failing `doctor` check; the command's own status for `exec`.

## 6. Production

Work through [PRODUCTION.md](PRODUCTION.md), the host-local production bar for the control plane, compute, images and
storage, network, Kubernetes and fleet. In short:

- **Auth on.** Require tokens (`[[auth.tokens]]`, read-only tokens for read paths), put the API behind TLS, and use mTLS
  for fleet joins ([troubleshooting.md](troubleshooting.md#linux-hosts-the-pull-installer-and-mtls)).
- **Pin the version.** `install.sh --version X.Y.Z`; upgrade by running the installer again (the old version is kept);
  roll back to the previous one ([install.md](install.md#upgrade-pin-roll-back-uninstall)).
- **Back up and verify.** Scheduled snapshots and `fluxctl backup`, then prove restores work
  ([backup-verify.md](backup-verify.md)).
- **Watch it.** Prometheus alerts for fleets and Macs are in `deploy/prometheus/` ([mac-integrations.md](mac-integrations.md)).
- **Know the gaps.** PRODUCTION.md ends with what not to call done yet; read it before you promise anything.
