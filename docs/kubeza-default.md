# Zyvor Kubeza as the default Kubernetes distribution

Status: proposal. Nothing in this note has been run in a FluxVM VM. Every claim about behaviour inside FluxVM is
unverified unless it says otherwise.

Provenance: the zkube install facts below (units `zkube-server` and `zkube-agent`, the refusal to install over an existing
`config.yaml`, `--token-file`) were read from the Kubeza source and install docs. Nothing has run in a FluxVM VM. A Kubeza
v1.0.0 release is being cut; it is not yet published, so there is still nothing to pin.

What exists in code today: nothing. A search of `crates/fluxctl/src/` (`main.rs`, `kube_host.rs`, `kube_apple/`) finds no
mention of Kubeza or `zkube`, no `--distro` flag on `kube up` or `kube cluster create` (the only `distro` option in
`main.rs` belongs to `catalog sign`, which labels a guest image), and no `--zkube-binary` flag. Everything below that
names `--distro`, `--zkube-binary`, `zkube` steps or unit names is proposed, not implemented. Today `kube up` and `kube cluster`
install plain k3s only.
An untracked draft, `crates/fluxctl/src/kube_apple/distro.rs` (pure functions for the two distros), exists in the working tree but is not declared
as a module, so it is not compiled or reachable.

## Decision and why

Make Zyvor Kubeza the default distribution for `fluxctl kube up` and `fluxctl kube cluster create`. Plain k3s stays
available with a proposed `--distro k3s`, and existing clusters keep the distro they were made with.

Kubeza is a pinned, checksum-verified upstream K3s (not a fork), installed by one static binary, `zkube`, plus the
Setura Gateway API controller and the Gateway API CRDs. It does the single-node install, checks, upgrade with
rollback and backups that FluxVM has so far written itself for k3s. The reason to default to it is that the stack the
user wants (K3s plus a Gateway API controller) arrives in one tested install step instead of FluxVM assembling it.
That is a product decision, not a technical result: no FluxVM cluster has run it yet.

## What changes for users

* systemd units are `zkube-server` and `zkube-agent` instead of `k3s` and `k3s-agent` (from the Kubeza install docs
  and source, both read, not run). Scripts that run `systemctl status k3s` need updating.
* Ingress is the Setura Gateway API controller (GatewayClass, Gateway, HTTPRoute) instead of Traefik. Existing
  `Ingress` objects are not served by Setura. Kubeza has `docs/migrate-ingress.md`; whether it covers FluxVM's
  published-service flow is unverified.
* Ports: the API stays on 6443 and kubelet on 10250 (upstream K3s). Setura is published through K3s servicelb on
  80 and 443 of the node, and `zkube install` refuses a machine where they are in use unless `--disable-servicelb`
  or `--take-over-ports` is given. How this interacts with FluxVM's own host port forwards is unverified.
* Kubeconfig, token paths (`/var/lib/rancher/k3s/server/...`) and `kubectl` are K3s's own, so tunnels and kubeconfig
  files should be unchanged. Unverified.
* `fluxctl kube cluster` flags that assume k3s (for example `--disable` lists, Traefik handling, Cilium) need a
  decision per flag when `--distro kubeza` is active. Not yet decided.

## How FluxVM installs it

FluxVM still creates the VM and reaches it over ssh. Instead of the k3s install script it will:

1. copy the `zkube` binary into the VM (over ssh, checksum checked);
2. send the cluster token on stdin into a root-only file (as FluxVM does now) and run
   `zkube install server --yes --token-file FILE` (agents: `zkube install agent --server URL --token-file FILE`);
3. wait for the node as today, then run `zkube doctor --smoke` as an extra check.

FluxVM keeps, for now: VM lifecycle, token generation and rotation, registries and mirrors, kube-vip, the etcd
snapshot and backup commands, upgrade and the journal. Each moves to a zkube equivalent only after that equivalent is
proven in a FluxVM VM, one at a time. Whether FluxVM's drop-in files under `/etc/rancher/k3s/config.yaml.d/` are honoured
by the zkube unit is unverified, and FluxVM's rotation, registries and snapshot schedule depend on it.

## Obtaining the zkube binary

* Production path: FluxVM pins a zkube version and sha256 for each architecture (as it already pins k3s) and
  verifies the download before copying it into the VM.
* No Kubeza release is published yet, so there is nothing to pin. Until there is, `--zkube-binary PATH` takes a
  locally built `zkube` (linux arm64 for Apple VMs, host architecture under QEMU). The path is used as given, so the
  note "pinned" does not apply to it, and the default must not switch on until a pinned release exists.
* Kubeza downloads its own K3s from github.com and verifies it against its `versions.json`. Air-gapped use goes
  through `zkube bundle` and `--airgap-dir`; FluxVM's `--offline` handling for it is not designed.

## Risks

* Kubeza's README says: prototype, validated only on a dev host and two VMs (arm64 Ubuntu 24.04 for `zkube up`,
  two Debian 13 VMs for the zkube-net cluster). Its install doc says "never run on a real machine". The full
  validation procedure has not been run end to end, and there is no production deployment.
* No published release, so no stable version to pin and no signed artifact.
* Setura replaces Traefik: a smaller, newer controller. Behaviour on FluxVM workloads is unknown.
* Name and trademark: Kubeza's own roadmap lists the name check as open. FluxVM output should say "built on K3s".
* Making it the default moves every new cluster onto an unreleased prototype. Mitigation: keep `--distro k3s`, and
  ship the default switch behind a release that pins a real Kubeza version.
* Tooling that assumes k3s unit names, Traefik or `Ingress` (FluxVM docs, Studio, examples) will break or mislead.

## Not yet verified

Plainly: nothing has run in a FluxVM VM. Specifically unverified:

* that `zkube install server --yes --token-file` works non-interactively inside a Vz or QEMU guest, on arm64 and amd64;
* `install agent` joining from a FluxVM VM over the private network (the unit name is from the source, not a run);
* the effect of FluxVM's host forwards, loopback ssh and servicelb ports 80/443;
* FluxVM tunnel, kubeconfig, token rotation, registries, kube-vip, snapshot, backup, restore and upgrade on a
  zkube-installed cluster, and 3-server HA with embedded etcd;
* that `zkube` reads the token file contents FluxVM writes (format of the token) and that FluxVM's journal
  fields map onto it;
* offline and `--preinstalled` image flows.

## Test plan

Run on the demo build machine, one VM at a time, after a local `--zkube-binary` build exists.

1. Single server on Vz (arm64) and QEMU (amd64): `kube cluster create --distro kubeza --zkube-binary PATH`; check node
   Ready, `zkube doctor --smoke`, Setura GatewayClass accepted, a real HTTPRoute request through the forward.
2. `--distro k3s` still creates the old cluster unchanged (regression).
3. Agent join (Vz) with the agent token file; check `zkube-agent` and no token in argv or journal.
4. Existing day-2 commands on a Kubeza cluster, one by one: stop/start, snapshot, backup/restore, token rotation, upgrade,
   rebuild, doctor; record which fail and why.
5. Registries and kube-vip on a 3-server cluster.
6. Port conflicts: 80/443 taken, `--disable-servicelb`.
7. Only when a Kubeza release is published and pinned, with sha256 in FluxVM: switch the default and update docs and
   CHANGELOG.
