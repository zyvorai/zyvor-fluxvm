// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Files that hold cloud-init content or create requests (which carry guest secrets such as CA private keys) are owner-only.
//! They are created that way, never restricted after their contents are written.
//!
//! A VM's workspace (`instances/<id>`) is `0711` instead of `0700`: a jailed VMM, a sandbox user or a node agent running as
//! another user opens the disk and sockets in it by path, but nobody else can list it, and the secret files in it are `0600`.
//!
//! Disk images hold everything the guest has (its cloud-init cache too), so they lose the group and other bits. Where a file
//! carries a POSIX access ACL (a node agent granted through a default ACL on the directory), the group bits are the ACL mask:
//! they are kept, with `r`, and only the others bits go. Unix sockets (the VNC display has no password) lose only the others
//! bits, which leaves the mask and a node agent's grant as they were.

use crate::config::Config;
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt, PermissionsExt},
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
const WORKSPACE_DIRS: &[&str] = &[
    "snapshots",
    "seed-src",
    "seed-build",
    "reseed",
    "rekey",
    "tpm",
];

/// Extensions of the disk images in a workspace and among the clone bases.
const DISK_EXTENSIONS: &[&str] = &["qcow2", "raw", "img", "ext4"];

/// Disk images with no such extension: EFI variables, and the replaced root disk a restore keeps.
const DISK_NAMES: &[&str] = &["ovmf_vars.fd", "rootfs", "rootfs.replaced"];

/// Unix sockets in a VM workspace that give control of the guest to whoever connects.
const GUEST_SOCKETS: &[&str] = &["vnc.sock", "serial.sock", "qmp.sock"];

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

#[cfg(target_os = "linux")]
fn has_acl(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: both names are NUL-terminated, and a zero size asks only for the length.
    // The attribute exists only when the ACL says more than the mode does.
    let len = unsafe {
        libc::getxattr(
            path.as_ptr(),
            c"system.posix_acl_access".as_ptr(),
            std::ptr::null_mut(),
            0,
        )
    };
    len > 0
}

#[cfg(not(target_os = "linux"))]
fn has_acl(_: &Path) -> bool {
    false
}

/// Takes a disk image away from other users (see the module docs for what an ACL changes). Anything but a regular file is
/// left alone: a link or a block device is not FluxVM's to change.
pub fn restrict_disk(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() {
        return Ok(());
    }
    let mode = meta.permissions().mode() & 0o7777;
    let want = if has_acl(path) {
        (mode & !0o007) | 0o040
    } else {
        mode & !0o077
    };
    if want != mode {
        fs::set_permissions(path, fs::Permissions::from_mode(want))?;
    }
    Ok(())
}

/// Takes a guest control socket away from other users, whatever the VMM's umask was.
pub fn restrict_socket(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path)?.file_type().is_socket() {
        strip(path, 0o007)?;
    }
    Ok(())
}

/// [`restrict_disk`] for every disk image directly in `dir`.
fn tighten_disks(dir: &Path, failed: &mut Failed) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let disk = DISK_NAMES.contains(&&*name)
            || (path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| DISK_EXTENSIONS.contains(&e))
                && !WORKSPACE_FILES.contains(&&*name));
        if disk && let Err(e) = restrict_disk(&path) {
            failed.push((path, e));
        }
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

/// Restricts the secret-bearing files, disk images, guest sockets and directories already on disk. Run when the daemon starts.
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
        tighten_disks(&workspace, &mut failed);
        tighten_disks(&workspace.join("disks"), &mut failed);
        for name in GUEST_SOCKETS {
            let socket = workspace.join(name);
            match restrict_socket(&socket) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => failed.push((socket, e)),
                _ => {}
            }
        }
    }
    let clones = state.join("images/clones");
    tighten_disks(&clones, &mut failed);
    // A macOS clone base is a directory of its own.
    for base in subdirs(&clones) {
        tighten_disks(&base, &mut failed);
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
    fn tightening_restricts_secrets_and_disks_and_leaves_links() {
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
        fs::create_dir_all(ws.join("disks")).unwrap();
        fs::create_dir_all(cfg.state_dir.join("images/clones")).unwrap();
        let disks = [
            ws.join("root.qcow2"),
            ws.join("disks/data.qcow2"),
            ws.join("ovmf_vars.fd"),
            cfg.state_dir.join("images/clones/base.raw"),
        ];
        disks.iter().for_each(|p| world_readable(p));
        // A link out of the workspace is someone else's file: neither followed nor changed.
        let theirs = dir.path().join("theirs.qcow2");
        world_readable(&theirs);
        std::os::unix::fs::symlink(&theirs, ws.join("disks/theirs.qcow2")).unwrap();
        std::os::unix::fs::symlink(&theirs, ws.join("meta-data")).unwrap();

        assert!(tighten_state(&cfg).is_empty());

        for p in &secrets {
            assert_eq!(mode(p), 0o600, "{}", p.display());
        }
        assert_eq!(mode(&ws), 0o711);
        assert_eq!(mode(&ws.join("snapshots")), 0o700);
        for p in &disks {
            assert_eq!(mode(p), 0o600, "{}", p.display());
        }
        assert_eq!(mode(&theirs), 0o644);
    }

    /// The VNC display has no password, so connecting to its socket (which needs write) is the whole of the access control.
    #[test]
    fn a_guest_socket_loses_the_others_bits_and_keeps_the_group_ones() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config {
            state_dir: dir.path().to_path_buf(),
            ..Config::default()
        };
        let ws = cfg.state_dir.join("instances/a");
        fs::create_dir_all(&ws).unwrap();
        let socket = ws.join("vnc.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        // What a VMM started with umask 000 leaves.
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o777)).unwrap();

        assert!(tighten_state(&cfg).is_empty());

        assert_eq!(mode(&socket), 0o770);
    }

    /// A node agent reads disks as its own user through a named ACL entry, which the mask (the group bits) limits.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_disk_with_an_acl_keeps_the_mask_that_lets_the_named_user_read() {
        use std::os::unix::ffi::OsStrExt;
        const NODE_AGENT: u32 = 65532;
        // `user::rw-,user:65532:rw-,group::r--,mask::<mask>,other::r--` as the kernel stores it.
        let set_acl = |path: &Path, mask: u16| {
            let mut acl = 2u32.to_le_bytes().to_vec();
            for (tag, perm, id) in [
                (0x01u16, 6u16, u32::MAX),
                (0x02, 6, NODE_AGENT),
                (0x04, 4, u32::MAX),
                (0x10, mask, u32::MAX),
                (0x20, 4, u32::MAX),
            ] {
                acl.extend(tag.to_le_bytes());
                acl.extend(perm.to_le_bytes());
                acl.extend(id.to_le_bytes());
            }
            let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
            // SAFETY: the names are NUL-terminated and `acl` is `acl.len()` bytes long.
            let rc = unsafe {
                libc::setxattr(
                    path.as_ptr(),
                    c"system.posix_acl_access".as_ptr(),
                    acl.as_ptr().cast(),
                    acl.len(),
                    0,
                )
            };
            assert_eq!(rc, 0, "{}", io::Error::last_os_error());
        };
        let dir = tempfile::tempdir().unwrap();
        let disk = dir.path().join("root.qcow2");
        for (mask, want) in [(6, 0o660), (4, 0o640), (0, 0o640)] {
            world_readable(&disk);
            set_acl(&disk, mask);
            restrict_disk(&disk).unwrap();
            assert_eq!(mode(&disk), want, "mask {mask}");
            assert!(has_acl(&disk));
        }
    }
}
