// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

use crate::boot;
use crate::bus::Bus;
use crate::config::VmConfig;
use crate::console::Console;
use crate::devices::cmos::CmosRtc;
use crate::devices::rate_limiter::RateLimiter;
use crate::devices::serial::{Serial16550, COM1_DATA_PORT};
use crate::devices::virtio_blk::BlockBackend;
use crate::devices::virtio_mmio::{VirtioMmio, MMIO_LEN};
use crate::devices::virtio_net::{self, VirtioNetConfig};
use crate::devices::virtio_vsock::VsockBackend;
use crate::error::{FluxError, Result};
use crate::ffi;
use crate::gdbstub::{self, GdbCmd, GdbControl, GdbSetup};
use crate::jailer::{self, JailerConfig};
use crate::kvm::KvmVm;
use crate::kvm_snap::{self, CpuSnapshot, SnapCmd};
use crate::memory::{self, GuestMemory, GUEST_STACK, KERNEL_LOAD_ADDR, MMIO_WINDOW};
use crate::pause::{ApAcks, KickGuard, PauseHandles, VcpuKick};
use crate::pci::{MsixBar, PciEcam};
use crate::queue_service::{self, QueueService};
use crate::tap::Tap;
use crate::vhost::{NetDatapath, VhostNet, VhostPair};
use std::io;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc::{Receiver, SyncSender},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

/// Virtio-mmio slots (Firecracker-style sequential windows).
pub const MMIO_BLK_WINDOW: u64 = MMIO_WINDOW + MMIO_LEN;
pub const MMIO_VSOCK_WINDOW: u64 = MMIO_WINDOW + MMIO_LEN * 2;
pub const MMIO_BALLOON_WINDOW: u64 = MMIO_WINDOW + MMIO_LEN * 3;
pub const MMIO_RNG_WINDOW: u64 = MMIO_WINDOW + MMIO_LEN * 4;
/// Data disks after the root: windows follow the rng slot, IRQs follow its line.
pub const MAX_EXTRA_DISKS: usize = 8;
const EXTRA_BLK_FIRST_WINDOW: u64 = MMIO_WINDOW + MMIO_LEN * 5;
const EXTRA_BLK_FIRST_IRQ: u32 = 10;
/// ISA lines 10..=15 are the only ones a guest can request for a platform device
/// (GSIs 16 and up are PCI interrupts and have no IRQ descriptor, so
/// `request_irq` fails with -EINVAL). Data disks beyond six share them; virtio-mmio
/// requests its line `IRQF_SHARED` and checks its own interrupt status.
const EXTRA_BLK_IRQ_LINES: u32 = 6;

/// MMIO window and interrupt line of data disk `index` (0 = `/dev/vdb`).
pub fn extra_blk_slot(index: usize) -> (u64, u32) {
    (
        EXTRA_BLK_FIRST_WINDOW + MMIO_LEN * index as u64,
        EXTRA_BLK_FIRST_IRQ + index as u32 % EXTRA_BLK_IRQ_LINES,
    )
}

pub struct VirtualMachine {
    pub cfg: VmConfig,
    pub mem: GuestMemory,
    pub bus: Arc<Bus>,
    pub serial: Arc<Serial16550>,
    pub net: Option<Arc<VirtioMmio>>,
    pub blk: Option<Arc<VirtioMmio>>,
    pub blk_backend: Option<Arc<BlockBackend>>,
    /// Data disks (`/dev/vdb`, ...), in attach order.
    pub extra_blk: Vec<(Arc<VirtioMmio>, Arc<BlockBackend>)>,
    pub vsock: Option<Arc<VirtioMmio>>,
    pub vsock_backend: Option<Arc<VsockBackend>>,
    pub balloon: Option<Arc<VirtioMmio>>,
    pub rng: Option<Arc<VirtioMmio>>,
    pub net_limiter: Arc<RateLimiter>,
    pub blk_limiter: Arc<RateLimiter>,
    pub tap: Option<Tap>,
    pub vhost: Option<VhostNet>,
    /// Extra vhost-net instances (+ TAP queues) for queue pairs 1.. when
    /// multiqueue is on; empty with the default single pair.
    pub vhost_pairs: Vec<VhostPair>,
    /// Which virtio-net datapath is live (reported via the control API).
    pub net_datapath: Arc<NetDatapath>,
    /// ACPI PCI hotplug (`--pci-hotplug`): the bus and controller.
    pub pci_hot: Option<crate::pci_hotplug::PciHotWiring>,
    pub boot_rip: u64,
    pub boot_params_gpa: Option<u64>,
    pub pvh_start_info_gpa: Option<u64>,
    pub firmware_reset: bool,
    pub notes: Vec<String>,
}

impl VirtualMachine {
    pub fn instantiate(cfg: VmConfig) -> Result<Self> {
        cfg.validate()?;
        let mut mem = GuestMemory::allocate(cfg.memory_bytes())?;
        let _cr3 = boot::build_identity_page_tables(&mut mem)?;

        let guest = include_bytes!(concat!(env!("OUT_DIR"), "/netboot.bin"));
        mem.write_at(KERNEL_LOAD_ADDR, guest)?;

        let mut notes = vec![
            format!(
                "embedded netboot guest {} bytes at {:#x}",
                guest.len(),
                KERNEL_LOAD_ADDR
            ),
            "gateway 192.168.100.1  guest 192.168.100.2".into(),
        ];

        let mut bus = Bus::new();
        let serial = Arc::new(Serial16550::com1());
        bus.add_pio(serial.clone());
        bus.add_pio(Arc::new(CmosRtc::new()));

        let mac = VirtioNetConfig::parse_mac(&cfg.mac).unwrap_or([0x02, 0, 0, 0, 0, 2]);
        let net = Arc::new(VirtioMmio::net(MMIO_WINDOW, mac));
        bus.add_mmio(net.clone());

        let tap_name = cfg.tap.clone().unwrap_or_else(|| "flux0".into());
        let tap = match Tap::open(&tap_name, [192, 168, 100, 1]) {
            Ok(t) => {
                notes.push(format!("TAP {} is UP with 192.168.100.1/24", t.name));
                Some(t)
            }
            Err(e) => {
                notes.push(format!(
                    "TAP optional: {e} (gateway still answers ARP/ICMP)"
                ));
                None
            }
        };

        Ok(Self {
            cfg,
            mem,
            bus: Arc::new(bus),
            serial,
            net: Some(net),
            blk: None,
            blk_backend: None,
            extra_blk: Vec::new(),
            vsock: None,
            vsock_backend: None,
            balloon: None,
            rng: None,
            net_limiter: Arc::new(RateLimiter::unlimited()),
            blk_limiter: Arc::new(RateLimiter::unlimited()),
            tap,
            vhost: None,
            vhost_pairs: Vec::new(),
            net_datapath: Arc::new(NetDatapath::default()),
            pci_hot: None,
            boot_rip: KERNEL_LOAD_ADDR,
            boot_params_gpa: None,
            pvh_start_info_gpa: None,
            firmware_reset: false,
            notes,
        })
    }

    /// Boot from an external kernel/initrd (FluxVM `engine=kvm` path).
    pub fn from_boot_config(cfg: VmConfig) -> Result<Self> {
        cfg.validate()?;
        let mut cfg = cfg;
        // Firecracker: advertise every virtio-mmio device on the cmdline.
        let mut mmio_devs = vec![(MMIO_WINDOW, MMIO_LEN, 5u32)];
        if cfg.disk.is_some() {
            mmio_devs.push((MMIO_BLK_WINDOW, MMIO_LEN, 6));
        }
        let mut next_irq = 7u32;
        let mut next_base = MMIO_VSOCK_WINDOW;
        if cfg.vsock_cid.is_some() && cfg.vsock_uds.is_some() {
            mmio_devs.push((next_base, MMIO_LEN, next_irq));
            next_base += MMIO_LEN;
            next_irq += 1;
        }
        if cfg.balloon {
            mmio_devs.push((MMIO_BALLOON_WINDOW, MMIO_LEN, 8));
        }
        if cfg.rng {
            mmio_devs.push((MMIO_RNG_WINDOW, MMIO_LEN, 9));
        }
        for i in 0..cfg.extra_disks.len() {
            let (base, irq) = extra_blk_slot(i);
            mmio_devs.push((base, MMIO_LEN, irq));
        }
        let _ = (next_base, next_irq);
        cfg.cmdline = boot::append_virtio_mmio_cmdline(&cfg.cmdline, &mmio_devs);
        // Distro kernels (Ubuntu) spend a long time probing PCI when the
        // microVM has no real PCI devices. Match Firecracker's default.
        if !cfg.pci
            && !cfg.pci_hotplug
            && !cfg
                .cmdline
                .split_whitespace()
                .any(|t| t.starts_with("pci="))
        {
            if !cfg.cmdline.is_empty() && !cfg.cmdline.ends_with(' ') {
                cfg.cmdline.push(' ');
            }
            cfg.cmdline.push_str("pci=off");
        }
        // H4: reserve `max_cpus` vCPUs at boot (see run_until) but only let
        // Linux auto-online `cpus` of them; the rest sit present-but-offline
        // and the guest brings them up itself via the normal
        // `echo 1 > /sys/devices/system/cpu/cpuN/online` hotplug path —
        // the same native SIPI machinery already used for boot-time SMP.
        if cfg.max_cpus > cfg.cpus
            && !cfg
                .cmdline
                .split_whitespace()
                .any(|t| t.starts_with("maxcpus="))
        {
            if !cfg.cmdline.is_empty() && !cfg.cmdline.ends_with(' ') {
                cfg.cmdline.push(' ');
            }
            cfg.cmdline.push_str(&format!("maxcpus={}", cfg.cpus));
        }

        let mut mem = GuestMemory::allocate(cfg.memory_bytes())?;
        let _cr3 = boot::build_identity_page_tables(&mut mem)?;
        let boot_info = boot::prepare(&mut mem, &cfg)?;
        let mut notes = boot_info.notes;
        if let Err(e) = crate::mptable::write_mptable(&mut mem, cfg.max_cpus) {
            notes.push(format!("mptable write failed: {e}"));
        } else {
            notes.push(format!(
                "MP table at GPA {:#x} (cpus={}, max_cpus={})",
                crate::mptable::MPFLOAT_GPA,
                cfg.cpus,
                cfg.max_cpus
            ));
        }

        let mut bus = Bus::new();
        let serial = Arc::new(Serial16550::com1());
        bus.add_pio(serial.clone());
        bus.add_pio(Arc::new(CmosRtc::new()));
        let pci_hot = cfg
            .pci_hotplug
            .then(|| crate::pci_hotplug::PciHotWiring::install(&mut bus));
        if pci_hot.is_some() {
            notes.push(format!(
                "ACPI PCI hotplug: ECAM at {:#x}, BAR window at {:#x}, controller at port {:#x}",
                memory::PCI_MMCONFIG_START,
                crate::pci_bus::PCI_MEM_START,
                crate::acpi_hotplug::HOTPLUG_PORT
            ));
        }
        if cfg.pci && pci_hot.is_none() {
            bus.add_mmio(Arc::new(PciEcam::new()));
            bus.add_mmio(Arc::new(MsixBar::new()));
            notes.push(format!(
                "PCI ECAM at {:#x} + virtio-net @ 00:01.0 BAR0→{:#x} MSI-X @ +{:#x}",
                memory::PCI_MMCONFIG_START,
                MMIO_WINDOW,
                crate::pci::MSIX_BAR_OFFSET
            ));
        }

        let mac = VirtioNetConfig::parse_mac(&cfg.mac).unwrap_or([0x02, 0, 0, 0, 0, 2]);
        // Multiqueue is opt-in and only meaningful with vhost-net serving the
        // extra pairs; without both, build the plain single-pair device.
        let mut net_pairs = cfg.effective_net_queue_pairs() as u16;
        if net_pairs > 1 && !(cfg.vhost_net_enabled() && cfg.tap.is_some()) {
            notes.push(format!(
                "net-queue-pairs={net_pairs} needs vhost-net and a TAP; using 1 queue pair"
            ));
            net_pairs = 1;
        }
        let net = Arc::new(VirtioMmio::net_mq(MMIO_WINDOW, mac, net_pairs));
        bus.add_mmio(net.clone());

        let (blk, blk_backend) = if let Some(disk) = &cfg.disk {
            let backend = BlockBackend::open(disk, false)?;
            notes.push(format!(
                "virtio-blk {} sectors={} ({})",
                disk.display(),
                backend.capacity_sectors(),
                backend.path.display()
            ));
            let mmio = Arc::new(VirtioMmio::block(
                MMIO_BLK_WINDOW,
                backend.capacity_sectors(),
                backend.read_only,
            ));
            bus.add_mmio(mmio.clone());
            (Some(mmio), Some(backend))
        } else {
            notes.push("no disk — virtio-blk not attached".into());
            (None, None)
        };

        let (vsock, vsock_backend) = match (&cfg.vsock_cid, &cfg.vsock_uds) {
            (Some(cid), Some(uds)) => {
                let backend = VsockBackend::new(uds, *cid)?;
                notes.push(format!("virtio-vsock cid={cid} uds={}", uds.display()));
                let mmio = Arc::new(VirtioMmio::vsock(MMIO_VSOCK_WINDOW, *cid, 7));
                bus.add_mmio(mmio.clone());
                (Some(mmio), Some(Arc::new(backend)))
            }
            (None, None) => (None, None),
            _ => {
                return Err(FluxError::Device {
                    device: "virtio-vsock",
                    msg: "vsock_cid and vsock_uds must be configured together".into(),
                });
            }
        };

        let balloon = if cfg.balloon {
            let mmio = Arc::new(VirtioMmio::balloon(MMIO_BALLOON_WINDOW, 8));
            bus.add_mmio(mmio.clone());
            notes.push("virtio-balloon attached".into());
            Some(mmio)
        } else {
            None
        };

        let rng_dev = if cfg.rng {
            let mmio = Arc::new(VirtioMmio::rng(MMIO_RNG_WINDOW, 9));
            bus.add_mmio(mmio.clone());
            notes.push("virtio-rng attached".into());
            Some(mmio)
        } else {
            None
        };

        let mut extra_blk = Vec::with_capacity(cfg.extra_disks.len());
        for (i, path) in cfg.extra_disks.iter().enumerate() {
            let backend = BlockBackend::open(path, false)?;
            let (base, irq) = extra_blk_slot(i);
            let mmio = Arc::new(VirtioMmio::block_at(
                base,
                backend.capacity_sectors(),
                backend.read_only,
                irq,
            ));
            bus.add_mmio(mmio.clone());
            notes.push(format!(
                "virtio-blk data disk {i} {} sectors={}",
                path.display(),
                backend.capacity_sectors()
            ));
            extra_blk.push((mmio, backend));
        }

        let tap = if let Some(tap_name) = &cfg.tap {
            let tap = Tap::open_with(tap_name, [192, 168, 100, 1], net_pairs > 1)?;
            notes.push(format!("TAP {} attached", tap.name));
            Some(tap)
        } else {
            None
        };

        let net_datapath = Arc::new(NetDatapath::default());
        let mut vhost_pairs: Vec<VhostPair> = Vec::new();
        let vhost = if cfg.vhost_net_enabled() {
            match VhostNet::open() {
                Ok(mut v) => {
                    let mut why_not: Option<String> = None;
                    if let Some(ref tap) = tap {
                        match v.attach_tap(tap.fd, 2) {
                            Ok(()) => {
                                notes.push(
                                    "vhost-net armed with TAP (features, rings, IRQ relay and backend attach once the driver is ready)"
                                        .into(),
                                );
                            }
                            Err(e) => {
                                notes.push(format!(
                                    "vhost-net cannot take the TAP ({e}); using userspace virtio-net"
                                ));
                                why_not = Some(format!("vhost-net bind failed: {e}"));
                            }
                        }
                        // One vhost-net instance + TAP queue per extra pair.
                        for pair in 1..net_pairs {
                            if why_not.is_some() {
                                break;
                            }
                            let bound = tap.attach_queue().and_then(|qtap| {
                                let mut pv = VhostNet::open()?;
                                pv.attach_tap(qtap.fd, 2)?;
                                Ok(VhostPair {
                                    vhost: pv,
                                    tap: qtap,
                                })
                            });
                            match bound {
                                Ok(p) => vhost_pairs.push(p),
                                Err(e) => {
                                    notes.push(format!(
                                        "vhost-net queue pair {pair} cannot bind ({e}); using userspace virtio-net"
                                    ));
                                    why_not =
                                        Some(format!("vhost-net pair {pair} bind failed: {e}"));
                                }
                            }
                        }
                    } else {
                        notes.push(
                            "vhost-net opened (/dev/vhost-net); no TAP to bind — userspace path"
                                .into(),
                        );
                        why_not = Some("no TAP to bind vhost-net to".into());
                    }
                    match why_not {
                        Some(why) => {
                            vhost_pairs.clear();
                            net_datapath.set(false, 1, why);
                            None
                        }
                        None => {
                            net_datapath.set(
                                false,
                                net_pairs as u32,
                                "vhost-net armed; kernel datapath starts once the guest sets up its rings",
                            );
                            Some(v)
                        }
                    }
                }
                Err(e) => {
                    notes.push(format!("vhost-net fallback to userspace TAP: {e}"));
                    net_datapath.set(false, 1, format!("vhost-net unavailable: {e}"));
                    None
                }
            }
        } else {
            let why = if cfg.vhost_net {
                "vhost-net disabled by FLUXVM_VHOST_NET"
            } else {
                "vhost-net disabled by config"
            };
            notes.push(why.into());
            net_datapath.set(false, 1, why);
            None
        };
        eprintln!("[net] datapath {}", net_datapath.summary());

        let net_limiter = Arc::new(RateLimiter::from_mbit(cfg.net_mbit_limit));
        let blk_limiter = Arc::new(RateLimiter::from_mbit(cfg.blk_mbit_limit));

        Ok(Self {
            cfg,
            mem,
            bus: Arc::new(bus),
            serial,
            net: Some(net),
            blk,
            blk_backend,
            extra_blk,
            vsock,
            vsock_backend,
            balloon,
            rng: rng_dev,
            net_limiter,
            blk_limiter,
            tap,
            vhost,
            vhost_pairs,
            net_datapath,
            pci_hot,
            boot_rip: boot_info.entry_rip,
            boot_params_gpa: boot_info.boot_params_gpa,
            pvh_start_info_gpa: boot_info.pvh_start_info_gpa,
            firmware_reset: boot_info.firmware_reset,
            notes,
        })
    }

    pub fn dump(&self) -> String {
        let mut s = format!(
            "FluxVM  cpus={}  ram={} MiB  rip={:#x}\n",
            self.cfg.cpus, self.cfg.memory_mib, self.boot_rip
        );
        for n in &self.notes {
            s.push_str(&format!("  - {n}\n"));
        }
        s.push_str("devices:\n");
        for line in self.bus.inventory() {
            s.push_str(&format!("  {line}\n"));
        }
        s
    }

    pub fn run(self) -> Result<String> {
        self.run_with_gdb(None)
    }

    /// Like `run`, but if `gdb_addr` is set, spawns a minimal read-only
    /// gdbstub (see `gdbstub.rs`) listening there for live inspection of
    /// a hung/misbehaving guest.
    pub fn run_with_gdb(self, gdb_addr: Option<String>) -> Result<String> {
        let gdb: Option<GdbSetup> = gdb_addr.map(|addr| {
            let control = GdbControl::new();
            let (cmd_tx, cmd_rx) = std::sync::mpsc::sync_channel(0);
            let (stop_tx, stop_rx) = std::sync::mpsc::sync_channel(0);
            (addr, control, cmd_tx, cmd_rx, stop_tx, stop_rx)
        });
        // The gdbstub thread needs Arc<KvmVm>/paused before run_until
        // creates them, so spawn it from inside run_until once those
        // exist instead of here.
        self.run_until(
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            None,
            None,
            gdb,
            true,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn run_until(
        mut self,
        stop: Arc<AtomicBool>,
        paused: Arc<AtomicBool>,
        snap_rx: Option<Receiver<SnapCmd>>,
        restore: Option<CpuSnapshot>,
        gdb: Option<GdbSetup>,
        exit_on_boot_marker: bool,
        ready: Option<SyncSender<std::result::Result<(), String>>>,
        pause: Option<PauseHandles>,
    ) -> Result<String> {
        let cr3 = 0x8000u64;
        // H4: create every vCPU up to max_cpus up front (parked, correct
        // final-topology CPUID from the start) so a later hotplug is just
        // the guest onlining an already-registered, already-running AP —
        // see from_boot_config's `maxcpus=` cmdline arg, which keeps Linux
        // from auto-onlining more than `cfg.cpus` of them at boot.
        let num_cpus = self.cfg.max_cpus.max(self.cfg.cpus).max(1);
        let kvm = Arc::new(KvmVm::create(&self.mem, num_cpus)?);
        // Dirty-log baseline for incremental snapshots (FLUXVM_KVM_DIRTY_LOG=1).
        let mut dirty_log_state = kvm_snap::DirtyLogState::default();
        // Firecracker: register_irq(serial.interrupt_evt(), COM1_GSI=4).
        if let Some(fd) = self.serial.interrupt_evt() {
            kvm.register_irqfd(fd, self.serial.irq)?;
        }
        for dev in [&self.net, &self.blk, &self.vsock, &self.balloon, &self.rng]
            .into_iter()
            .flatten()
            .chain(self.extra_blk.iter().map(|(d, _)| d))
        {
            if let Some(fd) = dev.interrupt_evt() {
                kvm.register_irqfd(fd, dev.irq())?;
            }
        }
        // Jailer after kvm/device fds are open (FC order: open resources, then drop privs).
        let mut jail = JailerConfig::from_env();
        if self.cfg.jailer {
            jail.enabled = true;
        }
        jailer::apply(&jail)?;
        let was_restored = restore.is_some();
        if let Some(cpu) = restore {
            kvm_snap::restore_vcpus(&kvm, &cpu)?;
            let targets: Vec<_> = [&self.net, &self.blk, &self.vsock, &self.balloon, &self.rng]
                .into_iter()
                .flatten()
                .chain(self.extra_blk.iter().map(|(d, _)| d))
                .cloned()
                .collect();
            let refs: Vec<_> = targets.iter().collect();
            kvm_snap::restore_virtio(&refs, &cpu.virtio);
            if let Some(net) = &self.net {
                virtio_net::resume_from_used_ring(&self.mem, &mut net.state.lock().unwrap())?;
            }
            eprintln!(
                "[kvm] restored FLUXKVM1 snapshot vcpus={} virtio_devs={} rip={:#x} cr3={:#x}",
                cpu.all_vcpus.len(),
                cpu.virtio.len(),
                cpu.regs.rip,
                cpu.sregs.cr3
            );
        } else if self.firmware_reset {
            kvm.setup_pvh_entry(&mut self.mem, self.boot_rip, 0)?;
            eprintln!(
                "[kvm] firmware reset entry rip={:#x} (32-bit; ACPI reset I/O 0xCF9)",
                self.boot_rip
            );
        } else if let Some(start_info_gpa) = self.pvh_start_info_gpa {
            // PVH: hand the kernel a bare 32-bit entry point and let its
            // own startup_32/startup_64 code build page tables and make
            // the long-mode transition itself (see kvm.rs::setup_pvh_entry
            // for why this sidesteps a whole class of bug our own
            // hand-built identity map + direct long-mode jump can have).
            kvm.setup_pvh_entry(&mut self.mem, self.boot_rip, start_info_gpa)?;
            eprintln!(
                "[kvm] PVH entry rip={:#x} start_info={start_info_gpa:#x}",
                self.boot_rip
            );
        } else {
            let rsi = self.boot_params_gpa.unwrap_or(0);
            kvm.setup_long_mode(&mut self.mem, self.boot_rip, GUEST_STACK, cr3, rsi)?;
            eprintln!(
                "[kvm] long mode rip={:#x} cr3={cr3:#x} rsi={rsi:#x}",
                self.boot_rip
            );
        }

        // Secondary vCPUs (APs). With the in-kernel irqchip already active
        // (KVM_CREATE_IRQCHIP), a freshly created non-BSP vCPU starts
        // KVM_MP_STATE_UNINITIALIZED and just blocks inside KVM_RUN until
        // the guest's own real INIT-SIPI-SIPI sequence arrives -- handled
        // entirely by KVM's in-kernel LAPIC, no userspace SIPI emulation
        // needed here. AP threads service register-level PIO/MMIO traps
        // (bus/serial are already thread-safe for concurrent access);
        // virtio queue notifies are handled by the ioeventfd-fed worker
        // below, not by any vCPU. Threads are intentionally not joined: an idle AP parked
        // in KVM_RUN on HLT only wakes on its own next interrupt, so
        // joining here could block VM teardown indefinitely; each AP
        // notices `stop` on its next wake (or the thread just outlives
        // the VM harmlessly, kept alive by its own Arc<KvmVm> clone).
        // Pause barrier state shared by every vCPU thread. Without a
        // controller (`pause == None`) the kick registry is private and the
        // epoch stays 0, so APs just park while `paused` (gdbstub) is set.
        let kick = pause
            .as_ref()
            .map(|p| p.kick.clone())
            .unwrap_or_else(|| VcpuKick::new(num_cpus as usize));
        let requested_epoch = pause
            .as_ref()
            .map(|p| p.requested.clone())
            .unwrap_or_else(|| Arc::new(AtomicU64::new(0)));
        let ap_acks = ApAcks::new(num_cpus as usize);
        kick.register(0, kvm.vcpus[0].run);
        let _kick_guard = KickGuard(kick.clone());
        let inject = std::env::var("FLUXVM_SERIAL_INJECT").ok();
        let console = Arc::new(Mutex::new(Console::new(inject.is_some())));
        for idx in 1..num_cpus as usize {
            let kvm = kvm.clone();
            let bus = self.bus.clone();
            let ctx = ApCtx {
                stop: stop.clone(),
                paused: paused.clone(),
                requested: requested_epoch.clone(),
                acks: ap_acks.clone(),
                kick: kick.clone(),
                console: console.clone(),
            };
            std::thread::spawn(move || run_ap(idx, &kvm, &bus, &ctx));
        }

        // Virtio queues are serviced by a dedicated worker fed by
        // KVM_IOEVENTFD, so a QueueNotify from any vCPU is handled without
        // a userspace exit. Built after the jailer so the worker inherits
        // the same syscall filter.
        let queue_svc = Arc::new(Mutex::new(QueueService::new(
            &self.mem,
            self.net.clone(),
            self.blk.clone(),
            self.blk_backend.clone(),
            self.extra_blk.clone(),
            self.vsock.clone(),
            self.vsock_backend.clone(),
            self.balloon.clone(),
            self.rng.clone(),
            self.net_limiter.clone(),
            self.blk_limiter.clone(),
            self.tap.take(),
            self.vhost.take(),
            std::mem::take(&mut self.vhost_pairs),
            self.net_datapath.clone(),
        )));
        if was_restored {
            // The restored guest's rings are already live and it will not
            // re-run driver setup: bind vhost-net to them now.
            queue_svc.lock().unwrap().rebind_vhost_after_restore();
        }
        let worker = queue_service::start(&kvm, queue_svc.clone(), stop.clone(), paused.clone())?;
        // Every way out of this function must close the TAP: a restore opens it again at once.
        let _queues = queue_service::QueueGuard::new(queue_svc.clone(), stop.clone(), worker);
        if let Some(hot) = &self.pci_hot {
            hot.start(queue_svc.clone(), kvm.clone(), stop.clone());
            if let Some((snap, files)) = &self.cfg.hot_plug {
                let hp = hot.slot.get()?;
                let find = |n: &str| {
                    files
                        .iter()
                        .find(|p| p.file_name().and_then(|f| f.to_str()) == Some(n))
                        .cloned()
                };
                if was_restored {
                    hp.restore(snap, &find)?;
                } else {
                    // Not a restore: the disks were only taken off the boot-time list, so add them the usual way.
                    for d in &snap.disks {
                        if let Some(path) = find(&d.name) {
                            hp.add_disk(&path, d.read_only, d.mbit_limit)?;
                        }
                    }
                }
            }
        } else if self.cfg.hot_plug.is_some() {
            return Err(FluxError::Unsupported(
                "the snapshot has hot-added disks but this VM was started without pci_hotplug"
                    .into(),
            ));
        }

        let mut gdb_cmd_rx: Option<Receiver<GdbCmd>> = None;
        let mut gdb_stop_tx: Option<std::sync::mpsc::SyncSender<()>> = None;
        let mut gdb_control: Option<Arc<GdbControl>> = None;
        if let Some((addr, control, cmd_tx, cmd_rx, stop_tx, stop_rx)) = gdb {
            gdbstub::spawn(
                addr,
                kvm.clone(),
                control.clone(),
                paused.clone(),
                cmd_tx,
                stop_rx,
            );
            control.record_current_thread();
            gdb_cmd_rx = Some(cmd_rx);
            gdb_stop_tx = Some(stop_tx);
            gdb_control = Some(control);
        }

        let run_secs: u64 = std::env::var("FLUXVM_KVM_RUN_SECS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(3600);
        let deadline = Instant::now() + Duration::from_secs(run_secs);
        let mut exits = 0u64;
        let mut this = self;
        let mut serial_injected = false;
        make_stdin_nonblocking();

        // A control-plane create is successful only after KVM, IRQs, device
        // state, and the guest entry registers have been configured.
        if let Some(tx) = ready {
            let _ = tx.send(Ok(()));
        }

        while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
            while paused.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
                if let Some(p) = &pause {
                    // Publish the quiesce only once every AP has parked
                    // and acknowledged this epoch, not just the BSP.
                    let epoch = p.requested.load(Ordering::SeqCst);
                    if ap_acks.all_aps_acked(epoch) {
                        p.quiesced.store(epoch, Ordering::SeqCst);
                    }
                }
                if let Some(rx) = snap_rx.as_ref() {
                    while let Ok(cmd) = rx.try_recv() {
                        // Wait out any in-flight queue handling so device
                        // state and RAM are consistent for the dump.
                        let _quiesce = queue_svc.lock().unwrap();
                        let virtio: Vec<_> =
                            [&this.net, &this.blk, &this.vsock, &this.balloon, &this.rng]
                                .into_iter()
                                .flatten()
                                .chain(this.extra_blk.iter().map(|(d, _)| d))
                                .filter_map(|d| d.state.lock().ok().map(|s| s.clone()))
                                .collect();
                        // Kernel vhost-net writes RX buffers straight into
                        // guest RAM: invisible to both dirty logs.
                        let untracked = (this.vhost.is_some() || !this.vhost_pairs.is_empty())
                            .then_some("vhost-net");
                        let r = kvm_snap::dump_tracked(
                            &kvm,
                            &this.mem,
                            &cmd.vmstate,
                            &cmd.mem,
                            &virtio,
                            cmd.parent.as_ref(),
                            kvm_snap::DeltaPolicy {
                                enabled: kvm_snap::incremental_enabled(),
                                untracked_writer: untracked,
                            },
                            &mut dirty_log_state,
                        )
                        .map(|_| ())
                        .map_err(|e| e.to_string());
                        let _ = cmd.reply.send(r);
                    }
                }
                if let Some(rx) = gdb_cmd_rx.as_ref() {
                    while let Ok(cmd) = rx.try_recv() {
                        match cmd {
                            GdbCmd::GetRegs(reply) => {
                                let r = kvm.get_regs(0).unwrap_or(unsafe { std::mem::zeroed() });
                                let _ = reply.send(r);
                            }
                            GdbCmd::GetSregs(reply) => {
                                let r = kvm.get_sregs(0).unwrap_or(unsafe { std::mem::zeroed() });
                                eprintln!(
                                    "[gdbstub] cr0={:#x} cr2={:#x} cr3={:#x} cr4={:#x}",
                                    r.cr0, r.cr2, r.cr3, r.cr4
                                );
                                // TEMP: dump the actual e820 table as the
                                // guest kernel parsed it from the zero
                                // page, to check for a discrepancy against
                                // what fill_e820 intended to write.
                                let mut nent = [0u8; 1];
                                let _ = this
                                    .mem
                                    .read_at(memory::BOOT_PARAMS_ADDR + 0x1e8, &mut nent);
                                eprintln!("[diag] e820_entries={}", nent[0]);
                                for i in 0..(nent[0] as u64).min(8) {
                                    let mut ent = [0u8; 20];
                                    let _ = this.mem.read_at(
                                        memory::BOOT_PARAMS_ADDR + 0x2d0 + i * 20,
                                        &mut ent,
                                    );
                                    let addr = u64::from_le_bytes(ent[0..8].try_into().unwrap());
                                    let size = u64::from_le_bytes(ent[8..16].try_into().unwrap());
                                    let typ = u32::from_le_bytes(ent[16..20].try_into().unwrap());
                                    eprintln!(
                                        "[diag] e820[{i}] addr={addr:#x} size={size:#x} end={:#x} type={typ}",
                                        addr + size
                                    );
                                }
                                let _ = reply.send(r);
                            }
                            GdbCmd::ReadMem { addr, len, reply } => {
                                let sregs =
                                    kvm.get_sregs(0).unwrap_or(unsafe { std::mem::zeroed() });
                                let paging_enabled = sregs.cr0 & (1 << 31) != 0;
                                let data = gdbstub::read_guest_mem(
                                    &this.mem,
                                    sregs.cr3,
                                    paging_enabled,
                                    addr,
                                    len,
                                );
                                let _ = reply.send(data);
                            }
                            GdbCmd::SetBreakpoint { addr, reply } => {
                                let cr3 = kvm.get_sregs(0).map(|s| s.cr3).unwrap_or(0);
                                let ok = gdbstub::set_breakpoint(
                                    &mut this.mem,
                                    &kvm,
                                    gdb_control.as_ref().unwrap(),
                                    cr3,
                                    addr,
                                );
                                let _ = reply.send(ok);
                            }
                            GdbCmd::ClearBreakpoint { addr, reply } => {
                                let cr3 = kvm.get_sregs(0).map(|s| s.cr3).unwrap_or(0);
                                let ok = gdbstub::clear_breakpoint(
                                    &mut this.mem,
                                    gdb_control.as_ref().unwrap(),
                                    cr3,
                                    addr,
                                );
                                let _ = reply.send(ok);
                            }
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(2));
                if Instant::now() >= deadline {
                    break;
                }
            }
            if stop.load(Ordering::Relaxed) || Instant::now() >= deadline {
                break;
            }
            // Clear before looking at the console and at `paused`: a marker or
            // a pause that lands after the look re-arms immediate_exit after
            // this clear, so the next KVM_RUN returns at once instead of
            // sleeping in the guest.
            kvm.request_immediate_exit(0, false);
            let (booted, userspace) = {
                let c = console.lock().unwrap();
                (c.booted(), c.userspace())
            };
            // Demo/smoke-test convenience only (CLI `--guest` path via
            // run()/run_with_gdb()): stop as soon as boot visibly reaches
            // one of these milestones, so a quick manual test doesn't have
            // to wait for the full deadline. A real VM launched through the
            // control-plane API (guest.rs) must NOT stop here -- reaching
            // "Run /sbin/init" is the *start* of a long-lived sandbox's
            // life, not a reason to freeze its vCPU forever. Confirmed live:
            // before this guard existed, every control-plane-launched VM's
            // execution silently and permanently halted the instant the
            // guest kernel logged "Run /sbin/init", indistinguishable from
            // a genuine hang from the caller's perspective.
            if exit_on_boot_marker && booted {
                break;
            }
            // Host → guest console: stdin bytes and optional one-shot inject.
            let mut fed = drain_stdin_to_serial(&this.serial);
            if !serial_injected {
                if let Some(payload) = inject.as_ref() {
                    if userspace {
                        this.serial.push_rx(payload.as_bytes());
                        if !payload.ends_with('\n') {
                            this.serial.push_rx(b"\n");
                        }
                        serial_injected = true;
                        fed = true;
                        eprintln!(
                            "[kvm] serial inject {} bytes after userspace",
                            payload.len()
                        );
                    }
                }
            }
            let _ = fed;

            if paused.load(Ordering::SeqCst) {
                continue;
            }
            let reason = kvm.run_once(0)?;
            exits += 1;
            if exits <= 20 {
                eprintln!("[kvm] exit#{exits} reason={reason}");
            }
            match reason {
                ffi::KVM_EXIT_IO => {
                    let (dir, size, port, count, off) = kvm.io_info(0);
                    let n = (size as u32 * count) as usize;
                    if dir == ffi::KVM_EXIT_IO_OUT {
                        let data = kvm.io_data(0, off, n).to_vec();
                        this.bus.pio_write(port, &data)?;
                        if crate::acpi::is_acpi_reset(port, &data) {
                            stop.store(true, Ordering::Relaxed);
                            return Ok("ACPI firmware reset (I/O 0xCF9)".into());
                        }
                        if port == COM1_DATA_PORT {
                            console.lock().unwrap().push(&data);
                        }
                    } else {
                        let mut buf = vec![0u8; n];
                        this.bus.pio_read(port, &mut buf)?;
                        kvm.set_io_data(0, off, &buf);
                    }
                    // Serial IRQ is edge-triggered via KVM_IRQFD (FC/CH), not
                    // re-pulsed on every PIO while still pending.
                }
                ffi::KVM_EXIT_MMIO => {
                    let (addr, data, _len, is_write) = kvm.mmio_info(0);
                    if is_write {
                        let _ = this.bus.mmio_write(addr, &data);
                    } else {
                        let mut buf = data;
                        let _ = this.bus.mmio_read(addr, &mut buf);
                        kvm.mmio_set_data(0, &buf);
                    }
                }
                ffi::KVM_EXIT_HLT => {
                    // BSP HLT ends the VM (as before). An idle AP HLTing
                    // while waiting for its next IPI/timer is normal and
                    // handled separately in run_ap -- it must not reach
                    // this arm since this loop only ever drives vCPU 0.
                    eprintln!("[kvm] HLT after {exits} exits");
                    stop.store(true, Ordering::Relaxed);
                    break;
                }
                ffi::KVM_EXIT_DEBUG => {
                    // A gdbstub software breakpoint (int3) fired. Live-
                    // tested: KVM already reports RIP sitting exactly at
                    // the breakpoint address for a KVM_GUESTDBG_USE_SW_BP
                    // exit (unlike raw hardware int3 semantics, where RIP
                    // would land one byte past it) -- no rewind needed;
                    // an earlier version that subtracted 1 here landed
                    // one byte *before* the intended address instead.
                    //
                    // TEMP: breakpoint is set at exc_page_fault(struct
                    // pt_regs *regs, unsigned long error_code) -- regs is
                    // in rdi, error_code in rsi (System V AMD64 ABI).
                    // pt_regs->ip (the actual faulting instruction, not
                    // exc_page_fault's own entry) is at offset 0x80.
                    // Dumped here directly (bypassing the gdbstub client)
                    // since scripting many rapid `continue`s over the RSP
                    // wire hit a client-side race.
                    if let Ok(regs) = kvm.get_regs(0) {
                        let cr3 = kvm.get_sregs(0).map(|s| s.cr3).unwrap_or(0);
                        let fault_ip = gdbstub::virt_to_phys(&this.mem, cr3, regs.rdi + 0x80)
                            .and_then(|phys| {
                                let mut buf = [0u8; 8];
                                this.mem.read_at(phys, &mut buf).ok()?;
                                Some(u64::from_le_bytes(buf))
                            });
                        eprintln!(
                            "[diag] exc_page_fault regs={:#x} error_code={:#x} fault_ip={:x?}",
                            regs.rdi, regs.rsi, fault_ip
                        );
                    }
                    paused.store(true, Ordering::Relaxed);
                    if let Some(tx) = gdb_stop_tx.as_ref() {
                        // try_send, not send: this is a rendezvous
                        // (capacity-0) channel, and if no gdb client is
                        // currently blocked in a `c` waiting to receive,
                        // a blocking send here would hang this vCPU
                        // thread forever (e.g. the breakpoint re-fires
                        // after a client detaches without clearing it).
                        let _ = tx.try_send(());
                    }
                    continue;
                }
                ffi::KVM_EXIT_SHUTDOWN => {
                    eprintln!("[kvm] shutdown");
                    stop.store(true, Ordering::Relaxed);
                    break;
                }
                ffi::KVM_EXIT_FAIL_ENTRY => {
                    let reason =
                        unsafe { std::ptr::read_unaligned(kvm.vcpus[0].run.add(32) as *const u64) };
                    stop.store(true, Ordering::Relaxed);
                    return Err(FluxError::Hypervisor(format!(
                        "KVM_EXIT_FAIL_ENTRY reason={reason:#x}"
                    )));
                }
                ffi::KVM_EXIT_INTERNAL_ERROR => {
                    stop.store(true, Ordering::Relaxed);
                    return Err(FluxError::Hypervisor("KVM_EXIT_INTERNAL_ERROR".into()));
                }
                ffi::KVM_EXIT_INTR => continue,
                other => {
                    eprintln!("[kvm] exit {other}");
                    if exits > 50_000 {
                        break;
                    }
                }
            }
        }

        // Make sure any AP threads parked in KVM_RUN notice on their next
        // wake, whichever path above (deadline/serial-match/HLT/shutdown)
        // ended the loop.
        stop.store(true, Ordering::Relaxed);

        let serial_log = console.lock().unwrap().log().to_owned();
        eprintln!("[kvm] serial log:\n{serial_log}");
        Ok(serial_log)
    }
}

/// Secondary-vCPU (AP) run loop: register-level PIO/MMIO only. Virtio
/// queue notifies never reach it -- they are bound to eventfds with
/// `KVM_IOEVENTFD` and serviced by the queue worker.
/// Shared state an AP thread needs for stop and the pause barrier.
struct ApCtx {
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    requested: Arc<AtomicU64>,
    acks: Arc<ApAcks>,
    kick: Arc<VcpuKick>,
    console: Arc<Mutex<Console>>,
}

fn run_ap(idx: usize, kvm: &KvmVm, bus: &Bus, ctx: &ApCtx) {
    let stop = &ctx.stop;
    ctx.kick.register(idx, kvm.vcpus[idx].run);
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        // Clear, then re-check `paused` (see the BSP loop): parked in
        // userspace, out of KVM_RUN, is what the acknowledgement asserts.
        kvm.request_immediate_exit(idx, false);
        if ctx.paused.load(Ordering::SeqCst) {
            eprintln!("[kvm] vcpu{idx} paused");
            while ctx.paused.load(Ordering::SeqCst) && !stop.load(Ordering::Relaxed) {
                ctx.acks.ack(idx, ctx.requested.load(Ordering::SeqCst));
                std::thread::sleep(Duration::from_millis(1));
            }
            continue;
        }
        let reason = match kvm.run_once(idx) {
            Ok(r) => r,
            Err(e) => {
                // KVM_RUN fails with EFAULT once the VM's RAM is unmapped at
                // teardown; only report errors from a still-running VM.
                if !stop.load(Ordering::Relaxed) {
                    eprintln!("[kvm] vcpu{idx} run error: {e}");
                }
                return;
            }
        };
        match reason {
            ffi::KVM_EXIT_HLT | ffi::KVM_EXIT_INTR => continue,
            ffi::KVM_EXIT_IO => {
                let (dir, size, port, count, off) = kvm.io_info(idx);
                let n = (size as u32 * count) as usize;
                if dir == ffi::KVM_EXIT_IO_OUT {
                    let data = kvm.io_data(idx, off, n).to_vec();
                    let _ = bus.pio_write(port, &data);
                    if port == COM1_DATA_PORT && ctx.console.lock().unwrap().push(&data) {
                        // The boot CPU acts on markers, and may be halted.
                        ctx.kick.kick(0);
                    }
                } else {
                    let mut buf = vec![0u8; n];
                    let _ = bus.pio_read(port, &mut buf);
                    kvm.set_io_data(idx, off, &buf);
                }
            }
            ffi::KVM_EXIT_MMIO => {
                let (addr, data, _len, is_write) = kvm.mmio_info(idx);
                if is_write {
                    let _ = bus.mmio_write(addr, &data);
                } else {
                    let mut buf = data;
                    let _ = bus.mmio_read(addr, &mut buf);
                    kvm.mmio_set_data(idx, &buf);
                }
            }
            ffi::KVM_EXIT_SHUTDOWN => {
                // Live-observed on an AP that reached real 64-bit kernel
                // code (valid IDT/GDT/CR0-4/EFER at the time of this exit --
                // this is not a bad-initial-state fault): the guest's own
                // reboot=k emergency-restart path, silently, with no serial
                // panic text -- consistent with a fault too early for the
                // exception path itself to be usable yet. RIP/CS here are
                // the last hard evidence available; dumped since AP crashes
                // are otherwise silent.
                let rip = kvm.get_regs(idx).map(|r| r.rip);
                let cs = kvm.get_sregs(idx).map(|s| (s.cs.selector, s.cs.base));
                eprintln!("[kvm] vcpu{idx} shutdown rip={rip:?} cs={cs:?}");
                stop.store(true, Ordering::Relaxed);
                return;
            }
            ffi::KVM_EXIT_FAIL_ENTRY | ffi::KVM_EXIT_INTERNAL_ERROR => {
                eprintln!("[kvm] vcpu{idx} fatal exit reason={reason}");
                stop.store(true, Ordering::Relaxed);
                return;
            }
            // Matches run_until's own BSP-loop handling of an unrecognized
            // exit reason: log and keep going rather than silently drop it.
            other => eprintln!("[kvm] vcpu{idx} unhandled exit reason={other}"),
        }
    }
}

fn make_stdin_nonblocking() {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        let fd = io::stdin().as_raw_fd();
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags >= 0 {
            let _ = unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
        }
    }
}

fn drain_stdin_to_serial(serial: &Serial16550) -> bool {
    use std::io::Read;
    let mut buf = [0u8; 256];
    match io::stdin().lock().read(&mut buf) {
        Ok(0) | Err(_) => false,
        Ok(n) => {
            serial.push_rx(&buf[..n]);
            true
        }
    }
}

#[cfg(test)]
mod extra_disk_tests {
    use super::*;

    #[test]
    fn data_disk_slots_follow_the_rng_slot_without_overlap() {
        let used = [
            (MMIO_WINDOW, 5),
            (MMIO_BLK_WINDOW, 6),
            (MMIO_VSOCK_WINDOW, 7),
            (MMIO_BALLOON_WINDOW, 8),
            (MMIO_RNG_WINDOW, 9),
        ];
        let mut windows: Vec<u64> = used.iter().map(|(b, _)| *b).collect();
        for i in 0..MAX_EXTRA_DISKS {
            let (base, irq) = extra_blk_slot(i);
            assert!(!windows.contains(&base), "disk {i} overlaps another window");
            assert_eq!(base % MMIO_LEN, 0);
            windows.push(base);
            // A guest can only request ISA lines for a platform device.
            assert!((10..=15).contains(&irq), "disk {i} irq {irq}");
        }
        // The first six disks have a line of their own, away from the base devices.
        let own: Vec<u32> = (0..6).map(|i| extra_blk_slot(i).1).collect();
        assert!(own.iter().all(|q| used.iter().all(|(_, u)| u != q)));
        let mut sorted = own.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), 6);
        // Disks seven and eight share lines with the first two.
        assert_eq!(extra_blk_slot(6).1, extra_blk_slot(0).1);
        assert_eq!(extra_blk_slot(7).1, extra_blk_slot(1).1);
        assert_eq!(extra_blk_slot(0), (MMIO_RNG_WINDOW + MMIO_LEN, 10));
    }
}
