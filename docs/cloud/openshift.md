# OpenShift (design)

**Status: design plus an offline pod-security emulation. Nothing here has run on OpenShift.** No OpenShift cluster, no Red
Hat pull secret and no cloud account was available. What was done instead is described in [What was tested here](#what-was-tested-here):
the Veyron and Kairon Helm charts were rendered and, where the table says so, installed on a throwaway k3s cluster whose
namespaces enforce the Kubernetes Pod Security Admission (PSA) `restricted` profile, with a Helm post-renderer that injects
what OpenShift's `restricted-v2` security context constraint (SCC) injects. That is an **emulation of one admission rule
set**. It says nothing about RHCOS, SELinux, Routes, OLM, the OpenShift OAuth server, ROSA, ARO or OSD. Every statement
about OpenShift in this page is from memory of Red Hat documentation and is **[verify]** until someone with a cluster
checks it. Proof levels are defined in the [cloud overview](README.md#proof-levels).

Related pages: [running on clouds](running-on-clouds.md), [FluxVM on a cloud VM](fluxvm-on-a-cloud-vm.md),
[identity federation](identity-federation.md) (Haven as the issuer), [Kairon](products/kairon.md),
[Veyron](products/veyron.md), [roadmap](roadmap.md).

## Short answer

- **Veyron** is the easy part. Its pod already runs non-root with a read-only root file system, `drop: ALL`, a RuntimeDefault
  seccomp profile and no host access. The only blockers found are the fixed `runAsUser: 10001` and `fsGroup: 10001`, which
  `restricted-v2` refuses because they are outside the namespace's UID range, and the lack of a Route template.
- **Kairon**: the controller (and the dashboard, when enabled) fit the same profile. The per-node `kairon-node` DaemonSet
  does **not** fit `restricted-v2` by design: it uses `hostNetwork: true` and `hostPath` volumes. It is not privileged and
  holds no capabilities, so it needs a **custom SCC**, not the `privileged` SCC.
- **FluxVM** is the blocker. It must run on the host (KVM, a systemd unit with root and several capabilities, eBPF, bridges,
  QEMU), the existing in-cluster DaemonSet needs a fully privileged init container and loses VMs when the pod restarts, and
  nothing ships an SELinux policy. On RHCOS the VM host layer needs a new delivery mechanism before Kairon can place a Machine
  on an OpenShift worker.

Kairon plus FluxVM is Zyvor's VM layer on Kubernetes, the same role KubeVirt has. This page does not propose KubeVirt as an
alternative engine; it compares how each is packaged, because that is where the gap is.

## How OpenShift differs from the clusters tested so far

All rows **[verify]** against the Red Hat documentation for the version in use.

| Area | Plain Kubernetes / k3s (what the charts were tested on) | OpenShift | Consequence for the Zyvor stack |
|---|---|---|---|
| Node OS | Ubuntu or Debian, writable `/usr` | RHCOS: image-based, `/usr` read-only, changes through MachineConfig (Ignition) and the Machine Config Operator; layering packages with `rpm-ostree` is possible but supported only in narrow cases | FluxVM's `install.sh --service` and distro packages do not fit. See [FluxVM](#the-vm-layer-on-openshift) |
| Pod admission | PSA labels, off by default on k3s | SCCs, enforced always; `restricted-v2` by default for ordinary service accounts. Namespaces also carry PSA labels (synced from SCCs) | Pod specs are checked against the SCC the service account may use |
| UID | Whatever the image or chart sets | A UID from the namespace range (for example `1000650000`) is injected; a `runAsUser` outside the range is rejected | Fixed `runAsUser` and `fsGroup` in charts fail. Images must not depend on their own UID |
| GID | Image or `runAsGroup` | Primary GID is 0 (root group), `fsGroup` and a supplemental group come from the range | Directories an image writes to must be **group-writable by GID 0** |
| Privileged, hostPath, hostNetwork | Allowed unless a PSA label says otherwise | Rejected by `restricted-v2`. Needs another SCC (`hostnetwork-v2`, `privileged`, or a custom one) granted to the service account | `kairon-node` and the FluxVM DaemonSet need an SCC grant (cluster-admin action) |
| SELinux | Not enforcing on Ubuntu (AppArmor) | Enforcing on RHCOS; containers get `container_t` with a per-project MCS label; host paths need a matching label or an `spc_t` context | `hostPath` volumes (image cache, FluxVM state, sockets) need labels or a special SELinux type |
| External access | Ingress, NodePort, LoadBalancer | Routes (HAProxy router) are native; Ingress objects are converted to Routes by the Ingress Operator | Charts need a Route (re-encrypt, because Veyron's pod serves HTTPS) or an Ingress with the right annotations |
| Packaging | Helm, manifests, `kaironctl` | OperatorHub with OLM bundles is the usual route; Helm works but is not what the catalog shows; Red Hat certification asks for operator or Helm chart certification | An OLM bundle for Kairon is a later item |
| Identity | Haven as an OIDC provider, configured in Veyron and the Kairon dashboard | The built-in OAuth server is not standard OIDC for applications; the cluster can use an external OIDC provider only in newer releases **[verify version]**, otherwise through an identity-provider entry of type OpenID Connect | Use [Haven](identity-federation.md) as the IdP for the console and the Zyvor products; OpenShift login itself is a separate decision |
| Registry | ghcr.io, public | Internal image registry, `ImageStream`s, mirroring (`ImageContentSourcePolicy`/`ImageDigestMirrorSet`) for disconnected installs | `ghcr.io/zyvorai/*` images pull without a secret today; air-gapped clusters need mirroring |
| Managed offerings | n/a | ROSA (AWS), ARO (Azure), OpenShift Dedicated (AWS, GCP): the customer does not control the nodes; restrictions on host access, MachineConfig and privileged workloads differ **[verify per provider]** | Cluster-level changes below (SCC, MachineConfig) may be refused on a managed offering |
| VM workloads | KVM on your own hosts | OpenShift Virtualization (KubeVirt) is supported on bare-metal workers; nested virtualization is for evaluation only, and bare-metal instances (`*.metal`) are required on the public clouds **[verify per provider]** | The same `/dev/kvm` constraint applies to FluxVM |

## The VM layer on OpenShift

Kairon plus FluxVM is the VM layer. Both KubeVirt and Kairon need `/dev/kvm` on the node, so on a public cloud both need
bare-metal or nested-virtualization-capable instances ([the per-cloud notes](running-on-clouds.md#nested-virtualization-by-cloud)).
The difference is **how the VM runtime reaches the node**.

| | KubeVirt (for comparison) | Kairon plus FluxVM today |
|---|---|---|
| Per-node component | `virt-handler` DaemonSet | `kairon-node` DaemonSet (non-root, no capabilities, `hostNetwork`, `hostPath`) |
| Where qemu runs | In a `virt-launcher` pod per VM, from a container image | In FluxVM on the **host**, as a systemd service, outside any pod ("no pod per VM") |
| What must be installed on the node OS | A device plugin and the operator; no packages, no unit files | FluxVM, QEMU and helpers on the host. The Kairon README requires "Linux with `/dev/kvm` that run FluxVM" |
| Fit for managed nodes and immutable OSes (EKS, GKE, AKS node images, Bottlerocket, COS, RHCOS) | Yes: everything is containers | **No** unless the node image can be changed or the runtime is delivered some other way |
| VM survives a node component upgrade | Per VM pod | Yes, with the host service (`KillMode=process`) |

The real gap is therefore exactly one thing: **a way to put the FluxVM node runtime on a node whose OS we do not control.**
The repository already contains three starting points, none run on OpenShift:

1. **Containerised FluxVM node runtime** (`deploy/k8s/daemonset.yaml` in this repository, `fluxvm-kube`). It runs `fluxctl serve`
   in a pod: `hostNetwork`, a privileged `host-prep` init container, capabilities `NET_ADMIN`, `SYS_ADMIN`, `SYS_RESOURCE`,
   `NET_BIND_SERVICE`, `NET_RAW`, and hostPath volumes for `/dev/kvm`, `/run/netns`, `/var/lib/fluxvm`, `/run/fluxvm`,
   `/sys/fs/bpf`. The image notes say it was never checked on a real node, and the Kairon design
   [installing FluxVM from inside the cluster](https://github.com/zyvorai/zyvor-kairon/blob/main/docs/design-in-cluster-install.md)
   warns that VMs started from a pod die when the container restarts (the pod has its own PID namespace; making it safe means
   `hostPID`, a writable host cgroup tree and moving every helper out of the pod's cgroup). That follows from Linux semantics
   and was not tested.
2. **Installer DaemonSet that writes a host systemd service** (the same Kairon design, "option B", not built). It keeps VMs
   alive across upgrades. It needs a privileged, `hostPID` pod and write access to `/etc/systemd/system` and `/var/lib`,
   which RHCOS allows (`/etc` and `/var` are writable) **[verify]**, but QEMU and helpers must then come from a self-contained
   runtime tree, because the base file system is read-only.
3. **MachineConfig delivering the unit and the runtime tree** (RHCOS-native, "option D" in that design). Written by Ignition,
   survives reboots, and is the supported way to change a node. Cluster-admin only; on ROSA, ARO and OSD it may be restricted
   **[verify per provider]**.

Which of the three is right is an open decision; this page does not choose. What follows from the pod-security results
below is that all three need privileged or custom-SCC access, so the FluxVM runtime lives in its own namespace with a
dedicated service account and SCC, separate from the Kairon and Veyron namespaces that run under `restricted-v2`.

Today's supported cloud shape is **self-managed Kubernetes (k3s or kubeadm) on KVM-capable cloud VMs with FluxVM installed
on the host** ([deploy/cloud and FluxVM on a cloud VM](fluxvm-on-a-cloud-vm.md)): `kaironctl doctor` cloud detection,
`kairon-node --guest-deny-cidrs` with `node.guestMetadataGuard`, and the chart tolerations are merged. None of that has run
on a real cloud either.

## Two architectures

| | A. Everything on OpenShift | B. Split: Veyron (and Haven) on OpenShift, VM layer on a separate Kairon cluster |
|---|---|---|
| Kairon controller, UI, CRDs | On OpenShift (Helm; OLM bundle later) | On a self-managed k3s or kubeadm cluster on KVM-capable hosts |
| `kairon-node` and FluxVM | On OpenShift **bare-metal or nested-virt workers**, FluxVM delivered by one of the three routes above | On those hosts, installed the way today's docs say |
| Veyron | On OpenShift | On OpenShift; reaches the Kairon cluster through a mounted kubeconfig and the relay on port 8090 (`VEYRON_KAIRON_NODE_URL`) |
| What must be built | SCC for `kairon-node`, the FluxVM node runtime, SELinux labelling, Route and OLM work | Route and SCC-compatibility work in the Veyron chart only; relay TLS and per-cluster tokens ([Veyron page](products/veyron.md)) |
| Status of the pieces | The FluxVM runtime does not exist in a form that can run on RHCOS | Each piece exists; Veyron's multi-cluster support is documented as "not tested live" **[verify]** |

**Recommended first step: B**, then A when the FluxVM node runtime exists. B uses only components that already run (on k3s),
puts the OpenShift-specific work into the one chart that is already close to `restricted-v2`, and does not need a cluster-admin
to hand out privileged access. A remote `--fluxvm-url` for `kairon-node` is not an alternative to this split: the node and
FluxVM share files by path (image cache, disks, console sockets), so they have to be on the same host.

## Per-product matrix

"Tested here" means the emulation described below; nothing was run on OpenShift.

| | Veyron | Kairon | FluxVM |
|---|---|---|---|
| What works (emulated) | See the results table | Controller: see the results table. Node: see the results table | Not tested here |
| What must change | Drop the fixed UID and fsGroup (or make them optional); add a Route; document the image-store PVC class | Make `fsGroup: 65532` optional; document directory ownership for the hostPath image cache; custom SCC; Route for the dashboard; OLM bundle | A node runtime that works on RHCOS (see above); SELinux policy or labels; MachineConfig or installer route |
| Blockers | None found in the emulation | `kairon-node` needs `hostNetwork` and `hostPath`, so it cannot run under `restricted-v2` | RHCOS immutable `/usr`; `/dev/kvm` on the node (bare metal or nested virtualization); no SELinux policy shipped (only an AppArmor profile in `deploy/apparmor/`); privileged init container and capabilities; VMs lost when a pod-hosted daemon restarts |
| Needs an SCC beyond `restricted-v2` | No | Yes, a custom one (below) | Yes, `privileged` or a custom one; a new design is needed first |
| UID facts | Image `USER 10001`; chart sets 10001 | Image `USER 65532`; the image-cache directory must be owned by 65532 | Runs as root on the host |

## What was tested here

**The live test was not run.** The plan was one k3s VM (`nc-ocp-1`, Ubuntu 24.04 arm64, FluxVM image catalog) with
`pod-security.kubernetes.io/enforce` labels and a Helm `--post-renderer` that injects `runAsUser: 1000650000`, `fsGroup:
1000650000`, `supplementalGroups: [1000650000]`, no `runAsGroup`, `runAsNonRoot: true`, `allowPrivilegeEscalation: false`,
`drop: ALL` and `seccompProfile: RuntimeDefault`, and keeps `readOnlyRootFilesystem` as the chart set it. It was not started
because the shared build host stayed below the agreed free-disk threshold (about 4 GB free against the 15 GB required, for
the whole 60-minute wait), and the host also had a large build running. Nothing was installed, no pod was started, and **no
PSA rejection message was captured**; none is quoted here. A second finding from preparing the test: the public images
`ghcr.io/zyvorai/veyron:0.7.1` and `ghcr.io/zyvorai/kairon-{controller,node,ui}:v0.10.14` are **linux/amd64 only** (checked
anonymously with `crane`; Veyron's own `examples/values-*.yaml` say the same for 0.7.1), so the arm64 test VM would have needed
`qemu-user-static` and a manual `--platform linux/amd64` pull. A 0.8.0 Veyron image is not published.

What **was** done, on the Mac mini and without any cluster:

- `helm template` of the Veyron chart (`charts/veyron`, version 0.8.0, `main`) with default values and with each of
  `examples/values-eks.yaml`, `values-gke.yaml` and `values-aks.yaml`, and of the Kairon chart (`charts/kairon` 0.10.14,
  `main`) with default values, with `values-production.yaml`, and with every optional hostPath feature switched on (console
  relay, disk directories, migration state, CSI node, dashboard, CPU pinning). Dummy secret values only.
- A small Python script (`psacheck`, an approximation of the PSA `baseline` and `restricted` checks plus the two
  `restricted-v2` rules that matter here: UID/fsGroup inside the range, no `hostPath`, no `hostNetwork`) run over the
  rendered pod templates, and the same run after a post-renderer that injects the OpenShift values above.

This is **static**. It does not run the PSA admission plugin, the OpenShift SCC admission, a container or an image, so it
cannot show a crash reason (permission denied on a path, a port below 1024, a non-writable home), and it cannot show whether a
workload starts. Where the table says "predicted", the reason comes from reading the chart and the image metadata
(`crane config`: Veyron `USER 10001`, `WorkingDir /`; kairon-node and kairon-controller `USER 65532`, `WorkingDir /home/nonroot`).

### Results (static, not run)

| Workload | Default values: PSA baseline / restricted | After the injected `restricted-v2` values (static) | Reason | What would be needed |
|---|---|---|---|---|
| Veyron `Deployment/veyron-api` (default values) | pass / pass | Admission passes. **Start: not tested** | Chart sets `runAsUser: 10001`, `fsGroup: 10001` (the TLS Secret is `0440`, readable through `fsGroup`); `restricted-v2` rejects both because they are outside the range. After injection the pod is root-group (GID 0) with `fsGroup` from the range. Predicted: Secret mounts readable through `fsGroup`, `emptyDir` mounts writable, port 5151 > 1024. The image-store PVC mounts through `fsGroup` | Values (or a toggle) that omit `runAsUser` and `fsGroup` on OpenShift. Nothing in the image is known to depend on UID 10001 **[verify at runtime]** |
| Veyron, `examples/values-{eks,gke,aks}.yaml` | pass / pass | Same as the default values | Same pod template; the examples only change the Service and Ingress and (for 0.7.1) add an `amd64` node selector | A Route template; the example Ingress would be converted by the Ingress Operator **[verify]**, and Veyron's pod serves HTTPS so the Route must re-encrypt |
| Kairon `Deployment/kairon-controller` | pass / pass | Admission passes (no `runAsUser` or `fsGroup` in the chart). **Start: not tested** | Runs as image `USER 65532` under `runAsNonRoot`; with a random UID the image must not need to write to a UID-owned path; the root file system is read-only | Test at runtime; no chart change expected |
| Kairon `Deployment/kairon-ui` (`ui.enabled=true`) | pass / pass | Admission passes after injection; `fsGroup: 65532` as shipped fails | The chart sets `fsGroup: 65532` | Make the `fsGroup` optional |
| Kairon `DaemonSet/kairon-node` (default values plus `node.imageCacheDir`) | **fail** / fail | **fail** | `hostNetwork: true`; `hostPath` volume for the image cache; `fsGroup: 65532` (only when the FluxVM token or a TLS Secret is set). Not privileged, no capabilities, non-root, read-only root, RuntimeDefault seccomp | A custom SCC (below); not `restricted-v2` |
| Kairon `DaemonSet/kairon-node` with every option on | **fail** / fail | **fail** | Six hostPath volumes: migration state, VM sockets, VM disk directory, CSI socket directory, image cache, kubelet state; the CPU-pinning init container runs as UID 0, which the injected UID would break (it reads a root-only `0600` kubelet file) | The same custom SCC, with the allowed volumes listed below; keep CPU pinning off on OpenShift until tested |
| Kairon `DaemonSet/kairon-csi-node` (`csiNode.enabled=true`) | **fail** / fail | **fail** | `privileged: true`, `hostNetwork`, eight hostPath volumes including `/dev`, `/lib/modules`, `/etc/machine-id` | The `privileged` SCC, in its own namespace; off by default |
| Kairon with `values-production.yaml` | node fails as above | node fails as above | Webhook and migration settings do not change the pod security shape of the controller | Webhook certificate and CA Secrets come from you (cert-manager or the OpenShift service CA **[verify]**) |
| FluxVM `deploy/k8s/daemonset.yaml` | Not run here | Not run here | Read from the manifest: `hostNetwork`, a privileged init container, `NET_ADMIN`/`SYS_ADMIN`/`SYS_RESOURCE`/`NET_RAW`, hostPath for `/dev/kvm`, `/sys/fs/bpf`, `/run/netns`, `/var/lib/fluxvm`, `/run/fluxvm` | See [the VM layer](#the-vm-layer-on-openshift) |

### Baseline PSA and the proposed SCC for `kairon-node`

`kairon-node` fails PSA `baseline` as well, not only `restricted`, for exactly two reasons in the default install: `hostNetwork`
and `hostPath`. Nothing about privilege, capabilities or the user fails. So the least privilege that the chart as written needs
is a **custom SCC**, bound to the `kairon-node` service account only. This is a proposal derived from the rendered manifests,
**not applied to any cluster**:

| SCC field | Value | Why |
|---|---|---|
| `allowPrivilegedContainer` | `false` | the container is not privileged |
| `allowHostNetwork` | `true` | `hostNetwork: true` so that `127.0.0.1:7788` is the host's FluxVM, and for the relay (8090), the mTLS peer port (9443) and the health port (32302) |
| `allowHostPorts` | `true`, ranges 8090, 9443, 32302 (or the configured ports) | `hostNetwork` pods bind host ports **[verify whether the SCC checks this for hostNetwork pods]** |
| `allowHostDirVolumePlugin` | `true` | the paths listed in the next row |
| `volumes` | `configMap`, `downwardAPI`, `emptyDir`, `hostPath`, `projected`, `secret` | `hostPath` for: the image cache (read-write, the only writable one in the default install), and optionally the VM disk directories, `/var/lib/fluxvm/instances` (VNC sockets), the migration state and adapter directories, the CSI socket directory |
| `allowHostPID`, `allowHostIPC` | `false` | not used |
| `allowedCapabilities` | none; `requiredDropCapabilities: [ALL]` | the chart already drops ALL |
| `readOnlyRootFilesystem` | not required | the chart sets it |
| `runAsUser` | `MustRunAsNonRoot` (or `MustRunAs` 65532) | the image `USER` is 65532, which is **outside** the namespace range, so `MustRunAsRange` would replace it with a random UID and break ownership of the hostPath directories |
| `fsGroup`, `supplementalGroups` | `MustRunAs` / `RunAsAny` | Secrets (FluxVM token, TLS) are `0440` and readable through `fsGroup`; **`fsGroup` does not change ownership of a hostPath**, so the image cache must be owned or group-writable by the UID the pod runs as |
| `seLinuxContext` | `RunAsAny` for the proposal; the choice between relabelling the host directories `container_file_t` and running as `spc_t` is open | RHCOS enforces SELinux; a `container_t` process cannot read arbitrary host directories **[verify]** |
| `seccompProfiles` | `runtime/default` | already set |
| `users` | `system:serviceaccount:<kairon namespace>:kairon-node` | a Role binding with `use` on the SCC is the supported form **[verify]** |

Items that stay in the chart's control: `node.imageCacheDir` must be owned by UID 65532 (README), and the FluxVM side must be able
to read the files `kairon-node` writes there (same host path; also a SELinux question).

## Recommended changes (not implemented)

None of these was written, and none is a commitment.

| Where | Change | Reason |
|---|---|---|
| Veyron chart | Values `podSecurityContext` and `containerSecurityContext` (or `openshift.enabled: true`) that omit `runAsUser` and `fsGroup`; keep `runAsNonRoot`, `drop: ALL`, seccomp | `restricted-v2` rejects the fixed IDs |
| Veyron chart | A `Route` template (`route.enabled`, `host`, `tls.termination: reencrypt`, the pod's certificate as destination CA), or documented Ingress annotations | the pod serves HTTPS; OpenShift's native entry is the Route |
| Veyron chart | State which directories the image writes to and make them group-0 writable in the image | random UID with GID 0 |
| Kairon chart | Make `fsGroup: 65532` (node and dashboard) conditional | same rule |
| Kairon chart | An optional `SecurityContextConstraints` template for `kairon-node` (opt-in, not rendered on plain Kubernetes) with the fields above and `rbac` `use` | the node needs a non-default SCC |
| Kairon chart | Route templates for the dashboard and the console relay | external access |
| Kairon docs and chart | Document ownership and SELinux labelling of `node.imageCacheDir`; optionally an init step or a group-0-writable directory | `fsGroup` does not apply to a hostPath |
| Kairon packaging | An OLM bundle (CSV, CRDs, an `InstallPlan` that does not need cluster-admin beyond the SCC) | OperatorHub |
| FluxVM | A node runtime that works on RHCOS: one of the three routes above, a decision first | `/usr` is read-only, no pod-safe VM lifetime |
| FluxVM | An SELinux policy module or labelling guide for `/var/lib/fluxvm`, `/dev/kvm`, QEMU and the runtime tree; only AppArmor ships today | SELinux is enforcing on RHCOS |
| FluxVM and Kairon | Declare a minimum FluxVM version that the node can check | needed by any installer |

## Next steps

1. Re-run the live test when the shared host has the disk and load headroom, and replace the static table: install both
   charts on k3s with the PSA labels and the post-renderer, record the PSA rejection messages verbatim, the crash reasons,
   and the Veyron health endpoint and Kairon controller readiness (the `kairon-node` readiness needs a FluxVM at
   `127.0.0.1:7788`). Use published multi-arch images or an amd64 host, since the current public images are amd64 only.
2. Get one real OpenShift cluster, ideally OpenShift Local (CRC) or a single-node install, without a managed offering, and run
   Veyron there first (Route, fixed UID removed). CRC needs a Red Hat pull secret, which is a decision for the owner.
3. Decide the FluxVM node-runtime route (container, installer DaemonSet, MachineConfig) with the maintainers of the
   in-cluster design, then write the SCC and SELinux work against it.
4. Check each managed offering (ROSA, ARO, OSD) for custom SCC, MachineConfig and bare-metal node support before promising
   architecture A on it.
5. Haven as the IdP: test Veyron and the Kairon dashboard OIDC login against Haven on OpenShift, and separately decide whether
   OpenShift itself should use Haven for cluster login.

## Proof table

| Claim | Level |
|---|---|
| Veyron and Kairon charts render (default, examples, production, all options) | **ran** (`helm template`, Mac mini, 2026-12-20) |
| Which rendered pod templates would pass PSA `baseline` / `restricted` and the `restricted-v2` fixed-ID and volume rules | **ran as a static script**; an approximation, not the admission plugins |
| The post-renderer's output passes the same static checks | **ran** (static) |
| Charts install on a PSA-`restricted` namespace with the post-renderer, pods start, health endpoints answer | **never run** (the live test did not start) |
| PSA rejection messages, crash reasons (permission denied, bind, tmp or home) | **never captured** |
| Anything on OpenShift: SCC admission, SELinux, Routes, OLM, OAuth, internal registry, RHCOS, ROSA/ARO/OSD, OpenShift Virtualization | **never run**; everything above about them is **[verify]** |
| The custom SCC proposal | **never applied** |
| FluxVM on RHCOS, `/dev/kvm` on OpenShift nodes, a containerised FluxVM runtime keeping VMs alive | **never run** |
| Public image platforms | **ran** (`crane`, anonymous): amd64 only |
