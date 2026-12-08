// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! One lifecycle operation at a time per VM.
//!
//! Start, stop, restore and delete each read the record, act on the VMM, its
//! sockets and its network, then write the record back. Two at once launch a
//! second VMM over the first one's files, and the loser's cleanup removes what
//! the winner is using. The lock is a `flock` on a file under the state
//! directory, so it also holds between the daemon and a `fluxctl` that manages
//! the same state itself.
//!
//! A create holds it from before its record exists until the VM is running or
//! failed, so a delete or stop cannot act on a half-made VM.
//!
//! It is not reentrant: code holding it calls the `*_locked` variants, and
//! drops it before anything that may resume the VM (such as a guest exec).

use anyhow::{Context, Result};
use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

const RETRY: Duration = Duration::from_millis(25);

/// Held for the length of one lifecycle operation.
#[derive(Debug)]
pub(crate) struct VmLock {
    file: File,
    path: PathBuf,
}

impl VmLock {
    /// Removes the lock file of a VM that no longer exists, while still holding
    /// it. A waiter notices the file is gone and locks a new one.
    pub(crate) fn remove(self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl Drop for VmLock {
    fn drop(&mut self) {
        // Closing is not enough while a child forked by another thread still
        // holds a copy of the descriptor, before its `exec`.
        // SAFETY: `file` owns an open descriptor for the duration of the call.
        unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
    }
}

fn try_acquire(path: &Path) -> Result<Option<VmLock>> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    // SAFETY: `file` owns an open descriptor for the duration of the call.
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        let e = std::io::Error::last_os_error();
        if e.kind() == std::io::ErrorKind::WouldBlock {
            return Ok(None);
        }
        return Err(e).with_context(|| format!("locking {}", path.display()));
    }
    let lock = VmLock {
        file,
        path: path.to_path_buf(),
    };
    // Locked a file a delete has since removed: the next try makes a new one.
    let current = fs::metadata(path).is_ok_and(|on_disk| {
        lock.file
            .metadata()
            .is_ok_and(|held| held.ino() == on_disk.ino())
    });
    Ok(current.then_some(lock))
}

fn lock_path(state_dir: &Path, id: Uuid) -> Result<PathBuf> {
    let dir = state_dir.join("vm-locks");
    fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir.join(format!("{id}.lock")))
}

/// True while a lifecycle operation, in this or another process, runs on `id`.
pub(crate) fn is_held(state_dir: &Path, id: Uuid) -> Result<bool> {
    Ok(try_acquire(&lock_path(state_dir, id)?)?.is_none())
}

/// Waits until no other lifecycle operation runs on `id`.
pub(crate) async fn acquire(state_dir: &Path, id: Uuid) -> Result<VmLock> {
    let path = lock_path(state_dir, id)?;
    loop {
        if let Some(lock) = try_acquire(&path)? {
            return Ok(lock);
        }
        tokio::time::sleep(RETRY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn one_holder_per_vm_also_across_a_removal() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let held = acquire(dir.path(), a).await.unwrap();
        let _other = acquire(dir.path(), b).await.unwrap();
        let wait = Duration::from_millis(100);
        assert!(
            tokio::time::timeout(wait, acquire(dir.path(), a))
                .await
                .is_err()
        );
        let state = dir.path().to_path_buf();
        let waiter = tokio::spawn(async move { acquire(&state, a).await });
        held.remove();
        let second = waiter.await.unwrap().unwrap();
        assert!(second.path.exists());
        assert!(
            tokio::time::timeout(wait, acquire(dir.path(), a))
                .await
                .is_err()
        );
    }
}
