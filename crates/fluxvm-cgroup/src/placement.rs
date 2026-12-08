// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Putting a process in its cgroup before it allocates anything. cgroup v2
//! charges a page to the cgroup that first touched it and never moves the
//! charge, so moving a running VMM leaves its memory behind.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{CgroupError, CgroupPath, Result};

/// Makes `cmd`'s child move itself into the cgroup `dir` between fork and exec.
///
/// `Err` means `dir/cgroup.procs` cannot be opened and `cmd` is unchanged. A
/// move the kernel refuses in the child does not stop the exec: check
/// `cgroup.procs` after the spawn.
pub fn join_before_exec(cmd: &mut Command, dir: &Path) -> Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;

    let path = dir.join("cgroup.procs");
    let procs = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .map_err(|source| CgroupError::WriteFailed { path, source })?;
    // SAFETY: only write(2), which is async-signal-safe, on a descriptor the
    // closure owns. Writing "0" moves the writing process.
    unsafe {
        cmd.pre_exec(move || {
            let _ = libc::write(procs.as_raw_fd(), b"0".as_ptr().cast(), 1);
            Ok(())
        });
    }
    Ok(())
}

/// A VM scope made ahead of its VMM. Dropping it removes the directory, which
/// the kernel allows only while no process is in it; [`PendingScope::keep`]
/// once the VM record owns it.
#[derive(Debug)]
pub struct PendingScope {
    path: PathBuf,
    keep: bool,
}

impl PendingScope {
    /// Create `fluxvm.slice/{id}.scope`.
    pub fn create(id: &str) -> Result<Self> {
        Self::at(CgroupPath::for_vm(id).path().to_path_buf())
    }

    fn at(path: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&path).map_err(|source| CgroupError::WriteFailed {
            path: path.clone(),
            source,
        })?;
        Ok(Self { path, keep: false })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn keep(mut self) {
        self.keep = true;
    }
}

impl Drop for PendingScope {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_dir(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn child_joins_before_the_program_runs() {
        let dir = tempfile::tempdir().unwrap();
        let procs = dir.path().join("cgroup.procs");
        std::fs::write(&procs, "").unwrap();
        let mut cmd = Command::new("cat");
        cmd.arg(&procs);
        join_before_exec(&mut cmd, dir.path()).unwrap();
        // The program itself reads what was written ahead of its exec.
        assert_eq!(cmd.output().unwrap().stdout, b"0");
    }

    #[test]
    fn a_missing_cgroup_leaves_the_command_usable() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("true");
        assert!(join_before_exec(&mut cmd, &dir.path().join("gone")).is_err());
        assert!(cmd.status().unwrap().success());
    }

    #[test]
    fn an_unused_scope_is_removed_and_a_kept_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.scope");
        drop(PendingScope::at(path.clone()).unwrap());
        assert!(!path.exists());
        PendingScope::at(path.clone()).unwrap().keep();
        assert!(path.exists());
    }
}
