//! LAN exposure of a Mac-hosted cluster without bridged networking.
//!
//! Bridging and vmnet need Apple's restricted `com.apple.vm.networking`
//! entitlement, so instead a forwarder bound to ONE explicit LAN address
//! relays to the cluster's API forward (127.0.0.1:<api_port>) and chosen
//! service ports, announced over Bonjour with the built-in `dns-sd -R`.
//! Everything here is pure: it builds argv and plans; callers execute.
#![allow(dead_code)]

use anyhow::{Result, bail};
use std::net::IpAddr;

pub const SERVICE_TYPE: &str = "_fluxvm-kube._tcp";
pub const DAEMON_PORT: u16 = 7788;
pub const MAX_SERVICES: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanOptions {
    pub interface: String,
    pub bind_addr: IpAddr,
    pub api_port: u16,
    pub services: Vec<u16>,
    pub require_token: bool,
}

fn is_link_local(a: &IpAddr) -> bool {
    match a {
        IpAddr::V4(v) => v.is_link_local(),
        IpAddr::V6(v) => (v.segments()[0] & 0xffc0) == 0xfe80,
    }
}

/// Reject unsafe options. `link-local` addresses are refused (use a routable
/// LAN address of the interface).
pub fn validate(o: &LanOptions) -> Result<()> {
    if o.interface.trim().is_empty() {
        bail!("an explicit --interface is required (never all interfaces)");
    }
    if o.bind_addr.is_unspecified() {
        bail!("refusing to bind {}: choose one LAN interface address", o.bind_addr);
    }
    if o.bind_addr.is_loopback() {
        bail!("{} is loopback: nothing on the LAN could reach it", o.bind_addr);
    }
    if is_link_local(&o.bind_addr) {
        bail!("{} is link-local; pass the interface's routable address", o.bind_addr);
    }
    if o.services.len() > MAX_SERVICES {
        bail!("at most {MAX_SERVICES} service ports (got {})", o.services.len());
    }
    for p in std::iter::once(&o.api_port).chain(o.services.iter()) {
        if *p < 1024 {
            bail!("port {p} is privileged (<1024)");
        }
        if *p == DAEMON_PORT {
            bail!("port {DAEMON_PORT} is the fluxvm daemon's own port and is never exposed");
        }
    }
    if !o.services.is_empty() && !o.require_token {
        bail!("exposing service ports requires --require-token (they have no auth of their own)");
    }
    let mut s = o.services.clone();
    s.sort_unstable();
    s.dedup();
    if s.len() != o.services.len() || o.services.contains(&o.api_port) {
        bail!("duplicate ports in the exposure list");
    }
    Ok(())
}

/// argv for `dns-sd` (no shell). TXT carries only public facts.
pub fn dns_sd_args(o: &LanOptions, name: &str, fingerprint: &str) -> Vec<String> {
    vec![
        "-R".into(),
        name.into(),
        SERVICE_TYPE.into(),
        "local".into(),
        o.api_port.to_string(),
        format!("api_port={}", o.api_port),
        format!("cluster={name}"),
        format!("tls_fp={fingerprint}"),
    ]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Write a bearer token file with the given mode (0600).
    WriteTokenFile { path: String, mode: u32 },
    /// Install + start the forwarder LaunchAgent (argv, no shell).
    StartForwarder { label: String, argv: Vec<String> },
    /// Install + start the LaunchAgent running `dns-sd -R`.
    RegisterBonjour { label: String, argv: Vec<String> },
    /// Text for the operator to run on the other machine.
    Print(String),
    StopAgent { label: String },
    RemoveFile { path: String },
}

pub fn forwarder_label(name: &str) -> String {
    format!("dev.fluxvm.kube-lan.{name}")
}
pub fn bonjour_label(name: &str) -> String {
    format!("dev.fluxvm.kube-lan-bonjour.{name}")
}
pub fn token_path(name: &str) -> String {
    format!("~/.fluxvm/kube/{name}/lan.token")
}

/// Ordered, reversible plan; `teardown_plan` undoes it in reverse order.
pub fn plan_for(o: &LanOptions, name: &str, fingerprint: &str) -> Vec<Step> {
    let mut fwd = vec![
        "fluxctl".to_string(),
        "kube".into(),
        "lan".into(),
        "forward".into(),
        "--bind".into(),
        o.bind_addr.to_string(),
        "--to".into(),
        format!("127.0.0.1:{}", o.api_port),
        "--port".into(),
        o.api_port.to_string(),
    ];
    for s in &o.services {
        fwd.extend(["--service".into(), s.to_string()]);
    }
    let host = format!("{name}.local");
    let tok = token_path(name);
    vec![
        Step::WriteTokenFile { path: tok.clone(), mode: 0o600 },
        Step::StartForwarder { label: forwarder_label(name), argv: fwd },
        Step::RegisterBonjour {
            label: bonjour_label(name),
            argv: std::iter::once("dns-sd".to_string()).chain(dns_sd_args(o, name, fingerprint)).collect(),
        },
        Step::Print(format!(
            "kubectl --server https://{host}:{} --token-file {tok}",
            o.api_port
        )),
    ]
}

/// Convenience with an empty fingerprint placeholder.
pub fn plan(o: &LanOptions) -> Vec<Step> {
    plan_for(o, "CLUSTER", "FINGERPRINT")
}

pub fn teardown_plan(name: &str) -> Vec<Step> {
    vec![
        Step::StopAgent { label: bonjour_label(name) },
        Step::StopAgent { label: forwarder_label(name) },
        Step::RemoveFile { path: token_path(name) },
    ]
}

pub fn warnings(o: &LanOptions) -> Vec<String> {
    let mut w = vec![
        format!("Anyone on this LAN can reach {}:{}.", o.bind_addr, o.api_port),
        "The Kubernetes API needs a bearer token; copy the token file to the other machine over a trusted channel.".into(),
        "macOS may show a firewall prompt for fluxctl; allow incoming connections for it.".into(),
    ];
    if !o.services.is_empty() {
        w.push(format!(
            "{} extra service port(s) are exposed; keep them behind the token-checking relay.",
            o.services.len()
        ));
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok() -> LanOptions {
        LanOptions {
            interface: "en0".into(),
            bind_addr: "192.168.1.20".parse().unwrap(),
            api_port: 6443,
            services: vec![],
            require_token: true,
        }
    }
    fn bad(f: impl FnOnce(&mut LanOptions)) -> bool {
        let mut o = ok();
        f(&mut o);
        validate(&o).is_err()
    }

    #[test]
    fn valid_passes() {
        assert!(validate(&ok()).is_ok());
    }
    #[test]
    fn rejects_unspecified_loopback_linklocal() {
        assert!(bad(|o| o.bind_addr = "0.0.0.0".parse().unwrap()));
        assert!(bad(|o| o.bind_addr = "::".parse().unwrap()));
        assert!(bad(|o| o.bind_addr = "127.0.0.1".parse().unwrap()));
        assert!(bad(|o| o.bind_addr = "::1".parse().unwrap()));
        assert!(bad(|o| o.bind_addr = "169.254.1.2".parse().unwrap()));
        assert!(bad(|o| o.bind_addr = "fe80::1".parse().unwrap()));
    }
    #[test]
    fn rejects_empty_interface() {
        assert!(bad(|o| o.interface = " ".into()));
    }
    #[test]
    fn rejects_bad_ports() {
        assert!(bad(|o| o.api_port = 443));
        assert!(bad(|o| o.api_port = 7788));
        assert!(bad(|o| {
            o.services = vec![80];
        }));
        assert!(bad(|o| o.services = vec![7788]));
        assert!(bad(|o| o.services = vec![8080, 8080]));
        assert!(bad(|o| o.services = vec![6443]));
    }
    #[test]
    fn caps_services_and_requires_token() {
        assert!(bad(|o| o.services = (8000..8017).collect()));
        assert!(!bad(|o| o.services = (8000..8016).collect()));
        assert!(bad(|o| {
            o.services = vec![8080];
            o.require_token = false;
        }));
    }
    #[test]
    fn argv_and_txt_have_no_secret() {
        let a = dns_sd_args(&ok(), "dev", "AB:CD").join(" ");
        assert!(a.contains("tls_fp=AB:CD") && a.contains("api_port=6443") && a.contains("cluster=dev"));
        let l = a.to_lowercase();
        assert!(!l.contains("token") && !l.contains("secret") && !l.contains("bearer"));
        assert!(!a.contains(';') && !a.contains('|'));
    }
    #[test]
    fn plan_is_ordered_and_prints_command() {
        let p = plan_for(&ok(), "dev", "AB");
        assert!(matches!(p[0], Step::WriteTokenFile { mode: 0o600, .. }));
        assert!(matches!(p[1], Step::StartForwarder { .. }));
        assert!(matches!(p[2], Step::RegisterBonjour { .. }));
        match &p[3] {
            Step::Print(s) => assert!(s.starts_with("kubectl --server https://dev.local:6443 --token-file ")),
            _ => panic!(),
        }
        if let Step::StartForwarder { argv, .. } = &p[1] {
            assert!(argv.contains(&"192.168.1.20".to_string()));
            assert!(!argv.contains(&"0.0.0.0".to_string()));
        }
    }
    #[test]
    fn teardown_reverses_plan() {
        let t = teardown_plan("dev");
        assert_eq!(t[0], Step::StopAgent { label: bonjour_label("dev") });
        assert_eq!(t[1], Step::StopAgent { label: forwarder_label("dev") });
        assert!(matches!(t[2], Step::RemoveFile { .. }));
    }
    #[test]
    fn warnings_are_plain() {
        let w = warnings(&ok()).join(" ");
        assert!(w.contains("Anyone on this LAN") && w.contains("bearer token") && w.contains("firewall"));
    }
}
