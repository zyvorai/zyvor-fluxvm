// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Egress allow-list (`allow_hosts`) for native Linux containers. Linux image microVMs use the same proxy and rules
//! through [`crate::microvm_egress`].
//!
//! The container's network namespace has only loopback: no interface, no route, no resolver. The daemon listens on
//! `127.0.0.1:3128` **inside** that namespace and connects out from the host's, so this proxy is the only way out and
//! a program that ignores `HTTP_PROXY` reaches nothing. It speaks `CONNECT` and absolute-form `http://`, to listed host
//! names on ports 80 and 443 (the rules of a vz sandbox's `allow_hosts`). The host resolves names, only listed ones, and
//! connects to the address it checked: never loopback, private, link-local or metadata addresses, IPv4 or IPv6.
//! What it does not look at: the bytes inside a `CONNECT` tunnel. See `docs/egress-enforcement.md`.

use anyhow::{Result, bail};
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    task::{JoinHandle, JoinSet},
};
use uuid::Uuid;

use fluxvm_ctr::spec::{ContainerSpec, EGRESS_PROXY_PORT, Net};

pub const MAX_ALLOW_HOSTS: usize = 256;
const MAX_HEAD: usize = 16 * 1024;
pub(crate) const MAX_CONNECTIONS: usize = 256;
const HEAD_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const ATTACH_TIMEOUT: Duration = Duration::from_secs(10);
/// How often the proxy looks for a new namespace (a restart policy makes one).
const WATCH: Duration = Duration::from_millis(200);

/// Lower-cased `example.com` / `*.example.com` entries, or why one is not acceptable.
pub fn parse_allow_hosts(hosts: &[String]) -> Result<Vec<String>> {
    if hosts.len() > MAX_ALLOW_HOSTS {
        bail!("at most {MAX_ALLOW_HOSTS} allow_hosts entries");
    }
    hosts
        .iter()
        .map(|h| {
            let h = h.trim_end_matches('.').to_ascii_lowercase();
            if !valid_name(h.strip_prefix("*.").unwrap_or(&h)) {
                bail!("allow_hosts entry {h:?} is not a host name or *.suffix");
            }
            Ok(h)
        })
        .collect()
}

fn valid_name(h: &str) -> bool {
    !h.is_empty()
        && !h.starts_with('.')
        && h.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
}

/// `*.x` is any name under `x` (not `x` itself); anything else matches exactly.
fn host_allowed(host: &str, rules: &[String]) -> bool {
    rules.iter().any(|r| match r.strip_prefix('*') {
        Some(suffix) => host.len() > suffix.len() && host.ends_with(suffix),
        None => host == r,
    })
}

/// Point the workload's HTTP clients at the proxy, replacing whatever the image or the request set.
pub fn set_proxy_env(env: &mut Vec<String>) {
    const NAMES: [&str; 4] = ["http_proxy", "https_proxy", "no_proxy", "all_proxy"];
    env.retain(|e| {
        let key = e.split('=').next().unwrap_or("").to_ascii_lowercase();
        !NAMES.contains(&key.as_str())
    });
    let url = format!("http://127.0.0.1:{EGRESS_PROXY_PORT}");
    for (name, value) in [
        ("http_proxy", url.as_str()),
        ("https_proxy", url.as_str()),
        ("no_proxy", "localhost,127.0.0.1,::1"),
    ] {
        env.push(format!("{name}={value}"));
        env.push(format!("{}={value}", name.to_ascii_uppercase()));
    }
}

/// An address on the public internet. Stricter than "not private": the host's own services, its LAN and cloud metadata
/// must stay out of reach even when a listed name resolves there.
fn is_public(ip: IpAddr) -> bool {
    let ip = ip.to_canonical();
    if !fluxvm_network::tls_intercept::is_public_ip(ip) {
        return false;
    }
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            // IETF assignments (Oracle's metadata is 192.0.0.192), benchmarking, Azure's host endpoint.
            !(o[..3] == [192, 0, 0]
                || (o[0] == 198 && (o[1] & 0xfe) == 18)
                || v4 == Ipv4Addr::new(168, 63, 129, 16))
        }
        // Global unicast only, without the forms that carry an IPv4 address inside (6to4, Teredo).
        IpAddr::V6(v6) => {
            let s = v6.segments();
            (s[0] & 0xe000) == 0x2000 && s[0] != 0x2002 && !(s[0] == 0x2001 && s[1] == 0)
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Request {
    host: String,
    port: u16,
    /// `None` for `CONNECT`; otherwise the head to send upstream and the length of the body that follows it.
    forward: Option<(String, u64)>,
}

/// `host[:port]` or `[v6][:port]`.
fn split_authority(a: &str, default_port: Option<u16>) -> Option<(String, u16)> {
    let (host, port) = if let Some(rest) = a.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        host.parse::<std::net::Ipv6Addr>().ok()?;
        match after {
            "" => (host, None),
            _ => (host, Some(after.strip_prefix(':')?)),
        }
    } else {
        let (host, port) = match a.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (a, None),
        };
        if !valid_name(host.trim_end_matches('.')) {
            return None;
        }
        (host, port)
    };
    let port = match port {
        Some(p) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => p.parse().ok()?,
        Some(_) => return None,
        None => default_port?,
    };
    Some((host.trim_end_matches('.').to_ascii_lowercase(), port))
}

/// Read one request head, refusing anything two parsers could read differently.
fn parse_head(head: &str) -> Result<Request, &'static str> {
    let body = head.strip_suffix("\r\n\r\n").ok_or("incomplete request")?;
    let mut lines = body.split("\r\n");
    if body.split("\r\n").any(|l| l.contains(['\r', '\n', '\0'])) {
        return Err("bare CR, LF or NUL");
    }
    let mut first = lines.next().unwrap_or("").split(' ');
    let (method, target, version) = match (first.next(), first.next(), first.next(), first.next()) {
        (Some(m), Some(t), Some(v), None) if !m.is_empty() => (m, t, v),
        _ => return Err("malformed request line"),
    };
    if !matches!(version, "HTTP/1.0" | "HTTP/1.1")
        || !method.bytes().all(|b| b.is_ascii_uppercase())
    {
        return Err("unsupported request line");
    }
    let mut headers = Vec::new();
    let mut length: Option<u64> = None;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or("malformed header")?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.!#$%&'*+^`|~".contains(&b))
        {
            return Err("malformed header name");
        }
        let lower = name.to_ascii_lowercase();
        match lower.as_str() {
            "transfer-encoding" => return Err("chunked request bodies are not supported"),
            "content-length" => {
                let v = value.trim();
                if length.is_some() || v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
                    return Err("bad Content-Length");
                }
                length = Some(v.parse().map_err(|_| "bad Content-Length")?);
            }
            // Set below from the URL, or about the client's hop only.
            "host"
            | "connection"
            | "proxy-connection"
            | "proxy-authorization"
            | "keep-alive"
            | "upgrade"
            | "te" => continue,
            _ => {}
        }
        headers.push(line);
    }
    if method == "CONNECT" {
        let (host, port) = split_authority(target, None).ok_or("CONNECT needs host:port")?;
        return Ok(Request {
            host,
            port,
            forward: None,
        });
    }
    let rest = target
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("http://"))
        .map(|_| &target[7..])
        .ok_or("this proxy takes CONNECT or an absolute http:// URL")?;
    let cut = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, path) = rest.split_at(cut);
    let (host, port) = split_authority(authority, Some(80)).ok_or("unsupported URL authority")?;
    let slash = if path.starts_with('/') { "" } else { "/" };
    let mut out = format!("{method} {slash}{path} HTTP/1.1\r\nHost: {authority}\r\n");
    for h in headers {
        out.push_str(h);
        out.push_str("\r\n");
    }
    out.push_str("Connection: close\r\n\r\n");
    Ok(Request {
        host,
        port,
        forward: Some((out, length.unwrap_or(0))),
    })
}

async fn reply<S: AsyncWrite + Unpin>(client: &mut S, status: &str, why: &str) {
    let _ = client
        .write_all(
            format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{why}\n",
                why.len() + 1
            )
            .as_bytes(),
        )
        .await;
    let _ = client.shutdown().await;
}

/// Connect to a listed host, or the status and reason to answer with.
async fn dial(
    host: &str,
    port: u16,
    rules: &[String],
) -> Result<TcpStream, (&'static str, String)> {
    if !matches!(port, 80 | 443) || !host_allowed(host, rules) {
        return Err((
            "403 Forbidden",
            format!("{host}:{port} is not on this sandbox's allow-list"),
        ));
    }
    let addrs: Vec<SocketAddr> =
        tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::lookup_host((host, port)))
            .await
            .ok()
            .and_then(|r| r.ok())
            .map(|a| a.collect())
            .ok_or(("502 Bad Gateway", format!("{host} did not resolve")))?;
    let public: Vec<SocketAddr> = addrs.into_iter().filter(|a| is_public(a.ip())).collect();
    if public.is_empty() {
        return Err(("403 Forbidden", format!("{host} has no public address")));
    }
    for addr in public {
        if let Ok(Ok(s)) = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await {
            return Ok(s);
        }
    }
    Err(("502 Bad Gateway", format!("{host} is not reachable")))
}

/// Serve one client connection: one request, or one tunnel.
pub(crate) async fn serve<S>(mut client: S, rules: Arc<Vec<String>>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut buf = Vec::new();
    let read = tokio::time::timeout(HEAD_TIMEOUT, async {
        let mut chunk = [0u8; 4096];
        loop {
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                return Some(i + 4);
            }
            if buf.len() > MAX_HEAD {
                return None;
            }
            match client.read(&mut chunk).await {
                Ok(0) | Err(_) => return None,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
    })
    .await;
    // Nothing to answer for a connection that sent no request (the launcher's readiness probe).
    let Ok(Some(end)) = read else { return };
    let extra = buf.split_off(end);
    let request = match std::str::from_utf8(&buf)
        .map_err(|_| "request is not UTF-8")
        .and_then(parse_head)
    {
        Ok(r) => r,
        Err(why) => return reply(&mut client, "400 Bad Request", why).await,
    };
    let mut upstream = match dial(&request.host, request.port, &rules).await {
        Ok(s) => s,
        Err((status, why)) => {
            tracing::info!(host = %request.host, port = request.port, %why, "container egress refused");
            return reply(&mut client, status, &why).await;
        }
    };
    match request.forward {
        None => {
            if client
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await
                .is_err()
                || upstream.write_all(&extra).await.is_err()
            {
                return;
            }
            let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
        }
        Some((head, length)) => {
            // Only the declared body follows: a second request on this connection was never judged.
            let first = extra
                .len()
                .min(usize::try_from(length).unwrap_or(usize::MAX));
            if upstream.write_all(head.as_bytes()).await.is_err()
                || upstream.write_all(&extra[..first]).await.is_err()
            {
                return;
            }
            let (mut from_client, mut to_client) = tokio::io::split(client);
            let (mut from_up, mut to_up) = upstream.split();
            let body = async {
                let mut rest = (&mut from_client).take(length - first as u64);
                let _ = tokio::io::copy(&mut rest, &mut to_up).await;
                std::future::pending::<()>().await;
            };
            tokio::select! {
                _ = tokio::io::copy(&mut from_up, &mut to_client) => {}
                _ = body => {}
            }
            let _ = to_client.shutdown().await;
        }
    }
}

async fn accept(listener: TcpListener, rules: Arc<Vec<String>>) {
    let limit = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    // Aborting this task drops the set, which ends every connection with it.
    let mut flows = JoinSet::new();
    loop {
        tokio::select! {
            r = listener.accept() => match r {
                Ok((stream, _)) => {
                    let Ok(permit) = limit.clone().try_acquire_owned() else { continue };
                    let rules = rules.clone();
                    flows.spawn(async move {
                        serve(stream, rules).await;
                        drop(permit);
                    });
                }
                Err(_) => tokio::time::sleep(WATCH).await,
            },
            Some(_) = flows.join_next(), if !flows.is_empty() => {}
        }
    }
}

struct Task(JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The identity of the running container's network namespace and a listener inside it.
#[cfg(target_os = "linux")]
async fn listen_in_container(
    dialer: &crate::container_ports::NetnsDialer,
    bound: Option<(u64, u64)>,
) -> std::io::Result<Option<((u64, u64), TcpListener)>> {
    use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
    let ns = dialer.target_ns()?;
    let meta = ns.metadata()?;
    // The listener keeps its namespace alive, so a new one cannot reuse this inode while we are bound.
    let id = (meta.dev(), meta.ino());
    if bound == Some(id) {
        return Ok(None);
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    // A thread of its own that never returns to the host's namespace.
    std::thread::Builder::new()
        .name("fluxvm-egress".into())
        .spawn(move || {
            let made = if unsafe { libc::setns(ns.as_raw_fd(), libc::CLONE_NEWNET) } != 0 {
                Err(std::io::Error::last_os_error())
            } else {
                std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, EGRESS_PROXY_PORT))
            };
            let _ = tx.send(made);
        })?;
    let listener = rx
        .await
        .map_err(|_| std::io::Error::other("the namespace thread died"))??;
    listener.set_nonblocking(true)?;
    Ok(Some((id, TcpListener::from_std(listener)?)))
}

#[cfg(not(target_os = "linux"))]
async fn listen_in_container(
    _dialer: &crate::container_ports::NetnsDialer,
    _bound: Option<(u64, u64)>,
) -> std::io::Result<Option<((u64, u64), TcpListener)>> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "native containers need Linux",
    ))
}

/// Every container's running proxy. Dropping an entry closes its listener and connections.
#[derive(Default)]
pub struct ContainerEgress {
    active: Mutex<HashMap<Uuid, Task>>,
    /// One attach at a time: a start and the reaper's tick must not both bind in the same namespace.
    attaching: tokio::sync::Mutex<()>,
}

impl ContainerEgress {
    /// Make sure the running container `id` has its proxy; nothing to do for a spec without an allow-list. Returns once
    /// the proxy listens, and fails if it cannot, so the caller never reports a policy that is not in place.
    pub async fn ensure(&self, id: Uuid, spec: &ContainerSpec) -> Result<()> {
        if spec.net != Net::Allowlist {
            return Ok(());
        }
        let _one = self.attaching.lock().await;
        if self.open().contains(&id) {
            return Ok(());
        }
        let rules = Arc::new(spec.allow_hosts.clone());
        let dialer = crate::container_ports::NetnsDialer {
            state_dir: spec.state_dir.clone(),
            name: spec.name.clone(),
        };
        let began = std::time::Instant::now();
        let state_dir = spec.state_dir.clone();
        let (mut bound, listener) = loop {
            // `lo` comes up a moment after the pid is recorded.
            match listen_in_container(&dialer, None).await {
                Ok(Some(l)) => break l,
                other => {
                    let exited = crate::container_sandbox::state_of(&spec.state_dir)
                        .exit_code
                        .is_some();
                    let taken =
                        matches!(&other, Err(e) if e.kind() == std::io::ErrorKind::AddrInUse);
                    if exited || taken || began.elapsed() > ATTACH_TIMEOUT {
                        bail!(
                            "the egress proxy could not be started in the container's network namespace: {}",
                            other
                                .err()
                                .map_or_else(|| "no namespace".to_string(), |e| e.to_string())
                        );
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let task = tokio::spawn(async move {
            let mut proxy = JoinSet::new();
            proxy.spawn(accept(listener, rules.clone()));
            // Ends with the container's workspace, so a container deleted by another process leaves nothing behind.
            while state_dir.exists() {
                tokio::time::sleep(WATCH).await;
                // A restart policy gives the container a new namespace: follow it.
                if let Ok(Some((ns, listener))) = listen_in_container(&dialer, Some(bound)).await {
                    bound = ns;
                    proxy.shutdown().await;
                    proxy.spawn(accept(listener, rules.clone()));
                }
            }
        });
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, Task(task));
        Ok(())
    }

    pub fn release(&self, id: Uuid) {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
    }

    /// The containers with a proxy now.
    pub fn open(&self) -> Vec<Uuid> {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(_, t)| !t.0.is_finished())
            .map(|(id, _)| *id)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Vec<String> {
        parse_allow_hosts(&["Example.com".into(), "*.pypi.org".into()]).unwrap()
    }

    #[test]
    fn host_rules() {
        let r = rules();
        for ok in ["example.com", "files.pypi.org", "a.b.pypi.org"] {
            assert!(host_allowed(ok, &r), "{ok}");
        }
        for no in [
            "pypi.org",
            ".pypi.org.evil",
            "evilpypi.org",
            "a.example.com",
            "example.com.evil",
        ] {
            assert!(!host_allowed(no, &r), "{no}");
        }
        for bad in ["", "a b", "http://x", "*.", "a:1", ".x", "*"] {
            assert!(parse_allow_hosts(&[bad.into()]).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn only_public_addresses() {
        for ok in ["93.184.215.14", "2606:4700::1111"] {
            assert!(is_public(ok.parse().unwrap()), "{ok}");
        }
        for no in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.100.100.200",
            "0.0.0.0",
            "224.0.0.1",
            "192.0.0.192",
            "168.63.129.16",
            "198.18.0.1",
            "::1",
            "::",
            "fe80::1",
            "fd00:ec2::254",
            "fec0::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::127.0.0.1",
            "64:ff9b::a00:1",
            "2002:7f00:1::1",
            "2001:0:1::1",
        ] {
            assert!(!is_public(no.parse().unwrap()), "{no}");
        }
    }

    fn head(s: &str) -> Result<Request, &'static str> {
        parse_head(s)
    }

    #[test]
    fn requests() {
        let r = head("CONNECT Example.com.:443 HTTP/1.1\r\nHost: other\r\n\r\n").unwrap();
        assert_eq!(
            (r.host.as_str(), r.port, r.forward),
            ("example.com", 443, None)
        );
        let r = head("GET http://example.com?q=1 HTTP/1.1\r\nHost: evil.test\r\nX-A: b\r\n\r\n")
            .unwrap();
        assert_eq!((r.host.as_str(), r.port), ("example.com", 80));
        assert_eq!(
            r.forward.unwrap().0,
            "GET /?q=1 HTTP/1.1\r\nHost: example.com\r\nX-A: b\r\nConnection: close\r\n\r\n"
        );
        let r = head("CONNECT [::1]:443 HTTP/1.1\r\n\r\n").unwrap();
        assert_eq!(r.host, "::1");
        for bad in [
            "GET /path HTTP/1.1\r\n\r\n",
            "GET https://example.com/ HTTP/1.1\r\n\r\n",
            "GET http://example.com@evil.test/ HTTP/1.1\r\n\r\n",
            "CONNECT example.com HTTP/1.1\r\n\r\n",
            "CONNECT example.com:+443 HTTP/1.1\r\n\r\n",
            "POST http://example.com/ HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n",
            "POST http://example.com/ HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n",
            "GET http://example.com/ HTTP/1.1\r\nX : y\r\n\r\n",
            "GET http://example.com/ HTTP/1.1\r\nX: y\n\r\n\r\n",
            "GET http://example.com/ HTTP/1.1\r\n folded\r\n\r\n",
        ] {
            assert!(head(bad).is_err(), "{bad:?}");
        }
    }

    async fn answer(request: &str) -> String {
        let (mut ours, theirs) = tokio::io::duplex(4096);
        let task = tokio::spawn(serve(theirs, Arc::new(rules())));
        ours.write_all(request.as_bytes()).await.unwrap();
        let mut out = String::new();
        ours.read_to_string(&mut out).await.unwrap();
        task.await.unwrap();
        out
    }

    #[tokio::test]
    async fn refusals_reach_the_client() {
        for r in [
            "CONNECT evil.test:443 HTTP/1.1\r\n\r\n",
            "CONNECT example.com:22 HTTP/1.1\r\n\r\n",
            "GET http://127.0.0.1/ HTTP/1.1\r\n\r\n",
        ] {
            assert!(answer(r).await.starts_with("HTTP/1.1 403"), "{r}");
        }
        assert!(answer("nonsense\r\n\r\n").await.starts_with("HTTP/1.1 400"));
    }
}
