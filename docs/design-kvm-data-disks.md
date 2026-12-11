# Data disks on the in-tree KVM engine (design)

Status: design and stage 1 in progress. Today `fluxctl disk attach|resize|detach|list` fail for a `flux-vm` VM with
"disk operations are supported for the QEMU and vz backends only" (`qemu_vm_for_disks` in the scheduler). QEMU gets live
hot-add through QMP; the in-tree VMM has no equivalent. This page records what exists, what has to change and the one
limit that cannot be removed.

## What exists

- Hypervisor: one virtio-blk device (`MMIO_BLK_WINDOW`, IRQ 6) for the root disk. `config.rs` parses `--extra-disk` and
  `hotplug.rs` has `hotplug_disk_path`, but nothing attaches a second device: `HotplugDisk` only validates a file.
- Devices are advertised to the guest on the kernel command line (`virtio_mmio.device=<size>@<base>:<irq>`, `boot.rs`).
  There is no ACPI or PCI, so the guest discovers devices **at boot only**. The virtio-mmio driver has no runtime
  rescan.
- Scheduler: all disk operations go through `qemu_vm_for_disks`, which rejects anything but QEMU (and `vz`, separately).
- Snapshots store each virtio device's state (`kvm_snap::restore_virtio`) and match it to a live device **by
  `device_id`**, so two block devices would both restore into the first one.

## The limit: no live attach

Without a firmware or hotplug controller the guest cannot learn about a device added after boot. So on this engine:

| Operation | Stopped VM | Running VM |
|---|---|---|
| attach | yes (stage 2) | refused with a clear error ("stop the VM; the in-tree engine attaches disks at boot") |
| detach | yes (stage 2) | refused, same reason |
| resize (grow) | yes, the image is extended; the guest grows the filesystem itself (`resize2fs`) | refused |
| list | yes | yes |

Live attach would need a guest-side cooperating component (the guest agent writing a new `virtio_mmio` cmdline device
is not possible at runtime on current kernels), or a PCI/ACPI hotplug implementation. Neither is in scope here.

## Stages

1. **Hypervisor: N block devices at boot.**
   - `--extra-disk <path>` (repeatable, at most 8) and `BootConfig.extra_disks`.
   - Window `MMIO_WINDOW + MMIO_LEN * (5 + i)`, IRQ `10 + i`, one `BlockBackend` each, announced on the command line,
     irqfd registered, serviced by `QueueService` (`Dev::ExtraBlk(i)`).
   - Snapshot state: extra devices are dumped after the standard ones and restored by `(device_id, ordinal)` instead of
     `device_id` alone. Old snapshots have one block device, so they restore exactly as before.
   - Dirty tracking and the snapshot pre-copy apply to every disk (each `BlockBackend` tracks its own writes).
   - Tests: unit tests for window/IRQ layout and ordinal restore; live: a guest with a second disk sees `/dev/vdb`
     and can write and read it back.
2. **Scheduler/API: cold attach, detach, resize, list for `flux-vm` VMs.**
   - Data disks are raw sparse files under the instance directory, recorded in the VM request and passed as
     `extra_disks` at boot. Names, sizes and read-only flags follow the existing `VmDiskInfo`.
   - `qemu_vm_for_disks` becomes a backend dispatch; the running-VM error above is returned by the flux-vm path.
3. **Snapshots, clone, fork and delete with data disks.** A snapshot copies every data disk with the same pre-copy
   path as the root; clone and fork copy or reflink them; delete removes them. Until this lands, snapshot, clone and
   fork of a VM that has data disks are refused rather than silently dropping the disks.

Each stage is its own PR and is live-tested on the demo host before merge.
