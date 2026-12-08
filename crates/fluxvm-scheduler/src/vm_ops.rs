// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Snapshots and restores run as their own tasks, and can be polled.
//!
//! A `savevm` or a restore can take minutes. Run inside the request that asked
//! for it, it was dropped when that client went away: the steps after it (the
//! QEMU device record, the audit entry, the VM record) never ran, and
//! `reconcile()` rolled back its journal intent, deleting the snapshot
//! directory while the VMM could still be writing it. [`detach`] spawns the
//! work, so dropping the caller only drops the wait for it.
//!
//! The list of operations lives in this process: it is empty after a daemon
//! restart, when nothing is running any more either.

use crate::journal::{OpIntent, Resource};
use crate::vm_restore::RestoreError;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::Serialize;
use std::future::Future;
use std::sync::{Mutex, MutexGuard};
use tokio::task::JoinHandle;
use uuid::Uuid;

/// Finished operations kept for polling, across all VMs.
const KEEP_FINISHED: usize = 500;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum VmOpKind {
    Snapshot,
    Restore,
    StartFromSnapshot,
    RestoreBackup,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum VmOpState {
    Running,
    Succeeded,
    Failed,
}

/// One snapshot or restore, running or finished.
#[derive(Debug, Clone, Serialize)]
pub struct VmOp {
    pub id: Uuid,
    pub vm_id: Uuid,
    pub op: VmOpKind,
    /// The snapshot tag, or the backup's name.
    pub tag: String,
    pub state: VmOpState,
    pub started_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

static OPS: Mutex<Vec<VmOp>> = Mutex::new(Vec::new());

fn ops() -> MutexGuard<'static, Vec<VmOp>> {
    OPS.lock().unwrap_or_else(|p| p.into_inner())
}

/// Operations of `vm_id`, oldest first.
pub fn list(vm_id: Uuid) -> Vec<VmOp> {
    ops().iter().filter(|o| o.vm_id == vm_id).cloned().collect()
}

fn running(ops: &[VmOp], vm_id: Uuid) -> impl Iterator<Item = &VmOp> {
    ops.iter()
        .filter(move |o| o.vm_id == vm_id && o.state == VmOpState::Running)
}

/// True while a snapshot or restore runs on `vm_id`. A caller whose own just
/// failed uses this to tell "another one holds the VM" apart, before it cold
/// boots or deletes the VM.
pub(crate) fn is_running(vm_id: Uuid) -> bool {
    running(&ops(), vm_id).next().is_some()
}

/// Refuses to boot `vm_id` while an operation is replacing its state: that
/// operation starts the VM itself, or leaves it stopped on purpose.
pub(crate) fn ensure_no_restore(vm_id: Uuid) -> Result<(), RestoreError> {
    match running(&ops(), vm_id).find(|o| o.op != VmOpKind::Snapshot) {
        Some(o) => Err(busy(o)),
        None => Ok(()),
    }
}

/// True while something this intent covers is still being worked on here, so
/// rolling it back would remove files from under it.
pub(crate) fn in_progress(intent: &OpIntent) -> bool {
    std::iter::once(intent.vm_id)
        .chain(intent.resources.iter().filter_map(|r| match r {
            Resource::ForkChild { vm_id } => Some(*vm_id),
            _ => None,
        }))
        .any(is_running)
}

/// Refuses to remove a snapshot that is being saved or restored.
pub(crate) fn ensure_tag_idle(vm_id: Uuid, tag: &str) -> Result<(), RestoreError> {
    match running(&ops(), vm_id).find(|o| o.tag == tag) {
        Some(o) => Err(busy(o)),
        None => Ok(()),
    }
}

fn busy(o: &VmOp) -> RestoreError {
    RestoreError::Conflict(format!(
        "{} of {:?} is still running on VM {} (operation {}); poll GET /v1/vms/{}/operations",
        serde_json::to_value(o.op)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default(),
        o.tag,
        o.vm_id,
        o.id,
        o.vm_id
    ))
}

/// VMs a delete is waiting for, once per waiting delete.
static DELETE_WAITING: Mutex<Vec<Uuid>> = Mutex::new(Vec::new());

fn delete_waiting() -> MutexGuard<'static, Vec<Uuid>> {
    DELETE_WAITING.lock().unwrap_or_else(|p| p.into_inner())
}

/// Held by a delete of a VM that is still being created, until it returns.
pub(crate) struct DeleteWaiting(Uuid);

impl DeleteWaiting {
    pub(crate) fn new(vm_id: Uuid) -> Self {
        delete_waiting().push(vm_id);
        Self(vm_id)
    }
}

impl Drop for DeleteWaiting {
    fn drop(&mut self) {
        let mut waiting = delete_waiting();
        if let Some(i) = waiting.iter().position(|id| *id == self.0) {
            waiting.swap_remove(i);
        }
    }
}

/// A create calls this between its slow steps, so that it does not finish
/// building (and boot) a VM that is only going to be deleted.
pub(crate) fn ensure_not_being_deleted(vm_id: Uuid) -> Result<()> {
    anyhow::ensure!(
        !delete_waiting().contains(&vm_id),
        "VM {vm_id} was deleted while it was being created"
    );
    Ok(())
}

/// Marks its operation failed unless [`Ticket::finish`] ran: a panic.
struct Ticket(Uuid);

impl Ticket {
    /// A client that gave up and asks again must not start a second copy, and
    /// two restores must not share a VM.
    fn open(vm_id: Uuid, kind: VmOpKind, tag: &str) -> Result<(Self, VmOp), RestoreError> {
        let mut ops = ops();
        if let Some(o) = running(&ops, vm_id)
            .find(|o| o.tag == tag || (kind != VmOpKind::Snapshot && o.op != VmOpKind::Snapshot))
        {
            return Err(busy(o));
        }
        let op = VmOp {
            id: Uuid::new_v4(),
            vm_id,
            op: kind,
            tag: tag.to_string(),
            state: VmOpState::Running,
            started_at: Utc::now(),
            finished_at: None,
            error: None,
        };
        let finished = ops.iter().filter(|o| o.state != VmOpState::Running).count();
        if finished >= KEEP_FINISHED
            && let Some(i) = ops.iter().position(|o| o.state != VmOpState::Running)
        {
            ops.remove(i);
        }
        ops.push(op.clone());
        Ok((Self(op.id), op))
    }

    fn finish(&self, error: Option<String>) {
        if let Some(o) = ops()
            .iter_mut()
            .find(|o| o.id == self.0 && o.state == VmOpState::Running)
        {
            o.state = if error.is_some() {
                VmOpState::Failed
            } else {
                VmOpState::Succeeded
            };
            o.error = error;
            o.finished_at = Some(Utc::now());
        }
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.finish(Some("the operation was interrupted".into()));
    }
}

/// An operation running in its own task. Dropping this stops only the wait.
pub struct Detached<T> {
    /// As it was when it started; poll [`list`] for what became of it.
    pub op: VmOp,
    task: JoinHandle<Result<T>>,
}

impl<T> Detached<T> {
    pub async fn wait(self) -> Result<T> {
        self.task.await.context("snapshot/restore task")?
    }
}

/// Starts `work` as an operation on `vm_id`. Refused with a conflict, before
/// `work` runs at all, while a clashing one is still running.
pub(crate) fn detach<T: Send + 'static>(
    vm_id: Uuid,
    kind: VmOpKind,
    tag: &str,
    work: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<Detached<T>> {
    let (ticket, op) = Ticket::open(vm_id, kind, tag)?;
    let id = op.id;
    let task = tokio::spawn(async move {
        let out = work.await;
        let error = out.as_ref().err().map(|e| format!("{e:#}"));
        if let Some(error) = &error {
            // Nobody may be waiting for the answer any more.
            tracing::warn!(vm = %vm_id, operation = %id, ?kind, "operation failed: {error}");
        }
        ticket.finish(error);
        out
    });
    Ok(Detached { op, task })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::sync::oneshot;

    async fn finished(vm: Uuid) -> VmOp {
        loop {
            let op = list(vm).pop().unwrap();
            if op.state != VmOpState::Running {
                return op;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn work_finishes_after_the_caller_stops_waiting() {
        let vm = Uuid::new_v4();
        let (release, held) = oneshot::channel::<()>();
        let d = detach(vm, VmOpKind::Snapshot, "t", async move {
            held.await?;
            Ok(())
        })
        .unwrap();
        // What a dropped request does.
        assert!(
            tokio::time::timeout(Duration::from_millis(20), d.wait())
                .await
                .is_err()
        );
        assert_eq!(list(vm)[0].state, VmOpState::Running);
        release.send(()).unwrap();
        let op = finished(vm).await;
        assert_eq!(op.state, VmOpState::Succeeded);
        assert!(op.finished_at.is_some() && op.error.is_none());
    }

    #[tokio::test]
    async fn clashing_operations_are_refused_until_the_first_ends() {
        let vm = Uuid::new_v4();
        let (release, held) = oneshot::channel::<()>();
        let first = detach(vm, VmOpKind::Restore, "a", async move {
            held.await?;
            anyhow::bail!("no such luck") as Result<()>
        })
        .unwrap();
        let refused = |kind, tag| detach(vm, kind, tag, async { Ok(()) }).err().unwrap();
        for (kind, tag) in [
            (VmOpKind::Snapshot, "a"),
            (VmOpKind::Restore, "b"),
            (VmOpKind::StartFromSnapshot, "b"),
        ] {
            let e = refused(kind, tag);
            assert!(
                matches!(e.downcast_ref(), Some(RestoreError::Conflict(_))),
                "{e:#}"
            );
        }
        assert!(ensure_tag_idle(vm, "a").is_err());
        assert!(ensure_tag_idle(vm, "b").is_ok());
        // A restore's own safety checkpoint, under another tag.
        detach(vm, VmOpKind::Snapshot, "safety", async { Ok(()) })
            .unwrap()
            .wait()
            .await
            .unwrap();
        release.send(()).unwrap();
        assert!(first.wait().await.is_err());
        let op = list(vm).into_iter().find(|o| o.tag == "a").unwrap();
        assert_eq!(op.state, VmOpState::Failed);
        assert_eq!(op.error.as_deref(), Some("no such luck"));
        assert!(ensure_tag_idle(vm, "a").is_ok());
    }

    #[tokio::test]
    async fn a_panic_ends_the_operation_as_failed() {
        let vm = Uuid::new_v4();
        let d = detach(vm, VmOpKind::Snapshot, "t", async move {
            if vm.is_nil() {
                return Ok(());
            }
            panic!("boom")
        })
        .unwrap();
        assert!(d.wait().await.is_err());
        assert_eq!(finished(vm).await.state, VmOpState::Failed);
    }
}
