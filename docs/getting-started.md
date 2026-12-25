# Getting started

The one path from nothing to a running VM, on Linux or on a Mac. Pick your platform below; every other
"getting started" page in these docs points here.

[Back to README](https://github.com/zyvorai/zyvor-fluxvm/blob/main/README.md)

| You have | Do this |
|---|---|
| A Linux x86_64 host with `/dev/kvm` (Debian, Ubuntu, Fedora, ...) | [Linux](#linux) below, then the full [install guide](install.md) |
| An Apple silicon Mac | [Mac](#mac) below |
| Neither, just want to look | [Tutorials](tutorials/README.md), or [Studio](studio-guide.md) once a daemon runs |

Words used on this page ("daemon", "node", "egress policy", "tenant") are explained in the [glossary](glossary.md).

> **Version note.** The newest Linux release is [v0.4.36](https://github.com/zyvorai/zyvor-fluxvm/releases/tag/v0.4.36).
> Some commands in these docs (`fluxctl user`, `fluxctl token`, Studio password sign-in) need
> **FluxVM 0.4.36 or newer** and are missing from 0.4.35. Each place says so. The table is in
> [install.md](install.md#which-version-has-what).

## Linux

> **Licence: an Order comes first.** FluxVM is source-available under the [Zyvor Production Licence v2.0](https://github.com/zyvorai/zyvor-fluxvm/blob/main/LICENSE).
> Under the [Free Use Addendum](https://github.com/zyvorai/zyvor-fluxvm/blob/main/FREE-USE-ADDENDUM.md), you
> may evaluate for 60 days on any number of nodes (no production use) and use up to 3 nodes, production
> included, without an Order; beyond that, subject to its terms (section 2), a paid Order is required. See [NOTICE](https://github.com/zyvorai/zyvor-fluxvm/blob/main/NOTICE).


What you need: x86_64, `/dev/kvm`, glibc 2.35 or newer, root (`sudo`). The full table (RAM, disk, ports, aarch64) is in
[install.md#requirements](install.md#requirements).

The steps below are the ones a clean-room run on a fresh Ubuntu 24.04 VM followed (FluxVM 0.4.36, nested KVM). Where a
step needed a workaround, it is written down here. Commands marked *not verified* were not part of that run.

### 1. Install

```bash
sudo apt-get update                    # a fresh cloud image has no package lists yet
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | sudo bash -s -- --service --yes --version 0.4.36
```

(`https://zyvorai.github.io/zyvor-fluxvm/install.sh` serves the installer too.)

Then check the host and the daemon:

```bash
sudo fluxctl --config /etc/fluxvm.toml doctor          # a fix is printed for each red line
curl -s http://127.0.0.1:7788/readyz                   # {"ok":true,...} when ready
```

If `doctor` or `/readyz` reports a missing eBPF object (`missing BPF object /usr/lib/fluxvm/bpf/fluxvm_tc.bpf.o`), or
missing `qemu-system-x86`, `qemu-utils` or `cloud-image-utils`, follow
[install.md#if-doctor-or-readyz-complains](install.md#if-doctor-or-readyz-complains). Installing QEMU takes a few
minutes on a fresh guest.

### 2. Get a base image

On Linux you supply the image. Debian 13 worked (about 340 MB, about 40 s in the clean-room run):

```bash
sudo mkdir -p /var/lib/fluxvm/images
sudo curl -fL -o /var/lib/fluxvm/images/debian-13-genericcloud-amd64.qcow2 \
  https://cloud.debian.org/images/cloud/trixie/latest/debian-13-genericcloud-amd64.qcow2
```

`fluxctl image` pulls from OCI registries only; it does not fetch cloud images.

### 3. Run a first VM

```bash
sudo env HOME=$HOME fluxctl --config /etc/fluxvm.toml run /var/lib/fluxvm/images/debian-13-genericcloud-amd64.qcow2 \
  --name first -l guide -- uname -a
```

`sudo env HOME=$HOME` keeps your SSH key available to the root process; `--config /etc/fluxvm.toml` points the CLI at
the daemon's configuration. In the clean-room run this booted Debian 13, ran the command, exited 0 and deleted the VM.

### 4. Or create a VM from a JSON spec

```bash
cp examples/qemu.json my-vm.json          # edit "image" and put your public key in cloud_init.ssh_authorized_keys
sudo install -m 0644 my-vm.json /var/lib/fluxvm/my-vm.json
sudo fluxctl --config /etc/fluxvm.toml create --spec /var/lib/fluxvm/my-vm.json
```

Put specs in `/var/lib/fluxvm` or `/etc`, not under `/home`: with the AppArmor `fluxctl` profile, root cannot read
files in `/home`, and the error is a bare `Permission denied` ([AppArmor](install.md#apparmor)).

### 5. Know the network default

**A user-mode guest has no outbound internet by default.** The node default egress mode is `loopback`, so a first VM
cannot reach the internet (not even ping) until you open it. Per VM:

```bash
curl -s -X PUT http://127.0.0.1:7788/v1/vms/ID/network/egress -H 'Content-Type: application/json' -d '{"mode":"open"}'
# or in the spec:  "egress": {"mode": "open"}
# or the CLI:      sudo fluxctl --config /etc/fluxvm.toml network egress-set ID --mode open
```

For every VM without a policy of its own: `fluxctl network egress-set-defaults --mode open`. Modes, allow lists and
what was refused: [QEMU egress](qemu-egress.md). (Add `-H "Authorization: Bearer $TOKEN"` to `curl` once you have
configured tokens.)

### 6. Day-2

```bash
fluxctl list
fluxctl get <id>                 # includes guest_ip for netns mode
fluxctl exec <id> -- hostname    # needs the guest agent in the image: see guest-images.md
fluxctl ping <id>                # health-check the vsock guest agent
fluxctl copy-to <id> ./local.txt /etc/app.cfg
fluxctl copy-from <id> /etc/app.cfg ./local.txt
fluxctl pause <id> && fluxctl resume <id>
fluxctl restart <id> && fluxctl wait <id> --for running
fluxctl label <id> env=dev        # key- removes
fluxctl list -l env=dev && fluxctl stop -l env=dev
fluxctl vm clone <stopped-id> web-2
fluxctl disk attach <id> data --size-gib 10
fluxctl serial <id>               # QEMU serial console, Ctrl-] quits
fluxctl backup <id> --all-disks --compress
fluxctl events -f                 # lifecycle event stream
fluxctl delete <id>               # or set ttl_seconds and walk away

# A remote daemon, same verbs
fluxctl context add lab --server http://10.0.0.5:7788 --token "$TOKEN" && fluxctl context use lab
```

`fluxctl exec` prints JSON and exits with the guest command's status (124 timed out, 128+n signal n). Every command and
flag: [CLI reference](cli-reference.md). Details of scheduled snapshots, disks, backups and templates:
[operations.md](operations.md#day-2-vm-operations).

### 7. Next

- Sign in to Studio and add users and tokens: [Studio access](studio-access.md) (needs 0.4.36 or newer for `user` and `token`).
- What each Studio page does: [Studio guide](studio-guide.md).
- Something is red: [Troubleshooting](troubleshooting.md).
- Upgrading and removing: [Upgrade](upgrade.md), [Uninstall](uninstall.md).

### Build from source instead

```bash
git clone https://github.com/zyvorai/zyvor-fluxvm.git
git clone https://github.com/zyvorai/zyvor-guestkit.git guestkit      # the directory must be named guestkit
git -C guestkit checkout "$(cat zyvor-fluxvm/packaging/guestkit.ref)"
cd zyvor-fluxvm
sudo apt-get install -y git curl build-essential pkg-config libsystemd-dev libhivex-dev clang llvm libbpf-dev linux-libc-dev
sudo ./scripts/bootstrap-host.sh vmbr0          # QEMU, Cloud Hypervisor, Firecracker, a bridge
cargo build --release
./scripts/build-ebpf.sh                         # eBPF objects, required by the default dataplane
sudo install -m 0755 target/release/fluxctl /usr/local/bin/fluxctl
sudo install -m 0755 target/release/fluxvm-hypervisor /usr/local/bin/fluxvm-hypervisor
sudo install -m 0644 config.example.toml /etc/fluxvm.toml
sudo mkdir -p /usr/lib/fluxvm/bpf && sudo cp dist/bpf/*.o /usr/lib/fluxvm/bpf/
./scripts/preflight.sh
```

`fluxvm-image` depends on the sibling [GuestKit](https://github.com/zyvorai/zyvor-guestkit) checkout at the tag in
`packaging/guestkit.ref`. `cargo build --release` also produces `fluxvm-kube`, `fluxvm-agent`,
`containerd-shim-fluxvm-v2` and `fluxvm-container-agent` ([what each is](index.md#feature-highlights)). To run the
daemon as a service from this build, see [install.md](install.md#alternatives-source).

## Mac

> **Licence: an Order comes first.** FluxVM is source-available under the [Zyvor Production Licence v2.0](https://github.com/zyvorai/zyvor-fluxvm/blob/main/LICENSE).
> Under the [Free Use Addendum](https://github.com/zyvorai/zyvor-fluxvm/blob/main/FREE-USE-ADDENDUM.md), you
> may evaluate for 60 days on any number of nodes (no production use) and use up to 3 nodes, production
> included, without an Order; beyond that, subject to its terms (section 2), a paid Order is required. See [NOTICE](https://github.com/zyvorai/zyvor-fluxvm/blob/main/NOTICE).


| | Engine from source | FluxVM for Mac (the app) |
|---|---|---|
| Hardware | Apple silicon | Apple silicon |
| macOS | 14 (Sonoma) or newer to run; the build needs the macOS 27 SDK (Xcode 27) for the `vz` runner ([macos.md](macos.md)) | 27 |
| Engine version | the source you build (current `main` is 0.4.36 plus unreleased work) | bundles FluxVM 0.4.21 |
| Licence | Zyvor Production Licence v2.0, see [LICENSE](https://github.com/zyvorai/zyvor-fluxvm/blob/main/LICENSE) | proprietary app (30-day trial); the engine it bundles is under the same Zyvor Production Licence v2.0 |

**There is no prebuilt macOS engine package, and no Homebrew formula for FluxVM.** Prebuilt macOS tarballs and the
Homebrew formula were withdrawn after 0.4.21. `brew services` is not a supported way to run the daemon. (Homebrew is
still how you install the `hivex` library the build needs, `brew install hivex`.) The verified record on hardware is in
[macos.md](macos.md#what-is-verified) (macOS 27.2 and 27.3).

Note: `fluxctl doctor` can still suggest a Homebrew command to restart the daemon. That is a known issue in the CLI
(the hint text), not something these docs can fix. Use `fluxctl service` or `launchctl` as described in
[studio-access.md](studio-access.md#macos).

Step by step from a new Mac, with troubleshooting: [Mac quickstart](mac-quickstart.md). The short form:

```bash
xcode-select --install
brew install hivex
git clone https://github.com/zyvorai/zyvor-fluxvm.git
git clone https://github.com/zyvorai/zyvor-guestkit.git guestkit
git -C guestkit checkout "$(cat zyvor-fluxvm/packaging/guestkit.ref)"
cd zyvor-fluxvm
cargo build -p fluxctl -p fluxvm-usernet           # also builds and ad hoc signs the vz runner
export PATH="$PWD/target/debug:$PATH"
fluxctl vz doctor                                   # checks this Mac and prints a fix for each problem
fluxctl run                                         # a throwaway Debian 13 VM and a shell (about 300 MB the first time)
```

More: [Mac tutorials](tutorials/mac/README.md), [macos.md](macos.md), [Docker engine on a Mac](docker-engine.md),
[Kubernetes on a Mac](kubernetes-on-mac.md). The Mac steps above are from the README and macos.md; they were not part of
the Linux clean-room run.

## Network modes

| Mode | Spec sketch | Guest IP |
|------|-------------|----------|
| Lab / SSH | `"network": {"mode":"user","forwards":[{"host_addr":"127.0.0.1","host_port":2222,"guest_port":22}]}` | QEMU SLIRP DHCP; SSH via `localhost:2222` (without `host_addr` the forward listens on 0.0.0.0) |
| LAN DHCP | `"network": {"mode":"tap","bridge":"vmbr0","mac":"06:..."}` | Your bridge's DHCP |
| Known IP | `"network": {"mode":"tap","netns":true,"mac":"06:..."}` | FluxVM dnsmasq; see `fluxctl get` |
| L2 macvtap | `"network": {"mode":"macvtap","parent":"eth0","mac":"06:..."}` | Your L2 / static via cloud-init |
| Bridge-less direct (opt-in) | `"network": {"mode":"tap","mac":"06:...","direct":{"outer":"eth0","mode":"l2-uplink","guest_ips":["..."]}}` | Your L2 / static; eBPF redirect instead of a bridge: [direct-datapath.md](direct-datapath.md) |

Full examples: [`examples/qemu.json`](https://github.com/zyvorai/zyvor-fluxvm/blob/main/examples/qemu.json) (user-mode lab),
[`examples/create-vm-prod.json`](https://github.com/zyvorai/zyvor-fluxvm/blob/main/examples/create-vm-prod.json) (tenant + tap/netns),
[`examples/macvtap.json`](https://github.com/zyvorai/zyvor-fluxvm/blob/main/examples/macvtap.json). The JSON contract:
[api.md](api.md#vm-json-contract). End-to-end checks of your build: `sudo ./scripts/test-networking.sh` and
`sudo ./scripts/test-lifecycle.sh` ([operations.md](operations.md#testing-networking-and-lifecycle-end-to-end)).

## Other getting-started pages

[`user/getting-started.md`](user/getting-started.md) and the generated `user/pages/onboarding/getting-started.md` are short
pointers to this page.
