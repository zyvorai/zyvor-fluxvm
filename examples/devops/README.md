# DevOps examples

Jobs that drive FluxVM should gate on `/healthz` and `/readyz`, never on "the process exists". The contract Fabric relies
on: [fabric-fluxvm-readyz.json](../../docs/contracts/fabric-fluxvm-readyz.json). Commands run from the repository root.

## Unit tests (no KVM)

```bash
python3 -m unittest examples.devops.test_contract examples.devops.test_examples
bash scripts/test-devops-gate.sh
bash scripts/test-upgrade-snapshot.sh
```

## Against a live node

```bash
sudo ./scripts/bootstrap-host.sh                  # then build, install and start `fluxctl serve` (see the README)
export FLUXVM_URL=http://127.0.0.1:7788
unset FABRIC_URL                                  # picks https://127.0.0.1:9095, then http
ZYVOR_CHECK_FLUXVM=1 bash scripts/devops-gate.sh
sudo -E ./scripts/test-lab-verify.sh              # optional: the full post-deploy pack
```

A guest from the production spec (edit the image and key first):

```bash
fluxctl --config /etc/fluxvm.toml create --spec examples/create-vm-prod.json
```

## Upgrading next to Fabric

```bash
sudo ./scripts/upgrade-snapshot.sh snapshot --tag before-fabric-0.3
# install the new fluxvm
./scripts/upgrade-snapshot.sh verify
# then run Fabric's upgrade-rollback.sh snapshot/verify
```

## GitOps

`deploy/k8s/gitops` renders FluxVM's own Kubernetes workloads from a pinned image ([details](../../docs/container-image.md#gitops)).
It does not replace Fabric's operator.
