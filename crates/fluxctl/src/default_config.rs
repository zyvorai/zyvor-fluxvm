// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The one default config file, so the daemon and every `fluxctl` command that edits or checks the config agree.
//!
//! Precedence everywhere: `--config FILE`, then `FLUXVM_CONFIG` (both are the global `--config` flag, clap folds the
//! environment variable into it), then the default below, then built-in defaults with no file at all.
//!
//! * macOS: `~/.config/fluxvm/config.toml`, the path `fluxctl config path` has always printed. `fluxctl serve`, `config
//!   check|path|set`, `user ...`, `studio ...` and `service install` use it when no `--config` is given. Nothing is
//!   read from it unless the file exists, so a Mac without the file behaves exactly as before.
//! * Linux: no implicit file for the daemon (the systemd unit passes `--config /etc/fluxvm.toml`). `fluxctl user` and
//!   `fluxctl studio` fall back to `/etc/fluxvm.toml` when it exists, as before.

use std::path::{Path, PathBuf};

/// Where the default lives on this platform, if it has one for the daemon.
pub fn macos_default(home: &Path) -> PathBuf {
    home.join(".config/fluxvm/config.toml")
}

/// The file to use: the given one, else the macOS default when `macos` and it exists.
pub fn effective_with(
    given: Option<&Path>,
    home: Option<&Path>,
    macos: bool,
    exists: &dyn Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if let Some(g) = given {
        return Some(g.to_path_buf());
    }
    let d = macos_default(home?);
    (macos && exists(&d)).then_some(d)
}

/// [`effective_with`] on this machine.
pub fn effective(given: Option<&Path>) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    effective_with(given, home.as_deref(), cfg!(target_os = "macos"), &|p| {
        p.is_file()
    })
}

/// The config path to edit, which may not exist yet: the given one, else the macOS default (created on first write),
/// else `/etc/fluxvm.toml` when that exists.
pub fn for_editing_with(
    given: Option<&Path>,
    home: Option<&Path>,
    macos: bool,
    etc_exists: bool,
) -> Option<PathBuf> {
    if let Some(g) = given {
        return Some(g.to_path_buf());
    }
    if macos {
        return home.map(macos_default);
    }
    etc_exists.then(|| PathBuf::from("/etc/fluxvm.toml"))
}

pub fn for_editing(given: Option<&Path>) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    for_editing_with(
        given,
        home.as_deref(),
        cfg!(target_os = "macos"),
        Path::new("/etc/fluxvm.toml").exists(),
    )
}

/// One line saying which file is in use and why, or that there is none, for `serve` and `config check`.
pub fn describe(
    given: Option<&Path>,
    used: Option<&Path>,
    home: Option<&Path>,
    macos: bool,
) -> String {
    match (given, used) {
        (Some(g), _) => format!("config: {} (from --config or FLUXVM_CONFIG)", g.display()),
        (None, Some(u)) => format!("config: {} (the default location on this Mac)", u.display()),
        (None, None) => match (macos, home) {
            (true, Some(h)) => format!(
                "config: none (no --config, no FLUXVM_CONFIG and no file at {}); running on built-in defaults",
                macos_default(h).display()
            ),
            _ => "config: none (no --config and no FLUXVM_CONFIG); running on built-in defaults"
                .into(),
        },
    }
}

pub fn describe_now(given: Option<&Path>) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    describe(
        given,
        effective(given).as_deref(),
        home.as_deref(),
        cfg!(target_os = "macos"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/Users/u";
    fn d() -> PathBuf {
        PathBuf::from("/Users/u/.config/fluxvm/config.toml")
    }

    #[test]
    fn flag_or_env_wins_over_the_default_even_when_the_default_exists() {
        let given = PathBuf::from("/x/f.toml");
        let got = effective_with(Some(&given), Some(Path::new(HOME)), true, &|_| true);
        assert_eq!(got, Some(given));
    }

    #[test]
    fn macos_uses_the_default_only_when_it_exists() {
        let h = Some(Path::new(HOME));
        assert_eq!(effective_with(None, h, true, &|p| p == d()), Some(d()));
        assert_eq!(effective_with(None, h, true, &|_| false), None);
        assert_eq!(effective_with(None, None, true, &|_| true), None);
    }

    #[test]
    fn linux_has_no_implicit_daemon_config() {
        let h = Some(Path::new(HOME));
        assert_eq!(effective_with(None, h, false, &|_| true), None);
    }

    #[test]
    fn editing_targets_the_default_on_a_mac_even_before_it_exists() {
        let h = Some(Path::new(HOME));
        assert_eq!(for_editing_with(None, h, true, false), Some(d()));
        assert_eq!(for_editing_with(None, None, true, true), None);
        assert_eq!(
            for_editing_with(None, h, false, true),
            Some(PathBuf::from("/etc/fluxvm.toml"))
        );
        assert_eq!(for_editing_with(None, h, false, false), None);
        let g = PathBuf::from("/g.toml");
        assert_eq!(for_editing_with(Some(&g), h, true, true), Some(g));
    }

    #[test]
    fn the_log_line_says_which_file_or_that_there_is_none() {
        let h = Some(Path::new(HOME));
        let given = PathBuf::from("/x/f.toml");
        assert_eq!(
            describe(Some(&given), Some(&given), h, true),
            "config: /x/f.toml (from --config or FLUXVM_CONFIG)"
        );
        assert_eq!(
            describe(None, Some(&d()), h, true),
            "config: /Users/u/.config/fluxvm/config.toml (the default location on this Mac)"
        );
        let none = describe(None, None, h, true);
        assert!(
            none.contains("none")
                && none.contains("/Users/u/.config/fluxvm/config.toml")
                && none.contains("built-in defaults"),
            "{none}"
        );
        assert!(!describe(None, None, h, false).contains(".config"));
    }
}
