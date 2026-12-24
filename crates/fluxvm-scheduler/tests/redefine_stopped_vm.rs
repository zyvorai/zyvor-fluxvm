// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Redefining a stopped VM keeps its disks, and the next start boots the new spec. Needs no QEMU: `qemu-img`,
//! `cloud-localds` and the VMM are scripts. The VMM script records its arguments and answers QMP.

#![cfg(target_os = "linux")]

use fluxvm_core::config::Config;
use fluxvm_core::model::{CreateVmRequest, NetworkSpec};
use fluxvm_scheduler::VmManager;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const FAKE_QEMU: &str = r#"printf '%s\n' "$*" > "$(dirname "$0")/qemu.args"
for a in "$@"; do case "$a" in unix:*) s=${a#unix:}; s=${s%%,*};; esac; done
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

#[tokio::test]
async fn a_stopped_vm_takes_a_new_spec_and_keeps_its_disks() {
    // Short path: a launch refuses a `state_dir` or `run_dir` that leaves no room for a socket path.
    let td = tempfile::Builder::new()
        .prefix("rd")
        .tempdir_in("/tmp")
        .unwrap();
    let img = td.path().join("qemu-img");
    script(
        &img,
        &format!(
            "if [ \"$1\" = info ]; then echo '{{\"format\":\"qcow2\",\"virtual-size\":1048576}}'; exit 0; fi\n\
             for a in \"$@\"; do case \"$a\" in {}/*) [ -e \"$a\" ] || {{ printf 'QFI\\373'; head -c 4092 /dev/zero; }} > \"$a\";; esac; done",
            td.path().display()
        ),
    );
    // The "seed" is the user-data and meta-data themselves, so the test can read what the guest would get.
    let localds = td.path().join("cloud-localds");
    script(
        &localds,
        "while [ \"${1#--}\" != \"$1\" ]; do shift 2; done\ncat \"$2\" \"$3\" > \"$1\"",
    );
    let qemu = td.path().join("qemu");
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
        cloud_localds_binary: localds.display().to_string(),
        ..Config::default()
    };
    let m = std::sync::Arc::new(VmManager::new(cfg).unwrap());
    let request: CreateVmRequest = serde_json::from_value(serde_json::json!({
        "name": "web", "backend": "qemu", "image": base, "vcpus": 1, "memory_mib": 256,
        "network": {"mode": "user"}, "cloud_init": {"hostname": "web", "runcmd": ["echo first"]},
    }))
    .unwrap();
    let vm = m.create(request).await.unwrap();
    let change = |v: serde_json::Value| v.as_object().unwrap().clone();

    let running = m
        .redefine(vm.id, change(serde_json::json!({"memory_mib": 512})))
        .await
        .unwrap_err()
        .to_string();
    assert!(running.contains("stop it"), "{running}");

    m.stop(vm.id).await.unwrap();
    m.attach_vm_disk(vm.id, "data", 1, &Default::default())
        .await
        .unwrap();
    let data = vm.workspace.join("disks/data.qcow2");
    std::fs::write(&vm.disk, b"QFI\xfbkeep me").unwrap();

    let new = m
        .redefine(
            vm.id,
            change(serde_json::json!({
                "vcpus": 2, "memory_mib": 512, "network": {"mode": "none"},
                "cloud_init": {"hostname": "web", "runcmd": ["echo second"]},
            })),
        )
        .await
        .unwrap();
    assert!(matches!(new.request.network, NetworkSpec::None));
    assert_eq!(std::fs::read(&vm.disk).unwrap(), b"QFI\xfbkeep me");
    assert!(data.exists());
    let seed = std::fs::read_to_string(new.seed_disk.as_ref().unwrap()).unwrap();
    assert!(seed.contains("echo second"), "{seed}");
    assert!(seed.contains("\"web-r1\""), "a new instance id: {seed}");

    let refused = m
        .redefine(vm.id, change(serde_json::json!({"image": "/other"})))
        .await;
    assert!(refused.is_err());

    m.start(vm.id).await.unwrap();
    let args = std::fs::read_to_string(td.path().join("qemu.args")).unwrap();
    let _ = m.delete(vm.id).await;
    assert!(args.contains("cpus=2,"), "{args}");
    assert!(args.contains("-m 512M"), "{args}");
    assert!(!args.contains("virtio-net-pci"), "{args}");
    assert!(args.contains("node-name=data-data"), "{args}");
}
