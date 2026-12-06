# 05 Networking

**Goal:** reach services in a guest from your Mac, and limit what a guest can reach.

## The three choices

| Spec | What the guest gets |
|---|---|
| `"network": {"mode": "user"}` | Apple's NAT: full outbound access, an address your Mac can reach. Guests cannot reach each other |
| `"network": {"mode": "user"}` plus `"apple": {"usernet": {}}` | a private userspace gateway per VM (`10.0.2.15`) with an egress policy. Needed for fork and branch |
| `"network": {"mode": "none"}` | no network card at all |

## Port forwards at create time

```bash
fluxctl run --keep --name dev -p 18080:8080
# or in a spec: "network": {"mode":"user","forwards":[{"host_port":18080,"guest_port":8080}]}
```

Forwards listen on `127.0.0.1`, need host ports from 1024 up, and relay to the guest's address. Start a small server in
the guest and call it from the Mac:

```bash
fluxctl ssh dev -- 'nohup python3 -m http.server 8080 --directory /mnt/src >~/http.log 2>&1 </dev/null &'
curl http://127.0.0.1:18080/marker.txt
```

```console
from-the-mac
```

(`/mnt/src` is the share from [chapter 02](02-first-vm.md#keep-a-vm).)

## Add a forward to a running VM

```bash
fluxctl port-forward dev 18081:8080
curl http://127.0.0.1:18081/marker.txt
fluxctl port-forward --list
fluxctl port-forward dev 18081 --stop
```

```console
forwarding 127.0.0.1:18081 -> port 8080 of dev (ssh pid <pid>); stop it with `fluxctl port-forward --stop dev 18081`
[ { "vm": "dev", "address": "192.168.64.2", "host_port": 18081, "guest_port": 8080, "running": true, ... } ]
from-the-mac
stopped 127.0.0.1:18081 -> port 8080 of dev
```

It is an SSH tunnel in the background: TCP only, ending at the guest's own `127.0.0.1`. It ends when the VM stops.

## The userspace gateway (`apple.usernet`)

`net.json`:

```json
{
  "name": "net",
  "backend": "vz",
  "image": "/path/to/agent-micro-arm64.raw",
  "vcpus": 1,
  "memory_mib": 1024,
  "network": { "mode": "user" },
  "apple": {
    "usernet": {
      "dns_deny": ["example.org"],
      "port_forwards": [ { "host_port": 18022, "guest_port": 22 } ]
    }
  },
  "agent": { "enabled": true }
}
```

```bash
fluxctl create --spec net.json
fluxctl wait net --for agent
fluxctl exec net -- sh -c 'ip -4 -br addr; ip route | head -1; getent hosts example.org || echo "example.org: not resolved"'
nc -w 5 127.0.0.1 18022 </dev/null | head -1
fluxctl delete net
```

```console
lo               UNKNOWN        127.0.0.1/8
enp0s1           UP             10.0.2.15/24 metric 100
default via 10.0.2.2 dev enp0s1 proto dhcp src 10.0.2.15 metric 100
example.org: not resolved
SSH-2.0-OpenSSH_10.0p2 Debian-7+deb13u4
```

Policy fields: `allow_cidrs`, `deny_cidrs`, `allow_ports`, `deny_ports`, `dns_allow`, `dns_deny`, `allow_private`
(private ranges are blocked unless set), `mtu`, `ipv6`. Any entry in an allow list makes it a strict allow list.
Outbound filtering against real internet hosts was not run while writing this; the
[hardware log](../../macos.md#what-is-verified) records an earlier run.

With `usernet`, publish ports with `apple.usernet.port_forwards`. The `10.0.2.15` address is private to that VM, so you
cannot connect to it from the Mac.

## Offline guests

`"network": {"mode": "none"}` attaches no card. Offline sandboxes use this and are still reachable for commands through
vsock; see the [MCP round trip in chapter 15](15-ai-agents.md#mcp), where the guest shows only `lo`.

## Not covered here (not run while writing this)

- Allow-listed sandboxes by host name: [sandboxes](../../macos-sandboxes.md).
- Private networks between guests: [Mac guide](../../macos.md#private-networks-between-guests).
- Bridged and vmnet networking need a Developer ID signed runner: [signing](../../macos-signing.md).
- `fluxctl vz network <vm>` to unplug and reconnect a running guest's network.
- Linux's eBPF dataplane and `fluxctl network egress-set` are for Linux hosts. `fluxctl status` on a Mac may mention
  `ebpf`; that does not mean a Mac filters traffic that way.

## What can go wrong

| Symptom | Cause and fix |
|---|---|
| `port forward 127.0.0.1:N: Address already in use` | Pick another port; check with `lsof -nP -iTCP:N -sTCP:LISTEN` |
| `curl` gets `Connection reset by peer` | The forward works but nothing listens on that guest port |
| Fork or branch refused: "needs network mode none, or mode user with apple.usernet and no forwards" | Create the VM that way ([06](06-snapshots-clone-fork.md#fork-and-branch)) |

Next: [06 Snapshots, clone, branch and fork](06-snapshots-clone-fork.md)
