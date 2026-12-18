# Back up the FluxVM daemon

What to copy so you can rebuild a host, or roll back an upgrade. This page is about the **daemon's own files**. Backing up
a VM's disk is a different job: `fluxctl backup ID --all-disks --compress` (live when the VM runs; see
[operations.md](operations.md#day-2-vm-operations)), scheduled snapshots and [backup verification](backup-verify.md). Backing up a k3s
cluster: [kube-backups.md](kube-backups.md).

Nothing here was exercised by the clean-room install run; it is derived from the config, the Studio-access page and the
paths the docs name. Check each path against your own config before relying on it (`grep -E 'state_dir|users_file|cert|key' /etc/fluxvm.toml`).

## What to back up

| What | Default path (Linux) | Notes |
|---|---|---|
| The host config | `/etc/fluxvm.toml` | Holds `[[auth.tokens]]` in plain text once you add tokens, so keep it **mode 0600** and treat the backup like a secret. A backup of this file is the only record of a token value: the daemon stores no hashed form |
| The users file (`auth.users_file`) | `/etc/fluxvm-users.toml` (mode 0600) | Studio logins: names, roles, tenants, argon2id hashes. Written by `fluxctl user` (needs FluxVM 0.4.36 or newer; not yet released; on main). Without it, nobody can sign in with a password |
| The state directory (`state_dir`) | `/var/lib/fluxvm` | VM records and disks, images, volumes, templates, the audit log, scheduled-backup state. Large. See below |
| `studio-sessions.json` | `<state_dir>/studio-sessions.json` (mode 0600) | The Studio session signing key and open sessions (`auth.persist_sessions`). Not needed for a restore (people sign in again), but **protect any copy**: whoever can read it can forge a session |
| TLS certificates and keys | the `[tls] cert` / `key` / `client_ca` paths, for example `/etc/fluxvm/tls.crt`, `tls.key` (0600) | Needed if the daemon terminates TLS itself. A proxy has its own (Caddy: its data dir) |
| Publish secrets | `/etc/fluxvm/` | `fluxctl studio publish` writes the service token (`studio-service-token-<name>`, mode 0600) and related files here |
| Fleet files | `/var/lib/fluxvm-agent`, `/var/lib/fluxvm-central` (central's operator token is in `operator-token`), `/etc/fluxvm/agent.env`, `agent.token` | Only if this host runs a fleet node agent or central |
| eBPF objects | `/usr/lib/fluxvm/bpf` | Reproducible from the package (`lib/bpf`); no need to back up |
| Optional: the AppArmor profile and unit drop-ins | `/etc/apparmor.d/fluxvm`, `/etc/systemd/system/fluxvm.service.d/` | Only if you changed them |

macOS: the config is `~/.config/fluxvm/config.toml` (the default) and the state is under
`~/Library/Application Support/FluxVM`; the users file sits next to the config.

## How

For a consistent copy of state, stop VMs you care about (or use `fluxctl backup` for their disks), then stop the daemon
briefly. VMs survive a daemon restart on Linux (the unit keeps `/run/fluxvm`), so a short stop does not stop them:

```bash
sudo systemctl stop fluxvm
sudo tar --xattrs -czpf /backup/fluxvm-config-$(date +%F).tar.gz /etc/fluxvm.toml /etc/fluxvm-users.toml /etc/fluxvm 2>/dev/null
sudo tar --xattrs -czpf /backup/fluxvm-state-$(date +%F).tar.gz -C / var/lib/fluxvm
sudo systemctl start fluxvm
sudo chmod 600 /backup/fluxvm-*.tar.gz        # they contain tokens and password hashes
```

`state_dir` can be large (images and disks). If you only want settings and logins, skip the state tarball and rely on
`fluxctl backup` for VM disks and on re-downloading images. A `config.toml` plus the users file rebuilds the access setup.

## Restore

1. Install the same FluxVM version ([upgrade.md](upgrade.md), `--version`).
2. Put back `/etc/fluxvm.toml` and the users file with the same modes, and `/var/lib/fluxvm`.
3. `sudo systemctl restart fluxvm`, then `curl -s http://127.0.0.1:7788/readyz` and `fluxctl doctor`.

Restoring only the config and users file gives you the same sign-ins on an empty host.

## Not in the backup, on purpose

Passwords are never stored in clear text, and token values appear only in the config. If a backup could have leaked, rotate
the tokens (`fluxctl token rotate NAME`) and reset passwords (`fluxctl user passwd NAME`); both need FluxVM 0.4.36 or newer
(not yet released; on main).
