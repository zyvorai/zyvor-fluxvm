# FluxVM on Linux: a hands-on tutorial

FluxVM runs virtual machines on a host you control. One program, `fluxctl`, is both the command line and the daemon
(`fluxctl serve`). This series takes a Linux host from nothing to a running VM, then through disks, snapshots, networking,
the REST API, a small fleet and AI agents.

## Chapters

| # | Chapter | You will |
|---|---------|----------|
| 01 | [Install](01-install.md) | install the pre-release or build from source, and check the host |
| 02 | [Your first VM](02-first-vm.md) | write a JSON spec, create the VM, log in |
| 03 | [Lifecycle and labels](03-lifecycle-and-labels.md) | stop, start, pause, label, protect, expire and tidy up |
| 04 | [Guest access](04-guest-access.md) | SSH, serial console, port forwards, shared folders, the guest agent |
| 05 | [Images, catalog and warm pools](05-images-catalog-pools.md) | name and sign images, keep VMs pre-booted |
| 06 | [Disks](06-disks.md) | add, grow, throttle and remove disks |
| 07 | [Snapshots, backups and clones](07-snapshots-backup-clone.md) | roll back, back up, restore, clone, hibernate |
| 08 | [Backends](08-backends.md) | QEMU, Cloud Hypervisor, Firecracker (with jailer), flux-vm |
| 09 | [Networking and policy](09-networking-and-policy.md) | network modes, security groups, policy simulation |
| 10 | [Daemon, REST API and Studio](10-daemon-api-studio.md) | run `serve`, add tokens, use remote contexts and the web UI |
| 11 | [Observability](11-observability.md) | logs, events, audit, live usage, flows |
| 12 | [Fleet and cluster](12-fleet-and-cluster.md) | manage VMs through a central registry |
| 13 | [AI agents](13-ai-agents.md) | MCP and sandboxes |
| 14 | [Troubleshooting and cleanup](14-troubleshooting-cleanup.md) | common errors, support bundle, uninstall |
| 15 | [Fork in practice](15-fork-in-practice.md) | fork a running VM, pick an identity mode, check for leftovers |

Do chapter 02 first; chapters 03 to 07 build on its VM. After that, read in any order (11 needs the daemon from 10).

## What you need

- A Linux host, x86_64 or aarch64, with glibc 2.35 or newer (Ubuntu 22.04+, Debian 12+, Fedora, RHEL family 10).
  RHEL, Rocky and Alma 9 are not supported by the prebuilt package.
- Hardware virtualization: `/dev/kvm` exists and your user can open it (usually: be in the `kvm` group).
- QEMU, `qemu-img` and `cloud-localds`.
- A few GiB of free disk, OpenSSH, `curl` and `python3` (used in some examples to edit and read JSON).

## How these chapters were checked

Commands and output were captured on Ubuntu 26.04.1 (kernel 7.0, QEMU 10.2.1) with a build of `main` at `6bf23dfa`,
just before the 0.4.26-rc.2 version bump, so it reports `fluxctl 0.4.21`. Everything ran **as an ordinary user, without
sudo**, on a slow single hard disk. IDs, times and sizes will differ for you. Output is trimmed, home directories are
shown as `/home/you`, and user names as `you`.

Steps marked **Not run while writing this** were checked against `--help` output or the source only. Treat them with a
little more care.

## More reference

[Getting started](../../getting-started.md), [Install](../../install.md), [Operations](../../operations.md),
[REST API](../../api.md), [Troubleshooting](../../troubleshooting.md), [Changelog](https://github.com/zyvorai/zyvor-fluxvm/blob/main/CHANGELOG.md).
Deeper series: [MicroVMs on Kubernetes](../microvm/README.md), [Network policy](../network-policy/README.md),
[Production readiness](../production/README.md), [Service Fabric](../service-fabric/README.md).
