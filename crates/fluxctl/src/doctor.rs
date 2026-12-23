// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl doctor`: a read-only "is this host ready?" report.
//!
//! The checks are split in two. The `check_*` functions are pure: they take what was observed
//! (an HTTP status, whether a file exists, free bytes) and return a [`Check`], so each rule is
//! unit-tested without a daemon or a particular OS. [`gather`] is the thin layer that probes the
//! real host and feeds them. Every failing or warning check carries the command that fixes it.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Ok,
    Skip,
    Warn,
    Fail,
}

impl Level {
    fn label(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Skip => "skip",
            Level::Warn => "warn",
            Level::Fail => "FAIL",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Check {
    pub name: &'static str,
    pub level: Level,
    pub detail: String,
    /// The command or step that fixes it; present on `Warn` and `Fail`.
    pub fix: Option<String>,
}

impl Check {
    fn ok(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            level: Level::Ok,
            detail: detail.into(),
            fix: None,
        }
    }
    fn skip(name: &'static str, detail: impl Into<String>) -> Self {
        Self {
            name,
            level: Level::Skip,
            detail: detail.into(),
            fix: None,
        }
    }
    fn warn(name: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            name,
            level: Level::Warn,
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }
    fn fail(name: &'static str, detail: impl Into<String>, fix: impl Into<String>) -> Self {
        Self {
            name,
            level: Level::Fail,
            detail: detail.into(),
            fix: Some(fix.into()),
        }
    }
}

/// Firecracker and agent sandboxes boot a guest kernel that a default install does not ship. Only worth a line when
/// Firecracker is installed; a warning, not a failure, because the qemu backend does not need one.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn check_guest_kernel(firecracker_on_path: bool, kernel: Option<&Path>) -> Check {
    match (firecracker_on_path, kernel) {
        (_, Some(k)) if k.is_file() => Check::ok("guest kernel", k.display().to_string()),
        (false, _) => Check::skip("guest kernel", "firecracker is not installed"),
        (true, Some(k)) => Check::warn(
            "guest kernel",
            format!("{} is configured but is not a file", k.display()),
            "sudo fluxctl kernel fetch   (or fix firecracker_kernel in /etc/fluxvm.toml), then restart FluxVM",
        ),
        (true, None) => Check::warn(
            "guest kernel",
            "none: Firecracker and agent-sandbox creates will be refused",
            "sudo fluxctl kernel fetch   (pinned and SHA-256-verified), then restart FluxVM; qemu VMs do not need one",
        ),
    }
}

/// [`check_guest_kernel`] for a kernel read from the host config. A config that cannot be loaded says nothing about the
/// kernel, so it must not read as "none configured": `/etc/fluxvm.toml` is often `0600` root, and a normal user running
/// the preflight was told Firecracker creates would be refused while a kernel was installed and configured.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn check_guest_kernel_from_config(
    firecracker_on_path: bool,
    config: &std::result::Result<Option<PathBuf>, anyhow::Error>,
) -> Check {
    match config {
        Ok(kernel) => check_guest_kernel(firecracker_on_path, kernel.as_deref()),
        Err(_) if !firecracker_on_path => {
            Check::skip("guest kernel", "firecracker is not installed")
        }
        Err(e)
            if e.chain().any(|c| {
                c.downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.kind() == std::io::ErrorKind::PermissionDenied)
            }) =>
        {
            Check::skip(
                "guest kernel",
                "the host config is not readable by this user, so the kernel setting cannot be checked",
            )
        }
        Err(e) => Check::warn(
            "guest kernel",
            format!("cannot check it: {e:#}"),
            "fix the config (`fluxctl config check` lints it), then run this again",
        ),
    }
}

/// Exit code for a finished report: 0 all good (warnings allowed), 1 at least one failure.
pub fn exit_code(checks: &[Check]) -> i32 {
    if checks.iter().any(|c| c.level == Level::Fail) {
        1
    } else {
        0
    }
}

pub fn to_json(checks: &[Check]) -> Value {
    let worst = checks.iter().map(|c| c.level).max().unwrap_or(Level::Ok);
    json!({
        "ok": worst < Level::Fail,
        "checks": checks.iter().map(|c| json!({
            "name": c.name,
            "level": c.level.label(),
            "detail": c.detail,
            "fix": c.fix,
        })).collect::<Vec<_>>(),
    })
}

pub fn render(checks: &[Check]) -> String {
    let mut out = String::new();
    for c in checks {
        out.push_str(&format!(
            "{:<5} {:<22} {}\n",
            c.level.label(),
            c.name,
            c.detail
        ));
        if let Some(fix) = &c.fix {
            out.push_str(&format!("      {:<22} fix: {fix}\n", ""));
        }
    }
    let fails = checks.iter().filter(|c| c.level == Level::Fail).count();
    let warns = checks.iter().filter(|c| c.level == Level::Warn).count();
    out.push_str(&format!("\n{fails} failed, {warns} warning(s)\n"));
    out
}

// ---- pure checks ---------------------------------------------------------------------------

/// `healthz` / `readyz` results: an HTTP status, or the connection error text.
pub fn check_daemon(
    listen: &str,
    healthz: &Result<u16, String>,
    readyz: &Result<u16, String>,
) -> Check {
    match healthz {
        Err(e) => Check::fail(
            "daemon",
            format!("nothing answers on {listen} ({e})"),
            "fluxctl serve   (or: brew services start zyvorai/tap/fluxvm, fluxctl service install)",
        ),
        Ok(code) if *code != 200 => Check::fail(
            "daemon",
            format!("GET /healthz on {listen} returned {code}"),
            "check the daemon log: ~/Library/Logs/fluxvm.log (macOS) or journalctl -u fluxvm",
        ),
        Ok(_) => match readyz {
            Ok(200) => Check::ok("daemon", format!("{listen}: healthy and ready")),
            // Not named "daemon": the daemon is running, and health classes every check with that word as "not running".
            Ok(code) => Check::warn(
                "readiness",
                format!(
                    "{listen} is alive but /readyz returned {code}, so something optional is not set up"
                ),
                &format!(
                    "`curl http://{listen}/readyz` says what is missing (often the eBPF network-policy dataplane); virtual machines and Kubernetes work without it"
                ),
            ),
            Err(e) => Check::warn(
                "readiness",
                format!("{listen} answered /healthz but /readyz failed ({e})"),
                "retry; if it persists read the daemon log",
            ),
        },
    }
}

/// `present` pairs a binary name with whether it was found.
/// The fix for missing required programs: the packages for the VM tools, otherwise the FluxVM package itself.
pub fn binaries_fix(missing: &[&str]) -> String {
    let vm_tools = [
        "qemu-system-x86_64",
        "qemu-system-aarch64",
        "qemu-img",
        "cloud-localds",
        "ip",
    ];
    if missing.iter().any(|m| vm_tools.contains(m)) {
        let mut apt: Vec<&str> = vec![];
        let mut dnf: Vec<&str> = vec![];
        for m in missing {
            let (a, d) = match *m {
                "qemu-system-x86_64" => ("qemu-system-x86", "qemu-kvm"),
                "qemu-system-aarch64" => ("qemu-system-arm qemu-efi-aarch64", "qemu-kvm"),
                "qemu-img" => ("qemu-utils", "qemu-img"),
                "cloud-localds" => ("cloud-image-utils", "cloud-utils"),
                "ip" => ("iproute2", "iproute"),
                _ => continue,
            };
            apt.push(a);
            dnf.push(d);
        }
        dnf.dedup();
        return format!(
            "install them: sudo apt-get install {} (Fedora/RHEL: sudo dnf install {}), or let the installer do it, additive only: curl -sfL https://zyvorai.github.io/zyvor-fluxvm/install.sh | bash -s -- --server --yes",
            apt.join(" "),
            dnf.join(" ")
        );
    }
    "install the package (brew install zyvorai/tap/fluxvm, or the install.sh one-liner) and open a new shell".into()
}

pub fn check_binaries(
    required: &[(&'static str, bool)],
    optional: &[(&'static str, bool)],
) -> Check {
    let missing: Vec<&str> = required
        .iter()
        .filter(|(_, p)| !p)
        .map(|(n, _)| *n)
        .collect();
    if !missing.is_empty() {
        return Check::fail(
            "binaries",
            format!("not on PATH: {}", missing.join(", ")),
            binaries_fix(&missing),
        );
    }
    let opt: Vec<&str> = optional
        .iter()
        .filter(|(_, p)| !p)
        .map(|(n, _)| *n)
        .collect();
    if opt.is_empty() {
        Check::ok("binaries", "all found")
    } else {
        Check::ok(
            "binaries",
            format!("required found; optional not installed: {}", opt.join(", ")),
        )
    }
}

const GIB: u64 = 1024 * 1024 * 1024;

pub fn check_disk(path: &Path, free_bytes: Option<u64>) -> Check {
    match free_bytes {
        None => Check::skip(
            "disk",
            format!("could not read free space under {}", path.display()),
        ),
        Some(b) if b < GIB => Check::fail(
            "disk",
            format!("{} free under {}", human(b), path.display()),
            "free space, or point state_dir at a larger volume (--state-dir / [state_dir] in fluxvm.toml)",
        ),
        Some(b) if b < 10 * GIB => Check::warn(
            "disk",
            format!(
                "{} free under {}; a Linux image alone is a few GB",
                human(b),
                path.display()
            ),
            "free space, or move state_dir to a larger volume",
        ),
        Some(b) => Check::ok(
            "disk",
            format!("{} free under {}", human(b), path.display()),
        ),
    }
}

fn human(b: u64) -> String {
    format!("{:.1} GiB", b as f64 / GIB as f64)
}

/// Linux: `/dev/kvm` must exist and be usable. `daemon_up` is whether the daemon answered: it usually runs
/// as another user (root), so a `/dev/kvm` this user cannot open is only a warning while it is healthy: the VMs
/// do not run as this user. `None` = the daemon was not checked (`--host-only`): judge `/dev/kvm` alone, as a warning,
/// because a packaged daemon runs as root.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn check_kvm(exists: bool, usable: bool, daemon_up: Option<bool>) -> Check {
    match (exists, usable) {
        (true, true) => Check::ok("kvm", "/dev/kvm is present and usable"),
        (true, false) if daemon_up.is_none() => Check::warn(
            "kvm",
            "/dev/kvm exists but this user cannot open it; the daemon normally runs as root and does not need this",
            "only needed to run VMs as this user: sudo usermod -aG kvm \"$USER\"   then log in again",
        ),
        (true, false) if daemon_up == Some(true) => Check::warn(
            "kvm",
            "/dev/kvm exists but this user cannot open it; the daemon is running, so it runs as another user",
            "only needed to run VMs as this user: sudo usermod -aG kvm \"$USER\"   then log in again",
        ),
        (true, false) => Check::fail(
            "kvm",
            "/dev/kvm exists but this user cannot open it",
            "sudo usermod -aG kvm \"$USER\"   then log in again (or run the daemon as root)",
        ),
        (false, _) => Check::fail(
            "kvm",
            "/dev/kvm is missing",
            "enable virtualization in firmware / the hypervisor, then: sudo modprobe kvm_intel   (or kvm_amd)",
        ),
    }
}

/// The controllers every VM cgroup needs delegated from the cgroup2 root (`fluxvm_cgroup::DELEGATED_CONTROLLERS`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const CGROUP_CONTROLLERS: &[&str] = &["cpu", "memory", "io", "pids", "cpuset"];

/// Linux: the cgroup v2 root's `cgroup.controllers` (`None` = the file is absent, a cgroup v1 or hybrid host).
/// Resource limits, pressure stats and the freezer need v2 with `cpu memory io pids cpuset` available.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn check_cgroups(controllers: Option<&str>) -> Check {
    let Some(text) = controllers else {
        return Check::warn(
            "cgroups",
            "no unified cgroup v2 hierarchy at /sys/fs/cgroup (cgroup.controllers is missing)",
            "boot with systemd.unified_cgroup_hierarchy=1 (a v1 or hybrid host cannot enforce VM CPU, memory and I/O limits)",
        );
    };
    let have: Vec<&str> = text.split_whitespace().collect();
    let missing: Vec<&str> = CGROUP_CONTROLLERS
        .iter()
        .copied()
        .filter(|c| !have.contains(c))
        .collect();
    if missing.is_empty() {
        Check::ok("cgroups", "cgroup v2 with cpu, memory, io, pids and cpuset")
    } else {
        Check::warn(
            "cgroups",
            format!(
                "cgroup v2 is missing the {} controller(s)",
                missing.join(", ")
            ),
            "enable them in the kernel (CONFIG_CGROUP_*) or boot flags; without them the VM limits for those resources are not enforced",
        )
    }
}

/// Linux: this process's soft limit on open files. A VM holds many descriptors (disks, taps, sockets, vsock, logs), so
/// the default 1024 runs out with a few dozen VMs. The daemon's own limit comes from its service unit
/// (`LimitNOFILE`), so this is a warning that points at both.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn check_open_files(soft: Option<u64>) -> Check {
    const WANT: u64 = 4096;
    match soft {
        None => Check::skip("open files", "could not read the open-file limit"),
        Some(n) if n >= WANT => Check::ok("open files", format!("soft limit {n}")),
        Some(n) => Check::warn(
            "open files",
            format!("soft limit {n} for this shell; a host with many VMs needs more than {WANT}"),
            "set LimitNOFILE=1048576 in the fluxvm service unit (and `ulimit -n 65536` for a foreground `fluxctl serve`)",
        ),
    }
}

/// Linux: the devices tap networking uses. `/dev/net/tun` is needed for any tap-mode VM; `/dev/vhost-net` is optional
/// and moves virtio-net's data path into the kernel.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn check_net_devices(tun: bool, vhost_net: bool) -> Check {
    match (tun, vhost_net) {
        (true, true) => Check::ok("net devices", "/dev/net/tun and /dev/vhost-net are present"),
        (true, false) => Check::warn(
            "net devices",
            "/dev/vhost-net is missing: tap networking works but virtio-net stays in userspace (slower)",
            "sudo modprobe vhost_net",
        ),
        (false, _) => Check::warn(
            "net devices",
            "/dev/net/tun is missing: tap-mode networking cannot create its device",
            "sudo modprobe tun   (user-mode networking does not need it)",
        ),
    }
}

/// Linux: `net.ipv4.ip_forward`. NAT'ed tap and namespace networking only reaches beyond the host with it on.
/// `None` = could not read it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn check_ip_forward(enabled: Option<bool>) -> Check {
    match enabled {
        None => Check::skip("ip forwarding", "could not read net.ipv4.ip_forward"),
        Some(true) => Check::ok("ip forwarding", "net.ipv4.ip_forward is 1"),
        Some(false) => Check::warn(
            "ip forwarding",
            "net.ipv4.ip_forward is 0: VMs on a NAT'ed tap or namespace network cannot reach beyond the host",
            "sudo sysctl -w net.ipv4.ip_forward=1   (persist it in /etc/sysctl.d/)",
        ),
    }
}

/// `RLIMIT_NOFILE` soft limit of this process.
#[cfg(target_os = "linux")]
fn open_files_soft() -> Option<u64> {
    let mut r = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `r` is a properly sized, writable rlimit.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut r) } != 0 {
        return None;
    }
    // rlim_t is 32-bit on some targets, so the cast is needed there.
    #[allow(clippy::unnecessary_cast)]
    Some(r.rlim_cur as u64)
}

/// macOS: does the runner carry `com.apple.security.virtualization`? `None` = could not tell.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn check_runner_entitlement(runner: Option<&Path>, entitled: Option<bool>) -> Check {
    match (runner, entitled) {
        (None, _) => Check::fail(
            "vz runner",
            "fluxvm-vz-runner was not found next to fluxctl or on PATH",
            "reinstall the package: brew reinstall zyvorai/tap/fluxvm",
        ),
        (Some(p), Some(true)) => Check::ok(
            "vz runner",
            format!("{} has the virtualization entitlement", p.display()),
        ),
        (Some(p), Some(false)) => Check::fail(
            "vz runner",
            format!("{} lacks com.apple.security.virtualization", p.display()),
            "use the packaged build (scripts/package-macos.sh re-signs it); an unsigned runner cannot start VMs",
        ),
        (Some(p), None) => Check::skip(
            "vz runner",
            format!(
                "found {}; could not read its entitlements (codesign)",
                p.display()
            ),
        ),
    }
}

/// One entry from `mcp_install::status` / the LaunchAgent: what points at a path, and whether it exists.
pub struct PathRef {
    pub what: String,
    pub path: PathBuf,
    pub exists: bool,
}

/// A client config or LaunchAgent that names a binary that is gone, typically a Homebrew
/// `Cellar/fluxvm/<old version>/bin/fluxctl` left behind by `brew upgrade`.
pub fn check_stale_paths(refs: &[PathRef]) -> Check {
    let dead: Vec<&PathRef> = refs.iter().filter(|r| !r.exists).collect();
    if refs.is_empty() {
        return Check::skip("client entries", "no MCP client or LaunchAgent entry found");
    }
    if dead.is_empty() {
        return Check::ok(
            "client entries",
            format!(
                "{} entr{} point at existing binaries",
                refs.len(),
                if refs.len() == 1 { "y" } else { "ies" }
            ),
        );
    }
    let list = dead
        .iter()
        .map(|r| format!("{} -> {}", r.what, r.path.display()))
        .collect::<Vec<_>>()
        .join("; ");
    Check::warn(
        "client entries",
        format!("point at a binary that no longer exists: {list}"),
        "`fluxctl doctor --fix` repoints MCP entries (keeping their settings); or re-run `fluxctl mcp install <client>`; for a LaunchAgent, `fluxctl service install` (or `kube agent install` / `docker agent install`)",
    )
}

/// Headroom for a Mac: leave the larger of 3 GiB or a quarter for macOS itself (the same rule the
/// placement code uses). Warn when the machine is small enough that a default VM will not fit.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn check_memory(total_mib: Option<u64>) -> Check {
    let Some(total) = total_mib else {
        return Check::skip("memory", "could not read total memory");
    };
    let reserve = (total / 4).max(3 * 1024);
    let avail = total.saturating_sub(reserve);
    if avail < 2048 {
        Check::warn(
            "memory",
            format!("{total} MiB total leaves about {avail} MiB for VMs after macOS headroom"),
            "close other apps or use a Mac with more memory; give VMs less than the figure above",
        )
    } else {
        Check::ok(
            "memory",
            format!("{total} MiB total, about {avail} MiB available to VMs after headroom"),
        )
    }
}

pub use fluxvm_core::login_session::LoginSession as Session;

/// Snapshot restore and warm slots need a logged-in, unlocked session (`docs/macos-sandboxes.md`).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn check_session(s: Session) -> Check {
    const FIX: &str = fluxvm_core::login_session::UNLOCK_HINT;
    match s {
        Session::Unlocked => Check::ok(
            "login session",
            "a user is logged in and the screen is unlocked",
        ),
        Session::Locked => Check::warn(
            "login session",
            "the screen is locked: snapshot restore and warm-pool slots will fail until it is unlocked",
            FIX,
        ),
        Session::NoSession => Check::warn(
            "login session",
            "nobody is logged in at the console: snapshot restore and warm-pool slots will fail",
            FIX,
        ),
        Session::Unknown => Check::skip(
            "login session",
            "could not read the console session (ioreg)",
        ),
    }
}

// ---- host probing --------------------------------------------------------------------------

pub(crate) fn which(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|d| d.join(name))
            .find(|p| p.is_file())
    })
}

/// Free bytes on the filesystem holding `path` (its nearest existing ancestor).
fn free_bytes(path: &Path) -> Option<u64> {
    let mut p = path;
    while !p.exists() {
        p = p.parent()?;
    }
    let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is a valid NUL-terminated path and `s` is a properly sized, writable statvfs.
    if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    Some(s.f_bavail as u64 * s.f_frsize as u64)
}

async fn probe(listen: &str, path: &str) -> Result<u16, String> {
    let base = if listen.starts_with("http://") || listen.starts_with("https://") {
        listen.to_owned()
    } else {
        format!("http://{listen}")
    };
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .build()
        .map_err(|e| e.to_string())?;
    client
        .get(format!("{}{}", base.trim_end_matches('/'), path))
        .send()
        .await
        .map(|r| r.status().as_u16())
        .map_err(|e| {
            if e.is_connect() {
                "connection refused".to_owned()
            } else if e.is_timeout() {
                "timed out".to_owned()
            } else {
                e.to_string()
            }
        })
}

#[cfg(target_os = "macos")]
fn runner_entitled(runner: &Path) -> Option<bool> {
    let out = std::process::Command::new("codesign")
        .args(["-d", "--entitlements", "-"])
        .arg(runner)
        .output()
        .ok()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Some(text.contains("com.apple.security.virtualization"))
}

#[cfg(target_os = "macos")]
#[cfg(target_os = "macos")]
fn total_memory_mib() -> Option<u64> {
    let out = std::process::Command::new("sysctl")
        .args(["-n", "hw.memsize"])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u64>()
        .ok()
        .map(|b| b / (1024 * 1024))
}

/// Pull the executable path out of a LaunchAgent plist's first `<string>` after `ProgramArguments`.
fn plist_program(text: &str) -> Option<String> {
    let after = text.split("<key>ProgramArguments</key>").nth(1)?;
    let start = after.find("<string>")? + "<string>".len();
    let end = after[start..].find("</string>")? + start;
    Some(after[start..end].to_owned())
}

/// Every `dev.zyvor.fluxvm*.plist` in `~/Library/LaunchAgents`: the daemon, the kube and docker agents, the helpers.
fn fluxvm_plists(home: &Path) -> Vec<(String, PathBuf)> {
    let Ok(dir) = std::fs::read_dir(home.join("Library/LaunchAgents")) else {
        return Vec::new();
    };
    let mut v: Vec<(String, PathBuf)> = dir
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let label = name.strip_suffix(".plist")?;
            label
                .starts_with("dev.zyvor.fluxvm")
                .then(|| (label.to_owned(), e.path()))
        })
        .collect();
    v.sort();
    v
}

/// One installed LaunchAgent and whether launchd has it loaded.
pub struct AgentState {
    pub label: String,
    pub loaded: bool,
}

/// An installed agent that is not loaded never starts: say which, and how to load it.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn check_agents_loaded(agents: &[AgentState]) -> Check {
    if agents.is_empty() {
        return Check::skip("launch agents", "no FluxVM LaunchAgent is installed");
    }
    let idle: Vec<&str> = agents
        .iter()
        .filter(|a| !a.loaded)
        .map(|a| a.label.as_str())
        .collect();
    if idle.is_empty() {
        return Check::ok(
            "launch agents",
            format!("{} installed and loaded", agents.len()),
        );
    }
    Check::warn(
        "launch agents",
        format!("installed but not loaded: {}", idle.join(", ")),
        "run `launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/<label>.plist`, or re-run the agent's `install` (fluxctl service|kube agent|docker agent)",
    )
}

fn client_refs() -> Vec<PathRef> {
    let mut refs = Vec::new();
    if let Ok(Value::Array(rows)) = crate::mcp_install::status(false, "fluxvm") {
        for r in rows {
            if r["installed"].as_bool() != Some(true) {
                continue;
            }
            let Some(cmd) = r["command"].as_str() else {
                continue;
            };
            let bin = cmd.split_whitespace().next().unwrap_or(cmd);
            refs.push(PathRef {
                what: format!("MCP {}", r["client"].as_str().unwrap_or("client")),
                path: PathBuf::from(bin),
                exists: Path::new(bin).exists(),
            });
        }
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for (label, plist) in fluxvm_plists(&home) {
            if let Ok(text) = std::fs::read_to_string(&plist)
                && let Some(bin) = plist_program(&text)
            {
                refs.push(PathRef {
                    what: format!("LaunchAgent {label}"),
                    path: PathBuf::from(&bin),
                    exists: Path::new(&bin).exists(),
                });
            }
        }
    }
    refs
}

/// The cloud-host lines (provider, nested virtualization, metadata guard) for `fluxctl doctor --classic`. Kept out of
/// [`gather`] because `cluster status` and `up` reuse that and would show them twice. Empty off Linux, and on a host
/// that is not a recognised cloud unless the guard is forced on or `--probe-metadata` was given.
pub async fn cloud_checks(cloud: &crate::cloud_doctor::Opts) -> Vec<Check> {
    if !cfg!(target_os = "linux") {
        return Vec::new();
    }
    let o = crate::cloud_doctor::observe(Path::new("/"), cloud).await;
    crate::cloud_doctor::lines(&o)
        .into_iter()
        .map(|l| Check {
            name: l.name,
            level: l.level,
            detail: l.detail,
            fix: l.fix,
        })
        .collect()
}

/// Probe this host and return the report. `host_only` skips the daemon check, for a machine FluxVM is not installed on
/// yet: there is no daemon to find, and `/dev/kvm` is judged on its own (the daemon will run as root).
pub async fn gather(listen: &str, state_dir: &Path, host_only: bool) -> Vec<Check> {
    let mut out = Vec::new();

    let healthz = if host_only {
        Ok(200)
    } else {
        probe(listen, "/healthz").await
    };
    if !host_only {
        let readyz = probe(listen, "/readyz").await;
        out.push(check_daemon(listen, &healthz, &readyz));
    }

    #[cfg(target_os = "macos")]
    let (required, optional): (&[&'static str], &[&'static str]) = (
        &["fluxctl", "fluxvm-vz-runner"],
        &["fluxvm-vz-switch", "fluxvm-blockd", "fluxvm-usernet"],
    );
    #[cfg(not(target_os = "macos"))]
    let (required, optional): (&[&'static str], &[&'static str]) = (
        &[
            "fluxctl",
            if cfg!(target_arch = "aarch64") {
                "qemu-system-aarch64"
            } else {
                "qemu-system-x86_64"
            },
            "qemu-img",
            "ip",
            // creating a VM seeds cloud-init with it: required, not optional
            "cloud-localds",
        ],
        &["dnsmasq", "cloud-hypervisor", "firecracker", "bpftool"],
    );
    let req: Vec<_> = required.iter().map(|n| (*n, which(n).is_some())).collect();
    let opt: Vec<_> = optional.iter().map(|n| (*n, which(n).is_some())).collect();
    out.push(check_binaries(&req, &opt));

    #[cfg(target_os = "macos")]
    {
        let runner = which("fluxvm-vz-runner");
        let entitled = runner.as_deref().and_then(runner_entitled);
        out.push(check_runner_entitlement(runner.as_deref(), entitled));
        out.push(check_memory(total_memory_mib()));
        out.push(check_session(Session::current()));
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            let agents: Vec<AgentState> = fluxvm_plists(&home)
                .into_iter()
                .map(|(label, plist)| {
                    let log = home.join("Library/Logs/fluxvm.log");
                    let loaded = crate::launch_agent::status_of(&label, &plist, &log)
                        .ok()
                        .and_then(|v| v["loaded"].as_bool())
                        .unwrap_or(false);
                    AgentState { label, loaded }
                })
                .collect();
            out.push(check_agents_loaded(&agents));
        }
    }
    #[cfg(target_os = "linux")]
    {
        let exists = Path::new("/dev/kvm").exists();
        let usable = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/kvm")
            .is_ok();
        out.push(check_kvm(
            exists,
            usable,
            (!host_only).then_some(matches!(healthz, Ok(200))),
        ));
        out.push(check_cgroups(
            std::fs::read_to_string("/sys/fs/cgroup/cgroup.controllers")
                .ok()
                .as_deref(),
        ));
        out.push(check_net_devices(
            Path::new("/dev/net/tun").exists(),
            Path::new("/dev/vhost-net").exists(),
        ));
        out.push(check_ip_forward(
            std::fs::read_to_string("/proc/sys/net/ipv4/ip_forward")
                .ok()
                .map(|t| t.trim() == "1"),
        ));
        out.push(check_open_files(open_files_soft()));
        let cfg_file = Path::new("/etc/fluxvm.toml");
        let kernel = fluxvm_core::config::Config::load(cfg_file.exists().then_some(cfg_file))
            .map(|c| c.firecracker_kernel.or(c.fluxvm_kernel));
        out.push(check_guest_kernel_from_config(
            which("firecracker").is_some(),
            &kernel,
        ));
        for l in fluxvm_ctr::probe::probe().doctor() {
            out.push(match l.level {
                "ok" => Check::ok(l.name, l.detail),
                "warn" => Check::warn(l.name, l.detail, l.fix),
                _ => Check::fail(l.name, l.detail, l.fix),
            });
        }
    }

    out.push(check_disk(state_dir, free_bytes(state_dir)));
    out.push(check_stale_paths(&client_refs()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(c: &Check) -> Level {
        c.level
    }

    #[test]
    fn guest_kernel_check_names_the_fetch_command() {
        let d = tempfile::tempdir().unwrap();
        let k = d.path().join("vmlinux");
        assert_eq!(level(&check_guest_kernel(false, None)), Level::Skip);
        let c = check_guest_kernel(true, None);
        assert_eq!(level(&c), Level::Warn);
        assert!(c.fix.unwrap().contains("fluxctl kernel fetch"));
        assert_eq!(level(&check_guest_kernel(true, Some(&k))), Level::Warn);
        std::fs::write(&k, b"k").unwrap();
        assert_eq!(level(&check_guest_kernel(true, Some(&k))), Level::Ok);
    }

    #[test]
    fn an_unreadable_config_is_not_reported_as_no_kernel() {
        use std::io::{Error, ErrorKind};
        let denied: std::result::Result<Option<PathBuf>, anyhow::Error> =
            Err(anyhow::Error::new(Error::from(ErrorKind::PermissionDenied))
                .context("reading config /etc/fluxvm.toml"));
        // the host has a kernel configured, but this user cannot read the config: not a warning, and no claim of "none"
        let c = check_guest_kernel_from_config(true, &denied);
        assert_eq!(level(&c), Level::Skip);
        assert!(!c.detail.contains("none"), "{}", c.detail);
        assert!(c.detail.contains("not readable"), "{}", c.detail);
        // a config that does not parse is a real problem, with its own reason
        let bad: std::result::Result<Option<PathBuf>, anyhow::Error> =
            Err(anyhow::anyhow!("parsing config /etc/fluxvm.toml"));
        let c = check_guest_kernel_from_config(true, &bad);
        assert_eq!(level(&c), Level::Warn);
        assert!(c.detail.contains("parsing config"), "{}", c.detail);
        // without Firecracker neither matters
        assert_eq!(
            level(&check_guest_kernel_from_config(false, &denied)),
            Level::Skip
        );
        // a loaded config behaves as before
        let none: std::result::Result<Option<PathBuf>, anyhow::Error> = Ok(None);
        assert_eq!(
            level(&check_guest_kernel_from_config(true, &none)),
            Level::Warn
        );
        assert_eq!(
            level(&check_guest_kernel_from_config(false, &none)),
            Level::Skip
        );
    }

    #[test]
    fn daemon_down_fails_with_a_start_command() {
        let c = check_daemon(
            "127.0.0.1:7788",
            &Err("connection refused".into()),
            &Err("x".into()),
        );
        assert_eq!(level(&c), Level::Fail);
        assert!(c.fix.unwrap().contains("fluxctl serve"));
    }

    #[test]
    fn daemon_alive_but_not_ready_warns() {
        let c = check_daemon("h", &Ok(200), &Ok(503));
        assert_eq!(level(&c), Level::Warn);
        assert!(c.detail.contains("503"));
        // A running daemon must never be classed as "not running" (health matches the word "daemon" in a check's name).
        assert!(!c.name.contains("daemon"), "{}", c.name);
        assert_eq!(level(&check_daemon("h", &Ok(200), &Ok(200))), Level::Ok);
    }

    #[test]
    fn missing_required_binary_fails_missing_optional_does_not() {
        let c = check_binaries(&[("fluxctl", true), ("qemu-img", false)], &[]);
        assert_eq!(level(&c), Level::Fail);
        assert!(c.detail.contains("qemu-img"));
        let c = check_binaries(&[("fluxctl", true)], &[("dnsmasq", false)]);
        assert_eq!(level(&c), Level::Ok);
        assert!(c.detail.contains("dnsmasq"));
    }

    #[test]
    fn missing_vm_tools_get_the_package_names_as_the_fix() {
        let c = check_binaries(&[("qemu-img", false), ("cloud-localds", false)], &[]);
        assert_eq!(level(&c), Level::Fail);
        let fix = binaries_fix(&["qemu-img", "cloud-localds"]);
        assert!(
            fix.contains("apt-get install qemu-utils cloud-image-utils"),
            "{fix}"
        );
        assert!(fix.contains("dnf install qemu-img cloud-utils") && fix.contains("--server --yes"));
        assert!(binaries_fix(&["fluxctl"]).contains("brew install"));
    }

    #[test]
    fn disk_thresholds() {
        let p = Path::new("/var/lib/fluxvm");
        assert_eq!(level(&check_disk(p, Some(GIB / 2))), Level::Fail);
        assert_eq!(level(&check_disk(p, Some(5 * GIB))), Level::Warn);
        assert_eq!(level(&check_disk(p, Some(50 * GIB))), Level::Ok);
        assert_eq!(level(&check_disk(p, None)), Level::Skip);
    }

    #[test]
    fn an_unchecked_daemon_makes_an_unopenable_kvm_a_warning_not_a_failure() {
        let c = check_kvm(true, false, None);
        assert_eq!(level(&c), Level::Warn);
        assert_eq!(exit_code(&[c]), 0);
        // A missing /dev/kvm is still a failure whatever the daemon state.
        assert_eq!(level(&check_kvm(false, false, None)), Level::Fail);
    }

    #[test]
    fn kvm_states() {
        assert_eq!(level(&check_kvm(true, true, Some(false))), Level::Ok);
        assert!(
            check_kvm(true, false, Some(false))
                .fix
                .unwrap()
                .contains("kvm")
        );
        assert!(
            check_kvm(false, false, Some(false))
                .detail
                .contains("missing")
        );
    }

    #[test]
    fn an_unopenable_kvm_is_only_a_warning_while_the_daemon_is_healthy() {
        // The daemon runs as root, this user is not in the kvm group: a healthy host, not a failure.
        let c = check_kvm(true, false, Some(true));
        assert_eq!(level(&c), Level::Warn);
        assert!(c.detail.contains("another user"));
        assert_eq!(exit_code(&[c]), 0);
        // With no daemon there is nothing proving VMs can run, so it stays a failure.
        assert_eq!(level(&check_kvm(true, false, Some(false))), Level::Fail);
        // A missing /dev/kvm fails regardless of the daemon.
        assert_eq!(level(&check_kvm(false, false, Some(true))), Level::Fail);
    }

    #[test]
    fn runner_entitlement_states() {
        let p = Path::new("/opt/homebrew/bin/fluxvm-vz-runner");
        assert_eq!(
            level(&check_runner_entitlement(Some(p), Some(true))),
            Level::Ok
        );
        assert_eq!(
            level(&check_runner_entitlement(Some(p), Some(false))),
            Level::Fail
        );
        assert_eq!(level(&check_runner_entitlement(Some(p), None)), Level::Skip);
        assert_eq!(level(&check_runner_entitlement(None, None)), Level::Fail);
    }

    #[test]
    fn an_installed_but_unloaded_agent_is_named() {
        let a = |l: &str, loaded| AgentState {
            label: l.into(),
            loaded,
        };
        assert_eq!(level(&check_agents_loaded(&[])), Level::Skip);
        assert_eq!(
            level(&check_agents_loaded(&[a("dev.zyvor.fluxvm", true)])),
            Level::Ok
        );
        let c = check_agents_loaded(&[
            a("dev.zyvor.fluxvm", true),
            a("dev.zyvor.fluxvm.kube", false),
        ]);
        assert_eq!(level(&c), Level::Warn);
        assert!(c.detail.contains("dev.zyvor.fluxvm.kube") && !c.detail.contains("fluxvm,"));
    }

    #[test]
    fn every_fluxvm_plist_is_found() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("Library/LaunchAgents");
        std::fs::create_dir_all(&d).unwrap();
        for n in [
            "dev.zyvor.fluxvm.plist",
            "dev.zyvor.fluxvm.kube.plist",
            "com.other.plist",
        ] {
            std::fs::write(d.join(n), "").unwrap();
        }
        let labels: Vec<String> = fluxvm_plists(t.path()).into_iter().map(|p| p.0).collect();
        assert_eq!(labels, ["dev.zyvor.fluxvm", "dev.zyvor.fluxvm.kube"]);
    }

    #[test]
    fn stale_cellar_path_is_reported_with_the_repair_command() {
        let refs = vec![
            PathRef {
                what: "MCP claude-code".into(),
                path: "/opt/homebrew/Cellar/fluxvm/0.4.4/bin/fluxctl".into(),
                exists: false,
            },
            PathRef {
                what: "LaunchAgent".into(),
                path: "/opt/homebrew/bin/fluxctl".into(),
                exists: true,
            },
        ];
        let c = check_stale_paths(&refs);
        assert_eq!(level(&c), Level::Warn);
        assert!(c.detail.contains("0.4.4"));
        assert!(
            !c.detail.contains("LaunchAgent ->"),
            "only dead entries are listed"
        );
        let fix = c.fix.unwrap();
        assert!(fix.contains("mcp install") && fix.contains("doctor --fix"));
        assert_eq!(level(&check_stale_paths(&[])), Level::Skip);
    }

    #[test]
    fn memory_headroom_matches_the_placement_rule() {
        // 8 GiB: reserve max(3 GiB, 2 GiB) = 3 GiB, 5 GiB left.
        let c = check_memory(Some(8 * 1024));
        assert_eq!(level(&c), Level::Ok);
        assert!(c.detail.contains("5120"));
        // 4 GiB leaves 1 GiB.
        assert_eq!(level(&check_memory(Some(4 * 1024))), Level::Warn);
        assert_eq!(level(&check_memory(None)), Level::Skip);
    }

    #[test]
    fn locked_or_absent_session_warns_with_the_unattended_hosts_fix() {
        for s in [Session::Locked, Session::NoSession] {
            let c = check_session(s);
            assert_eq!(level(&c), Level::Warn);
            assert!(c.fix.unwrap().contains("agent-density.md#unattended-hosts"));
        }
        assert_eq!(level(&check_session(Session::Unlocked)), Level::Ok);
        assert_eq!(level(&check_session(Session::Unknown)), Level::Skip);
    }

    #[test]
    fn cgroups_need_v2_with_the_controllers() {
        assert_eq!(level(&check_cgroups(None)), Level::Warn);
        let c = check_cgroups(Some("cpuset cpu io memory hugetlb pids rdma\n"));
        assert_eq!(level(&c), Level::Ok);
        let c = check_cgroups(Some("cpu memory\n"));
        assert_eq!(level(&c), Level::Warn);
        assert!(c.detail.contains("io, pids, cpuset"), "{}", c.detail);
        // a controller name that only contains a needed one does not count
        assert_eq!(
            level(&check_cgroups(Some("cpuacct memory io pids cpuset"))),
            Level::Warn
        );
    }

    #[test]
    fn open_file_limit_thresholds() {
        assert_eq!(level(&check_open_files(Some(1024))), Level::Warn);
        assert!(
            check_open_files(Some(1024))
                .fix
                .unwrap()
                .contains("LimitNOFILE")
        );
        assert_eq!(level(&check_open_files(Some(4095))), Level::Warn);
        assert_eq!(level(&check_open_files(Some(4096))), Level::Ok);
        assert_eq!(level(&check_open_files(Some(1_048_576))), Level::Ok);
        assert_eq!(level(&check_open_files(None)), Level::Skip);
    }

    #[test]
    fn net_devices_tun_is_needed_vhost_is_optional() {
        assert_eq!(level(&check_net_devices(true, true)), Level::Ok);
        let c = check_net_devices(true, false);
        assert_eq!(level(&c), Level::Warn);
        assert!(c.fix.unwrap().contains("vhost_net"));
        let c = check_net_devices(false, true);
        assert_eq!(level(&c), Level::Warn);
        assert!(c.detail.contains("/dev/net/tun"));
        assert!(c.fix.unwrap().contains("modprobe tun"));
    }

    #[test]
    fn ip_forward_states() {
        assert_eq!(level(&check_ip_forward(Some(true))), Level::Ok);
        let c = check_ip_forward(Some(false));
        assert_eq!(level(&c), Level::Warn);
        assert!(c.fix.unwrap().contains("ip_forward=1"));
        assert_eq!(level(&check_ip_forward(None)), Level::Skip);
    }

    #[test]
    fn the_new_host_checks_never_fail_the_report() {
        let all = [
            check_cgroups(None),
            check_open_files(Some(1)),
            check_net_devices(false, false),
            check_ip_forward(Some(false)),
        ];
        assert!(all.iter().all(|c| level(c) == Level::Warn));
        assert_eq!(exit_code(&all), 0);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn open_files_soft_reads_this_process() {
        assert!(open_files_soft().is_some_and(|n| n > 0));
    }

    #[test]
    fn exit_code_is_nonzero_only_for_failures() {
        let warn = Check::warn("a", "d", "f");
        let fail = Check::fail("b", "d", "f");
        assert_eq!(exit_code(std::slice::from_ref(&warn)), 0);
        assert_eq!(exit_code(&[warn, fail]), 1);
    }

    #[test]
    fn json_report_carries_level_and_fix() {
        let v = to_json(&[Check::fail("daemon", "down", "fluxctl serve")]);
        assert_eq!(v["ok"], false);
        assert_eq!(v["checks"][0]["level"], "FAIL");
        assert_eq!(v["checks"][0]["fix"], "fluxctl serve");
    }

    #[test]
    fn plist_program_reads_the_first_argument() {
        let t = "<dict><key>Label</key><string>x</string><key>ProgramArguments</key><array><string>/opt/homebrew/bin/fluxctl</string><string>serve</string></array></dict>";
        assert_eq!(
            plist_program(t).as_deref(),
            Some("/opt/homebrew/bin/fluxctl")
        );
        assert_eq!(plist_program("<dict></dict>"), None);
    }

    #[test]
    fn free_bytes_reads_an_existing_directory() {
        let d = tempfile::tempdir().unwrap();
        assert!(free_bytes(&d.path().join("not/created/yet")).is_some());
    }
}
