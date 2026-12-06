// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! What the real binary says when it refuses, or documents, a command.

use std::process::Command;

fn fluxctl(args: &[&str]) -> (bool, String) {
    let home = tempfile::tempdir().unwrap();
    let config = home.path().join("fluxvm.toml");
    std::fs::write(
        &config,
        format!(
            "state_dir = {:?}\nrun_dir = {:?}\nlisten = \"127.0.0.1:47999\"\n",
            home.path().join("state"),
            home.path().join("run")
        ),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_fluxctl"))
        .args(args)
        .current_dir(home.path())
        .env_clear()
        .env("HOME", home.path())
        .env("FLUXVM_CONFIG", config)
        .env("COLUMNS", "400")
        .output()
        .unwrap();
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

#[test]
fn a_mac_command_without_a_daemon_says_how_to_name_one() {
    let (ok, out) = fluxctl(&["mac", "volume", "inspect", "cache"]);
    assert!(!ok, "{out}");
    assert!(out.contains("--server http://127.0.0.1:47999"), "{out}");
    assert!(!out.contains("run/ps/rm/exec"), "{out}");
}

#[test]
fn up_help_says_which_flags_a_stack_refuses() {
    let (ok, out) = fluxctl(&["up", "--help"]);
    assert!(ok, "{out}");
    for flag in ["--yes", "--dry-run", "--json"] {
        let at = out
            .lines()
            .position(|l| l.trim_start().starts_with("-") && l.contains(flag))
            .unwrap_or_else(|| panic!("no {flag} in {out}"));
        let text = out.lines().skip(at).take(4).collect::<Vec<_>>().join(" ");
        assert!(text.contains("refused with a stack"), "{flag}: {text}");
    }
}
