# 12. Fleet and cluster basics

**Goal:** register a node with a central registry and create VMs through it.

Two pieces, both in the `fluxvm-agent` program:

- **central** keeps the list of nodes and places VMs;
- **node** runs next to a `fluxctl serve` and sends heartbeats to central.

This chapter tries both on one machine. **Only loopback, single-node use was run.**

> The node agent calls its local daemon without credentials, so this walk-through uses a daemon **without** the
> `[[auth.tokens]]` from chapter 10. Remove them, restart `serve`, and `unset FLUXVM_TOKEN`. Do this only on loopback.

## Start central and a node

Terminal A:

```bash
export FLUXVM_AGENT_TOKEN=$(openssl rand -hex 24)
echo "$FLUXVM_AGENT_TOKEN" > $T/fleet.token && chmod 600 $T/fleet.token
fluxvm-agent central --listen 127.0.0.1:47799 --state-dir $T/central
```

Terminal B:

```bash
export FLUXVM_AGENT_TOKEN=$(cat $T/fleet.token)
fluxvm-agent node --name tut-node --central http://127.0.0.1:47799 \
  --fluxvm-url http://127.0.0.1:47788 --advertise-url same --interval-secs 5 \
  --state-dir $T/node --label zone=lab --no-overlay-sync
```

`--help` names `FLUXVM_AGENT_TOKEN` and the other secret variables without their values. Builds up to 0.4.26-rc.2 printed
them (`[env: FLUXVM_AGENT_TOKEN=...]`): with those, do not paste help output anywhere, and rotate a token you did paste.

## Look around

Terminal C:

```bash
export CENTRAL_URL=http://127.0.0.1:47799
export FLUXVM_AGENT_TOKEN=$(cat $T/fleet.token)
fluxctl fleet status
fluxctl -o table fleet nodes
fluxctl cluster nodes
```

`fleet nodes` has columns MAC, STATE, LEASE, MACOS, VMS, FREE, SEEN. The fleet commands were designed around Macs, so
Linux nodes appear under "MAC" and capacity lines say "Macs". `cluster nodes` prints:

```console
NAME      STATE  VMS  VCPUS  MEMORY  AUTH         SEEN  LABELS
tut-node  Ready  ...                 fleet-token  ...
```

## Create a VM through the fleet

```bash
cat > $T/fleetvm.json <<EOF
{"name": "tut-fleet", "backend": "qemu", "image": "$T/img/noble.img",
 "vcpus": 1, "memory_mib": 768, "network": {"mode": "user"}}
EOF
fluxctl fleet create --spec $T/fleetvm.json --node-selector zone=lab
fluxctl -o table fleet vms
fluxctl -o table fleet node-vms tut-node
fluxctl fleet delete tut-node <vm-id>               # {"ok":true}
```

`create` answers `{"node":"tut-node","vm":{...}}`. The VM table has NAME, STATUS, (MAC), GUEST, SIZE, AGE and ID. (The
captured run used a smaller image with 256 MiB.) `--node NAME` bypasses placement. Image paths must exist on the node.

## Cordon

```console
$ fluxctl fleet cordon tut-node
$ fluxctl fleet create --spec fleetvm.json
Error: creating VM through fleet failed (503 Service Unavailable): no healthy, uncordoned nodes registered
$ fluxctl fleet uncordon tut-node
```

## Join tokens and real clusters

```bash
fluxctl cluster token create --max-uses 1 --write-to $T/join.token
# join token <id> written to $T/join.token (mode 0600)
fluxctl cluster token list
```

(`token list` was **not run while writing this**.) For separate machines there are two commands:

```bash
fluxctl cluster init --dry-run                          # on the server
fluxctl cluster join http://server:7799 --token-file join.token      # on each node
```

`cluster init` installs prerequisites and runs central as a system service. **Neither `init` nor `join` was run while
writing this.** See [cluster quickstart](../../cluster-quickstart.md) (it says no Linux release is published, which is out
of date; pass `--version` to the installer as in chapter 01), [fleet install](../../fleet-install.md),
[fleet enrolment](../../fleet-enroll.md) and [high availability](../../fleet-ha.md). For anything beyond loopback you need
TLS and authentication on both central and the node daemons.

Stop the node and central with Ctrl-C when you are done.

## What can go wrong

| You see | Fix |
|---|---|
| `no healthy, uncordoned nodes registered` | check the node agent is running, `fleet nodes`, cordons and your selector |
| node never appears | wrong central URL or token |
| node errors with 401 from its local daemon | the local daemon has auth tokens; see the note at the top |

Next: [AI agents](13-ai-agents.md).
