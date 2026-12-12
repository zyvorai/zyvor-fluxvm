// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Minimal Firecracker-style ACPI tables for PVH Linux guests.
//! Writes RSDP @ RSDP_ADDR and XSDT/FADT/MADT into SYSTEM_MEM.

use crate::error::Result;
use crate::memory::{self, GuestMemory};
use crate::mptable::{IOAPIC_ADDR, LAPIC_ADDR};

fn checksum(buf: &[u8]) -> u8 {
    let mut s: u8 = 0;
    for b in buf {
        s = s.wrapping_add(*b);
    }
    (!s).wrapping_add(1)
}

fn write_header(buf: &mut [u8], sig: &[u8; 4], len: u32, rev: u8) {
    buf[0..4].copy_from_slice(sig);
    buf[4..8].copy_from_slice(&len.to_le_bytes());
    buf[8] = rev;
    buf[9] = 0; // checksum filled later
    buf[10..16].copy_from_slice(b"FLUXVM");
    buf[16..24].copy_from_slice(b"FLUXVM  ");
    buf[24..28].copy_from_slice(&1u32.to_le_bytes());
    buf[28..32].copy_from_slice(b"FLVM");
    buf[32..36].copy_from_slice(&1u32.to_le_bytes());
}

/// Install RSDP + XSDT + FADT + MADT (+ MCFG for ECAM). Returns RSDP GPA.
pub fn write_tables(mem: &mut GuestMemory, num_cpus: u8, hotplug: bool) -> Result<u64> {
    // Layout inside [SYSTEM_MEM_START, RSDP_ADDR):
    //   0x9fc00 MP table (existing)
    //   0xa0000 FADT
    //   0xa1000 MADT
    //   0xa2000 XSDT
    //   0xa3000 MCFG (H2 — points at PCI_MMCONFIG_START)
    // RSDP at 0xe0000
    const FADT: u64 = 0xa_0000;
    const MADT: u64 = 0xa_1000;
    const XSDT: u64 = 0xa_2000;
    const MCFG: u64 = 0xa_3000;
    const DSDT_GPA: u64 = 0xa_4000;
    let rsdp = memory::RSDP_ADDR;

    let dsdt = dsdt_table(hotplug);
    mem.write_at(DSDT_GPA, &dsdt)?;

    // ---- FADT (FACP) — PM1a blocks plus DSDT and the I/O reset register.
    let mut fadt = vec![0u8; 276];
    write_header(&mut fadt, b"FACP", 276, 5);
    fadt[40..44].copy_from_slice(&(DSDT_GPA as u32).to_le_bytes());
    fadt[45] = 1; // preferred_pm_profile = desktop
                  // pm1a_evt_blk @ 0x1000, len 4; pm1a_cnt_blk @ 0x1004, len 2 (legacy).
    fadt[56..60].copy_from_slice(&0x1000u32.to_le_bytes());
    fadt[64..68].copy_from_slice(&0x1004u32.to_le_bytes());
    if hotplug {
        // The SCI and the GPE0 block exist only with the hotplug controller.
        fadt[46..48].copy_from_slice(&(crate::acpi_hotplug::SCI_GSI as u16).to_le_bytes());
        fadt[80..84].copy_from_slice(&(crate::acpi_hotplug::GPE0_PORT as u32).to_le_bytes());
        fadt[92] = crate::acpi_hotplug::GPE0_LEN;
    }
    fadt[88] = 4; // pm1_evt_len
    fadt[89] = 2; // pm1_cnt_len
                  // Flags bit 10 = RESET_REG_SUP.
    fadt[112..116].copy_from_slice(&(1u32 << 10).to_le_bytes());
    // RESET_REG: System I/O, 8-bit, port 0xCF9, value 0x06 (ACPI reset).
    fadt[116] = 1; // SystemIO
    fadt[117] = 8; // bit width
    fadt[118] = 0;
    fadt[119] = 1; // byte access
    fadt[120..128].copy_from_slice(&0xCF9u64.to_le_bytes());
    fadt[128] = 0x06;
    fadt[140..148].copy_from_slice(&DSDT_GPA.to_le_bytes()); // X_DSDT
    fadt[9] = checksum(&fadt);
    mem.write_at(FADT, &fadt)?;

    // ---- MADT ----
    let madt_len = 44u32 + 8 * num_cpus as u32 + 12 + if hotplug { 10 } else { 0 };
    let mut madt = vec![0u8; madt_len as usize];
    write_header(&mut madt, b"APIC", madt_len, 3);
    madt[36..40].copy_from_slice(&LAPIC_ADDR.to_le_bytes());
    madt[40..44].copy_from_slice(&1u32.to_le_bytes()); // PCAT_COMPAT
    let mut off = 44usize;
    for i in 0..num_cpus {
        madt[off] = 0; // Local APIC
        madt[off + 1] = 8;
        madt[off + 2] = i; // ACPI processor id
        madt[off + 3] = i; // APIC id
        madt[off + 4..off + 8].copy_from_slice(&1u32.to_le_bytes()); // enabled
        off += 8;
    }
    madt[off] = 1; // IO APIC
    madt[off + 1] = 12;
    madt[off + 2] = 0; // IOAPIC id
    madt[off + 3] = 0;
    madt[off + 4..off + 8].copy_from_slice(&IOAPIC_ADDR.to_le_bytes());
    madt[off + 8..off + 12].copy_from_slice(&0u32.to_le_bytes()); // GSI base
    off += 12;
    if hotplug {
        // Interrupt source override: the SCI (ISA IRQ 9) is level triggered, active low.
        madt[off] = 2;
        madt[off + 1] = 10;
        madt[off + 2] = 0; // bus: ISA
        madt[off + 3] = crate::acpi_hotplug::SCI_GSI; // source IRQ
        madt[off + 4..off + 8]
            .copy_from_slice(&(crate::acpi_hotplug::SCI_GSI as u32).to_le_bytes());
        madt[off + 8..off + 10].copy_from_slice(&0x000fu16.to_le_bytes());
    }
    madt[9] = checksum(&madt);
    mem.write_at(MADT, &madt)?;

    // ---- MCFG (H2) — ECAM base for segment 0, buses 0–0 ----
    // struct: header(36) + reserved(8) + allocation(16) = 60
    let mut mcfg = vec![0u8; 60];
    write_header(&mut mcfg, b"MCFG", 60, 1);
    // allocation @ 44: base_addr(8), segment(2), start_bus(1), end_bus(1), reserved(4)
    mcfg[44..52].copy_from_slice(&memory::PCI_MMCONFIG_START.to_le_bytes());
    mcfg[52..54].copy_from_slice(&0u16.to_le_bytes()); // segment
    mcfg[54] = 0; // start bus
    mcfg[55] = 0; // end bus
    mcfg[9] = checksum(&mcfg);
    mem.write_at(MCFG, &mcfg)?;

    // ---- XSDT (FADT + MADT + MCFG) ----
    let xsdt_len = 36 + 8 * 3;
    let mut xsdt = vec![0u8; xsdt_len];
    write_header(&mut xsdt, b"XSDT", xsdt_len as u32, 1);
    xsdt[36..44].copy_from_slice(&FADT.to_le_bytes());
    xsdt[44..52].copy_from_slice(&MADT.to_le_bytes());
    xsdt[52..60].copy_from_slice(&MCFG.to_le_bytes());
    xsdt[9] = checksum(&xsdt);
    mem.write_at(XSDT, &xsdt)?;

    // ---- RSDP (ACPI 2.0, 36 bytes) ----
    let mut rsdp_buf = vec![0u8; 36];
    rsdp_buf[0..8].copy_from_slice(b"RSD PTR ");
    rsdp_buf[9..15].copy_from_slice(b"FLUXVM");
    rsdp_buf[15] = 2; // revision
    rsdp_buf[16..20].copy_from_slice(&0u32.to_le_bytes()); // rsdt (unused)
    rsdp_buf[20..24].copy_from_slice(&36u32.to_le_bytes());
    rsdp_buf[24..32].copy_from_slice(&XSDT.to_le_bytes());
    rsdp_buf[8] = checksum(&rsdp_buf[0..20]);
    rsdp_buf[32] = checksum(&rsdp_buf);
    mem.write_at(rsdp, &rsdp_buf)?;

    Ok(rsdp)
}

/// True when a guest write to port `0xCF9` is the ACPI reset value from FADT.
pub fn is_acpi_reset(port: u16, data: &[u8]) -> bool {
    port == 0xCF9 && data.first().is_some_and(|b| *b & 0x04 != 0)
}

/// DSDT with `\_SB.PCI0` (`PNP0A08` / `PNP0A03`) and a `_CRS` covering the
/// ECAM window plus the virtio BAR0 MMIO window.
pub fn dsdt_table(hotplug: bool) -> Vec<u8> {
    let aml = dsdt_aml(hotplug);
    let len = (36 + aml.len()) as u32;
    let mut table = vec![0u8; len as usize];
    write_header(&mut table, b"DSDT", len, 2);
    table[36..].copy_from_slice(&aml);
    table[9] = checksum(&table);
    table
}

fn name_seg(seg: &str) -> [u8; 4] {
    let mut out = [b'_'; 4];
    for (i, b) in seg.bytes().take(4).enumerate() {
        out[i] = b;
    }
    out
}

fn eisa_id(id: &str) -> u32 {
    let b = id.as_bytes();
    let d1 = (b[0] - 0x40) as u32;
    let d2 = (b[1] - 0x40) as u32;
    let d3 = (b[2] - 0x40) as u32;
    let prod = u32::from_str_radix(&id[3..7], 16).unwrap_or(0);
    // ACPI stores the compressed ID with its bytes swapped: PNP0A08 is the bytes
    // 41 D0 0A 08 in the AML stream, i.e. the dword 0x080AD041.
    ((d1 << 26) | (d2 << 21) | (d3 << 16) | (prod & 0xffff)).swap_bytes()
}

fn encode_pkg_len(len: usize) -> Vec<u8> {
    if len < 0x40 {
        vec![len as u8]
    } else if len < 0x1000 {
        vec![((len & 0x0F) as u8) | 0x40, (len >> 4) as u8]
    } else {
        vec![
            ((len & 0x0F) as u8) | 0x80,
            ((len >> 4) & 0xFF) as u8,
            ((len >> 12) & 0xFF) as u8,
        ]
    }
}

/// PkgLen for a body of `len` bytes, counting the length field itself.
fn encode_pkg_len_self(len: usize) -> Vec<u8> {
    let mut width = 1usize;
    loop {
        let enc = encode_pkg_len(width + len);
        if enc.len() == width {
            return enc;
        }
        width = enc.len();
    }
}

fn push_pkg(op: &[u8], name: &[u8], body: &[u8]) -> Vec<u8> {
    let payload = name.len() + body.len();
    let mut width = 1usize;
    loop {
        let enc = encode_pkg_len(width + payload);
        if enc.len() == width {
            let mut out = Vec::with_capacity(op.len() + enc.len() + payload);
            out.extend_from_slice(op);
            out.extend(enc);
            out.extend_from_slice(name);
            out.extend_from_slice(body);
            return out;
        }
        width = enc.len();
    }
}

fn memory32_fixed(base: u32, length: u32) -> Vec<u8> {
    let mut d = vec![0x86, 0x09, 0x00, 0x01];
    d.extend_from_slice(&base.to_le_bytes());
    d.extend_from_slice(&length.to_le_bytes());
    d
}

/// Word Address Space descriptor, bus numbers `min..=max`, consumed by the bridge.
fn word_bus_number(min: u16, max: u16) -> Vec<u8> {
    let mut d = vec![0x88, 0x0d, 0x00, 0x02, 0x0c, 0x00];
    d.extend(0u16.to_le_bytes()); // granularity
    d.extend(min.to_le_bytes());
    d.extend(max.to_le_bytes());
    d.extend(0u16.to_le_bytes()); // translation
    d.extend((max - min + 1).to_le_bytes());
    d
}

/// DWord Address Space descriptor, a read/write memory window `base..base+len`.
fn dword_memory(base: u32, len: u32) -> Vec<u8> {
    let mut d = vec![0x87, 0x17, 0x00, 0x00, 0x0c, 0x01];
    d.extend(0u32.to_le_bytes()); // granularity
    d.extend(base.to_le_bytes());
    d.extend((base + (len - 1)).to_le_bytes());
    d.extend(0u32.to_le_bytes()); // translation
    d.extend(len.to_le_bytes());
    d
}

/// `Device (MB00)` with `_HID PNP0C02`: reserves the ECAM window so the guest
/// accepts it for PCI configuration access, and the virtio-mmio window, which
/// is not behind the host bridge and so does not belong in its `_CRS`.
fn motherboard_resources() -> Vec<u8> {
    let mut res = memory32_fixed(memory::PCI_MMCONFIG_START as u32, 0x0010_0000);
    res.extend(memory32_fixed(memory::MMIO_WINDOW as u32, VIRTIO_MMIO_SPAN));
    res.extend_from_slice(&[0x79, 0x00]); // end tag
    let mut inner = vec![0x0A, res.len() as u8];
    inner.extend(res);
    let mut crs = vec![0x11];
    crs.extend(encode_pkg_len_self(inner.len()));
    crs.extend(inner);

    let mut body = vec![0x08];
    body.extend(name_seg("_HID"));
    body.push(0x0C);
    body.extend(eisa_id("PNP0C02").to_le_bytes());
    body.push(0x08);
    body.extend(name_seg("_UID"));
    body.extend([0x0A, 0x01]);
    body.push(0x08);
    body.extend(name_seg("_CRS"));
    body.extend(crs);
    push_pkg(&[0x5B, 0x82], &name_seg("MB00"), &body)
}

/// Room for the virtio-mmio devices: slots 0..=12 of 0x200 bytes (root, net, vsock,
/// balloon, rng and up to eight data disks).
const VIRTIO_MMIO_SPAN: u32 = 0x2000;

fn dsdt_aml(hotplug: bool) -> Vec<u8> {
    // With hotplug the ECAM window belongs to a PNP0C02 motherboard device below:
    // Linux only trusts MMCONFIG that firmware reserved there ("not reserved in
    // ACPI motherboard resources" otherwise) and falls back to port 0xCF8.
    let mut crs_bytes = if hotplug {
        Vec::new()
    } else {
        memory32_fixed(memory::PCI_MMCONFIG_START as u32, 0x0010_0000)
    };
    if !hotplug {
        crs_bytes.extend(memory32_fixed(memory::MMIO_WINDOW as u32, 0x1000));
    }
    if hotplug {
        crs_bytes.extend(word_bus_number(0, 0xff));
        crs_bytes.extend(dword_memory(
            crate::pci_bus::PCI_MEM_START as u32,
            crate::pci_bus::PCI_MEM_SIZE as u32,
        ));
    }
    crs_bytes.extend_from_slice(&[0x79, 0x00]); // end tag

    // Buffer(PkgLen) { BufferSize (ByteConst), bytes }
    let mut inner = vec![0x0A, crs_bytes.len() as u8];
    inner.extend(crs_bytes);
    let mut crs = vec![0x11];
    crs.extend(encode_pkg_len_self(inner.len()));
    crs.extend(inner);

    let mut dev_body = Vec::new();
    for (name, id) in [("_HID", "PNP0A08"), ("_CID", "PNP0A03")] {
        dev_body.push(0x08);
        dev_body.extend(name_seg(name));
        dev_body.push(0x0C);
        dev_body.extend(eisa_id(id).to_le_bytes());
    }
    dev_body.push(0x08);
    dev_body.extend(name_seg("_UID"));
    dev_body.push(0x00); // Zero
    dev_body.push(0x08);
    dev_body.extend(name_seg("_STA"));
    dev_body.extend([0x0A, 0x0F]);
    dev_body.push(0x08);
    dev_body.extend(name_seg("_CRS"));
    dev_body.extend(crs);
    let hp = hotplug.then(crate::acpi_hotplug::hotplug_aml);
    if let Some(hp) = &hp {
        dev_body.extend_from_slice(&hp.in_pci0);
    }

    let mut device = push_pkg(&[0x5B, 0x82], &name_seg("PCI0"), &dev_body);
    if hotplug {
        device.extend(motherboard_resources());
    }
    let mut sb_name = vec![0x5C];
    sb_name.extend(name_seg("_SB_"));
    let mut aml = push_pkg(&[0x10], &sb_name, &device);
    if let Some(hp) = hp {
        aml.extend(hp.top_level);
    }
    aml
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsdt_checksums_and_names_pci0() {
        let table = dsdt_table(false);
        assert_eq!(&table[0..4], b"DSDT");
        let sum = table.iter().fold(0u8, |a, b| a.wrapping_add(*b));
        assert_eq!(sum, 0);
        assert!(table.windows(4).any(|w| w == b"PCI0"));
        // The bytes iasl emits for EisaId("PNP0A08") / ("PNP0A03").
        assert_eq!(eisa_id("PNP0A08").to_le_bytes(), [0x41, 0xD0, 0x0A, 0x08]);
        assert_eq!(eisa_id("PNP0A03").to_le_bytes(), [0x41, 0xD0, 0x0A, 0x03]);
        assert_eq!(eisa_id("PNP0C02").to_le_bytes(), [0x41, 0xD0, 0x0C, 0x02]);
        let hid = eisa_id("PNP0A08").to_le_bytes();
        let cid = eisa_id("PNP0A03").to_le_bytes();
        assert!(
            table.windows(4).any(|w| w == hid),
            "DSDT missing PCI Express _HID"
        );
        assert!(table.windows(4).any(|w| w == cid), "DSDT missing PCI _CID");
    }

    #[test]
    fn the_virtio_mmio_window_sits_beside_the_bridge_not_behind_it_when_hotplug_is_on() {
        let find = |t: &[u8], needle: &[u8]| t.windows(needle.len()).position(|w| w == needle);
        let small = memory32_fixed(memory::MMIO_WINDOW as u32, 0x1000);
        let wide = memory32_fixed(memory::MMIO_WINDOW as u32, VIRTIO_MMIO_SPAN);
        let (plain, hp) = (dsdt_table(false), dsdt_table(true));
        assert!(find(&plain, &small).is_some(), "plain keeps it in PCI0");
        assert!(find(&hp, &small).is_none(), "not in the bridge's _CRS");
        let mb = find(&hp, b"MB00").unwrap();
        assert!(
            find(&hp, &wide).unwrap() > mb,
            "reserved by the motherboard device"
        );
    }

    #[test]
    fn hotplug_dsdt_adds_the_controller_and_stays_checksummed() {
        let plain = dsdt_table(false);
        let hp = dsdt_table(true);
        assert!(hp.len() > plain.len() + 1000);
        assert_eq!(hp.iter().fold(0u8, |a, b| a.wrapping_add(*b)), 0);
        assert!(hp.windows(4).any(|w| w == b"_E01"));
        assert!(hp.windows(4).any(|w| w == b"MB00"), "motherboard resources");
        assert!(
            hp.windows(4).any(|w| w == eisa_id("PNP0C02").to_le_bytes()),
            "PNP0C02 id"
        );
        assert!(!plain.windows(4).any(|w| w == b"MB00"));
        assert!(hp.windows(4).any(|w| w == b"PCNT"));
        assert!(
            !plain.windows(4).any(|w| w == b"PCNT"),
            "no controller without hotplug"
        );
        // The length field matches the table.
        let len = u32::from_le_bytes(hp[4..8].try_into().unwrap()) as usize;
        assert_eq!(len, hp.len());
    }

    #[test]
    fn acpi_reset_recognizes_cf9() {
        assert!(is_acpi_reset(0xCF9, &[0x06]));
        assert!(is_acpi_reset(0xCF9, &[0x0E]));
        assert!(!is_acpi_reset(0xCF9, &[0x00]));
        assert!(!is_acpi_reset(0x64, &[0x06]));
    }
}
