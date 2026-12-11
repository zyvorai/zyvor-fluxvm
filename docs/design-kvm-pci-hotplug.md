# Hot attach and detach of data disks on the in-tree KVM engine

Status: design. Cold attach (stop the VM, attach, start) is done: see `design-kvm-data-disks.md`. This page is the plan
for attaching and detaching a disk while the VM runs, which QEMU does through QMP and PCI hotplug.

## Why it is not a small change

The in-tree VMM gives the guest its disks as virtio-mmio devices, announced on the kernel command line
(`virtio_mmio.device=<size>@<base>:<irq>`). Linux reads that line once, at boot. Nothing tells a running guest that a new
mmio device exists, and the `virtio_mmio` driver has no runtime registration. A running guest only learns about new
hardware through a bus that has a hotplug protocol: ACPI hotplug or PCIe native hotplug on PCI.

## What the tree has, and what the guest kernel lacks

- `acpi.rs` writes RSDP, XSDT, FADT, MADT, MCFG and a DSDT with `\_SB.PCI0` (`PNP0A08`) and an ECAM window. This is
  most of the host bridge a hotplug controller hangs from.
- `pci.rs` is a stub: one config space, `00:01.0`, a virtio-net alias of the mmio window, behind `--pci`. There is no
  BAR sizing for more than one device, no MSI-X routing and no virtio-pci transport for block.
- `hotplug.rs` has CPU hotplug planning and a disk path check that attaches nothing.
- **The guest kernels in use (`vmlinux`, `vmlinux-5.10.225-no-acpi`, Firecracker-style 5.10.225 builds) contain none of
  `virtio_pci`, `acpiphp` or `pciehp`** (no such strings in either image). A guest that can take a hot-added disk needs a
  kernel with `CONFIG_PCI`, `CONFIG_PCI_MSI`, `CONFIG_ACPI`, `CONFIG_HOTPLUG_PCI`, `CONFIG_HOTPLUG_PCI_ACPI` and
  `CONFIG_VIRTIO_PCI`. Hot attach is therefore a property of a guest kernel profile, not only of the VMM.

## Choice: ACPI hotplug (acpiphp), as Cloud Hypervisor does

| | ACPI hotplug | PCIe native hotplug |
|---|---|---|
| Guest driver | `acpiphp` | `pciehp` |
| VMM work | PCI hotplug controller registers, DSDT slot methods, a GPE and the SCI | PCIe root ports with slot capabilities, hotplug interrupt through MSI |
| Reuses | the DSDT, FADT and MCFG already written | little |
| Risk | AML correctness (needs `iasl` to check) | root-port emulation is larger |

ACPI hotplug first. PCIe native hotplug can follow if a guest has `pciehp` but not `acpiphp`.

## Stages

Each stage is its own PR and is live-tested on the demo host before merge, as for cold attach.

1. **Guest kernel profile.** A documented, reproducible kernel config with PCI, MSI, ACPI, ACPI PCI hotplug and
   virtio-pci, built in CI next to the current one. Check: the guest boots on the existing mmio devices unchanged, and
   `lspci` shows the host bridge.
2. **A real PCI bus.** Replace the one-device `PciEcam` with a bus holding several functions: per-device config space,
   BAR allocation and sizing, command register, capability lists, MSI-X tables with KVM irqfd and GSI routing. Check:
   unit tests on config space and BAR probing; live: the existing virtio-net alias still works.
3. **virtio-pci transport for block.** Common, notify, ISR and device config capabilities over the existing virtqueue
   code (the mmio transport and this one share a `VirtioTransport` trait instead of copying the queue logic).
   Check: a guest with the new kernel boots with its root or a data disk on virtio-pci, reads and writes it, and the
   snapshot pre-copy and dirty tracking still see every write.
4. **ACPI hotplug controller.** Slot registers (present, insert, eject, status), DSDT methods `_STA`, `_EJ0`, `_SUN`
   per slot, a GPE `_Exx` that notifies the slot, the GPE0 block in the FADT, and the SCI interrupt. Check: AML
   disassembles cleanly with `iasl`; live: a slot added at runtime appears in the guest.
5. **Control path.** `hotplug add disk` and `remove` in the VMM control API; the scheduler's flux-vm disk operations
   take that path when the VM is running and its guest kernel profile supports it, and keep the "stop the VM first"
   error otherwise. Detach waits for the guest's eject acknowledgement and times out with a clear message when the
   guest does not release the disk (a mounted filesystem keeps it busy, as with QEMU).
6. **Snapshot and restore with PCI devices.** Config space, MSI-X state and the slot bitmap go in the vmstate; restore
   rebuilds the bus before the vCPUs resume. Fork and clone follow the same copy rules as cold data disks.

## Tests that must exist before this is called done

- Attach and detach 100 times in a loop under a writer, with no leak of fds, irqfds or GSIs.
- Attach during a snapshot and snapshot during an attach (the second waits or refuses; neither corrupts the other).
- Detach of a disk the guest has mounted fails and leaves the disk usable.
- Guest kernel without hotplug support: the API refuses with the cold-attach message.
- Seccomp allowlist covers every syscall the new paths make (checked with the live run, not only by reading).

## Not in this plan

Hot attach of network, vsock and balloon devices, memory hotplug, aarch64 (no ACPI hotplug path chosen there), and
Windows guests (`pci.rs` already says Cloud Hypervisor stays the Windows VMM).
