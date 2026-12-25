<div align="center">

# FluxVM

[![CI](https://img.shields.io/github/actions/workflow/status/zyvorai/zyvor-fluxvm/ci.yml?branch=main&style=flat-square&labelColor=1d1d1f&label=CI)](https://github.com/zyvorai/zyvor-fluxvm/actions/workflows/ci.yml)
[![License: Zyvor Production Licence v2.0](https://img.shields.io/github/license/zyvorai/zyvor-fluxvm?style=flat-square&color=0071e3&labelColor=1d1d1f)](LICENSE)

<img src="docs/social/fluxvm-social-preview.png" alt="FluxVM: Real VMs. Real API. One control plane for Linux and Apple silicon Macs: QEMU, Cloud Hypervisor, Firecracker, the FluxVM hypervisor and Virtualization.framework." width="100%">

**Real VMs with a real API, on Linux and on Apple silicon Macs.**

[What it is](#what-fluxvm-is) · [Requirements](#requirements) · [Linux](#quickstart) · [Mac](#quickstart-on-a-mac) · [Common tasks](#common-tasks) · [Upgrading](#upgrading) · [Docs](#documentation-map) · [Maturity](#maturity-whats-real-today) · [License](#license-and-support)

</div>

> **Install status:** Linux has prebuilt [releases](https://github.com/zyvorai/zyvor-fluxvm/releases) (`x86_64`; `aarch64` is experimental); the newest is [v0.4.36](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/v0.4.36), installed by the [Linux quickstart](#quickstart). [FluxVM for Mac](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/mac-v0.1.1) is a separate menu-bar app. There is no prebuilt macOS engine package or Homebrew formula: on a Mac, **build from source**: [Mac quickstart](docs/mac-quickstart.md). **`fluxctl user` and `fluxctl token` need FluxVM 0.4.36 or newer**: [which version has what](docs/install.md#which-version-has-what).

> **This README describes `main`, which is ahead of the newest release.** Anything listed under *Unreleased* in the [CHANGELOG](CHANGELOG.md) (for example health checks, named volumes and published ports for native Linux containers) is not in 0.4.36: build from source to get it.

> **New here?** On an Apple silicon Mac, start with the [Mac quickstart](docs/mac-quickstart.md). Step-by-step tutorials: [Linux](docs/tutorials/linux/README.md) · [Mac](docs/tutorials/mac/README.md).

## What FluxVM is

FluxVM is a VM control plane written in Rust. One daemon (`fluxctl serve`), one REST API and one CLI (`fluxctl`) drive:

| Host | Backends |
|---|---|
| Linux (KVM) | QEMU, Cloud Hypervisor, Firecracker and the in-tree FluxVM hypervisor; `"backend":"auto"` picks one |
| Apple silicon Mac | `vz`, on Apple's Virtualization.framework: Linux and macOS guests |

- **A VM is a JSON spec.** Create it, run commands in it, snapshot it, delete it, or give it a `ttl_seconds`.
- **Guest commands go over vsock** through the FluxVM guest agent, with no SSH. On a Mac, a guest without the agent, such as a stock cloud image, is reached over SSH.
- **For AI agents and CI:** disposable sandboxes with egress rules, file change-sets, VM fork, agent sessions and an MCP server.
- **For Kubernetes:** a `DisposableVm` CRD with a node-local operator, Secure Containers (a guest kernel per Pod), and a k3s cluster in a VM on a Mac.
- **Networking:** on Linux, a TC/eBPF dataplane on each VM's host interface is the default; nftables is an explicit compatibility mode.
- **FluxVM Studio**, a web UI built into the binaries, at `/console/`. SDKs for [Python](python/README.md), [Go](go/README.md) and [TypeScript](typescript/README.md).

<a id="architecture-at-a-glance"></a><a id="feature-highlights"></a>
How it fits together: [architecture](docs/architecture.md). Every area with its docs: [feature highlights](docs/index.md#feature-highlights).

## Requirements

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
> Subject to its terms (section 2), a paid Order is required before the first local copy, build, installation, execution,
> modification or deployment, including for learning, development and evaluation. A 30-day trial is available on request from
> sales@zyvor.dev (a paid evaluation Order at no charge). See [NOTICE](NOTICE).

## Quickstart

This is the Linux path, using the released installer. [Mac steps are below](#quickstart-on-a-mac). Options, requirements and troubleshooting: [docs/install.md](docs/install.md).

### Install the release

```bash
sudo apt-get update
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | sudo bash -s -- --service --yes --version 0.4.36
sudo fluxctl --config /etc/fluxvm.toml doctor      # prints a fix for each problem
curl -s http://127.0.0.1:7788/readyz               # {"ok":true,...} when ready
```

Run as root with `--service`, the installer also installs QEMU and the other VM prerequisites, copies the eBPF objects, starts the daemon and fetches a Debian 13 base image into `/var/lib/fluxvm/images`. The script comes from `main` and can be newer than the release it installs; read it first if you prefer. `https://zyvorai.github.io/zyvor-fluxvm/install.sh` serves it too.

Then run a throwaway VM (on x86_64):

```bash
sudo env HOME=$HOME fluxctl --config /etc/fluxvm.toml run /var/lib/fluxvm/images/debian-13-genericcloud-amd64.qcow2 \
  --name first -l guide -- uname -a
```

For Firecracker and agent sandboxes only, fetch the guest kernel (pinned and SHA-256-verified), then restart the daemon:

```bash
sudo fluxctl kernel fetch
sudo systemctl restart fluxvm
```

To check where a downloaded release tarball was built, see [build provenance](docs/install.md#security-notes).

### Build from source

For `main` or other unreleased work.

```bash
git clone https://github.com/zyvorai/zyvor-fluxvm.git
git clone https://github.com/zyvorai/zyvor-guestkit.git guestkit     # the directory name matters
git -C guestkit checkout "$(cat zyvor-fluxvm/packaging/guestkit.ref)"
cd zyvor-fluxvm

./scripts/install-deps.sh                  # Debian/Ubuntu: build packages and Rust (uses sudo)
. "$HOME/.cargo/env"
sudo ./scripts/bootstrap-host.sh vmbr0     # QEMU, cloud-init tools, Cloud Hypervisor, Firecracker, a bridge named vmbr0
cargo build --release
./scripts/build-ebpf.sh                    # eBPF objects, required by the default dataplane
sudo install -m 0755 target/release/fluxctl target/release/fluxvm-hypervisor /usr/local/bin/
sudo mkdir -p /usr/lib/fluxvm/bpf && sudo cp dist/bpf/*.o /usr/lib/fluxvm/bpf/
sudo install -m 0644 config.example.toml /etc/fluxvm.toml     # only if you have none
sudo ./scripts/preflight.sh                # run after fluxctl is installed
```

To run the daemon as a service (the REST API, Studio, Kairon):

```bash
sudo install -m 0644 packaging/systemd/fluxvm.service /etc/systemd/system/
sudo systemctl daemon-reload && sudo systemctl enable --now fluxvm
curl -i http://127.0.0.1:7788/readyz                          # 200 when ready
```

### First VM from a source build

You supply the base image. This uses an Ubuntu 24.04 cloud image and your SSH key:

```bash
sudo curl -fL -o /var/lib/fluxvm/images/ubuntu.qcow2 https://cloud-images.ubuntu.com/noble/current/noble-server-cloudimg-amd64.img
test -f ~/.ssh/id_ed25519 || ssh-keygen -t ed25519 -N '' -f ~/.ssh/id_ed25519
jq --arg key "$(cat ~/.ssh/id_ed25519.pub)" \
  '.cloud_init.ssh_authorized_keys=[$key] | .network.forwards[0].host_addr="127.0.0.1" | .egress={"mode":"open"}' \
  examples/qemu.json > my-vm.json
sudo install -m 0644 my-vm.json /var/lib/fluxvm/my-vm.json   # the AppArmor profile does not let root read specs under /home
sudo fluxctl --config /etc/fluxvm.toml create --spec /var/lib/fluxvm/my-vm.json
sudo fluxctl --config /etc/fluxvm.toml list
ssh -p 2222 zyvor@127.0.0.1                # once the guest has booted and cloud-init has run
sudo fluxctl --config /etc/fluxvm.toml delete <id>
```

The example uses user-mode networking with SSH forwarded to port 2222, and `ttl_seconds` is 900, so the VM is meant to be thrown away.

> **A user-mode guest has no network unless you give it an egress policy.** The default is `loopback`: where the egress filter is attached (it needs `bpftool` and the eBPF objects), only loopback traffic leaves the VM's QEMU process, so the guest cannot reach the internet and a port forward answers only from this host. The command above sets `open` for this one VM so cloud-init can install packages. Leave `.egress` out to keep the default, or use an [allow list](docs/qemu-egress.md).

Day-2 verbs, network modes and remote daemons: [Getting started](docs/getting-started.md).

### Uninstall

Delete your VMs first. For a release install:

```bash
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | sudo bash -s -- --uninstall    # VM images and state are kept
```

For a source build, from the repository directory:

```bash
sudo systemctl disable --now fluxvm 2>/dev/null || true     # only if you installed the service
sudo rm -f /etc/systemd/system/fluxvm.service /usr/local/bin/fluxctl /usr/local/bin/fluxvm-hypervisor
sudo rm -rf /usr/lib/fluxvm
sudo systemctl daemon-reload
sudo ip link delete vmbr0                                   # only if bootstrap-host.sh created it
sudo rm -rf /etc/fluxvm.toml /var/lib/fluxvm /run/fluxvm    # removes configuration, images and VM state
```

`bootstrap-host.sh` also installed distribution packages, `cloud-hypervisor`, `ch-remote`, `firecracker` and `jailer` in `/usr/local/bin`, firmware in `/usr/local/share/fluxvm`, and, where AppArmor is present, `/etc/apparmor.d/fluxvm`. Remove those only if nothing else uses them.

### Linux limits

- `fluxctl exec` and `ping` need the FluxVM guest agent inside the guest, which a stock cloud image does not have. Use an agent-ready image (Debian 12/13, Ubuntu 24.04/26.04, Fedora 45; build one, or pull a published one, which needs registry authentication: [docs/guest-images.md](docs/guest-images.md)), or use SSH as above.
- On Ubuntu the enforced `fluxctl` AppArmor profile stops root reading specs under `/home`: keep them in `/var/lib/fluxvm` or `/etc`. To confine the daemon itself too, install `deploy/apparmor/fluxvm` and the drop-in `packaging/systemd/fluxvm.service.d/apparmor.conf` (`AppArmorProfile=fluxvm`): [how](docs/install.md#apparmor).
- The release tarballs do not cover hosts older than glibc 2.35 (Rocky or Alma 9), and aarch64 packaging is marked experimental.
- Agent sandboxes and Firecracker need a guest kernel that a default install does not download: run `sudo fluxctl kernel fetch` once ([known issues](#known-issues)).

> **Licence: an Order comes first.** FluxVM is source-available under the [Zyvor Production Licence v2.0](LICENSE).
> Subject to its terms (section 2), a paid Order is required before the first local copy, build, installation, execution,
> modification or deployment, including for learning, development and evaluation. A 30-day trial is available on request from
> sales@zyvor.dev (a paid evaluation Order at no charge). See [NOTICE](NOTICE).

## Quickstart on a Mac

Apple silicon, macOS 14 or newer, the macOS 27 SDK (Xcode 27), [Homebrew](https://brew.sh) and [Rust](https://rustup.rs).
The [Mac quickstart](docs/mac-quickstart.md) walks through it from a new Mac, with fixes for common problems.

### Build and check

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

### First VM

```bash
fluxctl run                                  # a throwaway Debian 13 VM and a shell (downloads about 300 MB the first time)
fluxctl run ubuntu-24.04 -- 'uname -a'       # run one command in another image
mkdir -p ~/src && fluxctl run --keep --name dev -v ~/src:/mnt/src -p 8080:80   # keep it, share a folder, publish a port
fluxctl ssh dev                              # sign in to it again
fluxctl delete dev
```

No daemon is needed. It uses your `~/.ssh/id_ed25519.pub`, `id_ecdsa.pub` or `id_rsa.pub`, or creates
`~/.ssh/fluxvm_ed25519`.

### A Kubernetes cluster in one command

```bash
fluxctl quickstart --dry-run     # shows the steps and changes nothing
fluxctl quickstart               # checks this computer, starts the daemon, creates a cluster, says what to type next
```

### Daemon, API and Studio

```bash
fluxctl serve                                # API on 127.0.0.1:7788; runs until you stop it
fluxctl dashboard                            # in another terminal: opens FluxVM Studio
```

With no `[[auth.tokens]]` configured, a daemon on loopback needs no token; once you add tokens, Studio asks for one ([UI guide](docs/ui.md)); for signing in to Studio, API tokens and reaching it from other machines (ssh tunnel or published with a login), on Linux and macOS, see [Studio access](docs/studio-access.md) and, for publishing, [public access](docs/public-access.md). To start the daemon at login instead, run `fluxctl service install`, and keep this checkout where it is. More: [Mac guide](docs/macos.md).

### Uninstall

Delete your VMs first. `fluxctl agents` lists the FluxVM LaunchAgents; remove any you installed (`fluxctl docker agent uninstall`, `fluxctl kube agent uninstall` and so on). The state folder below is shared with any other FluxVM engine on this Mac, so keep it if you still use one.

```bash
fluxctl service uninstall                    # only if you installed the service
rm -rf ~/Library/Application\ Support/FluxVM ~/Library/Logs/fluxvm.log    # removes images and VM state
```

Then delete the two checkouts.

## Common tasks

### Drive VMs

```bash
sudo fluxctl create --spec examples/qemu.json     # boot a VM from a JSON spec (edit the image and key first)
fluxctl list                                      # every VM, every backend
fluxctl exec <id> -- hostname                     # run a command through the guest agent
fluxctl pause <id> && fluxctl resume <id>
fluxctl delete <id>                               # or set ttl_seconds and walk away
```

`fluxctl exec` prints JSON and **exits with the guest command's status**: 124 if it timed out, 128 plus the signal number if a signal killed it (255 with an older guest agent), 1 if it was not run. Against another host, `fluxctl context add lab --server http://HOST:7788 --token TOKEN`, then `fluxctl context use lab`; the core VM verbs go over REST ([API](docs/api.md)).

### Let a user-mode guest reach the network (Linux)

```bash
sudo fluxctl network egress-set <id> --mode allowlist --allow 0.0.0.0/0:tcp/443 --allow 0.0.0.0/0:udp/53
sudo fluxctl network egress-observed <id>         # what was refused
sudo fluxctl network egress-suggest <id> --apply  # allow it
```

Modes are `loopback` (default), `allowlist`, `audit` and `open`. Node-wide defaults and the config keys: [QEMU egress](docs/qemu-egress.md). Pass `--config` as you did for `create`.

<a id="coming-from-lima-or-docker"></a>

### Coming from Lima or Docker (Mac)

| I want to… | Run | More |
|---|---|---|
| get a throwaway Linux VM and a shell | `fluxctl run` | [Quick start](docs/macos.md#quick-start) |
| describe several VMs in one file | `fluxvm.toml`, then `fluxctl up` and `fluxctl down` | [Stacks](docs/macos-stacks.md) |
| use `docker build` and Compose | `fluxctl docker up --share ~/work`, then `eval "$(fluxctl docker env)"` | [Docker engine](docs/docker-engine.md) |
| run each container in its own VM | `fluxctl sandbox run alpine:3.22 --rm -- echo hi` | [Container sandboxes](docs/oci-sandboxes.md) |
| guard a VM against deletion, see disk use, clean up | `fluxctl protect dev`, `fluxctl df`, `fluxctl prune` (needs the daemon) | [Housekeeping](docs/housekeeping.md) |

- **There are two Docker sockets.** `fluxctl docker up` runs a real `dockerd` in one VM, so `build`, Compose, bind mounts, volumes and networks work. FluxVM's own `docker.sock` puts each container in its own VM and has no Compose, bind mounts, named volumes or user-defined networks ([what it supports](docs/docker-engine.md#what-the-built-in-dockersock-supports)).
- **Only folders you share exist in the guest.** For the Docker engine, shares are fixed when its VM is created.

### Kubernetes on a Mac

```sh
fluxctl kube up                 # create or start a k3s cluster in a VM and write a kubeconfig
fluxctl kube reach              # every way to reach it from the Mac, and the fix for a missing one
fluxctl kube explain            # why the cluster is unhealthy and the command to run (unit-tested only)
fluxctl kube doctor             # VPN, DNS, disk, clock and failing pods
fluxctl kube open mailpit       # open a published service, after `fluxctl kube add mailpit`
```

Apple silicon only. Restoring a sleeping cluster needs an unlocked screen, and pod routes (`kube route --install`) need `sudo`. Checkpoints and undo, `*.localhost` names, services such as `kube add postgres` and the opt-in network extras: [Kubernetes on a Mac](docs/kubernetes-on-mac.md). On Linux, see the [operator](docs/kubernetes-operator.md). A cluster of several VMs or several Macs: [Cluster guide](docs/cluster-guide.md).

<a id="kubernetes-crdoperator"></a>

### Sandboxes and AI agents

```bash
fluxctl mcp install claude-code --allow-write     # register `fluxctl mcp serve` with an MCP client
```

Read tools are served by default; `--allow-write` adds the ones that change things. [MCP](docs/mcp.md) · [agent sessions](docs/agent-platform/README.md) · [sandboxes and procbox](docs/agent-sandbox-gaps.md) · [Mac sandboxes](docs/macos-sandboxes.md) · [fork demo](examples/agent-sandbox-demo/README.md) · [host Metal/MLX inference](docs/host-inference.md). A skill folder for coding agents is in [skills/](skills/README.md).

<a id="your-own-mac-cloud"></a>

### Several Macs

`fluxvm-agent central` (built from source) places each `vz` request on the Mac that fits, with tenants, leases and a web console. It has been tested against simulated Macs, not a real multi-Mac fleet. [Cluster guide](docs/cluster-guide.md) (1, 4 and 10 Mac minis) · [Mac cloud](docs/mac-cloud.md) · [tenancy](docs/mac-cloud-tenancy.md) · [run it](docs/mac-cloud-operations.md) · [`fluxctl fleet`](docs/fluxctl-fleet.md).

## Upgrading

Behaviour that changed on `main` since 0.4.21. The [CHANGELOG](CHANGELOG.md) has the full list.

| Change | What to do |
|---|---|
| `fluxvm.service` now keeps `/run/fluxvm` across a restart, so running QEMU VMs stay controllable after a daemon upgrade | Install the new unit file and run `sudo systemctl daemon-reload` before the next restart; replacing only the binary is not enough ([CHANGELOG](CHANGELOG.md)) |
| `fluxctl exec`, `qga exec`, `qga powershell`, `qga firewall-open`/`firewall-close` and `fleet exec`/`run` exit with the guest command's status (they could exit 0 on failure) | Scripts under `set -e` that read `exit_code` from the JSON need `\|\| true` |
| The QEMU egress filter loads again on newer toolchains, so on hosts where it silently failed, user-mode guests are now limited to loopback | [Set a policy](docs/qemu-egress.md#after-an-upgrade) and restart VMs that were already running |
| LaunchAgents now carry the `--config`, `--state-dir`, `--server` and `--context` of the install command, and never a token | Run each agent's `install` again; put a token in a context first ([details](docs/apple-k3s.md#what-an-installed-agent-is-told)) |
| A Kali VM keeps its network after a stop and start; Kali VMs created earlier keep the old seed | Create them again, or enable `netplan-configure.service` in the guest ([how](docs/macos.md#how-it-works)) |
| Memory snapshots of Kali guests on a Mac could not be restored | Create Kali VMs made earlier again ([why](docs/macos.md#snapshots)) |
| Fixes to how a Mac sandbox is seeded and addressed | Recreate VMs made by earlier versions ([which guest the daemon talks to](docs/macos.md#which-guest-the-daemon-talks-to)) |

Coming from a version before 0.4.21 with mTLS: read the [upgrade notes](docs/auth-oidc-mtls.md#upgrading-to-0421). Configs that omit the dataplane mode: read the [eBPF upgrade guide](docs/primary-ebpf.md).

## Documentation map

<a id="use-cases"></a>

| Topic | Doc |
|---|---|
| Every feature area and document | [docs/index.md](docs/index.md) |
| Use cases | [docs/use-cases.md](docs/use-cases.md) |
| REST API, auth/RBAC, VM JSON contract | [docs/api.md](docs/api.md) |
| Day-2 operations and troubleshooting | [docs/operations.md](docs/operations.md) · [docs/troubleshooting.md](docs/troubleshooting.md) |
| Installer and packages | [docs/install.md](docs/install.md) · [docs/linux-package.md](docs/linux-package.md) |
| Ready-made VMs: `fluxctl templates run debian` | [docs/vm-templates.md](docs/vm-templates.md) |
| Mac: first Linux VM | [docs/mac-quickstart.md](docs/mac-quickstart.md) |
| macOS: `vz`, sandboxes, container sandboxes | [docs/macos.md](docs/macos.md) · [docs/macos-sandboxes.md](docs/macos-sandboxes.md) · [docs/oci-sandboxes.md](docs/oci-sandboxes.md) |
| Native KVM, no QEMU | [docs/native-kvm-no-qemu.md](docs/native-kvm-no-qemu.md) |
| Network Fabric, eBPF, Service Fabric | [docs/network-fabric.md](docs/network-fabric.md) · [docs/ebpf.md](docs/ebpf.md) · [docs/service-fabric.md](docs/service-fabric.md) |
| Secure Containers and MicroVM | [docs/secure-containers.md](docs/secure-containers.md) · [docs/microvm.md](docs/microvm.md) |
| Live migration | [docs/runtime-boundary.md](docs/runtime-boundary.md) · [docs/operations.md](docs/operations.md) |
| Host hardening | [docs/host-hardening.md](docs/host-hardening.md) · [AppArmor](deploy/apparmor/README.md) |
| Production checklist and DevOps gates | [docs/PRODUCTION.md](docs/PRODUCTION.md) · [docs/DEVOPS.md](docs/DEVOPS.md) |
| Overview, positioning, exhaustive feature list | [docs/PRODUCT_OVERVIEW.md](docs/PRODUCT_OVERVIEW.md) · [docs/POSITIONING.md](https://github.com/zyvorai/zyvor-fluxvm/blob/main/docs/internal/POSITIONING.md) · [FEATURES.md](FEATURES.md) · [client PDF](docs/FluxVM-Client-Overview.pdf) |
| <a id="faq"></a><a id="ecosystem"></a><a id="who-does-what-users"></a><a id="using-fluxvm-through-ragnarok"></a>FAQ and ecosystem (Fabric, Ragnarok, GuestKit, h2kvm, Kairon) | [docs/faq.md](docs/faq.md) · [docs/ecosystem.md](docs/ecosystem.md) |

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

## Contributing

Build and test commands and PR expectations: [CONTRIBUTING.md](CONTRIBUTING.md). Report vulnerabilities per [SECURITY.md](SECURITY.md). Changes: [CHANGELOG.md](CHANGELOG.md).

## License and support

**Free, with no order** ([FluxVM Free Use Addendum](FREE-USE-ADDENDUM.md)): evaluate on any number of nodes for 60 days (no production use), or run up to 3 nodes, production included. This applies where other text here says a paid order is needed.

FluxVM is **source-available** under the [Zyvor Production Licence v2.0](LICENSE) (SPDX `LicenseRef-Zyvor-Production-2.0`) — see [NOTICE](NOTICE). Copyright 2026 Zyvor AI Labs. A 30-day trial is available on request from sales@zyvor.dev (a paid evaluation Order at no charge); production and any other use needs a paid Order under the Zyvor Production Licence v2.0. Contact: [sales@zyvor.dev](mailto:sales@zyvor.dev) · [zyvor.dev/buy](https://zyvor.dev/buy).

**Zyvor Enterprise** adds what production teams ask for: supported releases, deployment and upgrade guidance, priority incident triage, a named technical contact and 24x7 critical intake. Plans and terms: [docs/SUBSCRIPTION-MODEL.md](https://github.com/zyvorai/zyvor-fluxvm/blob/main/docs/internal/SUBSCRIPTION-MODEL.md) · [Pricing](https://zyvor.dev/pricing?utm_source=github&utm_medium=fluxvm&utm_campaign=readme_license) · [Book a demo](https://zyvor.dev/schedule?utm_source=github&utm_medium=fluxvm&utm_campaign=readme_footer) · [30-day PoC](https://zyvor.dev/poc?utm_source=github&utm_medium=fluxvm&utm_campaign=readme_footer).

If FluxVM helps you, you can donate any amount you like: <https://rzp.io/rzp/utwdYh3> (Razorpay: UPI, cards and netbanking; international cards work too). A donation is voluntary and supports development and maintenance. It is not a purchase: it buys no support, SLA, features, priority or license, and it is not tax-deductible (Zyvor AI Labs Private Limited is a company, not a charity). Zyvor Enterprise (supported releases, SLAs, a named contact and enterprise features) is separate: [sales@zyvor.dev](mailto:sales@zyvor.dev).

### FluxVM for Mac

[FluxVM for Mac](https://zyvorai.github.io/zyvor-fluxvm/fluxvm-for-mac/) (release [`mac-v0.1.1`](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/mac-v0.1.1), `FluxVM-Mac-0.1.1.dmg`) is a separate, notarized menu-bar app that bundles the FluxVM engine **0.4.21**, older than the engine you build from this repository (0.4.36 and `main`). **The app is proprietary; its source is not public.** It starts with a 30-day trial. No data is lost when it ends; a commercial license is required to keep using it. After the trial the price is INR 2,999 per Mac per year incl. 18% GST in India (about US$30 excl. tax outside India) for an individual, or INR 2,549 per Mac per year (about US$26 excl. tax) for teams of 5 or more Macs (minimum 5 Macs, INR 12,745 or about US$129, by invoice). Prices: INR incl. 18% GST in India; US dollars excl. tax elsewhere (VAT, GST or sales tax added where applicable). Pay online by UPI, card or netbanking; international cards work (charged in rupees). Orders of USD 5,000 or more and quotes are invoiced in USD through Skydo. Custom pricing: contact sales@zyvor.dev. [Buy FluxVM for Mac](https://zyvor.dev/buy#fluxvm-mac) or request a trial key at [sales@zyvor.dev](mailto:sales@zyvor.dev). The engine and CLI in this repository are unaffected: they stay under the Zyvor Production Licence v2.0, and the Linux install is unchanged.

<a href="https://www.nvidia.com/en-us/startups/"><img src="https://raw.githubusercontent.com/zyvorai/.github/f6458e5588d4b470199fd32dc8a45fe785273d02/profile/assets/nvidia-inception.svg" width="180" alt="NVIDIA Inception Program"></a>

Zyvor AI Labs is a member of [NVIDIA Inception](https://www.nvidia.com/en-us/startups/).
