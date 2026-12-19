# Veyron: cloud readiness and roadmap

Repo read: `veyron` main at `17fc64e` (v0.7.1). Veyron is a Rust binary (console, HTTPS API, CLI) whose only VM engine is
Kairon; "KubeVirt and CDI support has been removed" (`docs/architecture.md`).

## What exists toward the cloud

| Capability | Evidence | State |
|---|---|---|
| Install as a release binary, Helm chart or plain manifests | `docs/deploy.md`, `docs/install.md` | Documented; clean-room run on k3s |
| Several clusters: lists every kubeconfig context, syncs health, switches the active cluster | `docs/multicluster.md`, `src/multi_cluster` | "Not tested live"; one active cluster for all users; needs a mounted kubeconfig |
| Kairon relay client: console, logs, guest exec through `kairon-node` on port 8090 with a shared bearer token; URL template `http://{node_ip}:8090` | `src/kairon/relay.rs` | L2 on a single node |
| SSO: OIDC with RS256 and ES256 only; per-namespace role map; SCIM 2.0; MFA | `docs/sso.md`, `docs/identity.md` | Haven ES256 sign-in tested 2026-12-19 on k3s with Veyron built from `main` (released 0.7.0 predates ES256 support) |
| Tenants: tenant scopes, quota reservations across API replicas, namespace quotas | `docs/enterprise-workflows.md`, `VEYRON_TENANT_SCOPES` | Documented; aggregate tenant quota is not enforced across namespaces ("namespace quotas, not tenant-wide aggregates") |
| FinOps and cost: unit prices from `VEYRON_PRICE_*` (reference rates), budgets, chargeback, rightsizing | `src/finops`, `src/cost` | L1 |
| MCP server and client, AI assistant with approval for changes | `docs/ai.md`, `src/mcp` | L1 to L2 |
| State backup and restore to one encrypted JSON bundle | `docs/state-backup.md` | L1 |
| Multi-hypervisor discovery for migration (import into Kairon) | `docs/multi-hypervisor-discovery.md` | Documented |
| Multi-site recipe: two racks joined by WireGuard and a zone label | `docs/multi-site.md` | Documented |
| References to AWS, GCP, Azure, EKS, GKE, AKS | none found in `docs/` or `src/` | Absent |

## Gaps that matter

1. **Veyron is a view onto Kairon clusters, not a cloud console.** It has no notion of cloud accounts, regions or
   instance types.
2. **One active cluster at a time.** A fleet of regional clusters (the hosted design) needs a real multi-cluster
   control plane, or a federation layer above Veyron.
3. **Relay security on clouds.** The Kairon relay URL template defaults to plain `http://` with one shared token
   (`VEYRON_KAIRON_NODE_TLS_INSECURE=1` can skip verification for `https://`). On a cloud this crosses subnets and needs
   TLS and per-cluster tokens.
4. **Prices are placeholders.** Cost features take unit prices from environment variables; real cloud pricing is not
   fetched.
5. **Haven release gap.** Haven sign-in needs a Veyron newer than 0.7.0 (this applies to any cloud deployment that uses
   Haven as the IdP).
6. **No cloud actions in console or API**: no create-host, no TTL view.

## What to add

| Item | Interface | Size |
|---|---|---|
| Release with ES256 and the Haven callback documented | Release process | S |
| Real multi-cluster: several clusters side by side with per-cluster credentials, not a switched client | API `/clusters/:name/...` routes; console list per cluster | L |
| Cloud inventory view: hosts and cloud machines created by the provisioner, with owner, TTL and cost | Reads the provisioner API; console page | M |
| Cost model fed by real prices and usage events | Replace `VEYRON_PRICE_*` defaults with a price table per cloud, region and size, sourced from vendor price APIs | M |
| TLS and per-cluster token for the Kairon relay as defaults on cloud installs | Chart values, docs | S |
| MCP tools for provisioning, scoped by Haven agent identity and approval | New tools next to existing `src/mcp` tools; reuse the "proposal you approve" model | M |
| Tenant-wide aggregate quota | Enforcement in the API | M |

## Risks

- AI-driven provisioning can create cost. Reuse the existing approval model and require a TTL and budget on every tool
  call.
- Multi-cluster correctness: state (users, API keys) lives on the home cluster. A hosted fleet makes that a single
  point of failure.

## Test plan

| Without a cloud account | Needs a real account |
|---|---|
| kind or k3s clusters on the mini as stand-ins for regional clusters | Real cross-region latency, relay over cloud networks |
| Fake provisioner and fake price table for UI and cost tests | Real price APIs and billing reconciliation |
| Haven dev IdP for SSO and agent identity flows | Haven on a public hostname |
