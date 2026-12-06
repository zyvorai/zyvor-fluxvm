# 16 Doctor and troubleshooting

**Goal:** find the problem fast.

## The doctors

| Command | Checks |
|---|---|
| `fluxctl vz doctor` | what VMs need on this Mac ([01](01-install.md#check-the-mac)) |
| `fluxctl doctor` | the whole setup, one green, yellow or red line each |
| `fluxctl doctor --host-only` | prerequisites without the daemon |
| `fluxctl mac doctor` | macOS guests ([09](09-macos-guests.md)) |
| `fluxctl mac host headless-check` | unattended use and restores ([07](07-suspend-and-restore.md)) |
| `fluxctl kube doctor` | a k3s cluster (not run on a cluster while writing this) |

```bash
fluxctl doctor --host-only
```

```console
ok    binaries               all found
ok    vz runner              /Users/you/.../fluxvm-vz-runner has the virtualization entitlement
ok    memory                 16384 MiB total, about 12288 MiB available to VMs after headroom
ok    login session          a user is logged in and the screen is unlocked
skip  launch agents          no FluxVM LaunchAgent is installed
ok    disk                   70.4 GiB free under /Users/you/Library/Application Support/FluxVM
skip  client entries         no MCP client or LaunchAgent entry found

0 failed, 0 warning(s)
```

The full `fluxctl doctor` prints lines like these (locked screen):

```console
green   Virtual machines: This machine can start virtual machines.
red     Login session and heat: A security setting on Mac gets in the way of unattended use (screen lock) (and 4 more in this area)
        -> this is a security choice; FluxVM never changes FileVault, automatic login or the screen lock
yellow  Docker context: There is no `fluxvm` docker context yet. Create it to use `docker --context fluxvm ...`.
```

A red "screen lock" line is expected on a personal Mac. `--fix` applies safe fixes, including client entries and
possibly a docker context; read the list first. **`--fix` was not run while writing this.** See [doctor](../../doctor.md).

## Check your files

```bash
fluxctl vm-spec check my-vm.json
fluxctl config check /path/to/fluxvm.toml
fluxctl config path
```

For example:

```console
warning catalog.path  /Users/you/.../catalog.json does not exist: the catalog is empty until it does
        fix: add an entry with `fluxctl catalog add`, or fix the path
```

## Explain an error

```bash
fluxctl explain VM_PROTECTED
fluxctl explain 429
fluxctl explain --list
```

```console
VM_PROTECTED (fluxctl)
  A VM was not deleted because it is protected.
what to do:
  - remove the protection: `fluxctl unprotect NAME`, then delete it
```

## Logs

| What | Where |
|---|---|
| daemon | the terminal running `fluxctl serve` |
| a VM's serial console | `console.log` in its workspace (`fluxctl get NAME`, field `log_path`) |
| the runner | `vz-runner.log` in the workspace |
| userspace gateway | `usernet.log` in the workspace |

## Support bundle

```bash
fluxctl support-bundle --list                     # shows what would be included, writes nothing
fluxctl support-bundle --out ~/fluxvm-bundle.tar.gz --yes
```

```console
The support bundle will hold 13 files:
  README.txt  (402 bytes)
  versions.json  (330 bytes)
  cluster-health.json  (6483 bytes)
  config-effective.json  (5884 bytes)
  host.txt  (7216 bytes)
  logs/daemon.log  (261826 bytes)
  ...
Support bundle written: /Users/you/fluxvm-bundle.tar.gz (16 KiB)
Review before sharing; secrets are removed but check for anything private.
```

Nothing is uploaded. Read it before you send it.

## Common problems

| Symptom | Cause and fix |
|---|---|
| Restore, fork, warm start refused | Locked or absent login session ([07](07-suspend-and-restore.md)) |
| `Address already in use` on a forward | Port taken, for example by AirPlay (5000), or by a clone made up to 0.4.26-rc.2 ([06](06-snapshots-clone-fork.md#clone)) |
| `no VM with id, name, or id prefix` | The message ends with where it looked (a server URL or a state directory). If that is not the daemon you meant, check `--server`, `--context`, `--state-dir` and `FLUXVM_CONFIG`. Older builds: [01](01-install.md#a-second-separate-daemon) |
| `this command is not available with --server` | Run it on the daemon's Mac without `--server` |
| `exec` or `ping` fails | The guest has no agent; use `ssh` |
| Fork refused | Needs `apple.usernet` or `mode: none` |
| `qemu-img: No such file or directory` | `brew install qemu` for backups and qcow2 |
| `fluxvm-usernet not found` | Build it ([01](01-install.md#build-from-source)) |
| vmnet or bridged unavailable | The ad hoc signature lacks the entitlement |

More: [troubleshooting](../../troubleshooting.md), [operations](../../operations.md),
[diagnostics bundle](../../diagnostics-bundle.md), [FAQ](../../faq.md).

Next: [17 Cleanup](17-cleanup.md)
