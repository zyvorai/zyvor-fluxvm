//! Delete one sandbox snapshot written by `snapshot_sandbox` (`SnapshotSave`).
//!
//! A save writes `<stem>.snapshot` (metadata JSON) plus sibling files named by `with_extension`: `.mem`,
//! `.vmstate`, `.rootfs` and, when the VM has data disks, `.disks`. Nothing tracks them afterwards, and a caller
//! (the agent runtime) cannot remove root-owned files itself, so this is the explicit way to reclaim them.
//!
//! The call runs as the FluxVM service user (often root), so it is deliberately narrow: it removes only those five
//! names, only for a metadata file that proves it is a snapshot (its three path fields are exactly the siblings this
//! module would remove), never follows a symlink, and, when `snapshot_roots` is configured, only inside one of them.

use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::path::{Component, Path, PathBuf};

/// What a delete removed.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct DeletedSnapshot {
    pub removed: Vec<String>,
    pub bytes_freed: u64,
}

/// The sibling files of a snapshot whose metadata is at `meta`.
fn siblings(meta: &Path) -> [PathBuf; 4] {
    [
        meta.with_extension("mem"),
        meta.with_extension("vmstate"),
        meta.with_extension("rootfs"),
        meta.with_extension("disks"),
    ]
}

/// Validate `path` without touching anything. `roots` empty means no root restriction.
pub fn check(path: &Path, roots: &[PathBuf]) -> Result<()> {
    if !path.is_absolute() {
        bail!("snapshot path must be absolute");
    }
    if path
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        bail!("snapshot path must not contain . or ..");
    }
    if path.extension().and_then(|e| e.to_str()) != Some("snapshot") {
        bail!("snapshot path must be the .snapshot metadata file");
    }
    if !roots.is_empty() {
        let dir = path.parent().context("snapshot path has no directory")?;
        let dir = dir
            .canonicalize()
            .with_context(|| format!("resolving {}", dir.display()))?;
        let inside = roots
            .iter()
            .filter_map(|r| r.canonicalize().ok())
            .any(|r| dir.starts_with(&r));
        if !inside {
            bail!("snapshot path is outside the configured snapshot_roots");
        }
    }
    Ok(())
}

/// Delete the snapshot at `meta`. `Ok(None)` when it does not exist (already gone). Idempotent for the siblings.
pub fn delete(meta: &Path, roots: &[PathBuf]) -> Result<Option<DeletedSnapshot>> {
    check(meta, roots)?;
    let md = match std::fs::symlink_metadata(meta) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", meta.display())),
    };
    if !md.file_type().is_file() {
        bail!("{} is not a regular file", meta.display());
    }
    // Proof it is a snapshot written here: the three paths it records are exactly the siblings removed below.
    let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(meta)?)
        .with_context(|| format!("{} is not snapshot metadata", meta.display()))?;
    for (key, ext) in [
        ("memory_path", "mem"),
        ("vmstate_path", "vmstate"),
        ("disk_path", "rootfs"),
    ] {
        let recorded = doc.get(key).and_then(|v| v.as_str()).map(PathBuf::from);
        if recorded.as_deref() != Some(meta.with_extension(ext).as_path()) {
            bail!(
                "{} does not describe a snapshot at this path ({key} differs)",
                meta.display()
            );
        }
    }
    let mut out = DeletedSnapshot {
        removed: vec![],
        bytes_freed: 0,
    };
    for p in siblings(meta) {
        let md = match std::fs::symlink_metadata(&p) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("reading {}", p.display())),
        };
        let ft = md.file_type();
        if ft.is_symlink() {
            // Remove the link itself, never what it points at.
            std::fs::remove_file(&p)?;
        } else if ft.is_dir() {
            out.bytes_freed += dir_size(&p);
            std::fs::remove_dir_all(&p)?;
        } else {
            out.bytes_freed += md.len();
            std::fs::remove_file(&p)?;
        }
        out.removed.push(
            p.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
        );
    }
    // The metadata goes last: while it exists, the snapshot is still listed and a retry finds the rest.
    out.bytes_freed += md.len();
    std::fs::remove_file(meta)?;
    out.removed.push(
        meta.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
    );
    Ok(Some(out))
}

fn dir_size(p: &Path) -> u64 {
    std::fs::read_dir(p)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| match e.metadata() {
            Ok(m) if m.is_dir() => dir_size(&e.path()),
            Ok(m) => m.len(),
            Err(_) => 0,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn make(dir: &Path, stem: &str) -> PathBuf {
        let meta = dir.join(format!("{stem}.snapshot"));
        let doc = serde_json::json!({
            "memory_path": meta.with_extension("mem"),
            "vmstate_path": meta.with_extension("vmstate"),
            "disk_path": meta.with_extension("rootfs"),
        });
        std::fs::write(&meta, doc.to_string()).unwrap();
        std::fs::write(meta.with_extension("mem"), vec![0u8; 4096]).unwrap();
        std::fs::write(meta.with_extension("vmstate"), vec![0u8; 100]).unwrap();
        std::fs::write(meta.with_extension("rootfs"), vec![0u8; 8192]).unwrap();
        meta
    }

    #[test]
    fn deletes_all_five_names_and_nothing_else() {
        let d = tempfile::tempdir().unwrap();
        let a = make(d.path(), "aaaa");
        let b = make(d.path(), "bbbb");
        std::fs::create_dir(a.with_extension("disks")).unwrap();
        std::fs::write(a.with_extension("disks").join("d1"), vec![0u8; 1000]).unwrap();
        std::fs::write(d.path().join("aaaa.other"), b"keep").unwrap();
        let r = delete(&a, &[]).unwrap().unwrap();
        assert_eq!(r.removed.len(), 5);
        assert!(r.bytes_freed >= 4096 + 100 + 8192 + 1000);
        assert!(
            !a.exists() && !a.with_extension("mem").exists() && !a.with_extension("disks").exists()
        );
        assert!(b.exists() && b.with_extension("mem").exists());
        assert!(d.path().join("aaaa.other").exists());
    }

    #[test]
    fn a_missing_snapshot_is_none_and_a_retry_finishes_a_partial_delete() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(delete(&d.path().join("x.snapshot"), &[]).unwrap(), None);
        let a = make(d.path(), "aaaa");
        std::fs::remove_file(a.with_extension("mem")).unwrap();
        assert!(delete(&a, &[]).unwrap().is_some());
        assert!(!a.exists());
    }

    #[test]
    fn refuses_paths_that_are_not_a_snapshot_here() {
        let d = tempfile::tempdir().unwrap();
        assert!(delete(Path::new("relative.snapshot"), &[]).is_err());
        assert!(delete(&d.path().join("../x.snapshot"), &[]).is_err());
        assert!(delete(&d.path().join("x.mem"), &[]).is_err());
        // Metadata that names other files must not delete them.
        let victim = d.path().join("victim.txt");
        std::fs::write(&victim, b"keep").unwrap();
        let meta = d.path().join("evil.snapshot");
        let doc =
            serde_json::json!({"memory_path": victim, "vmstate_path": victim, "disk_path": victim});
        std::fs::write(&meta, doc.to_string()).unwrap();
        assert!(delete(&meta, &[]).is_err());
        assert!(victim.exists() && meta.exists());
        // Not JSON at all.
        let junk = d.path().join("junk.snapshot");
        std::fs::write(&junk, b"hello").unwrap();
        assert!(delete(&junk, &[]).is_err() && junk.exists());
        // A symlink as the metadata file is not followed.
        let target = make(d.path(), "real");
        let link = d.path().join("link.snapshot");
        symlink(&target, &link).unwrap();
        assert!(delete(&link, &[]).is_err());
        assert!(target.exists());
    }

    #[test]
    fn a_symlinked_sibling_is_removed_without_touching_its_target() {
        let d = tempfile::tempdir().unwrap();
        let a = make(d.path(), "aaaa");
        let outside = d.path().join("outside.bin");
        std::fs::write(&outside, b"keep").unwrap();
        std::fs::remove_file(a.with_extension("mem")).unwrap();
        symlink(&outside, a.with_extension("mem")).unwrap();
        delete(&a, &[]).unwrap();
        assert!(outside.exists());
        assert!(!a.with_extension("mem").exists());
    }

    #[test]
    fn snapshot_roots_confine_the_delete() {
        let root = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let inside = make(root.path(), "aaaa");
        let outside = make(other.path(), "bbbb");
        let roots = vec![root.path().to_path_buf()];
        assert!(delete(&outside, &roots).is_err() && outside.exists());
        assert!(delete(&inside, &roots).unwrap().is_some());
    }
}
