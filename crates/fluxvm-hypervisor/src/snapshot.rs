// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use crate::api::{FluxVmEngine, SnapshotSpec};
use crate::devices::virtio_blk::{self, BlockBackend};
use crate::kvm_snap;
use crate::state::{VmLifecycle, VmState};
use anyhow::{bail, Context, Result};
use std::fs;
use std::path::Path;
use std::sync::Arc;

/// Check the saved CPU/RAM shape before stopping a currently running VM.
/// The guest still needs a real restore after this check; this only rejects
/// malformed and incompatible bundles without destroying the live guest.
pub fn preflight_restore(spec: &SnapshotSpec) -> Result<()> {
    if spec.boot.engine != FluxVmEngine::Kvm {
        return Ok(());
    }
    let vmstate = spec
        .vmstate_path
        .as_ref()
        .context("native KVM restore requires a vmstate file")?;
    let cpu = kvm_snap::load_cpu(vmstate).context("reading KVM vmstate")?;
    let expected = spec
        .boot
        .memory_mib
        .checked_mul(1024 * 1024)
        .context("snapshot RAM size overflow")?;
    let image_len =
        kvm_snap::memory_image_len(&spec.memory_path).context("reading snapshot RAM")?;
    if cpu.mem_len != expected || image_len != expected {
        bail!("snapshot RAM size does not match the saved VM configuration");
    }
    if cpu.all_vcpus.len() != usize::from(spec.boot.vcpus) {
        bail!("snapshot vCPU count does not match the saved VM configuration");
    }
    if cpu.version >= 5 {
        let complete = cpu.vcpu_states.len() == cpu.all_vcpus.len()
            && cpu.vcpu_states.iter().all(|v| v.is_complete())
            && cpu.vm_state.as_ref().is_some_and(|v| v.is_complete());
        if !complete {
            bail!("FLUXKVM1 v5 vmstate is missing vCPU or VM state sections");
        }
    }
    if cpu.all_vcpus.len() > 1 && cpu.mp_states.len() != cpu.all_vcpus.len() {
        bail!("multi-vCPU restore requires FLUXKVM1 v4 MP state for every vCPU");
    }
    Ok(())
}

/// Save a full template: Firecracker memory+vmstate snapshot + FICLONE of rootfs.
///
/// `incremental_from` (the metadata path of an earlier snapshot of this same VM) asks
/// the in-tree KVM engine for an incremental snapshot: its memory file is
/// then a `FLUXKVMD` delta of the pages written since that one, which must
/// stay in place for this snapshot to restore. The engine writes a full
/// snapshot instead whenever a delta is not possible (see
/// `kvm_snap::dump_tracked`).
pub async fn save(st: &VmState, path: &Path, incremental_from: Option<&Path>) -> Result<()> {
    let boot = st.boot.as_ref().context("no boot config to snapshot")?;
    // A snapshot carries its own copy of every data disk, named like the live
    // file, so a restore can put each one back where it belongs.
    let mut data_names = std::collections::HashSet::new();
    let Some(guest) = st.guest.as_ref() else {
        match &st.guest_exit {
            Some(why) => {
                bail!("the guest is not running: its process exited ({why}); see firecracker.log")
            }
            None => bail!("no live guest to snapshot"),
        }
    };
    // Disks hot-added since boot are data disks like the rest as far as their files go; their PCI state is
    // taken inside the pause window below.
    let hotplug = guest.pci_hotplug().and_then(|slot| slot.get().ok());
    let hot_before = hotplug.as_ref().map(|h| h.list()).unwrap_or_default();
    // A VM restored from a snapshot with hot-added disks already lists them in its boot config (they are among
    // its data disks) as well as on the PCI bus; count each once, from the live bus.
    let mut all_data: Vec<std::path::PathBuf> = boot
        .extra_disks
        .iter()
        .filter(|p| {
            !hot_before
                .iter()
                .any(|h| h.path.file_name() == p.file_name())
        })
        .cloned()
        .collect();
    all_data.extend(hot_before.iter().map(|d| d.path.clone()));
    for d in &all_data {
        let name = d.file_name().context("data disk path has no file name")?;
        if !data_names.insert(name.to_owned()) {
            bail!("two data disks are called {name:?}; a snapshot keeps them by file name");
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let disk_snap = path.with_extension("rootfs");
    let mem_snap = path.with_extension("mem");
    let vmstate = path.with_extension("vmstate");
    let data_snap = path.with_extension("disks");
    // A repeated tag must not overwrite any part of a snapshot that readers
    // can already see. Publish the metadata only after all the files move.
    for dest in [path, &disk_snap, &mem_snap, &vmstate, &data_snap] {
        if dest.exists() {
            bail!(
                "snapshot already exists at {}; delete it before reusing the tag",
                dest.display()
            );
        }
    }
    let parent = path.parent().context("snapshot has no parent directory")?;
    let stage = parent.join(format!(".fluxvm-snapshot-{}", uuid::Uuid::new_v4()));
    fs::create_dir(&stage)?;
    let result = async {
        let staged_disk = stage.join("rootfs");
        let staged_mem = stage.join("mem");
        let staged_vmstate = stage.join("vmstate");

        // Without reflinks the disk copy is the slow part, and it must match
        // the RAM image. Copy it while the guest still runs, with the block
        // device recording every chunk the guest writes meanwhile, then copy
        // only those chunks inside the pause window below.
        let precopy = begin_precopy(&boot.rootfs, &staged_disk, &stage).await;
        let staged_data_dir = stage.join("disks");
        let mut data_copies = Vec::new();
        if !all_data.is_empty() {
            fs::create_dir(&staged_data_dir)?;
        }
        for src in &all_data {
            let dst = staged_data_dir.join(src.file_name().context("data disk file name")?);
            let pre = begin_precopy(src, &dst, &stage).await;
            data_copies.push((src.clone(), dst, pre));
        }

        // Wait for every vCPU to leave KVM_RUN before reading CPU and RAM.
        guest
            .pause()
            .await
            .context("quiescing guest for snapshot")?;
        let paused_at = std::time::Instant::now();
        // The hot-added disks' device state, read while nothing runs. If the set changed since the files
        // were chosen, the copies would not match it.
        let hot_plug = match (&hotplug, hot_before.is_empty()) {
            (Some(h), false) => {
                let snap = h.export().context("reading hot-added disk state")?;
                let mut now: Vec<_> = snap.disks.iter().map(|d| d.name.clone()).collect();
                let mut then: Vec<_> = hot_before
                    .iter()
                    .filter_map(|d| d.path.file_name()?.to_str().map(str::to_owned))
                    .collect();
                now.sort();
                then.sort();
                if now != then {
                    bail!("a disk was hot-added or removed while the snapshot started; try again");
                }
                Some(snap)
            }
            _ => None,
        };
        let parent_snap = match incremental_from {
            Some(p) => {
                let spec = load_spec(p).context("reading parent snapshot")?;
                let vmstate = spec
                    .vmstate_path
                    .context("parent snapshot has no vmstate (not an in-tree KVM snapshot)")?;
                // Absolute, so the delta finds its parent whatever the
                // daemon's working directory is at restore time.
                let mem = fs::canonicalize(&spec.memory_path).with_context(|| {
                    format!("parent snapshot memory {}", spec.memory_path.display())
                })?;
                Some(kvm_snap::SnapParent { vmstate, mem })
            }
            None => None,
        };
        guest
            .snapshot_create_with_parent(&staged_vmstate, &staged_mem, parent_snap)
            .await
            .context("guest snapshot/create")?;

        // The disk copy must match the RAM image written above, so it stays
        // inside the pause window. It is blocking I/O (seconds to minutes
        // under write-back throttling), so it runs off the async workers.
        let precopied = precopy.is_some();
        copy_disk_in_pause(&boot.rootfs, &staged_disk, precopy).await?;
        for (src, dst, pre) in data_copies {
            copy_disk_in_pause(&src, &dst, pre).await?;
        }

        tracing::info!(
            paused_ms = paused_at.elapsed().as_millis() as u64,
            disk_precopied = precopied,
            "snapshot: guest pause window (RAM dump + disk step) finished"
        );

        let mut boot = boot.clone();
        boot.rootfs = disk_snap.clone();
        boot.extra_disks = all_data
            .iter()
            .filter_map(|d| d.file_name().map(|n| data_snap.join(n)))
            .collect();
        boot.hot_plug = hot_plug;
        let spec = SnapshotSpec {
            memory_path: mem_snap.clone(),
            disk_path: disk_snap.clone(),
            vmstate_path: Some(vmstate.clone()),
            boot,
        };
        fs::write(stage.join("metadata"), serde_json::to_vec_pretty(&spec)?)?;
        fs::rename(staged_disk, &disk_snap)?;
        fs::rename(staged_mem, &mem_snap)?;
        fs::rename(staged_vmstate, &vmstate)?;
        if staged_data_dir.exists() {
            fs::rename(&staged_data_dir, &data_snap)?;
        }
        fs::rename(stage.join("metadata"), path)?;
        Ok(())
    }
    .await;
    if result.is_err() && !path.exists() {
        for dest in [&disk_snap, &mem_snap, &vmstate] {
            let _ = fs::remove_file(dest);
        }
        let _ = fs::remove_dir_all(&data_snap);
    }
    let _ = fs::remove_dir_all(stage);
    result
}

/// Bring one disk's copy up to date while the guest is paused: apply the
/// writes tracked since the pre-copy, or copy the whole file when there was
/// none. Blocking I/O, so it runs off the async workers.
async fn copy_disk_in_pause(src: &Path, dst: &Path, precopy: Option<Precopy>) -> Result<()> {
    let (src, dst) = (src.to_path_buf(), dst.to_path_buf());
    match precopy {
        Some(pre) => {
            let ranges = pre.finish();
            let what = dst.display().to_string();
            tokio::task::spawn_blocking(move || apply_dirty_ranges(&src, &dst, &ranges))
                .await
                .context("disk delta task")?
                .with_context(|| format!("updating disk copy {what}"))
        }
        None => {
            let what = dst.display().to_string();
            tokio::task::spawn_blocking(move || clone_cow(&src, &dst))
                .await
                .context("disk clone task")?
                .with_context(|| format!("cloning disk to {what}"))
        }
    }
}

/// Load snapshot metadata only (caller reboots/restores guest).
pub fn load_spec(path: &Path) -> Result<SnapshotSpec> {
    let raw =
        fs::read_to_string(path).with_context(|| format!("reading snapshot {}", path.display()))?;
    let spec: SnapshotSpec = serde_json::from_str(&raw)?;
    if !spec.disk_path.exists() {
        bail!("snapshot disk missing: {}", spec.disk_path.display());
    }
    if let Some(vs) = &spec.vmstate_path {
        if !vs.exists() {
            bail!("snapshot vmstate missing: {}", vs.display());
        }
    }
    if !spec.memory_path.exists() {
        bail!("snapshot memory missing: {}", spec.memory_path.display());
    }
    for d in &spec.boot.extra_disks {
        if !d.exists() {
            bail!("snapshot data disk missing: {}", d.display());
        }
    }
    Ok(spec)
}

pub async fn restore_meta(st: &mut VmState, path: &Path) -> Result<SnapshotSpec> {
    let spec = load_spec(path)?;
    st.boot = Some(spec.boot.clone());
    st.lifecycle = VmLifecycle::Created;
    st.touch();
    Ok(spec)
}

/// `_IOW(0x94, 9, int)`: share the source's extents with the destination.
const FICLONE: libc::c_ulong = 0x4004_9409;

/// Clone `src` to `dst`: a reflink where the filesystem has one, otherwise a
/// sparse-preserving copy. Done in process on purpose: a `cp` child inherits
/// the VMM's seccomp allowlist and dies of SIGSYS on syscalls the allowlist
/// does not know (statfs, fadvise64, ...), and `std::fs::copy` needs
/// copy_file_range.
pub fn clone_cow(src: &Path, dst: &Path) -> Result<()> {
    use std::os::unix::io::AsRawFd;

    if dst.exists() {
        fs::remove_file(dst)?;
    }
    let mut input = fs::File::open(src).with_context(|| format!("opening {}", src.display()))?;
    let meta = input.metadata()?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)
        .with_context(|| format!("creating {}", dst.display()))?;
    // SAFETY: both descriptors are open for the duration of the call.
    let cloned = unsafe { libc::ioctl(output.as_raw_fd(), FICLONE, input.as_raw_fd()) } == 0;
    if !cloned {
        copy_sparse(&mut input, &mut output)?;
    }
    copy_mode_writable(dst, &meta)?;
    Ok(())
}

/// Give `dst` the mode of the file `meta` describes, plus the owner write bit.
/// Every copy made here is opened read-write by a VMM (a VM's disk, a data
/// disk, the disk a restore or fork boots from) or is copied again into one,
/// so a read-only source (a 0444 golden image, a user-supplied image) must not
/// give a copy the VMM cannot open. The other bits are kept; the source is
/// never touched.
fn copy_mode_writable(dst: &Path, meta: &fs::Metadata) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = meta.permissions();
    perms.set_mode(perms.mode() | 0o200);
    fs::set_permissions(dst, perms)?;
    Ok(())
}

/// Copy `input` to `output` from the start, leaving all-zero 1 MiB runs as
/// holes, and size `output` to match.
fn copy_sparse(input: &mut fs::File, output: &mut fs::File) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};

    let len = input.metadata()?.len();
    input.seek(SeekFrom::Start(0))?;
    output.seek(SeekFrom::Start(0))?;
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if buf[..n].iter().all(|b| *b == 0) {
            output.seek(SeekFrom::Current(n as i64))?;
        } else {
            output.write_all(&buf[..n])?;
        }
    }
    output.set_len(len)?;
    Ok(())
}

/// `_IOW(0x94, 13, struct file_clone_range)`.
const FICLONERANGE: libc::c_ulong = 0x4020_940d;

/// Whether a reflink from `src` into `dir` works. A single block is cloned
/// into a throwaway file, so the answer covers exactly this src/dst pair of
/// filesystems. A false negative (odd block size) only costs the slower,
/// still correct, pre-copy path.
fn reflink_supported(src: &Path, dir: &Path) -> bool {
    use std::os::unix::io::AsRawFd;

    #[repr(C)]
    struct FileCloneRange {
        src_fd: i64,
        src_offset: u64,
        src_length: u64,
        dest_offset: u64,
    }
    let Ok(input) = fs::File::open(src) else {
        return false;
    };
    let probe = dir.join(".reflink-probe");
    let Ok(output) = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&probe)
    else {
        return false;
    };
    let range = FileCloneRange {
        src_fd: i64::from(input.as_raw_fd()),
        src_offset: 0,
        src_length: 4096,
        dest_offset: 0,
    };
    // SAFETY: both descriptors are open and `range` outlives the call.
    let ok = unsafe { libc::ioctl(output.as_raw_fd(), FICLONERANGE, &range) } == 0;
    let _ = fs::remove_file(&probe);
    ok
}

/// Block-device write tracking for the length of a snapshot. Dropping it
/// without `finish` (an error before the pause window) switches tracking off.
struct Precopy {
    backend: Arc<BlockBackend>,
    done: bool,
}

impl Precopy {
    /// Stop tracking and return the byte ranges the guest wrote since the
    /// pre-copy began. Call with the guest paused.
    fn finish(mut self) -> Vec<(u64, u64)> {
        self.done = true;
        self.backend.take_dirty_ranges()
    }
}

impl Drop for Precopy {
    fn drop(&mut self) {
        if !self.done {
            self.backend.stop_dirty_tracking();
        }
    }
}

/// Copy the root disk into `staged_disk` while the guest runs, when that
/// beats copying it in the pause window: the disk is not reflinkable and the
/// in-tree block device is reachable to track writes. `None` means "clone it
/// inside the pause window", the previous behaviour.
async fn begin_precopy(rootfs: &Path, staged_disk: &Path, stage: &Path) -> Option<Precopy> {
    let (src, probe_dir) = (rootfs.to_path_buf(), stage.to_path_buf());
    if tokio::task::spawn_blocking(move || reflink_supported(&src, &probe_dir))
        .await
        .unwrap_or(true)
    {
        return None;
    }
    let backend = virtio_blk::backend_for(rootfs)?;
    backend.start_dirty_tracking();
    let pre = Precopy {
        backend,
        done: false,
    };
    let (src, dst) = (rootfs.to_path_buf(), staged_disk.to_path_buf());
    let copied = tokio::task::spawn_blocking(move || -> Result<()> {
        let mut input = fs::File::open(&src)?;
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&dst)?;
        copy_sparse(&mut input, &mut output)?;
        // Push the copy out now, while the guest still runs: dirty pages left
        // behind would throttle the RAM dump inside the pause window.
        output.sync_all()?;
        Ok(())
    })
    .await;
    match copied {
        Ok(Ok(())) => Some(pre),
        other => {
            tracing::warn!(
                "snapshot pre-copy failed ({other:?}); copying the disk while paused instead"
            );
            let _ = fs::remove_file(staged_disk);
            None
        }
    }
}

/// Bring `dst`, a copy of `src` taken while the guest ran, up to date by
/// rewriting the byte ranges the guest wrote since.
fn apply_dirty_ranges(src: &Path, dst: &Path, ranges: &[(u64, u64)]) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom, Write};

    let mut input = fs::File::open(src).with_context(|| format!("opening {}", src.display()))?;
    let meta = input.metadata()?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .open(dst)
        .with_context(|| format!("opening {}", dst.display()))?;
    let mut buf = vec![0u8; 1 << 20];
    for &(offset, len) in ranges {
        input.seek(SeekFrom::Start(offset))?;
        output.seek(SeekFrom::Start(offset))?;
        let mut left = len;
        while left > 0 {
            let want = left.min(buf.len() as u64) as usize;
            let n = input.read(&mut buf[..want])?;
            if n == 0 {
                break;
            }
            output.write_all(&buf[..n])?;
            left -= n as u64;
        }
    }
    output.set_len(meta.len())?;
    copy_mode_writable(dst, &meta)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn boot(dir: &Path, vcpus: u8) -> crate::api::BootConfig {
        serde_json::from_value(serde_json::json!({
            "kernel": dir.join("vmlinux"),
            "rootfs": dir.join("root.raw"),
            "memory_mib": 64,
            "vcpus": vcpus,
            "engine": "kvm"
        }))
        .unwrap()
    }

    // Asserts hole preservation of the Linux copy path; APFS reports blocks differently.
    #[cfg(target_os = "linux")]
    #[test]
    fn clone_cow_copies_content_and_keeps_zero_runs_sparse() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.raw");
        let dst = dir.path().join("dst.raw");
        let mut data = vec![0u8; 8 * 1024 * 1024];
        data[..4].copy_from_slice(b"HEAD");
        let n = data.len();
        data[n - 4..].copy_from_slice(b"TAIL");
        fs::write(&src, &data).unwrap();
        clone_cow(&src, &dst).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), data);
        assert!(fs::metadata(&dst).unwrap().blocks() * 512 < data.len() as u64);
        // An existing destination is replaced, not appended to.
        clone_cow(&src, &dst).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), data);
    }

    #[test]
    fn clone_cow_of_a_read_only_source_is_owner_writable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("golden.raw");
        let dst = dir.path().join("disk.raw");
        fs::write(&src, vec![7u8; 4096]).unwrap();
        fs::set_permissions(&src, fs::Permissions::from_mode(0o444)).unwrap();
        clone_cow(&src, &dst).unwrap();
        assert_eq!(
            fs::metadata(&dst).unwrap().permissions().mode() & 0o777,
            0o644
        );
        // The VMM opens it read-write, and the source stays read-only.
        fs::OpenOptions::new().write(true).open(&dst).unwrap();
        assert_eq!(
            fs::metadata(&src).unwrap().permissions().mode() & 0o777,
            0o444
        );
        // The delta path used after a pre-copy gives the same mode.
        let staged = dir.path().join("staged.raw");
        fs::write(&staged, vec![0u8; 4096]).unwrap();
        apply_dirty_ranges(&src, &staged, &[(0, 4096)]).unwrap();
        assert_eq!(
            fs::metadata(&staged).unwrap().permissions().mode() & 0o777,
            0o644
        );
    }

    #[test]
    fn refuses_multi_vcpu_snapshot_without_mp_states() {
        let dir = tempfile::tempdir().unwrap();
        let mem = dir.path().join("snap.mem");
        fs::File::create(&mem)
            .unwrap()
            .set_len(64 * 1024 * 1024)
            .unwrap();
        let vmstate = dir.path().join("snap.vmstate");
        let mut f = fs::File::create(&vmstate).unwrap();
        f.write_all(kvm_snap::MAGIC).unwrap();
        f.write_all(&3u32.to_le_bytes()).unwrap();
        f.write_all(&(64u64 * 1024 * 1024).to_le_bytes()).unwrap();
        f.write_all(&2u32.to_le_bytes()).unwrap();
        let pair_len = std::mem::size_of::<crate::kvm::KvmRegs>()
            + std::mem::size_of::<crate::kvm::KvmSregs>();
        f.write_all(&vec![0; pair_len * 2]).unwrap();
        f.write_all(&0u32.to_le_bytes()).unwrap(); // v3 virtio device count
        let spec = SnapshotSpec {
            memory_path: mem,
            disk_path: dir.path().join("root.raw"),
            vmstate_path: Some(vmstate),
            boot: boot(dir.path(), 2),
        };
        let err = preflight_restore(&spec).unwrap_err();
        assert!(format!("{err:#}").contains("v4 MP state"));
    }

    #[test]
    fn rejects_missing_kvm_vmstate_before_live_guest_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let spec = SnapshotSpec {
            memory_path: dir.path().join("mem"),
            disk_path: dir.path().join("root.raw"),
            vmstate_path: None,
            boot: boot(dir.path(), 1),
        };
        assert!(format!("{:#}", preflight_restore(&spec).unwrap_err()).contains("vmstate"));
    }

    #[test]
    fn dirty_ranges_bring_a_stale_copy_up_to_date() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.raw");
        let dst = dir.path().join("dst.raw");
        let mut data = vec![0u8; 6 * 1024 * 1024];
        data[..4].copy_from_slice(b"HEAD");
        fs::write(&src, &data).unwrap();
        {
            let mut i = fs::File::open(&src).unwrap();
            let mut o = fs::File::create(&dst).unwrap();
            copy_sparse(&mut i, &mut o).unwrap();
        }
        assert_eq!(fs::read(&dst).unwrap(), data);
        // The guest writes after the pre-copy: one chunk gets data, another
        // is zeroed again (a stale non-zero copy must not survive).
        data[2 * 1024 * 1024 + 7] = 9;
        data[1] = 0;
        fs::write(&src, &data).unwrap();
        apply_dirty_ranges(&src, &dst, &[(0, 1 << 20), (2 << 20, 1 << 20)]).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), data);
    }

    #[test]
    fn precopy_plus_tracked_writes_equals_a_full_copy() {
        use std::io::{Seek, SeekFrom, Write};
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("disk.raw");
        let dst = dir.path().join("staged.raw");
        fs::write(&src, vec![1u8; 5 << 20]).unwrap();
        let backend = BlockBackend::open(&src, false).unwrap();
        let found = virtio_blk::backend_for(&src).expect("backend registered by path");
        assert!(Arc::ptr_eq(&found, &backend));
        backend.start_dirty_tracking();
        {
            let mut i = fs::File::open(&src).unwrap();
            let mut o = fs::File::create(&dst).unwrap();
            copy_sparse(&mut i, &mut o).unwrap();
        }
        // Guest writes straddling a chunk boundary, after the pre-copy.
        let off = (3u64 << 20) - 100;
        backend.note_test_write(off, 300);
        let mut f = fs::OpenOptions::new().write(true).open(&src).unwrap();
        f.seek(SeekFrom::Start(off)).unwrap();
        f.write_all(&[7u8; 300]).unwrap();
        let ranges = backend.take_dirty_ranges();
        assert_eq!(ranges, vec![(2 << 20, 2 << 20)]);
        apply_dirty_ranges(&src, &dst, &ranges).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), fs::read(&src).unwrap());
        // Writes after take are not recorded.
        backend.note_test_write(0, 10);
        assert!(backend.take_dirty_ranges().is_empty());
    }
}
