<!-- Copyright 2026 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->

# Published ports for native Linux containers (design)

Status: slice 1 (the port proxy, TCP and UDP, `fluxctl`/API/Docker surfaces) is built; slices 0 (`lo` up, #1213) and 2 (random host
ports, `docker port`) are noted below. Decisions taken: bind `127.0.0.1` by default, TCP and UDP together, root daemon only. Scope: `docker run -p`, `fluxctl sandbox run -p`, `ports` on `POST /v1/sandboxes`, for
`--runtime container` on Linux. Companion to [linux-runtime.md](linux-runtime.md), which lists published ports as refused today.

## Summary

Do **not** give the container a network to publish into. Keep it in its own, empty network namespace (as now) and let the daemon
**enter that namespace to dial the container's loopback** for every connection that arrives on the published host port. No veth, no
bridge, no addresses, no firewall rules, nothing on the host changes, and it works for a rootless daemon too. A small prerequisite
fix comes first: `lo` is currently **down** inside a native container, so "loopback only" does not even work today.

A veth pair with NAT is still the right tool later, for egress and container-to-container traffic. It is not needed to publish a port.

## What exists today (checked, not assumed)

- `container.net` is `none` (a new network namespace: `CLONE_NEWNET` in `fluxvm-ctr/src/launch.rs`) or `host` (no namespace).
- Published ports are refused for native containers (`refuse_unsupported`, and the Docker shim's `-p` message). On macOS each port is a
  relay from `127.0.0.1:HOST` through the vz NAT or the `fluxvm-usernet` gateway (`PortSpec` in `oci_sandbox.rs`).
- **`lo` is DOWN in the container's namespace.** On a live Ubuntu 26.04 host, `ip link show lo` inside a container prints
  `<LOOPBACK> ... state DOWN`; the launcher never brings it up. A server bound to `127.0.0.1` inside cannot be reached from inside.
  `docs/linux-runtime.md` says "loopback only"; that is the intent, not the behaviour. This is a bug on its own (slice 0 below).
- `fluxvm-network` already builds per-VM namespaces with a veth pair, `ipam` slots from `169.254.0.0/16`, and an nftables table per
  instance (`netns.rs`, `dataplane::apply_subnet_masquerade`). Useful for phase 2, not required for ports.
- The demo host is a k3s node with Cilium, plus libvirt's `virbr0`. Whatever is chosen must coexist with other tools' firewall and
  routing state. `ip`, `nft`, `iptables`, `pasta`, `passt` and `slirp4netns` are installed there; `socat` and `rootlesskit` are not.

## Requirements

1. Docker semantics for the common case: `-p [HOSTIP:]HOST:CONTAINER[/tcp|/udp]`, several per container, both Docker surfaces, the
   `fluxctl -p` flag, the API. A port in use fails the **start**, loudly.
2. No weakening of the isolation a native container has now (no route out, nothing on the host reachable from inside).
3. Survives a container restart (restart policy) and a daemon restart (containers are systemd units and outlive the daemon).
4. Works for root and rootless daemons, or says exactly why not.
5. Does not fight Cilium, kube-proxy, libvirt, firewalld or ufw.

## Options

| | A. `--network host` (exists) | B. Enter the namespace and dial (proposed) | C. veth + nftables DNAT (Docker style) | D. `pasta` / `slirp4netns` | E. `fluxvm-usernet` via a tap |
|---|---|---|---|---|---|
| Container keeps no-network isolation | no, shares the host | **yes, nothing added** | no, it gets an address, a route, a host-side peer | no, gets a NIC and egress | no |
| Host changes | none | **none** | links, addresses, nft rules, `ip_forward`, `route_localnet` for 127.0.0.1 | helper process per container | tap fd passing, userspace stack |
| Coexists with Cilium/kube-proxy | n/a | **n/a, nothing to coexist with** | needs care: own table and priorities, still order-sensitive | yes (userspace) | yes |
| Rootless daemon | yes | **yes** (join the user namespace first; to verify) | no (needs the host namespace) | yes | partly |
| Client source address seen by the app | real | `127.0.0.1` | real | real (pasta splice) | translated |
| Throughput | native | a userspace copy per connection (like Docker's `docker-proxy`) | kernel speed | high (pasta) to modest (slirp) | modest (userspace TCP) |
| UDP | yes | yes (per-client association) | yes | yes | yes |
| New dependency | none | none | `nft` | `pasta` or `slirp4netns` binary and its versions | the tap plumbing |
| Gives egress/inter-container later | no | no | yes | egress only | yes, with the existing egress policy |

C is what Docker does and it is the only one that keeps the client address at kernel speed, but it changes host networking, which is
where this class of feature breaks on shared hosts (the demo host runs Cilium, libvirt and k3s). D is a good rootless story but adds a
runtime dependency per container. E is the long-term answer for an egress allow-list and is too heavy for "publish a port".
**B is the smallest thing that is correct**, and its limits are acceptable and listed below.

## Proposed design (B)

**Evidence.** On the demo host, with `lo` brought up by hand (`nsenter -t PID -n ip link set lo up`), a root process opened
`/proc/PID/ns/net`, `setns`'d **one thread** into it, created a TCP socket and connected to `127.0.0.1:8000` (a `nc` server inside the
container), then used that socket from a thread in the host namespace and read the container's reply. From the host namespace the
same port was unreachable. A socket belongs to the namespace it was created in, whichever thread uses it later. This is the technique
rootlesskit's builtin port driver uses.

**Daemon side (`fluxvm-scheduler`, a `container_ports` module):**

- A published port is a listener in the **host** namespace on `HOSTIP:HOST`. For each accepted TCP connection a dialer connects to
  `127.0.0.1:CONTAINER` in the container's namespace, then the two sockets are copied both ways (half-close honoured).
- The dialer is one OS thread per container that `setns`es into `/proc/<init pid>/ns/net` once and serves connect requests over a
  channel, returning the connected socket. The init pid is read from the container's `pid` file each time it changes, so a restarted
  container is picked up without re-listening. A connection while the container is down is closed at once.
- UDP: one socket per client address, created and `connect`ed in the namespace, expired after an idle timeout (60 s default).
- Lifecycle: listeners are opened when the container starts (a bind failure fails the start and names the port), closed on stop and
  delete, and **rebuilt for every running container when the daemon starts**, from the ports kept in the container's marker file.
- Limits: at most 32 ports per container, a cap on concurrent connections per port, connect and idle timeouts, so a published port
  cannot be used to exhaust the daemon.

**Launcher side:** bring `lo` up in the new namespace (an `ioctl(SIOCSIFFLAGS)` on a socket, no `ip` binary). Nothing else changes; the
container still has no other interface and no route.

**Request side:** `oci.ports` (already `HOST:CONTAINER[/udp]` strings, `PortSpec`) is accepted for native containers instead of
refused, with a `HOSTIP` form added; `refuse_unsupported` stops listing `ports`. `oci.expose` stays a no-op (Docker's `EXPOSE` does not
publish). The Docker shim's `adjust_for_native` stops refusing `-p` and maps `PortBindings` (with `HostIp`). An empty `HostPort`
(random host port) is allocated from the ephemeral range and reported in `inspect`'s `NetworkSettings.Ports`.

**Bind address.** `HostIp` is honoured. Without one the port binds `127.0.0.1`, like the macOS path and unlike Docker (`0.0.0.0`).
See the open question.

**Privilege.** `setns` into a network namespace needs `CAP_SYS_ADMIN` over the namespace. A root daemon has it. A rootless daemon owns
the user namespace the container's network namespace belongs to and joins it first (the launcher's `exec` does the same); this needs a
live check. Host ports below 1024 need `net.ipv4.ip_unprivileged_port_start` for a rootless daemon, and are refused with that reason.
The shipped AppArmor profile already allows what is needed (`/proc/*/ns/* r`, `capability sys_admin`, `sys_ptrace`,
`ptrace (read,trace)`), but the probe above ran unconfined, so confirm under the profile.

## Limits of B, to document rather than hide

- The app sees every client as `127.0.0.1`. Logs and IP allow-lists inside the container cannot tell clients apart. (A PROXY-protocol
  option is a possible later addition; not planned.)
- A service bound to `127.0.0.1` inside the container is reachable through the published port; Docker would not reach it. A superset
  of Docker, harmless, but worth saying.
- Throughput is a userspace copy: fine for web and API traffic, not for line-rate transfers.
- It does not give the container egress or a way to reach another container. That is phase 2.

## Phase 2 (not part of this proposal)

Egress and container-to-container traffic need a real link: a veth pair per container (or one bridge), addresses from the existing
`ipam`, and either nftables masquerade in a per-container table (the `netns.rs` pattern, which coexists with Cilium because it is a
separate table) or `fluxvm-usernet` behind a tap when the egress allow-list matters. The `offline` default stays. A veth would also
open the host to the container (the host end is reachable from inside), so it must ship with a drop rule in the same table and refuse
to start if that rule cannot be installed. That is the reason not to start there.

## Slices and tests

0. **Launcher: bring `lo` up.** Test: a container that connects to its own `127.0.0.1` works. Independent of everything else.
1. **Port proxy and lifecycle** (`container_ports`, marker, restart reconcile, `fluxctl sandbox run -p`, API). Unit tests with a
   fake dialer (copy, half-close, connection cap, UDP expiry, pid change); live: a TCP and a UDP server in a container reached from
   the host, a restart of the container, a restart of the daemon, a port already in use, stop and delete freeing the port.
2. **Docker surfaces**: `PortBindings` with `HostIp`, random host ports in `inspect`, `docker port`, and the docs.
3. Rootless daemon check (separate, because it may need a launcher change), and a run under the AppArmor profile.

## Decisions

1. **Default bind address**: `127.0.0.1`; `HostIp` is honoured (`0.0.0.0` for Docker's behaviour). An optional
   `sandbox.container.publish_address` is not built.
2. **Rootless**: root daemon only for now. A published port on a rootless daemon is refused with the reason. Joining the user namespace
   needs a single-threaded helper process; that is a separate piece of work.
3. **UDP**: built with TCP.
