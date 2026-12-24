// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Native Linux container sandboxes (`runtime: "container"`): FluxVM's own runtime, no Docker, no external OCI runtime.
//!
//! A container sandbox is a [`VmRecord`] (so tenant scoping, quotas, listing, TTL and delete work unchanged) with no VMM:
//! the image is pulled and unpacked once per digest into a shared rootfs, the process runs through the
//! `fluxvm-container-run` launcher as a transient systemd unit (`systemd-run`, `--user` when rootless; without systemd the
//! daemon starts the launcher itself), and exec, files and logs are answered by joining the container's namespaces.
//! See `docs/linux-runtime.md`.

use crate::VmManager;
use crate::container_supervise::{self, EXIT_CODE_LABEL, Supervision, supervision};
use crate::oci_images;
use crate::sandbox::SandboxCreateRequest;
use anyhow::{Context, Result, bail};
use base64::Engine as _;
use fluxvm_core::config::{Config, ContainerRuntimeConfig};
use fluxvm_core::model::{VmRecord, VmStatus};
use fluxvm_ctr::probe::{HostFacts, find_launcher, probe};
use fluxvm_ctr::render::{self, Manager};
use fluxvm_ctr::runtime::{Decision, HostSupport, Request, Runtime, Trust, resolve};
use fluxvm_ctr::spec::{ContainerSpec, Hardening, Limits, Net, Restart, Seccomp};
use fluxvm_guest_protocol::{AgentResponse, MAX_FILE_TRANSFER_BYTES};
use fluxvm_image::oci_registry::{Arch, BlobStore, Compression as RegCompression, PulledImage};
use fluxvm_oci_init::config as init;
use fluxvm_oci_init::supervise::RestartPolicy;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

pub use fluxvm_ctr::runtime::RuntimeError;

pub const MARKER_FILE: &str = "container.json";
pub const RUNTIME_LABEL: &str = "fluxvm.runtime";

/// Extra settings only the native runtime has (`SandboxCreateRequest.container`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ContainerOptions {
    /// Percent of one CPU (100 = one core). Default: `vcpus` x 100 when `vcpus` is set, else unlimited.
    pub cpu_percent: Option<u32>,
    pub pids: Option<u64>,
    pub io_weight: Option<u16>,
    /// `none` (default: loopback only) or `host` (trusted/dev code only).
    pub net: Option<Net>,
    /// Replaces the default capability set (`CAP_*`).
    pub capabilities: Option<Vec<String>>,
    /// `unconfined` turns the seccomp filter off (trusted/dev code only).
    pub seccomp: Option<Seccomp>,
    /// Units this container starts after / needs (a stack), as `fx-XXXXXXXX.service`.
    pub after: Vec<String>,
    pub requires: Vec<String>,
    /// Host paths to bind into the container. Needs `sandbox.container.mount_roots`, an operator token and
    /// `dev`/`trusted` trust; the container then gets its own copy of the image's root so a mountpoint can be made.
    pub mounts: Vec<fluxvm_ctr::spec::Mount>,
}

/// Decide whether `mounts` may be granted, and return them with their sources resolved (symlinks followed once, here).
/// A bind mount hands the container part of the host, so it is off unless the operator named the directories it may come from.
pub fn check_mounts(
    mounts: &[fluxvm_ctr::spec::Mount],
    roots: &[String],
    protected: &[&Path],
    trust: Trust,
    tenant: Option<&str>,
) -> Result<Vec<fluxvm_ctr::spec::Mount>> {
    if mounts.is_empty() {
        return Ok(Vec::new());
    }
    if tenant.is_some() {
        bail!("bind mounts are for the operator: a tenant token cannot mount host paths");
    }
    if trust.is_untrusted() {
        bail!(
            "bind mounts give a container part of the host; use trust dev or trusted ({} code gets none)",
            trust.as_str()
        );
    }
    if roots.is_empty() {
        bail!(
            "bind mounts are off: list the host directories they may come from in sandbox.container.mount_roots"
        );
    }
    let roots: Vec<PathBuf> = roots
        .iter()
        .map(|r| {
            std::fs::canonicalize(r)
                .with_context(|| format!("sandbox.container.mount_roots entry {r:?}"))
        })
        .collect::<Result<_>>()?;
    let protected: Vec<PathBuf> = protected
        .iter()
        .filter_map(|p| std::fs::canonicalize(p).ok())
        .collect();
    let mut out = Vec::new();
    for m in mounts {
        m.target_parts().map_err(anyhow::Error::msg)?;
        let src = std::fs::canonicalize(&m.source)
            .with_context(|| format!("bind mount source {} does not exist", m.source.display()))?;
        if !roots.iter().any(|r| src.starts_with(r)) {
            bail!(
                "bind mount source {} is not under sandbox.container.mount_roots",
                src.display()
            );
        }
        if let Some(p) = protected
            .iter()
            .find(|p| src.starts_with(p) || p.starts_with(&src))
        {
            bail!(
                "bind mount source {} contains or is inside {}, which holds the daemon's own state",
                src.display(),
                p.display()
            );
        }
        out.push(fluxvm_ctr::spec::Mount {
            source: src,
            ..m.clone()
        });
    }
    Ok(out)
}

/// Written to the workspace when the sandbox is created; everything else is derived from it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContainerMarker {
    pub spec: ContainerSpec,
    pub decision: Decision,
    pub manager: Manager,
    pub rootless: bool,
    pub image: String,
    pub manifest_digest: String,
    /// Published ports (`-p`), served by the daemon (see `container_ports`). Absent in markers written before they existed.
    #[serde(default)]
    pub ports: Vec<crate::container_ports::PublishedPort>,
    /// Restarts and health checks the daemon does itself (see `container_supervise`).
    #[serde(default)]
    pub supervision: Option<Supervision>,
}

/// How published ports reach this container: a socket made inside its network namespace.
fn dialer_for(spec: &ContainerSpec) -> std::sync::Arc<dyn crate::container_ports::Dialer> {
    std::sync::Arc::new(crate::container_ports::NetnsDialer {
        state_dir: spec.state_dir.clone(),
        name: spec.name.clone(),
    })
}

pub fn is_container(vm: &VmRecord) -> bool {
    vm.workspace.join(MARKER_FILE).exists()
}

pub fn load(vm: &VmRecord) -> Result<Option<ContainerMarker>> {
    match std::fs::read(vm.workspace.join(MARKER_FILE)) {
        Ok(raw) => Ok(Some(
            serde_json::from_slice(&raw).context("container marker file is corrupt")?,
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).context("reading container marker"),
    }
}

pub fn host_arch() -> Arch {
    if cfg!(target_arch = "aarch64") {
        Arch::Arm64
    } else {
        Arch::Amd64
    }
}

/// Everything [`build_spec`] needs, resolved by the caller (so the function is pure and testable).
pub struct SpecInputs<'a> {
    pub id: Uuid,
    pub state_dir: &'a Path,
    pub rootfs: &'a Path,
    pub image_ref: &'a str,
    pub process: &'a init::ProcessSpec,
    pub oci: &'a crate::oci_sandbox::OciSandboxSpec,
    pub req: &'a SandboxCreateRequest,
    pub options: &'a ContainerOptions,
    pub cfg: &'a ContainerRuntimeConfig,
    pub trust: Trust,
    pub rootless: bool,
    pub launcher: &'a Path,
    pub manager: Manager,
}

fn short(id: Uuid) -> String {
    id.simple().to_string()[..8].to_string()
}

pub fn unit_name_for(id: Uuid) -> String {
    format!("fx-{}", short(id))
}

/// What the native runtime cannot do, refused up front with the reason (never accepted and ignored).
pub fn refuse_unsupported(
    req: &SandboxCreateRequest,
    oci: &crate::oci_sandbox::OciSandboxSpec,
) -> Result<()> {
    let nope: [(bool, &str, &str); 7] = [
        (
            !oci.expose.is_empty(),
            "expose",
            "stacks over a private network are not implemented for native containers yet",
        ),
        (
            !oci.gateway_hosts.is_empty(),
            "gateway_hosts",
            "there is no NAT gateway for native containers",
        ),
        (
            !oci.networks.is_empty(),
            "networks",
            "private VM networks are a vz feature",
        ),
        (
            !oci.hosts.is_empty(),
            "hosts",
            "extra /etc/hosts entries are not implemented for native containers yet",
        ),
        (
            !oci.secret_env.is_empty(),
            "secret_env",
            "write-only secrets need the VM meta share; pass env explicitly",
        ),
        (
            req.http_proxy_port.is_some() || !req.http_proxy_ports.is_empty(),
            "http_proxy_port",
            "the HTTP proxy needs a guest network",
        ),
        (
            req.host_gpu || req.gpus.unwrap_or(0) > 0,
            "gpu",
            "GPU passthrough is a VM feature",
        ),
    ];
    if let Some((_, what, why)) = nope.iter().find(|(set, _, _)| *set) {
        bail!("runtime=container does not support {what}: {why}");
    }
    Ok(())
}

/// Turn a request plus the resolved image process into the container the launcher runs. Pure: no I/O.
pub fn build_spec(i: &SpecInputs<'_>) -> Result<ContainerSpec> {
    let c = i.cfg;
    let memory_mib = i
        .req
        .memory_mib
        .or_else(|| i.req.profile.map(|p| p.memory_mib()))
        .unwrap_or(c.default_memory_mib);
    if memory_mib > c.max_memory_mib {
        bail!(
            "memory_mib {memory_mib} is above sandbox.container.max_memory_mib ({})",
            c.max_memory_mib
        );
    }
    let pids = i.options.pids.unwrap_or(c.default_pids);
    if pids > c.max_pids {
        bail!(
            "pids {pids} is above sandbox.container.max_pids ({})",
            c.max_pids
        );
    }
    let cpu_percent = i
        .options
        .cpu_percent
        .or_else(|| i.req.vcpus.map(|v| u32::from(v) * 100));
    let allow_hosts = crate::container_egress::parse_allow_hosts(&i.req.allow_hosts)?;
    // As for a vz sandbox, `allow_hosts` implies no network of the container's own, so `offline` adds nothing to it.
    let net = if !allow_hosts.is_empty() {
        if i.options.net == Some(Net::Host) {
            bail!("allow_hosts cannot be enforced with container.net = host");
        }
        if i.rootless {
            bail!(
                "allow_hosts needs a root daemon: the proxy listens inside the container's network namespace, which a rootless daemon cannot enter"
            );
        }
        Net::Allowlist
    } else if i.req.offline {
        Net::None
    } else {
        i.options.net.unwrap_or(Net::None)
    };
    if net == Net::Host && i.trust.is_untrusted() {
        bail!(
            "container.net = host shares the host's network with {} code; use a VM, or trust dev/trusted",
            i.trust.as_str()
        );
    }
    let seccomp = i.options.seccomp.unwrap_or_default();
    if seccomp == Seccomp::Unconfined && i.trust.is_untrusted() {
        bail!("container.seccomp = unconfined is for dev/trusted code only");
    }
    let mut hardening = Hardening {
        read_only_root: i.oci.read_only_root,
        seccomp,
        ..Hardening::default()
    };
    if let Some(caps) = &i.options.capabilities {
        hardening.capabilities = caps.clone();
    } else if net == Net::Allowlist {
        hardening
            .capabilities
            .retain(|c| !fluxvm_ctr::spec::EGRESS_DROPPED_CAPS.contains(&c.as_str()));
    }
    // Rootless: your uid is mapped to root in the container and nothing else exists there.
    let user = match (i.rootless, i.oci.user.as_deref()) {
        (true, None) | (true, Some("0" | "0:0" | "root")) => String::new(),
        (true, Some(u)) => bail!(
            "a rootless container runs as root in its own user namespace; user {u:?} needs a root daemon"
        ),
        (false, _) => i.process.user.clone(),
    };
    let ttl = match (i.req.ttl_seconds, c.max_ttl_seconds) {
        (Some(t), 0) => Some(t),
        (Some(t), max) => Some(t.min(max)),
        (None, 0) => None,
        (None, max) => Some(max),
    };
    let name = unit_name_for(i.id);
    let mut env = i.process.env.clone();
    env.retain(|e| !e.starts_with("HOSTNAME="));
    if net == Net::Allowlist {
        crate::container_egress::set_proxy_env(&mut env);
    }
    let spec = ContainerSpec {
        name: name.clone(),
        image: i.image_ref.to_string(),
        rootfs: i.rootfs.to_path_buf(),
        argv: i.process.argv.clone(),
        env,
        workdir: i.process.cwd.clone(),
        user,
        limits: Limits {
            memory_mib: Some(memory_mib),
            cpu_percent,
            pids: Some(pids),
            io_weight: i.options.io_weight,
        },
        hardening,
        net,
        // When the daemon supervises, the unit runs once.
        restart: match supervision(i.oci, i.manager).map_or(i.oci.restart, |_| RestartPolicy::No) {
            RestartPolicy::No => Restart::No,
            RestartPolicy::OnFailure => Restart::OnFailure,
            RestartPolicy::Always => Restart::Always,
        },
        restart_sec: 1,
        ttl_seconds: ttl,
        after: i.options.after.clone(),
        requires: i.options.requires.clone(),
        state_dir: i.state_dir.to_path_buf(),
        log_path: i.state_dir.join("console.log"),
        cgroup_dir: (i.manager == Manager::Direct).then(|| direct_cgroup(&name)),
        launcher: i.launcher.to_path_buf(),
        mounts: i.options.mounts.clone(),
        allow_hosts,
    };
    spec.validate().map_err(anyhow::Error::msg)?;
    Ok(spec)
}

/// Where the launcher puts the cgroup without a service manager: a sibling subtree of the daemon's own cgroup.
fn direct_cgroup(name: &str) -> PathBuf {
    let own = std::fs::read_to_string("/proc/self/cgroup")
        .ok()
        .and_then(|s| fluxvm_ctr::probe::parse_self_cgroup(&s))
        .unwrap_or_else(|| "/".into());
    PathBuf::from(format!(
        "/sys/fs/cgroup{}/{name}",
        own.trim_end_matches('/')
    ))
}

/// The user a request that names none gets, when it asked for something other than the sandbox default (`nobody`): only when
/// neither the request nor the image's `User` names one, so an image that drops privileges still does.
fn default_user_for(
    oci: &crate::oci_sandbox::OciSandboxSpec,
    image_user: Option<&str>,
) -> Option<String> {
    let named = oci.user.as_deref().is_some_and(|u| !u.is_empty())
        || image_user.is_some_and(|u| !u.is_empty());
    if named {
        return None;
    }
    oci.default_user.clone().filter(|u| !u.is_empty())
}

/// `uid`, `uid:gid`, `name` or `name:group` to numeric `uid:gid`, using the image's `/etc/passwd` and `/etc/group`.
pub fn resolve_user_str(user: &str, passwd: &str, group: &str) -> Result<String> {
    let (u, g) = match user.split_once(':') {
        Some((u, g)) => (u, Some(g)),
        None => (user, None),
    };
    let find = |db: &str, name: &str| -> Option<(u32, u32)> {
        db.lines().find_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            (f.first() == Some(&name) && f.len() >= 3).then(|| {
                let id = f[2].parse().ok()?;
                let gid = f.get(3).and_then(|g| g.parse().ok()).unwrap_or(id);
                Some((id, gid))
            })?
        })
    };
    let (uid, pgid) = match u.parse::<u32>() {
        Ok(n) => (n, find(passwd, u).map_or(n, |(_, g)| g)),
        Err(_) => find(passwd, u)
            .with_context(|| format!("user {u:?} is not in the image's /etc/passwd"))?,
    };
    let gid = match g {
        None => pgid,
        Some(g) => match g.parse::<u32>() {
            Ok(n) => n,
            Err(_) => find(group, g)
                .map(|(id, _)| id)
                .with_context(|| format!("group {g:?} is not in the image's /etc/group"))?,
        },
    };
    Ok(format!("{uid}:{gid}"))
}

fn read_in_root(root: &Path, rel: &str) -> String {
    fluxvm_oci_init::unpack::secure_join(root, Path::new(rel))
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default()
}

fn hex_of(digest: &str) -> Result<&str> {
    digest
        .strip_prefix("sha256:")
        .filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .with_context(|| format!("{digest:?} is not a sha256 digest"))
}

fn convert(c: RegCompression) -> init::Compression {
    match c {
        RegCompression::None => init::Compression::None,
        RegCompression::Gzip => init::Compression::Gzip,
        RegCompression::Zstd => init::Compression::Zstd,
    }
}

/// Mountpoints the launcher needs inside the image root, so a read-only root never has to create them.
fn ensure_mountpoints(root: &Path) -> Result<()> {
    for d in ["proc", "dev", "sys", "tmp", "run", "etc"] {
        std::fs::create_dir_all(root.join(d)).with_context(|| format!("creating /{d}"))?;
    }
    let resolv = root.join("etc/resolv.conf");
    if std::fs::symlink_metadata(&resolv).is_err() {
        std::fs::write(&resolv, b"")?;
    }
    Ok(())
}

static BUILD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// The unpacked rootfs for `image`, built once per manifest digest and ownership mode and then shared read-only.
/// Layers are verified against their diff_ids and applied with whiteouts honoured.
pub fn ensure_cache(cfg: &Config, image: &PulledImage, privileged: bool) -> Result<PathBuf> {
    let hex = hex_of(&image.manifest_digest)?;
    let base = cfg.state_dir.join("ctr");
    let dest = base.join("rootfs").join(format!(
        "{hex}-{}",
        if privileged { "root" } else { "user" }
    ));
    let done = dest.join(".fluxvm-unpacked");
    if done.exists() {
        return Ok(dest);
    }
    let _guard = BUILD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if done.exists() {
        return Ok(dest);
    }
    let store = BlobStore::for_state_dir(&cfg.state_dir);
    let tmp = base
        .join("build")
        .join(format!("{}-{}", &hex[..12], Uuid::new_v4().simple()));
    std::fs::create_dir_all(&tmp)?;
    let opts = fluxvm_oci_init::unpack::Options {
        preserve_owner: privileged,
        special_files: privileged,
        xattrs: false,
    };
    let built = (|| -> Result<()> {
        for l in &image.layers {
            let blob = std::fs::File::open(store.path(&l.digest)?).with_context(|| {
                format!("layer {} is not in the blob store; pull again", l.digest)
            })?;
            let got = fluxvm_oci_init::unpack::apply_layer(
                &tmp,
                std::io::BufReader::new(blob),
                convert(l.compression),
                &opts,
            )
            .with_context(|| format!("unpacking layer {}", l.digest))?;
            if got != l.diff_id {
                bail!(
                    "layer {} unpacks to {got}, not the diff_id {} its image config names",
                    l.digest,
                    l.diff_id
                );
            }
        }
        ensure_mountpoints(&tmp)?;
        std::fs::write(
            tmp.join(".fluxvm-unpacked"),
            image.manifest_digest.as_bytes(),
        )?;
        Ok(())
    })();
    if let Err(e) = built {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(e);
    }
    std::fs::create_dir_all(dest.parent().unwrap())?;
    if std::fs::rename(&tmp, &dest).is_err() {
        // Lost a race with another daemon process; theirs is as good as ours.
        let _ = std::fs::remove_dir_all(&tmp);
        if !done.exists() {
            bail!(
                "could not install the unpacked rootfs at {}",
                dest.display()
            );
        }
    }
    Ok(dest)
}

/// A volume used for the first time is root's and empty: hand it to the container's user, or that user cannot write it.
fn give_new_volume(dir: &Path, user: &str) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let mut ids = user.split(':').map(|p| p.parse::<u32>().ok());
    let Some(uid) = ids.next().flatten() else {
        return Ok(());
    };
    let gid = ids.next().flatten().unwrap_or(uid);
    if std::fs::symlink_metadata(dir)?.uid() == 0 && std::fs::read_dir(dir)?.next().is_none() {
        std::os::unix::fs::chown(dir, Some(uid), Some(gid))
            .with_context(|| format!("giving the volume {} to {user}", dir.display()))?;
    }
    Ok(())
}

fn copy_rootfs(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    let out = std::process::Command::new("cp")
        .arg("-a")
        .arg("--reflink=auto")
        .arg(format!("{}/.", from.display()))
        .arg(to)
        .output()
        .context("running cp")?;
    if !out.status.success() {
        bail!(
            "copying the rootfs: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ContainerState {
    pub running: bool,
    pub pid: Option<i32>,
    pub exit_code: Option<i32>,
}

pub fn state_of(state_dir: &Path) -> ContainerState {
    let pid: Option<i32> = std::fs::read_to_string(state_dir.join("pid"))
        .ok()
        .and_then(|s| s.trim().parse().ok());
    let exit_code: Option<i32> = std::fs::read_to_string(state_dir.join("exit"))
        .ok()
        .and_then(|s| s.trim().parse().ok());
    let alive = pid.is_some_and(|p| Path::new(&format!("/proc/{p}")).exists());
    ContainerState {
        running: alive && exit_code.is_none(),
        pid,
        exit_code,
    }
}

fn clip(b: &[u8]) -> String {
    const MAX: usize = 4 << 20;
    String::from_utf8_lossy(&b[..b.len().min(MAX)]).into_owned()
}

/// `fluxctl sandbox inspect` for a container sandbox.
#[derive(Debug, Clone, Serialize)]
pub struct ContainerInspect {
    pub id: Uuid,
    pub runtime: &'static str,
    pub decision: Decision,
    pub manager: Manager,
    pub rootless: bool,
    pub image: String,
    pub manifest_digest: String,
    pub state: ContainerState,
    /// Published ports: `host_ip:host` on the host reaches `127.0.0.1:container` inside.
    pub ports: Vec<crate::container_ports::PublishedPort>,
    /// With an egress allow-list: the only hosts the container can reach. Empty: no allow-list.
    pub allow_hosts: Vec<String>,
    /// The container as a systemd unit file: read it, copy it, reuse it.
    pub unit: String,
    pub systemd_run: Vec<String>,
    pub cgroup_files: Vec<(String, String)>,
}

pub fn inspect_marker(id: Uuid, m: &ContainerMarker) -> ContainerInspect {
    ContainerInspect {
        id,
        runtime: "container",
        decision: m.decision.clone(),
        manager: m.manager,
        rootless: m.rootless,
        image: m.image.clone(),
        manifest_digest: m.manifest_digest.clone(),
        state: state_of(&m.spec.state_dir),
        ports: m.ports.clone(),
        allow_hosts: m.spec.allow_hosts.clone(),
        unit: render::unit_file(&m.spec, m.rootless),
        systemd_run: render::systemd_run_argv(&m.spec, m.manager),
        cgroup_files: render::cgroup_files(&m.spec),
    }
}

impl VmManager {
    /// What this host can do for each runtime, honouring `sandbox.container`.
    pub fn runtime_facts(&self) -> HostFacts {
        let c = &self.cfg.sandbox.container;
        let mut f = probe();
        if !c.launcher.is_empty() {
            let p = PathBuf::from(&c.launcher);
            f.launcher = p.is_file().then_some(p);
        } else if f.launcher.is_none() {
            f.launcher = find_launcher();
        }
        f
    }

    fn container_manager(&self, f: &HostFacts) -> Manager {
        match self.cfg.sandbox.container.manager.as_str() {
            "direct" => Manager::Direct,
            "systemd" => {
                if f.root {
                    Manager::SystemdSystem
                } else {
                    Manager::SystemdUser
                }
            }
            _ => f.manager(),
        }
    }

    pub fn runtime_support(&self) -> HostSupport {
        if cfg!(target_os = "macos") {
            return HostSupport {
                container: Err(
                    "native containers are Linux only; on a Mac every container is its own VM (vz)"
                        .into(),
                ),
                vm_image: Ok(()),
                vm_plain: Ok(()),
            };
        }
        let mut s = self.runtime_facts().support();
        if s.vm_image.is_ok() {
            s.vm_image = crate::oci_microvm::host_support(&self.cfg);
        }
        if !self.cfg.sandbox.container.enabled {
            s.container = Err("disabled by sandbox.container.enabled = false".into());
        }
        s
    }

    /// Decide the runtime for a create request. `None` when the request is a plain VM sandbox that asked for nothing.
    pub fn decide_runtime(&self, req: &SandboxCreateRequest) -> Result<Option<Decision>> {
        if req.oci.is_none() && req.runtime.is_none() {
            return Ok(None);
        }
        let c = &self.cfg.sandbox.container;
        let runtime = match req.runtime {
            Some(r) => r,
            None => c
                .default_runtime
                .parse::<Runtime>()
                .map_err(anyhow::Error::msg)
                .context("sandbox.container.default_runtime")?,
        };
        let trust = match req.trust {
            Some(t) => t,
            None => c
                .default_trust
                .parse::<Trust>()
                .map_err(anyhow::Error::msg)
                .context("sandbox.container.default_trust")?,
        };
        let d = resolve(
            &Request {
                runtime,
                trust,
                image: req.oci.is_some(),
                allow_container_untrusted: req.allow_container_untrusted,
                operator_allows_untrusted: c.allow_untrusted,
            },
            &self.runtime_support(),
        )?;
        Ok(Some(d))
    }

    pub(crate) async fn create_container_sandbox(
        self: &std::sync::Arc<Self>,
        req: SandboxCreateRequest,
        decision: Decision,
        token_tenant: Option<&str>,
        created_by_token: Option<&str>,
        launch: bool,
    ) -> Result<VmRecord> {
        // `validate` holds the Mac relay's port rules (host ports from 1024, offline excludes ports); a native container's ports
        // are checked by `container_ports::parse_all` below.
        let mut checked = req.clone();
        if let Some(o) = checked.oci.as_mut() {
            o.ports.clear();
        }
        crate::oci_sandbox::validate(&checked)?;
        let oci = req
            .oci
            .clone()
            .context("runtime=container needs oci.image")?;
        refuse_unsupported(&req, &oci)?;
        let ports = crate::container_ports::parse_all(&oci.ports)?;
        let mut options = req.container.clone().unwrap_or_default();
        let trust = match req.trust {
            Some(t) => t,
            None => self
                .cfg
                .sandbox
                .container
                .default_trust
                .parse::<Trust>()
                .map_err(anyhow::Error::msg)?,
        };
        options.mounts = check_mounts(
            &options.mounts,
            &self.cfg.sandbox.container.mount_roots,
            &[&self.cfg.state_dir, &self.cfg.run_dir],
            trust,
            token_tenant,
        )?;
        if !ports.is_empty() && options.net == Some(Net::Host) {
            bail!(
                "published ports cannot be combined with container.net = host: the container already listens on the host's addresses"
            );
        }
        let facts = self.runtime_facts();
        let manager = self.container_manager(&facts);
        let launcher = facts
            .launcher
            .clone()
            .context("the fluxvm-container-run launcher was not found")?;
        let rootless = !facts.root;
        if !ports.is_empty() && rootless {
            bail!(
                "published ports need a root daemon: they are served by entering the container's network namespace, which a rootless daemon cannot do (it would have to join the user namespace first)"
            );
        }
        let arch = match oci.platform.as_deref() {
            Some(p) => Arch::parse(p)?,
            None => host_arch(),
        };
        if arch != host_arch() {
            bail!(
                "a native container runs images for this host's architecture ({}) only; there is no emulation",
                host_arch().platform()
            );
        }

        let id = Uuid::new_v4();
        let mut create = crate::procbox_sandbox::minimal_request(
            req.name.clone(),
            &crate::procbox_sandbox::ProcboxSpec {
                net_ports: vec![],
                max_memory_mib: req
                    .memory_mib
                    .unwrap_or(self.cfg.sandbox.container.default_memory_mib),
                max_processes: 0,
                timeout_seconds: 0,
                cpu_seconds: None,
                uid: None,
            },
        );
        create.image = PathBuf::from("container");
        if let Some(t) = token_tenant {
            create.tenant = Some(t.to_string());
        }
        create.created_by_token = created_by_token.map(String::from);
        create.ttl_seconds = req.ttl_seconds;
        if create.name.is_empty() {
            create.name = format!("sandbox-{}", Uuid::new_v4());
        }
        self.enforce_token_quotas(created_by_token, &create).await?;

        let image = oci_images::pull(&self.cfg, &oci.image, arch).await?;
        crate::oci_policy::enforce(&self.cfg, &image, oci.policy_override, created_by_token)?;
        let cfg2 = self.cfg.clone();
        let img2 = image.clone();
        let cache = tokio::task::spawn_blocking(move || ensure_cache(&cfg2, &img2, !rootless))
            .await
            .context("unpack worker panicked")??;

        // Named volumes are bind mounts of directories FluxVM owns, so they need no `mount_roots`. The lock is held
        // until the record that claims them exists.
        static VOLUMES: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let volumes_guard = match req.volumes.is_empty() {
            true => None,
            false => Some(VOLUMES.lock().await),
        };
        let mut volume_dirs = Vec::new();
        if !req.volumes.is_empty() {
            volume_dirs = self
                .resolve_volumes(create.tenant.as_deref(), &req.volumes, true)
                .await?;
            // Only root may walk to them on the host: a container's root can leave setuid files there.
            if !rootless && self.cfg.sandbox.volumes_dir.is_none() {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(
                    self.cfg.state_dir.join("volumes"),
                    std::fs::Permissions::from_mode(0o700),
                )?;
            }
            for (v, host) in req.volumes.iter().zip(&volume_dirs) {
                options.mounts.push(fluxvm_ctr::spec::Mount {
                    source: host.clone(),
                    target: v.guest_path.clone(),
                    read_only: v.read_only,
                });
                create
                    .shared_folders
                    .push(fluxvm_core::model::SharedFolder {
                        host_path: host.clone(),
                        guest_path: v.guest_path.clone(),
                        read_only: v.read_only,
                    });
            }
        }

        let workspace = self.cfg.state_dir.join("instances").join(id.to_string());
        let staged = (|| -> Result<(ContainerSpec, PathBuf)> {
            use std::os::unix::fs::PermissionsExt;
            std::fs::create_dir_all(&workspace)?;
            std::fs::set_permissions(&workspace, std::fs::Permissions::from_mode(0o700))?;
            // A shared cache cannot grow mountpoints, so a container with bind mounts gets its own copy of the root
            // (the launcher still makes it read-only when asked).
            let rootfs = if oci.read_only_root && options.mounts.is_empty() {
                cache.clone()
            } else {
                let r = workspace.join("rootfs");
                copy_rootfs(&cache, &r)?;
                r
            };
            let image_proc = init::ImageProcess {
                entrypoint: image.config.entrypoint.clone(),
                cmd: image.config.cmd.clone(),
                env: image.config.env.clone(),
                working_dir: image.config.working_dir.clone(),
                user: image.config.user.clone(),
            };
            let overrides = init::ProcessOverrides {
                entrypoint: oci.entrypoint.clone(),
                command: oci.command.clone(),
                env: oci.env.clone(),
                workdir: oci.workdir.clone(),
                user: oci.user.clone(),
            };
            let mut process = init::resolve_process(&image_proc, &overrides)?;
            if let Some(user) = default_user_for(&oci, image.config.user.as_deref()) {
                process.user = user;
            }
            if !rootless {
                process.user = resolve_user_str(
                    &process.user,
                    &read_in_root(&rootfs, "etc/passwd"),
                    &read_in_root(&rootfs, "etc/group"),
                )?;
            }
            if !rootless {
                for dir in &volume_dirs {
                    give_new_volume(dir, &process.user)?;
                }
            }
            let spec = build_spec(&SpecInputs {
                id,
                state_dir: &workspace,
                rootfs: &rootfs,
                image_ref: &oci.image,
                process: &process,
                oci: &oci,
                req: &req,
                options: &options,
                cfg: &self.cfg.sandbox.container,
                trust,
                rootless,
                launcher: &launcher,
                manager,
            })?;
            std::fs::write(
                workspace.join("spec.json"),
                serde_json::to_vec_pretty(&spec)?,
            )?;
            let marker = ContainerMarker {
                spec: spec.clone(),
                decision: decision.clone(),
                manager,
                rootless,
                image: oci.image.clone(),
                manifest_digest: image.manifest_digest.clone(),
                ports: ports.clone(),
                supervision: supervision(&oci, manager),
            };
            std::fs::write(
                workspace.join(MARKER_FILE),
                serde_json::to_vec_pretty(&marker)?,
            )?;
            Ok((spec, rootfs))
        })();
        let (spec, _rootfs) = match staged {
            Ok(v) => v,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&workspace);
                return Err(e.context("preparing the container"));
            }
        };

        // Listen before launching, so a port that is taken fails the create instead of a container that cannot be reached.
        if launch
            && !ports.is_empty()
            && let Err(e) = self
                .container_ports
                .ensure(id, &ports, dialer_for(&spec))
                .await
        {
            let _ = std::fs::remove_dir_all(&workspace);
            return Err(e);
        }
        if launch && let Err(e) = launch_and_wait(&spec, manager).await {
            self.container_ports.release(id);
            let _ = std::fs::remove_dir_all(&workspace);
            return Err(e);
        }
        if launch && let Err(e) = self.container_egress.ensure(id, &spec).await {
            teardown(&spec, manager).await;
            self.container_ports.release(id);
            let _ = std::fs::remove_dir_all(&workspace);
            return Err(e);
        }
        let expires_at = create
            .ttl_seconds
            .map(|s| chrono::Utc::now() + chrono::Duration::seconds(s as i64));
        let mut record = crate::procbox_sandbox::make_record(id, &workspace, create, expires_at);
        record
            .labels
            .insert(RUNTIME_LABEL.into(), "container".into());
        record
            .labels
            .insert("fluxvm.runtime.reason".into(), decision.reason.clone());
        record
            .labels
            .insert("fluxvm.runtime.unit".into(), spec.unit_name());
        record
            .labels
            .insert(oci_images::OCI_LABEL.into(), image.manifest_digest.clone());
        record.labels.insert(
            crate::oci_sandbox::OCI_IMAGE_LABEL.into(),
            oci.image.clone(),
        );
        if !launch {
            record.status = VmStatus::Stopped;
            record
                .labels
                .insert(crate::oci_sandbox::CREATED_LABEL.into(), "true".into());
        }
        if let Err(e) = self.store.insert(record.clone()).await {
            self.container_ports.release(id);
            self.container_egress.release(id);
            teardown(&spec, manager).await;
            let _ = std::fs::remove_dir_all(&workspace);
            return Err(e);
        }
        drop(volumes_guard);
        let vm_id = id.to_string();
        let tenant = record.request.tenant.clone().unwrap_or_default();
        crate::audit_event(
            "vm.create",
            &[
                ("vm_id", &vm_id),
                ("tenant", &tenant),
                ("backend", "container"),
            ],
        );
        Ok(record)
    }

    /// Start a native container that was created without being started, or that has exited or been stopped. Its
    /// console log is appended to, so earlier runs stay readable.
    pub(crate) async fn container_start(
        &self,
        mut vm: VmRecord,
        m: &ContainerMarker,
    ) -> Result<VmRecord> {
        if state_of(&m.spec.state_dir).running {
            if vm.status != VmStatus::Running {
                vm.status = VmStatus::Running;
                self.store.update(vm.clone()).await?;
            }
            return Ok(vm);
        }
        container_supervise::reset(&m.spec.state_dir);
        vm.labels.remove(EXIT_CODE_LABEL);
        if let Err(e) = self.relaunch_container(&vm, m).await {
            vm.status = VmStatus::Failed;
            vm.error = Some(format!("{e:#}"));
            self.store.update(vm).await?;
            return Err(e);
        }
        vm.status = VmStatus::Running;
        vm.error = None;
        vm.labels.remove(crate::oci_sandbox::CREATED_LABEL);
        self.store.update(vm.clone()).await?;
        crate::audit_event("vm.start", &[("vm_id", &vm.id.to_string())]);
        Ok(vm)
    }

    /// Run the container's process (again): open its ports, clear the previous run, launch.
    pub(crate) async fn relaunch_container(
        &self,
        vm: &VmRecord,
        m: &ContainerMarker,
    ) -> Result<()> {
        // Listen first: a port that is taken fails the start with its name, and the container is left as it was.
        if !m.ports.is_empty() {
            self.container_ports
                .ensure(vm.id, &m.ports, dialer_for(&m.spec))
                .await?;
        }
        // A proxy left from the previous run listens in a namespace that is gone.
        self.container_egress.release(vm.id);
        // Clear the previous run: a failed or still loaded unit would refuse the same name, and its pid and exit
        // files would be read as this run's.
        teardown(&m.spec, m.manager).await;
        for f in ["pid", "exit"] {
            match std::fs::remove_file(m.spec.state_dir.join(f)) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).with_context(|| format!("removing the old {f} file")),
            }
        }
        let started = match launch_and_wait(&m.spec, m.manager).await {
            Ok(()) => self.container_egress.ensure(vm.id, &m.spec).await,
            Err(e) => Err(e),
        };
        if let Err(e) = started {
            teardown(&m.spec, m.manager).await;
            self.container_egress.release(vm.id);
            self.container_ports.release(vm.id);
            return Err(e);
        }
        Ok(())
    }

    /// Stop a native container: its processes get SIGTERM and, after the launcher's grace period, SIGKILL; with
    /// `force`, SIGKILL at once. Returns an error rather than reporting `Stopped` while the process is still there.
    pub(crate) async fn container_stop(
        &self,
        mut vm: VmRecord,
        m: &ContainerMarker,
        force: bool,
    ) -> Result<VmRecord> {
        let dir = &m.spec.state_dir;
        let before = state_of(dir);
        let init = before
            .pid
            .filter(|pid| before.running && in_container_cgroup(*pid, &m.spec.name));
        if force && let Some(pid) = init {
            // PID 1 of the container's namespace: its death takes every other process in it along.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            wait_gone(pid, Duration::from_secs(5)).await;
        }
        teardown(&m.spec, m.manager).await;
        if let Some(pid) = init
            && !wait_gone(pid, Duration::from_secs(5)).await
        {
            bail!(
                "container {} is still running (pid {pid}) after stopping unit {}",
                vm.name,
                m.spec.unit_name()
            );
        }
        // The launcher records the exit code; if it was killed before it could, say the host killed the container.
        let never_started = vm.labels.contains_key(crate::oci_sandbox::CREATED_LABEL);
        if !never_started && state_of(dir).exit_code.is_none() {
            std::fs::write(
                dir.join("exit"),
                crate::oci_sandbox::KILLED_EXIT_CODE.to_string(),
            )
            .context("recording the exit code")?;
        }
        self.container_ports.release(vm.id);
        self.container_egress.release(vm.id);
        if let Some(code) = state_of(dir).exit_code {
            vm.labels.insert(EXIT_CODE_LABEL.into(), code.to_string());
        }
        vm.status = VmStatus::Stopped;
        vm.pid = None;
        vm.error = None;
        self.store.update(vm.clone()).await?;
        crate::audit_event("vm.stop", &[("vm_id", &vm.id.to_string())]);
        Ok(vm)
    }

    pub(crate) async fn container_exec(
        &self,
        vm: &VmRecord,
        m: &ContainerMarker,
        argv: Vec<String>,
        timeout_seconds: Option<u64>,
    ) -> Result<AgentResponse> {
        let st = state_of(&m.spec.state_dir);
        let Some(pid) = st.pid.filter(|_| st.running) else {
            bail!(
                "container {} is not running{}; exec needs a running container",
                vm.name,
                st.exit_code
                    .map(|c| format!(" (it exited with code {c})"))
                    .unwrap_or_default()
            );
        };
        let limit = Duration::from_secs(
            timeout_seconds.unwrap_or(fluxvm_guest_protocol::DEFAULT_EXEC_TIMEOUT_SECS),
        );
        let mut cmd = tokio::process::Command::new(&m.spec.launcher);
        cmd.arg("exec")
            .arg("--spec")
            .arg(render::spec_path(&m.spec))
            .arg("--pid")
            .arg(pid.to_string())
            .arg("--")
            .args(&argv);
        cmd.stdin(std::process::Stdio::null()).kill_on_drop(true);
        let out = match tokio::time::timeout(limit, cmd.output()).await {
            Ok(r) => r.context("running the launcher")?,
            Err(_) => {
                return Ok(AgentResponse::Exec {
                    exit_code: 124,
                    stdout: String::new(),
                    stderr: format!("timed out after {}s", limit.as_secs()),
                    enforcement: None,
                });
            }
        };
        Ok(AgentResponse::Exec {
            exit_code: out.status.code().unwrap_or(-1),
            stdout: clip(&out.stdout),
            stderr: clip(&out.stderr),
            enforcement: None,
        })
    }

    fn running_pid(m: &ContainerMarker) -> Result<i32> {
        let st = state_of(&m.spec.state_dir);
        st.pid
            .filter(|_| st.running)
            .context("the container is not running")
    }

    pub(crate) async fn container_get_file(
        &self,
        m: &ContainerMarker,
        path: String,
    ) -> Result<AgentResponse> {
        let pid = Self::running_pid(m)?;
        let out = tokio::process::Command::new(&m.spec.launcher)
            .args([
                "read",
                "--pid",
                &pid.to_string(),
                "--path",
                &path,
                "--max",
                &MAX_FILE_TRANSFER_BYTES.to_string(),
            ])
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output()
            .await
            .context("running the launcher")?;
        if !out.status.success() {
            bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
        }
        let nl = out
            .stdout
            .iter()
            .position(|b| *b == b'\n')
            .context("malformed launcher output")?;
        let head = std::str::from_utf8(&out.stdout[..nl]).unwrap_or_default();
        let mode = head
            .strip_prefix("MODE ")
            .and_then(|m| u32::from_str_radix(m, 8).ok())
            .context("malformed launcher output")?;
        Ok(AgentResponse::FileContent {
            content_base64: base64::engine::general_purpose::STANDARD.encode(&out.stdout[nl + 1..]),
            mode,
        })
    }

    pub(crate) async fn container_put_file(
        &self,
        m: &ContainerMarker,
        path: String,
        content_base64: String,
        mode: Option<u32>,
    ) -> Result<AgentResponse> {
        use tokio::io::AsyncWriteExt;
        let pid = Self::running_pid(m)?;
        let data = base64::engine::general_purpose::STANDARD
            .decode(content_base64.as_bytes())
            .context("content_base64 is not valid base64")?;
        if data.len() > MAX_FILE_TRANSFER_BYTES {
            bail!(
                "file is {} bytes; the limit is {MAX_FILE_TRANSFER_BYTES}",
                data.len()
            );
        }
        let mut child = tokio::process::Command::new(&m.spec.launcher)
            .args([
                "write",
                "--pid",
                &pid.to_string(),
                "--path",
                &path,
                "--mode",
                &format!("{:o}", mode.unwrap_or(0o644)),
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .context("running the launcher")?;
        let mut stdin = child.stdin.take().context("launcher stdin")?;
        stdin.write_all(&data).await?;
        drop(stdin);
        let out = child.wait_with_output().await?;
        if !out.status.success() {
            bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(AgentResponse::FileWritten)
    }

    pub(crate) async fn container_logs(
        &self,
        vm: &VmRecord,
        m: &ContainerMarker,
        lines: usize,
    ) -> Result<crate::oci_sandbox::SandboxLogs> {
        let log = crate::oci_sandbox::read_console(&vm.log_path).await?;
        let st = state_of(&m.spec.state_dir);
        let init_error = log
            .lines()
            .rev()
            .find(|l| l.starts_with("fluxvm-container-run:"))
            .filter(|_| st.exit_code == Some(126) || st.exit_code == Some(125))
            .map(|l| {
                l.trim_start_matches("fluxvm-container-run:")
                    .trim()
                    .to_string()
            });
        let run = container_supervise::load_state(&m.spec.state_dir);
        // An exit the supervisor is about to restart is not the sandbox's exit.
        let restarting = vm.status == VmStatus::Running
            && !st.running
            && m.supervision.as_ref().is_some_and(|s| {
                let code = st.exit_code.unwrap_or(crate::oci_sandbox::KILLED_EXIT_CODE);
                container_supervise::next_restart(s, &run, code).is_some()
            });
        Ok(crate::oci_sandbox::SandboxLogs {
            id: vm.id,
            status: if st.running || restarting {
                VmStatus::Running
            } else {
                VmStatus::Stopped
            },
            oci: true,
            exit_code: st.exit_code.filter(|_| !restarting),
            init_error: init_error.filter(|_| !restarting),
            restarts: run.restarts,
            health: run.health,
            log: crate::oci_images::tail_text(&log, lines.max(1)),
        })
    }

    /// `GET /v1/sandbox/runtimes`: what this host supports for each runtime, the doctor lines and the configured defaults.
    pub fn runtime_report(&self) -> serde_json::Value {
        let f = self.runtime_facts();
        let s = self.runtime_support();
        let verdict = |r: &Result<(), String>| match r {
            Ok(()) => serde_json::json!({"available": true}),
            Err(why) => serde_json::json!({"available": false, "why": why}),
        };
        let c = &self.cfg.sandbox.container;
        serde_json::json!({
            "manager": self.container_manager(&f),
            "support": {
                "container": verdict(&s.container),
                "vm_image": verdict(&s.vm_image),
                "vm_plain": verdict(&s.vm_plain),
            },
            "defaults": {
                "runtime": c.default_runtime,
                "trust": c.default_trust,
                "allow_untrusted": c.allow_untrusted,
            },
            "doctor": f.doctor(),
            "facts": f,
        })
    }

    /// `GET /v1/sandboxes/{id}/inspect`: the runtime decision, the container as a systemd unit, and its live state.
    pub async fn container_inspect(&self, id: Uuid) -> Result<ContainerInspect> {
        let vm = self.get(id).await?;
        let m = load(&vm)?.context("this sandbox is not a native container (inspect shows the unit of a runtime=container sandbox)")?;
        Ok(inspect_marker(id, &m))
    }

    /// Keep every container's published ports in step with whether it is running: open them for a running container (after a
    /// daemon restart, or when something else started it), close them once a container has been down past a short grace, and
    /// drop those of containers that no longer exist. Runs on the reaper's tick; start, stop and delete also act at once.
    pub(crate) async fn sync_container_ports(&self) {
        self.sync_container_egress().await;
        let mut seen = std::collections::HashSet::new();
        for vm in self.store.list().await {
            let Ok(Some(m)) = load(&vm) else { continue };
            if m.ports.is_empty() {
                continue;
            }
            seen.insert(vm.id);
            if state_of(&m.spec.state_dir).running {
                if let Err(e) = self
                    .container_ports
                    .ensure(vm.id, &m.ports, dialer_for(&m.spec))
                    .await
                {
                    tracing::warn!(vm = %vm.id, error = %format!("{e:#}"), "publishing the container's ports");
                }
            } else {
                self.container_ports.note_down(vm.id);
            }
        }
        for id in self.container_ports.open() {
            if !seen.contains(&id) {
                self.container_ports.release(id);
            }
        }
    }

    /// Give every running container with an allow-list its proxy again (after a daemon restart, or when something else
    /// started it). Until then it has no way out at all.
    async fn sync_container_egress(&self) {
        // Nothing is released here: a create attaches the proxy before its record is stored. Stop and delete release.
        for vm in self.store.list().await {
            let Ok(Some(m)) = load(&vm) else { continue };
            if m.spec.net != Net::Allowlist {
                continue;
            }
            if state_of(&m.spec.state_dir).running
                && let Err(e) = self.container_egress.ensure(vm.id, &m.spec).await
            {
                tracing::warn!(vm = %vm.id, error = %format!("{e:#}"), "starting the container's egress proxy");
            }
        }
    }

    /// Stop the container and remove its transient unit and cgroup. Best effort: delete must always make progress.
    pub(crate) async fn container_teardown(&self, vm: &VmRecord) {
        self.container_ports.release(vm.id);
        self.container_egress.release(vm.id);
        if let Ok(Some(m)) = load(vm) {
            teardown(&m.spec, m.manager).await;
        }
    }
}

async fn run_cmd(argv: &[String]) -> Result<std::process::Output> {
    let (prog, args) = argv.split_first().context("empty command")?;
    tokio::process::Command::new(prog)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .await
        .with_context(|| format!("running {prog}"))
}

async fn start(spec: &ContainerSpec, manager: Manager) -> Result<()> {
    match manager {
        Manager::SystemdSystem | Manager::SystemdUser => {
            let out = run_cmd(&render::systemd_run_argv(spec, manager)).await?;
            if !out.status.success() {
                bail!(
                    "systemd-run: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
            Ok(())
        }
        Manager::Direct => {
            use std::os::unix::process::CommandExt;
            let log = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&spec.log_path)?;
            let mut cmd = std::process::Command::new(&spec.launcher);
            cmd.arg("run").arg("--spec").arg(render::spec_path(spec));
            cmd.stdin(std::process::Stdio::null())
                .stdout(log.try_clone()?)
                .stderr(log)
                .process_group(0);
            let child = cmd.spawn().context("starting the launcher")?;
            let _ = std::fs::write(spec.state_dir.join("helper.pid"), child.id().to_string());
            // Reap it when it exits so it does not linger as a zombie of the daemon.
            std::thread::spawn(move || {
                let mut child = child;
                let _ = child.wait();
            });
            Ok(())
        }
    }
}

/// Whether host process `pid` is in the cgroup of the container named `name`, so a signal never reaches a process
/// that merely reuses an old pid.
pub(crate) fn in_container_cgroup(pid: i32, name: &str) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/cgroup")).is_ok_and(|c| c.contains(name))
}

/// Wait until `pid` has exited (a zombie counts: it runs nothing).
async fn wait_gone(pid: i32, limit: Duration) -> bool {
    let began = std::time::Instant::now();
    loop {
        let gone = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(stat) => stat
                .rsplit_once(") ")
                .is_some_and(|(_, rest)| rest.starts_with('Z')),
            Err(_) => true,
        };
        if gone || began.elapsed() >= limit {
            return gone;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Start the container and wait until the launcher has recorded its pid, or it has already exited (a short command).
/// A failure of the launcher itself (not of the workload) is an error, and the unit is torn down.
async fn launch_and_wait(spec: &ContainerSpec, manager: Manager) -> Result<()> {
    // The console is appended to across runs: only what this run writes explains this run's failure.
    let before = std::fs::metadata(&spec.log_path).map_or(0, |m| m.len());
    let new_output = || {
        let all = std::fs::read(&spec.log_path).unwrap_or_default();
        let from = usize::try_from(before).unwrap_or(usize::MAX).min(all.len());
        String::from_utf8_lossy(&all[from..]).into_owned()
    };
    start(spec, manager)
        .await
        .context("starting the container")?;
    let began = std::time::Instant::now();
    loop {
        let st = state_of(&spec.state_dir);
        if st.pid.is_some() || st.exit_code.is_some() {
            break;
        }
        if began.elapsed() > Duration::from_secs(20) {
            let log = new_output();
            teardown(spec, manager).await;
            bail!(
                "the container did not start within 20s: {}",
                log.lines().last().unwrap_or("no output")
            );
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let log = new_output();
    if state_of(&spec.state_dir).pid.is_none()
        || (state_of(&spec.state_dir).exit_code == Some(125)
            && log.contains("fluxvm-container-run:"))
    {
        // The launcher itself failed (userns refused, limit not enforceable...): not the workload.
        if let Some(line) = log
            .lines()
            .rev()
            .find(|l| l.starts_with("fluxvm-container-run:"))
        {
            teardown(spec, manager).await;
            bail!(
                "the container could not be set up: {}",
                line.trim_start_matches("fluxvm-container-run:").trim()
            );
        }
    }
    Ok(())
}

pub(crate) async fn teardown(spec: &ContainerSpec, manager: Manager) {
    match manager {
        Manager::SystemdSystem | Manager::SystemdUser => {
            let user: &[&str] = if manager == Manager::SystemdUser {
                &["--user"]
            } else {
                &[]
            };
            for verb in ["stop", "reset-failed"] {
                let mut argv: Vec<String> = vec!["systemctl".into()];
                argv.extend(user.iter().map(|s| s.to_string()));
                argv.push(verb.into());
                argv.push(spec.unit_name());
                let _ = run_cmd(&argv).await;
            }
        }
        Manager::Direct => {
            let pid: Option<i32> = std::fs::read_to_string(spec.state_dir.join("helper.pid"))
                .ok()
                .and_then(|s| s.trim().parse().ok());
            if let Some(pid) = pid {
                unsafe { libc::kill(pid, libc::SIGTERM) };
                for _ in 0..120 {
                    if !Path::new(&format!("/proc/{pid}")).exists() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                unsafe { libc::kill(pid, libc::SIGKILL) };
                // A later teardown must not signal whatever reuses this pid.
                let _ = std::fs::remove_file(spec.state_dir.join("helper.pid"));
            }
            if let Some(cg) = &spec.cgroup_dir {
                // Kill whatever is left in the cgroup, then remove it.
                let _ = std::fs::write(cg.join("cgroup.kill"), "1");
                for _ in 0..20 {
                    if std::fs::remove_dir(cg).is_ok() || !cg.exists() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    fn bind(src: &Path, target: &str) -> fluxvm_ctr::spec::Mount {
        fluxvm_ctr::spec::Mount {
            source: src.to_path_buf(),
            target: target.into(),
            read_only: false,
        }
    }

    #[test]
    fn a_bind_mount_needs_an_allowed_root_an_operator_and_trusted_code() {
        let d = tempfile::tempdir().unwrap();
        let share = d.path().join("share");
        let state = d.path().join("state");
        std::fs::create_dir_all(share.join("app")).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        let root = vec![share.display().to_string()];
        let prot: Vec<&Path> = vec![&state];
        let m = vec![bind(&share.join("app"), "/data")];

        // nothing asked, nothing checked
        assert!(
            check_mounts(&[], &[], &[], Trust::Untrusted, Some("t"))
                .unwrap()
                .is_empty()
        );
        // the safe defaults
        let e = check_mounts(&m, &[], &prot, Trust::Trusted, None)
            .unwrap_err()
            .to_string();
        assert!(e.contains("mount_roots"), "{e}");
        let e = check_mounts(&m, &root, &prot, Trust::Trusted, Some("tenant-a"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("tenant"), "{e}");
        let e = check_mounts(&m, &root, &prot, Trust::Untrusted, None)
            .unwrap_err()
            .to_string();
        assert!(e.contains("dev or trusted"), "{e}");
        // allowed, and the source comes back resolved
        let ok = check_mounts(&m, &root, &prot, Trust::Dev, None).unwrap();
        assert_eq!(
            ok[0].source,
            std::fs::canonicalize(share.join("app")).unwrap()
        );
        assert_eq!(ok[0].target, "/data");

        // outside the roots, through a link out of the roots, missing, or a bad target
        let outside = d.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, share.join("link")).unwrap();
        for src in [outside.clone(), share.join("link"), share.join("absent")] {
            assert!(
                check_mounts(&[bind(&src, "/x")], &root, &prot, Trust::Trusted, None).is_err(),
                "{}",
                src.display()
            );
        }
        let e = check_mounts(
            &[bind(&share, "/proc/x")],
            &root,
            &prot,
            Trust::Trusted,
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("provides itself"), "{e}");
    }

    #[test]
    fn the_daemons_own_state_can_never_be_mounted_even_under_an_allowed_root() {
        let d = tempfile::tempdir().unwrap();
        let state = d.path().join("lib/fluxvm");
        std::fs::create_dir_all(&state).unwrap();
        // the root allows all of lib/, which contains the state dir; and a path inside the state dir
        let root = vec![d.path().join("lib").display().to_string()];
        let prot: Vec<&Path> = vec![&state];
        for src in [d.path().join("lib"), state.clone()] {
            let e = check_mounts(&[bind(&src, "/x")], &root, &prot, Trust::Trusted, None)
                .unwrap_err()
                .to_string();
            assert!(e.contains("daemon's own state"), "{e}");
        }
        std::fs::create_dir(d.path().join("lib/other")).unwrap();
        check_mounts(
            &[bind(&d.path().join("lib/other"), "/x")],
            &root,
            &prot,
            Trust::Trusted,
            None,
        )
        .unwrap();
    }

    #[test]
    fn container_options_take_mounts_and_refuse_a_misspelt_key() {
        let o: ContainerOptions = serde_json::from_value(
            serde_json::json!({"mounts": [{"source": "/srv/a", "target": "/data", "read_only": true}]}),
        )
        .unwrap();
        assert_eq!(o.mounts.len(), 1);
        assert!(
            serde_json::from_value::<ContainerOptions>(serde_json::json!({"mount": []})).is_err()
        );
    }

    #[tokio::test]
    async fn a_request_that_resolves_to_a_microvm_refuses_mounts_instead_of_dropping_them() {
        let d = tempfile::tempdir().unwrap();
        let m = crate::VmManager::new(Config {
            state_dir: d.path().join("state"),
            run_dir: d.path().join("run"),
            ..Config::default()
        })
        .unwrap();
        let req: SandboxCreateRequest = serde_json::from_value(serde_json::json!({
            "oci": {"image": "alpine:3.22"}, "runtime": "vm",
            "container": {"mounts": [{"source": "/srv/a", "target": "/data"}]}
        }))
        .unwrap();
        let e = format!("{:#}", m.create_sandbox(req, None, None).await.unwrap_err());
        // Never started without the mounts. A Mac resolves `vm` to a microVM and the mounts check refuses it; on Linux there is no
        // microVM for an image, so the runtime choice refuses first.
        #[cfg(target_os = "macos")]
        assert!(e.contains("only a native container has them"), "{e}");
        #[cfg(not(target_os = "macos"))]
        assert!(e.contains("runtime vm is not available"), "{e}");
    }

    use super::*;
    use fluxvm_core::config::ContainerRuntimeConfig;

    fn process() -> init::ProcessSpec {
        init::ProcessSpec {
            argv: vec!["/bin/sh".into(), "-c".into(), "echo hi".into()],
            env: vec!["PATH=/usr/bin".into(), "HOSTNAME=old".into()],
            cwd: "/".into(),
            user: "1000:1000".into(),
        }
    }

    fn oci() -> crate::oci_sandbox::OciSandboxSpec {
        serde_json::from_value(serde_json::json!({"image": "alpine:3.22"})).unwrap()
    }

    fn req(v: serde_json::Value) -> SandboxCreateRequest {
        serde_json::from_value(v).unwrap()
    }

    #[allow(clippy::too_many_arguments)]
    fn spec_with(
        r: &SandboxCreateRequest,
        o: &ContainerOptions,
        trust: Trust,
        rootless: bool,
        oc: &crate::oci_sandbox::OciSandboxSpec,
    ) -> Result<ContainerSpec> {
        let cfg = ContainerRuntimeConfig::default();
        let p = process();
        build_spec(&SpecInputs {
            id: Uuid::parse_str("1a2b3c4d-0000-4000-8000-000000000000").unwrap(),
            state_dir: Path::new("/var/lib/fluxvm/instances/x"),
            rootfs: Path::new("/var/lib/fluxvm/ctr/rootfs/abc-user"),
            image_ref: "alpine:3.22",
            process: &p,
            oci: oc,
            req: r,
            options: o,
            cfg: &cfg,
            trust,
            rootless,
            launcher: Path::new("/usr/bin/fluxvm-container-run"),
            manager: Manager::SystemdUser,
        })
    }

    #[test]
    fn spec_generation_defaults() {
        let s = spec_with(
            &req(serde_json::json!({"oci": {"image": "alpine:3.22"}})),
            &ContainerOptions::default(),
            Trust::Dev,
            true,
            &oci(),
        )
        .unwrap();
        assert_eq!(s.name, "fx-1a2b3c4d");
        assert_eq!(s.user, "", "rootless: your uid is root in the container");
        assert_eq!(s.limits.memory_mib, Some(512));
        assert_eq!(s.limits.pids, Some(512));
        assert_eq!(s.limits.cpu_percent, None);
        assert!(s.hardening.read_only_root);
        assert_eq!(s.net, Net::None);
        assert!(s.env.iter().all(|e| !e.starts_with("HOSTNAME=")));
        assert!(s.cgroup_dir.is_none());
        assert_eq!(
            s.log_path,
            PathBuf::from("/var/lib/fluxvm/instances/x/console.log")
        );
    }

    #[test]
    fn spec_generation_applies_request_fields() {
        let r = req(
            serde_json::json!({"oci": {"image": "alpine:3.22", "restart": "on-failure", "read_only_root": false}, "memory_mib": 256, "vcpus": 2, "ttl_seconds": 90}),
        );
        let o = ContainerOptions {
            pids: Some(64),
            io_weight: Some(50),
            after: vec!["fx-db.service".into()],
            ..Default::default()
        };
        let s = spec_with(&r, &o, Trust::Trusted, false, &r.oci.clone().unwrap()).unwrap();
        assert_eq!(s.user, "1000:1000", "a root daemon keeps the image user");
        assert_eq!(
            s.limits,
            Limits {
                memory_mib: Some(256),
                cpu_percent: Some(200),
                pids: Some(64),
                io_weight: Some(50)
            }
        );
        assert_eq!(s.restart, Restart::OnFailure);
        assert_eq!(s.ttl_seconds, Some(90));
        assert!(!s.hardening.read_only_root);
        assert_eq!(s.after, ["fx-db.service"]);
    }

    #[test]
    fn spec_generation_refusals() {
        let base = req(serde_json::json!({"oci": {"image": "alpine"}}));
        let over = req(serde_json::json!({"oci": {"image": "alpine"}, "memory_mib": 1000000}));
        assert!(
            spec_with(&over, &Default::default(), Trust::Dev, true, &oci())
                .unwrap_err()
                .to_string()
                .contains("max_memory_mib")
        );
        let host = ContainerOptions {
            net: Some(Net::Host),
            ..Default::default()
        };
        assert!(
            spec_with(&base, &host, Trust::Untrusted, true, &oci())
                .unwrap_err()
                .to_string()
                .contains("host's network")
        );
        assert_eq!(
            spec_with(&base, &host, Trust::Dev, true, &oci())
                .unwrap()
                .net,
            Net::Host
        );
        let offline = req(serde_json::json!({"oci": {"image": "alpine"}, "offline": true}));
        assert_eq!(
            spec_with(&offline, &host, Trust::Dev, true, &oci())
                .unwrap()
                .net,
            Net::None
        );
        let unconf = ContainerOptions {
            seccomp: Some(Seccomp::Unconfined),
            ..Default::default()
        };
        assert!(spec_with(&base, &unconf, Trust::Agent, true, &oci()).is_err());
        let mut nonroot = oci();
        nonroot.user = Some("1000".into());
        assert!(
            spec_with(&base, &Default::default(), Trust::Dev, true, &nonroot)
                .unwrap_err()
                .to_string()
                .contains("root daemon")
        );
    }

    #[test]
    fn allow_hosts_is_applied_or_refused_never_ignored() {
        let base = req(serde_json::json!({"oci": {"image": "a"}, "allow_hosts": ["Example.com."]}));
        refuse_unsupported(&base, base.oci.as_ref().unwrap()).unwrap();
        let s = spec_with(&base, &Default::default(), Trust::Dev, false, &oci()).unwrap();
        assert_eq!(s.net, Net::Allowlist);
        assert_eq!(s.allow_hosts, ["example.com"]);
        assert!(
            s.env
                .iter()
                .any(|e| e == "HTTPS_PROXY=http://127.0.0.1:3128")
        );
        assert!(!s.hardening.capabilities.iter().any(|c| c == "CAP_NET_RAW"));
        let refused = |o: ContainerOptions, rootless: bool| {
            spec_with(&base, &o, Trust::Dev, rootless, &oci())
                .unwrap_err()
                .to_string()
        };
        assert!(refused(Default::default(), true).contains("root daemon"));
        let host = ContainerOptions {
            net: Some(Net::Host),
            ..Default::default()
        };
        assert!(refused(host, false).contains("net = host"));
        let unconf = ContainerOptions {
            seccomp: Some(Seccomp::Unconfined),
            ..Default::default()
        };
        assert!(refused(unconf, false).contains("unconfined"));
        let admin = ContainerOptions {
            capabilities: Some(vec!["CAP_NET_ADMIN".into()]),
            ..Default::default()
        };
        assert!(refused(admin, false).contains("CAP_NET_ADMIN"));
        // the mode without hosts is refused too
        let bare = req(serde_json::json!({"oci": {"image": "a"}}));
        let mode = ContainerOptions {
            net: Some(Net::Allowlist),
            ..Default::default()
        };
        assert!(spec_with(&bare, &mode, Trust::Dev, false, &oci()).is_err());
    }

    #[test]
    fn unsupported_features_are_refused_with_a_reason() {
        let cases = [
            (
                serde_json::json!({"oci": {"image": "a", "hosts": [{"ip": "10.0.0.1", "names": ["db"]}]}}),
                "hosts",
            ),
            (
                serde_json::json!({"oci": {"image": "a", "secret_env": {"K": "v"}}}),
                "secret_env",
            ),
        ];
        for (v, what) in cases {
            let r = req(v);
            let e = refuse_unsupported(&r, r.oci.as_ref().unwrap())
                .unwrap_err()
                .to_string();
            assert!(e.contains(&format!("does not support {what}")), "{e}");
        }
        let ok = req(serde_json::json!({"oci": {"image": "a"}, "offline": true}));
        refuse_unsupported(&ok, ok.oci.as_ref().unwrap()).unwrap();
    }

    #[test]
    fn default_user_applies_only_when_nothing_names_one() {
        let mut o = oci();
        // the sandbox default stays nobody unless the request asked for another default
        assert_eq!(default_user_for(&o, None), None);
        o.default_user = Some("0".into());
        assert_eq!(default_user_for(&o, None).as_deref(), Some("0"));
        assert_eq!(
            default_user_for(&o, Some("")).as_deref(),
            Some("0"),
            "an empty image User names none"
        );
        // the image's own User and the request's win, so an image that drops privileges still does
        assert_eq!(default_user_for(&o, Some("nginx")), None);
        o.user = Some("1000".into());
        assert_eq!(default_user_for(&o, None), None);
        o.user = Some(String::new());
        assert_eq!(default_user_for(&o, None).as_deref(), Some("0"));
        o.default_user = Some(String::new());
        assert_eq!(default_user_for(&o, None), None);
    }

    #[test]
    fn user_resolution() {
        let passwd = "root:x:0:0:r:/root:/bin/sh\nnginx:x:101:101::/n:/sbin/nologin\n";
        let group = "root:x:0:\nnginx:x:101:\nstaff:x:50:\n";
        assert_eq!(resolve_user_str("nginx", passwd, group).unwrap(), "101:101");
        assert_eq!(
            resolve_user_str("nginx:staff", passwd, group).unwrap(),
            "101:50"
        );
        assert_eq!(
            resolve_user_str("1000", passwd, group).unwrap(),
            "1000:1000"
        );
        assert_eq!(resolve_user_str("101:7", passwd, group).unwrap(), "101:7");
        assert_eq!(
            resolve_user_str("65534:65534", "", "").unwrap(),
            "65534:65534"
        );
        assert!(resolve_user_str("ghost", passwd, group).is_err());
        assert!(resolve_user_str("nginx:ghost", passwd, group).is_err());
    }

    /// A running container's published ports are opened by the periodic sync, kept for a grace period when it is down, and
    /// dropped when its record is gone. Uses this process as the "container" so liveness comes from /proc.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn the_sync_opens_ports_for_running_containers_and_drops_them_with_the_record() {
        use crate::container_ports::PublishedPort;
        let dir = tempfile::tempdir().unwrap();
        let m = crate::VmManager::new(Config {
            state_dir: dir.path().join("state"),
            run_dir: dir.path().join("run"),
            ..Config::default()
        })
        .unwrap();
        let hport = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let id = Uuid::new_v4();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(workspace.join("pid"), std::process::id().to_string()).unwrap();
        let marker = ContainerMarker {
            spec: ContainerSpec {
                name: "fx-test".into(),
                state_dir: workspace.clone(),
                ..Default::default()
            },
            decision: Decision {
                runtime: Runtime::Container,
                reason: "test".into(),
                isolation: "none".into(),
                warning: None,
            },
            manager: Manager::Direct,
            rootless: false,
            image: "alpine".into(),
            manifest_digest: "sha256:0".into(),
            ports: vec![PublishedPort {
                host_ip: std::net::Ipv4Addr::LOCALHOST.into(),
                host: hport,
                container: 9,
                udp: false,
            }],
            supervision: None,
        };
        std::fs::write(
            workspace.join(MARKER_FILE),
            serde_json::to_vec(&marker).unwrap(),
        )
        .unwrap();
        let create = crate::procbox_sandbox::minimal_request(
            Some("ports".into()),
            &crate::procbox_sandbox::ProcboxSpec {
                net_ports: vec![],
                max_memory_mib: 128,
                max_processes: 0,
                timeout_seconds: 0,
                cpu_seconds: None,
                uid: None,
            },
        );
        let record = crate::procbox_sandbox::make_record(id, &workspace, create, None);
        m.store.insert(record).await.unwrap();

        let listening = || async {
            tokio::net::TcpStream::connect(("127.0.0.1", hport))
                .await
                .is_ok()
        };
        assert!(!listening().await, "nothing listens before the first sync");
        m.sync_container_ports().await;
        assert!(listening().await, "a running container's port is open");
        m.sync_container_ports().await; // idempotent
        assert!(listening().await);

        // down (the pid file says it exited): kept through the grace period, not dropped at once
        std::fs::write(workspace.join("exit"), "0").unwrap();
        m.sync_container_ports().await;
        assert!(listening().await);

        // the record goes away (deleted elsewhere): the port closes
        m.store.remove(id).await.unwrap();
        m.sync_container_ports().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!listening().await, "no record, no listener");
        assert!(m.container_ports.open().is_empty());
    }

    // `state_of` decides liveness from /proc, so this runs on Linux only (the container runtime is Linux-only).
    #[cfg(target_os = "linux")]
    #[test]
    fn state_files() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(state_of(d.path()), ContainerState::default());
        std::fs::write(d.path().join("pid"), std::process::id().to_string()).unwrap();
        let s = state_of(d.path());
        assert!(s.running && s.pid == Some(std::process::id() as i32));
        std::fs::write(d.path().join("exit"), "3").unwrap();
        let s = state_of(d.path());
        assert!(!s.running && s.exit_code == Some(3));
    }

    /// `stop` and `kill` used to only change the record, because a native container has no `pid` on it. A shell script
    /// stands in for the launcher (no namespaces), started without a service manager.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn stop_ends_the_process_and_start_runs_it_again() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let m = VmManager::new(Config {
            state_dir: d.path().join("state"),
            run_dir: d.path().join("run"),
            ..Default::default()
        })
        .unwrap();
        let workspace = d.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        let launcher = d.path().join("launcher");
        std::fs::write(
            &launcher,
            "#!/bin/sh\necho $$ > \"$(dirname \"$3\")/pid\"\nexec sleep 60\n",
        )
        .unwrap();
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
        let spec = ContainerSpec {
            name: "fx-test".into(),
            state_dir: workspace.clone(),
            log_path: workspace.join("console.log"),
            launcher,
            ..Default::default()
        };
        let marker = ContainerMarker {
            spec,
            decision: Decision {
                runtime: Runtime::Container,
                reason: "test".into(),
                isolation: "none".into(),
                warning: None,
            },
            manager: Manager::Direct,
            rootless: true,
            image: "alpine".into(),
            manifest_digest: "sha256:0".into(),
            ports: Vec::new(),
            supervision: None,
        };
        std::fs::write(
            workspace.join(MARKER_FILE),
            serde_json::to_vec(&marker).unwrap(),
        )
        .unwrap();
        let create = crate::procbox_sandbox::minimal_request(
            Some("held".into()),
            &crate::procbox_sandbox::ProcboxSpec {
                net_ports: vec![],
                max_memory_mib: 64,
                max_processes: 0,
                timeout_seconds: 0,
                cpu_seconds: None,
                uid: None,
            },
        );
        let mut record =
            crate::procbox_sandbox::make_record(Uuid::new_v4(), &workspace, create, None);
        record.status = VmStatus::Stopped;
        record
            .labels
            .insert(crate::oci_sandbox::CREATED_LABEL.into(), "true".into());
        let id = record.id;
        m.store.insert(record).await.unwrap();

        for round in ["first start", "start again"] {
            let vm = m.start(id).await.expect(round);
            assert_eq!(vm.status, VmStatus::Running, "{round}");
            assert!(
                !vm.labels.contains_key(crate::oci_sandbox::CREATED_LABEL),
                "{round}"
            );
            let st = state_of(&workspace);
            assert!(st.running, "{round}: {st:?}");
            let pid = st.pid.unwrap();
            let vm = if round == "first start" {
                m.stop(id).await.unwrap()
            } else {
                m.kill(id).await.unwrap()
            };
            assert_eq!(vm.status, VmStatus::Stopped, "{round}");
            assert!(
                wait_gone(pid, Duration::from_secs(5)).await,
                "{round}: process {pid} is still running"
            );
            assert_eq!(
                state_of(&workspace).exit_code,
                Some(crate::oci_sandbox::KILLED_EXIT_CODE),
                "{round}"
            );
        }
    }

    #[test]
    fn inspect_shows_the_unit_and_the_decision() {
        let s = spec_with(
            &req(serde_json::json!({"oci": {"image": "alpine:3.22"}})),
            &Default::default(),
            Trust::Dev,
            true,
            &oci(),
        )
        .unwrap();
        let m = ContainerMarker {
            spec: s,
            decision: Decision {
                runtime: Runtime::Container,
                reason: "auto: trust=dev".into(),
                isolation: "x".into(),
                warning: None,
            },
            manager: Manager::SystemdUser,
            rootless: true,
            image: "alpine:3.22".into(),
            manifest_digest: "sha256:abc".into(),
            ports: Vec::new(),
            supervision: None,
        };
        let i = inspect_marker(Uuid::nil(), &m);
        assert!(i.unit.contains("[X-FluxVM-Container]") && i.unit.contains("PrivateUsers=yes"));
        assert_eq!(i.systemd_run[1], "--user");
        assert!(i.cgroup_files.iter().any(|(k, _)| k == "memory.max"));
    }

    #[test]
    fn cache_rejects_bad_digests_and_builds_mountpoints() {
        assert!(hex_of("sha256:zz").is_err());
        let d = tempfile::tempdir().unwrap();
        ensure_mountpoints(d.path()).unwrap();
        for p in ["proc", "dev", "sys", "tmp", "run", "etc/resolv.conf"] {
            assert!(d.path().join(p).exists(), "{p}");
        }
    }

    /// Needs the network: pulls alpine from the registry, unpacks it and checks the layout. Run with
    /// `cargo test -p fluxvm-scheduler -- --ignored live_pull_and_unpack`.
    #[tokio::test]
    #[ignore = "needs registry access"]
    async fn live_pull_and_unpack() {
        let d = tempfile::tempdir().unwrap();
        let cfg = fluxvm_core::config::Config {
            state_dir: d.path().to_path_buf(),
            ..Default::default()
        };
        let image = oci_images::pull(&cfg, "alpine:3.22", host_arch())
            .await
            .unwrap();
        let cache = ensure_cache(&cfg, &image, false).unwrap();
        for p in [
            "bin/busybox",
            "etc/os-release",
            "proc",
            "dev",
            "tmp",
            "etc/resolv.conf",
            ".fluxvm-unpacked",
        ] {
            assert!(
                std::fs::symlink_metadata(cache.join(p)).is_ok(),
                "{p} missing in {}",
                cache.display()
            );
        }
        assert_eq!(
            ensure_cache(&cfg, &image, false).unwrap(),
            cache,
            "second call reuses the cache"
        );
        let rootfs = d.path().join("copy");
        copy_rootfs(&cache, &rootfs).unwrap();
        assert!(rootfs.join("bin/busybox").exists());
        let proc_ = init::resolve_process(
            &init::ImageProcess {
                entrypoint: image.config.entrypoint.clone(),
                cmd: image.config.cmd.clone(),
                env: image.config.env.clone(),
                working_dir: image.config.working_dir.clone(),
                user: image.config.user.clone(),
            },
            &init::ProcessOverrides::default(),
        )
        .unwrap();
        assert_eq!(proc_.argv, ["/bin/sh"]);
        eprintln!(
            "unpacked {} layers into {}",
            image.layers.len(),
            cache.display()
        );
    }
}
