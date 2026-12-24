// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! A minimal `newc` cpio writer. The Linux hosts append one to the boot initramfs to hand a microVM its
//! `config.json` and agent token (the kernel unpacks concatenated archives in order), so no shared filesystem
//! and no `virtiofsd` is needed.

/// Pad `out` with NULs to a multiple of four bytes, as `newc` requires between records and archives.
fn pad(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

fn record(out: &mut Vec<u8>, ino: u32, mode: u32, name: &str, data: &[u8]) {
    let fields: [u32; 13] = [
        ino,
        mode,
        0, // uid
        0, // gid
        1, // nlink
        0, // mtime
        data.len() as u32,
        0, // devmajor
        0, // devminor
        0, // rdevmajor
        0, // rdevminor
        name.len() as u32 + 1,
        0, // check
    ];
    out.extend_from_slice(b"070701");
    for f in fields {
        out.extend_from_slice(format!("{f:08X}").as_bytes());
    }
    out.extend_from_slice(name.as_bytes());
    out.push(0);
    pad(out);
    out.extend_from_slice(data);
    pad(out);
}

/// `base` (an initramfs, compressed or not) followed by an uncompressed archive of regular files.
/// Names are relative (`fluxvm/meta/config.json`); their directories must already exist in `base`.
pub fn append(mut base: Vec<u8>, files: &[(&str, u32, &[u8])]) -> Vec<u8> {
    pad(&mut base);
    for (i, (name, mode, data)) in files.iter().enumerate() {
        record(&mut base, i as u32 + 1, 0o100_000 | mode, name, data);
    }
    record(&mut base, 0, 0, "TRAILER!!!", &[]);
    base
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appends_an_aligned_archive_after_the_base() {
        let out = append(b"abcde".to_vec(), &[("a/b", 0o600, b"xyz")]);
        assert_eq!(&out[..8], b"abcde\0\0\0");
        assert_eq!(&out[8..14], b"070701");
        // mode: regular file, 0600
        assert_eq!(&out[8 + 6 + 8..8 + 6 + 16], b"00008180");
        // header (110) + "a/b\0" padded to 116, then the data padded to 4
        assert_eq!(&out[8 + 116..8 + 120], b"xyz\0");
        assert!(out.len().is_multiple_of(4));
        assert!(out.windows(10).any(|w| w == b"TRAILER!!!"));
    }
}
