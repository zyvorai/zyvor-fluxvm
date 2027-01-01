# KMS envelope encryption for backups

**Status: implemented, proven against in-process fake servers and a file-based KEK only (L1). Never run against a real
AWS KMS, Google Cloud KMS or Azure Key Vault.** No cloud account or credential was used. Every IAM, role and policy snippet on
this page is an **unreviewed sketch**; read it against your cloud's current documentation before use. Items marked
**[verify]** are what the vendor documentation says (or what the author recalls of it) and were not checked against a live
service.

This is the "KMS envelope encryption, manifest v2" item of [roadmap.md](roadmap.md) phase 2. It builds on
[backups-object-storage.md](backups-object-storage.md): the same HTTP client, SigV4 signer, credential sources, retry loop
and test fake servers.

## What it does

FluxVM's CBT backups ([backup-verify.md](../backup-verify.md)) already encrypt each layer client side with AES-256-GCM
(`crypto.rs`), using a 32-byte key the caller hands over. Envelope encryption replaces "the caller hands over a key" with:

```
backup start ──▶ KMS GenerateDataKey / (random + Encrypt|wrapKey)       one call per backup, not per layer
                  │ data key (32 bytes, in memory, zeroized on drop)
                  ├──▶ encrypts every layer of this backup (unchanged frame format)
                  └──▶ wrapped key ──▶ manifest.json (version 2), next to the key id of the KEK that wrapped it
restore       ──▶ read manifest ─▶ KMS Decrypt|unwrapKey(wrapped key, key id from the manifest, context) ─▶ data key
```

The KEK never leaves the KMS. The cloud storage sees ciphertext, the manifest sees only a wrapped key.

### Decisions (confirm these)

| # | Decision | Why |
|---|---|---|
| 1 | **A data key per backup** (one per manifest, shared by that backup's disks), not per layer and not per chain | Roadmap/[security-and-cost.md](security-and-cost.md) say "per-chain data keys, not per-object KMS calls". Per chain is impossible without rewriting old manifests when a chain grows, and a chain-wide key makes one leaked key open every point. Per backup is one KMS call per backup. Say so if you want per chain |
| 2 | **Hand-written REST clients, no vendor SDKs** | Roadmap decision 14 recommends vetted SDK crates "if dependency policy allows". #1186 hand-wrote S3, STS and Blob and this reuses that signer and test fakes; the KMS surface is three JSON calls per cloud. New dependencies: none (`zeroize` was already in the lock file through rustls; it is now also a direct dependency of `fluxvm-backup-s3`) |
| 3 | The **context is the backup's key directory** (`<prefix>/<chain>/<sequence>-<backup>`), computed from where the object lives | A layer set copied under another backup's manifest does not open; the manifest cannot choose its own context |
| 4 | **The recorded key id wins on restore** | Rotation: new backups use the configured key, old ones open with the key id/ARN/version in their manifest |
| 5 | **Manifest version 2 only when a layer has a wrapped key** | Unencrypted and raw-key backups keep writing version 1, byte for byte as before. A build that predates this refuses a version 2 manifest instead of misreading it |
| 6 | The encryption block rides in the **request** (`encryption.kms`) for backup, restore and synthesize, and in the **target file** (`"encryption": {"kms": ...}`) for `fluxctl doctor --backup-target` and `fluxctl backup-verify verify --target` | `Target` stays unchanged; scheduled `backup-verify job`s do not take a KMS block yet (see limits) |
| 7 | **No fallback, ever**: a KMS error, a wrong key, a changed context, an unreachable KMS or a missing credential fails the backup or restore | A silent fall back to a plaintext or raw-key path would defeat the point |

## Configuration

An `encryption` block with a `kms` object (instead of `keyId` and `key`, which keep working unchanged):

```json
{
  "type": "s3",
  "endpoint": "https://s3.eu-west-1.amazonaws.com", "bucket": "my-backups", "region": "eu-west-1",
  "credentials": { "type": "web-identity", "roleArn": "arn:aws:iam::111122223333:role/fluxvm-backup",
                   "tokenFile": "/var/run/secrets/haven/token" },
  "encryption": {
    "kms": { "driver": "aws-kms", "keyId": "alias/fluxvm-backups", "region": "eu-west-1",
             "credentials": { "type": "web-identity", "roleArn": "arn:aws:iam::111122223333:role/fluxvm-kms",
                              "tokenFile": "/var/run/secrets/haven/token" } }
  }
}
```

In a REST backup, restore or synthesize request the same `kms` object goes under the request's `encryption`
(`{"encryption": {"kms": {...}}}`). Giving both `keyId`/`key` and `kms` is an error.

| Driver | Fields | Notes |
|---|---|---|
| `local` | `keyId`, `keyFile`, optional `previous: [{keyId, keyFile}]` | KEK in a file (base64 of 32 bytes, mode 0600, same format as a backup key file). AES-256-GCM, context and key id as authenticated data. For tests and air-gapped hosts; only as safe as the file |
| `aws-kms` | `keyId` (id, ARN, alias), `region`, optional `endpoint`; credentials as an S3 target: `accessKeyId`/`secretAccessKey`/`sessionToken` or `credentials` (`env`, `shared-file`, `web-identity`, `instance-metadata`) | `GenerateDataKey` (AES_256) for new keys, `Encrypt` for re-wrap and probe, `Decrypt` to open. SigV4 service `kms` through the S3 client's signer. The context is the KMS `EncryptionContext` |
| `gcp-kms` | `keyId` (`projects/P/locations/L/keyRings/R/cryptoKeys/K`), optional `endpoint`, `token` | Cloud KMS `:encrypt` / `:decrypt` REST. The context is `additionalAuthenticatedData`. The data key is 32 local random bytes, wrapped |
| `azure-keyvault` | `vault` (`https://NAME.vault.azure.net`), `keyName`, optional `keyVersion`, `algorithm` (default `RSA-OAEP-256`; `RSA-OAEP`, `A128KW`/`A192KW`/`A256KW`), `apiVersion` (7.4), `scope`, `token` | `wrapkey` / `unwrapkey` REST. Key Vault has no associated-data field, so the context is bound client side (see below) |

`token` (GCP and Azure) is a bearer-token source. There was no GCP or Entra credential source in #1186 (Azure Blob there
uses SharedKey or SAS), so this adds a small one, sharing the cache, refresh margin, clock and retry machinery:

| `token.type` | Fields | Use |
|---|---|---|
| `env` | `var` | A token in an environment variable, re-read every 5 minutes |
| `file` | `path` | A token in a file, re-read every 5 minutes |
| `metadata` | `enabled` (must be `true`), `endpoint`, Azure `clientId` | GCE metadata server or Azure IMDS. Off unless enabled: host only, never from a guest |
| `external-account` (GCP) | `audience`, `tokenFile`, `stsEndpoint` | Workload identity federation: the JWT in `tokenFile` is exchanged at `sts.googleapis.com` (a Haven-issued token fits) |
| `client-secret` (Azure) | `tenant`, `clientId`, `secretVar`, `authorityHost` | Entra client credentials; the secret comes from the environment variable named by `secretVar` |
| `federated-assertion` (Azure) | `tenant`, `clientId`, `tokenFile`, `authorityHost` | Entra workload identity: the JWT in `tokenFile` is the client assertion |

**Not implemented:** service-account key JWTs and Application Default Credentials files (need RSA signing, a new
dependency), service-account impersonation, Azure certificate credentials, the Azure CLI. Use one of the sources above.

### How the context is bound

| Driver | Mechanism | Strength |
|---|---|---|
| `aws-kms` | `EncryptionContext` `{"fluxvm:object": "<backup dir>", "fluxvm:purpose": "backup-data-key"}`; KMS authenticates it | Server side |
| `gcp-kms` | `additionalAuthenticatedData` = the same context as sorted JSON | Server side |
| `local` | AAD of the AES-GCM wrap = key id and the same JSON | Local |
| `azure-keyvault` | The wrapped payload is `SHA-256(context) \|\| data key` (64 bytes); unwrap compares the hash | Client side. Strong with AES key wrap (`A256KW`, Managed HSM **[verify]**), which authenticates the payload. With RSA-OAEP anyone holding the *public* key can craft a blob for a data key they choose, so the context hash is not a defence against someone who can also write to the bucket |

The driver also compares the context stored in the manifest with the one computed from the object's location before it
calls the KMS, so a mismatch is reported as such and costs no request.

## Manifest version 2

```json
"encryption": {
  "algorithm": "aes256-gcm",
  "keyId": "arn:aws:kms:eu-west-1:111122223333:key/1234abcd-...",
  "wrappedKey": {
    "provider": "aws-kms",
    "keyId": "arn:aws:kms:eu-west-1:111122223333:key/1234abcd-...",
    "wrapped": "<base64 ciphertext blob>",
    "context": { "fluxvm:object": "ns/vm/uid/c1/00000003-b3", "fluxvm:purpose": "backup-data-key" }
  }
}
```

`wrappedKey.keyId` is what the service reported: the AWS key ARN (never the alias), the Cloud KMS key version name, the
Key Vault versioned `kid`, or the local key id. Azure also records the wrap `algorithm`. The manifest's `version` is 2 when
any layer has a `wrappedKey`, otherwise 1.

## Rotation and re-wrap

* **New writes use the configured key.** Point `keyId` at a new key (or move an alias, or add a Key Vault key version) and
  the next backup is wrapped by it.
* **Old backups open with the key they recorded.** AWS `Decrypt` is sent the recorded ARN (and the reply must name the
  same key); GCP decrypts under the recorded crypto key; Key Vault unwraps with the recorded versioned `kid` and
  algorithm. A recorded Key Vault `kid` outside the configured vault is refused before any request, so a tampered manifest
  cannot send the bearer token to another host. The `local` driver looks the id up in `previous`.
* **Do not disable or delete the old key** until every backup that names it is gone or re-wrapped. A disabled or deleted
  key makes those backups unreadable; that is the point of crypto-shredding and also the failure mode.
* **Re-wrap** moves a backup to the current key without touching the layers: unwrap with the recorded key, wrap with the
  configured key and the (possibly new) object id, write the manifest again. `fluxvm_backup_s3::kms::rewrap` does the
  cryptographic part and is tested; **there is no `fluxctl` command that rewrites manifests yet**, and an object-locked
  manifest cannot be rewritten before its retention ends.
* Moving or copying a backup to another prefix changes its object id, so it needs a re-wrap (with the old key still
  usable) before it can be restored from the new place.

## Failure modes

All of these are errors; none produces plaintext or falls back.

| Situation | What happens |
|---|---|
| KMS unreachable or throttled | Retried like any object-store call (connection errors, 408/429/5xx, backoff), then the backup or restore fails |
| Credentials missing, expired, or denied | Expired AWS session tokens refresh once; a 401 from GCP or Key Vault re-fetches the token once; then the error names the service's error type, never a token |
| Wrong or disabled key, key deleted | The service's error is reported (`DisabledException`, `NotFound`, ...) with the key id |
| Context mismatch (object copied elsewhere, manifest edited) | `encryption context mismatch`, before and again at the KMS |
| Wrapped key or layer ciphertext modified | The KMS (or the local AEAD) rejects the wrapped key; a changed layer fails GCM authentication; the plaintext SHA-256 in the manifest is checked as before |
| Manifest names another provider than the configured driver | Refused |
| A raw key given for a KMS-wrapped layer, or a KMS for a raw-key layer | Refused with a message naming the layer |
| A version 2 manifest read by an older FluxVM | Refused ("newer than this FluxVM understands") |
| `backup-verify` without the KMS block | KMS-wrapped layers are counted as unverified with a warning, as encrypted layers without a key were |
| KMS outage during a restore | The restore fails; there is no cached key on disk. Keys are cached in memory for one restore only |

KMS request cost: one `GenerateDataKey`/`Encrypt` per backup and one `Decrypt` per backup per restore (cached within a
restore), plus one wrap and one unwrap per `doctor --probe`.

## Secrets handling

* Data keys are 32-byte buffers that are zeroized on drop and print as `DataKey(<redacted>)`. This is best effort: the HTTP
  response buffers and the AES key schedule inside the cipher are not zeroized, and a core dump or swap can still hold a
  key.
* Nothing logs key material, tokens or plaintext. Error messages name key ids, file paths and service error types, never
  values. Config `Debug` output omits static secret keys and session tokens. `check_config` reports a key file that is
  unreadable, not 32 bytes, or readable by group or others, without printing it.
* The `local` KEK file is the secret to protect. Anyone who can read it and the bucket can read the backups.
* The wrapped key, the key id and the context are not secret and are stored in the manifest.

## `fluxctl doctor`

```
fluxctl doctor --backup-target target.json            # config only: nothing leaves the machine
fluxctl doctor --backup-target target.json --probe     # object-store put/get/delete, and a KMS wrap/unwrap
```

When the target file has an `encryption.kms` block, a "Backup encryption" line is added. Without `--probe` it checks the
configuration (key id shape, region, endpoint, credential sources, token files, variables set, key file readable and 32
bytes, `previous` keys). With `--probe` it wraps 32 random bytes under a throwaway context and unwraps them, and compares
them. It never prints the bytes.

## IAM and role sketches (unreviewed [verify])

**AWS.** A role the host assumes (web identity or instance profile), limited to one key. `kms:Encrypt` is needed only for
re-wrap and `--probe`.

```json
{ "Effect": "Allow",
  "Action": ["kms:GenerateDataKey", "kms:Decrypt", "kms:Encrypt"],
  "Resource": "arn:aws:kms:<REGION>:<ACCOUNT>:key/<KEY-ID>",
  "Condition": { "ForAllValues:StringEquals": { "kms:EncryptionContextKeys": ["fluxvm:object", "fluxvm:purpose"] } } }
```

The key policy must also allow the role. An alias is resolved by KMS; the role needs permission on the key, not on the alias
**[verify]**. A restore-only host needs `kms:Decrypt` alone.

**GCP.** Grant the service account `roles/cloudkms.cryptoKeyEncrypterDecrypter` on the one crypto key (a restore-only
account can use `roles/cloudkms.cryptoKeyDecrypter`). Workload identity federation needs the pool provider's
`principalSet` bound to that service account or granted on the key directly **[verify]**.

**Azure.** With Azure RBAC on the vault, assign the identity a role that allows wrap and unwrap on the key, such as
"Key Vault Crypto Service Encryption User" (get, wrap, unwrap), scoped to the key **[verify]**. With access policies
the identity needs `get`, `wrapKey` and `unwrapKey`. `A256KW` needs a Managed HSM key **[verify]**.

## What was tested, and what was not

| Proven | How |
|---|---|
| `local` driver: wrap/unwrap round trip, context binding, tampered ciphertext, unknown or truncated blob, rotation with `previous`, re-wrap | unit tests; real AES-256-GCM |
| AWS KMS: `GenerateDataKey`, `Encrypt`, `Decrypt` over the JSON 1.1 protocol with the SigV4 signature of every request verified (service `kms`, `x-amz-target` and `content-type` signed), ARN recorded instead of alias, context enforced by the fake KMS and by the driver, tampered blob, wrong-key substitution, disabled key, rotation and restore of an old-key object, web-identity credential refresh and one retry after an expired token | in-process fake KMS that implements the AEAD with the context as authenticated data |
| GCP Cloud KMS: encrypt/decrypt paths, bearer token, AAD, tampered ciphertext, one re-fetch after 401, rotation across keys, key-name validation | in-process fake |
| Azure Key Vault: wrapkey/unwrapkey paths and `api-version`, bearer token, context hash, tampered blob, a recorded `kid` in another vault or with path tricks refused without a request, unsupported algorithm refused, version pinning across rotation | in-process fake |
| Token sources: GCP external-account exchange and refresh before expiry on a fake clock, Entra client secret and federated assertion form fields, metadata sources (flavor headers, off unless enabled), env and file re-read, no token or secret in errors | in-process fakes, fake clock |
| Manifest version 2: written only with a wrapped key, round trip, version 1 with a wrapped key refused, newer than 2 refused | unit tests |
| `fluxctl doctor --backup-target` encryption line, with and without `--probe`, against a local KEK | unit tests |

| **Not** proven | Why it matters |
|---|---|
| Any real AWS KMS, Cloud KMS or Key Vault (or Managed HSM) endpoint | Real services differ from fakes in error shapes, limits, key states, quotas and header handling. The fake KMS is written from the author's knowledge of the protocols |
| SigV4 for `kms` accepted by AWS with `x-amz-content-sha256` signed and sent | KMS does not require that header; AWS may ignore or accept it **[verify]** |
| Entra, STS, metadata and IMDS responses from real services | Field names and the numeric-or-string `expires_in` are handled from memory of the docs |
| GCP `crc32c` integrity fields, Key Vault `RSA-OAEP-256` sizes with real keys | Not used |
| Scheduled `backup-verify job` with a KMS block | Not wired: such jobs report KMS-wrapped layers as unverified. `fluxctl backup-verify verify --target` does take the block |
| REST `CbtEncryption` in Studio or the Terraform provider | The OpenAPI schema is updated; the Studio form and other clients are not |
| `fluxctl` command to re-wrap existing manifests | The library function exists; no command |
| End-to-end CBT backup and restore of a real VM with a KMS block | The scheduler paths compile and the key handling is unit-tested; the existing CBT integration tests use raw keys |
| Throughput and cost | Not measured |
