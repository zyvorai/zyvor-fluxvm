// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! ACPI power-management block, GPE and PCI hotplug controller.
//!
//! Stage 4 of `docs/design-kvm-pci-hotplug.md`. Linux's `acpiphp` learns that a
//! slot changed from an ACPI event: the VMM raises the SCI, the guest reads the
//! GPE status, runs `_E01`, which reads the controller below and `Notify`s the
//! slot device; the guest then rescans the bus (insert) or asks the slot to
//! eject (`_EJ0`). This module is the device side of that and the AML for it.
//!
//! I/O ports: PM1a event block at `0x1000` (status, enable), PM1a control at
//! `0x1004`, GPE0 block at `0x1010` (status 4 bytes, enable 4 bytes) and the
//! hotplug controller at `0x1020`:
//!
//! | offset | name | access |
//! |---|---|---|
//! | 0x00 | `PCIU` | read: slots with a pending insertion, cleared by the read |
//! | 0x04 | `PCID` | read: slots with a pending removal, cleared by the read |
//! | 0x08 | `B0EJ` | write: a bit per slot the guest ejects |
//! | 0x0c | `PCIP` | read: slots that hold a device |

use crate::bus::PioDevice;
use crate::error::Result;
use std::sync::{Arc, Mutex};

pub const PM1_EVT_PORT: u16 = 0x1000;
pub const PM1_CNT_PORT: u16 = 0x1004;
pub const GPE0_PORT: u16 = 0x1010;
pub const GPE0_LEN: u8 = 8;
pub const HOTPLUG_PORT: u16 = 0x1020;
pub const HOTPLUG_LEN: u16 = 0x10;
/// The SCI is routed to this GSI (FADT `SCI_INT`).
pub const SCI_GSI: u8 = 9;
/// GPE bit the PCI hotplug event uses: `_E01`.
pub const GPE_PCI_HOTPLUG: u8 = 1;
/// Slots 1..=31 can hold a device.
pub const SLOTS: u32 = 32;

const SCI_EN: u16 = 1;
/// SLP_TYP S5 with SLP_EN: the guest asks for power off.
const SLP_EN: u16 = 1 << 13;

/// GSI the legacy INTx of the device in `slot` is routed to (`_PRT`). Slots
/// share eight IOAPIC pins above the ISA range.
pub fn slot_gsi(slot: u32) -> u32 {
    16 + (slot.saturating_sub(1) % 8)
}

type SciFn = Box<dyn Fn(bool) + Send + Sync>;
type EjectFn = Box<dyn Fn(u32) + Send + Sync>;

/// The controller's registers and slot bits, for a snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AcpiState {
    pm1_sts: u16,
    pm1_en: u16,
    pm1_cnt: u16,
    gpe_sts: [u8; 4],
    gpe_en: [u8; 4],
    up: u32,
    down: u32,
    present: u32,
    sci_level: bool,
}

#[derive(Default)]
struct State {
    pm1_sts: u16,
    pm1_en: u16,
    pm1_cnt: u16,
    gpe_sts: [u8; 4],
    gpe_en: [u8; 4],
    up: u32,
    down: u32,
    present: u32,
    sci_level: bool,
    power_off: bool,
}

pub struct AcpiHotplug {
    st: Mutex<State>,
    sci: SciFn,
    eject: EjectFn,
}

impl AcpiHotplug {
    /// `sci(level)` drives the SCI line; `eject(slot)` is called when the guest
    /// has released a slot and the VMM should drop the device.
    pub fn new(sci: SciFn, eject: EjectFn) -> Arc<Self> {
        Arc::new(Self {
            st: Mutex::new(State {
                pm1_cnt: SCI_EN,
                ..Default::default()
            }),
            sci,
            eject,
        })
    }

    fn update_sci(&self, st: &mut State) {
        let level = (st.pm1_sts & st.pm1_en) != 0
            || st.gpe_sts.iter().zip(&st.gpe_en).any(|(s, e)| s & e != 0);
        if level != st.sci_level {
            st.sci_level = level;
            (self.sci)(level);
        }
    }

    pub fn export(&self) -> AcpiState {
        let st = self.st.lock().unwrap();
        AcpiState {
            pm1_sts: st.pm1_sts,
            pm1_en: st.pm1_en,
            pm1_cnt: st.pm1_cnt,
            gpe_sts: st.gpe_sts,
            gpe_en: st.gpe_en,
            up: st.up,
            down: st.down,
            present: st.present,
            sci_level: st.sci_level,
        }
    }

    /// Put the registers back. The SCI line itself comes back with the restored interrupt controller, so
    /// `sci` is not called.
    pub fn import(&self, s: &AcpiState) {
        let mut st = self.st.lock().unwrap();
        st.pm1_sts = s.pm1_sts;
        st.pm1_en = s.pm1_en;
        st.pm1_cnt = s.pm1_cnt;
        st.gpe_sts = s.gpe_sts;
        st.gpe_en = s.gpe_en;
        st.up = s.up;
        st.down = s.down;
        st.present = s.present;
        st.sci_level = s.sci_level;
    }

    /// A device is already in `slot` at boot: `_STA` reports it, no event.
    pub fn mark_present(&self, slot: u32) {
        self.st.lock().unwrap().present |= 1 << slot;
    }

    /// A device was added to `slot` at run time: tell the guest.
    pub fn device_added(&self, slot: u32) {
        let mut st = self.st.lock().unwrap();
        st.present |= 1 << slot;
        st.up |= 1 << slot;
        st.gpe_sts[0] |= 1 << GPE_PCI_HOTPLUG;
        self.update_sci(&mut st);
    }

    /// Ask the guest to release the device in `slot`; it is dropped once the
    /// guest ejects it.
    pub fn eject_requested(&self, slot: u32) {
        let mut st = self.st.lock().unwrap();
        st.down |= 1 << slot;
        st.gpe_sts[0] |= 1 << GPE_PCI_HOTPLUG;
        self.update_sci(&mut st);
    }

    pub fn is_present(&self, slot: u32) -> bool {
        self.st.lock().unwrap().present & (1 << slot) != 0
    }

    /// The guest wrote SLP_EN with S5: the VM should power off.
    pub fn power_off_requested(&self) -> bool {
        self.st.lock().unwrap().power_off
    }

    pub fn sci_asserted(&self) -> bool {
        self.st.lock().unwrap().sci_level
    }
}

impl PioDevice for AcpiHotplug {
    fn name(&self) -> &'static str {
        "acpi-pm-hotplug"
    }

    fn port_range(&self) -> std::ops::RangeInclusive<u16> {
        PM1_EVT_PORT..=HOTPLUG_PORT + HOTPLUG_LEN - 1
    }

    fn io_in(&self, port: u16, data: &mut [u8]) -> Result<()> {
        let mut st = self.st.lock().unwrap();
        let val = |st: &mut State, off: u16| -> u32 {
            match off {
                // PM1a status / enable
                0x1000..=0x1001 => st.pm1_sts as u32 >> (8 * (off - 0x1000)),
                0x1002..=0x1003 => st.pm1_en as u32 >> (8 * (off - 0x1002)),
                0x1004..=0x1005 => st.pm1_cnt as u32 >> (8 * (off - 0x1004)),
                0x1010..=0x1013 => st.gpe_sts[(off - 0x1010) as usize] as u32,
                0x1014..=0x1017 => st.gpe_en[(off - 0x1014) as usize] as u32,
                0x1020..=0x1023 => {
                    let v = st.up >> (8 * (off - 0x1020));
                    if off == 0x1023 {
                        st.up = 0;
                    }
                    v & 0xff
                }
                0x1024..=0x1027 => {
                    let v = st.down >> (8 * (off - 0x1024));
                    if off == 0x1027 {
                        st.down = 0;
                    }
                    v & 0xff
                }
                0x102c..=0x102f => (st.present >> (8 * (off - 0x102c))) & 0xff,
                _ => 0,
            }
        };
        for (i, d) in data.iter_mut().enumerate() {
            *d = val(&mut st, port + i as u16) as u8;
        }
        Ok(())
    }

    fn io_out(&self, port: u16, data: &[u8]) -> Result<()> {
        let mut st = self.st.lock().unwrap();
        let mut eject = 0u32;
        for (i, b) in data.iter().enumerate() {
            let p = port + i as u16;
            let b = *b;
            match p {
                // Status bits are write-1-to-clear.
                0x1000 => st.pm1_sts &= !(b as u16),
                0x1001 => st.pm1_sts &= !((b as u16) << 8),
                0x1002 => st.pm1_en = (st.pm1_en & 0xff00) | b as u16,
                0x1003 => st.pm1_en = (st.pm1_en & 0x00ff) | ((b as u16) << 8),
                0x1004 => st.pm1_cnt = (st.pm1_cnt & 0xff00) | b as u16 | SCI_EN,
                0x1005 => {
                    st.pm1_cnt = (st.pm1_cnt & 0x00ff) | ((b as u16) << 8) | SCI_EN;
                    if st.pm1_cnt & SLP_EN != 0 && (st.pm1_cnt >> 10) & 7 == 5 {
                        st.power_off = true;
                    }
                }
                0x1010..=0x1013 => st.gpe_sts[(p - 0x1010) as usize] &= !b,
                0x1014..=0x1017 => st.gpe_en[(p - 0x1014) as usize] = b,
                0x1028..=0x102b => eject |= (b as u32) << (8 * (p - 0x1028)),
                _ => {}
            }
        }
        self.update_sci(&mut st);
        let ejected = eject & st.present;
        st.present &= !ejected;
        drop(st);
        for slot in 1..SLOTS {
            if ejected & (1 << slot) != 0 {
                (self.eject)(slot);
            }
        }
        Ok(())
    }
}

// ---- AML --------------------------------------------------------------

fn seg(name: &str) -> [u8; 4] {
    let mut out = [b'_'; 4];
    for (i, b) in name.bytes().take(4).enumerate() {
        out[i] = b;
    }
    out
}

fn pkg_len(len: usize) -> Vec<u8> {
    // The length field counts itself, so find the width that fits.
    for width in 1..=3usize {
        let total = len + width;
        match width {
            1 if total < 0x40 => return vec![total as u8],
            2 if total < 0x1000 => {
                return vec![0x40 | (total & 0x0f) as u8, (total >> 4) as u8];
            }
            3 if total < 0x10_0000 => {
                return vec![
                    0x80 | (total & 0x0f) as u8,
                    (total >> 4) as u8,
                    (total >> 12) as u8,
                ];
            }
            _ => {}
        }
    }
    unreachable!("AML package too large")
}

fn package(op: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = op.to_vec();
    out.extend(pkg_len(body.len()));
    out.extend_from_slice(body);
    out
}

fn dword(v: u32) -> Vec<u8> {
    let mut o = vec![0x0c];
    o.extend(v.to_le_bytes());
    o
}

fn name_object(name: &str, value: Vec<u8>) -> Vec<u8> {
    let mut o = vec![0x08];
    o.extend(seg(name));
    o.extend(value);
    o
}

fn method(name: &str, args: u8, body: &[u8]) -> Vec<u8> {
    let mut b = seg(name).to_vec();
    b.push(args);
    b.extend_from_slice(body);
    package(&[0x14], &b)
}

/// `Store(<field name>, Local<n>)`.
fn store_local(field: &str, local: u8) -> Vec<u8> {
    let mut o = vec![0x70];
    o.extend(seg(field));
    o.push(0x60 + local);
    o
}

/// `If(And(Local<n>, mask)) { <body> }`.
fn if_bit(local: u8, mask: u32, body: &[u8]) -> Vec<u8> {
    let mut cond = vec![0x7b, 0x60 + local];
    cond.extend(dword(mask));
    cond.push(0x00); // no target
    cond.extend_from_slice(body);
    package(&[0xa0], &cond)
}

fn slot_name(slot: u32) -> String {
    format!("S{slot:02X}")
}

/// AML for the contents of `\_SB.PCI0` (controller registers, one device per
/// slot, the event dispatcher `PCNT`, and `_PRT`) followed by the `\_GPE`
/// scope with the `_E01` handler. The caller embeds the first part in the
/// `PCI0` device body and appends the second at the top level.
pub struct HotplugAml {
    pub in_pci0: Vec<u8>,
    pub top_level: Vec<u8>,
}

pub fn hotplug_aml() -> HotplugAml {
    let mut b = Vec::new();

    // OperationRegion(PCST, SystemIO, 0x1020, 0x10)
    let mut region = vec![0x5b, 0x80];
    region.extend(seg("PCST"));
    region.push(0x01);
    region.extend([0x0b, (HOTPLUG_PORT & 0xff) as u8, (HOTPLUG_PORT >> 8) as u8]);
    region.extend([0x0a, HOTPLUG_LEN as u8]);
    b.extend(region);

    // Field(PCST, DWordAcc, NoLock, Preserve) { PCIU,32, PCID,32, B0EJ,32, PCIP,32 }
    let mut fields = seg("PCST").to_vec();
    fields.push(0x03);
    for f in ["PCIU", "PCID", "B0EJ", "PCIP"] {
        fields.extend(seg(f));
        fields.push(0x20);
    }
    b.extend(package(&[0x5b, 0x81], &fields));

    // One device per slot: address, slot number, presence, eject.
    for slot in 1..SLOTS {
        let mut d = Vec::new();
        d.extend(name_object("_ADR", dword(slot << 16)));
        d.extend(name_object("_SUN", vec![0x0a, slot as u8]));
        // _STA: 0x0f when PCIP has the slot's bit, else 0.
        let mut sta = Vec::new();
        sta.extend(store_local("PCIP", 0));
        sta.extend(if_bit(0, 1 << slot, &[0xa4, 0x0a, 0x0f]));
        sta.extend([0xa4, 0x00]);
        d.extend(method("_STA", 0, &sta));
        // _EJ0(Arg0): Store(1 << slot, B0EJ)
        let mut ej = vec![0x70];
        ej.extend(dword(1 << slot));
        ej.extend(seg("B0EJ"));
        d.extend(method("_EJ0", 1, &ej));
        let mut dev = seg(&slot_name(slot)).to_vec();
        dev.extend(d);
        b.extend(package(&[0x5b, 0x82], &dev));
    }

    // PCNT: read both registers once, then notify each slot that changed.
    let mut pcnt = Vec::new();
    pcnt.extend(store_local("PCIU", 0));
    pcnt.extend(store_local("PCID", 1));
    for slot in 1..SLOTS {
        let notify = |value: u8| {
            let mut n = vec![0x86];
            n.extend(seg(&slot_name(slot)));
            n.extend([0x0a, value]);
            n
        };
        pcnt.extend(if_bit(0, 1 << slot, &notify(1))); // device check
        pcnt.extend(if_bit(1, 1 << slot, &notify(3))); // eject request
    }
    b.extend(method("PCNT", 0, &pcnt));

    // _PRT: INTA of every slot goes to its GSI.
    let mut rows = Vec::new();
    for slot in 1..SLOTS {
        let mut row = dword((slot << 16) | 0xffff);
        row.push(0x00); // pin A
        row.push(0x00); // source: the GSI table
        row.extend(dword(slot_gsi(slot)));
        rows.extend(package(&[0x12], &[&[4u8][..], &row[..]].concat()));
    }
    let mut prt = vec![(SLOTS - 1) as u8];
    prt.extend(rows);
    b.extend(name_object("_PRT", package(&[0x12], &prt)));

    // Scope(\_GPE) { Method(_E01) { \_SB.PCI0.PCNT() } }
    let mut call = vec![0x5c, 0x2f, 0x03];
    call.extend(seg("_SB_"));
    call.extend(seg("PCI0"));
    call.extend(seg("PCNT"));
    let e01 = method(&format!("_E{GPE_PCI_HOTPLUG:02X}"), 0, &call);
    let mut scope = vec![0x5c];
    scope.extend(seg("_GPE"));
    scope.extend(e01);
    HotplugAml {
        in_pci0: b,
        top_level: package(&[0x10], &scope),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    fn rig() -> (
        Arc<AcpiHotplug>,
        Arc<AtomicBool>,
        Arc<AtomicU32>,
        Arc<AtomicU32>,
    ) {
        let line = Arc::new(AtomicBool::new(false));
        let edges = Arc::new(AtomicU32::new(0));
        let ejected = Arc::new(AtomicU32::new(0));
        let (l, e, j) = (line.clone(), edges.clone(), ejected.clone());
        let dev = AcpiHotplug::new(
            Box::new(move |lv| {
                l.store(lv, Ordering::SeqCst);
                e.fetch_add(1, Ordering::SeqCst);
            }),
            Box::new(move |slot| {
                j.fetch_or(1 << slot, Ordering::SeqCst);
            }),
        );
        (dev, line, edges, ejected)
    }

    fn inb(d: &AcpiHotplug, port: u16, n: usize) -> u32 {
        let mut b = [0u8; 4];
        d.io_in(port, &mut b[..n]).unwrap();
        u32::from_le_bytes(b)
    }

    #[test]
    fn sci_en_is_set_and_slot_gsis_stay_above_the_isa_range() {
        let (d, ..) = rig();
        assert_eq!(inb(&d, PM1_CNT_PORT, 2) & 1, 1);
        // The guest cannot clear SCI_EN.
        d.io_out(PM1_CNT_PORT, &[0, 0]).unwrap();
        assert_eq!(inb(&d, PM1_CNT_PORT, 2) & 1, 1);
        for s in 1..SLOTS {
            assert!((16..24).contains(&slot_gsi(s)), "slot {s}");
        }
    }

    #[test]
    fn an_insertion_raises_the_sci_only_when_the_guest_enabled_the_event() {
        let (d, line, edges, _) = rig();
        d.device_added(5);
        assert!(!line.load(Ordering::SeqCst), "GPE not enabled yet");
        assert_eq!(
            inb(&d, GPE0_PORT, 1),
            1 << GPE_PCI_HOTPLUG,
            "status is latched"
        );
        d.io_out(GPE0_PORT + 4, &[1 << GPE_PCI_HOTPLUG]).unwrap();
        assert!(
            line.load(Ordering::SeqCst),
            "enabling a pending event asserts"
        );
        // _E01 reads PCIU: the slot is reported and the read clears it.
        assert_eq!(inb(&d, HOTPLUG_PORT, 4), 1 << 5);
        assert_eq!(inb(&d, HOTPLUG_PORT, 4), 0);
        assert!(
            line.load(Ordering::SeqCst),
            "still asserted until the status is cleared"
        );
        d.io_out(GPE0_PORT, &[1 << GPE_PCI_HOTPLUG]).unwrap();
        assert!(!line.load(Ordering::SeqCst));
        assert_eq!(edges.load(Ordering::SeqCst), 2, "one assert, one deassert");
        assert!(d.is_present(5));
        assert_eq!(inb(&d, HOTPLUG_PORT + 0xc, 4), 1 << 5, "PCIP");
    }

    #[test]
    fn a_removal_waits_for_the_guest_to_eject_then_drops_the_device() {
        let (d, line, _, ejected) = rig();
        d.mark_present(3);
        d.io_out(GPE0_PORT + 4, &[1 << GPE_PCI_HOTPLUG]).unwrap();
        d.eject_requested(3);
        assert!(line.load(Ordering::SeqCst));
        assert_eq!(inb(&d, HOTPLUG_PORT + 4, 4), 1 << 3, "PCID");
        assert_eq!(inb(&d, HOTPLUG_PORT + 4, 4), 0);
        d.io_out(GPE0_PORT, &[1 << GPE_PCI_HOTPLUG]).unwrap();
        assert!(d.is_present(3), "present until the guest ejects it");
        assert_eq!(ejected.load(Ordering::SeqCst), 0);
        // _EJ0 writes the slot's bit to B0EJ.
        d.io_out(HOTPLUG_PORT + 8, &(1u32 << 3).to_le_bytes())
            .unwrap();
        assert_eq!(ejected.load(Ordering::SeqCst), 1 << 3);
        assert!(!d.is_present(3));
        // Ejecting an empty slot does nothing.
        d.io_out(HOTPLUG_PORT + 8, &(1u32 << 9).to_le_bytes())
            .unwrap();
        assert_eq!(ejected.load(Ordering::SeqCst), 1 << 3);
    }

    #[test]
    fn s5_with_sleep_enable_asks_for_power_off() {
        let (d, ..) = rig();
        assert!(!d.power_off_requested());
        // SLP_TYP = 5 (bits 12:10), SLP_EN = bit 13.
        d.io_out(PM1_CNT_PORT, &((5u16 << 10) | (1 << 13) | 1).to_le_bytes())
            .unwrap();
        assert!(d.power_off_requested());
    }

    #[test]
    fn pm1_status_is_write_one_to_clear_and_drives_the_sci() {
        let (d, line, ..) = rig();
        d.st.lock().unwrap().pm1_sts = 0x0100;
        d.io_out(PM1_EVT_PORT + 2, &[0x00, 0x01]).unwrap();
        assert!(line.load(Ordering::SeqCst));
        d.io_out(PM1_EVT_PORT, &[0x00, 0x01]).unwrap();
        assert!(!line.load(Ordering::SeqCst));
    }

    /// Decode a PkgLength the way the AML spec does.
    fn decode_pkg_len(b: &[u8]) -> (usize, usize) {
        let extra = (b[0] >> 6) as usize;
        if extra == 0 {
            return ((b[0] & 0x3f) as usize, 1);
        }
        let mut v = (b[0] & 0x0f) as usize;
        for i in 0..extra {
            v |= (b[1 + i] as usize) << (4 + 8 * i);
        }
        (v, 1 + extra)
    }

    #[test]
    fn package_lengths_round_trip_and_count_themselves() {
        for body in [0usize, 1, 61, 62, 63, 500, 4090, 4094, 4095, 70_000] {
            let p = package(&[0x10], &vec![0u8; body]);
            let (len, w) = decode_pkg_len(&p[1..]);
            assert_eq!(len, body + w, "body {body}");
            assert_eq!(p.len(), 1 + len, "body {body}");
        }
    }

    #[test]
    fn aml_packages_are_self_consistent_and_name_every_slot() {
        let a = hotplug_aml();
        assert!(a.in_pci0.len() > 500 && !a.top_level.is_empty());
        for slot in 1..SLOTS {
            let name = seg(&slot_name(slot));
            assert!(a.in_pci0.windows(4).any(|w| w == name), "slot {slot}");
        }
        for needle in [
            "PCST", "PCIU", "PCID", "B0EJ", "PCIP", "PCNT", "_PRT", "_EJ0", "_STA", "_SUN",
        ] {
            assert!(a.in_pci0.windows(4).any(|w| w == seg(needle)), "{needle}");
        }
        assert!(a.top_level.windows(4).any(|w| w == seg("_E01")));
        assert!(a.top_level.windows(4).any(|w| w == seg("_GPE")));
    }

    /// `FLUX_AML_OUT=/path cargo test -p fluxvm-hypervisor dump_hotplug_aml -- --ignored`
    /// then `iasl -d` the file to disassemble it.
    #[test]
    #[ignore]
    fn dump_hotplug_aml() {
        let all = crate::acpi::dsdt_table(true);
        std::fs::write(std::env::var("FLUX_AML_OUT").expect("FLUX_AML_OUT"), all).unwrap();
    }

    #[test]
    fn exported_controller_state_comes_back_without_raising_the_sci() {
        let raised = Arc::new(Mutex::new(Vec::new()));
        let r = raised.clone();
        let a = AcpiHotplug::new(
            Box::new(move |l| r.lock().unwrap().push(l)),
            Box::new(|_| {}),
        );
        a.device_added(3);
        a.eject_requested(3);
        let state = a.export();
        assert_eq!(state.present & (1 << 3), 1 << 3);
        let calls = Arc::new(Mutex::new(Vec::new()));
        let c = calls.clone();
        let b = AcpiHotplug::new(
            Box::new(move |l| c.lock().unwrap().push(l)),
            Box::new(|_| {}),
        );
        b.import(&state);
        assert_eq!(b.export(), state);
        assert!(b.is_present(3));
        assert!(
            calls.lock().unwrap().is_empty(),
            "import must not touch the SCI line"
        );
    }
}
