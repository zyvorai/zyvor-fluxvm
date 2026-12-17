// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl service expose gateway|proxy`: prints, and never applies, the pieces for reaching FluxVM Studio from other
//! people's browsers: a Kubernetes Gateway API route to the node, or a TLS reverse proxy (Caddy and nginx) for a host
//! that is not in Kubernetes. Everything is text for an operator to review. No secret is generated or embedded: the TLS
//! certificate is referenced by Secret name (gateway) or by file path (proxy).

use clap::ValueEnum;

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum, Debug)]
pub enum ExposeMode {
    /// Kubernetes Gateway API: Gateway, HTTPRoute, Service and EndpointSlice pointing at this node.
    Gateway,
    /// A reverse proxy with TLS in front of a loopback daemon: Caddy and nginx.
    Proxy,
}

#[derive(clap::Args, Clone, Debug)]
pub struct ExposeArgs {
    /// Public host name of Studio, for example studio.example.com.
    #[arg(long, default_value = "studio.example.com")]
    pub host: String,
    /// Gateway mode: an address of this node that the cluster's pods can reach (the daemon must listen on it).
    #[arg(long, default_value = "192.0.2.10")]
    pub node_address: String,
    /// The FluxVM port (default: the port of `listen`, normally 7788).
    #[arg(long, default_value_t = 7788)]
    pub port: u16,
    /// Gateway mode: namespace for the Service, Gateway and HTTPRoute.
    #[arg(long, default_value = "fluxvm-system")]
    pub namespace: String,
    /// Gateway mode: the GatewayClass your cluster provides (`kubectl get gatewayclass`).
    #[arg(long, default_value = "REPLACE_WITH_YOUR_GATEWAYCLASS")]
    pub gateway_class: String,
    /// Gateway mode: name of the existing kubernetes.io/tls Secret holding the certificate (never created here).
    #[arg(long, default_value = "fluxvm-studio-tls")]
    pub tls_secret: String,
    /// Proxy mode: certificate and key files on the proxy host (Caddy fetches its own when these stay unset).
    #[arg(long)]
    pub tls_cert: Option<String>,
    #[arg(long)]
    pub tls_key: Option<String>,
    /// Source networks allowed to reach Studio (repeatable): the office or VPN range. Written into the proxy config
    /// and the gateway policy notes. Without any, the output carries a loud reminder instead.
    #[arg(long = "allow-cidr")]
    pub allow_cidr: Vec<String>,
    /// Gateway mode: the pod or node networks the Gateway's data plane connects from, for the host firewall rule.
    #[arg(long = "from-cidr")]
    pub from_cidr: Vec<String>,
}

const SECURITY: &str = "\
# SECURITY: FluxVM Studio controls virtual machines. A public sign-in page is a high-value target.
#   * Prefer a VPN or an IP allow-list in front of it (--allow-cidr); use a public address only with that in place.
#   * Create users with `fluxctl user add` (the password is typed at a prompt, never put in a file or an argument).
#   * Nothing below contains a secret. Review it before you apply it; fluxctl applies nothing.
";

pub fn render(mode: ExposeMode, a: &ExposeArgs) -> String {
    let mut o = String::new();
    o.push_str(SECURITY);
    if a.allow_cidr.is_empty() {
        o.push_str(
            "# WARNING: no --allow-cidr given, so the examples below admit the whole internet.\n",
        );
    }
    o.push('\n');
    match mode {
        ExposeMode::Gateway => gateway(a, &mut o),
        ExposeMode::Proxy => proxy(a, &mut o),
    }
    o
}

fn gateway(a: &ExposeArgs, o: &mut String) {
    let (ns, host, port, addr) = (&a.namespace, &a.host, a.port, &a.node_address);
    o.push_str(&format!(
        r#"# ---- 1. FluxVM config on the node (/etc/fluxvm.toml; edit it yourself, fluxctl does not) -------------------
# The daemon must listen where the cluster's pods can reach it, and must be told TLS ends at the gateway.
#   listen = "{addr}:{port}"
#   [auth]
#   trusted_proxy = true          # cookies get Secure; X-Forwarded-For / -Proto are trusted from the gateway
# Then: fluxctl user add NAME --role admin     (prompts for the password)
# Restart the daemon. It refuses to start if listen is not loopback and neither tokens nor users exist.

# ---- 2. Host firewall on the node: only the gateway's data plane may reach the FluxVM port -------------------
# trusted_proxy trusts X-Forwarded-* from whoever connects, so the port MUST NOT be open to anyone else.
"#
    ));
    let from = if a.from_cidr.is_empty() {
        "POD_OR_NODE_CIDR_OF_THE_GATEWAY".to_string()
    } else {
        a.from_cidr.join(", ")
    };
    o.push_str(&format!(
        r#"# nftables (Linux):
#   nft add table inet fluxvm_studio
#   nft 'add chain inet fluxvm_studio in {{ type filter hook input priority 0; policy accept; }}'
#   nft 'add rule inet fluxvm_studio in tcp dport {port} ip saddr {{ {from} }} accept'
#   nft 'add rule inet fluxvm_studio in tcp dport {port} drop'
# ufw: ufw allow from <cidr> to any port {port} proto tcp   (one line per CIDR), then ufw deny {port}/tcp
# macOS pf: pass in proto tcp from {{ {from} }} to any port {port}; block in proto tcp to any port {port}

# ---- 3. Kubernetes objects (review, then kubectl apply -f) --------------------------------------------------
apiVersion: v1
kind: Service
metadata:
  name: fluxvm-studio
  namespace: {ns}
spec:
  # No selector: the endpoints are the node, listed by hand in the EndpointSlice below.
  ports:
    - name: http
      port: {port}
      targetPort: {port}
      protocol: TCP
---
apiVersion: discovery.k8s.io/v1
kind: EndpointSlice
metadata:
  name: fluxvm-studio-node
  namespace: {ns}
  labels:
    kubernetes.io/service-name: fluxvm-studio
addressType: IPv4
ports:
  - name: http
    port: {port}
    protocol: TCP
endpoints:
  - addresses: ["{addr}"]
    conditions:
      ready: true
---
apiVersion: gateway.networking.k8s.io/v1
kind: Gateway
metadata:
  name: fluxvm-studio
  namespace: {ns}
spec:
  gatewayClassName: {class}
  listeners:
    - name: https
      protocol: HTTPS
      port: 443
      hostname: {host}
      tls:
        mode: Terminate
        certificateRefs:
          - kind: Secret
            name: {secret}      # an existing kubernetes.io/tls Secret in this namespace; not created here
      allowedRoutes:
        namespaces:
          from: Same
---
apiVersion: gateway.networking.k8s.io/v1
kind: HTTPRoute
metadata:
  name: fluxvm-studio
  namespace: {ns}
spec:
  parentRefs:
    - name: fluxvm-studio
  hostnames: ["{host}"]
  rules:
    - matches:
        - path: {{ type: PathPrefix, value: / }}
      backendRefs:
        - name: fluxvm-studio
          port: {port}
      timeouts:
        request: 0s            # Studio streams events and terminals; do not cut long requests
"#,
        class = a.gateway_class,
        secret = a.tls_secret,
    ));
    if a.allow_cidr.is_empty() {
        o.push_str("# Limit who can reach the Gateway: a NetworkPolicy / your gateway's security policy for the office or VPN range, or a cloud firewall on the load balancer.\n");
    } else {
        o.push_str(&format!(
            "# Limit the Gateway to {}: use your gateway implementation's client-IP policy (for example Envoy Gateway SecurityPolicy authorization) or a cloud firewall on the load balancer. Gateway API has no portable allow-list field, so none is written here.\n",
            a.allow_cidr.join(", ")
        ));
    }
    o.push_str("# Check the gateway sets X-Forwarded-For and X-Forwarded-Proto: https (Envoy-based gateways do); Studio refuses sign-in without the latter.\n");
}

fn proxy(a: &ExposeArgs, o: &mut String) {
    let (host, port) = (&a.host, a.port);
    o.push_str(&format!(
        r#"# ---- FluxVM config on this host (/etc/fluxvm.toml; edit it yourself) ----------------------------------------
#   listen = "127.0.0.1:{port}"     # keep loopback: only the proxy on this host can reach the daemon
#   [auth]
#   trusted_proxy = true            # cookies get Secure; X-Forwarded-For / -Proto are trusted from the proxy
# Then: fluxctl user add NAME --role admin     (prompts for the password)

# ---- Caddy (Caddyfile): automatic certificates, or your own with `tls CERT KEY` -----------------------------
{host} {{
"#
    ));
    if let (Some(c), Some(k)) = (&a.tls_cert, &a.tls_key) {
        o.push_str(&format!("    tls {c} {k}\n"));
    }
    if !a.allow_cidr.is_empty() {
        o.push_str(&format!(
            "    @denied not remote_ip {}\n    respond @denied 403\n",
            a.allow_cidr.join(" ")
        ));
    }
    o.push_str(&format!(
        r#"    header Strict-Transport-Security "max-age=31536000"
    reverse_proxy 127.0.0.1:{port} {{
        # Overwrite, never append: a client must not be able to name its own address.
        header_up X-Forwarded-For {{remote_host}}
        header_up X-Forwarded-Proto https
        flush_interval -1          # server-sent events and terminals
    }}
}}

# ---- nginx (a server block; TLS files are paths on this host, not secrets in this text) -------------------------
server {{
    listen 80;
    server_name {host};
    return 301 https://$host$request_uri;
}}
server {{
    listen 443 ssl;
    http2 on;
    server_name {host};
    ssl_certificate     {cert};
    ssl_certificate_key {key};
    ssl_protocols TLSv1.2 TLSv1.3;
    add_header Strict-Transport-Security "max-age=31536000" always;
"#,
        cert = a.tls_cert.as_deref().unwrap_or("/etc/ssl/studio/fullchain.pem"),
        key = a.tls_key.as_deref().unwrap_or("/etc/ssl/studio/privkey.pem"),
    ));
    for c in &a.allow_cidr {
        o.push_str(&format!("    allow {c};\n"));
    }
    if !a.allow_cidr.is_empty() {
        o.push_str("    deny all;\n");
    }
    o.push_str(&format!(
        r#"    location / {{
        proxy_pass http://127.0.0.1:{port};
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $remote_addr;   # overwrite, not $proxy_add_x_forwarded_for
        proxy_set_header X-Forwarded-Proto https;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $connection_upgrade; # needs: map $http_upgrade $connection_upgrade {{ default upgrade; "" close; }}
        proxy_buffering off;                             # server-sent events
        proxy_read_timeout 3600s;
    }}
}}
"#
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> ExposeArgs {
        ExposeArgs {
            host: "studio.example.org".into(),
            node_address: "10.0.0.5".into(),
            port: 7788,
            namespace: "fluxvm-system".into(),
            gateway_class: "eg".into(),
            tls_secret: "studio-tls".into(),
            tls_cert: None,
            tls_key: None,
            allow_cidr: vec!["203.0.113.0/24".into()],
            from_cidr: vec!["10.244.0.0/16".into()],
        }
    }

    #[test]
    fn gateway_has_the_four_objects_the_secret_by_name_and_the_firewall_rule() {
        let t = render(ExposeMode::Gateway, &args());
        for k in [
            "kind: Service",
            "kind: EndpointSlice",
            "kind: Gateway",
            "kind: HTTPRoute",
        ] {
            assert!(t.contains(k), "{k}");
        }
        assert!(
            t.contains("name: studio-tls") && t.contains("10.0.0.5") && t.contains("10.244.0.0/16")
        );
        assert!(t.contains("dport 7788 drop") && t.contains("trusted_proxy = true"));
        assert!(!t.contains("BEGIN") && !t.contains("password_hash"));
    }

    #[test]
    fn proxy_overwrites_forwarded_headers_and_allow_lists() {
        let t = render(ExposeMode::Proxy, &args());
        assert!(
            t.contains("reverse_proxy 127.0.0.1:7788") && t.contains("remote_ip 203.0.113.0/24")
        );
        assert!(
            t.contains("proxy_set_header X-Forwarded-For $remote_addr;") && t.contains("deny all;")
        );
        let open = render(
            ExposeMode::Proxy,
            &ExposeArgs {
                allow_cidr: vec![],
                ..args()
            },
        );
        assert!(open.contains("WARNING: no --allow-cidr"));
    }
}
