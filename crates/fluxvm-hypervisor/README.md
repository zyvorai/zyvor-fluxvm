# FluxVM Hypervisor

The in-tree KVM virtual machine monitor, in Rust: a small, Firecracker-class VMM for Linux microVMs. FluxVM uses it for
`backend: "flux-vm"` with `fluxvm_engine = "kvm"` (see [Native KVM, no QEMU](../../docs/native-kvm-no-qemu.md)); the default
engine runs a Firecracker child instead.

## What it can and cannot speed up

| Layer | Where the in-tree VMM helps |
|---|---|
| Guest CPU after boot | Neither. Both use KVM VT-x / AMD-V. Same silicon. |
| Cold boot + memory overhead | Yes, if you skip BIOS/UEFI, PCI, VGA, USB, floppy, ACPI bloat. |
| Device I/O | Yes, with virtio + optional vhost-net, not emulated e1000/IDE. |
| Pure software CPU emulation | **No.** Do not write a CPU emulator. |

## Requirements

- Linux x86_64, `/dev/kvm`, Intel VT-x or AMD-V
- A guest kernel with virtio-mmio; `CONFIG_EFI_PARTITION` to boot a GPT-partitioned image
- A raw disk, 512-byte aligned (qcow2, VMDK and VHDX are refused)
- Windows guests: prefer Cloud Hypervisor. `--guest windows --firmware … --pci` exists, but full virtio-pci BARs are follow-up work

## Build and run

```bash
cargo build -p fluxvm-hypervisor --release
sudo target/release/fluxvm-hypervisor \
  --memory-mib 512 --cpus 1 \
  --kernel /path/to/vmlinux \
  --disk /path/to/rootfs.ext4 \
  --cmdline "console=ttyS0 root=/dev/vda rw"
# virtio_mmio.device=… entries are appended automatically
```

Useful flags: `--max-cpus`, `--vsock-cid` / `--vsock-uds`, `--no-balloon`, `--no-rng`, `--no-acpi`, `--pci`, `--jailer`,
`--gdb ADDR:PORT` (register and memory reads, software breakpoints, break-in; no writes or single-step).

## What works

- **Boot:** PVH (preferred; the kernel builds its own page tables), with a direct 64-bit ELF/bzImage fallback; Firecracker-style e820/memmap.
- **CPU:** CPUID, boot MSRs, FPU, LAPIC lint, TSC-deadline, SMP (below).
- **Devices (virtio-mmio):** net, blk, vsock, balloon, rng, plus a 16550 serial port, all on `KVM_IRQFD`. A guest notify
  from any vCPU wakes a dedicated worker thread (`KVM_IOEVENTFD`), which also serves the host end of vsock.
- **Host I/O:** TAP userspace net, optional `/dev/vhost-net`, token-bucket `--net-mbit-limit` / `--blk-mbit-limit`.
- **Firmware extras:** minimal ACPI plus PVH `rsdp_paddr`, optional `--pci` ECAM, `--jailer` / `FLUXVM_JAILER`.
- **Control:** UDS JSON API, pause/resume, seccomp, gdbstub, `FLUXKVM1` v5 snapshots of all vCPUs.

## SMP and CPU hotplug

One KVM vCPU per `--cpus`, each on its own thread; the guest wakes the others with INIT-SIPI-SIPI through the in-kernel
LAPIC. The guest sees one package with one thread per core.

CPU hotplug is a reservation: every vCPU up to `max_cpus` (at most 8) is created parked at boot and listed in the MP
table, and `maxcpus=<cpus>` stops Linux onlining the extra ones. The control request only does the bookkeeping and returns
the commands; the guest onlines each CPU itself (`echo 1 > /sys/devices/system/cpu/cpuN/online`).

## Snapshots

Pause stops every vCPU before a snapshot is taken, and times out with an error if one does not park. `FLUXKVM1` v5 holds
registers, MP state, XSAVE/XCRS, MSRs, LAPIC, events, debug registers, TSC, kvmclock, interrupt controllers, PIT, RAM and
the virtio queue state. The guest clock resumes from the pause instant. Files from v1-v4 load registers only, with a warning.

## Verified on real hardware

| What | How |
|---|---|
| A Linux 5.10 + systemd guest boots and its in-guest agent starts, through the production boot path and `fluxctl create` (2026-09-28) | `scripts/test-native-kvm-no-qemu.sh` |
| 2, 4 and 8 vCPUs boot, with block I/O from every CPU | `scripts/test-kvm-smp-boot.sh` (`CPUS=2\|4\|8`) |
| Guest-visible topology at 1, 2, 4 and 8 vCPUs; the AMD CPUID path with a spoofed vendor on an Intel host | `scripts/test-kvm-topology.sh`, `scripts/test-kvm-topology-amd-spoof.sh` |
| CPU hotplug 2 to 4 vCPUs | `scripts/test-kvm-hotplug.sh` |
| Pause, snapshot and restore | `scripts/test-kvm-pause-smoke.sh`, `scripts/test-kvm-snapshot-progress.sh` |
| Guest networking: DHCP, ping, TCP | `scripts/test-kvm-net.sh` |

## Known limitations

- Snapshot restore is for the same host class only (no CPUID/MSR normalisation across CPU models). Virtio device state is a
  queue watermark, so treat a restore as high-fidelity, not bit-exact. Firecracker remains the production snapshot format.
- The block device uses split virtqueues with direct raw-sector I/O and refuses indirect descriptors and malformed or cyclic chains.
  Guest FLUSH calls `sync_data` on the backing file.
- A requested disk, TAP or vsock device that fails to initialize fails VM creation.
- Without `CONFIG_EFI_PARTITION` a guest cannot find the root partition of a GPT image. Check with `nm vmlinux | grep efi_partition`.
- Without `--pci`, the microVM command line defaults to `pci=off`.
- AMD-specific MSRs, cache/TLB leaves, errata and power management have not been checked on AMD hardware.
- virtio-fs, live migration and disk hotplug exist (H4 in [NEXT-FEATURES](../../docs/NEXT-FEATURES.md)); Cloud Hypervisor is
  still preferred for production shared-filesystem work.

**Changing the jailer:** `--jailer` and seccomp are applied together, so any syscall the jailer adds must be added to
`seccomp.rs`'s allow list in the same change. `cargo test` alone does not catch a gap.

## More

Design and implementation notes (SMP root causes, pause barrier, virtio servicing): [DESIGN.md](DESIGN.md). Density:
[kvm-density.md](../../docs/kvm-density.md). Gaps: [agent-sandbox-gaps.md](../../docs/agent-sandbox-gaps.md).

Study before reinventing: [Firecracker](https://github.com/firecracker-microvm/firecracker) (Linux microVMs),
[Cloud Hypervisor](https://github.com/cloud-hypervisor/cloud-hypervisor) (Windows, PCI, migration),
[rust-vmm](https://github.com/rust-vmm).
