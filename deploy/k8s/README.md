# Deploying `fluxvm-kube` as a DaemonSet

Runs the `DisposableVm` CRD and its node-local operator ([Kubernetes operator](../../docs/kubernetes-operator.md)) on
your cluster: one Pod per capable node with two containers, `fluxctl serve` and `fluxvm-kube`. A `DisposableVm` maps 1:1
to a VM process on the node in `spec.node`; no Pods, RuntimeClass or containerd shim are involved. (Running ordinary OCI
workloads inside a FluxVM is a different feature: [Secure Containers](../containerd/README.md).)

## Which manifests to apply

The files here pin the image as `ghcr.io/zyvorai/fluxvm:__VERSION__@sha256:__DIGEST__`, so **they cannot be applied as they
are**. Use one of:

- `deploy/k8s/gitops` (`kubectl apply -k deploy/k8s/gitops`, or point Argo CD or Flux at it): a committed rendering pinned to
  a published image, which can be older than your checkout ([GitOps](../../docs/container-image.md#gitops));
- your own rendering with `scripts/render-k8s.sh --version <ver> --digest sha256:<digest>`;
- a release's `fluxvm-k8s-<ver>.yaml`, when a release carries one.

The cluster needs pull access to `ghcr.io/zyvorai/fluxvm`, which is not public: it needs an image pull secret. Both renderings include the MicroVM controller and node agent.

## Prepare each node

Before labelling a node `ragnarok.io/fluxvm-capable=true`:

1. **KVM:** `/dev/kvm` present, virtualization enabled, kernel modules loaded.
2. **`nbd` module** in the node kernel, for image customization. The privileged `host-prep` init container loads it and
   writes `/etc/qemu/bridge.conf` ([limits](../../docs/container-image.md#what-a-daemonset-still-cannot-do)).
3. **VM images** staged under `/var/lib/fluxvm/images` (`state_dir` in `configmap.yaml`). There is no image pull path.
4. **Bridges or parents** staged on the host if you use `network_mode: tap` or macvtap.
5. **Dataplane:** eBPF is the default (`mode = "ebpf"`, `required = true`). The image carries the BPF objects, `bpftool` and
   `iproute2`, and the Pod mounts host `/sys/fs/bpf` (and `/var/run/cilium` read-only) with the capabilities it needs. Set
   `mode = "legacy"` in the ConfigMap for nodes that cannot load BPF. Cilium mode only checks the agent is there; it does not
   make FluxVM VMs Cilium endpoints. [Network Fabric](../../docs/network-fabric.md) ·
   [production dataplane](../../docs/production-dataplane.md) · [Cilium](../../docs/ebpf-cilium.md)

## Deploy

```bash
kubectl label node <node-name> ragnarok.io/fluxvm-capable=true
kubectl apply -k deploy/k8s/gitops          # from the repository root
kubectl -n fluxvm-system get pods -o wide
kubectl -n fluxvm-system logs ds/fluxvm-kube -c fluxvm-kube --follow
```

The log should show `starting DisposableVm controller` with `node` set to your node.

## Probes

The `fluxvm` container uses:

| Probe | Path | Meaning |
|-------|------|---------|
| Liveness | `GET /healthz` | Process up (auth-exempt) |
| Readiness | `GET /readyz` | State dir + dataplane when `required=true` (auth-exempt) |

`/readyz` returns HTTP **503** when `"ok": false` (until BPF/bpffs or Cilium sock
is healthy) — intentional fail-closed readiness, not a crash loop.

## Smoke test

```bash
kubectl apply -f - <<'EOF'
apiVersion: fluxvm.zyvor.io/v1
kind: DisposableVm
metadata:
  name: smoke-test
  namespace: default
spec:
  node: <node-name>
  backend: qemu
  image: /var/lib/fluxvm/images/<staged-image>.qcow2
  vcpus: 1
  memoryMib: 1024
  networkMode: user
  ttlSeconds: 300
EOF

kubectl get dvm smoke-test -w
```

`phase` should go `Pending` -> `Running` with a `vmId` populated within a
few seconds. Deleting the CR should tear down the VM before the object is
actually removed (finalizer-gated) — `kubectl delete dvm smoke-test` will
appear to hang briefly for exactly that reason, not because it's stuck.

## MicroVM (scheduled path)

The MicroVM stack (shadow-Pod scheduler and node agent) comes with the rendered manifests. With `[[auth.tokens]]` set,
create its token Secret: [microvm/README.md](microvm/README.md). Guide: [docs/microvm.md](../../docs/microvm.md) ·
[tutorials](../../docs/tutorials/microvm/README.md).

## Rebuilding the CRD manifest

`crd.yaml` is generated, not hand-written:

```bash
cargo run -p fluxvm-kube -- --print-crd > deploy/k8s/crd.yaml
```

Regenerate it whenever `crates/fluxvm-kube/src/crd.rs` changes.

## Known limitations

- No image distribution: images must already exist at the given path on the node.
- Leave `spec.node` empty only when a `fluxvm-kube --enable-placement` instance is running.
- Tap and macvtap with `hostNetwork: true` interact with your CNI.
