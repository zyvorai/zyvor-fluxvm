// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `migration/finish` leaves the disk to the migration target, a `ceph-rbd` clone included; `delete` still removes the
//! clone. Needs no Ceph and no QEMU: `rbd` is a script on `PATH` that logs its arguments, and the source's QMP socket
//! is answered here. One test only, because it changes `PATH` before any other thread exists.

#![cfg(unix)]

use fluxvm_core::config::Config;
use fluxvm_core::model::VmRecord;
use fluxvm_scheduler::VmManager;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use uuid::Uuid;

/// A QEMU whose outgoing migration has completed.
fn completed_migration(socket: &Path) {
    let listener = UnixListener::bind(socket).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                write.write_all(b"{\"QMP\":{}}\n").await.ok()?;
                while let Ok(Some(line)) = lines.next_line().await {
                    let reply: &[u8] = if line.contains("query-migrate") {
                        b"{\"return\":{\"status\":\"completed\"}}\n"
                    } else {
                        b"{\"return\":{}}\n"
                    };
                    write.write_all(reply).await.ok()?;
                }
                Some(())
            });
        }
    });
}

async fn ceph_vm(m: &VmManager, dir: &Path) -> Uuid {
    let id = Uuid::new_v4();
    let workspace = m.cfg.state_dir.join("instances").join(id.to_string());
    std::fs::create_dir_all(&workspace).unwrap();
    let record: VmRecord = serde_json::from_value(serde_json::json!({
        "id": id,
        "name": "m1",
        "backend": "qemu",
        "status": "paused",
        "created_at": "2026-01-01T00:00:00Z",
        "workspace": workspace,
        "disk": format!("rbd:pool/eph-{}:id=admin", &id.simple().to_string()[..8]),
        "control_socket": dir.join(format!("{}.sock", &id.simple().to_string()[..8])),
        "log_path": workspace.join("console.log"),
        "request": {
            "name": "m1",
            "backend": "qemu",
            "image": "pool/base",
            "vcpus": 1,
            "memory_mib": 512,
            "storage": "ceph-rbd",
        },
    }))
    .unwrap();
    completed_migration(record.control_socket.as_deref().unwrap());
    m.store.insert_with_cid(record, false, 3).await.unwrap();
    id
}

#[test]
fn finishing_a_migration_does_not_remove_the_ceph_clone() {
    let td = tempfile::tempdir().unwrap();
    let bin = td.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let calls = td.path().join("rbd-calls");
    let rbd = bin.join("rbd");
    std::fs::write(
        &rbd,
        format!("#!/bin/sh\necho \"$*\" >> '{}'\n", calls.display()),
    )
    .unwrap();
    std::fs::set_permissions(&rbd, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    // SAFETY: this binary has one test, and no runtime or thread has started.
    unsafe { std::env::set_var("PATH", path) };

    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let m = VmManager::new(Config {
            state_dir: td.path().join("state"),
            run_dir: td.path().join("run"),
            ..Config::default()
        })
        .unwrap();

        let migrated = ceph_vm(&m, td.path()).await;
        m.finish_migration(migrated).await.unwrap();
        assert!(m.get(migrated).await.is_err(), "the source record is gone");
        let said = std::fs::read_to_string(&calls).unwrap_or_default();
        assert!(!said.contains("rm "), "finish ran: rbd {said}");

        let deleted = ceph_vm(&m, td.path()).await;
        m.delete(deleted).await.unwrap();
        let said = std::fs::read_to_string(&calls).unwrap_or_default();
        let clone = format!("rm pool/eph-{}", &deleted.simple().to_string()[..8]);
        assert!(said.contains(&clone), "delete removes the clone: {said:?}");
    });
}
