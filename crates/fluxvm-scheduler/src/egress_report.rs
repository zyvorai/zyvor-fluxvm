// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! What is actually enforced on a guest's outbound traffic, as opposed to the QEMU egress policy that is stored for it.
//! Reporting only: nothing here programs or changes anything. A state is `isolated` only when that is certain.

use fluxvm_core::egress::{EgressMode, QemuEgressPolicy};
use fluxvm_core::model::{BackendKind, NetworkSpec, VmRecord};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EgressState {
    /// Nothing leaves.
    Isolated,
    /// Only listed destinations.
    Allowlist,
    /// Some destinations or ports are refused; the rest is reachable.
    Restricted,
    /// Everything is allowed and recorded.
    Recording,
    /// Nothing limits outbound traffic.
    Open,
    /// Not determined here. Do not treat the guest as isolated.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Enforced {
    pub state: EgressState,
    pub detail: String,
}

fn report(state: EgressState, detail: impl Into<String>) -> Enforced {
    Enforced {
        state,
        detail: detail.into(),
    }
}

/// Whether the QEMU egress policy is the kind of control that can apply to this VM at all. `host_filters` is true
/// on a Linux host whose dataplane is not `legacy`.
pub fn qemu_policy_applies(vm: &VmRecord, host_filters: bool) -> bool {
    vm.backend == BackendKind::Qemu && host_filters
}

/// `link` is the stored `vz` network link mode (`fluxctl network link`), `programmed` what was read back from the
/// kernel for a running QEMU VM.
pub fn enforced(
    vm: &VmRecord,
    running: bool,
    link: Option<&str>,
    programmed: Option<&QemuEgressPolicy>,
    host_filters: bool,
) -> Enforced {
    let out = base(vm, running, link, programmed, host_filters);
    // Anything that can give the guest a path the checks above do not see withdraws a claim of confinement.
    if matches!(out.state, EgressState::Isolated | EgressState::Allowlist)
        && let Some(why) = other_path(vm)
    {
        return report(EgressState::Unknown, why);
    }
    out
}

fn other_path(vm: &VmRecord) -> Option<&'static str> {
    let req = &vm.request;
    if !req.vfio_devices.is_empty() {
        return Some("a passed-through host device may give the guest a network of its own");
    }
    if !req.extra_args.is_empty() {
        return Some("extra VMM arguments may add a network device");
    }
    let apple = req
        .apple
        .as_ref()
        .filter(|_| vm.backend == BackendKind::Vz)?;
    if !apple.networks.is_empty() {
        return Some("another machine on a private network could relay its traffic");
    }
    if apple
        .vsock_services
        .iter()
        .any(|s| s.socket.is_some() || s.tcp.is_some())
    {
        return Some("a vsock service relays to a program on the host");
    }
    None
}

fn base(
    vm: &VmRecord,
    running: bool,
    link: Option<&str>,
    programmed: Option<&QemuEgressPolicy>,
    host_filters: bool,
) -> Enforced {
    use EgressState::*;
    let apple = vm.request.apple.as_ref();
    let vz = vm.backend == BackendKind::Vz;
    if vz {
        match link {
            Some("off") => return report(Isolated, "the machine's network link is switched off"),
            Some("off-unconfirmed") => {
                return report(
                    Unknown,
                    "the network link is saved as off, but the running machine has not confirmed it",
                );
            }
            Some("unreadable") => {
                return report(Unknown, "the stored network link setting could not be read");
            }
            Some("nat" | "bridge") => {
                return report(
                    Open,
                    "the network link was switched to unfiltered networking",
                );
            }
            _ => {}
        }
    }
    match &vm.request.network {
        NetworkSpec::None => {
            let listed = apple.is_some_and(|a| !a.egress_allow.is_empty())
                && matches!(vm.backend, BackendKind::Vz | BackendKind::Qemu);
            if listed {
                report(
                    Allowlist,
                    "no network card; a host proxy serves only the allowed host names",
                )
            } else {
                report(Isolated, "no network card")
            }
        }
        NetworkSpec::User { .. } if vz => {
            if let Some(u) = apple.and_then(|a| a.usernet.as_ref()) {
                let strict = !u.allow_cidrs.is_empty()
                    || !u.allow_cidrs6.is_empty()
                    || !u.dns_allow.is_empty();
                let limited = !u.allow_ports.is_empty()
                    || !u.deny_ports.is_empty()
                    || !u.deny_cidrs.is_empty()
                    || !u.deny_cidrs6.is_empty()
                    || !u.dns_deny.is_empty();
                if strict {
                    report(Allowlist, "the userspace gateway applies an allow-list")
                } else if limited {
                    report(
                        Restricted,
                        "the userspace gateway refuses the listed destinations; the rest is reachable",
                    )
                } else {
                    report(
                        Open,
                        if u.allow_private {
                            "the userspace gateway allows every destination"
                        } else {
                            "the userspace gateway allows public addresses and refuses private ranges"
                        },
                    )
                }
            } else if apple
                .and_then(|a| a.vmnet.as_ref())
                .is_some_and(|v| v.mode == fluxvm_core::model::AppleVmnetMode::HostOnly)
            {
                report(
                    Unknown,
                    "host-only network: what the host passes on is not known",
                )
            } else {
                report(Open, "Apple networking with no outbound filter")
            }
        }
        NetworkSpec::User { .. } if vm.backend == BackendKind::Qemu => match programmed {
            Some(p) if running => {
                let state = match p.mode {
                    EgressMode::Loopback => Isolated,
                    EgressMode::Allowlist => Allowlist,
                    EgressMode::Audit => Recording,
                    EgressMode::Open => Open,
                };
                report(state, "filter programmed on the QEMU process")
            }
            _ if !host_filters => report(Open, "this host does not filter outbound traffic"),
            _ if running => report(
                Unknown,
                "no filter could be read for this running machine; it may be unfiltered",
            ),
            _ => report(
                Unknown,
                "not running; the saved policy is programmed at the next start",
            ),
        },
        NetworkSpec::User { .. } => {
            report(Unknown, "user networking on this backend is not checked")
        }
        NetworkSpec::Tap { .. } | NetworkSpec::Macvtap { .. } => report(
            Unknown,
            "the guest has its own interface: the VM network policy governs it, not this egress policy",
        ),
    }
}

/// How many running machines are in each state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct StateCounts {
    pub isolated: usize,
    pub allowlist: usize,
    pub restricted: usize,
    pub recording: usize,
    pub open: usize,
    pub unknown: usize,
}

impl StateCounts {
    pub fn add(&mut self, s: EgressState) {
        *match s {
            EgressState::Isolated => &mut self.isolated,
            EgressState::Allowlist => &mut self.allowlist,
            EgressState::Restricted => &mut self.restricted,
            EgressState::Recording => &mut self.recording,
            EgressState::Open => &mut self.open,
            EgressState::Unknown => &mut self.unknown,
        } += 1;
    }
}

/// The node default next to what it actually covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NodeEnforced {
    /// False when this host cannot apply the node default at all.
    pub available: bool,
    pub detail: String,
    /// Running machines by what is enforced on each.
    pub machines: StateCounts,
}

#[cfg(test)]
mod tests {
    use super::*;
    use EgressState::*;
    use serde_json::{Value, json};

    fn vm(backend: &str, network: Value, apple: Value) -> VmRecord {
        let mut request =
            json!({"name": "m", "backend": backend, "image": "x", "network": network});
        if !apple.is_null() {
            request["apple"] = apple;
        }
        let request: fluxvm_core::model::CreateVmRequest = serde_json::from_value(request).unwrap();
        serde_json::from_value(json!({
            "id": uuid::Uuid::nil(), "name": "m", "backend": backend, "status": "running",
            "created_at": "2026-01-01T00:00:00Z", "workspace": "/w", "disk": "/d",
            "log_path": "/l", "request": request,
        }))
        .unwrap()
    }

    fn state(vm: &VmRecord) -> EgressState {
        enforced(vm, true, None, None, false).state
    }

    fn user() -> Value {
        json!({"mode": "user"})
    }

    fn none() -> Value {
        json!({"mode": "none"})
    }

    fn policy(mode: EgressMode) -> QemuEgressPolicy {
        QemuEgressPolicy {
            mode,
            rules: vec![],
        }
    }

    #[test]
    fn vz_nat_and_bridge_and_vmnet_are_not_isolated() {
        assert_eq!(state(&vm("vz", user(), Value::Null)), Open);
        assert_eq!(
            state(&vm("vz", user(), json!({"bridge_interface": "en0"}))),
            Open
        );
        assert_eq!(
            state(&vm(
                "vz",
                user(),
                json!({"vmnet": {"mode": "shared", "subnet": "192.168.77.0", "mask": "255.255.255.0"}})
            )),
            Open
        );
        assert_eq!(
            state(&vm(
                "vz",
                user(),
                json!({"vmnet": {"mode": "host-only", "subnet": "192.168.78.0", "mask": "255.255.255.0"}})
            )),
            Unknown
        );
    }

    #[test]
    fn vz_usernet_follows_its_own_policy() {
        let u = |v: Value| state(&vm("vz", user(), json!({"usernet": v})));
        assert_eq!(u(json!({})), Open);
        assert_eq!(u(json!({"allow_ports": [443]})), Restricted);
        assert_eq!(u(json!({"deny_cidrs": ["1.1.1.1/32"]})), Restricted);
        assert_eq!(u(json!({"allow_cidrs": ["1.1.1.1/32"]})), Allowlist);
        assert_eq!(u(json!({"dns_allow": ["example.com"]})), Allowlist);
    }

    #[test]
    fn no_card_is_isolated_or_the_allow_list() {
        for b in ["vz", "qemu", "cloud-hypervisor", "firecracker"] {
            assert_eq!(state(&vm(b, none(), Value::Null)), Isolated, "{b}");
        }
        let listed = json!({"egress_allow": ["pypi.org"]});
        assert_eq!(state(&vm("vz", none(), listed.clone())), Allowlist);
        assert_eq!(state(&vm("qemu", none(), listed)), Allowlist);
    }

    #[test]
    fn another_path_withdraws_the_claim() {
        let relay = json!({"vsock_services": [{"port": 5000, "tcp": "127.0.0.1:8000"}]});
        assert_eq!(state(&vm("vz", none(), relay)), Unknown);
        let net = json!({"networks": [{"name": "lab"}]});
        assert_eq!(state(&vm("vz", none(), net)), Unknown);
        let mut v = vm("qemu", none(), Value::Null);
        v.request.vfio_devices = vec!["0000:01:00.0".into()];
        assert_eq!(state(&v), Unknown);
    }

    #[test]
    fn vz_link_changes_are_reported() {
        let v = vm("vz", user(), Value::Null);
        assert_eq!(enforced(&v, true, Some("off"), None, false).state, Isolated);
        assert_eq!(
            enforced(&v, true, Some("off-unconfirmed"), None, false).state,
            Unknown
        );
        let v = vm("vz", none(), Value::Null);
        assert_eq!(enforced(&v, true, Some("nat"), None, false).state, Open);
    }

    #[test]
    fn qemu_user_mode_reports_what_is_programmed() {
        let v = vm("qemu", user(), Value::Null);
        for (mode, want) in [
            (EgressMode::Loopback, Isolated),
            (EgressMode::Allowlist, Allowlist),
            (EgressMode::Audit, Recording),
            (EgressMode::Open, Open),
        ] {
            assert_eq!(
                enforced(&v, true, None, Some(&policy(mode)), true).state,
                want
            );
        }
        assert_eq!(enforced(&v, true, None, None, true).state, Unknown);
        assert_eq!(enforced(&v, false, None, None, true).state, Unknown);
        // macOS or a legacy dataplane: nothing filters.
        assert_eq!(enforced(&v, true, None, None, false).state, Open);
        assert!(!qemu_policy_applies(&v, false));
        assert!(!qemu_policy_applies(&vm("vz", user(), Value::Null), true));
    }

    #[test]
    fn a_guest_with_its_own_interface_is_never_called_isolated() {
        let v = vm("qemu", json!({"mode": "tap"}), Value::Null);
        let p = policy(EgressMode::Loopback);
        assert_eq!(enforced(&v, true, None, Some(&p), true).state, Unknown);
    }
}
