# Guest images with the FluxVM agent

`fluxctl exec`, `ping` and the file copies need the [guest agent](vsock-agent.md) inside the guest. A stock cloud image does
not have it, so those verbs fail on one and you fall back to SSH. A **guest image** is a stock cloud image with the static agent
installed and enabled, so the verbs work on first boot, over vsock, with no SSH and no network card needed. sshd stays in the
image as a fallback.

| Image | Base | Architectures |
|---|---|---|
| `debian-12` | Debian 12 (bookworm) generic cloud image | amd64, arm64 |
| `debian-13` | Debian 13 (trixie) generic cloud image | amd64, arm64 |
| `ubuntu-24.04` | Ubuntu 24.04 LTS server cloud image | amd64, arm64 |
| `ubuntu-26.04` | Ubuntu 26.04 server cloud image | amd64, arm64 |
| `fedora-45` | Fedora 45 Cloud Base (Generic) image | amd64, arm64 |

Everything else stays as the distribution ships it: partitions and EFI boot are unchanged, cloud-init is limited to the
NoCloud seed that FluxVM always attaches, and the agent reads its token from cloud-init at start. Fedora has SELinux
enforcing, so the image also carries `fluxvm-selinux-ensure`, which labels the agent before it starts.

## Get one

Published images live at `ghcr.io/zyvorai/fluxvm-images/<image>:<version>-<arch>` (and `:latest-<arch>`), for example
`ghcr.io/zyvorai/fluxvm-images/debian-13:latest-amd64`. The packages are **not public**: an anonymous pull is refused (checked 2026-12-25), so you need a registry
credential with read access (`[[apple.oci_registry_credentials]]` in the config, see [IMPORT-IMAGES.md](IMPORT-IMAGES.md)). They are published by the manual
[`publish-guest-images`](https://github.com/zyvorai/zyvor-fluxvm/blob/main/.github/workflows/publish-guest-images.yml)
workflow, so check the registry for which versions exist before relying on one.

```bash
fluxctl vm-image pull ghcr.io/zyvorai/fluxvm-images/debian-13:latest-amd64 ~/images/debian-13-agent
fluxctl catalog add debian-13-agent --source ~/images/debian-13-agent/disk.raw --format raw
```

`vm-image pull` verifies every layer's digest and the raw SHA-256 and writes `disk.raw` only once all of it checks out
([vm-images.md](vm-images.md)). Pulling by digest (`...@sha256:...`) pins one exact image. `catalog.path` must be set in
`fluxvm.toml`; the catalog entry is pinned to the file's SHA-256.

## Build one yourself

On Linux, as root (it mounts the image through a loop device; on a Mac, run it in a Linux VM):

```bash
GUEST_AGENT_TARGET=x86_64-unknown-linux-musl scripts/build-guest-agent-static.sh     # or aarch64-unknown-linux-musl
sudo DISTRO=ubuntu-24.04 ARCH=amd64 scripts/build-guest-image.sh out/
```

`DISTRO` is one of the names above (`fedora-N` for another Fedora release). `ARCH` is `amd64` or `arm64`; building the other
architecture works because the root filesystem is only mounted, never run. `scripts/build-guest-image.sh --dry-run` prints
which cloud image it would download and verify, with no root needed. The base image is checked against the distribution's
published checksums before it is touched. It needs `losetup`, `qemu-img` (for qcow2 bases) and, for Fedora, the `btrfs`
kernel module.

The older `scripts/build-agent-micro.sh` is the same script pinned to `debian-13` and `arm64`; its output is the
[agent-micro](agent-micro.md) image.

## Licences

The images are derived from the distributions' own cloud images, which keep their licences and notices; the guest agent is
under the FluxVM licence. Nothing in an image is changed except the files listed above.

## What is verified

`scripts/test-guest-image-boot.sh IMAGE.raw` boots an image under QEMU/KVM with a NoCloud seed carrying the agent token, then
over vsock sends a `ping`, runs an `exec` and checks that a request with a wrong token is refused. On 2026-12-07 all five
**amd64** images passed it (Debian 12, Debian 13, Ubuntu 24.04, Ubuntu 26.04 and Fedora 45; the agent answered about 11 to 18
seconds after boot). Fedora failed the first time: newer cloud-init has no `cloud-init.service`, so the agent started before
cloud-init wrote its token. The images now order the agent after every cloud-init unit name, and Fedora passes.

The five **arm64** images were booted on an Apple silicon Mac through the `vz` backend with `scripts/vz-agent-files-live-test.sh IMAGE.raw`
(guest agent reachable, then file upload and download round-trip). All five passed on 2026-12-07. Ubuntu 24.04 arm64 is slow on
first boot: the agent took longer than the script's 120 second wait (it answered inside 300 seconds), so allow more time there.

## What is not verified yet

- `fluxctl vm-image push` has so far been tested against an in-process registry, so the publish workflow round-trips every
  image through a local registry and compares checksums before it pushes anything. Nothing is published yet.
- Only these distributions. RHEL-family images other than Fedora, Alpine (no systemd) and SUSE are not built.
