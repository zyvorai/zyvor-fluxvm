// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `branch show|delete NAME` and `agent rm PREFIX` work. Run against the real binary and a stand-in daemon.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::{Arc, Mutex};

const A: &str = "aaaa1111-0000-4000-8000-000000000001";
const B: &str = "aaaa2222-0000-4000-8000-000000000002";

type Requests = Arc<Mutex<Vec<String>>>;

/// Two branches, `clean` (id [`A`]) and `other` (id [`B`]), and two agent sessions with the same ids.
fn daemon() -> (String, Requests) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let seen = Requests::default();
    let log = seen.clone();
    std::thread::spawn(move || {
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
            let text = String::from_utf8_lossy(&req);
            let line = text.lines().next().unwrap_or_default().to_owned();
            let body = if line.starts_with("GET /v1/branches ") {
                format!(
                    r#"{{"items":[{{"id":"{A}","name":"clean"}},{{"id":"{B}","name":"other"}}]}}"#
                )
            } else if line.starts_with("GET /v1/agents/sessions ") {
                format!(r#"{{"items":[{{"id":"{A}"}},{{"id":"{B}"}}]}}"#)
            } else {
                "{}".to_owned()
            };
            log.lock().unwrap().push(line);
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (url, seen)
}

fn run(args: &[&str]) -> (bool, String, Vec<String>) {
    let home = tempfile::tempdir().unwrap();
    let (url, seen) = daemon();
    let out = Command::new(env!("CARGO_BIN_EXE_fluxctl"))
        .args(["--server", &url])
        .args(args)
        .env_clear()
        .env("HOME", home.path())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let requests = seen.lock().unwrap().clone();
    (out.status.success(), text, requests)
}

#[test]
fn branches_are_addressed_by_name() {
    for (args, expected) in [
        (
            &["branch", "show", "clean"][..],
            format!("GET /v1/branches/{A} "),
        ),
        (
            &["branch", "delete", "other"][..],
            format!("DELETE /v1/branches/{B} "),
        ),
        (
            &["branch", "start", "clean"][..],
            format!("POST /v1/branches/{A}/start "),
        ),
        (
            &["branch", "diff", "clean", "other"][..],
            format!("GET /v1/branches/{A}/diff/{B} "),
        ),
    ] {
        let (ok, text, requests) = run(args);
        assert!(ok, "{args:?}: {text}");
        assert!(
            requests.iter().any(|r| r.starts_with(&expected)),
            "{args:?}: {requests:?}"
        );
    }
}

#[test]
fn agent_sessions_are_removed_by_a_unique_id_prefix() {
    let (ok, text, requests) = run(&["agent", "rm", "aaaa2"]);
    assert!(ok, "{text}");
    assert!(
        requests
            .iter()
            .any(|r| r.starts_with(&format!("DELETE /v1/agents/sessions/{B} "))),
        "{requests:?}"
    );
}

#[test]
fn nothing_is_deleted_for_an_unknown_or_ambiguous_argument() {
    for args in [
        ["branch", "delete", "nope"],
        ["branch", "delete", "aaaa"],
        ["agent", "rm", "aaaa"],
        ["agent", "rm", "my-agent"],
    ] {
        let (ok, text, requests) = run(&args);
        assert!(!ok, "{args:?}: {text}");
        assert!(
            !requests.iter().any(|r| r.starts_with("DELETE ")),
            "{args:?}: {requests:?}"
        );
        assert!(text.contains(args[2]), "{args:?}: {text}");
    }
}

#[test]
fn a_local_branch_is_shown_and_deleted_by_name() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    let dir = state.join("branches").join(A);
    std::fs::create_dir_all(&dir).unwrap();
    let vm = "cccccccc-0000-4000-8000-000000000003";
    let file = serde_json::json!({
        "branch": {"id": A, "name": "clean", "source_vm": vm, "source_name": "web", "parent_branch": null,
                   "created_at": "2026-01-01T00:00:00Z", "vcpus": 1, "memory_mib": 512, "state_bytes": 1},
        "record": {
            "id": vm, "name": "web", "backend": "qemu", "status": "stopped", "pid": null,
            "created_at": "2026-01-01T00:00:00Z", "expires_at": null, "workspace": state.join("ws"),
            "disk": state.join("ws/disk"), "seed_disk": null, "tap_name": null, "control_socket": null,
            "log_path": state.join("ws/console.log"), "error": null,
            "request": {"name": "web", "backend": "qemu", "image": "/img.qcow2", "network": {"mode": "none"}}
        }
    });
    std::fs::write(dir.join("branch.json"), file.to_string()).unwrap();
    let config = root.path().join("fluxvm.toml");
    std::fs::write(
        &config,
        format!(
            "state_dir = {state:?}\nrun_dir = {:?}\n",
            root.path().join("run")
        ),
    )
    .unwrap();
    for args in [["branch", "show", "clean"], ["branch", "delete", "clean"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_fluxctl"))
            .arg("--config")
            .arg(&config)
            .args(args)
            .env_clear()
            .env("HOME", root.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert!(!dir.exists());
}
