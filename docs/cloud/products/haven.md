# Haven: cloud readiness and roadmap

Repo read: `zyvor-haven` main at `ebff3cc` (0.2.0). Haven is a Go identity server (`haven-idp`) with a Kubernetes
controller that turns one `IdentityPlane` resource into the server, a CloudNativePG database, certificates and ingress,
plus a console.

## What exists

| Capability | Evidence | State |
|---|---|---|
| OIDC core: authorization code with PKCE S256, refresh rotation, `client_credentials`, discovery, JWKS with rotation, introspection, revocation | `README.md`, `internal/idp/oidc/oidc.go` | L1 to L2 |
| ES256 tokens; discovery lists only `ES256` | `internal/idp/keys`, `oidc.go` | Implemented; cloud acceptance untested |
| DPoP sender-constrained tokens; `private_key_jwt` and mTLS client authentication | `docs/dpop.md`, `docs/client-authentication.md` | L1 |
| Agent identities: owner, scope, role and audience allow-lists, `hvag_` credentials, RFC 8693 exchange, `act` claim | `docs/agent-identities.md` | L1 |
| Workload identity (inbound): exchange of a platform token (Kubernetes projected token) for a Haven token, pinned issuer, audience, subject, JWKS inline or by URL, SSRF-hardened fetch | `docs/workload-identity.md` | L1; software-signed tokens only; "not been run against a real cluster or a cloud issuer" |
| SCIM 2.0 per realm with its own token | `docs/scim.md` | L1; third-party systems not run |
| Federation to upstream OIDC providers, including Google and Microsoft Entra ID | `docs/federation.md` | L1 |
| Realms as tenants; config as code; Guard policy gate; Time Machine recovery points; access review; time-boxed grants | `docs/private-cloud.md`, `docs/identity-ops.md`, `docs/time-boxed-access.md` | L1 |
| Observability: Prometheus on a separate port, hash-chained audit, OTLP traces | `docs/observability.md` | L1 |
| Backups of the database through the CloudNativePG Barman Cloud plugin (object storage) or volume snapshots | `docs/backups.md` | Documented |
| HA: stateless replicas, CNPG multi-AZ; multi-site "not built, designed in" | `docs/architecture.md` | Single-cluster only |
| SSO already used by Veyron (tested) and Kairon (documented) | Veyron `docs/identity.md` | L2 for Veyron |

## Gaps that matter for the cloud

All detailed in [identity-federation.md](../identity-federation.md#what-haven-has-and-what-it-needs). In short:

1. **No outbound cloud token profile**: workload tokens refuse an `audience`, carry `azp` (which AWS reads as the audience)
   and `sub` is `workload-<clientId>`; agent token `sub` is the owner.
2. **ES256 only**, with no RSA fallback.
3. **A public, stable HTTPS issuer** is a deployment requirement of all three clouds; the default posture is "behind the
   ingress", and no public-issuer runbook exists.
4. **Signing keys live in the database.**
5. **Multi-site** (one stable issuer over several regions) is not built.
6. **Inbound** workload identity from EKS, GKE and AKS has not been exercised against real issuers.

## What to add

| Item | Interface | Size |
|---|---|---|
| Cloud token profile for workload identities (`audiences` allow-list, no `azp`, workload `sub`, fixed `aud`) | New fields on the workload identity Admin API; token-exchange handler | M |
| Optional RSA signing per realm or client | `core.Signer` second key type; discovery lists both | S to M |
| Issuer conformance checker (discovery, JWKS, algorithms, per-cloud rules) | `haven-idp` or `haven` CLI subcommand | S |
| Public issuer deployment guide and chart values | Docs, chart | S |
| Per-tenant realm automation (create realm, clients, SCIM token, workload identities from one tenant record) | Controller or CLI driven by config as code | M |
| KMS-backed `Signer` for AWS, GCP and Azure keys | New `Signer` implementation | M |
| Multi-site or multi-region realm story: active-passive CNPG replicas behind one issuer | Controller and docs | L |
| Inbound validation on real EKS, GKE and AKS issuers | Test run, fixes | S to M |
| Admin approval flow for support access (tenant approves, grant expires) | Builds on time-boxed grants | M |

## Risks

- Haven becomes a critical dependency and a high-value target once clouds trust its issuer.
- A stable public hostname cannot be changed without re-registering trust everywhere.
- Haven is at 0.2.0; its roadmap lists real-system testing of newer features as in progress (`docs/roadmap.md`).

## Test plan

| Without a cloud account | Needs a real account |
|---|---|
| `haven-idp dev` plus the conformance checker and a fake STS | Real STS, Google STS and Entra behaviour |
| Existing Go tests for token exchange | EKS, GKE, AKS projected-token flows |
| kind cluster for the controller and CNPG | Public DNS and CA-issued TLS, JWKS caching in each cloud |
