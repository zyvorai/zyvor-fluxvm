// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Which Kubernetes distribution a `fluxctl kube cluster` runs: plain k3s (FluxVM writes the systemd unit itself) or
//! Zyvor Kubeza (a pinned upstream K3s installed by its `zkube` binary, which owns the `zkube-*` units).
//!
//! Pure functions only (the guest steps are in `kubeza.rs`). No script here takes the cluster token as an argument: it
//! travels on stdin into a 0600 temporary file that `zkube` is pointed at with `--token-file`. `zkube` refuses to install over an existing
//! `/etc/rancher/k3s/config.yaml` (unless `--adopt`), so FluxVM must only ever use `config.yaml.d` drop-ins with Kubeza,
//! and must not pre-write `/etc/rancher/k3s/token` (`zkube` stores its own copy at `/etc/rancher/k3s/zkube-token`).

use super::model::Role;
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::str::FromStr;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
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

/// What a Kubeza install needs to know about one node. Every text field is validated by [`Opts::validate`]. The node's
/// address is the shell variable `$PRIV`, which the caller's prologue sets.
#[derive(Clone, Debug, Default)]
pub struct Opts {
    pub node_name: String,
    pub tls_sans: Vec<String>,
    /// API URL to join (agents, and extra servers).
    pub join_url: Option<String>,
    /// Guest directory of the unpacked bundle, installed with `--offline`.
    pub airgap_dir: String,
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
        let mut all: Vec<&str> = vec![&self.node_name, &self.airgap_dir];
        all.extend(self.tls_sans.iter().map(String::as_str));
        all.extend(self.join_url.as_deref());
        all.extend(self.admin_kubeconfig.as_deref());
        for v in all {
            if !plain(v) {
                bail!("'{v}' is not a plain name, address, URL or path");
            }
        }
        Ok(())
    }
}

/// Shell prologue: token from stdin into a 0600 temp file `$t`.
const TOKEN_STAGE: &str = "t=$(mktemp); trap 'rm -f \"$t\"' EXIT; chmod 600 \"$t\"; cat > \"$t\"; test -s \"$t\" || { echo 'empty token on stdin' >&2; exit 26; }; ";
const ZKUBE: &str = "sudo -n /usr/local/bin/zkube";

/// Runs one `zkube` command, keeping its output (it reports failures on stdout) for the error. `also_ok` is a second
/// exit code that is not a failure: `node join` exits 2 for a warning such as an even number of servers.
fn zkube(args: &str, also_ok: u8) -> String {
    format!(
        "rc=0; out=$({ZKUBE} {args} 2>&1) || rc=$?; if [ $rc -ne 0 ] && [ $rc -ne {also_ok} ]; then printf '%s' \"$out\" | tail -c 1500 >&2; exit 27; fi; "
    )
}

impl Distro {
    pub fn as_str(self) -> &'static str {
        match self {
            Distro::K3s => "k3s",
            Distro::Kubeza => "kubeza",
        }
    }

    pub fn is_k3s(&self) -> bool {
        *self == Distro::K3s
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

    /// Guest scripts are written for k3s's unit names; this renames them for the distribution the cluster runs. Applied
    /// at the one place scripts are sent to a guest, so no lifecycle step can forget it.
    pub fn adapt_units(self, script: &str) -> Cow<'_, str> {
        if self.is_k3s() {
            return Cow::Borrowed(script);
        }
        let mut s = script.to_owned();
        for role in [Role::Agent, Role::Server] {
            s = s.replace(
                &format!("{}.service", Distro::K3s.unit(role)),
                &format!("{}.service", self.unit(role)),
            );
        }
        Cow::Owned(s)
    }

    /// Fails for a lifecycle step that has not been built for (or tried with) this distribution.
    pub fn require_k3s(self, what: &str) -> Result<()> {
        if self.is_k3s() {
            return Ok(());
        }
        bail!(
            "{what} is not supported for a Kubeza cluster yet; nothing was changed. Use `zkube` inside the guest (docs/apple-k3s.md), or a k3s cluster"
        )
    }
}

/// Guest script for a server. Without `join_url` it installs and starts the first server. With it, the token arrives on
/// stdin, the server is prepared with `--for-join` and then joined with `zkube node join`.
/// Panics on an unvalidated [`Opts`] (callers validate first).
pub fn install_server_script(o: &Opts) -> String {
    o.validate().expect("validated by the caller");
    let mut a = format!(
        "install server --yes --node-name {} --node-ip \"$PRIV\" --airgap-dir {} --offline",
        o.node_name, o.airgap_dir
    );
    for s in &o.tls_sans {
        a.push_str(&format!(" --tls-san {s}"));
    }
    let Some(url) = &o.join_url else {
        a.push_str(" --json");
        return zkube(&a, 0);
    };
    let kc = o
        .admin_kubeconfig
        .as_deref()
        .expect("a joining server needs admin_kubeconfig");
    a.push_str(" --for-join --token-file \"$t\"");
    let join = format!(
        "node join --role server --server {url} --token-file \"$t\" --kubeconfig {kc} --hostname {} --json",
        o.node_name
    );
    // The admin kubeconfig is only for the join: it goes whatever happens.
    format!(
        "{TOKEN_STAGE}trap 'rm -f \"$t\"; sudo -n rm -f {kc}' EXIT; {}{}",
        zkube(&a, 0),
        zkube(&join, 2)
    )
}

/// Guest script for an agent. The token always arrives on stdin.
pub fn install_agent_script(o: &Opts) -> String {
    o.validate().expect("validated by the caller");
    let url = o.join_url.as_deref().expect("an agent needs join_url");
    let a = format!(
        "install agent --server {url} --token-file \"$t\" --node-name {} --node-ip \"$PRIV\" --airgap-dir {} --offline --yes --json",
        o.node_name, o.airgap_dir
    );
    format!("{TOKEN_STAGE}{}", zkube(&a, 0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kube_apple::model::Datastore;
    use crate::kube_apple::script;

    fn o() -> Opts {
        Opts {
            node_name: "cp1".into(),
            tls_sans: vec!["127.0.0.1".into()],
            airgap_dir: "/var/lib/fluxvm-kubeza".into(),
            ..Default::default()
        }
    }

    #[test]
    fn names() {
        assert_eq!(Distro::default(), Distro::K3s);
        assert_eq!("kubeza".parse::<Distro>().unwrap(), Distro::Kubeza);
        assert!("x".parse::<Distro>().is_err());
        assert_eq!(Distro::Kubeza.as_str(), "kubeza");
        assert_eq!(Distro::K3s.unit(Role::Agent), "k3s-agent");
        assert_eq!(Distro::Kubeza.unit(Role::Server), "zkube-server");
        assert_eq!(
            serde_json::to_string(&Distro::Kubeza).unwrap(),
            "\"kubeza\""
        );
        assert!(Distro::K3s.require_k3s("x").is_ok());
        assert!(Distro::Kubeza.require_k3s("upgrade").is_err());
    }

    #[test]
    fn journals_without_a_distro_are_k3s() {
        let old = serde_json::to_value(crate::kube_apple::model::sample_state("c")).unwrap();
        assert!(
            old.get("distro").is_none(),
            "a k3s journal is written as before"
        );
        let mut new = old.clone();
        let st: crate::kube_apple::model::State = serde_json::from_value(old).unwrap();
        assert!(st.distro.is_k3s());
        new["distro"] = "kubeza".into();
        let st: crate::kube_apple::model::State = serde_json::from_value(new).unwrap();
        assert_eq!(st.distro, Distro::Kubeza);
    }

    #[test]
    fn lifecycle_scripts_use_the_distribution_units() {
        let all = [
            script::is_active_script(Role::Server),
            script::is_active_script(Role::Agent),
            script::backup_script(Datastore::Sqlite, "1"),
            script::restore_script(Datastore::Etcd, "1"),
            script::snapshot_restore_script("a"),
        ];
        for s in &all {
            assert_eq!(Distro::K3s.adapt_units(s), s.as_str());
            let k = Distro::Kubeza.adapt_units(s);
            assert!(
                !k.contains("k3s.service") && !k.contains("k3s-agent.service"),
                "{k}"
            );
            assert!(k.contains("zkube-"), "{k}");
            // the binary keeps its path under both
            assert!(!k.contains("/usr/local/bin/zkube-"), "{k}");
        }
    }

    #[test]
    fn first_server_script() {
        let s = install_server_script(&o());
        assert!(
            s.contains("install server --yes --node-name cp1 --node-ip \"$PRIV\""),
            "{s}"
        );
        assert!(
            s.contains("--airgap-dir /var/lib/fluxvm-kubeza --offline --tls-san 127.0.0.1 --json")
        );
        assert!(!s.contains("--token-file") && !s.contains("--for-join"));
    }

    #[test]
    fn join_server_script() {
        let mut x = o();
        x.join_url = Some("https://10.89.0.2:6443".into());
        x.admin_kubeconfig = Some("/root/join.kubeconfig".into());
        let s = install_server_script(&x);
        assert!(s.contains("--for-join --token-file \"$t\"") && s.contains("cat > \"$t\""));
        assert!(s.contains("node join --role server --server https://10.89.0.2:6443 --token-file \"$t\" --kubeconfig /root/join.kubeconfig --hostname cp1 --json"));
        assert!(
            s.contains("[ $rc -ne 2 ]"),
            "an even server count is a warning"
        );
        assert!(s.contains("sudo -n rm -f /root/join.kubeconfig"));
    }

    #[test]
    fn agent_script() {
        let mut x = o();
        x.join_url = Some("https://10.89.0.2:6443".into());
        let s = install_agent_script(&x);
        assert!(s.contains(
            "install agent --server https://10.89.0.2:6443 --token-file \"$t\" --node-name cp1"
        ));
        assert!(s.contains("sudo -n") && !s.contains("/etc/rancher/k3s/token"));
    }

    #[test]
    fn rejects_unsafe_values() {
        let mut x = o();
        x.node_name = "a; rm -rf /".into();
        assert!(x.validate().is_err());
    }
}
