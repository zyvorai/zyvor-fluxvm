# FluxVM Kubernetes NetworkPolicy controller

A node-local controller that compiles Kubernetes NetworkPolicies into per-Pod **CIDR + L4, ingress and egress** rules for
FluxVM Secure Containers. It maps Pod UIDs to `VmRecord.request.pod_uid` and sends the FluxVM daemon Pod policy schema v2:

```json
{
  "schema_version": 2,
  "default_deny": true,
  "audit_mode": false,
  "egress_isolated": true,
  "ingress_isolated": true,
  "rules": [
    {"direction":"egress","cidr":"10.42.2.19/32","protocol":"TCP","port_start":443,"port_end":443},
    {"direction":"ingress","cidr":"10.42.3.0/24","protocol":"TCP","port_start":8080,"port_end":8090}
  ]
}
```

Rules are ORed. Peer CIDR, protocol and port interval inside one rule are ANDed.
An empty protocol with `0..0` ports means all protocols and ports. A protocol
with `0..0` ports means all ports of that protocol.

## What it compiles

- independent Ingress and Egress isolation, with selector resolution across Pods and Namespaces;
- native IPv4/IPv6 CIDRs, with `ipBlock.except` subtracted exactly;
- TCP, UDP and SCTP, numeric ports, `endPort` ranges and named ports (egress names are resolved per destination Pod);
- the union of every NetworkPolicy selecting a Pod, bounded by `--max-rules`, failing closed;
- optional Service ClusterIP rules ([below](#endpointslice-aware-service-clusterips)).

Older nodes receive legacy fields that make them deny more, never less.

## Dataplane model

Schema v2 rules live in a bounded `fluxvm_prules` map, next to the exact-address and peer+port maps. The VM-edge program
enforces egress; a second classifier, `fluxvm_pod_ingress`, is attached to TC egress on the host side of the VM edge
(host-to-guest traffic). It reuses `fluxvm_ct`, so policy is stateful in both directions: replies to an allowed flow pass.

FluxVM-owned maps remain private to the VM and do not mutate Cilium-private
maps. The extra TC egress filter uses preference `49153`, handle `2`; the
existing VM-edge filter keeps its previous ownership slot.

## Security behavior

The compiler never widens an unsupported rule. Important fail-closed cases:

- an unresolvable named port contributes no allow tuple;
- named egress ports require selector-resolved destination Pods; an unrestricted
  or `ipBlock` peer cannot safely supply a destination Pod's named port;
- malformed CIDRs, invalid `except`, invalid port ranges and rule-limit overflow
  cause a safe deny result;
- a disappeared Kubernetes Pod UID does not trigger a teardown-time widening;
- an isolated Pod that becomes unmanaged has generated policy cleared only when
  the Pod is still present and is no longer selected by isolation policy.

ARP, DHCPv4/DHCPv6 and IPv6 NDP are bootstrap-exempt at the VM edge. Direct
IPv6 extension-header L4 walking is not implemented; include those cases in live
conformance testing.

## Build and test

No third-party Go dependencies.

```bash
cd controllers/fluxvm-networkpolicy-controller
go test ./... && go test -race ./... && go vet ./...
CGO_ENABLED=0 GOOS=linux GOARCH=amd64 go build ./cmd/fluxvm-networkpolicy-controller   # also arm64
```

## Deploy

No image is published: `ghcr.io/zyvorai/fluxvm-networkpolicy-controller:v0.2.0` in `deploy/daemonset.yaml` cannot be
pulled. Build one (`make docker IMAGE=<your-registry>/fluxvm-networkpolicy-controller:v0.2.0`), push it, set that
name in `deploy/daemonset.yaml` (or with a kustomize `images` entry), and then:

```bash
kubectl apply -k controllers/fluxvm-networkpolicy-controller/deploy
```

The DaemonSet is non-privileged and uses `hostNetwork` only so the controller
can reach the node-local FluxVM API at `127.0.0.1`. It needs read-only access to
Pods, Namespaces, Services and NetworkPolicies, plus discovery/v1 EndpointSlices
when `--include-service-clusterips` is enabled. Kernel eBPF attachment remains
the FluxVM daemon's responsibility, not the controller Pod's.

## Configuration

| Flag | Environment | Default |
|---|---|---|
| `--node-name` | `NODE_NAME` | required |
| `--interval` | `RECONCILE_INTERVAL` | `5s` |
| `--fluxvm-url` | `FLUXVM_URL` | `http://127.0.0.1:7788` |
| `--fluxvm-token-file` | `FLUXVM_TOKEN_FILE` | empty |
| `--max-rules` | `MAX_RULES` | `64` (kernel verifier cap for `fluxvm_prules`) |
| `--max-addresses` | `MAX_ADDRESSES` | `12000` (legacy compatibility) |
| `--include-service-clusterips` | `INCLUDE_SERVICE_CLUSTERIPS` | `false` |
| `--audit` | `POLICY_AUDIT` | `false` |
| `--metrics-listen` | `METRICS_LISTEN` | `:9090` |

Kubernetes API URL/token/CA default to the standard in-cluster ServiceAccount
values. Kubernetes and FluxVM HTTPS verify certificates by default; insecure
skip is explicit opt-in only.

## Before production

Live multi-node NetworkPolicy conformance is **not** claimed. Run the live gates on a Linux KVM node with the real TC
objects, your CNI, dual-stack traffic and policy changes first. Background:
[Set 14](../../docs/secure-containers-set14.md), [Set 15](../../docs/secure-containers-set15.md) (attachment health and the
[Policy Observer](../../tools/fluxvm-policy-observer/README.md)).

<!-- FLUXVM_SECURE_CONTAINERS_SET18 -->
## EndpointSlice-aware Service ClusterIPs

`--include-service-clusterips` is opt-in. A Service VIP is emitted only when discovery/v1 EndpointSlices
show at least one potentially routable backend for that IP family and every
such backend resolves to a non-terminal Pod already selected by the
NetworkPolicy peer. The endpoint address must also belong to that Pod and the
Pod must still match the Service selector. Not-ready endpoints are ignored;
`ready: null` follows Kubernetes' `true` semantics, while
`serving: true, terminating: true` is treated as potentially routable for
connection-draining fallback. Missing/unknown/external endpoints fail closed
for that Service address family.

The controller therefore needs `get,list` on
`discovery.k8s.io/v1/endpointslices` when this option is enabled.
