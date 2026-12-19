# Workload identity and OIDC federation with Haven as the identity provider

**Status: design (L0 for the cloud side), on top of Haven features that exist at L1 to L2.** All IAM and token snippets
are **unreviewed examples**.

## Two directions

| Direction | Meaning | Today |
|---|---|---|
| **Inbound** | A workload shows Haven a token from its platform (a Kubernetes projected token, in practice) and gets a short-lived Haven token | Built: Haven `docs/workload-identity.md` (RFC 8693 token exchange or RFC 7523 JWT bearer). Tested only with software-signed tokens, not a real cluster or cloud issuer |
| **Outbound** | A workload gets a Haven-issued JWT and exchanges it at a cloud STS for temporary cloud credentials | Not built. Needs the changes in [Haven gaps](#what-haven-has-and-what-it-needs) |

![Identity federation flow: workload gets a Haven JWT, cloud STS validates it against Haven's public discovery and JWKS, returns temporary credentials](assets/identity-federation.svg)

When is outbound federation worth it? A workload that already runs on a cloud should usually use **that cloud's native
identity** (instance profile, attached service account, managed identity) for that cloud's APIs: no Haven involved.
Haven federation earns its place when the caller is **not** already inside the target cloud:

- the **hosted control plane** acting in a **customer's** AWS, GCP or Azure account (like a CI system using OIDC to deploy);
- one product reaching into **several clouds** with one identity model and one audit stream;
- **on-premises** FluxVM or Kairon hosts using a customer's cloud object store for backups;
- **agents** (Veyron AI, MCP clients) that need scoped, time-boxed cloud access with a named owner.

## What every cloud requires of the issuer

From the vendor documents named below. **[verify]** each before building; vendors change these.

| Requirement | AWS (IAM OIDC identity provider) | GCP (Workload Identity Federation, OIDC) | Azure (Entra federated identity credential) |
|---|---|---|---|
| Issuer URL | Public, begins `https://`, path allowed, no query, "should not contain a port number". Unique per account. Case-sensitive | Discovery document must be "publicly available, well-known, internet-accessible"; `https://`. Self-signed TLS on the JWKS URL is not supported | A URL that follows OIDC Discovery; Entra fetches the keys from it |
| Discovery and keys | `/.well-known/openid-configuration` with `issuer` and `jwks_uri`; JWKS must hold at least one key and at most 100 RSA and 100 EC keys; no private key members | Fetched from the discovery URL; if it is not reachable the JWKS can be **uploaded** (max 8 keys, replaces existing keys) | Fetched from the issuer |
| Signing algorithms | The documented discovery example lists RS256, RS384, RS512, ES256, ES384, ES512 | "Tokens are signed using the `RS256` or `ES256` algorithm" | Not confirmed in the page we read **[verify]** |
| Audience | `aud` must match an audience registered on the provider (up to 100). **If the token carries `azp`, AWS uses `azp` as the audience** | Default expected audience is the provider's full resource URI; a custom allowed audience can be set | `audiences` list on the credential, one value, recommended `api://AzureADTokenExchange`; must match `aud` |
| Subject | Matched in the role trust policy with the `sub` condition key | Mapped via attribute mapping; `google.subject` must be mapped from one claim (for example `assertion.sub`) | `subject` must equal `sub` exactly; **no wildcards**; up to 600 characters |
| Limits to design around | Providers per account; audiences 100 | Uploaded keys 8; token `exp` at most 24 h after `iat` | **20 federated credentials per app or managed identity** |
| TLS | Trusted public CA chain; thumbprint fallback only for unusual chains | Public CA | Public CA |

Sources: AWS IAM User Guide "Create an OpenID Connect (OIDC) identity provider in IAM"; Google Cloud IAM "Workload
Identity Federation with other identity providers"; Microsoft Learn "Create a trust relationship between an app and an
external identity provider".

Two consequences stand out:

1. **Haven must be reachable from the public internet over HTTPS** with a certificate from a public CA, at a stable URL.
   A private-cloud Haven behind a firewall cannot federate to AWS or Azure at all; GCP alone offers a JWKS-upload
   workaround, with the cost of manual key rotation. The issuer URL is a long-lived commitment: every trust relationship
   in every cloud account pins it.
2. **The Azure limit of 20 credentials per app** shapes multi-tenant design: one Entra app or managed identity per
   tenant and cloud, not one shared app with a credential per tenant.

## What Haven has, and what it needs

Facts from the Haven repo (`internal/idp/oidc/oidc.go`, `docs/workload-identity.md`, `docs/agent-identities.md`):

| Aspect | Today | Fit with clouds |
|---|---|---|
| Issuer | `https://<host>/realms/<realm>`; discovery and JWKS per realm | Path issuer is allowed by AWS and GCP; fine |
| Signing | ES256 only; discovery says `id_token_signing_alg_values_supported: ["ES256"]` | Probably accepted by AWS and GCP per their docs; Entra unconfirmed. If any cloud refuses ES256, Haven needs an RSA signing option (S to M: a second key type in `internal/idp/keys` and per-client choice) |
| Discovery shape | `response_types_supported: ["code"]`; `claims_supported` includes `aud`, `iss`, `iat`, `sub` | AWS's documented example lists `id_token` as a response type. Whether AWS enforces it is unknown **[verify]** |
| `azp` claim | Present in agent and workload access tokens (`azp`, `client_id`) | **AWS substitutes `azp` for `aud`.** Either register the client id as the AWS audience, or omit `azp` from cloud tokens |
| Audience | Agent tokens: `audience` from the agent's allow-list. Workload tokens: `audience` and `resource` are refused (`invalid_target`); `aud` is the client id | A cloud needs a chosen audience such as `sts.amazonaws.com` or `api://AzureADTokenExchange`. Workload identities need an `audiences` allow-list |
| Subject | Workload token `sub` = `workload-<clientId>`; agent token `sub` = the **owner user**, actor in `act.sub` | For cloud trust policies you want a stable, workload-specific `sub`. An agent token whose `sub` is a person would make the cloud trust policy name a person. Cloud tokens should carry the agent or workload as `sub` |
| Lifetime | Workload 30 to 3600 s (default 600); agent 30 to 900 s (default 300) | Short; fine. Cloud sessions then last their own lifetime |
| Revocation | "Short lived, not revocable once issued" | Cut access by disabling the identity (no new tokens) and by the cloud role session revocation; keep TTL small |
| Rate limit | 60 attempts per minute per (realm, client IP, client id) | Fine for hosts; check for NAT-shared egress IPs |
| Multi-site | "One IdentityPlane per site"; multi-site designed, not built | A hosted offering needs one stable public issuer (and a plan for Haven downtime) |
| Key rotation | JWKS with rotation | Clouds cache JWKS; rotate with overlap and check each cloud's refresh behaviour **[verify]** |

### Proposed Haven changes

| Change | Why | Size |
|---|---|---|
| A cloud-token request: workload identity gets `audiences` allow-list and a cloud-safe claim profile (no `azp`, `sub` = workload name, fixed `aud`) | Make outbound federation possible without hacks | M |
| Optional RS256 signer per realm or client | Fallback if a cloud refuses ES256 | S to M |
| Documented public-issuer deployment (ingress, TLS, stable URL, caching headers) and a conformance script that reads the discovery document and checks each cloud's listed requirements | Prevents the most common failure: unreachable or malformed issuer | S |
| Subject naming convention, enforced at registration | Trust policies stay readable and non-wildcard | S |
| Per-tenant issuer or realm, `iss` stable per tenant | Tenant isolation at the cloud trust layer ([hosted-offering.md](hosted-offering.md)) | S (design), M (automation) |
| KMS-backed signer ([integrations.md](integrations.md#haven-signing-keys-in-a-kms)) | Keep signing keys out of the database | M |

### Naming convention (proposal)

`sub` = `zyvor:<tenant>:<component>:<instance-class>`, for example `zyvor:acme:fluxvm-host:backup`. `aud` = the cloud's
fixed audience. One identity per component and purpose, never a wildcard. AWS and GCP can match on exact `sub`; Azure
requires it.

## Cloud side, per cloud (illustrative, unreviewed)

**AWS.** An IAM OIDC identity provider for the issuer URL with the audience, and a role whose trust policy is
`sts:AssumeRoleWithWebIdentity` conditioned on `aud` and `sub`:

```json
{
  "Version": "2012-10-17",
  "Statement": [{
    "Effect": "Allow",
    "Principal": { "Federated": "arn:aws:iam::<ACCOUNT>:oidc-provider/<HAVEN-HOST>/realms/<REALM>" },
    "Action": "sts:AssumeRoleWithWebIdentity",
    "Condition": { "StringEquals": {
      "<HAVEN-HOST>/realms/<REALM>:aud": "sts.amazonaws.com",
      "<HAVEN-HOST>/realms/<REALM>:sub": "zyvor:acme:fluxvm-host:backup"
    } }
  }]
}
```
This is an example. AWS says a provider URL with a path must appear in the provider ARN, including the path.

**GCP.** A workload identity pool and an OIDC provider with the issuer URI, an allowed audience, attribute mapping
`google.subject = assertion.sub`, and an attribute condition. Grant the pool principal `roles/iam.workloadIdentityUser`
on a service account, or grant resource roles to the principal directly. Role names and the exact STS flow
**[verify]**.

**Azure.** An app registration (or user-assigned managed identity) with a federated identity credential:

```json
{ "name": "haven-acme-backup",
  "issuer": "https://<HAVEN-HOST>/realms/<REALM>",
  "subject": "zyvor:acme:fluxvm-host:backup",
  "audiences": ["api://AzureADTokenExchange"] }
```
Then assign an Azure role on the target scope.

## Inbound direction, for completeness

Haven's workload identity already names EKS, GKE and AKS as `jwksUri` sources ("publish theirs"), and supports an
inline `jwks` for private clusters. For FluxVM hosts the useful version is a **cloud instance identity** exchanged for a
Haven token that authorises the host to join central. That uses each cloud's instance-identity token (issuers differ by
cloud) and is not designed here. Whether AWS instances can mint such a JWT natively is a separate question; AWS has
announced outbound identity federation features **[verify]**.

## Risks

- **Haven is on the critical path for cloud credentials.** If Haven is down, no new cloud credentials are issued;
  existing ones live until expiry. Plan high availability (Haven runs on CloudNativePG, "single-cluster, multi-AZ" today).
- **Haven compromise equals cloud access** wherever its issuer is trusted. Mitigate with exact-match trust policies,
  small roles, per-tenant issuers, alerting on `AssumeRoleWithWebIdentity` events, and a KMS-backed signer.
- **Issuer URL change breaks every trust.** Choose the domain once.
- **Vendor drift.** The table above will go stale. The conformance script is the mitigation.

## Test plan

Without a cloud account:

- Run `haven-idp dev`, mint a cloud-profile token, and run a **checker** that validates it against each cloud's
  documented rules (issuer, `aud`/`azp`, `sub`, algorithm, key type, JWKS content, no private members).
- A fake STS that implements the documented validation, run in CI.
- Haven's own test seam for software-signed tokens.

Needs a real account: the real STS accept/reject behaviour, thumbprint and TLS handling, JWKS caching and rotation,
error messages, quotas, CloudTrail, Cloud Audit Logs and Entra sign-in logs. One account per cloud, a throwaway Haven
on a public hostname, a test role with read-only access to a test bucket.
