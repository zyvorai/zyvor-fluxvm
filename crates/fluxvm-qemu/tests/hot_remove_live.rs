// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Removes vCPUs and memory from a real running guest (`.github/workflows/qemu-hot-remove.yml`), and from one that
//! cannot cooperate. Needs x86-64 with KVM. `FLUXVM_HOT_REMOVE_DIR` holds `base.qcow2` (a cloud image) and `seed.img`,
//! whose `runcmd` writes `FLUXVM-BOOTED` to the serial port.

use fluxvm_core::backend::{LaunchContext, PreparedNetwork};
use fluxvm_core::config::Config;
use fluxvm_core::model::{CreateVmRequest, NetworkSpec};
use fluxvm_qemu::hot_remove::{grow_virtio_mem, remove_cpus, remove_memory, virtio_mem};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);

struct Vm(Child, PathBuf);

impl Drop for Vm {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A 2 vCPU, 2 GiB guest with headroom for 4 and 4 GiB; `paused` never runs a single instruction.
async fn start(dir: &Path, name: &str, virtio: bool, paused: bool) -> Vm {
    let workspace = dir.join(name);
    std::fs::create_dir_all(&workspace).unwrap();
    let disk = workspace.join("root.qcow2");
    let made = Command::new("qemu-img")
        .args(["create", "-q", "-f", "qcow2", "-F", "qcow2", "-b"])
        .arg(dir.join("base.qcow2"))
        .arg(&disk)
        .status()
        .unwrap();
    assert!(made.success());
    let cfg = Config {
        run_dir: dir.join("run"),
        qemu_virtio_mem: virtio,
        ..Config::default()
    };
    let req: CreateVmRequest = serde_json::from_value(serde_json::json!({
        "name": name, "backend": "qemu", "image": disk, "vcpus": 2, "max_vcpus": 4,
        "memory_mib": 2048, "max_memory_mib": 4096,
    }))
    .unwrap();
    let ctx = LaunchContext {
        id: uuid::Uuid::new_v4(),
        workspace: workspace.clone(),
        disk,
        seed_disk: Some(dir.join("seed.img")),
        log_path: workspace.join("console.log"),
        network: PreparedNetwork {
            spec: NetworkSpec::None,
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
    let mut args = fluxvm_qemu::build_args(&cfg, &req, &ctx, &[]).unwrap();
    if paused {
        args.push("-S".into());
    }
    let child = Command::new(&cfg.qemu_binary)
        .args(&args)
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn qemu");
    let mut vm = Vm(child, fluxvm_qemu::qmp_socket_path(&cfg, ctx.id));

    let deadline = Instant::now() + Duration::from_secs(300);
    loop {
        let up = if paused {
            fluxvm_qemu::socket_in_use(&vm.1).await
        } else {
            std::fs::read(&ctx.log_path)
                .is_ok_and(|b| String::from_utf8_lossy(&b).contains("FLUXVM-BOOTED up"))
        };
        if up {
            return vm;
        }
        assert!(vm.0.try_wait().unwrap().is_none(), "{name}: QEMU exited");
        assert!(Instant::now() < deadline, "{name}: did not come up");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

#[tokio::test]
async fn a_running_guest_gives_back_cpus_and_memory_and_a_stuck_one_says_no() {
    let Ok(dir) = std::env::var("FLUXVM_HOT_REMOVE_DIR") else {
        eprintln!("skipped: set FLUXVM_HOT_REMOVE_DIR");
        return;
    };
    let dir = PathBuf::from(dir);

    {
        let vm = start(&dir, "virtio", true, false).await;
        grow_virtio_mem(&vm.1, 1024).await.unwrap();
        assert_eq!(virtio_mem(&vm.1).await.unwrap(), Some((1024, 1024)));
        let out = remove_memory(&vm.1, 512).await.unwrap();
        eprintln!("virtio-mem: {out:?}");
        assert_eq!((out.removed, out.current, out.refused), (512, 512, None));

        let added = fluxvm_qemu::hotplug_cpu_at(&vm.1, 1, TIMEOUT)
            .await
            .unwrap();
        assert_eq!(added, 3);
        tokio::time::sleep(Duration::from_secs(5)).await;
        // The hot-added vCPU and one the VM booted with.
        let out = remove_cpus(&vm.1, 2).await.unwrap();
        eprintln!("cpu: {out:?}");
        assert_eq!((out.removed, out.current, out.refused), (2, 1, None));
        // The freed id is usable again.
        assert_eq!(
            fluxvm_qemu::hotplug_cpu_at(&vm.1, 2, TIMEOUT)
                .await
                .unwrap(),
            3
        );
    }

    {
        let vm = start(&dir, "dimm", false, false).await;
        assert_eq!(
            fluxvm_qemu::hotplug_memory_at(&vm.1, 512, TIMEOUT)
                .await
                .unwrap(),
            512
        );
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(remove_memory(&vm.1, 256).await.is_err(), "no half DIMMs");
        // Whether Linux lets a DIMM go depends on what it put there; either answer must be the true one.
        let out = remove_memory(&vm.1, 512).await.unwrap();
        eprintln!("dimm: {out:?}");
        match out.removed {
            512 => assert_eq!((out.current, out.refused), (0, None)),
            _ => assert!(out.removed == 0 && out.current == 512 && out.refused.is_some()),
        }
    }

    {
        let vm = start(&dir, "stuck", true, true).await;
        let out = remove_cpus(&vm.1, 1).await.unwrap();
        eprintln!("stuck cpu: {out:?}");
        assert_eq!((out.removed, out.current), (0, 2));
        // A guest that never ran can be refused by QEMU at once instead of timing out; either way nothing was removed.
        assert!(out.refused.is_some());
        let e = grow_virtio_mem(&vm.1, 256).await.unwrap_err().to_string();
        eprintln!("stuck memory: {e}");
        assert!(e.contains("took none"), "{e}");
        assert_eq!(virtio_mem(&vm.1).await.unwrap(), Some((0, 0)));
    }
}
