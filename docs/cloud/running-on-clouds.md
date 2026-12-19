# Running the Zyvor products on AWS, GCP and Azure

**Status: design, not run on any cloud.** See [proof levels](README.md#proof-levels).

This page answers: what has to be true of a cloud VM for FluxVM and Kairon to run on it, what each cloud offers, and
what a reference deployment looks like.

## What the products need from a host

From the repositories:

| Need | Source | Consequence on a cloud |
|---|---|---|
| x86_64 Linux with `/dev/kvm`; aarch64 is experimental | FluxVM [install.md](../install.md) | The host must expose hardware virtualization to the guest OS: nested virtualization, or bare metal |
| A backend binary: QEMU, Cloud Hypervisor or Firecracker (or the in-tree KVM engine) | `BackendKind` in `crates/fluxvm-core/src/model.rs`; [linux-runtime.md](../linux-runtime.md) | All of them need KVM. There is no software-emulation mode we would recommend for sandboxes |
| Local daemon API on `:7788`, central on `:7799`, node agent heartbeat every 10 s | [fleet-ha.md](../fleet-ha.md), `crates/fluxvm-agent/src/node.rs` | Security groups between nodes and central; central needs a stable address (load balancer, DNS) |
| Nodes pull a signed release from a static mirror or object store; node id is `/etc/machine-id` | [fleet-install.md](../fleet-install.md), `deploy/cloud-init/fluxvm.yaml` | The existing cloud-init file is already the right shape for cloud user-data. Cloned images must regenerate machine-id |
| `kairon-node` runs with `hostNetwork: true`, serves a relay on port 8090 and mTLS peer traffic on 9443, and downloads images into a digest-keyed cache directory | Kairon `docs/architecture.md`, Veyron `src/kairon/relay.rs`, Kairon `docs/first-vm.md` | Kairon needs node pools it can run privileged host-network workloads on, with node-to-node ports open |
| One boot volume per Machine (PVC-backed boot disks are "a first cut"); Kairon ships its own CSI for iSCSI and NVMe-oF | Kairon `docs/STATUS.md` | Using EBS, Persistent Disk or Azure Disk CSI drivers for Machine disks is not documented or tested. Treat as **L0** |

What the products do **not** need: a GPU, a particular CNI, or an inbound public address on VM hosts.

## Nested virtualization by cloud

Do not size anything from this table. The vendor lists change, and we have not launched any of these. Sources are the
vendor documents named in each row. **Every row is [verify] before relying.**

| Cloud | What the vendor documents say | Source | Notes for us |
|---|---|---|---|
| AWS | Bare-metal (`.metal`) instances have long allowed hypervisors. In February 2026 AWS added nested virtualization on selected virtualized instances: the `CpuOptions` field `NestedVirtualization` accepts `enabled`, and the API reference names the 8th-generation Intel types c8i, m8i, r8i and their flex variants. Enabling it turns off Virtual Secure Mode for that instance. Graviton is not supported. KVM and Hyper-V are the L1 hypervisors reported | Amazon EC2 API Reference, `CpuOptionsRequest`; EC2 User Guide, "Amazon EC2 nested virtualization" | Third-party notes mention 7th-generation families as well; the API reference does not, so do not assume them. Check the regional availability of the specific size before designing capacity |
| GCP | Nested virtualization adds VT-x or AMD-V to a VM. L1 restrictions: no E2; memory-optimized series are excluded except M4 and M4N; Arm is excluded; AMD-based VMs are excluded except N4D; KVM is the only supported L1 hypervisor (no Hyper-V, so no WSL2); Intel VT-d is not available to L2 guests; an organization policy constraint can disable the feature; licensed guest OSes need your own licence | Compute Engine documentation, "About nested virtualization" | The older rule of thumb that Intel and AMD both work on N1, N2 and C2 is not what the current page says for AMD. Re-read the page and the enabling page (flag or property name) before writing code |
| Azure | Nested virtualization launched on Dv3 and Ev3 and was expected to widen. Later series are reported by third parties and Microsoft Q&A answers (Dv4/Dsv4, Dv5/Dsv5, Ev4/Ev5, Fsv2; B-series and A-series reported not supported), and Trusted Launch security type is reported incompatible | Azure blog "Nested Virtualization in Azure"; Microsoft Learn Q&A on supported sizes; per-series pages under Azure Virtual Machines sizes | We could not retrieve an official Learn page that lists sizes. The per-series size page is the authority. Confirm the security type must be Standard |

Practical consequences, regardless of the exact lists:

- **Instance choice is a product constraint, not a detail.** A provisioner needs a per-cloud, per-region allow-list of
  nested-virt capable sizes, refreshed from the vendor API, not hard-coded.
- **Preflight on every host.** The existing `fluxctl doctor` ([doctor.md](../doctor.md)) checks the host; a cloud
  bootstrap step should refuse to register a host in central when `/dev/kvm` is missing. `fluxctl doctor` now recognises
  AWS, GCP and Azure from DMI and prints a provider-specific nested-virtualization check and the metadata-guard state
  ([FluxVM on a cloud VM](fluxvm-on-a-cloud-vm.md); unit-tested, never run on a cloud).
- **Bare metal is the escape hatch** where nested virtualization is unavailable or too slow, at a different price shape.
- **Windows guests under nested virtualization** are a separate question (Kryton's Windows workloads, see
  [Kryton](products/kryton.md)). We have no measurements.
- **Performance cost of nesting is unmeasured here.** FluxVM's published boot and density numbers are from the Zyvor lab
  on non-nested hardware ([proof-and-status.md](../proof-and-status.md)); do not quote them for a cloud.

## Reference deployment

![The same reference layout mapped to AWS, GCP and Azure](assets/reference-deployment.svg)

One layout, three clouds:

1. **Network.** One VPC or VNet per environment, private subnets for hosts and the control plane, NAT for egress, a
   public load balancer only for the user-facing edge (Veyron, Kryton, Haven). VM hosts get no public address.
   FluxVM's network modes are user-mode NAT, TAP plus bridge, netns plus DHCP, and macvtap ([proof-and-status.md](../proof-and-status.md)).
   On a cloud, bridged and macvtap modes do not give guests addresses in the VPC without extra network interfaces or
   secondary addresses; start with host-local NAT and treat VPC-routable guests as a separate design.
2. **Control plane.** Either k3s on two or three small instances, or the cloud's managed Kubernetes. The products ship
   Helm charts (Kairon `charts/kairon`, Haven `charts/`), so Kubernetes is the easy path for them; FluxVM central runs
   as a plain systemd service and can sit beside them. Haven needs a public HTTPS issuer
   ([identity-federation.md](identity-federation.md#what-every-cloud-requires-of-the-issuer)).
3. **VM hosts.** An instance group of nested-virt capable instances, joined to central by pulling the signed release
   with cloud-init user-data (the join token is injected from the cloud secret store, as the existing cloud-init file
   advises). Labels such as `zone` and `gpu` already steer placement (`nodeSelector` in `central.rs`); a
   `cloud=aws`, `region=...` label set fits the same mechanism.
4. **Disks.** VM disks are qcow2 or raw files under `/var/lib/fluxvm` (see the [backup page](../backup-daemon.md)). On a
   cloud choose deliberately: local instance storage is fast and **disappears with the instance**; network block
   volumes persist and cost more. This choice drives the backup frequency, so it belongs in the sizing guide.
5. **Backups and images.** Object storage in the same region ([integrations.md](integrations.md#object-storage)).
6. **Identity.** Haven in the control plane, federated into each cloud ([identity-federation.md](identity-federation.md)).

### Managed Kubernetes or self-managed k3s

| | Managed (EKS, GKE, AKS) | k3s on instances |
|---|---|---|
| Fits what has been tested | Not tested | Kairon and Veyron docs and tests use k3s on Ubuntu |
| Node pools with KVM | Needs nested-virt capable node types and a way to set the feature on the pool **[verify per cloud]** | You control the instance and its options |
| Privileged host-network DaemonSet (`kairon-node`) | Allowed by default on the three, but admission policy may block it **[verify]** | Yours |
| Operational load | Cloud upgrades the control plane | You upgrade k3s |

Recommendation: prove everything on k3s first (phase 1 in [roadmap.md](roadmap.md)), and treat managed Kubernetes as a
later compatibility matrix.

### The Mac cloud is a different track

FluxVM's fleet console already has a "Mac cloud" design: leases of whole Macs for at least 24 hours, because Apple's
licence limits macOS virtualization, with the note that "AWS's 24-hour minimum for EC2 Mac hosts comes from the same
rule" ([mac-cloud-tenancy.md](../mac-cloud-tenancy.md)). Renting Macs from a cloud (EC2 Mac) to feed that cloud is
plausible but outside this document: the `vz` backend, licence terms and dedicated-host economics are their own
study. **[verify]** the current EC2 Mac terms before relying on them.

## Per-product summary

| Product | Runs on a cloud VM today? | Main gap |
|---|---|---|
| FluxVM | Yes in principle (Linux, KVM). Never run on a public cloud | Credential-less access to object storage; host bootstrap with cloud metadata; per-cloud sizing guide |
| Kairon | Yes on k3s with KVM nodes (nested KVM worked in its single-node lab) | Cloud CSI for Machine disks untested; node pool recipes |
| Veyron | Yes, it is a Rust binary or Helm chart | Multi-cluster is one active cluster, not a fleet view |
| Kryton | Yes, provider `kubevirt` or `libvirt` on a KVM host | No provider that uses cloud instances directly |
| Haven | Yes, it is built for Kubernetes with CloudNativePG | Public issuer deployment, multi-site is "designed in, not built" |

Details in [the product pages](products/fluxvm.md).
