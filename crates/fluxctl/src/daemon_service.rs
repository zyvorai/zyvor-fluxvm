// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Which service runs the daemon, and the exact command that restarts it. Everything external goes through the
//! [`Runner`], so tests use a fake and never run `launchctl` or `stat`.
//!
//! On macOS the daemon can be started by three different launchd jobs: our own LaunchAgent (`dev.zyvor.fluxvm`, from
//! `fluxctl service install`) or the one Homebrew writes (`sh.brew.fluxvm`, older Homebrew `homebrew.mxcl.fluxvm`). The
//! job is found by asking launchd which of them is loaded in the console user's `gui/<uid>` domain, never assumed.

use crate::studio_publish::runner::Runner;

/// `(label, restart-with-brew)` for each launchd job that can run the daemon.
pub const LABELS: [(&str, bool); 3] = [
    ("dev.zyvor.fluxvm", false),
    ("sh.brew.fluxvm", true),
    ("homebrew.mxcl.fluxvm", true),
];

pub const BREW_FORMULA: &str = "zyvorai/tap/fluxvm";

/// The user who owns the login session: `/dev/console`'s owner, which stays the user under `sudo` (where the effective
/// uid is 0 and `gui/0` is the wrong domain).
pub fn console_uid(run: &dyn Runner) -> Option<u32> {
    let o = run.run("stat", &["-f", "%u", "/dev/console"], None);
    o.ok().then(|| o.stdout.trim().parse().ok()).flatten()
}

/// The launchd labels from [`LABELS`] that are loaded in `gui/<uid>`.
pub fn loaded_labels(run: &dyn Runner, uid: u32) -> Vec<&'static str> {
    LABELS
        .iter()
        .map(|(l, _)| *l)
        .filter(|l| {
            run.run("launchctl", &["print", &format!("gui/{uid}/{l}")], None)
                .ok()
        })
        .collect()
}

/// The restart command for the daemon on this platform, as text to show an operator.
pub fn restart_command(run: &dyn Runner, macos: bool) -> String {
    if !macos {
        return "sudo systemctl restart fluxvm   (OpenRC: rc-service fluxvm restart)".into();
    }
    let uid = console_uid(run);
    let loaded = uid.map(|u| loaded_labels(run, u)).unwrap_or_default();
    restart_text(true, uid, &loaded)
}

/// The text for [`restart_command`] from facts already gathered: the console uid and the loaded launchd labels.
pub fn restart_text<S: AsRef<str>>(macos: bool, uid: Option<u32>, loaded: &[S]) -> String {
    if !macos {
        return "sudo systemctl restart fluxvm   (OpenRC: rc-service fluxvm restart)".into();
    }
    let loaded: Vec<&str> = loaded.iter().map(AsRef::as_ref).collect();
    let gui = uid.map_or("$(id -u)".to_string(), |u| u.to_string());
    let cmd = |l: &str| {
        if LABELS.iter().any(|(n, brew)| *n == l && *brew) {
            format!("brew services restart {BREW_FORMULA}")
        } else {
            format!("launchctl kickstart -k gui/{gui}/{l}")
        }
    };
    match loaded.as_slice() {
        [] => format!(
            "no FluxVM launchd job is loaded for this user: start the daemon (`fluxctl service install`, or `brew services start {BREW_FORMULA}`), or if you run `fluxctl serve` by hand, stop it and start it again"
        ),
        [one] => cmd(one),
        many => format!(
            "more than one FluxVM job is loaded ({}); only one should run the daemon. Restart the one you use: {}",
            many.join(", "),
            many.iter().map(|l| cmd(l)).collect::<Vec<_>>().join(" or ")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::studio_publish::runner::Out;
    use std::cell::RefCell;

    /// A fake host: `console` is `/dev/console`'s owner, `loaded` the launchd labels loaded for it.
    struct Fake {
        console: Option<u32>,
        loaded: Vec<String>,
        log: RefCell<Vec<String>>,
    }
    impl Runner for Fake {
        fn run(&self, prog: &str, args: &[&str], _: Option<&[u8]>) -> Out {
            self.log
                .borrow_mut()
                .push(format!("{prog} {}", args.join(" ")));
            match (prog, args) {
                ("stat", _) => match self.console {
                    Some(u) => Out::success(&format!("{u}\n")),
                    None => Out::fail(1, "no such file"),
                },
                ("launchctl", ["print", t]) => {
                    if self
                        .loaded
                        .iter()
                        .any(|l| format!("gui/{}/{l}", self.console.unwrap_or(0)) == *t)
                    {
                        Out::success("state = running\n")
                    } else {
                        Out::fail(113, "Could not find service")
                    }
                }
                _ => panic!("unexpected {prog} {args:?}"),
            }
        }
    }
    fn fake(console: Option<u32>, loaded: &[&str]) -> Fake {
        Fake {
            console,
            loaded: loaded.iter().map(|s| s.to_string()).collect(),
            log: RefCell::new(vec![]),
        }
    }

    #[test]
    fn linux_restarts_the_systemd_unit() {
        assert!(
            restart_command(&fake(None, &[]), false).starts_with("sudo systemctl restart fluxvm")
        );
    }

    #[test]
    fn our_own_launch_agent_is_kicked_in_the_console_users_domain() {
        let f = fake(Some(501), &["dev.zyvor.fluxvm"]);
        assert_eq!(
            restart_command(&f, true),
            "launchctl kickstart -k gui/501/dev.zyvor.fluxvm"
        );
    }

    #[test]
    fn a_homebrew_job_is_restarted_with_brew_not_a_made_up_label() {
        let f = fake(Some(501), &["sh.brew.fluxvm"]);
        assert_eq!(
            restart_command(&f, true),
            "brew services restart zyvorai/tap/fluxvm"
        );
        let g = fake(Some(501), &["homebrew.mxcl.fluxvm"]);
        assert_eq!(
            restart_command(&g, true),
            "brew services restart zyvorai/tap/fluxvm"
        );
    }

    #[test]
    fn nothing_loaded_and_two_loaded_are_said_plainly() {
        let none = restart_command(&fake(Some(501), &[]), true);
        assert!(none.contains("no FluxVM launchd job is loaded"), "{none}");
        let two = restart_command(
            &fake(Some(501), &["dev.zyvor.fluxvm", "sh.brew.fluxvm"]),
            true,
        );
        assert!(
            two.contains("more than one")
                && two.contains("kickstart -k gui/501/dev.zyvor.fluxvm")
                && two.contains("brew services restart"),
            "{two}"
        );
    }

    #[test]
    fn an_unreadable_console_falls_back_to_the_shell_uid() {
        let f = fake(None, &[]);
        let s = restart_command(&f, true);
        assert!(s.contains("no FluxVM launchd job is loaded"), "{s}");
        assert_eq!(console_uid(&f), None);
    }

    #[test]
    fn under_sudo_the_console_user_not_root_is_used() {
        // The runner is asked for the console owner, not for uid 0.
        let f = fake(Some(502), &["dev.zyvor.fluxvm"]);
        let s = restart_command(&f, true);
        assert!(s.contains("gui/502/") && !s.contains("gui/0/"), "{s}");
        assert!(
            f.log
                .borrow()
                .iter()
                .any(|l| l.starts_with("stat -f %u /dev/console"))
        );
    }
}
