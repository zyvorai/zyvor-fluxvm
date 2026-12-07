// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl kube lan forward`: open the cluster's API to other machines on one network, without bridged networking
//! (which needs Apple's restricted `com.apple.vm.networking` entitlement).
//!
//! It is a foreground TCP relay from ONE private address of ONE interface to the API forward on 127.0.0.1. TLS is not
//! terminated: the API server's own certificate and credentials protect it, so a peer without the cluster's kubeconfig
//! gets nothing. Only the API is relayed; Services have no authentication of their own (`kube share` opens one for a
//! limited time). Nothing is written to disk and no LaunchAgent is installed: Ctrl-C or `--minutes` ends it. Without
//! `--yes` it only prints the plan.

use crate::kube_host::{self, KubeOptions};
use crate::kube_share;
use anyhow::{Context, Result, bail};
use clap::Args;
use std::net::{IpAddr, SocketAddr};
use std::process::Stdio;
use std::time::Duration;
use tokio::net::TcpListener;

pub const SERVICE_TYPE: &str = "_fluxvm-kube._tcp";
const DAEMON_PORT: u16 = 7788;

#[derive(Args, Debug, Clone)]
pub struct ForwardArgs {
    /// The network interface to listen on, for example en0. Never all interfaces.
    #[arg(long, value_name = "IFACE")]
    pub interface: String,
    /// Which of that interface's private addresses to bind (default: its first private IPv4).
    #[arg(long, value_name = "IP")]
    pub bind: Option<IpAddr>,
    /// The port to listen on at that address (default: --api-port).
    #[arg(long)]
    pub port: Option<u16>,
    /// How long to stay open (1 to 480).
    #[arg(long, default_value_t = 60)]
    pub minutes: u64,
    /// Also announce it with Bonjour (`_fluxvm-kube._tcp`). The name is visible on every network this Mac is on.
    #[arg(long)]
    pub announce: bool,
    /// Print the plan and open nothing (also what happens without --yes).
    #[arg(long, conflicts_with = "yes")]
    pub dry_run: bool,
    /// Open it.
    #[arg(long, short = 'y')]
    pub yes: bool,
}

fn interface_ok(i: &str) -> bool {
    !i.is_empty()
        && i.len() <= 15
        && i.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
        && i.as_bytes()[0].is_ascii_alphanumeric()
}

/// A private IPv4 (RFC 1918) or unique-local IPv6 address: the only ones this binds.
pub fn bindable(a: &IpAddr) -> bool {
    match a {
        IpAddr::V4(v) => v.is_private(),
        IpAddr::V6(v) => (v.segments()[0] & 0xfe00) == 0xfc00,
    }
}

/// The addresses in `ifconfig IFACE` output (a zone suffix such as `%en0` is dropped).
pub fn parse_ifconfig(out: &str) -> Vec<IpAddr> {
    out.lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            matches!(f.next(), Some("inet" | "inet6")).then_some(())?;
            let a = f.next()?;
            a.split(['%', '/']).next()?.parse().ok()
        })
        .collect()
}

/// The address to bind, out of those the interface has.
pub fn choose(interface: &str, have: &[IpAddr], want: Option<IpAddr>) -> Result<IpAddr> {
    if let Some(w) = want {
        if !bindable(&w) {
            bail!(
                "refusing to bind {w}: only a private LAN address (never 0.0.0.0, loopback, link-local or a public address)"
            );
        }
        if !have.contains(&w) {
            bail!("{w} is not an address of {interface}");
        }
        return Ok(w);
    }
    have.iter()
        .find(|a| a.is_ipv4() && bindable(a))
        .copied()
        .with_context(|| format!("{interface} has no private IPv4 address (is it connected?)"))
}

pub fn check_ports(listen: u16, api: u16) -> Result<()> {
    for p in [listen, api] {
        if p < 1024 {
            bail!("port {p} is privileged (below 1024)");
        }
        if p == DAEMON_PORT {
            bail!("port {DAEMON_PORT} is the fluxvm daemon's own port and is never exposed");
        }
    }
    Ok(())
}

/// argv for `dns-sd` (no shell). The record carries only public facts.
pub fn dns_sd_args(cluster: &str, port: u16) -> Vec<String> {
    vec![
        "-R".into(),
        format!("fluxvm-{cluster}"),
        SERVICE_TYPE.into(),
        "local".into(),
        port.to_string(),
        format!("cluster={cluster}"),
    ]
}

/// The kubeconfig must point at the port being relayed, so that `--api-port` typos do not expose something else.
pub fn kubeconfig_matches(text: &str, api_port: u16) -> bool {
    text.lines()
        .any(|l| l.trim() == format!("server: https://127.0.0.1:{api_port}"))
}

pub fn render_plan(
    o: &KubeOptions,
    a: &ForwardArgs,
    bind: IpAddr,
    port: u16,
    kubeconfig: &std::path::Path,
) -> String {
    let at = SocketAddr::new(bind, port);
    let announce = if a.announce {
        format!(
            "  - announce it with: dns-sd {}\n",
            dns_sd_args(&o.name, port).join(" ")
        )
    } else {
        String::new()
    };
    format!(
        "Plan: open the API of cluster {name} to the network on {iface}\n  - listen on {at} and relay to 127.0.0.1:{api} (private-network peers only, at most 64 connections)\n{announce}  - stay open for {min} min or until Ctrl-C; nothing is written or installed\n\nWho can reach it: anyone on that network can connect to {at}. The API server still requires the cluster's\ncredentials. macOS may ask whether fluxctl may accept incoming connections.\n\nOn the other machine, with a copy of {kc} (it holds the cluster-admin key: move it over a\ntrusted channel and delete it when done):\n  kubectl --kubeconfig fluxvm-{name}.yaml --server https://{at} --tls-server-name 127.0.0.1 get nodes\n",
        name = o.name,
        iface = a.interface,
        api = o.api_port,
        min = a.minutes,
        kc = kubeconfig.display(),
    )
}

/// Every check, in the order a person would want to hear about them. Reads only.
fn prepare(
    o: &KubeOptions,
    a: &ForwardArgs,
    addresses: &[IpAddr],
) -> Result<(IpAddr, u16, String)> {
    if a.minutes == 0 || a.minutes > kube_share::MAX_MINUTES {
        bail!(
            "--minutes must be between 1 and {}",
            kube_share::MAX_MINUTES
        );
    }
    if !interface_ok(&a.interface) {
        bail!("--interface {:?} is not an interface name", a.interface);
    }
    let port = a.port.unwrap_or(o.api_port);
    check_ports(port, o.api_port)?;
    let kc = kube_host::home_kube(o)?;
    let text = std::fs::read_to_string(&kc).with_context(|| {
        format!(
            "no kubeconfig at {}; create the cluster with `fluxctl kube up --name {}`",
            kc.display(),
            o.name
        )
    })?;
    if !kubeconfig_matches(&text, o.api_port) {
        bail!(
            "{} does not point at 127.0.0.1:{}; pass the cluster's --api-port",
            kc.display(),
            o.api_port
        );
    }
    let bind = choose(&a.interface, addresses, a.bind)?;
    Ok((bind, port, render_plan(o, a, bind, port, &kc)))
}

/// `kube lan`, `kube share` and `kube host` read this Mac's network (ifconfig, scutil, ipconfig, Bonjour). On another system
/// they would fail with "running ifconfig: No such file or directory", so say what is true instead.
pub fn require_macos(os: &str, command: &str) -> Result<()> {
    if os == "macos" {
        return Ok(());
    }
    bail!(
        "`fluxctl {command}` works on a Mac only: it opens the cluster to other machines on the Mac's own network. On {os} the API is on 127.0.0.1 only, which is the safe default. To reach it from another machine, use an SSH tunnel (`ssh -L 6443:127.0.0.1:6443 THIS-HOST`) or add the address to the API certificate with `--tls-san` and forward the port yourself"
    )
}

fn interface_addresses(iface: &str) -> Result<Vec<IpAddr>> {
    if !interface_ok(iface) {
        bail!("--interface {iface:?} is not an interface name");
    }
    let o = std::process::Command::new("ifconfig")
        .arg(iface)
        .output()
        .context("running ifconfig")?;
    if !o.status.success() {
        bail!("no network interface named {iface}");
    }
    Ok(parse_ifconfig(&String::from_utf8_lossy(&o.stdout)))
}

pub async fn forward(o: &KubeOptions, a: &ForwardArgs) -> Result<()> {
    let (bind, port, plan) = prepare(o, a, &interface_addresses(&a.interface)?)?;
    print!("{plan}");
    if a.dry_run || !a.yes {
        println!("\nthis was only the plan. Run the same command with --yes to open it");
        return Ok(());
    }
    if !kube_host::api_answers(o.api_port) {
        bail!(
            "nothing answers on 127.0.0.1:{}; start the cluster with `fluxctl kube up --name {}`",
            o.api_port,
            o.name
        );
    }
    let listener = TcpListener::bind(SocketAddr::new(bind, port))
        .await
        .with_context(|| format!("could not listen on {bind} port {port}"))?;
    // Killed when this function returns, which every stop signal makes it do.
    let _announce = if a.announce {
        Some(
            tokio::process::Command::new("dns-sd")
                .args(dns_sd_args(&o.name, port))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .context("could not start dns-sd (it comes with macOS); run without --announce")?,
        )
    } else {
        None
    };
    println!("\nopen; Ctrl-C closes it");
    let minutes = a.minutes;
    let stop = async {
        tokio::select! {
            _ = kube_share::stop_signal() => {}
            _ = tokio::time::sleep(Duration::from_secs(minutes * 60)) => {}
        }
    };
    let (served, refused) = kube_share::relay(listener, o.api_port, stop).await;
    println!("closed: {served} connection(s) relayed, {refused} refused");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lan_commands_say_they_are_mac_only_elsewhere() {
        assert!(require_macos("macos", "kube lan forward").is_ok());
        let e = require_macos("linux", "kube lan forward")
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("Mac only") && e.contains("linux") && e.contains("ssh -L"),
            "{e}"
        );
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn args() -> ForwardArgs {
        ForwardArgs {
            interface: "en0".into(),
            bind: None,
            port: None,
            minutes: 60,
            announce: false,
            dry_run: false,
            yes: false,
        }
    }

    const IFCONFIG: &str = "en0: flags=8863<UP> mtu 1500\n\tether aa:bb:cc:dd:ee:ff\n\tinet6 fe80::1%en0 prefixlen 64 scopeid 0xb\n\tinet 192.168.1.20 netmask 0xffffff00 broadcast 192.168.1.255\n\tinet6 fd00::20 prefixlen 64\n";

    #[test]
    fn addresses_come_from_ifconfig_and_only_private_ones_are_bound() {
        let have = parse_ifconfig(IFCONFIG);
        assert_eq!(have, [ip("fe80::1"), ip("192.168.1.20"), ip("fd00::20")]);
        assert_eq!(choose("en0", &have, None).unwrap(), ip("192.168.1.20"));
        assert_eq!(
            choose("en0", &have, Some(ip("fd00::20"))).unwrap(),
            ip("fd00::20")
        );
        for bad in [
            "0.0.0.0",
            "::",
            "127.0.0.1",
            "::1",
            "169.254.1.1",
            "fe80::1",
            "8.8.8.8",
        ] {
            let e = choose("en0", &[ip(bad)], Some(ip(bad)))
                .unwrap_err()
                .to_string();
            assert!(e.contains("refusing to bind"), "{bad}: {e}");
        }
        assert!(choose("en0", &have, Some(ip("10.9.9.9"))).is_err());
        assert!(choose("en0", &[ip("8.8.8.8")], None).is_err());
    }

    #[test]
    fn ports_and_interface_names_are_checked() {
        assert!(check_ports(6443, 6443).is_ok());
        for (l, a) in [(443, 6443), (7788, 6443), (6443, 7788), (6443, 80)] {
            assert!(check_ports(l, a).is_err(), "{l} {a}");
        }
        for bad in ["", "-a", "en0;rm", "a b", "../x"] {
            assert!(!interface_ok(bad), "{bad}");
        }
        assert!(interface_ok("en0") && interface_ok("bridge100"));
    }

    #[test]
    fn the_plan_needs_the_clusters_kubeconfig_and_names_the_exposure() {
        let dir = tempfile::tempdir().unwrap();
        let kc = dir.path().join("k.yaml");
        let o = KubeOptions {
            name: "dev".into(),
            kubeconfig: Some(kc.clone()),
            ..KubeOptions::default()
        };
        let have = parse_ifconfig(IFCONFIG);
        let e = prepare(&o, &args(), &have).unwrap_err().to_string();
        assert!(e.contains("kube up --name dev"), "{e}");
        std::fs::write(&kc, "    server: https://127.0.0.1:7000\n").unwrap();
        assert!(
            prepare(&o, &args(), &have)
                .unwrap_err()
                .to_string()
                .contains("--api-port")
        );
        std::fs::write(
            &kc,
            format!("    server: https://127.0.0.1:{}\n", o.api_port),
        )
        .unwrap();
        let (bind, port, plan) = prepare(&o, &args(), &have).unwrap();
        assert_eq!((bind, port), (ip("192.168.1.20"), o.api_port));
        assert!(
            plan.contains("--tls-server-name 127.0.0.1") && plan.contains("anyone on that network")
        );
        assert!(!plan.contains("dns-sd"));
        let mut a = args();
        a.announce = true;
        assert!(
            prepare(&o, &a, &have)
                .unwrap()
                .2
                .contains("dns-sd -R fluxvm-dev")
        );
        a.minutes = 0;
        assert!(prepare(&o, &a, &have).is_err());
    }

    #[test]
    fn the_announcement_carries_no_secret() {
        let a = dns_sd_args("dev", 6443).join(" ").to_lowercase();
        assert_eq!(a, "-r fluxvm-dev _fluxvm-kube._tcp local 6443 cluster=dev");
    }
}
