// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Virtio queue servicing off the vCPU threads.
//!
//! Each virtio-mmio `QueueNotify` register is bound to an eventfd with
//! `KVM_IOEVENTFD` (one per device queue, matched on the queue index), the
//! way Firecracker and Cloud Hypervisor do it. A guest notify from *any*
//! vCPU is then completed inside the kernel and wakes this worker thread;
//! no vCPU exits to userspace and no vCPU has to own the device backends.
//! The same thread waits on the host side of the TAP and vsock backends.

use crate::devices::eventfd::{close_eventfd, create_eventfd};
use crate::devices::rate_limiter::RateLimiter;
use crate::devices::virtio_blk::{self, BlockBackend};
use crate::devices::virtio_mmio::VirtioMmio;
use crate::devices::virtio_net;
use crate::devices::virtio_vsock::{self, VsockBackend};
use crate::devices::{virtio_balloon, virtio_rng};
use crate::error::Result;
use crate::kvm::KvmVm;
use crate::memory::GuestMemory;
use crate::tap::Tap;
use crate::vhost::{NetDatapath, VhostNet, VhostPair};

/// Per-notify/per-poll device diagnostics (`[blk] processed ...`, the
/// periodic `[net]` stats line, ...) are opt-in via this env var. They are
/// pure noise on a healthy boot, and each is one independent `eprintln!`
/// call racing the serial device's own per-byte `io::stdout()` lock
/// (`devices/serial.rs`) from a different thread: printed by default, they
/// can land mid-line of the guest's own console output and corrupt any test
/// harness that scrapes the combined stdout+stderr stream (observed:
/// `scripts/test-kvm-topology.sh` losing/garbling a `TOPO_CPUINFO` line).
/// Error paths stay unconditional; they are rare and worth seeing.
fn verbose_io() -> bool {
    static VERBOSE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *VERBOSE.get_or_init(|| std::env::var_os("FLUXVM_VERBOSE_IO").is_some())
}
use std::mem::ManuallyDrop;
use std::sync::atomic::AtomicBool;
#[cfg(target_os = "linux")]
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

/// virtio-mmio register offset of `QueueNotify`.
const QUEUE_NOTIFY_OFFSET: u64 = 0x50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dev {
    Net,
    Blk,
    Vsock,
    Balloon,
    Rng,
    /// Data disk `n` (`/dev/vdb` is 0).
    ExtraBlk(usize),
    /// A hot-added virtio-pci disk in PCI slot `n`.
    Pci(u32),
}

/// Everything the queue handlers touch. Shared behind one mutex so the
/// worker, the vsock host-side poll and snapshot dumps never interleave on
/// the same rings or guest RAM.
/// A hot-added disk: PCI slot, its device, backend and rate limiter.
pub type PciBlk = (u32, Arc<VirtioMmio>, Arc<BlockBackend>, Arc<RateLimiter>);

pub struct QueueService {
    /// Shallow alias of the VM's RAM mapping; never unmapped from here.
    mem: ManuallyDrop<GuestMemory>,
    pub net: Option<Arc<VirtioMmio>>,
    pub blk: Option<Arc<VirtioMmio>>,
    pub blk_backend: Option<Arc<BlockBackend>>,
    pub extra_blk: Vec<(Arc<VirtioMmio>, Arc<BlockBackend>)>,
    /// Disks added while the guest runs, by PCI slot (`pci_hotplug.rs`).
    pub pci_blk: Vec<PciBlk>,
    /// Block devices whose last pass stopped at the rate limiter; the workers
    /// service them again shortly, because the guest will not ring again for a
    /// request it already queued.
    pub throttled: Vec<Dev>,
    pub vsock: Option<Arc<VirtioMmio>>,
    pub vsock_backend: Option<Arc<VsockBackend>>,
    pub balloon: Option<Arc<VirtioMmio>>,
    pub rng: Option<Arc<VirtioMmio>>,
    pub net_limiter: Arc<RateLimiter>,
    pub blk_limiter: Arc<RateLimiter>,
    pub tap: Option<Tap>,
    pub vhost: Option<VhostNet>,
    /// vhost-net instances + TAP queues for queue pairs 1.. (multiqueue).
    pub vhost_pairs: Vec<VhostPair>,
    /// Published datapath status (read by the control API).
    pub datapath: Arc<NetDatapath>,
    /// Configured virtio-net queue pairs (1 unless multiqueue is on).
    net_max_pairs: u32,
    pub net_stats: virtio_net::NetStats,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    rx_scratch: Vec<u8>,
}

// SAFETY: the raw RAM pointer is a process-wide shared mapping that outlives
// the VM run, and every other field is either an `Arc` of a thread-safe
// device or an owned fd wrapper. All access is serialized by the mutex.
unsafe impl Send for QueueService {}

impl QueueService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        mem: &GuestMemory,
        net: Option<Arc<VirtioMmio>>,
        blk: Option<Arc<VirtioMmio>>,
        blk_backend: Option<Arc<BlockBackend>>,
        extra_blk: Vec<(Arc<VirtioMmio>, Arc<BlockBackend>)>,
        vsock: Option<Arc<VirtioMmio>>,
        vsock_backend: Option<Arc<VsockBackend>>,
        balloon: Option<Arc<VirtioMmio>>,
        rng: Option<Arc<VirtioMmio>>,
        net_limiter: Arc<RateLimiter>,
        blk_limiter: Arc<RateLimiter>,
        tap: Option<Tap>,
        vhost: Option<VhostNet>,
        vhost_pairs: Vec<VhostPair>,
        datapath: Arc<NetDatapath>,
    ) -> Self {
        let net_max_pairs = net
            .as_ref()
            .map(|n| u32::from(n.state.lock().unwrap().net_max_pairs).max(1))
            .unwrap_or(1);
        Self {
            mem: ManuallyDrop::new(mem.clone()),
            net,
            blk,
            blk_backend,
            extra_blk,
            pci_blk: Vec::new(),
            throttled: Vec::new(),
            vsock,
            vsock_backend,
            balloon,
            rng,
            net_limiter,
            blk_limiter,
            tap,
            vhost,
            vhost_pairs,
            datapath,
            net_max_pairs,
            net_stats: virtio_net::NetStats::default(),
            rx_scratch: vec![0u8; virtio_net::RX_FRAME_MAX],
        }
    }

    /// Tap fd the worker should poll for guest-bound frames, when the
    /// userspace datapath owns it.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn rx_poll_fd(&self) -> Option<i32> {
        if self.net.is_none() || self.vhost_owns_tap() {
            return None;
        }
        self.tap.as_ref().map(|t| t.fd)
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn vhost_owns_tap(&self) -> bool {
        self.vhost
            .as_ref()
            .map(|v| v.kernel_datapath())
            .unwrap_or(false)
    }

    fn pair_vhost(&self, pair: usize) -> Option<&VhostNet> {
        if pair == 0 {
            self.vhost.as_ref()
        } else {
            self.vhost_pairs.get(pair - 1).map(|p| &p.vhost)
        }
    }

    fn pair_kernel(&self, pair: usize) -> bool {
        self.pair_vhost(pair)
            .map(|v| v.kernel_datapath())
            .unwrap_or(false)
    }

    /// vhost-net owns every configured queue pair.
    fn vhost_all_kernel(&self) -> bool {
        self.vhost.is_some()
            && self.vhost_pairs.len() + 1 == self.net_max_pairs as usize
            && (0..self.net_max_pairs as usize).all(|p| self.pair_kernel(p))
    }

    /// Record and log which datapath is live. A silent fallback to the
    /// userspace pump is the thing this makes visible.
    fn publish_datapath(&self, detail: impl Into<String>) {
        let kernel = self.vhost_all_kernel();
        let pairs = if kernel { self.net_max_pairs } else { 1 };
        self.datapath.set(kernel, pairs, detail);
        eprintln!("[net] datapath {}", self.datapath.summary());
    }

    /// Late-bind the vring GPAs of queue pair `pair` once the guest has marked
    /// both of its queues ready (desc/avail/used set). On failure the whole
    /// device falls back to the userspace pump.
    fn try_program_pair(&mut self, net: &Arc<VirtioMmio>, pair: usize) {
        let lo = pair * 2;
        let qs = {
            let st = net.state.lock().unwrap();
            if (st.num_queues as usize) < lo + 2 {
                return;
            }
            (st.queues[lo..lo + 2].to_vec(), st.driver_features)
        };
        let (qs, driver_features) = qs;
        let ready = qs
            .iter()
            .all(|qq| qq.ready != 0 && qq.num > 0 && qq.desc != 0 && qq.avail != 0 && qq.used != 0);
        let v = if pair == 0 {
            self.vhost.as_mut()
        } else {
            self.vhost_pairs.get_mut(pair - 1).map(|p| &mut p.vhost)
        };
        let Some(v) = v else { return };
        if !v.has_tap() || v.rings_programmed || !ready {
            return;
        }
        let irq_net = net.clone();
        let raise: Arc<dyn Fn() + Send + Sync> = Arc::new(move || irq_net.raise_vring_interrupt());
        match v.program_vrings(
            self.mem.host_ptr(),
            self.mem.len(),
            &qs,
            driver_features,
            raise,
        ) {
            Ok(()) => {
                if verbose_io() {
                    eprintln!("[net] vhost VRING GPA programmed (H3) pair={pair}");
                }
                let detail = if self.vhost_all_kernel() {
                    "vhost-net rings programmed, irq relay running".to_string()
                } else {
                    format!("vhost-net pair {pair} programmed; waiting for the other pairs")
                };
                self.publish_datapath(detail);
            }
            Err(e) => {
                eprintln!(
                    "[net] vhost-net cannot program vrings pair={pair} ({e}); falling back to userspace virtio-net"
                );
                self.vhost = None;
                self.vhost_pairs.clear();
                self.publish_datapath(format!("vhost-net cannot program vrings: {e}"));
            }
        }
    }

    /// Program every queue pair whose rings the guest has set up.
    fn program_pending_vhost(&mut self, net: &Arc<VirtioMmio>) {
        for pair in 0..self.net_max_pairs as usize {
            if self.vhost.is_none() {
                break;
            }
            self.try_program_pair(net, pair);
        }
    }

    /// After a snapshot restore the guest's rings (and `last_avail`) are
    /// already live and the driver will not run setup again, so the late
    /// bind on the first notify may never come for an idle RX queue. Bind
    /// now and kick every queue so vhost picks up buffers posted before the
    /// snapshot. Falls back to the userspace pump exactly like a cold boot.
    pub fn rebind_vhost_after_restore(&mut self) {
        let Some(net) = self.net.clone() else { return };
        // A completion the guest had not been told about when the snapshot was taken would
        // otherwise never be announced; a spurious interrupt is harmless.
        net.raise_vring_interrupt();
        if self.vhost.is_none() {
            eprintln!("[net] restore: no vhost-net to re-bind; userspace pump");
            return;
        }
        self.program_pending_vhost(&net);
        if self.vhost_all_kernel() {
            for pair in 0..self.net_max_pairs as usize {
                for qi in 0..2 {
                    if let Some(v) = self.pair_vhost(pair) {
                        let _ = v.signal_kick(qi);
                    }
                }
            }
            self.publish_datapath("vhost-net re-bound after snapshot restore");
        } else if self.vhost.is_some() {
            self.publish_datapath(
                "snapshot restored; vhost-net binds once the guest rings are ready",
            );
        }
    }

    /// Close vhost-net and then the TAP queues, whoever else still holds the service.
    fn release_net(&mut self) {
        self.vhost = None;
        self.vhost_pairs.clear();
        self.tap = None;
    }

    /// Deliver pending tap frames into guest RX buffers (queue 0).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn net_rx(&mut self) -> Result<virtio_net::RxPump> {
        let (Some(net), Some(tap)) = (self.net.clone(), self.tap.as_ref()) else {
            return Ok(virtio_net::RxPump::NoBuffers);
        };
        if self.vhost_owns_tap() {
            return Ok(virtio_net::RxPump::NoBuffers);
        }
        let mut st = net.state.lock().unwrap();
        if st.queues.is_empty() {
            return Ok(virtio_net::RxPump::NoBuffers);
        }
        let (state, irq) = virtio_net::rx_pump(
            &mut self.mem,
            &mut st,
            tap,
            Some(self.net_limiter.as_ref()),
            &mut self.net_stats,
            &mut self.rx_scratch,
            32,
        )?;
        drop(st);
        if irq {
            net.raise_vring_interrupt();
        }
        Ok(state)
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn net_stats_line(&self) -> String {
        let s = &self.net_stats;
        format!(
            "[net] rx frames={} bytes={} drops(no_buf={} too_small={} invalid={} rate={}) tx frames={}",
            s.rx_frames,
            s.rx_bytes,
            s.rx_no_buffer,
            s.rx_too_small,
            s.rx_invalid,
            s.rx_rate_limited,
            s.tx_frames
        )
    }

    fn device(&self, dev: Dev) -> Option<&Arc<VirtioMmio>> {
        match dev {
            Dev::Net => self.net.as_ref(),
            Dev::Blk => self.blk.as_ref(),
            Dev::Vsock => self.vsock.as_ref(),
            Dev::Balloon => self.balloon.as_ref(),
            Dev::Rng => self.rng.as_ref(),
            Dev::ExtraBlk(i) => self.extra_blk.get(i).map(|(d, _)| d),
            Dev::Pci(slot) => self
                .pci_blk
                .iter()
                .find(|(s, ..)| *s == slot)
                .map(|(_, d, ..)| d),
        }
    }

    /// Start serving a disk the guest hot-added in PCI `slot`.
    pub fn add_pci_blk(
        &mut self,
        slot: u32,
        dev: Arc<VirtioMmio>,
        backend: Arc<BlockBackend>,
        limiter: Arc<RateLimiter>,
    ) {
        self.pci_blk.retain(|(s, ..)| *s != slot);
        self.pci_blk.push((slot, dev, backend, limiter));
    }

    /// Replace the limiter that paces the disk in `slot`. `None` goes back to the
    /// VM's shared block limiter.
    pub fn set_pci_limiter(&mut self, slot: u32, limiter: Option<Arc<RateLimiter>>) -> bool {
        let shared = self.blk_limiter.clone();
        match self.pci_blk.iter_mut().find(|(s, ..)| *s == slot) {
            Some(entry) => {
                entry.3 = limiter.unwrap_or(shared);
                true
            }
            None => false,
        }
    }

    /// Stop serving the disk in `slot`; returns it so the caller can close it.
    pub fn remove_pci_blk(&mut self, slot: u32) -> Option<(Arc<VirtioMmio>, Arc<BlockBackend>)> {
        let i = self.pci_blk.iter().position(|(s, ..)| *s == slot)?;
        let (_, d, b, _) = self.pci_blk.remove(i);
        Some((d, b))
    }

    /// Service one queue of one device after a guest notify.
    pub fn notify(&mut self, dev: Dev, q: u32) {
        match dev {
            Dev::Net => self.notify_net(q),
            Dev::Blk => self.notify_blk(q),
            Dev::Vsock => self.notify_vsock(q),
            Dev::Balloon => self.notify_balloon(q),
            Dev::Rng => self.notify_rng(q),
            Dev::ExtraBlk(i) => self.notify_extra_blk(i, q),
            Dev::Pci(slot) => self.notify_pci_blk(slot, q),
        }
    }

    fn notify_net(&mut self, q: u32) {
        let Some(net) = self.net.clone() else { return };
        // Multiqueue: the control queue follows the data queues.
        if self.net_max_pairs > 1 && q == 2 * self.net_max_pairs {
            self.notify_net_ctrl(&net, q);
            return;
        }
        let pair = (q / 2) as usize;
        // H3: when vhost rings are programmed, kick the kernel datapath
        // instead of the userspace pump.
        if self.pair_kernel(pair) {
            self.kick_vhost(pair, q);
            return;
        }
        // Late-bind VRING GPA once the guest marks the net queues ready
        // (desc/avail/used set).
        self.program_pending_vhost(&net);
        // If programming just succeeded, kick instead of pump.
        if self.pair_kernel(pair) {
            self.kick_vhost(pair, q);
            return;
        }
        // The userspace pump only serves the first queue pair.
        if pair > 0 {
            return;
        }
        let mut st = net.state.lock().unwrap();
        match virtio_net::handle_notify(
            &mut self.mem,
            &mut st,
            self.tap.as_ref(),
            q,
            Some(self.net_limiter.as_ref()),
        ) {
            Ok(n) => {
                drop(st);
                if q == 1 {
                    self.net_stats.tx_frames += n as u64;
                    net.raise_vring_interrupt();
                }
            }
            Err(e) => eprintln!("[net] notify err {e}"),
        }
    }

    /// RX queue 0 kick from the worker. Once vhost-net owns the RX ring the
    /// kick must reach the kernel: vhost stops reading the tap when the guest
    /// runs out of buffers and only resumes on this kick. Returns `false`
    /// when the userspace pump should refill instead.
    pub fn kick_rx_vhost(&mut self) -> bool {
        let Some(net) = self.net.clone() else {
            return false;
        };
        if !self.pair_kernel(0) {
            self.program_pending_vhost(&net);
        }
        if !self.pair_kernel(0) {
            return false;
        }
        self.kick_vhost(0, 0);
        true
    }

    fn kick_vhost(&self, pair: usize, q: u32) {
        if let Some(v) = self.pair_vhost(pair) {
            if let Err(e) = v.signal_kick((q % 2) as usize) {
                eprintln!("[net] vhost kick q={q}: {e}");
            }
        }
    }

    /// virtio-net control queue (multiqueue only): honour
    /// `VIRTIO_NET_CTRL_MQ_VQ_PAIRS_SET`.
    fn notify_net_ctrl(&mut self, net: &Arc<VirtioMmio>, q: u32) {
        // The guest sets its pair count right after probe, usually before any
        // data-queue kick: bind the pairs first so the request can be judged
        // against the real datapath.
        self.program_pending_vhost(net);
        let allow_multi = self.vhost_all_kernel();
        let mut st = net.state.lock().unwrap();
        match virtio_net::handle_ctrl(&mut self.mem, &mut st, q as usize, allow_multi) {
            Ok(n) => {
                let active = st.net_active_pairs;
                drop(st);
                if n > 0 {
                    if verbose_io() {
                        eprintln!("[net] ctrl cmds={n} active_pairs={active}");
                    }
                    net.raise_vring_interrupt();
                }
            }
            Err(e) => eprintln!("[net] ctrl err {e}"),
        }
    }

    fn notify_blk(&mut self, q: u32) {
        let (Some(blk), Some(backend)) = (self.blk.clone(), self.blk_backend.clone()) else {
            return;
        };
        let limiter = self.blk_limiter.clone();
        self.service_blk(Dev::Blk, &blk, &backend, &limiter, q);
    }

    fn notify_extra_blk(&mut self, index: usize, q: u32) {
        let Some((blk, backend)) = self.extra_blk.get(index).cloned() else {
            return;
        };
        let limiter = self.blk_limiter.clone();
        self.service_blk(Dev::ExtraBlk(index), &blk, &backend, &limiter, q);
    }

    fn notify_pci_blk(&mut self, slot: u32, q: u32) {
        let Some((_, blk, backend, limiter)) =
            self.pci_blk.iter().find(|(s, ..)| *s == slot).cloned()
        else {
            return;
        };
        self.service_blk(Dev::Pci(slot), &blk, &backend, &limiter, q);
    }

    /// Service every device the rate limiter held back, again. True if there were any.
    pub fn retry_throttled(&mut self) -> bool {
        let devs = std::mem::take(&mut self.throttled);
        let any = !devs.is_empty();
        for d in devs {
            self.notify(d, 0);
        }
        any
    }

    pub fn has_throttled(&self) -> bool {
        !self.throttled.is_empty()
    }

    fn service_blk(
        &mut self,
        dev: Dev,
        blk: &Arc<VirtioMmio>,
        backend: &Arc<BlockBackend>,
        limiter: &Arc<RateLimiter>,
        q: u32,
    ) {
        let mut st = blk.state.lock().unwrap();
        match virtio_blk::handle_notify(
            &mut self.mem,
            &mut st,
            backend.as_ref(),
            q,
            Some(limiter.as_ref()),
        ) {
            Ok(n) => {
                if verbose_io() {
                    eprintln!("[blk] processed q={q} reqs={n}");
                };
                drop(st);
                blk.raise_vring_interrupt();
                // The pass stops after a batch; the guest will not ring again for
                // requests it already queued, so come back for the rest.
                if n > virtio_blk::NOTIFY_BATCH {
                    limiter.mark_denied();
                }
            }
            Err(e) => eprintln!("[blk] notify err {e}"),
        }
        if limiter.take_denied() && !self.throttled.contains(&dev) {
            self.throttled.push(dev);
        }
    }

    fn notify_vsock(&mut self, q: u32) {
        let Some(vsock) = self.vsock.clone() else {
            return;
        };
        let mut st = vsock.state.lock().unwrap();
        match virtio_vsock::handle_notify(&mut self.mem, &mut st, q, self.vsock_backend.as_deref())
        {
            Ok(n) => {
                if n > 0 && verbose_io() {
                    eprintln!("[vsock] processed q={q} pkts={n}");
                };
                drop(st);
                vsock.raise_vring_interrupt();
            }
            Err(e) => eprintln!("[vsock] notify err {e}"),
        }
    }

    fn notify_balloon(&mut self, q: u32) {
        let Some(balloon) = self.balloon.clone() else {
            return;
        };
        let mut st = balloon.state.lock().unwrap();
        match virtio_balloon::handle_notify(&mut self.mem, &mut st, q) {
            Ok(n) => {
                if n > 0 && verbose_io() {
                    eprintln!("[balloon] q={q} bufs={n}");
                };
                drop(st);
                balloon.raise_vring_interrupt();
            }
            Err(e) => eprintln!("[balloon] notify err {e}"),
        }
    }

    fn notify_rng(&mut self, q: u32) {
        let Some(rng) = self.rng.clone() else { return };
        let mut st = rng.state.lock().unwrap();
        match virtio_rng::handle_notify(&mut self.mem, &mut st, q) {
            Ok(n) => {
                if n > 0 && verbose_io() {
                    eprintln!("[rng] q={q} bufs={n}");
                };
                drop(st);
                rng.raise_vring_interrupt();
            }
            Err(e) => eprintln!("[rng] notify err {e}"),
        }
    }

    /// Host vsock descriptors the worker waits on.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn vsock_poll_fds(&self) -> Vec<(i32, i16)> {
        self.vsock_backend
            .as_ref()
            .map(|be| be.host_poll_fds())
            .unwrap_or_default()
    }

    /// Host-initiated vsock work (accept CONNECT / shuttle RW), run when one
    /// of [`Self::vsock_poll_fds`] is ready.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn vsock_poll(&mut self) {
        let (Some(vsock), Some(be)) = (self.vsock.clone(), self.vsock_backend.clone()) else {
            return;
        };
        let mut st = vsock.state.lock().unwrap();
        match virtio_vsock::poll(&mut self.mem, &mut st, be.as_ref()) {
            Ok(n) if n > 0 => {
                drop(st);
                vsock.raise_vring_interrupt();
            }
            Ok(_) => {}
            Err(e) => eprintln!("[vsock] poll err {e}"),
        }
    }
}

/// One registered `(eventfd, device, queue)` binding.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct Binding {
    fd: i32,
    dev: Dev,
    queue: u32,
}

/// Bind every device queue's `QueueNotify` write to an eventfd and start the
/// worker that drains them. Returns once registration is complete; any
/// registration failure is fatal because without it guest notifies would be
/// silently dropped.
pub fn start(
    kvm: &KvmVm,
    svc: Arc<Mutex<QueueService>>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
) -> Result<Option<JoinHandle<()>>> {
    let mut bindings: Vec<Binding> = Vec::new();
    {
        let s = svc.lock().unwrap();
        let devs = [Dev::Net, Dev::Blk, Dev::Vsock, Dev::Balloon, Dev::Rng]
            .into_iter()
            .chain((0..s.extra_blk.len()).map(Dev::ExtraBlk));
        for dev in devs {
            let Some(d) = s.device(dev) else { continue };
            let queues = d
                .state
                .lock()
                .unwrap()
                .num_queues
                .min(crate::devices::virtio_mmio::MAX_QUEUES as u32);
            for queue in 0..queues {
                let fd = create_eventfd();
                if fd < 0 {
                    for b in &bindings {
                        close_eventfd(b.fd);
                    }
                    return Err(crate::error::FluxError::Hypervisor(
                        "eventfd for queue notify".into(),
                    ));
                }
                if let Err(e) = kvm.register_ioeventfd(d.base() + QUEUE_NOTIFY_OFFSET, queue, fd) {
                    close_eventfd(fd);
                    for b in &bindings {
                        close_eventfd(b.fd);
                    }
                    return Err(e);
                }
                bindings.push(Binding { fd, dev, queue });
            }
        }
    }
    if bindings.is_empty() {
        return Ok(None);
    }
    Ok(Some(std::thread::spawn(move || {
        worker(svc, bindings, stop, paused)
    })))
}

/// Ends the queue worker and releases the network fds when the VM run ends. Without the join
/// the worker could still hold the TAP when an in-place restore opens it again (EBUSY).
pub struct QueueGuard {
    svc: Arc<Mutex<QueueService>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl QueueGuard {
    pub fn new(
        svc: Arc<Mutex<QueueService>>,
        stop: Arc<AtomicBool>,
        worker: Option<JoinHandle<()>>,
    ) -> Self {
        Self { svc, stop, worker }
    }
}

impl Drop for QueueGuard {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.svc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .release_net();
    }
}

#[cfg(target_os = "linux")]
fn worker(
    svc: Arc<Mutex<QueueService>>,
    bindings: Vec<Binding>,
    stop: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
) {
    use crate::devices::virtio_net::RxPump;
    let tap_fd = svc.lock().unwrap().rx_poll_fd();
    let mut pfds: Vec<libc::pollfd> = bindings
        .iter()
        .map(|b| libc::pollfd {
            fd: b.fd,
            events: libc::POLLIN,
            revents: 0,
        })
        .collect();
    let tap_idx = pfds.len();
    if let Some(fd) = tap_fd {
        pfds.push(libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        });
    }
    // Everything past this index is a host vsock socket, rebuilt on each pass
    // as connections come and go.
    let vsock_idx = pfds.len();
    // Level-triggered tap polling stays off while the guest has no RX buffer
    // (or the VM is paused) so a backlog cannot spin this thread; a queue 0
    // kick or the 100 ms tick turns it back on.
    let mut rx_armed = tap_fd.is_some();
    // The tap fd was taken before vhost-net bound; once the kernel owns RX,
    // stop polling it here.
    let mut kernel_rx = false;
    let mut last_stats = String::new();
    let mut last_log = std::time::Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let is_paused = paused.load(Ordering::Relaxed);
        if tap_fd.is_some() {
            pfds[tap_idx].events = if rx_armed && !is_paused && !kernel_rx {
                libc::POLLIN
            } else {
                0
            };
        }
        if tap_fd.is_some() && last_log.elapsed() >= std::time::Duration::from_secs(5) {
            last_log = std::time::Instant::now();
            let line = svc.lock().unwrap().net_stats_line();
            if line != last_stats {
                if verbose_io() {
                    eprintln!("{line}");
                }
                last_stats = line;
            }
        }
        // Left out while paused: guest RAM must not change, and level-triggered
        // sockets that are not drained would spin this thread.
        pfds.truncate(vsock_idx);
        if !is_paused {
            let fds = svc.lock().unwrap().vsock_poll_fds();
            pfds.extend(fds.into_iter().map(|(fd, events)| libc::pollfd {
                fd,
                events,
                revents: 0,
            }));
        }
        let wait = if svc.lock().unwrap().has_throttled() {
            10
        } else {
            100
        };
        let rc = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, wait) };
        if !is_paused {
            svc.lock().unwrap().retry_throttled();
        }
        if rc == 0 {
            rx_armed = tap_fd.is_some();
            continue;
        }
        if rc < 0 {
            continue;
        }
        let mut rx_kick = false;
        for (pfd, b) in pfds.iter_mut().zip(&bindings) {
            if pfd.revents & libc::POLLIN == 0 {
                continue;
            }
            pfd.revents = 0;
            let mut counter = 0u64;
            let n = unsafe {
                libc::read(
                    b.fd,
                    &mut counter as *mut u64 as *mut libc::c_void,
                    std::mem::size_of::<u64>(),
                )
            };
            if n == std::mem::size_of::<u64>() as isize {
                if b.dev == Dev::Net && b.queue == 0 && tap_fd.is_some() {
                    if svc.lock().unwrap().kick_rx_vhost() {
                        kernel_rx = true;
                    } else {
                        rx_kick = true;
                    }
                } else {
                    svc.lock().unwrap().notify(b.dev, b.queue);
                }
            }
        }
        if pfds[vsock_idx..].iter().any(|p| p.revents != 0) {
            let mut svc = svc.lock().unwrap();
            // Re-checked under the lock a snapshot dump holds.
            if !paused.load(Ordering::SeqCst) {
                svc.vsock_poll();
            }
        }
        if tap_fd.is_some() && !kernel_rx {
            let tap_ready = pfds[tap_idx].revents & (libc::POLLIN | libc::POLLERR) != 0;
            pfds[tap_idx].revents = 0;
            if rx_kick {
                rx_armed = true;
            }
            if (tap_ready || rx_kick) && !paused.load(Ordering::Relaxed) {
                loop {
                    let r = svc.lock().unwrap().net_rx();
                    match r {
                        Ok(RxPump::More) if !stop.load(Ordering::Relaxed) => continue,
                        Ok(RxPump::More) | Ok(RxPump::Idle) => break,
                        Ok(RxPump::NoBuffers) => {
                            rx_armed = false;
                            break;
                        }
                        Err(e) => {
                            eprintln!("[net] rx: {e}");
                            rx_armed = false;
                            break;
                        }
                    }
                }
            }
        }
    }
    if verbose_io() {
        eprintln!("{}", svc.lock().unwrap().net_stats_line());
    }
    for b in &bindings {
        close_eventfd(b.fd);
    }
}

#[cfg(not(target_os = "linux"))]
fn worker(
    _svc: Arc<Mutex<QueueService>>,
    bindings: Vec<Binding>,
    _stop: Arc<AtomicBool>,
    _paused: Arc<AtomicBool>,
) {
    for b in &bindings {
        close_eventfd(b.fd);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::devices::eventfd::trigger_eventfd;
    use crate::devices::virtio_vsock::testing::GuestRings;
    use crate::devices::virtio_vsock::{
        VsockHeader, VSOCK_HOST_CID, VSOCK_OP_REQUEST, VSOCK_OP_RESPONSE, VSOCK_OP_RW,
        VSOCK_TYPE_STREAM,
    };
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::time::{Duration, Instant};

    const GUEST_CID: u32 = 5;

    fn wait_for<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(v) = f() {
                return v;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// An idle guest halts inside the kernel, so no vCPU thread ever returns to
    /// userspace. A host client must be served all the same: only the queue
    /// worker runs here.
    #[test]
    fn host_vsock_traffic_is_served_while_every_vcpu_is_idle() {
        let dir = tempfile::tempdir().unwrap();
        let uds = dir.path().join("vsock.sock");
        let mut mem = GuestMemory::allocate(1 << 20).unwrap();
        let vsock = Arc::new(VirtioMmio::vsock(0xfeb0_0400, GUEST_CID, 7));
        let mut guest = GuestRings::new(&mut mem, &mut vsock.state.lock().unwrap(), 16);
        let backend = Arc::new(VsockBackend::new(&uds, GUEST_CID).unwrap());
        let svc = Arc::new(Mutex::new(QueueService::new(
            &mem,
            None,
            None,
            None,
            Vec::new(),
            Some(vsock),
            Some(backend),
            None,
            None,
            Arc::new(RateLimiter::unlimited()),
            Arc::new(RateLimiter::unlimited()),
            None,
            None,
            Vec::new(),
            Arc::new(NetDatapath::default()),
        )));
        let tx_kick = create_eventfd();
        let bindings = vec![Binding {
            fd: tx_kick,
            dev: Dev::Vsock,
            queue: 1,
        }];
        let stop = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let thread = {
            let (stop, paused) = (stop.clone(), paused.clone());
            std::thread::spawn(move || worker(svc, bindings, stop, paused))
        };

        let mut client = UnixStream::connect(&uds).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        client.write_all(b"CONNECT 17777\n").unwrap();
        let (request, _) = wait_for("REQUEST in the guest RX ring", || guest.recv(&mut mem));
        assert_eq!(request.op, VSOCK_OP_REQUEST);

        let response = VsockHeader {
            src_cid: GUEST_CID as u64,
            dst_cid: VSOCK_HOST_CID as u64,
            src_port: 17777,
            dst_port: request.src_port,
            len: 0,
            type_: VSOCK_TYPE_STREAM,
            op: VSOCK_OP_RESPONSE,
            flags: 0,
            buf_alloc: 64 * 1024,
            fwd_cnt: 0,
        };
        guest.send(&mut mem, response, &[]);
        trigger_eventfd(tx_kick);
        let mut ack = [0u8; 64];
        let k = client.read(&mut ack).unwrap();
        assert!(ack[..k].starts_with(b"OK "));

        // The request line arrives later, again with nothing kicking.
        std::thread::sleep(Duration::from_millis(50));
        client.write_all(b"ping\n").unwrap();
        let (rw, payload) = wait_for("RW in the guest RX ring", || guest.recv(&mut mem));
        assert_eq!(rw.op, VSOCK_OP_RW);
        assert_eq!(payload, b"ping\n");

        stop.store(true, Ordering::Relaxed);
        thread.join().unwrap();
    }

    fn idle_service() -> QueueService {
        let mem = GuestMemory::allocate(1 << 20).unwrap();
        QueueService::new(
            &mem,
            None,
            None,
            None,
            Vec::new(),
            None,
            None,
            None,
            None,
            Arc::new(RateLimiter::unlimited()),
            Arc::new(RateLimiter::from_mbit(8)),
            None,
            None,
            Vec::new(),
            Arc::new(NetDatapath::default()),
        )
    }

    #[test]
    fn a_hot_disk_gets_its_own_limiter_or_falls_back_to_the_shared_one() {
        let dir = tempfile::tempdir().unwrap();
        let img = dir.path().join("d.raw");
        std::fs::write(&img, vec![0u8; 4096]).unwrap();
        let backend = BlockBackend::open(&img, false).unwrap();
        let dev = Arc::new(VirtioMmio::block_at(0, 8, false, 16));
        let mut svc = idle_service();
        let shared = svc.blk_limiter.clone();
        svc.add_pci_blk(3, dev, backend, shared.clone());
        assert!(Arc::ptr_eq(&svc.pci_blk[0].3, &shared));

        let own = Arc::new(RateLimiter::from_mbit(80));
        assert!(svc.set_pci_limiter(3, Some(own.clone())));
        assert!(Arc::ptr_eq(&svc.pci_blk[0].3, &own));

        assert!(svc.set_pci_limiter(3, None), "back to the shared limiter");
        assert!(Arc::ptr_eq(&svc.pci_blk[0].3, &shared));
    }

    #[test]
    fn the_guard_joins_the_worker_and_closes_the_tap_despite_other_holders() {
        let mut fds = [0i32; 2];
        // SAFETY: `fds` holds the two descriptors pipe2 writes.
        assert_eq!(
            unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) },
            0
        );
        // A pipe stands in for the TAP: its read end sees EOF once the write end is closed.
        let mut svc = idle_service();
        svc.tap = Some(Tap {
            fd: fds[1],
            name: "test".into(),
        });
        let svc = Arc::new(Mutex::new(svc));
        let hotplug_like_holder = svc.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let worker = {
            let (stop, done) = (stop.clone(), done.clone());
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(2));
                }
                std::thread::sleep(Duration::from_millis(50));
                done.store(true, Ordering::SeqCst);
            })
        };
        let mut byte = 0u8;
        let read = |byte: &mut u8| {
            // SAFETY: a one-byte read into `byte` from the pipe's open read end.
            unsafe { libc::read(fds[0], (byte as *mut u8).cast(), 1) }
        };
        assert_eq!(read(&mut byte), -1, "still open");
        drop(QueueGuard::new(svc, stop, Some(worker)));
        assert!(done.load(Ordering::SeqCst), "the worker was joined");
        assert_eq!(read(&mut byte), 0, "the TAP was closed");
        assert!(hotplug_like_holder.lock().unwrap().tap.is_none());
        // SAFETY: closing the read end this test opened.
        unsafe { libc::close(fds[0]) };
    }

    #[test]
    fn set_pci_limiter_reports_a_slot_nobody_serves() {
        let mut svc = idle_service();
        assert!(!svc.set_pci_limiter(9, None));
        assert!(!svc.set_pci_limiter(9, Some(Arc::new(RateLimiter::unlimited()))));
    }
}
