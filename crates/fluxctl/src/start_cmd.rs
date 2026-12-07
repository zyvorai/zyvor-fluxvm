// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
//
//! `fluxctl quickstart`: one command from a fresh install to a Kubernetes cluster you can use.
//!
//! It adds no new machinery. It checks the computer, starts the daemon if nothing answers, runs `fluxctl kube up`, and says
//! in plain words what to type next. Every step prints what it is doing, and `--dry-run` prints them without doing any.

use std::{
    io::{Read, Write},
    net::{TcpStream, ToSocketAddrs},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};

/// What the user asked for.
pub struct Options {
    /// Cluster (VM) name; `None` keeps `kube up`'s default.
    pub name: Option<String>,
    /// Local port for the API; `None` keeps `kube up`'s default (6443).
    pub api_port: Option<u16>,
    pub dry_run: bool,
    /// Global flags that say where the daemon is (`--config`, `--listen`, `--state-dir`), passed on to child commands.
    pub global: Vec<String>,
    pub listen: String,
    pub state_dir: PathBuf,
}

/// The computer, as far as `start` cares.
pub struct Host {
    pub os: &'static str,
    pub arch: &'static str,
    pub has_kubectl: bool,
    pub has_kvm: bool,
    pub is_root: bool,
}

impl Host {
    fn detect() -> Self {
        Host {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            has_kubectl: on_path("kubectl"),
            has_kvm: Path::new("/dev/kvm").exists(),
            is_root: unsafe { libc::geteuid() } == 0,
        }
    }
}

/// `Err` is a plain-language reason `start` cannot work here; `Ok` carries warnings that do not stop it.
pub fn check_host(h: &Host) -> Result<Vec<String>, String> {
    let mut warnings = Vec::new();
    match (h.os, h.arch) {
        ("macos", "aarch64") => {}
        ("macos", _) => {
            return Err(
                "FluxVM runs virtual machines on Apple silicon Macs only (M1 or later). This is an Intel Mac.".into(),
            );
        }
        ("linux", _) => {
            if !h.has_kvm {
                return Err("This Linux computer has no /dev/kvm, so it cannot run virtual machines. Enable \
                            virtualization in the BIOS, or on a cloud server pick a type that allows nested virtualization."
                    .into());
            }
        }
        (os, _) => {
            return Err(format!(
                "{os} is not supported. FluxVM runs on Apple silicon macOS and on Linux."
            ));
        }
    }
    if !h.has_kubectl {
        warnings.push(format!(
            "kubectl is not installed. The cluster will still be created, but you need kubectl to use it: {}",
            kubectl_hint(h.os)
        ));
    }
    Ok(warnings)
}

pub fn kubectl_hint(os: &str) -> &'static str {
    if os == "macos" {
        "run `brew install kubectl`."
    } else {
        "see https://kubernetes.io/docs/tasks/tools/ ."
    }
}

/// `fluxctl kube up` with the user's global flags in front.
pub fn kube_up_args(o: &Options) -> Vec<String> {
    let mut a = o.global.clone();
    a.extend(["kube".into(), "up".into()]);
    if let Some(n) = &o.name {
        a.extend(["--name".into(), n.clone()]);
    }
    if let Some(p) = o.api_port {
        a.extend(["--api-port".into(), p.to_string()]);
    }
    a
}

/// `fluxctl serve` with the user's global flags in front.
pub fn serve_args(o: &Options) -> Vec<String> {
    let mut a = o.global.clone();
    a.push("serve".into());
    a
}

/// The address to probe: a wildcard listen address means "this computer".
pub fn probe_addr(listen: &str) -> String {
    listen
        .replace("0.0.0.0", "127.0.0.1")
        .replace("[::]", "[::1]")
}

/// Whether the response head of `GET /healthz` is a 200.
pub fn is_http_200(head: &str) -> bool {
    head.lines()
        .next()
        .is_some_and(|l| l.split_whitespace().nth(1) == Some("200"))
}

fn on_path(tool: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| {
        std::env::split_paths(&p).any(|d| {
            let f = d.join(tool);
            f.is_file()
        })
    })
}

fn daemon_answers(addr: &str) -> bool {
    let Some(sock) = addr.to_socket_addrs().ok().and_then(|mut i| i.next()) else {
        return false;
    };
    let Ok(mut s) = TcpStream::connect_timeout(&sock, Duration::from_secs(2)) else {
        return false;
    };
    let _ = s.set_read_timeout(Some(Duration::from_secs(3)));
    if s.write_all(
        format!("GET /healthz HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .is_err()
    {
        return false;
    }
    let mut buf = [0u8; 256];
    let n = s.read(&mut buf).unwrap_or(0);
    is_http_200(&String::from_utf8_lossy(&buf[..n]))
}

/// What to say when `kube up` failed. The usual causes differ, so name the ones a newcomer can fix by themselves.
pub fn cluster_failed_message(o: &Options) -> String {
    let port = o.api_port.unwrap_or(6443);
    let retry = match &o.name {
        Some(n) => format!("fluxctl quickstart --name {n}"),
        None => "fluxctl quickstart".to_owned(),
    };
    format!(
        "The cluster could not be created (see the message above). If it says port {port} is in use, run it again with another \
         port: `{retry} --api-port {}`. For anything else `fluxctl doctor` checks the computer and `fluxctl doctor --fix` applies the safe \
         fixes; then run `{retry}` again, it picks up where it stopped.",
        if port == 16443 { 26443 } else { 16443 }
    )
}

fn step(n: u8, text: &str) {
    println!("\n[{n}/4] {text}");
}

pub fn run(o: Options) -> Result<()> {
    let host = Host::detect();
    let exe = std::env::current_exe().context("cannot find the fluxctl program itself")?;
    let addr = probe_addr(&o.listen);

    step(1, "Checking this computer");
    let warnings = match check_host(&host) {
        Ok(w) => w,
        Err(why) => bail!("{why}"),
    };
    println!("  {} {} is supported.", host.os, host.arch);
    for w in &warnings {
        println!("  note: {w}");
    }

    step(2, "Making sure the FluxVM daemon is running");
    let up = daemon_answers(&addr);
    if up {
        println!("  The daemon already answers at {addr}.");
    } else if o.dry_run {
        println!("  Would start it: fluxctl {}", serve_args(&o).join(" "));
    } else if host.os == "linux" && !host.is_root {
        bail!(
            "The daemon is not running at {addr}, and on Linux it needs root to manage virtual machines. Start it first \
             (`sudo systemctl start fluxvm`, or `sudo fluxctl serve`), then run `fluxctl quickstart` again."
        );
    } else {
        std::fs::create_dir_all(&o.state_dir).ok();
        let log = o.state_dir.join("start-daemon.log");
        let out = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .with_context(|| format!("cannot write {}", log.display()))?;
        let err = out.try_clone()?;
        Command::new(&exe)
            .args(serve_args(&o))
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .spawn()
            .context("could not start `fluxctl serve`")?;
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(30) && !daemon_answers(&addr) {
            std::thread::sleep(Duration::from_millis(500));
        }
        if !daemon_answers(&addr) {
            bail!(
                "The daemon did not answer at {addr} within 30 seconds. Its log is {} . Run `fluxctl doctor` to see what is wrong.",
                log.display()
            );
        }
        println!(
            "  Started. It keeps running after this command ends; its log is {} .",
            log.display()
        );
    }

    step(
        3,
        "Creating the Kubernetes cluster (the first time this downloads and installs k3s; it takes a few minutes)",
    );
    if o.dry_run {
        println!("  Would run: fluxctl {}", kube_up_args(&o).join(" "));
    } else {
        let status = Command::new(&exe)
            .args(kube_up_args(&o))
            .status()
            .context("could not run `fluxctl kube up`")?;
        if !status.success() {
            bail!("{}", cluster_failed_message(&o));
        }
    }

    step(4, "Ready");
    if o.dry_run {
        println!("  Dry run: nothing was changed.");
    } else {
        println!("  Your cluster is running.");
    }
    println!("  See it:        kubectl get nodes");
    println!("  Run an app:    kubectl create deployment hello --image=nginx");
    println!("  Open the UI:   fluxctl dashboard");
    println!("  Health check:  fluxctl kube doctor");
    println!("  Stop it:       fluxctl kube down");
    if !host.has_kubectl {
        println!("  First install kubectl: {}", kubectl_hint(host.os));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(os: &'static str, arch: &'static str) -> Host {
        Host {
            os,
            arch,
            has_kubectl: true,
            has_kvm: true,
            is_root: false,
        }
    }

    fn opts(name: Option<&str>) -> Options {
        Options {
            name: name.map(str::to_owned),
            api_port: None,
            dry_run: false,
            global: vec!["--listen".into(), "127.0.0.1:7790".into()],
            listen: "127.0.0.1:7790".into(),
            state_dir: PathBuf::from("/tmp/x"),
        }
    }

    #[test]
    fn apple_silicon_and_linux_with_kvm_pass() {
        assert!(check_host(&host("macos", "aarch64")).unwrap().is_empty());
        assert!(check_host(&host("linux", "x86_64")).unwrap().is_empty());
    }

    #[test]
    fn an_intel_mac_is_refused_in_plain_words() {
        let e = check_host(&host("macos", "x86_64")).unwrap_err();
        assert!(e.contains("Apple silicon"), "{e}");
    }

    #[test]
    fn linux_without_kvm_is_refused() {
        let mut h = host("linux", "x86_64");
        h.has_kvm = false;
        assert!(check_host(&h).unwrap_err().contains("/dev/kvm"));
    }

    #[test]
    fn other_systems_are_refused() {
        assert!(check_host(&host("windows", "x86_64")).is_err());
    }

    #[test]
    fn a_missing_kubectl_is_a_warning_with_the_right_install_hint() {
        let mut h = host("macos", "aarch64");
        h.has_kubectl = false;
        let w = check_host(&h).unwrap();
        assert_eq!(w.len(), 1);
        assert!(w[0].contains("brew install kubectl"), "{w:?}");
    }

    #[test]
    fn child_commands_carry_the_global_flags_and_the_name() {
        assert_eq!(
            kube_up_args(&opts(Some("dev"))),
            ["--listen", "127.0.0.1:7790", "kube", "up", "--name", "dev"]
        );
        assert_eq!(
            kube_up_args(&opts(None)),
            ["--listen", "127.0.0.1:7790", "kube", "up"]
        );
        assert_eq!(
            serve_args(&opts(None)),
            ["--listen", "127.0.0.1:7790", "serve"]
        );
    }

    #[test]
    fn the_api_port_is_passed_to_kube_up_only_when_given() {
        let mut o = opts(Some("dev"));
        assert!(!kube_up_args(&o).contains(&"--api-port".to_owned()));
        o.api_port = Some(16443);
        assert_eq!(
            kube_up_args(&o),
            [
                "--listen",
                "127.0.0.1:7790",
                "kube",
                "up",
                "--name",
                "dev",
                "--api-port",
                "16443"
            ]
        );
    }

    #[test]
    fn a_failed_cluster_names_the_port_fix_and_no_stale_advice() {
        let m = cluster_failed_message(&opts(Some("dev")));
        assert!(
            m.contains("--api-port 16443") && m.contains("quickstart --name dev"),
            "{m}"
        );
        let mut o = opts(None);
        o.api_port = Some(16443);
        assert!(cluster_failed_message(&o).contains("--api-port 26443"));
    }

    #[test]
    fn a_wildcard_listen_address_is_probed_on_loopback() {
        assert_eq!(probe_addr("0.0.0.0:7788"), "127.0.0.1:7788");
        assert_eq!(probe_addr("[::]:7788"), "[::1]:7788");
        assert_eq!(probe_addr("127.0.0.1:7788"), "127.0.0.1:7788");
    }

    #[test]
    fn only_a_200_counts_as_a_healthy_daemon() {
        assert!(is_http_200("HTTP/1.1 200 OK\r\ncontent-length: 2\r\n"));
        assert!(!is_http_200("HTTP/1.1 503 Service Unavailable\r\n"));
        assert!(!is_http_200(""));
    }

    #[test]
    fn nothing_listening_means_the_daemon_is_down() {
        // Port 1 on loopback is never a FluxVM daemon.
        assert!(!daemon_answers("127.0.0.1:1"));
    }
}
