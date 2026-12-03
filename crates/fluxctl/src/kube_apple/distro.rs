// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Which Kubernetes distribution a `fluxctl kube cluster` runs: plain k3s (FluxVM writes the systemd unit itself) or
//! Zyvor Kubeza (a pinned upstream K3s installed by its `zkube` binary, which owns the `zkube-*` units).
//!
//! Pure functions only. No script here takes the cluster token as an argument: it travels on stdin into a 0600 temporary
//! file that `zkube` is pointed at with `--token-file`. `zkube` refuses to install over an existing
//! `/etc/rancher/k3s/config.yaml` (unless `--adopt`), so FluxVM must only ever use `config.yaml.d` drop-ins with Kubeza,
//! and must not pre-write `/etc/rancher/k3s/token` (`zkube` stores its own copy at `/etc/rancher/k3s/zkube-token`).

use super::model::Role;
use anyhow::{Result, bail};
use std::str::FromStr;

/// Where the k3s binary lives under both distributions.
pub const BIN_PATH: &str = "/usr/local/bin/k3s";
/// Kubeza's own token copy (referenced by `token-file:` in its `config.yaml`).
pub const ZKUBE_TOKEN_PATH: &str = "/etc/rancher/k3s/zkube-token";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Distro {
    #[default]
    K3s,
    Kubeza,
}

impl FromStr for Distro {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "k3s" => Ok(Distro::K3s),
            "kubeza" | "zkube" => Ok(Distro::Kubeza),
            o => bail!("unknown distro '{o}' (expected k3s or kubeza)"),
        }
    }
}

/// What a Kubeza install needs to know about one node. Every text field is validated by [`Opts::validate`].
#[derive(Clone, Debug, Default)]
pub struct Opts {
    pub node_name: String,
    pub tls_sans: Vec<String>,
    /// API URL to join (agents, and extra servers).
    pub join_url: Option<String>,
    /// The cluster token arrives on stdin (always true for joins; for the first server it pins a chosen token).
    pub token_on_stdin: bool,
    /// Pin flannel instead of Kubeza's default CNI.
    pub flannel: bool,
    /// Directory of airgap images in the guest (first server), installed with `--offline`.
    pub airgap_dir: Option<String>,
    /// Ports 80/443 are taken: let `zkube` disable servicelb.
    pub disable_servicelb: bool,
    /// An extra server: `install server --for-join` then `node join`.
    pub for_join: bool,
    /// Guest path of the admin kubeconfig `node join` reads (extra servers).
    pub admin_kubeconfig: Option<String>,
}

fn plain(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.:/@".contains(&c))
}

impl Opts {
    pub fn validate(&self) -> Result<()> {
        let mut all: Vec<&str> = vec![&self.node_name];
        all.extend(self.tls_sans.iter().map(String::as_str));
        all.extend(self.join_url.as_deref());
        all.extend(self.airgap_dir.as_deref());
        all.extend(self.admin_kubeconfig.as_deref());
        for v in all {
            if !plain(v) {
                bail!("'{v}' is not a plain name, address, URL or path");
            }
        }
        Ok(())
    }
}

fn op(name: &str, body: &str) -> String {
    format!(": fluxvm-op {name}; {body}")
}

/// Shell prologue: token from stdin into a 0600 temp file `$t`, removed on exit.
const TOKEN_STAGE: &str = "t=$(mktemp); trap 'rm -f \"$t\"' EXIT; chmod 600 \"$t\"; cat > \"$t\"; test -s \"$t\" || { echo 'empty token on stdin' >&2; exit 26; }; ";
const ZKUBE: &str = "sudo -n \"$(command -v zkube)\"";

impl Distro {
    pub fn as_str(self) -> &'static str {
        match self {
            Distro::K3s => "k3s",
            Distro::Kubeza => "kubeza",
        }
    }

    /// The systemd unit (without `.service`) this distribution runs a role as.
    pub fn unit(self, role: Role) -> &'static str {
        match (self, role) {
            (Distro::K3s, Role::Server) => "k3s",
            (Distro::K3s, Role::Agent) => "k3s-agent",
            (Distro::Kubeza, Role::Server) => "zkube-server",
            (Distro::Kubeza, Role::Agent) => "zkube-agent",
        }
    }

    pub fn unit_service(self, role: Role) -> String {
        format!("{}.service", self.unit(role))
    }

    /// Every unit name either distribution may have left on a node (for stop, disable and cleanup).
    pub fn all_units() -> [&'static str; 4] {
        ["k3s", "k3s-agent", "zkube-server", "zkube-agent"]
    }

    pub fn bin_path(self) -> &'static str {
        BIN_PATH
    }

    /// Kubeza installs and starts its own unit; FluxVM must not write one (`install_unit_script`).
    pub fn uses_own_unit_install(self) -> bool {
        self == Distro::Kubeza
    }

    /// Guest script for a first or extra server. Reads the token from stdin when `token_on_stdin` or `for_join`.
    /// Panics on an unvalidated [`Opts`] (callers validate first).
    pub fn install_server_script(self, o: &Opts) -> String {
        assert!(self == Distro::Kubeza, "only Kubeza installs through zkube");
        o.validate().expect("validated by the caller");
        let tok = o.token_on_stdin || o.for_join;
        let mut a = String::from("install server --yes");
        if o.for_join {
            a.push_str(" --for-join");
        } else {
            a.push_str(" --json");
        }
        a.push_str(&format!(" --node-name {}", o.node_name));
        for s in &o.tls_sans {
            a.push_str(&format!(" --tls-san {s}"));
        }
        if tok {
            a.push_str(" --token-file \"$t\"");
        }
        if o.flannel {
            a.push_str(" --cni flannel");
        }
        if let Some(d) = &o.airgap_dir {
            a.push_str(&format!(" --airgap-dir {d} --offline"));
        }
        if o.disable_servicelb {
            a.push_str(" --disable-servicelb");
        }
        let mut body = format!("set -eu; {}", if tok { TOKEN_STAGE } else { "" });
        body.push_str(&format!("{ZKUBE} {a}"));
        if o.for_join {
            let url = o.join_url.as_deref().expect("for_join needs join_url");
            let kc = o
                .admin_kubeconfig
                .as_deref()
                .expect("for_join needs admin_kubeconfig");
            body.push_str(&format!(
                "; {ZKUBE} node join --role server --server {url} --token-file \"$t\" --kubeconfig {kc} --json"
            ));
        }
        op("kubeza-install-server", &body)
    }

    /// Guest script for an agent. The token always arrives on stdin.
    pub fn install_agent_script(self, o: &Opts) -> String {
        assert!(self == Distro::Kubeza, "only Kubeza installs through zkube");
        o.validate().expect("validated by the caller");
        let url = o.join_url.as_deref().expect("an agent needs join_url");
        let mut a = format!("install agent --server {url} --token-file \"$t\" --yes");
        if o.flannel {
            a.push_str(" --cni flannel");
        }
        op(
            "kubeza-install-agent",
            &format!("set -eu; {TOKEN_STAGE}{ZKUBE} {a}"),
        )
    }
}

/// Parses `zkube install --json` output (`{"ok":true}` or `{"ok":false,"error":"..."}`; log lines before it are
/// tolerated). The error text is scrubbed of anything token-shaped.
pub fn parse_install_json(out: &str) -> Result<()> {
    let parsed = std::iter::once(out.trim())
        .chain(out.lines().rev().map(str::trim))
        .filter(|l| l.starts_with('{'))
        .find_map(|l| serde_json::from_str::<serde_json::Value>(l).ok());
    match parsed
        .as_ref()
        .and_then(|v| v.get("ok"))
        .and_then(|v| v.as_bool())
    {
        Some(true) => Ok(()),
        Some(false) => {
            let e = parsed
                .as_ref()
                .and_then(|v| v.get("error"))
                .and_then(|v| v.as_str());
            bail!(
                "zkube install failed: {}",
                scrub(e.unwrap_or("no error given"))
            )
        }
        None => bail!("zkube install gave no usable JSON: {}", scrub(out)),
    }
}

/// Replaces token-shaped words (k3s `K10…` tokens, long opaque runs, `token=…` values) and truncates.
fn scrub(s: &str) -> String {
    let mut out: Vec<String> = vec![];
    let mut redact_next = false;
    for w in s.split_whitespace() {
        let lw = w.to_ascii_lowercase();
        let opaque = w.len() >= 24
            && w.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"+/=_:.-".contains(&c));
        if redact_next || opaque || w.starts_with("K10") {
            out.push("[redacted]".into());
            redact_next = false;
        } else if let Some((k, _)) = w.split_once(['=', ':'])
            && k.to_ascii_lowercase().contains("token")
            && w.len() > k.len() + 1
        {
            out.push(format!("{k}=[redacted]"));
        } else {
            out.push(w.to_owned());
            redact_next = lw.ends_with("token") || lw.ends_with("token:") || lw.ends_with("token=");
        }
    }
    out.join(" ").chars().take(300).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn o() -> Opts {
        Opts {
            node_name: "cp1".into(),
            tls_sans: vec!["10.0.0.5".into()],
            join_url: Some("https://10.0.0.5:6443".into()),
            token_on_stdin: true,
            ..Default::default()
        }
    }

    #[test]
    fn names() {
        assert_eq!(Distro::default(), Distro::K3s);
        assert_eq!("kubeza".parse::<Distro>().unwrap(), Distro::Kubeza);
        assert!("x".parse::<Distro>().is_err());
        assert_eq!(Distro::Kubeza.as_str(), "kubeza");
        assert_eq!(Distro::K3s.unit(Role::Server), "k3s");
        assert_eq!(Distro::K3s.unit(Role::Agent), "k3s-agent");
        assert_eq!(Distro::Kubeza.unit(Role::Server), "zkube-server");
        assert_eq!(
            Distro::Kubeza.unit_service(Role::Agent),
            "zkube-agent.service"
        );
        assert_eq!(Distro::all_units().len(), 4);
        assert_eq!(Distro::Kubeza.bin_path(), "/usr/local/bin/k3s");
        assert!(Distro::Kubeza.uses_own_unit_install() && !Distro::K3s.uses_own_unit_install());
    }

    #[test]
    fn server_script() {
        let s = Distro::Kubeza.install_server_script(&o());
        assert!(s.starts_with(": fluxvm-op kubeza-install-server;"));
        assert!(s.contains("--yes") && s.contains("--json"));
        assert!(s.contains("sudo -n"));
        assert!(
            s.contains("--token-file \"$t\"")
                && s.contains("cat > \"$t\"")
                && s.contains("chmod 600")
        );
        assert!(s.contains("--node-name cp1") && s.contains("--tls-san 10.0.0.5"));
        assert!(!s.contains("/etc/rancher/k3s/token"));
        assert!(!s.contains("config.yaml "));
    }

    #[test]
    fn first_server_without_token_and_flags() {
        let mut x = o();
        x.token_on_stdin = false;
        x.flannel = true;
        x.airgap_dir = Some("/var/lib/airgap".into());
        let s = Distro::Kubeza.install_server_script(&x);
        assert!(!s.contains("--token-file") && !s.contains("cat >"));
        assert!(
            s.contains("--cni flannel") && s.contains("--airgap-dir /var/lib/airgap --offline")
        );
    }

    #[test]
    fn join_server_script() {
        let mut x = o();
        x.for_join = true;
        x.admin_kubeconfig = Some("/tmp/admin.yaml".into());
        let s = Distro::Kubeza.install_server_script(&x);
        assert!(s.contains("--for-join") && s.contains("--yes"));
        assert!(s.contains("node join --role server --server https://10.0.0.5:6443 --token-file \"$t\" --kubeconfig /tmp/admin.yaml --json"));
    }

    #[test]
    fn agent_script() {
        let s = Distro::Kubeza.install_agent_script(&o());
        assert!(
            s.contains("install agent --server https://10.0.0.5:6443 --token-file \"$t\" --yes")
        );
        assert!(s.contains("sudo -n") && !s.contains("/etc/rancher/k3s/token"));
        assert!(!s.contains("agent-token"));
    }

    #[test]
    fn rejects_unsafe_values() {
        let mut x = o();
        x.node_name = "a; rm -rf /".into();
        assert!(x.validate().is_err());
    }

    #[test]
    fn json() {
        assert!(parse_install_json("{\"ok\":true}").is_ok());
        assert!(parse_install_json("log line\n{\"ok\":true}\n").is_ok());
        let e = parse_install_json(
            "{\"ok\":false,\"error\":\"port 80 busy, token K10abc::server:deadbeef token=hunter2 AbCdEfGhIjKlMnOpQrStUvWxYz0123\"}",
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("port 80 busy"));
        for bad in ["K10abc", "deadbeef", "hunter2", "AbCdEfGhIjKl"] {
            assert!(!e.contains(bad), "{e}");
        }
        let g = parse_install_json("not json K10abcdefabcdefabcdefabcdef")
            .unwrap_err()
            .to_string();
        assert!(g.contains("no usable JSON") && !g.contains("K10abc"));
        assert!(parse_install_json("{\"x\":1}").is_err());
    }
}
