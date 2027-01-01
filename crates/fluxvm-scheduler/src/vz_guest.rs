// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Sandbox exec and file access for `vz` guests. A guest with the agent enabled (the `agent-micro` image, or a spec that asks
//! for it) is reached over vsock through the runner's `CONNECT` proxy first; when the agent does not answer, and always for
//! other guests, over SSH (see `fluxvm_apple::ssh`). Container (OCI) sandboxes run no sshd: they are reached only through
//! the agent.
//!
//! The daemon's SSH key opens every guest, and the Mac's NAT can give two guests one address. SSH therefore goes through the
//! VM's own runner (vsock port 22, systemd 256 and later) whenever the guest answers there; over the network it accepts only
//! the host key the daemon chose for that VM.
//!
//! macOS guests have no FluxVM agent by default and no vsock device. With `apple.macos_vsock` (EXPERIMENTAL, unverified on
//! hardware) the runner adds a virtio-socket device and a LaunchDaemon agent (`crates/fluxvm-guest-agent/macos`) may
//! answer on it; such a guest is probed with a short ping before each agent call, and SSH stays the fallback.

use crate::VmManager;
use anyhow::{Context, Result, bail};
use base64::Engine;
use fluxvm_apple::ssh::{self, GuestSsh, HostCheck};
use fluxvm_core::model::{AgentSpec, CreateVmRequest, VmRecord, VmStatus};
use fluxvm_guest_protocol::{AgentRequest, AgentResponse, ExecPolicy, ExecProcess};
use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Login user for sandbox VMs created without a `cloud_init.user` of their own.
pub const DEFAULT_SANDBOX_USER: &str = "sandbox";

/// What `exec` says when a VM without the guest agent also refuses the shared exec key: the SSH fallback only works for
/// guests that authorise that key (sandboxes do; a VM from `fluxctl run` authorises the user's own key instead).
const NO_AGENT_EXEC_HINT: &str = "exec needs the guest agent, and this VM does not run one (agent.enabled is off), so \
exec fell back to SSH and the guest refused the shared key. Enable it with agent.enabled in the VM spec (or create the VM \
with the agent-micro image), or use `fluxctl ssh` for a shell in this VM";

/// Whether an SSH fallback failed only because the guest did not accept the key, on a VM that has no agent.
fn ssh_key_refused(vm: &VmRecord, exit_code: i32, stderr: &str) -> bool {
    key_refused(
        vm.request.agent.as_ref().is_some_and(|a| a.enabled),
        exit_code,
        stderr,
    )
}

fn key_refused(has_agent: bool, exit_code: i32, stderr: &str) -> bool {
    !has_agent && exit_code == 255 && stderr.contains("Permission denied (publickey")
}

/// The image that ships the guest agent (see `docs/agent-micro.md`).
pub const AGENT_MICRO_IMAGE: &str = "agent-micro";

/// A macOS guest's agent is probed with a ping this long before a real request, so a guest that has the vsock device but no
/// listening agent falls back to SSH quickly instead of after the full request timeout.
const MACOS_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// How long a request waits on the agent beyond its own timeout before falling back.
const AGENT_GRACE: Duration = Duration::from_secs(5);

/// Running guests (VM id and runner pid) whose sshd has answered on vsock, so it is not asked again for every command.
static VSOCK_SSH: Mutex<Option<HashSet<(uuid::Uuid, u32)>>> = Mutex::new(None);

static AGENT_CALLS: AtomicU64 = AtomicU64::new(0);
static SSH_FALLBACKS: AtomicU64 = AtomicU64::new(0);

/// vz sandbox requests answered by the guest agent, and those that fell back to SSH because it did not answer.
pub fn agent_counters() -> (u64, u64) {
    (
        AGENT_CALLS.load(Ordering::Relaxed),
        SSH_FALLBACKS.load(Ordering::Relaxed),
    )
}

/// The agent a vz sandbox gets: the caller's, when the spec enabled one; the default one on `agent-micro`; otherwise none.
pub(crate) fn vz_sandbox_agent(create: &CreateVmRequest) -> Option<AgentSpec> {
    match &create.agent {
        Some(a) if a.enabled => Some(a.clone()),
        _ if create.image.as_os_str() == AGENT_MICRO_IMAGE => Some(AgentSpec {
            enabled: true,
            ..AgentSpec::default()
        }),
        // A macOS guest that opted in to vsock tries the agent first (SSH remains the fallback).
        _ if macos_vsock_requested(create) => Some(AgentSpec {
            enabled: true,
            ..AgentSpec::default()
        }),
        _ => None,
    }
}

/// The request opted a macOS guest in to the experimental vsock device (`apple.macos_vsock`).
fn macos_vsock_requested(create: &CreateVmRequest) -> bool {
    create
        .apple
        .as_ref()
        .is_some_and(|a| a.guest_os == fluxvm_core::model::AppleGuest::Macos && a.macos_vsock)
}

fn is_macos_guest(create: &CreateVmRequest) -> bool {
    create
        .apple
        .as_ref()
        .is_some_and(|a| a.guest_os == fluxvm_core::model::AppleGuest::Macos)
}

/// Whether `create` must authorise the daemon's SSH key in this guest. Without a working guest agent `exec`, files and a
/// fork's identity reset log in over SSH with that key, on every `vz` network. `agent.enabled` does not count: the image
/// may not contain the agent. Cloud-init needs a named user, because that is the account the daemon logs in to.
pub(crate) fn needs_daemon_ssh_key(create: &CreateVmRequest) -> bool {
    create.backend == fluxvm_core::model::BackendKind::Vz
        && !is_macos_guest(create)
        && create.cloud_init.as_ref().is_some_and(|c| c.user.is_some())
}

/// Whether `poweroff` and `reboot` go over SSH: a `vz` Linux guest without the agent. A container sandbox runs no sshd.
pub(crate) fn power_over_ssh(vm: &VmRecord) -> bool {
    vm.backend == fluxvm_core::model::BackendKind::Vz
        && !crate::oci_sandbox::is_oci(vm)
        && !is_macos_guest(&vm.request)
        && agent_path(&vm.request) == AgentPath::Skip
}

/// The guest script for `verb` (`poweroff` or `reboot`). `--no-block` lets ssh return before sshd is stopped, and a login
/// without root or password-less sudo fails instead of looking like success.
fn power_script(verb: &str) -> String {
    format!(
        "S=; [ \"$(id -u)\" = 0 ] || S='sudo -n'; if command -v systemctl >/dev/null 2>&1; then $S systemctl --no-block \
         {verb}; else $S {verb}; fi"
    )
}

/// How a request to `create`'s guest should try the agent.
#[derive(Debug, PartialEq, Eq)]
enum AgentPath {
    /// Straight to SSH: no agent, or a macOS guest without a vsock device (nothing could answer).
    Skip,
    /// Call the agent, then fall back to SSH on a transport failure.
    Try,
    /// A macOS guest on the experimental vsock device: ping with a short timeout first, then SSH if it does not answer.
    ProbeFirst,
}

fn agent_path(create: &CreateVmRequest) -> AgentPath {
    if !create.agent.as_ref().is_some_and(|a| a.enabled) {
        return AgentPath::Skip;
    }
    if is_macos_guest(create) {
        return if macos_vsock_requested(create) {
            AgentPath::ProbeFirst
        } else {
            AgentPath::Skip
        };
    }
    AgentPath::Try
}

/// Any answer from the agent, including an error it reports (a missing file), is final; only a transport failure (no
/// listener, refused, timed out) falls back.
fn agent_answered(r: &Result<AgentResponse>) -> bool {
    r.is_ok()
}

impl VmManager {
    /// The daemon's SSH key, created on first use; its public half is authorised in sandbox VMs by cloud-init.
    pub(crate) fn sandbox_ssh_key(&self) -> Result<(String, std::path::PathBuf)> {
        ssh::ensure_key(&self.cfg.state_dir)
    }

    /// Whether `vm`'s sshd can be reached through its runner. Only runners that survive a client hanging up are used.
    async fn vz_vsock_ssh(&self, vm: &VmRecord) -> bool {
        let (Some(pid), Some(sock), Some(control)) =
            (vm.pid, vm.vsock_socket.clone(), vm.control_socket.as_ref())
        else {
            return false;
        };
        if VSOCK_SSH
            .lock()
            .ok()
            .is_some_and(|s| s.as_ref().is_some_and(|s| s.contains(&(vm.id, pid))))
        {
            return true;
        }
        let safe = fluxvm_apple::control_call(control, "status")
            .await
            .is_ok_and(|r| r.0["sigpipe_safe"] == true);
        let answers = safe
            && tokio::task::spawn_blocking(move || ssh::vsock_ssh_answers(&sock))
                .await
                .unwrap_or(false);
        if answers && let Ok(mut seen) = VSOCK_SSH.lock() {
            seen.get_or_insert_default().insert((vm.id, pid));
        }
        answers
    }

    /// Refuses a network connection that the guest's host key (or the lack of one) cannot make safe.
    async fn check_vz_address(&self, vm: &VmRecord, ip: &str, host: &HostCheck) -> Result<()> {
        let others: Vec<VmRecord> = self
            .list()
            .await
            .into_iter()
            .filter(|o| {
                o.id != vm.id
                    && o.backend == fluxvm_core::model::BackendKind::Vz
                    && matches!(o.status, VmStatus::Running | VmStatus::Paused)
                    && !uses_usernet(o)
                    && o.guest_ip.as_deref() == Some(ip)
            })
            .collect();
        let shared_with = match host {
            HostCheck::Channel => None,
            // Only a machine with the same key could pass for this one: a fork that kept its parent's identity.
            HostCheck::Pinned(_) => {
                let mine = ssh::host_public_key(&vm.workspace);
                others
                    .iter()
                    .find(|o| ssh::host_public_key(&o.workspace) == mine)
            }
            HostCheck::FirstUse(_) => others.first(),
        };
        if let Some(other) = shared_with {
            bail!(
                "nothing was run: VM {} also reports the address {ip} and cannot be told apart from this one over the \
                 network. Stop one of them and start it again",
                other.id
            );
        }
        if matches!(host, HostCheck::FirstUse(_))
            && fluxvm_apple::lease::leased_to_another(&vm.workspace, ip)
        {
            bail!(
                "nothing was run: the Mac's DHCP server has since given {ip} to another machine, and this VM has no host \
                 key to identify it by. Stop it and start it again"
            );
        }
        Ok(())
    }

    pub(crate) async fn vz_guest(&self, vm: &VmRecord) -> Result<GuestSsh> {
        // A macOS guest has no cloud-init; the account it was provisioned with (`apple.provision_username`) is the
        // one to reach. The default `sandbox` is a system account there and refuses logins.
        let user = vm
            .request
            .cloud_init
            .as_ref()
            .and_then(|c| c.user.clone())
            .or_else(|| {
                is_macos_guest(&vm.request)
                    .then(|| {
                        vm.request
                            .apple
                            .as_ref()
                            .and_then(|a| a.provision_username.clone())
                    })
                    .flatten()
            })
            .unwrap_or_else(|| DEFAULT_SANDBOX_USER.into());
        // The address a stopped guest last reported may be another machine's by now.
        if matches!(vm.status, VmStatus::Stopped | VmStatus::Failed) {
            bail!("VM {} is not running", vm.id);
        }
        let (_, key) = self.sandbox_ssh_key()?;
        // A guest with no network card is reached through the runner's vsock proxy; the others by address.
        if matches!(vm.request.network, fluxvm_core::model::NetworkSpec::None) {
            let sock = vm
                .vsock_socket
                .clone()
                .context("the VM has no vsock socket recorded")?;
            return Ok(over_vsock(user, key, sock));
        }
        if !is_macos_guest(&vm.request) && self.vz_vsock_ssh(vm).await {
            let sock = vm.vsock_socket.clone().context("no vsock socket")?;
            return Ok(over_vsock(user, key, sock));
        }
        if uses_usernet(vm) {
            bail!(
                "this VM uses user-mode networking (apple.usernet), so the Mac cannot reach its address, and its sshd does \
                 not answer on vsock (yet, or its systemd is older than 256). Enable the guest agent, or publish port 22 with \
                 apple.usernet.port_forwards and use ssh"
            );
        }
        let ip = vm
            .guest_ip
            .clone()
            .context("the VM has not reported an address yet")?;
        let host = ssh::network_host_check(&vm.workspace)?;
        self.check_vz_address(vm, &ip, &host).await?;
        Ok(GuestSsh {
            ip,
            user,
            key,
            vsock: None,
            host,
        })
    }

    /// Asks the agent of a container sandbox, which has no SSH to fall back to.
    pub(crate) async fn oci_agent(
        &self,
        vm: &VmRecord,
        request: AgentRequest,
        timeout: Duration,
    ) -> Result<AgentResponse> {
        let r = fluxvm_vsock_client::call(vm, request, timeout + AGENT_GRACE)
            .await
            .context("the container sandbox's guest agent did not answer (container sandboxes have no SSH fallback)")?;
        AGENT_CALLS.fetch_add(1, Ordering::Relaxed);
        Ok(r)
    }

    /// Asks the guest agent; `None` means "use SSH".
    pub(crate) async fn vz_agent(
        &self,
        vm: &VmRecord,
        request: AgentRequest,
        timeout: Duration,
    ) -> Option<AgentResponse> {
        match agent_path(&vm.request) {
            AgentPath::Skip => return None,
            AgentPath::Try => {}
            AgentPath::ProbeFirst => {
                let probe =
                    fluxvm_vsock_client::call(vm, AgentRequest::Ping, MACOS_PROBE_TIMEOUT).await;
                if !matches!(probe, Ok(AgentResponse::Pong)) {
                    SSH_FALLBACKS.fetch_add(1, Ordering::Relaxed);
                    tracing::debug!(vm = %vm.id, "macOS guest agent did not answer the vsock probe; using SSH");
                    return None;
                }
            }
        }
        let r = fluxvm_vsock_client::call(vm, request, timeout + AGENT_GRACE).await;
        if agent_answered(&r) {
            AGENT_CALLS.fetch_add(1, Ordering::Relaxed);
            return r.ok();
        }
        SSH_FALLBACKS.fetch_add(1, Ordering::Relaxed);
        if let Err(e) = r {
            tracing::debug!(vm = %vm.id, error = %format!("{e:#}"), "guest agent did not answer; using SSH");
        }
        None
    }

    pub(crate) async fn vz_exec(
        &self,
        vm: &VmRecord,
        command: String,
        timeout_seconds: Option<u64>,
        policy: Option<ExecPolicy>,
        process: Option<ExecProcess>,
    ) -> Result<AgentResponse> {
        let secs = timeout_seconds.unwrap_or(fluxvm_guest_protocol::DEFAULT_EXEC_TIMEOUT_SECS);
        let needs_agent = policy.is_some() || process.is_some();
        let (command, process) = inject_host_gpu_env(vm, command, process);
        let request = AgentRequest::Exec {
            command: command.clone(),
            timeout_seconds: Some(secs),
            policy,
            process,
        };
        if crate::oci_sandbox::is_oci(vm) {
            return self.oci_agent(vm, request, Duration::from_secs(secs)).await;
        }
        if let Some(r) = self.vz_agent(vm, request, Duration::from_secs(secs)).await {
            return Ok(r);
        }
        if needs_agent {
            bail!(
                "a per-exec policy or argv exec needs the vsock guest agent, which this guest does not run"
            );
        }
        let out = ssh::exec(
            &self.vz_guest(vm).await?,
            &command,
            Duration::from_secs(secs),
        )
        .await?;
        if ssh_key_refused(vm, out.exit_code, &out.stderr) {
            bail!("{}", NO_AGENT_EXEC_HINT);
        }
        Ok(AgentResponse::Exec {
            exit_code: out.exit_code,
            stdout: out.stdout,
            stderr: out.stderr,
            enforcement: None,
        })
    }

    pub(crate) async fn vz_ssh_power(&self, vm: &VmRecord, verb: &str) -> Result<()> {
        let out = ssh::exec(
            &self.vz_guest(vm).await?,
            &power_script(verb),
            Duration::from_secs(30),
        )
        .await?;
        if ssh_key_refused(vm, out.exit_code, &out.stderr) {
            bail!(
                "{verb} needs the guest agent, or SSH with the daemon's key, and this VM has neither: use `fluxctl ssh` \
                 and run `sudo {verb}`, or `fluxctl stop`"
            );
        }
        if out.exit_code != 0 {
            bail!(
                "{verb} over SSH failed with exit status {}: {}",
                out.exit_code,
                out.stderr.trim()
            );
        }
        Ok(())
    }

    /// How to reach a vz Linux guest with plain `ssh`: the user, `vsock` with the runner's proxy socket (or the address and
    /// how to check who answers there) and the shared sandbox key on this host.
    pub async fn ssh_target(&self, vm: &VmRecord) -> Result<GuestSsh> {
        if vm.backend != fluxvm_core::model::BackendKind::Vz || crate::oci_sandbox::is_oci(vm) {
            bail!("only a vz Linux sandbox is reached over SSH");
        }
        self.vz_guest(vm).await
    }

    /// Starts an interactive shell (or `script`) in a vz Linux guest on a pseudo-terminal over SSH. The child's stdin
    /// and stdout are the terminal. Container (OCI) sandboxes run no sshd and cannot.
    pub async fn pty_spawn(&self, vm: &VmRecord, script: &str) -> Result<tokio::process::Child> {
        if vm.backend != fluxvm_core::model::BackendKind::Vz || crate::oci_sandbox::is_oci(vm) {
            bail!("an interactive terminal needs a vz Linux sandbox reached over SSH");
        }
        let g = self.vz_guest(vm).await?;
        ssh::pty_spawn(&g, script)
    }

    pub(crate) async fn vz_get_file(&self, vm: &VmRecord, path: String) -> Result<AgentResponse> {
        let request = AgentRequest::GetFile { path: path.clone() };
        if crate::oci_sandbox::is_oci(vm) {
            return self
                .oci_agent(vm, request, fluxvm_vsock_client::DEFAULT_CALL_TIMEOUT)
                .await;
        }
        if let Some(r) = self
            .vz_agent(vm, request, fluxvm_vsock_client::DEFAULT_CALL_TIMEOUT)
            .await
        {
            return Ok(r);
        }
        let (data, mode) = ssh::read_file(&self.vz_guest(vm).await?, &path).await?;
        Ok(AgentResponse::FileContent {
            content_base64: base64::engine::general_purpose::STANDARD.encode(data),
            mode,
        })
    }

    pub(crate) async fn vz_put_file(
        &self,
        vm: &VmRecord,
        path: String,
        content_base64: String,
        mode: Option<u32>,
    ) -> Result<AgentResponse> {
        let data = base64::engine::general_purpose::STANDARD
            .decode(content_base64.as_bytes())
            .context("content_base64 is not valid base64")?;
        let request = AgentRequest::PutFile {
            path: path.clone(),
            content_base64,
            mode,
        };
        if crate::oci_sandbox::is_oci(vm) {
            return self
                .oci_agent(vm, request, fluxvm_vsock_client::DEFAULT_CALL_TIMEOUT)
                .await;
        }
        if let Some(r) = self
            .vz_agent(vm, request, fluxvm_vsock_client::DEFAULT_CALL_TIMEOUT)
            .await
        {
            return Ok(r);
        }
        ssh::write_file(
            &self.vz_guest(vm).await?,
            &path,
            &data,
            mode.unwrap_or(0o644),
        )
        .await?;
        Ok(AgentResponse::FileWritten)
    }
}

fn over_vsock(user: String, key: std::path::PathBuf, sock: std::path::PathBuf) -> GuestSsh {
    GuestSsh {
        ip: "vsock".into(),
        user,
        key,
        vsock: Some(sock),
        host: HostCheck::Channel,
    }
}

/// A guest behind its own userspace NAT: its address exists only inside that NAT, and every such guest has the same one.
fn uses_usernet(vm: &VmRecord) -> bool {
    vm.request
        .apple
        .as_ref()
        .is_some_and(|a| a.usernet.is_some())
}

/// When `apple.host_gpu` is set, ensure guest execs see the host inference URL without requiring a login shell.
fn inject_host_gpu_env(
    vm: &VmRecord,
    command: String,
    process: Option<ExecProcess>,
) -> (String, Option<ExecProcess>) {
    if !vm.request.apple.as_ref().is_some_and(|a| a.host_gpu) {
        return (command, process);
    }
    let port = fluxvm_apple::HOST_INFER_PORT;
    let base = format!("http://127.0.0.1:{port}/v1");
    let openai = format!("OPENAI_BASE_URL={base}");
    let flux = format!("FLUXVM_INFER_URL={base}");
    if let Some(mut p) = process {
        if !p.env.iter().any(|e| e.starts_with("OPENAI_BASE_URL=")) {
            p.env.push(openai);
        }
        if !p.env.iter().any(|e| e.starts_with("FLUXVM_INFER_URL=")) {
            p.env.push(flux);
        }
        (command, Some(p))
    } else {
        (format!("export {openai} {flux}; {command}"), None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_commands_need_root_or_passwordless_sudo_and_do_not_wait() {
        let script = power_script("reboot");
        assert!(script.contains("sudo -n"), "{script}");
        assert!(
            script.contains("$S systemctl --no-block reboot"),
            "{script}"
        );
    }

    #[test]
    fn the_daemon_key_goes_to_linux_guests_with_a_named_user() {
        let request = |v: serde_json::Value| -> CreateVmRequest {
            let mut base = serde_json::json!({
                "name": "a", "image": "debian-13", "backend": "vz",
                "apple": {"usernet": {}}, "cloud_init": {"user": "dev"},
            });
            for (k, val) in v.as_object().unwrap() {
                base[k] = val.clone();
            }
            serde_json::from_value(base).unwrap()
        };
        assert!(needs_daemon_ssh_key(&request(serde_json::json!({}))));
        // A NAT guest, with or without an `apple` block, needs it as much as a usernet one.
        assert!(needs_daemon_ssh_key(&request(
            serde_json::json!({"apple": {}})
        )));
        assert!(needs_daemon_ssh_key(&request(
            serde_json::json!({"apple": null})
        )));
        // An enabled agent may still be missing from the image.
        assert!(needs_daemon_ssh_key(&request(
            serde_json::json!({"agent": {"enabled": true}})
        )));
        for other in [
            serde_json::json!({"backend": "qemu"}),
            serde_json::json!({"apple": {"usernet": {}, "guest_os": "macos"}}),
            serde_json::json!({"cloud_init": null}),
            serde_json::json!({"cloud_init": {}}),
        ] {
            assert!(!needs_daemon_ssh_key(&request(other.clone())), "{other}");
        }
    }

    fn create(image: &str, agent: Option<AgentSpec>) -> CreateVmRequest {
        let mut r: CreateVmRequest = serde_json::from_value(serde_json::json!({
            "name": "s", "backend": "vz", "image": image, "vcpus": 1, "memory_mib": 512,
        }))
        .unwrap();
        r.agent = agent;
        r
    }

    #[test]
    fn agent_micro_and_explicit_specs_get_the_agent() {
        assert!(vz_sandbox_agent(&create("debian-13", None)).is_none());
        let a = vz_sandbox_agent(&create(AGENT_MICRO_IMAGE, None)).unwrap();
        assert!(a.enabled && a.port == fluxvm_guest_protocol::DEFAULT_PORT && a.token.is_none());
        let own = AgentSpec {
            enabled: true,
            port: 2000,
            token: None,
        };
        assert_eq!(
            vz_sandbox_agent(&create("/my.raw", Some(own)))
                .unwrap()
                .port,
            2000
        );
        let off = AgentSpec {
            enabled: false,
            ..AgentSpec::default()
        };
        assert!(vz_sandbox_agent(&create("/my.raw", Some(off))).is_none());
    }

    fn macos(vsock: bool, agent: Option<AgentSpec>) -> CreateVmRequest {
        let mut r = create("/mac.raw", agent);
        r.apple = Some(
            serde_json::from_value(serde_json::json!({"guest_os": "macos", "macos_vsock": vsock}))
                .unwrap(),
        );
        r
    }

    #[test]
    fn macos_guests_try_the_agent_only_when_they_opted_in_to_vsock() {
        // No flag: no vsock device exists, so nothing is attempted and SSH is used directly.
        assert!(vz_sandbox_agent(&macos(false, None)).is_none());
        let mut c = macos(
            false,
            Some(AgentSpec {
                enabled: true,
                ..AgentSpec::default()
            }),
        );
        assert_eq!(agent_path(&c), AgentPath::Skip);
        // Flag: an agent is enabled by default and probed before use.
        c = macos(true, None);
        c.agent = vz_sandbox_agent(&c);
        assert!(c.agent.is_some());
        assert_eq!(agent_path(&c), AgentPath::ProbeFirst);
        // An explicitly disabled agent stays off even with the flag.
        let off = AgentSpec {
            enabled: false,
            ..AgentSpec::default()
        };
        assert_eq!(agent_path(&macos(true, Some(off))), AgentPath::Skip);
    }

    fn manager() -> (std::sync::Arc<VmManager>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("fluxvm-vz-guest-{}", uuid::Uuid::new_v4()));
        let cfg = fluxvm_core::config::Config {
            state_dir: dir.join("state"),
            run_dir: dir.join("run"),
            ..Default::default()
        };
        (VmManager::new(cfg).unwrap(), dir)
    }

    /// A running vz VM that reports `ip`, with the host public key `key` when given.
    async fn guest(
        m: &VmManager,
        dir: &std::path::Path,
        ip: &str,
        key: Option<&str>,
        apple: serde_json::Value,
    ) -> VmRecord {
        let id = uuid::Uuid::new_v4();
        let workspace = dir.join(id.to_string());
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(fluxvm_apple::ip_file(&workspace), ip).unwrap();
        if let Some(k) = key {
            std::fs::write(
                workspace.join(fluxvm_core::model::SSH_HOST_PUBLIC_KEY_FILE),
                format!("ssh-ed25519 {k}\n"),
            )
            .unwrap();
        }
        let record: VmRecord = serde_json::from_value(serde_json::json!({
            "id": id, "name": "g", "backend": "vz", "status": "running", "pid": null,
            "created_at": "2026-01-01T00:00:00Z", "expires_at": null,
            "workspace": workspace, "disk": workspace.join("root.raw"), "seed_disk": null,
            "tap_name": null, "control_socket": null, "log_path": workspace.join("console.log"),
            "error": null,
            "request": {"name": "g", "image": "/i", "vcpus": 1, "memory_mib": 512, "backend": "vz",
                        "network": {"mode": "user"}, "apple": apple},
        }))
        .unwrap();
        m.store
            .insert_with_cid(record, false, crate::FIRST_GUEST_CID)
            .await
            .unwrap();
        m.get(id).await.unwrap()
    }

    #[tokio::test]
    async fn two_guests_on_one_address_are_reached_only_if_their_host_keys_differ() {
        let (m, dir) = manager();
        let plain = serde_json::json!({});
        let ip = "198.51.100.7";
        let first = guest(&m, &dir, ip, Some("AAAAone"), plain.clone()).await;
        assert!(matches!(
            m.vz_guest(&first).await.unwrap().host,
            HostCheck::Pinned(_)
        ));
        guest(&m, &dir, ip, Some("AAAAtwo"), plain.clone()).await;
        assert!(m.vz_guest(&first).await.is_ok(), "ssh tells them apart");
        // A fork that kept its parent's identity answers with the same key.
        guest(&m, &dir, ip, Some("AAAAone"), plain.clone()).await;
        let e = m.vz_guest(&first).await.unwrap_err();
        assert!(format!("{e:#}").contains("cannot be told apart"), "{e:#}");
        // A guest from before host keys were chosen has nothing to tell it apart by.
        let old = guest(&m, &dir, ip, None, plain).await;
        assert!(m.vz_guest(&old).await.is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_stopped_or_usernet_guest_is_not_dialled_by_address() {
        let (m, dir) = manager();
        let mut vm = guest(
            &m,
            &dir,
            "198.51.100.8",
            Some("AAAA"),
            serde_json::json!({}),
        )
        .await;
        vm.status = VmStatus::Stopped;
        assert!(format!("{:#}", m.vz_guest(&vm).await.unwrap_err()).contains("not running"));
        let usernet = guest(
            &m,
            &dir,
            "10.0.2.15",
            Some("AAAAu"),
            serde_json::json!({"usernet": {}}),
        )
        .await;
        let e = format!("{:#}", m.vz_guest(&usernet).await.unwrap_err());
        assert!(e.contains("user-mode networking"), "{e}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn linux_guests_keep_the_plain_agent_path() {
        let mut c = create("/my.raw", None);
        assert_eq!(agent_path(&c), AgentPath::Skip);
        c.agent = Some(AgentSpec {
            enabled: true,
            ..AgentSpec::default()
        });
        assert_eq!(agent_path(&c), AgentPath::Try);
    }

    #[test]
    fn only_a_transport_failure_falls_back() {
        assert!(agent_answered(&Ok(AgentResponse::Error {
            message: "no such file".into()
        })));
        assert!(!agent_answered(&Err(anyhow::anyhow!("connection refused"))));
    }
}

#[cfg(test)]
mod no_agent_exec_tests {
    use super::key_refused;

    const DENIED: &str = "mini@vsock: Permission denied (publickey).\r\n";

    #[test]
    fn a_refused_key_on_a_guest_without_the_agent_gets_the_hint() {
        assert!(key_refused(false, 255, DENIED));
    }

    #[test]
    fn other_failures_and_agent_guests_pass_through() {
        assert!(!key_refused(true, 255, DENIED));
        assert!(!key_refused(false, 1, DENIED));
        assert!(!key_refused(false, 255, "Connection refused"));
    }
}
