// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Provisioning helpers for connecting nodes and Macs to a cluster.
//!
//! 1. `fluxvm-node.json`: a strict descriptor. Unknown fields are errors, so a pasted `"token"` is refused rather
//!    than stored. The join token is only ever a *file path*; no value here can hold a secret.
//! 2. `JoinBundle`: what the Mac that owns the cluster writes for another Mac (API URL on the LAN, CA fingerprint,
//!    cluster, role, descriptor). Never the token: that travels as a separate 0600 file the user copies.
//! 3. Persistent routes: a launchd job that re-applies the pod/Service routes after reboot or a DHCP change.
//!
//! Pure functions only; nothing here touches the network, launchd or the routing table.

use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

// ---------------------------------------------------------------- descriptor

pub const DESCRIPTOR_FILE: &str = "fluxvm-node.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Join {
    /// `https://host:port` of the cluster API.
    pub url: String,
    /// Absolute path of a file holding the join token. The token itself is never in the descriptor.
    pub token_file: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    pub mirror: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Descriptor {
    pub version: u32,
    pub cluster: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join: Option<Join>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry: Option<Registry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub rosetta: bool,
}

const TOP_KEYS: &[&str] = &[
    "version", "cluster", "role", "join", "registry", "labels", "rosetta",
];
const JOIN_KEYS: &[&str] = &["url", "token_file"];
const REGISTRY_KEYS: &[&str] = &["mirror"];

fn looks_secret(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    ["token", "secret", "password", "passwd", "key", "credential"]
        .iter()
        .any(|w| k.contains(w))
}

fn check_keys(v: &Value, allowed: &[&str], at: &str, problems: &mut Vec<String>) {
    let Some(obj) = v.as_object() else { return };
    for k in obj.keys() {
        if allowed.contains(&k.as_str()) {
            continue;
        }
        let path = if at.is_empty() {
            k.clone()
        } else {
            format!("{at}.{k}")
        };
        if looks_secret(k) {
            problems.push(format!(
                "{path}: refused, a descriptor never holds a secret; put it in a file and name it with join.token_file"
            ));
        } else {
            problems.push(format!("{path}: unknown field"));
        }
    }
}

fn dns_label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 63
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn valid_https_url(u: &str) -> bool {
    let Some(rest) = u.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty()
        && !host.contains('@')
        && !host.contains(char::is_whitespace)
        && rest.len() == u.len() - "https://".len()
}

/// Every problem in `d`, empty when valid.
pub fn validate(d: &Descriptor) -> Vec<String> {
    let mut p = Vec::new();
    if d.version != 1 {
        p.push(format!("version: must be 1, got {}", d.version));
    }
    if !dns_label(&d.cluster) {
        p.push("cluster: must be a lower-case DNS label (a-z, 0-9, -)".into());
    }
    match d.role.as_str() {
        "server" | "agent" => {}
        other => p.push(format!("role: must be server or agent, got {other:?}")),
    }
    match (&d.join, d.role.as_str()) {
        (None, "agent") => p.push("join: an agent needs join {url, token_file}".into()),
        (Some(_), "server") => p.push(
            "join: refused for a server; a further server is added with its own checks, not a descriptor".into(),
        ),
        _ => {}
    }
    if let Some(j) = &d.join {
        if !valid_https_url(&j.url) {
            p.push(format!("join.url: must be an https URL, got {:?}", j.url));
        }
        let t = &j.token_file;
        if !t.starts_with('/') {
            p.push("join.token_file: must be an absolute path".into());
        } else if t.split('/').any(|c| c == "..") {
            p.push("join.token_file: must not contain ..".into());
        }
        if t.contains(char::is_whitespace) || t.len() > 1024 {
            p.push("join.token_file: must be a plain path (a token pasted here is refused)".into());
        }
    }
    if let Some(r) = &d.registry {
        let m = r.mirror.strip_prefix("https://").unwrap_or(&r.mirror);
        if m.is_empty() || m.contains(char::is_whitespace) || m.contains('@') || m.ends_with('/') {
            p.push(format!(
                "registry.mirror: must be https://host[:port] or host[:port], got {:?}",
                r.mirror
            ));
        }
    }
    for (k, v) in &d.labels {
        let ok = |s: &str| {
            !s.is_empty()
                && s.len() <= 63
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
        };
        if !ok(k) {
            p.push(format!("labels: bad key {k:?}"));
        }
        if v.len() > 63
            || !v
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            p.push(format!("labels.{k}: bad value"));
        }
    }
    p
}

/// Parse and validate a descriptor, reporting all problems at once. No error message echoes a field value that
/// could be a secret (unknown fields are reported by name only).
pub fn parse_descriptor(text: &str) -> Result<Descriptor> {
    let v: Value = serde_json::from_str(text)
        .map_err(|e| anyhow!("{DESCRIPTOR_FILE}: not valid JSON: {e}"))?;
    let mut problems = Vec::new();
    if !v.is_object() {
        bail!("{DESCRIPTOR_FILE}: must be a JSON object");
    }
    check_keys(&v, TOP_KEYS, "", &mut problems);
    if let Some(j) = v.get("join") {
        check_keys(j, JOIN_KEYS, "join", &mut problems);
    }
    if let Some(r) = v.get("registry") {
        check_keys(r, REGISTRY_KEYS, "registry", &mut problems);
    }
    // Missing required fields and wrong types: report each by name, then stop before the typed parse.
    for (key, kind) in [
        ("version", "number"),
        ("cluster", "string"),
        ("role", "string"),
    ] {
        match v.get(key) {
            None => problems.push(format!("{key}: required")),
            Some(x) => {
                let ok = match kind {
                    "number" => x.is_u64(),
                    _ => x.is_string(),
                };
                if !ok {
                    problems.push(format!("{key}: must be a {kind}"));
                }
            }
        }
    }
    if let Some(x) = v.get("rosetta") {
        if !x.is_boolean() {
            problems.push("rosetta: must be true or false".into());
        }
    }
    if problems.is_empty() {
        match serde_json::from_value::<Descriptor>(v) {
            Ok(d) => problems = validate(&d),
            Err(e) => problems.push(e.to_string()),
        }
        if problems.is_empty() {
            return serde_json::from_str(text).map_err(Into::into);
        }
    }
    bail!(
        "{DESCRIPTOR_FILE} has {} problem(s):\n  - {}",
        problems.len(),
        problems.join("\n  - ")
    )
}

// -------------------------------------------------------------------- bundle

pub const BUNDLE_SCHEMA: &str = "fluxvm.join-bundle/1";
pub const TOKEN_NOTE: &str = "The join token is NOT in this bundle. Copy it separately as a file with mode 0600 \
(for example `scp`), and point descriptor.join.token_file at it.";

/// SHA-256 of a DER certificate as 64 lower-case hex characters.
pub fn fingerprint_der(der: &[u8]) -> String {
    let d = Sha256::digest(der);
    d.iter().map(|b| format!("{b:02x}")).collect()
}

fn valid_fingerprint(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Debug, Clone)]
pub struct BundleInput {
    /// Bonjour host name of the owning Mac without `.local` (e.g. `mini`).
    pub host: String,
    pub port: u16,
    /// SHA-256 of the cluster CA certificate (DER), hex.
    pub ca_sha256: String,
    pub cluster: String,
    pub role: String,
    pub descriptor: Descriptor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JoinBundle {
    pub schema: String,
    pub api_url: String,
    pub ca_sha256: String,
    pub cluster: String,
    pub role: String,
    pub token_note: String,
    pub descriptor: Descriptor,
}

/// The bundle as pretty JSON. Never contains the token.
pub fn bundle(i: &BundleInput) -> String {
    let b = JoinBundle {
        schema: BUNDLE_SCHEMA.into(),
        api_url: format!(
            "https://{}.local:{}",
            i.host.trim_end_matches(".local"),
            i.port
        ),
        ca_sha256: i.ca_sha256.to_ascii_lowercase(),
        cluster: i.cluster.clone(),
        role: i.role.clone(),
        token_note: TOKEN_NOTE.into(),
        descriptor: i.descriptor.clone(),
    };
    serde_json::to_string_pretty(&b).unwrap_or_default() + "\n"
}

/// Parse and check a bundle; all problems at once.
pub fn verify_bundle(text: &str) -> Result<JoinBundle> {
    let v: Value =
        serde_json::from_str(text).map_err(|e| anyhow!("bundle: not valid JSON: {e}"))?;
    let mut p = Vec::new();
    if let Some(o) = v.as_object() {
        for k in o
            .keys()
            .filter(|k| looks_secret(k) && k.as_str() != "token_note")
        {
            p.push(format!("{k}: refused, a bundle never carries a secret"));
        }
    }
    let b: JoinBundle = match serde_json::from_value(v) {
        Ok(b) => b,
        Err(e) => {
            p.push(e.to_string());
            bail!(
                "bundle has {} problem(s):\n  - {}",
                p.len(),
                p.join("\n  - ")
            );
        }
    };
    if b.schema != BUNDLE_SCHEMA {
        p.push(format!(
            "schema: expected {BUNDLE_SCHEMA}, got {:?}",
            b.schema
        ));
    }
    if !valid_https_url(&b.api_url) || !b.api_url.contains(".local:") {
        p.push(format!(
            "api_url: must be https://<host>.local:<port>, got {:?}",
            b.api_url
        ));
    }
    if !valid_fingerprint(&b.ca_sha256) {
        p.push("ca_sha256: must be 64 lower-case hex characters".into());
    }
    if b.cluster != b.descriptor.cluster {
        p.push("cluster: differs from descriptor.cluster".into());
    }
    if b.role != b.descriptor.role {
        p.push("role: differs from descriptor.role".into());
    }
    p.extend(
        validate(&b.descriptor)
            .into_iter()
            .map(|m| format!("descriptor.{m}")),
    );
    if p.is_empty() {
        Ok(b)
    } else {
        bail!(
            "bundle has {} problem(s):\n  - {}",
            p.len(),
            p.join("\n  - ")
        )
    }
}

// -------------------------------------------------------------------- routes

pub const ROUTES_LABEL: &str = "dev.zyvor.fluxvm.kube-routes";

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Plist for the job that re-applies the pod and Service routes: `fluxctl kube route --install --quiet`, at load and
/// every 60 seconds (it is a no-op when the routes are already right, and it follows the VM's new DHCP address).
///
/// PRIVILEGE DESIGN. `/sbin/route add` needs root; the existing agent (launch_agent.rs) is a per-user LaunchAgent
/// and cannot run it. Options considered:
///  - sudoers entry (`user ALL=(root) NOPASSWD: /sbin/route`): lets any process of the user rewrite the routing
///    table without a password, and means editing /etc/sudoers.d. Widest privilege, and still needs a one-time
///    sudo. Rejected.
///  - `networksetup`: manages per-service settings (DNS, proxies, addresses), but has no command for arbitrary
///    static routes. It cannot do this job. Rejected.
///  - LaunchDaemon in /Library/LaunchDaemons running as root (CHOSEN): installed once with sudo, owned by
///    root:wheel 0644, no password prompt afterwards, narrowly scoped (the one command, no shell), runs at boot
///    before any login. The reason the agent uses a LaunchAgent (Virtualization.framework needs a login session)
///    does not apply: `route` is plain BSD networking. Cost: the job runs as root, so `fluxctl kube route` must
///    find the user's VM state; `name` is that user and the plist sets HOME=/Users/<name> for it, and the command
///    must only ever run its fixed `route add/change` for the two k3s ranges.
///
/// So despite the function name (kept to match the requested API) the output belongs in
/// `/Library/LaunchDaemons/{ROUTES_LABEL}.plist` and is loaded with `sudo launchctl bootstrap system <file>`.
/// `program` is the absolute path of fluxctl; `name` the macOS user who owns the cluster.
pub fn routes_launch_agent_plist(program: &str, name: &str) -> String {
    let program = xml_escape(program);
    let home = xml_escape(&format!("/Users/{name}"));
    let user = xml_escape(name);
    let log = xml_escape("/var/log/fluxvm-kube-routes.log");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{ROUTES_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{program}</string>
    <string>kube</string>
    <string>route</string>
    <string>--install</string>
    <string>--quiet</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>HOME</key><string>{home}</string>
    <key>FLUXVM_ROUTE_USER</key><string>{user}</string>
  </dict>
  <key>RunAtLoad</key><true/>
  <key>StartInterval</key><integer>60</integer>
  <key>ProcessType</key><string>Background</string>
  <key>StandardOutPath</key><string>{log}</string>
  <key>StandardErrorPath</key><string>{log}</string>
</dict>
</plist>
"#
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    /// CIDR, e.g. `10.42.0.0/16`.
    pub dest: String,
    /// The VM's address.
    pub gateway: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fix {
    Add(Route),
    /// Present with another gateway (the VM's DHCP address changed).
    Change(Route),
}

/// What must be done so every route in `want` is present with the right gateway. Routes in `current` that are not in
/// `want` are left alone (they are not ours).
pub fn routes_drift(current: &[Route], want: &[Route]) -> Vec<Fix> {
    want.iter()
        .filter_map(|w| match current.iter().find(|c| c.dest == w.dest) {
            None => Some(Fix::Add(w.clone())),
            Some(c) if c.gateway != w.gateway => Some(Fix::Change(w.clone())),
            Some(_) => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD_AGENT: &str = r#"{"version":1,"cluster":"home","role":"agent",
        "join":{"url":"https://mini.local:6443","token_file":"/etc/fluxvm/join-token"},
        "registry":{"mirror":"registry.lan:5000"},"labels":{"zone":"a"},"rosetta":true}"#;

    #[test]
    fn good_descriptor_parses() {
        let d = parse_descriptor(GOOD_AGENT).unwrap();
        assert_eq!(d.role, "agent");
        assert!(d.rosetta);
    }

    #[test]
    fn all_problems_reported_at_once() {
        let bad = r#"{"version":2,"cluster":"Bad Name","role":"agent",
            "join":{"url":"http://x","token_file":"rel/path"},"registry":{"mirror":"a b"}}"#;
        let e = parse_descriptor(bad).unwrap_err().to_string();
        for needle in [
            "version",
            "cluster",
            "join.url",
            "token_file",
            "registry.mirror",
        ] {
            assert!(e.contains(needle), "{needle} missing in {e}");
        }
        assert!(e.contains("5 problem"), "{e}");
        let e = parse_descriptor(r#"{"role":"agent"}"#)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("version: required") && e.contains("cluster: required"),
            "{e}"
        );
        // `join` is optional for a first server, so it is only required once the rest parses: an agent without one.
        let e = parse_descriptor(r#"{"version":1,"cluster":"c1","role":"agent"}"#)
            .unwrap_err()
            .to_string();
        assert!(e.contains("join: an agent needs"), "{e}");
    }

    #[test]
    fn secrets_refused_and_not_echoed() {
        let s = r#"{"version":1,"cluster":"home","role":"agent","token":"K10supersecret",
            "join":{"url":"https://a:1","token_file":"/t","password":"hunter2"}}"#;
        let e = parse_descriptor(s).unwrap_err().to_string();
        assert!(
            e.contains("token: refused") && e.contains("join.password: refused"),
            "{e}"
        );
        assert!(!e.contains("supersecret") && !e.contains("hunter2"));
        let e = parse_descriptor(r#"{"version":1,"cluster":"h","role":"server","extra":1}"#)
            .unwrap_err()
            .to_string();
        assert!(e.contains("extra: unknown field"));
    }

    #[test]
    fn server_must_not_join() {
        let s = GOOD_AGENT.replace("\"agent\"", "\"server\"");
        assert!(
            parse_descriptor(&s)
                .unwrap_err()
                .to_string()
                .contains("refused for a server")
        );
    }

    fn input() -> BundleInput {
        BundleInput {
            host: "mini".into(),
            port: 6443,
            ca_sha256: fingerprint_der(b"ca"),
            cluster: "home".into(),
            role: "agent".into(),
            descriptor: parse_descriptor(GOOD_AGENT).unwrap(),
        }
    }

    #[test]
    fn bundle_has_no_token_and_roundtrips() {
        let t = bundle(&input());
        assert!(t.contains("https://mini.local:6443"));
        assert!(t.contains("NOT in this bundle"));
        assert!(!t.contains("\"token\""));
        let b = verify_bundle(&t).unwrap();
        assert_eq!(b.cluster, "home");
        // A tampered bundle carrying a token is refused.
        let with = t.replacen('{', "{\"token\":\"abc\",", 1);
        assert!(
            verify_bundle(&with)
                .unwrap_err()
                .to_string()
                .contains("token: refused")
        );
    }

    #[test]
    fn fingerprint_format() {
        let f = fingerprint_der(b"x");
        assert_eq!(f.len(), 64);
        assert!(valid_fingerprint(&f));
        assert!(!valid_fingerprint(&f.to_uppercase()));
        let mut i = input();
        i.ca_sha256 = "abc".into();
        assert!(
            verify_bundle(&bundle(&i))
                .unwrap_err()
                .to_string()
                .contains("ca_sha256")
        );
    }

    #[test]
    fn plist_is_well_formed() {
        let p = routes_launch_agent_plist("/opt/bin/flux&ctl", "mini");
        assert!(p.contains("<string>dev.zyvor.fluxvm.kube-routes</string>"));
        assert!(p.contains("ROUTES") || p.contains("<key>RunAtLoad</key><true/>"));
        assert!(
            p.contains("<integer>60</integer>") && p.contains("--install") && p.contains("--quiet")
        );
        assert!(p.contains("flux&amp;ctl") && !p.contains("flux&ctl"));
        for tag in ["dict", "array", "plist"] {
            assert_eq!(
                p.matches(&format!("<{tag}>")).count() + p.matches(&format!("<{tag} ")).count(),
                p.matches(&format!("</{tag}>")).count(),
                "{tag}"
            );
        }
        assert!(ROUTES_LABEL.starts_with("dev.zyvor.fluxvm."));
    }

    #[test]
    fn drift() {
        let r = |d: &str, g: &str| Route {
            dest: d.into(),
            gateway: g.into(),
        };
        let want = [
            r("10.42.0.0/16", "192.168.64.5"),
            r("10.43.0.0/16", "192.168.64.5"),
        ];
        assert!(routes_drift(&want, &want).is_empty());
        assert_eq!(routes_drift(&[], &want).len(), 2);
        let cur = [
            r("10.42.0.0/16", "192.168.64.2"),
            r("10.43.0.0/16", "192.168.64.5"),
            r("1.0.0.0/8", "x"),
        ];
        assert_eq!(
            routes_drift(&cur, &want),
            vec![Fix::Change(want[0].clone())]
        );
    }
}
