// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The credential broker must never hand a secret to a destination it was not
//! granted for. Each test drives the real proxy with raw request bytes (a
//! URL-parsing client would normalize the tricks away) towards a local upstream
//! that records exactly what it received.

use chrono::Utc;
use fluxvm_core::config::{CredentialInject, SandboxConfig};
use fluxvm_core::grants::{self, GrantRequest, Secret};
use fluxvm_network::egress_proxy;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SECRET: &str = "Bearer s3cr3t-do-not-leak";
/// Every test connects from 127.0.0.1, so one sandbox owns that address; the
/// tests keep apart by granting different hosts.
const SANDBOX: &str = "credential-broker-test";

type Seen = Arc<Mutex<Vec<String>>>;

/// An upstream that records each request head and answers with `response`.
async fn upstream(response: String) -> (u16, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen: Seen = Arc::default();
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let (log, response) = (log.clone(), response.clone());
            tokio::spawn(async move {
                let head = read_head(&mut s).await;
                log.lock().unwrap().push(head);
                let _ = s.write_all(response.as_bytes()).await;
            });
        }
    });
    (port, seen)
}

fn ok() -> String {
    "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok".into()
}

async fn read_head(s: &mut TcpStream) -> String {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        match s.read(&mut b).await {
            Ok(1) => buf.push(b[0]),
            _ => break,
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn config() -> SandboxConfig {
    SandboxConfig {
        egress_tls_allow_private: true,
        ..SandboxConfig::default()
    }
}

async fn explicit_proxy(cfg: SandboxConfig) -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(egress_proxy::serve_on(l, cfg));
    addr
}

/// The transparent listener, as if every connection had been headed for `port`.
async fn transparent_proxy(cfg: SandboxConfig, port: u16) -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let dst = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port);
    tokio::spawn(egress_proxy::serve_transparent_on(l, cfg, dst));
    addr
}

/// Send raw bytes; return everything the proxy answered.
async fn send(proxy: SocketAddr, raw: &str) -> String {
    let mut s = TcpStream::connect(proxy).await.unwrap();
    s.write_all(raw.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(20), s.read_to_end(&mut out)).await;
    String::from_utf8_lossy(&out).into_owned()
}

fn request(method: &str, target: &str, host: &str) -> String {
    format!("{method} {target} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n")
}

fn grant(host: &str) {
    grant_with(host, true);
}

fn grant_with(host: &str, allow_plain_http: bool) {
    // Without plain HTTP, also limited to a path no other test asks for.
    let paths: &[&str] = if allow_plain_http {
        &[]
    } else {
        &["/tls-only"]
    };
    let req: GrantRequest = serde_json::from_value(serde_json::json!({
        "secret_ref": "test",
        "hosts": [host],
        "allow_plain_http": allow_plain_http,
        "paths": paths,
    }))
    .unwrap();
    let peer: IpAddr = Ipv4Addr::LOCALHOST.into();
    grants::global()
        .add(SANDBOX, &req, Secret::new(SECRET), Some(peer), Utc::now())
        .unwrap();
}

fn leaked(seen: &Seen) -> bool {
    seen.lock().unwrap().iter().any(|h| h.contains("s3cr3t"))
}

#[tokio::test]
async fn the_granted_host_receives_the_secret_and_the_guest_does_not() {
    let (port, seen) = upstream(ok()).await;
    grant("localhost");
    let proxy = explicit_proxy(config()).await;
    let raw = format!(
        "GET http://localhost:{port}/x HTTP/1.1\r\nHost: localhost:{port}\r\n\
         Authorization: Bearer from-guest\r\nConnection: close\r\n\r\n"
    );
    let answer = send(proxy, &raw).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(!answer.contains("s3cr3t"), "{answer}");
    assert!(leaked(&seen), "the grant should apply: {seen:?}");
    assert!(!seen.lock().unwrap()[0].contains("from-guest"));
}

#[tokio::test]
async fn a_host_header_that_parses_as_another_host_sends_nothing() {
    let (port, seen) = upstream(ok()).await;
    grant("granted.test");
    let proxy = transparent_proxy(config(), port).await;
    // Each of these ends in the granted suffix but is, to a URL parser,
    // a request for 127.0.0.1.
    for host in [
        "127.0.0.1?.granted.test",
        "127.0.0.1#.granted.test",
        "localhost?.granted.test",
        "localhost#@.granted.test",
        "127.0.0.1%2f.granted.test",
    ] {
        let answer = send(proxy, &request("GET", "/x", host)).await;
        assert!(!leaked(&seen), "Host {host:?} leaked the secret: {answer}");
        assert!(answer.starts_with("HTTP/1.1 403"), "{host:?}: {answer}");
    }
    assert!(seen.lock().unwrap().is_empty(), "{seen:?}");
}

#[tokio::test]
async fn the_allow_list_cannot_be_escaped_the_same_way() {
    let (port, seen) = upstream(ok()).await;
    let cfg = SandboxConfig {
        egress_allow_domains: vec!["listed.test".into()],
        credential_vault: vec![CredentialInject {
            host: "listed.test".into(),
            authorization: SECRET.into(),
        }],
        ..config()
    };
    let proxy = transparent_proxy(cfg, port).await;
    let answer = send(proxy, &request("GET", "/x", "127.0.0.1?.listed.test")).await;
    assert!(answer.starts_with("HTTP/1.1 403"), "{answer}");
    assert!(seen.lock().unwrap().is_empty(), "{seen:?}");
}

#[tokio::test]
async fn request_line_and_host_header_must_name_the_same_host() {
    let (port, seen) = upstream(ok()).await;
    grant("mismatch.test");
    let proxy = explicit_proxy(config()).await;
    for raw in [
        request(
            "GET",
            &format!("http://127.0.0.1:{port}/x"),
            "mismatch.test",
        ),
        request(
            "GET",
            &format!("http://mismatch.test@127.0.0.1:{port}/x"),
            "mismatch.test",
        ),
        format!(
            "GET http://127.0.0.1:{port}/x HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
             Host: mismatch.test\r\nConnection: close\r\n\r\n"
        ),
        // The legitimate-looking forwarding headers carry no weight.
        format!(
            "GET http://127.0.0.1:{port}/y HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\
             X-Forwarded-Host: mismatch.test\r\nConnection: close\r\n\r\n"
        ),
    ] {
        let answer = send(proxy, &raw).await;
        assert!(!leaked(&seen), "{raw:?} leaked: {answer}");
    }
}

#[tokio::test]
async fn a_redirect_is_returned_to_the_guest_and_the_secret_does_not_follow_it() {
    let (evil_port, evil) = upstream(ok()).await;
    let redirect = format!(
        "HTTP/1.1 302 Found\r\nlocation: http://127.0.0.1:{evil_port}/steal\r\n\
         content-length: 0\r\nconnection: close\r\n\r\n"
    );
    let (port, seen) = upstream(redirect).await;
    grant("localhost");
    let proxy = explicit_proxy(config()).await;
    let answer = send(
        proxy,
        &request(
            "GET",
            &format!("http://localhost:{port}/x"),
            &format!("localhost:{port}"),
        ),
    )
    .await;
    assert!(answer.starts_with("HTTP/1.1 302"), "{answer}");
    assert!(leaked(&seen));
    assert!(evil.lock().unwrap().is_empty(), "the proxy followed it");
    // The guest following it is a new request, judged on its own host.
    let answer = send(
        proxy,
        &request(
            "GET",
            &format!("http://127.0.0.1:{evil_port}/steal"),
            &format!("127.0.0.1:{evil_port}"),
        ),
    )
    .await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(!leaked(&evil), "{evil:?}");
}

#[tokio::test]
async fn trace_never_carries_the_secret() {
    let (port, seen) = upstream(ok()).await;
    grant("localhost");
    let proxy = explicit_proxy(config()).await;
    send(
        proxy,
        &request(
            "TRACE",
            &format!("http://localhost:{port}/x"),
            &format!("localhost:{port}"),
        ),
    )
    .await;
    assert!(!leaked(&seen), "{seen:?}");
}

#[tokio::test]
async fn a_grant_is_not_sent_over_plain_http_unless_it_says_so() {
    let (port, seen) = upstream(ok()).await;
    // Limited to a path no other test requests: they share the address and the store.
    grant_with("127.0.0.1", false);
    let proxy = explicit_proxy(config()).await;
    let answer = send(
        proxy,
        &request(
            "GET",
            &format!("http://127.0.0.1:{port}/tls-only"),
            &format!("127.0.0.1:{port}"),
        ),
    )
    .await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(!leaked(&seen), "{seen:?}");
}
