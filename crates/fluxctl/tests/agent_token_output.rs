// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl` never prints a VM's guest agent token. Run against the real binary and a seeded state directory.

use std::process::Command;

#[test]
fn local_list_and_get_leave_the_agent_token_out() {
    let root = tempfile::tempdir().unwrap();
    let state = root.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    let id = "aaaaaaaa-0000-4000-8000-000000000001";
    let record = serde_json::json!({
        "id": id, "name": "db", "backend": "qemu", "status": "stopped",
        "pid": null, "created_at": "2026-01-01T00:00:00Z", "expires_at": null,
        "workspace": state.join("ws"), "disk": state.join("ws/disk"), "seed_disk": null, "tap_name": null,
        "control_socket": null, "log_path": state.join("ws/console.log"), "error": null,
        "request": {"name": "db", "backend": "qemu", "image": "/img.qcow2", "network": {"mode": "none"},
                    "agent": {"enabled": true, "port": 17777, "token": "canary-agent-token"}}
    });
    let mut vms = serde_json::Map::new();
    vms.insert(id.into(), record);
    std::fs::write(
        state.join("vms.json"),
        serde_json::Value::Object(vms).to_string(),
    )
    .unwrap();
    let config = root.path().join("fluxvm.toml");
    std::fs::write(
        &config,
        format!(
            "state_dir = {state:?}\nrun_dir = {:?}\n",
            root.path().join("run")
        ),
    )
    .unwrap();
    for args in [vec!["list"], vec!["get", id]] {
        let out = Command::new(env!("CARGO_BIN_EXE_fluxctl"))
            .arg("--config")
            .arg(&config)
            .args(&args)
            .env_clear()
            .env("HOME", root.path())
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "{args:?}: {text}");
        assert!(
            text.contains("17777"),
            "{args:?} must print the record: {text}"
        );
        assert!(!text.contains("canary-agent-token"), "{args:?}: {text}");
    }
}
