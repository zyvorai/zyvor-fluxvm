// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! OCI sandboxes on `vz`: one lightweight Linux VM per container. The image's rootfs (built once per manifest digest, see
//! [`crate::oci_images`]) is APFS-cloned for the sandbox and booted directly with the OCI kernel and initramfs; PID 1 is
//! `fluxvm-oci-init`, which starts the guest agent and runs the image's process. Exec and files go over the agent on vsock
//! only (there is no SSH in an image), and the sandbox keeps every other sandbox property: TTL, quotas, profiles,
//! offline mode or an egress allow-list, hibernation.

use crate::VmManager;
use crate::oci_images;
use crate::sandbox::{SandboxCreateRequest, SandboxVolume};
use anyhow::{Context, Result, bail};
use fluxvm_core::agent_density::AgentProfile;
use fluxvm_core::model::{
    AppleShare, CreateVmRequest, NetworkSpec, PortForward, VmPatch, VmRecord, VmStatus,
};
use fluxvm_guest_protocol::{AgentRequest, AgentResponse};
use fluxvm_image::oci_boot::OciBoot;
use fluxvm_image::oci_registry::{Arch, PulledImage};
use fluxvm_oci_init::config as init;
use fluxvm_oci_init::supervise::{self, HealthCheck, RestartPolicy};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Label holding the reference the sandbox was created from (the digest is under [`oci_images::OCI_LABEL`]).
pub const OCI_IMAGE_LABEL: &str = "fluxvm.oci.image";
pub const OCI_DEFAULT_VCPUS: u8 = 1;
pub const OCI_DEFAULT_MEMORY_MIB: u64 = 512;
/// vz refuses to start a VM with less.
pub const OCI_MIN_MEMORY_MIB: u64 = 512;
/// From VM start to the agent answering (or the process having already exited).
pub(crate) const READY_TIMEOUT: Duration = Duration::from_secs(60);

fn default_true() -> bool {
    true
}

/// `SandboxCreateRequest.oci`: run a container image as the sandbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OciSandboxSpec {
    /// e.g. `alpine:3.22`, `ghcr.io/org/app:1.2`, `nginx@sha256:…`.
    pub image: String,
    /// `linux/arm64` (default) or `linux/amd64`, which runs under Rosetta (installed with
    /// `softwareupdate --install-rosetta --agree-to-license`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    /// Replaces the image's `Cmd`.
    #[serde(default)]
    pub command: Option<Vec<String>>,
    /// Replaces the image's `Entrypoint` (and drops its `Cmd`, as `docker run --entrypoint` does).
    #[serde(default)]
    pub entrypoint: Option<Vec<String>>,
    /// `KEY=value`, added to or replacing the image's.
    #[serde(default)]
    pub env: Vec<String>,
    #[serde(default)]
    pub workdir: Option<String>,
    /// `uid[:gid]` or `name[:group]`. Default: the image's `User`, else 65534 (nobody).
    #[serde(default)]
    pub user: Option<String>,
    /// Native containers only: the user when neither `user` nor the image's `User` names one. Default: 65534 (nobody), the
    /// sandbox hardening. The Docker API sets `0` because that is what Docker does. The microVM track ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_user: Option<String>,
    /// Mount the root read-only. `false` mounts the sandbox's own copy of the image read-write (kept until the sandbox is
    /// deleted). `/tmp` and `/run` are tmpfs either way.
    #[serde(default = "default_true")]
    pub read_only_root: bool,
    /// `keep` (default) leaves the VM up for exec after the process exits; `poweroff` stops it.
    #[serde(default)]
    pub exit_policy: init::ExitPolicy,
    /// Published TCP ports, Docker's `HOST:CONTAINER` (or `PORT` for the same number on both sides): the Mac's
    /// `127.0.0.1:HOST` reaches the container's `CONTAINER`. Host ports are 1024 and up. Not with `offline`/`allow_hosts`.
    #[serde(default)]
    pub ports: Vec<String>,
    /// Container ports *other* sandboxes and VMs on this Mac reach at the NAT gateway address, same number on both
    /// sides (`http://<gateway>:PORT`); used by stacks to connect services. 1024 and up.
    #[serde(default)]
    pub expose: Vec<u16>,
    /// Host names that resolve to the NAT gateway inside the container (`/etc/hosts`), so `db` reaches a service
    /// another sandbox `expose`s.
    #[serde(default)]
    pub gateway_hosts: Vec<String>,
    /// `no` (default), `on-failure` or `always`; restarts back off from 1 s to 60 s.
    #[serde(default)]
    pub restart: RestartPolicy,
    #[serde(default)]
    pub max_restarts: Option<u32>,
    /// A command run in the sandbox every `interval_seconds`; after `retries` failures the process is unhealthy, and
    /// with a restart policy it is stopped and restarted.
    #[serde(default)]
    pub healthcheck: Option<HealthCheck>,
    /// `{"NAME": "value"}` added to the process's environment like `env`, but write-only: kept out of the VM record and
    /// every API response, and stored only in a 0600 file in the VM's private meta share until the VM is deleted.
    #[serde(default, skip_serializing)]
    pub secret_env: BTreeMap<String, fluxvm_core::grants::Secret>,
    /// Private VM-to-VM networks to join (`10.89.N.0/24`, see `apple.networks`); works with `offline` too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub networks: Vec<fluxvm_core::model::AppleNetwork>,
    /// Extra `/etc/hosts` entries, e.g. the private-network addresses of the other services in a stack.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<init::HostEntry>,
    /// Start the image although the image policy (`<state_dir>/oci/policy.toml`) refuses it. Loud: logged on the audit
    /// target and in `policy-overrides.log`. See docs/image-supply-chain.md.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub policy_override: bool,
}

/// Most secrets per sandbox, and their combined size.
const MAX_SECRET_ENV: usize = 64;
const MAX_SECRET_ENV_BYTES: usize = 64 * 1024;

/// One published port: the Mac's `127.0.0.1:host` reaches the container's `guest`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortSpec {
    pub host: u16,
    pub guest: u16,
    pub udp: bool,
    /// `HOSTIP:` of a `-p` spec. The Mac relay always listens on 127.0.0.1 and takes only 0.0.0.0 or 127.0.0.1 here
    /// (see [`validate`]); a native Linux container honours any address.
    pub host_ip: Option<std::net::IpAddr>,
}

/// `[HOSTIP:]HOST:CONTAINER[/tcp|/udp]` or `PORT` (the same number on both sides), without any rule about which ports a
/// platform may publish. `HOSTIP` is an IPv4 address or a bracketed IPv6 one (`[::1]:8080:80`).
pub fn split_port_spec(spec: &str) -> Result<PortSpec> {
    let s = spec.trim();
    let (s, udp) = match s.split_once('/') {
        Some((p, proto)) if proto.eq_ignore_ascii_case("tcp") => (p, false),
        Some((p, proto)) if proto.eq_ignore_ascii_case("udp") => (p, true),
        Some((_, proto)) => bail!("port {spec:?}: only tcp and udp can be published, not {proto}"),
        None => (s, false),
    };
    let (host_ip, s) = if let Some(rest) = s.strip_prefix('[') {
        let (ip, rest) = rest.split_once("]:").with_context(|| {
            format!("port {spec:?}: an IPv6 host address is written [::1]:HOST:CONTAINER")
        })?;
        let ip: std::net::Ipv6Addr = ip
            .parse()
            .with_context(|| format!("port {spec:?}: {ip:?} is not an IPv6 address"))?;
        (Some(std::net::IpAddr::V6(ip)), rest)
    } else if s.matches(':').count() == 2 {
        let (ip, rest) = s.split_once(':').expect("two colons");
        let ip: std::net::Ipv4Addr = ip
            .parse()
            .with_context(|| format!("port {spec:?}: {ip:?} is not an IPv4 address"))?;
        (Some(std::net::IpAddr::V4(ip)), rest)
    } else {
        (None, s)
    };
    let num = |p: &str| -> Result<u16> {
        match p.trim().parse::<u16>() {
            Ok(n) if n > 0 => Ok(n),
            _ => bail!("port {spec:?}: {p:?} is not a port number"),
        }
    };
    let (host, guest) = match s.split_once(':') {
        Some((h, g)) => (num(h)?, num(g)?),
        None => {
            let p = num(s)?;
            (p, p)
        }
    };
    Ok(PortSpec {
        host,
        guest,
        udp,
        host_ip,
    })
}

/// [`split_port_spec`] with the Mac relay's rules: host ports from 1024, and a host address only 0.0.0.0 or 127.0.0.1.
pub fn parse_port_spec(spec: &str) -> Result<PortSpec> {
    let p = split_port_spec(spec)?;
    if let Some(ip) = p.host_ip
        && !(ip == std::net::Ipv4Addr::UNSPECIFIED || ip == std::net::Ipv4Addr::LOCALHOST)
    {
        bail!("port {spec:?}: only the host address 0.0.0.0 or 127.0.0.1 is supported here");
    }
    if p.host < 1024 {
        bail!("port {spec:?}: host ports below 1024 cannot be published on the Mac");
    }
    Ok(p)
}

/// A TCP-only port: the same as [`parse_port_spec`], refusing `/udp`.
pub fn parse_port(spec: &str) -> Result<(u16, u16)> {
    let p = parse_port_spec(spec)?;
    if p.udp {
        bail!("port {spec:?}: this is a TCP-only context, udp cannot be published here");
    }
    Ok((p.host, p.guest))
}

impl OciSandboxSpec {
    pub fn arch(&self) -> Result<Arch> {
        self.platform
            .as_deref()
            .map(Arch::parse)
            .transpose()
            .map(Option::unwrap_or_default)
    }

    pub(crate) fn overrides(&self) -> init::ProcessOverrides {
        init::ProcessOverrides {
            entrypoint: self.entrypoint.clone(),
            command: self.command.clone(),
            env: self.env.clone(),
            workdir: self.workdir.clone(),
            user: self.user.clone(),
        }
    }
}

/// What may not be combined with `oci`.
pub(crate) fn validate(req: &SandboxCreateRequest) -> Result<()> {
    let Some(oci) = &req.oci else {
        return Ok(());
    };
    if oci.image.trim().is_empty() {
        bail!("oci.image is empty");
    }
    oci.arch()?;
    let clash = [
        (req.template.is_some(), "template"),
        (req.spec.is_some(), "spec"),
        (req.image.is_some(), "image"),
        (req.procbox.is_some(), "procbox"),
        (req.gpus.unwrap_or(0) > 0, "gpus"),
        (req.confidential.is_some(), "confidential"),
    ];
    if let Some((_, what)) = clash.iter().find(|(set, _)| *set) {
        bail!("oci cannot be combined with {what}: the image is the whole sandbox");
    }
    let mut seen = std::collections::HashSet::new();
    let mut any_udp = false;
    for p in &oci.ports {
        let port = parse_port_spec(p)?;
        any_udp |= port.udp;
        if !seen.insert((port.host, port.udp)) {
            bail!(
                "host port {}/{} is published more than once",
                port.host,
                if port.udp { "udp" } else { "tcp" }
            );
        }
    }
    if any_udp {
        // UDP goes through the userspace gateway (`apple.usernet`); the Mac's NAT relay is TCP-only.
        // `expose`/`gateway_hosts` use that NAT's gateway address and private networks add cards
        // beside it; none of them has been run with the gateway, so they are refused rather than guessed.
        for (set, what) in [
            (!oci.expose.is_empty(), "expose"),
            (!oci.gateway_hosts.is_empty(), "gateway_hosts"),
            (!oci.networks.is_empty(), "networks"),
        ] {
            if set {
                bail!("a udp port cannot be combined with {what}");
            }
        }
    }
    let mut exposed = std::collections::HashSet::new();
    for &p in &oci.expose {
        if p < 1024 {
            bail!("exposed port {p}: ports below 1024 cannot be relayed on the Mac");
        }
        if !exposed.insert(p) {
            bail!("port {p} is exposed more than once");
        }
    }
    let networked =
        !oci.ports.is_empty() || !oci.expose.is_empty() || !oci.gateway_hosts.is_empty();
    if networked && (req.offline || !req.allow_hosts.is_empty()) {
        bail!(
            "ports, expose and gateway_hosts need the sandbox's network card: they cannot be combined with offline or allow_hosts"
        );
    }
    if oci.gateway_hosts.len() > 64 {
        bail!("at most 64 gateway_hosts");
    }
    for h in &oci.gateway_hosts {
        if !init::valid_host_name(h) {
            bail!("gateway host {h:?} is not a valid host name");
        }
    }
    if let Some(h) = &oci.healthcheck {
        h.validate().map_err(anyhow::Error::msg)?;
    }
    fluxvm_apple::vznet::validate(&oci.networks)?;
    if !oci.networks.is_empty() && !req.allow_hosts.is_empty() {
        bail!(
            "networks cannot be combined with allow_hosts: another guest could relay around the proxy"
        );
    }
    if oci.hosts.len() > 256 {
        bail!("at most 256 hosts entries");
    }
    for e in &oci.hosts {
        if e.names.is_empty() {
            bail!("hosts entry {} has no names", e.ip);
        }
        if let Some(bad) = e.names.iter().find(|n| !init::valid_host_name(n)) {
            bail!("host {bad:?} is not a valid host name");
        }
    }
    if oci.secret_env.len() > MAX_SECRET_ENV {
        bail!("at most {MAX_SECRET_ENV} secret_env entries");
    }
    let mut size = 0;
    for (k, v) in &oci.secret_env {
        if !init::valid_env_name(k) {
            bail!("secret_env name {k:?} is not an environment variable name");
        }
        if v.expose().contains('\0') {
            bail!("secret_env {k} contains a NUL byte");
        }
        size += k.len() + v.expose().len();
    }
    if size > MAX_SECRET_ENV_BYTES {
        bail!("secret_env is larger than {MAX_SECRET_ENV_BYTES} bytes");
    }
    Ok(())
}

/// What a VM on this Mac already listens on: `(host port, on the gateway for guests, udp)`.
type Taken = (u16, bool, bool);

/// The forwards for `ports` (loopback) and `expose` (gateway), refused when another VM on this Mac already listens
/// there. The same number may be taken once per protocol.
fn forwards(oci: &OciSandboxSpec, taken: &[Taken]) -> Result<Vec<PortForward>> {
    let published = oci
        .ports
        .iter()
        .map(|p| parse_port_spec(p).map(|p| (p.host, p.guest, false, p.udp)));
    let exposed = oci.expose.iter().map(|&p| Ok((p, p, true, false)));
    let mut out = Vec::new();
    for f in published.chain(exposed) {
        let (host_port, guest_port, guests, udp) = f?;
        if taken.contains(&(host_port, guests, udp)) {
            bail!(
                "host port {host_port}/{} is already published by another VM",
                if udp { "udp" } else { "tcp" }
            );
        }
        out.push(PortForward {
            host_port,
            guest_port,
            protocol: if udp { "udp" } else { "tcp" }.into(),
            guests,
            host_addr: None,
        });
    }
    Ok(out)
}

/// The listeners another VM holds, from its plain NAT forwards or its `apple.usernet` forwards.
fn taken_by(vm: &VmRecord) -> Vec<Taken> {
    let mut out: Vec<Taken> = match &vm.request.network {
        NetworkSpec::User { forwards } => forwards
            .iter()
            .map(|f| {
                (
                    f.host_port,
                    f.guests,
                    f.protocol.eq_ignore_ascii_case("udp"),
                )
            })
            .collect(),
        _ => Vec::new(),
    };
    if let Some(u) = vm.request.apple.as_ref().and_then(|a| a.usernet.as_ref()) {
        out.extend(
            u.port_forwards
                .iter()
                .filter(|f| f.host_port != 0)
                .map(|f| (f.host_port, false, f.protocol.eq_ignore_ascii_case("udp"))),
        );
    }
    out
}

/// The volume shares and their mounts: share `fluxvm-vol<N>` is mounted at the volume's `guest_path`.
fn volume_shares(
    volumes: &[SandboxVolume],
    hosts: &[PathBuf],
) -> (Vec<AppleShare>, Vec<init::VolumeMount>) {
    volumes
        .iter()
        .zip(hosts)
        .enumerate()
        .map(|(i, (v, host))| {
            let tag = init::volume_tag(i);
            (
                AppleShare {
                    tag: tag.clone(),
                    host_path: host.clone(),
                    read_only: v.read_only,
                },
                init::VolumeMount {
                    tag,
                    target: v.guest_path.clone(),
                    read_only: v.read_only,
                },
            )
        })
        .unzip()
}

/// A DNS label from the sandbox name.
fn hostname_for(name: &str) -> String {
    let h: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let h = h.trim_matches('-');
    let h = &h[..h.len().min(63)];
    if h.is_empty() {
        "sandbox".into()
    } else {
        h.trim_end_matches('-').into()
    }
}

pub(crate) fn image_process(image: &PulledImage) -> init::ImageProcess {
    init::ImageProcess {
        entrypoint: image.config.entrypoint.clone(),
        cmd: image.config.cmd.clone(),
        env: image.config.env.clone(),
        working_dir: image.config.working_dir.clone(),
        user: image.config.user.clone(),
    }
}

/// The VM request for one OCI sandbox; pure, so the shape is unit-tested.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_create(
    name: &str,
    rootfs: &Path,
    boot: &OciBoot,
    process: init::ProcessSpec,
    spec: &OciSandboxSpec,
    (vcpus, memory_mib): (u8, u64),
    offline: bool,
    allow_hosts: &[String],
    forwards: Vec<PortForward>,
    (shares, mounts): (Vec<AppleShare>, Vec<init::VolumeMount>),
) -> Result<CreateVmRequest> {
    let init_config = init::InitConfig::Boot(init::BootConfig {
        hostname: hostname_for(name),
        process,
        read_only_root: spec.read_only_root,
        network: if offline {
            init::NetworkMode::None
        } else {
            init::NetworkMode::Dhcp
        },
        egress_proxy: !allow_hosts.is_empty(),
        egress_vsock_port: None,
        exit_policy: spec.exit_policy,
        agent_port: fluxvm_guest_protocol::DEFAULT_PORT,
        restart: spec.restart,
        max_restarts: spec.max_restarts,
        healthcheck: spec.healthcheck.clone(),
        mounts,
        gateway_hosts: spec.gateway_hosts.clone(),
        networks: Vec::new(),
        hosts: spec.hosts.clone(),
        rosetta: spec.arch()? == Arch::Amd64,
    });
    let mut create: CreateVmRequest = serde_json::from_value(serde_json::json!({
        "name": name,
        "backend": "vz",
        "image": rootfs,
        "vcpus": vcpus,
        "memory_mib": memory_mib,
        "kernel": boot.kernel,
        "initrd": boot.initrd,
        "kernel_args": boot.cmdline,
        "agent": {"enabled": true, "port": fluxvm_guest_protocol::DEFAULT_PORT},
        "apple": {
            "guest_os": "linux",
            "root_read_only": spec.read_only_root,
            "egress_allow": allow_hosts,
            "init_config": init_config,
            "tagged_shares": shares,
            "networks": spec.networks,
            "rosetta": spec.arch()? == Arch::Amd64,
        },
    }))
    .context("building the OCI sandbox VM request")?;
    if let Some(apple) = create.apple.as_mut() {
        apple.secret_env = spec.secret_env.clone();
    }
    let udp = forwards
        .iter()
        .any(|f| f.protocol.eq_ignore_ascii_case("udp"));
    create.network = if offline {
        if !forwards.is_empty() {
            bail!("an offline sandbox has no network card to publish ports on");
        }
        NetworkSpec::None
    } else if udp {
        // The Mac's NAT relays TCP only. The userspace gateway forwards both, so a sandbox that
        // publishes UDP gets it as its network card, with the forwards on the gateway.
        if forwards.iter().any(|f| f.guests) {
            bail!("a udp port cannot be combined with expose");
        }
        if let Some(apple) = create.apple.as_mut() {
            apple.usernet = Some(fluxvm_core::model::AppleUsernet {
                port_forwards: forwards
                    .iter()
                    .map(|f| fluxvm_core::model::AppleUsernetForward {
                        protocol: f.protocol.to_ascii_lowercase(),
                        host_addr: None,
                        host_port: f.host_port,
                        guest_port: f.guest_port,
                        guest_family: None,
                        guest_addr: None,
                    })
                    .collect(),
                ..Default::default()
            });
        }
        NetworkSpec::User {
            forwards: Vec::new(),
        }
    } else {
        NetworkSpec::User { forwards }
    };
    Ok(create)
}

/// Set on a container sandbox that was created but never started (`docker create`); removed by the first start.
pub const CREATED_LABEL: &str = "fluxvm.sandbox.created";

/// How much of the console is searched for init's exit marker, which it writes last (before the kernel powers off).
const EXIT_SEARCH_BYTES: u64 = 64 * 1024;

/// What the container of a sandbox is doing, which is not the same as what its VM record says: a process exits while
/// its VM stays up (`exit_policy: keep`), and a native container has no VM at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessState {
    /// Created and never started.
    Created,
    Running,
    Paused,
    /// The exit code; 137 when the host stopped it before it reported one.
    Exited(i32),
}

/// The exit code reported by a host that stopped a container before it reported its own (128 + SIGKILL).
pub const KILLED_EXIT_CODE: i32 = 137;

/// Read the live state of a sandbox's process. A record that is neither kind of container follows its VM status.
pub async fn process_state(vm: &VmRecord) -> ProcessState {
    if vm.labels.contains_key(CREATED_LABEL) && vm.status != VmStatus::Running {
        return ProcessState::Created;
    }
    if crate::container_sandbox::is_container(vm) {
        let st = crate::container_sandbox::state_of(&vm.workspace);
        return if st.running {
            ProcessState::Running
        } else {
            ProcessState::Exited(st.exit_code.unwrap_or(KILLED_EXIT_CODE))
        };
    }
    if !is_oci(vm) {
        return match vm.status {
            VmStatus::Creating => ProcessState::Created,
            VmStatus::Running => ProcessState::Running,
            VmStatus::Paused => ProcessState::Paused,
            VmStatus::Stopped => ProcessState::Exited(0),
            VmStatus::Failed => ProcessState::Exited(1),
        };
    }
    let exit = init::exit_code_from_log(&console_end(&vm.log_path).await);
    match vm.status {
        VmStatus::Creating => ProcessState::Created,
        VmStatus::Paused => ProcessState::Paused,
        VmStatus::Running => {
            if let Some(code) = exit {
                return ProcessState::Exited(code);
            }
            match vm.pid {
                Some(pid) if !fluxvm_core::process::process_alive(pid).await => {
                    ProcessState::Exited(KILLED_EXIT_CODE)
                }
                _ => ProcessState::Running,
            }
        }
        VmStatus::Stopped => ProcessState::Exited(exit.unwrap_or(KILLED_EXIT_CODE)),
        VmStatus::Failed => ProcessState::Exited(exit.unwrap_or(1)),
    }
}

/// The last [`EXIT_SEARCH_BYTES`] of the console (empty if there is none yet).
async fn console_end(path: &Path) -> String {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let read = async {
        let mut f = tokio::fs::File::open(path).await?;
        let len = f.metadata().await?.len();
        f.seek(std::io::SeekFrom::Start(
            len.saturating_sub(EXIT_SEARCH_BYTES),
        ))
        .await?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).await?;
        // The runner may just have rotated the log: the marker is then in the older file.
        if len < EXIT_SEARCH_BYTES {
            let mut older = path.as_os_str().to_owned();
            older.push(".1");
            if let Ok(mut head) = tokio::fs::read(older).await {
                let keep = head.len().saturating_sub(EXIT_SEARCH_BYTES as usize);
                head.drain(..keep);
                head.extend_from_slice(&buf);
                buf = head;
            }
        }
        std::io::Result::Ok(buf)
    };
    String::from_utf8_lossy(&read.await.unwrap_or_default()).into_owned()
}

/// Remove the console and its rotated file before a new boot.
pub(crate) async fn clear_console(path: &Path) -> Result<()> {
    let mut rotated = path.as_os_str().to_owned();
    rotated.push(".1");
    for p in [Path::new(&rotated), path] {
        match tokio::fs::remove_file(p).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("removing {}", p.display())),
        }
    }
    Ok(())
}

/// `GET /v1/sandboxes/{id}/logs`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxLogs {
    pub id: Uuid,
    pub status: VmStatus,
    /// A container sandbox: `exit_code` and `init_error` come from its init.
    pub oci: bool,
    pub exit_code: Option<i32>,
    pub init_error: Option<String>,
    /// How many times init restarted the process (`restart` policy).
    #[serde(default)]
    pub restarts: u32,
    /// `healthy` / `unhealthy` once a `healthcheck` has run.
    #[serde(default)]
    pub health: Option<String>,
    pub log: String,
}

/// The console log, preceded by the file the runner rotated out (`console.log.1`), if any.
pub(crate) async fn read_console(path: &Path) -> Result<String> {
    let mut rotated = path.as_os_str().to_owned();
    rotated.push(".1");
    let mut out = Vec::new();
    for p in [Path::new(&rotated), path] {
        match tokio::fs::read(p).await {
            Ok(b) => out.extend_from_slice(&b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).with_context(|| format!("reading {}", p.display())),
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// An OCI sandbox VM: exec and files only through its guest agent.
pub(crate) fn is_oci(vm: &VmRecord) -> bool {
    vm.request
        .apple
        .as_ref()
        .is_some_and(|a| a.init_config.is_some())
}

impl VmManager {
    pub(crate) async fn create_oci_sandbox(
        self: &std::sync::Arc<Self>,
        req: SandboxCreateRequest,
        token_tenant: Option<&str>,
        created_by_token: Option<&str>,
        launch: bool,
    ) -> Result<VmRecord> {
        validate(&req)?;
        let oci = req.oci.clone().context("not an OCI sandbox request")?;
        if !cfg!(target_os = "macos") {
            return self
                .create_oci_microvm(req, token_tenant, created_by_token, launch)
                .await;
        }
        let (v, m) = AgentProfile::resolve(req.profile, req.vcpus, req.memory_mib);
        let vcpus = v
            .or(req.profile.map(AgentProfile::vcpus))
            .unwrap_or(OCI_DEFAULT_VCPUS);
        let memory = m
            .or(req.profile.map(AgentProfile::memory_mib))
            .unwrap_or(OCI_DEFAULT_MEMORY_MIB);
        if vcpus == 0 {
            bail!("vcpus must be at least 1");
        }
        if memory < OCI_MIN_MEMORY_MIB {
            bail!("memory_mib must be at least {OCI_MIN_MEMORY_MIB} for a container sandbox");
        }
        // Boot artifacts first: without them nothing below can work, and the pull may be large.
        let boot = fluxvm_image::oci_boot::resolve(&self.cfg).await?;
        let arch = oci.arch()?;
        if arch == Arch::Amd64 && !fluxvm_apple::rosetta_installed() {
            bail!(
                "linux/amd64 images run under Rosetta, which is not installed: run `softwareupdate --install-rosetta --agree-to-license`"
            );
        }
        let image = oci_images::pull(&self.cfg, &oci.image, arch).await?;
        crate::oci_policy::enforce(&self.cfg, &image, oci.policy_override, created_by_token)?;
        let process = init::resolve_process(&image_process(&image), &oci.overrides())?;
        let rootfs = oci_images::ensure_rootfs(&self.cfg, &image).await?;

        let name = req
            .name
            .clone()
            .unwrap_or_else(|| format!("sandbox-{}", Uuid::new_v4()));
        let offline = req.offline || !req.allow_hosts.is_empty();
        let taken: Vec<Taken> = self
            .list()
            .await
            .into_iter()
            .filter(|vm| vm.status != VmStatus::Failed)
            .flat_map(|vm| taken_by(&vm))
            .collect();
        let forwards = forwards(&oci, &taken)?;
        let tenant = token_tenant.map(str::to_owned);
        let hosts = self
            .resolve_volumes(tenant.as_deref(), &req.volumes, true)
            .await?;
        let mut create = build_create(
            &name,
            &rootfs,
            &boot,
            process,
            &oci,
            (vcpus, memory),
            offline,
            &req.allow_hosts,
            forwards,
            volume_shares(&req.volumes, &hosts),
        )?;
        create.ttl_seconds = req.ttl_seconds;
        crate::sandbox::enforce_sandbox_tenant(&mut create, token_tenant)?;
        create.created_by_token = created_by_token.map(String::from);
        self.enforce_token_quotas(created_by_token, &create).await?;

        let started = Instant::now();
        // A warm slot is already booted and would run the process at once, so it only serves a create that starts.
        let warm = if launch {
            self.claim_oci_warm(&create, &rootfs).await
        } else {
            None
        };
        let claimed = warm.is_some();
        let record = match warm {
            Some(vm) => vm,
            None => self.create_with(create, launch, false).await?,
        };
        let id = record.id;
        let labelled = async {
            self.label_vz_sandbox(id).await?;
            let mut labels = BTreeMap::from([
                (
                    oci_images::OCI_LABEL.to_owned(),
                    Some(image.manifest_digest.clone()),
                ),
                (OCI_IMAGE_LABEL.to_owned(), Some(image.reference.clone())),
            ]);
            if !launch {
                labels.insert(CREATED_LABEL.to_owned(), Some("true".to_owned()));
            }
            self.patch(id, VmPatch { name: None, labels }).await?;
            if !launch {
                return Ok(());
            }
            self.wait_oci_ready(id, READY_TIMEOUT).await
        }
        .await;
        if let Err(e) = labelled {
            let _ = self.delete(id).await;
            return Err(e.context("starting the OCI sandbox"));
        }
        if claimed {
            crate::oci_pool::record_claim_time(started.elapsed().as_millis() as u64);
        } else if launch {
            self.spawn_oci_pool_fill();
        }
        let record = self.get(id).await?;
        self.write_sandbox_proxy_meta(&record, req.http_proxy_port, &req.http_proxy_ports)
            .await?;
        Ok(record)
    }

    /// The last `lines` lines of the sandbox console with, for a container sandbox, the process's exit code once it has
    /// exited and init's own startup error when it failed. The markers are looked for in the whole log, not just the tail.
    pub async fn sandbox_logs(&self, id: Uuid, lines: usize) -> Result<SandboxLogs> {
        let vm = self.get(id).await?;
        if let Some(m) = crate::container_sandbox::load(&vm)? {
            return self.container_logs(&vm, &m, lines).await;
        }
        let log = read_console(&vm.log_path).await?;
        Ok(SandboxLogs {
            id,
            status: vm.status,
            oci: is_oci(&vm),
            exit_code: init::exit_code_from_log(&log),
            init_error: init::init_error_from_log(&log),
            restarts: supervise::restarts_from_log(&log),
            health: supervise::health_from_log(&log),
            log: oci_images::tail_text(&log, lines.max(1)),
        })
    }

    /// Start (or start again) a container sandbox and return once it is ready, as `docker start` does: a container
    /// sandbox on `vz` answers on its guest agent (or has already exited), a native container has its process running.
    /// One that is already running is left alone.
    pub async fn start_sandbox(self: &std::sync::Arc<Self>, id: Uuid) -> Result<VmRecord> {
        let vm = self.get(id).await?;
        if matches!(
            process_state(&vm).await,
            ProcessState::Running | ProcessState::Paused
        ) {
            return Ok(vm);
        }
        // The process has exited but the record still says Running (its VM stays up, or nothing has noticed yet).
        if matches!(vm.status, VmStatus::Running | VmStatus::Paused) {
            self.kill(id)
                .await
                .context("cleaning up the previous run")?;
        }
        let started = self.start(id).await?;
        if is_oci(&started)
            && let Err(e) = self.wait_oci_ready(id, READY_TIMEOUT).await
        {
            let _ = self.kill(id).await;
            return Err(e.context("starting the container"));
        }
        self.get(id).await
    }

    /// Ready when the agent answers a ping, or when the process has already run to completion (`exit_policy: poweroff`
    /// can stop the VM before the first ping). Init's own errors (unknown user, missing binary) fail at once.
    pub(crate) async fn wait_oci_ready(&self, id: Uuid, timeout: Duration) -> Result<()> {
        let started = Instant::now();
        loop {
            let vm = self.get(id).await?;
            let log = read_console(&vm.log_path).await?;
            if let Some(reason) = init::init_error_from_log(&log) {
                bail!("the container did not start: {reason}");
            }
            if init::exit_code_from_log(&log).is_some() {
                return Ok(());
            }
            // A QEMU that died during boot leaves the record `Running`: do not wait out the timeout for it.
            if let Some(pid) = vm.pid
                && vm.backend == fluxvm_core::model::BackendKind::Qemu
                && !fluxvm_core::process::process_alive(pid).await
            {
                if init::exit_code_from_log(&read_console(&vm.log_path).await?).is_some() {
                    return Ok(());
                }
                bail!(
                    "the sandbox VM stopped while booting; console: {}",
                    oci_images::tail(&log, 8)
                );
            }
            if !matches!(vm.status, VmStatus::Running | VmStatus::Creating) {
                bail!(
                    "the sandbox VM stopped while booting; console: {}",
                    oci_images::tail(&log, 8)
                );
            }
            if let Ok(AgentResponse::Pong) =
                fluxvm_vsock_client::call(&vm, AgentRequest::Ping, Duration::from_secs(2)).await
            {
                return Ok(());
            }
            if started.elapsed() > timeout {
                bail!(
                    "the guest agent did not answer within {}s; console: {}",
                    timeout.as_secs(),
                    oci_images::tail(&log, 8)
                );
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_boot() -> OciBoot {
        OciBoot {
            kernel: "/b/oci-kernel".into(),
            initrd: "/b/oci-initrd".into(),
            cmdline: "console=hvc0".into(),
        }
    }

    fn test_process() -> init::ProcessSpec {
        init::ProcessSpec {
            argv: vec!["/bin/sh".into()],
            env: vec![],
            cwd: "/".into(),
            user: "65534:65534".into(),
        }
    }

    fn spec(json: serde_json::Value) -> OciSandboxSpec {
        serde_json::from_value(json).unwrap()
    }

    fn sandbox(json: serde_json::Value) -> SandboxCreateRequest {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn spec_defaults_are_safe() {
        let s = spec(serde_json::json!({"image": "alpine:3.22"}));
        assert!(s.read_only_root);
        assert_eq!(s.exit_policy, init::ExitPolicy::Keep);
        assert!(s.command.is_none() && s.user.is_none());
    }

    #[test]
    fn oci_excludes_other_sandbox_kinds() {
        assert!(
            validate(&sandbox(
                serde_json::json!({"oci": {"image": "alpine"}, "ttl_seconds": 60})
            ))
            .is_ok()
        );
        for extra in [
            serde_json::json!({"template": "t"}),
            serde_json::json!({"image": "debian-13"}),
            serde_json::json!({"procbox": {}}),
            serde_json::json!({"gpus": 1}),
            serde_json::json!({"confidential": "auto"}),
        ] {
            let mut j = serde_json::json!({"oci": {"image": "alpine"}});
            j.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            assert!(validate(&sandbox(j.clone())).is_err(), "{j}");
        }
        assert!(validate(&sandbox(serde_json::json!({"oci": {"image": " "}}))).is_err());
        assert!(
            validate(&sandbox(serde_json::json!({
                "oci": {"image": "alpine"}, "volumes": [{"name": "v", "guest_path": "/data/v"}],
            })))
            .is_ok(),
            "volumes are persistent shares for container sandboxes"
        );
    }

    /// `docker create` on a Mac: the VM is provisioned but not launched. Nothing boots here.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn an_unlaunched_container_vm_is_stopped_with_its_disk_and_has_run_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| {
            let p = dir.path().join(name);
            std::fs::write(&p, vec![0u8; 1 << 20]).unwrap();
            p
        };
        let boot = OciBoot {
            kernel: file("oci-kernel"),
            initrd: file("oci-initrd"),
            cmdline: "console=hvc0".into(),
        };
        let m = VmManager::new(fluxvm_core::config::Config {
            state_dir: dir.path().join("state"),
            run_dir: dir.path().join("run"),
            ..Default::default()
        })
        .unwrap();
        let create = build_create(
            "held",
            &file("rootfs.ext4"),
            &boot,
            test_process(),
            &spec(serde_json::json!({"image": "alpine", "exit_policy": "poweroff"})),
            (1, 512),
            false,
            &[],
            vec![],
            (vec![], vec![]),
        )
        .unwrap();
        let vm = m.create_with(create, false, false).await.unwrap();
        assert_eq!(vm.status, VmStatus::Stopped);
        assert_eq!(vm.pid, None);
        assert!(vm.disk.exists() && is_oci(&vm));
        assert!(!vm.log_path.exists(), "nothing has written a console");
        // Without the label the record reads as a stopped container; with it, as one never started.
        assert_eq!(
            process_state(&vm).await,
            ProcessState::Exited(KILLED_EXIT_CODE)
        );
        let labels = BTreeMap::from([(CREATED_LABEL.to_owned(), Some("true".to_owned()))]);
        let vm = m
            .patch(vm.id, VmPatch { name: None, labels })
            .await
            .unwrap();
        assert_eq!(process_state(&vm).await, ProcessState::Created);
        m.delete(vm.id).await.unwrap();
    }

    #[tokio::test]
    async fn an_exit_code_is_read_from_the_console_of_a_running_record() {
        let dir = tempfile::tempdir().unwrap();
        let boot = test_boot();
        let create = build_create(
            "state",
            Path::new("/c/rootfs.ext4"),
            &boot,
            test_process(),
            &spec(serde_json::json!({"image": "alpine"})),
            (1, 512),
            false,
            &[],
            vec![],
            (vec![], vec![]),
        )
        .unwrap();
        let mut vm = crate::procbox_sandbox::make_record(Uuid::new_v4(), dir.path(), create, None);
        vm.backend = fluxvm_core::model::BackendKind::Vz;
        assert_eq!(process_state(&vm).await, ProcessState::Running);
        std::fs::write(&vm.log_path, "booting\r\noutFLUXVM-EXIT 9\r\n").unwrap();
        assert_eq!(process_state(&vm).await, ProcessState::Exited(9));
        // The marker may be in the rotated file.
        std::fs::rename(&vm.log_path, dir.path().join("console.log.1")).unwrap();
        std::fs::write(&vm.log_path, "powering off\r\n").unwrap();
        assert_eq!(process_state(&vm).await, ProcessState::Exited(9));
        // A new boot starts from an empty console.
        clear_console(&vm.log_path).await.unwrap();
        assert_eq!(process_state(&vm).await, ProcessState::Running);
        vm.status = VmStatus::Stopped;
        assert_eq!(
            process_state(&vm).await,
            ProcessState::Exited(KILLED_EXIT_CODE)
        );
    }

    #[tokio::test]
    async fn the_console_includes_the_rotated_log_first() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("console.log");
        assert_eq!(read_console(&log).await.unwrap(), "");
        std::fs::write(&log, "new\n").unwrap();
        assert_eq!(read_console(&log).await.unwrap(), "new\n");
        std::fs::write(dir.path().join("console.log.1"), "FLUXVM-EXIT 3\n").unwrap();
        let both = read_console(&log).await.unwrap();
        assert_eq!(both, "FLUXVM-EXIT 3\nnew\n");
        assert_eq!(init::exit_code_from_log(&both), Some(3));
    }

    #[test]
    fn hostnames_are_dns_labels() {
        assert_eq!(hostname_for("My_Sandbox.1"), "my-sandbox-1");
        assert_eq!(hostname_for("---"), "sandbox");
        assert_eq!(hostname_for(&"a".repeat(80)).len(), 63);
    }

    #[test]
    fn create_request_boots_the_image_directly() {
        let boot = OciBoot {
            kernel: "/b/oci-kernel".into(),
            initrd: "/b/oci-initrd".into(),
            cmdline: "console=hvc0".into(),
        };
        let process = init::ProcessSpec {
            argv: vec!["/bin/sh".into()],
            env: vec![],
            cwd: "/".into(),
            user: "65534:65534".into(),
        };
        let s = spec(serde_json::json!({"image": "alpine", "exit_policy": "poweroff"}));
        let c = build_create(
            "web",
            Path::new("/c/rootfs.ext4"),
            &boot,
            process.clone(),
            &s,
            (1, 512),
            true,
            &["pypi.org".to_string()],
            vec![],
            (vec![], vec![]),
        )
        .unwrap();
        assert_eq!(c.backend, fluxvm_core::model::BackendKind::Vz);
        assert_eq!(c.image, Path::new("/c/rootfs.ext4"));
        assert_eq!(c.kernel.as_deref(), Some(Path::new("/b/oci-kernel")));
        assert!(matches!(c.network, NetworkSpec::None));
        assert!(c.agent.as_ref().is_some_and(|a| a.enabled));
        assert!(c.cloud_init.is_none());
        let apple = c.apple.as_ref().unwrap();
        assert!(apple.root_read_only);
        assert_eq!(apple.egress_allow, ["pypi.org"]);
        let init::InitConfig::Boot(b) =
            serde_json::from_value(apple.init_config.clone().unwrap()).unwrap()
        else {
            panic!("not a boot config")
        };
        assert_eq!(b.hostname, "web");
        assert_eq!(b.process, process);
        assert!(b.egress_proxy);
        assert_eq!(b.network, init::NetworkMode::None);
        assert_eq!(b.exit_policy, init::ExitPolicy::Poweroff);
        fluxvm_apple::validate_request(&c).unwrap();

        let online = build_create(
            "web",
            Path::new("/r"),
            &boot,
            process,
            &s,
            (1, 512),
            false,
            &[],
            vec![],
            (vec![], vec![]),
        )
        .unwrap();
        assert!(matches!(online.network, NetworkSpec::User { .. }));
    }

    #[test]
    fn amd64_images_get_the_rosetta_share_and_registration() {
        let boot = OciBoot {
            kernel: "/k".into(),
            initrd: "/i".into(),
            cmdline: "console=hvc0".into(),
        };
        let process = init::ProcessSpec {
            argv: vec!["/bin/sh".into()],
            env: vec![],
            cwd: "/".into(),
            user: "0:0".into(),
        };
        let build = |s: &OciSandboxSpec| {
            build_create(
                "x",
                Path::new("/r"),
                &boot,
                process.clone(),
                s,
                (1, 512),
                true,
                &[],
                vec![],
                (vec![], vec![]),
            )
            .unwrap()
        };
        let boot_cfg = |c: &CreateVmRequest| -> init::BootConfig {
            let init::InitConfig::Boot(b) =
                serde_json::from_value(c.apple.as_ref().unwrap().init_config.clone().unwrap())
                    .unwrap()
            else {
                panic!("not a boot config")
            };
            b
        };
        let amd = build(&spec(
            serde_json::json!({"image": "x", "platform": "linux/amd64"}),
        ));
        assert!(amd.apple.as_ref().unwrap().rosetta);
        assert!(boot_cfg(&amd).rosetta);
        fluxvm_apple::validate_request(&amd).unwrap();
        let arm = build(&spec(serde_json::json!({"image": "x"})));
        assert!(!arm.apple.as_ref().unwrap().rosetta);
        assert!(!boot_cfg(&arm).rosetta);
        assert!(
            validate(&sandbox(
                serde_json::json!({"oci": {"image": "x", "platform": "linux/s390x"}})
            ))
            .is_err()
        );
    }

    #[test]
    fn private_networks_and_hosts_reach_the_vm_request() {
        let boot = OciBoot {
            kernel: "/k".into(),
            initrd: "/i".into(),
            cmdline: "console=hvc0".into(),
        };
        let process = init::ProcessSpec {
            argv: vec!["/bin/sh".into()],
            env: vec![],
            cwd: "/".into(),
            user: "0:0".into(),
        };
        let s = spec(serde_json::json!({
            "image": "alpine",
            "networks": [{"name": "stack-shop", "address": "10.89.4.10/24"}],
            "hosts": [{"ip": "10.89.4.11", "names": ["db"]}],
        }));
        let c = build_create(
            "web",
            Path::new("/r"),
            &boot,
            process,
            &s,
            (1, 512),
            true,
            &[],
            vec![],
            (vec![], vec![]),
        )
        .unwrap();
        let apple = c.apple.as_ref().unwrap();
        assert_eq!(apple.networks[0].name, "stack-shop");
        assert_eq!(apple.networks[0].address.as_deref(), Some("10.89.4.10/24"));
        let init::InitConfig::Boot(b) =
            serde_json::from_value(apple.init_config.clone().unwrap()).unwrap()
        else {
            panic!("not a boot config")
        };
        assert_eq!(b.hosts[0].names, ["db"]);
        fluxvm_apple::validate_request(&c).unwrap();

        let relay = sandbox(serde_json::json!({
            "oci": {"image": "alpine", "networks": [{"name": "n"}]},
            "allow_hosts": ["pypi.org"],
        }));
        assert!(validate(&relay).is_err());
        let offline = sandbox(serde_json::json!({
            "oci": {"image": "alpine", "networks": [{"name": "n"}]},
            "offline": true,
        }));
        assert!(
            validate(&offline).is_ok(),
            "an offline sandbox may still join a private network"
        );
        let bad_host = sandbox(serde_json::json!({
            "oci": {"image": "alpine", "hosts": [{"ip": "10.89.0.2", "names": ["a b"]}]},
        }));
        assert!(validate(&bad_host).is_err());
    }

    #[test]
    fn ports_parse_like_docker() {
        assert_eq!(parse_port("8080:80").unwrap(), (8080, 80));
        assert_eq!(parse_port(" 8080:80/tcp ").unwrap(), (8080, 80));
        assert_eq!(parse_port("5000").unwrap(), (5000, 5000));
        for bad in [
            "80:80",
            "8080:80/udp",
            "x:80",
            "8080:0",
            "",
            "70000:1",
            "8080:80/sctp",
        ] {
            assert!(parse_port(bad).is_err(), "{bad}");
        }
        // The full parser knows udp; the TCP-only wrapper above refuses it.
        assert_eq!(
            parse_port_spec("5353:53/UDP").unwrap(),
            PortSpec {
                host_ip: None,
                host: 5353,
                guest: 53,
                udp: true
            }
        );
        assert!(!parse_port_spec("5353:53").unwrap().udp);
    }

    #[test]
    fn ports_need_a_network_card_and_unique_host_ports() {
        let ok = sandbox(serde_json::json!({"oci": {"image": "nginx", "ports": ["8080:80"]}}));
        assert!(validate(&ok).is_ok());
        for bad in [
            serde_json::json!({"oci": {"image": "nginx", "ports": ["8080:80"]}, "offline": true}),
            serde_json::json!({"oci": {"image": "nginx", "ports": ["8080:80"]}, "allow_hosts": ["a.com"]}),
            serde_json::json!({"oci": {"image": "nginx", "ports": ["8080:80", "8080:81"]}}),
            serde_json::json!({"oci": {"image": "nginx", "expose": [80]}}),
            serde_json::json!({"oci": {"image": "nginx", "expose": [5432, 5432]}}),
            serde_json::json!({"oci": {"image": "nginx", "expose": [5432]}, "offline": true}),
            serde_json::json!({"oci": {"image": "nginx", "gateway_hosts": ["db"]}, "allow_hosts": ["a.com"]}),
            serde_json::json!({"oci": {"image": "nginx", "gateway_hosts": ["bad host"]}}),
            serde_json::json!({"oci": {"image": "nginx", "healthcheck": {"command": []}}}),
            serde_json::json!({"oci": {"image": "nginx", "secret_env": {"BAD-NAME": "x"}}}),
            serde_json::json!({"oci": {"image": "nginx", "secret_env": {"A": "x\u{0}y"}}}),
        ] {
            assert!(validate(&sandbox(bad.clone())).is_err(), "{bad}");
        }
        let both = spec(
            serde_json::json!({"image": "nginx", "ports": ["8080:80"], "expose": [5432], "gateway_hosts": ["db"]}),
        );
        let f = forwards(&both, &[]).unwrap();
        assert_eq!(f.len(), 2);
        assert!(!f[0].guests && f[0].host_port == 8080 && f[0].guest_port == 80);
        assert!(f[1].guests && f[1].host_port == 5432 && f[1].guest_port == 5432);
        assert!(forwards(&both, &[(8080, false, false)]).is_err());
        assert!(forwards(&both, &[(5432, true, false)]).is_err());
        assert!(forwards(&both, &[(8080, true, false), (5432, false, false)]).is_ok());
        // The same host port may be held once per protocol.
        assert!(forwards(&both, &[(8080, false, true)]).is_ok());
    }

    #[test]
    fn udp_ports_validate_and_are_unique_per_protocol() {
        let ok = sandbox(
            serde_json::json!({"oci": {"image": "coredns", "ports": ["5353:53/udp", "5353:53/tcp"]}}),
        );
        assert!(
            validate(&ok).is_ok(),
            "the same number may be published once per protocol"
        );
        for bad in [
            serde_json::json!({"oci": {"image": "x", "ports": ["5353:53/udp", "5353:54/udp"]}}),
            serde_json::json!({"oci": {"image": "x", "ports": ["5353:53/udp"], "expose": [5432]}}),
            serde_json::json!({"oci": {"image": "x", "ports": ["5353:53/udp"], "gateway_hosts": ["db"]}}),
            serde_json::json!({"oci": {"image": "x", "ports": ["5353:53/udp"]}, "offline": true}),
            serde_json::json!({"oci": {"image": "x", "ports": ["5353:53/sctp"]}}),
        ] {
            assert!(validate(&sandbox(bad.clone())).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_udp_port_gives_the_sandbox_the_userspace_gateway() {
        let (rootfs, boot, process) = (PathBuf::from("/r"), test_boot(), test_process());
        let s = spec(serde_json::json!({"image": "coredns", "ports": ["8080:80", "5353:53/udp"]}));
        let f = forwards(&s, &[]).unwrap();
        let c = build_create(
            "n",
            &rootfs,
            &boot,
            process,
            &s,
            (1, 512),
            false,
            &[],
            f,
            (vec![], vec![]),
        )
        .unwrap();
        let u = c
            .apple
            .as_ref()
            .unwrap()
            .usernet
            .as_ref()
            .expect("udp => apple.usernet");
        let protos: Vec<_> = u
            .port_forwards
            .iter()
            .map(|f| (f.host_port, f.protocol.as_str()))
            .collect();
        assert_eq!(protos, [(8080, "tcp"), (5353, "udp")]);
        // The gateway owns the forwards: none are left on the plain NAT (the two are mutually exclusive).
        assert!(matches!(&c.network, NetworkSpec::User { forwards } if forwards.is_empty()));
        fluxvm_apple::validate_request(&c).unwrap();

        // TCP only keeps the plain NAT relay and no gateway.
        let t = spec(serde_json::json!({"image": "nginx", "ports": ["8080:80"]}));
        let f = forwards(&t, &[]).unwrap();
        let c = build_create(
            "n",
            &rootfs,
            &boot,
            test_process(),
            &t,
            (1, 512),
            false,
            &[],
            f,
            (vec![], vec![]),
        )
        .unwrap();
        assert!(c.apple.as_ref().unwrap().usernet.is_none());
        assert!(matches!(&c.network, NetworkSpec::User { forwards } if forwards.len() == 1));
    }

    #[test]
    fn volumes_become_tagged_shares_mounted_by_init() {
        let dir = tempfile::tempdir().unwrap();
        let vols: Vec<SandboxVolume> = serde_json::from_value(serde_json::json!([
            {"name": "data", "guest_path": "/data"},
            {"name": "cfg", "guest_path": "/srv/cfg", "read_only": true},
        ]))
        .unwrap();
        let hosts = vec![dir.path().to_path_buf(), dir.path().to_path_buf()];
        let (shares, mounts) = volume_shares(&vols, &hosts);
        assert_eq!(shares[1].tag, "fluxvm-vol1");
        assert!(shares[1].read_only && !shares[0].read_only);
        assert_eq!(mounts[1].target, "/srv/cfg");
        assert!(mounts.iter().all(|m| m.validate().is_ok()));

        let boot = OciBoot {
            kernel: "/b/k".into(),
            initrd: "/b/i".into(),
            cmdline: "console=hvc0".into(),
        };
        let process = init::ProcessSpec {
            argv: vec!["nginx".into()],
            env: vec![],
            cwd: "/".into(),
            user: "0:0".into(),
        };
        let s = spec(serde_json::json!({
            "image": "nginx", "ports": ["8080:80"], "restart": "on-failure", "max_restarts": 5,
            "healthcheck": {"command": ["wget", "-q", "-O", "/dev/null", "http://127.0.0.1"], "interval_seconds": 10},
            "secret_env": {"API_KEY": "hunter2"},
        }));
        assert!(!serde_json::to_string(&s).unwrap().contains("hunter2"));
        let c = build_create(
            "web",
            Path::new("/r"),
            &boot,
            process,
            &s,
            (1, 512),
            false,
            &[],
            forwards(&s, &[]).unwrap(),
            (shares, mounts),
        )
        .unwrap();
        let NetworkSpec::User { forwards } = &c.network else {
            panic!("no network card")
        };
        assert_eq!((forwards[0].host_port, forwards[0].guest_port), (8080, 80));
        let apple = c.apple.as_ref().unwrap();
        assert_eq!(apple.tagged_shares.len(), 2);
        let init::InitConfig::Boot(b) =
            serde_json::from_value(apple.init_config.clone().unwrap()).unwrap()
        else {
            panic!("not a boot config")
        };
        assert_eq!(b.restart, RestartPolicy::OnFailure);
        assert_eq!(b.max_restarts, Some(5));
        assert_eq!(b.healthcheck.unwrap().interval_seconds, 10);
        assert_eq!(b.mounts.len(), 2);
        assert_eq!(apple.secret_env["API_KEY"].expose(), "hunter2");
        assert!(!serde_json::to_string(&c).unwrap().contains("hunter2"));
        fluxvm_apple::validate_request(&c).unwrap();
    }
}
