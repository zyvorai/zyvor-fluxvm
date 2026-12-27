// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! VM name checks, and a failed create not holding its name. Creates fail at disk provisioning (a `qemu-img` that
//! exits 1), so nothing is booted.

#![cfg(unix)]

use fluxvm_core::{
    config::Config,
    model::{CREATE_FAILED_LABEL, CreateVmRequest, VmPatch, VmStatus},
};
use fluxvm_scheduler::{NameTaken, VmManager};
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

fn setup() -> (tempfile::TempDir, Arc<VmManager>) {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let stub = dir.path().join("qemu-img");
    std::fs::write(&stub, "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(dir.path().join("base.raw"), [0u8; 4096]).unwrap();
    let m = VmManager::new(Config {
        state_dir: dir.path().join("s"),
        run_dir: dir.path().join("r"),
        qemu_img_binary: stub.display().to_string(),
        ..Config::default()
    })
    .unwrap();
    (dir, m)
}

fn request(dir: &tempfile::TempDir, name: &str) -> CreateVmRequest {
    serde_json::from_value(serde_json::json!({
        "name": name, "backend": "qemu", "image": dir.path().join("base.raw"),
    }))
    .unwrap()
}

#[tokio::test]
async fn a_bad_name_is_refused_before_anything_is_recorded() {
    let (dir, m) = setup();
    let long = "a".repeat(64);
    for name in ["", "bad name/../x", "a/b", long.as_str()] {
        let e = m.create(request(&dir, name)).await.unwrap_err();
        assert!(format!("{e:#}").contains("invalid VM name"), "{e:#}");
    }
    assert!(m.list().await.is_empty());
}

#[tokio::test]
async fn a_retry_replaces_the_record_of_a_failed_create() {
    let (dir, m) = setup();
    m.create(request(&dir, "x")).await.unwrap_err();
    let first = m.list().await.remove(0);
    assert_eq!(first.status, VmStatus::Failed);
    assert!(first.is_failed_create());
    assert!(first.error.is_some());

    m.create(request(&dir, "x")).await.unwrap_err();
    let all = m.list().await;
    assert_eq!(all.len(), 1, "{all:?}");
    assert_ne!(all[0].id, first.id);
}

#[tokio::test]
async fn a_name_another_vm_has_is_refused_unless_asked_for() {
    let (dir, m) = setup();
    m.create(request(&dir, "x")).await.unwrap_err();
    let mut vm = m.list().await.remove(0);
    // Without the mark it is a VM, not a failed create.
    let unmark = VmPatch {
        name: None,
        labels: [(CREATE_FAILED_LABEL.to_string(), None)].into(),
    };
    vm = m.patch(vm.id, unmark).await.unwrap();

    let e = m.create(request(&dir, "x")).await.unwrap_err();
    assert!(e.downcast_ref::<NameTaken>().is_some(), "{e:#}");
    let e = m.clone_vm(vm.id, "x".into(), None).await.unwrap_err();
    assert!(e.downcast_ref::<NameTaken>().is_some(), "{e:#}");
    assert_eq!(m.list().await.len(), 1);

    let e = m
        .create_allowing_duplicate_name(request(&dir, "x"))
        .await
        .unwrap_err();
    assert!(e.downcast_ref::<NameTaken>().is_none(), "{e:#}");
    assert_eq!(m.list().await.len(), 2);
}

#[tokio::test]
async fn a_failed_create_does_not_block_a_rename_but_a_vm_does() {
    let (dir, m) = setup();
    for name in ["a", "b", "c"] {
        m.create(request(&dir, name)).await.unwrap_err();
    }
    let id_of = |all: Vec<fluxvm_core::model::VmRecord>, n: &str| {
        all.into_iter().find(|v| v.name == n).unwrap()
    };
    let rename = |name: &str| VmPatch {
        name: Some(name.into()),
        labels: Default::default(),
    };
    let a = id_of(m.list().await, "a");
    // `b` only failed to be created: its name is free, and its record goes.
    m.patch(a.id, rename("b")).await.unwrap();
    assert_eq!(m.list().await.len(), 2);
    // A record without the mark (a VM that once ran) keeps its name.
    let c = id_of(m.list().await, "c");
    let unmark = VmPatch {
        name: None,
        labels: [(CREATE_FAILED_LABEL.to_string(), None)].into(),
    };
    m.patch(c.id, unmark).await.unwrap();
    assert!(m.patch(a.id, rename("c")).await.is_err());
    assert!(m.patch(a.id, rename("no spaces")).await.is_err());
}
