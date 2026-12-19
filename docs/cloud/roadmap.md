# Roadmap

**No dates.** Sizes are relative: S is days of focused work, M is a few weeks, L is a quarter-scale effort for one
person; use them to compare, not to schedule. Everything here is L0 until it runs on a real account
([proof levels](README.md#proof-levels)).

Principle: **prove, then build.** Each phase ends with something run on a real cloud and written down in the proof table
before the next phase starts.

## Phase 0: decisions and accounts (before any code)

Exit: the [decisions](#decisions-needed) below are answered, three throwaway cloud accounts exist with billing alerts and
spend limits, and a rule is agreed that no credentials are shared with agents or committed.

## Phase 1: run it on a cloud as it is

Goal: learn what is true. Little new code.

| Work | Product | Size |
|---|---|---|
| One nested-virt host per cloud: install FluxVM from the signed release with cloud-init, `fluxctl doctor`, run a Firecracker, a Cloud Hypervisor and a QEMU VM, record boot times and what failed | FluxVM | M |
| Same host joined to a central; place VMs by label | FluxVM | S |
| Kairon on k3s on one cloud host, `kaironctl selftest`, then two hosts | Kairon | M |
| S3 backups with static keys to real AWS S3; GCS through interop; verify and test-restore | FluxVM | S |
| Metadata-egress guard: show a guest can or cannot reach the metadata address, then block it | FluxVM | S |
| Write the per-cloud sizing and nested-virt notes from observation, replacing the **[verify]** markers | docs | S |

Exit: rows in the proof table move from L0 to L3 for "FluxVM on AWS", "on GCP", "on Azure" (or are recorded as failed
with the reason), and the instance allow-list per cloud is evidence-based.

## Phase 2: cloud-native credentials, stores and identity

Goal: remove stored keys and add the other object stores.

| Work | Product | Size |
|---|---|---|
| Credential sources (instance metadata, web identity) with refresh | FluxVM, then Kairon | M, S |
| Azure Blob store; GCS native only if interop failed | FluxVM, Kairon | M, S |
| KMS envelope encryption, manifest v2 | FluxVM, Kairon | M |
| Haven: cloud token profile, conformance checker, public issuer guide, RSA fallback only if needed | Haven | M, S, S, S |
| First real federation per cloud: Haven token to cloud role to read and write a test bucket | Haven, FluxVM | M |
| Inbound workload identity against real EKS, GKE, AKS issuers | Haven | S to M |
| Telemetry recipes (Collector, dashboards) | all | S |

Exit: backup to each cloud with no stored key; the identity table's **[verify]** cells replaced by observed behaviour;
a federation failure-mode list (Haven down, JWKS rotation, clock skew).

## Phase 3: provisioning through one API

Goal: machines and hosts created and destroyed by software, safely.

| Work | Product | Size |
|---|---|---|
| Driver interface, fakes, tag model, reaper and orphan sweep | provisioner | M |
| AWS driver, then GCP, then Azure | provisioner | M, M, L |
| Host bootstrap and registration handshake; drain-then-delete | FluxVM, provisioner | M |
| Kryton `cloud` provider (AWS first), contract tests, TTL mandatory | Kryton | M |
| Image mapping pipeline for Linux | Kryton, FluxVM | L |
| Host autoscaler | provisioner, central | L |
| Cost estimate and budgets in the API | Kryton, Veyron | M |
| Veyron inventory view and MCP provisioning tools behind approval | Veyron | M |

Exit: create and delete a machine on each cloud through Kryton; a host added and drained automatically; a deliberate
leak (killed provisioner) is found and removed by the sweep; the budget breaker trips in a drill.

## Phase 4: hosted offering, first tenants

Goal: a small, supervised, multi-tenant service. Not a self-service public launch.

| Work | Product | Size |
|---|---|---|
| Central tenancy for Linux host pools; per-tenant host pools (rung L2) | FluxVM | L |
| Usage-event stream; billing integration | FluxVM, provisioner | M to L |
| Tenant registry and per-tenant Haven realm automation | Haven, new | L |
| Region plane automation (with the IaC effort) | IaC, provisioner | L |
| Support access with Haven agent identities and tenant-visible audit | Haven, all | M |
| Abuse controls and takedown workflow | all | M |
| Status page with external probes | new | S |
| Kryton and Veyron HA gaps | Kryton, Veyron | M each |
| Security review of nested-virt isolation and metadata guard | all | M |

Exit: two friendly tenants run for a defined period; support access and a takedown rehearsed; central HA failover
exercised on real hosts; an external review of isolation.

## Phase 5: widen and harden

Managed Kubernetes recipes; more regions; marketplace images; Windows on clouds if the licensing decision allows; shared
state and HA for Kryton; multi-site Haven; load tests (L4); bring-your-own-cloud (rung L3).

## Dependency picture

```text
Phase 1 (facts) -> Phase 2 credentials/identity/stores -> Phase 3 provisioner -> Phase 4 hosted
                                   \-> Haven public issuer ------------------^
```

The Haven public issuer and cloud token profile gate everything that wants credential-less cloud access; the
provisioner gates Kryton's cloud provider, host autoscaling and the hosted offering.

## Decisions needed

| # | Decision | Options | Recommendation | Needed by | Status |
|---|---|---|---|---|---|
| 1 | Which cloud first | AWS, GCP, Azure | AWS: S3 already works with the existing client and the nested-virt feature is documented. GCP second (nested virt flag, S3 interop). Azure last (needs Blob and an extra resource model) | Phase 0 | Decided (recommended option adopted, 2026-12-20) |
| 2 | Where the provisioner lives | In central; in Veyron; new standalone service | Standalone, with a thin facade in central ([provisioning.md](provisioning.md#where-it-lives)) | Before phase 3 | Decided (recommended option adopted, 2026-12-20) |
| 3 | Provisioner language | Go, Rust | Go (SDK maturity, matches Kryton, Kairon, Haven). Preference, not a finding | Before phase 3 | Decided (recommended option adopted, 2026-12-20) |
| 4 | Which hosted isolation rung to sell first | L1 shared, L2 dedicated pools, L3 dedicated clusters or BYOC | L2 or L3 first; L1 only after review | Before phase 4 | Decided (recommended option adopted, 2026-12-20) |
| 5 | Zyvor operates the hosted service, or customers run it in their own accounts (BYOC) | Hosted, BYOC, both | BYOC first is lower legal and abuse risk and exercises the same federation work | Phase 0 | Decided (recommended option adopted, 2026-12-20) |
| 6 | Windows on public clouds | Not yet; cloud-licensed; bring-your-own | Not yet. Linux first | Before Kryton cloud provider ships images | Decided (recommended option adopted, 2026-12-20) |
| 7 | Haven issuer hostname and ownership | Choose domain, public CA, who holds DNS | Decide once; it is pinned by every cloud trust | Phase 0 | OPEN |
| 8 | Is a public Haven acceptable for customers' private installs | Yes with a public issuer; no, use GCP JWKS upload or inbound-only | Offer public issuer for the hosted offering; document limits for private installs | Phase 2 | Decided (recommended option adopted, 2026-12-20) |
| 9 | Kubernetes optional or required for the hosted data plane | FluxVM fleet only; Kairon on k3s; both | Both supported, FluxVM fleet for sandboxes first | Phase 3 | Decided (recommended option adopted, 2026-12-20) |
| 10 | Spend limits and who approves them for the test accounts | Amounts and alert owners | Small, hard-capped, owner named | Phase 0 | OPEN |
| 11 | Licensing of a hosted service (Zyvor Production Licence v2.0) | Zyvor hosts; partners host; customers self-host | Needs your and counsel's call | Before phase 4 | OPEN |
| 12 | SLO targets | Numbers | None until phase 1 and 3 measurements exist | Phase 4 | OPEN |
| 13 | Is a new service allowed, or must everything land in existing products | New repo or not | New repo for the provisioner is cleanest | Before phase 3 | Decided (recommended option adopted, 2026-12-20) |
| 14 | Use vendor SDKs in Rust or hand-written clients (FluxVM's SigV4 is hand-written) | SDK, hand-written | Use vetted SDK crates for STS, KMS and Blob if dependency policy allows | Phase 2 | Decided (recommended option adopted, 2026-12-20) |

On 2026-12-20 the owner answered "go with the recommendations". Every row that has a written recommendation is marked
Decided with that recommendation unchanged; rows 4 and 5 keep the exact wording of their recommendation. Rows with no
recommendation, or that need real-world input, stay OPEN: 7 (issuer hostname and ownership), 10 (spend limits and
approvers), 11 (licensing of a hosted service), 12 (SLO targets).

**Nothing in this roadmap has been built or run against a real cloud.** These are design decisions at L0; no account,
credential or resource exists yet.

### Next steps (phase 0)

Derived from the decided rows:

1. Start with AWS, then GCP, then Azure (row 1): plan the first throwaway account and the nested-virt host there.
2. Plan the provisioner as a standalone Go service in a new repo, with a thin facade in central (rows 2, 3, 13). Do not
   start it before phase 3.
3. Scope the first hosted offering as BYOC, with L2 or L3 isolation first and L1 only after review (rows 4, 5).
4. Linux only on public clouds for now; no Windows images (row 6).
5. Plan a public Haven issuer for the hosted offering and document the limits for private installs (row 8).
6. Plan both FluxVM fleet and Kairon on k3s, with the FluxVM fleet for sandboxes first (row 9).
7. Use vetted SDK crates for STS, KMS and Blob if the dependency policy allows (row 14).
8. Get the OPEN answers that block phase 0: issuer hostname (7) and spend limits with named owners (10). Licensing (11)
   is needed before phase 4 and SLO targets (12) after phase 1 and 3 measurements.

## Overall effort by product

| Product | Main items | Rough total |
|---|---|---|
| FluxVM | credentials, Azure store, KMS envelope, host facts, usage events, Linux tenancy | L |
| Kairon | recipes, cloud CSI validation, credential source, labels | M |
| Veyron | real multi-cluster, inventory and cost, relay TLS | L |
| Kryton | cloud provider, image mapping, shared state | L |
| Haven | cloud token profile, conformance, KMS signer, multi-site | M to L |
| New: provisioner | drivers, reaper, autoscaler | L |
