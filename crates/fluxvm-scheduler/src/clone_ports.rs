// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Host ports for a clone. A clone is created from its source's request, port forwards included; two VMs cannot listen
//! on one host port, so every forward of the clone moves to a port of its own. Without this the clone (which is started)
//! held the source's ports and the source failed to start with "Address already in use".

use anyhow::{Result, bail};
use fluxvm_core::model::{CreateVmRequest, NetworkSpec, VmRecord};
use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, UdpSocket};
use std::sync::Mutex;

/// A host port and whether it is a UDP one.
type Port = (bool, u16);

/// Ports picked for clones whose records do not exist yet, so two clones made at once do not pick the same one.
static RESERVED: Mutex<Vec<Port>> = Mutex::new(Vec::new());

/// Keeps a clone's ports reserved until its record names them (drop it after `create` returns).
#[derive(Debug, Default)]
pub(crate) struct Reservation(Vec<Port>);

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut held = RESERVED.lock().unwrap_or_else(|e| e.into_inner());
        held.retain(|p| !self.0.contains(p));
    }
}

fn is_udp(protocol: &str) -> bool {
    protocol.eq_ignore_ascii_case("udp")
}

/// Every host port a VM definition asks for, running or not: a stopped VM listens on it again when it starts.
fn ports_of(req: &CreateVmRequest) -> Vec<Port> {
    let mut out = Vec::new();
    if let NetworkSpec::User { forwards } = &req.network {
        out.extend(forwards.iter().map(|f| (is_udp(&f.protocol), f.host_port)));
    }
    if let Some(u) = req.apple.as_ref().and_then(|a| a.usernet.as_ref()) {
        out.extend(
            u.port_forwards
                .iter()
                .map(|f| (is_udp(&f.protocol), f.host_port)),
        );
    }
    out
}

/// True when this host can bind `port` on `addr`, on all interfaces and on loopback now.
pub(crate) fn host_port_free(addr: IpAddr, (udp, port): Port) -> bool {
    // All three: macOS lets a loopback and a wildcard listener share a port, so one probe alone would miss the other.
    [
        addr,
        Ipv4Addr::UNSPECIFIED.into(),
        Ipv4Addr::LOCALHOST.into(),
    ]
    .iter()
    .all(|a| {
        let at = SocketAddr::new(*a, port);
        if udp {
            UdpSocket::bind(at).is_ok()
        } else {
            TcpListener::bind(at).is_ok()
        }
    })
}

/// Gives every port forward in `req` (a clone's copy of its source's request) a host port that no VM in `existing`
/// asks for and nothing listens on: the first such port above the source's. Port 0 (pick at start) is left alone.
pub(crate) fn give_own_ports(
    req: &mut CreateVmRequest,
    existing: &[VmRecord],
    free: &dyn Fn(IpAddr, Port) -> bool,
) -> Result<Reservation> {
    let mut held = RESERVED.lock().unwrap_or_else(|e| e.into_inner());
    let mut taken: HashSet<Port> = existing.iter().flat_map(|v| ports_of(&v.request)).collect();
    taken.extend(ports_of(req));
    taken.extend(held.iter().copied());
    let mut picked = Vec::new();
    let mut pick = |udp: bool, old: u16, addr: Option<&str>, default: Ipv4Addr| -> Result<u16> {
        if old == 0 {
            return Ok(0);
        }
        let addr: IpAddr = addr.and_then(|a| a.parse().ok()).unwrap_or(default.into());
        // Never below 1024: an unprivileged daemon cannot bind there.
        let start = old.saturating_add(1).max(1024);
        let Some(port) = (start..=u16::MAX)
            .chain(1024..start)
            .find(|p| !taken.contains(&(udp, *p)) && free(addr, (udp, *p)))
        else {
            bail!("no free host port for the clone's forward of port {old}");
        };
        taken.insert((udp, port));
        picked.push((udp, port));
        tracing::info!(
            source_port = old,
            clone_port = port,
            udp,
            "clone forward gets its own host port"
        );
        Ok(port)
    };
    if let NetworkSpec::User { forwards } = &mut req.network {
        for f in forwards {
            // QEMU listens on all interfaces when no address is named.
            f.host_port = pick(
                is_udp(&f.protocol),
                f.host_port,
                f.host_addr.as_deref(),
                Ipv4Addr::UNSPECIFIED,
            )?;
        }
    }
    if let Some(u) = req.apple.as_mut().and_then(|a| a.usernet.as_mut()) {
        for f in &mut u.port_forwards {
            f.host_port = pick(
                is_udp(&f.protocol),
                f.host_port,
                f.host_addr.as_deref(),
                Ipv4Addr::LOCALHOST,
            )?;
        }
    }
    held.extend(picked.iter().copied());
    Ok(Reservation(picked))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request(forwards: serde_json::Value) -> CreateVmRequest {
        serde_json::from_value(json!({
            "name": "web", "backend": "qemu", "image": "/img",
            "network": {"mode": "user", "forwards": forwards},
        }))
        .unwrap()
    }

    fn ports(req: &CreateVmRequest) -> Vec<u16> {
        ports_of(req).into_iter().map(|(_, p)| p).collect()
    }

    #[test]
    fn a_clone_gets_ports_of_its_own_and_keeps_the_rest_of_each_forward() {
        let mut req = request(json!([
            {"host_port": 47722, "guest_port": 22, "host_addr": "127.0.0.1"},
            {"host_port": 47723, "guest_port": 80},
            {"host_port": 80, "guest_port": 8080},
            {"host_port": 0, "guest_port": 9},
        ]));
        // 47724 is busy on the host, 47725 and 47726 are what the two moves can have.
        let r = give_own_ports(&mut req, &[], &|_, (_, p)| p != 47724).unwrap();
        assert_eq!(ports(&req), [47725, 47726, 1024, 0]);
        let NetworkSpec::User { forwards } = &req.network else {
            panic!()
        };
        assert_eq!(forwards[0].host_addr.as_deref(), Some("127.0.0.1"));
        assert_eq!(forwards[0].guest_port, 22);
        assert!(forwards[0].is_loopback_ssh());
        assert_eq!(forwards[1].host_addr, None);
        drop(r);
    }

    #[test]
    fn concurrent_clones_do_not_pick_the_same_port() {
        let forwards = json!([{"host_port": 51000, "guest_port": 22}]);
        let (mut a, mut b) = (request(forwards.clone()), request(forwards));
        let first = give_own_ports(&mut a, &[], &|_, _| true).unwrap();
        let second = give_own_ports(&mut b, &[], &|_, _| true).unwrap();
        assert_ne!(ports(&a), ports(&b));
        drop((first, second));
    }

    #[test]
    fn usernet_forwards_move_too() {
        let mut req: CreateVmRequest = serde_json::from_value(json!({
            "name": "web", "backend": "vz", "image": "/img",
            "apple": {"usernet": {"port_forwards": [{"host_port": 52000, "guest_port": 22},
                                                     {"protocol": "udp", "host_port": 52000, "guest_port": 53}]}},
        }))
        .unwrap();
        let _r = give_own_ports(&mut req, &[], &|_, _| true).unwrap();
        assert_eq!(ports(&req), [52001, 52001], "TCP and UDP are separate");
    }

    #[test]
    fn a_listening_port_is_not_free() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let p = l.local_addr().unwrap().port();
        assert!(!host_port_free(Ipv4Addr::LOCALHOST.into(), (false, p)));
        assert!(!host_port_free(Ipv4Addr::UNSPECIFIED.into(), (false, p)));
    }
}
