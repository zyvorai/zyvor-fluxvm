# 06. Disks

**Goal:** add a data disk to a running VM, grow disks, limit I/O and remove disks. Uses `tut-web`.

## List

```bash
fluxctl disk list tut-web
```

A fresh VM has one disk, `root`, on the `virtio` bus, qcow2, with its virtual `size_bytes` and the space really used,
`allocated_bytes`.

## Attach a data disk (hot)

```bash
fluxctl disk attach tut-web data1 --size-gib 2
```

The disk appears on the `scsi` bus. In the guest it showed up as `/dev/sda`:

```bash
fluxctl ssh tut-web -- -i $T/id "lsblk; sudo mkfs.ext4 -q /dev/sda; sudo mkdir -p /mnt/data; sudo mount /dev/sda /mnt/data; df -h /mnt/data"
```

Check `lsblk` before formatting: device names are the guest's choice, and `mkfs` destroys whatever is there.

Other sources, from `--help` (**not run while writing this**):

```bash
fluxctl disk attach tut-web imported --path /path/to/existing.qcow2    # detach leaves the file in place
fluxctl disk attach tut-web scratch --backing /path/to/shared.qcow2    # new overlay; the base is not written
fluxctl disk attach tut-web fast --size-gib 10 --bus virtio-blk --cache none --aio native --iothread
```

## Grow

```bash
fluxctl disk resize tut-web data1 --size-gib 3      # the guest saw 3G at once
fluxctl ssh tut-web -- -i $T/id "sudo resize2fs /dev/sda"
fluxctl disk resize tut-web root --size-gib 10      # the guest saw vda grow to 10G
```

`resize2fs` grew the mounted ext4 filesystem online; `df` then showed 2.9G. After growing
`root`, the block device was larger at once, but the filesystem stayed at its old size; cloud images normally grow it on
the next boot, or you can use `growpart` and `resize2fs`.

Disks only grow:

```console
$ fluxctl disk resize tut-web root --size-gib 8
Error: disk "root" is already 10737418240 bytes; resize only grows
```

## Limit I/O

```console
$ fluxctl disk throttle tut-web data1 --iops-total 500
{"name":"data1","throttle":{"iops_total":500}}
```

Other limits: `--iops-read`, `--iops-write`, `--bps-total`, `--bps-read`, `--bps-write`, `--iops-total-max`,
`--bps-total-max`, `--burst-seconds`. Running `throttle` with no limit flags lifts them all. The limit was accepted; its
effect on guest throughput was not measured.

## Detach

Unmount inside the guest first.

```console
$ fluxctl ssh tut-web -- -i $T/id "sudo umount /mnt/data"
$ fluxctl disk detach tut-web data1
{"ok":true,"detached":"data1"}
```

**Detaching a disk that FluxVM created deletes its file.** Back it up first if you care about the contents
(`fluxctl backup --all-disks`, [chapter 07](07-snapshots-backup-clone.md)).

## Storage backends

The default stores disks as files under `state_dir`. Other storage backends are described in
[Operations: storage backends](../../operations.md#storage-backends) (**not run while writing this**).

## What can go wrong

| You see | Fix |
|---|---|
| `resize only grows` | create a smaller disk and copy the data instead |
| new disk missing in the guest | check `lsblk`; the guest needs the virtio-scsi driver (cloud images have it) |
| the host disk fills up | qcow2 files grow as the guest writes; watch `allocated_bytes` and `fluxctl df` |

Next: [snapshots, backups and clones](07-snapshots-backup-clone.md).
