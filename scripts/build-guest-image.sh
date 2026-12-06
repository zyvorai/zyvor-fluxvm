#!/usr/bin/env bash
# Copyright 2026 Zyvor AI Labs · https://zyvor.dev
# SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
#
# Build a Linux guest image that already has the FluxVM guest agent: a stock cloud image (partitions and EFI boot kept)
# with the static fluxvm-guest-agent installed and enabled, and cloud-init limited to the NoCloud seed. `fluxctl exec`,
# `ping` and the file copies then work on first boot, without SSH.
#
#   sudo scripts/build-guest-image.sh [OUT_DIR]
#   scripts/build-guest-image.sh --dry-run          # print what would be built; needs no root and no Linux
#
# Runs on Linux (loop devices); on a Mac, run it in a Linux VM. Environment:
#   DISTRO     debian-13 (default), debian-12, ubuntu-24.04, ubuntu-26.04, or fedora-N (default fedora-45; any
#              release still on dl.fedoraproject.org, for example fedora-44)
#   ARCH       amd64 or arm64 (default: this machine's). The image architecture; building the other one works, because the
#              root filesystem is only mounted, never executed (except TRIM=1).
#   AGENT_BIN  the static agent for ARCH (default target/<musl triple>/release/fluxvm-guest-agent; build it with
#              GUEST_AGENT_TARGET=<musl triple> scripts/build-guest-agent-static.sh)
#   BASE       a base disk.raw to start from (default: download and verify the current cloud image)
#   TRIM=1     purge packages a sandbox does not need (apt distros only; chroot, so the builder must match ARCH)
#   OUT_NAME   output file name (default fluxvm-<DISTRO>-agent-<ARCH>.raw)
# Output: OUT_DIR/<OUT_NAME> and its .sha256. Register a local file with
#   fluxctl catalog add NAME --source OUT_DIR/<OUT_NAME> --format raw
set -euo pipefail

PROJECT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DRY=0
[ "${1:-}" = "--dry-run" ] && { DRY=1; shift; }
OUT_DIR="${1:-${PROJECT_DIR}/out}"

DISTRO="${DISTRO:-debian-13}"
if [ -z "${ARCH:-}" ]; then
  case "$(uname -m)" in aarch64|arm64) ARCH=arm64 ;; *) ARCH=amd64 ;; esac
fi
case "$ARCH" in
  amd64) MUSL=x86_64-unknown-linux-musl; FILE_ARCH='x86-64' ;;
  arm64) MUSL=aarch64-unknown-linux-musl; FILE_ARCH='aarch64' ;;
  *) echo "ARCH must be amd64 or arm64, got: $ARCH" >&2; exit 2 ;;
esac
FAMILY=apt
case "$DISTRO" in
  debian-12|debian-13)
    NUM="${DISTRO#debian-}"; CODENAME=bookworm; [ "$NUM" = 13 ] && CODENAME=trixie
    BASE_URL="https://cloud.debian.org/images/cloud/${CODENAME}/latest"
    BASE_FILE="debian-${NUM}-generic-${ARCH}.tar.xz"; SUMS=SHA512SUMS; SUMCMD=sha512sum; KIND=tar-raw ;;
  ubuntu-24.04|ubuntu-26.04)
    NUM="${DISTRO#ubuntu-}"
    BASE_URL="https://cloud-images.ubuntu.com/releases/${NUM}/release"
    BASE_FILE="ubuntu-${NUM}-server-cloudimg-${ARCH}.img"; SUMS=SHA256SUMS; SUMCMD=sha256sum; KIND=qcow2 ;;
  fedora|fedora-[0-9]*)
    NUM="${DISTRO#fedora}"; NUM="${NUM#-}"; NUM="${NUM:-45}"
    case "$ARCH" in amd64) FARCH=x86_64 ;; arm64) FARCH=aarch64 ;; esac
    BASE_URL="https://dl.fedoraproject.org/pub/fedora/linux/releases/${NUM}/Cloud/${FARCH}/images"
    # The file name carries a build suffix (45-1.4), so it is resolved from the directory listing when downloading.
    BASE_FILE="Fedora-Cloud-Base-Generic-${NUM}-<build>.${FARCH}.qcow2"; SUMS="Fedora-Cloud-${NUM}-<build>-${FARCH}-CHECKSUM"
    SUMCMD=sha256sum; KIND=qcow2-fedora; FAMILY=rhel; DISTRO="fedora-${NUM}" ;;
  *) echo "DISTRO must be debian-12, debian-13, ubuntu-24.04, ubuntu-26.04 or fedora-N, got: $DISTRO" >&2; exit 2 ;;
esac
OUT_NAME="${OUT_NAME:-fluxvm-${DISTRO}-agent-${ARCH}.raw}"
OUT="${OUT_DIR}/${OUT_NAME}"
AGENT="${AGENT_BIN:-${CARGO_TARGET_DIR:-${PROJECT_DIR}/target}/${MUSL}/release/fluxvm-guest-agent}"
UNIT="${PROJECT_DIR}/systemd/fluxvm-guest-agent.service"

if [ "$DRY" = "1" ]; then
  echo "distro=${DISTRO} arch=${ARCH} musl=${MUSL}"
  echo "family=${FAMILY} base=${BASE_URL}/${BASE_FILE} (${KIND}, verified with ${SUMS})"
  echo "agent=${AGENT}"
  echo "out=${OUT}"
  exit 0
fi

[ "$(uname -s)" = "Linux" ] || { echo "run on Linux (needs loop devices); on a Mac, inside a Linux VM" >&2; exit 2; }
[ "$(id -u)" = "0" ] || { echo "run as root (loop mount)" >&2; exit 2; }
[ -x "$AGENT" ] || { echo "agent binary not found: $AGENT" >&2; exit 2; }
[ -f "$UNIT" ] || { echo "unit file not found: $UNIT" >&2; exit 2; }
case "$(file -b "$AGENT")" in
  *"$FILE_ARCH"*static*) ;;
  *) echo "need a static ${FILE_ARCH} agent, got: $(file -b "$AGENT")" >&2; exit 2 ;;
esac
TOOLS="losetup mount blkid sha256sum sha512sum tar curl file"
case "$KIND" in qcow2*) TOOLS="$TOOLS qemu-img" ;; esac
for tool in $TOOLS; do
  command -v "$tool" >/dev/null || { echo "missing tool: $tool" >&2; exit 2; }
done

mkdir -p "$OUT_DIR"
WORK="$(mktemp -d)"
MNT="${WORK}/root"
LOOP=""
cleanup() {
  for m in dev/pts dev proc sys; do mountpoint -q "${MNT}/${m}" 2>/dev/null && umount "${MNT}/${m}" || true; done
  mountpoint -q "$MNT" 2>/dev/null && umount "$MNT" || true
  [ -n "$LOOP" ] && losetup -d "$LOOP" 2>/dev/null || true
  rm -rf "$WORK"
}
trap cleanup EXIT

if [ -z "${BASE:-}" ]; then
  case "$KIND" in
    qcow2-fedora)
      echo "==> finding the current Fedora ${NUM} cloud image"
      curl -fsSL -o "${WORK}/index.html" "${BASE_URL}/"
      BASE_FILE="$(grep -oE "Fedora-Cloud-Base-Generic-${NUM}-[0-9.]+\.${FARCH}\.qcow2" "${WORK}/index.html" | sort -uV | tail -n1)"
      [ -n "$BASE_FILE" ] || { echo "no Fedora ${NUM} Base-Generic image under ${BASE_URL}" >&2; exit 1; }
      BUILD="${BASE_FILE#Fedora-Cloud-Base-Generic-"${NUM}"-}"; BUILD="${BUILD%."${FARCH}".qcow2}"
      SUMS="Fedora-Cloud-${NUM}-${BUILD}-${FARCH}-CHECKSUM"
      echo "==> downloading ${BASE_FILE}"
      curl -fsSL -o "${WORK}/${BASE_FILE}" "${BASE_URL}/${BASE_FILE}"
      curl -fsSL -o "${WORK}/${SUMS}" "${BASE_URL}/${SUMS}"
      # BSD style: "SHA256 (file) = hash".
      want="$(sed -n "s/^SHA256 (${BASE_FILE}) = //p" "${WORK}/${SUMS}")"
      [ -n "$want" ] || { echo "no SHA256 for ${BASE_FILE} in ${SUMS}" >&2; exit 1; }
      echo "${want}  ${BASE_FILE}" | (cd "$WORK" && sha256sum -c -)
      qemu-img convert -O raw "${WORK}/${BASE_FILE}" "${WORK}/disk.raw"; BASE="${WORK}/disk.raw" ;;
    *)
      echo "==> downloading ${BASE_FILE}"
      curl -fsSL -o "${WORK}/${BASE_FILE}" "${BASE_URL}/${BASE_FILE}"
      curl -fsSL -o "${WORK}/${SUMS}" "${BASE_URL}/${SUMS}"
      # Ubuntu lists binary files as "<sum> *<name>"; Debian as "<sum>  <name>".
      (cd "$WORK" && grep -E " \*?${BASE_FILE}\$" "$SUMS" | "$SUMCMD" -c -)
      case "$KIND" in
        tar-raw) tar -C "$WORK" -xJf "${WORK}/${BASE_FILE}" disk.raw; BASE="${WORK}/disk.raw" ;;
        qcow2) qemu-img convert -O raw "${WORK}/${BASE_FILE}" "${WORK}/disk.raw"; BASE="${WORK}/disk.raw" ;;
      esac ;;
  esac
fi
cp --sparse=always "$BASE" "$OUT"

echo "==> installing the guest agent"
LOOP="$(losetup -Pf --show "$OUT")"
udevadm settle 2>/dev/null || sleep 1
ROOT=""; ROOTFS=""
best=0
for part in "${LOOP}"p*; do
  fs="$(blkid -o value -s TYPE "$part" 2>/dev/null || true)"
  case "$fs" in ext4|xfs|btrfs) ;; *) continue ;; esac
  size=$(blockdev --getsize64 "$part")
  if [ "$size" -gt "$best" ]; then best=$size; ROOT=$part; ROOTFS=$fs; fi
done
[ -n "$ROOT" ] || { echo "no ext4, xfs or btrfs root partition in $BASE" >&2; exit 1; }
mkdir -p "$MNT"
mount "$ROOT" "$MNT"
if [ "$ROOTFS" = btrfs ] && [ ! -d "${MNT}/etc" ] && [ -d "${MNT}/root/etc" ]; then
  # Fedora keeps the root in a "root" subvolume next to "home".
  umount "$MNT"; mount -o subvol=root "$ROOT" "$MNT"
fi
[ -d "${MNT}/etc" ] && [ -d "${MNT}/usr" ] || { echo "${ROOT} (${ROOTFS}) does not hold a Linux root" >&2; exit 1; }

install -D -m755 "$AGENT" "${MNT}/usr/local/bin/fluxvm-guest-agent"
install -D -m644 "$UNIT" "${MNT}/etc/systemd/system/fluxvm-guest-agent.service"
# The token arrives through cloud-init (write_files); the agent reads it once at start.
install -d "${MNT}/etc/systemd/system/fluxvm-guest-agent.service.d"
# write_files runs in cloud-init's "init" stage. Older cloud-init (and Debian/Ubuntu) name that unit cloud-init.service;
# newer upstream packaging (Fedora) splits it into cloud-init-local and cloud-init-network. Ordering after a unit that does
# not exist is a no-op, so name them all: with only cloud-init.service the agent starts before the token exists on Fedora.
cat > "${MNT}/etc/systemd/system/fluxvm-guest-agent.service.d/10-after-cloud-init.conf" <<'EOF'
[Unit]
After=cloud-init.service cloud-init-local.service cloud-init-network.service
Wants=cloud-init.service cloud-init-network.service
EOF
install -d "${MNT}/etc/systemd/system/multi-user.target.wants"
ln -sf /etc/systemd/system/fluxvm-guest-agent.service \
  "${MNT}/etc/systemd/system/multi-user.target.wants/fluxvm-guest-agent.service"

# FluxVM always attaches a NoCloud seed; probing other datasources only slows the boot.
install -d "${MNT}/etc/cloud/cloud.cfg.d"
printf 'datasource_list: [ NoCloud, None ]\n' > "${MNT}/etc/cloud/cloud.cfg.d/90-fluxvm-nocloud.cfg"

if [ "$FAMILY" = rhel ]; then
  # SELinux is enforcing: the offline write leaves the agent unlabelled, so install the same pre-start relabel the
  # Secure Containers guest uses (fluxvm-selinux-ensure runs restorecon before the agent starts).
  install -D -m755 "${PROJECT_DIR}/scripts/guest/fluxvm-selinux-ensure.sh" "${MNT}/usr/local/libexec/fluxvm-selinux-ensure.sh"
  install -D -m644 "${PROJECT_DIR}/systemd/fluxvm-selinux-ensure.service" "${MNT}/etc/systemd/system/fluxvm-selinux-ensure.service"
  ln -sf /etc/systemd/system/fluxvm-selinux-ensure.service \
    "${MNT}/etc/systemd/system/multi-user.target.wants/fluxvm-selinux-ensure.service"
fi

if [ "${TRIM:-0}" = "1" ]; then
  [ "$FAMILY" = apt ] || { echo "TRIM=1 supports apt-based images only" >&2; exit 2; }
  case "$(uname -m)" in aarch64|arm64) HOST_ARCH=arm64 ;; *) HOST_ARCH=amd64 ;; esac
  [ "$HOST_ARCH" = "$ARCH" ] || { echo "TRIM=1 needs a ${ARCH} builder (chroot)" >&2; exit 2; }
  echo "==> trimming packages"
  mount --bind /dev "${MNT}/dev"; mount -t proc proc "${MNT}/proc"; mount -t sysfs sys "${MNT}/sys"
  printf '#!/bin/sh\nexit 101\n' > "${MNT}/usr/sbin/policy-rc.d"; chmod +x "${MNT}/usr/sbin/policy-rc.d"
  chroot "$MNT" env DEBIAN_FRONTEND=noninteractive apt-get purge -y --auto-remove \
    unattended-upgrades reportbug installation-report man-db manpages 2>/dev/null || true
  chroot "$MNT" apt-get clean
  rm -f "${MNT}/usr/sbin/policy-rc.d"
  rm -rf "${MNT}"/var/lib/apt/lists/* "${MNT}"/usr/share/doc/* "${MNT}"/usr/share/man/*
  for m in sys proc dev; do umount "${MNT}/${m}"; done
fi

# First boot must be a real first boot for cloud-init.
rm -rf "${MNT}/var/lib/cloud/instance" "${MNT}/var/lib/cloud/instances" "${MNT}/var/lib/cloud/data" "${MNT}/var/lib/cloud/sem"
rm -f "${MNT}/etc/fluxvm-guest-agent.token"
fstrim "$MNT" 2>/dev/null || true
umount "$MNT"
losetup -d "$LOOP"
LOOP=""

(cd "$OUT_DIR" && sha256sum "$(basename "$OUT")" > "$(basename "$OUT").sha256")
echo "built ${OUT}"
cat "${OUT}.sha256"
echo "register locally: fluxctl catalog add NAME --source ${OUT} --format raw"
