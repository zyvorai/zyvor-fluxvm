// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Files that hold cloud-init content or create requests (which carry guest secrets such as CA private keys) are owner-only.
//! They are created that way, never restricted after their contents are written.
//!
//! A VM's workspace (`instances/<id>`) is `0711` instead of `0700`: a jailed VMM, a sandbox user or a node agent running as
//! another user opens the disk and sockets in it by path, but nobody else can list it, and the secret files in it are `0600`.

use crate::config::Config;
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

/// State files holding create requests, directly under the state dir.
const STATE_FILES: &[&str] = &[
    "vms.json",
    "vms.json.tmp",
    "pools.json",
    "pools.json.tmp",
    "vm-templates.json",
    "vm-templates.json.tmp",
    "fleet-tenancy.json",
    "fleet-tenancy.json.tmp",
];

/// Directories under the state dir that only FluxVM reads, private as a whole.
const PRIVATE_DIRS: &[&str] = &["backups", "branches", "idempotency", "migration-receivers"];

/// Files in a VM workspace that hold cloud-init content, the create request, or what the guest printed while applying it.
const WORKSPACE_FILES: &[&str] = &[
    "user-data",
    "meta-data",
    "network-config",
    "seed.img",
    "seed.img.iso",
    "console.log",
    "firecracker.json",
    "fluxvm-boot.json",
];

/// Directories in a VM workspace that hold copies of the above.
const WORKSPACE_DIRS: &[&str] = &["snapshots", "seed-src", "seed-build", "reseed", "rekey"];

/// A new, empty `0600` file at `path`. Whatever was there is replaced by name, not written to, so neither its mode nor a
/// hard or symbolic link carries over.
pub fn create(path: &Path) -> io::Result<fs::File> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// [`fs::write`], into a `0600` file.
pub fn write(path: &Path, bytes: impl AsRef<[u8]>) -> io::Result<()> {
    create(path)?.write_all(bytes.as_ref())
}

/// [`fs::copy`], into a `0600` file whatever the source's mode is.
pub fn copy(from: &Path, to: &Path) -> io::Result<u64> {
    let mut src = fs::File::open(from)?;
    io::copy(&mut src, &mut create(to)?)
}

/// Removes the group and other bits in `strip` from `path`, if it has any. Never adds a permission.
fn strip(path: &Path, strip: u32) -> io::Result<()> {
    let mode = fs::metadata(path)?.permissions().mode() & 0o7777;
    if mode & strip != 0 {
        fs::set_permissions(path, fs::Permissions::from_mode(mode & !strip))?;
    }
    Ok(())
}

fn leaf_dir(path: &Path, mode: u32) -> io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    match fs::DirBuilder::new().mode(mode).create(path) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && path.is_dir() => {
            strip(path, 0o777 & !mode)
        }
        other => other,
    }
}

/// Creates `path` as a `0700` directory, or restricts it if it exists. Missing parents get the default mode.
pub fn create_dir(path: &Path) -> io::Result<()> {
    leaf_dir(path, 0o700)
}

/// Creates a VM workspace: others may pass through it to a path they know, but not list it.
pub fn create_workspace(path: &Path) -> io::Result<()> {
    leaf_dir(path, 0o711)
}

/// [`strip`] for what an earlier version left behind: symbolic links are not followed, a missing path is fine, and a
/// failure is collected rather than stopping the daemon.
fn tighten(path: &Path, bits: u32, want_dir: bool, failed: &mut Failed) {
    let kind = match fs::symlink_metadata(path) {
        Ok(m) => m.file_type(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return,
        Err(e) => return failed.push((path.to_path_buf(), e)),
    };
    if (want_dir && !kind.is_dir()) || (!want_dir && !kind.is_file()) {
        return;
    }
    if let Err(e) = strip(path, bits) {
        failed.push((path.to_path_buf(), e));
    }
}

/// Paths that could not be restricted, and why.
pub type Failed = Vec<(PathBuf, io::Error)>;

fn subdirs(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
}

/// Restricts the secret-bearing files and directories already on disk. Run when the daemon starts.
#[must_use]
pub fn tighten_state(cfg: &Config) -> Failed {
    let state = &cfg.state_dir;
    let mut failed = Vec::new();
    for name in STATE_FILES {
        tighten(&state.join(name), 0o077, false, &mut failed);
    }
    for name in PRIVATE_DIRS {
        tighten(&state.join(name), 0o077, true, &mut failed);
    }
    tighten(&cfg.hibernation_dir(), 0o077, true, &mut failed);
    tighten(&cfg.diagnostics_dir(), 0o077, true, &mut failed);
    for template in subdirs(&state.join("templates")) {
        tighten(&template.join("spec.json"), 0o077, false, &mut failed);
    }
    for workspace in subdirs(&state.join("instances")) {
        tighten(&workspace, 0o066, true, &mut failed);
        for name in WORKSPACE_FILES {
            tighten(&workspace.join(name), 0o077, false, &mut failed);
        }
        for name in WORKSPACE_DIRS {
            tighten(&workspace.join(name), 0o077, true, &mut failed);
        }
    }
    failed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn world_readable(path: &Path) {
        fs::write(path, b"secret").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
    }

    #[test]
    fn writes_and_copies_are_owner_only_and_replace_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("old");
        world_readable(&old);
        let link = dir.path().join("link");
        fs::hard_link(&old, &link).unwrap();

        write(&old, b"new").unwrap();
        assert_eq!(mode(&old), 0o600);
        assert_eq!(fs::read(&link).unwrap(), b"secret");

        let copied = dir.path().join("copy");
        world_readable(&copied);
        copy(&link, &copied).unwrap();
        assert_eq!(mode(&copied), 0o600);
        assert_eq!(fs::read(&copied).unwrap(), b"secret");
    }

    #[test]
    fn directories_are_private_and_parents_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("p");
        fs::create_dir(&parent).unwrap();
        let before = mode(&parent);
        create_dir(&parent.join("private")).unwrap();
        create_workspace(&parent.join("ws")).unwrap();
        assert_eq!(mode(&parent), before);
        assert_eq!(mode(&parent.join("private")) & 0o077, 0);
        assert_eq!(mode(&parent.join("ws")) & 0o066, 0);

        fs::set_permissions(parent.join("ws"), fs::Permissions::from_mode(0o755)).unwrap();
        create_workspace(&parent.join("ws")).unwrap();
        assert_eq!(mode(&parent.join("ws")), 0o711);
    }

    #[test]
    fn tightening_restricts_secrets_and_leaves_disks_and_links() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config {
            state_dir: dir.path().to_path_buf(),
            ..Config::default()
        };
        let ws = cfg.state_dir.join("instances/a");
        fs::create_dir_all(ws.join("snapshots")).unwrap();
        fs::set_permissions(&ws, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(ws.join("snapshots"), fs::Permissions::from_mode(0o755)).unwrap();
        let secrets = [
            cfg.state_dir.join("vms.json"),
            ws.join("user-data"),
            ws.join("seed.img"),
        ];
        secrets.iter().for_each(|p| world_readable(p));
        let disk = ws.join("root.qcow2");
        world_readable(&disk);
        std::os::unix::fs::symlink(&disk, ws.join("meta-data")).unwrap();

        assert!(tighten_state(&cfg).is_empty());

        for p in &secrets {
            assert_eq!(mode(p), 0o600, "{}", p.display());
        }
        assert_eq!(mode(&ws), 0o711);
        assert_eq!(mode(&ws.join("snapshots")), 0o700);
        assert_eq!(mode(&disk), 0o644);
    }
}
