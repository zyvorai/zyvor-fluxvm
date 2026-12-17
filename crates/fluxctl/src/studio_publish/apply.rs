// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The publish engine: one code path for the plan (dry-run) and the real run. Each step looks at the machine,
//! says what it would change, and only changes it when `dry` is false. Every change is recorded in the state
//! file the moment it is made; a failure rolls back what this run did.

use super::facts::{Facts, Os, gather, host_port};
use super::render::{self, ConfigEdit, GatewayParams, KubeObj};
use super::*;
use anyhow::{Context, anyhow};
use std::fmt;

#[derive(Debug)]
pub struct Refusal(pub String);
impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Refusal {}
fn refuse<T>(m: impl Into<String>) -> Result<T> {
    Err(Refusal(m.into()).into())
}

#[derive(Clone, Debug, PartialEq)]
pub enum TlsPlan {
    SelfSigned,
    ExistingSecret(String),
    CertManager { issuer: String, kind: String },
    UserFiles { cert: String, key: String },
    ProxyAutomatic,
}

#[derive(Clone, Debug)]
pub struct Resolved {
    pub mode: Mode,
    pub host: String,
    pub url: String,
    pub node_address: Option<String>,
    pub gw_port: u16,
    pub class: Option<String>,
    pub secret: String,
    pub tls: TlsPlan,
    pub proxy: Option<ProxyKind>,
    pub warnings: Vec<String>,
    pub create_admin: Option<String>,
    pub lb_service: Option<(String, String)>,
    pub lb_needs_port: bool,
}

const CERT_DIR: &str = "/etc/fluxvm/studio-tls";
const CERT_FILE: &str = "/etc/fluxvm/studio-tls/tls.crt";
const KEY_FILE: &str = "/etc/fluxvm/studio-tls/tls.key";
const RENEW_SECS: i64 = 30 * 86400;

pub struct P<'a> {
    ctx: &'a Ctx,
    a: &'a PublishArgs,
    f: &'a Facts,
    pub r: Option<Resolved>,
    dry: bool,
    bodies: bool,
    st: State,
    st_before: Option<State>,
    run_changes: Vec<Change>,
    config_changed: bool,
    restarted: bool,
    token: Option<String>,
    pub vms_before: Option<u32>,
    pub changed: usize,
    n: usize,
}

fn dashes(ip: &str) -> String {
    ip.replace('.', "-")
}

impl<'a> P<'a> {
    pub fn new(
        ctx: &'a Ctx,
        a: &'a PublishArgs,
        f: &'a Facts,
        dry: bool,
        bodies: bool,
    ) -> Result<P<'a>> {
        let st = load_state(ctx)?.unwrap_or(State {
            version: 1,
            ..Default::default()
        });
        Ok(P {
            ctx,
            a,
            f,
            r: None,
            dry,
            bodies,
            st_before: load_state(ctx)?,
            st,
            run_changes: vec![],
            config_changed: false,
            restarted: false,
            token: None,
            vms_before: f.vms_running,
            changed: 0,
            n: 0,
        })
    }

    fn step(&mut self, title: &str) {
        self.n += 1;
        self.ctx.say(&format!("{}. {title}", self.n));
    }

    fn line(&self, sym: &str, t: &str) {
        self.ctx.say(&format!("  [{sym}] {t}"));
    }
    fn body(&self, t: &str) {
        if self.bodies {
            for l in t.lines() {
                self.ctx.say(&format!("        | {l}"));
            }
        }
    }
    fn r(&self) -> &Resolved {
        self.r.as_ref().expect("resolved")
    }
    fn daemon_base(&self) -> String {
        format!("http://127.0.0.1:{}", self.f.daemon_port)
    }

    // ---------------------------------------------------------------------------------- preconditions
    pub fn resolve(&mut self) -> Result<()> {
        let (a, f) = (self.a, self.f);
        let mut warnings = vec![];
        if a.apply && f.os == Os::Macos {
            // Honest refusal: the apply steps write root-owned /etc and /var/lib/fluxvm paths and are only tested against a
            // fake host. A wrong restart or a half-applied change on a Mac is worse than doing it by hand.
            return refuse(
                "`--apply` is not supported on macOS: it was written for root-owned /etc and /var/lib/fluxvm and for systemd, and a Mac daemon is a per-user launchd job (your own LaunchAgent or Homebrew's). The plan above is safe to read. Do it by hand with the Caddy recipe in docs/studio-access.md (section \"Reverse proxy by hand: Caddy and nginx\"): set auth.users_file and auth.trusted_proxy in the config the daemon reads, restart it, and put Caddy in front.",
            );
        }
        if f.os == Os::Macos {
            warnings.push(format!(
                "macOS: this is a plan to read; `--apply` is refused here (docs/studio-access.md has the manual Caddy recipe). Daemon restart would be: {}",
                crate::daemon_service::restart_text(true, f.mac_uid, &f.mac_labels)
            ));
        }
        if !f.is_root && a.apply {
            return refuse(
                "--apply must run as root (sudo): it writes /etc, /var/lib/fluxvm and systemd units.",
            );
        }
        let mode = match (a.mode, f.os) {
            (Some(Mode::Gateway), Os::Macos) => {
                return refuse(
                    "macOS supports --mode proxy only: there is no Kubernetes Gateway node, nftables or systemd here.",
                );
            }
            (Some(m), _) => m,
            (None, Os::Macos) => Mode::Proxy,
            (None, _) => Mode::Gateway,
        };
        match f.os {
            Os::LinuxSystemd | Os::Macos => {}
            Os::LinuxOther => {
                return refuse(
                    "this Linux has no systemd: the forwarder and firewall units are systemd units. Use the manual steps in docs/public-access.md.",
                );
            }
            Os::Other => return refuse("unsupported platform (Linux with systemd, or macOS)."),
        }
        if f.config_raw.is_none() {
            return refuse(format!(
                "no config file at {} (pass --config). Studio publish edits the file the daemon reads and will not invent one.",
                f.config_path
            ));
        }
        if !f.loopback {
            return refuse(format!(
                "the daemon listens on {} (not loopback). Moving `listen` breaks local clients and publish never does it; set listen = \"127.0.0.1:{}\" first, then run publish: the forwarder (gateway) or the proxy reaches the loopback daemon.",
                f.listen, f.daemon_port
            ));
        }
        if f.raw_parse_error() {
            return refuse(format!(
                "{} is not valid TOML; fix it first.",
                f.config_path
            ));
        }
        if f.os == Os::LinuxSystemd && f.vms_running.unwrap_or(0) > 0 && !f.auth_on {
            self.killmode_check(f.vms_running.unwrap_or(0))?;
        }
        // Host.
        let host = match (&a.host, &f.public_ip) {
            (Some(h), _) => h.clone(),
            (None, Some(ip)) => {
                warnings.push(format!(
                    "no --host: using fluxvm.{}.sslip.io (free wildcard DNS for the public address {ip}).",
                    dashes(ip)
                ));
                format!("fluxvm.{}.sslip.io", dashes(ip))
            }
            (None, None) => {
                return refuse(
                    "no --host (or STUDIO_HOST) and this node has no public IPv4 address to build a name from.",
                );
            }
        };
        // Who talks to the daemon without a token.
        let blocking: Vec<_> = f
            .consumers
            .iter()
            .filter(|c| c.has_token != Some(true))
            .collect();
        if !f.auth_on && !blocking.is_empty() && !a.i_have_updated_clients {
            let names: Vec<String> = blocking
                .iter()
                .map(|c| {
                    format!(
                        "{} ({}{})",
                        c.name,
                        c.source,
                        if c.has_token == Some(false) {
                            ", no token"
                        } else {
                            ", cannot tell if it has a token"
                        }
                    )
                })
                .collect();
            return refuse(format!(
                "turning on sign-in turns authentication ON for every request, loopback included, and these clients talk to the daemon without a token: {}. They would get 401 the moment the daemon restarts. Give each the service token first (publish creates Secret {}/{} for them; roll the workload so it reads it), then re-run with --i-have-updated-clients.",
                names.join("; "),
                a.secret_ns(),
                a.secret_name()
            ));
        }
        if !f.consumers.is_empty() {
            warnings.push(format!(
                "ROLLOUT ORDER: {} use the daemon. The service token is written to the Secret {}/{} BEFORE the daemon restarts; workloads read a Secret at start, so roll them (kubectl rollout restart) so they carry the token, and only then expect the restart to be silent.",
                f.consumers.iter().map(|c| c.name.clone()).collect::<Vec<_>>().join(", "),
                a.secret_ns(),
                a.secret_name()
            ));
        }
        // First admin.
        let mut create_admin = None;
        if f.users_count == 0 {
            if a.skip_admin {
                warnings.push(format!("no admin is created now (--skip-admin): Studio shows a setup panel until you run `{}fluxctl user add NAME --role admin` on this host.", if f.os == Os::Macos { "" } else { "sudo " }));
            } else if a.admin_password_stdin {
                if a.apply && !a.yes {
                    return refuse(
                        "--admin-password-stdin needs --yes: stdin carries the password, so it cannot also answer the confirmation question.",
                    );
                }
                match &a.admin_name {
                    Some(n) => create_admin = Some(n.clone()),
                    None => return refuse("--admin-password-stdin needs --admin-name NAME."),
                }
            } else if self.ctx.tty {
                create_admin = Some(a.admin_name.clone().unwrap_or_default());
            } else {
                return refuse(
                    "no Studio user exists, and this is not a terminal, so there is nowhere to type the first admin password (it is never taken from a flag or the environment). Either run `sudo fluxctl user add NAME --role admin` first, run this from a terminal, pass --skip-admin to publish with a setup panel, or pass --admin-name NAME --admin-password-stdin and pipe the password from your secret store.",
                );
            }
        }
        let mut r = Resolved {
            mode,
            host: host.clone(),
            url: String::new(),
            node_address: None,
            gw_port: a.port.unwrap_or(443),
            class: None,
            secret: a
                .tls_secret
                .clone()
                .unwrap_or_else(|| "fluxvm-studio-tls".into()),
            tls: TlsPlan::SelfSigned,
            proxy: None,
            warnings,
            create_admin,
            lb_service: None,
            lb_needs_port: false,
        };
        match mode {
            Mode::Gateway => self.resolve_gateway(&mut r)?,
            Mode::Proxy => self.resolve_proxy(&mut r)?,
        }
        r.url = if mode == Mode::Gateway && r.gw_port != 443 {
            format!("https://{host}:{}/", r.gw_port)
        } else {
            format!("https://{host}/")
        };
        if a.allow_cidr.is_empty() {
            r.warnings.push("no --allow-cidr: the sign-in page is open to everyone who can reach the address. Prefer a VPN or an allow-list.".into());
        } else if mode == Mode::Gateway {
            r.warnings.push(format!(
                "--allow-cidr {} CANNOT be enforced by this command in gateway mode: the node only sees the gateway's pods. Apply it in your gateway controller's client-IP policy or on the load balancer/cloud firewall. Not enforced.",
                a.allow_cidr.join(", ")
            ));
        }
        self.r = Some(r);
        Ok(())
    }

    fn resolve_gateway(&self, r: &mut Resolved) -> Result<()> {
        let (a, f) = (self.a, self.f);
        let Some(k) = &f.kube else {
            return refuse(
                "no Kubernetes API reachable (`kubectl get ns` failed): gateway mode needs one. Use --mode proxy on a plain host, or fix KUBECONFIG.",
            );
        };
        let node = match (&a.node_address, f.node_candidates.first()) {
            (Some(n), _) => n.clone(),
            (None, Some((_, ip))) => ip.clone(),
            (None, None) => {
                return refuse(
                    "cannot find an address of this node that pods can reach (cilium_host, cni0, flannel.1, docker0 all absent). Pass --node-address.",
                );
            }
        };
        r.node_address = Some(node);
        r.class = match &a.gateway_class {
            Some(c) => {
                if !k.classes.iter().any(|(n, _)| n == c) {
                    return refuse(format!(
                        "GatewayClass {c} does not exist (have: {}).",
                        k.classes
                            .iter()
                            .map(|c| c.0.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ));
                }
                Some(c.clone())
            }
            None => {
                let acc: Vec<&str> = k
                    .classes
                    .iter()
                    .filter(|c| c.1)
                    .map(|c| c.0.as_str())
                    .collect();
                match acc.as_slice() {
                    [one] => Some(one.to_string()),
                    [] => {
                        return refuse(
                            "no GatewayClass is Accepted by a controller. Install a Gateway API controller, or pass --gateway-class.",
                        );
                    }
                    many => {
                        return refuse(format!(
                            "several GatewayClasses are Accepted ({}); choose with --gateway-class.",
                            many.join(", ")
                        ));
                    }
                }
            }
        };
        r.gw_port = render::choose_port(
            a.port,
            &k.gateways,
            (&a.namespace, "fluxvm-studio"),
            f.daemon_port,
        )?;
        if r.gw_port == f.daemon_port {
            return refuse("the listener port equals the daemon port.");
        }
        // TLS.
        r.tls = match (&a.tls_secret, &a.cert_manager_issuer) {
            (Some(_), Some(_)) => {
                return refuse(
                    "--tls-secret and --cert-manager-issuer are alternatives; give one.",
                );
            }
            (Some(s), None) => TlsPlan::ExistingSecret(s.clone()),
            (None, Some(i)) => {
                if !k.cert_manager {
                    return refuse(
                        "--cert-manager-issuer given but cert-manager is not installed (no certificates.cert-manager.io CRD).",
                    );
                }
                TlsPlan::CertManager {
                    issuer: i.clone(),
                    kind: a.cert_manager_issuer_kind.clone(),
                }
            }
            (None, None) => TlsPlan::SelfSigned,
        };
        // The controller's LoadBalancer Service that has to carry the listener port.
        let used: Vec<u16> = k.gateways.iter().flat_map(|g| g.ports.clone()).collect();
        let lb = match &a.gateway_service {
            Some(s) => s.split_once('/').and_then(|(n, m)| {
                k.lb_services
                    .iter()
                    .find(|l| l.namespace == n && l.name == m)
            }),
            None => {
                let c: Vec<_> = k
                    .lb_services
                    .iter()
                    .filter(|l| l.ports.iter().any(|p| used.contains(p)))
                    .collect();
                if c.len() == 1 { Some(c[0]) } else { None }
            }
        };
        if let Some(lb) = lb {
            r.lb_service = Some((lb.namespace.clone(), lb.name.clone()));
            r.lb_needs_port = !lb.ports.contains(&r.gw_port);
            if r.lb_needs_port {
                r.warnings.push(format!(
                    "the controller's LoadBalancer Service {}/{} does not expose port {}. That Service is SHARED infrastructure of your gateway controller; without it clients cannot reach the listener. {}",
                    lb.namespace, lb.name, r.gw_port,
                    if a.allow_modify_gateway_service { "--allow-modify-gateway-service is set: the port will be added after its YAML is backed up." } else { "Re-run with --allow-modify-gateway-service to add it (its YAML is backed up first), or add the port yourself." }
                ));
            }
        } else if a.gateway_service.is_some() {
            return refuse("--gateway-service names a LoadBalancer Service that does not exist.");
        } else {
            r.warnings.push("could not tell which LoadBalancer Service carries your gateway's ports; if clients cannot connect to the listener port, add it there (--gateway-service NAMESPACE/NAME with --allow-modify-gateway-service does it).".into());
        }
        if f.socket_proxyd.is_none() {
            return refuse(
                "systemd-socket-proxyd was not found (/lib/systemd/systemd-socket-proxyd, /usr/lib/systemd/..., /usr/libexec/systemd/...). Install the systemd package that provides it.",
            );
        }
        Ok(())
    }

    fn resolve_proxy(&self, r: &mut Resolved) -> Result<()> {
        let (a, f) = (self.a, self.f);
        r.proxy = match (a.proxy, f.proxies.as_slice()) {
            (Some(p), have) if have.contains(&p) => Some(p),
            (Some(p), _) => return refuse(format!("--proxy {p:?} is not installed here.")),
            (None, [one]) => Some(*one),
            (None, []) => {
                if self.dry {
                    r.warnings.push("neither Caddy nor nginx is installed: install one (or pass --proxy once it is); the plan below shows the Caddy block.".into());
                    Some(ProxyKind::Caddy)
                } else {
                    return refuse(
                        "no supported reverse proxy found (caddy, nginx). Install one, then re-run, or use the printed blocks in docs/public-access.md.",
                    );
                }
            }
            (None, _) => {
                return refuse(
                    "both caddy and nginx are installed; choose with --proxy caddy|nginx.",
                );
            }
        };
        r.tls = match (&a.tls_cert, &a.tls_key) {
            (Some(c), Some(k)) => TlsPlan::UserFiles {
                cert: c.clone(),
                key: k.clone(),
            },
            (None, None) if r.proxy == Some(ProxyKind::Caddy) => TlsPlan::ProxyAutomatic,
            (None, None) => TlsPlan::SelfSigned,
            _ => return refuse("--tls-cert and --tls-key go together."),
        };
        Ok(())
    }

    // ---------------------------------------------------------------------------------------- primitives
    fn save_state(&mut self) -> Result<()> {
        if self.dry {
            return Ok(());
        }
        self.st.updated_unix = self.ctx.now;
        let t = serde_json::to_string_pretty(&self.st)? + "\n";
        self.write_raw(STATE_PATH, t.as_bytes(), 0o600)
    }

    fn write_raw(&self, path: &str, data: &[u8], mode: u32) -> Result<()> {
        use std::io::Write as _;
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        let p = self.ctx.p(path);
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
        }
        let tmp = p.with_extension(format!("tmp{}", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)
            .with_context(|| format!("writing {}", tmp.display()))?;
        f.write_all(data)?;
        f.sync_all()?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode))?;
        std::fs::rename(&tmp, &p).with_context(|| format!("replacing {path}"))?;
        Ok(())
    }

    fn record(&mut self, c: Change) -> Result<()> {
        self.changed += 1;
        self.run_changes.push(c.clone());
        let have = self.st.changes.iter_mut().find(|e| match (&c, &**e) {
            (Change::FileModified { path: a, .. }, Change::FileModified { path: b, .. })
            | (Change::FileCreated { path: a, .. }, Change::FileCreated { path: b, .. })
            | (Change::ModeChanged { path: a, .. }, Change::ModeChanged { path: b, .. }) => a == b,
            (Change::FileModified { path: a, .. }, Change::FileCreated { path: b, .. }) => a == b,
            _ => *e == &c,
        });
        match (have, &c) {
            (
                Some(Change::FileModified { after_sha256, .. }),
                Change::FileModified {
                    after_sha256: n, ..
                },
            ) => *after_sha256 = n.clone(),
            (Some(_), _) => {}
            (None, _) => self.st.changes.push(c),
        }
        self.save_state()
    }

    fn backup(&self, path: &str) -> Result<String> {
        let name = path.trim_start_matches('/').replace('/', "_");
        let mut i = 0;
        loop {
            let b = format!(
                "{BACKUP_DIR}/{}-{name}{}",
                self.ctx.now,
                if i == 0 {
                    String::new()
                } else {
                    format!(".{i}")
                }
            );
            if !self.ctx.p(&b).exists() {
                let data = std::fs::read(self.ctx.p(path))?;
                self.write_raw(&b, &data, 0o600)?;
                return Ok(b);
            }
            i += 1;
        }
    }

    /// Write a file if it differs (content or mode). `show` is the text to display in the plan (None for secrets).
    pub fn put(
        &mut self,
        path: &str,
        content: &[u8],
        mode: u32,
        show: Option<&str>,
    ) -> Result<bool> {
        let real = self.ctx.p(path);
        let existing = std::fs::read(&real).ok();
        let cur_mode = mode_of(&real);
        if existing.as_deref() == Some(content) {
            if cur_mode == Some(mode) {
                self.line("=", &format!("{path} unchanged ({mode:04o})"));
                return Ok(false);
            }
            self.line(
                "~",
                &format!("{path}: mode {:04o} -> {mode:04o}", cur_mode.unwrap_or(0)),
            );
            if self.dry {
                self.changed += 1;
            } else {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::set_permissions(&real, std::fs::Permissions::from_mode(mode))?;
                self.record(Change::ModeChanged {
                    path: path.into(),
                    before_mode: format!("{:04o}", cur_mode.unwrap_or(0)),
                })?;
            }
            return Ok(true);
        }
        let verb = if existing.is_some() {
            "update (backup first)"
        } else {
            "create"
        };
        self.line(
            if existing.is_some() { "~" } else { "+" },
            &format!(
                "{verb} {path} ({mode:04o}{})",
                if show.is_none() {
                    ", content not shown"
                } else {
                    ""
                }
            ),
        );
        if let Some(s) = show {
            self.body(s);
        }
        if self.dry {
            self.changed += 1;
            return Ok(true);
        }
        let change = if existing.is_some() {
            let b = self.backup(path)?;
            Change::FileModified {
                path: path.into(),
                backup: b,
                before_sha256: sha256_hex(existing.as_deref().unwrap()),
                after_sha256: sha256_hex(content),
                before_mode: format!("{:04o}", cur_mode.unwrap_or(0o644)),
            }
        } else {
            Change::FileCreated {
                path: path.into(),
                mode: format!("{mode:04o}"),
            }
        };
        self.write_raw(path, content, mode)?;
        self.record(change)?;
        Ok(true)
    }

    fn exec(&mut self, prog: &str, args: &[&str], stdin: Option<&[u8]>) -> Result<runner::Out> {
        let shown = format!("{prog} {}", args.join(" "));
        if self.dry {
            self.line(">", &format!("run: {shown}"));
            return Ok(runner::Out::success(""));
        }
        self.line(">", &shown);
        let o = self.ctx.run.run(prog, args, stdin);
        if !o.ok() {
            return Err(anyhow!(
                "`{shown}` failed ({}): {}",
                o.code,
                o.stderr.trim()
            ));
        }
        Ok(o)
    }

    fn query(&self, prog: &str, args: &[&str]) -> runner::Out {
        self.ctx.run.run(prog, args, None)
    }

    fn killmode_check(&self, vms: u32) -> Result<()> {
        let km = self
            .query("systemctl", &["show", "fluxvm", "-p", "KillMode"])
            .stdout;
        if km.contains("KillMode=") && !km.contains("KillMode=process") {
            return refuse(format!(
                "{vms} VM(s) are running and fluxvm.service has {} (not KillMode=process): restarting would kill them. Update the unit first (packaging/systemd/fluxvm.service) or stop the VMs.",
                km.trim()
            ));
        }
        Ok(())
    }

    fn systemd(&self) -> bool {
        self.f.os == Os::LinuxSystemd
    }

    fn ensure_unit(&mut self, unit: &str, files_changed: bool) -> Result<()> {
        let active = self
            .query("systemctl", &["is-active", "--quiet", unit])
            .ok();
        let enabled = self
            .query("systemctl", &["is-enabled", "--quiet", unit])
            .ok();
        if files_changed {
            self.exec("systemctl", &["daemon-reload"], None)?;
        }
        if !enabled || !active {
            self.exec("systemctl", &["enable", "--now", unit], None)?;
            if !enabled && !self.dry {
                self.record(Change::UnitEnabled { unit: unit.into() })?;
            }
            if !enabled && self.dry {
                self.changed += 1;
            }
        } else if files_changed {
            self.exec("systemctl", &["restart", unit], None)?;
        } else {
            self.line("=", &format!("{unit} enabled and active"));
        }
        Ok(())
    }

    // ------------------------------------------------------------------------------------------- steps
    pub fn run_steps(&mut self) -> Result<()> {
        let r = self.r().clone();
        self.step("Credential file modes");
        self.step_modes()?;
        self.step("Service token for machine clients");
        self.step_token()?;
        if matches!(r.tls, TlsPlan::SelfSigned) {
            self.step("TLS certificate (self-signed, 90 days)");
            self.step_cert()?;
        } else {
            self.step("TLS certificate");
            self.line(
                "=",
                &match &r.tls {
                    TlsPlan::ExistingSecret(s) => {
                        format!("using the existing Secret {s}; nothing is generated")
                    }
                    TlsPlan::CertManager { issuer, kind } => format!(
                        "cert-manager issues it from {kind} {issuer}; nothing is generated here"
                    ),
                    TlsPlan::UserFiles { cert, .. } => {
                        format!("using your certificate {cert}; nothing is generated")
                    }
                    _ => "Caddy obtains its own certificate; nothing is generated here".to_string(),
                },
            );
        }
        self.step("Daemon configuration (sign-in, trusted proxy, service token)");
        self.step_config()?;
        self.step("First admin");
        self.step_admin()?;
        if r.mode == Mode::Gateway {
            self.step("Kubernetes: namespace, service-token Secret, TLS Secret");
            self.step_kube_secrets()?;
        }
        self.step("Restart the daemon (only if needed) and check it");
        self.step_restart()?;
        match r.mode {
            Mode::Gateway => {
                self.step("Pod-network forwarder (systemd socket activation; the daemon stays on loopback)");
                self.step_forwarder()?;
            }
            Mode::Proxy => {
                self.step("Reverse proxy on this host");
                self.step_proxy()?;
            }
        }
        self.step("Firewall");
        self.step_firewall()?;
        if r.mode == Mode::Gateway {
            self.step("Gateway API objects");
            self.step_gateway()?;
        }
        Ok(())
    }

    fn step_modes(&mut self) -> Result<()> {
        let n0 = self.changed;
        let mut paths = vec![
            self.f.config_path.clone(),
            self.f.users_file.clone(),
            KEY_FILE.to_string(),
            token_path(&self.a.service_token_name),
        ];
        paths.dedup();
        for p in paths {
            let real = self.ctx.p(&p);
            let Some(m) = mode_of(&real) else { continue };
            let creds = std::fs::read_to_string(&real)
                .map(|t| render::has_credentials(&t))
                .unwrap_or(false);
            if creds && m & 0o077 != 0 {
                self.line(
                    "~",
                    &format!("{p} holds credentials and is mode {m:04o}: chmod 0600"),
                );
                if !self.dry {
                    use std::os::unix::fs::PermissionsExt as _;
                    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600))?;
                    self.record(Change::ModeChanged {
                        path: p,
                        before_mode: format!("{m:04o}"),
                    })?;
                } else {
                    self.changed += 1;
                }
            }
        }
        if self.changed == n0 {
            self.line(
                "=",
                "every file holding credentials is 0600 (or does not exist yet)",
            );
        }
        Ok(())
    }

    fn gen_token(&self) -> String {
        let mut b = [0u8; 32];
        (self.ctx.rng.borrow_mut())(&mut b);
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    fn step_token(&mut self) -> Result<()> {
        let path = token_path(&self.a.service_token_name);
        let in_cfg = self
            .f
            .config_raw
            .as_deref()
            .and_then(|c| render::config_token(c, &self.a.service_token_name));
        let on_disk = self.ctx.read_token_file(&path);
        let token = match (&on_disk, &in_cfg, self.a.rotate_service_token) {
            (_, _, true) => self.gen_token(),
            (Some(t), Some(c), false) if t != c => {
                return refuse(format!(
                    "the token file {path} and the [[auth.tokens]] entry '{}' in {} hold different values. Nothing is overwritten silently: pass --rotate-service-token to make a new one (clients must then be given it), or fix one of them.",
                    self.a.service_token_name, self.f.config_path
                ));
            }
            (Some(t), _, false) => t.clone(),
            (None, Some(c), false) => {
                self.line("~", &format!("adopting the existing token '{}' from the config into {path} (the value is not changed)", self.a.service_token_name));
                c.clone()
            }
            (None, None, false) => self.gen_token(),
        };
        self.ctx.secrets.borrow_mut().push(token.clone());
        if self.dry && on_disk.is_none() {
            self.line("+", &format!("create {path} (0600): a random 256-bit token from /dev/urandom; never printed, never on a command line"));
            self.changed += 1;
        } else if self.dry && on_disk.as_deref() != Some(&token) {
            self.line(
                "~",
                &format!("replace {path} with a new token (--rotate-service-token)"),
            );
            self.changed += 1;
        } else if self.dry {
            self.line("=", &format!("{path} unchanged (0600)"));
        } else {
            let dir_ok = self.ctx.p(SECRET_DIR).exists();
            if !dir_ok {
                use std::os::unix::fs::PermissionsExt as _;
                std::fs::create_dir_all(self.ctx.p(SECRET_DIR))?;
                std::fs::set_permissions(
                    self.ctx.p(SECRET_DIR),
                    std::fs::Permissions::from_mode(0o700),
                )?;
            }
            self.put(&path, format!("{token}\n").as_bytes(), 0o600, None)?;
        }
        self.token = Some(token.clone());
        self.st.service_token_name = self.a.service_token_name.clone();
        self.st.service_token_file = path;
        self.st.service_token_sha256_prefix = sha256_hex(token.as_bytes())[..8].to_string();
        self.st.service_token_secret = self.a.service_token_secret.clone();
        Ok(())
    }

    fn step_cert(&mut self) -> Result<()> {
        let host = self.r().host.clone();
        let crt_real = self.ctx.p(CERT_FILE);
        let fresh = crt_real.exists()
            && self.st.tls_host == host
            && self
                .query(
                    "openssl",
                    &[
                        "x509",
                        "-checkend",
                        &RENEW_SECS.to_string(),
                        "-noout",
                        "-in",
                        &crt_real.display().to_string(),
                    ],
                )
                .ok()
            && self.ctx.p(KEY_FILE).exists();
        if fresh {
            self.line(
                "=",
                &format!("{CERT_FILE} valid for more than 30 days and names {host}"),
            );
            return Ok(());
        }
        let (crt, key) = self.make_cert(&host)?;
        self.st.tls_host = host.clone();
        self.st.tls_not_after_unix = Some(self.ctx.now + 90 * 86400);
        if self.dry {
            self.line("+", &format!("create {CERT_FILE} (0644) and {KEY_FILE} (0600): self-signed, SAN {host}, 90 days; the key is never printed"));
            self.changed += 1;
            return Ok(());
        }
        let _ = (&crt, &key);
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::create_dir_all(self.ctx.p(CERT_DIR))?;
        std::fs::set_permissions(self.ctx.p(CERT_DIR), std::fs::Permissions::from_mode(0o700))?;
        self.put(KEY_FILE, key.as_bytes(), 0o600, None)?;
        self.put(CERT_FILE, crt.as_bytes(), 0o644, None)?;
        Ok(())
    }

    fn make_cert(&self, host: &str) -> Result<(String, String)> {
        use rcgen::{CertificateParams, DnType, KeyPair, SanType};
        let key = KeyPair::generate().map_err(|e| anyhow!("generating a key: {e}"))?;
        let mut p = CertificateParams::new(Vec::<String>::new()).map_err(|e| anyhow!("{e}"))?;
        p.subject_alt_names = vec![match host.parse::<std::net::IpAddr>() {
            Ok(ip) => SanType::IpAddress(ip),
            Err(_) => SanType::DnsName(
                host.to_string()
                    .try_into()
                    .map_err(|e| anyhow!("host name {host}: {e}"))?,
            ),
        }];
        p.distinguished_name.push(DnType::CommonName, host);
        p.not_before = time::OffsetDateTime::from_unix_timestamp(self.ctx.now - 3600)?;
        p.not_after = time::OffsetDateTime::from_unix_timestamp(self.ctx.now + 90 * 86400)?;
        let cert = p.self_signed(&key).map_err(|e| anyhow!("signing: {e}"))?;
        Ok((cert.pem(), key.serialize_pem()))
    }

    fn step_config(&mut self) -> Result<()> {
        let raw = self.f.config_raw.clone().unwrap_or_default();
        let token = self.token.clone().context("token step did not run")?;
        let edit = ConfigEdit {
            users_file: &self.f.users_file,
            token_name: &self.a.service_token_name,
            token_value: &token,
            replace_token: self.a.rotate_service_token,
        };
        let new = render::edit_config(&raw, &edit)?;
        // Validate with the same linter as `fluxctl config check`.
        let findings =
            fluxvm_core::config_lint::lint_str(&new, &fluxvm_core::config_lint::LintEnv::OFFLINE);
        let errs: Vec<_> = findings
            .iter()
            .filter(|f| f.severity == fluxvm_core::config_lint::Severity::Error)
            .collect();
        if !errs.is_empty() {
            return refuse(format!(
                "the edited config would not pass `fluxctl config check`: {}. Nothing was written.",
                errs.iter()
                    .map(|f| format!("{}: {}", f.key, f.message))
                    .collect::<Vec<_>>()
                    .join("; ")
            ));
        }
        for w in findings
            .iter()
            .filter(|f| f.severity == fluxvm_core::config_lint::Severity::Warning)
        {
            self.ctx.say(&format!(
                "      config check warning: {}: {}",
                w.key, w.message
            ));
        }
        let shown = if self.bodies {
            // The diff in words: never the token value.
            let mut s = String::new();
            for (k, v) in [
                ("auth.users_file", format!("\"{}\"", self.f.users_file)),
                ("auth.trusted_proxy", "true".into()),
            ] {
                s.push_str(&format!("set {k} = {v}\n"));
            }
            s.push_str(&format!(
                "ensure [[auth.tokens]] name = \"{}\" role = \"admin\" token = <from {}>\n",
                self.a.service_token_name,
                token_path(&self.a.service_token_name)
            ));
            s.push_str("(comments and layout are kept; the file stays mode 0600)");
            Some(s)
        } else {
            None
        };
        let changed = self.put(
            &self.f.config_path.clone(),
            new.as_bytes(),
            0o600,
            Some(shown.as_deref().unwrap_or("")),
        )?;
        self.config_changed = changed && new != raw;
        Ok(())
    }

    fn step_admin(&mut self) -> Result<()> {
        let Some(name) = self.r().create_admin.clone() else {
            self.line(
                "=",
                &format!(
                    "{} user(s) already exist or none requested",
                    self.f.users_count
                ),
            );
            return Ok(());
        };
        if self.dry {
            self.line("+", &format!("create the first admin{} in {} (0600, argon2id hash only): the password is asked at a hidden prompt{}", if name.is_empty() { String::new() } else { format!(" '{name}'") }, self.f.users_file, if self.a.admin_password_stdin { " (one line from stdin)" } else { "" }));
            self.changed += 1;
            return Ok(());
        }
        let name = if name.is_empty() {
            (self.ctx.ask_name)().context("no admin name given")?
        } else {
            name
        };
        if !fluxvm_core::users::valid_name(&name) {
            return refuse("a user name is 1 to 64 letters, digits, '.', '_', '-' or '@'");
        }
        let pw = (self.ctx.password.borrow_mut())(true)?;
        crate::user_cmd::check_password(&pw)?;
        self.ctx.secrets.borrow_mut().push(pw.clone());
        let hash = fluxvm_core::passwd::hash_password(&pw)?;
        let users = vec![fluxvm_core::config::AuthUser {
            name: name.clone(),
            role: fluxvm_core::config::Role::Admin,
            password_hash: hash,
            tenant: None,
        }];
        let path = self.f.users_file.clone();
        if let Some(d) = self.ctx.p(&path).parent() {
            std::fs::create_dir_all(d)?;
        }
        let existed = self.ctx.p(&path).exists();
        let before = existed.then(|| self.backup(&path)).transpose()?;
        fluxvm_core::users::save(&self.ctx.p(&path), &users)?;
        match before {
            None => self.record(Change::FileCreated {
                path: path.clone(),
                mode: "0600".into(),
            })?,
            Some(b) => {
                let after = std::fs::read(self.ctx.p(&path))?;
                self.record(Change::FileModified {
                    path: path.clone(),
                    backup: b.clone(),
                    before_sha256: sha256_hex(&std::fs::read(self.ctx.p(&b))?),
                    after_sha256: sha256_hex(&after),
                    before_mode: "0600".into(),
                })?
            }
        }
        self.line(
            "+",
            &format!("created admin '{name}' in {path} (hash only)"),
        );
        Ok(())
    }

    fn kube_get(&self, kind: &str, ns: Option<&str>, name: &str) -> Option<serde_json::Value> {
        let mut args = vec!["get", kind, name, "-o", "json"];
        if let Some(n) = ns {
            args.extend(["-n", n]);
        }
        let o = self.query("kubectl", &args);
        if !o.ok() {
            return None;
        }
        serde_json::from_str(&o.stdout).ok()
    }

    fn kube_apply(&mut self, yaml: &str) -> Result<()> {
        self.exec("kubectl", &["apply", "-f", "-"], Some(yaml.as_bytes()))
            .map(|_| ())
    }

    fn step_kube_secrets(&mut self) -> Result<()> {
        let (ns, a) = (self.a.namespace.clone(), self.a.clone());
        // Our namespace.
        if self.kube_get("namespace", None, &ns).is_none() {
            self.line("+", &format!("create namespace {ns}"));
            self.body(&render::namespace_yaml(&ns));
            self.kube_apply(&render::namespace_yaml(&ns))?;
            if self.dry {
                self.changed += 1
            } else {
                self.record(Change::KubeCreated {
                    api_kind: "namespace".into(),
                    namespace: String::new(),
                    name: ns.clone(),
                })?;
            }
        } else {
            self.line("=", &format!("namespace {ns} exists"));
        }
        // The token Secret.
        let (sns, sname) = (a.secret_ns(), a.secret_name());
        let token = self.token.clone().context("no token")?;
        if self.kube_get("namespace", None, &sns).is_none() && !self.dry
            || (self.dry && self.kube_get("namespace", None, &sns).is_none())
        {
            self.line("!", &format!("namespace {sns} does not exist: the service token Secret {sns}/{sname} is NOT created. Create the namespace (your consumer's) and re-run, or pass --service-token-secret NS/NAME."));
        } else {
            let want = base64_of(&token);
            let cur = self.kube_get("secret", Some(&sns), &sname);
            let same =
                cur.as_ref().and_then(|c| c["data"]["token"].as_str()) == Some(want.as_str());
            if same {
                self.line("=", &format!("Secret {sns}/{sname} holds the token"));
            } else {
                self.line(
                    if cur.is_some() { "~" } else { "+" },
                    &format!(
                        "{} Secret {sns}/{sname} (key `token`, from {}; the value is not shown)",
                        if cur.is_some() { "update" } else { "create" },
                        token_path(&a.service_token_name)
                    ),
                );
                let yaml = render::token_secret_yaml(&sns, &sname, &token);
                if !self.dry {
                    let backup = if let Some(c) = &cur {
                        let b = format!("{BACKUP_DIR}/{}-secret-{sns}-{sname}.json", self.ctx.now);
                        self.write_raw(&b, c.to_string().as_bytes(), 0o600)?;
                        Some(b)
                    } else {
                        None
                    };
                    self.kube_apply(&yaml)?;
                    self.record(match backup {
                        Some(b) => Change::KubeSecretUpdated {
                            namespace: sns.clone(),
                            name: sname.clone(),
                            backup: b,
                        },
                        None => Change::KubeCreated {
                            api_kind: "secret".into(),
                            namespace: sns.clone(),
                            name: sname.clone(),
                        },
                    })?;
                } else {
                    self.changed += 1;
                }
            }
        }
        // TLS.
        match self.r().tls.clone() {
            TlsPlan::SelfSigned => {
                let secret = self.r().secret.clone();
                let crt = std::fs::read(self.ctx.p(CERT_FILE)).ok();
                let key = std::fs::read(self.ctx.p(KEY_FILE)).ok();
                let cur = self.kube_get("secret", Some(&ns), &secret);
                match (crt, key) {
                    (Some(c), Some(k)) => {
                        let same = cur
                            .as_ref()
                            .map(|s| s["data"]["tls.crt"].as_str() == Some(&base64_of_bytes(&c)))
                            .unwrap_or(false);
                        if same {
                            self.line(
                                "=",
                                &format!("TLS Secret {ns}/{secret} matches {CERT_FILE}"),
                            );
                        } else if cur.as_ref().is_some_and(|s| {
                            s["metadata"]["labels"][render::LABEL_KEY] != render::LABEL_VAL
                        }) {
                            return refuse(format!(
                                "Secret {ns}/{secret} exists and was not made by publish; use --tls-secret {secret} to use it, or another --namespace."
                            ));
                        } else {
                            self.line(if cur.is_some() { "~" } else { "+" }, &format!("TLS Secret {ns}/{secret} from {CERT_FILE} and {KEY_FILE} (kubernetes.io/tls; the key is not shown)"));
                            self.kube_apply(&render::tls_secret_yaml(&ns, &secret, &c, &k))?;
                            if !self.dry && cur.is_none() {
                                self.record(Change::KubeCreated {
                                    api_kind: "secret".into(),
                                    namespace: ns.clone(),
                                    name: secret,
                                })?;
                            } else if self.dry {
                                self.changed += 1
                            }
                        }
                    }
                    _ => {
                        self.line(
                            "+",
                            &format!(
                                "TLS Secret {ns}/{secret} from the certificate created in step 3"
                            ),
                        );
                        self.changed += 1;
                    }
                }
            }
            TlsPlan::ExistingSecret(s) => {
                if self.kube_get("secret", Some(&ns), &s).is_none() {
                    return refuse(format!(
                        "--tls-secret {s}: no such Secret in namespace {ns} (it must be a kubernetes.io/tls Secret in the Gateway's namespace)."
                    ));
                }
                self.line("=", &format!("using existing TLS Secret {ns}/{s}"));
            }
            TlsPlan::CertManager { issuer, kind } => {
                let o = render::certificate_object(
                    &ns,
                    &self.r().host,
                    &self.r().secret,
                    &issuer,
                    &kind,
                );
                self.kube_put(&o)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn kube_put(&mut self, o: &KubeObj) -> Result<()> {
        let ns = self.a.namespace.clone();
        let hash = sha256_hex(o.yaml.as_bytes());
        let cur = self.kube_get(o.api_kind, Some(&ns), &o.name);
        let label =
            |c: &serde_json::Value| c["metadata"]["labels"][render::LABEL_KEY] == render::LABEL_VAL;
        match &cur {
            Some(c) if !label(c) => {
                return refuse(format!(
                    "{} {ns}/{} exists and was not created by `studio publish` (no {} label). Delete it, or use another --namespace.",
                    o.api_kind,
                    o.name,
                    render::LABEL_KEY
                ));
            }
            Some(c)
                if c["metadata"]["annotations"]["fluxvm.zyvor.dev/publish-sha256"]
                    == hash.as_str() =>
            {
                self.line("=", &format!("{} {ns}/{} unchanged", o.api_kind, o.name));
                return Ok(());
            }
            _ => {}
        }
        self.line(
            if cur.is_some() { "~" } else { "+" },
            &format!(
                "{} {} {ns}/{}",
                if cur.is_some() { "update" } else { "create" },
                o.api_kind,
                o.name
            ),
        );
        self.body(&o.yaml);
        let yaml = o.yaml.replacen(
            "metadata:\n",
            &format!("metadata:\n  annotations:\n    fluxvm.zyvor.dev/publish-sha256: {hash}\n"),
            1,
        );
        self.kube_apply(&yaml)?;
        if self.dry {
            self.changed += 1;
        } else if cur.is_none() {
            self.record(Change::KubeCreated {
                api_kind: o.api_kind.into(),
                namespace: ns,
                name: o.name.clone(),
            })?;
        } else {
            self.changed += 1;
        }
        Ok(())
    }

    fn healthy(&self) -> bool {
        self.ctx
            .curl(
                &format!("{}/healthz", self.daemon_base()),
                &CurlOpts {
                    max_time: 3,
                    ..Default::default()
                },
            )
            .map(|r| r.status == 200)
            .unwrap_or(false)
    }

    fn restart_daemon(&mut self) -> Result<()> {
        if self.f.os == Os::Macos {
            // Unreachable through --apply (refused in `resolve`); kept so a future macOS apply cannot restart a guessed label.
            bail!(
                "macOS: restart the daemon yourself: {}",
                crate::daemon_service::restart_text(true, self.f.mac_uid, &self.f.mac_labels)
            );
        } else {
            self.exec("systemctl", &["restart", "fluxvm"], None)?;
        }
        Ok(())
    }

    fn step_restart(&mut self) -> Result<()> {
        let need = self.config_changed || !self.f.daemon_active;
        if !need {
            self.line(
                "=",
                "configuration unchanged and the daemon is running: no restart",
            );
            return Ok(());
        }
        let vms = self.f.vms_running;
        let n = vms
            .map(|v| v.to_string())
            .unwrap_or_else(|| "an unknown number of".into());
        if self.systemd() {
            self.line("i", &format!("{n} VM(s) running. fluxvm.service uses KillMode=process: the QEMU children survive a daemon restart and are re-attached."));
        } else {
            self.line(
                "i",
                &format!(
                    "{n} VM(s) running. Restart the daemon with: {} (then check `fluxctl ps`).",
                    crate::daemon_service::restart_text(true, self.f.mac_uid, &self.f.mac_labels)
                ),
            );
        }
        if self.systemd() && vms.unwrap_or(0) > 0 {
            self.killmode_check(vms.unwrap_or(0))?;
        }
        if self.dry {
            self.line(">", "run: restart the daemon, wait for /healthz, compare the VM count; on failure restore the config and restart again");
            self.changed += 1;
            return Ok(());
        }
        self.restart_daemon()?;
        self.restarted = true;
        let mut ok = false;
        for _ in 0..15 {
            if self.healthy() {
                ok = true;
                break;
            }
            (self.ctx.sleep)(std::time::Duration::from_secs(2));
        }
        if !ok {
            return Err(anyhow!(
                "the daemon did not become healthy after the restart; rolling the configuration back"
            ));
        }
        self.line("=", "daemon healthy after the restart");
        Ok(())
    }

    fn step_forwarder(&mut self) -> Result<()> {
        let r = self.r().clone();
        let addr = r.node_address.clone().unwrap();
        let proxyd = self.f.socket_proxyd.clone().unwrap();
        let dp = self.f.daemon_port;
        let s = render::socket_unit(&addr, dp);
        let v = render::proxy_service_unit(&proxyd, dp);
        let c1 = self.put(
            &format!("/etc/systemd/system/{}", render::PROXY_SOCKET),
            s.as_bytes(),
            0o644,
            Some(&s),
        )?;
        let c2 = self.put(
            &format!("/etc/systemd/system/{}", render::PROXY_SERVICE),
            v.as_bytes(),
            0o644,
            Some(&v),
        )?;
        self.ensure_unit(render::PROXY_SOCKET, c1 || c2)
    }

    fn step_proxy(&mut self) -> Result<()> {
        let r = self.r().clone();
        let kind = r.proxy.unwrap();
        let cert = match &r.tls {
            TlsPlan::UserFiles { cert, key } => Some((cert.as_str(), key.as_str())),
            TlsPlan::SelfSigned => Some((CERT_FILE, KEY_FILE)),
            _ => None,
        };
        let block =
            render::proxy_block(kind, &r.host, self.f.daemon_port, &self.a.allow_cidr, cert);
        let mac = self.f.os == Os::Macos;
        let changed = match kind {
            ProxyKind::Nginx => {
                if mac {
                    self.line("!", "nginx on macOS is not configured by publish (Homebrew layouts differ): put this server block in your nginx config yourself.");
                    self.body(&block);
                    return Ok(());
                }
                let main = std::fs::read_to_string(self.ctx.p("/etc/nginx/nginx.conf"))
                    .unwrap_or_default();
                if !self.dry && !main.contains("conf.d/*.conf") {
                    return refuse(
                        "/etc/nginx/nginx.conf does not include conf.d/*.conf; publish will not edit it. Add `include /etc/nginx/conf.d/*.conf;` in the http block and re-run.",
                    );
                }
                let c = self.put(render::NGINX_CONF, block.as_bytes(), 0o644, Some(&block))?;
                if c {
                    self.exec("nginx", &["-t"], None)?;
                }
                c
            }
            ProxyKind::Caddy => {
                let dir = if mac {
                    "/opt/homebrew/etc"
                } else {
                    "/etc/caddy"
                };
                let file = format!("{dir}/fluxvm-studio.caddy");
                let main = format!("{dir}/Caddyfile");
                let c = self.put(&file, block.as_bytes(), 0o644, Some(&block))?;
                let cur = std::fs::read_to_string(self.ctx.p(&main)).unwrap_or_default();
                let imp = "import fluxvm-studio.caddy";
                let c2 = if cur.lines().any(|l| l.trim() == imp) {
                    self.line("=", &format!("{main} already imports it"));
                    false
                } else {
                    let new = format!(
                        "{cur}{}\n# {}\n{imp}\n",
                        if cur.ends_with('\n') || cur.is_empty() {
                            ""
                        } else {
                            "\n"
                        },
                        render::MARK
                    );
                    self.put(
                        &main,
                        new.as_bytes(),
                        mode_of(&self.ctx.p(&main)).unwrap_or(0o644),
                        Some(&format!("append: {imp}")),
                    )?
                };
                if c || c2 {
                    self.exec(
                        "caddy",
                        &["validate", "--config", &main, "--adapter", "caddyfile"],
                        None,
                    )?;
                }
                c || c2
            }
        };
        if changed {
            if mac {
                self.exec(
                    "caddy",
                    &[
                        "reload",
                        "--config",
                        "/opt/homebrew/etc/Caddyfile",
                        "--adapter",
                        "caddyfile",
                    ],
                    None,
                )?;
            } else {
                let unit = if kind == ProxyKind::Nginx {
                    "nginx"
                } else {
                    "caddy"
                };
                self.exec("systemctl", &["reload", unit], None)?;
            }
        }
        Ok(())
    }

    fn step_firewall(&mut self) -> Result<()> {
        let dp = self.f.daemon_port;
        if self.a.no_firewall {
            self.line("!", "--no-firewall: not applied");
            return Ok(());
        }
        if self.f.os == Os::Macos {
            self.line("!", &render::pf_note(dp));
            return Ok(());
        }
        let ifaces = self.f.public_ifaces.clone();
        if ifaces.is_empty() {
            self.line("!", "not applied: cannot tell the public interface (no default route). Pass --public-interface.");
            return Ok(());
        }
        let covered = ifaces.join(", ");
        self.line(
            "i",
            &format!("the daemon port is dropped on: {covered}. Loopback and every interface not named here are untouched."),
        );
        // The pod-network interfaces publish knows (where the node address lives) are left alone on purpose: the gateway
        // reaches the forwarder through them.
        let (pods, others): (Vec<&String>, Vec<&String>) = self
            .f
            .uncovered_ifaces
            .iter()
            .partition(|i| self.f.node_candidates.iter().any(|(n, _)| n == *i));
        if !pods.is_empty() {
            let pods: Vec<&str> = pods.iter().map(|s| s.as_str()).collect();
            self.line(
                "i",
                &format!(
                    "left alone on purpose (pod or node network, the gateway reaches the forwarder through it): {}.",
                    pods.join(", ")
                ),
            );
        }
        if !others.is_empty() {
            let others: Vec<&str> = others.iter().map(|s| s.as_str()).collect();
            self.line(
                "!",
                &format!(
                    "NOT covered (they carry an address and are not named): {}. Publish cannot tell a LAN interface from a pod network, and dropping on a pod interface would cut the gateway off from the forwarder, so it leaves them alone. For a LAN or VPN interface add `--public-interface NAME` (repeatable); the daemon itself listens on loopback only, so this is a second layer.",
                    others.join(", ")
                ),
            );
        }
        let Some(nft) = self.f.nft.clone() else {
            let note = if self.f.ufw_active {
                render::ufw_note(&ifaces, dp)
            } else {
                "not applied: nft is not installed and ufw is not active; the daemon port is still protected by listening on loopback only.".into()
            };
            self.line("!", &note);
            return Ok(());
        };
        let rules = render::nft_rules(&ifaces, dp, &self.a.from_cidr);
        let unit = render::firewall_unit(&nft);
        let c1 = self.put(render::NFT_FILE, rules.as_bytes(), 0o644, Some(&rules))?;
        let c2 = self.put(
            &format!("/etc/systemd/system/{}", render::FW_SERVICE),
            unit.as_bytes(),
            0o644,
            Some(&unit),
        )?;
        self.ensure_unit(render::FW_SERVICE, c1 || c2)?;
        if (c1 || c2) && !self.dry {
            self.record(Change::NftTable {
                table: render::FW_TABLE.into(),
            })?;
        }
        Ok(())
    }

    #[allow(clippy::collapsible_if)]
    fn step_gateway(&mut self) -> Result<()> {
        let r = self.r().clone();
        let ns = self.a.namespace.clone();
        let p = GatewayParams {
            ns: &ns,
            host: &r.host,
            node_address: r.node_address.as_deref().unwrap(),
            daemon_port: self.f.daemon_port,
            gateway_port: r.gw_port,
            class: r.class.as_deref().unwrap(),
            tls_secret: &r.secret,
        };
        let objs = render::gateway_objects(&p);
        let mut gw_changed = false;
        for o in &objs {
            let before = self.changed;
            self.kube_put(o)?;
            if o.api_kind == "gateway" || o.api_kind == "httproute" {
                gw_changed |= self.changed != before;
            }
        }
        if let (Some((lns, lname)), true) = (&r.lb_service, r.lb_needs_port) {
            if self.a.allow_modify_gateway_service {
                self.line("~", &format!("add port {} to the SHARED LoadBalancer Service {lns}/{lname} (backup of its YAML first)", r.gw_port));
                if !self.dry {
                    let cur = self
                        .kube_get("service", Some(lns), lname)
                        .context("the LoadBalancer Service disappeared")?;
                    let b = format!("{BACKUP_DIR}/{}-service-{lns}-{lname}.json", self.ctx.now);
                    self.write_raw(&b, cur.to_string().as_bytes(), 0o600)?;
                    let patch = format!(
                        "[{{\"op\":\"add\",\"path\":\"/spec/ports/-\",\"value\":{{\"name\":\"fluxvm-studio\",\"port\":{0},\"targetPort\":{0},\"protocol\":\"TCP\"}}}}]",
                        r.gw_port
                    );
                    self.exec(
                        "kubectl",
                        &[
                            "-n",
                            lns,
                            "patch",
                            "service",
                            lname,
                            "--type=json",
                            "-p",
                            &patch,
                        ],
                        None,
                    )?;
                    self.record(Change::KubeServicePortAdded {
                        namespace: lns.clone(),
                        name: lname.clone(),
                        port: r.gw_port,
                        backup: b,
                    })?;
                } else {
                    self.changed += 1;
                }
            }
        }
        if self.dry {
            self.line(">", &format!("run: wait up to {}s for Gateway {ns}/fluxvm-studio to be Programmed=True; on failure delete the Gateway and HTTPRoute again", self.a.wait_seconds));
            return Ok(());
        }
        let _ = gw_changed;
        self.wait_programmed(&ns)
    }

    fn wait_programmed(&mut self, ns: &str) -> Result<()> {
        let tries = (self.a.wait_seconds / 5).max(1);
        let mut last = String::from("no status reported yet");
        for i in 0..tries {
            if let Some(g) = self.kube_get("gateway", Some(ns), "fluxvm-studio") {
                let mut conds: Vec<serde_json::Value> = g["status"]["conditions"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                for l in g["status"]["listeners"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                {
                    conds.extend(l["conditions"].as_array().cloned().unwrap_or_default());
                }
                if g["status"]["conditions"].as_array().is_some_and(|c| {
                    c.iter()
                        .any(|c| c["type"] == "Programmed" && c["status"] == "True")
                }) {
                    self.line("=", "Gateway is Programmed=True");
                    return Ok(());
                }
                let bad =
                    |c: &&serde_json::Value| c["type"] == "Programmed" && c["status"] == "False";
                let worst = conds
                    .iter()
                    .filter(bad)
                    .find(|c| !c["message"].as_str().unwrap_or("").is_empty())
                    .or_else(|| conds.iter().find(bad));
                if let Some(c) = worst {
                    last = format!(
                        "Programmed=False, reason {}: {}",
                        c["reason"].as_str().unwrap_or("?"),
                        c["message"].as_str().unwrap_or("")
                    );
                    if last.contains("address already in use") || last.contains("PortUnavailable") {
                        return Err(anyhow!(
                            "the Gateway was not programmed: {last}. The controller already holds port {} for another Gateway; choose another with --port. Rolling the Gateway and HTTPRoute back.",
                            self.r().gw_port
                        ));
                    }
                }
            }
            if i + 1 < tries {
                (self.ctx.sleep)(std::time::Duration::from_secs(5));
            }
        }
        Err(anyhow!(
            "the Gateway was not Programmed within {}s ({last}). Rolling the Gateway and HTTPRoute back.",
            self.a.wait_seconds
        ))
    }

    // ---------------------------------------------------------------------------------------- rollback
    pub fn rollback(&mut self) {
        if self.dry || self.run_changes.is_empty() && !self.restarted {
            return;
        }
        self.ctx.say("Rolling back what this run changed:");
        let changes: Vec<Change> = self.run_changes.drain(..).rev().collect();
        for c in &changes {
            match status::undo_change(self.ctx, c, true) {
                Ok(m) => self.ctx.say(&format!("  [undo] {m}")),
                Err(e) => self.ctx.say(&format!("  [undo failed] {e:#}")),
            }
        }
        if changes
            .iter()
            .any(|c| matches!(c, Change::UnitEnabled { .. } | Change::FileCreated { .. }))
        {
            let _ = self.ctx.run.run("systemctl", &["daemon-reload"], None);
        }
        if self.restarted {
            let _ = self.restart_daemon();
            self.ctx
                .say("  [undo] daemon restarted with the previous configuration");
        }
        match self.st_before.clone() {
            Some(s) => {
                let t = serde_json::to_string_pretty(&s).unwrap_or_default() + "\n";
                let _ = self.write_raw(STATE_PATH, t.as_bytes(), 0o600);
            }
            None => {
                let _ = std::fs::remove_file(self.ctx.p(STATE_PATH));
            }
        }
    }

    pub fn finish(&mut self) -> Result<()> {
        let r = self.r().clone();
        self.st.mode = Some(r.mode);
        self.st.host = r.host.clone();
        self.st.url = r.url.clone();
        self.st.gateway_port = (r.mode == Mode::Gateway).then_some(r.gw_port);
        self.st.namespace = self.a.namespace.clone();
        self.st.vms_running_before = self.vms_before;
        self.save_state()
    }
}

fn base64_of(s: &str) -> String {
    base64_of_bytes(s.as_bytes())
}
fn base64_of_bytes(b: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(b)
}

impl Facts {
    pub fn raw_parse_error(&self) -> bool {
        self.config_raw
            .as_deref()
            .is_some_and(|r| r.parse::<toml::Table>().is_err())
    }
}

// ---------------------------------------------------------------------------------------------- command

pub fn publish(ctx: &Ctx, a: &PublishArgs, config: &str) -> Result<i32> {
    let f = gather(ctx, a, config);
    let (_, _) = host_port(&f.listen);
    ctx.say(&format!(
        "fluxctl studio publish: {}",
        if a.apply {
            "APPLY"
        } else {
            "PLAN (dry-run: nothing is changed; add --apply to perform it)"
        }
    ));
    ctx.say(&format!(
        "platform: {:?}{}, config {}, listen {}, auth already on: {}, users: {}, VMs running: {}",
        f.os,
        if f.os == Os::Macos {
            String::new()
        } else {
            format!(" ({})", f.distro)
        },
        f.config_path,
        f.listen,
        f.auth_on,
        f.users_count,
        f.vms_running
            .map(|v| v.to_string())
            .unwrap_or_else(|| "unknown".into())
    ));
    // Pass 1: the plan (always; with --apply it is what you confirm).
    let show_plan = !a.apply || (!a.yes);
    let mut plan = P::new(ctx, a, &f, true, true)?;
    if let Err(e) = plan.resolve() {
        ctx.say(&format!("REFUSED: {e:#}"));
        return Ok(2);
    }
    {
        let r = plan.r().clone();
        ctx.say(&format!(
            "mode: {:?}   host: {}   url: {}",
            r.mode, r.host, r.url
        ));
        ctx.say(render::SECURITY);
        for w in &r.warnings {
            ctx.say(&format!("WARNING: {w}"));
        }
    }
    if show_plan {
        let res = plan.run_steps();
        if let Err(e) = res {
            ctx.say(&format!(
                "{}: {e:#}",
                if e.is::<Refusal>() {
                    "REFUSED"
                } else {
                    "PLAN FAILED"
                }
            ));
            return Ok(2);
        }
        ctx.say(&format!(
            "Plan: {} change(s). {}",
            plan.changed,
            if plan.changed == 0 {
                "Everything is already in place."
            } else {
                ""
            }
        ));
    }
    if !a.apply {
        ctx.say("Nothing was changed. Re-run with --apply (and --yes to skip the question) to perform this plan.");
        return Ok(0);
    }
    if !a.yes && !(ctx.confirm)("Apply this plan?") {
        ctx.say("Not confirmed; nothing was changed.");
        return Ok(1);
    }
    let mut p = P::new(ctx, a, &f, false, false)?;
    p.resolve()?;
    let res = p.run_steps().and_then(|_| p.finish());
    match res {
        Ok(()) => {
            let n = p.changed;
            let v = status::verify(ctx, a, &f, &p.st, p.vms_before);
            status::print_checks(ctx, &v);
            let bad = v.iter().any(|c| !c.ok && !c.warn);
            ctx.say(&format!(
                "Done: {n} change(s) this run. State: {STATE_PATH}"
            ));
            ctx.say(&format!("Studio: {}", p.r().url));
            ctx.say("Next: (1) open the URL and accept the self-signed certificate once (skip if you use cert-manager or --tls-secret);");
            ctx.say("      (2) create more users: sudo fluxctl user add NAME --role read-only;");
            ctx.say("      (3) rotate the service token: sudo fluxctl studio publish --apply --rotate-service-token, then roll its consumers;");
            ctx.say("      (4) renew the certificate before it expires (status warns at 30 days): re-run publish --apply.");
            Ok(if bad { 3 } else { 0 })
        }
        Err(e) => {
            ctx.say(&format!(
                "{}: {e:#}",
                if e.is::<Refusal>() {
                    "REFUSED"
                } else {
                    "FAILED"
                }
            ));
            p.rollback();
            Ok(if e.is::<Refusal>() { 2 } else { 1 })
        }
    }
}
