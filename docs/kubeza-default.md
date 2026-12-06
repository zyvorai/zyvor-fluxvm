# Zyvor Kubeza as the default Kubernetes distribution

Status: the **default is still plain k3s**; switching it remains a proposal. Kubeza is available as an opt-in:
`fluxctl kube cluster create --distro kubeza --kubeza-bundle DIR`. What works, what is refused and what was run is in
[apple-k3s.md](apple-k3s.md#kubeza-instead-of-plain-k3s-opt-in).

Zyvor Kubeza v1.0.0 was published on 2026-12-02 in `zyvorai/zyvor-kubeza` (not anonymously downloadable: the public
repository, [zyvor-kubeza-public](https://github.com/zyvorai/zyvor-kubeza-public), holds only pre-releases, latest
`v0.1.0-rc6`, as `zkube` archives without the offline bundle that `--kubeza-bundle` needs). FluxVM pins its `zkube` SHA-256 for arm64 and amd64.

## The proposal

Make Zyvor Kubeza the default distribution for `fluxctl kube up` and `fluxctl kube cluster create`. Plain k3s stays
available with a proposed `--distro k3s`, and existing clusters keep the distro they were made with.

Kubeza is a pinned, checksum-verified upstream K3s (not a fork), installed by one static binary, `zkube`, plus the
Setura Gateway API controller and the Gateway API CRDs. It does the single-node install, checks, upgrade with
rollback and backups that FluxVM has written itself for k3s (FluxVM uses only its install and join steps so far). The reason to default to it is that the stack the
user wants (K3s plus a Gateway API controller) arrives in one tested install step instead of FluxVM assembling it.
That is a product decision, not a technical result.

## Before Kubeza could become the default

* A release anyone can download.
* `upgrade`, token rotation, registries and platform options, multi-server snapshot restore and joining from another Mac
  work on a Kubeza cluster (all refused today).
* `rebuild` records the distro.
* `kube up` gets `--distro`.
* The Setura gateway serves real traffic in a FluxVM cluster, and what happens to existing `Ingress` objects is documented.
* A run on Linux (QEMU) and on more than one physical machine.
* Setura replaces Traefik, so tooling and docs that assume Traefik, `Ingress` or k3s unit names are updated.
* Kubeza's name check is closed; FluxVM output says "built on K3s".
