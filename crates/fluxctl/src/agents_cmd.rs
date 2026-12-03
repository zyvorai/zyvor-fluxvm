// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: Apache-2.0

//! `fluxctl agents [list] | show NAME | restart NAME | stop NAME | logs NAME [-f] | repair [--dry-run] | repoint NAME`: every
//! FluxVM LaunchAgent on this Mac in one place, with a plain-English health and what to do. Studio: Home, Background services. The logic is `fluxvm_core::launch_agents`.

use anyhow::{Result, bail};
use fluxvm_core::launch_agents::{self as la, Health};

#[derive(clap::Subcommand)]
pub enum AgentsCommand {
    /// List every FluxVM LaunchAgent: what it is, loaded or not, pid, last exit and what to do. Exit 1 when any needs attention.
    List {
        /// The raw document instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// One agent in full: health, what to do, program, restarts, plist and log, and the last lines of its log.
    Show {
        name: String,
        /// The raw document instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Unload one agent (its plist stays, so `restart` or `repair` brings it back). Use it to pause a service without
    /// uninstalling it; it comes back at the next login.
    Stop { name: String },
    /// Point a STALE agent (its program is gone) at a program that exists: the same `fluxctl` or `fluxvm-agent` next to this
    /// one, or `--program PATH`. Keeps `<plist>.bak`, then loads it again. Says what it would do unless `--yes`.
    Repoint {
        name: String,
        /// The program to run instead of the missing one (needed for anything that is not `fluxctl` or `fluxvm-agent`).
        #[arg(long)]
        program: Option<std::path::PathBuf>,
        /// Make the change. Without it, only say what would change.
        #[arg(long)]
        yes: bool,
    },
    /// Restart one: its label or a short name (`daemon`, `kube`, `docker`, `node-agent`, `vmnet`, `usb`). An agent that is
    /// installed but not loaded is loaded instead.
    Restart { name: String },
    /// Print the end of one agent's log (the file its plist writes to): a label or short name, `-n` lines (default 50).
    Logs {
        name: String,
        #[arg(short = 'n', long, default_value_t = 50)]
        lines: usize,
        /// Keep printing what is appended (Ctrl-C stops).
        #[arg(short = 'f', long)]
        follow: bool,
    },
    /// Load every agent that is installed but not loaded. Never edits or deletes a plist, never uses sudo.
    Repair {
        /// Only say which would be loaded.
        #[arg(long)]
        dry_run: bool,
    },
}

fn home() -> Result<std::path::PathBuf> {
    std::env::var_os("HOME")
        .map(Into::into)
        .ok_or_else(|| anyhow::anyhow!("HOME is not set"))
}

/// `logs -f`: print what is appended to the agent's log until interrupted. Polls twice a second; a rotated log starts over.
fn follow_log(home: &std::path::Path, name: &str) -> Result<i32> {
    let a = match la::show(home, &la::System, name) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return Ok(1);
        }
    };
    let Some(path) = a.log else {
        eprintln!("{} has no log file in its plist", a.label);
        return Ok(1);
    };
    let mut offset = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        match la::read_from(&path, offset) {
            Ok((text, next)) => {
                if !text.is_empty() {
                    print!("{text}");
                    use std::io::Write;
                    let _ = std::io::stdout().flush();
                }
                offset = next;
            }
            // Not there yet (the agent has not written anything): keep waiting.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                eprintln!("cannot read {}: {e}", path.display());
                return Ok(1);
            }
        }
    }
}

fn word(h: Health) -> &'static str {
    match h {
        Health::Ok => "OK",
        Health::NotLoaded => "NOT LOADED",
        Health::Crashing => "FAILING",
        Health::StaleProgram => "STALE",
    }
}

/// Exit code: 0 healthy, 1 something needs attention.
pub fn run(cmd: Option<AgentsCommand>) -> Result<i32> {
    if !cfg!(target_os = "macos") {
        bail!("LaunchAgents exist only on macOS; on Linux use `systemctl --user status fluxvm`");
    }
    let home = home()?;
    match cmd.unwrap_or(AgentsCommand::List { json: false }) {
        AgentsCommand::List { json } => {
            let r = la::list(&home, &la::System);
            if json {
                println!("{}", serde_json::to_string_pretty(&r)?);
            } else {
                println!("{}", r.headline);
                for a in &r.agents {
                    let mut run = a
                        .pid
                        .map(|p| format!("pid {p}"))
                        .unwrap_or_else(|| "not running".into());
                    // A big restart count with no process is a crash loop; say it where the eye is.
                    if let Some(n) = a.runs.filter(|n| *n > 1) {
                        run.push_str(&format!(", started {n} times"));
                    }
                    println!(
                        "  {:<11} {:<38} {}  ({})",
                        word(a.health),
                        a.name,
                        run,
                        a.label
                    );
                    if let Some(w) = &a.what_to_do {
                        println!("              {w}");
                    }
                }
            }
            Ok(i32::from(r.agents.iter().any(|a| a.health != Health::Ok)))
        }
        AgentsCommand::Restart { name } => match la::restart(&home, &la::System, &name) {
            Ok(label) => {
                println!("restarted {label}");
                Ok(0)
            }
            Err(e) => {
                eprintln!("{e}");
                Ok(1)
            }
        },
        AgentsCommand::Logs {
            name,
            lines,
            follow,
        } => match la::log_tail(&home, &la::System, &name, lines) {
            Ok(t) => {
                println!("{t}");
                if follow {
                    return follow_log(&home, &name);
                }
                Ok(0)
            }
            Err(e) => {
                eprintln!("{e}");
                Ok(1)
            }
        },
        AgentsCommand::Show { name, json } => match la::show(&home, &la::System, &name) {
            Ok(a) => {
                if json {
                    println!("{}", serde_json::to_string_pretty(&a)?);
                } else {
                    println!("{} ({})", a.name, a.label);
                    println!("  health   {}", word(a.health));
                    if let Some(w) = &a.what_to_do {
                        println!("  advice   {w}");
                    }
                    println!(
                        "  running  {}",
                        a.pid.map_or("no".into(), |p| format!("pid {p}"))
                    );
                    println!(
                        "  started  {} times, last exit {}",
                        a.runs.map_or("?".into(), |n| n.to_string()),
                        a.last_exit_code.map_or("?".into(), |c| c.to_string())
                    );
                    println!(
                        "  program  {}{}",
                        a.program.as_deref().unwrap_or("not recorded"),
                        if a.program_exists { "" } else { "  (missing)" }
                    );
                    println!("  plist    {}", a.plist.display());
                    if let Some(l) = &a.log {
                        println!("  log      {}", l.display());
                        if let Ok(t) = la::tail(l, 10) {
                            if !t.is_empty() {
                                println!("  last lines of the log:");
                                for line in t.lines() {
                                    println!("    {line}");
                                }
                            }
                        }
                    }
                }
                Ok(i32::from(a.health != Health::Ok))
            }
            Err(e) => {
                eprintln!("{e}");
                Ok(1)
            }
        },
        AgentsCommand::Stop { name } => match la::stop(&home, &la::System, &name) {
            Ok(label) => {
                println!(
                    "stopped {label} (its plist is still there: `fluxctl agents restart {name}` loads it again)"
                );
                Ok(0)
            }
            Err(e) => {
                eprintln!("{e}");
                Ok(1)
            }
        },
        AgentsCommand::Repoint { name, program, yes } => {
            let exe_dir = std::env::current_exe()
                .ok()
                .and_then(|e| e.parent().map(std::path::Path::to_path_buf))
                .unwrap_or_default();
            match la::repoint(
                &home,
                &la::System,
                &name,
                program.as_deref(),
                &exe_dir,
                !yes,
            ) {
                Ok(r) if r.dry_run => {
                    println!(
                        "would point {} at {} (it ran {}); add --yes to do it, the old plist is kept as {}",
                        r.label,
                        r.new_program,
                        r.old_program.as_deref().unwrap_or("nothing recorded"),
                        r.backup.display()
                    );
                    Ok(0)
                }
                Ok(r) => {
                    println!(
                        "pointed {} at {} and loaded it again; the old plist is {}",
                        r.label,
                        r.new_program,
                        r.backup.display()
                    );
                    Ok(0)
                }
                Err(e) => {
                    eprintln!("{e}");
                    Ok(1)
                }
            }
        }
        AgentsCommand::Repair { dry_run } => {
            let r = la::repair(&home, &la::System, dry_run);
            if r.is_empty() {
                println!("nothing to repair: every installed agent is loaded");
            }
            for x in &r {
                println!(
                    "{} {}: {}",
                    if x.ok { "ok  " } else { "FAIL" },
                    x.label,
                    x.detail
                );
            }
            Ok(i32::from(r.iter().any(|x| !x.ok)))
        }
    }
}
