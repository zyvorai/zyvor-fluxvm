# Backups to cloud object storage

**Status: implemented, proven against in-process fake servers only (L1). Never run against a real AWS, Google Cloud or
Azure account.** No cloud account was available. Every IAM, role and policy snippet on this page is an **unreviewed
sketch**; read it against your cloud's current documentation before use. Items marked **[verify]** are what the vendor
documentation says (or what the author recalls of it) and were not checked against a live service.

FluxVM's changed-block-tracking backups (`crates/fluxvm-backup-s3`, [backup-verify.md](../backup-verify.md)) write a chain
of qcow2 layers and JSON manifests to an object store. Three store types speak to the cloud:

| Store | `type` | Wire protocol | Credentials |
|---|---|---|---|
| AWS S3, MinIO, Ceph RGW | `s3` | S3 REST, SigV4 | static keys, environment, shared file, web identity, instance metadata |
| Google Cloud Storage | `s3` with `"flavor":"gcs"` | S3 interoperability XML API, SigV4 with HMAC keys | static HMAC keys only |
| Azure Blob Storage | `azure_blob` | Blob REST, SharedKey or SAS | account key or SAS token |
| A directory | `dir` | files | none |

The layout of keys, the manifest format, client-side AES-256-GCM encryption and the verify tools are unchanged: only the
transport behind the `ObjectStore` trait differs. Encryption is client side, so the cloud only ever sees ciphertext.

## The `ObjectStore` boundary

Every store implements `put_file`, `put_bytes`, `get_file`, `get_bytes`, `get_range`, `head`, `list` and `delete`.
Uploads above 64 MiB go up in parts (S3 multipart upload) or staged blocks (Azure Put Block, then Put Block List). Every
upload carries `Content-MD5`. Transient failures (connection errors, 408, 429, 500, 502, 503, 504) are retried up to four
times with doubling delays from 250 ms (capped at 5 s). Authorisation failures (400 other than an expired token, 401,
403, 404) are not retried.

## Target configuration

A target is a JSON object. It travels with each request (REST `target`, `fluxctl backup-verify --target FILE`) and is not
written to disk by the daemon, except that scheduled verify jobs store the **names** of environment variables and the
credential source, never keys.

### `s3`

| Key | Meaning |
|---|---|
| `endpoint` | `https://s3.eu-central-1.amazonaws.com`, `http://minio:9000`, `https://storage.googleapis.com` |
| `bucket` | bucket name |
| `region` | signing region, default `us-east-1`; `auto` for GCS |
| `pathStyle` | default `true` (`endpoint/bucket/key`); `false` for virtual-hosted (`bucket.endpoint/key`), which AWS recommends |
| `accessKeyId`, `secretAccessKey`, `sessionToken` | static credentials; leave empty when `credentials` names another source |
| `credentials` | credential source, below; static keys when absent |
| `refreshMarginSecs` | refresh session credentials this long before they expire, default 300 |
| `flavor` | `aws` (default) or `gcs` |

### `azure_blob`

| Key | Meaning |
|---|---|
| `account` | storage account name |
| `container` | container name (must exist; this client does not create it) |
| `endpoint` | optional; default `https://<account>.blob.core.windows.net`. For Azurite or a proxy give the full base URL including the account path |
| `accountKey` | base64 account key (SharedKey). Give this or `sasToken` |
| `sasToken` | a SAS token query string, with or without the leading `?`. Give this or `accountKey` |

SharedKey signs `x-ms-version` 2021-08-06. Entra ID (OAuth) tokens and managed identity are **not** implemented; a
SAS token is the way to avoid handing over the account key.

Azure immutability policies (the Object Lock analogue) are **not implemented**: a write that asks for retention
(`retainUntil`) is refused with an error rather than stored unprotected. A delete of a blob that is immutable on the
service side is reported as `retention-held`, like S3 Object Lock.

## Credential sources (S3)

`credentials` is an object with a `type`. Secrets are never logged: the types below carry only variable names, paths,
ARNs and URLs, `Credentials` prints without its secret or token, and error messages name files and variables, never values.
The daemon resolves the source when it needs to sign, caches the result, and fetches new credentials **before** they
expire (by `refreshMarginSecs`, default 5 minutes), so a long multipart upload outlives a one-hour session. If the
service answers `ExpiredToken`, `InvalidToken` or `TokenRefreshRequired` anyway (clock skew, early revocation), the cache
is dropped and the request is retried once with fresh credentials.

| `type` | Keys | Behaviour |
|---|---|---|
| `static` (default) | `accessKeyId`, `secretAccessKey`, optional `sessionToken` on the target | Used as is. Never refreshed |
| `env` | `accessKeyIdVar`, `secretAccessKeyVar`, `sessionTokenVar` (defaults `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`) | Read from the daemon's environment, re-read every 5 minutes |
| `shared-file` | `path` (default `$AWS_SHARED_CREDENTIALS_FILE`, then `~/.aws/credentials`), `profile` (default `default`) | Reads `aws_access_key_id`, `aws_secret_access_key`, `aws_session_token` from the profile; re-read every 5 minutes. `role_arn` and `credential_process` in the profile are not supported |
| `web-identity` | `roleArn`, `tokenFile`, `stsEndpoint` (default `https://sts.<region>.amazonaws.com`), `sessionName` (default `fluxvm-backup`), `durationSecs` | `AssumeRoleWithWebIdentity` with the token read from `tokenFile` on **every** refresh, so a rotated projected token is picked up. The call is unsigned (the token is the proof) |
| `instance-metadata` | `enabled` (must be `true`), `endpoint` (default `http://169.254.169.254`), `containerCredentialsUri` | ECS task credentials if `containerCredentialsUri` or the `AWS_CONTAINER_CREDENTIALS_FULL_URI` / `..._RELATIVE_URI` variable is set (with `AWS_CONTAINER_AUTHORIZATION_TOKEN` or `..._TOKEN_FILE` as the `Authorization` header), otherwise EC2 IMDSv2 (token PUT, role name, credentials) |

`instance-metadata` is **off unless you opt in** with `"enabled": true`, on purpose. Cloud metadata endpoints must be
unreachable from guests ([security-and-cost.md](security-and-cost.md#cloud-specific-hazards-to-design-out)); the *host*
may read its own instance profile, and this source is for the host process only. Leave it off on anything a tenant can
run code on.

GCS interoperability has no session tokens, so only `static` makes sense there. Azure uses its own keys, above.

## AWS S3

```json
{
  "type": "s3",
  "endpoint": "https://s3.eu-central-1.amazonaws.com",
  "bucket": "acme-fluxvm-backups",
  "region": "eu-central-1",
  "pathStyle": false,
  "credentials": { "type": "web-identity",
                   "roleArn": "arn:aws:iam::123456789012:role/fluxvm-backup",
                   "tokenFile": "/var/run/secrets/haven/token" }
}
```

`pathStyle: false` gives `acme-fluxvm-backups.s3.eu-central-1.amazonaws.com`. S3 Object Lock COMPLIANCE retention
(`retainUntil`) needs a bucket created with Object Lock enabled; deleting a locked object reports `retention-held`.

### Least-privilege policy (unreviewed sketch)

A host that writes and verifies one prefix, with no Object Lock bypass and no bucket administration:

```json
{
  "Version": "2012-10-17",
  "Statement": [
    { "Effect": "Allow",
      "Action": ["s3:PutObject", "s3:GetObject", "s3:DeleteObject", "s3:AbortMultipartUpload"],
      "Resource": "arn:aws:s3:::acme-fluxvm-backups/fluxvm/*" },
    { "Effect": "Allow",
      "Action": ["s3:PutObject", "s3:GetObject", "s3:DeleteObject"],
      "Resource": "arn:aws:s3:::acme-fluxvm-backups/.fluxvm-probe/*" },
    { "Effect": "Allow",
      "Action": "s3:ListBucket",
      "Resource": "arn:aws:s3:::acme-fluxvm-backups",
      "Condition": { "StringLike": { "s3:prefix": ["fluxvm/*", ".fluxvm-probe/*"] } } }
  ]
}
```

Add `s3:PutObjectRetention` only if you use `retainUntil`. Drop `s3:DeleteObject` on `fluxvm/*` for a write-only
host that never deletes old chains (deleting a superseded chain will then fail by design). Client-side KMS envelope encryption is described in [kms-envelope-encryption.md](kms-envelope-encryption.md). Server-side SSE-KMS is not wired: if the bucket
default encryption names a KMS key, the role also needs `kms:GenerateDataKey` and `kms:Decrypt` on that key, and the
client does not send encryption headers itself **[verify]**. The probe object lives under `.fluxvm-probe/`; if you do
not use `doctor --probe` you can drop that statement.

## Google Cloud Storage through S3 interoperability

```json
{
  "type": "s3",
  "flavor": "gcs",
  "endpoint": "https://storage.googleapis.com",
  "bucket": "acme-fluxvm-backups",
  "region": "auto",
  "pathStyle": true,
  "accessKeyId": "GOOG1E...",
  "secretAccessKey": "<HMAC secret>"
}
```

Create an HMAC key for a service account that has only `roles/storage.objectUser` (or a custom role with
`storage.objects.create/get/delete/list`) **on the one bucket** (unreviewed sketch). HMAC keys belong to service accounts
and are long-lived secrets, which fights the no-stored-keys goal; prefer short rotation and a dedicated account.

What the `gcs` flavor changes: the default region is `auto`; a write with `retainUntil` is **refused** with a clear error,
because the interoperability API has no Object Lock.

What does not work, or is unverified **[verify]**, because there is no Google account behind this work:

- **Object Lock**: absent. Cloud Storage has bucket retention policies and bucket lock, a different mechanism the client does
  not drive. Set a retention policy on the bucket and treat a refused delete as an error.
- **Session tokens and web identity**: the XML API signs with HMAC keys only. Workload identity federation works with
  Google's native APIs, not through this endpoint.
- **Multipart uploads**: the XML API supports initiate/upload part/complete, but whether this client's exact requests
  (64 MiB parts, `Content-MD5` per part, the completion XML, the abort `DELETE`) behave identically is unproven. Part ETags
  are not MD5 sums on Cloud Storage, which this client does not rely on **[verify]**. Test a file above 64 MiB first.
- **SigV4 details**: that Cloud Storage accepts the `x-amz-content-sha256` and `x-amz-date` headers this client signs, with
  region `auto`, is what the interoperability documentation implies **[verify]**.
- **Listing**: `list-type=2` (V2 listing) is assumed to be supported **[verify]**.

## Azure Blob Storage

```json
{
  "type": "azure_blob",
  "account": "acmefluxvmbackups",
  "container": "backups",
  "sasToken": "sv=2021-08-06&ss=b&srt=co&sp=rwdl&se=2027-01-01T00:00:00Z&sig=..."
}
```

Backups are block blobs: a blob up to 64 MiB is one Put Blob; larger is staged with Put Block (64 MiB blocks) and committed
with Put Block List. Reads can be ranged (`x-ms-range`). Listing pages with `NextMarker`.

### Least privilege (unreviewed sketch)

Prefer a **container-scoped SAS** over the account key. A service SAS for the `backups` container with permissions
`r` (read), `w` (write), `d` (delete) and `l` (list), a short expiry and, where possible, an IP range or a stored access
policy (so you can revoke it) is enough; add `c` (create) if your API version needs it for Put Block List **[verify]**.
The account key can do everything in the account and should not be given to a backup host. Entra ID roles such as
*Storage Blob Data Contributor* would be the better answer but are not supported yet.

## Workload identity with a Haven token file

The no-stored-keys path for a host outside AWS (or one that should not use its instance profile): a workload gets a
short-lived JWT from Haven, writes it to a file, and FluxVM exchanges it at STS for temporary S3 credentials. This is the
same flow IRSA uses, with a different token source. The cloud-side design is in
[identity-federation.md](identity-federation.md); the Haven side (issuing a token to the workload and publishing a
reachable OIDC issuer) is **not built and not tested here**, so this section shows the FluxVM half only.

```
   Haven issues JWT ──▶ /var/run/secrets/haven/token ──▶ FluxVM reads the file on each refresh
                                                        │
                                  POST AssumeRoleWithWebIdentity (RoleArn, token)
                                                        ▼
                                          STS validates the JWT against Haven's
                                          public discovery + JWKS, returns
                                          AccessKeyId / SecretAccessKey / SessionToken / Expiration
                                                        ▼
                                  S3 requests signed with the session; refreshed 5 min before expiry
```

1. In AWS, create an IAM OIDC identity provider for Haven's issuer URL and an audience of your choice (unreviewed sketch;
   the issuer must be public HTTPS with a public-CA certificate, and it must sign with an algorithm STS accepts: Haven
   signs ES256, see [identity-federation.md](identity-federation.md#what-haven-has-and-what-it-needs)).
2. Create a role whose trust policy allows `sts:AssumeRoleWithWebIdentity` from that provider, with conditions on `aud` and
   `sub` so only this host's identity can assume it:

   ```json
   { "Effect": "Allow",
     "Principal": { "Federated": "arn:aws:iam::123456789012:oidc-provider/haven.example.com" },
     "Action": "sts:AssumeRoleWithWebIdentity",
     "Condition": { "StringEquals": { "haven.example.com:aud": "sts.amazonaws.com",
                                      "haven.example.com:sub": "workload:fluxvm-host-1" } } }
   ```
3. Attach the S3 policy above to the role.
4. Have whatever obtains the Haven token write it to a file the FluxVM daemon can read (mode 0600, owned by the
   daemon user) and **rewrite it before it expires**. FluxVM re-reads the file on every credential refresh. A Kubernetes
   projected service-account token (the IRSA case) works the same: point `tokenFile` at it.
5. Use the `web-identity` credential source in the target (see the AWS example).

Tests cover this with a fake STS that checks the form fields, token rotation between refreshes and expiry handling; no real
STS or Haven was involved.

## Checking and probing a target

```sh
fluxctl doctor --backup-target target.json            # validates configuration, sends nothing
fluxctl doctor --backup-target target.json --probe    # also puts, reads back and deletes one tiny object
```

`--backup-target` also reads `FLUXVM_BACKUP_TARGET`. Without `--probe` the check reads only local state: URL shape, missing
keys, unset environment variables, an unreadable token file or credentials file, a disabled `instance-metadata` opt-in.
With `--probe` it writes `.fluxvm-probe/<random>` (about 50 bytes), reads it back, compares, and deletes it. Under a
credential source the probe also contacts the STS or metadata endpoint. A configuration problem is reported red and the
probe is not attempted.

## Scheduled verify jobs and the CLI

`fluxctl backup-verify verify|test-restore --target FILE` accepts any target above. Scheduled jobs name environment
variables instead of holding secrets:

```sh
# S3 with web identity, no stored keys
fluxctl backup-verify job add nightly --s3-endpoint https://s3.eu-central-1.amazonaws.com --s3-bucket acme-fluxvm-backups \
    --s3-region eu-central-1 --s3-virtual-hosted --credential-source web-identity \
    --role-arn arn:aws:iam::123456789012:role/fluxvm-backup --token-file /var/run/secrets/haven/token \
    --manifest fluxvm/vm1/c1/00000003-b3/manifest.json --every 1d

# GCS interoperability
fluxctl backup-verify job add nightly-gcs --gcs --s3-endpoint https://storage.googleapis.com --s3-bucket acme-fluxvm-backups \
    --s3-region auto --access-key-id-env GCS_HMAC_ID --secret-access-key-env GCS_HMAC_SECRET --manifest ... --every 1d

# Azure Blob with a SAS in the daemon's environment
fluxctl backup-verify job add nightly-azure --azure-account acmefluxvmbackups --azure-container backups \
    --azure-sas-env AZURE_BLOB_SAS --manifest ... --every 1d
```

`--credential-source` is one of `static` (default), `env`, `shared-file` (`--aws-profile`, `--aws-credentials-file`),
`web-identity` (`--role-arn`, `--token-file`, `--sts-endpoint`) and `instance-metadata` (needs `--allow-instance-metadata`).

`fluxctl backup` to `--to s3://BUCKET/PREFIX` is unchanged (static keys from `AWS_ACCESS_KEY_ID`,
`AWS_SECRET_ACCESS_KEY`, `AWS_SESSION_TOKEN`, endpoint from `FLUXVM_S3_ENDPOINT`). The REST API's `CbtTarget` accepts the
new fields and the `azure_blob` type. The Studio form for CBT targets was **not** updated and still shows S3 and
directory fields only.

## What was tested, and what was not

| Proven | How |
|---|---|
| SigV4 signing matches AWS's published GET Object example | known-answer test (pre-existing) |
| S3 put/get/range/head/list (paged)/delete, multipart assembly, Object Lock retention refusal, `Content-MD5` | in-process fake S3 that **verifies the SigV4 signature** of every request |
| Credential sources: static, env, shared file, web identity, ECS and IMDSv2 | fake STS and metadata servers; web-identity request fields, token rotation, refresh before expiry on a fake clock, refresh after `ExpiredToken`, retry on 503, no secrets in errors |
| Azure SharedKey string-to-sign matches the format in Azure's "Authorize with Shared Key" documentation; SAS carried in the query; block staging and commit; ranged reads; list paging; immutability reported as retention-held | in-process fake Blob service that recomputes the SharedKey signature. Microsoft publishes the string-to-sign format, not a signature for a published key, so the signature itself is checked against an independent HMAC in the test |
| `doctor --backup-target` and `--probe` | against a directory target and fake servers |

| **Not** proven | Why it matters |
|---|---|
| Any real AWS, Google Cloud or Azure endpoint | Real services differ from fakes in error codes, eventual behaviour, limits and header handling |
| MinIO | Not used in CI here; Kairon's lab uses it |
| GCS interoperability behaviours marked **[verify]** | No Google account |
| Real STS and a real Haven-issued token | Haven's outbound federation is not built |
| IAM, role, SAS and trust-policy snippets | Unreviewed sketches |
| Throughput and cost of large chains | Not measured |
| Azure Entra tokens for Blob, immutability policies, SSE-KMS headers | Not implemented (KMS envelope encryption: see [kms-envelope-encryption.md](kms-envelope-encryption.md)) |
