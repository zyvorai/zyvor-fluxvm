// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Pure text generation for `studio publish`: unit files, nftables, Kubernetes manifests, proxy blocks and the
//! comment-preserving config edit. Nothing here reads the machine or holds a secret except `token_secret_yaml` and
//! `tls_secret_yaml`, whose output goes to `kubectl apply -f -` on stdin and is never printed.

use super::ProxyKind;
use super::facts::GatewayInfo;
use anyhow::{Context, Result, bail};
use base64::Engine as _;

pub const MARK: &str =
    "Managed by `fluxctl studio publish`; `fluxctl studio unpublish` removes it. Do not edit.";
pub const LABEL_KEY: &str = "app.kubernetes.io/managed-by";
pub const LABEL_VAL: &str = "fluxctl-studio-publish";
pub const FW_TABLE: &str = "fluxvm_studio";
pub const PROXY_SOCKET: &str = "fluxvm-studio-proxy.socket";
pub const PROXY_SERVICE: &str = "fluxvm-studio-proxy.service";
pub const FW_SERVICE: &str = "fluxvm-studio-firewall.service";
pub const NFT_FILE: &str = "/etc/fluxvm/studio-firewall.nft";
pub const NGINX_CONF: &str = "/etc/nginx/conf.d/fluxvm-studio.conf";

pub const SECURITY: &str = "\
SECURITY: FluxVM Studio controls virtual machines (create, stop, delete, shells, data). A public sign-in page is a
high-value target. Put it behind a VPN or an IP allow-list (--allow-cidr / your gateway's policy) and use a public
address only with that in place. There is no default account: the first admin is created at a hidden prompt.";

pub fn socket_unit(addr: &str, port: u16) -> String {
    format!(
        "# {MARK}\n[Unit]\nDescription=FluxVM Studio forwarder: {addr}:{port} to the loopback daemon (socket)\nDocumentation=https://github.com/zyvorai/zyvor-fluxvm/blob/main/docs/public-access.md\n\n[Socket]\nListenStream={addr}:{port}\n# The node address may appear after this unit starts (CNI interfaces come up late).\nFreeBind=true\n\n[Install]\nWantedBy=sockets.target\n"
    )
}

pub fn proxy_service_unit(proxyd: &str, port: u16) -> String {
    format!(
        "# {MARK}\n[Unit]\nDescription=FluxVM Studio forwarder to 127.0.0.1:{port}\nRequires={PROXY_SOCKET}\nAfter={PROXY_SOCKET} fluxvm.service\n\n[Service]\nExecStart={proxyd} 127.0.0.1:{port}\nNoNewPrivileges=yes\nPrivateTmp=yes\nPrivateDevices=yes\nProtectSystem=strict\nProtectHome=yes\nProtectKernelTunables=yes\nRestrictAddressFamilies=AF_INET AF_INET6\n"
    )
}

pub fn firewall_unit(nft: &str) -> String {
    format!(
        "# {MARK}\n[Unit]\nDescription=FluxVM Studio firewall (nftables table inet {FW_TABLE})\nBefore=network-pre.target\nWants=network-pre.target\n\n[Service]\nType=oneshot\nRemainAfterExit=yes\nExecStart={nft} -f {NFT_FILE}\nExecStop=-{nft} delete table inet {FW_TABLE}\n\n[Install]\nWantedBy=multi-user.target\n"
    )
}

/// A dedicated table: drops the daemon port on the named interfaces (the default route's, plus any `--public-interface`),
/// and (with `from_cidr`) on every non-loopback input from outside those networks. It does NOT drop the port on an
/// interface that is not named: publish cannot tell a LAN interface from a pod network, and dropping on a pod
/// interface would cut the gateway off from the forwarder. No other table or file is touched.
pub fn nft_rules(public_ifaces: &[String], port: u16, from_cidr: &[String]) -> String {
    let ifs = match public_ifaces {
        [one] => format!("\"{one}\""),
        many => format!(
            "{{ {} }}",
            many.iter()
                .map(|i| format!("\"{i}\""))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    };
    let mut s = format!(
        "# {MARK}\ntable inet {FW_TABLE}\ndelete table inet {FW_TABLE}\ntable inet {FW_TABLE} {{\n  chain input {{\n    type filter hook input priority 0; policy accept;\n    iifname {ifs} tcp dport {port} counter drop comment \"FluxVM daemon port is not for the public interface\"\n"
    );
    if !from_cidr.is_empty() {
        s.push_str(&format!(
            "    iifname != \"lo\" ip saddr != {{ {} }} tcp dport {port} counter drop comment \"only the gateway networks may use the forwarder\"\n",
            from_cidr.join(", ")
        ));
    }
    s.push_str("  }\n}\n");
    s
}

pub fn ufw_note(public_ifaces: &[String], port: u16) -> String {
    let cmds = public_ifaces
        .iter()
        .map(|i| format!("`ufw deny in on {i} to any port {port} proto tcp`"))
        .collect::<Vec<_>>()
        .join(" and ");
    format!("ufw is active and nft is not available: not applied. Run {cmds} yourself.")
}

pub fn pf_note(port: u16) -> String {
    format!(
        "macOS: no firewall rule is applied. The daemon stays on loopback; if you must, add `block in proto tcp to any port {port}` to a pf anchor."
    )
}

fn b64(s: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(s)
}

fn meta(kind_name: &str, ns: &str) -> String {
    format!("  name: {kind_name}\n  namespace: {ns}\n  labels:\n    {LABEL_KEY}: {LABEL_VAL}\n")
}

#[derive(Clone, Debug)]
pub struct KubeObj {
    /// What `kubectl get` calls it.
    pub api_kind: &'static str,
    pub name: String,
    pub yaml: String,
}

pub struct GatewayParams<'a> {
    pub ns: &'a str,
    pub host: &'a str,
    pub node_address: &'a str,
    pub daemon_port: u16,
    pub gateway_port: u16,
    pub class: &'a str,
    pub tls_secret: &'a str,
}

pub fn gateway_objects(p: &GatewayParams) -> Vec<KubeObj> {
    let (ns, host, addr, dp, gp) = (p.ns, p.host, p.node_address, p.daemon_port, p.gateway_port);
    let m = |n: &str| meta(n, ns);
    vec![
        KubeObj {
            api_kind: "service",
            name: "fluxvm-studio".into(),
            yaml: format!(
                "apiVersion: v1\nkind: Service\nmetadata:\n{}spec:\n  # No selector: the endpoint is the node, listed in the EndpointSlice.\n  ports:\n    - name: http\n      port: {dp}\n      targetPort: {dp}\n      protocol: TCP\n",
                m("fluxvm-studio")
            ),
        },
        KubeObj {
            api_kind: "endpointslice",
            name: "fluxvm-studio-node".into(),
            yaml: format!(
                "apiVersion: discovery.k8s.io/v1\nkind: EndpointSlice\nmetadata:\n  name: fluxvm-studio-node\n  namespace: {ns}\n  labels:\n    kubernetes.io/service-name: fluxvm-studio\n    {LABEL_KEY}: {LABEL_VAL}\naddressType: IPv4\nports:\n  - name: http\n    port: {dp}\n    protocol: TCP\nendpoints:\n  - addresses: [\"{addr}\"]\n    conditions:\n      ready: true\n"
            ),
        },
        KubeObj {
            api_kind: "gateway",
            name: "fluxvm-studio".into(),
            yaml: format!(
                "apiVersion: gateway.networking.k8s.io/v1\nkind: Gateway\nmetadata:\n{}spec:\n  gatewayClassName: {}\n  listeners:\n    - name: https\n      protocol: HTTPS\n      port: {gp}\n      hostname: {host}\n      tls:\n        mode: Terminate\n        certificateRefs:\n          - kind: Secret\n            name: {}\n      allowedRoutes:\n        namespaces:\n          from: Same\n",
                m("fluxvm-studio"),
                p.class,
                p.tls_secret
            ),
        },
        KubeObj {
            api_kind: "httproute",
            name: "fluxvm-studio".into(),
            yaml: format!(
                "apiVersion: gateway.networking.k8s.io/v1\nkind: HTTPRoute\nmetadata:\n{}spec:\n  parentRefs:\n    - name: fluxvm-studio\n  hostnames: [\"{host}\"]\n  rules:\n    - matches:\n        - path: {{ type: PathPrefix, value: / }}\n      backendRefs:\n        - name: fluxvm-studio\n          port: {dp}\n      timeouts:\n        request: 0s   # Studio streams events and terminals\n",
                m("fluxvm-studio")
            ),
        },
    ]
}

pub fn certificate_object(ns: &str, host: &str, secret: &str, issuer: &str, kind: &str) -> KubeObj {
    KubeObj {
        api_kind: "certificate",
        name: "fluxvm-studio".into(),
        yaml: format!(
            "apiVersion: cert-manager.io/v1\nkind: Certificate\nmetadata:\n{}spec:\n  secretName: {secret}\n  dnsNames: [\"{host}\"]\n  issuerRef:\n    name: {issuer}\n    kind: {kind}\n",
            meta("fluxvm-studio", ns)
        ),
    }
}

pub fn namespace_yaml(ns: &str) -> String {
    format!(
        "apiVersion: v1\nkind: Namespace\nmetadata:\n  name: {ns}\n  labels:\n    {LABEL_KEY}: {LABEL_VAL}\n"
    )
}

pub fn tls_secret_yaml(ns: &str, name: &str, crt: &[u8], key: &[u8]) -> String {
    format!(
        "apiVersion: v1\nkind: Secret\nmetadata:\n  name: {name}\n  namespace: {ns}\n  labels:\n    {LABEL_KEY}: {LABEL_VAL}\ntype: kubernetes.io/tls\ndata:\n  tls.crt: {}\n  tls.key: {}\n",
        b64(crt),
        b64(key)
    )
}

pub fn token_secret_yaml(ns: &str, name: &str, token: &str) -> String {
    format!(
        "apiVersion: v1\nkind: Secret\nmetadata:\n  name: {name}\n  namespace: {ns}\n  labels:\n    {LABEL_KEY}: {LABEL_VAL}\ntype: Opaque\ndata:\n  token: {}\n",
        b64(token.as_bytes())
    )
}

/// Listener port: the one asked for, else the first free from 9443. Refuses a taken one, naming who holds it.
pub fn choose_port(
    requested: Option<u16>,
    others: &[GatewayInfo],
    ours: (&str, &str),
    daemon_port: u16,
) -> Result<u16> {
    let holder = |p: u16| {
        others
            .iter()
            .filter(|g| !(g.namespace == ours.0 && g.name == ours.1))
            .find(|g| g.ports.contains(&p))
    };
    if let Some(p) = requested {
        if let Some(g) = holder(p) {
            bail!(
                "port {p} is already a listener of Gateway {}/{}. A controller that maps each listener to a fixed port refuses a second Gateway on it (`PortUnavailable: listen tcp 0.0.0.0:{p}: address already in use`). Choose another with --port (free: {}).",
                g.namespace,
                g.name,
                (9443..9500)
                    .find(|c| holder(*c).is_none() && *c != daemon_port)
                    .unwrap_or(9443)
            );
        }
        return Ok(p);
    }
    (9443u16..9500)
        .find(|c| holder(*c).is_none() && *c != daemon_port)
        .context("no free listener port between 9443 and 9499; pass --port")
}

pub fn proxy_block(
    kind: ProxyKind,
    host: &str,
    port: u16,
    allow: &[String],
    cert: Option<(&str, &str)>,
) -> String {
    match kind {
        ProxyKind::Caddy => {
            let mut s = format!("# {MARK}\n{host} {{\n");
            if let Some((c, k)) = cert {
                s.push_str(&format!("    tls {c} {k}\n"));
            }
            if !allow.is_empty() {
                s.push_str(&format!(
                    "    @denied not remote_ip {}\n    respond @denied 403\n",
                    allow.join(" ")
                ));
            }
            s.push_str(&format!(
                "    header Strict-Transport-Security \"max-age=31536000\"\n    reverse_proxy 127.0.0.1:{port} {{\n        # Overwrite, never append: a client must not be able to name its own address.\n        header_up X-Forwarded-For {{remote_host}}\n        header_up X-Forwarded-Proto https\n        flush_interval -1\n    }}\n}}\n"
            ));
            s
        }
        ProxyKind::Nginx => {
            let (c, k) = cert.unwrap_or((
                "/etc/fluxvm/studio-tls/tls.crt",
                "/etc/fluxvm/studio-tls/tls.key",
            ));
            let mut s = format!(
                "# {MARK}\nmap $http_upgrade $fluxvm_studio_upgrade {{ default upgrade; \"\" close; }}\nserver {{\n    listen 80;\n    server_name {host};\n    return 301 https://$host$request_uri;\n}}\nserver {{\n    listen 443 ssl;\n    http2 on;\n    server_name {host};\n    ssl_certificate     {c};\n    ssl_certificate_key {k};\n    ssl_protocols TLSv1.2 TLSv1.3;\n    add_header Strict-Transport-Security \"max-age=31536000\" always;\n"
            );
            for a in allow {
                s.push_str(&format!("    allow {a};\n"));
            }
            if !allow.is_empty() {
                s.push_str("    deny all;\n");
            }
            s.push_str(&format!(
                "    location / {{\n        proxy_pass http://127.0.0.1:{port};\n        proxy_http_version 1.1;\n        proxy_set_header Host $host;\n        proxy_set_header X-Forwarded-For $remote_addr;\n        proxy_set_header X-Forwarded-Proto https;\n        proxy_set_header Upgrade $http_upgrade;\n        proxy_set_header Connection $fluxvm_studio_upgrade;\n        proxy_buffering off;\n        proxy_read_timeout 3600s;\n    }}\n}}\n"
            ));
            s
        }
    }
}

pub struct ConfigEdit<'a> {
    pub users_file: &'a str,
    pub token_name: &'a str,
    pub token_value: &'a str,
    /// Replace the value of an existing entry with this name.
    pub replace_token: bool,
}

/// Adds `auth.users_file` (if unset), `auth.trusted_proxy = true` and the service token entry. Comments and layout
/// stay. Returns the new text; an unchanged config comes back byte for byte.
pub fn edit_config(raw: &str, e: &ConfigEdit) -> Result<String> {
    use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, value};
    let mut doc: DocumentMut = raw.parse().context("the config is not valid TOML")?;
    if !doc.contains_key("auth") {
        let mut t = Table::new();
        t.set_implicit(false);
        doc["auth"] = Item::Table(t);
    }
    let auth = doc["auth"]
        .as_table_mut()
        .context("[auth] in the config is not a table")?;
    if !auth.contains_key("users_file") {
        auth["users_file"] = value(e.users_file);
    }
    if auth.get("trusted_proxy").and_then(|v| v.as_bool()) != Some(true) {
        auth["trusted_proxy"] = value(true);
    }
    if !auth.contains_key("tokens") {
        auth["tokens"] = Item::ArrayOfTables(ArrayOfTables::new());
    }
    let toks = auth["tokens"]
        .as_array_of_tables_mut()
        .context("auth.tokens is not an array of tables")?;
    let existing = toks
        .iter_mut()
        .find(|t| t.get("name").and_then(|n| n.as_str()) == Some(e.token_name));
    match existing {
        Some(t) => {
            let same = t.get("token").and_then(|v| v.as_str()) == Some(e.token_value);
            if !same && e.replace_token {
                t["token"] = value(e.token_value);
            }
            if t.get("role").and_then(|v| v.as_str()) != Some("admin") {
                t["role"] = value("admin");
            }
        }
        None => {
            let mut t = Table::new();
            t["token"] = value(e.token_value);
            t["role"] = value("admin");
            t["name"] = value(e.token_name);
            toks.push(t);
        }
    }
    Ok(doc.to_string())
}

/// The value of the named `[[auth.tokens]]` entry, if any.
pub fn config_token(raw: &str, name: &str) -> Option<String> {
    let t: toml::Table = raw.parse().ok()?;
    t.get("auth")?
        .get("tokens")?
        .as_array()?
        .iter()
        .find(|t| t.get("name").and_then(|n| n.as_str()) == Some(name))?
        .get("token")?
        .as_str()
        .map(String::from)
}

/// Does the text hold a credential (token or password hash)?
pub fn has_credentials(text: &str) -> bool {
    text.lines().any(|l| {
        let l = l.trim_start();
        (l.starts_with("token") && l.contains('=') && !l.starts_with('#'))
            || (l.starts_with("password_hash") && !l.starts_with('#'))
            || l.contains("PRIVATE KEY")
    })
}
