# A hosted, managed multi-tenant offering

**Status: design (L0).** The tenancy primitives exist in several products at L1 and L2. A cloud-hosted service made of
them has not been built or run.

## First, an honest boundary

FluxVM's own status page says: "Multi-tenant controls are opt-in, not a public-cloud boundary" ([proof-and-status.md](../proof-and-status.md)).
FluxVM central's tenancy (tenants, leases, quotas, metering) is "implemented with unit and in-process HTTP tests. Not
yet run against real Macs" and is designed around leasing whole Macs ([mac-cloud-tenancy.md](../mac-cloud-tenancy.md)).
A hosted offering on Linux hosts is therefore **new product work**, not a configuration of what exists. This page is
the shape of that work.

![Hosted multi-tenant control plane: global control plane, per-region plane, isolation ladder, residency](assets/hosted-multitenant.svg)

## Tenancy primitives that exist

| Layer | Mechanism | Source |
|---|---|---|
| Identity | Haven **realms are tenants or environments**; realms declared as code and reviewed through Guard; SCIM 2.0 per realm; one IdentityPlane per region or management cluster | Haven `docs/private-cloud.md`, `docs/scim.md` |
| Fleet | Central tenants with bearer tokens, API keys, roles (viewer, member, admin, owner), SSO, per-tenant quotas (`max_vms`, `max_vcpus`, `max_memory_mib`, `max_leased_hosts`, `max_snapshots_per_vm`) checked against a ledger before placement, `429` on breach; HA with a Redis leader lock | FluxVM [mac-cloud-tenancy.md](../mac-cloud-tenancy.md), [fleet-ha.md](../fleet-ha.md) |
| Network | Optional per-tenant vmnet networks (`isolate_tenant_networks`), per Mac; egress policy in the host kernel | `mac-cloud-tenancy.md`, [egress-policy.md](../egress-policy.md) |
| Kubernetes | `MachineQuota`, `MachineDisruptionBudget`, admission webhook, namespace isolation and network default-deny in `values-production.yaml` | Kairon `docs/STATUS.md` |
| Machine API | Kryton projects (namespaces), per-project quotas (`maxMachines`, `maxVCPU`, `maxMemoryMiB`, `maxDiskGiB`), per-project API-key roles, TTL, rate limiting, signed webhooks | Kryton `internal/quota`, `docs/GA.md` |
| Console | Veyron tenant scopes (`VEYRON_TENANT_SCOPES`), namespace roles via OIDC claims, tenant quota reservations "across API replicas" | Veyron `docs/enterprise-workflows.md`, `docs/sso.md` |

Known limits of those primitives that matter here:

- Kryton: schedules, webhook deliveries and the audit window are **in-process state, single replica** (`docs/GA.md`).
- Veyron: its multi-cluster support has one active cluster at a time, switched for everyone; accounts live on the home
  cluster ([multicluster.md in Veyron](https://github.com/zyvorai/veyron/blob/main/docs/multicluster.md)).
- Central: the VM ledger covers only VMs created through central; direct-to-node VMs are not metered.
- Haven: multi-site is "not built, designed in".

## Isolation ladder

| Rung | What is shared | Isolation | Cost shape | Our recommendation |
|---|---|---|---|---|
| L1 | Hosts, control plane | KVM guest isolation, namespace and quota, network policy | Cheapest, best density | Only for trusted or low-risk tenants until reviewed and tested |
| L2 | Control plane | Dedicated host pool per tenant (labels plus `nodeSelector`; cordon) | Pay for idle headroom per tenant | Default for paying external tenants |
| L3 | Nothing | Dedicated control plane and hosts per tenant, possibly in the tenant's own cloud account | Highest | For regulated tenants; this is also "bring your own cloud" |

Decision needed: which rung the first hosted release sells ([roadmap.md](roadmap.md#decisions-needed)). The
no-shared-hosts option (L2 or L3 only) avoids the hardest claim, at the cost of density. Whatever the rung, the cloud
hosts need nested virtualization or bare metal, and nested virtualization adds a layer to the threat model
(guest breakout into the cloud's own hypervisor boundary). A security review of the nested setup is part of the work.

## Quotas

Two quota planes, both needed:

1. **Product quotas**: what a tenant may create (machines, vCPUs, memory, disk, snapshots), already modelled in central,
   Kairon and Kryton.
2. **Cloud quotas**: what the provider account allows (instances per region, vCPU limits per family). A hosted service
   must read these ([provisioning.md](provisioning.md)) and refuse or queue before the cloud does. Raising cloud quotas
   can take time, so capacity planning belongs in the operating runbook.

## Billing hooks as events

Metering today is a ledger: per tenant `vm_seconds`, `vcpu_seconds`, `memory_mib_seconds`, lease seconds, starts, exported
as CSV (`fluxctl fleet usage`), plus Stripe-based sign-up and invoices in the Mac cloud ([mac-cloud-billing.md](../mac-cloud-billing.md)).
FluxVM also posts signed outbound events with delivery ids and retries ([event-webhooks.md](../event-webhooks.md)).

Design: make **usage events a first-class stream**, so billing, quota, analytics and the status page all consume the same
facts.

```text
usage.interval  { tenant, region, resource: "vm"|"host"|"disk"|"backup-bytes"|"egress-bytes",
                  id, class, quantity, unit, start, end, source, event_id }
lifecycle       { tenant, id, kind: created|started|stopped|deleted, at, actor }
```

Rules: idempotent on `event_id` (consumers dedupe, as the webhook headers already allow); emitted by the component that
knows the truth (the provisioner for cloud hosts and machines, central for VMs, the storage layer for bytes); never
computed from the cloud bill. The cloud bill reconciles the totals afterwards and flags drift. Pricing and invoicing stay
in a billing system (Stripe is in use for the Mac cloud); the events are the interface. Size: M for the schema and
emitters, L to cover storage and egress honestly.

## Regions and data residency

- **Home region** hosts the global control plane: Haven, the tenant registry, billing, the status page.
- **Region planes** hold tenant workloads and the data attached to them: VM hosts, backups and images in that
  region's object store, region-local logs.
- A tenant pins a region at creation. Moving later is a migration product, not a toggle.
- **What is not region-pinned** unless designed: Haven realm data (one plane today), usage events, audit streams,
  support access logs. Decide per item and state it. This is a precise claim customers will ask about, so we should not
  make it before the data flows are mapped.

## Status page and SLOs

- Service level indicators we can compute from what exists: API availability and latency from Prometheus metrics (all
  five products expose them), host health from central's heartbeat (nodes count unhealthy after 30 s), VM start latency
  from lifecycle events, backup success from `backup-verify` results.
- SLO targets are a business decision and **we propose none here**. Publishing a number before measuring on real hosts
  would repeat the pattern the proof pages warn against.
- Status page: a separate, independently hosted site, fed by synthetic probes from outside the platform, not by the
  platform's own metrics. It must not live on the infrastructure it reports on.
- Honest note: central HA is Redis-leader-based and "not yet run on real hosts" ([mac-cloud-tenancy.md](../mac-cloud-tenancy.md)).

## Abuse controls

A public hosted service that runs arbitrary VMs will attract abuse. Existing building blocks and the gaps:

| Control | Exists | Gap |
|---|---|---|
| API rate limits | Kryton per-key token bucket (`KRYTON_RATE_LIMIT_RPS`); Haven login limits | Not uniform across products; no per-tenant global limit |
| Email verification on sign-up | Central (`signup_require_email_verification`, default true) | No fraud scoring, no payment-before-compute option |
| Egress policy | Host kernel nftables or eBPF policy, deny by default optional ([egress-policy.md](../egress-policy.md)) | Needs a hosted default: block or rate-limit outbound mail and scanning ports, cap egress bytes |
| Spend and size caps | Quotas, TTL | A hard monthly spend cap that stops creation; instance-size allow-list |
| Detection | Audit logs; FluxVM network observability (`fluxvm-netobs`) flow records | No automated rules for mining, scanning or spam; no abuse workflow |
| Takedown | Stop and delete APIs | A freeze state that preserves disks for investigation, and a documented process |

## Support access with Haven agent identities

Support staff should not hold standing admin tokens on tenant resources. Haven's agent identities are a fit:

- An **agent identity** has an owner (a named staff member), an allow-list of scopes, roles and audiences, and short-lived
  credentials (`hvag_...`, 60 s to 7 days, token TTL 30 to 900 s). Roles in the token are the intersection of the agent's
  and the owner's current roles. Tokens carry `act` for the actor (`docs/agent-identities.md`).
- **Time-boxed grants** give a role for a window with a reason (`docs/time-boxed-access.md`); **access review** records
  recertification (`docs/access-review.md`).
- Flow: the tenant (or the on-call process with a recorded reason) approves; Haven issues a grant that expires; the
  support tool gets a 5-minute token scoped to one tenant's realm or namespace; every use lands in the hash-chained audit
  stream. Tenant-visible audit entries for support actions are a requirement, not an option.
- Gaps: a tenant-approval step (Kairon has a `MachineActionApproval` CRD; Haven has consent for MCP clients; Kryton's `protect`
  package is per-machine delete protection, not an approval flow), and per-tenant scoping across products that do not yet read Haven roles uniformly.

## Compliance and legal

Out of scope for engineering design but gating: terms of service and acceptable use, data processing terms, the
cloud providers' acceptable use for nested virtualization and resale **[verify]**, Windows guest licensing (Kryton), and
macOS licensing for Mac hosts (see [running-on-clouds.md](running-on-clouds.md#the-mac-cloud-is-a-different-track)).
Zyvor's licence is the Zyvor Production Licence v2.0 and Kairon states "a commercial license is required to run it beyond the free grants of the [Free Use Addendum](https://github.com/zyvorai/zyvor-fluxvm/blob/main/FREE-USE-ADDENDUM.md)"
(`docs/SUBSCRIPTION-MODEL.md`); a hosted service by Zyvor and a hosted service by someone else are different
questions: decision needed.

## Effort and risks

| Item | Size |
|---|---|
| Generalise central tenancy to Linux hosts and cloud hosts (non-leased pools, per-tenant host pools) | L |
| Usage-event stream and emitters | M to L |
| Tenant registry, signup, plan model, per-tenant Haven realm automation | L |
| Region plane automation (IaC owns this, provisioner fills it) | L |
| Abuse controls and takedown workflow | M |
| Support-access flow and tenant-visible audit | M |
| Status page and external probes | S |
| Kryton and Veyron HA gaps (single replica; one active cluster) | M each |

Top risks: selling isolation we have not tested; abuse and cost runaway on a public signup; Haven as a single point of
failure for control and cloud credentials; central HA and tenancy never having run on real hosts; nested-virt capacity
and price on each cloud.

## Test plan

Without a cloud account: a simulated fleet (the `fluxvm-agent sim-node` command and the Go `fleettest` server already
simulate nodes, see [fleet-quickstart.md](../fleet-quickstart.md) and [fleet-sdk.md](../fleet-sdk.md)) for quota, ledger and
placement; fake provisioner; event-stream replay for billing totals; Haven dev mode for support-access flows. Needs real
accounts: nested-virt isolation review, noisy-neighbour behaviour, real egress and abuse tests, region failover.
