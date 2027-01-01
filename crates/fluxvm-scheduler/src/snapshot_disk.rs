// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The disk of a flux-vm VM started from a snapshot.
//!
//! Snapshot metadata boots from the snapshot's own disk copy. Loaded as it is,
//! the VM wrote into its snapshot, a later plain `start` did not see those
//! writes, and deleting the snapshot lost them. So the VM's disk is replaced
//! by a copy of the snapshot's, and the metadata handed to the hypervisor
//! names the VM's disk.

use anyhow::{Context, Result, bail};
use std::{
    fs,
    io::ErrorKind,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use uuid::Uuid;

use crate::vm_restore::{RESTORE_META, check_data_disks_match, data_disk_pairs, retarget_metadata};

pub(crate) struct SnapshotDisk {
    metadata: PathBuf,
    disk: PathBuf,
    /// The disk as it was, kept until the restore has succeeded.
    previous: Option<PathBuf>,
    /// Each data disk replaced, and the file it was kept as.
    data: Vec<(PathBuf, Option<PathBuf>)>,
}

impl SnapshotDisk {
    /// Puts a copy of the disk of the snapshot described by `snapshot` at
    /// `disk`. Follow with [`Self::keep`] or [`Self::undo`].
    pub(crate) async fn put_in_place(snapshot: &Path, disk: &Path) -> Result<Self> {
        let (snapshot, disk) = (snapshot.to_path_buf(), disk.to_path_buf());
        tokio::task::spawn_blocking(move || place(&snapshot, &disk))
            .await
            .context("snapshot disk worker panicked")?
    }

    /// Metadata that restores the snapshot onto the VM's disk.
    pub(crate) fn metadata(&self) -> &Path {
        &self.metadata
    }

    /// The restore succeeded: the earlier disks are no longer needed. Each is
    /// removed once its replacement is on stable storage, so a host crash in
    /// between does not leave only a half-written disk. That write-back takes
    /// seconds for a large image, so it runs on its own thread.
    pub(crate) fn keep(self) -> std::thread::JoinHandle<()> {
        let replaced: Vec<(PathBuf, PathBuf)> = std::iter::once((self.disk, self.previous))
            .chain(self.data)
            .filter_map(|(disk, previous)| previous.map(|p| (disk, p)))
            .collect();
        std::thread::spawn(move || {
            for (disk, previous) in replaced {
                let removed = fs::File::open(&disk)
                    .and_then(|f| f.sync_data())
                    .and_then(|()| fs::remove_file(&previous));
                match removed {
                    // The VM was deleted meanwhile, and its files with it.
                    Err(e) if e.kind() != ErrorKind::NotFound => {
                        tracing::warn!(file = %previous.display(), error = %e, "removing the disk from before a snapshot start");
                    }
                    _ => {}
                }
            }
        })
    }

    /// Puts the earlier disks back. Only once nothing runs on the new ones.
    pub(crate) fn undo(&self) -> Result<()> {
        let mut first_error = None;
        let back = self
            .data
            .iter()
            .filter_map(|(disk, p)| p.as_ref().map(|p| (p, disk)))
            .chain(self.previous.iter().map(|p| (p, &self.disk)));
        for (previous, disk) in back {
            if let Err(e) = fs::rename(previous, disk).with_context(|| {
                format!(
                    "putting the VM's disk back; it is kept as {}",
                    previous.display()
                )
            }) {
                first_error.get_or_insert(e);
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}

/// The root disk a Cloud Hypervisor snapshot takes a copy of: a file that is this VM's own. A block device, a `rbd:`
/// URI and a shared disk are left as they are.
pub(crate) fn cloud_hypervisor_disk(vm: &fluxvm_core::model::VmRecord) -> Option<PathBuf> {
    use fluxvm_core::model::StorageBackend;
    (vm.request.storage != StorageBackend::Shared && vm.disk.is_file()).then(|| vm.disk.clone())
}

/// Puts the disk saved with Cloud Hypervisor snapshot `tag` back. `None`, with the disk untouched, for a snapshot
/// that holds none (an earlier release, or storage that is not a file).
pub(crate) async fn restore_cloud_hypervisor(
    vm: &fluxvm_core::model::VmRecord,
    tag: &str,
) -> Result<Option<SnapshotDisk>> {
    let saved = vm
        .workspace
        .join("snapshots")
        .join(tag)
        .join(fluxvm_cloud_hypervisor::SNAPSHOT_DISK);
    let disk = match cloud_hypervisor_disk(vm) {
        Some(disk) if saved.is_file() => disk,
        _ => {
            tracing::warn!(vm = %vm.id, tag, "this snapshot holds no copy of the disk: the disk is not rolled back");
            return Ok(None);
        }
    };
    tokio::task::spawn_blocking(move || {
        let previous = swap_in(&saved, &disk, true)?;
        Ok(Some(SnapshotDisk {
            metadata: PathBuf::new(),
            disk,
            previous,
            data: Vec::new(),
        }))
    })
    .await
    .context("snapshot disk worker panicked")?
}

/// A copy of `source` at `disk`, the disk it replaces kept under a second name
/// (returned) when `held`. Nothing is left behind when it fails.
fn swap_in(source: &Path, disk: &Path, held: bool) -> Result<Option<PathBuf>> {
    let staged = disk.with_extension("restore.tmp");
    let mut previous = None;
    let swapped = (|| -> Result<()> {
        fluxvm_hypervisor::snapshot::clone_cow(source, &staged)
            .with_context(|| format!("copying snapshot disk {}", source.display()))?;
        fluxvm_core::private_fs::restrict_disk(&staged)
            .with_context(|| format!("restricting {}", staged.display()))?;
        if !held {
            return fs::rename(&staged, disk)
                .with_context(|| format!("replacing {}", disk.display()));
        }
        let kept = {
            let mut name = disk.as_os_str().to_owned();
            name.push(format!(
                ".before-restore-{}",
                &Uuid::new_v4().simple().to_string()[..8]
            ));
            PathBuf::from(name)
        };
        // Not a rename over `disk`: ext4 starts writing a replacing file back
        // inside such a rename (auto_da_alloc), which holds the start for as
        // long as the disk takes to take the whole image. An exchange does not,
        // and `disk` is never missing either.
        if exchange(&staged, disk).is_ok() {
            // `staged` now names the VM's earlier disk.
            if let Err(e) = fs::rename(&staged, &kept) {
                exchange(&staged, disk).with_context(|| {
                    format!(
                        "putting the VM's disk back; it is kept as {}",
                        staged.display()
                    )
                })?;
                return Err(e).context("setting the VM's disk aside");
            }
            previous = Some(kept);
            return Ok(());
        }
        // No exchange here: a second name, so `disk` is never missing.
        if fs::hard_link(disk, &kept).is_err() {
            fs::rename(disk, &kept).context("setting the VM's disk aside")?;
        }
        previous = Some(kept);
        fs::rename(&staged, disk).with_context(|| format!("replacing {}", disk.display()))
    })();
    if let Err(e) = swapped {
        let _ = fs::remove_file(&staged);
        // Renaming one name of a file over another does nothing, so drop the spare name then.
        if let Some(kept) = &previous {
            if disk.exists() {
                let _ = fs::remove_file(kept);
            } else {
                fs::rename(kept, disk).with_context(|| {
                    format!(
                        "putting the VM's disk back; it is kept as {}",
                        kept.display()
                    )
                })?;
            }
        }
        return Err(e);
    }
    Ok(previous)
}

/// Atomically swaps the files two names refer to.
#[cfg(target_os = "linux")]
fn exchange(a: &Path, b: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let a = std::ffi::CString::new(a.as_os_str().as_bytes())?;
    let b = std::ffi::CString::new(b.as_os_str().as_bytes())?;
    // SAFETY: both paths are NUL-terminated and outlive the call.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(target_os = "linux"))]
fn exchange(_: &Path, _: &Path) -> std::io::Result<()> {
    Err(ErrorKind::Unsupported.into())
}

fn same_file(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

fn place(snapshot: &Path, disk: &Path) -> Result<SnapshotDisk> {
    let raw = fs::read(snapshot)
        .with_context(|| format!("reading snapshot metadata {}", snapshot.display()))?;
    let (retargeted, source) = retarget_metadata(&raw, disk)?;
    let retargeted = cold_boot_if_memory_names_a_snapshot_disk(&retargeted)?;
    let held = match fs::symlink_metadata(disk) {
        Ok(m) if m.is_file() => Some(m),
        Ok(_) => bail!(
            "starting from a snapshot needs the VM's disk to be a file: {}",
            disk.display()
        ),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("reading {}", disk.display())),
    };
    let wanted = fs::metadata(&source)
        .with_context(|| format!("snapshot disk {} is missing", source.display()))?;
    let metadata = snapshot.with_file_name(RESTORE_META);
    fs::write(&metadata, retargeted).context("writing restore metadata")?;
    let mut placed = SnapshotDisk {
        metadata,
        disk: disk.to_path_buf(),
        previous: None,
        data: Vec::new(),
    };
    let data = data_disk_pairs(&raw, disk)?;
    check_data_disks_match(disk, &data)?;
    // A fork child's snapshot already names the child's own disk.
    if !held.as_ref().is_some_and(|h| same_file(h, &wanted)) {
        placed.previous = swap_in(&source, disk, held.is_some())?;
    }
    for (theirs, mine) in data {
        let held = fs::metadata(&mine).ok().filter(|m| m.is_file());
        let wanted = fs::metadata(&theirs)
            .with_context(|| format!("snapshot data disk {} is missing", theirs.display()));
        let result = wanted.and_then(|wanted| {
            if held.as_ref().is_some_and(|h| same_file(h, &wanted)) {
                return Ok(None);
            }
            swap_in(&theirs, &mine, held.is_some())
        });
        match result {
            Ok(previous) => placed.data.push((mine, previous)),
            Err(e) => {
                let _ = placed.undo();
                return Err(e);
            }
        }
    }
    Ok(placed)
}

/// A Firecracker vmstate holds the path of its drive and reopens it on load.
/// One saved while the VM was running from a snapshot's disk (as every VM
/// started from a snapshot once did) would write into that snapshot, so its
/// memory is not loaded: the VM boots from the restored disk instead.
fn cold_boot_if_memory_names_a_snapshot_disk(metadata: &[u8]) -> Result<Vec<u8>> {
    let mut spec: serde_json::Value = serde_json::from_slice(metadata)?;
    let Some(vmstate) = spec.get("vmstate_path").and_then(|v| v.as_str()) else {
        return Ok(metadata.to_vec());
    };
    let vmstate = PathBuf::from(vmstate);
    let saved = fs::read(&vmstate)
        .with_context(|| format!("reading snapshot vmstate {}", vmstate.display()))?;
    let name = b"/snap.rootfs";
    if !saved.windows(name.len()).any(|w| w == name) {
        return Ok(metadata.to_vec());
    }
    tracing::warn!(
        vmstate = %vmstate.display(),
        "this snapshot's memory refers to another snapshot's disk; booting from the restored disk instead"
    );
    spec["vmstate_path"] = serde_json::Value::Null;
    Ok(serde_json::to_vec_pretty(&spec)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(dir: &Path, vmstate: &str) -> (PathBuf, PathBuf) {
        let snap = dir.join("snapshots/t");
        fs::create_dir_all(&snap).unwrap();
        fs::write(snap.join("snap.rootfs"), "snapshot").unwrap();
        fs::write(snap.join("snap.vmstate"), vmstate).unwrap();
        let disk = dir.join("root.raw");
        fs::write(&disk, "current").unwrap();
        fs::write(
            snap.join("snap"),
            serde_json::to_vec(&serde_json::json!({
                "disk_path": snap.join("snap.rootfs"),
                "vmstate_path": snap.join("snap.vmstate"),
                "boot": {"rootfs": snap.join("snap.rootfs")},
            }))
            .unwrap(),
        )
        .unwrap();
        (snap.join("snap"), disk)
    }

    fn json(path: &Path) -> serde_json::Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    fn files(dir: &Path) -> usize {
        fs::read_dir(dir).unwrap().count()
    }

    #[tokio::test]
    async fn the_vm_gets_its_own_copy_and_can_have_the_old_disk_back() {
        let dir = tempfile::tempdir().unwrap();
        let (meta, disk) = snapshot(dir.path(), "state");
        let snap_disk = meta.with_file_name("snap.rootfs");
        for undo in [true, false] {
            let placed = SnapshotDisk::put_in_place(&meta, &disk).await.unwrap();
            let spec = json(placed.metadata());
            assert_eq!(spec["boot"]["rootfs"], serde_json::json!(disk));
            assert_eq!(spec["disk_path"], serde_json::json!(disk));
            assert!(spec["vmstate_path"].is_string());
            fs::write(&disk, "guest write").unwrap();
            assert_eq!(fs::read_to_string(&snap_disk).unwrap(), "snapshot");
            if undo {
                placed.undo().unwrap();
                assert_eq!(fs::read_to_string(&disk).unwrap(), "current");
            } else {
                placed.keep().join().unwrap();
                assert_eq!(fs::read_to_string(&disk).unwrap(), "guest write");
            }
            // root.raw and snapshots/: nothing is left beside them.
            assert_eq!(files(dir.path()), 2);
        }
    }

    #[tokio::test]
    async fn data_disks_are_copied_back_and_a_changed_set_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (meta, disk) = snapshot(dir.path(), "state");
        let held = meta.parent().unwrap().join("snap.disks");
        fs::create_dir_all(&held).unwrap();
        fs::write(held.join("data.raw"), "saved data").unwrap();
        let mut spec = json(&meta);
        spec["boot"]["extra_disks"] = serde_json::json!([held.join("data.raw")]);
        fs::write(&meta, serde_json::to_vec(&spec).unwrap()).unwrap();
        let mine = dir.path().join("disks/data.raw");

        // The VM has no data disk the snapshot knew of.
        let refused = SnapshotDisk::put_in_place(&meta, &disk)
            .await
            .err()
            .unwrap();
        assert!(
            format!("{refused:#}").contains("data disks changed"),
            "{refused:#}"
        );
        assert_eq!(fs::read_to_string(&disk).unwrap(), "current");

        fs::create_dir_all(mine.parent().unwrap()).unwrap();
        fs::write(&mine, "live data").unwrap();
        for undo in [true, false] {
            let placed = SnapshotDisk::put_in_place(&meta, &disk).await.unwrap();
            assert_eq!(
                json(placed.metadata())["boot"]["extra_disks"],
                serde_json::json!([mine])
            );
            assert_eq!(fs::read_to_string(&mine).unwrap(), "saved data");
            fs::write(&mine, "guest write").unwrap();
            assert_eq!(
                fs::read_to_string(held.join("data.raw")).unwrap(),
                "saved data"
            );
            if undo {
                placed.undo().unwrap();
                assert_eq!(fs::read_to_string(&mine).unwrap(), "live data");
                assert_eq!(fs::read_to_string(&disk).unwrap(), "current");
            } else {
                placed.keep().join().unwrap();
                assert_eq!(fs::read_to_string(&mine).unwrap(), "guest write");
            }
            assert_eq!(fs::read_dir(mine.parent().unwrap()).unwrap().count(), 1);
        }
    }

    #[tokio::test]
    async fn a_snapshot_that_already_names_the_disk_is_not_copied() {
        let dir = tempfile::tempdir().unwrap();
        let (meta, disk) = snapshot(dir.path(), "state");
        let mut spec = json(&meta);
        spec["disk_path"] = serde_json::json!(disk);
        fs::write(&meta, serde_json::to_vec(&spec).unwrap()).unwrap();
        let placed = SnapshotDisk::put_in_place(&meta, &disk).await.unwrap();
        placed.undo().unwrap();
        assert_eq!(fs::read_to_string(&disk).unwrap(), "current");
        assert_eq!(files(dir.path()), 2);
    }

    #[tokio::test]
    async fn firecracker_memory_that_names_a_snapshot_disk_is_not_loaded() {
        let dir = tempfile::tempdir().unwrap();
        let (meta, disk) = snapshot(dir.path(), "..\0/vms/x/snapshots/old/snap.rootfs\0..");
        let placed = SnapshotDisk::put_in_place(&meta, &disk).await.unwrap();
        assert!(json(placed.metadata())["vmstate_path"].is_null());
    }
}
