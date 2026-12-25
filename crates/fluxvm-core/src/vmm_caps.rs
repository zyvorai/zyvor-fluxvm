// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Opt-in capability drop for a QEMU or Cloud Hypervisor child, applied
//! before exec. `FLUXVM_VMM_CAPS` unset (or `inherit`) changes nothing: the
//! monitor gets whatever the daemon has, which under `fluxvm.service` is
//! every capability. `none` leaves it with no capabilities, and a comma list
//! (`dac_read_search,net_admin`) keeps only those. The uid does not change.

/// What the monitor process keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmmCaps {
    /// Do not touch capabilities (the default).
    Inherit,
    /// Keep only these capabilities (bit N is capability N).
    Keep(u64),
}

pub const ENV: &str = "FLUXVM_VMM_CAPS";

/// Capability names in kernel number order (`linux/capability.h`).
const NAMES: [&str; 41] = [
    "chown",
    "dac_override",
    "dac_read_search",
    "fowner",
    "fsetid",
    "kill",
    "setgid",
    "setuid",
    "setpcap",
    "linux_immutable",
    "net_bind_service",
    "net_broadcast",
    "net_admin",
    "net_raw",
    "ipc_lock",
    "ipc_owner",
    "sys_module",
    "sys_rawio",
    "sys_chroot",
    "sys_ptrace",
    "sys_pacct",
    "sys_admin",
    "sys_boot",
    "sys_nice",
    "sys_resource",
    "sys_time",
    "sys_tty_config",
    "mknod",
    "lease",
    "audit_write",
    "audit_control",
    "setfcap",
    "mac_override",
    "mac_admin",
    "syslog",
    "wake_alarm",
    "block_suspend",
    "audit_read",
    "perfmon",
    "bpf",
    "checkpoint_restore",
];

/// Parse the `FLUXVM_VMM_CAPS` value. An unknown name is an error, so a typo
/// stops the VM from starting instead of leaving it unconfined.
pub fn parse(value: Option<&str>) -> Result<VmmCaps, String> {
    let value = value.unwrap_or("").trim().to_ascii_lowercase();
    match value.as_str() {
        "" | "inherit" => return Ok(VmmCaps::Inherit),
        "none" => return Ok(VmmCaps::Keep(0)),
        _ => {}
    }
    let mut mask = 0u64;
    for name in value.split(',').map(str::trim) {
        let short = name.strip_prefix("cap_").unwrap_or(name);
        let bit = NAMES
            .iter()
            .position(|n| *n == short)
            .ok_or_else(|| format!("{ENV}: unknown capability {name:?}"))?;
        mask |= 1 << bit;
    }
    Ok(VmmCaps::Keep(mask))
}

/// Read the setting. Call in the parent: reading the environment is not safe
/// inside `pre_exec`.
pub fn from_env() -> anyhow::Result<VmmCaps> {
    let value = match std::env::var(ENV) {
        Ok(v) => Some(v),
        Err(std::env::VarError::NotPresent) => None,
        Err(e) => anyhow::bail!("{ENV}: {e}"),
    };
    let caps = parse(value.as_deref()).map_err(anyhow::Error::msg)?;
    if caps != VmmCaps::Inherit && !cfg!(target_os = "linux") {
        anyhow::bail!("{ENV} is supported on Linux only");
    }
    Ok(caps)
}

/// Reduce this process to the capabilities in `keep` that it already has, and
/// set `no_new_privs`. Only for a forked child about to exec (no allocation).
///
/// `no_new_privs` is what makes the drop survive the exec: without it the
/// kernel gives uid 0 every capability in the bounding set again. It needs no
/// privilege, unlike trimming the bounding set (`CAP_SETPCAP`).
#[cfg(target_os = "linux")]
pub fn restrict(keep: u64) -> std::io::Result<()> {
    #[repr(C)]
    struct Header {
        version: u32,
        pid: libc::c_int,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Data {
        effective: u32,
        permitted: u32,
        inheritable: u32,
    }
    const LINUX_CAPABILITY_VERSION_3: u32 = 0x2008_0522;

    let mut header = Header {
        version: LINUX_CAPABILITY_VERSION_3,
        pid: 0,
    };
    let mut data = [Data {
        effective: 0,
        permitted: 0,
        inheritable: 0,
    }; 2];
    // SAFETY: version 3 takes a header and two data structs, both on the stack.
    if unsafe { libc::syscall(libc::SYS_capget, &mut header, data.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    for (i, d) in data.iter_mut().enumerate() {
        let kept = (keep >> (32 * i)) as u32 & d.permitted;
        *d = Data {
            effective: kept,
            permitted: kept,
            inheritable: kept,
        };
    }
    // SAFETY: plain prctl with integer arguments.
    if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: same layout as capget above.
    if unsafe { libc::syscall(libc::SYS_capset, &mut header, data.as_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn restrict(_keep: u64) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unset_changes_nothing() {
        assert_eq!(parse(None), Ok(VmmCaps::Inherit));
        assert_eq!(parse(Some("")), Ok(VmmCaps::Inherit));
        assert_eq!(parse(Some(" inherit ")), Ok(VmmCaps::Inherit));
    }

    #[test]
    fn names_map_to_kernel_numbers() {
        assert_eq!(parse(Some("none")), Ok(VmmCaps::Keep(0)));
        assert_eq!(
            parse(Some("CAP_NET_ADMIN, dac_read_search")),
            Ok(VmmCaps::Keep(1 << 12 | 1 << 2))
        );
        assert_eq!(parse(Some("sys_admin")), Ok(VmmCaps::Keep(1 << 21)));
        assert_eq!(
            parse(Some("checkpoint_restore")),
            Ok(VmmCaps::Keep(1 << 40))
        );
    }

    #[test]
    fn typos_are_errors() {
        assert!(parse(Some("net_admn")).is_err());
        assert!(parse(Some("net_admin,")).is_err());
        assert!(parse(Some("none,net_admin")).is_err());
        assert!(parse(Some("off")).is_err());
    }

    /// `(CapPrm, CapEff, NoNewPrivs)` out of `/proc/<pid>/status`.
    #[cfg(target_os = "linux")]
    fn read_status(status: &str) -> (u64, u64, u64) {
        let field = |name: &str, radix: u32| {
            let line = status.lines().find_map(|l| l.strip_prefix(name));
            u64::from_str_radix(line.expect(name).trim(), radix).expect(name)
        };
        (
            field("CapPrm:", 16),
            field("CapEff:", 16),
            field("NoNewPrivs:", 10),
        )
    }

    #[cfg(target_os = "linux")]
    async fn status_of_vmm(caps: VmmCaps) -> (u64, u64, u64) {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("vmm.log");
        let args = ["/proc/self/status".to_string()];
        let mut child = crate::process::spawn_vmm_with_caps("cat", &args, &log, None, None, caps)
            .await
            .unwrap();
        assert!(child.wait().await.unwrap().success());
        read_status(&std::fs::read_to_string(&log).unwrap())
    }

    // CI also runs these as root, the only case where the drop has something to take away.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn spawned_vmm_has_only_the_kept_capabilities() {
        let (own, _, _) = read_status(&std::fs::read_to_string("/proc/self/status").unwrap());
        // SAFETY: geteuid cannot fail.
        let root = unsafe { libc::geteuid() } == 0;

        assert_eq!(status_of_vmm(VmmCaps::Keep(0)).await, (0, 0, 1));

        let net_admin = 1u64 << 12;
        let kept = if root { own & net_admin } else { 0 };
        assert_eq!(
            status_of_vmm(VmmCaps::Keep(net_admin)).await,
            (kept, kept, 1)
        );

        if root {
            let (permitted, _, _) = status_of_vmm(VmmCaps::Inherit).await;
            assert_ne!(permitted, 0, "the default must not drop anything");
        }
    }
}
