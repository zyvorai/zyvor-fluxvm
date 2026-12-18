# Uninstall FluxVM

Delete your VMs first (`fluxctl list`, then `fluxctl delete ID` for each), and [back up](backup-daemon.md) anything
you want to keep. The installer's uninstall removes what it installed and **keeps your images and state** on purpose.

> **Not verified end to end.** The clean-room run did not uninstall. This page follows the installer's `--uninstall` code
> and the README; try it on a spare host first if it matters.

## Linux, installed with the installer

```bash
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | bash -s -- --uninstall
# a service installed with --service: run it as root (or with sudo) so it can remove the unit
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | sudo bash -s -- --uninstall --service
```

`--dry-run` shows the plan without doing it. `--uninstall` removes:

- the links it made in `PREFIX/bin` (default `~/.local/bin`) and `PREFIX/share/fluxvm` (all installed versions);
- with `--service` (or when FluxVM's agent or central units exist): stops and disables the `fluxvm`, `fluxvm-agent` and
  `fluxvm-central` services (systemd or OpenRC), removes their unit files, `/etc/fluxvm/agent.env`, `/etc/fluxvm/agent.token`,
  `/etc/fluxvm/central.env`, and `/usr/local/bin/fluxctl` and `fluxvm-agent`.

It **keeps**: `/etc/fluxvm.toml`, `/etc/fluxvm/` (other files, for example TLS material and publish secrets), the users file,
`/usr/lib/fluxvm/bpf` (the eBPF objects you copied), and all state and images in `/var/lib/fluxvm`, `/var/lib/fluxvm-agent`
and `/var/lib/fluxvm-central`. QEMU and other packages that were installed as prerequisites stay too.

### Remove the rest

Only when you are sure (this deletes configuration, users, images and VM state):

```bash
sudo systemctl disable --now fluxvm 2>/dev/null || true
sudo rm -f /etc/systemd/system/fluxvm.service && sudo rm -rf /etc/systemd/system/fluxvm.service.d && sudo systemctl daemon-reload
sudo rm -rf /usr/lib/fluxvm /etc/fluxvm.toml /etc/fluxvm /etc/fluxvm-users.toml /var/lib/fluxvm /run/fluxvm
sudo rm -f /etc/apparmor.d/fluxvm && sudo apparmor_parser -R /etc/apparmor.d/fluxvm 2>/dev/null || true   # only if you installed the profile
```

If `bootstrap-host.sh` (source installs) created the bridge: `sudo ip link delete vmbr0`. It also installed distribution
packages, `cloud-hypervisor`, `ch-remote`, `firecracker` and `jailer` in `/usr/local/bin` and firmware in
`/usr/local/share/fluxvm`; remove those only if nothing else uses them.

## Linux, built from source

The README steps: stop and disable the service, remove `/etc/systemd/system/fluxvm.service`,
`/usr/local/bin/fluxctl` and `fluxvm-hypervisor`, `/usr/lib/fluxvm`, then `/etc/fluxvm.toml /var/lib/fluxvm /run/fluxvm` to
remove configuration, images and state. See the README section "Uninstall".

## Mac

```bash
fluxctl service uninstall                    # only if you installed the LaunchAgent
fluxctl agents                               # lists FluxVM LaunchAgents; remove ones you installed:
#   fluxctl docker agent uninstall, fluxctl kube agent uninstall, fluxctl node-agent uninstall ...
rm -rf ~/Library/Application\ Support/FluxVM ~/Library/Logs/fluxvm.log     # removes images and VM state
```

The state folder is shared with any other FluxVM engine on this Mac: keep it if you still use one. Then delete the
checkouts. The installer's `--uninstall` on a Mac also stops the LaunchAgent and removes its links; it never touches
`~/Library/Application Support/FluxVM`.

**FluxVM for Mac (the app):** stop the daemon in the app, quit, delete the app, and remove
`~/Library/Application Support/FluxVM for Mac/`, `~/Library/Logs/FluxVM for Mac/`,
`~/Library/Preferences/dev.zyvor.fluxvm-mac.plist` and the Keychain items `dev.zyvor.fluxvm-mac.admin-token` and
`dev.zyvor.fluxvm.licence` if you saved a token or licence key. VMs and images belong to the engine and are not removed
with the app ([install-macos.md](install-macos.md)).

There is no Homebrew formula to uninstall any more; an old `brew install` is removed with `brew uninstall` / `brew services stop`
(withdrawn after 0.4.21).
