// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Live fork of a running flux-vm VM into N new VMs.
//!
//! One `SnapshotSave` of the parent (a pause of a few milliseconds plus a
//! reflink of its rootfs), then every child is restored from it:
//!
//! * `snap.mem` and `snap.vmstate` are shared read-only. The in-tree KVM
//!   engine maps `snap.mem` `MAP_PRIVATE` (clean pages shared between
//!   children, written pages copied on write) and falls back to an eager copy;
//!   either way the files can be unlinked once every child runs.
//! * each child gets its own reflink of `snap.rootfs` as its `root.raw`, its
//!   own workspace, vsock socket and CID, and its own tap from
//!   `fluxvm_network::prepare`.
//!
//! Only the KVM engine is forkable: a Firecracker vmstate names the parent's
//! drive and tap by absolute host path, so a restored child would open the
//! parent's disk. The guest keeps the parent's MAC and IP, which is why fork
//! requires per-VM network namespaces (or no tap at all): two VMs with one
//! MAC never share an L2 segment. After resume, `fork_child` calls the guest
//! agent's `ResetIdentity` so each child gets its own hostname, machine-id and
//! fresh entropy (best effort: a failure is logged loudly and audited).

use crate::journal::{ForkPhase, OpGuard, OpKind, Resource};
use crate::{FIRST_GUEST_CID, VmManager, audit_event, validate_vm_name};
use anyhow::{Context, Result, bail};
use chrono::{Duration, Utc};
use fluxvm_core::model::{
    BackendKind, NetworkSpec, SSH_HOST_KEY_FILE, SSH_HOST_PUBLIC_KEY_FILE, StorageBackend,
    VmRecord, VmStatus,
};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

/// Upper bound on children per call.
pub const MAX_FORK_COUNT: u32 = 32;

/// Label every child carries, naming the VM it was forked from.
pub const FORKED_FROM_LABEL: &str = "fluxvm.dev/forked-from";

/// How hard a fork tries to make each child a different machine from its parent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ForkIdentityMode {
    /// Leave the child exactly as the parent was (debugging, deterministic replay).
    Preserve,
    /// Try to reset hostname, machine-id, entropy, host keys, cloud-init, DHCP, network state and the agent token;
    /// a failure is logged and audited and the child is kept (the behaviour before fork v2).
    BestEffort,
    /// Every step must be confirmed or the whole fork is rolled back. When the vsock agent is absent or too old to
    /// confirm the steps, the reset is run over SSH; when that is not possible either, the fork is refused.
    #[default]
    Unique,
}

/// What network each child gets. A child resumes the parent's saved NIC, so the choices are limited to what the saved
/// device state tolerates; see `check_vz_forkable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ForkNetworkMode {
    /// Whatever isolates children: the parent's own per-VM usernet, or none.
    #[default]
    Auto,
    /// Require that every child owns its network (a per-VM usernet or none); refuse otherwise.
    Isolated,
    /// Require the parent to have no network.
    None,
    /// Accept exactly what the backend's own rules accept, as before fork v2.
    Preserve,
}

fn one() -> u32 {
    1
}

/// What to fork and how: the request body of `POST /v1/vms/{id}/fork`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ForkSpec {
    #[serde(default = "one")]
    pub count: u32,
    #[serde(default, alias = "namePrefix")]
    pub name_prefix: Option<String>,
    #[serde(default)]
    pub identity: ForkIdentityMode,
    #[serde(default)]
    pub network: ForkNetworkMode,
    /// Children restored at the same time (vz only; the KVM path is sequential). 1..=32, default `min(count, 8)`.
    #[serde(default)]
    pub parallelism: Option<u8>,
    /// Commands run in each child after its identity is reset and before readiness is probed. Each is an argv (no
    /// shell), run as root through the guest agent, so the guest must have one. A non-zero exit fails the fork.
    #[serde(default)]
    pub hooks: Vec<Vec<String>>,
    /// What "ready" means before a child is reported. Default: running and identity reset.
    #[serde(default)]
    pub ready: ForkReady,
    /// How long a child may take to become ready, in seconds (hooks included). Default 60.
    #[serde(default)]
    pub ready_timeout_seconds: Option<u32>,
}

/// When a fork child counts as ready.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ForkReady {
    /// Running, identity reset (nothing more is waited for).
    #[default]
    Running,
    /// The guest agent answers a ping.
    Agent,
    /// A trivial command runs in the guest (through the agent, or SSH for a vz guest without one).
    Exec,
    /// Something accepts TCP connections on `127.0.0.1:<port>` inside the guest.
    Tcp(u16),
    /// `GET http://127.0.0.1:<port><path>` inside the guest returns a 2xx.
    Http {
        port: u16,
        #[serde(default = "root_path")]
        path: String,
    },
}

fn root_path() -> String {
    "/".into()
}

/// The post-restore steps of a fork, validated once.
#[derive(Debug, Clone)]
pub(crate) struct ForkPost {
    hooks: Vec<Vec<String>>,
    ready: ForkReady,
    timeout: std::time::Duration,
}

impl ForkSpec {
    pub(crate) fn post(&self) -> Result<ForkPost> {
        if self.hooks.len() > 8 {
            bail!("at most 8 fork hooks");
        }
        for h in &self.hooks {
            if h.is_empty() || h.iter().any(|a| a.is_empty() || a.contains('\0')) {
                bail!("a fork hook is a non-empty argv of non-empty strings");
            }
        }
        match &self.ready {
            ForkReady::Tcp(0) | ForkReady::Http { port: 0, .. } => {
                bail!("ready port must be 1..=65535")
            }
            ForkReady::Http { path, .. }
                if !path.starts_with('/')
                    || path.len() > 256
                    || !path
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"/_.-?=&%~".contains(&b)) =>
            {
                bail!(
                    "ready http path must start with / and use only letters, digits and /_.-?=&%~"
                )
            }
            _ => {}
        }
        let secs = self.ready_timeout_seconds.unwrap_or(60).clamp(1, 600);
        Ok(ForkPost {
            hooks: self.hooks.clone(),
            ready: self.ready.clone(),
            timeout: std::time::Duration::from_secs(u64::from(secs)),
        })
    }
}

impl Default for ForkSpec {
    fn default() -> Self {
        Self {
            count: 1,
            name_prefix: None,
            identity: ForkIdentityMode::default(),
            network: ForkNetworkMode::default(),
            parallelism: None,
            hooks: Vec::new(),
            ready: ForkReady::default(),
            ready_timeout_seconds: None,
        }
    }
}

/// How one child's identity was reset.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct IdentityOutcome {
    /// `agent`, `ssh`, `preserved`, or `none` when a best-effort reset did not run.
    pub via: String,
    /// Steps the guest confirmed.
    pub applied: Vec<String>,
    /// Whether the child's agent token was replaced (and the record updated).
    pub token_rotated: bool,
    pub ms: u64,
}

/// The batch a fork of `count` children of `src` asks for. An absent actor or the anonymous admin has no token quota.
fn fork_batch(
    src: &VmRecord,
    count: u32,
    actor: Option<&str>,
) -> fluxvm_core::policy::BatchReservation {
    fluxvm_core::policy::BatchReservation {
        count: u64::from(count),
        vcpus: src.request.vcpus,
        memory_mib: src.request.memory_mib,
        tenant: src.request.tenant.clone(),
        token: actor
            .filter(|a| *a != "anonymous-admin" && *a != "none")
            .map(str::to_string),
    }
}

/// Quota reserved for a fork batch; released when dropped (children recorded, or the batch failed).
pub(crate) struct ForkReservation {
    manager: Arc<VmManager>,
    batch: Option<fluxvm_core::policy::BatchReservation>,
}

impl Drop for ForkReservation {
    fn drop(&mut self) {
        let Some(batch) = self.batch.take() else {
            return;
        };
        let m = Arc::clone(&self.manager);
        // Drop cannot await; the release is one short store write. Without a runtime the daemon is gone anyway and
        // startup clears stale reservations.
        if let Ok(h) = tokio::runtime::Handle::try_current() {
            h.spawn(async move {
                if let Err(e) = m.store.release_batch(batch).await {
                    tracing::warn!(error = %e, "releasing a fork quota reservation failed");
                }
            });
        }
    }
}

/// Per-child timings and identity result.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ForkChildReport {
    pub id: Uuid,
    pub name: String,
    /// Admission, file cloning and record insertion.
    pub prepare_ms: u64,
    /// `start_from_snapshot`: the runner restoring the saved state.
    pub restore_ms: u64,
    pub identity: IdentityOutcome,
    /// Post-fork hooks.
    pub hooks_ms: u64,
    /// Waiting for the readiness condition.
    pub ready_ms: u64,
    pub total_ms: u64,
}

/// The per-child timings as a compact JSON array, for the `vm.fork` / `vm.branch.start` events: the event log holds
/// string fields, and a recorded fork can then be replayed (prepare, restore, identity, hooks, ready) later.
pub fn report_json(reports: &[ForkChildReport]) -> String {
    serde_json::Value::Array(
        reports
            .iter()
            .map(|r| {
                serde_json::json!({
                    "id": r.id,
                    "name": r.name,
                    "prepare_ms": r.prepare_ms,
                    "restore_ms": r.restore_ms,
                    "identity_ms": r.identity.ms,
                    "identity_via": r.identity.via,
                    "hooks_ms": r.hooks_ms,
                    "ready_ms": r.ready_ms,
                    "total_ms": r.total_ms,
                })
            })
            .collect(),
    )
    .to_string()
}

/// The result of a fork: the children and where the time went.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForkReport {
    pub children: Vec<VmRecord>,
    pub reports: Vec<ForkChildReport>,
    /// How long the parent was held for the save and its disk clone (an upper bound on its pause).
    pub parent_snapshot_ms: u64,
    pub total_ms: u64,
    pub parallelism: u8,
}

/// The identity steps `Unique` requires the guest to confirm.
const REQUIRED_STEPS: &[&str] = &[
    "hostname",
    "machine-id",
    "entropy",
    "ssh-host-keys",
    "cloud-init",
    "dhcp",
    "network-state",
];

/// The address a usernet guest always leases (see `fluxvm-usernet`).
const USERNET_GUEST_IP: &str = "10.0.2.15";

impl VmManager {
    /// Fork running VM `id` into `count` new running VMs named `{name_prefix}-{n}` with the pre-v2 best-effort identity
    /// reset (internal callers such as speculation). Use [`Self::fork_vm_spec`] for the full contract.
    pub async fn fork_vm(
        self: &Arc<Self>,
        id: Uuid,
        count: u32,
        name_prefix: Option<String>,
        actor: Option<&str>,
    ) -> Result<Vec<VmRecord>> {
        let spec = ForkSpec {
            count,
            name_prefix,
            identity: ForkIdentityMode::BestEffort,
            network: ForkNetworkMode::Preserve,
            parallelism: None,
            hooks: Vec::new(),
            ready: ForkReady::default(),
            ready_timeout_seconds: None,
        };
        Ok(self.fork_vm_spec(id, spec, actor).await?.children)
    }

    /// Fork running VM `id` as `spec` says. All-or-nothing: if any child fails (including a failed identity reset under
    /// [`ForkIdentityMode::Unique`]), every child created by this call is deleted. The parent keeps running throughout.
    pub async fn fork_vm_spec(
        self: &Arc<Self>,
        id: Uuid,
        spec: ForkSpec,
        actor: Option<&str>,
    ) -> Result<ForkReport> {
        let r = self.fork_vm_spec_inner(id, spec, actor).await;
        match &r {
            Ok(rep) => fluxvm_core::metrics::record_fork(
                rep.children.len() as u64,
                rep.parent_snapshot_ms,
                rep.total_ms,
                rep.reports.iter().map(|c| c.restore_ms).sum(),
                rep.reports.iter().map(|c| c.identity.ms).sum(),
            ),
            Err(_) => fluxvm_core::metrics::record_fork_failed(),
        }
        r
    }

    async fn fork_vm_spec_inner(
        self: &Arc<Self>,
        id: Uuid,
        spec: ForkSpec,
        actor: Option<&str>,
    ) -> Result<ForkReport> {
        let started = Instant::now();
        let src = self.get(id).await?;
        if let Some(p) = spec.parallelism
            && !(1..=MAX_FORK_COUNT as u8).contains(&p)
        {
            bail!("parallelism must be between 1 and {MAX_FORK_COUNT}");
        }
        let post = spec.post()?;
        if src.backend == BackendKind::Vz {
            return self.fork_vm_vz(src, spec, post, actor, started).await;
        }
        check_forkable(&src, spec.count)?;
        // Held until the children are recorded (or the fork failed); dropped at the end of this function.
        let _reservation = self.admit_fork_batch(&src, spec.count, actor).await?;
        let count = spec.count;
        let prefix = spec
            .name_prefix
            .clone()
            .unwrap_or_else(|| format!("{}-fork", src.name));
        let names: Vec<String> = (1..=count).map(|n| format!("{prefix}-{n}")).collect();
        for name in &names {
            validate_vm_name(name)?;
        }

        let tag = format!("fork-{}", &Uuid::new_v4().simple().to_string()[..12]);
        // Journaled so a crash rolls back the parent's fork snapshot and every
        // child recorded below (fork is all-or-nothing).
        let op = OpGuard::begin(
            &self.cfg.state_dir,
            OpKind::Fork,
            Uuid::new_v4(),
            id,
            vec![Resource::SnapshotDir {
                path: src.workspace.join("snapshots").join(&tag),
            }],
        )
        .context("journaling fork intent")?;
        op.fork_expect(count).context("journaling fork size")?;
        let snap_started = Instant::now();
        if let Err(e) = self.create_fork_snapshot(id, &tag, op.op_id()).await {
            // The snapshot cleans up after itself, or journals what it could not.
            op.finish();
            return Err(e);
        }
        let parent_snapshot_ms = snap_started.elapsed().as_millis() as u64;
        let meta = src.workspace.join("snapshots").join(&tag).join("snap");
        let result = self
            .fork_children(&src, &meta, &tag, &names, actor, &op, spec.identity, &post)
            .await;
        if let Err(e) = self.delete_vm_snapshot(id, &tag).await {
            tracing::warn!(vm = %id, tag, error = %e, "removing fork snapshot failed");
        }
        // Children are either all running or already deleted by now.
        op.finish();
        let done = result?;
        let (children, reports): (Vec<_>, Vec<_>) = done.into_iter().unzip();
        let ids: Vec<String> = children.iter().map(|c| c.id.to_string()).collect();
        audit_event(
            "vm.fork",
            &[
                ("vm_id", &id.to_string()),
                ("count", &count.to_string()),
                ("children", &ids.join(",")),
                ("identity", &format!("{:?}", spec.identity)),
                ("parent_snapshot_ms", &parent_snapshot_ms.to_string()),
                ("total_ms", &started.elapsed().as_millis().to_string()),
                ("report", &report_json(&reports)),
            ],
        );
        Ok(ForkReport {
            children,
            reports,
            parent_snapshot_ms,
            total_ms: started.elapsed().as_millis() as u64,
            parallelism: 1,
        })
    }

    /// Admits a fork batch (`count` children of `src`) against the host, tenant and API-token limits as a whole and
    /// reserves it, atomically with the check, so two forks racing each other (or a create) cannot both be admitted into
    /// room that only one fits. Done before the parent is paused, so a batch that cannot fit is refused up front instead
    /// of failing child by child. The reservation is released when the returned guard is dropped (after the children
    /// are recorded, or the batch failed); creates and other forks see it meanwhile.
    pub(crate) async fn admit_fork_batch(
        self: &Arc<Self>,
        src: &VmRecord,
        count: u32,
        actor: Option<&str>,
    ) -> Result<ForkReservation> {
        let batch = fork_batch(src, count, actor);
        if let Err(e) = self
            .store
            .reserve_batch(
                batch.clone(),
                &self.cfg.policy,
                self.cfg.auth.max_vms_per_token,
                self.cfg.auth.max_memory_mib_per_token,
            )
            .await
        {
            audit_event(
                "quota.deny",
                &[
                    ("scope", "fork"),
                    ("vm_id", &src.id.to_string()),
                    ("count", &count.to_string()),
                    ("reason", &e.to_string()),
                ],
            );
            return Err(e);
        }
        Ok(ForkReservation {
            manager: Arc::clone(self),
            batch: Some(batch),
        })
    }

    /// Whether a batch would be admitted right now, without reserving anything (for plans).
    pub(crate) async fn check_fork_batch(
        &self,
        src: &VmRecord,
        count: u32,
        actor: Option<&str>,
    ) -> Result<()> {
        self.store
            .check_batch(
                fork_batch(src, count, actor),
                &self.cfg.policy,
                self.cfg.auth.max_vms_per_token,
                self.cfg.auth.max_memory_mib_per_token,
            )
            .await
    }

    /// Fork a running `vz` (Apple Virtualization.framework) Linux guest into `count` running children.
    ///
    /// One runner `save` pauses the parent for a moment and clones its disk (`snapshot_save`); every child gets APFS
    /// clones of that state and disk and the parent's machine identifier and MAC (the saved device state is bound to
    /// them), and is restored through the ordinary `start_from_snapshot`, up to `parallelism` at a time. Children
    /// share the parent's MAC and address, so each must own its network: `network.mode = none`, or `apple.usernet` (a
    /// private userspace NAT per VM). Restoring the saved state onto a different attachment than it was saved with
    /// (the Mac's NAT to a usernet NIC) was tried on hardware: the VM runs but the NIC comes up disconnected.
    async fn fork_vm_vz(
        self: &Arc<Self>,
        src: VmRecord,
        spec: ForkSpec,
        post: ForkPost,
        actor: Option<&str>,
        started: Instant,
    ) -> Result<ForkReport> {
        check_vz_forkable(&src, spec.count)?;
        check_fork_network_mode(&src, spec.network)?;
        let _reservation = self.admit_fork_batch(&src, spec.count, actor).await?;
        let id = src.id;
        let count = spec.count;
        let prefix = spec
            .name_prefix
            .clone()
            .unwrap_or_else(|| format!("{}-fork", src.name));
        let names: Vec<String> = (1..=count).map(|n| format!("{prefix}-{n}")).collect();
        for name in &names {
            validate_vm_name(name)?;
        }
        let parallelism = spec
            .parallelism
            .unwrap_or_else(|| count.min(8) as u8)
            .clamp(1, MAX_FORK_COUNT as u8);
        let tag = format!("fork-{}", &Uuid::new_v4().simple().to_string()[..12]);
        let op = Arc::new(
            OpGuard::begin(
                &self.cfg.state_dir,
                OpKind::Fork,
                Uuid::new_v4(),
                id,
                vec![Resource::SnapshotDir {
                    path: src.workspace.join("snapshots").join(&tag),
                }],
            )
            .context("journaling fork intent")?,
        );
        op.fork_expect(count).context("journaling fork size")?;
        let snap_started = Instant::now();
        if let Err(e) = self.create_fork_snapshot(id, &tag, op.op_id()).await {
            if let Ok(op) = Arc::try_unwrap(op) {
                op.finish();
            }
            return Err(e);
        }
        let parent_snapshot_ms = snap_started.elapsed().as_millis() as u64;

        let src = Arc::new(src);
        let result = self
            .fork_vz_children(
                Arc::clone(&src),
                &tag,
                names,
                spec.identity,
                Arc::new(post),
                actor,
                Arc::clone(&op),
                parallelism,
            )
            .await;
        // Success or not, the parent's fork snapshot has done its job.
        if let Err(e) = self.delete_vm_snapshot(id, &tag).await {
            tracing::warn!(vm = %id, tag, error = %e, "removing fork snapshot failed");
        }
        if let Ok(op) = Arc::try_unwrap(op) {
            op.finish();
        }
        let mut done = result?;
        done.sort_by(|a, b| a.0.name.cmp(&b.0.name));
        let (children, reports): (Vec<_>, Vec<_>) = done.into_iter().unzip();
        let ids: Vec<String> = children.iter().map(|c| c.id.to_string()).collect();
        audit_event(
            "vm.fork",
            &[
                ("vm_id", &id.to_string()),
                ("count", &count.to_string()),
                ("children", &ids.join(",")),
                ("backend", "vz"),
                ("identity", &format!("{:?}", spec.identity)),
                ("parallelism", &parallelism.to_string()),
                ("parent_snapshot_ms", &parent_snapshot_ms.to_string()),
                ("total_ms", &started.elapsed().as_millis().to_string()),
                ("report", &report_json(&reports)),
            ],
        );
        Ok(ForkReport {
            children,
            reports,
            parent_snapshot_ms,
            total_ms: started.elapsed().as_millis() as u64,
            parallelism,
        })
    }

    /// Starts `names` as children of `src`, `parallelism` at a time, each restored from `src.workspace/snapshots/<tag>`.
    /// All-or-nothing: when one fails, every child this call created (started or not) is deleted and the error is
    /// returned. Shared by a live fork (the parent's fresh snapshot) and a branch start (a stored checkpoint).
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn fork_vz_children(
        self: &Arc<Self>,
        src: Arc<VmRecord>,
        tag: &str,
        names: Vec<String>,
        identity: ForkIdentityMode,
        post: Arc<ForkPost>,
        actor: Option<&str>,
        op: Arc<OpGuard>,
        parallelism: u8,
    ) -> Result<Vec<(VmRecord, ForkChildReport)>> {
        let created: Arc<std::sync::Mutex<Vec<Uuid>>> = Arc::default();
        let sem = Arc::new(tokio::sync::Semaphore::new(usize::from(parallelism)));
        let mut set = tokio::task::JoinSet::new();
        let actor_owned = actor.map(str::to_owned);
        for name in names {
            let (this, src, tag, op, sem, created, actor, post) = (
                Arc::clone(self),
                Arc::clone(&src),
                tag.to_string(),
                Arc::clone(&op),
                Arc::clone(&sem),
                Arc::clone(&created),
                actor_owned.clone(),
                Arc::clone(&post),
            );
            set.spawn(async move {
                let _permit = sem.acquire_owned().await;
                let r = this
                    .fork_child_vz(
                        &src,
                        &tag,
                        &name,
                        actor.as_deref(),
                        &op,
                        identity,
                        &post,
                        &created,
                    )
                    .await;
                (name, r)
            });
        }
        let mut done: Vec<(VmRecord, ForkChildReport)> = Vec::new();
        let mut failure: Option<anyhow::Error> = None;
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok((_, Ok(child))) => done.push(child),
                Ok((name, Err(e))) => {
                    if failure.is_none() {
                        failure = Some(e.context(format!("forking child {name}")));
                        // Children not yet started need not be; the ones in flight finish and are rolled back below.
                        sem.close();
                    }
                }
                Err(join) => {
                    if failure.is_none() {
                        failure = Some(anyhow::anyhow!("a fork task failed: {join}"));
                        sem.close();
                    }
                }
            }
        }
        if let Some(e) = failure {
            let ids: Vec<Uuid> = created.lock().map(|g| g.clone()).unwrap_or_default();
            for child in ids {
                self.discard_child(child).await;
            }
            return Err(e);
        }
        Ok(done)
    }

    #[allow(clippy::too_many_arguments)]
    async fn fork_child_vz(
        self: &Arc<Self>,
        src: &VmRecord,
        tag: &str,
        name: &str,
        actor: Option<&str>,
        op: &OpGuard,
        identity: ForkIdentityMode,
        post: &ForkPost,
        created: &std::sync::Mutex<Vec<Uuid>>,
    ) -> Result<(VmRecord, ForkChildReport)> {
        let t0 = Instant::now();
        let id = Uuid::new_v4();
        op.record(Resource::ForkChild { vm_id: id })
            .context("journaling fork child")?;
        if let Ok(mut g) = created.lock() {
            g.push(id);
        }
        let workspace = self.cfg.state_dir.join("instances").join(id.to_string());
        fluxvm_core::private_fs::create_workspace(&workspace)?;
        let (parent_ws, child_ws, tag_owned) =
            (src.workspace.clone(), workspace.clone(), tag.to_string());
        let disk = tokio::task::spawn_blocking(move || {
            fluxvm_apple::prepare_fork_child(&parent_ws, &tag_owned, &child_ws)
        })
        .await
        .context("fork child file preparation panicked")?;
        let disk = match disk {
            Ok(d) => d,
            Err(e) => {
                self.discard_child(id).await;
                let _ = std::fs::remove_dir_all(&workspace);
                return Err(e.context("preparing the child's files"));
            }
        };
        let usernet = src
            .request
            .apple
            .as_ref()
            .is_some_and(|a| a.usernet.is_some());
        if usernet {
            // The restored guest keeps the lease the gateway gave its parent and does not print it again; tell the host.
            let _ = std::fs::write(
                fluxvm_apple::ip_file(&workspace),
                format!("{USERNET_GUEST_IP}\n"),
            );
        }
        let mut req = src.request.clone();
        req.name = name.to_string();
        req.loadvm_tag = None;
        if let Some(actor) = actor {
            req.created_by_token = Some(actor.to_string());
        }
        let mut labels = src.labels.clone();
        labels.insert(FORKED_FROM_LABEL.to_string(), src.id.to_string());
        let mut record = src.clone();
        record.id = id;
        record.name = req.name.clone();
        record.status = VmStatus::Stopped;
        record.pid = None;
        record.created_at = Utc::now();
        record.expires_at = req
            .ttl_seconds
            .map(|s| Utc::now() + Duration::seconds(s as i64));
        record.workspace = workspace.clone();
        record.disk = disk;
        record.seed_disk = src
            .seed_disk
            .as_ref()
            .map(|_| workspace.join("seed.img"))
            .filter(|p| p.is_file());
        record.control_socket = None;
        record.log_path = workspace.join("console.log");
        record.error = None;
        record.request = req;
        record.tap_name = None;
        record.netns = None;
        record.vsock_socket = None;
        record.dhcp_leasefile = None;
        record.guest_ip = None;
        record.labels = labels;
        let needs_cid = src.guest_cid.is_some();
        if let Err(e) = self
            .store
            .insert_with_cid(record, needs_cid, FIRST_GUEST_CID)
            .await
        {
            let _ = std::fs::remove_dir_all(&workspace);
            return Err(e);
        }
        let prepare_ms = t0.elapsed().as_millis() as u64;
        let _ = op.fork_phase(id, ForkPhase::Prepared);
        let t1 = Instant::now();
        let started = self.start_from_snapshot(id, tag).await;
        let _ = std::fs::remove_dir_all(workspace.join("snapshots").join(tag));
        let restore_ms = t1.elapsed().as_millis() as u64;
        let vm = match started {
            Ok(vm) => vm,
            Err(e) => {
                self.discard_child(id).await;
                return Err(e);
            }
        };
        let _ = op.fork_phase(id, ForkPhase::Restored);
        let outcome = match self.reset_child_identity(&vm, name, identity).await {
            Ok(o) => o,
            Err(e) => {
                self.discard_child(id).await;
                return Err(e.context("identity reset"));
            }
        };
        let _ = op.fork_phase(id, ForkPhase::IdentityReset);
        let (hooks_ms, ready_ms) = match self.fork_post_restore(&vm, post).await {
            Ok(t) => t,
            Err(e) => {
                self.discard_child(id).await;
                return Err(e);
            }
        };
        // Re-read: the reset may have rotated the token on the stored record.
        let vm = self.get(id).await.unwrap_or(vm);
        let report = ForkChildReport {
            id,
            name: name.to_string(),
            prepare_ms,
            restore_ms,
            identity: outcome,
            hooks_ms,
            ready_ms,
            total_ms: t0.elapsed().as_millis() as u64,
        };
        Ok((vm, report))
    }

    // The fork pipeline threads one value per phase; grouping them would hide the order they apply in.
    #[allow(clippy::too_many_arguments)]
    async fn fork_children(
        self: &Arc<Self>,
        src: &VmRecord,
        meta: &Path,
        tag: &str,
        names: &[String],
        actor: Option<&str>,
        op: &OpGuard,
        identity: ForkIdentityMode,
        post: &ForkPost,
    ) -> Result<Vec<(VmRecord, ForkChildReport)>> {
        let spec = fluxvm_hypervisor::snapshot::load_spec(meta)?;
        if spec.boot.engine != fluxvm_hypervisor::api::FluxVmEngine::Kvm {
            bail!(
                "fork needs the in-tree KVM engine (fluxvm_engine = \"kvm\"): a Firecracker \
                 snapshot names the parent's disk and tap by path, so a child would share them"
            );
        }
        let mut children = Vec::with_capacity(names.len());
        for name in names {
            match self
                .fork_child(src, &spec, tag, name, actor, op, identity, post)
                .await
            {
                Ok(child) => children.push(child),
                Err(e) => {
                    for (child, _) in &children {
                        self.discard_child(child.id).await;
                    }
                    return Err(e.context(format!("forking child {name}")));
                }
            }
        }
        Ok(children)
    }

    #[allow(clippy::too_many_arguments)]
    async fn fork_child(
        self: &Arc<Self>,
        src: &VmRecord,
        spec: &fluxvm_hypervisor::api::SnapshotSpec,
        tag: &str,
        name: &str,
        actor: Option<&str>,
        op: &OpGuard,
        identity: ForkIdentityMode,
        post: &ForkPost,
    ) -> Result<(VmRecord, ForkChildReport)> {
        let t0 = Instant::now();

        let id = Uuid::new_v4();
        op.record(Resource::ForkChild { vm_id: id })
            .context("journaling fork child")?;
        let workspace = self.cfg.state_dir.join("instances").join(id.to_string());
        fluxvm_core::private_fs::create_workspace(&workspace)?;
        let disk = workspace.join("root.raw");
        let mut req = src.request.clone();
        req.name = name.to_string();
        req.loadvm_tag = None;
        if let Some(actor) = actor {
            req.created_by_token = Some(actor.to_string());
        }
        fork_child_network(&mut req.network);
        let mut labels = src.labels.clone();
        labels.insert(FORKED_FROM_LABEL.to_string(), src.id.to_string());
        let placeholder = VmRecord {
            id,
            name: req.name.clone(),
            backend: BackendKind::FluxVm,
            status: VmStatus::Stopped,
            pid: None,
            created_at: Utc::now(),
            expires_at: req
                .ttl_seconds
                .map(|s| Utc::now() + Duration::seconds(s as i64)),
            workspace: workspace.clone(),
            disk: disk.clone(),
            seed_disk: None,
            tap_name: None,
            control_socket: None,
            log_path: workspace.join("console.log"),
            error: None,
            request: req,
            guest_cid: None,
            jail_path: None,
            vsock_socket: None,
            qga_socket: None,
            cgroup_path: None,
            netns: None,
            lvm_lv: None,
            nbd_pid: None,
            virtiofsd_pids: Vec::new(),
            swtpm_pid: None,
            dhcp_leasefile: None,
            guest_ip: None,
            requested_security_profile: src.requested_security_profile,
            achieved_security_profile: src.achieved_security_profile,
            security_evidence: None,
            labels,
            hibernation: None,
        };
        let needs_cid = src.guest_cid.is_some();
        let mut record = self
            .store
            .insert_with_cid(placeholder, needs_cid, FIRST_GUEST_CID)
            .await?;

        let prepared: Result<()> = async {
            fluxvm_hypervisor::snapshot::clone_cow(&spec.disk_path, &disk)
                .with_context(|| format!("cloning snapshot rootfs to {}", disk.display()))?;
            fluxvm_core::private_fs::restrict_disk(&disk)
                .with_context(|| format!("restricting {}", disk.display()))?;
            // The child's own copy of each data disk the parent had.
            let mut child_data = Vec::new();
            for theirs in &spec.boot.extra_disks {
                let name = theirs.file_name().context("snapshot data disk file name")?;
                let mine = fluxvm_hypervisor::data_disks::disks_dir(&workspace).join(name);
                std::fs::create_dir_all(mine.parent().context("data disk directory")?)?;
                fluxvm_hypervisor::snapshot::clone_cow(theirs, &mine)
                    .with_context(|| format!("cloning snapshot data disk to {}", mine.display()))?;
                fluxvm_core::private_fs::restrict_disk(&mine)
                    .with_context(|| format!("restricting {}", mine.display()))?;
                child_data.push(mine);
            }
            let vsock = record.guest_cid.map(|_| workspace.join("vsock.sock"));
            record.vsock_socket = vsock.clone();
            let network = fluxvm_network::prepare(&self.cfg, id, &record.request.network).await?;
            let mut boot = spec.boot.clone();
            boot.rootfs = disk.clone();
            boot.extra_disks = child_data;
            boot.seed = None;
            boot.tap = network.tap_name.clone();
            boot.vsock_cid = record.guest_cid;
            boot.vsock_uds = vsock;
            let child_spec = fluxvm_hypervisor::api::SnapshotSpec {
                memory_path: spec.memory_path.clone(),
                disk_path: disk.clone(),
                vmstate_path: spec.vmstate_path.clone(),
                boot,
            };
            let dir = workspace.join("snapshots").join(tag);
            fluxvm_core::private_fs::create_dir(&workspace.join("snapshots"))?;
            fluxvm_core::private_fs::create_dir(&dir)?;
            fluxvm_core::private_fs::write(
                &dir.join("snap"),
                serde_json::to_vec_pretty(&child_spec)?,
            )?;
            self.store.update(record.clone()).await?;
            Ok(())
        }
        .await;
        if let Err(e) = prepared {
            self.discard_child(id).await;
            return Err(e);
        }

        let prepare_ms = t0.elapsed().as_millis() as u64;
        let _ = op.fork_phase(id, ForkPhase::Prepared);
        let t1 = Instant::now();
        let started = self.start_from_snapshot(id, tag).await;
        let _ = std::fs::remove_dir_all(workspace.join("snapshots").join(tag));
        let restore_ms = t1.elapsed().as_millis() as u64;
        let vm = match started {
            Ok(vm) => vm,
            Err(e) => {
                self.discard_child(id).await;
                return Err(e);
            }
        };
        let _ = op.fork_phase(id, ForkPhase::Restored);
        let outcome = match self.reset_child_identity(&vm, name, identity).await {
            Ok(o) => o,
            Err(e) => {
                self.discard_child(id).await;
                return Err(e.context("identity reset"));
            }
        };
        let _ = op.fork_phase(id, ForkPhase::IdentityReset);
        let (hooks_ms, ready_ms) = match self.fork_post_restore(&vm, post).await {
            Ok(t) => t,
            Err(e) => {
                self.discard_child(id).await;
                return Err(e);
            }
        };
        let vm = self.get(id).await.unwrap_or(vm);
        let report = ForkChildReport {
            id,
            name: name.to_string(),
            prepare_ms,
            restore_ms,
            identity: outcome,
            hooks_ms,
            ready_ms,
            total_ms: t0.elapsed().as_millis() as u64,
        };
        Ok((vm, report))
    }
}

/// How long to keep retrying the identity reset while the resumed guest's
/// agent starts answering again.
const IDENTITY_RESET_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// Consecutive "agent closed the connection" answers after which the identity reset stops retrying: the
/// agent accepted the connection twice and dropped it twice, so it is reachable but cannot handle
/// `ResetIdentity`. Two, not more: an agent that closes slowly (one old agent held each connection for
/// several seconds) would otherwise use up the whole deadline before the count was reached.
const IDENTITY_RESET_CLOSED_LIMIT: u32 = 2;

fn gives_up_after_closes(streak: u32) -> bool {
    streak >= IDENTITY_RESET_CLOSED_LIMIT
}

/// How long the SSH fallback waits for sshd before giving up on it.
const SSH_FALLBACK_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

impl VmManager {
    /// Give a resumed child its own identity, as `mode` says, and report how.
    ///
    /// Throw away a fork child that is not going to be handed out. It is deleted straight away, so it is
    /// killed at once instead of waiting out the graceful-shutdown grace period (about 12 s for a guest that
    /// does not power off, which used to be most of a failed fork's time).
    async fn discard_child(&self, id: Uuid) {
        let _ = self.stop_with(id, false).await;
        let _ = self.delete(id).await;
    }

    /// A fork resumes the parent's memory, so without this every child shares its hostname, machine-id, SSH host keys,
    /// cloud-init instance, DHCP identity, RNG state and agent token. [`ForkIdentityMode::Unique`] fails unless the
    /// guest confirmed every step in `REQUIRED_STEPS` (an older agent ignores the new fields and omits their names,
    /// which is how it is recognised). The agent path rotates the agent's token too; the stored record changes only
    /// once the guest confirmed `agent-token`, so the host never holds a token the guest does not.
    async fn reset_child_identity(
        self: &Arc<Self>,
        vm: &VmRecord,
        hostname: &str,
        mode: ForkIdentityMode,
    ) -> Result<IdentityOutcome> {
        use base64::Engine;
        use fluxvm_guest_protocol::{AgentRequest, AgentResponse};

        let t0 = Instant::now();
        if mode == ForkIdentityMode::Preserve {
            return Ok(IdentityOutcome {
                via: "preserved".into(),
                ..Default::default()
            });
        }
        let strict = mode == ForkIdentityMode::Unique;
        let host_key = if vm.backend == BackendKind::Vz {
            Some(PendingHostKey::new(&vm.workspace)?)
        } else {
            None
        };
        // 32 bytes of host entropy and a fresh token; UUIDs avoid a direct rand dependency.
        let mut entropy = Vec::with_capacity(32);
        entropy.extend_from_slice(Uuid::new_v4().as_bytes());
        entropy.extend_from_slice(Uuid::new_v4().as_bytes());
        let entropy_b64 = base64::engine::general_purpose::STANDARD.encode(&entropy);
        let new_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());

        let last_problem: String;
        if vm.request.agent.as_ref().is_some_and(|a| a.enabled) {
            let request = AgentRequest::ResetIdentity {
                hostname: Some(hostname.to_string()),
                regenerate_machine_id: true,
                reseed_entropy: true,
                entropy_base64: Some(entropy_b64.clone()),
                regenerate_ssh_host_keys: true,
                reset_cloud_init: true,
                reset_dhcp_identity: true,
                flush_network_state: true,
                new_agent_token: Some(new_token.clone()),
            };
            let deadline = tokio::time::Instant::now() + IDENTITY_RESET_TIMEOUT;
            let mut closed_streak = 0u32;
            let answer = loop {
                let attempt = fluxvm_vsock_client::call(
                    vm,
                    request.clone(),
                    std::time::Duration::from_secs(5),
                )
                .await;
                match attempt {
                    Ok(AgentResponse::IdentityReset { applied, failures }) => {
                        break Ok((applied, failures));
                    }
                    Ok(AgentResponse::Error { message }) => {
                        break Err(anyhow::anyhow!("guest agent error: {message}"));
                    }
                    Ok(other) => break Err(anyhow::anyhow!("unexpected response: {other:?}")),
                    Err(e) if tokio::time::Instant::now() >= deadline => break Err(e),
                    Err(e) => {
                        // An agent that takes the connection and drops it will not parse the request on
                        // the next try either: stop retrying instead of waiting out the deadline.
                        if e.downcast_ref::<fluxvm_vsock_client::AgentClosedConnection>()
                            .is_some()
                        {
                            closed_streak += 1;
                            if gives_up_after_closes(closed_streak) {
                                break Err(e);
                            }
                        } else {
                            closed_streak = 0;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(250)).await
                    }
                }
            };
            match answer {
                Ok((applied, failures)) => {
                    // The guest has the new token once it says so, whatever else failed: record it first.
                    let rotated = applied.iter().any(|s| s == "agent-token");
                    if rotated && let Ok(mut rec) = self.get(vm.id).await {
                        if let Some(a) = rec.request.agent.as_mut() {
                            a.token = Some(new_token.clone());
                        }
                        let _ = self.store.update(rec).await;
                    }
                    let missing: Vec<&str> = REQUIRED_STEPS
                        .iter()
                        .copied()
                        .filter(|r| !applied.iter().any(|a| a == r))
                        .collect();
                    if let Some(key) = &host_key
                        && applied.iter().any(|s| s == "ssh-host-keys")
                    {
                        let installed = self.install_host_key_over_agent(vm, key).await;
                        // The guest's old key is gone either way: from here on only the new one may pass for this child.
                        key.adopt(&vm.workspace).await?;
                        if let Err(e) = installed {
                            tracing::warn!(vm = %vm.id, error = %format!("{e:#}"), "the fork child did not take its new SSH host key; it is reached over vsock only");
                        }
                    }
                    if failures.is_empty() && missing.is_empty() {
                        let o = IdentityOutcome {
                            via: "agent".into(),
                            applied,
                            token_rotated: rotated,
                            ms: t0.elapsed().as_millis() as u64,
                        };
                        audit_event(
                            "vm.fork.identity-reset",
                            &[("vm_id", &vm.id.to_string()), ("via", "agent")],
                        );
                        return Ok(o);
                    }
                    last_problem = format!(
                        "the guest agent confirmed {} but not {}{}",
                        if applied.is_empty() {
                            "nothing".to_string()
                        } else {
                            applied.join(",")
                        },
                        if missing.is_empty() {
                            "(nothing missing)".to_string()
                        } else {
                            missing.join(",")
                        },
                        if failures.is_empty() {
                            String::new()
                        } else {
                            format!("; failures: {}", failures.join("; "))
                        }
                    );
                    if !strict {
                        return Ok(IdentityOutcome {
                            via: "agent".into(),
                            applied,
                            token_rotated: rotated,
                            ms: t0.elapsed().as_millis() as u64,
                        });
                    }
                }
                Err(e) => last_problem = format!("{e:#}"),
            }
        } else {
            last_problem = "the guest agent is not enabled".into();
        }

        // Not confirmed over the agent. Under `Unique`, try SSH before giving up.
        if strict
            && vm.backend == BackendKind::Vz
            && let Some(o) = self
                .reset_identity_over_ssh(vm, hostname, &entropy_b64, host_key.as_ref(), t0)
                .await
        {
            return Ok(o);
        }
        let runner = runner_log_tail(vm);
        let problem = format!(
            "{last_problem}{}; identity=unique needs the vsock agent (or SSH for a vz guest) to confirm {}. Use \
             identity=best-effort or preserve to fork this guest anyway",
            if runner.is_empty() {
                String::new()
            } else {
                format!(" [runner log: {runner}]")
            },
            REQUIRED_STEPS.join(", ")
        );
        fluxvm_core::metrics::record_fork_identity_failed();
        tracing::error!(vm = %vm.id, error = %problem, "fork child identity reset FAILED");
        audit_event(
            "vm.fork.identity-reset-failed",
            &[("vm_id", &vm.id.to_string()), ("error", &problem)],
        );
        if strict {
            bail!("{problem}");
        }
        Ok(IdentityOutcome {
            via: "none".into(),
            ms: t0.elapsed().as_millis() as u64,
            ..Default::default()
        })
    }

    /// Writes the child's new host key through its agent and makes sshd use it.
    async fn install_host_key_over_agent(&self, vm: &VmRecord, key: &PendingHostKey) -> Result<()> {
        use base64::Engine;
        use fluxvm_guest_protocol::{AgentRequest, AgentResponse};
        let wait = std::time::Duration::from_secs(10);
        for (path, body, mode) in [
            ("/etc/ssh/ssh_host_ed25519_key", &key.private, 0o600),
            ("/etc/ssh/ssh_host_ed25519_key.pub", &key.public, 0o644),
        ] {
            let request = AgentRequest::PutFile {
                path: path.into(),
                content_base64: base64::engine::general_purpose::STANDARD.encode(body.as_bytes()),
                mode: Some(mode),
            };
            match fluxvm_vsock_client::call(vm, request, wait).await? {
                AgentResponse::FileWritten => {}
                other => bail!("writing {path}: {other:?}"),
            }
        }
        let reload = AgentRequest::Exec {
            command: "systemctl try-reload-or-restart ssh.service sshd.service 2>/dev/null; true"
                .into(),
            timeout_seconds: Some(10),
            policy: None,
            process: None,
        };
        fluxvm_vsock_client::call(vm, reload, wait).await?;
        Ok(())
    }

    /// The SSH fallback of a strict reset: the same steps as a shell script run as root (or through `sudo -n`).
    /// `None` when sshd cannot be reached or a step is not confirmed. The agent's token is not rotated this way (an
    /// absent or old agent is exactly why we are here), which is reported through `token_rotated: false`.
    async fn reset_identity_over_ssh(
        &self,
        vm: &VmRecord,
        hostname: &str,
        entropy_b64: &str,
        host_key: Option<&PendingHostKey>,
        t0: Instant,
    ) -> Option<IdentityOutcome> {
        use fluxvm_apple::ssh;
        let deadline = tokio::time::Instant::now() + SSH_FALLBACK_WAIT;
        // Only through the child's own runner: until it is reset a child cannot be told from its parent over the network,
        // and this script must never reach the parent.
        let guest = loop {
            match self.vz_guest(vm).await {
                Ok(g) if g.host == ssh::HostCheck::Channel => break g,
                _ if tokio::time::Instant::now() > deadline => return None,
                _ => tokio::time::sleep(std::time::Duration::from_millis(250)).await,
            }
        };
        ssh::wait_ready(&guest, SSH_FALLBACK_WAIT).await.ok()?;
        let script = ssh_reset_script(hostname, entropy_b64, host_key.map(PendingHostKey::base64));
        let out = ssh::exec(&guest, &script, IDENTITY_RESET_TIMEOUT)
            .await
            .ok()?;
        let applied: Vec<String> = out
            .stdout
            .lines()
            .filter_map(|l| l.strip_prefix("STEP:"))
            .map(str::to_owned)
            .collect();
        if let Some(key) = host_key
            && applied.iter().any(|s| s == "ssh-host-keys")
        {
            key.adopt(&vm.workspace).await.ok()?;
        }
        let missing = REQUIRED_STEPS
            .iter()
            .any(|r| !applied.iter().any(|a| a == r));
        if out.exit_code != 0 || missing {
            tracing::warn!(vm = %vm.id, stdout = %out.stdout.trim(), stderr = %out.stderr.trim(), "SSH identity reset incomplete");
            return None;
        }
        audit_event(
            "vm.fork.identity-reset",
            &[("vm_id", &vm.id.to_string()), ("via", "ssh")],
        );
        Some(IdentityOutcome {
            via: "ssh".into(),
            applied,
            token_rotated: false,
            ms: t0.elapsed().as_millis() as u64,
        })
    }
}

impl VmManager {
    /// Hooks, then the readiness condition, for one child. Returns `(hooks_ms, ready_ms)`.
    async fn fork_post_restore(&self, vm: &VmRecord, post: &ForkPost) -> Result<(u64, u64)> {
        use fluxvm_guest_protocol::{AgentResponse, ExecProcess};
        let deadline = tokio::time::Instant::now() + post.timeout;
        let t0 = Instant::now();
        for argv in &post.hooks {
            let left = deadline
                .saturating_duration_since(tokio::time::Instant::now())
                .as_secs()
                .max(1);
            let process = ExecProcess {
                argv: argv.clone(),
                ..Default::default()
            };
            match self.exec_process(vm.id, process, Some(left)).await {
                Ok(AgentResponse::Exec { exit_code: 0, .. }) => {}
                Ok(AgentResponse::Exec {
                    exit_code, stderr, ..
                }) => bail!(
                    "fork hook {:?} exited {exit_code}: {}",
                    argv.first().map(String::as_str).unwrap_or(""),
                    stderr.trim()
                ),
                Ok(other) => bail!("fork hook {:?} failed: {other:?}", argv.first()),
                Err(e) => bail!("fork hook {:?} could not run: {e:#}", argv.first()),
            }
        }
        let hooks_ms = t0.elapsed().as_millis() as u64;
        let t1 = Instant::now();
        let probe: Option<String> = match &post.ready {
            ForkReady::Running => None,
            ForkReady::Agent | ForkReady::Exec => Some("true".to_string()),
            ForkReady::Tcp(port) => Some(format!(
                "timeout 2 bash -c 'exec 3<>/dev/tcp/127.0.0.1/{port}' 2>/dev/null"
            )),
            ForkReady::Http { port, path } => Some(format!(
                "curl -fsS -m 2 -o /dev/null http://127.0.0.1:{port}{path} 2>/dev/null \
                 || wget -q -T 2 -O /dev/null http://127.0.0.1:{port}{path} 2>/dev/null"
            )),
        };
        if let Some(cmd) = probe {
            let mut last: String;
            loop {
                match self.exec(vm.id, cmd.clone(), Some(5)).await {
                    Ok(AgentResponse::Exec { exit_code: 0, .. }) => break,
                    Ok(AgentResponse::Exec { exit_code, .. }) => {
                        last = format!("probe exited {exit_code}")
                    }
                    Ok(other) => last = format!("{other:?}"),
                    Err(e) => last = format!("{e:#}"),
                }
                if tokio::time::Instant::now() >= deadline {
                    bail!(
                        "child {} was not ready ({:?}) within {:?}: {last}",
                        vm.name,
                        post.ready,
                        post.timeout
                    );
                }
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
        }
        Ok((hooks_ms, t1.elapsed().as_millis() as u64))
    }
}

/// A host key chosen for a fork child, kept aside in `<workspace>/rekey` until the child has dropped its parent's.
struct PendingHostKey {
    dir: std::path::PathBuf,
    private: String,
    public: String,
}

impl PendingHostKey {
    fn new(workspace: &std::path::Path) -> Result<Self> {
        let dir = workspace.join("rekey");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        fluxvm_apple::ssh::ensure_host_key(&dir).context("creating the child's SSH host key")?;
        Ok(Self {
            private: std::fs::read_to_string(dir.join(SSH_HOST_KEY_FILE))?,
            public: std::fs::read_to_string(dir.join(SSH_HOST_PUBLIC_KEY_FILE))?,
            dir,
        })
    }

    /// `(private, public)`, base64, for a shell script.
    fn base64(&self) -> (String, String) {
        use base64::Engine;
        let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s.as_bytes());
        (b64(&self.private), b64(&self.public))
    }

    /// Makes this the child's key: what the daemon accepts over the network, and what the seed gives it on a later boot.
    async fn adopt(&self, workspace: &std::path::Path) -> Result<()> {
        if !self.dir.is_dir() {
            return Ok(());
        }
        for name in [SSH_HOST_KEY_FILE, SSH_HOST_PUBLIC_KEY_FILE] {
            std::fs::rename(self.dir.join(name), workspace.join(name))
                .with_context(|| format!("installing the child's {name}"))?;
        }
        let _ = std::fs::remove_dir_all(&self.dir);
        let _ = std::fs::remove_file(workspace.join("ssh_known_hosts.first"));
        #[cfg(target_os = "macos")]
        if workspace.join("user-data").is_file() {
            fluxvm_image::cloudinit::rekey_seed(workspace)
                .await
                .context("putting the child's SSH host key in its seed")?;
        }
        Ok(())
    }
}

/// The reset script for the SSH fallback. `hostname` is a validated VM name (`[a-z0-9-]`) and `entropy_b64` is base64,
/// so neither needs quoting. Each confirmed step prints `STEP:<name>`; a step that cannot be confirmed prints nothing.
fn ssh_reset_script(
    hostname: &str,
    entropy_b64: &str,
    host_key_b64: Option<(String, String)>,
) -> String {
    let install = host_key_b64.map_or_else(String::new, |(private, public)| {
        format!(
            "printf %s {private} | base64 -d > /etc/ssh/ssh_host_ed25519_key; printf %s {public} | base64 -d > \
             /etc/ssh/ssh_host_ed25519_key.pub; chmod 600 /etc/ssh/ssh_host_ed25519_key; chmod 644 \
             /etc/ssh/ssh_host_ed25519_key.pub; "
        )
    });
    format!(
        r#"set -u
S=""
[ "$(id -u)" = 0 ] || S="sudo -n"
step() {{ echo "STEP:$1"; }}
printf %s '{entropy_b64}' | base64 -d | $S tee /dev/urandom >/dev/null 2>&1 && step entropy
{{ $S hostname {hostname} && echo {hostname} | $S tee /etc/hostname >/dev/null; }} 2>/dev/null && step hostname
$S rm -f /etc/machine-id
tr -d - </proc/sys/kernel/random/uuid | $S tee /etc/machine-id >/dev/null && step machine-id
if [ -d /etc/ssh ]; then
  $S sh -c 'rm -f /etc/ssh/ssh_host_*_key /etc/ssh/ssh_host_*_key.pub; {install}ssh-keygen -A >/dev/null 2>&1; systemctl try-reload-or-restart ssh.service sshd.service >/dev/null 2>&1; true' && step ssh-host-keys
else step ssh-host-keys; fi
if command -v cloud-init >/dev/null 2>&1; then $S cloud-init clean --logs >/dev/null 2>&1 && step cloud-init; else step cloud-init; fi
cards=$(ls /sys/class/net | grep -v '^lo$')
if [ -n "$cards" ] && systemctl is-active --quiet systemd-networkd 2>/dev/null; then
  $S networkctl reload >/dev/null 2>&1
  {{ $S networkctl reconfigure $cards || $S systemctl restart systemd-networkd; }} >/dev/null 2>&1 && step dhcp
else step dhcp; fi
{{ $S ip neigh flush all; $S ip route flush cache; }} >/dev/null 2>&1 && step network-state
exit 0
"#
    )
}

/// The last lines of a vz child's runner log, for an error that would otherwise say only "connection refused" (the
/// runner has exited, and why is written there).
fn runner_log_tail(vm: &VmRecord) -> String {
    if vm.backend != BackendKind::Vz {
        return String::new();
    }
    std::fs::read_to_string(vm.workspace.join("vz-runner.log"))
        .map(|s| {
            let lines: Vec<&str> = s.lines().rev().take(4).collect();
            lines.into_iter().rev().collect::<Vec<_>>().join(" | ")
        })
        .unwrap_or_default()
}

/// `network` against what a vz parent allows.
pub(crate) fn check_fork_network_mode(src: &VmRecord, mode: ForkNetworkMode) -> Result<()> {
    let isolated = match &src.request.network {
        NetworkSpec::None => true,
        NetworkSpec::User { .. } => src
            .request
            .apple
            .as_ref()
            .is_some_and(|a| a.usernet.is_some()),
        _ => false,
    };
    match mode {
        ForkNetworkMode::Auto | ForkNetworkMode::Preserve => Ok(()),
        ForkNetworkMode::Isolated if isolated => Ok(()),
        ForkNetworkMode::Isolated => bail!(
            "network=isolated needs each child to own its network (a per-VM apple.usernet, or none); this guest is on \
             the Mac's NAT, so its children would share one MAC and address"
        ),
        ForkNetworkMode::None if matches!(src.request.network, NetworkSpec::None) => Ok(()),
        ForkNetworkMode::None => bail!(
            "network=none needs a guest created without a network card: a saved state cannot lose its NIC on restore"
        ),
    }
}

/// What a `vz` fork needs. Children resume the parent's saved device state, so they keep its MAC and address: each
/// must have a network of its own (none, or a per-VM userspace NAT), nothing may bind a fixed host port, and nothing
/// may be shared that two running VMs cannot both own.
pub(crate) fn check_vz_forkable(src: &VmRecord, count: u32) -> Result<()> {
    use fluxvm_core::model::AppleGuest;
    if count == 0 || count > MAX_FORK_COUNT {
        bail!("count must be between 1 and {MAX_FORK_COUNT}");
    }
    if src.status != VmStatus::Running && src.status != VmStatus::Paused {
        bail!(
            "fork needs a running or paused VM (status={:?})",
            src.status
        );
    }
    if src.request.storage != StorageBackend::Default {
        bail!("fork supports local file-backed disks only");
    }
    let apple = src.request.apple.clone().unwrap_or_default();
    if apple.guest_os == AppleGuest::Macos {
        bail!("fork of a macOS guest is not supported: its auxiliary storage is bound to one VM");
    }
    if !apple.extra_disks.is_empty() {
        bail!("fork of a vz guest with extra disks is not supported: a child would share them");
    }
    if apple.vmnet.is_some() || apple.bridge_interface.is_some() || !apple.networks.is_empty() {
        bail!(
            "fork needs a network of its own per child: bridged, vmnet and private-network guests would put two VMs \
             with one MAC on a shared segment"
        );
    }
    match &src.request.network {
        NetworkSpec::None => {}
        NetworkSpec::User { forwards } if forwards.is_empty() && apple.usernet.is_some() => {}
        NetworkSpec::User { .. } => {
            bail!(
                "fork needs network mode none, or mode user with apple.usernet and no forwards: on the Mac's NAT the \
                 children would share the parent's MAC and address, and a saved state cannot be restored onto a \
                 different network attachment (tried on hardware: the child runs but its NIC comes up disconnected). \
                 Create the guest with apple.usernet to make it forkable"
            );
        }
        _ => bail!("fork of a vz guest needs network mode none or user"),
    }
    if apple
        .usernet
        .as_ref()
        .is_some_and(|u| !u.port_forwards.is_empty())
    {
        bail!(
            "fork is refused while apple.usernet has port forwards: every child would bind the same host port"
        );
    }
    Ok(())
}

pub(crate) fn check_forkable(src: &VmRecord, count: u32) -> Result<()> {
    if count == 0 || count > MAX_FORK_COUNT {
        bail!("count must be between 1 and {MAX_FORK_COUNT}");
    }
    if src.backend != BackendKind::FluxVm {
        bail!(
            "fork supports the flux-vm backend only (backend={:?})",
            src.backend
        );
    }
    if src.status != VmStatus::Running && src.status != VmStatus::Paused {
        bail!(
            "fork needs a running or paused VM (status={:?})",
            src.status
        );
    }
    if src.request.storage != StorageBackend::Default {
        bail!("fork supports local file-backed disks only");
    }
    match &src.request.network {
        NetworkSpec::None | NetworkSpec::User { .. } => {}
        NetworkSpec::Tap {
            netns: true,
            direct: None,
            extra,
            ..
        } if extra.is_empty() => {}
        _ => bail!(
            "fork needs network mode none, user, or tap with netns: true and no extra NICs; \
             children keep the parent's MAC and IP, so they must not share an L2 segment"
        ),
    }
    Ok(())
}

/// The network a fork child boots with, derived from its parent's.
///
/// The tap name is always the parent's own device and is cleared. The MAC is kept when the tap
/// lives in a per-VM network namespace: the memory snapshot carries the guest NIC's MAC, the
/// namespace code requires one (`netns networking requires an explicit MAC address`), and every
/// child has a namespace of its own, so the copies cannot collide. A tap on a shared host bridge
/// gets a fresh MAC instead, since two NICs with one MAC on one bridge would.
fn fork_child_network(network: &mut NetworkSpec) {
    if let NetworkSpec::Tap {
        mac,
        tap_name,
        netns,
        ..
    } = network
    {
        if !*netns {
            *mac = None;
        }
        *tap_name = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_reset_stops_retrying_after_a_few_closed_connections() {
        assert!(!gives_up_after_closes(0));
        assert!(!gives_up_after_closes(IDENTITY_RESET_CLOSED_LIMIT - 1));
        assert!(gives_up_after_closes(IDENTITY_RESET_CLOSED_LIMIT));
        // Two refusals are decisive; waiting for many would run into the 15 s deadline for a slow closer.
        assert_eq!(IDENTITY_RESET_CLOSED_LIMIT, 2);
    }

    #[test]
    fn a_closed_agent_connection_is_recognisable_and_explains_itself() {
        let e: anyhow::Error = fluxvm_vsock_client::AgentClosedConnection.into();
        let with_context = e.context("identity reset");
        assert!(
            with_context
                .downcast_ref::<fluxvm_vsock_client::AgentClosedConnection>()
                .is_some()
        );
        let text = format!("{with_context:#}");
        assert!(
            text.contains("closed the connection without responding"),
            "{text}"
        );
        assert!(text.contains("older than this host"), "{text}");
    }

    #[test]
    fn the_fork_event_report_is_compact_json_with_every_phase() {
        let r = ForkChildReport {
            id: Uuid::nil(),
            name: "web-fork-1".into(),
            prepare_ms: 11,
            restore_ms: 1500,
            identity: IdentityOutcome {
                via: "agent".into(),
                ms: 40,
                ..Default::default()
            },
            hooks_ms: 2,
            ready_ms: 300,
            total_ms: 1900,
        };
        let v: serde_json::Value = serde_json::from_str(&report_json(&[r])).unwrap();
        let c = &v[0];
        assert_eq!(c["name"], "web-fork-1");
        for (k, n) in [
            ("prepare_ms", 11),
            ("restore_ms", 1500),
            ("identity_ms", 40),
            ("hooks_ms", 2),
            ("ready_ms", 300),
            ("total_ms", 1900),
        ] {
            assert_eq!(c[k], n, "{k}");
        }
        assert_eq!(c["identity_via"], "agent");
        assert_eq!(report_json(&[]), "[]");
    }

    fn record(network: serde_json::Value, backend: &str, status: &str) -> VmRecord {
        serde_json::from_value(serde_json::json!({
            "id": Uuid::nil(),
            "name": "parent",
            "backend": backend,
            "status": status,
            "pid": null,
            "created_at": "2026-01-01T00:00:00Z",
            "expires_at": null,
            "workspace": "/tmp/w",
            "disk": "/tmp/w/root.raw",
            "seed_disk": null,
            "tap_name": null,
            "control_socket": null,
            "log_path": "/tmp/w/console.log",
            "error": null,
            "request": {
                "name": "parent",
                "image": "/img",
                "vcpus": 1,
                "memory_mib": 256,
                "backend": backend,
                "network": network
            }
        }))
        .unwrap()
    }

    #[test]
    fn rejects_shared_l2_and_bad_counts() {
        let netns = serde_json::json!({"mode": "tap", "netns": true});
        let bridged = serde_json::json!({"mode": "tap", "bridge": "br0"});
        let ok = record(netns.clone(), "flux-vm", "running");
        assert!(format!("{:#}", check_forkable(&ok, 0).unwrap_err()).contains("count"));
        assert!(
            format!("{:#}", check_forkable(&ok, MAX_FORK_COUNT + 1).unwrap_err()).contains("count")
        );
        let err = check_forkable(&record(bridged, "flux-vm", "running"), 2).unwrap_err();
        assert!(format!("{err:#}").contains("netns"));
        let err = check_forkable(&record(netns.clone(), "qemu", "running"), 2).unwrap_err();
        assert!(format!("{err:#}").contains("flux-vm"));
        let err = check_forkable(&record(netns, "flux-vm", "stopped"), 2).unwrap_err();
        assert!(format!("{err:#}").contains("running"));
    }

    fn vz_record(extra: serde_json::Value, status: &str) -> VmRecord {
        let mut r = serde_json::to_value(record(serde_json::json!({"mode": "user"}), "vz", status))
            .unwrap();
        let req = r["request"].as_object_mut().unwrap();
        for (k, v) in extra.as_object().unwrap() {
            req.insert(k.clone(), v.clone());
        }
        serde_json::from_value(r).unwrap()
    }

    #[test]
    fn fork_spec_defaults_are_strict_and_old_bodies_still_parse() {
        let d: ForkSpec = serde_json::from_str("{}").unwrap();
        assert_eq!(d.count, 1);
        assert_eq!(d.identity, ForkIdentityMode::Unique);
        assert_eq!(d.network, ForkNetworkMode::Auto);
        assert!(d.parallelism.is_none());
        // The pre-v2 REST body.
        let old: ForkSpec = serde_json::from_str(r#"{"count":3,"namePrefix":"w"}"#).unwrap();
        assert_eq!((old.count, old.name_prefix.as_deref()), (3, Some("w")));
        let new: ForkSpec = serde_json::from_str(
            r#"{"count":2,"identity":"best-effort","network":"isolated","parallelism":4}"#,
        )
        .unwrap();
        assert_eq!(new.identity, ForkIdentityMode::BestEffort);
        assert_eq!(new.network, ForkNetworkMode::Isolated);
        assert_eq!(new.parallelism, Some(4));
        // A typo is an error, not a silently ignored (and therefore unsafe) default.
        assert!(serde_json::from_str::<ForkSpec>(r#"{"identiy":"preserve"}"#).is_err());
        assert!(serde_json::from_str::<ForkSpec>(r#"{"identity":"maybe"}"#).is_err());
    }

    #[test]
    fn ready_and_hooks_parse_and_are_validated() {
        let spec: ForkSpec = serde_json::from_str(
            r#"{"count":2,"ready":{"http":{"port":8080,"path":"/health"}},"hooks":[["systemctl","restart","app"]],"ready_timeout_seconds":30}"#,
        )
        .unwrap();
        let post = spec.post().unwrap();
        assert_eq!(post.timeout.as_secs(), 30);
        assert_eq!(post.hooks.len(), 1);
        assert!(matches!(post.ready, ForkReady::Http { port: 8080, .. }));
        for (json, ok) in [
            (r#"{"ready":"exec"}"#, true),
            (r#"{"ready":{"tcp":5432}}"#, true),
            (r#"{"ready":{"tcp":0}}"#, false),
            (r#"{"ready":{"http":{"port":80}}}"#, true),
            (r#"{"ready":{"http":{"port":80,"path":"/a b"}}}"#, false),
            (r#"{"ready":{"http":{"port":80,"path":"x"}}}"#, false),
            (
                r#"{"ready":{"http":{"port":80,"path":"/x;rm -rf /"}}}"#,
                false,
            ),
            (r#"{"hooks":[[]]}"#, false),
            (r#"{"hooks":[["ok",""]]}"#, false),
        ] {
            let s: ForkSpec = serde_json::from_str(json).unwrap();
            assert_eq!(s.post().is_ok(), ok, "{json}");
        }
        let nine: ForkSpec =
            serde_json::from_value(serde_json::json!({"hooks": vec![vec!["a"]; 9]})).unwrap();
        assert!(nine.post().is_err());
        assert!(serde_json::from_str::<ForkSpec>(r#"{"ready":"soon"}"#).is_err());
        // Defaults: nothing extra is waited for.
        let d: ForkSpec = serde_json::from_str("{}").unwrap();
        assert_eq!(d.ready, ForkReady::Running);
        assert!(d.hooks.is_empty());
    }

    #[test]
    fn network_mode_is_checked_against_the_parent() {
        let un = vz_record(serde_json::json!({"apple": {"usernet": {}}}), "running");
        let nat = vz_record(serde_json::json!({}), "running");
        for mode in [ForkNetworkMode::Auto, ForkNetworkMode::Preserve] {
            assert!(check_fork_network_mode(&un, mode).is_ok());
            assert!(check_fork_network_mode(&nat, mode).is_ok());
        }
        assert!(check_fork_network_mode(&un, ForkNetworkMode::Isolated).is_ok());
        let err = check_fork_network_mode(&nat, ForkNetworkMode::Isolated).unwrap_err();
        assert!(format!("{err:#}").contains("NAT"));
        // `none` only for a guest that has no NIC to lose.
        assert!(check_fork_network_mode(&un, ForkNetworkMode::None).is_err());
    }

    #[test]
    fn the_ssh_reset_script_installs_the_key_the_daemon_chose() {
        let script = ssh_reset_script("a", "QUJD", Some(("UFJJVg==".into(), "UFVC".into())));
        let removed = script.find("rm -f /etc/ssh/ssh_host_*_key").unwrap();
        let written = script.find("printf %s UFJJVg== | base64 -d").unwrap();
        assert!(removed < written && written < script.find("ssh-keygen -A").unwrap());
        assert!(!ssh_reset_script("a", "QUJD", None).contains("base64 -d > /etc/ssh"));
    }

    #[test]
    fn the_ssh_reset_script_confirms_every_required_step() {
        let script = ssh_reset_script("app-fork-1", "QUJD", None);
        for step in REQUIRED_STEPS {
            assert!(
                script.contains(&format!("step {step}")),
                "script never confirms {step}"
            );
        }
        // Inputs are validated names and base64, so they may sit unquoted; make sure nothing else is spliced in.
        assert!(script.contains("hostname app-fork-1"));
        assert!(script.contains("printf %s 'QUJD'"));
        assert!(script.starts_with("set -u"));
        // systemd-machine-id-setup derives the id from the VM's UUID, which every child restored from one parent shares.
        assert!(!script.contains("systemd-machine-id-setup"));
        // A guest with no network card has nothing to reconfigure; that must not fail the step.
        assert!(script.contains("if [ -n \"$cards\" ] && systemctl is-active"));
    }

    #[test]
    fn vz_fork_admission_rules() {
        let un = serde_json::json!({"usernet": {}});
        let ok = vz_record(serde_json::json!({"apple": un}), "running");
        assert!(check_vz_forkable(&ok, 2).is_ok());
        assert!(format!("{:#}", check_vz_forkable(&ok, 0).unwrap_err()).contains("count"));

        // The Mac's NAT: children would share the parent's MAC and address.
        let nat = vz_record(serde_json::json!({}), "running");
        let err = check_vz_forkable(&nat, 2).unwrap_err();
        assert!(format!("{err:#}").contains("apple.usernet"), "{err:#}");

        // Host port forwards would be bound by every child.
        let fwd = vz_record(
            serde_json::json!({"apple": {"usernet": {"port_forwards": [
                {"protocol": "tcp", "host_port": 8080, "guest_port": 80}]}}}),
            "running",
        );
        assert!(format!("{:#}", check_vz_forkable(&fwd, 1).unwrap_err()).contains("port forwards"));

        let stopped = vz_record(serde_json::json!({"apple": un}), "stopped");
        assert!(format!("{:#}", check_vz_forkable(&stopped, 1).unwrap_err()).contains("running"));

        let mac = vz_record(
            serde_json::json!({"apple": {"guest_os": "macos", "usernet": {}}}),
            "running",
        );
        assert!(format!("{:#}", check_vz_forkable(&mac, 1).unwrap_err()).contains("macOS"));

        let disks = vz_record(
            serde_json::json!({"apple": {"usernet": {}, "extra_disks": [
                {"name": "d", "kind": "image", "path": "/tmp/d.raw"}]}}),
            "running",
        );
        assert!(format!("{:#}", check_vz_forkable(&disks, 1).unwrap_err()).contains("extra disks"));

        let none = {
            let mut r =
                serde_json::to_value(record(serde_json::json!({"mode": "none"}), "vz", "running"))
                    .unwrap();
            r["request"]["backend"] = "vz".into();
            serde_json::from_value::<VmRecord>(r).unwrap()
        };
        assert!(check_vz_forkable(&none, 3).is_ok());
    }

    fn tap(netns: bool) -> NetworkSpec {
        serde_json::from_value(serde_json::json!({
            "mode": "tap", "netns": netns, "mac": "02:00:00:aa:bb:cc", "tap_name": "tap1234"
        }))
        .unwrap()
    }

    #[test]
    fn a_netns_child_keeps_the_parents_mac_and_drops_its_tap_name() {
        let mut n = tap(true);
        fork_child_network(&mut n);
        let NetworkSpec::Tap {
            mac,
            tap_name,
            netns,
            ..
        } = n
        else {
            panic!("not a tap")
        };
        assert_eq!(mac.as_deref(), Some("02:00:00:aa:bb:cc"));
        assert_eq!(tap_name, None);
        assert!(netns);
    }

    #[test]
    fn a_bridged_child_gets_no_mac_so_it_cannot_clash_on_the_bridge() {
        let mut n = tap(false);
        fork_child_network(&mut n);
        let NetworkSpec::Tap { mac, tap_name, .. } = n else {
            panic!("not a tap")
        };
        assert_eq!((mac, tap_name), (None, None));
    }
}
