// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Real details about the machine the daemon runs on, for Studio's "Host details" cards and `GET /v1/host/details`.
//!
//! Everything is read-only: files under /proc, /sys, /etc/os-release, `sysctl`/`sw_vers`/`vm_stat`/`pmset`/`diskutil`
//! (fixed binaries, fixed arguments, short timeout, capped output) and `getifaddrs`. Nothing is written, no secret is
//! read (no serial numbers, no UUIDs, no environment, no command lines). The Linux collector takes a filesystem
//! root, the macOS one takes the recorded text of the commands, so both are unit-tested from fixtures on any OS.
//! Where something cannot be read the section says `unknown` with the reason; it never guesses.
//!
//! The shape is the same on both platforms (`platform` says which); platform-only facts live under `linux` or
//! `macos` (the other is `null`).

use crate::detect::{Os, Probes};
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::Read;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const SCHEMA: u32 = 1;
const GIB: u64 = 1 << 30;
/// Below this, the volume holding FluxVM's state cannot hold a useful image.
pub const DISK_BLOCK_BYTES: u64 = 5 * GIB;
pub const DISK_WARN_BYTES: u64 = 20 * GIB;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HostDetails {
    pub schema: u32,
    /// `linux` or `macos`.
    pub platform: String,
    pub collected_at: u64,
    pub system: System,
    pub cpu: Cpu,
    pub memory: Memory,
    pub load: Load,
    pub virtualization: Virtualization,
    pub storage: Storage,
    pub network: Vec<Nic>,
    /// GPUs and network controllers on the PCI bus (Linux), names only.
    pub pci: Vec<PciDevice>,
    pub tools: Vec<Tool>,
    pub power: Option<Power>,
    pub readiness: Readiness,
    pub linux: Option<LinuxFacts>,
    pub macos: Option<MacFacts>,
    /// Sections that could not be read, with why.
    pub unknown: Vec<Unknown>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct System {
    pub hostname: Option<String>,
    pub os_name: Option<String>,
    pub os_version: Option<String>,
    pub os_build: Option<String>,
    pub kernel: Option<String>,
    pub arch: String,
    pub model: Option<String>,
    pub uptime_secs: Option<u64>,
    pub boot_time: Option<u64>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct Cpu {
    pub model: Option<String>,
    pub sockets: Option<u32>,
    pub cores: Option<u32>,
    pub threads: Option<u32>,
    /// Apple silicon: the values sysctl reports per performance level, as reported (they need not add up to `cores`).
    pub levels: Vec<CpuLevel>,
    /// `vt-x`, `amd-v`, `apple-hypervisor` or `none`.
    pub virt_extension: String,
    /// Flags that matter to VMs, those present only: `ept`, `avx2`, `avx512f`, `sev`, `tdx`, `npt`.
    pub vm_flags: Vec<String>,
    pub numa_nodes: Option<u32>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct CpuLevel {
    pub name: String,
    pub physical: u32,
    pub logical: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct Memory {
    pub total_bytes: Option<u64>,
    pub available_bytes: Option<u64>,
    pub swap_total_bytes: Option<u64>,
    pub swap_free_bytes: Option<u64>,
    pub hugepages_total: Option<u64>,
    pub hugepage_size_bytes: Option<u64>,
    /// macOS `normal`, `warning`, `critical`; Linux: PSI `some avg10` of memory as a percentage in `pressure_pct`.
    pub pressure: Option<String>,
    pub pressure_pct: Option<f64>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct Load {
    pub one: Option<f64>,
    pub five: Option<f64>,
    pub fifteen: Option<f64>,
    /// Linux PSI `some avg10`, percent.
    pub psi_cpu_pct: Option<f64>,
    pub psi_io_pct: Option<f64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Virtualization {
    /// `bare-metal`, `vm` or `unknown`.
    pub role: String,
    pub product: Option<String>,
    pub how: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct Storage {
    pub devices: Vec<BlockDevice>,
    pub volumes: Vec<Volume>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BlockDevice {
    pub name: String,
    pub size_bytes: u64,
    /// `nvme`, `ssd`, `hdd`.
    pub kind: String,
    pub removable: bool,
    pub model: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Volume {
    /// What FluxVM keeps there: `state`, `run`, `images`, `data volume`.
    pub role: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    /// Path of the directory: admin only (emptied by [`HostDetails::redact`]).
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Nic {
    pub name: String,
    /// `physical`, `bridge`, `virtual`, `tunnel`, `loopback`.
    pub kind: String,
    /// `up`, `down`, `unknown`.
    pub state: String,
    pub speed_mbps: Option<u32>,
    /// Has an address that is routable on the internet.
    pub public: bool,
    /// Admin only.
    pub addresses: Vec<String>,
    /// Admin only.
    pub mac: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PciDevice {
    /// `gpu` or `network`.
    pub class: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Tool {
    pub name: String,
    /// `found` or `missing`.
    pub state: String,
    pub version: Option<String>,
    /// The config names it (so missing matters).
    pub required_by_config: bool,
    /// Admin only.
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Power {
    /// `ac`, `battery`.
    pub source: String,
    pub battery: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Reason {
    /// `blocker`, `warning`, `info`.
    pub severity: String,
    pub code: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Readiness {
    /// `ready`, `ready-with-warnings`, `not-ready`.
    pub verdict: String,
    pub summary: String,
    pub reasons: Vec<Reason>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LinuxFacts {
    pub kvm_present: bool,
    /// The daemon's user can open /dev/kvm read-write.
    pub kvm_accessible: bool,
    pub iommu_groups: u32,
    pub vfio_ready: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct MacFacts {
    pub chip: Option<String>,
    /// `kern.hv_support`: Hypervisor.framework can run VMs.
    pub hypervisor_framework: bool,
    /// The `vz` backend (Virtualization.framework): Apple silicon with Hypervisor support.
    pub virtualization_framework: bool,
    pub macos_guests: bool,
    pub rosetta_installed: bool,
    pub rosetta_for_linux_vms: bool,
    /// Nested virtualization: `yes`/`no`/`unknown` (M3 or newer on macOS 15+ supports it).
    pub nested_virtualization: String,
    pub thermal: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Unknown {
    pub section: String,
    pub reason: String,
}

impl HostDetails {
    /// For a read-only caller: no directory paths, no addresses, no MACs, no binary paths.
    pub fn redact(&mut self) {
        for v in &mut self.storage.volumes {
            v.path = None;
        }
        for n in &mut self.network {
            n.addresses.clear();
            n.mac = None;
        }
        for t in &mut self.tools {
            t.path = None;
        }
    }

    /// Plain text for a support ticket (the "Copy as text" button builds the same in the UI; this one is for `fluxctl`).
    pub fn as_text(&self) -> String {
        let mut o = String::new();
        let s = &self.system;
        o += &format!(
            "{} {} {} ({}), kernel {}, {}\n",
            s.hostname.as_deref().unwrap_or("?"),
            s.os_name.as_deref().unwrap_or("?"),
            s.os_version.as_deref().unwrap_or("?"),
            s.os_build.as_deref().unwrap_or(""),
            s.kernel.as_deref().unwrap_or("?"),
            s.arch
        );
        o += &format!(
            "CPU {} cores {:?} threads {:?}\n",
            self.cpu.model.as_deref().unwrap_or("?"),
            self.cpu.cores,
            self.cpu.threads
        );
        o += &format!(
            "Memory total {:?} available {:?}\n",
            self.memory.total_bytes, self.memory.available_bytes
        );
        o += &format!(
            "Verdict {}: {}\n",
            self.readiness.verdict, self.readiness.summary
        );
        for r in &self.readiness.reasons {
            o += &format!("  [{}] {}\n", r.severity, r.text);
        }
        o
    }
}

// ---------------------------------------------------------------------------------------------------------------
// small helpers

fn read(root: &Path, abs: &str) -> Option<String> {
    let mut s = String::new();
    std::fs::File::open(root.join(abs.trim_start_matches('/')))
        .ok()?
        .take(256 * 1024)
        .read_to_string(&mut s)
        .ok()?;
    Some(s)
}

fn read_trim(root: &Path, abs: &str) -> Option<String> {
    read(root, abs)
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn read_u64(root: &Path, abs: &str) -> Option<u64> {
    read_trim(root, abs)?.parse().ok()
}

/// total, available-to-unprivileged bytes of the filesystem holding `path` (nearest existing parent).
pub fn statvfs(path: &Path) -> Option<(u64, u64)> {
    let mut p = path;
    while !p.exists() {
        p = p.parent()?;
    }
    let c = std::ffi::CString::new(p.to_str()?).ok()?;
    // SAFETY: `c` is NUL-terminated and `st` is a plain-old-data out parameter that statvfs fills.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    #[allow(clippy::unnecessary_cast)]
    Some((
        (st.f_blocks as u64).saturating_mul(st.f_frsize as u64),
        (st.f_bavail as u64).saturating_mul(st.f_frsize as u64),
    ))
}

/// Runs a fixed binary with fixed arguments: cleared environment, no stdin, 3 s limit, 256 KiB of output.
pub fn run_fixed(bin: &str, args: &[&str]) -> Option<String> {
    if !Path::new(bin).is_file() {
        return None;
    }
    let mut child = Command::new(bin)
        .args(args)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut b = vec![];
        let _ = (&mut out).take(256 * 1024).read_to_end(&mut b);
        b
    });
    let end = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    String::from_utf8(reader.join().ok()?).ok()
}

/// A routable address: not loopback, private, link-local, unique-local, multicast or documentation.
pub fn is_public(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let o = a.octets();
            !(a.is_loopback()
                || a.is_private()
                || a.is_link_local()
                || a.is_multicast()
                || a.is_unspecified()
                || a.is_broadcast()
                || (o[0] == 100 && (64..128).contains(&o[1]))
                || o[0] == 0
                || (o[0] == 192 && o[1] == 0 && o[2] == 2)
                || (o[0] == 198 && o[1] == 51 && o[2] == 100)
                || (o[0] == 203 && o[1] == 0 && o[2] == 113))
        }
        IpAddr::V6(a) => {
            let s = a.segments();
            !(a.is_loopback()
                || a.is_unspecified()
                || a.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00
                || (s[0] & 0xffc0) == 0xfe80
                || s[0] == 0x2001 && s[1] == 0xdb8)
        }
    }
}

#[derive(Debug, Clone)]
pub struct IfAddr {
    pub name: String,
    pub addr: IpAddr,
    pub up: bool,
}

/// Interface addresses from `getifaddrs` (both OSes). Empty on failure.
pub fn ifaddrs() -> Vec<IfAddr> {
    let mut out = vec![];
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills a linked list we only read and then free with freeifaddrs.
    unsafe {
        if libc::getifaddrs(&mut head) != 0 {
            return out;
        }
        let mut cur = head;
        while !cur.is_null() {
            let ifa = &*cur;
            if !ifa.ifa_addr.is_null() {
                let name = std::ffi::CStr::from_ptr(ifa.ifa_name)
                    .to_string_lossy()
                    .into_owned();
                let up = ifa.ifa_flags & (libc::IFF_UP as u32) != 0;
                let fam = (*ifa.ifa_addr).sa_family as i32;
                let addr = if fam == libc::AF_INET {
                    let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                    Some(IpAddr::from(sin.sin_addr.s_addr.to_ne_bytes()))
                } else if fam == libc::AF_INET6 {
                    let sin6 = &*(ifa.ifa_addr as *const libc::sockaddr_in6);
                    Some(IpAddr::from(sin6.sin6_addr.s6_addr))
                } else {
                    None
                };
                if let Some(addr) = addr {
                    out.push(IfAddr { name, addr, up });
                }
            }
            cur = ifa.ifa_next;
        }
        libc::freeifaddrs(head);
    }
    out
}

/// Interface names with their flags from `getifaddrs`, including ones with no IP address (macOS has no /sys).
pub fn ifnames() -> BTreeMap<String, bool> {
    let mut out = BTreeMap::new();
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: as in `ifaddrs`.
    unsafe {
        if libc::getifaddrs(&mut head) != 0 {
            return out;
        }
        let mut cur = head;
        while !cur.is_null() {
            let ifa = &*cur;
            let name = std::ffi::CStr::from_ptr(ifa.ifa_name)
                .to_string_lossy()
                .into_owned();
            let up = ifa.ifa_flags & (libc::IFF_UP as u32) != 0
                && ifa.ifa_flags & (libc::IFF_RUNNING as u32) != 0;
            let e = out.entry(name).or_insert(false);
            *e |= up;
            cur = ifa.ifa_next;
        }
        libc::freeifaddrs(head);
    }
    out
}

/// A tiny reader for the `<key>K</key><string|integer|true/|false/>` pairs of an XML plist.
pub fn plist_value(text: &str, key: &str) -> Option<String> {
    let after = text.split(&format!("<key>{key}</key>")).nth(1)?;
    let v = after.trim_start();
    if v.starts_with("<true/>") {
        return Some("true".into());
    }
    if v.starts_with("<false/>") {
        return Some("false".into());
    }
    let open = v.find('>')?;
    let close = v[open..].find("</")? + open;
    Some(v[open + 1..close].trim().to_owned())
}

fn pct(v: Option<f64>) -> Option<f64> {
    v.map(|x| (x * 10.0).round() / 10.0)
}

/// `some avg10=0.00 avg60=..` from a PSI file.
fn psi(root: &Path, abs: &str) -> Option<f64> {
    let t = read(root, abs)?;
    let line = t.lines().find(|l| l.starts_with("some"))?;
    let v = line
        .split_whitespace()
        .find_map(|w| w.strip_prefix("avg10="))?;
    pct(v.parse().ok())
}

// ---------------------------------------------------------------------------------------------------------------
// inputs shared by both collectors

/// What the daemon's config and state tell the collector. Paths are the directories FluxVM writes to.
#[derive(Debug, Clone, Default)]
pub struct Context {
    pub now: u64,
    pub dirs: Vec<(String, PathBuf)>,
    /// `(tool name, binary as configured)`; missing ones are flagged.
    pub required_tools: Vec<(String, String)>,
    /// Looked up too but not required: `(name, binary)`.
    pub optional_tools: Vec<(String, String)>,
    pub ifaddrs: Vec<IfAddr>,
    pub ifnames: BTreeMap<String, bool>,
}

fn resolve_tool(root: &Path, bin: &str, path_env: &[PathBuf]) -> Option<PathBuf> {
    let probe = |p: &Path| -> bool {
        let rel = p.to_string_lossy();
        root.join(rel.trim_start_matches('/')).is_file()
    };
    if bin.contains('/') {
        return probe(Path::new(bin)).then(|| PathBuf::from(bin));
    }
    let fixed = [
        "/usr/local/bin",
        "/usr/bin",
        "/bin",
        "/usr/local/sbin",
        "/usr/sbin",
        "/opt/homebrew/bin",
        "/opt/bin",
        "/snap/bin",
        "/usr/libexec",
        "/usr/lib/qemu",
        "/usr/libexec/qemu",
    ];
    path_env
        .iter()
        .map(|d| d.as_path())
        .chain(fixed.iter().map(Path::new))
        .map(|d| d.join(bin))
        .find(|p| probe(p))
}

fn tools(root: &Path, ctx: &Context, probes: &dyn Probes, path_env: &[PathBuf]) -> Vec<Tool> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = vec![];
    for (list, required) in [(&ctx.required_tools, true), (&ctx.optional_tools, false)] {
        for (name, bin) in list {
            if !seen.insert(name.clone()) {
                continue;
            }
            let found = resolve_tool(root, bin, path_env);
            out.push(Tool {
                name: name.clone(),
                state: if found.is_some() { "found" } else { "missing" }.into(),
                version: found.as_ref().and_then(|p| probes.version_of(p)),
                required_by_config: required,
                path: found.map(|p| p.to_string_lossy().into_owned()),
            });
        }
    }
    out
}

fn volumes(ctx: &Context) -> Vec<Volume> {
    ctx.dirs
        .iter()
        .filter_map(|(role, p)| {
            let (t, f) = statvfs(p)?;
            Some(Volume {
                role: role.clone(),
                total_bytes: t,
                free_bytes: f,
                path: Some(p.to_string_lossy().into_owned()),
            })
        })
        .collect()
}

fn reason(sev: &str, code: &str, text: impl Into<String>) -> Reason {
    Reason {
        severity: sev.into(),
        code: code.into(),
        text: text.into(),
    }
}

fn verdict(reasons: Vec<Reason>) -> Readiness {
    let blockers = reasons.iter().filter(|r| r.severity == "blocker").count();
    let warns = reasons.iter().filter(|r| r.severity == "warning").count();
    let (v, s) = if blockers > 0 {
        (
            "not-ready",
            format!("This host cannot run VMs yet: {blockers} thing(s) must be fixed."),
        )
    } else if warns > 0 {
        (
            "ready-with-warnings",
            format!("This host can run VMs, with {warns} thing(s) worth fixing."),
        )
    } else {
        ("ready", "This host is ready to run VMs.".to_owned())
    };
    Readiness {
        verdict: v.into(),
        summary: s,
        reasons,
    }
}

fn disk_reasons(vols: &[Volume], reasons: &mut Vec<Reason>) {
    if let Some(v) = vols
        .iter()
        .find(|v| v.role == "state")
        .or_else(|| vols.iter().find(|v| v.role == "data volume"))
    {
        if v.free_bytes < DISK_BLOCK_BYTES {
            reasons.push(reason("blocker", "disk-full", format!("Only {} GiB free where FluxVM keeps VM disks and images; VM creation will fail.", v.free_bytes / GIB)));
        } else if v.free_bytes < DISK_WARN_BYTES {
            reasons.push(reason("warning", "disk-low", format!("Only {} GiB free where FluxVM keeps VM disks and images; free space or move the state directory.", v.free_bytes / GIB)));
        }
    }
}

fn tool_reasons(tools: &[Tool], backends: &[&str], reasons: &mut Vec<Reason>) {
    for t in tools
        .iter()
        .filter(|t| t.required_by_config && t.state == "missing")
    {
        let fatal = backends.contains(&t.name.as_str());
        reasons.push(reason(
            "warning",
            "tool-missing",
            format!(
                "{} is named in the config but not found on this host{}.",
                t.name,
                if fatal {
                    ": that backend cannot start VMs"
                } else {
                    ""
                }
            ),
        ));
    }
    let any_backend = tools
        .iter()
        .any(|t| backends.contains(&t.name.as_str()) && t.state == "found");
    if !any_backend
        && !backends.is_empty()
        && tools.iter().any(|t| backends.contains(&t.name.as_str()))
    {
        reasons.push(reason("blocker", "no-hypervisor", "None of the hypervisors FluxVM uses (QEMU, Cloud Hypervisor, Firecracker) was found on this host."));
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Linux

fn pci_names(root: &Path) -> BTreeMap<(String, String), String> {
    // vendor ids map to their own name under ("vendor", id); devices under (vendor, device).
    let mut out = BTreeMap::new();
    for p in [
        "/usr/share/hwdata/pci.ids",
        "/usr/share/misc/pci.ids",
        "/usr/share/pci.ids",
    ] {
        if let Some(t) = read(root, p) {
            let mut vendor = String::new();
            for l in t.lines() {
                if l.starts_with('#') || l.trim().is_empty() {
                    continue;
                }
                if l.starts_with("C ") {
                    break;
                }
                if !l.starts_with('\t') {
                    if let Some((id, name)) = l.split_once("  ") {
                        vendor = id.to_owned();
                        out.insert(("vendor".to_owned(), id.to_owned()), name.trim().to_owned());
                    }
                } else if !l.starts_with("\t\t")
                    && let Some((id, name)) = l.trim_start_matches('\t').split_once("  ")
                {
                    out.insert((vendor.clone(), id.to_owned()), name.trim().to_owned());
                }
            }
            break;
        }
    }
    out
}

fn short_vendor(n: &str) -> String {
    let n = n.split(" [").next().unwrap_or(n);
    n.replace(" Corporation", "")
        .replace(" Electronics Corporation", "")
        .replace(", Inc.", "")
        .replace(" Inc.", "")
        .trim()
        .to_owned()
}

fn linux_pci(root: &Path) -> Vec<PciDevice> {
    let Ok(rd) = std::fs::read_dir(root.join("sys/bus/pci/devices")) else {
        return vec![];
    };
    let names = pci_names(root);
    let mut out = vec![];
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let dir = e.path();
        let class = std::fs::read_to_string(dir.join("class")).unwrap_or_default();
        let class = class.trim().trim_start_matches("0x");
        let kind = match class.get(..2) {
            Some("03") => "gpu",
            Some("02") => "network",
            _ => continue,
        };
        let id = |f: &str| {
            std::fs::read_to_string(dir.join(f))
                .unwrap_or_default()
                .trim()
                .trim_start_matches("0x")
                .to_lowercase()
        };
        let (v, d) = (id("vendor"), id("device"));
        let name = match (
            names.get(&("vendor".to_owned(), v.clone())),
            names.get(&(v.clone(), d.clone())),
        ) {
            (Some(vn), Some(dn)) => format!(
                "{} {}",
                short_vendor(vn),
                dn.split(" [").next().unwrap_or(dn).trim()
            ),
            (Some(vn), None) => format!("{} device {d}", short_vendor(vn)),
            _ => format!("PCI {v}:{d}"),
        };
        out.push(PciDevice {
            class: kind.into(),
            name,
        });
    }
    out
}

fn linux_cpu(root: &Path) -> (Cpu, bool) {
    let text = read(root, "/proc/cpuinfo").unwrap_or_default();
    let mut model = None;
    let mut threads = 0u32;
    let mut sockets = std::collections::BTreeSet::new();
    let mut cores_per_socket = None;
    let mut flags: Vec<String> = vec![];
    for l in text.lines() {
        let Some((k, v)) = l.split_once(':') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "model name" if model.is_none() => model = Some(v.to_owned()),
            "processor" => threads += 1,
            "physical id" => {
                sockets.insert(v.to_owned());
            }
            "cpu cores" if cores_per_socket.is_none() => cores_per_socket = v.parse::<u32>().ok(),
            "flags" if flags.is_empty() => {
                flags = v.split_whitespace().map(str::to_owned).collect()
            }
            _ => {}
        }
    }
    let has = |f: &str| flags.iter().any(|x| x == f);
    let virt = if has("vmx") {
        "vt-x"
    } else if has("svm") {
        "amd-v"
    } else {
        "none"
    };
    let vm_flags: Vec<String> = [
        "ept",
        "npt",
        "avx2",
        "avx512f",
        "sev",
        "sev_es",
        "tdx_guest",
        "tdx",
    ]
    .iter()
    .filter(|f| has(f))
    .map(|f| f.to_string())
    .collect();
    let sock_n = (!sockets.is_empty()).then_some(sockets.len() as u32);
    let cores = match (sock_n, cores_per_socket) {
        (Some(s), Some(c)) => Some(s * c),
        _ => None,
    };
    let numa = std::fs::read_dir(root.join("sys/devices/system/node"))
        .ok()
        .map(|rd| {
            rd.flatten()
                .filter(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .strip_prefix("node")
                        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                })
                .count() as u32
        });
    let hyp = has("hypervisor");
    (
        Cpu {
            model,
            sockets: sock_n,
            cores,
            threads: (threads > 0).then_some(threads),
            levels: vec![],
            virt_extension: virt.into(),
            vm_flags,
            numa_nodes: numa,
        },
        hyp,
    )
}

fn meminfo(root: &Path) -> Memory {
    let t = read(root, "/proc/meminfo").unwrap_or_default();
    let kb = |key: &str| {
        t.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
            .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
    };
    let hp_total = kb("HugePages_Total");
    Memory {
        total_bytes: kb("MemTotal").map(|v| v * 1024),
        available_bytes: kb("MemAvailable").map(|v| v * 1024),
        swap_total_bytes: kb("SwapTotal").map(|v| v * 1024),
        swap_free_bytes: kb("SwapFree").map(|v| v * 1024),
        hugepages_total: hp_total,
        hugepage_size_bytes: kb("Hugepagesize").map(|v| v * 1024),
        pressure: None,
        pressure_pct: psi(root, "/proc/pressure/memory"),
    }
}

fn linux_block(root: &Path) -> Vec<BlockDevice> {
    let Ok(rd) = std::fs::read_dir(root.join("sys/block")) else {
        return vec![];
    };
    let mut out = vec![];
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if ["loop", "ram", "zram", "dm-", "md", "sr", "fd", "nbd"]
            .iter()
            .any(|p| name.starts_with(p))
        {
            continue;
        }
        let d = format!("/sys/block/{name}");
        let Some(sectors) = read_u64(root, &format!("{d}/size")) else {
            continue;
        };
        let rotational = read_u64(root, &format!("{d}/queue/rotational")) == Some(1);
        out.push(BlockDevice {
            kind: if name.starts_with("nvme") {
                "nvme"
            } else if rotational {
                "hdd"
            } else {
                "ssd"
            }
            .into(),
            size_bytes: sectors * 512,
            removable: read_u64(root, &format!("{d}/removable")) == Some(1),
            model: read_trim(root, &format!("{d}/device/model")),
            name,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn linux_nics(root: &Path, ctx: &Context) -> Vec<Nic> {
    let Ok(rd) = std::fs::read_dir(root.join("sys/class/net")) else {
        return vec![];
    };
    let mut out = vec![];
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let d = format!("/sys/class/net/{name}");
        let exists = |rel: &str| root.join(format!("sys/class/net/{name}/{rel}")).exists();
        let kind = if name == "lo" {
            "loopback"
        } else if exists("bridge") {
            "bridge"
        } else if exists("tun_flags")
            || name.starts_with("tun")
            || name.starts_with("wg")
            || name.starts_with("tailscale")
        {
            "tunnel"
        } else if exists("device") {
            "physical"
        } else {
            "virtual"
        };
        let state = match read_trim(root, &format!("{d}/operstate")).as_deref() {
            Some("up") => "up",
            Some("down") => "down",
            Some("unknown") if ctx.ifnames.get(&name).copied().unwrap_or(false) => "up",
            _ => "unknown",
        };
        let addrs: Vec<&IfAddr> = ctx.ifaddrs.iter().filter(|a| a.name == name).collect();
        let speed = read_trim(root, &format!("{d}/speed"))
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|s| *s > 0)
            .map(|s| s as u32);
        out.push(Nic {
            kind: kind.into(),
            state: state.into(),
            speed_mbps: speed,
            public: addrs.iter().any(|a| is_public(&a.addr)),
            addresses: addrs.iter().map(|a| a.addr.to_string()).collect(),
            mac: read_trim(root, &format!("{d}/address")).filter(|m| m != "00:00:00:00:00:00"),
            name,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn dmi_virt(root: &Path, hypervisor_flag: bool) -> Virtualization {
    let vendor = read_trim(root, "/sys/class/dmi/id/sys_vendor");
    let product = read_trim(root, "/sys/class/dmi/id/product_name");
    let joined = format!(
        "{} {}",
        vendor.clone().unwrap_or_default(),
        product.clone().unwrap_or_default()
    );
    let lower = joined.to_lowercase();
    let known = [
        "qemu",
        "kvm",
        "vmware",
        "virtualbox",
        "innotek",
        "xen",
        "amazon ec2",
        "google compute",
        "microsoft corporation virtual",
        "bochs",
        "parallels",
        "openstack",
        "digitalocean",
        "hetzner vserver",
    ];
    let is_vm_dmi = known.iter().any(|k| lower.contains(k));
    let label = (!joined.trim().is_empty()).then(|| joined.trim().to_owned());
    if is_vm_dmi || hypervisor_flag {
        Virtualization {
            role: "vm".into(),
            product: label,
            how: if is_vm_dmi {
                "firmware (DMI) names a hypervisor"
            } else {
                "the CPU reports a hypervisor flag"
            }
            .into(),
        }
    } else if label.is_some() {
        Virtualization {
            role: "bare-metal".into(),
            product: label,
            how: "firmware (DMI) names a hardware vendor and the CPU reports no hypervisor".into(),
        }
    } else {
        Virtualization {
            role: "unknown".into(),
            product: None,
            how: "no DMI information readable".into(),
        }
    }
}

/// `access(2)` for read+write: can this process open the device?
fn can_rw(p: &Path) -> bool {
    std::ffi::CString::new(p.to_string_lossy().as_bytes()).is_ok_and(|c| {
        // SAFETY: `c` is a valid NUL-terminated path.
        unsafe { libc::access(c.as_ptr(), libc::R_OK | libc::W_OK) == 0 }
    })
}

/// Linux collector: everything under `root` (`/` for real).
pub fn collect_linux(
    root: &Path,
    ctx: &Context,
    probes: &dyn Probes,
    path_env: &[PathBuf],
) -> HostDetails {
    let mut unknown = vec![];
    let osr = read(root, "/etc/os-release")
        .or_else(|| read(root, "/usr/lib/os-release"))
        .unwrap_or_default();
    let osv = |k: &str| {
        osr.lines().find_map(|l| {
            l.strip_prefix(&format!("{k}="))
                .map(|v| v.trim().trim_matches('"').to_owned())
        })
    };
    let uptime = read(root, "/proc/uptime")
        .and_then(|t| t.split_whitespace().next()?.parse::<f64>().ok())
        .map(|u| u as u64);
    let kernel = read_trim(root, "/proc/sys/kernel/osrelease");
    let system = System {
        hostname: read_trim(root, "/proc/sys/kernel/hostname")
            .or_else(|| read_trim(root, "/etc/hostname")),
        os_name: osv("PRETTY_NAME").or_else(|| osv("NAME")),
        os_version: osv("VERSION_ID"),
        os_build: None,
        kernel,
        arch: std::env::consts::ARCH.into(),
        model: read_trim(root, "/sys/class/dmi/id/product_name"),
        uptime_secs: uptime,
        boot_time: uptime.map(|u| ctx.now.saturating_sub(u)),
    };
    let (cpu, hyp_flag) = linux_cpu(root);
    if cpu.model.is_none() {
        unknown.push(Unknown {
            section: "cpu".into(),
            reason: "/proc/cpuinfo could not be read".into(),
        });
    }
    let memory = meminfo(root);
    let la = read(root, "/proc/loadavg").unwrap_or_default();
    let mut it = la.split_whitespace().map(|v| v.parse::<f64>().ok());
    let load = Load {
        one: it.next().flatten(),
        five: it.next().flatten(),
        fifteen: it.next().flatten(),
        psi_cpu_pct: psi(root, "/proc/pressure/cpu"),
        psi_io_pct: psi(root, "/proc/pressure/io"),
    };
    let kvm_p = root.join("dev/kvm");
    let kvm_present = kvm_p.exists();
    let kvm_accessible = kvm_present && can_rw(&kvm_p);
    let iommu_groups = std::fs::read_dir(root.join("sys/kernel/iommu_groups"))
        .map(|r| r.flatten().count() as u32)
        .unwrap_or(0);
    let vfio_ready =
        root.join("dev/vfio/vfio").exists() || root.join("sys/module/vfio_pci").exists();
    let storage = Storage {
        devices: linux_block(root),
        volumes: volumes(ctx),
    };
    if storage.devices.is_empty() {
        unknown.push(Unknown {
            section: "storage.devices".into(),
            reason:
                "/sys/block lists no disks this process can see (a container or restricted sandbox)"
                    .into(),
        });
    }
    let tools = tools(root, ctx, probes, path_env);
    let virt = dmi_virt(root, hyp_flag);

    let mut reasons = vec![];
    if !kvm_present {
        reasons.push(reason("blocker", "no-kvm", if virt.role == "vm" { "/dev/kvm is missing: this host is itself a VM without nested virtualization. Enable nested virtualization on the parent hypervisor." } else { "/dev/kvm is missing: hardware virtualization is off or the kvm module is not loaded. Enable VT-x/AMD-V in the firmware and `modprobe kvm`." }));
    } else if !kvm_accessible {
        reasons.push(reason("blocker", "kvm-access", "/dev/kvm exists but the FluxVM daemon's user cannot open it. Add that user to the `kvm` group or run the daemon as root."));
    }
    if cpu.virt_extension == "none" && cpu.model.is_some() && !kvm_present {
        reasons.push(reason(
            "warning",
            "no-cpu-virt",
            "The CPU reports neither vmx (Intel VT-x) nor svm (AMD-V).",
        ));
    }
    if iommu_groups == 0 {
        reasons.push(reason("info", "no-iommu", "The IOMMU is off (no groups): ordinary VMs are unaffected, GPU and device passthrough (VFIO) is not available. Enable intel_iommu=on / amd_iommu=on and VT-d in the firmware to use it."));
    } else if !vfio_ready {
        reasons.push(reason("info", "no-vfio", "IOMMU groups exist but the vfio-pci module is not loaded: passthrough needs `modprobe vfio-pci`."));
    }
    if virt.role == "vm" && kvm_present {
        reasons.push(reason(
            "info",
            "nested",
            "This host is itself a VM; FluxVM VMs run nested, which is slower than on bare metal.",
        ));
    }
    if let Some(a) = memory.available_bytes
        && a < GIB
    {
        reasons.push(reason(
            "warning",
            "low-memory",
            format!(
                "Only {} MiB of memory is available; new VMs may fail to start.",
                a / (1 << 20)
            ),
        ));
    }
    disk_reasons(&storage.volumes, &mut reasons);
    tool_reasons(
        &tools,
        &["qemu", "cloud-hypervisor", "firecracker"],
        &mut reasons,
    );
    let readiness = verdict(reasons);

    HostDetails {
        schema: SCHEMA,
        platform: "linux".into(),
        collected_at: ctx.now,
        system,
        cpu,
        memory,
        load,
        virtualization: virt,
        storage,
        network: linux_nics(root, ctx),
        pci: linux_pci(root),
        tools,
        power: None,
        readiness,
        linux: Some(LinuxFacts {
            kvm_present,
            kvm_accessible,
            iommu_groups,
            vfio_ready,
        }),
        macos: None,
        unknown,
    }
}

// ---------------------------------------------------------------------------------------------------------------
// macOS: parsers over recorded command output

/// The text of the fixed commands the macOS collector uses.
#[derive(Debug, Clone, Default)]
pub struct MacInputs {
    /// `sysctl <names...>` output (`name: value` lines).
    pub sysctl: String,
    /// SystemVersion.plist.
    pub system_version: String,
    pub vm_stat: String,
    pub pmset_batt: String,
    /// `diskutil info -plist <data volume>`.
    pub diskutil: String,
    pub rosetta_runtime: bool,
    pub rosetta_linux: bool,
    pub data_volume: Option<(u64, u64)>,
    pub arch: String,
}

pub const MAC_SYSCTLS: &[&str] = &[
    "hw.model",
    "hw.memsize",
    "hw.ncpu",
    "hw.physicalcpu",
    "hw.logicalcpu",
    "hw.perflevel0.name",
    "hw.perflevel0.physicalcpu",
    "hw.perflevel0.logicalcpu",
    "hw.perflevel1.name",
    "hw.perflevel1.physicalcpu",
    "hw.perflevel1.logicalcpu",
    "hw.perflevel2.name",
    "hw.perflevel2.physicalcpu",
    "hw.perflevel2.logicalcpu",
    "machdep.cpu.brand_string",
    "kern.hv_support",
    "kern.boottime",
    "kern.osrelease",
    "kern.osversion",
    "kern.hostname",
    "hw.pagesize",
    "hw.optional.arm64",
    "kern.memorystatus_vm_pressure_level",
    "vm.swapusage",
    "kern.hv_vmm_present",
];

/// Reads the real thing: fixed binaries, fixed arguments (read-only commands).
pub fn mac_inputs_real() -> MacInputs {
    // sysctl exits non-zero when one name is unknown on this macOS but still prints the others.
    let sysctl = run_fixed("/usr/sbin/sysctl", MAC_SYSCTLS).unwrap_or_default();
    let data = Path::new("/System/Volumes/Data");
    MacInputs {
        sysctl,
        system_version: std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist")
            .unwrap_or_default(),
        vm_stat: run_fixed("/usr/bin/vm_stat", &[]).unwrap_or_default(),
        pmset_batt: run_fixed("/usr/bin/pmset", &["-g", "batt"]).unwrap_or_default(),
        diskutil: run_fixed(
            "/usr/sbin/diskutil",
            &["info", "-plist", "/System/Volumes/Data"],
        )
        .unwrap_or_default(),
        rosetta_runtime: Path::new("/Library/Apple/usr/libexec/oah/libRosettaRuntime").exists(),
        rosetta_linux: Path::new("/Library/Apple/usr/libexec/oah/RosettaLinux").exists(),
        data_volume: statvfs(data),
        arch: std::env::consts::ARCH.to_owned(),
    }
}

fn sysctl_map(text: &str) -> BTreeMap<&str, &str> {
    text.lines()
        .filter_map(|l| l.split_once(": "))
        .map(|(k, v)| (k.trim(), v.trim()))
        .collect()
}

/// `Apple M6` -> 6 (the generation), for the nested-virtualization rule.
fn apple_generation(chip: &str) -> Option<u32> {
    let rest = chip.strip_prefix("Apple M")?;
    rest.chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()
}

fn vm_stat_available(text: &str) -> Option<u64> {
    let first = text.lines().next()?;
    let ps: u64 = first
        .split("page size of ")
        .nth(1)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    let pages = |k: &str| {
        text.lines().find_map(|l| {
            l.strip_prefix(k)?
                .trim()
                .trim_end_matches('.')
                .parse::<u64>()
                .ok()
        })
    };
    // What the system can hand out without paging: free + inactive + speculative + purgeable.
    Some(
        (pages("Pages free:")?
            + pages("Pages inactive:").unwrap_or(0)
            + pages("Pages speculative:").unwrap_or(0)
            + pages("Pages purgeable:").unwrap_or(0))
            * ps,
    )
}

fn swap(text: &str) -> (Option<u64>, Option<u64>) {
    let mut total = None;
    let mut free = None;
    let toks: Vec<&str> = text.split_whitespace().collect();
    for w in toks.windows(3) {
        let bytes = |s: &str| -> Option<u64> {
            let (n, u) = s.split_at(s.len().checked_sub(1)?);
            let v: f64 = n.parse().ok()?;
            let mul = match u {
                "K" => 1024.0,
                "M" => 1048576.0,
                "G" => 1073741824.0,
                _ => return None,
            };
            Some((v * mul) as u64)
        };
        if w[0] == "total" && w[1] == "=" {
            total = bytes(w[2]);
        }
        if w[0] == "free" && w[1] == "=" {
            free = bytes(w[2]);
        }
    }
    (total, free)
}

fn boottime(v: &str) -> Option<u64> {
    v.split("sec = ")
        .nth(1)?
        .split(',')
        .next()?
        .trim()
        .parse()
        .ok()
}

pub fn collect_macos(
    i: &MacInputs,
    ctx: &Context,
    probes: &dyn Probes,
    path_env: &[PathBuf],
    root: &Path,
) -> HostDetails {
    let s = sysctl_map(&i.sysctl);
    let num = |k: &str| s.get(k).and_then(|v| v.parse::<u64>().ok());
    let mut unknown = vec![];
    let chip = s.get("machdep.cpu.brand_string").map(|v| v.to_string());
    let arm = i.arch == "aarch64" || i.arch == "arm64" || num("hw.optional.arm64") == Some(1);
    let hv = num("kern.hv_support") == Some(1);
    let levels: Vec<CpuLevel> = (0..3)
        .filter_map(|n| {
            Some(CpuLevel {
                name: s.get(format!("hw.perflevel{n}.name").as_str())?.to_string(),
                physical: num(&format!("hw.perflevel{n}.physicalcpu"))? as u32,
                logical: num(&format!("hw.perflevel{n}.logicalcpu"))? as u32,
            })
        })
        .collect();
    let ver = plist_value(&i.system_version, "ProductVersion");
    let major: u32 = ver
        .as_deref()
        .and_then(|v| v.split('.').next()?.parse().ok())
        .unwrap_or(0);
    let boot = s.get("kern.boottime").and_then(|v| boottime(v));
    let system = System {
        hostname: s.get("kern.hostname").map(|v| v.to_string()),
        os_name: plist_value(&i.system_version, "ProductName"),
        os_version: ver,
        os_build: plist_value(&i.system_version, "ProductBuildVersion")
            .or_else(|| s.get("kern.osversion").map(|v| v.to_string())),
        kernel: s.get("kern.osrelease").map(|v| v.to_string()),
        arch: if arm { "arm64".into() } else { "x86_64".into() },
        model: s.get("hw.model").map(|v| v.to_string()),
        uptime_secs: boot.map(|b| ctx.now.saturating_sub(b)),
        boot_time: boot,
    };
    let cpu = Cpu {
        model: chip.clone(),
        sockets: Some(1),
        cores: num("hw.physicalcpu").map(|v| v as u32),
        threads: num("hw.logicalcpu").or(num("hw.ncpu")).map(|v| v as u32),
        levels,
        virt_extension: if hv { "apple-hypervisor" } else { "none" }.into(),
        vm_flags: vec![],
        numa_nodes: None,
    };
    let (sw_total, sw_free) = swap(s.get("vm.swapusage").copied().unwrap_or(""));
    let pressure = match num("kern.memorystatus_vm_pressure_level") {
        Some(1) => Some("normal"),
        Some(2) => Some("warning"),
        Some(4) => Some("critical"),
        _ => None,
    };
    let memory = Memory {
        total_bytes: num("hw.memsize"),
        available_bytes: vm_stat_available(&i.vm_stat),
        swap_total_bytes: sw_total,
        swap_free_bytes: sw_free,
        hugepages_total: None,
        hugepage_size_bytes: None,
        pressure: pressure.map(str::to_owned),
        pressure_pct: None,
    };
    if memory.available_bytes.is_none() {
        unknown.push(Unknown {
            section: "memory.available".into(),
            reason: "vm_stat could not be read".into(),
        });
    }
    let mut vols = volumes(ctx);
    if let Some((t, f)) = i.data_volume {
        vols.insert(
            0,
            Volume {
                role: "data volume".into(),
                total_bytes: t,
                free_bytes: f,
                path: None,
            },
        );
    }
    let devices = if let Some(total) =
        plist_value(&i.diskutil, "TotalSize").and_then(|v| v.parse::<u64>().ok())
    {
        vec![BlockDevice {
            name: plist_value(&i.diskutil, "VolumeName").unwrap_or_else(|| "Data".into()),
            size_bytes: total,
            kind: if plist_value(&i.diskutil, "SolidState").as_deref() == Some("true") {
                "ssd"
            } else {
                "hdd"
            }
            .into(),
            removable: plist_value(&i.diskutil, "Removable").as_deref() == Some("true")
                || plist_value(&i.diskutil, "Internal").as_deref() == Some("false"),
            model: plist_value(&i.diskutil, "FilesystemName"),
        }]
    } else {
        unknown.push(Unknown {
            section: "storage.devices".into(),
            reason: "diskutil could not be read".into(),
        });
        vec![]
    };
    let storage = Storage {
        devices,
        volumes: vols,
    };
    let nics: Vec<Nic> = ctx
        .ifnames
        .iter()
        .map(|(name, up)| {
            let kind = if name.starts_with("lo") {
                "loopback"
            } else if name.starts_with("bridge") {
                "bridge"
            } else if name.starts_with("utun")
                || name.starts_with("gif")
                || name.starts_with("stf")
                || name.starts_with("ipsec")
            {
                "tunnel"
            } else if name.starts_with("en") && !name.starts_with("ens") {
                "physical"
            } else {
                "virtual"
            };
            let addrs: Vec<&IfAddr> = ctx.ifaddrs.iter().filter(|a| &a.name == name).collect();
            Nic {
                name: name.clone(),
                kind: kind.into(),
                state: if *up { "up" } else { "down" }.into(),
                speed_mbps: None,
                public: addrs.iter().any(|a| is_public(&a.addr)),
                addresses: addrs.iter().map(|a| a.addr.to_string()).collect(),
                mac: None,
            }
        })
        .collect();
    let power = if i.pmset_batt.contains("AC Power") {
        Some(Power {
            source: "ac".into(),
            battery: i.pmset_batt.contains("InternalBattery"),
        })
    } else if i.pmset_batt.contains("Battery Power") {
        Some(Power {
            source: "battery".into(),
            battery: true,
        })
    } else {
        None
    };
    let vz = arm && hv && major >= 13;
    let nested = match (arm, apple_generation(chip.as_deref().unwrap_or(""))) {
        (true, Some(g)) if g >= 3 && major >= 15 => "yes",
        (true, Some(_)) => "no",
        _ => "unknown",
    };
    let mac = MacFacts {
        chip: chip.clone(),
        hypervisor_framework: hv,
        virtualization_framework: vz,
        macos_guests: arm && hv,
        rosetta_installed: i.rosetta_runtime,
        rosetta_for_linux_vms: i.rosetta_linux,
        nested_virtualization: nested.into(),
        thermal: "unknown".into(),
    };
    unknown.push(Unknown {
        section: "thermal".into(),
        reason:
            "macOS does not expose thermal pressure without root or private APIs; not collected"
                .into(),
    });
    let tools = tools(root, ctx, probes, path_env);
    let mut reasons = vec![];
    if !hv {
        reasons.push(reason("blocker", "no-hypervisor-framework", if arm { "kern.hv_support is 0: Hypervisor.framework is unavailable (a restricted environment or a nested macOS VM)." } else { "kern.hv_support is 0: this Intel Mac's CPU or macOS does not allow Hypervisor.framework, so VMs cannot run hardware-accelerated." }));
    }
    if !arm {
        reasons.push(reason("warning", "intel-mac", "This is an Intel Mac: the `vz` (Virtualization.framework) backend and macOS guests need Apple silicon; use QEMU or Linux guests only."));
    } else if major < 13 && major > 0 {
        reasons.push(reason("warning", "old-macos", "macOS is older than 13: some Virtualization.framework features (Linux boot via EFI, Rosetta in guests) are unavailable."));
    }
    if arm && !i.rosetta_runtime {
        reasons.push(reason("info", "no-rosetta", "Rosetta 2 is not installed: x86_64 Mac binaries will not run. Linux guests can still use Rosetta for Linux where present."));
    }
    disk_reasons(&storage.volumes, &mut reasons);
    if pressure == Some("critical") {
        reasons.push(reason(
            "warning",
            "memory-pressure",
            "macOS reports critical memory pressure: new VMs may be slow or fail.",
        ));
    }
    tool_reasons(
        &tools,
        &["qemu", "cloud-hypervisor", "firecracker"],
        &mut reasons,
    );
    let readiness = verdict(reasons);
    HostDetails {
        schema: SCHEMA,
        platform: "macos".into(),
        collected_at: ctx.now,
        system,
        cpu,
        memory,
        load: Load::default(),
        virtualization: Virtualization {
            role: if num("kern.hv_vmm_present") == Some(1) {
                "vm"
            } else {
                "bare-metal"
            }
            .into(),
            product: s.get("hw.model").map(|v| v.to_string()),
            how: "kern.hv_vmm_present".into(),
        },
        storage,
        network: nics,
        pci: vec![],
        tools,
        power,
        readiness,
        linux: None,
        macos: Some(mac),
        unknown,
    }
}

/// Collects for the platform this binary runs on (real files and commands).
pub fn collect_current(ctx: &Context, probes: &dyn Probes) -> HostDetails {
    let path_env: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    match Os::current() {
        Os::Linux => collect_linux(Path::new("/"), ctx, probes, &path_env),
        Os::Macos => collect_macos(&mac_inputs_real(), ctx, probes, &path_env, Path::new("/")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap as Map;

    struct NoProbe;
    impl Probes for NoProbe {
        fn version_of(&self, bin: &Path) -> Option<String> {
            match bin.file_name()?.to_str()? {
                "qemu-system-x86_64" => "10.2.1",
                "cloud-hypervisor" => "v53.0",
                "podman" => "5.7.0",
                "k3s-server" => "v1.36.6+k3s1",
                _ => return None,
            }
            .to_owned()
            .into()
        }
    }

    fn put(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    /// The real demo host: Ubuntu 26.04.1, Xeon E-2336, 12 threads, 30 GiB, 11 IOMMU groups, Matrox + 2x Broadcom.
    fn demo(root: &Path) -> Context {
        put(
            root,
            "etc/os-release",
            "PRETTY_NAME=\"Ubuntu 26.04.1 LTS\"\nNAME=\"Ubuntu\"\nVERSION_ID=\"26.04\"\n",
        );
        put(root, "proc/sys/kernel/osrelease", "7.0.0-48-generic\n");
        put(root, "proc/sys/kernel/hostname", "demo-host\n");
        put(root, "proc/uptime", "518400.55 4000000.0\n");
        let mut cpuinfo = String::new();
        for n in 0..12 {
            cpuinfo += &format!(
                "processor\t: {n}\nmodel name\t: Intel(R) Xeon(R) E-2336 CPU @ 2.90GHz\nphysical id\t: 0\ncpu cores\t: 6\nflags\t\t: fpu vmx ept avx2 avx512f sse4_2\n\n"
            );
        }
        put(root, "proc/cpuinfo", &cpuinfo);
        put(
            root,
            "proc/meminfo",
            "MemTotal:       32000000 kB\nMemAvailable:   28000000 kB\nSwapTotal:             0 kB\nSwapFree:              0 kB\nHugePages_Total:       0\nHugepagesize:       2048 kB\n",
        );
        put(root, "proc/loadavg", "0.52 0.40 0.35 1/800 1234\n");
        put(
            root,
            "proc/pressure/cpu",
            "some avg10=1.50 avg60=0.8 avg300=0.5 total=1\n",
        );
        put(
            root,
            "proc/pressure/memory",
            "some avg10=0.00 avg60=0.00 avg300=0.00 total=0\n",
        );
        put(
            root,
            "proc/pressure/io",
            "some avg10=0.25 avg60=0.1 avg300=0.0 total=9\n",
        );
        put(root, "dev/kvm", "");
        for g in 0..11 {
            std::fs::create_dir_all(root.join(format!("sys/kernel/iommu_groups/{g}"))).unwrap();
        }
        put(root, "sys/class/dmi/id/sys_vendor", "Dell Inc.\n");
        put(root, "sys/class/dmi/id/product_name", "PowerEdge R250\n");
        put(root, "sys/block/nvme0n1/size", "1920000000\n");
        put(root, "sys/block/nvme0n1/queue/rotational", "0\n");
        put(root, "sys/block/sda/size", "1000000\n");
        put(root, "sys/block/sda/queue/rotational", "1\n");
        put(root, "sys/block/loop0/size", "10\n");
        for (n, op, dev, addr) in [
            ("eno8303", "up", true, "aa:bb:cc:00:00:01"),
            ("cilium_host", "up", false, "aa:bb:cc:00:00:02"),
            ("virbr0", "down", false, "aa:bb:cc:00:00:03"),
            ("lo", "unknown", false, "00:00:00:00:00:00"),
        ] {
            put(
                root,
                &format!("sys/class/net/{n}/operstate"),
                &format!("{op}\n"),
            );
            put(
                root,
                &format!("sys/class/net/{n}/address"),
                &format!("{addr}\n"),
            );
            if dev {
                put(root, &format!("sys/class/net/{n}/device/x"), "");
                put(root, &format!("sys/class/net/{n}/speed"), "1000\n");
            }
        }
        put(root, "sys/class/net/virbr0/bridge/x", "");
        put(
            root,
            "usr/share/hwdata/pci.ids",
            "# x\n102b  Matrox Electronics Systems Ltd.\n\t0522  MGA G200e [Pilot] ServerEngines (SEP1)\n14e4  Broadcom Inc. and subsidiaries\n\t165f  NetXtreme BCM5720 Gigabit Ethernet PCIe\nC 03  Display controller\n",
        );
        for (i, (c, v, d)) in [
            ("0x030000", "0x102b", "0x0522"),
            ("0x020000", "0x14e4", "0x165f"),
            ("0x020000", "0x14e4", "0x165f"),
            ("0x060400", "0x8086", "0x1"),
        ]
        .iter()
        .enumerate()
        {
            put(
                root,
                &format!("sys/bus/pci/devices/0000:0{i}:00.0/class"),
                c,
            );
            put(
                root,
                &format!("sys/bus/pci/devices/0000:0{i}:00.0/vendor"),
                v,
            );
            put(
                root,
                &format!("sys/bus/pci/devices/0000:0{i}:00.0/device"),
                d,
            );
        }
        put(root, "usr/bin/qemu-system-x86_64", "");
        put(root, "usr/local/bin/cloud-hypervisor", "");
        put(root, "usr/bin/podman", "");
        put(root, "usr/local/bin/k3s-server", "");
        let state = root.join("var/lib/fluxvm");
        std::fs::create_dir_all(&state).unwrap();
        Context {
            now: 1_000_000,
            dirs: vec![("state".into(), state)],
            required_tools: vec![
                ("qemu".into(), "qemu-system-x86_64".into()),
                ("cloud-hypervisor".into(), "cloud-hypervisor".into()),
                ("firecracker".into(), "firecracker".into()),
                ("virtiofsd".into(), "virtiofsd".into()),
            ],
            optional_tools: vec![
                ("podman".into(), "podman".into()),
                ("k3s".into(), "k3s-server".into()),
            ],
            ifaddrs: vec![
                IfAddr {
                    name: "eno8303".into(),
                    addr: "203.0.113.9".parse().unwrap(),
                    up: true,
                },
                IfAddr {
                    name: "eno8303".into(),
                    addr: "8.8.4.4".parse().unwrap(),
                    up: true,
                },
                IfAddr {
                    name: "cilium_host".into(),
                    addr: "10.42.0.1".parse().unwrap(),
                    up: true,
                },
            ],
            ifnames: Map::new(),
        }
    }

    /// The committed JSON the UI mock serves: it must be exactly what the Rust struct serialises
    /// (regenerate: `UPDATE_GOLDEN=1 cargo test -p fluxvm-core golden`).
    fn golden(name: &str, d: &HostDetails) {
        let text = serde_json::to_string_pretty(d).unwrap() + "\n";
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../ui/dev/fixture")
            .join(name);
        if std::env::var_os("UPDATE_GOLDEN").is_some() {
            std::fs::write(&path, &text).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(&path).unwrap_or_default(),
            text,
            "{name} differs: UPDATE_GOLDEN=1"
        );
    }

    /// `demo` stands for another host, but its directories are on this machine's disk: drop what
    /// was said about how full that is.
    fn without_host_disk(d: &mut HostDetails) {
        let mut reasons = d.readiness.reasons.clone();
        reasons.retain(|r| !r.code.starts_with("disk-"));
        d.readiness = verdict(reasons);
    }

    #[test]
    fn golden_linux() {
        let t = tempfile::tempdir().unwrap();
        let ctx = demo(t.path());
        let mut d = collect_linux(t.path(), &ctx, &NoProbe, &[]);
        d.system.arch = "x86_64".into();
        d.storage.volumes = vec![Volume {
            role: "state".into(),
            total_bytes: 915 * GIB,
            free_bytes: 468 * GIB,
            path: Some("/var/lib/fluxvm".into()),
        }];
        without_host_disk(&mut d);
        for tl in &mut d.tools {
            tl.path = tl.path.as_ref().map(|p| p.to_string());
        }
        golden("host-details-linux.json", &d);
    }

    #[test]
    fn golden_macos() {
        let ctx = Context {
            now: 1797487074 + 8 * 3600,
            ifnames: Map::from([
                ("en0".into(), true),
                ("lo0".into(), true),
                ("utun3".into(), true),
                ("bridge100".into(), false),
            ]),
            ifaddrs: vec![IfAddr {
                name: "en0".into(),
                addr: "192.168.1.5".parse().unwrap(),
                up: true,
            }],
            ..Default::default()
        };
        let t = tempfile::tempdir().unwrap();
        let d = collect_macos(&mini_inputs(), &ctx, &NoProbe, &[], t.path());
        golden("host-details-macos.json", &d);
    }

    #[test]
    fn demo_host_details() {
        let t = tempfile::tempdir().unwrap();
        let ctx = demo(t.path());
        let mut d = collect_linux(t.path(), &ctx, &NoProbe, &[]);
        without_host_disk(&mut d);
        assert_eq!(d.platform, "linux");
        assert_eq!(d.system.os_name.as_deref(), Some("Ubuntu 26.04.1 LTS"));
        assert_eq!(d.system.kernel.as_deref(), Some("7.0.0-48-generic"));
        assert_eq!(d.system.uptime_secs, Some(518400));
        assert_eq!(d.system.boot_time, Some(1_000_000 - 518400));
        assert_eq!(
            (d.cpu.sockets, d.cpu.cores, d.cpu.threads),
            (Some(1), Some(6), Some(12))
        );
        assert_eq!(d.cpu.virt_extension, "vt-x");
        assert_eq!(d.cpu.vm_flags, ["ept", "avx2", "avx512f"]);
        assert_eq!(d.memory.total_bytes, Some(32_000_000 * 1024));
        assert_eq!(d.memory.swap_total_bytes, Some(0));
        assert_eq!(d.load.psi_cpu_pct, Some(1.5));
        let l = d.linux.as_ref().unwrap();
        assert!(l.kvm_present && l.kvm_accessible);
        assert_eq!(l.iommu_groups, 11);
        assert_eq!(d.virtualization.role, "bare-metal");
        let devs: Vec<(&str, &str)> = d
            .storage
            .devices
            .iter()
            .map(|b| (b.name.as_str(), b.kind.as_str()))
            .collect();
        assert_eq!(devs, [("nvme0n1", "nvme"), ("sda", "hdd")]);
        let nic = |n: &str| d.network.iter().find(|x| x.name == n).unwrap();
        assert!(
            nic("eno8303").public
                && nic("eno8303").kind == "physical"
                && nic("eno8303").speed_mbps == Some(1000)
        );
        assert!(!nic("cilium_host").public);
        assert_eq!(nic("virbr0").kind, "bridge");
        assert_eq!(nic("virbr0").state, "down");
        assert_eq!(nic("lo").mac, None);
        assert_eq!(d.pci.iter().filter(|p| p.class == "gpu").count(), 1);
        assert_eq!(d.pci[0].name, "Matrox Electronics Systems Ltd. MGA G200e");
        assert_eq!(d.pci.iter().filter(|p| p.class == "network").count(), 2);
        let tool = |n: &str| d.tools.iter().find(|x| x.name == n).unwrap();
        assert_eq!(tool("qemu").version.as_deref(), Some("10.2.1"));
        assert_eq!(tool("cloud-hypervisor").version.as_deref(), Some("v53.0"));
        assert_eq!(tool("firecracker").state, "missing");
        assert_eq!(tool("k3s").version.as_deref(), Some("v1.36.6+k3s1"));
        // Missing firecracker/virtiofsd are warnings, not blockers: qemu and cloud-hypervisor exist.
        assert_eq!(d.readiness.verdict, "ready-with-warnings");
        assert!(d.readiness.reasons.iter().all(|r| r.severity != "blocker"));
    }

    #[test]
    fn redaction_removes_paths_addresses_macs() {
        let t = tempfile::tempdir().unwrap();
        let ctx = demo(t.path());
        let mut d = collect_linux(t.path(), &ctx, &NoProbe, &[]);
        let before = serde_json::to_string(&d).unwrap();
        assert!(
            before.contains("203.0.113.9")
                && before.contains("aa:bb:cc:00:00:01")
                && before.contains("/usr/bin/qemu-system-x86_64")
        );
        d.redact();
        let after = serde_json::to_string(&d).unwrap();
        for s in [
            "203.0.113.9",
            "aa:bb:cc",
            "/usr/bin/qemu",
            "var/lib/fluxvm",
            "10.42.0.1",
        ] {
            assert!(!after.contains(s), "{s} leaked");
        }
        assert!(after.contains("eno8303"));
    }

    #[test]
    fn linux_not_ready_reasons() {
        let t = tempfile::tempdir().unwrap();
        let mut ctx = demo(t.path());
        std::fs::remove_file(t.path().join("dev/kvm")).unwrap();
        std::fs::remove_dir_all(t.path().join("sys/kernel/iommu_groups")).unwrap();
        for tl in [
            "usr/bin/qemu-system-x86_64",
            "usr/local/bin/cloud-hypervisor",
        ] {
            std::fs::remove_file(t.path().join(tl)).unwrap();
        }
        ctx.dirs = vec![("state".into(), PathBuf::from("/"))];
        let d = collect_linux(t.path(), &ctx, &NoProbe, &[]);
        assert_eq!(d.readiness.verdict, "not-ready");
        let codes: Vec<&str> = d
            .readiness
            .reasons
            .iter()
            .map(|r| r.code.as_str())
            .collect();
        assert!(
            codes.contains(&"no-kvm")
                && codes.contains(&"no-iommu")
                && codes.contains(&"no-hypervisor"),
            "{codes:?}"
        );
    }

    #[test]
    fn linux_vm_guest_is_labelled() {
        let t = tempfile::tempdir().unwrap();
        let ctx = demo(t.path());
        put(t.path(), "sys/class/dmi/id/sys_vendor", "QEMU\n");
        put(
            t.path(),
            "sys/class/dmi/id/product_name",
            "Standard PC (Q35 + ICH9, 2009)\n",
        );
        let d = collect_linux(t.path(), &ctx, &NoProbe, &[]);
        assert_eq!(d.virtualization.role, "vm");
        assert!(d.readiness.reasons.iter().any(|r| r.code == "nested"));
    }

    #[test]
    fn empty_root_is_unknown_not_a_crash() {
        let t = tempfile::tempdir().unwrap();
        let d = collect_linux(t.path(), &Context::default(), &NoProbe, &[]);
        assert!(d.unknown.iter().any(|u| u.section == "cpu"));
        assert_eq!(d.readiness.verdict, "not-ready");
        assert_eq!(d.virtualization.role, "unknown");
    }

    fn mini_inputs() -> MacInputs {
        let f = |n: &str| {
            std::fs::read_to_string(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("tests/fixtures/host/mac-mini")
                    .join(n),
            )
            .unwrap()
        };
        MacInputs {
            sysctl: f("sysctl.txt"),
            system_version: f("SystemVersion.plist"),
            vm_stat: f("vm_stat.txt"),
            pmset_batt: f("pmset_batt.txt"),
            diskutil: f("diskutil.plist"),
            rosetta_runtime: false,
            rosetta_linux: true,
            data_volume: Some((460 * GIB, 110 * GIB)),
            arch: "aarch64".into(),
        }
    }

    #[test]
    fn mac_mini_details_from_recorded_output() {
        let ctx = Context {
            now: 1797487074 + 8 * 3600,
            ifnames: Map::from([
                ("en0".into(), true),
                ("lo0".into(), true),
                ("utun3".into(), true),
                ("bridge100".into(), false),
            ]),
            ifaddrs: vec![IfAddr {
                name: "en0".into(),
                addr: "192.168.1.5".parse().unwrap(),
                up: true,
            }],
            ..Default::default()
        };
        let t = tempfile::tempdir().unwrap();
        let d = collect_macos(&mini_inputs(), &ctx, &NoProbe, &[], t.path());
        assert_eq!(d.platform, "macos");
        assert!(d.linux.is_none());
        assert_eq!(d.system.os_name.as_deref(), Some("macOS"));
        assert_eq!(d.system.os_version.as_deref(), Some("27.4"));
        assert_eq!(d.system.os_build.as_deref(), Some("26D5036g"));
        assert_eq!(d.system.kernel.as_deref(), Some("27.4.0"));
        assert_eq!(d.system.model.as_deref(), Some("Mac18,5"));
        assert_eq!(d.system.arch, "arm64");
        assert_eq!(d.system.uptime_secs, Some(8 * 3600));
        assert_eq!(d.cpu.model.as_deref(), Some("Apple M6"));
        assert_eq!((d.cpu.cores, d.cpu.threads), (Some(12), Some(12)));
        // As reported: 2 + 4 does not add up to 12, and that is shown, not "fixed".
        let lv: Vec<(&str, u32)> = d
            .cpu
            .levels
            .iter()
            .map(|l| (l.name.as_str(), l.physical))
            .collect();
        assert_eq!(lv, [("Super", 2), ("Performance", 4)]);
        assert_eq!(d.memory.total_bytes, Some(16 * GIB));
        assert_eq!(d.memory.pressure.as_deref(), Some("normal"));
        assert_eq!(d.memory.swap_total_bytes, Some(2048 * 1048576));
        assert!(d.memory.available_bytes.unwrap() > 5 * GIB);
        let m = d.macos.as_ref().unwrap();
        assert!(m.hypervisor_framework && m.virtualization_framework && m.macos_guests);
        assert!(!m.rosetta_installed && m.rosetta_for_linux_vms);
        assert_eq!(m.nested_virtualization, "yes");
        assert_eq!(
            d.power,
            Some(Power {
                source: "ac".into(),
                battery: false
            })
        );
        assert_eq!(d.storage.devices[0].kind, "ssd");
        assert!(!d.storage.devices[0].removable);
        assert_eq!(d.storage.volumes[0].free_bytes, 110 * GIB);
        let kinds: Vec<(&str, &str)> = d
            .network
            .iter()
            .map(|n| (n.name.as_str(), n.kind.as_str()))
            .collect();
        assert!(
            kinds.contains(&("utun3", "tunnel"))
                && kinds.contains(&("bridge100", "bridge"))
                && kinds.contains(&("en0", "physical"))
        );
        assert!(d.pci.is_empty());
        // No QEMU configured here, so the only note is Rosetta.
        assert_eq!(d.readiness.verdict, "ready");
        assert!(d.readiness.reasons.iter().any(|r| r.code == "no-rosetta"));
        assert!(d.unknown.iter().any(|u| u.section == "thermal"));
    }

    #[test]
    fn mac_without_hypervisor_support_is_not_ready() {
        let mut i = mini_inputs();
        i.sysctl = i
            .sysctl
            .replace("kern.hv_support: 1", "kern.hv_support: 0")
            .replace("hw.optional.arm64: 1", "hw.optional.arm64: 0");
        i.arch = "x86_64".into();
        let d = collect_macos(
            &i,
            &Context::default(),
            &NoProbe,
            &[],
            Path::new("/nonexistent"),
        );
        assert_eq!(d.system.arch, "x86_64");
        assert_eq!(d.readiness.verdict, "not-ready");
        let codes: Vec<&str> = d
            .readiness
            .reasons
            .iter()
            .map(|r| r.code.as_str())
            .collect();
        assert!(codes.contains(&"no-hypervisor-framework") && codes.contains(&"intel-mac"));
        assert!(!d.macos.unwrap().virtualization_framework);
    }

    #[test]
    fn mac_low_disk_blocks() {
        let mut i = mini_inputs();
        i.data_volume = Some((460 * GIB, 2 * GIB));
        let t = tempfile::tempdir().unwrap();
        let d = collect_macos(&i, &Context::default(), &NoProbe, &[], t.path());
        assert_eq!(d.readiness.verdict, "not-ready");
        assert!(d.readiness.reasons.iter().any(|r| r.code == "disk-full"));
    }

    #[test]
    fn parsers() {
        assert_eq!(
            plist_value("<key>A</key>\n<string> x </string>", "A").as_deref(),
            Some("x")
        );
        assert_eq!(
            plist_value("<key>A</key><true/>", "A").as_deref(),
            Some("true")
        );
        assert_eq!(plist_value("<key>A</key>", "B"), None);
        assert_eq!(apple_generation("Apple M6"), Some(6));
        assert_eq!(apple_generation("Apple M2 Pro"), Some(2));
        assert_eq!(apple_generation("Intel(R) Core"), None);
        assert!(
            is_public(&"8.8.8.8".parse().unwrap())
                && !is_public(&"10.1.1.1".parse().unwrap())
                && !is_public(&"100.64.0.1".parse().unwrap())
                && !is_public(&"fe80::1".parse().unwrap())
                && is_public(&"2606:4700::1".parse().unwrap())
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn smoke_real_mac() {
        let ctx = Context {
            now: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs(),
            ifaddrs: ifaddrs(),
            ifnames: ifnames(),
            ..Default::default()
        };
        let d = collect_current(&ctx, &NoProbe);
        assert_eq!(d.platform, "macos");
        assert!(d.memory.total_bytes.unwrap() > GIB);
        assert!(d.cpu.threads.unwrap() >= 1);
        assert!(d.system.os_version.is_some());
        assert!(d.network.iter().any(|n| n.kind == "loopback"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn smoke_real_linux() {
        let ctx = Context {
            now: 1,
            ifaddrs: ifaddrs(),
            ifnames: ifnames(),
            ..Default::default()
        };
        let d = collect_current(&ctx, &NoProbe);
        assert_eq!(d.platform, "linux");
        assert!(d.memory.total_bytes.is_some());
    }
}
