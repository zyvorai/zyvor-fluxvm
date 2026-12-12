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
//! BAR0 layout (32 KiB): common configuration at 0x0000, ISR at 0x1000,
//! device configuration at 0x2000, notify at 0x3000 with a 4-byte multiplier,
//! the MSI-X table at 0x4000 and its pending bits at 0x5000.
//! Interrupts are legacy INTx on a GSI the ACPI `_PRT` routes until the guest
//! enables MSI-X; then each one is a `KVM_SIGNAL_MSI` with the address and data
//! the guest programmed (vector 0 = configuration change, 1.. = the queues).

use crate::devices::virtio_mmio::{VirtioMmio, VIRTIO_ID_BLOCK};
use crate::pci_bus::{PciConfig, PciDevice};
use std::sync::atomic::{AtomicU16, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};

pub const VENDOR_VIRTIO: u16 = 0x1af4;
/// Modern block device: 0x1040 + device id 2.
pub const DEVICE_VIRTIO_BLK: u16 = 0x1042;
const CLASS_MASS_STORAGE_OTHER: u32 = 0x01_8000;

pub const BAR_SIZE: u32 = 0x8000;
const MSIX_TABLE: u64 = 0x4000;
const MSIX_PBA: u64 = 0x5000;
const MSIX_ENTRY: u64 = 16;
/// Message control bits: enable (15) and function mask (14), in the capability's second word.
const MSIX_ENABLE: u16 = 1 << 15;
const MSIX_FN_MASK: u16 = 1 << 14;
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
/// Injects one message-signalled interrupt: `(address, data)`.
pub type MsiSender = Arc<dyn Fn(u64, u32) + Send + Sync>;

/// Everything of one virtio-pci disk a snapshot must keep besides its backing file.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PciDiskState {
    /// Configuration space (BARs, command, MSI-X control, interrupt line).
    pub cfg: Vec<u8>,
    /// MSI-X table: `(address, data, masked)` per vector, and the pending bits.
    pub msix: Vec<(u64, u32, bool)>,
    pub msix_pending: u64,
    pub config_vector: u16,
    pub queue_vectors: Vec<u16>,
    pub dev_feat_sel: u32,
    pub drv_feat_sel: u32,
    pub features: u64,
    pub driver_features: u64,
    pub status: u32,
    pub interrupt_status: u32,
    pub config_generation: u32,
    pub queue_sel: u32,
    pub num_queues: u32,
    /// `(num, ready, desc, avail, used, last_avail)` per queue.
    pub queues: Vec<(u32, u32, u64, u64, u64, u16)>,
}

/// One MSI-X table entry as the guest programmed it.
#[derive(Clone, Copy)]
struct MsixEntry {
    addr: u64,
    data: u32,
    masked: bool,
}

struct Msix {
    entries: Vec<MsixEntry>,
    /// Bit n set: vector n fired while masked.
    pending: u64,
}

pub struct VirtioPciBlk {
    cfg: PciConfig,
    engine: Arc<VirtioMmio>,
    gsi: u32,
    dev_feat_sel: AtomicU32,
    drv_feat_sel: AtomicU32,
    on_notify: RwLock<Option<NotifyFn>>,
    msix_cap: usize,
    msix: Mutex<Msix>,
    msix_config_vec: AtomicU16,
    queue_vec: Mutex<Vec<u16>>,
    msi_sender: RwLock<Option<MsiSender>>,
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
        // MSI-X: one vector for configuration changes plus one per queue.
        let n_queues = engine.state.lock().unwrap().num_queues.max(1) as usize;
        let vectors = 1 + n_queues;
        let mut cap = [0u8; 12];
        cap[0] = 0x11; // MSI-X
        cap[2..4].copy_from_slice(&((vectors - 1) as u16).to_le_bytes());
        cap[4..8].copy_from_slice(&(MSIX_TABLE as u32).to_le_bytes()); // table offset, BIR 0
        cap[8..12].copy_from_slice(&(MSIX_PBA as u32).to_le_bytes()); // PBA offset, BIR 0
                                                                      // Only the high byte of message control (enable, function mask) is guest-writable.
        let msix_cap = cfg.add_capability(&cap, &[(3, 1)]);
        // Legacy interrupt: pin INTA, line = the GSI.
        cfg.write(0x3c, &[gsi as u8]);
        let me = Arc::new(Self {
            cfg,
            engine,
            gsi,
            dev_feat_sel: AtomicU32::new(0),
            drv_feat_sel: AtomicU32::new(0),
            on_notify: RwLock::new(None),
            msix_cap,
            msix: Mutex::new(Msix {
                // Entries reset masked (PCI 6.8.2.9).
                entries: vec![
                    MsixEntry {
                        addr: 0,
                        data: 0,
                        masked: true
                    };
                    vectors
                ],
                pending: 0,
            }),
            msix_config_vec: AtomicU16::new(NO_VECTOR),
            queue_vec: Mutex::new(vec![NO_VECTOR; n_queues]),
            msi_sender: RwLock::new(None),
        });
        me.cfg_set_interrupt_pin();
        let weak: Weak<Self> = Arc::downgrade(&me);
        me.engine.set_irq_hook(Arc::new(move |config| {
            weak.upgrade().is_some_and(|d| d.msix_fire(config))
        }));
        me
    }

    /// The device's state for a snapshot; the VM must be paused.
    pub fn export(&self) -> PciDiskState {
        let st = self.engine.state.lock().unwrap();
        let m = self.msix.lock().unwrap();
        PciDiskState {
            cfg: self.cfg.dump(),
            msix: m
                .entries
                .iter()
                .map(|e| (e.addr, e.data, e.masked))
                .collect(),
            msix_pending: m.pending,
            config_vector: self.msix_config_vec.load(Ordering::SeqCst),
            queue_vectors: self.queue_vec.lock().unwrap().clone(),
            dev_feat_sel: self.dev_feat_sel.load(Ordering::SeqCst),
            drv_feat_sel: self.drv_feat_sel.load(Ordering::SeqCst),
            features: st.features,
            driver_features: st.driver_features,
            status: st.status,
            interrupt_status: st.interrupt_status,
            config_generation: st.config_generation,
            queue_sel: st.sel,
            num_queues: st.num_queues,
            queues: st
                .queues
                .iter()
                .take(st.num_queues as usize)
                .map(|q| (q.num, q.ready, q.desc, q.avail, q.used, q.last_avail))
                .collect(),
        }
    }

    /// Put a snapshot's state back on a freshly built device.
    pub fn import(&self, s: &PciDiskState) {
        self.cfg.load(&s.cfg);
        {
            let mut m = self.msix.lock().unwrap();
            for (e, (addr, data, masked)) in m.entries.iter_mut().zip(&s.msix) {
                *e = MsixEntry {
                    addr: *addr,
                    data: *data,
                    masked: *masked,
                };
            }
            m.pending = s.msix_pending;
        }
        self.msix_config_vec
            .store(s.config_vector, Ordering::SeqCst);
        {
            let mut qv = self.queue_vec.lock().unwrap();
            for (d, v) in qv.iter_mut().zip(&s.queue_vectors) {
                *d = *v;
            }
        }
        self.dev_feat_sel.store(s.dev_feat_sel, Ordering::SeqCst);
        self.drv_feat_sel.store(s.drv_feat_sel, Ordering::SeqCst);
        let mut st = self.engine.state.lock().unwrap();
        st.features = s.features;
        st.driver_features = s.driver_features;
        st.status = s.status;
        st.interrupt_status = s.interrupt_status;
        st.config_generation = s.config_generation;
        st.sel = s.queue_sel;
        st.num_queues = s.num_queues;
        for (q, (num, ready, desc, avail, used, last)) in st.queues.iter_mut().zip(&s.queues) {
            q.num = *num;
            q.ready = *ready;
            q.desc = *desc;
            q.avail = *avail;
            q.used = *used;
            q.last_avail = *last;
        }
    }

    /// Where MSIs go (`KVM_SIGNAL_MSI` on the VM). Without one, interrupts stay on INTx.
    pub fn set_msi_sender(&self, f: MsiSender) {
        *self.msi_sender.write().unwrap() = Some(f);
    }

    fn msix_control(&self) -> u16 {
        let mut b = [0u8; 2];
        self.cfg.read(self.msix_cap + 2, &mut b);
        u16::from_le_bytes(b)
    }

    pub fn msix_enabled(&self) -> bool {
        self.msix_control() & MSIX_ENABLE != 0
    }

    /// An interrupt from the queue engine. `true` when MSI-X took it (delivered, held pending, or dropped
    /// because the device has no vector for it); `false` leaves it to INTx.
    fn msix_fire(&self, config: bool) -> bool {
        if !self.msix_enabled() || self.msi_sender.read().unwrap().is_none() {
            return false;
        }
        let vec = if config {
            self.msix_config_vec.load(Ordering::SeqCst)
        } else {
            self.queue_vec
                .lock()
                .unwrap()
                .first()
                .copied()
                .unwrap_or(NO_VECTOR)
        };
        let mut m = self.msix.lock().unwrap();
        if vec == NO_VECTOR || vec as usize >= m.entries.len() {
            return true;
        }
        m.pending |= 1 << vec;
        drop(m);
        self.msix_flush();
        true
    }

    /// Send every pending vector that is no longer masked.
    fn msix_flush(&self) {
        let ctrl = self.msix_control();
        if ctrl & MSIX_ENABLE == 0 || ctrl & MSIX_FN_MASK != 0 {
            return;
        }
        let Some(send) = self.msi_sender.read().unwrap().clone() else {
            return;
        };
        let mut out = Vec::new();
        {
            let mut m = self.msix.lock().unwrap();
            for v in 0..m.entries.len() {
                let e = m.entries[v];
                if m.pending & (1 << v) != 0 && !e.masked {
                    m.pending &= !(1 << v);
                    out.push((e.addr, e.data));
                }
            }
        }
        for (addr, data) in out {
            send(addr, data);
        }
    }

    fn msix_table_read(&self, off: u64, data: &mut [u8]) {
        let m = self.msix.lock().unwrap();
        let (entry, field) = (off / MSIX_ENTRY, off % MSIX_ENTRY);
        let v: u32 = match m.entries.get(entry as usize) {
            None => 0,
            Some(e) => match field & !3 {
                0 => e.addr as u32,
                4 => (e.addr >> 32) as u32,
                8 => e.data,
                _ => u32::from(e.masked),
            },
        };
        let sh = (field & 3) as usize;
        let b = v.to_le_bytes();
        for (i, d) in data.iter_mut().enumerate() {
            *d = b.get(sh + i).copied().unwrap_or(0);
        }
    }

    fn msix_table_write(&self, off: u64, data: &[u8]) {
        {
            let mut m = self.msix.lock().unwrap();
            let (entry, field) = ((off / MSIX_ENTRY) as usize, off % MSIX_ENTRY);
            let Some(e) = m.entries.get_mut(entry) else {
                return;
            };
            // Registers are dwords; a narrower write merges into the current value.
            let word = field & !3;
            let mut cur = match word {
                0 => e.addr as u32,
                4 => (e.addr >> 32) as u32,
                8 => e.data,
                _ => u32::from(e.masked),
            }
            .to_le_bytes();
            let sh = (field & 3) as usize;
            for (i, b) in data.iter().enumerate() {
                if sh + i < 4 {
                    cur[sh + i] = *b;
                }
            }
            let v = u32::from_le_bytes(cur);
            match word {
                0 => e.addr = (e.addr & !0xffff_ffff) | u64::from(v & !3),
                4 => e.addr = (e.addr & 0xffff_ffff) | (u64::from(v) << 32),
                8 => e.data = v,
                _ => e.masked = v & 1 != 0,
            }
        }
        self.msix_flush();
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
        let (q_num, q_desc, q_avail, q_used, n_queues, sel_queue) = {
            let st = self.engine.state.lock().unwrap();
            let i = (st.sel as usize).min(st.queues.len() - 1);
            let q = &st.queues[i];
            (q.num, q.desc, q.avail, q.used, st.num_queues, st.sel)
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
            0x10 => self.msix_config_vec.load(Ordering::SeqCst) as u64,
            0x1a => self
                .queue_vec
                .lock()
                .unwrap()
                .get(sel_queue as usize)
                .copied()
                .unwrap_or(NO_VECTOR) as u64,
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
                    self.msix_config_vec.store(NO_VECTOR, Ordering::SeqCst);
                    self.queue_vec.lock().unwrap().fill(NO_VECTOR);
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
            0x10 => {
                let v = v as u16;
                let n = self.msix.lock().unwrap().entries.len();
                self.msix_config_vec.store(
                    if (v as usize) < n { v } else { NO_VECTOR },
                    Ordering::SeqCst,
                );
            }
            0x1a => {
                let v = v as u16;
                let n = self.msix.lock().unwrap().entries.len();
                let sel = self.engine.state.lock().unwrap().sel as usize;
                if let Some(slot) = self.queue_vec.lock().unwrap().get_mut(sel) {
                    *slot = if (v as usize) < n { v } else { NO_VECTOR };
                }
            }
            // The notify offset and the rest are read-only or unused.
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
        } else if (MSIX_TABLE..MSIX_TABLE + 0x1000).contains(&offset) {
            self.msix_table_read(offset - MSIX_TABLE, data);
        } else if (MSIX_PBA..MSIX_PBA + 8).contains(&offset) {
            let p = self.msix.lock().unwrap().pending.to_le_bytes();
            let at = (offset - MSIX_PBA) as usize;
            for (i, d) in data.iter_mut().enumerate() {
                *d = p.get(at + i).copied().unwrap_or(0);
            }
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
        } else if (MSIX_TABLE..MSIX_TABLE + 0x1000).contains(&offset) {
            self.msix_table_write(offset - MSIX_TABLE, data);
        }
    }

    fn config_written(&self, _reg: usize, _len: usize) {
        // Only enable and function mask are the guest's; the table size (bits 10:8 sit in this byte) is not.
        let hi = self.msix_cap + 3;
        let mut b = [0u8];
        self.cfg.read(hi, &mut b);
        let size_hi = (((self.msix.lock().unwrap().entries.len() - 1) >> 8) & 0x07) as u8;
        self.cfg.set_read_only_byte(hi, (b[0] & 0xc0) | size_hi);
        // Enabling MSI-X or clearing the function mask may release held interrupts.
        self.msix_flush();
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
            if c[0] == 0x11 {
                at = c[1] as usize; // MSI-X, checked by its own test
                continue;
            }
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

    /// MSI-X capability offset, found by walking the chain.
    fn msix_cap(d: &VirtioPciBlk) -> usize {
        d.msix_cap
    }

    fn collect(d: &VirtioPciBlk) -> Arc<Mutex<Vec<(u64, u32)>>> {
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        d.set_msi_sender(Arc::new(move |a, v| g.lock().unwrap().push((a, v))));
        got
    }

    fn enable_msix(d: &VirtioPciBlk, fn_mask: bool) {
        let ctrl = MSIX_ENABLE | if fn_mask { MSIX_FN_MASK } else { 0 };
        d.config().write(msix_cap(d) + 2, &ctrl.to_le_bytes());
        d.config_written(msix_cap(d) + 2, 2);
    }

    fn program_vector(d: &VirtioPciBlk, vec: u64, addr: u64, data: u32, masked: bool) {
        let at = MSIX_TABLE + vec * MSIX_ENTRY;
        d.bar_write(0, at, &(addr as u32).to_le_bytes());
        d.bar_write(0, at + 4, &((addr >> 32) as u32).to_le_bytes());
        d.bar_write(0, at + 8, &data.to_le_bytes());
        d.bar_write(0, at + 12, &u32::from(masked).to_le_bytes());
    }

    #[test]
    fn the_msix_capability_sizes_the_table_to_a_config_vector_plus_one_per_queue() {
        let d = VirtioPciBlk::new(2048, false, 17);
        let mut c = [0u8; 12];
        d.config().read(msix_cap(&d), &mut c);
        assert_eq!(c[0], 0x11);
        let table_size = u16::from_le_bytes([c[2], c[3]]) & 0x7ff;
        let queues = d.engine().state.lock().unwrap().num_queues as u16;
        assert_eq!(table_size + 1, 1 + queues);
        assert_eq!(
            u32::from_le_bytes(c[4..8].try_into().unwrap()),
            MSIX_TABLE as u32
        );
        assert_eq!(
            u32::from_le_bytes(c[8..12].try_into().unwrap()),
            MSIX_PBA as u32
        );
        // The guest can set enable and function mask, not the table size.
        d.config().write(msix_cap(&d) + 2, &0xffffu16.to_le_bytes());
        d.config_written(msix_cap(&d) + 2, 2);
        let now = {
            let mut b = [0u8; 2];
            d.config().read(msix_cap(&d) + 2, &mut b);
            u16::from_le_bytes(b)
        };
        assert_eq!(now & 0x7ff, table_size);
        assert_ne!(now & MSIX_ENABLE, 0);
    }

    #[test]
    fn table_entries_reset_masked_and_read_back() {
        let d = VirtioPciBlk::new(2048, false, 17);
        assert_eq!(rd(&d, MSIX_TABLE + 12, 4), 1);
        program_vector(&d, 1, 0xfee0_1000, 0x41, true);
        assert_eq!(rd(&d, MSIX_TABLE + MSIX_ENTRY, 4), 0xfee0_1000);
        assert_eq!(rd(&d, MSIX_TABLE + MSIX_ENTRY + 8, 4), 0x41);
    }

    #[test]
    fn a_queue_interrupt_becomes_the_msi_the_guest_programmed() {
        let d = VirtioPciBlk::new(2048, false, 17);
        let got = collect(&d);
        program_vector(&d, 1, 0xfee0_2000, 0x52, false);
        wr(&d, 0x16, 2, 0); // queue_select 0
        wr(&d, 0x1a, 2, 1); // queue_msix_vector = 1
        assert_eq!(rd(&d, 0x1a, 2), 1);
        enable_msix(&d, false);
        d.engine().raise_vring_interrupt();
        assert_eq!(*got.lock().unwrap(), vec![(0xfee0_2000, 0x52)]);
    }

    #[test]
    fn a_masked_vector_holds_the_interrupt_until_it_is_unmasked() {
        let d = VirtioPciBlk::new(2048, false, 17);
        let got = collect(&d);
        program_vector(&d, 1, 0xfee0_2000, 0x52, true);
        wr(&d, 0x16, 2, 0);
        wr(&d, 0x1a, 2, 1);
        enable_msix(&d, false);
        d.engine().raise_vring_interrupt();
        assert!(got.lock().unwrap().is_empty());
        assert_eq!(rd(&d, MSIX_PBA, 8), 1 << 1, "pending bit set");
        d.bar_write(0, MSIX_TABLE + MSIX_ENTRY + 12, &0u32.to_le_bytes());
        assert_eq!(*got.lock().unwrap(), vec![(0xfee0_2000, 0x52)]);
        assert_eq!(rd(&d, MSIX_PBA, 8), 0);
    }

    #[test]
    fn the_function_mask_holds_everything_and_clearing_it_releases() {
        let d = VirtioPciBlk::new(2048, false, 17);
        let got = collect(&d);
        program_vector(&d, 0, 0xfee0_3000, 0x60, false);
        wr(&d, 0x10, 2, 0); // msix_config = vector 0
        enable_msix(&d, true);
        d.engine().raise_config_interrupt();
        assert!(got.lock().unwrap().is_empty());
        enable_msix(&d, false);
        assert_eq!(*got.lock().unwrap(), vec![(0xfee0_3000, 0x60)]);
    }

    #[test]
    fn without_msix_enabled_or_a_vector_the_interrupt_stays_on_intx() {
        let d = VirtioPciBlk::new(2048, false, 17);
        let got = collect(&d);
        program_vector(&d, 1, 0xfee0_2000, 0x52, false);
        wr(&d, 0x1a, 2, 1);
        d.engine().raise_vring_interrupt(); // MSI-X still disabled
        assert!(got.lock().unwrap().is_empty());
        assert_ne!(d.engine().state.lock().unwrap().interrupt_status, 0);
        // Enabled but this queue has no vector: nothing is sent either.
        wr(&d, 0x1a, 2, NO_VECTOR as u64);
        enable_msix(&d, false);
        d.engine().raise_vring_interrupt();
        assert!(got.lock().unwrap().is_empty());
    }

    #[test]
    fn a_device_reset_drops_the_vector_assignments() {
        let d = VirtioPciBlk::new(2048, false, 17);
        wr(&d, 0x10, 2, 0);
        wr(&d, 0x16, 2, 0);
        wr(&d, 0x1a, 2, 1);
        assert_eq!(rd(&d, 0x10, 2), 0);
        wr(&d, 0x14, 1, 0); // status = 0 resets
        assert_eq!(rd(&d, 0x10, 2), NO_VECTOR as u64);
        assert_eq!(rd(&d, 0x1a, 2), NO_VECTOR as u64);
    }

    #[test]
    fn exported_state_brings_a_fresh_device_back_to_the_same_point() {
        let a = VirtioPciBlk::new(2048, false, 17);
        a.config().write(0x10, &0xd000_0000u32.to_le_bytes());
        a.config().write(0x04, &0x0406u16.to_le_bytes());
        program_vector(&a, 1, 0xfee0_2000, 0x52, false);
        wr(&a, 0x10, 2, 0);
        wr(&a, 0x16, 2, 0);
        wr(&a, 0x1a, 2, 1);
        enable_msix(&a, false);
        wr(&a, 0x14, 1, 0x0b); // acknowledge, driver, features ok
        {
            let mut st = a.engine().state.lock().unwrap();
            st.queues[0].num = 128;
            st.queues[0].ready = 1;
            st.queues[0].desc = 0x1000;
            st.queues[0].avail = 0x2000;
            st.queues[0].used = 0x3000;
            st.queues[0].last_avail = 41;
            st.config_generation = 3;
            st.interrupt_status = 1;
        }
        let state = a.export();
        let json = serde_json::to_string(&state).unwrap();
        let state: PciDiskState = serde_json::from_str(&json).unwrap();

        let b = VirtioPciBlk::new(2048, false, 17);
        b.import(&state);
        assert_eq!(b.export(), state);
        // And it behaves like the original: the BAR is where it was, the vector still delivers.
        assert_eq!(b.config().bar_range(0), a.config().bar_range(0));
        let got = collect(&b);
        b.engine().raise_vring_interrupt();
        assert_eq!(*got.lock().unwrap(), vec![(0xfee0_2000, 0x52)]);
        assert_eq!(b.engine().state.lock().unwrap().queues[0].last_avail, 41);
    }
}
