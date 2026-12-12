// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Adding and removing disks while the guest runs.
//!
//! Stage 5 of `docs/design-kvm-pci-hotplug.md`. The VMM thread publishes a
//! [`PciHotplug`] into a [`PciHotplugSlot`] once the VM is built; the control
//! API (`PciDiskAdd`, `PciDiskRemove`, `PciDiskList`) reaches it there, the
//! same way the balloon is reached.
//!
//! Add: open the image, build a virtio-pci disk, give it BARs and an
//! interrupt, start serving its queue, put it on the bus, and raise the ACPI
//! event. Remove: raise the eject event; the guest unbinds the driver and
//! writes `B0EJ`, and only then is the device dropped, so a disk the guest
//! still has mounted stays attached and the request times out.

use crate::acpi_hotplug::{slot_gsi, AcpiHotplug, AcpiState, SCI_GSI};
use crate::bus::Bus;
use crate::devices::eventfd::{close_eventfd, create_eventfd, trigger_eventfd};
use crate::devices::rate_limiter::RateLimiter;
use crate::devices::virtio_blk::BlockBackend;
use crate::devices::virtio_pci::{PciDiskState, VirtioPciBlk};
use crate::error::{FluxError, Result};
use crate::kvm::KvmVm;
use crate::pci_bus::{PciBus, PciConfigPorts, PciDevice, PciEcam, PciMemWindow};
use crate::queue_service::{Dev, QueueService};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// What the control API reports for one hot-added disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotDisk {
    pub slot: u32,
    pub gsi: u32,
    pub path: PathBuf,
    pub read_only: bool,
    /// Bandwidth cap in Mbit/s; 0 means the VM's shared block limit.
    #[serde(default)]
    pub mbit_limit: u32,
    /// The guest was asked to release it and has not yet.
    pub ejecting: bool,
}

/// One hot-added disk as a snapshot keeps it. The backing file is found again by `name` among the VM's
/// data disks, so a restored, forked or cloned VM uses its own copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotDiskState {
    pub slot: u32,
    pub name: String,
    pub read_only: bool,
    #[serde(default)]
    pub mbit_limit: u32,
    pub dev: PciDiskState,
}

/// The hot-added disks and the ACPI controller, for a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotplugSnapshot {
    pub disks: Vec<HotDiskState>,
    pub acpi: AcpiState,
}

struct Hot {
    info: HotDisk,
    dev: Arc<VirtioPciBlk>,
    backend: Arc<BlockBackend>,
    notify_fd: i32,
}

pub struct PciHotplug {
    bus: Arc<PciBus>,
    acpi: Arc<AcpiHotplug>,
    svc: Arc<Mutex<QueueService>>,
    vm_fd: i32,
    disks: Mutex<BTreeMap<u32, Hot>>,
    /// Doorbell eventfds the worker polls: `(fd, slot)`.
    doorbells: Mutex<Vec<(i32, u32)>>,
    wake: i32,
}

impl PciHotplug {
    /// `ejected` delivers the slot numbers the guest has ejected (from the
    /// `eject` callback given to [`AcpiHotplug::new`]).
    pub fn start(
        bus: Arc<PciBus>,
        acpi: Arc<AcpiHotplug>,
        svc: Arc<Mutex<QueueService>>,
        vm_fd: i32,
        ejected: Receiver<u32>,
        stop: Arc<AtomicBool>,
    ) -> Arc<Self> {
        let me = Arc::new(Self {
            bus,
            acpi,
            svc,
            vm_fd,
            disks: Mutex::new(BTreeMap::new()),
            doorbells: Mutex::new(Vec::new()),
            wake: create_eventfd(),
        });
        let weak = Arc::downgrade(&me);
        std::thread::Builder::new()
            .name("fluxvm-pci-hotplug".into())
            .spawn(move || worker(weak, ejected, stop))
            .expect("spawning the PCI hotplug worker");
        me
    }

    /// Add `path` as a disk the guest discovers through ACPI hotplug.
    pub fn add_disk(&self, path: &Path, read_only: bool, mbit_limit: u32) -> Result<HotDisk> {
        let slot = self
            .bus
            .first_free_slot()
            .ok_or_else(|| FluxError::Unsupported("no free PCI slot".into()))?
            as u32;
        self.attach(slot, path, read_only, mbit_limit, None)
    }

    /// Build the disk in `slot`. With `restored` it is a disk a snapshot had: its saved state goes back in and
    /// the guest is not told anything, because it already knows the device.
    fn attach(
        &self,
        slot: u32,
        path: &Path,
        read_only: bool,
        mbit_limit: u32,
        restored: Option<&PciDiskState>,
    ) -> Result<HotDisk> {
        let backend = BlockBackend::open(path, read_only)?;
        let gsi = slot_gsi(slot);
        let dev = VirtioPciBlk::new(backend.capacity_sectors(), read_only, gsi);

        match restored {
            Some(state) => dev.import(state),
            None => {
                // Firmware's job: give every BAR an address inside the bridge window.
                for (bar, addr) in self.bus.allocate_bars(dev.as_ref()) {
                    dev.config()
                        .write(0x10 + bar * 4, &(addr as u32).to_le_bytes());
                }
            }
        }

        let notify_fd = create_eventfd();
        if notify_fd < 0 {
            return Err(FluxError::Hypervisor(
                "eventfd for the disk doorbell".into(),
            ));
        }
        dev.set_notify_handler(Arc::new(move |_q| trigger_eventfd(notify_fd)));
        // MSI-X interrupts go straight to the VM; INTx (the irqfd below) stays for guests that never enable it.
        let msi_vm_fd = self.vm_fd;
        dev.set_msi_sender(Arc::new(move |addr, data| {
            let _ = KvmVm::signal_msi_raw(msi_vm_fd, addr, data);
        }));
        let irq_fd = dev
            .engine()
            .interrupt_evt()
            .ok_or_else(|| FluxError::Hypervisor("disk has no interrupt eventfd".into()))?;
        eprintln!(
            "[hotplug] add slot={slot} vm_fd={} ({:?}) irq_fd={irq_fd} ({:?}) gsi={gsi}",
            self.vm_fd,
            std::fs::read_link(format!("/proc/self/fd/{}", self.vm_fd)).ok(),
            std::fs::read_link(format!("/proc/self/fd/{irq_fd}")).ok()
        );
        if let Err(e) = KvmVm::irqfd_raw(self.vm_fd, irq_fd, gsi, false) {
            close_eventfd(notify_fd);
            return Err(e);
        }
        {
            // One guard for both steps: asking for the shared limiter while the
            // guard for `add_pci_blk` is held would lock the same mutex twice.
            let mut svc = self.svc.lock().unwrap();
            let limiter = match mbit_limit {
                0 => svc.blk_limiter.clone(),
                m => Arc::new(RateLimiter::from_mbit(m)),
            };
            svc.add_pci_blk(slot, dev.engine().clone(), backend.clone(), limiter);
        }
        self.doorbells.lock().unwrap().push((notify_fd, slot));
        trigger_eventfd(self.wake);

        let info = HotDisk {
            slot,
            gsi,
            path: path.to_path_buf(),
            read_only,
            mbit_limit,
            ejecting: false,
        };
        if let Err(e) = self.bus.add(slot as usize, dev.clone()) {
            self.teardown(slot, &dev, notify_fd);
            return Err(FluxError::Unsupported(e));
        }
        self.disks.lock().unwrap().insert(
            slot,
            Hot {
                info: info.clone(),
                dev,
                backend,
                notify_fd,
            },
        );
        if restored.is_none() {
            self.acpi.device_added(slot);
        }
        Ok(info)
    }

    /// The disks and controller state for a snapshot. Refused while a disk is being ejected: the guest is
    /// halfway through releasing it and a restore could not finish that.
    pub fn export(&self) -> Result<HotplugSnapshot> {
        let disks = self.disks.lock().unwrap();
        let mut out = Vec::new();
        for (slot, h) in disks.iter() {
            if h.info.ejecting {
                return Err(FluxError::Unsupported(format!(
                    "slot {slot} is being ejected; wait for it to finish, then snapshot"
                )));
            }
            let name = h
                .info
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| {
                    FluxError::Unsupported("a hot-added disk has no file name".into())
                })?;
            out.push(HotDiskState {
                slot: *slot,
                name: name.to_string(),
                read_only: h.info.read_only,
                mbit_limit: h.info.mbit_limit,
                dev: h.dev.export(),
            });
        }
        Ok(HotplugSnapshot {
            disks: out,
            acpi: self.acpi.export(),
        })
    }

    /// Bring back the disks a snapshot had. `find` maps a disk's file name to the VM's own copy of it.
    pub fn restore(
        &self,
        snap: &HotplugSnapshot,
        find: &dyn Fn(&str) -> Option<PathBuf>,
    ) -> Result<()> {
        for d in &snap.disks {
            let path = find(&d.name).ok_or_else(|| {
                FluxError::Unsupported(format!(
                    "the snapshot's hot-added disk {} is not among the VM's data disks",
                    d.name
                ))
            })?;
            self.attach(d.slot, &path, d.read_only, d.mbit_limit, Some(&d.dev))?;
        }
        self.acpi.import(&snap.acpi);
        Ok(())
    }

    /// Ask the guest to release the disk in `slot` and wait up to `timeout`
    /// for it to do so. On timeout the disk stays attached.
    pub fn remove_disk(&self, slot: u32, timeout: Duration) -> Result<()> {
        {
            let mut disks = self.disks.lock().unwrap();
            let hot = disks.get_mut(&slot).ok_or_else(|| {
                FluxError::Unsupported(format!("no hot-added disk in slot {slot}"))
            })?;
            hot.info.ejecting = true;
        }
        self.acpi.eject_requested(slot);
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if !self.disks.lock().unwrap().contains_key(&slot) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        if let Some(h) = self.disks.lock().unwrap().get_mut(&slot) {
            h.info.ejecting = false;
        }
        Err(FluxError::Unsupported(format!(
            "the guest did not release slot {slot} within {}s: unmount the disk (or detach it from the guest) and try again",
            timeout.as_secs()
        )))
    }

    /// Grow the disk in `slot` to `new_bytes` (a multiple of 512, larger than now)
    /// while the guest runs. The guest sees a capacity-change interrupt and
    /// resizes its device; the filesystem on it is the guest's to grow.
    pub fn resize_disk(&self, slot: u32, new_bytes: u64) -> Result<HotDisk> {
        if new_bytes == 0 || !new_bytes.is_multiple_of(512) {
            return Err(FluxError::Unsupported(
                "disk size must be a nonzero multiple of 512 bytes".into(),
            ));
        }
        let mut disks = self.disks.lock().unwrap();
        let hot = disks
            .get_mut(&slot)
            .ok_or_else(|| FluxError::Unsupported(format!("no hot-added disk in slot {slot}")))?;
        if hot.info.ejecting {
            return Err(FluxError::Unsupported(format!(
                "slot {slot} is being ejected"
            )));
        }
        let sectors = new_bytes / 512;
        hot.backend.grow_to(sectors)?;
        hot.dev.engine().set_block_capacity(sectors);
        Ok(hot.info.clone())
    }

    /// Cap the disk in `slot` at `mbit_limit` Mbit/s while the guest runs; `0`
    /// goes back to the VM's shared block limit.
    pub fn set_limit(&self, slot: u32, mbit_limit: u32) -> Result<HotDisk> {
        let mut disks = self.disks.lock().unwrap();
        let hot = disks
            .get_mut(&slot)
            .ok_or_else(|| FluxError::Unsupported(format!("no hot-added disk in slot {slot}")))?;
        let limiter = (mbit_limit != 0).then(|| Arc::new(RateLimiter::from_mbit(mbit_limit)));
        if !self.svc.lock().unwrap().set_pci_limiter(slot, limiter) {
            return Err(FluxError::Unsupported(format!(
                "slot {slot} is not being served"
            )));
        }
        hot.info.mbit_limit = mbit_limit;
        Ok(hot.info.clone())
    }

    pub fn list(&self) -> Vec<HotDisk> {
        self.disks
            .lock()
            .unwrap()
            .values()
            .map(|h| h.info.clone())
            .collect()
    }

    /// The guest ejected `slot`: drop everything that served it.
    fn complete_eject(&self, slot: u32) {
        let Some(hot) = self.disks.lock().unwrap().remove(&slot) else {
            return;
        };
        self.bus.remove(slot as usize);
        self.teardown(slot, &hot.dev, hot.notify_fd);
        // Stop tracking writes for a disk nobody can write to any more.
        hot.backend.stop_dirty_tracking();
    }

    fn teardown(&self, slot: u32, dev: &Arc<VirtioPciBlk>, notify_fd: i32) {
        if let Some(irq_fd) = dev.engine().interrupt_evt() {
            let _ = KvmVm::irqfd_raw(self.vm_fd, irq_fd, dev.gsi(), true);
        }
        self.svc.lock().unwrap().remove_pci_blk(slot);
        self.doorbells
            .lock()
            .unwrap()
            .retain(|(fd, _)| *fd != notify_fd);
        trigger_eventfd(self.wake);
        close_eventfd(notify_fd);
    }

    fn doorbell_snapshot(&self) -> Vec<(i32, u32)> {
        self.doorbells.lock().unwrap().clone()
    }

    fn ring(&self, slot: u32) {
        self.svc.lock().unwrap().notify(Dev::Pci(slot), 0);
    }
}

impl Drop for PciHotplug {
    fn drop(&mut self) {
        close_eventfd(self.wake);
    }
}

/// Polls the doorbells and the eject queue until the VM stops.
fn worker(me: Weak<PciHotplug>, ejected: Receiver<u32>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Relaxed) {
        let Some(hp) = me.upgrade() else { return };
        while let Ok(slot) = ejected.try_recv() {
            hp.complete_eject(slot);
        }
        let bells = hp.doorbell_snapshot();
        let mut pfds = vec![libc::pollfd {
            fd: hp.wake,
            events: libc::POLLIN,
            revents: 0,
        }];
        pfds.extend(bells.iter().map(|(fd, _)| libc::pollfd {
            fd: *fd,
            events: libc::POLLIN,
            revents: 0,
        }));
        drop(hp);
        let wait = match me.upgrade() {
            Some(hp) if hp.svc.lock().unwrap().has_throttled() => 10,
            _ => 100,
        };
        let rc = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, wait) };
        if let Some(hp) = me.upgrade() {
            hp.svc.lock().unwrap().retry_throttled();
        }
        if rc <= 0 {
            continue;
        }
        let Some(hp) = me.upgrade() else { return };
        let mut counter = 0u64;
        let read = |fd: i32, c: &mut u64| unsafe {
            libc::read(
                fd,
                c as *mut u64 as *mut libc::c_void,
                std::mem::size_of::<u64>(),
            )
        };
        if pfds[0].revents & libc::POLLIN != 0 {
            read(hp.wake, &mut counter);
        }
        for (pfd, (_, slot)) in pfds[1..].iter().zip(&bells) {
            if pfd.revents & libc::POLLIN != 0 && read(pfd.fd, &mut counter) == 8 {
                hp.ring(*slot);
            }
        }
    }
}

/// The parts of PCI hotplug that exist before the VM runs: the bus, the ACPI
/// controller on the I/O bus, and the slot the running VM publishes into.
pub struct PciHotWiring {
    pub bus: Arc<PciBus>,
    pub acpi: Arc<AcpiHotplug>,
    pub slot: Arc<PciHotplugSlot>,
    vm_fd: Arc<AtomicI32>,
    /// The VM stays open for as long as the hotplug path can use its fd.
    keep_alive: Mutex<Option<Arc<KvmVm>>>,
    ejected: Mutex<Option<Receiver<u32>>>,
}

impl PciHotWiring {
    /// Put the ECAM window, the BAR aperture and the ACPI controller on `bus`.
    pub fn install(bus: &mut Bus) -> Self {
        let pci = Arc::new(PciBus::new());
        pci.install_host_bridge();
        bus.add_mmio(Arc::new(PciEcam::new(pci.clone())));
        bus.add_mmio(Arc::new(PciMemWindow::new(pci.clone())));
        bus.add_pio(Arc::new(PciConfigPorts::new(pci.clone())));
        let vm_fd = Arc::new(AtomicI32::new(-1));
        let (tx, rx) = mpsc::channel::<u32>();
        let tx = Mutex::new(tx);
        let sci_fd = vm_fd.clone();
        let acpi = AcpiHotplug::new(
            Box::new(move |level| {
                let fd = sci_fd.load(Ordering::SeqCst);
                if fd >= 0 {
                    let _ = KvmVm::irq_line_raw(fd, SCI_GSI as u32, level);
                }
            }),
            Box::new(move |slot| {
                let _ = tx.lock().unwrap().send(slot);
            }),
        );
        bus.add_pio(acpi.clone());
        Self {
            bus: pci,
            acpi,
            slot: Arc::new(PciHotplugSlot::default()),
            vm_fd,
            keep_alive: Mutex::new(None),
            ejected: Mutex::new(Some(rx)),
        }
    }

    /// The VM is running: connect the controller to KVM and publish the handle.
    pub fn start(&self, svc: Arc<Mutex<QueueService>>, vm: Arc<KvmVm>, stop: Arc<AtomicBool>) {
        // Own a private copy of the descriptor: the hotplug path must not depend on
        // anyone else keeping this number open (a stale close would turn every later
        // ioctl into one on whatever fd reuses it).
        let orig = vm.vm_fd;
        let vm_fd = unsafe { libc::fcntl(orig, libc::F_DUPFD_CLOEXEC, 64) };
        let vm_fd = if vm_fd >= 0 { vm_fd } else { orig };
        eprintln!(
            "[hotplug] vm_fd={vm_fd} (orig {orig}) -> {:?}",
            std::fs::read_link(format!("/proc/self/fd/{vm_fd}")).ok()
        );
        self.vm_fd.store(vm_fd, Ordering::SeqCst);
        self.keep_alive.lock().unwrap().replace(vm);
        let Some(rx) = self.ejected.lock().unwrap().take() else {
            return;
        };
        let hp = PciHotplug::start(self.bus.clone(), self.acpi.clone(), svc, vm_fd, rx, stop);
        self.slot.publish(hp);
    }
}

/// Where the VMM thread publishes the hotplug handle.
#[derive(Default)]
pub struct PciHotplugSlot {
    inner: Mutex<Option<Arc<PciHotplug>>>,
}

impl PciHotplugSlot {
    pub fn publish(&self, hp: Arc<PciHotplug>) {
        *self.inner.lock().unwrap_or_else(|e| e.into_inner()) = Some(hp);
    }

    pub fn get(&self) -> Result<Arc<PciHotplug>> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| {
                FluxError::Unsupported(
                    "this VM was not started with PCI hotplug (boot it with pci_hotplug = true and a guest kernel with acpiphp and virtio_pci)"
                        .into(),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unpublished_slot_explains_what_is_missing() {
        let slot = PciHotplugSlot::default();
        let e = slot.get().err().unwrap().to_string();
        assert!(e.contains("pci_hotplug"), "{e}");
        assert!(e.contains("acpiphp"), "{e}");
    }
}
