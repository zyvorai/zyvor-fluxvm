// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Shared plumbing for `fluxctl apple status` and `fluxctl mac-fleet init`: running the `fluxctl` binary itself ([`Cmd`]),
//! asking the person ([`Ask`]), finding the fleet inventory, and reading `mac doctor` output. The guided first run and the
//! cheatsheet are in `mac_ux`; this module has no commands of its own. Both seams have fakes under `#[cfg(test)]`.

use serde_json::Value;
use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;

// ---- running commands ----------------------------------------------------------------------------------------------------

/// The result of one command.
#[derive(Debug, Clone, Default)]
pub struct Out {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Out {
    pub fn ok(&self) -> bool {
        self.code == 0
    }
    /// stderr, else stdout: where a failing command says why.
    pub fn why(&self) -> String {
        let t = if self.stderr.trim().is_empty() {
            &self.stdout
        } else {
            &self.stderr
        };
        t.trim().to_owned()
    }
}

/// Which program to run: this `fluxctl` (with the user's `--server` and `--context`), or another tool by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // `Other` is only built by tests here
pub enum Prog<'a> {
    Fluxctl,
    Other(&'a str),
}

pub trait Cmd {
    fn run(&self, prog: Prog<'_>, args: &[String]) -> Out;
    /// Whether something answers on this TCP address (the local daemon).
    fn reachable(&self, addr: &str) -> bool;
    /// A daemon address is already configured (`--server`, `--context`, FLUXVM_URL or FLUXCTL_CONTEXT).
    fn has_server(&self) -> bool;
}

pub struct SelfCmd {
    flags: Vec<String>,
    env: Vec<(String, String)>,
}

impl SelfCmd {
    pub fn from_argv() -> Self {
        let argv: Vec<String> = std::env::args().collect();
        let (flags, env) = passthrough(&argv);
        Self { flags, env }
    }
}

/// The global flags that must follow a nested `fluxctl` call: `--server`, `--context`; the token only through the environment so
/// it never lands in a second command line.
pub fn passthrough(argv: &[String]) -> (Vec<String>, Vec<(String, String)>) {
    let (mut flags, mut env) = (vec![], vec![]);
    let mut i = 0;
    while i < argv.len() {
        let a = &argv[i];
        for name in ["--server", "--context", "--server-token"] {
            let value = if a == name {
                i += 1;
                argv.get(i).cloned()
            } else {
                a.strip_prefix(&format!("{name}=")).map(str::to_owned)
            };
            if let Some(v) = value {
                if name == "--server-token" {
                    env.push(("FLUXVM_TOKEN".to_owned(), v));
                } else {
                    flags.push(name.to_owned());
                    flags.push(v);
                }
                break;
            }
        }
        i += 1;
    }
    (flags, env)
}

impl Cmd for SelfCmd {
    fn run(&self, prog: Prog<'_>, args: &[String]) -> Out {
        let mut c = match prog {
            Prog::Fluxctl => match std::env::current_exe() {
                Ok(exe) => {
                    let mut c = std::process::Command::new(exe);
                    c.args(&self.flags).envs(self.env.iter().cloned());
                    c
                }
                Err(e) => {
                    return Out {
                        code: 127,
                        stderr: format!("cannot find fluxctl itself: {e}"),
                        ..Out::default()
                    };
                }
            },
            Prog::Other(p) => std::process::Command::new(p),
        };
        match c.args(args).stdin(std::process::Stdio::null()).output() {
            Ok(o) => Out {
                code: o.status.code().unwrap_or(1),
                stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
            },
            Err(e) => Out {
                code: 127,
                stderr: format!("cannot run {prog:?}: {e}"),
                ..Out::default()
            },
        }
    }

    fn has_server(&self) -> bool {
        !self.flags.is_empty()
            || ["FLUXVM_URL", "FLUXCTL_CONTEXT"]
                .iter()
                .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
    }

    fn reachable(&self, addr: &str) -> bool {
        use std::net::ToSocketAddrs;
        addr.to_socket_addrs()
            .ok()
            .and_then(|mut a| a.next())
            .is_some_and(|a| {
                std::net::TcpStream::connect_timeout(&a, std::time::Duration::from_millis(400))
                    .is_ok()
            })
    }
}

// ---- asking -----------------------------------------------------------------------------------------------------------------

/// The person at the keyboard, or nobody.
pub trait Ask {
    /// Stdin and stdout are a terminal: questions may be asked.
    fn interactive(&self) -> bool;
    fn confirm(&self, question: &str, default: bool) -> bool;
    /// A line of text; empty input gives `default`.
    fn input(&self, question: &str, default: &str) -> String;
}

pub struct Tty;

impl Ask for Tty {
    fn interactive(&self) -> bool {
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
    }

    fn confirm(&self, question: &str, default: bool) -> bool {
        let hint = if default { "Y/n" } else { "y/N" };
        let line = self.input(&format!("{question} [{hint}]"), "");
        match line.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" => true,
            "n" | "no" => false,
            _ => default,
        }
    }

    fn input(&self, question: &str, default: &str) -> String {
        if default.is_empty() {
            print!("{question}: ");
        } else {
            print!("{question} [{default}]: ");
        }
        std::io::stdout().flush().ok();
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line).unwrap_or(0) == 0 {
            return default.to_owned();
        }
        let t = line.trim();
        if t.is_empty() { default } else { t }.to_owned()
    }
}

/// `./fleet.yaml|yml|json`, else the same under `~/.config/fluxvm/`.
pub fn default_inventory() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    [
        Some(PathBuf::from("fleet")),
        home.map(|h| h.join(".config/fluxvm/fleet")),
    ]
    .into_iter()
    .flatten()
    .find(|p| crate::mac_fleet_inv::resolve_path(p).is_ok())
}

pub const DEFAULT_DAEMON: &str = "127.0.0.1:7788";
#[derive(Debug, Clone)]
pub struct DoctorCheck {
    pub name: String,
    pub status: String,
    pub detail: String,
    pub fix: String,
}

/// `mac doctor --json`: `{"ok":..,"checks":[{name,status,detail,fix}]}`. The bool says it parsed at all.
pub fn parse_doctor(text: &str) -> (Vec<DoctorCheck>, bool) {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return (vec![], false);
    };
    let Some(arr) = v["checks"].as_array() else {
        return (vec![], false);
    };
    let get = |c: &Value, k: &str| c[k].as_str().unwrap_or_default().to_owned();
    (
        arr.iter()
            .map(|c| DoctorCheck {
                name: get(c, "name"),
                status: get(c, "status"),
                detail: get(c, "detail"),
                fix: get(c, "fix"),
            })
            .collect(),
        true,
    )
}

/// The references in `mac images --json`.
pub fn local_images(o: &Out) -> Vec<String> {
    if !o.ok() {
        return vec![];
    }
    serde_json::from_str::<Value>(&o.stdout)
        .ok()
        .and_then(|v| {
            v.as_array().map(|a| {
                a.iter()
                    .filter_map(|i| i["reference"].as_str().map(str::to_owned))
                    .collect()
            })
        })
        .unwrap_or_default()
}

#[cfg(test)]
pub mod fake {
    use super::*;
    use std::sync::Mutex;

    /// A scripted [`Cmd`]: the first rule whose text is contained in `"fluxctl arg arg"` answers; the rest exit 0 silently.
    pub struct FakeCmd {
        rules: Vec<(String, Out)>,
        pub calls: Mutex<Vec<String>>,
        pub daemon_up: bool,
        pub has_server: bool,
        /// The daemon starts answering once a `service install` was run.
        pub up_after_install: bool,
        installed: std::sync::atomic::AtomicBool,
    }

    impl FakeCmd {
        pub fn new(rules: &[(&str, i32, &str)]) -> Self {
            Self {
                rules: rules
                    .iter()
                    .map(|(k, code, out)| {
                        (
                            k.to_string(),
                            Out {
                                code: *code,
                                stdout: out.to_string(),
                                stderr: if *code == 0 {
                                    String::new()
                                } else {
                                    out.to_string()
                                },
                            },
                        )
                    })
                    .collect(),
                calls: Mutex::new(vec![]),
                daemon_up: true,
                has_server: false,
                up_after_install: false,
                installed: Default::default(),
            }
        }
        pub fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Cmd for FakeCmd {
        fn run(&self, prog: Prog<'_>, args: &[String]) -> Out {
            let name = match prog {
                Prog::Fluxctl => "fluxctl".to_owned(),
                Prog::Other(p) => p.to_owned(),
            };
            let line = format!("{name} {}", args.join(" "));
            self.calls.lock().unwrap().push(line.clone());
            if line.contains("service install") {
                self.installed
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
            self.rules
                .iter()
                .find(|(k, _)| line.contains(k.as_str()))
                .map(|(_, o)| o.clone())
                .unwrap_or_default()
        }
        fn reachable(&self, _addr: &str) -> bool {
            self.daemon_up
                || (self.up_after_install
                    && self.installed.load(std::sync::atomic::Ordering::SeqCst))
        }
        fn has_server(&self) -> bool {
            self.has_server
        }
    }

    /// A scripted person: `answers` are consumed in order by `confirm` and `input`.
    pub struct FakeAsk {
        pub tty: bool,
        pub answers: Mutex<Vec<String>>,
        pub asked: Mutex<Vec<String>>,
    }

    impl FakeAsk {
        pub fn new(tty: bool, answers: &[&str]) -> Self {
            Self {
                tty,
                answers: Mutex::new(answers.iter().rev().map(|s| s.to_string()).collect()),
                asked: Mutex::new(vec![]),
            }
        }
    }

    impl Ask for FakeAsk {
        fn interactive(&self) -> bool {
            self.tty
        }
        fn confirm(&self, q: &str, default: bool) -> bool {
            self.asked.lock().unwrap().push(q.to_owned());
            match self.answers.lock().unwrap().pop().as_deref() {
                Some("y") => true,
                Some("n") => false,
                _ => default,
            }
        }
        fn input(&self, q: &str, default: &str) -> String {
            self.asked.lock().unwrap().push(q.to_owned());
            match self.answers.lock().unwrap().pop() {
                Some(a) if !a.is_empty() => a,
                _ => default.to_owned(),
            }
        }
    }
}
