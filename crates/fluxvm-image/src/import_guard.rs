// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Keeps a disk conversion or clone inside the files it was given. An OVF
//! descriptor and a disk come from whoever authored the image (for a VM's raw
//! disk, the guest), and both can name other files: a disk href, a qcow2
//! backing or data file, a VMDK extent or parent.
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

/// Longest backing chain followed.
const MAX_CHAIN: usize = 16;

/// qcow2 header extension that names the backing file's format.
const BACKING_FORMAT_EXTENSION: u32 = 0xe279_2aca;

impl DiskKind {
    /// The `qemu-img` driver for this format.
    pub(crate) fn qemu_name(self) -> &'static str {
        match self {
            DiskKind::Raw => "raw",
            DiskKind::Qcow2 => "qcow2",
            DiskKind::VmdkSparse | DiskKind::VmdkDescriptor => "vmdk",
            DiskKind::Vhdx => "vhdx",
            DiskKind::Vpc => "vpc",
            DiskKind::Vdi => "vdi",
        }
    }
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

/// Images that may not name any file: one named as raw (a header inside it is
/// data, and a clone of a VM's raw disk holds whatever the guest wrote), and a
/// download, which arrives alone.
pub(crate) fn stands_alone(cfg: &Config, path: &Path) -> Result<bool> {
    let real = path
        .canonicalize()
        .with_context(|| format!("resolving {}", path.display()))?;
    let raw_name = |p: &Path| {
        matches!(
            p.extension().and_then(|e| e.to_str()),
            Some(e) if e.eq_ignore_ascii_case("raw") || e.eq_ignore_ascii_case("ext4")
        )
    };
    Ok(raw_name(path)
        || raw_name(&real)
        || fluxvm_core::policy::path_within(&real, &cfg.state_dir.join("downloads")))
}

/// The backing file a qcow2 names, and the format it declares for it.
fn qcow2_backing(path: &Path) -> Result<Option<(String, Option<String>)>> {
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let head = bytes_at(&mut file, 0, 104)?;
    if head.len() < 72 {
        bail!("truncated qcow2 header");
    }
    let be32 = |b: &[u8]| u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    let version = be32(&head[4..]);
    let offset = u64::from(be32(&head[8..])) << 32 | u64::from(be32(&head[12..]));
    if offset == 0 {
        return Ok(None);
    }
    let size = u64::from(be32(&head[16..]));
    // QEMU reads header extensions from the end of the header up to the name.
    let mut at = match version {
        2 => 72,
        _ if head.len() >= 104 => u64::from(be32(&head[100..])),
        _ => bail!("truncated qcow2 header"),
    };
    if size == 0 || size > 1023 || offset < at || offset > 1 << 21 {
        bail!("invalid qcow2 backing file name");
    }
    let name = bytes_at(&mut file, offset, size)?;
    if name.len() as u64 != size || name.contains(&0) {
        bail!("invalid qcow2 backing file name");
    }
    let name = String::from_utf8(name).context("qcow2 backing file name is not UTF-8")?;
    let mut format = None;
    while at + 8 <= offset {
        let extension = bytes_at(&mut file, at, 8)?;
        if extension.len() != 8 || be32(&extension) == 0 {
            break;
        }
        let len = u64::from(be32(&extension[4..]));
        if len > offset - at - 8 {
            bail!("invalid qcow2 header extension");
        }
        if be32(&extension) == BACKING_FORMAT_EXTENSION {
            let value = bytes_at(&mut file, at + 8, len)?;
            let value = value.split(|&b| b == 0).next().unwrap_or_default();
            format = Some(String::from_utf8_lossy(value).into_owned());
        }
        at += 8 + len.next_multiple_of(8);
    }
    Ok(Some((name, format)))
}

/// Checks every file QEMU would open for `path`, which it takes from the image
/// itself. A qcow2 backing file is followed only to a file in the directory of
/// the image that names it, or under `policy.allowed_image_dirs`. Nothing else
/// may name a file.
pub(crate) fn check_chain(cfg: &Config, path: &Path, kind: DiskKind) -> Result<()> {
    let (mut path, mut kind) = (path.to_owned(), kind);
    for _ in 0..MAX_CHAIN {
        if kind != DiskKind::Qcow2 {
            return require_self_contained(&path, kind);
        }
        require_no_data_file(&path)?;
        let Some((name, declared)) = qcow2_backing(&path)? else {
            return Ok(());
        };
        let refused = || format!("{} names the backing file {name:?}", path.display());
        if stands_alone(cfg, &path)? {
            bail!(
                "{}: a raw-named or downloaded image may not name another file",
                refused()
            );
        }
        // QEMU reads `json:` and `protocol:` names as something other than a path.
        if name.split('/').next().is_some_and(|c| c.contains(':')) {
            bail!("{}, which is not a plain path", refused());
        }
        // Joined as QEMU does it, so the next name resolves from the same place.
        let directory = path.parent().context("image has no directory")?;
        let next = directory.join(&name);
        let real = next
            .canonicalize()
            .with_context(|| format!("{}, which is missing", refused()))?;
        let beside = real.parent() == Some(directory.canonicalize()?.as_path());
        let allowed = cfg
            .policy
            .allowed_image_dirs
            .as_ref()
            .is_some_and(|dirs| fluxvm_core::policy::image_within_allowed(&real, dirs));
        if !(beside || allowed) || !real.is_file() {
            bail!(
                "{}, which is neither beside it nor under policy.allowed_image_dirs; flatten it with qemu-img convert",
                refused()
            );
        }
        // Declared raw: QEMU reads the bytes and follows nothing in them.
        if declared.as_deref() == Some("raw") {
            return Ok(());
        }
        kind = disk_kind(&real)?;
        if declared.is_some_and(|d| d != kind.qemu_name()) {
            bail!("{}, which is not in the declared format", refused());
        }
        path = next;
    }
    bail!("backing chain is longer than {MAX_CHAIN} images")
}

/// The format QEMU may be told an existing disk has, judged by its contents. A
/// qcow2 also needs [`check_named_files`] or [`check_linked_files`].
pub fn disk_source_format(path: &Path) -> Result<&'static str> {
    match disk_kind(path)? {
        kind @ (DiskKind::Raw | DiskKind::Qcow2) => Ok(kind.qemu_name()),
        kind => bail!(
            "disk format {:?} is not supported (raw or qcow2)",
            kind.qemu_name()
        ),
    }
}

/// Checks every file QEMU would open for the image at `path`: see [`check_chain`].
pub fn check_named_files(cfg: &Config, path: &Path) -> Result<()> {
    check_chain(cfg, path, disk_kind(path)?)
}

/// [`check_named_files`] for an image QEMU opens through a link elsewhere. It
/// would look for a relative backing name beside the link, so one is refused.
pub fn check_linked_files(cfg: &Config, image: &Path) -> Result<()> {
    let real = image
        .canonicalize()
        .with_context(|| format!("resolving {}", image.display()))?;
    if disk_kind(&real)? == DiskKind::Qcow2
        && let Some((name, _)) = qcow2_backing(&real)?
        && !Path::new(&name).is_absolute()
    {
        bail!("an attached image needs an absolute backing file name, not {name:?}");
    }
    check_named_files(cfg, &real)
}

/// [`check_named_files`] for a qcow2 overlay FluxVM wrote itself. The backing
/// file it names was checked against the request that chose it, and may be
/// anywhere; what that file names in turn is checked like any other image.
pub fn check_overlay_files(cfg: &Config, overlay: &Path) -> Result<()> {
    require_no_data_file(overlay)?;
    let Some((name, declared)) = qcow2_backing(overlay)? else {
        return Ok(());
    };
    if declared.as_deref() == Some("raw") {
        return Ok(());
    }
    let backing = overlay
        .parent()
        .context("image has no directory")?
        .join(name);
    check_named_files(cfg, &backing)
}

/// Refuses a qcow2 whose guest data lives in another file.
fn require_no_data_file(path: &Path) -> Result<()> {
    let head = bytes_at(&mut File::open(path)?, 0, 80)?;
    let version = head.get(4..8).context("truncated qcow2 header")?;
    // Incompatible feature bit 2: external data file.
    if version != 2u32.to_be_bytes() && head.get(79).context("truncated qcow2 header")? & 0b100 != 0
    {
        bail!("qcow2 disk has an external data file");
    }
    Ok(())
}

/// Refuses a disk that would make `qemu-img` open another file.
pub(crate) fn require_self_contained(path: &Path, kind: DiskKind) -> Result<()> {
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
                bail!("qcow2 disk has a backing file; flatten it first");
            }
            require_no_data_file(path)?;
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
    crate::run_checked(
        &cfg.qemu_img_binary,
        &[
            "convert".into(),
            "-f".into(),
            kind.qemu_name().into(),
            "-O".into(),
            "raw".into(),
            src.display().to_string(),
            out.display().to_string(),
        ],
    )
    .await
}
