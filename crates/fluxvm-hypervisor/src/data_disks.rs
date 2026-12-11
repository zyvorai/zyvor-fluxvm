// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Data disks of an in-tree KVM VM: raw images in `<workspace>/disks/<name>.raw`.
//!
//! The guest only discovers virtio-mmio devices at boot, so these are attached
//! when the VM starts and changed only while it is stopped. They are handed to
//! the hypervisor as `BootConfig::extra_disks` in name order, which makes the
//! first name `/dev/vdb`, the next `/dev/vdc`, and so on.

use std::path::{Path, PathBuf};

pub const DISKS_DIR: &str = "disks";

/// A data disk's name: 1-32 of `[a-z0-9-]`, not starting with `-`, not `root`.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name != "root"
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub fn disks_dir(workspace: &Path) -> PathBuf {
    workspace.join(DISKS_DIR)
}

pub fn image_path(workspace: &Path, name: &str) -> PathBuf {
    disks_dir(workspace).join(format!("{name}.raw"))
}

/// `(name, path)` of every data disk, sorted by name (device order in the guest).
pub fn list(workspace: &Path) -> Vec<(String, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(disks_dir(workspace)) else {
        return Vec::new();
    };
    let mut out: Vec<(String, PathBuf)> = rd
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "raw") && p.is_file())
        .filter_map(|p| {
            let name = p.file_stem()?.to_str()?.to_string();
            valid_name(&name).then_some((name, p))
        })
        .collect();
    out.sort();
    out
}

/// Guest device for the data disk at `index` in [`list`] order: `vdb`, `vdc`, ...
pub fn guest_device(index: usize) -> String {
    let letter = (b'b' + index as u8) as char;
    format!("/dev/vd{letter}")
}

/// Create a sparse zero-filled raw image of `size_gib` GiB.
pub fn create_sparse(path: &Path, size_gib: u64) -> std::io::Result<()> {
    let f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    f.set_len(size_gib * 1024 * 1024 * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_follow_the_qemu_rules() {
        for ok in ["data", "a", "db-2", &"x".repeat(32)] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["", "root", "-x", "Data", "a_b", "a.b", &"x".repeat(33)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn list_is_sorted_raw_only_and_ignores_junk() {
        let dir = tempfile::tempdir().unwrap();
        let d = disks_dir(dir.path());
        std::fs::create_dir_all(&d).unwrap();
        for f in [
            "zz.raw",
            "aa.raw",
            "mid.raw",
            "old.qcow2",
            "Bad.raw",
            "notes.txt",
        ] {
            std::fs::write(d.join(f), b"x").unwrap();
        }
        let names: Vec<_> = list(dir.path()).into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["aa", "mid", "zz"]);
        assert_eq!(guest_device(0), "/dev/vdb");
        assert_eq!(guest_device(2), "/dev/vdd");
    }

    #[test]
    fn sparse_images_have_the_size_but_no_blocks() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("d.raw");
        create_sparse(&p, 2).unwrap();
        let m = std::fs::metadata(&p).unwrap();
        assert_eq!(m.len(), 2 << 30);
        assert!(m.blocks() * 512 < 1 << 20);
        assert!(create_sparse(&p, 2).is_err(), "never overwrites");
    }
}
