// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Keeps an import inside the files it was given. The OVF descriptor and the
//! disks come from whoever authored the image, and both can name other files:
//! a disk href, a qcow2 backing or data file, a VMDK extent or parent.
//!
//! The native readers only follow names inside the disk's own directory.
//! `qemu-img` follows any path, so it only gets a disk that names no other
//! file, and is told the format so it can't probe a different one.

use crate::vmdk::{self, ConvertResult};
use crate::{qcow2, vmdk_descriptor};
use anyhow::{Context, Result, bail};
use fluxvm_core::config::Config;
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Component, Path, PathBuf},
};

/// What `qemu-img` reads from sector 1 when looking for a VMDK parent.
const VMDK_DESCRIPTOR_BYTES: u64 = 20 * 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DiskKind {
    Raw,
    Qcow2,
    VmdkSparse,
    VmdkDescriptor,
    Vhdx,
    Vpc,
    Vdi,
}

/// The file an OVF disk href names: a bare name that resolves (symlinks
/// included) to a regular file under `dir`.
pub(crate) fn disk_in(dir: &Path, href: &str) -> Result<PathBuf> {
    let mut parts = Path::new(href).components();
    let bare = matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(name)), None) if name == href
    );
    if !bare {
        bail!("OVF disk href {href:?} must be a bare file name");
    }
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    let dir = dir
        .canonicalize()
        .with_context(|| format!("resolving {}", dir.display()))?;
    let path = dir
        .join(href)
        .canonicalize()
        .with_context(|| format!("disk {href:?} is missing"))?;
    if !path.starts_with(&dir) || !path.is_file() {
        bail!("OVF disk href {href:?} does not name a file beside the descriptor");
    }
    Ok(path)
}

fn bytes_at(file: &mut File, offset: u64, len: u64) -> Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = Vec::new();
    file.take(len).read_to_end(&mut buf)?;
    Ok(buf)
}

/// QEMU also takes a file for a VMDK descriptor when `version=` follows any
/// comments and blank lines.
fn looks_like_descriptor(head: &[u8]) -> bool {
    head.starts_with(b"# Disk DescriptorFile")
        || head
            .split(|&b| b == b'\n')
            .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
            .find(|line| !line.starts_with(b"#") && line.iter().any(|&b| b != b' '))
            .is_some_and(|line| matches!(line, b"version=1" | b"version=2" | b"version=3"))
}

/// Identifies a disk by its contents, never by its name or by `qemu-img`.
pub(crate) fn disk_kind(path: &Path) -> Result<DiskKind> {
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let len = file.metadata()?.len();
    let head = bytes_at(&mut file, 0, 512)?;
    let footer = bytes_at(&mut file, len.saturating_sub(512), 8)?;
    Ok(if head.starts_with(b"QFI\xfb") {
        DiskKind::Qcow2
    } else if head.starts_with(b"KDMV") {
        DiskKind::VmdkSparse
    } else if head.starts_with(b"vhdx") {
        DiskKind::Vhdx
    } else if head.starts_with(b"conectix") || (len >= 512 && footer == b"conectix") {
        DiskKind::Vpc
    } else if head.get(64..68) == Some(&0xbeda_107f_u32.to_le_bytes()) {
        DiskKind::Vdi
    } else if [
        b"COWD".as_slice(),
        b"QED\0",
        b"WithoutFreeSpace",
        b"WithouFreSpacExt",
    ]
    .iter()
    .any(|magic| head.starts_with(magic))
    {
        bail!("{}: unsupported disk format", path.display());
    } else if looks_like_descriptor(&head) {
        DiskKind::VmdkDescriptor
    } else {
        DiskKind::Raw
    })
}

/// Refuses a disk that would make `qemu-img` open another file.
fn require_self_contained(path: &Path, kind: DiskKind) -> Result<()> {
    let mut file = File::open(path)?;
    match kind {
        DiskKind::Qcow2 => {
            let head = bytes_at(&mut file, 0, 80)?;
            let be64 = |at: usize| {
                head.get(at..at + 8)
                    .and_then(|b| b.try_into().ok())
                    .map(u64::from_be_bytes)
                    .context("truncated qcow2 header")
            };
            if be64(8)? != 0 {
                bail!("qcow2 disk has a backing file; flatten it before import");
            }
            let version = head.get(4..8).context("truncated qcow2 header")?;
            // Incompatible feature bit 2: guest data lives in an external file.
            if version != 2u32.to_be_bytes() && be64(72)? & 0b100 != 0 {
                bail!("qcow2 disk has an external data file");
            }
        }
        DiskKind::VmdkSparse => {
            let head = bytes_at(&mut file, 0, 512)?;
            // With capacity 0, QEMU reads the file as a descriptor and opens its extents.
            if head.get(12..20).is_none_or(|c| c == [0; 8]) {
                bail!("VMDK disk has no capacity of its own");
            }
            let descriptor = bytes_at(&mut file, 512, VMDK_DESCRIPTOR_BYTES)?;
            let hint = b"parentFileNameHint";
            if descriptor.windows(hint.len()).any(|w| w == hint) {
                bail!("VMDK disk names a parent disk; consolidate snapshots before export");
            }
        }
        DiskKind::VmdkDescriptor => {
            bail!("unsupported VMDK descriptor; export a monolithicSparse or streamOptimized disk");
        }
        // QEMU's drivers for these never open a second file.
        DiskKind::Raw | DiskKind::Vhdx | DiskKind::Vpc | DiskKind::Vdi => {}
    }
    Ok(())
}

/// Converts a non-raw disk to raw.
pub(crate) async fn convert_to_raw(
    cfg: &Config,
    src: &Path,
    kind: DiskKind,
    out: &Path,
) -> Result<()> {
    let (source, target) = (src.to_owned(), out.to_owned());
    let native = tokio::task::spawn_blocking(move || match kind {
        DiskKind::Qcow2 => qcow2::convert_to_raw(&source, &target),
        DiskKind::VmdkSparse => vmdk::convert_sparse_to_raw(&source, &target),
        DiskKind::VmdkDescriptor => vmdk_descriptor::convert_descriptor_to_raw(&source, &target),
        _ => Ok(ConvertResult::Unsupported),
    })
    .await
    .context("disk conversion worker panicked")??;
    if matches!(native, ConvertResult::Converted) {
        return Ok(());
    }
    require_self_contained(src, kind)?;
    let format = match kind {
        DiskKind::Raw => "raw",
        DiskKind::Qcow2 => "qcow2",
        DiskKind::VmdkSparse | DiskKind::VmdkDescriptor => "vmdk",
        DiskKind::Vhdx => "vhdx",
        DiskKind::Vpc => "vpc",
        DiskKind::Vdi => "vdi",
    };
    crate::run_checked(
        &cfg.qemu_img_binary,
        &[
            "convert".into(),
            "-f".into(),
            format.into(),
            "-O".into(),
            "raw".into(),
            src.display().to_string(),
            out.display().to_string(),
        ],
    )
    .await
}
