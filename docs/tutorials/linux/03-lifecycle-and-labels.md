# 03. Lifecycle and labels

**Goal:** control VMs day to day and select them in groups. Uses `tut-web` from [chapter 02](02-first-vm.md).

## States

```bash
fluxctl pause tut-web         # status: paused (vCPUs frozen, memory kept)
fluxctl resume tut-web
fluxctl stop tut-web          # status: stopped (disk kept)
fluxctl start tut-web         # new QEMU process, new pid
fluxctl restart tut-web
fluxctl get tut-web           # the full record
fluxctl wait tut-web --for running --timeout 60
```

`wait --for` accepts `running`, `stopped`, `paused`, `failed`, `ip` or `agent`. `running` only means the VMM runs: before
`ssh`, wait for `ip` (running, with a guest address or a loopback forward of port 22). `ssh` refuses a paused or stopped
VM and names the command that brings it back. Builds up to 0.4.26-rc.2 have neither. It exits non-zero on timeout:

```console
$ fluxctl wait tut-web --for agent --timeout 5
Error: timed out after 5s waiting for agent (status=running)
```

`fluxctl kill <vm>` force-kills the VMM process; the record becomes `stopped`. Use it when a normal `stop` does not work.

## Labels and selectors

```bash
fluxctl label tut-web env=dev team=core     # set
fluxctl label tut-web team-                 # remove; prints the whole record
fluxctl list -l env=dev
fluxctl list -l env=prod                    # prints []
```

Selectors can combine terms, for example `-l 'env=dev,team!=core,gpu'` (the last term means "has the label").

Bulk operations take the same selector:

```console
$ fluxctl stop -l env=dev
[{"id":"8950977b-...","name":"tut-web","ok":true,"status":"stopped"}]
$ fluxctl start tut-web
```

Bulk `stop` runs without confirmation. Bulk `delete` needs `--yes`; without it, it refuses and names the VMs
(`refusing to delete N VM(s) matching "..." without --yes: ...`).

## Rename

```bash
fluxctl vm rename tut-web tut-www
fluxctl vm rename tut-www tut-web
```

## Protect

```console
$ fluxctl protect tut-web
protected tut-web
$ fluxctl delete tut-web
Error: VM tut-web is protected from deletion (fluxvm.io/protected=true). Remove the protection first with `fluxctl unprotect tut-web`, then delete it.
  more: fluxctl explain VM_PROTECTED
$ fluxctl protect --list
NAME                     STATUS     ID
tut-web                  running    8950977b-...
```

`unprotect`, `df`, `prune` and `top` go through the daemon ([chapter 10](10-daemon-api-studio.md)). If one of them says
it cannot reach it, start the daemon or add `--server http://127.0.0.1:47788`:

```bash
fluxctl --server http://127.0.0.1:47788 unprotect tut-web
```

## Expire and prune

Give a VM a lifetime with `"ttl_seconds": 3600` in the spec. The record shows `expires_at`, and a running daemon deletes
the VM after that time.

`prune` removes stopped VMs. It previews first:

```console
$ fluxctl prune --older-than 0s
VM                       STATUS        AGE         SIZE
old1                     stopped        0d     28.1 MiB

Would delete 1 VM(s), about 28.1 MiB freed. Nothing was deleted; add --yes to do it.
$ fluxctl prune --older-than 0s --yes
...
Deleted 1 of 1 VM(s), about 28.1 MiB freed.
```

The default `--older-than` is 7 days. `--failed` also removes failed VMs, and `-l` limits by label. Running and protected
VMs are not touched.

## Templates and sizes

Save a spec under a name and create VMs from it:

```bash
fluxctl vm-template save web-small --spec $T/vm.json
fluxctl -o table vm-template list
fluxctl vm-template create web-small web-2
fluxctl vm-template delete web-small
```

```console
NAME       BACKEND  VCPUS  MEMORY_MIB  DESCRIPTION
web-small  qemu     2      1024        -
```

A template keeps the whole spec, **including `ttl_seconds` and host port forwards**. Two running VMs cannot share a host
port, so with the forward in `vm.json` either stop `tut-web` first or save the template from a spec without forwards.
(The commands above were run with a different, forward-free spec.)

`fluxctl instancetype ls` lists built-in size classes (for example `medium`: 2 vCPUs, 4 GiB). Use one with
`fluxctl create --spec spec.json --instancetype medium`; it replaces the spec's vCPUs and memory. **Creating with
`--instancetype` was not run while writing this.**

## Autostart

```console
$ fluxctl enable tut-web
{"ok":true,"enabled":true}
$ fluxctl disable tut-web
{"ok":true,"enabled":false}
```

An enabled VM is started when `fluxctl serve` starts. **That start-up behaviour was not run while writing this.**

## History

```console
$ fluxctl -o table events --source vm --limit 3
2026-12-05 20:43:26Z  vm             VM ee3dc164 stopped
2026-12-05 20:43:26Z  vm             VM tut-pool-pool-d21e8e42-... was removed
2026-12-05 20:43:26Z  vm             VM 8950977b: snapshot delete (tag clean)
```

## Delete

```bash
fluxctl delete web-2
fluxctl delete -l env=scratch --yes
```

Deleting removes the VM's disks and its snapshots. Backups are separate files
([chapter 07](07-snapshots-backup-clone.md)).

## What can go wrong

- **`create` or `start` fails with `QEMU exited during startup`.** The message ends with the last lines of the VM's
  log, for example `Could not set up host forwarding rule` when a forwarded host port is already in use. Fix the cause
  and run it again. Releases up to 0.4.26-rc.2 reported `running` here and `get` kept saying so: check with
  `ps -p <pid>` and `fluxctl logs <vm>`.
- **A VM left in `creating` or `failed`** can be removed with `fluxctl delete`. Starting the daemon also rolls back
  operations that were interrupted.
- **`no VM with id, name, or id prefix`**: the message ends with where it looked. With `--server` or a context that is the
  daemon; otherwise the state directory of `--state-dir`, `FLUXVM_STATE_DIR` or your config (`FLUXVM_CONFIG`).

Next: [guest access](04-guest-access.md).
