// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#![allow(clippy::collapsible_if)]
#![cfg_attr(test, allow(clippy::field_reassign_with_default))]

use anyhow::{Context, Result, bail};
use chrono::{Duration, Utc};
use fluxvm_core::{
    backend::{LaunchContext, VmBackend},
    config::Config,
    metrics,
    model::{
        BackendKind, CREATE_FAILED_LABEL, ClaimOverrides, CloudInitSpec, CreateVmRequest, ExtraNic,
        MigrationPhase, MigrationTlsSpec, NetworkSpec, PoolRecord, PoolSpec, StorageBackend,
        VmRecord, VmStatus,
    },
    process,
};
use fluxvm_guest_protocol::{AgentRequest, AgentResponse};
use fluxvm_storage::{PoolStore, Store};
use std::{collections::HashMap, fs, sync::Arc};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

pub mod alerts;
pub mod apple_placement;
pub mod apple_rebalance;
pub mod audit;
pub mod backup;
pub mod backup_verify;
pub mod branch;
pub mod capture;
pub mod cbt;
pub mod changes;
mod clone_ports;
pub mod confidential;
pub mod container_egress;
pub mod container_ports;
pub mod container_sandbox;
pub mod container_supervise;
pub mod density;
pub mod diagnostics;
pub mod egress_report;
pub mod event_feed;
pub mod events;
pub mod fork;
pub mod fork_plan;
pub mod grants;
pub mod guest_exec;
pub mod hibernate;
pub mod history;
mod hot_remove;
pub mod http_policy;
pub mod idempotency;
pub mod instancetypes;
pub mod journal;
mod kvm_disks;
pub mod live_migration;
mod microvm_egress;
mod migration_relay;
pub mod node_stats;
pub mod oci_images;
mod oci_microvm;
mod oci_policy;
mod oci_pool;
mod pool_boot;
mod power_timing;
pub mod snapshot_delete;
pub use oci_pool::{WARM_LABEL as OCI_WARM_LABEL, listed as vm_listed};

/// Show a record as `Stopped` when it says running or paused but its VMM process is gone (a guest that powered
/// itself off with no daemon to notice). For readers only: nothing is written, so a daemon's `reconcile` still does
/// the cleanup and applies the run strategy.
pub fn show_exited(vm: &mut VmRecord) {
    if !matches!(vm.status, VmStatus::Running | VmStatus::Paused) {
        return;
    }
    #[cfg(unix)]
    if let Some(pid) = vm.pid.and_then(|p| libc::pid_t::try_from(p).ok())
        && pid > 0
    {
        // Only "no such process" counts: another user's VMM answers EPERM and is alive.
        // SAFETY: signal 0 sends nothing; it only checks that the pid exists.
        let gone = unsafe { libc::kill(pid, 0) } != 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
        if gone {
            vm.status = VmStatus::Stopped;
            vm.pid = None;
        }
    }
}
pub mod macos_pool;
pub mod oci_sandbox;
pub mod power_schedule;
pub mod procbox_sandbox;
mod recovery;
mod redefine;
mod run_lifecycle;
mod sandbox;
pub mod sandbox_density;
mod sandbox_pool;
pub mod shared_disk;
mod snapshot_disk;
pub mod speculate;
pub mod storage_report;
pub mod supervisor;
pub mod templates;
pub mod usage;
mod vm_lock;
pub mod vm_ops;
pub mod vm_restore;
pub mod vz_devices;
mod vz_disks;
pub mod vz_guest;

/// Files cloned copy-on-write vs fully copied by vz fork/checkpoint (see `fluxvm_apple::clone_counters`).
pub use fluxvm_apple::clone_counters;
pub mod vz_screen;
pub use events::{EventFilter, VmEvent};
pub use sandbox::{SandboxCreateRequest, TemplateInfo};

/// A bridge-less direct tap is forwarded ONLY by the eBPF redirect. Unlike an ordinary VM, whose
/// tap sits on a bridge and keeps working when the dataplane is missing, a failed attach must
/// never be downgraded to a warning: the VM would boot with no connectivity at all.
fn is_direct(spec: &NetworkSpec) -> bool {
    matches!(
        spec,
        NetworkSpec::Tap {
            direct: Some(_),
            ..
        }
    )
}

/// The orchestration behind [`VmManager::hotplug_direct_nic`], free of the manager and its store so
/// it can be exercised against a mock QEMU. On success the returned network is what the VM record
/// must hold; on any failure everything created here is removed again.
pub(crate) async fn plug_direct_nic(
    cfg: &Config,
    vm: &VmRecord,
    direct: fluxvm_core::model::DirectSpec,
    mac: Option<String>,
) -> Result<fluxvm_core::backend::PreparedNetwork> {
    let id = vm.id;
    if vm.backend != BackendKind::Qemu {
        bail!("NIC hotplug is supported for the QEMU backend only");
    }
    if !matches!(vm.request.network, NetworkSpec::None) {
        bail!(
            "direct NIC hotplug needs a VM booted with network.mode=none (a warm-pool template); \
             this VM already has a network"
        );
    }
    let index = nic_hotplug_index(&vm.request.network); // 0: the primary NIC
    let tap = format!("hn{index}{}", &id.simple().to_string()[..6]);
    let spec = NetworkSpec::Tap {
        tap_name: Some(tap.clone()),
        bridge: None,
        mac: mac.clone(),
        netns: false,
        extra: vec![],
        direct: Some(direct),
        vnet: None,
    };
    // prepare() validates the spec, refuses legacy dataplane mode, creates the tap and records the
    // wiring the loader needs.
    let prepared = fluxvm_network::prepare(cfg, id, &spec)
        .await
        .context("creating the direct hotplug TAP")?;
    let close_fd = |p: &fluxvm_core::backend::PreparedNetwork| {
        if let Some(fd) = p.tap_fd {
            fluxvm_core::process::close_fd(fd);
        }
    };
    // The dataplane goes on BEFORE QEMU sees the NIC: a direct tap has no bridge, so without the
    // redirect it carries nothing.
    if let Err(e) = fluxvm_network::dataplane::apply_sandbox_policy(
        cfg,
        id,
        prepared.tap_name.as_deref(),
        None,
        &[],
        vm.request.pod_uid.as_deref(),
    ) {
        close_fd(&prepared);
        let _ = fluxvm_network::cleanup(&cfg.state_dir, id, &prepared.spec, &tap, None).await;
        return Err(e).context("applying the VM dataplane for the hotplugged direct NIC");
    }
    let plugged = match prepared.tap_fd {
        Some(fd) => fluxvm_qemu::hotplug_nic_fd(vm, fd, mac.as_deref(), index).await,
        None => fluxvm_qemu::hotplug_nic(vm, &tap, mac.as_deref(), index).await,
    };
    // QEMU holds its own copy of the descriptor now (or the attempt failed); ours is done.
    close_fd(&prepared);
    if let Err(e) = plugged {
        let _ = fluxvm_network::cleanup(&cfg.state_dir, id, &prepared.spec, &tap, None).await;
        return Err(e);
    }
    Ok(prepared)
}

/// What turns `current` into `desired`: (forwards to remove, forwards to add). Forwards are the same
/// when protocol, listen address, host port and guest port all match.
fn diff_forwards(
    current: &[fluxvm_core::model::PortForward],
    desired: &[fluxvm_core::model::PortForward],
) -> (
    Vec<fluxvm_core::model::PortForward>,
    Vec<fluxvm_core::model::PortForward>,
) {
    let key = |f: &fluxvm_core::model::PortForward| {
        (
            f.protocol.to_ascii_lowercase(),
            f.listen_addr().ok(),
            f.host_port,
            f.guest_port,
        )
    };
    let want: std::collections::HashSet<_> = desired.iter().map(key).collect();
    let have: std::collections::HashSet<_> = current.iter().map(key).collect();
    let remove = current
        .iter()
        .filter(|f| !want.contains(&key(f)))
        .cloned()
        .collect();
    let add = desired
        .iter()
        .filter(|f| !have.contains(&key(f)))
        .cloned()
        .collect();
    (remove, add)
}

fn nic_hotplug_index(spec: &NetworkSpec) -> u8 {
    match spec {
        NetworkSpec::Tap {
            tap_name, extra, ..
        } => {
            if tap_name.is_some()
                && let Some(free) = extra.iter().position(is_free_nic_slot)
            {
                return (free + 1) as u8;
            }
            let primary = u8::from(tap_name.is_some());
            let extras = extra.iter().filter(|n| n.tap_name.is_some()).count() as u8;
            primary.saturating_add(extras)
        }
        _ => 0,
    }
}

/// [`nic_hotplug_index`] for `vm`, counting a primary tap the daemon created
/// at boot: its name lives on the record (`vm.tap_name`), not the request.
fn vm_nic_hotplug_index(vm: &VmRecord) -> u8 {
    match (&vm.request.network, &vm.tap_name) {
        (
            NetworkSpec::Tap {
                tap_name: None,
                extra,
                ..
            },
            Some(primary),
        ) => {
            let spec = NetworkSpec::Tap {
                tap_name: Some(primary.clone()),
                bridge: None,
                mac: None,
                netns: false,
                extra: extra.clone(),
                direct: None,
                vnet: None,
            };
            nic_hotplug_index(&spec)
        }
        (spec, _) => nic_hotplug_index(spec),
    }
}

/// An extra NIC slot left behind by an unplug: extra `i` is pinned to
/// `hotplug-pcie-{i+1}`, so removing one in the middle keeps its place.
fn is_free_nic_slot(n: &ExtraNic) -> bool {
    n.tap_name.is_none() && n.direct.is_none() && n.bridge.is_empty()
}

fn record_hotplugged_nic(vm: &mut VmRecord, tap: String, bridge: String, mac: Option<String>) {
    let spec = std::mem::replace(&mut vm.request.network, NetworkSpec::None);
    let boot_primary = vm.tap_name.is_some();
    vm.request.network = match spec {
        NetworkSpec::Tap {
            tap_name: None,
            netns,
            extra,
            ..
        } if extra.is_empty() && !boot_primary => NetworkSpec::Tap {
            tap_name: Some(tap),
            bridge: Some(bridge),
            mac,
            netns,
            extra,
            direct: None,
            vnet: None,
        },
        NetworkSpec::Tap {
            tap_name,
            bridge: existing_bridge,
            mac: existing_mac,
            netns,
            mut extra,
            direct,
            vnet,
        } => {
            let nic = ExtraNic {
                bridge,
                mac,
                tap_name: Some(tap),
                direct: None,
            };
            match extra.iter_mut().find(|n| is_free_nic_slot(n)) {
                Some(slot) => *slot = nic,
                None => extra.push(nic),
            }
            NetworkSpec::Tap {
                tap_name,
                bridge: existing_bridge,
                mac: existing_mac,
                netns,
                extra,
                direct,
                vnet,
            }
        }
        _ => NetworkSpec::Tap {
            tap_name: Some(tap),
            bridge: Some(bridge),
            mac,
            netns: false,
            extra: vec![],
            direct: None,
            vnet: None,
        },
    };
    // stop/delete tear the network down only for a VM whose record names its primary tap
    // (`vm.tap_name`); a warm-pool member is created with no NIC, so without this the first hotplugged tap
    // was never removed and leaked on every claimed VM.
    if vm.tap_name.is_none() {
        if let NetworkSpec::Tap {
            tap_name: Some(primary),
            ..
        } = &vm.request.network
        {
            vm.tap_name = Some(primary.clone());
        }
    }
}

/// Empties extra NIC `pos`, then drops trailing empty slots. With none left,
/// a fresh launch would put the primary NIC on a different PCIe bus than the
/// running VM has, so it is marked hot-plugged (no live migration until it
/// restarts).
fn free_nic_slot(vm: &mut VmRecord, pos: usize) {
    if let NetworkSpec::Tap { extra, .. } = &mut vm.request.network {
        if let Some(n) = extra.get_mut(pos) {
            *n = ExtraNic::default();
        }
        while extra.last().is_some_and(is_free_nic_slot) {
            extra.pop();
        }
        if extra.is_empty() {
            vm.labels
                .insert(live_migration::HOTPLUGGED_LABEL.into(), "true".into());
        }
    }
}

/// A VM restored with the devices a snapshot recorded is still hot-plugged:
/// a plain boot of it would differ.
fn label_restored_devices(vm: &mut VmRecord, devices: &fluxvm_qemu::topology::Topology) {
    if !devices.differs_from_boot(vm) {
        return;
    }
    let mut label = |k: &str, v: String| {
        vm.labels.insert(k.into(), v);
    };
    label(live_migration::HOTPLUGGED_LABEL, "true".into());
    if !devices.cpus.is_empty() {
        label(
            live_migration::LIVE_VCPUS_LABEL,
            devices.live_vcpus().to_string(),
        );
    }
    if !devices.dimms.is_empty() {
        label(
            live_migration::LIVE_MEMORY_LABEL,
            devices.live_memory_mib().to_string(),
        );
    }
}

/// Linux reserves vsock CIDs 0–2 (hypervisor/local/host); guest CIDs start
/// at 3 and must be unique across the whole host.
const FIRST_GUEST_CID: u32 = 3;

/// True when `bin` (a path, or a name looked up on PATH) is a file.
fn binary_exists(bin: &str) -> bool {
    if bin.contains('/') {
        return std::path::Path::new(bin).is_file();
    }
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|dir| dir.join(bin).is_file()))
}

/// A wait for the VM lock this long is logged.
const SLOW_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(1);

const GRACEFUL_SHUTDOWN_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// How long a VM may sit in `Creating` status, with no create holding its
/// lock, before `reconcile()` reclaims it. A running `create()` holds the lock
/// however long it takes; this only covers one that died and left no journal
/// intent behind.
const STUCK_CREATING_GRACE: Duration = Duration::seconds(300);

/// How long past its TTL a migration receiver last seen receiving is kept,
/// renewed on every reap that still finds it receiving.
const RECEIVER_ACTIVE_GRACE_SECS: u64 = 300;

/// A control operation needs a live runner but the VM is not running (or paused). The API maps it to 409
/// instead of letting the caller hit a raw "No such file" on the runner's control socket.
#[derive(Debug)]
pub struct VmNotLive {
    pub status: VmStatus,
}

impl std::fmt::Display for VmNotLive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the VM is {:?}; start it first", self.status)
    }
}

impl std::error::Error for VmNotLive {}

/// Fails with [`VmNotLive`] unless `vm` has a live runner: `Running`, or `Paused` when `allow_paused`.
pub fn require_live(vm: &VmRecord, allow_paused: bool) -> Result<()> {
    match vm.status {
        VmStatus::Running => Ok(()),
        VmStatus::Paused if allow_paused => Ok(()),
        status => Err(VmNotLive { status }.into()),
    }
}

pub fn backend(kind: BackendKind) -> Result<Box<dyn VmBackend>> {
    Ok(match kind {
        BackendKind::Qemu => Box::new(fluxvm_qemu::QemuBackend),
        BackendKind::CloudHypervisor => Box::new(fluxvm_cloud_hypervisor::CloudHypervisorBackend),
        BackendKind::Firecracker => Box::new(fluxvm_firecracker::FirecrackerBackend),
        BackendKind::FluxVm => Box::new(fluxvm_hypervisor::FluxVmBackend),
        BackendKind::Vz => Box::new(fluxvm_apple::AppleBackend),
        BackendKind::Auto => bail!(
            "VM has an unresolved BackendKind::Auto — this is a bug, backend selection must happen before dispatch"
        ),
    })
}

/// Picks a concrete backend for `BackendKind::Auto`, preferring the in-tree
/// KVM engine for a raw Linux image when explicitly configured, then Firecracker
/// (fastest microVM start) when a direct-boot kernel is available, then
/// Cloud Hypervisor when a kernel or firmware is available, falling back to
/// QEMU (works with just a disk image, no kernel/firmware required — the
/// only one of the three that boots via its own BIOS/UEFI). Any non-`Auto`
/// request passes through unchanged. Called once, as the very first step of
/// `create()`, before the resolved kind is ever persisted or dispatched on.
pub fn resolve_backend(req: &CreateVmRequest, cfg: &Config) -> BackendKind {
    if req.backend != BackendKind::Auto {
        return req.backend;
    }
    // On a Mac the Apple Virtualization.framework backend is the only one that can run a VM.
    if cfg!(target_os = "macos") {
        return BackendKind::Vz;
    }
    let native_kernel =
        req.kernel.is_some() || cfg.fluxvm_kernel.is_some() || cfg.firecracker_kernel.is_some();
    let raw_image = matches!(
        req.image.extension().and_then(|e| e.to_str()),
        Some("raw" | "ext4")
    );
    if cfg.fluxvm_engine == fluxvm_core::config::FluxVmEngine::Kvm
        && native_kernel
        && raw_image
        && req.firmware.is_none()
        && !req.hyperv
    {
        return BackendKind::FluxVm;
    }
    let firecracker_ok = req.kernel.is_some() || cfg.firecracker_kernel.is_some();
    let cloud_hypervisor_ok =
        req.kernel.is_some() || req.firmware.is_some() || cfg.cloud_hypervisor_firmware.is_some();
    if firecracker_ok {
        BackendKind::Firecracker
    } else if cloud_hypervisor_ok {
        BackendKind::CloudHypervisor
    } else {
        BackendKind::Qemu
    }
}

/// `Some(message)` when `req` asks for `secure_boot`/`tpm` against a
/// backend that doesn't implement it. Extracted as its own pure function
/// so it's directly unit-testable without spinning up a full
/// `VmManager`/`Store`, the same "small pure helper, real coverage" shape
/// `resolve_backend` above already has. Unlike
/// `vfio_devices`/`numa_node`/`hugepages`, which other backends silently
/// ignore, this is a hard rejection: a caller believing they got Secure
/// Boot/measured boot when they silently didn't is a real,
/// security-relevant footgun, not a cosmetic no-op.
///
/// The two fields have different real scope, deliberately not treated the
/// same:
///  - `secure_boot` is QEMU and `vz` (Apple's EFI variable store, keys under
///    `apple.efi_secure_boot`, validated by `fluxvm-apple`). Cloud Hypervisor's own `--firmware` is a
///    single opaque file with no documented persistent UEFI variable
///    store separate from it (confirmed against Cloud Hypervisor's own
///    `docs/uefi.md` and Windows-guest docs, which describe plain UEFI
///    boot only) -- there is nothing to enroll Secure Boot keys into, so
///    claiming support would be dishonest, not just unimplemented.
///  - `tpm` is QEMU **and** Cloud Hypervisor: CH has a real, documented
///    `--tpm socket=<path>` flag (confirmed against a real `cloud-hypervisor
///    --help`, v53.0) that dials the exact same `swtpm`-backed Unix socket
///    QEMU's `-tpmdev emulator` does -- `fluxvm_core::process::spawn_swtpm`
///    is shared between both backends for this reason.
///  - Firecracker has no firmware concept (always direct kernel boot) and
///    no TPM device -- both fields are rejected there.
fn secure_boot_or_tpm_backend_error(req: &CreateVmRequest) -> Option<String> {
    if req.secure_boot.unwrap_or(false)
        && !matches!(req.backend, BackendKind::Qemu | BackendKind::Vz)
    {
        return Some(format!(
            "secure_boot requires backend qemu (OVMF split pflash + smm=on) or vz (EFI variable store) -- Cloud Hypervisor has no documented persistent UEFI variable store to enroll keys into, and Firecracker has no firmware concept at all; got {:?}",
            req.backend
        ));
    }
    if req.tpm.unwrap_or(false)
        && !matches!(
            req.backend,
            BackendKind::Qemu | BackendKind::CloudHypervisor
        )
    {
        return Some(format!(
            "tpm requires backend qemu or cloud-hypervisor (both dial a swtpm-backed emulated TPM device); got {:?}",
            req.backend
        ));
    }
    None
}

/// A VM on the shared host bridge with no MAC of its own would boot with the hypervisor's fixed fallback
/// (`02:00:AC:10:00:02`), so a second VM on the same bridge gets the same MAC: the DHCP server hands out two
/// leases to one hardware address and only one guest is reachable. Give such a VM a locally administered MAC
/// derived from its id. A VM on a bridge-less direct tap keeps the fallback, since nothing else shares its L2
/// segment. A netns tap gets one on every backend: preparing the namespace needs it.
fn assign_bridge_mac(req: &mut CreateVmRequest, id: Uuid) {
    // A netns tap needs a known MAC on every backend: the guest's address is reserved against it.
    let kvm_bridge = req.backend == BackendKind::FluxVm;
    if let NetworkSpec::Tap {
        mac,
        netns,
        direct: None,
        vnet: None,
        ..
    } = &mut req.network
        && (*netns || kvm_bridge)
        && mac.is_none()
    {
        let b = id.as_bytes();
        *mac = Some(format!(
            "02:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            b[0], b[1], b[2], b[3], b[4]
        ));
    }
}

/// Adds the guest agent's token file to a vz guest's cloud-init, replacing any earlier copy.
fn vz_agent_token_via_cloud_init(req: &mut CreateVmRequest) {
    let Some(token) = req.agent.as_ref().and_then(|a| a.token.clone()) else {
        return;
    };
    let path = fluxvm_guest_protocol::TOKEN_FILE_PATH;
    let ci = req.cloud_init.get_or_insert_with(Default::default);
    ci.write_files.retain(|f| f.path != path);
    ci.write_files.push(fluxvm_core::model::CloudInitFile {
        path: path.to_owned(),
        content: token,
        permissions: Some("0600".to_owned()),
    });
}

/// Whether a vz guest's agent token may be written straight into its provisioned raw root disk (offline ext4 injection)
/// instead of riding in cloud-init. `Err` carries the reason it may not, for the log; the caller then keeps the cloud-init path.
///
/// `vm_running` is a hard stop: a disk attached to a running VM is never written to. `disk_is_raw` is the format the
/// provisioning step produced (see `fluxvm_image::storage::disk_format`).
fn vz_token_disk_injection_eligible(
    req: &CreateVmRequest,
    disk_is_raw: bool,
    vm_running: bool,
) -> std::result::Result<(), &'static str> {
    if req.backend != BackendKind::Vz {
        return Err("not a vz guest");
    }
    if vm_running {
        return Err("VM is running; its disk is never written to");
    }
    if req
        .agent
        .as_ref()
        .and_then(|a| a.token.as_deref())
        .is_none()
    {
        return Err("no agent token");
    }
    vz_root_disk_writable(req, disk_is_raw)
}

/// What offline injection of the SSH public key(s) into a vz guest's root disk should do.
#[derive(Debug, PartialEq, Eq)]
struct VzSshKeyInjection {
    /// The keys to append to `/root/.ssh/authorized_keys`.
    keys: Vec<String>,
    /// Whether, once every key is on the disk, the cloud-init copy only repeats it. False when cloud-init installs the
    /// keys for a different account than root, which the disk copy does not replace.
    cloud_init_redundant: bool,
}

/// Whether the request's SSH public keys (`cloud_init.ssh_authorized_keys`) may also be written offline into a vz guest's
/// root disk, the way the agent token is. `Err` carries the reason it may not, for the log; the cloud-init copy then
/// stays the only one.
///
/// Offline injection can only write root's `authorized_keys`, so the key is injected only when cloud-init's `user` is
/// explicitly `root`, which also makes the cloud-init copy redundant. For an unset or any other user the keys belong to
/// that account and nothing is injected.
fn vz_ssh_key_disk_injection_plan(
    req: &CreateVmRequest,
    disk_is_raw: bool,
    vm_running: bool,
) -> std::result::Result<VzSshKeyInjection, &'static str> {
    if req.backend != BackendKind::Vz {
        return Err("not a vz guest");
    }
    if vm_running {
        return Err("VM is running; its disk is never written to");
    }
    let Some(ci) = req.cloud_init.as_ref() else {
        return Err("no SSH public key");
    };
    if ci.ssh_authorized_keys.is_empty() {
        return Err("no SSH public key");
    }
    if ci
        .ssh_authorized_keys
        .iter()
        .any(|k| k.trim().is_empty() || k.contains('\n'))
    {
        return Err("an SSH key is not a single non-empty line");
    }
    // Only an explicit root user: with the user unset cloud-init installs the keys for its default account, and
    // writing them into root's file would grant a root login nobody asked for.
    let redundant = match ci.user.as_deref() {
        Some("root") => true,
        None => {
            return Err("cloud-init user is unset; keys belong to the default account, not root");
        }
        Some(_) => {
            return Err(
                "keys are for a non-root user; only root's authorized_keys can be written offline",
            );
        }
    };
    vz_root_disk_writable(req, disk_is_raw)?;
    Ok(VzSshKeyInjection {
        keys: ci
            .ssh_authorized_keys
            .iter()
            .map(|k| k.trim().to_owned())
            .collect(),
        cloud_init_redundant: redundant,
    })
}

/// The disk-shape conditions shared by every offline injection into a vz guest's root disk.
fn vz_root_disk_writable(
    req: &CreateVmRequest,
    disk_is_raw: bool,
) -> std::result::Result<(), &'static str> {
    let Some(apple) = req.apple.as_ref() else {
        // Defaults: a Linux guest on a plain root disk.
        return vz_token_storage_ok(req, disk_is_raw);
    };
    if apple.init_config.is_some() {
        return Err("OCI sandbox: token goes in the meta share");
    }
    if apple.guest_os != fluxvm_core::model::AppleGuest::Linux {
        return Err("not a Linux guest");
    }
    if apple.asif_overlay {
        return Err("ASIF overlay disk is not a raw ext4 image");
    }
    if apple.root_read_only {
        return Err("root disk is attached read-only");
    }
    vz_token_storage_ok(req, disk_is_raw)
}

fn vz_token_storage_ok(
    req: &CreateVmRequest,
    disk_is_raw: bool,
) -> std::result::Result<(), &'static str> {
    if req.storage != StorageBackend::Default {
        return Err("disk is not a private default-storage clone");
    }
    if !disk_is_raw {
        return Err("disk is not raw");
    }
    Ok(())
}

/// Removes the agent token's cloud-init file (after the token was injected into the disk instead), dropping a
/// cloud-init spec that was only there to carry it.
fn strip_vz_agent_token_from_cloud_init(req: &mut CreateVmRequest) {
    let Some(ci) = req.cloud_init.as_mut() else {
        return;
    };
    ci.write_files
        .retain(|f| f.path != fluxvm_guest_protocol::TOKEN_FILE_PATH);
    let empty = serde_json::to_value(&*ci).ok()
        == serde_json::to_value(fluxvm_core::model::CloudInitSpec::default()).ok();
    if empty {
        req.cloud_init = None;
    }
}

/// Removes the SSH public keys from a vz guest's cloud-init (after they were injected into the disk instead), dropping a
/// cloud-init spec that was only there to carry them.
fn strip_vz_ssh_keys_from_cloud_init(req: &mut CreateVmRequest) {
    let Some(ci) = req.cloud_init.as_mut() else {
        return;
    };
    ci.ssh_authorized_keys.clear();
    let empty = serde_json::to_value(&*ci).ok()
        == serde_json::to_value(fluxvm_core::model::CloudInitSpec::default()).ok();
    if empty {
        req.cloud_init = None;
    }
}

/// VM-state snapshot save/restore: QEMU (`savevm`/`-loadvm`), Cloud Hypervisor
/// (snapshot dir + `--restore`), Firecracker (`/snapshot/create`+`/load`), and
/// FluxVm (hypervisor control SnapshotSave/Restore — FC or FLUXKVM1 by engine).
fn snapshot_backend_error(backend: BackendKind) -> Option<String> {
    match backend {
        BackendKind::Qemu
        | BackendKind::CloudHypervisor
        | BackendKind::Firecracker
        | BackendKind::Vz
        | BackendKind::FluxVm => None,
        other => Some(format!("snapshot not supported for backend {other:?}")),
    }
}

/// Admission check for `cfg.policy`, run once resolved (see `resolve_backend`)
/// but before any disk/network work — a rejected request should be cheap.
/// Why a snapshot restore would fail right now because of the Mac's login session (locked screen, nobody logged in), with the
/// fix. Read only after a restore has already failed, to say what the bare error does not. `None` off macOS or when the
/// session is fine or unreadable.
pub(crate) fn restore_blocked_hint() -> Option<String> {
    fluxvm_core::login_session::LoginSession::current().restore_hint()
}

/// The last steps of a delete, once everything it reclaims is gone.
fn delete_finished(intent: &journal::DeleteIntent) {
    let vm_id = intent.vm_id.to_string();
    fluxvm_core::grants::global().remove_sandbox(&vm_id);
    let (name, tenant) = intent.vm.as_ref().map_or(("", ""), |v| {
        (v.name.as_str(), v.tenant.as_deref().unwrap_or_default())
    });
    audit_event(
        "vm.delete",
        &[("vm_id", &vm_id), ("name", name), ("tenant", tenant)],
    );
}

pub fn audit_event(event: &str, pairs: &[(&str, &str)]) {
    let record = fluxvm_core::policy::format_audit_record(event, pairs);
    tracing::info!(target: "fluxvm_audit", record = %record, "audit");
    events::record(event, pairs);
}

/// Snapshot tags become directory names / qcow2 snapshot names.
fn validate_snapshot_tag(tag: &str) -> Result<()> {
    if tag.is_empty()
        || tag.len() > 128
        || tag.starts_with('.')
        || !tag
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        bail!(
            "invalid snapshot tag {tag:?}: use 1-128 chars of [A-Za-z0-9._-], not starting with '.'"
        );
    }
    Ok(())
}

/// Why [`VmManager::create`] would refuse `req`, as far as the spec and this config can tell, as `(key, reason)`. It
/// runs the create path's own checks, for `fluxctl vm-spec check`. `local`: also check what depends on this machine
/// (`image_known` says whether `image` is a name the daemon resolves).
pub fn create_refusals(
    req: &CreateVmRequest,
    cfg: &Config,
    local: bool,
    image_known: &dyn Fn(&str) -> bool,
) -> Vec<(&'static str, String)> {
    let mut req = req.clone();
    req.backend = resolve_backend(&req, cfg);
    let mut out = Vec::new();
    let mut check = |key: &'static str, r: Result<()>| {
        if let Err(e) = r {
            out.push((key, format!("{e:#}")));
        }
    };
    check("name", validate_vm_name(&req.name));
    if req.backend == BackendKind::Vz {
        check("apple", fluxvm_apple::validate_request(&req));
    }
    check("network", validate_netns_extras(&req));
    check("backend", validate_backend_support(&req));
    if !req.cdroms.is_empty() && req.backend != BackendKind::Qemu {
        check(
            "cdroms",
            Err(anyhow::anyhow!("cdroms requires backend qemu")),
        );
    }
    if local {
        if matches!(req.backend, BackendKind::Firecracker | BackendKind::FluxVm) {
            check(
                "kernel",
                cfg.guest_kernel(req.backend, req.kernel.as_deref())
                    .map(|_| ())
                    .map_err(anyhow::Error::msg),
            );
        }
        let name = req.image.to_string_lossy().into_owned();
        if !image_known(&name) {
            if !req.storage.is_ceph_rbd() {
                check("image", refuse_unresolved_image_name(&req.image));
            }
            // A catalog name is resolved to its file before the policy sees it, so only a path is checked here.
            check("policy", validate_policy(&req, cfg));
        }
    }
    out
}

/// Held from "is this name free" to the write that takes it, so two creates or renames cannot both take one name.
static NAMING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// A create, clone or rename onto a name another VM of the same tenant has (REST: 409).
#[derive(Debug)]
pub struct NameTaken {
    pub name: String,
    pub id: Uuid,
}

impl std::fmt::Display for NameTaken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "a VM named {:?} already exists ({})", self.name, self.id)
    }
}

impl std::error::Error for NameTaken {}

pub(crate) use fluxvm_core::model::validate_vm_name;

fn validate_label_key(key: &str) -> Result<()> {
    if key.is_empty()
        || key.len() > 63
        || !key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
    {
        bail!("invalid label key {key:?}: use 1-63 chars of [A-Za-z0-9._/-]");
    }
    Ok(())
}

/// VM label enabling scheduled snapshots: an interval like `3600`, `30m`,
/// `6h` or `1d`.
pub const SNAPSHOT_EVERY_LABEL: &str = "fluxvm.io/snapshot-every";
/// VM label: how many `auto-*` snapshots to retain (default 7).
pub const SNAPSHOT_KEEP_LABEL: &str = "fluxvm.io/snapshot-keep";
const DEFAULT_SNAPSHOT_KEEP: usize = 7;
const AUTO_SNAPSHOT_PREFIX: &str = "auto-";
/// Anything shorter would snapshot on nearly every reaper tick.
const MIN_SNAPSHOT_INTERVAL_SECS: u64 = 60;

fn parse_interval_secs(v: &str) -> Option<u64> {
    let v = v.trim();
    let (num, mult) = match v.char_indices().last()? {
        (i, 's') => (&v[..i], 1),
        (i, 'm') => (&v[..i], 60),
        (i, 'h') => (&v[..i], 3600),
        (i, 'd') => (&v[..i], 86400),
        _ => (v, 1),
    };
    num.parse::<u64>()
        .ok()?
        .checked_mul(mult)
        .filter(|s| *s >= MIN_SNAPSHOT_INTERVAL_SECS)
}

/// `(due, tags_to_prune)` for one VM's `auto-*` snapshots. Pruning keeps the
/// newest `keep`; manual snapshots are never touched.
fn snapshot_schedule_plan(
    snaps: &[fluxvm_core::model::VmSnapshotInfo],
    every_secs: u64,
    keep: usize,
    now: chrono::DateTime<Utc>,
) -> (bool, Vec<String>) {
    let mut auto: Vec<_> = snaps
        .iter()
        .filter(|s| s.tag.starts_with(AUTO_SNAPSHOT_PREFIX))
        .collect();
    auto.sort_by_key(|s| s.created_at);
    let due = auto
        .last()
        .and_then(|s| s.created_at)
        .is_none_or(|t| (now - t).num_seconds() >= every_secs as i64);
    let prune = auto
        .iter()
        .take(auto.len().saturating_sub(keep))
        .map(|s| s.tag.clone())
        .collect();
    (due, prune)
}

/// Whether a directory under `snapshots/` is a snapshot to list. A FluxVm
/// snapshot is published by renaming its `snap` metadata in last, so a
/// directory without it is a failed or still-running save, not a tag. Hidden
/// (`.`-prefixed) names are staging and are never listed. `snapshot-delete`
/// still removes such a leftover by name.
fn is_listable_snapshot_dir(backend: BackendKind, dir: &std::path::Path) -> bool {
    if dir
        .file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
    {
        return false;
    }
    backend != BackendKind::FluxVm || dir.join("snap").is_file()
}

fn dir_size(path: &std::path::Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

/// Cert/key files must exist; optionally under `policy.allowed_migration_tls_dirs`.
fn validate_migration_tls_spec(tls: &MigrationTlsSpec, cfg: &Config) -> Result<()> {
    for (label, path) in [
        ("ca_path", &tls.ca_path),
        ("cert_path", &tls.cert_path),
        ("key_path", &tls.key_path),
    ] {
        if !path.exists() {
            bail!("migration tls {label} does not exist: {}", path.display());
        }
        if let Some(dirs) = &cfg.policy.allowed_migration_tls_dirs {
            if !fluxvm_core::policy::image_within_allowed(path, dirs) {
                bail!(
                    "migration tls {label} {} is not under any policy allowed_migration_tls_dirs {:?}",
                    path.display(),
                    dirs
                );
            }
        }
    }
    Ok(())
}

fn validate_migration_receiver_request(
    req: &fluxvm_core::model::MigrationReceiverRequest,
    cfg: &Config,
) -> Result<()> {
    let listen = if req.listen_host.is_empty() {
        "0.0.0.0"
    } else {
        req.listen_host.as_str()
    };
    if let Some(allowed) = &cfg.policy.allowed_migration_bind_addresses {
        if !allowed.iter().any(|a| a == listen) {
            bail!(
                "migration listen_host {listen:?} is not in policy allowed_migration_bind_addresses {allowed:?}"
            );
        }
    }
    if let Some(tls) = &req.tls {
        validate_migration_tls_spec(tls, cfg)?;
    }
    if req.capabilities.multifd_channels == Some(0) {
        bail!("capabilities.multifd_channels must be >= 1 when set");
    }
    if let Some(c) = &req.capabilities.compression {
        c.validate()?;
        if c.algorithm != fluxvm_core::model::MigrationCompressionAlgorithm::None
            && req.capabilities.multifd_channels.unwrap_or(1) < 2
        {
            bail!("capabilities.compression needs capabilities.multifd_channels > 1");
        }
    }
    Ok(())
}

/// A name is not a path: an `image` without a `/` that is still a bare name after catalog and built-in resolution
/// named neither. Opening it would pick a file from the daemon's working directory, which is not where the caller is
/// and can lie outside what a client that only passes names means to allow.
fn refuse_unresolved_image_name(image: &std::path::Path) -> Result<()> {
    let name = image.to_string_lossy();
    if !name.is_empty() && !name.contains('/') && name != "." && name != ".." {
        bail!(
            "image {name:?} is not a catalog entry or a built-in image; to use a file, give its path (for example ./{name}). Built-in images: {}",
            fluxvm_image::builtin::names()
        );
    }
    Ok(())
}

/// Extra NICs next to a netns primary reach the VMM as inherited tap fds,
/// which only the QEMU backend accepts.
fn validate_netns_extras(req: &CreateVmRequest) -> Result<()> {
    if let NetworkSpec::Tap {
        netns: true, extra, ..
    } = &req.network
        && extra.iter().any(|n| !is_free_nic_slot(n))
        && req.backend != BackendKind::Qemu
    {
        bail!("extra NICs on a netns VM (network.netns=true) need backend qemu");
    }
    Ok(())
}

/// Why a backend has no QEMU guest agent, and what to use for the operation that needed it.
pub(crate) fn no_guest_agent_hint(backend: BackendKind) -> &'static str {
    match backend {
        BackendKind::FluxVm | BackendKind::Firecracker => {
            "the flux-vm and firecracker backends have no guest agent channel (qga is qemu and cloud-hypervisor only). \
             Use `fluxctl exec` (vsock agent) for commands; for a consistent disk use a snapshot, or freeze the VM \
             with the host cgroup freezer (`fluxctl freeze`, POST /v1/vms/{id}/freeze), which needs no guest agent"
        }
        _ => "this backend has no guest agent channel (qga is qemu and cloud-hypervisor only)",
    }
}

/// Create-time checks that a backend/option pair can ever work, so the caller is told before
/// anything is prepared (the same refusal at launch comes ~40 s later and as an Error phase).
fn validate_backend_support(req: &CreateVmRequest) -> Result<()> {
    if req.qga.as_ref().is_some_and(|q| q.enabled)
        && !matches!(
            req.backend,
            BackendKind::Qemu | BackendKind::CloudHypervisor
        )
    {
        bail!(
            "qga.enabled is not supported on backend {:?}: {}",
            req.backend,
            no_guest_agent_hint(req.backend)
        );
    }
    if matches!(req.backend, BackendKind::FluxVm | BackendKind::Firecracker)
        && matches!(req.network, NetworkSpec::User { .. })
    {
        bail!(
            "backend {:?} supports network.mode=none or tap (with network.netns=true for an isolated namespace); \
             network.mode=user is not available. Set network.mode to \"tap\" or \"none\"",
            req.backend
        );
    }
    if req.backend == BackendKind::CloudHypervisor && boots_ubuntu_with_hypervisor_fw(req) {
        bail!(
            "hypervisor-fw cannot boot the built-in {} image: its signed boot loader (shim) needs UEFI services this \
             firmware does not provide, and the guest stops before the kernel runs. Boot it with `kernel` and `initrd` \
             set to a Linux kernel, with EDK2 `firmware` (CLOUDHV.fd), or use the qemu backend",
            req.image.display()
        );
    }
    Ok(())
}

fn boots_ubuntu_with_hypervisor_fw(req: &CreateVmRequest) -> bool {
    let firmware = |p: &Option<std::path::PathBuf>| {
        p.as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("hypervisor-fw"))
    };
    req.image
        .to_str()
        .is_some_and(|i| i.starts_with("ubuntu-") && !i.contains('/'))
        && (firmware(&req.kernel) || firmware(&req.firmware))
}

/// A new `vz` Linux guest made from a built-in image without USB drivers gets no USB keyboard and pointer: it could not
/// use them, and with them its memory snapshots could not be restored. An explicit `apple.usb_input` is kept.
fn default_usb_input(cfg: &Config, req: &mut CreateVmRequest) {
    if req.backend != BackendKind::Vz || !fluxvm_image::builtin::lacks_usb_drivers(cfg, &req.image)
    {
        return;
    }
    let apple = req.apple.get_or_insert_with(Default::default);
    if apple.guest_os == fluxvm_core::model::AppleGuest::Linux && apple.usb_input.is_none() {
        apple.usb_input = Some(false);
    }
}

/// A built-in image is a stock cloud image: without a seed it boots as "localhost", and on `vz` never reports its
/// address. A request that gave no hostname, with or without other `cloud_init`, gets one naming the guest after the
/// VM. It adds no user or key.
fn default_builtin_cloud_init(cfg: &Config, req: &mut CreateVmRequest) {
    if req
        .cloud_init
        .as_ref()
        .is_some_and(|c| c.hostname.is_some())
        || !matches!(req.backend, BackendKind::Vz | BackendKind::Qemu)
        || !fluxvm_image::builtin::is_copy(cfg, &req.image)
        || req.apple.as_ref().is_some_and(|a| {
            a.guest_os != fluxvm_core::model::AppleGuest::Linux || a.init_config.is_some()
        })
    {
        return;
    }
    let name = guest_hostname(&req.name);
    req.cloud_init.get_or_insert_default().hostname = Some(name);
}

/// Why a VM with this network has no flow records at all, if it cannot have any.
fn no_flows_reason(network: &fluxvm_core::model::NetworkSpec) -> Option<&'static str> {
    use fluxvm_core::model::NetworkSpec;
    match network {
        NetworkSpec::None => {
            Some("this VM has no network (network.mode=none), so there are no flows to read")
        }
        NetworkSpec::User { .. } => Some(
            "this VM uses user-mode networking, which has no host interface to record flows on: \
             flows and `diagnose` need a tap or macvtap network",
        ),
        _ => None,
    }
}

/// Give a spec copied from another VM its new name. A cloud-init hostname that only repeated the old name (as typed, or as
/// the DNS label made of it) follows; one the owner chose is kept.
fn rename_copied_spec(req: &mut CreateVmRequest, old_name: &str, new_name: &str) {
    if let Some(ci) = req.cloud_init.as_mut()
        && let Some(host) = ci.hostname.as_deref()
        && (host == old_name || host == guest_hostname(old_name))
    {
        ci.hostname = Some(guest_hostname(new_name));
    }
    req.name = new_name.to_string();
}

/// A VM name as a DNS label.
fn guest_hostname(name: &str) -> String {
    let label: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(63)
        .collect();
    match label.trim_matches('-') {
        "" => "fluxvm".to_owned(),
        l => l.to_owned(),
    }
}

fn validate_policy(req: &CreateVmRequest, cfg: &Config) -> Result<()> {
    let p = &cfg.policy;
    if let Some(max) = p.max_vcpus {
        if req.vcpus > max {
            bail!(
                "request vcpus ({}) exceeds policy max_vcpus ({max})",
                req.vcpus
            );
        }
    }
    if let Some(max) = p.max_memory_mib {
        if req.memory_mib > max {
            bail!(
                "request memory_mib ({}) exceeds policy max_memory_mib ({max})",
                req.memory_mib
            );
        }
    }
    if let Some(max) = p.max_disk_gib {
        if let Some(disk) = req.disk_size_gib {
            if disk > max {
                bail!("request disk_size_gib ({disk}) exceeds policy max_disk_gib ({max})");
            }
        }
    }
    if let Some(max) = p.max_ttl_seconds {
        match req.ttl_seconds {
            Some(ttl) if ttl > max => {
                bail!("request ttl_seconds ({ttl}) exceeds policy max_ttl_seconds ({max})")
            }
            None => bail!(
                "policy requires ttl_seconds to be set (max_ttl_seconds={max}); unbounded VMs are not allowed"
            ),
            _ => {}
        }
    }
    if let Some(allowed) = &p.allowed_backends {
        if !allowed.contains(&req.backend) {
            bail!(
                "backend {:?} is not permitted by policy allowed_backends {:?}",
                req.backend,
                allowed
            );
        }
    }
    if let Some(dirs) = &p.allowed_image_dirs {
        if !fluxvm_core::policy::image_within_allowed(&req.image, dirs) {
            bail!(
                "image {} is not under any policy allowed_image_dirs {:?}",
                req.image.display(),
                dirs
            );
        }
        // A vz extra disk is a host file too: it must sit under the same directories (or be one of this host's
        // persistent volumes, `<state_dir>/volumes`), and a block device under /dev, as for a hot attach.
        if let Some(a) = &req.apple {
            let volumes = cfg.state_dir.join("volumes");
            let allowed = |path: &std::path::Path| {
                fluxvm_core::policy::image_within_allowed(path, dirs)
                    || fluxvm_core::policy::path_within(path, &volumes)
            };
            for d in &a.extra_disks {
                use fluxvm_core::model::AppleDiskKind;
                let ok = match d.kind {
                    AppleDiskKind::Image | AppleDiskKind::Overlay => {
                        allowed(d.path.as_path()) && d.overlay.as_deref().is_none_or(allowed)
                    }
                    AppleDiskKind::Block => {
                        fluxvm_core::policy::path_within(&d.path, std::path::Path::new("/dev"))
                    }
                    AppleDiskKind::Nbd => true,
                };
                if !ok {
                    bail!(
                        "extra disk {} is not under any policy allowed_image_dirs {:?} (or this host's volumes)",
                        d.path.display(),
                        dirs
                    );
                }
            }
        }
    }
    if let Some(modes) = &p.allowed_network_modes {
        let mode = match &req.network {
            fluxvm_core::model::NetworkSpec::None => "none",
            fluxvm_core::model::NetworkSpec::User { .. } => "user",
            fluxvm_core::model::NetworkSpec::Tap { .. } => "tap",
            fluxvm_core::model::NetworkSpec::Macvtap { .. } => "macvtap",
        };
        if !modes.iter().any(|m| m == mode) {
            bail!(
                "network mode '{mode}' is not permitted by policy allowed_network_modes {modes:?}"
            );
        }
    }
    if !p.allow_extra_args && !req.extra_args.is_empty() {
        bail!("policy forbids extra_args (set policy.allow_extra_args = true to permit)");
    }
    validate_cpu_template(req, cfg)?;
    Ok(())
}

/// Firecracker static CPU templates only — CH/QEMU/kvm have no FC-style ABI.
fn validate_cpu_template(req: &CreateVmRequest, cfg: &Config) -> Result<()> {
    let Some(ref t) = req.cpu_template else {
        return Ok(());
    };
    if t.trim().is_empty() {
        bail!(
            "cpu_template must be a non-empty Firecracker static template name (e.g. T2, T2A, C3)"
        );
    }
    match req.backend {
        BackendKind::Firecracker => Ok(()),
        BackendKind::FluxVm => match cfg.fluxvm_engine {
            fluxvm_core::config::FluxVmEngine::Firecracker => Ok(()),
            fluxvm_core::config::FluxVmEngine::Kvm => bail!(
                "cpu_template requires fluxvm_engine=firecracker (in-tree kvm has no FC CPU templates)"
            ),
        },
        other => bail!(
            "cpu_template is Firecracker-only (got backend {other:?}; Cloud Hypervisor/QEMU have no FC-style CPU templates)"
        ),
    }
}

/// Do not accept options that the native VMM would silently discard.
fn validate_native_kvm_profile(req: &CreateVmRequest, cfg: &Config) -> Result<()> {
    if req.backend != BackendKind::FluxVm
        || cfg.fluxvm_engine != fluxvm_core::config::FluxVmEngine::Kvm
    {
        return Ok(());
    }
    if req.firmware.is_some() || req.hyperv {
        bail!("in-tree KVM requires Linux direct kernel boot; UEFI and Hyper-V are unsupported");
    }
    if !req.shared_folders.is_empty() {
        bail!("in-tree KVM does not attach shared_folders yet");
    }
    if req.storage != StorageBackend::Default {
        bail!(
            "QEMU-free in-tree KVM provisioning currently requires storage=default (a cloned raw disk)"
        );
    }
    if req.max_vcpus.is_some_and(|max| max > req.vcpus) {
        bail!("in-tree KVM does not support live vCPU hotplug");
    }
    Ok(())
}

/// Aggregate per-tenant admission check -- see `Policy::tenants`'s own doc
/// comment for why this is a separate function from `validate_policy`
/// rather than folded into it: every check in `validate_policy` is a pure
/// function of the one incoming request, but this one needs to sum
/// resource usage across every *existing* VM the same tenant already
/// owns, which means it needs `existing_for_tenant` (already filtered by
/// the caller, see `VmManager::create`) rather than just `(req, cfg)`.
/// A no-op (`Ok(())`) when `req.tenant` is unset or has no matching
/// `[[policy.tenants]]` entry -- unrestricted by this mechanism, same
/// "absent means unrestricted" convention every other `Policy` field has.
///
/// Production create path uses `fluxvm_core::policy::enforce_tenant_totals`;
/// this helper remains for unit coverage of the same rules.
#[cfg(test)]
fn validate_tenant_policy(
    req: &CreateVmRequest,
    cfg: &Config,
    existing_for_tenant: &[VmRecord],
) -> Result<()> {
    let Some(tenant) = req.tenant.as_deref() else {
        return Ok(());
    };
    let Some(tp) = cfg.policy.tenants.iter().find(|t| t.tenant == tenant) else {
        return Ok(());
    };
    if let Some(max) = tp.max_vms_total {
        if existing_for_tenant.len() >= max {
            bail!("tenant '{tenant}' is already at max_vms_total ({max})");
        }
    }
    if let Some(max) = tp.max_vcpus_total {
        let used: u32 = existing_for_tenant
            .iter()
            .map(|v| v.request.vcpus as u32)
            .sum();
        if used.saturating_add(req.vcpus as u32) > max {
            bail!(
                "tenant '{tenant}' would exceed max_vcpus_total ({max}): {used} already used + {} requested",
                req.vcpus
            );
        }
    }
    if let Some(max) = tp.max_memory_mib_total {
        let used: u64 = existing_for_tenant
            .iter()
            .map(|v| v.request.memory_mib)
            .sum();
        if used.saturating_add(req.memory_mib) > max {
            bail!(
                "tenant '{tenant}' would exceed max_memory_mib_total ({max}): {used} already used + {} requested",
                req.memory_mib
            );
        }
    }
    Ok(())
}

/// Whether a VM recorded as running has lost its VMM.
pub(crate) async fn running_vmm_gone(vm: &VmRecord) -> bool {
    match vm.pid {
        // A Mac reuses pids after a reboot, so the process must also be this VM's runner.
        Some(pid) if vm.backend == BackendKind::Vz => !vmm_alive(vm, pid).await,
        Some(pid) => !process::process_alive(pid).await,
        None => false,
    }
}

/// True while `vm` is paused and the VMM that holds it is still there.
async fn paused_with_a_vmm(vm: &VmRecord) -> bool {
    match vm.pid {
        Some(pid) if vm.status == VmStatus::Paused => vmm_alive(vm, pid).await,
        _ => false,
    }
}

/// True while `vm`'s VMM is still the process recorded as `pid`. Every backend
/// names the VM's id, workspace or control socket on its command line.
pub(crate) async fn vmm_alive(vm: &VmRecord, pid: u32) -> bool {
    let mut needles = vec![vm.id.to_string(), vm.workspace.display().to_string()];
    needles.extend(vm.control_socket.iter().map(|s| s.display().to_string()));
    process::process_alive_matching(pid, &needles).await
}

fn has_lost_qmp_socket(vm: &VmRecord) -> bool {
    vm.error
        .as_deref()
        .is_some_and(|e| e.starts_with(fluxvm_qemu::QMP_SOCKET_LOST))
}

/// The report is about one QEMU process; it goes when that process does.
fn forget_lost_qmp_socket(vm: &mut VmRecord) {
    if has_lost_qmp_socket(vm) {
        vm.error = None;
    }
}

/// Stops a `virtiofsd`, `swtpm` or `qemu-storage-daemon` recorded for the VM in
/// `workspace`, unless its pid now belongs to a process that does not use it.
async fn terminate_sidecar(workspace: &std::path::Path, pid: u32) {
    let needle = format!("{}/", workspace.display());
    if process::process_alive_matching(pid, &[needle]).await {
        let _ = process::terminate_pid(pid).await;
    }
}

/// A VMM that did not join its scope before exec is still moved there, but
/// what it allocated before that stays charged to the daemon's cgroup.
fn warn_if_outside_scope(id: Uuid, pid: u32) {
    if !cfg!(target_os = "linux") {
        return;
    }
    let scope = fluxvm_cgroup::CgroupPath::for_vm(&id.to_string());
    let members = fs::read_to_string(scope.path().join("cgroup.procs")).unwrap_or_default();
    if !members.lines().any(|line| line == pid.to_string()) {
        tracing::warn!(
            vm = %id,
            pid,
            "the VMM did not start in its cgroup; memory it has already allocated is not counted or limited there"
        );
    }
}

pub struct VmManager {
    pub cfg: Config,
    pub store: Arc<Store>,
    pub pools: Arc<PoolStore>,
    /// One mutex per pool name, created on demand, so concurrent backfill
    /// triggers for the *same* pool (e.g. `create_pool` and a `claim` racing
    /// each other) serialize instead of both creating members past `size`;
    /// backfills for *different* pools still run fully in parallel.
    backfill_locks: AsyncMutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    /// Serializes catalog.json read-modify-write cycles — add/remove/
    /// rename/clone all load the whole file, mutate, and write it back, so
    /// two concurrent calls need to not interleave.
    catalog_lock: AsyncMutex<()>,
    /// Serializes templates.json read-modify-write within this process.
    template_lock: AsyncMutex<()>,
    /// Serializes the "is this volume already attached?" check with the VM
    /// record write in `create_sandbox`, so two creates cannot both claim one volume.
    sandbox_volume_lock: AsyncMutex<()>,
    /// Serialises GPU selection with the VM create that records it, so no GPU is handed out twice.
    sandbox_gpu_lock: AsyncMutex<()>,
    /// Serialises private-network address assignment with the VM record write that reserves it.
    vznet_lock: AsyncMutex<()>,
    /// Serialises the vz overlay-disk exclusivity check with the record write that claims the overlay file.
    vz_overlay_lock: AsyncMutex<()>,
    /// Last activity timestamps for AutoPause / wake-on-request (sandbox id → UTC).
    activity: AsyncMutex<HashMap<Uuid, chrono::DateTime<chrono::Utc>>>,
    /// A scheduled-snapshot pass can outlast a reaper tick (savevm is slow).
    scheduled_snapshots_busy: std::sync::atomic::AtomicBool,
    /// Listeners of native containers' published ports.
    pub(crate) container_ports: container_ports::ContainerPorts,
    pub(crate) container_egress: container_egress::ContainerEgress,
    microvm_egress: microvm_egress::MicrovmEgress,
}

impl VmManager {
    pub fn new(cfg: Config) -> Result<Arc<Self>> {
        cfg.ensure_dirs()?;
        let store = Arc::new(Store::load(&cfg.state_dir)?);
        let pools = Arc::new(PoolStore::load(&cfg.state_dir)?);
        events::init(&cfg.state_dir);
        audit::init(&cfg.state_dir);
        // Best-effort: delegating cgroup controllers needs to write under
        // /sys/fs/cgroup, which isn't available in every environment this
        // constructor runs in (e.g. an unprivileged `cargo test`) — a
        // failure here shouldn't block VmManager from doing everything
        // else, only resource-control/metrics for VMs it launches.
        // Linux only: macOS has no cgroups, and the warning would show on every `fluxctl` command there.
        #[cfg(target_os = "linux")]
        if let Err(e) = fluxvm_cgroup::ensure_delegation() {
            use std::os::unix::fs::MetadataExt;
            // Every `fluxctl` command builds a manager: an ordinary user who may not touch the slice is not warned.
            if std::fs::metadata("/proc/self").is_ok_and(|m| m.uid() != 0)
                && matches!(&e, fluxvm_cgroup::CgroupError::WriteFailed { source, .. } if source.kind() == std::io::ErrorKind::PermissionDenied)
            {
                tracing::debug!(error = %e, "cgroup controllers are not delegated to this user");
            } else {
                tracing::warn!(
                    error = %e,
                    "failed to delegate cgroup controllers — VM resource control/metrics will be unavailable. \
                     Run the daemon as a systemd unit with Delegate=yes (packaging/systemd/fluxvm.service) or as root; \
                     `fluxctl doctor` shows what is missing. Native containers are not affected: each runs as its own transient unit"
                );
            }
        }
        if let Err(e) = fluxvm_network::xdp::ensure(&cfg.sandbox.dataplane) {
            if cfg.sandbox.dataplane.xdp.required {
                return Err(e).context("initializing required FluxVM XDP guard");
            }
            tracing::warn!(error = %e, "FluxVM XDP guard unavailable; continuing without it");
        }
        Ok(Arc::new(Self {
            cfg,
            store,
            pools,
            backfill_locks: AsyncMutex::new(HashMap::new()),
            catalog_lock: AsyncMutex::new(()),
            template_lock: AsyncMutex::new(()),
            sandbox_volume_lock: AsyncMutex::new(()),
            sandbox_gpu_lock: AsyncMutex::new(()),
            vznet_lock: AsyncMutex::new(()),
            vz_overlay_lock: AsyncMutex::new(()),
            activity: AsyncMutex::new(HashMap::new()),
            scheduled_snapshots_busy: std::sync::atomic::AtomicBool::new(false),
            container_ports: Default::default(),
            container_egress: Default::default(),
            microvm_egress: Default::default(),
        }))
    }

    /// Record sandbox activity (resets AutoPause idle timer).
    pub async fn touch_activity(&self, id: Uuid) {
        self.activity.lock().await.insert(id, chrono::Utc::now());
    }

    pub async fn last_activity(&self, id: Uuid) -> Option<chrono::DateTime<chrono::Utc>> {
        self.activity.lock().await.get(&id).copied()
    }

    /// Resume a paused FluxVm sandbox if needed, then mark activity.
    pub async fn ensure_running_for_request(self: &Arc<Self>, id: Uuid) -> Result<VmRecord> {
        let mut vm = self.get(id).await?;
        if vm.status == VmStatus::Paused {
            vm = self.resume(id).await.context("AutoResume on request")?;
        } else if crate::sandbox_density::is_hibernated(&vm) {
            vm = self
                .wake_sandbox(id)
                .await
                .context("waking hibernated sandbox")?;
        }
        self.touch_activity(id).await;
        Ok(vm)
    }

    /// Register a new image catalog entry — see `fluxvm_image::catalog::add_entry`.
    pub async fn add_catalog_entry(
        &self,
        name: String,
        source: String,
        format: String,
    ) -> Result<fluxvm_image::catalog::CatalogEntry> {
        let _guard = self.catalog_lock.lock().await;
        fluxvm_image::catalog::add_entry(&self.cfg, name, source, format).await
    }

    /// Remove an image catalog entry — see `fluxvm_image::catalog::remove_entry`.
    pub async fn remove_catalog_entry(&self, name: &str) -> Result<()> {
        let _guard = self.catalog_lock.lock().await;
        fluxvm_image::catalog::remove_entry(&self.cfg, name)
    }

    /// Rename an image catalog entry — see `fluxvm_image::catalog::rename_entry`.
    pub async fn rename_catalog_entry(
        &self,
        name: &str,
        new_name: &str,
    ) -> Result<fluxvm_image::catalog::CatalogEntry> {
        let _guard = self.catalog_lock.lock().await;
        fluxvm_image::catalog::rename_entry(&self.cfg, name, new_name)
    }

    /// Clone an image catalog entry under a new name — see `fluxvm_image::catalog::clone_entry`.
    pub async fn clone_catalog_entry(
        &self,
        name: &str,
        target_name: &str,
    ) -> Result<fluxvm_image::catalog::CatalogEntry> {
        let _guard = self.catalog_lock.lock().await;
        fluxvm_image::catalog::clone_entry(&self.cfg, name, target_name)
    }

    /// Export a catalog entry's resolved file to `dest` — see `fluxvm_image::catalog::export_entry`.
    pub async fn export_catalog_entry(&self, name: &str, dest: &std::path::Path) -> Result<()> {
        // No write to catalog.json here, but still serialized against
        // add/remove/rename/clone so a concurrent rename can't yank the
        // entry out from under an in-flight export's lookup.
        let _guard = self.catalog_lock.lock().await;
        fluxvm_image::catalog::export_entry(&self.cfg, name, dest).await
    }

    /// Toggle a catalog entry's read-only flag — see `fluxvm_image::catalog::set_read_only`.
    pub async fn set_catalog_read_only(
        &self,
        name: &str,
        read_only: bool,
    ) -> Result<fluxvm_image::catalog::CatalogEntry> {
        let _guard = self.catalog_lock.lock().await;
        fluxvm_image::catalog::set_read_only(&self.cfg, name, read_only)
    }

    /// Remove orphaned cached downloads — see `fluxvm_image::catalog::clean_downloads`.
    pub async fn clean_catalog_downloads(&self) -> Result<Vec<String>> {
        let _guard = self.catalog_lock.lock().await;
        fluxvm_image::catalog::clean_downloads(&self.cfg)
    }

    /// Pull an OCI image (`platform`: `linux/arm64` by default, or `linux/amd64`) and build its `vz` sandbox rootfs (cached
    /// by manifest digest).
    pub async fn oci_pull(
        &self,
        reference: &str,
        platform: Option<&str>,
    ) -> Result<oci_images::OciImageEntry> {
        let arch = platform
            .map(fluxvm_image::oci_registry::Arch::parse)
            .transpose()?
            .unwrap_or_default();
        let image = oci_images::pull(&self.cfg, reference, arch).await?;
        oci_images::ensure_rootfs(&self.cfg, &image).await?;
        oci_images::find(&self.cfg, &image.manifest_digest)
    }

    /// A folder under the state dir for an uploaded image archive (not `/tmp`, which can be a small tmpfs).
    pub fn oci_scratch_dir(&self) -> Result<std::path::PathBuf> {
        let dir = self.cfg.state_dir.join("oci").join("tmp");
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        Ok(dir)
    }

    /// `docker load`: store the images of a `docker save` archive and index their tags, so creating one by tag needs no registry.
    pub async fn oci_load(
        &self,
        archive: std::path::PathBuf,
    ) -> Result<Vec<fluxvm_image::image_load::Loaded>> {
        let store = fluxvm_image::oci_registry::BlobStore::for_state_dir(&self.cfg.state_dir);
        tokio::task::spawn_blocking(move || {
            fluxvm_image::image_load::load_archive(&store, &archive)
        })
        .await
        .context("image load worker panicked")?
    }

    pub fn oci_list(&self) -> Result<Vec<oci_images::OciImageEntry>> {
        oci_images::list(&self.cfg)
    }

    /// Remove one cached OCI rootfs (by digest, 12+ hex prefix, or reference). Running sandboxes keep their clones.
    pub fn oci_remove(&self, what: &str) -> Result<oci_images::OciImageEntry> {
        oci_images::remove(&self.cfg, what)
    }

    /// Remove cached OCI rootfs images no sandbox was booted from, and blobs nothing needs.
    pub async fn oci_prune(&self) -> Result<oci_images::OciPruneReport> {
        let in_use = self
            .list()
            .await
            .into_iter()
            .filter_map(|v| v.labels.get(oci_images::OCI_LABEL).cloned())
            .collect();
        oci_images::prune(&self.cfg, &in_use)
    }

    /// One catalog entry with signature verification, or an error if missing.
    pub async fn get_catalog_entry(
        &self,
        name: &str,
    ) -> Result<fluxvm_image::catalog::CatalogListEntry> {
        let entries = fluxvm_image::catalog::list_with_verification(&self.cfg)?;
        entries
            .into_iter()
            .find(|e| e.entry.name == name)
            .with_context(|| format!("catalog entry {name:?} not found"))
    }

    fn autostart_dir(&self) -> std::path::PathBuf {
        self.cfg.state_dir.join("autostart")
    }

    /// Mark a VM to be started when `fluxctl serve` boots (machinectl `enable`).
    pub async fn enable(&self, id: Uuid) -> Result<()> {
        self.get(id).await?;
        let dir = self.autostart_dir();
        fs::create_dir_all(&dir)?;
        fs::write(dir.join(id.to_string()), b"")?;
        Ok(())
    }

    /// Clear the autostart mark (machinectl `disable`).
    pub async fn disable(&self, id: Uuid) -> Result<()> {
        self.get(id).await?;
        let path = self.autostart_dir().join(id.to_string());
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e).with_context(|| format!("removing {}", path.display())),
        }
    }

    /// Whether `enable` has marked this VM for autostart.
    pub async fn is_enabled(&self, id: Uuid) -> bool {
        self.autostart_dir().join(id.to_string()).exists()
    }

    /// Start every Stopped VM that was `enable`d. Called from `fluxctl serve`.
    pub async fn start_autostart_vms(self: &Arc<Self>) {
        let dir = self.autostart_dir();
        let Ok(entries) = fs::read_dir(&dir) else {
            return;
        };
        for ent in entries.flatten() {
            let name = ent.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let Ok(id) = Uuid::parse_str(name) else {
                continue;
            };
            match self.get(id).await {
                Ok(vm)
                    if vm.request.run_strategy
                        == Some(fluxvm_core::lifecycle::RunStrategy::Halted) =>
                {
                    tracing::info!(%id, "autostart skipped: run_strategy is Halted");
                }
                Ok(vm) if vm.status == VmStatus::Stopped => {
                    if let Err(e) = self.start(id).await {
                        tracing::warn!(%id, error = %e, "autostart failed");
                    } else {
                        tracing::info!(%id, "autostarted enabled VM");
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(%id, error = %e, "autostart: VM missing; clearing enable mark");
                    let _ = fs::remove_file(dir.join(id.to_string()));
                }
            }
        }
    }

    /// The VM's cgroup, made before its VMM is spawned so that the VMM can
    /// join it before exec, with the memory limit already in place. `None`
    /// when it cannot be made; [`Self::attach_cgroup`] then says why.
    fn prepare_scope(
        &self,
        id: Uuid,
        backend: BackendKind,
        memory_mib: u64,
    ) -> Option<fluxvm_cgroup::PendingScope> {
        if !cfg!(target_os = "linux") || backend == BackendKind::Vz {
            return None;
        }
        let scope = fluxvm_cgroup::PendingScope::create(&id.to_string()).ok()?;
        if self.cfg.policy.memory_max_equals_guest {
            self.limit_to_guest_memory(id, scope.path(), memory_mib);
        }
        Some(scope)
    }

    fn limit_to_guest_memory(&self, id: Uuid, cgroup: &std::path::Path, memory_mib: u64) {
        let bytes = memory_mib.saturating_mul(1024 * 1024);
        if let Err(e) = fluxvm_cgroup::MemoryController::new(cgroup.to_path_buf()).set_max(bytes) {
            tracing::warn!(vm = %id, error = %e, "policy memory_max_equals_guest apply failed");
        }
    }

    /// Create the VM's cgroup and migrate `pid` into it, storing the
    /// resulting path on `record`. A VMM spawned with
    /// [`Self::prepare_scope`]'s path is in it already. Best-effort and non-fatal: a VM whose
    /// cgroup setup fails still runs — it just can't be resource-controlled
    /// or have its metrics read later (`set_resources`/`freeze`/`metrics`/
    /// `pressure` all report a clear "no cgroup" error rather than a
    /// confusing failure deeper in the cgroupfs).
    fn attach_cgroup(&self, id: Uuid, pid: u32, record: &mut VmRecord, vfio_devices: &[String]) {
        // cgroups are a Linux feature; the Apple backend's runner is an ordinary macOS process.
        if record.backend == BackendKind::Vz {
            return;
        }
        warn_if_outside_scope(id, pid);
        match fluxvm_cgroup::CgroupManager::create_and_migrate(&id.to_string(), pid) {
            Ok(mgr) => {
                let cgroup_path = mgr.path().to_path_buf();
                record.cgroup_path = Some(cgroup_path.clone());
                // FC1: optional host oversubscription defaults from [policy].
                if let Some(pct) = self.cfg.policy.default_cpu_quota_percent {
                    if let Err(e) = mgr
                        .cpu()
                        .set_max(&fluxvm_cgroup::CpuMax::from_percent(pct as u64))
                    {
                        tracing::warn!(vm = %id, error = %e, "policy default_cpu_quota_percent apply failed");
                    }
                }
                if self.cfg.policy.memory_max_equals_guest {
                    self.limit_to_guest_memory(id, &cgroup_path, record.request.memory_mib);
                }
                // Sentinel Set 7S: device-cgroup + outbound-IP hardening for
                // the QEMU process, layered on the cgroup we just created.
                // Best-effort like the cgroup creation above it — a failure
                // here means this VM runs without the extra hardening, not
                // that it fails to launch at all.
                if self.cfg.sandbox.dataplane.mode != fluxvm_core::config::DataplaneMode::Legacy {
                    if let Err(e) = fluxvm_network::qemu_cgroup::attach(
                        &self.cfg.sandbox.dataplane,
                        id,
                        &cgroup_path,
                        vfio_devices,
                        &qemu_disk_paths(record),
                        &self.qemu_egress_for_start(id, record),
                    ) {
                        tracing::warn!(vm = %id, error = %e, "Set 7S QEMU cgroup hardening attach failed");
                    }
                }
            }
            Err(e) => {
                tracing::warn!(vm = %id, error = %e, "failed to create cgroup for VM — resource control/metrics unavailable for it")
            }
        }
    }

    /// Pins a QEMU VM's vCPU threads to the host CPUs of the NUMA nodes in
    /// `req.numa` (or legacy `numa_node`). Best-effort like `attach_cgroup`:
    /// guest memory binding is already enforced by QEMU at launch, and
    /// `GET /v1/vms/{id}/numa` reports the affinity actually in effect.
    async fn pin_numa_vcpus(&self, id: Uuid, req: &CreateVmRequest, qmp_socket: &std::path::Path) {
        if req.backend != BackendKind::Qemu {
            return;
        }
        let plan = fluxvm_qemu::numa::plan(req);
        if plan.is_empty() {
            return;
        }
        match fluxvm_qemu::numa::pin_vcpus(
            qmp_socket,
            &plan,
            std::path::Path::new("/sys"),
            std::time::Duration::from_secs(15),
        )
        .await
        {
            Ok(applied) => {
                tracing::info!(vm = %id, vcpus = applied.len(), "pinned vCPU threads to host NUMA nodes")
            }
            Err(e) => {
                tracing::warn!(vm = %id, error = %e, "vCPU NUMA pinning failed; guest memory is still bound")
            }
        }
    }

    /// Live NUMA placement of a running QEMU VM.
    pub async fn numa_status(&self, id: Uuid) -> Result<fluxvm_core::model::VmNumaStatus> {
        let vm = self.get(id).await?;
        if vm.backend != BackendKind::Qemu {
            bail!("NUMA status requires backend qemu");
        }
        let pid = match (vm.status, vm.pid) {
            (VmStatus::Running | VmStatus::Paused, Some(pid)) => pid,
            _ => bail!("VM is not running"),
        };
        let plan = fluxvm_qemu::numa::plan(&vm.request);
        fluxvm_qemu::numa::status(
            &fluxvm_qemu::live_qmp_socket(&vm).await?,
            pid,
            &plan,
            std::time::Duration::from_secs(10),
        )
        .await
    }

    /// `req.cloud_init` with a mount runcmd appended per `req.shared_folders`
    /// entry — writing a real `/etc/fstab` line (not just a one-shot `mount`
    /// command) so the share keeps working across a later stop/start, since
    /// cloud-init's own `runcmd` module only replays on a *new* instance-id,
    /// not a relaunch of the same VM (see `VmManager::start`'s doc comment).
    /// `Some` even when the caller passed no `cloud_init` at all, as long as
    /// there's at least one share to mount — otherwise the share would be
    /// attached to the guest but never actually reachable inside it.
    fn effective_cloud_init(req: &CreateVmRequest) -> Option<CloudInitSpec> {
        if req.backend == BackendKind::Vz {
            // Shares need the in-guest mount, and self-control / host_gpu their relays, so they imply a
            // cloud-init even when the caller gave none.
            let self_control = req.apple.as_ref().is_some_and(|a| a.self_control);
            let host_gpu = req.apple.as_ref().is_some_and(|a| a.host_gpu);
            // Rosetta sets itself up in a Linux guest that boots its own distribution.
            let rosetta = req
                .apple
                .as_ref()
                .is_some_and(|a| a.rosetta && a.init_config.is_none());
            // So does the in-guest side of the egress proxy: a guest with no card has no other way out.
            let egress = req
                .apple
                .as_ref()
                .is_some_and(|a| !a.egress_allow.is_empty() && a.init_config.is_none());
            let ci = match (
                &req.cloud_init,
                req.shared_folders.is_empty() && !self_control && !host_gpu && !rosetta && !egress,
            ) {
                (None, true) => return None,
                (ci, _) => ci.clone().unwrap_or_default(),
            };
            let mut ci = fluxvm_apple::with_shared_folder_mounts(
                fluxvm_apple::with_guest_reporting(ci),
                &req.shared_folders,
            );
            if self_control {
                ci = fluxvm_apple::with_self_control_forwarder(ci);
            }
            if host_gpu {
                ci = fluxvm_apple::with_host_gpu_forwarder(ci);
            }
            if rosetta {
                ci = fluxvm_apple::with_rosetta_setup(ci);
            }
            if egress {
                ci = fluxvm_apple::with_egress_forwarder(ci);
            }
            return Some(ci);
        }
        let vnet = req.network.vnet().is_some();
        if req.shared_folders.is_empty() && !vnet {
            return req.cloud_init.clone();
        }
        let mut ci = req.cloud_init.clone().unwrap_or_default();
        if vnet {
            // The address is fixed by the virtual network, and Geneve needs the smaller MTU.
            ci.static_network = true;
            ci.mtu = Some(fluxvm_network::vnet::GUEST_MTU as u16);
        }
        if req.shared_folders.is_empty() {
            return Some(ci);
        }
        if req.backend == BackendKind::Firecracker {
            // Firecracker has no virtio-fs: shares are packed to ext4 and
            // attached as secondary virtio-block drives. Drive order is
            // root (vda), cloud-init seed (vdb — always present when this
            // function returns Some), then share0… as vdc+.
            let mut vd_idx = 2u8;
            for share in &req.shared_folders {
                let path = &share.guest_path;
                let dev = format!("/dev/vd{}", (b'a' + vd_idx) as char);
                let opts = if share.read_only { "ro" } else { "defaults" };
                ci.runcmd.push(format!("mkdir -p {path}"));
                ci.runcmd.push(format!(
                    "grep -qF ' {path} ' /etc/fstab || echo '{dev} {path} ext4 {opts} 0 0' >> /etc/fstab"
                ));
                ci.runcmd
                    .push(format!("mount {path} || mount {dev} {path}"));
                vd_idx = vd_idx.saturating_add(1);
            }
            return Some(ci);
        }
        for (i, share) in req.shared_folders.iter().enumerate() {
            let tag = format!("fs{i}");
            let path = &share.guest_path;
            // Host virtiofsd (rust-vmm) has no --readonly; enforce RO in-guest.
            let opts = if share.read_only { "ro" } else { "defaults" };
            ci.runcmd.push(format!("mkdir -p {path}"));
            ci.runcmd.push(format!(
                "grep -qF ' {path} ' /etc/fstab || echo '{tag} {path} virtiofs {opts} 0 0' >> /etc/fstab"
            ));
            ci.runcmd.push(format!("mount {path}"));
        }
        Some(ci)
    }

    fn cgroup_manager(&self, vm: &VmRecord) -> Result<fluxvm_cgroup::CgroupManager> {
        if !cfg!(target_os = "linux") {
            bail!(
                "freeze, resource limits and cgroup statistics need Linux cgroups, which this host does not have \
                 (`fluxctl pause` stops a VM's CPUs on any host)"
            );
        }
        let path = vm.cgroup_path.clone().with_context(|| {
            format!(
                "VM {} has no cgroup (not running, or cgroup setup failed at launch)",
                vm.id
            )
        })?;
        Ok(fluxvm_cgroup::CgroupManager::from_path(path)?)
    }

    /// Apply a partial set of cgroup v2 resource-control settings — only
    /// the fields set in `patch` are touched.
    pub async fn set_resources(
        &self,
        id: Uuid,
        patch: fluxvm_core::model::ResourcePatch,
    ) -> Result<()> {
        let vm = self.get(id).await?;
        let mgr = self.cgroup_manager(&vm)?;
        if let Some(percent) = patch.cpu_quota_percent {
            mgr.cpu()
                .set_max(&fluxvm_cgroup::CpuMax::from_percent(percent as u64))?;
        }
        if let Some(bytes) = patch.memory_max_bytes {
            mgr.memory().set_max(bytes)?;
        }
        if let Some(weight) = patch.io_weight {
            mgr.io().set_weight(weight as u64)?;
        }
        if let Some(max) = patch.pids_max {
            mgr.pids().set_max(max)?;
        }
        if let Some(cpus) = &patch.cpuset_cpus {
            mgr.cpuset().set_cpus(cpus)?;
        }
        Ok(())
    }

    /// Hot-add `add_vcpus` vCPUs to a running VM without a reboot -- QEMU
    /// and Cloud Hypervisor only, Firecracker still has no hotplug support
    /// in this codebase. Bounded by the `max_vcpus` headroom reserved at
    /// creation (`CreateVmRequest::max_vcpus`); fails clearly once that
    /// headroom is exhausted rather than silently no-op'ing.
    pub async fn hotplug_cpu(&self, id: Uuid, add_vcpus: u8) -> Result<u8> {
        let vm = self.get(id).await?;
        fluxvm_core::security::check_operation(
            vm.requested_security_profile,
            fluxvm_core::security::VmOperation::HotplugCpu,
        )?;
        let vcpus = match vm.backend {
            BackendKind::Qemu => fluxvm_qemu::hotplug_cpu(&self.cfg, &vm, add_vcpus).await?,
            BackendKind::CloudHypervisor => {
                fluxvm_cloud_hypervisor::hotplug_cpu(&self.cfg, &vm, add_vcpus).await?
            }
            other => bail!("CPU hotplug is not supported for backend {other:?}"),
        };
        self.record_hotplugged_size(id, Some(vcpus), None).await?;
        Ok(vcpus)
    }

    /// Record a hot-added size as live-only labels (the next boot uses the
    /// requested size again). The hot-added devices differ from a cold boot,
    /// so the VM is not live-migratable until it is restarted.
    async fn record_hotplugged_size(
        &self,
        id: Uuid,
        vcpus: Option<u8>,
        memory_mib: Option<u64>,
    ) -> Result<()> {
        let mut vm = self.get(id).await?;
        if let Some(v) = vcpus.filter(|v| *v > 0) {
            vm.labels
                .insert(live_migration::LIVE_VCPUS_LABEL.into(), v.to_string());
        }
        if let Some(m) = memory_mib.filter(|m| *m > 0) {
            vm.labels
                .insert(live_migration::LIVE_MEMORY_LABEL.into(), m.to_string());
        }
        vm.labels
            .insert(live_migration::HOTPLUGGED_LABEL.into(), "true".into());
        self.store.update(vm).await
    }

    /// Hot-add `add_memory_mib` MiB of RAM to a running VM without a
    /// reboot -- QEMU and Cloud Hypervisor only, same backend restriction
    /// as `hotplug_cpu`. Returns the VM's new total live memory.
    pub async fn hotplug_memory(&self, id: Uuid, add_memory_mib: u64) -> Result<u64> {
        let vm = self.get(id).await?;
        fluxvm_core::security::check_operation(
            vm.requested_security_profile,
            fluxvm_core::security::VmOperation::HotplugMemory,
        )?;
        let total = match vm.backend {
            BackendKind::Qemu => {
                fluxvm_qemu::hotplug_memory(&self.cfg, &vm, add_memory_mib).await?
            }
            BackendKind::CloudHypervisor => {
                fluxvm_cloud_hypervisor::hotplug_memory(&self.cfg, &vm, add_memory_mib).await?
            }
            other => bail!("memory hotplug is not supported for backend {other:?}"),
        };
        self.record_hotplugged_size(id, None, Some(total)).await?;
        Ok(total)
    }

    /// Hot-add a virtio-net NIC on `bridge`. QEMU only. The TAP is recorded
    /// on the VM's `NetworkSpec` so stop/delete removes it. Warm-pool
    /// templates should boot with `network.mode=none` so `hotplug-pcie-0`
    /// is free; later calls fill `extra`.
    pub async fn hotplug_nic(&self, id: Uuid, bridge: String, mac: Option<String>) -> Result<()> {
        let mut vm = self.get(id).await?;
        fluxvm_core::security::check_operation(
            vm.requested_security_profile,
            fluxvm_core::security::VmOperation::HotplugNic,
        )?;
        if vm.backend != BackendKind::Qemu {
            bail!("NIC hotplug is supported for the QEMU backend only");
        }
        if matches!(
            vm.request.network,
            NetworkSpec::User { .. } | NetworkSpec::Macvtap { .. }
        ) {
            bail!(
                "NIC hotplug requires network.mode=none (warm-pool template) or tap; \
                 user/macvtap already occupies the primary NIC"
            );
        }
        if vm.request.network.vnet().is_some() {
            bail!("NIC hotplug is not supported next to a virtual network NIC");
        }
        let in_netns = matches!(vm.request.network, NetworkSpec::Tap { netns: true, .. });
        let index = vm_nic_hotplug_index(&vm);
        if index >= 4 {
            bail!("NIC hotplug headroom exhausted (4 PCIe root ports reserved at boot)");
        }
        let tap = format!("hn{index}{}", &id.simple().to_string()[..6]);
        fluxvm_network::add_bridge_tap(&tap, &bridge)
            .await
            .context("creating hotplug TAP")?;
        // A claimed Secure Containers VM carries its Pod's UID; attach the dataplane with that identity, as
        // the cold create path does, so Pod-scoped network policy applies to it.
        if let Some(uid) = vm.request.pod_uid.as_deref() {
            let (cfg, tap_name, uid) = (self.cfg.clone(), tap.clone(), uid.to_string());
            let applied = tokio::task::spawn_blocking(move || {
                fluxvm_network::dataplane::apply_sandbox_policy(
                    &cfg,
                    id,
                    Some(&tap_name),
                    None,
                    &[],
                    Some(&uid),
                )
            })
            .await
            .context("dataplane apply panicked")?;
            if let Err(e) = applied {
                let _ = fluxvm_network::cleanup_tap(&tap).await;
                return Err(e).context("applying the VM dataplane for the hotplugged NIC");
            }
        }
        // QEMU runs inside the VM's netns there and can't open a host tap by name.
        let plugged = if in_netns {
            match fluxvm_network::direct::open_host_tap(&tap) {
                Ok(fd) => {
                    let r = fluxvm_qemu::hotplug_nic_fd(&vm, fd, mac.as_deref(), index).await;
                    fluxvm_core::process::close_fd(fd);
                    r
                }
                Err(e) => Err(e),
            }
        } else {
            fluxvm_qemu::hotplug_nic(&vm, &tap, mac.as_deref(), index).await
        };
        if let Err(e) = plugged {
            let _ = fluxvm_network::cleanup_tap(&tap).await;
            return Err(e);
        }
        record_hotplugged_nic(&mut vm, tap, bridge, mac);
        self.store.update(vm).await?;
        Ok(())
    }

    /// Makes the VM's user-mode port forwards equal `desired`. On a running QEMU guest the difference
    /// is applied live (`hostfwd_remove` then `hostfwd_add`); either way the new list is recorded on the
    /// VM, so a stop/start (which reuses the recorded network) keeps it. A failure part-way rolls the
    /// live guest back to the forwards it had.
    pub async fn set_port_forwards(
        &self,
        id: Uuid,
        desired: Vec<fluxvm_core::model::PortForward>,
    ) -> Result<fluxvm_core::model::SetForwardsResult> {
        let mut vm = self.get(id).await?;
        if vm.backend != BackendKind::Qemu {
            bail!("port forward changes are supported for the QEMU backend only");
        }
        let NetworkSpec::User { forwards } = &vm.request.network else {
            bail!("port forwards exist only with network.mode=user");
        };
        let (remove, add) = diff_forwards(forwards, &desired);
        let live = vm.status == VmStatus::Running;
        if live {
            let mut removed_ok: Vec<&fluxvm_core::model::PortForward> = Vec::new();
            let mut added_ok: Vec<&fluxvm_core::model::PortForward> = Vec::new();
            let mut failure = None;
            for f in &remove {
                match fluxvm_qemu::set_hostfwd(&vm, f, false).await {
                    Ok(()) => removed_ok.push(f),
                    Err(e) => {
                        failure = Some(e);
                        break;
                    }
                }
            }
            if failure.is_none() {
                for f in &add {
                    match fluxvm_qemu::set_hostfwd(&vm, f, true).await {
                        Ok(()) => added_ok.push(f),
                        Err(e) => {
                            failure = Some(e);
                            break;
                        }
                    }
                }
            }
            if let Some(e) = failure {
                for f in added_ok {
                    let _ = fluxvm_qemu::set_hostfwd(&vm, f, false).await;
                }
                for f in removed_ok {
                    let _ = fluxvm_qemu::set_hostfwd(&vm, f, true).await;
                }
                return Err(e).context("applying port forwards (rolled back)");
            }
        }
        let (n_added, n_removed) = (add.len(), remove.len());
        if let NetworkSpec::User { forwards } = &mut vm.request.network {
            *forwards = desired;
        }
        self.store.update(vm).await?;
        audit_event(
            "vm.forwards.set",
            &[
                ("vm_id", &id.to_string()),
                ("added", &n_added.to_string()),
                ("removed", &n_removed.to_string()),
                ("live", &live.to_string()),
            ],
        );
        Ok(fluxvm_core::model::SetForwardsResult {
            added: n_added,
            removed: n_removed,
            applied_live: live,
        })
    }

    /// Hot-removes an extra bridged NIC (by MAC or tap name) from a running
    /// QEMU VM and deletes its TAP. Its slot stays reserved as an empty
    /// entry unless it was the last one, so the other NICs keep their PCIe
    /// ports across restarts.
    pub async fn unplug_nic(
        &self,
        id: Uuid,
        req: &fluxvm_core::model::UnplugNicRequest,
    ) -> Result<()> {
        let mut vm = self.get(id).await?;
        fluxvm_core::security::check_operation(
            vm.requested_security_profile,
            fluxvm_core::security::VmOperation::HotplugNic,
        )?;
        if vm.backend != BackendKind::Qemu {
            bail!("NIC unplug is supported for the QEMU backend only");
        }
        if vm.status != VmStatus::Running {
            bail!("NIC unplug needs a running VM (status is {:?})", vm.status);
        }
        let NetworkSpec::Tap {
            tap_name,
            mac,
            extra,
            ..
        } = &mut vm.request.network
        else {
            bail!("VM has no tap NICs to unplug");
        };
        let Some(pos) = extra
            .iter()
            .position(|n| req.matches(n.mac.as_deref(), n.tap_name.as_deref()))
        else {
            if req.matches(
                mac.as_deref(),
                tap_name.as_deref().or(vm.tap_name.as_deref()),
            ) {
                bail!("the primary NIC can't be hot-removed; only extra NICs can");
            }
            bail!("no extra NIC matches {req:?}");
        };
        if extra[pos].direct.is_some() {
            bail!("direct (Pod-owned) NICs are removed with their sandbox, not unplugged");
        }
        let tap = extra[pos].tap_name.clone().unwrap_or_default();
        let index = u8::try_from(pos + 1).context("NIC index overflow")?;
        fluxvm_qemu::unplug_nic(&vm, index).await?;
        if let Err(e) = fluxvm_network::cleanup_tap(&tap).await {
            tracing::warn!(vm = %id, tap, "removing unplugged TAP failed: {e:#}");
        }
        free_nic_slot(&mut vm, pos);
        self.store.update(vm).await?;
        audit_event(
            "vm.nic.unplug",
            &[("vm_id", &id.to_string()), ("tap", &tap)],
        );
        Ok(())
    }

    /// Hot-adds the VM's primary NIC on a bridge-less direct attach (the warm-pool counterpart of
    /// creating a direct VM): the daemon creates the tap (inside the outer device's netns when one
    /// is given), records the wiring and applies the dataplane FIRST -- a direct tap has no bridge,
    /// so without the redirect it carries nothing -- and only then hands the tap to QEMU, as a
    /// descriptor when it lives in another netns. Any failure removes what was created.
    pub async fn hotplug_direct_nic(
        &self,
        id: Uuid,
        direct: fluxvm_core::model::DirectSpec,
        mac: Option<String>,
    ) -> Result<()> {
        let mut vm = self.get(id).await?;
        fluxvm_core::security::check_operation(
            vm.requested_security_profile,
            fluxvm_core::security::VmOperation::HotplugNic,
        )?;
        let prepared = plug_direct_nic(&self.cfg, &vm, direct, mac).await?;
        vm.request.network = prepared.spec.clone();
        vm.tap_name = prepared.tap_name.clone();
        self.store.update(vm).await?;
        Ok(())
    }

    /// Drops the persisted `pod_uid` -> eBPF `pod_id` mapping of a deleted VM so the store does not grow
    /// for the node's lifetime (it was minted for every Secure Containers Pod and never released). Skipped
    /// while another VM still carries the same Pod UID -- a Pod's failed sandbox create is retried on a new
    /// VM, which may already be running when the old one's delete finishes -- because releasing the id would
    /// let a different Pod be minted the same one.
    async fn release_pod_identity(&self, deleted: Uuid, uid: &str) {
        if self
            .list()
            .await
            .iter()
            .any(|v| v.id != deleted && v.request.pod_uid.as_deref() == Some(uid))
        {
            return;
        }
        let (cfg, uid) = (self.cfg.clone(), uid.to_string());
        let released =
            tokio::task::spawn_blocking(move || fluxvm_network::pod_identity::forget(&cfg, &uid))
                .await;
        if !matches!(released, Ok(Ok(()))) {
            tracing::warn!(vm = %deleted, "releasing the Pod identity failed: {released:?}");
        }
    }

    /// Hot-adds a virtiofs share serving `host_path` to a running QEMU VM and returns its tag (`fs{N}`, the
    /// share's index in `shared_folders`). The share is recorded on the VM's request so stop/delete reaps the
    /// `virtiofsd`, and a later restart re-creates it as an ordinary boot-time share. Warm-pool templates
    /// (`network.mode=none`, `shared_memory`) use this to hand a claimed VM its per-Pod shares.
    pub async fn hotplug_share(
        &self,
        id: Uuid,
        host_path: std::path::PathBuf,
        read_only: bool,
    ) -> Result<String> {
        let mut vm = self.get(id).await?;
        fluxvm_core::security::check_operation(
            vm.requested_security_profile,
            fluxvm_core::security::VmOperation::HotplugShare,
        )?;
        if vm.backend != BackendKind::Qemu && vm.backend != BackendKind::CloudHypervisor {
            bail!("share hotplug is supported for the QEMU and Cloud Hypervisor backends only");
        }
        if !matches!(vm.status, VmStatus::Running) {
            bail!(
                "share hotplug needs a running VM (status is {:?})",
                vm.status
            );
        }
        if !host_path.is_dir() {
            bail!("share source {} is not a directory", host_path.display());
        }
        let index = vm.request.shared_folders.len();
        let pid = match vm.backend {
            BackendKind::Qemu => {
                fluxvm_qemu::hotplug_virtiofs(&self.cfg, &vm, &host_path, index).await?
            }
            BackendKind::CloudHypervisor => {
                fluxvm_cloud_hypervisor::hotplug_virtiofs(&self.cfg, &vm, &host_path, index).await?
            }
            _ => unreachable!(),
        };
        let tag = format!("fs{index}");
        vm.virtiofsd_pids.push(pid);
        vm.request
            .shared_folders
            .push(fluxvm_core::model::SharedFolder {
                host_path,
                guest_path: format!("/mnt/{tag}"),
                read_only,
            });
        self.store.update(vm).await?;
        Ok(tag)
    }

    /// The cpuset currently pinned via `set_resources`'s `cpuset_cpus`, or
    /// empty if never set (cgroup default: unrestricted).
    pub async fn get_cpuset(&self, id: Uuid) -> Result<Vec<u32>> {
        let vm = self.get(id).await?;
        Ok(self.cgroup_manager(&vm)?.cpuset().get_cpus()?)
    }

    pub async fn freeze(&self, id: Uuid) -> Result<()> {
        let vm = self.get(id).await?;
        Ok(self.cgroup_manager(&vm)?.freezer().freeze()?)
    }

    pub async fn thaw(&self, id: Uuid) -> Result<()> {
        let vm = self.get(id).await?;
        Ok(self.cgroup_manager(&vm)?.freezer().thaw()?)
    }

    pub async fn is_frozen(&self, id: Uuid) -> Result<bool> {
        let vm = self.get(id).await?;
        Ok(self.cgroup_manager(&vm)?.freezer().is_frozen()?)
    }

    /// Point-in-time CPU/memory/disk usage, read from the VM's cgroup.
    pub async fn metrics(&self, id: Uuid) -> Result<fluxvm_core::model::VmMetrics> {
        let vm = self.get(id).await?;
        let mgr = self.cgroup_manager(&vm)?;

        let cpu_stat = mgr.cpu().get_stat()?;
        let num_cpus = mgr
            .cpuset()
            .get_cpus_effective()
            .ok()
            .filter(|c| !c.is_empty())
            .map(|c| c.len() as u64)
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .map(|n| n.get() as u64)
                    .unwrap_or(1)
            });
        let uptime_secs = std::fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|s| s.split_whitespace().next().map(str::to_string))
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(1.0);
        let total_usec = (uptime_secs * 1_000_000.0) as u64 * num_cpus;
        let cpu_usage_percent = if total_usec == 0 {
            0.0
        } else {
            (cpu_stat.usage_usec as f64 / total_usec as f64 * 100.0)
                .clamp(0.0, 100.0 * num_cpus as f64)
        };

        let memory_usage_bytes = mgr.memory().get_current()?;

        let (disk_read_bytes, disk_write_bytes) = mgr
            .io()
            .get_stat()
            .map(|stats| {
                stats
                    .iter()
                    .fold((0u64, 0u64), |(r, w), s| (r + s.rbytes, w + s.wbytes))
            })
            .unwrap_or((0, 0));

        Ok(fluxvm_core::model::VmMetrics {
            cpu_usage_percent,
            memory_usage_bytes,
            disk_read_bytes,
            disk_write_bytes,
        })
    }

    /// PSI pressure stats for the VM's cgroup.
    pub async fn pressure(&self, id: Uuid) -> Result<fluxvm_core::model::VmPressure> {
        let vm = self.get(id).await?;
        let mgr = self.cgroup_manager(&vm)?;
        let cpu = mgr.cpu().get_pressure().ok();
        let mem = mgr.memory().get_pressure().ok();
        let io = mgr.io().get_pressure().ok();
        Ok(fluxvm_core::model::VmPressure {
            cpu_some: cpu.map(|p| p.some),
            memory_some: mem.as_ref().map(|p| p.some.clone()),
            memory_full: mem.and_then(|p| p.full),
            io_some: io.as_ref().map(|p| p.some.clone()),
            io_full: io.and_then(|p| p.full),
        })
    }

    pub async fn list_network_groups(&self) -> Result<Vec<fluxvm_network::groups::SecurityGroup>> {
        let cfg = self.cfg.clone();
        tokio::task::spawn_blocking(move || fluxvm_network::groups::list_groups(&cfg))
            .await
            .context("network group list panicked")?
    }

    pub async fn get_network_group(
        &self,
        name: &str,
    ) -> Result<fluxvm_network::groups::SecurityGroup> {
        let cfg = self.cfg.clone();
        let name = name.to_string();
        tokio::task::spawn_blocking(move || fluxvm_network::groups::get_group(&cfg, &name))
            .await
            .context("network group get panicked")?
    }

    pub async fn upsert_network_group(
        &self,
        group: fluxvm_network::groups::SecurityGroup,
    ) -> Result<fluxvm_network::groups::SecurityGroup> {
        let cfg = self.cfg.clone();
        let group = tokio::task::spawn_blocking({
            let cfg = cfg.clone();
            let group = group.clone();
            move || fluxvm_network::groups::upsert_group(&cfg, group)
        })
        .await
        .context("network group upsert panicked")??;
        self.reconcile_group_members(&group.name).await?;
        Ok(group)
    }

    pub async fn delete_network_group(&self, name: &str) -> Result<()> {
        let cfg = self.cfg.clone();
        let name = name.to_string();
        tokio::task::spawn_blocking(move || fluxvm_network::groups::delete_group(&cfg, &name))
            .await
            .context("network group delete panicked")?
    }

    pub async fn list_cnp(&self) -> Result<Vec<fluxvm_network::cnp::CiliumNetworkPolicy>> {
        let cfg = self.cfg.clone();
        tokio::task::spawn_blocking(move || fluxvm_network::cnp::list_cnp(&cfg))
            .await
            .context("cnp list panicked")?
    }

    pub async fn get_cnp(&self, name: &str) -> Result<fluxvm_network::cnp::CiliumNetworkPolicy> {
        let cfg = self.cfg.clone();
        let name = name.to_string();
        tokio::task::spawn_blocking(move || fluxvm_network::cnp::get_cnp(&cfg, &name))
            .await
            .context("cnp get panicked")?
    }

    pub async fn apply_cnp(
        &self,
        policy: fluxvm_network::cnp::CiliumNetworkPolicy,
    ) -> Result<fluxvm_network::groups::SecurityGroup> {
        let cfg = self.cfg.clone();
        let group =
            tokio::task::spawn_blocking(move || fluxvm_network::cnp::apply_cnp(&cfg, policy))
                .await
                .context("cnp apply panicked")??;
        self.reconcile_group_members(&group.name).await?;
        Ok(group)
    }

    async fn reconcile_group_members(&self, group_name: &str) -> Result<()> {
        let vms = self.list().await;
        for vm in vms {
            if vm.status != VmStatus::Running && vm.status != VmStatus::Paused {
                continue;
            }
            let policy = match fluxvm_network::dataplane::load_policy(&self.cfg, vm.id)? {
                Some(p) => p,
                None => continue,
            };
            let groups = fluxvm_network::groups::resolve_groups(&self.cfg, &policy)?;
            if !groups.iter().any(|g| g.name == group_name) {
                continue;
            }
            let guest_cidr = vm.guest_ip.as_deref().map(|ip| format!("{ip}/32"));
            let iface = fluxvm_network::dataplane_interface_name(
                vm.id,
                vm.netns.is_some(),
                vm.tap_name.as_deref(),
            );
            let extra = if self.cfg.sandbox.egress_allow_domains.is_empty() {
                vec![]
            } else {
                fluxvm_network::egress::resolve_allow_cidrs(&self.cfg.sandbox.egress_allow_domains)
                    .await
            };
            fluxvm_network::dataplane::reconfigure_sandbox_policy(
                &self.cfg,
                vm.id,
                iface.as_deref(),
                guest_cidr.as_deref(),
                &extra,
            )?;
        }
        Ok(())
    }

    pub async fn readyz(&self) -> Result<serde_json::Value> {
        let kvm = std::path::Path::new("/dev/kvm").exists();
        let state_ok = self.cfg.state_dir.exists();
        let health = fluxvm_network::dataplane::health(&self.cfg).ok();
        let dp_ok = health.as_ref().map(|h| h.ok).unwrap_or(true);
        // The eBPF/nftables dataplane is a Linux thing: on macOS (vz) there is none to be ready, and requiring it made
        // `/readyz` answer 503 on every Mac.
        let required = cfg!(target_os = "linux")
            && self.cfg.sandbox.dataplane.required
            && !matches!(
                self.cfg.sandbox.dataplane.mode,
                fluxvm_core::config::DataplaneMode::Legacy
            );
        let ok = state_ok && (!required || (dp_ok && health.is_some()));
        Ok(serde_json::json!({
            "ok": ok,
            "kvm": kvm,
            "state_dir": self.cfg.state_dir,
            "dataplane": health,
            "secure_containers": Self::secure_containers_status(kvm),
            "backends": self.backend_availability(),
        }))
    }

    /// Whether the microVM backends can create a VM from this host's defaults.
    /// A request that brings its own `kernel` needs no configured one.
    pub fn backend_availability(&self) -> Vec<fluxvm_core::model::RuntimeBackendAvailability> {
        let kvm = std::path::Path::new("/dev/kvm").exists();
        [BackendKind::Firecracker, BackendKind::FluxVm]
            .into_iter()
            .map(|backend| {
                let binary = match backend {
                    BackendKind::Firecracker => Some(self.cfg.firecracker_binary.as_str()),
                    _ => None,
                };
                let reason = if !cfg!(target_os = "linux") {
                    Some("needs a Linux host".to_string())
                } else if !kvm {
                    Some("/dev/kvm is missing".to_string())
                } else if let Some(b) = binary.filter(|b| !binary_exists(b)) {
                    Some(format!(
                        "{b} is not installed (scripts/install-firecracker.sh)"
                    ))
                } else {
                    self.cfg.guest_kernel(backend, None).err()
                };
                fluxvm_core::model::RuntimeBackendAvailability {
                    backend,
                    available: reason.is_none(),
                    reason,
                }
            })
            .collect()
    }

    /// FluxVM Secure Containers node-capability probe, surfaced under
    /// `readyz.secure_containers` (`docs/contracts/fabric-fluxvm-readyz.json`)
    /// for Fabric's `ContainerGroup` placement to filter candidate nodes on.
    /// This only checks what's visible from the FluxVM daemon itself — it
    /// does NOT know whether containerd's `config.toml` actually registers
    /// the `io.containerd.fluxvm.v2` runtime or whether a `RuntimeClass` has
    /// been applied to the cluster; both remain manual per-node setup today
    /// (see `docs/secure-containers.md`, `scripts/install-secure-containers.sh`).
    fn secure_containers_status(kvm: bool) -> serde_json::Value {
        let shim_installed = Self::secure_containers_shim_path().is_some();
        let guest_image_present = Self::secure_containers_guest_image_path().exists();
        serde_json::json!({
            "available": kvm && shim_installed && guest_image_present,
            "shim_installed": shim_installed,
            "guest_image_present": guest_image_present,
        })
    }

    fn secure_containers_shim_path() -> Option<std::path::PathBuf> {
        const BIN_NAME: &str = "containerd-shim-fluxvm-v2";
        let path_var = std::env::var_os("PATH")?;
        std::env::split_paths(&path_var)
            .map(|dir| dir.join(BIN_NAME))
            .find(|candidate| candidate.is_file())
    }

    fn secure_containers_guest_image_path() -> std::path::PathBuf {
        std::env::var("FLUXVM_CONTAINER_GUEST_IMAGE")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| {
                std::path::PathBuf::from("/var/lib/fluxvm/images/secure-container.qcow2")
            })
    }

    pub async fn network_health(&self) -> Result<fluxvm_network::dataplane::DataplaneHealth> {
        let cfg = self.cfg.clone();
        tokio::task::spawn_blocking(move || fluxvm_network::dataplane::health(&cfg))
            .await
            .context("dataplane health panicked")?
    }

    pub async fn network_ipcache(&self) -> Result<Vec<fluxvm_network::ipcache::IpcacheEntry>> {
        let cfg = self.cfg.clone();
        tokio::task::spawn_blocking(move || fluxvm_network::ipcache::list(&cfg))
            .await
            .context("ipcache list panicked")?
    }

    /// `/28` allocation counts for netns sandboxes' persistent IPAM pool —
    /// see `fluxvm_network::ipam`. Independent of dataplane mode: the pool is
    /// only consumed by `network.netns: true` VMs, so a host that never uses
    /// netns sandboxing simply reports an always-empty pool.
    pub async fn network_ipam_status(&self) -> Result<fluxvm_network::ipam::IpamStatus> {
        let state_dir = self.cfg.state_dir.clone();
        tokio::task::spawn_blocking(move || {
            fluxvm_network::ipam::IpamStore::load(&state_dir).status()
        })
        .await
        .context("ipam status panicked")?
    }

    /// Fabric ClusterMesh-like remote identity fan-out into local ipcache.
    pub async fn upsert_remote_ipcache(&self, identity: u32, cidrs: Vec<String>) -> Result<usize> {
        let cfg = self.cfg.clone();
        tokio::task::spawn_blocking(move || {
            fluxvm_network::ipcache::upsert_remote(&cfg, identity, &cidrs)
        })
        .await
        .context("remote ipcache upsert panicked")?
    }

    pub async fn delete_remote_ipcache(&self, identity: u32) -> Result<usize> {
        let cfg = self.cfg.clone();
        tokio::task::spawn_blocking(move || {
            fluxvm_network::ipcache::remove_remote_identity(&cfg, identity)
        })
        .await
        .context("remote ipcache delete panicked")?
    }

    pub async fn refresh_fqdn_policies(&self) -> Result<usize> {
        let vms = self.list().await;
        let mut n = 0usize;
        for vm in vms {
            if vm.status != VmStatus::Running && vm.status != VmStatus::Paused {
                continue;
            }
            let guest_cidr = vm.guest_ip.as_deref().map(|ip| format!("{ip}/32"));
            let mut iface = fluxvm_network::dataplane_interface_name(
                vm.id,
                vm.netns.is_some(),
                vm.tap_name.as_deref(),
            );
            // Fall back to the currently attached edge when the prepared
            // device name is missing (common for paused/stale records).
            if iface.is_none() {
                if let Ok(status) =
                    fluxvm_network::ebpf::attachment_status(&self.cfg.sandbox.dataplane, vm.id)
                {
                    iface = status.interface;
                }
            }
            if iface.is_none() {
                tracing::debug!(
                    vm = %vm.name,
                    id = %vm.id,
                    "skipping FQDN refresh: no host-visible dataplane interface"
                );
                continue;
            }
            let extra = if self.cfg.sandbox.egress_allow_domains.is_empty() {
                vec![]
            } else {
                fluxvm_network::egress::resolve_allow_cidrs(&self.cfg.sandbox.egress_allow_domains)
                    .await
            };
            match fluxvm_network::dataplane::reconfigure_sandbox_policy(
                &self.cfg,
                vm.id,
                iface.as_deref(),
                guest_cidr.as_deref(),
                &extra,
            ) {
                Ok(()) => n += 1,
                Err(err) => {
                    // Host-wide refresh is best-effort across the fleet: one
                    // VM without a repairable edge must not fail the call.
                    tracing::warn!(
                        vm = %vm.name,
                        id = %vm.id,
                        error = %err,
                        "FQDN policy refresh skipped for VM"
                    );
                }
            }
        }
        Ok(n)
    }

    pub async fn network_endpoints(
        &self,
    ) -> Result<Vec<fluxvm_network::endpoint::CiliumEndpointView>> {
        let cfg = self.cfg.clone();
        tokio::task::spawn_blocking(move || fluxvm_network::endpoint::list(&cfg))
            .await
            .context("endpoint list panicked")?
    }

    pub async fn hubble_observe_views(
        &self,
        limit: usize,
    ) -> Result<Vec<fluxvm_network::packetflow::PacketFlowView>> {
        let endpoints = self.network_endpoints().await?;
        let vms = self.list().await;
        let mode = format!("{:?}", self.cfg.sandbox.dataplane.mode).to_ascii_lowercase();
        let mut flows = Vec::new();
        for vm in vms {
            if vm.status != VmStatus::Running {
                continue;
            }
            let ep = endpoints.iter().find(|e| e.uuid == vm.id);
            let labels = ep.map(|e| e.identity_labels.clone()).unwrap_or_default();
            // F1: prefer CEP SecurityIdentity (cilium-agent or fluxvm-hash) over
            // the Fabric CT sample id so hubble observe shows the same SID as
            // `fluxctl hubble endpoints`.
            let src_sid = ep.map(|e| (e.identity, e.identity_labels.clone()));
            // A bridge-less VM must not be shown behind a bridge it does not have.
            let hop_path = fluxvm_network::packetflow::HopPath::for_vm(vm.id);
            if let Ok(items) = self.network_flows(vm.id, limit.min(32)).await {
                for item in items {
                    let dst_sid = endpoints
                        .iter()
                        .find(|e| {
                            e.networking.addressing.iter().any(|a| {
                                a.ipv4.as_deref() == Some(item.destination.as_str())
                                    || a.ipv6.as_deref() == Some(item.destination.as_str())
                            })
                        })
                        .map(|e| (e.identity, e.identity_labels.clone()));
                    flows.push(fluxvm_network::packetflow::from_flow_record_on_path(
                        &item,
                        &labels,
                        Some(&vm.name),
                        vm.guest_ip.as_deref(),
                        &mode,
                        src_sid.clone(),
                        dst_sid,
                        &hop_path,
                    ));
                }
            }
        }
        Ok(flows)
    }

    pub async fn hubble_observe(&self, limit: usize) -> Result<Vec<serde_json::Value>> {
        let views = self.hubble_observe_views(limit).await?;
        let mut out = Vec::with_capacity(views.len());
        for v in &views {
            out.push(serde_json::to_value(
                fluxvm_network::packetflow::to_hubble_flow(v),
            )?);
        }
        Ok(out)
    }

    pub async fn network_observe(&self) -> Result<serde_json::Value> {
        let groups = self.list_network_groups().await?;
        let cnps = self.list_cnp().await?;
        let identities = self.list_identities().await?;
        let vms = self.list().await;
        let mut members = Vec::new();
        for vm in vms {
            if let Ok(Some(policy)) = fluxvm_network::dataplane::load_policy(&self.cfg, vm.id) {
                members.push(serde_json::json!({
                    "vm_id": vm.id,
                    "name": vm.name,
                    "status": format!("{:?}", vm.status),
                    "labels": policy.labels,
                    "groups": policy.groups,
                    "identity": fluxvm_network::ebpf::identity_for(vm.id),
                }));
            }
        }
        Ok(serde_json::json!({
            "identities": identities,
            "groups": groups,
            "policies": cnps,
            "endpoints": members,
        }))
    }

    pub async fn delete_cnp(&self, name: &str) -> Result<()> {
        let cfg = self.cfg.clone();
        let name = name.to_string();
        tokio::task::spawn_blocking(move || fluxvm_network::cnp::delete_cnp(&cfg, &name))
            .await
            .context("cnp delete panicked")?
    }

    pub async fn list_identities(&self) -> Result<Vec<serde_json::Value>> {
        let cfg = self.cfg.clone();
        tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            for id in fluxvm_network::identity::reserved_identities() {
                out.push(serde_json::to_value(id)?);
            }
            for g in fluxvm_network::groups::list_groups(&cfg)? {
                out.push(serde_json::json!({
                    "id": g.identity,
                    "name": g.name,
                    "labels": g.labels,
                    "reserved": false,
                }));
            }
            Ok(out)
        })
        .await
        .context("identity list panicked")?
    }

    pub async fn network_effective(&self, id: Uuid) -> Result<serde_json::Value> {
        self.get(id).await?;
        let cfg = self.cfg.clone();
        tokio::task::spawn_blocking(move || {
            let policy = fluxvm_network::dataplane::effective_policy(&cfg, id)?;
            let membership = fluxvm_network::groups::resolve_membership(&cfg, &policy)?;
            let (merged, identities) =
                fluxvm_network::groups::merge_group_policy(&cfg, policy.clone())?;
            Ok(serde_json::json!({
                "vm_id": id,
                "vm_identity": fluxvm_network::ebpf::identity_for(id),
                "declared": policy,
                "membership": membership,
                "effective": merged,
                "group_identities": identities,
            }))
        })
        .await
        .context("network effective reader panicked")?
    }

    /// The VM's network policy as the dataplane enforces it (declared policy plus security-group merging), or
    /// `None` if it cannot be read. Callers that report what a VM could reach treat `None` as "unknown".
    pub(crate) async fn merged_network_policy(
        &self,
        id: Uuid,
    ) -> Option<fluxvm_network::dataplane::VmNetworkPolicy> {
        let cfg = self.cfg.clone();
        tokio::task::spawn_blocking(move || {
            let declared = fluxvm_network::dataplane::effective_policy(&cfg, id).ok()?;
            fluxvm_network::groups::merge_group_policy(&cfg, declared)
                .ok()
                .map(|(merged, _)| merged)
        })
        .await
        .ok()
        .flatten()
    }

    pub async fn network_policy(
        &self,
        id: Uuid,
    ) -> Result<fluxvm_network::dataplane::VmNetworkPolicy> {
        self.get(id).await?;
        let cfg = self.cfg.clone();
        tokio::task::spawn_blocking(move || fluxvm_network::dataplane::effective_policy(&cfg, id))
            .await
            .context("network policy reader panicked")?
    }

    pub async fn set_network_policy(
        &self,
        id: Uuid,
        policy: fluxvm_network::dataplane::VmNetworkPolicy,
    ) -> Result<fluxvm_network::dataplane::VmNetworkPolicy> {
        let vm = self.get(id).await?;
        let previous = fluxvm_network::dataplane::load_policy(&self.cfg, id)?;
        fluxvm_network::dataplane::save_policy(&self.cfg, id, &policy)?;

        if vm.status == VmStatus::Running || vm.status == VmStatus::Paused {
            let guest_cidr = vm.guest_ip.as_deref().map(|ip| format!("{ip}/32"));
            let iface = fluxvm_network::dataplane_interface_name(
                id,
                vm.netns.is_some(),
                vm.tap_name.as_deref(),
            );
            let extra = if self.cfg.sandbox.egress_allow_domains.is_empty() {
                vec![]
            } else {
                fluxvm_network::egress::resolve_allow_cidrs(&self.cfg.sandbox.egress_allow_domains)
                    .await
            };
            if let Err(e) = fluxvm_network::dataplane::reconfigure_sandbox_policy(
                &self.cfg,
                id,
                iface.as_deref(),
                guest_cidr.as_deref(),
                &extra,
            ) {
                // Restore both durable control-plane state and kernel state.
                match previous.as_ref() {
                    Some(old) => {
                        let _ = fluxvm_network::dataplane::save_policy(&self.cfg, id, old);
                    }
                    None => {
                        let _ = fluxvm_network::dataplane::delete_policy(&self.cfg, id);
                    }
                }
                let _ = fluxvm_network::dataplane::reconfigure_sandbox_policy(
                    &self.cfg,
                    id,
                    iface.as_deref(),
                    guest_cidr.as_deref(),
                    &extra,
                );
                return Err(e).context("applying updated VM network policy");
            }
        }
        Ok(policy)
    }

    pub async fn pod_network_policy(
        &self,
        id: Uuid,
    ) -> Result<Option<fluxvm_network::dataplane::PodNetworkPolicy>> {
        self.get(id).await?;
        let cfg = self.cfg.clone();
        tokio::task::spawn_blocking(move || fluxvm_network::dataplane::load_pod_policy(&cfg, id))
            .await
            .context("Pod network policy reader panicked")?
    }

    /// Set 6S: Kubernetes-Pod-identity-scoped policy, additive on top of
    /// `set_network_policy`'s VM-level CIDR/L4 policy. Requires the VM to
    /// already be attached with a Pod identity (see `CreateVmRequest::pod_uid`)
    /// -- unlike `set_network_policy`, this does not attempt to attach a VM
    /// that isn't already running eBPF, since Pod-scoped policy has no
    /// standalone meaning without a VM-level attachment to layer onto.
    pub async fn set_pod_network_policy(
        &self,
        id: Uuid,
        policy: Option<fluxvm_network::dataplane::PodNetworkPolicy>,
    ) -> Result<()> {
        self.get(id).await?;
        let cfg = self.cfg.clone();
        tokio::task::spawn_blocking(move || {
            fluxvm_network::dataplane::set_pod_network_policy(&cfg, id, policy)
        })
        .await
        .context("Pod network policy apply panicked")?
    }

    /// The QEMU egress policy a starting VM gets: one carried by its create request is stored
    /// as the VM's own policy first, then the usual precedence applies (VM, node default,
    /// `fluxvm.toml`, loopback-only). Never fails: a bad stored policy falls back to the safe
    /// loopback-only default and is logged.
    fn qemu_egress_for_start(
        &self,
        id: Uuid,
        record: &VmRecord,
    ) -> fluxvm_network::qemu_egress::QemuEgressPolicy {
        use fluxvm_network::qemu_egress as eg;
        if let Some(p) = &record.request.egress {
            if let Err(e) = eg::save_vm_policy(&self.cfg.state_dir, id, p) {
                tracing::warn!(vm = %id, error = %e, "ignoring invalid egress policy in create request");
            }
        }
        match self.qemu_egress_effective_sync(id) {
            Ok((p, _)) => p,
            Err(e) => {
                tracing::warn!(vm = %id, error = %e, "unreadable QEMU egress policy; using loopback-only");
                eg::QemuEgressPolicy::default()
            }
        }
    }

    fn qemu_egress_effective_sync(
        &self,
        id: Uuid,
    ) -> Result<(
        fluxvm_network::qemu_egress::QemuEgressPolicy,
        fluxvm_network::qemu_egress::PolicySource,
    )> {
        use fluxvm_network::qemu_egress as eg;
        let dp = &self.cfg.sandbox.dataplane;
        let from_config = eg::config_default(&dp.qemu_egress_mode, &dp.qemu_egress_rules)
            .unwrap_or_else(|e| {
                tracing::warn!(error = %e, "invalid [sandbox.dataplane] qemu_egress_*; using loopback-only");
                eg::QemuEgressPolicy::default()
            });
        eg::effective(&self.cfg.state_dir, id, &from_config)
    }

    /// The egress policy of a VM's QEMU process: what is wanted (`policy`, and where it came
    /// from) and what the kernel is enforcing (`programmed`, absent when the VM has no policy
    /// maps because it started before this feature).
    pub async fn qemu_egress(&self, id: Uuid) -> Result<serde_json::Value> {
        let vm = self.get(id).await?;
        let (policy, source) = self.qemu_egress_effective_sync(id)?;
        let cfg = self.cfg.sandbox.dataplane.clone();
        let running = matches!(vm.status, VmStatus::Running | VmStatus::Paused);
        let programmed = if running {
            tokio::task::spawn_blocking(move || {
                fluxvm_network::qemu_cgroup::programmed_egress(&cfg, id).ok()
            })
            .await
            .context("egress reader panicked")?
        } else {
            None
        };
        let host_filters = self.host_filters_egress();
        let enforced = egress_report::enforced(
            &vm,
            running,
            vz_link_in_effect(&vm, running).await.as_deref(),
            programmed.as_ref(),
            host_filters,
        );
        // A policy that cannot apply to this VM is not reported as its policy.
        let applies = egress_report::qemu_policy_applies(&vm, host_filters);
        Ok(serde_json::json!({
            "vm_id": id,
            "policy": applies.then_some(policy),
            "source": applies.then_some(source),
            "running": running,
            "programmed": programmed,
            "enforced": enforced,
        }))
    }

    /// Whether this host can filter a QEMU process's outbound traffic.
    fn host_filters_egress(&self) -> bool {
        cfg!(target_os = "linux")
            && self.cfg.sandbox.dataplane.mode != fluxvm_core::config::DataplaneMode::Legacy
    }

    /// Whether the node default applies here, and what is enforced on the running machines.
    pub async fn egress_node_enforced(&self) -> egress_report::NodeEnforced {
        let host_filters = self.host_filters_egress();
        let mut machines = egress_report::StateCounts::default();
        for vm in self.list().await {
            if !matches!(vm.status, VmStatus::Running | VmStatus::Paused) {
                continue;
            }
            let programmed = if egress_report::qemu_policy_applies(&vm, host_filters) {
                let cfg = self.cfg.sandbox.dataplane.clone();
                let id = vm.id;
                tokio::task::spawn_blocking(move || {
                    fluxvm_network::qemu_cgroup::programmed_egress(&cfg, id).ok()
                })
                .await
                .ok()
                .flatten()
            } else {
                None
            };
            let link = vz_link_in_effect(&vm, true).await;
            machines.add(
                egress_report::enforced(
                    &vm,
                    true,
                    link.as_deref(),
                    programmed.as_ref(),
                    host_filters,
                )
                .state,
            );
        }
        let detail = if host_filters {
            "the node default applies to QEMU user-mode guests only"
        } else {
            "this host does not apply the node default; see each machine's own network settings"
        };
        egress_report::NodeEnforced {
            available: host_filters,
            detail: detail.into(),
            machines,
        }
    }

    /// The node default as it is reported: no `policy` on a host that cannot apply one.
    pub async fn qemu_egress_defaults_report(&self) -> Result<serde_json::Value> {
        let policy = self.qemu_egress_defaults().await?;
        let enforced = self.egress_node_enforced().await;
        Ok(serde_json::json!({
            "policy": enforced.available.then_some(policy),
            "enforced": enforced,
        }))
    }

    /// Store a VM's egress policy and, when it is running, program it into the kernel at once.
    /// A stopped VM picks it up at the next start. The previous policy is restored if the
    /// kernel rejects the new one.
    pub async fn set_qemu_egress(
        &self,
        id: Uuid,
        policy: fluxvm_network::qemu_egress::QemuEgressPolicy,
    ) -> Result<serde_json::Value> {
        use fluxvm_network::qemu_egress as eg;
        let vm = self.get(id).await?;
        // Saving a policy nothing will ever enforce would look like it took effect.
        if !egress_report::qemu_policy_applies(&vm, self.host_filters_egress()) {
            bail!(
                "the egress policy does not apply to this machine: it filters QEMU guests on a Linux host with an \
                 eBPF dataplane (this one is {:?}). See docs/egress-enforcement.md for what limits this machine",
                vm.backend
            );
        }
        eg::validate(&policy)?;
        let previous = eg::load_vm_policy(&self.cfg.state_dir, id)?;
        eg::save_vm_policy(&self.cfg.state_dir, id, &policy)?;
        if matches!(vm.status, VmStatus::Running | VmStatus::Paused) {
            let cfg = self.cfg.sandbox.dataplane.clone();
            let p = policy.clone();
            let applied = tokio::task::spawn_blocking(move || {
                fluxvm_network::qemu_cgroup::set_egress(&cfg, id, &p)
            })
            .await
            .context("egress apply panicked")?;
            if let Err(e) = applied {
                match &previous {
                    Some(old) => {
                        let _ = eg::save_vm_policy(&self.cfg.state_dir, id, old);
                    }
                    None => {
                        let _ = eg::delete_vm_policy(&self.cfg.state_dir, id);
                    }
                }
                return Err(e).context("applying QEMU egress policy");
            }
        }
        self.qemu_egress(id).await
    }

    /// Drop a VM's own policy so it inherits the node default again.
    pub async fn clear_qemu_egress(&self, id: Uuid) -> Result<serde_json::Value> {
        use fluxvm_network::qemu_egress as eg;
        let vm = self.get(id).await?;
        eg::delete_vm_policy(&self.cfg.state_dir, id)?;
        if matches!(vm.status, VmStatus::Running | VmStatus::Paused) {
            let (inherited, _) = self.qemu_egress_effective_sync(id)?;
            let cfg = self.cfg.sandbox.dataplane.clone();
            tokio::task::spawn_blocking(move || {
                fluxvm_network::qemu_cgroup::set_egress(&cfg, id, &inherited)
            })
            .await
            .context("egress apply panicked")??;
        }
        self.qemu_egress(id).await
    }

    /// Flows the VM's QEMU process was refused (or, in audit mode, would have been), busiest first.
    pub async fn qemu_egress_observed(
        &self,
        id: Uuid,
    ) -> Result<Vec<fluxvm_network::qemu_egress::ObservedFlow>> {
        self.get(id).await?;
        let cfg = self.cfg.sandbox.dataplane.clone();
        tokio::task::spawn_blocking(move || fluxvm_network::qemu_cgroup::observed_egress(&cfg, id))
            .await
            .context("egress reader panicked")?
    }

    /// The node-wide default egress policy and how many VMs follow it.
    pub async fn qemu_egress_defaults(
        &self,
    ) -> Result<fluxvm_network::qemu_egress::QemuEgressPolicy> {
        use fluxvm_network::qemu_egress as eg;
        let dp = &self.cfg.sandbox.dataplane;
        if let Some(p) = eg::load_defaults(&self.cfg.state_dir)? {
            return Ok(p);
        }
        eg::config_default(&dp.qemu_egress_mode, &dp.qemu_egress_rules)
    }

    /// Replace the node default. With `apply_running`, every running VM that has no policy of its
    /// own is re-programmed now; otherwise the change reaches VMs as they start.
    pub async fn set_qemu_egress_defaults(
        &self,
        policy: fluxvm_network::qemu_egress::QemuEgressPolicy,
        apply_running: bool,
    ) -> Result<serde_json::Value> {
        use fluxvm_network::qemu_egress as eg;
        eg::save_defaults(&self.cfg.state_dir, &policy)?;
        let mut applied = Vec::new();
        let mut failed = Vec::new();
        if apply_running {
            for vm in self.list().await {
                if !matches!(vm.status, VmStatus::Running | VmStatus::Paused) {
                    continue;
                }
                if eg::load_vm_policy(&self.cfg.state_dir, vm.id)?.is_some() {
                    continue; // has its own policy
                }
                let cfg = self.cfg.sandbox.dataplane.clone();
                let p = policy.clone();
                let id = vm.id;
                let r = tokio::task::spawn_blocking(move || {
                    fluxvm_network::qemu_cgroup::set_egress(&cfg, id, &p)
                })
                .await
                .context("egress apply panicked")?;
                match r {
                    Ok(()) => applied.push(vm.id),
                    Err(e) => {
                        failed.push(serde_json::json!({"vm_id": vm.id, "error": e.to_string()}))
                    }
                }
            }
        }
        let enforced = self.egress_node_enforced().await;
        Ok(serde_json::json!({
            "policy": policy,
            "applied": applied,
            "failed": failed,
            "enforced": enforced,
        }))
    }

    pub async fn network_status(
        &self,
        id: Uuid,
    ) -> Result<fluxvm_network::dataplane::DataplaneStatus> {
        self.get(id).await?;
        let cfg = self.cfg.clone();
        tokio::task::spawn_blocking(move || fluxvm_network::dataplane::status(&cfg, id))
            .await
            .context("network status reader panicked")?
    }

    pub async fn network_stats(
        &self,
        id: Uuid,
    ) -> Result<fluxvm_network::dataplane::DataplaneStats> {
        self.get(id).await?;
        let cfg = self.cfg.clone();
        tokio::task::spawn_blocking(move || fluxvm_network::dataplane::stats(&cfg, id))
            .await
            .context("network stats reader panicked")?
    }

    pub async fn network_flows(
        &self,
        id: Uuid,
        limit: usize,
    ) -> Result<Vec<fluxvm_network::dataplane::FlowRecord>> {
        let vm = self.get(id).await?;
        let cfg = self.cfg.clone();
        let flows =
            tokio::task::spawn_blocking(move || fluxvm_network::dataplane::flows(&cfg, id, limit))
                .await
                .context("network flow reader panicked")?;
        // The reader only knows that a map is missing; say why when the VM could never have had one.
        flows.map_err(|e| match no_flows_reason(&vm.request.network) {
            Some(why) => anyhow::anyhow!(why),
            None => e,
        })
    }

    /// `apple.install` with the image name `macos` (in `apple.media`, or in `image` when `media` is unset) installs from
    /// Apple's newest restore image: looked up, downloaded once and cached under `state_dir/images`. A file or path of
    /// that name wins, and anything else is left for admission to judge.
    async fn resolve_macos_ipsw(&self, req: &mut CreateVmRequest) -> Result<()> {
        if !fluxvm_apple::macos_install::is_macos_install(req) {
            return Ok(());
        }
        let media = fluxvm_apple::macos_install::install_media(req);
        if media.as_os_str() != fluxvm_image::ipsw::IMAGE_NAME || media.exists() {
            return Ok(());
        }
        let path = match fluxvm_apple::latest_ipsw().await {
            Ok(info) => fluxvm_image::ipsw::ensure(&self.cfg, &info.url, &info.build_version)
                .await
                .with_context(|| {
                    format!(
                        "fetching macOS {} ({})",
                        info.os_version, info.build_version
                    )
                })?,
            Err(e) => match fluxvm_image::ipsw::newest_cached(&self.cfg) {
                Some(p) => {
                    tracing::warn!(error = %e, "cannot look up the latest macOS restore image; using the cached one");
                    p
                }
                None => return Err(e).context("resolving image \"macos\""),
            },
        };
        match req.apple.as_mut() {
            Some(a) if a.media.is_some() => a.media = Some(path),
            _ => req.image = path,
        }
        Ok(())
    }

    pub async fn create(self: &Arc<Self>, req: CreateVmRequest) -> Result<VmRecord> {
        validate_vm_name(&req.name)?;
        self.create_with(req, true, true).await
    }

    /// [`Self::create`] for a caller that asked for a second VM of one name; the two are then told apart by id.
    pub async fn create_allowing_duplicate_name(
        self: &Arc<Self>,
        req: CreateVmRequest,
    ) -> Result<VmRecord> {
        validate_vm_name(&req.name)?;
        self.create_with(req, true, false).await
    }

    /// [`NameTaken`] when a VM of this tenant has `name`. A failed create does not count.
    pub(crate) async fn ensure_name_free(&self, name: &str, tenant: Option<&str>) -> Result<()> {
        match self.store.list().await.into_iter().find(|v| {
            v.name == name && v.request.tenant.as_deref() == tenant && !v.is_failed_create()
        }) {
            Some(other) => Err(NameTaken {
                name: name.to_string(),
                id: other.id,
            }
            .into()),
            None => Ok(()),
        }
    }

    /// Deletes the records left by creates of `name` that failed, so a retry does not leave two VMs of one name.
    async fn drop_failed_creates(&self, name: &str, tenant: Option<&str>) {
        for vm in self.store.list().await {
            if vm.name != name || vm.request.tenant.as_deref() != tenant || !vm.is_failed_create() {
                continue;
            }
            if let Err(e) = self.delete(vm.id).await {
                tracing::warn!(vm = %vm.id, error = %format!("{e:#}"), "removing the record of an earlier failed create");
            }
        }
    }

    /// [`Self::create`], or with `launch = false` everything up to the launch: the record is left `Stopped` and
    /// [`Self::start`] boots it for the first time (`vz` only: the caller is the container sandbox path).
    pub(crate) async fn create_with(
        self: &Arc<Self>,
        mut req: CreateVmRequest,
        launch: bool,
        unique_name: bool,
    ) -> Result<VmRecord> {
        let started = std::time::Instant::now();
        // Resolve BackendKind::Auto before anything else — everything below
        // (the disk filename, the persisted record, the launch dispatch)
        // assumes a concrete backend and must never see Auto.
        req.backend = resolve_backend(&req, &self.cfg);
        // Checked before the image is fetched, converted or copied: without a
        // kernel the launch fails after all of that, often after the client
        // has stopped waiting for the reason.
        if matches!(req.backend, BackendKind::Firecracker | BackendKind::FluxVm) {
            self.cfg
                .guest_kernel(req.backend, req.kernel.as_deref())
                .map_err(anyhow::Error::msg)?;
        }
        if req.backend == BackendKind::Vz {
            if let Some(apple) = req.apple.as_mut()
                && apple.host_gpu
            {
                fluxvm_apple::wire_host_gpu(apple, self.cfg.apple.host_infer_port)?;
            }
            self.resolve_macos_ipsw(&mut req).await?;
            // Installs the live host's macOS version once, so a refusal names the real OS requirement.
            fluxvm_apple::prime_host_capabilities().await;
            fluxvm_apple::validate_request(&req)?;
        }
        if unique_name {
            self.ensure_name_free(&req.name, req.tenant.as_deref())
                .await?;
        }
        let requested_profile = req.security_profile;
        let catalog_signed = fluxvm_image::catalog::is_approved_signed_image(&self.cfg, &req.image);
        let caps = fluxvm_core::security::HostCapabilities::discover(&self.cfg);
        fluxvm_core::security::validate_create_request(
            requested_profile,
            req.backend == BackendKind::Qemu,
            &req.extra_args,
            req.shared_memory,
            req.hugepages == Some(true),
            req.loadvm_tag.is_some(),
            &caps,
            self.cfg.security.allow_unverified_confidential,
        )?;
        if requested_profile.requires_measurement_chain() {
            if !catalog_signed {
                bail!(
                    "security_profile {} requires an approved signed catalog image",
                    requested_profile.as_str()
                );
            }
            req.secure_boot = Some(true);
            req.tpm = Some(true);
        }
        // Resolved before policy so allowed_image_dirs governs the actual
        // downloaded/verified file a catalog alias points to, not the
        // alias string itself.
        let resolved = fluxvm_image::catalog::resolve_with_provenance(&self.cfg, &req.image)
            .await
            .context("resolving image from catalog")?;
        fluxvm_core::policy::require_signed_catalog(
            self.cfg.policy.require_catalog_names,
            resolved.from_catalog,
            resolved.signed_by.as_deref(),
        )?;
        let image_sha256 = resolved.sha256.clone().unwrap_or_default();
        let signed_by = resolved.signed_by.clone().unwrap_or_default();
        req.image = resolved.path;
        // CephRbd's `image` is a `pool/image` reference or an image name, not a local file.
        if !req.storage.is_ceph_rbd() {
            refuse_unresolved_image_name(&req.image)?;
        }
        default_usb_input(&self.cfg, &mut req);
        default_builtin_cloud_init(&self.cfg, &mut req);
        validate_policy(&req, &self.cfg)?;
        if crate::vz_guest::needs_daemon_ssh_key(&req) {
            let (public_key, _) = self.sandbox_ssh_key()?;
            let keys = &mut req.cloud_init.get_or_insert_default().ssh_authorized_keys;
            if !keys.contains(&public_key) {
                keys.push(public_key);
            }
        }
        validate_native_kvm_profile(&req, &self.cfg)?;
        validate_netns_extras(&req)?;
        validate_backend_support(&req)?;
        if !req.cdroms.is_empty() {
            if req.backend != BackendKind::Qemu {
                anyhow::bail!("cdroms requires backend qemu");
            }
            if req.cdroms.len() > fluxvm_core::model::MAX_CDROMS {
                anyhow::bail!("at most {} cdroms", fluxvm_core::model::MAX_CDROMS);
            }
            let mut seen = std::collections::HashSet::new();
            for c in &mut req.cdroms {
                fluxvm_qemu::disks::validate_disk_name(&c.name)
                    .with_context(|| format!("cdrom {:?}", c.name))?;
                if !seen.insert(c.name.clone()) {
                    anyhow::bail!("duplicate cdrom name {:?}", c.name);
                }
                if c.is_ejected() {
                    anyhow::bail!("cdrom {:?} needs a path", c.name);
                }
                c.path = self
                    .check_disk_source(&c.path)
                    .with_context(|| format!("cdrom {:?}", c.name))?;
            }
        }
        // A create of this name that failed earlier gives way to this one, before its record is counted against quotas
        // or the disks and addresses it names.
        self.drop_failed_creates(&req.name, req.tenant.as_deref())
            .await;
        let ledger = self.store.quota_ledger().await?;
        // Batches that a fork has admitted but not yet recorded count against the tenant too.
        let tenant_view = fluxvm_core::policy::ledger_with_reservations(&ledger);
        if let Some(tenant) = req.tenant.as_deref()
            && !self.cfg.policy.tenants.is_empty()
        {
            if let Err(e) = fluxvm_core::policy::enforce_tenant_totals(
                tenant,
                req.vcpus,
                req.memory_mib,
                &self.cfg.policy,
                &tenant_view,
            ) {
                let reason = e.to_string();
                audit_event("quota.deny", &[("tenant", tenant), ("reason", &reason)]);
                return Err(e);
            }
        }
        if let Err(e) = fluxvm_core::policy::enforce_host_totals(
            req.vcpus,
            req.memory_mib,
            &self.cfg.policy,
            &fluxvm_core::policy::ledger_for_host_admission(&ledger),
        ) {
            let reason = e.to_string();
            audit_event("quota.deny", &[("scope", "host"), ("reason", &reason)]);
            return Err(e);
        }
        if req.backend == BackendKind::Vz {
            apple_placement::enforce_macos_guest_limit(&req, &self.store.list().await)?;
            // Thermal-aware admission: a throttled Mac gets no new VMs until it cools (docs/macos-host.md).
            let limit = tokio::task::spawn_blocking(fluxvm_apple::host_health::probe_thermal_limit)
                .await
                .ok()
                .flatten();
            let health = fluxvm_apple::host_health::HostHealth {
                thermal_limit: limit,
                ..Default::default()
            };
            let ignore_thermal = fluxvm_apple::host_health::env_flag_set(
                fluxvm_apple::host_health::IGNORE_THERMAL_ENV,
            );
            if ignore_thermal && let Some(why) = health.admission_blockers().into_iter().next() {
                audit_event(
                    "admission.override",
                    &[("scope", "thermal"), ("reason", &why)],
                );
                tracing::warn!(
                    "this Mac is {why}; admitting the VM anyway because {} is set",
                    fluxvm_apple::host_health::IGNORE_THERMAL_ENV
                );
            }
            if let Some(why) = health
                .admission_blockers_unless(ignore_thermal)
                .into_iter()
                .next()
            {
                audit_event("admission.deny", &[("scope", "thermal"), ("reason", &why)]);
                bail!(
                    "this Mac is {why}; retry when `pmset -g therm` shows no speed limit, place the VM on another Mac, or set {}=1 on the daemon to admit it anyway",
                    fluxvm_apple::host_health::IGNORE_THERMAL_ENV
                );
            }
        }
        self.admit_under_pressure(req.memory_mib).await?;
        // Every storage backend except CephRbd points `image` at a real
        // filesystem entry (a file for Default/Nbd, a block device for
        // LvmThin) — CephRbd's `image` is a `pool/image` reference with no
        // local path to check at all.
        if !req.storage.is_ceph_rbd() && !req.image.exists() {
            bail!("base image does not exist: {}", req.image.display());
        }
        let id = Uuid::new_v4();
        let workspace = self.cfg.state_dir.join("instances").join(id.to_string());
        fluxvm_core::sockets::check_socket_paths(&self.cfg, &req, id, &workspace)?;
        // Names everything this create may allocate before it allocates any
        // of it; `reconcile()` rolls it back if this process dies mid-way.
        let op = journal::OpGuard::begin(
            &self.cfg.state_dir,
            journal::OpKind::Create,
            id,
            id,
            recovery::planned_create_resources(&self.cfg.state_dir, id, &req),
        )
        .context("journaling create intent")?;
        fluxvm_core::private_fs::create_workspace(&workspace)?;
        // Held until this create returns: a delete waits for it (and asks it to
        // give up), and `reconcile()` leaves the record alone however long the
        // image takes.
        let _lock = vm_lock::acquire(&self.cfg.state_dir, id).await?;
        let disk = workspace.join(if req.backend == BackendKind::Qemu {
            "root.qcow2"
        } else {
            "root.raw"
        });
        let log_path = workspace.join("console.log");
        let expires_at = req
            .ttl_seconds
            .map(|s| Utc::now() + Duration::seconds(s as i64));
        assign_bridge_mac(&mut req, id);
        let needs_cid = req.agent.as_ref().is_some_and(|a| a.enabled);
        // Every agent-enabled VM gets a token whether the caller supplied
        // one or not — generated here (before `placeholder` is built) so
        // the persisted record always reflects the token actually burned
        // into the guest's disk below, never a stale/absent one.
        if needs_cid {
            let agent = req
                .agent
                .as_mut()
                .expect("needs_cid implies req.agent is Some");
            if agent.token.is_none() {
                agent.token = Some(Uuid::new_v4().to_string());
            }
        }
        // The token goes in cloud-init first; once the disk is provisioned it is moved onto the raw root disk when that can be
        // done offline (see `vz_token_disk_injection_eligible`), which falls back to this copy otherwise.
        // An OCI sandbox has no cloud-init: its token goes in the meta share (`fluxvm_apple::oci_meta_dir`).
        let oci_init = req.apple.as_ref().is_some_and(|a| a.init_config.is_some());
        if needs_cid && req.backend == BackendKind::Vz && !oci_init {
            vz_agent_token_via_cloud_init(&mut req);
        }
        if oci_init && !matches!(req.backend, BackendKind::Vz | BackendKind::Qemu) {
            anyhow::bail!("an OCI sandbox runs on the vz backend (macOS) or qemu (Linux)");
        }
        // An overlay disk file belongs to exactly one VM record: checked under a lock that is held until the record exists.
        let overlay_disks = req
            .apple
            .as_ref()
            .filter(|_| req.backend == BackendKind::Vz)
            .map(|a| a.extra_disks.clone())
            .unwrap_or_default();
        // So does a persistent volume (`<state_dir>/volumes`): it serves one VM at a time.
        let volumes_dir = self.cfg.state_dir.join("volumes");
        let volume_disks: Vec<std::path::PathBuf> = overlay_disks
            .iter()
            .filter(|d| d.kind == fluxvm_core::model::AppleDiskKind::Image)
            .filter(|d| fluxvm_core::policy::path_within(&d.path, &volumes_dir))
            .map(|d| d.path.clone())
            .collect();
        let overlay_guard = if !volume_disks.is_empty()
            || overlay_disks
                .iter()
                .any(|d| d.kind == fluxvm_core::model::AppleDiskKind::Overlay)
        {
            let guard = self.vz_overlay_lock.lock().await;
            self.ensure_vz_overlays_exclusive(&overlay_disks, Some(id))
                .await?;
            self.ensure_volumes_exclusive(&volume_disks, Some(id))
                .await?;
            Some(guard)
        } else {
            None
        };
        // `apple.nat_mtu`: the guest lowers its primary card's MTU through the seed's network-config.
        if req.backend == BackendKind::Vz
            && let Some(m) = req.apple.as_ref().and_then(|a| a.nat_mtu)
        {
            req.cloud_init.get_or_insert_with(Default::default).mtu = Some(m);
        }
        // Private-network addresses are decided and reserved (by the record's insert) under one lock.
        let vznet_guard = match req.apple.as_mut() {
            Some(apple) if req.backend == BackendKind::Vz && !apple.networks.is_empty() => {
                let guard = self.vznet_lock.lock().await;
                let records = self.store.list().await;
                // A network belongs to the tenant of the VMs already on it.
                for net in &apple.networks {
                    if records.iter().any(|v| {
                        v.request.tenant != req.tenant
                            && v.request
                                .apple
                                .as_ref()
                                .is_some_and(|a| a.networks.iter().any(|n| n.name == net.name))
                    }) {
                        anyhow::bail!("network {} is in use by another tenant", net.name);
                    }
                }
                let existing: Vec<_> = records
                    .into_iter()
                    .filter_map(|v| v.request.apple)
                    .flat_map(|a| a.networks)
                    .collect();
                let overlays = fluxvm_apple::vznet::load_overlays()?;
                fluxvm_apple::vznet::assign_with(&mut apple.networks, &existing, &overlays)?;
                if !oci_init {
                    let (files, runcmd) = fluxvm_apple::vznet::cloud_init(&apple.networks);
                    let ci = req.cloud_init.get_or_insert_with(Default::default);
                    for (path, content, mode) in files {
                        ci.write_files.push(fluxvm_core::model::CloudInitFile {
                            path,
                            content,
                            permissions: Some(mode),
                        });
                    }
                    ci.runcmd.extend(runcmd);
                    ci.static_nics = apple
                        .networks
                        .iter()
                        .filter_map(|n| {
                            Some(fluxvm_core::model::CloudInitNic {
                                mac: n.mac.clone()?,
                                address: n.address.clone()?,
                                mtu: n.mtu.filter(|m| *m != 1500),
                            })
                        })
                        .collect();
                }
                Some(guard)
            }
            _ => None,
        };
        // Before the record exists: hot-add reads the stored port count.
        if !req.data_disks.is_empty() && req.backend != BackendKind::Qemu {
            anyhow::bail!("data_disks requires backend qemu");
        }
        if req.backend == BackendKind::Qemu {
            if let Some(io) = &req.root_disk_io {
                io.validate(true)
                    .map_err(|e| anyhow::anyhow!("root_disk_io: {e}"))?;
            }
            for d in &req.data_disks {
                if let Some(io) = &d.io {
                    io.validate(false)
                        .map_err(|e| anyhow::anyhow!("data disk {:?} io: {e}", d.name))?;
                }
            }
            match req.disk_hotplug_ports {
                Some(n) if n > fluxvm_qemu::disks::MAX_DISK_HOTPLUG_PORTS => anyhow::bail!(
                    "disk_hotplug_ports must be at most {}",
                    fluxvm_qemu::disks::MAX_DISK_HOTPLUG_PORTS
                ),
                Some(_) => {}
                None => {
                    req.disk_hotplug_ports = Some(fluxvm_qemu::disks::DEFAULT_DISK_HOTPLUG_PORTS)
                }
            }
        } else if req.root_disk_io.is_some() || req.disk_hotplug_ports.is_some() {
            anyhow::bail!("root_disk_io and disk_hotplug_ports require backend qemu");
        }

        if req.qga.as_ref().is_some_and(|q| q.enabled)
            && !matches!(
                req.backend,
                BackendKind::Qemu | BackendKind::CloudHypervisor
            )
        {
            anyhow::bail!(
                "qga.enabled requires backend qemu (virtio-serial) or cloud-hypervisor (serial socket)"
            );
        }
        // secure_boot is QEMU-only; tpm is QEMU or Cloud Hypervisor -- see
        // secure_boot_or_tpm_backend_error's own doc comment for why the
        // two have different real scope. Unlike
        // vfio_devices/numa_node/hugepages, which other backends silently
        // ignore, these are hard-rejected on a mismatched backend: a
        // caller believing they got Secure Boot/measured boot when they
        // silently didn't is a real, security-relevant footgun, not a
        // cosmetic no-op.
        if let Some(msg) = secure_boot_or_tpm_backend_error(&req) {
            anyhow::bail!(msg);
        }
        if !req.numa.is_empty() && req.backend != BackendKind::Qemu {
            anyhow::bail!("numa requires backend qemu");
        }
        req.validate_numa()?;
        if req.balloon.is_some() && req.backend != BackendKind::Qemu {
            anyhow::bail!("balloon requires backend qemu");
        }
        req.validate_balloon()?;
        if req.on_crash.is_some() && req.backend != BackendKind::Qemu {
            anyhow::bail!("on_crash requires backend qemu");
        }
        if let Some(ps) = &req.power_schedule {
            power_schedule::validate(ps)?;
        }
        req.validate_vfio_devices()?;

        let placeholder = VmRecord {
            id,
            name: req.name.clone(),
            backend: req.backend,
            status: VmStatus::Creating,
            pid: None,
            created_at: Utc::now(),
            expires_at,
            workspace: workspace.clone(),
            disk: disk.clone(),
            seed_disk: None,
            tap_name: None,
            control_socket: None,
            log_path: log_path.clone(),
            error: None,
            request: req.clone(),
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
            requested_security_profile: requested_profile,
            achieved_security_profile: fluxvm_core::security::SecurityProfile::default(),
            security_evidence: None,
            labels: Default::default(),
            hibernation: None,
        };
        // Deciding the CID and reserving it happen as one atomic, locked
        // operation in the store — see fluxvm-storage::Store::insert_with_cid
        // for why a separate "list, then insert" pair isn't safe across
        // concurrent `fluxvm` processes.
        let naming = NAMING.lock().await;
        if unique_name {
            self.ensure_name_free(&req.name, req.tenant.as_deref())
                .await?;
        }
        let mut record = self
            .store
            .insert_with_cid(placeholder, needs_cid, FIRST_GUEST_CID)
            .await?;
        drop(naming);
        drop(vznet_guard);
        drop(overlay_guard);
        let guest_cid = record.guest_cid;

        let result: Result<()> = async {
            if req.storage == StorageBackend::Shared {
                if req.image.starts_with(self.clone_base_dir()) {
                    bail!("storage=shared cannot use a disk under the managed clone directory");
                }
                // Claimed before provisioning writes the agent token into it.
                self.claim_shared_disk(&req.image, id, &[]).await?;
            }
            let agent_token = req
                .agent
                .as_ref()
                .and_then(|a| a.token.as_deref())
                .filter(|_| req.backend != BackendKind::Vz && !oci_init);
            let provisioned = if req.backend == BackendKind::Vz
                && fluxvm_apple::macos_install::is_macos_install(&req)
            {
                // `image` is the IPSW here: the installer writes a fresh disk instead of a clone.
                if req.storage != StorageBackend::Default {
                    bail!("apple.install needs the default storage backend");
                }
                fluxvm_apple::macos_install::create_install_disk(&disk, req.disk_size_gib)?;
                fluxvm_image::storage::ProvisionedDisk {
                    disk: disk.clone(),
                    lvm_lv: None,
                    nbd_export: None,
                    nbd_pid: None,
                }
            } else {
                fluxvm_image::storage::provision(
                    &self.cfg,
                    &req.image,
                    req.backend,
                    req.storage,
                    &workspace,
                    &disk,
                    req.disk_size_gib,
                    id,
                    agent_token,
                )
                .await
                .context("provisioning VM disk")?
            };
            record.disk = provisioned.disk.clone();
            // A Linux OCI microVM gets its config and agent token in the initramfs, not in the disk.
            if oci_init && req.backend == BackendKind::Qemu {
                let initrd = oci_microvm::write_initrd(&req, &workspace, guest_cid)
                    .context("writing the microVM's initramfs")?;
                req.initrd = Some(initrd.clone());
                record.request.initrd = Some(initrd);
            }
            // The VM has not been launched, so its disk is ours to write. A raw ext4 clone gets the agent token
            // directly (no seed disk needed for it); anything else keeps the cloud-init copy added above.
            if needs_cid
                && !fluxvm_apple::macos_install::is_macos_install(&req)
                && vz_token_disk_injection_eligible(
                    &req,
                    fluxvm_image::storage::disk_format(req.backend, req.storage) == "raw",
                    false,
                )
                .is_ok()
            {
                let token = req
                    .agent
                    .as_ref()
                    .and_then(|a| a.token.clone())
                    .unwrap_or_default();
                let target = provisioned.disk.clone();
                let injected = tokio::task::spawn_blocking(move || {
                    fluxvm_diskinject::inject_agent_token(&target, &token)
                })
                .await
                .context("agent token injection worker panicked")?;
                match injected {
                    Ok(_) => {
                        strip_vz_agent_token_from_cloud_init(&mut req);
                        strip_vz_agent_token_from_cloud_init(&mut record.request);
                        tracing::info!(vm = %id, "agent token injected into the root disk");
                    }
                    Err(e) => {
                        // Unsupported / Corrupt / NoRoot / Invalid (and I/O): cloud-init already carries the token.
                        tracing::warn!(
                            vm = %id,
                            error = %e,
                            "offline agent token injection failed; using cloud-init"
                        );
                    }
                }
            }
            // The SSH public key(s) go onto the same raw root disk; the cloud-init copy is dropped only when every key made it
            // there and cloud-init would have installed them for root (otherwise it stays, as the fallback or the real copy).
            if !fluxvm_apple::macos_install::is_macos_install(&req)
                && let Ok(plan) = vz_ssh_key_disk_injection_plan(
                    &req,
                    fluxvm_image::storage::disk_format(req.backend, req.storage) == "raw",
                    false,
                )
            {
                let target = provisioned.disk.clone();
                let keys = plan.keys.clone();
                let injected = tokio::task::spawn_blocking(move || {
                    keys.iter()
                        .try_for_each(|k| fluxvm_diskinject::inject_ssh_key(&target, k).map(drop))
                })
                .await
                .context("SSH key injection worker panicked")?;
                match injected {
                    Ok(()) if plan.cloud_init_redundant => {
                        strip_vz_ssh_keys_from_cloud_init(&mut req);
                        strip_vz_ssh_keys_from_cloud_init(&mut record.request);
                        tracing::info!(vm = %id, "SSH public key injected into the root disk");
                    }
                    Ok(()) => {
                        tracing::info!(vm = %id, "SSH public key also injected into root's authorized_keys");
                    }
                    Err(e) => {
                        tracing::warn!(
                            vm = %id,
                            error = %e,
                            "offline SSH key injection failed; using cloud-init"
                        );
                    }
                }
            }
            record.lvm_lv = provisioned.lvm_lv.clone();
            record.nbd_pid = provisioned.nbd_pid;
            vm_ops::ensure_not_being_deleted(id)?;
            if let Some(pid) = provisioned.nbd_pid {
                let start_time = journal::proc_start_time(pid);
                let _ = op.record(journal::Resource::NbdPid { pid, start_time });
            }
            for d in &req.data_disks {
                let backing = self.check_disk_source(&d.backing)?;
                fluxvm_qemu::disks::create_overlay(&self.cfg, &workspace, &d.name, &backing)
                    .await
                    .with_context(|| format!("creating data disk {:?}", d.name))?;
                if let Some(io) = &d.io {
                    fluxvm_qemu::disks::set_disk_io(&workspace, &d.name, io)
                        .with_context(|| format!("data disk {:?} io", d.name))?;
                }
            }
            // Network prep runs before the cloud-init seed: a static
            // network-config (CloudInitSpec.static_network) needs the
            // guest's reserved address, which only exists once
            // fluxvm_network::prepare has actually created the namespace
            // (see fluxvm_network::netns::NetnsHandle).
            let network = fluxvm_network::prepare(&self.cfg, id, &req.network).await?;
            let dataplane_if = fluxvm_network::dataplane_interface(id, &network);
            let network_spec_for_dataplane = network.spec.clone();
            record.tap_name = network.tap_name.clone();
            record.netns = network.netns.clone();
            record.dhcp_leasefile = network.dhcp_leasefile.clone();
            record.guest_ip = network.guest_ip.clone();

            let effective_cloud_init = Self::effective_cloud_init(&req);
            // The daemon chooses a Linux vz guest's SSH host key, so that over the shared NAT it can tell that guest apart.
            if req.backend == BackendKind::Vz
                && effective_cloud_init.is_some()
                && !req
                    .apple
                    .as_ref()
                    .is_some_and(|a| a.guest_os == fluxvm_core::model::AppleGuest::Macos)
            {
                fluxvm_apple::ssh::ensure_host_key(&workspace)
                    .context("creating the guest's SSH host key")?;
            }
            let static_net = network
                .guest_cidr
                .as_deref()
                .zip(network.gateway.as_deref());
            let native_kvm = req.backend == BackendKind::FluxVm
                && self.cfg.fluxvm_engine == fluxvm_core::config::FluxVmEngine::Kvm;
            let seed = match &effective_cloud_init {
                Some(ci) if native_kvm => {
                    let disk = record.disk.clone();
                    let workspace = workspace.clone();
                    let ci = ci.clone();
                    let static_net = static_net.map(|(cidr, gateway)| (cidr.to_owned(), gateway.to_owned()));
                    tokio::task::spawn_blocking(move || {
                        fluxvm_image::cloudinit::inject_nocloud_raw(
                            &disk,
                            &workspace,
                            &ci,
                            static_net.as_ref().map(|(cidr, gateway)| (cidr.as_str(), gateway.as_str())),
                        )
                    })
                    .await
                    .context("native KVM NoCloud worker panicked")??;
                    None
                }
                Some(ci) => Some(
                    fluxvm_image::cloudinit::build_seed(&self.cfg, &workspace, ci, static_net)
                        .await?,
                ),
                None => None,
            };
            record.seed_disk = seed.clone();
            if !launch {
                if req.backend != BackendKind::Vz {
                    bail!("creating a VM without launching it needs the vz backend");
                }
                record.status = VmStatus::Stopped;
                record.achieved_security_profile =
                    fluxvm_core::security::achieved_security_profile(requested_profile, &caps);
                return Ok(());
            }

            // QEMU talks straight to the guest_cid over a real kernel vsock
            // device; Cloud Hypervisor/Firecracker instead proxy vsock over
            // a UDS the VMM creates at launch, so only they need a path.
            let vsock_socket = match (guest_cid, req.backend) {
                (Some(_), BackendKind::Qemu) => None,
                (Some(_), _) => Some(workspace.join("vsock.sock")),
                (None, _) => None,
            };

            let guest_cidr_for_policy = network
                .guest_cidr
                .clone()
                .or_else(|| record.guest_ip.as_ref().map(|ip| format!("{ip}/32")));

            // Fabric and most production drivers use QEMU/CH/FC with TAP+netns;
            // attach the VM-edge dataplane for every backend (not only flux-vm).
            // The Apple backend uses VZ NAT, which has no host-side interface to attach to.
            if req.backend != BackendKind::Vz {
                let allow_cidrs = if self.cfg.sandbox.egress_allow_domains.is_empty() {
                    vec![]
                } else {
                    fluxvm_network::egress::resolve_allow_cidrs(
                        &self.cfg.sandbox.egress_allow_domains,
                    )
                    .await
                };
                if let Err(e) = fluxvm_network::dataplane::apply_sandbox_policy(
                    &self.cfg,
                    id,
                    dataplane_if.as_deref(),
                    guest_cidr_for_policy.as_deref(),
                    &allow_cidrs,
                    req.pod_uid.as_deref(),
                ) {
                    if is_direct(&network_spec_for_dataplane)
                        || self.cfg.sandbox.dataplane.required
                        || self.cfg.sandbox.dataplane.mode
                            != fluxvm_core::config::DataplaneMode::Legacy
                    {
                        return Err(e).context("applying VM dataplane before launch");
                    }
                    tracing::warn!(vm = %id, error = %e, "VM dataplane apply failed");
                }
            }

            vm_ops::ensure_not_being_deleted(id)?;
            let scope = self.prepare_scope(id, req.backend, req.memory_mib);
            let ctx = LaunchContext {
                id,
                workspace: workspace.clone(),
                disk: record.disk.clone(),
                seed_disk: seed,
                log_path: log_path.clone(),
                network,
                guest_cid,
                vsock_socket,
                disk_format: fluxvm_image::storage::disk_format(req.backend, req.storage),
                nbd_export: provisioned.nbd_export,
                machine_type: None,
                cgroup: scope.as_ref().map(|s| s.path().to_path_buf()),
            };
            // Before the guest runs: a microVM with an allow-list never starts without its proxy.
            self.ensure_microvm_egress(id, &req, guest_cid, &workspace)
                .await?;
            let launch = backend(req.backend)?.launch(&self.cfg, &req, &ctx).await?;
            record.pid = Some(launch.pid);
            record.control_socket = launch.control_socket;
            record.jail_path = launch.jail_path;
            record.vsock_socket = launch.vsock_socket;
            record.virtiofsd_pids = launch.virtiofsd_pids;
            record.swtpm_pid = launch.swtpm_pid;
            if req.qga.as_ref().is_some_and(|q| q.enabled) {
                record.qga_socket = Some(workspace.join("qga.sock"));
            }
            self.attach_cgroup(id, launch.pid, &mut record, &req.vfio_devices);
            if let Some(scope) = scope {
                scope.keep();
            }
            self.pin_numa_vcpus(id, &req, &fluxvm_qemu::qmp_socket(&record))
                .await;
            record.status = VmStatus::Running;
            if req.backend == BackendKind::FluxVm
                && !self.cfg.sandbox.egress_proxy_listen.is_empty()
            {
                if let Ok(addr) = self.cfg.sandbox.egress_proxy_listen.parse::<std::net::SocketAddr>()
                {
                    if let Err(e) = fluxvm_network::egress::apply_egress_redirect(addr.port()) {
                        tracing::warn!(vm = %id, error = %e, "egress redirect nftables apply failed");
                    }
                }
            }
            if requested_profile.requires_measurement_chain() && req.backend == BackendKind::Qemu
            {
                let firmware = self.cfg.qemu_ovmf_code.as_deref();
                let evidence = fluxvm_core::security::collect_measured_evidence(
                    fluxvm_core::security::MeasuredLaunchInputs {
                        image: &record.disk,
                        firmware,
                        kernel: req.kernel.as_deref(),
                        catalog_signed,
                        secure_boot: req.secure_boot.unwrap_or(false),
                        vtpm_attached: req.tpm.unwrap_or(false),
                    },
                )?;
                fluxvm_core::security::write_evidence(&workspace, &evidence)?;
                record.security_evidence = Some(evidence);
            }
            record.achieved_security_profile =
                fluxvm_core::security::achieved_security_profile(requested_profile, &caps);
            Ok(())
        }
        .await;

        if let Err(e) = result {
            self.microvm_egress.release(id);
            let _ = fluxvm_network::dataplane::remove_sandbox_policy(&self.cfg, id);
            if let Some(tap) = &record.tap_name {
                let _ = fluxvm_network::cleanup(
                    &self.cfg.state_dir,
                    id,
                    &req.network,
                    tap,
                    record.netns.as_deref(),
                )
                .await;
            }
            // A later step (network prep, launch) can fail after the disk
            // was already provisioned — don't leak the LV/qemu-nbd process.
            if let Some(lv) = &record.lvm_lv {
                let _ = fluxvm_image::storage::cleanup_lvm_lv(lv).await;
            }
            if record.nbd_pid.is_some() {
                let _ = fluxvm_image::storage::cleanup_nbd(&record.workspace).await;
            }
            if req.storage == StorageBackend::Shared {
                self.release_shared_disk(&req.image, id);
            }
            record.status = VmStatus::Failed;
            record.error = Some(format!("{e:#}"));
            // Kept for its error and console log, but it no longer holds the name.
            record
                .labels
                .insert(CREATE_FAILED_LABEL.into(), "true".into());
            self.store.update(record.clone()).await?;
            op.finish();
            return Err(e);
        }
        self.touch_activity(id).await;
        self.store.update(record.clone()).await?;
        op.finish();
        metrics::record_vm_create(started.elapsed().as_millis() as u64);
        let vm_id = record.id.to_string();
        let tenant = record.request.tenant.clone().unwrap_or_default();
        audit_event(
            "vm.create",
            &[
                ("vm_id", &vm_id),
                ("name", &record.name),
                ("tenant", &tenant),
                ("image_sha256", &image_sha256),
                ("signed_by", &signed_by),
            ],
        );
        Ok(record)
    }

    /// The private `vz` networks in use, optionally only those with members of `tenant`.
    pub async fn vznets(&self, tenant: Option<&str>) -> Vec<fluxvm_apple::vznet::NetworkSummary> {
        let vms: Vec<VmRecord> = self
            .store
            .list()
            .await
            .into_iter()
            .filter(|v| tenant.is_none() || v.request.tenant.as_deref() == tenant)
            .collect();
        fluxvm_apple::vznet::summarize(vms.iter().filter_map(|v| {
            let nets = v.request.apple.as_ref()?.networks.as_slice();
            let status = serde_json::to_value(v.status)
                .ok()
                .and_then(|s| s.as_str().map(str::to_owned))
                .unwrap_or_default();
            Some((v.id, v.name.as_str(), status, nets))
        }))
    }

    pub async fn list(&self) -> Vec<VmRecord> {
        self.store
            .list()
            .await
            .into_iter()
            .map(Self::with_guest_ip)
            .collect()
    }

    /// [`Self::list`], failing instead of reading an unreadable store as empty.
    pub async fn try_list(&self) -> Result<Vec<VmRecord>> {
        let all = self.store.try_list().await?;
        Ok(all.into_iter().map(Self::with_guest_ip).collect())
    }

    /// Per-token `max_vms_per_token`/`max_memory_mib_per_token` enforcement
    /// for `create_vm` and `create_sandbox` (`fluxvm-api`) alike -- shared
    /// here rather than duplicated per call site since both need the exact
    /// same accounting. `actor` is the caller's own token identity
    /// (`AuditActor`); `req` is the about-to-be-created VM/sandbox's
    /// resolved `CreateVmRequest`.
    ///
    /// Previously counted every VM on the node from every token
    /// ("conservative", per this function's own prior comment) against
    /// each token's own quota -- a real correctness bug, and dangerous in
    /// the untrusted-multi-tenant direction specifically: with two tokens
    /// both configured with a quota of 10, the first token to reach 10 VMs
    /// blocked every *other* token from creating any more. A quota meant
    /// to contain a noisy tenant instead let that tenant deny service to
    /// every other tenant. Now filtered to `created_by_token == actor` --
    /// stamped server-side in `create_vm`/`create_sandbox`, never settable
    /// from the request body, so this can't be spoofed by a client either.
    pub fn host_security_capabilities(&self) -> fluxvm_core::security::HostCapabilities {
        fluxvm_core::security::HostCapabilities::discover(&self.cfg)
    }

    pub async fn release_test_secret(
        &self,
        id: Uuid,
    ) -> Result<fluxvm_core::security::SecretRelease> {
        let vm = self.get(id).await?;
        let policy = vm
            .request
            .measurement_policy
            .as_ref()
            .context("VM has no measurement_policy")?;
        let evidence = match &vm.security_evidence {
            Some(ev) => ev.clone(),
            None => fluxvm_core::security::read_evidence(&vm.workspace)
                .context("no security evidence on record or disk")?,
        };
        Ok(fluxvm_core::security::release_test_secret(
            &evidence, policy,
        ))
    }

    pub async fn enforce_token_quotas(
        &self,
        actor: Option<&str>,
        req: &CreateVmRequest,
    ) -> Result<()> {
        let Some(actor) = actor else {
            return Ok(());
        };
        if actor == "anonymous-admin" || actor == "none" {
            return Ok(());
        }
        let ledger =
            fluxvm_core::policy::ledger_with_reservations(&self.store.quota_ledger().await?);
        if let Err(e) = fluxvm_core::policy::enforce_token_totals(
            actor,
            req.vcpus,
            req.memory_mib,
            self.cfg.auth.max_vms_per_token,
            self.cfg.auth.max_memory_mib_per_token,
            &ledger,
        ) {
            let reason = e.to_string();
            audit_event("quota.deny", &[("token", actor), ("reason", &reason)]);
            return Err(e);
        }
        Ok(())
    }

    pub async fn get(&self, id: Uuid) -> Result<VmRecord> {
        self.store
            .get(id)
            .await
            .context("VM not found")
            .map(Self::with_guest_ip)
    }

    /// Resolves `guest_ip` fresh from the DHCP lease file on every read
    /// rather than trusting a stored value, since leases renew and this is
    /// cheap (one small file read, only for netns-networked VMs). Not
    /// persisted back to the store -- the store keeps `dhcp_leasefile`
    /// (stable) and leaves `guest_ip` for the caller to fill in, same as
    /// this method does for every API response.
    fn with_guest_ip(mut record: VmRecord) -> VmRecord {
        // Apple backend: the guest reports its NAT address on the serial console and the runner records it.
        if record.backend == BackendKind::Vz {
            if let Some(ip) = fluxvm_apple::read_guest_ip(&record.workspace) {
                record.guest_ip = Some(ip);
            }
            return record;
        }
        let mac = match &record.request.network {
            NetworkSpec::Tap { mac: Some(m), .. } => m.as_str(),
            _ => return record,
        };
        let Some(leasefile) = &record.dhcp_leasefile else {
            return record;
        };
        // The address is reserved (dnsmasq --dhcp-host) the moment the
        // namespace is created -- record.guest_ip is already set to it at
        // create/start time. A lease-file hit here just confirms the guest
        // actually completed a DHCP handshake for it; a miss does *not*
        // mean "not known", it means either the guest hasn't DHCP'd yet or
        // (CloudInitSpec.static_network) never will, since the address was
        // configured directly and no DHCP exchange happens at all. Either
        // way, keep the already-known reservation rather than clearing it.
        if let Some(ip) = fluxvm_network::netns::guest_ip_from_lease(leasefile, mac) {
            record.guest_ip = Some(ip);
        }
        record
    }

    /// Relaunch a `Stopped` VM from its existing disk/seed — unlike
    /// `create`, this skips image cloning, guest-agent token injection, and
    /// cloud-init seed generation, since all of that already happened the
    /// first time this record was created and is still sitting on disk.
    /// Only network device prep is redone (the tap/macvtap was torn down on
    /// stop). Added for consumers keyed by a name/register-then-start model
    /// (zyvor-fabric's `driver-core::VMDriver::start`) that need to resume a
    /// VM without repeating create-time work.
    ///
    /// Refused with a conflict while a restore or a start from a snapshot runs
    /// on the VM; otherwise waits for any other lifecycle operation to end.
    pub async fn start(self: &Arc<Self>, id: Uuid) -> Result<VmRecord> {
        vm_ops::ensure_no_restore(id)?;
        let _lock = self.lock_vm(id).await?;
        self.start_impl(id, None).await
    }

    /// See [`vm_lock`]: held by everything that starts, stops or replaces a VM.
    pub(crate) async fn lock_vm(&self, id: Uuid) -> Result<vm_lock::VmLock> {
        // An unknown id must not leave a lock file behind.
        self.get(id).await?;
        let waited = std::time::Instant::now();
        let lock = vm_lock::acquire(&self.cfg.state_dir, id).await?;
        let waited = waited.elapsed();
        // Every power action queues here behind an operation already running on the VM (a snapshot, a start).
        if waited >= SLOW_LOCK_WAIT {
            tracing::info!(
                vm = %id,
                waited_ms = waited.as_millis() as u64,
                "waited for another operation on this VM to finish before this one could start"
            );
        }
        Ok(lock)
    }

    /// Same as [`Self::start`], but restores from a prior [`Self::create_vm_snapshot`]
    /// tag. QEMU/CH use `loadvm_tag` / `--restore`; Firecracker and FluxVm use
    /// dedicated snapshot-load paths (they ignore `loadvm_tag` on cold launch).
    ///
    /// Runs in its own task ([`vm_ops`]): it finishes even if the caller stops waiting.
    pub async fn start_from_snapshot(self: &Arc<Self>, id: Uuid, tag: &str) -> Result<VmRecord> {
        self.spawn_start_from_snapshot(id, tag)?.wait().await
    }

    /// [`Self::start_from_snapshot`] without waiting for it.
    pub fn spawn_start_from_snapshot(
        self: &Arc<Self>,
        id: Uuid,
        tag: &str,
    ) -> Result<vm_ops::Detached<VmRecord>> {
        validate_snapshot_tag(tag)?;
        let (m, owned) = (self.clone(), tag.to_string());
        vm_ops::detach(id, vm_ops::VmOpKind::StartFromSnapshot, tag, async move {
            let _lock = m.lock_vm(id).await?;
            m.start_from_snapshot_inner(id, &owned).await
        })
    }

    /// The caller holds [`Self::lock_vm`].
    pub(crate) async fn start_from_snapshot_inner(
        self: &Arc<Self>,
        id: Uuid,
        tag: &str,
    ) -> Result<VmRecord> {
        let vm = self.get(id).await?;
        fluxvm_core::security::check_operation(
            vm.requested_security_profile,
            fluxvm_core::security::VmOperation::SnapshotRestore,
        )?;
        if let Some(e) = snapshot_backend_error(vm.backend) {
            bail!(e);
        }
        // A snapshot is loaded by a new VMM: answering for a live one would claim a restore that did not happen.
        if vm.status == VmStatus::Running || paused_with_a_vmm(&vm).await {
            return Err(vm_restore::RestoreError::Conflict(format!(
                "VM {id} is {}; stop it before starting it from a snapshot",
                if vm.status == VmStatus::Running {
                    "running"
                } else {
                    "paused"
                }
            ))
            .into());
        }
        self.check_snapshot_restorable(id, tag).await?;
        match vm.backend {
            BackendKind::Firecracker => self.start_firecracker_from_snapshot(id, tag).await,
            BackendKind::FluxVm => self.start_fluxvm_from_snapshot(id, tag).await,
            _ => self.start_impl(id, Some(tag)).await,
        }
    }

    /// Refuses a QEMU snapshot that would fail to load into this VM, with the
    /// reason. Changes nothing and works while the VM runs, so call it before
    /// stopping a VM in order to restore it.
    pub async fn check_snapshot_restorable(&self, id: Uuid, tag: &str) -> Result<()> {
        use fluxvm_qemu::topology::Refusal;
        validate_snapshot_tag(tag)?;
        let vm = self.get(id).await?;
        if vm.backend != BackendKind::Qemu {
            return Ok(());
        }
        match fluxvm_qemu::topology::check(&self.cfg, &vm, tag).await? {
            None => Ok(()),
            Some(Refusal::NoSnapshot(m)) => Err(vm_restore::RestoreError::NoSnapshot(m).into()),
            Some(Refusal::Incompatible(m)) => Err(vm_restore::RestoreError::Conflict(m).into()),
        }
    }

    async fn start_firecracker_from_snapshot(
        self: &Arc<Self>,
        id: Uuid,
        tag: &str,
    ) -> Result<VmRecord> {
        let started = std::time::Instant::now();
        let mut vm = self.get(id).await?;
        let dest = vm.workspace.join("snapshots").join(tag);
        fluxvm_firecracker::snapshot::assert_snapshot_dir(&dest)?;

        let network = fluxvm_network::prepare(&self.cfg, id, &vm.request.network).await?;
        vm.tap_name = network.tap_name.clone();
        vm.netns = network.netns.clone();
        vm.dhcp_leasefile = network.dhcp_leasefile.clone();
        vm.guest_ip = network.guest_ip.clone();

        let log_path = vm.workspace.join("vm.log");
        let vsock = vm.vsock_socket.clone();
        let scope = self.prepare_scope(id, vm.backend, vm.request.memory_mib);
        let result = fluxvm_firecracker::snapshot::snapshot_restore(
            &self.cfg,
            &vm.workspace,
            &dest,
            &log_path,
            vsock.as_deref(),
            network.netns.as_deref(),
            scope.as_ref().map(|s| s.path()),
        )
        .await;

        match result {
            Ok((pid, api)) => {
                vm.pid = Some(pid);
                vm.control_socket = Some(api);
                let vfio = vm.request.vfio_devices.clone();
                self.attach_cgroup(id, pid, &mut vm, &vfio);
                if let Some(scope) = scope {
                    scope.keep();
                }
                vm.status = VmStatus::Running;
                vm.error = None;
                self.store.update(vm.clone()).await?;
                metrics::record_vm_start(started.elapsed().as_millis() as u64);
                Ok(vm)
            }
            Err(e) => {
                if let Some(tap) = &vm.tap_name {
                    let _ = fluxvm_network::cleanup(
                        &self.cfg.state_dir,
                        id,
                        &vm.request.network,
                        tap,
                        vm.netns.as_deref(),
                    )
                    .await;
                }
                vm.status = VmStatus::Failed;
                vm.error = Some(format!("{e:#}"));
                self.store.update(vm.clone()).await?;
                Err(e)
            }
        }
    }

    async fn start_fluxvm_from_snapshot(self: &Arc<Self>, id: Uuid, tag: &str) -> Result<VmRecord> {
        let started = std::time::Instant::now();
        let mut vm = self.get(id).await?;
        let dest = vm.workspace.join("snapshots").join(tag);
        let meta = dest.join("snap");
        if !meta.exists() {
            bail!(
                "FluxVm snapshot metadata missing at {} (create with POST .../snapshot first)",
                meta.display()
            );
        }

        // A snapshot taken with other data disks cannot be loaded here. Say so before
        // anything changes: this refusal must leave the VM stopped, not failed.
        let raw = tokio::fs::read(&meta)
            .await
            .with_context(|| format!("reading {}", meta.display()))?;
        vm_restore::check_data_disks_match(
            &vm.disk,
            &vm_restore::data_disk_pairs(&raw, &vm.disk)?,
        )?;

        // The disk is about to be replaced, so a shared one must be this VM's.
        let shared = vm.request.storage == StorageBackend::Shared;
        if shared {
            self.claim_shared_disk(&vm.disk, id, &[]).await?;
        }
        let network = match fluxvm_network::prepare(&self.cfg, id, &vm.request.network).await {
            Ok(network) => network,
            Err(e) => {
                if shared {
                    self.release_shared_disk(&vm.disk, id);
                }
                return Err(e);
            }
        };
        vm.tap_name = network.tap_name.clone();
        vm.netns = network.netns.clone();
        vm.dhcp_leasefile = network.dhcp_leasefile.clone();
        vm.guest_ip = network.guest_ip.clone();

        let api = vm.workspace.join("fluxvm.sock");
        let log_path = vm.workspace.join("vm.log");
        let mut disk = None;
        let mut disk_ms = 0;
        let restored: Result<()> = async {
            // A crash mid-copy leaves only this file, which `reconcile()` removes.
            let op = journal::OpGuard::begin(
                &self.cfg.state_dir,
                journal::OpKind::Restore,
                Uuid::new_v4(),
                id,
                vec![journal::Resource::TempFile {
                    path: vm.disk.with_extension("restore.tmp"),
                }],
            )
            .context("journaling restore intent")?;
            let placed = snapshot_disk::SnapshotDisk::put_in_place(&meta, &vm.disk).await;
            op.finish();
            disk_ms = started.elapsed().as_millis() as u64;
            let metadata = disk.insert(placed?).metadata().to_path_buf();
            let scope = self.prepare_scope(id, vm.backend, vm.request.memory_mib);
            let mut child = self
                .restore_in_new_hypervisor(
                    network.netns.as_deref(),
                    &api,
                    &log_path,
                    metadata,
                    scope.as_ref().map(|s| s.path()),
                )
                .await?;
            let pid = child
                .id()
                .context("fluxvm-hypervisor exited after the restore")?;
            vm.pid = Some(pid);
            vm.control_socket = Some(api.clone());
            let vfio = vm.request.vfio_devices.clone();
            self.attach_cgroup(id, pid, &mut vm, &vfio);
            if let Some(scope) = scope {
                scope.keep();
            }
            vm.status = VmStatus::Running;
            vm.error = None;
            if let Err(e) = self.store.update(vm.clone()).await {
                process::kill_tree(&mut child).await;
                return Err(e);
            }
            Ok(())
        }
        .await;

        if let Err(mut e) = restored {
            // The hypervisor is gone by now, so nothing runs on the new disk.
            if let Some(Err(undo)) = disk.take().map(|d| d.undo()) {
                e = e.context(format!("{undo:#}"));
            }
            if shared {
                self.release_shared_disk(&vm.disk, id);
            }
            if let Some(cgroup_path) = vm.cgroup_path.take() {
                let _ = fluxvm_network::qemu_cgroup::detach(
                    &self.cfg.sandbox.dataplane,
                    id,
                    &cgroup_path,
                );
                if let Ok(mgr) = fluxvm_cgroup::CgroupManager::from_path(cgroup_path) {
                    let _ = mgr.remove();
                }
            }
            if let Some(tap) = &vm.tap_name
                && let Err(cleanup) = fluxvm_network::cleanup(
                    &self.cfg.state_dir,
                    id,
                    &vm.request.network,
                    tap,
                    vm.netns.as_deref(),
                )
                .await
            {
                tracing::warn!(vm = %id, error = %format!("{cleanup:#}"), "removing the network after a failed snapshot start");
            }
            vm.netns = None;
            vm.pid = None;
            vm.control_socket = None;
            vm.status = VmStatus::Failed;
            vm.error = Some(format!("{e:#}"));
            self.store.update(vm.clone()).await?;
            return Err(e);
        }
        if let Some(disk) = disk {
            disk.keep();
        }
        let total_ms = started.elapsed().as_millis() as u64;
        tracing::info!(vm = %id, disk_ms, vmm_ms = total_ms.saturating_sub(disk_ms), total_ms, "snapshot start timing");
        metrics::record_vm_start(total_ms);
        Ok(vm)
    }

    /// Starts a `fluxvm-hypervisor` and loads the snapshot described by `meta` into it. On `Err` neither the
    /// hypervisor nor anything it started is left running.
    async fn restore_in_new_hypervisor(
        &self,
        netns: Option<&str>,
        api: &std::path::Path,
        log_path: &std::path::Path,
        meta: std::path::PathBuf,
        cgroup: Option<&std::path::Path>,
    ) -> Result<tokio::process::Child> {
        let _ = tokio::fs::remove_file(api).await;
        let args = vec!["--api-sock".into(), api.display().to_string()];
        let (program, args) = process::netns_wrap(netns, &self.cfg.fluxvm_hypervisor_binary, &args);
        let mut child = process::spawn_in_cgroup(
            &program,
            &args,
            log_path,
            &[
                (
                    "FLUXVM_FIRECRACKER_BINARY",
                    self.cfg.firecracker_binary.as_str(),
                ),
                (
                    "FLUXVM_ENGINE",
                    match self.cfg.fluxvm_engine {
                        fluxvm_core::config::FluxVmEngine::Firecracker => "firecracker",
                        fluxvm_core::config::FluxVmEngine::Kvm => "kvm",
                    },
                ),
            ],
            cgroup,
        )
        .await?;

        let loaded: Result<()> = async {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
            loop {
                if let Some(status) = child.try_wait()? {
                    bail!(
                        "fluxvm-hypervisor exited before the snapshot restore ({status}); see {}",
                        log_path.display()
                    );
                }
                if tokio::time::Instant::now() > deadline {
                    bail!("fluxvm-hypervisor API not ready for snapshot restore");
                }
                match fluxvm_hypervisor::control::request(api, &fluxvm_hypervisor::ApiRequest::Ping)
                    .await
                {
                    Ok(_) => break,
                    Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
                }
            }
            let req = fluxvm_hypervisor::ApiRequest::SnapshotRestore { path: meta };
            match fluxvm_hypervisor::control::request(api, &req).await? {
                fluxvm_hypervisor::ApiResponse::Ok { .. } => Ok(()),
                fluxvm_hypervisor::ApiResponse::Error { message } => bail!("{message}"),
                other => bail!("unexpected restore response: {other:?}"),
            }
        }
        .await;

        if let Err(e) = loaded {
            process::kill_tree(&mut child).await;
            let _ = tokio::fs::remove_file(api).await;
            return Err(e);
        }
        Ok(child)
    }

    // ZYVOR_RUNTIME_BOUNDARY_V1: FluxVM performs the VMM transport; Fabric chooses hosts/policy.
    pub async fn start_migration(
        &self,
        id: Uuid,
        request: &fluxvm_core::model::MigrationStartRequest,
    ) -> Result<fluxvm_core::model::MigrationStatus> {
        let vm = self.get(id).await?;
        if vm.status != VmStatus::Running {
            bail!(
                "live migration requires a running VM (status={:?})",
                vm.status
            );
        }
        if vm.request.network.is_direct() {
            bail!("live migration of a direct-datapath VM is refused until a two-host test exists");
        }
        if let Some(tls) = &request.tls {
            validate_migration_tls_spec(tls, &self.cfg)?;
        }
        let vm_id = id.to_string();
        audit_event(
            "migration.start",
            &[("vm_id", &vm_id), ("destination", &request.destination)],
        );
        let quiesced = fluxvm_network::ebpf::attachment_status(&self.cfg.sandbox.dataplane, id)
            .map(|status| status.attached)
            .unwrap_or(false);
        if quiesced {
            if let Err(e) = fluxvm_network::migration_state::quiesce(&self.cfg, id) {
                if let Err(resume) = fluxvm_network::migration_state::resume(&self.cfg, id) {
                    tracing::warn!(vm = %id, error = %resume, "resuming dataplane after quiesce failed");
                }
                return Err(e);
            }
        }
        // A netns VM's QEMU cannot reach host-namespace addresses, and the
        // QEMU egress hook (fluxvm_qemu_egress) drops non-loopback dials from
        // any QEMU: hand it a workspace socket that FluxVM relays to the TCP
        // destination.
        let mut request = request.clone();
        if vm.backend == BackendKind::Qemu
            && let Some(dest) = migration_relay::tcp_target(&request.destination)
        {
            // Over a UNIX socket QEMU has no host to verify the peer
            // certificate against.
            if let Some(tls) = request.tls.as_mut()
                && tls.tls_hostname.is_none()
            {
                tls.tls_hostname = Some(migration_relay::tcp_host(dest).to_string());
            }
            let sock = vm.workspace.join(live_migration::OUTGOING_SOCKET);
            let ws = vm.workspace.clone();
            migration_relay::spawn_unix_to_tcp(
                sock.clone(),
                dest.to_string(),
                std::time::Duration::from_secs(3600),
                move || ws.exists(),
            )
            .context("starting the migration relay")?;
            request.destination = migration_relay::unix_uri(&sock);
        }
        let request = &request;
        let started = match vm.backend {
            BackendKind::Qemu => fluxvm_qemu::migration_start(&self.cfg, &vm, request).await,
            BackendKind::CloudHypervisor => {
                fluxvm_cloud_hypervisor::migration_start(&self.cfg, &vm, request).await
            }
            other => Err(anyhow::anyhow!(
                "live migration contract v1 supports qemu only (backend={other:?})"
            )),
        };
        // QEMU can return Ok(Failed); keep the dataplane quiesced only while
        // migration is still in flight (Active/Setup/…).
        let should_resume = match &started {
            Err(_) => true,
            Ok(status) => matches!(
                status.phase,
                MigrationPhase::Failed | MigrationPhase::Cancelled
            ),
        };
        if quiesced && should_resume {
            if let Err(e) = fluxvm_network::migration_state::resume(&self.cfg, id) {
                tracing::warn!(vm = %id, error = %e, "resuming dataplane after migration start failed");
            }
        }
        started
    }

    pub async fn migration_status(&self, id: Uuid) -> Result<fluxvm_core::model::MigrationStatus> {
        let vm = self.get(id).await?;
        let status = match vm.backend {
            BackendKind::Qemu => fluxvm_qemu::migration_status(&self.cfg, &vm).await?,
            BackendKind::CloudHypervisor => bail!(
                "Cloud Hypervisor's migration API has no status-polling primitive (send-migration \
                 is fire-and-forget) -- check whether this VM is still Running on this node instead"
            ),
            other => bail!("migration status contract v1 supports qemu only (backend={other:?})"),
        };
        if matches!(
            status.phase,
            MigrationPhase::Failed | MigrationPhase::Cancelled
        ) {
            if let Err(e) = fluxvm_network::migration_state::resume(&self.cfg, id) {
                tracing::warn!(vm = %id, error = %e, "resuming dataplane after terminal migration status");
            }
        }
        Ok(status)
    }

    pub async fn cancel_migration(&self, id: Uuid) -> Result<fluxvm_core::model::MigrationStatus> {
        let vm = self.get(id).await?;
        let status = match vm.backend {
            BackendKind::Qemu => fluxvm_qemu::migration_cancel(&self.cfg, &vm).await?,
            BackendKind::CloudHypervisor => bail!(
                "Cloud Hypervisor's migration API has no cancellation primitive once a migration \
                 has been requested"
            ),
            other => bail!("migration cancel contract v1 supports qemu only (backend={other:?})"),
        };
        if let Err(e) = fluxvm_network::migration_state::resume(&self.cfg, id) {
            tracing::warn!(vm = %id, error = %e, "resuming dataplane after migration cancel");
        }
        let vm_id = id.to_string();
        audit_event("migration.cancel", &[("vm_id", &vm_id)]);
        Ok(status)
    }

    /// `(major, minor)` of the configured QEMU binary, when it can be probed.
    pub fn qemu_version(&self) -> Option<(u32, u32)> {
        fluxvm_qemu::qemu_version(&self.cfg)
    }

    pub fn host_io_support(&self) -> fluxvm_qemu::disks::HostIoSupport {
        fluxvm_qemu::disks::host_io_support(&self.cfg)
    }

    /// Changes bandwidth, downtime limit or auto-converge throttle of an
    /// in-flight migration.
    pub async fn tune_migration(
        &self,
        id: Uuid,
        req: &fluxvm_core::model::MigrationTuneRequest,
    ) -> Result<fluxvm_core::model::MigrationStatus> {
        let vm = self.get(id).await?;
        if vm.backend != BackendKind::Qemu {
            bail!(
                "migration tune contract v1 supports qemu only (backend={:?})",
                vm.backend
            );
        }
        let status = fluxvm_qemu::migration_tune(&self.cfg, &vm, req).await?;
        let vm_id = id.to_string();
        let detail = serde_json::to_string(req).unwrap_or_default();
        audit_event("migration.tune", &[("vm_id", &vm_id), ("params", &detail)]);
        Ok(status)
    }

    /// Switches an armed migration to post-copy. From here on the
    /// destination owns the guest's memory: a failure loses the VM rather
    /// than leaving it running on the source.
    pub async fn start_postcopy(&self, id: Uuid) -> Result<fluxvm_core::model::MigrationStatus> {
        let vm = self.get(id).await?;
        if vm.backend != BackendKind::Qemu {
            bail!(
                "post-copy switch contract v1 supports qemu only (backend={:?})",
                vm.backend
            );
        }
        let status = fluxvm_qemu::migration_start_postcopy(&self.cfg, &vm).await?;
        let vm_id = id.to_string();
        audit_event("migration.postcopy", &[("vm_id", &vm_id)]);
        Ok(status)
    }

    fn receiver_dir(&self) -> std::path::PathBuf {
        self.cfg.state_dir.join("migration-receivers")
    }

    fn read_receiver(&self, id: Uuid) -> Result<fluxvm_core::model::MigrationReceiver> {
        let path = self.receiver_dir().join(format!("{id}.json"));
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("migration receiver {id} not found"))?;
        Ok(serde_json::from_str(&raw)?)
    }

    fn write_receiver(&self, rec: &fluxvm_core::model::MigrationReceiver) -> Result<()> {
        let dir = self.receiver_dir();
        fluxvm_core::private_fs::create_dir(&dir)?;
        let path = dir.join(format!("{}.json", rec.id));
        fluxvm_core::private_fs::write(&path, serde_json::to_vec_pretty(rec)?)?;
        Ok(())
    }

    /// Incoming QEMU only. Cloud Hypervisor, Firecracker, and the in-tree
    /// hypervisor stay unsupported. The receiver does not choose a node.
    pub async fn create_migration_receiver(
        &self,
        mut req: fluxvm_core::model::MigrationReceiverRequest,
    ) -> Result<fluxvm_core::model::MigrationReceiver> {
        if let Some(source) = req.record.take() {
            return self.launch_adopt_receiver(req, *source).await;
        }
        if req.vcpus == 0 || req.memory_mib == 0 {
            bail!("migration receiver needs vcpus and memory_mib (or a source record)");
        }
        let cpu = if req.cpu_model.is_empty() {
            "host"
        } else {
            req.cpu_model.as_str()
        };
        let machine = if req.machine.is_empty() {
            fluxvm_qemu::arch::GuestArch::of(&self.cfg.qemu_binary).machine()
        } else {
            req.machine.as_str()
        };
        fluxvm_qemu::receiver::validate_receiver(cpu, machine, &req.disk)?;
        validate_migration_receiver_request(&req, &self.cfg)?;
        let vcpus = req.vcpus;
        let memory_mib = req.memory_mib;
        if let Err(e) = self
            .store
            .reserve_untracked_host(vcpus, memory_mib, &self.cfg.policy)
            .await
        {
            let reason = e.to_string();
            audit_event("quota.deny", &[("scope", "host"), ("reason", &reason)]);
            return Err(e);
        }
        match self.launch_reserved_receiver(req).await {
            Ok(rec) => Ok(rec),
            Err(e) => {
                if let Err(release) = self.store.release_untracked_host(vcpus, memory_mib).await {
                    tracing::warn!(
                        error = %release,
                        "releasing migration receiver host reservation"
                    );
                }
                Err(e)
            }
        }
    }

    async fn launch_reserved_receiver(
        &self,
        req: fluxvm_core::model::MigrationReceiverRequest,
    ) -> Result<fluxvm_core::model::MigrationReceiver> {
        let id = Uuid::new_v4();
        // Short path under run_dir: state_dir/migration-receivers/<uuid>/qmp.sock overflows
        // sockaddr_un (~104 bytes) on macOS Application Support layouts.
        let workspace = self.cfg.run_dir.join("mr").join(id.to_string());
        let scope = self.prepare_scope(id, BackendKind::Qemu, req.memory_mib);
        let launched = fluxvm_qemu::receiver::launch(
            &self.cfg,
            &workspace,
            &req.disk,
            &req.disk_format,
            req.vcpus,
            req.memory_mib,
            &req.listen_host,
            &req.advertise_host,
            req.listen_port,
            scope.as_ref().map(|s| s.path()),
        )
        .await?;
        warn_if_outside_scope(id, launched.pid);
        let cgroup_path =
            match fluxvm_cgroup::CgroupManager::create_and_migrate(&id.to_string(), launched.pid) {
                Ok(mgr) => Some(mgr.path().to_path_buf()),
                Err(e) => {
                    if let Err(stop) = process::terminate_pid(launched.pid).await {
                        tracing::warn!(
                            receiver = %id,
                            error = %stop,
                            "stopping receiver after cgroup reservation failed"
                        );
                    }
                    let _ = fs::remove_dir_all(&workspace);
                    bail!("migration receiver cgroup reservation failed: {e}");
                }
            };
        if let Some(scope) = scope {
            scope.keep();
        }
        let ttl = req.expires_in_seconds.unwrap_or(600);
        let rec = fluxvm_core::model::MigrationReceiver {
            id,
            uri: launched.uri,
            listen_uri: launched.listen_uri,
            token: Uuid::new_v4().to_string(),
            expires_at_unix: (Utc::now() + Duration::seconds(ttl as i64)).timestamp() as u64,
            pid: launched.pid,
            qmp_socket: launched.qmp_socket,
            workspace,
            disk: req.disk,
            cgroup_path,
            vcpus: req.vcpus,
            memory_mib: req.memory_mib,
            tls: req.tls,
            source_id: None,
            capabilities: req.capabilities,
        };
        if let Err(e) = self.write_receiver(&rec) {
            if let Err(stop) = process::terminate_pid(launched.pid).await {
                tracing::warn!(receiver = %id, error = %stop, "stopping receiver after persisting it failed");
            }
            if let Some(path) = &rec.cgroup_path
                && let Ok(mgr) = fluxvm_cgroup::CgroupManager::from_path(path.clone())
                && let Err(remove) = mgr.remove()
            {
                tracing::warn!(receiver = %id, error = %remove, "removing receiver cgroup after persist failed");
            }
            let _ = fs::remove_dir_all(&rec.workspace);
            return Err(e);
        }
        let vm_id = rec.id.to_string();
        audit_event(
            "migration.receiver",
            &[("receiver_id", &vm_id), ("uri", &rec.uri)],
        );
        Ok(rec)
    }

    pub async fn activate_migration_receiver(
        &self,
        id: Uuid,
        token: &str,
    ) -> Result<fluxvm_core::model::MigrationReceiver> {
        let rec = self.read_receiver(id)?;
        if rec.token != token {
            bail!("migration receiver token does not match");
        }
        if rec.expires_at_unix < Utc::now().timestamp() as u64 {
            bail!("migration receiver {id} has expired");
        }
        let incoming = if rec.listen_uri.is_empty() {
            rec.uri.as_str()
        } else {
            rec.listen_uri.as_str()
        };
        fluxvm_qemu::receiver::activate(
            &rec.qmp_socket,
            incoming,
            rec.tls.as_ref(),
            &rec.capabilities,
        )
        .await?;
        Ok(rec)
    }

    pub async fn delete_migration_receiver(&self, id: Uuid) -> Result<()> {
        let path = self.receiver_dir().join(format!("{id}.json"));
        let mut workspace = self.cfg.run_dir.join("mr").join(id.to_string());
        if let Ok(rec) = self.read_receiver(id) {
            workspace = rec.workspace.clone();
            let needles = [
                rec.workspace.display().to_string(),
                rec.qmp_socket.display().to_string(),
            ];
            if process::process_alive_matching(rec.pid, &needles).await
                && let Err(e) = process::terminate_pid(rec.pid).await
            {
                tracing::warn!(receiver = %id, error = %e, "stopping migration receiver");
            }
            if rec.source_id.is_some()
                && let Some(vm) = self.store.get(id).await
            {
                self.discard_receiver_record(&vm).await;
            }
            if let Some(path) = rec.cgroup_path {
                if let Ok(mgr) = fluxvm_cgroup::CgroupManager::from_path(path) {
                    if let Err(e) = mgr.remove() {
                        tracing::warn!(receiver = %id, error = %e, "removing migration receiver cgroup");
                    }
                }
            }
            if let Err(e) = self
                .store
                .release_untracked_host(rec.vcpus, rec.memory_mib)
                .await
            {
                tracing::warn!(receiver = %id, error = %e, "releasing migration receiver host reservation");
            }
        }
        if path.exists() {
            fs::remove_file(&path)?;
        }
        if workspace.exists() {
            let _ = fs::remove_dir_all(&workspace);
        }
        // Legacy layout before run_dir/mr.
        let legacy = self.receiver_dir().join(id.to_string());
        if legacy.exists() && legacy != workspace {
            let _ = fs::remove_dir_all(&legacy);
        }
        Ok(())
    }

    pub async fn reap_migration_receivers(&self) {
        let dir = self.receiver_dir();
        let Ok(entries) = fs::read_dir(&dir) else {
            return;
        };
        let now = Utc::now().timestamp() as u64;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(rec) = serde_json::from_str::<fluxvm_core::model::MigrationReceiver>(&raw)
            else {
                continue;
            };
            if rec.expires_at_unix >= now {
                continue;
            }
            // The TTL bounds an unclaimed receiver, not a transfer in flight:
            // one still receiving gets a fresh window, which also covers the
            // adopt that follows completion.
            // A completed adopt-mode receiver holds a guest whose source is
            // paused: only whoever decides that migration may remove it.
            if fluxvm_qemu::receiver::incoming_in_progress(&rec.qmp_socket).await
                || (rec.source_id.is_some()
                    && fluxvm_qemu::receiver::incoming_completed(&rec.qmp_socket).await)
            {
                let mut rec = rec;
                rec.expires_at_unix = now + RECEIVER_ACTIVE_GRACE_SECS;
                if let Err(e) = self.write_receiver(&rec) {
                    tracing::warn!(receiver = %rec.id, error = %e, "extending migration receiver TTL");
                }
                continue;
            }
            let _ = self.delete_migration_receiver(rec.id).await;
        }
    }

    /// Set host reservations from the receiver files still on disk. Called
    /// after the startup reap, before the API accepts requests.
    pub async fn sync_receiver_host_quota(&self) -> Result<()> {
        let dir = self.receiver_dir();
        let mut vcpus = 0u64;
        let mut memory_mib = 0u64;
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                    continue;
                }
                let Ok(raw) = fs::read_to_string(&path) else {
                    continue;
                };
                let Ok(rec) = serde_json::from_str::<fluxvm_core::model::MigrationReceiver>(&raw)
                else {
                    continue;
                };
                vcpus = vcpus.saturating_add(u64::from(rec.vcpus));
                memory_mib = memory_mib.saturating_add(rec.memory_mib);
            }
        }
        self.store.set_untracked_host(vcpus, memory_mib).await
    }

    /// Save full VM state so a later [`Self::start_from_snapshot`] can restore it.
    /// QEMU uses an internal `savevm` tag on the VM disk; Cloud Hypervisor /
    /// Firecracker write under `<workspace>/snapshots/<tag>/`; FluxVm uses the
    /// hypervisor control SnapshotSave path (same layout as sandbox snaps).
    pub async fn create_vm_snapshot(self: &Arc<Self>, id: Uuid, tag: &str) -> Result<()> {
        self.create_vm_snapshot_with(id, tag, true).await
    }

    /// [`Self::create_vm_snapshot`], or with `memory: false` a disk-only snapshot: a clone of the disk and firmware
    /// files without saved memory, which a stopped VM can take too and which restores by booting cold. Disk-only
    /// snapshots are implemented for the vz backend.
    pub async fn create_vm_snapshot_with(
        self: &Arc<Self>,
        id: Uuid,
        tag: &str,
        memory: bool,
    ) -> Result<()> {
        self.spawn_vm_snapshot(id, tag, memory)?.wait().await
    }

    /// [`Self::create_vm_snapshot_with`] without waiting for it. Either way the snapshot runs in its own task
    /// ([`vm_ops`]) and finishes even if the caller stops waiting.
    pub fn spawn_vm_snapshot(
        self: &Arc<Self>,
        id: Uuid,
        tag: &str,
        memory: bool,
    ) -> Result<vm_ops::Detached<()>> {
        self.spawn_snapshot(id, tag, memory, None)
    }

    /// The temporary memory snapshot of fork `fork`, marked as that fork's so that its rollback can remove it.
    pub(crate) async fn create_fork_snapshot(
        self: &Arc<Self>,
        id: Uuid,
        tag: &str,
        fork: Uuid,
    ) -> Result<()> {
        self.spawn_snapshot(id, tag, true, Some(fork))?.wait().await
    }

    fn spawn_snapshot(
        self: &Arc<Self>,
        id: Uuid,
        tag: &str,
        memory: bool,
        fork: Option<Uuid>,
    ) -> Result<vm_ops::Detached<()>> {
        validate_snapshot_tag(tag)?;
        if tag.starts_with(fluxvm_qemu::topology::GUARD_PREFIX) {
            bail!(
                "snapshot tags starting with {:?} are reserved",
                fluxvm_qemu::topology::GUARD_PREFIX
            );
        }
        let (m, owned) = (self.clone(), tag.to_string());
        vm_ops::detach(id, vm_ops::VmOpKind::Snapshot, tag, async move {
            m.take_vm_snapshot(id, &owned, memory, fork).await
        })
    }

    async fn take_vm_snapshot(
        self: &Arc<Self>,
        id: Uuid,
        tag: &str,
        memory: bool,
        fork: Option<Uuid>,
    ) -> Result<()> {
        // A macOS guest's checkpoint is an APFS clone plus (with memory) the guest's RAM: refuse early, in plain words, when the
        // volume is too full to take it. An unreadable free-space figure never blocks.
        if let Ok(vm) = self.get(id).await
            && vm.backend == BackendKind::Vz
        {
            let free = tokio::task::spawn_blocking(fluxvm_apple::host_health::probe_free_disk_mib)
                .await
                .ok()
                .flatten();
            if let Some(why) = fluxvm_apple::host_health::checkpoint_space_blocker(
                free,
                vm.request.memory_mib,
                memory,
            ) {
                bail!(why);
            }
        }
        let op = self.begin_snapshot_op(id, tag, fork).await?;
        let taken = if memory {
            self.create_vm_snapshot_inner(id, tag).await
        } else {
            self.create_vm_disk_snapshot_inner(id, tag).await
        };
        if let Err(e) = taken {
            op.failed();
            return Err(e);
        }
        op.succeeded();
        audit_event(
            "vm.snapshot",
            &[
                ("vm_id", &id.to_string()),
                ("tag", tag),
                ("memory", if memory { "true" } else { "false" }),
            ],
        );
        Ok(())
    }

    async fn create_vm_disk_snapshot_inner(self: &Arc<Self>, id: Uuid, tag: &str) -> Result<()> {
        let vm = self.get(id).await?;
        fluxvm_core::security::check_operation(
            vm.requested_security_profile,
            fluxvm_core::security::VmOperation::SnapshotSave,
        )?;
        if vm.backend != BackendKind::Vz {
            bail!(
                "disk-only snapshots are implemented for the vz backend; this VM uses {:?}",
                vm.backend
            );
        }
        if !matches!(
            vm.status,
            VmStatus::Running | VmStatus::Paused | VmStatus::Stopped
        ) {
            bail!(
                "snapshot requires a running, paused or stopped VM (status={:?})",
                vm.status
            );
        }
        fluxvm_apple::snapshot_save_disk(&vm, tag, vm.status == VmStatus::Running).await
    }

    async fn create_vm_snapshot_inner(self: &Arc<Self>, id: Uuid, tag: &str) -> Result<()> {
        let vm = self.get(id).await?;
        fluxvm_core::security::check_operation(
            vm.requested_security_profile,
            fluxvm_core::security::VmOperation::SnapshotSave,
        )?;
        if vm.status != VmStatus::Running && vm.status != VmStatus::Paused {
            bail!(
                "snapshot requires a running or paused VM (status={:?})",
                vm.status
            );
        }
        // Checkpoints hold guest memory and, for some backends, a copy of the seed: private as a whole.
        if vm.backend != BackendKind::Qemu {
            fluxvm_core::private_fs::create_dir(&vm.workspace.join("snapshots"))?;
        }
        if let Some(e) = snapshot_backend_error(vm.backend) {
            bail!(e);
        }
        match vm.backend {
            BackendKind::Qemu => {
                use fluxvm_qemu::topology;
                // Read first: a VM whose devices cannot be recreated is not snapshotted.
                let devices = topology::capture(&vm)
                    .await
                    .with_context(|| format!("snapshot '{tag}' was not taken"))?;
                // An older record must not describe the state about to replace it.
                topology::remove(&vm.workspace, tag);
                fluxvm_qemu::snapshot_save(&self.cfg, &vm, tag).await?;
                topology::save(&vm.workspace, tag, &devices).with_context(|| {
                    format!("snapshot '{tag}' was saved, but its device record was not; it may not restore")
                })
            }
            BackendKind::Vz => fluxvm_apple::snapshot_save(&vm, tag).await,
            BackendKind::CloudHypervisor => {
                // Refuse before a snapshot directory exists: a directory left by a
                // failed snapshot is listed as a snapshot of size 0.
                fluxvm_cloud_hypervisor::check_ch_remote(&self.cfg)?;
                let dest = vm.workspace.join("snapshots").join(tag);
                tokio::fs::create_dir_all(&dest).await?;
                // Cloud Hypervisor saves memory and devices only; the disk is copied while the VM is paused.
                let disk = snapshot_disk::cloud_hypervisor_disk(&vm);
                fluxvm_cloud_hypervisor::snapshot_save(&self.cfg, &vm, &dest, disk.as_deref()).await
            }
            BackendKind::Firecracker => {
                let dest = vm.workspace.join("snapshots").join(tag);
                tokio::fs::create_dir_all(&dest).await?;
                fluxvm_firecracker::snapshot::snapshot_save(&self.cfg, &vm, &dest).await
            }
            BackendKind::FluxVm => {
                let dest = vm.workspace.join("snapshots").join(tag);
                tokio::fs::create_dir_all(&dest).await?;
                // Metadata JSON path; hypervisor writes sibling .mem/.vmstate/.rootfs.
                let meta = dest.join("snap");
                let sock = vm
                    .control_socket
                    .as_ref()
                    .context("FluxVm VM has no control socket")?;
                let req = fluxvm_hypervisor::ApiRequest::SnapshotSave {
                    path: meta,
                    parent: None,
                };
                // The deadline scales with the RAM and root disk being written.
                let disk_bytes = fs::metadata(&vm.disk).map(|m| m.len()).unwrap_or(0);
                let timeout = fluxvm_hypervisor::control::snapshot_save_timeout(
                    vm.request.memory_mib,
                    disk_bytes,
                );
                match fluxvm_hypervisor::control::request_with_timeout(sock, &req, timeout).await {
                    Ok(fluxvm_hypervisor::ApiResponse::Ok { .. }) => Ok(()),
                    Ok(fluxvm_hypervisor::ApiResponse::Error { message }) => {
                        Err(anyhow::anyhow!("{message}"))
                    }
                    Ok(other) => Err(anyhow::anyhow!("unexpected snapshot response: {other:?}")),
                    Err(e) => Err(e),
                }
            }
            _ => unreachable!("snapshot_backend_error already rejected every other backend"),
        }
    }

    async fn start_impl(self: &Arc<Self>, id: Uuid, loadvm_tag: Option<&str>) -> Result<VmRecord> {
        let started = std::time::Instant::now();
        let mut vm = self.get(id).await?;
        // A native container has no VMM to launch: its unit (or launcher) is started again.
        if let Some(m) = container_sandbox::load(&vm)? {
            if loadvm_tag.is_some() {
                bail!("a native container has no snapshots to start from");
            }
            return self.container_start(vm, &m).await;
        }
        if vm.status == VmStatus::Running {
            // The record outlives a VMM that crashed or was lost to a host reboot until `reconcile` sees it, and without
            // a daemon it never does. Answering "already running" then would start nothing.
            if !running_vmm_gone(&vm).await {
                return Ok(vm);
            }
            vm = self.record_vmm_gone(vm).await?;
        }
        // A second VMM would take over the paused one's record and network, and leak it.
        if paused_with_a_vmm(&vm).await {
            return Err(vm_restore::RestoreError::Conflict(format!(
                "VM {id} is paused; resume it, or stop it first"
            ))
            .into());
        }
        fluxvm_core::sockets::check_socket_paths(&self.cfg, &vm.request, id, &vm.workspace)?;
        // Before the network is prepared: cleaning up after a refused launch
        // would take it away from the QEMU that has it.
        if vm.backend == BackendKind::Qemu {
            for socket in [
                fluxvm_qemu::qmp_socket_path(&self.cfg, id),
                fluxvm_qemu::qmp_socket(&vm),
            ] {
                if fluxvm_qemu::socket_in_use(&socket).await {
                    return Err(vm_restore::RestoreError::Conflict(format!(
                        "VM {id} is not started: a QEMU is already listening on {}",
                        socket.display()
                    ))
                    .into());
                }
            }
            fluxvm_qemu::topology::drop_finished_guards(&self.cfg, &vm).await;
        }
        // A record restored or cloned from another VM's request could name an overlay file that VM still owns.
        if vm.backend == BackendKind::Vz
            && let Some(a) = vm.request.apple.as_ref()
        {
            self.ensure_vz_overlays_exclusive(&a.extra_disks, Some(id))
                .await
                .with_context(|| format!("cannot start {id}"))?;
            // A stopped macOS guest holds no slot, so starting it can make a third.
            let others: Vec<_> = self
                .store
                .list()
                .await
                .into_iter()
                .filter(|r| r.id != id)
                .collect();
            apple_placement::enforce_macos_guest_limit(&vm.request, &others)
                .with_context(|| format!("cannot start {id}"))?;
        }
        // A CephRbd disk is a `rbd:pool/image:...` URI, not a real
        // filesystem path — there's nothing on the local filesystem to
        // check `exists()` against. LvmThin (a block device) and Nbd (the
        // local qcow2 file the export serves) both really do live on disk.
        if !vm.request.storage.is_ceph_rbd() && !vm.disk.exists() {
            bail!(
                "cannot start {id}: disk no longer exists at {}",
                vm.disk.display()
            );
        }
        let resume_state = match &vm.hibernation {
            Some(_) if loadvm_tag.is_some() => bail!(
                "cannot start {id} from a snapshot while it is hibernated; discard the hibernation first"
            ),
            Some(_) => Some(
                self.prepare_resume(&vm)
                    .await
                    .with_context(|| format!("cannot resume {id}"))?,
            ),
            None => None,
        };

        let snapshot_devices = match loadvm_tag {
            Some(tag) if vm.backend == BackendKind::Qemu => {
                fluxvm_qemu::topology::load(&vm.workspace, tag)?
            }
            _ => None,
        };
        // Cleared only if a failed QEMU restore could not put the disks back.
        let mut disks_unchanged = loadvm_tag.is_some() && vm.backend == BackendKind::Qemu;
        let result: Result<()> = async {
            if vm.request.storage == StorageBackend::Shared {
                self.claim_shared_disk(&vm.disk, id, &[]).await?;
            }
            let network = fluxvm_network::prepare(&self.cfg, id, &vm.request.network).await?;
            let dataplane_if = fluxvm_network::dataplane_interface(id, &network);
            let network_spec_for_dataplane = network.spec.clone();
            vm.tap_name = network.tap_name.clone();
            vm.netns = network.netns.clone();
            vm.dhcp_leasefile = network.dhcp_leasefile.clone();
            vm.guest_ip = network.guest_ip.clone();

            let guest_cidr_for_policy = network
                .guest_cidr
                .clone()
                .or_else(|| vm.guest_ip.as_ref().map(|ip| format!("{ip}/32")));

            let vsock_socket = match (vm.guest_cid, vm.backend) {
                (Some(_), BackendKind::Qemu) => None,
                (Some(_), _) => Some(vm.workspace.join("vsock.sock")),
                (None, _) => None,
            };
            // `StorageBackend::Nbd`'s qemu-nbd export is left running across
            // stop/start (see `VmRecord::nbd_pid`), so its socket is already
            // there to reattach to — nothing to reprovision.
            let nbd_export =
                (vm.request.storage == StorageBackend::Nbd).then(|| vm.workspace.join("nbd.sock"));

            // Same as create: attach for QEMU/CH/FC as well as flux-vm (not for the Apple backend).
            if vm.backend != BackendKind::Vz {
                let allow_cidrs = if self.cfg.sandbox.egress_allow_domains.is_empty() {
                    vec![]
                } else {
                    fluxvm_network::egress::resolve_allow_cidrs(
                        &self.cfg.sandbox.egress_allow_domains,
                    )
                    .await
                };
                if let Err(e) = fluxvm_network::dataplane::apply_sandbox_policy(
                    &self.cfg,
                    id,
                    dataplane_if.as_deref(),
                    guest_cidr_for_policy.as_deref(),
                    &allow_cidrs,
                    vm.request.pod_uid.as_deref(),
                ) {
                    if is_direct(&network_spec_for_dataplane)
                        || self.cfg.sandbox.dataplane.required
                        || self.cfg.sandbox.dataplane.mode
                            != fluxvm_core::config::DataplaneMode::Legacy
                    {
                        return Err(e).context("applying VM dataplane before restart");
                    }
                    tracing::warn!(vm = %id, error = %e, "VM dataplane re-apply failed");
                }
            }

            // Init's exit marker is looked for in the console: a marker from the previous boot must not survive.
            if oci_sandbox::is_oci(&vm) {
                oci_sandbox::clear_console(&vm.log_path).await?;
            }
            let scope = self.prepare_scope(id, vm.backend, vm.request.memory_mib);
            let ctx = LaunchContext {
                id,
                workspace: vm.workspace.clone(),
                disk: vm.disk.clone(),
                seed_disk: vm.seed_disk.clone(),
                log_path: vm.log_path.clone(),
                network,
                guest_cid: vm.guest_cid,
                vsock_socket,
                disk_format: fluxvm_image::storage::disk_format(vm.backend, vm.request.storage),
                nbd_export,
                // Saved state loads only into the machine it was taken on.
                machine_type: resume_state
                    .as_ref()
                    .and_then(|_| vm.labels.get(live_migration::MACHINE_TYPE_LABEL).cloned()),
                cgroup: scope.as_ref().map(|s| s.path().to_path_buf()),
            };
            // Cloned, not mutated in place: `vm.request` is the VM's
            // original creation-time request and gets persisted below via
            // `self.store.update` -- a loadvm_tag baked in there would
            // stick around and get replayed on every later plain `start`
            // too, long after the snapshot it names is stale.
            let mut launch_req = vm.request.clone();
            launch_req.loadvm_tag = loadvm_tag.map(String::from);
            if resume_state.is_some() {
                launch_req
                    .extra_args
                    .extend(["-incoming".to_string(), "defer".to_string()]);
            }
            // QEMU reverts the disks before it loads the rest of a snapshot.
            let guard = match loadvm_tag {
                Some(_) if vm.backend == BackendKind::Qemu => {
                    Some(fluxvm_qemu::topology::DiskGuard::take(&self.cfg, &vm).await?)
                }
                _ => None,
            };
            self.ensure_microvm_egress(id, &vm.request, vm.guest_cid, &vm.workspace)
                .await?;
            // Cloud Hypervisor's saved memory belongs to the disk as it was then: put that disk back first.
            let ch_disk = match loadvm_tag {
                Some(tag) if vm.backend == BackendKind::CloudHypervisor => {
                    snapshot_disk::restore_cloud_hypervisor(&vm, tag).await?
                }
                _ => None,
            };
            let launched = backend(vm.backend)?
                .launch(&self.cfg, &launch_req, &ctx)
                .await;
            let launched = match (launched, ch_disk) {
                (Ok(launch), ch_disk) => {
                    if let Some(disk) = ch_disk {
                        disk.keep();
                    }
                    Ok(launch)
                }
                (Err(e), Some(disk)) => Err(match disk.undo() {
                    Ok(()) => e,
                    Err(undo) => e.context(format!("{undo:#}")),
                }),
                (Err(e), None) => Err(e),
            };
            let launch = match (launched, &guard) {
                (Ok(launch), _) => launch,
                (Err(e), Some(guard)) => {
                    return Err(match guard.undo(&self.cfg).await {
                        Ok(()) => e,
                        Err(undo) => {
                            disks_unchanged = false;
                            e.context(format!("{undo:#}"))
                        }
                    });
                }
                (Err(e), None) => return Err(e),
            };
            vm.pid = Some(launch.pid);
            vm.control_socket = launch.control_socket;
            vm.jail_path = launch.jail_path;
            vm.vsock_socket = launch.vsock_socket;
            vm.virtiofsd_pids = launch.virtiofsd_pids;
            vm.swtpm_pid = launch.swtpm_pid;
            if vm.request.qga.as_ref().is_some_and(|q| q.enabled) {
                vm.qga_socket = Some(vm.workspace.join("qga.sock"));
            }
            let vfio_devices = vm.request.vfio_devices.clone();
            self.attach_cgroup(id, launch.pid, &mut vm, &vfio_devices);
            if let Some(scope) = scope {
                scope.keep();
            }
            self.pin_numa_vcpus(id, &vm.request, &fluxvm_qemu::qmp_socket(&vm))
                .await;
            if let Some(state) = &resume_state {
                self.finish_resume(&vm, launch.pid, state).await?;
            }
            if vm.backend == BackendKind::Qemu
                && let Err(mut e) = fluxvm_qemu::check_control_socket(&vm).await
            {
                // A VM nothing can control is not a started one.
                self.discard_launched(id, &mut vm).await?;
                if let Some(guard) = &guard
                    && let Err(undo) = guard.undo(&self.cfg).await
                {
                    disks_unchanged = false;
                    e = e.context(format!("{undo:#}"));
                }
                return Err(e);
            }
            vm.status = VmStatus::Running;
            vm.error = None;
            vm.labels.remove(oci_sandbox::CREATED_LABEL);
            vm.labels.remove(CREATE_FAILED_LABEL);
            live_migration::clear_hotplug_labels(&mut vm.labels);
            if let Some(devices) = &snapshot_devices {
                label_restored_devices(&mut vm, devices);
            }
            if let Some(guard) = &guard {
                guard.discard(&self.cfg, &vm).await;
            }
            if resume_state.is_none() {
                vm.labels.remove(live_migration::MACHINE_TYPE_LABEL);
            }
            if let Some(ref ns) = vm.netns {
                if let Err(e) = fluxvm_network::netns::repair_named_netns(ns, launch.pid).await {
                    tracing::warn!(
                        vm = %id,
                        netns = %ns,
                        error = %e,
                        "named netns handle repair failed; qemu ns is still live"
                    );
                }
            }
            Ok(())
        }
        .await;

        if let Err(e) = result {
            if resume_state.is_some() {
                if let Some(pid) = vm.pid.take()
                    && process::process_alive(pid).await
                {
                    let _ = process::terminate_pid(pid).await;
                }
                if let Some(cgroup_path) = vm.cgroup_path.take()
                    && let Ok(mgr) = fluxvm_cgroup::CgroupManager::from_path(cgroup_path)
                {
                    let _ = mgr.remove();
                }
            }
            self.microvm_egress.release(id);
            let _ = fluxvm_network::dataplane::remove_sandbox_policy(&self.cfg, id);
            if let Some(tap) = &vm.tap_name {
                let _ = fluxvm_network::cleanup(
                    &self.cfg.state_dir,
                    id,
                    &vm.request.network,
                    tap,
                    vm.netns.as_deref(),
                )
                .await;
            }
            if vm.request.storage == StorageBackend::Shared {
                self.release_shared_disk(&vm.disk, id);
            }
            // A failed resume keeps the saved state so it can be retried. A failed vz snapshot restore leaves the disk
            // as it was, so the VM is merely still stopped.
            vm.status = if resume_state.is_some()
                || disks_unchanged
                || (loadvm_tag.is_some() && vm.backend == BackendKind::Vz)
            {
                VmStatus::Stopped
            } else {
                VmStatus::Failed
            };
            vm.error = Some(format!("{e:#}"));
            self.store.update(vm.clone()).await?;
            return Err(match loadvm_tag {
                Some(tag) if disks_unchanged => e.context(format!(
                    "restoring snapshot {tag:?} failed; the VM's disks are as they were before and the snapshot is kept, so the VM can be started normally"
                )),
                Some(tag) if vm.backend == BackendKind::Vz => e.context(format!(
                    "restoring snapshot {tag:?} failed; the VM's disk is as it was before and the snapshot is kept, so the VM can be started normally"
                )),
                _ => e,
            });
        }
        if let Some(h) = vm.hibernation.take() {
            hibernate::remove_state_dir(&h.dir);
            audit_event("vm.resume_hibernated", &[("vm_id", &id.to_string())]);
        }
        self.store.update(vm.clone()).await?;
        metrics::record_vm_start(started.elapsed().as_millis() as u64);
        // What the VM's cgroup holds right after the start. After a restore this is the number `GET /v1/vms/{id}/stats`
        // reports: a value of a few MiB for a guest of GiB means the VMM's memory is charged somewhere else (see
        // `warn_if_outside_scope`, which logs when the VMM did not start in its scope) or is not loaded yet.
        let charged = self
            .cgroup_manager(&vm)
            .ok()
            .and_then(|m| m.memory().get_current().ok());
        tracing::info!(
            vm = %id,
            restored_from = loadvm_tag.unwrap_or(""),
            start_ms = started.elapsed().as_millis() as u64,
            guest_memory_mib = vm.request.memory_mib,
            cgroup_memory_current_bytes = charged,
            "vm start timing"
        );
        let vm_id = id.to_string();
        audit_event(
            "vm.start",
            &[("vm_id", &vm_id), ("snapshot", loadvm_tag.unwrap_or(""))],
        );
        Ok(vm)
    }

    /// Ends a VMM just launched for `vm` that will not be kept.
    async fn discard_launched(&self, id: Uuid, vm: &mut VmRecord) -> Result<()> {
        if let Some(pid) = vm.pid.take() {
            process::terminate_pid(pid).await?;
        }
        vm.control_socket = None;
        for pid in std::mem::take(&mut vm.virtiofsd_pids) {
            terminate_sidecar(&vm.workspace, pid).await;
        }
        if let Some(pid) = vm.swtpm_pid.take() {
            terminate_sidecar(&vm.workspace, pid).await;
        }
        if let Some(cgroup_path) = vm.cgroup_path.take() {
            let _ =
                fluxvm_network::qemu_cgroup::detach(&self.cfg.sandbox.dataplane, id, &cgroup_path);
            if let Ok(mgr) = fluxvm_cgroup::CgroupManager::from_path(cgroup_path) {
                let _ = mgr.remove();
            }
        }
        Ok(())
    }

    pub async fn stop(&self, id: Uuid) -> Result<VmRecord> {
        self.stop_with(id, true).await
    }

    /// `graceful` asks the guest to shut down before the VMM is killed.
    pub(crate) async fn stop_with(&self, id: Uuid, graceful: bool) -> Result<VmRecord> {
        let waited = std::time::Instant::now();
        let _lock = self.lock_vm(id).await?;
        let lock_wait = waited.elapsed();
        self.stop_timed(id, graceful, lock_wait).await
    }

    /// [`Self::stop_with`] for a caller that holds [`Self::lock_vm`].
    pub(crate) async fn stop_locked(&self, id: Uuid, graceful: bool) -> Result<VmRecord> {
        self.stop_timed(id, graceful, std::time::Duration::ZERO)
            .await
    }

    async fn stop_timed(
        &self,
        id: Uuid,
        graceful: bool,
        lock_wait: std::time::Duration,
    ) -> Result<VmRecord> {
        let mut timing = power_timing::StopTiming::begin();
        let mut vm = self.get(id).await?;
        // A native container has no `pid` on its record: without this, stop only changed the status.
        if let Some(m) = container_sandbox::load(&vm)? {
            return self.container_stop(vm, &m, !graceful).await;
        }
        if let Some(pid) = vm.pid {
            if vmm_alive(&vm, pid).await {
                // Ask the VMM to shut the guest down cleanly first; only
                // force-kill if it doesn't exit within the grace period (or
                // the VMM's control channel didn't respond at all).
                if graceful && let Some(socket) = fluxvm_qemu::missing_qmp_socket(&vm) {
                    tracing::warn!(
                        vm = %id,
                        socket = %socket.display(),
                        "QEMU control socket is missing; stopping the VM without a guest shutdown"
                    );
                }
                timing.was_paused = vm.status == VmStatus::Paused;
                let asking = std::time::Instant::now();
                let asked_nicely = graceful
                    && match backend(vm.backend) {
                        Ok(b) => {
                            power_timing::ask_guest_to_power_off(
                                timing.was_paused,
                                b.resume(&self.cfg, &vm),
                                b.graceful_shutdown(&self.cfg, &vm),
                            )
                            .await
                        }
                        Err(_) => false,
                    };
                timing.asked = asked_nicely;
                timing.ask = asking.elapsed();
                let waiting = std::time::Instant::now();
                let exited = asked_nicely
                    && process::wait_for_exit(
                        pid,
                        (GRACEFUL_SHUTDOWN_WAIT.as_millis() / 100) as u32,
                    )
                    .await;
                timing.grace_wait = waiting.elapsed();
                timing.exited_gracefully = exited;
                if !exited && vmm_alive(&vm, pid).await {
                    let terminating = std::time::Instant::now();
                    timing.forced = true;
                    let ended = process::terminate_pid(pid).await;
                    timing.terminate = terminating.elapsed();
                    ended?;
                }
            }
        }
        self.microvm_egress.release(id);
        let _ = fluxvm_network::dataplane::remove_sandbox_policy(&self.cfg, id);
        if let Some(tap) = &vm.tap_name {
            let _ = fluxvm_network::cleanup(
                &self.cfg.state_dir,
                id,
                &vm.request.network,
                tap,
                vm.netns.as_deref(),
            )
            .await;
        }
        vm.netns = None;
        // virtiofsd instances aren't reattachable the way qemu-nbd's export
        // is (see the Nbd comment in `start`) — a fresh set gets spawned on
        // the next `start`, so tear these down unconditionally here.
        for pid in std::mem::take(&mut vm.virtiofsd_pids) {
            terminate_sidecar(&vm.workspace, pid).await;
        }
        // swtpm isn't reattachable either, same reasoning as virtiofsd
        // above -- a fresh instance gets spawned on the next `start`. Its
        // *state* (workspace/tpm/) is untouched here, only the process.
        if let Some(pid) = vm.swtpm_pid.take() {
            terminate_sidecar(&vm.workspace, pid).await;
        }
        // cgroup v2 requires a cgroup to be empty (no PIDs left in
        // cgroup.procs) before rmdir succeeds — safe here since the process
        // is confirmed dead by this point either way (graceful exit,
        // terminate_pid, or it just never had one to begin with).
        if let Some(cgroup_path) = vm.cgroup_path.take() {
            let _ =
                fluxvm_network::qemu_cgroup::detach(&self.cfg.sandbox.dataplane, id, &cgroup_path);
            if let Ok(mgr) = fluxvm_cgroup::CgroupManager::from_path(cgroup_path) {
                if let Err(e) = mgr.remove() {
                    tracing::warn!(vm = %id, error = %e, "failed to remove VM cgroup");
                }
            }
        }
        if vm.request.storage == StorageBackend::Shared {
            self.release_shared_disk(&vm.disk, id);
        }
        vm.status = VmStatus::Stopped;
        vm.pid = None;
        forget_lost_qmp_socket(&mut vm);
        self.store.update(vm.clone()).await?;
        audit_event("vm.stop", &[("vm_id", &id.to_string())]);
        timing.finish(id, lock_wait);
        Ok(vm)
    }

    pub async fn pause(&self, id: Uuid) -> Result<VmRecord> {
        let _lock = self.lock_vm(id).await?;
        let mut vm = self.get(id).await?;
        procbox_sandbox::require_guest(&vm, "pausing")?;
        require_live(&vm, true)?;
        backend(vm.backend)?.pause(&self.cfg, &vm).await?;
        vm.status = VmStatus::Paused;
        self.store.update(vm.clone()).await?;
        audit_event("vm.pause", &[("vm_id", &id.to_string())]);
        Ok(vm)
    }

    pub async fn resume(&self, id: Uuid) -> Result<VmRecord> {
        let _lock = self.lock_vm(id).await?;
        let mut vm = self.get(id).await?;
        procbox_sandbox::require_guest(&vm, "resuming")?;
        require_live(&vm, true)?;
        backend(vm.backend)?.resume(&self.cfg, &vm).await?;
        vm.status = VmStatus::Running;
        self.store.update(vm.clone()).await?;
        audit_event("vm.resume", &[("vm_id", &id.to_string())]);
        Ok(vm)
    }

    /// Stop (graceful, then forced) and start again as one operation.
    pub async fn restart(self: &Arc<Self>, id: Uuid) -> Result<VmRecord> {
        vm_ops::ensure_no_restore(id)?;
        let _lock = self.lock_vm(id).await?;
        let vm = self.get(id).await?;
        if matches!(vm.status, VmStatus::Running | VmStatus::Paused) {
            self.stop_locked(id, true).await.context("restart: stop")?;
        }
        let vm = self.start_impl(id, None).await.context("restart: start")?;
        audit_event("vm.restart", &[("vm_id", &id.to_string())]);
        Ok(vm)
    }

    /// Rename and/or edit labels (`PATCH /v1/vms/{id}`).
    pub async fn patch(&self, id: Uuid, patch: fluxvm_core::model::VmPatch) -> Result<VmRecord> {
        // Held across the check and the write.
        let _naming = match patch.name {
            Some(_) => Some(NAMING.lock().await),
            None => None,
        };
        let mut vm = self.get(id).await?;
        let mut changed = Vec::new();
        if let Some(name) = patch.name {
            // A VM that already has an unusual name may be "renamed" to it.
            if name != vm.name {
                validate_vm_name(&name)?;
                if let Some(other) = self.list().await.into_iter().find(|o| {
                    o.id != id
                        && o.name == name
                        && o.request.tenant == vm.request.tenant
                        && !o.is_failed_create()
                }) {
                    return Err(NameTaken { name, id: other.id }.into());
                }
                self.drop_failed_creates(&name, vm.request.tenant.as_deref())
                    .await;
                changed.push(format!("name:{}->{}", vm.name, name));
                vm.name = name.clone();
                vm.request.name = name;
            }
        }
        for (k, v) in patch.labels {
            validate_label_key(&k)?;
            if k == CREATE_FAILED_LABEL && v.is_some() {
                bail!("label {CREATE_FAILED_LABEL} is set by the daemon");
            }
            match v {
                Some(v) => {
                    if v.len() > 253 {
                        bail!("label {k:?} value longer than 253 chars");
                    }
                    changed.push(format!("{k}={v}"));
                    vm.labels.insert(k, v);
                }
                None => {
                    if vm.labels.remove(&k).is_some() {
                        changed.push(format!("{k}-"));
                    }
                }
            }
        }
        if !changed.is_empty() {
            self.store.update(vm.clone()).await?;
            audit_event(
                "vm.patch",
                &[("vm_id", &id.to_string()), ("changes", &changed.join(","))],
            );
        }
        Ok(vm)
    }

    /// Change the CPU count and/or memory of a stopped `vz` VM (`fluxctl mac update`). The request is what the runner is
    /// started from, so the new size takes effect at the next start. A running or paused VM, and any other backend, is
    /// refused in plain words; nothing is changed on a refusal.
    pub async fn resize_stopped(
        &self,
        id: Uuid,
        vcpus: Option<u8>,
        memory_mib: Option<u64>,
    ) -> Result<VmRecord> {
        let mut vm = self.get(id).await?;
        if vm.backend != BackendKind::Vz {
            bail!(
                "only a macOS (vz) VM can be resized with this call; {} runs on the {:?} backend",
                vm.name,
                vm.backend
            );
        }
        if matches!(
            vm.status,
            VmStatus::Running | VmStatus::Paused | VmStatus::Creating
        ) {
            bail!(
                "{} is {}: stop it first (a macOS VM's CPUs and memory are read when it boots)",
                vm.name,
                match vm.status {
                    VmStatus::Running => "running",
                    VmStatus::Paused => "paused",
                    _ => "still being created",
                }
            );
        }
        let mut req = vm.request.clone();
        if let Some(c) = vcpus {
            req.vcpus = c;
        }
        if let Some(m) = memory_mib {
            req.memory_mib = m;
        }
        if req.vcpus != vm.request.vcpus || req.memory_mib != vm.request.memory_mib {
            fluxvm_apple::validate_request(&req)?;
            vm.request = req;
            self.store.update(vm.clone()).await?;
            audit_event(
                "vm.resize",
                &[
                    ("vm_id", &id.to_string()),
                    ("vcpus", &vm.request.vcpus.to_string()),
                    ("memory_mib", &vm.request.memory_mib.to_string()),
                ],
            );
        }
        Ok(vm)
    }

    /// Snapshots taken by [`Self::create_vm_snapshot`]: qcow2-internal for
    /// QEMU, `workspace/snapshots/<tag>` for every other backend.
    pub async fn list_vm_snapshots(
        &self,
        id: Uuid,
    ) -> Result<Vec<fluxvm_core::model::VmSnapshotInfo>> {
        let vm = self.get(id).await?;
        if vm.backend == BackendKind::Qemu {
            let mut snaps = fluxvm_qemu::snapshot_list(&self.cfg, &vm).await?;
            // A restore's temporary copy of the disks is not a checkpoint.
            snaps.retain(|s| !s.tag.starts_with(fluxvm_qemu::topology::GUARD_PREFIX));
            return Ok(snaps);
        }
        let dir = vm.workspace.join("snapshots");
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir(&dir) else {
            return Ok(out);
        };
        for e in entries.flatten() {
            let Ok(meta) = e.metadata() else { continue };
            if !meta.is_dir() {
                continue;
            }
            let tag = e.file_name().to_string_lossy().into_owned();
            if !is_listable_snapshot_dir(vm.backend, &e.path()) {
                continue;
            }
            let has_memory = (vm.backend == BackendKind::Vz)
                .then(|| fluxvm_apple::snapshot_has_state(&vm.workspace, &tag));
            out.push(fluxvm_core::model::VmSnapshotInfo {
                tag,
                created_at: meta.modified().ok().map(chrono::DateTime::<Utc>::from),
                size_bytes: dir_size(&e.path()),
                has_memory,
            });
        }
        out.sort_by_key(|s| s.created_at);
        Ok(out)
    }

    pub async fn delete_vm_snapshot(&self, id: Uuid, tag: &str) -> Result<()> {
        validate_snapshot_tag(tag)?;
        let vm = self.get(id).await?;
        vm_ops::ensure_tag_idle(id, tag)?;
        if vm.backend == BackendKind::Qemu {
            fluxvm_qemu::snapshot_delete(&self.cfg, &vm, tag).await?;
            fluxvm_qemu::topology::remove(&vm.workspace, tag);
        } else {
            let path = vm.workspace.join("snapshots").join(tag);
            if !path.is_dir() {
                bail!("snapshot {tag:?} not found for VM {id}");
            }
            tokio::fs::remove_dir_all(&path)
                .await
                .with_context(|| format!("removing {}", path.display()))?;
        }
        audit_event(
            "vm.snapshot.delete",
            &[("vm_id", &id.to_string()), ("tag", tag)],
        );
        Ok(())
    }

    /// Flatten a VM's root disk into a standalone qcow2 at `dest`
    /// (default `state_dir/backups/<name>-<utc>.qcow2`), or with `all_disks`
    /// the root and every data disk into a directory. A stopped VM on any
    /// engine is read straight off its disk files; a running QEMU VM is
    /// captured through one short-lived disk-only internal snapshot of the
    /// disks being copied, so the copies are crash-consistent with each other;
    /// with the guest agent answering, filesystems are frozen around that
    /// snapshot (see [`fluxvm_core::model::BackupQuiesce`]). A metadata
    /// sidecar (`<file>.json` or `<dir>/backup.json`) records the source VM.
    pub async fn backup_vm(
        self: &Arc<Self>,
        id: Uuid,
        opts: fluxvm_core::model::BackupOptions,
    ) -> Result<serde_json::Value> {
        let fluxvm_core::model::BackupOptions {
            dest,
            name,
            compress,
            all_disks,
            quiesce,
        } = opts;
        let dest = match (dest, name) {
            (Some(d), _) => Some(d),
            (None, Some(n)) => {
                let n = n.strip_suffix(".qcow2").unwrap_or(&n);
                backup::validate_backup_name(n)?;
                let base = self.backups_dir().join(n);
                Some(if all_disks {
                    base
                } else {
                    base.with_extension("qcow2")
                })
            }
            (None, None) => None,
        };
        let vm = self.get(id).await?;
        if let Some(why) = backup::backup_refusal(
            vm.backend,
            vm.request.storage,
            vm.disk.is_file(),
            vm.status,
            false,
        ) {
            bail!(why);
        }
        let root_format = backup::root_disk_format(&vm);
        let root_disk = backup::root_disk(&vm)?;
        let stamp = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        // Linked images and block devices belong to someone else, the same
        // reason restore skips them.
        let data = if all_disks {
            // A live backup reads an internal QEMU snapshot, which a
            // vhost-user-blk disk (opened by qemu-storage-daemon) never gets.
            let live = matches!(vm.status, VmStatus::Running | VmStatus::Paused);
            fluxvm_qemu::disks::data_disks(&vm.workspace)
                .into_iter()
                .filter(|(_, p)| !fluxvm_qemu::disks::is_external(p))
                .filter(|(n, _)| !(live && fluxvm_qemu::disks::is_vhost_user(&vm.workspace, n)))
                .collect()
        } else {
            vec![]
        };
        let default_base = self
            .cfg
            .state_dir
            .join("backups")
            .join(format!("{}-{stamp}", vm.request.name));
        // One file for the root disk alone; a directory of
        // `root.qcow2` + `<disk>.qcow2` with `all_disks`.
        let (dest, targets) = if all_disks {
            let dir = dest.unwrap_or(default_base);
            let mut t = vec![(
                fluxvm_qemu::disks::ROOT_DISK.to_string(),
                root_disk,
                dir.join("root.qcow2"),
            )];
            t.extend(
                data.into_iter()
                    .map(|(n, p)| (n.clone(), p, dir.join(format!("{n}.qcow2")))),
            );
            (dir, t)
        } else {
            let file = dest.unwrap_or_else(|| default_base.with_extension("qcow2"));
            (
                file.clone(),
                vec![(fluxvm_qemu::disks::ROOT_DISK.to_string(), root_disk, file)],
            )
        };
        if dest.exists() {
            bail!("{} already exists", dest.display());
        }
        let parent = if all_disks {
            dest.clone()
        } else {
            dest.parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_default()
        };
        // Backups hold the guest's disks: FluxVM's own directory for them, and a new one for this backup, are private.
        if parent.starts_with(self.backups_dir()) {
            fluxvm_core::private_fs::create_dir(&self.backups_dir())?;
        }
        if all_disks {
            fluxvm_core::private_fs::create_dir(&parent)?;
        } else if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(&parent).await?;
        }
        let live = matches!(vm.status, VmStatus::Running | VmStatus::Paused);
        let tag = format!("backup-{stamp}");
        let mut quiesced = false;
        if live {
            // A failure from here on must not leave the empty directory behind:
            // it would make a retry under the same name fail.
            let drop_dir = || {
                if all_disks {
                    let _ = fs::remove_dir(&dest);
                }
            };
            fluxvm_core::security::check_operation(
                vm.requested_security_profile,
                fluxvm_core::security::VmOperation::SnapshotSave,
            )
            .inspect_err(|_| drop_dir())?;
            quiesced = self
                .backup_freeze(&vm, quiesce)
                .await
                .inspect_err(|_| drop_dir())?;
            // Disks only: saving memory too would pause the guest while it is
            // written, and a backup does not keep it.
            let data_names: Vec<&str> = targets
                .iter()
                .map(|(n, _, _)| n.as_str())
                .filter(|n| *n != fluxvm_qemu::disks::ROOT_DISK)
                .collect();
            let snap = fluxvm_qemu::snapshot_disks(&vm, &tag, &data_names).await;
            if quiesced {
                let sock = Self::qga_socket_for(&vm)?;
                let thawed =
                    tokio::task::spawn_blocking(move || fluxvm_image::qga::fsfreeze_thaw(&sock))
                        .await;
                if !matches!(thawed, Ok(Ok(_))) {
                    tracing::error!(vm=%id, "thawing guest filesystems after backup snapshot failed: {thawed:?}");
                }
            }
            if let Err(e) = snap {
                // A snapshot that outlived its caller's patience may have completed: it must not stay on the disk.
                if let Err(e) = fluxvm_qemu::snapshot_delete(&self.cfg, &vm, &tag).await {
                    tracing::debug!(vm=%id, tag, error=?e, "no backup snapshot to drop");
                }
                drop_dir();
                tracing::warn!(vm=%id, tag, "backup snapshot failed: {e:#}");
                return Err(e.context("taking the backup snapshot"));
            }
        }
        let mut result: Result<Vec<serde_json::Value>> = Ok(Vec::new());
        for (name, src, dst) in &targets {
            let src_format = if name == fluxvm_qemu::disks::ROOT_DISK {
                root_format.as_str()
            } else {
                backup::data_disk_format(src)
            };
            let mut cmd = tokio::process::Command::new(&self.cfg.qemu_img_binary);
            cmd.args(["convert", "-U", "-f", src_format, "-O", "qcow2"]);
            if compress {
                cmd.arg("-c");
            }
            if live {
                cmd.args(["-l", &format!("snapshot.name={tag}")]);
            }
            let out = cmd
                .arg(src)
                .arg(dst)
                .output()
                .await
                .with_context(|| format!("running {}", self.cfg.qemu_img_binary));
            match out {
                Ok(o) if o.status.success() => {
                    if let Err(e) = fluxvm_core::private_fs::restrict_disk(dst) {
                        result =
                            Err(anyhow::Error::new(e)
                                .context(format!("restricting {}", dst.display())));
                        break;
                    }
                    if let Ok(items) = result.as_mut() {
                        items.push(serde_json::json!({
                            "name": name,
                            "path": dst,
                            "size_bytes": fs::metadata(dst).map(|m| m.len()).unwrap_or(0),
                        }));
                    }
                }
                Ok(o) => {
                    result = Err(anyhow::anyhow!(
                        "qemu-img convert {name} failed: {}",
                        String::from_utf8_lossy(&o.stderr).trim()
                    ));
                    break;
                }
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
        if live && let Err(e) = fluxvm_qemu::snapshot_delete(&self.cfg, &vm, &tag).await {
            tracing::warn!(vm=%id, tag, error=?e, "dropping backup snapshot failed");
        }
        let disks = match result {
            Ok(d) => d,
            Err(e) => {
                if all_disks {
                    let _ = fs::remove_dir_all(&dest);
                } else {
                    let _ = fs::remove_file(&dest);
                }
                return Err(e);
            }
        };
        let size_bytes: u64 = disks.iter().filter_map(|d| d["size_bytes"].as_u64()).sum();
        let dest_s = dest.display().to_string();
        audit_event(
            "vm.backup",
            &[("vm_id", &id.to_string()), ("path", &dest_s)],
        );
        let out = serde_json::json!({
            "name": dest.file_name().map(|n| n.to_string_lossy().into_owned()),
            "vm_id": id,
            "vm_name": vm.request.name,
            "created_at": Utc::now(),
            "path": dest,
            "size_bytes": size_bytes,
            "live": live,
            "quiesced": quiesced,
            "disks": disks,
        });
        let sidecar = backup::sidecar_path(&dest, all_disks);
        if let Err(e) = fluxvm_core::private_fs::write(&sidecar, serde_json::to_vec_pretty(&out)?) {
            tracing::warn!(vm=%id, path=%sidecar.display(), "writing backup metadata failed: {e}");
        }
        Ok(out)
    }

    /// One pass of label-driven scheduled snapshots (see
    /// [`SNAPSHOT_EVERY_LABEL`]): take an `auto-*` snapshot when the newest
    /// is older than the interval, then prune beyond the keep count.
    pub async fn run_scheduled_snapshots(self: &Arc<Self>) {
        let now = Utc::now();
        for vm in self.store.list().await {
            let Some(every) = vm
                .labels
                .get(SNAPSHOT_EVERY_LABEL)
                .and_then(|v| parse_interval_secs(v))
            else {
                continue;
            };
            if vm.status != VmStatus::Running || vm.backend != BackendKind::Qemu {
                continue;
            }
            let keep = vm
                .labels
                .get(SNAPSHOT_KEEP_LABEL)
                .and_then(|v| v.parse::<usize>().ok())
                .unwrap_or(DEFAULT_SNAPSHOT_KEEP)
                .max(1);
            let snaps = match self.list_vm_snapshots(vm.id).await {
                Ok(s) => s,
                Err(e) => {
                    tracing::warn!(vm=%vm.id, error=?e, "scheduled snapshot: listing failed");
                    continue;
                }
            };
            let (due, _) = snapshot_schedule_plan(&snaps, every, keep, now);
            if !due {
                continue;
            }
            let tag = format!("{AUTO_SNAPSHOT_PREFIX}{}", now.format("%Y%m%dT%H%M%SZ"));
            if let Err(e) = self.create_vm_snapshot(vm.id, &tag).await {
                tracing::warn!(vm=%vm.id, error=?e, "scheduled snapshot failed");
                continue;
            }
            let Ok(snaps) = self.list_vm_snapshots(vm.id).await else {
                continue;
            };
            let (_, prune) = snapshot_schedule_plan(&snaps, every, keep, now);
            for old in prune {
                if let Err(e) = self.delete_vm_snapshot(vm.id, &old).await {
                    tracing::warn!(vm=%vm.id, tag=old, error=?e, "pruning scheduled snapshot failed");
                }
            }
        }
    }

    /// Connect to a running QEMU VM's serial socket.
    /// Connects to `vz` VM `id`'s console port `name` (`apple.console_ports`); the runner serves one client at a time.
    pub async fn open_console_port(&self, id: Uuid, name: &str) -> Result<tokio::net::UnixStream> {
        let vm = self.get(id).await?;
        if vm.backend != BackendKind::Vz {
            bail!("console ports are a vz feature");
        }
        if !vm
            .request
            .apple
            .as_ref()
            .is_some_and(|a| a.console_ports.iter().any(|p| p == name))
        {
            bail!("VM {id} has no console port {name:?}");
        }
        if !matches!(vm.status, VmStatus::Running | VmStatus::Paused) {
            bail!("VM {id} is not running (status={:?})", vm.status);
        }
        let path = fluxvm_apple::console_port_socket(id, name)?;
        tokio::net::UnixStream::connect(&path)
            .await
            .with_context(|| format!("connecting {}", path.display()))
    }

    pub async fn open_serial(&self, id: Uuid) -> Result<tokio::net::UnixStream> {
        let vm = self.get(id).await?;
        if vm.backend != BackendKind::Qemu {
            bail!("serial console is supported for the QEMU backend only");
        }
        if !matches!(vm.status, VmStatus::Running | VmStatus::Paused) {
            bail!("VM {id} is not running (status={:?})", vm.status);
        }
        let path = vm.workspace.join(fluxvm_qemu::SERIAL_SOCKET);
        tokio::net::UnixStream::connect(&path)
            .await
            .with_context(|| {
                format!(
                    "connecting {} (VMs booted before serial sockets existed need a restart)",
                    path.display()
                )
            })
    }

    /// Bring a running VM's device allowlist in line with its disks, plus
    /// `adding` (a source about to be hot-added). A failure is fatal only
    /// when `adding` is a block device, which QEMU could not open without
    /// its entry; otherwise it is logged, like `attach_cgroup`.
    fn allow_vm_disk_devices(&self, vm: &VmRecord, adding: Option<&std::path::Path>) -> Result<()> {
        if self.cfg.sandbox.dataplane.mode == fluxvm_core::config::DataplaneMode::Legacy
            || !fluxvm_qemu::disks::is_live_vm(vm)
        {
            return Ok(());
        }
        let mut disks = qemu_disk_paths(vm);
        disks.extend(adding.map(std::path::Path::to_path_buf));
        let Err(e) = fluxvm_network::qemu_cgroup::update(
            &self.cfg.sandbox.dataplane,
            vm.id,
            &vm.request.vfio_devices,
            &disks,
        ) else {
            return Ok(());
        };
        let adding_block = adding.is_some_and(|p| {
            use std::os::unix::fs::FileTypeExt;
            std::fs::metadata(p).is_ok_and(|m| m.file_type().is_block_device())
        });
        if adding_block {
            return Err(e.context("allowing the block device in the VM's device cgroup"));
        }
        tracing::warn!(vm = %vm.id, error = %e, "Set 7S device allowlist update failed");
        Ok(())
    }

    async fn qemu_vm_for_disks(&self, id: Uuid) -> Result<VmRecord> {
        let vm = self.get(id).await?;
        if vm.backend != BackendKind::Qemu {
            if self.is_kvm_flux_vm(&vm) {
                bail!(
                    "this operation is QEMU-only; the in-tree KVM engine supports disk list, attach, detach and resize on a stopped VM"
                );
            }
            bail!("disk operations are supported for the QEMU and vz backends only");
        }
        Ok(vm)
    }

    /// A `flux-vm` VM run by the in-tree KVM engine: its data disks are raw
    /// images attached at boot (`kvm_disks`).
    fn is_kvm_flux_vm(&self, vm: &VmRecord) -> bool {
        vm.backend == BackendKind::FluxVm
            && self.cfg.fluxvm_engine == fluxvm_core::config::FluxVmEngine::Kvm
    }

    fn kvm_disk_io_check(io: &fluxvm_core::model::DiskIo) -> Result<()> {
        if *io != fluxvm_core::model::DiskIo::default() {
            bail!("bus, aio, cache, iothread, queues and throttle options are QEMU-only");
        }
        Ok(())
    }

    pub async fn list_vm_disks(&self, id: Uuid) -> Result<Vec<fluxvm_core::model::VmDiskInfo>> {
        if self.get(id).await?.backend == BackendKind::Vz {
            return self.list_vz_disks(id).await;
        }
        let vm = self.get(id).await?;
        if self.is_kvm_flux_vm(&vm) {
            return kvm_disks::list_running(&vm).await;
        }
        let vm = self.qemu_vm_for_disks(id).await?;
        fluxvm_qemu::disks::list(&self.cfg, &vm).await
    }

    /// New qcow2 data disk, hot-added when the VM is running.
    pub async fn attach_vm_disk(
        &self,
        id: Uuid,
        name: &str,
        size_gib: u64,
        io: &fluxvm_core::model::DiskIo,
    ) -> Result<fluxvm_core::model::VmDiskInfo> {
        let kvm = self.get(id).await?;
        if self.is_kvm_flux_vm(&kvm) {
            Self::kvm_disk_io_check(io)?;
            let info = if kvm_disks::is_hot(&kvm) {
                kvm_disks::hot_attach_new(&kvm, name, size_gib).await?
            } else {
                kvm_disks::attach_new(&kvm, name, size_gib)?
            };
            audit_event(
                "vm.disk.attach",
                &[
                    ("vm_id", &id.to_string()),
                    ("disk", name),
                    ("size_gib", &size_gib.to_string()),
                ],
            );
            return Ok(info);
        }
        let vm = self.qemu_vm_for_disks(id).await?;
        let info = fluxvm_qemu::disks::attach(&self.cfg, &vm, name, size_gib, io).await?;
        self.record_vhost_user_pid(id, name).await?;
        audit_event(
            "vm.disk.attach",
            &[
                ("vm_id", &id.to_string()),
                ("disk", name),
                ("size_gib", &size_gib.to_string()),
            ],
        );
        Ok(info)
    }

    /// Attach an existing image file or block device as a data disk. Files
    /// must sit under `policy.allowed_image_dirs` when that is set; block
    /// devices must resolve under `/dev`.
    pub async fn attach_existing_vm_disk(
        &self,
        id: Uuid,
        name: &str,
        source: &std::path::Path,
        io: &fluxvm_core::model::DiskIo,
    ) -> Result<fluxvm_core::model::VmDiskInfo> {
        let kvm = self.get(id).await?;
        if self.is_kvm_flux_vm(&kvm) {
            Self::kvm_disk_io_check(io)?;
            let real = self.check_disk_source(source)?;
            let info = if kvm_disks::is_hot(&kvm) {
                kvm_disks::hot_attach_copy(&kvm, name, &real).await?
            } else {
                kvm_disks::attach_copy(&kvm, name, &real)?
            };
            audit_event(
                "vm.disk.attach",
                &[
                    ("vm_id", &id.to_string()),
                    ("disk", name),
                    ("source", &real.to_string_lossy()),
                ],
            );
            return Ok(info);
        }
        let vm = self.qemu_vm_for_disks(id).await?;
        let real = self.check_disk_source(source)?;
        self.allow_vm_disk_devices(&vm, Some(&real))?;
        let info = fluxvm_qemu::disks::attach_existing(&self.cfg, &vm, name, &real, io).await?;
        self.record_vhost_user_pid(id, name).await?;
        audit_event(
            "vm.disk.attach",
            &[
                ("vm_id", &id.to_string()),
                ("disk", name),
                ("source", &real.to_string_lossy()),
            ],
        );
        Ok(info)
    }

    /// Create data disk `name` as a qcow2 overlay on `backing`, which is
    /// checked like an `attach_existing_vm_disk` source and never written.
    pub async fn attach_overlay_vm_disk(
        &self,
        id: Uuid,
        name: &str,
        backing: &std::path::Path,
        io: &fluxvm_core::model::DiskIo,
    ) -> Result<fluxvm_core::model::VmDiskInfo> {
        let vm = self.qemu_vm_for_disks(id).await?;
        let real = self.check_disk_source(backing)?;
        let info = fluxvm_qemu::disks::attach_overlay(&self.cfg, &vm, name, &real, io).await?;
        self.record_vhost_user_pid(id, name).await?;
        audit_event(
            "vm.disk.attach",
            &[
                ("vm_id", &id.to_string()),
                ("disk", name),
                ("backing", &real.to_string_lossy()),
            ],
        );
        Ok(info)
    }

    /// Attach a crash-consistent, point-in-time copy of `src_disk` (`root` or a
    /// data disk) of flux-vm VM `src_id` to flux-vm VM `id` as data disk `name`.
    /// The source runs on throughout, paused only for the copy.
    pub async fn attach_point_in_time_vm_disk(
        &self,
        id: Uuid,
        name: &str,
        src_id: Uuid,
        src_disk: &str,
    ) -> Result<fluxvm_core::model::VmDiskInfo> {
        for vm_id in [src_id, id] {
            let vm = self.get(vm_id).await?;
            if !self.is_kvm_flux_vm(&vm) {
                bail!("both VMs must be flux-vm VMs on the in-tree KVM engine");
            }
        }
        // The source must not stop or restore mid-copy, and the destination
        // must not change its disk set. Lock in id order so two calls cannot deadlock.
        let (first, second) = if src_id <= id {
            (src_id, id)
        } else {
            (id, src_id)
        };
        let _first = self.lock_vm(first).await?;
        let _second = if second != first {
            Some(self.lock_vm(second).await?)
        } else {
            None
        };
        let src = self.get(src_id).await?;
        let dst = self.get(id).await?;
        let info = kvm_disks::attach_point_in_time(&src, src_disk, &dst, name).await?;
        audit_event(
            "vm.disk.attach",
            &[
                ("vm_id", &id.to_string()),
                ("disk", name),
                ("point_in_time_of", &src_id.to_string()),
                ("source_disk", src_disk),
            ],
        );
        Ok(info)
    }

    /// A live-attached vhost-user-blk disk's `qemu-storage-daemon` joins the
    /// VM's sidecar pids, so stop and delete terminate it.
    async fn record_vhost_user_pid(&self, id: Uuid, name: &str) -> Result<()> {
        let mut vm = self.get(id).await?;
        if !fluxvm_qemu::disks::is_live_vm(&vm) {
            return Ok(());
        }
        if let Some(pid) = fluxvm_qemu::disks::vhost_user_pid(&vm.workspace, name)
            && fluxvm_qemu::disks::is_vhost_user(&vm.workspace, name)
            && !vm.virtiofsd_pids.contains(&pid)
        {
            vm.virtiofsd_pids.push(pid);
            self.store.update(vm).await?;
        }
        Ok(())
    }

    /// Canonical path of a disk source: a block device under `/dev`, or a
    /// file under `policy.allowed_image_dirs` when that is set.
    fn check_disk_source(&self, source: &std::path::Path) -> Result<std::path::PathBuf> {
        let real = fs::canonicalize(source)
            .with_context(|| format!("resolving disk source {}", source.display()))?;
        let block = {
            use std::os::unix::fs::FileTypeExt;
            fs::metadata(&real)?.file_type().is_block_device()
        };
        if block {
            if !real.starts_with("/dev") {
                bail!("block device source {} is not under /dev", real.display());
            }
        } else if let Some(dirs) = &self.cfg.policy.allowed_image_dirs
            && !dirs
                .iter()
                .any(|d| fs::canonicalize(d).is_ok_and(|d| real.starts_with(d)))
        {
            bail!(
                "disk source {} is not under any policy allowed_image_dirs {dirs:?}",
                source.display()
            );
        }
        Ok(real)
    }

    /// Eject install medium `name` (live when running). The empty drive is
    /// kept and recorded, so restarts and migrations come up without it.
    /// Ejecting an already-empty drive is a no-op.
    pub async fn eject_vm_cdrom(&self, id: Uuid, name: &str) -> Result<VmRecord> {
        let mut vm = self.qemu_vm_for_disks(id).await?;
        let Some(idx) = vm.request.cdroms.iter().position(|c| c.name == name) else {
            bail!("cdrom {name:?} not found");
        };
        if vm.request.cdroms[idx].is_ejected() {
            return Ok(vm);
        }
        if fluxvm_qemu::disks::is_live_vm(&vm) {
            fluxvm_qemu::disks::eject_cdrom(&vm, name).await?;
        }
        vm.request.cdroms[idx].path = std::path::PathBuf::new();
        self.store.update(vm.clone()).await?;
        audit_event(
            "vm.cdrom.eject",
            &[("vm_id", &id.to_string()), ("cdrom", name)],
        );
        Ok(vm)
    }

    /// Set or clear (`None`) the IOPS/bandwidth limits of `root` or a data
    /// disk; live on a running VM, and kept for every later start.
    pub async fn set_vm_disk_throttle(
        &self,
        id: Uuid,
        name: &str,
        throttle: Option<fluxvm_core::model::DiskThrottle>,
    ) -> Result<Option<fluxvm_core::model::DiskThrottle>> {
        let kvm = self.get(id).await?;
        if self.is_kvm_flux_vm(&kvm) {
            let set = kvm_disks::hot_throttle(&kvm, name, throttle).await?;
            audit_event(
                "vm.disk.throttle",
                &[("vm_id", &id.to_string()), ("disk", name)],
            );
            return Ok(set);
        }
        let mut vm = self.qemu_vm_for_disks(id).await?;
        let set = fluxvm_qemu::disks::set_throttle(&vm, name, throttle).await?;
        if name == fluxvm_qemu::disks::ROOT_DISK {
            let io = vm.request.root_disk_io.get_or_insert_with(Default::default);
            io.throttle = set.clone();
            if *io == fluxvm_core::model::DiskIo::default() {
                vm.request.root_disk_io = None;
            }
            self.store.update(vm).await?;
        }
        let limits = set
            .as_ref()
            .map(|t| serde_json::to_string(t).unwrap_or_default())
            .unwrap_or_else(|| "none".into());
        audit_event(
            "vm.disk.throttle",
            &[
                ("vm_id", &id.to_string()),
                ("disk", name),
                ("limits", &limits),
            ],
        );
        Ok(set)
    }

    pub async fn detach_vm_disk(&self, id: Uuid, name: &str) -> Result<()> {
        if self.get(id).await?.backend == BackendKind::Vz {
            return self.detach_vz_disk(id, name).await;
        }
        let kvm = self.get(id).await?;
        if self.is_kvm_flux_vm(&kvm) {
            if kvm_disks::is_hot(&kvm) {
                kvm_disks::hot_detach(&kvm, name).await?;
            } else {
                kvm_disks::detach(&kvm, name)?;
            }
            audit_event(
                "vm.disk.detach",
                &[("vm_id", &id.to_string()), ("disk", name)],
            );
            return Ok(());
        }
        let vm = self.qemu_vm_for_disks(id).await?;
        let vub_pid = fluxvm_qemu::disks::vhost_user_pid(&vm.workspace, name)
            .filter(|_| fluxvm_qemu::disks::is_vhost_user(&vm.workspace, name));
        fluxvm_qemu::disks::detach(&vm, name).await?;
        self.allow_vm_disk_devices(&vm, None)?;
        if let Some(pid) = vub_pid {
            let mut vm = self.get(id).await?;
            vm.virtiofsd_pids.retain(|p| *p != pid);
            self.store.update(vm).await?;
        }
        audit_event(
            "vm.disk.detach",
            &[("vm_id", &id.to_string()), ("disk", name)],
        );
        Ok(())
    }

    /// Grow `root` or a data disk (live `block_resize`, else `qemu-img resize`); a `vz` VM's root disk, offline.
    pub async fn resize_vm_disk(
        &self,
        id: Uuid,
        name: &str,
        size_gib: u64,
    ) -> Result<fluxvm_core::model::VmDiskInfo> {
        if self.get(id).await?.backend == BackendKind::Vz {
            return self.resize_vz_disk(id, name, size_gib).await;
        }
        let kvm = self.get(id).await?;
        if self.is_kvm_flux_vm(&kvm) {
            let info = if kvm_disks::is_hot(&kvm) && name != "root" {
                kvm_disks::hot_grow(&kvm, name, size_gib).await?
            } else {
                kvm_disks::grow(&kvm, name, size_gib)?
            };
            audit_event(
                "vm.disk.resize",
                &[
                    ("vm_id", &id.to_string()),
                    ("disk", name),
                    ("size_gib", &size_gib.to_string()),
                ],
            );
            return Ok(info);
        }
        let vm = self.qemu_vm_for_disks(id).await?;
        if name == fluxvm_qemu::disks::ROOT_DISK && vm.request.storage != StorageBackend::Default {
            bail!("root disk resize needs the default qcow2 storage backend");
        }
        let info = fluxvm_qemu::disks::resize(&self.cfg, &vm, name, size_gib).await?;
        audit_event(
            "vm.disk.resize",
            &[
                ("vm_id", &id.to_string()),
                ("disk", name),
                ("size_gib", &size_gib.to_string()),
            ],
        );
        Ok(info)
    }

    /// Limits and current usage for one API token (`GET /v1/quotas/me`).
    pub async fn token_quota_usage(&self, actor: Option<&str>) -> Result<serde_json::Value> {
        let actor = actor.unwrap_or("none");
        let unlimited = actor == "anonymous-admin" || actor == "none";
        let (vms, vcpus, memory_mib) = self
            .list()
            .await
            .iter()
            .filter(|vm| vm.request.created_by_token.as_deref() == Some(actor))
            .fold((0u64, 0u64, 0u64), |(n, c, m), vm| {
                (
                    n + 1,
                    c + vm.request.vcpus as u64,
                    m + vm.request.memory_mib,
                )
            });
        Ok(serde_json::json!({
            "token": actor,
            "unlimited": unlimited,
            "limits": {
                "max_vms": if unlimited { None } else { self.cfg.auth.max_vms_per_token },
                "max_memory_mib": if unlimited { None } else { self.cfg.auth.max_memory_mib_per_token },
            },
            "usage": {"vms": vms, "vcpus": vcpus, "memory_mib": memory_mib},
        }))
    }

    pub async fn exec(
        &self,
        id: Uuid,
        command: String,
        timeout_seconds: Option<u64>,
    ) -> Result<fluxvm_guest_protocol::AgentResponse> {
        self.exec_with_policy(id, command, timeout_seconds, None)
            .await
    }

    /// Health-checks the vsock guest agent (`AgentRequest::Ping`) — proves
    /// the agent is up and, if a token is configured, that this VM's own
    /// token still authenticates, without spending a real `exec` round trip
    /// (and whatever guest-side work that implies) just to find out.
    /// Distinct from `qga_ping`, which checks the separate QEMU guest-agent
    /// (virtio-serial) channel instead.
    pub async fn agent_ping(&self, id: Uuid) -> Result<()> {
        let vm = self.get(id).await?;
        fluxvm_vsock_client::ping(&vm, fluxvm_vsock_client::DEFAULT_CALL_TIMEOUT).await
    }

    /// Ask the guest to power itself off: through the agent, or over SSH on a `vz` Linux guest without one.
    /// Distinct from [`Self::stop`], which tears down the VMM from the host.
    pub async fn agent_poweroff(&self, id: Uuid) -> Result<()> {
        let vm = self.get(id).await?;
        if vz_guest::power_over_ssh(&vm) {
            return self.vz_ssh_power(&vm, "poweroff").await;
        }
        match fluxvm_vsock_client::call(
            &vm,
            AgentRequest::Shutdown,
            fluxvm_vsock_client::DEFAULT_CALL_TIMEOUT,
        )
        .await?
        {
            AgentResponse::ShuttingDown => Ok(()),
            AgentResponse::Error { message } => bail!("guest agent error: {message}"),
            other => bail!("unexpected response to shutdown: {other:?}"),
        }
    }

    /// Ask the guest to reboot via the vsock agent (`reboot`). Connection
    /// drops mid-reboot are treated as success — the guest is often already
    /// tearing the agent down.
    pub async fn agent_reboot(&self, id: Uuid) -> Result<()> {
        let vm = self.get(id).await?;
        if vz_guest::power_over_ssh(&vm) {
            return self.vz_ssh_power(&vm, "reboot").await;
        }
        match self.exec(id, "reboot".into(), Some(10)).await {
            Ok(AgentResponse::Exec { .. }) | Ok(AgentResponse::ShuttingDown) => Ok(()),
            Ok(AgentResponse::Error { message }) => {
                // `reboot` may fail the JSON round-trip after the syscall started.
                tracing::debug!(%message, "reboot agent error (guest may still be rebooting)");
                Ok(())
            }
            Ok(other) => bail!("unexpected response to reboot: {other:?}"),
            Err(e) => {
                tracing::debug!(error = %e, "reboot: agent connection closed");
                Ok(())
            }
        }
    }

    /// Immediately SIGTERM/SIGKILL the VMM process without a guest ACPI
    /// powerdown (machinectl `kill` / hard stop). Prefer [`Self::stop`] for
    /// a clean shutdown.
    pub async fn kill(&self, id: Uuid) -> Result<VmRecord> {
        // The signal does not wait: kill is what ends an operation stuck on
        // this VMM. The bookkeeping after it does.
        let vm = self.get(id).await?;
        if let Some(pid) = vm.pid
            && vmm_alive(&vm, pid).await
        {
            process::terminate_pid(pid).await?;
        }
        let _lock = self.lock_vm(id).await?;
        let mut vm = self.get(id).await?;
        if let Some(m) = container_sandbox::load(&vm)? {
            return self.container_stop(vm, &m, true).await;
        }
        if let Some(pid) = vm.pid {
            if vmm_alive(&vm, pid).await {
                process::terminate_pid(pid).await?;
            }
        }
        self.microvm_egress.release(id);
        let _ = fluxvm_network::dataplane::remove_sandbox_policy(&self.cfg, id);
        if let Some(tap) = &vm.tap_name {
            let _ = fluxvm_network::cleanup(
                &self.cfg.state_dir,
                id,
                &vm.request.network,
                tap,
                vm.netns.as_deref(),
            )
            .await;
        }
        vm.netns = None;
        for pid in std::mem::take(&mut vm.virtiofsd_pids) {
            terminate_sidecar(&vm.workspace, pid).await;
        }
        if let Some(pid) = vm.swtpm_pid.take() {
            terminate_sidecar(&vm.workspace, pid).await;
        }
        if let Some(cgroup_path) = vm.cgroup_path.take() {
            let _ =
                fluxvm_network::qemu_cgroup::detach(&self.cfg.sandbox.dataplane, id, &cgroup_path);
            if let Ok(mgr) = fluxvm_cgroup::CgroupManager::from_path(cgroup_path) {
                let _ = mgr.remove();
            }
        }
        vm.status = VmStatus::Stopped;
        vm.pid = None;
        vm.error = None;
        self.store.update(vm.clone()).await?;
        Ok(vm)
    }

    fn qga_socket_for(vm: &VmRecord) -> Result<std::path::PathBuf> {
        vm.qga_socket
            .clone()
            .or_else(|| {
                vm.request
                    .qga
                    .as_ref()
                    .filter(|q| q.enabled)
                    .map(|_| vm.workspace.join("qga.sock"))
            })
            .with_context(|| {
                if matches!(vm.backend, BackendKind::Qemu | BackendKind::CloudHypervisor) {
                    "QGA not enabled for this VM (set qga.enabled in the create spec)".to_string()
                } else {
                    format!(
                        "this VM has no guest agent: {}",
                        no_guest_agent_hint(vm.backend)
                    )
                }
            })
    }

    pub async fn qga_ping(&self, id: Uuid) -> Result<()> {
        let vm = self.get(id).await?;
        let sock = Self::qga_socket_for(&vm)?;
        tokio::task::spawn_blocking(move || fluxvm_image::qga::ping(&sock))
            .await
            .context("qga ping worker panicked")?
    }

    pub async fn qga_network_interfaces(
        &self,
        id: Uuid,
    ) -> Result<Vec<fluxvm_image::qga::QgaNetworkInterface>> {
        let vm = self.get(id).await?;
        let sock = Self::qga_socket_for(&vm)?;
        tokio::task::spawn_blocking(move || fluxvm_image::qga::network_interfaces(&sock))
            .await
            .context("qga network-interfaces worker panicked")?
    }

    pub async fn qga_fsfreeze_freeze(&self, id: Uuid) -> Result<i64> {
        let vm = self.get(id).await?;
        let sock = Self::qga_socket_for(&vm)?;
        tokio::task::spawn_blocking(move || fluxvm_image::qga::fsfreeze_freeze(&sock))
            .await
            .context("qga fsfreeze-freeze worker panicked")?
    }

    pub async fn qga_fsfreeze_thaw(&self, id: Uuid) -> Result<i64> {
        let vm = self.get(id).await?;
        let sock = Self::qga_socket_for(&vm)?;
        tokio::task::spawn_blocking(move || fluxvm_image::qga::fsfreeze_thaw(&sock))
            .await
            .context("qga fsfreeze-thaw worker panicked")?
    }

    pub async fn qga_fsfreeze_status(&self, id: Uuid) -> Result<String> {
        let vm = self.get(id).await?;
        let sock = Self::qga_socket_for(&vm)?;
        tokio::task::spawn_blocking(move || fluxvm_image::qga::fsfreeze_status(&sock))
            .await
            .context("qga fsfreeze-status worker panicked")?
    }

    pub async fn qga_exec(
        &self,
        id: Uuid,
        path: String,
        args: Vec<String>,
        timeout_seconds: Option<u64>,
    ) -> Result<fluxvm_image::qga::QgaExecResult> {
        let vm = self.get(id).await?;
        let sock = Self::qga_socket_for(&vm)?;
        let timeout = std::time::Duration::from_secs(timeout_seconds.unwrap_or(60));
        tokio::task::spawn_blocking(move || fluxvm_image::qga::exec(&sock, &path, &args, timeout))
            .await
            .context("qga exec worker panicked")?
    }

    pub async fn qga_powershell(
        &self,
        id: Uuid,
        command: String,
        timeout_seconds: Option<u64>,
    ) -> Result<fluxvm_image::qga::QgaExecResult> {
        let vm = self.get(id).await?;
        let sock = Self::qga_socket_for(&vm)?;
        let timeout = std::time::Duration::from_secs(timeout_seconds.unwrap_or(60));
        tokio::task::spawn_blocking(move || fluxvm_image::qga::powershell(&sock, &command, timeout))
            .await
            .context("qga powershell worker panicked")?
    }

    pub async fn qga_firewall_open(
        &self,
        id: Uuid,
        name: String,
        port: u16,
        protocol: String,
        timeout_seconds: Option<u64>,
    ) -> Result<fluxvm_image::qga::QgaExecResult> {
        let vm = self.get(id).await?;
        let sock = Self::qga_socket_for(&vm)?;
        let timeout = std::time::Duration::from_secs(timeout_seconds.unwrap_or(60));
        tokio::task::spawn_blocking(move || {
            fluxvm_image::qga::firewall_open(&sock, &name, port, &protocol, timeout)
        })
        .await
        .context("qga firewall open worker panicked")?
    }

    pub async fn qga_firewall_close(
        &self,
        id: Uuid,
        name: String,
        timeout_seconds: Option<u64>,
    ) -> Result<fluxvm_image::qga::QgaExecResult> {
        let vm = self.get(id).await?;
        let sock = Self::qga_socket_for(&vm)?;
        let timeout = std::time::Duration::from_secs(timeout_seconds.unwrap_or(60));
        tokio::task::spawn_blocking(move || {
            fluxvm_image::qga::firewall_close(&sock, &name, timeout)
        })
        .await
        .context("qga firewall close worker panicked")?
    }

    /// Write a file into the guest over the vsock agent — see
    /// `AgentRequest::PutFile`.
    pub async fn put_file(
        &self,
        id: Uuid,
        path: String,
        content_base64: String,
        mode: Option<u32>,
    ) -> Result<fluxvm_guest_protocol::AgentResponse> {
        let vm = self.get(id).await?;
        if procbox_sandbox::is_procbox(&vm) {
            return self.procbox_put_file(&vm, path, content_base64, mode).await;
        }
        if let Some(m) = container_sandbox::load(&vm)? {
            return self
                .container_put_file(&m, path, content_base64, mode)
                .await;
        }
        if vm.backend == BackendKind::Vz {
            return self.vz_put_file(&vm, path, content_base64, mode).await;
        }
        fluxvm_vsock_client::call(
            &vm,
            AgentRequest::PutFile {
                path,
                content_base64,
                mode,
            },
            fluxvm_vsock_client::DEFAULT_CALL_TIMEOUT,
        )
        .await
    }

    /// Read a file from the guest over the vsock agent — see
    /// `AgentRequest::GetFile`.
    pub async fn get_file(
        &self,
        id: Uuid,
        path: String,
    ) -> Result<fluxvm_guest_protocol::AgentResponse> {
        let vm = self.get(id).await?;
        if procbox_sandbox::is_procbox(&vm) {
            return self.procbox_get_file(&vm, path).await;
        }
        if let Some(m) = container_sandbox::load(&vm)? {
            return self.container_get_file(&m, path).await;
        }
        if vm.backend == BackendKind::Vz {
            return self.vz_get_file(&vm, path).await;
        }
        fluxvm_vsock_client::call(
            &vm,
            AgentRequest::GetFile { path },
            fluxvm_vsock_client::DEFAULT_CALL_TIMEOUT,
        )
        .await
    }

    /// Open an interactive shell on the guest over the vsock agent — see
    /// `fluxvm_vsock_client::open_shell`. The returned stream is raw PTY
    /// traffic once the handshake completes; callers relay it themselves
    /// (e.g. `fluxvm-api`'s WebSocket console endpoint).
    pub async fn open_console(
        &self,
        id: Uuid,
        cols: u16,
        rows: u16,
    ) -> Result<fluxvm_vsock_client::ConsoleStream> {
        let vm = self.get(id).await?;
        procbox_sandbox::require_guest(&vm, "an interactive console")?;
        fluxvm_vsock_client::open_shell(&vm, cols, rows, fluxvm_vsock_client::DEFAULT_CALL_TIMEOUT)
            .await
    }

    pub async fn delete(&self, id: Uuid) -> Result<()> {
        // A VM still being created: that create gives up at its next step
        // instead of finishing a VM nobody wants.
        let _give_up = match self.get(id).await {
            Ok(vm) if vm.status == VmStatus::Creating => {
                fluxvm_core::protect::guard_delete(&vm.name, &vm.labels)?;
                Some(vm_ops::DeleteWaiting::new(id))
            }
            _ => None,
        };
        let lock = self.lock_vm(id).await?;
        let mut vm = self.get(id).await?;
        // `fluxctl protect`: a protected VM is only removable after `fluxctl unprotect`.
        fluxvm_core::protect::guard_delete(&vm.name, &vm.labels)?;
        // A native container has no VMM: stop its unit (or launcher) and cgroup first.
        self.container_teardown(&vm).await;
        // A Paused VM is not "already stopped" — its process is fully
        // alive with vCPUs suspended (real bug found on real hardware: a
        // warm pool's never-claimed, still-Paused members were getting
        // their workspace/disk deleted out from under a live QEMU process,
        // because this only checked for Running, leaking an orphaned
        // process on every `delete_pool` and every pool-member cleanup).
        // `pid.is_some()` is the right test for "there's a process to kill"
        // regardless of which of those two statuses got it there.
        if vm.pid.is_some() {
            vm = self
                .stop_locked(id, true)
                .await
                .context("stopping VM before delete")?;
        }
        // Defense in depth: `stop()` already falls back from graceful
        // shutdown to a waited SIGTERM/SIGKILL, so this should never fire —
        // but if it somehow does, refuse to reclaim the disk out from under
        // a process that's still actually running, rather than silently
        // deleting it and leaking an untracked orphan (the original shape
        // of the bug above, one layer deeper).
        if let Some(pid) = vm.pid {
            if process::process_alive(pid).await {
                bail!("refusing to delete {id}: pid {pid} is still alive after stop");
            }
        }
        if let Some(h) = &vm.hibernation {
            hibernate::remove_state_dir(&h.dir);
        }
        diagnostics::remove_vm_dir(&self.cfg, id);
        // Record what must be reclaimed *before* the record that names it is
        // removed; `reconcile()` rolls a leftover intent forward after a crash.
        // The lock held in `_in_flight` keeps it away while this call runs.
        let resuming = journal::delete_pending(&self.cfg.state_dir, id);
        let _in_flight =
            journal::begin_delete(&self.cfg.state_dir, &journal::DeleteIntent::of(&vm))
                .context("journaling delete intent")?;
        let vm = match self.store.remove(id).await {
            Ok(vm) => vm.context("VM vanished")?,
            Err(e) => {
                // The caller is told the delete failed and the VM is still
                // listed: do not remove it later. An earlier interrupted
                // delete (`resuming`) stays pending.
                if !resuming && self.store.get(id).await.is_some() {
                    let _ = journal::finish_delete(&self.cfg.state_dir, id);
                }
                return Err(e);
            }
        };
        let intent = journal::DeleteIntent::of(&vm);
        self.reclaim_deleted(&intent, false).await?;
        journal::finish_delete(&self.cfg.state_dir, id)?;
        delete_finished(&intent);
        lock.remove();
        Ok(())
    }

    /// Everything a delete reclaims once the VM record is gone, from `delete()`
    /// itself or (`replay`) from the intent a crashed one left. Every step is
    /// idempotent, and nothing another VM record names is touched. A failure to
    /// remove a directory is returned, which keeps the intent pending.
    async fn reclaim_deleted(&self, intent: &journal::DeleteIntent, replay: bool) -> Result<()> {
        let id = intent.vm_id;
        // `None`: an intent from an older version, which did not say.
        let known = intent.vm.as_ref();
        let others: Vec<VmRecord> = self
            .store
            .list()
            .await
            .into_iter()
            .filter(|v| v.id != id)
            .collect();
        self.microvm_egress.release(id);
        let _ = fluxvm_network::dataplane::remove_sandbox_policy(&self.cfg, id);
        let _ = fluxvm_network::dataplane::delete_policy(&self.cfg, id);
        let _ = fluxvm_network::qemu_egress::delete_vm_policy(&self.cfg.state_dir, id);
        let _ = fluxvm_network::edge_contract::delete(&self.cfg, id);
        if let Some(uid) = known.and_then(|v| v.pod_uid.as_deref()) {
            self.release_pod_identity(id, uid).await;
        }
        self.activity.lock().await.remove(&id);
        let may_be_vz = known.is_none_or(|v| v.backend == BackendKind::Vz);
        if may_be_vz && cfg!(target_os = "macos") {
            if let Err(e) = self.delete_vm_signin(id).await {
                tracing::warn!(vm = %id, error = %e, "failed to remove the stored sign-in");
            }
        }
        // These three point at live state outside `workspace` (a
        // still-active LV, a still-running qemu-nbd process, a Ceph clone)
        // that only `delete` ever reclaims — `stop` deliberately leaves them
        // alone, same as it leaves the disk file itself alone, so a stopped
        // VM can be `start`ed again without reprovisioning storage.
        if let Some(lv) = &intent.lvm_lv {
            if !others.iter().any(|v| v.lvm_lv.as_ref() == Some(lv)) {
                if let Err(e) = fluxvm_image::storage::cleanup_lvm_lv(lv).await {
                    tracing::warn!(vm = %id, error = %e, "failed to remove LVM thin snapshot");
                }
            }
        }
        let workspace_shared = others.iter().any(|v| v.workspace == intent.workspace);
        if !workspace_shared && known.is_none_or(|v| v.storage == StorageBackend::Nbd) {
            if let Err(e) = fluxvm_image::storage::cleanup_nbd(&intent.workspace).await {
                tracing::warn!(vm = %id, error = %e, "failed to stop qemu-nbd export");
            }
        }
        if let Some(v) = known {
            // CephRbdInPlace and Shared disks belong to whoever created them;
            // never removed here (a Shared disk is outside `workspace`).
            if v.storage == StorageBackend::Shared {
                // By the time of a replay the same VM id may have resumed from
                // hibernation on another node and claimed the disk there.
                let elsewhere = replay
                    && shared_disk::read_lock(&v.disk)
                        .is_some_and(|l| l.host != shared_disk::local_host());
                if !elsewhere {
                    self.release_shared_disk(&v.disk, id);
                }
            }
            if v.storage == StorageBackend::CephRbd && !others.iter().any(|o| o.disk == v.disk) {
                if let Some(pool_image) = fluxvm_image::storage::ceph_rbd_ref(&v.disk) {
                    if let Err(e) =
                        fluxvm_image::storage::cleanup_ceph_rbd(&self.cfg, &pool_image).await
                    {
                        tracing::warn!(vm = %id, error = %e, "failed to remove Ceph RBD clone (unverified backend)");
                    }
                }
            }
        }
        if !workspace_shared && intent.workspace.exists() {
            if may_be_vz && (known.is_some() || cfg!(target_os = "macos")) {
                fluxvm_apple::release_mac(&intent.workspace);
            }
            journal::remove_tree(&intent.workspace)?;
        }
        // Firecracker-jailer VMs place resources under a separate chroot
        // tree (`cfg.jailer.chroot_base_dir`, not `state_dir`) that
        // `workspace` above never covers.
        if let Some(jail_path) = &intent.jail_path {
            journal::remove_tree(jail_path)?;
        }
        if let Some(v) = known {
            self.remove_unreferenced_clone_base(&v.image).await;
        }
        Ok(())
    }

    pub fn list_vm_templates(&self) -> Result<Vec<templates::VmTemplate>> {
        Ok(templates::load(&self.cfg.state_dir)?
            .into_values()
            .collect())
    }

    pub fn get_vm_template(&self, name: &str) -> Result<templates::VmTemplate> {
        templates::load(&self.cfg.state_dir)?
            .remove(name)
            .with_context(|| format!("template {name:?} not found"))
    }

    /// Save (or with `replace`, overwrite) a named template.
    pub async fn save_vm_template(
        &self,
        name: &str,
        description: Option<String>,
        spec: CreateVmRequest,
        replace: bool,
    ) -> Result<templates::VmTemplate> {
        templates::validate_name(name)?;
        let _guard = self.template_lock.lock().await;
        let mut all = templates::load(&self.cfg.state_dir)?;
        if !replace && all.contains_key(name) {
            bail!("template {name:?} already exists");
        }
        let t = templates::VmTemplate {
            name: name.to_string(),
            description,
            created_at: Utc::now(),
            spec: templates::spec_from_request(spec),
        };
        all.insert(name.to_string(), t.clone());
        templates::store(&self.cfg.state_dir, &all)?;
        audit_event("vm_template.save", &[("template", name)]);
        Ok(t)
    }

    pub async fn delete_vm_template(&self, name: &str) -> Result<()> {
        let image = {
            let _guard = self.template_lock.lock().await;
            let mut all = templates::load(&self.cfg.state_dir)?;
            let t = all
                .remove(name)
                .with_context(|| format!("template {name:?} not found"))?;
            templates::store(&self.cfg.state_dir, &all)?;
            t.spec.image
        };
        self.remove_unreferenced_clone_base(&image).await;
        audit_event("vm_template.delete", &[("template", name)]);
        Ok(())
    }

    /// The template's spec renamed to `vm_name`, ready for `create`.
    ///
    /// The template's port forwards name host ports (a template saved from a running VM carries that VM's SSH forward), and two
    /// VMs cannot listen on one host port, so each forward moves to a port of its own, as for a clone. Without this the new VM
    /// failed to start ("Could not set up host forwarding rule") for as long as the VM the template came from was running.
    pub async fn vm_template_request(
        &self,
        template: &str,
        vm_name: &str,
    ) -> Result<CreateVmRequest> {
        validate_vm_name(vm_name)?;
        let mut req = self.get_vm_template(template)?.spec;
        // The template keeps the name of the VM it was saved from, and often that VM's hostname.
        let saved_name = req.name.clone();
        rename_copied_spec(&mut req, &saved_name, vm_name);
        let records = self.store.list().await;
        // The reservation is released at once: `create` follows immediately, and a second instantiation in the same instant
        // is the only way to pick the same port twice.
        drop(clone_ports::give_own_ports(
            &mut req,
            &records,
            &clone_ports::host_port_free,
        )?);
        Ok(req)
    }

    /// Refuses `volumes` (files under `<state_dir>/volumes`) that another VM record on this host already names as an
    /// extra disk: two guests writing one raw disk would corrupt it.
    async fn ensure_volumes_exclusive(
        &self,
        volumes: &[std::path::PathBuf],
        this: Option<Uuid>,
    ) -> Result<()> {
        if volumes.is_empty() {
            return Ok(());
        }
        let canon = |p: &std::path::Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let mine: Vec<std::path::PathBuf> = volumes.iter().map(|p| canon(p.as_path())).collect();
        for vm in self.store.list().await {
            if Some(vm.id) == this {
                continue;
            }
            let Some(a) = vm.request.apple.as_ref() else {
                continue;
            };
            if let Some(d) = a
                .extra_disks
                .iter()
                .find(|d| mine.contains(&canon(d.path.as_path())))
            {
                bail!(
                    "volume {} is already attached to VM {} ({}); a volume serves one VM at a time",
                    d.path.display(),
                    vm.name,
                    vm.id
                );
            }
        }
        Ok(())
    }

    fn clone_base_dir(&self) -> std::path::PathBuf {
        self.cfg.state_dir.join("images").join("clones")
    }

    /// A clone's flattened base lives under `images/clones/` and backs the
    /// clone's copy-on-write disk; drop it once no VM references it.
    async fn remove_unreferenced_clone_base(&self, image: &std::path::Path) {
        if !image.starts_with(self.clone_base_dir()) {
            return;
        }
        if self.list().await.iter().any(|v| v.request.image == image) {
            return;
        }
        match templates::load(&self.cfg.state_dir) {
            Ok(all) if all.values().all(|t| t.spec.image != image) => {}
            _ => return,
        }
        if let Err(e) = fs::remove_file(image) {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(image = %image.display(), error = %e, "failed to remove clone base");
            }
        }
        // A macOS clone's base is a directory of its own (disk, hardware model, auxiliary storage).
        if let Some(d) = image.parent()
            && d != self.clone_base_dir()
            && d.starts_with(self.clone_base_dir())
        {
            let _ = fs::remove_dir_all(d);
        }
    }

    /// Copy a stopped VM into a new VM: flatten its disk (backing chain
    /// included) into `images/clones/`, then `create` (which starts it) from
    /// that with the source's spec, a fresh MAC, free host ports for its port
    /// forwards, and the source's labels.
    pub async fn clone_vm(
        self: &Arc<Self>,
        id: Uuid,
        name: String,
        actor: Option<&str>,
    ) -> Result<VmRecord> {
        self.clone_vm_from(id, name, actor, None).await
    }

    /// [`Self::clone_vm`], or with `snapshot` a new VM from that snapshot's disk (vz): the source may then be in any
    /// state, since the snapshot's disk does not change. Only the root disk is taken from a snapshot.
    pub async fn clone_vm_from(
        self: &Arc<Self>,
        id: Uuid,
        name: String,
        actor: Option<&str>,
        snapshot: Option<&str>,
    ) -> Result<VmRecord> {
        validate_vm_name(&name)?;
        let src = self.get(id).await?;
        self.ensure_name_free(&name, src.request.tenant.as_deref())
            .await?;
        // Data disks of an in-tree KVM VM are copied once the clone exists (below).
        let kvm_data = if self.is_kvm_flux_vm(&src) && snapshot.is_none() {
            fluxvm_hypervisor::data_disks::list(&src.workspace)
        } else {
            Vec::new()
        };
        if snapshot.is_some() && kvm_disks::has_data_disks(&src.workspace) {
            bail!(
                "a clone from a snapshot does not copy data disks; stop the VM and clone it instead"
            );
        }
        let disk = match snapshot {
            Some(tag) => {
                validate_snapshot_tag(tag)?;
                if src.backend != BackendKind::Vz {
                    bail!(
                        "a clone from a snapshot is implemented for the vz backend; stop the VM and clone it instead"
                    );
                }
                let d = fluxvm_apple::snapshot_dir(&src.workspace, tag).join("disk.raw");
                if !d.is_file() {
                    bail!("snapshot {tag:?} not found for VM {id}");
                }
                d
            }
            None => {
                if src.status != VmStatus::Stopped {
                    bail!(
                        "clone needs a stopped VM for a consistent disk (status={:?}); stop it first, or clone from a snapshot",
                        src.status
                    );
                }
                backup::root_disk(&src)?
            }
        };
        if src.request.storage != StorageBackend::Default || !disk.is_file() {
            bail!("clone supports local file-backed disks only");
        }
        let vz = src.backend == BackendKind::Vz;
        let macos = vz
            && src
                .request
                .apple
                .as_ref()
                .is_some_and(|a| a.guest_os == fluxvm_core::model::AppleGuest::Macos);
        let dir = self.clone_base_dir();
        tokio::fs::create_dir_all(&dir).await?;
        let id8 = Uuid::new_v4().simple().to_string()[..8].to_owned();
        // The base keeps the source disk's format: raw for every backend but QEMU on default storage, and the native
        // KVM engine accepts only a base named `.raw`/`.ext4`.
        let src_format = backup::root_disk_format(&src);
        let base_ext = if vz || src_format == "raw" {
            "raw"
        } else {
            "qcow2"
        };
        let base = if macos {
            // A macOS guest is its disk plus its hardware model and auxiliary storage (NVRAM): the base gets a directory
            // of its own laid out like a prepared template, which `create` adopts (`adopt_macos_template`). The machine
            // identifier is not copied, so the clone is a machine of its own.
            let tdir = dir.join(format!("{name}-{id8}"));
            tokio::fs::create_dir_all(&tdir).await?;
            let snap_dir = snapshot.map(|tag| fluxvm_apple::snapshot_dir(&src.workspace, tag));
            for f in fluxvm_apple::MACOS_TEMPLATE_FILES {
                let from = snap_dir
                    .as_ref()
                    .map(|d| d.join(f))
                    .filter(|p| p.is_file())
                    .unwrap_or_else(|| src.workspace.join(f));
                if !from.is_file() {
                    let _ = fs::remove_dir_all(&tdir);
                    bail!(
                        "cannot clone this macOS guest: its {f} is missing from {}",
                        src.workspace.display()
                    );
                }
                if let Err(e) = fluxvm_apple::clone_file(&from, &tdir.join(f)) {
                    let _ = fs::remove_dir_all(&tdir);
                    return Err(e);
                }
            }
            tdir.join("disk.raw")
        } else {
            dir.join(format!("{name}-{id8}.{base_ext}"))
        };
        // Removes what a failed clone left under `images/clones/` (the base file, or a macOS base's directory).
        let discard_base = |base: &std::path::Path| {
            if macos {
                if let Some(d) = base.parent() {
                    let _ = fs::remove_dir_all(d);
                }
            } else {
                let _ = fs::remove_file(base);
            }
        };
        if vz {
            // vz disks are raw: an APFS clone is instant and needs no qemu-img on the Mac.
            let out = tokio::process::Command::new("cp")
                .arg("-c")
                .arg(&disk)
                .arg(&base)
                .output()
                .await
                .context("running cp -c")?;
            if !out.status.success() {
                let _ = fs::remove_file(&base);
                if let Err(e) = tokio::fs::copy(&disk, &base).await {
                    discard_base(&base);
                    return Err(
                        anyhow::Error::new(e).context(format!("copying {}", disk.display()))
                    );
                }
            }
        } else {
            let out = tokio::process::Command::new(&self.cfg.qemu_img_binary)
                // Named, not probed: a guest can write an image header to its raw disk.
                .args(["convert", "-f", &src_format, "-O", base_ext])
                .arg(&disk)
                .arg(&base)
                .output()
                .await
                .with_context(|| format!("running {}", self.cfg.qemu_img_binary))?;
            if !out.status.success() {
                let _ = fs::remove_file(&base);
                bail!(
                    "qemu-img convert failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
        }
        // The base is a whole guest disk. A macOS base is a directory of files, cloned with their modes.
        if let Err(e) = fluxvm_core::private_fs::restrict_disk(&base) {
            discard_base(&base);
            return Err(anyhow::Error::new(e).context(format!("restricting {}", base.display())));
        }
        // Two guests with one machine-id share a DHCP identity, a journal id and whatever else is derived from it.
        if !macos && let Err(e) = fluxvm_image::reset_machine_id(&base, base_ext == "raw").await {
            tracing::warn!(
                vm = %id,
                "the clone keeps the source's machine-id: {e:#}"
            );
        }
        let mut req = src.request.clone();
        // A persistent volume serves one VM at a time: it stays with the source, the clone does not get it.
        let volumes_dir = self.cfg.state_dir.join("volumes");
        if let Some(a) = req.apple.as_mut() {
            a.extra_disks
                .retain(|d| !fluxvm_core::policy::path_within(&d.path, &volumes_dir));
        }
        // A clone that kept the source's cloud-init hostname would answer to the old name on the network.
        rename_copied_spec(&mut req, &src.name, &name);
        req.image = base.clone();
        req.loadvm_tag = None;
        // The flattened base already carries the source's current virtual
        // size, which a live `disk resize` may have grown past this value.
        req.disk_size_gib = None;
        if let Some(actor) = actor {
            req.created_by_token = Some(actor.to_string());
        }
        if let NetworkSpec::Tap { mac, .. } = &mut req.network {
            *mac = None;
        }
        // The base is an installed guest: the clone boots it, it does not install again.
        if let Some(a) = req.apple.as_mut() {
            a.install = false;
        }
        let records = self.store.list().await;
        // Held until `create` has put the clone's record, which names the ports, in the store.
        let _ports =
            match clone_ports::give_own_ports(&mut req, &records, &clone_ports::host_port_free) {
                Ok(r) => r,
                Err(e) => {
                    discard_base(&base);
                    return Err(e);
                }
            };
        let before: std::collections::HashSet<Uuid> = records.iter().map(|v| v.id).collect();
        let clone_name = req.name.clone();
        let created = match self.create(req).await {
            Ok(vm) => vm,
            Err(e) => {
                // `create` keeps a Failed record on error; it would point at
                // the base removed below.
                for vm in self.store.list().await {
                    if vm.name == clone_name && !before.contains(&vm.id) {
                        let _ = self.delete(vm.id).await;
                    }
                }
                discard_base(&base);
                return Err(e);
            }
        };
        if !kvm_data.is_empty() {
            // The guest finds its disks at boot, so the clone, started by
            // `create` without them, is stopped, given its copies, and started again.
            let copied = async {
                self.stop(created.id).await?;
                kvm_disks::copy_into(&kvm_data, &created.workspace).await?;
                self.start(created.id).await
            }
            .await;
            if let Err(e) = copied {
                let _ = self.delete(created.id).await;
                return Err(e.context("copying the data disks to the clone"));
            }
        }
        // A snapshot holds the root disk only; the live data disks would not match it.
        let data = if snapshot.is_some() || self.is_kvm_flux_vm(&src) {
            Vec::new()
        } else {
            fluxvm_qemu::disks::data_disks(&src.workspace)
        };
        if !data.is_empty() {
            let dst_dir = fluxvm_qemu::disks::disks_dir(&created.workspace);
            tokio::fs::create_dir_all(&dst_dir).await?;
            for (disk, path) in data {
                let out = tokio::process::Command::new(&self.cfg.qemu_img_binary)
                    .args(["convert", "-O", "qcow2"])
                    .arg(&path)
                    .arg(dst_dir.join(format!("{disk}.qcow2")))
                    .output()
                    .await
                    .with_context(|| format!("running {}", self.cfg.qemu_img_binary))?;
                if !out.status.success() {
                    let _ = self.delete(created.id).await;
                    bail!(
                        "copying data disk {disk:?}: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    );
                }
                let copy = dst_dir.join(format!("{disk}.qcow2"));
                fluxvm_core::private_fs::restrict_disk(&copy)
                    .with_context(|| format!("restricting {}", copy.display()))?;
                fluxvm_qemu::disks::copy_disk_io(&src.workspace, &created.workspace, &disk)?;
            }
        }
        let vm = if src.labels.is_empty() {
            created
        } else {
            self.patch(
                created.id,
                fluxvm_core::model::VmPatch {
                    name: None,
                    labels: src
                        .labels
                        .iter()
                        .filter(|(k, _)| k.as_str() != CREATE_FAILED_LABEL)
                        .map(|(k, v)| (k.clone(), Some(v.clone())))
                        .collect(),
                },
            )
            .await?
        };
        audit_event(
            "vm.clone",
            &[
                ("vm_id", &vm.id.to_string()),
                ("source", &id.to_string()),
                ("snapshot", snapshot.unwrap_or("")),
            ],
        );
        Ok(vm)
    }

    /// Rolls forward deletes that were interrupted by a crash.
    async fn replay_pending_deletes(&self) {
        for intent in journal::pending_deletes(&self.cfg.state_dir) {
            if !journal::delete_abandoned(&self.cfg.state_dir, intent.vm_id) {
                continue;
            }
            // The record is still there: the crash came before it was removed.
            // The delete was asked for, so run all of it again.
            if let Some(vm) = self.store.get(intent.vm_id).await {
                if fluxvm_core::protect::is_protected(&vm.labels) {
                    tracing::warn!(vm = %vm.id, "dropping an interrupted delete: the VM has since been protected");
                    let _ = journal::finish_delete(&self.cfg.state_dir, vm.id);
                    continue;
                }
                tracing::warn!(vm = %vm.id, "completing a delete interrupted by a crash");
                if let Err(e) = Box::pin(self.delete(vm.id)).await {
                    tracing::warn!(vm = %vm.id, error = %e, "completing an interrupted delete failed");
                }
                continue;
            }
            tracing::warn!(vm = %intent.vm_id, "completing a delete interrupted by a crash");
            match self.reclaim_deleted(&intent, true).await {
                Ok(()) => {
                    let _ = journal::finish_delete(&self.cfg.state_dir, intent.vm_id);
                    delete_finished(&intent);
                }
                Err(e) => {
                    tracing::warn!(vm = %intent.vm_id, error = %e, "completing an interrupted delete failed");
                }
            }
        }
    }

    /// Puts a deleted QMP socket on the live VM's record (`error`), so that
    /// `list` and `get` show it before a command fails, and takes it off again.
    async fn note_qmp_socket(&self, vm: &VmRecord, pid: u32) -> Result<()> {
        let lost = fluxvm_qemu::missing_qmp_socket(vm)
            .map(|socket| fluxvm_qemu::qmp_socket_lost_message(vm, &socket));
        let Some(mut fresh) = self.store.get(vm.id).await else {
            return Ok(());
        };
        if fresh.pid != Some(pid) || !matches!(fresh.status, VmStatus::Running | VmStatus::Paused) {
            return Ok(());
        }
        match lost {
            Some(message) if fresh.error.is_none() => {
                tracing::warn!(vm = %fresh.id, "{message}");
                fresh.error = Some(message);
            }
            None if has_lost_qmp_socket(&fresh) => fresh.error = None,
            _ => return Ok(()),
        }
        self.store.update(fresh).await
    }

    /// Records a running or paused VM whose VMM is gone as `Stopped`, releases what it held, and hands the record back.
    async fn record_vmm_gone(&self, mut vm: VmRecord) -> Result<VmRecord> {
        vm.status = VmStatus::Stopped;
        vm.pid = None;
        forget_lost_qmp_socket(&mut vm);
        let _ = fluxvm_network::dataplane::remove_sandbox_policy(&self.cfg, vm.id);
        if let Some(tap) = &vm.tap_name {
            let _ = fluxvm_network::cleanup(
                &self.cfg.state_dir,
                vm.id,
                &vm.request.network,
                tap,
                vm.netns.as_deref(),
            )
            .await;
        }
        vm.netns = None;
        if let Some(cgroup_path) = vm.cgroup_path.take() {
            let _ = fluxvm_network::qemu_cgroup::detach(
                &self.cfg.sandbox.dataplane,
                vm.id,
                &cgroup_path,
            );
            if let Ok(mgr) = fluxvm_cgroup::CgroupManager::from_path(cgroup_path) {
                let _ = mgr.remove();
            }
        }
        self.store.update(vm.clone()).await?;
        self.on_vm_exit(&vm).await;
        Ok(vm)
    }

    pub async fn reconcile(&self) -> Result<()> {
        let now = Utc::now();
        self.replay_pending_deletes().await;
        self.replay_pending_ops().await;
        for vm in self.store.list().await {
            if vm.status == VmStatus::Running || vm.status == VmStatus::Paused {
                if let Some(pid) = vm.pid {
                    if !process::process_alive(pid).await {
                        self.record_vmm_gone(vm).await?;
                        continue;
                    }

                    self.note_qmp_socket(&vm, pid).await?;

                    // A unit with its own mount namespace (ProtectSystem=,
                    // PrivateTmp=, RootDirectory=) keeps `ip netns add`'s
                    // mount to itself, so after a restart the named handle of
                    // a running VM is a dead file and every `ip netns exec`
                    // into it fails. The VMM still holds the namespace: bind
                    // it again. Does nothing while the handle works.
                    if let Some(ns) = &vm.netns
                        && let Err(e) = fluxvm_network::netns::repair_named_netns(ns, pid).await
                    {
                        tracing::warn!(
                            vm = %vm.id,
                            netns = %ns,
                            error = %e,
                            "repairing the named netns handle"
                        );
                    }

                    if vm.backend == BackendKind::Qemu
                        && !vm.labels.contains_key(live_migration::MACHINE_TYPE_LABEL)
                    {
                        match fluxvm_qemu::running_machine_type(&vm).await {
                            Ok(t) => {
                                if let Some(mut fresh) = self.store.get(vm.id).await
                                    && fresh.pid == Some(pid)
                                    && !fresh
                                        .labels
                                        .contains_key(live_migration::MACHINE_TYPE_LABEL)
                                {
                                    fresh
                                        .labels
                                        .insert(live_migration::MACHINE_TYPE_LABEL.into(), t);
                                    self.store.update(fresh).await?;
                                }
                            }
                            Err(e) => {
                                tracing::debug!(vm = %vm.id, error = %e, "reading the QEMU machine type")
                            }
                        }
                    }

                    // Daemon restart / package upgrades can leave a live VMM
                    // while TC pins/filters are missing or on an older schema.
                    if self.cfg.sandbox.dataplane.mode != fluxvm_core::config::DataplaneMode::Legacy
                        && vm.backend != BackendKind::Vz
                        && has_dataplane_edge(
                            &vm.request.network,
                            vm.netns.is_some() || vm.tap_name.is_some(),
                        )
                    {
                        let needs_repair = fluxvm_network::dataplane::status(&self.cfg, vm.id)
                            .map(|s| !s.attached || !s.schema_compatible || !s.policy_synced)
                            .unwrap_or(true);
                        if needs_repair {
                            let iface = fluxvm_network::dataplane_interface_name(
                                vm.id,
                                vm.netns.is_some(),
                                vm.tap_name.as_deref(),
                            );
                            let extra = if self.cfg.sandbox.egress_allow_domains.is_empty() {
                                vec![]
                            } else {
                                fluxvm_network::egress::resolve_allow_cidrs(
                                    &self.cfg.sandbox.egress_allow_domains,
                                )
                                .await
                            };
                            match fluxvm_network::dataplane::ensure_sandbox_policy(
                                &self.cfg,
                                vm.id,
                                iface.as_deref(),
                                &extra,
                            ) {
                                Ok(true) => tracing::info!(
                                    vm = %vm.id,
                                    "repaired FluxVM eBPF dataplane attachment"
                                ),
                                Ok(false) => {}
                                Err(e) => tracing::warn!(
                                    vm = %vm.id,
                                    error = %e,
                                    "failed to repair FluxVM eBPF dataplane"
                                ),
                            }
                        }
                    }
                }
            } else if vm.status == VmStatus::Creating
                && now - vm.created_at > STUCK_CREATING_GRACE
                // An adopt-mode receiver's placeholder is inserted at the
                // start of `launch_adopt_receiver`, carries the *source's*
                // `created_at` (so the grace above is already long past), and
                // only gets its receiver file after QEMU and the network are
                // up -- seconds later. A tick landing in that window used to
                // delete the receiver mid-launch and the migration then
                // failed at commit with the destination runtime "failed".
                // Receiver placeholders are labelled; the launch path removes
                // the placeholder itself on every error, and the receiver
                // file's TTL (`reap_migration_receivers`) owns cleanup once it
                // exists.
                && !vm.labels.contains_key(live_migration::MIGRATING_FROM_LABEL)
                // An adopt-mode receiver's placeholder carries the source's
                // `created_at` and stays Creating until adopted; its receiver
                // file's TTL (`reap_migration_receivers`) owns its cleanup.
                && !self
                    .receiver_dir()
                    .join(format!("{}.json", vm.id))
                    .exists()
                && !vm_lock::is_held(&self.cfg.state_dir, vm.id)?
            {
                // `create()` sets this placeholder's status to Running or
                // Failed as its very last step — a record still Creating
                // this long after `created_at` means the process running
                // that `create()` call was killed or crashed mid-flight
                // (real trigger: `fluxctl serve` killed while a pool
                // backfill's `create()` was in progress) before it could
                // reach either outcome. Nothing else will ever finish or
                // clean up this placeholder, so reclaim it here rather than
                // leave permanent litter in the store.
                tracing::warn!(vm=%vm.id, "cleaning up a VM stuck in Creating status — its creating process likely crashed");
                let _ = self.delete(vm.id).await;
            }
        }

        // Stale UUID pins are safe to collect only after the VM record is gone.
        let live_ids: Vec<Uuid> = self
            .store
            .list()
            .await
            .into_iter()
            .map(|vm| vm.id)
            .collect();
        if let Err(e) = fluxvm_network::dataplane::reconcile_orphan_pins(&self.cfg, &live_ids) {
            tracing::warn!(error = %e, "failed to reconcile orphan FluxVM eBPF pins");
        }
        self.sweep_orphans().await;
        Ok(())
    }

    /// Runs `reconcile()`, TTL cleanup, and pool backfill on every tick.
    /// Pool backfill in particular *needs* this: `create_pool`/
    /// `claim_from_pool` also fire off a best-effort background top-up via
    /// `tokio::spawn`, but that only actually finishes if the calling
    /// process stays alive long enough — true for a request handled inside
    /// this `serve` process, but NOT true for a one-shot `fluxctl pool
    /// create`/`claim` CLI invocation, which exits (killing every task it
    /// spawned, finished or not) right after printing its result. This tick
    /// is the backstop that keeps every pool topped up regardless of which
    /// process's claim/create under-filled it — the same reason TTL cleanup
    /// lives here rather than in `delete`'s caller.
    pub fn start_reaper(self: &Arc<Self>) {
        self.start_container_supervisor();
        let me = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(
                me.cfg.reaper_interval_secs.max(1),
            ));
            loop {
                tick.tick().await;
                if let Err(e) = me.reconcile().await {
                    tracing::warn!(error=?e, "reconcile failed");
                }
                let now = Utc::now();
                for vm in me.store.list().await {
                    if vm.expires_at.is_some_and(|t| t <= now) {
                        if let Err(e) = me.delete(vm.id).await {
                            tracing::warn!(vm=%vm.id, error=?e, "TTL cleanup failed");
                        }
                    }
                }
                for pool in me.pools.list().await {
                    if pool.members.len() < pool.size {
                        me.spawn_backfill(pool.name);
                    }
                }
                me.reap_migration_receivers().await;
                me.run_pending_restarts().await;
                me.ensure_crash_watchers().await;
                me.run_power_schedules().await;
                me.sweep_captures().await;
                me.sync_container_ports().await;
                me.sync_microvm_egress().await;
                // Opt-in (`FLUXVM_KEEPAWAKE_WHILE_RUNNING=1`): hold a sleep assertion only while a vz VM runs.
                {
                    let running = me
                        .store
                        .list()
                        .await
                        .iter()
                        .filter(|v| {
                            v.request.backend == BackendKind::Vz && v.status == VmStatus::Running
                        })
                        .count();
                    fluxvm_apple::keepawake::sync_running(running);
                }
                if !me
                    .scheduled_snapshots_busy
                    .swap(true, std::sync::atomic::Ordering::AcqRel)
                {
                    let me2 = me.clone();
                    tokio::spawn(async move {
                        me2.run_scheduled_snapshots().await;
                        me2.scheduled_snapshots_busy
                            .store(false, std::sync::atomic::Ordering::Release);
                    });
                }
            }
        });
    }

    // ---- Warm VM pools ----
    //
    // A pool keeps `size` VMs booted from `template` sitting `Paused`,
    // ready to be handed out by `claim_from_pool` in resume time (already
    // fast — see the "Pause, resume, and exec" README section) instead of
    // full create time. Pool membership (`PoolStore`) and VM lifecycle
    // (`Store`) are separate, separately-locked stores; the invariant kept
    // between them is "every id in `PoolRecord::members` is a `Paused`
    // `VmRecord` not claimed by anyone else," maintained by always popping
    // a member (removing it from that invariant) before doing anything
    // with it, and always pushing a newly-created member only after it's
    // fully paused and ready.

    pub async fn create_pool(self: &Arc<Self>, spec: PoolSpec) -> Result<PoolRecord> {
        validate_vm_name(&spec.name)?;
        if spec.size == 0 {
            bail!("pool size must be at least 1");
        }
        if self.pools.get(&spec.name).await.is_some() {
            bail!("pool '{}' already exists", spec.name);
        }
        let record = PoolRecord {
            name: spec.name.clone(),
            size: spec.size,
            template: spec.template,
            members: vec![],
            claimed_total: 0,
        };
        self.pools.insert(record.clone()).await?;
        self.spawn_backfill(record.name.clone());
        Ok(record)
    }

    pub async fn list_pools(&self) -> Vec<PoolRecord> {
        self.pools.list().await
    }

    pub async fn get_pool(&self, name: &str) -> Result<PoolRecord> {
        self.pools.get(name).await.context("pool not found")
    }

    pub async fn delete_pool(&self, name: &str) -> Result<()> {
        let record = self.pools.remove(name).await?.context("pool not found")?;
        for id in record.members {
            let _ = self.delete(id).await;
        }
        // A member whose creator died mid-way (a one-shot CLI that exited) never joined the list.
        self.roll_back_abandoned_pool_members(name).await;
        Ok(())
    }

    /// Changes an existing pool's target `size`, the one thing `create_pool`
    /// has no way to fix up after the fact today (a pool sized wrong for
    /// its actual load previously had to be deleted -- discarding every
    /// still-ready warm member -- and recreated from the same spec just to
    /// change one number).
    ///
    /// Growing (`size` > current) only updates the stored target and fires
    /// off the same background `spawn_backfill` `create_pool`/
    /// `claim_from_pool` already use -- the reaper's per-tick top-up is the
    /// same backstop for a resize as it is for those two, so a caller
    /// inside `serve` needs nothing further; a one-shot CLI caller should
    /// follow up with `backfill_pool_sync` exactly as `fluxctl pool create`
    /// already does, for the same reason (see its own doc comment).
    ///
    /// Shrinking (`size` < current) is handled synchronously and
    /// immediately, not left for the reaper: a caller asking for a smaller
    /// pool is asking to give resources back, and there's no reason to sit
    /// on idle-but-unwanted paused VMs until the next tick. Excess ready
    /// members are popped and deleted one at a time, fail-open per member
    /// (matching `delete_pool`'s own "best effort, log and keep going"
    /// cleanup) -- a single stuck member's delete failure must not stop the
    /// rest of the trim, and must not roll back the size change itself
    /// (leaving `size` reduced but membership not yet caught up is a
    /// correct, if temporary, state: the next reaper tick only ever grows a
    /// pool toward `size`, never shrinks it, so an under-trimmed pool
    /// simply stays put rather than drifting back up).
    ///
    /// Both directions are serialized against this same pool's own
    /// `backfill_pool` via `backfill_locks`, so a shrink can never race a
    /// concurrent grow's member creation (or vice versa) into an
    /// inconsistent intermediate membership count.
    pub async fn resize_pool(self: &Arc<Self>, name: &str, size: usize) -> Result<PoolRecord> {
        if size == 0 {
            bail!("pool size must be at least 1");
        }
        let lock = self.backfill_lock(name).await;
        let _guard = lock.lock().await;

        let existing = self.pools.get(name).await.context("pool not found")?;
        self.pools
            .set_size(name, size)
            .await?
            .context("pool not found")?;

        if size < existing.size {
            for _ in 0..(existing.size - size) {
                let Some(id) = self.pools.pop_member(name).await? else {
                    break; // fewer ready members than the excess to trim -- nothing left to remove right now
                };
                if let Err(e) = self.delete(id).await {
                    tracing::warn!(pool = %name, vm = %id, error = ?e, "failed to delete excess pool member while shrinking pool");
                }
            }
        }
        drop(_guard);
        if size > existing.size {
            self.spawn_backfill(name.to_string());
        }
        // Re-read rather than reuse either value above: it must reflect the
        // shrink loop's own member removals, which happened after both.
        self.pools.get(name).await.context("pool not found")
    }

    /// Pops one ready member off `name`'s pool, resumes it (fast — the
    /// member was already fully booted and paused ahead of time), applies
    /// `overrides`, and triggers a backfill to replace it. Fails with a
    /// clear "no ready members" error rather than falling back to a slow
    /// synchronous create — a caller who wants that can just call
    /// `create()` directly instead of `claim_from_pool`.
    ///
    /// `token_tenant`, when the caller's own API token carries one, is
    /// checked against the resumed member's own `request.tenant` (which
    /// `create_pool`'s own enforcement should already have set to match
    /// the pool's owning tenant) -- a mismatch is rejected outright rather
    /// than silently handed over. Without this, claiming from any pool
    /// whose tenant didn't happen to match the caller's own would have
    /// left `tenant_guard_middleware` denying the very caller who just
    /// claimed it access to every one of its own `/v1/vms/{id}/...`
    /// routes afterward (their token's tenant would never match the
    /// claimed VM's), which is a correctness break, not just a security
    /// one.
    pub async fn claim_from_pool(
        self: &Arc<Self>,
        name: &str,
        overrides: ClaimOverrides,
        token_tenant: Option<&str>,
    ) -> Result<VmRecord> {
        // Before popping: a bad request must not consume a ready member.
        overrides.validate().map_err(|e| anyhow::anyhow!(e))?;
        let Some(id) = self.pools.pop_member(name).await? else {
            bail!(
                "pool '{name}' has no ready members right now — try again shortly, or increase its size"
            );
        };
        self.spawn_backfill(name.to_string());

        let mut vm = match self.resume(id).await {
            Ok(vm) => vm,
            Err(e) => {
                // Already popped, so no one else can claim it — clean up
                // rather than leak a paused-but-broken VM outside any
                // pool's accounting.
                let _ = self.delete(id).await;
                return Err(e).context("resuming claimed pool member");
            }
        };
        if let Some(t) = token_tenant {
            if vm.request.tenant.as_deref() != Some(t) {
                // Already popped -- same "clean up rather than leak a
                // claimed-but-unusable VM outside any pool's accounting"
                // reasoning as the resume-failure case above; a backfill
                // was already triggered to replace it.
                let _ = self.delete(id).await;
                bail!(
                    "token tenant '{t}' cannot claim a pool member belonging to a different tenant"
                );
            }
        }
        if let Some(new_name) = overrides.name {
            vm.request.name = new_name.clone();
            vm.name = new_name;
        }
        // The pool member was booted before any Pod existed; recording the Pod's UID here is what lets the
        // dataplane attached at NIC hotplug mint the Pod's eBPF identity (Pod-scoped network policy).
        if overrides.pod_uid.is_some() {
            vm.request.pod_uid = overrides.pod_uid;
        }
        vm.request.ttl_seconds = overrides.ttl_seconds;
        vm.expires_at = overrides
            .ttl_seconds
            .map(|s| Utc::now() + Duration::seconds(s as i64));
        self.store.update(vm.clone()).await?;
        // Best-effort: the claim itself is already done (the VM is resumed
        // and handed back below) by the time this runs, so a failure here
        // must not turn a completed claim into an error over a stats
        // counter — log and keep going, same "observability must never
        // block or unwind the operation it's observing" reasoning as every
        // metrics-recording call elsewhere in this file.
        if let Err(e) = self.pools.increment_claimed(name).await {
            tracing::warn!(pool = %name, error = ?e, "failed to bump pool claimed_total");
        }
        Ok(vm)
    }

    /// Blocking variant of the backfill that `create_pool`/`claim_from_pool`
    /// otherwise only fire off in the background: waits for `name`'s pool
    /// to actually reach its target size before returning. Meant for
    /// one-shot callers — the CLI's `fluxctl pool create` uses this so the
    /// pool is genuinely ready by the time that (short-lived) process
    /// exits, without depending on a separately-running `fluxctl serve`
    /// daemon's reaper tick to finish the job later. A REST caller inside
    /// `serve` has no need for this — the process outlives the background
    /// task either way.
    pub async fn backfill_pool_sync(self: &Arc<Self>, name: &str) -> Result<()> {
        self.backfill_pool(name).await
    }

    fn spawn_backfill(self: &Arc<Self>, pool_name: String) {
        let me = self.clone();
        tokio::spawn(async move {
            if let Err(e) = me.backfill_pool(&pool_name).await {
                tracing::warn!(pool = %pool_name, error = ?e, "pool backfill failed");
            }
        });
    }

    async fn backfill_lock(&self, name: &str) -> Arc<AsyncMutex<()>> {
        let mut locks = self.backfill_locks.lock().await;
        locks
            .entry(name.to_string())
            .or_insert_with(|| Arc::new(AsyncMutex::new(())))
            .clone()
    }

    async fn backfill_pool(self: &Arc<Self>, name: &str) -> Result<()> {
        // Serializes backfill runs for THIS pool only (create_pool's
        // initial fill and a claim's replenishment can race each other);
        // backfills for other pools take a different lock and proceed
        // concurrently.
        let lock = self.backfill_lock(name).await;
        let _guard = lock.lock().await;

        loop {
            let Some(record) = self.pools.get(name).await else {
                return Ok(());
            }; // pool deleted meanwhile
            if record.members.len() >= record.size {
                return Ok(());
            }
            let mut req = record.template.clone();
            req.name = format!("{name}-pool-{}", Uuid::new_v4());
            req.ttl_seconds = None; // a paused pool member must never expire on its own
            // Not `create`: a pool made before names were checked must still refill, and the suffix passes 63.
            let vm = self
                .create_with(req, true, false)
                .await
                .context("creating pool member")?;

            // `create()` returns as soon as the VMM process is spawned, long
            // before the guest OS has finished booting — pausing right here
            // would freeze it mid-boot, before its guest-agent has even
            // started. Confirmed on real hardware: a member paused this
            // early comes back from `claim`'s resume still mid-boot, and
            // `exec` fails (connection reset/timeout) for as long as the
            // boot has left to run — the exact opposite of what a *warm*
            // pool is for. Wait for the agent to actually answer a ping
            // first, so a paused member is a genuinely finished, ready VM.
            if vm.request.agent.as_ref().is_some_and(|a| a.enabled) {
                if let Err(e) = wait_for_agent_ready(&vm).await {
                    let _ = self.delete(vm.id).await;
                    return Err(e)
                        .context("waiting for new pool member's guest agent to become ready");
                }
            } else if pool_boot::wait_for_boot(&vm.log_path, pool_boot::SETTLE).await
                == pool_boot::Boot::Unknown
            {
                tracing::warn!(pool = %name, vm = %vm.id, "the serial console does not show whether this pool member has booted; pausing it anyway (enable the guest agent in the template to wait for it)");
            }

            let paused = match self.pause(vm.id).await {
                Ok(paused) => paused,
                Err(e) => {
                    // The VM was created successfully but never made it into
                    // any pool's members — clean it up rather than abandon
                    // an untracked, unpaused VM outside all pool accounting
                    // (e.g. `launch` can report success even though the
                    // spawned VMM process crashes moments later for its own
                    // reasons, which then makes `pause`'s QMP connect fail).
                    let _ = self.delete(vm.id).await;
                    return Err(e).context("pausing new pool member");
                }
            };
            if !self.pools.push_member(name, paused.id).await? {
                // Pool was deleted while this member was being created.
                let _ = self.delete(paused.id).await;
                return Ok(());
            }
        }
    }
}

/// How long a pool backfill will wait for a freshly-created member's guest
/// agent to answer a ping before giving up. Generous on purpose — the
/// slowest real boot observed this session (a whole-disk-extracted
/// Firecracker rootfs hitting systemd's local-fs.target timeout) took
/// ~140s; ordinary QEMU boots are much faster, but this errs long rather
/// than abandon a legitimately-slow-but-fine boot.
const POOL_MEMBER_READY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);

/// Polls the guest agent with `Ping` until it answers or
/// `POOL_MEMBER_READY_TIMEOUT` elapses. See `backfill_pool`'s call site for
/// why this matters: pausing a pool member before its agent is reachable
/// freezes it mid-boot, which is not "ready," just "created."
async fn wait_for_agent_ready(vm: &VmRecord) -> Result<()> {
    let deadline = tokio::time::Instant::now() + POOL_MEMBER_READY_TIMEOUT;
    loop {
        if fluxvm_vsock_client::ping(vm, std::time::Duration::from_secs(5))
            .await
            .is_ok()
        {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            bail!(
                "guest agent on {} never became reachable within {POOL_MEMBER_READY_TIMEOUT:?}",
                vm.id
            );
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluxvm_core::model::NetworkSpec;

    #[test]
    fn a_fluxvm_snapshot_dir_without_metadata_is_not_listed() {
        let td = tempfile::tempdir().unwrap();
        let empty = td.path().join("empty");
        let partial = td.path().join("partial");
        let done = td.path().join("done");
        let staging = td.path().join(".tmp-x");
        for d in [&empty, &partial, &done, &staging] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(partial.join("mem"), b"half").unwrap();
        fs::write(done.join("snap"), b"{}").unwrap();
        fs::write(staging.join("snap"), b"{}").unwrap();
        let listed = |d: &std::path::Path| is_listable_snapshot_dir(BackendKind::FluxVm, d);
        assert!(!listed(&empty));
        assert!(!listed(&partial));
        assert!(!listed(&staging));
        assert!(listed(&done));
        // Other backends keep no `snap` file; they are unaffected.
        assert!(is_listable_snapshot_dir(BackendKind::Firecracker, &empty));
    }

    #[test]
    fn vz_ssh_key_injection_decision() {
        let keyed = |user: Option<&str>, keys: &[&str]| {
            let mut r = req(BackendKind::Vz, None, None);
            r.cloud_init = Some(CloudInitSpec {
                user: user.map(str::to_owned),
                ssh_authorized_keys: keys.iter().map(|k| (*k).to_owned()).collect(),
                ..Default::default()
            });
            r
        };
        let k = "ssh-ed25519 AAAA t@h";
        // Explicit root: injected, and the cloud-init copy is then redundant.
        let plan = vz_ssh_key_disk_injection_plan(
            &keyed(Some("root"), &[k, " ssh-rsa BBBB "]),
            true,
            false,
        )
        .unwrap();
        assert_eq!(plan.keys, [k, "ssh-rsa BBBB"]);
        assert!(plan.cloud_init_redundant);
        // Unset user: the keys belong to cloud-init's default account, so root's file is never written.
        assert!(vz_ssh_key_disk_injection_plan(&keyed(None, &[k]), true, false).is_err());
        // Another account's keys are never put in root's file.
        assert!(vz_ssh_key_disk_injection_plan(&keyed(Some("ubuntu"), &[k]), true, false).is_err());
        // No keys, bad keys, running VM, wrong backend, non-raw disk.
        assert!(vz_ssh_key_disk_injection_plan(&keyed(Some("root"), &[]), true, false).is_err());
        assert!(
            vz_ssh_key_disk_injection_plan(&keyed(Some("root"), &["a\nb"]), true, false).is_err()
        );
        assert!(vz_ssh_key_disk_injection_plan(&keyed(Some("root"), &[k]), true, true).is_err());
        assert!(vz_ssh_key_disk_injection_plan(&keyed(Some("root"), &[k]), false, false).is_err());
        let mut q = keyed(Some("root"), &[k]);
        q.backend = BackendKind::Qemu;
        assert!(vz_ssh_key_disk_injection_plan(&q, true, false).is_err());
        // The same disk rules as the token: OCI sandboxes, macOS guests, read-only roots, shared storage.
        let mut oci = keyed(Some("root"), &[k]);
        oci.apple = Some(serde_json::from_value(serde_json::json!({"init_config": {}})).unwrap());
        assert!(vz_ssh_key_disk_injection_plan(&oci, true, false).is_err());
        let mut mac = keyed(Some("root"), &[k]);
        mac.apple = Some(serde_json::from_value(serde_json::json!({"guest_os": "macos"})).unwrap());
        assert!(vz_ssh_key_disk_injection_plan(&mac, true, false).is_err());
        let mut shared = keyed(Some("root"), &[k]);
        shared.storage = StorageBackend::Shared;
        assert!(vz_ssh_key_disk_injection_plan(&shared, true, false).is_err());
    }

    #[test]
    fn stripping_ssh_keys_keeps_the_rest_of_cloud_init() {
        let mut r = req(BackendKind::Vz, None, None);
        r.cloud_init = Some(CloudInitSpec {
            ssh_authorized_keys: vec!["ssh-ed25519 AAAA t@h".into()],
            ..Default::default()
        });
        strip_vz_ssh_keys_from_cloud_init(&mut r);
        assert!(
            r.cloud_init.is_none(),
            "a spec that only carried the key is dropped"
        );
        r.cloud_init = Some(CloudInitSpec {
            ssh_authorized_keys: vec!["ssh-ed25519 AAAA t@h".into()],
            runcmd: vec!["true".into()],
            ..Default::default()
        });
        strip_vz_ssh_keys_from_cloud_init(&mut r);
        let ci = r.cloud_init.unwrap();
        assert!(ci.ssh_authorized_keys.is_empty() && ci.runcmd == ["true"]);
    }

    #[test]
    fn vz_token_disk_injection_decision() {
        let with_token = |mut r: CreateVmRequest| {
            r.agent = Some(fluxvm_core::model::AgentSpec {
                enabled: true,
                port: fluxvm_guest_protocol::DEFAULT_PORT,
                token: Some("t".into()),
            });
            r
        };
        let r = with_token(req(BackendKind::Vz, None, None));
        assert!(vz_token_disk_injection_eligible(&r, true, false).is_ok());
        assert!(
            vz_token_disk_injection_eligible(&r, true, true).is_err(),
            "running VM"
        );
        assert!(
            vz_token_disk_injection_eligible(&r, false, false).is_err(),
            "not raw"
        );
        let q = with_token(req(BackendKind::Qemu, None, None));
        assert!(vz_token_disk_injection_eligible(&q, true, false).is_err());
        let none = req(BackendKind::Vz, None, None);
        assert!(
            vz_token_disk_injection_eligible(&none, true, false).is_err(),
            "no token"
        );
        let mut mac = with_token(req(BackendKind::Vz, None, None));
        mac.apple = Some(serde_json::from_value(serde_json::json!({"guest_os": "macos"})).unwrap());
        assert!(vz_token_disk_injection_eligible(&mac, true, false).is_err());
        let mut oci = with_token(req(BackendKind::Vz, None, None));
        oci.apple = Some(serde_json::from_value(serde_json::json!({"init_config": {}})).unwrap());
        assert!(vz_token_disk_injection_eligible(&oci, true, false).is_err());
        let mut shared = with_token(req(BackendKind::Vz, None, None));
        shared.storage = StorageBackend::Shared;
        assert!(vz_token_disk_injection_eligible(&shared, true, false).is_err());
    }

    #[test]
    fn stripping_the_token_drops_a_cloud_init_that_only_carried_it() {
        let mut r = req(BackendKind::Vz, None, None);
        r.agent = Some(fluxvm_core::model::AgentSpec {
            enabled: true,
            port: fluxvm_guest_protocol::DEFAULT_PORT,
            token: Some("t".into()),
        });
        vz_agent_token_via_cloud_init(&mut r);
        strip_vz_agent_token_from_cloud_init(&mut r);
        assert!(r.cloud_init.is_none());
        r.cloud_init = Some(CloudInitSpec {
            runcmd: vec!["echo hi".into()],
            ..Default::default()
        });
        vz_agent_token_via_cloud_init(&mut r);
        strip_vz_agent_token_from_cloud_init(&mut r);
        let ci = r.cloud_init.unwrap();
        assert!(ci.write_files.is_empty());
        assert_eq!(ci.runcmd.len(), 1);
    }

    #[test]
    fn vz_agent_token_is_written_by_cloud_init_once() {
        let mut r = req(BackendKind::Vz, None, None);
        vz_agent_token_via_cloud_init(&mut r);
        assert!(r.cloud_init.is_none(), "no agent, nothing to write");
        r.agent = Some(fluxvm_core::model::AgentSpec {
            enabled: true,
            port: fluxvm_guest_protocol::DEFAULT_PORT,
            token: Some("t1".into()),
        });
        vz_agent_token_via_cloud_init(&mut r);
        r.agent.as_mut().unwrap().token = Some("t2".into());
        vz_agent_token_via_cloud_init(&mut r);
        let files = &r.cloud_init.unwrap().write_files;
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, fluxvm_guest_protocol::TOKEN_FILE_PATH);
        assert_eq!(files[0].content, "t2");
        assert_eq!(files[0].permissions.as_deref(), Some("0600"));
    }

    pub(crate) fn req(
        backend: BackendKind,
        kernel: Option<&str>,
        firmware: Option<&str>,
    ) -> CreateVmRequest {
        CreateVmRequest {
            egress: None,
            apple: None,
            name: "fixture".into(),
            tenant: None,
            created_by_token: None,
            backend,
            image: "/tmp/base.qcow2".into(),
            vcpus: 1,
            memory_mib: 512,
            max_vcpus: None,
            max_memory_mib: None,
            loadvm_tag: None,
            disk_size_gib: None,
            kernel: kernel.map(Into::into),
            initrd: None,
            firmware: firmware.map(Into::into),
            kernel_args: None,
            network: NetworkSpec::None,
            cloud_init: None,
            ttl_seconds: None,
            extra_args: vec![],
            shared_memory: false,
            root_disk_io: None,
            disk_hotplug_ports: None,
            agent: None,
            qga: None,
            hyperv: false,
            storage: StorageBackend::Default,
            shared_folders: vec![],
            data_disks: vec![],
            pci_hotplug: false,
            cdroms: vec![],
            numa_node: None,
            cpuset: None,
            hugepages: None,
            vfio_devices: vec![],
            numa: vec![],
            balloon: None,
            run_strategy: None,
            on_crash: None,
            power_schedule: None,
            pod_uid: None,
            secure_boot: None,
            tpm: None,
            security_profile: Default::default(),
            measurement_policy: None,
            net_mbit_limit: None,
            net_pps_limit: None,
            blk_mbit_limit: None,
            blk_ops_limit: None,
            cpu_template: None,
        }
    }

    #[test]
    fn effective_cloud_init_returns_none_without_seed_or_shares() {
        let r = req(BackendKind::Qemu, None, None);
        assert!(VmManager::effective_cloud_init(&r).is_none());
    }

    #[test]
    fn vms_on_the_shared_bridge_get_distinct_macs_and_other_modes_are_left_alone() {
        let tap = |netns: bool, mac: Option<&str>| NetworkSpec::Tap {
            tap_name: None,
            bridge: Some("vmbr0".into()),
            mac: mac.map(str::to_string),
            netns,
            extra: Vec::new(),
            direct: None,
            vnet: None,
        };
        let mac_of = |r: &CreateVmRequest| match &r.network {
            NetworkSpec::Tap { mac, .. } => mac.clone(),
            _ => None,
        };
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let mut ra = req(BackendKind::FluxVm, None, None);
        ra.network = tap(false, None);
        let mut rb = ra.clone();
        assign_bridge_mac(&mut ra, a);
        assign_bridge_mac(&mut rb, b);
        let (ma, mb) = (mac_of(&ra).unwrap(), mac_of(&rb).unwrap());
        assert_ne!(ma, mb);
        assert!(ma.starts_with("02:") && ma.len() == 17, "{ma}");
        // Idempotent for the same id, and a caller-chosen MAC is kept.
        let mut again = rb.clone();
        again.network = tap(false, None);
        assign_bridge_mac(&mut again, b);
        assert_eq!(mac_of(&again).unwrap(), mb);
        let mut chosen = req(BackendKind::FluxVm, None, None);
        chosen.network = tap(false, Some("02:11:22:33:44:55"));
        assign_bridge_mac(&mut chosen, a);
        assert_eq!(mac_of(&chosen).unwrap(), "02:11:22:33:44:55");
        // A netns tap cannot be prepared without a MAC, so every backend gets one.
        for backend in [BackendKind::FluxVm, BackendKind::CloudHypervisor] {
            let mut ns = req(backend, None, None);
            ns.network = tap(true, None);
            assign_bridge_mac(&mut ns, a);
            assert_eq!(mac_of(&ns).as_deref(), Some(ma.as_str()));
        }
        // Other backends on a shared bridge keep the hypervisor's own choice.
        let mut qemu = req(BackendKind::Qemu, None, None);
        qemu.network = tap(false, None);
        assign_bridge_mac(&mut qemu, a);
        assert!(mac_of(&qemu).is_none());
    }

    #[test]
    fn a_vz_machine_with_egress_allow_gets_the_proxy_forwarder_once() {
        let mut r: CreateVmRequest = serde_json::from_str(
            r#"{"name":"e","backend":"vz","image":"x","network":{"mode":"none"},"apple":{"egress_allow":["example.com"]}}"#,
        )
        .unwrap();
        let count = |ci: &CloudInitSpec| {
            ci.write_files
                .iter()
                .filter(|f| f.path == "/usr/local/sbin/fluxvm-egress")
                .count()
        };
        r.cloud_init = Some(CloudInitSpec {
            runcmd: vec!["curl https://example.com".into()],
            ..CloudInitSpec::default()
        });
        let ci = VmManager::effective_cloud_init(&r).unwrap();
        assert_eq!(count(&ci), 1);
        assert!(ci.runcmd[0].contains("fluxvm-egress.service"));
        // A sandbox has already added it.
        r.cloud_init = Some(ci);
        assert_eq!(count(&VmManager::effective_cloud_init(&r).unwrap()), 1);
    }

    #[test]
    fn effective_cloud_init_synthesizes_mount_commands_with_no_prior_cloud_init() {
        let mut r = req(BackendKind::Qemu, None, None);
        r.shared_folders = vec![fluxvm_core::model::SharedFolder {
            host_path: "/srv/data".into(),
            guest_path: "/mnt/data".into(),
            read_only: false,
        }];
        let ci = VmManager::effective_cloud_init(&r).unwrap();
        let joined = ci.runcmd.join("\n");
        assert!(joined.contains("mkdir -p /mnt/data"));
        assert!(joined.contains("fs0 /mnt/data virtiofs defaults 0 0"));
        assert!(joined.contains("mount /mnt/data"));
    }

    #[test]
    fn effective_cloud_init_appends_to_an_existing_cloud_init() {
        let mut r = req(BackendKind::Qemu, None, None);
        r.cloud_init = Some(CloudInitSpec {
            runcmd: vec!["echo hi".to_string()],
            ..Default::default()
        });
        r.shared_folders = vec![fluxvm_core::model::SharedFolder {
            host_path: "/srv/data".into(),
            guest_path: "/mnt/data".into(),
            read_only: true,
        }];
        let ci = VmManager::effective_cloud_init(&r).unwrap();
        assert_eq!(ci.runcmd[0], "echo hi");
        assert!(ci.runcmd.iter().any(|c| c.contains("/mnt/data")));
        assert!(ci.runcmd.iter().any(|c| c.contains("virtiofs ro ")));
    }

    #[test]
    fn effective_cloud_init_firecracker_uses_ext4_block_mounts() {
        let mut r = req(BackendKind::Firecracker, Some("/boot/vmlinux"), None);
        r.shared_folders = vec![
            fluxvm_core::model::SharedFolder {
                host_path: "/srv/a".into(),
                guest_path: "/mnt/a".into(),
                read_only: false,
            },
            fluxvm_core::model::SharedFolder {
                host_path: "/srv/b".into(),
                guest_path: "/mnt/b".into(),
                read_only: true,
            },
        ];
        let ci = VmManager::effective_cloud_init(&r).unwrap();
        let joined = ci.runcmd.join("\n");
        assert!(joined.contains("/dev/vdc /mnt/a ext4 defaults 0 0"));
        assert!(joined.contains("/dev/vdd /mnt/b ext4 ro 0 0"));
        assert!(!joined.contains("virtiofs"));
    }

    #[test]
    fn non_auto_backend_passes_through_unchanged() {
        let cfg = Config::default();
        for backend in [
            BackendKind::Qemu,
            BackendKind::CloudHypervisor,
            BackendKind::Firecracker,
            BackendKind::FluxVm,
        ] {
            let r = req(backend, None, None);
            assert_eq!(resolve_backend(&r, &cfg), backend);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn auto_resolves_to_the_apple_backend_on_macos() {
        let r = req(BackendKind::Auto, None, None);
        assert_eq!(resolve_backend(&r, &Config::default()), BackendKind::Vz);
        // An explicit backend is never overridden.
        let q = req(BackendKind::Qemu, None, None);
        assert_eq!(resolve_backend(&q, &Config::default()), BackendKind::Qemu);
    }

    // The Linux selection order; on macOS `auto` always resolves to the Apple backend (see the test below).
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn auto_prefers_firecracker_when_request_supplies_a_kernel() {
        let cfg = Config::default();
        let r = req(BackendKind::Auto, Some("/boot/vmlinux"), None);
        assert_eq!(resolve_backend(&r, &cfg), BackendKind::Firecracker);
    }

    // The Linux selection order; on macOS `auto` always resolves to the Apple backend (see the test below).
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn auto_prefers_firecracker_when_config_has_a_default_kernel() {
        let mut cfg = Config::default();
        cfg.firecracker_kernel = Some("/boot/vmlinux".into());
        let r = req(BackendKind::Auto, None, None);
        assert_eq!(resolve_backend(&r, &cfg), BackendKind::Firecracker);
    }

    // The Linux selection order; on macOS `auto` always resolves to the Apple backend (see the test below).
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn auto_uses_opted_in_native_kvm_for_raw_linux() {
        let mut cfg = Config::default();
        cfg.fluxvm_engine = fluxvm_core::config::FluxVmEngine::Kvm;
        cfg.fluxvm_kernel = Some("/boot/vmlinux".into());
        let mut r = req(BackendKind::Auto, None, None);
        r.image = "/images/root.raw".into();
        assert_eq!(resolve_backend(&r, &cfg), BackendKind::FluxVm);
        r.image = "/images/root.qcow2".into();
        assert_ne!(resolve_backend(&r, &cfg), BackendKind::FluxVm);
    }

    #[test]
    fn native_kvm_rejects_ignored_features_before_provisioning() {
        let mut cfg = Config::default();
        cfg.fluxvm_engine = fluxvm_core::config::FluxVmEngine::Kvm;
        let mut r = req(BackendKind::FluxVm, Some("/boot/vmlinux"), None);
        assert!(validate_native_kvm_profile(&r, &cfg).is_ok());
        r.firmware = Some("/boot/OVMF.fd".into());
        assert!(validate_native_kvm_profile(&r, &cfg).is_err());
        r.firmware = None;
        r.storage = StorageBackend::Nbd;
        assert!(validate_native_kvm_profile(&r, &cfg).is_err());
    }

    #[test]
    fn secure_boot_and_tpm_are_allowed_on_qemu() {
        let mut r = req(
            BackendKind::Qemu,
            None,
            Some("/usr/share/OVMF/OVMF_CODE.fd"),
        );
        r.secure_boot = Some(true);
        r.tpm = Some(true);
        assert!(secure_boot_or_tpm_backend_error(&r).is_none());
    }

    #[test]
    fn tpm_alone_is_allowed_on_cloud_hypervisor() {
        let mut r = req(BackendKind::CloudHypervisor, None, None);
        r.tpm = Some(true);
        assert!(secure_boot_or_tpm_backend_error(&r).is_none());
    }

    #[test]
    fn secure_boot_is_allowed_on_vz_but_tpm_is_not() {
        let mut r = req(BackendKind::Vz, None, None);
        r.secure_boot = Some(true);
        assert!(secure_boot_or_tpm_backend_error(&r).is_none());
        r.tpm = Some(true);
        assert!(secure_boot_or_tpm_backend_error(&r).is_some());
    }

    #[test]
    fn secure_boot_is_rejected_on_every_non_qemu_backend() {
        for backend in [
            BackendKind::CloudHypervisor,
            BackendKind::Firecracker,
            BackendKind::FluxVm,
        ] {
            let mut r = req(backend, None, None);
            r.secure_boot = Some(true);
            assert!(
                secure_boot_or_tpm_backend_error(&r).is_some(),
                "expected secure_boot to be rejected on {backend:?}"
            );
        }
    }

    #[test]
    fn secure_boot_on_cloud_hypervisor_is_rejected_even_when_tpm_is_also_set() {
        // secure_boot must be evaluated independently of tpm -- a request
        // asking for both on Cloud Hypervisor should still fail on the
        // secure_boot half, not be waved through because tpm alone is valid there.
        let mut r = req(BackendKind::CloudHypervisor, None, None);
        r.secure_boot = Some(true);
        r.tpm = Some(true);
        assert!(secure_boot_or_tpm_backend_error(&r).is_some());
    }

    #[test]
    fn tpm_is_rejected_on_firecracker_and_fluxvm() {
        for backend in [BackendKind::Firecracker, BackendKind::FluxVm] {
            let mut r = req(backend, None, None);
            r.tpm = Some(true);
            assert!(
                secure_boot_or_tpm_backend_error(&r).is_some(),
                "expected tpm to be rejected on {backend:?}"
            );
        }
    }

    #[test]
    fn neither_secure_boot_nor_tpm_set_is_never_rejected_on_any_backend() {
        for backend in [
            BackendKind::Qemu,
            BackendKind::CloudHypervisor,
            BackendKind::Firecracker,
            BackendKind::FluxVm,
        ] {
            let r = req(backend, None, None);
            assert!(secure_boot_or_tpm_backend_error(&r).is_none());
        }
    }

    #[test]
    fn snapshot_is_allowed_on_all_vmm_backends() {
        for backend in [
            BackendKind::Qemu,
            BackendKind::CloudHypervisor,
            BackendKind::Firecracker,
            BackendKind::FluxVm,
        ] {
            assert!(
                snapshot_backend_error(backend).is_none(),
                "expected snapshot to be allowed on {backend:?}"
            );
        }
    }

    #[test]
    fn cpu_template_accepted_on_firecracker() {
        let cfg = Config::default();
        let mut r = req(BackendKind::Firecracker, Some("/boot/vmlinux"), None);
        r.cpu_template = Some("T2".into());
        assert!(validate_cpu_template(&r, &cfg).is_ok());
    }

    #[test]
    fn cpu_template_rejected_on_qemu_and_ch() {
        let cfg = Config::default();
        for backend in [BackendKind::Qemu, BackendKind::CloudHypervisor] {
            let mut r = req(backend, None, None);
            r.cpu_template = Some("T2".into());
            assert!(
                validate_cpu_template(&r, &cfg).is_err(),
                "expected cpu_template rejected on {backend:?}"
            );
        }
    }

    #[test]
    fn cpu_template_rejected_on_fluxvm_kvm_engine() {
        let mut cfg = Config::default();
        cfg.fluxvm_engine = fluxvm_core::config::FluxVmEngine::Kvm;
        let mut r = req(BackendKind::FluxVm, Some("/boot/vmlinux"), None);
        r.cpu_template = Some("T2".into());
        assert!(validate_cpu_template(&r, &cfg).is_err());
    }

    // The Linux selection order; on macOS `auto` always resolves to the Apple backend (see the test below).
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn auto_falls_back_to_cloud_hypervisor_when_only_firmware_is_available() {
        let cfg = Config::default();
        let r = req(BackendKind::Auto, None, Some("/usr/share/hypervisor-fw"));
        assert_eq!(resolve_backend(&r, &cfg), BackendKind::CloudHypervisor);
    }

    // The Linux selection order; on macOS `auto` always resolves to the Apple backend (see the test below).
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn auto_falls_back_to_cloud_hypervisor_when_config_has_default_firmware() {
        let mut cfg = Config::default();
        cfg.cloud_hypervisor_firmware = Some("/usr/share/hypervisor-fw".into());
        let r = req(BackendKind::Auto, None, None);
        assert_eq!(resolve_backend(&r, &cfg), BackendKind::CloudHypervisor);
    }

    // The Linux selection order; on macOS `auto` always resolves to the Apple backend (see the test below).
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn auto_falls_back_to_qemu_with_nothing_configured() {
        let cfg = Config::default();
        let r = req(BackendKind::Auto, None, None);
        assert_eq!(resolve_backend(&r, &cfg), BackendKind::Qemu);
    }

    #[test]
    fn backend_rejects_unresolved_auto() {
        assert!(backend(BackendKind::Auto).is_err());
    }

    fn req_with(
        vcpus: u8,
        memory_mib: u64,
        disk_size_gib: Option<u64>,
        ttl_seconds: Option<u64>,
        backend: BackendKind,
        image: &str,
    ) -> CreateVmRequest {
        let mut r = req(backend, None, None);
        r.vcpus = vcpus;
        r.memory_mib = memory_mib;
        r.disk_size_gib = disk_size_gib;
        r.ttl_seconds = ttl_seconds;
        r.image = image.into();
        r
    }

    #[test]
    fn netns_extra_nics_need_qemu() {
        let mut r = req_with(1, 512, None, None, BackendKind::Qemu, "/x.qcow2");
        r.network = NetworkSpec::Tap {
            tap_name: None,
            bridge: None,
            mac: None,
            netns: true,
            direct: None,
            vnet: None,
            extra: vec![fluxvm_core::model::ExtraNic {
                bridge: "br0".into(),
                mac: None,
                tap_name: None,
                direct: None,
            }],
        };
        r.backend = BackendKind::Qemu;
        assert!(validate_netns_extras(&r).is_ok());
        r.backend = BackendKind::Firecracker;
        assert!(validate_netns_extras(&r).is_err());
        r.backend = BackendKind::CloudHypervisor;
        assert!(validate_netns_extras(&r).is_err());
    }

    #[test]
    fn qga_is_refused_at_create_on_backends_without_a_guest_agent() {
        let mut r = req(BackendKind::FluxVm, None, None);
        r.qga = Some(fluxvm_core::model::QgaSpec { enabled: true });
        let msg = validate_backend_support(&r).unwrap_err().to_string();
        assert!(msg.contains("qga.enabled is not supported"), "{msg}");
        assert!(
            msg.contains("fluxctl exec") && msg.contains("freeze"),
            "{msg}"
        );
        r.backend = BackendKind::Firecracker;
        assert!(validate_backend_support(&r).is_err());
        r.backend = BackendKind::Qemu;
        assert!(validate_backend_support(&r).is_ok());
        r.backend = BackendKind::CloudHypervisor;
        assert!(validate_backend_support(&r).is_ok());
    }

    #[test]
    fn user_network_is_refused_at_create_on_flux_vm_and_firecracker() {
        for b in [BackendKind::FluxVm, BackendKind::Firecracker] {
            let mut r = req(b, None, None);
            r.network = NetworkSpec::User { forwards: vec![] };
            let msg = validate_backend_support(&r).unwrap_err().to_string();
            assert!(msg.contains("network.mode=none or tap"), "{msg}");
            r.network = NetworkSpec::None;
            assert!(validate_backend_support(&r).is_ok());
        }
        let mut q = req(BackendKind::Qemu, None, None);
        q.network = NetworkSpec::User { forwards: vec![] };
        assert!(validate_backend_support(&q).is_ok());
    }

    #[test]
    fn missing_guest_agent_hint_names_the_alternative() {
        assert!(no_guest_agent_hint(BackendKind::FluxVm).contains("fluxctl exec"));
        assert!(!no_guest_agent_hint(BackendKind::Vz).contains("fluxctl exec"));
    }

    #[test]
    fn empty_policy_allows_anything() {
        let cfg = Config::default();
        let r = req_with(
            64,
            1_000_000,
            Some(9999),
            None,
            BackendKind::Qemu,
            "/anywhere/x.qcow2",
        );
        assert!(validate_policy(&r, &cfg).is_ok());
    }

    #[test]
    fn policy_rejects_over_vcpu_limit() {
        let mut cfg = Config::default();
        cfg.policy.max_vcpus = Some(4);
        let r = req_with(8, 512, None, None, BackendKind::Qemu, "/x.qcow2");
        assert!(validate_policy(&r, &cfg).is_err());
    }

    #[test]
    fn policy_rejects_over_memory_limit() {
        let mut cfg = Config::default();
        cfg.policy.max_memory_mib = Some(2048);
        let r = req_with(1, 4096, None, None, BackendKind::Qemu, "/x.qcow2");
        assert!(validate_policy(&r, &cfg).is_err());
    }

    #[test]
    fn policy_rejects_over_disk_limit_but_allows_unset_disk() {
        let mut cfg = Config::default();
        cfg.policy.max_disk_gib = Some(50);
        let over = req_with(1, 512, Some(100), None, BackendKind::Qemu, "/x.qcow2");
        assert!(validate_policy(&over, &cfg).is_err());
        let unset = req_with(1, 512, None, None, BackendKind::Qemu, "/x.qcow2");
        assert!(validate_policy(&unset, &cfg).is_ok());
    }

    #[test]
    fn policy_with_ttl_cap_rejects_both_unbounded_and_over_cap() {
        let mut cfg = Config::default();
        cfg.policy.max_ttl_seconds = Some(3600);
        let unbounded = req_with(1, 512, None, None, BackendKind::Qemu, "/x.qcow2");
        assert!(validate_policy(&unbounded, &cfg).is_err());
        let too_long = req_with(1, 512, None, Some(7200), BackendKind::Qemu, "/x.qcow2");
        assert!(validate_policy(&too_long, &cfg).is_err());
        let ok = req_with(1, 512, None, Some(1800), BackendKind::Qemu, "/x.qcow2");
        assert!(validate_policy(&ok, &cfg).is_ok());
    }

    #[test]
    fn require_catalog_names_rejects_an_unsigned_resolution() {
        let err = fluxvm_core::policy::require_signed_catalog(true, true, None).unwrap_err();
        assert!(err.to_string().contains("require_catalog_names"));
        assert!(fluxvm_core::policy::require_signed_catalog(false, false, None).is_ok());
        assert!(fluxvm_core::policy::require_signed_catalog(true, true, Some("build")).is_ok());
    }

    #[test]
    fn policy_restricts_allowed_backends() {
        let mut cfg = Config::default();
        cfg.policy.allowed_backends = Some(vec![BackendKind::Firecracker]);
        let qemu = req_with(1, 512, None, None, BackendKind::Qemu, "/x.qcow2");
        assert!(validate_policy(&qemu, &cfg).is_err());
        let fc = req_with(1, 512, None, None, BackendKind::Firecracker, "/x.qcow2");
        assert!(validate_policy(&fc, &cfg).is_ok());
    }

    #[test]
    fn policy_restricts_allowed_image_dirs() {
        let mut cfg = Config::default();
        cfg.policy.allowed_image_dirs = Some(vec!["/var/lib/fluxvm/images".into()]);
        let outside = req_with(1, 512, None, None, BackendKind::Qemu, "/tmp/evil.qcow2");
        assert!(validate_policy(&outside, &cfg).is_err());
        let inside = req_with(
            1,
            512,
            None,
            None,
            BackendKind::Qemu,
            "/var/lib/fluxvm/images/base.qcow2",
        );
        assert!(validate_policy(&inside, &cfg).is_ok());
    }

    #[test]
    fn policy_restricts_vz_extra_disks_like_images() {
        use fluxvm_core::model::{AppleDisk, AppleDiskKind};
        let mut cfg = Config::default();
        cfg.state_dir = "/var/lib/fluxvm".into();
        cfg.policy.allowed_image_dirs = Some(vec!["/var/lib/fluxvm/images".into()]);
        let with_disk = |path: &str, kind: AppleDiskKind| {
            let mut r = req_with(
                1,
                512,
                None,
                None,
                BackendKind::Vz,
                "/var/lib/fluxvm/images/base.raw",
            );
            r.apple.get_or_insert_with(Default::default).extra_disks = vec![AppleDisk {
                path: path.into(),
                kind,
                ..Default::default()
            }];
            r
        };
        for ok in [
            ("/var/lib/fluxvm/images/data.raw", AppleDiskKind::Image),
            ("/var/lib/fluxvm/volumes/vol-1.raw", AppleDiskKind::Image),
            ("/dev/disk4", AppleDiskKind::Block),
        ] {
            assert!(
                validate_policy(&with_disk(ok.0, ok.1), &cfg).is_ok(),
                "{ok:?}"
            );
        }
        for bad in [
            ("/etc/master.passwd", AppleDiskKind::Image),
            (
                "/var/lib/fluxvm/images/../../../etc/hosts",
                AppleDiskKind::Image,
            ),
            ("/Users/someone/disk.raw", AppleDiskKind::Overlay),
            ("/etc/hosts", AppleDiskKind::Block),
        ] {
            assert!(
                validate_policy(&with_disk(bad.0, bad.1), &cfg).is_err(),
                "{bad:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_record_whose_vmm_is_gone_is_shown_stopped() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let dead = child.id();
        child.wait().unwrap();
        for status in [VmStatus::Running, VmStatus::Paused] {
            let mut vm = tenant_vm("t", 1, 128);
            vm.status = status;
            vm.pid = Some(dead);
            super::show_exited(&mut vm);
            assert_eq!((vm.status, vm.pid), (VmStatus::Stopped, None));
        }
        for pid in [Some(std::process::id()), None] {
            let mut vm = tenant_vm("t", 1, 128);
            vm.status = VmStatus::Running;
            vm.pid = pid;
            super::show_exited(&mut vm);
            assert_eq!((vm.status, vm.pid), (VmStatus::Running, pid));
        }
    }

    fn tenant_vm(tenant: &str, vcpus: u8, memory_mib: u64) -> VmRecord {
        let mut request = req(BackendKind::Qemu, None, None);
        request.tenant = Some(tenant.to_string());
        request.vcpus = vcpus;
        request.memory_mib = memory_mib;
        VmRecord {
            id: Uuid::new_v4(),
            name: request.name.clone(),
            backend: request.backend,
            status: VmStatus::Running,
            pid: None,
            created_at: Utc::now(),
            expires_at: None,
            workspace: "/tmp/does-not-matter".into(),
            disk: "/tmp/does-not-matter/root.qcow2".into(),
            seed_disk: None,
            tap_name: None,
            control_socket: None,
            log_path: "/tmp/does-not-matter/console.log".into(),
            error: None,
            request,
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
            requested_security_profile: Default::default(),
            achieved_security_profile: Default::default(),
            security_evidence: None,
            labels: Default::default(),
            hibernation: None,
        }
    }

    #[test]
    fn tenant_policy_is_a_noop_without_a_matching_tenants_entry() {
        let cfg = Config::default();
        let mut r = req(BackendKind::Qemu, None, None);
        r.tenant = Some("acme".into());
        assert!(validate_tenant_policy(&r, &cfg, &[]).is_ok());
    }

    #[test]
    fn tenant_policy_is_a_noop_when_request_has_no_tenant() {
        let mut cfg = Config::default();
        cfg.policy.tenants.push(fluxvm_core::config::TenantPolicy {
            tenant: "acme".into(),
            max_vcpus_total: Some(1),
            max_memory_mib_total: None,
            max_vms_total: None,
        });
        let r = req(BackendKind::Qemu, None, None);
        assert!(validate_tenant_policy(&r, &cfg, &[]).is_ok());
    }

    #[test]
    fn tenant_policy_rejects_over_aggregate_vcpu_cap() {
        let mut cfg = Config::default();
        cfg.policy.tenants.push(fluxvm_core::config::TenantPolicy {
            tenant: "acme".into(),
            max_vcpus_total: Some(4),
            max_memory_mib_total: None,
            max_vms_total: None,
        });
        let existing = vec![tenant_vm("acme", 3, 512)];
        let mut r = req(BackendKind::Qemu, None, None);
        r.tenant = Some("acme".into());
        r.vcpus = 2; // 3 already used + 2 requested > 4
        assert!(validate_tenant_policy(&r, &cfg, &existing).is_err());
        r.vcpus = 1; // 3 + 1 == 4, exactly at the cap, still allowed
        assert!(validate_tenant_policy(&r, &cfg, &existing).is_ok());
    }

    #[test]
    fn tenant_policy_rejects_over_aggregate_memory_cap() {
        let mut cfg = Config::default();
        cfg.policy.tenants.push(fluxvm_core::config::TenantPolicy {
            tenant: "acme".into(),
            max_vcpus_total: None,
            max_memory_mib_total: Some(4096),
            max_vms_total: None,
        });
        let existing = vec![tenant_vm("acme", 1, 3072)];
        let mut r = req(BackendKind::Qemu, None, None);
        r.tenant = Some("acme".into());
        r.memory_mib = 2048; // 3072 + 2048 > 4096
        assert!(validate_tenant_policy(&r, &cfg, &existing).is_err());
    }

    #[test]
    fn tenant_policy_rejects_over_aggregate_vm_count_cap() {
        let mut cfg = Config::default();
        cfg.policy.tenants.push(fluxvm_core::config::TenantPolicy {
            tenant: "acme".into(),
            max_vcpus_total: None,
            max_memory_mib_total: None,
            max_vms_total: Some(2),
        });
        let existing = vec![tenant_vm("acme", 1, 512), tenant_vm("acme", 1, 512)];
        let mut r = req(BackendKind::Qemu, None, None);
        r.tenant = Some("acme".into());
        assert!(validate_tenant_policy(&r, &cfg, &existing).is_err());
    }

    #[test]
    fn tenant_policy_ignores_other_tenants_usage() {
        let mut cfg = Config::default();
        cfg.policy.tenants.push(fluxvm_core::config::TenantPolicy {
            tenant: "acme".into(),
            max_vcpus_total: Some(2),
            max_memory_mib_total: None,
            max_vms_total: None,
        });
        // A caller of validate_tenant_policy is responsible for
        // pre-filtering `existing_for_tenant` to the request's own tenant
        // (VmManager::create does this via Store::list().filter(...)) --
        // this test documents that the function itself does not
        // re-filter, by only ever passing already-tenant-scoped records,
        // matching real call-site behavior.
        let other_tenant_only: Vec<VmRecord> = vec![];
        let mut r = req(BackendKind::Qemu, None, None);
        r.tenant = Some("acme".into());
        r.vcpus = 2;
        assert!(validate_tenant_policy(&r, &cfg, &other_tenant_only).is_ok());
    }

    #[tokio::test]
    async fn a_state_dir_too_long_for_unix_sockets_is_refused_before_anything_is_made() {
        let dir = std::env::temp_dir().join(format!("fluxvm-long-{}", Uuid::new_v4()));
        let cfg = Config {
            state_dir: dir.join("s".repeat(90)),
            run_dir: dir.join("run"),
            ..Config::default()
        };
        let manager = VmManager::new(cfg.clone()).unwrap();
        let mut r = req(BackendKind::Qemu, None, None);
        r.image = dir.join("base.img");
        std::fs::write(&r.image, "").unwrap();
        let err = format!("{:#}", manager.create(r).await.unwrap_err());
        assert!(err.contains("state_dir is too long"), "{err}");
        assert!(manager.list().await.is_empty());
        let instances = cfg.state_dir.join("instances");
        assert_eq!(std::fs::read_dir(instances).map_or(0, |d| d.count()), 0);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn a_bare_image_name_is_never_opened_as_a_file() {
        let dir = std::env::temp_dir().join(format!("fluxvm-bare-{}", Uuid::new_v4()));
        let manager = VmManager::new(Config {
            state_dir: dir.join("state"),
            run_dir: dir.join("run"),
            ..Config::default()
        })
        .unwrap();
        // Tests run in the crate directory, so this names an existing file.
        assert!(std::path::Path::new("Cargo.toml").exists());
        for name in ["Cargo.toml", "no-such-image"] {
            let mut r = req(BackendKind::Qemu, None, None);
            r.image = name.into();
            let err = format!("{:#}", manager.create(r).await.unwrap_err());
            assert!(err.contains("not a catalog entry"), "{err}");
        }
        assert!(manager.list().await.is_empty());
        for path in [
            "./Cargo.toml",
            "/images/root.qcow2",
            "images/root.qcow2",
            "",
        ] {
            assert!(
                refuse_unresolved_image_name(path.as_ref()).is_ok(),
                "{path}"
            );
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    mod resize_pool_tests {
        use super::*;
        use std::path::PathBuf;

        #[tokio::test]
        async fn a_live_vm_is_not_started_again_from_a_snapshot_or_otherwise() {
            let manager = manager();
            let mut running = paused_member("running");
            running.status = VmStatus::Running;
            let id = running.id;
            manager.store.insert(running).await.unwrap();
            let err = manager.start_from_snapshot(id, "t").await.unwrap_err();
            assert!(
                format!("{err:#}").contains("is running; stop it"),
                "{err:#}"
            );

            // A stand-in VMM that names the VM on its command line, as every backend does.
            let mut paused = paused_member("paused");
            let id = paused.id;
            let mut vmm = std::process::Command::new("sh")
                .args(["-c", "while :; do sleep 1; done", &id.to_string()])
                .spawn()
                .unwrap();
            paused.pid = Some(vmm.id());
            manager.store.insert(paused).await.unwrap();
            let from_snapshot = manager.start_from_snapshot(id, "t").await;
            let plain = manager.start(id).await;
            let after = manager.get(id).await.unwrap();
            vmm.kill().unwrap();
            vmm.wait().unwrap();
            let err = format!("{:#}", from_snapshot.unwrap_err());
            assert!(err.contains("is paused; stop it"), "{err}");
            let err = format!("{:#}", plain.unwrap_err());
            assert!(err.contains("is paused; resume it"), "{err}");
            assert_eq!(
                (after.status, after.pid),
                (VmStatus::Paused, Some(vmm.id()))
            );
        }

        fn manager() -> Arc<VmManager> {
            // fluxvm-scheduler has no `tempfile` dev-dependency (unlike
            // fluxvm-storage/fluxvm-api), so a plain unique directory under
            // the OS temp dir stands in for it here rather than adding one
            // just for this test module. Never cleaned up, same as the
            // Box::leak'd tempdirs elsewhere in this workspace's own test
            // helpers -- a short-lived `cargo test` process leaks either way.
            let dir =
                std::env::temp_dir().join(format!("fluxvm-resize-pool-test-{}", Uuid::new_v4()));
            let cfg = Config {
                state_dir: dir.join("state"),
                run_dir: dir.join("run"),
                ..Config::default()
            };
            VmManager::new(cfg).unwrap()
        }

        /// A minimal, fully-populated `VmRecord` a shrink's `delete()` call
        /// can actually delete cleanly: `pid: None` so `delete()` never
        /// tries to stop a "running" process that doesn't exist.
        fn paused_member(name: &str) -> VmRecord {
            VmRecord {
                id: Uuid::new_v4(),
                name: name.to_string(),
                backend: BackendKind::Qemu,
                status: VmStatus::Paused,
                pid: None,
                created_at: Utc::now(),
                expires_at: None,
                workspace: PathBuf::from("/tmp/does-not-matter"),
                disk: PathBuf::from("/tmp/does-not-matter/root.qcow2"),
                seed_disk: None,
                tap_name: None,
                control_socket: None,
                log_path: PathBuf::from("/tmp/does-not-matter/console.log"),
                error: None,
                request: req(BackendKind::Qemu, None, None),
                guest_cid: None,
                jail_path: None,
                vsock_socket: None,
                qga_socket: None,
                cgroup_path: None,
                netns: None,
                lvm_lv: None,
                nbd_pid: None,
                virtiofsd_pids: vec![],
                swtpm_pid: None,
                dhcp_leasefile: None,
                guest_ip: None,
                requested_security_profile: Default::default(),
                achieved_security_profile: Default::default(),
                security_evidence: None,
                labels: Default::default(),
                hibernation: None,
            }
        }

        fn pool_with_members(name: &str, size: usize, members: Vec<Uuid>) -> PoolRecord {
            PoolRecord {
                name: name.to_string(),
                size,
                template: req(BackendKind::Qemu, None, None),
                members,
                claimed_total: 0,
            }
        }

        #[tokio::test]
        async fn resize_pool_rejects_zero_size() {
            let m = manager();
            m.pools
                .insert(pool_with_members("p", 2, vec![]))
                .await
                .unwrap();
            assert!(m.resize_pool("p", 0).await.is_err());
            // Rejected before touching the store at all.
            assert_eq!(m.pools.get("p").await.unwrap().size, 2);
        }

        #[tokio::test]
        async fn resize_pool_errors_on_unknown_pool() {
            let m = manager();
            assert!(m.resize_pool("does-not-exist", 3).await.is_err());
        }

        #[tokio::test]
        async fn resize_pool_growing_updates_target_size_immediately() {
            let m = manager();
            m.pools
                .insert(pool_with_members("p", 1, vec![]))
                .await
                .unwrap();
            let updated = m.resize_pool("p", 4).await.unwrap();
            assert_eq!(updated.size, 4);
            // Growing must never delete or reorder whatever members already
            // existed -- there were none here, but the field itself must
            // still be left alone (checked properly by the shrink test
            // below, which does start with real members).
            assert!(updated.members.is_empty());
        }

        #[tokio::test]
        async fn resize_pool_shrinking_deletes_exactly_the_excess_members() {
            let m = manager();
            let keep = paused_member("keep");
            let drop1 = paused_member("drop1");
            let drop2 = paused_member("drop2");
            for vm in [&keep, &drop1, &drop2] {
                m.store.insert(vm.clone()).await.unwrap();
            }
            // pop_member() pops from the end, so "keep" (pushed first) is
            // the one still standing once the other two are trimmed.
            m.pools
                .insert(pool_with_members("p", 3, vec![keep.id, drop1.id, drop2.id]))
                .await
                .unwrap();

            let updated = m.resize_pool("p", 1).await.unwrap();
            assert_eq!(updated.size, 1);
            assert_eq!(updated.members, vec![keep.id]);
            assert!(
                m.store.get(keep.id).await.is_some(),
                "kept member must survive"
            );
            assert!(
                m.store.get(drop1.id).await.is_none(),
                "excess member must be deleted"
            );
            assert!(
                m.store.get(drop2.id).await.is_none(),
                "excess member must be deleted"
            );
        }

        #[tokio::test]
        async fn resize_pool_shrinking_below_actual_membership_stops_at_zero_members() {
            // Asking for a smaller size than there are ready members to pop
            // (e.g. a backfill hadn't caught up yet) must not error or
            // underflow -- it just removes whatever is actually there.
            let m = manager();
            let only = paused_member("only");
            m.store.insert(only.clone()).await.unwrap();
            m.pools
                .insert(pool_with_members("p", 1, vec![only.id]))
                .await
                .unwrap();

            let updated = m.resize_pool("p", 1).await.unwrap();
            assert_eq!(updated.size, 1);
            assert_eq!(
                updated.members,
                vec![only.id],
                "no-op resize to the same size must not touch members"
            );

            let updated = m.resize_pool("p", 5).await.unwrap();
            assert_eq!(updated.size, 5);
            assert_eq!(
                updated.members,
                vec![only.id],
                "growing must leave existing members untouched (backfill tops up separately)"
            );
        }
    }
}

/// A clone of a flux-vm VM on the in-tree KVM engine: its raw disk must stay raw, because that engine takes only a base
/// named `.raw` or `.ext4`.
#[cfg(all(test, target_os = "linux"))]
mod clone_raw_disk_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn a_flux_vm_clone_gets_a_raw_base() {
        let id = Uuid::new_v4();
        let dir = std::env::temp_dir().join(format!("clraw-{}", &id.simple().to_string()[..8]));
        let workspace = dir.join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("root.raw"), vec![0u8; 4096]).unwrap();
        let kernel = dir.join("vmlinux");
        std::fs::write(&kernel, "kernel").unwrap();
        // A `qemu-img` that logs its arguments and writes the last one (the output); it fails for anything else.
        let img = dir.join("qemu-img");
        let log = dir.join("qemu-img.log");
        std::fs::write(
            &img,
            format!(
                "#!/bin/sh\necho \"$@\" >> {}\nfor a; do o=$a; done\nhead -c 4096 /dev/zero > \"$o\"\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&img, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cfg = Config {
            state_dir: dir.join("state"),
            run_dir: dir.join("run"),
            qemu_img_binary: img.display().to_string(),
            fluxvm_engine: fluxvm_core::config::FluxVmEngine::Kvm,
            fluxvm_kernel: Some(kernel),
            ..Config::default()
        };
        let manager = Arc::new(VmManager::new(cfg).unwrap());
        let record: VmRecord = serde_json::from_value(serde_json::json!({
            "id": id,
            "name": "src",
            "backend": "flux-vm",
            "status": "stopped",
            "pid": null,
            "created_at": Utc::now(),
            "expires_at": null,
            "workspace": workspace,
            "disk": workspace.join("root.raw"),
            "seed_disk": null,
            "tap_name": null,
            "control_socket": null,
            "log_path": workspace.join("vm.log"),
            "error": null,
            "request": {
                "name": "src",
                "backend": "flux-vm",
                "image": "/nonexistent",
                "vcpus": 1,
                "memory_mib": 128,
                "network": {"mode": "none"},
            },
        }))
        .unwrap();
        manager.store.insert(record).await.unwrap();

        // The launch itself cannot succeed here (there is no hypervisor); what matters is that the base was accepted.
        let result = manager.clone_vm(id, "copy".into(), None).await;
        if let Err(e) = &result {
            let e = format!("{e:#}");
            assert!(!e.contains("native KVM accepts only"), "{e}");
            assert!(!e.contains("provisioning VM disk"), "{e}");
        }
        let calls = std::fs::read_to_string(&log).unwrap();
        assert!(
            calls.contains("convert -f raw -O raw") && calls.contains("images/clones/copy-"),
            "{calls}"
        );
        assert!(
            calls.lines().all(|l| !l.contains("qcow2")),
            "a raw disk must not be converted to qcow2: {calls}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod fluxvm_snapshot_start_tests {
    use super::*;
    use std::path::Path;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    /// A manager whose "hypervisor" runs `script`, and a stopped flux-vm record with a snapshot tagged `t`.
    async fn setup(script: &str) -> (Arc<VmManager>, Uuid, std::path::PathBuf) {
        let id = Uuid::new_v4();
        let dir = std::env::temp_dir().join(format!("fxsnap-{}", &id.simple().to_string()[..8]));
        let workspace = dir.join("ws");
        std::fs::create_dir_all(workspace.join("snapshots/t")).unwrap();
        let snap_disk = workspace.join("snapshots/t/snap.rootfs");
        std::fs::write(&snap_disk, "snapshot").unwrap();
        std::fs::write(workspace.join("root.raw"), "current").unwrap();
        let metadata = serde_json::json!({"disk_path": snap_disk, "boot": {"rootfs": snap_disk}});
        std::fs::write(workspace.join("snapshots/t/snap"), metadata.to_string()).unwrap();
        let binary = dir.join("hypervisor");
        // Written by another process: executing a file this one still has open for writing fails with ETXTBSY.
        let wrote = std::process::Command::new("sh")
            .args([
                "-c",
                "printf '#!/bin/sh\\n%s\\n' \"$1\" > \"$2\" && chmod 755 \"$2\"",
                "sh",
            ])
            .arg(script.replace("DIR", dir.to_str().unwrap()))
            .arg(&binary)
            .status()
            .unwrap();
        assert!(wrote.success());
        let cfg = Config {
            state_dir: dir.join("state"),
            run_dir: dir.join("run"),
            fluxvm_hypervisor_binary: binary.display().to_string(),
            ..Config::default()
        };
        let manager = VmManager::new(cfg).unwrap();
        let record: VmRecord = serde_json::from_value(serde_json::json!({
            "id": id,
            "name": "snap",
            "backend": "flux-vm",
            "status": "stopped",
            "pid": null,
            "created_at": Utc::now(),
            "expires_at": null,
            "workspace": workspace,
            "disk": workspace.join("root.raw"),
            "seed_disk": null,
            "tap_name": null,
            "control_socket": null,
            "log_path": workspace.join("vm.log"),
            "error": null,
            "request": {
                "name": "snap",
                "backend": "flux-vm",
                "image": "/nonexistent",
                "vcpus": 1,
                "memory_mib": 128,
                "network": {"mode": "none"},
            },
        }))
        .unwrap();
        manager.store.insert(record).await.unwrap();
        (manager, id, dir)
    }

    fn running(pid: &str) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .is_ok_and(|s| !s.rsplit(')').next().unwrap().trim_start().starts_with('Z'))
    }

    async fn assert_failed(manager: &VmManager, id: Uuid, why: &str) {
        let vm = manager.get(id).await.unwrap();
        assert_eq!(vm.status, VmStatus::Failed);
        assert_eq!(vm.pid, None);
        assert!(
            vm.error.as_deref().unwrap_or_default().contains(why),
            "{:?}",
            vm.error
        );
    }

    #[tokio::test]
    async fn a_refused_restore_leaves_no_process() {
        let (manager, id, dir) =
            setup("sleep 60 &\necho $! > DIR/grandchild\necho $$ > DIR/pid\nexec sleep 60").await;
        serve(
            &dir,
            fluxvm_hypervisor::ApiResponse::Error {
                message: "restore refused".into(),
            },
        );

        let err = manager.start_from_snapshot(id, "t").await.unwrap_err();
        assert!(format!("{err:#}").contains("restore refused"), "{err:#}");
        for name in ["pid", "grandchild"] {
            let pid = std::fs::read_to_string(dir.join(name)).unwrap();
            assert!(!running(pid.trim()), "{name} {pid} is still running");
        }
        assert!(!Path::new(&dir.join("ws/fluxvm.sock")).exists());
        assert_failed(&manager, id, "restore refused").await;
        assert_eq!(read(&dir, "ws/root.raw"), "current");
        assert_eq!(read(&dir, "ws/disk-at-restore"), "snapshot");
        assert_no_spare_disk(&dir);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_restored_vm_runs_on_its_own_disk() {
        let (manager, id, dir) = setup("echo $$ > DIR/pid\nexec sleep 60").await;
        serve(
            &dir,
            fluxvm_hypervisor::ApiResponse::Ok {
                message: "restored".into(),
            },
        );
        let vm = manager.start_from_snapshot(id, "t").await.unwrap();
        assert_eq!(vm.status, VmStatus::Running);
        assert_eq!(read(&dir, "ws/disk-at-restore"), "snapshot");
        std::fs::write(dir.join("ws/root.raw"), "guest write").unwrap();
        assert_eq!(read(&dir, "ws/snapshots/t/snap.rootfs"), "snapshot");
        assert_no_spare_disk(&dir);
        let pid = vm.pid.unwrap();
        // SAFETY: plain kill(2) on the stand-in this test started.
        unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        let _ = std::fs::remove_dir_all(dir);
    }

    fn read(dir: &Path, file: &str) -> String {
        std::fs::read_to_string(dir.join(file)).unwrap()
    }

    /// The disk from before is removed on a thread of its own, so this waits for that.
    fn assert_no_spare_disk(dir: &Path) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let spare = std::fs::read_dir(dir.join("ws"))
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .find(|n| n.contains("before-restore") || n.contains("restore.tmp"));
            let Some(name) = spare else { return };
            assert!(std::time::Instant::now() < deadline, "{name} left behind");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// Stands in for the hypervisor's API once it is up: it answers the ping, and the restore with `restore`
    /// after noting what the VM's disk holds and which disk the metadata it was given boots from.
    fn serve(dir: &Path, restore: fluxvm_hypervisor::ApiResponse) {
        let dir = dir.to_path_buf();
        tokio::spawn(async move {
            let started = dir.join("pid");
            while std::fs::read_to_string(&started).map_or(true, |s| s.is_empty()) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            let listener = tokio::net::UnixListener::bind(dir.join("ws/fluxvm.sock")).unwrap();
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let (reader, mut write) = stream.into_split();
                let line = BufReader::new(reader)
                    .lines()
                    .next_line()
                    .await
                    .unwrap()
                    .unwrap();
                let request: serde_json::Value = serde_json::from_str(&line).unwrap();
                let reply = if request["action"] == "ping" {
                    fluxvm_hypervisor::ApiResponse::Ok {
                        message: "pong".into(),
                    }
                } else {
                    let metadata = read(Path::new(""), request["path"].as_str().unwrap());
                    let spec: serde_json::Value = serde_json::from_str(&metadata).unwrap();
                    let disk = read(Path::new(""), spec["boot"]["rootfs"].as_str().unwrap());
                    assert_eq!(
                        spec["boot"]["rootfs"],
                        serde_json::json!(dir.join("ws/root.raw"))
                    );
                    std::fs::write(dir.join("ws/disk-at-restore"), disk).unwrap();
                    restore.clone()
                };
                let mut reply = serde_json::to_vec(&reply).unwrap();
                reply.push(b'\n');
                write.write_all(&reply).await.unwrap();
            }
        });
    }

    #[tokio::test]
    async fn a_hypervisor_that_exits_is_reported_at_once() {
        let (manager, id, dir) = setup("exit 3").await;
        let began = std::time::Instant::now();
        let err = manager.start_from_snapshot(id, "t").await.unwrap_err();
        assert!(
            format!("{err:#}").contains("exited before the snapshot restore"),
            "{err:#}"
        );
        assert!(began.elapsed() < std::time::Duration::from_secs(10));
        assert_failed(&manager, id, "exited before").await;
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod qemu_snapshot_start_tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn run(program: &str, args: &[&str]) -> bool {
        std::process::Command::new(program)
            .args(args)
            .output()
            .is_ok_and(|o| o.status.success())
    }

    /// A stopped QEMU VM with a qcow2 root holding snapshot `t`, and a
    /// stand-in QEMU that writes to the disk and dies, as a failed `-loadvm`
    /// does after reverting it. `None` without the qemu tools.
    async fn setup() -> Option<(Arc<VmManager>, Uuid, PathBuf)> {
        setup_with("touch 'DIR/launched'\nqemu-io -c 'write -P 0x11 0 64k' 'DISK'\nexit 1").await
    }

    /// [`setup`] with another stand-in QEMU.
    async fn setup_with(script: &str) -> Option<(Arc<VmManager>, Uuid, PathBuf)> {
        if !run("qemu-img", &["--version"]) || !run("qemu-io", &["--version"]) {
            eprintln!("skipping: qemu-img and qemu-io are needed");
            return None;
        }
        let id = Uuid::new_v4();
        let dir = std::env::temp_dir().join(format!("fxqsnap-{}", &id.simple().to_string()[..8]));
        let workspace = dir.join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let disk = workspace.join("root.qcow2");
        let disk_str = disk.to_str().unwrap();
        assert!(run(
            "qemu-img",
            &["create", "-q", "-f", "qcow2", disk_str, "8M"]
        ));
        assert!(run("qemu-img", &["snapshot", "-c", "t", disk_str]));
        assert!(run(
            "qemu-io",
            &["-c", "write -P 0xab 0 64k", "-f", "qcow2", disk_str]
        ));
        // Named for x86: an arm64 host would otherwise want UEFI firmware for this stand-in.
        let binary = dir.join("qemu-system-x86_64");
        let script = format!("#!/bin/sh\n{script}")
            .replace("DIR", dir.to_str().unwrap())
            .replace("DISK", disk_str);
        // Written by another process, see `fluxvm_snapshot_start_tests`.
        assert!(run(
            "sh",
            &[
                "-c",
                "printf '%s\\n' \"$1\" > \"$2\" && chmod 755 \"$2\"",
                "sh",
                &script,
                binary.to_str().unwrap(),
            ]
        ));
        let manager = VmManager::new(Config {
            state_dir: dir.join("state"),
            // A QMP socket path must stay short, which macOS temp dirs are not.
            run_dir: PathBuf::from(format!("/tmp/fxq-{}", &id.simple().to_string()[..8])),
            qemu_binary: binary.display().to_string(),
            ..Config::default()
        })
        .unwrap();
        let record: VmRecord = serde_json::from_value(serde_json::json!({
            "id": id, "name": "snap", "backend": "qemu", "status": "stopped",
            "pid": null, "created_at": Utc::now(), "expires_at": null,
            "workspace": workspace, "disk": disk, "seed_disk": null,
            "tap_name": null, "control_socket": null,
            "log_path": workspace.join("vm.log"), "error": null,
            "request": {
                "name": "snap", "backend": "qemu", "image": "/nonexistent",
                "vcpus": 1, "memory_mib": 128, "network": {"mode": "none"},
            },
        }))
        .unwrap();
        manager.store.insert(record).await.unwrap();
        Some((manager, id, dir))
    }

    fn holds(disk: &Path, byte: &str) -> bool {
        let out = std::process::Command::new("qemu-io")
            .args(["-c", &format!("read -P {byte} 0 64k"), "-f", "qcow2"])
            .arg(disk)
            .output()
            .unwrap();
        out.status.success() && !String::from_utf8_lossy(&out.stdout).contains("failed")
    }

    /// A stand-in QEMU that stays up; [`Monitor`] plays its QMP socket.
    const STAYS_UP: &str = "echo $$ >> 'DIR/launched'\nexec sleep 30";

    #[derive(Clone, Copy, PartialEq)]
    enum Monitor {
        Healthy,
        /// The socket file is deleted right after the launch's readiness check.
        LosesSocket,
        /// `delvm` fails.
        CannotDelete,
    }

    /// Serves the VM's QMP socket once the stand-in QEMU has been launched and
    /// `release` fires.
    fn monitor(
        manager: &VmManager,
        id: Uuid,
        dir: &Path,
        kind: Monitor,
        release: tokio::sync::oneshot::Receiver<()>,
    ) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let socket = fluxvm_qemu::qmp_socket_path(&manager.cfg, id);
        let launched = dir.join("launched");
        tokio::spawn(async move {
            while !launched.exists() {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            release.await.unwrap();
            std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
            let listener = tokio::net::UnixListener::bind(&socket).unwrap();
            while let Ok((stream, _)) = listener.accept().await {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                if write.write_all(b"{\"QMP\":{}}\n").await.is_err() {
                    continue;
                }
                while let Ok(Some(line)) = lines.next_line().await {
                    let reply: &[u8] = match (line.contains("delvm"), kind) {
                        (true, Monitor::CannotDelete) => b"{\"return\":\"Error: busy\"}\n",
                        (true, _) => b"{\"return\":\"\"}\n",
                        _ => b"{\"return\":{}}\n",
                    };
                    if kind == Monitor::LosesSocket && line.contains("query-status") {
                        let _ = std::fs::remove_file(&socket);
                    }
                    if write.write_all(reply).await.is_err() {
                        break;
                    }
                }
            }
        });
    }

    fn released() -> tokio::sync::oneshot::Receiver<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        tx.send(()).unwrap();
        rx
    }

    fn conflict(e: &anyhow::Error) -> bool {
        matches!(
            e.downcast_ref(),
            Some(vm_restore::RestoreError::Conflict(_))
        )
    }

    async fn finish(manager: &VmManager, id: Uuid, dir: PathBuf) {
        for pid in std::fs::read_to_string(dir.join("launched"))
            .unwrap_or_default()
            .split_whitespace()
        {
            let _ = process::terminate_pid(pid.parse().unwrap()).await;
        }
        assert!(manager.get(id).await.is_ok());
        let _ = std::fs::remove_dir_all(&manager.cfg.run_dir);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn launches(dir: &Path) -> usize {
        std::fs::read_to_string(dir.join("launched"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    /// The race seen live: a plain start while a start from a snapshot is
    /// still loading, with the record saying Stopped.
    #[tokio::test]
    async fn a_start_during_a_start_from_snapshot_is_refused_and_harms_nothing() {
        let Some((manager, id, dir)) = setup_with(STAYS_UP).await else {
            return;
        };
        let (release, held) = tokio::sync::oneshot::channel();
        monitor(&manager, id, &dir, Monitor::Healthy, held);
        let restore = manager.spawn_start_from_snapshot(id, "t").unwrap();
        while launches(&dir) == 0 {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        for refused in [
            manager.start(id).await.unwrap_err(),
            manager.restart(id).await.unwrap_err(),
        ] {
            assert!(conflict(&refused), "{refused:#}");
        }
        // A stop waits for the restore instead of running through it.
        let wait = std::time::Duration::from_millis(100);
        assert!(
            tokio::time::timeout(wait, manager.stop(id)).await.is_err(),
            "stop did not wait"
        );
        release.send(()).unwrap();
        let vm = restore.wait().await.unwrap();
        assert_eq!(vm.status, VmStatus::Running);
        assert_eq!(launches(&dir), 1);
        assert!(fluxvm_qemu::qmp_socket(&vm).exists());
        assert_eq!(manager.start(id).await.unwrap().pid, vm.pid);
        let tags = manager.list_vm_snapshots(id).await.unwrap();
        assert_eq!(tags.iter().map(|s| &s.tag).collect::<Vec<_>>(), ["t"]);
        finish(&manager, id, dir).await;
    }

    #[tokio::test]
    async fn a_start_over_a_live_qemu_changes_nothing() {
        let Some((manager, id, dir)) = setup_with(STAYS_UP).await else {
            return;
        };
        let socket = fluxvm_qemu::qmp_socket_path(&manager.cfg, id);
        std::fs::create_dir_all(socket.parent().unwrap()).unwrap();
        let live = tokio::net::UnixListener::bind(&socket).unwrap();
        let err = manager.start(id).await.unwrap_err();
        assert!(conflict(&err), "{err:#}");
        let err = manager.start_from_snapshot(id, "t").await.unwrap_err();
        assert!(conflict(&err), "{err:#}");
        assert_eq!(launches(&dir), 0);
        assert!(socket.exists(), "the live QEMU's socket was removed");
        let vm = manager.get(id).await.unwrap();
        assert_eq!((vm.status, vm.error), (VmStatus::Stopped, None));
        // A socket file nobody listens on is no obstacle.
        drop(live);
        assert!(socket.exists());
        assert!(!fluxvm_qemu::socket_in_use(&socket).await);
        finish(&manager, id, dir).await;
    }

    #[tokio::test]
    async fn a_restore_that_ends_without_a_control_socket_fails_and_gives_the_disk_back() {
        let Some((manager, id, dir)) = setup_with(STAYS_UP).await else {
            return;
        };
        monitor(&manager, id, &dir, Monitor::LosesSocket, released());
        let err = manager.start_from_snapshot(id, "t").await.unwrap_err();
        assert!(
            format!("{err:#}").contains(fluxvm_qemu::QMP_SOCKET_LOST),
            "{err:#}"
        );
        let vm = manager.get(id).await.unwrap();
        assert_eq!((vm.status, vm.pid), (VmStatus::Stopped, None));
        let pid = std::fs::read_to_string(dir.join("launched")).unwrap();
        assert!(!process::process_alive(pid.trim().parse().unwrap()).await);
        assert!(holds(&vm.disk, "0xab"));
        let left = fluxvm_qemu::snapshot_list(&manager.cfg, &vm).await.unwrap();
        assert_eq!(left.iter().map(|s| &s.tag).collect::<Vec<_>>(), ["t"]);
        finish(&manager, id, dir).await;
    }

    #[tokio::test]
    async fn a_guard_that_could_not_be_dropped_is_hidden_and_dropped_later() {
        let Some((manager, id, dir)) = setup_with(STAYS_UP).await else {
            return;
        };
        monitor(&manager, id, &dir, Monitor::CannotDelete, released());
        let vm = manager.start_from_snapshot(id, "t").await.unwrap();
        let on_disk = fluxvm_qemu::snapshot_list(&manager.cfg, &vm).await.unwrap();
        assert_eq!(on_disk.len(), 2, "the guard stayed in the image");
        let listed = manager.list_vm_snapshots(id).await.unwrap();
        assert_eq!(listed.iter().map(|s| &s.tag).collect::<Vec<_>>(), ["t"]);
        // One from a restore that failed is not on the list, and stays.
        let disk = vm.disk.to_str().unwrap();
        let kept = "fluxvm-before-restore-kept";
        assert!(run("qemu-img", &["snapshot", "-c", kept, disk]));
        fluxvm_qemu::topology::drop_finished_guards(&manager.cfg, &vm).await;
        let on_disk = fluxvm_qemu::snapshot_list(&manager.cfg, &vm).await.unwrap();
        assert_eq!(
            on_disk.iter().map(|s| &s.tag).collect::<Vec<_>>(),
            ["t", kept]
        );
        assert!(!vm.workspace.join("restore-guards-to-drop").exists());
        let err = manager.create_vm_snapshot(id, kept).await.unwrap_err();
        assert!(format!("{err:#}").contains("reserved"), "{err:#}");
        finish(&manager, id, dir).await;
    }

    #[tokio::test]
    async fn a_failed_restore_gives_the_disk_back_and_leaves_the_vm_stopped() {
        let Some((manager, id, dir)) = setup().await else {
            return;
        };
        let err = manager.start_from_snapshot(id, "t").await.unwrap_err();
        assert!(
            format!("{err:#}").contains("disks are as they were before"),
            "{err:#}"
        );
        assert!(dir.join("launched").exists());
        let vm = manager.get(id).await.unwrap();
        assert_eq!(vm.status, VmStatus::Stopped);
        assert!(vm.error.is_some());
        assert!(holds(&vm.disk, "0xab"), "the disk was not put back");
        let left = fluxvm_qemu::snapshot_list(&manager.cfg, &vm).await.unwrap();
        assert_eq!(left.iter().map(|s| &s.tag).collect::<Vec<_>>(), ["t"]);
        let _ = std::fs::remove_dir_all(&manager.cfg.run_dir);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_snapshot_that_cannot_load_is_refused_before_anything_happens() {
        let Some((manager, id, dir)) = setup().await else {
            return;
        };
        let before = manager.get(id).await.unwrap();
        let err = manager.start_from_snapshot(id, "nope").await.unwrap_err();
        assert!(matches!(
            err.downcast_ref(),
            Some(vm_restore::RestoreError::NoSnapshot(_))
        ));
        // Taken with a hot-added vCPU the VM's boot cannot make room for any more.
        fluxvm_qemu::topology::save(
            &before.workspace,
            "t",
            &fluxvm_qemu::topology::Topology {
                vcpus: 2,
                memory_mib: 128,
                ..Default::default()
            },
        )
        .unwrap();
        // Refused the same way while the VM runs, so nobody stops it first.
        for status in [VmStatus::Stopped, VmStatus::Running] {
            let mut vm = manager.get(id).await.unwrap();
            vm.status = status;
            manager.store.update(vm).await.unwrap();
            let err = manager.restore_vm_snapshot(id, "t").await.unwrap_err();
            assert!(format!("{err:#}").contains("cannot be restored"), "{err:#}");
            assert_eq!(manager.get(id).await.unwrap().status, status);
        }
        assert!(!dir.join("launched").exists());
        assert!(holds(&before.disk, "0xab"));
        let _ = std::fs::remove_dir_all(&manager.cfg.run_dir);
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod nic_hotplug_tests {
    use super::{
        free_nic_slot, is_direct, live_migration, nic_hotplug_index, record_hotplugged_nic,
        vm_nic_hotplug_index,
    };
    use fluxvm_core::model::{ExtraNic, NetworkSpec, VmRecord};

    fn vm(network: serde_json::Value) -> VmRecord {
        serde_json::from_value(serde_json::json!({
            "id": "00000000-0000-0000-0000-000000000001",
            "name": "pool-member",
            "backend": "qemu",
            "status": "paused",
            "pid": 1,
            "created_at": "2026-01-01T00:00:00Z",
            "expires_at": null,
            "workspace": "/tmp/w",
            "disk": "/tmp/w/disk",
            "seed_disk": null,
            "tap_name": null,
            "control_socket": null,
            "log_path": "/tmp/w/console.log",
            "error": null,
            "request": {
                "name": "pool-member",
                "backend": "qemu",
                "image": "/img.qcow2",
                "network": network
            }
        }))
        .unwrap()
    }

    #[test]
    fn warm_pool_none_network_claims_the_first_hotplug_slot() {
        let spec = NetworkSpec::None;
        assert_eq!(nic_hotplug_index(&spec), 0);
        let mut record = vm(serde_json::json!({"mode": "none"}));
        record_hotplugged_nic(
            &mut record,
            "hn0abcdef".into(),
            "fvbhpod".into(),
            Some("02:aa:bb:cc:dd:ee".into()),
        );
        match &record.request.network {
            NetworkSpec::Tap {
                tap_name,
                bridge,
                mac,
                extra,
                netns,
                direct,
                ..
            } => {
                assert_eq!(tap_name.as_deref(), Some("hn0abcdef"));
                assert_eq!(bridge.as_deref(), Some("fvbhpod"));
                assert_eq!(mac.as_deref(), Some("02:aa:bb:cc:dd:ee"));
                assert!(extra.is_empty());
                assert!(!netns);
                assert!(direct.is_none(), "hotplugged NICs are bridged taps");
            }
            other => panic!("expected tap after first hotplug, got {other:?}"),
        }
        assert_eq!(nic_hotplug_index(&record.request.network), 1);
        assert_eq!(
            record.tap_name.as_deref(),
            Some("hn0abcdef"),
            "delete cleans the network only when the record names its primary tap"
        );
    }

    #[test]
    fn only_a_direct_tap_makes_a_dataplane_failure_fatal_regardless_of_mode() {
        let direct: NetworkSpec = serde_json::from_value(serde_json::json!({
            "mode": "tap", "direct": {"outer": "eth0"}
        }))
        .unwrap();
        let bridged: NetworkSpec = serde_json::from_value(serde_json::json!({
            "mode": "tap", "bridge": "vmbr0"
        }))
        .unwrap();
        assert!(is_direct(&direct));
        assert!(!is_direct(&bridged));
        assert!(!is_direct(&NetworkSpec::None));
        assert!(!is_direct(&NetworkSpec::User { forwards: vec![] }));
    }

    #[test]
    fn a_boot_created_primary_tap_takes_slot_zero() {
        let mut record = vm(serde_json::json!({"mode": "tap", "bridge": "br"}));
        record.tap_name = Some("eph00000000".into());
        assert_eq!(vm_nic_hotplug_index(&record), 1);
        record_hotplugged_nic(&mut record, "hn1abcdef".into(), "br".into(), None);
        let NetworkSpec::Tap {
            tap_name, extra, ..
        } = &record.request.network
        else {
            panic!("expected tap");
        };
        assert!(tap_name.is_none(), "the boot primary stays daemon-named");
        assert_eq!(extra.len(), 1);
        assert_eq!(extra[0].tap_name.as_deref(), Some("hn1abcdef"));
        assert_eq!(vm_nic_hotplug_index(&record), 2);
    }

    #[test]
    fn unplugging_the_last_extra_nic_blocks_migration_until_restart() {
        let nic = |n: u8| serde_json::json!({"bridge": "br", "mac": format!("02:00:00:00:00:0{n}"), "tap_name": format!("hn{n}abcdef")});
        let mut record = vm(serde_json::json!({
            "mode": "tap", "tap_name": "hn0abcdef", "bridge": "br",
            "extra": [nic(1), nic(2)]
        }));
        free_nic_slot(&mut record, 0);
        assert!(!record.labels.contains_key(live_migration::HOTPLUGGED_LABEL));
        free_nic_slot(&mut record, 1);
        assert!(record.labels.contains_key(live_migration::HOTPLUGGED_LABEL));
    }

    #[test]
    fn unplugged_middle_nic_keeps_its_slot_for_the_next_hotplug() {
        let nic = |n: u8| serde_json::json!({"bridge": "br", "mac": format!("02:00:00:00:00:0{n}"), "tap_name": format!("hn{n}abcdef")});
        let mut record = vm(serde_json::json!({
            "mode": "tap", "tap_name": "hn0abcdef", "bridge": "br",
            "extra": [nic(1), nic(2)]
        }));
        assert_eq!(nic_hotplug_index(&record.request.network), 3);
        free_nic_slot(&mut record, 0);
        assert_eq!(
            nic_hotplug_index(&record.request.network),
            1,
            "the freed hotplug-pcie-1 is reused"
        );
        record_hotplugged_nic(&mut record, "hn1abcdef".into(), "br2".into(), None);
        let NetworkSpec::Tap { extra, .. } = &record.request.network else {
            panic!("expected tap");
        };
        assert_eq!(extra.len(), 2);
        assert_eq!(extra[0].bridge, "br2");
        assert_eq!(extra[1].tap_name.as_deref(), Some("hn2abcdef"));

        free_nic_slot(&mut record, 1);
        free_nic_slot(&mut record, 0);
        let NetworkSpec::Tap { extra, .. } = &record.request.network else {
            panic!("expected tap");
        };
        assert!(extra.is_empty(), "trailing empty slots are dropped");
        assert_eq!(nic_hotplug_index(&record.request.network), 1);
    }

    #[test]
    fn second_hotplug_appends_a_multus_extra() {
        let mut record = vm(serde_json::json!({
            "mode": "tap",
            "tap_name": "hn0abcdef",
            "bridge": "fvbhpod",
            "mac": "02:aa:bb:cc:dd:ee",
            "netns": false
        }));
        assert_eq!(nic_hotplug_index(&record.request.network), 1);
        record_hotplugged_nic(
            &mut record,
            "hn1abcdef".into(),
            "fvbhnet1".into(),
            Some("02:11:22:33:44:55".into()),
        );
        let NetworkSpec::Tap {
            tap_name, extra, ..
        } = &record.request.network
        else {
            panic!("expected tap");
        };
        assert_eq!(tap_name.as_deref(), Some("hn0abcdef"));
        assert_eq!(
            record.tap_name.as_deref(),
            Some("hn0abcdef"),
            "a Multus extra must not replace the primary tap the record names"
        );
        assert_eq!(
            extra,
            &vec![ExtraNic {
                bridge: "fvbhnet1".into(),
                mac: Some("02:11:22:33:44:55".into()),
                tap_name: Some("hn1abcdef".into()),
                direct: None,
            }]
        );
        assert_eq!(nic_hotplug_index(&record.request.network), 2);
    }

    #[test]
    fn user_and_macvtap_do_not_consume_a_recorded_slot() {
        assert_eq!(
            nic_hotplug_index(&NetworkSpec::User { forwards: vec![] }),
            0
        );
        assert_eq!(
            nic_hotplug_index(&NetworkSpec::Macvtap {
                parent: "eth0".into(),
                macvtap_mode: None,
                mac: None,
            }),
            0
        );
    }
}

#[cfg(test)]
mod direct_hotplug_tests {
    //! Root + Linux test of the direct hotplug orchestration against a MOCK QEMU (no KVM, no
    //! cgroups, no VmManager). Skipped unless root, the tools and FLUXVM_TEST_BPF_DIR are present.
    use super::*;
    use std::io::{BufRead, BufReader as StdBufReader, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixListener as StdListener;
    use std::process::{Command, Stdio};

    type Seen = (String, serde_json::Value, Option<String>);

    fn sh(args: &[&str]) -> bool {
        Command::new(args[0])
            .args(&args[1..])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    /// The interface name behind a received tun descriptor (TUNGETIFF): proves the descriptor is
    /// the tap the daemon created, not just some file.
    fn tun_name(fd: i32) -> Option<String> {
        #[repr(C)]
        struct IfReq {
            name: [u8; 16],
            flags: i16,
            _pad: [u8; 22],
        }
        const TUNGETIFF: libc::c_ulong = 0x8004_54d2;
        let mut ifr = IfReq {
            name: [0; 16],
            flags: 0,
            _pad: [0; 22],
        };
        // SAFETY: `ifr` is a live, correctly sized ifreq and `fd` is a caller-owned descriptor.
        if unsafe { libc::ioctl(fd, TUNGETIFF, &mut ifr as *mut IfReq) } != 0 {
            return None;
        }
        let end = ifr.name.iter().position(|&b| b == 0).unwrap_or(16);
        Some(String::from_utf8_lossy(&ifr.name[..end]).into_owned())
    }

    /// Returns the line, the received descriptor's tap name, and the descriptor itself: the caller
    /// keeps it open, exactly as a real QEMU does for the life of the VM (a tap is non-persistent
    /// and disappears with its last descriptor).
    fn recv_line(sock: &std::os::unix::net::UnixStream) -> (String, Option<String>, Option<i32>) {
        let mut buf = vec![0u8; 4096];
        let mut iov = libc::iovec {
            iov_base: buf.as_mut_ptr() as *mut libc::c_void,
            iov_len: buf.len(),
        };
        // SAFETY: pure size computation.
        let space = unsafe { libc::CMSG_SPACE(4) } as usize;
        let mut control = vec![0u8; space];
        // SAFETY: an all-zero msghdr is a valid initial value.
        let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = control.as_mut_ptr() as *mut libc::c_void;
        msg.msg_controllen = space as _;
        // SAFETY: msg points at live buffers for the duration of the call.
        let n = unsafe { libc::recvmsg(sock.as_raw_fd(), &mut msg, 0) };
        if n <= 0 {
            return (String::new(), None, None);
        }
        let mut name = None;
        let mut held = None;
        // SAFETY: CMSG_* walk the control buffer recvmsg just filled.
        unsafe {
            let c = libc::CMSG_FIRSTHDR(&msg);
            if !c.is_null() && (*c).cmsg_type == libc::SCM_RIGHTS {
                let mut fd: i32 = -1;
                std::ptr::copy_nonoverlapping(libc::CMSG_DATA(c), &mut fd as *mut _ as *mut u8, 4);
                name = tun_name(fd);
                held = Some(fd);
            }
        }
        buf.truncate(n as usize);
        (String::from_utf8_lossy(&buf).trim().to_string(), name, held)
    }

    fn serve(
        listener: StdListener,
        fail_device_add: bool,
    ) -> std::thread::JoinHandle<(Vec<Seen>, Vec<i32>)> {
        std::thread::spawn(move || {
            let mut all = Vec::new();
            let mut fds = Vec::new();
            for _ in 0..if fail_device_add { 2 } else { 1 } {
                let (stream, _) = listener.accept().unwrap();
                let mut w = stream.try_clone().unwrap();
                w.write_all(b"{\"QMP\":{}}\n").unwrap();
                let mut r = StdBufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                w.write_all(b"{\"return\":{}}\n").unwrap();
                loop {
                    let (text, fd_name, fd) = recv_line(&stream);
                    fds.extend(fd);
                    if text.is_empty() {
                        break;
                    }
                    let req: serde_json::Value = serde_json::from_str(&text).unwrap();
                    let cmd = req["execute"].as_str().unwrap().to_string();
                    all.push((cmd.clone(), req["arguments"].clone(), fd_name));
                    let reply = if fail_device_add && cmd == "device_add" {
                        "{\"error\":{\"class\":\"GenericError\",\"desc\":\"no free slot\"}}\n"
                    } else {
                        "{\"return\":{}}\n"
                    };
                    w.write_all(reply.as_bytes()).unwrap();
                    if cmd == "device_add" || cmd == "netdev_del" {
                        break;
                    }
                }
            }
            (all, fds)
        })
    }

    struct Ns(String);
    impl Drop for Ns {
        fn drop(&mut self) {
            let _ = sh(&["ip", "netns", "del", &self.0]);
        }
    }

    fn warm_pool_member(workspace: &std::path::Path) -> VmRecord {
        serde_json::from_value(serde_json::json!({
            "id": Uuid::new_v4().to_string(), "name": "pool-member", "backend": "qemu",
            "status": "paused", "pid": 1, "created_at": "2026-01-01T00:00:00Z", "expires_at": null,
            "workspace": workspace, "disk": workspace.join("disk"), "seed_disk": null,
            "tap_name": null, "control_socket": null, "log_path": workspace.join("console.log"),
            "error": null,
            "request": {"name": "pool-member", "backend": "qemu", "image": "/img.qcow2", "network": {"mode": "none"}}
        }))
        .unwrap()
    }

    #[tokio::test]
    async fn direct_hotplug_wires_the_dataplane_then_hands_qemu_the_tap_descriptor() {
        // SAFETY: geteuid has no preconditions.
        let root = unsafe { libc::geteuid() } == 0;
        let bpf = std::env::var_os("FLUXVM_TEST_BPF_DIR").map(std::path::PathBuf::from);
        let (true, Some(bpf)) = (root, bpf) else {
            return eprintln!("SKIP: needs root and FLUXVM_TEST_BPF_DIR");
        };
        if !bpf.join("fluxvm_direct.bpf.o").exists()
            || !sh(&["ip", "-V"])
            || !sh(&["nsenter", "--version"])
        {
            return eprintln!("SKIP: needs built BPF objects, ip and nsenter");
        }
        let pid = std::process::id();
        let (pod, host) = (format!("fvhp{pid}-pod"), format!("fvhp{pid}-host"));
        assert!(sh(&["ip", "netns", "add", &pod]) && sh(&["ip", "netns", "add", &host]));
        let _g = (Ns(pod.clone()), Ns(host.clone()));
        assert!(sh(&[
            "ip", "-n", &host, "link", "add", "lxc0", "type", "veth", "peer", "name", "eth0",
            "netns", &pod
        ]));
        assert!(
            sh(&["ip", "-n", &pod, "link", "set", "eth0", "up"])
                && sh(&["ip", "-n", &host, "link", "set", "lxc0", "up"])
        );

        let work = std::env::temp_dir().join(format!("fluxvm-hotplug-direct-{pid}"));
        std::fs::create_dir_all(work.join("ws")).unwrap();
        let mut cfg = Config::default();
        cfg.state_dir = work.join("state");
        std::fs::create_dir_all(&cfg.state_dir).unwrap();
        cfg.sandbox.dataplane.mode = fluxvm_core::config::DataplaneMode::Ebpf;
        cfg.sandbox.dataplane.bpf_object = bpf.join("fluxvm_tc.bpf.o");
        cfg.sandbox.dataplane.required = true;
        cfg.sandbox.dataplane.default_allow = true;
        let direct = || fluxvm_core::model::DirectSpec {
            outer: "eth0".into(),
            netns_path: Some(format!("/run/netns/{pod}")),
            mode: fluxvm_core::model::DirectMode::PeerVeth,
            guest_ips: vec![],
        };

        // ── success: the mock QEMU must see getfd(with the tap) -> netdev_add -> device_add ──
        let vm = warm_pool_member(&work.join("ws"));
        let sock = fluxvm_qemu::qmp_socket(&vm);
        let server = serve(StdListener::bind(&sock).unwrap(), false);
        let prepared = plug_direct_nic(&cfg, &vm, direct(), Some("02:00:00:00:00:07".into()))
            .await
            .expect("direct hotplug");
        // `held` plays QEMU's copy of the descriptor: the tap lives while it is open.
        let (seen, held) = server.join().unwrap();
        let cmds: Vec<&str> = seen.iter().map(|s| s.0.as_str()).collect();
        assert_eq!(cmds, ["getfd", "netdev_add", "device_add"]);
        let tap = prepared.tap_name.clone().unwrap();
        assert_eq!(
            seen[0].2.as_deref(),
            Some(tap.as_str()),
            "the descriptor QEMU received IS the tap the daemon made"
        );
        assert_eq!(
            seen[1].1["fd"], seen[0].1["fdname"],
            "netdev_add must name the descriptor getfd stored"
        );
        assert_eq!(seen[2].1["mac"], "02:00:00:00:00:07");
        assert!(
            matches!(
                &prepared.spec,
                NetworkSpec::Tap {
                    direct: Some(_),
                    bridge: None,
                    ..
                }
            ),
            "the VM record must now describe a direct tap so stop/start re-creates it"
        );
        let st = fluxvm_network::ebpf::attachment_status(&cfg.sandbox.dataplane, vm.id).unwrap();
        assert!(
            st.attached && st.direct_attached,
            "the dataplane must be live before QEMU got the NIC: {st:?}"
        );
        fluxvm_network::cleanup(&cfg.state_dir, vm.id, &prepared.spec, &tap, None)
            .await
            .unwrap();
        for fd in held {
            // SAFETY: the descriptors were received by the mock and are closed exactly once, here.
            unsafe { libc::close(fd) };
        }

        // ── failure: QEMU rejects device_add -> everything the daemon created is removed ──
        let vm2 = warm_pool_member(&work.join("ws"));
        let _ = std::fs::remove_file(&sock);
        let server = serve(StdListener::bind(&sock).unwrap(), true);
        let err = plug_direct_nic(&cfg, &vm2, direct(), None)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("no free slot"), "{err:#}");
        for fd in server.join().unwrap().1 {
            // SAFETY: as above.
            unsafe { libc::close(fd) };
        }
        assert!(
            fluxvm_network::direct::recorded(vm2.id).is_none(),
            "the wiring record must be removed"
        );
        let st = fluxvm_network::ebpf::attachment_status(&cfg.sandbox.dataplane, vm2.id).unwrap();
        assert!(
            !st.attached && !st.direct_required,
            "nothing may stay attached after a failed hotplug: {st:?}"
        );

        // ── preconditions ──
        let mut has_net = warm_pool_member(&work.join("ws"));
        has_net.request.network = NetworkSpec::User { forwards: vec![] };
        assert!(
            plug_direct_nic(&cfg, &has_net, direct(), None)
                .await
                .unwrap_err()
                .to_string()
                .contains("network.mode=none")
        );
        let mut not_qemu = warm_pool_member(&work.join("ws"));
        not_qemu.backend = BackendKind::Firecracker;
        assert!(
            plug_direct_nic(&cfg, &not_qemu, direct(), None)
                .await
                .unwrap_err()
                .to_string()
                .contains("QEMU")
        );
        let _ = std::fs::remove_dir_all(&work);
    }
}

#[cfg(test)]
mod migration_tls_validation_tests {
    use super::*;

    fn tls_spec_with_temp_files() -> (MigrationTlsSpec, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("fluxvm-tls-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let ca = dir.join("ca.pem");
        let cert = dir.join("cert.pem");
        let key = dir.join("key.pem");
        std::fs::write(&ca, b"ca").unwrap();
        std::fs::write(&cert, b"cert").unwrap();
        std::fs::write(&key, b"key").unwrap();
        (
            MigrationTlsSpec {
                ca_path: ca,
                cert_path: cert,
                key_path: key,
                tls_hostname: None,
            },
            dir,
        )
    }

    #[test]
    fn validate_migration_tls_spec_rejects_missing_file() {
        let cfg = Config::default();
        let (mut tls, _dir) = tls_spec_with_temp_files();
        tls.ca_path = std::path::PathBuf::from("/nonexistent/ca.pem");
        assert!(validate_migration_tls_spec(&tls, &cfg).is_err());
    }

    #[test]
    fn validate_migration_tls_spec_accepts_existing_files() {
        let cfg = Config::default();
        let (tls, _dir) = tls_spec_with_temp_files();
        assert!(validate_migration_tls_spec(&tls, &cfg).is_ok());
    }

    #[test]
    fn validate_migration_tls_spec_enforce_allowlist() {
        let mut cfg = Config::default();
        let (tls, dir) = tls_spec_with_temp_files();
        cfg.policy.allowed_migration_tls_dirs = Some(vec!["/nowhere".into()]);
        assert!(validate_migration_tls_spec(&tls, &cfg).is_err());
        cfg.policy.allowed_migration_tls_dirs = Some(vec![dir]);
        assert!(validate_migration_tls_spec(&tls, &cfg).is_ok());
    }

    #[test]
    fn validate_migration_receiver_listen_host_allowlist() {
        let mut cfg = Config::default();
        cfg.policy.allowed_migration_bind_addresses =
            Some(vec!["10.0.0.5".into(), "0.0.0.0".into()]);
        let mut req = fluxvm_core::model::MigrationReceiverRequest {
            vcpus: 1,
            memory_mib: 512,
            cpu_model: String::new(),
            machine: String::new(),
            disk: "/tmp/disk.raw".into(),
            disk_format: "raw".into(),
            listen_host: "10.0.0.9".into(),
            advertise_host: String::new(),
            listen_port: 0,
            expires_in_seconds: None,
            tls: None,
            record: None,
            capabilities: Default::default(),
        };
        assert!(validate_migration_receiver_request(&req, &cfg).is_err());
        req.listen_host = "10.0.0.5".into();
        assert!(validate_migration_receiver_request(&req, &cfg).is_ok());
        req.capabilities.compression = Some(fluxvm_core::model::MigrationCompression {
            algorithm: fluxvm_core::model::MigrationCompressionAlgorithm::Zstd,
            level: Some(3),
        });
        assert!(
            validate_migration_receiver_request(&req, &cfg).is_err(),
            "compression without multifd must be refused"
        );
        req.capabilities.multifd_channels = Some(4);
        assert!(validate_migration_receiver_request(&req, &cfg).is_ok());
        req.listen_host.clear(); // defaults to 0.0.0.0
        assert!(validate_migration_receiver_request(&req, &cfg).is_ok());
    }
}

/// The `vz` network link a machine was switched to, if any. An unreadable file is no claim either way.
fn vz_link_mode(vm: &VmRecord) -> Option<String> {
    if vm.backend != BackendKind::Vz {
        return None;
    }
    match fluxvm_apple::netlink::stored(&vm.workspace) {
        Ok(link) => link.map(|l| l.mode),
        Err(_) => Some("unreadable".into()),
    }
}

/// [`vz_link_mode`], except that a running machine saved as `off` whose runner does not confirm that no card is
/// attached is `off-unconfirmed`: the choice is kept for the next start, but traffic may still be leaving now.
async fn vz_link_in_effect(vm: &VmRecord, running: bool) -> Option<String> {
    let stored = vz_link_mode(vm)?;
    if stored != "off" || !running {
        return Some(stored);
    }
    match fluxvm_apple::netlink::live_status(vm).await {
        Ok(live) if live["mode"] == "off" && live["attached"] == 0 => Some(stored),
        _ => Some("off-unconfirmed".into()),
    }
}

/// User-mode networking is emulated inside the VMM: without a namespace veth or
/// tap there is nothing for TC to attach to or for reconcile to repair. Other
/// VMs missing an interface are still reported.
fn has_dataplane_edge(network: &fluxvm_core::model::NetworkSpec, has_host_iface: bool) -> bool {
    use fluxvm_core::model::NetworkSpec;
    has_host_iface || !matches!(network, NetworkSpec::User { .. } | NetworkSpec::None)
}

#[cfg(test)]
mod scheduled_snapshot_tests {
    use super::*;
    use fluxvm_core::model::VmSnapshotInfo;

    fn snap(tag: &str, secs_ago: i64, now: chrono::DateTime<Utc>) -> VmSnapshotInfo {
        VmSnapshotInfo {
            tag: tag.into(),
            created_at: Some(now - Duration::seconds(secs_ago)),
            size_bytes: 0,
            has_memory: None,
        }
    }

    #[test]
    fn intervals() {
        assert_eq!(parse_interval_secs("3600"), Some(3600));
        assert_eq!(parse_interval_secs("30m"), Some(1800));
        assert_eq!(parse_interval_secs("6h"), Some(21600));
        assert_eq!(parse_interval_secs("1d"), Some(86400));
        assert_eq!(parse_interval_secs("90s"), Some(90));
        assert_eq!(parse_interval_secs("10"), None, "below the minimum");
        assert_eq!(parse_interval_secs("x"), None);
        assert_eq!(parse_interval_secs(""), None);
    }

    #[test]
    fn plan_is_due_without_auto_snapshots_and_ignores_manual_ones() {
        let now = Utc::now();
        let (due, prune) = snapshot_schedule_plan(&[snap("manual", 10, now)], 3600, 2, now);
        assert!(due);
        assert!(prune.is_empty());
    }

    #[test]
    fn plan_respects_interval_and_prunes_oldest_auto() {
        let now = Utc::now();
        let snaps = [
            snap("auto-3", 100, now),
            snap("auto-1", 7300, now),
            snap("keep-me", 9000, now),
            snap("auto-2", 3700, now),
        ];
        let (due, prune) = snapshot_schedule_plan(&snaps, 3600, 2, now);
        assert!(!due);
        assert_eq!(prune, vec!["auto-1".to_string()]);
        let (due, _) = snapshot_schedule_plan(&snaps, 60, 2, now);
        assert!(due);
    }
}

/// A QEMU VM's root disk and data disk paths (data disks attached from a
/// block device are symlinks to it).
fn qemu_disk_paths(vm: &VmRecord) -> Vec<std::path::PathBuf> {
    if vm.backend != BackendKind::Qemu {
        return vec![];
    }
    std::iter::once(vm.disk.clone())
        .chain(
            fluxvm_qemu::disks::data_disks(&vm.workspace)
                .into_iter()
                .map(|(_, p)| p),
        )
        .collect()
}

#[cfg(test)]
mod dataplane_edge_tests {
    use super::has_dataplane_edge;
    use fluxvm_core::model::NetworkSpec;

    #[test]
    fn user_mode_networking_has_nothing_to_repair() {
        let user = NetworkSpec::User { forwards: vec![] };
        assert!(!has_dataplane_edge(&user, false));
        assert!(!has_dataplane_edge(
            &fluxvm_core::model::NetworkSpec::None,
            false
        ));
        assert!(has_dataplane_edge(&user, true));
    }
}

#[cfg(test)]
mod builtin_cloud_init_tests {
    use super::*;

    #[test]
    fn user_mode_and_none_networking_explain_why_there_are_no_flows() {
        use fluxvm_core::model::NetworkSpec;
        let user = NetworkSpec::User { forwards: vec![] };
        assert!(no_flows_reason(&user).unwrap().contains("user-mode"));
        assert!(
            no_flows_reason(&NetworkSpec::None)
                .unwrap()
                .contains("no network")
        );
        let tap: NetworkSpec = serde_json::from_value(serde_json::json!({"mode": "tap"})).unwrap();
        assert_eq!(no_flows_reason(&tap), None);
    }

    #[test]
    fn a_copied_spec_takes_the_new_name_as_hostname_unless_one_was_chosen() {
        let spec = |name: &str, host: Option<&str>| -> CreateVmRequest {
            let mut v = serde_json::json!({"name": name, "backend": "qemu", "image": "/i.qcow2"});
            if let Some(h) = host {
                v["cloud_init"] = serde_json::json!({"hostname": h});
            }
            serde_json::from_value(v).unwrap()
        };
        let renamed = |name: &str, host: Option<&str>, new: &str| {
            let mut r = spec(name, host);
            rename_copied_spec(&mut r, name, new);
            assert_eq!(r.name, new);
            r.cloud_init.and_then(|c| c.hostname)
        };
        assert_eq!(renamed("v1", Some("v1"), "v2").as_deref(), Some("v2"));
        // The hostname made from a name that is not a DNS label.
        assert_eq!(
            renamed("My_VM", Some("my-vm"), "Web_2").as_deref(),
            Some("web-2")
        );
        assert_eq!(
            renamed("v1", Some("db.internal"), "v2").as_deref(),
            Some("db.internal")
        );
        assert_eq!(renamed("v1", None, "v2"), None);
    }

    fn defaulted(
        cfg: &Config,
        image: &std::path::Path,
        extra: serde_json::Value,
    ) -> Option<CloudInitSpec> {
        let mut body = serde_json::json!({
            "name": "Web_1.test", "backend": "vz", "image": image, "vcpus": 1, "memory_mib": 512,
        });
        body.as_object_mut()
            .unwrap()
            .extend(extra.as_object().cloned().unwrap_or_default());
        let mut req: CreateVmRequest = serde_json::from_value(body).unwrap();
        default_builtin_cloud_init(cfg, &mut req);
        req.cloud_init
    }

    #[test]
    fn a_builtin_image_without_cloud_init_is_named_after_the_vm() {
        let cfg = Config::default();
        let builtin = cfg.state_dir.join("images/debian-13-0123456789ab.raw");
        let none = serde_json::json!({});
        let ci = defaulted(&cfg, &builtin, none.clone()).unwrap();
        assert_eq!(ci.hostname.as_deref(), Some("web-1-test"));
        assert!(ci.user.is_none() && ci.ssh_authorized_keys.is_empty());
        // A user or key without a hostname keeps them and still gets the name; a chosen hostname wins.
        let own = serde_json::json!({"cloud_init": {"user": "me"}});
        let ci = defaulted(&cfg, &builtin, own).unwrap();
        assert_eq!(ci.hostname.as_deref(), Some("web-1-test"));
        assert_eq!(ci.user.as_deref(), Some("me"));
        let chosen = serde_json::json!({"cloud_init": {"hostname": "mine"}});
        assert_eq!(
            defaulted(&cfg, &builtin, chosen)
                .unwrap()
                .hostname
                .as_deref(),
            Some("mine")
        );
        // Nothing is added to a disk we know nothing about.
        assert!(defaulted(&cfg, std::path::Path::new("/img/disk.raw"), none).is_none());
        let mac = serde_json::json!({"apple": {"guest_os": "macos"}});
        assert!(defaulted(&cfg, &builtin, mac).is_none());
        assert_eq!(guest_hostname("__"), "fluxvm");
    }
}

#[cfg(test)]
mod usb_input_tests {
    use super::*;

    fn defaulted(
        cfg: &Config,
        backend: &str,
        image: &std::path::Path,
        apple: serde_json::Value,
    ) -> Option<bool> {
        let mut req: CreateVmRequest = serde_json::from_value(serde_json::json!({
            "name": "u", "backend": backend, "image": image, "vcpus": 1, "memory_mib": 512, "apple": apple,
        }))
        .unwrap();
        default_usb_input(cfg, &mut req);
        req.apple.and_then(|a| a.usb_input)
    }

    #[test]
    fn only_a_new_vz_guest_without_usb_drivers_loses_the_usb_input_devices() {
        let cfg = Config::default();
        let images = cfg.state_dir.join("images");
        let kali = images.join("kali-0123456789ab.raw");
        let debian = images.join("debian-13-0123456789ab.raw");
        let none = serde_json::Value::Null;
        assert_eq!(defaulted(&cfg, "vz", &kali, none.clone()), Some(false));
        let empty = serde_json::json!({});
        assert_eq!(defaulted(&cfg, "vz", &kali, empty), Some(false));
        let asked = serde_json::json!({"usb_input": true});
        assert_eq!(defaulted(&cfg, "vz", &kali, asked), Some(true));
        assert_eq!(defaulted(&cfg, "vz", &debian, none.clone()), None);
        // A file of the user's own that happens to be called the same is not the built-in image.
        let own = std::path::Path::new("/x/kali-1.raw");
        assert_eq!(defaulted(&cfg, "vz", own, none.clone()), None);
        assert_eq!(defaulted(&cfg, "qemu", &kali, none), None);
    }

    fn pf(host: u16, guest: u16) -> fluxvm_core::model::PortForward {
        fluxvm_core::model::PortForward {
            host_port: host,
            guest_port: guest,
            protocol: "tcp".into(),
            guests: false,
            host_addr: None,
        }
    }

    #[test]
    fn diff_forwards_adds_removes_and_keeps() {
        let current = [pf(20022, 22), pf(8080, 80)];
        let desired = [pf(20022, 22), pf(23389, 3389)];
        let (remove, add) = diff_forwards(&current, &desired);
        assert_eq!(remove.len(), 1);
        assert_eq!(remove[0].host_port, 8080);
        assert_eq!(add.len(), 1);
        assert_eq!(add[0].guest_port, 3389);
    }

    #[test]
    fn diff_forwards_treats_protocol_case_and_default_addr_as_the_same_forward() {
        let mut upper = pf(20022, 22);
        upper.protocol = "TCP".into();
        let mut explicit = pf(20022, 22);
        explicit.host_addr = Some("0.0.0.0".into());
        let (remove, add) = diff_forwards(&[upper], &[explicit]);
        assert!(remove.is_empty() && add.is_empty());
        // Narrowing the listen address is a real change.
        let mut loopback = pf(20022, 22);
        loopback.host_addr = Some("127.0.0.1".into());
        let (remove, add) = diff_forwards(&[pf(20022, 22)], &[loopback]);
        assert_eq!((remove.len(), add.len()), (1, 1));
    }
}
