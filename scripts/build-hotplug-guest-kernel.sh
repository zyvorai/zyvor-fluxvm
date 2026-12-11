#!/usr/bin/env bash
# Build a guest kernel that can take disks while the VM runs (ACPI PCI hotplug
# and virtio-pci), from the same 5.10 source and Firecracker microvm config the
# stock guest kernel uses plus guest/kernel/hotplug.config.
#
#   scripts/build-hotplug-guest-kernel.sh [OUTDIR]     # default ./kernel-build
#
# Needs: gcc make flex bison bc libelf-dev libssl-dev curl xz. Writes
# OUTDIR/vmlinux-5.10-hotplug and prints its sha256. Install it next to the
# stock kernel and point a VM at it with `kernel` in the create request.
set -euo pipefail

VER="${KERNEL_VERSION:-5.10.225}"
OUT="$(mkdir -p "${1:-./kernel-build}" && cd "${1:-./kernel-build}" && pwd)"
HERE="$(cd "$(dirname "$0")/.." && pwd)"
FRAG="$HERE/guest/kernel/hotplug.config"
CONFIG_URL="${FC_CONFIG_URL:-https://raw.githubusercontent.com/firecracker-microvm/firecracker/main/resources/guest_configs/microvm-kernel-ci-x86_64-5.10.config}"
SRC_URL="https://cdn.kernel.org/pub/linux/kernel/v5.x/linux-$VER.tar.xz"

cd "$OUT"
[ -f "linux-$VER.tar.xz" ] || curl -fsSL -o "linux-$VER.tar.xz" "$SRC_URL"
# Verify against the signed checksum list kernel.org publishes next to it.
curl -fsSL -o sha256sums.asc "https://cdn.kernel.org/pub/linux/kernel/v5.x/sha256sums.asc"
want="$(awk -v f="linux-$VER.tar.xz" '$2==f{print $1}' sha256sums.asc)"
have="$(sha256sum "linux-$VER.tar.xz" | cut -d' ' -f1)"
[ -n "$want" ] && [ "$want" = "$have" ] || { echo "kernel tarball checksum mismatch (want=$want have=$have)" >&2; exit 1; }
[ -d "linux-$VER" ] || tar -xf "linux-$VER.tar.xz"
curl -fsSL -o fc.config "$CONFIG_URL"

cd "linux-$VER"
# 5.10's real-mode stub redefines bool/false, which newer gcc (default gnu17) rejects.
grep -q 'REALMODE_CFLAGS := -std=gnu11' arch/x86/Makefile || sed -i 's/^REALMODE_CFLAGS\t*:= /REALMODE_CFLAGS := -std=gnu11 /;s/^REALMODE_CFLAGS :=  */REALMODE_CFLAGS := -std=gnu11 /' arch/x86/Makefile
cp ../fc.config .config
# Apply the fragment, then let the build resolve what it implies.
while IFS= read -r line; do
  case "$line" in ''|\#*) continue ;; esac
  sym="${line%%=*}"; val="${line#*=}"
  case "$val" in
    y) scripts/config --enable "${sym#CONFIG_}" ;;
    n) scripts/config --disable "${sym#CONFIG_}" ;;
    *) scripts/config --set-val "${sym#CONFIG_}" "$val" ;;
  esac
done < "$FRAG"
make olddefconfig
for sym in PCI PCI_MSI ACPI HOTPLUG_PCI HOTPLUG_PCI_ACPI VIRTIO_PCI; do
  grep -q "^CONFIG_$sym=y" .config || { echo "CONFIG_$sym did not stay enabled" >&2; exit 1; }
done
make -j"$(nproc)" vmlinux
cp vmlinux "$OUT/vmlinux-5.10-hotplug"
cp .config "$OUT/hotplug.config.used"
sha256sum "$OUT/vmlinux-5.10-hotplug"
