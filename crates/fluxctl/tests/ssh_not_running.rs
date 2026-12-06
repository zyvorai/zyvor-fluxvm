// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `ssh` refuses a VM that cannot answer, and `wait --for ip` waits for the address. Run against the real binary, a
//! stand-in daemon and a stand-in `ssh` that records that it ran.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

const ID: &str = "aaaaaaaa-0000-4000-8000-000000000001";

/// A daemon that answers `GET /v1/vms/{ID}` with each of `answers` in turn, repeating the last.
fn daemon(answers: Vec<String>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        let mut next = 0;
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let mut req = Vec::new();
            let mut buf = [0u8; 4096];
            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                match s.read(&mut buf) {
                    Ok(n) if n > 0 => req.extend_from_slice(&buf[..n]),
                    _ => break,
                }
            }
            let body = &answers[next.min(answers.len() - 1)];
            next += 1;
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    url
}

fn vm(status: &str, ip: Option<&str>) -> String {
    serde_json::json!({"id": ID, "name": "web", "status": status, "backend": "qemu", "guest_ip": ip, "request": {}})
        .to_string()
}

/// Runs fluxctl; returns whether it succeeded, its output, and whether `ssh` was started.
fn run(answers: Vec<String>, args: &[&str]) -> (bool, String, bool) {
    let home = tempfile::tempdir().unwrap();
    let marker = home.path().join("ssh-ran");
    let ssh = home.path().join("ssh");
    std::fs::write(&ssh, format!("#!/bin/sh\n: > '{}'\n", marker.display())).unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let url = daemon(answers);
    let out = Command::new(env!("CARGO_BIN_EXE_fluxctl"))
        .args(["--server", &url])
        .args(args)
        .env_clear()
        .env("HOME", home.path())
        .env("PATH", format!("{}:/usr/bin:/bin", home.path().display()))
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text, marker.exists())
}

#[test]
fn ssh_refuses_a_vm_that_cannot_answer() {
    for (status, hint) in [
        ("paused", "fluxctl resume"),
        ("stopped", "fluxctl start"),
        ("failed", "fluxctl start"),
    ] {
        let (ok, text, ran) = run(vec![vm(status, Some("192.0.2.7"))], &["ssh", ID]);
        assert!(!ok && !ran, "{status}: {text}");
        assert!(
            text.contains(status) && text.contains(hint),
            "{status}: {text}"
        );
    }
    let (ok, text, ran) = run(vec![vm("running", Some("192.0.2.7"))], &["ssh", ID]);
    assert!(ok && ran, "{text}");
}

#[test]
fn wait_for_ip_waits_for_the_address() {
    let answers = vec![
        vm("running", None),
        vm("running", None),
        vm("running", Some("192.0.2.7")),
    ];
    let (ok, text, _) = run(answers, &["wait", ID, "--for", "ip", "--timeout", "30"]);
    assert!(ok && text.contains(r#""reached":"ip""#), "{text}");
    let (ok, text, _) = run(
        vec![vm("running", None)],
        &["wait", ID, "--for", "ip", "--timeout", "1"],
    );
    assert!(!ok && text.contains("waiting for ip"), "{text}");
}
