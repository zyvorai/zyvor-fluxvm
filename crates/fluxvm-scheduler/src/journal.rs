// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Delete-intent journal (`<state_dir>/journal/delete-<vm_id>.json`).
//!
//! `delete()` removes the VM record before it reclaims the resources the
//! record points at (workspace, jail tree, LVM snapshot). A crash in between
//! leaves those resources with nothing that names them. Before the record is
//! removed, `delete()` writes an intent here; it clears the intent once the
//! cleanup finished. `reconcile()` rolls any leftover intent forward: if the
//! record is still there it runs the delete again, otherwise it reclaims what
//! the intent names. A running delete holds a lock on its intent, so
//! `reconcile()` only touches intents nobody is working on.
//!
//! The intent therefore carries everything `delete()` needs once the record is
//! gone ([`DeletedVm`]), and both run the same reclaim. Every step is
//! idempotent, so a crash during a replay is also safe.
//!
//! The same directory also holds *operation intents* for create, snapshot,
//! fork and restore (`<op>-<op_id>.json`, see [`OpIntent`]). Those are
//! written before the operation allocates anything, list every resource it
//! may have allocated, and are cleared when the operation finishes.
//! `reconcile()` rolls back whatever a dead owner left behind
//! (`recovery.rs`).

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use fluxvm_core::model::{BackendKind, StorageBackend, VmRecord};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DeleteIntent {
    pub vm_id: Uuid,
    pub workspace: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jail_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lvm_lv: Option<PathBuf>,
    /// The rest of what the record names. Absent from an intent written by an
    /// older version: only what is keyed by the id or the workspace can then
    /// be reclaimed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vm: Option<DeletedVm>,
}

/// The parts of a [`VmRecord`] that reclaiming it needs. Deliberately not the
/// whole record, whose create request can carry secrets.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DeletedVm {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    pub backend: BackendKind,
    pub storage: StorageBackend,
    /// The disk the VM ran from: names a Ceph clone or a claimed shared disk.
    pub disk: PathBuf,
    /// The image it was created from: names a clone's base file.
    pub image: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pod_uid: Option<String>,
}

impl DeleteIntent {
    pub fn of(vm: &VmRecord) -> Self {
        Self {
            vm_id: vm.id,
            workspace: vm.workspace.clone(),
            jail_path: vm.jail_path.clone(),
            lvm_lv: vm.lvm_lv.clone(),
            vm: Some(DeletedVm {
                name: vm.name.clone(),
                tenant: vm.request.tenant.clone(),
                backend: vm.backend,
                storage: vm.request.storage,
                disk: vm.disk.clone(),
                image: vm.request.image.clone(),
                pod_uid: vm.request.pod_uid.clone(),
            }),
        }
    }
}

fn dir(state_dir: &Path) -> PathBuf {
    state_dir.join("journal")
}

fn intent_path(state_dir: &Path, vm_id: Uuid) -> PathBuf {
    dir(state_dir).join(format!("delete-{vm_id}.json"))
}

/// A running delete's shared lock on its intent. Dropping it releases the lock
/// explicitly: closing alone is not enough while a child forked by another
/// thread still holds a copy of the descriptor, before its `exec`.
#[derive(Debug)]
pub struct DeleteGuard(fs::File);

impl Drop for DeleteGuard {
    fn drop(&mut self) {
        let _ = flock(&self.0, libc::LOCK_UN);
    }
}

/// Durably records `intent`. Returns only after the file and its directory
/// entry are on disk. The returned guard holds a shared lock on the intent:
/// keep it while the delete runs. Dropping it (or dying) releases the lock.
pub fn begin_delete(state_dir: &Path, intent: &DeleteIntent) -> Result<DeleteGuard> {
    let d = dir(state_dir);
    fs::create_dir_all(&d).with_context(|| format!("creating {}", d.display()))?;
    let path = intent_path(state_dir, intent.vm_id);
    let tmp = path.with_extension("json.tmp");
    let mut f = fs::File::create(&tmp)?;
    flock(&f, libc::LOCK_SH).context("locking delete intent")?;
    f.write_all(&serde_json::to_vec(intent)?)?;
    f.sync_all()?;
    fs::rename(&tmp, &path)?;
    if let Err(e) = fs::File::open(&d).and_then(|d| d.sync_all()) {
        // The delete is reported as failed, so it must not be replayed.
        let _ = fs::remove_file(&path);
        return Err(e.into());
    }
    Ok(DeleteGuard(f))
}

fn flock(f: &fs::File, op: libc::c_int) -> std::io::Result<()> {
    // SAFETY: `f` owns an open descriptor for the duration of the call.
    if unsafe { libc::flock(f.as_raw_fd(), op) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// True when an intent for `vm_id` is on disk.
pub fn delete_pending(state_dir: &Path, vm_id: Uuid) -> bool {
    intent_path(state_dir, vm_id).exists()
}

/// True when the intent for `vm_id` is on disk and no `delete()`, in this or
/// another process, is still working on it.
pub fn delete_abandoned(state_dir: &Path, vm_id: Uuid) -> bool {
    fs::File::open(intent_path(state_dir, vm_id)).is_ok_and(|f| {
        let free = flock(&f, libc::LOCK_EX | libc::LOCK_NB).is_ok();
        if free {
            // This was only a question; see `DeleteGuard` on why not just close.
            let _ = flock(&f, libc::LOCK_UN);
        }
        free
    })
}

/// Clears the intent once the cleanup is complete. Missing is fine.
pub fn finish_delete(state_dir: &Path, vm_id: Uuid) -> Result<()> {
    match fs::remove_file(intent_path(state_dir, vm_id)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Intents left behind by a crashed `delete()`. Unreadable files are skipped
/// (a torn `.tmp` is never picked up: only `delete-*.json` is listed).
pub fn pending_deletes(state_dir: &Path) -> Vec<DeleteIntent> {
    let Ok(rd) = fs::read_dir(dir(state_dir)) else {
        return Vec::new();
    };
    rd.filter_map(|e| e.ok())
        .filter(|e| {
            let n = e.file_name();
            let n = n.to_string_lossy();
            n.starts_with("delete-") && n.ends_with(".json")
        })
        .filter_map(|e| serde_json::from_slice(&fs::read(e.path()).ok()?).ok())
        .collect()
}

/// Removes `path` if present. Idempotent.
pub fn remove_tree(path: &Path) -> Result<()> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("removing {}", path.display())),
    }
}

/// Marker in a snapshot directory holding the id of the operation that created it and has not completed. A tag is
/// only a name, and may since have been taken by another snapshot: rollback removes a directory only when this marker
/// says it made it. A completed snapshot has no marker.
pub const SNAPSHOT_OWNER_FILE: &str = ".fluxvm-owner";

fn claim_path(dir: &Path, owner: Uuid) -> PathBuf {
    dir.with_file_name(format!(".fluxvm-claim-{owner}"))
}

fn owned_by(dir: &Path, owner: Uuid) -> bool {
    fs::read_to_string(dir.join(SNAPSHOT_OWNER_FILE)).is_ok_and(|s| s == owner.to_string())
}

/// Creates the snapshot directory `dir` as `owner`'s, appearing with its marker already in it. `false`: something is
/// already there, and nothing was changed.
pub fn claim_snapshot_dir(dir: &Path, owner: Uuid) -> Result<bool> {
    if let Some(parent) = dir.parent() {
        fluxvm_core::private_fs::create_dir(parent)?;
    }
    if dir.symlink_metadata().is_ok() {
        return Ok(false);
    }
    let staging = claim_path(dir, owner);
    fluxvm_core::private_fs::create_dir(&staging)?;
    let claimed = fs::write(staging.join(SNAPSHOT_OWNER_FILE), owner.to_string())
        .and_then(|()| fs::rename(&staging, dir));
    match claimed {
        Ok(()) => Ok(true),
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            if dir.symlink_metadata().is_ok() {
                Ok(false)
            } else {
                Err(e).with_context(|| format!("creating {}", dir.display()))
            }
        }
    }
}

/// True when `dir` belongs to a snapshot that has not completed.
pub fn snapshot_dir_unfinished(dir: &Path) -> bool {
    dir.join(SNAPSHOT_OWNER_FILE).symlink_metadata().is_ok()
}

/// The snapshot in `dir` is complete: no rollback may remove it any more.
pub fn commit_snapshot_dir(dir: &Path) -> Result<()> {
    match fs::remove_file(dir.join(SNAPSHOT_OWNER_FILE)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("committing {}", dir.display())),
    }
}

/// Removes what `owner` created at `dir`, and nothing else: a directory without its marker is left alone.
pub fn remove_owned_snapshot_dir(dir: &Path, owner: Uuid) -> Result<()> {
    remove_tree(&claim_path(dir, owner))?;
    // Moved aside before it is removed, so that what is removed is what was checked even if the tag is deleted and
    // taken again meanwhile.
    let aside = dir.with_file_name(format!(".fluxvm-rollback-{owner}"));
    if owned_by(&aside, owner) {
        remove_tree(&aside)?;
    }
    if !owned_by(dir, owner) {
        return Ok(());
    }
    match fs::rename(dir, &aside) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).with_context(|| format!("removing {}", dir.display())),
    }
    if owned_by(&aside, owner) {
        remove_tree(&aside)
    } else {
        fs::rename(&aside, dir).with_context(|| format!("putting back {}", dir.display()))
    }
}

/// Which mutating operation an [`OpIntent`] belongs to.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OpKind {
    Create,
    Snapshot,
    Fork,
    Restore,
}

impl OpKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Snapshot => "snapshot",
            Self::Fork => "fork",
            Self::Restore => "restore",
        }
    }

    const ALL: [OpKind; 4] = [Self::Create, Self::Snapshot, Self::Fork, Self::Restore];
}

/// A host resource an operation may have allocated. Names are recorded
/// *before* the allocation they describe, so a crash at any point leaves a
/// complete list of what could exist. Rollback re-validates every entry
/// (`recovery.rs`) before touching the host: a journal file is trusted only
/// for resources that are clearly FluxVM's own.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Resource {
    /// `<state_dir>/instances/<vm id>`.
    Workspace { path: PathBuf },
    /// Per-VM network namespace (`eph-<short id>`).
    Netns { name: String },
    /// Host-namespace tap the daemon names itself (`eph<short id>`).
    Tap { name: String },
    /// `/dev/<vg>/eph-<short id>` thin snapshot.
    LvmLv { path: PathBuf },
    /// `<pool>/eph-<short id>` RBD clone.
    CephClone { pool_image: String },
    /// A `qemu-nbd` export. `start_time` is the `/proc/<pid>/stat` start
    /// time captured right after it was spawned; rollback kills the pid
    /// only when the live process still has exactly that start time.
    NbdPid { pid: u32, start_time: Option<u64> },
    /// `<workspace>/snapshots/<tag>`, listed when the tag did not exist at the
    /// start. The listing alone never justifies removing it: rollback also
    /// requires the directory to carry this operation's [`SNAPSHOT_OWNER_FILE`].
    SnapshotDir { path: PathBuf },
    /// A fork child VM id, recorded before its workspace is created.
    ForkChild { vm_id: Uuid },
    /// A temporary file the operation renames into place (`*.restore.tmp`).
    TempFile { path: PathBuf },
}

/// How far a fork child got. Ordered: a later phase implies the earlier ones.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum ForkPhase {
    /// Files cloned and the record inserted; not yet restored.
    Prepared,
    /// The runner restored the saved state.
    Restored,
    /// The identity reset was confirmed (or deliberately skipped by `preserve`/`best-effort`).
    IdentityReset,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ForkChildState {
    pub vm_id: Uuid,
    pub phase: ForkPhase,
}

/// One in-flight mutating operation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OpIntent {
    pub op: OpKind,
    /// Unique per operation. For `Create` this is the new VM's id.
    pub op_id: Uuid,
    /// The VM the operation acts on (the parent, for fork and snapshot).
    pub vm_id: Uuid,
    pub started_at: DateTime<Utc>,
    /// Process that owns the operation. `0` marks it abandoned (the owning
    /// future was dropped or failed before it could clean up).
    #[serde(default)]
    pub owner_pid: u32,
    /// `/proc/<owner_pid>/stat` start time; guards against pid reuse.
    #[serde(default)]
    pub owner_start: Option<u64>,
    /// Failed rollback attempts so far; bounded so a resource that can never
    /// be removed does not pin the intent forever.
    #[serde(default)]
    pub attempts: u32,
    #[serde(default)]
    pub resources: Vec<Resource>,
    /// Fork only: how many children the operation set out to create, and how far each got. Recovery adopts the batch
    /// only when every one of them reached `IdentityReset`; otherwise it removes all of them (fork is all-or-nothing).
    #[serde(default)]
    pub fork_expected: u32,
    #[serde(default)]
    pub fork_children: Vec<ForkChildState>,
}

/// Rollback gives up (and clears the intent, with an error log) after this
/// many failed attempts.
pub const MAX_ROLLBACK_ATTEMPTS: u32 = 5;

fn op_path(state_dir: &Path, op: OpKind, op_id: Uuid) -> PathBuf {
    dir(state_dir).join(format!("{}-{op_id}.json", op.as_str()))
}

/// Start time (clock ticks since boot) of `pid`, from `/proc/<pid>/stat`
/// field 22. `None` when `/proc` has no such process (or no `/proc`).
pub fn proc_start_time(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_stat_start_time(&stat)
}

/// Field 22 of a `/proc/<pid>/stat` line. The command name (field 2) may
/// contain spaces and parentheses, so parsing starts after the last `)`.
pub fn parse_stat_start_time(stat: &str) -> Option<u64> {
    let rest = &stat[stat.rfind(')')? + 1..];
    // `rest` starts at field 3 (state); starttime is field 22.
    rest.split_whitespace().nth(19)?.parse().ok()
}

/// True when the process that owns an intent may still be running it.
pub fn owner_alive(pid: u32, start: Option<u64>) -> bool {
    if pid == 0 {
        return false;
    }
    if let Some(cur) = proc_start_time(pid) {
        return start.is_none_or(|s| s == cur);
    }
    // SAFETY: signal 0 only probes for existence.
    let r = unsafe { libc::kill(pid as i32, 0) };
    r == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn write_op(state_dir: &Path, intent: &OpIntent) -> Result<()> {
    let d = dir(state_dir);
    fs::create_dir_all(&d).with_context(|| format!("creating {}", d.display()))?;
    let path = op_path(state_dir, intent.op, intent.op_id);
    let tmp = path.with_extension("json.tmp");
    fluxvm_storage::write_durable(&tmp, &path, &serde_json::to_vec(intent)?)
        .with_context(|| format!("writing {}", path.display()))
}

fn read_op(state_dir: &Path, op: OpKind, op_id: Uuid) -> Result<OpIntent> {
    let path = op_path(state_dir, op, op_id);
    let raw = fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_slice(&raw).with_context(|| format!("parsing {}", path.display()))
}

/// Replaces an intent on disk (used by rollback to count attempts).
pub fn update_op(state_dir: &Path, intent: &OpIntent) -> Result<()> {
    write_op(state_dir, intent)
}

/// Removes an intent. Missing is fine.
pub fn finish_op(state_dir: &Path, op: OpKind, op_id: Uuid) -> Result<()> {
    match fs::remove_file(op_path(state_dir, op, op_id)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Every parseable operation intent (create, snapshot, fork, restore). Torn
/// `.tmp` files and unparseable files are skipped.
pub fn pending_ops(state_dir: &Path) -> Vec<OpIntent> {
    let Ok(rd) = fs::read_dir(dir(state_dir)) else {
        return Vec::new();
    };
    rd.filter_map(|e| e.ok())
        .filter(|e| {
            let n = e.file_name();
            let n = n.to_string_lossy();
            n.ends_with(".json")
                && OpKind::ALL
                    .iter()
                    .any(|k| n.starts_with(&format!("{}-", k.as_str())))
        })
        .filter_map(|e| serde_json::from_slice(&fs::read(e.path()).ok()?).ok())
        .collect()
}

/// RAII handle for one journaled operation.
///
/// * `finish()` clears the intent: the operation completed, or cleaned up
///   after itself.
/// * Dropping the guard any other way (an early `?`, a cancelled request
///   future, a panic) marks the intent *abandoned* instead of clearing it,
///   so the next `reconcile()` rolls the leftovers back.
/// * A crash runs neither; the intent then names a dead owner and
///   `reconcile()` treats it the same way.
pub struct OpGuard {
    state_dir: PathBuf,
    op: OpKind,
    op_id: Uuid,
    finished: bool,
    /// `record` is a read-modify-write of the intent file; children recorded from concurrent tasks must not interleave.
    record_lock: std::sync::Mutex<()>,
}

impl OpGuard {
    /// Durably records the intent, with `resources` that may be allocated.
    pub fn begin(
        state_dir: &Path,
        op: OpKind,
        op_id: Uuid,
        vm_id: Uuid,
        resources: Vec<Resource>,
    ) -> Result<Self> {
        let pid = std::process::id();
        write_op(
            state_dir,
            &OpIntent {
                op,
                op_id,
                vm_id,
                started_at: Utc::now(),
                owner_pid: pid,
                owner_start: proc_start_time(pid),
                attempts: 0,
                resources,
                fork_expected: 0,
                fork_children: Vec::new(),
            },
        )?;
        Ok(Self {
            state_dir: state_dir.to_path_buf(),
            op,
            op_id,
            finished: false,
            record_lock: std::sync::Mutex::new(()),
        })
    }

    /// The operation's id, which marks what it creates.
    pub fn op_id(&self) -> Uuid {
        self.op_id
    }

    /// Appends `resource` to the intent (durably) before it is allocated.
    pub fn record(&self, resource: Resource) -> Result<()> {
        let _serialise = self.record_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut intent = read_op(&self.state_dir, self.op, self.op_id)?;
        if !intent.resources.contains(&resource) {
            intent.resources.push(resource);
            write_op(&self.state_dir, &intent)?;
        }
        Ok(())
    }

    /// Fork: how many children this operation will create (durable, before the first is started).
    pub fn fork_expect(&self, count: u32) -> Result<()> {
        let _serialise = self.record_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut intent = read_op(&self.state_dir, self.op, self.op_id)?;
        intent.fork_expected = count;
        write_op(&self.state_dir, &intent)
    }

    /// Fork: `child` reached `phase` (only ever moves forward).
    pub fn fork_phase(&self, child: Uuid, phase: ForkPhase) -> Result<()> {
        let _serialise = self.record_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut intent = read_op(&self.state_dir, self.op, self.op_id)?;
        match intent.fork_children.iter_mut().find(|c| c.vm_id == child) {
            Some(c) if c.phase >= phase => return Ok(()),
            Some(c) => c.phase = phase,
            None => intent.fork_children.push(ForkChildState {
                vm_id: child,
                phase,
            }),
        }
        write_op(&self.state_dir, &intent)
    }

    /// Clears the intent: nothing is left to roll back.
    pub fn finish(mut self) {
        self.finished = true;
        if let Err(e) = finish_op(&self.state_dir, self.op, self.op_id) {
            tracing::warn!(op = self.op.as_str(), id = %self.op_id, error = %e, "clearing journal intent failed");
        }
    }
}

impl Drop for OpGuard {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        // Hand the intent to reconcile(): owner 0 is "abandoned, roll back now".
        if let Ok(mut intent) = read_op(&self.state_dir, self.op, self.op_id) {
            intent.owner_pid = 0;
            intent.owner_start = None;
            let _ = write_op(&self.state_dir, &intent);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_children_are_all_recorded() {
        let td = tempfile::tempdir().unwrap();
        let g = std::sync::Arc::new(
            OpGuard::begin(
                td.path(),
                OpKind::Fork,
                Uuid::new_v4(),
                Uuid::new_v4(),
                vec![],
            )
            .unwrap(),
        );
        let ids: Vec<Uuid> = (0..24).map(|_| Uuid::new_v4()).collect();
        let handles: Vec<_> = ids
            .iter()
            .map(|id| {
                let (g, id) = (std::sync::Arc::clone(&g), *id);
                std::thread::spawn(move || g.record(Resource::ForkChild { vm_id: id }).unwrap())
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let intents = pending_ops(td.path());
        assert_eq!(intents.len(), 1);
        for id in ids {
            assert!(
                intents[0]
                    .resources
                    .contains(&Resource::ForkChild { vm_id: id }),
                "a concurrently recorded child was lost"
            );
        }
    }

    #[test]
    fn stat_start_time_survives_odd_command_names() {
        let line = "42 (we ird) name)) S 1 42 42 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 1 0 987654 1000 10 18446744073709551615";
        assert_eq!(parse_stat_start_time(line), Some(987654));
        assert_eq!(parse_stat_start_time("garbage"), None);
    }

    #[test]
    fn owner_liveness() {
        assert!(!owner_alive(0, None));
        assert!(owner_alive(std::process::id(), None));
        // Same pid, different start time: the pid was reused.
        if let Some(start) = proc_start_time(std::process::id()) {
            assert!(owner_alive(std::process::id(), Some(start)));
            assert!(!owner_alive(std::process::id(), Some(start + 1)));
        }
    }

    #[test]
    fn op_guard_records_resources_and_clears() {
        let td = tempfile::tempdir().unwrap();
        let (op_id, vm) = (Uuid::new_v4(), Uuid::new_v4());
        let ws = Resource::Workspace {
            path: td.path().join("instances").join(op_id.to_string()),
        };
        let g = OpGuard::begin(td.path(), OpKind::Create, op_id, vm, vec![ws.clone()]).unwrap();
        g.record(Resource::Netns {
            name: "eph-deadbeef".into(),
        })
        .unwrap();
        // Recording the same resource twice is a no-op.
        g.record(ws.clone()).unwrap();
        let ops = pending_ops(td.path());
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].op, OpKind::Create);
        assert_eq!(ops[0].resources.len(), 2);
        assert_eq!(ops[0].owner_pid, std::process::id());
        g.finish();
        assert!(pending_ops(td.path()).is_empty());
    }

    #[test]
    fn dropped_guard_marks_intent_abandoned() {
        let td = tempfile::tempdir().unwrap();
        let op_id = Uuid::new_v4();
        {
            let _g =
                OpGuard::begin(td.path(), OpKind::Snapshot, op_id, Uuid::new_v4(), vec![]).unwrap();
        }
        let ops = pending_ops(td.path());
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0].owner_pid, 0);
        assert!(!owner_alive(ops[0].owner_pid, ops[0].owner_start));
    }

    #[test]
    fn ops_and_delete_intents_do_not_mix() {
        let td = tempfile::tempdir().unwrap();
        let d = intent(&td.path().join("ws"));
        begin_delete(td.path(), &d).unwrap();
        let g = OpGuard::begin(td.path(), OpKind::Fork, Uuid::new_v4(), d.vm_id, vec![]).unwrap();
        assert_eq!(pending_deletes(td.path()).len(), 1);
        assert_eq!(pending_ops(td.path()).len(), 1);
        g.finish();
        assert_eq!(pending_deletes(td.path()).len(), 1);
        assert!(pending_ops(td.path()).is_empty());
    }

    #[test]
    fn only_one_claim_of_a_tag_wins_and_only_its_owner_removes_it() {
        let td = tempfile::tempdir().unwrap();
        let dir = td.path().join("snapshots").join("t1");
        let ids: Vec<Uuid> = (0..16).map(|_| Uuid::new_v4()).collect();
        let won: Vec<bool> = std::thread::scope(|s| {
            let handles: Vec<_> = ids
                .iter()
                .map(|id| {
                    let dir = &dir;
                    s.spawn(move || claim_snapshot_dir(dir, *id).unwrap())
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert_eq!(won.iter().filter(|w| **w).count(), 1);
        let owner = ids[won.iter().position(|w| *w).unwrap()];
        for id in ids.iter().filter(|id| **id != owner) {
            remove_owned_snapshot_dir(&dir, *id).unwrap();
        }
        assert!(snapshot_dir_unfinished(&dir));
        assert_eq!(fs::read_dir(dir.parent().unwrap()).unwrap().count(), 1);
        remove_owned_snapshot_dir(&dir, owner).unwrap();
        assert!(!dir.exists());
        // Committed: not even the operation that made it may remove it.
        assert!(claim_snapshot_dir(&dir, owner).unwrap());
        commit_snapshot_dir(&dir).unwrap();
        remove_owned_snapshot_dir(&dir, owner).unwrap();
        assert!(dir.is_dir());
    }

    #[test]
    fn torn_op_files_are_ignored() {
        let td = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir(td.path())).unwrap();
        fs::write(dir(td.path()).join("create-x.json.tmp"), b"{").unwrap();
        fs::write(dir(td.path()).join("fork-y.json"), b"not json").unwrap();
        assert!(pending_ops(td.path()).is_empty());
    }

    fn intent(ws: &Path) -> DeleteIntent {
        DeleteIntent {
            vm_id: Uuid::new_v4(),
            workspace: ws.to_path_buf(),
            jail_path: None,
            lvm_lv: None,
            vm: None,
        }
    }

    #[test]
    fn an_intent_from_an_older_version_is_still_read() {
        let td = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir(td.path())).unwrap();
        let id = Uuid::new_v4();
        let old = format!(r#"{{"vm_id":"{id}","workspace":"/s/instances/{id}"}}"#);
        fs::write(intent_path(td.path(), id), old).unwrap();
        let read = pending_deletes(td.path());
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].vm, None);
        assert_eq!(read[0].lvm_lv, None);
    }

    #[test]
    fn intent_round_trips_and_clears() {
        let td = tempfile::tempdir().unwrap();
        let i = intent(&td.path().join("ws"));
        begin_delete(td.path(), &i).unwrap();
        assert_eq!(pending_deletes(td.path()), vec![i.clone()]);
        finish_delete(td.path(), i.vm_id).unwrap();
        assert!(pending_deletes(td.path()).is_empty());
        // Clearing twice is fine.
        finish_delete(td.path(), i.vm_id).unwrap();
    }

    #[test]
    fn intent_is_abandoned_only_once_its_lock_is_dropped() {
        let td = tempfile::tempdir().unwrap();
        let i = intent(&td.path().join("ws"));
        assert!(!delete_abandoned(td.path(), i.vm_id));
        let first = begin_delete(td.path(), &i).unwrap();
        assert!(!delete_abandoned(td.path(), i.vm_id));
        // A second delete of the same VM does not block, and keeps it claimed.
        let second = begin_delete(td.path(), &i).unwrap();
        drop(first);
        assert!(!delete_abandoned(td.path(), i.vm_id));
        drop(second);
        assert!(delete_abandoned(td.path(), i.vm_id));
    }

    #[test]
    fn dropping_the_guard_unlocks_even_with_a_copy_of_its_descriptor_open() {
        let td = tempfile::tempdir().unwrap();
        let i = intent(&td.path().join("ws"));
        let guard = begin_delete(td.path(), &i).unwrap();
        // What a forked child holds until it execs.
        let copy = guard.0.try_clone().unwrap();
        drop(guard);
        assert!(delete_abandoned(td.path(), i.vm_id));
        drop(copy);
    }

    #[test]
    fn torn_tmp_file_is_ignored() {
        let td = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir(td.path())).unwrap();
        fs::write(dir(td.path()).join("delete-x.json.tmp"), b"{\"vm_id\"").unwrap();
        fs::write(dir(td.path()).join("delete-y.json"), b"not json").unwrap();
        assert!(pending_deletes(td.path()).is_empty());
    }

    #[test]
    fn remove_tree_is_idempotent() {
        let td = tempfile::tempdir().unwrap();
        let ws = td.path().join("ws");
        fs::create_dir_all(ws.join("a")).unwrap();
        remove_tree(&ws).unwrap();
        remove_tree(&ws).unwrap();
        assert!(!ws.exists());
    }
}
