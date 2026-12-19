# Cloud-native integrations: storage, keys, secrets, telemetry

**Status: design (L0) on top of code that exists (L1 to L2).** Identity federation has its own page:
[identity-federation.md](identity-federation.md).

## Object storage

> **Update:** the credential sources, the GCS interoperability flavor and the Azure Blob store described below as gaps now exist, proven only against in-process fake servers. See [backups-object-storage.md](backups-object-storage.md) for the configuration, what does not work on GCS, and the unreviewed IAM sketches. The text below is the design as written before that work.

### What exists

FluxVM's backup store is `crates/fluxvm-backup-s3`:

- A chain is a full backup followed by incrementals, each a qcow2 layer with only the clusters that changed. Keys are
  `<prefix>/<chain>/<sequence>-<backup>/{manifest.json,<disk>.qcow2}` (`lib.rs`).
- `ObjectStore` is a five-method trait (`put_file`, `put_bytes`, `get_file`, `get_bytes`, `delete`). Implementations:
  `s3.rs` (a hand-written SigV4 client, single and multipart PUT in 64 MiB parts, GET, DELETE), `dir.rs`, `mem.rs`.
- Every upload carries `Content-MD5`; S3 Object Lock COMPLIANCE retention is supported through `PutOptions::retain_until`,
  and a delete reports `RetentionHeld` when retention has not expired.
- Layers can be encrypted client side with AES-256-GCM in 1 MiB frames (`crypto.rs`); the manifest records
  `algorithm` and a caller-chosen `keyId`.
- `S3Target` is `endpoint`, `bucket`, `region`, `accessKeyId`, `secretAccessKey`, optional `sessionToken`, and `pathStyle`.
  It "travels with each request and is never written to disk"; scheduled verify jobs name environment variables instead
  of holding secrets ([backup-verify.md](../backup-verify.md), CLI `--access-key-id-env`).
- Verification: `fluxctl backup-verify` walks a chain and can restore it into a scratch directory.

Kairon wraps this: `MachineBackup` `spec.target.s3` takes `endpoint`, `bucket`, `region`, `prefix`, `pathStyle` and a
`credentialsSecretRef` naming a Secret with `accessKeyId`, `secretAccessKey` and optional `sessionToken`; encryption takes a
`keySecretRef` holding 32 random bytes in base64 (`internal/model/machinebackupcbt.go`). Kairon marks incremental S3
backups **Experimental** until its lab rows pass.

### Per cloud

| Cloud | Store | Works today? | Work needed |
|---|---|---|---|
| AWS | S3, `https://s3.<region>.amazonaws.com`, virtual-hosted or path style | Plausibly yes with static keys or a session token. Not run on AWS (L0 on AWS; L2 against MinIO) | Credential sources other than static keys ([below](#credentials-without-stored-keys)); optional SSE-KMS headers |
| GCP | Cloud Storage through its S3-compatible XML API with HMAC keys | Plausible. The client needs SigV4-compatible behaviour for multipart and `Content-MD5` **[verify]**; Object Lock has no equivalent in this API (Cloud Storage has retention policies and bucket lock, a different mechanism) **[verify]** | A test against the real endpoint; a native store later if interop gaps matter. HMAC keys belong to service accounts, which fights the no-stored-keys goal |
| Azure | Blob Storage | No. Blob has no S3 API | A new `ObjectStore` implementation (block upload, immutability policies as the Object Lock analogue, Entra token auth). The trait is small; the work is auth and large uploads. Size M |

Testing without accounts: **MinIO** (already used by Kairon's lab) covers SigV4, multipart, Object Lock. **LocalStack S3**
and **fake-gcs-server** and **Azurite** cover API shape, not billing, limits or IAM. Real accounts are needed for IAM,
KMS, cross-region behaviour and egress cost.

### Credentials without stored keys

Gap: `S3Target` is an immutable struct with static keys and `sign()` takes the key per call. On a cloud we want, in order:

1. **Instance or workload credentials** (AWS instance profile or web-identity role; GCP service account on the VM; Azure
   managed identity), fetched from the metadata service or token exchange and refreshed.
2. **Federated credentials from Haven** ([identity-federation.md](identity-federation.md)).
3. Static keys, as today.

Design: add a credential-source enum to the target (`static`, `env`, `web-identity { roleArn, tokenFile }`,
`instance-metadata`), resolved by the daemon at the time of use. Session credentials expire (AWS defaults and maximum
lifetimes vary by call **[verify]**), and a multi-GiB multipart upload can outlive one, so the store needs a refreshable
credential handle rather than a fixed string. Kairon would add `credentialsSource` beside `credentialsSecretRef`.
Size: M for FluxVM, S for Kairon on top.

### Images

FluxVM can push and pull single-file VM disks as OCI artifacts (`fluxctl` image commands, cli-reference "disks as OCI
artifacts"), and Kairon and Veyron already fetch images by URL plus SHA-256 into a digest-keyed node cache (Veyron
`docs/architecture.md`, Kairon `docs/first-vm.md`). So **pre-signed or public-read URLs to S3, GCS or Blob objects fit
without new code**, with the digest providing integrity. What is missing is a publishing path (build, upload, sign)
and regional replication. Size: S to M, mostly pipeline.

### Cost of the storage path

![Storage and backup path from VM disks through CBT, encryption and an object store](assets/storage-backup-path.svg)

Qualitative drivers (no prices here): stored bytes by storage class, number of requests (64 MiB parts make large layers
cheap in requests, many small layers do not), retention under Object Lock (you cannot delete early, by design), restore
egress, cross-region copies, and KMS request charges if every layer touches KMS. See [security-and-cost.md](security-and-cost.md).

## Keys and secrets

### Backup encryption keys

Today the data key is 32 random bytes supplied by the caller (environment variable, key file, or Kairon Secret). Cloud
KMS fits as **envelope encryption**: generate a data key per chain, wrap it with a KMS key, store the wrapped key in the
manifest next to `keyId`, and unwrap on restore. This changes the manifest schema (`LayerEncryption` has only
`algorithm` and `keyId`), so it needs a version bump and a migration story for existing chains. Size: M.

| Cloud | Service |
|---|---|
| AWS | KMS (`GenerateDataKey`, `Decrypt`) |
| GCP | Cloud KMS (encrypt and decrypt with a key version) |
| Azure | Key Vault or Managed HSM (wrap and unwrap) |

All three need federation or instance identity to call, which ties back to the credential work.

### Service secrets

FluxVM already reads most secrets from files: `secret_file` for event sinks (re-read on each attempt, so rotation needs
no restart; [event-webhooks.md](../event-webhooks.md)), `--oidc-client-secret-file`, `agent.token`, and `[[auth.tokens]]`
in the config. That means an agent that materialises secrets into 0600 files from AWS Secrets Manager, GCP Secret
Manager or Azure Key Vault works **without product changes**. The config-held tokens are the exception: they sit in
plain text in `/etc/fluxvm.toml` ([backup-daemon.md](../backup-daemon.md)); a hosted offering should move them to files.
On Kubernetes, the Secrets Store CSI driver or External Secrets Operator feeds the Secrets Kairon, Veyron and Haven
already read. Neither is tested here.

### Haven signing keys in a KMS

Haven signs ES256 tokens through a `core.Signer` over its store (`internal/idp/keys`), so its private keys live in
Haven's database. A cloud KMS key that signs (all three clouds offer P-256 signing keys **[verify]**) would be a second
`Signer`, keeping private keys out of the database. It is a hardening step for the hosted offering, not a prerequisite
for federation. Size: M. Risk: KMS latency and request cost per token; mitigate by signing only, with short-lived caching
of public keys.

## Telemetry

| Product | Exists | Cloud export path |
|---|---|---|
| FluxVM | Prometheus metrics ([fleet-metrics.md](../fleet-metrics.md)); an OTLP/JSON metrics mapping in `fluxvm-netobs` behind the `otlp` feature; `otlp_endpoint` config for service-flow export; outbound HMAC-signed event webhooks | Prometheus scrape into a managed Prometheus; OTLP to a collector; webhooks into a function or queue |
| Kairon | Prometheus metrics, optional OTLP/HTTP JSON trace exporter (`internal/oteltrace`), chart alert rules and dashboards | Same |
| Veyron | `/metrics` and Prometheus docs, audit trail, SOC | Same |
| Kryton | Prometheus `/metrics`, append-only audit, signed per-project webhooks | Same |
| Haven | Prometheus on `:9100`, hash-chained JSON audit on stdout, OTLP traces | Log shipper to CloudWatch, Cloud Logging, Azure Monitor |

Principle: **export standard formats and let the cloud agent do the last mile.** Run the OpenTelemetry Collector or a
cloud agent that reads Prometheus and stdout, rather than linking cloud SDKs into five products. The one gap worth
code is **usage events for billing**, covered in [hosted-offering.md](hosted-offering.md#billing-hooks-as-events).

## Effort summary

| Item | Size | Products |
|---|---|---|
| Credential sources (static, env, web identity, instance metadata) with refresh | M | FluxVM; S on Kairon |
| GCS test and fixes via S3 interop | S | FluxVM |
| Azure Blob `ObjectStore` | M | FluxVM; S on Kairon |
| KMS envelope encryption, manifest v2 | M | FluxVM, Kairon |
| Image publish pipeline | M | Kairon, Veyron |
| KMS-backed Haven signer | M | Haven |
| Telemetry recipes (Collector configs, dashboards) | S | all |
