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
