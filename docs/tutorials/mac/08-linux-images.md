# 08 Linux distros and images

**Goal:** choose a distro, understand the cache, and get ready-made environments.

## Built-in images

Apple silicon runs **ARM64** guests. These names work anywhere an image is asked for:

`debian-13` (default), `debian-12`, `ubuntu-24.04`, `ubuntu-26.04`, `fedora-44`, `centos-stream-10`, `almalinux-10`,
`rocky-10`, `kali`

```bash
fluxctl run ubuntu-24.04 --no-warm --cpus 2 --memory-mib 1024 -- 'grep PRETTY /etc/os-release; uname -r; nproc'
```

```console
creating run-6172d5 from ubuntu-24.04…
waiting for ssh on 192.168.64.4…
PRETTY_NAME="Ubuntu 24.04.5 LTS"
6.8.0-147-generic
2
deleting run-6172d5…
```

Only `debian-13` and `ubuntu-24.04` were booted while writing this, both from the local cache. The other names, and all
downloads, were **not run**.

## How the cache works

- Images are downloaded over HTTPS, checked against the vendor's checksum file, converted to raw once and kept under
  `<state_dir>/images`.
- A cached image is used without any network access for a day after the last check, and whenever the vendor cannot be
  reached.
- Each VM disk is an APFS clone: instant, and it uses new space only as it changes.
- Vendor root disks are small (Ubuntu's is about 3.5 GiB). Set `disk_size_gib` in the spec, or `fluxctl disk resize`
  ([03](03-lifecycle.md#disks)).

## Your own images

`image` can be a path to a raw ARM64 disk with an EFI boot loader. A qcow2 file is converted while cloning, which needs
`qemu-img` (`brew install qemu`). Cloud images that read cloud-init get your user, key and shares.

A named, checksummed catalog is available (`fluxctl catalog add NAME --source PATH --format raw`, then
`"image": "NAME"`). **Not run while writing this.** More: [VM images](../../vm-images.md),
[importing images](../../IMPORT-IMAGES.md), [OCI disk images](../../oci-disk-images.md),
[image supply chain](../../image-supply-chain.md).

Kali note: its kernel has no USB drivers, so FluxVM gives Kali VMs no USB keyboard to keep snapshots restorable
([why](../../macos.md#snapshots)).

## Ready-made environments

```bash
fluxctl templates ls
```

```console
VM environments (a ready virtual machine):
debian  2 CPUs, 2 GiB, 20 GiB disk      A plain Debian 13 VM with git, curl, jq and rsync.
ubuntu  2 CPUs, 2 GiB, 20 GiB disk      A plain Ubuntu 24.04 LTS VM with git, curl, jq and rsync.
build   4 CPUs, 4 GiB, 40 GiB disk      Debian 13 with a C and C++ toolchain, CMake, Ninja, ccache and Python.
amd64   4 CPUs, 4 GiB, 30 GiB disk      ARM64 Debian 13 that runs and builds x86-64 binaries through Rosetta for Linux.
kvm     4 CPUs, 4 GiB, 30 GiB disk      Debian 13 with /dev/kvm and QEMU, to run virtual machines inside the VM.
```

(The same command also lists Compose and k3s templates.) See the plan before creating anything:

```bash
fluxctl templates run debian --dry-run
```

```console
Debian 13 development VM: create VM debian

  Backend     vz
  Image       debian-13
  Size        2 CPUs, 2048 MiB memory, 20 GiB disk (sparse)
  Packages    git, curl, ca-certificates, jq, rsync

  Ready when SSH answers, cloud-init has finished, and:
    - git
    - curl and jq
    - passwordless sudo

Dry run: nothing was changed.
```

Without `--dry-run` it creates the VM and installs packages from the distro mirrors (**not run while writing this**).
`amd64` uses Rosetta; `kvm` needs nested virtualization (M3 or newer, macOS 15+). Details:
[VM environments](../../vm-templates.md).

## What can go wrong

| Symptom | Cause and fix |
|---|---|
| `fetching the checksum list for …` | No network and nothing cached |
| Guest runs out of disk | Set `disk_size_gib` or resize |
| An x86-64 image does not boot | `vz` runs ARM64 guests. Use `--rosetta` to run x86-64 *binaries* inside ARM64 Linux |
| Disk filling with old builds | Each new vendor release is cached beside the old one; check `fluxctl df` |

Next: [09 macOS guests](09-macos-guests.md)
