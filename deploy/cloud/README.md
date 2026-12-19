# Zyvor stack on public clouds (OpenTofu / Terraform)

One VM per cloud that can run KVM guests (nested virtualisation), with FluxVM installed, and optionally k3s + Kairon and
Veyron. Modules for AWS, GCP and Azure, plus Helm values examples for Haven and Kryton behind cloud load balancers.

> **Proof level: validated offline only. Never applied.** No cloud account was available. Nothing here has created a
> single cloud resource. See [Proof levels](#proof-levels). Read the code before you run it against your account.

```
deploy/cloud/
  modules/common   cloud-init template, variable validation, naming and tags (no cloud resources)
  modules/aws      VPC, subnet, security group, key pair, EC2 instance, Elastic IP
  modules/gcp      VPC, subnet, firewall, static IP, Compute Engine instance (nested virtualisation)
  modules/azure    resource group, VNet, NSG, public IP, NIC, Linux VM
  examples/{aws,gcp,azure}   root modules with terraform.tfvars.example and backend.tf.example
  helm/            Haven and Kryton values behind cloud load balancers, cert-manager TLS (examples, unverified)
```

## What each module builds

| | AWS | GCP | Azure |
|---|---|---|---|
| Host | `aws_instance`, default `m8i.xlarge`, `cpu_options.nested_virtualization = "enabled"` (set false and use `*.metal` for bare metal) | `google_compute_instance`, default `n2-standard-4`, `min_cpu_platform = "Intel Cascade Lake"`, `advanced_machine_features { enable_nested_virtualization = true }` | `azurerm_linux_virtual_machine`, default `Standard_D4s_v5` |
| Nested virt guard | `.metal` plus `nested_virtualization = true` is refused | machine family allow-list (n1, n2, c2, c3, m1-m3; E2, AMD, Arm refused) and Intel platform list | size regex allows D/E series v3 to v6 (A, B, Arm refused) |
| Image | Canonical, `ubuntu-noble-24.04-amd64-server-*` (data source) | `ubuntu-os-cloud` family `ubuntu-2404-lts-amd64` | Canonical `ubuntu-24_04-lts` / `server` (**verify the SKU**) |
| Network | own VPC, one subnet, Elastic IP | own VPC, one subnet, static IP | own VNet, one subnet, static Standard IP |
| Firewall | security group, rules only for the CIDRs you give | firewall rules only for the CIDRs you give | NSG rules only for the CIDRs you give |
| Root volume | gp3, encrypted, `root_volume_gb` (>= 100) | pd-balanced, `root_volume_gb` (>= 100) | Premium_LRS, `root_volume_gb` (>= 100) |
| Tags | `app=zyvor`, `managed-by=opentofu` | labels `app=zyvor`, `managed-by=opentofu` | tags `app=zyvor`, `managed-by=opentofu` |

Outputs of every module: `public_ip`, `studio_url`, `ssh_command`, `kubeconfig_hint`, `bootstrap_status_hint`.

### Nested virtualisation per cloud (verify before you rely on it)

FluxVM and Kryton guests need `/dev/kvm` inside the VM. Written from memory of the vendor documentation; items marked
**verify** were not checked against the live docs because this work had no network access to vendor consoles.

- **AWS**: bare metal (`*.metal`) always has KVM. Nested virtualisation on virtual instances is documented for the 8th
  generation Intel families (c8i, m8i, r8i), enabled with `cpu_options.nested_virtualization`. **verify** the family list,
  the regions and the minimum provider version (`>= 6.0` is required here; the argument itself was accepted by
  `tofu validate` against the provider schema that was downloaded).
- **GCP**: Intel Haswell or newer, enabled per instance; not on E2, not on Arm; AMD support is newer and **verify**.
  Nested guests are slower than on bare metal.
- **Azure**: Dv3/Dsv3, Ev3/Esv3 and newer v4/v5 sizes; not Av2, not B-series, not Arm. **verify** per region and size.
- Every module's bootstrap checks `/dev/kvm` and, if missing, prints a warning to `/var/log/zyvor-bootstrap.log` and
  creates `/var/lib/zyvor/no-kvm`. FluxVM then installs but VMs will not start.

## Prerequisites

- OpenTofu 1.6+ (checked with 1.13.1) or Terraform 1.6+. Providers: aws 6.x, google 6.x/7.x, azurerm 4.x.
- A cloud account and credentials **in your own shell** (AWS profile or `AWS_*`, `gcloud auth application-default login`,
  `az login` plus `ARM_SUBSCRIPTION_ID`). This repository never contains, requests or stores credentials.
- An SSH key pair. Only the **public** key goes into the tfvars. On Azure use an RSA key (2048+) to be safe: the azurerm
  provider validates the key format and Azure's accepted key types are **to verify**.
- Quota for the instance class (nested-virt classes often need a quota increase).

## Cost warning

Nested-virtualisation instances are not cheap and bill by the hour while they exist, stopped or not (disks and IPs too).
A `.metal` AWS instance is several USD per hour. A 4 vCPU general-purpose Intel VM with a 100 GB disk is of the order of
a few hundred USD per month on every cloud (indicative, **check the current price list**). Set a budget alert first.
**Destroy when you are done** (below).

## Commands

```bash
cd deploy/cloud/examples/aws          # or gcp, azure
cp terraform.tfvars.example terraform.tfvars    # edit: public ssh key, your /32, region
tofu init
tofu plan -out plan.tfplan            # read it
tofu apply plan.tfplan                # creates billable resources
tofu output
# wait for the bootstrap (a few minutes; 10+ with Kairon and Veyron):
$(tofu output -raw bootstrap_status_hint)     # expect /var/lib/zyvor/bootstrap.ok
# reach Studio through the tunnel (default, nothing public):
ssh -N -L 7788:127.0.0.1:7788 ubuntu@<public_ip>      # azureuser on Azure; then http://127.0.0.1:7788/console/
# when finished:
tofu destroy
```

Terraform works the same way (`terraform` instead of `tofu`; not run with Terraform here, only OpenTofu).

Offline tests (no credentials): `cd modules/aws && tofu init -backend=false && tofu test` (same for `common`, `gcp`, `azure`).

## Secrets and the first admin (decision, please review)

FluxVM has **no way to import a password hash**: `fluxctl user add` reads the password from a hidden prompt or stdin and
stores only an argon2id hash on the host. So no password, and no hash, appears in variables, state or user-data. The
choice made here is **SSH-only bootstrap**:

1. cloud-init installs FluxVM with auth off and the daemon on loopback (`127.0.0.1:7788`), which is the default.
2. After first boot, create the first admin yourself on the host, then restart once (FluxVM docs, "First admin"):
   `sudo fluxctl --config /etc/fluxvm.toml user add alice --role admin` (hidden prompt), `sudo systemctl restart fluxvm`.
   With Kairon on the same host, create the Kairon token **first** (`docs/stack-guide.md`, "If FluxVM has authentication
   on"), otherwise Kairon gets `401`.
3. Veyron's console credentials are generated on the host at first boot (`/root/veyron/secrets.yaml`, root-only) and never
   leave it. Read them over ssh. Kairon's relay token is read from the cluster into a root-only file and a Kubernetes Secret.
4. Nothing is printed to the serial console or cloud console log.

Alternatives not implemented: AWS Secrets Manager / GCP Secret Manager / Azure Key Vault references (would need an
instance role and a fetch step in the bootstrap), or a sealed first-boot token.

## Publishing Studio (optional, closed by default)

`studio_allowed_cidrs = []` (default) creates **no** rule for the Studio port. To publish: set it to your CIDR (world-open
`0.0.0.0/0` and `::/0` are refused by validation), apply, then on the host run `fluxctl studio publish` (proxy mode with a
host name, see `docs/studio-access.md`, section "Remote access"). The daemon refuses to serve sign-in over plain HTTP beyond
loopback. Publishing was **not exercised** in the FluxVM clean-room run and not here either. `studio_port` is 443 or 9443.

## What the bootstrap does

`modules/common/templates/bootstrap.sh.tftpl`, run once by cloud-init as root, log in `/var/log/zyvor-bootstrap.log`:

1. FluxVM: the documented installer from `docs/install.md` (default
   `https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh`, override with
   `fluxvm_install_url`), `--service --yes --version <fluxvm_version>`, then `fluxctl doctor`. The installer is piped to
   bash as root, and is taken from `main`: pin a reviewed copy for production.
2. `enable_k3s_kairon`: k3s (`--disable traefik`), `kaironctl` with SHA256 check, `kaironctl install` with the node relay
   (`console.enabled=true`) and the ACL / `UMask=0002` steps for the VNC console. Follows `docs/stack-guide.md` steps 2 and 3.
3. `enable_veyron` (needs the previous one): Helm install of the Veyron chart at git tag `v<veyron_version>` with image
   `ghcr.io/zyvorai/veyron:<veyron_version>` (default 0.7.1), the `veyron-kairon` Secret and an egress rule for relay port
   8090. The stack guide proved the Veyron **binary**, not this Helm path: see proof levels.

Reach Veyron through a tunnel to the NodePort: `ssh -N -L 30151:127.0.0.1:30151 ...`, then `https://127.0.0.1:30151/console`.
Fetch the kubeconfig as printed by the `kubeconfig_hint` output; port 6443 is not opened.

## Remote state

Each example ships `backend.tf.example` (S3, GCS, azurerm). Rename it to `backend.tf` and create the bucket yourself
(private, versioned, encrypted, access limited). State contains resource ids and the rendered user-data (no secrets by
design), but treat it as sensitive. CI uses `init -backend=false`. Example `terraform.tfvars` and `*.tfstate` are git-ignored.

## Security checklist

- [ ] `studio_allowed_cidrs` left empty, or limited to your own /32 or office range; never world-open (validation refuses it).
- [ ] `ssh_allowed_cidrs` limited to your own address, and removed when not needed.
- [ ] Port 7788 (FluxVM daemon), 6443 (k3s API), 8090 (kairon-node relay), 30151 (Veyron) are not in any firewall rule: keep it so.
- [ ] Create the first FluxVM admin right after boot; use tokens (`fluxctl token create`) for programs, `--role read-only` where possible.
- [ ] Rotate tokens (`fluxctl token rotate`), Veyron credentials and the Kairon relay token on a schedule; the generated
      Veyron credentials are also kept in the Helm release record in the cluster.
- [ ] Pin versions (`fluxvm_version`, `kairon_version`, `veyron_version`, `k3s_version`) and review the installer script.
- [ ] Remote state in a private, encrypted, versioned bucket; no `terraform.tfvars` in git.
- [ ] Budget alert set; `tofu destroy` when done.
- [ ] AWS uses IMDSv2 only; GCP blocks project-wide ssh keys and uses shielded VM; Azure disables password login.

## Proof levels

| Claim | Level |
|---|---|
| `tofu fmt -check -recursive` passes on `deploy/cloud` | **ran** locally and in CI (see the PR) |
| `tofu init -backend=false` + `tofu validate` for 4 modules and 3 examples | **ran** locally against the real provider schemas; in CI on each PR |
| Variable validations (CIDR, sizes, families, disk, port) behave as intended | **ran**: `tofu test` negative cases in `modules/*/tests/` |
| `tofu plan` against **mocked** providers (`mock_provider`, no credentials, no network) | **ran** via `tofu test` in `modules/{common,aws,gcp,azure}/tests/`; asserts closed Studio by default, nested virt on, encryption, IMDSv2, tags |
| `tofu plan` against the real clouds | **never run** (no credentials exist) |
| Rendered bootstrap script | **ran**: `bash -n` on the three variants (plain, k3s+Kairon, +Veyron); shellcheck at warning level shows only unused-variable notes |
| `tofu apply`, resources created, instance boots, nested KVM present | **never run** |
| cloud-init bootstrap on a real cloud Ubuntu 24.04 | **never run**. The steps are copied from `docs/stack-guide.md`, which was proven on a local FluxVM guest with nested KVM, not on a cloud |
| Veyron Helm install path (image 0.7.1, `veyron-kairon` Secret) | **never run**; the guide proved the binary |
| Vendor nested-virt support lists, image SKUs, instance prices | **from memory, verify** |
| Helm values (Haven, Kryton, load balancers, cert-manager) | **parsed as YAML only**, chart keys read from the charts; never installed |
| tflint, checkov, trivy | **not run** (not installed) |
