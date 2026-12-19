# Provisioning machines on AWS, GCP and Azure through one API

**Status: design (L0).** No provisioning code exists in any product. The pieces it would plug into do exist, and are
named below.

## Two things to provision

| | Cloud machine | Cloud host |
|---|---|---|
| What | One cloud VM is the machine a user asked for | One cloud VM (nested-virt capable) that runs FluxVM and many microVMs |
| Who asks | A person or agent through Kryton (or Veyron) | The platform itself, to add capacity |
| Nested virtualization | Not needed | Needed (or bare metal) |
| Lifecycle owner | Kryton provider, TTL reaper | Provisioner plus FluxVM central (placement, drain) |
| Fits existing code | Kryton's `provider.Provider` interface | Central's node registry, `deploy/cloud-init/fluxvm.yaml`, drain modes |

"One API" means one set of verbs and one resource model above both, with the cloud differences hidden in drivers. The
user-facing surface is Kryton's existing REST contract for machines and FluxVM central's fleet API for hosts; the new
part is a shared component below them.

## The provisioner

A small service (or library) with a driver per cloud. Products do not import cloud SDKs.

![Kryton's cloud provider: guardrails, image mapping, networking and tags between the API and cloud drivers](assets/kryton-cloud-provider.svg)

Sketch of the driver contract, in pseudo-Go for clarity. This is a design sketch, not code in any repo.

```go
// One implementation per cloud. All calls take a Scope (account/project/subscription, region)
// and return provider-neutral results. Names are illustrative.
type Driver interface {
    Name() string                                   // "aws" | "gcp" | "azure"
    Preflight(ctx, scope) error                     // credentials work, quotas readable, region allowed
    Sizes(ctx, scope) ([]Size, error)               // live list, with NestedVirt bool (never hard-coded)
    ImageFor(ctx, scope, catalogID string) (ImageRef, error)
    Create(ctx, scope, req CreateRequest) (Instance, error)  // idempotent on req.ClientToken
    Get(ctx, scope, id string) (Instance, error)
    List(ctx, scope, filter TagFilter) ([]Instance, error)   // used by the orphan sweep
    Start(ctx, scope, id string) error
    Stop(ctx, scope, id string) error
    Delete(ctx, scope, id string) error             // also removes disks and NICs it created
    Snapshot(ctx, scope, id, name string) (SnapshotRef, error)
}
```

`CreateRequest` carries: size class, catalog image id, project and tenant, TTL, labels, network profile, and the
bootstrap payload (cloud-init or the cloud's equivalent: AWS user data, GCP metadata startup script, Azure custom
data). Ownership is stamped on every resource the driver creates.

### Ownership tags

Every cloud resource gets, at creation (not afterwards):

| Key | Value | Why |
|---|---|---|
| `created-by` | `kryton` or `fluxvm-provisioner` | Guardrail: IAM policies and the reaper only touch resources with this tag |
| `zyvor-tenant` | tenant or project id | Billing attribution, per-tenant cleanup |
| `zyvor-id` | the Machine or host id | Join between cloud inventory and our records |
| `zyvor-expires` | RFC 3339 time | TTL; the reaper deletes after this |

GCP labels allow only lowercase letters, digits, underscores and dashes, and have length limits, so the driver must
sanitise values (timestamps become epoch seconds). Azure and AWS tag limits differ too **[verify limits per cloud]**.

### Idempotency, quotas and failure

- **Idempotent create.** Each cloud has a mechanism: AWS `ClientToken`, GCP `requestId`, Azure's PUT semantics on a
  deterministic resource name **[verify each]**. The driver derives it from the Machine id so a retry never double-creates.
- **Capacity and quota errors are normal.** "No capacity in this zone" and "quota exceeded" are expected results with a
  retry or fall-back-zone policy, surfaced to the user as a precondition failure (Kryton already has `ErrPrecondition`,
  mapped to HTTP 409).
- **Two-phase delete.** A host is drained first, using central's existing drain modes (`cordon`, `evict-ephemeral`,
  `reschedule`; [mac-cloud-tenancy.md](../mac-cloud-tenancy.md#drain)), then terminated. Note the drain page says rescheduling
  recreates a VM from its spec and carries no disk state on `vz`; for Linux backends check what moves
  ([host-compat in host-planning.md](../host-planning.md)).
- **Orphan sweep.** The reaper lists by tag and compares to our records; resources with `created-by` but no record are
  reported first and deleted only after a grace period.

### Where it lives

| Option | For | Against |
|---|---|---|
| A. Inside FluxVM central | Central already has the node registry, tenants, quotas, metering, a Terraform provider and an OpenAPI schema (`schemas/fleet-openapi.yaml`) | Central is Rust and Mac-centred today; Kryton and Kairon would call it for host capacity, adding a dependency on FluxVM central |
| B. Inside Veyron | Veyron already has cost and FinOps modules and is "the command center" | Veyron targets Kubernetes clusters; hosts for non-Kubernetes FluxVM fleets would be out of scope |
| C. A new standalone service | Clean boundary, one security review, any language | One more thing to run and version |

Recommendation: **C, with a thin facade in central** (a "provision hosts" API that calls C). Decision for you in
[roadmap.md](roadmap.md#decisions-needed). Language: Go has the most mature SDKs for all three clouds and matches
Kryton, Kairon and Haven; central and FluxVM are Rust. This is a preference, not a finding.

### Relationship to infrastructure as code

Another effort is building a Terraform slice. The clean split:

- **IaC owns the landing zone**: VPCs, subnets, buckets, KMS keys, the OIDC identity providers that trust Haven, the
  roles the provisioner assumes. Slow-changing, reviewed.
- **The provisioner owns dynamic resources**: hosts and machines that come and go in minutes, with tags and TTLs.
- The existing `terraform-provider-fluxvm` manages FluxVM fleet objects (`tenant`, `lease`, `vm`, `pool`, `network`,
  `volume`, `webhook`, `api_key` resources in `terraform-provider-fluxvm/docs/resources`), not cloud resources. It is a
  natural place to expose "a host pool" later, but that is not designed here.

## Autoscaling hosts

Central places VMs on the node with the best residual capacity and honours labels and cordons. It does not create
nodes. Host autoscaling is a loop: pending placement or low headroom, then provision, wait for registration, place.
Kairon has its own `MachineAutoscaler` for Machines; its relationship to node scaling is not designed here.
Scale-down must go through drain.

## Image mapping

Kryton's catalog has image ids (`internal/catalog`) that match CDI DataSource names on the `kubevirt` provider and
image files for `libvirt` ([docs/GA.md](https://github.com/zyvorai/zyvor-kryton/blob/main/docs/GA.md)). A cloud
provider needs a table per cloud and region from catalog id to AMI, Compute Engine image, or Azure image reference,
produced by a build pipeline we have not written. Windows images bring licensing choices (cloud-provided licence
included in the price, or bring your own). See [Kryton](products/kryton.md#gaps-and-risks).

## Test plan

| What | Without a cloud account | Needs a real account |
|---|---|---|
| Driver logic, idempotency, tag sanitising, state machine, reaper | Fake drivers; table tests | |
| AWS API shape | LocalStack (mock of EC2 control plane; it does not boot VMs; coverage of the services in use needs checking **[verify]**) | |
| GCP, Azure API shape | No dependable emulator of Compute; record and replay with recorded fixtures | |
| Instance metadata flows (cloud-init, tokens) | Fake metadata server at a link-local-style address | Real metadata behaviour per cloud |
| Quota and capacity errors | Injected faults in fakes | Real error codes and wording |
| Nested virtualization works at all | No | Yes. A one-host smoke: launch, `fluxctl doctor`, start a Firecracker VM, record boot time |
| Cost guardrails and reaper | Fake clock | One real sweep with a billing alert in place |

## Effort (sizes are relative; no dates)

| Item | Size |
|---|---|
| Driver interface, fakes, tag model, reaper | M |
| AWS driver | M |
| GCP driver | M |
| Azure driver (NIC, disk and VM are separate resources) | L |
| Host bootstrap and central registration handshake | M |
| Host autoscaler with drain | L |
| Image build and mapping pipeline | L |
