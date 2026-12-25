# Ragnarok Integration

## Purpose

Drive FluxVM VMs from Ragnarok UI + SSO.

## How to get there

- Topic id: `ragnarok-integration`
- Section: **Integrations → Ragnarok Integration**

## Guide

[Ragnarok](https://zyvor.dev/ragnarok) is the primary product UI/API that consumes FluxVM’s Kubernetes path (`DisposableVm` + `fluxvm-kube`). FluxVM stays a focused VM engine; Ragnarok is the operator console, RBAC, and SSO layer on top.

## Roles

| Layer | Owns |
|-------|------|
| **FluxVM** | QEMU / Cloud Hypervisor / Firecracker VMs, TTL reaper, `fluxctl serve`, `DisposableVm` CRD + node DaemonSet |
| **Ragnarok** | KubeVirt fleet + FluxVM Hub UI/API, JWT/OIDC/LDAP auth, RBAC, audit |

Ragnarok never calls `fluxctl serve` over the host REST API from the product path — it creates/reads/deletes `DisposableVm` CRs and lets the per-node operator talk to a **local** `fluxctl serve`.

## Install order (user / lab)

0. **Optional: Ragnarok evaluation** (proprietary). No Ragnarok binary is published on this repository's
   [releases page](https://github.com/zyvorai/zyvor-fluxvm/releases) today. Ask [sales@zyvor.dev](mailto:sales@zyvor.dev)
   for an evaluation build and its signed trial token. With access to the Ragnarok repository, install it via Helm or
   `deploy-remote.sh` with `--set license.key=<jwt>`.

1. **FluxVM on capable nodes** — see `deploy/k8s/` in this repo (and [Kubernetes deployment](https://zyvor.dev/docs/fluxvm-manual/kubernetes-deployment) on the site):

   ```bash
   kubectl label node <node-name> ragnarok.io/fluxvm-capable=true
   kubectl apply -k deploy/k8s/gitops     # DaemonSet, CRDs, RBAC and the MicroVM stack, with a pinned image
   ```

   The other files under `deploy/k8s` carry image placeholders and cannot be applied as they are
   ([which manifests to apply](../../../container-image.md#gitops)).

2. **Ragnarok** — install KubeVirt first, then Ragnarok (Helm / Kustomize / `./scripts/deploy-remote.sh`). Docs:
   - Technical: [zyvor.dev Ragnarok docs](https://zyvor.dev/docs/ragnarok)
   - User manual: [Ragnarok manual](https://zyvor.dev/docs/ragnarok-manual)
   - OIDC/SSO: Ragnarok repo `docs/OIDC.md` and deploy `--with-oidc` (IdP proxy is Ragnarok’s concern; FluxVM does not terminate SSO)

3. **Open Ragnarok UI** → **FluxVM VMs** (or Confidential / FluxVM Hub). If the operator is missing, Ragnarok shows an explicit “operator not detected” banner instead of a silent empty list.

## What Ragnarok adds

- `GET /api/v1/fluxvm/capability` — CRD present?
- `GET /api/v1/fluxvm/nodes` — nodes labeled `ragnarok.io/fluxvm-capable=true`
- CRUD under `/api/v1/fluxvm/vms` — namespace-scoped to the caller’s RBAC

No Ragnarok-specific CRD fields: anything you can `kubectl apply` as a `DisposableVm`, Ragnarok can create.

## User manuals (published)

| Product | Manual |
|---------|--------|
| FluxVM | https://zyvor.dev/docs/fluxvm-manual |
| Ragnarok | https://zyvor.dev/docs/ragnarok-manual |
| Suite index | https://zyvor.dev/docs/user-manuals |

## Auth note

**FluxVM needs no Ragnarok license token.** Its own license is the Zyvor Production Licence v2.0 (a 30-day trial is available on request from sales@zyvor.dev; use beyond the free grants of the [Free Use Addendum](https://github.com/zyvorai/zyvor-fluxvm/blob/main/FREE-USE-ADDENDUM.md) needs a paid Order).

SSO (Keycloak OIDC), local break-glass, LDAP, and the Ragnarok signed
`trial.token` / commercial JWT live entirely in **Ragnarok** (proprietary).
FluxVM’s own REST API uses optional bearer tokens for direct `fluxctl serve`
callers; that is separate from the Ragnarok dashboard login and from Ragnarok
trial tokens (`scripts/trial-tool.py` stays in the private Ragnarok repo only).

See also the longer integration notes in [../../../ragnarok.md](../../../ragnarok.md).

## Related pages

- [Getting Started](../../getting-started.md)
- [Page index](../../PAGE_INDEX.md)
