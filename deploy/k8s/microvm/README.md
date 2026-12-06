# Deploying FluxVM MicroVM

Kubernetes-scheduled MicroVMs: a controller and a node agent that drives the local `fluxctl serve`. Guide:
[docs/microvm.md](../../../docs/microvm.md) · [tutorials](../../../docs/tutorials/microvm/README.md).

## Deploy

`controller.yaml` and `node-agent.yaml` here carry image placeholders. Apply the stack through a rendering, which also
brings the FluxVM DaemonSet ([which manifests to apply](../README.md#which-manifests-to-apply)):

```bash
kubectl apply -k deploy/k8s/gitops          # from the repository root
```

When `fluxctl serve` requires a token (`[[auth.tokens]]`), give it to the node agent:

```bash
kubectl -n fluxvm-system create secret generic fluxvm-microvm-token \
  --from-literal=token="$FLUXVM_TOKEN" --dry-run=client -o yaml | kubectl apply -f -
```

Do not `kubectl apply -f` this whole directory: `secret.yaml` holds a `REPLACE_ME` token that would overwrite yours, and
`servicemonitor.yaml` needs the Prometheus Operator CRDs. For plain Prometheus, scrape `:9108`
(`deploy/prometheus/fluxvm-scrape.yaml`). CRDs alone: `fluxvm-microvm --print-crd | kubectl apply -f -`.

## Defaults

- The controller runs without `--convert`. Shadow Pods request only `10m` CPU and `32Mi`.
- MicroVMs converted from a `DisposableVm` (opt-in) get `microvm.fluxvm.zyvor.io/driven-by=fluxvm-kube`, so the node agent
  does not create the VM twice.
- A `GuestImage` is Ready when `spec.source` exists on the node; a MicroVM's `spec.image` may name it.
