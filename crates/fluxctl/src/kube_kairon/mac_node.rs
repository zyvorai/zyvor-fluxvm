// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Running `kairon-node` natively on a Mac (pure parts: no I/O, no process spawning).
//!
//! A Mac has no kubelet, so `kairon-node` creates and heartbeats its own `Node` object using `KAIRON_KUBE_URL`,
//! `KAIRON_KUBE_TOKEN` (a ServiceAccount token), `KAIRON_KUBE_CA` (a PATH to a CA file, not PEM text) and `NODE_NAME`.
//! Sources: zyvor-kairon `docs/runbook-macos-node.md`, `docs/macos.md`, `scripts/macos-node.sh`, `deploy/macos/rbac.yaml`.
//!
//! The token lives only in a 0600 env file. `kairon-node` does not read an env file itself, so the LaunchAgent runs
//! `/bin/sh -c 'set -a; . ENV_FILE; set +a; exec kairon-node ...'`, exactly as Kairon's own `scripts/macos-node.sh`
//! does. The plist holds no secret.

use std::fmt::Write as _;

/// Label prefix of FluxVM LaunchAgents. Kairon's own script uses `dev.zyvor.kairon-node`; this one is distinct so
/// both can never fight over one label.
pub const LABEL: &str = "dev.zyvor.fluxvm.kairon-node";
pub const SERVICE_ACCOUNT: &str = "kairon-node";
pub const CLUSTER_ROLE: &str = "kairon-node-macos";
/// Mode of the env file (it holds the token).
pub const ENV_FILE_MODE: u32 = 0o600;
/// Paths relative to the user's home directory.
pub const ENV_FILE_REL: &str = ".config/fluxvm/kairon-node.env";
pub const CA_FILE_REL: &str = ".config/fluxvm/kairon-node-ca.pem";
pub const LOG_REL: &str = "Library/Logs/kairon-node.log";
pub const PLIST_REL: &str = "Library/LaunchAgents/dev.zyvor.fluxvm.kairon-node.plist";
/// Token lifetime asked of `kubectl create token` (the API server may cap it; rotation is then needed).
pub const TOKEN_DURATION: &str = "8760h";
const THROTTLE_SECS: u32 = 30;
/// Flags Kairon's script passes to `kairon-node`.
const NODE_FLAGS: &str = "--interval=3s --health-addr=127.0.0.1:32302";

/// DNS-1123 subdomain, as a Node name must be.
pub fn valid_node_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 253
        && n.split('.').all(|l| {
            !l.is_empty()
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

/// The documented ServiceAccount plus `deploy/macos/rbac.yaml` (ClusterRole and ClusterRoleBinding), verbatim rules.
/// The ServiceAccount is from `deploy/rbac.yaml` (the chart makes it too; applying it again is harmless).
/// The binding subject namespace is `namespace` (Kairon's default is `kairon-system`).
pub fn rbac_manifest(namespace: &str) -> String {
    format!(
        r#"apiVersion: v1
kind: ServiceAccount
metadata:
  name: {SERVICE_ACCOUNT}
  namespace: {namespace}
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRole
metadata:
  name: {CLUSTER_ROLE}
rules:
  - apiGroups: [""]
    resources: ["nodes"]
    verbs: ["get", "list", "create", "patch"]
  - apiGroups: [""]
    resources: ["nodes/status"]
    verbs: ["patch"]
  - apiGroups: ["kairon.zyvor.dev"]
    resources: ["macnetworks"]
    verbs: ["get", "list"]
---
apiVersion: rbac.authorization.k8s.io/v1
kind: ClusterRoleBinding
metadata:
  name: {CLUSTER_ROLE}
roleRef:
  apiGroup: rbac.authorization.k8s.io
  kind: ClusterRole
  name: {CLUSTER_ROLE}
subjects:
  - kind: ServiceAccount
    name: {SERVICE_ACCOUNT}
    namespace: {namespace}
"#
    )
}

/// The variables `kairon-node` reads. `ca_path` is a file path (`KAIRON_KUBE_CA` is a path, not PEM text; write the CA
/// to `CA_FILE_REL` first). Contains the token: only ever written to the 0600 env file.
pub fn node_env(url: &str, ca_path: &str, token: &str, node_name: &str) -> Vec<(String, String)> {
    [
        ("NODE_NAME", node_name),
        ("KAIRON_KUBE_URL", url),
        ("KAIRON_KUBE_TOKEN", token),
        ("KAIRON_KUBE_CA", ca_path),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect()
}

/// Single-quote for sh.
fn shq(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Env file text, `KEY='value'` lines that `. FILE` sources safely.
pub fn env_file_contents(env: &[(String, String)]) -> String {
    let mut out = String::new();
    for (k, v) in env {
        let _ = writeln!(out, "{k}={}", shq(v));
    }
    out
}

/// The shell script the LaunchAgent runs (the wrapper kairon-node needs, since it cannot read an env file itself).
pub fn wrapper_script(program: &str, env_file_path: &str) -> String {
    format!(
        "set -a; . {}; set +a; exec {} {NODE_FLAGS}",
        shq(env_file_path),
        shq(program)
    )
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// The LaunchAgent plist. Holds the env file's PATH, never its contents. `log` is `~/Library/Logs/kairon-node.log`
/// (absolute: pass `home.join(LOG_REL)`).
pub fn launch_agent_plist(
    program: &str,
    env_file_path: &str,
    node_name: &str,
    log: &str,
) -> String {
    let script = xml_escape(&wrapper_script(program, env_file_path));
    let node = xml_escape(node_name);
    let log = xml_escape(log);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>/bin/sh</string>
    <string>-c</string>
    <string>{script}</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>NODE_NAME</key><string>{node}</string>
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ProcessType</key><string>Interactive</string>
  <key>ThrottleInterval</key><integer>{THROTTLE_SECS}</integer>
  <key>StandardOutPath</key><string>{log}</string>
  <key>StandardErrorPath</key><string>{log}</string>
</dict>
</plist>
"#
    )
}

/// Where a step's stdin comes from. Never a secret in an argument.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stdin {
    RbacManifest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// `kubectl ARGS`, optionally with stdin. `stdout_is_secret`: stdout is the ServiceAccount token; keep it in memory,
    /// never print or log it.
    Kubectl {
        args: Vec<String>,
        stdin: Option<Stdin>,
        stdout_is_secret: bool,
    },
    /// Write the Kubernetes CA (PEM, from the kubeconfig) to a file under HOME (mode 0644; a CA is public).
    WriteCa { rel_path: String },
    /// Write `node_env(url, ca, <captured token>, node)` via `env_file_contents` under HOME with this mode.
    WriteEnvFile { rel_path: String, mode: u32 },
    /// Write `launch_agent_plist(..)` under HOME (0644).
    InstallPlist { rel_path: String },
    /// `launchctl ARGS` (`gui/<uid>` is the caller's domain; `{PLIST}` is the absolute plist path).
    Launchctl { args: Vec<String> },
    /// Poll `kubectl ARGS` until stdout is `expect`, up to `timeout_secs` (the Node does not exist until kairon-node
    /// has registered, so "not found" is retried).
    WaitNode {
        args: Vec<String>,
        expect: String,
        timeout_secs: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub id: &'static str,
    pub summary: String,
    pub action: Action,
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| (*x).to_owned()).collect()
}

/// The ordered steps. `namespace` is `kairon-system` unless Kairon was installed elsewhere; `api_url` only appears in
/// the summaries (it goes into the env file, not into an argument). No step carries a secret.
pub fn plan(node_name: &str, api_url: &str, namespace: &str) -> Vec<Step> {
    let ns = namespace;
    vec![
        Step {
            id: "rbac",
            summary: format!("apply the Mac node RBAC for ServiceAccount {ns}/{SERVICE_ACCOUNT}"),
            action: Action::Kubectl {
                args: s(&["apply", "-f", "-"]),
                stdin: Some(Stdin::RbacManifest),
                stdout_is_secret: false,
            },
        },
        Step {
            id: "token",
            summary: format!(
                "create a {TOKEN_DURATION} token for {SERVICE_ACCOUNT} (kept in memory)"
            ),
            action: Action::Kubectl {
                args: s(&[
                    "-n",
                    ns,
                    "create",
                    "token",
                    SERVICE_ACCOUNT,
                    &format!("--duration={TOKEN_DURATION}"),
                ]),
                stdin: None,
                stdout_is_secret: true,
            },
        },
        Step {
            id: "ca",
            summary: "write the cluster CA to a file kairon-node can read".into(),
            action: Action::WriteCa {
                rel_path: CA_FILE_REL.into(),
            },
        },
        Step {
            id: "env",
            summary: format!("write {ENV_FILE_REL} (mode 0600) for node {node_name} at {api_url}"),
            action: Action::WriteEnvFile {
                rel_path: ENV_FILE_REL.into(),
                mode: ENV_FILE_MODE,
            },
        },
        Step {
            id: "plist",
            summary: format!("write the LaunchAgent {LABEL}"),
            action: Action::InstallPlist {
                rel_path: PLIST_REL.into(),
            },
        },
        Step {
            id: "bootout",
            summary: "unload any earlier copy (failure ignored)".into(),
            action: Action::Launchctl {
                args: s(&["bootout", &format!("{{DOMAIN}}/{LABEL}")]),
            },
        },
        Step {
            id: "bootstrap",
            summary: "load the LaunchAgent".into(),
            action: Action::Launchctl {
                args: s(&["bootstrap", "{DOMAIN}", "{PLIST}"]),
            },
        },
        Step {
            id: "ready",
            summary: format!("wait for Node {node_name} to be Ready"),
            action: Action::WaitNode {
                args: s(&[
                    "get",
                    "node",
                    node_name,
                    "-o",
                    r#"jsonpath={.status.conditions[?(@.type=="Ready")].status}"#,
                ]),
                expect: "True".into(),
                timeout_secs: 120,
            },
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    const TOKEN: &str = "eyJSECRET.TOKEN.VALUE";

    fn all_args(p: &[Step]) -> Vec<String> {
        p.iter()
            .flat_map(|st| match &st.action {
                Action::Kubectl { args, .. }
                | Action::Launchctl { args }
                | Action::WaitNode { args, .. } => args.clone(),
                _ => vec![],
            })
            .collect()
    }

    #[test]
    fn no_secret_in_args_or_plist() {
        let p = plan("mac-1", "https://10.0.0.1:6443", "kairon-system");
        let plist = launch_agent_plist(
            "/opt/kairon-node",
            "/Users/u/.config/fluxvm/kairon-node.env",
            "mac-1",
            "/l",
        );
        assert!(!plist.contains(TOKEN) && !plist.contains("KAIRON_KUBE_TOKEN"));
        for a in all_args(&p) {
            assert!(!a.contains(TOKEN) && !a.to_lowercase().contains("bearer"));
        }
        let env = env_file_contents(&node_env("https://x", "/ca.pem", TOKEN, "mac-1"));
        assert!(env.contains(TOKEN));
        assert!(!rbac_manifest("kairon-system").contains(TOKEN));
    }

    #[test]
    fn env_file_mode_and_quoting() {
        assert_eq!(ENV_FILE_MODE, 0o600);
        assert!(
            plan("m", "u", "ns")
                .iter()
                .any(|st| matches!(&st.action, Action::WriteEnvFile { mode: 0o600, .. }))
        );
        let e = env_file_contents(&node_env("u", "/c", "it's", "n"));
        assert!(e.contains(r"KAIRON_KUBE_TOKEN='it'\''s'"));
    }

    #[test]
    fn plist_shape() {
        let p = launch_agent_plist(
            "/opt/a&b/kairon-node",
            "/h/.config/fluxvm/kairon-node.env",
            "mac-1",
            "/h/Library/Logs/kairon-node.log",
        );
        assert!(p.contains("<key>Label</key><string>dev.zyvor.fluxvm.kairon-node</string>"));
        assert!(p.starts_with("<?xml"));
        assert!(p.contains("<key>KeepAlive</key><true/>"));
        assert!(p.contains("<key>ThrottleInterval</key><integer>30</integer>"));
        assert!(p.contains("/h/Library/Logs/kairon-node.log"));
        // The script sits inside XML text, so its single quotes are escaped; launchd decodes them back.
        assert!(p.contains(". &apos;/h/.config/fluxvm/kairon-node.env&apos;"));
        assert!(p.contains("/opt/a&amp;b/kairon-node"));
        assert!(PLIST_REL.starts_with("Library/LaunchAgents/dev.zyvor.fluxvm."));
        assert!(LOG_REL.starts_with("Library/Logs/"));
    }

    #[test]
    fn rbac_parses() {
        let docs: Vec<serde_yaml::Value> =
            serde_yaml::Deserializer::from_str(&rbac_manifest("ns1"))
                .map(|d| serde_yaml::Value::deserialize(d).unwrap())
                .collect();
        let kinds: Vec<_> = docs.iter().map(|d| d["kind"].as_str().unwrap()).collect();
        assert_eq!(
            kinds,
            ["ServiceAccount", "ClusterRole", "ClusterRoleBinding"]
        );
        assert_eq!(docs[2]["subjects"][0]["namespace"].as_str(), Some("ns1"));
        assert_eq!(docs[1]["rules"].as_sequence().unwrap().len(), 3);
    }

    #[test]
    fn plan_order_and_names() {
        let p = plan("mac-1", "u", "kairon-system");
        let ids: Vec<_> = p.iter().map(|x| x.id).collect();
        assert_eq!(
            ids,
            [
                "rbac",
                "token",
                "ca",
                "env",
                "plist",
                "bootout",
                "bootstrap",
                "ready"
            ]
        );
        assert!(
            valid_node_name("mac-studio-1") && !valid_node_name("Mac_1") && !valid_node_name("")
        );
    }
}
