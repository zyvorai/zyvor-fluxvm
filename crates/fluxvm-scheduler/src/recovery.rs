// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Crash recovery for `reconcile()`.
//!
//! * [`VmManager::replay_pending_ops`] rolls back the create, snapshot, fork
//!   and restore intents (`journal.rs`) whose owner died or gave up.
//! * [`VmManager::sweep_orphans`] removes workspaces, network namespaces and
//!   taps that no VM record and no journal intent accounts for.
//!
//! Both are deliberately conservative. A journal file is only trusted for
//! resources whose names follow FluxVM's own scheme *and* derive from the VM
//! id the intent is about (`resource_is_ours`); the sweep only considers
//! names of that exact shape, and only after they stayed unclaimed for a
//! grace period. Anything else is left alone.

use crate::VmManager;
use crate::journal::{self, OpGuard, OpIntent, OpKind, Resource};
use anyhow::{Context, Result};
use fluxvm_core::model::{BackendKind, CreateVmRequest, NetworkSpec, StorageBackend, VmStatus};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use uuid::Uuid;

/// A workspace directory with no record and no intent is removed once its
/// newest change is this old. Long on purpose: some paths (sandbox staging,
/// migration receivers) create the directory a little before their record.
pub const ORPHAN_DIR_GRACE: Duration = Duration::from_secs(3600);

/// A netns or tap with no record and no intent is removed after it has been
/// seen unclaimed, by successive sweeps, for this long.
pub const ORPHAN_NET_GRACE: Duration = Duration::from_secs(120);

/// Only processes with one of these names (`/proc/<pid>/comm` prefixes) are
/// ever killed on behalf of a rolled-back VM.
#[cfg(target_os = "linux")]
const VMM_COMM_PREFIXES: [&str; 7] = [
    "qemu",
    "cloud-hyper",
    "firecracker",
    "jailer",
    "virtiofsd",
    "swtpm",
    "fluxvm",
];

/// First 8 hex digits of a VM id: the suffix of every per-VM host name.
pub(crate) fn short_id(id: Uuid) -> String {
    id.simple().to_string()[..8].to_string()
}

fn is_short_hex(s: &str) -> bool {
    s.len() == 8
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `<state_dir>/instances/<uuid>` and nothing else.
pub(crate) fn workspace_vm_id(state_dir: &Path, p: &Path) -> Option<Uuid> {
    let base = state_dir.join("instances");
    if p.parent() != Some(base.as_path()) {
        return None;
    }
    Uuid::parse_str(p.file_name()?.to_str()?).ok()
}

/// True when `r` is something the daemon would have named for `vm_id`.
pub(crate) fn resource_is_ours(state_dir: &Path, vm_id: Uuid, r: &Resource) -> bool {
    let short = short_id(vm_id);
    match r {
        Resource::Workspace { path } => workspace_vm_id(state_dir, path) == Some(vm_id),
        Resource::Netns { name } => name.strip_prefix("eph-") == Some(short.as_str()),
        Resource::Tap { name } => name.strip_prefix("eph") == Some(short.as_str()),
        Resource::LvmLv { path } => {
            let lv_ok = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == format!("eph-{short}"));
            let vg = path.parent();
            let vg_ok = vg.is_some_and(|v| {
                v.parent() == Some(Path::new("/dev"))
                    && v.file_name().is_some_and(|n| !n.is_empty())
            });
            lv_ok && vg_ok
        }
        Resource::CephClone { pool_image } => {
            pool_image.split_once('/').is_some_and(|(pool, image)| {
                !pool.is_empty()
                    && !pool.starts_with('-')
                    && pool
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                    && image == format!("eph-{short}")
            })
        }
        // Checked against the live process (start time) at rollback.
        Resource::NbdPid { .. } => true,
        Resource::SnapshotDir { path } => {
            let tag_ok = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|t| !t.is_empty() && t != "." && t != "..");
            let snaps = path.parent();
            let snaps_ok =
                snaps.and_then(|s| s.file_name()).and_then(|n| n.to_str()) == Some("snapshots");
            let ws_ok = snaps
                .and_then(|s| s.parent())
                .is_some_and(|w| workspace_vm_id(state_dir, w) == Some(vm_id));
            tag_ok && snaps_ok && ws_ok
        }
        Resource::ForkChild { .. } => true,
        Resource::TempFile { path } => {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.ends_with(".restore.tmp"))
                && path
                    .parent()
                    .is_some_and(|w| workspace_vm_id(state_dir, w) == Some(vm_id))
        }
    }
}

/// Everything `create()` may allocate under names it can compute up front.
/// qemu-nbd, extra-NIC taps and user-named taps are not predictable (or not
/// ours) and are handled by process matching / left alone.
pub(crate) fn planned_create_resources(
    state_dir: &Path,
    id: Uuid,
    req: &CreateVmRequest,
) -> Vec<Resource> {
    let short = short_id(id);
    let mut out = vec![Resource::Workspace {
        path: state_dir.join("instances").join(id.to_string()),
    }];
    if let NetworkSpec::Tap {
        netns, tap_name, ..
    } = &req.network
    {
        if *netns {
            out.push(Resource::Netns {
                name: format!("eph-{short}"),
            });
        } else if tap_name.is_none() {
            out.push(Resource::Tap {
                name: format!("eph{short}"),
            });
        }
    }
    match req.storage {
        StorageBackend::LvmThin => {
            if let Some(vg) = req
                .image
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
            {
                out.push(Resource::LvmLv {
                    path: PathBuf::from("/dev").join(vg).join(format!("eph-{short}")),
                });
            }
        }
        StorageBackend::CephRbd => {
            if let Ok((pool, _)) = fluxvm_image::storage::parse_rbd_ref(&req.image, "ceph-rbd") {
                out.push(Resource::CephClone {
                    pool_image: format!("{pool}/eph-{short}"),
                });
            }
        }
        _ => {}
    }
    out
}

/// Pids of the Apple runner processes whose command line mentions any of `needles`. There is no `/proc` on macOS, so
/// this reads `ps`; without it a crash-recovery rollback removed a VM's record and workspace and left its runner (and
/// the guest) running, which a hardware crash test found.
#[cfg(not(target_os = "linux"))]
fn vmm_pids_referencing(needles: &[String]) -> Vec<u32> {
    let me = std::process::id();
    let Ok(out) = std::process::Command::new("/bin/ps")
        .args(["-axo", "pid=,command="])
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let l = l.trim_start();
            let (pid, cmd) = l.split_once(char::is_whitespace)?;
            let pid: u32 = pid.parse().ok()?;
            (pid != me
                && cmd.contains("fluxvm-vz-runner")
                && needles.iter().any(|n| cmd.contains(n.as_str())))
            .then_some(pid)
        })
        .collect()
}

/// Pids of VMM-like processes whose command line mentions any of `needles`.
#[cfg(target_os = "linux")]
fn vmm_pids_referencing(needles: &[String]) -> Vec<u32> {
    let me = std::process::id();
    let Ok(rd) = fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
            continue;
        };
        if pid == me {
            continue;
        }
        let Ok(comm) = fs::read_to_string(format!("/proc/{pid}/comm")) else {
            continue;
        };
        let comm = comm.trim();
        if !VMM_COMM_PREFIXES.iter().any(|p| comm.starts_with(p)) {
            continue;
        }
        let Ok(raw) = fs::read(format!("/proc/{pid}/cmdline")) else {
            continue;
        };
        let cmdline = String::from_utf8_lossy(&raw).replace('\0', " ");
        if needles.iter().any(|n| cmdline.contains(n.as_str())) {
            out.push(pid);
        }
    }
    out
}

async fn kill_vmm_processes(state_dir: &Path, id: Uuid) {
    let ws = state_dir.join("instances").join(id.to_string());
    let needles = vec![ws.display().to_string(), id.to_string()];
    for pid in vmm_pids_referencing(&needles) {
        tracing::warn!(vm = %id, pid, "killing a VMM process left by an interrupted operation");
        let _ = fluxvm_core::process::terminate_pid(pid).await;
    }
}

/// Directory entries of `dir` that are `eph-<8hex>` (netns) or `eph<8hex>`
/// (tap) and whose short id is not in `known`.
pub(crate) fn unclaimed_names(
    dir: &Path,
    short_of: fn(&str) -> Option<&str>,
    known: &HashSet<String>,
) -> Vec<String> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    rd.flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| {
            short_of(n)
                .filter(|s| is_short_hex(s))
                .is_some_and(|s| !known.contains(s))
        })
        .collect()
}

pub(crate) fn netns_short(name: &str) -> Option<&str> {
    name.strip_prefix("eph-")
}

pub(crate) fn tap_short(name: &str) -> Option<&str> {
    name.strip_prefix("eph")
}

/// Workspace directories under `state_dir/instances` that no record or
/// intent claims and that have been quiet for `grace`.
pub(crate) fn orphan_workspaces(
    state_dir: &Path,
    claimed: &HashSet<Uuid>,
    now: SystemTime,
    grace: Duration,
) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(state_dir.join("instances")) else {
        return Vec::new();
    };
    rd.flatten()
        .filter_map(|e| {
            let path = e.path();
            let id = workspace_vm_id(state_dir, &path)?;
            if claimed.contains(&id) {
                return None;
            }
            let meta = e.metadata().ok()?;
            if !meta.is_dir() {
                return None;
            }
            let age = now
                .duration_since(meta.modified().ok()?)
                .unwrap_or_default();
            (age >= grace).then_some(path)
        })
        .collect()
}

/// Remembers when each unclaimed name was first seen, so a name is only
/// acted on after it stayed unclaimed across sweeps for the grace period.
#[derive(Default)]
pub(crate) struct FirstSeen {
    seen: HashMap<String, Instant>,
}

impl FirstSeen {
    /// Records `current` (names unclaimed right now), forgets names no longer
    /// present, and returns those first seen at least `grace` ago.
    pub(crate) fn ripe(
        &mut self,
        current: &[String],
        now: Instant,
        grace: Duration,
    ) -> Vec<String> {
        self.seen.retain(|k, _| current.contains(k));
        let mut out = Vec::new();
        for name in current {
            let first = *self.seen.entry(name.clone()).or_insert(now);
            if now.saturating_duration_since(first) >= grace {
                out.push(name.clone());
            }
        }
        out
    }
}

fn first_seen() -> &'static Mutex<HashMap<&'static str, FirstSeen>> {
    static SEEN: OnceLock<Mutex<HashMap<&'static str, FirstSeen>>> = OnceLock::new();
    SEEN.get_or_init(|| Mutex::new(HashMap::new()))
}

fn ripe_names(kind: &'static str, current: &[String]) -> Vec<String> {
    let mut all = first_seen().lock().unwrap_or_else(|p| p.into_inner());
    all.entry(kind)
        .or_default()
        .ripe(current, Instant::now(), ORPHAN_NET_GRACE)
}

/// A uuid whose first 8 hex digits are `short`; enough for the per-VM host
/// names derived from the short id (`netns::cleanup` keys its nft table and
/// veth off it). The IPAM lease it cannot release is keyed by the full id.
fn id_from_short(short: &str) -> Option<Uuid> {
    Uuid::parse_str(&format!("{short}-0000-4000-8000-000000000000")).ok()
}

/// A hypervisor stages a snapshot in `<tag>/.fluxvm-snapshot-<uuid>` and keeps
/// writing after the scheduler's request has timed out. Removing the tag then
/// would pull files from under it, so rollback waits while such a staging
/// directory was written to within the snapshot deadline ceiling. A crashed
/// hypervisor's staging directory ages out and is then removed with the tag.
pub(crate) fn snapshot_still_writing(intent: &OpIntent) -> bool {
    intent.resources.iter().any(|r| match r {
        Resource::SnapshotDir { path } => dir_still_written(path),
        _ => false,
    })
}

fn dir_still_written(dir: &Path) -> bool {
    let max_age = fluxvm_hypervisor::control::SNAPSHOT_SAVE_TIMEOUT_CEILING;
    let now = std::time::SystemTime::now();
    let fresh = |p: &Path| {
        fs::metadata(p)
            .and_then(|m| m.modified())
            .is_ok_and(|t| now.duration_since(t).map_or(true, |age| age < max_age))
    };
    fs::read_dir(dir).is_ok_and(|rd| {
        rd.flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".fluxvm-snapshot-")
            })
            .any(|e| {
                fresh(&e.path())
                    || fs::read_dir(e.path()).is_ok_and(|f| f.flatten().any(|f| fresh(&f.path())))
            })
    })
}

/// A journaled snapshot in progress. Dropping it without [`Self::succeeded`] or [`Self::failed`] leaves the intent
/// for `reconcile()`.
pub(crate) struct SnapshotOp {
    guard: OpGuard,
    /// The directory this operation created, if it created one.
    dir: Option<PathBuf>,
    /// The caller is a fork: the snapshot is temporary and stays marked as the fork's.
    temporary: bool,
}

impl SnapshotOp {
    pub(crate) fn succeeded(self) {
        if !self.temporary
            && let Some(dir) = &self.dir
            && let Err(e) = journal::commit_snapshot_dir(dir)
        {
            tracing::warn!(error = %format!("{e:#}"), "marking a snapshot complete");
        }
        self.guard.finish();
    }

    /// Removes what this operation made and clears its intent, unless that has to wait or did not work.
    pub(crate) fn failed(self) {
        if let Some(dir) = &self.dir {
            if dir_still_written(dir) {
                return;
            }
            if let Err(e) = journal::remove_owned_snapshot_dir(dir, self.guard.op_id()) {
                tracing::warn!(error = %format!("{e:#}"), "removing a failed snapshot");
                return;
            }
        }
        self.guard.finish();
    }
}

impl VmManager {
    /// Journals a snapshot of `id` under `tag`. For backends that keep snapshots as a directory (QEMU stores them
    /// inside the disk image) a new tag's directory is created here, marked as this operation's: only that one is ever
    /// rolled back. `fork` is the id of the fork taking a temporary snapshot, so that the fork's own intent can remove
    /// it too.
    pub(crate) async fn begin_snapshot_op(
        &self,
        id: Uuid,
        tag: &str,
        fork: Option<Uuid>,
    ) -> Result<SnapshotOp> {
        let vm = self.get(id).await?;
        let dir =
            (vm.backend != BackendKind::Qemu).then(|| vm.workspace.join("snapshots").join(tag));
        let new_dir = match &dir {
            Some(dir) if dir.symlink_metadata().is_ok() => {
                anyhow::ensure!(
                    !journal::snapshot_dir_unfinished(dir),
                    "snapshot {tag:?} has an unfinished earlier attempt; delete it, or use another tag"
                );
                anyhow::ensure!(
                    vm.backend != BackendKind::Vz,
                    "snapshot {tag:?} already exists for this VM"
                );
                None
            }
            _ => dir,
        };
        let op_id = fork.unwrap_or_else(Uuid::new_v4);
        let resources = new_dir
            .iter()
            .map(|path| Resource::SnapshotDir { path: path.clone() })
            .collect();
        let guard = OpGuard::begin(&self.cfg.state_dir, OpKind::Snapshot, op_id, id, resources)
            .context("journaling snapshot intent")?;
        if let Some(dir) = &new_dir {
            match journal::claim_snapshot_dir(dir, op_id) {
                Ok(true) => {}
                Ok(false) => {
                    guard.finish();
                    anyhow::bail!("snapshot {tag:?} already exists for this VM");
                }
                Err(e) => {
                    guard.finish();
                    return Err(e);
                }
            }
        }
        Ok(SnapshotOp {
            guard,
            dir: new_dir,
            temporary: fork.is_some(),
        })
    }

    /// Rolls back operation intents whose owner is gone. Safe to call on
    /// every reconcile tick: intents of live owners are skipped, as are VMs
    /// with a snapshot or restore still running here.
    pub(crate) async fn replay_pending_ops(&self) {
        let state_dir = self.cfg.state_dir.clone();
        for mut intent in journal::pending_ops(&state_dir) {
            if journal::owner_alive(intent.owner_pid, intent.owner_start)
                || crate::vm_ops::in_progress(&intent)
            {
                continue;
            }
            if intent.op == OpKind::Snapshot && snapshot_still_writing(&intent) {
                continue;
            }
            tracing::warn!(
                op = intent.op.as_str(),
                id = %intent.op_id,
                vm = %intent.vm_id,
                "rolling back an operation that failed, was cancelled or was interrupted by a crash"
            );
            let done = match intent.op {
                OpKind::Create => self.rollback_create(&intent).await,
                OpKind::Snapshot | OpKind::Restore => self.rollback_files(&intent),
                OpKind::Fork => self.settle_fork(&intent).await,
            };
            if done {
                let _ = journal::finish_op(&state_dir, intent.op, intent.op_id);
            } else if intent.attempts + 1 >= journal::MAX_ROLLBACK_ATTEMPTS {
                tracing::error!(
                    op = intent.op.as_str(),
                    id = %intent.op_id,
                    "giving up rolling back an interrupted operation; its resources may be leaked"
                );
                let _ = journal::finish_op(&state_dir, intent.op, intent.op_id);
            } else {
                intent.attempts += 1;
                let _ = journal::update_op(&state_dir, &intent);
            }
        }
    }

    /// Rolls back the creates of `pool`'s members that nobody is working on any more. `delete_pool` calls this: such a
    /// VM is in no pool's member list, and otherwise stays in `creating` until a daemon starts.
    pub(crate) async fn roll_back_abandoned_pool_members(&self, pool: &str) {
        let state_dir = &self.cfg.state_dir;
        for intent in journal::pending_ops(state_dir) {
            if intent.op != OpKind::Create
                || journal::owner_alive(intent.owner_pid, intent.owner_start)
            {
                continue;
            }
            let Some(vm) = self.store.get(intent.vm_id).await else {
                continue;
            };
            if vm.status != VmStatus::Creating || !is_pool_member_name(pool, &vm.name) {
                continue;
            }
            tracing::warn!(%pool, vm = %vm.id, "removing a pool member whose creation was interrupted");
            if self.rollback_create(&intent).await {
                let _ = journal::finish_op(state_dir, intent.op, intent.op_id);
            }
        }
    }

    /// Returns true when nothing is left to retry.
    async fn rollback_create(&self, intent: &OpIntent) -> bool {
        let state_dir = &self.cfg.state_dir;
        let id = intent.vm_id;
        if let Some(vm) = self.store.get(id).await {
            // `create()` got as far as its final record update: it completed
            // (or failed and cleaned up itself); only the intent is stale.
            if vm.status != VmStatus::Creating {
                return true;
            }
        }
        let mut ok = true;
        kill_vmm_processes(state_dir, id).await;
        for r in &intent.resources {
            if !resource_is_ours(state_dir, id, r) {
                tracing::warn!(vm = %id, resource = ?r, "ignoring a journaled resource that is not FluxVM's");
                continue;
            }
            match r {
                Resource::NbdPid { pid, start_time } => {
                    // Only the exact process we started, never a reused pid.
                    if start_time.is_some() && journal::proc_start_time(*pid) == *start_time {
                        let _ = fluxvm_core::process::terminate_pid(*pid).await;
                    }
                }
                Resource::Netns { name } => {
                    let _ = fluxvm_network::netns::cleanup(state_dir, id, name).await;
                }
                Resource::Tap { name } => {
                    let _ = fluxvm_network::cleanup_tap(name).await;
                }
                Resource::LvmLv { path } => {
                    if path.exists() {
                        ok &= fluxvm_image::storage::cleanup_lvm_lv(path).await.is_ok();
                    }
                }
                Resource::CephClone { pool_image } => {
                    ok &= fluxvm_image::storage::cleanup_ceph_rbd(&self.cfg, pool_image)
                        .await
                        .is_ok();
                }
                _ => {}
            }
        }
        let _ = fluxvm_network::dataplane::remove_sandbox_policy(&self.cfg, id);
        // The Creating placeholder, and with it the workspace.
        if self.store.get(id).await.is_some() {
            if let Err(e) = self.delete(id).await {
                tracing::warn!(vm = %id, error = %e, "removing the interrupted VM failed");
                ok = false;
            }
        }
        for r in &intent.resources {
            if let Resource::Workspace { path } = r {
                if resource_is_ours(state_dir, id, r) {
                    ok &= journal::remove_tree(path).is_ok();
                }
            }
        }
        ok
    }

    /// Removes a journaled snapshot directory, if this operation is the one that made it.
    fn remove_snapshot_of(&self, intent: &OpIntent, path: &Path) -> bool {
        let removed = journal::remove_owned_snapshot_dir(path, intent.op_id);
        if path.exists() {
            tracing::warn!(
                vm = %intent.vm_id,
                path = %path.display(),
                "keeping a snapshot directory: it is not marked as made by the operation being rolled back"
            );
        }
        removed.is_ok()
    }

    /// Snapshot and restore leave partial files, nothing else.
    fn rollback_files(&self, intent: &OpIntent) -> bool {
        let mut ok = true;
        for r in &intent.resources {
            if !resource_is_ours(&self.cfg.state_dir, intent.vm_id, r) {
                continue;
            }
            match r {
                Resource::SnapshotDir { path } => ok &= self.remove_snapshot_of(intent, path),
                Resource::TempFile { path } => match fs::remove_file(path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => ok = false,
                },
                _ => {}
            }
        }
        ok
    }

    /// An interrupted fork. Fork is all-or-nothing, so the batch is either **adopted** whole or rolled back whole.
    ///
    /// Adopted when the intent says how many children were wanted, every one reached `IdentityReset`, and every one is
    /// still a running VM: the operation only missed its last step (answering the caller), the children are valid and
    /// independent machines, and removing them would destroy running work for nothing. Anything else (a child short of
    /// `IdentityReset`, a missing or dead child, an intent from before phases were journaled) is rolled back.
    async fn settle_fork(&self, intent: &OpIntent) -> bool {
        if self.fork_batch_is_complete(intent).await {
            tracing::warn!(
                parent = %intent.vm_id,
                children = intent.fork_children.len(),
                "adopting the children of a fork that finished but was never acknowledged"
            );
            crate::audit_event(
                "vm.fork.adopted",
                &[
                    ("vm_id", &intent.vm_id.to_string()),
                    ("op_id", &intent.op_id.to_string()),
                    ("children", &intent.fork_children.len().to_string()),
                ],
            );
            // Only the parent's fork snapshot is left to remove; the children stay.
            let mut ok = true;
            for r in &intent.resources {
                if let Resource::SnapshotDir { path } = r
                    && resource_is_ours(&self.cfg.state_dir, intent.vm_id, r)
                {
                    ok &= self.remove_snapshot_of(intent, path);
                }
            }
            return ok;
        }
        self.rollback_fork(intent).await
    }

    async fn fork_batch_is_complete(&self, intent: &OpIntent) -> bool {
        use crate::journal::ForkPhase;
        let want = intent.fork_expected as usize;
        if want == 0 || intent.fork_children.len() != want {
            return false;
        }
        for c in &intent.fork_children {
            if c.phase != ForkPhase::IdentityReset {
                return false;
            }
            let Some(vm) = self.store.get(c.vm_id).await else {
                return false;
            };
            let alive = match vm.pid {
                Some(pid) => fluxvm_core::process::process_alive(pid).await,
                None => false,
            };
            if vm.status != VmStatus::Running || !alive {
                return false;
            }
        }
        true
    }

    /// Every child it started is removed, finished or not, and so is the parent's fork snapshot.
    async fn rollback_fork(&self, intent: &OpIntent) -> bool {
        let state_dir = &self.cfg.state_dir;
        let mut ok = true;
        for r in &intent.resources {
            let Resource::ForkChild { vm_id: child } = r else {
                continue;
            };
            // Always first: the record may predate the runner's pid being stored, and deleting a record does not
            // stop a VMM the record does not know about.
            kill_vmm_processes(state_dir, *child).await;
            if self.store.get(*child).await.is_some() {
                if let Err(e) = self.delete(*child).await {
                    tracing::warn!(vm = %child, error = %e, "removing a fork child failed");
                    ok = false;
                }
                continue;
            }
            // No record: the crash came before it was written, or after a
            // delete that did not finish; the child's own names remain.
            kill_vmm_processes(state_dir, *child).await;
            let _ = fluxvm_network::netns::cleanup(
                state_dir,
                *child,
                &format!("eph-{}", short_id(*child)),
            )
            .await;
            let _ = fluxvm_network::dataplane::remove_sandbox_policy(&self.cfg, *child);
            ok &=
                journal::remove_tree(&state_dir.join("instances").join(child.to_string())).is_ok();
        }
        ok & self.rollback_files(intent)
    }

    /// Removes workspaces, network namespaces and taps that no VM record and
    /// no journal intent claims. See the module docs for the safety rules.
    pub(crate) async fn sweep_orphans(&self) {
        let state_dir = &self.cfg.state_dir;
        let records = self.store.list().await;
        let mut claimed: HashSet<Uuid> = records.iter().map(|vm| vm.id).collect();
        for i in journal::pending_ops(state_dir) {
            claimed.insert(i.vm_id);
            claimed.insert(i.op_id);
            for r in &i.resources {
                if let Resource::ForkChild { vm_id } = r {
                    claimed.insert(*vm_id);
                }
            }
        }
        for d in journal::pending_deletes(state_dir) {
            claimed.insert(d.vm_id);
        }
        let shorts: HashSet<String> = claimed.iter().map(|id| short_id(*id)).collect();

        for ws in orphan_workspaces(state_dir, &claimed, SystemTime::now(), ORPHAN_DIR_GRACE) {
            let Some(id) = workspace_vm_id(state_dir, &ws) else {
                continue;
            };
            // Something still running out of it means it is not an orphan.
            if !vmm_pids_referencing(&[ws.display().to_string()]).is_empty() {
                continue;
            }
            tracing::warn!(vm = %id, path = %ws.display(), "removing an orphaned VM workspace");
            let _ = journal::remove_tree(&ws);
        }

        // The netns and tap sweeps match host-wide names (`eph-<8hex>`,
        // `eph<8hex>`) against this daemon's own records, so on a host where
        // another daemon (or another state dir) owns VMs they would look like
        // orphans and be removed. Opt in only on a host this daemon owns.
        let host_sweep = std::env::var("FLUXVM_ORPHAN_NET_SWEEP").is_ok_and(|v| v == "1");
        let netns_dir = if !host_sweep {
            None
        } else if Path::new("/run/netns").is_dir() {
            Some(Path::new("/run/netns"))
        } else if Path::new("/var/run/netns").is_dir() {
            Some(Path::new("/var/run/netns"))
        } else {
            None
        };
        if let Some(dir) = netns_dir {
            let current = unclaimed_names(dir, netns_short, &shorts);
            for name in ripe_names("netns", &current) {
                let Some(id) = netns_short(&name).and_then(id_from_short) else {
                    continue;
                };
                tracing::warn!(netns = %name, "removing an orphaned VM network namespace");
                let _ = fluxvm_network::netns::cleanup(state_dir, id, &name).await;
            }
        }

        let current: Vec<String> = unclaimed_names(Path::new("/sys/class/net"), tap_short, &shorts)
            .into_iter()
            .filter(|_| host_sweep)
            // Only tuntap devices: a bridge or veth that happens to match is not ours.
            .filter(|n| {
                Path::new("/sys/class/net")
                    .join(n)
                    .join("tun_flags")
                    .exists()
            })
            .collect();
        for name in ripe_names("tap", &current) {
            tracing::warn!(tap = %name, "removing an orphaned VM tap");
            let _ = fluxvm_network::cleanup_tap(&name).await;
        }

        let purged = crate::idempotency::purge_expired(state_dir, chrono::Utc::now().timestamp());
        if purged > 0 {
            tracing::info!(purged, "expired idempotency records removed");
        }
    }
}

/// True for the names `backfill_pool` gives members of `pool`: `<pool>-pool-<uuid>`.
fn is_pool_member_name(pool: &str, vm: &str) -> bool {
    vm.strip_prefix(pool)
        .and_then(|s| s.strip_prefix("-pool-"))
        .is_some_and(|s| Uuid::parse_str(s).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use fluxvm_core::config::Config;

    fn req(network: serde_json::Value, storage: &str, image: &str) -> CreateVmRequest {
        serde_json::from_value(serde_json::json!({
            "name": "vm",
            "image": image,
            "vcpus": 1,
            "memory_mib": 256,
            "backend": "qemu",
            "network": network,
            "storage": storage,
        }))
        .unwrap()
    }

    #[test]
    fn workspace_must_be_a_uuid_directly_under_instances() {
        let sd = Path::new("/var/lib/fluxvm");
        let id = Uuid::new_v4();
        let ws = sd.join("instances").join(id.to_string());
        assert_eq!(workspace_vm_id(sd, &ws), Some(id));
        assert_eq!(workspace_vm_id(sd, &sd.join("instances")), None);
        assert_eq!(workspace_vm_id(sd, &sd.join("instances/not-a-uuid")), None);
        assert_eq!(workspace_vm_id(sd, &ws.join("sub")), None);
        assert_eq!(
            workspace_vm_id(sd, &sd.join("instances/..").join(id.to_string())),
            None
        );
        assert_eq!(workspace_vm_id(Path::new("/other"), &ws), None);
    }

    #[test]
    fn resources_are_only_ours_when_named_for_the_vm() {
        let sd = Path::new("/var/lib/fluxvm");
        let id = Uuid::new_v4();
        let other = Uuid::new_v4();
        let short = short_id(id);
        let ours = |r: &Resource| resource_is_ours(sd, id, r);

        assert!(ours(&Resource::Netns {
            name: format!("eph-{short}")
        }));
        assert!(!ours(&Resource::Netns {
            name: format!("eph-{}", short_id(other))
        }));
        assert!(!ours(&Resource::Netns {
            name: "default".into()
        }));
        assert!(ours(&Resource::Tap {
            name: format!("eph{short}")
        }));
        assert!(!ours(&Resource::Tap { name: "br0".into() }));
        assert!(!ours(&Resource::Tap {
            name: format!("eph-{short}")
        }));

        assert!(ours(&Resource::LvmLv {
            path: PathBuf::from(format!("/dev/vg0/eph-{short}"))
        }));
        assert!(!ours(&Resource::LvmLv {
            path: PathBuf::from("/dev/vg0/base-image")
        }));
        assert!(!ours(&Resource::LvmLv {
            path: PathBuf::from(format!("/etc/vg0/eph-{short}"))
        }));
        assert!(!ours(&Resource::LvmLv {
            path: PathBuf::from(format!("/dev/eph-{short}"))
        }));

        assert!(ours(&Resource::CephClone {
            pool_image: format!("rbd/eph-{short}")
        }));
        assert!(!ours(&Resource::CephClone {
            pool_image: "rbd/fluxvm-base".into()
        }));
        assert!(!ours(&Resource::CephClone {
            pool_image: format!("-x/eph-{short}")
        }));

        let ws = sd.join("instances").join(id.to_string());
        assert!(ours(&Resource::Workspace { path: ws.clone() }));
        assert!(!ours(&Resource::Workspace {
            path: PathBuf::from("/")
        }));
        assert!(!ours(&Resource::Workspace {
            path: sd.join("instances").join(other.to_string())
        }));
        assert!(ours(&Resource::SnapshotDir {
            path: ws.join("snapshots").join("t1")
        }));
        assert!(!ours(&Resource::SnapshotDir {
            path: ws.join("snapshots")
        }));
        assert!(!ours(&Resource::SnapshotDir {
            path: ws.join("elsewhere").join("t1")
        }));
        assert!(ours(&Resource::TempFile {
            path: ws.join("root.restore.tmp")
        }));
        assert!(!ours(&Resource::TempFile {
            path: ws.join("root.raw")
        }));
        assert!(!ours(&Resource::TempFile {
            path: PathBuf::from("/etc/x.restore.tmp")
        }));
    }

    #[test]
    fn create_plan_names_what_create_will_allocate() {
        let sd = Path::new("/s");
        let id = Uuid::new_v4();
        let short = short_id(id);

        let netns = req(
            serde_json::json!({"mode": "tap", "netns": true}),
            "default",
            "/img",
        );
        let plan = planned_create_resources(sd, id, &netns);
        assert!(plan.contains(&Resource::Netns {
            name: format!("eph-{short}")
        }));
        assert!(matches!(plan[0], Resource::Workspace { .. }));

        let auto_tap = req(
            serde_json::json!({"mode": "tap", "bridge": "br0"}),
            "default",
            "/img",
        );
        assert!(
            planned_create_resources(sd, id, &auto_tap).contains(&Resource::Tap {
                name: format!("eph{short}")
            })
        );

        // A tap the caller named is not ours to remove.
        let named = req(
            serde_json::json!({"mode": "tap", "tap_name": "mytap"}),
            "default",
            "/img",
        );
        assert_eq!(planned_create_resources(sd, id, &named).len(), 1);

        let lvm = req(
            serde_json::json!({"mode": "none"}),
            "lvm-thin",
            "/dev/vg0/base",
        );
        assert!(
            planned_create_resources(sd, id, &lvm).contains(&Resource::LvmLv {
                path: PathBuf::from(format!("/dev/vg0/eph-{short}"))
            })
        );

        let ceph = req(serde_json::json!({"mode": "none"}), "ceph-rbd", "rbd/base");
        assert!(
            planned_create_resources(sd, id, &ceph).contains(&Resource::CephClone {
                pool_image: format!("rbd/eph-{short}")
            })
        );

        // Every planned resource passes the ownership check.
        for r in planned_create_resources(sd, id, &ceph)
            .iter()
            .chain(planned_create_resources(sd, id, &lvm).iter())
            .chain(planned_create_resources(sd, id, &netns).iter())
        {
            assert!(resource_is_ours(sd, id, r), "{r:?}");
        }
    }

    #[test]
    fn first_seen_waits_out_the_grace_and_forgets_vanished_names() {
        let mut seen = FirstSeen::default();
        let t0 = Instant::now();
        let grace = Duration::from_secs(120);
        let names = vec!["a".to_string(), "b".to_string()];
        assert!(seen.ripe(&names, t0, grace).is_empty());
        assert!(
            seen.ripe(&names, t0 + Duration::from_secs(119), grace)
                .is_empty()
        );
        let ripe = seen.ripe(&names, t0 + Duration::from_secs(120), grace);
        assert_eq!(ripe, names);
        // "b" disappears (claimed or cleaned) and later comes back: the clock restarts.
        seen.ripe(&["a".to_string()], t0 + Duration::from_secs(130), grace);
        let back = seen.ripe(&names, t0 + Duration::from_secs(140), grace);
        assert_eq!(back, vec!["a".to_string()]);
    }

    #[test]
    fn unclaimed_names_only_match_our_shape() {
        let td = tempfile::tempdir().unwrap();
        for n in [
            "eph-0123abcd",
            "eph-deadbeef",
            "eph-xyz",
            "eph-0123abcde",
            "br0",
            "lo",
        ] {
            fs::write(td.path().join(n), b"").unwrap();
        }
        let known: HashSet<String> = ["deadbeef".to_string()].into();
        let mut got = unclaimed_names(td.path(), netns_short, &known);
        got.sort();
        assert_eq!(got, vec!["eph-0123abcd".to_string()]);
        // A netns name is not a tap name: "eph-..." is not "eph" + 8 hex.
        assert!(unclaimed_names(td.path(), tap_short, &HashSet::new()).is_empty());
    }

    #[test]
    fn orphan_workspaces_skip_claimed_young_and_foreign_entries() {
        let td = tempfile::tempdir().unwrap();
        let sd = td.path();
        let inst = sd.join("instances");
        let (orphan, claimed, young) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        for id in [orphan, claimed] {
            fs::create_dir_all(inst.join(id.to_string())).unwrap();
        }
        fs::create_dir_all(inst.join("not-a-uuid")).unwrap();
        fs::write(inst.join(Uuid::new_v4().to_string()), b"a file").unwrap();
        fs::create_dir_all(inst.join(young.to_string())).unwrap();
        let claimed_set: HashSet<Uuid> = [claimed].into();

        // Everything is brand new: nothing is old enough.
        assert!(
            orphan_workspaces(sd, &claimed_set, SystemTime::now(), ORPHAN_DIR_GRACE).is_empty()
        );

        // An hour and a bit later, only unclaimed UUID directories qualify.
        let later = SystemTime::now() + ORPHAN_DIR_GRACE + Duration::from_secs(60);
        let mut got = orphan_workspaces(sd, &claimed_set, later, ORPHAN_DIR_GRACE);
        got.sort();
        let mut want = vec![inst.join(orphan.to_string()), inst.join(young.to_string())];
        want.sort();
        assert_eq!(got, want);
    }

    /// Tempdir under `/tmp` with a short prefix. Default `tempfile` paths on macOS
    /// (`$TMPDIR/.../instances/<uuid>/qmp.sock`) overflow `sockaddr_un` (~104 bytes).
    fn short_tempdir() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("fv")
            .tempdir_in("/tmp")
            .expect("short /tmp dir for unix sockets")
    }

    fn manager(dir: &Path) -> std::sync::Arc<VmManager> {
        let cfg = Config {
            state_dir: dir.join("state"),
            run_dir: dir.join("run"),
            ..Config::default()
        };
        VmManager::new(cfg).unwrap()
    }

    fn creating_record(id: Uuid, workspace: &Path, age_secs: i64) -> fluxvm_core::model::VmRecord {
        let mut v = serde_json::json!({
            "id": id,
            "name": "stuck",
            "backend": "qemu",
            "status": "creating",
            "pid": null,
            "created_at": (Utc::now() - chrono::Duration::seconds(age_secs)).to_rfc3339(),
            "expires_at": null,
            "workspace": workspace,
            "disk": workspace.join("root.qcow2"),
            "seed_disk": null,
            "tap_name": null,
            "control_socket": null,
            "log_path": workspace.join("console.log"),
            "error": null,
            "request": {
                "name": "stuck", "image": "/img", "vcpus": 1, "memory_mib": 256,
                "backend": "qemu", "network": {"mode": "none"}
            }
        });
        v["status"] = serde_json::json!("creating");
        serde_json::from_value(v).unwrap()
    }

    /// A stopped `vz` VM with a disk, which takes disk-only snapshots without a runner.
    async fn stopped_vz_vm(m: &VmManager) -> (Uuid, PathBuf) {
        let id = Uuid::new_v4();
        let ws = m.cfg.state_dir.join("instances").join(id.to_string());
        fs::create_dir_all(&ws).unwrap();
        let mut vm = creating_record(id, &ws, 0);
        vm.backend = BackendKind::Vz;
        vm.status = VmStatus::Stopped;
        vm.disk = ws.join("root.raw");
        fs::write(&vm.disk, b"disk").unwrap();
        m.store.insert_with_cid(vm, false, 3).await.unwrap();
        (id, ws)
    }

    #[tokio::test]
    async fn a_refused_snapshot_never_costs_a_later_one_of_the_same_tag() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let (id, ws) = stopped_vz_vm(&m).await;
        // Saving memory needs a running guest.
        m.create_vm_snapshot(id, "t1").await.unwrap_err();
        let left = journal::pending_ops(&m.cfg.state_dir).len();
        m.create_vm_snapshot_with(id, "t1", false).await.unwrap();
        m.replay_pending_ops().await;
        assert!(
            ws.join("snapshots/t1/disk.raw").is_file(),
            "rollback removed a successful snapshot"
        );
        assert_eq!(left, 0, "the refused request left a journal entry");
    }

    #[tokio::test]
    async fn a_stale_entry_never_removes_a_snapshot_it_did_not_create() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let sd = m.cfg.state_dir.clone();
        let (id, ws) = stopped_vz_vm(&m).await;
        let dir = ws.join("snapshots").join("t1");
        // What earlier versions left on disk: the tag listed, the directory unmarked.
        let resources = vec![Resource::SnapshotDir { path: dir.clone() }];
        drop(OpGuard::begin(&sd, OpKind::Snapshot, Uuid::new_v4(), id, resources.clone()).unwrap());
        // And an attempt of this version whose tag was since deleted and taken again.
        drop(claimed_snapshot(&sd, id, &dir));
        m.delete_vm_snapshot(id, "t1").await.unwrap();
        m.create_vm_snapshot_with(id, "t1", false).await.unwrap();
        // A fork entry gets no more say over it.
        drop(OpGuard::begin(&sd, OpKind::Fork, Uuid::new_v4(), id, resources).unwrap());
        m.replay_pending_ops().await;
        assert!(dir.join("disk.raw").is_file());
        assert!(journal::pending_ops(&sd).is_empty());
    }

    #[tokio::test]
    async fn an_interrupted_snapshot_holds_its_tag_until_it_is_rolled_back() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let sd = m.cfg.state_dir.clone();
        let (id, ws) = stopped_vz_vm(&m).await;
        let dir = ws.join("snapshots").join("t1");
        drop(claimed_snapshot(&sd, id, &dir));
        let refused = m.create_vm_snapshot_with(id, "t1", false).await;
        assert!(format!("{:#}", refused.unwrap_err()).contains("unfinished"));
        m.replay_pending_ops().await;
        assert!(!dir.exists());
        m.create_vm_snapshot_with(id, "t1", false).await.unwrap();
        assert!(!journal::snapshot_dir_unfinished(&dir));
        // A second request for a completed tag is refused and leaves it, and no entry, behind.
        m.create_vm_snapshot_with(id, "t1", false)
            .await
            .unwrap_err();
        assert!(dir.join("disk.raw").is_file());
        assert!(journal::pending_ops(&sd).is_empty());
    }

    #[tokio::test]
    async fn a_refused_fork_or_restore_leaves_no_entry() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let sd = m.cfg.state_dir.clone();
        // A "running" vz guest with no runner: the fork's snapshot fails.
        let (id, ws) = stopped_vz_vm(&m).await;
        let mut vm = m.get(id).await.unwrap();
        vm.status = VmStatus::Running;
        m.store.update(vm.clone()).await.unwrap();
        m.fork_vm(id, 1, None, None).await.unwrap_err();
        assert!(journal::pending_ops(&sd).is_empty());
        assert_eq!(fs::read_dir(ws.join("snapshots")).unwrap().count(), 0);
        // An in-place restore of a snapshot that is not there.
        vm.backend = BackendKind::FluxVm;
        m.store.update(vm).await.unwrap();
        m.restore_vm_snapshot(id, "nope").await.unwrap_err();
        assert!(journal::pending_ops(&sd).is_empty());
    }

    #[tokio::test]
    async fn a_running_record_whose_runner_died_is_not_taken_as_running() {
        let td = short_tempdir();
        let ws = td.path().join("vm");
        let mut vm = creating_record(Uuid::new_v4(), &ws, 0);
        vm.backend = fluxvm_core::model::BackendKind::Vz;
        vm.status = VmStatus::Running;
        let spawn = |arg: &str| {
            tokio::process::Command::new("sh")
                .args(["-c", "sleep 60; :", arg])
                .kill_on_drop(true)
                .spawn()
                .unwrap()
        };
        let runner = spawn(&ws.join("vz-config.json").display().to_string());
        vm.pid = runner.id();
        assert!(!crate::running_vmm_gone(&vm).await);
        // The pid now belongs to something else, as after a host reboot.
        let other = spawn("unrelated");
        vm.pid = other.id();
        assert!(crate::running_vmm_gone(&vm).await);
        let mut dead = std::process::Command::new("true").spawn().unwrap();
        vm.pid = Some(dead.id());
        dead.wait().unwrap();
        assert!(crate::running_vmm_gone(&vm).await);
    }

    #[tokio::test]
    async fn abandoned_create_is_rolled_back_with_its_placeholder() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let sd = m.cfg.state_dir.clone();
        let id = Uuid::new_v4();
        let ws = sd.join("instances").join(id.to_string());
        fs::create_dir_all(ws.join("junk")).unwrap();
        m.store
            .insert_with_cid(creating_record(id, &ws, 1), false, 3)
            .await
            .unwrap();
        let guard = journal::OpGuard::begin(
            &sd,
            OpKind::Create,
            id,
            id,
            vec![Resource::Workspace { path: ws.clone() }],
        )
        .unwrap();

        // The owner (this process) is alive: nothing happens.
        m.replay_pending_ops().await;
        assert!(ws.exists());
        assert!(m.store.get(id).await.is_some());

        // Dropped without finish(): abandoned, so the next pass rolls it back.
        drop(guard);
        m.replay_pending_ops().await;
        assert!(!ws.exists());
        assert!(m.store.get(id).await.is_none());
        assert!(journal::pending_ops(&sd).is_empty());
    }

    #[tokio::test]
    async fn deleting_a_pool_removes_the_member_its_dead_creator_left() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let sd = m.cfg.state_dir.clone();
        m.pools
            .insert(fluxvm_core::model::PoolRecord {
                name: "web".into(),
                size: 1,
                template: req(serde_json::json!({"mode": "none"}), "default", "/img"),
                members: vec![],
                claimed_total: 1,
            })
            .await
            .unwrap();
        // The orphan, and one of another pool whose name starts the same way.
        let mut ids = Vec::new();
        for (cid, name) in [
            (3, format!("web-pool-{}", Uuid::new_v4())),
            (4, format!("web-pool-2-pool-{}", Uuid::new_v4())),
        ] {
            let id = Uuid::new_v4();
            let ws = sd.join("instances").join(id.to_string());
            fs::create_dir_all(&ws).unwrap();
            let mut rec = creating_record(id, &ws, 1);
            rec.name = name;
            m.store.insert_with_cid(rec, false, cid).await.unwrap();
            let resources = vec![Resource::Workspace { path: ws }];
            drop(journal::OpGuard::begin(&sd, OpKind::Create, id, id, resources).unwrap());
            ids.push(id);
        }
        m.delete_pool("web").await.unwrap();
        assert!(m.store.get(ids[0]).await.is_none());
        assert!(m.store.get(ids[1]).await.is_some());
        assert_eq!(journal::pending_ops(&sd).len(), 1);
    }

    #[tokio::test]
    async fn completed_create_only_loses_its_stale_intent() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let sd = m.cfg.state_dir.clone();
        let id = Uuid::new_v4();
        let ws = sd.join("instances").join(id.to_string());
        fs::create_dir_all(&ws).unwrap();
        let mut rec = creating_record(id, &ws, 1);
        rec.status = VmStatus::Stopped;
        m.store.insert_with_cid(rec, false, 3).await.unwrap();
        let guard = journal::OpGuard::begin(
            &sd,
            OpKind::Create,
            id,
            id,
            vec![Resource::Workspace { path: ws.clone() }],
        )
        .unwrap();
        drop(guard);
        m.replay_pending_ops().await;
        assert!(ws.exists(), "a finished VM must keep its workspace");
        assert!(m.store.get(id).await.is_some());
        assert!(journal::pending_ops(&sd).is_empty());
    }

    #[tokio::test]
    async fn journal_cannot_aim_rollback_at_foreign_paths() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let sd = m.cfg.state_dir.clone();
        let victim = td.path().join("precious");
        fs::create_dir_all(&victim).unwrap();
        let id = Uuid::new_v4();
        let guard = journal::OpGuard::begin(
            &sd,
            OpKind::Create,
            id,
            id,
            vec![Resource::Workspace {
                path: victim.clone(),
            }],
        )
        .unwrap();
        drop(guard);
        m.replay_pending_ops().await;
        assert!(victim.exists());
        assert!(journal::pending_ops(&sd).is_empty());
    }

    /// A journaled snapshot of `vm` that has made `dir` and not finished.
    fn claimed_snapshot(sd: &Path, vm: Uuid, dir: &Path) -> OpGuard {
        let op_id = Uuid::new_v4();
        let resources = vec![Resource::SnapshotDir {
            path: dir.to_path_buf(),
        }];
        let guard = OpGuard::begin(sd, OpKind::Snapshot, op_id, vm, resources).unwrap();
        assert!(journal::claim_snapshot_dir(dir, op_id).unwrap());
        guard
    }

    #[tokio::test]
    async fn abandoned_snapshot_loses_its_partial_dir_only() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let sd = m.cfg.state_dir.clone();
        let vm = Uuid::new_v4();
        let ws = sd.join("instances").join(vm.to_string());
        let partial = ws.join("snapshots").join("t1");
        let good = ws.join("snapshots").join("t0");
        fs::create_dir_all(&good).unwrap();
        let guard = claimed_snapshot(&sd, vm, &partial);
        drop(guard);
        m.replay_pending_ops().await;
        assert!(!partial.exists());
        assert!(good.exists());
        assert!(journal::pending_ops(&sd).is_empty());
    }

    #[tokio::test]
    async fn snapshot_rollback_waits_while_the_hypervisor_is_still_staging() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let sd = m.cfg.state_dir.clone();
        let vm = Uuid::new_v4();
        let ws = sd.join("instances").join(vm.to_string());
        let tag = ws.join("snapshots").join("t1");
        let stage = tag.join(".fluxvm-snapshot-abc");
        let guard = claimed_snapshot(&sd, vm, &tag);
        fs::create_dir_all(&stage).unwrap();
        fs::write(stage.join("rootfs"), b"partial").unwrap();
        drop(guard);
        m.replay_pending_ops().await;
        assert!(stage.exists(), "rolled back under a live writer");
        assert_eq!(journal::pending_ops(&sd).len(), 1);
        assert_eq!(journal::pending_ops(&sd)[0].attempts, 0);
        // Once the staging directory is gone (published or removed), rollback runs.
        fs::remove_dir_all(&stage).unwrap();
        m.replay_pending_ops().await;
        assert!(!tag.exists());
        assert!(journal::pending_ops(&sd).is_empty());
    }

    /// A fork intent whose owner has gone, with `phases` for as many children as given.
    fn abandoned_fork(
        sd: &Path,
        parent: Uuid,
        expected: u32,
        children: &[(Uuid, journal::ForkPhase)],
    ) -> PathBuf {
        let snap = sd
            .join("instances")
            .join(parent.to_string())
            .join("snapshots")
            .join("fork-t");
        let op_id = Uuid::new_v4();
        assert!(journal::claim_snapshot_dir(&snap, op_id).unwrap());
        let g = journal::OpGuard::begin(
            sd,
            OpKind::Fork,
            op_id,
            parent,
            vec![Resource::SnapshotDir { path: snap.clone() }],
        )
        .unwrap();
        g.fork_expect(expected).unwrap();
        for (id, phase) in children {
            g.record(Resource::ForkChild { vm_id: *id }).unwrap();
            g.fork_phase(*id, *phase).unwrap();
        }
        drop(g);
        snap
    }

    async fn child_record(m: &VmManager, id: Uuid, running: bool) {
        let ws = m.cfg.state_dir.join("instances").join(id.to_string());
        fs::create_dir_all(&ws).unwrap();
        let mut rec = creating_record(id, &ws, 1);
        rec.name = format!("c-{}", &id.to_string()[..4]);
        if running {
            rec.status = VmStatus::Running;
            // This process: certainly alive, and the adopt path never signals it.
            rec.pid = Some(std::process::id());
        } else {
            rec.status = VmStatus::Stopped;
        }
        m.store.insert_with_cid(rec, false, 3).await.unwrap();
    }

    #[tokio::test]
    async fn a_fork_whose_children_all_finished_is_adopted_not_destroyed() {
        use journal::ForkPhase::IdentityReset;
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let sd = m.cfg.state_dir.clone();
        let parent = Uuid::new_v4();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        child_record(&m, a, true).await;
        child_record(&m, b, true).await;
        let snap = abandoned_fork(&sd, parent, 2, &[(a, IdentityReset), (b, IdentityReset)]);
        m.replay_pending_ops().await;
        assert!(
            m.store.get(a).await.is_some(),
            "a finished child was removed"
        );
        assert!(
            m.store.get(b).await.is_some(),
            "a finished child was removed"
        );
        assert!(!snap.exists(), "the parent's fork snapshot must still go");
        assert!(journal::pending_ops(&sd).is_empty());
    }

    #[tokio::test]
    async fn a_fork_with_one_unfinished_child_is_rolled_back_whole() {
        use journal::ForkPhase::{IdentityReset, Restored};
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let sd = m.cfg.state_dir.clone();
        let parent = Uuid::new_v4();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        // Stopped records: rollback deletes them, and must never be able to signal this process.
        child_record(&m, a, false).await;
        child_record(&m, b, false).await;
        let snap = abandoned_fork(&sd, parent, 2, &[(a, IdentityReset), (b, Restored)]);
        m.replay_pending_ops().await;
        assert!(m.store.get(a).await.is_none());
        assert!(m.store.get(b).await.is_none());
        assert!(!snap.exists());
        assert!(journal::pending_ops(&sd).is_empty());
    }

    #[tokio::test]
    async fn a_fork_short_of_its_expected_children_or_without_phases_is_rolled_back() {
        use journal::ForkPhase::IdentityReset;
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let sd = m.cfg.state_dir.clone();
        let parent = Uuid::new_v4();
        // Three wanted, only one recorded.
        let a = Uuid::new_v4();
        child_record(&m, a, false).await;
        abandoned_fork(&sd, parent, 3, &[(a, IdentityReset)]);
        m.replay_pending_ops().await;
        assert!(
            m.store.get(a).await.is_none(),
            "a partial batch was adopted"
        );
        // An intent from before phases existed (expected = 0).
        let b = Uuid::new_v4();
        child_record(&m, b, false).await;
        abandoned_fork(&sd, parent, 0, &[(b, IdentityReset)]);
        m.replay_pending_ops().await;
        assert!(
            m.store.get(b).await.is_none(),
            "an old-format intent was adopted"
        );
    }

    /// A fork whose child runner was never recorded on its VM record leaves a live runner behind; recovery must stop it.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn rolling_back_a_fork_stops_a_runner_the_record_does_not_know() {
        use std::os::unix::process::CommandExt;
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let sd = m.cfg.state_dir.clone();
        let parent = Uuid::new_v4();
        let child = Uuid::new_v4();
        let ws = sd.join("instances").join(child.to_string());
        // Stands in for fluxvm-vz-runner: argv[0] and the config path are what recovery matches on.
        let mut dummy = std::process::Command::new("/bin/sleep")
            .arg("30")
            .arg0(format!(
                "fluxvm-vz-runner run --config {}/vz-config.json",
                ws.display()
            ))
            .spawn()
            .unwrap();
        child_record(&m, child, false).await; // a record with no pid, as a crash mid-start leaves
        abandoned_fork(&sd, parent, 1, &[(child, journal::ForkPhase::Restored)]);
        m.replay_pending_ops().await;
        let mut gone = false;
        for _ in 0..40 {
            if dummy.try_wait().unwrap().is_some() {
                gone = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let _ = dummy.kill();
        assert!(gone, "the child's runner was left running");
        assert!(m.store.get(child).await.is_none());
    }

    #[tokio::test]
    async fn stuck_creating_record_is_reclaimed_by_reconcile() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let id = Uuid::new_v4();
        let ws = m.cfg.state_dir.join("instances").join(id.to_string());
        fs::create_dir_all(&ws).unwrap();
        // Older than STUCK_CREATING_GRACE, no journal intent at all.
        m.store
            .insert_with_cid(creating_record(id, &ws, 3600), false, 3)
            .await
            .unwrap();
        // A young Creating record next to it must survive.
        let young = Uuid::new_v4();
        let young_ws = m.cfg.state_dir.join("instances").join(young.to_string());
        fs::create_dir_all(&young_ws).unwrap();
        m.store
            .insert_with_cid(creating_record(young, &young_ws, 1), false, 4)
            .await
            .unwrap();
        m.reconcile().await.unwrap();
        assert!(m.store.get(id).await.is_none());
        assert!(!ws.exists());
        assert!(m.store.get(young).await.is_some());
        assert!(young_ws.exists());
    }

    #[tokio::test]
    async fn a_deleted_qmp_socket_is_reported_and_fails_fast() {
        let td = short_tempdir();
        let m = manager(td.path());
        let id = Uuid::new_v4();
        let ws = m.cfg.state_dir.join("instances").join(id.to_string());
        fs::create_dir_all(&ws).unwrap();
        // Stands in for a live QEMU: the VM's id is on its command line.
        let mut qemu = tokio::process::Command::new("sh")
            .args(["-c", "sleep 60; :", &id.to_string()])
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let socket = fluxvm_qemu::qmp_socket_path(&m.cfg, id);
        fs::create_dir_all(socket.parent().unwrap()).unwrap();
        let mut rec = creating_record(id, &ws, 0);
        rec.status = VmStatus::Running;
        rec.pid = qemu.id();
        rec.control_socket = Some(socket.clone());
        m.store.insert_with_cid(rec, false, 3).await.unwrap();

        m.reconcile().await.unwrap();
        let vm = m.store.get(id).await.unwrap();
        assert_eq!(vm.status, VmStatus::Running);
        let error = vm.error.unwrap();
        assert!(error.starts_with(fluxvm_qemu::QMP_SOCKET_LOST), "{error}");
        assert!(error.contains(&format!("fluxctl restart {id}")), "{error}");

        // Well under the QMP timeout.
        let paused = tokio::time::timeout(std::time::Duration::from_secs(3), m.pause(id))
            .await
            .expect("pause waited for the missing socket");
        let why = format!("{:#}", paused.unwrap_err());
        assert!(why.contains(fluxvm_qemu::QMP_SOCKET_LOST), "{why}");

        // Something at the path again: the report is withdrawn.
        fs::write(&socket, "").unwrap();
        m.reconcile().await.unwrap();
        assert_eq!(m.store.get(id).await.unwrap().error, None);

        // Stop still ends the VM, and takes the report with it.
        fs::remove_file(&socket).unwrap();
        m.reconcile().await.unwrap();
        assert!(m.store.get(id).await.unwrap().error.is_some());
        // Reaped as it exits, as a QEMU whose daemon restarted is.
        let reaper = tokio::spawn(async move { qemu.wait().await });
        let stopped = m.stop(id).await.unwrap();
        assert_eq!(stopped.status, VmStatus::Stopped);
        assert_eq!(stopped.error, None);
        reaper.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn reconcile_records_a_running_qemu_machine_type() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let td = short_tempdir();
        let m = manager(td.path());
        let id = Uuid::new_v4();
        let ws = m.cfg.state_dir.join("instances").join(id.to_string());
        fs::create_dir_all(&ws).unwrap();
        // Prefer the short run_dir QMP path (production); also record it on the VM.
        let qmp_path = fluxvm_qemu::qmp_socket_path(&m.cfg, id);
        fs::create_dir_all(qmp_path.parent().unwrap()).unwrap();
        let listener = tokio::net::UnixListener::bind(&qmp_path).unwrap();
        let qmp = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (r, mut w) = stream.into_split();
            let mut r = BufReader::new(r);
            let mut line = String::new();
            w.write_all(b"{\"QMP\":{\"version\":{}}}\n").await.unwrap();
            r.read_line(&mut line).await.unwrap();
            w.write_all(b"{\"return\":{}}\n").await.unwrap();
            line.clear();
            r.read_line(&mut line).await.unwrap();
            w.write_all(b"{\"return\":\"pc-q35-noble-machine\"}\n")
                .await
                .unwrap();
            line
        });
        let mut rec = creating_record(id, &ws, 0);
        rec.status = VmStatus::Running;
        rec.pid = Some(std::process::id());
        rec.control_socket = Some(qmp_path);
        m.store.insert_with_cid(rec, false, 3).await.unwrap();
        m.reconcile().await.unwrap();
        assert!(qmp.await.unwrap().contains("qom-get"));
        let labels = m.store.get(id).await.unwrap().labels;
        assert_eq!(
            labels
                .get(crate::live_migration::MACHINE_TYPE_LABEL)
                .map(String::as_str),
            Some("pc-q35-noble")
        );
    }

    #[tokio::test]
    async fn an_expired_receiver_still_receiving_gets_a_fresh_ttl() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let td = short_tempdir();
        let m = manager(td.path());
        let id = Uuid::new_v4();
        let ws = m.cfg.run_dir.join("mr").join(id.to_string());
        fs::create_dir_all(&ws).unwrap();
        let listener = tokio::net::UnixListener::bind(ws.join("qmp.sock")).unwrap();
        let qmp = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (r, mut w) = stream.into_split();
            let mut r = BufReader::new(r);
            let mut line = String::new();
            w.write_all(b"{\"QMP\":{\"version\":{}}}\n").await.unwrap();
            r.read_line(&mut line).await.unwrap();
            w.write_all(b"{\"return\":{}}\n").await.unwrap();
            line.clear();
            r.read_line(&mut line).await.unwrap();
            w.write_all(b"{\"return\":{\"status\":\"active\"}}\n")
                .await
                .unwrap();
        });
        let rec = fluxvm_core::model::MigrationReceiver {
            id,
            uri: "tcp:127.0.0.1:1".into(),
            listen_uri: String::new(),
            token: "t".into(),
            expires_at_unix: 1,
            pid: 0,
            qmp_socket: ws.join("qmp.sock"),
            workspace: ws.clone(),
            disk: ws.join("disk.raw"),
            cgroup_path: None,
            vcpus: 0,
            memory_mib: 0,
            tls: None,
            source_id: None,
            capabilities: Default::default(),
        };
        m.write_receiver(&rec).unwrap();
        m.reap_migration_receivers().await;
        qmp.await.unwrap();
        let kept = m.read_receiver(id).unwrap();
        assert!(kept.expires_at_unix > chrono::Utc::now().timestamp() as u64);
    }

    #[tokio::test]
    async fn adopt_receiver_placeholder_survives_reconcile() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let id = Uuid::new_v4();
        let ws = m.cfg.state_dir.join("instances").join(id.to_string());
        fs::create_dir_all(&ws).unwrap();
        // The placeholder inherits an old source `created_at`.
        m.store
            .insert_with_cid(creating_record(id, &ws, 3600), false, 3)
            .await
            .unwrap();
        fs::create_dir_all(m.receiver_dir()).unwrap();
        fs::write(m.receiver_dir().join(format!("{id}.json")), "{}").unwrap();
        m.reconcile().await.unwrap();
        assert!(m.store.get(id).await.is_some());
        assert!(ws.exists());
    }

    /// A stopped VM whose `delete()` journaled its intent and went no further.
    async fn interrupted_delete(m: &VmManager, labels: &[(&str, &str)]) -> (Uuid, PathBuf) {
        let id = Uuid::new_v4();
        let ws = m.cfg.state_dir.join("instances").join(id.to_string());
        fs::create_dir_all(&ws).unwrap();
        let mut rec = creating_record(id, &ws, 1);
        rec.status = VmStatus::Stopped;
        for (k, v) in labels {
            rec.labels.insert(k.to_string(), v.to_string());
        }
        m.store.insert_with_cid(rec, false, 3).await.unwrap();
        drop(journal::begin_delete(&m.cfg.state_dir, &delete_intent(id, &ws)).unwrap());
        (id, ws)
    }

    fn delete_intent(id: Uuid, ws: &Path) -> journal::DeleteIntent {
        journal::DeleteIntent {
            vm_id: id,
            workspace: ws.to_path_buf(),
            jail_path: None,
            lvm_lv: None,
            vm: None,
        }
    }

    #[tokio::test]
    async fn a_delete_interrupted_before_the_record_was_removed_is_finished() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let (id, ws) = interrupted_delete(&m, &[]).await;
        m.replay_pending_deletes().await;
        assert!(m.store.get(id).await.is_none());
        assert!(!ws.exists());
        assert!(journal::pending_deletes(&m.cfg.state_dir).is_empty());
    }

    #[tokio::test]
    async fn a_running_delete_is_left_to_finish() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let (id, ws) = interrupted_delete(&m, &[]).await;
        let running = journal::begin_delete(&m.cfg.state_dir, &delete_intent(id, &ws)).unwrap();
        m.replay_pending_deletes().await;
        assert!(m.store.get(id).await.is_some());
        assert!(ws.exists());
        assert!(journal::delete_pending(&m.cfg.state_dir, id));
        drop(running);
        m.replay_pending_deletes().await;
        assert!(m.store.get(id).await.is_none());
    }

    #[tokio::test]
    async fn an_interrupted_delete_of_a_since_protected_vm_is_dropped() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let (id, ws) = interrupted_delete(&m, &[(fluxvm_core::protect::LABEL, "true")]).await;
        m.replay_pending_deletes().await;
        assert!(m.store.get(id).await.is_some());
        assert!(ws.exists());
        assert!(!journal::delete_pending(&m.cfg.state_dir, id));
    }

    #[tokio::test]
    async fn a_delete_that_reported_failure_is_not_replayed_but_an_interrupted_one_stays() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let sd = m.cfg.state_dir.clone();
        let (id, ws) = interrupted_delete(&m, &[]).await;
        // A directory where the store writes its temp file makes `remove` fail.
        let block = sd.join("vms.json.tmp");
        fs::create_dir(&block).unwrap();

        // Replaying the interrupted delete fails: it is still owed.
        m.replay_pending_deletes().await;
        assert!(m.store.get(id).await.is_some());
        assert!(journal::delete_pending(&sd, id));

        // A first-time delete that fails leaves nothing to replay.
        journal::finish_delete(&sd, id).unwrap();
        assert!(m.delete(id).await.is_err());
        assert!(!journal::delete_pending(&sd, id));
        fs::remove_dir(&block).unwrap();
        m.replay_pending_deletes().await;
        assert!(m.store.get(id).await.is_some());
        assert!(ws.exists());
    }

    #[tokio::test]
    async fn a_vm_is_not_imported_while_its_delete_is_unfinished() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let id = Uuid::new_v4();
        let ws = m.cfg.state_dir.join("instances").join(id.to_string());
        drop(journal::begin_delete(&m.cfg.state_dir, &delete_intent(id, &ws)).unwrap());
        let err = m.import_hibernated(id).await.unwrap_err();
        assert!(err.to_string().contains("has not finished"), "{err:#}");
    }

    /// After a reboot, or once the export has died, `nbd_pid` is free for any
    /// other process.
    #[cfg(unix)]
    #[tokio::test]
    async fn delete_does_not_signal_a_reused_nbd_pid() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let mut stranger = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap();
        let id = Uuid::new_v4();
        let ws = m.cfg.state_dir.join("instances").join(id.to_string());
        fs::create_dir_all(&ws).unwrap();
        let mut rec = creating_record(id, &ws, 1);
        rec.status = VmStatus::Stopped;
        rec.request.storage = StorageBackend::Nbd;
        rec.nbd_pid = Some(stranger.id());
        m.store.insert_with_cid(rec, false, 3).await.unwrap();
        m.delete(id).await.unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let exited = stranger.try_wait().unwrap();
        let _ = stranger.kill();
        let _ = stranger.wait();
        assert!(
            exited.is_none(),
            "delete signalled a process that is not this VM's qemu-nbd: {exited:?}"
        );
    }

    /// Stands in for a VMM or sidecar: a process with `arg` on its command line,
    /// reaped as soon as it exits.
    #[cfg(unix)]
    fn process_naming(arg: &str) -> (u32, tokio::task::JoinHandle<()>) {
        let mut child = tokio::process::Command::new("sh")
            .args(["-c", "while :; do sleep 1; done", arg])
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pid = child.id().unwrap();
        let reaper = tokio::spawn(async move {
            let _ = child.wait().await;
        });
        (pid, reaper)
    }

    /// After a reboot, or once a process has died, its recorded pid is free for
    /// any other process.
    #[cfg(unix)]
    #[tokio::test]
    async fn stop_and_kill_signal_only_processes_that_are_still_the_vms() {
        for hard in [false, true] {
            for ours in [false, true] {
                let td = tempfile::tempdir().unwrap();
                let m = manager(td.path());
                let id = Uuid::new_v4();
                let ws = m.cfg.state_dir.join("instances").join(id.to_string());
                fs::create_dir_all(&ws).unwrap();
                let dir = if ours {
                    ws.clone()
                } else {
                    td.path().join("somebody-else")
                };
                let spawned: Vec<_> = ["api.sock", "virtiofs-0.sock", "swtpm.sock"]
                    .iter()
                    .map(|f| process_naming(&dir.join(f).display().to_string()))
                    .collect();
                // Let each shell finish its exec.
                tokio::time::sleep(Duration::from_millis(100)).await;
                let mut rec = creating_record(id, &ws, 1);
                rec.status = VmStatus::Running;
                rec.pid = Some(spawned[0].0);
                rec.virtiofsd_pids = vec![spawned[1].0];
                rec.swtpm_pid = Some(spawned[2].0);
                m.store.insert_with_cid(rec, false, 3).await.unwrap();
                let stopped = if hard {
                    m.kill(id).await.unwrap()
                } else {
                    m.stop_with(id, false).await.unwrap()
                };
                assert_eq!(stopped.status, VmStatus::Stopped);
                assert!(stopped.pid.is_none() && stopped.swtpm_pid.is_none());
                tokio::time::sleep(Duration::from_millis(200)).await;
                for (pid, reaper) in spawned {
                    assert_eq!(reaper.is_finished(), ours, "hard={hard} pid={pid}");
                    if !reaper.is_finished() {
                        fluxvm_core::process::terminate_pid(pid).await.unwrap();
                    }
                }
            }
        }
    }

    /// The same for a migration receiver's recorded pid.
    #[cfg(unix)]
    #[tokio::test]
    async fn deleting_a_receiver_does_not_signal_a_reused_pid() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let (pid, reaper) = process_naming("somebody-else");
        let id = Uuid::new_v4();
        let rec: fluxvm_core::model::MigrationReceiver =
            serde_json::from_value(serde_json::json!({
                "id": id,
                "uri": "tcp:127.0.0.1:4444",
                "listen_uri": "",
                "token": "t",
                "expires_at_unix": 0,
                "pid": pid,
                "qmp_socket": td.path().join("mr/qmp.sock"),
                "workspace": td.path().join("mr"),
                "disk": "/srv/shared/m1.raw",
                "vcpus": 0,
                "memory_mib": 0,
            }))
            .unwrap();
        m.write_receiver(&rec).unwrap();
        m.delete_migration_receiver(id).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!reaper.is_finished(), "an unrelated process was signalled");
        fluxvm_core::process::terminate_pid(pid).await.unwrap();
    }

    /// A `delete()` of a stopped VM that died right after removing the record.
    async fn crash_after_record_removed(m: &VmManager, rec: fluxvm_core::model::VmRecord) {
        let intent = journal::DeleteIntent::of(&rec);
        m.store
            .insert_with_cid(rec.clone(), false, 3)
            .await
            .unwrap();
        drop(journal::begin_delete(&m.cfg.state_dir, &intent).unwrap());
        m.store.remove(rec.id).await.unwrap();
    }

    fn stopped_record(m: &VmManager) -> fluxvm_core::model::VmRecord {
        let id = Uuid::new_v4();
        let ws = m.cfg.state_dir.join("instances").join(id.to_string());
        fs::create_dir_all(&ws).unwrap();
        let mut rec = creating_record(id, &ws, 1);
        rec.status = VmStatus::Stopped;
        rec
    }

    /// A VM on a shared disk, with a Pod identity, policies and a clone base.
    async fn deletable_with_everything(
        m: &VmManager,
        dir: &Path,
        pod: &str,
    ) -> (fluxvm_core::model::VmRecord, PathBuf, PathBuf) {
        let mut rec = stopped_record(m);
        let disk = dir.join(format!("{}.raw", rec.id));
        fs::write(&disk, [0u8; 512]).unwrap();
        let base = m
            .cfg
            .state_dir
            .join("images/clones")
            .join(format!("{}.qcow2", rec.id));
        fs::create_dir_all(base.parent().unwrap()).unwrap();
        fs::write(&base, b"base").unwrap();
        let jail = dir.join(format!("jail-{}", rec.id));
        fs::create_dir_all(&jail).unwrap();
        rec.disk = disk.clone();
        rec.jail_path = Some(jail);
        rec.request.storage = StorageBackend::Shared;
        rec.request.image = base.clone();
        rec.request.pod_uid = Some(pod.to_string());
        m.claim_shared_disk(&disk, rec.id, &[]).await.unwrap();
        fluxvm_network::pod_identity::pod_id_for(&m.cfg, pod).unwrap();
        fluxvm_network::qemu_egress::save_vm_policy(&m.cfg.state_dir, rec.id, &Default::default())
            .unwrap();
        (rec, disk, base)
    }

    fn pod_ids(m: &VmManager) -> String {
        fs::read_to_string(m.cfg.state_dir.join("network-groups/pod-ids.json")).unwrap()
    }

    fn egress_policy(m: &VmManager, id: Uuid) -> bool {
        fluxvm_network::qemu_egress::load_vm_policy(&m.cfg.state_dir, id)
            .unwrap()
            .is_some()
    }

    #[tokio::test]
    async fn replay_reclaims_what_delete_would_after_the_record_is_gone() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let (rec, disk, base) = deletable_with_everything(&m, td.path(), "pod-gone").await;
        let (id, ws, jail) = (
            rec.id,
            rec.workspace.clone(),
            rec.jail_path.clone().unwrap(),
        );
        crash_after_record_removed(&m, rec).await;

        m.replay_pending_deletes().await;

        assert!(journal::pending_deletes(&m.cfg.state_dir).is_empty());
        assert!(!ws.exists() && !jail.exists());
        assert_eq!(crate::shared_disk::read_lock(&disk), None);
        assert!(!pod_ids(&m).contains("pod-gone"));
        assert!(!egress_policy(&m, id));
        assert!(!base.exists());
        assert!(disk.exists(), "a shared disk is never removed");
        // Replaying nothing, or the same delete again, is harmless.
        m.replay_pending_deletes().await;
    }

    #[tokio::test]
    async fn replay_leaves_what_now_belongs_to_another_vm() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let (rec, disk, base) = deletable_with_everything(&m, td.path(), "pod-retried").await;
        let (id, ws) = (rec.id, rec.workspace.clone());
        crash_after_record_removed(&m, rec).await;
        // Before the replay another VM was created for the same Pod, from the
        // same base, and took the disk.
        let mut next = stopped_record(&m);
        next.request.pod_uid = Some("pod-retried".into());
        next.request.image = base.clone();
        let next_id = next.id;
        m.store.insert_with_cid(next, false, 3).await.unwrap();
        m.claim_shared_disk(&disk, next_id, &[]).await.unwrap();

        m.replay_pending_deletes().await;

        assert!(!ws.exists() && !egress_policy(&m, id));
        assert_eq!(crate::shared_disk::read_lock(&disk).unwrap().vm_id, next_id);
        assert!(pod_ids(&m).contains("pod-retried"));
        assert!(base.exists());
    }

    #[tokio::test]
    async fn replay_leaves_a_claim_the_same_vm_holds_on_another_node() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());
        let (rec, disk, _) = deletable_with_everything(&m, td.path(), "pod-moved").await;
        let id = rec.id;
        crash_after_record_removed(&m, rec).await;
        let lock =
            serde_json::json!({"vm_id": id, "host": "another-node", "acquired_at": Utc::now()});
        fs::write(crate::shared_disk::lock_path(&disk), lock.to_string()).unwrap();

        m.replay_pending_deletes().await;

        assert_eq!(
            crate::shared_disk::read_lock(&disk).unwrap().host,
            "another-node"
        );
        assert!(journal::pending_deletes(&m.cfg.state_dir).is_empty());
    }

    /// A process that looks like the `qemu-nbd` export of `ws`, reaped when it
    /// exits. It lives until the returned stdin is dropped.
    #[cfg(target_os = "linux")]
    fn fake_qemu_nbd(
        ws: &Path,
    ) -> (
        std::process::ChildStdin,
        std::sync::mpsc::Receiver<std::process::ExitStatus>,
        u32,
    ) {
        use std::os::unix::process::CommandExt;
        let mut child = std::process::Command::new("/bin/sh")
            .arg0("qemu-nbd")
            .args(["-c", "read x"])
            .arg(format!("--socket={}", ws.join("nbd.sock").display()))
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let (stdin, pid) = (child.stdin.take().unwrap(), child.id());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || tx.send(child.wait().unwrap()));
        (stdin, rx, pid)
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn replay_stops_the_qemu_nbd_export_even_for_an_older_intent() {
        let td = tempfile::tempdir().unwrap();
        let m = manager(td.path());

        let mut rec = stopped_record(&m);
        rec.request.storage = StorageBackend::Nbd;
        let (_stdin, exited, pid) = fake_qemu_nbd(&rec.workspace);
        rec.nbd_pid = Some(pid);
        crash_after_record_removed(&m, rec).await;
        m.replay_pending_deletes().await;
        exited.recv_timeout(Duration::from_secs(5)).unwrap();

        // An intent as the previous version wrote it: workspace only.
        let old = stopped_record(&m);
        let (_stdin, exited, _) = fake_qemu_nbd(&old.workspace);
        fluxvm_network::qemu_egress::save_vm_policy(&m.cfg.state_dir, old.id, &Default::default())
            .unwrap();
        drop(
            journal::begin_delete(&m.cfg.state_dir, &delete_intent(old.id, &old.workspace))
                .unwrap(),
        );
        m.replay_pending_deletes().await;
        exited.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!old.workspace.exists() && !egress_policy(&m, old.id));
        assert!(journal::pending_deletes(&m.cfg.state_dir).is_empty());
    }
}
