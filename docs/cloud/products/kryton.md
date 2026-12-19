# Kryton: cloud readiness and roadmap

Repo read: `zyvor-kryton` main at `55c2eff`. Kryton is a Go service (`krytond`) with a REST and CloudEvents contract, a
CLI (`krytonctl`), an MCP server and a web UI. Its GA path is the `kubevirt` provider (`docs/GA.md`).

## What exists

| Capability | Evidence | State |
|---|---|---|
| A backend-agnostic `Provider` interface | `internal/provider/provider.go` | L1 to L2 |
| Four providers selected by `KRYTON_PROVIDER` (`demo`, `dockur`, `libvirt`, `kubevirt`) | `cmd/krytond/main.go`, `internal/config/config.go` | GA is `kubevirt`; `dockur` and `libvirt` are lab or native paths |
| Projects, per-project quotas (machines, vCPU, memory MiB, disk GiB), API-key roles, rate limiting, TTL with a reconciler, scheduled power actions, delete protection | `internal/quota`, `internal/reconciler`, `internal/protect`, `docs/GA.md` | L1 to L2. Single replica only (schedules, webhook deliveries, audit window are in process) |
| Catalog of images (Linux templates and Windows images by id), golden images | `internal/catalog`, `docs/GOLDEN-IMAGES.md` | L1 to L2 |
| OIDC browser SSO next to API keys; accepts RS256 and ES256 only | `internal/oidc/jwt.go` | L1; compatible with Haven's ES256 |
| MCP server with read-only default, `--allow-write` (machines labelled `created-by=mcp` with a TTL), `--allow-destructive` | `docs/MCP.md`, `internal/mcp` | L1 |
| Prometheus metrics, audit, HMAC webhooks, CloudEvents stream | `docs/OBSERVABILITY.md` | L1 |
| Atlas (storage control plane) integration | `docs/ATLAS.md` | L1 |

### How a provider is implemented

`Provider` has these methods, all keyed by `project` and machine id: `Name`, `Health`, `Capabilities`, `Create`, `Get`,
`List`, `Start`, `Stop`, `Delete`, `Snapshot`, `ListSnapshots`, `RestoreSnapshot`, `DeleteSnapshot`. Providers return
sentinel errors (`ErrNotFound`, `ErrConflict`, `ErrUnsupported`, `ErrInvalid`, `ErrTooLarge`, `ErrPrecondition`) that the API
maps to HTTP status. `Capabilities` reports `snapshots`, `networks`, `ttl`, `liveMigration`, `console`, `goldenImages`.
A provider returns a `Machine` with a `ProviderRef` (provider, namespace, name) so operators can cross-reference the
backing object. Optional interfaces extend it, for example `ConsoleResolver` (`internal/provider/console.go`). The
`libvirt` provider shows the lightweight pattern: it shells out through a fixed allow-list (`virsh`, `qemu-img`,
`genisoimage`) with no shell. `main.go` builds the chosen provider in one `switch` on `cfg.Provider`.

A new provider is therefore: a package under `internal/`, a config block, a `case` in `krytond/main.go` and in
`cmd/kryton-image`, a catalog mapping, and tests that run the same contract suite as the others.

## Design: a cloud provider

![Kryton cloud provider design](../assets/kryton-cloud-provider.svg)

**One Kryton machine equals one cloud VM** (no nested virtualization), selected by `KRYTON_PROVIDER=aws|gcp|azure` or, better,
a single `cloud` provider that holds several accounts and regions as configuration, so one Kryton can place machines in
all three clouds.

| Provider method | Cloud behaviour |
|---|---|
| `Create` | Validate guardrails, map image and size, create network interface and disk as needed, launch with ownership tags and user data, return `Machine` in `Provisioning` |
| `Get` and `List` | Read by tag and id; derive state; IP addresses; console target where the cloud offers one |
| `Start` and `Stop` | Cloud start and stop. Stopped instances still bill for disks |
| `Delete` | Terminate and remove disks and NICs created for the machine |
| `Snapshot` family | Cloud disk snapshots of the root and data disks |
| `Capabilities` | `snapshots` true; `liveMigration` false; `networks` partial; `ttl` true via the reconciler; `goldenImages` via image build pipeline |

Design points:

- **Image mapping.** Table from catalog id to AMI, Compute Engine image or Azure image reference, per region, produced
  by a build pipeline. Linux templates first; Windows is a decision (see Risks).
- **Networking.** One subnet and security group (or firewall rules, or NSG) per project; no public address by default;
  RDP and SSH through a broker, because Kryton's dockur path already binds RDP and console to loopback unless
  `publicBind` is set, and that posture should carry over.
- **Cost guardrails.** Required TTL (extend `ttlMinutes` default from `0 = no expiry` to a mandatory value for cloud
  providers), size allow-list, per-project budget on top of the existing quota (cost estimate per machine), refusal
  when over budget.
- **Tags.** `created-by=kryton`, `kryton-project`, `kryton-id`, `kryton-expires` on every resource, immutable by the
  provider's own role.
- **Reconciler.** The existing TTL reconciler extends to an orphan sweep by tag.
- **Credentials.** From Haven federation or instance identity, never a key in Kryton's config
  ([identity-federation.md](../identity-federation.md)). The Kubernetes client for the `kubevirt` provider already supports
  a token file and client certificates; the cloud provider needs the same discipline.
- **Where the SDK code lives.** Prefer calling the shared provisioner ([provisioning.md](../provisioning.md)) so Kryton does
  not carry three SDKs. Kryton's own value is the machine contract, quotas and UI.

The `kubevirt` provider remains the route to Windows on bare metal or nested-virt hosts; the new provider is for
machines that are cloud-native VMs.

## Gaps and risks

- **Single replica.** A hosted multi-tenant Kryton needs shared state (`keys.json`, schedules, audit window are local).
- **Windows licensing and images** on public clouds: cloud-licensed images or bring-your-own; sysprep and golden image
  pipelines per cloud. Decision needed.
- **Machine state has two sources of truth** (Kryton records and the cloud). Drift handling is the reconciler's job and
  the main source of bugs in this class of system.
- **`Machine` model fields** such as `Dockur` options are provider-specific; a cloud block would follow the same
  pattern (`Cloud *CloudOptions`: instance family, zone preference, spot or preemptible).
- **Cost safety of the MCP path.** `--allow-write` machines get a TTL; make the TTL mandatory and low for agents.

## What to add

| Item | Size |
|---|---|
| Contract test suite shared by all providers (if not already shared), then a fake cloud driver | S to M |
| `cloud` provider with AWS driver first | M |
| GCP and Azure drivers | M each (Azure L) |
| Image mapping pipeline and catalog entries | L |
| Network profile and access broker | M |
| Cost estimate per machine and per-project budget | M |
| Orphan sweep in the reconciler | S |
| Shared state for multi-replica | L |

## Test plan

| Without a cloud account | Needs a real account |
|---|---|
| Provider contract tests against a fake driver; the existing `demo` provider shows the shape | Real launch times, error codes and quotas |
| LocalStack EC2 for request shape on AWS **[verify]** | Real images, user data, snapshots |
| TTL and orphan sweep with a fake clock | Billing visibility of leaked resources |
| MCP and API tests with the fake provider | Windows images and licences |
