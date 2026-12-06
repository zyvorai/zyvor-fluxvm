# Mac, made easy: `apple status` and `mac-fleet init`

Two front-door commands for the Mac workflow, on top of [macos-containers.md](macos-containers.md),
[mac-fleet-quickstart.md](mac-fleet-quickstart.md) and [apple-k3s.md](apple-k3s.md). They run the same commands you would type
yourself; they add no new way to touch a Mac. The guided first run is `fluxctl mac quickstart` and the one-screen command list is
`fluxctl mac cheatsheet` (see [tutorial-mac-fleet-k3s.md](tutorial-mac-fleet-k3s.md)).

> **Status.** Unit-tested with a fake command runner and a fake person. **Not run against a real daemon, macOS guest, k3s cluster or
> fleet.**

## `fluxctl apple status`

`fluxctl apple` is the umbrella: `status` (the default), and `quickstart` and `cheatsheet`, which run `fluxctl mac quickstart` and `fluxctl mac cheatsheet`.

```
This Mac         ok, 1 warning
  warn filevault: FileVault is on
       fix: ...
macOS instances  1 of 2 slots in use
  ci-1               running    macos-base:latest
Templates        1 (21.0 GB)
  macos-base:latest                 21.0 GB  local
k3s clusters     1
  dev          ready         2/2 nodes  v1.31.4+k3s1  api 127.0.0.1:16443
Fleet            2 Macs in fleet.yaml, 1 unreachable
  HOST  STATE ...

Next:
  fluxctl mac-fleet doctor -f fleet.yaml    (unreachable Macs: fluxctl explain MAC_SSH_KEY_REFUSED)
```

It runs `mac doctor`, `mac ps -a`, `mac images` and, when an inventory exists (`-f FILE`, else `./fleet.yaml`, else
`~/.config/fluxvm/fleet.yaml`), `mac-fleet status --json` (ssh; `--no-fleet` skips it). The k3s journals are read from
`~/.fluxvm/apple-k3s` (`$FLUXVM_APPLE_K3S_HOME`), so the cluster line shows the phase and joined nodes, not live health: use
`fluxctl kube apple status NAME` for that. `--json` has the same facts plus `next`.

## `fluxctl mac-fleet init`

Writes the inventory that `mac-fleet apply` reads.

```bash
fluxctl mac-fleet init admin@mini-1.local admin@mini-2.local --output fleet.yaml --k3s
fluxctl mac-fleet init --from-ssh-config --match 'mini-*' --yes
fluxctl mac-fleet init                                   # on a terminal: asks for Macs, user, registry, k3s
```

From `~/.ssh/config` it takes each concrete `Host` (not `*`, `?`, `!` patterns, not `Match` blocks) with its `HostName`, `User`, `Port`
and first `IdentityFile`. The text is parsed back with the real inventory parser before anything is written, so `apply` accepts it. It
refuses to overwrite a file without `--force` (`--stdout` prints instead). The join token is only ever a `token_file` path.

## Errors you can look up

`fluxctl explain CODE` knows three more failures of this workflow (the rest are in `mac_errors.rs`, listed by `fluxctl explain --list`):

| Code | Meaning |
|---|---|
| `MAC_SSH_HOSTKEY_UNKNOWN` | a Mac's host key is not in known_hosts (they are pinned) |
| `MAC_SSH_KEY_REFUSED` | the Mac refused your key (`ssh-copy-id`, `--identity`) |
| `KUBE_APPLE_NO_CLUSTER` | no `kube apple` cluster of that name on this Mac |

`MAC_SLOTS_FULL` and `MAC_SSH_HOSTKEY_CHANGED` are accepted as aliases of `MAC_SLOT_LIMIT` and `SSH_HOSTKEY_MISMATCH`.
