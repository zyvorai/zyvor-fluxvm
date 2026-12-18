# Kubernetes on a Mac: what other tools offer and what `fluxctl kube` lacks

Research date: 2026-12-02. Facts about other tools come only from the pages listed under "Sources", read on that date through a
page-summarising fetch tool (so wording may be shortened). Facts about FluxVM come from [kubernetes-on-mac.md](../kubernetes-on-mac.md) and
[FEATURES.md](../../FEATURES.md). Pages I did not read in full are listed under "Could not verify".

## Sources (all read 2026-12-02)

* [O] OrbStack Kubernetes: https://docs.orbstack.dev/kubernetes/
* [O2] OrbStack features: https://docs.orbstack.dev/features/
* [C] Colima README: https://github.com/abiosoft/colima/blob/main/README.md
* [C2] Colima FAQ: https://github.com/abiosoft/colima/blob/main/docs/FAQ.md
* [R] Rancher Desktop Kubernetes preferences: https://docs.rancherdesktop.io/ui/preferences/kubernetes/
* [R2] Rancher Desktop port forwarding: https://docs.rancherdesktop.io/ui/port-forwarding/
* [M] minikube handbook index: https://minikube.sigs.k8s.io/docs/handbook/
* [M2] minikube start page: https://minikube.sigs.k8s.io/docs/start/
* [M3] minikube accessing apps: https://minikube.sigs.k8s.io/docs/handbook/accessing/
* [D] Docker Desktop Kubernetes: https://docs.docker.com/desktop/use-desktop/kubernetes/
* [L] Lima examples: https://lima-vm.io/docs/examples/
* [K] k3d home page: https://k3d.io/stable/
* [T] Tart home page: https://tart.run/

## 1. Feature by tool

"yes" or "no" means the page says so (a "no" is only used where the page says it is not there). "unk" means the page I read does not say.
For FluxVM, "yes (untested)" means the docs say it is built but not run on a live cluster.

| Feature | FluxVM | OrbStack | Colima | Rancher Desktop | minikube | Docker Desktop | Lima | k3d | Tart |
|---|---|---|---|---|---|---|---|---|---|
| Kubernetes built in, one command | yes | yes [O] | yes, `--kubernetes` [C] | yes, a checkbox [R] | yes [M2] | yes [D] | yes, a template [L] | yes (k3s in Docker) [K] | no, not mentioned [T] |
| LoadBalancer Services reachable from the Mac with no extra step | no (MetalLB add-on only, see gaps) | yes, `*.k8s.orb.local` [O] | unk | unk | yes, but needs `minikube tunnel` running [M3] | unk | unk | unk | no [T] |
| ClusterIP and pod IPs reachable from the Mac | partly (`kube route`, needs sudo, not saved, untested) | yes [O] | unk | unk | partly (`tunnel` adds a route) [M3] | unk | unk | unk | no [T] |
| `service.ns.svc.cluster.local` names resolve on the Mac | no | yes [O] | unk | unk | unk | unk | unk | unk | no [T] |
| Service ports forwarded automatically | no (`kube forward`, per Service, you ask) | yes, NodePort on localhost [O] | unk | yes, since 1.9 [R2] | no, `service --url` tunnel you keep open [M3] | unk | unk | unk | no [T] |
| Several nodes built in | yes (`--workers`, HA with `--servers 3`) | no, use kind/k3d/minikube [O] | unk | unk | unk on pages read | yes, `kind` mode [D] | unk | yes [K] | no [T] |
| Change node count after creation | no, only at creation | no [O] | unk | unk | unk | yes, "Edit cluster" [D] | unk | unk | no [T] |
| Pick the Kubernetes version | yes, `--k3s-version` at creation | unk | unk | yes, drop-down [R] | unk | yes in kind mode [D] | unk | unk | no [T] |
| Upgrade keeps workloads | yes (`kube cluster upgrade`, untested on a live cluster) | unk | unk | yes (downgrade drops workloads) [R] | unk | no, Reset cluster is the upgrade path [D] | unk | unk | no [T] |
| Images built locally usable with no registry | yes (`kube load`, `kube dev`) | yes [O] | yes (Docker runtime) [C] | unk | unk | unk | unk | `image import` command [K] | no [T] |
| One-command add-ons | yes (`kube add`, `platform ...`) | no, add Ingress yourself [O] | unk | partial (Traefik toggle, Spin) [R] | yes, `minikube addons enable` [M2] | unk | unk | unk | no [T] |
| Built-in dashboard | yes (Studio) | unk | unk | unk | yes, `minikube dashboard` [M2] | yes, resource list in the app [D] | unk | unk | no [T] |
| Share to the local network (LAN) with a setting | partly (`kube share`, one service to a phone) | yes, one setting [O] | unk | unk | unk | unk | unk | unk | no [T] |
| Several clusters side by side | yes (`--name`) | no, one built in [O] | unk, FAQ points to minikube/kind/k3d [C2] | unk, port setting avoids clashes [R] | yes, `-p NAME` [M2] | unk | unk | yes [K] | no [T] |
| Offline use | yes (`kube fetch`, `--offline`) | unk | unk | unk | listed topic [M] | unk | unk | unk | no [T] |
| Run Intel images | yes (`--rosetta`, live check failed 2026-12-02) | yes, Rosetta [O2] | unk | unk | unk | unk | unk | unk | no [T] |
| Save and restore the whole cluster in about a second | yes | unk | unk | unk | unk | no, Stop removes the containers [D] | unk | unk | VM images in OCI registries [T] (not a cluster) |
| WebAssembly (Spin) runtime | no | unk | unk | yes, experimental [R] | unk | unk | unk | unk | no [T] |

## 2. The 8 most valuable gaps, ranked

1. **LoadBalancer Services that just work on the Mac.** Who has it: OrbStack out of the box [O]; minikube if you keep `minikube tunnel` running [M3].
   Why it matters: most Helm charts and tutorials ask for a LoadBalancer, and a "pending" external IP is the first thing a new user hits.
   FluxVM has MetalLB as an opt-in platform add-on, and the pages I read do not show it reachable from the Mac by default.
2. **Pod IPs, ClusterIPs and `cluster.local` names from the Mac, with no sudo and no saved route.** Who has it: OrbStack [O].
   Why it matters: debugging with `curl` and a database client straight against a Service is daily work, and FluxVM's `kube route` needs a password,
   is lost on reboot, and has not been checked end to end.
3. **Automatic port forwarding for every Service.** Who has it: Rancher Desktop since 1.9 [R2]; OrbStack for NodePort on localhost [O].
   Why it matters: a new Service should be reachable without a second command; FluxVM needs `kube forward SERVICE` for each one.
4. **Change the cluster after it exists.** Who has it: Docker Desktop edits node count in place [D]; Rancher Desktop changes version with workloads kept on upgrade [R].
   Why it matters: FluxVM fixes `--cni`, `--rosetta`, `--share`, version and the worker decision at creation, so a mistake costs a `down --purge`
   (kubernetes-on-mac.md says a cluster made without `--workers` cannot gain them).
5. **A one-setting "share on my local network" switch.** Who has it: OrbStack ("Expose services to local network devices", off by default) [O].
   Why it matters: teammates and test phones reach the cluster without per-service steps; FluxVM's `kube share` handles one service at a time.
6. **Add-ons by name from a short list, including ingress and a registry.** Who has it: minikube `addons list` and `addons enable ingress` [M2].
   Why it matters: a beginner can turn on what they need without knowing chart names; FluxVM has `kube add` for apps and `platform` for pieces, but split over two commands.
7. **A light footprint.** Who claims it: OrbStack says low CPU and disk use and that it "works with less memory" [O2] (a vendor claim, not measured by me).
   Why it matters: FluxVM defaults to a 4 GiB VM per node and about 160 seconds to Ready (flannel, one Mac mini); k3d runs nodes as containers instead of VMs [K].
8. **WebAssembly workloads.** Who has it: Rancher Desktop installs the Spin Operator, marked experimental [R].
   Why it matters: a small group of developers choose a tool on this alone; low priority, listed so the gap is on record.

## 3. Could not verify (do not quote these)

* Every "unk" cell above. The pages I read did not say, which is not the same as "no".
* Colima's k3s version, profile and port behaviour on Kubernetes: the README and FAQ I read say almost nothing [C, C2]. Its docs may have deeper pages I did not open.
* Whether Rancher Desktop, Docker Desktop and Lima expose LoadBalancer, ClusterIP or pod IPs to the Mac. I did not read their networking pages.
* Lima's k8s template: the page I read shows the command only. Node count, CNI and whether it is k3s or kubeadm were not stated [L].
* minikube multi-node and its macOS drivers: the pages I read did not describe them in detail [M, M2].
* Start-up times of any competitor. I found no figure on their own docs, so the speed comparison in gap 7 is FluxVM-only.
* Tart and Kubernetes: the home page does not mention it. Tart's Orchard orchestration and OCI VM images are VM tools, not Kubernetes [T]; I did not read its other docs.
* OrbStack's Kubernetes version, reset command and multi-node: the page I read does not state them [O].
* Anything from my own memory of these tools was left out on purpose.
* My FluxVM column comes from two files only. I did not read the other FluxVM docs (gateway, backups, platform) in full, and a gap may be partly covered there.
  Check gaps 1 and 6 against [gateway.md](../gateway.md) and [apple-k3s-platform.md](../apple-k3s-platform.md) before acting.
