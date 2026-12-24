// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

mod jail;
pub mod snapshot;
mod startup;

pub use jail::disk_in_use;
use jail::link_or_copy;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use fluxvm_core::{
    backend::{LaunchContext, LaunchResult, VmBackend},
    config::Config,
    model::{BackendKind, CreateVmRequest, NetworkSpec, VmRecord},
    process::{run_checked, spawn_in_cgroup},
};
use fluxvm_core::{process::log_len, vmm_http as http};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::Command;

const API_TIMEOUT: Duration = Duration::from_secs(10);

pub struct FirecrackerBackend;

/// Where each resource is placed in the config JSON: as an absolute host
/// path when launching Firecracker directly, or as a path relative to the
/// jail's own chroot root (which Firecracker sees as `/`) when launching
/// through `jailer` — see `launch_jailed`.
struct ResourcePaths {
    kernel: PathBuf,
    rootfs: PathBuf,
    seed: Option<PathBuf>,
    /// Packed Secure Containers / shared_folders images: (drive_id, host or in-jail path).
    shares: Vec<(String, PathBuf)>,
    vsock_uds: Option<PathBuf>,
}

/// Pack each `req.shared_folders` entry into `workspace/fc-share-{i}.ext4`.
async fn prepare_share_images(
    req: &CreateVmRequest,
    workspace: &Path,
) -> Result<Vec<(String, PathBuf)>> {
    let mut out = Vec::new();
    for (i, share) in req.shared_folders.iter().enumerate() {
        let drive_id = format!("share{i}");
        let image = workspace.join(format!("fc-share-{i}.ext4"));
        // Size heuristic: at least 512M, grow with a rough du of the tree.
        let size = share_image_size(&share.host_path).await;
        fluxvm_core::fs_image::pack_directory_ext4(&share.host_path, &image, &size)
            .await
            .with_context(|| {
                format!(
                    "packing shared_folders[{i}] ({}) for Firecracker",
                    share.host_path.display()
                )
            })?;
        out.push((drive_id, image));
    }
    Ok(out)
}

async fn share_image_size(dir: &Path) -> String {
    // Best-effort: `du -sm`; fall back to 2G.
    let out = Command::new("du")
        .args(["-sm"])
        .arg(dir)
        .output()
        .await
        .ok();
    let mb = out
        .and_then(|o| {
            if !o.status.success() {
                return None;
            }
            let s = String::from_utf8_lossy(&o.stdout);
            s.split_whitespace().next()?.parse::<u64>().ok()
        })
        .unwrap_or(512);
    // Leave headroom for ext4 metadata; never below 512M.
    let sized = mb.saturating_mul(2).clamp(512, 32 * 1024);
    format!("{sized}M")
}

fn config_json(
    req: &CreateVmRequest,
    ctx: &LaunchContext,
    paths: &ResourcePaths,
    jailed: bool,
) -> Result<serde_json::Value> {
    let boot_args = req.kernel_args.clone().unwrap_or_else(|| {
        // Firecracker prod-host-setup: disable serial in production (jailed)
        // so guest cannot unbounded-flood host stdout. Lab/direct keeps
        // console=ttyS0 for debugging.
        if jailed {
            "reboot=k panic=1 pci=off root=/dev/vda rw quiet 8250.nr_uarts=0".into()
        } else {
            "console=ttyS0 reboot=k panic=1 pci=off root=/dev/vda rw".into()
        }
    });

    let mut root_drive = json!({
        "drive_id": "rootfs",
        "path_on_host": paths.rootfs.display().to_string(),
        "is_root_device": true,
        "is_read_only": false
    });
    if let Some(rl) = fc_rate_limiter(req.blk_mbit_limit, req.blk_ops_limit) {
        root_drive
            .as_object_mut()
            .unwrap()
            .insert("rate_limiter".into(), rl);
    }
    let mut drives = vec![root_drive];
    if let Some(seed) = &paths.seed {
        drives.push(json!({
            "drive_id": "seed",
            "path_on_host": seed.display().to_string(),
            "is_root_device": false,
            "is_read_only": true
        }));
    }
    for (i, (drive_id, path)) in paths.shares.iter().enumerate() {
        let read_only = req
            .shared_folders
            .get(i)
            .map(|s| s.read_only)
            .unwrap_or(false);
        drives.push(json!({
            "drive_id": drive_id,
            "path_on_host": path.display().to_string(),
            "is_root_device": false,
            "is_read_only": read_only
        }));
    }

    let mut machine = json!({
        "vcpu_count": req.vcpus,
        "mem_size_mib": req.memory_mib,
        "smt": false,
        "track_dirty_pages": false
    });
    if let Some(t) = req
        .cpu_template
        .as_ref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        machine
            .as_object_mut()
            .unwrap()
            .insert("cpu_template".into(), json!(t));
    }

    let mut root = json!({
        "boot-source": {
            "kernel_image_path": paths.kernel.display().to_string(),
            "boot_args": boot_args
        },
        "drives": drives,
        "machine-config": machine
    });

    match &ctx.network.spec {
        NetworkSpec::None => {}
        NetworkSpec::Tap { .. } if ctx.network.tap_fd.is_some() => bail!(
            "Firecracker backend cannot attach a tap by fd: its API only accepts a host_dev_name \
             it opens itself inside its own network namespace. A bridge-less direct tap in a \
             foreign netns needs the QEMU or Cloud Hypervisor backend."
        ),
        NetworkSpec::Tap {
            tap_name: Some(tap),
            mac,
            extra,
            ..
        } => {
            let guest_mac = mac.clone().unwrap_or_else(|| "06:00:AC:10:00:02".into());
            let mut ifaces = Vec::new();
            let mut iface = json!({
                "iface_id": "eth0",
                "guest_mac": guest_mac,
                "host_dev_name": tap
            });
            if let Some(rl) = fc_rate_limiter(req.net_mbit_limit, req.net_pps_limit) {
                iface
                    .as_object_mut()
                    .unwrap()
                    .insert("rate_limiter".into(), rl);
            }
            ifaces.push(iface);
            for (i, nic) in extra.iter().enumerate() {
                let Some(tap) = &nic.tap_name else {
                    continue;
                };
                let guest_mac = nic
                    .mac
                    .clone()
                    .unwrap_or_else(|| format!("06:00:AC:10:00:{:02x}", i + 3));
                ifaces.push(json!({
                    "iface_id": format!("eth{}", i + 1),
                    "guest_mac": guest_mac,
                    "host_dev_name": tap
                }));
            }
            root.as_object_mut()
                .unwrap()
                .insert("network-interfaces".into(), Value::from(ifaces));
        }
        NetworkSpec::Tap { tap_name: None, .. } => bail!("tap network was not prepared"),
        NetworkSpec::Macvtap { .. } => bail!(
            "Firecracker backend does not support macvtap: its API only accepts a host_dev_name \
             it opens itself via /dev/net/tun, with no fd-passing option for a macvtap character \
             device. Use network.mode=tap with a bridge, or mode=none."
        ),
        NetworkSpec::User { .. } => bail!("Firecracker backend requires network.mode=none or tap"),
    }

    if req.agent.as_ref().is_some_and(|a| a.enabled) {
        let cid = ctx
            .guest_cid
            .context("agent enabled but no vsock CID was assigned")?;
        let socket = paths
            .vsock_uds
            .as_ref()
            .context("agent enabled but no vsock socket path was assigned")?;
        root.as_object_mut().unwrap().insert(
            "vsock".into(),
            json!({"guest_cid": cid, "uds_path": socket.display().to_string()}),
        );
    }

    Ok(root)
}

/// Build a Firecracker `rate_limiter` object from optional Mbit/s and
/// ops/s caps. `None` or `0` for both means no limiter (omit the field).
/// Token bucket: refill the full `size` every `refill_time` ms → rate =
/// size * 1000 / refill_time per second.
fn fc_rate_limiter(mbit: Option<u32>, ops: Option<u64>) -> Option<serde_json::Value> {
    let mut obj = serde_json::Map::new();
    if let Some(mb) = mbit.filter(|&v| v > 0) {
        let bytes_per_sec = (mb as u64) * 1_000_000 / 8;
        obj.insert(
            "bandwidth".into(),
            json!({
                "size": bytes_per_sec,
                "one_time_burst": bytes_per_sec,
                "refill_time": 1000
            }),
        );
    }
    if let Some(n) = ops.filter(|&v| v > 0) {
        obj.insert(
            "ops".into(),
            json!({
                "size": n,
                "one_time_burst": n,
                "refill_time": 1000
            }),
        );
    }
    if obj.is_empty() {
        None
    } else {
        Some(serde_json::Value::Object(obj))
    }
}

#[async_trait]
impl VmBackend for FirecrackerBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Firecracker
    }

    async fn launch(
        &self,
        cfg: &Config,
        req: &CreateVmRequest,
        ctx: &LaunchContext,
    ) -> Result<LaunchResult> {
        if cfg.jailer_required() && !cfg.jailer.enabled {
            bail!(
                "Firecracker jailer is required (jailer.enforce or auth.require on non-loopback \
                 listen) but jailer.enabled is false — set [jailer] enabled = true, or disable \
                 enforce / use loopback listen for lab"
            );
        }
        if cfg.jailer.enabled {
            launch_jailed(cfg, req, ctx).await
        } else {
            launch_direct(cfg, req, ctx).await
        }
    }

    async fn pause(&self, _cfg: &Config, vm: &VmRecord) -> Result<()> {
        set_vm_state(vm, "Paused").await
    }

    async fn resume(&self, _cfg: &Config, vm: &VmRecord) -> Result<()> {
        set_vm_state(vm, "Resumed").await
    }

    async fn graceful_shutdown(&self, _cfg: &Config, vm: &VmRecord) -> Result<()> {
        // x86_64-only action; Firecracker has no ARM equivalent in its
        // public API today. This project targets x86_64 hosts only.
        http::request(
            control_socket(vm)?,
            "PUT",
            "/actions",
            Some(&json!({"action_type": "SendCtrlAltDel"})),
            API_TIMEOUT,
        )
        .await
    }
}

async fn launch_direct(
    cfg: &Config,
    req: &CreateVmRequest,
    ctx: &LaunchContext,
) -> Result<LaunchResult> {
    let kernel = req
        .kernel
        .as_ref()
        .or(cfg.firecracker_kernel.as_ref())
        .context(
            "Firecracker requires a Linux kernel via request.kernel or config.firecracker_kernel",
        )?;
    let shares = prepare_share_images(req, &ctx.workspace).await?;
    let paths = ResourcePaths {
        kernel: kernel.clone(),
        rootfs: ctx.disk.clone(),
        seed: ctx.seed_disk.clone(),
        shares,
        vsock_uds: ctx.vsock_socket.clone(),
    };
    let api = ctx.workspace.join("firecracker.sock");
    // A previous stop leaves Unix sockets on disk; Firecracker refuses to bind
    // over them (`FailedToBindSocket` / vsock `Address in use`). Same unlink
    // the hypervisor path and snapshot restore already do.
    let _ = fs::remove_file(&api);
    if let Some(vsock) = &ctx.vsock_socket {
        let _ = fs::remove_file(vsock);
    }
    let cfg_path = ctx.workspace.join("firecracker.json");
    fluxvm_core::private_fs::write(
        &cfg_path,
        serde_json::to_vec_pretty(&config_json(req, ctx, &paths, false)?)?,
    )?;
    let args = vec![
        "--api-sock".into(),
        api.display().to_string(),
        "--config-file".into(),
        cfg_path.display().to_string(),
    ];
    let (program, args) = fluxvm_core::process::netns_wrap(
        ctx.network.netns.as_deref(),
        &cfg.firecracker_binary,
        &args,
    );
    let log_start = log_len(&ctx.log_path);
    let mut child =
        spawn_in_cgroup(&program, &args, &ctx.log_path, &[], ctx.cgroup.as_deref()).await?;
    let pid = child
        .id()
        .context("Firecracker exited before PID was available")?;
    startup::wait_for_microvm(
        &mut child,
        &api,
        &ctx.log_path,
        log_start,
        startup::STARTUP_TIMEOUT,
    )
    .await?;
    Ok(LaunchResult {
        pid,
        control_socket: Some(api),
        jail_path: None,
        vsock_socket: ctx.vsock_socket.clone(),
        virtiofsd_pids: Vec::new(),
        swtpm_pid: None,
    })
}

/// Runs Firecracker through its own `jailer` binary (chroot, uid/gid drop,
/// cgroups) instead of exec'ing it directly. Verified by hand against the
/// real `jailer` on the test host before writing this: `jailer` itself only
/// creates the chroot directory and places (a copy/hardlink of) the
/// exec-file inside it — the *caller* is responsible for placing every
/// other resource the jailed process needs (kernel, rootfs, its own JSON
/// config) inside that same chroot beforehand, and referencing them by
/// their in-jail path (i.e. as Firecracker itself will see them, relative
/// to its own `/`) in that config. `jailer` execs straight into Firecracker
/// after chrooting (no intermediate fork), so the pid `spawn_logged` sees
/// for the `jailer` invocation IS Firecracker's real pid — every existing
/// pid-based lifecycle path (`process_alive`, `terminate_pid`, ...) needs
/// no changes to work with a jailed VM.
async fn launch_jailed(
    cfg: &Config,
    req: &CreateVmRequest,
    ctx: &LaunchContext,
) -> Result<LaunchResult> {
    let kernel = req
        .kernel
        .as_ref()
        .or(cfg.firecracker_kernel.as_ref())
        .context(
            "Firecracker requires a Linux kernel via request.kernel or config.firecracker_kernel",
        )?;
    if !cfg.firecracker_binary.starts_with('/') {
        bail!(
            "jailer.enabled requires config.firecracker_binary to be an absolute path (jailer's \
             --exec-file needs a real path, not a bare command resolved via $PATH); got {:?}",
            cfg.firecracker_binary
        );
    }
    let exec_file_name = Path::new(&cfg.firecracker_binary)
        .file_name()
        .context("firecracker_binary has no file name component")?;

    // jailer's own convention: <chroot_base_dir>/<exec-file basename>/<id>/root/
    let jail_dir = cfg
        .jailer
        .chroot_base_dir
        .join(exec_file_name)
        .join(ctx.id.to_string());
    let chroot_root = jail_dir.join("root");
    // A jail made by this launch is removed again if Firecracker does not
    // come up: no VM record names it yet, so `delete` would not.
    let new_jail = !jail_dir.exists();
    fs::create_dir_all(&chroot_root)
        .with_context(|| format!("creating jail chroot dir {}", chroot_root.display()))?;

    jail::clear_previous_run(&chroot_root, Path::new(exec_file_name)).await?;

    jail::place_root_disk(&ctx.disk, &chroot_root).context("placing rootfs in jail")?;
    let seed_in_jail = match &ctx.seed_disk {
        Some(seed) => {
            link_or_copy(seed, &chroot_root.join("seed"))
                .context("placing cloud-init seed in jail")?;
            Some(PathBuf::from("/seed"))
        }
        None => None,
    };
    let host_shares = prepare_share_images(req, &ctx.workspace).await?;
    let mut shares_in_jail = Vec::new();
    for (drive_id, host_img) in &host_shares {
        let jail_name = format!("{drive_id}.ext4");
        link_or_copy(host_img, &chroot_root.join(&jail_name))
            .with_context(|| format!("placing {drive_id} share image in jail"))?;
        shares_in_jail.push((drive_id.clone(), PathBuf::from(format!("/{jail_name}"))));
    }
    // Not pre-placed: Firecracker (running inside the jail) creates this
    // socket itself at startup, same as it would outside a jail — the
    // in-jail path here just tells it *where*, under its own chrooted `/`.
    let vsock_in_jail = ctx
        .vsock_socket
        .as_ref()
        .map(|_| PathBuf::from("/vsock.sock"));

    let paths = ResourcePaths {
        kernel: PathBuf::from("/vmlinux"),
        rootfs: PathBuf::from("/rootfs"),
        seed: seed_in_jail,
        shares: shares_in_jail,
        vsock_uds: vsock_in_jail.clone(),
    };
    let cfg_json_path = chroot_root.join("config.json");
    jail::write_new(
        &cfg_json_path,
        &serde_json::to_vec_pretty(&config_json(req, ctx, &paths, true)?)?,
    )?;

    // Everything placed above is root-owned by default; Firecracker runs as
    // jailer.uid/gid after the chroot+setuid, so it needs access to all of it.
    let (jail_uid, jail_gid) =
        fluxvm_core::config::assign_tenant_uid(&cfg.state_dir, &cfg.jailer, req.tenant.as_deref())?;
    run_checked(
        "chown",
        &[
            "-R".into(),
            format!("{jail_uid}:{jail_gid}"),
            chroot_root.display().to_string(),
        ],
    )
    .await
    .context("chowning jail contents to the jailer uid/gid")?;
    // Last, so that the chown above does not reach a hard-linked kernel.
    jail::place_kernel(kernel, &chroot_root, jail_uid, jail_gid)
        .context("placing kernel in jail")?;

    let jailer_args = vec![
        "--id".into(),
        ctx.id.to_string(),
        "--exec-file".into(),
        cfg.firecracker_binary.clone(),
        "--uid".into(),
        jail_uid.to_string(),
        "--gid".into(),
        jail_gid.to_string(),
        "--chroot-base-dir".into(),
        cfg.jailer.chroot_base_dir.display().to_string(),
        "--".into(),
        "--api-sock".into(),
        "/run/firecracker.socket".into(),
        "--config-file".into(),
        "/config.json".into(),
    ];
    let (program, jailer_args) = fluxvm_core::process::netns_wrap(
        ctx.network.netns.as_deref(),
        &cfg.jailer.jailer_binary,
        &jailer_args,
    );
    let api = chroot_root.join("run/firecracker.socket");
    let log_start = log_len(&ctx.log_path);
    let mut child = spawn_in_cgroup(
        &program,
        &jailer_args,
        &ctx.log_path,
        &[],
        ctx.cgroup.as_deref(),
    )
    .await?;
    let pid = child
        .id()
        .context("jailer exited before PID was available")?;
    if let Err(e) = startup::wait_for_microvm(
        &mut child,
        &api,
        &ctx.log_path,
        log_start,
        startup::STARTUP_TIMEOUT,
    )
    .await
    {
        if new_jail {
            let _ = fs::remove_dir_all(&jail_dir);
        }
        return Err(e);
    }

    let vsock_socket_host = vsock_in_jail
        .as_ref()
        .map(|_| chroot_root.join("vsock.sock"));
    Ok(LaunchResult {
        pid,
        control_socket: Some(api),
        vsock_socket: vsock_socket_host,
        jail_path: Some(chroot_root),
        virtiofsd_pids: Vec::new(),
        swtpm_pid: None,
    })
}

fn control_socket(vm: &VmRecord) -> Result<&Path> {
    vm.control_socket
        .as_deref()
        .context("Firecracker VM has no control socket recorded")
}

async fn set_vm_state(vm: &VmRecord, state: &str) -> Result<()> {
    http::request(
        control_socket(vm)?,
        "PATCH",
        "/vm",
        Some(&json!({"state": state})),
        API_TIMEOUT,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluxvm_core::backend::PreparedNetwork;
    use uuid::Uuid;

    fn bare_req() -> CreateVmRequest {
        serde_json::from_value(serde_json::json!({
            "name": "t",
            "backend": "firecracker",
            "image": "/tmp/rootfs.ext4",
            "vcpus": 1,
            "memory_mib": 128,
            "network": {"mode": "none"},
        }))
        .unwrap()
    }

    fn bare_ctx() -> LaunchContext {
        LaunchContext {
            id: Uuid::nil(),
            workspace: PathBuf::from("/tmp/ws"),
            disk: PathBuf::from("/tmp/rootfs.ext4"),
            seed_disk: None,
            log_path: PathBuf::from("/tmp/fc.log"),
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
            disk_format: "raw".into(),
            nbd_export: None,
            machine_type: None,
            cgroup: None,
        }
    }

    /// `false` stands in for a Firecracker that dies while building the VM.
    #[tokio::test]
    async fn launch_fails_when_firecracker_exits() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config {
            firecracker_binary: "false".into(),
            ..Config::default()
        };
        let mut req = bare_req();
        req.kernel = Some("/nonexistent/vmlinux".into());
        let mut ctx = bare_ctx();
        ctx.workspace = dir.path().to_path_buf();
        ctx.log_path = dir.path().join("vm.log");
        let err = match FirecrackerBackend.launch(&cfg, &req, &ctx).await {
            Ok(launched) => panic!("reported as launched, pid {}", launched.pid),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("exited during startup"), "{err}");
    }

    #[tokio::test]
    async fn firecracker_joins_the_vm_cgroup_before_exec() {
        let dir = tempfile::tempdir().unwrap();
        // A stand-in cgroup: the backend only has to have the child write to it.
        let procs = dir.path().join("cgroup.procs");
        std::fs::write(&procs, "").unwrap();
        let cfg = Config {
            firecracker_binary: "false".into(),
            ..Config::default()
        };
        let mut req = bare_req();
        req.kernel = Some("/nonexistent/vmlinux".into());
        let mut ctx = bare_ctx();
        ctx.workspace = dir.path().to_path_buf();
        ctx.log_path = dir.path().join("vm.log");
        ctx.cgroup = Some(dir.path().to_path_buf());
        assert!(FirecrackerBackend.launch(&cfg, &req, &ctx).await.is_err());
        assert_eq!(fs::read_to_string(&procs).unwrap(), "0");
    }

    /// What a restart finds: the previous run's jail, with the disk linked
    /// into it and the device nodes `jailer` made.
    #[tokio::test]
    async fn relaunching_a_jailed_vm_keeps_its_disk_and_kernel() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let me = fs::metadata(dir.path()).unwrap();
        let (kernel, disk) = (dir.path().join("vmlinux"), dir.path().join("root.raw"));
        fs::write(&kernel, "kernel").unwrap();
        fs::write(&disk, "disk").unwrap();
        let mut cfg = Config {
            state_dir: dir.path().join("state"),
            firecracker_binary: "/bin/false".into(),
            ..Config::default()
        };
        cfg.jailer.enabled = true;
        cfg.jailer.jailer_binary = "false".into();
        cfg.jailer.uid = me.uid();
        cfg.jailer.gid = me.gid();
        cfg.jailer.chroot_base_dir = dir.path().join("jails");
        let mut req = bare_req();
        req.kernel = Some(kernel.clone());
        let mut ctx = bare_ctx();
        ctx.workspace = dir.path().to_path_buf();
        ctx.disk = disk.clone();
        ctx.log_path = dir.path().join("vm.log");
        let procs = dir.path().join("cgroup.procs");
        fs::write(&procs, "").unwrap();
        ctx.cgroup = Some(dir.path().to_path_buf());
        let jail = cfg
            .jailer
            .chroot_base_dir
            .join("false")
            .join(ctx.id.to_string())
            .join("root");
        fs::create_dir_all(jail.join("dev/net")).unwrap();
        fs::write(jail.join("dev/net/tun"), "").unwrap();
        fs::hard_link(&kernel, jail.join("vmlinux")).unwrap();
        fs::hard_link(&disk, jail.join("rootfs")).unwrap();

        assert!(FirecrackerBackend.launch(&cfg, &req, &ctx).await.is_err());
        // The jailer, and so the Firecracker it execs, started in the cgroup.
        assert_eq!(fs::read_to_string(&procs).unwrap(), "0");
        assert_eq!(fs::read_to_string(&disk).unwrap(), "disk");
        assert_eq!(fs::read_to_string(&kernel).unwrap(), "kernel");
        assert!(jail.join("rootfs").exists(), "an existing jail is kept");
        assert!(!jail.join("dev").exists());
    }

    #[test]
    fn rate_limiter_omitted_when_unset() {
        assert!(fc_rate_limiter(None, None).is_none());
        assert!(fc_rate_limiter(Some(0), Some(0)).is_none());
    }

    #[test]
    fn rate_limiter_bandwidth_bytes_per_sec() {
        let rl = fc_rate_limiter(Some(8), None).unwrap();
        // 8 Mbit/s = 1_000_000 bytes/s
        assert_eq!(rl["bandwidth"]["size"], 1_000_000);
        assert_eq!(rl["bandwidth"]["refill_time"], 1000);
        assert!(rl.get("ops").is_none());
    }

    #[test]
    fn rate_limiter_ops_and_bandwidth_combined() {
        let rl = fc_rate_limiter(Some(1), Some(100)).unwrap();
        assert!(rl.get("bandwidth").is_some());
        assert_eq!(rl["ops"]["size"], 100);
    }

    #[test]
    fn config_json_embeds_net_and_blk_limiters() {
        let mut req = bare_req();
        req.net_mbit_limit = Some(100);
        req.net_pps_limit = Some(50_000);
        req.blk_mbit_limit = Some(200);
        req.blk_ops_limit = Some(10_000);
        let mut ctx = bare_ctx();
        ctx.network.spec = NetworkSpec::Tap {
            tap_name: Some("tap0".into()),
            bridge: None,
            mac: Some("06:00:00:00:00:01".into()),
            netns: false,
            direct: None,
            extra: vec![],
            vnet: None,
        };
        let paths = ResourcePaths {
            kernel: PathBuf::from("/vmlinux"),
            rootfs: PathBuf::from("/rootfs"),
            seed: None,
            shares: vec![],
            vsock_uds: None,
        };
        let cfg = config_json(&req, &ctx, &paths, false).unwrap();
        let drives = cfg["drives"].as_array().unwrap();
        assert!(drives[0].get("rate_limiter").is_some());
        assert_eq!(drives[0]["rate_limiter"]["bandwidth"]["size"], 25_000_000);
        let ifaces = cfg["network-interfaces"].as_array().unwrap();
        assert_eq!(ifaces[0]["rate_limiter"]["ops"]["size"], 50_000);
    }

    #[test]
    fn config_json_attaches_multus_extra_nics() {
        let req = bare_req();
        let mut ctx = bare_ctx();
        ctx.network.spec = NetworkSpec::Tap {
            tap_name: Some("tap0".into()),
            bridge: Some("br0".into()),
            mac: Some("02:00:00:00:00:01".into()),
            netns: false,
            direct: None,
            extra: vec![fluxvm_core::model::ExtraNic {
                bridge: "br1".into(),
                mac: Some("02:00:00:00:00:02".into()),
                tap_name: Some("tap1".into()),
                direct: None,
            }],
            vnet: None,
        };
        let paths = ResourcePaths {
            kernel: PathBuf::from("/vmlinux"),
            rootfs: PathBuf::from("/rootfs"),
            seed: None,
            shares: vec![],
            vsock_uds: None,
        };
        let cfg = config_json(&req, &ctx, &paths, false).unwrap();
        let ifaces = cfg["network-interfaces"].as_array().unwrap();
        assert_eq!(ifaces.len(), 2);
        assert_eq!(ifaces[0]["iface_id"], "eth0");
        assert_eq!(ifaces[0]["host_dev_name"], "tap0");
        assert_eq!(ifaces[1]["iface_id"], "eth1");
        assert_eq!(ifaces[1]["host_dev_name"], "tap1");
        assert_eq!(ifaces[1]["guest_mac"], "02:00:00:00:00:02");
    }

    #[test]
    fn config_json_embeds_cpu_template() {
        let mut req = bare_req();
        req.cpu_template = Some("T2".into());
        let ctx = bare_ctx();
        let paths = ResourcePaths {
            kernel: PathBuf::from("/vmlinux"),
            rootfs: PathBuf::from("/rootfs"),
            seed: None,
            shares: vec![],
            vsock_uds: None,
        };
        let cfg = config_json(&req, &ctx, &paths, false).unwrap();
        assert_eq!(cfg["machine-config"]["cpu_template"], "T2");
    }

    #[test]
    fn jailed_default_boot_args_disable_serial() {
        let req = bare_req();
        let ctx = bare_ctx();
        let paths = ResourcePaths {
            kernel: PathBuf::from("/vmlinux"),
            rootfs: PathBuf::from("/rootfs"),
            seed: None,
            shares: vec![],
            vsock_uds: None,
        };
        let cfg = config_json(&req, &ctx, &paths, true).unwrap();
        let args = cfg["boot-source"]["boot_args"].as_str().unwrap();
        assert!(args.contains("8250.nr_uarts=0"));
        assert!(!args.contains("console=ttyS0"));
    }

    #[test]
    fn config_json_refuses_a_tap_that_can_only_be_attached_by_fd() {
        let req = bare_req();
        let mut ctx = bare_ctx();
        ctx.network.spec = NetworkSpec::Tap {
            tap_name: Some("tap0".into()),
            bridge: None,
            mac: Some("02:00:00:00:00:01".into()),
            netns: false,
            direct: Some(fluxvm_core::model::DirectSpec {
                outer: "eth0".into(),
                netns_path: Some("/run/netns/fvcni-abc".into()),
                mode: fluxvm_core::model::DirectMode::PeerVeth,
                guest_ips: vec![],
            }),
            extra: vec![],
            vnet: None,
        };
        ctx.network.tap_fd = Some(9);
        let paths = ResourcePaths {
            kernel: PathBuf::from("/vmlinux"),
            rootfs: PathBuf::from("/rootfs"),
            seed: None,
            shares: vec![],
            vsock_uds: None,
        };
        let err = config_json(&req, &ctx, &paths, false).unwrap_err();
        assert!(format!("{err:#}").contains("by fd"), "{err:#}");
    }

    #[test]
    fn config_json_attaches_share_drives_after_root_and_seed() {
        let mut req = bare_req();
        req.shared_folders = vec![
            fluxvm_core::model::SharedFolder {
                host_path: "/srv/a".into(),
                guest_path: "/mnt/a".into(),
                read_only: false,
            },
            fluxvm_core::model::SharedFolder {
                host_path: "/srv/b".into(),
                guest_path: "/mnt/b".into(),
                read_only: true,
            },
        ];
        let ctx = bare_ctx();
        let paths = ResourcePaths {
            kernel: PathBuf::from("/vmlinux"),
            rootfs: PathBuf::from("/rootfs"),
            seed: Some(PathBuf::from("/seed")),
            shares: vec![
                ("share0".into(), PathBuf::from("/share0.ext4")),
                ("share1".into(), PathBuf::from("/share1.ext4")),
            ],
            vsock_uds: None,
        };
        let cfg = config_json(&req, &ctx, &paths, false).unwrap();
        let drives = cfg["drives"].as_array().unwrap();
        assert_eq!(drives.len(), 4);
        assert_eq!(drives[0]["drive_id"], "rootfs");
        assert_eq!(drives[1]["drive_id"], "seed");
        assert_eq!(drives[2]["drive_id"], "share0");
        assert_eq!(drives[2]["path_on_host"], "/share0.ext4");
        assert_eq!(drives[2]["is_read_only"], false);
        assert_eq!(drives[3]["drive_id"], "share1");
        assert_eq!(drives[3]["is_read_only"], true);
    }
}
