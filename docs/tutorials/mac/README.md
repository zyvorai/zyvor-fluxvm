# FluxVM on a Mac: a hands-on tutorial

This series takes you from an empty checkout to disposable Linux VMs, snapshots and forks, stacks, a simulated fleet,
the web UI and AI-agent sandboxes, all on one Apple silicon Mac. Each chapter has a goal, commands you can copy, real
output, and a list of what can go wrong.

In a hurry? The [Mac quickstart](../../mac-quickstart.md) is one page.

## Before you start

| | |
|---|---|
| Mac | Apple silicon (Intel Macs are not supported) |
| macOS | 14 or newer. Building the `vz` runner needs the macOS 27 SDK (Xcode 27) |
| Tools | Xcode or its command line tools, [Homebrew](https://brew.sh), current stable Rust, `git` |
| Disk | Keep a few tens of GB free. Each image is a few GB; macOS guests need 55 GB or more |
| Memory | On a 16 GB Mac, plan for one or two small VMs at a time |
| Screen | Cold boots work with the screen locked. **Restoring saved memory needs an unlocked login session** |

## The path

| Chapter | You will |
|---|---|
| [01 Install](01-install.md) | see what is published, build from source, check the signed runner, start the daemon |
| [02 Your first VM](02-first-vm.md) | use `fluxctl run`, keep a VM, create one from a JSON spec |
| [03 Lifecycle](03-lifecycle.md) | stop, start, pause, label, watch events, add disks, protect and clean up |
| [04 Guest access and shared folders](04-guest-access-and-sharing.md) | SSH, shared folders, the guest agent, copying files |
| [05 Networking](05-networking.md) | port forwards, the userspace gateway, offline guests |
| [06 Snapshots, clone, branch and fork](06-snapshots-clone-fork.md) | save a running VM, roll it back, make copies of it |
| [07 Suspend and restore](07-suspend-and-restore.md) | what "suspend" means here, and the locked-screen rule |
| [08 Linux distros and images](08-linux-images.md) | built-in images, the cache, VM environments |
| [09 macOS guests](09-macos-guests.md) | the macOS guest workflow (mostly not run, see the chapter) |
| [10 Stacks and containers](10-stacks-and-containers.md) | `fluxvm.toml`, Compose import, container sandboxes, the Docker engine |
| [11 `fluxctl mac` features](11-fluxctl-mac.md) | volumes, backups, schedules, supervise, the Mac as a host |
| [12 Kubernetes (k3s)](12-kubernetes.md) | `fluxctl kube` |
| [13 A Mac fleet](13-mac-fleet.md) | `central`, simulated Macs, `mac-fleet` over SSH |
| [14 Studio](14-studio.md) | the web UI |
| [15 AI agents](15-ai-agents.md) | MCP, sandboxes, speculate, agent sessions with rewind and fork |
| [16 Doctor and troubleshooting](16-troubleshooting.md) | find out what is wrong |
| [17 Cleanup](17-cleanup.md) | remove what you made |

Chapters 01 to 03 are the base; after those, read in any order.

## How this was checked

The commands were run on an Apple M6 Mac mini (16 GB) with macOS 27.3, using debug builds of commit `6bf23dfa`
(it differs from the commit this series was written against only by version numbers and CI files). Those binaries report
version `0.4.21`; yours will print whatever your checkout says. Runs used a private daemon with its own state directory
and port, so many commands were run with `--server` or a config file; the tutorial shows them without those, against the
default daemon.

- Output is trimmed. Paths, user names and IDs are replaced with placeholders such as `/Users/you` and `<id>`.
- Anything marked **Not run while writing this** was checked against `--help`, source or the linked docs only.
- Times come from one debug build on one Mac. Treat them as an example, not a promise.

For deeper reference, see the [Mac guide](../../macos.md), the [docs index](../../index.md) and the
[API reference](../../api.md). Linux users want the [Linux tutorial](../linux/README.md).
