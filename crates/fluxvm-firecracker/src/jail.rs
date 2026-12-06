// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The files inside a VM's jail. A jail outlives a stop, so every launch but
//! the first finds the previous one's files there.
//!
//! Nothing here writes into a file that already exists: a jail entry is often
//! a hard link to the file it was made from, and copying "over" it would
//! truncate both.

use anyhow::{Context, Result, bail};
use std::{
    fs::{self, Metadata},
    io::{ErrorKind, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use tokio::net::UnixStream;

use crate::startup;

/// The root disk's name inside a jail.
const ROOT_DISK: &str = "rootfs";
/// Beside a root disk that had to be copied into the jail: what the VM's disk
/// looked like then.
const COPY_RECORD: &str = "rootfs.copied-from";
/// Where a jail's root disk goes when the VM's disk was replaced under it.
const REPLACED_DISK: &str = "rootfs.replaced";
/// The kernel's name inside a jail.
const KERNEL: &str = "vmlinux";

/// Removes what the previous run of this jail left that would stop the next
/// one: `jailer` refuses to create device nodes and its pid file if they
/// exist, and Firecracker to bind over its sockets. Disks are not touched.
pub(crate) async fn clear_previous_run(chroot_root: &Path, exec_file_name: &Path) -> Result<()> {
    let api = chroot_root.join("run/firecracker.socket");
    let (path, _dir) = startup::connectable(&api);
    if UnixStream::connect(&path).await.is_ok() {
        bail!(
            "a Firecracker is still serving {}; stop the VM before starting it",
            api.display()
        );
    }
    // The jail belongs to the jailed uid. `remove_dir_all` and `remove_file`
    // remove a symlink planted at one of these names, not what it points to.
    for dir in ["dev", "run"] {
        ignore_missing(fs::remove_dir_all(chroot_root.join(dir)))
            .with_context(|| format!("removing the previous jail's {dir}"))?;
    }
    let pid_file = sibling(exec_file_name, ".pid");
    for file in [
        exec_file_name,
        &pid_file,
        // Placed after the jail is handed to its uid: see `place_kernel`.
        Path::new(KERNEL),
        &sibling(Path::new(KERNEL), ".new"),
        Path::new("vsock.sock"),
        Path::new("config.json"),
    ] {
        ignore_missing(fs::remove_file(chroot_root.join(file)))
            .with_context(|| format!("removing the previous jail's {}", file.display()))?;
    }
    Ok(())
}

/// Puts `src` at `dst`: a hard link (instant, no extra space, the usual case
/// of a jail on the same filesystem as `state_dir`) or else a copy. Whatever
/// was at `dst` is replaced by name, never written to; if it already is `src`,
/// nothing happens. Returns whether `dst` is a copy.
///
/// For files the guest cannot change. The root disk goes through
/// [`place_root_disk`].
pub(crate) fn link_or_copy(src: &Path, dst: &Path) -> Result<bool> {
    let source = fs::metadata(src).with_context(|| format!("reading {}", src.display()))?;
    if let Ok(held) = fs::symlink_metadata(dst)
        && same_file(&source, &held)
    {
        return Ok(false);
    }
    let staged = sibling(dst, ".new");
    ignore_missing(fs::remove_file(&staged))
        .with_context(|| format!("removing {}", staged.display()))?;
    let copied = fs::hard_link(src, &staged).is_err();
    if copied {
        fs::copy(src, &staged).with_context(|| {
            format!(
                "copying {} to {} (hardlink failed, likely a cross-device chroot_base_dir)",
                src.display(),
                staged.display()
            )
        })?;
    }
    fs::rename(&staged, dst).with_context(|| format!("moving {} into place", dst.display()))?;
    Ok(copied)
}

/// What `<chroot_root>/rootfs` is to the VM's disk.
enum Jailed {
    /// Nothing there: no launch has used this jail.
    Missing,
    /// The disk itself, by hard link.
    TheDisk,
    /// A copy, which the guest has been writing to instead of the disk.
    Copy,
    /// A link to a disk that has since been replaced under its name.
    Replaced,
}

fn jailed_disk(disk: &Path, chroot_root: &Path) -> Result<Jailed> {
    let jailed = chroot_root.join(ROOT_DISK);
    let record = chroot_root.join(COPY_RECORD);
    let held = match fs::symlink_metadata(&jailed) {
        Ok(held) => held,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Jailed::Missing),
        Err(e) => return Err(e).with_context(|| format!("reading {}", jailed.display())),
    };
    if !held.is_file() {
        bail!(
            "{} is not a regular file; refusing to use it",
            jailed.display()
        );
    }
    let source = fs::metadata(disk).with_context(|| format!("reading {}", disk.display()))?;
    if same_file(&source, &held) {
        return Ok(Jailed::TheDisk);
    }
    match fs::read_to_string(&record) {
        Ok(then) if then == identity(&source) => Ok(Jailed::Copy),
        Ok(_) => bail!(
            "{} changed after it was copied into the jail, and {} holds what the guest has written \
             since. Neither was touched: remove the jail's copy to boot from the changed disk, or \
             put the earlier disk back",
            disk.display(),
            jailed.display()
        ),
        // No record: a jail on another filesystem holds a copy (a block
        // device, or a jail from an earlier version).
        Err(e) if e.kind() == ErrorKind::NotFound && source.dev() != held.dev() => Ok(Jailed::Copy),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Jailed::Replaced),
        Err(e) => Err(e).with_context(|| format!("reading {}", record.display())),
    }
}

/// The file that holds a stopped or running VM's root disk: `disk`, unless the
/// VM was launched in a jail (`jail_path`) that could only take a copy. The
/// guest writes to that copy and `disk` stays as it was before the first boot.
///
/// The jail belongs to the jailed uid, so anything there but a regular file is
/// refused. Anything that writes beside the returned path must replace, not
/// open, what it finds there.
pub fn disk_in_use(disk: &Path, jail_path: Option<&Path>) -> Result<PathBuf> {
    let Some(chroot_root) = jail_path else {
        return Ok(disk.to_path_buf());
    };
    Ok(match jailed_disk(disk, chroot_root)? {
        Jailed::Copy => chroot_root.join(ROOT_DISK),
        Jailed::Missing | Jailed::TheDisk | Jailed::Replaced => disk.to_path_buf(),
    })
}

/// Puts the VM's writable root disk at `<chroot_root>/rootfs`.
///
/// On later launches the file there is the VM's disk: either `disk` itself, by
/// hard link, or, when the jail could only take a copy, the copy the guest has
/// been writing to. It is kept. The exception is a linked disk that was since
/// replaced under its name (a backup restore): the new one is linked, and the
/// old one kept as `rootfs.replaced`. A copied jail whose source changed is
/// refused, since either file could be the one wanted.
pub(crate) fn place_root_disk(disk: &Path, chroot_root: &Path) -> Result<()> {
    let jailed = chroot_root.join(ROOT_DISK);
    let record = chroot_root.join(COPY_RECORD);
    match jailed_disk(disk, chroot_root)? {
        Jailed::TheDisk | Jailed::Copy => Ok(()),
        Jailed::Missing => place_new_disk(disk, &jailed, &record),
        Jailed::Replaced => {
            let aside = chroot_root.join(REPLACED_DISK);
            fs::rename(&jailed, &aside)
                .with_context(|| format!("keeping the previous disk as {}", aside.display()))?;
            place_new_disk(disk, &jailed, &record)
        }
    }
}

fn place_new_disk(disk: &Path, jailed: &Path, record: &Path) -> Result<()> {
    ignore_missing(fs::remove_file(record))
        .with_context(|| format!("removing {}", record.display()))?;
    let source = fs::metadata(disk).with_context(|| format!("reading {}", disk.display()))?;
    // A block device's node is made anew on every boot, so it gets no record.
    if link_or_copy(disk, jailed)? && source.is_file() {
        write_new(record, identity(&source).as_bytes())?;
    }
    Ok(())
}

/// Puts the kernel at `<chroot_root>/vmlinux`. Call it after the jail has been
/// chowned to `uid`: a kernel is shared by many VMs, and as a hard link it has
/// one owner for all of them, who may rewrite it.
///
/// So it is linked only where the jailed uid can read it but never write it (a
/// root-owned, world-readable file). Otherwise the jail gets a copy of its own.
pub(crate) fn place_kernel(kernel: &Path, chroot_root: &Path, uid: u32, gid: u32) -> Result<()> {
    let jailed = chroot_root.join(KERNEL);
    let source = fs::metadata(kernel).with_context(|| format!("reading {}", kernel.display()))?;
    if can_be_shared(&source, uid) {
        if !link_or_copy(kernel, &jailed)? {
            return Ok(());
        }
    } else {
        let staged = sibling(&jailed, ".new");
        ignore_missing(fs::remove_file(&staged))
            .with_context(|| format!("removing {}", staged.display()))?;
        fs::copy(kernel, &staged)
            .with_context(|| format!("copying {} to {}", kernel.display(), staged.display()))?;
        fs::rename(&staged, &jailed)
            .with_context(|| format!("moving {} into place", jailed.display()))?;
    }
    // A copy is this jail's alone.
    std::os::unix::fs::lchown(&jailed, Some(uid), Some(gid))
        .with_context(|| format!("chowning {} to the jailer uid/gid", jailed.display()))
}

/// Whether the jailed `uid` can use this very file as it is, and do no more
/// than read it.
fn can_be_shared(kernel: &Metadata, uid: u32) -> bool {
    shareable(kernel.uid(), kernel.mode(), uid)
}

fn shareable(owner: u32, mode: u32, jail_uid: u32) -> bool {
    owner == 0 && owner != jail_uid && mode & 0o004 != 0 && mode & 0o022 == 0
}

/// Creates `path` with `content`, replacing whatever had the name.
pub(crate) fn write_new(path: &Path, content: &[u8]) -> Result<()> {
    ignore_missing(fs::remove_file(path))
        .with_context(|| format!("removing {}", path.display()))?;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .and_then(|mut f| f.write_all(content))
        .with_context(|| format!("writing {}", path.display()))
}

fn same_file(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}

fn identity(m: &Metadata) -> String {
    format!("{} {} {}.{}", m.ino(), m.len(), m.mtime(), m.mtime_nsec())
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn ignore_missing(result: std::io::Result<()>) -> std::io::Result<()> {
    match result {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &Path) -> String {
        fs::read_to_string(path).unwrap()
    }

    /// A second launch used to copy the disk "over" its own hard link.
    #[test]
    fn placing_a_file_on_itself_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dst) = (dir.path().join("disk"), dir.path().join("jailed"));
        fs::write(&src, "data").unwrap();
        for _ in 0..3 {
            assert!(!link_or_copy(&src, &dst).unwrap());
            assert!(!link_or_copy(&src, &src).unwrap());
            assert_eq!((read(&src), read(&dst)), ("data".into(), "data".into()));
        }
    }

    #[test]
    fn a_stale_entry_is_replaced_without_writing_into_it() {
        let dir = tempfile::tempdir().unwrap();
        let at = |n: &str| dir.path().join(n);
        fs::write(at("old-kernel"), "old").unwrap();
        fs::hard_link(at("old-kernel"), at("jailed")).unwrap();
        fs::write(at("new-kernel"), "new").unwrap();
        link_or_copy(&at("new-kernel"), &at("jailed")).unwrap();
        assert_eq!(read(&at("jailed")), "new");
        assert_eq!(read(&at("old-kernel")), "old");
    }

    #[test]
    fn a_linked_root_disk_survives_restarts_and_follows_a_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let disk = dir.path().join("root.raw");
        let jail = dir.path().join("jail");
        fs::create_dir(&jail).unwrap();
        fs::write(&disk, "first").unwrap();
        for _ in 0..3 {
            place_root_disk(&disk, &jail).unwrap();
            assert_eq!(read(&disk), "first");
            assert_eq!(read(&jail.join("rootfs")), "first");
        }
        // As a backup restore does it.
        fs::write(dir.path().join("restored"), "restored").unwrap();
        fs::rename(dir.path().join("restored"), &disk).unwrap();
        place_root_disk(&disk, &jail).unwrap();
        assert_eq!(read(&disk), "restored");
        assert_eq!(read(&jail.join("rootfs")), "restored");
        assert_eq!(read(&jail.join(REPLACED_DISK)), "first");
    }

    /// Needs a second filesystem, which `/dev/shm` is on most Linux hosts.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_copied_root_disk_keeps_the_guest_writes() {
        let dir = tempfile::tempdir().unwrap();
        let Ok(other) = tempfile::tempdir_in("/dev/shm") else {
            return;
        };
        if fs::metadata(dir.path()).unwrap().dev() == fs::metadata(other.path()).unwrap().dev() {
            return;
        }
        let disk = dir.path().join("root.raw");
        let jail = other.path();
        fs::write(&disk, "image").unwrap();
        place_root_disk(&disk, jail).unwrap();
        fs::write(jail.join("rootfs"), "image+guest").unwrap();
        place_root_disk(&disk, jail).unwrap();
        assert_eq!(read(&jail.join("rootfs")), "image+guest");
        assert_eq!(disk_in_use(&disk, Some(jail)).unwrap(), jail.join("rootfs"));
        assert_eq!(disk_in_use(&disk, None).unwrap(), disk);
        // A jail from before the record was kept.
        fs::remove_file(jail.join(COPY_RECORD)).unwrap();
        place_root_disk(&disk, jail).unwrap();
        assert_eq!(read(&jail.join("rootfs")), "image+guest");

        fs::write(
            jail.join(COPY_RECORD),
            identity(&fs::metadata(&disk).unwrap()),
        )
        .unwrap();
        fs::write(&disk, "restored backup").unwrap();
        let err = place_root_disk(&disk, jail).unwrap_err().to_string();
        assert!(err.contains("Neither was touched"), "{err}");
        assert!(disk_in_use(&disk, Some(jail)).is_err());
        assert_eq!(read(&disk), "restored backup");
        assert_eq!(read(&jail.join("rootfs")), "image+guest");
    }

    #[test]
    fn the_disk_itself_is_in_use_unless_the_jail_holds_a_copy() {
        let dir = tempfile::tempdir().unwrap();
        let disk = dir.path().join("root.raw");
        let jail = dir.path().join("jail");
        fs::create_dir(&jail).unwrap();
        fs::write(&disk, "data").unwrap();
        assert_eq!(disk_in_use(&disk, Some(&jail)).unwrap(), disk);
        place_root_disk(&disk, &jail).unwrap();
        assert_eq!(disk_in_use(&disk, Some(&jail)).unwrap(), disk);
        // What a compromised VMM could leave for a reader running as root.
        fs::remove_file(jail.join("rootfs")).unwrap();
        std::os::unix::fs::symlink("/etc/passwd", jail.join("rootfs")).unwrap();
        assert!(disk_in_use(&disk, Some(&jail)).is_err());
    }

    #[tokio::test]
    async fn the_previous_run_is_cleared_but_not_its_disk() {
        let dir = tempfile::tempdir().unwrap();
        let jail = dir.path().join("root");
        let outside = dir.path().join("outside");
        for d in [&jail.join("dev/net"), &outside] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(jail.join("dev/net/tun"), "").unwrap();
        fs::write(jail.join("firecracker.pid"), "1").unwrap();
        fs::write(outside.join("firecracker.socket"), "host file").unwrap();
        std::os::unix::fs::symlink(&outside, jail.join("run")).unwrap();
        fs::write(jail.join("rootfs"), "data").unwrap();
        clear_previous_run(&jail, Path::new("firecracker"))
            .await
            .unwrap();
        assert!(!jail.join("dev").exists());
        assert!(!jail.join("firecracker.pid").exists());
        assert!(fs::symlink_metadata(jail.join("run")).is_err());
        assert_eq!(read(&outside.join("firecracker.socket")), "host file");
        assert_eq!(read(&jail.join("rootfs")), "data");
    }

    #[tokio::test]
    async fn a_jail_still_being_served_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("run")).unwrap();
        fs::create_dir_all(dir.path().join("dev")).unwrap();
        let _live =
            tokio::net::UnixListener::bind(dir.path().join("run/firecracker.socket")).unwrap();
        let err = clear_previous_run(dir.path(), Path::new("firecracker"))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("still serving"), "{err}");
        assert!(dir.path().join("dev").exists());
    }

    #[test]
    fn only_a_root_owned_read_only_kernel_is_shared() {
        assert!(shareable(0, 0o100644, 123));
        assert!(shareable(0, 0o100444, 123));
        for (owner, mode, jail_uid) in [
            // Chowned to a jail by an earlier version, or someone's own file.
            (123, 0o100644, 123),
            (1000, 0o100644, 123),
            // Unreadable to the jail as it is.
            (0, 0o100600, 123),
            (0, 0o100666, 123),
            (0, 0o100664, 123),
            (0, 0o100644, 0),
        ] {
            assert!(
                !shareable(owner, mode, jail_uid),
                "{owner} {mode:o} {jail_uid}"
            );
        }
    }

    /// Run unprivileged the kernel here is not root's, so it must be copied.
    #[test]
    fn a_kernel_the_jail_could_rewrite_is_copied() {
        let dir = tempfile::tempdir().unwrap();
        let (kernel, jail) = (dir.path().join("vmlinux-1"), dir.path().join("jail"));
        fs::create_dir(&jail).unwrap();
        fs::write(&kernel, "kernel").unwrap();
        let me = fs::metadata(&kernel).unwrap();
        place_kernel(&kernel, &jail, me.uid(), me.gid()).unwrap();
        let placed = fs::metadata(jail.join(KERNEL)).unwrap();
        if me.uid() != 0 || me.uid() == placed.uid() {
            assert_ne!(placed.ino(), me.ino());
        }
        assert_eq!(read(&jail.join(KERNEL)), "kernel");
    }
}
