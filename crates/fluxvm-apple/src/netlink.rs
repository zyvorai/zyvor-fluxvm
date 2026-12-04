// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The network link of a `vz` VM, changed while it runs (`VZNetworkDevice.attachment`): unplug every card, plug them
//! back, or move the primary card to the Mac's NAT or a bridge. The choice is kept in the VM's workspace, so it holds
//! across restarts, restores and forks until `default` removes it. While the link is `off` the runner also refuses and
//! drops the vsock egress proxy; the guest agent (vsock) keeps working.

use anyhow::{Context, Result, bail};
use fluxvm_core::model::VmRecord;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, io::ErrorKind, path::Path};

/// Name of the override file in a VM's workspace.
pub const FILE: &str = "vz-network.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkLink {
    /// `default` (as configured), `off`, `nat` or `bridge`.
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<String>,
}

impl NetworkLink {
    /// Accepts `on` (= `default`), `default`, `off`, `nat` and `bridge` (which needs an interface name).
    pub fn parse(mode: &str, interface: Option<&str>) -> Result<Self> {
        let mode = match mode {
            "on" | "default" => "default",
            "off" => "off",
            "nat" => "nat",
            "bridge" => "bridge",
            other => bail!("network mode {other:?} is not one of on, off, nat, bridge"),
        };
        let interface = interface.filter(|s| !s.is_empty());
        match (mode, interface) {
            ("bridge", None) => bail!("network mode bridge needs an interface, for example en0"),
            ("bridge", Some(i))
                if i.len() > 15 || !i.chars().all(|c| c.is_ascii_alphanumeric()) =>
            {
                bail!("{i:?} is not a host interface name")
            }
            ("bridge", _) => {}
            (_, Some(_)) => bail!("an interface only applies to network mode bridge"),
            _ => {}
        }
        Ok(Self {
            mode: mode.into(),
            interface: interface.map(str::to_owned),
        })
    }

    fn request(&self) -> Value {
        let mut r = json!({"cmd": "network-set", "mode": self.mode});
        if let Some(i) = &self.interface {
            r["interface"] = json!(i);
        }
        r
    }
}

/// The override stored for this VM; `None` when it runs as configured. A damaged file is an error, so a machine that was
/// cut off never comes back connected by accident.
pub fn stored(workspace: &Path) -> Result<Option<NetworkLink>> {
    let path = workspace.join(FILE);
    let raw = match fs::read(&path) {
        Ok(r) => r,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let link: NetworkLink = serde_json::from_slice(&raw)
        .with_context(|| format!("{} is damaged; fix or delete it", path.display()))?;
    NetworkLink::parse(&link.mode, link.interface.as_deref()).map(Some)
}

pub fn store(workspace: &Path, link: &NetworkLink) -> Result<()> {
    let path = workspace.join(FILE);
    if link.mode == "default" {
        return match fs::remove_file(&path) {
            Err(e) if e.kind() != ErrorKind::NotFound => {
                Err(e).with_context(|| format!("removing {}", path.display()))
            }
            _ => Ok(()),
        };
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec(link)?)
        .with_context(|| format!("writing {}", tmp.display()))?;
    fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display()))
}

async fn call(vm: &VmRecord, request: Value) -> Result<Value> {
    let socket = vm
        .control_socket
        .as_deref()
        .context("VM has no runner control socket recorded")?;
    let reply = crate::control_call_with(socket, request).await?;
    if !reply.ok() {
        bail!(
            "runner refused the network change: {}",
            reply.error().unwrap_or("unknown error")
        );
    }
    Ok(reply.0)
}

/// Applies `link` to the machine whose runner listens on `control_socket`, without storing it.
pub(crate) async fn set(control_socket: &Path, link: &NetworkLink) -> Result<()> {
    let reply = crate::control_call_with(control_socket, link.request()).await?;
    if !reply.ok() {
        bail!(
            "runner refused the network change: {}",
            reply.error().unwrap_or("unknown error")
        );
    }
    Ok(())
}

/// Applies `link` to a running VM.
pub async fn apply(vm: &VmRecord, link: &NetworkLink) -> Result<Value> {
    call(vm, link.request()).await
}

/// What the runner has attached right now.
pub async fn live_status(vm: &VmRecord) -> Result<Value> {
    call(vm, json!({"cmd": "network-status"})).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_modes() {
        assert_eq!(NetworkLink::parse("on", None).unwrap().mode, "default");
        assert_eq!(NetworkLink::parse("off", None).unwrap().mode, "off");
        let b = NetworkLink::parse("bridge", Some("en0")).unwrap();
        assert_eq!(b.request()["interface"], "en0");
        assert!(NetworkLink::parse("bridge", None).is_err());
        assert!(NetworkLink::parse("bridge", Some("en0; rm")).is_err());
        assert!(NetworkLink::parse("off", Some("en0")).is_err());
        assert!(NetworkLink::parse("wifi", None).is_err());
    }

    #[test]
    fn the_override_is_stored_and_removed() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(stored(d.path()).unwrap(), None);
        let off = NetworkLink::parse("off", None).unwrap();
        store(d.path(), &off).unwrap();
        assert_eq!(stored(d.path()).unwrap(), Some(off));
        store(d.path(), &NetworkLink::parse("on", None).unwrap()).unwrap();
        assert_eq!(stored(d.path()).unwrap(), None);
        store(d.path(), &NetworkLink::parse("on", None).unwrap()).unwrap();
    }

    #[test]
    fn a_damaged_override_is_an_error_not_a_connection() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join(FILE), b"{").unwrap();
        assert!(stored(d.path()).is_err());
    }

    #[test]
    fn swift_runner_handles_the_commands() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let main = fs::read_to_string(root.join("runner/Runner.swift")).unwrap();
        assert!(main.contains("case \"network-set\", \"network-status\""));
        assert!(main.contains("prepareNetworkMode(machine)"));
        assert!(main.contains("link.trackEgress(fd)"));
    }
}
