// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Talking to a `vz` guest over SSH: run a command, read and write files.
//!
//! The sandbox API normally reaches a guest through the vsock guest agent. Virtualization.framework guests run stock cloud images
//! with no agent, so the daemon uses SSH instead, with a key of its own that cloud-init authorises at creation.

use anyhow::{Context, Result, bail};
use fluxvm_core::model::{SSH_HOST_KEY_FILE, SSH_HOST_PUBLIC_KEY_FILE};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{io::AsyncWriteExt, process::Command};

/// Largest file moved in or out in one call, matching the vsock agent's order of magnitude.
pub const MAX_FILE_BYTES: usize = 32 * 1024 * 1024;

/// Where and how to reach one guest.
#[derive(Debug, Clone)]
pub struct GuestSsh {
    pub ip: String,
    pub user: String,
    pub key: PathBuf,
    /// Reach sshd over the runner's vsock proxy instead of the network.
    pub vsock: Option<PathBuf>,
    /// How ssh tells that the machine answering is this guest. The daemon's login key opens every guest, so this is what
    /// keeps a command out of another one.
    pub host: HostCheck,
}

/// See [`GuestSsh::host`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostCheck {
    /// The connection goes through the VM's own runner (vsock): it cannot reach another machine.
    Channel,
    /// Over the network: only a machine holding the host key listed in this file is talked to.
    Pinned(PathBuf),
    /// Over the network, to a guest the daemon chose no key for: the first key seen is written here and enforced afterwards.
    FirstUse(PathBuf),
}

/// The name host keys are filed under; each file belongs to one VM.
pub const HOST_ALIAS: &str = "fluxvm-guest";

/// Chooses the host key of the VM in `workspace`, once. The cloud-init seed built there hands it to the guest.
pub fn ensure_host_key(workspace: &Path) -> Result<()> {
    let key = workspace.join(SSH_HOST_KEY_FILE);
    if key.is_file() && workspace.join(SSH_HOST_PUBLIC_KEY_FILE).is_file() {
        return Ok(());
    }
    generate_key(&key, "fluxvm-guest-host")
}

fn generate_key(key: &Path, comment: &str) -> Result<()> {
    let _ = std::fs::remove_file(key);
    let _ = std::fs::remove_file(key.with_extension("pub"));
    let ok = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-C", comment, "-f"])
        .arg(key)
        .status()
        .context("running ssh-keygen")?
        .success();
    if !ok {
        bail!("ssh-keygen failed");
    }
    Ok(())
}

/// `<type> <base64>` of the host key chosen for the VM in `workspace`, if one was.
pub fn host_public_key(workspace: &Path) -> Option<String> {
    let line = std::fs::read_to_string(workspace.join(SSH_HOST_PUBLIC_KEY_FILE)).ok()?;
    let mut words = line.split_whitespace();
    Some(format!("{} {}", words.next()?, words.next()?))
}

/// How to check the host of the VM in `workspace` over the network: against the key chosen for it, else on first use.
pub fn network_host_check(workspace: &Path) -> Result<HostCheck> {
    let Some(key) = host_public_key(workspace) else {
        return Ok(HostCheck::FirstUse(workspace.join("ssh_known_hosts.first")));
    };
    let file = workspace.join("ssh_known_hosts");
    let line = format!("{HOST_ALIAS} {key}\n");
    if std::fs::read_to_string(&file).ok().as_deref() != Some(line.as_str()) {
        std::fs::write(&file, line).with_context(|| format!("writing {}", file.display()))?;
    }
    Ok(HostCheck::Pinned(file))
}

/// The `-o` values that make ssh enforce `check`.
pub fn host_check_options(check: &HostCheck) -> Vec<String> {
    let (strict, file) = match check {
        HostCheck::Channel => {
            return vec![
                "StrictHostKeyChecking=no".into(),
                "UserKnownHostsFile=/dev/null".into(),
            ];
        }
        HostCheck::Pinned(f) => ("yes", f),
        HostCheck::FirstUse(f) => ("accept-new", f),
    };
    // Quoted for paths with spaces ("Application Support"); `%` starts a token in this option.
    let file = file.to_string_lossy().replace('%', "%%");
    let mut o = vec![
        format!("StrictHostKeyChecking={strict}"),
        format!("UserKnownHostsFile=\"{file}\""),
        "GlobalKnownHostsFile=/dev/null".into(),
        format!("HostKeyAlias={HOST_ALIAS}"),
        "CheckHostIP=no".into(),
        "UpdateHostKeys=no".into(),
    ];
    if matches!(check, HostCheck::Pinned(_)) {
        o.push("HostKeyAlgorithms=ssh-ed25519".into());
    }
    o
}

/// The machine at the guest's address did not hold the guest's host key, so ssh sent it nothing.
fn refused_host(g: &GuestSsh, out: &std::process::Output) -> bool {
    g.host != HostCheck::Channel
        && out.status.code() == Some(255)
        && out.stdout.is_empty()
        && String::from_utf8_lossy(&out.stderr).contains("Host key verification failed")
}

/// Whether the guest's sshd answers on vsock port 22 through the runner proxy at `sock` (systemd 256 and later listen there by
/// themselves). Reads the greeting and closes the sending side first, so nothing is left to be written to a closed socket.
pub fn vsock_ssh_answers(sock: &Path) -> bool {
    use std::io::{Read, Write};
    let probe = || -> std::io::Result<bool> {
        let mut s = std::os::unix::net::UnixStream::connect(sock)?;
        s.set_read_timeout(Some(Duration::from_secs(2)))?;
        s.set_write_timeout(Some(Duration::from_secs(2)))?;
        s.write_all(b"CONNECT 22\n")?;
        let mut seen = Vec::new();
        let mut buf = [0u8; 256];
        while !seen.windows(4).any(|w| w == b"SSH-") && seen.len() < 512 {
            match s.read(&mut buf)? {
                0 => return Ok(false),
                n => seen.extend_from_slice(&buf[..n]),
            }
        }
        s.shutdown(std::net::Shutdown::Write)?;
        while s.read(&mut buf)? > 0 {}
        Ok(seen.starts_with(b"OK 22\n"))
    };
    probe().unwrap_or(false)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// The daemon's own SSH key (`<dir>/sandbox_ed25519`), created on first use. Returns the public key text and the private key path.
pub fn ensure_key(dir: &Path) -> Result<(String, PathBuf)> {
    let key = dir.join("sandbox_ed25519");
    let public = dir.join("sandbox_ed25519.pub");
    if !key.exists() || !public.exists() {
        std::fs::create_dir_all(dir)?;
        generate_key(&key, "fluxvm-sandbox")?;
    }
    Ok((std::fs::read_to_string(&public)?.trim().to_owned(), key))
}

/// ssh's ProxyCommand for a guest with no network: `fluxctl vsock-proxy <runner socket> 22` asks the runner for the guest's vsock
/// port 22 (sshd listens there by itself on systemd 256+ images) and relays stdin/stdout. A built-in relay rather than `nc`,
/// whose buffering and half-close behaviour differ between systems.
pub fn proxy_command(exe: &Path, sock: &Path) -> String {
    format!(
        "{} vsock-proxy {} 22",
        shell_quote(&exe.to_string_lossy()),
        shell_quote(&sock.to_string_lossy())
    )
}

/// The relay itself: connect to the runner's proxy socket, ask for `port`, then copy both ways until either side closes.
pub fn vsock_proxy(sock: &Path, port: u32) -> Result<()> {
    use std::io::{Read, Write};
    let mut s = std::os::unix::net::UnixStream::connect(sock)
        .with_context(|| format!("connecting to {}", sock.display()))?;
    s.write_all(format!("CONNECT {port} QUIET\n").as_bytes())?;
    let mut to_guest = s.try_clone()?;
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut buf = [0u8; 32 * 1024];
        while let Ok(n) = stdin.read(&mut buf) {
            if n == 0 || to_guest.write_all(&buf[..n]).is_err() {
                break;
            }
        }
        let _ = to_guest.shutdown(std::net::Shutdown::Write);
    });
    let mut stdout = std::io::stdout().lock();
    let mut buf = [0u8; 32 * 1024];
    while let Ok(n) = s.read(&mut buf) {
        if n == 0 || stdout.write_all(&buf[..n]).is_err() || stdout.flush().is_err() {
            break;
        }
    }
    Ok(())
}

/// `'...'` with embedded quotes escaped, safe to put in a POSIX shell command.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn command(g: &GuestSsh) -> Command {
    command_with(g, false)
}

/// Starts an interactive login: `ssh -tt` forces a remote pseudo-terminal even though our stdin is a pipe, so the
/// guest sees a real tty (line editing, job control, full-screen programs). The terminal size is fixed at start by
/// `stty`; a later resize is not forwarded. Output of the pty (stdout and stderr merged) comes back on stdout.
pub fn pty_spawn(g: &GuestSsh, remote: &str) -> Result<tokio::process::Child> {
    command_with(g, true)
        .arg(remote)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("running ssh (is the OpenSSH client installed?)")
}

fn command_with(g: &GuestSsh, tty: bool) -> Command {
    let mut c = Command::new("ssh");
    if tty {
        c.arg("-tt");
    }
    c.arg("-i")
        .arg(&g.key)
        .args([
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "BatchMode=yes",
            // A connection shared through the user's ssh settings would be chosen by address, past the host check.
            "-o",
            "ControlMaster=no",
            "-o",
            "ControlPath=none",
            "-o",
            "LogLevel=ERROR",
            "-o",
            "ConnectTimeout=5",
        ])
        .kill_on_drop(true);
    for o in host_check_options(&g.host) {
        c.arg("-o").arg(o);
    }
    if let Some(sock) = &g.vsock {
        let exe = std::env::current_exe().unwrap_or_else(|_| "fluxctl".into());
        c.arg("-o")
            .arg(format!("ProxyCommand={}", proxy_command(&exe, sock)));
    }
    c.arg(format!("{}@{}", g.user, g.ip));
    c
}

/// Runs `script` with `sh -s` in the guest (the script goes in on stdin, so it needs no quoting) and returns its exit code and output.
pub async fn exec(g: &GuestSsh, script: &str, timeout: Duration) -> Result<ExecOutput> {
    let out = run(g, "sh -s", script.as_bytes(), timeout).await?;
    Ok(ExecOutput {
        exit_code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    })
}

async fn run(
    g: &GuestSsh,
    remote: &str,
    stdin: &[u8],
    timeout: Duration,
) -> Result<std::process::Output> {
    let mut child = command(g)
        .arg(remote)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("running ssh (is the OpenSSH client installed?)")?;
    let mut input = child.stdin.take().context("ssh stdin")?;
    let data = stdin.to_vec();
    // Written from a task so a command that never reads its input cannot block the wait below.
    tokio::spawn(async move {
        let _ = input.write_all(&data).await;
        let _ = input.shutdown().await;
    });
    let out = match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(out) => out.context("waiting for ssh")?,
        Err(_) => bail!("the command did not finish within {}s", timeout.as_secs()),
    };
    if refused_host(g, &out) {
        bail!(
            "nothing was run: the machine answering at {} does not hold this VM's SSH host key. Another guest may be using the \
             address; stop this VM and start it again to get a new one",
            g.ip
        );
    }
    Ok(out)
}

/// Waits until the guest accepts an SSH login.
pub async fn wait_ready(g: &GuestSsh, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    loop {
        if matches!(exec(g, "true", Duration::from_secs(10)).await, Ok(o) if o.exit_code == 0) {
            return Ok(());
        }
        if Instant::now() > deadline {
            bail!(
                "the guest did not accept an SSH login within {}s",
                timeout.as_secs()
            );
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// Reads a guest file: its bytes and permission bits.
pub async fn read_file(g: &GuestSsh, path: &str) -> Result<(Vec<u8>, u32)> {
    let q = shell_quote(path);
    // First line: the octal mode; the rest: the file.
    let script = format!("m=$(stat -c %a -- {q}) || exit 1; echo \"$m\"; cat -- {q}");
    let out = run(g, "sh -s", script.as_bytes(), Duration::from_secs(60)).await?;
    if !out.status.success() {
        bail!(
            "cannot read {path}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    parse_read_output(&out.stdout)
}

pub(crate) fn parse_read_output(raw: &[u8]) -> Result<(Vec<u8>, u32)> {
    let nl = raw
        .iter()
        .position(|&b| b == b'\n')
        .context("the guest sent no file header")?;
    let mode = u32::from_str_radix(std::str::from_utf8(&raw[..nl])?.trim(), 8)
        .context("the guest sent an invalid file mode")?;
    let data = raw[nl + 1..].to_vec();
    if data.len() > MAX_FILE_BYTES {
        bail!(
            "file is {} bytes; the limit is {MAX_FILE_BYTES}",
            data.len()
        );
    }
    Ok((data, mode))
}

/// Writes a guest file (creating parent directories) with the given permission bits.
pub async fn write_file(g: &GuestSsh, path: &str, data: &[u8], mode: u32) -> Result<()> {
    if data.len() > MAX_FILE_BYTES {
        bail!(
            "file is {} bytes; the limit is {MAX_FILE_BYTES}",
            data.len()
        );
    }
    let q = shell_quote(path);
    let remote = format!(
        "mkdir -p -- \"$(dirname -- {q})\" && cat > {q} && chmod {:o} -- {q}",
        mode & 0o7777
    );
    let out = run(g, &remote, data, Duration::from_secs(60)).await?;
    if !out.status.success() {
        bail!(
            "cannot write {path}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_survives_spaces_and_quotes() {
        assert_eq!(shell_quote("/tmp/a b"), "'/tmp/a b'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(shell_quote("$(rm -rf /)"), "'$(rm -rf /)'");
    }

    #[test]
    fn the_vsock_proxy_command_quotes_the_socket_path() {
        let c = proxy_command(
            Path::new("/opt/fluxvm bin/fluxctl"),
            Path::new("/tmp/with space/v.sock"),
        );
        assert_eq!(
            c,
            "'/opt/fluxvm bin/fluxctl' vsock-proxy '/tmp/with space/v.sock' 22"
        );
        let g = GuestSsh {
            ip: "vsock".into(),
            user: "u".into(),
            key: "/k".into(),
            vsock: Some("/tmp/v.sock".into()),
            host: HostCheck::Channel,
        };
        let args: Vec<String> = command(&g)
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.iter().any(|a| a.starts_with("ProxyCommand=")));
        assert_eq!(args.last().unwrap(), "u@vsock");
    }

    fn ssh_args(host: HostCheck) -> Vec<String> {
        let g = GuestSsh {
            ip: "192.168.64.2".into(),
            user: "u".into(),
            key: "/k".into(),
            vsock: None,
            host,
        };
        command(&g)
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn over_the_network_only_the_chosen_host_key_is_accepted() {
        let d = tempfile::tempdir().unwrap();
        let ws = d.path().join("Application Support");
        std::fs::create_dir_all(&ws).unwrap();
        assert!(matches!(
            network_host_check(&ws).unwrap(),
            HostCheck::FirstUse(_)
        ));
        std::fs::write(
            ws.join(SSH_HOST_PUBLIC_KEY_FILE),
            "ssh-ed25519 AAAAKEY comment\n",
        )
        .unwrap();
        let check = network_host_check(&ws).unwrap();
        let HostCheck::Pinned(file) = &check else {
            panic!("{check:?}")
        };
        assert_eq!(
            std::fs::read_to_string(file).unwrap(),
            "fluxvm-guest ssh-ed25519 AAAAKEY\n"
        );
        let args = ssh_args(check.clone());
        assert!(args.contains(&"StrictHostKeyChecking=yes".to_owned()));
        assert!(args.contains(&format!("UserKnownHostsFile=\"{}\"", file.display())));
        assert!(args.contains(&"ControlPath=none".to_owned()));
        assert!(!args.iter().any(|a| a == "StrictHostKeyChecking=no"));
    }

    #[test]
    fn a_refused_host_key_is_an_error_not_an_exit_code() {
        use std::os::unix::process::ExitStatusExt;
        let out = |code: i32, stderr: &str| std::process::Output {
            status: std::process::ExitStatus::from_raw(code << 8),
            stdout: Vec::new(),
            stderr: stderr.as_bytes().to_vec(),
        };
        let mut g = GuestSsh {
            ip: "x".into(),
            user: "u".into(),
            key: "/k".into(),
            vsock: None,
            host: HostCheck::Pinned("/kh".into()),
        };
        assert!(refused_host(
            &g,
            &out(255, "Host key verification failed.\r\n")
        ));
        assert!(!refused_host(&g, &out(255, "ssh: connect: timed out")));
        assert!(!refused_host(&g, &out(1, "Host key verification failed.")));
        g.host = HostCheck::Channel;
        assert!(!refused_host(
            &g,
            &out(255, "Host key verification failed.")
        ));
    }

    #[test]
    fn read_output_splits_mode_from_contents() {
        let (data, mode) = parse_read_output(b"644\nhello\nworld\n").unwrap();
        assert_eq!(mode, 0o644);
        assert_eq!(data, b"hello\nworld\n");
        let (data, mode) = parse_read_output(b"755\n").unwrap();
        assert_eq!((data.len(), mode), (0, 0o755));
        assert!(parse_read_output(b"no newline").is_err());
        assert!(parse_read_output(b"zz\nx").is_err());
    }

    #[test]
    fn the_key_is_created_once_and_reused() {
        if std::process::Command::new("ssh-keygen")
            .arg("-?")
            .output()
            .is_err()
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let (a, path) = ensure_key(dir.path()).unwrap();
        assert!(a.starts_with("ssh-ed25519 "));
        let (b, _) = ensure_key(dir.path()).unwrap();
        assert_eq!(a, b);
        assert!(path.ends_with("sandbox_ed25519"));
    }
}
