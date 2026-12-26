<div align="center">

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/assets/hero.png">
  <img src="docs/assets/hero.gif" width="100%" alt="FluxVM: a JSON spec goes to fluxctl, which starts a disposable VM on QEMU, Cloud Hypervisor, Firecracker, the FluxVM hypervisor or, on Apple silicon, Apple vz; the VM runs commands, forks and is deleted when its TTL ends.">
</picture>

[![CI](https://github.com/zyvorai/zyvor-fluxvm/actions/workflows/ci.yml/badge.svg)](https://github.com/zyvorai/zyvor-fluxvm/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/zyvorai/zyvor-fluxvm?label=release&color=0071e3)](https://github.com/zyvorai/zyvor-fluxvm/releases)
[![License: Zyvor Production Licence v2.0](https://img.shields.io/badge/license-Zyvor_Production_Licence_v2.0-0071e3)](LICENSE)

**Disposable VMs with one API, for CI jobs and AI agents, on Linux and Apple silicon.**

<a href="#see-it-run">See it run</a> &nbsp;·&nbsp; <a href="#quickstart">Quickstart</a> &nbsp;·&nbsp; <a href="#quickstart-on-a-mac">Mac</a> &nbsp;·&nbsp; [How it works](#how-it-works) &nbsp;·&nbsp; [Status](#maturity) &nbsp;·&nbsp; [Documentation](docs/index.md) &nbsp;·&nbsp; [REST API](docs/api.md)

</div>

## See it run

<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/assets/demo.png">
  <img src="docs/assets/demo.gif" width="100%" alt="Terminal replay of the Linux quickstart: install FluxVM 0.4.36, run doctor, check readyz, then run uname -a in a throwaway Debian 13 VM that is deleted afterwards.">
</picture>

<sub>The [Linux quickstart](#quickstart) as run in [CI](.github/workflows/quickstart.yml) on a GitHub-hosted runner, with the installer taken from the commit under test. Lines are selected and shortened; playback speed is not run time.</sub>

> **Install status:** Linux has prebuilt [releases](https://github.com/zyvorai/zyvor-fluxvm/releases) (`x86_64`; `aarch64` is experimental); the newest is [v0.4.36](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/v0.4.36), installed by the [Linux quickstart](#quickstart). [FluxVM for Mac](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/mac-v0.1.1) is a separate menu-bar app. There is no prebuilt macOS engine package or Homebrew formula: on a Mac, **build from source**: [Mac quickstart](docs/mac-quickstart.md). **`fluxctl user` and `fluxctl token` need FluxVM 0.4.36 or newer**: [which version has what](docs/install.md#which-version-has-what).

> **This README describes `main`, which is ahead of the newest release.** Anything listed under *Unreleased* in the [CHANGELOG](CHANGELOG.md) (for example health checks, named volumes and published ports for native Linux containers) is not in 0.4.36: build from source to get it.

<a id="requirements"></a>

| | Linux | Mac |
|---|---|---|
| Hardware | x86_64 with KVM (`/dev/kvm`) | Apple silicon |
| OS | Debian or Ubuntu for the commands below | macOS 14 or newer to run the engine from source; building the `vz` runner needs the macOS 27 SDK (Xcode 27); the separate [FluxVM for Mac](https://zyvorai.github.io/zyvor-fluxvm/fluxvm-for-mac/) app needs macOS 27 |
| Privileges | `sudo` | an unlocked login session for snapshot restores and warm starts |
| Toolchain | current stable Rust ([rustup](https://rustup.rs)), `git` | Xcode or its command line tools ([verified with Xcode 27](docs/macos.md#what-is-verified)), [Homebrew](https://brew.sh), current stable Rust, `git` |
| Network | GitHub, crates.io, distribution mirrors | GitHub, crates.io, Homebrew, image mirrors |

Both need a [GuestKit](https://github.com/zyvorai/zyvor-guestkit) checkout next to this repository, in a directory named `guestkit`, at the tag in `packaging/guestkit.ref`.

<a id="quick-start"></a>

## Quickstart

This is the Linux path, using the released installer. [Mac steps are below](#quickstart-on-a-mac). Options, requirements and troubleshooting: [docs/install.md](docs/install.md).

```bash
sudo apt-get update
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | sudo bash -s -- --service --yes --version 0.4.36
sudo fluxctl --config /etc/fluxvm.toml doctor      # prints a fix for each problem
curl -s http://127.0.0.1:7788/readyz               # {"ok":true,...} when ready
```

Then run a throwaway VM (on x86_64):

```bash
sudo env HOME=$HOME fluxctl --config /etc/fluxvm.toml run /var/lib/fluxvm/images/debian-13-genericcloud-amd64.qcow2 \
  --name first -l guide -- uname -a
```

The script comes from `main` and can be newer than the release it installs; read it first if you prefer. What it changes, options and troubleshooting: [docs/install.md](docs/install.md). Building from `main`, uninstalling and Linux limits: [Linux from source](docs/linux-from-source.md).

## Quickstart on a Mac

Apple silicon, macOS 14 or newer, the macOS 27 SDK (Xcode 27), [Homebrew](https://brew.sh) and [Rust](https://rustup.rs). There is no prebuilt macOS engine: build from source.

```bash
xcode-select --install                                              # skip if Xcode or its tools are installed
brew install hivex
git clone https://github.com/zyvorai/zyvor-fluxvm.git
git clone https://github.com/zyvorai/zyvor-guestkit.git guestkit     # the directory name matters
git -C guestkit checkout "$(cat zyvor-fluxvm/packaging/guestkit.ref)"
cd zyvor-fluxvm
cargo build -p fluxctl -p fluxvm-usernet                            # also builds and ad hoc signs the vz runner
export PATH="$PWD/target/debug:$PATH"                               # this terminal only
fluxctl vz doctor                                                   # checks this Mac and prints a fix for each problem
```

The `fluxctl` commands elsewhere in this README assume it is on your `PATH`. `fluxvm-usernet` is the userspace network behind
`apple.usernet` guests (egress policy, fork and branch); FluxVM looks for it next to `fluxctl`, or at `FLUXVM_USERNET`.

```bash
fluxctl run                                  # a throwaway Debian 13 VM and a shell (downloads about 300 MB the first time)
fluxctl ssh dev                              # sign in to it again
```

No daemon is needed. More, including Kubernetes in one command, Studio and uninstalling: [Mac quickstart](docs/mac-quickstart.md) · [Mac guide](docs/macos.md) · [Kubernetes on a Mac](docs/kubernetes-on-mac.md).

<a id="architecture-at-a-glance"></a><a id="feature-highlights"></a><a id="what-fluxvm-is"></a><a id="fluxvm-for-mac"></a>

## What you get

<table>
<tr>
<td width="33%" valign="top">

**One API, several backends**

QEMU, Cloud Hypervisor, Firecracker and the in-tree FluxVM hypervisor on Linux (`"backend":"auto"` picks one); `vz` on Apple silicon.

</td>
<td width="33%" valign="top">

**A VM is a JSON spec**

Create it, run commands in it, snapshot it, delete it, or give it a `ttl_seconds`.

</td>
<td width="33%" valign="top">

**Guest commands over vsock**

Through the FluxVM guest agent, with no SSH. On a Mac, a guest without the agent is reached over SSH.

</td>
</tr>
<tr>
<td width="33%" valign="top">

**Sandboxes for agents and CI**

Egress rules, file change-sets, VM fork, agent sessions and an MCP server. [MCP](docs/mcp.md) · [Agent sessions](docs/agent-platform/README.md)

</td>
<td width="33%" valign="top">

**Kubernetes**

A `DisposableVm` CRD with a node-local operator, Secure Containers (a guest kernel per Pod), and k3s in a VM on a Mac. [Operator](docs/kubernetes-operator.md)

</td>
<td width="33%" valign="top">

**Network policy at the VM edge**

On Linux a TC/eBPF dataplane on each VM's host interface is the default; nftables is an explicit compatibility mode. [eBPF](docs/ebpf.md)

</td>
</tr>
<tr>
<td width="33%" valign="top">

**Studio**

FluxVM Studio, a web UI served at `/console/`. [Guide](docs/studio-guide.md)

</td>
<td width="33%" valign="top">

**SDKs**

[Python](python/README.md), [Go](go/README.md) and [TypeScript](typescript/README.md).

</td>
<td width="33%" valign="top">

**Disks and images**

Image build and copy-on-write clones, with native VMDK import and a `qemu-img` fallback. [Architecture](docs/architecture.md)

</td>
</tr>
</table>

## How it works

```mermaid
flowchart TB
  subgraph CL["You"]
    CLI["fluxctl"]
    SDK["REST · SDKs"]
    EXT["MCP server · DisposableVm operator"]
  end
  API["fluxctl serve<br/>REST API"]
  M["VmManager<br/>state · TTL · sandboxes"]
  CLI -->|"--server"| API
  CLI -->|"no daemon"| M
  SDK --> API
  EXT --> API
  API --> M
  M --> T["VmBackend"]
  subgraph LX["Linux · KVM"]
    Q["QEMU"]
    CH["Cloud Hypervisor"]
    FC["Firecracker"]
    FV["FluxVM hypervisor"]
  end
  subgraph MAC["Apple silicon"]
    VZ["vz runner<br/>Virtualization.framework"]
  end
  T --> Q & CH & FC & FV
  T --> VZ
  M -->|"Linux"| NET["TC/eBPF policy on the<br/>VM's host interface"]
  M -->|"vsock"| GA["guest agent<br/>inside the VM"]
```

More: [architecture](docs/architecture.md) · [network fabric](docs/network-fabric.md).

## Maturity

We only claim what has been run, and each guide says what was verified on real hardware and what has unit tests only.

### Linux: single-node test, December 2026

One host (k3s, Ubuntu 26.04, KVM), **QEMU backend only**. It is not a production or multi-node certification.

| Status | What |
|---|---|
| **Works** | Create, start, stop, pause, resume · CPU hot-add · snapshot and restore, including after a hot-add · daemon upgrade with VMs left running |
| **Experimental** | `aarch64` packaging |
| **Not yet covered** | The Cloud Hypervisor, Firecracker, FluxVM hypervisor and `vz` backends · live migration · multi-node and HA · S3 backups and changed-block tracking · fleet operations · image store · model serving · guest-agent filesystem freeze · packet capture download · SSH or RDP exposure · user roles and SSO · GPU · DR · live fork |

"Not yet covered" means this test did not exercise it; other evidence is listed below.

<a id="known-issues"></a>

**Know before you start**

- The default `fluxctl run` VM uses user-mode NAT: network policy, rate limits and flow records are **not enforced** for it (the daemon logs a warning).
- Agent sandboxes and Firecracker need a guest kernel that a default install does not download: `sudo fluxctl kernel fetch`. Not yet run on a host with a real Firecracker VM.
- Power actions can take tens of seconds; the cause is not yet measured on a host.

All open and recently fixed issues, with what has and has not been re-tested: [known issues](docs/proof-and-status.md#known-issues-on-linux).

### Overall status

| Status | Areas |
|---|---|
| **GA** | Network Fabric (TC/eBPF, the default dataplane) · Secure Containers (containerd runtime-v2; not a Kata-equivalence claim) |
| **In the source tree, build from source** | MCP server, agent sessions, `host_gpu` inference, sandbox GPUs (Linux VFIO), VM fork, VM import, quiesced backups, Studio, fleet console |
| **Built, not yet run on real hosts** | [FluxMesh](docs/fluxmesh.md) (overlay, DNS, relay, enrollment, public edge) |
| **Not by design** | KubeVirt compatibility |

- **Linux:** the Kubernetes operator passed 9/9 checks on a real k3s cluster; fleet placement ran across two physical hosts; native KVM boots, pauses and snapshots 2, 4 and 8 vCPU guests. [Proof and status](docs/proof-and-status.md)
- **Mac:** `scripts/macos-live-test.sh` passed 54 of 54 checks on an Apple M6 (macOS 27.3, 2026-12-02). Not verified: multi-Mac clusters, Thunderbolt RDMA and more. [The full record](docs/macos.md#what-is-verified)
- **Boundaries:** multi-tenant controls are opt-in, not a public-cloud boundary, and boot numbers are a method, not a sizing SLA.

## Documentation

| Topic | Pages |
|---|---|
| Start | [Install](docs/install.md) · [Getting started](docs/getting-started.md) · Tutorials: [Linux](docs/tutorials/linux/README.md), [Mac](docs/tutorials/mac/README.md) |
| Use | [Common tasks and upgrading](docs/common-tasks.md) · [Operations](docs/operations.md) · [Troubleshooting](docs/troubleshooting.md) · [Cluster guide](docs/cluster-guide.md) |
| Reference | [All areas](docs/index.md) · [REST API](docs/api.md) · [Production checklist](docs/PRODUCTION.md) · [Features](FEATURES.md) |
| <a id="faq"></a><a id="ecosystem"></a><a id="who-does-what-users"></a><a id="using-fluxvm-through-ragnarok"></a>Project | [FAQ](docs/faq.md) · [Ecosystem](docs/ecosystem.md) · [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Client overview (PDF)](docs/FluxVM-Client-Overview.pdf) |

<a id="license"></a>

## Licence

**Free** on up to 3 nodes for your own use, production included.\
**Free to evaluate** for 60 days on any number of nodes (not for production).\
**Anything else** needs a paid order: [pricing](https://zyvor.dev/pricing) · sales@zyvor.dev

Source-available under the [Zyvor Production Licence v2.0](LICENSE) with the
[Free Use Addendum](FREE-USE-ADDENDUM.md). Those files are the terms; this is a summary.
Earlier releases keep the licence they shipped with.

[FluxVM for Mac](https://zyvorai.github.io/zyvor-fluxvm/fluxvm-for-mac/) is a separate, proprietary app with its own paid licence and a 30-day trial; no data is lost when the trial ends.

<a href="https://www.nvidia.com/en-us/startups/"><img src="https://raw.githubusercontent.com/zyvorai/.github/f6458e5588d4b470199fd32dc8a45fe785273d02/profile/assets/nvidia-inception.svg" width="180" alt="NVIDIA Inception Program"></a>

Zyvor AI Labs is a member of [NVIDIA Inception](https://www.nvidia.com/en-us/startups/).
