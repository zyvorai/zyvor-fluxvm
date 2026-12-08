// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Against the kernel's cgroup v2. Needs Linux, root and the memory controller
//! at the cgroup root, so ignored by default:
//! `sudo cargo test -p fluxvm-cgroup --test real_cgroup -- --ignored`
#![cfg(target_os = "linux")]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use fluxvm_cgroup::{CgroupManager, join_before_exec};

const BUFFER: u64 = 64 * 1024 * 1024;

struct Scope(PathBuf);

impl Scope {
    fn new(name: &str) -> Self {
        std::fs::write("/sys/fs/cgroup/cgroup.subtree_control", "+memory").unwrap();
        let path = PathBuf::from(format!(
            "/sys/fs/cgroup/fluxvm-test-{name}-{}",
            std::process::id()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn current(&self) -> u64 {
        CgroupManager::from_path(self.0.clone())
            .unwrap()
            .memory()
            .get_current()
            .unwrap()
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}

struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `dd` keeps one `BUFFER`-sized block resident for as long as it runs.
fn allocator() -> Command {
    let mut cmd = Command::new("dd");
    cmd.args(["if=/dev/zero", "of=/dev/null"])
        .arg(format!("bs={BUFFER}"))
        .stderr(Stdio::null());
    cmd
}

fn rss(pid: u32) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let line = status.lines().find(|l| l.starts_with("VmRSS:")).unwrap();
    line.split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<u64>()
        .unwrap()
        * 1024
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn members(dir: &Path) -> String {
    std::fs::read_to_string(dir.join("cgroup.procs")).unwrap()
}

#[test]
#[ignore = "needs root and cgroup v2"]
fn memory_is_charged_to_the_scope_joined_before_exec() {
    let scope = Scope::new("before");
    let mut cmd = allocator();
    join_before_exec(&mut cmd, &scope.0).unwrap();
    let child = Killed(cmd.spawn().unwrap());
    let pid = child.0.id();
    assert!(members(&scope.0).lines().any(|l| l == pid.to_string()));
    wait_until("the buffer", || rss(pid) >= BUFFER);
    wait_until("the charge", || scope.current() >= BUFFER);
}

/// The kernel behaviour this exists for: a late move leaves the charge behind.
#[test]
#[ignore = "needs root and cgroup v2"]
fn memory_does_not_follow_a_process_moved_after_it_allocated() {
    let scope = Scope::new("after");
    let child = Killed(allocator().spawn().unwrap());
    let pid = child.0.id();
    wait_until("the buffer", || rss(pid) >= BUFFER);
    std::fs::write(scope.0.join("cgroup.procs"), pid.to_string()).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    assert!(scope.current() < BUFFER / 2, "{}", scope.current());
}

#[test]
#[ignore = "needs root and cgroup v2"]
fn a_limit_set_before_exec_covers_the_first_allocation() {
    let scope = Scope::new("limit");
    std::fs::write(scope.0.join("memory.max"), (BUFFER / 4).to_string()).unwrap();
    // Without this, a host with swap pages the buffer out instead.
    let _ = std::fs::write(scope.0.join("memory.swap.max"), "0");
    let mut cmd = allocator();
    cmd.arg("count=4");
    join_before_exec(&mut cmd, &scope.0).unwrap();
    let status = cmd.status().unwrap();
    assert!(!status.success(), "{status}");
}
