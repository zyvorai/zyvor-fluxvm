// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Egress allow-list (`allow_hosts`) for Linux image microVMs.
//!
//! The guest has no network card. Init listens on `127.0.0.1:3128` in it and carries each connection over vsock to a
//! port on the host that is this VM's alone, where it is served by the proxy and rules of native containers
//! ([`crate::container_egress`]). A host vsock port can be reached by every VM of the host, so a connection from any
//! other CID than the VM's own is dropped.

use crate::VmManager;
use anyhow::{Context, Result};
use fluxvm_core::model::{BackendKind, CreateVmRequest, NetworkSpec, VmStatus};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use tokio::task::JoinHandle;
use uuid::Uuid;

/// Above the ports anything else here uses (the agent's, the warm pool's).
const PORT_BASE: u32 = 0x1000_0000;

/// The host vsock port of the VM with this CID. CIDs are unique among VM records, so no two VMs share a port.
pub(crate) fn port_for(cid: u32) -> Result<u32> {
    PORT_BASE
        .checked_add(cid)
        .filter(|p| *p != u32::MAX)
        .context("vsock CID too large for an egress port")
}

/// The allow-list of a request that is a Linux image microVM with one. `None` for every other VM: nothing listens.
fn allow_list(req: &CreateVmRequest) -> Option<&[String]> {
    let apple = req.apple.as_ref()?;
    // The boot config is JSON here, as it goes into the guest.
    let relays = apple
        .init_config
        .as_ref()
        .is_some_and(|c| c["mode"] == "boot" && c["egress_proxy"] == true);
    (req.backend == BackendKind::Qemu
        && matches!(req.network, NetworkSpec::None)
        && relays
        && !apple.egress_allow.is_empty())
    .then_some(&apple.egress_allow[..])
}

struct Task(JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Every microVM's running proxy. Dropping an entry closes its listener and connections.
#[derive(Default)]
pub(crate) struct MicrovmEgress {
    active: Mutex<HashMap<Uuid, Task>>,
}

impl MicrovmEgress {
    /// Returns once the VM's port is listened on, and fails if it cannot be.
    fn ensure(&self, id: Uuid, cid: u32, workspace: &Path, hosts: &[String]) -> Result<()> {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if active.get(&id).is_some_and(|t| !t.0.is_finished()) {
            return Ok(());
        }
        let rules = crate::container_egress::parse_allow_hosts(hosts)?;
        let port = port_for(cid)?;
        let task = listen(cid, port, workspace.to_path_buf(), rules).with_context(|| {
            format!("the egress proxy could not listen on host vsock port {port}")
        })?;
        active.insert(id, Task(task));
        Ok(())
    }

    pub(crate) fn release(&self, id: Uuid) {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
    }
}

#[cfg(target_os = "linux")]
fn listen(
    cid: u32,
    port: u32,
    workspace: std::path::PathBuf,
    rules: Vec<String>,
) -> std::io::Result<JoinHandle<()>> {
    use crate::container_egress::{MAX_CONNECTIONS, serve};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::{sync::Semaphore, task::JoinSet};

    let listener = vsock::bind(port)?;
    let rules = Arc::new(rules);
    Ok(tokio::spawn(async move {
        let limit = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        // Aborting this task drops the set, which ends every connection with it.
        let mut flows = JoinSet::new();
        let mut tick = tokio::time::interval(Duration::from_millis(200));
        // Ends with the VM's workspace, so a VM deleted by another process leaves nothing behind.
        while workspace.exists() {
            tokio::select! {
                r = vsock::accept(&listener) => match r {
                    Ok((stream, peer)) => {
                        if peer != cid {
                            tracing::warn!(peer, cid, "egress connection from another VM refused");
                            continue;
                        }
                        let Ok(permit) = limit.clone().try_acquire_owned() else { continue };
                        let rules = rules.clone();
                        flows.spawn(async move {
                            serve(stream, rules).await;
                            drop(permit);
                        });
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
                },
                Some(_) = flows.join_next(), if !flows.is_empty() => {}
                _ = tick.tick() => {}
            }
        }
    }))
}

#[cfg(not(target_os = "linux"))]
fn listen(
    _cid: u32,
    _port: u32,
    _workspace: std::path::PathBuf,
    _rules: Vec<String>,
) -> std::io::Result<JoinHandle<()>> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "image microVMs with QEMU need a Linux host",
    ))
}

/// The host side of `AF_VSOCK`. A connected vsock socket reads, writes and shuts down like any stream socket, so it is
/// handed to tokio as one.
#[cfg(target_os = "linux")]
mod vsock {
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use tokio::io::unix::AsyncFd;
    use tokio::net::UnixStream;

    const LEN: libc::socklen_t = std::mem::size_of::<libc::sockaddr_vm>() as libc::socklen_t;

    pub(super) fn bind(port: u32) -> io::Result<AsyncFd<OwnedFd>> {
        unsafe {
            let fd = libc::socket(
                libc::AF_VSOCK,
                libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                0,
            );
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            let fd = OwnedFd::from_raw_fd(fd);
            let mut addr: libc::sockaddr_vm = std::mem::zeroed();
            addr.svm_family = libc::AF_VSOCK as libc::sa_family_t;
            addr.svm_cid = libc::VMADDR_CID_ANY;
            addr.svm_port = port;
            let p = &addr as *const libc::sockaddr_vm as *const libc::sockaddr;
            if libc::bind(fd.as_raw_fd(), p, LEN) != 0 || libc::listen(fd.as_raw_fd(), 128) != 0 {
                return Err(io::Error::last_os_error());
            }
            // The `AsyncFd` owns the descriptor, so it stays open for as long as it is registered.
            Ok(AsyncFd::register(fd)?)
        }
    }

    /// The next connection and the CID it comes from, which the kernel fills in (a guest cannot choose it).
    pub(super) async fn accept(listener: &AsyncFd<OwnedFd>) -> io::Result<(UnixStream, u32)> {
        loop {
            let mut ready = listener.readable().await?;
            let accepted = ready.try_io(|fd| unsafe {
                let mut addr: libc::sockaddr_vm = std::mem::zeroed();
                let mut len = LEN;
                let conn = libc::accept4(
                    fd.as_raw_fd(),
                    &mut addr as *mut libc::sockaddr_vm as *mut libc::sockaddr,
                    &mut len,
                    libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                );
                if conn < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok((OwnedFd::from_raw_fd(conn), addr.svm_cid))
            });
            let Ok(accepted) = accepted else { continue };
            let (conn, cid) = accepted?;
            let stream = std::os::unix::net::UnixStream::from(conn);
            return Ok((UnixStream::from_std(stream)?, cid));
        }
    }
}

impl VmManager {
    /// Give a VM that is about to start its proxy; nothing to do for a VM without an allow-list.
    pub(crate) async fn ensure_microvm_egress(
        &self,
        id: Uuid,
        req: &CreateVmRequest,
        guest_cid: Option<u32>,
        workspace: &Path,
    ) -> Result<()> {
        let Some(hosts) = allow_list(req) else {
            return Ok(());
        };
        let cid = guest_cid.context("an OCI microVM with allow_hosts needs a vsock CID")?;
        self.microvm_egress.ensure(id, cid, workspace, hosts)
    }

    /// Give every running microVM with an allow-list its proxy again (after a daemon restart). Until then it has no
    /// way out at all. Runs on the reaper's tick; stop and delete release.
    pub(crate) async fn sync_microvm_egress(&self) {
        for vm in self.store.list().await {
            if !matches!(vm.status, VmStatus::Running | VmStatus::Paused) {
                continue;
            }
            if let Err(e) = self
                .ensure_microvm_egress(vm.id, &vm.request, vm.guest_cid, &vm.workspace)
                .await
            {
                tracing::warn!(vm = %vm.id, error = %format!("{e:#}"), "starting the microVM's egress proxy");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(change: impl FnOnce(&mut serde_json::Value)) -> CreateVmRequest {
        let mut v = serde_json::json!({
            "name": "m", "backend": "qemu", "image": "x", "network": {"mode": "none"},
            "apple": {"guest_os": "linux", "egress_allow": ["example.com"], "init_config": {
                "mode": "boot", "hostname": "m", "egress_proxy": true,
                "process": {"argv": ["true"], "env": [], "cwd": "/", "user": "0"},
            }},
        });
        change(&mut v);
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn only_an_image_microvm_that_asked_gets_a_proxy() {
        assert_eq!(
            allow_list(&request(|_| {})),
            Some(&["example.com".to_string()][..])
        );
        for closed in [
            request(|v| v["apple"]["egress_allow"] = serde_json::json!([])),
            request(|v| v["apple"]["init_config"]["egress_proxy"] = false.into()),
            request(|v| v["apple"]["init_config"] = serde_json::Value::Null),
            request(|v| v["backend"] = "vz".into()),
            request(|v| v["network"] = serde_json::json!({"mode": "user"})),
        ] {
            assert_eq!(allow_list(&closed), None);
        }
    }

    #[test]
    fn every_cid_has_its_own_port() {
        assert_eq!(port_for(3).unwrap(), PORT_BASE + 3);
        assert_ne!(port_for(3).unwrap(), port_for(4).unwrap());
        assert!(port_for(u32::MAX - PORT_BASE).is_err());
    }
}
