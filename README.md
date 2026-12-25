<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/social/fluxvm-banner-dark.png">
  <img src="docs/social/fluxvm-banner-light.png" width="840" alt="FluxVM: real VMs with a real API, on Linux and on Apple silicon Macs.">
</picture>

[![CI](https://github.com/zyvorai/zyvor-fluxvm/actions/workflows/ci.yml/badge.svg)](https://github.com/zyvorai/zyvor-fluxvm/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/zyvorai/zyvor-fluxvm?label=release&color=0071e3)](https://github.com/zyvorai/zyvor-fluxvm/releases)
[![License: Zyvor Production Licence v2.0](https://img.shields.io/badge/license-Zyvor_Production_Licence_v2.0-0071e3)](LICENSE)

<a href="#quickstart">Quickstart</a> &nbsp;·&nbsp; <a href="#quickstart-on-a-mac">Mac</a> &nbsp;·&nbsp; [Documentation](docs/index.md) &nbsp;·&nbsp; [REST API](docs/api.md) &nbsp;·&nbsp; [Maturity](#maturity)

</div>

> **Install status:** Linux has prebuilt [releases](https://github.com/zyvorai/zyvor-fluxvm/releases) (`x86_64`; `aarch64` is experimental); the newest is [v0.4.36](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/v0.4.36), installed by the [Linux quickstart](#quickstart). [FluxVM for Mac](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/mac-v0.1.1) is a separate menu-bar app. There is no prebuilt macOS engine package or Homebrew formula: on a Mac, **build from source**: [Mac quickstart](docs/mac-quickstart.md). **`fluxctl user` and `fluxctl token` need FluxVM 0.4.36 or newer**: [which version has what](docs/install.md#which-version-has-what).

> **This README describes `main`, which is ahead of the newest release.** Anything listed under *Unreleased* in the [CHANGELOG](CHANGELOG.md) (for example health checks, named volumes and published ports for native Linux containers) is not in 0.4.36: build from source to get it.

<a id="requirements"></a>

| | Linux | Mac |
|---|---|---|
| Hardware | x86_64 with KVM (`/dev/kvm`) | Apple silicon |
| OS | Debian or Ubuntu for the commands below | macOS 14 or newer to run the engine from source; building the `vz` runner needs the macOS 27 SDK (Xcode 27); the separate [FluxVM for Mac](#fluxvm-for-mac) app needs macOS 27 |
| Privileges | `sudo` | an unlocked login session for snapshot restores and warm starts |
| Toolchain | current stable Rust ([rustup](https://rustup.rs)), `git` | Xcode or its command line tools ([verified with Xcode 27](docs/macos.md#what-is-verified)), [Homebrew](https://brew.sh), current stable Rust, `git` |
| Network | GitHub, crates.io, distribution mirrors | GitHub, crates.io, Homebrew, image mirrors |

Both need a [GuestKit](https://github.com/zyvorai/zyvor-guestkit) checkout next to this repository, in a directory named `guestkit`, at the tag in `packaging/guestkit.ref`.

<a id="quick-start"></a>

> **Licence: an Order comes first.** FluxVM is source-available under the [Zyvor Production Licence v2.0](LICENSE).
> Under the [Free Use Addendum](FREE-USE-ADDENDUM.md), you may evaluate for 60 days on any number of nodes
> (no production use) and use up to 3 nodes, production included, without an Order; beyond that, subject to its
> terms (section 2), a paid Order is required. See [NOTICE](NOTICE).

<a id="quick-start"></a>

## Quickstart

This is the Linux path, using the released installer. [Mac steps are below](#quickstart-on-a-mac). Options, requirements and troubleshooting: [docs/install.md](docs/install.md).

> **Licence: an Order comes first.** FluxVM is source-available under the [Zyvor Production Licence v2.0](LICENSE).
> Under the [Free Use Addendum](FREE-USE-ADDENDUM.md), you may evaluate for 60 days on any number of nodes
> (no production use) and use up to 3 nodes, production included, without an Order; beyond that, subject to its
> terms (section 2), a paid Order is required. See [NOTICE](NOTICE).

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

<a id="architecture-at-a-glance"></a><a id="feature-highlights"></a><a id="what-fluxvm-is"></a>

## What you get

| Feature | What it does |
|---|---|
| **One API, several backends** | On Linux: QEMU, Cloud Hypervisor, Firecracker and the in-tree FluxVM hypervisor (`"backend":"auto"` picks one). On Apple silicon: `vz`, on Apple's Virtualization.framework. |
| **A VM is a JSON spec** | Create it, run commands in it, snapshot it, delete it, or give it a `ttl_seconds`. |
| **Guest commands over vsock** | Through the FluxVM guest agent, with no SSH. On a Mac, a guest without the agent is reached over SSH. |
| **Sandboxes for agents and CI** | Egress rules, file change-sets, VM fork, agent sessions and an MCP server. [MCP](docs/mcp.md) · [Agent sessions](docs/agent-platform/README.md) |
| **Kubernetes** | A `DisposableVm` CRD with a node-local operator, Secure Containers (a guest kernel per Pod), and a k3s cluster in a VM on a Mac. [Operator](docs/kubernetes-operator.md) |
| **Networking** | On Linux, a TC/eBPF dataplane on each VM's host interface is the default; nftables is an explicit compatibility mode. [eBPF](docs/ebpf.md) |
| **Studio and SDKs** | FluxVM Studio, a web UI at `/console/`; SDKs for [Python](python/README.md), [Go](go/README.md) and [TypeScript](typescript/README.md). |

## How it works

<img src="docs/ux/readme-how-it-works.jpg" alt="A JSON spec goes to fluxctl serve, which supervises the Linux VMMs, talks to the guest agent over vsock and applies network policy with TC and eBPF." width="100%">

The diagram shows the Linux path. More: [architecture](docs/architecture.md).

<a id="maturity-whats-real-today"></a>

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

### Known issues

| Issue | State |
|---|---|
| Agent sandboxes and Firecracker fail on a default install: no guest kernel is present | Open on a default install by design: nothing is downloaded without you asking. Since 0.4.36, `sudo fluxctl kernel fetch` installs a pinned, SHA-256-verified kernel, `fluxctl doctor` warns when it is missing, and a create without one says so ([docs](docs/operations.md)). Verified so far: unit tests and the checksum logic only. **Not yet run on a host with a real Firecracker VM.** `scripts/live-test-linux-backends.sh` (qemu, Cloud Hypervisor, Firecracker: start, stop, pause, snapshot, restore) is added but **not yet run on a host** |
| A create slower than the client's timeout was cancelled and rolled back | Fixed on `main` by [#1082](https://github.com/zyvorai/zyvor-fluxvm/pull/1082), after 0.4.32; not yet re-tested on a host |
| Power actions can take tens of seconds | Partly mitigated, cause not yet measured on a host. Stopping a **paused** QEMU VM always waited the full 10 s for a guest that cannot answer; fixed on `main` (unit-tested with fakes). Every stop now logs `vm stop timing` (lock wait, ask, grace wait, kill, teardown) and counts `fluxvm_vm_stop_*`, so the remaining delay can be attributed after a deploy; no host re-test yet |
| Memory use is under-reported after a restore | Cause found in code and fixed on `main` by [#1084](https://github.com/zyvorai/zyvor-fluxvm/pull/1084) (0.4.33): the VMM was moved into its cgroup after it had loaded the saved memory, and `/stats` reads that cgroup. The VMM now starts inside it (unit and cgroup tests prove the join before exec); **not yet re-tested on a host**, and a VM started before the fix needs one stop and start. Each start now logs the cgroup's memory (`vm start timing`) |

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

<a id="common-tasks"></a><a id="upgrading"></a><a id="coming-from-lima-or-docker"></a><a id="kubernetes-crdoperator"></a><a id="your-own-mac-cloud"></a><a id="use-cases"></a>

## Documentation

| Topic | Pages |
|---|---|
| Start | [Install](docs/install.md) · [Getting started](docs/getting-started.md) · Tutorials: [Linux](docs/tutorials/linux/README.md), [Mac](docs/tutorials/mac/README.md) |
| Use | [Common tasks and upgrading](docs/common-tasks.md) · [Operations](docs/operations.md) · [Troubleshooting](docs/troubleshooting.md) · [Cluster guide](docs/cluster-guide.md) |
| Reference | [All areas](docs/index.md) · [REST API](docs/api.md) · [Production checklist](docs/PRODUCTION.md) · [Features](FEATURES.md) |
| <a id="faq"></a><a id="ecosystem"></a><a id="who-does-what-users"></a><a id="using-fluxvm-through-ragnarok"></a>Project | [FAQ](docs/faq.md) · [Ecosystem](docs/ecosystem.md) · [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Client overview (PDF)](docs/FluxVM-Client-Overview.pdf) |

<a id="license"></a>

## License and support

**Free, with no order** ([FluxVM Free Use Addendum](FREE-USE-ADDENDUM.md)): evaluate on any number of nodes for 60 days (no production use), or run up to 3 nodes, production included. This applies where other text here says a paid order is needed.

FluxVM is **source-available** under the [Zyvor Production Licence v2.0](LICENSE) (SPDX `LicenseRef-Zyvor-Production-2.0`) — see [NOTICE](NOTICE). Copyright 2026 Zyvor AI Labs. Under the [Free Use Addendum](FREE-USE-ADDENDUM.md), evaluation is free for 60 days on any number of nodes (no production use), and use on up to 3 nodes for your own internal operations, production included, is free; beyond that a paid Order is needed. Contact: [sales@zyvor.dev](mailto:sales@zyvor.dev) · [zyvor.dev/buy](https://zyvor.dev/buy).

**Zyvor Enterprise** adds what production teams ask for: supported releases, deployment and upgrade guidance, priority incident triage, a named technical contact and 24x7 critical intake. Plans and terms: [docs/SUBSCRIPTION-MODEL.md](https://github.com/zyvorai/zyvor-fluxvm/blob/main/docs/internal/SUBSCRIPTION-MODEL.md) · [Pricing](https://zyvor.dev/pricing?utm_source=github&utm_medium=fluxvm&utm_campaign=readme_license).

If FluxVM helps you, you can donate any amount you like: <https://rzp.io/rzp/utwdYh3> (Razorpay: UPI, cards and netbanking; international cards work too). A donation is voluntary and supports development and maintenance. It is not a purchase: it buys no support, SLA, features, priority or license, and it is not tax-deductible (Zyvor AI Labs Private Limited is a company, not a charity). Zyvor Enterprise (supported releases, SLAs, a named contact and enterprise features) is separate: [sales@zyvor.dev](mailto:sales@zyvor.dev).

### FluxVM for Mac

[FluxVM for Mac](https://zyvorai.github.io/zyvor-fluxvm/fluxvm-for-mac/) (release [`mac-v0.1.1`](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/mac-v0.1.1), `FluxVM-Mac-0.1.1.dmg`) is a separate, notarized menu-bar app that bundles the FluxVM engine **0.4.21**, older than the engine you build from this repository (0.4.36 and `main`). **The app is proprietary; its source is not public.** It starts with a 30-day trial. No data is lost when it ends; a commercial license is required beyond the free grants of the [Free Use Addendum](FREE-USE-ADDENDUM.md) to keep using it. After the trial the price is INR 2,999 per Mac per year incl. 18% GST in India (about US$30 excl. tax outside India) for an individual, or INR 2,549 per Mac per year (about US$26 excl. tax) for teams of 5 or more Macs (minimum 5 Macs, INR 12,745 or about US$129, by invoice). Prices: INR incl. 18% GST in India; US dollars excl. tax elsewhere (VAT, GST or sales tax added where applicable). Pay online by UPI, card or netbanking; international cards work (charged in rupees). Orders of USD 5,000 or more and quotes are invoiced in USD through Skydo. Custom pricing: contact sales@zyvor.dev. [Buy FluxVM for Mac](https://zyvor.dev/buy#fluxvm-mac) or request a trial key at [sales@zyvor.dev](mailto:sales@zyvor.dev). The engine and CLI in this repository are unaffected: they stay under the Zyvor Production Licence v2.0, and the Linux install is unchanged.

<a href="https://www.nvidia.com/en-us/startups/"><img src="https://raw.githubusercontent.com/zyvorai/.github/f6458e5588d4b470199fd32dc8a45fe785273d02/profile/assets/nvidia-inception.svg" width="180" alt="NVIDIA Inception Program"></a>

Zyvor AI Labs is a member of [NVIDIA Inception](https://www.nvidia.com/en-us/startups/).
