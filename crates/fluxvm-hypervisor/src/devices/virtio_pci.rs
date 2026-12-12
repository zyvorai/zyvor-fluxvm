// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! virtio-blk over the modern (1.0) virtio-pci transport.
//!
//! Stage 3 of `docs/design-kvm-pci-hotplug.md`. The queue handling stays the
//! one `VirtioMmio` engine already uses: this type is a second front end that
//! maps the virtio-pci structures (common configuration, ISR, device
//! configuration, notify) onto the same `VirtioState`, so the queue service,
//! the block backend and dirty tracking serve a PCI disk exactly as they serve
//! an mmio one.
//!
//! BAR0 layout (16 KiB): common configuration at 0x0000, ISR at 0x1000,
//! device configuration at 0x2000, notify at 0x3000 with a 4-byte multiplier.
//! Interrupts are legacy INTx on a GSI the ACPI `_PRT` routes; MSI-X is a
//! later step.

use crate::devices::virtio_mmio::{VirtioMmio, VIRTIO_ID_BLOCK};
use crate::pci_bus::{PciConfig, PciDevice};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, RwLock};

pub const VENDOR_VIRTIO: u16 = 0x1af4;
/// Modern block device: 0x1040 + device id 2.
pub const DEVICE_VIRTIO_BLK: u16 = 0x1042;
const CLASS_MASS_STORAGE_OTHER: u32 = 0x01_8000;

pub const BAR_SIZE: u32 = 0x4000;
const COMMON: u64 = 0x0000;
const COMMON_LEN: u64 = 0x38;
const ISR: u64 = 0x1000;
const DEVICE_CFG: u64 = 0x2000;
const DEVICE_CFG_LEN: u64 = 0x40;
const NOTIFY: u64 = 0x3000;
const NOTIFY_MULTIPLIER: u32 = 4;
const NOTIFY_LEN: u64 = 0x20;
const NO_VECTOR: u16 = 0xffff;

// virtio-mmio register offsets the common configuration maps onto.
const M_DEV_FEAT: u64 = 0x010;
const M_DEV_FEAT_SEL: u64 = 0x014;
const M_DRV_FEAT: u64 = 0x020;
const M_DRV_FEAT_SEL: u64 = 0x024;
const M_Q_SEL: u64 = 0x030;
const M_Q_NUM_MAX: u64 = 0x034;
const M_Q_NUM: u64 = 0x038;
const M_Q_READY: u64 = 0x044;
const M_NOTIFY: u64 = 0x050;
const M_INT_STATUS: u64 = 0x060;
const M_INT_ACK: u64 = 0x064;
const M_STATUS: u64 = 0x070;
const M_Q_DESC: u64 = 0x080;
const M_Q_AVAIL: u64 = 0x090;
const M_Q_USED: u64 = 0x0a0;
const M_CONFIG: u64 = 0x100;

type NotifyFn = Arc<dyn Fn(u32) + Send + Sync>;

pub struct VirtioPciBlk {
    cfg: PciConfig,
    engine: Arc<VirtioMmio>,
    gsi: u32,
    dev_feat_sel: AtomicU32,
    drv_feat_sel: AtomicU32,
    on_notify: RwLock<Option<NotifyFn>>,
}

fn vendor_cap(cfg_type: u8, offset: u32, length: u32, extra: Option<u32>) -> Vec<u8> {
    let len = if extra.is_some() { 20 } else { 16 };
    let mut c = vec![0u8; len];
    c[0] = 0x09; // vendor specific
    c[2] = len as u8;
    c[3] = cfg_type;
    c[4] = 0; // BAR 0
    c[8..12].copy_from_slice(&offset.to_le_bytes());
    c[12..16].copy_from_slice(&length.to_le_bytes());
    if let Some(m) = extra {
        c[16..20].copy_from_slice(&m.to_le_bytes());
    }
    c
}

impl VirtioPciBlk {
    /// A block device of `capacity_sectors` sectors using interrupt line `gsi`.
    pub fn new(capacity_sectors: u64, read_only: bool, gsi: u32) -> Arc<Self> {
        let engine = Arc::new(VirtioMmio::block_at(0, capacity_sectors, read_only, gsi));
        let cfg = PciConfig::new(
            VENDOR_VIRTIO,
            DEVICE_VIRTIO_BLK,
            CLASS_MASS_STORAGE_OTHER,
            1,
            (VENDOR_VIRTIO, VIRTIO_ID_BLOCK as u16),
        );
        cfg.set_bar(0, BAR_SIZE);
        // Capability order is irrelevant to Linux; use the spec's.
        cfg.add_capability(&vendor_cap(1, COMMON as u32, COMMON_LEN as u32, None), &[]);
        cfg.add_capability(
            &vendor_cap(2, NOTIFY as u32, NOTIFY_LEN as u32, Some(NOTIFY_MULTIPLIER)),
            &[],
        );
        cfg.add_capability(&vendor_cap(3, ISR as u32, 4, None), &[]);
        cfg.add_capability(
            &vendor_cap(4, DEVICE_CFG as u32, DEVICE_CFG_LEN as u32, None),
            &[],
        );
        // Legacy interrupt: pin INTA, line = the GSI.
        cfg.write(0x3c, &[gsi as u8]);
        let me = Arc::new(Self {
            cfg,
            engine,
            gsi,
            dev_feat_sel: AtomicU32::new(0),
            drv_feat_sel: AtomicU32::new(0),
            on_notify: RwLock::new(None),
        });
        me.cfg_set_interrupt_pin();
        me
    }

    fn cfg_set_interrupt_pin(&self) {
        // The pin byte (0x3d) is read-only to the guest; set it through a
        // privileged write path by temporarily using the identity helper.
        self.cfg.set_read_only_byte(0x3d, 1);
    }

    /// The queue engine, for the queue service and the interrupt eventfd.
    pub fn engine(&self) -> &Arc<VirtioMmio> {
        &self.engine
    }

    pub fn gsi(&self) -> u32 {
        self.gsi
    }

    /// Called with the queue index when the guest rings the doorbell.
    pub fn set_notify_handler(&self, f: NotifyFn) {
        *self.on_notify.write().unwrap() = Some(f);
    }

    fn m_read32(&self, reg: u64) -> u32 {
        let mut b = [0u8; 4];
        let _ = crate::bus::MmioDevice::mmio_read(self.engine.as_ref(), reg, &mut b);
        u32::from_le_bytes(b)
    }

    fn m_write32(&self, reg: u64, v: u32) {
        let _ = crate::bus::MmioDevice::mmio_write(self.engine.as_ref(), reg, &v.to_le_bytes());
    }

    fn common_read(&self, off: u64, data: &mut [u8]) {
        let (q_num, q_desc, q_avail, q_used, n_queues) = {
            let st = self.engine.state.lock().unwrap();
            let i = (st.sel as usize).min(st.queues.len() - 1);
            let q = &st.queues[i];
            (q.num, q.desc, q.avail, q.used, st.num_queues)
        };
        let mut v: u64 = match off {
            0x00 => self.dev_feat_sel.load(Ordering::SeqCst) as u64,
            0x04 => self.m_read32(M_DEV_FEAT) as u64,
            0x08 => self.drv_feat_sel.load(Ordering::SeqCst) as u64,
            0x0c => {
                let f = self.engine.state.lock().unwrap().driver_features;
                if self.drv_feat_sel.load(Ordering::SeqCst) == 0 {
                    f & 0xffff_ffff
                } else {
                    f >> 32
                }
            }
            0x10 | 0x1a => NO_VECTOR as u64,
            0x12 => n_queues as u64,
            0x14 => self.m_read32(M_STATUS) as u64 & 0xff,
            0x15 => self.engine.config_generation() as u8 as u64,
            0x16 => self.engine.state.lock().unwrap().sel as u64,
            // Until the driver sets a size, queue_size reads as the largest the
            // device supports; a zero here makes Linux give up (-ENOENT).
            0x18 if q_num == 0 => self.m_read32(M_Q_NUM_MAX) as u64,
            0x18 => q_num as u64,
            0x1c => self.m_read32(M_Q_READY) as u64,
            0x1e => self.engine.state.lock().unwrap().sel as u64, // notify offset index
            0x20 => q_desc,
            0x28 => q_avail,
            0x30 => q_used,
            _ => 0,
        };
        // A 64-bit field read as its high half.
        if matches!(off, 0x24 | 0x2c | 0x34) {
            let base = match off {
                0x24 => q_desc,
                0x2c => q_avail,
                _ => q_used,
            };
            v = base >> 32;
        }
        let bytes = v.to_le_bytes();
        let n = data.len().min(8);
        data[..n].copy_from_slice(&bytes[..n]);
        data[n..].fill(0);
    }

    fn common_write(&self, off: u64, data: &[u8]) {
        let mut b = [0u8; 8];
        let n = data.len().min(8);
        b[..n].copy_from_slice(&data[..n]);
        let v = u64::from_le_bytes(b);
        match off {
            0x00 => {
                self.dev_feat_sel.store(v as u32, Ordering::SeqCst);
                self.m_write32(M_DEV_FEAT_SEL, v as u32);
            }
            0x08 => {
                self.drv_feat_sel.store(v as u32, Ordering::SeqCst);
                self.m_write32(M_DRV_FEAT_SEL, v as u32);
            }
            0x0c => self.m_write32(M_DRV_FEAT, v as u32),
            0x14 => {
                self.m_write32(M_STATUS, v as u32 & 0xff);
                if v as u32 & 0xff == 0 {
                    self.dev_feat_sel.store(0, Ordering::SeqCst);
                    self.drv_feat_sel.store(0, Ordering::SeqCst);
                }
            }
            0x16 => self.m_write32(M_Q_SEL, v as u32 & 0xffff),
            0x18 => self.m_write32(M_Q_NUM, v as u32 & 0xffff),
            0x1c => self.m_write32(M_Q_READY, v as u32 & 1),
            0x20 | 0x28 | 0x30 => {
                let reg = match off {
                    0x20 => M_Q_DESC,
                    0x28 => M_Q_AVAIL,
                    _ => M_Q_USED,
                };
                self.m_write32(reg, v as u32);
                if data.len() >= 8 {
                    self.m_write32(reg + 4, (v >> 32) as u32);
                }
            }
            0x24 | 0x2c | 0x34 => {
                let reg = match off {
                    0x24 => M_Q_DESC,
                    0x2c => M_Q_AVAIL,
                    _ => M_Q_USED,
                };
                self.m_write32(reg + 4, v as u32);
            }
            // msix vectors, notify offset and the rest are read-only or unused.
            _ => {}
        }
    }
}

impl PciDevice for VirtioPciBlk {
    fn config(&self) -> &PciConfig {
        &self.cfg
    }

    fn bar_read(&self, bar: usize, offset: u64, data: &mut [u8]) {
        if bar != 0 {
            data.fill(0xff);
            return;
        }
        if (COMMON..COMMON + COMMON_LEN).contains(&offset) {
            self.common_read(offset - COMMON, data);
        } else if offset == ISR {
            // Reading the ISR acknowledges: it returns the pending bits and clears them.
            let pending = self.m_read32(M_INT_STATUS);
            if pending != 0 {
                self.m_write32(M_INT_ACK, pending);
            }
            data.fill(0);
            data[0] = pending as u8;
        } else if (DEVICE_CFG..DEVICE_CFG + DEVICE_CFG_LEN).contains(&offset) {
            let _ = crate::bus::MmioDevice::mmio_read(
                self.engine.as_ref(),
                M_CONFIG + (offset - DEVICE_CFG),
                data,
            );
        } else {
            data.fill(0);
        }
    }

    fn bar_write(&self, bar: usize, offset: u64, data: &[u8]) {
        if bar != 0 {
            return;
        }
        if (COMMON..COMMON + COMMON_LEN).contains(&offset) {
            self.common_write(offset - COMMON, data);
        } else if (NOTIFY..NOTIFY + NOTIFY_LEN).contains(&offset) {
            let q = ((offset - NOTIFY) / NOTIFY_MULTIPLIER as u64) as u32;
            self.m_write32(M_NOTIFY, q);
            if let Some(f) = self.on_notify.read().unwrap().as_ref() {
                f(q);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::virtio_mmio::VIRTIO_F_VERSION_1;
    use std::sync::atomic::AtomicUsize;

    fn rd(d: &VirtioPciBlk, off: u64, n: usize) -> u64 {
        let mut b = [0u8; 8];
        d.bar_read(0, off, &mut b[..n]);
        u64::from_le_bytes(b)
    }
    fn wr(d: &VirtioPciBlk, off: u64, n: usize, v: u64) {
        d.bar_write(0, off, &v.to_le_bytes()[..n]);
    }

    #[test]
    fn identity_and_capabilities_describe_a_modern_block_device() {
        let d = VirtioPciBlk::new(2048, false, 17);
        let mut id = [0u8; 4];
        d.config().read(0, &mut id);
        assert_eq!(u32::from_le_bytes(id), 0x1042_1af4);
        // Walk the capability chain and collect (type, offset, length).
        let mut ptr = [0u8];
        d.config().read(0x34, &mut ptr);
        let mut found = Vec::new();
        let mut at = ptr[0] as usize;
        while at != 0 {
            let mut c = [0u8; 20];
            d.config().read(at, &mut c);
            assert_eq!(c[0], 0x09);
            found.push((
                c[3],
                u32::from_le_bytes(c[8..12].try_into().unwrap()),
                u32::from_le_bytes(c[12..16].try_into().unwrap()),
            ));
            if c[3] == 2 {
                assert_eq!(u32::from_le_bytes(c[16..20].try_into().unwrap()), 4);
            }
            at = c[1] as usize;
        }
        assert_eq!(
            found,
            [
                (1, 0, 0x38),
                (2, 0x3000, 0x20),
                (3, 0x1000, 4),
                (4, 0x2000, 0x40)
            ]
        );
        let mut pin = [0u8];
        d.config().read(0x3d, &mut pin);
        assert_eq!(pin[0], 1, "INTA");
        let mut line = [0u8];
        d.config().read(0x3c, &mut line);
        assert_eq!(line[0], 17);
    }

    #[test]
    fn a_driver_can_negotiate_set_up_a_queue_and_ring_the_doorbell() {
        let d = VirtioPciBlk::new(2048, false, 17);
        let rings = Arc::new(AtomicUsize::new(0));
        let last = Arc::new(AtomicU32::new(99));
        {
            let (r, l) = (rings.clone(), last.clone());
            d.set_notify_handler(Arc::new(move |q| {
                r.fetch_add(1, Ordering::SeqCst);
                l.store(q, Ordering::SeqCst);
            }));
        }
        // Reset, acknowledge, driver.
        wr(&d, 0x14, 1, 0);
        assert_eq!(rd(&d, 0x14, 1), 0);
        wr(&d, 0x14, 1, 1);
        wr(&d, 0x14, 1, 3);
        // Device features: VERSION_1 is bit 32, so it is in the high word.
        wr(&d, 0x00, 4, 1);
        assert_eq!(rd(&d, 0x04, 4), (VIRTIO_F_VERSION_1 >> 32) & 0xffff_ffff);
        wr(&d, 0x00, 4, 0);
        assert_eq!(rd(&d, 0x04, 4), 0);
        // Accept it and set FEATURES_OK.
        wr(&d, 0x08, 4, 1);
        wr(&d, 0x0c, 4, 1);
        assert_eq!(rd(&d, 0x0c, 4), 1);
        wr(&d, 0x14, 1, 0x0b);
        assert_eq!(rd(&d, 0x14, 1), 0x0b);
        // Queue 0: size, addresses written as 32-bit halves and as one 64-bit write.
        assert_eq!(rd(&d, 0x12, 2), 1, "one queue");
        wr(&d, 0x16, 2, 0);
        wr(&d, 0x18, 2, 128);
        wr(&d, 0x20, 4, 0x1000);
        wr(&d, 0x24, 4, 0x1);
        wr(&d, 0x28, 8, 0x2_0000_2000);
        wr(&d, 0x30, 8, 0x3000);
        wr(&d, 0x1c, 2, 1);
        assert_eq!(rd(&d, 0x18, 2), 128);
        assert_eq!(rd(&d, 0x1c, 2), 1);
        assert_eq!(rd(&d, 0x20, 8), 0x1_0000_1000);
        assert_eq!(rd(&d, 0x28, 8), 0x2_0000_2000);
        assert_eq!(rd(&d, 0x34, 4), 0);
        let st = d.engine().state.lock().unwrap();
        assert_eq!(
            (
                st.queues[0].num,
                st.queues[0].desc,
                st.queues[0].avail,
                st.queues[0].used,
                st.queues[0].ready
            ),
            (128, 0x1_0000_1000, 0x2_0000_2000, 0x3000, 1)
        );
        assert_eq!(st.driver_features, 1u64 << 32);
        drop(st);
        wr(&d, 0x14, 1, 0x0f);
        // Doorbell for queue 0, then a bad index inside the window.
        wr(&d, NOTIFY, 2, 0);
        assert_eq!(
            (rings.load(Ordering::SeqCst), last.load(Ordering::SeqCst)),
            (1, 0)
        );
        // Reset puts everything back.
        wr(&d, 0x14, 1, 0);
        assert_eq!(rd(&d, 0x14, 1), 0);
        assert_eq!(rd(&d, 0x1c, 2), 0);
        // Back to the maximum a driver may pick from, not 0 (Linux gives up on 0).
        assert_eq!(rd(&d, 0x18, 2), 256);
    }

    #[test]
    fn device_config_reports_the_capacity_and_the_isr_clears_on_read() {
        let d = VirtioPciBlk::new(0x1234_5678, false, 17);
        assert_eq!(rd(&d, DEVICE_CFG, 8), 0x1234_5678);
        assert_eq!(rd(&d, DEVICE_CFG, 4), 0x1234_5678);
        assert_eq!(rd(&d, ISR, 1), 0);
        d.engine().raise_vring_interrupt();
        assert_eq!(rd(&d, ISR, 1), 1);
        assert_eq!(rd(&d, ISR, 1), 0, "reading acknowledged it");
        // A read-only disk advertises VIRTIO_BLK_F_RO (bit 5).
        let ro = VirtioPciBlk::new(8, true, 17);
        wr(&ro, 0x00, 4, 0);
        assert_eq!(rd(&ro, 0x04, 4) & (1 << 5), 1 << 5);
    }

    #[test]
    fn it_works_on_the_bus_through_ecam_and_the_aperture() {
        use crate::bus::MmioDevice;
        use crate::memory::PCI_MMCONFIG_START;
        use crate::pci_bus::{PciBus, PciEcam, PciMemWindow, PCI_MEM_START};
        let bus = Arc::new(PciBus::new());
        let (ecam, win) = (PciEcam::new(bus.clone()), PciMemWindow::new(bus.clone()));
        let d = VirtioPciBlk::new(4096, false, 18);
        let at = bus.allocate_bars(d.as_ref());
        assert_eq!(at, [(0, PCI_MEM_START)]);
        bus.add(7, d.clone()).unwrap();
        let cfg = PCI_MMCONFIG_START + (7 << 15);
        // BAR sizing like firmware: all ones, read back, then assign.
        ecam.mmio_write(cfg + 0x10, &0xffff_ffffu32.to_le_bytes())
            .unwrap();
        let mut m = [0u8; 4];
        ecam.mmio_read(cfg + 0x10, &mut m).unwrap();
        assert_eq!(u32::from_le_bytes(m), !(BAR_SIZE - 1));
        ecam.mmio_write(cfg + 0x10, &(PCI_MEM_START as u32).to_le_bytes())
            .unwrap();
        ecam.mmio_write(cfg + 0x04, &2u16.to_le_bytes()).unwrap();
        let mut cap = [0u8; 8];
        win.mmio_read(PCI_MEM_START + DEVICE_CFG, &mut cap).unwrap();
        assert_eq!(u64::from_le_bytes(cap), 4096);
        // Memory decoding off again: the BAR stops answering.
        ecam.mmio_write(cfg + 0x04, &0u16.to_le_bytes()).unwrap();
        win.mmio_read(PCI_MEM_START + DEVICE_CFG, &mut cap).unwrap();
        assert_eq!(cap, [0xff; 8]);
    }

    #[test]
    fn growing_the_disk_bumps_the_config_generation_and_the_capacity_the_guest_reads() {
        let d = VirtioPciBlk::new(2048, false, 17);
        assert_eq!(rd(&d, 0x15, 1), 0);
        d.engine().set_block_capacity(4096);
        assert_eq!(rd(&d, 0x15, 1), 1, "generation moved");
        assert_eq!(rd(&d, DEVICE_CFG, 8), 4096);
        // The guest sees the config-change bit (bit 1) in the ISR, once.
        assert_eq!(rd(&d, ISR, 1), 2);
        assert_eq!(rd(&d, ISR, 1), 0);
        d.engine().set_block_capacity(8192);
        assert_eq!(rd(&d, 0x15, 1), 2);
    }

    #[test]
    fn queue_size_reads_as_the_maximum_until_the_driver_sets_one() {
        let d = VirtioPciBlk::new(8, false, 16);
        wr(&d, COMMON + 0x16, 2, 0);
        assert_eq!(rd(&d, COMMON + 0x18, 2), 256, "maximum before any write");
        wr(&d, COMMON + 0x18, 2, 128);
        assert_eq!(rd(&d, COMMON + 0x18, 2), 128, "the size the driver chose");
    }
}
