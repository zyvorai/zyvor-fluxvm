// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! SELinux labels for files written into a guest image offline. The host that builds the image does not run the guest's
//! policy, so every file created there has no `security.selinux` label; an enforcing guest then treats it as
//! `unlabeled_t` and systemd cannot execute it (`status=203/EXEC`).
//!
//! The labels are set with the guest's own `setfiles` and file contexts, which works without a loaded policy.
//! `restorecon` does not: with SELinux disabled on the host it reports success and changes nothing.

use anyhow::{Context, Result, bail};
use std::{
    ffi::OsString,
    fs,
    path::{Component, Path, PathBuf},
};

/// Guest directories whose contents never persist or are labelled by the running guest.
const VOLATILE: [&str; 6] = ["dev", "proc", "run", "sys", "tmp", "var/tmp"];

/// Where the list of paths is handed to `setfiles`: the private `/dev` (see `ChrootDev`), so it never reaches the image.
const LIST: &str = "dev/fluxvm-relabel.list";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GuestPolicy {
    pub enforcing: bool,
    /// The guest path of the policy's file contexts.
    file_contexts: String,
}

fn parse_config(text: &str) -> Option<GuestPolicy> {
    let value = |key: &str| {
        text.lines()
            .filter_map(|line| {
                line.trim()
                    .strip_prefix(key)?
                    .trim_start()
                    .strip_prefix('=')
            })
            .map(|v| v.split('#').next().unwrap_or("").trim().trim_matches('"'))
            .next_back()
            .map(str::to_ascii_lowercase)
    };
    let mode = value("SELINUX")?;
    if mode != "enforcing" && mode != "permissive" {
        return None;
    }
    let kind = value("SELINUXTYPE").unwrap_or_else(|| "targeted".into());
    if kind.is_empty() || !kind.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    Some(GuestPolicy {
        enforcing: mode == "enforcing",
        file_contexts: format!("/etc/selinux/{kind}/contexts/files/file_contexts"),
    })
}

/// Follows `path` inside the image mounted at `root`, as the guest would: a symlink's absolute target starts at the
/// guest's root, and `..` never leaves it. Returns the guest path relative to the root, without any symlink in it.
fn resolve(root: &Path, path: &str) -> Result<PathBuf> {
    let mut todo: Vec<OsString> = Vec::new();
    let push = |todo: &mut Vec<OsString>, path: &Path| {
        let parts: Vec<OsString> = path
            .components()
            .filter(|c| matches!(c, Component::Normal(_) | Component::ParentDir))
            .map(|c| c.as_os_str().to_owned())
            .collect();
        todo.extend(parts.into_iter().rev());
    };
    push(&mut todo, Path::new(path));
    let mut done = PathBuf::new();
    let mut links = 0;
    while let Some(part) = todo.pop() {
        if part == ".." {
            done.pop();
            continue;
        }
        let next = done.join(&part);
        match fs::symlink_metadata(root.join(&next)) {
            Ok(meta) if meta.file_type().is_symlink() => {
                links += 1;
                if links > 40 {
                    bail!("too many symlinks in {path} inside the image");
                }
                let target = fs::read_link(root.join(&next))
                    .with_context(|| format!("reading the symlink {}", next.display()))?;
                if target.is_absolute() {
                    done = PathBuf::new();
                }
                push(&mut todo, &target);
            }
            _ => done = next,
        }
    }
    Ok(done)
}

/// The image's SELinux policy, or `None` when the guest does not use SELinux.
pub(crate) fn policy(root: &Path) -> Result<Option<GuestPolicy>> {
    let config = root.join(resolve(root, "/etc/selinux/config")?);
    match fs::read_to_string(&config) {
        Ok(text) => Ok(parse_config(&text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).context("reading /etc/selinux/config in the image"),
    }
}

/// Whether a file on a filesystem that holds labels has none.
#[cfg(target_os = "linux")]
fn unlabeled(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: both strings are NUL-terminated and outlive the call; a null buffer of size 0 only asks for the length.
    let rc = unsafe {
        libc::lgetxattr(
            path.as_ptr(),
            c"security.selinux".as_ptr(),
            std::ptr::null_mut(),
            0,
        )
    };
    rc < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ENODATA)
}

/// guestkit's image customization is Linux-only.
#[cfg(not(target_os = "linux"))]
fn unlabeled(_path: &Path) -> bool {
    false
}

/// Every unlabeled path below the image's root, relative to it. A directory without a label is listed alone, because
/// `setfiles` descends into it.
fn find_unlabeled(root: &Path, unlabeled: &dyn Fn(&Path) -> bool) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut dirs = vec![PathBuf::new()];
    while let Some(dir) = dirs.pop() {
        let host = root.join(&dir);
        for entry in fs::read_dir(&host).with_context(|| format!("reading {}", host.display()))? {
            let entry = entry?;
            let path = dir.join(entry.file_name());
            let is_dir = entry.file_type()?.is_dir();
            let volatile = VOLATILE.iter().any(|v| path == Path::new(v));
            if !volatile && unlabeled(&entry.path()) {
                found.push(path);
            } else if is_dir && !volatile {
                dirs.push(path);
            }
        }
    }
    found.sort();
    Ok(found)
}

fn is_volatile(path: &Path) -> bool {
    VOLATILE.iter().any(|v| path.starts_with(v))
}

/// Which paths of the image to label.
pub(crate) enum Scope {
    /// The named files, and everything in the image that has no label (what package installs, commands and
    /// `systemctl enable` created).
    NamedAndUnlabeled,
    /// The named files only.
    Named,
}

/// Labels files in the image mounted by `g` according to the guest's own policy. `named` are guest paths that were just
/// written; each must end up labelled. Does nothing for a guest without SELinux. When the labels cannot be set this
/// fails for an enforcing guest, and warns for a permissive one.
pub(crate) fn label(g: &mut guestkit::Guestfs, named: &[&str], scope: Scope) -> Result<()> {
    let root = crate::guest_root(g)?;
    let Some(policy) = policy(&root)? else {
        return Ok(());
    };
    match apply(g, &root, &policy, named, scope) {
        Ok(()) => Ok(()),
        Err(e) if policy.enforcing => Err(e.context(
            "the guest enforces SELinux, and the files written into the image could not be labelled: it would refuse \
             to run them",
        )),
        Err(e) => {
            tracing::warn!(
                "could not set SELinux labels in the image; the guest is permissive now, but these files will be \
                 refused if it is switched to enforcing: {e:#}"
            );
            Ok(())
        }
    }
}

fn apply(
    g: &mut guestkit::Guestfs,
    root: &Path,
    policy: &GuestPolicy,
    named: &[&str],
    scope: Scope,
) -> Result<()> {
    let mut required = Vec::new();
    for path in named {
        let path = resolve(root, path)?;
        if !is_volatile(&path) && root.join(&path).symlink_metadata().is_ok() {
            required.push(path);
        }
    }
    let mut paths = required.clone();
    if matches!(scope, Scope::NamedAndUnlabeled) {
        paths.extend(find_unlabeled(root, &unlabeled)?);
    }
    paths.sort();
    paths.dedup();
    if paths.is_empty() {
        return Ok(());
    }
    if !root.join(resolve(root, &policy.file_contexts)?).is_file() {
        bail!("the image has no {}", policy.file_contexts);
    }

    // `setfiles` is the guest's program, run like every other one here: with a private /dev, removed afterwards.
    let _dev = crate::ChrootDev::mount(root)?;
    let mut list = Vec::new();
    for path in &paths {
        use std::os::unix::ffi::OsStrExt;
        list.push(b'/');
        list.extend_from_slice(path.as_os_str().as_bytes());
        list.push(0);
    }
    fs::write(root.join(LIST), list).context("writing the list of files to label")?;
    let result = g
        .command(&[
            "setfiles",
            "-F",
            "-0",
            "-f",
            &format!("/{LIST}"),
            &policy.file_contexts,
        ])
        .context("running the guest's setfiles");
    let _ = fs::remove_file(root.join(LIST));
    result?;

    let missed: Vec<String> = required
        .iter()
        .filter(|p| unlabeled(&root.join(p)))
        .map(|p| format!("/{}", p.display()))
        .collect();
    if !missed.is_empty() {
        bail!("setfiles left {} without a label", missed.join(", "));
    }
    tracing::info!(paths = paths.len(), "set SELinux labels in the image");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn reads_the_mode_and_policy_type() {
        let p = parse_config(
            "# SELINUX=disabled\nSELINUX=enforcing\n# comment\nSELINUXTYPE=targeted\n",
        )
        .unwrap();
        assert!(p.enforcing);
        assert_eq!(
            p.file_contexts,
            "/etc/selinux/targeted/contexts/files/file_contexts"
        );
        assert!(!parse_config("SELINUX=\"Permissive\"\n").unwrap().enforcing);
        assert_eq!(
            parse_config("SELINUX=disabled\nSELINUXTYPE=targeted\n"),
            None
        );
        assert_eq!(parse_config(""), None);
        assert_eq!(
            parse_config("SELINUX=enforcing\nSELINUXTYPE=../../x\n"),
            None
        );
    }

    #[test]
    fn an_image_without_selinux_has_no_policy() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(policy(root.path()).unwrap(), None);
    }

    #[test]
    fn symlinks_are_followed_inside_the_image_only() {
        let root = tempfile::tempdir().unwrap();
        let r = root.path();
        fs::create_dir_all(r.join("usr/lib")).unwrap();
        fs::create_dir_all(r.join("etc")).unwrap();
        symlink("usr/lib", r.join("lib")).unwrap();
        symlink("/usr/lib", r.join("etc/abs")).unwrap();
        symlink("../../../../../etc", r.join("usr/up")).unwrap();
        assert_eq!(resolve(r, "/lib/a").unwrap(), Path::new("usr/lib/a"));
        assert_eq!(resolve(r, "/etc/abs/a").unwrap(), Path::new("usr/lib/a"));
        assert_eq!(
            resolve(r, "/usr/up/passwd").unwrap(),
            Path::new("etc/passwd")
        );
        assert_eq!(resolve(r, "/../../x").unwrap(), Path::new("x"));
        symlink("loop", r.join("loop")).unwrap();
        assert!(resolve(r, "/loop").is_err());
    }

    #[test]
    fn finds_unlabeled_paths_without_entering_volatile_or_listed_directories() {
        let root = tempfile::tempdir().unwrap();
        let r = root.path();
        for dir in ["etc", "usr/local/new/deep", "tmp", "var/tmp", "var/lib"] {
            fs::create_dir_all(r.join(dir)).unwrap();
        }
        for file in [
            "etc/new",
            "etc/old",
            "usr/local/new/deep/f",
            "tmp/new",
            "var/tmp/new",
            "var/lib/new",
        ] {
            fs::write(r.join(file), b"").unwrap();
        }
        symlink("/etc", r.join("usr/new-link")).unwrap();
        let is_new = |p: &Path| p.file_name().unwrap().to_string_lossy().starts_with("new");
        let found = find_unlabeled(r, &is_new).unwrap();
        assert_eq!(
            found,
            ["etc/new", "usr/local/new", "usr/new-link", "var/lib/new"].map(PathBuf::from)
        );
    }
}
