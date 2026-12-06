// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Firecracker-style virtio-vsock over MMIO (unix host backend).
//!
//! Host apps connect to `uds_path` and send `CONNECT <guest_port>\n`; the
//! device replies `OK <host_port>\n` once the guest accepts, then bridges a
//! raw byte stream. Guest sees AF_VSOCK with `guest_cid`.
//!
//! Host sockets are driven by readiness: the queue worker waits on
//! [`VsockBackend::host_poll_fds`] next to the guest's queue notifies and calls
//! [`poll`] when one fires. Nothing here may depend on a vCPU leaving
//! `KVM_RUN`: an idle guest halts inside the kernel and never does.
//!
//! MVP: host-initiated connections only (guest-agent ping/exec). Guest→host
//! `uds_path_<port>` muxer is deferred.

use crate::devices::virtio_mmio::VirtioState;
use crate::error::Result;
use crate::memory::GuestMemory;
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const VRING_DESC_F_NEXT: u16 = 1;
const VRING_DESC_F_WRITE: u16 = 2;

/// Host CID in virtio-vsock (Linux UAPI).
pub const VSOCK_HOST_CID: u32 = 2;

pub const VSOCK_TYPE_STREAM: u16 = 1;

pub const VSOCK_OP_INVALID: u16 = 0;
pub const VSOCK_OP_REQUEST: u16 = 1;
pub const VSOCK_OP_RESPONSE: u16 = 2;
pub const VSOCK_OP_RST: u16 = 3;
pub const VSOCK_OP_SHUTDOWN: u16 = 4;
pub const VSOCK_OP_RW: u16 = 5;
pub const VSOCK_OP_CREDIT_UPDATE: u16 = 6;
pub const VSOCK_OP_CREDIT_REQUEST: u16 = 7;

/// Default host receive buffer advertised to the guest (Firecracker-scale).
pub const DEFAULT_BUF_ALLOC: u32 = 128 * 1024;

const HDR_LEN: usize = 44;
const MAX_RW_CHUNK: usize = 4096;
/// `VIRTIO_VSOCK_SHUTDOWN_F_SEND`: no more data from us.
const SHUTDOWN_SEND: u32 = 2;
/// Receive and send: the connection is over.
const SHUTDOWN_BOTH: u32 = 3;
/// How long the listener is left out of the poll set after `accept` failed
/// (fd exhaustion, say), so a level-triggered wait cannot spin on it.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VsockHeader {
    pub src_cid: u64,
    pub dst_cid: u64,
    pub src_port: u32,
    pub dst_port: u32,
    pub len: u32,
    pub type_: u16,
    pub op: u16,
    pub flags: u32,
    pub buf_alloc: u32,
    pub fwd_cnt: u32,
}

impl VsockHeader {
    pub fn encode(self) -> [u8; HDR_LEN] {
        let mut b = [0u8; HDR_LEN];
        b[0..8].copy_from_slice(&self.src_cid.to_le_bytes());
        b[8..16].copy_from_slice(&self.dst_cid.to_le_bytes());
        b[16..20].copy_from_slice(&self.src_port.to_le_bytes());
        b[20..24].copy_from_slice(&self.dst_port.to_le_bytes());
        b[24..28].copy_from_slice(&self.len.to_le_bytes());
        b[28..30].copy_from_slice(&self.type_.to_le_bytes());
        b[30..32].copy_from_slice(&self.op.to_le_bytes());
        b[32..36].copy_from_slice(&self.flags.to_le_bytes());
        b[36..40].copy_from_slice(&self.buf_alloc.to_le_bytes());
        b[40..44].copy_from_slice(&self.fwd_cnt.to_le_bytes());
        b
    }

    pub fn decode(raw: &[u8]) -> Option<Self> {
        if raw.len() < HDR_LEN {
            return None;
        }
        Some(Self {
            src_cid: u64::from_le_bytes(raw[0..8].try_into().ok()?),
            dst_cid: u64::from_le_bytes(raw[8..16].try_into().ok()?),
            src_port: u32::from_le_bytes(raw[16..20].try_into().ok()?),
            dst_port: u32::from_le_bytes(raw[20..24].try_into().ok()?),
            len: u32::from_le_bytes(raw[24..28].try_into().ok()?),
            type_: u16::from_le_bytes(raw[28..30].try_into().ok()?),
            op: u16::from_le_bytes(raw[30..32].try_into().ok()?),
            flags: u32::from_le_bytes(raw[32..36].try_into().ok()?),
            buf_alloc: u32::from_le_bytes(raw[36..40].try_into().ok()?),
            fwd_cnt: u32::from_le_bytes(raw[40..44].try_into().ok()?),
        })
    }

    fn ctrl(
        src_cid: u64,
        dst_cid: u64,
        src_port: u32,
        dst_port: u32,
        op: u16,
        buf_alloc: u32,
        fwd_cnt: u32,
    ) -> Self {
        Self {
            src_cid,
            dst_cid,
            src_port,
            dst_port,
            len: 0,
            type_: VSOCK_TYPE_STREAM,
            op,
            flags: 0,
            buf_alloc,
            fwd_cnt,
        }
    }
}

#[derive(Debug)]
struct PendingHost {
    stream: UnixStream,
    buf: Vec<u8>,
}

#[derive(Debug)]
struct Established {
    stream: UnixStream,
    guest_port: u32,
    host_port: u32,
    peer_buf_alloc: u32,
    peer_fwd_cnt: u32,
    /// Bytes we have sent to the guest (for credit accounting).
    tx_cnt: u32,
    /// Bytes we have consumed from the guest (fwd_cnt we advertise).
    rx_cnt: u32,
    /// Guest bytes the host socket has not taken yet. Bounded by the
    /// `buf_alloc` we advertise: `rx_cnt` only advances once they are written.
    to_host: VecDeque<u8>,
    /// The guest is done with the connection; drop it once `to_host` is empty.
    guest_closed: bool,
    /// Host bytes already read (they came behind the `CONNECT` line) that the
    /// guest has not been sent yet. They go ahead of anything still in the
    /// socket.
    from_host: VecDeque<u8>,
    /// The host client shut down its write side. The guest may still reply;
    /// the connection ends when the client closes the socket or the guest does.
    host_eof: bool,
}

impl Established {
    /// Bytes the guest can still take.
    fn credit(&self) -> u32 {
        self.peer_buf_alloc
            .saturating_sub(self.tx_cnt.wrapping_sub(self.peer_fwd_cnt))
    }

    /// Writes as much of `to_host` as the socket takes without blocking and
    /// returns the number of bytes written.
    fn flush_to_host(&mut self) -> std::io::Result<usize> {
        let mut written = 0;
        while !self.to_host.is_empty() {
            match self.stream.write(self.to_host.as_slices().0) {
                Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
                Ok(k) => {
                    self.to_host.drain(..k);
                    written += k;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        self.rx_cnt = self.rx_cnt.wrapping_add(written as u32);
        Ok(written)
    }

    /// Readiness this connection is waiting for on the host side.
    fn poll_events(&self) -> i16 {
        let mut events = 0;
        if !self.guest_closed && !self.host_eof && self.from_host.is_empty() && self.credit() > 0 {
            events |= libc::POLLIN;
        }
        if !self.to_host.is_empty() {
            events |= libc::POLLOUT;
        }
        events
    }
}

/// True once the host client has closed its socket, as opposed to only
/// shutting down its write side. `poll(2)` reports this unasked.
fn hung_up(stream: &UnixStream) -> bool {
    let mut fd = libc::pollfd {
        fd: stream.as_raw_fd(),
        events: 0,
        revents: 0,
    };
    // SAFETY: one valid `pollfd`, no wait.
    let rc = unsafe { libc::poll(&mut fd, 1, 0) };
    rc > 0 && fd.revents & (libc::POLLHUP | libc::POLLERR) != 0
}

#[derive(Debug)]
enum ConnState {
    /// Sent REQUEST to guest; waiting for RESPONSE before OK to host.
    WaitResponse {
        stream: UnixStream,
        guest_port: u32,
        host_port: u32,
        /// Bytes that followed the `CONNECT` line.
        early: Vec<u8>,
    },
    Established(Established),
}

pub struct VsockBackend {
    pub uds_path: PathBuf,
    pub guest_cid: u32,
    inner: Mutex<VsockInner>,
}

struct VsockInner {
    listener: Option<UnixListener>,
    pending_hosts: Vec<PendingHost>,
    conns: HashMap<u32, ConnState>,
    /// Packets waiting to be placed on the guest RX queue.
    rx_q: VecDeque<Vec<u8>>,
    next_host_port: u32,
    host_buf_alloc: u32,
    /// Set after a failed `accept`; see [`ACCEPT_BACKOFF`].
    accept_retry_at: Option<Instant>,
}

fn push_pkt(rx_q: &mut VecDeque<Vec<u8>>, hdr: VsockHeader, payload: &[u8]) {
    let mut pkt = hdr.encode().to_vec();
    pkt.extend_from_slice(payload);
    rx_q.push_back(pkt);
}

impl VsockBackend {
    pub fn new(uds_path: &Path, guest_cid: u32) -> Result<Self> {
        let _ = std::fs::remove_file(uds_path);
        if let Some(parent) = uds_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let listener = {
            let l = UnixListener::bind(uds_path).map_err(|e| {
                crate::error::FluxError::Hypervisor(format!(
                    "vsock uds bind {}: {e}",
                    uds_path.display()
                ))
            })?;
            l.set_nonblocking(true).ok();
            Some(l)
        };
        Ok(Self {
            uds_path: uds_path.to_path_buf(),
            guest_cid: guest_cid.max(3),
            inner: Mutex::new(VsockInner {
                listener,
                pending_hosts: Vec::new(),
                conns: HashMap::new(),
                rx_q: VecDeque::new(),
                next_host_port: 50000,
                host_buf_alloc: DEFAULT_BUF_ALLOC,
                accept_retry_at: None,
            }),
        })
    }

    /// Accept UDS clients, parse CONNECT, enqueue virtio REQUEST packets, and
    /// shuttle host→guest RW for established connections.
    pub fn poll_host(&self) -> u32 {
        let mut inner = self.inner.lock().unwrap();
        let mut work = 0u32;
        work += inner.accept_pending();
        work += inner.drain_connect_lines(self.guest_cid);
        work += inner.poll_established_host_reads(self.guest_cid);
        work
    }

    /// Host descriptors and the `poll(2)` events on which
    /// [`poll_host`](Self::poll_host) has something to do. A connection the
    /// guest has no room for is not read until a credit update arrives on the
    /// TX queue.
    pub fn host_poll_fds(&self) -> Vec<(RawFd, i16)> {
        let mut inner = self.inner.lock().unwrap();
        let mut fds = Vec::new();
        if inner.accept_retry_at.is_some_and(|t| Instant::now() >= t) {
            inner.accept_retry_at = None;
        }
        if inner.accept_retry_at.is_none() {
            fds.extend(
                inner
                    .listener
                    .as_ref()
                    .map(|l| (l.as_raw_fd(), libc::POLLIN)),
            );
        }
        fds.extend(
            inner
                .pending_hosts
                .iter()
                .map(|p| (p.stream.as_raw_fd(), libc::POLLIN)),
        );
        fds.extend(inner.conns.values().filter_map(|c| {
            match c {
                // A half-closed stream is listed even with nothing to ask for:
                // that is how its close is noticed.
                ConnState::Established(est) => Some((est.stream.as_raw_fd(), est.poll_events()))
                    .filter(|&(_, e)| e != 0 || est.host_eof),
                ConnState::WaitResponse { .. } => None,
            }
        }));
        fds
    }
}

impl VsockInner {
    fn accept_pending(&mut self) -> u32 {
        let Some(listener) = self.listener.as_ref() else {
            return 0;
        };
        let mut n = 0u32;
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(true);
                    self.pending_hosts.push(PendingHost {
                        stream,
                        buf: Vec::new(),
                    });
                    n += 1;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => {
                    eprintln!("[vsock] accept err {e}");
                    self.accept_retry_at = Some(Instant::now() + ACCEPT_BACKOFF);
                    break;
                }
            }
        }
        n
    }

    fn drain_connect_lines(&mut self, guest_cid: u32) -> u32 {
        let mut n = 0u32;
        let mut i = 0;
        while i < self.pending_hosts.len() {
            let pending = &mut self.pending_hosts[i];
            let mut tmp = [0u8; 256];
            match pending.stream.read(&mut tmp) {
                Ok(0) => {
                    self.pending_hosts.remove(i);
                    continue;
                }
                Ok(k) => pending.buf.extend_from_slice(&tmp[..k]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    i += 1;
                    continue;
                }
                Err(_) => {
                    self.pending_hosts.remove(i);
                    continue;
                }
            }
            if let Some(nl) = self.pending_hosts[i].buf.iter().position(|&b| b == b'\n') {
                let line = String::from_utf8_lossy(&self.pending_hosts[i].buf[..=nl]).to_string();
                let PendingHost { stream, mut buf } = self.pending_hosts.remove(i);
                let early = buf.split_off(nl + 1);
                if let Some(port) = parse_connect(&line) {
                    let host_port = self.alloc_host_port();
                    let hdr = VsockHeader::ctrl(
                        VSOCK_HOST_CID as u64,
                        guest_cid as u64,
                        host_port,
                        port,
                        VSOCK_OP_REQUEST,
                        self.host_buf_alloc,
                        0,
                    );
                    push_pkt(&mut self.rx_q, hdr, &[]);
                    self.conns.insert(
                        host_port,
                        ConnState::WaitResponse {
                            stream,
                            guest_port: port,
                            host_port,
                            early,
                        },
                    );
                    n += 1;
                }
                continue;
            }
            if self.pending_hosts[i].buf.len() > 128 {
                self.pending_hosts.remove(i);
                continue;
            }
            i += 1;
        }
        n
    }

    fn alloc_host_port(&mut self) -> u32 {
        for _ in 0..10_000 {
            let p = self.next_host_port;
            self.next_host_port = self.next_host_port.wrapping_add(1).max(1024);
            if !self.conns.contains_key(&p) {
                return p;
            }
        }
        self.next_host_port
    }

    fn poll_established_host_reads(&mut self, guest_cid: u32) -> u32 {
        let mut n = 0u32;
        let keys: Vec<u32> = self.conns.keys().copied().collect();
        let host_buf_alloc = self.host_buf_alloc;

        for host_port in keys {
            n += self.flush_conn(guest_cid, host_port);
            n += self.send_buffered(guest_cid, host_port);
            enum Action {
                Shutdown { flags: u32 },
                Rst,
                Rw(Vec<u8>),
                None,
            }

            let (action, gp, rx) = {
                let Some(ConnState::Established(est)) = self.conns.get_mut(&host_port) else {
                    continue;
                };
                if est.guest_closed || !est.from_host.is_empty() {
                    continue;
                }
                let credit = est.credit();
                let action = if est.host_eof {
                    if hung_up(&est.stream) {
                        Action::Shutdown {
                            flags: SHUTDOWN_BOTH,
                        }
                    } else {
                        Action::None
                    }
                } else if credit == 0 {
                    Action::None
                } else {
                    let mut buf = vec![0u8; MAX_RW_CHUNK.min(credit as usize).max(1)];
                    match est.stream.read(&mut buf) {
                        Ok(0) if hung_up(&est.stream) => Action::Shutdown {
                            flags: SHUTDOWN_BOTH,
                        },
                        Ok(0) => {
                            est.host_eof = true;
                            Action::Shutdown {
                                flags: SHUTDOWN_SEND,
                            }
                        }
                        Ok(k) => {
                            buf.truncate(k);
                            Action::Rw(buf)
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Action::None,
                        Err(_) => Action::Rst,
                    }
                };
                (action, est.guest_port, est.rx_cnt)
            };

            let ctrl = |op| {
                VsockHeader::ctrl(
                    VSOCK_HOST_CID as u64,
                    guest_cid as u64,
                    host_port,
                    gp,
                    op,
                    host_buf_alloc,
                    rx,
                )
            };
            match action {
                Action::None => {}
                Action::Shutdown { flags } => {
                    let mut hdr = ctrl(VSOCK_OP_SHUTDOWN);
                    hdr.flags = flags;
                    push_pkt(&mut self.rx_q, hdr, &[]);
                    if flags == SHUTDOWN_BOTH {
                        self.conns.remove(&host_port);
                    }
                    n += 1;
                }
                Action::Rst => {
                    push_pkt(&mut self.rx_q, ctrl(VSOCK_OP_RST), &[]);
                    self.conns.remove(&host_port);
                    n += 1;
                }
                Action::Rw(data) => {
                    self.send_to_guest(guest_cid, host_port, &data);
                    n += 1;
                }
            }
        }
        n
    }

    /// Queues one RW packet; `data` is within the guest's credit.
    fn send_to_guest(&mut self, guest_cid: u32, host_port: u32, data: &[u8]) {
        let host_buf_alloc = self.host_buf_alloc;
        let Some(ConnState::Established(est)) = self.conns.get_mut(&host_port) else {
            return;
        };
        let k = data.len() as u32;
        let mut hdr = VsockHeader::ctrl(
            VSOCK_HOST_CID as u64,
            guest_cid as u64,
            host_port,
            est.guest_port,
            VSOCK_OP_RW,
            host_buf_alloc,
            est.rx_cnt,
        );
        hdr.len = k;
        push_pkt(&mut self.rx_q, hdr, data);
        est.tx_cnt = est.tx_cnt.wrapping_add(k);
        // Ask once, as the stall begins: the stream now leaves the poll set
        // until the guest reports new credit.
        if est.credit() == 0 {
            hdr.op = VSOCK_OP_CREDIT_REQUEST;
            hdr.len = 0;
            push_pkt(&mut self.rx_q, hdr, &[]);
        }
    }

    /// Sends as much of `from_host` as the guest has room for. Nothing on the
    /// host side signals these bytes, so this also runs on new guest credit.
    fn send_buffered(&mut self, guest_cid: u32, host_port: u32) -> u32 {
        let mut n = 0u32;
        loop {
            let Some(ConnState::Established(est)) = self.conns.get_mut(&host_port) else {
                return n;
            };
            let k = est
                .from_host
                .len()
                .min(est.credit() as usize)
                .min(MAX_RW_CHUNK);
            if k == 0 || est.guest_closed {
                return n;
            }
            let data: Vec<u8> = est.from_host.drain(..k).collect();
            self.send_to_guest(guest_cid, host_port, &data);
            n += 1;
        }
    }

    /// Moves buffered guest data into the host socket, returns the credit to
    /// the guest, and retires a connection the guest has already closed.
    fn flush_conn(&mut self, guest_cid: u32, host_port: u32) -> u32 {
        let host_buf_alloc = self.host_buf_alloc;
        let Some(ConnState::Established(est)) = self.conns.get_mut(&host_port) else {
            return 0;
        };
        let result = est.flush_to_host();
        let (gp, rx, closed) = (est.guest_port, est.rx_cnt, est.guest_closed);
        let drained = est.to_host.is_empty();
        let op = match result {
            Err(_) => Some(VSOCK_OP_RST),
            Ok(written) => (written > 0).then_some(VSOCK_OP_CREDIT_UPDATE),
        };
        if result.is_err() || (closed && drained) {
            self.conns.remove(&host_port);
        }
        // A closed connection owes the guest nothing more.
        let Some(op) = op.filter(|_| !closed) else {
            return 0;
        };
        let hdr = VsockHeader::ctrl(
            VSOCK_HOST_CID as u64,
            guest_cid as u64,
            host_port,
            gp,
            op,
            host_buf_alloc,
            rx,
        );
        push_pkt(&mut self.rx_q, hdr, &[]);
        1
    }

    fn handle_guest_packet(&mut self, guest_cid: u32, hdr: VsockHeader, payload: &[u8]) -> u32 {
        let mut n = 0u32;
        let host_buf_alloc = self.host_buf_alloc;

        match hdr.op {
            VSOCK_OP_RESPONSE => {
                if let Some(ConnState::WaitResponse {
                    stream,
                    guest_port,
                    host_port,
                    early,
                }) = self.conns.remove(&hdr.dst_port)
                {
                    let gport = if hdr.src_port != 0 {
                        hdr.src_port
                    } else {
                        guest_port
                    };
                    let ack = format!("OK {host_port}\n");
                    let _ = (&stream).write_all(ack.as_bytes());
                    self.conns.insert(
                        host_port,
                        ConnState::Established(Established {
                            stream,
                            guest_port: gport,
                            host_port,
                            peer_buf_alloc: hdr.buf_alloc.max(1),
                            peer_fwd_cnt: hdr.fwd_cnt,
                            tx_cnt: 0,
                            rx_cnt: 0,
                            to_host: VecDeque::new(),
                            guest_closed: false,
                            from_host: early.into(),
                            host_eof: false,
                        }),
                    );
                    n += 1 + self.send_buffered(guest_cid, host_port);
                }
            }
            VSOCK_OP_RW => {
                let mut overrun = None;
                if let Some(ConnState::Established(est)) = self.conns.get_mut(&hdr.dst_port) {
                    if hdr.buf_alloc > 0 {
                        est.peer_buf_alloc = hdr.buf_alloc;
                    }
                    est.peer_fwd_cnt = hdr.fwd_cnt;
                    if est.to_host.len() + payload.len() > host_buf_alloc as usize {
                        overrun = Some(est.guest_port);
                    } else {
                        est.to_host.extend(payload);
                    }
                }
                if let Some(gp) = overrun {
                    // The guest ignored the credit it was given.
                    self.conns.remove(&hdr.dst_port);
                    let rst = VsockHeader::ctrl(
                        VSOCK_HOST_CID as u64,
                        guest_cid as u64,
                        hdr.dst_port,
                        gp,
                        VSOCK_OP_RST,
                        host_buf_alloc,
                        0,
                    );
                    push_pkt(&mut self.rx_q, rst, &[]);
                    n += 1;
                } else {
                    n += self.flush_conn(guest_cid, hdr.dst_port);
                    n += self.send_buffered(guest_cid, hdr.dst_port);
                }
            }
            VSOCK_OP_CREDIT_UPDATE | VSOCK_OP_CREDIT_REQUEST => {
                let mut reply: Option<(u32, u32, u32)> = None;
                if let Some(ConnState::Established(est)) = self.conns.get_mut(&hdr.dst_port) {
                    if hdr.buf_alloc > 0 {
                        est.peer_buf_alloc = hdr.buf_alloc;
                    }
                    est.peer_fwd_cnt = hdr.fwd_cnt;
                    if hdr.op == VSOCK_OP_CREDIT_REQUEST {
                        reply = Some((est.host_port, est.guest_port, est.rx_cnt));
                    }
                }
                if let Some((hp, gp, rx)) = reply {
                    let upd = VsockHeader::ctrl(
                        VSOCK_HOST_CID as u64,
                        guest_cid as u64,
                        hp,
                        gp,
                        VSOCK_OP_CREDIT_UPDATE,
                        host_buf_alloc,
                        rx,
                    );
                    push_pkt(&mut self.rx_q, upd, &[]);
                    n += 1;
                }
                n += self.send_buffered(guest_cid, hdr.dst_port);
            }
            VSOCK_OP_SHUTDOWN | VSOCK_OP_RST => {
                match self.conns.get_mut(&hdr.dst_port) {
                    // Data the guest sent before closing is still owed to the
                    // host client; `flush_conn` retires the connection.
                    Some(ConnState::Established(est)) if !est.to_host.is_empty() => {
                        est.guest_closed = true;
                    }
                    _ => {
                        self.conns.remove(&hdr.dst_port);
                    }
                }
                if hdr.op == VSOCK_OP_SHUTDOWN {
                    let rst = VsockHeader::ctrl(
                        VSOCK_HOST_CID as u64,
                        guest_cid as u64,
                        hdr.dst_port,
                        hdr.src_port,
                        VSOCK_OP_RST,
                        host_buf_alloc,
                        0,
                    );
                    push_pkt(&mut self.rx_q, rst, &[]);
                    n += 1;
                }
            }
            VSOCK_OP_REQUEST => {
                let rst = VsockHeader::ctrl(
                    VSOCK_HOST_CID as u64,
                    guest_cid as u64,
                    hdr.dst_port,
                    hdr.src_port,
                    VSOCK_OP_RST,
                    host_buf_alloc,
                    0,
                );
                push_pkt(&mut self.rx_q, rst, &[]);
                n += 1;
            }
            _ => {
                let _ = VSOCK_OP_INVALID;
            }
        }
        n
    }
}

fn parse_connect(line: &str) -> Option<u32> {
    let line = line.trim();
    let rest = line
        .strip_prefix("CONNECT ")
        .or_else(|| line.strip_prefix("connect "))?;
    rest.trim().parse().ok()
}

fn used_push(
    mem: &mut GuestMemory,
    used_gpa: u64,
    qnum: u32,
    desc_id: u16,
    written: u32,
) -> Result<()> {
    let idx = mem.read_u16(used_gpa + 2)?;
    let slot = (idx as u32) % qnum;
    let elem = used_gpa + 4 + slot as u64 * 8;
    mem.write_at(elem, &(desc_id as u32).to_le_bytes())?;
    mem.write_at(elem + 4, &written.to_le_bytes())?;
    mem.write_u16(used_gpa + 2, idx.wrapping_add(1))?;
    Ok(())
}

fn gather_tx(mem: &GuestMemory, desc_base: u64, head: u16) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut idx = head;
    for _ in 0..32 {
        let mut raw = [0u8; 16];
        mem.read_at(desc_base + idx as u64 * 16, &mut raw)?;
        let addr = u64::from_le_bytes(raw[0..8].try_into().unwrap());
        let len = u32::from_le_bytes(raw[8..12].try_into().unwrap());
        let flags = u16::from_le_bytes(raw[12..14].try_into().unwrap());
        let next = u16::from_le_bytes(raw[14..16].try_into().unwrap());
        if flags & VRING_DESC_F_WRITE == 0 {
            let mut buf = vec![0u8; len as usize];
            mem.read_at(addr, &mut buf)?;
            out.extend_from_slice(&buf);
        }
        if flags & VRING_DESC_F_NEXT == 0 {
            break;
        }
        idx = next;
    }
    Ok(out)
}

fn inject_rx_packet(mem: &mut GuestMemory, st: &mut VirtioState, pkt: &[u8]) -> Result<bool> {
    let q = &mut st.queues[0];
    if q.ready == 0 || q.num == 0 {
        return Ok(false);
    }
    let avail_idx = mem.read_u16(q.avail + 2)?;
    if q.last_avail == avail_idx {
        return Ok(false);
    }
    let slot = (q.last_avail as u32) % q.num;
    let head = mem.read_u16(q.avail + 4 + slot as u64 * 2)?;

    let mut remaining = pkt;
    let mut idx = head;
    let mut written = 0u32;
    for _ in 0..32 {
        let mut raw = [0u8; 16];
        mem.read_at(q.desc + idx as u64 * 16, &mut raw)?;
        let addr = u64::from_le_bytes(raw[0..8].try_into().unwrap());
        let len = u32::from_le_bytes(raw[8..12].try_into().unwrap()) as usize;
        let flags = u16::from_le_bytes(raw[12..14].try_into().unwrap());
        let next = u16::from_le_bytes(raw[14..16].try_into().unwrap());
        if flags & VRING_DESC_F_WRITE != 0 && len > 0 && !remaining.is_empty() {
            let n = remaining.len().min(len);
            mem.write_at(addr, &remaining[..n])?;
            remaining = &remaining[n..];
            written += n as u32;
        }
        if flags & VRING_DESC_F_NEXT == 0 {
            break;
        }
        idx = next;
    }
    used_push(mem, q.used, q.num, head, written)?;
    q.last_avail = q.last_avail.wrapping_add(1);
    Ok(remaining.is_empty())
}

fn flush_rx(backend: &VsockBackend, mem: &mut GuestMemory, st: &mut VirtioState) -> Result<u32> {
    let mut n = 0u32;
    loop {
        let pkt = {
            let mut inner = backend.inner.lock().unwrap();
            inner.rx_q.pop_front()
        };
        let Some(pkt) = pkt else {
            break;
        };
        match inject_rx_packet(mem, st, &pkt)? {
            true => n += 1,
            false => {
                backend.inner.lock().unwrap().rx_q.push_front(pkt);
                break;
            }
        }
    }
    Ok(n)
}

/// Process TX queue (guest→host) and flush pending RX; call after virtio notify
/// or from the VM poll loop.
pub fn handle_notify(
    mem: &mut GuestMemory,
    st: &mut VirtioState,
    qsel: u32,
    backend: Option<&VsockBackend>,
) -> Result<u32> {
    let mut n = 0u32;
    if let Some(be) = backend {
        n += flush_rx(be, mem, st)?;
    }

    if qsel == 1 {
        let q = &st.queues[1];
        if q.ready != 0 && q.num != 0 {
            // Everything that was available at this kick, at most a ring's
            // worth; anything added later raises another kick.
            for _ in 0..q.num {
                let q = &st.queues[1];
                let avail_idx = mem.read_u16(q.avail + 2)?;
                if q.last_avail == avail_idx {
                    break;
                }
                let slot = (q.last_avail as u32) % q.num;
                let head = mem.read_u16(q.avail + 4 + slot as u64 * 2)?;
                let desc = q.desc;
                let used = q.used;
                let qnum = q.num;
                let pkt = gather_tx(mem, desc, head)?;
                used_push(mem, used, qnum, head, 0)?;
                st.queues[1].last_avail = st.queues[1].last_avail.wrapping_add(1);
                n += 1;
                if let Some(be) = backend {
                    if let Some(hdr) = VsockHeader::decode(&pkt) {
                        let plen = hdr.len.min(pkt.len().saturating_sub(HDR_LEN) as u32) as usize;
                        let payload = if pkt.len() > HDR_LEN {
                            &pkt[HDR_LEN..HDR_LEN + plen]
                        } else {
                            &[]
                        };
                        be.inner
                            .lock()
                            .unwrap()
                            .handle_guest_packet(be.guest_cid, hdr, payload);
                    }
                }
            }
        }
    }

    if let Some(be) = backend {
        n += flush_rx(be, mem, st)?;
    }
    Ok(n)
}

/// Host-side poll: accept CONNECT, enqueue REQUEST/RW, flush into guest RX.
pub fn poll(mem: &mut GuestMemory, st: &mut VirtioState, backend: &VsockBackend) -> Result<u32> {
    let mut n = backend.poll_host();
    n += flush_rx(backend, mem, st)?;
    Ok(n)
}

/// A minimal guest driver over [`GuestMemory`] for device tests.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    const RX_BUF: u64 = 4096 + HDR_LEN as u64;

    struct Ring {
        desc: u64,
        avail: u64,
        used: u64,
        data: u64,
    }

    pub(crate) struct GuestRings {
        num: u16,
        rx: Ring,
        tx: Ring,
        rx_seen: u16,
        tx_sent: u16,
    }

    impl GuestRings {
        /// Lays out RX and TX rings of `num` single-descriptor buffers and
        /// posts every RX buffer. Needs `num <= 16`.
        pub(crate) fn new(mem: &mut GuestMemory, st: &mut VirtioState, num: u16) -> Self {
            let ring = |base: u64| Ring {
                desc: base,
                avail: base + 0x1000,
                used: base + 0x2000,
                data: base + 0x3000,
            };
            let guest = Self {
                num,
                rx: ring(0x10000),
                tx: ring(0x40000),
                rx_seen: 0,
                tx_sent: 0,
            };
            for (qi, r) in [&guest.rx, &guest.tx].into_iter().enumerate() {
                let q = &mut st.queues[qi];
                q.num = num as u32;
                q.ready = 1;
                q.desc = r.desc;
                q.avail = r.avail;
                q.used = r.used;
            }
            for i in 0..num {
                guest.describe(mem, &guest.rx, i, RX_BUF as u32, VRING_DESC_F_WRITE);
                mem.write_u16(guest.rx.avail + 4 + i as u64 * 2, i).unwrap();
            }
            mem.write_u16(guest.rx.avail + 2, num).unwrap();
            guest
        }

        fn describe(&self, mem: &mut GuestMemory, r: &Ring, i: u16, len: u32, flags: u16) {
            let at = r.desc + i as u64 * 16;
            mem.write_at(at, &(r.data + i as u64 * RX_BUF).to_le_bytes())
                .unwrap();
            mem.write_at(at + 8, &len.to_le_bytes()).unwrap();
            mem.write_at(at + 12, &flags.to_le_bytes()).unwrap();
        }

        /// Queues one packet on TX (the caller kicks).
        pub(crate) fn send(&mut self, mem: &mut GuestMemory, hdr: VsockHeader, payload: &[u8]) {
            let slot = self.tx_sent % self.num;
            let mut pkt = hdr.encode().to_vec();
            pkt.extend_from_slice(payload);
            assert!(pkt.len() <= RX_BUF as usize);
            mem.write_at(self.tx.data + slot as u64 * RX_BUF, &pkt)
                .unwrap();
            self.describe(mem, &self.tx, slot, pkt.len() as u32, 0);
            mem.write_u16(self.tx.avail + 4 + slot as u64 * 2, slot)
                .unwrap();
            self.tx_sent = self.tx_sent.wrapping_add(1);
            mem.write_u16(self.tx.avail + 2, self.tx_sent).unwrap();
        }

        /// Takes one packet the device delivered and re-posts its buffer.
        pub(crate) fn recv(&mut self, mem: &mut GuestMemory) -> Option<(VsockHeader, Vec<u8>)> {
            if mem.read_u16(self.rx.used + 2).unwrap() == self.rx_seen {
                return None;
            }
            let slot = self.rx_seen % self.num;
            let mut elem = [0u8; 8];
            mem.read_at(self.rx.used + 4 + slot as u64 * 8, &mut elem)
                .unwrap();
            let id = u32::from_le_bytes(elem[0..4].try_into().unwrap()) as u16;
            let len = u32::from_le_bytes(elem[4..8].try_into().unwrap()) as usize;
            let mut pkt = vec![0u8; len];
            mem.read_at(self.rx.data + id as u64 * RX_BUF, &mut pkt)
                .unwrap();
            self.rx_seen = self.rx_seen.wrapping_add(1);
            let avail = mem.read_u16(self.rx.avail + 2).unwrap();
            mem.write_u16(self.rx.avail + 4 + (avail % self.num) as u64 * 2, id)
                .unwrap();
            mem.write_u16(self.rx.avail + 2, avail.wrapping_add(1))
                .unwrap();
            Some((VsockHeader::decode(&pkt)?, pkt[HDR_LEN..].to_vec()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    #[test]
    fn header_round_trip() {
        let h = VsockHeader {
            src_cid: 2,
            dst_cid: 5,
            src_port: 50001,
            dst_port: 17777,
            len: 3,
            type_: VSOCK_TYPE_STREAM,
            op: VSOCK_OP_RW,
            flags: 0,
            buf_alloc: DEFAULT_BUF_ALLOC,
            fwd_cnt: 9,
        };
        let enc = h.encode();
        assert_eq!(enc.len(), 44);
        let d = VsockHeader::decode(&enc).unwrap();
        assert_eq!(d, h);
    }

    #[test]
    fn parse_connect_line() {
        assert_eq!(parse_connect("CONNECT 17777\n"), Some(17777));
        assert_eq!(parse_connect("connect 9"), Some(9));
        assert!(parse_connect("HELLO 1\n").is_none());
    }

    #[test]
    fn connect_enqueues_request_and_ok_on_response() {
        let dir = tempfile::tempdir().unwrap();
        let uds = dir.path().join("vsock.sock");
        let be = VsockBackend::new(&uds, 5).unwrap();

        let mut client = UnixStream::connect(&uds).unwrap();
        client.set_nonblocking(false).ok();
        client.write_all(b"CONNECT 17777\n").unwrap();

        for _ in 0..50 {
            if be.poll_host() > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        let pkt = {
            let mut inner = be.inner.lock().unwrap();
            inner.rx_q.pop_front().expect("REQUEST enqueued")
        };
        let hdr = VsockHeader::decode(&pkt).unwrap();
        assert_eq!(hdr.op, VSOCK_OP_REQUEST);
        assert_eq!(hdr.dst_port, 17777);
        assert_eq!(hdr.src_cid, VSOCK_HOST_CID as u64);
        assert_eq!(hdr.dst_cid, 5);
        let host_port = hdr.src_port;

        let resp = VsockHeader::ctrl(
            5,
            VSOCK_HOST_CID as u64,
            17777,
            host_port,
            VSOCK_OP_RESPONSE,
            DEFAULT_BUF_ALLOC,
            0,
        );
        be.inner.lock().unwrap().handle_guest_packet(5, resp, &[]);

        client.set_read_timeout(Some(Duration::from_secs(1))).ok();
        let mut buf = [0u8; 64];
        let k = client.read(&mut buf).unwrap();
        let ack = std::str::from_utf8(&buf[..k]).unwrap();
        assert!(ack.starts_with(&format!("OK {host_port}")), "ack={ack:?}");

        client.write_all(b"hi").unwrap();
        for _ in 0..50 {
            if be.poll_host() > 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let rw = be.inner.lock().unwrap().rx_q.pop_front().expect("RW pkt");
        let rh = VsockHeader::decode(&rw).unwrap();
        assert_eq!(rh.op, VSOCK_OP_RW);
        assert_eq!(&rw[44..], b"hi");
    }

    /// Accepts a host connection and completes the handshake as the guest.
    fn establish(be: &VsockBackend, uds: &Path, guest_buf: u32) -> (UnixStream, u32) {
        let mut client = UnixStream::connect(uds).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        client.write_all(b"CONNECT 17777\n").unwrap();
        while be.poll_host() == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        let pkt = be.inner.lock().unwrap().rx_q.pop_front().unwrap();
        let port = VsockHeader::decode(&pkt).unwrap().src_port;
        let resp = guest_hdr(port, VSOCK_OP_RESPONSE, guest_buf, 0);
        be.inner.lock().unwrap().handle_guest_packet(5, resp, &[]);
        let mut ack = vec![0u8; format!("OK {port}\n").len()];
        client.read_exact(&mut ack).unwrap();
        (client, port)
    }

    fn guest_hdr(host_port: u32, op: u16, buf_alloc: u32, len: u32) -> VsockHeader {
        let mut h = VsockHeader::ctrl(5, VSOCK_HOST_CID as u64, 17777, host_port, op, buf_alloc, 0);
        h.len = len;
        h
    }

    fn queued_ops(be: &VsockBackend) -> Vec<(u16, u32)> {
        let mut inner = be.inner.lock().unwrap();
        inner
            .rx_q
            .drain(..)
            .map(|p| {
                let h = VsockHeader::decode(&p).unwrap();
                (h.op, h.fwd_cnt)
            })
            .collect()
    }

    /// A host client that reads slowly must get every byte: the socket filling
    /// up is back-pressure, not a reason to reset the connection.
    #[test]
    fn guest_data_outlives_a_full_host_socket_and_a_guest_close() {
        let dir = tempfile::tempdir().unwrap();
        let uds = dir.path().join("vsock.sock");
        let be = VsockBackend::new(&uds, 5).unwrap();
        let (mut client, port) = establish(&be, &uds, DEFAULT_BUF_ALLOC);

        // Send like a guest does: within the credit the host has returned.
        let chunk = vec![0x5a_u8; 4096];
        let (mut sent, mut credited) = (0u32, 0u32);
        while sent + 4096 - credited <= DEFAULT_BUF_ALLOC {
            let hdr = guest_hdr(port, VSOCK_OP_RW, DEFAULT_BUF_ALLOC, 4096);
            be.inner.lock().unwrap().handle_guest_packet(5, hdr, &chunk);
            sent += 4096;
            for (op, fwd) in queued_ops(&be) {
                assert_eq!(op, VSOCK_OP_CREDIT_UPDATE, "connection was dropped");
                credited = fwd;
            }
        }
        assert!(credited < sent, "the host socket never filled up");
        assert!(be
            .host_poll_fds()
            .iter()
            .any(|&(_, events)| events & libc::POLLOUT != 0));

        let bye = guest_hdr(port, VSOCK_OP_SHUTDOWN, DEFAULT_BUF_ALLOC, 0);
        be.inner.lock().unwrap().handle_guest_packet(5, bye, &[]);

        let reader = std::thread::spawn(move || {
            let mut got = Vec::new();
            client.read_to_end(&mut got).unwrap();
            got
        });
        while be.inner.lock().unwrap().conns.contains_key(&port) {
            be.poll_host();
            std::thread::sleep(Duration::from_millis(1));
        }
        let got = reader.join().unwrap();
        assert_eq!(got.len(), sent as usize);
        assert!(got.iter().all(|&b| b == 0x5a));
    }

    /// A stalled connection asks for credit once and leaves the poll set, so
    /// neither the worker nor the guest spins on it.
    #[test]
    fn stalled_connection_requests_credit_once_and_is_not_polled() {
        let dir = tempfile::tempdir().unwrap();
        let uds = dir.path().join("vsock.sock");
        let be = VsockBackend::new(&uds, 5).unwrap();
        let (mut client, port) = establish(&be, &uds, 4);
        client.write_all(b"12345678").unwrap();
        be.poll_host();
        be.poll_host();
        be.poll_host();
        let ops: Vec<u16> = queued_ops(&be).into_iter().map(|(op, _)| op).collect();
        assert_eq!(ops, [VSOCK_OP_RW, VSOCK_OP_CREDIT_REQUEST]);
        assert_eq!(be.host_poll_fds().len(), 1, "only the listener");

        let mut update = guest_hdr(port, VSOCK_OP_CREDIT_UPDATE, 4, 0);
        update.fwd_cnt = 4;
        be.inner.lock().unwrap().handle_guest_packet(5, update, &[]);
        assert_eq!(be.host_poll_fds().len(), 2);
    }

    /// One kick covers everything on the TX ring, however many RX packets are
    /// flushed in the same pass; a packet left behind has no second kick.
    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "needs guest RAM; GuestMemory::allocate always fails off Linux (stubbed mmap)"
    )]
    fn one_kick_drains_the_whole_tx_ring() {
        let dir = tempfile::tempdir().unwrap();
        let be = VsockBackend::new(&dir.path().join("vsock.sock"), 5).unwrap();
        let mut mem = GuestMemory::allocate(1 << 20).unwrap();
        let mut st = VirtioState::default();
        let mut guest = testing::GuestRings::new(&mut mem, &mut st, 16);
        for _ in 0..80 {
            let hdr = guest_hdr(1, VSOCK_OP_RST, 0, 0);
            push_pkt(&mut be.inner.lock().unwrap().rx_q, hdr, &[]);
        }
        // Make room for all of them to be flushed ahead of the TX pass.
        st.queues[0].num = 128;
        mem.write_u16(st.queues[0].avail + 2, 100).unwrap();
        for _ in 0..16 {
            guest.send(&mut mem, guest_hdr(1, VSOCK_OP_CREDIT_UPDATE, 0, 0), &[]);
        }
        handle_notify(&mut mem, &mut st, 1, Some(&be)).unwrap();
        assert_eq!(st.queues[1].last_avail, 16);
    }

    /// Guest packets queued for RX, with their flags and payload.
    fn queued(be: &VsockBackend) -> Vec<(u16, u32, Vec<u8>)> {
        let mut inner = be.inner.lock().unwrap();
        inner
            .rx_q
            .drain(..)
            .map(|p| {
                let h = VsockHeader::decode(&p).unwrap();
                (h.op, h.flags, p[HDR_LEN..].to_vec())
            })
            .collect()
    }

    fn poll_ready(be: &VsockBackend) -> usize {
        let mut fds: Vec<libc::pollfd> = be
            .host_poll_fds()
            .into_iter()
            .map(|(fd, events)| libc::pollfd {
                fd,
                events,
                revents: 0,
            })
            .collect();
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 0) };
        usize::try_from(rc).unwrap()
    }

    /// A client that sends its request and shuts down its write side is still
    /// owed the reply.
    #[test]
    fn a_half_closed_host_client_still_gets_the_reply() {
        let dir = tempfile::tempdir().unwrap();
        let uds = dir.path().join("vsock.sock");
        let be = VsockBackend::new(&uds, 5).unwrap();
        let (mut client, port) = establish(&be, &uds, DEFAULT_BUF_ALLOC);
        client.write_all(b"request").unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        for _ in 0..4 {
            be.poll_host();
        }
        // The guest is told only that no more data is coming (SEND, 2).
        assert_eq!(
            queued(&be),
            [
                (VSOCK_OP_RW, 0, b"request".to_vec()),
                (VSOCK_OP_SHUTDOWN, 2, vec![]),
            ]
        );
        // Nothing left to do: the worker must not spin on the half-closed socket.
        assert_eq!(poll_ready(&be), 0);

        let hdr = guest_hdr(port, VSOCK_OP_RW, DEFAULT_BUF_ALLOC, 5);
        be.inner
            .lock()
            .unwrap()
            .handle_guest_packet(5, hdr, b"reply");
        let bye = guest_hdr(port, VSOCK_OP_SHUTDOWN, DEFAULT_BUF_ALLOC, 0);
        be.inner.lock().unwrap().handle_guest_packet(5, bye, &[]);
        let mut got = Vec::new();
        client.read_to_end(&mut got).unwrap();
        assert_eq!(got, b"reply");
        assert!(be.inner.lock().unwrap().conns.is_empty());
    }

    /// Closing the whole socket still ends the connection, at once or after a
    /// half-close.
    #[test]
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "relies on Linux poll(2) reporting POLLHUP with no events asked for; macOS reports nothing"
    )]
    fn a_closed_host_client_ends_the_connection() {
        let dir = tempfile::tempdir().unwrap();
        let uds = dir.path().join("vsock.sock");
        let be = VsockBackend::new(&uds, 5).unwrap();

        let (client, _) = establish(&be, &uds, DEFAULT_BUF_ALLOC);
        drop(client);
        be.poll_host();
        assert_eq!(queued(&be), [(VSOCK_OP_SHUTDOWN, 3, vec![])]);
        assert!(be.inner.lock().unwrap().conns.is_empty());

        let (client, _) = establish(&be, &uds, DEFAULT_BUF_ALLOC);
        client.shutdown(std::net::Shutdown::Write).unwrap();
        be.poll_host();
        assert_eq!(queued(&be), [(VSOCK_OP_SHUTDOWN, 2, vec![])]);
        drop(client);
        assert_eq!(poll_ready(&be), 1, "the close must wake the worker");
        be.poll_host();
        assert_eq!(queued(&be), [(VSOCK_OP_SHUTDOWN, 3, vec![])]);
        assert!(be.inner.lock().unwrap().conns.is_empty());
    }

    /// Bytes the client sends in the same write as the CONNECT line belong to
    /// the stream, and reach the guest first and within its credit.
    #[test]
    fn bytes_following_the_connect_line_reach_the_guest() {
        let dir = tempfile::tempdir().unwrap();
        let uds = dir.path().join("vsock.sock");
        let be = VsockBackend::new(&uds, 5).unwrap();
        let mut client = UnixStream::connect(&uds).unwrap();
        client.write_all(b"CONNECT 17777\n0123456789").unwrap();
        while be.poll_host() == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        let pkt = be.inner.lock().unwrap().rx_q.pop_front().unwrap();
        let port = VsockHeader::decode(&pkt).unwrap().src_port;
        client.write_all(b"later").unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();

        // A guest with room for 4 bytes at a time.
        let resp = guest_hdr(port, VSOCK_OP_RESPONSE, 4, 0);
        be.inner.lock().unwrap().handle_guest_packet(5, resp, &[]);
        let (mut got, mut shut) = (Vec::new(), false);
        for _ in 0..32 {
            be.poll_host();
            for (op, _, data) in queued(&be) {
                assert!(data.len() <= 4, "sent past the guest's credit");
                if op == VSOCK_OP_RW {
                    assert!(!shut, "data after the shutdown");
                    got.extend(data);
                }
                shut |= op == VSOCK_OP_SHUTDOWN;
            }
            let mut update = guest_hdr(port, VSOCK_OP_CREDIT_UPDATE, 4, 0);
            update.fwd_cnt = got.len() as u32;
            be.inner.lock().unwrap().handle_guest_packet(5, update, &[]);
        }
        assert_eq!(String::from_utf8_lossy(&got), "0123456789later");
        assert!(shut);
    }
}
