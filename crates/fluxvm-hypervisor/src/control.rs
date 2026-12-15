// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use crate::api::{ApiRequest, ApiResponse, BootConfig};
use crate::guest;
use crate::kvm_snap;
use crate::seccomp;
use crate::snapshot;
use crate::state::{VmLifecycle, VmState};
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Mutex;
use tracing::{info, warn};

/// Default bound for a one-shot [`request`] against a running hypervisor API
/// socket. Covers Ping/Pause/Resume/Shutdown/Metrics: each is already
/// internally bounded where it talks to Firecracker (see `guest.rs`'s
/// `FC_API_TIMEOUT`), but this timeout is what actually protects the caller
/// if the fluxvm-hypervisor process itself has wedged (a stuck vCPU thread
/// holding the `VmState` lock, a hung KVM ioctl, etc.) and never gets around
/// to writing a response line at all.
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// `SnapshotSave`/`SnapshotRestore` chain guest-pause + the actual
/// snapshot I/O + guest-resume inside a single `dispatch()` call -- each
/// step already individually bounded, but three of them in sequence can
/// legitimately exceed `DEFAULT_REQUEST_TIMEOUT` even when nothing is
/// actually stuck. Give these two request kinds more headroom.
///
/// This is the floor. A snapshot's time grows with guest memory and root disk
/// size (the disk is copied in process when the filesystem has no reflink), so
/// a caller that knows those sizes should use [`snapshot_save_timeout`].
const SNAPSHOT_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Base for the longest [`snapshot_save_timeout`] returns: a snapshot that needs
/// more than this is stuck, not slow. A guest whose engine wait alone gets near
/// it raises the cap, see [`snapshot_save_ceiling`].
pub const SNAPSHOT_SAVE_TIMEOUT_CEILING: Duration = Duration::from_secs(900);

/// Pessimistic copy rate used to scale the snapshot deadline: 16 MiB/s, about
/// what a disk throttled by write-back (dirty pages at `vm.dirty_ratio`) gave
/// in the traced runs.
const SNAPSHOT_ASSUMED_BYTES_PER_SEC: u64 = 16 << 20;

/// Client deadline for a `SnapshotSave` of a guest with `memory_mib` of RAM and
/// a `disk_bytes` root image: the 120 s floor plus the time to write both at
/// [`SNAPSHOT_ASSUMED_BYTES_PER_SEC`], capped at [`snapshot_save_ceiling`].
pub fn snapshot_save_timeout(memory_mib: u64, disk_bytes: u64) -> Duration {
    let bytes = memory_mib
        .saturating_mul(1 << 20)
        .saturating_add(disk_bytes);
    let secs = SNAPSHOT_REQUEST_TIMEOUT
        .as_secs()
        .saturating_add(bytes / SNAPSHOT_ASSUMED_BYTES_PER_SEC);
    Duration::from_secs(secs).min(snapshot_save_ceiling(memory_mib))
}

/// Extra time the control deadline keeps beyond the engine's RAM wait, for the
/// pause, resume and disk copy around it.
const SNAPSHOT_CEILING_MARGIN: Duration = Duration::from_secs(60);

/// Cap for [`snapshot_save_timeout`] of a guest with `memory_mib` of RAM: the
/// larger of [`SNAPSHOT_SAVE_TIMEOUT_CEILING`] and the engine's RAM wait
/// ([`guest::snapshot_engine_wait`]) plus a 60 s margin. Without the second term
/// a guest above about 13.9 GiB makes the client give up at 900 s while the
/// hypervisor may still wait on the engine with its state locked.
pub fn snapshot_save_ceiling(memory_mib: u64) -> Duration {
    SNAPSHOT_SAVE_TIMEOUT_CEILING
        .max(guest::snapshot_engine_wait(memory_mib).saturating_add(SNAPSHOT_CEILING_MARGIN))
}

/// Short, stable label for a request kind, used only in timeout/error
/// messages -- deliberately not the full `Debug` output, which for `Boot`
/// would dump the entire `BootConfig`.
fn request_kind(req: &ApiRequest) -> &'static str {
    match req {
        ApiRequest::Boot(_) => "boot",
        ApiRequest::Pause => "pause",
        ApiRequest::Resume => "resume",
        ApiRequest::Shutdown => "shutdown",
        ApiRequest::SnapshotSave { .. } => "snapshot_save",
        ApiRequest::SnapshotRestore { .. } => "snapshot_restore",
        ApiRequest::MigrateExport { .. } => "migrate_export",
        ApiRequest::MigrateImport { .. } => "migrate_import",
        ApiRequest::HotplugCpu { .. } => "hotplug_cpu",
        ApiRequest::HotplugDisk { .. } => "hotplug_disk",
        ApiRequest::Balloon { .. } => "balloon",
        ApiRequest::PciDiskAdd { .. } => "pci_disk_add",
        ApiRequest::PciDiskRemove { .. } => "pci_disk_remove",
        ApiRequest::PciDiskList => "pci_disk_list",
        ApiRequest::PciDiskResize { .. } => "pci_disk_resize",
        ApiRequest::PciDiskLimit { .. } => "pci_disk_limit",
        ApiRequest::Metrics => "metrics",
        ApiRequest::Ping => "ping",
    }
}

/// Serve JSON-line requests on `api_sock` until shutdown.
pub async fn serve(
    api_sock: PathBuf,
    initial: Option<BootConfig>,
    workspace: PathBuf,
) -> Result<()> {
    let _ = std::fs::remove_file(&api_sock);
    if let Some(parent) = api_sock.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let listener = UnixListener::bind(&api_sock)
        .with_context(|| format!("binding API socket {}", api_sock.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&api_sock, std::fs::Permissions::from_mode(0o600));
    }
    info!(path = %api_sock.display(), "fluxvm-hypervisor API listening");

    let state = Arc::new(Mutex::new(VmState::new()));

    // Accept connections (including Ping) while the initial boot runs. The
    // control-plane waits on Ping with a short timeout and must not block on
    // Firecracker/KVM bring-up completing first.
    if let Some(boot) = initial {
        let state_boot = Arc::clone(&state);
        let workspace_boot = workspace.clone();
        tokio::spawn(async move {
            let mut st = state_boot.lock().await;
            if let Err(e) = boot_inner(&mut st, boot, &workspace_boot).await {
                warn!(error = %e, "initial boot_config failed");
                st.boot_error = Some(format!("{e:#}"));
            }
        });
    }

    loop {
        let (stream, _) = listener.accept().await?;
        let state = Arc::clone(&state);
        let workspace = workspace.clone();
        tokio::spawn(async move {
            if let Err(e) = handle_client(stream, state, workspace).await {
                warn!("API client error: {e:#}");
            }
        });
    }
}

async fn handle_client(
    stream: UnixStream,
    state: Arc<Mutex<VmState>>,
    workspace: PathBuf,
) -> Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut lines = BufReader::new(reader).lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let req: ApiRequest = match serde_json::from_str(&line) {
            Ok(r) => r,
            Err(e) => {
                let resp = ApiResponse::Error {
                    message: format!("bad request: {e}"),
                };
                writer
                    .write_all(serde_json::to_string(&resp)?.as_bytes())
                    .await?;
                writer.write_all(b"\n").await?;
                continue;
            }
        };
        let resp = dispatch(state.clone(), req, &workspace).await;
        writer
            .write_all(serde_json::to_string(&resp)?.as_bytes())
            .await?;
        writer.write_all(b"\n").await?;
    }
    Ok(())
}

async fn dispatch(state: Arc<Mutex<VmState>>, req: ApiRequest, workspace: &Path) -> ApiResponse {
    match req {
        ApiRequest::Ping => ApiResponse::Ok {
            message: "pong".into(),
        },
        ApiRequest::Boot(cfg) => {
            let mut st = state.lock().await;
            match boot_inner(&mut st, *cfg, workspace).await {
                Ok(()) => ApiResponse::Ok {
                    message: "booted".into(),
                },
                Err(e) => ApiResponse::Error {
                    message: format!("{e:#}"),
                },
            }
        }
        ApiRequest::Pause => {
            let mut st = state.lock().await;
            if let Some(g) = &st.guest {
                if let Err(e) = g.pause().await {
                    return ApiResponse::Error {
                        message: format!("{e:#}"),
                    };
                }
            }
            match st.pause() {
                Ok(()) => ApiResponse::State {
                    lifecycle: st.lifecycle.as_str().into(),
                },
                Err(e) => ApiResponse::Error { message: e },
            }
        }
        ApiRequest::Resume => {
            let mut st = state.lock().await;
            if let Some(g) = &st.guest {
                if let Err(e) = g.resume().await {
                    return ApiResponse::Error {
                        message: format!("{e:#}"),
                    };
                }
            }
            match st.resume() {
                Ok(()) => ApiResponse::State {
                    lifecycle: st.lifecycle.as_str().into(),
                },
                Err(e) => ApiResponse::Error { message: e },
            }
        }
        ApiRequest::Shutdown => {
            let mut st = state.lock().await;
            st.shutdown_guest().await;
            ApiResponse::Ok {
                message: "shutdown".into(),
            }
        }
        ApiRequest::SnapshotSave { path, parent } => {
            let mut st = state.lock().await;
            st.reap_exited_guest();
            let result = snapshot::save(&st, &path, parent.as_deref()).await;
            let result = with_resume_outcome(resume_after_save(&st).await, result);
            match result {
                Ok(()) => ApiResponse::Ok {
                    message: format!("saved {}", path.display()),
                },
                Err(e) => ApiResponse::Error {
                    message: format!("{e:#}"),
                },
            }
        }
        ApiRequest::SnapshotRestore { path } => {
            let mut st = state.lock().await;
            if let Err(e) = snapshot::load_spec(&path).and_then(|s| snapshot::preflight_restore(&s))
            {
                return ApiResponse::Error {
                    message: format!("{e:#}"),
                };
            }
            st.shutdown_guest().await;
            match snapshot::restore_meta(&mut st, &path).await {
                Ok(spec) => {
                    // Fast path: Firecracker memory snapshot load, or in-tree
                    // KVM FLUXKVM1 when the vmstate magic matches / engine=kvm.
                    if let (Some(vmstate), mem) = (spec.vmstate_path.as_ref(), &spec.memory_path) {
                        let vsock = spec.boot.vsock_uds.as_deref();
                        let kvm_fmt = kvm_snap::is_flux_kvm_vmstate(vmstate)
                            || matches!(spec.boot.engine, crate::api::FluxVmEngine::Kvm);
                        let loaded = if kvm_fmt {
                            guest::start_kvm_from_snapshot(&spec.boot, workspace, vmstate, mem)
                                .await
                        } else {
                            guest::start_from_snapshot(workspace, vmstate, mem, vsock).await
                        };
                        match loaded {
                            Ok(handle) => {
                                st.guest = Some(handle);
                                st.boot = Some(spec.boot);
                                st.lifecycle = VmLifecycle::Running;
                                st.touch();
                                return ApiResponse::Ok {
                                    message: format!(
                                        "restored (memory snapshot) {}",
                                        path.display()
                                    ),
                                };
                            }
                            Err(e) => {
                                if kvm_fmt {
                                    return ApiResponse::Error {
                                        message: format!("native KVM memory restore failed: {e:#}"),
                                    };
                                }
                                tracing::warn!(error = %e, "memory snapshot load failed; falling back to cold boot");
                            }
                        }
                    }
                    // Fallback: cold boot from snapshotted rootfs.
                    match boot_inner(&mut st, spec.boot, workspace).await {
                        Ok(()) => ApiResponse::Ok {
                            message: format!("restored (cold boot) {}", path.display()),
                        },
                        Err(e) => ApiResponse::Error {
                            message: format!("{e:#}"),
                        },
                    }
                }
                Err(e) => ApiResponse::Error {
                    message: format!("{e:#}"),
                },
            }
        }
        // H4: migrate export/import reuse the snapshot directory shape but
        // require an explicit migration bundle (vmstate+mem names).
        ApiRequest::MigrateExport { path } => {
            match crate::migration::export_state_path(&path) {
                Ok(()) => {
                    // Prefer full SnapshotSave when a guest is live (inline to
                    // avoid async recursion through dispatch).
                    let st = state.lock().await;
                    if st.guest.is_some() {
                        let result = snapshot::save(&st, &path, None).await;
                        let result = with_resume_outcome(resume_after_save(&st).await, result);
                        return match result {
                            Ok(()) => ApiResponse::Ok {
                                message: format!("migrated out {}", path.display()),
                            },
                            Err(e) => ApiResponse::Error {
                                message: format!("{e:#}"),
                            },
                        };
                    }
                    ApiResponse::Ok {
                        message: format!("migration dir ready {}", path.display()),
                    }
                }
                Err(e) => ApiResponse::Error {
                    message: format!("{e:#}"),
                },
            }
        }
        ApiRequest::MigrateImport { path } => {
            match crate::migration::import_state_path(&path) {
                Ok(()) => {
                    // Inline SnapshotRestore path (no async recursion).
                    let mut st = state.lock().await;
                    if let Err(e) =
                        snapshot::load_spec(&path).and_then(|s| snapshot::preflight_restore(&s))
                    {
                        return ApiResponse::Error {
                            message: format!("{e:#}"),
                        };
                    }
                    st.shutdown_guest().await;
                    match snapshot::restore_meta(&mut st, &path).await {
                        Ok(spec) => {
                            if let (Some(vmstate), mem) =
                                (spec.vmstate_path.as_ref(), &spec.memory_path)
                            {
                                let vsock = spec.boot.vsock_uds.as_deref();
                                let kvm_fmt = kvm_snap::is_flux_kvm_vmstate(vmstate)
                                    || matches!(spec.boot.engine, crate::api::FluxVmEngine::Kvm);
                                let loaded = if kvm_fmt {
                                    guest::start_kvm_from_snapshot(
                                        &spec.boot, workspace, vmstate, mem,
                                    )
                                    .await
                                } else {
                                    guest::start_from_snapshot(workspace, vmstate, mem, vsock).await
                                };
                                match loaded {
                                    Ok(handle) => {
                                        st.guest = Some(handle);
                                        st.boot = Some(spec.boot);
                                        st.lifecycle = VmLifecycle::Running;
                                        st.touch();
                                        return ApiResponse::Ok {
                                            message: format!("migrated in {}", path.display()),
                                        };
                                    }
                                    Err(e) => {
                                        if kvm_fmt {
                                            return ApiResponse::Error {
                                                message: format!(
                                                    "native KVM migration restore failed: {e:#}"
                                                ),
                                            };
                                        }
                                        tracing::warn!(error = %e, "migrate import snapshot load failed; cold boot");
                                    }
                                }
                            }
                            match boot_inner(&mut st, spec.boot, workspace).await {
                                Ok(()) => ApiResponse::Ok {
                                    message: format!("migrated in (cold) {}", path.display()),
                                },
                                Err(e) => ApiResponse::Error {
                                    message: format!("{e:#}"),
                                },
                            }
                        }
                        Err(e) => ApiResponse::Error {
                            message: format!("{e:#}"),
                        },
                    }
                }
                Err(e) => ApiResponse::Error {
                    message: format!("{e:#}"),
                },
            }
        }
        ApiRequest::HotplugCpu { add } => {
            let mut st = state.lock().await;
            let current = st.boot.as_ref().map(|b| b.vcpus).unwrap_or(0);
            let max = st
                .boot
                .as_ref()
                .and_then(|b| b.max_vcpus)
                .unwrap_or(current);
            match crate::hotplug::plan_add_vcpu(current, max, add) {
                Ok(plan) => {
                    // The extra vCPUs already exist: from_boot_config/run_until
                    // create every vCPU up to max_cpus at boot time (parked,
                    // correct final CPUID, present in the MP table) and cap
                    // Linux's auto-onlining at `cpus` via `maxcpus=` on the
                    // cmdline. So "hotplug" here is bookkeeping plus telling
                    // the guest which already-present cpuN entries to online
                    // itself — no new vCPU is created and no host-side
                    // INIT-SIPI-SIPI is injected.
                    if let Some(b) = st.boot.as_mut() {
                        b.vcpus = plan.current + plan.add;
                    }
                    st.touch();
                    let online_cmds: Vec<String> = (plan.current..plan.current + plan.add)
                        .map(|id| format!("echo 1 > /sys/devices/system/cpu/cpu{id}/online"))
                        .collect();
                    ApiResponse::Ok {
                        message: format!(
                            "cpu hotplug ready: +{} ({}→{}); vcpu{} already present (booted with maxcpus={}, max_cpus={}) — bring up from inside the guest: {}",
                            plan.add,
                            plan.current,
                            plan.current + plan.add,
                            if plan.add == 1 { "" } else { "s" },
                            plan.current,
                            max,
                            online_cmds.join(" && ")
                        ),
                    }
                }
                Err(e) => ApiResponse::Error {
                    message: format!("{e:#}"),
                },
            }
        }
        ApiRequest::HotplugDisk { path } => match crate::hotplug::hotplug_disk_path(&path, false) {
            Ok(plan) => ApiResponse::Ok {
                message: format!(
                    "disk hotplug ok path={} ro={}",
                    plan.path.display(),
                    plan.read_only
                ),
            },
            Err(e) => ApiResponse::Error {
                message: format!("{e:#}"),
            },
        },
        ApiRequest::Balloon { balloon_mib } => {
            let st = state.lock().await;
            let Some(slot) = st.guest.as_ref().and_then(|g| g.balloon()) else {
                return ApiResponse::Error {
                    message: "balloon control needs the in-tree KVM engine".into(),
                };
            };
            drop(st);
            let status = match balloon_mib {
                Some(mib) => slot.set_target(mib),
                None => slot.status(),
            };
            match status.map(|s| serde_json::to_string(&s)) {
                Ok(Ok(message)) => ApiResponse::Ok { message },
                Ok(Err(e)) => ApiResponse::Error {
                    message: format!("{e}"),
                },
                Err(e) => ApiResponse::Error {
                    message: format!("{e}"),
                },
            }
        }
        ApiRequest::PciDiskAdd { .. }
        | ApiRequest::PciDiskRemove { .. }
        | ApiRequest::PciDiskResize { .. }
        | ApiRequest::PciDiskLimit { .. }
        | ApiRequest::PciDiskList => {
            let slot = {
                let st = state.lock().await;
                st.guest.as_ref().and_then(|g| g.pci_hotplug())
            };
            let hp = match slot.ok_or_else(|| {
                crate::error::FluxError::Unsupported(
                    "PCI hotplug needs the in-tree KVM engine".into(),
                )
            }) {
                Ok(slot) => slot.get(),
                Err(e) => Err(e),
            };
            let hp = match hp {
                Ok(hp) => hp,
                Err(e) => {
                    return ApiResponse::Error {
                        message: e.to_string(),
                    }
                }
            };
            let result = tokio::task::spawn_blocking(move || -> crate::error::Result<String> {
                let json =
                    |e: serde_json::Error| crate::error::FluxError::Unsupported(e.to_string());
                match req {
                    ApiRequest::PciDiskAdd {
                        path,
                        read_only,
                        mbit_limit,
                    } => serde_json::to_string(&hp.add_disk(&path, read_only, mbit_limit)?)
                        .map_err(json),
                    ApiRequest::PciDiskLimit { slot, mbit_limit } => {
                        serde_json::to_string(&hp.set_limit(slot, mbit_limit)?).map_err(json)
                    }
                    ApiRequest::PciDiskRemove { slot, timeout_secs } => {
                        hp.remove_disk(slot, std::time::Duration::from_secs(timeout_secs))?;
                        Ok(format!("slot {slot} released"))
                    }
                    ApiRequest::PciDiskResize { slot, size_bytes } => {
                        serde_json::to_string(&hp.resize_disk(slot, size_bytes)?).map_err(json)
                    }
                    _ => serde_json::to_string(&hp.list()).map_err(json),
                }
            })
            .await;
            match result {
                Ok(Ok(message)) => ApiResponse::Ok { message },
                Ok(Err(e)) => ApiResponse::Error {
                    message: e.to_string(),
                },
                Err(e) => ApiResponse::Error {
                    message: format!("hotplug task failed: {e}"),
                },
            }
        }
        ApiRequest::Metrics => {
            let mut st = state.lock().await;
            st.reap_exited_guest();
            if let Some(message) = &st.boot_error {
                return ApiResponse::Error {
                    message: message.clone(),
                };
            }
            ApiResponse::Metrics {
                memory_mib: st.boot.as_ref().map(|b| b.memory_mib).unwrap_or(0),
                vcpus: st.boot.as_ref().map(|b| b.vcpus).unwrap_or(0),
                lifecycle: st.lifecycle.as_str().into(),
                net_datapath: st.guest.as_ref().and_then(|g| g.net_datapath()),
            }
        }
    }
}

/// Resume a guest that a snapshot save paused (a running VM only). A failed resume is logged and
/// returned: the VM may still be paused, and the caller must not report a clean outcome.
async fn resume_after_save(st: &VmState) -> Result<()> {
    if st.lifecycle != VmLifecycle::Running {
        return Ok(());
    }
    let Some(g) = &st.guest else {
        return Ok(());
    };
    g.resume_after_snapshot().await.map_err(|e| {
        tracing::error!(error = %format!("{e:#}"), "resume after snapshot failed; the VM may still be paused");
        e
    })
}

/// Fold the resume outcome into the snapshot result: a failed resume is never dropped, and the
/// snapshot error (if any) is kept in the message.
fn with_resume_outcome(resume: Result<()>, saved: Result<()>) -> Result<()> {
    match (resume, saved) {
        (Ok(()), saved) => saved,
        (Err(r), Ok(())) => Err(r).context(
            "snapshot saved, but the VM failed to resume afterward and may be paused, not running",
        ),
        (Err(r), Err(s)) => Err(s.context(format!(
            "snapshot failed, and the VM also failed to resume afterward (it may be paused): {r:#}"
        ))),
    }
}

async fn boot_inner(st: &mut VmState, cfg: BootConfig, workspace: &Path) -> Result<()> {
    if st.lifecycle != VmLifecycle::Stopped && st.lifecycle != VmLifecycle::Created {
        bail!("cannot boot from state {:?}", st.lifecycle);
    }
    if !cfg.kernel.exists() {
        bail!("kernel not found: {}", cfg.kernel.display());
    }
    if !cfg.rootfs.exists() {
        bail!("rootfs not found: {}", cfg.rootfs.display());
    }
    if cfg.seccomp {
        seccomp::apply_minimal().context("applying seccomp")?;
    }

    // Firecracker (default) or pure in-tree KVM when `cfg.engine` requests it.
    let handle = match cfg.engine {
        crate::api::FluxVmEngine::Firecracker => guest::start(&cfg, workspace).await?,
        crate::api::FluxVmEngine::Kvm => guest::start_kvm(&cfg, workspace).await?,
    };
    st.guest = Some(handle);
    st.boot = Some(cfg);
    st.boot_error = None;
    st.lifecycle = VmLifecycle::Running;
    st.touch();
    if let Some(boot) = &st.boot {
        let marker = boot.rootfs.with_extension("fluxvm-running");
        let _ = std::fs::write(&marker, format!("pid={}\n", std::process::id()));
        st.marker = Some(marker);
    }
    Ok(())
}

/// One-shot JSON request against a running hypervisor API socket, bounded by
/// [`DEFAULT_REQUEST_TIMEOUT`] (or [`SNAPSHOT_REQUEST_TIMEOUT`] for the two
/// snapshot request kinds). Use [`request_with_timeout`] to override.
///
/// Before this bound existed, a wedged fluxvm-hypervisor child (a stuck vCPU
/// thread still holding the `VmState` lock, a hung KVM ioctl inside
/// `dispatch()`) left this call's `next_line().await` blocked forever --
/// the same class of "no timeout on I/O to something outside this process's
/// control" bug already fixed three times over in fluxvm-api's sandbox proxy
/// path (see `f5dfbd6`, `869b6dd`), just one layer down: here the peer is
/// the hypervisor subprocess itself, not a guest.
pub async fn request(api_sock: &Path, req: &ApiRequest) -> Result<ApiResponse> {
    request_with_timeout(api_sock, req, timeout_for(req)).await
}

/// Which of [`DEFAULT_REQUEST_TIMEOUT`]/[`SNAPSHOT_REQUEST_TIMEOUT`] applies
/// to a given request kind. Split out from [`request`] as a small pure
/// function so the choice itself is directly unit-testable without needing
/// to actually wait out a 45s timeout in a test.
fn timeout_for(req: &ApiRequest) -> Duration {
    match req {
        ApiRequest::SnapshotSave { .. }
        | ApiRequest::SnapshotRestore { .. }
        | ApiRequest::MigrateExport { .. }
        | ApiRequest::MigrateImport { .. } => SNAPSHOT_REQUEST_TIMEOUT,
        _ => DEFAULT_REQUEST_TIMEOUT,
    }
}

/// [`request`] with an explicit timeout, for callers that know their
/// request kind needs a different bound than the default.
pub async fn request_with_timeout(
    api_sock: &Path,
    req: &ApiRequest,
    timeout: Duration,
) -> Result<ApiResponse> {
    tokio::time::timeout(timeout, request_inner(api_sock, req))
        .await
        .with_context(|| {
            format!(
                "hypervisor control request '{}' to {} timed out after {timeout:?}",
                request_kind(req),
                api_sock.display()
            )
        })?
}

async fn request_inner(api_sock: &Path, req: &ApiRequest) -> Result<ApiResponse> {
    let stream = UnixStream::connect(api_sock)
        .await
        .with_context(|| format!("connecting to {}", api_sock.display()))?;
    let (reader, mut writer) = stream.into_split();
    writer
        .write_all(serde_json::to_string(req)?.as_bytes())
        .await?;
    writer.write_all(b"\n").await?;
    writer.shutdown().await.ok();
    let mut lines = BufReader::new(reader).lines();
    let line = lines.next_line().await?.context("empty API response")?;
    Ok(serde_json::from_str(&line)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_resume_is_reported_with_the_snapshot_outcome() {
        assert!(with_resume_outcome(Ok(()), Ok(())).is_ok());
        let e = with_resume_outcome(Ok(()), Err(anyhow::anyhow!("disk full"))).unwrap_err();
        assert_eq!(format!("{e:#}"), "disk full");
        let e = with_resume_outcome(Err(anyhow::anyhow!("timed out")), Ok(())).unwrap_err();
        assert!(format!("{e:#}").contains("may be paused, not running"));
        let e = with_resume_outcome(
            Err(anyhow::anyhow!("timed out")),
            Err(anyhow::anyhow!("disk full")),
        )
        .unwrap_err();
        let msg = format!("{e:#}");
        assert!(
            msg.contains("disk full") && msg.contains("timed out"),
            "{msg}"
        );
    }

    #[tokio::test]
    async fn initial_boot_failure_is_reported_by_metrics() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("api.sock");
        let boot: BootConfig = serde_json::from_value(serde_json::json!({
            "kernel": dir.path().join("missing-kernel"),
            "rootfs": dir.path().join("missing-rootfs"),
            "memory_mib": 64,
            "vcpus": 1,
            "engine": "kvm"
        }))
        .unwrap();
        let server = tokio::spawn(serve(sock.clone(), Some(boot), dir.path().to_path_buf()));
        let response = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(resp) = request(&sock, &ApiRequest::Metrics).await {
                    if matches!(resp, ApiResponse::Error { .. }) {
                        break resp;
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(
            matches!(response, ApiResponse::Error { message } if message.contains("kernel not found"))
        );
        server.abort();
    }

    #[test]
    fn the_control_ceiling_always_outlasts_the_engine_wait() {
        let wait = guest::snapshot_engine_wait;
        assert_eq!(snapshot_save_ceiling(0), SNAPSHOT_SAVE_TIMEOUT_CEILING);
        assert_eq!(snapshot_save_ceiling(2048), SNAPSHOT_SAVE_TIMEOUT_CEILING);
        // 14 GiB: the engine wait (30 s + 14336/16 s = 926 s) is past 900 s.
        assert!(wait(14 * 1024) > SNAPSHOT_SAVE_TIMEOUT_CEILING);
        for mib in [1024, 8 * 1024, 14 * 1024, 64 * 1024, 1 << 20] {
            assert!(
                snapshot_save_ceiling(mib) >= wait(mib) + Duration::from_secs(60),
                "{mib} MiB"
            );
            // The client deadline is never shorter than the engine wait.
            assert!(snapshot_save_timeout(mib, 0) > wait(mib), "{mib} MiB");
        }
    }

    #[test]
    fn snapshot_save_timeout_scales_with_the_work_between_a_floor_and_a_ceiling() {
        let gib = 1u64 << 30;
        assert_eq!(snapshot_save_timeout(0, 0), SNAPSHOT_REQUEST_TIMEOUT);
        assert!(SNAPSHOT_REQUEST_TIMEOUT >= Duration::from_secs(120));
        assert!(snapshot_save_timeout(512, 0) > SNAPSHOT_REQUEST_TIMEOUT);
        // The traced case (1 GiB RAM, 4 GiB disk) must outlast the 48 s it failed at.
        let traced = snapshot_save_timeout(1024, 4 * gib);
        assert!(traced > Duration::from_secs(300), "{traced:?}");
        assert!(snapshot_save_timeout(2048, 4 * gib) > traced);
        assert!(snapshot_save_timeout(1024, 8 * gib) > traced);
        assert_eq!(
            snapshot_save_timeout(1024, u64::MAX),
            SNAPSHOT_SAVE_TIMEOUT_CEILING
        );
    }

    #[test]
    fn timeout_for_uses_the_longer_bound_for_snapshot_requests() {
        assert_eq!(
            timeout_for(&ApiRequest::SnapshotSave {
                path: PathBuf::from("/tmp/x"),
                parent: None,
            }),
            SNAPSHOT_REQUEST_TIMEOUT,
        );
        assert_eq!(
            timeout_for(&ApiRequest::SnapshotRestore {
                path: PathBuf::from("/tmp/x")
            }),
            SNAPSHOT_REQUEST_TIMEOUT,
        );
        for req in [
            ApiRequest::Ping,
            ApiRequest::Pause,
            ApiRequest::Resume,
            ApiRequest::Shutdown,
            ApiRequest::Metrics,
        ] {
            assert_eq!(timeout_for(&req), DEFAULT_REQUEST_TIMEOUT);
        }
    }

    #[tokio::test]
    async fn request_returns_the_response_when_the_hypervisor_answers_promptly() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("api.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (reader, mut writer) = stream.into_split();
            let mut lines = BufReader::new(reader).lines();
            let line = lines.next_line().await.unwrap().unwrap();
            let req: ApiRequest = serde_json::from_str(&line).unwrap();
            assert!(matches!(req, ApiRequest::Ping));
            let resp = ApiResponse::Ok {
                message: "pong".into(),
            };
            writer
                .write_all(serde_json::to_string(&resp).unwrap().as_bytes())
                .await
                .unwrap();
            writer.write_all(b"\n").await.unwrap();
        });

        let resp = request(&sock, &ApiRequest::Ping).await.unwrap();
        assert!(matches!(resp, ApiResponse::Ok { message } if message == "pong"));
        server.await.unwrap();
    }

    /// Regression test for the exact bug this module now guards against:
    /// before `request`/`request_with_timeout` existed, a fluxvm-hypervisor
    /// child that accepted the connection and read the request but then
    /// wedged (a stuck vCPU thread still holding `VmState`'s lock, a hung
    /// KVM ioctl inside `dispatch()`) left `next_line().await` blocked
    /// forever -- the caller (a `pause`/`resume`/`snapshot` request from
    /// fluxvm-scheduler or fluxvm-hypervisor's own backend) hung
    /// indefinitely too, with no way to notice or recover. This simulates
    /// that exact wedge: the server accepts and reads the request, then
    /// simply never writes a response.
    #[tokio::test]
    async fn request_times_out_instead_of_hanging_forever_when_the_hypervisor_never_answers() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("api.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (reader, _writer) = stream.into_split();
            // Read the request so the client's write side doesn't itself
            // block, then simply never respond -- and hold the connection
            // open (don't drop it) so the client can't mistake this for a
            // clean EOF either.
            let mut lines = BufReader::new(reader).lines();
            let _ = lines.next_line().await;
            tokio::time::sleep(Duration::from_secs(30)).await;
        });

        let start = tokio::time::Instant::now();
        let result =
            request_with_timeout(&sock, &ApiRequest::Pause, Duration::from_millis(200)).await;
        let elapsed = start.elapsed();

        assert!(result.is_err(), "expected a timeout error, got {result:?}");
        let msg = format!("{:#}", result.unwrap_err());
        assert!(
            msg.contains("timed out"),
            "expected a 'timed out' error, got: {msg}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "request_with_timeout took {elapsed:?}, should have given up almost immediately \
             after its 200ms bound instead of hanging"
        );

        server.abort();
    }

    #[tokio::test]
    async fn request_reports_connect_failure_promptly_when_no_one_is_listening() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("nobody-here.sock"); // never bound

        let start = tokio::time::Instant::now();
        let result = request(&sock, &ApiRequest::Ping).await;
        let elapsed = start.elapsed();

        assert!(result.is_err());
        assert!(
            elapsed < Duration::from_secs(1),
            "connecting to a socket nobody bound should fail immediately, took {elapsed:?}"
        );
    }
}
