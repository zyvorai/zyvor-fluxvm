# Kairon: cloud readiness and roadmap

Repo read: `zyvor-kairon` main at `18e9929` (v0.10.14).

## What exists toward the cloud

| Capability | Evidence | State |
|---|---|---|
| Kubernetes-native model: `Machine`, `MachineSet`, `MachineMigration`, `MachineSnapshot`, `MachineQuota`, `MachineDisruptionBudget`, `MachineBackup`, `MachineBackupPolicy`, `MachineImage`, `MachinePool`, `MachineClaim`, `VirtualNetwork`, `MachineProtectionPlan` and more | `deploy/crd.yaml`, `deploy/fleet-crds.yaml`, `ARCHITECTURE.md` | L1 to L2 on one node (k3s, Ubuntu, KVM) |
| Controller (placement, migration state machine, CSI snapshot orchestration, admission webhook), leader election for HA | `internal/controller`, `internal/leaderelection`, `docs/guides/kairon-controller-ha.md` | L1 to L2 |
| Node agent that drives FluxVM over its local API, `hostNetwork`, relay on 8090, mTLS peers on 9443 | `cmd/kairon-node`, `ARCHITECTURE.md` | L2 single node; multi-node cold migration passed on a two-host lab |
| Image handling: boot from an OCI containerDisk image or a `MachineImage` with digest; node-side digest-keyed cache (`node.imageCacheDir`) | `docs/first-vm.md`, Veyron `docs/architecture.md` | L2 single node |
| Storage: PVC-backed boot disks ("a first cut", one boot volume per Machine); its own CSI for iSCSI and NVMe-oF; CSI `VolumeSnapshot` orchestration | `docs/STATUS.md` | Experimental |
| Incremental S3 backups with Object Lock and client-side encryption, scheduled by `MachineBackupPolicy`; cross-cluster DR plans | `internal/model/machinebackupcbt.go`, `docs/runbook-backup-restore.md`, `docs/runbook-cross-cluster-dr.md` | Experimental; MinIO lab; unit-tested controller and planner |
| Dashboard OIDC login with namespace-group mapping | `charts/kairon/values.yaml` (`ui.oidc`) | L1 to L2. Dashboard secret handling needs a release that trims the secret (noted in Veyron's Haven page) |
| Telemetry: Prometheus metrics, optional OTLP/HTTP JSON traces, alert rules and dashboards in the chart | `internal/metrics`, `internal/oteltrace`, `charts/kairon` | L1 |
| Mac Fabric: nodes publish chip and nested-virt facts as labels | `docs/macos-cluster.md` | Experimental, not run on real Macs |
| Cluster API provider | `docs/design-cluster-api-provider.md` | Scoped, **not built**; needs `ownerReferences`, absent today |

Evidence that nested KVM works for Kairon at all: "Host OS: Ubuntu 24.04, x86_64, KVM available (nested KVM worked)"
(`docs/getting-started.md`). The hypervisor underneath is not named.

## Gaps that matter

1. **Kairon assumes self-managed nodes.** Nothing documents running `kairon-node` on EKS, GKE or AKS node groups, with
   KVM, privileged host access and node-to-node ports.
2. **Cloud block storage is untested for Machine disks.** The bundled CSI targets iSCSI and NVMe-oF; cloud disks would
   come through the cloud's CSI driver, as PVC-backed boot disks, and snapshots through `VolumeSnapshot` classes
   **[verify per cloud]**. Cross-node resume of hibernated Machines needs a shared directory and an Atlas RBD disk today.
3. **Live migration and cloud networks.** Live migration needs host-to-host connectivity on its own ports; cloud
   security groups and overlay choices are unexamined. Cold migration is the safer first claim.
4. **Backup credentials** are Secret-held static keys with optional session token; no web-identity source.
5. **No node lifecycle on clouds.** Kairon schedules Machines onto nodes; it does not add nodes. `MachineAutoscaler` scales
   Machines, not hosts.
6. **Image registries.** Image pulls assume the node can reach the registry; private ECR, Artifact Registry and ACR need
   pull credentials via the cloud identity.

## What to add

| Item | Interface | Size |
|---|---|---|
| Install recipe and conformance run on k3s on each cloud (one node, then two) | `kaironctl selftest` profile on cloud; docs in `docs/deploy/` | M |
| Managed Kubernetes recipe: node pool with nested virt, DaemonSet permissions, ports | Chart values and docs | M per cloud |
| Cloud CSI boot-disk path validated with snapshots | `MachineSnapshot` against EBS, Persistent Disk, Azure Disk classes | M |
| `credentialsSource` on `S3BackupTarget` (web identity, instance metadata) | CRD field plus node-agent resolution; depends on [FluxVM](fluxvm.md) | S |
| Azure Blob and GCS targets (`target.azure`, `target.gcs` or interop) | `BackupTarget` union gains variants | S to M (after FluxVM) |
| Node labels from cloud facts (cloud, region, zone, instance type); topology spread by zone | Node agent labels; existing `topologySpreadConstraints` | S |
| Interface to a host provisioner: request nodes when `Pending` due to capacity | Controller emits an event or CR; provisioner reacts | M to L |
| Registry credentials via workload identity | Chart values | S |

## Risks

- Kairon is a hand-rolled API server client ("no client-go"); adding cloud SDKs inside it would break that posture.
  Keep cloud code out of Kairon: it should consume labels, Secrets and CRDs only.
- Experimental status of backups, DR, hibernate and fencing means cloud claims should be limited to what has run.
- Licensing: "a commercial license is required to run it beyond the free grants of the [Free Use Addendum](https://github.com/zyvorai/zyvor-fluxvm/blob/main/FREE-USE-ADDENDUM.md)" (`docs/SUBSCRIPTION-MODEL.md`); a hosted offering by anyone
  needs a licence decision.

## Test plan

| Without a cloud account | Needs a real account |
|---|---|
| kind or k3s on the shared mini for controller, webhook, CRD and scheduling tests (already done this way) | KVM on real cloud instances; privileged DaemonSet admission on managed clusters |
| MinIO for backup rows (`scripts/lab-cbt-backup.sh`) | Cloud CSI snapshots, real object-store IAM |
| Fake node labels for zone spread | Real zone failure behaviour; node replacement |
