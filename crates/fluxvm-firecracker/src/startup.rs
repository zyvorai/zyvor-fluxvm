// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The liveness check between spawning Firecracker and reporting a VM as
//! launched.
//!
//! With `--config-file`, Firecracker binds its API socket first, then builds
//! and starts the microVM, and only then answers requests. A bad kernel,
//! drive or tap makes it exit in between, leaving the socket file behind. So
//! neither a pid nor a socket file says anything: only an answer does.

use anyhow::{Result, bail};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::Child;

use crate::http;

pub(crate) const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);

const POLL: Duration = Duration::from_millis(20);
/// Size of `sockaddr_un.sun_path` on Linux.
const SUN_PATH_MAX: usize = 108;
const LOG_TAIL: u64 = 2048;

/// Length of `log` now, so that an error can quote what this launch wrote.
pub(crate) fn log_len(log: &Path) -> u64 {
    std::fs::metadata(log).map(|m| m.len()).unwrap_or(0)
}

/// Waits until the Firecracker (or jailer) in `child` answers on `api`, which
/// it does once the microVM is running. `child` is gone on every `Err` return.
pub(crate) async fn wait_for_microvm(
    child: &mut Child,
    api: &Path,
    log: &Path,
    log_start: u64,
    timeout: Duration,
) -> Result<()> {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            bail!(
                "Firecracker exited during startup ({status}); see {}{}",
                log.display(),
                tail(log, log_start)
            );
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            let _ = child.kill().await;
            bail!(
                "Firecracker did not answer on {} within {timeout:?} and was killed; see {}{}",
                api.display(),
                log.display(),
                tail(log, log_start)
            );
        }
        let (path, _dir) = connectable(api);
        if http::request(&path, "GET", "/", None, remaining)
            .await
            .is_ok()
        {
            return Ok(());
        }
        tokio::time::sleep(POLL).await;
    }
}

/// A jail's socket can sit deeper than `sun_path` holds (Firecracker itself
/// binds the short in-jail path). Such a socket is reached through a
/// descriptor of its directory, which must outlive the connect.
pub(crate) fn connectable(api: &Path) -> (PathBuf, Option<File>) {
    if api.as_os_str().len() >= SUN_PATH_MAX
        && let (Some(parent), Some(name)) = (api.parent(), api.file_name())
        && let Ok(dir) = File::open(parent)
    {
        use std::os::fd::AsRawFd;
        let short = Path::new("/proc/self/fd")
            .join(dir.as_raw_fd().to_string())
            .join(name);
        return (short, Some(dir));
    }
    (api.to_path_buf(), None)
}

/// The last lines written to `log` after `start`, as a suffix for an error.
fn tail(log: &Path, start: u64) -> String {
    let read = || -> std::io::Result<Vec<u8>> {
        let mut file = File::open(log)?;
        let end = file.metadata()?.len();
        file.seek(SeekFrom::Start(start.max(end.saturating_sub(LOG_TAIL))))?;
        let mut bytes = Vec::new();
        file.take(LOG_TAIL).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let bytes = read().unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.is_empty() {
        return String::new();
    }
    format!(":\n{}", lines[lines.len().saturating_sub(4)..].join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluxvm_core::process::spawn_logged;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    async fn sh(script: &str, log: &Path) -> Child {
        spawn_logged("sh", &["-c".into(), script.into()], log)
            .await
            .unwrap()
    }

    fn answer_once(listener: UnixListener) {
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf).await;
            stream
                .write_all(b"HTTP/1.1 200 \r\nContent-Length: 2\r\n\r\n{}")
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_secs(30)).await;
        });
    }

    #[tokio::test]
    async fn an_exit_is_an_error_even_with_the_socket_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        let (api, log) = (dir.path().join("api.sock"), dir.path().join("vm.log"));
        std::fs::write(&log, "from an earlier boot\n").unwrap();
        // Bound and dropped: the file stays, nothing listens.
        drop(UnixListener::bind(&api).unwrap());
        let start = log_len(&log);
        let mut child = sh("echo cannot load kernel; exit 1", &log).await;
        let err = wait_for_microvm(&mut child, &api, &log, start, Duration::from_secs(10))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("exited during startup"), "{err}");
        assert!(err.contains("cannot load kernel"), "{err}");
        assert!(!err.contains("earlier boot"), "{err}");
    }

    #[tokio::test]
    async fn a_silent_process_is_killed_after_the_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let (api, log) = (dir.path().join("api.sock"), dir.path().join("vm.log"));
        let _listener = UnixListener::bind(&api).unwrap();
        let mut child = sh("exec sleep 30", &log).await;
        let err = wait_for_microvm(&mut child, &api, &log, 0, Duration::from_millis(300))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("did not answer"), "{err}");
        assert!(child.try_wait().unwrap().is_some(), "child must be reaped");
    }

    #[tokio::test]
    async fn an_answer_means_launched() {
        let dir = tempfile::tempdir().unwrap();
        let (api, log) = (dir.path().join("api.sock"), dir.path().join("vm.log"));
        let mut child = sh("exec sleep 30", &log).await;
        let bind_later = api.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            answer_once(UnixListener::bind(&bind_later).unwrap());
        });
        wait_for_microvm(&mut child, &api, &log, 0, Duration::from_secs(10))
            .await
            .unwrap();
        assert!(child.try_wait().unwrap().is_none());
        child.kill().await.unwrap();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_socket_deeper_than_sun_path_is_still_reached() {
        let dir = tempfile::tempdir().unwrap();
        let short = dir.path().join("s");
        std::fs::create_dir(&short).unwrap();
        let listener = UnixListener::bind(short.join("api.sock")).unwrap();
        let long = dir.path().join("l".repeat(120));
        std::fs::rename(&short, &long).unwrap();
        answer_once(listener);
        let log = dir.path().join("vm.log");
        let mut child = sh("exec sleep 30", &log).await;
        wait_for_microvm(
            &mut child,
            &long.join("api.sock"),
            &log,
            0,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        child.kill().await.unwrap();
    }
}
