<!-- Copyright 2027 Zyvor AI Labs · https://zyvor.dev -->
<!-- SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0 -->
# What each egress path enforces, and what gets past it

There is no single egress rule set yet. Read the row for the way your workload runs.

| Path | Policy | Where it is enforced | Default |
|---|---|---|---|
| Native Linux container | `allow_hosts` | empty network namespace plus the daemon's proxy | no network |
| Linux image microVM | `allow_hosts` | no network card plus the daemon's proxy over vsock | no network |
| vz (macOS) microVM / VM | `allow_hosts` | no network card plus the runner's proxy | open NAT |
| Linux VM on tap or bridge | `VmNetworkPolicy` | eBPF TC on the VM's interface (or nftables) | open (`default_allow = true`) |
| Linux VM on QEMU user networking | egress rules | cgroup eBPF on the QEMU process | loopback only |
| Sandbox egress proxy | `egress_allow_domains`, `egress_http_rules` | a proxy the client has to use | off |

`allow_hosts` is the one rule that means the same thing in three places: native containers, Linux image microVMs and vz
sandboxes. It takes host names (`example.com`, `*.example.com` for names below it) and allows ports 80 and 443. On Linux
a microVM takes it for an image (`oci`) only; a VM sandbox without one refuses the request, so it is never run without
the list. The tap, bridge and QEMU paths below take CIDR and port rules instead.

## Native Linux container with `allow_hosts`

```bash
fluxctl sandbox run python:3.12-alpine --runtime container --trust dev --allow-host pypi.org --allow-host '*.pythonhosted.org' -- pip download requests
```

Enforced:

* The container's network namespace has only `lo`. No interface, route or resolver: direct TCP, UDP, ICMP and DNS to
  anything, IPv4 or IPv6, fail in the kernel. This does not depend on the program honouring proxy settings.
* The daemon listens on `127.0.0.1:3128` in that namespace and sets `HTTP_PROXY` and `HTTPS_PROXY`. It accepts
  `CONNECT` and absolute-form `http://` for listed names on ports 80 and 443.
* DNS: only the host resolves, only listed names, so lookups are not a way to send data out. It connects to the address
  it checked. Loopback, private, link-local, CGNAT, unique-local and cloud metadata addresses are refused even for a
  listed name, so DNS rebinding cannot turn a name into a way to the host or its LAN.
* seccomp also refuses `io_uring`, x32 calls, and every socket family except UNIX, IPv4, IPv6 and netlink (`AF_VSOCK`
  is not contained by a network namespace). `CAP_NET_RAW` and `CAP_MKNOD` are dropped.
* Fail closed: the workload starts only once the proxy listens; if the daemon stops, the container has no way out until
  it is back; a create or start whose proxy cannot be set up fails. A rootless daemon, `net = host`,
  `seccomp = unconfined` and added capabilities are refused with `allow_hosts`. An older launcher refuses the spec.

Not covered:

* **Inside a tunnel.** The proxy does not read `CONNECT` traffic. A client can put another name in TLS SNI or in the
  `Host` header and reach another site served from the same address (CDNs), or speak any protocol to a listed host on
  80 or 443. No method or path rules apply.
* **The listed host itself.** Anything may be sent to it, including your data.
* **Whoever controls a listed name's DNS** can point it at any public address, including this host's own public one.
* **Sockets you hand in.** A bind mount (`container.mounts`) that contains a UNIX socket, such as `docker.sock`, is a
  way out. Published ports (`-p`) answer inbound clients as usual.
* **The kernel is shared.** This confines network use; it is not a VM boundary. A container running as uid 0 under a
  root daemon relies on the runtime's other limits. Run hostile code in a microVM.
* The container cannot use port 3128 itself. Clients without proxy support have no network. Chunked request bodies over
  plain HTTP are refused.

## Linux image microVM with `allow_hosts`

The guest has only `lo`. Init relays `127.0.0.1:3128` over vsock to a host port of that VM's own, and the daemon serves
it with the native container's proxy: the same names, ports, DNS and address rules, and the same limits on `CONNECT`
tunnels, listed hosts and their DNS. Differences:

* The boundary is the VM, not a shared kernel. A guest running as root can change its own relay and proxy settings; it
  still has no card, and the host applies the list.
* Any VM on the host can dial a host vsock port. A connection whose source CID is not the owner's is dropped.
* vsock itself is not filtered: the guest can dial **other** host vsock listeners, with or without an allow-list. FluxVM
  cannot speak for services it did not start.
* A rootless daemon can enforce it (no namespace to enter). That is not tested.
* Fail closed: the listener exists before the VM runs, and a create or start that cannot listen fails. It closes on stop
  and delete. While no process holds it (daemon stopped) the guest has no way out; a restarted daemon reattaches it.

## vz (macOS)

`allow_hosts`: no network card, and the runner's proxy over vsock. Same name and port rules. Differences: the runner does
not filter the addresses a listed name resolves to, and method and path rules need the daemon's proxy
([http-acl.md](http-acl.md)). A guest created without `allow_hosts` or `offline` has ordinary NAT.

## Linux VMs: eBPF TC / nftables (`VmNetworkPolicy`)

Enforces CIDR, `proto/port`, ICMP and rate rules on packets leaving the VM's interface, IPv4 and IPv6 (nftables mode is
IPv4 only and refuses IPv6 policy). Past it:

* **The default allows everything**, private ranges and metadata included. Set `default_allow = false` or an allow list.
* `allow_fqdns` is resolved once when applied (and on `refresh-dns`); wildcards are skipped; a guest's DNS answers can
  differ. A list that resolves to nothing now denies (it used to leave the VM open).
* DNS is not filtered beyond the L4 rules, so an allowed resolver carries lookups for any name.
* ARP and DHCP pass; established flows skip the CIDR and port checks; `audit_mode` drops nothing.
* A VM with no host interface (user networking, vz) is not covered. With `dataplane.required` unset an attach failure can
  be a warning, not an error.

## Linux VMs: QEMU user networking

See [qemu-egress.md](qemu-egress.md). CIDR and port rules, IPv4 only (IPv6 is dropped unless `open` or `audit`). If the
kernel will not load the program, the VM still starts **unfiltered** and only a log line says so: check
`fluxctl network egress <vm>` for `programmed`.
Setting this policy on a VM it cannot apply to (another backend, `vz`, a `legacy` dataplane) is refused.

## Sandbox egress proxy (`sandbox.egress_proxy_listen`)

Filters the requests that are sent to it. By itself it confines nothing: a guest with a route can go around it. The
nftables redirect it installs is on the host's `output` hook, which forwarded VM traffic does not pass, and a failure to
install it is only a warning. To confine a VM, pair it with a TC policy that allows only the proxy.

## Verification

Linux image microVMs: `scripts/test-oci-microvm-linux.sh`, run by the `oci-microvm-linux` workflow on KVM; it uses a
public site, so it records nothing on the far side.

Native containers: `scripts/test-native-egress.sh`, run by the `Native container egress` workflow on a real kernel, with
allowed and bypass traffic against servers that record what reaches them. The VM paths have their own tests; nothing
compares the enforcers against the same traffic.
