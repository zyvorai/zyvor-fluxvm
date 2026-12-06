# 03 Lifecycle

**Goal:** run a VM day to day. This uses the `dev` VM from [chapter 02](02-first-vm.md).

## Pause, stop, start

```bash
fluxctl pause dev            # vCPUs frozen, memory stays resident
fluxctl resume dev
fluxctl stop dev             # disk kept
fluxctl start dev            # boots again
fluxctl restart dev
fluxctl wait dev --for running
```

Each prints the VM record as JSON. `wait` prints one line:

```console
{"id":"<id>","reached":"running","status":"running"}
```

`wait` takes `--for running|stopped|paused|failed|ip|agent` and `--timeout` seconds (default 120). A VM that is "running"
may not have reported an address yet, notably right after `restart`: before `ssh`, use `wait dev --for ip` (and allow a
few more seconds for the SSH server). `ssh` refuses a paused or stopped VM and says which command brings it back. Builds
up to 0.4.26-rc.2 have no `--for ip`, and their `ssh` hangs on a paused VM.

## Look at it

```bash
fluxctl -o table list          # also -o wide, and the default JSON
fluxctl status dev             # one VM's record
fluxctl status                 # a host panel
fluxctl label dev env=demo     # `env-` removes it; `fluxctl list -l env=demo` filters
fluxctl find dev
```

```console
machine  dev  running · 192.168.64.2 · vz
         open: fluxctl get dev
```

Live usage:

```bash
fluxctl top --once -o table
```

```console
3 VMs, 2 running; host memory 3984 MiB free of 16384 MiB
NAME                   STATUS    VCPU     CPU%               MEMORY    DISK I/O         NET
micro                  running      2      1.9       133 / 1024 MiB       0 B/s           -
dev                    running      2      1.1       118 / 2048 MiB       0 B/s           -
```

## Events

One feed for lifecycle and audit events:

```bash
fluxctl events --source vm --limit 8 -o table
fluxctl events --follow --vm dev         # --follow not run while writing this
```

```console
2026-12-05 20:19:59Z  vm             VM <id> was paused
2026-12-05 20:19:59Z  vm             VM <id> was resumed
2026-12-05 20:20:09Z  vm             VM <id> stopped
2026-12-05 20:20:09Z  vm             VM <id> started
```

The serial console is written to `console.log` in the VM's workspace (the `log_path` field of the record).
`fluxctl serial dev` attaches to it interactively (`Ctrl-]` detaches). **Not run while writing this.**

## Disks

`disk list` shows the root disk and data disks. Growing the root disk and adding a data disk while the VM is stopped:

```bash
fluxctl stop dev
fluxctl disk attach dev data --size-gib 1
fluxctl disk resize dev root --size-gib 8
fluxctl -o table disk list dev
fluxctl start dev
fluxctl ssh dev -- 'lsblk -o NAME,SIZE,TYPE,MOUNTPOINTS'
```

```console
NAME  BUS     FORMAT  SIZE_BYTES  ALLOCATED
root  virtio  raw     8589934592  2032693248
data  virtio  raw     1073741824  0

NAME     SIZE TYPE MOUNTPOINTS
vda        8G disk
├─vda1   7.9G part /
└─vda15  127M part /boot/efi
vdb      900K disk
vdc        1G disk
```

Debian grew its root file system at boot. `vdc` is the new data disk, unformatted; `vdb` is the cloud-init seed. Sizes
only grow. `disk detach` removes a data disk (not run while writing this).

## Protect, see disk use, clean up

```bash
fluxctl protect dev
fluxctl delete dev
```

```console
protected dev
Error: DELETE /v1/vms/<id>: 409 Conflict: VM dev is protected from deletion (fluxvm.io/protected=true). Remove the protection first with `fluxctl unprotect dev`, then delete it.
  more: fluxctl explain VM_PROTECTED
```

(That message is from a delete through the daemon.) `fluxctl unprotect dev` removes the label; `protect --list` shows
protected VMs.

```bash
fluxctl df -v
fluxctl prune --older-than 0s          # preview only
```

```console
TYPE        TOTAL  ACTIVE         SIZE    RECLAIMABLE
VMs             2       0     13.6 GiB 13.6 GiB (100%)
Branches        1       -      1.2 GiB              -
Images          -       -      4.7 GiB              -

VM                       STATUS            DISK        OTHER
warm-48aabb69bf          stopped        1.9 GiB      5.9 GiB
dev                      stopped        1.9 GiB      3.9 GiB
```

```console
Would delete 4 VM(s), about 25.5 GiB freed. Nothing was deleted; add --yes to do it.
```

`prune` never touches running or protected VMs, and defaults to VMs older than 7 days. `--yes` was **not run while
writing this**. Delete one VM with `fluxctl delete NAME`. More: [housekeeping](../../housekeeping.md).

## What can go wrong

| Symptom | Cause and fix |
|---|---|
| A VM shows `failed` | `fluxctl get NAME` and read `error`. Fix the cause, then `fluxctl start NAME` (that recovered a port clash here) |
| `Error: VM has no guest_ip yet` | It is still booting; try again |
| `this command is not available with --server` | `exec`, `ping`, `copy-*` and some others run only on the daemon's own Mac |
| Disk use looks too high | Disks are APFS clones that share blocks; `df -v` and Finder count differently |

Next: [04 Guest access and shared folders](04-guest-access-and-sharing.md)
