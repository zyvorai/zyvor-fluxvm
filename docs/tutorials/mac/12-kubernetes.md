# 12 Kubernetes (k3s) on the Mac

**Goal:** a k3s cluster in a FluxVM VM, with `kubectl` working from your Mac.

> **Only the dry run and `kube status` were run while writing this.** Creating a cluster downloads k3s, which was not
> allowed on the test Mac. The cluster commands below come from `--help` and [Kubernetes on a Mac](../../kubernetes-on-mac.md),
> which states what was and was not verified.

## Look before you create

In an empty folder (no `fluxvm.toml`):

```bash
fluxctl up --dry-run
```

```console
1 step to go
  Mac

  [ok]      This machine: macos aarch64: an Apple silicon Mac is supported
  [ok]      Hardware virtualization: Apple Virtualization is available
  [ok]      Required programs: everything FluxVM needs is installed
  [ok]      Disk space: 70 GiB free
  [ok]      Memory: 4.5 GiB free of 16.0 GiB
  [ok]      FluxVM daemon: the daemon is running and will be reused
  [to do]   Kubernetes cluster: create the single-server k3s cluster default with `fluxctl kube cluster create default` (2 CPUs, 4 GiB, 30 GiB disk); k3s is downloaded and its checksum verified first, so the first run takes a few minutes

Dry run: nothing was changed. Run `fluxctl up` to do it.
```

Before any cluster exists, `fluxctl kube status` reports:

```console
{
  "name": "fluxvm-kube",
  "vm": null,
  "api": "https://127.0.0.1:6443",
  "api_answers": false,
  "kubeconfig": "/Users/you/.kube/fluxvm-fluxvm-kube.yaml",
  "kubeconfig_exists": false
}
```

## Two ways to get a cluster

| Command | What you get |
|---|---|
| `fluxctl kube up` | the quick developer cluster `fluxvm-kube`: one server, `--workers N` for more, shares, published ports |
| `fluxctl kube cluster create NAME` | the long-lived lifecycle: join, upgrade, backup, restore, recover ([unified k3s](../../kubernetes-unified.md)) |
| `fluxctl up` (no `fluxvm.toml`) | the guided first run, which creates the `kube cluster` one above ([up](../../up.md)) |

## Everyday use (not run)

```bash
fluxctl kube up --cpus 2 --memory-mib 4096
eval "$(fluxctl kube env)"
kubectl get nodes
kubectl create deployment web --image=nginx:1.29-alpine
fluxctl kube status
fluxctl kube doctor
fluxctl kube down                 # keeps state; --purge deletes the VM, state and kubeconfig
```

`kube up` adds a context to `~/.kube/config`; use `--no-merge-kubeconfig` to stop that. `--share`, `--k3s-version`,
`--cni`, `--rosetta` and the disk size are fixed when the VM is created.

## Going further (not run)

| Task | Commands |
|---|---|
| checkpoints and undo | `kube checkpoint`, `kube restore`, `kube try`, `kube undo`, `kube bisect` (restores need an unlocked screen) |
| apps and names | `kube add postgres`, `kube open`, `kube trust` |
| develop | `kube start`, `kube dev`, `kube sync`, `kube logs` |
| idle and wake | `kube sleep`, `kube wake`, `kube agent install` |
| offline install | `kube fetch`, then `kube up --offline DIR` |

See the [full command table](../../kubernetes-on-mac.md#every-command-in-one-place), [k3s platform](../../apple-k3s-platform.md)
and, for two Macs, [two bare Mac minis to a 2-node k3s](../../tutorial-mac-fleet-k3s.md) (read the release note in
[chapter 13](13-mac-fleet.md#set-up-real-macs-over-ssh-mac-fleet) first).

## What can go wrong

| Symptom | Cause and fix |
|---|---|
| First boot stalls | [If the first boot stalls](../../kubernetes-on-mac.md#if-the-first-boot-stalls) |
| `exec format error` | The image is x86-64 only; create the cluster with `--rosetta` |
| Cilium does not come up on a Mac | Keep the default `flannel` |
| Port 6443 taken | `--api-port` |
| Something is unhealthy | `fluxctl kube doctor`, `fluxctl kube explain` |

Next: [13 A Mac fleet](13-mac-fleet.md)
