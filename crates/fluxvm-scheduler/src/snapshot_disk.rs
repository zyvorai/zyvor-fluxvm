// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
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

use crate::vm_restore::{RESTORE_META, retarget_metadata};

pub(crate) struct SnapshotDisk {
    metadata: PathBuf,
    disk: PathBuf,
    /// The disk as it was, kept until the restore has succeeded.
    previous: Option<PathBuf>,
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

    /// The restore succeeded: the earlier disk is no longer needed.
    pub(crate) fn keep(self) {
        if let Some(previous) = self.previous
            && let Err(e) = fs::remove_file(&previous)
        {
            tracing::warn!(file = %previous.display(), error = %e, "removing the disk from before a snapshot start");
        }
    }

    /// Puts the earlier disk back. Only once nothing runs on the new one.
    pub(crate) fn undo(self) -> Result<()> {
        match &self.previous {
            Some(previous) => fs::rename(previous, &self.disk).with_context(|| {
                format!(
                    "putting the VM's disk back; it is kept as {}",
                    previous.display()
                )
            }),
            None => Ok(()),
        }
    }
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
    };
    // A fork child's snapshot already names the child's own disk.
    if held
        .as_ref()
        .is_some_and(|h| (h.dev(), h.ino()) == (wanted.dev(), wanted.ino()))
    {
        return Ok(placed);
    }
    let staged = disk.with_extension("restore.tmp");
    let swapped = (|| -> Result<()> {
        fluxvm_hypervisor::snapshot::clone_cow(&source, &staged)
            .with_context(|| format!("copying snapshot disk {}", source.display()))?;
        if held.is_some() {
            let mut name = disk.as_os_str().to_owned();
            name.push(format!(
                ".before-restore-{}",
                &Uuid::new_v4().simple().to_string()[..8]
            ));
            let previous = PathBuf::from(name);
            // A second name, so `disk` is never missing.
            if fs::hard_link(disk, &previous).is_err() {
                fs::rename(disk, &previous).context("setting the VM's disk aside")?;
            }
            placed.previous = Some(previous);
        }
        fs::rename(&staged, disk).with_context(|| format!("replacing {}", disk.display()))
    })();
    if let Err(e) = swapped {
        let _ = fs::remove_file(&staged);
        // Renaming one name of a file over another does nothing, so drop the spare name then.
        if let Some(previous) = &placed.previous {
            if disk.exists() {
                let _ = fs::remove_file(previous);
            } else {
                placed.undo()?;
            }
        }
        return Err(e);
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
                placed.keep();
                assert_eq!(fs::read_to_string(&disk).unwrap(), "guest write");
            }
            // root.raw and snapshots/: nothing is left beside them.
            assert_eq!(files(dir.path()), 2);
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
