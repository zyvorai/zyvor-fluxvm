# 06 Snapshots, clone, branch and fork

**Goal:** save a running VM, roll it back, and make copies of it. (Agent-session **rewind** is in
[chapter 15](15-ai-agents.md#agent-sessions-rewind-and-fork).)

| You want | Use | Copies memory? | Needs unlocked screen? |
|---|---|---|---|
| a point to return to | `snapshot`, then restore | yes | restore only |
| a new VM from a disk | clone | no (cold boot) | no |
| a named checkpoint you can start many VMs from | `branch` | yes | start only |
| several running copies, now | `fork-vm` | yes | yes |

Saving works with the screen locked. Anything that **restores** memory does not.

## Snapshot and restore

Start a process that keeps writing, so you can prove memory came back:

```bash
fluxctl run --keep --name dev -- 'echo before > /var/tmp/marker; nohup sh -c "while :; do date +%s >> /dev/shm/tick; sleep 1; done" >/dev/null 2>&1 </dev/null &'
fluxctl snapshot dev --tag s1
fluxctl ssh dev -- 'echo after > /var/tmp/marker'
fluxctl stop dev
```

```console
{ "ok": true, "tag": "s1", "memory": true }
```

Restore onto the **stopped** VM:

```bash
fluxctl start-from-snapshot dev --tag s1
```

The REST equivalent is `POST /v1/vms/<id>/restore {"tag":"s1"}`. After SSH answers:

```console
$ fluxctl ssh dev -- 'cat /var/tmp/marker; a=$(tail -1 /dev/shm/tick); sleep 3; b=$(tail -1 /dev/shm/tick); echo "tick $a -> $b"'
before
tick 1796502605 -> 1796502608
```

The disk is back to `before`, and the loop is still running: nothing rebooted.

```console
$ fluxctl -o table snapshot-list dev
TAG                                  CREATED                         SIZE_BYTES
s1                                   2026-12-05T20:29:59.298079729Z  3393327113
auto-before-restore-20261205-203001  2026-12-05T20:30:01.776607152Z  3221356544
```

FluxVM saved an `auto-before-restore-…` snapshot of the disk for you before overwriting it. Remove snapshots with
`fluxctl snapshot-delete dev --tag s1` (**not run while writing this**).

With the screen locked, restore is refused and your disk is left alone:

```console
{"error":"restoring snapshot \"s1\" failed; the VM's disk is as it was before and the snapshot is kept, so the VM can be started normally: restoring saved VM state needs an unlocked login session and this Mac's session is locked; unlock it (or enable automatic login) and retry, and run `fluxctl mac host headless-check` to see what to change. If the check is wrong for this Mac, set FLUXVM_SKIP_SESSION_CHECK=1 on the daemon to skip it","code":"BAD_REQUEST"}
```

## Clone

```bash
fluxctl stop dev
fluxctl clone-vm dev dev-copy          # or: fluxctl vm clone dev dev-copy
```

A clone is a new machine with the same disk contents, booted cold. Two things to know:

- **The clone comes back already running.**
- **Its port forwards get host ports of their own.** If `dev` publishes 18080, the clone publishes the next free port
  above it (see `request.network.forwards` in `fluxctl get dev-copy`), and `dev` can run beside it. Up to 0.4.26-rc.2
  the clone kept 18080 and `fluxctl start dev` failed with `Address already in use`.

A running VM cannot be cloned from its live disk. You can clone from one of its snapshots instead (REST; the CLI
`clone-vm` has no flag for it):

```bash
fluxctl ssh dev -- sync                 # flush the guest's writes first
fluxctl snapshot dev --tag s2
curl -X POST http://127.0.0.1:7788/v1/vms/<dev-id>/clone \
  -H 'content-type: application/json' -d '{"name":"dev-at-s2","snapshot":"s2"}'
```

Only the snapshot's **disk** is used, so it is like pulling the power at that moment. In our run a file written three
seconds before an unsynced snapshot was missing from the clone; with `sync` first it was there.

## Fork and branch

A forked child resumes with the parent's saved memory, so it needs a network of its own: `"mode": "none"`, or
`apple.usernet` without port forwards. The NAT default is refused:

```console
Error: POST /v1/vms/<id>/branches: 400 Bad Request: fork needs network mode none, or mode user with apple.usernet and no forwards: ... Create the guest with apple.usernet to make it forkable
```

Create the `micro` VM from [chapter 02](02-first-vm.md#a-vm-from-a-json-spec) (it uses `usernet`), then mark memory and
disk:

```bash
fluxctl exec micro -- sh -c 'echo in-memory > /dev/shm/m; echo on-disk > /root/d; hostname; cat /etc/machine-id'
fluxctl fork-vm micro -n 1 --prefix worker --ready agent
fluxctl exec worker-1 -- sh -c 'cat /dev/shm/m /root/d; hostname; cat /etc/machine-id'
```

```console
localhost
e43cf3131e6d420db44a33c1cdf8b2d1

in-memory
on-disk
worker-1
6f75f7497dfb45848e69f9baf8059a0d
```

The child has the parent's memory and disk but its own host name and machine ID. The fork reply lists what was reset
(`entropy`, `hostname`, `machine-id`, `ssh-host-keys`, `cloud-init`, `dhcp`, agent token and more); here it took
1.5 s in total. `--identity` (`unique` by default, `best-effort`, `preserve`), `--ready` and `--hook` are explained in
[fork and restore](../../fork-and-restore.md).

### Branches: checkpoints that outlive the VM

```bash
fluxctl branch create micro clean-base --label stage=demo      # the VM keeps running
fluxctl branch list
fluxctl delete micro
fluxctl branch start <branch-id> -n 1 --prefix job             # works after the source is gone
```

Instead of `<branch-id>`, `show`, `start`, `delete`, `diff` and `export` also take the name (`clean-base`) or the start of
the id. Builds up to 0.4.26-rc.2 need the full id.

```console
{
  "id": "<branch-id>",
  "name": "clean-base",
  "source_name": "micro",
  "labels": { "stage": "demo" },
  "vcpus": 2,
  "memory_mib": 1024,
  "state_bytes": 184553472
}
```

`branch start` brought up `job-1` in about 1.5 s, labelled `fluxvm.dev/branch` and `fluxvm.dev/forked-from`. With the
screen locked, `branch create` worked and `branch start` was refused with the unlocked-session message.

`branch show` was run; `branch delete`, `prune`, `diff`, `export` and `import` were **not run while writing this**.
`branch prune` only previews unless you add `--yes`.

## What can go wrong

| Symptom | Cause and fix |
|---|---|
| "needs an unlocked login session" | [Chapter 07](07-suspend-and-restore.md) |
| "clone needs a stopped VM" | Stop it, or clone from a snapshot |
| Restore fails with "invalid argument" on Kali or a custom kernel without USB | Create with `--no-usb-input`; see [snapshots](../../macos.md#snapshots) |
| Disk fills up | Every memory snapshot costs disk. `fluxctl df`, then delete what you do not need |

Next: [07 Suspend and restore](07-suspend-and-restore.md)
