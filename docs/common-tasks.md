# Common tasks and upgrading

Everyday commands, and behaviour that changed on main.

[Back to the README](https://github.com/zyvorai/zyvor-fluxvm/blob/main/README.md)

## Common tasks

### Drive VMs

```bash
sudo fluxctl create --spec examples/qemu.json     # boot a VM from a JSON spec (edit the image and key first)
fluxctl list                                      # every VM, every backend
fluxctl exec <id> -- hostname                     # run a command through the guest agent
fluxctl pause <id> && fluxctl resume <id>
fluxctl delete <id>                               # or set ttl_seconds and walk away
```

`fluxctl exec` prints JSON and **exits with the guest command's status**: 124 if it timed out, 128 plus the signal number if a signal killed it (255 with an older guest agent), 1 if it was not run. Against another host, `fluxctl context add lab --server http://HOST:7788 --token TOKEN`, then `fluxctl context use lab`; the core VM verbs go over REST ([API](api.md)).

### Let a user-mode guest reach the network (Linux)

```bash
sudo fluxctl network egress-set <id> --mode allowlist --allow 0.0.0.0/0:tcp/443 --allow 0.0.0.0/0:udp/53
sudo fluxctl network egress-observed <id>         # what was refused
sudo fluxctl network egress-suggest <id> --apply  # allow it
```

Modes are `loopback` (default), `allowlist`, `audit` and `open`. Node-wide defaults and the config keys: [QEMU egress](qemu-egress.md). Pass `--config` as you did for `create`.

<a id="coming-from-lima-or-docker"></a>

### Coming from Lima or Docker (Mac)

| I want to… | Run | More |
|---|---|---|
| get a throwaway Linux VM and a shell | `fluxctl run` | [Quick start](macos.md#quick-start) |
| describe several VMs in one file | `fluxvm.toml`, then `fluxctl up` and `fluxctl down` | [Stacks](macos-stacks.md) |
| use `docker build` and Compose | `fluxctl docker up --share ~/work`, then `eval "$(fluxctl docker env)"` | [Docker engine](docker-engine.md) |
| run each container in its own VM | `fluxctl sandbox run alpine:3.22 --rm -- echo hi` | [Container sandboxes](oci-sandboxes.md) |
| guard a VM against deletion, see disk use, clean up | `fluxctl protect dev`, `fluxctl df`, `fluxctl prune` (needs the daemon) | [Housekeeping](housekeeping.md) |

- **There are two Docker sockets.** `fluxctl docker up` runs a real `dockerd` in one VM, so `build`, Compose, bind mounts, volumes and networks work. FluxVM's own `docker.sock` puts each container in its own VM and has no Compose, bind mounts, named volumes or user-defined networks ([what it supports](docker-engine.md#what-the-built-in-dockersock-supports)).
- **Only folders you share exist in the guest.** For the Docker engine, shares are fixed when its VM is created.

### Kubernetes on a Mac

```sh
fluxctl kube up                 # create or start a k3s cluster in a VM and write a kubeconfig
fluxctl kube reach              # every way to reach it from the Mac, and the fix for a missing one
fluxctl kube explain            # why the cluster is unhealthy and the command to run (unit-tested only)
fluxctl kube doctor             # VPN, DNS, disk, clock and failing pods
fluxctl kube open mailpit       # open a published service, after `fluxctl kube add mailpit`
```

Apple silicon only. Restoring a sleeping cluster needs an unlocked screen, and pod routes (`kube route --install`) need `sudo`. Checkpoints and undo, `*.localhost` names, services such as `kube add postgres` and the opt-in network extras: [Kubernetes on a Mac](kubernetes-on-mac.md). On Linux, see the [operator](kubernetes-operator.md). A cluster of several VMs or several Macs: [Cluster guide](cluster-guide.md).

<a id="kubernetes-crdoperator"></a>

### Sandboxes and AI agents

```bash
fluxctl mcp install claude-code --allow-write     # register `fluxctl mcp serve` with an MCP client
```

Read tools are served by default; `--allow-write` adds the ones that change things. [MCP](mcp.md) · [agent sessions](agent-platform/README.md) · [sandboxes and procbox](agent-sandbox-gaps.md) · [Mac sandboxes](macos-sandboxes.md) · [fork demo](https://github.com/zyvorai/zyvor-fluxvm/blob/main/examples/agent-sandbox-demo/README.md) · [host Metal/MLX inference](host-inference.md). A skill folder for coding agents is in [skills/](https://github.com/zyvorai/zyvor-fluxvm/blob/main/skills/README.md).

<a id="your-own-mac-cloud"></a>

### Several Macs

`fluxvm-agent central` (built from source) places each `vz` request on the Mac that fits, with tenants, leases and a web console. It has been tested against simulated Macs, not a real multi-Mac fleet. [Cluster guide](cluster-guide.md) (1, 4 and 10 Mac minis) · [Mac cloud](mac-cloud.md) · [tenancy](mac-cloud-tenancy.md) · [run it](mac-cloud-operations.md) · [`fluxctl fleet`](fluxctl-fleet.md).

## Upgrading

Behaviour that changed on `main` since 0.4.21. The [CHANGELOG](https://github.com/zyvorai/zyvor-fluxvm/blob/main/CHANGELOG.md) has the full list.

| Change | What to do |
|---|---|
| `fluxvm.service` now keeps `/run/fluxvm` across a restart, so running QEMU VMs stay controllable after a daemon upgrade | Install the new unit file and run `sudo systemctl daemon-reload` before the next restart; replacing only the binary is not enough ([CHANGELOG](https://github.com/zyvorai/zyvor-fluxvm/blob/main/CHANGELOG.md)) |
| `fluxctl exec`, `qga exec`, `qga powershell`, `qga firewall-open`/`firewall-close` and `fleet exec`/`run` exit with the guest command's status (they could exit 0 on failure) | Scripts under `set -e` that read `exit_code` from the JSON need `\|\| true` |
| The QEMU egress filter loads again on newer toolchains, so on hosts where it silently failed, user-mode guests are now limited to loopback | [Set a policy](qemu-egress.md#after-an-upgrade) and restart VMs that were already running |
| LaunchAgents now carry the `--config`, `--state-dir`, `--server` and `--context` of the install command, and never a token | Run each agent's `install` again; put a token in a context first ([details](apple-k3s.md#what-an-installed-agent-is-told)) |
| A Kali VM keeps its network after a stop and start; Kali VMs created earlier keep the old seed | Create them again, or enable `netplan-configure.service` in the guest ([how](macos.md#how-it-works)) |
| Memory snapshots of Kali guests on a Mac could not be restored | Create Kali VMs made earlier again ([why](macos.md#snapshots)) |
| Fixes to how a Mac sandbox is seeded and addressed | Recreate VMs made by earlier versions ([which guest the daemon talks to](macos.md#which-guest-the-daemon-talks-to)) |

Coming from a version before 0.4.21 with mTLS: read the [upgrade notes](auth-oidc-mtls.md#upgrading-to-0421). Configs that omit the dataplane mode: read the [eBPF upgrade guide](primary-ebpf.md).
