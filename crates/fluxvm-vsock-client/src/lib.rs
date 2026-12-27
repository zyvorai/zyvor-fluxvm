// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Dials a booted VM's guest agent over AF_VSOCK and exchanges one
//! request/response pair.
//!
//! QEMU exposes a real kernel `vhost-vsock-pci` device, so the host connects
//! via a native `AF_VSOCK` socket straight to the guest's CID. Cloud
//! Hypervisor and Firecracker instead expose a Unix domain socket that
//! proxies vsock connections: the host connects to that UDS and sends
//! `CONNECT <port>\n`, which the VMM answers with `OK <n>\n` before the
//! socket becomes a raw byte-stream to the guest's listening port.

use anyhow::{Context, Result, bail};
use fluxvm_core::model::{BackendKind, VmRecord};
use fluxvm_guest_protocol::{AgentRequest, AgentResponse, Envelope, decode_line, encode_line};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a single write to a native vsock socket may make no progress. Requests are read as soon as they arrive, so
/// this does not grow with the request's deadline.
#[cfg(any(target_os = "linux", all(test, unix)))]
const SEND_STALL_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest deadline applied to a blocking socket. It only keeps `Instant + Duration` and `timeval` in range.
#[cfg(any(target_os = "linux", all(test, unix)))]
const MAX_SOCKET_DEADLINE: Duration = Duration::from_secs(10 * 365 * 24 * 3600);

/// Dials `vm`'s guest agent and returns its response to `request`, bounded
/// by `timeout` (the whole round trip: connect + handshake + exchange).
/// `vm.request.agent.token` (if set — see `AgentSpec::token`) rides along in
/// every request automatically; callers never need to supply it themselves.
/// The guest agent accepted the connection and closed it without answering. An agent does this
/// for a request it cannot parse, so the usual cause is an agent older than the host (for
/// example one that predates `ResetIdentity`), not a transient fault.
#[derive(Debug)]
pub struct AgentClosedConnection;

impl std::fmt::Display for AgentClosedConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "guest agent closed the connection without responding; it may be older than this host \
             and unable to parse the request (rebuild the image with the current fluxvm-guest-agent)",
        )
    }
}

impl std::error::Error for AgentClosedConnection {}

/// What a command that needs the guest agent says when the VM has none: the stock cloud images (`debian-13`, ...) do not
/// carry it. It names what still works, because on a `vz` Linux guest most of the everyday commands go over SSH instead.
const AGENT_OFF: &str = "guest agent is not enabled for this VM, and this command needs it (the stock images do not carry \
the FluxVM guest agent). Without it, `fluxctl ssh` gives a shell, and on a vz Linux guest `exec`, `copy-to`, `copy-from`, \
`console <vm> -- CMD`, `poweroff` and `reboot` work over SSH. For `ping` and an interactive `console`, use an image built \
with the agent (docs/guest-images.md)";

pub async fn call(
    vm: &VmRecord,
    request: AgentRequest,
    timeout: Duration,
) -> Result<AgentResponse> {
    let agent = vm
        .request
        .agent
        .as_ref()
        .filter(|a| a.enabled)
        .context(AGENT_OFF)?;
    let port = agent.port;
    let envelope = Envelope::new(agent.token.clone(), request);
    let cid = vm.guest_cid.context("VM has no vsock CID assigned")?;

    tokio::time::timeout(timeout, async {
        match vm.backend {
            BackendKind::Qemu => native_vsock_call(cid, port, &envelope, timeout).await,
            BackendKind::CloudHypervisor | BackendKind::Firecracker | BackendKind::FluxVm | BackendKind::Vz => {
                let socket = vm.vsock_socket.as_deref().context("VM has no vsock proxy socket recorded")?;
                uds_proxy_call(socket, port, &envelope).await
            }
            BackendKind::Auto => bail!("VM has an unresolved BackendKind::Auto — this is a bug, backend selection must happen before a VM is persisted"),
        }
    })
    .await
    .context("guest agent call timed out")?
}

async fn uds_proxy_call(
    socket: &std::path::Path,
    guest_port: u32,
    envelope: &Envelope,
) -> Result<AgentResponse> {
    let stream = UnixStream::connect(socket)
        .await
        .with_context(|| format!("connecting to vsock proxy socket {}", socket.display()))?;
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);

    write_half
        .write_all(format!("CONNECT {guest_port}\n").as_bytes())
        .await
        .context("sending vsock CONNECT")?;

    let mut ack = String::new();
    reader
        .read_line(&mut ack)
        .await
        .context("reading vsock CONNECT ack")?;
    let ack = ack.trim();
    if !ack.to_ascii_uppercase().starts_with("OK") {
        bail!("vsock proxy refused CONNECT {guest_port}: {ack:?}");
    }

    write_half
        .write_all(encode_line(envelope)?.as_bytes())
        .await
        .context("writing agent request")?;

    let mut response_line = String::new();
    reader
        .read_line(&mut response_line)
        .await
        .context("reading agent response")?;
    if response_line.is_empty() {
        return Err(AgentClosedConnection.into());
    }
    decode_line(&response_line).context("parsing agent response")
}

#[cfg(target_os = "linux")]
async fn native_vsock_call(
    cid: u32,
    port: u32,
    envelope: &Envelope,
    timeout: Duration,
) -> Result<AgentResponse> {
    let envelope = envelope.clone();
    // The worker thread cannot be cancelled when `call` gives up, so it carries the same deadline itself.
    let deadline = socket_deadline(timeout);
    tokio::task::spawn_blocking(move || native_vsock_call_blocking(cid, port, &envelope, deadline))
        .await
        .context("vsock worker thread panicked")?
}

#[cfg(target_os = "linux")]
fn native_vsock_call_blocking(
    cid: u32,
    port: u32,
    envelope: &Envelope,
    deadline: std::time::Instant,
) -> Result<AgentResponse> {
    use std::os::fd::FromRawFd;

    unsafe {
        let fd = libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM, 0);
        if fd < 0 {
            bail!("socket(AF_VSOCK): {}", std::io::Error::last_os_error());
        }
        let file = std::fs::File::from_raw_fd(fd);

        let mut addr: libc::sockaddr_vm = std::mem::zeroed();
        addr.svm_family = libc::AF_VSOCK as libc::sa_family_t;
        addr.svm_cid = cid;
        addr.svm_port = port;

        let rc = libc::connect(
            fd,
            &addr as *const libc::sockaddr_vm as *const libc::sockaddr,
            std::mem::size_of::<libc::sockaddr_vm>() as libc::socklen_t,
        );
        if rc != 0 {
            bail!(
                "connect(vsock cid={cid} port={port}): {}",
                std::io::Error::last_os_error()
            );
        }

        exchange_blocking(file, envelope, deadline)
    }
}

#[cfg(any(target_os = "linux", all(test, unix)))]
fn socket_deadline(timeout: Duration) -> std::time::Instant {
    std::time::Instant::now() + timeout.min(MAX_SOCKET_DEADLINE)
}

/// Sets `SO_RCVTIMEO` or `SO_SNDTIMEO`. Zero would mean "wait for ever", so the shortest value set is 1 ms.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn set_socket_timeout(
    fd: std::os::fd::RawFd,
    option: libc::c_int,
    timeout: Duration,
) -> std::io::Result<()> {
    let timeout = timeout.max(Duration::from_millis(1));
    let tv = libc::timeval {
        tv_sec: timeout.as_secs() as libc::time_t,
        tv_usec: timeout.subsec_micros() as libc::suseconds_t,
    };
    // SAFETY: `tv` is a valid `timeval` that outlives the call, and its size is passed with it.
    let rc = unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            option,
            &tv as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::timeval>() as libc::socklen_t,
        )
    };
    if rc != 0 {
        let e = std::io::Error::last_os_error();
        // Outside Linux (only the tests, here) BSD sockets answer `EINVAL` once the peer has closed. Reads and writes
        // on such a socket return at once, so there is nothing left for a timeout to bound.
        if cfg!(not(target_os = "linux")) && e.raw_os_error() == Some(libc::EINVAL) {
            return Ok(());
        }
        return Err(e);
    }
    Ok(())
}

/// Sends one request over a connected blocking socket and reads the one response line, giving up at `deadline`.
/// The guest answers only when the work is done, so silence until then is normal: an `exec` may print nothing for the
/// whole of its own timeout. The socket is consumed, because it carries exactly one exchange.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn exchange_blocking<S>(
    mut stream: S,
    envelope: &Envelope,
    deadline: std::time::Instant,
) -> Result<AgentResponse>
where
    S: std::io::Read + std::io::Write + std::os::fd::AsRawFd,
{
    let fd = stream.as_raw_fd();
    let left = deadline.saturating_duration_since(std::time::Instant::now());
    set_socket_timeout(fd, libc::SO_SNDTIMEO, left.min(SEND_STALL_TIMEOUT))
        .context("setting the vsock send timeout")?;
    stream
        .write_all(encode_line(envelope)?.as_bytes())
        .context("writing agent request over vsock")?;

    let mut response = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            bail!(
                "reading agent response over vsock: the deadline passed (the command may still be running in the guest)"
            );
        }
        set_socket_timeout(fd, libc::SO_RCVTIMEO, left)
            .context("setting the vsock receive timeout")?;
        let n = match stream.read(&mut chunk) {
            Ok(n) => n,
            // The receive timeout expired: the check above reports it.
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::Interrupted
                        | std::io::ErrorKind::WouldBlock
                        | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e).context("reading agent response over vsock"),
        };
        if n == 0 {
            break;
        }
        // Nothing follows the response's newline on this connection; whatever does is not part of the message.
        if let Some(end) = chunk[..n].iter().position(|&b| b == b'\n') {
            response.extend_from_slice(&chunk[..end]);
            break;
        }
        response.extend_from_slice(&chunk[..n]);
    }
    if response.is_empty() {
        return Err(AgentClosedConnection.into());
    }
    decode_line(&String::from_utf8_lossy(&response)).context("parsing agent response")
}

#[cfg(not(target_os = "linux"))]
async fn native_vsock_call(
    _cid: u32,
    _port: u32,
    _envelope: &Envelope,
    _timeout: Duration,
) -> Result<AgentResponse> {
    bail!("native AF_VSOCK is only supported on Linux")
}

/// Convenience wrapper: sends `AgentRequest::Ping`, returns `Ok(())` if the
/// agent answered `Pong`.
pub async fn ping(vm: &VmRecord, timeout: Duration) -> Result<()> {
    match call(vm, AgentRequest::Ping, timeout).await? {
        AgentResponse::Pong => Ok(()),
        AgentResponse::Error { message } => bail!("guest agent error: {message}"),
        other => bail!("unexpected response to ping: {other:?}"),
    }
}

pub const DEFAULT_CALL_TIMEOUT: Duration = DEFAULT_TIMEOUT;

/// A live, already-authenticated interactive shell session — see
/// [`open_shell`]. Implements `AsyncRead`/`AsyncWrite` directly, but the two
/// directions are no longer symmetric once JSON framing ends: **reading**
/// from this stream yields the guest's raw PTY output byte-for-byte, while
/// **writing** to it must be one or more `fluxvm_guest_protocol::PtyFrame`s
/// (`PtyFrame::encode()`), not raw keystroke bytes — that's how a caller
/// resizes the PTY mid-session without a second connection. See
/// `PtyFrame`'s own docs, and `AgentRequest::OpenShell`'s doc comment on the
/// guest-agent side of this same connection, for the full picture.
pub enum ConsoleStream {
    #[cfg(target_os = "linux")]
    Native(NativeVsockStream),
    Proxy(UnixStream),
}

impl tokio::io::AsyncRead for ConsoleStream {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            #[cfg(target_os = "linux")]
            ConsoleStream::Native(s) => std::pin::Pin::new(s).poll_read(cx, buf),
            ConsoleStream::Proxy(s) => std::pin::Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl tokio::io::AsyncWrite for ConsoleStream {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        match self.get_mut() {
            #[cfg(target_os = "linux")]
            ConsoleStream::Native(s) => std::pin::Pin::new(s).poll_write(cx, buf),
            ConsoleStream::Proxy(s) => std::pin::Pin::new(s).poll_write(cx, buf),
        }
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            #[cfg(target_os = "linux")]
            ConsoleStream::Native(s) => std::pin::Pin::new(s).poll_flush(cx),
            ConsoleStream::Proxy(s) => std::pin::Pin::new(s).poll_flush(cx),
        }
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        match self.get_mut() {
            #[cfg(target_os = "linux")]
            ConsoleStream::Native(s) => std::pin::Pin::new(s).poll_shutdown(cx),
            ConsoleStream::Proxy(s) => std::pin::Pin::new(s).poll_shutdown(cx),
        }
    }
}

/// Opens an interactive shell on `vm` and returns the stream once the guest
/// agent has acked `ShellOpened` — see [`ConsoleStream`]'s doc comment for
/// what reading/writing it means from here on (PTY traffic, not JSON, but
/// framed as `PtyFrame`s in the write direction only). Bound only the
/// handshake by `timeout`; the returned stream itself has no timeout (an
/// interactive session has no natural deadline).
pub async fn open_shell(
    vm: &VmRecord,
    cols: u16,
    rows: u16,
    timeout: Duration,
) -> Result<ConsoleStream> {
    let agent = vm
        .request
        .agent
        .as_ref()
        .filter(|a| a.enabled)
        .context(AGENT_OFF)?;
    let port = agent.port;
    let envelope = Envelope::new(agent.token.clone(), AgentRequest::OpenShell { cols, rows });

    tokio::time::timeout(timeout, async {
        match vm.backend {
            BackendKind::Qemu => {
                let cid = vm.guest_cid.context("VM has no vsock CID assigned")?;
                open_shell_native(cid, port, &envelope, timeout).await
            }
            BackendKind::CloudHypervisor | BackendKind::Firecracker | BackendKind::FluxVm | BackendKind::Vz => {
                let socket = vm.vsock_socket.as_deref().context("VM has no vsock proxy socket recorded")?;
                open_shell_proxy(socket, port, &envelope).await
            }
            BackendKind::Auto => bail!("VM has an unresolved BackendKind::Auto — this is a bug, backend selection must happen before a VM is persisted"),
        }
    })
    .await
    .context("opening interactive shell timed out")?
}

async fn open_shell_proxy(
    socket: &std::path::Path,
    guest_port: u32,
    envelope: &Envelope,
) -> Result<ConsoleStream> {
    let mut stream = UnixStream::connect(socket)
        .await
        .with_context(|| format!("connecting to vsock proxy socket {}", socket.display()))?;

    stream
        .write_all(format!("CONNECT {guest_port}\n").as_bytes())
        .await
        .context("sending vsock CONNECT")?;

    // Read the CONNECT ack and the ShellOpened response line-by-line first
    // (both still JSON/text-framed), then hand back the same stream raw —
    // no BufReader wrapper, since anything it buffered ahead past those
    // two lines would otherwise be silently dropped instead of forwarded.
    let mut line = Vec::new();
    read_line_raw(&mut stream, &mut line)
        .await
        .context("reading vsock CONNECT ack")?;
    let ack = String::from_utf8_lossy(&line);
    if !ack.trim().to_ascii_uppercase().starts_with("OK") {
        bail!("vsock proxy refused CONNECT {guest_port}: {:?}", ack.trim());
    }

    stream
        .write_all(encode_line(envelope)?.as_bytes())
        .await
        .context("writing OpenShell request")?;

    line.clear();
    read_line_raw(&mut stream, &mut line)
        .await
        .context("reading ShellOpened response")?;
    if line.is_empty() {
        return Err(AgentClosedConnection.into());
    }
    match decode_line::<AgentResponse>(&String::from_utf8_lossy(&line))
        .context("parsing ShellOpened response")?
    {
        AgentResponse::ShellOpened => Ok(ConsoleStream::Proxy(stream)),
        AgentResponse::Error { message } => bail!("guest agent error: {message}"),
        other => bail!("unexpected response to OpenShell: {other:?}"),
    }
}

/// Reads one `\n`-terminated line a single byte at a time — deliberately
/// not `AsyncBufReadExt::read_line`, which would risk consuming raw PTY
/// bytes into its internal buffer past the ShellOpened line with no way to
/// hand them back once this function returns.
async fn read_line_raw(stream: &mut UnixStream, out: &mut Vec<u8>) -> Result<()> {
    use tokio::io::AsyncReadExt;
    let mut byte = [0u8; 1];
    loop {
        let n = stream.read(&mut byte).await?;
        if n == 0 || byte[0] == b'\n' {
            return Ok(());
        }
        out.push(byte[0]);
    }
}

#[cfg(target_os = "linux")]
pub struct NativeVsockStream(tokio::io::unix::AsyncFd<std::fs::File>);

#[cfg(target_os = "linux")]
impl tokio::io::AsyncRead for NativeVsockStream {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        loop {
            let mut guard = match self.0.poll_read_ready(cx) {
                std::task::Poll::Ready(Ok(g)) => g,
                std::task::Poll::Ready(Err(e)) => return std::task::Poll::Ready(Err(e)),
                std::task::Poll::Pending => return std::task::Poll::Pending,
            };
            match guard.try_io(|inner| {
                use std::io::Read;
                inner.get_ref().read(buf.initialize_unfilled())
            }) {
                Ok(Ok(n)) => {
                    buf.advance(n);
                    return std::task::Poll::Ready(Ok(()));
                }
                Ok(Err(e)) => return std::task::Poll::Ready(Err(e)),
                Err(_would_block) => continue,
            }
        }
    }
}

#[cfg(target_os = "linux")]
impl tokio::io::AsyncWrite for NativeVsockStream {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        loop {
            let mut guard = match self.0.poll_write_ready(cx) {
                std::task::Poll::Ready(Ok(g)) => g,
                std::task::Poll::Ready(Err(e)) => return std::task::Poll::Ready(Err(e)),
                std::task::Poll::Pending => return std::task::Poll::Pending,
            };
            match guard.try_io(|inner| {
                use std::io::Write;
                inner.get_ref().write(buf)
            }) {
                Ok(result) => return std::task::Poll::Ready(result),
                Err(_would_block) => continue,
            }
        }
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

#[cfg(target_os = "linux")]
async fn open_shell_native(
    cid: u32,
    port: u32,
    envelope: &Envelope,
    timeout: Duration,
) -> Result<ConsoleStream> {
    use std::io::{Read, Write};
    use std::os::fd::FromRawFd;

    let envelope = envelope.clone();
    let file: std::fs::File = tokio::task::spawn_blocking(move || -> Result<std::fs::File> {
        unsafe {
            let fd = libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM, 0);
            if fd < 0 {
                bail!("socket(AF_VSOCK): {}", std::io::Error::last_os_error());
            }
            let mut file = std::fs::File::from_raw_fd(fd);

            let mut addr: libc::sockaddr_vm = std::mem::zeroed();
            addr.svm_family = libc::AF_VSOCK as libc::sa_family_t;
            addr.svm_cid = cid;
            addr.svm_port = port;
            if libc::connect(
                fd,
                &addr as *const libc::sockaddr_vm as *const libc::sockaddr,
                std::mem::size_of::<libc::sockaddr_vm>() as libc::socklen_t,
            ) != 0
            {
                bail!(
                    "connect(vsock cid={cid} port={port}): {}",
                    std::io::Error::last_os_error()
                );
            }

            // `open_shell` stops waiting after `timeout`, but cannot cancel this thread.
            let handshake = timeout.min(MAX_SOCKET_DEADLINE);
            set_socket_timeout(fd, libc::SO_RCVTIMEO, handshake)
                .context("setting the vsock receive timeout")?;
            set_socket_timeout(fd, libc::SO_SNDTIMEO, handshake)
                .context("setting the vsock send timeout")?;

            file.write_all(encode_line(&envelope)?.as_bytes())
                .context("writing OpenShell request")?;

            let mut line = Vec::new();
            let mut byte = [0u8; 1];
            loop {
                let n = file
                    .read(&mut byte)
                    .context("reading ShellOpened response")?;
                if n == 0 || byte[0] == b'\n' {
                    break;
                }
                line.push(byte[0]);
            }
            if line.is_empty() {
                bail!("guest agent closed the vsock connection without responding");
            }
            match decode_line::<AgentResponse>(&String::from_utf8_lossy(&line))
                .context("parsing ShellOpened response")?
            {
                AgentResponse::ShellOpened => {}
                AgentResponse::Error { message } => bail!("guest agent error: {message}"),
                other => bail!("unexpected response to OpenShell: {other:?}"),
            }

            // Read a byte at a time above: PTY output may follow the newline, and must stay in the socket.

            // Handshake is done blocking (simplest for the line-at-a-time
            // read above); the interactive session itself needs to be
            // async so it can run concurrently with a WebSocket relay —
            // clear the blocking-call timeouts and switch to nonblocking
            // for AsyncFd, which requires it.
            libc::setsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_RCVTIMEO,
                &libc::timeval {
                    tv_sec: 0,
                    tv_usec: 0,
                } as *const _ as *const libc::c_void,
                std::mem::size_of::<libc::timeval>() as libc::socklen_t,
            );
            let flags = libc::fcntl(fd, libc::F_GETFL);
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);

            Ok(file)
        }
    })
    .await
    .context("vsock worker thread panicked")??;

    // SAFETY: `file` owns the descriptor, and moves into the `AsyncFd`, which never hands it out or replaces it, so the
    // same open descriptor backs it until both are dropped together.
    let fd = unsafe { tokio::io::unix::AsyncFd::register(file) }
        .map_err(std::io::Error::from)
        .context("registering the vsock stream with tokio")?;
    Ok(ConsoleStream::Native(NativeVsockStream(fd)))
}

#[cfg(not(target_os = "linux"))]
async fn open_shell_native(
    _cid: u32,
    _port: u32,
    _envelope: &Envelope,
    _timeout: Duration,
) -> Result<ConsoleStream> {
    bail!("native AF_VSOCK is only supported on Linux")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;

    /// Stands in for a Cloud Hypervisor/Firecracker vsock proxy: accepts
    /// one connection, answers the CONNECT handshake, decodes one
    /// OpenShell request, acks ShellOpened, then echoes everything after
    /// that byte-for-byte — enough to prove `open_shell_proxy` correctly
    /// stops JSON-framing at the right point and hands back a stream that
    /// carries genuinely raw bytes from there on.
    async fn fake_proxy_echo_server(path: std::path::PathBuf) {
        let listener = UnixListener::bind(&path).unwrap();
        let (mut stream, _) = listener.accept().await.unwrap();

        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            stream.read_exact(&mut byte).await.unwrap();
            if byte[0] == b'\n' {
                break;
            }
            line.push(byte[0]);
        }
        assert!(String::from_utf8_lossy(&line).starts_with("CONNECT "));
        stream.write_all(b"OK 1234\n").await.unwrap();

        line.clear();
        loop {
            stream.read_exact(&mut byte).await.unwrap();
            if byte[0] == b'\n' {
                break;
            }
            line.push(byte[0]);
        }
        let req: AgentRequest = decode_line(&String::from_utf8_lossy(&line)).unwrap();
        assert!(matches!(req, AgentRequest::OpenShell { .. }));
        stream
            .write_all(encode_line(&AgentResponse::ShellOpened).unwrap().as_bytes())
            .await
            .unwrap();

        let mut buf = [0u8; 1024];
        loop {
            match stream.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if stream.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            }
        }
    }

    /// A vz VM is reached through the runner's `CONNECT <port>` socket, the same way as Firecracker, with its token.
    #[tokio::test]
    async fn vz_calls_go_through_the_runner_proxy_with_the_token() {
        let dir = std::env::temp_dir().join(format!("fvz-agent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("vsock.sock");
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (r, mut w) = stream.into_split();
            let mut r = BufReader::new(r);
            let mut line = String::new();
            r.read_line(&mut line).await.unwrap();
            assert_eq!(line, "CONNECT 17777\n");
            w.write_all(b"OK 17777\n").await.unwrap();
            line.clear();
            r.read_line(&mut line).await.unwrap();
            let env: Envelope = serde_json::from_str(line.trim()).unwrap();
            assert_eq!(env.token.as_deref(), Some("s3cret"));
            assert!(matches!(env.request, AgentRequest::Ping));
            w.write_all(encode_line(&AgentResponse::Pong).unwrap().as_bytes())
                .await
                .unwrap();
        });
        let vm: VmRecord = serde_json::from_value(serde_json::json!({
            "id": uuid_nil(), "name": "vz", "backend": "vz", "status": "running", "pid": null,
            "created_at": "2026-01-01T00:00:00Z", "expires_at": null, "workspace": dir,
            "disk": dir.join("disk.raw"), "seed_disk": null, "tap_name": null, "control_socket": null,
            "log_path": dir.join("console.log"), "error": null, "guest_cid": 3, "vsock_socket": path,
            "request": {"name": "vz", "image": "/img", "vcpus": 1, "memory_mib": 512, "backend": "vz",
                        "agent": {"enabled": true, "port": 17777, "token": "s3cret"}},
        }))
        .unwrap();
        ping(&vm, Duration::from_secs(5)).await.unwrap();
        server.await.unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn uuid_nil() -> &'static str {
        "00000000-0000-0000-0000-000000000000"
    }

    #[tokio::test]
    async fn open_shell_proxy_hands_back_a_raw_stream_after_the_handshake() {
        let path = std::env::temp_dir().join(format!("eph-vsock-test-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let server = tokio::spawn(fake_proxy_echo_server(path.clone()));
        // Give the listener a moment to bind before connecting.
        tokio::time::sleep(Duration::from_millis(50)).await;

        let envelope = Envelope::new(None, AgentRequest::OpenShell { cols: 80, rows: 24 });
        let mut stream = open_shell_proxy(&path, 17777, &envelope).await.unwrap();

        stream.write_all(b"echo hi\n").await.unwrap();
        let mut buf = [0u8; 8];
        stream.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"echo hi\n");

        drop(stream);
        let _ = tokio::time::timeout(Duration::from_secs(2), server).await;
        let _ = std::fs::remove_file(&path);
    }

    /// Plays the guest on the far end of a socket pair: reads the request, then runs `answer`.
    #[cfg(unix)]
    fn fake_guest(
        answer: impl FnOnce(std::os::unix::net::UnixStream) + Send + 'static,
    ) -> (std::os::unix::net::UnixStream, std::thread::JoinHandle<()>) {
        let (host, guest) = std::os::unix::net::UnixStream::pair().unwrap();
        let thread = std::thread::spawn(move || {
            use std::io::BufRead;
            let mut line = String::new();
            std::io::BufReader::new(guest.try_clone().unwrap())
                .read_line(&mut line)
                .unwrap();
            decode_line::<Envelope>(&line).unwrap();
            answer(guest);
        });
        (host, thread)
    }

    #[cfg(unix)]
    fn exec_envelope() -> Envelope {
        Envelope::new(
            None,
            AgentRequest::Exec {
                command: "true".into(),
                timeout_seconds: Some(60),
                policy: None,
                process: None,
            },
        )
    }

    /// A command that prints nothing for longer than the old fixed 10 s receive timeout.
    #[cfg(unix)]
    #[test]
    fn a_silent_command_is_waited_for_until_the_callers_deadline() {
        let (host, guest) = fake_guest(|mut s| {
            use std::io::Write;
            std::thread::sleep(Duration::from_secs(11));
            s.write_all(encode_line(&AgentResponse::Pong).unwrap().as_bytes())
                .unwrap();
        });
        let r = exchange_blocking(
            host,
            &exec_envelope(),
            socket_deadline(Duration::from_secs(30)),
        );
        assert!(matches!(r.unwrap(), AgentResponse::Pong));
        guest.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_silent_guest_is_given_up_on_at_the_deadline() {
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let (host, guest) = fake_guest(move |_s| {
            let _ = wait.recv_timeout(Duration::from_secs(30));
        });
        let started = std::time::Instant::now();
        let e = exchange_blocking(
            host,
            &exec_envelope(),
            socket_deadline(Duration::from_millis(500)),
        )
        .unwrap_err();
        assert!(started.elapsed() >= Duration::from_millis(500));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(e.to_string().contains("deadline passed"), "{e:#}");
        drop(release);
        guest.join().unwrap();
    }

    /// A response that dribbles in must not restart the clock with every piece.
    #[cfg(unix)]
    #[test]
    fn a_trickling_response_does_not_outlive_the_deadline() {
        let (host, guest) = fake_guest(|mut s| {
            use std::io::Write;
            while s.write_all(b"x").is_ok() {
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        let started = std::time::Instant::now();
        let r = exchange_blocking(
            host,
            &exec_envelope(),
            socket_deadline(Duration::from_millis(500)),
        );
        assert!(r.is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
        guest.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_large_response_in_pieces_is_returned_up_to_its_newline() {
        let (host, guest) = fake_guest(|mut s| {
            use std::io::Write;
            let line = encode_line(&AgentResponse::Exec {
                exit_code: 0,
                stdout: "a".repeat(3_000_000),
                stderr: String::new(),
                enforcement: None,
            })
            .unwrap();
            let (head, tail) = line.as_bytes().split_at(line.len() / 2);
            s.write_all(head).unwrap();
            s.write_all(&[tail, b"not part of the message".as_slice()].concat())
                .ok();
        });
        let r = exchange_blocking(
            host,
            &exec_envelope(),
            socket_deadline(Duration::from_secs(30)),
        );
        match r.unwrap() {
            AgentResponse::Exec { stdout, .. } => assert_eq!(stdout.len(), 3_000_000),
            other => panic!("unexpected response: {other:?}"),
        }
        guest.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_guest_that_closes_without_answering_is_told_apart() {
        let (host, guest) = fake_guest(drop);
        let e = exchange_blocking(
            host,
            &exec_envelope(),
            socket_deadline(Duration::from_secs(5)),
        )
        .unwrap_err();
        assert!(e.downcast_ref::<AgentClosedConnection>().is_some(), "{e:#}");
        guest.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn an_unbounded_timeout_does_not_overflow() {
        let (host, guest) = fake_guest(|mut s| {
            use std::io::Write;
            s.write_all(encode_line(&AgentResponse::Pong).unwrap().as_bytes())
                .unwrap();
        });
        let r = exchange_blocking(host, &exec_envelope(), socket_deadline(Duration::MAX));
        assert!(matches!(r.unwrap(), AgentResponse::Pong));
        guest.join().unwrap();
    }
}
