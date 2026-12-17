// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Every external program `studio publish` uses (systemctl, kubectl, openssl, ip, nft, ss, curl, ...) goes through
//! [`Runner`], so tests can replace the machine with a recording fake. Secrets are only ever passed on stdin, never
//! as arguments, and the log of a run records the stdin length, not its content.

use std::io::Write as _;
use std::process::{Command, Stdio};

#[derive(Clone, Debug, Default)]
pub struct Out {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Out {
    pub fn ok(&self) -> bool {
        self.code == 0
    }
    pub fn success(stdout: &str) -> Out {
        Out {
            code: 0,
            stdout: stdout.into(),
            stderr: String::new(),
        }
    }
    pub fn fail(code: i32, stderr: &str) -> Out {
        Out {
            code,
            stdout: String::new(),
            stderr: stderr.into(),
        }
    }
}

pub trait Runner {
    fn run(&self, prog: &str, args: &[&str], stdin: Option<&[u8]>) -> Out;
}

pub struct SystemRunner;

impl Runner for SystemRunner {
    fn run(&self, prog: &str, args: &[&str], stdin: Option<&[u8]>) -> Out {
        let mut c = Command::new(prog);
        c.args(args)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = match c.spawn() {
            Ok(c) => c,
            Err(e) => return Out::fail(127, &format!("{prog}: {e}")),
        };
        if let (Some(data), Some(mut si)) = (stdin, child.stdin.take()) {
            let _ = si.write_all(data);
        }
        match child.wait_with_output() {
            Ok(o) => Out {
                code: o.status.code().unwrap_or(-1),
                stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
            },
            Err(e) => Out::fail(126, &e.to_string()),
        }
    }
}

#[cfg(test)]
pub use fake::FakeRunner;

#[cfg(test)]
mod fake {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    struct Rule {
        needle: String,
        answers: Vec<Out>,
        used: usize,
    }

    /// Answers commands from rules ("the command line contains NEEDLE"); the first rule that matches wins, a rule with
    /// several answers hands them out in order and then repeats the last. Unmatched commands fail with 127.
    #[derive(Clone, Default)]
    pub struct FakeRunner {
        rules: Rc<RefCell<Vec<Rule>>>,
        pub log: Rc<RefCell<Vec<String>>>,
        pub stdins: Rc<RefCell<Vec<(String, Vec<u8>)>>>,
    }

    impl FakeRunner {
        pub fn new() -> Self {
            Self::default()
        }
        pub fn on(&self, needle: &str, out: Out) -> &Self {
            self.on_seq(needle, vec![out])
        }
        pub fn on_seq(&self, needle: &str, answers: Vec<Out>) -> &Self {
            self.rules.borrow_mut().push(Rule {
                needle: needle.into(),
                answers,
                used: 0,
            });
            self
        }
        /// Every command that ran, one line each ("prog arg arg", stdin shown only as its length).
        pub fn commands(&self) -> Vec<String> {
            self.log.borrow().clone()
        }
        pub fn ran(&self, needle: &str) -> bool {
            self.log.borrow().iter().any(|l| l.contains(needle))
        }
        pub fn count(&self, needle: &str) -> usize {
            self.log
                .borrow()
                .iter()
                .filter(|l| l.contains(needle))
                .count()
        }
        pub fn stdin_of(&self, needle: &str) -> Option<String> {
            self.stdins
                .borrow()
                .iter()
                .find(|(c, _)| c.contains(needle))
                .map(|(_, d)| String::from_utf8_lossy(d).into_owned())
        }
    }

    impl Runner for FakeRunner {
        fn run(&self, prog: &str, args: &[&str], stdin: Option<&[u8]>) -> Out {
            let line = format!("{prog} {}", args.join(" "));
            let shown = match stdin {
                Some(d) => format!("{line} <stdin {}B>", d.len()),
                None => line.clone(),
            };
            self.log.borrow_mut().push(shown);
            if let Some(d) = stdin {
                self.stdins.borrow_mut().push((line.clone(), d.to_vec()));
            }
            let mut rules = self.rules.borrow_mut();
            for r in rules.iter_mut() {
                if line.contains(&r.needle) {
                    let i = r.used.min(r.answers.len() - 1);
                    r.used += 1;
                    return r.answers[i].clone();
                }
            }
            Out::fail(127, "not faked")
        }
    }
}
