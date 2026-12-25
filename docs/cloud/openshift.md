# OpenShift (design)

**Status: design plus a live Kubernetes emulation. Nothing here has run on OpenShift.** No OpenShift cluster, no Red Hat
pull secret and no cloud account was available. What was done instead is described in [What was tested here](#what-was-tested-here):
the Veyron and Kairon Helm charts were installed on a throwaway k3s cluster (2026-12-20) whose namespaces enforce the Kubernetes
Pod Security Admission (PSA) `baseline` or `restricted` profile, with a Helm post-renderer that injects what OpenShift's
`restricted-v2` security context constraint (SCC) injects. That is an **emulation of two admission rule sets on Kubernetes, not
an OpenShift run**: it has no SCC admission, no namespace UID range check and no SELinux. It says nothing about RHCOS, Routes,
OLM, the OpenShift OAuth server, ROSA, ARO or OSD. Every statement about OpenShift in this page is from memory of Red Hat
documentation and is **[verify]** until someone with a cluster checks it. Proof levels are defined in the
[cloud overview](README.md#proof-levels).

Related pages: [running on clouds](running-on-clouds.md), [FluxVM on a cloud VM](fluxvm-on-a-cloud-vm.md),
[identity federation](identity-federation.md) (Haven as the issuer), [Kairon](products/kairon.md),
[Veyron](products/veyron.md), [roadmap](roadmap.md).

## Short answer

- **Veyron** is the easy part. Its pod already runs non-root with a read-only root file system, `drop: ALL`, a RuntimeDefault
  seccomp profile and no host access. It passed PSA `restricted` as shipped, and ran with its health endpoint answering under the
  injected `restricted-v2` values (UID 1000650000, GID 0), including an image upload. The remaining items are the fixed
  `runAsUser: 10001` and `fsGroup: 10001`, which `restricted-v2` should refuse because they are outside the namespace's UID range
  (**not reproduced**: PSA has no range check; **[verify]**), and the lack of a Route template.
- **Kairon**: the controller and the dashboard ran under the same emulation. The per-node `kairon-node` DaemonSet
  does **not** fit `restricted-v2` by design: PSA rejected it for `hostNetwork`, `hostPath` and `hostPort`. It is not privileged and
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
| Registry | ghcr.io, public | Internal image registry, `ImageStream`s, mirroring (`ImageContentSourcePolicy`/`ImageDigestMirrorSet`) for disconnected installs | Kairon controller, node and UI and Veyron images pull without a secret; the FluxVM images need a pull secret; air-gapped clusters need mirroring |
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
| What works (emulated, live) | Runs, health 200, image upload ok (results table) | Controller and dashboard run; node admission fails, container starts only in a relaxed namespace and then waits for FluxVM | Not tested here |
| What must change | Drop the fixed UID and fsGroup (or make them optional); add a Route; document the image-store PVC class | Make `fsGroup: 65532` optional; document group-0-writable directories for the hostPath image cache (the README's `65532:65532 0755` fails under a range UID); custom SCC; Route for the dashboard; OLM bundle | A node runtime that works on RHCOS (see above); SELinux policy or labels; MachineConfig or installer route |
| Blockers | None found in the emulation | `kairon-node` needs `hostNetwork`, `hostPath` and `hostPort`, so it cannot run under `restricted-v2` | RHCOS immutable `/usr`; `/dev/kvm` on the node (bare metal or nested virtualization); no SELinux policy shipped (only an AppArmor profile in `deploy/apparmor/`); privileged init container and capabilities; VMs lost when a pod-hosted daemon restarts |
| Needs an SCC beyond `restricted-v2` | No | Yes, a custom one (below) | Yes, `privileged` or a custom one; a new design is needed first |
| UID facts | Image `USER 10001`; chart sets 10001; runs as UID 1000650000 with GID 0 | Image `USER 65532`; the pods ran as 1000650000 with GID 0; a cache directory owned `65532:65532` mode 0755 is not writable by that UID, group-0 mode 2775 is | Runs as root on the host |

## What was tested here

**This was a live run on Kubernetes, not on OpenShift.** It is an emulation of two admission rule sets (Kubernetes Pod Security
Admission, PSA, and the pod security context that OpenShift's `restricted-v2` SCC injects), on a throwaway single-node k3s
cluster. It says nothing about SCC admission itself, the namespace UID range check, SELinux, RHCOS, Routes, OLM, OAuth, the
internal registry, or ROSA, ARO and OSD. Everything about OpenShift on this page stays **[verify]**. The earlier static
analysis in this page's first version is superseded where the table below says so; the places where the live run disagreed with
it are listed in [What the live run changed](#what-the-live-run-changed).

### Setup (2026-12-20, Mac mini)

- One VM `nc-ocp-1` created through the FluxVM daemon of the mini (`fluxctl create --spec`, `vz` backend, 4 vCPU, 6 GiB, 30 GiB),
  **Debian 13 arm64** with k3s v1.37.4+k3s1 (Traefik, ServiceLB and metrics-server disabled) and Helm v3.16.4. The plan said
  Ubuntu 24.04 arm64; two attempts with `ubuntu-24.04` created the VM, gave it an address and a login prompt, but sshd never
  answered within about 8 minutes (the guest-images page already says Ubuntu 24.04 arm64 is slow on first boot), so the stock
  `debian-13` image was used instead. The VM was deleted afterwards.
- **Admission rule set 1, PSA.** Namespaces labelled `pod-security.kubernetes.io/enforce` (and `warn`) `baseline` or `restricted`.
  PSA checks workload resources only as warnings; the hard rejection appears as a `FailedCreate` event on the ReplicaSet or
  DaemonSet, quoted verbatim below.
- **Admission rule set 2, the `restricted-v2` emulation.** A Helm `--post-renderer` ([appendix](#appendix-the-post-renderer)) that,
  for every Pod, Deployment, StatefulSet, DaemonSet, Job and CronJob, removes the `runAsUser`, `runAsGroup` and `fsGroup` the chart
  set and injects `runAsUser: 1000650000`, `fsGroup: 1000650000`, `supplementalGroups: [1000650000]`, no `runAsGroup` (so the
  primary GID is 0), `runAsNonRoot: true`, `allowPrivilegeEscalation: false`, `drop: [ALL]` and `seccompProfile: RuntimeDefault`.
  The chart's `readOnlyRootFilesystem` is kept. The image's own `USER` and file ownership still apply. "Emulated restricted-v2"
  below means: a namespace enforcing PSA `restricted` plus this post-renderer. "Emulated, relaxed namespace" means the same
  post-renderer in a namespace with no PSA label, which is what a custom SCC would allow for the node DaemonSet.
- **What PSA cannot do.** PSA has no UID range check, so the real `restricted-v2` rejection of `runAsUser: 10001` and
  `fsGroup: 65532` (outside the namespace range) is **not** reproduced; the post-renderer shows only that the workloads
  run when those fields are replaced by a range UID. k3s has no SELinux, and the `local-path` volume provisioner ignores `fsGroup`.
- **Images.** Veyron `ghcr.io/zyvorai/veyron:0.8.0` and `0.8.0-cloud` are multi-arch and ran natively on arm64. Kairon
  `ghcr.io/zyvorai/kairon-{controller,node,ui}:v0.10.14` are **linux/amd64 only**: with `qemu-user-static` and `binfmt-support`
  from apt in the guest, and each image pulled first with `k3s ctr images pull --platform linux/amd64`, the pods ran under
  user-mode emulation (a plain pull on arm64 does not select an amd64-only image). Kairon was installed from the published chart
  `oci://ghcr.io/zyvorai/charts/kairon` 0.10.14 after `kubectl apply --server-side -f deploy/crd.yaml` of the `v0.10.14` tag;
  Veyron from `charts/veyron` 0.8.0 on `main`.
- **Secrets.** Only throwaway values: a random FluxVM token Secret (`fluxvm.tokenSecretName`), the chart's own random Veyron and
  dashboard credentials, and a one-day self-signed migration certificate. Webhooks stayed off. Nothing was reused or kept.
- **kairon-node cannot become Ready here** (no FluxVM on `127.0.0.1:7788`, as expected). "Starts" below means the container ran
  and logged; the only error it logged is the missing backend.

### Results

PSA messages are quoted from the `FailedCreate` events and the Helm warnings, unchanged. "Running 1/1" was observed after 40 to 90
seconds. Veyron's health check is `GET /api/v1/health` on the pod IP, HTTPS, self-signed certificate (`curl -k`).

| Workload | Default (no PSA label, chart as shipped) | PSA `baseline` | PSA `restricted` (chart as shipped) | Emulated `restricted-v2` | Reason (verbatim) | Needed change |
|---|---|---|---|---|---|---|
| Veyron `veyron-api`, default values, image 0.8.0 | Running 1/1, health 200 | Running 1/1, health 200 | Running 1/1, health 200 | Running 1/1, health 200; pod `uid=1000650000 gid=0(root) groups=0(root),1000650000`; `PUT /api/v1/image-store/ocp-test.img` (2 KiB) returned 201 | PSA accepts the chart's `runAsUser: 10001`; no rejection to quote. The real `restricted-v2` UID-range rejection was **not** reproduced | Still needed for real OpenShift: values that omit `runAsUser` and `fsGroup` **[verify]**. The image runs fine as an arbitrary UID with GID 0 |
| Veyron, `examples/values-eks.yaml`, `-gke.yaml`, `-aks.yaml` (image `0.8.0-cloud`) | Running 1/1, health 200 (each) | not run | not run | Running 1/1, health 200 (each) | Same pod template; only Service and Ingress differ. The Ingress objects were created but nothing served them (no ingress controller was installed) | A Route template, or Ingress annotations **[verify]** |
| Veyron, `image.variant=cloud` | not run | not run | not run | Running 1/1, health 200 | none | none |
| Kairon `kairon-controller` | Running 1/1 | Running 1/1 | Running 1/1 | Running 1/1 (uid 1000650000, GID 0, read-only root) | none; log shows leader election acquired | none seen |
| Kairon `kairon-ui` (`ui.enabled=true`) | Running 1/1, listening on 18082 | Running 1/1 | Running 1/1 | Running 1/1 | none; `fsGroup: 65532` from the chart is replaced by the post-renderer, so whether the range check refuses it on OpenShift is **not** shown | Make `fsGroup` optional (still needed for real `restricted-v2` **[verify]**) |
| Kairon `DaemonSet/kairon-node`, default values plus `node.imageCacheDir`, `fluxvm.tokenSecretName` | Admitted; container starts; **0/1 Ready** | **Rejected**: `violates PodSecurity "baseline:latest": host namespaces (hostNetwork=true), hostPath volumes (volume "image-cache"), hostPort (container "node" uses hostPort 32302)` | **Rejected**: `violates PodSecurity "restricted:latest": host namespaces (hostNetwork=true), hostPort (container "node" uses hostPort 32302), restricted volume types (volume "image-cache" uses restricted volume type "hostPath")` | **Rejected** by PSA `restricted` and by PSA `baseline` with the same two messages as the two previous columns (the injected fields fix nothing that matters here). In a relaxed namespace with the post-renderer: admitted, starts as UID 1000650000, no permission error at startup; **0/1 Ready** | Only backend error logged, in every mode that started: `FluxVM is not ready, so this node reports NotReady; check that the FluxVM service is running and that its /readyz answers 200` with `Get "http://127.0.0.1:7788/readyz": dial tcp 127.0.0.1:7788: connect: connection refused`; readiness probe `HTTP probe failed with statuscode: 503` | A custom SCC ([below](#baseline-psa-and-the-proposed-scc-for-kairon-node)) and a group-writable cache directory |
| `kairon-node`, every hostPath option on (console relay and `vmSocketDir`, `diskDirs` x2, `exportScratch.hostPath`, `migration.enabled` with `stateHostPath`, CPU pinning's kubelet-state directory, and the node cache; the PSA messages below come from the run that also had `csiNode.enabled`) | Admitted, starts, listens on 8090 (TLS) and 9443; **0/1 Ready** (FluxVM) | **Rejected**: `host namespaces (hostNetwork=true), hostPath volumes (volumes "export-scratch", "migration-state", "csi-socket-dir", "vm-disks-0", "vm-disks-1", "image-cache", "kubelet-state-dir"), hostPort (container "node" uses hostPorts 32302, 8090, 9443)` | **Rejected**: `host namespaces (hostNetwork=true), hostPort (container "node" uses hostPorts 32302, 8090, 9443), restricted volume types (volumes "export-scratch", "migration-state", "csi-socket-dir", "vm-disks-0", "vm-disks-1", "image-cache", "kubelet-state-dir" use restricted volume type "hostPath")` (the CPU-pinning run adds the two lines below) | Relaxed namespace, post-renderer: starts, same FluxVM-only error; hostPath directories had to exist first (`FailedMount ... hostPath type check failed, /var/lib/fluxvm/instances is not a directory, unable to determine its type: path "/var/lib/fluxvm/instances" does not exist`) | Missing backend only | The same SCC with the volume list below |
| `kairon-node` with `node.cpuPinning.enabled=true` (init container `cpu-state-copier`, `runAsUser: 0`) | Starts (init container runs as root and copies the file); `pinnable cpu label updated` | **Rejected** (hostNetwork, hostPath, hostPort as above) | **Rejected**, in addition: `runAsNonRoot != true (container "cpu-state-copier" must not set securityContext.runAsNonRoot=false), runAsUser=0 (container "cpu-state-copier" must not set runAsUser=0), seccompProfile (pod or container "cpu-state-copier" must set securityContext.seccompProfile.type to "RuntimeDefault" or "Localhost")` | Relaxed namespace plus post-renderer: **node never starts**, pod stuck `Init:0/1`, event `Startup probe failed:` | In the init container, as UID 1000650000: `cp: can't open '/var/lib/kubelet/cpu_manager_state': Permission denied` (file is `-rw------- 0 0`). This is a file-permission failure, not the missing backend | Keep CPU pinning off, or let this one container run as root (SCC `runAsUser: RunAsAny`) |
| `kairon-csi-node` (`csiNode.enabled=true`) | Not run as a pod | **Rejected**: `host namespaces (hostNetwork=true), hostPath volumes (volumes "plugin-dir", "registration-dir", "staging-dir", "publish-dir", "dev-dir", "modules-dir", "nvme-conf", "machine-id"), privileged (container "csi-node" must not set securityContext.privileged=true)` | **Rejected**: the same plus `allowPrivilegeEscalation != false`, `unrestricted capabilities (container "csi-node" must set securityContext.capabilities.drop=["ALL"])`, `runAsNonRoot != true`, `seccompProfile` | With the post-renderer the API server refuses the object itself: `DaemonSet.apps "kairon-csi-node" is invalid: spec.template.spec.containers[1].securityContext: Invalid value: {...}: cannot set allowPrivilegeEscalation to false and privileged to true` (a real SCC would reject the pod instead; this is an emulation artefact) | The `privileged` SCC, own namespace, off by default |
| Kairon with `values-production.yaml` (webhooks, mTLS) | not run | not run | not run | not run | Needs certificates and a CA bundle that were not prepared | no change expected |
| FluxVM `deploy/k8s/daemonset.yaml` | not run | not run | not run | not run | Read from the manifest only: `hostNetwork`, a privileged init container, `NET_ADMIN`/`SYS_ADMIN`/`SYS_RESOURCE`/`NET_RAW`, hostPath for `/dev/kvm`, `/sys/fs/bpf`, `/run/netns`, `/var/lib/fluxvm`, `/run/fluxvm` | See [the VM layer](#the-vm-layer-on-openshift) |

### File permissions of the hostPath cache, separated from the missing backend

`kairon-node` writes `node.imageCacheDir` only when it downloads an image for a Machine, which needs FluxVM, so the node
container itself never hit this at startup. To still see the permission behaviour, a **probe pod** (busybox, not kairon-node)
with the same injected security context (`uid=1000650000 gid=0(root) groups=0(root),1000650000`, `fsGroup: 1000650000`, read-only
root file system) mounted the host directory read-write and tried to create a file. This tells what the node would meet; it is
not a download by the node.

| Host directory | Result in the pod |
|---|---|
| Owned by 65532:65532, mode 0755 (what the chart and the README ask for) | `touch: /cache/x: Permission denied`: `fsGroup` does not change a hostPath |
| 65532:65532, mode 0777 | write ok |
| 65532:0 (root group), mode 2775 | write ok (the primary GID 0 is enough) |
| 65532:1000650000, mode 2775 | write ok (the injected supplemental group) |

`/tmp` and `/home/nonroot` are not writable (read-only root file system), as expected; the node and the other pods started
without needing either. No port below 1024 is used by any Zyvor pod (5151, 18082, 32301, 32302, 8090, 9443).

### What the live run changed

| Earlier (static) statement | Live result |
|---|---|
| `kairon-node` fails PSA `baseline` "for exactly two reasons": `hostNetwork` and `hostPath` | **Three**: `hostNetwork`, `hostPath` and `hostPort` (the container port of a `hostNetwork` pod counts as a host port; with the optional features, 32302, 8090 and 9443). The SCC needs `allowHostPorts` for those ports, not just `allowHostNetwork` |
| The SCC should use `runAsUser: MustRunAsNonRoot` (or 65532) because a range UID "would break ownership of the hostPath directories" | The node container starts and runs as UID 1000650000 with GID 0. What breaks is only a directory owned `65532:65532` mode `0755`. With the directory group-0 writable (2775) or world-writable, a range UID can write, so **`MustRunAsRange` is viable** if the host directories are prepared; `MustRunAsNonRoot` is no longer required by the evidence. (Only a probe pod was used for the write; no image was downloaded by the node.) |
| Veyron and Kairon controller and dashboard "predicted" to start | They started, passed their probes, and Veyron's health endpoint answered 200 under both PSA `restricted` and the emulation, including an image upload to the PVC |
| `kairon-csi-node` needs `privileged` | Confirmed by PSA (`privileged (container "csi-node" must not set securityContext.privileged=true)`) |
| CPU pinning "would break" under the injected UID | Confirmed with the exact error: `cp: can't open '/var/lib/kubelet/cpu_manager_state': Permission denied`, and the whole node pod stays in `Init:0/1`, so the main container never starts |
| An amd64-only Kairon image "would need `qemu-user-static`" | Confirmed, plus a detail: the image must be pulled with `--platform linux/amd64` first |
| Veyron image 0.8.0 "is not published" | It is published, multi-arch, and ran natively on arm64 |
| `hostPath` directories are only a permission question | They must also **exist** (type `Directory`): `hostPath type check failed, ... path "/var/lib/fluxvm/instances" does not exist` |

### Baseline PSA and the proposed SCC for `kairon-node`

The default install fails PSA `baseline` for `hostNetwork`, `hostPath` and `hostPort`. Nothing about privilege, capabilities or
the user fails; with the optional CPU-pinning init container the root user is the only extra item (`restricted` only). So the
least privilege the chart as written needs is a **custom SCC**, bound to the `kairon-node` service account only. This is a
proposal from the rendered manifests and this run, **not applied to any cluster, and SCC admission was never run**:

| SCC field | Value | Why |
|---|---|---|
| `allowPrivilegedContainer` | `false` | the container is not privileged (PSA `baseline` raised no privilege item for kairon-node) |
| `allowHostNetwork` | `true` | `hostNetwork: true` so that `127.0.0.1:7788` is the host's FluxVM |
| `allowHostPorts` | `true`, ranges 32302 (health), 8090 (console relay), 9443 (migration peer), or the configured ports | PSA reports `hostPort` for each container port of a `hostNetwork` pod. **[verify]** that the SCC checks it the same way |
| `allowHostDirVolumePlugin` | `true` | the paths in the next row |
| `volumes` | `configMap`, `downwardAPI`, `emptyDir`, `hostPath`, `projected`, `secret` | `hostPath` for the image cache (the only one in the default install) and, optionally, `diskDirs`, the VM socket directory, `exportScratch`, migration state, the CSI socket directory and the kubelet state directory |
| `allowHostPID`, `allowHostIPC` | `false` | not used |
| `allowedCapabilities` | none; `requiredDropCapabilities: [ALL]` | the chart already drops ALL and the pod ran with it |
| `readOnlyRootFilesystem` | not required | the chart sets it; the pod ran with it |
| `runAsUser` | `MustRunAsRange` is enough for the default install; `RunAsAny` only if `cpuPinning` is on (its copier must read a root-only `0600` file) | live: the node starts as 1000650000 / GID 0 |
| `fsGroup`, `supplementalGroups` | `MustRunAs` / `RunAsAny` | Secrets are mounted through `fsGroup` and the pod ran with them; **`fsGroup` does not change ownership of a hostPath** (the 0755 case above) |
| `seLinuxContext` | `RunAsAny` for the proposal; relabelling the host directories `container_file_t` versus running as `spc_t` is open | not testable here (k3s on Debian has no SELinux) **[verify]** |
| `seccompProfiles` | `runtime/default` | the pod ran with it |
| `users` | `system:serviceaccount:<kairon namespace>:kairon-node` | a Role binding with `use` on the SCC is the supported form **[verify]** |

Host preparation the node needs regardless of the SCC: `node.imageCacheDir` (and `exportScratch.hostPath`, `migration.stateHostPath`)
exist, and are group-0 writable or world-writable under a range UID, **not** the `65532:65532 0755` the README gives; every
`hostPath` directory must exist before the pod starts; and the FluxVM side must be able to read the files the node writes there
(same host path; also a SELinux question).

### What was not tested

Everything on a real OpenShift: SCC admission and the namespace UID range, SELinux and `container_t` labels, RHCOS, Routes,
OLM, the OAuth server, the internal registry, ROSA, ARO and OSD. Also not run: `kairon-node` doing real work (no FluxVM), an image
download into the cache by the node itself, the webhook and production profile, the FluxVM DaemonSet, Veyron through an ingress,
and multi-node behaviour (one node only).

### Appendix: the post-renderer

```python
#!/usr/bin/env python3
"""Helm post-renderer: emulate OpenShift restricted-v2 pod security context injection."""
import sys, yaml

UID = 1000650000

def fix_pod_spec(spec):
    if spec is None:
        return
    psc = spec.get("securityContext") or {}
    for k in ("runAsUser", "runAsGroup", "fsGroup", "supplementalGroups", "fsGroupChangePolicy", "seLinuxOptions"):
        psc.pop(k, None)
    psc.update({"runAsUser": UID, "fsGroup": UID, "supplementalGroups": [UID],
                "runAsNonRoot": True, "seccompProfile": {"type": "RuntimeDefault"}})
    spec["securityContext"] = psc
    for key in ("containers", "initContainers"):
        for c in spec.get(key) or []:
            sc = c.get("securityContext") or {}
            sc.pop("runAsUser", None)
            sc.pop("runAsGroup", None)
            sc["allowPrivilegeEscalation"] = False
            sc["capabilities"] = {"drop": ["ALL"]}
            sc["runAsNonRoot"] = True
            sc["seccompProfile"] = {"type": "RuntimeDefault"}
            c["securityContext"] = sc  # readOnlyRootFilesystem stays as the chart set it

def pod_spec_of(doc):
    kind = doc.get("kind")
    if kind == "Pod":
        return doc.get("spec")
    if kind in ("Deployment", "StatefulSet", "DaemonSet", "Job", "ReplicaSet"):
        return (doc.get("spec", {}).get("template", {}) or {}).get("spec")
    if kind == "CronJob":
        return (((doc.get("spec", {}).get("jobTemplate", {}) or {}).get("spec", {}) or {}).get("template", {}) or {}).get("spec")
    return None

docs = [d for d in yaml.safe_load_all(sys.stdin) if d]
for d in docs:
    fix_pod_spec(pod_spec_of(d))
sys.stdout.write(yaml.safe_dump_all(docs, sort_keys=False))
```

Used as `helm upgrade --install rel CHART -n NS --post-renderer ./pr.sh`, where `pr.sh` runs the script above.

## Recommended changes (not implemented)

None of these was written, and none is a commitment.

| Where | Change | Reason |
|---|---|---|
| Veyron chart | Values `podSecurityContext` and `containerSecurityContext` (or `openshift.enabled: true`) that omit `runAsUser` and `fsGroup`; keep `runAsNonRoot`, `drop: ALL`, seccomp | `restricted-v2` rejects the fixed IDs |
| Veyron chart | A `Route` template (`route.enabled`, `host`, `tls.termination: reencrypt`, the pod's certificate as destination CA), or documented Ingress annotations | the pod serves HTTPS; OpenShift's native entry is the Route |
| Veyron chart | State which directories the image writes to and make them group-0 writable in the image | random UID with GID 0 |
| Kairon chart | Make `fsGroup: 65532` (node and dashboard) conditional | same rule (the live run replaced it, so the refusal itself is untested) |
| Kairon chart | An optional `SecurityContextConstraints` template for `kairon-node` (opt-in, not rendered on plain Kubernetes) with the fields above and `rbac` `use` | the node needs a non-default SCC |
| Kairon chart | Route templates for the dashboard and the console relay | external access |
| Kairon docs and chart | Document `node.imageCacheDir` (and the other hostPath directories) as group-0 writable (`install -d -o 65532 -g 0 -m 2775`) plus SELinux labelling; they must also exist before the pod starts | `fsGroup` does not apply to a hostPath; the README's `65532:65532 0755` gave `Permission denied` for UID 1000650000 |
| Kairon packaging | An OLM bundle (CSV, CRDs, an `InstallPlan` that does not need cluster-admin beyond the SCC) | OperatorHub |
| FluxVM | A node runtime that works on RHCOS: one of the three routes above, a decision first | `/usr` is read-only, no pod-safe VM lifetime |
| FluxVM | An SELinux policy module or labelling guide for `/var/lib/fluxvm`, `/dev/kvm`, QEMU and the runtime tree; only AppArmor ships today | SELinux is enforcing on RHCOS |
| FluxVM and Kairon | Declare a minimum FluxVM version that the node can check | needed by any installer |

## Next steps

1. Run the kairon-node permission cases for real once a FluxVM is reachable on `127.0.0.1:7788`: an image download into a
   group-0-writable cache directory under a range UID (so far only a probe pod wrote to it), and a Machine end to end.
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
| Veyron 0.8.0 (default, `examples/values-{eks,gke,aks}.yaml`, `-cloud`) installs, passes its probes and answers `/api/v1/health` with 200, in namespaces with no label, PSA `baseline`, PSA `restricted` (default values) and PSA `restricted` plus the injected `restricted-v2` values; image upload returns 201 | **ran** (k3s v1.37.4 on Debian 13 arm64, FluxVM VM `nc-ocp-1`, 2026-12-20) |
| Kairon 0.10.14 controller and dashboard run under the same four conditions | **ran** (amd64 images under `qemu-user-static`) |
| PSA rejection messages for `kairon-node` and `kairon-csi-node` (baseline and restricted), quoted verbatim | **ran** |
| `kairon-node` starts as UID 1000650000, GID 0 with `drop: ALL` in a relaxed namespace, and logs only the missing FluxVM | **ran** (no FluxVM; never Ready) |
| Permission result for the hostPath cache directory under that UID | **ran with a probe pod** (busybox), not by kairon-node downloading an image |
| CPU-pinning init container fails under the injected UID (`Permission denied`), blocking the node | **ran** |
| The real `restricted-v2` UID-range rejection of `runAsUser: 10001` and `fsGroup: 65532` | **not reproduced** (PSA has no range check) |
| Anything on OpenShift: SCC admission, SELinux, Routes, OLM, OAuth, internal registry, RHCOS, ROSA/ARO/OSD, OpenShift Virtualization | **never run**; everything above about them is **[verify]** |
| The custom SCC proposal | **never applied** |
| FluxVM on RHCOS, `/dev/kvm` on OpenShift nodes, a containerised FluxVM runtime keeping VMs alive | **never run** |
| `kairon-node` doing real work, the webhook and production profile, the FluxVM DaemonSet | **never run** |
| Public image platforms: Veyron 0.8.0 multi-arch; Kairon v0.10.14 images amd64 only | **ran** (the Veyron image pulled natively on arm64; the Kairon images needed `--platform linux/amd64` and emulation) |
