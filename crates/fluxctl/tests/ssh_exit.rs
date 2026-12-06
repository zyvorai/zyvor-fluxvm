// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl ssh` exits with the status of the `ssh` it runs, which is the remote command's. The daemon and `ssh` are
//! stand-ins.

#![cfg(unix)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

const ID: &str = "6f9c1c2e-0000-4000-8000-000000000001";

/// Answers every request with one VM that has an address.
fn daemon() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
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
            let body = format!(
                r#"{{"id":"{ID}","name":"web","backend":"qemu","guest_ip":"192.0.2.1","request":{{}}}}"#
            );
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    url
}

#[test]
fn ssh_exits_with_the_remote_command_status() {
    let home = tempfile::tempdir().unwrap();
    let bin = home.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    // Stands in for OpenSSH: exits with its last argument, the "remote command".
    let ssh = bin.join("ssh");
    std::fs::write(&ssh, "#!/bin/sh\nfor last; do :; done\nexit \"$last\"\n").unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let url = daemon();
    // 255 is what ssh itself exits with when it cannot connect.
    for status in [0, 1, 7, 255] {
        let out = Command::new(env!("CARGO_BIN_EXE_fluxctl"))
            .args(["--server", &url, "ssh", ID, "--", &status.to_string()])
            .env_clear()
            .env("HOME", home.path())
            .env("PATH", &bin)
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(status), "{err}");
        assert!(!err.contains("ssh exited"), "{err}");
    }
}
