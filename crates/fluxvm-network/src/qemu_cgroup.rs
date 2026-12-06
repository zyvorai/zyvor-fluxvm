// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Sentinel Set 7S: per-VM device-cgroup + outbound-IP hardening for the
//! QEMU/VMM process itself, layered onto the same `fluxvm.slice/{id}.scope`
//! cgroup `fluxvm-cgroup::CgroupManager::create_and_migrate` already creates
//! for cpu/memory/pids/io control. See `bpf/fluxvm_qemu_device.bpf.c` and
//! `bpf/fluxvm_qemu_egress.bpf.c` for what each program actually enforces
//! and why a general host-process LSM was deliberately not built instead.

use anyhow::{Context, Result, bail};
use fluxvm_core::config::DataplaneConfig;
use std::{
    fs,
    os::unix::fs::{FileTypeExt, MetadataExt},
    path::{Path, PathBuf},
};
use uuid::Uuid;

use crate::ebpf::{bpftool_map_update, require_bpftool, run, vm_pin_dir};

const BPF_DEVCG_DEV_BLOCK: u32 = 1;
const BPF_DEVCG_DEV_CHAR: u32 = 2;
const BPF_DEVCG_ACC_MKNOD: u32 = 1;
const BPF_DEVCG_ACC_READ: u32 = 2;
const BPF_DEVCG_ACC_WRITE: u32 = 4;
const BPF_DEVCG_ACC_ALL: u32 = BPF_DEVCG_ACC_MKNOD | BPF_DEVCG_ACC_READ | BPF_DEVCG_ACC_WRITE;
/// Must match `FLUXVM_QEMU_MAX_DEVICES` in `bpf/fluxvm_qemu_device.bpf.c`.
const MAX_DEVICES: usize = 8;

/// One allowlist entry: a device number, its type and the access allowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DevRule {
    major: u32,
    minor: u32,
    dev_type: u32,
    access: u32,
}

impl DevRule {
    fn char((major, minor): (u32, u32)) -> Self {
        Self {
            major,
            minor,
            dev_type: BPF_DEVCG_DEV_CHAR,
            access: BPF_DEVCG_ACC_ALL,
        }
    }

    fn block((major, minor): (u32, u32)) -> Self {
        Self {
            major,
            minor,
            dev_type: BPF_DEVCG_DEV_BLOCK,
            access: BPF_DEVCG_ACC_READ | BPF_DEVCG_ACC_WRITE,
        }
    }
}

pub(crate) fn qemu_pin_dir(root: &Path, id: Uuid) -> PathBuf {
    vm_pin_dir(root, id).join("qemu")
}

/// glibc `<sys/sysmacros.h>` major()/minor() encoding — not exposed by the
/// `libc` crate (they're header macros in glibc, not real ABI symbols), so
/// reimplemented directly against `st_rdev`'s documented bit layout.
fn major_minor(rdev: u64) -> (u32, u32) {
    let major = (((rdev >> 8) & 0xfff) as u32) | (((rdev >> 32) & 0xffff_f000) as u32);
    let minor = ((rdev & 0xff) as u32) | (((rdev >> 12) & 0xffff_ff00) as u32);
    (major, minor)
}

fn resolve_device(path: &str) -> Result<Option<(u32, u32)>> {
    match fs::metadata(path) {
        Ok(meta) => Ok(Some(major_minor(meta.rdev()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("statting {path}")),
    }
}

/// Resolves `/dev/vfio/<group>` for a `CreateVmRequest::vfio_devices` entry
/// (a PCI BDF such as `0000:01:00.0`, or a mediated device UUID) via its
/// `iommu_group` sysfs symlink. Returns `None` rather than erroring
/// when the device or its group can't be resolved: a broken passthrough
/// device should fail loudly at the actual `-device vfio-pci` QEMU argument
/// (`crates/fluxvm-qemu`), not silently as a missing device-cgroup allowlist
/// entry that a caller might not even notice.
fn resolve_vfio_group_device(dev: &str) -> Option<String> {
    let dev = dev.trim().to_ascii_lowercase();
    let link = if fluxvm_core::mdev::valid_mdev_uuid(&dev) {
        format!("/sys/bus/mdev/devices/{dev}/iommu_group")
    } else {
        format!("/sys/bus/pci/devices/{dev}/iommu_group")
    };
    let target = fs::read_link(link).ok()?;
    let group = target.file_name()?.to_str()?;
    Some(format!("/dev/vfio/{group}"))
}

/// The block device `path` resolves to, or `None` for a regular file (or a
/// path that no longer exists).
fn resolve_block_device(path: &Path) -> Option<(u32, u32)> {
    let meta = fs::metadata(path).ok()?;
    meta.file_type()
        .is_block_device()
        .then(|| major_minor(meta.rdev()))
}

fn check_device_count(rules: &[DevRule]) -> Result<()> {
    if rules.len() > MAX_DEVICES {
        bail!(
            "VM requests {} device-cgroup allowlist entries, more than the eBPF map supports ({MAX_DEVICES})",
            rules.len()
        );
    }
    Ok(())
}

/// The allowlist for a VM: the fixed character devices, its VFIO groups and
/// the VFIO container when it has any, and the host block devices its disks are (a root disk or data disk on
/// `/dev/...`, directly or through a symlink).
fn collect_device_rules(vfio_devices: &[String], disks: &[PathBuf]) -> Result<Vec<DevRule>> {
    let mut rules = Vec::new();
    for path in ["/dev/kvm", "/dev/vhost-vsock", "/dev/net/tun"] {
        match resolve_device(path)? {
            Some(rule) => rules.push(DevRule::char(rule)),
            None => tracing::warn!(
                path,
                "Set 7S device-cgroup allowlist target does not exist on this host"
            ),
        }
    }
    for bdf in vfio_devices {
        if let Some(vfio_path) = resolve_vfio_group_device(bdf)
            && let Some(rule) = resolve_device(&vfio_path)?
        {
            rules.push(DevRule::char(rule));
        }
    }
    // QEMU opens the VFIO container before any group, so a VM with
    // passthrough needs it as well.
    if !vfio_devices.is_empty()
        && let Some(rule) = resolve_device("/dev/vfio/vfio")?
    {
        rules.push(DevRule::char(rule));
    }
    for disk in disks {
        if let Some(dev) = resolve_block_device(disk) {
            let rule = DevRule::block(dev);
            if !rules.contains(&rule) {
                rules.push(rule);
            }
        }
    }
    check_device_count(&rules)?;
    Ok(rules)
}

fn encode_device_rules(rules: &[DevRule]) -> Vec<u8> {
    // Must match struct fluxvm_qemu_dev_rules in bpf/fluxvm_qemu_device.bpf.c:
    // u32 n, then MAX_DEVICES x (major, minor, dev_type, access_mask).
    let mut value = Vec::with_capacity(4 + MAX_DEVICES * 16);
    value.extend_from_slice(&(rules.len() as u32).to_ne_bytes());
    for r in rules {
        value.extend_from_slice(&r.major.to_ne_bytes());
        value.extend_from_slice(&r.minor.to_ne_bytes());
        value.extend_from_slice(&r.dev_type.to_ne_bytes());
        value.extend_from_slice(&r.access.to_ne_bytes());
    }
    for _ in rules.len()..MAX_DEVICES {
        value.extend_from_slice(&[0u8; 16]);
    }
    value
}

/// Attach both Set 7S programs to `cgroup_path` (already created by
/// `fluxvm_cgroup::CgroupManager::create_and_migrate`). Called right after
/// that succeeds. Errors here are the caller's to treat as best-effort (like
/// `VmManager::attach_cgroup` already treats cgroup creation itself) — this
/// is defense-in-depth layered on top of the cgroup, not the cgroup/VM
/// launch itself, so a failure should be logged, not fail the VM.
///
/// The two halves are separate: the device allowlist is attached first, and a
/// kernel that will not load or attach the egress filter still leaves the
/// device allowlist in force. The egress failure is returned all the same.
///
/// `disks` are the VM's root and data disk paths; those that are host block
/// devices are allowed read-write.
pub fn attach(
    cfg: &DataplaneConfig,
    id: Uuid,
    cgroup_path: &Path,
    vfio_devices: &[String],
    disks: &[PathBuf],
    egress: &crate::qemu_egress::QemuEgressPolicy,
) -> Result<()> {
    require_bpftool()?;
    let obj_dir = cfg
        .bpf_object
        .parent()
        .context("dataplane bpf_object path has no parent directory")?;
    let pin_dir = qemu_pin_dir(&cfg.pin_root, id);
    // Best-effort cleanup of a stale prior attach (e.g. a crashed daemon
    // reattaching on reconcile) before creating fresh pins.
    let _ = detach_inner(&pin_dir, cgroup_path);

    attach_halves(
        || {
            attach_device(obj_dir, &pin_dir, cgroup_path, vfio_devices, disks).inspect_err(|_| {
                let _ = fs::remove_dir_all(&pin_dir);
            })
        },
        || {
            attach_egress(obj_dir, &pin_dir, cgroup_path).inspect_err(|_| {
                remove_egress_pins(&pin_dir);
            })
        },
    )?;

    // The program starts in loopback-only mode (an unset map reads as mode 0), so a
    // failure here leaves the VM at the safe default rather than open.
    if let Err(e) = crate::qemu_egress::apply(&pin_dir, egress) {
        tracing::warn!(vm = %id, error = %e, "QEMU egress policy apply failed; VM stays loopback-only");
    }

    Ok(())
}

/// Run the two halves of [`attach`] in order. A device failure is returned as it
/// is and the egress half is not tried; an egress failure leaves the device half
/// attached and says so.
fn attach_halves(
    device: impl FnOnce() -> Result<()>,
    egress: impl FnOnce() -> Result<()>,
) -> Result<()> {
    device()?;
    egress().map_err(|e| {
        // Only `e`'s own message: its causes hold bpftool's whole verifier log.
        let msg =
            format!("QEMU egress filter not attached (the device allowlist stays attached): {e}");
        e.context(msg)
    })
}

fn require_object(obj_dir: &Path, name: &str) -> Result<PathBuf> {
    let obj = obj_dir.join(name);
    if !obj.exists() {
        bail!("Set 7S eBPF object not found at {}", obj.display());
    }
    Ok(obj)
}

/// Load `obj`, pin the program as `progs/{name}` with its maps under `maps/`.
fn load_pinned(obj: &Path, pin_dir: &Path, name: &str, prog_type: &str) -> Result<PathBuf> {
    let prog_dir = pin_dir.join("progs");
    let map_dir = pin_dir.join("maps");
    fs::create_dir_all(&prog_dir).with_context(|| format!("creating {}", prog_dir.display()))?;
    fs::create_dir_all(&map_dir).with_context(|| format!("creating {}", map_dir.display()))?;
    let pin = prog_dir.join(name);
    run(
        "bpftool",
        &[
            "prog".into(),
            "load".into(),
            obj.display().to_string(),
            pin.display().to_string(),
            "type".into(),
            prog_type.into(),
            "pinmaps".into(),
            map_dir.display().to_string(),
        ],
    )
    .with_context(|| format!("loading {name}"))?;
    Ok(pin)
}

fn cgroup_attach(cgroup_path: &Path, attach_type: &str, pin: &Path) -> Result<()> {
    run(
        "bpftool",
        &[
            "cgroup".into(),
            "attach".into(),
            cgroup_path.display().to_string(),
            attach_type.into(),
            "pinned".into(),
            pin.display().to_string(),
        ],
    )
}

fn attach_device(
    obj_dir: &Path,
    pin_dir: &Path,
    cgroup_path: &Path,
    vfio_devices: &[String],
    disks: &[PathBuf],
) -> Result<()> {
    let obj = require_object(obj_dir, "fluxvm_qemu_device.bpf.o")?;
    let pin = load_pinned(&obj, pin_dir, "fluxvm_qemu_device", "cgroup/dev")?;
    let rules = collect_device_rules(vfio_devices, disks)?;
    bpftool_map_update(
        &pin_dir.join("maps").join("fluxvm_qemu_dev"),
        &0u32.to_ne_bytes(),
        &encode_device_rules(&rules),
    )
    .context("populating fluxvm_qemu_dev")?;
    cgroup_attach(cgroup_path, "device", &pin).context("attaching fluxvm_qemu_device to cgroup")
}

fn attach_egress(obj_dir: &Path, pin_dir: &Path, cgroup_path: &Path) -> Result<()> {
    let obj = require_object(obj_dir, "fluxvm_qemu_egress.bpf.o")?;
    let pin = load_pinned(&obj, pin_dir, "fluxvm_qemu_egress", "cgroup_skb/egress")?;
    cgroup_attach(cgroup_path, "egress", &pin).context("attaching fluxvm_qemu_egress to cgroup")
}

/// Drop whatever the egress half pinned, leaving the device half's pins alone.
fn remove_egress_pins(pin_dir: &Path) {
    let _ = fs::remove_file(pin_dir.join("progs").join("fluxvm_qemu_egress"));
    for map in ["fluxvm_qemu_cfg", "fluxvm_qemu_allow4", "fluxvm_qemu_seen"] {
        let _ = fs::remove_file(pin_dir.join("maps").join(map));
    }
}

/// Re-program a running VM's egress policy. Errors if the VM's egress program has no policy
/// maps (started by a build that predates them).
pub fn set_egress(
    cfg: &DataplaneConfig,
    id: Uuid,
    policy: &crate::qemu_egress::QemuEgressPolicy,
) -> Result<()> {
    crate::qemu_egress::apply(&qemu_pin_dir(&cfg.pin_root, id), policy)
}

/// Flows the VM's egress program dropped (or would drop, in audit mode).
pub fn observed_egress(
    cfg: &DataplaneConfig,
    id: Uuid,
) -> Result<Vec<crate::qemu_egress::ObservedFlow>> {
    crate::qemu_egress::observed(&qemu_pin_dir(&cfg.pin_root, id))
}

/// The mode and rules the kernel is enforcing right now.
pub fn programmed_egress(
    cfg: &DataplaneConfig,
    id: Uuid,
) -> Result<crate::qemu_egress::QemuEgressPolicy> {
    crate::qemu_egress::programmed(&qemu_pin_dir(&cfg.pin_root, id))
}

/// Rewrite a running VM's device allowlist for its current `disks`: before a
/// block device is hot-added, and after one is detached. A VM without the
/// Set 7S programs (legacy dataplane, or attach failed) is left alone.
pub fn update(
    cfg: &DataplaneConfig,
    id: Uuid,
    vfio_devices: &[String],
    disks: &[PathBuf],
) -> Result<()> {
    let map = qemu_pin_dir(&cfg.pin_root, id)
        .join("maps")
        .join("fluxvm_qemu_dev");
    if !map.exists() {
        return Ok(());
    }
    let rules = collect_device_rules(vfio_devices, disks)?;
    bpftool_map_update(&map, &0u32.to_ne_bytes(), &encode_device_rules(&rules))
        .context("updating fluxvm_qemu_dev")
}

/// Detach both programs from `cgroup_path` and remove their pins. Call this
/// before removing the cgroup itself (cgroup v2 detaches attached programs
/// automatically on cgroup removal, but leaves the bpffs pins behind).
pub fn detach(cfg: &DataplaneConfig, id: Uuid, cgroup_path: &Path) -> Result<()> {
    detach_inner(&qemu_pin_dir(&cfg.pin_root, id), cgroup_path)
}

fn detach_inner(pin_dir: &Path, cgroup_path: &Path) -> Result<()> {
    let prog_dir = pin_dir.join("progs");
    for (attach_type, name) in [
        ("device", "fluxvm_qemu_device"),
        ("egress", "fluxvm_qemu_egress"),
    ] {
        let pin = prog_dir.join(name);
        if pin.exists() {
            let _ = run(
                "bpftool",
                &[
                    "cgroup".into(),
                    "detach".into(),
                    cgroup_path.display().to_string(),
                    attach_type.into(),
                    "pinned".into(),
                    pin.display().to_string(),
                ],
            );
        }
    }
    if pin_dir.exists() {
        fs::remove_dir_all(pin_dir).with_context(|| format!("removing {}", pin_dir.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // LANANA numbers are a Linux convention; macOS encodes device numbers differently.
    #[cfg(target_os = "linux")]
    #[test]
    fn major_minor_matches_known_devices() {
        // /dev/null and /dev/zero are LANANA-fixed at 1:3 and 1:5.
        let null = fs::metadata("/dev/null");
        let zero = fs::metadata("/dev/zero");
        if let (Ok(null), Ok(zero)) = (null, zero) {
            assert_eq!(major_minor(null.rdev()), (1, 3));
            assert_eq!(major_minor(zero.rdev()), (1, 5));
        }
    }

    #[test]
    fn encode_device_rules_matches_bpf_struct_layout() {
        let value = encode_device_rules(&[DevRule::char((10, 232)), DevRule::block((259, 1))]);
        assert_eq!(value.len(), 4 + MAX_DEVICES * 16);
        assert_eq!(&value[0..4], &2u32.to_ne_bytes());
        assert_eq!(&value[4..8], &10u32.to_ne_bytes());
        assert_eq!(&value[8..12], &232u32.to_ne_bytes());
        assert_eq!(&value[12..16], &BPF_DEVCG_DEV_CHAR.to_ne_bytes());
        assert_eq!(&value[16..20], &BPF_DEVCG_ACC_ALL.to_ne_bytes());
        assert_eq!(&value[20..24], &259u32.to_ne_bytes());
        assert_eq!(&value[28..32], &BPF_DEVCG_DEV_BLOCK.to_ne_bytes());
        assert_eq!(
            &value[32..36],
            &(BPF_DEVCG_ACC_READ | BPF_DEVCG_ACC_WRITE).to_ne_bytes()
        );
        // Unused trailing slots are zeroed.
        assert!(value[36..].iter().all(|&b| b == 0));
    }

    #[test]
    fn egress_failure_keeps_the_device_half_and_is_reported() {
        let mut device_ran = false;
        let err = attach_halves(
            || {
                device_ran = true;
                Ok(())
            },
            || Err(anyhow::anyhow!("E2BIG").context("loading fluxvm_qemu_egress")),
        )
        .unwrap_err();
        assert!(device_ran);
        // The scheduler logs only the outermost message, so it names the step.
        let shown = err.to_string();
        assert!(shown.contains("device allowlist stays attached"), "{shown}");
        assert!(shown.contains("loading fluxvm_qemu_egress"), "{shown}");
        assert_eq!(err.root_cause().to_string(), "E2BIG");
    }

    #[test]
    fn device_failure_stops_before_the_egress_half() {
        let mut egress_ran = false;
        let err = attach_halves(
            || Err(anyhow::anyhow!("no device program")),
            || {
                egress_ran = true;
                Ok(())
            },
        )
        .unwrap_err();
        assert!(!egress_ran);
        assert_eq!(err.to_string(), "no device program");
    }

    #[test]
    fn removing_egress_pins_leaves_device_pins() {
        let dir = std::env::temp_dir().join(format!("qemu-pins-{}", Uuid::new_v4()));
        let pins = [
            "progs/fluxvm_qemu_device",
            "progs/fluxvm_qemu_egress",
            "maps/fluxvm_qemu_dev",
            "maps/fluxvm_qemu_cfg",
            "maps/fluxvm_qemu_allow4",
            "maps/fluxvm_qemu_seen",
        ];
        for pin in pins {
            fs::create_dir_all(dir.join(pin).parent().unwrap()).unwrap();
            fs::write(dir.join(pin), b"").unwrap();
        }
        remove_egress_pins(&dir);
        let left: Vec<&str> = pins.into_iter().filter(|p| dir.join(p).exists()).collect();
        assert_eq!(left, ["progs/fluxvm_qemu_device", "maps/fluxvm_qemu_dev"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn too_many_devices_is_rejected() {
        let over_cap: Vec<DevRule> = (0..MAX_DEVICES as u32 + 1)
            .map(|i| DevRule::char((10, i)))
            .collect();
        assert!(check_device_count(&over_cap).is_err());
        let at_cap: Vec<DevRule> = (0..MAX_DEVICES as u32)
            .map(|i| DevRule::char((10, i)))
            .collect();
        assert!(check_device_count(&at_cap).is_ok());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn regular_files_are_not_block_rules() {
        let dir = std::env::temp_dir().join(format!("qemu-cgroup-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("disk.raw");
        fs::write(&file, b"").unwrap();
        let link = dir.join("link.raw");
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert_eq!(resolve_block_device(&file), None);
        assert_eq!(resolve_block_device(&link), None);
        assert_eq!(resolve_block_device(&dir.join("missing")), None);
        let _ = fs::remove_dir_all(&dir);
    }
}
