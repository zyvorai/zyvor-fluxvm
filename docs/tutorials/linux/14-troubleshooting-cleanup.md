# 14. Troubleshooting and cleanup

**Goal:** find the cause of a problem, collect evidence, and remove everything this tutorial made.

## First steps

```bash
fluxctl --version
fluxctl doctor                      # or: doctor --host-only
fluxctl config check
fluxctl config path
fluxctl vm-spec check my-vm.json
fluxctl get my-vm                   # status, pid, workspace, log_path
fluxctl logs my-vm --lines 100      # guest console
fluxctl -o table audit ls --result failed --limit 10
fluxctl explain --list              # error codes; `fluxctl explain CODE` for causes and fixes
```

The `FluxVM:` row of `fluxctl status` asks the daemon (`GET /healthz` on `listen`); the other rows summarise the config
and this host. Builds up to 0.4.26-rc.2 print `FluxVM: OK` with no daemon running: there, verify with
`fluxctl healthz`.

## Symptoms

| Symptom | Likely cause | What to do |
|---|---|---|
| permission denied under `/var/lib/fluxvm` | no private config in this shell | `export FLUXVM_CONFIG=...` (chapter 02) |
| `failed to create cgroup for VM` (warning) | not root | expected unprivileged; limits and per-VM stats are unavailable |
| `network policy ... NOT enforced` (warning) | user NAT | use `tap` with a working dataplane if you need policy |
| `state_dir is too long` on create or start | `state_dir` is longer than 48 characters (43 for Firecracker) | use a shorter `state_dir` |
| VM `running`, SSH never answers | still booting, or QEMU exited later | `ps -p <pid>`, `fluxctl logs`, `fluxctl serial` |
| `QEMU exited during startup` ... `Could not set up host forwarding rule` | host port in use (up to 0.4.26-rc.2 often by a clone) | stop the other VM or change the port |
| `qemu-img: Use the --shrink option` on create | `disk_size_gib` below the image size | raise it |
| `launching guestfs: I/O error: Permission denied` | guest agent injection without root | remove `agent`, or use an image that has it and a root daemon |
| `spawning virtiofsd ... No such file` | `virtiofsd` not installed, or installed in an unusual place | install it, or set `virtiofsd_binary` |
| `spawning firecracker ... No such file` | backend not installed | install it, or use `qemu` |
| `fluxctl run` stuck on `waiting for the guest's address` (up to 0.4.26-rc.2) | no loopback SSH forward on Linux | upgrade, or add `-p 127.0.0.1:PORT:22` |
| `guest agent is not enabled for this VM` | spec has no `agent` | use `ssh`, or see chapter 04 |
| live backup fails with `QMP ... timed out` | slow disk (releases up to 0.4.26-rc.2 gave saving the memory only 120 s) | `fluxctl resume` if the VM is paused, then retry or back up while stopped |
| a VM vanishes | its `ttl_seconds` expired | check `fluxctl -o table events` |

More cases: [troubleshooting reference](../../troubleshooting.md), [doctor](../../doctor.md),
[crash recovery](../../crash-recovery.md).

Exit codes (from `fluxctl --help`): 0 success, 1 error, 2 usage error. For `run`, `sandbox run`, `fleet exec` and
`agent exec` the guest command's status is passed through. The help lists `ssh` there too, but it currently returns 1 on a
failed remote command.

## Support bundle

```bash
fluxctl support-bundle --list                       # show what would go in; writes nothing
fluxctl support-bundle --out $T/support.tar.gz -y
```

The list includes versions, cluster health, instances, the effective configuration, host facts and VM console logs. Secrets
are removed and nothing is uploaded. Daemon logs are included only if your user can read them. **Open the archive and look
before you send it to anyone.** (The `--list` form was run; writing the archive was **not run while writing this**.) See
[support bundle](../../support-bundle.md).

## Cleanup

```bash
fluxctl port-forward --list                  # stop any forwards:  fluxctl port-forward <vm> --stop
fluxctl pool list                            # fluxctl pool delete <name>
fluxctl list
fluxctl delete <vm>                          # for each; unprotect protected ones first
fluxctl backups                              # fluxctl backup-delete <name>
fluxctl context list                         # fluxctl context delete <name>
```

Stop `fluxctl serve`, `fluxvm-agent central` and `fluxvm-agent node` with Ctrl-C. `ssh-agent` started for chapter 04 ends
with `ssh-agent -k`.

Stopping the daemon does **not** stop VMs. Check that nothing from the tutorial is still running before deleting its
files:

```bash
ps -eo pid,args | grep '[f]luxvm-tutorial'
rm -rf "$T"
unset FLUXVM_CONFIG FLUXVM_TOKEN CENTRAL_URL FLUXVM_AGENT_TOKEN RUST_LOG
```

If you added an MCP entry, remove it with `fluxctl mcp uninstall <client>`.

## Uninstall FluxVM

For an install made by the script:

```bash
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | bash -s -- --uninstall
```

It removes the links it created and `~/.local/share/fluxvm`. VM images and state are not touched. **Not run while writing
this.** A systemd service you installed by hand must be disabled and removed by hand.

Back to the [chapter list](README.md).
