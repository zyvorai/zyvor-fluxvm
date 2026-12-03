# Connecting to a FluxVM cluster: design note

Status: **design note, partly implemented.** This page describes what a user can reach today and what was proposed to make clusters
easy to connect to from a Mac mini and from other machines. Implemented, unit-tested only: `kube reach` (item 1), `kube resolver`
(item 2) and, for the API only, `kube lan forward` (item 3); how to use them is in
[kubernetes-on-mac.md](kubernetes-on-mac.md). Items 4 to 6 have no command. Existing claims carry a verified or unverified mark
with the doc they come from. The table below describes the state without the new commands.

## What is reachable today and from where

| Target | From this Mac | From another device on the LAN | From another Mac's VM |
| --- | --- | --- | --- |
| Cluster API | Yes: `https://127.0.0.1:6443` by default, loopback only (`--api-port`); the certificate has `127.0.0.1` as a SAN. [kubernetes-on-mac.md](kubernetes-on-mac.md) L87, L173. Unverified here (documented behaviour). | No: bound to 127.0.0.1 only. With `--tls-san cluster.example` and a stable address the other Mac can use it, but that address is the user's to provide. [apple-k3s.md](apple-k3s.md) L128-139. Unverified. | Only with that user-provided address; the two Macs must reach each other ([cross-mac-networks.md](cross-mac-networks.md)) and FluxVM does not test the route. Unverified on a real network ([apple-k3s.md](apple-k3s.md) item 7 of what to verify). |
| Pods (10.42.0.0/16) | Only after `fluxctl kube route --install`; not saved across a reboot. Whether it works end to end on a live cluster "has not been checked yet". Unverified. [kubernetes-on-mac.md](kubernetes-on-mac.md) L117-127. | No. | No. |
| Services, ClusterIP (10.43.0.0/16) | Same as pods, through `kube route`. Unverified. | No. | No. |
| Published Services | Yes: `127.0.0.1:<nodePort>` while `kube supervise` runs; documented, loopback only. Unverified here. L183-200. | Only through `kube share` (one extra port on the Mac's address, private addresses only, 60 minutes by default). Unit-tested only. L743-757. | No. |
| `*.localhost` names | Yes, on port 80, while `supervise` runs (a sleeping cluster is woken, 3 s measured). Connections not from this Mac are dropped. L183-200. | No, by design. | No. |
| `svc.cluster.local` | No: the Mac does not resolve cluster names. Inside pods only. Unverified (no doc says the Mac resolves them; none was found). | No. | No. |

The reverse direction exists: `fluxctl kube host NAME PORT` makes a Mac program a Service in the cluster (L720-735).

## Why VMs get no LAN address on this Mac and what would change that

Virtualization.framework NAT is the default (`network.mode = "user"`): the guest is reachable from the Mac only, and guests on it
cannot reach each other ([macos.md](macos.md) L128-133). The two ways onto the LAN need Apple's restricted
`com.apple.vm.networking` entitlement:

- **Bridged** (`apple.bridge_interface`): needs a runner signed with it; ad-hoc signing works only with SIP/AMFI relaxed or a
  provisioning profile (macos.md L732-744).
- **vmnet** (`apple.vmnet`, macOS 26+): on the test Mac (M4, macOS 27.2, SIP on) the ad-hoc signed broker was killed at launch
  (exit 137) because it claimed that entitlement. Signed without it the broker starts, but a VM then reports "Internal Network
  Error": the runner lacks the entitlement. **Verified on hardware** ([VMNET_BROKER.md](VMNET_BROKER.md), "What is verified").
  Admission now refuses `apple.vmnet` and `apple.bridge_interface` when the runner does not hold it.

What would change it: an Apple-issued provisioning profile for the entitlement, with a Developer ID signed
`FluxVMNetworking.app` (the only form that can hold it, per VMNET_BROKER.md "Install" and [macos-signing.md](macos-signing.md)).
Until then, every connect feature below must work **without** a LAN address for the VM, by relaying from the Mac. That is also why
`kube share` and `kube host` are relays on the Mac and not VM addresses.

Without the entitlement the usable options are `apple.networks` (private layer-2 networks between guests, verified: macos.md L860)
and `apple.usernet` (controlled NAT, partly verified).

## The connect features

1. **`fluxctl kube reach` (implemented).** Reports every way of reaching the cluster from this Mac and names the command for a
   missing one. It runs nothing. (`kube connect NAME` already means "psql in the pod".)
2. **`cluster.local` resolver (implemented: `kube resolver install|remove|status`).** `/etc/resolver` files pointing at the cluster
   DNS, on top of the `kube route` Service route. Needs `--yes` and sudo. Never run on a Mac yet.
3. **LAN access (implemented for the API only: `kube lan forward`).** A foreground relay on one private address of one interface,
   optionally announced as `_fluxvm-kube._tcp`. TLS passes through, so the API server's own credentials are the authentication; the
   relay adds no token of its own. Services are **not** relayed (they may have no authentication), there is no LaunchAgent and no
   token file. Never tried from a second machine.
4. **Provisioning descriptor and join bundle (not available).** A file describing the cluster for tools: API URL,
   CA, SANs, pod and Service ranges, node names. A second "join bundle" would carry what `kube cluster join --url` needs
   (URL, CA, binary hash). It would **not** carry a token (see Security).
   `kube_provision.rs` has parsers for a descriptor and a bundle but no command: nothing applies the descriptor's registry, labels
   or Rosetta fields, nothing consumes a bundle, a bundle's `https://<mac>.local` URL is not in the API certificate unless the
   cluster was created with that `--tls-san`, and a node on another Mac still has no pod network across NAT.
5. **Persistent routes (not available: there is no `kube route --persist`).** Today `kube route` is lost on reboot and goes stale when the VM's DHCP
   address changes. Proposal: a LaunchDaemon (root, installed once by a named step) or a supervise-time check that re-applies
   them, and `kube route` reporting drift. The LaunchDaemon drafted in `kube_provision.rs` must not be used as it is: it runs a
   `fluxctl` that the user can overwrite as root, and passes a `--quiet` flag that `kube route` does not have.
6. **Overlay for multi-Mac clusters (proposal, not implemented).** Joining across Macs today needs the user to supply a reachable
   address. Kubeza's `zkube-net` offers `--net-backend vxlan|hostgw|wireguard`, but its own doc says the wireguard backend "only
   plans commands" and is "fake-tested only" (zkube-net.md L55, L177, L187). So it is a design reference, not something to depend
   on. FluxVM would have to build and test its own, with the same vmnet limit: the overlay endpoint has to live on the Mac.

## Security rules

- LAN exposure is **off by default**; loopback stays the default for every listener (as for the API and node ports today).
- Exposure names **one explicit interface**, never all.
- Anything reachable from the LAN must **require a credential**. `kube lan forward` relays only the API, with TLS passing through,
  so the API server's own authentication applies; a relay for Services would need its own bearer token and does not exist.
  (`kube share` has none and relies on private-address filtering and a timer, which is a weaker rule.)
- **Tokens never go in bundles, descriptors or Bonjour records.** Those carry names, URLs and CA fingerprints only; the join
  token travels separately (a mode-600 file, as in apple-k3s.md L128-139).
- **Sudo steps are named, never run silently**: `/etc/resolver`, routes and LaunchDaemons print the exact command first, as
  `kube route` already does unless `--install` is given.
- Private and link-local source filtering and a connection cap stay, as in `kube share`.

## What is verified

Of the features above, on hardware: **nothing**. `kube reach`, `kube resolver` and `kube lan forward` are unit-tested only.

| Existing claim | Mark | Source |
| --- | --- | --- |
| NAT only, guest reachable from the Mac, forwards on 127.0.0.1 | Documented, not re-run here | macos.md L128-133 |
| `apple.vmnet` unusable without the restricted entitlement; ad-hoc broker killed | Verified on M4 / macOS 27.2 | VMNET_BROKER.md |
| Bridged networking works with the entitlement | Unverified | macos.md L732-744 |
| `apple.networks` guest-to-guest flows | Verified | macos.md L860 |
| `kube route` works end to end | Unverified (doc says not yet checked) | kubernetes-on-mac.md L117-127 |
| Node-port forwards, `*.localhost` | Documented; wake time of 3 s is stated as measured | kubernetes-on-mac.md L183-200 |
| `kube share` relay, address filter, Bonjour name | Unit-tested only | kubernetes-on-mac.md L743-757 |
| `join --url` across Macs | Unverified on a real network | apple-k3s.md L134-139, item 7 |
| Kubeza wireguard backend | Unverified (claims to plan commands only) | zkube-net.md |

## Test plan on hardware

1. **Second device reaches the API.** Run `kube lan forward --interface IF --yes`, copy the kubeconfig to a laptop on the same
   Wi-Fi: `kubectl --kubeconfig COPY --server https://<mac-address>:<port> --tls-server-name 127.0.0.1 get nodes` succeeds;
   `curl -k https://<mac-address>:<port>/api` without credentials is refused; the port is closed on every other address of the Mac
   and after Ctrl-C (`lsof -i`).
2. **Routes survive a reboot.** Install routes, check `netstat -rn | grep -E '10\.4[23]'`, reboot, log in, and check again with
   no manual step; then restart the VM so its address changes and confirm the routes follow. `curl` a pod IP and a ClusterIP.
3. **`svc.cluster.local` from the Mac.** Install the resolver, then
   `dscacheutil -q host -a name kubernetes.default.svc.cluster.local` returns 10.43.0.1; remove it and confirm the name stops
   resolving and `/etc/resolver/cluster.local` is gone.
4. **Two Macs.** `join --url` over the LAN with a token file; record whether the route test is needed beforehand.
5. **Bonjour.** `dns-sd -B _fluxvm-kube._tcp` from another machine shows the record, and `dns-sd -L` shows no token in its text.
6. **Entitlement path (only if a profile is obtained).** Repeat VMNET_BROKER.md's check with the profile-signed broker.
