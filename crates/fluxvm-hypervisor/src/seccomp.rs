// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use anyhow::Context;
use anyhow::Result;

/// Apply process hardening for the FluxVM hypervisor control plane.
///
/// On Linux: `PR_SET_NO_NEW_PRIVS`, disable core dumps, then install a
/// seccomp-bpf allowlist via `seccompiler` (KillProcess on mismatch).
pub fn apply_minimal() -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        unsafe {
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                tracing::warn!(
                    error = %std::io::Error::last_os_error(),
                    "PR_SET_NO_NEW_PRIVS failed"
                );
            }
            libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
        }
        #[cfg(target_arch = "x86_64")]
        apply_seccomp_filter().context("installing seccomp-bpf filter")?;
        // The allowlist names x86_64 syscalls (open, stat, poll, fork, arch_prctl, ...) and TargetArch::x86_64. This
        // hypervisor only runs VMs on x86_64 (see kvm.rs); elsewhere it just has to compile, so no filter is installed.
        #[cfg(not(target_arch = "x86_64"))]
        tracing::warn!("seccomp allowlist is only defined for x86_64; no filter installed on this architecture");
    }
    Ok(())
}

/// Syscalls the hypervisor may make; everything else is KillProcess.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const ALLOWED_SYSCALLS: &[i64] = &[
    libc::SYS_read,
    libc::SYS_write,
    libc::SYS_open,
    libc::SYS_close,
    libc::SYS_stat,
    libc::SYS_fstat,
    libc::SYS_lstat,
    libc::SYS_poll,
    libc::SYS_lseek,
    libc::SYS_mmap,
    libc::SYS_mprotect,
    libc::SYS_munmap,
    libc::SYS_brk,
    libc::SYS_rt_sigaction,
    libc::SYS_rt_sigprocmask,
    libc::SYS_rt_sigreturn,
    libc::SYS_ioctl,
    libc::SYS_pread64,
    libc::SYS_pwrite64,
    libc::SYS_readv,
    libc::SYS_writev,
    libc::SYS_access,
    libc::SYS_pipe,
    libc::SYS_select,
    libc::SYS_sched_yield,
    libc::SYS_mremap,
    libc::SYS_msync,
    libc::SYS_madvise,
    libc::SYS_dup,
    libc::SYS_dup2,
    libc::SYS_nanosleep,
    libc::SYS_getpid,
    libc::SYS_socket,
    libc::SYS_connect,
    libc::SYS_accept,
    libc::SYS_sendto,
    libc::SYS_recvfrom,
    libc::SYS_sendmsg,
    libc::SYS_recvmsg,
    libc::SYS_shutdown,
    libc::SYS_bind,
    libc::SYS_listen,
    libc::SYS_getsockname,
    libc::SYS_getpeername,
    libc::SYS_socketpair,
    libc::SYS_setsockopt,
    libc::SYS_getsockopt,
    libc::SYS_clone,
    libc::SYS_fork,
    libc::SYS_vfork,
    libc::SYS_execve,
    libc::SYS_exit,
    libc::SYS_wait4,
    libc::SYS_kill,
    libc::SYS_uname,
    libc::SYS_fcntl,
    libc::SYS_flock,
    libc::SYS_fsync,
    libc::SYS_fdatasync,
    libc::SYS_truncate,
    libc::SYS_ftruncate,
    libc::SYS_getcwd,
    libc::SYS_chdir,
    libc::SYS_rename,
    libc::SYS_mkdir,
    libc::SYS_rmdir,
    libc::SYS_unlink,
    libc::SYS_readlink,
    libc::SYS_chmod,
    libc::SYS_fchmod,
    // jailer::apply() (paired 1:1 with this filter -- see
    // guest.rs's `jailer: cfg.seccomp`) unshare()s new namespaces
    // unconditionally, and chroot()s / setuid()s / setgid()s when
    // FLUXVM_JAILER_CHROOT/_UID/_GID are set. None of these were
    // in this allowlist, so any KVM-engine boot through the real
    // control plane (which always requests seccomp) was an
    // instant SIGSYS the moment the jailer ran -- confirmed via
    // strace against a real `fluxctl create` on the lab host.
    libc::SYS_unshare,
    libc::SYS_chroot,
    libc::SYS_setuid,
    libc::SYS_setgid,
    libc::SYS_chown,
    libc::SYS_umask,
    libc::SYS_gettimeofday,
    libc::SYS_getrlimit,
    libc::SYS_getuid,
    libc::SYS_getgid,
    libc::SYS_geteuid,
    libc::SYS_getegid,
    libc::SYS_getppid,
    libc::SYS_setsid,
    libc::SYS_capget,
    libc::SYS_capset,
    libc::SYS_sigaltstack,
    libc::SYS_arch_prctl,
    libc::SYS_prctl,
    libc::SYS_setrlimit,
    libc::SYS_sync,
    libc::SYS_gettid,
    libc::SYS_futex,
    libc::SYS_sched_setaffinity,
    libc::SYS_sched_getaffinity,
    libc::SYS_set_tid_address,
    libc::SYS_clock_gettime,
    libc::SYS_clock_nanosleep,
    // The cgroup freezer (`fluxctl freeze`/`thaw`) freezes the VM scope, which includes this
    // process. Threads sleeping in futex/ppoll/epoll_wait/nanosleep are interrupted and, on
    // thaw, the kernel re-enters them through restart_syscall(2) -- a syscall no libc caller
    // ever makes itself, so it is easy to miss. Without it the first thaw is an instant
    // SIGSYS (audit type=1326, syscall=219) and the control socket goes dead.
    libc::SYS_restart_syscall,
    libc::SYS_exit_group,
    libc::SYS_epoll_wait,
    libc::SYS_epoll_ctl,
    libc::SYS_tgkill,
    libc::SYS_openat,
    libc::SYS_mkdirat,
    libc::SYS_newfstatat,
    libc::SYS_unlinkat,
    libc::SYS_renameat,
    libc::SYS_faccessat,
    libc::SYS_ppoll,
    libc::SYS_set_robust_list,
    libc::SYS_get_robust_list,
    libc::SYS_epoll_create1,
    libc::SYS_dup3,
    libc::SYS_pipe2,
    libc::SYS_prlimit64,
    libc::SYS_setns,
    libc::SYS_getrandom,
    libc::SYS_memfd_create,
    libc::SYS_statx,
    libc::SYS_clone3,
    libc::SYS_close_range,
    libc::SYS_rseq,
    libc::SYS_epoll_pwait,
    // Newer libc and mio versions wait with these; without them the VMM dies
    // of SIGSYS on a toolchain bump instead of on a code change.
    libc::SYS_epoll_pwait2,
    libc::SYS_pselect6,
    libc::SYS_accept4,
    libc::SYS_eventfd2,
    // FLUXVM_KVM_UFFD=1 demand-paged restore (uffd.rs); without it the
    // opt-in would SIGSYS the process instead of falling back.
    libc::SYS_userfaultfd,
    libc::SYS_fallocate,
    // Snapshot save stages files in a temp directory and removes it with
    // std::fs::remove_dir_all (getdents64); statfs/fstatfs/copy_file_range
    // keep std's copy helpers working.
    libc::SYS_getdents,
    libc::SYS_getdents64,
    libc::SYS_statfs,
    libc::SYS_fstatfs,
    libc::SYS_copy_file_range,
];

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn apply_seccomp_filter() -> Result<()> {
    use seccompiler::{apply_filter, BpfProgram, SeccompAction, SeccompFilter, TargetArch};
    use std::collections::BTreeMap;

    let allowed = ALLOWED_SYSCALLS;

    let map: BTreeMap<i64, Vec<seccompiler::SeccompRule>> =
        allowed.iter().map(|&nr| (nr, vec![])).collect();

    let filter = SeccompFilter::new(
        map,
        SeccompAction::KillProcess,
        SeccompAction::Allow,
        TargetArch::x86_64,
    )
    .map_err(|e| anyhow::anyhow!("building seccomp filter: {e:?}"))?;
    let prog: BpfProgram = filter
        .try_into()
        .map_err(|e| anyhow::anyhow!("compiling seccomp filter: {e:?}"))?;
    apply_filter(&prog).map_err(|e| anyhow::anyhow!("applying seccomp filter: {e:?}"))?;
    tracing::info!("seccomp-bpf allowlist installed");
    Ok(())
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod tests {
    use super::ALLOWED_SYSCALLS;

    #[test]
    fn allows_restart_syscall_for_cgroup_thaw() {
        // Regression: thaw after `fluxctl freeze` restarts interrupted sleeps via restart_syscall.
        assert!(ALLOWED_SYSCALLS.contains(&libc::SYS_restart_syscall));
    }

    #[test]
    fn allows_signal_return_and_sleep_paths() {
        for nr in [
            libc::SYS_rt_sigreturn,
            libc::SYS_futex,
            libc::SYS_ppoll,
            libc::SYS_epoll_wait,
            libc::SYS_nanosleep,
        ] {
            assert!(ALLOWED_SYSCALLS.contains(&nr), "syscall {nr} missing");
        }
    }
    #[test]
    fn allows_the_newer_wait_syscalls() {
        for nr in [libc::SYS_pselect6, libc::SYS_epoll_pwait2] {
            assert!(ALLOWED_SYSCALLS.contains(&nr), "syscall {nr} missing");
        }
    }
}
