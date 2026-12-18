// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl kernel fetch`: download the guest kernel the `firecracker` and `flux-vm` backends boot, and install it only
//! if its SHA-256 equals the digest pinned below. It runs only when the user runs it (never at install time, in the
//! daemon, or in tests), and a file whose digest differs is deleted, never installed.
//!
//! The pins are the same ones as `scripts/install-guest-kernel.sh` (Firecracker's CI artifacts, v1.11, kernel 5.10.225).
//! The bucket publishes no digests, so they were computed over the downloaded files: the pin proves the file is the one
//! this repository was built against, not that the bucket is trustworthy. Keep the two lists identical
//! (`scripts/test-vendor-lock.sh` checks the script's; the unit test here checks this one against the script).

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

const BASE: &str = "https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/v1.11";
const DEFAULT_DIR: &str = "/var/lib/fluxvm/kernels";

#[derive(Subcommand)]
pub enum KernelCommand {
    /// Download the pinned guest kernel for Firecracker and agent sandboxes, verify its SHA-256, and install it as
    /// `<dir>/vmlinux`. Needs write access to the directory (use sudo for the default). With `--from-file` nothing is
    /// downloaded; `--dry-run` prints what would be fetched and exits.
    Fetch {
        /// Install into this directory.
        #[arg(long, default_value = DEFAULT_DIR)]
        dir: PathBuf,
        /// Use an already downloaded file instead of the network; it is still checked against the pinned digest.
        #[arg(long)]
        from_file: Option<PathBuf>,
        /// CPU architecture (x86_64 or aarch64). Default: this machine's.
        #[arg(long)]
        arch: Option<String>,
        /// Print the file, digest and URL, download nothing.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub struct Pin {
    pub name: &'static str,
    pub sha256: &'static str,
    pub url: String,
}

pub fn pin_for(arch: &str) -> Result<Pin> {
    let (arch, name, sha256) = match arch {
        "x86_64" => (
            "x86_64",
            "vmlinux-5.10.225-no-acpi",
            "3aef288d1707aff40ba21b262fddc0bf217a7b5cb5337da06b65782ec2984328",
        ),
        "aarch64" => (
            "aarch64",
            "vmlinux-5.10.225",
            "9e15da2a198d36187554d822a5a0fbde14e6c4fd936648aaa4faa6d1a44c50c6",
        ),
        other => bail!("no pinned guest kernel for architecture {other} (x86_64 and aarch64 only)"),
    };
    Ok(Pin {
        name,
        sha256,
        url: format!("{BASE}/{arch}/{name}"),
    })
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn sha256_file(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex(&h.finalize()))
}

/// Moves `tmp` (a file already inside `dir`) to `<dir>/<name>` only if its digest equals the pin; otherwise deletes it.
/// Points `<dir>/vmlinux` at it unless an operator's own regular file is there. Returns the installed path.
pub fn verify_and_place(tmp: &Path, pin: &Pin, dir: &Path) -> Result<PathBuf> {
    let got = sha256_file(tmp)?;
    if got != pin.sha256 {
        let _ = std::fs::remove_file(tmp);
        bail!(
            "checksum mismatch for {}: expected {}, got {got}; nothing was installed",
            pin.name,
            pin.sha256
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(tmp, std::fs::Permissions::from_mode(0o644))?;
    }
    let dest = dir.join(pin.name);
    std::fs::rename(tmp, &dest).with_context(|| format!("installing {}", dest.display()))?;
    let link = dir.join("vmlinux");
    match std::fs::symlink_metadata(&link) {
        Ok(m) if !m.file_type().is_symlink() => {} // the operator's own file stays
        _ => {
            let _ = std::fs::remove_file(&link);
            #[cfg(unix)]
            std::os::unix::fs::symlink(pin.name, &link)
                .with_context(|| format!("linking {}", link.display()))?;
        }
    }
    Ok(dest)
}

pub async fn run(cmd: &KernelCommand) -> Result<()> {
    let KernelCommand::Fetch {
        dir,
        from_file,
        arch,
        dry_run,
    } = cmd;
    let arch = arch
        .clone()
        .unwrap_or_else(|| std::env::consts::ARCH.into());
    let pin = pin_for(&arch)?;
    let source = from_file
        .as_ref()
        .map_or(pin.url.clone(), |f| f.display().to_string());
    if *dry_run {
        println!(
            "dry run: {} sha256={} source={source} -> {}/vmlinux",
            pin.name,
            pin.sha256,
            dir.display()
        );
        return Ok(());
    }
    std::fs::create_dir_all(dir).with_context(|| {
        format!(
            "creating {} (run with sudo, or pass --dir to a directory you own)",
            dir.display()
        )
    })?;
    let dest = dir.join(pin.name);
    if dest.is_file() && sha256_file(&dest)? == pin.sha256 {
        verify_link(&pin, dir)?;
        println!("  [ok] {} already installed (verified)", dest.display());
    } else {
        let tmp = dir.join(format!(".{}.{}", pin.name, std::process::id()));
        let fetched = match from_file {
            Some(f) => std::fs::copy(f, &tmp)
                .map(|_| ())
                .with_context(|| format!("copying {}", f.display())),
            None => download(&pin.url, &tmp).await,
        };
        if let Err(e) = fetched {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        let placed = verify_and_place(&tmp, &pin, dir)?;
        println!("  [ok] {} (verified)", placed.display());
    }
    println!(
        "  Used automatically when firecracker_kernel is unset and {} exists; to pin it explicitly set in the config:",
        fluxvm_core::config::DEFAULT_GUEST_KERNEL
    );
    println!("      firecracker_kernel = \"{}/vmlinux\"", dir.display());
    println!("  Restart FluxVM to pick it up, then check with `fluxctl doctor`.");
    Ok(())
}

/// An already verified file: make sure `vmlinux` exists (an operator's own file is left alone).
fn verify_link(pin: &Pin, dir: &Path) -> Result<()> {
    let link = dir.join("vmlinux");
    if std::fs::symlink_metadata(&link).is_err() {
        #[cfg(unix)]
        std::os::unix::fs::symlink(pin.name, &link)?;
    }
    Ok(())
}

async fn download(url: &str, to: &Path) -> Result<()> {
    let r = reqwest::Client::builder()
        .user_agent(concat!("fluxctl/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(900))
        .build()?
        .get(url)
        .send()
        .await
        .with_context(|| format!("downloading {url}"))?
        .error_for_status()?;
    std::fs::write(to, r.bytes().await?).with_context(|| format!("writing {}", to.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pin_of(bytes: &[u8]) -> Pin {
        Pin {
            name: "vmlinux-test",
            sha256: Box::leak(hex(&Sha256::digest(bytes)).into_boxed_str()),
            url: String::new(),
        }
    }

    #[test]
    fn a_matching_file_is_installed_and_linked() {
        let d = tempfile::tempdir().unwrap();
        let tmp = d.path().join(".t");
        std::fs::write(&tmp, b"kernel").unwrap();
        let p = verify_and_place(&tmp, &pin_of(b"kernel"), d.path()).unwrap();
        assert_eq!(p, d.path().join("vmlinux-test"));
        assert!(!tmp.exists());
        assert_eq!(std::fs::read(d.path().join("vmlinux")).unwrap(), b"kernel");
    }

    #[test]
    fn a_mismatching_file_is_deleted_and_nothing_is_installed() {
        let d = tempfile::tempdir().unwrap();
        let tmp = d.path().join(".t");
        std::fs::write(&tmp, b"tampered").unwrap();
        let e = verify_and_place(&tmp, &pin_of(b"kernel"), d.path()).unwrap_err();
        assert!(e.to_string().contains("checksum mismatch"), "{e}");
        assert!(!tmp.exists());
        assert!(!d.path().join("vmlinux-test").exists());
        assert!(!d.path().join("vmlinux").exists());
    }

    #[test]
    fn an_operators_own_vmlinux_is_left_alone() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("vmlinux"), b"mine").unwrap();
        let tmp = d.path().join(".t");
        std::fs::write(&tmp, b"kernel").unwrap();
        verify_and_place(&tmp, &pin_of(b"kernel"), d.path()).unwrap();
        assert_eq!(std::fs::read(d.path().join("vmlinux")).unwrap(), b"mine");
    }

    #[test]
    fn pins_match_the_install_script_and_unknown_arch_is_refused() {
        let script = include_str!("../../../scripts/install-guest-kernel.sh");
        for arch in ["x86_64", "aarch64"] {
            let p = pin_for(arch).unwrap();
            assert!(
                script.contains(p.sha256),
                "{arch} digest differs from the script"
            );
            assert!(
                script.contains(p.name),
                "{arch} name differs from the script"
            );
            assert!(p.url.starts_with(BASE) && p.url.ends_with(p.name));
        }
        assert!(script.contains(BASE));
        assert!(pin_for("riscv64").is_err());
    }

    #[tokio::test]
    async fn from_file_with_a_wrong_digest_installs_nothing() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src");
        std::fs::write(&src, b"not the kernel").unwrap();
        let out = d.path().join("out");
        let cmd = KernelCommand::Fetch {
            dir: out.clone(),
            from_file: Some(src),
            arch: Some("x86_64".into()),
            dry_run: false,
        };
        assert!(run(&cmd).await.is_err());
        assert!(!out.join("vmlinux").exists());
        assert_eq!(
            std::fs::read_dir(&out).unwrap().count(),
            0,
            "temp file removed"
        );
    }
}
