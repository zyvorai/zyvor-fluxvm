// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! A Unix socket address holds a short path only, and most of a VM's sockets
//! live in `state_dir/instances/<id>/`. A `state_dir` that is too long makes
//! the VMM exit at once, so it is refused before anything is allocated.

use crate::{
    config::Config,
    model::{BackendKind, CreateVmRequest, StorageBackend},
};
use anyhow::{Result, bail};
use std::path::{Path, PathBuf};

/// Longest path a Unix socket can be bound or connected to: `sun_path` less its
/// terminating NUL.
pub const MAX_SOCKET_PATH: usize = if cfg!(target_os = "linux") { 107 } else { 103 };

const ID_LEN: usize = 36;

/// Longest `state_dir` for which `state_dir/instances/<id>/<name>` still fits.
pub const fn max_state_dir_len(name: &str) -> usize {
    MAX_SOCKET_PATH - ("/instances/".len() + ID_LEN + 1 + name.len())
}

/// Longest `run_dir` for which QEMU's `run_dir/qmp/<id>.sock` still fits.
pub const MAX_RUN_DIR_LEN: usize = MAX_SOCKET_PATH - ("/qmp/".len() + ID_LEN + ".sock".len());

/// The sockets that launching `req` binds below `workspace` (and `run_dir`).
fn socket_paths(cfg: &Config, req: &CreateVmRequest, workspace: &Path) -> Vec<PathBuf> {
    let agent = req.agent.as_ref().is_some_and(|a| a.enabled);
    let qga = req.qga.as_ref().is_some_and(|q| q.enabled);
    let mut names: Vec<String> = Vec::new();
    match req.backend {
        BackendKind::Qemu => {
            names.extend(["serial.sock".into(), "vnc.sock".into()]);
            if req.storage == StorageBackend::Nbd {
                names.push("nbd.sock".into());
            }
        }
        BackendKind::CloudHypervisor => {
            names.push("ch-api.sock".into());
            if agent {
                names.push("vsock.sock".into());
            }
        }
        // A jailed Firecracker binds short paths inside its chroot.
        BackendKind::Firecracker if !cfg.jailer.enabled => {
            names.push("firecracker.sock".into());
        }
        BackendKind::FluxVm => {
            names.push("fluxvm.sock".into());
            if cfg.fluxvm_engine == crate::config::FluxVmEngine::Firecracker {
                names.push("firecracker.sock".into());
            }
        }
        _ => return Vec::new(),
    }
    if matches!(
        req.backend,
        BackendKind::Qemu | BackendKind::CloudHypervisor
    ) {
        if qga {
            names.push("qga.sock".into());
        }
        if req.tpm.unwrap_or(false) {
            names.push("swtpm.sock".into());
        }
        if let Some(last) = req.shared_folders.len().checked_sub(1) {
            names.push(format!("virtiofs-{last}.sock"));
        }
    }
    names.into_iter().map(|n| workspace.join(n)).collect()
}

/// Refuses a VM whose sockets would not fit in a Unix socket address.
pub fn check_socket_paths(
    cfg: &Config,
    req: &CreateVmRequest,
    id: uuid::Uuid,
    workspace: &Path,
) -> Result<()> {
    let len = |p: &Path| p.as_os_str().len();
    let longest = socket_paths(cfg, req, workspace)
        .into_iter()
        .max_by_key(|p| len(p));
    if let Some(path) = longest
        && len(&path) > MAX_SOCKET_PATH
    {
        let over = len(&path) - MAX_SOCKET_PATH;
        bail!(
            "state_dir is too long: the Unix socket {} would be {} bytes and the limit is {MAX_SOCKET_PATH}; use a state_dir at least {over} bytes shorter than {} ({} bytes)",
            path.display(),
            len(&path),
            cfg.state_dir.display(),
            len(&cfg.state_dir),
        );
    }
    let qmp = cfg.run_dir.join("qmp").join(format!("{id}.sock"));
    if req.backend == BackendKind::Qemu && len(&qmp) > MAX_SOCKET_PATH {
        bail!(
            "run_dir is too long: QEMU's control socket {} would be {} bytes and the limit is {MAX_SOCKET_PATH}; use a run_dir of at most {MAX_RUN_DIR_LEN} bytes",
            qmp.display(),
            len(&qmp),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(backend: &str) -> CreateVmRequest {
        serde_json::from_value(serde_json::json!({
            "name": "t", "backend": backend, "image": "/i", "vcpus": 1, "memory_mib": 512,
            "network": {"mode": "none"}
        }))
        .unwrap()
    }

    fn check(state_dir_len: usize, backend: &str) -> Result<()> {
        let state_dir = PathBuf::from(format!("/{}", "s".repeat(state_dir_len - 1)));
        let id = uuid::Uuid::nil();
        let cfg = Config {
            state_dir: state_dir.clone(),
            run_dir: "/run/fluxvm".into(),
            ..Config::default()
        };
        check_socket_paths(
            &cfg,
            &req(backend),
            id,
            &state_dir.join("instances").join(id.to_string()),
        )
    }

    #[test]
    fn the_longest_state_dir_that_fits_is_accepted_and_one_more_byte_is_not() {
        for (backend, socket) in [
            ("qemu", "serial.sock"),
            ("cloud-hypervisor", "ch-api.sock"),
            ("firecracker", "firecracker.sock"),
        ] {
            let max = max_state_dir_len(socket);
            check(max, backend).unwrap();
            let err = check(max + 1, backend).unwrap_err().to_string();
            assert!(err.contains("state_dir is too long"), "{err}");
            assert!(err.contains(socket), "{err}");
        }
        #[cfg(target_os = "linux")]
        assert_eq!(max_state_dir_len("serial.sock"), 48);
    }

    #[test]
    fn a_long_run_dir_is_refused_for_qemu() {
        let cfg = Config {
            state_dir: "/s".into(),
            run_dir: format!("/{}", "r".repeat(MAX_RUN_DIR_LEN)).into(),
            ..Config::default()
        };
        let id = uuid::Uuid::nil();
        let err = check_socket_paths(&cfg, &req("qemu"), id, Path::new("/s/instances/x"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("run_dir is too long"), "{err}");
    }
}
