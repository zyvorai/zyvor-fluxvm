// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! A look inside the saved state of a qcow2 internal snapshot, for snapshots
//! that carry no device record ([`crate::topology`]). Only what the stream
//! names plainly is read: the RAM blocks listed at its start and the `apic`
//! section of each vCPU near its end. Anything unexpected reads as "unknown".

use anyhow::{Context, Result, ensure};
use std::collections::BTreeSet;
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;

/// The RAM block list comes first.
const HEAD: u64 = 64 * 1024;
/// Device sections come last, after all the RAM.
const TAIL: u64 = 16 * 1024 * 1024;
const OFFSET_MASK: u64 = 0x00ff_ffff_ffff_fe00;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Saved {
    /// `None` where vCPUs have no APIC section (not x86).
    pub vcpus: Option<usize>,
    /// Hot-added memory modules.
    pub dimms: usize,
}

struct Image {
    file: File,
    cluster_bits: u32,
}

impl Image {
    fn bytes<const N: usize>(&self, at: u64) -> Result<[u8; N]> {
        let mut b = [0; N];
        self.file.read_exact_at(&mut b, at)?;
        Ok(b)
    }
    fn u16(&self, at: u64) -> Result<u16> {
        Ok(u16::from_be_bytes(self.bytes(at)?))
    }
    fn u32(&self, at: u64) -> Result<u32> {
        Ok(u32::from_be_bytes(self.bytes(at)?))
    }
    fn u64(&self, at: u64) -> Result<u64> {
        Ok(u64::from_be_bytes(self.bytes(at)?))
    }

    /// `len` bytes at guest offset `from` of the image seen through `l1`.
    fn read(&self, l1: (u64, u64), from: u64, len: u64) -> Result<Vec<u8>> {
        let cluster = 1u64 << self.cluster_bits;
        let per_l2 = cluster / 8;
        let mut out = Vec::with_capacity(len as usize);
        let mut at = from;
        while at < from + len {
            let index = at / cluster;
            let within = at % cluster;
            let n = (cluster - within).min(from + len - at);
            ensure!(index / per_l2 < l1.1, "offset beyond the L1 table");
            let l2 = self.u64(l1.0 + 8 * (index / per_l2))? & OFFSET_MASK;
            let entry = if l2 == 0 {
                0
            } else {
                self.u64(l2 + 8 * (index % per_l2))?
            };
            ensure!(entry & (1 << 62) == 0, "compressed cluster");
            let host = entry & OFFSET_MASK;
            let start = out.len();
            out.resize(start + n as usize, 0);
            if host != 0 && entry & 1 == 0 {
                self.file.read_exact_at(&mut out[start..], host + within)?;
            }
            at += n;
        }
        Ok(out)
    }
}

/// `None` when `disk` holds no saved state under `tag`.
pub(crate) fn inspect(disk: &Path, tag: &str) -> Result<Option<Saved>> {
    let mut image = Image {
        file: File::open(disk).with_context(|| format!("opening {}", disk.display()))?,
        cluster_bits: 0,
    };
    ensure!(image.bytes::<4>(0)? == *b"QFI\xfb", "not a qcow2 image");
    image.cluster_bits = image.u32(20)?;
    ensure!((9..=21).contains(&image.cluster_bits), "bad cluster size");
    let disk_size = image.u64(24)?;
    // Bit 4: extended L2 entries, which are twice as wide.
    ensure!(
        image.u32(4)? < 3 || image.u64(72)? & (1 << 4) == 0,
        "extended L2 entries"
    );
    let count = image.u32(60)?;
    let mut at = image.u64(64)?;
    for _ in 0..count {
        let l1 = (image.u64(at)?, u64::from(image.u32(at + 8)?));
        let (id_len, name_len) = (u64::from(image.u16(at + 12)?), image.u16(at + 14)?);
        let extra = u64::from(image.u32(at + 36)?);
        let mut state_size = u64::from(image.u32(at + 32)?);
        if extra >= 8 {
            state_size = image.u64(at + 40)?;
        }
        let size_then = if extra >= 16 {
            image.u64(at + 48)?
        } else {
            disk_size
        };
        let mut name = vec![0; usize::from(name_len)];
        image
            .file
            .read_exact_at(&mut name, at + 40 + extra + id_len)?;
        if name != tag.as_bytes() {
            at += (40 + extra + id_len + u64::from(name_len)).next_multiple_of(8);
            continue;
        }
        if state_size == 0 {
            return Ok(None);
        }
        // The state is stored past the end of the disk, at the next L1 boundary.
        let span = 1u64 << (2 * image.cluster_bits - 3);
        let start = size_then.next_multiple_of(span);
        let head = image.read(l1, start, state_size.min(HEAD))?;
        ensure!(head.starts_with(b"QEVM"), "no migration stream");
        let tail_len = state_size.min(TAIL);
        let tail = image.read(l1, start + state_size - tail_len, tail_len)?;
        return Ok(Some(parse(&head, &tail)));
    }
    Ok(None)
}

fn parse(head: &[u8], tail: &[u8]) -> Saved {
    // `<name length> mem-hotplug-<n>` in the RAM block list.
    let dimms: BTreeSet<&[u8]> = head
        .windows(13)
        .enumerate()
        .filter(|(i, w)| *i > 0 && &w[..12] == b"mem-hotplug-" && w[12].is_ascii_digit())
        .filter_map(|(i, _)| head.get(i..i + usize::from(head[i - 1])))
        .collect();
    // A full section: type 4, section id, `4 "apic"`, instance id, version 3.
    let apics: BTreeSet<&[u8]> = tail
        .windows(18)
        .filter(|w| w[0] == 4 && &w[5..10] == b"\x04apic" && w[14..18] == [0, 0, 0, 3])
        .map(|w| &w[10..14])
        .collect();
    Saved {
        vcpus: (!apics.is_empty()).then_some(apics.len()),
        dimms: dimms.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_vcpus_and_hot_added_modules_in_a_stream() {
        let head = b"QEVM....\x03ram....\x06pc.ram........\x0dmem-hotplug-0........";
        let apic = |instance: u8| {
            let mut s = vec![4, 0, 0, 0, 9, 4];
            s.extend(b"apic");
            s.extend([0, 0, 0, instance, 0, 0, 0, 3, 0xfe]);
            s
        };
        let tail = [apic(0), apic(1)].concat();
        assert_eq!(
            parse(head, &tail),
            Saved {
                vcpus: Some(2),
                dimms: 1
            }
        );
        assert_eq!(
            parse(b"QEVM", b"no sections"),
            Saved {
                vcpus: None,
                dimms: 0
            }
        );
    }
}
