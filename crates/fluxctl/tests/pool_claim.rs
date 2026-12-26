// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! A one-shot `fluxctl pool claim` finishes the refill before it exits: the refill it started in the background died
//! with the process and left a VM in `creating`. The VMM and `qemu-img` are stand-ins; the fake VMM prints a login
//! prompt and answers QMP.

#![cfg(unix)]

use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

const QEMU: &str = r#"#!/usr/bin/env python3
import os, re, socket, sys, threading
args = " ".join(sys.argv[1:])
log = re.search(r"logfile=([^, ]+)", args)
if log:
    open(log.group(1), "a").write("vm login: ")
sock = re.search(r"-qmp unix:([^, ]+)", args).group(1)
s = socket.socket(socket.AF_UNIX)
s.bind(sock)
s.listen()
s.settimeout(120)
def serve(c):
    f = c.makefile("rw")
    f.write('{"QMP":{"version":{}}}\n'); f.flush()
    for line in f:
        f.write('{"return":{"status":"running","running":true}}\n'); f.flush()
        if '"quit"' in line or '"system_powerdown"' in line:
            os._exit(0)
while True:
    c, _ = s.accept()
    threading.Thread(target=serve, args=(c,), daemon=True).start()
"#;

const QEMU_IMG: &str = r#"#!/usr/bin/env python3
import os, sys
if sys.argv[1] == "info":
    print('{"format":"qcow2","virtual-size":1048576}')
    sys.exit(0)
for a in sys.argv[1:]:
    if a.startswith(os.environ["FAKE_ROOT"]) and not os.path.exists(a):
        open(a, "wb").write(b"QFI\xfb" + bytes(4092))
"#;

fn script(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn fluxctl(root: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_fluxctl"))
        .arg("--config")
        .arg(root.join("config.toml"))
        .args(args)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", root)
        .env("FAKE_ROOT", root)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn a_one_shot_claim_leaves_the_pool_full_and_nothing_half_made() {
    // Short: the VMs' control sockets live under it.
    let td = tempfile::Builder::new()
        .prefix("fp")
        .tempdir_in("/tmp")
        .unwrap();
    let root = td.path().canonicalize().unwrap();
    // Named for x86: an arm64 host would otherwise want UEFI firmware for this stand-in.
    script(&root.join("qemu-system-x86_64"), QEMU);
    script(&root.join("qemu-img"), QEMU_IMG);
    let mut disk = vec![0; 4096];
    disk[..4].copy_from_slice(b"QFI\xfb");
    std::fs::write(root.join("base.qcow2"), disk).unwrap();
    std::fs::write(
        root.join("config.toml"),
        format!(
            "state_dir = \"{r}/s\"\nrun_dir = \"{r}/r\"\nqemu_binary = \"{r}/qemu-system-x86_64\"\nqemu_img_binary = \"{r}/qemu-img\"\n",
            r = root.display()
        ),
    )
    .unwrap();
    let spec = json!({"name": "p", "size": 1, "template": {
        "name": "x", "backend": "qemu", "image": root.join("base.qcow2"),
        "vcpus": 1, "memory_mib": 256, "network": {"mode": "user"}}});
    std::fs::write(root.join("pool.json"), spec.to_string()).unwrap();

    fluxctl(
        &root,
        &[
            "pool",
            "create",
            "--spec",
            root.join("pool.json").to_str().unwrap(),
        ],
    );
    let claimed: Value = serde_json::from_str(&fluxctl(
        &root,
        &["pool", "claim", "p", "--vm-name", "mine"],
    ))
    .unwrap();
    let pool: Value = serde_json::from_str(&fluxctl(&root, &["pool", "get", "p"])).unwrap();
    let list: Value = serde_json::from_str(&fluxctl(&root, &["list", "-o", "json"])).unwrap();
    fluxctl(&root, &["pool", "delete", "p"]);
    fluxctl(&root, &["delete", claimed["id"].as_str().unwrap()]);

    let vms = list
        .as_array()
        .or_else(|| list["items"].as_array())
        .unwrap();
    assert!(vms.iter().all(|v| v["status"] != "creating"), "{list:#}");
    assert_eq!(vms.len(), 2, "the claimed VM and its replacement: {list:#}");
    assert_eq!(pool["ready"], 1, "{pool:#}");
}
