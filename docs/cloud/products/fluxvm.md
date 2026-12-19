# FluxVM: cloud readiness and roadmap

Repo read: `zyvor-fluxvm` main at `e18ffdf`. Proof levels are defined in the [overview](../README.md#proof-levels).

## What exists toward the cloud

| Capability | Evidence | State |
|---|---|---|
| Several VM backends: Qemu, CloudHypervisor, Firecracker, in-tree FluxVm, Vz (macOS), plus `Auto` resolved by the scheduler | `BackendKind` in `crates/fluxvm-core/src/model.rs`; `VmBackend` trait in `crates/fluxvm-core/src/backend.rs` | L1 to L2. Linux backends need `/dev/kvm` ([install.md](../../install.md)); aarch64 is experimental |
| Host compatibility checks for moving VMs (CPU flags, versions) | `fluxctl host-compat`, [host-planning.md](../../host-planning.md) | L1. Useful when a cloud pool mixes CPU generations |
| Changed-block-tracking backups to S3 or a directory, client-side AES-256-GCM, Object Lock retention, verify and test-restore | `crates/fluxvm-backup-s3`, [backup-verify.md](../../backup-verify.md) | L1 to L2 (MinIO), not on AWS |
| Fleet console ("central") with node registry, labels and `nodeSelector` placement, cordon and drain, tenants, quotas, leases, metering, webhooks, Stripe sign-up, SSO, Redis-based HA | `crates/fluxvm-agent/src/central.rs`, [mac-cloud-tenancy.md](../../mac-cloud-tenancy.md), [fleet-ha.md](../../fleet-ha.md) | L1. Written around Macs; "not yet run against real Macs" |
| Signed-release node bootstrap with a cloud-init template | `deploy/cloud-init/fluxvm.yaml`, [fleet-install.md](../../fleet-install.md) | L1 to L2 on Ubuntu; the template is already cloud-shaped |
| OIDC bearer validation on the daemon: `iss`, `aud`, signature, RS256/384/512 and ES256/384; role, tenant and actor claims | [auth-oidc-mtls.md](../../auth-oidc-mtls.md) | L1. Haven's ES256 is in the accepted set |
| OIDC sign-in to central with PKCE | [mac-cloud-tenancy.md](../../mac-cloud-tenancy.md#sign-in-with-sso-and-team-members) | L1 |
| Prometheus metrics, OTLP/JSON mapping for network observability, HMAC-signed event webhooks | [fleet-metrics.md](../../fleet-metrics.md), `crates/fluxvm-netobs/src/export.rs`, [event-webhooks.md](../../event-webhooks.md) | L1 |
| Terraform provider and Go SDK for fleet objects | `terraform-provider-fluxvm`, `go/fleet` | L1. Manages fleet objects, not cloud resources |
| Cloud API calls (AWS, GCP, Azure) | none | Absent. The word "cloud" in `fluxctl cloud` means FluxMesh, a personal cloud |

## Gaps that matter

> **Update:** gaps 1 and 2 below are addressed in code (credential sources with refresh, GCS interoperability flavor, Azure Blob store) and proven against fake servers only; see [backups-object-storage.md](../backups-object-storage.md).

1. **Backup credentials are static.** `S3Target` carries access keys and an optional session token; there is no
   instance-profile, web-identity or metadata credential source, and no refresh during long uploads.
2. **Only S3-style stores.** GCS may work through interoperability **[verify]**; Azure Blob cannot.
3. **Key management is "bring a base64 key".** The manifest records only `keyId`.
4. **Central is Mac and lease centric.** `require_lease_for_macos`, vmnet tenant networks and 24-hour lease logic have no
   Linux-cloud meaning. Linux node pools under central exist in principle (nodes are any `fluxctl serve`), but tenant
   isolation on shared Linux hosts is not a tested boundary ([proof-and-status.md](../../proof-and-status.md)).
5. **Nothing records where a host runs.** Add cloud, region, zone, instance type and nested-virt facts to the node's
   heartbeat labels.
6. **No cloud-aware egress default.** Metadata endpoints must be denied for guests ([security-and-cost.md](../security-and-cost.md#cloud-specific-hazards-to-design-out)).

## What to add

| Item | Interface | Size |
|---|---|---|
| Credential sources for `S3Target`: `static`, `env`, `web-identity`, `instance-metadata`, with refresh | New fields on the target JSON (additive, `#[serde(default)]`); CLI flags beside `--access-key-id-env` | M |
| GCS interop test and fixes | none | S |
| Azure Blob `ObjectStore` | Same trait; new `Target` variant `azure` | M |
| KMS envelope encryption, manifest v2 | `LayerEncryption` gains `wrappedKey`, `kmsKeyRef`; reader supports v1 and v2 | M |
| Host facts and labels from cloud metadata | `fluxvm-agent node` reads IMDS-style endpoints once and sets labels; refuses to join without `/dev/kvm` | S |
| Cloud-host policy profile: default-deny of metadata addresses and link-local ranges, in the host egress policy | Config profile plus doctor check | S |
| Provisioner facade in central: "add capacity" call, drain-then-delete | New fleet API routes, OpenAPI entries | M (after the provisioner exists) |
| Usage-event stream beside the ledger | New event types on the existing sink machinery | M |
| Central tenancy for Linux pools without leases | Policy changes and tests | L |
| Linux-host sizing and nested-virt performance report per cloud | Docs and benchmarks (`scripts/bench-*.sh` exist) | M |

## Risks

- Hand-rolled SigV4 client: adding STS, GCS or session refresh pushes toward either more handwritten code or a vetted
  SDK. Binary size, licence and the "few dependencies" posture are a decision.
- Changing the manifest format risks old chains. Keep readers backward compatible and test restores of v1 chains.
- Central's HA and tenancy have not run on real hosts; a hosted offering inherits that.

## Test plan

| Without a cloud account | Needs a real account |
|---|---|
| MinIO with Object Lock for S3 behaviour (already used by Kairon's lab); LocalStack STS for AssumeRoleWithWebIdentity shape **[verify coverage]**; Azurite for Blob; fake-gcs-server for GCS JSON API (the interop XML API may not be emulated **[verify]**) | Real S3 and KMS IAM behaviour, GCS interop, Blob auth |
| A fake metadata server for the credential source and the host-facts reader | Real instance metadata per cloud |
| Existing `sim-node` and `fleettest` for central scale and placement | Nested-virt boot and density on each cloud; `/dev/kvm` presence on real instances |
| Unit tests for envelope format and v1 compatibility | KMS latency and quota |
