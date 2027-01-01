// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl run`: boot a throwaway VM, SSH into it, and delete it when the session ends.

use anyhow::{Context, Result, bail};
use fluxvm_scheduler::oci_sandbox::SandboxLogs;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use uuid::Uuid;

pub struct RunOptions {
    pub image: Option<String>,
    pub name: Option<String>,
    pub cpus: u8,
    pub memory_mib: u64,
    pub ports: Vec<String>,
    pub volumes: Vec<String>,
    pub user: Option<String>,
    pub keep: bool,
    /// Skip the warm snapshot and always cold-boot a fresh VM.
    pub no_warm: bool,
    pub command: Vec<String>,
}

/// What `run` needs from a daemon, so one flow serves both the local state dir and `--server`.
pub trait VmApi {
    async fn create(&self, spec: Value) -> Result<Uuid>;
    async fn guest_ip(&self, id: Uuid) -> Result<Option<String>>;
    async fn delete(&self, id: Uuid) -> Result<()>;
    /// The VM with this name and its status (`running`, `stopped`, …), if any.
    async fn find(&self, name: &str) -> Result<Option<(Uuid, String)>>;
    async fn snapshot(&self, id: Uuid, tag: &str) -> Result<()>;
    async fn has_snapshot(&self, id: Uuid, tag: &str) -> Result<bool>;
    /// The VM's snapshots as the daemon lists them: `tag`, `created_at`, `size_bytes`, `has_memory`.
    async fn list_snapshots(&self, id: Uuid) -> Result<Vec<Value>>;
    async fn delete_snapshot(&self, id: Uuid, tag: &str) -> Result<()>;
    async fn stop(&self, id: Uuid) -> Result<()>;
    async fn restore(&self, id: Uuid, tag: &str) -> Result<()>;
    async fn start(&self, id: Uuid) -> Result<()>;
    async fn set_labels(
        &self,
        id: Uuid,
        labels: std::collections::BTreeMap<String, String>,
    ) -> Result<()>;
    /// The VMs carrying `fluxvm.stack=<stack>`.
    async fn list_stack(&self, stack: &str) -> Result<Vec<crate::stack::StackVm>>;
    /// `POST /v1/sandboxes` (a container sandbox when the request has `oci`).
    async fn create_sandbox(&self, req: Value) -> Result<Uuid>;
    async fn sandbox_logs(&self, id: Uuid) -> Result<SandboxLogs>;
    /// `GET /v1/vznets` items.
    async fn vznets(&self) -> Result<Value>;
}

/// Console lines `sandbox_logs` returns; stacks only read the markers.
const SANDBOX_LOG_LINES: usize = 50;

/// How to reach a guest over SSH when it has no address of its own: a QEMU user-mode VM (Linux hosts) is only
/// reachable through the loopback SSH forward `fluxctl up` gives it, so its "address" is `127.0.0.1:<port>`.
/// `None` when the VM has no such forward (then its `guest_ip`, if any, is the address).
pub(crate) fn loopback_ssh_endpoint(request: &Value) -> Option<String> {
    request["network"]["forwards"]
        .as_array()?
        .iter()
        .find(|f| {
            f["guest_port"] == 22
                && f["host_addr"]
                    .as_str()
                    .is_some_and(|a| a.parse::<std::net::IpAddr>().is_ok_and(|a| a.is_loopback()))
                && f["protocol"].as_str().unwrap_or("tcp") == "tcp"
        })
        .and_then(|f| f["host_port"].as_u64())
        .map(|p| format!("127.0.0.1:{p}"))
}

/// Refuses `ssh` to a VM that cannot answer: a paused one accepts nothing and the connection hangs, and a stopped one
/// still shows its last address.
pub(crate) fn require_ssh_able(status: &str, id: Uuid) -> Result<()> {
    match status {
        "paused" => {
            bail!("VM {id} is paused, so ssh would hang; resume it first: fluxctl resume {id}")
        }
        "stopped" | "failed" => bail!(
            "VM {id} is {status}; start it first: fluxctl start {id} && fluxctl wait {id} --for ip"
        ),
        "creating" => {
            bail!("VM {id} is still being created; wait for it: fluxctl wait {id} --for ip")
        }
        _ => Ok(()),
    }
}

/// The address `ssh` would use for a VM record as JSON: its guest address, or a loopback forward of port 22.
pub(crate) fn ssh_address(vm: &Value) -> Option<String> {
    vm["guest_ip"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| loopback_ssh_endpoint(&vm["request"]))
}

/// The host name `ssh` is given when it reaches the guest through a `ProxyCommand` instead of the network.
pub(crate) const PROXIED_HOST: &str = "fluxvm-guest";

/// Where `ssh` connects for one VM.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SshRoute {
    pub address: String,
    pub proxy_command: Option<String>,
}

/// `ssh`'s arguments after the destination, with the route's `ProxyCommand` first (OpenSSH reads options there too).
pub(crate) fn proxied_args(route: &SshRoute, args: Vec<String>) -> Vec<String> {
    let proxy = route
        .proxy_command
        .iter()
        .flat_map(|p| ["-o".to_owned(), format!("ProxyCommand={p}")]);
    proxy.chain(args).collect()
}

/// [`ssh_address`], except for a guest on `apple.usernet`: its `guest_ip` exists only inside its own NAT. It is reached
/// through a loopback forward of port 22 when it has one, else over vsock when its sshd listens there (systemd 256+).
/// `Ok(None)`: no address yet.
pub(crate) fn ssh_route(vm: &Value) -> Result<Option<SshRoute>> {
    ssh_route_with(vm, &|sock| fluxvm_apple::ssh::vsock_ssh_answers(sock))
}

fn ssh_route_with(vm: &Value, vsock_answers: &dyn Fn(&Path) -> bool) -> Result<Option<SshRoute>> {
    let direct = |address| SshRoute {
        address,
        proxy_command: None,
    };
    let usernet = &vm["request"]["apple"]["usernet"];
    if !usernet.is_object() {
        return Ok(ssh_address(vm).map(direct));
    }
    let forward = usernet["port_forwards"].as_array().and_then(|f| {
        f.iter()
            .find(|f| {
                f["guest_port"] == 22
                    && f["protocol"].as_str().unwrap_or("tcp") == "tcp"
                    && f["guest_family"].as_str().unwrap_or("v4") == "v4"
                    && f["host_addr"]
                        .as_str()
                        .is_none_or(|a| a == "127.0.0.1" || a == "0.0.0.0")
            })
            .and_then(|f| f["host_port"].as_u64())
            .filter(|p| *p != 0)
    });
    if let Some(port) = forward {
        return Ok(Some(direct(format!("127.0.0.1:{port}"))));
    }
    if let Some(sock) = vm["vsock_socket"].as_str().map(Path::new)
        && vsock_answers(sock)
    {
        let exe = std::env::current_exe().context("finding the fluxctl binary")?;
        return Ok(Some(SshRoute {
            address: PROXIED_HOST.into(),
            proxy_command: Some(fluxvm_apple::ssh::proxy_command(&exe, sock)),
        }));
    }
    bail!(
        "this VM uses user-mode networking (apple.usernet), so this machine cannot reach its address, and its sshd does \
         not answer on vsock (still booting, or its systemd is older than 256). Create it with an \
         apple.usernet.port_forwards entry for guest port 22 (host port 1024 or higher), or use `fluxctl exec`"
    )
}

/// Who `ssh` logs in as when `-l` is not given: the account the VM's cloud-init made (its `user`, or the default account
/// when only SSH keys were given), else root. `vm` is the VM's record.
pub(crate) fn login_user(vm: &Value) -> String {
    serde_json::from_value::<fluxvm_core::model::CloudInitSpec>(vm["request"]["cloud_init"].clone())
        .ok()
        .and_then(|ci| ci.login_user().map(str::to_owned))
        .unwrap_or_else(|| "root".into())
}

/// Splits an address that may carry a port (`127.0.0.1:2222`, see [`loopback_ssh_endpoint`]) into host and port.
/// Bare IPv4 addresses and IPv6 literals (several colons) have no port part.
pub(crate) fn split_endpoint(addr: &str) -> (&str, Option<u16>) {
    match addr.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => match port.parse() {
            Ok(p) => (host, Some(p)),
            Err(_) => (addr, None),
        },
        _ => (addr, None),
    }
}

pub struct Local<'a>(pub &'a std::sync::Arc<fluxvm_scheduler::VmManager>);

impl VmApi for Local<'_> {
    async fn create(&self, spec: Value) -> Result<Uuid> {
        Ok(self.0.create(serde_json::from_value(spec)?).await?.id)
    }
    async fn guest_ip(&self, id: Uuid) -> Result<Option<String>> {
        let vm = self.0.get(id).await?;
        if vm.guest_ip.is_some() {
            return Ok(vm.guest_ip.clone());
        }
        // QEMU user networking: no guest address, but the stack gave it a loopback SSH forward.
        Ok(loopback_ssh_endpoint(&serde_json::to_value(&vm.request)?))
    }
    async fn delete(&self, id: Uuid) -> Result<()> {
        self.0.delete(id).await
    }
    async fn find(&self, name: &str) -> Result<Option<(Uuid, String)>> {
        Ok(self
            .0
            .list()
            .await
            .into_iter()
            .find(|v| v.name == name)
            .map(|v| (v.id, format!("{:?}", v.status).to_lowercase())))
    }
    async fn snapshot(&self, id: Uuid, tag: &str) -> Result<()> {
        self.0.create_vm_snapshot(id, tag).await
    }
    async fn has_snapshot(&self, id: Uuid, tag: &str) -> Result<bool> {
        Ok(self
            .0
            .list_vm_snapshots(id)
            .await?
            .iter()
            .any(|s| s.tag == tag))
    }
    async fn list_snapshots(&self, id: Uuid) -> Result<Vec<Value>> {
        self.0
            .list_vm_snapshots(id)
            .await?
            .iter()
            .map(|s| Ok(serde_json::to_value(s)?))
            .collect()
    }
    async fn delete_snapshot(&self, id: Uuid, tag: &str) -> Result<()> {
        self.0.delete_vm_snapshot(id, tag).await
    }
    async fn stop(&self, id: Uuid) -> Result<()> {
        self.0.stop(id).await.map(drop)
    }
    async fn restore(&self, id: Uuid, tag: &str) -> Result<()> {
        self.0.restore_vm_snapshot(id, tag).await.map(drop)
    }
    async fn start(&self, id: Uuid) -> Result<()> {
        self.0.start(id).await.map(drop)
    }
    async fn set_labels(
        &self,
        id: Uuid,
        labels: std::collections::BTreeMap<String, String>,
    ) -> Result<()> {
        let patch = fluxvm_core::model::VmPatch {
            name: None,
            labels: labels.into_iter().map(|(k, v)| (k, Some(v))).collect(),
        };
        self.0.patch(id, patch).await.map(drop)
    }
    async fn list_stack(&self, stack: &str) -> Result<Vec<crate::stack::StackVm>> {
        use crate::stack::{L_HASH, L_SERVICE, L_STACK, StackVm};
        Ok(self
            .0
            .list()
            .await
            .into_iter()
            .filter(|v| v.labels.get(L_STACK).map(String::as_str) == Some(stack))
            .map(|v| StackVm {
                id: v.id,
                name: v.name.clone(),
                service: v.labels.get(L_SERVICE).cloned().unwrap_or_default(),
                hash: v.labels.get(L_HASH).cloned().unwrap_or_default(),
                status: format!("{:?}", v.status).to_lowercase(),
            })
            .collect())
    }
    async fn create_sandbox(&self, req: Value) -> Result<Uuid> {
        Ok(self
            .0
            .create_sandbox(serde_json::from_value(req)?, None, None)
            .await?
            .id)
    }
    async fn sandbox_logs(&self, id: Uuid) -> Result<SandboxLogs> {
        self.0.sandbox_logs(id, SANDBOX_LOG_LINES).await
    }
    async fn vznets(&self) -> Result<Value> {
        Ok(serde_json::to_value(self.0.vznets(None).await)?)
    }
}

impl VmApi for crate::remote::Remote {
    async fn create(&self, spec: Value) -> Result<Uuid> {
        let v = self
            .call(reqwest::Method::POST, "/v1/vms", Some(spec))
            .await?;
        v["id"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .context("the daemon's create response has no id")
    }
    async fn guest_ip(&self, id: Uuid) -> Result<Option<String>> {
        let v = self
            .call(reqwest::Method::GET, &format!("/v1/vms/{id}"), None)
            .await?;
        Ok(v["guest_ip"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| loopback_ssh_endpoint(&v["request"])))
    }
    async fn delete(&self, id: Uuid) -> Result<()> {
        self.vm_op(id, "delete").await.map(drop)
    }
    async fn find(&self, name: &str) -> Result<Option<(Uuid, String)>> {
        Ok(self.list_vms(None).await?.into_iter().find_map(|v| {
            (v["name"] == name).then(|| {
                let id = v["id"].as_str()?.parse().ok()?;
                Some((id, v["status"].as_str().unwrap_or("").to_lowercase()))
            })?
        }))
    }
    async fn snapshot(&self, id: Uuid, tag: &str) -> Result<()> {
        self.call(
            reqwest::Method::POST,
            &format!("/v1/vms/{id}/snapshot"),
            Some(json!({"tag": tag})),
        )
        .await
        .map(drop)
    }
    async fn has_snapshot(&self, id: Uuid, tag: &str) -> Result<bool> {
        let v = self
            .call(
                reqwest::Method::GET,
                &format!("/v1/vms/{id}/snapshots"),
                None,
            )
            .await?;
        Ok(v["items"]
            .as_array()
            .is_some_and(|a| a.iter().any(|s| s["tag"] == tag)))
    }
    async fn list_snapshots(&self, id: Uuid) -> Result<Vec<Value>> {
        let v = self
            .call(
                reqwest::Method::GET,
                &format!("/v1/vms/{id}/snapshots"),
                None,
            )
            .await?;
        Ok(v["items"].as_array().cloned().unwrap_or_default())
    }
    async fn delete_snapshot(&self, id: Uuid, tag: &str) -> Result<()> {
        self.call(
            reqwest::Method::DELETE,
            &format!("/v1/vms/{id}/snapshots/{tag}"),
            None,
        )
        .await
        .map(drop)
    }
    async fn stop(&self, id: Uuid) -> Result<()> {
        self.vm_op(id, "stop").await.map(drop)
    }
    async fn restore(&self, id: Uuid, tag: &str) -> Result<()> {
        self.call(
            reqwest::Method::POST,
            &format!("/v1/vms/{id}/restore"),
            Some(json!({"tag": tag})),
        )
        .await
        .map(drop)
    }
    async fn start(&self, id: Uuid) -> Result<()> {
        self.vm_op(id, "start").await.map(drop)
    }
    async fn set_labels(
        &self,
        id: Uuid,
        labels: std::collections::BTreeMap<String, String>,
    ) -> Result<()> {
        self.call(
            reqwest::Method::PATCH,
            &format!("/v1/vms/{id}"),
            Some(json!({"labels": labels})),
        )
        .await
        .map(drop)
    }
    async fn list_stack(&self, stack: &str) -> Result<Vec<crate::stack::StackVm>> {
        use crate::stack::{L_HASH, L_SERVICE, L_STACK, StackVm};
        let items = self.list_vms(Some(&format!("{L_STACK}={stack}"))).await?;
        Ok(items
            .iter()
            .filter_map(|v| {
                let l = &v["labels"];
                Some(StackVm {
                    id: v["id"].as_str()?.parse().ok()?,
                    name: v["name"].as_str()?.to_owned(),
                    service: l[L_SERVICE].as_str().unwrap_or_default().to_owned(),
                    hash: l[L_HASH].as_str().unwrap_or_default().to_owned(),
                    status: v["status"].as_str().unwrap_or_default().to_lowercase(),
                })
            })
            .collect())
    }
    async fn create_sandbox(&self, req: Value) -> Result<Uuid> {
        let v = self
            .call(reqwest::Method::POST, "/v1/sandboxes", Some(req))
            .await?;
        v["id"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .context("the daemon's sandbox response has no id")
    }
    async fn sandbox_logs(&self, id: Uuid) -> Result<SandboxLogs> {
        let path = format!("/v1/sandboxes/{id}/logs?lines={SANDBOX_LOG_LINES}");
        Ok(serde_json::from_value(
            self.call(reqwest::Method::GET, &path, None).await?,
        )?)
    }
    async fn vznets(&self) -> Result<Value> {
        Ok(self.call(reqwest::Method::GET, "/v1/vznets", None).await?["items"].take())
    }
}

/// `8080:80` -> a TCP forward from 127.0.0.1:8080 to guest port 80.
pub fn parse_port(s: &str) -> Result<Value> {
    // `[ADDR:]HOST:GUEST`. ADDR (an IP literal) chooses which host address QEMU listens on; callers that publish for
    // a user add 127.0.0.1 when there is none (`publish_on_loopback`).
    let parts: Vec<&str> = s.split(':').collect();
    let (addr, h, g) = match parts.as_slice() {
        [h, g] => (None, *h, *g),
        [a, h, g] => (Some(*a), *h, *g),
        _ => bail!("port {s:?} must be [ADDR:]HOST:GUEST"),
    };
    let (h, g): (u16, u16) = (
        h.parse()
            .with_context(|| format!("bad host port in {s:?}"))?,
        g.parse()
            .with_context(|| format!("bad guest port in {s:?}"))?,
    );
    let mut v = json!({"host_port": h, "guest_port": g});
    if let Some(a) = addr {
        a.parse::<std::net::IpAddr>()
            .with_context(|| format!("bad address in {s:?} (want an IP such as 127.0.0.1)"))?;
        v["host_addr"] = json!(a);
    }
    Ok(v)
}

/// `~/src:/mnt/src` or `./dir:/mnt/dir:ro` -> a shared folder. The host side may be relative or start with `~`.
pub fn parse_volume(s: &str, cwd: &Path, home: Option<&Path>) -> Result<Value> {
    let (rest, read_only) = match s.strip_suffix(":ro") {
        Some(r) => (r, true),
        None => (s.strip_suffix(":rw").unwrap_or(s), false),
    };
    let (host, guest) = rest
        .split_once(':')
        .with_context(|| format!("volume {s:?} must be HOST:GUEST[:ro]"))?;
    if !guest.starts_with('/') {
        bail!("volume {s:?}: the guest path must be absolute");
    }
    let host = match (host.strip_prefix("~/"), home) {
        (Some(r), Some(h)) => h.join(r),
        _ if host == "~" && home.is_some() => home.unwrap().to_path_buf(),
        _ => PathBuf::from(host),
    };
    let host = cwd.join(host);
    let host = host
        .canonicalize()
        .with_context(|| format!("volume {s:?}: {} does not exist", host.display()))?;
    Ok(json!({"host_path": host, "guest_path": guest, "read_only": read_only}))
}

/// The user's first SSH public key, or a new `~/.ssh/fluxvm_ed25519` pair. Returns the key text and, for a
/// generated key (or a key under a private `$HOME`), the private key `ssh` must be told to use.
pub(crate) fn ssh_key(home: &Path) -> Result<(String, Option<PathBuf>)> {
    let ssh = home.join(".ssh");
    for n in ["id_ed25519", "id_ecdsa", "id_rsa"] {
        if let Ok(k) = std::fs::read_to_string(ssh.join(format!("{n}.pub"))) {
            // `ssh` finds the key itself unless `$HOME` is not the password-database home (see `generated_identity`).
            return Ok((
                k.trim().to_owned(),
                identity_in(home, passwd_home().as_deref()),
            ));
        }
    }
    let key = ssh.join("fluxvm_ed25519");
    if !key.exists() {
        std::fs::create_dir_all(&ssh)?;
        let ok = std::process::Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "fluxvm", "-f"])
            .arg(&key)
            .status()
            .context("running ssh-keygen")?
            .success();
        if !ok {
            bail!("ssh-keygen failed");
        }
    }
    let k = std::fs::read_to_string(key.with_extension("pub"))
        .or_else(|_| std::fs::read_to_string(format!("{}.pub", key.display())))?;
    Ok((k.trim().to_owned(), Some(key)))
}

/// `fluxctl ssh`: an interactive session (or one command) with the host's OpenSSH client.
///
/// On a Mac the guests are local NAT VMs whose addresses get reused, so for `vz` VMs the host key is not
/// remembered (otherwise a recycled address triggers a host-key warning). Other backends keep normal checking.
pub async fn ssh_to(
    ip: &str,
    user: &str,
    port: u16,
    local_nat_vm: bool,
    args: &[String],
) -> Result<()> {
    ssh_to_agent(ip, user, port, local_nat_vm, false, args).await
}

/// The `fluxctl ssh` command itself: [`ssh_to`], except that `ssh`'s exit status (the remote command's, or 255 when ssh
/// itself failed) becomes `fluxctl`'s own instead of an error.
pub async fn ssh_session(
    ip: &str,
    user: &str,
    port: u16,
    local_nat_vm: bool,
    args: &[String],
) -> Result<()> {
    use std::io::IsTerminal;
    let tty = ssh_tty(
        args.is_empty(),
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal(),
    );
    crate::guest_exit::set(ssh_to_code(ip, user, port, local_nat_vm, tty, args).await?);
    Ok(())
}

/// Whether `fluxctl ssh` asks for a terminal. A shell always does. A command does only when this shell has one on both
/// sides: a forced terminal gives a script CRLF line endings, mixes stderr into stdout and takes background jobs down
/// with the session.
fn ssh_tty(shell: bool, stdin_tty: bool, stdout_tty: bool) -> crate::mac_exec::Tty {
    if shell {
        return crate::mac_exec::Tty::Force;
    }
    let flags = crate::mac_exec::TtyFlags::default();
    crate::mac_exec::resolve(flags, stdin_tty, stdout_tty).0
}

/// [`ssh_to`], optionally forwarding this shell's SSH agent (`ssh -A`) so the guest can use the user's keys without holding them.
pub async fn ssh_to_agent(
    ip: &str,
    user: &str,
    port: u16,
    local_nat_vm: bool,
    forward_agent: bool,
    args: &[String],
) -> Result<()> {
    let mut argv = ssh_argv(
        ip,
        user,
        port,
        local_nat_vm,
        crate::mac_exec::Tty::Force,
        args,
    );
    if forward_agent {
        argv.insert(1, "-A".into());
    }
    let status = tokio::process::Command::new("ssh")
        .args(argv)
        .status()
        .await
        .context(
            "running ssh (is the OpenSSH client installed? it ships with macOS and most Linux)",
        )?;
    if !status.success() {
        bail!("ssh exited with {status}");
    }
    Ok(())
}

/// The `ssh` arguments (without the program name) that [`ssh_to_code`] runs. Pure, so tests and `--print` see the real thing.
pub(crate) fn ssh_argv(
    ip: &str,
    user: &str,
    port: u16,
    local_nat_vm: bool,
    tty: crate::mac_exec::Tty,
    args: &[String],
) -> Vec<String> {
    // `127.0.0.1:<port>` is a QEMU user-mode guest behind its loopback forward; its host key changes whenever the VM is
    // recreated, so treat it like the local NAT guests on a Mac.
    let (host, forwarded) = split_endpoint(ip);
    let local_nat_vm = local_nat_vm || forwarded.is_some();
    let port = forwarded.unwrap_or(port);
    let mut c: Vec<String> = vec![
        match tty {
            crate::mac_exec::Tty::Force => "-tt",
            crate::mac_exec::Tty::Off => "-T",
        }
        .into(),
        "-p".into(),
        port.to_string(),
    ];
    if local_nat_vm {
        for o in [
            "StrictHostKeyChecking=no",
            "UserKnownHostsFile=/dev/null",
            "LogLevel=ERROR",
        ] {
            c.push("-o".into());
            c.push(o.into());
        }
        if let Some(key) = generated_identity() {
            c.push("-i".into());
            c.push(key.display().to_string());
        }
    }
    c.push(format!("{user}@{host}"));
    c.extend(args.iter().cloned());
    c
}

/// Like [`ssh_to`] but hands back ssh's exit code (the remote command's, or 255 when ssh itself failed) and lets the caller
/// choose whether to allocate a terminal.
pub async fn ssh_to_code(
    ip: &str,
    user: &str,
    port: u16,
    local_nat_vm: bool,
    tty: crate::mac_exec::Tty,
    args: &[String],
) -> Result<i32> {
    let status = tokio::process::Command::new("ssh")
        .args(ssh_argv(ip, user, port, local_nat_vm, tty, args))
        .status()
        .await
        .context(
            "running ssh (is the OpenSSH client installed? it ships with macOS and most Linux)",
        )?;
    status
        .code()
        .context("ssh was stopped by a signal before it finished")
}

/// The private key `ssh` must be told to use (`-i`) for the key FluxVM put in a guest, or `None` when plain `ssh` finds it.
///
/// That is `~/.ssh/fluxvm_ed25519` when `fluxctl run` had to create it because the user has no key of their own, and
/// also the user's own key when `$HOME` is not the home folder in the password database: OpenSSH reads its default
/// identities from the latter, never from `$HOME`, so a private `HOME` (a test, `sudo -E`, a service) would offer other
/// keys and fail with `Permission denied (publickey)` against a guest that holds the key under `$HOME`.
pub(crate) fn generated_identity() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    identity_in(&home, passwd_home().as_deref())
}

fn identity_in(home: &Path, passwd_home: Option<&Path>) -> Option<PathBuf> {
    let ssh = home.join(".ssh");
    let own = ["id_ed25519", "id_ecdsa", "id_rsa"]
        .iter()
        .find(|n| ssh.join(format!("{n}.pub")).exists());
    if let Some(n) = own {
        let key = ssh.join(n);
        let same = passwd_home.is_some_and(|p| p == home);
        return (!same && key.exists()).then_some(key);
    }
    let key = ssh.join("fluxvm_ed25519");
    key.exists().then_some(key)
}

/// The `-i` files `fluxctl ssh` and `port-forward` add for a `vz` guest that authorises the daemon's SSH key, which is
/// what `exec` logs in with: a VM created with `--user` and no `--ssh-key` authorises no other. Empty for any other VM.
///
/// Naming one identity stops ssh from trying its default ones, so the user's own are listed after the daemon's.
pub(crate) fn daemon_key_identities(vm: &Value, state_dir: &Path) -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    daemon_key_identities_in(vm, state_dir, home.as_deref())
}

fn daemon_key_identities_in(vm: &Value, state_dir: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    let key = state_dir.join("sandbox_ed25519");
    let Ok(public) = std::fs::read_to_string(state_dir.join("sandbox_ed25519.pub")) else {
        return Vec::new();
    };
    let authorised = vm["backend"] == "vz"
        && vm["request"]["cloud_init"]["ssh_authorized_keys"]
            .as_array()
            .is_some_and(|keys| keys.iter().any(|k| k.as_str() == Some(public.trim())));
    if !authorised || !key.is_file() {
        return Vec::new();
    }
    let mut out = vec![key];
    if let Some(ssh) = home.map(|h| h.join(".ssh")) {
        out.extend(
            [
                "id_rsa",
                "id_ecdsa",
                "id_ecdsa_sk",
                "id_ed25519",
                "id_ed25519_sk",
                "fluxvm_ed25519",
            ]
            .iter()
            .map(|n| ssh.join(n))
            .filter(|p| p.is_file()),
        );
    }
    out
}

/// `-i <key>` for each of `keys`, to put ahead of the remote command.
pub(crate) fn identity_args(keys: &[PathBuf]) -> Vec<String> {
    keys.iter()
        .flat_map(|k| ["-i".to_owned(), k.display().to_string()])
        .collect()
}

/// The current user's home folder from the password database, which is where `ssh` looks for `~/.ssh`.
fn passwd_home() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut buf = vec![0u8; 4096];
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut out: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: the buffers outlive the call and `pw_dir` is read only while `buf` is alive.
    unsafe {
        let rc = libc::getpwuid_r(
            libc::getuid(),
            &mut pw,
            buf.as_mut_ptr().cast(),
            buf.len(),
            &mut out,
        );
        if rc != 0 || out.is_null() || pw.pw_dir.is_null() {
            return None;
        }
        let d = std::ffi::CStr::from_ptr(pw.pw_dir);
        Some(PathBuf::from(std::ffi::OsStr::from_bytes(d.to_bytes())))
    }
}

pub(crate) fn ssh_base(ip: &str, user: &str, key: &Option<PathBuf>) -> std::process::Command {
    ssh_base_keys(ip, user, key, false)
}

/// [`ssh_base`], which does not remember or check host keys, unless `check_host_key`: then the user's ssh settings apply.
pub(crate) fn ssh_base_keys(
    ip: &str,
    user: &str,
    key: &Option<PathBuf>,
    check_host_key: bool,
) -> std::process::Command {
    let mut c = std::process::Command::new("ssh");
    if !check_host_key {
        c.args([
            "-o",
            "StrictHostKeyChecking=no",
            "-o",
            "UserKnownHostsFile=/dev/null",
        ]);
    }
    c.args(["-o", "LogLevel=ERROR"]);
    if let Some(k) = key {
        c.arg("-i").arg(k);
    }
    let (host, port) = split_endpoint(ip);
    if let Some(p) = port {
        c.arg("-p").arg(p.to_string());
    }
    c.arg(format!("{user}@{host}"));
    c
}

/// A published port stays on the host's loopback unless its `-p` named an address: QEMU user networking listens on
/// every interface when `host_addr` is unset. `vz` ignores the field (it always listens on 127.0.0.1).
pub(crate) fn publish_on_loopback(forwards: &mut [Value]) {
    for f in forwards {
        if f.get("host_addr").is_none() {
            f["host_addr"] = json!("127.0.0.1");
        }
    }
}

pub fn build_spec(
    o: &RunOptions,
    name: &str,
    user: &str,
    key: &str,
    volumes: Vec<Value>,
) -> Result<Value> {
    build_spec_for(crate::vm_net::Backend::host(), o, name, user, key, volumes)
}

fn build_spec_for(
    backend: crate::vm_net::Backend,
    o: &RunOptions,
    name: &str,
    user: &str,
    key: &str,
    volumes: Vec<Value>,
) -> Result<Value> {
    let image = o.image.clone().unwrap_or_else(|| "debian-13".into());
    let mut forwards = o
        .ports
        .iter()
        .map(|p| parse_port(p))
        .collect::<Result<Vec<_>>>()?;
    publish_on_loopback(&mut forwards);
    // A QEMU user-mode guest has no address on the host: without a loopback forward to its port 22 there is nothing
    // to wait for. Add one unless `-p` already asked for it.
    let mut spec = json!({
        "name": name,
        "backend": "auto",
        "image": image,
        "vcpus": o.cpus,
        "memory_mib": o.memory_mib,
        "network": {"mode": "user", "forwards": forwards},
        "shared_folders": volumes,
        "cloud_init": {"hostname": name, "user": user, "ssh_authorized_keys": [key]},
    });
    if backend == crate::vm_net::Backend::Qemu && loopback_ssh_endpoint(&spec).is_none() {
        let asked: Vec<u16> = spec["network"]["forwards"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|f| f["host_port"].as_u64().map(|p| p as u16))
            .collect();
        let port = crate::vm_net::pick_ssh_port(name, &|p| {
            !asked.contains(&p) && crate::vm_net::loopback_port_free(p)
        })
        .context("no free port in 22000-22999 for the guest's SSH forward")?;
        spec["network"]["forwards"]
            .as_array_mut()
            .context("the spec has no forwards list")?
            .push(json!({"host_port": port, "guest_port": 22, "host_addr": "127.0.0.1"}));
    }
    Ok(spec)
}

/// Snapshot tag on the warm template VM.
const WARM_TAG: &str = "warm";

/// Name of the stopped template VM for this exact configuration (image, size, ports, volumes, user, key).
pub fn warm_name(spec: &Value) -> String {
    use sha2::{Digest, Sha256};
    let mut s = spec.clone();
    s["name"] = json!("");
    s["cloud_init"]["hostname"] = json!("");
    // The loopback default is not part of the setup: templates built before `-p` named it keep their name.
    if let Some(forwards) = s["network"]["forwards"].as_array_mut() {
        for f in forwards {
            if f["host_addr"] == "127.0.0.1" {
                f.as_object_mut().map(|f| f.remove("host_addr"));
            }
        }
    }
    let digest = Sha256::digest(s.to_string().as_bytes());
    format!(
        "warm-{}",
        digest
            .iter()
            .take(5)
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    )
}

/// A line for the user once `elapsed` crosses another `every`-second mark since the last one
/// (`last` is the mark already announced), so a minute of booting is not silent. Pure, for tests.
fn progress_note(what: &str, elapsed: Duration, last: &mut u64, every: u64) -> Option<String> {
    let mark = elapsed.as_secs() / every;
    if mark > *last {
        *last = mark;
        Some(format!("still {what} ({}s)…", mark * every))
    } else {
        None
    }
}

/// What to tell someone whose VM never reported an address. The guest reports it from its own first boot, so a first boot that
/// is stuck (nearly always cloud-init's apt reaching a mirror: no internet, or a very slow link) looks exactly like this.
pub(crate) fn no_address_help(vm: &str) -> String {
    format!(
        "the VM did not report an address within {}s. Its first boot may be stuck, usually on cloud-init installing packages \
         with no internet or a slow link; `fluxctl serial {vm}` shows the guest's console (Ctrl-] detaches). \
         Check that this machine is online, then run the command again: it picks the VM up where it was \
         (or set FLUXVM_WAIT_SECS to wait longer).",
        wait_budget().as_secs()
    )
}

/// How long to wait for a new guest's address and then its ssh. A Mac guest is up in about a minute. A Linux (QEMU) guest
/// only starts answering ssh once cloud-init has installed its packages, which takes minutes and far longer on a busy host,
/// so it gets 30 minutes. `FLUXVM_WAIT_SECS` overrides both.
pub(crate) fn wait_budget() -> Duration {
    wait_budget_for(
        std::env::var("FLUXVM_WAIT_SECS").ok().as_deref(),
        crate::vm_net::Backend::host(),
    )
}

fn wait_budget_for(env: Option<&str>, backend: crate::vm_net::Backend) -> Duration {
    if let Some(secs) = env
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|s| *s > 0)
    {
        return Duration::from_secs(secs);
    }
    match backend {
        crate::vm_net::Backend::Vz => Duration::from_secs(180),
        crate::vm_net::Backend::Qemu => Duration::from_secs(1800),
    }
}

/// What cloud-init says on a guest that does answer ssh: its status and the end of its output log, or `None` when it
/// cannot be asked. For the error of a first boot that came up but never finished (Docker or Kubernetes not ready in time).
pub(crate) fn cloud_init_report(
    ip: &str,
    user: &str,
    identity: &Option<PathBuf>,
) -> Option<String> {
    let out = ssh_base(ip, user, identity)
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=5",
            "cloud-init status 2>&1 | head -n 3; sudo -n tail -n 12 /var/log/cloud-init-output.log 2>&1",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// `msg`, then what the guest says cloud-init is doing, indented, when there is anything to say.
pub(crate) fn with_guest_report(msg: String, report: Option<String>) -> String {
    match report {
        Some(r) => format!(
            "{msg}\ncloud-init in the guest says:\n{}",
            r.lines()
                .map(|l| format!("  {l}"))
                .collect::<Vec<_>>()
                .join("\n")
        ),
        None => msg,
    }
}

/// The last non-empty line of what ssh printed to stderr, for the message when it never came up.
fn last_ssh_error(stderr: &[u8]) -> Option<String> {
    String::from_utf8_lossy(stderr)
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .map(str::to_owned)
}

/// Waits for the guest's address and for sshd to accept a login.
pub(crate) async fn wait_ssh<A: VmApi>(
    api: &A,
    id: Uuid,
    user: &str,
    identity: &Option<PathBuf>,
) -> Result<String> {
    let started = Instant::now();
    let deadline = started + wait_budget();
    let mut last = 0;
    let ip = loop {
        if let Some(ip) = api.guest_ip(id).await? {
            break ip;
        }
        if Instant::now() > deadline {
            bail!("{}", no_address_help(&id.to_string()));
        }
        if let Some(n) = progress_note(
            "waiting for the guest's address",
            started.elapsed(),
            &mut last,
            15,
        ) {
            eprintln!("{n}");
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    eprintln!("waiting for ssh on {ip}…");
    // ssh's own complaints ("kex_exchange_identification: Connection reset by peer", "Connection refused") are expected
    // while the guest boots: the forwarded port accepts before sshd runs. They are kept, not printed on every try.
    let mut last_error = String::new();
    loop {
        let probe = tokio::process::Command::from(ssh_base(&ip, user, identity))
            .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=5", "true"])
            .stdin(std::process::Stdio::null())
            .output()
            .await
            .context("running ssh (is the OpenSSH client installed?)")?;
        if probe.status.success() {
            return Ok(ip);
        }
        if let Some(e) = last_ssh_error(&probe.stderr) {
            last_error = e;
        }
        if Instant::now() > deadline {
            bail!(
                "ssh did not come up within {}s{}: the guest may still be installing packages (`fluxctl serial` shows its console); \
                 run the command again to keep waiting, or set FLUXVM_WAIT_SECS",
                wait_budget().as_secs(),
                if last_error.is_empty() {
                    String::new()
                } else {
                    format!(" (last ssh message: {last_error})")
                }
            );
        }
        if let Some(n) = progress_note("waiting for ssh", started.elapsed(), &mut last, 15) {
            eprintln!("{n}");
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// The user's shell (or one command) over SSH. Ctrl-C while waiting cleans up too, as exit code 130.
async fn interactive(
    ip: &str,
    user: &str,
    identity: &Option<PathBuf>,
    command: &[String],
) -> Result<i32> {
    let mut c = tokio::process::Command::from(ssh_base(ip, user, identity));
    if command.is_empty() {
        c.arg("-tt");
    }
    // ssh joins its arguments with spaces for the guest's shell, so several are quoted to arrive as they are.
    if !command.is_empty() {
        c.arg(crate::agent_session::guest_command(command));
    }
    let run = async {
        let status = c.status().await.context("running ssh")?;
        Ok::<i32, anyhow::Error>(status.code().unwrap_or(1))
    };
    tokio::select! {
        r = run => r,
        _ = tokio::signal::ctrl_c() => Ok(130),
    }
}

/// Runs the session on a warm template: restores its snapshot (about a second), and stops it afterwards so the next
/// run starts from the same pristine state. The first run builds the template by cold-booting and snapshotting once
/// the guest has finished its first-boot setup. `Ok(None)` means "use a normal cold VM instead".
async fn run_warm<A: VmApi>(
    api: &A,
    o: &RunOptions,
    name: &str,
    spec: Value,
    user: &str,
    identity: &Option<PathBuf>,
) -> Result<Option<i32>> {
    let id = match api.find(name).await? {
        Some((id, status)) if status == "stopped" && api.has_snapshot(id, WARM_TAG).await? => {
            eprintln!("restoring {name}…");
            if let Err(e) = api.restore(id, WARM_TAG).await {
                eprintln!("warm restore failed ({e:#}); booting a fresh VM instead");
                let _ = api.stop(id).await;
                return Ok(None);
            }
            id
        }
        Some((id, status)) if status == "running" => {
            eprintln!(
                "{name} is in use by another run (or was left running: `fluxctl stop {id}`); booting a separate VM"
            );
            return Ok(None);
        }
        Some((id, _)) => {
            // Half-built or broken template: start over.
            let _ = api.delete(id).await;
            return build_warm(api, o, name, spec, user, identity).await;
        }
        None => return build_warm(api, o, name, spec, user, identity).await,
    };
    let result = async {
        let ip = wait_ssh(api, id, user, identity).await?;
        interactive(&ip, user, identity, &o.command).await
    }
    .await;
    let _ = api.stop(id).await;
    result.map(Some)
}

async fn build_warm<A: VmApi>(
    api: &A,
    o: &RunOptions,
    name: &str,
    spec: Value,
    user: &str,
    identity: &Option<PathBuf>,
) -> Result<Option<i32>> {
    eprintln!(
        "first run for this setup: booting once to build the warm snapshot {name} (later runs start in about a second)…"
    );
    let id = api.create(spec).await.context("creating the VM")?;
    let result = async {
        let ip = wait_ssh(api, id, user, identity).await?;
        // sshd answers before cloud-init is done; snapshot only once first-boot setup has finished.
        let _ = tokio::process::Command::from(ssh_base(&ip, user, identity))
            .args([
                "-o",
                "BatchMode=yes",
                "sudo cloud-init status --wait || cloud-init status --wait",
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .status()
            .await;
        api.snapshot(id, WARM_TAG)
            .await
            .context("saving the warm snapshot")?;
        interactive(&ip, user, identity, &o.command).await
    }
    .await;
    let _ = api.stop(id).await;
    if result.is_err() {
        // Never leave a template without its snapshot behind.
        if !api.has_snapshot(id, WARM_TAG).await.unwrap_or(false) {
            let _ = api.delete(id).await;
        }
    }
    result.map(Some)
}

/// Returns the exit code `fluxctl` should finish with.
pub async fn run<A: VmApi>(api: &A, o: RunOptions) -> Result<i32> {
    if o.image.is_none() && !cfg!(target_os = "macos") {
        bail!("pass an image: the built-in default `debian-13` is only available on macOS");
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .context("HOME is not set")?;
    let cwd = std::env::current_dir()?;
    let user = o
        .user
        .clone()
        .or_else(|| std::env::var("USER").ok())
        .unwrap_or_else(|| "fluxvm".into());
    let volumes = o
        .volumes
        .iter()
        .map(|v| parse_volume(v, &cwd, Some(&home)))
        .collect::<Result<Vec<_>>>()?;
    let (pubkey, identity) = ssh_key(&home)?;

    // A warm template is a stopped VM with a snapshot, so it needs macOS's snapshot support and a plain throwaway run.
    if cfg!(target_os = "macos") && !o.no_warm && !o.keep && o.name.is_none() {
        let spec = build_spec(&o, "warm", &user, &pubkey, volumes.clone())?;
        let name = warm_name(&spec);
        let mut spec = spec;
        spec["name"] = json!(name);
        spec["cloud_init"]["hostname"] = json!("fluxvm");
        if let Some(code) = run_warm(api, &o, &name, spec, &user, &identity).await? {
            return Ok(code);
        }
    }

    let name = o
        .name
        .clone()
        .unwrap_or_else(|| format!("run-{}", &Uuid::new_v4().simple().to_string()[..6]));
    let spec = build_spec(&o, &name, &user, &pubkey, volumes)?;
    eprintln!(
        "creating {name} from {}…",
        spec["image"].as_str().unwrap_or("")
    );
    let id = api.create(spec).await.context("creating the VM")?;
    let session = async {
        let ip = wait_ssh(api, id, &user, &identity).await?;
        interactive(&ip, &user, &identity, &o.command).await
    };
    let result = session.await;
    if o.keep {
        eprintln!("kept {name} ({id}); remove it with `fluxctl delete {name}`");
    } else {
        eprintln!("deleting {name}…");
        if let Err(e) = api.delete(id).await {
            eprintln!("warning: could not delete {id}: {e:#}");
        }
    }
    result
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_guest_holding_the_daemon_key_is_offered_it_before_the_users_own() {
        let dir = tempfile::tempdir().unwrap();
        let (state, home) = (dir.path().join("state"), dir.path().join("home"));
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::write(state.join("sandbox_ed25519"), "k").unwrap();
        std::fs::write(state.join("sandbox_ed25519.pub"), "ssh-ed25519 DAEMON d\n").unwrap();
        std::fs::write(home.join(".ssh/id_ed25519"), "k").unwrap();
        let vm = |backend: &str, key: &str| {
            serde_json::json!({"backend": backend,
                "request": {"cloud_init": {"user": "mini", "ssh_authorized_keys": [key]}}})
        };
        let ids = |v| super::daemon_key_identities_in(&v, &state, Some(&home));
        assert_eq!(
            ids(vm("vz", "ssh-ed25519 DAEMON d")),
            [state.join("sandbox_ed25519"), home.join(".ssh/id_ed25519")]
        );
        assert!(ids(vm("vz", "ssh-ed25519 OTHER o")).is_empty());
        assert!(ids(vm("qemu", "ssh-ed25519 DAEMON d")).is_empty());
        assert_eq!(super::identity_args(&["/a b/k".into()]), ["-i", "/a b/k"]);
    }

    #[test]
    fn a_command_over_ssh_gets_a_terminal_only_from_a_terminal() {
        use crate::mac_exec::Tty;
        assert_eq!(ssh_tty(true, false, false), Tty::Force);
        assert_eq!(ssh_tty(false, true, true), Tty::Force);
        assert_eq!(ssh_tty(false, false, true), Tty::Off);
        assert_eq!(ssh_tty(false, true, false), Tty::Off);
        assert_eq!(ssh_tty(false, false, false), Tty::Off);
    }

    #[test]
    fn identity_is_named_when_home_is_not_the_passwd_home() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path();
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        // Nothing there: nothing to name.
        assert_eq!(identity_in(home, Some(Path::new("/Users/x"))), None);
        std::fs::write(home.join(".ssh/id_ed25519"), "k").unwrap();
        std::fs::write(home.join(".ssh/id_ed25519.pub"), "ssh-ed25519 AAAA").unwrap();
        // A private HOME: ssh would look in the real home, so it is told.
        assert_eq!(
            identity_in(home, Some(Path::new("/Users/x"))),
            Some(home.join(".ssh/id_ed25519"))
        );
        assert_eq!(identity_in(home, None), Some(home.join(".ssh/id_ed25519")));
        // The ordinary case: ssh finds it itself.
        assert_eq!(identity_in(home, Some(home)), None);
    }

    #[test]
    fn the_wait_budget_follows_the_backend_and_the_override() {
        use crate::vm_net::Backend;
        assert_eq!(wait_budget_for(None, Backend::Vz), Duration::from_secs(180));
        assert_eq!(
            wait_budget_for(None, Backend::Qemu),
            Duration::from_secs(1800)
        );
        assert_eq!(
            wait_budget_for(Some("90"), Backend::Qemu),
            Duration::from_secs(90)
        );
        assert_eq!(
            wait_budget_for(Some(" 600 "), Backend::Vz),
            Duration::from_secs(600)
        );
        // Nonsense or zero falls back to the backend default.
        assert_eq!(
            wait_budget_for(Some("soon"), Backend::Qemu),
            Duration::from_secs(1800)
        );
        assert_eq!(
            wait_budget_for(Some("0"), Backend::Vz),
            Duration::from_secs(180)
        );
    }

    use super::*;

    #[test]
    fn a_usernet_guest_is_never_reached_on_its_own_address() {
        let vm = |forwards: Value| {
            json!({"guest_ip": "10.0.2.15", "vsock_socket": "/tmp/v.sock",
                   "request": {"apple": {"usernet": {"port_forwards": forwards}}}})
        };
        let route = |v: &Value, vsock: bool| ssh_route_with(v, &|_| vsock);
        let forwarded = route(&vm(json!([{"host_port": 2222, "guest_port": 22}])), true)
            .unwrap()
            .unwrap();
        assert_eq!(forwarded.address, "127.0.0.1:2222");
        assert_eq!(forwarded.proxy_command, None);
        let vsock = route(&vm(json!([])), true).unwrap().unwrap();
        assert_eq!(vsock.address, PROXIED_HOST);
        assert!(vsock.proxy_command.unwrap().contains("vsock-proxy"));
        let why = route(&vm(json!([])), false).unwrap_err().to_string();
        assert!(why.contains("apple.usernet"), "{why}");
        let nat = json!({"guest_ip": "192.168.64.9", "request": {"apple": {}}});
        assert_eq!(route(&nat, false).unwrap().unwrap().address, "192.168.64.9");
    }

    #[test]
    fn the_last_ssh_error_is_the_last_non_empty_line() {
        assert_eq!(
            last_ssh_error(
                b"warning\nkex_exchange_identification: read: Connection reset by peer\n\n"
            )
            .as_deref(),
            Some("kex_exchange_identification: read: Connection reset by peer")
        );
        assert_eq!(last_ssh_error(b""), None);
        assert_eq!(last_ssh_error(b"  \n\n"), None);
    }

    #[test]
    fn a_user_mode_guest_is_reached_through_its_loopback_ssh_forward() {
        let req = json!({"network": {"mode": "user", "forwards": [
            {"host_port": 443, "guest_port": 8443},
            {"host_port": 2222, "guest_port": 22},                            // public ssh forward: not the control path
            {"host_port": 22044, "guest_port": 22, "host_addr": "127.0.0.1"},
        ]}});
        assert_eq!(
            loopback_ssh_endpoint(&req).as_deref(),
            Some("127.0.0.1:22044")
        );
        // No loopback forward to port 22, a non-loopback address, or a different network mode: no endpoint.
        assert_eq!(
            loopback_ssh_endpoint(
                &json!({"network": {"mode": "user", "forwards": [{"host_port": 1, "guest_port": 80}]}})
            ),
            None
        );
        assert_eq!(
            loopback_ssh_endpoint(
                &json!({"network": {"forwards": [{"host_port": 2222, "guest_port": 22, "host_addr": "0.0.0.0"}]}})
            ),
            None
        );
        assert_eq!(
            loopback_ssh_endpoint(&json!({"network": {"mode": "tap"}})),
            None
        );
        assert_eq!(loopback_ssh_endpoint(&json!({})), None);
    }

    #[test]
    fn ports_may_name_the_host_address() {
        assert_eq!(
            parse_port("8080:80").unwrap(),
            json!({"host_port": 8080, "guest_port": 80})
        );
        assert_eq!(
            parse_port("127.0.0.1:443:8443").unwrap(),
            json!({"host_port": 443, "guest_port": 8443, "host_addr": "127.0.0.1"})
        );
        assert!(
            parse_port("localhost:443:8443").is_err(),
            "only IP literals"
        );
        assert!(parse_port("127.0.0.1,restrict=off:1:2").is_err());
        assert!(parse_port("1:2:3:4").is_err());
        assert!(parse_port("80").is_err());
    }

    #[test]
    fn published_ports_stay_on_loopback_unless_an_address_is_named() {
        let o = RunOptions {
            image: Some("img".into()),
            name: None,
            cpus: 1,
            memory_mib: 512,
            ports: vec!["8080:80".into(), "0.0.0.0:8443:443".into()],
            volumes: vec![],
            user: None,
            keep: false,
            no_warm: false,
            command: vec![],
        };
        let s = build_spec_for(
            crate::vm_net::Backend::Vz,
            &o,
            "run-abc",
            "dev",
            "k",
            vec![],
        )
        .unwrap();
        let forwards = s["network"]["forwards"].as_array().unwrap();
        let addr = |guest: u64| {
            let f = forwards.iter().find(|f| f["guest_port"] == guest).unwrap();
            f["host_addr"].clone()
        };
        assert_eq!(addr(80), "127.0.0.1");
        assert_eq!(addr(443), "0.0.0.0");
        // Naming the default does not rename a warm template that was built without it.
        let mut plain = s.clone();
        plain["network"]["forwards"][0]
            .as_object_mut()
            .unwrap()
            .remove("host_addr");
        assert_eq!(warm_name(&s), warm_name(&plain));
    }

    #[test]
    fn a_qemu_run_has_a_loopback_ssh_forward_without_being_asked() {
        use crate::vm_net::Backend;
        let spec = |backend, ports: &[&str]| {
            let o = RunOptions {
                image: Some("img".into()),
                name: None,
                cpus: 1,
                memory_mib: 512,
                ports: ports.iter().map(|s| s.to_string()).collect(),
                volumes: vec![],
                user: None,
                keep: false,
                no_warm: false,
                command: vec![],
            };
            build_spec_for(backend, &o, "run-abc", "dev", "k", vec![]).unwrap()
        };
        let forwards = |s: &Value| s["network"]["forwards"].as_array().unwrap().clone();
        let s = spec(Backend::Qemu, &[]);
        assert!(loopback_ssh_endpoint(&s).is_some(), "{s}");
        // A published port does not replace it, and a loopback `-p ...:22` does.
        assert_eq!(forwards(&spec(Backend::Qemu, &["8080:80"])).len(), 2);
        let s = spec(Backend::Qemu, &["127.0.0.1:47731:22"]);
        assert_eq!(forwards(&s).len(), 1);
        assert_eq!(
            loopback_ssh_endpoint(&s).as_deref(),
            Some("127.0.0.1:47731")
        );
        // SSH opened to the network is not the control path: one more forward, on another port.
        let s = spec(Backend::Qemu, &["0.0.0.0:2222:22"]);
        assert_eq!(forwards(&s).len(), 2);
        assert_ne!(loopback_ssh_endpoint(&s).as_deref(), Some("127.0.0.1:2222"));
        // A vz guest has an address of its own.
        assert!(forwards(&spec(Backend::Vz, &[])).is_empty());
    }

    #[test]
    fn endpoints_split_into_host_and_port() {
        assert_eq!(
            split_endpoint("127.0.0.1:22044"),
            ("127.0.0.1", Some(22044))
        );
        assert_eq!(split_endpoint("192.168.64.5"), ("192.168.64.5", None));
        assert_eq!(
            split_endpoint("fd00::5"),
            ("fd00::5", None),
            "an IPv6 literal has no port part"
        );
        assert_eq!(split_endpoint("host:notaport"), ("host:notaport", None));
    }

    #[test]
    fn ssh_command_carries_the_forwarded_port() {
        let c = ssh_base("127.0.0.1:22044", "root", &None);
        let args: Vec<String> = c
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let at = args
            .iter()
            .position(|a| a == "-p")
            .expect("-p for a forwarded guest");
        assert_eq!(args[at + 1], "22044");
        assert_eq!(args.last().unwrap(), "root@127.0.0.1");
        let plain: Vec<String> = ssh_base("10.0.0.7", "root", &None)
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(!plain.contains(&"-p".to_string()));
        assert_eq!(plain.last().unwrap(), "root@10.0.0.7");
    }

    #[test]
    fn a_stalled_first_boot_is_explained() {
        let h = no_address_help("docker-engine");
        assert!(
            h.contains(&format!("{}s", wait_budget().as_secs()))
                && h.contains("fluxctl serial docker-engine")
                && h.contains("cloud-init")
        );
        assert_eq!(with_guest_report("base".into(), None), "base");
        assert_eq!(
            with_guest_report("base".into(), Some("status: running\nCurting".into())),
            "base\ncloud-init in the guest says:\n  status: running\n  Curting"
        );
    }

    #[test]
    fn progress_note_speaks_once_per_interval() {
        let mut last = 0;
        let s = |n| Duration::from_secs(n);
        assert_eq!(progress_note("booting", s(3), &mut last, 15), None);
        assert_eq!(
            progress_note("booting", s(15), &mut last, 15).as_deref(),
            Some("still booting (15s)…")
        );
        // Polling again inside the same interval stays quiet.
        assert_eq!(progress_note("booting", s(29), &mut last, 15), None);
        assert_eq!(
            progress_note("booting", s(31), &mut last, 15).as_deref(),
            Some("still booting (30s)…")
        );
    }

    #[test]
    fn ports_parse_as_host_guest() {
        assert_eq!(
            parse_port("8080:80").unwrap(),
            json!({"host_port": 8080, "guest_port": 80})
        );
        assert!(parse_port("80").is_err());
        assert!(parse_port("a:80").is_err());
        assert!(parse_port("8080:99999").is_err());
    }

    #[test]
    fn volumes_resolve_relative_tilde_and_ro() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        let root = dir.path().canonicalize().unwrap();
        let v = parse_volume("src:/mnt/src:ro", &root, None).unwrap();
        assert_eq!(v["host_path"], json!(root.join("src")));
        assert_eq!(v["guest_path"], "/mnt/src");
        assert_eq!(v["read_only"], true);
        let v = parse_volume("~/src:/mnt/s", Path::new("/nowhere"), Some(&root)).unwrap();
        assert_eq!(v["host_path"], json!(root.join("src")));
        assert_eq!(v["read_only"], false);
        assert!(parse_volume("src:mnt", &root, None).is_err());
        assert!(parse_volume("missing:/mnt/x", &root, None).is_err());
        assert!(parse_volume("src", &root, None).is_err());
    }

    #[test]
    fn the_warm_template_name_depends_on_the_setup_but_not_the_vm_name() {
        let o = |ports: &[&str]| RunOptions {
            image: None,
            name: None,
            cpus: 2,
            memory_mib: 2048,
            ports: ports.iter().map(|s| s.to_string()).collect(),
            volumes: vec![],
            user: None,
            keep: false,
            no_warm: false,
            command: vec![],
        };
        let spec = |o: &RunOptions, n: &str| {
            build_spec_for(
                crate::vm_net::Backend::Vz,
                o,
                n,
                "dev",
                "ssh-ed25519 AAA",
                vec![],
            )
            .unwrap()
        };
        let a = warm_name(&spec(&o(&[]), "x"));
        assert_eq!(a, warm_name(&spec(&o(&[]), "y")));
        assert_ne!(a, warm_name(&spec(&o(&["2222:22"]), "x")));
        assert!(a.starts_with("warm-") && a.len() == 15);
    }

    #[test]
    fn spec_defaults_to_debian_13_on_the_auto_backend() {
        let o = RunOptions {
            image: None,
            name: None,
            cpus: 2,
            memory_mib: 2048,
            ports: vec!["2222:22".into()],
            volumes: vec![],
            user: None,
            keep: false,
            no_warm: false,
            command: vec![],
        };
        let s = build_spec(&o, "run-abc", "dev", "ssh-ed25519 AAA", vec![]).unwrap();
        assert_eq!(s["image"], "debian-13");
        assert_eq!(s["backend"], "auto");
        assert_eq!(s["network"]["forwards"][0]["guest_port"], 22);
        assert_eq!(s["cloud_init"]["user"], "dev");
    }

    #[test]
    fn ssh_logs_in_as_the_account_cloud_init_gave_the_keys_to() {
        let vm = |ci: Value| json!({"request": {"cloud_init": ci}});
        assert_eq!(login_user(&vm(json!({"user": "dev"}))), "dev");
        // Keys without a user go to cloud-init's default account, which is not root.
        assert_eq!(
            login_user(&vm(json!({"ssh_authorized_keys": ["ssh-ed25519 AAAA"]}))),
            "cloud"
        );
        assert_eq!(login_user(&vm(json!({"hostname": "box"}))), "root");
        assert_eq!(login_user(&json!({"request": {}})), "root");
    }
}
