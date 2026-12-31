---
title: "Mac quickstart: your first Linux VM on Apple silicon"
description: From a new Apple silicon Mac to a shell in a Linux VM. Build FluxVM from source, check the Mac, run a VM, keep it, and remove everything again.
---

# Mac quickstart

From a new Apple silicon Mac to a shell in a Linux VM. There is no installer for the engine yet: you build it from
source, which takes a few copy-and-paste steps and no `sudo` for FluxVM itself.

> **Licence: an Order comes first.** FluxVM is source-available under the [Zyvor Production Licence v2.0](https://github.com/zyvorai/zyvor-fluxvm/blob/main/LICENSE).
> Under the [Free Use Addendum](https://github.com/zyvorai/zyvor-fluxvm/blob/main/FREE-USE-ADDENDUM.md), you
> may evaluate for 60 days on any number of nodes (no production use) and use up to 3 nodes, production
> included, without an Order; beyond that, subject to its terms (section 2), a paid Order is required. See [NOTICE](https://github.com/zyvorai/zyvor-fluxvm/blob/main/NOTICE).

## Which version you get

| How | What you get on a Mac |
|---|---|
| Build from source (this page) | the current `main`: `fluxctl --version` reports the workspace version, which can be ahead of the newest release |
| `brew install zyvorai/tap/fluxvm` | **fails**: the formula was withdrawn |
| [GitHub releases](https://github.com/zyvorai/zyvor-fluxvm/releases) `vX.Y.Z` | Linux packages only |
| [FluxVM for Mac](https://github.com/zyvorai/zyvor-fluxvm#fluxvm-for-mac) | a separate, proprietary menu-bar app (30-day trial, macOS 27) that bundles the older engine 0.4.21; its download is not published at the moment |

**Installed with Homebrew before?** Run `brew list --versions fluxvm`. That copy stays at its old version (0.4.21 or
earlier) and `brew upgrade` will not move it on. Stop its service (`brew services stop fluxvm`) before you use the build
below, because both use port 7788 and the same state folder, and check with `which fluxctl` that you are running the new
one.

## 1. What you need

- An Apple silicon Mac (Intel Macs are not supported) with macOS 14 or newer.
- **The macOS 27 SDK (Xcode 27, or its command line tools).** The build compiles a small Swift program that runs your
  VMs, and it stops with an error on an older SDK. Check with `xcrun --show-sdk-version`.
- [Homebrew](https://brew.sh) and [Rust](https://rustup.rs) (current stable).
- A few tens of GB of free disk, and an internet connection.

## 2. Build

```bash
xcode-select --install          # skip if Xcode or the command line tools are already installed
brew install hivex
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh    # skip if you have Rust
. "$HOME/.cargo/env"

mkdir -p ~/fluxvm-src && cd ~/fluxvm-src
git clone https://github.com/zyvorai/zyvor-fluxvm.git
git clone https://github.com/zyvorai/zyvor-guestkit.git guestkit     # the directory name matters
git -C guestkit checkout "$(cat zyvor-fluxvm/packaging/guestkit.ref)"
cd zyvor-fluxvm
cargo build -p fluxctl -p fluxvm-usernet
export PATH="$PWD/target/debug:$PATH"
```

The `export` lasts for this terminal only. To keep it, add this line to `~/.zshrc`:

```bash
export PATH="$HOME/fluxvm-src/zyvor-fluxvm/target/debug:$PATH"
```

## 3. Check the Mac

```bash
fluxctl vz doctor
```

No line should say `fail`, and each problem comes with a fix. On a fresh source build two warnings are
expected: `vmnet entitlement` (only bridged and vmnet networking need it) and `daemon` (you do not need one for this page).
If a fix suggests `brew install zyvorai/tap/fluxvm` or `brew services`, ignore that part: see
[which version you get](#which-version-you-get).

## 4. Run a Linux VM

```bash
fluxctl run
```

You get a shell in a Debian 13 VM, signed in as your Mac user name. Type `exit` to leave; what you did in the VM is
discarded.

- The first run downloads the image (about 300 MB), boots it and saves a snapshot, so it takes a while. Later runs
  restore the snapshot and start in seconds. The snapshot shows up in `fluxctl list` as a stopped VM named `warm-…`.
- FluxVM signs in with your `~/.ssh/id_ed25519.pub`, `id_ecdsa.pub` or `id_rsa.pub`, or creates
  `~/.ssh/fluxvm_ed25519`.
- No daemon and no `sudo` are needed.

Run one command instead of a shell, or pick another distribution:

```bash
fluxctl run -- uname -m                      # aarch64
fluxctl run ubuntu-24.04 -- cat /etc/os-release
```

Also built in: `debian-12`, `ubuntu-26.04`, `fedora-44`, `centos-stream-10`, `almalinux-10`, `rocky-10`, `kali`.

## 5. Keep a VM

```bash
mkdir -p ~/fluxvm-share
fluxctl run --keep --name dev -v ~/fluxvm-share:/mnt/share -p 8080:80
```

`~/fluxvm-share` appears in the VM at `/mnt/share`, and port 8080 on your Mac (`127.0.0.1`) reaches port 80 in the VM.
The VM keeps running after you `exit`.

```bash
fluxctl -o table list           # your VMs
fluxctl ssh dev                 # sign in again
fluxctl stop dev                # shut it down, keeping its disk
fluxctl start dev               # boot it again
fluxctl delete dev              # remove it
```

`--cpus` and `--memory-mib` set the size of a new VM (default 2 CPUs and 2048 MiB).

## If something goes wrong

| What you see | What to do |
|---|---|
| The build says `the Swift runner does not compile` | Your SDK is older than macOS 27. Install Xcode 27, then `sudo xcode-select -s /Applications/Xcode.app` |
| `no Swift toolchain` warning, then VMs do not start | `xcode-select --install`, then build again |
| `fluxctl: command not found` | The `export PATH` line from step 2 was not run in this terminal |
| `warm restore failed ... session is locked` | Harmless: FluxVM boots a fresh VM instead. Restoring a snapshot needs an unlocked screen |
| The VM reports no address, or SSH does not come up | Check the Mac's internet connection and run the command again. For a VM named `dev`, `fluxctl get dev` shows `log_path`, the file with its boot console (`fluxctl serial` is for QEMU VMs only, even where an error message suggests it) |
| `Address already in use` for a port | Another program has it (macOS uses 5000 for AirPlay). Pick another host port |

## Remove everything

Delete your VMs first. The state folder is shared with any other FluxVM engine on this Mac (the app or an old Homebrew
install), so keep it if you still use one.

```bash
fluxctl -o table list                        # delete each with `fluxctl delete NAME`
rm -rf ~/Library/Application\ Support/FluxVM # downloaded images and VM state
rm -rf ~/fluxvm-src                          # the source and build
```

Also remove the `PATH` line from `~/.zshrc`. If you installed any background service, run
`fluxctl agents` and uninstall it before deleting the source.

## Next

- [Tutorials](tutorials/mac/README.md): snapshots, fork, networking, macOS guests.
- [The daemon, REST API and Studio](macos.md#quick-start).
- [Docker engine](docker-engine.md) and [Kubernetes](kubernetes-on-mac.md) on a Mac.
- [What has been verified on real hardware](macos.md#what-is-verified).
