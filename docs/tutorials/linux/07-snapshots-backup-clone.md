# 07. Snapshots, backups and clones

**Goal:** roll a VM back, make a copy that survives the VM, and duplicate a VM. Uses `tut-web` on the QEMU backend.

| | Lives | Use it to |
|---|---|---|
| snapshot | with the VM | undo something quickly |
| backup | `state_dir/backups` or a path you choose | recover later |
| clone | a new VM | duplicate |

## Snapshot and roll back

```bash
fluxctl ssh tut-web -- -i $T/id "echo before > ~/marker && sync"
fluxctl snapshot tut-web --tag clean
fluxctl -o table snapshot-list tut-web
```

```console
{"ok":true,"tag":"clean"}
TAG    CREATED               SIZE_BYTES
clean  2026-12-05T20:26:47Z  435945145
```

The snapshot includes memory (`has_memory: true` in JSON output). Change something, then go back. **Stop the VM first:**

```bash
fluxctl ssh tut-web -- -i $T/id "echo after > ~/marker && sync"
fluxctl stop tut-web
fluxctl start-from-snapshot tut-web --tag clean
fluxctl ssh tut-web -- -i $T/id "cat ~/marker"       # before
```

> `start-from-snapshot` refuses a **running** or paused VM (`is running; stop it before starting it from a snapshot`).
> Releases up to 0.4.26-rc.2 returned success there and changed nothing.

Anything written after the snapshot is discarded.

**Hot-plugged devices (QEMU).** A snapshot records the VM's devices, and restoring it brings back vCPUs and memory that
were hot-added when it was taken (a later plain `start` boots the created size again). FluxVM refuses, before changing
anything, a snapshot whose data disks or NICs differ from the VM's current ones, and one taken by an earlier release
with hot-added vCPUs or memory. If QEMU still fails to load a snapshot, the disks are put back as they were and the VM
stays stopped. A VM with a hot-added virtiofs share has to be restarted before it can be snapshotted.

```bash
fluxctl snapshot-delete tut-web --tag clean           # {"ok":true,"deleted":"clean"}
```

### If you use the `flux-vm` backend or jailed Firecracker

From the 0.4.26-rc.2 release notes:

- A `flux-vm` VM that was started from a snapshot with an earlier release may keep its **only copy of recent writes** in
  `snapshots/<tag>/snap.rootfs` (warm sandbox slots included). Copy that file over the stopped VM's disk **before**
  deleting the snapshot.
- In this release, a successful start-from-snapshot replaces the VM's disk with a copy of the snapshot's disk.

## Backup and restore

```bash
fluxctl backup tut-web --name first
fluxctl backups
```

On a running VM this took about 50 seconds on the slow test disk:

```json
{
  "name": "first.qcow2",
  "vm_name": "tut-web",
  "path": "/home/you/fluxvm-tutorial/state/backups/first.qcow2",
  "size_bytes": 1939406848,
  "live": true,
  "quiesced": false
}
```

`quiesced: false` means the guest filesystems were not frozen (that needs the guest agent): treat such a backup like a
disk after a power cut. For a clean one, stop the VM first. Options: `--dest PATH`, `--compress`, `--all-disks` (root and
data disks into a directory) and `--quiesce auto|required|never`. These options were **not run while writing this**.

Restore needs a stopped VM, and the backup name **including `.qcow2`**:

```console
$ fluxctl restore-backup tut-web first.qcow2
Error: stop the VM before restoring a backup (status is Running)
$ fluxctl stop tut-web
$ fluxctl restore-backup tut-web first.qcow2
{"vm_id":"8950977b-...","backup":"first.qcow2","restored":["root"],"skipped":[]}
$ fluxctl start tut-web
```

A marker file changed after the backup was back to its old contents.

```bash
fluxctl backup-delete first.qcow2                     # {"ok":true,"deleted":"first.qcow2"}
```

A backup stored on the same disk as the VM does not protect against that disk failing. Copy it elsewhere. For scheduled
snapshots (label `fluxvm.io/snapshot-every=6h`) and restore testing see `fluxctl backup --help` and
[backup verification](../../backup-verify.md) (**not run while writing this**).

If you ran jailed Firecracker with `jailer.chroot_base_dir` on a different filesystem from `state_dir` before
0.4.26-rc.2, those backups and clones contain nothing the guest wrote. Take new ones.

## Clone

The source must be stopped. The clone is created **and started**.

```bash
fluxctl stop tut-web
fluxctl vm clone tut-web tut-copy
fluxctl get tut-copy
```

The clone booted with hostname `tut-copy`, a copy of the disk and a new MAC address, with the same labels.

The clone's port forwards get **host ports of their own** (the next free ones above the source's), so both can run.
`fluxctl get tut-copy` shows them under `request.network.forwards`. Up to 0.4.26-rc.2 the clone kept the source's ports
(here `127.0.0.1:47722`) and `tut-web` could not start beside it.

```bash
fluxctl delete tut-copy
fluxctl start tut-web
```

## Fork (flux-vm only)

`fluxctl vm fork` turns one running VM into several running copies. It needs the `flux-vm` backend with the in-tree KVM
engine:

```console
$ fluxctl vm fork tut-web
Error: fork supports the flux-vm backend only (backend=Qemu)
```

**A successful fork was not run while writing this.** See [fork and restore](../../fork-and-restore.md).

## Hibernate

Save a QEMU VM's memory and stop it; `start` resumes where it was.

```bash
fluxctl hibernate tut-web        # status: stopped, no pid
fluxctl start tut-web
```

A file kept in `/dev/shm` (memory only) was still there after resuming. See [hibernation](../../hibernation.md).

## What can go wrong

| You see | Fix |
|---|---|
| `snapshot 'backup-...' failed, and the VM also failed to resume afterward` | `fluxctl resume` it, then retry or back up while stopped. Releases up to 0.4.26-rc.2 gave saving the memory 120 s, so a slow disk could leave the VM paused (`QMP cont timed out`). |
| `stop the VM before restoring a backup` | `fluxctl stop` first |
| `backup "first" not found` | use the full name from `fluxctl backups`, with `.qcow2` |

Next: [backends](08-backends.md).
