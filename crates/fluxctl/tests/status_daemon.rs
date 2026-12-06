// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl status` says the daemon is OK only when one answers. The daemon is a stand-in.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;

fn daemon(status: &'static str) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let _ = write!(
                s,
                "HTTP/1.1 {status}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            );
        }
    });
    addr
}

/// The `FluxVM:` row of `fluxctl status` for a daemon expected on `listen`.
fn row(listen: &str) -> String {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("fluxvm.toml");
    std::fs::write(
        &config,
        format!(
            "state_dir = {:?}\nrun_dir = {:?}\n",
            home.path().join("state"),
            home.path().join("run")
        ),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_fluxctl"))
        .args([
            "--config",
            config.to_str().unwrap(),
            "--listen",
            listen,
            "status",
        ])
        .env_clear()
        .env("HOME", home.path())
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    text.lines()
        .find(|l| l.contains("FluxVM:"))
        .unwrap_or_else(|| panic!("no FluxVM row in {text}"))
        .to_owned()
}

#[test]
fn ok_only_when_a_daemon_answers() {
    // Port 9 (discard) refuses the connection.
    let down = row("127.0.0.1:9");
    assert!(!down.contains("OK"), "{down}");
    assert!(down.contains("daemon not running"), "{down}");

    let addr = daemon("200 OK");
    let up = row(&addr);
    assert!(up.contains("OK") && up.contains(&addr), "{up}");

    let broken = row(&daemon("500 Internal Server Error"));
    assert!(!broken.contains("OK ("), "{broken}");
    assert!(
        broken.contains("unhealthy") && broken.contains("500"),
        "{broken}"
    );
}
