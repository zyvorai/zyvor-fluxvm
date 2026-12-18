// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Detection of the Kubernetes distributions and container runtimes that already exist on the host.
//!
//! FluxVM only manages what it created (`fluxctl kube up`, `fluxctl docker up`). Studio used to say nothing about
//! a Kubeza/k3s service, containerd, podman or Docker that the administrator had installed by hand. This module
//! finds them, read-only and cheaply, so the UI can say "found, not managed by FluxVM".
//!
//! Rules, all of them tested against fixture trees (`scan` takes a filesystem root so tests use a temp dir):
//! * it only stats files, lists directories and reads small text files: unit files (for `Description=` and
//!   `ExecStart=`), `/proc/<pid>/comm`, `/sys/fs/cgroup/...` to see whether a unit has processes;
//! * it never reads a kubeconfig, token, certificate or any file under a data directory (existence only), unless the
//!   administrator lists the kubeconfig under `[detect] extra_kubeconfigs` (the API layer then reads it, see there);
//! * it never reads `/proc/<pid>/cmdline` or `environ` (they carry secrets);
//! * the only thing it runs is `<found binary> --version`, for binaries whose file name is on a fixed list, with a
//!   cleared environment, no stdin, a short timeout and capped output.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::Read;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// `[detect]` in the daemon's config.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DetectConfig {
    /// Look for Kubernetes and container runtimes on the host. Default true.
    pub enabled: bool,
    /// Kubeconfig files the administrator names. Only these are ever read, and only to ask the cluster for its version
    /// and nodes (read-only). The credentials never leave the daemon.
    pub extra_kubeconfigs: Vec<PathBuf>,
}

impl Default for DetectConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            extra_kubeconfigs: vec![],
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct UnitInfo {
    pub name: String,
    pub description: Option<String>,
    /// `running` (the unit's cgroup has processes), `inactive`, or `unknown`.
    pub state: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PathInfo {
    /// `socket`, `kubeconfig`, `data-dir`, `binary`.
    pub kind: String,
    pub path: String,
    /// Octal permission bits and owner uid for sockets and binaries (stat only), so the UI can say why it cannot be used.
    pub mode: Option<String>,
    pub owner_uid: Option<u32>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Finding {
    /// `kubernetes` or `container-runtime`.
    pub kind: String,
    /// `k3s`, `rke2`, `k0s`, `microk8s`, `kubeadm`, `docker`, `podman`, `containerd`, `containerd-k3s`, `cri-o`.
    pub id: String,
    pub name: String,
    /// `kubeza` for a Kubeza-labelled k3s.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flavor: Option<String>,
    pub version: Option<String>,
    /// `running`, `available` (socket present, service idle: socket activation), `stopped`, `installed`.
    pub state: String,
    pub detected_by: Vec<String>,
    /// `host` for everything this module finds; the API layer adds `fluxvm` findings for what FluxVM made.
    pub managed_by: String,
    /// What Studio can do with it, in words.
    pub studio: String,
    /// Kubernetes only: `healthy`, `unhealthy`, `unreachable` or `not-checked`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nodes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ready_nodes: Option<u32>,
    /// Why a detail is missing ("version unknown: the API server needs a login").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub units: Vec<UnitInfo>,
    /// Paths (sockets, kubeconfigs, data dirs, binaries): admin only; emptied by [`Finding::redact`].
    pub paths: Vec<PathInfo>,
    /// Loopback ports an unauthenticated `/version` probe may try. Not serialised.
    #[serde(skip)]
    pub api_ports: Vec<u16>,
}

impl Finding {
    /// Removes everything path-like, for a read-only caller.
    pub fn redact(&mut self) {
        self.paths.clear();
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Environment {
    pub schema: u32,
    pub enabled: bool,
    pub scanned_at: u64,
    pub kubernetes: Vec<Finding>,
    pub runtimes: Vec<Finding>,
}

pub const SCHEMA: u32 = 1;

/// How the module learns a binary's version. Real: runs `--version`. Tests: a table.
pub trait Probes {
    fn version_of(&self, bin: &Path) -> Option<String>;

    /// Like [`Probes::version_of`], and when there is no version, the real reason in a few words (exit status,
    /// first line of stderr, timeout, refused file). The default only knows that nothing came back.
    fn probe_version(&self, bin: &Path) -> Result<String, String> {
        self.version_of(bin)
            .ok_or_else(|| "gave no version".to_owned())
    }
}

pub struct ExecProbes;

/// How long `--version` may take. A cold start of a large Go binary (k3s, podman) can need a second or two.
const PROBE_DEADLINE: Duration = Duration::from_secs(5);
/// `PATH` for the probe: only the standard system directories, never the daemon's own.
const PROBE_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// File names whose `--version` may be run. Anything else found in a unit's `ExecStart` is left alone.
const RUNNABLE: &[&str] = &[
    "k3s",
    "k3s-server",
    "rke2",
    "k0s",
    "kubelet",
    "docker",
    "dockerd",
    "podman",
    "containerd",
    "crio",
    "cri-o",
    "qemu-system-x86_64",
    "qemu-system-aarch64",
    "qemu-img",
    "cloud-hypervisor",
    "firecracker",
    "virtiofsd",
];
const BIN_DIRS: &[&str] = &[
    "/usr/local/bin",
    "/usr/bin",
    "/bin",
    "/usr/local/sbin",
    "/usr/sbin",
    "/sbin",
    "/opt/bin",
    "/snap/bin",
];
const UNIT_DIRS: &[&str] = &[
    "/run/systemd/system",
    "/etc/systemd/system",
    "/usr/lib/systemd/system",
    "/lib/systemd/system",
];

impl Probes for ExecProbes {
    fn version_of(&self, bin: &Path) -> Option<String> {
        self.probe_version(bin).ok()
    }

    fn probe_version(&self, bin: &Path) -> Result<String, String> {
        let name = bin.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !RUNNABLE.contains(&name) || !bin.is_absolute() {
            return Err("is not a program FluxVM runs to ask for a version".to_owned());
        }
        let md = std::fs::metadata(bin).map_err(|e| format!("cannot be read: {e}"))?;
        let mode = md.permissions().mode();
        // A regular, executable file nobody but its owner can write.
        if !md.is_file() {
            return Err("is not a regular file".to_owned());
        }
        if mode & 0o111 == 0 {
            return Err(format!("is not executable (mode {:o})", mode & 0o7777));
        }
        if mode & 0o022 != 0 {
            return Err(format!(
                "is writable by group or others (mode {:o}), so FluxVM does not run it",
                mode & 0o7777
            ));
        }
        let mut child = Command::new(bin)
            .arg("--version")
            .env_clear()
            .env("PATH", PROBE_PATH)
            .env("LC_ALL", "C")
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not be started: {e}"))?;
        // Both pipes are drained on their own threads so a chatty tool cannot fill one and stall. Bytes land in a
        // shared buffer as they arrive, so a background child that keeps the pipe open costs nothing already read.
        type Pipe = (
            std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
            std::sync::mpsc::Receiver<()>,
        );
        let drain = |r: Option<Box<dyn Read + Send>>| -> Pipe {
            let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let (tx, rx) = std::sync::mpsc::channel();
            let shared = buf.clone();
            std::thread::spawn(move || {
                if let Some(mut r) = r {
                    let mut chunk = [0u8; 1024];
                    while let Ok(n) = r.read(&mut chunk) {
                        let mut g = shared.lock().unwrap_or_else(|e| e.into_inner());
                        if n == 0 || g.len() >= 4096 {
                            break;
                        }
                        g.extend_from_slice(&chunk[..n]);
                    }
                }
                let _ = tx.send(());
            });
            (buf, rx)
        };
        let out_pipe = drain(
            child
                .stdout
                .take()
                .map(|p| Box::new(p) as Box<dyn Read + Send>),
        );
        let err_pipe = drain(
            child
                .stderr
                .take()
                .map(|p| Box::new(p) as Box<dyn Read + Send>),
        );
        let end = Instant::now() + PROBE_DEADLINE;
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break Ok(s),
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "gave no answer within {} s and was stopped",
                        PROBE_DEADLINE.as_secs()
                    ));
                }
                Err(e) => break Err(e),
            }
        };
        // A grandchild that keeps a pipe open must not hold the scan: take what has arrived after a short grace.
        let collect = |(buf, done): Pipe| {
            let _ = done.recv_timeout(Duration::from_millis(500));
            let g = buf.lock().unwrap_or_else(|e| e.into_inner());
            String::from_utf8_lossy(&g).into_owned()
        };
        let stdout = collect(out_pipe);
        let stderr = collect(err_pipe);
        if let Some(v) = parse_version(&stdout).or_else(|| parse_version(&stderr)) {
            return Ok(v);
        }
        let first = |t: &str| {
            t.lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(|l| l.chars().take(160).collect::<String>())
        };
        match status {
            Ok(s) if !s.success() => Err(match first(&stderr).or_else(|| first(&stdout)) {
                Some(l) => format!("exited with {s}: {l}"),
                None => format!("exited with {s} and printed nothing"),
            }),
            Ok(_) => Err(match first(&stdout).or_else(|| first(&stderr)) {
                Some(l) => format!("printed no version number (first line: \"{l}\")"),
                None => "exited 0 but printed nothing".to_owned(),
            }),
            Err(e) => Err(format!("could not be waited for: {e}")),
        }
    }
}

/// The first version-looking word of the first line that has one: `Docker version 27.1.1, build x` -> `27.1.1`,
/// `k3s version v1.36.6+k3s1 (abc)` -> `v1.36.6+k3s1`.
pub fn parse_version(text: &str) -> Option<String> {
    for line in text.lines().take(5) {
        for w in line.split_whitespace() {
            let w = w.trim_end_matches(',');
            let digits = w.strip_prefix('v').unwrap_or(w);
            let mut chars = digits.chars();
            if chars.next().is_some_and(|c| c.is_ascii_digit())
                && digits.contains('.')
                && w.len() <= 40
                && w.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
            {
                return Some(w.to_owned());
            }
        }
    }
    None
}

struct Root<'a>(&'a Path);

impl Root<'_> {
    fn p(&self, abs: &str) -> PathBuf {
        self.0.join(abs.trim_start_matches('/'))
    }
}

struct Distro {
    id: &'static str,
    name: &'static str,
    /// Substrings of a unit file name that make it this distribution's.
    unit_hints: &'static [&'static str],
    comms: &'static [&'static str],
    data_dirs: &'static [&'static str],
    kubeconfigs: &'static [&'static str],
    bins: &'static [&'static str],
    ports: &'static [u16],
}

const DISTROS: &[Distro] = &[
    Distro {
        id: "k3s",
        name: "k3s",
        unit_hints: &["k3s", "zkube", "kubeza"],
        comms: &["k3s", "k3s-server", "k3s-agent"],
        data_dirs: &["/var/lib/rancher/k3s", "/etc/rancher/k3s"],
        kubeconfigs: &["/etc/rancher/k3s/k3s.yaml"],
        bins: &["k3s", "k3s-server"],
        ports: &[6443],
    },
    Distro {
        id: "rke2",
        name: "RKE2",
        unit_hints: &["rke2"],
        comms: &["rke2"],
        data_dirs: &["/var/lib/rancher/rke2", "/etc/rancher/rke2"],
        kubeconfigs: &["/etc/rancher/rke2/rke2.yaml"],
        bins: &["rke2"],
        ports: &[6443],
    },
    Distro {
        id: "k0s",
        name: "k0s",
        unit_hints: &["k0s"],
        comms: &["k0s"],
        data_dirs: &["/var/lib/k0s"],
        kubeconfigs: &["/var/lib/k0s/pki/admin.conf"],
        bins: &["k0s"],
        ports: &[6443],
    },
    Distro {
        id: "microk8s",
        name: "MicroK8s",
        unit_hints: &["microk8s"],
        comms: &["kubelite", "k8s-dqlite"],
        data_dirs: &["/var/snap/microk8s", "/snap/microk8s"],
        kubeconfigs: &[],
        bins: &[],
        ports: &[16443],
    },
    Distro {
        id: "kubeadm",
        name: "Kubernetes (kubeadm/kubelet)",
        unit_hints: &["kubelet"],
        comms: &["kubelet"],
        // Never `/var/lib/kubelet`: k3s/Kubeza set their embedded kubelet's data dir there, and fluxvm.service itself
        // creates it (ExecStartPre mkdir), so its existence says nothing. Only files kubeadm writes count.
        data_dirs: &["/etc/kubernetes/kubelet.conf", "/etc/kubernetes/manifests"],
        kubeconfigs: &["/etc/kubernetes/admin.conf"],
        bins: &["kubelet"],
        ports: &[6443],
    },
];

struct Runtime {
    id: &'static str,
    name: &'static str,
    units: &'static [&'static str],
    comms: &'static [&'static str],
    sockets: &'static [&'static str],
    bins: &'static [&'static str],
    studio: &'static str,
}

const RUNTIMES: &[Runtime] = &[
    Runtime {
        id: "docker",
        name: "Docker",
        units: &["docker.service", "docker.socket"],
        comms: &["dockerd"],
        sockets: &["/var/run/docker.sock", "/run/docker.sock"],
        bins: &["docker", "dockerd"],
        studio: "Read-only here. FluxVM manages its own Docker engine VM (fluxctl docker up), not this daemon.",
    },
    Runtime {
        id: "podman",
        name: "Podman",
        units: &["podman.service", "podman.socket"],
        comms: &["podman", "conmon"],
        sockets: &["/run/podman/podman.sock"],
        bins: &["podman"],
        studio: "Read-only here. FluxVM does not manage Podman; `fluxctl docker up` creates an engine FluxVM manages.",
    },
    Runtime {
        id: "containerd",
        name: "containerd",
        units: &["containerd.service"],
        comms: &["containerd"],
        sockets: &["/run/containerd/containerd.sock"],
        bins: &["containerd"],
        studio: "Read-only here. A host runtime used by Kubernetes or Docker, not managed by FluxVM.",
    },
    Runtime {
        id: "containerd-k3s",
        name: "containerd (embedded in k3s)",
        units: &[],
        comms: &[],
        sockets: &["/run/k3s/containerd/containerd.sock"],
        bins: &[],
        studio: "Read-only here. Part of the host's k3s/Kubeza service; it stops and starts with it.",
    },
    Runtime {
        id: "cri-o",
        name: "CRI-O",
        units: &["crio.service"],
        comms: &["crio"],
        sockets: &["/var/run/crio/crio.sock", "/run/crio/crio.sock"],
        bins: &["crio"],
        studio: "Read-only here. A Kubernetes runtime on the host, not managed by FluxVM.",
    },
];

fn pids_comms(root: &Root) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Ok(rd) = std::fs::read_dir(root.p("/proc")) else {
        return out;
    };
    for e in rd.flatten() {
        let n = e.file_name();
        let n = n.to_string_lossy();
        if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if let Ok(c) = std::fs::read_to_string(e.path().join("comm")) {
            out.insert(c.trim().chars().take(32).collect());
        }
    }
    out
}

/// Unit files by name (first directory wins), small text read for `Description=` and `ExecStart=`.
fn unit_files(root: &Root) -> Vec<(String, Option<String>, Option<PathBuf>)> {
    let mut seen = BTreeSet::new();
    let mut out = vec![];
    for dir in UNIT_DIRS {
        let Ok(rd) = std::fs::read_dir(root.p(dir)) else {
            continue;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !(name.ends_with(".service") || name.ends_with(".socket"))
                || !seen.insert(name.clone())
            {
                continue;
            }
            let (mut desc, mut exec) = (None, None);
            if let Ok(f) = std::fs::File::open(e.path()) {
                let mut text = String::new();
                let _ = f.take(16 * 1024).read_to_string(&mut text);
                for l in text.lines() {
                    let l = l.trim();
                    if desc.is_none()
                        && let Some(d) = l.strip_prefix("Description=")
                    {
                        desc = Some(d.chars().take(120).collect());
                    }
                    if exec.is_none()
                        && let Some(x) = l.strip_prefix("ExecStart=")
                    {
                        let first = x
                            .trim_start_matches(['@', '-', ':', '+', '!'])
                            .split_whitespace()
                            .next();
                        exec = first.filter(|p| p.starts_with('/')).map(PathBuf::from);
                    }
                }
            }
            out.push((name, desc, exec));
        }
    }
    out.sort();
    out
}

/// Does the unit have processes right now? Uses the cgroup tree (no systemd call).
fn unit_state(root: &Root, name: &str) -> String {
    for base in [
        "/sys/fs/cgroup/system.slice",
        "/sys/fs/cgroup/systemd/system.slice",
        "/sys/fs/cgroup",
    ] {
        let procs = root.p(&format!("{base}/{name}/cgroup.procs"));
        if let Ok(t) = std::fs::read_to_string(&procs) {
            return if t.trim().is_empty() {
                "inactive"
            } else {
                "running"
            }
            .into();
        }
        let dir = root.p(&format!("{base}/{name}"));
        if dir.is_dir() {
            return "inactive".into();
        }
    }
    if root.p("/sys/fs/cgroup").is_dir() {
        "inactive".into()
    } else {
        "unknown".into()
    }
}

/// The directories searched for a program on `os`, in order: the same list `scan` uses, so a daemon started with a
/// minimal `PATH` (launchd, systemd) finds what the scan finds (`/opt/homebrew/bin` on a Mac).
pub fn standard_bin_dirs(os: Os) -> &'static [&'static str] {
    match os {
        Os::Linux => BIN_DIRS,
        Os::Macos => MAC_BIN_DIRS,
    }
}

/// The first executable regular file called `name` in the standard directories of `os`, then in the directories of
/// `path` (a `PATH` value). The one lookup for "is this program installed", shared by the scan and the Docker page.
pub fn find_executable(name: &str, path: Option<&std::ffi::OsStr>, os: Os) -> Option<PathBuf> {
    find_executable_in(name, standard_bin_dirs(os), path)
}

fn find_executable_in(
    name: &str,
    standard: &[&str],
    path: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    let usable = |p: &Path| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    standard
        .iter()
        .map(|d| Path::new(d).join(name))
        .chain(
            path.into_iter()
                .flat_map(std::env::split_paths)
                .filter(|d| d.is_absolute())
                .map(|d| d.join(name)),
        )
        .find(|p| usable(p))
}

fn find_bin(root: &Root, names: &[&str], exec_hints: &[PathBuf]) -> Option<PathBuf> {
    for h in exec_hints {
        if h.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| names.contains(&n))
            && root.p(&h.to_string_lossy()).is_file()
        {
            return Some(h.clone());
        }
    }
    for n in names {
        for d in standard_bin_dirs(Os::Linux) {
            let p = format!("{d}/{n}");
            if root.p(&p).is_file() {
                return Some(PathBuf::from(p));
            }
        }
    }
    None
}

fn path_info(root: &Root, kind: &str, abs: &str) -> Option<PathInfo> {
    let md = root.p(abs).metadata().ok()?;
    let special = kind == "socket" || kind == "binary";
    Some(PathInfo {
        kind: kind.into(),
        path: abs.into(),
        mode: special.then(|| format!("{:04o}", md.permissions().mode() & 0o7777)),
        owner_uid: special.then_some(md.uid()),
    })
}

fn is_socket(root: &Root, abs: &str) -> bool {
    root.p(abs)
        .metadata()
        .is_ok_and(|m| m.file_type().is_socket())
}

/// The platform to scan for; the scan itself is the same code, only the tables differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Linux,
    Macos,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(target_os = "macos") {
            Os::Macos
        } else {
            Os::Linux
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Os::Linux => "linux",
            Os::Macos => "macos",
        }
    }
}

/// One thing that may be installed on a Mac. Reported only; nothing here is ever started, stopped or configured.
struct MacItem {
    id: &'static str,
    name: &'static str,
    /// `.app` bundles under /Applications.
    apps: &'static [&'static str],
    bins: &'static [&'static str],
    /// Home-relative sockets (a present socket means an engine is up).
    sockets: &'static [&'static str],
    /// Home-relative data dirs (existence only).
    dirs: &'static [&'static str],
    /// `container-runtime` (an engine or VM runner) or `tool` (a client).
    kind: &'static str,
}

const MAC_BIN_DIRS: &[&str] = &[
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/usr/bin",
    "/opt/local/bin",
];

macro_rules! mac {
    ($id:expr, $name:expr, $kind:expr, apps $a:expr, bins $b:expr, socks $s:expr, dirs $d:expr) => {
        MacItem {
            id: $id,
            name: $name,
            apps: &$a,
            bins: &$b,
            sockets: &$s,
            dirs: &$d,
            kind: $kind,
        }
    };
}

const MAC_ITEMS: &[MacItem] = &[
    mac!("docker-desktop", "Docker Desktop", "container-runtime", apps ["Docker.app"], bins [], socks [".docker/run/docker.sock"], dirs [".docker/desktop"]),
    mac!("colima", "Colima", "container-runtime", apps [], bins ["colima"], socks [".colima/default/docker.sock"], dirs [".colima"]),
    mac!("orbstack", "OrbStack", "container-runtime", apps ["OrbStack.app"], bins [], socks [".orbstack/run/docker.sock"], dirs [".orbstack"]),
    mac!("rancher-desktop", "Rancher Desktop", "container-runtime", apps ["Rancher Desktop.app"], bins [], socks [".rd/docker.sock"], dirs [".rd"]),
    mac!("podman", "Podman", "container-runtime", apps ["Podman Desktop.app"], bins ["podman"], socks [], dirs [".local/share/containers/podman/machine"]),
    mac!("lima", "Lima", "container-runtime", apps [], bins ["limactl"], socks [], dirs [".lima"]),
    mac!("utm", "UTM", "container-runtime", apps ["UTM.app"], bins [], socks [], dirs []),
    mac!("qemu", "QEMU", "container-runtime", apps [], bins ["qemu-system-aarch64", "qemu-system-x86_64"], socks [], dirs []),
    mac!("vfkit", "vfkit", "container-runtime", apps [], bins ["vfkit"], socks [], dirs []),
    mac!("krunkit", "krunkit", "container-runtime", apps [], bins ["krunkit"], socks [], dirs []),
    mac!("docker-cli", "docker CLI", "tool", apps [], bins ["docker"], socks [], dirs []),
    mac!("kubectl", "kubectl", "tool", apps [], bins ["kubectl"], socks [], dirs []),
    mac!("k3d", "k3d", "tool", apps [], bins ["k3d"], socks [], dirs []),
    mac!("kind", "kind", "tool", apps [], bins ["kind"], socks [], dirs []),
    mac!("minikube", "minikube", "tool", apps [], bins ["minikube"], socks [], dirs []),
    mac!("k3s", "k3s", "tool", apps [], bins ["k3s"], socks [], dirs []),
];

fn scan_macos(root: &Root, home: Option<&Path>, probes: &dyn Probes, env: &mut Environment) {
    for it in MAC_ITEMS {
        let mut detected = vec![];
        let mut paths = vec![];
        for a in it.apps {
            let abs = format!("/Applications/{a}");
            if root.p(&abs).is_dir() {
                detected.push("application bundle".to_owned());
                paths.push(PathInfo {
                    kind: "app".into(),
                    path: abs,
                    mode: None,
                    owner_uid: None,
                });
            }
        }
        let mut bin = None;
        'b: for n in it.bins {
            for d in standard_bin_dirs(Os::Macos) {
                let abs = format!("{d}/{n}");
                if root.p(&abs).is_file() {
                    bin = Some(PathBuf::from(abs));
                    break 'b;
                }
            }
        }
        if let Some(b) = &bin {
            detected.push("binary on disk".into());
            if let Some(pi) = path_info(root, "binary", &b.to_string_lossy()) {
                paths.push(pi);
            }
        }
        let (mut sock, mut dir) = (false, false);
        if let Some(h) = home {
            for s in it.sockets {
                if let Ok(md) = h.join(s).metadata()
                    && md.file_type().is_socket()
                {
                    sock = true;
                    paths.push(PathInfo {
                        kind: "socket".into(),
                        path: format!("~/{s}"),
                        mode: Some(format!("{:04o}", md.permissions().mode() & 0o7777)),
                        owner_uid: Some(md.uid()),
                    });
                }
            }
            for d in it.dirs {
                if h.join(d).is_dir() {
                    dir = true;
                    paths.push(PathInfo {
                        kind: "data-dir".into(),
                        path: format!("~/{d}"),
                        mode: None,
                        owner_uid: None,
                    });
                }
            }
        }
        if sock {
            detected.push("engine socket present".into());
        }
        if dir {
            detected.push("data directory".into());
        }
        if detected.is_empty() {
            continue;
        }
        let studio = if it.kind == "tool" {
            "A client tool found on this Mac. Studio only lists it; FluxVM does not use it."
        } else {
            "Found, not managed by FluxVM, and never started or stopped by it. Studio shows it read-only."
        };
        env.runtimes.push(Finding {
            kind: it.kind.into(),
            id: it.id.into(),
            name: it.name.into(),
            flavor: None,
            version: bin.as_ref().and_then(|b| probes.version_of(b)),
            state: if sock { "available" } else { "installed" }.into(),
            detected_by: detected,
            managed_by: "host".into(),
            studio: studio.into(),
            api: None,
            nodes: None,
            ready_nodes: None,
            note: None,
            units: vec![],
            paths,
            api_ports: vec![],
        });
    }
}

/// Why a finding has no version, in words for Studio: the real reason the probe gave for the binary it found, or that
/// there is no binary to ask.
fn no_version_note(bin: Option<&Path>, probed: Option<&Result<String, String>>) -> Option<String> {
    if matches!(probed, Some(Ok(_))) {
        return None;
    }
    Some(match (bin, probed) {
        (Some(b), Some(Err(why))) => format!("Version unknown: `{} --version` {why}.", b.display()),
        (Some(b), _) => format!("Version unknown: `{}` gave no version.", b.display()),
        (None, _) => {
            "Version unknown: no binary to ask was found in the standard directories.".to_owned()
        }
    })
}

/// Scans the host under `root` (`/` for real) and, on a Mac, the user's `home`. The API layer adds what FluxVM itself made.
pub fn scan(
    root: &Path,
    home: Option<&Path>,
    os: Os,
    cfg: &DetectConfig,
    probes: &dyn Probes,
    now: u64,
) -> Environment {
    let mut env = Environment {
        schema: SCHEMA,
        enabled: cfg.enabled,
        scanned_at: now,
        kubernetes: vec![],
        runtimes: vec![],
    };
    if !cfg.enabled {
        return env;
    }
    let root = Root(root);
    if os == Os::Macos {
        scan_macos(&root, home, probes, &mut env);
        return env;
    }
    let comms = pids_comms(&root);
    let units = unit_files(&root);
    let exec_hints: Vec<PathBuf> = units.iter().filter_map(|u| u.2.clone()).collect();

    for d in DISTROS {
        let mine: Vec<&(String, Option<String>, Option<PathBuf>)> = units
            .iter()
            .filter(|u| u.0.ends_with(".service") && d.unit_hints.iter().any(|h| u.0.contains(h)))
            .collect();
        let proc_hit = d.comms.iter().any(|c| comms.contains(*c));
        let dirs: Vec<PathInfo> = d
            .data_dirs
            .iter()
            .filter_map(|p| path_info(&root, "data-dir", p))
            .collect();
        let kcs: Vec<PathInfo> = d
            .kubeconfigs
            .iter()
            .filter_map(|p| path_info(&root, "kubeconfig", p))
            .collect();
        let bin = find_bin(
            &root,
            d.bins,
            &exec_hints
                .iter()
                .filter(|h| mine.iter().any(|u| u.2.as_ref() == Some(*h)))
                .cloned()
                .collect::<Vec<_>>(),
        );
        // A kubelet process or binary is not kubeadm evidence when another distribution is on the host: rke2 and
        // k0s start a kubelet of their own and k3s/Kubeza embed one. Then only a kubelet systemd unit or the files
        // kubeadm writes under /etc/kubernetes show a separate kubeadm/kubelet install.
        let (proc_hit, bin) = if d.id == "kubeadm" && !env.kubernetes.is_empty() {
            (false, None)
        } else {
            (proc_hit, bin)
        };
        if mine.is_empty() && !proc_hit && dirs.is_empty() && kcs.is_empty() && bin.is_none() {
            continue;
        }
        let mut detected = vec![];
        let unit_infos: Vec<UnitInfo> = mine
            .iter()
            .map(|u| UnitInfo {
                name: u.0.clone(),
                description: u.1.clone(),
                state: unit_state(&root, &u.0),
            })
            .collect();
        if !unit_infos.is_empty() {
            detected.push(format!(
                "systemd unit {}",
                unit_infos
                    .iter()
                    .map(|u| u.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        if proc_hit {
            detected.push("running process".into());
        }
        if !kcs.is_empty() || !dirs.is_empty() {
            detected.push("well-known config/data directory".into());
        }
        if bin.is_some() {
            detected.push("binary on disk".into());
        }
        // "ui"/"console" units are not the cluster.
        let core_running = unit_infos
            .iter()
            .filter(|u| !u.name.contains("-ui") && !u.name.contains("console"))
            .any(|u| u.state == "running");
        let state = if core_running || proc_hit {
            "running"
        } else if !unit_infos.is_empty() {
            "stopped"
        } else {
            "installed"
        };
        let kubeza = d.id == "k3s"
            && unit_infos.iter().any(|u| {
                u.name.contains("zkube")
                    || u.name.contains("kubeza")
                    || u.description
                        .as_deref()
                        .is_some_and(|x| x.to_lowercase().contains("kubeza"))
            });
        let probed = bin.as_ref().map(|b| probes.probe_version(b));
        let version = probed.clone().and_then(Result::ok);
        let mut paths = kcs;
        paths.extend(dirs);
        if let Some(b) = &bin
            && let Some(pi) = path_info(&root, "binary", &b.to_string_lossy())
        {
            paths.push(pi);
        }
        let name = if kubeza {
            "Kubeza (k3s)".to_owned()
        } else {
            d.name.to_owned()
        };
        let vnote = no_version_note(bin.as_deref(), probed.as_ref());
        env.kubernetes.push(Finding {
            kind: "kubernetes".into(),
            id: d.id.into(),
            name,
            flavor: kubeza.then(|| "kubeza".to_owned()),
            version,
            state: state.into(),
            detected_by: detected,
            managed_by: "host".into(),
            studio: "Read-only here: FluxVM did not create it. Use `fluxctl kube up` to create a cluster FluxVM manages.".into(),
            api: (state == "running").then(|| "not-checked".to_owned()),
            nodes: None,
            ready_nodes: None,
            note: vnote,
            units: unit_infos,
            paths,
            api_ports: if state == "running" { d.ports.to_vec() } else { vec![] },
        });
    }

    for r in RUNTIMES {
        let unit_infos: Vec<UnitInfo> = units
            .iter()
            .filter(|u| r.units.contains(&u.0.as_str()))
            .map(|u| UnitInfo {
                name: u.0.clone(),
                description: u.1.clone(),
                state: unit_state(&root, &u.0),
            })
            .collect();
        let socks: Vec<PathInfo> = r
            .sockets
            .iter()
            .filter(|s| is_socket(&root, s))
            .filter_map(|s| path_info(&root, "socket", s))
            .collect();
        let proc_hit = r.comms.iter().any(|c| comms.contains(*c));
        let bin = find_bin(&root, r.bins, &[]);
        // containerd's embedded copy is only "there" with its socket; the plain `containerd` process is the system one.
        let proc_hit = proc_hit && r.id != "containerd-k3s";
        if unit_infos.is_empty() && socks.is_empty() && !proc_hit && bin.is_none() {
            continue;
        }
        let svc_running = unit_infos
            .iter()
            .any(|u| u.name.ends_with(".service") && u.state == "running");
        let state = if svc_running || (proc_hit && r.id != "podman") {
            "running"
        } else if !socks.is_empty() {
            if r.id == "containerd-k3s" {
                "running"
            } else {
                "available"
            }
        } else if !unit_infos.is_empty() {
            "stopped"
        } else {
            "installed"
        };
        let mut detected = vec![];
        if !unit_infos.is_empty() {
            detected.push("systemd unit".to_owned());
        }
        if !socks.is_empty() {
            detected.push("socket present".to_owned());
        }
        if proc_hit {
            detected.push("running process".to_owned());
        }
        if bin.is_some() {
            detected.push("binary on disk".to_owned());
        }
        let mut paths = socks;
        let probed = bin.as_ref().map(|b| probes.probe_version(b));
        let version = probed.clone().and_then(Result::ok);
        if let Some(b) = &bin
            && let Some(pi) = path_info(&root, "binary", &b.to_string_lossy())
        {
            paths.push(pi);
        }
        let vnote = if r.id == "containerd-k3s" {
            Some(
                "Embedded in k3s: no separate binary, so its version is the one k3s reports."
                    .to_owned(),
            )
        } else {
            no_version_note(bin.as_deref(), probed.as_ref())
        };
        env.runtimes.push(Finding {
            kind: "container-runtime".into(),
            id: r.id.into(),
            name: r.name.into(),
            flavor: None,
            version,
            state: state.into(),
            detected_by: detected,
            managed_by: "host".into(),
            studio: r.studio.into(),
            api: None,
            nodes: None,
            ready_nodes: None,
            note: vnote,
            units: unit_infos,
            paths,
            api_ports: vec![],
        });
    }
    env
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::os::unix::net::UnixListener;

    struct Table(BTreeMap<&'static str, &'static str>);
    impl Probes for Table {
        fn version_of(&self, bin: &Path) -> Option<String> {
            self.0.get(bin.to_str()?).and_then(|t| parse_version(t))
        }
    }

    fn put(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    fn exe(root: &Path, rel: &str) {
        put(root, rel, "#!/bin/sh\n");
        std::fs::set_permissions(root.join(rel), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    fn sock(root: &Path, rel: &str) -> UnixListener {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        UnixListener::bind(p).unwrap()
    }
    fn proc(root: &Path, pid: u32, comm: &str) {
        put(root, &format!("proc/{pid}/comm"), &format!("{comm}\n"));
        // Must never be read: poison it.
        put(root, &format!("proc/{pid}/cmdline"), "--token=SECRET");
    }
    fn running(root: &Path, unit: &str, pid: u32) {
        put(
            root,
            &format!("sys/fs/cgroup/system.slice/{unit}/cgroup.procs"),
            &format!("{pid}\n"),
        );
    }
    fn idle(root: &Path, unit: &str) {
        put(
            root,
            &format!("sys/fs/cgroup/system.slice/{unit}/cgroup.procs"),
            "",
        );
    }

    /// The real demo host: Kubeza unit named zkube-server (process k3s-server), k3s-embedded containerd, system
    /// containerd, podman socket-activated, no docker.
    fn demo_host(root: &Path) -> (UnixListener, UnixListener, UnixListener) {
        put(
            root,
            "etc/systemd/system/zkube-server.service",
            "[Unit]\nDescription=Zyvor Kubeza server (upstream K3s v1.3x)\n[Service]\nExecStart=/usr/local/bin/k3s-server server\n",
        );
        put(
            root,
            "etc/systemd/system/zkube-ui.service",
            "[Unit]\nDescription=Zyvor Kubeza console\n[Service]\nExecStart=/usr/local/bin/zkube-ui\n",
        );
        put(
            root,
            "lib/systemd/system/containerd.service",
            "[Unit]\nDescription=containerd container runtime\n",
        );
        put(
            root,
            "lib/systemd/system/podman.socket",
            "[Unit]\nDescription=Podman API Socket\n",
        );
        put(
            root,
            "lib/systemd/system/podman.service",
            "[Unit]\nDescription=Podman API Service\n",
        );
        exe(root, "usr/local/bin/k3s-server");
        exe(root, "usr/bin/podman");
        exe(root, "usr/bin/containerd");
        put(root, "etc/rancher/k3s/k3s.yaml", "token: SECRET-KUBECONFIG");
        put(root, "var/lib/rancher/k3s/server/token", "SECRET");
        running(root, "zkube-server.service", 100);
        running(root, "zkube-ui.service", 101);
        running(root, "containerd.service", 102);
        idle(root, "podman.service");
        proc(root, 100, "k3s-server");
        proc(root, 102, "containerd");
        (
            sock(root, "run/k3s/containerd/containerd.sock"),
            sock(root, "run/containerd/containerd.sock"),
            sock(root, "run/podman/podman.sock"),
        )
    }

    fn probes() -> Table {
        Table(BTreeMap::from([
            (
                "/usr/local/bin/k3s-server",
                "k3s version v1.36.6+k3s1 (abcdef)\ngo version go1.25",
            ),
            ("/usr/bin/podman", "podman version 5.7.0"),
            (
                "/usr/bin/containerd",
                "containerd github.com/containerd/containerd v1.7.28 hash",
            ),
        ]))
    }

    #[test]
    fn demo_host_layout() {
        let t = tempfile::tempdir().unwrap();
        let _socks = demo_host(t.path());
        let env = scan(
            t.path(),
            None,
            Os::Linux,
            &DetectConfig::default(),
            &probes(),
            5,
        );
        assert_eq!(env.kubernetes.len(), 1);
        let k = &env.kubernetes[0];
        assert_eq!(
            (k.id.as_str(), k.name.as_str(), k.state.as_str()),
            ("k3s", "Kubeza (k3s)", "running")
        );
        assert_eq!(k.flavor.as_deref(), Some("kubeza"));
        assert_eq!(k.version.as_deref(), Some("v1.36.6+k3s1"));
        assert_eq!(k.managed_by, "host");
        assert!(
            k.detected_by
                .iter()
                .any(|d| d.contains("zkube-server.service"))
        );
        assert!(
            k.paths
                .iter()
                .any(|p| p.kind == "kubeconfig" && p.path == "/etc/rancher/k3s/k3s.yaml")
        );
        let ids: Vec<&str> = env.runtimes.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["podman", "containerd", "containerd-k3s"]);
        assert!(!ids.contains(&"docker"));
        let by = |id: &str| env.runtimes.iter().find(|r| r.id == id).unwrap();
        assert_eq!(by("podman").state, "available");
        assert_eq!(by("podman").version.as_deref(), Some("5.7.0"));
        assert_eq!(by("containerd").state, "running");
        assert_eq!(by("containerd").version.as_deref(), Some("v1.7.28"));
        assert_eq!(by("containerd-k3s").state, "running");
        let sock = by("podman")
            .paths
            .iter()
            .find(|p| p.kind == "socket")
            .unwrap();
        assert_eq!(sock.path, "/run/podman/podman.sock");
        assert!(sock.mode.is_some());
    }

    #[test]
    fn nothing_secret_is_returned() {
        let t = tempfile::tempdir().unwrap();
        let _s = demo_host(t.path());
        let env = scan(
            t.path(),
            None,
            Os::Linux,
            &DetectConfig::default(),
            &probes(),
            5,
        );
        let json = serde_json::to_string(&env).unwrap();
        assert!(!json.contains("SECRET"));
        let mut k = env.kubernetes[0].clone();
        k.redact();
        assert!(k.paths.is_empty());
        assert!(!serde_json::to_string(&k).unwrap().contains("k3s.yaml"));
    }

    #[test]
    fn disabled_and_empty_host() {
        let t = tempfile::tempdir().unwrap();
        let _s = demo_host(t.path());
        let off = DetectConfig {
            enabled: false,
            ..Default::default()
        };
        let env = scan(t.path(), None, Os::Linux, &off, &probes(), 1);
        assert!(env.kubernetes.is_empty() && env.runtimes.is_empty() && !env.enabled);
        let empty = tempfile::tempdir().unwrap();
        let env = scan(
            empty.path(),
            None,
            Os::Linux,
            &DetectConfig::default(),
            &probes(),
            1,
        );
        assert!(env.kubernetes.is_empty() && env.runtimes.is_empty() && env.enabled);
    }

    #[test]
    fn stopped_unit_and_docker_socket() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        put(
            r,
            "lib/systemd/system/k3s.service",
            "[Unit]\nDescription=Lightweight Kubernetes\n",
        );
        idle(r, "k3s.service");
        put(
            r,
            "lib/systemd/system/docker.service",
            "[Unit]\nDescription=Docker\n",
        );
        running(r, "docker.service", 7);
        let _d = sock(r, "var/run/docker.sock");
        let env = scan(
            r,
            None,
            Os::Linux,
            &DetectConfig::default(),
            &Table(BTreeMap::new()),
            1,
        );
        assert_eq!(env.kubernetes[0].state, "stopped");
        assert_eq!(env.kubernetes[0].flavor, None);
        assert_eq!(env.kubernetes[0].name, "k3s");
        let d = &env.runtimes[0];
        assert_eq!(
            (d.id.as_str(), d.state.as_str(), d.version.clone()),
            ("docker", "running", None)
        );
    }

    #[test]
    fn installed_only_by_binary_and_other_distros() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        exe(r, "usr/local/bin/rke2");
        put(r, "var/lib/k0s/x", "");
        proc(r, 5, "kubelet");
        let env = scan(
            r,
            None,
            Os::Linux,
            &DetectConfig::default(),
            &Table(BTreeMap::new()),
            1,
        );
        let st: Vec<(&str, &str)> = env
            .kubernetes
            .iter()
            .map(|k| (k.id.as_str(), k.state.as_str()))
            .collect();
        // rke2/k0s run a kubelet of their own: a `kubelet` process is theirs, not a kubeadm install.
        assert_eq!(st, [("rke2", "installed"), ("k0s", "installed")]);
    }

    /// The demo host as the real `/v1/environment` saw it: binary `k3s` (not `k3s-server`), ExecStart `k3s server`,
    /// process comm `k3s-server`, no kubelet/kubeadm binary, no /etc/kubernetes, but /var/lib/kubelet (Kubeza's
    /// kubelet data dir, also made by fluxvm.service). Exactly one Kubernetes finding, with a version.
    fn real_demo_host(root: &Path) -> Vec<UnixListener> {
        put(
            root,
            "etc/systemd/system/zkube-server.service",
            "[Unit]\nDescription=Zyvor Kubeza server\n[Service]\nExecStartPre=-/sbin/modprobe overlay\nExecStart=/usr/local/bin/k3s server\n",
        );
        exe(root, "usr/local/bin/k3s");
        exe(root, "usr/bin/podman");
        put(root, "var/lib/kubelet/pods/x/volumes", "");
        put(root, "etc/rancher/k3s/k3s.yaml", "token: SECRET");
        running(root, "zkube-server.service", 100);
        proc(root, 100, "k3s-server");
        vec![
            sock(root, "run/k3s/containerd/containerd.sock"),
            sock(root, "run/containerd/containerd.sock"),
        ]
    }

    #[test]
    fn var_lib_kubelet_is_not_a_kubeadm_install() {
        let t = tempfile::tempdir().unwrap();
        let _s = real_demo_host(t.path());
        let probes = Table(BTreeMap::from([
            (
                "/usr/local/bin/k3s",
                "k3s version v1.36.6+k3s1 (fa45d6a5)\ngo version go1.26",
            ),
            ("/usr/bin/podman", "podman version 5.7.0"),
        ]));
        let env = scan(
            t.path(),
            None,
            Os::Linux,
            &DetectConfig::default(),
            &probes,
            1,
        );
        let ids: Vec<(&str, &str)> = env
            .kubernetes
            .iter()
            .map(|k| (k.id.as_str(), k.name.as_str()))
            .collect();
        assert_eq!(ids, [("k3s", "Kubeza (k3s)")]);
        assert_eq!(env.kubernetes[0].version.as_deref(), Some("v1.36.6+k3s1"));
        assert_eq!(env.kubernetes[0].note, None);
        // /var/lib/kubelet alone (no other distribution) is not evidence either.
        let t2 = tempfile::tempdir().unwrap();
        put(t2.path(), "var/lib/kubelet/pods/x", "");
        let env = scan(
            t2.path(),
            None,
            Os::Linux,
            &DetectConfig::default(),
            &probes,
            1,
        );
        assert!(env.kubernetes.is_empty());
    }

    #[test]
    fn a_real_kubeadm_node_is_still_detected() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        put(
            r,
            "lib/systemd/system/kubelet.service",
            "[Unit]\nDescription=kubelet: The Kubernetes Node Agent\n[Service]\nExecStart=/usr/bin/kubelet\n",
        );
        exe(r, "usr/bin/kubelet");
        put(r, "etc/kubernetes/kubelet.conf", "x");
        put(r, "etc/kubernetes/admin.conf", "x");
        put(r, "etc/kubernetes/manifests/kube-apiserver.yaml", "x");
        put(r, "var/lib/kubelet/config.yaml", "x");
        running(r, "kubelet.service", 7);
        proc(r, 7, "kubelet");
        let env = scan(
            r,
            None,
            Os::Linux,
            &DetectConfig::default(),
            &Table(BTreeMap::new()),
            1,
        );
        assert_eq!(env.kubernetes.len(), 1);
        let k = &env.kubernetes[0];
        assert_eq!((k.id.as_str(), k.state.as_str()), ("kubeadm", "running"));
        assert!(
            k.paths
                .iter()
                .any(|p| p.path == "/etc/kubernetes/admin.conf")
        );
        // ... also next to another distribution, when its own unit/files show it.
        put(r, "etc/rancher/k3s/k3s.yaml", "x");
        let env = scan(
            r,
            None,
            Os::Linux,
            &DetectConfig::default(),
            &Table(BTreeMap::new()),
            1,
        );
        let ids: Vec<&str> = env.kubernetes.iter().map(|k| k.id.as_str()).collect();
        assert_eq!(ids, ["k3s", "kubeadm"]);
    }

    #[test]
    fn unreadable_version_says_why() {
        let t = tempfile::tempdir().unwrap();
        let _s = real_demo_host(t.path());
        // The daemon could not run any binary (what AppArmor did on the demo host).
        let env = scan(
            t.path(),
            None,
            Os::Linux,
            &DetectConfig::default(),
            &Table(BTreeMap::new()),
            1,
        );
        let k = &env.kubernetes[0];
        assert_eq!(k.version, None);
        let n = k.note.as_deref().unwrap();
        assert!(
            n.contains("/usr/local/bin/k3s --version") && n.contains("gave no version"),
            "{n}"
        );
        let by = |id: &str| env.runtimes.iter().find(|r| r.id == id).unwrap();
        assert!(
            by("podman")
                .note
                .as_deref()
                .unwrap()
                .contains("/usr/bin/podman")
        );
        assert!(
            by("containerd")
                .note
                .as_deref()
                .unwrap()
                .contains("no binary")
        );
        assert!(
            by("containerd-k3s")
                .note
                .as_deref()
                .unwrap()
                .contains("Embedded in k3s")
        );
        // With a version there is no note.
        let probes = Table(BTreeMap::from([(
            "/usr/bin/podman",
            "podman version 5.7.0",
        )]));
        let env = scan(
            t.path(),
            None,
            Os::Linux,
            &DetectConfig::default(),
            &probes,
            1,
        );
        assert_eq!(
            env.runtimes.iter().find(|r| r.id == "podman").unwrap().note,
            None
        );
    }

    /// The real probe on a real (script) binary: allow-listed name, mode 0755, output parsed.
    #[test]
    fn exec_probe_reads_a_real_binary() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("k3s");
        std::fs::write(&p, "#!/bin/sh\necho 'k3s version v1.36.6+k3s1 (abc)'\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(ExecProbes.version_of(&p).as_deref(), Some("v1.36.6+k3s1"));
    }

    /// The real Mac mini: docker CLI + qemu + kubectl from Homebrew, no Docker Desktop, no Colima.
    #[test]
    fn mac_mini_layout() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        for b in [
            "opt/homebrew/bin/docker",
            "opt/homebrew/bin/qemu-system-aarch64",
            "opt/homebrew/bin/kubectl",
        ] {
            exe(r, b);
        }
        let home = r.join("Users/mini");
        std::fs::create_dir_all(&home).unwrap();
        let table = Table(BTreeMap::from([(
            "/opt/homebrew/bin/docker",
            "Docker version 29.0.1, build x",
        )]));
        let env = scan(
            r,
            Some(&home),
            Os::Macos,
            &DetectConfig::default(),
            &table,
            1,
        );
        assert!(env.kubernetes.is_empty());
        let ids: Vec<(&str, &str, &str)> = env
            .runtimes
            .iter()
            .map(|x| (x.id.as_str(), x.kind.as_str(), x.state.as_str()))
            .collect();
        assert_eq!(
            ids,
            [
                ("qemu", "container-runtime", "installed"),
                ("docker-cli", "tool", "installed"),
                ("kubectl", "tool", "installed")
            ]
        );
        assert_eq!(env.runtimes[1].version.as_deref(), Some("29.0.1"));
    }

    #[test]
    fn mac_colima_and_desktop_are_reported_not_run() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        exe(r, "opt/homebrew/bin/colima");
        std::fs::create_dir_all(r.join("Applications/Docker.app")).unwrap();
        let home = r.join("h");
        let _s = sock(&home, ".orbstack/run/docker.sock");
        let env = scan(
            r,
            Some(&home),
            Os::Macos,
            &DetectConfig::default(),
            &Table(BTreeMap::new()),
            1,
        );
        let by = |id: &str| env.runtimes.iter().find(|x| x.id == id).unwrap();
        assert_eq!(by("colima").state, "installed");
        assert_eq!(by("docker-desktop").state, "installed");
        assert_eq!(by("orbstack").state, "available");
        // colima's name is not on the run list: even a real probe would not execute it.
        assert_eq!(
            ExecProbes.version_of(&r.join("opt/homebrew/bin/colima")),
            None
        );
    }

    #[test]
    fn version_parsing() {
        assert_eq!(
            parse_version("Docker version 27.1.1, build 6312585").as_deref(),
            Some("27.1.1")
        );
        assert_eq!(
            parse_version("k3s version v1.36.6+k3s1 (a)").as_deref(),
            Some("v1.36.6+k3s1")
        );
        assert_eq!(
            parse_version("crio version 1.31.0").as_deref(),
            Some("1.31.0")
        );
        assert_eq!(parse_version("no numbers here"), None);
        assert_eq!(parse_version("x 1.2.3;rm -rf"), None);
    }

    #[test]
    fn exec_probe_refuses_unlisted_and_writable() {
        let t = tempfile::tempdir().unwrap();
        exe(t.path(), "bin/evil");
        assert_eq!(ExecProbes.version_of(&t.path().join("bin/evil")), None);
        put(
            t.path(),
            "bin/podman",
            "#!/bin/sh\necho podman version 9.9.9\n",
        );
        let p = t.path().join("bin/podman");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert_eq!(ExecProbes.version_of(&p), None, "group/world writable");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(ExecProbes.version_of(&p).as_deref(), Some("9.9.9"));
    }

    /// One lookup for the scan and the Docker page: standard directories first (a launchd daemon's `PATH` has no
    /// `/opt/homebrew/bin`), then `PATH`; plain files without the execute bit and relative `PATH` entries do not count.
    #[test]
    fn find_executable_searches_standard_dirs_then_path() {
        let t = tempfile::tempdir().unwrap();
        let std_dir = t.path().join("homebrew");
        let path_dir = t.path().join("onpath");
        std::fs::create_dir_all(&std_dir).unwrap();
        std::fs::create_dir_all(&path_dir).unwrap();
        let std_s = std_dir.to_str().unwrap();
        let path = std::env::join_paths([&path_dir]).unwrap();
        // Nothing anywhere.
        assert_eq!(find_executable_in("docker", &[std_s], Some(&path)), None);
        // A file without the execute bit is not a command.
        put(&std_dir, "docker", "#!/bin/sh\n");
        assert_eq!(find_executable_in("docker", &[std_s], None), None);
        // Only in a standard directory, with an empty PATH (the launchd case).
        std::fs::set_permissions(
            std_dir.join("docker"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert_eq!(
            find_executable_in("docker", &[std_s], Some(std::ffi::OsStr::new(""))),
            Some(std_dir.join("docker"))
        );
        assert_eq!(
            find_executable_in("docker", &[std_s], None),
            Some(std_dir.join("docker"))
        );
        // Standard directories win over PATH.
        put(&path_dir, "docker", "#!/bin/sh\n");
        std::fs::set_permissions(
            path_dir.join("docker"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert_eq!(
            find_executable_in("docker", &[std_s], Some(&path)),
            Some(std_dir.join("docker"))
        );
        // Only on PATH.
        assert_eq!(
            find_executable_in("docker", &[], Some(&path)),
            Some(path_dir.join("docker"))
        );
        // A relative PATH entry is ignored.
        let rel = std::ffi::OsStr::new("onpath");
        assert_eq!(find_executable_in("docker", &[], Some(rel)), None);
        // The lists the real lookup uses.
        assert!(standard_bin_dirs(Os::Macos).contains(&"/opt/homebrew/bin"));
        assert!(standard_bin_dirs(Os::Linux).contains(&"/usr/bin"));
    }

    /// Script probe helper: a `podman` (or other allow-listed name) file with `body`, mode 0755.
    fn fake_bin(dir: &Path, name: &str, body: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    /// What `podman --version` really prints on the demo host (Ubuntu 26.04, podman 5.7.0): one line on stdout.
    #[test]
    fn probe_reads_podman_style_output() {
        let t = tempfile::tempdir().unwrap();
        let p = fake_bin(
            t.path(),
            "podman",
            "#!/bin/sh\necho 'podman version 5.7.0'\n",
        );
        assert_eq!(ExecProbes.probe_version(&p), Ok("5.7.0".to_owned()));
        assert_eq!(ExecProbes.version_of(&p).as_deref(), Some("5.7.0"));
        // A warning first (stderr) does not hide the version on stdout; a non-zero exit with a version still counts.
        let p = fake_bin(
            t.path(),
            "podman",
            "#!/bin/sh\necho 'WARN[0000] unrelated' >&2\necho 'podman version 5.7.0'\nexit 3\n",
        );
        assert_eq!(ExecProbes.probe_version(&p), Ok("5.7.0".to_owned()));
        // The version on stderr only (some tools) is read too.
        let p = fake_bin(
            t.path(),
            "docker",
            "#!/bin/sh\necho 'Docker version 29.10.1, build x' >&2\n",
        );
        assert_eq!(ExecProbes.probe_version(&p), Ok("29.10.1".to_owned()));
    }

    /// The probe runs with a cleared environment but a standard `PATH`, from `/`, with stdin closed.
    #[test]
    fn probe_runs_with_a_minimal_environment() {
        let t = tempfile::tempdir().unwrap();
        let p = fake_bin(
            t.path(),
            "podman",
            "#!/bin/sh\n[ \"$PWD\" = / ] || { echo \"cwd $PWD\" >&2; exit 4; }\n[ -n \"$PATH\" ] || { echo no-path >&2; exit 5; }\n[ -z \"$FLUXVM_SECRET\" ] || { echo leaked >&2; exit 6; }\nread x && { echo stdin-open >&2; exit 7; }\necho 'podman version 5.7.0'\n",
        );
        // SAFETY of the test: only this test reads the variable, and it is removed again.
        unsafe { std::env::set_var("FLUXVM_SECRET", "x") };
        let r = ExecProbes.probe_version(&p);
        unsafe { std::env::remove_var("FLUXVM_SECRET") };
        assert_eq!(r, Ok("5.7.0".to_owned()));
    }

    #[test]
    fn probe_says_why_there_is_no_version() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path();
        // Not a program the probe runs.
        let evil = fake_bin(d, "evil", "#!/bin/sh\necho 1.2.3\n");
        let e = ExecProbes.probe_version(&evil).unwrap_err();
        assert!(e.contains("not a program FluxVM runs"), "{e}");
        // Missing.
        let e = ExecProbes.probe_version(&d.join("podman")).unwrap_err();
        assert!(e.contains("cannot be read"), "{e}");
        // Not executable.
        let p = d.join("podman");
        std::fs::write(&p, "#!/bin/sh\necho 1.2.3\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        let e = ExecProbes.probe_version(&p).unwrap_err();
        assert!(e.contains("not executable (mode 644)"), "{e}");
        // Writable by others.
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o775)).unwrap();
        let e = ExecProbes.probe_version(&p).unwrap_err();
        assert!(e.contains("writable by group or others (mode 775)"), "{e}");
        // Cannot be started (no interpreter: what a refusing profile also looks like to the caller).
        let p = fake_bin(d, "podman", "#!/nonexistent/interp\n");
        let e = ExecProbes.probe_version(&p).unwrap_err();
        assert!(e.contains("could not be started"), "{e}");
        // Exit status and the first line of stderr.
        let p = fake_bin(
            d,
            "podman",
            "#!/bin/sh\necho >&2\necho 'Error: cannot re-exec' >&2\necho 'second line' >&2\nexit 125\n",
        );
        let e = ExecProbes.probe_version(&p).unwrap_err();
        assert!(
            e.contains("exited with exit status: 125") && e.contains("Error: cannot re-exec"),
            "{e}"
        );
        assert!(!e.contains("second line"), "{e}");
        // Non-zero and silent.
        let p = fake_bin(d, "podman", "#!/bin/sh\nexit 1\n");
        let e = ExecProbes.probe_version(&p).unwrap_err();
        assert!(
            e.contains("exited with exit status: 1 and printed nothing"),
            "{e}"
        );
        // Output that is not a version.
        let p = fake_bin(d, "podman", "#!/bin/sh\necho 'podman is great'\n");
        let e = ExecProbes.probe_version(&p).unwrap_err();
        assert!(
            e.contains("printed no version number") && e.contains("podman is great"),
            "{e}"
        );
        // Exit 0, nothing printed.
        let p = fake_bin(d, "podman", "#!/bin/sh\nexit 0\n");
        let e = ExecProbes.probe_version(&p).unwrap_err();
        assert!(e.contains("exited 0 but printed nothing"), "{e}");
    }

    #[test]
    fn probe_times_out_and_does_not_wait_for_a_grandchild() {
        let t = tempfile::tempdir().unwrap();
        // A hang is stopped at the deadline (kept short here by killing the sleeper through the script's own exit).
        let p = fake_bin(t.path(), "podman", "#!/bin/sh\nexec sleep 30\n");
        let started = Instant::now();
        let e = ExecProbes.probe_version(&p).unwrap_err();
        assert!(e.contains("no answer within 5 s and was stopped"), "{e}");
        assert!(started.elapsed() < Duration::from_secs(9));
        // The tool prints the version and leaves a background child holding the pipe: the version still comes back.
        let p = fake_bin(
            t.path(),
            "podman",
            "#!/bin/sh\necho 'podman version 5.7.0'\nsleep 20 &\n",
        );
        let started = Instant::now();
        assert_eq!(ExecProbes.probe_version(&p), Ok("5.7.0".to_owned()));
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn the_note_carries_the_real_reason() {
        let b = Path::new("/usr/bin/podman");
        assert_eq!(no_version_note(Some(b), Some(&Ok("5.7.0".into()))), None);
        assert_eq!(
            no_version_note(
                Some(b),
                Some(&Err("exited with exit status: 125: boom".into()))
            )
            .unwrap(),
            "Version unknown: `/usr/bin/podman --version` exited with exit status: 125: boom."
        );
        assert_eq!(
            no_version_note(Some(b), None).unwrap(),
            "Version unknown: `/usr/bin/podman` gave no version."
        );
        assert_eq!(
            no_version_note(None, None).unwrap(),
            "Version unknown: no binary to ask was found in the standard directories."
        );
    }
}
