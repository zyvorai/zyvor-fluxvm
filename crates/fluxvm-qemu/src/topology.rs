// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! What a snapshot needs from the machine it is loaded into.
//!
//! `-loadvm` loads saved state only into the same set of devices at the same
//! addresses. A running VM can differ from what its record boots: hot-added
//! vCPUs and DIMMs are not on the record, and a NIC or SCSI disk added live can
//! sit somewhere else on the next boot. So each snapshot records its devices in
//! `<workspace>/snapshot-devices/<tag>.json`, [`check`] refuses a snapshot this
//! VM can no longer reproduce, and [`apply`] puts the recorded devices back on
//! the `-loadvm` command line.
//!
//! A refusal matters because QEMU reverts the disks to the snapshot *before* it
//! loads the device state: a load that fails there has already thrown away
//! everything written since. [`DiskGuard`] covers what `check` cannot foresee.

use crate::{QMP_TIMEOUT, disks, qmp};
use anyhow::{Context, Result, bail};
use fluxvm_core::config::Config;
use fluxvm_core::model::{NetworkSpec, VmRecord};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const DIR: &str = "snapshot-devices";
const CPU_ID: &str = "cpu-hotplug-";
const DIMM_ID: &str = "dimm-hotplug-";
const NIC_PORT: &str = "hotplug-pcie-";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Topology {
    /// Boot size; hot-added vCPUs and memory are listed separately.
    pub vcpus: u8,
    pub memory_mib: u64,
    /// The versioned machine type (`pc-q35-10.2`) the VM ran as.
    #[serde(default)]
    pub machine: Option<String>,
    #[serde(default)]
    pub cpus: Vec<HotCpu>,
    #[serde(default)]
    pub dimms: Vec<HotDimm>,
    /// One entry per virtio NIC: its `hotplug-pcie-N` root port, or `None` on `pcie.0`.
    #[serde(default)]
    pub nics: Vec<Option<u8>>,
    /// Data disk name to bus.
    #[serde(default)]
    pub disks: BTreeMap<String, String>,
    /// `(scsi-id, lun)` of each SCSI data disk: a live attach numbers them in
    /// attach order, a boot in name order.
    #[serde(default)]
    pub scsi: BTreeMap<String, (u32, u32)>,
    #[serde(default)]
    pub shared_folders: usize,
    /// MiB plugged into the `virtio-mem` device.
    #[serde(default)]
    pub virtio_mem_mib: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HotCpu {
    pub driver: String,
    pub id: String,
    pub props: BTreeMap<String, i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HotDimm {
    pub id: String,
    /// Id of its `memory-backend-ram` object; also the name of its RAM in the saved state.
    pub memdev: String,
    pub size: u64,
    pub slot: i64,
    pub addr: u64,
    pub node: i64,
}

impl Topology {
    /// vCPUs including the hot-added ones.
    pub fn live_vcpus(&self) -> usize {
        usize::from(self.vcpus) + self.cpus.len()
    }

    /// Memory including the hot-added DIMMs.
    pub fn live_memory_mib(&self) -> u64 {
        self.memory_mib + self.virtio_mem_mib + self.dimms.iter().map(|d| d.size >> 20).sum::<u64>()
    }

    /// True when a machine restored from this differs from what a plain start boots.
    pub fn differs_from_boot(&self, vm: &VmRecord) -> bool {
        !self.cpus.is_empty()
            || !self.dimms.is_empty()
            || self.virtio_mem_mib != 0
            || primary_nic(&self.nics, &extra_ports(vm)) != boot_primary(vm)
    }
}

fn data_disk_buses(workspace: &Path) -> BTreeMap<String, String> {
    disks::data_disks(workspace)
        .into_iter()
        .map(|(n, _)| {
            let bus = format!("{:?}", disks::disk_io(workspace, &n).bus());
            (n, bus)
        })
        .collect()
}

/// Root ports of the extra NICs a boot of `vm` creates.
fn extra_ports(vm: &VmRecord) -> Vec<u8> {
    let NetworkSpec::Tap { extra, .. } = &vm.request.network else {
        return vec![];
    };
    extra
        .iter()
        .enumerate()
        // An unplugged slot keeps its place but has nothing in it.
        .filter(|(_, n)| n.tap_name.is_some() || n.direct.is_some() || !n.bridge.is_empty())
        .map(|(i, _)| i as u8 + 1)
        .collect()
}

/// Where a plain boot of `vm` puts its primary NIC; `None` when it has none.
fn boot_primary(vm: &VmRecord) -> Option<Option<u8>> {
    match &vm.request.network {
        NetworkSpec::None => None,
        NetworkSpec::Tap { extra, .. } => Some((!extra.is_empty()).then_some(0)),
        NetworkSpec::User { .. } | NetworkSpec::Macvtap { .. } => Some(None),
    }
}

/// The NIC of `nics` that is not one of the `extra` ones.
fn primary_nic(nics: &[Option<u8>], extra: &[u8]) -> Option<Option<u8>> {
    nics.iter()
        .copied()
        .find(|p| p.is_none_or(|p| !extra.contains(&p)))
}

/// Reads the devices of a running or paused VM.
pub async fn capture(vm: &VmRecord) -> Result<Topology> {
    let sock = crate::live_qmp_socket(vm).await?;
    let ask = |cmd: &'static str, args: Option<Value>| {
        let sock = sock.clone();
        async move { qmp::execute(&sock, cmd, args, QMP_TIMEOUT).await }
    };
    let mut t = Topology {
        vcpus: vm.request.vcpus,
        memory_mib: vm.request.memory_mib,
        machine: ask(
            "qom-get",
            Some(json!({"path": "/machine", "property": "type"})),
        )
        .await?
        .as_str()
        .map(|s| s.strip_suffix("-machine").unwrap_or(s).to_string()),
        disks: data_disk_buses(&vm.workspace),
        shared_folders: vm.request.shared_folders.len(),
        ..Default::default()
    };

    let cpus = ask("query-hotpluggable-cpus", None).await?;
    let cpus = cpus
        .as_array()
        .context("query-hotpluggable-cpus did not return an array")?;
    let boot_cpus = cpus
        .iter()
        .filter_map(|e| e["qom-path"].as_str())
        .filter(|p| !p.starts_with("/machine/peripheral/"))
        .count();
    if boot_cpus < usize::from(vm.request.vcpus) {
        bail!(
            "boot vCPUs were removed from this VM, and a snapshot of that cannot be restored; restart the VM and take the snapshot again"
        );
    }
    t.virtio_mem_mib = crate::hot_remove::virtio_mem(&sock)
        .await?
        .map_or(0, |(_, actual)| actual);
    for e in cpus {
        let Some(id) = e["qom-path"]
            .as_str()
            .and_then(|p| p.strip_prefix("/machine/peripheral/"))
            .filter(|id| id.starts_with(CPU_ID))
        else {
            continue;
        };
        t.cpus.push(HotCpu {
            driver: e["type"].as_str().context("vCPU without a type")?.into(),
            id: id.into(),
            props: e["props"]
                .as_object()
                .map(|o| {
                    o.iter()
                        .filter_map(|(k, v)| Some((k.clone(), v.as_i64()?)))
                        .collect()
                })
                .unwrap_or_default(),
        });
    }
    t.cpus.sort_by(|a, b| a.id.cmp(&b.id));

    for d in qmp::query_memory_devices(&sock, QMP_TIMEOUT).await? {
        let d = &d["data"];
        let Some(id) = d["id"].as_str().filter(|id| id.starts_with(DIMM_ID)) else {
            continue;
        };
        t.dimms.push(HotDimm {
            id: id.into(),
            memdev: d["memdev"]
                .as_str()
                .and_then(|m| m.strip_prefix("/objects/"))
                .context("DIMM without a memory backend")?
                .into(),
            size: d["size"].as_u64().context("DIMM without a size")?,
            slot: d["slot"].as_i64().context("DIMM without a slot")?,
            addr: d["addr"].as_u64().context("DIMM without an address")?,
            node: d["node"].as_i64().unwrap_or(0),
        });
    }
    t.dimms.sort_by_key(|d| d.slot);

    let mut hot_share = false;
    for root in ["/machine/peripheral", "/machine/peripheral-anon"] {
        let children = ask("qom-list", Some(json!({ "path": root }))).await?;
        for c in children.as_array().into_iter().flatten() {
            let (Some(name), Some(kind)) = (c["name"].as_str(), c["type"].as_str()) else {
                continue;
            };
            // A boot-time share has no id, so only a hot-added one is under `peripheral`.
            hot_share |=
                root == "/machine/peripheral" && kind.starts_with("child<vhost-user-fs-pci");
            if kind != "child<virtio-net-pci>" {
                continue;
            }
            let bus = ask(
                "qom-get",
                Some(json!({"path": format!("{root}/{name}"), "property": "parent_bus"})),
            )
            .await?;
            t.nics.push(
                bus.as_str()
                    .and_then(|b| b.rsplit('/').next())
                    .and_then(|b| b.strip_prefix(NIC_PORT))
                    .and_then(|n| n.parse().ok()),
            );
        }
    }
    if hot_share {
        bail!(
            "a virtiofs share was hot-added to this VM, and a snapshot of that cannot be restored; restart the VM (the share is then part of its boot) and take the snapshot again"
        );
    }
    t.nics.sort();

    for (name, bus) in &t.disks {
        if bus != "Scsi" {
            continue;
        }
        let at = |property: &'static str| {
            ask(
                "qom-get",
                Some(
                    json!({"path": format!("/machine/peripheral/disk-{name}"), "property": property}),
                ),
            )
        };
        let (id, lun) = (at("scsi-id").await?, at("lun").await?);
        if let (Some(id), Some(lun)) = (id.as_u64(), lun.as_u64()) {
            t.scsi.insert(name.clone(), (id as u32, lun as u32));
        }
    }
    Ok(t)
}

fn path(workspace: &Path, tag: &str) -> PathBuf {
    workspace.join(DIR).join(format!("{tag}.json"))
}

pub fn save(workspace: &Path, tag: &str, t: &Topology) -> Result<()> {
    let path = path(workspace, tag);
    std::fs::create_dir_all(workspace.join(DIR)).context("creating the snapshot device records")?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(t)?)
        .and_then(|()| std::fs::rename(&tmp, &path))
        .with_context(|| format!("writing {}", path.display()))
}

/// The record of `tag`; `None` for a snapshot taken before records existed.
pub fn load(workspace: &Path, tag: &str) -> Result<Option<Topology>> {
    let path = path(workspace, tag);
    match std::fs::read(&path) {
        Ok(raw) => serde_json::from_slice(&raw)
            .map(Some)
            .with_context(|| format!("parsing {}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

pub fn remove(workspace: &Path, tag: &str) {
    let _ = std::fs::remove_file(path(workspace, tag));
}

/// Why `vm` as it is now cannot be given the devices recorded in `t`.
fn mismatch(vm: &VmRecord, t: &Topology) -> Option<String> {
    if (t.vcpus, t.memory_mib) != (vm.request.vcpus, vm.request.memory_mib) {
        return Some(format!(
            "it was taken from a VM that boots with {} vCPUs and {} MiB, and this one boots with {} and {} MiB",
            t.vcpus, t.memory_mib, vm.request.vcpus, vm.request.memory_mib
        ));
    }
    let now = data_disk_buses(&vm.workspace);
    if now != t.disks {
        let names = |d: &BTreeMap<String, String>| {
            d.iter()
                .map(|(n, b)| format!("{n} ({b})"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        return Some(format!(
            "the data disks differ: the snapshot has [{}], the VM now has [{}]",
            names(&t.disks),
            names(&now)
        ));
    }
    let extra = extra_ports(vm);
    let count = extra.len() + usize::from(boot_primary(vm).is_some());
    if t.nics.len() != count || !extra.iter().all(|p| t.nics.contains(&Some(*p))) {
        return Some(format!(
            "the NICs differ: the snapshot has {}, the VM now has {count} (or on other ports)",
            t.nics.len()
        ));
    }
    if t.shared_folders != vm.request.shared_folders.len() {
        return Some(format!(
            "the shared folders differ: the snapshot has {}, the VM now has {}",
            t.shared_folders,
            vm.request.shared_folders.len()
        ));
    }
    None
}

/// The internal snapshot names in a disk image.
async fn image_tags(cfg: &Config, disk: &Path, format: &str) -> Result<Vec<String>> {
    let out = tokio::process::Command::new(&cfg.qemu_img_binary)
        .args(["info", "-U", "-f", format, "--output=json"])
        .arg(disk)
        .output()
        .await
        .with_context(|| format!("running {}", cfg.qemu_img_binary))?;
    if !out.status.success() {
        bail!(
            "qemu-img info {} failed: {}",
            disk.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(crate::parse_qemu_img_snapshots(&out.stdout)?
        .into_iter()
        .map(|s| s.tag)
        .collect())
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The VM has no snapshot by this name.
    NoSnapshot(String),
    /// The snapshot exists but loading it would fail.
    Incompatible(String),
}

/// Whether `tag` can be loaded into `vm` as its record boots it. Changes
/// nothing, and works while the VM runs. Only a local qcow2 root is checked.
pub async fn check(cfg: &Config, vm: &VmRecord, tag: &str) -> Result<Option<Refusal>> {
    if !holds_snapshots(vm, &vm.disk) {
        return Ok(None);
    }
    if !image_tags(cfg, &vm.disk, "qcow2")
        .await?
        .iter()
        .any(|t| t == tag)
    {
        return Ok(Some(Refusal::NoSnapshot(format!(
            "snapshot {tag:?} not found for VM {}",
            vm.id
        ))));
    }
    let refuse = |why: String| {
        Ok(Some(Refusal::Incompatible(format!(
            "snapshot {tag:?} cannot be restored: {why}. Nothing was changed"
        ))))
    };
    let record = load(&vm.workspace, tag)?;
    if let Some(why) = record.as_ref().and_then(|t| mismatch(vm, t)) {
        return refuse(why);
    }
    for (name, disk) in disks::data_disks(&vm.workspace) {
        if !disks::is_vhost_user(&vm.workspace, &name)
            && !image_tags(cfg, &disk, disks::declared_format(vm, &disk))
                .await?
                .iter()
                .any(|t| t == tag)
        {
            return refuse(format!(
                "data disk {name:?} does not hold it (attached or replaced after the snapshot); detach that disk first"
            ));
        }
    }
    if record.is_some() {
        return Ok(None);
    }
    // No record: a release before records took it. Its saved state still says
    // how many vCPUs and which hot-added DIMMs it holds.
    let (disk, name) = (vm.disk.clone(), tag.to_string());
    let saved = tokio::task::spawn_blocking(move || crate::vmstate::inspect(&disk, &name))
        .await
        .context("reading the saved state")?;
    let saved = match saved {
        Ok(Some(s)) => s,
        Ok(None) => return Ok(None),
        Err(e) => {
            tracing::warn!(vm = %vm.id, tag, "cannot read the saved state: {e:#}");
            return Ok(None);
        }
    };
    let vcpus = usize::from(vm.request.vcpus);
    if saved.dimms > 0 || saved.vcpus.is_some_and(|n| n != vcpus) {
        return refuse(format!(
            "it holds {} vCPUs and {} hot-added memory module(s), the VM boots with {vcpus} and none, and there is no record of its devices to recreate them from (it was taken by an earlier FluxVM release)",
            saved
                .vcpus
                .map_or("an unknown number of".into(), |n| n.to_string()),
            saved.dimms
        ));
    }
    Ok(None)
}

/// Adds the recorded devices of a snapshot to the `-loadvm` command line.
pub(crate) fn apply(args: &mut Vec<String>, t: &Topology) {
    // The primary NIC is `net0`; extras are `net1..` and keep their own ports.
    let extra: Vec<u8> = args
        .iter()
        .filter(|a| {
            a.starts_with("virtio-net-pci,") && !a.starts_with("virtio-net-pci,netdev=net0")
        })
        .filter_map(|a| {
            a.split(',')
                .find_map(|p| p.strip_prefix("bus=hotplug-pcie-"))
        })
        .filter_map(|n| n.parse().ok())
        .collect();
    let primary = primary_nic(&t.nics, &extra);
    for arg in args.iter_mut() {
        if let Some(port) = primary
            && arg.split(',').take(2).eq(["virtio-net-pci", "netdev=net0"])
        {
            let mut parts: Vec<&str> = arg.split(',').filter(|p| !p.starts_with("bus=")).collect();
            let bus = port.map(|p| format!("bus={NIC_PORT}{p}"));
            if let Some(bus) = &bus {
                parts.push(bus);
            }
            *arg = parts.join(",");
        }
        if t.virtio_mem_mib != 0 && arg.starts_with("virtio-mem-pci,") {
            *arg = arg.replace(
                "requested-size=0",
                &format!("requested-size={}M", t.virtio_mem_mib),
            );
        }
        if arg.starts_with("scsi-hd,") {
            let at = t
                .scsi
                .iter()
                .find(|(n, _)| arg.split(',').any(|p| p == format!("id=disk-{n}")));
            if let Some((_, (id, lun))) = at {
                arg.push_str(&format!(",scsi-id={id},lun={lun}"));
            }
        }
    }
    for c in &t.cpus {
        let mut device = format!("{},id={}", c.driver, c.id);
        for (k, v) in &c.props {
            device.push_str(&format!(",{k}={v}"));
        }
        args.extend(["-device".into(), device]);
    }
    for d in &t.dimms {
        args.extend([
            "-object".into(),
            format!("memory-backend-ram,id={},size={}", d.memdev, d.size),
            "-device".into(),
            format!(
                "pc-dimm,id={},memdev={},slot={},addr={},node={}",
                d.id, d.memdev, d.slot, d.addr, d.node
            ),
        ]);
    }
}

/// Start of the name of every [`DiskGuard`] snapshot.
pub const GUARD_PREFIX: &str = "fluxvm-before-restore-";

/// In the workspace: guards of restores that succeeded but could not be
/// dropped then, one name a line.
const FINISHED_GUARDS: &str = "restore-guards-to-drop";

/// For a stopped VM: removes the guards [`DiskGuard::discard`] could not. A
/// guard not listed may be the only copy of what a failed restore overwrote,
/// and is left alone.
pub async fn drop_finished_guards(cfg: &Config, vm: &VmRecord) {
    let list = vm.workspace.join(FINISHED_GUARDS);
    let Ok(names) = std::fs::read_to_string(&list) else {
        return;
    };
    let data = disks::data_disks(&vm.workspace)
        .into_iter()
        .filter(|(n, _)| !disks::is_vhost_user(&vm.workspace, n))
        .map(|(_, p)| p);
    let all: Vec<PathBuf> = std::iter::once(vm.disk.clone()).chain(data).collect();
    let mut left = String::new();
    for name in names.lines().filter(|n| n.starts_with(GUARD_PREFIX)) {
        for disk in all.iter().filter(|d| holds_snapshots(vm, d)) {
            if let Err(e) = snapshot_cmd(cfg, "-d", name, disk).await {
                // A disk without it (added since) fails the same way every time.
                if !format!("{e:#}").contains("not found") {
                    tracing::warn!(vm = %vm.id, "dropping {name}: {e:#}");
                    left.push_str(name);
                    left.push('\n');
                    break;
                }
            }
        }
    }
    let written = if left.is_empty() {
        std::fs::remove_file(&list)
    } else {
        std::fs::write(&list, left)
    };
    if let Err(e) = written {
        tracing::warn!(vm = %vm.id, "updating {}: {e}", list.display());
    }
}

/// An internal snapshot of the disks as they are, taken before `-loadvm` so a
/// restore that fails can give them back.
pub struct DiskGuard {
    pub name: String,
    disks: Vec<PathBuf>,
}

impl DiskGuard {
    /// For a stopped VM. Fails without having changed anything.
    pub async fn take(cfg: &Config, vm: &VmRecord) -> Result<Self> {
        let mut guard = Self {
            name: format!(
                "{GUARD_PREFIX}{}",
                &uuid::Uuid::new_v4().simple().to_string()[..8]
            ),
            disks: vec![],
        };
        let data = disks::data_disks(&vm.workspace)
            .into_iter()
            .filter(|(n, _)| !disks::is_vhost_user(&vm.workspace, n))
            .map(|(_, p)| p);
        for disk in std::iter::once(vm.disk.clone()).chain(data) {
            if !holds_snapshots(vm, &disk) {
                continue;
            }
            if let Err(e) = snapshot_cmd(cfg, "-c", &guard.name, &disk).await {
                guard.discard_stopped(cfg).await;
                return Err(e.context("saving the disks before the restore; nothing was changed"));
            }
            guard.disks.push(disk);
        }
        Ok(guard)
    }

    /// The restore failed and QEMU is gone: put the disks back.
    pub async fn undo(&self, cfg: &Config) -> Result<()> {
        for disk in &self.disks {
            // A QEMU just killed can still hold the image lock for a moment.
            let mut tries = 0;
            while let Err(e) = snapshot_cmd(cfg, "-a", &self.name, disk).await {
                tries += 1;
                if tries == 20 {
                    return Err(e.context(format!(
                        "putting {} back; its earlier content is the internal snapshot {:?} (`qemu-img snapshot -a`)",
                        disk.display(),
                        self.name
                    )));
                }
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
        }
        self.discard_stopped(cfg).await;
        Ok(())
    }

    async fn discard_stopped(&self, cfg: &Config) {
        for disk in &self.disks {
            if let Err(e) = snapshot_cmd(cfg, "-d", &self.name, disk).await {
                tracing::warn!(disk = %disk.display(), "dropping {}: {e:#}", self.name);
            }
        }
    }

    /// The restore succeeded and `vm` runs: drop the guard.
    pub async fn discard(&self, cfg: &Config, vm: &VmRecord) {
        if self.disks.is_empty() {
            return;
        }
        if let Err(e) = crate::snapshot_delete(cfg, vm, &self.name).await {
            tracing::warn!(vm = %vm.id, "dropping {} at the next start: {e:#}", self.name);
            let list = vm.workspace.join(FINISHED_GUARDS);
            let mut names = std::fs::read_to_string(&list).unwrap_or_default();
            names.push_str(&self.name);
            names.push('\n');
            if let Err(e) = std::fs::write(&list, names) {
                tracing::warn!(vm = %vm.id, "writing {}: {e}", list.display());
            }
        }
    }
}

/// A disk the VM opens as qcow2, and that is one. A raw disk is not, whatever
/// header its guest wrote to it.
fn holds_snapshots(vm: &VmRecord, disk: &Path) -> bool {
    disks::declared_format(vm, disk) == "qcow2" && crate::qcow2_version(disk).is_some()
}

/// Only for disks that [`holds_snapshots`]: `qemu-img snapshot` probes the format.
async fn snapshot_cmd(cfg: &Config, op: &str, name: &str, disk: &Path) -> Result<()> {
    let out = tokio::process::Command::new(&cfg.qemu_img_binary)
        .args(["snapshot", op, name])
        .arg(disk)
        .output()
        .await
        .with_context(|| format!("running {}", cfg.qemu_img_binary))?;
    if !out.status.success() {
        bail!(
            "qemu-img snapshot {op} {name} {} failed: {}",
            disk.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vm(workspace: &Path, network: Value) -> VmRecord {
        serde_json::from_value(json!({
            "id": uuid::Uuid::new_v4(), "name": "t", "backend": "qemu", "status": "stopped",
            "pid": null, "created_at": "2026-01-01T00:00:00Z", "expires_at": null,
            "workspace": workspace, "disk": workspace.join("root.qcow2"), "seed_disk": null,
            "tap_name": null, "control_socket": null, "log_path": workspace.join("log"), "error": null,
            "request": {"name": "t", "backend": "qemu", "image": "/i", "vcpus": 1, "memory_mib": 256,
                        "network": network},
        }))
        .unwrap()
    }

    fn record(nics: Vec<Option<u8>>) -> Topology {
        Topology {
            vcpus: 1,
            memory_mib: 256,
            nics,
            ..Default::default()
        }
    }

    fn args(devices: &[&str]) -> Vec<String> {
        devices.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn hot_added_vcpus_and_memory_go_back_on_the_command_line() {
        let mut t = record(vec![]);
        t.cpus.push(HotCpu {
            driver: "host-x86_64-cpu".into(),
            id: "cpu-hotplug-1".into(),
            props: [("core-id".into(), 1), ("socket-id".into(), 0)].into(),
        });
        t.dimms.push(HotDimm {
            id: "dimm-hotplug-0".into(),
            memdev: "mem-hotplug-0".into(),
            size: 128 << 20,
            slot: 0,
            addr: 1 << 32,
            node: 0,
        });
        let mut a = vec![];
        apply(&mut a, &t);
        assert_eq!(
            a,
            args(&[
                "-device",
                "host-x86_64-cpu,id=cpu-hotplug-1,core-id=1,socket-id=0",
                "-object",
                "memory-backend-ram,id=mem-hotplug-0,size=134217728",
                "-device",
                "pc-dimm,id=dimm-hotplug-0,memdev=mem-hotplug-0,slot=0,addr=4294967296,node=0",
            ])
        );
        assert_eq!((t.live_vcpus(), t.live_memory_mib()), (2, 384));
    }

    #[test]
    fn the_primary_nic_goes_where_the_snapshot_had_it() {
        // Booted with one NIC on pcie.0, a second hot-added: a plain boot of
        // both would move the first onto a root port.
        let mut a = args(&[
            "virtio-net-pci,netdev=net0,mac=m,bus=hotplug-pcie-0",
            "virtio-net-pci,netdev=net1,id=nic1,bus=hotplug-pcie-1",
        ]);
        apply(&mut a, &record(vec![None, Some(1)]));
        assert_eq!(a[0], "virtio-net-pci,netdev=net0,mac=m");
        assert_eq!(
            a[1],
            "virtio-net-pci,netdev=net1,id=nic1,bus=hotplug-pcie-1"
        );
        // Booted without a NIC, one hot-added on port 0.
        let mut a = args(&["virtio-net-pci,netdev=net0"]);
        apply(&mut a, &record(vec![Some(0)]));
        assert_eq!(a[0], "virtio-net-pci,netdev=net0,bus=hotplug-pcie-0");
    }

    #[test]
    fn scsi_disks_keep_the_ids_a_live_attach_gave_them() {
        let mut t = record(vec![]);
        t.scsi = [("a".into(), (1, 0)), ("ab".into(), (0, 0))].into();
        let mut a = args(&[
            "scsi-hd,bus=scsi0.0,drive=data-a,id=disk-a,serial=a",
            "scsi-hd,bus=scsi0.0,drive=data-ab,id=disk-ab,serial=ab",
        ]);
        apply(&mut a, &t);
        assert!(a[0].ends_with("serial=a,scsi-id=1,lun=0"), "{a:?}");
        assert!(a[1].ends_with("serial=ab,scsi-id=0,lun=0"), "{a:?}");
    }

    #[test]
    fn a_vm_whose_devices_changed_is_not_given_the_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let tap =
            json!({"mode": "tap", "tap_name": "t0", "extra": [{"bridge": "br", "tap_name": "t1"}]});
        let two = vm(dir.path(), tap);
        assert_eq!(mismatch(&two, &record(vec![None, Some(1)])), None);
        assert!(record(vec![None, Some(1)]).differs_from_boot(&two));
        assert!(!record(vec![Some(0), Some(1)]).differs_from_boot(&two));
        // The second NIC was added after the snapshot, or removed since.
        assert!(
            mismatch(&two, &record(vec![None]))
                .unwrap()
                .contains("NICs")
        );
        let none = vm(dir.path(), json!({"mode": "none"}));
        assert!(
            mismatch(&none, &record(vec![None]))
                .unwrap()
                .contains("NICs")
        );
        assert_eq!(mismatch(&none, &record(vec![])), None);

        // A disk detached after the snapshot.
        let mut with_disk = record(vec![]);
        with_disk.disks.insert("data".into(), "Scsi".into());
        assert!(mismatch(&none, &with_disk).unwrap().contains("data disks"));
        std::fs::create_dir_all(disks::disks_dir(dir.path())).unwrap();
        std::fs::write(disks::disks_dir(dir.path()).join("data.qcow2"), "").unwrap();
        assert_eq!(mismatch(&none, &with_disk), None);

        let mut bigger = record(vec![]);
        bigger.vcpus = 2;
        assert!(mismatch(&none, &bigger).unwrap().contains("vCPUs"));
    }

    #[test]
    fn a_record_is_read_back_until_removed() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(load(dir.path(), "t").unwrap(), None);
        save(dir.path(), "t", &record(vec![None])).unwrap();
        assert_eq!(load(dir.path(), "t").unwrap(), Some(record(vec![None])));
        remove(dir.path(), "t");
        assert_eq!(load(dir.path(), "t").unwrap(), None);
    }
}
