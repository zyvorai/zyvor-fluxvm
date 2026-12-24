// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Published ports (`-p`) for native Linux containers (design: `docs/design-native-published-ports.md`).
//!
//! The container keeps its own, empty network namespace. The daemon listens on `HOSTIP:HOST` in the host namespace and, for each
//! connection (TCP) or client address (UDP), opens a socket **inside the container's namespace** and connects it to
//! `127.0.0.1:CONTAINER` there, then copies bytes both ways. Nothing is added to the host's network: no veth, no address, no
//! firewall rule. A socket belongs to the namespace it was created in, whichever thread uses it afterwards, so only the creation
//! happens in the container's namespace, on a one-shot thread that exits there (it never has to come back).
//!
//! Needs `CAP_SYS_ADMIN` in the daemon's own user namespace, i.e. a root daemon. A rootless daemon would have to join the user
//! namespace first, which only a single-threaded process can do; it is refused with that reason.

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    os::fd::{FromRawFd, OwnedFd},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    net::{TcpListener, TcpSocket, TcpStream, UdpSocket},
    sync::Semaphore,
    task::JoinHandle,
};
use uuid::Uuid;

/// The most ports one container may publish.
pub const MAX_PORTS: usize = 32;
/// Concurrent connections per published TCP port; the next one is closed at once.
const MAX_CONNECTIONS_PER_PORT: usize = 256;
/// Client addresses a published UDP port keeps a flow for.
const MAX_UDP_FLOWS: usize = 1024;
const DIAL_TIMEOUT: Duration = Duration::from_secs(5);
/// A UDP flow with no datagram in either direction for this long is dropped.
const UDP_IDLE: Duration = Duration::from_secs(60);
/// How long a container may be down before its ports are released (a restart policy brings it back within a second or two).
const RELEASE_AFTER: Duration = Duration::from_secs(10);

/// One published port: `HOSTIP:HOST` on the host reaches `127.0.0.1:CONTAINER` in the container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PublishedPort {
    pub host_ip: IpAddr,
    pub host: u16,
    pub container: u16,
    #[serde(default)]
    pub udp: bool,
}

impl PublishedPort {
    pub fn proto(&self) -> &'static str {
        if self.udp { "udp" } else { "tcp" }
    }
    fn listen_addr(&self) -> SocketAddr {
        SocketAddr::new(self.host_ip, self.host)
    }
}

/// `[HOSTIP:]HOST:CONTAINER[/tcp|/udp]` or `PORT`. Without a host address the port is published on `127.0.0.1`.
pub fn parse(spec: &str) -> Result<PublishedPort> {
    let p = crate::oci_sandbox::split_port_spec(spec)?;
    Ok(PublishedPort {
        host_ip: p.host_ip.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        host: p.host,
        container: p.guest,
        udp: p.udp,
    })
}

/// All of a request's `ports`, refusing a count over [`MAX_PORTS`] and the same listener twice.
pub fn parse_all(specs: &[String]) -> Result<Vec<PublishedPort>> {
    if specs.len() > MAX_PORTS {
        bail!("at most {MAX_PORTS} published ports per container");
    }
    let mut out: Vec<PublishedPort> = Vec::new();
    for s in specs {
        let p = parse(s)?;
        if out
            .iter()
            .any(|o| o.host == p.host && o.udp == p.udp && o.host_ip == p.host_ip)
        {
            bail!(
                "host port {}/{} is published more than once",
                p.host,
                p.proto()
            );
        }
        out.push(p);
    }
    Ok(out)
}

/// How a published port reaches the container: a socket created in the container's namespace.
pub trait Dialer: Send + Sync + 'static {
    /// A TCP stream connected to `127.0.0.1:port` in the container.
    fn tcp(&self, port: u16) -> Dial<TcpStream>;
    /// A UDP socket connected to `127.0.0.1:port` in the container.
    fn udp(&self, port: u16) -> Dial<UdpSocket>;
}

/// What a [`Dialer`] returns.
pub type Dial<T> = std::pin::Pin<Box<dyn std::future::Future<Output = std::io::Result<T>> + Send>>;

/// The real dialer: enters the namespace of the container's init for the moment a socket is made.
pub struct NetnsDialer {
    pub state_dir: PathBuf,
    /// `fx-<id8>`, which every process of the container has in its cgroup path.
    pub name: String,
}

impl NetnsDialer {
    fn clone_paths(&self) -> NetnsDialer {
        NetnsDialer {
            state_dir: self.state_dir.clone(),
            name: self.name.clone(),
        }
    }

    /// The namespace of the running container's init, never the daemon's own.
    pub(crate) fn target_ns(&self) -> std::io::Result<std::fs::File> {
        use std::os::unix::fs::MetadataExt;
        let state = crate::container_sandbox::state_of(&self.state_dir);
        let err = |m: &str| std::io::Error::new(std::io::ErrorKind::NotConnected, m.to_string());
        let pid = match (state.running, state.pid) {
            (true, Some(pid)) => pid,
            _ => return Err(err("the container is not running")),
        };
        // The pid file outlives the process; a reused pid must not send traffic into some other namespace.
        if !crate::container_sandbox::in_container_cgroup(pid, &self.name) {
            return Err(err("the recorded pid is not in the container's cgroup"));
        }
        let file = std::fs::File::open(format!("/proc/{pid}/ns/net"))?;
        let own = std::fs::metadata("/proc/self/ns/net")?;
        let theirs = file.metadata()?;
        if (own.dev(), own.ino()) == (theirs.dev(), theirs.ino()) {
            return Err(err("the container shares the daemon's network namespace"));
        }
        Ok(file)
    }

    /// A non-blocking socket made inside the container's namespace, by a thread that never returns to the host's.
    async fn socket_in_ns(&self, kind: libc::c_int) -> std::io::Result<OwnedFd> {
        let ns = self.target_ns()?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::Builder::new()
            .name("fluxvm-portdial".into())
            .spawn(move || {
                let _ = tx.send(socket_in_current_thread_ns(ns, kind));
            })?;
        rx.await
            .map_err(|_| std::io::Error::other("the namespace thread died"))?
    }
}

impl Dialer for NetnsDialer {
    fn tcp(&self, port: u16) -> Dial<TcpStream> {
        let me = self.clone_paths();
        Box::pin(async move {
            let fd = me.socket_in_ns(libc::SOCK_STREAM).await?;
            let socket = unsafe { TcpSocket::from_raw_fd(std::os::fd::IntoRawFd::into_raw_fd(fd)) };
            socket
                .connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port))
                .await
        })
    }

    fn udp(&self, port: u16) -> Dial<UdpSocket> {
        let me = self.clone_paths();
        Box::pin(async move {
            let fd = me.socket_in_ns(libc::SOCK_DGRAM).await?;
            let socket = UdpSocket::from_std(std::net::UdpSocket::from(fd))?;
            socket
                .connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port))
                .await?;
            Ok(socket)
        })
    }
}

#[cfg(target_os = "linux")]
fn socket_in_current_thread_ns(ns: std::fs::File, kind: libc::c_int) -> std::io::Result<OwnedFd> {
    use std::os::fd::AsRawFd;
    if unsafe { libc::setns(ns.as_raw_fd(), libc::CLONE_NEWNET) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let fd = unsafe {
        libc::socket(
            libc::AF_INET,
            kind | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg(not(target_os = "linux"))]
fn socket_in_current_thread_ns(_ns: std::fs::File, _kind: libc::c_int) -> std::io::Result<OwnedFd> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "published ports for native containers need Linux",
    ))
}

/// Aborts its task when dropped, so releasing a container's ports closes every listener at once.
struct Task(JoinHandle<()>);

impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct Active {
    ports: Vec<PublishedPort>,
    _tasks: Vec<Task>,
    down_since: Option<Instant>,
}

/// Every container's live listeners. Opening is idempotent; dropping an entry closes its listeners.
#[derive(Default)]
pub struct ContainerPorts {
    active: Mutex<HashMap<Uuid, Active>>,
}

impl ContainerPorts {
    /// Listen for `ports` of container `id`, replacing what it had. All-or-nothing: if one address cannot be bound nothing of this
    /// call stays open, and the error names it. Called before the container is launched, so a port in use fails the start.
    pub async fn ensure(
        &self,
        id: Uuid,
        ports: &[PublishedPort],
        dialer: Arc<dyn Dialer>,
    ) -> Result<()> {
        {
            let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(a) = active.get_mut(&id) {
                if a.ports == ports {
                    a.down_since = None;
                    return Ok(());
                }
            }
            active.remove(&id);
        }
        if ports.is_empty() {
            return Ok(());
        }
        let mut tasks = Vec::new();
        for p in ports {
            let task = if p.udp {
                let sock = UdpSocket::bind(p.listen_addr())
                    .await
                    .with_context(|| cannot_publish(p))?;
                tokio::spawn(udp_proxy(Arc::new(sock), dialer.clone(), p.container))
            } else {
                let listener = TcpListener::bind(p.listen_addr())
                    .await
                    .with_context(|| cannot_publish(p))?;
                tokio::spawn(tcp_proxy(listener, dialer.clone(), p.container))
            };
            tasks.push(Task(task));
        }
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                id,
                Active {
                    ports: ports.to_vec(),
                    _tasks: tasks,
                    down_since: None,
                },
            );
        Ok(())
    }

    /// Close every listener of container `id`.
    pub fn release(&self, id: Uuid) {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
    }

    /// The containers with listeners open now.
    pub fn open(&self) -> Vec<Uuid> {
        self.active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .copied()
            .collect()
    }

    /// Note that `id` is down; its listeners are closed once it has been down for [`RELEASE_AFTER`]. Returns whether they were.
    pub fn note_down(&self, id: Uuid) -> bool {
        self.note_down_at(id, Instant::now())
    }

    fn note_down_at(&self, id: Uuid, now: Instant) -> bool {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        let Some(a) = active.get_mut(&id) else {
            return false;
        };
        let since = *a.down_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= RELEASE_AFTER {
            active.remove(&id);
            return true;
        }
        false
    }
}

fn cannot_publish(p: &PublishedPort) -> String {
    format!(
        "cannot publish {}:{}/{}: the address is in use or not permitted on this host",
        p.host_ip,
        p.host,
        p.proto()
    )
}

async fn tcp_proxy(listener: TcpListener, dialer: Arc<dyn Dialer>, container: u16) {
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS_PER_PORT));
    // Connections belong to this task: releasing the port (aborting it) drops the set, which closes them all.
    let mut conns = tokio::task::JoinSet::new();
    loop {
        while conns.try_join_next().is_some() {}
        let Ok((client, _)) = listener.accept().await else {
            // a transient accept failure (out of descriptors) must not spin
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            continue; // over the cap: dropping `client` closes it
        };
        let dialer = dialer.clone();
        conns.spawn(async move {
            let _permit = permit;
            let mut client = client;
            let upstream = tokio::time::timeout(DIAL_TIMEOUT, dialer.tcp(container)).await;
            let mut upstream = match upstream {
                Ok(Ok(s)) => s,
                Ok(Err(e)) => {
                    tracing::debug!(port = container, error = %e, "published port: the container did not accept");
                    return;
                }
                Err(_) => {
                    tracing::debug!(
                        port = container,
                        "published port: connecting to the container timed out"
                    );
                    return;
                }
            };
            let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
        });
    }
}

struct Flow {
    up: Arc<UdpSocket>,
    last: Arc<AtomicU64>,
}

fn now_secs(origin: Instant) -> u64 {
    origin.elapsed().as_secs()
}

async fn udp_proxy(sock: Arc<UdpSocket>, dialer: Arc<dyn Dialer>, container: u16) {
    let origin = Instant::now();
    let flows: Arc<Mutex<HashMap<SocketAddr, Flow>>> = Arc::default();
    // The per-client reply tasks hold the listening socket, so they must go when this task does, or the port stays bound.
    let mut replies = tokio::task::JoinSet::new();
    let mut buf = vec![0u8; 65_535];
    loop {
        while replies.try_join_next().is_some() {}
        let Ok((n, client)) = sock.recv_from(&mut buf).await else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let existing = {
            let map = flows.lock().unwrap_or_else(|e| e.into_inner());
            map.get(&client).map(|f| (f.up.clone(), f.last.clone()))
        };
        let (up, last) = match existing {
            Some(f) => f,
            None => {
                if flows.lock().unwrap_or_else(|e| e.into_inner()).len() >= MAX_UDP_FLOWS {
                    continue;
                }
                let up = match tokio::time::timeout(DIAL_TIMEOUT, dialer.udp(container)).await {
                    Ok(Ok(s)) => Arc::new(s),
                    _ => continue,
                };
                let last = Arc::new(AtomicU64::new(now_secs(origin)));
                flows.lock().unwrap_or_else(|e| e.into_inner()).insert(
                    client,
                    Flow {
                        up: up.clone(),
                        last: last.clone(),
                    },
                );
                // container -> client, until the flow has been idle for UDP_IDLE
                let (sock, flows, up2, last2) =
                    (sock.clone(), flows.clone(), up.clone(), last.clone());
                replies.spawn(async move {
                    let mut reply = vec![0u8; 65_535];
                    loop {
                        match tokio::time::timeout(UDP_IDLE, up2.recv(&mut reply)).await {
                            Ok(Ok(n)) => {
                                last2.store(now_secs(origin), Ordering::Relaxed);
                                let _ = sock.send_to(&reply[..n], client).await;
                            }
                            Ok(Err(_)) => break,
                            Err(_) => {
                                let idle =
                                    now_secs(origin).saturating_sub(last2.load(Ordering::Relaxed));
                                if idle >= UDP_IDLE.as_secs() {
                                    break;
                                }
                            }
                        }
                    }
                    flows
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&client);
                });
                (up, last)
            }
        };
        last.store(now_secs(origin), Ordering::Relaxed);
        let _ = up.send(&buf[..n]).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Dials loopback in the test's own namespace: what the real dialer does, minus the namespace.
    struct HostLoopback;

    impl Dialer for HostLoopback {
        fn tcp(&self, port: u16) -> Dial<TcpStream> {
            Box::pin(async move { TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await })
        }
        fn udp(&self, port: u16) -> Dial<UdpSocket> {
            Box::pin(async move {
                let s = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await?;
                s.connect((Ipv4Addr::LOCALHOST, port)).await?;
                Ok(s)
            })
        }
    }

    fn free_tcp() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }
    fn free_udp() -> u16 {
        std::net::UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }
    fn port(host: u16, container: u16, udp: bool) -> PublishedPort {
        PublishedPort {
            host_ip: Ipv4Addr::LOCALHOST.into(),
            host,
            container,
            udp,
        }
    }

    #[test]
    fn specs_default_to_loopback_and_take_a_host_address() {
        let p = parse("8080:80").unwrap();
        assert_eq!(
            (p.host_ip, p.host, p.container, p.udp),
            (Ipv4Addr::LOCALHOST.into(), 8080, 80, false)
        );
        let p = parse("0.0.0.0:53:5353/udp").unwrap();
        assert_eq!(
            (p.host_ip, p.host, p.container, p.udp),
            (Ipv4Addr::UNSPECIFIED.into(), 53, 5353, true)
        );
        let p = parse("[::1]:8080:80/TCP").unwrap();
        assert_eq!(
            (p.host_ip.to_string(), p.host, p.container),
            ("::1".into(), 8080, 80)
        );
        assert_eq!(parse("9000").unwrap().container, 9000);
        // below 1024 is fine for a root daemon: that is not the Mac's rule
        assert_eq!(parse("80:8080").unwrap().host, 80);
        for bad in [
            "",
            "0:80",
            "80:0",
            "70000:80",
            "a:80",
            "1.2.3:80:80",
            "[::1:80:80",
            "[1.2.3.4]:80:80",
            "80:80/sctp",
            "1.2.3.4:5:6:7",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_container_has_a_bounded_set_of_distinct_listeners() {
        let two = vec!["8080:80".to_string(), "8080:81/udp".to_string()];
        assert_eq!(
            parse_all(&two).unwrap().len(),
            2,
            "tcp and udp may share a number"
        );
        let dup = vec!["8080:80".to_string(), "127.0.0.1:8080:90".to_string()];
        assert!(
            parse_all(&dup)
                .unwrap_err()
                .to_string()
                .contains("more than once")
        );
        let many: Vec<String> = (0..=MAX_PORTS)
            .map(|i| format!("{}:80", 2000 + i))
            .collect();
        assert!(
            parse_all(&many)
                .unwrap_err()
                .to_string()
                .contains("at most")
        );
        // the same number on another address is a different listener
        assert!(parse_all(&["127.0.0.1:8080:80".into(), "127.0.0.2:8080:80".into()]).is_ok());
    }

    #[tokio::test]
    async fn tcp_is_copied_both_ways_and_half_close_is_honoured() {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let sport = server.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = server.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut got = Vec::new();
                    s.read_to_end(&mut got).await.unwrap(); // returns only after the client half-closed
                    s.write_all(&got.to_ascii_uppercase()).await.unwrap();
                });
            }
        });
        let ports = ContainerPorts::default();
        let hport = free_tcp();
        let id = Uuid::new_v4();
        ports
            .ensure(id, &[port(hport, sport, false)], Arc::new(HostLoopback))
            .await
            .unwrap();
        let mut c = TcpStream::connect(("127.0.0.1", hport)).await.unwrap();
        c.write_all(b"hello through the proxy").await.unwrap();
        c.shutdown().await.unwrap();
        let mut reply = String::new();
        c.read_to_string(&mut reply).await.unwrap();
        assert_eq!(reply, "HELLO THROUGH THE PROXY");

        // idempotent, and released
        ports
            .ensure(id, &[port(hport, sport, false)], Arc::new(HostLoopback))
            .await
            .unwrap();
        assert_eq!(ports.open(), vec![id]);
        ports.release(id);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            TcpStream::connect(("127.0.0.1", hport)).await.is_err(),
            "the port is closed after release"
        );
        assert!(ports.open().is_empty());
    }

    #[tokio::test]
    async fn releasing_a_port_frees_it_at_once_even_with_live_flows_and_connections() {
        // a UDP echo and a TCP server on the "container" side
        let usrv = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let uport = usrv.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut b = [0u8; 64];
            loop {
                let (n, from) = usrv.recv_from(&mut b).await.unwrap();
                usrv.send_to(&b[..n], from).await.unwrap();
            }
        });
        let tsrv = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tport = tsrv.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = tsrv.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut b = [0u8; 64];
                    while let Ok(n) = s.read(&mut b).await {
                        if n == 0 || s.write_all(&b[..n]).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        let ports = ContainerPorts::default();
        let (hudp, htcp) = (free_udp(), free_tcp());
        let id = Uuid::new_v4();
        let both = [port(hudp, uport, true), port(htcp, tport, false)];
        ports
            .ensure(id, &both, Arc::new(HostLoopback))
            .await
            .unwrap();
        // a live UDP flow and a live TCP connection
        let c = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        c.send_to(b"x", ("127.0.0.1", hudp)).await.unwrap();
        let mut buf = [0u8; 8];
        tokio::time::timeout(Duration::from_secs(3), c.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        let mut t = TcpStream::connect(("127.0.0.1", htcp)).await.unwrap();
        t.write_all(b"y").await.unwrap();
        assert_eq!(t.read(&mut buf).await.unwrap(), 1);

        ports.release(id);
        tokio::time::sleep(Duration::from_millis(100)).await;
        // the UDP port can be bound again right away (it used to stay held by the flow's task for the idle timeout)
        UdpSocket::bind(("127.0.0.1", hudp))
            .await
            .expect("the udp port is free after release");
        // and the open connection was closed, not left running
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), t.read(&mut buf))
                .await
                .unwrap()
                .unwrap_or(0),
            0
        );
        // so a restart can open the same ports again
        ports
            .ensure(id, &both, Arc::new(HostLoopback))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_port_in_use_fails_the_whole_call_and_opens_nothing() {
        let taken = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let busy = taken.local_addr().unwrap().port();
        let free = free_tcp();
        let ports = ContainerPorts::default();
        let id = Uuid::new_v4();
        let e = ports
            .ensure(
                id,
                &[port(free, 1, false), port(busy, 2, false)],
                Arc::new(HostLoopback),
            )
            .await
            .unwrap_err();
        assert!(format!("{e:#}").contains(&busy.to_string()), "{e:#}");
        assert!(ports.open().is_empty());
        // the first port was not left listening
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(TcpStream::connect(("127.0.0.1", free)).await.is_err());
    }

    #[tokio::test]
    async fn a_dead_container_closes_the_client_and_the_proxy_keeps_listening() {
        // nothing listens on the container side
        let dead = free_tcp();
        let ports = ContainerPorts::default();
        let hport = free_tcp();
        ports
            .ensure(
                Uuid::new_v4(),
                &[port(hport, dead, false)],
                Arc::new(HostLoopback),
            )
            .await
            .unwrap();
        let mut c = TcpStream::connect(("127.0.0.1", hport)).await.unwrap();
        let mut buf = [0u8; 8];
        let n = tokio::time::timeout(Duration::from_secs(3), c.read(&mut buf))
            .await
            .unwrap()
            .unwrap_or(0);
        assert_eq!(n, 0, "the client is closed, not hung");
        assert!(
            TcpStream::connect(("127.0.0.1", hport)).await.is_ok(),
            "still listening"
        );
    }

    #[tokio::test]
    async fn udp_datagrams_flow_per_client_and_replies_return_to_that_client() {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sport = server.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut b = vec![0u8; 2048];
            loop {
                let (n, from) = server.recv_from(&mut b).await.unwrap();
                let mut out = b"echo:".to_vec();
                out.extend_from_slice(&b[..n]);
                server.send_to(&out, from).await.unwrap();
            }
        });
        let ports = ContainerPorts::default();
        let hport = free_udp();
        ports
            .ensure(
                Uuid::new_v4(),
                &[port(hport, sport, true)],
                Arc::new(HostLoopback),
            )
            .await
            .unwrap();
        let a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let b = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        a.send_to(b"from-a", ("127.0.0.1", hport)).await.unwrap();
        b.send_to(b"from-b", ("127.0.0.1", hport)).await.unwrap();
        let mut buf = [0u8; 64];
        let (n, _) = tokio::time::timeout(Duration::from_secs(3), a.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf[..n], b"echo:from-a");
        let (n, _) = tokio::time::timeout(Duration::from_secs(3), b.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf[..n], b"echo:from-b");
        // a second datagram from the same client reuses its flow
        a.send_to(b"again", ("127.0.0.1", hport)).await.unwrap();
        let (n, _) = tokio::time::timeout(Duration::from_secs(3), a.recv_from(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&buf[..n], b"echo:again");
    }

    #[tokio::test]
    async fn a_down_container_keeps_its_ports_for_a_grace_period_only() {
        let ports = ContainerPorts::default();
        let id = Uuid::new_v4();
        let hport = free_tcp();
        let one = [port(hport, 1, false)];
        let up = || ports.ensure(id, &one, Arc::new(HostLoopback));
        up().await.unwrap();
        let t0 = Instant::now();
        assert!(!ports.note_down_at(id, t0), "just went down: kept");
        assert!(
            !ports.note_down_at(id, t0 + Duration::from_secs(9)),
            "a restart policy brings it back in time"
        );
        // it came back: the clock starts again
        up().await.unwrap();
        assert!(!ports.note_down_at(id, t0 + Duration::from_secs(30)));
        assert!(!ports.note_down_at(id, t0 + Duration::from_secs(39)));
        assert!(
            ports.note_down_at(id, t0 + Duration::from_secs(41)),
            "down for 10s+: released"
        );
        assert!(ports.open().is_empty());
        assert!(
            !ports.note_down_at(Uuid::new_v4(), t0),
            "an unknown container has nothing to release"
        );
    }
}
