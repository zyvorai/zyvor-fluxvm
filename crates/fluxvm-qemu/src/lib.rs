// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

pub mod arch;
pub mod block;
mod confidential;
pub mod crash_watch;
pub mod diagnostics;
pub mod disks;
pub mod hibernate;
pub mod hot_remove;
pub mod numa;
mod qmp;
pub use qmp::GuestMemoryStats;
pub mod receiver;
pub mod topology;
mod vmstate;

/// Hot-add by control socket, for the live test of removal.
#[doc(hidden)]
pub use qmp::{hotplug_cpu as hotplug_cpu_at, hotplug_memory as hotplug_memory_at};

pub use confidential::{
    ControlPlaneSnpProvider, ControlPlaneTdxProvider, SnpLaunchProvider, TdxLaunchProvider,
    apply_confidential_args, confidential_args_for,
};

use anyhow::{Context, Result};
use async_trait::async_trait;
use fluxvm_core::{
    backend::{LaunchContext, LaunchResult, VmBackend, path_arg},
    config::Config,
    model::{BackendKind, CreateVmRequest, NetworkSpec, VmRecord},
    process::spawn_swtpm,
    virtiofs::{spawn_virtiofsd_instances, spawn_virtiofsd_one, terminate_virtiofsd_pids},
};
use std::path::{Path, PathBuf};
use std::time::Duration;

use arch::GuestArch;

const QMP_TIMEOUT: Duration = Duration::from_secs(10);
/// A just-spawned QEMU may take a while to open its QMP socket.
const QMP_BOOT_TIMEOUT: Duration = Duration::from_secs(30);
/// `savevm` writes guest RAM+device state into the qcow2 — can take well over
/// 10s on multi-GB cloud images, so use a longer budget than other QMP ops.
/// How long a new QEMU may take to answer QMP, which it does once its devices
/// are set up. Generous: preallocating a large guest's memory is part of it.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(120);
/// Same for a launch that first loads a snapshot's memory from disk.
const STARTUP_LOADVM_TIMEOUT: Duration = Duration::from_secs(600);
const QMP_SAVEVM_TIMEOUT: Duration = Duration::from_secs(120);
/// DIMM slots reserved for memory hotplug when `req.max_memory_mib` isn't
/// set. Each `device_add pc-dimm` (one per hotplug-memory call) consumes
/// one slot regardless of its size, so this caps hotplug *calls*, not
/// total addable memory (that's bounded by `maxmem` - `memory_mib`
/// instead) -- 4 is plenty for the incremental hot-adds this is meant for
/// without reserving excessive address space for VMs that never use it.
const DEFAULT_MEMORY_HOTPLUG_SLOTS: u32 = 4;
/// Upper bound this backend will ever pass to `-smp maxcpus=`. Comfortably
/// under QEMU's default limit (255 for i440fx/q35 without extra config)
/// while leaving room for `req.vcpus` itself to approach it.
const MAX_VCPUS_CEILING: u8 = 254;
/// Empty `pcie-root-port` slots reserved at boot for device hotplug (NIC,
/// extra disks). q35's root complex (`pcie.0`) itself refuses `device_add`
/// outright -- found live: "Bus 'pcie.0' does not support hotplugging" --
/// PCIe hotplug only works on a dedicated root port declared up front.
/// Each port holds exactly one device, so this also bounds how many
/// hotplug device_adds a VM can receive before needing a restart. IDs
/// follow the fixed, predictable `hotplug-pcie-0..N` convention (mirrored
/// independently in zyvor-fabricd's hotplug handlers, which target one via
/// `device_add`'s `bus` field, trying each until one's free -- the same
/// out-of-process REST relationship as the `vnc.sock` path convention
/// above, not a Rust dependency, so the convention can't be shared as code).
const HOTPLUG_PCIE_PORTS: u8 = 8;
/// First of the root ports reserved for hot-added virtiofs shares; the ports below it (0..4) are the NICs'
/// (the scheduler caps NIC hotplug at 4). Shares are tried from the top down.
const SHARE_PORTS_START: u8 = 4;

/// First serial port's UNIX socket, relative to the VM workspace.
pub const SERIAL_SOCKET: &str = "serial.sock";

/// QMP unix socket under the short `run_dir` (`sockaddr_un` is ~104 bytes; macOS
/// `Application Support/.../instances/<uuid>/qmp.sock` overflows it).
pub fn qmp_socket_path(cfg: &Config, id: uuid::Uuid) -> PathBuf {
    cfg.run_dir.join("qmp").join(format!("{id}.sock"))
}

/// Live QMP path for a VM: `control_socket` when set (current launches), else the
/// legacy `<workspace>/qmp.sock` for records started before the run_dir move.
pub fn qmp_socket(vm: &VmRecord) -> PathBuf {
    vm.control_socket
        .clone()
        .unwrap_or_else(|| vm.workspace.join("qmp.sock"))
}

/// True when something accepts connections on `socket`, or may: a live QEMU
/// owns it, and neither removing it nor launching over it is safe. A socket
/// file left by a dead process refuses the connection.
pub async fn socket_in_use(socket: &Path) -> bool {
    let connect = tokio::net::UnixStream::connect(socket);
    match tokio::time::timeout(Duration::from_secs(2), connect).await {
        Ok(Ok(_)) | Err(_) => true,
        // A full backlog.
        Ok(Err(e)) => e.kind() == std::io::ErrorKind::WouldBlock,
    }
}

/// Fails unless `vm`'s QEMU answers on its control socket.
pub async fn check_control_socket(vm: &VmRecord) -> Result<()> {
    let socket = qmp_socket(vm);
    std::fs::symlink_metadata(&socket)
        .with_context(|| format!("{QMP_SOCKET_LOST}: {}", socket.display()))?;
    qmp::execute(&socket, "query-status", None, QMP_TIMEOUT)
        .await
        .with_context(|| format!("QEMU does not answer on {}", socket.display()))?;
    Ok(())
}

/// Start of every report of a deleted QMP socket; `reconcile` recognises its own
/// `VmRecord::error` by it.
pub const QMP_SOCKET_LOST: &str = "QEMU control socket is missing";

/// `vm`'s QMP socket path, if the record says its QEMU is up but nothing is at
/// that path. A launch returns only after QMP answered, so the file was deleted
/// later; QEMU keeps listening on the unlinked socket and cannot bind it again.
pub fn missing_qmp_socket(vm: &VmRecord) -> Option<PathBuf> {
    use fluxvm_core::model::VmStatus;
    if vm.backend != BackendKind::Qemu || !matches!(vm.status, VmStatus::Running | VmStatus::Paused)
    {
        return None;
    }
    let socket = qmp_socket(vm);
    // Only "not found": an unprivileged reader's "permission denied" says nothing.
    matches!(std::fs::symlink_metadata(&socket), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        .then_some(socket)
}

/// What to tell the operator about [`missing_qmp_socket`].
pub fn qmp_socket_lost_message(vm: &VmRecord, socket: &Path) -> String {
    format!(
        "{QMP_SOCKET_LOST}: {} was deleted while QEMU was running (a restart of a fluxvm.service \
         without RuntimeDirectoryPreserve=yes does this), so FluxVM cannot control this VM. \
         Power-cycle it: shut the guest down from inside, then `fluxctl start {id}`. \
         `fluxctl restart {id}` also works but powers the guest off without a clean shutdown",
        socket.display(),
        id = vm.id,
    )
}

/// [`qmp_socket`] for a command to a VM: fails at once, saying what to do,
/// instead of retrying a deleted path until the QMP timeout.
pub async fn live_qmp_socket(vm: &VmRecord) -> Result<PathBuf> {
    if let Some(socket) = missing_qmp_socket(vm)
        && let Some(pid) = vm.pid
    {
        if fluxvm_core::process::process_alive(pid).await {
            anyhow::bail!(qmp_socket_lost_message(vm, &socket));
        }
        anyhow::bail!("the QEMU process of VM {} is no longer running", vm.id);
    }
    Ok(qmp_socket(vm))
}

pub struct QemuBackend;

/// One `virtiofsd` instance's device-facing identity, resolved before QEMU
/// itself is built/launched — `(tag, socket_path)`, index-ordered with
/// `req.shared_folders` (`tag` is always `"fs{index}"`).
pub type VirtiofsSocket = (String, PathBuf);

/// The `-device` value for one validated `vfio_devices` entry.
fn vfio_device_arg(dev: &str) -> String {
    let dev = dev.trim().to_ascii_lowercase();
    if fluxvm_core::mdev::valid_mdev_uuid(&dev) {
        format!("vfio-pci,sysfsdev=/sys/bus/mdev/devices/{dev}")
    } else {
        format!("vfio-pci,host={dev}")
    }
}

pub fn build_args(
    cfg: &Config,
    req: &CreateVmRequest,
    ctx: &LaunchContext,
    virtiofs_sockets: &[VirtiofsSocket],
) -> Result<Vec<String>> {
    let arch = GuestArch::of(&cfg.qemu_binary);
    // `req.firmware` always wins over the host-wide `cfg.qemu_ovmf_code`
    // default when both are set -- same "per-request overrides config
    // default" convention `cloud_hypervisor_firmware` already has on the
    // Cloud Hypervisor backend.
    let effective_firmware = arch::firmware_code(cfg, req);
    if arch == GuestArch::Aarch64 && effective_firmware.is_none() && req.kernel.is_none() {
        anyhow::bail!(
            "arm64 has no BIOS: install AAVMF (Debian/Ubuntu `qemu-efi-aarch64`, Fedora `edk2-aarch64`), set qemu_ovmf_code, or give a kernel"
        );
    }
    // A `StorageBackend::Nbd` disk isn't opened as a local file at all — it's
    // attached via QEMU's native nbd: block client against the qemu-nbd
    // export this VM owns. Every other storage backend (including the
    // Default qcow2 overlay) opens `ctx.disk` directly, just with a format
    // that varies by backend (see `fluxvm_image::storage::disk_format`).
    let mut root_args = disks::root_args(
        &ctx.disk,
        &ctx.disk_format,
        ctx.nbd_export.as_deref(),
        req.root_disk_io.as_ref(),
    )?;
    if qcow2_may_share_vm_state(&ctx.disk) {
        disks::lazy_refcounts(&mut root_args);
    }
    let has_data_disks = !disks::data_disks(&ctx.workspace).is_empty();
    let root_device = if has_data_disks {
        disks::boot_from_root(&mut root_args)
    } else {
        vec![]
    };
    let disk_ports = req.disk_hotplug_ports.unwrap_or(0);
    if disk_ports > disks::MAX_DISK_HOTPLUG_PORTS {
        anyhow::bail!(
            "disk_hotplug_ports must be at most {}",
            disks::MAX_DISK_HOTPLUG_PORTS
        );
    }
    // Reserve hotplug headroom by default so `device_add` (CPU) and
    // `device_add pc-dimm` (memory) have somewhere to land -- found live:
    // with a bare `-smp N`/`-m N`, `query-hotpluggable-cpus` reports zero
    // unrealized slots (hotplug-cpu silently added 0 vCPUs, HTTP 200) and
    // DIMM hotplug fails outright ("no slots where allocated"). Declaring
    // extra `maxcpus`/`maxmem` address space here doesn't reserve real
    // RAM or spin up real vCPU threads up front -- only `req.vcpus` and
    // `req.memory_mib` are actually allocated at boot -- so this is cheap
    // even for VMs that never hotplug.
    let max_vcpus = req
        .max_vcpus
        .unwrap_or_else(|| req.vcpus.saturating_mul(2))
        .max(req.vcpus)
        .min(MAX_VCPUS_CEILING);
    // `virt` has no vCPU hotplug, so QEMU refuses any headroom.
    let max_vcpus = match arch {
        GuestArch::Aarch64 => req.vcpus,
        GuestArch::X86_64 => max_vcpus,
    };
    let max_memory_mib = req.max_memory_mib.unwrap_or_else(|| {
        req.memory_mib
            .saturating_mul(2)
            .max(req.memory_mib.saturating_add(2048))
    });
    // `smm=on` is required for OVMF's SMM-based UEFI variable service --
    // needed for any pflash/OVMF boot, not only when Secure Boot
    // enforcement itself is on, matching the standard modern QEMU+OVMF+q35
    // invocation (the same shape libvirt itself generates).
    // Saved state loads only into the machine it was taken on.
    let snapshot_machine = match (&ctx.machine_type, &req.loadvm_tag) {
        (None, Some(tag)) => topology::load(&ctx.workspace, tag)?.and_then(|t| t.machine),
        _ => None,
    };
    let machine_type = ctx
        .machine_type
        .as_deref()
        .or(snapshot_machine.as_deref())
        .unwrap_or_else(|| arch.machine());
    if !is_machine_type_name(machine_type) {
        anyhow::bail!("invalid QEMU machine type {machine_type:?}");
    }
    let machine = arch.machine_arg(machine_type, effective_firmware.is_some());
    let mut a = vec![
        "-enable-kvm".into(),
        "-machine".into(),
        machine,
        "-cpu".into(),
        "host".into(),
        "-smp".into(),
        format!("cpus={},maxcpus={}", req.vcpus, max_vcpus),
        "-m".into(),
        format!(
            "{}M,slots={},maxmem={}M",
            req.memory_mib, DEFAULT_MEMORY_HOTPLUG_SLOTS, max_memory_mib
        ),
        "-nodefaults".into(),
        "-display".into(),
        "none".into(),
        // `-nodefaults` also drops QEMU's implicit default VGA card, so
        // without an explicit one here the guest has no graphics device
        // at all -- VNC is still a valid display *server*, but with
        // nothing in the guest to render, every frame is solid black
        // regardless of what's running inside (BIOS splash, GRUB, a
        // fully booted desktop, all equally invisible): see
        // `GuestArch::display_args`, appended below.
        // Fixed, well-known path within this VM's own workspace — no port
        // allocation, no collision bookkeeping needed. Consumers (e.g.
        // zyvor-fabric's VNC proxy) derive the same path themselves from
        // `VmRecord::workspace`, already exposed via the REST API.
        "-vnc".into(),
        format!("unix:{}", path_arg(&ctx.workspace.join("vnc.sock"))),
        // Serial on a UNIX socket (`fluxctl serial`, `GET /v1/vms/{id}/serial`)
        // that also tees into the console log `GET /v1/vms/{id}/logs` reads.
        "-chardev".into(),
        format!(
            "socket,id=serial0,path={},server=on,wait=off,logfile={},logappend=on",
            path_arg(&ctx.workspace.join(SERIAL_SOCKET)),
            path_arg(&ctx.log_path)
        ),
        "-serial".into(),
        "chardev:serial0".into(),
    ];
    a.extend(arch.display_args());
    a.extend(root_args);
    if let Some(fw) = &effective_firmware {
        // `virt`'s flash is plain pflash; the `secure` property is for x86 SMM.
        if arch == GuestArch::X86_64 {
            a.extend([
                "-global".into(),
                "driver=cfi.pflash01,property=secure,value=on".into(),
            ]);
        }
        // Split code/vars pflash: `unit=0` (read-only, admin-provided
        // OVMF_CODE.fd) + `unit=1` (writable, this VM's own per-workspace
        // copy of `cfg.qemu_ovmf_vars_template` -- copied by `launch()`
        // before this function runs, never written here). `secure=on` on
        // cfi.pflash01 enables the flash variant OVMF's variable service
        // needs; it doesn't by itself force Secure Boot enforcement, which
        // is controlled entirely by the vars store's own enrolled-key
        // content -- safe/recommended to set for any OVMF boot, not only
        // when `req.secure_boot` is set.
        a.extend([
            "-drive".into(),
            format!(
                "if=pflash,format=raw,unit=0,readonly=on,file={}",
                path_arg(fw)
            ),
            "-drive".into(),
            format!(
                "if=pflash,format=raw,unit=1,file={}",
                path_arg(&ctx.workspace.join("ovmf_vars.fd"))
            ),
        ]);
    }
    for i in 0..HOTPLUG_PCIE_PORTS {
        a.extend([
            "-device".into(),
            format!(
                "pcie-root-port,id=hotplug-pcie-{i},bus=pcie.0,chassis={},slot={i}",
                i + 1
            ),
        ]);
    }
    a.extend(disks::disk_port_args(
        disk_ports,
        HOTPLUG_PCIE_PORTS + 1,
        HOTPLUG_PCIE_PORTS,
    ));
    // A virtio-scsi controller for disk hotplug with bus="scsi" -- unlike
    // the PCIe root ports above (one device per port), a single
    // virtio-scsi-pci controller can host many hot-added scsi-hd devices
    // on its own "scsi0.0" bus, so one is enough. q35 has no built-in
    // SCSI controller (unlike IDE -- see zyvor-fabricd's hotplug_disk,
    // which targets the ich9-ahci controller's existing empty ide.0..5
    // ports directly, no boot-time device needed for that path).
    a.extend([
        "-device".into(),
        "virtio-scsi-pci,id=scsi0,bus=pcie.0".into(),
    ]);
    if let Some(balloon) = &req.balloon {
        req.validate_balloon()?;
        let on_off = |b: bool| if b { "on" } else { "off" };
        a.extend([
            "-device".into(),
            format!(
                "virtio-balloon-pci,id=balloon0,bus=pcie.0,deflate-on-oom={},free-page-reporting={}",
                on_off(balloon.deflate_on_oom),
                on_off(balloon.free_page_reporting)
            ),
        ]);
    }

    a.extend(crash_watch::args(cfg, ctx.id, req.on_crash));

    a.extend(disks::boot_args(&ctx.workspace));
    a.extend(disks::cdrom_args(arch, &req.cdroms));

    if let Some(seed) = &ctx.seed_disk {
        // An explicit root drive owns the `virtio0` id an unindexed
        // `if=virtio` seed would also take.
        let index = if has_data_disks || disks::root_is_split(req.root_disk_io.as_ref()) {
            ",index=1"
        } else {
            ""
        };
        a.extend([
            "-drive".into(),
            format!(
                "file={},if=virtio,format=raw,readonly=on{index}",
                path_arg(seed)
            ),
        ]);
    }

    // virtiofs requires the guest's RAM to be backed by shared memory, not
    // QEMU's default anonymous allocation — `vhost-user-fs-pci` otherwise
    // fails to attach. `-m` above still sets the *size*; this object is
    // what makes the *backing* shareable with the virtiofsd process(es).
    // vhost-user-blk data disks need the same shareable backing.
    let shared_memory =
        !virtiofs_sockets.is_empty() || req.shared_memory || disks::has_vhost_user(&ctx.workspace);
    let numa_plan = numa::plan(req);
    if !numa_plan.is_empty() {
        req.validate_numa()?;
        let backing = if shared_memory {
            numa::MemoryBacking::Shared
        } else if req.hugepages == Some(true) {
            numa::MemoryBacking::Hugepages
        } else {
            numa::MemoryBacking::Ram
        };
        a.extend(numa::args(&numa_plan, backing, req.vcpus, max_vcpus));
    } else if shared_memory {
        a.extend([
            "-object".into(),
            format!(
                "memory-backend-memfd,id=mem,size={}M,share=on",
                req.memory_mib
            ),
        ]);
        a.extend(["-numa".into(), "node,memdev=mem".into()]);
    } else if req.hugepages == Some(true) {
        a.extend([
            "-object".into(),
            format!(
                "memory-backend-file,id=hp_mem,size={}M,mem-path=/dev/hugepages,share=on,prealloc=on",
                req.memory_mib
            ),
        ]);
        a.extend(["-numa".into(), "node,memdev=hp_mem".into()]);
    } else if req.cpuset.is_some() {
        a.extend(["-numa".into(), "node,nodeid=0".into()]);
    }
    if numa_plan.is_empty()
        && let Some(cpus) = &req.cpuset
    {
        a.extend(["-numa".into(), format!("cpu={cpus},node=0")]);
    }
    a.extend(virtio_mem_args(cfg, req, max_memory_mib, shared_memory));
    req.validate_vfio_devices()?;
    for dev in &req.vfio_devices {
        a.extend(["-device".into(), vfio_device_arg(dev)]);
    }
    for (i, (tag, socket)) in virtiofs_sockets.iter().enumerate() {
        a.extend([
            "-chardev".into(),
            format!("socket,id=vfsock{i},path={}", path_arg(socket)),
        ]);
        a.extend([
            "-device".into(),
            format!("vhost-user-fs-pci,queue-size=1024,chardev=vfsock{i},tag={tag}"),
        ]);
    }

    match &ctx.network.spec {
        NetworkSpec::None => {}
        NetworkSpec::User { forwards } => {
            let mut netdev = "user,id=net0".to_string();
            // Bind to all interfaces unless the forward names an address: these forwards
            // exist so a caller outside the host (e.g. SSH from a laptop) can reach the
            // guest -- 127.0.0.1 would make every exposed port reachable only from
            // processes already on the host. Forwards that are only the control path
            // (`fluxctl up`'s SSH) name 127.0.0.1 explicitly.
            for f in forwards {
                // `host_addr` is parsed as an IP, so it cannot smuggle extra QEMU options.
                let addr = f.listen_addr().map_err(|e| anyhow::anyhow!(e))?;
                netdev.push_str(&format!(
                    ",hostfwd={}:{}:{}-:{}",
                    f.protocol, addr, f.host_port, f.guest_port
                ));
            }
            a.extend([
                "-netdev".into(),
                netdev,
                "-device".into(),
                "virtio-net-pci,netdev=net0".into(),
            ]);
        }
        NetworkSpec::Tap {
            tap_name,
            mac,
            extra,
            ..
        } => {
            if let Some(tap) = tap_name {
                let bus = if extra.is_empty() {
                    String::new()
                } else {
                    ",bus=hotplug-pcie-0".into()
                };
                // A tap in a foreign netns (bridge-less direct attach) cannot
                // be opened by name from the VMM's namespace, so the daemon
                // hands over an already-open fd instead.
                let netdev = match ctx.network.tap_fd {
                    Some(fd) => format!("tap,id=net0,fd={fd}"),
                    None => format!("tap,id=net0,ifname={tap},script=no,downscript=no"),
                };
                a.extend(["-netdev".into(), netdev]);
                let dev = match mac {
                    Some(m) => format!("virtio-net-pci,netdev=net0,mac={m}{bus}"),
                    None => format!("virtio-net-pci,netdev=net0{bus}"),
                };
                a.extend(["-device".into(), dev]);
            }
            for (i, nic) in extra.iter().enumerate() {
                let Some(tap) = &nic.tap_name else {
                    continue;
                };
                let id = i + 1;
                let mut dev =
                    format!("virtio-net-pci,netdev=net{id},id=nic{id},bus=hotplug-pcie-{id}");
                if let Some(m) = &nic.mac {
                    dev.push_str(&format!(",mac={m}"));
                }
                // A netns VMM can't see host-bridge taps; it inherits an fd for each.
                let netdev = match ctx.network.extra_tap_fds.get(i).copied().flatten() {
                    Some(fd) => format!("tap,id=net{id},fd={fd}"),
                    None => format!("tap,id=net{id},ifname={tap},script=no,downscript=no"),
                };
                a.extend(["-netdev".into(), netdev, "-device".into(), dev]);
            }
        }
        NetworkSpec::Macvtap { mac, .. } => {
            let fd = ctx
                .network
                .tap_fd
                .context("macvtap network was not prepared")?;
            a.extend(["-netdev".into(), format!("tap,id=net0,fd={fd}")]);
            let dev = mac
                .as_ref()
                .map(|m| format!("virtio-net-pci,netdev=net0,mac={m}"))
                .unwrap_or_else(|| "virtio-net-pci,netdev=net0".into());
            a.extend(["-device".into(), dev]);
        }
    }

    if req.agent.as_ref().is_some_and(|a| a.enabled)
        && let Some(cid) = ctx.guest_cid
    {
        a.extend(["-device".into(), format!("vhost-vsock-pci,guest-cid={cid}")]);
    }

    if req.qga.as_ref().is_some_and(|q| q.enabled) {
        let qga = ctx.workspace.join("qga.sock");
        a.extend([
            "-chardev".into(),
            format!("socket,path={},server=on,wait=off,id=qga0", path_arg(&qga)),
            "-device".into(),
            "virtio-serial-pci,id=virtio-serial0".into(),
            "-device".into(),
            "virtserialport,bus=virtio-serial0.0,chardev=qga0,name=org.qemu.guest_agent.0".into(),
        ]);
    }

    if req.tpm.unwrap_or(false) {
        // `launch()` spawns the `swtpm` sidecar listening on this exact
        // socket path before build_args ever runs -- see spawn_swtpm.
        // `tpm-crb` (not the older `tpm-tis`) is the modern-recommended
        // device for q35/UEFI guests.
        a.extend([
            "-chardev".into(),
            format!(
                "socket,id=chrtpm,path={}",
                path_arg(&ctx.workspace.join("swtpm.sock"))
            ),
            "-tpmdev".into(),
            "emulator,id=tpm0,chardev=chrtpm".into(),
            "-device".into(),
            format!("{},tpmdev=tpm0", arch.tpm_device()),
        ]);
    }

    // An OCI microVM is one boot of one process: a panic (`panic=-1`) must end it, not loop.
    if req.apple.as_ref().is_some_and(|a| a.init_config.is_some()) {
        a.push("-no-reboot".into());
    }

    if let Some(kernel) = &req.kernel {
        a.extend(["-kernel".into(), path_arg(kernel)]);
        if let Some(initrd) = &req.initrd {
            a.extend(["-initrd".into(), path_arg(initrd)]);
        }
        if let Some(kargs) = &req.kernel_args {
            a.extend(["-append".into(), kargs.clone()]);
        }
    }

    let qmp = qmp_socket_path(cfg, ctx.id);
    if let Some(parent) = qmp.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating QMP socket dir {}", parent.display()))?;
    }
    a.extend([
        "-qmp".into(),
        format!("unix:{},server=on,wait=off", qmp.display()),
    ]);
    if req.security_profile.is_confidential() {
        if !req.extra_args.is_empty() {
            anyhow::bail!(
                "security_profile {} rejects extra_args; confidential launch args come only from the QEMU SNP/TDX provider",
                req.security_profile.as_str()
            );
        }
        if let Some(launch) = confidential_args_for(req.security_profile)? {
            apply_confidential_args(&mut a, &launch)?;
        }
    } else {
        a.extend(req.extra_args.clone());
    }
    // Restores CPU/memory/device state from an existing internal snapshot
    // on this VM's own disk instead of a normal cold boot -- see
    // CreateVmRequest.loadvm_tag's doc comment for why this is a one-shot
    // launch override, never persisted onto the stored request.
    if let Some(tag) = &req.loadvm_tag {
        if let Some(saved) = topology::load(&ctx.workspace, tag)? {
            topology::apply(&mut a, &saved);
        }
        a.extend(["-loadvm".into(), tag.clone()]);
    }
    // Last, see `boot_from_root`.
    a.extend(root_device);
    Ok(a)
}

/// The `virtio-mem` device of `qemu_virtio_mem`, sized to the hotplug headroom and empty at boot. Left out where its
/// backing would have to differ (hugepages, pinned NUMA nodes), where the guest's memory cannot change under a device
/// (VFIO) and for confidential guests.
fn virtio_mem_args(
    cfg: &Config,
    req: &CreateVmRequest,
    max_memory_mib: u64,
    shared_memory: bool,
) -> Vec<String> {
    // Whole 128 MiB, the unit Linux adds memory in on x86.
    let size = max_memory_mib.saturating_sub(req.memory_mib) / 128 * 128;
    let unsupported = req.hugepages == Some(true)
        || !req.numa.is_empty()
        || req.numa_node.is_some()
        || !req.vfio_devices.is_empty()
        || req.security_profile.is_confidential();
    if !cfg.qemu_virtio_mem || size == 0 || unsupported {
        return Vec::new();
    }
    let backend = if shared_memory {
        "memory-backend-memfd,share=on"
    } else {
        "memory-backend-ram"
    };
    let id = hot_remove::VIRTIO_MEM_ID;
    vec![
        "-object".into(),
        format!("{backend},id={id}-ram,size={size}M"),
        "-device".into(),
        format!("virtio-mem-pci,id={id},memdev={id}-ram,requested-size=0,bus=pcie.0"),
    ]
}

/// Hot-adds a virtiofs share to a running QEMU VM: starts a `virtiofsd` for `host_path` and plugs a
/// `vhost-user-fs-pci` device on the first free of the top root ports. `index` is the share's index in the
/// VM's `shared_folders` (its tag is `fs{index}`). Returns the `virtiofsd` pid, which the caller records
/// so stop/delete reaps it. On failure the `virtiofsd` is killed.
pub async fn hotplug_virtiofs(
    cfg: &Config,
    vm: &VmRecord,
    host_path: &Path,
    index: usize,
) -> Result<u32> {
    let tag = format!("fs{index}");
    let qmp_socket = live_qmp_socket(vm).await?;
    let mut last_err = None;
    for port in (SHARE_PORTS_START..HOTPLUG_PCIE_PORTS).rev() {
        // A `virtiofsd` serves exactly one vhost-user connection and exits when it drops, so a failed
        // attempt (port already taken) must not reuse it: start a fresh one per port.
        let (pid, socket) = spawn_virtiofsd_one(cfg, &vm.workspace, index, host_path).await?;
        match qmp::hotplug_virtiofs(&qmp_socket, index, &socket, &tag, port, QMP_TIMEOUT).await {
            Ok(()) => return Ok(pid),
            Err(e) => {
                terminate_virtiofsd_pids(&[pid]);
                last_err = Some(e);
            }
        }
    }
    Err(last_err
        .unwrap_or_else(|| anyhow::anyhow!("no PCIe root port reserved for virtiofs shares")))
    .context(format!(
        "hot-adding virtiofs share {tag} (no free root port, or the VM has no shareable memory)"
    ))
}

fn kill_pids(pids: &[u32]) {
    terminate_virtiofsd_pids(pids);
}

/// Waits until the QEMU in `child` answers a QMP command, which its main loop
/// does only after every device and port forward was set up (and after
/// `-loadvm`). `child` is gone on every `Err` return.
async fn wait_for_qemu(
    child: &mut tokio::process::Child,
    qmp_sock: &Path,
    log: &Path,
    log_start: u64,
    timeout: Duration,
) -> Result<()> {
    let ready = async {
        qmp::execute(qmp_sock, "query-status", None, timeout).await?;
        Ok(())
    };
    fluxvm_core::process::wait_for_vmm(child, "QEMU", ready, log, log_start, timeout).await
}

#[async_trait]
impl VmBackend for QemuBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Qemu
    }

    async fn launch(
        &self,
        cfg: &Config,
        req: &CreateVmRequest,
        ctx: &LaunchContext,
    ) -> Result<LaunchResult> {
        let qmp = qmp_socket_path(cfg, ctx.id);
        // First of all: the sidecars and QEMU itself replace the sockets of
        // this VM, and a second QEMU removes them again when it exits.
        if socket_in_use(&qmp).await {
            ctx.network.close_launch_fds();
            anyhow::bail!(
                "a QEMU is already listening on {}; not launching a second one",
                qmp.display()
            );
        }
        let (mut virtiofsd_pids, virtiofs_sockets) =
            match spawn_virtiofsd_instances(cfg, req, ctx).await {
                Ok(v) => v,
                Err(e) => {
                    ctx.network.close_launch_fds();
                    return Err(e);
                }
            };
        // vhost-user-blk daemons ride along with the virtiofsd pids: both are
        // per-boot sidecars stop and delete terminate.
        match disks::spawn_vhost_user_all(cfg, &ctx.workspace).await {
            Ok(pids) => virtiofsd_pids.extend(pids),
            Err(e) => {
                kill_pids(&virtiofsd_pids);
                ctx.network.close_launch_fds();
                return Err(e);
            }
        }

        let effective_firmware = arch::firmware_code(cfg, req);
        let vars_template = arch::firmware_vars_template(cfg);
        if req.secure_boot.unwrap_or(false) {
            // `virt` without a secure world leaves the variable store writable by the guest.
            if GuestArch::of(&cfg.qemu_binary) == GuestArch::Aarch64 {
                kill_pids(&virtiofsd_pids);
                ctx.network.close_launch_fds();
                anyhow::bail!("secure_boot is not supported for arm64 QEMU VMs");
            }
            if effective_firmware.is_none() {
                kill_pids(&virtiofsd_pids);
                ctx.network.close_launch_fds();
                anyhow::bail!(
                    "secure_boot requires UEFI firmware (req.firmware, or Config::qemu_ovmf_code as a host default)"
                );
            }
            if cfg.qemu_ovmf_vars_template.is_none() {
                kill_pids(&virtiofsd_pids);
                ctx.network.close_launch_fds();
                anyhow::bail!(
                    "secure_boot requires Config::qemu_ovmf_vars_template (a vars store with enrolled UEFI CA keys) to be configured"
                );
            }
        }
        // First launch of this VM id: seed its own per-workspace vars
        // copy from the admin-provided template. A later `start` after
        // `stop` reuses the same workspace/id and must NOT re-copy, so
        // enrolled keys / boot order set inside the guest survive --
        // exactly like the disk file itself.
        if effective_firmware.is_some() {
            let vars_path = ctx.workspace.join("ovmf_vars.fd");
            if !vars_path.exists() {
                let Some(template) = &vars_template else {
                    kill_pids(&virtiofsd_pids);
                    ctx.network.close_launch_fds();
                    anyhow::bail!(
                        "firmware is set but Config::qemu_ovmf_vars_template is not configured -- see docs/secure-boot-tpm.md"
                    );
                };
                if let Err(e) = tokio::fs::copy(template, &vars_path)
                    .await
                    .context("copying OVMF vars template")
                {
                    kill_pids(&virtiofsd_pids);
                    ctx.network.close_launch_fds();
                    return Err(e);
                }
            }
        }

        let swtpm_pid = if req.tpm.unwrap_or(false) {
            match spawn_swtpm(cfg, ctx).await {
                Ok(pid) => Some(pid),
                Err(e) => {
                    kill_pids(&virtiofsd_pids);
                    ctx.network.close_launch_fds();
                    return Err(e);
                }
            }
        } else {
            None
        };
        let sidecar_pids: Vec<u32> = virtiofsd_pids.iter().copied().chain(swtpm_pid).collect();

        let args = build_args(cfg, req, ctx, &virtiofs_sockets)?;
        reset_balloon_target(&ctx.workspace);
        // A socket left by an earlier run must not be what answers below.
        let _ = std::fs::remove_file(&qmp);
        let log_start = fluxvm_core::process::log_len(&ctx.log_path);
        let spawned = fluxvm_core::process::spawn_vmm(
            &cfg.qemu_binary,
            &args,
            &ctx.log_path,
            ctx.network.netns.as_deref(),
            ctx.cgroup.as_deref(),
        )
        .await;
        // The child inherits the tap fds across exec (or spawn failed and
        // there's nothing to inherit); either way the parent's copies are done.
        ctx.network.close_launch_fds();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                kill_pids(&sidecar_pids);
                return Err(e);
            }
        };
        let Some(pid) = child.id() else {
            kill_pids(&sidecar_pids);
            anyhow::bail!("QEMU exited before PID was available");
        };
        let timeout = if req.loadvm_tag.is_some() {
            STARTUP_LOADVM_TIMEOUT
        } else {
            STARTUP_TIMEOUT
        };
        if let Err(e) = wait_for_qemu(&mut child, &qmp, &ctx.log_path, log_start, timeout).await {
            kill_pids(&sidecar_pids);
            if !socket_in_use(&qmp).await {
                let _ = std::fs::remove_file(&qmp);
            }
            return Err(e);
        }
        // QEMU is up, so its sockets exist. The VNC display has no password: who may connect is who may write the socket.
        for name in ["vnc.sock", SERIAL_SOCKET] {
            let socket = ctx.workspace.join(name);
            if let Err(e) = fluxvm_core::private_fs::restrict_socket(&socket) {
                tracing::warn!(path = %socket.display(), error = %e, "restricting permissions failed");
            }
        }
        if let Err(e) = fluxvm_core::private_fs::restrict_socket(&qmp) {
            tracing::warn!(path = %qmp.display(), error = %e, "restricting permissions failed");
        }
        if let Err(e) = disks::apply_boot_throttles(
            &qmp,
            &ctx.workspace,
            req.root_disk_io.as_ref(),
            QMP_BOOT_TIMEOUT,
        )
        .await
        {
            kill_pids(&[pid]);
            kill_pids(&sidecar_pids);
            return Err(e.context("applying disk throttles"));
        }
        Ok(LaunchResult {
            pid,
            control_socket: Some(qmp),
            jail_path: None,
            vsock_socket: None,
            virtiofsd_pids,
            swtpm_pid,
        })
    }

    async fn pause(&self, _cfg: &Config, vm: &VmRecord) -> Result<()> {
        qmp::execute(&live_qmp_socket(vm).await?, "stop", None, QMP_TIMEOUT).await?;
        Ok(())
    }

    async fn resume(&self, _cfg: &Config, vm: &VmRecord) -> Result<()> {
        qmp::execute(&live_qmp_socket(vm).await?, "cont", None, QMP_TIMEOUT).await?;
        Ok(())
    }

    async fn graceful_shutdown(&self, _cfg: &Config, vm: &VmRecord) -> Result<()> {
        qmp::execute(
            &live_qmp_socket(vm).await?,
            "system_powerdown",
            None,
            QMP_TIMEOUT,
        )
        .await?;
        Ok(())
    }
}

// ZYVOR_RUNTIME_BOUNDARY_V1: node-local live-migration primitives.
pub async fn migration_start(
    _cfg: &Config,
    vm: &VmRecord,
    request: &fluxvm_core::model::MigrationStartRequest,
) -> Result<fluxvm_core::model::MigrationStatus> {
    qmp::migration_start(&live_qmp_socket(vm).await?, request, QMP_SAVEVM_TIMEOUT).await
}

pub async fn migration_status(
    _cfg: &Config,
    vm: &VmRecord,
) -> Result<fluxvm_core::model::MigrationStatus> {
    qmp::migration_status(&live_qmp_socket(vm).await?, QMP_TIMEOUT).await
}

pub async fn migration_cancel(
    _cfg: &Config,
    vm: &VmRecord,
) -> Result<fluxvm_core::model::MigrationStatus> {
    qmp::migration_cancel(&live_qmp_socket(vm).await?, QMP_TIMEOUT).await
}

pub async fn migration_tune(
    _cfg: &Config,
    vm: &VmRecord,
    req: &fluxvm_core::model::MigrationTuneRequest,
) -> Result<fluxvm_core::model::MigrationStatus> {
    qmp::migration_tune(&live_qmp_socket(vm).await?, req, QMP_TIMEOUT).await
}

pub async fn migration_start_postcopy(
    _cfg: &Config,
    vm: &VmRecord,
) -> Result<fluxvm_core::model::MigrationStatus> {
    qmp::migration_start_postcopy(&live_qmp_socket(vm).await?, QMP_TIMEOUT).await
}

/// `(major, minor)` of `cfg.qemu_binary`, probed once per binary path.
/// `None` when the binary is missing or its banner is unrecognised.
pub fn qemu_version(cfg: &Config) -> Option<(u32, u32)> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    type VersionCache = Mutex<HashMap<String, Option<(u32, u32)>>>;
    static CACHE: OnceLock<VersionCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(v) = cache.lock().ok()?.get(&cfg.qemu_binary) {
        return *v;
    }
    let v = std::process::Command::new(&cfg.qemu_binary)
        .arg("--version")
        .output()
        .ok()
        .and_then(|o| parse_qemu_version(&String::from_utf8_lossy(&o.stdout)));
    cache.lock().ok()?.insert(cfg.qemu_binary.clone(), v);
    v
}

/// Parses `QEMU emulator version 9.2.0 (...)`.
pub fn parse_qemu_version(banner: &str) -> Option<(u32, u32)> {
    let rest = banner.split("version").nth(1)?.trim_start();
    let mut parts = rest
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty());
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some((major, minor))
}

/// A bare machine type name (`q35`, `pc-q35-noble`), nothing QEMU would read
/// as a further `-machine` option.
pub fn is_machine_type_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
}

/// The concrete machine type a running QEMU booted (`pc-q35-10.2` for a VM
/// started with the `q35` alias on QEMU 10.2).
pub async fn running_machine_type(vm: &VmRecord) -> Result<String> {
    let socket = qmp_socket(vm);
    if !socket.exists() {
        anyhow::bail!("{} does not exist", socket.display());
    }
    let v = qmp::execute(
        &socket,
        "qom-get",
        Some(serde_json::json!({"path": "/machine", "property": "type"})),
        Duration::from_secs(2),
    )
    .await?;
    let qom = v
        .as_str()
        .context("qom-get /machine type returned no string")?;
    Ok(qom.strip_suffix("-machine").unwrap_or(qom).to_string())
}

/// Machine types `cfg.qemu_binary` can boot, from `-machine help`.
pub async fn machine_types(cfg: &Config) -> Result<Vec<String>> {
    let out = tokio::process::Command::new(&cfg.qemu_binary)
        .args(["-machine", "help"])
        .output()
        .await
        .with_context(|| format!("running {} -machine help", cfg.qemu_binary))?;
    if !out.status.success() {
        anyhow::bail!(
            "{} -machine help exited with {}",
            cfg.qemu_binary,
            out.status
        );
    }
    Ok(parse_machine_types(&String::from_utf8_lossy(&out.stdout)))
}

fn parse_machine_types(help: &str) -> Vec<String> {
    help.lines()
        .skip_while(|l| !l.starts_with("Supported machines"))
        .skip(1)
        .filter_map(|l| l.split_whitespace().next())
        .map(String::from)
        .collect()
}

/// Hot-add `add_vcpus` vCPUs. Returns the realized vCPU count after adding
/// (bounded by `max_vcpus`'s headroom reserved at launch — see `build_args`).
pub async fn hotplug_cpu(_cfg: &Config, vm: &VmRecord, add_vcpus: u8) -> Result<u8> {
    qmp::hotplug_cpu(&live_qmp_socket(vm).await?, add_vcpus, QMP_TIMEOUT).await
}

/// Hot-add `add_memory_mib` MiB of RAM. Returns the VM's new *total* live
/// memory (boot-time `memory_mib` plus every hot-added DIMM so far), not
/// just what this one call added.
pub async fn hotplug_memory(_cfg: &Config, vm: &VmRecord, add_memory_mib: u64) -> Result<u64> {
    let socket = live_qmp_socket(vm).await?;
    let hotplugged = if hot_remove::virtio_mem(&socket).await?.is_some() {
        hot_remove::grow_virtio_mem(&socket, add_memory_mib).await?;
        qmp::sum_memory_devices_mib(&qmp::query_memory_devices(&socket, QMP_TIMEOUT).await?)
    } else {
        qmp::hotplug_memory(&socket, add_memory_mib, QMP_TIMEOUT).await?
    };
    Ok(vm.request.memory_mib.saturating_add(hotplugged))
}

/// Live guest memory of a QEMU VM: boot memory plus hot-added DIMMs.
pub async fn live_memory_mib(vm: &VmRecord) -> Result<u64> {
    let devices = qmp::query_memory_devices(&live_qmp_socket(vm).await?, QMP_TIMEOUT).await?;
    Ok(vm
        .request
        .memory_mib
        .saturating_add(qmp::sum_memory_devices_mib(&devices)))
}

/// Balloon state of a QEMU VM in the in-tree engine's terms: `target_mib`
/// and `actual_mib` are memory taken away from the guest. Setting
/// `balloon_mib` asks QEMU to leave the guest `memory - balloon_mib`.
pub async fn balloon_control(
    vm: &VmRecord,
    balloon_mib: Option<u64>,
    min_guest_mib: u64,
) -> Result<(u64, u64, u64)> {
    if vm.request.balloon.is_none() {
        anyhow::bail!("this VM was created without a balloon device");
    }
    let sock = live_qmp_socket(vm).await?;
    let memory_mib = live_memory_mib(vm).await?;
    let target = match balloon_mib {
        Some(mib) => {
            let max = memory_mib.saturating_sub(min_guest_mib);
            if mib > max {
                anyhow::bail!(
                    "balloon of {mib} MiB leaves the guest under {min_guest_mib} MiB \
                     (memory {memory_mib} MiB, max balloon {max} MiB)"
                );
            }
            qmp::balloon_set(&sock, (memory_mib - mib) * 1024 * 1024, QMP_TIMEOUT).await?;
            write_balloon_target(&vm.workspace, mib);
            mib
        }
        None => read_balloon_target(&vm.workspace),
    };
    let actual_guest_mib = qmp::query_balloon(&sock, QMP_TIMEOUT).await? / (1024 * 1024);
    Ok((
        memory_mib,
        target,
        memory_mib.saturating_sub(actual_guest_mib),
    ))
}

/// QEMU does not report the requested balloon target, only where the guest
/// is now, so the last target set through FluxVM is kept in the workspace.
fn balloon_target_path(workspace: &Path) -> PathBuf {
    workspace.join("balloon-target-mib")
}

fn write_balloon_target(workspace: &Path, mib: u64) {
    let _ = std::fs::write(balloon_target_path(workspace), mib.to_string());
}

fn read_balloon_target(workspace: &Path) -> u64 {
    std::fs::read_to_string(balloon_target_path(workspace))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

/// Clears the stored balloon target; a freshly launched QEMU starts with
/// the balloon deflated.
pub fn reset_balloon_target(workspace: &Path) {
    let _ = std::fs::remove_file(balloon_target_path(workspace));
}

/// Guest memory statistics of a ballooned QEMU VM (see
/// [`qmp::balloon_guest_stats`]).
pub async fn balloon_guest_stats(vm: &VmRecord) -> Result<Option<GuestMemoryStats>> {
    let Some(spec) = &vm.request.balloon else {
        return Ok(None);
    };
    qmp::balloon_guest_stats(
        &live_qmp_socket(vm).await?,
        spec.stats_interval_secs,
        QMP_TIMEOUT,
    )
    .await
}

/// Hot-add a virtio-net NIC on an already-created TAP. `index` selects
/// `hotplug-pcie-{index}` (0..HOTPLUG_PCIE_PORTS). The caller owns the TAP.
pub async fn hotplug_nic(vm: &VmRecord, tap: &str, mac: Option<&str>, index: u8) -> Result<()> {
    qmp::hotplug_nic(&live_qmp_socket(vm).await?, tap, mac, index, QMP_TIMEOUT).await
}

/// Hot-add (`add`) or hot-remove one user-mode port forward on a running guest.
pub async fn set_hostfwd(
    vm: &VmRecord,
    f: &fluxvm_core::model::PortForward,
    add: bool,
) -> Result<()> {
    let addr = f.listen_addr().map_err(|e| anyhow::anyhow!(e))?;
    let rule = qmp::hostfwd_rule(
        &f.protocol.to_ascii_lowercase(),
        addr,
        f.host_port,
        f.guest_port,
    );
    qmp::hostfwd(&live_qmp_socket(vm).await?, add, &rule, QMP_TIMEOUT).await
}

/// Record every frame on the primary netdev (`net0`), both directions, into the
/// pcap `file` with QEMU's `filter-dump` object `object_id`. This is the only
/// way to see a user-mode (slirp) guest's traffic: it has no host interface.
/// QEMU opens `file` itself, truncating it, and appends until the object is
/// removed; it applies no size limit and no packet filter.
pub async fn netdev_dump_add(
    vm: &VmRecord,
    object_id: &str,
    file: &Path,
    snaplen: u32,
) -> Result<()> {
    qmp::dump_add(
        &live_qmp_socket(vm).await?,
        object_id,
        file,
        snaplen,
        QMP_TIMEOUT,
    )
    .await
}

/// Stop and close a [`netdev_dump_add`] dump. Succeeds if it is already gone.
pub async fn netdev_dump_remove(vm: &VmRecord, object_id: &str) -> Result<()> {
    qmp::dump_remove(&live_qmp_socket(vm).await?, object_id, QMP_TIMEOUT).await
}

/// Hot-remove the extra NIC on `hotplug-pcie-{index}`. The caller removes the TAP.
pub async fn unplug_nic(vm: &VmRecord, index: u8) -> Result<()> {
    qmp::unplug_nic(&live_qmp_socket(vm).await?, index, QMP_TIMEOUT).await
}

/// [`hotplug_nic`] for a TAP the daemon already opened, passed as a descriptor because it lives in
/// another network namespace (a bridge-less direct tap inside a Pod netns). The caller keeps
/// ownership of `tap_fd` and closes its own copy afterwards.
pub async fn hotplug_nic_fd(
    vm: &VmRecord,
    tap_fd: std::os::fd::RawFd,
    mac: Option<&str>,
    index: u8,
) -> Result<()> {
    qmp::hotplug_nic_fd(&live_qmp_socket(vm).await?, tap_fd, mac, index, QMP_TIMEOUT).await
}

/// Pause, save an internal snapshot tagged `name`, then resume if the VM was
/// running. Pairs with `-loadvm` / [`VmManager::start_from_snapshot`].
///
/// A VM that was running is not left paused behind the caller's back: a slow
/// `savevm` is given time to finish, the resume waits for a QEMU that is still
/// busy, and the work goes on if the caller stops waiting (a dropped request).
/// A resume that still fails is reported, together with a save failure.
///
/// The caller's wait is bounded: once QEMU has not answered `stop` or `savevm`
/// in time it gets the error at once, and the resume goes on in the background.
pub async fn snapshot_save(_cfg: &Config, vm: &VmRecord, name: &str) -> Result<()> {
    let save = fluxvm_core::process::snapshot_write_timeout(vm.request.memory_mib);
    let timeouts = SnapshotTimeouts {
        command: QMP_TIMEOUT,
        save,
    };
    let sock = live_qmp_socket(vm).await?;
    let was_running = vm.status == fluxvm_core::model::VmStatus::Running;
    let (pid, name) = (vm.pid, name.to_string());
    tokio::spawn(async move { save_paused(&sock, pid, was_running, &name, timeouts).await })
        .await
        .context("snapshot task")?
}

#[derive(Debug, Clone, Copy)]
struct SnapshotTimeouts {
    /// `stop` and `cont` on an idle QEMU.
    command: Duration,
    /// `savevm`, and a `cont` waiting behind work QEMU has not finished.
    save: Duration,
}

async fn save_paused(
    sock: &Path,
    pid: Option<u32>,
    was_running: bool,
    name: &str,
    timeouts: SnapshotTimeouts,
) -> Result<()> {
    if was_running && let Err(e) = qmp::execute(sock, "stop", None, timeouts.command).await {
        // `stop` flushes the disks, and still takes effect after we gave up on it.
        if timed_out(&e) {
            resume_later(sock, pid, timeouts);
            return Err(e.context(format!(
                "snapshot '{name}' was not taken: QEMU did not answer `stop`. FluxVM keeps trying to resume the VM; if it stays paused, use `fluxctl resume`"
            )));
        }
        return match resume_when_able(sock, pid, timeouts).await {
            Ok(()) => Err(e.context(format!("snapshot '{name}' was not taken"))),
            Err(resume_err) => Err(e.context(format!(
                "snapshot '{name}' was not taken, and the VM may be paused (resume it with `fluxctl resume`): {resume_err:#}"
            ))),
        };
    }
    let save_result = qmp::savevm(sock, name, timeouts.save).await;
    if let Err(e) = &save_result
        && timed_out(e)
    {
        // QEMU is still busy or stuck: waiting here for it to take `cont`
        // would keep the caller as long again.
        if was_running {
            resume_later(sock, pid, timeouts);
        }
        return save_result.map(drop).with_context(|| {
            format!(
                "snapshot '{name}' did not finish within {:?}: QEMU is still saving or is stuck. FluxVM keeps trying to resume the VM; if it stays paused, use `fluxctl resume`, and restart the VM if QEMU stays unresponsive",
                timeouts.save
            )
        });
    }
    if was_running && let Err(resume_err) = resume_when_able(sock, pid, timeouts).await {
        return match save_result {
            Ok(_) => Err(resume_err).context(format!(
                "snapshot '{name}' saved, but the VM failed to resume afterward and is now paused, not running (resume it with `fluxctl resume`)"
            )),
            Err(save_err) => Err(save_err.context(format!(
                "snapshot '{name}' failed, and the VM also failed to resume afterward (resume it with `fluxctl resume`): {resume_err:#}"
            ))),
        };
    }
    save_result?;
    Ok(())
}

/// The resume still owed to a QEMU the caller has stopped waiting for.
fn resume_later(sock: &Path, pid: Option<u32>, timeouts: SnapshotTimeouts) {
    let sock = sock.to_path_buf();
    tokio::spawn(async move {
        if let Err(e) = resume_when_able(&sock, pid, timeouts).await {
            tracing::error!(socket=%sock.display(), "resuming the VM after a failed snapshot failed; it may be paused: {e:#}");
        }
    });
}

fn timed_out(e: &anyhow::Error) -> bool {
    e.chain()
        .any(|cause| cause.is::<tokio::time::error::Elapsed>())
}

/// `cont`. A QEMU still writing a snapshot or flushing its disks answers nothing
/// until it is done, so while it lives a timed-out `cont` is sent again with
/// that much longer to wait. Sending `cont` twice is harmless.
async fn resume_when_able(sock: &Path, pid: Option<u32>, timeouts: SnapshotTimeouts) -> Result<()> {
    let Err(e) = qmp::execute(sock, "cont", None, timeouts.command).await else {
        return Ok(());
    };
    let alive = match pid {
        Some(pid) => fluxvm_core::process::process_alive(pid).await,
        None => false,
    };
    if !(timed_out(&e) && alive) {
        return Err(e);
    }
    qmp::execute(sock, "cont", None, timeouts.save).await?;
    Ok(())
}

/// The qcow2 format version in `path`'s header, if it is a qcow2 file.
fn qcow2_version(path: &Path) -> Option<u32> {
    let mut header = [0u8; 8];
    std::io::Read::read_exact(&mut std::fs::File::open(path).ok()?, &mut header).ok()?;
    let [b'Q', b'F', b'I', 0xfb, version @ ..] = header else {
        return None;
    };
    Some(u32::from_be_bytes(version))
}

/// True for a qcow2 v3 image with internal snapshots. Once one has been loaded
/// (`-loadvm`), the active disk keeps sharing its saved memory, across later
/// plain boots too, until a `savevm` writes over it; see
/// [`disks::lazy_refcounts`]. The header does not say whether that happened, so
/// any image with a snapshot counts.
fn qcow2_may_share_vm_state(path: &Path) -> bool {
    let mut count = [0u8; 4];
    qcow2_version(path).is_some_and(|v| v >= 3)
        && std::fs::File::open(path).is_ok_and(|f| {
            // `nb_snapshots`
            std::os::unix::fs::FileExt::read_exact_at(&f, &mut count, 60).is_ok()
        })
        && u32::from_be_bytes(count) > 0
}

/// A disk-only internal snapshot `name` of the root disk and `data_disks`, all
/// at one point in time. No memory is saved, so the guest keeps running; remove
/// it with [`snapshot_delete`].
pub async fn snapshot_disks(vm: &VmRecord, name: &str, data_disks: &[&str]) -> Result<()> {
    let nodes = data_disks.iter().map(|d| disks::node_name(d));
    let actions: Vec<_> = std::iter::once(disks::ROOT_BLOCK_DEVICE.to_string())
        .chain(nodes)
        .map(|device| {
            serde_json::json!({
                "type": "blockdev-snapshot-internal-sync",
                "data": {"device": device, "name": name},
            })
        })
        .collect();
    qmp::execute(
        &qmp_socket(vm),
        "transaction",
        Some(serde_json::json!({"actions": actions})),
        QMP_SAVEVM_TIMEOUT,
    )
    .await
    .with_context(|| format!("snapshotting the disks as '{name}'"))?;
    Ok(())
}

/// Internal qcow2 snapshots, read with `qemu-img info -U` so it works while
/// the VM holds the image lock.
pub async fn snapshot_list(
    cfg: &Config,
    vm: &VmRecord,
) -> Result<Vec<fluxvm_core::model::VmSnapshotInfo>> {
    // A raw disk holds no snapshots, and any header on it is the guest's.
    if disks::root_format(vm) != "qcow2" {
        return Ok(Vec::new());
    }
    let out = tokio::process::Command::new(&cfg.qemu_img_binary)
        .args(["info", "-U", "-f", "qcow2", "--output=json"])
        .arg(&vm.disk)
        .output()
        .await
        .with_context(|| format!("running {}", cfg.qemu_img_binary))?;
    if !out.status.success() {
        anyhow::bail!(
            "qemu-img info failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    parse_qemu_img_snapshots(&out.stdout)
}

fn parse_qemu_img_snapshots(json: &[u8]) -> Result<Vec<fluxvm_core::model::VmSnapshotInfo>> {
    let info: serde_json::Value = serde_json::from_slice(json).context("parsing qemu-img info")?;
    let snaps = info
        .get("snapshots")
        .and_then(|s| s.as_array())
        .cloned()
        .unwrap_or_default();
    Ok(snaps
        .iter()
        .filter_map(|s| {
            let tag = s.get("name")?.as_str()?.to_string();
            let created_at = s
                .get("date-sec")
                .and_then(|v| v.as_i64())
                .and_then(|secs| chrono::DateTime::from_timestamp(secs, 0));
            let size_bytes = s.get("vm-state-size").and_then(|v| v.as_u64()).unwrap_or(0);
            Some(fluxvm_core::model::VmSnapshotInfo {
                tag,
                created_at,
                size_bytes,
                has_memory: Some(size_bytes > 0),
            })
        })
        .collect())
}

/// Drop an internal snapshot: HMP `delvm` while running/paused, otherwise
/// `qemu-img snapshot -d` on the stopped disk.
pub async fn snapshot_delete(cfg: &Config, vm: &VmRecord, tag: &str) -> Result<()> {
    use fluxvm_core::model::VmStatus;
    if matches!(vm.status, VmStatus::Running | VmStatus::Paused) {
        return qmp::delvm(&live_qmp_socket(vm).await?, tag, QMP_SAVEVM_TIMEOUT).await;
    }
    // `qemu-img snapshot` probes the format (`-f` is missing before QEMU 8), so it never gets a raw disk.
    if disks::root_format(vm) != "qcow2" {
        anyhow::bail!("snapshot {tag:?} not found: a raw disk holds no internal snapshots");
    }
    let out = tokio::process::Command::new(&cfg.qemu_img_binary)
        .args(["snapshot", "-d", tag])
        .arg(&vm.disk)
        .output()
        .await
        .with_context(|| format!("running {}", cfg.qemu_img_binary))?;
    if !out.status.success() {
        anyhow::bail!(
            "qemu-img snapshot -d {tag} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

#[cfg(test)]
mod snapshot_list_tests {
    #[test]
    fn parses_qemu_img_info_snapshots() {
        let json = br#"{"filename":"d.qcow2","snapshots":[
            {"id":"1","name":"pre-upgrade","vm-state-size":1048576,"date-sec":1790000000,"date-nsec":0},
            {"id":"2","name":"b","vm-state-size":0,"date-sec":1790000100,"date-nsec":0}]}"#;
        let snaps = super::parse_qemu_img_snapshots(json).unwrap();
        assert_eq!(snaps.len(), 2);
        assert_eq!(snaps[0].tag, "pre-upgrade");
        assert_eq!(snaps[0].size_bytes, 1048576);
        assert!(snaps[0].created_at.is_some());
        assert!(
            super::parse_qemu_img_snapshots(br#"{"filename":"x"}"#)
                .unwrap()
                .is_empty()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluxvm_core::backend::PreparedNetwork;
    use fluxvm_core::model::NetworkSpec;

    fn req(memory_mib: u64) -> CreateVmRequest {
        CreateVmRequest {
            apple: None,
            name: "fixture".into(),
            tenant: None,
            created_by_token: None,
            backend: BackendKind::Qemu,
            image: "/tmp/base.qcow2".into(),
            vcpus: 1,
            memory_mib,
            max_vcpus: None,
            max_memory_mib: None,
            loadvm_tag: None,
            disk_size_gib: None,
            kernel: None,
            initrd: None,
            firmware: None,
            kernel_args: None,
            network: NetworkSpec::None,
            cloud_init: None,
            ttl_seconds: None,
            extra_args: vec![],
            shared_memory: false,
            root_disk_io: None,
            disk_hotplug_ports: None,
            agent: None,
            qga: None,
            hyperv: false,
            storage: fluxvm_core::model::StorageBackend::Default,
            shared_folders: vec![],
            data_disks: vec![],
            pci_hotplug: false,
            cdroms: vec![],
            numa_node: None,
            cpuset: None,
            hugepages: None,
            vfio_devices: vec![],
            numa: vec![],
            balloon: None,
            run_strategy: None,
            on_crash: None,
            power_schedule: None,
            pod_uid: None,
            secure_boot: None,
            tpm: None,
            security_profile: Default::default(),
            measurement_policy: None,
            net_mbit_limit: None,
            net_pps_limit: None,
            blk_mbit_limit: None,
            blk_ops_limit: None,
            egress: None,
            cpu_template: None,
        }
    }

    fn cfg() -> Config {
        // `build_args` creates `<run_dir>/qmp`; the default `/run/fluxvm` is root-only, so a test run
        // as an ordinary user (CI, a laptop) would fail on it.
        Config {
            run_dir: std::env::temp_dir().join("fluxvm-qemu-tests"),
            // The expected arguments are x86's, on any host.
            qemu_binary: "qemu-system-x86_64".into(),
            ..Config::default()
        }
    }

    /// A stand-in VMM: an executable shell script.
    fn script(dir: &Path, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        // Named for x86, so a launch on an arm64 host does not look for firmware.
        let path = dir.join("qemu-system-x86_64");
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn a_qemu_that_exits_at_once_fails_the_launch_with_its_log() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = Config {
            run_dir: dir.path().join("run"),
            qemu_binary: script(
                dir.path(),
                "echo \"Could not set up host forwarding rule 'tcp::22-:22'\" >&2; exit 1",
            ),
            ..Config::default()
        };
        let mut ctx = ctx();
        ctx.workspace = dir.path().to_path_buf();
        ctx.log_path = dir.path().join("vm.log");
        std::fs::write(&ctx.log_path, "from an earlier boot\n").unwrap();
        let err = QemuBackend
            .launch(&cfg, &req(512), &ctx)
            .await
            .expect_err("a dead QEMU is not a launched VM")
            .to_string();
        assert!(err.contains("QEMU exited during startup"), "{err}");
        assert!(
            err.contains("Could not set up host forwarding rule"),
            "{err}"
        );
        assert!(!err.contains("earlier boot"), "{err}");
    }

    #[tokio::test]
    async fn qemu_joins_the_vm_cgroup_before_exec() {
        let dir = tempfile::tempdir().unwrap();
        // A stand-in cgroup: the backend only has to have the child write to it.
        let procs = dir.path().join("cgroup.procs");
        std::fs::write(&procs, "").unwrap();
        let cfg = Config {
            run_dir: dir.path().join("run"),
            qemu_binary: script(dir.path(), &format!("cat {} >&2; exit 1", procs.display())),
            ..Config::default()
        };
        let mut ctx = ctx();
        ctx.workspace = dir.path().to_path_buf();
        ctx.log_path = dir.path().join("vm.log");
        ctx.cgroup = Some(dir.path().to_path_buf());
        assert!(QemuBackend.launch(&cfg, &req(512), &ctx).await.is_err());
        // What the VMM itself read once it ran.
        assert_eq!(std::fs::read_to_string(&ctx.log_path).unwrap(), "0");
    }

    #[tokio::test]
    async fn a_qemu_that_never_answers_is_killed() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("vm.log");
        let program = script(dir.path(), "exec sleep 30");
        let mut child = fluxvm_core::process::spawn_logged(&program, &[], &log)
            .await
            .unwrap();
        let err = wait_for_qemu(
            &mut child,
            &dir.path().join("qmp.sock"),
            &log,
            0,
            Duration::from_millis(300),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(err.contains("did not start and was killed"), "{err}");
        assert!(child.try_wait().unwrap().is_some(), "child must be reaped");
    }

    #[tokio::test]
    async fn an_answer_on_qmp_means_launched() {
        let dir = tempfile::tempdir().unwrap();
        let (sock, log) = (dir.path().join("qmp.sock"), dir.path().join("vm.log"));
        let program = script(dir.path(), "exec sleep 30");
        let mut child = fluxvm_core::process::spawn_logged(&program, &[], &log)
            .await
            .unwrap();
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        let server = tokio::spawn(serve_query_status(listener));
        wait_for_qemu(&mut child, &sock, &log, 0, Duration::from_secs(10))
            .await
            .unwrap();
        assert!(child.try_wait().unwrap().is_none());
        child.kill().await.unwrap();
        server.await.unwrap();
    }

    async fn serve_query_status(listener: tokio::net::UnixListener) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read).lines();
        write.write_all(b"{\"QMP\":{}}\n").await.unwrap();
        for expected in ["qmp_capabilities", "query-status"] {
            assert!(lines.next_line().await.unwrap().unwrap().contains(expected));
            write.write_all(b"{\"return\":{}}\n").await.unwrap();
        }
    }

    fn ctx() -> LaunchContext {
        LaunchContext {
            id: uuid::Uuid::nil(),
            workspace: "/tmp/eph-fixture".into(),
            disk: "/tmp/eph-fixture/root.qcow2".into(),
            seed_disk: None,
            log_path: "/tmp/eph-fixture/console.log".into(),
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
        }
    }

    fn forward(
        host_port: u16,
        guest_port: u16,
        host_addr: Option<&str>,
    ) -> fluxvm_core::model::PortForward {
        fluxvm_core::model::PortForward {
            host_port,
            guest_port,
            protocol: "tcp".into(),
            guests: false,
            host_addr: host_addr.map(str::to_owned),
        }
    }

    fn netdev_arg(forwards: Vec<fluxvm_core::model::PortForward>) -> Result<String> {
        let mut c = ctx();
        c.network.spec = NetworkSpec::User { forwards };
        let args = build_args(&cfg(), &req(2048), &c, &[])?;
        let at = args
            .iter()
            .position(|a| a == "-netdev")
            .expect("a -netdev option");
        Ok(args[at + 1].clone())
    }

    #[test]
    fn user_forwards_listen_everywhere_unless_told_otherwise() {
        let n = netdev_arg(vec![
            forward(8443, 443, None),
            forward(22044, 22, Some("127.0.0.1")),
        ])
        .unwrap();
        assert!(n.contains(",hostfwd=tcp:0.0.0.0:8443-:443"), "{n}");
        assert!(n.contains(",hostfwd=tcp:127.0.0.1:22044-:22"), "{n}");
    }

    #[test]
    fn a_forward_address_must_be_an_ip_so_it_cannot_add_qemu_options() {
        let e = netdev_arg(vec![forward(1, 2, Some("127.0.0.1,restrict=off"))]).unwrap_err();
        assert!(e.to_string().contains("not an IP address"), "{e}");
    }

    #[test]
    fn virtio_mem_is_off_unless_configured_and_fits_the_headroom() {
        let mut r = req(1024);
        r.max_memory_mib = Some(3000);
        let on = Config {
            qemu_virtio_mem: true,
            ..cfg()
        };
        assert!(virtio_mem_args(&cfg(), &r, 3000, false).is_empty());
        assert_eq!(
            virtio_mem_args(&on, &r, 3000, false),
            [
                "-object",
                "memory-backend-ram,id=vmem0-ram,size=1920M",
                "-device",
                "virtio-mem-pci,id=vmem0,memdev=vmem0-ram,requested-size=0,bus=pcie.0",
            ]
        );
        r.hugepages = Some(true);
        assert!(virtio_mem_args(&on, &r, 3000, false).is_empty());
    }

    #[test]
    fn machine_type_pins_the_device_model() {
        let args = build_args(&cfg(), &req(2048), &ctx(), &[]).unwrap();
        assert!(args.iter().any(|a| a == "q35,accel=kvm"));
        let mut pinned = ctx();
        pinned.machine_type = Some("pc-q35-noble".into());
        let args = build_args(&cfg(), &req(2048), &pinned, &[]).unwrap();
        assert!(args.iter().any(|a| a == "pc-q35-noble,accel=kvm"));
        pinned.machine_type = Some("pc-q35-noble,smm=off".into());
        assert!(build_args(&cfg(), &req(2048), &pinned, &[]).is_err());
    }

    #[test]
    fn machine_types_parse_from_help() {
        let help = "Supported machines are:\n\
            microvm              microvm (i386)\n\
            q35                  Standard PC (Q35 + ICH9, 2009) (alias of pc-q35-10.2)\n\
            pc-q35-noble         Ubuntu 24.04 PC (Q35 + ICH9, 2009)\n\
            none                 empty machine\n";
        assert_eq!(
            parse_machine_types(help),
            ["microvm", "q35", "pc-q35-noble", "none"]
        );
    }

    #[test]
    fn no_shares_means_no_virtiofs_args() {
        let args = build_args(&cfg(), &req(2048), &ctx(), &[]).unwrap();
        assert!(!args.iter().any(|a| a.contains("memory-backend-memfd")));
        assert!(!args.iter().any(|a| a.contains("vhost-user-fs-pci")));
        assert!(args.iter().any(|a| a.starts_with("2048M,slots=")));
    }

    #[test]
    fn root_without_io_keeps_the_plain_virtio_drive() {
        let args = build_args(&cfg(), &req(2048), &ctx(), &[]).unwrap();
        assert!(
            args.iter()
                .any(|a| a.starts_with("file=/tmp/eph-fixture/root.qcow2,if=virtio,"))
        );
        assert!(!args.iter().any(|a| a.contains("hotplug-disk-")));
        assert!(!args.iter().any(|a| a.contains("iothread")));
    }

    #[test]
    fn a_vm_with_data_disks_boots_from_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = ctx();
        c.workspace = dir.path().into();
        c.seed_disk = Some("/tmp/eph-fixture/seed.img".into());
        let args = build_args(&cfg(), &req(2048), &c, &[]).unwrap();
        assert!(!args.join(" ").contains("bootindex"));

        std::fs::create_dir_all(disks::disks_dir(dir.path())).unwrap();
        std::fs::write(disks::disks_dir(dir.path()).join("extra.qcow2"), "").unwrap();
        let args = build_args(&cfg(), &req(2048), &c, &[]).unwrap();
        let j = args.join(" ");
        assert!(j.contains("root.qcow2,if=none,id=virtio0,format=qcow2,"));
        assert!(j.contains("if=virtio,format=raw,readonly=on,index=1"));
        // The root device follows every other one, keeping its PCI address.
        assert_eq!(
            args.iter().rposition(|a| a == "-device"),
            Some(args.len() - 2)
        );
        assert_eq!(
            args.last().unwrap(),
            "virtio-blk-pci,drive=virtio0,bootindex=0"
        );

        let mut r = req(2048);
        r.root_disk_io = Some(fluxvm_core::model::DiskIo {
            iothread: true,
            ..Default::default()
        });
        let j = build_args(&cfg(), &r, &c, &[]).unwrap().join(" ");
        assert!(j.contains("id=disk-root,bus=pcie.0,iothread=io-root,bootindex=0"));
        assert_eq!(j.matches("drive=virtio0").count(), 1);
    }

    #[test]
    fn root_io_splits_drive_and_device_and_moves_the_seed() {
        use fluxvm_core::model::{DiskAio, DiskCache, DiskIo};
        let mut r = req(2048);
        r.root_disk_io = Some(DiskIo {
            aio: Some(DiskAio::IoUring),
            cache: Some(DiskCache::None),
            iothread: true,
            queues: Some(4),
            ..Default::default()
        });
        r.disk_hotplug_ports = Some(2);
        let mut c = ctx();
        c.seed_disk = Some("/tmp/eph-fixture/seed.img".into());
        let args = build_args(&cfg(), &r, &c, &[]).unwrap();
        let j = args.join(" ");
        assert!(j.contains(
            "file=/tmp/eph-fixture/root.qcow2,if=none,id=virtio0,format=qcow2,cache=none,aio=io_uring,node-name=root"
        ));
        assert!(j.contains("-object iothread,id=io-root"));
        assert!(j.contains(
            "virtio-blk-pci,drive=virtio0,id=disk-root,bus=pcie.0,iothread=io-root,num-queues=4"
        ));
        assert!(j.contains("if=virtio,format=raw,readonly=on,index=1"));
        assert!(j.contains("pcie-root-port,id=hotplug-disk-0,bus=pcie.0,chassis=9,slot=8"));
        assert!(j.contains("pcie-root-port,id=hotplug-disk-1,bus=pcie.0,chassis=10,slot=9"));
        assert!(!j.contains("hotplug-disk-2"));
    }

    #[test]
    fn root_io_rejects_bad_combinations() {
        use fluxvm_core::model::{DiskAio, DiskBus, DiskIo};
        let mut r = req(2048);
        r.root_disk_io = Some(DiskIo {
            aio: Some(DiskAio::Native),
            ..Default::default()
        });
        assert!(build_args(&cfg(), &r, &ctx(), &[]).is_err());
        r.root_disk_io = Some(DiskIo {
            bus: Some(DiskBus::Scsi),
            ..Default::default()
        });
        assert!(build_args(&cfg(), &r, &ctx(), &[]).is_err());
        r.root_disk_io = None;
        r.disk_hotplug_ports = Some(17);
        assert!(build_args(&cfg(), &r, &ctx(), &[]).is_err());
    }

    #[test]
    fn reserves_hotpluggable_pcie_root_ports() {
        let args = build_args(&cfg(), &req(2048), &ctx(), &[]).unwrap();
        for i in 0..HOTPLUG_PCIE_PORTS {
            assert!(
                args.iter()
                    .any(|a| a.contains(&format!("pcie-root-port,id=hotplug-pcie-{i},"))),
                "missing hotplug-pcie-{i} root port in {args:?}"
            );
        }
    }

    #[test]
    fn primary_tap_without_extras_does_not_pin_a_hotplug_port() {
        let mut c = ctx();
        c.network.spec = NetworkSpec::Tap {
            tap_name: Some("tap0".into()),
            bridge: Some("br0".into()),
            mac: Some("02:00:00:00:00:01".into()),
            netns: false,
            direct: None,
            extra: vec![],
            vnet: None,
        };
        let args = build_args(&cfg(), &req(2048), &c, &[]).unwrap();
        let dev = args
            .iter()
            .find(|a| a.starts_with("virtio-net-pci,netdev=net0"))
            .expect("primary nic");
        assert!(!dev.contains("bus="));
        assert!(dev.contains("mac=02:00:00:00:00:01"));
    }

    #[test]
    fn multus_extra_nics_use_successive_hotplug_ports() {
        let mut c = ctx();
        c.network.spec = NetworkSpec::Tap {
            tap_name: Some("tap0".into()),
            bridge: Some("br0".into()),
            mac: Some("02:00:00:00:00:01".into()),
            netns: false,
            direct: None,
            extra: vec![
                fluxvm_core::model::ExtraNic {
                    bridge: "br1".into(),
                    mac: Some("02:00:00:00:00:02".into()),
                    tap_name: Some("tap1".into()),
                    direct: None,
                },
                fluxvm_core::model::ExtraNic {
                    bridge: "br2".into(),
                    mac: None,
                    tap_name: Some("tap2".into()),
                    direct: None,
                },
            ],
            vnet: None,
        };
        let args = build_args(&cfg(), &req(2048), &c, &[]).unwrap();
        assert!(args.iter().any(|a| {
            a.contains("virtio-net-pci,netdev=net0") && a.contains("bus=hotplug-pcie-0")
        }));
        assert!(
            args.iter()
                .any(|a| a == "tap,id=net1,ifname=tap1,script=no,downscript=no")
        );
        assert!(args.iter().any(|a| {
            a.contains("netdev=net1")
                && a.contains("id=nic1")
                && a.contains("bus=hotplug-pcie-1")
                && a.contains("mac=02:00:00:00:00:02")
        }));
        assert!(args.iter().any(|a| {
            a.contains("netdev=net2") && a.contains("bus=hotplug-pcie-2") && !a.contains("mac=")
        }));
    }

    #[test]
    fn adds_a_virtio_scsi_controller_for_scsi_hotplug() {
        let args = build_args(&cfg(), &req(2048), &ctx(), &[]).unwrap();
        assert!(
            args.iter()
                .any(|a| a.starts_with("virtio-scsi-pci,id=scsi0"))
        );
    }

    #[test]
    fn no_balloon_device_unless_requested() {
        let args = build_args(&cfg(), &req(2048), &ctx(), &[]).unwrap();
        assert!(!args.iter().any(|a| a.starts_with("virtio-balloon-pci")));
    }

    #[test]
    fn balloon_adds_a_reporting_device() {
        let mut r = req(2048);
        r.balloon = Some(fluxvm_core::model::BalloonSpec::default());
        let args = build_args(&cfg(), &r, &ctx(), &[]).unwrap();
        assert!(args.iter().any(|a| a
            == "virtio-balloon-pci,id=balloon0,bus=pcie.0,deflate-on-oom=on,free-page-reporting=on"));

        r.balloon = Some(fluxvm_core::model::BalloonSpec {
            free_page_reporting: false,
            deflate_on_oom: false,
            stats_interval_secs: 0,
        });
        let args = build_args(&cfg(), &r, &ctx(), &[]).unwrap();
        assert!(
            args.iter()
                .any(|a| a.ends_with("deflate-on-oom=off,free-page-reporting=off"))
        );
    }

    #[test]
    fn balloon_is_refused_with_pinned_memory() {
        let mut r = req(2048);
        r.balloon = Some(fluxvm_core::model::BalloonSpec::default());
        r.hugepages = Some(true);
        assert!(build_args(&cfg(), &r, &ctx(), &[]).is_err());
        r.hugepages = None;
        r.vfio_devices = vec!["0000:01:00.0".into()];
        assert!(build_args(&cfg(), &r, &ctx(), &[]).is_err());
    }

    #[test]
    fn mdev_uuids_pass_through_by_sysfs_path() {
        let mut r = req(2048);
        r.vfio_devices = vec![
            "0000:01:00.0".into(),
            "5A3C1D2E-0000-4000-8000-000000000001".into(),
        ];
        let args = build_args(&cfg(), &r, &ctx(), &[]).unwrap();
        assert!(args.iter().any(|a| a == "vfio-pci,host=0000:01:00.0"));
        assert!(
            args.iter().any(|a| a
                == "vfio-pci,sysfsdev=/sys/bus/mdev/devices/5a3c1d2e-0000-4000-8000-000000000001")
        );
    }

    #[test]
    fn vfio_entries_that_are_not_an_address_or_uuid_are_refused() {
        for bad in ["0000:01:00.0,x-igd-opregion=on", "../../etc", ""] {
            let mut r = req(2048);
            r.vfio_devices = vec![bad.into()];
            assert!(build_args(&cfg(), &r, &ctx(), &[]).is_err(), "{bad:?}");
        }
        let mut r = req(2048);
        r.vfio_devices = vec!["01:00.0".into()];
        assert!(build_args(&cfg(), &r, &ctx(), &[]).is_ok());
        r.vfio_devices = vec!["0000:01:00.0".into(), "0000:01:00.0".into()];
        assert!(build_args(&cfg(), &r, &ctx(), &[]).is_err());
    }

    #[test]
    fn no_loadvm_flag_when_tag_unset() {
        let args = build_args(&cfg(), &req(2048), &ctx(), &[]).unwrap();
        assert!(!args.iter().any(|a| a == "-loadvm"));
    }

    #[test]
    fn reads_the_qcow2_version() {
        let dir = tempfile::tempdir().unwrap();
        let disk = dir.path().join("d.qcow2");
        std::fs::write(&disk, [b'Q', b'F', b'I', 0xfb, 0, 0, 0, 3]).unwrap();
        assert_eq!(qcow2_version(&disk), Some(3));
        std::fs::write(&disk, b"not a qcow2 image").unwrap();
        assert_eq!(qcow2_version(&disk), None);
    }

    /// A VM restored once and then power-cycled boots without `-loadvm` and
    /// still shares the saved memory with its snapshot.
    #[test]
    fn a_plain_boot_of_a_disk_with_snapshots_uses_lazy_refcounts() {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = ctx();
        ctx.disk = dir.path().join("root.qcow2");
        ctx.disk_format = "qcow2".into();
        for (version, snapshots, lazy) in [(3, 0, false), (3, 1, true), (2, 1, false)] {
            let mut header = [0u8; 72];
            header[..4].copy_from_slice(b"QFI\xfb");
            header[4..8].copy_from_slice(&u32::to_be_bytes(version));
            header[60..64].copy_from_slice(&u32::to_be_bytes(snapshots));
            std::fs::write(&ctx.disk, header).unwrap();
            let args = build_args(&cfg(), &req(2048), &ctx, &[]).unwrap();
            assert_eq!(
                args.iter().any(|a| a.ends_with(",lazy-refcounts=on")),
                lazy,
                "version {version}, {snapshots} snapshots: {args:?}"
            );
        }
    }

    #[test]
    fn lazy_refcounts_only_on_the_named_qcow2_root() {
        let disk = Path::new("/vm/root.qcow2");
        let mut qcow2 = disks::root_args(disk, "qcow2", None, None).unwrap();
        disks::lazy_refcounts(&mut qcow2);
        assert!(
            qcow2[1].ends_with(",node-name=root,lazy-refcounts=on"),
            "{qcow2:?}"
        );
        let mut raw = disks::root_args(disk, "raw", None, None).unwrap();
        disks::lazy_refcounts(&mut raw);
        assert!(!raw[1].contains("lazy-refcounts"), "{raw:?}");
    }

    #[test]
    fn appends_loadvm_when_tag_set() {
        let mut r = req(2048);
        r.loadvm_tag = Some("hibernate-20260101".into());
        let args = build_args(&cfg(), &r, &ctx(), &[]).unwrap();
        let idx = args
            .iter()
            .position(|a| a == "-loadvm")
            .expect("missing -loadvm flag");
        assert_eq!(args[idx + 1], "hibernate-20260101");
    }

    #[test]
    fn memory_and_cpu_hotplug_headroom_defaults_when_unset() {
        let args = build_args(&cfg(), &req(2048), &ctx(), &[]).unwrap();
        let smp = args
            .iter()
            .position(|a| a == "-smp")
            .map(|i| &args[i + 1])
            .unwrap();
        assert_eq!(smp, "cpus=1,maxcpus=2");
        let m = args
            .iter()
            .position(|a| a == "-m")
            .map(|i| &args[i + 1])
            .unwrap();
        assert_eq!(m, "2048M,slots=4,maxmem=4096M");
    }

    #[test]
    fn numa_binds_each_guest_node_to_its_host_node() {
        let mut r = req(2048);
        r.vcpus = 2;
        r.max_vcpus = Some(4);
        r.numa = vec![
            fluxvm_core::model::VmNumaNode {
                host_node: 1,
                vcpus: vec![0],
                host_cpus: vec![],
                memory_mib: 1024,
            },
            fluxvm_core::model::VmNumaNode {
                host_node: 0,
                vcpus: vec![1],
                host_cpus: vec![],
                memory_mib: 1024,
            },
        ];
        let args = build_args(&cfg(), &r, &ctx(), &[]).unwrap();
        let joined = args.join(" ");
        assert!(
            joined.contains("memory-backend-ram,id=numa-mem0,size=1024M,host-nodes=1,policy=bind")
        );
        assert!(joined.contains("node,nodeid=1,memdev=numa-mem1,cpus=1-3"));

        r.numa[1].memory_mib = 512;
        assert!(build_args(&cfg(), &r, &ctx(), &[]).is_err());
    }

    #[test]
    fn legacy_numa_node_becomes_one_bound_node() {
        let mut r = req(1024);
        r.numa_node = Some(0);
        r.hugepages = Some(true);
        let joined = build_args(&cfg(), &r, &ctx(), &[]).unwrap().join(" ");
        assert!(joined.contains("memory-backend-file,id=numa-mem0,size=1024M,mem-path=/dev/hugepages,share=on,prealloc=on,host-nodes=0,policy=bind"));
        assert!(joined.contains("node,nodeid=0,memdev=numa-mem0,cpus=0-1"));
        assert!(!joined.contains("cpu=0"));
    }

    #[test]
    fn memory_and_cpu_hotplug_headroom_respects_explicit_request() {
        let mut r = req(1024);
        r.vcpus = 4;
        r.max_vcpus = Some(8);
        r.max_memory_mib = Some(4096);
        let args = build_args(&cfg(), &r, &ctx(), &[]).unwrap();
        let smp = args
            .iter()
            .position(|a| a == "-smp")
            .map(|i| &args[i + 1])
            .unwrap();
        assert_eq!(smp, "cpus=4,maxcpus=8");
        let m = args
            .iter()
            .position(|a| a == "-m")
            .map(|i| &args[i + 1])
            .unwrap();
        assert_eq!(m, "1024M,slots=4,maxmem=4096M");
    }

    #[test]
    fn shares_add_shared_memory_backend_and_one_device_per_share() {
        let sockets: Vec<VirtiofsSocket> = vec![
            ("fs0".to_string(), "/tmp/eph-fixture/virtiofs-0.sock".into()),
            ("fs1".to_string(), "/tmp/eph-fixture/virtiofs-1.sock".into()),
        ];
        let args = build_args(&cfg(), &req(4096), &ctx(), &sockets).unwrap();
        let joined = args.join(" ");
        assert!(joined.contains("memory-backend-memfd,id=mem,size=4096M,share=on"));
        assert!(joined.contains("numa node,memdev=mem"));
        assert!(joined.contains("chardev=vfsock0,tag=fs0"));
        assert!(joined.contains("chardev=vfsock1,tag=fs1"));
        assert_eq!(
            args.iter()
                .filter(
                    |a| a.as_str() == "vhost-user-fs-pci,queue-size=1024,chardev=vfsock0,tag=fs0"
                )
                .count(),
            1
        );
    }

    #[test]
    fn qga_enabled_adds_virtio_serial_channel() {
        let mut r = req(2048);
        r.qga = Some(fluxvm_core::model::QgaSpec { enabled: true });
        let args = build_args(&cfg(), &r, &ctx(), &[]).unwrap();
        let joined = args.join(" ");
        assert!(joined.contains("id=qga0"));
        assert!(joined.contains("virtio-serial-pci"));
        assert!(joined.contains("name=org.qemu.guest_agent.0"));
        assert!(joined.contains("qga.sock"));
    }

    #[test]
    fn serial_is_a_socket_that_tees_into_the_console_log() {
        let args = build_args(&cfg(), &req(2048), &ctx(), &[]).unwrap();
        let joined = args.join(" ");
        assert!(joined.contains("-serial chardev:serial0"));
        assert!(joined.contains("serial.sock,server=on,wait=off,logfile="));
        assert!(joined.contains("console.log,logappend=on"));
        assert!(!joined.contains("-serial stdio"));
    }

    #[test]
    fn firmware_none_omits_pflash_and_smm() {
        let args = build_args(&cfg(), &req(2048), &ctx(), &[]).unwrap();
        assert!(!args.iter().any(|a| a.contains("if=pflash")));
        assert!(!args.iter().any(|a| a.contains("cfi.pflash01")));
        let machine = args
            .iter()
            .position(|a| a == "-machine")
            .map(|i| &args[i + 1])
            .unwrap();
        assert!(!machine.contains("smm=on"));
    }

    #[test]
    fn firmware_set_adds_split_pflash_and_smm() {
        let mut r = req(2048);
        r.firmware = Some("/usr/share/OVMF/OVMF_CODE_4M.ms.fd".into());
        let args = build_args(&cfg(), &r, &ctx(), &[]).unwrap();
        let joined = args.join(" ");
        assert!(joined.contains(
            "if=pflash,format=raw,unit=0,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.ms.fd"
        ));
        assert!(joined.contains("if=pflash,format=raw,unit=1,file=/tmp/eph-fixture/ovmf_vars.fd"));
        assert!(joined.contains("driver=cfi.pflash01,property=secure,value=on"));
        let machine = args
            .iter()
            .position(|a| a == "-machine")
            .map(|i| &args[i + 1])
            .unwrap();
        assert!(machine.contains("smm=on"), "machine line: {machine}");
    }

    #[test]
    fn firmware_falls_back_to_config_default_when_request_omits_it() {
        let mut c = cfg();
        c.qemu_ovmf_code = Some("/usr/share/OVMF/OVMF_CODE_4M.fd".into());
        let args = build_args(&c, &req(2048), &ctx(), &[]).unwrap();
        assert!(
            args.iter()
                .any(|a| a.contains("unit=0,readonly=on,file=/usr/share/OVMF/OVMF_CODE_4M.fd"))
        );
    }

    #[test]
    fn firmware_request_overrides_config_default() {
        let mut c = cfg();
        c.qemu_ovmf_code = Some("/usr/share/OVMF/config-default.fd".into());
        let mut r = req(2048);
        r.firmware = Some("/usr/share/OVMF/request-wins.fd".into());
        let args = build_args(&c, &r, &ctx(), &[]).unwrap();
        let joined = args.join(" ");
        assert!(joined.contains("file=/usr/share/OVMF/request-wins.fd"));
        assert!(!joined.contains("config-default.fd"));
    }

    #[test]
    fn tpm_disabled_omits_chardev_tpmdev_device() {
        let args = build_args(&cfg(), &req(2048), &ctx(), &[]).unwrap();
        assert!(!args.iter().any(|a| a.contains("chrtpm")));
        assert!(!args.iter().any(|a| a.contains("tpmdev")));
        assert!(!args.iter().any(|a| a.contains("tpm-crb")));
    }

    #[test]
    fn tpm_enabled_adds_chardev_tpmdev_device() {
        let mut r = req(2048);
        r.tpm = Some(true);
        let args = build_args(&cfg(), &r, &ctx(), &[]).unwrap();
        let joined = args.join(" ");
        assert!(joined.contains("socket,id=chrtpm,path=/tmp/eph-fixture/swtpm.sock"));
        assert!(joined.contains("emulator,id=tpm0,chardev=chrtpm"));
        assert!(joined.contains("tpm-crb,tpmdev=tpm0"));
    }

    #[test]
    fn tpm_is_independent_of_firmware() {
        // A TPM is useful under legacy BIOS too (measured boot, disk
        // encryption unseal) -- setting tpm without firmware must not
        // pull in any pflash/smm args.
        let mut r = req(2048);
        r.tpm = Some(true);
        let args = build_args(&cfg(), &r, &ctx(), &[]).unwrap();
        assert!(!args.iter().any(|a| a.contains("if=pflash")));
        assert!(args.iter().any(|a| a.contains("chrtpm")));
    }

    #[test]
    fn direct_tap_with_prepared_fd_is_attached_by_fd_not_ifname() {
        // A tap in a foreign netns cannot be opened by name from QEMU's own
        // namespace, so the daemon passes an inherited fd instead.
        let mut c = ctx();
        c.network.spec = NetworkSpec::Tap {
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
        c.network.tap_fd = Some(9);
        let args = build_args(&cfg(), &req(2048), &c, &[]).unwrap();
        assert!(args.iter().any(|a| a == "tap,id=net0,fd=9"), "{args:?}");
        assert!(!args.iter().any(|a| a.contains("ifname=")), "{args:?}");
        assert!(args.iter().any(|a| {
            a.starts_with("virtio-net-pci,netdev=net0") && a.contains("mac=02:00:00:00:00:01")
        }));
    }

    #[test]
    fn netns_extra_nics_are_attached_by_inherited_fd() {
        let mut c = ctx();
        c.network.spec = NetworkSpec::Tap {
            tap_name: Some("tap0".into()),
            bridge: None,
            mac: None,
            netns: true,
            direct: None,
            extra: vec![fluxvm_core::model::ExtraNic {
                bridge: "br0".into(),
                mac: Some("02:00:00:00:00:02".into()),
                tap_name: Some("hn1abcdef".into()),
                direct: None,
            }],
            vnet: None,
        };
        c.network.extra_tap_fds = vec![Some(11)];
        let args = build_args(&cfg(), &req(2048), &c, &[]).unwrap();
        assert!(args.iter().any(|a| a == "tap,id=net1,fd=11"), "{args:?}");
        assert!(
            !args.iter().any(|a| a.contains("ifname=hn1abcdef")),
            "{args:?}"
        );
        assert!(args.iter().any(|a| {
            a.starts_with("virtio-net-pci,netdev=net1,id=nic1,bus=hotplug-pcie-1")
                && a.contains("mac=02:00:00:00:00:02")
        }));
    }

    #[test]
    fn bridged_tap_without_fd_still_uses_ifname() {
        let mut c = ctx();
        c.network.spec = NetworkSpec::Tap {
            tap_name: Some("tap0".into()),
            bridge: Some("br0".into()),
            mac: None,
            netns: false,
            direct: None,
            extra: vec![],
            vnet: None,
        };
        c.network.tap_fd = None;
        let args = build_args(&cfg(), &req(2048), &c, &[]).unwrap();
        assert!(
            args.iter()
                .any(|a| a == "tap,id=net0,ifname=tap0,script=no,downscript=no")
        );
    }
}

#[cfg(test)]
mod snapshot_save_tests {
    use super::*;
    use fluxvm_core::model::{CreateVmRequest, NetworkSpec, StorageBackend, VmStatus};
    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;

    fn vm_record(workspace: PathBuf, status: VmStatus) -> VmRecord {
        VmRecord {
            id: uuid::Uuid::new_v4(),
            name: "fixture".into(),
            backend: BackendKind::Qemu,
            status,
            pid: None,
            created_at: chrono::Utc::now(),
            expires_at: None,
            workspace: workspace.clone(),
            disk: workspace.join("root.qcow2"),
            seed_disk: None,
            tap_name: None,
            control_socket: None,
            log_path: workspace.join("console.log"),
            error: None,
            request: CreateVmRequest {
                apple: None,
                name: "fixture".into(),
                tenant: None,
                created_by_token: None,
                backend: BackendKind::Qemu,
                image: PathBuf::from("/tmp/base.qcow2"),
                vcpus: 1,
                memory_mib: 512,
                max_vcpus: None,
                max_memory_mib: None,
                loadvm_tag: None,
                disk_size_gib: None,
                kernel: None,
                initrd: None,
                firmware: None,
                kernel_args: None,
                network: NetworkSpec::None,
                cloud_init: None,
                ttl_seconds: None,
                extra_args: vec![],
                shared_memory: false,
                root_disk_io: None,
                disk_hotplug_ports: None,
                agent: None,
                qga: None,
                hyperv: false,
                storage: StorageBackend::Default,
                shared_folders: vec![],
                data_disks: vec![],
                pci_hotplug: false,
                cdroms: vec![],
                numa_node: None,
                cpuset: None,
                hugepages: None,
                vfio_devices: vec![],
                numa: vec![],
                balloon: None,
                run_strategy: None,
                on_crash: None,
                power_schedule: None,
                pod_uid: None,
                secure_boot: None,
                tpm: None,
                security_profile: Default::default(),
                measurement_policy: None,
                net_mbit_limit: None,
                net_pps_limit: None,
                blk_mbit_limit: None,
                blk_ops_limit: None,
                egress: None,
                cpu_template: None,
            },
            guest_cid: None,
            jail_path: None,
            vsock_socket: None,
            qga_socket: None,
            cgroup_path: None,
            netns: None,
            lvm_lv: None,
            nbd_pid: None,
            virtiofsd_pids: vec![],
            swtpm_pid: None,
            dhcp_leasefile: None,
            guest_ip: None,
            requested_security_profile: Default::default(),
            achieved_security_profile: Default::default(),
            security_evidence: None,
            labels: Default::default(),
            hibernation: None,
        }
    }

    /// Serves one QMP connection per step, replying `{"return": reply}`
    /// for a successful step or `{"error": {...}}` for a failing one --
    /// mirrors `qmp::hotplug_tests::serve_script`, which lives in a
    /// different module and isn't reusable from here.
    async fn serve_steps(listener: UnixListener, steps: Vec<(&'static str, Result<Value, ()>)>) {
        for (expect_command, outcome) in steps {
            let (stream, _) = listener.accept().await.unwrap();
            let (read_half, mut write_half) = stream.into_split();
            let mut reader = BufReader::new(read_half);

            write_half
                .write_all(b"{\"QMP\":{\"version\":{}}}\n")
                .await
                .unwrap();
            let mut caps = String::new();
            reader.read_line(&mut caps).await.unwrap();
            write_half.write_all(b"{\"return\":{}}\n").await.unwrap();

            let mut req = String::new();
            reader.read_line(&mut req).await.unwrap();
            let req: Value = serde_json::from_str(&req).unwrap();
            assert_eq!(req["execute"], expect_command, "unexpected command");

            let resp = match outcome {
                Ok(reply) => json!({"return": reply}),
                Err(()) => json!({"error": {"class": "GenericError", "desc": "boom"}}),
            };
            write_half
                .write_all(format!("{resp}\n").as_bytes())
                .await
                .unwrap();
        }
    }

    /// A QEMU whose monitor is busy: each connection gets the greeting, and its
    /// command the reply scripted for it, or none at all (`None`).
    fn serve_busy(
        listener: UnixListener,
        steps: Vec<(&'static str, Option<Value>)>,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut unanswered = Vec::new();
            for (expect_command, reply) in steps {
                let (stream, _) = listener.accept().await.unwrap();
                let (read_half, mut write_half) = stream.into_split();
                let mut reader = BufReader::new(read_half);
                write_half.write_all(b"{\"QMP\":{}}\n").await.unwrap();
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                write_half.write_all(b"{\"return\":{}}\n").await.unwrap();
                line.clear();
                reader.read_line(&mut line).await.unwrap();
                assert!(line.contains(expect_command), "{expect_command}: {line}");
                match reply {
                    Some(reply) => {
                        let resp = format!("{}\n", json!({"return": reply}));
                        write_half.write_all(resp.as_bytes()).await.unwrap();
                    }
                    None => unanswered.push((reader, write_half)),
                }
            }
        })
    }

    const SHORT: SnapshotTimeouts = SnapshotTimeouts {
        command: Duration::from_millis(200),
        save: Duration::from_millis(600),
    };

    #[tokio::test]
    async fn a_save_that_times_out_still_resumes_a_busy_qemu() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("qmp.sock");
        let server = serve_busy(
            UnixListener::bind(&sock).unwrap(),
            vec![
                ("stop", Some(json!({}))),
                ("savevm", None),
                ("cont", None),
                ("cont", Some(json!({}))),
            ],
        );
        let err = save_paused(&sock, Some(std::process::id()), true, "tag1", SHORT)
            .await
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("timed out"), "{msg}");
        assert!(msg.contains("did not finish within"), "{msg}");
        server.await.unwrap();
    }

    /// The caller of a hung `savevm` is answered after the save budget, not
    /// after a second one spent on `cont`, which still reaches QEMU.
    #[tokio::test]
    async fn a_hung_save_answers_the_caller_before_the_cleanup_ends() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("qmp.sock");
        let server = serve_busy(
            UnixListener::bind(&sock).unwrap(),
            vec![
                ("stop", Some(json!({}))),
                ("savevm", None),
                ("cont", None),
                ("cont", Some(json!({}))),
            ],
        );
        let timeouts = SnapshotTimeouts {
            command: Duration::from_millis(200),
            save: Duration::from_secs(2),
        };
        let started = std::time::Instant::now();
        let me = Some(std::process::id());
        save_paused(&sock, me, true, "tag1", timeouts)
            .await
            .unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(4));
        tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .expect("no cleanup after the caller was answered")
            .unwrap();
    }

    #[tokio::test]
    async fn a_stop_that_times_out_is_followed_by_a_resume() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("qmp.sock");
        let server = serve_busy(
            UnixListener::bind(&sock).unwrap(),
            vec![("stop", None), ("cont", Some(json!({})))],
        );
        let err = save_paused(&sock, Some(std::process::id()), true, "tag1", SHORT)
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("was not taken"), "{err:#}");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_caller_that_gives_up_does_not_leave_the_vm_paused() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("qmp.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let (saving, started) = tokio::sync::oneshot::channel();
        let (finish, finished) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read_half, mut write_half) = stream.into_split();
            let mut reader = BufReader::new(read_half);
            write_half.write_all(b"{\"QMP\":{}}\n").await.unwrap();
            let mut line = String::new();
            for _ in 0..2 {
                reader.read_line(&mut line).await.unwrap();
                write_half.write_all(b"{\"return\":{}}\n").await.unwrap();
            }
            assert!(line.contains("\"stop\""), "{line}");
            let (stream, _) = listener.accept().await.unwrap();
            let (read_half, mut write_half) = stream.into_split();
            let mut reader = BufReader::new(read_half);
            write_half.write_all(b"{\"QMP\":{}}\n").await.unwrap();
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            write_half.write_all(b"{\"return\":{}}\n").await.unwrap();
            reader.read_line(&mut line).await.unwrap();
            saving.send(()).unwrap();
            finished.await.unwrap();
            write_half.write_all(b"{\"return\":\"\"}\n").await.unwrap();
            serve_steps(listener, vec![("cont", Ok(json!({})))]).await;
        });
        let mut vm = vm_record(dir.path().to_path_buf(), VmStatus::Running);
        vm.control_socket = Some(sock);
        let config = Config::default();
        tokio::select! {
            r = snapshot_save(&config, &vm, "tag1") => panic!("saved too soon: {r:?}"),
            r = started => r.unwrap(),
        }
        finish.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .expect("no `cont` after the caller gave up")
            .unwrap();
    }

    #[tokio::test]
    async fn an_error_savevm_prints_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("qmp.sock");
        let server = serve_busy(
            UnixListener::bind(&sock).unwrap(),
            vec![("savevm", Some(json!("Error: No space left on device\r\n")))],
        );
        let err = save_paused(&sock, None, false, "tag1", SHORT)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("No space left"), "{err:#}");
        server.await.unwrap();
    }

    #[tokio::test]
    async fn resumes_after_a_successful_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("qmp.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();
        let server = tokio::spawn(serve_steps(
            listener,
            vec![
                ("stop", Ok(json!({}))),
                ("human-monitor-command", Ok(json!({}))),
                ("cont", Ok(json!({}))),
            ],
        ));

        let vm = vm_record(dir.path().to_path_buf(), VmStatus::Running);
        snapshot_save(&Config::default(), &vm, "tag1")
            .await
            .unwrap();
        server.await.unwrap();
    }

    #[tokio::test]
    async fn reports_resume_failure_after_a_successful_snapshot() {
        // Regression test: this used to discard `cont`'s error entirely
        // (`let _ = ...`) and return `Ok(())` here, even though the VM was
        // left paused instead of running.
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("qmp.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();
        let server = tokio::spawn(serve_steps(
            listener,
            vec![
                ("stop", Ok(json!({}))),
                ("human-monitor-command", Ok(json!({}))),
                ("cont", Err(())),
            ],
        ));

        let vm = vm_record(dir.path().to_path_buf(), VmStatus::Running);
        let err = snapshot_save(&Config::default(), &vm, "tag1")
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("failed to resume"),
            "unexpected error: {err}"
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn reports_both_failures_when_savevm_and_resume_both_fail() {
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("qmp.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();
        let server = tokio::spawn(serve_steps(
            listener,
            vec![
                ("stop", Ok(json!({}))),
                ("human-monitor-command", Err(())),
                ("cont", Err(())),
            ],
        ));

        let vm = vm_record(dir.path().to_path_buf(), VmStatus::Running);
        let err = snapshot_save(&Config::default(), &vm, "tag1")
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("also failed to resume"),
            "unexpected error: {msg}"
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn does_not_touch_stop_or_cont_when_vm_is_already_paused() {
        let dir = tempfile::tempdir().unwrap();
        let sock_path = dir.path().join("qmp.sock");
        let listener = UnixListener::bind(&sock_path).unwrap();
        // Only `savevm` should be sent -- a Paused VM was never told to
        // `stop` and must never be told to `cont` either.
        let server = tokio::spawn(serve_steps(
            listener,
            vec![("human-monitor-command", Ok(json!({})))],
        ));

        let vm = vm_record(dir.path().to_path_buf(), VmStatus::Paused);
        snapshot_save(&Config::default(), &vm, "tag1")
            .await
            .unwrap();
        server.await.unwrap();
    }

    /// A QEMU monitor that records the HMP command line it was sent and answers with `reply`.
    fn serve_hmp(listener: UnixListener, reply: &'static str) -> tokio::task::JoinHandle<String> {
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read_half, mut write_half) = stream.into_split();
            let mut reader = BufReader::new(read_half);
            write_half.write_all(b"{\"QMP\":{}}\n").await.unwrap();
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            write_half.write_all(b"{\"return\":{}}\n").await.unwrap();
            line.clear();
            reader.read_line(&mut line).await.unwrap();
            let req: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(req["execute"], "human-monitor-command");
            write_half
                .write_all(format!("{}\n", json!({"return": reply})).as_bytes())
                .await
                .unwrap();
            req["arguments"]["command-line"]
                .as_str()
                .unwrap()
                .to_string()
        })
    }

    #[tokio::test]
    async fn hostfwd_add_sends_the_same_rule_as_the_command_line() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("qmp.sock");
        let server = serve_hmp(UnixListener::bind(&sock).unwrap(), "");
        let rule = qmp::hostfwd_rule("tcp", "0.0.0.0".parse().unwrap(), 20022, 22);
        qmp::hostfwd(&sock, true, &rule, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(
            server.await.unwrap(),
            "hostfwd_add net0 tcp:0.0.0.0:20022-:22"
        );
    }

    #[tokio::test]
    async fn hostfwd_remove_accepts_qemus_success_text_and_not_its_not_found_text() {
        for (reply, ok) in [
            (
                "host forwarding rule for tcp:127.0.0.1:2299 removed\r\n",
                true,
            ),
            (
                "host forwarding rule for tcp:127.0.0.1:2299 not found\r\n",
                false,
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let sock = dir.path().join("qmp.sock");
            let server = serve_hmp(UnixListener::bind(&sock).unwrap(), reply);
            let rule = qmp::hostfwd_rule("tcp", "127.0.0.1".parse().unwrap(), 2299, 22);
            let out = qmp::hostfwd(&sock, false, &rule, Duration::from_secs(5)).await;
            assert_eq!(out.is_ok(), ok, "{reply}: {out:?}");
            assert_eq!(
                server.await.unwrap(),
                "hostfwd_remove net0 tcp:127.0.0.1:2299"
            );
        }
    }

    #[tokio::test]
    async fn hostfwd_remove_and_hmp_failure_text_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("qmp.sock");
        let server = serve_hmp(
            UnixListener::bind(&sock).unwrap(),
            "Could not set up host forwarding rule 'tcp:127.0.0.1:22-:22'\r\n",
        );
        let rule = qmp::hostfwd_rule("tcp", "127.0.0.1".parse().unwrap(), 22, 22);
        let err = qmp::hostfwd(&sock, false, &rule, Duration::from_secs(5))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Could not set up"), "{err:#}");
        assert_eq!(
            server.await.unwrap(),
            "hostfwd_remove net0 tcp:127.0.0.1:22"
        );
    }
}
