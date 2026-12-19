# Security and cost model

**Status: design.** IAM and policy snippets below are **unreviewed examples** meant to show shape and least-privilege
intent. Do not paste them into an account. Prices are deliberately absent: they differ by region and change, so use each
vendor's pricing page and calculator.

## Security model

### Trust boundaries

1. **Tenant guest to host.** KVM isolation, plus the backend's own sandboxing (Firecracker jailer, seccomp, cgroups, per
   [linux-runtime.md](../linux-runtime.md)). On a cloud this runs inside another hypervisor: nested virtualization adds a
   layer whose hardening is the cloud provider's, and whose attack surface for guest breakout we have not assessed.
2. **Host to cloud.** A host's cloud identity (instance profile, service account, managed identity) must carry almost no
   permissions: read its join secret, write its backup prefix, nothing else.
3. **Control plane to cloud.** The provisioner holds the broadest permissions; it is the highest-value target.
4. **Haven to cloud.** Wherever Haven's issuer is trusted, Haven's signing key is a cloud credential
   ([identity-federation.md](identity-federation.md#risks)).
5. **Operator to everything.** Support access through time-boxed, audited agent identities
   ([hosted-offering.md](hosted-offering.md#support-access-with-haven-agent-identities)).

### Cloud-specific hazards to design out

- **Instance metadata from inside guests.** A microVM with NAT egress through the host can reach link-local metadata
  addresses as the host, and so obtain the host's cloud credentials. The host egress policy
  ([egress-policy.md](../egress-policy.md)) must deny the metadata addresses for every guest by default on cloud hosts.
  Also require the hardened metadata mode where a cloud has one (for AWS, IMDSv2 with a hop limit; **[verify]** the
  current guidance). This is a day-one requirement of any cloud host image.
- **Public exposure.** VM hosts get no public address; the FluxVM API (`:7788`), central (`:7799`) and `kairon-node`
  relay (`:8090`, a bearer-token relay to VM consoles and guest exec) are reachable only from the control-plane subnet.
- **Join tokens in user data.** Cloud-init user data is readable on the instance and in some cloud consoles. Inject a
  short-lived, single-use join token, or have the host fetch the secret with its own identity; the existing cloud-init
  file already says never to bake the token into an image.
- **Static keys in backup targets.** Replace with federation or instance identity
  ([integrations.md](integrations.md#credentials-without-stored-keys)).
- **Object Lock is irreversible by design.** COMPLIANCE retention in the S3 client means nobody, including us, can shorten
  it. A wrong retention value costs real money for its duration.
- **Tags as security.** IAM conditions on `created-by` only protect if untrusted parties cannot set or change tags.
  Restrict tagging permissions.
- **Supply chain.** FluxVM nodes pull a release whose channel and manifest are Ed25519-signed, with serial, expiry and
  revoke lists ([fleet-install.md](../fleet-install.md)). Keep that on clouds; host the mirror in the cloud's object store
  with write access limited to the release pipeline.

### Least-privilege sketches (unreviewed examples)

**AWS: a host writing backups to one prefix** (adjust for Object Lock and SSE-KMS use):

```json
{ "Version": "2012-10-17", "Statement": [
  { "Effect": "Allow", "Action": ["s3:PutObject", "s3:GetObject", "s3:DeleteObject", "s3:AbortMultipartUpload", "s3:PutObjectRetention"],
    "Resource": "arn:aws:s3:::<BUCKET>/<TENANT-PREFIX>/*" },
  { "Effect": "Allow", "Action": ["s3:ListBucket", "s3:ListBucketMultipartUploads"],
    "Resource": "arn:aws:s3:::<BUCKET>", "Condition": { "StringLike": { "s3:prefix": ["<TENANT-PREFIX>/*"] } } },
  { "Effect": "Allow", "Action": ["kms:GenerateDataKey", "kms:Decrypt"], "Resource": "arn:aws:kms:<REGION>:<ACCOUNT>:key/<KEY-ID>" }
] }
```

**AWS: the provisioner**, limited to resources it created. The point is the tag conditions, not the action list:

```json
{ "Version": "2012-10-17", "Statement": [
  { "Effect": "Allow", "Action": ["ec2:RunInstances"], "Resource": "arn:aws:ec2:<REGION>:<ACCOUNT>:instance/*",
    "Condition": { "StringEquals": { "aws:RequestTag/created-by": "fluxvm-provisioner" },
                   "ForAllValues:StringEquals": { "aws:TagKeys": ["created-by", "zyvor-tenant", "zyvor-id", "zyvor-expires"] } } },
  { "Effect": "Allow", "Action": ["ec2:TerminateInstances", "ec2:StopInstances", "ec2:StartInstances"], "Resource": "*",
    "Condition": { "StringEquals": { "aws:ResourceTag/created-by": "fluxvm-provisioner" } } },
  { "Effect": "Allow", "Action": ["ec2:RunInstances"], "Resource": ["arn:aws:ec2:<REGION>::image/*", "arn:aws:ec2:<REGION>:<ACCOUNT>:subnet/<SUBNET>", "arn:aws:ec2:<REGION>:<ACCOUNT>:security-group/<SG>", "arn:aws:ec2:<REGION>:<ACCOUNT>:network-interface/*", "arn:aws:ec2:<REGION>:<ACCOUNT>:volume/*"] },
  { "Effect": "Allow", "Action": ["ec2:CreateTags"], "Resource": "*",
    "Condition": { "StringEquals": { "ec2:CreateAction": "RunInstances" } } },
  { "Effect": "Allow", "Action": ["ec2:DescribeInstances", "ec2:DescribeInstanceTypes", "ec2:DescribeImages"], "Resource": "*" }
] }
```

**GCP:** a custom role containing only the Compute Engine instance create, delete, start, stop, get and list permissions,
granted on one project; the provisioner's service account separated from the host service account; a resource-level IAM
condition on the `created-by` label **[verify which resources support label-based conditions]**; backups through a bucket-
level role limited to object create and read on one bucket or prefix; KMS role limited to encrypt and decrypt on one key.

**Azure:** a custom role scoped to one resource group with only virtual machine, network interface and disk write and
delete actions plus read; a separate managed identity for hosts with `Storage Blob Data Contributor` limited to one
container **[verify the built-in role and scope options]**; Key Vault wrap and unwrap only. Use one resource group per
tenant or environment so the role scope is the boundary, since Azure tag-based conditions for compute actions are
limited **[verify]**.

### Haven and secrets

- Cloud tokens from Haven: short TTL, exact `sub`, fixed `aud`, no wildcard, per-tenant issuer.
- Secret material lives in the cloud secret manager and reaches products as 0600 files or Kubernetes Secrets
  ([integrations.md](integrations.md#service-secrets)). The tokens inside `/etc/fluxvm.toml` should move out.
- Rotation: event sink secrets re-read on each attempt (no restart); Haven client secrets and workload identities
  have rotation tracking (Credential Center); a rotation runbook per secret is part of the phase 2 exit.

## Cost model

### What drives cost (qualitative)

| Driver | Why it matters | Control |
|---|---|---|
| Nested-virt capable instances | Only some families and sizes qualify, so you cannot always pick the cheapest instance. Bare metal is a larger and different cost shape | Per-cloud size allow-list; bin-packing via central placement; scale hosts in and out |
| Idle capacity | Hosts waiting for sandboxes cost the same as busy hosts | Warm-pool sizing ([warm-pools.md](../warm-pools.md)); autoscaling with drain; TTL on everything |
| Instance-attached storage | Local storage vanishes with the instance; network volumes bill while they exist, even detached | Delete disks with the VM; sweep orphans |
| Backup storage | Stored bytes, retention under Object Lock, request counts | Retention policy per tenant; chain consolidation; lifecycle rules **[verify per cloud]** |
| Egress | Cross-AZ, cross-region and internet egress are billed; restores and image pulls cause egress; backups to a different cloud pay both ways | Same-region stores; images cached per region; avoid cross-cloud data paths |
| NAT and public addresses | Managed NAT gateways and public IPv4 addresses bill by hour and by byte **[verify]** | Private subnets with a shared NAT per environment; no per-host public IP |
| Load balancers and managed Kubernetes | Per-hour charges, control plane fees on some clouds | One edge per region; k3s for the control plane if cheaper **[verify]** |
| KMS and secret requests | Charged per request on some clouds | Envelope encryption with per-chain data keys, not per-object KMS calls |
| Observability | Metrics and log ingestion can exceed compute cost | Sample, drop labels, keep audit separate from debug logs |
| Windows licences (Kryton) | Cloud Windows images include licence charges; bring-your-own has other rules | Decision on licensing model before cloud Windows |
| Operator time | Three clouds triple the runbooks | Support fewer clouds and regions at first |

### Guardrails in the product

- Every machine and host has `zyvor-expires`; the reaper enforces it.
- Create refuses sizes not on the allow-list and regions not on the tenant's allow-list.
- Hard per-tenant and global ceilings on instance count and vCPU, below the cloud quota.
- A budget alert from the cloud account (configured by IaC) pages a human; a software circuit-breaker stops new creates.
- Veyron already has cost and FinOps modules with unit prices from configuration (`src/finops/pricing.rs`, variables
  `VEYRON_PRICE_*`). The defaults in that file are reference rates, not cloud prices, and must be replaced with real
  figures from the vendors for any decision.

### Worksheet for a real estimate

For each cloud and region: nested-virt instance type chosen; vCPU and memory per host; guests per host at target
size (measure on a real host, not from lab density tables); utilisation target; hosts needed for N tenants; storage per
guest and backup retention; egress per guest per month; NAT, load balancer, control plane and observability fixed costs;
support and licence costs. Fill from vendor calculators **[verify]**. We do not include figures.

## Proof level

All of this is L0. The first thing to learn from a real account is whether the metadata-egress guard, the tag-conditioned
policies and the nested-virt hosts behave as described.
