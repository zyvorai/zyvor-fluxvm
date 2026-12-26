// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! A clone is started, so it must not take its source's host ports: the source could then not start again. Needs no
//! QEMU: `qemu-img` and the VMM are scripts. The VMM script answers QMP, which a launch waits for.

#![cfg(unix)]

use fluxvm_core::config::Config;
use fluxvm_core::model::{CreateVmRequest, NetworkSpec, VmRecord};
use fluxvm_scheduler::VmManager;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// Opens the `-qmp unix:PATH,...` socket and answers like QEMU: greeting, `qmp_capabilities`, then `{"return": ...}`.
const FAKE_QEMU: &str = r#"for a in "$@"; do case "$a" in unix:*) s=${a#unix:}; s=${s%%,*};; esac; done
exec python3 -c '
import json, os, socket, sys, time
path = sys.argv[1]
os.makedirs(os.path.dirname(path), exist_ok=True)
srv = socket.socket(socket.AF_UNIX)
srv.bind(path)
srv.listen(8)
srv.settimeout(20)
end = time.time() + 20
while time.time() < end:
    try:
        c, _ = srv.accept()
    except socket.timeout:
        break
    f = c.makefile("rw")
    f.write(json.dumps({"QMP": {"version": {}, "capabilities": []}}) + "\n")
    f.flush()
    for line in f:
        cmd = json.loads(line).get("execute")
        ret = {"status": "running", "running": True} if cmd == "query-status" else {}
        f.write(json.dumps({"return": ret}) + "\n")
        f.flush()
    c.close()
' "$s""#;

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn ports(vm: &VmRecord) -> Vec<u16> {
    match &vm.request.network {
        NetworkSpec::User { forwards } => forwards.iter().map(|f| f.host_port).collect(),
        _ => panic!("user networking"),
    }
}

#[tokio::test]
async fn a_clone_does_not_keep_its_sources_host_ports() {
    // Short path: a launch refuses a `state_dir` or `run_dir` that leaves no room for a socket path (103 bytes on macOS).
    let td = tempfile::Builder::new()
        .prefix("cg")
        .tempdir_in("/tmp")
        .unwrap();
    let img = td.path().join("qemu-img");
    // `info` answers for a small qcow2; `create` and `convert` leave a file at every argument naming one in our folder.
    script(
        &img,
        &format!(
            "if [ \"$1\" = info ]; then echo '{{\"format\":\"qcow2\",\"virtual-size\":1048576}}'; exit 0; fi\n\
             for a in \"$@\"; do case \"$a\" in {}/*) [ -e \"$a\" ] || {{ printf 'QFI\\373'; head -c 4092 /dev/zero; }} > \"$a\";; esac; done",
            td.path().display()
        ),
    );
    // Named for x86: an arm64 host would otherwise want UEFI firmware for this stand-in.
    let qemu = td.path().join("qemu-system-x86_64");
    script(&qemu, FAKE_QEMU);
    let base = td.path().join("base.qcow2");
    let mut disk = vec![0; 4096];
    disk[..4].copy_from_slice(b"QFI\xfb");
    std::fs::write(&base, disk).unwrap();
    let cfg = Config {
        state_dir: td.path().join("state"),
        run_dir: td.path().join("run"),
        qemu_binary: qemu.display().to_string(),
        qemu_img_binary: img.display().to_string(),
        ..Config::default()
    };
    let m = std::sync::Arc::new(VmManager::new(cfg).unwrap());
    let request: CreateVmRequest = serde_json::from_value(serde_json::json!({
        "name": "web", "backend": "qemu", "image": base, "vcpus": 1, "memory_mib": 256,
        "network": {"mode": "user", "forwards": [
            {"host_port": 41722, "guest_port": 22, "host_addr": "127.0.0.1"},
            {"host_port": 41780, "guest_port": 80},
        ]},
    }))
    .unwrap();
    let source = m.create(request).await.unwrap();
    m.stop(source.id).await.unwrap();

    let clone = m.clone_vm(source.id, "copy".into(), None).await.unwrap();
    let (source_ports, clone_ports) = (ports(&m.get(source.id).await.unwrap()), ports(&clone));
    let second = m.clone_vm(source.id, "copy-2".into(), None).await.unwrap();
    let second_ports = ports(&second);
    for id in [second.id, clone.id, source.id] {
        let _ = m.delete(id).await;
    }

    assert_eq!(source_ports, [41722, 41780]);
    for p in &clone_ports {
        assert!(!source_ports.contains(p), "clone kept {p}: {clone_ports:?}");
    }
    for p in &second_ports {
        assert!(
            !source_ports.contains(p) && !clone_ports.contains(p),
            "second clone took {p}: {second_ports:?}"
        );
    }
}
