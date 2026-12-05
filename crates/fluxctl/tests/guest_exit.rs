// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The real binary exits with the status of a command run in a guest, whatever it prints. The daemon is a stand-in.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;

/// Answers every `.../exec` request with `answer`, and everything else with an empty list.
fn daemon(answer: &'static str) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let mut req = Vec::new();
            let mut buf = [0u8; 4096];
            // The head and, when it says how long, the body: closing with unread input would reset the connection.
            loop {
                let n = s.read(&mut buf).unwrap_or(0);
                req.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&req).to_ascii_lowercase();
                let Some(head) = text.find("\r\n\r\n") else {
                    if n == 0 { break } else { continue }
                };
                let len = text
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length:")?.trim().parse().ok())
                    .unwrap_or(0usize);
                if n == 0 || req.len() >= head + 4 + len {
                    break;
                }
            }
            let line = String::from_utf8_lossy(&req);
            let line = line.lines().next().unwrap_or_default();
            let body = if line.contains("/exec ") {
                answer
            } else {
                r#"{"items":[]}"#
            };
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    url
}

fn fluxctl(args: &[&str]) -> (Option<i32>, String, String) {
    let home = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_fluxctl"))
        .args(args)
        .env_clear()
        .env("HOME", home.path())
        .env("FLUXVM_STATE_DIR", home.path().join("state"))
        .output()
        .unwrap();
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

const ID: &str = "6f9c1c2e-0000-4000-8000-000000000001";
const FAILED: &str = r#"{"result":"exec","exit_code":7,"stdout":"out","stderr":"err"}"#;
const TIMED_OUT: &str =
    r#"{"result":"error","message":"command exceeded 2s timeout and was killed"}"#;

#[test]
fn fleet_exec_exits_with_the_guest_status_in_every_output() {
    for output in ["json", "table"] {
        for (answer, want) in [(FAILED, 7), (TIMED_OUT, 124)] {
            let central = daemon(answer);
            let (code, out, err) = fluxctl(&[
                "-o",
                output,
                "fleet",
                "--central",
                &central,
                "exec",
                "n",
                ID,
                "--",
                "false",
            ]);
            assert_eq!(code, Some(want), "{output}: {out}{err}");
            if output == "json" {
                let v: serde_json::Value = serde_json::from_str(&out).unwrap();
                assert!(v["result"].is_string(), "{out}");
            }
        }
    }
}

#[test]
fn agent_exec_exits_with_the_guest_status_and_reports_a_timeout() {
    for (answer, want, said) in [(FAILED, 7, "err"), (TIMED_OUT, 124, "timeout")] {
        let server = daemon(answer);
        let (code, out, err) = fluxctl(&["--server", &server, "agent", "exec", ID, "--", "false"]);
        assert_eq!(code, Some(want), "{out}{err}");
        assert!(err.contains(said), "{err}");
    }
}
