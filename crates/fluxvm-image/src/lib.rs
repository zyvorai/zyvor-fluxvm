// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

pub mod advisory;
pub mod builtin;
pub mod catalog;
pub mod cloudinit;
pub mod image_load;
pub mod import;
mod import_guard;
pub mod ipsw;
pub mod oci;
pub mod oci_boot;
pub mod oci_manage;
pub mod oci_push;
pub mod oci_registry;
pub mod ova;
mod qcow2;
pub mod qga;
pub mod raw_ext4;
pub mod sbom;
mod selinux;
pub mod storage;
pub mod supply;
pub mod tart;
pub mod vm_artifact;
mod vmdk;
mod vmdk_descriptor;
pub mod windows;

pub use windows::{FirewallPort, RunOnceEntry, WindowsAgentSpec, WindowsCustomize, WindowsScript};

use anyhow::{Context, Result, bail};
use fluxvm_core::{config::Config, model::BackendKind, process::run_checked};
use import_guard::DiskKind;
pub use import_guard::{
    check_linked_files, check_named_files, check_overlay_files, disk_source_format,
};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};
use tokio::{fs as async_fs, io::AsyncWriteExt};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildImageRequest {
    pub source: String,
    pub output: PathBuf,
    #[serde(default = "default_format")]
    pub format: String,
    #[serde(default)]
    pub size_gib: Option<u64>,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub hostname: Option<String>,
    #[serde(default)]
    pub packages: Vec<String>,
    #[serde(default)]
    pub commands: Vec<String>,
    #[serde(default)]
    pub ssh_key: Option<String>,
    /// Files to place directly into the image (e.g. a compiled
    /// `fluxvm-guest-agent` binary and its systemd unit). Applied via
    /// `guestkit` — a host-side file's permission bits are preserved on
    /// copy, so a binary already marked executable stays executable; no
    /// separate chmod step is needed.
    #[serde(default)]
    pub copy_in: Vec<CopyIn>,
    /// systemd unit names to `systemctl enable` via guestkit's chroot
    /// command exec, in the same session as every other customization step.
    #[serde(default)]
    pub enable_services: Vec<String>,
    /// Offline Windows customization (registry plans + Zyvor/GuestKit agent).
    /// Mutually exclusive with Linux-only fields (`packages`, `commands`,
    /// `enable_services`, `ssh_key`, top-level `hostname`).
    #[serde(default)]
    pub windows: Option<WindowsCustomize>,
}
fn default_format() -> String {
    "qcow2".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CopyIn {
    pub src: PathBuf,
    pub dest: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BuildImageResult {
    pub output: PathBuf,
    pub format: String,
}

pub(crate) async fn fetch_if_needed(cfg: &Config, source: &str) -> Result<PathBuf> {
    if !source.starts_with("http://") && !source.starts_with("https://") {
        return Ok(PathBuf::from(source));
    }
    let downloads = cfg.state_dir.join("downloads");
    fs::create_dir_all(&downloads)?;
    let name = source
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("base.img");
    let dest = downloads.join(name);
    if dest.exists() {
        return Ok(dest);
    }
    let mut resp = Client::new().get(source).send().await?.error_for_status()?;
    let mut f = async_fs::File::create(&dest).await?;
    while let Some(chunk) = resp.chunk().await? {
        f.write_all(&chunk).await?;
    }
    Ok(dest)
}

pub(crate) fn verify_sha256(path: &Path, wanted: &str) -> Result<()> {
    let bytes = fs::read(path)?;
    let got = hex::encode(Sha256::digest(&bytes));
    if !got.eq_ignore_ascii_case(wanted) {
        bail!("sha256 mismatch: expected {wanted}, got {got}");
    }
    Ok(())
}

/// A raw disk can only grow; say how large it has to be.
fn check_not_shrinking(size_gib: u64, source_bytes: u64) -> Result<()> {
    const GIB: u64 = 1024 * 1024 * 1024;
    if size_gib.saturating_mul(GIB) < source_bytes {
        bail!(
            "requested disk size of {size_gib} GiB is smaller than the source image ({source_bytes} bytes): ask for at least {} GiB",
            source_bytes.div_ceil(GIB)
        );
    }
    Ok(())
}

pub async fn build_image(cfg: &Config, req: &BuildImageRequest) -> Result<BuildImageResult> {
    let src = fetch_if_needed(cfg, &req.source).await?;
    if let Some(hash) = &req.sha256 {
        verify_sha256(&src, hash)?;
    }
    if let Some(parent) = req.output.parent() {
        fs::create_dir_all(parent)?;
    }

    convert_image(cfg, &src, &req.output, &req.format).await?;
    if let Some(size) = req.size_gib {
        if req.format == "raw" {
            let new_len = size
                .checked_mul(1024 * 1024 * 1024)
                .context("disk size overflow")?;
            let output = fs::OpenOptions::new().write(true).open(&req.output)?;
            check_not_shrinking(size, output.metadata()?.len())?;
            output.set_len(new_len)?;
        } else {
            run_checked(
                &cfg.qemu_img_binary,
                &[
                    "resize".into(),
                    "-f".into(),
                    req.format.clone(),
                    req.output.display().to_string(),
                    format!("{}G", size),
                ],
            )
            .await?;
        }
    }

    if let Some(win) = &req.windows {
        validate_windows_vs_linux(req)?;
        if windows_needs_customize(win) {
            let image = req.output.clone();
            let win = win.clone();
            tokio::task::spawn_blocking(move || windows::customize_windows_blocking(&image, &win))
                .await
                .context("windows customize worker thread panicked")??;
        }
    } else {
        let needs_customize = !req.copy_in.is_empty()
            || !req.enable_services.is_empty()
            || req.hostname.is_some()
            || !req.packages.is_empty()
            || !req.commands.is_empty()
            || req.ssh_key.is_some();
        if needs_customize {
            customize_image(req.output.clone(), req.clone()).await?;
        }
    }
    Ok(BuildImageResult {
        output: req.output.clone(),
        format: req.format.clone(),
    })
}

fn windows_needs_customize(win: &WindowsCustomize) -> bool {
    win.hostname.is_some()
        || win.enable_rdp
        || win.enable_winrm
        || !win.firewall_open.is_empty()
        || !win.firewall_close.is_empty()
        || !win.scripts.is_empty()
        || !win.run_once.is_empty()
        || win.password.is_some()
        || win.agent.is_some()
}

fn validate_windows_vs_linux(req: &BuildImageRequest) -> Result<()> {
    let mut bad = Vec::new();
    if req.hostname.is_some() {
        bad.push("hostname (use windows.hostname)");
    }
    if !req.packages.is_empty() {
        bad.push("packages");
    }
    if !req.commands.is_empty() {
        bad.push("commands");
    }
    if !req.enable_services.is_empty() {
        bad.push("enable_services");
    }
    if req.ssh_key.is_some() {
        bad.push("ssh_key");
    }
    if !req.copy_in.is_empty() {
        bad.push("copy_in");
    }
    if !bad.is_empty() {
        bail!(
            "windows{{}} customize cannot be combined with Linux-only fields: {}",
            bad.join(", ")
        );
    }
    Ok(())
}

#[cfg(test)]
mod windows_validate_tests {
    use super::*;
    use std::path::PathBuf;

    fn base_req() -> BuildImageRequest {
        BuildImageRequest {
            source: "/tmp/win.qcow2".into(),
            output: PathBuf::from("/tmp/out.qcow2"),
            format: "qcow2".into(),
            size_gib: None,
            sha256: None,
            hostname: None,
            packages: vec![],
            commands: vec![],
            ssh_key: None,
            copy_in: vec![],
            enable_services: vec![],
            windows: Some(WindowsCustomize {
                enable_rdp: true,
                ..Default::default()
            }),
        }
    }

    #[test]
    fn rejects_mixed_linux_fields() {
        let mut req = base_req();
        req.packages = vec!["curl".into()];
        assert!(validate_windows_vs_linux(&req).is_err());
    }

    #[test]
    fn the_private_dev_goes_over_a_real_directory_and_creates_a_missing_one() {
        let root = tempfile::tempdir().unwrap();
        let dev = root.path().join("dev");
        assert_eq!(guest_dev_dir(root.path()).unwrap(), (dev.clone(), true));
        assert!(dev.is_dir());
        // The image's own /dev, and what is in it, is left alone and not reported as ours to remove.
        fs::write(dev.join("null"), b"shipped").unwrap();
        assert_eq!(guest_dev_dir(root.path()).unwrap(), (dev.clone(), false));
        assert_eq!(fs::read(dev.join("null")).unwrap(), b"shipped");
    }

    #[test]
    fn the_private_dev_is_refused_over_a_symlink_or_a_file() {
        // A symlink in an untrusted image would send the mount somewhere on the host.
        let outside = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("dev")).unwrap();
        assert!(guest_dev_dir(root.path()).is_err());
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("dev"), b"").unwrap();
        assert!(guest_dev_dir(root.path()).is_err());
    }

    #[test]
    fn accepts_windows_only() {
        assert!(validate_windows_vs_linux(&base_req()).is_ok());
    }
}

/// Applies every customization field on `req` (`copy_in`, `enable_services`,
/// `hostname`, `packages`, `commands`, `ssh_key`) in one **guestkit** session
/// (`qemu-nbd` mount + chroot). Do **not** use libguestfs / virt-customize /
/// guestfish — FluxVM image work goes through guestkit only. `Guestfs`
/// methods are synchronous/blocking, so this runs on a blocking-pool thread
/// rather than stalling the async runtime for however long the mount+customize
/// takes.
///
/// **Known limitation**: `guestkit::Guestfs::command` chroots without
/// bind-mounting `/proc`, `/sys`, or `/dev` from the host first (unlike a
/// full booted guest); only a private `/dev` with the basic devices is
/// mounted, see [`ChrootDev`]. Simple packages install fine; a package whose
/// postinst script depends on `/proc` (common for kernel/systemd-adjacent
/// packages) can fail here. No workaround today beyond passing an equivalent
/// `commands` entry that bind-mounts what a specific package needs before
/// installing it.
async fn customize_image(image: PathBuf, req: BuildImageRequest) -> Result<()> {
    tokio::task::spawn_blocking(move || customize_image_blocking(&image, &req))
        .await
        .context("guestkit worker thread panicked")?
}

/// Orders fstab mountpoints shallowest-first (`/` before `/boot` before
/// `/boot/efi`) so each mount's target directory already exists under an
/// already-mounted parent by the time it's attempted. `HashMap` iteration
/// order is arbitrary, and mounting a nested mountpoint before its parent
/// is mounted read-write fails outright: found live against a stock
/// Ubuntu 24.04 image, where mounting `LABEL=UEFI` at `/boot/efi` before
/// `/` failed `mkdir`ing `/boot/efi` (never pre-created in that image)
/// against a root still mounted read-only from `inspect_get_mountpoints`'s
/// own fstab-reading probe.
fn depth_ordered_mounts(mounts: HashMap<String, String>) -> Vec<(String, String)> {
    let mut mounts: Vec<(String, String)> = mounts.into_iter().collect();
    mounts.sort_by_key(|(mountpoint, _)| mountpoint.split('/').filter(|c| !c.is_empty()).count());
    mounts
}

fn customize_image_blocking(image: &Path, req: &BuildImageRequest) -> Result<()> {
    use guestkit::Guestfs;

    let mut g = Guestfs::new().context("creating guestkit handle")?;
    g.add_drive(image)
        .with_context(|| format!("adding drive {}", image.display()))?;
    g.launch().context("launching guestfs")?;

    let roots = g.inspect_os().context("inspecting guest OS")?;
    let root = roots
        .first()
        .context("no operating system found in image")?
        .clone();
    let mounts = g
        .inspect_get_mountpoints(&root)
        .context("getting mountpoints")?;
    for (mountpoint, device) in &depth_ordered_mounts(mounts) {
        g.mount(device, mountpoint)
            .with_context(|| format!("mounting {device} at {mountpoint}"))?;
    }

    for file in &req.copy_in {
        let src = file
            .src
            .to_str()
            .context("copy_in src path is not valid UTF-8")?;
        g.upload(src, &file.dest)
            .with_context(|| format!("copying {} to {} in image", file.src.display(), file.dest))?;
    }

    if let Some(hostname) = &req.hostname {
        g.write("/etc/hostname", format!("{hostname}\n").as_bytes())
            .context("writing /etc/hostname")?;
    }

    if !req.packages.is_empty() || !req.commands.is_empty() || !req.enable_services.is_empty() {
        // Everything here runs the guest's own programs (`systemctl enable` can run shell scripts too). Dropped, and so
        // unmounted, before the guest filesystems are.
        let _dev = ChrootDev::mount(&guest_root(&g)?)?;

        if !req.packages.is_empty() {
            install_packages_with_dns(&mut g, &req.packages)?;
        }
        for cmd in &req.commands {
            g.sh_raw(cmd)
                .with_context(|| format!("running command: {cmd}"))?;
        }
        for service in &req.enable_services {
            g.command(&["systemctl", "enable", service])
                .with_context(|| format!("enabling {service}"))?;
        }
    }

    if let Some(key) = &req.ssh_key {
        inject_ssh_key(&mut g, key)?;
    }

    // Last, so it covers everything written above. The host does not run the guest's SELinux policy.
    let written: Vec<&str> = req.copy_in.iter().map(|f| f.dest.as_str()).collect();
    selinux::label(&mut g, &written, selinux::Scope::NamedAndUnlabeled)?;

    let _ = g.umount_all();
    g.shutdown().context("shutting down guestfs")?;
    Ok(())
}

/// Where the guest's root filesystem is mounted on the host: the shortest of guestkit's mountpoints.
fn guest_root(g: &guestkit::Guestfs) -> Result<PathBuf> {
    g.mountpoints()
        .context("listing guest mountpoints")?
        .values()
        .min_by_key(|mountpoint| mountpoint.len())
        .map(PathBuf::from)
        .context("no guest filesystem is mounted")
}

/// The guest's `/dev` as a host path, and whether it had to be created. Anything but a real directory is refused.
fn guest_dev_dir(root: &Path) -> Result<(PathBuf, bool)> {
    let dev = root.join("dev");
    match fs::symlink_metadata(&dev) {
        Ok(meta) if meta.is_dir() => Ok((dev, false)),
        Ok(_) => bail!("/dev in the image is not a directory"),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(&dev).context("creating /dev in the image")?;
            Ok((dev, true))
        }
        Err(e) => Err(e).context("reading /dev in the image"),
    }
}

/// Device nodes of the private `/dev`: name, major, minor.
#[cfg(target_os = "linux")]
const CHROOT_DEVICES: [(&str, u32, u32); 5] = [
    ("null", 1, 3),
    ("zero", 1, 5),
    ("full", 1, 7),
    ("random", 1, 8),
    ("urandom", 1, 9),
];

/// A private `/dev` (a tmpfs with the basic device nodes) mounted over the guest's while its programs run, and unmounted
/// on drop. A cloud image's own `/dev` cannot serve: guestkit mounts guest disks `nodev`, so a device node on them cannot
/// be opened, and `apt`'s unprivileged `_apt` user failed with "cannot create /dev/null: Permission denied". Nothing
/// written here reaches the output image.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct ChrootDev {
    dir: PathBuf,
    created: bool,
}

#[cfg(target_os = "linux")]
impl ChrootDev {
    fn mount(root: &Path) -> Result<Self> {
        use std::os::unix::{ffi::OsStrExt, fs::PermissionsExt};

        let (dir, created) = guest_dev_dir(root)?;
        let target = std::ffi::CString::new(dir.as_os_str().as_bytes())?;
        // SAFETY: every pointer is a NUL-terminated string that outlives the call.
        let rc = unsafe {
            libc::mount(
                c"tmpfs".as_ptr(),
                target.as_ptr(),
                c"tmpfs".as_ptr(),
                libc::MS_NOSUID | libc::MS_NOEXEC,
                c"mode=0755,size=16m".as_ptr().cast(),
            )
        };
        if rc != 0 {
            let error = std::io::Error::last_os_error();
            if created {
                let _ = fs::remove_dir(&dir);
            }
            return Err(error).context("mounting a private /dev in the image");
        }
        let this = Self { dir, created };
        for (name, major, minor) in CHROOT_DEVICES {
            let node = this.dir.join(name);
            let path = std::ffi::CString::new(node.as_os_str().as_bytes())?;
            // SAFETY: `path` is a NUL-terminated string that outlives the call.
            let rc = unsafe {
                libc::mknod(
                    path.as_ptr(),
                    libc::S_IFCHR | 0o666,
                    libc::makedev(major, minor),
                )
            };
            if rc != 0 {
                return Err(std::io::Error::last_os_error())
                    .with_context(|| format!("creating /dev/{name} in the image"));
            }
            // The umask applies to mknod.
            fs::set_permissions(&node, fs::Permissions::from_mode(0o666))
                .with_context(|| format!("opening up /dev/{name} in the image"))?;
        }
        // Shell scripts' `<(...)` (dracut) opens /dev/fd.
        for (name, to) in [
            ("fd", "/proc/self/fd"),
            ("stdin", "/proc/self/fd/0"),
            ("stdout", "/proc/self/fd/1"),
            ("stderr", "/proc/self/fd/2"),
        ] {
            std::os::unix::fs::symlink(to, this.dir.join(name))
                .with_context(|| format!("linking /dev/{name} in the image"))?;
        }
        Ok(this)
    }
}

#[cfg(target_os = "linux")]
impl Drop for ChrootDev {
    fn drop(&mut self) {
        use std::os::unix::ffi::OsStrExt;
        if let Ok(target) = std::ffi::CString::new(self.dir.as_os_str().as_bytes()) {
            // Detached at once even if a process the guest left behind still holds a file in it.
            // SAFETY: `target` is a NUL-terminated string that outlives the call.
            if unsafe { libc::umount2(target.as_ptr(), libc::MNT_DETACH) } != 0 {
                tracing::warn!(
                    "unmounting {}: {}",
                    self.dir.display(),
                    std::io::Error::last_os_error()
                );
                return;
            }
        }
        if self.created {
            let _ = fs::remove_dir(&self.dir);
        }
    }
}

/// guestkit's chroot customization is Linux-only.
#[cfg(not(target_os = "linux"))]
impl ChrootDev {
    fn mount(root: &Path) -> Result<Self> {
        let (dir, created) = guest_dev_dir(root)?;
        let _ = Self { dir, created };
        bail!("running programs inside an image needs Linux")
    }
}

/// Installs `packages`, temporarily staging the host's `/etc/resolv.conf`
/// into the guest first. `guestkit`'s chroot exec (see [`install_packages`])
/// runs in the host's network namespace, but every package manager still
/// resolves hostnames using the *guest's own* `/etc/resolv.conf` — and on a
/// stock cloud image that's a symlink to `/run/systemd/resolve/...`, which
/// doesn't exist outside a running systemd instance. Without a real
/// `/etc/resolv.conf` in place, every fetch fails with "Temporary failure
/// resolving" (confirmed against a real Ubuntu 24.04 image) even though
/// networking itself works fine. The staged file is removed afterward
/// (restored, if the guest had a real, non-symlink one of its own) — cloud
/// images regenerate their own resolver config on first boot regardless.
fn install_packages_with_dns(g: &mut guestkit::Guestfs, packages: &[String]) -> Result<()> {
    let original = g.read_file("/etc/resolv.conf").ok();
    let host_resolv = fs::read("/etc/resolv.conf").context("reading host /etc/resolv.conf")?;
    // A stock cloud image's /etc/resolv.conf is typically a *dangling*
    // symlink (e.g. to /run/systemd/resolve/stub-resolv.conf, which doesn't
    // exist outside a running systemd instance). `Guestfs::rm`/`write`
    // resolve the guest path to a host path but then use plain `fs`
    // calls, which follow symlinks — for a dangling one that means ENOENT,
    // and for a non-dangling absolute-target one it would mean writing
    // through the raw target path on the *host*, escaping the mount
    // entirely. Removing it via a chroot `rm -f` first sidesteps both: the
    // chroot resolves the path against the guest root, not the host's.
    let _ = g.command(&["rm", "-f", "/etc/resolv.conf"]);
    g.write("/etc/resolv.conf", &host_resolv)
        .context("staging /etc/resolv.conf for package install")?;

    let result = install_packages(g, packages);

    let _ = g.command(&["rm", "-f", "/etc/resolv.conf"]);
    if let Some(bytes) = &original {
        let _ = g.write("/etc/resolv.conf", bytes);
    }
    result
}

/// Installs `packages` via the guest's own package manager. The manager is
/// detected by actually exec'ing `command -v <tool>` inside the chroot
/// (`apt-get`/`tdnf`/`dnf`/`yum`/`pacman`, checked in that order) rather
/// than via `guestkit`'s `inspect_get_package_management`, whose
/// presence-check constructs `<root>/usr/bin/<tool>` from the abstract
/// device-rooted `root` identifier `inspect_os` returns — that string isn't
/// a real filesystem path, so the check always misses even when the binary
/// is genuinely installed (confirmed against a real Ubuntu 24.04 image,
/// which has `/usr/bin/apt` but was reported as `dpkg`). Exec'ing inside
/// the chroot sidesteps that bug entirely.
fn install_packages(g: &mut guestkit::Guestfs, packages: &[String]) -> Result<()> {
    let pkgs: Vec<&str> = packages.iter().map(String::as_str).collect();
    let tool = ["apt-get", "tdnf", "dnf", "yum", "pacman"]
        .into_iter()
        .find(|tool| {
            g.command(&["sh", "-c", &format!("command -v {tool}")])
                .map(|out| !out.trim().is_empty())
                .unwrap_or(false)
        });
    match tool {
        Some("apt-get") => {
            g.command(&["apt-get", "update"])
                .context("apt-get update")?;
            let mut args = vec!["apt-get", "install", "-y"];
            args.extend(pkgs);
            g.command(&args).context("apt-get install")?;
        }
        Some(t @ ("tdnf" | "dnf" | "yum")) => {
            let mut args = vec![t, "install", "-y"];
            args.extend(pkgs);
            g.command(&args).context("package install")?;
        }
        Some("pacman") => {
            // A fresh Arch image ships with an empty pacman keyring, so
            // every install fails signature verification until it's
            // initialized — real, standard Arch chroot bootstrapping, not
            // specific to this bare chroot (confirmed against a real Arch
            // Linux cloud image).
            g.command(&["pacman-key", "--init"])
                .context("pacman-key --init")?;
            g.command(&["pacman-key", "--populate", "archlinux"])
                .context("pacman-key --populate")?;
            let mut args = vec!["pacman", "-Sy", "--noconfirm"];
            args.extend(pkgs);
            let result = with_staged_mtab(g, |g| {
                g.command(&args).context("pacman install").map(|_| ())
            });
            // pacman-key/pacman spawn a gpg-agent that double-forks and
            // detaches, inheriting the chroot's root directory — guestkit's
            // chroot exec only waits on the direct child, so the detached
            // agent leaks with open files under the mount, which blocks
            // the unmount at the end of customize_image_blocking. There's
            // no PID namespace isolation (chroot doesn't create one), so
            // it's a real, host-visible process — reap it with a host-side
            // `pkill`, not `g.command`: a `pkill` run *inside* the chroot
            // needs `/proc` to enumerate processes, which this bare chroot
            // doesn't have (the same limitation noted on
            // `customize_image_blocking`), so it would silently match
            // nothing. Pattern is scoped to pacman-key's specific homedir
            // to avoid touching an unrelated gpg-agent on the host.
            let _ = std::process::Command::new("pkill")
                .args(["-9", "-f", "gpg-agent --homedir /etc/pacman.d/gnupg"])
                .status();
            result?;
        }
        _ => bail!(
            "cannot install packages: no supported package manager found in the guest \
             (checked apt-get/tdnf/dnf/yum/pacman) — install them via an equivalent \
             `commands` entry instead"
        ),
    }
    Ok(())
}

/// Runs `f` with a synthetic `/etc/mtab` in place, restoring/removing it
/// afterward. `pacman` refuses to run at all without a readable
/// `/etc/mtab` (it parses it to work out which filesystem the install
/// target lives on) — on a real Arch system that's a symlink to
/// `/proc/self/mounts`, which this bare chroot doesn't have (no `/proc`
/// bind-mount, the same limitation noted on [`customize_image_blocking`]).
/// A single plausible-looking `rw` entry is enough to satisfy the parse;
/// pacman doesn't need it to reflect the real mount table. Confirmed
/// necessary against a real Arch Linux cloud image (`apt-get`/`dnf` never
/// needed this, so it's scoped to the pacman path only).
fn with_staged_mtab(
    g: &mut guestkit::Guestfs,
    f: impl FnOnce(&mut guestkit::Guestfs) -> Result<()>,
) -> Result<()> {
    let original = g.read_file("/etc/mtab").ok();
    let _ = g.command(&["rm", "-f", "/etc/mtab"]);
    g.write("/etc/mtab", b"rootfs / rootfs rw 0 0\n")
        .context("staging /etc/mtab for pacman")?;

    let result = f(g);

    let _ = g.command(&["rm", "-f", "/etc/mtab"]);
    if let Some(bytes) = &original {
        let _ = g.write("/etc/mtab", bytes);
    }
    result
}

/// Authorizes `key` for root login by appending it to
/// `/root/.ssh/authorized_keys`, creating the file/directory if needed.
/// Inject an SSH public key into the guest's `authorized_keys` via guestkit.
fn inject_ssh_key(g: &mut guestkit::Guestfs, key: &str) -> Result<()> {
    g.command(&["mkdir", "-p", "/root/.ssh"])
        .context("creating /root/.ssh")?;
    g.command(&["chmod", "700", "/root/.ssh"])
        .context("chmod /root/.ssh")?;
    let mut content = g
        .command(&["cat", "/root/.ssh/authorized_keys"])
        .unwrap_or_default();
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    content.push_str(key.trim());
    content.push('\n');
    g.write("/root/.ssh/authorized_keys", content.as_bytes())
        .context("writing authorized_keys")?;
    g.command(&["chmod", "600", "/root/.ssh/authorized_keys"])
        .context("chmod authorized_keys")?;
    Ok(())
}

/// Writes `token` to [`fluxvm_guest_protocol::TOKEN_FILE_PATH`] inside
/// `disk` (an instance's own already-cloned disk — a qcow2 CoW overlay for
/// QEMU, or a full raw clone for Cloud Hypervisor/Firecracker; either way,
/// this never touches the shared base image). Runs before the VM's first
/// boot, so `fluxvm-guest-agent`'s systemd unit sees the token file
/// already in place when it starts. Mode 0600 root-owned — same posture as
/// an SSH host key, since anything able to read it inside the guest could
/// impersonate an authenticated caller.
pub async fn inject_guest_agent_token(disk: &Path, token: &str) -> Result<()> {
    let disk = disk.to_path_buf();
    let token = token.to_string();
    tokio::task::spawn_blocking(move || {
        retry_while_mount_busy(&MOUNT_BUSY_DELAYS, || {
            inject_guest_agent_token_blocking(&disk, &token)
        })
    })
    .await
    .context("guestkit worker thread panicked")?
}

/// Waits between tries of a guest mount refused as busy.
const MOUNT_BUSY_DELAYS: [std::time::Duration; 4] = [
    std::time::Duration::from_millis(500),
    std::time::Duration::from_secs(1),
    std::time::Duration::from_secs(2),
    std::time::Duration::from_secs(4),
];

/// Runs `session` again while it fails with "already mounted or mount point busy". guestkit mounts the root read-only
/// to inspect it, then mounts it read-write; a mount namespace created on the host in between (a container or a unit
/// starting) holds a copy of the read-only mount, and the kernel refuses the second one until that copy is gone. Each
/// try is a whole new session, so `session` must be safe to repeat.
fn retry_while_mount_busy<T>(
    delays: &[std::time::Duration],
    mut session: impl FnMut() -> Result<T>,
) -> Result<T> {
    let mut delays = delays.iter();
    loop {
        let error = match session() {
            Ok(value) => return Ok(value),
            Err(e) => e,
        };
        let busy = format!("{error:#}").contains("mount point busy");
        match delays.next() {
            Some(delay) if busy => {
                tracing::warn!("guest disk mount busy, trying again: {error:#}");
                std::thread::sleep(*delay);
            }
            _ => return Err(error),
        }
    }
}

/// Empties the machine-id of the Linux guest on `disk`, so that the copy makes its own on its first boot. `raw` is the
/// disk's format. Needs the guest to be shut down.
pub async fn reset_machine_id(disk: &Path, raw: bool) -> Result<()> {
    let disk = disk.to_path_buf();
    tokio::task::spawn_blocking(move || reset_machine_id_blocking(&disk, raw))
        .await
        .context("machine-id worker panicked")?
}

fn reset_machine_id_blocking(disk: &Path, raw: bool) -> Result<()> {
    // A raw ext4 root is written directly: no mount, no privileges, every host.
    let mut direct = None;
    if raw {
        let file = fluxvm_diskinject::InjectFile::new(MACHINE_ID, Vec::new()).mode(0o444);
        match fluxvm_diskinject::inject_files(disk, &[file]) {
            Ok(_) => return Ok(()),
            Err(e) => direct = Some(anyhow::Error::new(e)),
        }
    }
    // Anything else is mounted, which takes guestkit: Linux, as root.
    #[cfg(target_os = "linux")]
    // SAFETY: geteuid takes no arguments and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        return retry_while_mount_busy(&MOUNT_BUSY_DELAYS, || empty_machine_id_mounted(disk));
    }
    Err(direct.unwrap_or_else(|| anyhow::anyhow!("editing this disk needs a Linux host and root")))
}

const MACHINE_ID: &str = "/etc/machine-id";

#[cfg(target_os = "linux")]
fn empty_machine_id_mounted(disk: &Path) -> Result<()> {
    use guestkit::Guestfs;

    let mut g = Guestfs::new().context("creating guestkit handle")?;
    g.add_drive(disk)
        .with_context(|| format!("adding drive {}", disk.display()))?;
    g.launch().context("launching guestfs")?;
    let roots = g.inspect_os().context("inspecting guest OS")?;
    let root = roots
        .first()
        .context("no operating system found in image")?;
    // A Windows guest has no machine-id.
    if g.inspect_get_type(root).unwrap_or_default() == "linux" {
        let mounts = g
            .inspect_get_mountpoints(root)
            .context("getting mountpoints")?;
        for (mountpoint, device) in &depth_ordered_mounts(mounts) {
            g.mount(device, mountpoint)
                .with_context(|| format!("mounting {device} at {mountpoint}"))?;
        }
        if g.exists(MACHINE_ID).unwrap_or(false) {
            g.write(MACHINE_ID, b"")
                .with_context(|| format!("emptying {MACHINE_ID}"))?;
        }
        // D-Bus keeps its own copy where it is not a link to the one above.
        let dbus = "/var/lib/dbus/machine-id";
        if !g.is_symlink(dbus).unwrap_or(true) {
            g.rm_f(dbus).with_context(|| format!("removing {dbus}"))?;
        }
    }
    let _ = g.umount_all();
    g.shutdown().context("shutting down guestfs")?;
    Ok(())
}

fn inject_guest_agent_token_blocking(disk: &Path, token: &str) -> Result<()> {
    use fluxvm_guest_protocol::TOKEN_FILE_PATH;
    use guestkit::Guestfs;

    let mut g = Guestfs::new().context("creating guestkit handle")?;
    if std::env::var("GUESTKIT_DEBUG").is_ok() {
        g.set_debug(true);
        g.set_trace(true);
    }
    g.add_drive(disk)
        .with_context(|| format!("adding drive {}", disk.display()))?;
    g.launch().context("launching guestfs")?;

    let roots = g.inspect_os().context("inspecting guest OS")?;
    let root = roots
        .first()
        .context("no operating system found in image")?;
    let mounts = g
        .inspect_get_mountpoints(root)
        .context("getting mountpoints")?;
    for (mountpoint, device) in &depth_ordered_mounts(mounts) {
        g.mount(device, mountpoint)
            .with_context(|| format!("mounting {device} at {mountpoint}"))?;
    }

    g.write(TOKEN_FILE_PATH, token.as_bytes())
        .with_context(|| format!("writing {TOKEN_FILE_PATH}"))?;
    g.chmod(0o600, TOKEN_FILE_PATH)
        .context("chmod guest-agent token file")?;
    // Fedora/RHEL enforcing guests reject unlabeled files. Not fatal here: the image may relabel at boot.
    if let Err(e) = selinux::label(&mut g, &[TOKEN_FILE_PATH], selinux::Scope::Named) {
        tracing::warn!("the guest agent may be unable to read its token: {e:#}");
    }

    let _ = g.umount_all();
    g.shutdown().context("shutting down guestfs")?;
    Ok(())
}

/// Identified from the contents, so it needs no `qemu-img` and opens no file the image names.
fn image_format(image: &Path) -> Result<&'static str> {
    Ok(import_guard::disk_kind(image)?.qemu_name())
}

/// Converts `src` to `format`. `qemu-img` follows any file name inside an image, so it is told the format and only gets
/// an image whose names have been checked (see [`import_guard::check_chain`]).
async fn convert_image(cfg: &Config, src: &Path, out: &Path, format: &str) -> Result<()> {
    // Absolute and resolved, so `qemu-img` reads neither name as a protocol or an option.
    let src = src
        .canonicalize()
        .with_context(|| format!("opening image {}", src.display()))?;
    let out = std::path::absolute(out)?;
    let kind = import_guard::disk_kind(&src)?;
    if matches!(kind, DiskKind::VmdkSparse | DiskKind::VmdkDescriptor) {
        // The native reader follows names inside the image's own directory, and `qemu-img` any path, so the native
        // reader does the reading even when another format is wanted.
        if import_guard::stands_alone(cfg, &src)? {
            import_guard::require_self_contained(&src, kind)?;
        }
        let raw = if format == "raw" {
            out.clone()
        } else {
            out.with_extension(format!("fluxvm-{}.raw", uuid::Uuid::new_v4()))
        };
        let converted = convert_native(&src, &raw, kind).await;
        if format == "raw" {
            if converted? {
                return require_raw_output(&out);
            }
        } else {
            let result = match converted {
                Ok(true) => Some(qemu_convert(cfg, &raw, "raw", &out, format).await),
                Ok(false) => None,
                Err(e) => Some(Err(e)),
            };
            let _ = fs::remove_file(&raw);
            if let Some(result) = result {
                return result;
            }
        }
    } else if format == "raw" && kind == DiskKind::Qcow2 && convert_native(&src, &out, kind).await?
    {
        return require_raw_output(&out);
    }
    import_guard::check_chain(cfg, &src, kind)?;
    qemu_convert(cfg, &src, kind.qemu_name(), &out, format).await?;
    if format == "raw" {
        require_raw_output(&out)?;
    }
    Ok(())
}

/// Whether the native reader for `kind` could convert `src` to the raw file `out`.
async fn convert_native(src: &Path, out: &Path, kind: DiskKind) -> Result<bool> {
    let (source, target) = (src.to_owned(), out.to_owned());
    let result = tokio::task::spawn_blocking(move || match kind {
        DiskKind::Qcow2 => qcow2::convert_to_raw(&source, &target),
        DiskKind::VmdkSparse => vmdk::convert_sparse_to_raw(&source, &target),
        DiskKind::VmdkDescriptor => vmdk_descriptor::convert_descriptor_to_raw(&source, &target),
        _ => Ok(vmdk::ConvertResult::Unsupported),
    })
    .await
    .context("disk conversion worker panicked")??;
    Ok(matches!(result, vmdk::ConvertResult::Converted))
}

async fn qemu_convert(
    cfg: &Config,
    src: &Path,
    src_format: &str,
    out: &Path,
    format: &str,
) -> Result<()> {
    run_checked(
        &cfg.qemu_img_binary,
        &[
            "convert".into(),
            "-f".into(),
            src_format.into(),
            "-O".into(),
            format.into(),
            src.display().to_string(),
            out.display().to_string(),
        ],
    )
    .await
}

/// Guest data that reads as an image header would be followed by whatever probes the raw disk next.
fn require_raw_output(out: &Path) -> Result<()> {
    if !matches!(import_guard::disk_kind(out), Ok(DiskKind::Raw)) {
        let _ = fs::remove_file(out);
        bail!("the converted disk holds another disk image, not a raw disk");
    }
    Ok(())
}

pub async fn clone_for_vm(
    cfg: &Config,
    base: &Path,
    backend: BackendKind,
    out: &Path,
    size_gib: Option<u64>,
) -> Result<()> {
    if backend == BackendKind::FluxVm
        && cfg.fluxvm_engine == fluxvm_core::config::FluxVmEngine::Kvm
        && !matches!(
            base.extension().and_then(|e| e.to_str()),
            Some("raw" | "ext4")
        )
    {
        bail!(
            "native KVM accepts only named .raw or .ext4 images; convert {} to raw before launch",
            base.display()
        );
    }
    let base_fmt = if backend == BackendKind::Vz {
        apple_image_format(base)?
    } else {
        image_format(base)?.to_owned()
    };
    if backend == BackendKind::FluxVm
        && cfg.fluxvm_engine == fluxvm_core::config::FluxVmEngine::Kvm
        && base_fmt != "raw"
    {
        bail!(
            "native KVM requires a raw image, but {} contains {base_fmt} data",
            base.display()
        );
    }
    match backend {
        BackendKind::Qemu => {
            // The guest reads through the base to every file it names.
            let base = base.canonicalize()?;
            import_guard::check_chain(cfg, &base, import_guard::disk_kind(&base)?)?;
            // Cheap disposable copy-on-write layer.
            run_checked(
                &cfg.qemu_img_binary,
                &[
                    "create".into(),
                    "-f".into(),
                    "qcow2".into(),
                    "-F".into(),
                    base_fmt,
                    "-b".into(),
                    base.display().to_string(),
                    out.display().to_string(),
                ],
            )
            .await?;
        }
        BackendKind::CloudHypervisor | BackendKind::Firecracker | BackendKind::FluxVm => {
            // Firecracker / FluxVm expect a raw block image. Cloud Hypervisor is also kept raw here
            // for a predictable common fast path. Reflink makes raw clones nearly instant on
            // XFS/Btrfs; cp transparently falls back when reflinks are unavailable.
            if base_fmt == "raw" {
                // `cp --reflink=auto --sparse=always` on Linux; `cp -c` (APFS clone) then plain `cp` on macOS,
                // whose `cp` rejects the GNU flags.
                clone_raw_for_apple(base, out).await?;
            } else {
                convert_image(cfg, base, out, "raw").await?;
            }
        }
        BackendKind::Vz if base_fmt == "qcow2" => convert_image(cfg, base, out, "raw")
            .await
            .with_context(|| {
                format!(
                    "converting {} from qcow2 for the vz backend (needs qemu-img: `brew install qemu`)",
                    base.display()
                )
            })?,
        BackendKind::Vz => clone_raw_for_apple(base, out).await?,
        BackendKind::Auto => bail!(
            "VM has an unresolved BackendKind::Auto — this is a bug, backend selection must happen before cloning its disk"
        ),
    }
    // `cp` gives the copy the source's mode, so a read-only golden image (0444) would yield a read-only VM disk that
    // Firecracker cannot open read-write. A VM's own disk is always writable by its owner.
    ensure_owner_writable(out)?;
    fluxvm_core::private_fs::restrict_disk(out)
        .with_context(|| format!("restricting {}", out.display()))?;
    if let Some(size) = size_gib {
        let new_len = size
            .checked_mul(1024 * 1024 * 1024)
            .context("disk size overflow")?;
        if backend != BackendKind::Qemu {
            let file = fs::OpenOptions::new().write(true).open(out)?;
            check_not_shrinking(size, file.metadata()?.len())?;
            file.set_len(new_len)?;
        } else {
            run_checked(
                &cfg.qemu_img_binary,
                &[
                    "resize".into(),
                    "-f".into(),
                    "qcow2".into(),
                    out.display().to_string(),
                    format!("{}G", size),
                ],
            )
            .await?;
        }
    }
    Ok(())
}

/// Add the owner write bit to `path`, leaving every other bit as it is.
fn ensure_owner_writable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(path)
        .with_context(|| format!("reading mode of {}", path.display()))?
        .permissions();
    if perms.mode() & 0o200 == 0 {
        perms.set_mode(perms.mode() | 0o200);
        fs::set_permissions(path, perms)
            .with_context(|| format!("making {} writable", path.display()))?;
    }
    Ok(())
}

/// Virtualization.framework boots raw disk images only. macOS has no `qemu-img` by default, so the format is decided
/// from the file header: qcow2 is converted to raw (with `qemu-img`) while cloning, anything else is taken as raw.
fn apple_image_format(base: &Path) -> Result<String> {
    use std::io::Read;
    let mut magic = [0u8; 4];
    let mut f =
        std::fs::File::open(base).with_context(|| format!("opening image {}", base.display()))?;
    if f.read_exact(&mut magic).is_ok() && &magic == b"QFI\xfb" {
        return Ok("qcow2".into());
    }
    Ok("raw".into())
}

/// Instant copy-on-write clone on APFS (`cp -c`), with a plain sparse copy as the fallback elsewhere.
async fn clone_raw_for_apple(base: &Path, out: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let clone = run_checked(
            "cp",
            &[
                "-c".into(),
                base.display().to_string(),
                out.display().to_string(),
            ],
        )
        .await;
        if clone.is_ok() {
            return Ok(());
        }
        run_checked(
            "cp",
            &[base.display().to_string(), out.display().to_string()],
        )
        .await?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        run_checked(
            "cp",
            &[
                "--reflink=auto".into(),
                "--sparse=always".into(),
                base.display().to_string(),
                out.display().to_string(),
            ],
        )
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod qemu_free_raw_tests {
    use super::*;

    #[test]
    fn a_shrinking_disk_size_says_what_to_ask_for() {
        const GIB: u64 = 1024 * 1024 * 1024;
        assert!(check_not_shrinking(3, 3 * GIB).is_ok());
        let e = check_not_shrinking(2, 3 * GIB + 1).unwrap_err().to_string();
        assert!(e.contains("2 GiB") && e.contains("at least 4 GiB"), "{e}");
    }

    #[tokio::test]
    async fn clones_named_raw_image_without_qemu_img() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base.raw");
        let dest = dir.path().join("vm.raw");
        fs::write(&base, vec![0x5a; 4096]).unwrap();
        let cfg = Config {
            qemu_img_binary: "/definitely/missing/qemu-img".into(),
            ..Config::default()
        };
        clone_for_vm(&cfg, &base, BackendKind::FluxVm, &dest, None)
            .await
            .unwrap();
        assert_eq!(fs::read(dest).unwrap(), fs::read(base).unwrap());
    }

    #[tokio::test]
    async fn clone_of_a_read_only_golden_image_is_writable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (base, dest) = (dir.path().join("golden.raw"), dir.path().join("root.raw"));
        fs::write(&base, vec![0x5a; 4096]).unwrap();
        fs::set_permissions(&base, fs::Permissions::from_mode(0o444)).unwrap();
        let cfg = Config {
            qemu_img_binary: "/definitely/missing/qemu-img".into(),
            ..Config::default()
        };
        clone_for_vm(&cfg, &base, BackendKind::Firecracker, &dest, Some(1))
            .await
            .unwrap();
        let mode = fs::metadata(&dest).unwrap().permissions().mode();
        assert_ne!(mode & 0o200, 0, "mode {mode:o}");
        assert_eq!(
            fs::metadata(&base).unwrap().permissions().mode() & 0o777,
            0o444
        );
        fs::OpenOptions::new().write(true).open(&dest).unwrap();
    }

    /// A golden image is usually world-readable; the VM's copy of it goes on to hold the guest's secrets.
    #[tokio::test]
    async fn a_vm_disk_is_not_readable_by_other_users() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (base, dest) = (dir.path().join("golden.raw"), dir.path().join("root.raw"));
        fs::write(&base, vec![0x5a; 4096]).unwrap();
        fs::set_permissions(&base, fs::Permissions::from_mode(0o644)).unwrap();
        let cfg = Config {
            qemu_img_binary: "/definitely/missing/qemu-img".into(),
            ..Config::default()
        };
        clone_for_vm(&cfg, &base, BackendKind::Firecracker, &dest, None)
            .await
            .unwrap();
        let mode = |p| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dest), 0o600);
        assert_eq!(mode(&base), 0o644);
    }

    #[tokio::test]
    async fn vz_qcow2_without_qemu_img_explains_how_to_get_it() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("disk.img");
        fs::write(&base, b"QFI\xfbpadding").unwrap();
        let cfg = Config {
            qemu_img_binary: "/definitely/missing/qemu-img".into(),
            ..Config::default()
        };
        let err = clone_for_vm(
            &cfg,
            &base,
            BackendKind::Vz,
            &dir.path().join("vm.raw"),
            None,
        )
        .await
        .unwrap_err();
        assert!(format!("{err:#}").contains("brew install qemu"), "{err:#}");
    }

    #[tokio::test]
    async fn vz_raw_image_clones_without_qemu_img() {
        let dir = tempfile::tempdir().unwrap();
        let (base, dest) = (dir.path().join("base.raw"), dir.path().join("vm.raw"));
        fs::write(&base, vec![7u8; 4096]).unwrap();
        let cfg = Config {
            qemu_img_binary: "/definitely/missing/qemu-img".into(),
            ..Config::default()
        };
        clone_for_vm(&cfg, &base, BackendKind::Vz, &dest, None)
            .await
            .unwrap();
        assert_eq!(fs::read(dest).unwrap(), fs::read(base).unwrap());
    }

    #[test]
    fn qcow2_header_takes_precedence_over_raw_extension() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("misnamed.raw");
        fs::write(&base, b"QFI\xfbpadding").unwrap();
        assert_eq!(image_format(&base).unwrap(), "qcow2");
    }

    #[test]
    fn vmdk_header_takes_precedence_over_raw_extension() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("misnamed.raw");
        fs::write(&base, b"KDMVpadding").unwrap();
        assert_eq!(image_format(&base).unwrap(), "vmdk");
    }

    #[test]
    fn vhd_footer_takes_precedence_over_raw_extension() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("misnamed.raw");
        let mut bytes = vec![0u8; 1024];
        bytes[512..520].copy_from_slice(b"conectix");
        fs::write(&base, bytes).unwrap();
        assert_eq!(image_format(&base).unwrap(), "vpc");
    }

    #[tokio::test]
    async fn native_kvm_rejects_misnamed_vmdk_without_qemu_img() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("vmdk-disguised.raw");
        fs::write(&base, b"KDMVpayload").unwrap();
        let cfg = Config {
            qemu_img_binary: "/definitely/missing/qemu-img".into(),
            fluxvm_engine: fluxvm_core::config::FluxVmEngine::Kvm,
            ..Config::default()
        };
        let err = clone_for_vm(
            &cfg,
            &base,
            BackendKind::FluxVm,
            &dir.path().join("out.raw"),
            None,
        )
        .await
        .unwrap_err();
        assert!(format!("{err:#}").contains("vmdk"));
    }
}

#[cfg(test)]
mod mount_busy_tests {
    use super::retry_while_mount_busy;
    use std::time::Duration;

    #[test]
    fn a_busy_mount_is_tried_again_and_other_errors_are_not() {
        let delays = [Duration::ZERO; 2];
        let mut tries = 0;
        let done = retry_while_mount_busy(&delays, || {
            tries += 1;
            if tries < 3 {
                anyhow::bail!(
                    "Mount failed: mount: /tmp/g: /dev/nbd0p1 already mounted or mount point busy."
                );
            }
            Ok(tries)
        });
        assert_eq!(done.unwrap(), 3);

        let mut tries = 0;
        let failed: anyhow::Result<()> = retry_while_mount_busy(&delays, || {
            tries += 1;
            anyhow::bail!("no operating system found in image")
        });
        assert!(failed.is_err());
        assert_eq!(tries, 1);
    }
}

/// Needs a real `qemu-img`; without one there is nothing to leak through and the tests return early.
#[cfg(test)]
mod backing_file_tests {
    use super::*;
    use std::os::unix::fs::symlink;

    const CANARY: u8 = b'S';
    const LEN: usize = 1 << 20;
    const RAW_BACKENDS: [BackendKind; 4] = [
        BackendKind::CloudHypervisor,
        BackendKind::Firecracker,
        BackendKind::FluxVm,
        BackendKind::Vz,
    ];

    struct Host {
        dir: tempfile::TempDir,
        cfg: Config,
        /// A host file no image should be able to read.
        secret: PathBuf,
        /// Where the images under test live.
        images: PathBuf,
    }

    impl Host {
        fn new() -> Option<Self> {
            if std::process::Command::new("qemu-img")
                .arg("--version")
                .output()
                .is_err()
            {
                eprintln!("skipped: no qemu-img");
                return None;
            }
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let secret = root.join("secret.bin");
            fs::write(&secret, vec![CANARY; LEN]).unwrap();
            let images = root.join("images");
            fs::create_dir(&images).unwrap();
            let cfg = Config {
                state_dir: root.join("state"),
                ..Default::default()
            };
            Some(Self {
                dir,
                cfg,
                secret,
                images,
            })
        }

        fn path(&self, name: &str) -> PathBuf {
            self.images.join(name)
        }

        fn raw(&self, name: &str, byte: u8) -> PathBuf {
            let path = self.path(name);
            fs::write(&path, vec![byte; LEN]).unwrap();
            path
        }

        fn convert(&self, src: &Path, name: &str, format: &str) -> PathBuf {
            let out = self.path(name);
            qemu_img(&["convert", "-f", "raw", "-O", format], &[src, &out]);
            out
        }

        fn overlay(&self, name: &str, backing: &str, backing_format: &str) -> PathBuf {
            let out = self.path(name);
            qemu_img(
                &[
                    "create",
                    "-q",
                    "-f",
                    "qcow2",
                    "-F",
                    backing_format,
                    "-b",
                    backing,
                ],
                &[&out],
            );
            out
        }

        fn over_secret(&self, name: &str) -> PathBuf {
            self.overlay(name, self.secret.to_str().unwrap(), "raw")
        }

        async fn build(&self, src: &Path, format: &str) -> Result<PathBuf> {
            let output = self.dir.path().join(format!("built.{format}"));
            let _ = fs::remove_file(&output);
            let req: BuildImageRequest = serde_json::from_value(serde_json::json!({
                "source": src, "output": output, "format": format,
            }))?;
            build_image(&self.cfg, &req).await?;
            Ok(output)
        }

        async fn clone(&self, base: &Path, backend: BackendKind) -> Result<PathBuf> {
            let out = self.dir.path().join(format!("{backend:?}.disk"));
            let _ = fs::remove_file(&out);
            clone_for_vm(&self.cfg, base, backend, &out, None).await?;
            Ok(out)
        }

        /// The disk as a guest reads it, whatever its format and chain.
        fn contents(&self, disk: &Path) -> Vec<u8> {
            let out = self.dir.path().join("contents.raw");
            let _ = fs::remove_file(&out);
            qemu_img(&["convert", "-O", "raw"], &[disk, &out]);
            fs::read(out).unwrap()
        }

        async fn refused(&self, base: &Path) {
            for backend in RAW_BACKENDS.into_iter().chain([BackendKind::Qemu]) {
                match self.clone(base, backend).await {
                    // `vz` takes anything but qcow2 as raw: the guest gets the file's own bytes and nothing is followed.
                    Ok(out)
                        if backend == BackendKind::Vz
                            && !fs::read(base).unwrap().starts_with(b"QFI\xfb") =>
                    {
                        assert_eq!(fs::read(out).unwrap(), fs::read(base).unwrap());
                    }
                    Ok(out) => panic!(
                        "{backend:?} clone of {} succeeded, canary leaked: {}",
                        base.display(),
                        self.contents(&out).contains(&CANARY)
                    ),
                    Err(e) => eprintln!("{backend:?}: {e:#}"),
                }
            }
            for format in ["raw", "qcow2"] {
                match self.build(base, format).await {
                    Ok(out) => panic!(
                        "build {format} of {} succeeded, canary leaked: {}",
                        base.display(),
                        self.contents(&out).contains(&CANARY)
                    ),
                    Err(e) => eprintln!("build {format}: {e:#}"),
                }
            }
        }
    }

    fn qemu_img(args: &[&str], paths: &[&Path]) {
        let out = std::process::Command::new("qemu-img")
            .args(args)
            .args(paths)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "qemu-img {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[tokio::test]
    async fn a_backing_file_outside_the_image_directory_is_refused() {
        let Some(host) = Host::new() else { return };
        host.refused(&host.over_secret("evil.qcow2")).await;
        // Relative, through a symlink beside the image, and one level down the chain.
        host.refused(&host.overlay("relative.qcow2", "../secret.bin", "raw"))
            .await;
        symlink(&host.secret, host.path("link")).unwrap();
        host.refused(&host.overlay("linked.qcow2", "link", "raw"))
            .await;
        host.over_secret("middle.qcow2");
        host.refused(&host.overlay("top.qcow2", "middle.qcow2", "qcow2"))
            .await;
    }

    #[tokio::test]
    async fn other_formats_cannot_name_a_host_file_either() {
        let Some(host) = Host::new() else { return };
        let secret = host.secret.display().to_string();
        let vmdk = host.path("flat.vmdk");
        fs::write(&vmdk, format!("# Disk DescriptorFile\nversion=1\nCID=1\nparentCID=ffffffff\ncreateType=\"vmfs\"\nRW {} VMFS \"{secret}\"\n", LEN / 512)).unwrap();
        host.refused(&vmdk).await;

        let empty = host.path("empty.bin");
        fs::write(&empty, b"").unwrap();
        let data_file = host.path("datafile.qcow2");
        qemu_img(
            &[
                "create",
                "-q",
                "-f",
                "qcow2",
                "-o",
                &format!("data_file={},data_file_raw=on", empty.display()),
            ],
            &[&data_file, Path::new("1M")],
        );
        let mut image = fs::read(&data_file).unwrap();
        // Point the data file at the canary; `create` itself would have truncated it.
        let at = image
            .windows(empty.as_os_str().len())
            .position(|w| w == empty.as_os_str().as_encoded_bytes())
            .unwrap();
        image[at..at + secret.len()].copy_from_slice(secret.as_bytes());
        image[at - 4..at].copy_from_slice(&(secret.len() as u32).to_be_bytes());
        fs::write(&data_file, image).unwrap();
        host.refused(&data_file).await;

        let qed = host.path("evil.qed");
        qemu_img(
            &["create", "-q", "-f", "qed", "-F", "raw", "-b", &secret],
            &[&qed],
        );
        host.refused(&qed).await;
    }

    /// A guest owns every byte of its raw disk, and a clone of that VM uses a copy of it as the base.
    #[tokio::test]
    async fn a_header_a_guest_wrote_to_its_raw_disk_is_not_followed() {
        let Some(host) = Host::new() else { return };
        let header = fs::read(host.over_secret("header.qcow2")).unwrap();
        let disk = host.path("clone-base.raw");
        fs::write(&disk, header).unwrap();
        host.refused(&disk).await;
        // Nor to a neighbour: another VM's clone base sits in the same directory.
        host.raw("neighbour.raw", CANARY);
        let header = fs::read(host.overlay("sibling.qcow2", "neighbour.raw", "raw")).unwrap();
        fs::write(&disk, header).unwrap();
        host.refused(&disk).await;
    }

    #[tokio::test]
    async fn a_downloaded_image_cannot_name_another_file() {
        let Some(host) = Host::new() else { return };
        let downloads = host.cfg.state_dir.join("downloads");
        fs::create_dir_all(&downloads).unwrap();
        fs::write(downloads.join("theirs.img"), vec![CANARY; LEN]).unwrap();
        host.raw("theirs.img", CANARY);
        let mine = downloads.join("mine.qcow2");
        fs::copy(host.overlay("o.qcow2", "theirs.img", "raw"), &mine).unwrap();
        host.refused(&mine).await;
    }

    #[tokio::test]
    async fn a_disk_that_converts_into_an_image_header_is_refused() {
        let Some(host) = Host::new() else { return };
        let header = fs::read(host.over_secret("header.qcow2")).unwrap();
        let mut guest = vec![0u8; LEN];
        guest[..header.len()].copy_from_slice(&header);
        let raw = host.dir.path().join("guest.bin");
        fs::write(&raw, guest).unwrap();
        let wrapped = host.convert(&raw, "wrapped.qcow2", "qcow2");
        assert!(host.build(&wrapped, "raw").await.is_err());
        for backend in RAW_BACKENDS {
            let e = host.clone(&wrapped, backend).await.unwrap_err();
            assert!(format!("{e:#}").contains("another disk image"), "{e:#}");
        }
    }

    #[tokio::test]
    async fn standalone_images_of_every_format_still_work() {
        let Some(host) = Host::new() else { return };
        let raw = host.raw("base.img", 0x5a);
        let mut sources = vec![raw.clone()];
        for (name, format) in [
            ("a.qcow2", "qcow2"),
            ("a.vmdk", "vmdk"),
            ("a.vhdx", "vhdx"),
            ("a.vhd", "vpc"),
            ("a.vdi", "vdi"),
        ] {
            sources.push(host.convert(&raw, name, format));
        }
        for (name, subformat) in [
            ("split.vmdk", "twoGbMaxExtentSparse"),
            ("stream.vmdk", "streamOptimized"),
            ("monoflat.vmdk", "monolithicFlat"),
        ] {
            let out = host.path(name);
            let option = format!("subformat={subformat}");
            qemu_img(
                &["convert", "-f", "raw", "-O", "vmdk", "-o", &option],
                &[&raw, &out],
            );
            sources.push(out);
        }
        for source in &sources {
            for format in ["raw", "qcow2"] {
                let out = host
                    .build(source, format)
                    .await
                    .unwrap_or_else(|e| panic!("{} to {format}: {e:#}", source.display()));
                // VHD rounds the size up to its geometry.
                assert_eq!(&host.contents(&out)[..LEN], &[0x5a; LEN], "{source:?}");
            }
        }
        // vz takes only raw and qcow2.
        for source in &sources {
            for backend in RAW_BACKENDS {
                if backend == BackendKind::Vz
                    && !matches!(source.extension().unwrap().to_str(), Some("img" | "qcow2"))
                {
                    continue;
                }
                let out = host.clone(source, backend).await.unwrap();
                assert_eq!(&fs::read(out).unwrap()[..LEN], &[0x5a; LEN], "{source:?}");
            }
        }
    }

    #[tokio::test]
    async fn backing_chains_beside_the_image_or_in_allowed_dirs_still_work() {
        let Some(mut host) = Host::new() else { return };
        host.raw("golden.raw", 0x11);
        host.overlay("golden.qcow2", "golden.raw", "raw");
        host.overlay("mid.qcow2", "golden.qcow2", "qcow2");
        // A relative name, then an absolute one.
        let absolute = host.path("mid.qcow2").display().to_string();
        let top = host.overlay("top.qcow2", &absolute, "qcow2");
        symlink(&top, host.dir.path().join("current.qcow2")).unwrap();
        for base in [top, host.dir.path().join("current.qcow2")] {
            for format in ["raw", "qcow2"] {
                let out = host.build(&base, format).await.unwrap();
                assert_eq!(host.contents(&out), vec![0x11; LEN]);
            }
            for backend in RAW_BACKENDS.into_iter().chain([BackendKind::Qemu]) {
                let out = host.clone(&base, backend).await.unwrap();
                assert_eq!(host.contents(&out), vec![0x11; LEN], "{backend:?}");
            }
        }

        let elsewhere = host.dir.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        let far = elsewhere.join("far.qcow2");
        let golden = host.path("golden.raw");
        qemu_img(
            &[
                "create",
                "-q",
                "-f",
                "qcow2",
                "-F",
                "raw",
                "-b",
                golden.to_str().unwrap(),
            ],
            &[&far],
        );
        assert!(host.clone(&far, BackendKind::Qemu).await.is_err());
        host.cfg.policy.allowed_image_dirs = Some(vec![host.images.clone()]);
        for backend in RAW_BACKENDS.into_iter().chain([BackendKind::Qemu]) {
            let out = host.clone(&far, backend).await.unwrap();
            assert_eq!(host.contents(&out), vec![0x11; LEN], "{backend:?}");
        }
        // The allowed directories do not open up the rest of the host.
        host.refused(&host.over_secret("still-evil.qcow2")).await;
    }
}
