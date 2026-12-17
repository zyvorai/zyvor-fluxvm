// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl studio publish | status | unpublish`: make FluxVM Studio reachable by other people, with sign-in, TLS, a
//! gateway or reverse proxy, a firewall and a service token for machine clients, in one idempotent, reversible command.
//!
//! * `publish` prints the plan by default (`--dry-run`); `--apply` performs it after a confirmation (or `--yes`).
//! * Everything it changes is listed in `/var/lib/fluxvm/studio-publish.json` with the previous value or a backup,
//!   so `unpublish` can reverse exactly that. The file never holds a credential.
//! * Every external program goes through [`runner::Runner`]; paths are resolved under `Ctx::root` so tests use fixture trees.
//!
//! Read docs/public-access.md. Studio controls virtual machines: prefer a VPN or an allow-list.

pub mod apply;
pub mod facts;
pub mod render;
pub mod runner;
pub mod status;
#[cfg(test)]
mod tests;

use anyhow::{Result, bail};
use clap::{Args, Subcommand, ValueEnum};
use runner::{Runner, SystemRunner};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub const DEFAULT_CONFIG: &str = "/etc/fluxvm.toml";
pub const STATE_PATH: &str = "/var/lib/fluxvm/studio-publish.json";
pub const BACKUP_DIR: &str = "/var/lib/fluxvm/studio-publish.d/backups";
pub const SECRET_DIR: &str = "/etc/fluxvm";

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Kubernetes Gateway API: Gateway + HTTPRoute to this node, a socket-activated forwarder, a firewall table.
    Gateway,
    /// A reverse proxy (Caddy or nginx) on this host in front of the loopback daemon.
    Proxy,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyKind {
    Caddy,
    Nginx,
}

#[derive(Subcommand, Debug)]
pub enum StudioCommand {
    /// Publish Studio: sign-in, TLS, gateway or proxy, firewall and a service token. Prints the plan; `--apply` does it.
    #[command(after_long_help = PUBLISH_EXAMPLES)]
    Publish(Box<PublishArgs>),
    /// What is published, whether it works, and warnings (certificate expiry, credential files readable by others).
    Status(StatusArgs),
    /// Reverse exactly what `publish` recorded in the state file (config restored byte for byte from its backup).
    Unpublish(UnpublishArgs),
}

const PUBLISH_EXAMPLES: &str = "\
Examples:
  # See the plan for a k3s node with a Gateway API controller (changes nothing):
  fluxctl studio publish --mode gateway --host studio.example.com

  # Do it, asking for the first admin password at a hidden prompt:
  sudo fluxctl studio publish --mode gateway --host studio.example.com --apply

  # A plain Linux host with Caddy or nginx, only the office range allowed:
  sudo fluxctl studio publish --mode proxy --host studio.example.com --allow-cidr 203.0.113.0/24 --apply

  # Unattended (a provisioning script): no password is taken from automation unless you say so.
  sudo fluxctl studio publish --mode gateway --apply --yes --skip-admin
  sudo fluxctl studio publish --mode gateway --apply --yes --admin-name ops --admin-password-stdin < pw-from-your-vault

  sudo fluxctl studio status
  sudo fluxctl studio unpublish --yes

Studio controls virtual machines. Prefer a VPN or --allow-cidr; read docs/public-access.md.";

#[derive(Args, Debug, Clone, Default)]
pub struct PublishArgs {
    /// gateway (Kubernetes Gateway API) or proxy (Caddy/nginx on this host). Default: gateway, proxy on macOS.
    #[arg(long, value_enum)]
    pub mode: Option<Mode>,
    /// Perform the plan (after a confirmation unless --yes). Without it nothing is changed.
    #[arg(long)]
    pub apply: bool,
    /// Print the plan only (the default; accepted so scripts can say it).
    #[arg(long, conflicts_with = "apply")]
    pub dry_run: bool,
    /// Do not ask for confirmation with --apply.
    #[arg(long, short = 'y')]
    pub yes: bool,
    /// Public host name. Default with a public IPv4: fluxvm.<ip-with-dashes>.sslip.io.
    #[arg(long, env = "STUDIO_HOST")]
    pub host: Option<String>,
    /// Gateway mode: node address the pods can reach (default: cilium_host, cni0, flannel.1 or docker0).
    #[arg(long)]
    pub node_address: Option<String>,
    /// Gateway mode: the Gateway listener port (default 9443, the first one free of other Gateways).
    #[arg(long)]
    pub port: Option<u16>,
    /// Gateway mode: namespace for the Service, EndpointSlice, Gateway, HTTPRoute and TLS Secret.
    #[arg(long, default_value = "fluxvm-system")]
    pub namespace: String,
    /// Gateway mode: GatewayClass (default: the single Accepted one).
    #[arg(long)]
    pub gateway_class: Option<String>,
    /// Gateway mode: use this existing kubernetes.io/tls Secret instead of making a self-signed certificate.
    #[arg(long)]
    pub tls_secret: Option<String>,
    /// Gateway mode: ask cert-manager for the certificate from this Issuer or ClusterIssuer.
    #[arg(long)]
    pub cert_manager_issuer: Option<String>,
    #[arg(long, default_value = "ClusterIssuer")]
    pub cert_manager_issuer_kind: String,
    /// Proxy mode: your certificate and key files (default: a self-signed pair under /etc/fluxvm/studio-tls).
    #[arg(long)]
    pub tls_cert: Option<String>,
    #[arg(long)]
    pub tls_key: Option<String>,
    /// Proxy mode: caddy or nginx (default: the one installed; refuses if both or none).
    #[arg(long, value_enum)]
    pub proxy: Option<ProxyKind>,
    /// Source networks allowed (repeatable). Enforced in the proxy configuration; in gateway mode the node only sees
    /// the gateway pod, so this cannot be enforced here and the plan says so.
    #[arg(long = "allow-cidr")]
    pub allow_cidr: Vec<String>,
    /// Gateway mode: pod or node networks the gateway connects from; anything else is dropped on the forwarder port.
    #[arg(long = "from-cidr")]
    pub from_cidr: Vec<String>,
    /// Public network interface for the firewall rule (default: the default route's). Repeat it to cover more than
    /// one, for example a LAN interface: the rule drops the daemon port on exactly the interfaces named here. Pods
    /// reach the forwarder over the pod network, so never name a pod or CNI interface.
    #[arg(long)]
    pub public_interface: Vec<String>,
    /// Name of the machine-client token written to [[auth.tokens]] (role admin).
    #[arg(long, default_value = "kairon")]
    pub service_token_name: String,
    /// Kubernetes Secret NAMESPACE/NAME that receives the service token (key `token`).
    #[arg(long, default_value = "kairon-system/fluxvm-token")]
    pub service_token_secret: String,
    /// Replace an existing service token (clients must then be given the new Secret).
    #[arg(long)]
    pub rotate_service_token: bool,
    /// Enabling sign-in turns auth ON for every request, loopback too. Without this flag publish refuses to do that
    /// while a client that talks to the daemon without a token was found.
    #[arg(long)]
    pub i_have_updated_clients: bool,
    /// First admin name (asked for at a TTY when missing and no user exists).
    #[arg(long)]
    pub admin_name: Option<String>,
    /// Read the first admin's password from stdin (one line). Never taken from a flag or the environment.
    #[arg(long)]
    pub admin_password_stdin: bool,
    /// Do not create the first admin now (non-interactive runs): sign-in shows a setup panel until you do.
    #[arg(long)]
    pub skip_admin: bool,
    /// Gateway mode: NAMESPACE/NAME of the controller's LoadBalancer Service that must carry the listener port.
    #[arg(long)]
    pub gateway_service: Option<String>,
    /// Allow adding the listener port to that shared LoadBalancer Service (its YAML is backed up first).
    #[arg(long)]
    pub allow_modify_gateway_service: bool,
    /// Seconds to wait for the Gateway to be Programmed.
    #[arg(long, default_value_t = 120)]
    pub wait_seconds: u64,
    /// Do not talk to Kubernetes at all.
    #[arg(long)]
    pub no_kube: bool,
    /// Do not touch the host firewall.
    #[arg(long)]
    pub no_firewall: bool,
}

impl PublishArgs {
    pub fn secret_ns(&self) -> String {
        self.service_token_secret
            .split_once('/')
            .map(|x| x.0)
            .unwrap_or("kairon-system")
            .into()
    }
    pub fn secret_name(&self) -> String {
        self.service_token_secret
            .split_once('/')
            .map(|x| x.1)
            .unwrap_or(&self.service_token_secret)
            .into()
    }
}

#[derive(Args, Debug, Clone, Default)]
pub struct StatusArgs {
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug, Clone, Default)]
pub struct UnpublishArgs {
    #[arg(long, short = 'y')]
    pub yes: bool,
    /// Print what would be reversed.
    #[arg(long)]
    pub dry_run: bool,
    /// Restore a file even though it changed after publish wrote it (the later edits are lost; a copy is kept).
    #[arg(long)]
    pub force: bool,
}

// ------------------------------------------------------------------------------------------- state file

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct State {
    pub version: u32,
    pub mode: Option<Mode>,
    pub host: String,
    pub url: String,
    pub gateway_port: Option<u16>,
    pub namespace: String,
    pub service_token_name: String,
    /// Where the service token lives, and the first 8 hex characters of its SHA-256. Never the token.
    pub service_token_file: String,
    pub service_token_sha256_prefix: String,
    pub service_token_secret: String,
    pub tls_not_after_unix: Option<i64>,
    pub tls_host: String,
    pub vms_running_before: Option<u32>,
    pub updated_unix: i64,
    pub changes: Vec<Change>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Change {
    /// A file that did not exist; unpublish removes it.
    FileCreated { path: String, mode: String },
    /// A file that existed; the previous bytes are in `backup`.
    FileModified {
        path: String,
        backup: String,
        before_sha256: String,
        after_sha256: String,
        before_mode: String,
    },
    /// Only the permission bits changed.
    ModeChanged { path: String, before_mode: String },
    /// A systemd unit (or launchd job) enabled and started; unpublish stops and disables it.
    UnitEnabled { unit: String },
    /// The nft table was loaded.
    NftTable { table: String },
    /// A Kubernetes object that did not exist; unpublish deletes it.
    KubeCreated {
        api_kind: String,
        namespace: String,
        name: String,
    },
    /// A Kubernetes Secret that existed; its previous content is in `backup` (0600).
    KubeSecretUpdated {
        namespace: String,
        name: String,
        backup: String,
    },
    /// A port added to the controller's shared LoadBalancer Service; `backup` is the Service YAML before.
    KubeServicePortAdded {
        namespace: String,
        name: String,
        port: u16,
        backup: String,
    },
}

// ------------------------------------------------------------------------------------------------ context

#[derive(Default, Clone)]
pub struct CurlOpts {
    pub insecure: bool,
    pub token: Option<String>,
    pub resolve: Option<String>,
    pub max_time: u64,
}

#[derive(Debug, Clone)]
pub struct HttpResp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl HttpResp {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

type Rng = Box<dyn FnMut(&mut [u8])>;
type PasswordFn = Box<dyn FnMut(bool) -> Result<String>>;

pub struct Ctx {
    /// Every absolute path is resolved below this (`/` on a real host, a fixture tree in tests).
    pub root: PathBuf,
    pub run: Box<dyn Runner>,
    pub tty: bool,
    pub is_root: bool,
    pub now: i64,
    pub rng: RefCell<Rng>,
    pub sleep: Box<dyn Fn(std::time::Duration)>,
    pub out: Rc<RefCell<String>>,
    pub echo: bool,
    pub confirm: Box<dyn Fn(&str) -> bool>,
    /// First admin: (name, password) source. Called with `true` to ask twice.
    pub password: RefCell<PasswordFn>,
    pub ask_name: Box<dyn Fn() -> Option<String>>,
    /// Secret values seen in this run; they are replaced by [redacted] in everything printed.
    pub secrets: RefCell<Vec<String>>,
}

impl Ctx {
    pub fn real() -> Ctx {
        use std::io::{IsTerminal as _, Read as _};
        Ctx {
            root: PathBuf::from("/"),
            run: Box::new(SystemRunner),
            tty: std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
            is_root: unsafe { libc::geteuid() } == 0,
            now: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0),
            rng: RefCell::new(Box::new(|b: &mut [u8]| {
                let mut f = std::fs::File::open("/dev/urandom").expect("/dev/urandom");
                f.read_exact(b).expect("read /dev/urandom");
            })),
            sleep: Box::new(std::thread::sleep),
            out: Rc::new(RefCell::new(String::new())),
            echo: true,
            confirm: Box::new(|q| {
                use std::io::Write as _;
                print!("{q} [y/N] ");
                let _ = std::io::stdout().flush();
                let mut l = String::new();
                std::io::stdin().read_line(&mut l).is_ok() && matches!(l.trim(), "y" | "Y" | "yes")
            }),
            password: RefCell::new(Box::new(crate::user_cmd::read_password)),
            secrets: RefCell::new(Vec::new()),
            ask_name: Box::new(|| {
                use std::io::Write as _;
                print!("Name for the first admin: ");
                let _ = std::io::stdout().flush();
                let mut l = String::new();
                std::io::stdin().read_line(&mut l).ok()?;
                let l = l.trim().to_string();
                (!l.is_empty()).then_some(l)
            }),
        }
    }

    /// `/etc/x` below the root.
    pub fn p(&self, abs: &str) -> PathBuf {
        self.root.join(abs.trim_start_matches('/'))
    }

    pub fn say(&self, line: &str) {
        let mut owned;
        let mut line = line;
        for s in self.secrets.borrow().iter().filter(|s| s.len() >= 8) {
            if line.contains(s.as_str()) {
                owned = line.replace(s.as_str(), "[redacted]");
                line = &owned;
            }
        }
        self.out.borrow_mut().push_str(line);
        self.out.borrow_mut().push('\n');
        if self.echo {
            println!("{line}");
        }
    }

    pub fn curl(&self, url: &str, o: &CurlOpts) -> std::result::Result<HttpResp, i32> {
        let t = if o.max_time == 0 { 8 } else { o.max_time }.to_string();
        let mut args: Vec<&str> = vec!["-sS", "-i", "-m", &t, "--proto", "=http,https"];
        if o.insecure {
            args.push("-k");
        }
        if let Some(r) = &o.resolve {
            args.push("--resolve");
            args.push(r);
        }
        let cfg;
        let stdin = if let Some(tok) = &o.token {
            args.extend(["-K", "-"]);
            cfg = format!("header = \"Authorization: Bearer {tok}\"\n");
            Some(cfg.as_bytes())
        } else {
            None
        };
        args.push(url);
        let out = self.run.run("curl", &args, stdin);
        if !out.ok() {
            return Err(out.code);
        }
        let text = out.stdout.replace("\r\n", "\n");
        let (head, body) = text.split_once("\n\n").unwrap_or((&text, ""));
        let mut lines = head.lines();
        let status = lines
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let headers = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
            .collect();
        Ok(HttpResp {
            status,
            headers,
            body: body.to_string(),
        })
    }

    pub fn read_token_file(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.p(path))
            .ok()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
    }

    /// Running VMs according to the daemon: anonymous first, then with the service token if the daemon wants one.
    pub fn vm_count(&self, base: &str, args: &PublishArgs) -> Option<u32> {
        let url = format!("{base}/v1/vms");
        let r = self.curl(&url, &CurlOpts::default()).ok()?;
        if r.status == 401 || r.status == 403 {
            let tok = self.read_token_file(&token_path(&args.service_token_name))?;
            let r = self
                .curl(
                    &url,
                    &CurlOpts {
                        token: Some(tok),
                        ..Default::default()
                    },
                )
                .ok()?;
            return facts::parse_vm_count(&r.body);
        }
        facts::parse_vm_count(&r.body)
    }
}

pub fn token_path(name: &str) -> String {
    format!("{SECRET_DIR}/studio-service-token-{name}")
}

pub fn mode_of(p: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(p)
        .ok()
        .map(|m| m.permissions().mode() & 0o7777)
}

pub fn sha256_hex(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b);
    h.finalize().iter().map(|x| format!("{x:02x}")).collect()
}

pub fn load_state(ctx: &Ctx) -> Result<Option<State>> {
    match std::fs::read_to_string(ctx.p(STATE_PATH)) {
        Ok(t) => Ok(Some(serde_json::from_str(&t)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => bail!("reading {STATE_PATH}: {e}"),
    }
}

/// `fluxctl service install --expose ...` and the installer call this.
pub fn run_publish(a: &PublishArgs, global_config: Option<&Path>) -> Result<i32> {
    let ctx = Ctx::real();
    let config = global_config
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| DEFAULT_CONFIG.to_string());
    apply::publish(&ctx, a, &config)
}

pub fn run(cmd: StudioCommand, global_config: Option<&Path>) -> Result<i32> {
    let ctx = Ctx::real();
    let config = global_config
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| DEFAULT_CONFIG.to_string());
    match cmd {
        StudioCommand::Publish(a) => apply::publish(&ctx, &a, &config),
        StudioCommand::Status(a) => status::status(&ctx, &a, &config),
        StudioCommand::Unpublish(a) => status::unpublish(&ctx, &a),
    }
}
