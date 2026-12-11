// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Data-disk operations for `flux-vm` VMs on the in-tree KVM engine.
//!
//! The guest only discovers virtio devices at boot, so attach, detach and grow
//! need the VM stopped; they take effect at its next start. Disks are raw
//! images under `<workspace>/disks/` (see `fluxvm_hypervisor::data_disks`).

use anyhow::{Context, Result, bail};
use fluxvm_core::model::{VmDiskInfo, VmRecord, VmStatus};
use fluxvm_hypervisor::api::{ApiRequest, ApiResponse};
use fluxvm_hypervisor::data_disks as dd;
use fluxvm_hypervisor::pci_hotplug::HotDisk;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

const ROOT: &str = "root";
const MAX_GIB: u64 = 16 * 1024;

pub fn has_data_disks(workspace: &Path) -> bool {
    !dd::list(workspace).is_empty()
}

fn require_stopped(vm: &VmRecord, what: &str) -> Result<()> {
    if vm.status != VmStatus::Stopped {
        bail!(
            "stop the VM before you {what} a disk: the in-tree KVM engine attaches disks when the VM starts (status={:?})",
            vm.status
        );
    }
    Ok(())
}

fn info(name: &str, path: &Path, device: Option<String>) -> Result<VmDiskInfo> {
    let meta = std::fs::metadata(path).with_context(|| format!("reading {}", path.display()))?;
    Ok(VmDiskInfo {
        name: name.to_string(),
        path: path.to_path_buf(),
        bus: match device {
            Some(d) => format!("virtio ({d})"),
            None => "virtio (/dev/vda)".to_string(),
        },
        format: "raw".to_string(),
        size_bytes: meta.len(),
        allocated_bytes: meta.blocks() * 512,
        throttle: None,
    })
}

/// The root disk, then each data disk in guest device order.
pub fn list(vm: &VmRecord) -> Result<Vec<VmDiskInfo>> {
    let mut out = vec![info(ROOT, &vm.disk, None)?];
    for (i, (name, path)) in dd::list(&vm.workspace).iter().enumerate() {
        out.push(info(name, path, Some(dd::guest_device(i)))?);
    }
    Ok(out)
}

fn check_new_name(vm: &VmRecord, name: &str) -> Result<()> {
    if !dd::valid_name(name) {
        bail!("invalid disk name {name:?}: use 1-32 of [a-z0-9-], not 'root'");
    }
    if dd::list(&vm.workspace).iter().any(|(n, _)| n == name) {
        bail!("disk {name:?} already exists");
    }
    if dd::list(&vm.workspace).len() >= fluxvm_hypervisor::vm::MAX_EXTRA_DISKS {
        bail!(
            "a VM takes at most {} data disks",
            fluxvm_hypervisor::vm::MAX_EXTRA_DISKS
        );
    }
    Ok(())
}

fn device_of(workspace: &Path, name: &str) -> Option<String> {
    dd::list(workspace)
        .iter()
        .position(|(n, _)| n == name)
        .map(dd::guest_device)
}

/// A new sparse raw data disk of `size_gib` GiB.
pub fn attach_new(vm: &VmRecord, name: &str, size_gib: u64) -> Result<VmDiskInfo> {
    require_stopped(vm, "attach")?;
    check_new_name(vm, name)?;
    if size_gib == 0 || size_gib > MAX_GIB {
        bail!("disk size must be 1..={MAX_GIB} GiB");
    }
    std::fs::create_dir_all(dd::disks_dir(&vm.workspace))?;
    let path = dd::image_path(&vm.workspace, name);
    dd::create_sparse(&path, size_gib).with_context(|| format!("creating {}", path.display()))?;
    info(name, &path, device_of(&vm.workspace, name))
}

/// Copy a raw image file in as data disk `name`; the source is never modified.
pub fn attach_copy(vm: &VmRecord, name: &str, source: &Path) -> Result<VmDiskInfo> {
    require_stopped(vm, "attach")?;
    let path = copy_in(vm, name, source)?;
    info(name, &path, device_of(&vm.workspace, name))
}

/// Check `source` is a raw image, copy it to the VM's data disk `name`, and
/// return the new file's path.
fn copy_in(vm: &VmRecord, name: &str, source: &Path) -> Result<std::path::PathBuf> {
    check_new_name(vm, name)?;
    let meta =
        std::fs::metadata(source).with_context(|| format!("reading {}", source.display()))?;
    if !meta.is_file() {
        bail!(
            "{} is not a regular file: the in-tree KVM engine takes raw image files only",
            source.display()
        );
    }
    let mut magic = [0u8; 4];
    {
        use std::io::Read;
        std::fs::File::open(source)?.read_exact(&mut magic).ok();
    }
    if magic == *b"QFI\xfb" {
        bail!(
            "{} is qcow2: convert it to raw first (qemu-img convert -O raw)",
            source.display()
        );
    }
    if meta.len() == 0 || meta.len() % 512 != 0 {
        bail!(
            "a raw disk must be a non-empty multiple of 512 bytes (got {})",
            meta.len()
        );
    }
    std::fs::create_dir_all(dd::disks_dir(&vm.workspace))?;
    let path = dd::image_path(&vm.workspace, name);
    if let Err(e) = fluxvm_hypervisor::snapshot::clone_cow(source, &path) {
        let _ = std::fs::remove_file(&path);
        return Err(e.context("copying the disk image"));
    }
    Ok(path)
}

// ---- running VMs: ACPI PCI hotplug -------------------------------------

/// A running VM that booted with `pci_hotplug` takes disks without a stop.
pub fn is_hot(vm: &VmRecord) -> bool {
    vm.status == VmStatus::Running && vm.request.pci_hotplug
}

async fn control(vm: &VmRecord, req: ApiRequest) -> Result<String> {
    let sock = vm
        .control_socket
        .clone()
        .context("the VM has no control socket")?;
    match fluxvm_hypervisor::control::request(&sock, &req).await? {
        ApiResponse::Ok { message } => Ok(message),
        ApiResponse::Error { message } => bail!("{message}"),
        other => bail!("unexpected response from the VMM: {other:?}"),
    }
}

async fn hot_disks(vm: &VmRecord) -> Result<Vec<HotDisk>> {
    let json = control(vm, ApiRequest::PciDiskList).await?;
    serde_json::from_str(&json).context("reading the VMM's disk list")
}

fn hot_info(name: &str, path: &Path, hot: &HotDisk) -> Result<VmDiskInfo> {
    let mut i = info(name, path, None)?;
    i.bus = format!("virtio-pci (slot {})", hot.slot);
    Ok(i)
}

async fn hot_add(vm: &VmRecord, name: &str, path: &Path) -> Result<VmDiskInfo> {
    let added = control(
        vm,
        ApiRequest::PciDiskAdd {
            path: path.to_path_buf(),
            read_only: false,
            mbit_limit: 0,
        },
    )
    .await;
    match added {
        Ok(json) => {
            let hot: HotDisk = serde_json::from_str(&json).context("reading the VMM's answer")?;
            hot_info(name, path, &hot)
        }
        Err(e) => {
            let _ = std::fs::remove_file(path);
            Err(e.context("the VMM could not add the disk"))
        }
    }
}

/// A new sparse disk added to the running guest.
pub async fn hot_attach_new(vm: &VmRecord, name: &str, size_gib: u64) -> Result<VmDiskInfo> {
    check_new_name(vm, name)?;
    if size_gib == 0 || size_gib > MAX_GIB {
        bail!("disk size must be 1..={MAX_GIB} GiB");
    }
    std::fs::create_dir_all(dd::disks_dir(&vm.workspace))?;
    let path = dd::image_path(&vm.workspace, name);
    dd::create_sparse(&path, size_gib).with_context(|| format!("creating {}", path.display()))?;
    hot_add(vm, name, &path).await
}

/// A copy of a raw image added to the running guest.
pub async fn hot_attach_copy(vm: &VmRecord, name: &str, source: &Path) -> Result<VmDiskInfo> {
    let path = copy_in(vm, name, source)?;
    hot_add(vm, name, &path).await
}

/// Eject a hot-added disk and delete its image. A disk the VM booted with
/// is attached for good until the VM stops.
pub async fn hot_detach(vm: &VmRecord, name: &str) -> Result<()> {
    if name == ROOT {
        bail!("the root disk cannot be detached");
    }
    let Some((_, path)) = dd::list(&vm.workspace).into_iter().find(|(n, _)| n == name) else {
        bail!("disk {name:?} not found");
    };
    let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    let hot = hot_disks(vm)
        .await?
        .into_iter()
        .find(|h| std::fs::canonicalize(&h.path).unwrap_or_else(|_| h.path.clone()) == canon);
    let Some(hot) = hot else {
        bail!(
            "disk {name:?} was attached when the VM booted; stop the VM to detach it (only disks added while it runs can be ejected)"
        );
    };
    control(
        vm,
        ApiRequest::PciDiskRemove {
            slot: hot.slot,
            timeout_secs: 30,
        },
    )
    .await?;
    std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))
}

/// [`list`], with each hot-added disk's PCI slot.
pub async fn list_running(vm: &VmRecord) -> Result<Vec<VmDiskInfo>> {
    let mut out = list(vm)?;
    if !is_hot(vm) {
        return Ok(out);
    }
    let hot = hot_disks(vm).await.unwrap_or_default();
    for d in &mut out {
        let canon = std::fs::canonicalize(&d.path).unwrap_or_else(|_| d.path.clone());
        if let Some(h) = hot
            .iter()
            .find(|h| std::fs::canonicalize(&h.path).unwrap_or_else(|_| h.path.clone()) == canon)
        {
            d.bus = format!("virtio-pci (slot {})", h.slot);
        }
    }
    Ok(out)
}

/// Copy each `(name, file)` into `workspace` as its data disks (a reflink where
/// the filesystem has one). Used by clone; the VM must not be running.
pub async fn copy_into(disks: &[(String, std::path::PathBuf)], workspace: &Path) -> Result<()> {
    let disks = disks.to_vec();
    let workspace = workspace.to_path_buf();
    tokio::task::spawn_blocking(move || -> Result<()> {
        std::fs::create_dir_all(dd::disks_dir(&workspace))?;
        for (name, src) in &disks {
            let dst = dd::image_path(&workspace, name);
            fluxvm_hypervisor::snapshot::clone_cow(src, &dst)
                .with_context(|| format!("copying data disk {name:?}"))?;
        }
        Ok(())
    })
    .await
    .context("data disk copy worker panicked")?
}

/// Remove data disk `name` and its image file.
pub fn detach(vm: &VmRecord, name: &str) -> Result<()> {
    require_stopped(vm, "detach")?;
    if name == ROOT {
        bail!("the root disk cannot be detached");
    }
    let Some((_, path)) = dd::list(&vm.workspace).into_iter().find(|(n, _)| n == name) else {
        bail!("disk {name:?} not found");
    };
    std::fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))
}

/// Grow `root` or a data disk to `size_gib` GiB. The guest grows the
/// filesystem itself (for ext4, `resize2fs` after the next boot).
/// Cap a hot-added disk's bandwidth. `bps_total` (bytes/s) is the only limit the
/// in-tree engine enforces, in whole Mbit/s; `None` removes the cap.
pub async fn hot_throttle(
    vm: &VmRecord,
    name: &str,
    throttle: Option<fluxvm_core::model::DiskThrottle>,
) -> Result<Option<fluxvm_core::model::DiskThrottle>> {
    let mbit = match &throttle {
        None => 0,
        Some(t) => {
            if t.iops_total.is_some()
                || t.iops_read.is_some()
                || t.iops_write.is_some()
                || t.bps_read.is_some()
                || t.bps_write.is_some()
            {
                bail!("the in-tree KVM engine limits bandwidth only: set bps_total");
            }
            let Some(bps) = t.bps_total else {
                bail!("set bps_total (bytes per second) to limit this disk");
            };
            ((bps.saturating_mul(8)).div_ceil(1_000_000)).clamp(1, u32::MAX as u64) as u32
        }
    };
    let Some(hot) = find_hot(vm, name).await? else {
        bail!(
            "disk {name:?} was attached when the VM booted; only disks added while it runs can be limited live"
        );
    };
    control(
        vm,
        ApiRequest::PciDiskLimit {
            slot: hot.slot,
            mbit_limit: mbit,
        },
    )
    .await?;
    Ok(throttle)
}

/// Which hot-added disk `name` is, if it is one.
async fn find_hot(vm: &VmRecord, name: &str) -> Result<Option<HotDisk>> {
    let Some((_, path)) = dd::list(&vm.workspace).into_iter().find(|(n, _)| n == name) else {
        return Ok(None);
    };
    let canon = std::fs::canonicalize(&path).unwrap_or(path);
    Ok(hot_disks(vm)
        .await?
        .into_iter()
        .find(|h| std::fs::canonicalize(&h.path).unwrap_or_else(|_| h.path.clone()) == canon))
}

/// Grow a disk of a running `pci_hotplug` VM. Only disks added while it runs can
/// grow live: the others belong to the boot-time device set, which cannot change.
pub async fn hot_grow(vm: &VmRecord, name: &str, size_gib: u64) -> Result<VmDiskInfo> {
    if size_gib == 0 || size_gib > MAX_GIB {
        bail!("disk size must be 1..={MAX_GIB} GiB");
    }
    let Some(hot) = find_hot(vm, name).await? else {
        bail!(
            "disk {name:?} was attached when the VM booted; stop the VM to resize it (only disks added while it runs can grow live)"
        );
    };
    let json = control(
        vm,
        ApiRequest::PciDiskResize {
            slot: hot.slot,
            size_bytes: size_gib * 1024 * 1024 * 1024,
        },
    )
    .await?;
    let hot: HotDisk = serde_json::from_str(&json).context("reading the VMM's answer")?;
    hot_info(name, &hot.path, &hot)
}

pub fn grow(vm: &VmRecord, name: &str, size_gib: u64) -> Result<VmDiskInfo> {
    require_stopped(vm, "resize")?;
    if size_gib == 0 || size_gib > MAX_GIB {
        bail!("disk size must be 1..={MAX_GIB} GiB");
    }
    let (path, device) = if name == ROOT {
        (vm.disk.clone(), None)
    } else {
        let Some((_, p)) = dd::list(&vm.workspace).into_iter().find(|(n, _)| n == name) else {
            bail!("disk {name:?} not found");
        };
        (p, device_of(&vm.workspace, name))
    };
    let current = std::fs::metadata(&path)?.len();
    let want = size_gib * 1024 * 1024 * 1024;
    if want <= current {
        bail!(
            "disks can only grow: {name:?} is already {} GiB, asked for {size_gib}",
            current / (1 << 30)
        );
    }
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)?
        .set_len(want)
        .with_context(|| format!("growing {}", path.display()))?;
    info(name, &path, device)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluxvm_core::model::BackendKind;

    fn vm(dir: &Path, status: VmStatus) -> VmRecord {
        let ws = dir.join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let root = ws.join("root.raw");
        std::fs::write(&root, vec![1u8; 4096]).unwrap();
        let mut r: VmRecord = serde_json::from_value(serde_json::json!({
            "id": uuid::Uuid::nil(),
            "name": "t",
            "backend": "flux-vm",
            "status": "stopped",
            "pid": null,
            "created_at": "2026-01-01T00:00:00Z",
            "expires_at": null,
            "workspace": ws,
            "disk": root,
            "seed_disk": null,
            "tap_name": null,
            "control_socket": null,
            "log_path": ws.join("console.log"),
            "error": null,
            "request": {
                "name": "t",
                "image": "/img",
                "vcpus": 1,
                "memory_mib": 256,
                "backend": "flux-vm"
            }
        }))
        .unwrap();
        r.backend = BackendKind::FluxVm;
        r.status = status;
        r
    }

    #[test]
    fn attach_list_grow_detach_round_trip_on_a_stopped_vm() {
        let dir = tempfile::tempdir().unwrap();
        let v = vm(dir.path(), VmStatus::Stopped);
        let a = attach_new(&v, "data", 1).unwrap();
        assert_eq!(a.size_bytes, 1 << 30);
        assert!(a.bus.contains("/dev/vdb"));
        attach_new(&v, "aaa", 1).unwrap();
        let l = list(&v).unwrap();
        let names: Vec<_> = l.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["root", "aaa", "data"]);
        assert!(
            l[2].bus.contains("/dev/vdc"),
            "name order sets device order"
        );
        assert!(attach_new(&v, "data", 1).is_err(), "duplicate");
        let g = grow(&v, "data", 2).unwrap();
        assert_eq!(g.size_bytes, 2 << 30);
        assert!(grow(&v, "data", 2).is_err(), "no shrink or no-op");
        detach(&v, "aaa").unwrap();
        assert_eq!(list(&v).unwrap().len(), 2);
        assert!(detach(&v, "aaa").is_err());
        assert!(detach(&v, "root").is_err());
    }

    #[test]
    fn a_running_vm_is_refused_with_a_reason() {
        let dir = tempfile::tempdir().unwrap();
        let v = vm(dir.path(), VmStatus::Running);
        for e in [
            attach_new(&v, "d", 1).unwrap_err(),
            detach(&v, "d").unwrap_err(),
            grow(&v, "root", 1).map(|_| ()).unwrap_err(),
        ] {
            assert!(e.to_string().contains("stop the VM"), "{e}");
        }
    }

    #[test]
    fn copy_in_refuses_qcow2_and_odd_sizes_and_keeps_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let v = vm(dir.path(), VmStatus::Stopped);
        let q = dir.path().join("q.img");
        std::fs::write(&q, b"QFI\xfb0000").unwrap();
        assert!(
            attach_copy(&v, "q", &q)
                .unwrap_err()
                .to_string()
                .contains("qcow2")
        );
        let odd = dir.path().join("odd.raw");
        std::fs::write(&odd, vec![0u8; 700]).unwrap();
        assert!(attach_copy(&v, "odd", &odd).is_err());
        let ok = dir.path().join("ok.raw");
        std::fs::write(&ok, vec![7u8; 8192]).unwrap();
        attach_copy(&v, "ok", &ok).unwrap();
        assert_eq!(
            std::fs::read(dd::image_path(&v.workspace, "ok")).unwrap(),
            vec![7u8; 8192]
        );
        assert_eq!(std::fs::read(&ok).unwrap().len(), 8192);
    }

    #[test]
    fn at_most_the_hypervisor_limit_of_disks() {
        let dir = tempfile::tempdir().unwrap();
        let v = vm(dir.path(), VmStatus::Stopped);
        for i in 0..fluxvm_hypervisor::vm::MAX_EXTRA_DISKS {
            attach_new(&v, &format!("d{i}"), 1).unwrap();
        }
        assert!(attach_new(&v, "one-more", 1).is_err());
    }

    #[tokio::test]
    async fn a_live_throttle_other_than_total_bandwidth_is_refused_before_any_socket_is_used() {
        use fluxvm_core::model::DiskThrottle;
        let dir = tempfile::tempdir().unwrap();
        let v = vm(dir.path(), VmStatus::Running);
        for t in [
            DiskThrottle {
                iops_total: Some(100),
                bps_total: Some(1_000_000),
                ..Default::default()
            },
            DiskThrottle {
                iops_read: Some(100),
                ..Default::default()
            },
            DiskThrottle {
                iops_write: Some(100),
                ..Default::default()
            },
            DiskThrottle {
                bps_read: Some(1_000_000),
                ..Default::default()
            },
            DiskThrottle {
                bps_write: Some(1_000_000),
                ..Default::default()
            },
        ] {
            let err = hot_throttle(&v, "aaa", Some(t)).await.unwrap_err();
            assert!(format!("{err:#}").contains("bandwidth only"), "{err:#}");
        }
    }

    #[tokio::test]
    async fn a_live_throttle_without_bps_total_says_what_to_set() {
        let dir = tempfile::tempdir().unwrap();
        let v = vm(dir.path(), VmStatus::Running);
        let err = hot_throttle(&v, "aaa", Some(Default::default()))
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("bps_total"), "{err:#}");
    }

    #[tokio::test]
    async fn clearing_a_throttle_on_a_disk_that_booted_with_the_vm_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let v = vm(dir.path(), VmStatus::Running);
        // No such data disk, so there is nothing hot to limit.
        let err = hot_throttle(&v, "aaa", None).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("only disks added while it runs"),
            "{err:#}"
        );
    }
}
