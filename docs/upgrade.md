# Upgrade FluxVM

Upgrading is "run the installer again". This page adds what to save first, what the installer leaves alone, what you
must do by hand on a Linux service, and how to go back.

> **Not verified end to end.** The clean-room run installed FluxVM; it did not upgrade it. The steps below come from the
> installer's documented behaviour and the repository's service files. Try an upgrade on a spare host first if the host matters.

## Before you start

1. Read what changed: the [CHANGELOG](https://github.com/zyvorai/zyvor-fluxvm/blob/main/CHANGELOG.md) (the *Unreleased* section
   describes `main`), and the "Upgrading" table in the [README](https://github.com/zyvorai/zyvor-fluxvm#upgrading).
   [Which version has what](install.md#which-version-has-what) lists what each release lacks.
2. **Back up** the configuration and state: [Back up the daemon](backup-daemon.md). At minimum `/etc/fluxvm.toml`, the users file,
   the state directory and `<state_dir>/studio-sessions.json`.
3. Note what runs: `fluxctl list` and `fluxctl ps`.

## Linux

```bash
# 1. the installer (idempotent: the old version stays on disk, nothing is overwritten except the links)
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | sudo bash -s -- --version 0.4.35   # or the newer one
fluxctl --version
```

Pin a version with `--version X.Y.Z`; without it the installer takes the newest **published** release. (On the install
command: the `zyvorai.github.io` URL returned 404 when tried; the `raw.githubusercontent.com` URL above works. See
[install.md](install.md).)

### Linux service

Re-running the installer does not replace the files the systemd service runs (documented for the 0.4.x installers). Check
which binary the unit starts, then update it, the unit and the eBPF objects:

```bash
systemctl cat fluxvm | grep ExecStart                    # usually /usr/local/bin/fluxctl --config /etc/fluxvm.toml serve
CUR=/root/.local/share/fluxvm/current                    # as root; for a user install: ~/.local/share/fluxvm/current
sudo install -m 0755 $CUR/bin/fluxctl /usr/local/bin/fluxctl
sudo install -m 0644 $CUR/share/systemd/fluxvm.service /etc/systemd/system/fluxvm.service
sudo sh -c "mkdir -p /usr/lib/fluxvm/bpf && cp $CUR/lib/bpf/*.o /usr/lib/fluxvm/bpf/"      # the glob must run as root
sudo systemctl daemon-reload
sudo systemctl restart fluxvm
```

If you added a drop-in (for example the AppArmor one, [install.md#apparmor](install.md#apparmor)), `daemon-reload`
keeps it. If you use the AppArmor profile, reinstall and reload it too:
`sudo install -m 0644 deploy/apparmor/fluxvm /etc/apparmor.d/fluxvm && sudo apparmor_parser -r /etc/apparmor.d/fluxvm`.

The unit sets `KillMode=process` and `RuntimeDirectoryPreserve=yes`, so running VMs (QEMU and the other runners) survive
`systemctl restart fluxvm` and are re-attached. A unit from before that change does not: install the new unit **before**
the restart ([README, Upgrading](https://github.com/zyvorai/zyvor-fluxvm#upgrading)). Replacing only the binary is not
enough.

### Check

```bash
curl -s http://127.0.0.1:7788/readyz          # ok:true
sudo fluxctl --config /etc/fluxvm.toml doctor
fluxctl ps                                    # the VMs you noted are still there
```

Sign-in survives a restart by default: open sessions and the signing key are in `<state_dir>/studio-sessions.json`
(`auth.persist_sessions`; needs FluxVM 0.4.36 or newer, not yet released; on main). Lockouts are in memory and are cleared by a restart.

### What is kept

| Kept | Where |
|---|---|
| Older versions, for rollback | `~/.local/share/fluxvm/<version>` (root: `/root/.local/share/fluxvm/<version>`) |
| Your configuration: the installer never overwrites an existing `/etc/fluxvm.toml` | `/etc/fluxvm.toml` |
| Users and API tokens | `auth.users_file` (for example `/etc/fluxvm-users.toml`), `[[auth.tokens]]` in the config |
| VMs, disks, images, snapshots, backups, the audit log, Studio sessions | `/var/lib/fluxvm` |
| Fleet node and central state | `/var/lib/fluxvm-agent`, `/var/lib/fluxvm-central` |

New config keys appear in `config.example.toml` of the new version (`share/config.example.toml` in the package); the
installer does not merge them. `fluxctl config check` lints your file (typos, dead settings, weakened protections).

## Pin or roll back

```bash
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | sudo bash -s -- --version 0.4.34
```

If that version is already on disk this is a relink. Then repeat the "Linux service" block with the older `current`,
and restart. Reverting across a version that changed the config format needs your pre-upgrade backup of
`/etc/fluxvm.toml`. To free space: `rm -rf ~/.local/share/fluxvm/<old>` for a version `current` does not point at.

## Mac

There is no prebuilt macOS engine package ([getting started](getting-started.md#mac)). To upgrade an engine you built:
`git pull` in the checkout, rebuild with `cargo build -p fluxctl -p fluxvm-usernet`, and restart the daemon you run
(`fluxctl service` for the LaunchAgent, see [studio-access.md](studio-access.md#macos)). The separate FluxVM for Mac app is
updated by installing a newer app release; it bundles its own engine (0.4.21 in app 0.1.1). Not verified here.

## Many nodes

Use the pull installer, signed releases and waves: [fleet-install.md](fleet-install.md).
