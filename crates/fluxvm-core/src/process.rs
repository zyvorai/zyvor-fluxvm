// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use crate::backend::{LaunchContext, path_arg};
use crate::config::Config;
use anyhow::{Context, Result, bail};
use std::{
    fs::OpenOptions, os::unix::fs::OpenOptionsExt, path::Path, process::Stdio, time::Duration,
};
use tokio::process::{Child, Command};

/// How long `wait_for_socket_ready` waits for a sidecar's listening socket
/// (`swtpm`, and formerly this crate's own copy of the wait used by
/// `fluxvm-qemu`'s `virtiofsd` spawn loop) to appear before giving up.
const SIDECAR_SOCKET_TIMEOUT: Duration = Duration::from_secs(15);

const LOG_TAIL: u64 = 2048;

/// Length of `log` now, so that an error can quote what this launch wrote.
pub fn log_len(log: &Path) -> u64 {
    std::fs::metadata(log).map(|m| m.len()).unwrap_or(0)
}

/// The last lines written to `log` after `start`, as a suffix for an error.
pub fn log_tail(log: &Path, start: u64) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let read = || -> std::io::Result<Vec<u8>> {
        let mut file = std::fs::File::open(log)?;
        let end = file.metadata()?.len();
        file.seek(SeekFrom::Start(start.max(end.saturating_sub(LOG_TAIL))))?;
        let mut bytes = Vec::new();
        file.take(LOG_TAIL).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let bytes = read().unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.is_empty() {
        return String::new();
    }
    format!(":\n{}", lines[lines.len().saturating_sub(6)..].join("\n"))
}

/// Waits for a just-spawned VMM to report itself started (`ready`) while
/// watching the process. A pid alone says nothing: a VMM that cannot set up a
/// device or a port forward exits after it was spawned. On `Err` the process is
/// gone and the message quotes what this launch wrote to `log` after
/// `log_start`.
pub async fn wait_for_vmm(
    child: &mut Child,
    what: &str,
    ready: impl std::future::Future<Output = Result<()>>,
    log: &Path,
    log_start: u64,
    timeout: Duration,
) -> Result<()> {
    // How long a process that broke off the conversation gets to finish exiting.
    const EXIT_GRACE: Duration = Duration::from_secs(2);
    let ready = tokio::time::timeout(timeout, ready);
    let answer = tokio::select! {
        biased;
        status = child.wait() => Err(status),
        answer = ready => Ok(answer),
    };
    let (exited, failure) = match answer {
        Err(status) => (Some(status?), None),
        Ok(Ok(Ok(()))) => (child.try_wait()?, None),
        Ok(Ok(Err(e))) => (
            tokio::time::timeout(EXIT_GRACE, child.wait())
                .await
                .ok()
                .transpose()?,
            Some(e),
        ),
        Ok(Err(_)) => (
            child.try_wait()?,
            Some(anyhow::anyhow!("no answer within {timeout:?}")),
        ),
    };
    let tail = || log_tail(log, log_start);
    if let Some(status) = exited {
        bail!(
            "{what} exited during startup ({status}); see {}{}",
            log.display(),
            tail()
        );
    }
    if let Some(e) = failure {
        let _ = child.kill().await;
        bail!(
            "{what} did not start and was killed: {e:#}; see {}{}",
            log.display(),
            tail()
        );
    }
    Ok(())
}

/// `tokio::time::sleep` for crates that don't depend on tokio themselves.
pub async fn delay(duration: Duration) {
    tokio::time::sleep(duration).await;
}

/// How long writing (or loading) a paused guest's memory may take. Minutes on
/// a slow or busy disk; giving up early does not stop the VMM, it only leaves
/// nobody to resume it.
pub fn snapshot_write_timeout(memory_mib: u64) -> Duration {
    Duration::from_secs(600 + memory_mib / 8)
}

/// `Command::output` with a short retry on Linux ETXTBSY (os error 26).
/// Freshly written shell-script fixtures on GitHub-hosted runners can race
/// the first exec against a still-busy text inode; one or two retries clear it.
async fn command_output_retry_etxtbsy(
    program: &str,
    args: &[String],
) -> std::io::Result<std::process::Output> {
    const ATTEMPTS: u32 = 5;
    let mut last = None;
    for attempt in 0..ATTEMPTS {
        match Command::new(program).args(args).output().await {
            Ok(out) => return Ok(out),
            Err(e) if e.raw_os_error() == Some(26) && attempt + 1 < ATTEMPTS => {
                tokio::time::sleep(Duration::from_millis(25 * (attempt as u64 + 1))).await;
                last = Some(e);
            }
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| std::io::Error::from_raw_os_error(26)))
}

pub async fn run_checked(program: &str, args: &[String]) -> Result<()> {
    let out = command_output_retry_etxtbsy(program, args)
        .await
        .with_context(|| format!("starting {program}"))?;
    if !out.status.success() {
        bail!(
            "{} failed ({}): {}",
            program,
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(())
}

/// Like `run_checked`, but bounded — used for calls to a VMM's own control
/// CLI (e.g. `ch-remote`), where a wedged VMM must not hang the caller
/// forever.
pub async fn run_checked_timeout(
    program: &str,
    args: &[String],
    timeout: std::time::Duration,
) -> Result<()> {
    tokio::time::timeout(timeout, run_checked(program, args))
        .await
        .with_context(|| format!("{program} timed out after {timeout:?}"))?
}

pub async fn output_checked(program: &str, args: &[String]) -> Result<String> {
    let out = command_output_retry_etxtbsy(program, args)
        .await
        .with_context(|| format!("starting {program}"))?;
    if !out.status.success() {
        bail!(
            "{} failed: {}",
            program,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Like `output_checked`, but bounded — same rationale as
/// `run_checked_timeout`: a call that both needs a VMM control CLI's
/// stdout *and* can't risk hanging forever against a wedged VMM (e.g.
/// `ch-remote info`, read before a resize to learn the VM's current live
/// vCPU/memory count).
pub async fn output_checked_timeout(
    program: &str,
    args: &[String],
    timeout: std::time::Duration,
) -> Result<String> {
    tokio::time::timeout(timeout, output_checked(program, args))
        .await
        .with_context(|| format!("{program} timed out after {timeout:?}"))?
}

/// When `netns` is `Some`, rewrites `(program, args)` into `("ip", ["netns",
/// "exec", netns, program, ...args])` so the eventual `spawn_logged` call
/// launches the VMM (or, for a jailed Firecracker VM, `jailer` — `ip netns
/// exec` + `setns()` + `exec()` compose fine, the whole process tree stays
/// in the namespace across jailer's own exec into Firecracker) inside that
/// network namespace instead of the host's default one. A no-op passthrough
/// when `netns` is `None`, so every backend can call this unconditionally.
pub fn netns_wrap(netns: Option<&str>, program: &str, args: &[String]) -> (String, Vec<String>) {
    match netns {
        Some(ns) => {
            let mut wrapped = vec![
                "netns".to_string(),
                "exec".to_string(),
                ns.to_string(),
                program.to_string(),
            ];
            wrapped.extend(args.iter().cloned());
            ("ip".to_string(), wrapped)
        }
        None => (program.to_string(), args.to_vec()),
    }
}

pub async fn spawn_logged(program: &str, args: &[String], log: &Path) -> Result<Child> {
    spawn_logged_with_env(program, args, log, &[]).await
}

/// Has the child join the VM's cgroup before exec, so that everything it
/// allocates is charged there. Best-effort like the rest of cgroup setup: a VM
/// still starts without one, and the scheduler warns.
fn join_cgroup(cmd: &mut Command, cgroup: Option<&Path>) {
    if let Some(dir) = cgroup {
        let _ = fluxvm_cgroup::join_before_exec(cmd.as_std_mut(), dir);
    }
}

/// Spawn a QEMU or Cloud Hypervisor process.
///
/// `netns` joins that network namespace in the child, then drops capabilities
/// (`FLUXVM_VMM_CAPS`, off by default) and installs the seccomp allowlist, so
/// both cover the VMM and not an `ip` wrapper. The API process is never
/// restricted. The settings are captured here because reading the environment
/// is not safe inside `pre_exec`.
/// `cgroup` is joined first (see `join_cgroup`).
pub async fn spawn_vmm(
    program: &str,
    args: &[String],
    log: &Path,
    netns: Option<&str>,
    cgroup: Option<&Path>,
) -> Result<Child> {
    let caps = crate::vmm_caps::from_env()?;
    spawn_vmm_with_caps(program, args, log, netns, cgroup, caps).await
}

pub(crate) async fn spawn_vmm_with_caps(
    program: &str,
    args: &[String],
    log: &Path,
    netns: Option<&str>,
    cgroup: Option<&Path>,
    caps: crate::vmm_caps::VmmCaps,
) -> Result<Child> {
    // A guest console can echo what cloud-init was given.
    let stdout = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(log)?;
    let stderr = stdout.try_clone()?;
    let mode = crate::vmm_seccomp::mode_from_env();
    let netns_file = match netns {
        Some(name) => Some(open_netns(name)?),
        None => None,
    };
    let netns_fd = netns_file.as_ref().map(|file| {
        use std::os::unix::io::AsRawFd;
        file.as_raw_fd()
    });
    let install = mode != crate::policy::VmmSeccompMode::Off;
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .process_group(0);
    join_cgroup(&mut cmd, cgroup);
    if netns_fd.is_some() || install || caps != crate::vmm_caps::VmmCaps::Inherit {
        // SAFETY: pre_exec runs in the forked child. setns, the capability
        // drop and the filter installer do not allocate. The netns file stays open until spawn
        // returns, which is after the child has called setns.
        unsafe {
            cmd.pre_exec(move || {
                if let Some(fd) = netns_fd {
                    enter_netns(fd)?;
                }
                // After setns, which needs CAP_SYS_ADMIN.
                if let crate::vmm_caps::VmmCaps::Keep(keep) = caps {
                    crate::vmm_caps::restrict(keep)?;
                }
                if install {
                    crate::vmm_seccomp::install(mode)?;
                }
                Ok(())
            });
        }
    }
    let child = cmd.spawn().with_context(|| format!("spawning {program}"))?;
    drop(netns_file);
    Ok(child)
}

fn open_netns(name: &str) -> Result<std::fs::File> {
    if name.is_empty() || name.contains('/') || name.contains('\0') {
        bail!("invalid network namespace name");
    }
    std::fs::File::open(std::path::Path::new("/run/netns").join(name))
        .or_else(|_| std::fs::File::open(std::path::Path::new("/var/run/netns").join(name)))
        .with_context(|| format!("opening network namespace {name}"))
}

#[cfg(target_os = "linux")]
fn enter_netns(fd: i32) -> std::io::Result<()> {
    // SAFETY: setns(CLONE_NEWNET) on an already-opened netns descriptor,
    // called only in the child before exec.
    let rc = unsafe { libc::setns(fd, libc::CLONE_NEWNET) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn enter_netns(_fd: i32) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "network namespaces are a Linux feature",
    ))
}

pub async fn spawn_logged_with_env(
    program: &str,
    args: &[String],
    log: &Path,
    env: &[(&str, &str)],
) -> Result<Child> {
    spawn_in_cgroup(program, args, log, env, None).await
}

/// [`spawn_logged_with_env`] for a VMM: the child joins `cgroup` before exec.
/// Sidecars (virtiofsd, swtpm, dnsmasq) are not spawned through this.
pub async fn spawn_in_cgroup(
    program: &str,
    args: &[String],
    log: &Path,
    env: &[(&str, &str)],
    cgroup: Option<&Path>,
) -> Result<Child> {
    // A guest console can echo what cloud-init was given.
    let stdout = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(log)?;
    let stderr = stdout.try_clone()?;
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .process_group(0);
    for (k, v) in env {
        cmd.env(k, v);
    }
    join_cgroup(&mut cmd, cgroup);
    cmd.spawn().with_context(|| format!("spawning {program}"))
}

/// Polls `process_alive` every 100ms, up to `attempts` times, returning
/// `true` as soon as the process is gone (or `false` if it's still alive
/// after the last attempt). Public so callers like a graceful-shutdown path
/// can wait a bounded amount before falling back to a forceful stop.
pub async fn wait_for_exit(pid: u32, attempts: u32) -> bool {
    for _ in 0..attempts {
        if !process_alive(pid).await {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    false
}

/// Sends SIGTERM and waits for the process to actually exit (escalating to
/// SIGKILL after a grace period) so callers can safely reclaim resources the
/// process held, e.g. a TAP device's file descriptor, once this returns.
pub async fn terminate_pid(pid: u32) -> Result<()> {
    let status = Command::new("kill")
        .arg("-TERM")
        .arg(pid.to_string())
        .status()
        .await
        .context("running kill")?;
    if !status.success() {
        bail!("failed to terminate pid {pid}");
    }
    if wait_for_exit(pid, 50).await {
        return Ok(());
    }
    let _ = Command::new("kill")
        .arg("-KILL")
        .arg(pid.to_string())
        .status()
        .await;
    if wait_for_exit(pid, 20).await {
        return Ok(());
    }
    bail!("pid {pid} did not exit after SIGTERM/SIGKILL");
}

/// Kills `child` and everything descended from it, and reaps `child`. A VMM that supervises another
/// (`fluxvm-hypervisor` runs Firecracker, in a process group of its own) would otherwise leave that one running.
/// Descendants are found through `/proc`, so elsewhere only `child` is killed.
pub async fn kill_tree(child: &mut Child) {
    let Some(root) = child.id() else {
        return;
    };
    let signal = |pid: u32, sig: libc::c_int| {
        // SAFETY: plain kill(2) on a pid.
        unsafe { libc::kill(pid as libc::pid_t, sig) };
    };
    // Stopped, it can neither start another process nor reap one, so the pids listed stay theirs.
    signal(root, libc::SIGSTOP);
    let mut tree = vec![root];
    let mut next = 0;
    while next < tree.len() {
        for pid in children_of(tree[next]) {
            signal(pid, libc::SIGSTOP);
            tree.push(pid);
        }
        next += 1;
    }
    for &pid in &tree[1..] {
        signal(pid, libc::SIGKILL);
    }
    let _ = child.kill().await;
    // Gone, not merely signalled, before the caller takes their devices away.
    for &pid in &tree[1..] {
        let _ = wait_for_exit(pid, 50).await;
    }
}

fn children_of(parent: u32) -> Vec<u32> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| {
            // "pid (comm) state ppid ...": comm may hold spaces and parentheses.
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                stat.rsplit_once(')')
                    .and_then(|(_, rest)| rest.split_whitespace().nth(1))
                    .and_then(|ppid| ppid.parse::<u32>().ok())
                    == Some(parent)
            })
        })
        .collect()
}

/// True while `pid` is running. `kill(pid, 0)` alone also succeeds for a child
/// that has exited and not been reaped yet, which is what a sidecar that died
/// during startup is while its caller still holds the `Child`. The `waitid`
/// look leaves the child for its owner to reap (`WNOWAIT`).
fn still_running(pid: u32) -> bool {
    // SAFETY: `info` is a zeroed siginfo_t owned by this frame; `waitid` with
    // WNOHANG | WNOWAIT neither blocks nor consumes the child's status.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        let rc = libc::waitid(
            libc::P_PID,
            pid as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        );
        if rc == 0 {
            // si_pid stays 0 while the child has not exited.
            return info.si_pid() == 0;
        }
        // Not our child (ECHILD): only existence can be checked.
        libc::kill(pid as libc::pid_t, 0) == 0
    }
}

/// Polls `socket` for a listening child process (`pid`) to become ready --
/// existence + liveness, then a brief settle-then-recheck once it appears
/// (a virtiofsd/swtpm-shaped subprocess can create the socket and still
/// exit right after, e.g. capability sync failing under
/// NoNewPrivileges). SIGKILLs `pid` and returns an error on any failure
/// path (timeout, the process died before the socket appeared, or it died
/// right after) -- never leaves `pid` running on an `Err` return. Does not
/// touch any other already-spawned sibling process; a caller with its own
/// accumulated pids list (e.g. `fluxvm-qemu`'s `spawn_virtiofsd_instances`)
/// is responsible for killing those itself on error. Shared here (rather
/// than living in one backend crate) because both the QEMU and Cloud
/// Hypervisor backends spawn a `swtpm` sidecar via `spawn_swtpm` below.
pub async fn wait_for_socket_ready(
    pid: u32,
    socket: &Path,
    timeout: Duration,
    what: &str,
    log: &Path,
) -> Result<()> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if tokio::time::Instant::now() >= deadline {
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGKILL);
            }
            anyhow::bail!(
                "{what}: socket {} not ready within {:?}; see {}",
                socket.display(),
                timeout,
                log.display()
            );
        }
        if !still_running(pid) {
            anyhow::bail!(
                "{what}: exited before socket was ready; see {}",
                log.display()
            );
        }
        if socket.exists() {
            // Brief settle so bind/listen completes after the inode appears,
            // then re-check liveness — the child can create the socket and
            // still exit right after.
            tokio::time::sleep(Duration::from_millis(250)).await;
            if !still_running(pid) {
                anyhow::bail!(
                    "{what}: exited right after creating socket; see {}",
                    log.display()
                );
            }
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Spawns the `swtpm` sidecar backing `req.tpm`, listening on
/// `<workspace>/swtpm.sock` -- the socket both the QEMU backend
/// (`-chardev socket,id=chrtpm,...`) and the Cloud Hypervisor backend
/// (`--tpm socket=...`) point their own TPM device wiring at. TPM state
/// (NVRAM/keys) is written to `<workspace>/tpm/`, which persists for the
/// VM's lifetime (deleted only on VM delete, same as the disk file) --
/// unlike this function's own return value, which is a fresh process
/// spawned on every `launch()` call (create and every subsequent start),
/// mirroring `virtiofsd`'s respawn-every-launch model rather than
/// `qemu-nbd`'s kept-alive-across-stop model.
pub async fn spawn_swtpm(cfg: &Config, ctx: &LaunchContext) -> Result<u32> {
    let tpm_dir = ctx.workspace.join("tpm");
    crate::private_fs::create_dir(&tpm_dir).context("creating swtpm state directory")?;
    let sock = ctx.workspace.join("swtpm.sock");
    // Stale socket from a previous failed launch -- same reasoning as
    // virtiofsd's own stale-socket cleanup has for its own sockets.
    let _ = tokio::fs::remove_file(&sock).await;
    let args = vec![
        "socket".to_string(),
        "--tpmstate".to_string(),
        format!("dir={}", path_arg(&tpm_dir)),
        "--ctrl".to_string(),
        format!("type=unixio,path={}", path_arg(&sock)),
        "--tpm2".to_string(),
    ];
    let log = ctx.workspace.join("swtpm.log");
    let child = spawn_logged(&cfg.swtpm_binary, &args, &log)
        .await
        .context("spawning swtpm")?;
    let Some(pid) = child.id() else {
        anyhow::bail!("swtpm exited before PID was available");
    };
    wait_for_socket_ready(pid, &sock, SIDECAR_SOCKET_TIMEOUT, "swtpm", &log).await?;
    Ok(pid)
}

/// Closes a raw fd handed off to a VMM child (e.g. a macvtap device fd) once
/// it has been inherited across exec; the parent no longer needs its copy.
pub fn close_fd(fd: i32) {
    unsafe {
        libc::close(fd);
    }
}

/// True while `pid` is running and has not visibly passed to another process:
/// its command line still mentions one of `needles` (a VM's id, or a path under
/// its workspace). A pid in a record outlives its process, across a reboot too,
/// so check this before signalling one. A command line that cannot be read
/// counts as a match, so a process that may be ours is never abandoned.
pub async fn process_alive_matching(pid: u32, needles: &[String]) -> bool {
    process_alive(pid).await && may_reference(pid, needles)
}

#[cfg(target_os = "linux")]
fn may_reference(pid: u32, needles: &[String]) -> bool {
    match std::fs::read(format!("/proc/{pid}/cmdline")) {
        Ok(raw) if raw.is_empty() => {
            // A VMM part way through exiting has none; nor has a kernel thread.
            !std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .is_ok_and(|s| is_kernel_thread(&s))
        }
        Ok(raw) => mentions(&String::from_utf8_lossy(&raw), needles),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// `PF_KTHREAD` in field 9 of a `/proc/<pid>/stat` line.
#[cfg(any(target_os = "linux", test))]
fn is_kernel_thread(stat: &str) -> bool {
    stat.rfind(')')
        .and_then(|i| stat[i + 1..].split_whitespace().nth(6))
        .and_then(|f| f.parse::<u64>().ok())
        .is_some_and(|flags| flags & 0x0020_0000 != 0)
}

/// There is no `/proc` outside Linux; ask `ps`.
#[cfg(not(target_os = "linux"))]
fn may_reference(pid: u32, needles: &[String]) -> bool {
    let Ok(out) = std::process::Command::new("/bin/ps")
        .args(["-ww", "-o", "command=", "-p", &pid.to_string()])
        .output()
    else {
        return true;
    };
    let command = String::from_utf8_lossy(&out.stdout);
    let command = command.trim();
    // `ps` prints `(name)` or `<defunct>` for a process that is exiting.
    out.status.success()
        && (command.is_empty()
            || command.starts_with('(')
            || command == "<defunct>"
            || mentions(command, needles))
}

fn mentions(command: &str, needles: &[String]) -> bool {
    needles.iter().any(|n| command.contains(n.as_str()))
}

pub async fn process_alive(pid: u32) -> bool {
    // A dead pid is an expected, common result (e.g. while polling for exit
    // in terminate_pid), so capture output rather than let `kill`'s "No such
    // process" message leak to our stderr on every negative check.
    Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .output()
        .await
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_tail_quotes_only_what_this_launch_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("vm.log");
        std::fs::write(&log, "from an earlier boot\n").unwrap();
        let start = log_len(&log);
        assert_eq!(log_tail(&log, start), "");
        let mut text = std::fs::read_to_string(&log).unwrap();
        text.push_str("could not set up host forwarding rule\n\n");
        std::fs::write(&log, text).unwrap();
        assert_eq!(
            log_tail(&log, start),
            ":\ncould not set up host forwarding rule"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_pid_matches_only_while_its_command_line_names_us() {
        let mut child = std::process::Command::new("sh")
            .args([
                "-c",
                "while :; do sleep 1; done",
                "/srv/vm-7/virtiofs-0.sock",
            ])
            .spawn()
            .unwrap();
        let pid = child.id();
        let ours = ["/srv/vm-7/".to_string()];
        let theirs = ["/srv/vm-8/".to_string()];
        assert!(process_alive_matching(pid, &ours).await);
        assert!(!process_alive_matching(pid, &theirs).await);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!process_alive_matching(pid, &ours).await);
    }

    #[test]
    fn kernel_threads_are_told_apart_by_their_flags() {
        assert!(is_kernel_thread("2 (kthreadd) S 0 0 0 0 -1 2129984 0"));
        assert!(!is_kernel_thread("9 (a) b) Z 1 9 9 0 -1 4194560 0"));
    }

    /// The caller still holds the `Child`, so the dead sidecar is a zombie.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_sidecar_that_exited_is_not_ready_even_with_its_socket_left() {
        let dir = std::env::temp_dir().join(format!("fluxvm-sidecar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (socket, log) = (dir.join("s.sock"), dir.join("s.log"));
        for leave_socket in [false, true] {
            let _ = std::fs::remove_file(&socket);
            if leave_socket {
                std::fs::write(&socket, "").unwrap();
            }
            let child = spawn_logged("sh", &["-c".into(), "exit 1".into()], &log)
                .await
                .unwrap();
            let pid = child.id().unwrap();
            tokio::time::sleep(Duration::from_millis(300)).await;
            let err = wait_for_socket_ready(pid, &socket, Duration::from_secs(5), "sidecar", &log)
                .await
                .unwrap_err()
                .to_string();
            assert!(err.contains("exited"), "{err}");
            drop(child);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn netns_wrap_passes_through_unchanged_when_no_namespace() {
        let (program, args) = netns_wrap(None, "qemu-system-x86_64", &["-m".into(), "512".into()]);
        assert_eq!(program, "qemu-system-x86_64");
        assert_eq!(args, vec!["-m".to_string(), "512".to_string()]);
    }

    #[test]
    fn netns_wrap_prefixes_ip_netns_exec_when_namespaced() {
        let (program, args) = netns_wrap(
            Some("eph-abcd1234"),
            "qemu-system-x86_64",
            &["-m".into(), "512".into()],
        );
        assert_eq!(program, "ip");
        assert_eq!(
            args,
            vec![
                "netns",
                "exec",
                "eph-abcd1234",
                "qemu-system-x86_64",
                "-m",
                "512"
            ]
        );
    }
}
