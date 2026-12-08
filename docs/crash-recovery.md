# Crash-safe VM lifecycle

What happens to a VM operation when the daemon dies in the middle of it, and
how the next start cleans up. Everything here was written against the code in
`crates/fluxvm-storage`, `crates/fluxvm-scheduler` (`journal.rs`, `recovery.rs`,
`idempotency.rs`) and `crates/fluxvm-api` (`idempotency.rs`).

## Status: read this first

| Piece | State |
|---|---|
| Durable writes, journal, `OpGuard`, rollback, orphan sweep, idempotency store and middleware | Implemented and type-checked. Unit tests pass (journal, name-ownership checks, start-time parsing, key hashing). |
| End to end behaviour with a real daemon SIGKILLed mid-operation | `scripts/test-crash-recovery.sh --fork-spec` on a Linux KVM host (kernel 7.0, 2026-12-04): 26 passed, 0 failed, 0 skipped. Fork is covered by one run with one kill point (right after the intent), with a `flux-vm` parent on the in-tree KVM engine. |

For what the script does not cover, treat the guarantees below as the design
and the code's intent, not as measured behaviour.

## Durable writes

`fluxvm_storage::write_durable(tmp, dest, bytes)` writes `bytes` to `tmp`,
`fsync`s the file, renames it over `dest`, then `fsync`s the parent directory.
After it returns the new contents survive power loss or a kernel crash, and a
reader never sees a half-written file. It is used for:

- `vms.json` (every store mutation),
- the quota ledger `quotas.json`,
- every operation intent in the journal,
- every stored idempotent response.

The delete intent (`begin_delete`) does the same sequence inline. A torn
`*.json.tmp` file left by a crash is never read: listings only match the final
`*.json` names.

## The operation journal

Directory: `<state_dir>/journal/`.

`delete()` removes the VM record before it reclaims what the record points at
(workspace, jail tree, LVM snapshot). A crash in between would leave resources
nothing names. So:

- **Delete intent**, `delete-<vm_id>.json`: workspace, optional jail path,
  optional LVM LV, and from the record the name, tenant, backend, storage kind,
  disk, image and Pod UID (not the create request, which can carry secrets).
  Written (durably) after the "still alive" check and before
  the record is removed. `finish_delete` clears it once cleanup is done.
  `reconcile()` rolls any leftover intent forward (`replay_pending_deletes`):
  - record still present (the crash came before it was removed): the whole
    delete runs again. If the VM has been protected since, the intent is
    dropped and the VM kept.
  - record gone: the same reclaim `delete()` runs after removing the record:
    network and egress policies and dataplane state, the Pod identity, the
    stored `vz` sign-in and MAC, the LVM LV, the `qemu-nbd` export, the Ceph
    clone, the shared-disk claim, the workspace, the jail tree and an
    unreferenced clone base. Nothing another VM record names is touched, and a
    shared-disk claim the same id now holds on another node is left alone. The
    netns, taps and cgroup are not part of it: `stop` releases them before the
    intent is written. The intent stays pending only when a directory could not
    be removed; an LVM or Ceph failure is logged, as in `delete()`.
  - A running `delete()` holds a shared `flock` on its intent, and replay skips
    an intent it cannot lock exclusively.
  - If removing the record fails, the caller gets the error and the new intent
    is cleared. An intent left by an earlier interrupted delete stays.
  - A hibernated VM cannot be imported under an id whose delete is unfinished.
  - An intent written by an older version lists only workspace, jail path and
    LVM LV. Replaying it also reclaims what the id or the workspace names
    (policies, sign-in, the `qemu-nbd` export), but not a Ceph clone, shared-disk
    claim, Pod identity or clone base.
- The `qemu-nbd` export is recognised by its command line (it names
  `<workspace>/nbd.sock`), never by the recorded pid alone.
- **Operation intents**, `<op>-<op_id>.json` for `create`, `snapshot`, `fork`
  and `restore`. Each is written before the operation allocates anything, lists
  every resource it may have allocated, and is cleared when the operation ends.

An `OpIntent` records: `op`, `op_id` (for create, the new VM's id), `vm_id` (the
VM acted on; the parent for fork and snapshot), `started_at`, `owner_pid`,
`owner_start`, `attempts` and `resources`.

Resource kinds: `workspace`, `netns` (`eph-<short id>`), `tap` (`eph<short id>`),
`lvm_lv` (`/dev/<vg>/eph-<short id>`), `ceph_clone` (`<pool>/eph-<short id>`),
`nbd_pid` (pid plus `/proc` start time), `snapshot_dir`, `fork_child` and
`temp_file` (`*.restore.tmp`). `<short id>` is the first 8 hex digits of the VM
id. Names are recorded before the allocation they describe, so a crash at any
point leaves a complete list of what could exist.

What each operation journals:

| Operation | Journaled up front | Added while running |
|---|---|---|
| create | workspace, netns or auto-named tap (not both; a user-named tap is skipped), LVM LV or Ceph clone when that storage is used (`planned_create_resources`) | `nbd_pid` once qemu-nbd is spawned |
| snapshot | `snapshot_dir` for `<workspace>/snapshots/<tag>`, only when the tag does not exist yet and the backend is not QEMU (QEMU keeps snapshots inside the disk image) | nothing |
| fork | the parent's fork snapshot dir | one `fork_child` per child, recorded before its workspace is made |
| restore | `temp_file` `<disk>.restore.tmp` | nothing |

A client disconnect does not cancel a create made over the REST API (`detach.rs`
in `fluxvm-api`), and a create holds the VM's lifecycle lock until it returns.

### OpGuard

`OpGuard` is the RAII handle for one journaled operation.

- `OpGuard::begin` durably writes the intent, stamped with this process's pid
  and its `/proc/<pid>/stat` start time.
- `record(resource)` appends a resource (durably) before it is allocated;
  recording the same resource twice is a no-op.
- `finish()` clears the intent: the operation completed, or cleaned up after
  itself.
- Dropping the guard any other way (early `?`, a cancelled future, a
  panic) rewrites the intent with `owner_pid = 0`: *abandoned*, roll back at the
  next reconcile.
- A hard crash runs neither; the intent then names a dead owner and is treated
  the same way.

Restore only calls `finish()` when the restore succeeded; a failed restore
leaves the intent abandoned so its temp file is swept.

### Owner liveness

`owner_alive(pid, start)` is false for pid 0. Otherwise it reads field 22 of
`/proc/<pid>/stat` (parsed after the last `)`, because command names can contain
spaces and parentheses) and compares it with the recorded start time, so a
reused pid does not look like the old owner. Where `/proc` has no such process
it falls back to `kill(pid, 0)` (treating `EPERM` as alive). Intents of a live
owner are skipped, so replaying on every reconcile tick is safe.

## Recovery on start (`recovery.rs`)

`reconcile()` runs `replay_pending_deletes`, then `replay_pending_ops`, then its
usual per-VM repair, and ends with `sweep_orphans`. The interval is
`reaper_interval_secs` (default 5).

### replay_pending_ops

For each intent whose owner is gone, unless a snapshot or restore is still
running on the VM (or fork child) in this daemon: those run in their own task and
finish even if the client that asked for them goes away.

- **create**: if a record exists and its status is no longer `Creating`, the
  create finished (or cleaned up itself) and only the intent is stale. Otherwise
  it kills VMM-like processes whose command line names the workspace or VM id,
  then for each journaled resource: kills the qemu-nbd pid (only if its start
  time still matches), cleans up the netns or tap, removes the LVM LV, deletes the
  Ceph clone, removes the sandbox policy, deletes the `Creating` placeholder
  through `delete()`, and finally removes the workspace.
- **snapshot** and **restore**: remove the `snapshot_dir` or `*.restore.tmp`
  file. Nothing else.
- **fork**: all or nothing, in both directions. The intent records how many
  children were wanted and how far each got (`prepared`, `restored`,
  `identity-reset`). If **every** child reached `identity-reset` and is still a
  running VM, the operation only missed its last step (answering the caller):
  the batch is **adopted**, only the parent's fork snapshot is removed, and
  `vm.fork.adopted` is audited. In every other case (a child short of
  `identity-reset`, one missing or dead, fewer recorded than wanted, or an
  intent written before phases existed) every child it started is removed
  (through `delete()` if it has a record; otherwise by killing its VMM, cleaning
  its netns and policy and removing its workspace), then the parent's fork
  snapshot.

If every step succeeded the intent is cleared. Otherwise `attempts` is
incremented and written back; after `MAX_ROLLBACK_ATTEMPTS` (5) the intent is
cleared with an error log, so a resource that can never be removed does not pin
the intent forever (it may then leak).

### resource_is_ours

A journal file is not trusted blindly. Before touching the host, every resource
is re-validated against the VM id the intent is about, and ignored (with a
warning) if it fails:

- workspace: exactly `<state_dir>/instances/<that uuid>`;
- netns: exactly `eph-<short id>`; tap: exactly `eph<short id>`;
- LVM LV: file name `eph-<short id>` directly under `/dev/<vg>/`;
- Ceph clone: `<pool>/eph-<short id>` with a plain pool name (no leading `-`);
- snapshot dir: `<that VM's workspace>/snapshots/<tag>`, tag not empty, `.` or `..`;
- temp file: ends in `.restore.tmp`, directly in that VM's workspace;
- `nbd_pid` is checked against the live process's start time at rollback.

Only processes whose `/proc/<pid>/comm` starts with `qemu`, `cloud-hyper`,
`firecracker`, `jailer`, `virtiofsd`, `swtpm` or `fluxvm` are ever killed on a
rolled-back VM's behalf.

On macOS there is no `/proc`: the lookup reads `ps` and matches only `fluxvm-vz-runner` processes whose command line
names the VM's workspace or id (a fork child's runner is stopped this way before its record is deleted, since the record
may not yet hold the runner's pid). Until this was added, a `kill -9` of the daemon mid-fork left the children's guests
running with their workspaces deleted.

### sweep_orphans

Removes things nothing accounts for. A name is "claimed" if a VM record, a
pending operation intent (its `vm_id`, `op_id` or fork children) or a pending
delete intent mentions it. Unclaimed:

| Resource | Shape considered | Grace before removal |
|---|---|---|
| Workspace | `<state_dir>/instances/<uuid>` directory with no record or intent and no VMM process referencing it | `ORPHAN_DIR_GRACE` = 1 hour since its newest modification |
| Network namespace (**opt-in**) | `eph-<8 hex>` in `/run/netns` (or `/var/run/netns`) | `ORPHAN_NET_GRACE` = 120 s of being seen unclaimed across successive sweeps |
| Tap (**opt-in**) | `eph<8 hex>` in `/sys/class/net` that has `tun_flags` (a bridge or veth with a matching name is left alone) | same 120 s |

The long directory grace exists because some paths (sandbox staging, migration
receivers) create the directory a little before their record. The same sweep
also purges expired idempotency records (see below).

Names must match the daemon's own scheme exactly. Anything else is left alone.
**The netns and tap sweeps are off by default.** They match host-wide names, so
on a host where another FluxVM daemon (or the same binary with a different state
dir, for example a test daemon) owns VMs, that daemon's live namespaces and taps
look unclaimed and would be removed. Set `FLUXVM_ORPHAN_NET_SWEEP=1` in the
daemon's environment only on a host that this one daemon owns exclusively.
Leaks in a create that crashed are still rolled back without the sweep, because
the journal records the exact resource names. Only resources whose record and
journal entry are both gone need the opt-in sweep. The workspace sweep stays on:
it only looks inside this daemon's own `<state_dir>/instances`.

This default exists because an earlier version swept host-wide unconditionally;
a test daemon with a private state dir could therefore remove a production VM's
`eph-*` namespace.

## Idempotency keys

Header `Idempotency-Key` on the four mutating VM routes:

- `POST /v1/vms`
- `DELETE /v1/vms/{id}`
- `POST /v1/vms/{id}/snapshot`
- `POST /v1/vms/{id}/fork`

Other routes ignore the header. Without the header behaviour is unchanged.

The key is 1 to 255 visible ASCII characters (0x21..0x7e); anything else is
**400**. A record is scoped by (tenant, or the authenticated caller, or
`anonymous`; method and path; key), hashed with SHA-256, so two callers using
the same key never see each other's responses. The middleware sits innermost in
the router, so the auth and tenant guards still run before a stored response is
replayed.

| Situation | Result |
|---|---|
| First request | Runs. A 2xx response is stored (fsynced) before the caller gets it. |
| Same scope, route, key and identical body, within 24 h | Stored response replayed with `Idempotent-Replayed: true`. The operation does not run again. |
| Same key, same route, **different body** | **422** |
| Same key while the first request is still running (this process) | **409** |
| Bad key | **400** |
| First attempt returned non-2xx | Nothing stored; the same key can be retried. |

Details worth knowing:

- Records live in `<state_dir>/idempotency/<hash>.json`, TTL 24 h
  (`TTL_SECS`); an expired record counts as a miss and is removed. They survive
  a daemon restart.
- The fingerprint is a hash of method, path and the exact body bytes. A
  re-serialised but semantically equal body is a different request.
- Because the route is part of the key hash, reusing a key on a *different
  route* is a fresh key, not a 422. Only a changed body on the same route is a
  conflict. (The module comment in `fluxvm-api/src/idempotency.rs` says "method,
  path or body"; the code only reaches the conflict path for the body.)
- The 409 guard is an in-memory set, so it covers one daemon process. Across a
  restart a request that was running when the daemon died has stored nothing and
  simply re-runs.
- If persisting the response fails, a warning is logged and a retry will re-run
  the request.
- Request bodies over 16 MiB are refused with 413; responses over 8 MiB are not
  recorded (the request returns 500).
- A retried delete replays its original 2xx instead of returning 404.

## scripts/test-crash-recovery.sh

Fault-injection test. It SIGKILLs the daemon while a create, delete, snapshot or
fork is in flight, restarts it, and checks that the next start converges: no
leaked taps, network namespaces, VMM processes, workspaces or journal intents.
It also checks the idempotency behaviour above.

```sh
sudo ./scripts/test-crash-recovery.sh [--image PATH] [--fork-spec FILE] [--port N] [--keep]
# FLUXVM_BIN=/path/to/fluxctl overrides the binary lookup
# FLUXVM_HYPERVISOR=/path/to/fluxvm-hypervisor overrides it for --fork-spec
```

- Needs Linux with `/dev/kvm`, root, curl and python3, and exits otherwise.
- `--image` must be a **bootable** image: the script really boots QEMU VMs from
  it. The default is `/var/lib/fluxvm/images/fluxvm-lifecycle-test.qcow2`
  (`scripts/test-lifecycle.sh` creates it).
- `--fork-spec FILE` is a create spec for a KVM-engine VM with
  `network.netns = true`; without it the fork case is skipped. The spec must
  name its `kernel`. With this option the script sets `fluxvm_engine = "kvm"`
  and uses the `fluxvm-hypervisor` next to `fluxctl` (else the one on `PATH`).
- Kill points: create at four stages (intent written, workspace exists, root
  disk exists, VMM running), delete right after its intent, snapshot right after
  its intent, fork right after its intent. A kill that lands after the operation
  already finished is reported as SKIP, not a failure.
- Idempotency checks: a retried create returns the same VM, the retry carries
  `Idempotent-Replayed: true`, the VM count does not grow, a changed body is
  422, the stored response replays after a daemon crash, and a retried delete
  replays a 2xx.

### Isolation

The daemon runs from a throwaway config in a `mktemp -d` directory, with its own
`state_dir`, `run_dir`, port (default 17788) and `reaper_interval_secs = 2`. It
does not read or write `/var/lib/fluxvm` VM state (it only reads the image).
Its eBPF pins go under `/sys/fs/bpf/fluxvm-crash-test-<pid>` and their metadata
under the temporary `run_dir` (`FLUXVM_BPF_META_ROOT`). A daemon removes the
pins and metadata of every VM it has no record of, so with the default
directories this one and a `fluxvm` service on the same host would remove each
other's.
Use a **short** `run_dir` (under `/tmp`) so QMP sockets stay within the macOS
`sockaddr_un` limit; production does the same (`run_dir/qmp/<id>.sock` from 0.4.10 —
see [operations.md](operations.md#state-layout)).
VMM cleanup is `pkill -9 -f "<temp state>/instances"`, scoped to that path.

### Baseline namespaces and taps

At start-up the script records every `eph-<8hex>` netns and `eph|tap<8hex>`
link already on the host (`BASE_NETNS`, `BASE_TAPS`). Leak counts and cleanup
only consider names that appear afterwards; anything in the baseline belongs to
someone else's VM and is never counted or deleted.

> **WARNING.** An earlier version of this script did not take that baseline and
> deleted **every** `eph-<8hex>` network namespace on the host, including those
> of real running VMs. The current version only deletes what appeared during its
> own run, but this script kills daemons, boots VMs and removes network objects
> as root. Run it only on hosts you control, preferably an idle lab host. The
> baseline is a snapshot taken once: a namespace created by something else *during*
> the run looks like ours and may be removed.

## Known gaps

These are real and are not covered by the tests above.

- **IPAM lease not released by the orphan sweep.** Removing an orphaned netns
  derives the VM id from the 8-hex short id only; the IPAM lease is keyed by the
  full id and stays leased.
- **QEMU internal `savevm` is not rolled back.** A snapshot on a QEMU VM lives
  inside the qcow2; the journal lists no resource for it, so a crash mid-snapshot
  can leave a partial internal snapshot.
- **Not journaled:** extra-NIC taps, user-named taps (deliberately left alone as
  "not ours") and jailer trees. The create intent also cannot predict them.
- **A failed LVM or Ceph removal is not retried**, whether in `delete()` or in
  its replay: it is logged and the volume stays.
- **Idempotency 409 is per process** (above), and 422 needs the same route.
- **Rollback gives up after 5 attempts** and clears the intent with an error log.
