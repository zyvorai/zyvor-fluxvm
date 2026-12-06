// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Where the adapter listens. The Docker API has no authentication, so only a `0600` unix socket or a loopback
//! TCP address is accepted.

use axum::Router;
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListenAddr {
    Unix(PathBuf),
    Tcp(SocketAddr),
}

impl ListenAddr {
    /// `unix:///run/x.sock`, `unix:/run/x.sock`, `/run/x.sock`, `tcp://127.0.0.1:2375` or `127.0.0.1:2375`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err("empty Docker API listen address".into());
        }
        if let Some(p) = raw
            .strip_prefix("unix://")
            .or_else(|| raw.strip_prefix("unix:"))
        {
            return Self::unix(p);
        }
        if raw.starts_with('/') {
            return Self::unix(raw);
        }
        let hostport = raw.strip_prefix("tcp://").unwrap_or(raw);
        let addr: SocketAddr = hostport.parse().map_err(|_| {
            format!("invalid Docker API listen address {raw:?} (want unix:///path or tcp://127.0.0.1:PORT)")
        })?;
        if !addr.ip().is_loopback() {
            return Err(format!(
                "refusing to serve the unauthenticated Docker API on non-loopback {addr}; use 127.0.0.1 or a unix socket"
            ));
        }
        Ok(Self::Tcp(addr))
    }

    fn unix(p: &str) -> Result<Self, String> {
        let path = Path::new(p);
        if !path.is_absolute() {
            return Err(format!(
                "Docker API unix socket path must be absolute: {p:?}"
            ));
        }
        Ok(Self::Unix(path.to_path_buf()))
    }

    /// The `DOCKER_HOST` value a client uses for this address.
    pub fn docker_host(&self) -> String {
        match self {
            Self::Unix(p) => format!("unix://{}", p.display()),
            Self::Tcp(a) => format!("tcp://{a}"),
        }
    }
}

/// Bind `addr` and serve `app` until the process exits. A stale socket at a unix path is replaced; a socket that
/// still accepts connections, or any other file there, is an error.
pub async fn serve(addr: ListenAddr, app: Router) -> std::io::Result<()> {
    match addr {
        ListenAddr::Tcp(a) => {
            let listener = tokio::net::TcpListener::bind(a).await?;
            tracing::info!(addr = %a, "Docker API adapter listening");
            axum::serve(listener, app).await
        }
        #[cfg(unix)]
        ListenAddr::Unix(path) => {
            let listener = bind_unix(&path).await?;
            tracing::info!(path = %path.display(), "Docker API adapter listening");
            axum::serve(listener, app).await
        }
        #[cfg(not(unix))]
        ListenAddr::Unix(path) => Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            format!(
                "unix sockets are not supported on this platform: {}",
                path.display()
            ),
        )),
    }
}

/// Create the parent directory (private, `0700`) or vet an existing one, refuse a path that is live or not a
/// socket, then publish a `0600` socket at `path` atomically.
#[cfg(unix)]
async fn bind_unix(path: &Path) -> std::io::Result<tokio::net::UnixListener> {
    use std::io::{Error, ErrorKind};
    use std::os::unix::fs::{
        DirBuilderExt as _, FileTypeExt as _, MetadataExt as _, PermissionsExt as _,
    };

    let name = path
        .file_name()
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "socket path has no file name"))?;
    if let Some(parent) = path.parent() {
        match tokio::fs::symlink_metadata(parent).await {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(parent)?;
            }
            Err(e) => return Err(e),
            Ok(m) => {
                // SAFETY: geteuid has no preconditions and cannot fail.
                let euid = unsafe { libc::geteuid() };
                let mode = m.mode();
                let shared_ok = mode & 0o1000 != 0; // sticky, e.g. /tmp itself
                if m.file_type().is_symlink()
                    || !m.is_dir()
                    || (m.uid() != euid && m.uid() != 0)
                    || (mode & 0o022 != 0 && !shared_ok)
                {
                    return Err(Error::new(
                        ErrorKind::PermissionDenied,
                        format!(
                            "{} is not a private directory owned by this user",
                            parent.display()
                        ),
                    ));
                }
            }
        }
    }
    match tokio::fs::symlink_metadata(path).await {
        Ok(m) if m.file_type().is_socket() => {
            if tokio::net::UnixStream::connect(path).await.is_ok() {
                return Err(Error::new(
                    ErrorKind::AddrInUse,
                    format!("{} is already served by another process", path.display()),
                ));
            }
        }
        Ok(_) => {
            return Err(Error::new(
                ErrorKind::AlreadyExists,
                format!("{} exists and is not a socket", path.display()),
            ));
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    // Bind under a private temporary name, restrict it, then rename into place so the final path never exists
    // with wider permissions.
    let tmp = path.with_file_name(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id()
    ));
    let _ = tokio::fs::remove_file(&tmp).await;
    let listener = tokio::net::UnixListener::bind(&tmp)?;
    let published = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
        .and_then(|()| std::fs::rename(&tmp, path));
    if let Err(e) = published {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(listener)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unix_and_loopback_tcp() {
        let sock = ListenAddr::Unix("/run/fluxvm/docker-api.sock".into());
        assert_eq!(
            ListenAddr::parse("unix:///run/fluxvm/docker-api.sock"),
            Ok(sock.clone())
        );
        assert_eq!(
            ListenAddr::parse("unix:/run/fluxvm/docker-api.sock"),
            Ok(sock.clone())
        );
        assert_eq!(
            ListenAddr::parse(" /run/fluxvm/docker-api.sock "),
            Ok(sock.clone())
        );
        assert_eq!(sock.docker_host(), "unix:///run/fluxvm/docker-api.sock");
        let tcp = ListenAddr::parse("tcp://127.0.0.1:2375").unwrap();
        assert_eq!(tcp, ListenAddr::Tcp("127.0.0.1:2375".parse().unwrap()));
        assert_eq!(tcp.docker_host(), "tcp://127.0.0.1:2375");
        assert!(ListenAddr::parse("[::1]:2375").is_ok());
    }

    #[test]
    fn rejects_unsafe_or_malformed_addresses() {
        assert!(ListenAddr::parse("").is_err());
        assert!(ListenAddr::parse("unix://relative.sock").is_err());
        assert!(
            ListenAddr::parse("0.0.0.0:2375")
                .unwrap_err()
                .contains("non-loopback")
        );
        assert!(ListenAddr::parse("tcp://10.0.0.1:2375").is_err());
        assert!(ListenAddr::parse("localhost").is_err());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn refuses_to_replace_a_regular_file() {
        let dir =
            std::env::temp_dir().join(format!("fluxvm-docker-api-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        use std::os::unix::fs::PermissionsExt as _;
        // bind_unix refuses a group-writable parent, and create_dir_all follows the umask (0775 under 002).
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let file = dir.join("not-a-socket");
        std::fs::write(&file, b"keep me").unwrap();
        let err = serve(ListenAddr::Unix(file.clone()), Router::new())
            .await
            .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&file).unwrap(), b"keep me");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fxd-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn creates_private_dir_and_socket() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = scratch("perm");
        let sock = dir.join("docker.sock");
        let _l = bind_unix(&sock).await.unwrap();
        let dm = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        let sm = std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
        assert_eq!(dm, 0o700);
        assert_eq!(sm, 0o600);
        let leftovers = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(leftovers, 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn does_not_replace_a_live_socket() {
        let dir = scratch("live");
        let sock = dir.join("docker.sock");
        let first = bind_unix(&sock).await.unwrap();
        let err = bind_unix(&sock).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
        // The original is still reachable.
        assert!(tokio::net::UnixStream::connect(&sock).await.is_ok());
        drop(first);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn replaces_a_stale_socket() {
        let dir = scratch("stale");
        let sock = dir.join("docker.sock");
        drop(bind_unix(&sock).await.unwrap());
        assert!(bind_unix(&sock).await.is_ok());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rejects_a_group_or_world_writable_parent() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = scratch("open");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        let err = bind_unix(&dir.join("docker.sock")).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn rejects_a_symlinked_parent() {
        let dir = scratch("link");
        std::fs::create_dir_all(&dir).unwrap();
        let real = dir.join("real");
        std::fs::create_dir(&real).unwrap();
        let link = dir.join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let err = bind_unix(&link.join("docker.sock")).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
