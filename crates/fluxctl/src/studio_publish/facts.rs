// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Preflight: what this machine and (when reachable) its Kubernetes cluster look like. Read-only.

use super::{Ctx, Mode, ProxyKind, PublishArgs};
use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Os {
    LinuxSystemd,
    LinuxOther,
    Macos,
    Other,
}

#[derive(Clone, Debug)]
pub struct Consumer {
    pub name: String,
    pub source: String,
    /// `Some(true)`: known to carry a token. `Some(false)`: known not to. `None`: cannot tell.
    pub has_token: Option<bool>,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct GatewayInfo {
    pub namespace: String,
    pub name: String,
    pub class: String,
    pub ports: Vec<u16>,
}

#[derive(Clone, Debug)]
pub struct LbService {
    pub namespace: String,
    pub name: String,
    pub ports: Vec<u16>,
}

#[derive(Clone, Debug, Default)]
pub struct KubeFacts {
    /// (name, accepted)
    pub classes: Vec<(String, bool)>,
    pub gateways: Vec<GatewayInfo>,
    pub cert_manager: bool,
    pub lb_services: Vec<LbService>,
    pub consumers: Vec<Consumer>,
}

#[derive(Clone, Debug)]
#[allow(dead_code)] // kept for `studio status --json` and diagnostics
pub struct Facts {
    pub os: Os,
    pub distro: String,
    pub is_root: bool,
    pub config_path: String,
    pub config_raw: Option<String>,
    pub listen: String,
    pub loopback: bool,
    pub daemon_port: u16,
    pub users_file: String,
    pub users_count: usize,
    pub token_names: Vec<String>,
    pub auth_on: bool,
    pub trusted_proxy: bool,
    pub daemon_active: bool,
    pub vms_running: Option<u32>,
    pub session_login_enabled: Option<bool>,
    pub consumers: Vec<Consumer>,
    pub kube: Option<KubeFacts>,
    pub public_iface: Option<String>,
    /// Every interface the firewall rule covers (`--public-interface`, else the default route's).
    pub public_ifaces: Vec<String>,
    /// Other interfaces that carry an address and are not covered, for the plan to name (pod networks included:
    /// publish cannot tell them from a LAN).
    pub uncovered_ifaces: Vec<String>,
    /// macOS: the launchd jobs of [`crate::daemon_service::LABELS`] loaded in the console user's domain, and that user.
    pub mac_labels: Vec<String>,
    pub mac_uid: Option<u32>,
    pub public_ip: Option<String>,
    pub node_candidates: Vec<(String, String)>,
    pub socket_proxyd: Option<String>,
    pub nft: Option<String>,
    pub ufw_active: bool,
    pub proxies: Vec<ProxyKind>,
}

pub fn is_private_v4(ip: &str) -> bool {
    let o: Vec<u32> = ip.split('.').filter_map(|p| p.parse().ok()).collect();
    if o.len() != 4 {
        return true;
    }
    o[0] == 10
        || o[0] == 127
        || (o[0] == 172 && (16..32).contains(&o[1]))
        || (o[0] == 192 && o[1] == 168)
        || (o[0] == 169 && o[1] == 254)
        || (o[0] == 100 && (64..128).contains(&o[1]))
        || o[0] == 0
}

pub fn host_port(listen: &str) -> (String, u16) {
    match listen.rsplit_once(':') {
        Some((h, p)) => (
            h.trim_matches(['[', ']']).to_string(),
            p.parse().unwrap_or(7788),
        ),
        None => (listen.to_string(), 7788),
    }
}

pub fn loopback_host(h: &str) -> bool {
    h == "localhost" || h == "::1" || h.starts_with("127.")
}

/// Count of VMs reported as running by `GET /v1/vms` (an array or `{"vms": [...]}`).
pub fn parse_vm_count(body: &str) -> Option<u32> {
    let v: Value = serde_json::from_str(body).ok()?;
    let arr = match &v {
        Value::Array(a) => a.clone(),
        Value::Object(o) => o
            .get("vms")
            .or_else(|| o.get("items"))
            .and_then(|a| a.as_array())
            .cloned()?,
        _ => return None,
    };
    Some(
        arr.iter()
            .filter(|e| {
                let st = e
                    .get("state")
                    .or_else(|| e.get("status"))
                    .and_then(|s| s.as_str());
                st.is_none_or(|s| s.eq_ignore_ascii_case("running"))
            })
            .count() as u32,
    )
}

fn json(ctx: &Ctx, prog: &str, args: &[&str]) -> Option<Value> {
    let o = ctx.run.run(prog, args, None);
    if !o.ok() {
        return None;
    }
    serde_json::from_str(&o.stdout).ok()
}

fn ports_of(v: &Value, ptr: &str) -> Vec<u16> {
    v.pointer(ptr)
        .and_then(|p| p.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|p| p.get("port").and_then(|x| x.as_u64()))
                .map(|p| p as u16)
                .collect()
        })
        .unwrap_or_default()
}

fn kube_facts(ctx: &Ctx, daemon_port: u16, secret_name: &str) -> Option<KubeFacts> {
    let reach = ctx.run.run(
        "kubectl",
        &["get", "ns", "-o", "name", "--request-timeout=8s"],
        None,
    );
    if !reach.ok() {
        return None;
    }
    let mut k = KubeFacts::default();
    if let Some(v) = json(ctx, "kubectl", &["get", "gatewayclass", "-o", "json"]) {
        for i in v["items"].as_array().cloned().unwrap_or_default() {
            let accepted = i["status"]["conditions"]
                .as_array()
                .map(|c| {
                    c.iter()
                        .any(|c| c["type"] == "Accepted" && c["status"] == "True")
                })
                .unwrap_or(false);
            k.classes.push((
                i["metadata"]["name"].as_str().unwrap_or("").into(),
                accepted,
            ));
        }
    }
    if let Some(v) = json(ctx, "kubectl", &["get", "gateways", "-A", "-o", "json"]) {
        for i in v["items"].as_array().cloned().unwrap_or_default() {
            k.gateways.push(GatewayInfo {
                namespace: i["metadata"]["namespace"].as_str().unwrap_or("").into(),
                name: i["metadata"]["name"].as_str().unwrap_or("").into(),
                class: i["spec"]["gatewayClassName"].as_str().unwrap_or("").into(),
                ports: i["spec"]["listeners"]
                    .as_array()
                    .map(|l| {
                        l.iter()
                            .filter_map(|l| l["port"].as_u64())
                            .map(|p| p as u16)
                            .collect()
                    })
                    .unwrap_or_default(),
            });
        }
    }
    k.cert_manager = ctx
        .run
        .run(
            "kubectl",
            &["get", "crd", "certificates.cert-manager.io", "-o", "name"],
            None,
        )
        .ok();
    if let Some(v) = json(ctx, "kubectl", &["get", "svc", "-A", "-o", "json"]) {
        for i in v["items"].as_array().cloned().unwrap_or_default() {
            if i["spec"]["type"] == "LoadBalancer" {
                k.lb_services.push(LbService {
                    namespace: i["metadata"]["namespace"].as_str().unwrap_or("").into(),
                    name: i["metadata"]["name"].as_str().unwrap_or("").into(),
                    ports: ports_of(&i, "/spec/ports"),
                });
            }
        }
    }
    if let Some(v) = json(
        ctx,
        "kubectl",
        &[
            "get",
            "daemonsets,deployments,statefulsets",
            "-A",
            "-o",
            "json",
        ],
    ) {
        let needle = format!(":{daemon_port}");
        for i in v["items"].as_array().cloned().unwrap_or_default() {
            let name = i["metadata"]["name"].as_str().unwrap_or("");
            if name.starts_with("fluxvm-studio") {
                continue;
            }
            let tpl = i["spec"]["template"].to_string();
            if tpl.contains(&needle) {
                k.consumers.push(Consumer {
                    name: name.into(),
                    source: format!(
                        "{} {}/{}",
                        i["kind"].as_str().unwrap_or("workload"),
                        i["metadata"]["namespace"].as_str().unwrap_or(""),
                        name
                    ),
                    has_token: Some(
                        tpl.contains("secretKeyRef")
                            && tpl.contains(&format!("\"name\":\"{secret_name}\"")),
                    ),
                });
            }
        }
    }
    Some(k)
}

/// Process names from `ss -Htnp` lines that have a connection to the daemon port.
pub fn parse_ss_consumers(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    for l in text.lines() {
        let mut rest = l;
        let mut found = false;
        while let Some(i) = rest.find("((\"") {
            let r = &rest[i + 3..];
            if let Some(j) = r.find('"') {
                names.push(r[..j].to_string());
                found = true;
            }
            rest = &rest[i + 3..];
        }
        if !found && !l.trim().is_empty() {
            names.push("(unknown process)".into());
        }
    }
    names.sort();
    names.dedup();
    names
}

const SAFE_PROCS: &[&str] = &["fluxvm", "fluxctl", "ss", "curl", "sshd", "ssh"];

pub fn gather(ctx: &Ctx, args: &PublishArgs, config_path: &str) -> Facts {
    let uname = ctx.run.run("uname", &["-s"], None);
    let sysd = ctx.run.run("systemctl", &["--version"], None).ok();
    let os = if uname.stdout.trim() == "Darwin" {
        Os::Macos
    } else if uname.stdout.trim() == "Linux" {
        if sysd {
            Os::LinuxSystemd
        } else {
            Os::LinuxOther
        }
    } else {
        Os::Other
    };
    let distro = std::fs::read_to_string(ctx.p("/etc/os-release"))
        .ok()
        .and_then(|t| {
            let get = |k: &str| {
                t.lines()
                    .find_map(|l| l.strip_prefix(&format!("{k}=")))
                    .map(|v| v.trim_matches('"').to_string())
            };
            Some(format!(
                "{} {}",
                get("ID")?,
                get("VERSION_ID").unwrap_or_default()
            ))
        })
        .unwrap_or_else(|| "unknown".into());

    let config_raw = std::fs::read_to_string(ctx.p(config_path)).ok();
    let doc: toml::Table = config_raw
        .as_deref()
        .and_then(|r| r.parse().ok())
        .unwrap_or_default();
    let listen = doc
        .get("listen")
        .and_then(|v| v.as_str())
        .unwrap_or("127.0.0.1:7788")
        .to_string();
    let (lh, daemon_port) = host_port(&listen);
    let auth = doc.get("auth").and_then(|a| a.as_table());
    let users_file = auth
        .and_then(|a| a.get("users_file"))
        .and_then(|v| v.as_str())
        .map(|f| {
            if f.starts_with('/') {
                f.to_string()
            } else {
                let dir = config_path.rsplit_once('/').map(|x| x.0).unwrap_or("");
                format!("{dir}/{f}")
            }
        })
        .unwrap_or_else(|| {
            let dir = config_path.rsplit_once('/').map(|x| x.0).unwrap_or("");
            format!("{dir}/fluxvm-users.toml")
        });
    let file_users = std::fs::read_to_string(ctx.p(&users_file))
        .ok()
        .and_then(|t| t.parse::<toml::Table>().ok())
        .and_then(|t| t.get("users").and_then(|u| u.as_array()).map(|a| a.len()))
        .unwrap_or(0);
    let inline_users = auth
        .and_then(|a| a.get("users"))
        .and_then(|u| u.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let tokens: Vec<String> = auth
        .and_then(|a| a.get("tokens"))
        .and_then(|t| t.as_array())
        .map(|a| {
            a.iter()
                .map(|t| {
                    t.get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("")
                        .to_string()
                })
                .collect()
        })
        .unwrap_or_default();
    let require = auth
        .and_then(|a| a.get("require"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let trusted_proxy = auth
        .and_then(|a| a.get("trusted_proxy"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let users_count = file_users + inline_users;
    let auth_on = !tokens.is_empty() || users_count > 0 || require;

    // The console owner is root on a headless Mac (ssh only), so try the shell user's domain too.
    let mac_candidates = if os == Os::Macos {
        crate::daemon_service::candidate_uids(&*ctx.run)
    } else {
        Vec::new()
    };
    let (mac_uid, mac_labels): (Option<u32>, Vec<String>) = {
        let found = mac_candidates.iter().find_map(|u| {
            let l = crate::daemon_service::loaded_labels(&*ctx.run, *u);
            (!l.is_empty()).then_some((*u, l))
        });
        match found {
            Some((u, l)) => (Some(u), l.into_iter().map(String::from).collect()),
            None => (mac_candidates.first().copied(), Vec::new()),
        }
    };
    let daemon_active = match os {
        Os::LinuxSystemd => ctx
            .run
            .run("systemctl", &["is-active", "--quiet", "fluxvm"], None)
            .ok(),
        // Whichever launchd job runs the daemon (our own agent or Homebrew's), looked up, not assumed.
        Os::Macos => !mac_labels.is_empty(),
        _ => false,
    };

    let base = format!(
        "http://{}:{daemon_port}",
        if loopback_host(&lh) {
            lh.as_str()
        } else {
            "127.0.0.1"
        }
    );
    let session_login_enabled = ctx
        .curl(&format!("{base}/v1/auth/session"), &Default::default())
        .ok()
        .and_then(|r| serde_json::from_str::<Value>(&r.body).ok())
        .and_then(|v| v["login_enabled"].as_bool());
    let vms_running = ctx.vm_count(&base, args);

    let ss = ctx.run.run(
        "ss",
        &[
            "-Htnp",
            "state",
            "established",
            &format!("( dport = :{daemon_port} )"),
        ],
        None,
    );
    let kube = if args.no_kube {
        None
    } else {
        kube_facts(ctx, daemon_port, &args.secret_name())
    };
    let mut consumers: Vec<Consumer> = kube
        .as_ref()
        .map(|k| k.consumers.clone())
        .unwrap_or_default();
    if ss.ok() {
        for n in parse_ss_consumers(&ss.stdout) {
            if SAFE_PROCS.contains(&n.as_str()) {
                continue;
            }
            let prefix = n.split('-').next().unwrap_or(&n).to_string();
            let covered = consumers
                .iter()
                .any(|c| c.name.split('-').next() == Some(prefix.as_str()));
            if !covered {
                consumers.push(Consumer {
                    name: n,
                    source: "open connection (ss)".into(),
                    has_token: None,
                });
            }
        }
    }

    let route = json(ctx, "ip", &["-j", "route", "show", "default"]);
    let public_ifaces: Vec<String> = if args.public_interface.is_empty() {
        route
            .as_ref()
            .and_then(|r| r.get(0))
            .and_then(|r| r["dev"].as_str())
            .map(String::from)
            .into_iter()
            .collect()
    } else {
        let mut v = args.public_interface.clone();
        v.dedup();
        v
    };
    let public_iface = public_ifaces.first().cloned();
    // Interfaces that carry a non-link-local address: what the plan can name as "not covered".
    let uncovered_ifaces: Vec<String> = json(ctx, "ip", &["-j", "addr", "show"])
        .and_then(|v| {
            v.as_array().map(|a| {
                a.iter()
                    .filter(|i| {
                        i["addr_info"]
                            .as_array()
                            .is_some_and(|ai| ai.iter().any(|x| x["scope"] != "link"))
                    })
                    .filter_map(|i| i["ifname"].as_str())
                    .filter(|n| *n != "lo" && !public_ifaces.iter().any(|p| p == n))
                    .map(String::from)
                    .collect()
            })
        })
        .unwrap_or_default();
    let addr_of = |dev: &str| -> Option<String> {
        let v = json(ctx, "ip", &["-j", "-4", "addr", "show", "dev", dev])?;
        v.get(0)?["addr_info"]
            .as_array()?
            .iter()
            .find(|a| a["family"] == "inet")
            .and_then(|a| a["local"].as_str())
            .map(String::from)
    };
    let public_ip = public_iface
        .as_deref()
        .and_then(addr_of)
        .filter(|ip| !is_private_v4(ip));
    let node_candidates: Vec<(String, String)> = ["cilium_host", "cni0", "flannel.1", "docker0"]
        .iter()
        .filter_map(|d| addr_of(d).map(|a| (d.to_string(), a)))
        .collect();

    let socket_proxyd = [
        "/lib/systemd/systemd-socket-proxyd",
        "/usr/lib/systemd/systemd-socket-proxyd",
        "/usr/libexec/systemd/systemd-socket-proxyd",
    ]
    .iter()
    .find(|p| ctx.p(p).exists())
    .map(|p| p.to_string());
    let which = |n: &str| {
        let o = ctx.run.run("sh", &["-c", &format!("command -v {n}")], None);
        o.ok()
            .then(|| o.stdout.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    let nft = which("nft");
    let ufw_active = which("ufw").is_some()
        && ctx
            .run
            .run("ufw", &["status"], None)
            .stdout
            .contains("Status: active");
    let mut proxies = Vec::new();
    for (k, bin) in [(ProxyKind::Caddy, "caddy"), (ProxyKind::Nginx, "nginx")] {
        if which(bin).is_some() {
            proxies.push(k);
        }
    }
    let _ = Mode::Proxy;
    Facts {
        os,
        distro,
        is_root: ctx.is_root,
        config_path: config_path.into(),
        config_raw,
        loopback: loopback_host(&lh),
        listen,
        daemon_port,
        users_file,
        users_count,
        token_names: tokens,
        auth_on,
        trusted_proxy,
        daemon_active,
        vms_running,
        session_login_enabled,
        consumers,
        kube,
        public_iface,
        public_ifaces,
        uncovered_ifaces,
        mac_labels,
        mac_uid,
        public_ip,
        node_candidates,
        socket_proxyd,
        nft,
        ufw_active,
        proxies,
    }
}
