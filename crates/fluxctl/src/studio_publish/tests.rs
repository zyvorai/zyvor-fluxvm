// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Tests for `studio publish`: a stateful fake host (systemctl, kubectl, curl, ip, ...) over a fixture tree. Nothing
//! here starts a daemon, touches a cluster or writes outside a temp directory.

use super::apply::publish;
use super::runner::{Out, Runner};
use super::status::{status, unpublish};
use super::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::os::unix::fs::PermissionsExt as _;

const NOW: i64 = 1_800_000_000;
const PASSWORD: &str = "correct horse battery staple";

#[derive(Clone, PartialEq)]
enum GwBehavior {
    Programmed,
    PortUnavailable(u16),
    NeverReady,
}

struct H {
    uname: String,
    systemd: bool,
    active: HashSet<String>,
    enabled: HashSet<String>,
    kube_up: bool,
    kube: BTreeMap<(String, String, String), Value>,
    classes: Vec<(String, bool)>,
    gateways: Vec<(String, String, String, Vec<u16>)>,
    lb: Vec<(String, String, Vec<u16>)>,
    workloads: Vec<Value>,
    namespaces: HashSet<String>,
    cert_manager: bool,
    addrs: HashMap<String, String>,
    default_dev: Option<String>,
    which: HashSet<String>,
    ss: String,
    vms: u32,
    daemon_cfg: Option<String>,
    unhealthy_with_trusted_proxy: bool,
    killmode: String,
    gw: GwBehavior,
    public_port_open: bool,
    cert_days_left: i64,
    root: PathBuf,
    /// macOS: launchd labels loaded for the console user, and who that user is.
    launchd: HashSet<String>,
    console_uid: u32,
    /// Extra interfaces (name, address) the host has that are not named by `addrs` helpers: LAN, VPN.
    extra_ifaces: Vec<(String, String)>,
}

#[derive(Clone)]
struct FakeHost {
    h: Rc<RefCell<H>>,
    log: Rc<RefCell<Vec<String>>>,
}

fn okj(v: Value) -> Out {
    Out::success(&v.to_string())
}

impl H {
    fn cfg_table(&self) -> toml::Table {
        self.daemon_cfg
            .as_deref()
            .and_then(|c| c.parse().ok())
            .unwrap_or_default()
    }
    fn users_count(&self) -> (bool, usize) {
        let t = self.cfg_table();
        let auth = t.get("auth").and_then(|a| a.as_table());
        let uf = auth
            .and_then(|a| a.get("users_file"))
            .and_then(|v| v.as_str())
            .map(String::from);
        let n = uf
            .as_ref()
            .and_then(|f| std::fs::read_to_string(self.root.join(f.trim_start_matches('/'))).ok())
            .and_then(|t| t.parse::<toml::Table>().ok())
            .and_then(|t| t.get("users").and_then(|u| u.as_array()).map(|a| a.len()))
            .unwrap_or(0);
        (uf.is_some(), n)
    }
    fn tokens(&self) -> Vec<String> {
        self.cfg_table()
            .get("auth")
            .and_then(|a| a.get("tokens"))
            .and_then(|t| t.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|t| t.get("token").and_then(|v| v.as_str()).map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    }
    fn healthy(&self) -> bool {
        let Some(c) = &self.daemon_cfg else {
            return false;
        };
        !(self.unhealthy_with_trusted_proxy && c.contains("trusted_proxy"))
    }
    fn gw_status(&self, kind_port: u16) -> Value {
        match &self.gw {
            GwBehavior::Programmed => {
                json!({"conditions":[{"type":"Accepted","status":"True"},{"type":"Programmed","status":"True"}]})
            }
            GwBehavior::PortUnavailable(p) => json!({
                "conditions":[{"type":"Accepted","status":"True"},{"type":"Programmed","status":"False","reason":"Invalid"}],
                "listeners":[{"name":"https","conditions":[{"type":"Programmed","status":"False","reason":"PortUnavailable","message":format!("listen tcp 0.0.0.0:{p}: address already in use (listener port {kind_port})")}]}]
            }),
            GwBehavior::NeverReady => json!({"conditions":[{"type":"Accepted","status":"True"}]}),
        }
    }
}

fn api_kind(k: &str) -> &'static str {
    match k {
        "Service" => "service",
        "EndpointSlice" => "endpointslice",
        "Gateway" => "gateway",
        "HTTPRoute" => "httproute",
        "Secret" => "secret",
        "Namespace" => "namespace",
        "Certificate" => "certificate",
        _ => "other",
    }
}

#[allow(clippy::collapsible_if)]
impl Runner for FakeHost {
    fn run(&self, prog: &str, args: &[&str], stdin: Option<&[u8]>) -> Out {
        let line = format!("{prog} {}", args.join(" "));
        self.log.borrow_mut().push(match stdin {
            Some(d) => format!("{line} <stdin {}B>", d.len()),
            None => line.clone(),
        });
        let mut h = self.h.borrow_mut();
        let a = args;
        match prog {
            "uname" => Out::success(&format!("{}\n", h.uname)),
            "systemctl" => match a {
                ["--version"] => {
                    if h.systemd {
                        Out::success("systemd 257")
                    } else {
                        Out::fail(127, "")
                    }
                }
                ["is-active", "--quiet", u] => {
                    if h.active.contains(*u) {
                        Out::success("")
                    } else {
                        Out::fail(3, "")
                    }
                }
                ["is-enabled", "--quiet", u] => {
                    if h.enabled.contains(*u) {
                        Out::success("")
                    } else {
                        Out::fail(1, "")
                    }
                }
                ["enable", "--now", u] => {
                    h.active.insert(u.to_string());
                    h.enabled.insert(u.to_string());
                    Out::success("")
                }
                ["disable", "--now", u] => {
                    h.active.remove(*u);
                    h.enabled.remove(*u);
                    Out::success("")
                }
                ["restart", "fluxvm"] => {
                    let p = h.root.join("etc/fluxvm.toml");
                    h.daemon_cfg = std::fs::read_to_string(p).ok();
                    h.active.insert("fluxvm".into());
                    Out::success("")
                }
                ["show", "fluxvm", "-p", "KillMode"] => {
                    Out::success(&format!("KillMode={}\n", h.killmode))
                }
                _ => Out::success(""),
            },
            "stat" => Out::success(&format!("{}\n", h.console_uid)),
            "ip" if a == ["-j", "addr", "show"] => {
                let mut names: Vec<_> = h
                    .addrs
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                names.extend(h.extra_ifaces.iter().cloned());
                names.sort();
                let mut all = vec![
                    json!({"ifname":"lo","addr_info":[{"family":"inet","local":"127.0.0.1","scope":"host"}]}),
                ];
                for (n, ip) in names {
                    all.push(json!({"ifname":n,"addr_info":[{"family":"inet","local":ip,"scope":"global"},{"family":"inet6","local":"fe80::1","scope":"link"}]}));
                }
                // A veth with only a link-local address is a pod's port, not a network.
                all.push(json!({"ifname":"lxc123","addr_info":[{"family":"inet6","local":"fe80::2","scope":"link"}]}));
                okj(json!(all))
            }
            "ip" => {
                let j = if a.contains(&"route") {
                    match &h.default_dev {
                        Some(d) => json!([{"dst":"default","dev":d}]),
                        None => json!([]),
                    }
                } else {
                    let dev = a.last().unwrap();
                    match h.addrs.get(*dev) {
                        Some(ip) => {
                            json!([{"ifname":dev,"addr_info":[{"family":"inet","local":ip,"prefixlen":24}]}])
                        }
                        None => return Out::fail(1, "Device does not exist"),
                    }
                };
                okj(j)
            }
            "sh" => {
                let name = a[1].trim_start_matches("command -v ");
                if h.which.contains(name) {
                    Out::success(&format!("/usr/sbin/{name}\n"))
                } else {
                    Out::fail(1, "")
                }
            }
            "ufw" => Out::success("Status: inactive\n"),
            "ss" => Out::success(&h.ss),
            "openssl" => {
                let secs: i64 = a.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
                if h.cert_days_left * 86400 > secs {
                    Out::success("Certificate will not expire")
                } else {
                    Out::fail(1, "Certificate will expire")
                }
            }
            "launchctl" => match a {
                ["print", t] => {
                    let loaded = h
                        .launchd
                        .iter()
                        .any(|l| *t == format!("gui/{}/{l}", h.console_uid));
                    if loaded {
                        Out::success("state = running\n")
                    } else {
                        Out::fail(113, "Could not find service")
                    }
                }
                _ => Out::success(""),
            },
            "nft" | "nginx" | "caddy" => Out::success(""),
            "curl" => {
                let url = a.last().unwrap().to_string();
                let tok = stdin
                    .map(|d| String::from_utf8_lossy(d).into_owned())
                    .unwrap_or_default();
                let resp = |code: u16, hdr: &str, body: &str| {
                    Out::success(&format!("HTTP/1.1 {code} X\r\n{hdr}\r\n{body}"))
                };
                let path = url.split_once("://").map(|x| x.1).unwrap_or("");
                if path.starts_with("127.0.0.1:7788/") {
                    let rest = &path["127.0.0.1:7788".len()..];
                    if h.daemon_cfg.is_none() {
                        return Out::fail(7, "refused");
                    }
                    let (has_login, nusers) = h.users_count();
                    let auth_on = !h.tokens().is_empty() || nusers > 0;
                    return match rest {
                        "/healthz" => if h.healthy() { resp(200, "", "ok") } else { resp(500, "", "bad") },
                        "/v1/auth/session" => resp(200, "", &json!({"login_enabled": has_login && nusers > 0, "setup_required": has_login && nusers == 0}).to_string()),
                        "/v1/vms" => {
                            let valid = h.tokens().iter().any(|t| tok.contains(&format!("Bearer {t}")));
                            if auth_on && !valid {
                                resp(401, "", "{}")
                            } else {
                                resp(200, "", &json!((0..h.vms).map(|_| json!({"state":"running"})).collect::<Vec<_>>()).to_string())
                            }
                        }
                        _ => resp(404, "", ""),
                    };
                }
                if path.contains(":7788/") {
                    return if h.public_port_open {
                        resp(200, "", "ok")
                    } else {
                        Out::fail(7, "refused")
                    };
                }
                let published =
                    h.kube.keys().any(|k| k.0 == "gateway") || h.kube.is_empty() && false;
                if url.starts_with("https://") && url.ends_with("/console/login.html") {
                    return if published || h.uname == "Darwin" || h.kube.is_empty() {
                        resp(
                            200,
                            "Content-Security-Policy: default-src \'self\'\r\n",
                            "<html>login</html>",
                        )
                    } else {
                        Out::fail(7, "refused")
                    };
                }
                if url.starts_with("http://") {
                    return Out::fail(52, "empty reply");
                }
                resp(404, "", "")
            }
            "kubectl" => {
                if !h.kube_up {
                    return Out::fail(1, "connection refused");
                }
                let ns = a
                    .iter()
                    .position(|x| *x == "-n")
                    .map(|i| a[i + 1].to_string())
                    .unwrap_or_default();
                match a {
                    ["get", "ns", ..] => Out::success("namespace/default\n"),
                    ["get", "gatewayclass", ..] => okj(
                        json!({"items": h.classes.iter().map(|(n, ok)| json!({"metadata":{"name":n},"status":{"conditions":[{"type":"Accepted","status": if *ok {"True"} else {"False"}}]}})).collect::<Vec<_>>()}),
                    ),
                    ["get", "gateways", "-A", ..] => {
                        let mut items: Vec<Value> = h.gateways.iter().map(|(n, name, class, ports)| json!({"metadata":{"namespace":n,"name":name},"spec":{"gatewayClassName":class,"listeners":ports.iter().map(|p| json!({"port":p})).collect::<Vec<_>>()}})).collect();
                        for ((k, n, name), v) in &h.kube {
                            if k == "gateway" {
                                items.push(json!({"metadata":{"namespace":n,"name":name},"spec":v["spec"]}));
                            }
                        }
                        okj(json!({"items": items}))
                    }
                    ["get", "crd", ..] => {
                        if h.cert_manager {
                            Out::success("crd/x")
                        } else {
                            Out::fail(1, "NotFound")
                        }
                    }
                    ["get", "svc", "-A", ..] => okj(
                        json!({"items": h.lb.iter().map(|(n, name, ports)| json!({"metadata":{"namespace":n,"name":name},"spec":{"type":"LoadBalancer","ports":ports.iter().map(|p| json!({"port":p})).collect::<Vec<_>>()}})).collect::<Vec<_>>()}),
                    ),
                    ["get", "daemonsets,deployments,statefulsets", ..] => {
                        okj(json!({"items": h.workloads}))
                    }
                    [
                        "get",
                        "all,cm,secret,gateway,httproute,endpointslice",
                        "-n",
                        n,
                        ..,
                    ] => {
                        let names: Vec<String> = h
                            .kube
                            .keys()
                            .filter(|k| &k.1 == n)
                            .map(|k| format!("{}/{}", k.0, k.2))
                            .collect();
                        Out::success(&format!("{}\n", names.join("\n")))
                    }
                    ["get", kind, name, ..] => {
                        if *kind == "service" && ns != "fluxvm-system" {
                            if let Some((n, s, ports)) =
                                h.lb.iter().find(|l| l.0 == ns && l.1 == *name)
                            {
                                let _ = (n, s);
                                return okj(
                                    json!({"metadata":{"namespace":ns,"name":name},"spec":{"type":"LoadBalancer","ports":ports.iter().map(|p| json!({"port":p,"name":if *p==9443 {"fluxvm-studio"} else {"x"}})).collect::<Vec<_>>()}}),
                                );
                            }
                        }
                        if *kind == "namespace" {
                            return if h.namespaces.contains(*name)
                                || h.kube.contains_key(&(
                                    "namespace".into(),
                                    String::new(),
                                    name.to_string(),
                                )) {
                                okj(json!({"metadata":{"name":name}}))
                            } else {
                                Out::fail(1, "NotFound")
                            };
                        }
                        match h
                            .kube
                            .get(&(kind.to_string(), ns.clone(), name.to_string()))
                        {
                            Some(v) => okj(v.clone()),
                            None => Out::fail(1, "NotFound"),
                        }
                    }
                    ["apply", "-f", "-"] => {
                        let v: Value = serde_yaml::from_slice(stdin.unwrap()).unwrap();
                        let kind = api_kind(v["kind"].as_str().unwrap_or(""));
                        let ns = v["metadata"]["namespace"]
                            .as_str()
                            .unwrap_or("")
                            .to_string();
                        let name = v["metadata"]["name"].as_str().unwrap().to_string();
                        let mut v = v;
                        if kind == "gateway" {
                            let p = v["spec"]["listeners"][0]["port"].as_u64().unwrap_or(0) as u16;
                            v["status"] = h.gw_status(p);
                        }
                        if kind == "namespace" {
                            h.namespaces.insert(name.clone());
                        }
                        h.kube.insert((kind.into(), ns, name), v);
                        Out::success("configured")
                    }
                    ["delete", kind, name, rest @ ..] => {
                        let ns = rest
                            .iter()
                            .position(|x| *x == "-n")
                            .map(|i| rest[i + 1].to_string())
                            .unwrap_or_default();
                        h.kube.remove(&(kind.to_string(), ns, name.to_string()));
                        if *kind == "namespace" {
                            h.namespaces.remove(*name);
                        }
                        Out::success("deleted")
                    }
                    ["-n", ns, "patch", "service", name, "--type=json", "-p", p] => {
                        let ops: Value = serde_json::from_str(p).unwrap();
                        if let Some(l) = h.lb.iter_mut().find(|l| l.0 == *ns && l.1 == *name) {
                            match ops[0]["op"].as_str() {
                                Some("add") => {
                                    l.2.push(ops[0]["value"]["port"].as_u64().unwrap() as u16)
                                }
                                _ => {
                                    let i: usize = ops[0]["path"]
                                        .as_str()
                                        .unwrap()
                                        .rsplit('/')
                                        .next()
                                        .unwrap()
                                        .parse()
                                        .unwrap();
                                    l.2.remove(i);
                                }
                            }
                        }
                        Out::success("patched")
                    }
                    _ => Out::success(""),
                }
            }
            _ => Out::fail(127, "not faked"),
        }
    }
}

struct Fx {
    dir: tempfile::TempDir,
    host: FakeHost,
    out: Rc<RefCell<String>>,
}

const CONFIG: &str = "# FluxVM host config (hand written)\nlisten = \"127.0.0.1:7788\"   # loopback only\n\n[auth]\n# nothing here yet; Studio sign-in comes from `studio publish`\nmax_vms_per_token = 32\n";

fn write(root: &Path, p: &str, c: &str, mode: u32) {
    let f = root.join(p.trim_start_matches('/'));
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    std::fs::write(&f, c).unwrap();
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn base_host(root: &Path, uname: &str) -> H {
    H {
        uname: uname.into(),
        systemd: uname == "Linux",
        active: HashSet::from(["fluxvm".to_string()]),
        enabled: HashSet::new(),
        kube_up: false,
        kube: BTreeMap::new(),
        classes: vec![],
        gateways: vec![],
        lb: vec![],
        workloads: vec![],
        namespaces: HashSet::from(["default".to_string()]),
        cert_manager: false,
        addrs: HashMap::new(),
        default_dev: None,
        which: HashSet::new(),
        ss: String::new(),
        vms: 3,
        daemon_cfg: Some(CONFIG.to_string()),
        unhealthy_with_trusted_proxy: false,
        killmode: "process".into(),
        gw: GwBehavior::Programmed,
        public_port_open: false,
        cert_days_left: 89,
        root: root.to_path_buf(),
        launchd: HashSet::new(),
        console_uid: 502,
        extra_ifaces: vec![],
    }
}

fn kairon_node(with_token: bool) -> Value {
    let env = if with_token {
        json!([{"name":"FLUXVM_URL","value":"http://127.0.0.1:7788"},{"name":"FLUXVM_TOKEN","valueFrom":{"secretKeyRef":{"name":"fluxvm-token","key":"token"}}}])
    } else {
        json!([{"name":"FLUXVM_URL","value":"http://127.0.0.1:7788"}])
    };
    json!({"kind":"DaemonSet","metadata":{"namespace":"kairon-system","name":"kairon-node"},"spec":{"template":{"spec":{"containers":[{"name":"n","env":env}]}}}})
}

fn mk(h: H, tty: bool) -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let mut h = h;
    h.root = root.clone();
    write(&root, "/etc/fluxvm.toml", CONFIG, 0o644);
    write(
        &root,
        "/etc/os-release",
        "ID=ubuntu\nVERSION_ID=\"26.04\"\n",
        0o644,
    );
    if h.systemd {
        write(&root, "/lib/systemd/systemd-socket-proxyd", "", 0o755);
    }
    let host = FakeHost {
        h: Rc::new(RefCell::new(h)),
        log: Rc::new(RefCell::new(vec![])),
    };
    let out = Rc::new(RefCell::new(String::new()));
    let n = Rc::new(RefCell::new(0u8));
    let ctx = ctx_for(&root, host.clone(), out.clone(), tty, n);
    drop(ctx);
    Fx { dir, host, out }
}

fn ctx_for(
    root: &Path,
    host: FakeHost,
    out: Rc<RefCell<String>>,
    tty: bool,
    _n: Rc<RefCell<u8>>,
) -> Ctx {
    Ctx {
        root: root.to_path_buf(),
        run: Box::new(host),
        tty,
        is_root: true,
        now: NOW,
        rng: RefCell::new(Box::new(|b: &mut [u8]| {
            for (i, x) in b.iter_mut().enumerate() {
                *x = (i as u8).wrapping_mul(7).wrapping_add(0x3c);
            }
        })),
        sleep: Box::new(|_| {}),
        out,
        echo: false,
        confirm: Box::new(|_| true),
        password: RefCell::new(Box::new(|_| Ok(PASSWORD.to_string()))),
        ask_name: Box::new(|| Some("alice".into())),
        secrets: RefCell::new(vec![]),
    }
}

impl Fx {
    fn ctx(&self) -> Ctx {
        ctx_for(
            self.dir.path(),
            self.host.clone(),
            self.out.clone(),
            true,
            Rc::new(RefCell::new(0)),
        )
    }
    fn ctx_notty(&self) -> Ctx {
        ctx_for(
            self.dir.path(),
            self.host.clone(),
            self.out.clone(),
            false,
            Rc::new(RefCell::new(0)),
        )
    }
    fn p(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel.trim_start_matches('/'))
    }
    fn read(&self, rel: &str) -> String {
        std::fs::read_to_string(self.p(rel)).unwrap_or_default()
    }
    fn output(&self) -> String {
        self.out.borrow().clone()
    }
    fn clear(&self) {
        self.out.borrow_mut().clear();
    }
    fn mutating(&self) -> usize {
        self.host
            .log
            .borrow()
            .iter()
            .filter(|l| {
                [
                    "kubectl apply",
                    "kubectl delete",
                    "patch",
                    "systemctl restart",
                    "systemctl enable",
                    "systemctl disable",
                    "systemctl reload",
                    "nginx -t",
                ]
                .iter()
                .any(|m| l.contains(m))
            })
            .count()
    }
    /// The demo host: Ubuntu 26.04, k3s with Gateway API + a Setura controller, a public IPv4, Kairon anonymous.
    fn demo(with_token_consumer: bool) -> Fx {
        let mut h = base_host(Path::new("/"), "Linux");
        h.kube_up = true;
        h.classes = vec![("setura".into(), true), ("unused".into(), false)];
        h.gateways = vec![(
            "setura-system".into(),
            "main".into(),
            "setura".into(),
            vec![8443],
        )];
        h.lb = vec![("setura-system".into(), "setura-lb".into(), vec![80, 8443])];
        h.workloads = vec![kairon_node(with_token_consumer)];
        h.namespaces.insert("kairon-system".into());
        h.cert_manager = false;
        h.addrs.insert("eth0".into(), "203.0.113.7".into());
        h.addrs.insert("cilium_host".into(), "10.42.0.1".into());
        h.default_dev = Some("eth0".into());
        h.which = ["nft"].iter().map(|s| s.to_string()).collect();
        h.ss = "0 0 127.0.0.1:41234 127.0.0.1:7788 users:((\"kairon-node\",pid=812,fd=9))\n".into();
        mk(h, true)
    }
    fn plain_linux(proxy: &str) -> Fx {
        let mut h = base_host(Path::new("/"), "Linux");
        h.addrs.insert("eth0".into(), "198.51.100.20".into());
        h.default_dev = Some("eth0".into());
        h.which = ["nft", proxy].iter().map(|s| s.to_string()).collect();
        let fx = mk(h, true);
        if proxy == "nginx" {
            write(
                fx.dir.path(),
                "/etc/nginx/nginx.conf",
                "http { include /etc/nginx/conf.d/*.conf; }\n",
                0o644,
            );
        } else {
            write(
                fx.dir.path(),
                "/etc/caddy/Caddyfile",
                "# existing\n:8080 { respond ok }\n",
                0o644,
            );
        }
        fx
    }
    fn mac() -> Fx {
        let mut h = base_host(Path::new("/"), "Darwin");
        h.addrs.insert("en0".into(), "192.168.1.20".into());
        h.default_dev = Some("en0".into());
        h.which = ["caddy"].iter().map(|s| s.to_string()).collect();
        // The Homebrew job runs the daemon, as for a `brew services start` install; the console user is not the
        // effective uid of the process (a sudo run), so nothing may assume gui/<euid>/dev.zyvor.fluxvm.
        h.launchd = ["sh.brew.fluxvm".to_string()].into();
        let fx = mk(h, true);
        write(fx.dir.path(), "/opt/homebrew/etc/Caddyfile", "", 0o644);
        fx
    }
    fn run(&self, a: &PublishArgs) -> i32 {
        publish(&self.ctx(), a, "/etc/fluxvm.toml").unwrap()
    }
    fn tree(&self) -> BTreeMap<String, (String, u32)> {
        fn walk(d: &Path, root: &Path, m: &mut BTreeMap<String, (String, u32)>) {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, root, m);
                } else {
                    m.insert(
                        p.strip_prefix(root).unwrap().display().to_string(),
                        (
                            std::fs::read_to_string(&p).unwrap_or_default(),
                            mode_of(&p).unwrap(),
                        ),
                    );
                }
            }
        }
        let mut m = BTreeMap::new();
        walk(self.dir.path(), self.dir.path(), &mut m);
        m
    }
}

fn args(f: impl FnOnce(&mut PublishArgs)) -> PublishArgs {
    let mut a = PublishArgs {
        namespace: "fluxvm-system".into(),
        service_token_name: "kairon".into(),
        service_token_secret: "kairon-system/fluxvm-token".into(),
        cert_manager_issuer_kind: "ClusterIssuer".into(),
        wait_seconds: 20,
        ..Default::default()
    };
    f(&mut a);
    a
}

fn golden(name: &str, got: &str) {
    let p = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden/studio_publish")
        .join(name);
    if std::env::var("UPDATE_GOLDEN").is_ok() {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, got).unwrap();
    }
    let want = std::fs::read_to_string(&p)
        .unwrap_or_else(|_| panic!("missing golden {}; run with UPDATE_GOLDEN=1", p.display()));
    assert_eq!(
        want, got,
        "golden {name} differs (UPDATE_GOLDEN=1 to refresh after review)"
    );
}

fn token_value() -> String {
    (0..32u8)
        .map(|i| format!("{:02x}", i.wrapping_mul(7).wrapping_add(0x3c)))
        .collect()
}

fn demo_args() -> PublishArgs {
    args(|a| {
        a.mode = Some(Mode::Gateway);
        a.host = Some("studio.example.com".into());
        a.allow_cidr = vec!["203.0.113.0/24".into()];
        a.allow_modify_gateway_service = true;
        a.apply = false;
    })
}

// ------------------------------------------------------------------------------------------------ golden plans

#[test]
fn golden_dry_run_demo_host() {
    let fx = Fx::demo(true);
    let code = fx.run(&demo_args());
    assert_eq!(code, 0);
    golden("demo_host_gateway.txt", &fx.output());
}

#[test]
fn golden_dry_run_plain_linux_nginx_proxy() {
    let fx = Fx::plain_linux("nginx");
    let a = args(|a| {
        a.mode = Some(Mode::Proxy);
        a.host = Some("studio.example.org".into());
        a.allow_cidr = vec!["203.0.113.0/24".into()];
        a.skip_admin = true;
    });
    assert_eq!(fx.run(&a), 0);
    golden("plain_linux_nginx_proxy.txt", &fx.output());
}

#[test]
fn dry_run_plain_linux_caddy_proxy_names_the_caddy_block() {
    let fx = Fx::plain_linux("caddy");
    let a = args(|a| {
        a.mode = Some(Mode::Proxy);
        a.host = Some("studio.example.org".into());
        a.skip_admin = true;
    });
    assert_eq!(fx.run(&a), 0);
    let o = fx.output();
    assert!(
        o.contains("reverse_proxy 127.0.0.1:7788")
            && o.contains("header_up X-Forwarded-Proto https")
            && o.contains("import fluxvm-studio.caddy"),
        "{o}"
    );
}

#[test]
fn golden_dry_run_macos_launchd_proxy_only() {
    let fx = Fx::mac();
    let a = args(|a| {
        a.host = Some("studio.example.org".into());
        a.skip_admin = true;
    });
    assert_eq!(fx.run(&a), 0);
    let o = fx.output();
    assert!(!o.contains("nft") || o.contains("no firewall rule"), "{o}");
    golden("macos_proxy.txt", &o);
}

#[test]
fn macos_plan_names_the_restart_of_the_job_that_is_loaded_not_a_guess() {
    let fx = Fx::mac();
    let a = args(|a| {
        a.host = Some("studio.example.org".into());
        a.skip_admin = true;
    });
    assert_eq!(fx.run(&a), 0);
    let o = fx.output();
    assert!(
        o.contains("brew services restart zyvorai/tap/fluxvm")
            && !o.contains("dev.zyvor.fluxvm")
            && !o.contains("gui/0/")
            && o.contains("`--apply` is refused"),
        "{o}"
    );
    // Our own LaunchAgent, in the console user's domain (502), not the process's euid (501).
    let fx = Fx::mac();
    fx.host.h.borrow_mut().launchd = ["dev.zyvor.fluxvm".to_string()].into();
    assert_eq!(fx.run(&a), 0);
    assert!(
        fx.output()
            .contains("launchctl kickstart -k gui/502/dev.zyvor.fluxvm"),
        "{}",
        fx.output()
    );
    // No launchd job at all: the plan says so rather than inventing one.
    let fx = Fx::mac();
    fx.host.h.borrow_mut().launchd.clear();
    assert_eq!(fx.run(&a), 0);
    assert!(fx.output().contains("no FluxVM launchd job is loaded"));
}

#[test]
fn macos_apply_is_refused_before_anything_is_written_or_restarted() {
    let fx = Fx::mac();
    let before = fx.tree();
    fx.host.log.borrow_mut().clear();
    let a = args(|a| {
        a.host = Some("studio.example.org".into());
        a.apply = true;
        a.yes = true;
        a.skip_admin = true;
    });
    assert_eq!(fx.run(&a), 2);
    let o = fx.output();
    assert!(
        o.contains("REFUSED")
            && o.contains("not supported on macOS")
            && o.contains("docs/studio-access.md"),
        "{o}"
    );
    assert_eq!(before, fx.tree(), "a refused apply wrote files");
    assert_eq!(fx.mutating(), 0, "{:?}", fx.host.log.borrow());
    assert!(
        !fx.host.log.borrow().iter().any(|l| l.contains("kickstart")),
        "{:?}",
        fx.host.log.borrow()
    );
}

#[test]
fn macos_refuses_gateway_mode() {
    let fx = Fx::mac();
    let code = fx.run(&args(|a| a.mode = Some(Mode::Gateway)));
    assert_eq!(code, 2);
    assert!(fx.output().contains("macOS supports --mode proxy only"));
}

#[test]
fn the_firewall_names_what_it_covers_and_what_it_leaves_alone() {
    let fx = Fx::plain_linux("nginx");
    {
        let mut h = fx.host.h.borrow_mut();
        h.addrs.insert("cni0".into(), "10.42.0.1".into());
        h.extra_ifaces = vec![("wlan0".into(), "192.168.1.9".into())];
    }
    let a = args(|a| {
        a.mode = Some(Mode::Proxy);
        a.host = Some("studio.example.org".into());
        a.skip_admin = true;
    });
    assert_eq!(fx.run(&a), 0);
    let o = fx.output();
    assert!(
        o.contains("the daemon port is dropped on: eth0. Loopback and every interface not named here are untouched.")
            && o.contains("left alone on purpose (pod or node network, the gateway reaches the forwarder through it): cni0.")
            && o.contains("NOT covered (they carry an address and are not named): wlan0.")
            && o.contains("--public-interface NAME")
            && o.contains("iifname \"eth0\" tcp dport 7788")
            // loopback and a pod's veth (link-local only) are never listed as uncovered
            && !o.contains("lxc123")
            && !o.contains("iifname \"lo\""),
        "{o}"
    );
}

#[test]
fn every_named_public_interface_gets_the_drop_and_pods_keep_the_forwarder() {
    let fx = Fx::plain_linux("nginx");
    {
        let mut h = fx.host.h.borrow_mut();
        h.addrs.insert("cni0".into(), "10.42.0.1".into());
        h.extra_ifaces = vec![("wlan0".into(), "192.168.1.9".into())];
    }
    let a = args(|a| {
        a.mode = Some(Mode::Proxy);
        a.host = Some("studio.example.org".into());
        a.skip_admin = true;
        a.public_interface = vec!["eth0".into(), "wlan0".into()];
    });
    assert_eq!(fx.run(&a), 0);
    let o = fx.output();
    assert!(
        o.contains("iifname { \"eth0\", \"wlan0\" } tcp dport 7788 counter drop")
            && o.contains("dropped on: eth0, wlan0.")
            && o.contains("left alone on purpose (pod or node network, the gateway reaches the forwarder through it): cni0.")
            && !o.contains("NOT covered"),
        "{o}"
    );
    // The pod network interface is never in the drop set unless the operator names it.
    assert!(!o.contains("iifname { \"eth0\", \"wlan0\", \"cni0\""));
    let r = render::nft_rules(&["eth0".into(), "wlan0".into()], 7788, &[]);
    assert!(r.contains("iifname { \"eth0\", \"wlan0\" } tcp dport 7788"));
    assert_eq!(
        render::nft_rules(&["eth0".into()], 7788, &[])
            .matches("iifname \"eth0\"")
            .count(),
        1
    );
}

#[test]
fn ufw_note_names_each_interface() {
    let n = render::ufw_note(&["eth0".into(), "wlan0".into()], 7788);
    assert!(
        n.contains("`ufw deny in on eth0 to any port 7788 proto tcp` and `ufw deny in on wlan0 to any port 7788 proto tcp`"),
        "{n}"
    );
}

#[test]
fn dry_run_changes_nothing() {
    let fx = Fx::demo(true);
    let before = fx.tree();
    fx.host.log.borrow_mut().clear();
    assert_eq!(fx.run(&demo_args()), 0);
    assert_eq!(before, fx.tree(), "files changed on a dry run");
    assert_eq!(fx.mutating(), 0, "{:?}", fx.host.log.borrow());
    assert!(fx.host.h.borrow().kube.is_empty());
}

// ------------------------------------------------------------------------------------------------ apply

fn apply_args() -> PublishArgs {
    args(|a| {
        a.mode = Some(Mode::Gateway);
        a.host = Some("studio.example.com".into());
        a.apply = true;
        a.yes = true;
        a.allow_modify_gateway_service = true;
        a.i_have_updated_clients = true;
    })
}

#[test]
fn apply_publishes_everything_and_is_idempotent() {
    let fx = Fx::demo(true);
    assert_eq!(fx.run(&apply_args()), 0, "{}", fx.output());
    let o = fx.output();
    assert!(
        o.contains("Studio: https://studio.example.com:9443/"),
        "{o}"
    );
    // Files and modes.
    for (p, m) in [
        ("/etc/fluxvm.toml", 0o600),
        ("/etc/fluxvm/studio-service-token-kairon", 0o600),
        ("/etc/fluxvm-users.toml", 0o600),
        ("/etc/fluxvm/studio-tls/tls.key", 0o600),
        (STATE_PATH, 0o600),
    ] {
        assert_eq!(mode_of(&fx.p(p)), Some(m), "{p}");
    }
    let cfg = fx.read("/etc/fluxvm.toml");
    assert!(
        cfg.contains("# FluxVM host config (hand written)")
            && cfg.contains("# loopback only")
            && cfg.contains("# nothing here yet"),
        "comments kept:\n{cfg}"
    );
    assert!(
        cfg.contains("trusted_proxy = true")
            && cfg.contains("users_file")
            && cfg.contains("name = \"kairon\"")
    );
    // Units and objects.
    let h = fx.host.h.borrow();
    for u in [render::PROXY_SOCKET, render::FW_SERVICE] {
        assert!(h.active.contains(u) && h.enabled.contains(u), "{u}");
    }
    for k in ["gateway", "httproute", "service", "endpointslice"] {
        assert!(
            h.kube.keys().any(|x| x.0 == k && x.1 == "fluxvm-system"),
            "{k}"
        );
    }
    assert!(h.kube.contains_key(&(
        "secret".into(),
        "kairon-system".into(),
        "fluxvm-token".into()
    )));
    assert!(h.kube.contains_key(&(
        "secret".into(),
        "fluxvm-system".into(),
        "fluxvm-studio-tls".into()
    )));
    assert!(
        h.lb[0].2.contains(&9443),
        "the LB port was added: {:?}",
        h.lb
    );
    drop(h);
    assert!(
        fx.read("/etc/systemd/system/fluxvm-studio-proxy.socket")
            .contains("FreeBind=true")
            && fx
                .read("/etc/systemd/system/fluxvm-studio-proxy.socket")
                .contains("ListenStream=10.42.0.1:7788")
    );
    assert!(
        fx.read("/etc/fluxvm/studio-firewall.nft")
            .contains("iifname \"eth0\" tcp dport 7788")
    );
    // Second run: nothing to do.
    let tree1 = fx.tree();
    let state1 = fx.read(STATE_PATH);
    fx.host.log.borrow_mut().clear();
    fx.clear();
    assert_eq!(fx.run(&apply_args()), 0, "{}", fx.output());
    assert_eq!(
        fx.mutating(),
        0,
        "second run mutated: {:?}\n{}",
        fx.host.log.borrow(),
        fx.output()
    );
    assert_eq!(tree1, fx.tree(), "second run changed files");
    assert_eq!(state1, fx.read(STATE_PATH));
    assert!(
        fx.output().contains("0 change(s) this run"),
        "{}",
        fx.output()
    );
}

#[test]
fn the_token_and_password_never_reach_output_state_or_command_lines() {
    let fx = Fx::demo(true);
    assert_eq!(fx.run(&apply_args()), 0);
    let tok = token_value();
    assert!(
        fx.read("/etc/fluxvm/studio-service-token-kairon").trim() == tok,
        "fixture rng is what the test expects"
    );
    assert!(!fx.output().contains(&tok) && !fx.output().contains(PASSWORD));
    assert!(!fx.read(STATE_PATH).contains(&tok) && !fx.read(STATE_PATH).contains(PASSWORD));
    let log = fx.host.log.borrow().join("\n");
    assert!(
        !log.contains(&tok) && !log.contains(PASSWORD),
        "a secret is on a command line"
    );
    // The config does hold the token (the daemon needs it) but nothing world-readable does.
    assert!(fx.read("/etc/fluxvm.toml").contains(&tok));
    assert!(!fx.read(STATE_PATH).contains("password_hash"));
    // Backups are 0600 too.
    for (p, (_, m)) in fx.tree() {
        if p.contains("studio-publish.d") {
            assert_eq!(m, 0o600, "{p}");
        }
    }
    // The state only holds a reference and a hash prefix.
    let st: State = serde_json::from_str(&fx.read(STATE_PATH)).unwrap();
    assert_eq!(st.service_token_sha256_prefix.len(), 8);
    assert_eq!(
        st.service_token_file,
        "/etc/fluxvm/studio-service-token-kairon"
    );
}

#[test]
fn a_world_readable_config_with_a_token_is_fixed_and_status_reports_it() {
    let fx = Fx::demo(true);
    write(
        fx.dir.path(),
        "/etc/fluxvm.toml",
        &format!(
            "{CONFIG}\n[[auth.tokens]]\ntoken = \"{}\"\nrole = \"admin\"\nname = \"kairon\"\n",
            token_value()
        ),
        0o644,
    );
    fx.host.h.borrow_mut().daemon_cfg = Some(fx.read("/etc/fluxvm.toml"));
    assert_eq!(fx.run(&apply_args()), 0, "{}", fx.output());
    assert_eq!(mode_of(&fx.p("/etc/fluxvm.toml")), Some(0o600));
    // The adopted token is the one already in the config, now also in the root-only file.
    assert_eq!(
        fx.read("/etc/fluxvm/studio-service-token-kairon").trim(),
        token_value()
    );
    // Then somebody chmods it again: status says so.
    std::fs::set_permissions(
        fx.p("/etc/fluxvm.toml"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    fx.clear();
    let code = status(&fx.ctx(), &StatusArgs::default(), "/etc/fluxvm.toml").unwrap();
    assert_eq!(code, 3);
    assert!(
        fx.output().contains("[FAIL] credential file modes")
            && fx.output().contains("/etc/fluxvm.toml is 0644"),
        "{}",
        fx.output()
    );
}

#[test]
fn status_is_green_after_publish_and_warns_when_the_certificate_is_close_to_expiry() {
    let fx = Fx::demo(true);
    assert_eq!(fx.run(&apply_args()), 0);
    fx.clear();
    assert_eq!(
        status(&fx.ctx(), &StatusArgs::default(), "/etc/fluxvm.toml").unwrap(),
        0,
        "{}",
        fx.output()
    );
    assert!(
        fx.output().contains("[ok  ] https login page")
            && fx.output().contains("[ok  ] running VMs")
    );
    fx.host.h.borrow_mut().cert_days_left = 12;
    fx.clear();
    assert_eq!(
        status(&fx.ctx(), &StatusArgs::default(), "/etc/fluxvm.toml").unwrap(),
        0
    );
    assert!(
        fx.output().contains("[warn] certificate")
            && fx.output().contains("expires within 30 days"),
        "{}",
        fx.output()
    );
    fx.host.h.borrow_mut().public_port_open = true;
    fx.clear();
    assert_eq!(
        status(&fx.ctx(), &StatusArgs::default(), "/etc/fluxvm.toml").unwrap(),
        3
    );
    assert!(fx.output().contains("[FAIL] daemon port not public"));
}

#[test]
fn an_anonymous_consumer_without_a_token_blocks_enabling_auth() {
    let fx = Fx::demo(false);
    let before = fx.tree();
    let mut a = apply_args();
    a.i_have_updated_clients = false;
    assert_eq!(fx.run(&a), 2);
    let o = fx.output();
    assert!(
        o.contains("REFUSED")
            && o.contains("kairon-node")
            && o.contains("401")
            && o.contains("--i-have-updated-clients"),
        "{o}"
    );
    assert_eq!(before, fx.tree(), "a refusal must change nothing");
    assert_eq!(fx.mutating(), 0);
    // The operator acknowledges it.
    fx.clear();
    assert_eq!(fx.run(&apply_args()), 0, "{}", fx.output());
}

#[test]
fn the_rollout_order_warning_is_printed_when_a_consumer_exists() {
    let fx = Fx::demo(true);
    fx.run(&demo_args());
    assert!(
        fx.output().contains("ROLLOUT ORDER") && fx.output().contains("kairon-system/fluxvm-token")
    );
}

#[test]
fn first_admin_needs_a_terminal_or_an_explicit_flag() {
    let fx = Fx::demo(true);
    let code = publish(&fx.ctx_notty(), &apply_args(), "/etc/fluxvm.toml").unwrap();
    assert_eq!(code, 2);
    assert!(
        fx.output().contains("not a terminal")
            && fx.output().contains("--skip-admin")
            && fx.output().contains("--admin-password-stdin"),
        "{}",
        fx.output()
    );
    fx.clear();
    let mut a = apply_args();
    a.admin_password_stdin = true;
    assert_eq!(publish(&fx.ctx_notty(), &a, "/etc/fluxvm.toml").unwrap(), 2);
    assert!(fx.output().contains("--admin-name"));
    fx.clear();
    a.skip_admin = true;
    a.admin_password_stdin = false;
    assert_eq!(
        publish(&fx.ctx_notty(), &a, "/etc/fluxvm.toml").unwrap(),
        0,
        "{}",
        fx.output()
    );
    assert!(!fx.p("/etc/fluxvm-users.toml").exists());
    assert!(fx.output().contains("setup panel"));
}

#[test]
fn a_password_on_stdin_needs_an_explicit_name_and_yes_and_works_without_a_terminal() {
    let fx = Fx::demo(true);
    let mut a = apply_args();
    a.admin_password_stdin = true;
    a.admin_name = Some("ops".into());
    a.yes = false;
    assert_eq!(publish(&fx.ctx_notty(), &a, "/etc/fluxvm.toml").unwrap(), 2);
    assert!(fx.output().contains("needs --yes"));
    a.yes = true;
    assert_eq!(
        publish(&fx.ctx_notty(), &a, "/etc/fluxvm.toml").unwrap(),
        0,
        "{}",
        fx.output()
    );
    assert!(fx.read("/etc/fluxvm-users.toml").contains("name = \"ops\""));
    assert!(!fx.output().contains(PASSWORD));
}

#[test]
fn the_first_admin_is_created_with_a_hash_only() {
    let fx = Fx::demo(true);
    assert_eq!(fx.run(&apply_args()), 0);
    let users = fx.read("/etc/fluxvm-users.toml");
    assert!(
        users.contains("alice") && users.contains("$argon2id$") && !users.contains(PASSWORD),
        "{users}"
    );
}

#[test]
fn a_non_loopback_listen_is_refused() {
    let fx = Fx::demo(true);
    write(
        fx.dir.path(),
        "/etc/fluxvm.toml",
        "listen = \"0.0.0.0:7788\"\n",
        0o600,
    );
    assert_eq!(fx.run(&apply_args()), 2);
    assert!(fx.output().contains("not loopback") && fx.output().contains("never does it"));
}

// ---------------------------------------------------------------------------------------- Setura port rules

#[test]
fn a_port_held_by_another_gateway_is_refused_with_the_controllers_own_error() {
    let fx = Fx::demo(true);
    let mut a = apply_args();
    a.port = Some(8443);
    assert_eq!(fx.run(&a), 2);
    assert!(
        fx.output()
            .contains("PortUnavailable: listen tcp 0.0.0.0:8443: address already in use")
            && fx.output().contains("--port"),
        "{}",
        fx.output()
    );
    assert!(fx.host.h.borrow().kube.is_empty());
}

#[test]
fn the_default_port_skips_what_other_gateways_hold() {
    let fx = Fx::demo(true);
    fx.host
        .h
        .borrow_mut()
        .gateways
        .push(("x".into(), "y".into(), "setura".into(), vec![9443]));
    fx.run(&demo_args());
    assert!(
        fx.output().contains("https://studio.example.com:9444/"),
        "{}",
        fx.output()
    );
}

#[test]
fn the_shared_loadbalancer_service_is_only_modified_with_the_flag() {
    let fx = Fx::demo(true);
    let mut a = apply_args();
    a.allow_modify_gateway_service = false;
    assert_eq!(fx.run(&a), 0, "{}", fx.output());
    assert_eq!(
        fx.host.h.borrow().lb[0].2,
        vec![80, 8443],
        "must not be touched without the flag"
    );
    assert!(
        fx.output().contains("SHARED") && fx.output().contains("--allow-modify-gateway-service")
    );
    fx.clear();
    assert_eq!(fx.run(&apply_args()), 0);
    assert_eq!(fx.host.h.borrow().lb[0].2, vec![80, 8443, 9443]);
    let st: State = serde_json::from_str(&fx.read(STATE_PATH)).unwrap();
    let Some(Change::KubeServicePortAdded { backup, .. }) = st
        .changes
        .iter()
        .find(|c| matches!(c, Change::KubeServicePortAdded { .. }))
    else {
        panic!("recorded")
    };
    assert!(fx.p(backup).exists());
    // Unpublish takes the port out again.
    assert_eq!(
        unpublish(
            &fx.ctx(),
            &UnpublishArgs {
                yes: true,
                ..Default::default()
            }
        )
        .unwrap(),
        0,
        "{}",
        fx.output()
    );
    assert_eq!(fx.host.h.borrow().lb[0].2, vec![80, 8443]);
}

#[test]
fn a_gateway_that_is_not_programmed_is_rolled_back_with_the_reason() {
    let fx = Fx::demo(true);
    fx.host.h.borrow_mut().gw = GwBehavior::PortUnavailable(9443);
    let before_cfg = fx.read("/etc/fluxvm.toml");
    assert_eq!(fx.run(&apply_args()), 1);
    let o = fx.output();
    assert!(
        o.contains("PortUnavailable")
            && o.contains("address already in use")
            && o.contains("Rolling the Gateway"),
        "{o}"
    );
    let h = fx.host.h.borrow();
    assert!(
        h.kube.is_empty(),
        "everything this run created is gone: {:?}",
        h.kube.keys()
    );
    assert_eq!(h.lb[0].2, vec![80, 8443]);
    assert!(
        h.active.is_empty() || h.active.iter().all(|u| u == "fluxvm"),
        "{:?}",
        h.active
    );
    drop(h);
    assert_eq!(
        fx.read("/etc/fluxvm.toml"),
        before_cfg,
        "config restored byte for byte"
    );
    assert!(!fx.p(STATE_PATH).exists());
    assert!(!fx.p("/etc/fluxvm/studio-service-token-kairon").exists());
}

#[test]
fn a_gateway_that_never_becomes_ready_times_out_and_rolls_back() {
    let fx = Fx::demo(true);
    fx.host.h.borrow_mut().gw = GwBehavior::NeverReady;
    assert_eq!(fx.run(&apply_args()), 1);
    assert!(
        fx.output().contains("not Programmed within 20s"),
        "{}",
        fx.output()
    );
    assert!(fx.host.h.borrow().kube.is_empty());
}

// ------------------------------------------------------------------------------------- restart and rollback

#[test]
fn a_daemon_that_does_not_come_back_gets_the_config_rolled_back() {
    let fx = Fx::demo(true);
    fx.host.h.borrow_mut().unhealthy_with_trusted_proxy = true;
    let before = fx.tree();
    assert_eq!(fx.run(&apply_args()), 1);
    assert!(
        fx.output().contains("did not become healthy") && fx.output().contains("Rolling back"),
        "{}",
        fx.output()
    );
    assert_eq!(fx.read("/etc/fluxvm.toml"), CONFIG);
    assert!(
        fx.host.h.borrow().daemon_cfg.as_deref() == Some(CONFIG),
        "the daemon was restarted with the old config"
    );
    // Only backup copies of what was touched may remain; nothing else.
    let after = fx.tree();
    for (p, v) in &after {
        assert!(
            before.get(p) == Some(v) || p.contains("studio-publish.d"),
            "left behind: {p}"
        );
    }
}

#[test]
fn a_restart_that_would_kill_running_vms_is_refused() {
    let fx = Fx::demo(true);
    fx.host.h.borrow_mut().killmode = "control-group".into();
    let before = fx.tree();
    assert_eq!(fx.run(&apply_args()), 2);
    assert_eq!(before, fx.tree(), "refused before anything was written");
    assert!(
        fx.output().contains("would kill them") && fx.output().contains("KillMode"),
        "{}",
        fx.output()
    );
    assert_eq!(fx.read("/etc/fluxvm.toml"), CONFIG);
}

#[test]
fn the_restart_says_that_vms_survive_and_the_count_is_unchanged() {
    let fx = Fx::demo(true);
    assert_eq!(fx.run(&apply_args()), 0);
    assert!(
        fx.output().contains("3 VM(s) running") && fx.output().contains("QEMU children survive")
    );
    assert!(
        fx.output()
            .contains("[ok  ] running VMs: 3 running, unchanged"),
        "{}",
        fx.output()
    );
}

// --------------------------------------------------------------------------------------------- unpublish

#[test]
fn unpublish_restores_the_config_byte_for_byte_and_removes_everything() {
    let fx = Fx::demo(true);
    let before = fx.tree();
    let units_before = fx.host.h.borrow().active.clone();
    assert_eq!(fx.run(&apply_args()), 0);
    fx.clear();
    assert_eq!(
        unpublish(
            &fx.ctx(),
            &UnpublishArgs {
                yes: true,
                ..Default::default()
            }
        )
        .unwrap(),
        0,
        "{}",
        fx.output()
    );
    assert_eq!(fx.read("/etc/fluxvm.toml"), CONFIG, "byte for byte");
    assert_eq!(
        mode_of(&fx.p("/etc/fluxvm.toml")),
        Some(0o644),
        "and its original mode"
    );
    assert!(!fx.p(STATE_PATH).exists());
    let after = fx.tree();
    for p in after.keys() {
        assert!(
            before.contains_key(p) || p.contains("studio-publish.d"),
            "left behind: {p}"
        );
    }
    let h = fx.host.h.borrow();
    assert!(h.kube.is_empty(), "{:?}", h.kube.keys());
    assert_eq!(h.active, units_before);
    assert!(h.enabled.is_empty());
}

#[test]
fn unpublish_refuses_to_overwrite_later_edits_without_force() {
    let fx = Fx::demo(true);
    assert_eq!(fx.run(&apply_args()), 0);
    let mut c = fx.read("/etc/fluxvm.toml");
    c.push_str("\n# edited later by a human\n");
    std::fs::write(fx.p("/etc/fluxvm.toml"), &c).unwrap();
    fx.clear();
    assert_eq!(
        unpublish(
            &fx.ctx(),
            &UnpublishArgs {
                yes: true,
                ..Default::default()
            }
        )
        .unwrap(),
        1
    );
    assert!(
        fx.output().contains("was changed after publish wrote it")
            && fx.output().contains("--force"),
        "{}",
        fx.output()
    );
    assert!(fx.read("/etc/fluxvm.toml").contains("edited later"));
    assert!(
        fx.p(STATE_PATH).exists(),
        "the unreversed change stays recorded"
    );
    fx.clear();
    assert_eq!(
        unpublish(
            &fx.ctx(),
            &UnpublishArgs {
                yes: true,
                force: true,
                ..Default::default()
            }
        )
        .unwrap(),
        0,
        "{}",
        fx.output()
    );
    assert_eq!(fx.read("/etc/fluxvm.toml"), CONFIG);
    assert!(!fx.p(STATE_PATH).exists());
}

#[test]
fn unpublish_dry_run_lists_and_changes_nothing() {
    let fx = Fx::demo(true);
    assert_eq!(fx.run(&apply_args()), 0);
    let t = fx.tree();
    fx.clear();
    assert_eq!(
        unpublish(
            &fx.ctx(),
            &UnpublishArgs {
                dry_run: true,
                ..Default::default()
            }
        )
        .unwrap(),
        0
    );
    assert_eq!(t, fx.tree());
    assert!(fx.output().contains("restore /etc/fluxvm.toml from"));
}

// ------------------------------------------------------------------------------------------ proxy, others

#[test]
fn proxy_mode_applies_nginx_validates_and_reloads() {
    let fx = Fx::plain_linux("nginx");
    let a = args(|a| {
        a.mode = Some(Mode::Proxy);
        a.host = Some("studio.example.org".into());
        a.apply = true;
        a.yes = true;
        a.skip_admin = true;
        a.allow_cidr = vec!["203.0.113.0/24".into()];
    });
    assert_eq!(fx.run(&a), 0, "{}", fx.output());
    let conf = fx.read("/etc/nginx/conf.d/fluxvm-studio.conf");
    assert!(
        conf.contains("proxy_pass http://127.0.0.1:7788")
            && conf.contains("allow 203.0.113.0/24;")
            && conf.contains("proxy_set_header X-Forwarded-For $remote_addr;"),
        "{conf}"
    );
    let log = fx.host.log.borrow().join("\n");
    assert!(log.contains("nginx -t") && log.contains("systemctl reload nginx"));
    assert!(fx.read("/etc/fluxvm.toml").contains("trusted_proxy = true"));
    assert!(
        fx.read("/etc/fluxvm/studio-firewall.nft")
            .contains("tcp dport 7788")
    );
    assert_eq!(
        mode_of(&fx.p("/etc/fluxvm/studio-tls/tls.key")),
        Some(0o600)
    );
    // Idempotent.
    fx.host.log.borrow_mut().clear();
    assert_eq!(fx.run(&a), 0);
    assert_eq!(fx.mutating(), 0, "{:?}", fx.host.log.borrow());
}

#[test]
fn proxy_mode_refuses_when_both_proxies_exist_without_a_choice() {
    let fx = Fx::plain_linux("nginx");
    fx.host.h.borrow_mut().which.insert("caddy".into());
    assert_eq!(
        fx.run(&args(|a| {
            a.mode = Some(Mode::Proxy);
            a.host = Some("h.example".into());
            a.skip_admin = true;
        })),
        2
    );
    assert!(fx.output().contains("both caddy and nginx"));
}

#[test]
fn without_a_host_the_name_comes_from_the_public_address() {
    let fx = Fx::demo(true);
    let mut a = demo_args();
    a.host = None;
    fx.run(&a);
    assert!(
        fx.output().contains("fluxvm.203-0-113-7.sslip.io"),
        "{}",
        fx.output()
    );
}

#[test]
fn gateway_mode_without_a_cluster_or_proxyd_is_refused_with_the_reason() {
    let fx = Fx::demo(true);
    fx.host.h.borrow_mut().kube_up = false;
    fx.host.h.borrow_mut().ss.clear();
    assert_eq!(fx.run(&demo_args()), 2);
    assert!(fx.output().contains("no Kubernetes API reachable"));
    let fx = Fx::demo(true);
    std::fs::remove_file(fx.p("/lib/systemd/systemd-socket-proxyd")).unwrap();
    assert_eq!(fx.run(&demo_args()), 2);
    assert!(fx.output().contains("systemd-socket-proxyd was not found"));
}

#[test]
fn an_existing_tls_secret_is_used_and_a_missing_one_refused() {
    let fx = Fx::demo(true);
    let mut a = apply_args();
    a.tls_secret = Some("my-tls".into());
    assert_eq!(fx.run(&a), 2);
    assert!(fx.output().contains("no such Secret"));
    fx.host.h.borrow_mut().kube.insert(
        ("secret".into(), "fluxvm-system".into(), "my-tls".into()),
        json!({"metadata":{"name":"my-tls"}}),
    );
    fx.host
        .h
        .borrow_mut()
        .namespaces
        .insert("fluxvm-system".into());
    fx.clear();
    assert_eq!(fx.run(&a), 0, "{}", fx.output());
    assert!(
        !fx.p("/etc/fluxvm/studio-tls/tls.key").exists(),
        "no self-signed key when a Secret is given"
    );
    let gw = fx.host.h.borrow().kube[&(
        "gateway".into(),
        "fluxvm-system".into(),
        "fluxvm-studio".into(),
    )]
        .clone();
    assert_eq!(
        gw["spec"]["listeners"][0]["tls"]["certificateRefs"][0]["name"],
        "my-tls"
    );
}

#[test]
fn cert_manager_issuer_requires_cert_manager() {
    let fx = Fx::demo(true);
    let mut a = apply_args();
    a.cert_manager_issuer = Some("letsencrypt".into());
    assert_eq!(fx.run(&a), 2);
    assert!(fx.output().contains("cert-manager is not installed"));
    fx.host.h.borrow_mut().cert_manager = true;
    fx.clear();
    assert_eq!(fx.run(&a), 0, "{}", fx.output());
    assert!(fx.host.h.borrow().kube.keys().any(|k| k.0 == "certificate"));
}

#[test]
fn a_service_token_that_differs_between_file_and_config_is_not_overwritten() {
    let fx = Fx::demo(true);
    write(
        fx.dir.path(),
        "/etc/fluxvm/studio-service-token-kairon",
        "aaaaaaaaaaaaaaaaaaaa\n",
        0o600,
    );
    write(
        fx.dir.path(),
        "/etc/fluxvm.toml",
        &format!(
            "{CONFIG}\n[[auth.tokens]]\ntoken = \"bbbbbbbbbbbbbbbbbbbb\"\nrole = \"admin\"\nname = \"kairon\"\n"
        ),
        0o600,
    );
    assert_eq!(fx.run(&apply_args()), 2);
    assert!(
        fx.output().contains("hold different values")
            && fx.output().contains("--rotate-service-token")
    );
}

// -------------------------------------------------------------------------------------------- unit pieces

#[test]
fn edit_config_keeps_comments_and_is_stable() {
    let e = render::ConfigEdit {
        users_file: "/etc/fluxvm-users.toml",
        token_name: "kairon",
        token_value: "t0k3n-t0k3n",
        replace_token: false,
    };
    let once = render::edit_config(CONFIG, &e).unwrap();
    assert!(
        once.contains("# FluxVM host config (hand written)")
            && once.contains("# loopback only")
            && once.contains("max_vms_per_token = 32")
    );
    let twice = render::edit_config(&once, &e).unwrap();
    assert_eq!(once, twice, "re-applying the edit is a no-op");
    assert!(
        fluxvm_core::config_lint::lint_str(&once, &fluxvm_core::config_lint::LintEnv::OFFLINE)
            .iter()
            .all(|f| f.severity != fluxvm_core::config_lint::Severity::Error)
    );
}

#[test]
fn ss_output_names_the_processes() {
    let t = "0 0 127.0.0.1:41234 127.0.0.1:7788 users:((\"kairon-node\",pid=812,fd=9))\n0 0 127.0.0.1:5 127.0.0.1:7788\n";
    assert_eq!(
        facts::parse_ss_consumers(t),
        vec!["(unknown process)".to_string(), "kairon-node".to_string()]
    );
    assert_eq!(
        facts::parse_vm_count("[{\"state\":\"running\"},{\"state\":\"stopped\"}]"),
        Some(1)
    );
    assert_eq!(facts::parse_vm_count("{\"vms\":[{},{}]}"), Some(2));
}

#[test]
fn nft_table_is_dedicated_and_never_blocks_loopback() {
    let r = render::nft_rules(&["eth0".into()], 7788, &["10.42.0.0/16".into()]);
    assert!(
        r.contains("table inet fluxvm_studio")
            && r.contains("iifname != \"lo\"")
            && r.contains("delete table inet fluxvm_studio")
    );
    assert!(!r.contains("flush ruleset"));
    let u = render::firewall_unit("/usr/sbin/nft");
    assert!(
        u.contains("Type=oneshot")
            && u.contains("RemainAfterExit=yes")
            && u.contains("WantedBy=multi-user.target")
    );
    let s = render::proxy_service_unit("/lib/systemd/systemd-socket-proxyd", 7788);
    assert!(
        s.contains("NoNewPrivileges=yes")
            && s.contains("PrivateTmp=yes")
            && s.contains("systemd-socket-proxyd 127.0.0.1:7788")
    );
}
