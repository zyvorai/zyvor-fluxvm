// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Boots a real arm64 cloud image with the argument list `build_args` makes (`.github/workflows/arm64-boot.yml`).
//! Without /dev/kvm the only change to that list is TCG for KVM.
//!
//! `FLUXVM_ARM64_BOOT_DIR` is a workspace holding `root.qcow2` and `seed.img`, a NoCloud seed whose `runcmd` writes
//! `FLUXVM-BOOTED <facts>` to the serial port.

use fluxvm_core::backend::{LaunchContext, PreparedNetwork};
use fluxvm_core::config::Config;
use fluxvm_core::model::{CdromSpec, CreateVmRequest, NetworkSpec};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn an_arm64_cloud_image_boots_with_the_generated_arguments() {
    let Ok(dir) = std::env::var("FLUXVM_ARM64_BOOT_DIR") else {
        eprintln!("skipped: set FLUXVM_ARM64_BOOT_DIR");
        return;
    };
    let dir = PathBuf::from(dir);
    let cfg = Config {
        run_dir: dir.join("run"),
        ..Config::default()
    };
    assert_eq!(
        cfg.qemu_binary, "qemu-system-aarch64",
        "run on an arm64 host"
    );

    let mut req: CreateVmRequest = serde_json::from_value(serde_json::json!({
        "name": "arm64-boot",
        "backend": "qemu",
        "image": dir.join("root.qcow2"),
        "vcpus": 2,
        "memory_mib": 2048,
        "on_crash": "restart",
    }))
    .unwrap();
    req.network = NetworkSpec::User { forwards: vec![] };
    req.cdroms = vec![CdromSpec {
        name: "media".into(),
        path: dir.join("seed.img"),
    }];

    let ctx = LaunchContext {
        id: uuid::Uuid::new_v4(),
        workspace: dir.clone(),
        disk: dir.join("root.qcow2"),
        seed_disk: Some(dir.join("seed.img")),
        log_path: dir.join("console.log"),
        network: PreparedNetwork {
            spec: req.network.clone(),
            tap_name: None,
            tap_fd: None,
            netns: None,
            dhcp_leasefile: None,
            guest_ip: None,
            guest_cidr: None,
            gateway: None,
            extra_tap_fds: Vec::new(),
        },
        guest_cid: None,
        vsock_socket: None,
        disk_format: "qcow2".into(),
        nbd_export: None,
        machine_type: None,
        cgroup: None,
    };
    let vars = fluxvm_qemu::arch::firmware_vars_template(&cfg).expect("install qemu-efi-aarch64");
    std::fs::copy(vars, dir.join("ovmf_vars.fd")).unwrap();

    let mut args = fluxvm_qemu::build_args(&cfg, &req, &ctx, &[]).unwrap();
    let kvm = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/kvm")
        .is_ok();
    if !kvm {
        args.retain(|a| a != "-enable-kvm");
        for a in &mut args {
            if a == "host" {
                // Emulated pointer authentication is very slow with the real algorithm.
                *a = "max,pauth-impdef=on".into();
            } else {
                *a = a.replace("accel=kvm", "accel=tcg");
            }
        }
    }
    eprintln!(
        "accelerator: {}",
        if kvm { "KVM" } else { "TCG (no /dev/kvm)" }
    );
    eprintln!("{} {}", cfg.qemu_binary, args.join(" "));

    let started = Instant::now();
    let mut qemu = Command::new(&cfg.qemu_binary)
        .args(&args)
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn qemu-system-aarch64");
    let deadline = started + Duration::from_secs(if kvm { 300 } else { 1500 });
    let outcome = loop {
        if let Some(line) = booted_line(&ctx.log_path) {
            break Ok(line);
        }
        if let Some(status) = qemu.try_wait().unwrap() {
            break Err(format!("QEMU exited: {status}"));
        }
        if Instant::now() > deadline {
            break Err("the guest did not finish booting in time".into());
        }
        std::thread::sleep(Duration::from_secs(2));
    };
    let _ = qemu.kill();
    let _ = qemu.wait();
    match outcome {
        Ok(line) => {
            eprintln!("booted in {:?}: {line}", started.elapsed());
            assert!(line.contains("arch=aarch64"), "{line}");
            assert!(line.contains("uefi=yes"), "{line}");
            assert!(line.contains("cdrom=yes"), "{line}");
        }
        Err(e) => {
            let log = String::from_utf8_lossy(&std::fs::read(&ctx.log_path).unwrap_or_default())
                .into_owned();
            let lines: Vec<&str> = log.lines().collect();
            panic!(
                "{e}\n--- console tail ---\n{}",
                lines[lines.len().saturating_sub(120)..].join("\n")
            );
        }
    }
}

/// The marker line, once it is complete.
fn booted_line(log: &Path) -> Option<String> {
    let text = String::from_utf8_lossy(&std::fs::read(log).ok()?).into_owned();
    let from = &text[text.find("FLUXVM-BOOTED arch=")?..];
    Some(from[..from.find(" end")?].to_string())
}
