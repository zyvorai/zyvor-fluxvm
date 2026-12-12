// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ApiRequest {
    Boot(Box<BootConfig>),
    Pause,
    Resume,
    Shutdown,
    SnapshotSave {
        path: PathBuf,
        /// In-tree KVM with `FLUXVM_KVM_DIRTY_LOG=1`: metadata path of this
        /// VM's previous snapshot, to write only the pages dirtied since it
        /// (falls back to a full snapshot when that is not possible).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<PathBuf>,
    },
    SnapshotRestore {
        path: PathBuf,
    },
    /// H4: export FLUXKVM1 migration bundle directory (vmstate+mem).
    MigrateExport {
        path: PathBuf,
    },
    /// H4: import FLUXKVM1 migration bundle directory.
    MigrateImport {
        path: PathBuf,
    },
    /// H4: hot-add `add` vCPUs (requires max_vcpus headroom at boot).
    HotplugCpu {
        add: u8,
    },
    /// H4: validate + record a disk hotplug plan (path must exist).
    HotplugDisk {
        path: PathBuf,
    },
    /// Set (`Some`) or read (`None`) the virtio-balloon size in MiB: memory
    /// taken away from the guest. In-tree KVM engine only. The response is
    /// `Ok` with a JSON `balloon_ctl::BalloonStatus` as its message.
    Balloon {
        #[serde(default)]
        balloon_mib: Option<u64>,
    },
    /// Add a data disk to the running guest through ACPI PCI hotplug. The VM
    /// must have booted with `pci_hotplug`. The response is `Ok` with a JSON
    /// `pci_hotplug::HotDisk` as its message.
    PciDiskAdd {
        path: PathBuf,
        #[serde(default)]
        read_only: bool,
        /// Bandwidth cap in Mbit/s; 0 uses the VM's shared block limit.
        #[serde(default)]
        mbit_limit: u32,
    },
    /// Change the bandwidth cap of the hot-added disk in PCI `slot` (0 = shared limit).
    PciDiskLimit {
        slot: u32,
        mbit_limit: u32,
    },
    /// Eject the disk in PCI `slot`. Waits for the guest to release it and
    /// fails (leaving the disk attached) after `timeout_secs`.
    PciDiskRemove {
        slot: u32,
        #[serde(default = "default_eject_timeout")]
        timeout_secs: u64,
    },
    /// Grow the hot-added disk in PCI `slot` to `size_bytes` while the guest runs.
    PciDiskResize {
        slot: u32,
        size_bytes: u64,
    },
    /// The disks hot-added so far (JSON array of `HotDisk`).
    PciDiskList,
    Metrics,
    Ping,
}

fn default_eject_timeout() -> u64 {
    30
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BootConfig {
    pub kernel: PathBuf,
    pub rootfs: PathBuf,
    #[serde(default)]
    pub initrd: Option<PathBuf>,
    #[serde(default)]
    pub seed: Option<PathBuf>,
    pub memory_mib: u64,
    pub vcpus: u8,
    #[serde(default)]
    pub kernel_args: Option<String>,
    #[serde(default)]
    pub tap: Option<String>,
    #[serde(default)]
    pub mac: Option<String>,
    #[serde(default)]
    pub vsock_cid: Option<u32>,
    #[serde(default)]
    pub vsock_uds: Option<PathBuf>,
    #[serde(default)]
    pub seccomp: bool,
    /// Guest runner: Firecracker (default) or in-tree KVM.
    #[serde(default)]
    pub engine: FluxVmEngine,
    /// Virtio-net bandwidth cap (Mbit/s). `None`/`0` = unlimited.
    /// Applied to Firecracker `rate_limiter` and in-tree KVM token buckets.
    #[serde(default)]
    pub net_mbit_limit: Option<u32>,
    /// Virtio-net ops (packets) per second — Firecracker `rate_limiter.ops` only.
    #[serde(default)]
    pub net_pps_limit: Option<u64>,
    /// Virtio-block bandwidth cap (Mbit/s).
    #[serde(default)]
    pub blk_mbit_limit: Option<u32>,
    /// Virtio-block ops per second — Firecracker `rate_limiter.ops` only.
    #[serde(default)]
    pub blk_ops_limit: Option<u64>,
    /// Firecracker static CPU template (e.g. T2). Only used when engine is Firecracker.
    #[serde(default)]
    pub cpu_template: Option<String>,
    /// H4: max vCPUs reserved for hotplug (`>= vcpus`). Default = vcpus.
    #[serde(default)]
    pub max_vcpus: Option<u8>,
    /// H4: host directories to expose via virtio-fs (tags fs0, fs1, …).
    #[serde(default)]
    pub shared_folders: Vec<PathBuf>,
    /// Data disks (raw images) attached as virtio-blk devices after the root
    /// disk, in order: `/dev/vdb`, `/dev/vdc`, ... In-tree KVM engine only.
    #[serde(default)]
    pub extra_disks: Vec<PathBuf>,
    /// Add and remove data disks while the guest runs (ACPI PCI hotplug). The
    /// guest kernel needs `acpiphp` and `virtio_pci`.
    #[serde(default)]
    pub pci_hotplug: bool,
    /// Disks that were hot-added when a snapshot was taken (set by the snapshot, used by a restore). Each is
    /// one of `extra_disks`, found by file name, and comes back on the PCI bus as it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hot_plug: Option<crate::pci_hotplug::HotplugSnapshot>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum FluxVmEngine {
    #[default]
    Firecracker,
    Kvm,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotSpec {
    pub memory_path: PathBuf,
    pub disk_path: PathBuf,
    /// Firecracker microVM state file (CPU/device). When present, restore uses
    /// `/snapshot/load` for tens-of-ms bring-up instead of a cold boot.
    #[serde(default)]
    pub vmstate_path: Option<PathBuf>,
    pub boot: BootConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ApiResponse {
    Ok {
        message: String,
    },
    State {
        lifecycle: String,
    },
    Metrics {
        memory_mib: u64,
        vcpus: u8,
        lifecycle: String,
        /// In-tree KVM guests: the live virtio-net datapath, e.g.
        /// `vhost-net pairs=1 (...)` or `userspace-pump pairs=1 (reason)`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        net_datapath: Option<String>,
    },
    Error {
        message: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `parent` is optional on the wire: older clients keep working and a
    /// full snapshot request serialises exactly as before.
    #[test]
    fn snapshot_save_parent_is_optional() {
        let old: ApiRequest =
            serde_json::from_str(r#"{"action":"snapshot_save","path":"/s/a"}"#).unwrap();
        assert!(matches!(old, ApiRequest::SnapshotSave { parent: None, .. }));
        assert_eq!(
            serde_json::to_string(&old).unwrap(),
            r#"{"action":"snapshot_save","path":"/s/a"}"#
        );
        let inc: ApiRequest =
            serde_json::from_str(r#"{"action":"snapshot_save","path":"/s/b","parent":"/s/a"}"#)
                .unwrap();
        match inc {
            ApiRequest::SnapshotSave { path, parent } => {
                assert_eq!(path, PathBuf::from("/s/b"));
                assert_eq!(parent, Some(PathBuf::from("/s/a")));
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}
