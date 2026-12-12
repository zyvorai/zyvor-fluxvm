// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! A PCI bus with up to 31 hot-addable devices.
//!
//! Stage 2 of `docs/design-kvm-pci-hotplug.md`. The bus owns configuration
//! space (reached through ECAM), BAR sizing and decoding, and the table of
//! devices. A device is a [`PciConfig`] plus handlers for accesses to its BARs;
//! the virtio-pci block device and the ACPI hotplug controller build on this.
//!
//! Memory BARs are 32-bit and live in one aperture, [`PCI_MEM_START`], so the
//! bus needs exactly two entries on the (static) MMIO bus: [`PciEcam`] and
//! [`PciMemWindow`]. Adding or removing a device only changes the table behind
//! them.

use crate::bus::MmioDevice;
use crate::error::Result;
use crate::memory::PCI_MMCONFIG_START;
use std::sync::{Arc, Mutex, RwLock};

/// Guest-physical window the BARs of every device are placed in.
pub const PCI_MEM_START: u64 = 0xD000_0000;
pub const PCI_MEM_SIZE: u64 = 0x1000_0000;
/// Device numbers 1..=31 hold devices; 0 is the host bridge.
pub const SLOTS: usize = 32;

const REG_COMMAND: usize = 0x04;
const REG_STATUS: usize = 0x06;
const REG_BAR0: usize = 0x10;
const REG_CAP_PTR: usize = 0x34;
const NUM_BARS: usize = 6;
const CONFIG_LEN: usize = 4096;
/// Capabilities are laid out from here (the standard header ends at 0x40).
const CAP_START: usize = 0x40;
const STATUS_CAP_LIST: u16 = 0x0010;
const CMD_MEM_ENABLE: u16 = 0x0002;
/// I/O, memory and bus-master enable, and interrupt disable.
const CMD_WRITABLE: u16 = 0x0407;

struct Space {
    b: Box<[u8; CONFIG_LEN]>,
    /// A set bit is guest-writable.
    wmask: Box<[u8; CONFIG_LEN]>,
    bar_size: [u32; NUM_BARS],
    next_cap: usize,
    last_cap: Option<usize>,
}

/// One function's configuration space.
pub struct PciConfig {
    space: Mutex<Space>,
}

impl PciConfig {
    /// `class` is class code << 16 | subclass << 8 | programming interface.
    pub fn new(vendor: u16, device: u16, class: u32, revision: u8, subsystem: (u16, u16)) -> Self {
        let mut b = Box::new([0u8; CONFIG_LEN]);
        let mut wmask = Box::new([0u8; CONFIG_LEN]);
        b[0..2].copy_from_slice(&vendor.to_le_bytes());
        b[2..4].copy_from_slice(&device.to_le_bytes());
        b[8] = revision;
        b[9] = class as u8;
        b[10] = (class >> 8) as u8;
        b[11] = (class >> 16) as u8;
        b[0x2c..0x2e].copy_from_slice(&subsystem.0.to_le_bytes());
        b[0x2e..0x30].copy_from_slice(&subsystem.1.to_le_bytes());
        wmask[REG_COMMAND..REG_COMMAND + 2].copy_from_slice(&CMD_WRITABLE.to_le_bytes());
        // Interrupt line is a scratch byte for the guest.
        wmask[0x3c] = 0xff;
        Self {
            space: Mutex::new(Space {
                b,
                wmask,
                bar_size: [0; NUM_BARS],
                next_cap: CAP_START,
                last_cap: None,
            }),
        }
    }

    /// Declare memory BAR `idx` of `size` bytes (a power of two, at least 16).
    pub fn set_bar(&self, idx: usize, size: u32) {
        assert!(idx < NUM_BARS && size.is_power_of_two() && size >= 16);
        self.space.lock().unwrap().bar_size[idx] = size;
    }

    /// Append a capability. `body` is the whole structure including the id
    /// byte at 0; the next-pointer byte (at 1) is filled in. `writable` lists
    /// `(offset in body, length)` ranges the guest may write. Returns the
    /// capability's offset in configuration space.
    pub fn add_capability(&self, body: &[u8], writable: &[(usize, usize)]) -> usize {
        let mut s = self.space.lock().unwrap();
        let off = s.next_cap;
        assert!(
            off + body.len() <= 0x100,
            "capabilities overflow config space"
        );
        s.b[off..off + body.len()].copy_from_slice(body);
        s.b[off + 1] = 0;
        for &(o, l) in writable {
            for i in 0..l {
                s.wmask[off + o + i] = 0xff;
            }
        }
        match s.last_cap {
            Some(prev) => s.b[prev + 1] = off as u8,
            None => {
                s.b[REG_CAP_PTR] = off as u8;
                let st =
                    u16::from_le_bytes([s.b[REG_STATUS], s.b[REG_STATUS + 1]]) | STATUS_CAP_LIST;
                s.b[REG_STATUS..REG_STATUS + 2].copy_from_slice(&st.to_le_bytes());
            }
        }
        s.last_cap = Some(off);
        s.next_cap = (off + body.len() + 3) & !3;
        off
    }

    pub fn read(&self, reg: usize, data: &mut [u8]) {
        let s = self.space.lock().unwrap();
        for (i, d) in data.iter_mut().enumerate() {
            *d = s.b.get(reg + i).copied().unwrap_or(0xff);
        }
    }

    /// Apply a guest write; returns `true` when a BAR or the command register
    /// changed, i.e. when decoding may have moved.
    pub fn write(&self, reg: usize, data: &[u8]) -> bool {
        let mut s = self.space.lock().unwrap();
        let mut decode_changed = false;
        let mut i = 0;
        while i < data.len() {
            let at = reg + i;
            if at >= CONFIG_LEN {
                break;
            }
            if (REG_BAR0..REG_BAR0 + 4 * NUM_BARS).contains(&at) {
                // Merge the written bytes into the BAR dword, then mask.
                let bar = (at - REG_BAR0) / 4;
                let base = REG_BAR0 + bar * 4;
                let mut dword = [s.b[base], s.b[base + 1], s.b[base + 2], s.b[base + 3]];
                let mut j = i;
                while j < data.len() && reg + j < base + 4 {
                    dword[reg + j - base] = data[j];
                    j += 1;
                }
                let size = s.bar_size[bar];
                let v = if size == 0 {
                    0
                } else {
                    u32::from_le_bytes(dword) & !(size - 1)
                };
                s.b[base..base + 4].copy_from_slice(&v.to_le_bytes());
                decode_changed = true;
                i = j;
                continue;
            }
            let m = s.wmask[at];
            s.b[at] = (s.b[at] & !m) | (data[i] & m);
            if (REG_COMMAND..REG_COMMAND + 2).contains(&at) {
                decode_changed = true;
            }
            i += 1;
        }
        decode_changed
    }

    /// The 256 bytes of standard configuration space, for a snapshot.
    pub fn dump(&self) -> Vec<u8> {
        self.space.lock().unwrap().b[..0x100].to_vec()
    }

    /// Put back what [`Self::dump`] returned: every byte, writable or not, BARs included.
    pub fn load(&self, bytes: &[u8]) {
        let mut s = self.space.lock().unwrap();
        let n = bytes.len().min(0x100);
        s.b[..n].copy_from_slice(&bytes[..n]);
    }

    /// Set a byte the guest cannot write (interrupt pin and the like).
    pub fn set_read_only_byte(&self, reg: usize, v: u8) {
        self.space.lock().unwrap().b[reg] = v;
    }

    pub fn command(&self) -> u16 {
        let s = self.space.lock().unwrap();
        u16::from_le_bytes([s.b[REG_COMMAND], s.b[REG_COMMAND + 1]])
    }

    /// Where BAR `idx` is decoded now: `(address, size)`, or `None` when it is
    /// not declared, unassigned, or memory decoding is off.
    pub fn bar_range(&self, idx: usize) -> Option<(u64, u64)> {
        let s = self.space.lock().unwrap();
        let size = s.bar_size[idx];
        let cmd = u16::from_le_bytes([s.b[REG_COMMAND], s.b[REG_COMMAND + 1]]);
        if size == 0 || cmd & CMD_MEM_ENABLE == 0 {
            return None;
        }
        let o = REG_BAR0 + idx * 4;
        let addr = u32::from_le_bytes([s.b[o], s.b[o + 1], s.b[o + 2], s.b[o + 3]]) as u64;
        (addr != 0).then_some((addr, size as u64))
    }
}

/// A device on the bus: configuration space plus its BAR handlers.
/// An Intel 440FX-style host bridge: configuration space and nothing else.
struct HostBridge {
    cfg: PciConfig,
}

impl HostBridge {
    fn new() -> Self {
        // 0x8086:0x1237, class 06:00:00 (host bridge).
        Self {
            cfg: PciConfig::new(0x8086, 0x1237, 0x06_0000, 2, (0x1af4, 0x1100)),
        }
    }
}

impl PciDevice for HostBridge {
    fn config(&self) -> &PciConfig {
        &self.cfg
    }
    fn bar_read(&self, _bar: usize, _offset: u64, data: &mut [u8]) {
        data.fill(0xff);
    }
    fn bar_write(&self, _bar: usize, _offset: u64, _data: &[u8]) {}
}

pub trait PciDevice: Send + Sync {
    fn config(&self) -> &PciConfig;
    fn bar_read(&self, bar: usize, offset: u64, data: &mut [u8]);
    fn bar_write(&self, bar: usize, offset: u64, data: &[u8]);
    /// Called after the guest wrote `len` bytes of configuration space at `reg` (MSI-X enable and mask bits live there).
    fn config_written(&self, _reg: usize, _len: usize) {}
}

#[derive(Default)]
pub struct PciBus {
    slots: RwLock<Vec<Option<Arc<dyn PciDevice>>>>,
}

impl PciBus {
    pub fn new() -> Self {
        Self {
            slots: RwLock::new((0..SLOTS).map(|_| None).collect()),
        }
    }

    /// Put `dev` in `slot` (1..=31).
    pub fn add(&self, slot: usize, dev: Arc<dyn PciDevice>) -> std::result::Result<(), String> {
        if !(1..SLOTS).contains(&slot) {
            return Err(format!("PCI slot {slot} is out of range 1..={}", SLOTS - 1));
        }
        let mut s = self.slots.write().unwrap();
        if s[slot].is_some() {
            return Err(format!("PCI slot {slot} is already in use"));
        }
        s[slot] = Some(dev);
        Ok(())
    }

    /// Put the host bridge at 00:00.0. Linux's configuration-access probe only
    /// accepts a bus that has one (or a VGA or Intel/Compaq device), so without
    /// it the guest reports "No config space access function found". Slot 0 is
    /// not counted by [`Self::first_free_slot`] or [`Self::occupied`].
    pub fn install_host_bridge(&self) {
        self.slots.write().unwrap()[0] = Some(Arc::new(HostBridge::new()));
    }

    pub fn remove(&self, slot: usize) -> Option<Arc<dyn PciDevice>> {
        self.slots.write().unwrap().get_mut(slot)?.take()
    }

    pub fn get(&self, slot: usize) -> Option<Arc<dyn PciDevice>> {
        self.slots.read().unwrap().get(slot)?.clone()
    }

    pub fn first_free_slot(&self) -> Option<usize> {
        let s = self.slots.read().unwrap();
        (1..SLOTS).find(|&i| s[i].is_none())
    }

    pub fn occupied(&self) -> Vec<usize> {
        let s = self.slots.read().unwrap();
        (1..SLOTS).filter(|&i| s[i].is_some()).collect()
    }

    fn device_at(&self, bus: u8, dev: u8, func: u8) -> Option<Arc<dyn PciDevice>> {
        if bus != 0 || func != 0 {
            return None;
        }
        self.get(dev as usize)
    }

    pub fn config_read(&self, bus: u8, dev: u8, func: u8, reg: usize, data: &mut [u8]) {
        match self.device_at(bus, dev, func) {
            Some(d) => d.config().read(reg, data),
            None => data.fill(0xff),
        }
    }

    pub fn config_write(&self, bus: u8, dev: u8, func: u8, reg: usize, data: &[u8]) {
        if let Some(d) = self.device_at(bus, dev, func) {
            d.config().write(reg, data);
            d.config_written(reg, data.len());
        }
    }

    /// The device and BAR decoding `addr`, with the offset inside the BAR.
    pub fn find_bar(&self, addr: u64) -> Option<(Arc<dyn PciDevice>, usize, u64)> {
        let s = self.slots.read().unwrap();
        for dev in s.iter().flatten() {
            for bar in 0..NUM_BARS {
                if let Some((base, size)) = dev.config().bar_range(bar) {
                    if addr >= base && addr < base + size {
                        return Some((dev.clone(), bar, addr - base));
                    }
                }
            }
        }
        None
    }

    /// Hand out BAR addresses from the aperture, naturally aligned, for the
    /// devices' BARs (what firmware would do). Returns the address of each
    /// declared BAR of `dev` in order.
    pub fn allocate_bars(&self, dev: &dyn PciDevice) -> Vec<(usize, u64)> {
        let mut used: Vec<(u64, u64)> = Vec::new();
        for d in self.slots.read().unwrap().iter().flatten() {
            for bar in 0..NUM_BARS {
                if let Some(r) = d.config().bar_range(bar) {
                    used.push(r);
                }
            }
        }
        used.sort();
        let mut out = Vec::new();
        for bar in 0..NUM_BARS {
            let size = dev.config().space.lock().unwrap().bar_size[bar] as u64;
            if size == 0 {
                continue;
            }
            let mut at = PCI_MEM_START;
            loop {
                at = (at + size - 1) & !(size - 1);
                match used.iter().find(|(b, s)| at < b + s && *b < at + size) {
                    Some((b, s)) => at = b + s,
                    None => break,
                }
            }
            used.push((at, size));
            used.sort();
            out.push((bar, at));
        }
        out
    }
}

/// ECAM: configuration space of every device, over one MMIO range.
pub struct PciEcam {
    bus: Arc<PciBus>,
}

impl PciEcam {
    pub fn new(bus: Arc<PciBus>) -> Self {
        Self { bus }
    }
}

/// The ECAM window the VMM serves: bus 0 only (the MCFG table says buses 00-00).
/// The 256 MiB the e820 map reserves would overlap the virtio-mmio devices at
/// 0xfeb00000, which would then read as all-ones.
const ECAM_LEN: u64 = 1 << 20;

fn ecam_decode(addr: u64) -> Option<(u8, u8, u8, usize)> {
    let rel = addr.checked_sub(PCI_MMCONFIG_START)?;
    (rel < ECAM_LEN).then_some((
        (rel >> 20) as u8,
        ((rel >> 15) & 0x1f) as u8,
        ((rel >> 12) & 7) as u8,
        (rel & 0xfff) as usize,
    ))
}

impl MmioDevice for PciEcam {
    fn name(&self) -> &'static str {
        "pci-ecam"
    }
    fn mmio_range(&self) -> std::ops::RangeInclusive<u64> {
        PCI_MMCONFIG_START..=PCI_MMCONFIG_START + ECAM_LEN - 1
    }
    fn mmio_write(&self, addr: u64, data: &[u8]) -> Result<()> {
        if let Some((b, d, f, reg)) = ecam_decode(addr) {
            self.bus.config_write(b, d, f, reg, data);
        }
        Ok(())
    }
    fn mmio_read(&self, addr: u64, data: &mut [u8]) -> Result<()> {
        match ecam_decode(addr) {
            Some((b, d, f, reg)) => self.bus.config_read(b, d, f, reg, data),
            None => data.fill(0xff),
        }
        Ok(())
    }
}

/// PCI configuration mechanism #1 (ports 0xCF8/0xCFC). Linux falls back to it
/// when it will not trust the ECAM window, and it reaches the 256 bytes of
/// configuration space every device here uses.
pub struct PciConfigPorts {
    bus: Arc<PciBus>,
    addr: std::sync::Mutex<u32>,
}

impl PciConfigPorts {
    pub fn new(bus: Arc<PciBus>) -> Self {
        Self {
            bus,
            addr: std::sync::Mutex::new(0),
        }
    }

    /// (bus, device, function, register) the address register selects, if enabled.
    fn target(addr: u32, port_off: u16) -> Option<(u8, u8, u8, usize)> {
        if addr & 0x8000_0000 == 0 {
            return None;
        }
        Some((
            (addr >> 16) as u8,
            ((addr >> 11) & 0x1f) as u8,
            ((addr >> 8) & 0x7) as u8,
            ((addr & 0xfc) as usize) + port_off as usize,
        ))
    }
}

impl crate::bus::PioDevice for PciConfigPorts {
    fn name(&self) -> &'static str {
        "pci-config-ports"
    }

    fn port_range(&self) -> std::ops::RangeInclusive<u16> {
        0xcf8..=0xcff
    }

    fn io_out(&self, port: u16, data: &[u8]) -> crate::error::Result<()> {
        if port >= 0xcfc {
            let addr = *self.addr.lock().unwrap();
            if let Some((b, d, f, reg)) = Self::target(addr, port - 0xcfc) {
                self.bus.config_write(b, d, f, reg, data);
            }
        } else if port == 0xcf8 && data.len() == 4 {
            *self.addr.lock().unwrap() = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        }
        Ok(())
    }

    fn io_in(&self, port: u16, data: &mut [u8]) -> crate::error::Result<()> {
        if port >= 0xcfc {
            let addr = *self.addr.lock().unwrap();
            match Self::target(addr, port - 0xcfc) {
                Some((b, d, f, reg)) => self.bus.config_read(b, d, f, reg, data),
                None => data.fill(0xff),
            }
        } else if port == 0xcf8 {
            let a = self.addr.lock().unwrap().to_le_bytes();
            for (i, byte) in data.iter_mut().enumerate() {
                *byte = a.get(i).copied().unwrap_or(0);
            }
        } else {
            data.fill(0);
        }
        Ok(())
    }
}

/// The BAR aperture: forwards an access to whichever device decodes it.
pub struct PciMemWindow {
    bus: Arc<PciBus>,
}

impl PciMemWindow {
    pub fn new(bus: Arc<PciBus>) -> Self {
        Self { bus }
    }
}

impl MmioDevice for PciMemWindow {
    fn name(&self) -> &'static str {
        "pci-mem"
    }
    fn mmio_range(&self) -> std::ops::RangeInclusive<u64> {
        PCI_MEM_START..=PCI_MEM_START + PCI_MEM_SIZE - 1
    }
    fn mmio_write(&self, addr: u64, data: &[u8]) -> Result<()> {
        if let Some((dev, bar, off)) = self.bus.find_bar(addr) {
            dev.bar_write(bar, off, data);
        }
        Ok(())
    }
    fn mmio_read(&self, addr: u64, data: &mut [u8]) -> Result<()> {
        match self.bus.find_bar(addr) {
            Some((dev, bar, off)) => dev.bar_read(bar, off, data),
            // Nothing decodes it: reads float high, as on real hardware.
            None => data.fill(0xff),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Probe {
        cfg: PciConfig,
        mem: Mutex<[u8; 64]>,
    }

    impl Probe {
        fn new(id: u16) -> Arc<Self> {
            let cfg = PciConfig::new(0x1af4, id, 0x01_0000, 1, (0x1af4, 0x0002));
            cfg.set_bar(0, 0x1000);
            cfg.set_bar(2, 0x10);
            Arc::new(Self {
                cfg,
                mem: Mutex::new([0; 64]),
            })
        }
    }

    impl PciDevice for Probe {
        fn config(&self) -> &PciConfig {
            &self.cfg
        }
        fn bar_read(&self, bar: usize, off: u64, data: &mut [u8]) {
            let m = self.mem.lock().unwrap();
            for (i, d) in data.iter_mut().enumerate() {
                *d = if bar == 0 {
                    m[(off as usize + i) % 64]
                } else {
                    0xee
                };
            }
        }
        fn bar_write(&self, bar: usize, off: u64, data: &[u8]) {
            if bar == 0 {
                let mut m = self.mem.lock().unwrap();
                for (i, b) in data.iter().enumerate() {
                    m[(off as usize + i) % 64] = *b;
                }
            }
        }
    }

    fn cfg_read32(c: &PciConfig, reg: usize) -> u32 {
        let mut b = [0u8; 4];
        c.read(reg, &mut b);
        u32::from_le_bytes(b)
    }

    #[test]
    fn identity_is_read_only_and_command_masks_reserved_bits() {
        let p = Probe::new(0x1042);
        assert_eq!(cfg_read32(&p.cfg, 0), 0x1042_1af4);
        p.cfg.write(0, &[0, 0, 0, 0]);
        assert_eq!(cfg_read32(&p.cfg, 0), 0x1042_1af4);
        p.cfg.write(REG_COMMAND, &0xffffu16.to_le_bytes());
        assert_eq!(p.cfg.command(), CMD_WRITABLE);
    }

    #[test]
    fn bar_probe_returns_the_size_mask_and_unused_bars_stay_zero() {
        let p = Probe::new(0x1042);
        for (bar, mask) in [(0usize, !0xfffu32), (2, !0xfu32), (1, 0)] {
            p.cfg
                .write(REG_BAR0 + bar * 4, &0xffff_ffffu32.to_le_bytes());
            assert_eq!(cfg_read32(&p.cfg, REG_BAR0 + bar * 4), mask, "bar {bar}");
        }
        // A byte-wise write works too (a guest may probe that way).
        p.cfg.write(REG_BAR0 + 1, &[0xff]);
        assert_eq!(cfg_read32(&p.cfg, REG_BAR0) & 0xfff, 0);
    }

    #[test]
    fn capabilities_chain_from_the_pointer_and_report_in_status() {
        let p = Probe::new(0x1042);
        let a = p.cfg.add_capability(
            &[0x09, 0, 16, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0x56, 0, 0, 0],
            &[],
        );
        let b = p
            .cfg
            .add_capability(&[0x11, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0], &[(2, 2)]);
        assert_eq!((a, b), (0x40, 0x50));
        let mut ptr = [0u8];
        p.cfg.read(REG_CAP_PTR, &mut ptr);
        assert_eq!(ptr[0] as usize, a);
        let mut next = [0u8];
        p.cfg.read(a + 1, &mut next);
        assert_eq!(next[0] as usize, b);
        p.cfg.read(b + 1, &mut next);
        assert_eq!(next[0], 0, "chain ends");
        let mut st = [0u8; 2];
        p.cfg.read(REG_STATUS, &mut st);
        assert!(u16::from_le_bytes(st) & STATUS_CAP_LIST != 0);
        // Only the declared range of the second capability is writable.
        p.cfg.write(b + 2, &[0xff, 0xff]);
        p.cfg.write(b, &[0xaa]);
        let mut got = [0u8; 3];
        p.cfg.read(b, &mut got);
        assert_eq!(got, [0x11, 0, 0xff]);
    }

    #[test]
    fn a_bar_decodes_only_when_assigned_and_memory_is_enabled() {
        let p = Probe::new(0x1042);
        assert!(p.cfg.bar_range(0).is_none());
        p.cfg.write(REG_BAR0, &(PCI_MEM_START as u32).to_le_bytes());
        assert!(p.cfg.bar_range(0).is_none(), "memory decoding is off");
        p.cfg.write(REG_COMMAND, &CMD_MEM_ENABLE.to_le_bytes());
        assert_eq!(p.cfg.bar_range(0), Some((PCI_MEM_START, 0x1000)));
        assert!(p.cfg.bar_range(1).is_none(), "undeclared BAR");
    }

    #[test]
    fn ecam_and_aperture_route_to_the_device_in_a_slot() {
        let bus = Arc::new(PciBus::new());
        let ecam = PciEcam::new(bus.clone());
        let win = PciMemWindow::new(bus.clone());
        let p = Probe::new(0x1042);
        bus.add(3, p.clone()).unwrap();
        let cfg = PCI_MMCONFIG_START + (3 << 15);
        let mut id = [0u8; 4];
        ecam.mmio_read(cfg, &mut id).unwrap();
        assert_eq!(u32::from_le_bytes(id), 0x1042_1af4);
        // An empty slot reads as all ones.
        ecam.mmio_read(PCI_MMCONFIG_START + (4 << 15), &mut id)
            .unwrap();
        assert_eq!(id, [0xff; 4]);
        // Program BAR0 and enable memory through ECAM, then use it.
        ecam.mmio_write(cfg + 0x10, &(PCI_MEM_START as u32).to_le_bytes())
            .unwrap();
        ecam.mmio_write(cfg + 4, &CMD_MEM_ENABLE.to_le_bytes())
            .unwrap();
        win.mmio_write(PCI_MEM_START + 8, &[1, 2, 3]).unwrap();
        let mut back = [0u8; 3];
        win.mmio_read(PCI_MEM_START + 8, &mut back).unwrap();
        assert_eq!(back, [1, 2, 3]);
        // Past the BAR nothing answers.
        let mut hole = [0u8; 2];
        win.mmio_read(PCI_MEM_START + 0x1000, &mut hole).unwrap();
        assert_eq!(hole, [0xff; 2]);
    }

    #[test]
    fn a_removed_device_vanishes_from_config_and_bars_and_its_slot_is_reusable() {
        let bus = Arc::new(PciBus::new());
        let ecam = PciEcam::new(bus.clone());
        let win = PciMemWindow::new(bus.clone());
        let p = Probe::new(0x1042);
        bus.add(5, p.clone()).unwrap();
        assert!(bus.add(5, Probe::new(0x1043)).is_err(), "slot taken");
        assert!(
            bus.add(0, Probe::new(0x1043)).is_err(),
            "slot 0 is the bridge"
        );
        assert!(bus.add(32, Probe::new(0x1043)).is_err());
        p.cfg.write(REG_BAR0, &(PCI_MEM_START as u32).to_le_bytes());
        p.cfg.write(REG_COMMAND, &CMD_MEM_ENABLE.to_le_bytes());
        assert!(bus.remove(5).is_some());
        assert!(bus.remove(5).is_none());
        let mut id = [0u8; 4];
        ecam.mmio_read(PCI_MMCONFIG_START + (5 << 15), &mut id)
            .unwrap();
        assert_eq!(id, [0xff; 4]);
        win.mmio_read(PCI_MEM_START, &mut id).unwrap();
        assert_eq!(id, [0xff; 4]);
        assert_eq!(bus.first_free_slot(), Some(1));
        bus.add(5, Probe::new(0x1043)).unwrap();
        assert_eq!(bus.occupied(), [5]);
    }

    #[test]
    fn bar_allocation_is_aligned_and_avoids_devices_already_placed() {
        let bus = PciBus::new();
        let a = Probe::new(0x1042);
        let first = bus.allocate_bars(a.as_ref());
        assert_eq!(first, [(0, PCI_MEM_START), (2, PCI_MEM_START + 0x1000)]);
        for (bar, at) in &first {
            a.cfg.write(REG_BAR0 + bar * 4, &(*at as u32).to_le_bytes());
        }
        a.cfg.write(REG_COMMAND, &CMD_MEM_ENABLE.to_le_bytes());
        bus.add(1, a).unwrap();
        let b = Probe::new(0x1043);
        let second = bus.allocate_bars(b.as_ref());
        assert!(second[0].1 >= PCI_MEM_START + 0x1010, "{second:x?}");
        assert_eq!(second[0].1 % 0x1000, 0);
        assert_eq!(second[1].1 % 0x10, 0);
    }

    #[test]
    fn legacy_ports_read_a_device_and_float_for_an_empty_slot() {
        use crate::bus::PioDevice;
        let bus = Arc::new(PciBus::new());
        bus.add(3, Probe::new(0x1042)).unwrap();
        let ports = PciConfigPorts::new(bus);
        let sel = |dev: u32| 0x8000_0000u32 | (dev << 11);
        ports.io_out(0xcf8, &sel(3).to_le_bytes()).unwrap();
        let mut id = [0u8; 4];
        ports.io_in(0xcfc, &mut id).unwrap();
        assert_ne!(id, [0xff; 4], "device present");
        ports.io_out(0xcf8, &sel(4).to_le_bytes()).unwrap();
        ports.io_in(0xcfc, &mut id).unwrap();
        assert_eq!(id, [0xff; 4], "nothing in slot 4");
        ports
            .io_out(0xcf8, &(sel(3) & !0x8000_0000).to_le_bytes())
            .unwrap();
        ports.io_in(0xcfc, &mut id).unwrap();
        assert_eq!(id, [0xff; 4], "disabled address reads as float");
    }

    #[test]
    fn the_host_bridge_answers_at_slot_zero_and_takes_no_hotplug_slot() {
        let bus = PciBus::new();
        bus.install_host_bridge();
        let mut id = [0u8; 4];
        bus.config_read(0, 0, 0, 0, &mut id);
        assert_eq!(id, [0x86, 0x80, 0x37, 0x12]);
        let mut class = [0u8; 4];
        bus.config_read(0, 0, 0, 8, &mut class);
        assert_eq!(&class[1..], &[0x00, 0x00, 0x06], "host bridge class");
        assert_eq!(bus.first_free_slot(), Some(1));
        assert!(bus.occupied().is_empty());
    }

    #[test]
    fn the_ecam_window_stays_clear_of_the_virtio_mmio_devices() {
        use crate::bus::MmioDevice;
        let ecam = PciEcam::new(Arc::new(PciBus::new()));
        let r = ecam.mmio_range();
        assert!(
            !r.contains(&crate::memory::MMIO_WINDOW),
            "ECAM covers {r:x?}"
        );
        assert!(!r.contains(&(crate::memory::MMIO_WINDOW + 0x2000)));
    }
}
