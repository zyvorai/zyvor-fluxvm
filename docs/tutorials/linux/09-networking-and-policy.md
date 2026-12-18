# 09. Networking and policy

**Goal:** choose a network mode, define security groups, and test a policy before applying it.

## Network modes

| `network.mode` | What the guest gets | Needs | Other fields |
|---|---|---|---|
| `none` | no network device | nothing | |
| `user` | outbound NAT; inbound only through forwards | nothing | `forwards` |
| `tap` | a real interface on a bridge or in its own namespace | root | `tap_name`, `bridge`, `mac`, `netns`, `extra`, `direct`, `vnet` |
| `macvtap` | its own MAC on your physical network | root | `parent`, `macvtap_mode`, `mac` |

```json
"network": {"mode": "user", "forwards": [
  {"host_port": 8080, "guest_port": 80, "protocol": "tcp", "host_addr": "127.0.0.1"}
]}
```

A forward without `host_addr` listens on **all** host addresses.

```json
"network": {"mode": "tap", "bridge": "vmbr0"}
```

**`tap` and `macvtap` were not run while writing this** (they need root). `scripts/bootstrap-host.sh vmbr0` creates a
bridge; it changes host networking, so read it first.

## What is enforced where

FluxVM's network policy and flow records are applied by eBPF programs on a **host-visible interface** (tap, bridge,
macvtap, per-VM namespace). A user-NAT VM has no such interface, and the CLI warns:

```text
dataplane.required is set but this VM has no host-visible interface (user NAT or network.mode=none): network policy,
rate limits and flow records are NOT enforced for it
```

The eBPF dataplane is the default. On a host with tap VMs it needs the BPF objects in `/usr/lib/fluxvm/bpf` and
permission to load them, or those VMs fail to start; see [primary eBPF](../../primary-ebpf.md). **Enforcement was not run
while writing this**: everything below defines and inspects policy without proving that packets are dropped.

## Security groups

```bash
fluxctl group set web --label env=dev --allow-cidr 10.0.0.0/8 \
  --allow-port tcp/443 --allow-port udp/53 --default-allow false --priority 10
fluxctl group list
fluxctl identity list
```

`group set` prints the group with its policy, identity number and priority. The identity list starts with the reserved
entries (0 `unknown`, 1 `host`, 2 `world`, 3 `unmanaged`) and adds one per group.

Cilium-style documents compile to groups. From a source checkout:

```bash
fluxctl cnp apply --spec examples/cnp-web.json      # creates the group web-egress
fluxctl cnp list
fluxctl cnp delete web-egress                       # {"deleted":"ok"}
fluxctl group delete web
```

**Which VMs are members?** Membership matches the labels in the VM's **network policy**, set with
`fluxctl network set-policy <vm> --spec policy.json`, not the VM labels from `fluxctl label`. The walk-through is in
[network policy tutorial 03](../network-policy/03-security-groups.md). **`set-policy` was not run while writing this.**

```bash
fluxctl network effective tut-web
```

It prints `declared` (the VM's own policy), `membership` (matched groups and labels) and `effective` (the merge). A VM with
nothing set has `default_allow: true`.

## Try a policy offline

`what-if` reads policy files and needs no daemon, root or VM:

```bash
cat > $T/policy.json <<EOF
{
  "default_allow": false,
  "allow_cidrs": ["10.0.0.0/8"],
  "deny_cidrs": ["10.66.0.0/16"],
  "allow_ports": ["tcp/443", "udp/53"]
}
EOF
fluxctl what-if $T/policy.json --probe tcp://10.1.2.3:443 --probe tcp://10.66.0.1:443 --probe tcp://8.8.8.8:443
```

```console
ALLOW tcp://10.1.2.3:443  matches allow_cidrs and allow_ports
DROP  tcp://10.66.0.1:443  destination is inside deny_cidrs entry 10.66.0.0/16
DROP  tcp://8.8.8.8:443  destination matches no allow_cidrs entry
```

Compare a proposed change:

```bash
sed 's#"tcp/443", ##' $T/policy.json > $T/new.json
fluxctl what-if $T/policy.json --against $T/new.json --probe tcp://10.1.2.3:443
```

```console
1 probes, 1 change verdict, 0 change only the deciding rule
ALLOW -> DROP  tcp://10.1.2.3:443  (CHANGED)
    before: matches allow_cidrs and allow_ports
    after:  tcp/443 matches no allow_ports entry
```

`--auto` generates probes from the policy's CIDRs, and `--json` is for scripts. The exit code is 1 only when a policy has
an error, not when a probe is dropped. [`examples/security-group-web.json`](https://github.com/zyvorai/zyvor-fluxvm/blob/main/examples/security-group-web.json) has
a fuller policy under its `policy` key.

## Egress of a user-NAT VM

A separate policy governs what the QEMU process of a user-mode guest may connect to:

```console
$ fluxctl network egress tut-web
{"policy":{"mode":"loopback"},"source":"builtin","running":true,"programmed":null}
```

`programmed: null` here means no program was attached on this unprivileged host. Setting it:

```bash
fluxctl network egress-set tut-web --mode allowlist --allow 10.0.0.0/8:tcp/5151 --allow 0.0.0.0/0:udp/53
fluxctl network egress-clear tut-web
```

Unprivileged, both failed with: `this VM has no QEMU egress policy maps (its egress program was not attached, or it was
started before policy support); restart the VM to enable egress policy`. **A working egress policy was not run while
writing this.** See [QEMU egress](../../qemu-egress.md).

## Dataplane status

```bash
fluxctl network status tut-web       # attached: false, mode: ebpf on this host
fluxctl dataplane health
```

> `dataplane health` reported `"ok": true` with `pin_root_present: false` on a host with nothing attached. Look at
> `network status <vm>` (`attached`) to know whether a given VM is covered.

## What can go wrong

| You see | Fix |
|---|---|
| a tap VM fails to start with a BPF object or permission error | install the BPF objects and run with the needed capabilities, or set `[sandbox.dataplane] mode = "legacy"` |
| a group matches no VM | membership uses network-policy labels, not VM labels |
| a service on the guest is reachable from your LAN | the forward lacks `host_addr` |

More: [network policy series](../network-policy/README.md), [Service Fabric](../service-fabric/README.md),
[Network Fabric](../../network-fabric.md).

Next: [daemon, API and Studio](10-daemon-api-studio.md).
