# 17 Cleanup

**Goal:** remove what you made, in the right order.

## 1. Stacks, sessions, clusters

```bash
cd ~/fluxvm-demo/proj && fluxctl down
fluxctl agent ls                 # then: fluxctl agent rm <id>
fluxctl docker down --purge      # only if you made a Docker engine (not run while writing this)
fluxctl kube down --purge        # only if you made a cluster (not run while writing this)
```

## 2. VMs

```bash
fluxctl -o table list --all      # includes warm container slots
fluxctl delete dev               # repeat for each, including warm-… and sandbox-slot-…
fluxctl -o table list
```

```console
{ "id": "<id>", "deleted": true }

ID  NAME  STATUS  BACKEND  IP
```

(`--all` was not run while writing this.) With the daemon running and `warm_slots` above 0, a sandbox create later
makes a new slot. In bulk: `fluxctl prune --older-than 0s` previews, `--yes` deletes (the latter **not run**).

## 3. Branches, snapshots, volumes, backups

**The delete commands in this section were not run while writing this.**

```bash
fluxctl branch list                       # then: fluxctl branch delete <branch-id or name>
fluxctl snapshot-delete NAME --tag TAG    # snapshots also go with their VM
fluxctl mac volume ls                     # then: fluxctl mac volume rm NAME
fluxctl mac backup ls                     # then: fluxctl mac backup rm ID
fluxctl mac schedule rm nightly
```

Branches survive deleting their source VM, so check them. `fluxctl df` shows what is left.

## 4. Background services

```bash
fluxctl agents list
```

Remove only what you installed: `fluxctl service uninstall`, `fluxctl docker agent uninstall`,
`fluxctl kube agent uninstall`, `fluxctl mac supervise --uninstall`, `fluxctl mac schedule uninstall`. (Nothing was
installed while writing this.) Remove MCP entries with `fluxctl mcp uninstall <client>`.

## 5. Stop the daemon

Press Ctrl-C in the terminal running `fluxctl serve`, and stop any `fluxvm-agent central` and `sim-node` processes.

## 6. Files

If you used a separate lab state directory ([01](01-install.md#a-second-separate-daemon)), delete just that folder.

To remove everything:

```bash
rm -rf ~/Library/Application\ Support/FluxVM     # all images, VMs, snapshots, branches
rm -rf ~/.fluxvm                                 # mac images, volumes, backups
rm -rf ~/fluxvm-demo ./central-state
```

> **Careful.** The first folder is shared with any other FluxVM engine on this Mac, including the FluxVM for Mac app.
> Do not delete it if you still use one. **Not run while writing this.**

FluxVM may also have created `~/.ssh/fluxvm_ed25519` and `~/.kube/fluxvm-*.yaml`. Then delete the two source checkouts.

[Back to the start](README.md)
