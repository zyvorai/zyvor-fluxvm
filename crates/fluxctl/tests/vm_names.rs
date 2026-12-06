// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! A VM name or id prefix is looked up where the command will act: on the daemon of `--server` / `--context`, else in
//! the state directory in use. Run against the real binary, with a stand-in daemon that records what it is asked.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

const LOCAL: &str = "aaaaaaaa-0000-4000-8000-000000000001";
const LOCAL_TOO: &str = "cccccccc-0000-4000-8000-000000000003";
const REMOTE: &str = "bbbbbbbb-0000-4000-8000-000000000002";

type Requests = Arc<Mutex<Vec<String>>>;

/// A daemon with one VM, `web` (id [`REMOTE`]). Returns its URL and the request lines it receives.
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
            let body = if line.starts_with("GET /v1/vms ") {
                format!(r#"{{"items":[{{"id":"{REMOTE}","name":"web"}}]}}"#)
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

/// A state directory holding VMs `(id, name)`, and a config file pointing at it.
fn local_state(root: &Path, name: &str, vms: &[(&str, &str)]) -> (PathBuf, PathBuf) {
    let state = root.join(name);
    std::fs::create_dir_all(&state).unwrap();
    let records: Vec<String> = vms
        .iter()
        .map(|(id, name)| format!(r#""{id}":{{"name":"{name}"}}"#))
        .collect();
    std::fs::write(state.join("vms.json"), format!("{{{}}}", records.join(","))).unwrap();
    let config = root.join(format!("{name}.toml"));
    std::fs::write(&config, format!("state_dir = {:?}\n", state)).unwrap();
    (state, config)
}

fn fluxctl(home: &Path, env: &[(&str, &str)], args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_fluxctl"))
        .args(args)
        .env_clear()
        .env("HOME", home)
        .envs(env.iter().copied())
        .output()
        .unwrap();
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

fn deletes(seen: &Requests) -> Vec<String> {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|l| l.starts_with("DELETE "))
        .cloned()
        .collect()
}

#[test]
fn with_a_server_a_name_is_the_servers_vm_not_the_local_one() {
    let home = tempfile::tempdir().unwrap();
    let (state, config) = local_state(home.path(), "local", &[(LOCAL, "web")]);
    let (config, state) = (config.to_str().unwrap(), state.to_str().unwrap());
    let want = format!("DELETE /v1/vms/{REMOTE} HTTP/1.1");

    let (url, seen) = daemon();
    let (ok, out) = fluxctl(
        home.path(),
        &[("FLUXVM_CONFIG", config)],
        &["--server", &url, "delete", "web"],
    );
    assert!(ok, "{out}");
    assert_eq!(deletes(&seen), std::slice::from_ref(&want), "{out}");

    // The same through the environment, and with the flags after the name.
    let (url, seen) = daemon();
    let (ok, out) = fluxctl(
        home.path(),
        &[("FLUXVM_URL", &url), ("FLUXVM_STATE_DIR", state)],
        &["--config", config, "delete", "web"],
    );
    assert!(ok, "{out}");
    assert_eq!(deletes(&seen), std::slice::from_ref(&want), "{out}");

    // And through a saved context.
    let (url, seen) = daemon();
    let contexts = home.path().join("contexts.json");
    std::fs::write(
        &contexts,
        format!(r#"{{"current":"lab","contexts":{{"lab":{{"server":"{url}"}}}}}}"#),
    )
    .unwrap();
    let (ok, out) = fluxctl(
        home.path(),
        &[
            ("FLUXVM_CONFIG", config),
            ("FLUXCTL_CONTEXTS", contexts.to_str().unwrap()),
        ],
        &["delete", "web"],
    );
    assert!(ok, "{out}");
    assert_eq!(deletes(&seen), std::slice::from_ref(&want), "{out}");
}

#[test]
fn a_vm_the_server_does_not_have_is_never_taken_from_local_state() {
    let home = tempfile::tempdir().unwrap();
    let (_, config) = local_state(home.path(), "local", &[(LOCAL, "only-here")]);
    let env = [("FLUXVM_CONFIG", config.to_str().unwrap())];

    let (url, seen) = daemon();
    for reference in ["only-here", "aaaaaaaa"] {
        let (ok, out) = fluxctl(home.path(), &env, &["--server", &url, "delete", reference]);
        assert!(!ok, "{out}");
        assert!(out.contains("no VM with id, name"), "{out}");
        assert!(out.contains(&url), "{out}");
    }
    assert!(deletes(&seen).is_empty(), "{:?}", seen.lock().unwrap());

    // A daemon that cannot be asked: say so. Port 9 (discard) refuses the connection.
    let (ok, out) = fluxctl(
        home.path(),
        &env,
        &["--server", "http://127.0.0.1:9", "delete", "only-here"],
    );
    assert!(!ok, "{out}");
    assert!(
        out.contains("cannot list the VMs of http://127.0.0.1:9"),
        "{out}"
    );
    assert!(!out.contains(LOCAL), "{out}");

    // So does a context that does not exist.
    let (ok, out) = fluxctl(
        home.path(),
        &env,
        &["--context", "nosuch", "delete", "only-here"],
    );
    assert!(!ok, "{out}");
    assert!(out.contains("nosuch"), "{out}");
    assert!(!out.contains(LOCAL), "{out}");
}

#[test]
fn a_name_resolved_while_running_is_the_servers_too() {
    let home = tempfile::tempdir().unwrap();
    let (_, config) = local_state(home.path(), "local", &[(LOCAL, "web")]);
    let (url, seen) = daemon();
    let (ok, out) = fluxctl(
        home.path(),
        &[("FLUXVM_CONFIG", config.to_str().unwrap())],
        &["--server", &url, "guard", "status", "web"],
    );
    assert!(ok, "{out}");
    let seen = seen.lock().unwrap();
    assert!(
        seen.contains(&format!("GET /v1/vms/{REMOTE}/guard HTTP/1.1")),
        "{seen:?}"
    );
}

#[test]
fn without_a_server_the_state_directory_in_use_is_searched() {
    let home = tempfile::tempdir().unwrap();
    let (_, config) = local_state(home.path(), "configured", &[(REMOTE, "other")]);
    // Two VMs of one name: the error lists them, so it shows which directory was read.
    let (state, _) = local_state(home.path(), "chosen", &[(LOCAL, "web"), (LOCAL_TOO, "web")]);
    let (config, state) = (config.to_str().unwrap(), state.to_str().unwrap());
    let flag = format!("--state-dir={state}");
    for (env, args) in [
        (
            vec![("FLUXVM_CONFIG", config)],
            vec!["--state-dir", state, "delete", "web"],
        ),
        (
            vec![("FLUXVM_CONFIG", config)],
            vec!["delete", "web", &flag],
        ),
        (
            vec![("FLUXVM_CONFIG", config), ("FLUXVM_STATE_DIR", state)],
            vec!["delete", "web"],
        ),
    ] {
        let (ok, out) = fluxctl(home.path(), &env, &args);
        assert!(!ok, "{out}");
        assert!(
            out.contains("ambiguous") && out.contains(LOCAL) && out.contains(LOCAL_TOO),
            "{args:?}: {out}"
        );
    }
}
