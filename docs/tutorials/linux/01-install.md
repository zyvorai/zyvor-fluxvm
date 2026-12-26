# 01. Install

**Goal:** a working `fluxctl` and a host that passes the checks that matter for VMs.

## Host packages

Debian or Ubuntu:

```bash
sudo apt-get install -y qemu-system-x86 qemu-utils cloud-image-utils curl
sudo usermod -aG kvm "$USER"      # then log out and in again
```

**Not run while writing this** (the test host already had these, and sudo was not used). On Fedora the packages are
`qemu-kvm qemu-img cloud-utils`.

> **Licence: an Order comes first.** FluxVM is source-available under the [Zyvor Production Licence v2.0](https://github.com/zyvorai/zyvor-fluxvm/blob/main/LICENSE).
> Under the [Free Use Addendum](https://github.com/zyvorai/zyvor-fluxvm/blob/main/FREE-USE-ADDENDUM.md), you
> may evaluate for 60 days on any number of nodes (no production use) and use up to 3 nodes, production
> included, without an Order; beyond that, subject to its terms (section 2), a paid Order is required. See [NOTICE](https://github.com/zyvorai/zyvor-fluxvm/blob/main/NOTICE).

## Option A: the prebuilt release

```bash
curl -fsSL https://raw.githubusercontent.com/zyvorai/zyvor-fluxvm/main/website/static/install.sh | bash -s -- --version 0.4.37
```

`--version` pins the release (0.4.37 is the newest). Read [the data-loss notes](#before-you-upgrade-an-existing-host) first if the host already has VMs.

**Not run while writing this:** nothing was downloaded. What follows is a dry run of the repository's `scripts/install.sh`
(trimmed):

```console
$ bash scripts/install.sh --version 0.4.36 --dry-run
==> FluxVM 0.4.36 for linux-x86_64
==> from https://github.com/zyvorai/zyvor-fluxvm/releases/download/v0.4.36/fluxvm-0.4.36-linux-x86_64.tar.gz
would download: ...tar.gz
...sha256
would verify the checksum, unpack to /home/you/.local/share/fluxvm/0.4.36,
link /home/you/.local/share/fluxvm/current/bin/* into /home/you/.local/bin
```

A plain install does not use root. It unpacks under `~/.local/share/fluxvm/<version>`, checks the tarball's SHA-256 and
links the programs into `~/.local/bin`. If the shell then says `fluxctl: command not found`:

```bash
export PATH="$HOME/.local/bin:$PATH"
```

The binaries need two libraries from your distribution: `libhivex0` and `libsystemd0` on Debian and Ubuntu (`hivex` and
`systemd-libs` on Fedora).

Useful flags (from `--help`): `--detect` prints what the script sees about your host, `--dry-run` shows the plan,
`--prefix` changes the location, `--uninstall` removes what it created.

```console
$ bash scripts/install.sh --detect       # values shown on one line here
os=linux id=ubuntu family=debian package_manager=apt-get init=systemd libc=glibc glibc=2.43 missing= packages=
```

## Option B: from source

You need a Rust toolchain. The build expects a checkout of `guestkit` next to the FluxVM checkout, at a pinned tag.

```bash
sudo apt-get install -y git curl build-essential pkg-config libsystemd-dev libhivex-dev clang llvm libbpf-dev linux-libc-dev
git clone https://github.com/zyvorai/zyvor-fluxvm
git clone https://github.com/zyvorai/zyvor-guestkit.git guestkit      # the directory must be called guestkit
git -C guestkit checkout "$(cat zyvor-fluxvm/packaging/guestkit.ref)"
cd zyvor-fluxvm
cargo build --release
target/release/fluxctl --version
```

**Not run while writing this:** the tutorial reused an existing build of `main`. On a slow disk expect a long build;
`cargo build --release -j 2` keeps the machine usable. Add `target/release` to your `PATH` to follow the next chapters.

## Optional: run it as a system service

A plain install gives you a CLI. For an always-on daemon on the default paths (`/etc/fluxvm.toml`, `/var/lib/fluxvm`)
you need root once. From a source checkout:

```bash
sudo ./scripts/bootstrap-host.sh vmbr0       # installs QEMU, Cloud Hypervisor, Firecracker and CHANGES host networking
./scripts/build-ebpf.sh                      # writes dist/bpf/
sudo install -m 0755 target/release/fluxctl /usr/local/bin/fluxctl
sudo install -m 0755 target/release/fluxvm-hypervisor /usr/local/bin/
sudo mkdir -p /usr/lib/fluxvm/bpf && sudo cp dist/bpf/*.o /usr/lib/fluxvm/bpf/
sudo install -m 0644 config.example.toml /etc/fluxvm.toml      # only if you have none; review it first
sudo install -m 0644 packaging/systemd/fluxvm.service /etc/systemd/system/
sudo systemctl daemon-reload && sudo systemctl enable --now fluxvm
curl -i http://127.0.0.1:7788/readyz         # 200 when ready
```

**Not run while writing this.** For a prebuilt install, see [The Linux package](../../linux-package.md#installing).
The eBPF objects must end up in `/usr/lib/fluxvm/bpf`; `install.sh --service`, run as root, copies them. The `fluxctl service` command is for macOS; on Linux
use systemd.

The rest of this tutorial does **not** need the service. It uses a private directory under your home.

## Check the host

```bash
fluxctl doctor --host-only
```

On the unprivileged Ubuntu test host the result, summarised, was:

```console
ok    binaries (required found; optional not installed: cloud-hypervisor, firecracker)
ok    kvm, cgroups, net devices, ip forwarding
warn  open files (1024), cgroup v2 delegation
FAIL  rootless (AppArmor restricts unprivileged user namespaces)
FAIL  launcher (fluxvm-container-run not found)
FAIL  runtime=container
ok    runtime=vm
3 failed, 3 warning(s)
```

The real output lists one check per line and explains each fix. The command exits 1 when anything fails. Here the three
failures concern **containers**, not VMs, and the VM steps in this tutorial still worked.

## Before you upgrade an existing host

From the v0.4.34 release notes. Read these if the host already holds VMs you care about.

- **Restarting a jailed Firecracker VM could wipe its disk.** Starting a stopped one truncated the root disk to 0 bytes,
  and could do the same to a linked kernel or cloud-init seed. If you were hit, restore from a snapshot or backup and
  check the kernel file.
- **A `flux-vm` VM started from a snapshot may keep its only copy of recent writes in
  `snapshots/<tag>/snap.rootfs`** (warm sandbox slots included). Copy that file over the stopped VM's disk before you
  delete the snapshot. In this release a successful start-from-snapshot replaces the VM's disk with a copy of the
  snapshot's disk.
- **Backups and clones of jailed Firecracker VMs** taken while `jailer.chroot_base_dir` was on a different filesystem
  from `state_dir` contain nothing the guest wrote. Take new ones.
- **A jailed Firecracker VM could take ownership of a shared kernel file.** Reset it with `chown root:root` and verify
  its contents.

See also the [changelog](https://github.com/zyvorai/zyvor-fluxvm/blob/main/CHANGELOG.md).

## What can go wrong

| You see | Fix |
|---|---|
| `Download failed ... may not have a package for linux-x86_64` | pass a `--version` that has a Linux tarball |
| `version 'GLIBC_2.3x' not found` | the host is older than glibc 2.35; upgrade, or build from source |
| `error while loading shared libraries: libhivex.so.0` | `sudo apt-get install libhivex0` (Fedora: `sudo dnf install hivex`) |
| `/dev/kvm` missing or permission denied | enable virtualization in the firmware; join the `kvm` group |

Next: [your first VM](02-first-vm.md).
