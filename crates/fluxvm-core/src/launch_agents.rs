// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl agents`, `GET /v1/agents` and the Studio Home "Background services" card: every FluxVM LaunchAgent on this
//! Mac (the daemon, the Kubernetes and Docker agents, per-worker keepers, the fleet node agent, the vmnet and USB helpers)
//! in one list, with a plain-English health and what to do.
//!
//! Read-only except [`repair`] (loads an installed agent that launchd does not have loaded), [`restart`]
//! (`launchctl kickstart -k`), [`stop`] (`launchctl bootout`, the plist stays) and [`repoint`], the only call that writes a
//! plist: it points a stale agent at a program that exists, keeps a `.bak` of the old file, and only on request. Nothing
//! here deletes a plist or uses sudo. On other systems the list is empty.
//! The decisions ([`classify`], [`plan_repairs`], [`resolve`], [`parse_plist`]) are pure and tested; the launchctl calls
//! go through [`Launchctl`], which tests fake.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Version of the JSON document. Adding fields does not bump it.
pub const SCHEMA: u32 = 1;
const PREFIX: &str = "dev.zyvor.fluxvm";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    /// Loaded, and either running or idle between runs with a clean last exit.
    Ok,
    /// Installed but launchd does not have it loaded, so it will never start.
    NotLoaded,
    /// Loaded, not running, and its last exit was an error: it is failing to start or dying.
    Crashing,
    /// The program the plist runs no longer exists (a moved or removed install).
    StaleProgram,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentInfo {
    pub label: String,
    /// What it is, in words.
    pub name: String,
    pub loaded: bool,
    pub state: Option<String>,
    pub pid: Option<u32>,
    pub last_exit_code: Option<i32>,
    /// How many times launchd has started it. A big number with no `pid` is a crash loop.
    #[serde(default)]
    pub runs: Option<u32>,
    pub program: Option<String>,
    pub program_exists: bool,
    pub plist: PathBuf,
    pub log: Option<PathBuf>,
    pub health: Health,
    /// What to do, when the health is not `ok`.
    pub what_to_do: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Report {
    pub schema: u32,
    pub agents: Vec<AgentInfo>,
    pub headline: String,
}

/// The two launchctl calls this module makes; tests fake it.
pub trait Launchctl {
    /// `launchctl print gui/<uid>/<label>`: the text when loaded, `None` when it is not.
    fn print(&self, label: &str) -> Option<String>;
    /// `launchctl bootstrap gui/<uid> <plist>`.
    fn bootstrap(&self, plist: &Path) -> Result<(), String>;
    /// `launchctl kickstart -k gui/<uid>/<label>`.
    fn kickstart(&self, label: &str) -> Result<(), String>;
    /// `launchctl bootout gui/<uid>/<label>`: unload it; its plist stays.
    fn bootout(&self, _label: &str) -> Result<(), String> {
        Err("this launchctl cannot unload agents".into())
    }
}

/// The real launchctl of the logged-in user.
pub struct System;

impl System {
    fn domain() -> String {
        // SAFETY: getuid has no preconditions.
        format!("gui/{}", unsafe { libc::getuid() })
    }
    fn run(args: &[&str]) -> Result<std::process::Output, String> {
        std::process::Command::new("launchctl")
            .args(args)
            .output()
            .map_err(|e| format!("running launchctl: {e}"))
    }
}

impl Launchctl for System {
    fn print(&self, label: &str) -> Option<String> {
        let o = Self::run(&["print", &format!("{}/{label}", Self::domain())]).ok()?;
        o.status
            .success()
            .then(|| String::from_utf8_lossy(&o.stdout).into_owned())
    }
    fn bootstrap(&self, plist: &Path) -> Result<(), String> {
        let o = Self::run(&["bootstrap", &Self::domain(), &plist.display().to_string()])?;
        if o.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&o.stderr).trim().to_owned())
        }
    }
    fn kickstart(&self, label: &str) -> Result<(), String> {
        let o = Self::run(&["kickstart", "-k", &format!("{}/{label}", Self::domain())])?;
        if o.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&o.stderr).trim().to_owned())
        }
    }
    fn bootout(&self, label: &str) -> Result<(), String> {
        let o = Self::run(&["bootout", &format!("{}/{label}", Self::domain())])?;
        if o.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&o.stderr).trim().to_owned())
        }
    }
}

/// What the agent is, from its label.
pub fn describe(label: &str) -> String {
    match label {
        "dev.zyvor.fluxvm" => "FluxVM daemon".into(),
        "dev.zyvor.fluxvm.kube" => "Kubernetes cluster supervisor".into(),
        "dev.zyvor.fluxvm.docker-engine" => "Docker engine".into(),
        "dev.zyvor.fluxvm-agent" => "Fleet node agent".into(),
        "dev.zyvor.fluxvm.vmnetd" => "VM networking helper (vmnet)".into(),
        "dev.zyvor.fluxvm.usbd" => "USB access helper".into(),
        l => match l.strip_prefix("dev.zyvor.fluxvm.kube.") {
            Some(node) => format!("Keeps Kubernetes worker {node} running"),
            None => match l.strip_prefix("dev.zyvor.fluxvm-") {
                Some(role) => format!("FluxVM {role} service"),
                None => l.to_owned(),
            },
        },
    }
}

/// The command that installs it again, for a stale program path.
pub fn install_command(label: &str) -> String {
    match label {
        "dev.zyvor.fluxvm" => "fluxctl service install".into(),
        "dev.zyvor.fluxvm.kube" => "fluxctl kube agent install".into(),
        "dev.zyvor.fluxvm.docker-engine" => "fluxctl docker agent install".into(),
        "dev.zyvor.fluxvm-agent" => "fluxctl node-agent install".into(),
        "dev.zyvor.fluxvm.vmnetd" => "fluxctl helper-agent vmnet install".into(),
        "dev.zyvor.fluxvm.usbd" => "fluxctl helper-agent usb install".into(),
        l => match l
            .strip_prefix("dev.zyvor.fluxvm.kube.")
            .and_then(|n| n.rsplit_once("-w"))
        {
            Some((name, w)) => {
                format!("fluxctl kube agent node install --name {name} --worker {w}")
            }
            None => "its `install` command".into(),
        },
    }
}

fn first_string_after(text: &str, key: &str) -> Option<String> {
    let rest = &text[text.find(&format!("<key>{key}</key>"))? + key.len() + 11..];
    let rest = rest.trim_start();
    let rest = rest.strip_prefix("<array>").unwrap_or(rest).trim_start();
    let rest = rest.strip_prefix("<string>")?;
    Some(unescape(&rest[..rest.find("</string>")?]))
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// `(program, log)` from a plist's text: the first `ProgramArguments` entry and `StandardErrorPath` (else `StandardOutPath`).
pub fn parse_plist(text: &str) -> (Option<String>, Option<String>) {
    (
        first_string_after(text, "ProgramArguments"),
        first_string_after(text, "StandardErrorPath")
            .or_else(|| first_string_after(text, "StandardOutPath")),
    )
}

/// `state`, `pid` and `last exit code` from `launchctl print`.
pub fn parse_print(text: &str) -> (Option<String>, Option<u32>, Option<i32>) {
    let field = |key: &str| {
        text.lines().find_map(|l| {
            l.trim()
                .strip_prefix(key)?
                .trim()
                .strip_prefix('=')
                .map(|v| v.trim().to_owned())
        })
    };
    // `0`, `78: EX_CONFIG` or `(never exited)`: the number, when there is one.
    let code = field("last exit code").and_then(|v| {
        let digits: String = v
            .chars()
            .enumerate()
            .take_while(|(i, c)| c.is_ascii_digit() || (*i == 0 && *c == '-'))
            .map(|(_, c)| c)
            .collect();
        digits.parse().ok()
    });
    (
        field("state"),
        field("pid").and_then(|p| p.parse().ok()),
        code,
    )
}

/// `runs = N` from `launchctl print`: how many times launchd has started the job.
pub fn parse_runs(text: &str) -> Option<u32> {
    text.lines().find_map(|l| {
        l.trim()
            .strip_prefix("runs")?
            .trim()
            .strip_prefix('=')?
            .trim()
            .parse()
            .ok()
    })
}

/// Health and what to do, from what launchd and the file system say.
pub fn classify(
    label: &str,
    loaded: bool,
    pid: Option<u32>,
    last_exit: Option<i32>,
    program_exists: bool,
    log: Option<&Path>,
) -> (Health, Option<String>) {
    if !program_exists {
        return (
            Health::StaleProgram,
            Some(format!(
                "The program it runs is gone (the install moved or was removed). Run `{}` to point it at the current one.",
                install_command(label)
            )),
        );
    }
    if !loaded {
        return (
            Health::NotLoaded,
            Some(
                "It is installed but not loaded, so it never starts. Run `fluxctl agents repair`."
                    .into(),
            ),
        );
    }
    if pid.is_none() && last_exit.is_some_and(|c| c != 0) {
        let log = log
            .map(|l| format!(" Its log is {}.", l.display()))
            .unwrap_or_default();
        return (
            Health::Crashing,
            Some(format!(
                "It is loaded but not running, and its last run failed (exit {}).{log} `fluxctl agents restart` tries it again; if it fails again, read the log.",
                last_exit.unwrap_or(0)
            )),
        );
    }
    (Health::Ok, None)
}

/// Every installed FluxVM LaunchAgent under `home`, worst first. Empty when there is none (or off macOS).
pub fn list(home: &Path, lc: &dyn Launchctl) -> Report {
    let dir = home.join("Library/LaunchAgents");
    let mut agents: Vec<AgentInfo> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let label = name.strip_suffix(".plist")?.to_owned();
            label
                .starts_with(PREFIX)
                .then(|| inspect(&label, &e.path(), lc))
        })
        .collect();
    agents.sort_by(|a, b| {
        (a.health == Health::Ok, &a.label).cmp(&(b.health == Health::Ok, &b.label))
    });
    let bad = agents.iter().filter(|a| a.health != Health::Ok).count();
    let headline = match (agents.len(), bad) {
        (0, _) => "No FluxVM background services are installed on this Mac.".to_owned(),
        (n, 0) => format!("All {n} background services are loaded and healthy."),
        (n, b) => format!("{b} of {n} background services need attention."),
    };
    Report {
        schema: SCHEMA,
        agents,
        headline,
    }
}

fn inspect(label: &str, plist: &Path, lc: &dyn Launchctl) -> AgentInfo {
    let text = std::fs::read_to_string(plist).unwrap_or_default();
    let (program, log) = parse_plist(&text);
    let printed = lc.print(label);
    let (state, pid, last_exit_code) = printed
        .as_deref()
        .map(parse_print)
        .unwrap_or((None, None, None));
    let runs = printed.as_deref().and_then(parse_runs);
    let program_exists = program.as_deref().is_none_or(|p| Path::new(p).exists());
    let log = log.map(PathBuf::from);
    let (health, what_to_do) = classify(
        label,
        printed.is_some(),
        pid,
        last_exit_code,
        program_exists,
        log.as_deref(),
    );
    AgentInfo {
        label: label.to_owned(),
        name: describe(label),
        loaded: printed.is_some(),
        state,
        pid,
        last_exit_code,
        runs,
        program,
        program_exists,
        plist: plist.to_owned(),
        log,
        health,
        what_to_do,
    }
}

/// The agents `repair` would load: installed, program present, not loaded. Nothing else is touched.
pub fn plan_repairs(agents: &[AgentInfo]) -> Vec<&AgentInfo> {
    agents
        .iter()
        .filter(|a| a.health == Health::NotLoaded)
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepairResult {
    pub label: String,
    pub ok: bool,
    /// Why it failed, or `"would load"` for a dry run.
    pub detail: String,
}

/// Loads every installed-but-not-loaded agent (`dry_run` only says which).
pub fn repair(home: &Path, lc: &dyn Launchctl, dry_run: bool) -> Vec<RepairResult> {
    let report = list(home, lc);
    plan_repairs(&report.agents)
        .into_iter()
        .map(|a| {
            if dry_run {
                return RepairResult {
                    label: a.label.clone(),
                    ok: true,
                    detail: "would load".into(),
                };
            }
            match lc.bootstrap(&a.plist) {
                Ok(()) => RepairResult {
                    label: a.label.clone(),
                    ok: true,
                    detail: "loaded".into(),
                },
                Err(e) => RepairResult {
                    label: a.label.clone(),
                    ok: false,
                    detail: e,
                },
            }
        })
        .collect()
}

/// Which installed agent `query` means: the full label, or what follows `dev.zyvor.fluxvm.` (`kube`, `docker-engine`,
/// `vmnetd`), or `daemon`, `docker`, `node-agent`, `vmnet`, `usb`. Errors list the candidates.
pub fn resolve(query: &str, labels: &[String]) -> Result<String, String> {
    let alias = match query {
        "daemon" => "dev.zyvor.fluxvm",
        "docker" => "dev.zyvor.fluxvm.docker-engine",
        "node-agent" => "dev.zyvor.fluxvm-agent",
        "vmnet" => "dev.zyvor.fluxvm.vmnetd",
        "usb" => "dev.zyvor.fluxvm.usbd",
        q => q,
    };
    let dotted = format!("{PREFIX}.{alias}");
    let dashed = format!("{PREFIX}-{alias}");
    let hits: Vec<&String> = labels
        .iter()
        .filter(|l| l.as_str() == alias || **l == dotted || **l == dashed)
        .collect();
    match hits.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(format!(
            "no installed FluxVM service matches {query:?}; installed: {}",
            if labels.is_empty() {
                "none".into()
            } else {
                labels.join(", ")
            }
        )),
        _ => Err(format!("{query:?} matches more than one service")),
    }
}

/// Restarts one agent by label or short name.
pub fn restart(home: &Path, lc: &dyn Launchctl, query: &str) -> Result<String, String> {
    let report = list(home, lc);
    let labels: Vec<String> = report.agents.iter().map(|a| a.label.clone()).collect();
    let label = resolve(query, &labels)?;
    let a = report
        .agents
        .iter()
        .find(|a| a.label == label)
        .ok_or("not installed")?;
    if !a.loaded {
        lc.bootstrap(&a.plist)?;
    } else {
        lc.kickstart(&label)?;
    }
    Ok(label)
}

fn find_installed(
    home: &Path,
    lc: &dyn Launchctl,
    query: &str,
) -> Result<(String, AgentInfo), String> {
    let report = list(home, lc);
    let labels: Vec<String> = report.agents.iter().map(|a| a.label.clone()).collect();
    let label = resolve(query, &labels)?;
    let a = report
        .agents
        .into_iter()
        .find(|a| a.label == label)
        .ok_or("not installed")?;
    Ok((label, a))
}

/// One agent in full, by label or short name.
pub fn show(home: &Path, lc: &dyn Launchctl, query: &str) -> Result<AgentInfo, String> {
    find_installed(home, lc, query).map(|(_, a)| a)
}

/// Unloads one agent (`launchctl bootout`). Its plist stays, so `restart` or `repair` loads it again, and it comes back at the
/// next login unless the plist is removed with the agent's own `uninstall`.
pub fn stop(home: &Path, lc: &dyn Launchctl, query: &str) -> Result<String, String> {
    let (label, a) = find_installed(home, lc, query)?;
    if !a.loaded {
        return Err(format!(
            "{label} is not loaded, so there is nothing to stop"
        ));
    }
    lc.bootout(&label)?;
    Ok(label)
}

/// `text` with the program (the first `ProgramArguments` string) replaced by `new_program`, XML-escaped. The arguments after it,
/// and everything else in the file, stay as they were. `None` when the plist has no `ProgramArguments` string.
pub fn replace_program(text: &str, new_program: &str) -> Option<String> {
    let key = text.find("<key>ProgramArguments</key>")?;
    let after_key = key + "<key>ProgramArguments</key>".len();
    // The value must be an array; an empty or missing one would otherwise hit a later key's string.
    if !text[after_key..].trim_start().starts_with("<array>") {
        return None;
    }
    let array_end = after_key + text[after_key..].find("</array>")?;
    // The string has to be inside this array.
    text[after_key..array_end].find("<string>")?;
    let open = after_key + text[after_key..].find("<string>")? + "<string>".len();
    let close = open + text[open..].find("</string>")?;
    let escaped = new_program
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    Some(format!("{}{}{}", &text[..open], escaped, &text[close..]))
}

/// The program a stale agent should run now: the same binary name next to `exe_dir`, for the two FluxVM binaries an agent runs.
/// Anything else (a script, a tool from another install) is never guessed: pass `--program`.
pub fn suggest_program(old_program: &str, exe_dir: &Path) -> Option<PathBuf> {
    let name = Path::new(old_program).file_name()?.to_str()?;
    if !matches!(name, "fluxctl" | "fluxvm-agent") {
        return None;
    }
    let p = exe_dir.join(name);
    p.is_file().then_some(p)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepointResult {
    pub label: String,
    pub old_program: Option<String>,
    pub new_program: String,
    pub plist: PathBuf,
    /// The copy of the old plist, `<plist>.bak`.
    pub backup: PathBuf,
    /// Nothing was written (a dry run).
    pub dry_run: bool,
    /// The agent was loaded again with the new program.
    pub reloaded: bool,
}

/// Points a stale agent (its program is gone) at a program that exists, keeps `<plist>.bak`, and loads it again. The one call
/// in this module that writes a plist. The program is `program`, or the same binary next to `exe_dir`; it must exist.
pub fn repoint(
    home: &Path,
    lc: &dyn Launchctl,
    query: &str,
    program: Option<&Path>,
    exe_dir: &Path,
    dry_run: bool,
) -> Result<RepointResult, String> {
    let (label, a) = find_installed(home, lc, query)?;
    if a.health != Health::StaleProgram {
        return Err(format!(
            "{label} runs a program that exists ({}); there is nothing to repoint",
            a.program.as_deref().unwrap_or("none")
        ));
    }
    let new = match program {
        Some(p) => p.to_owned(),
        None => a
            .program
            .as_deref()
            .and_then(|old| suggest_program(old, exe_dir))
            .ok_or_else(|| {
                format!(
                    "cannot tell which program {label} should run now: pass --program PATH (it was {})",
                    a.program.as_deref().unwrap_or("not recorded")
                )
            })?,
    };
    if !new.is_file() {
        return Err(format!("{} is not a file", new.display()));
    }
    let text = std::fs::read_to_string(&a.plist).map_err(|e| format!("reading the plist: {e}"))?;
    let new_text = replace_program(&text, &new.display().to_string())
        .ok_or("the plist has no ProgramArguments to change")?;
    let mut backup = a.plist.clone().into_os_string();
    backup.push(".bak");
    let backup = PathBuf::from(backup);
    let mut res = RepointResult {
        label: label.clone(),
        old_program: a.program.clone(),
        new_program: new.display().to_string(),
        plist: a.plist.clone(),
        backup: backup.clone(),
        dry_run,
        reloaded: false,
    };
    if dry_run {
        return Ok(res);
    }
    // The plist can hold tokens in EnvironmentVariables, so the backup and the new file keep the original's mode (never wider
    // than 0600 for the backup), the backup is never written through a symlink, and the new plist replaces the old one in
    // one rename so a crash cannot leave it truncated.
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mode = std::fs::metadata(&a.plist)
        .map(|m| m.permissions().mode() & 0o777)
        .unwrap_or(0o600);
    let _ = std::fs::remove_file(&backup); // a stale or planted `.bak` (even a symlink) is replaced, not followed
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode & 0o600)
            .open(&backup)
            .map_err(|e| format!("writing {}: {e}", backup.display()))?;
        f.write_all(text.as_bytes())
            .map_err(|e| format!("writing {}: {e}", backup.display()))?;
    }
    let mut tmp = a.plist.clone().into_os_string();
    tmp.push(".new");
    let tmp = PathBuf::from(tmp);
    let _ = std::fs::remove_file(&tmp);
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)
            .map_err(|e| format!("writing the plist: {e}"))?;
        f.write_all(new_text.as_bytes())
            .map_err(|e| format!("writing the plist: {e}"))?;
    }
    std::fs::rename(&tmp, &a.plist).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("replacing the plist: {e}")
    })?;
    if a.loaded {
        lc.bootout(&label)?;
    }
    lc.bootstrap(&a.plist).map_err(|e| {
        format!("{e} (the agent is now unloaded: fix the cause and run `fluxctl agents repair`; the old plist is at {})", backup.display())
    })?;
    res.reloaded = true;
    Ok(res)
}

/// What was appended to `path` since byte `offset`, and the new offset: for following a log. A file that got shorter (rotated
/// or truncated) is read again from the start. At most 1 MiB per call.
pub fn read_from(path: &Path, offset: u64) -> std::io::Result<(String, u64)> {
    use std::io::{Read, Seek, SeekFrom};
    const MAX: u64 = 1024 * 1024;
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let start = if len < offset { 0 } else { offset };
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.take(MAX).read_to_end(&mut buf)?;
    Ok((
        String::from_utf8_lossy(&buf).into_owned(),
        start + buf.len() as u64,
    ))
}

/// The last `lines` lines of a text file, reading at most the last 256 KiB so a huge log costs the same as a small one.
pub fn tail(path: &Path, lines: usize) -> std::io::Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    const WINDOW: u64 = 256 * 1024;
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    let start = len.saturating_sub(WINDOW);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    f.take(WINDOW).read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    // A window that starts mid-file starts mid-line: drop that partial first line.
    let text = if start > 0 {
        text.split_once('\n').map_or("", |(_, rest)| rest)
    } else {
        &text
    };
    let all: Vec<&str> = text.lines().collect();
    Ok(all[all.len().saturating_sub(lines)..].join("\n"))
}

/// The tail of one agent's log, by label or short name.
pub fn log_tail(
    home: &Path,
    lc: &dyn Launchctl,
    query: &str,
    lines: usize,
) -> Result<String, String> {
    let report = list(home, lc);
    let labels: Vec<String> = report.agents.iter().map(|a| a.label.clone()).collect();
    let label = resolve(query, &labels)?;
    let a = report
        .agents
        .iter()
        .find(|a| a.label == label)
        .ok_or("not installed")?;
    let path = a
        .log
        .as_ref()
        .ok_or_else(|| format!("{label} has no log file in its plist"))?;
    match tail(path, lines.clamp(1, 1000)) {
        Ok(t) if t.is_empty() => Ok(format!("(the log {} is empty)", path.display())),
        Ok(t) => Ok(t),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Fake {
        printed: HashMap<String, String>,
        calls: RefCell<Vec<String>>,
    }
    impl Launchctl for Fake {
        fn print(&self, label: &str) -> Option<String> {
            self.printed.get(label).cloned()
        }
        fn bootstrap(&self, plist: &Path) -> Result<(), String> {
            self.calls
                .borrow_mut()
                .push(format!("bootstrap {}", plist.display()));
            Ok(())
        }
        fn kickstart(&self, label: &str) -> Result<(), String> {
            self.calls.borrow_mut().push(format!("kickstart {label}"));
            Ok(())
        }
        fn bootout(&self, label: &str) -> Result<(), String> {
            self.calls.borrow_mut().push(format!("bootout {label}"));
            Ok(())
        }
    }

    fn home_with(plists: &[(&str, &str)]) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let la = d.path().join("Library/LaunchAgents");
        std::fs::create_dir_all(&la).unwrap();
        for (label, prog) in plists {
            std::fs::write(
                la.join(format!("{label}.plist")),
                format!(
                    "<dict><key>Label</key><string>{label}</string><key>ProgramArguments</key>\n  <array>\n    <string>{prog}</string>\n  </array><key>StandardErrorPath</key><string>/tmp/{label}.log</string></dict>"
                ),
            )
            .unwrap();
        }
        d
    }

    const RUNNING: &str = "x = {\n\tstate = running\n\tpid = 42\n\tlast exit code = 0\n}";
    const DEAD: &str = "x = {\n\tstate = not running\n\tlast exit code = 78: EX_CONFIG\n}";

    #[test]
    fn plist_program_and_log_are_read_across_whitespace_and_escapes() {
        let t = "<key>ProgramArguments</key>\n <array>\n  <string>/a &amp; b/fluxctl</string>\n</array><key>StandardOutPath</key><string>/l.log</string>";
        assert_eq!(
            parse_plist(t),
            (Some("/a & b/fluxctl".into()), Some("/l.log".into()))
        );
        assert_eq!(parse_plist("<dict/>"), (None, None));
    }

    #[test]
    fn launchctl_print_is_parsed_including_a_named_exit_code() {
        assert_eq!(
            parse_print(RUNNING),
            (Some("running".into()), Some(42), Some(0))
        );
        assert_eq!(
            parse_print(DEAD),
            (Some("not running".into()), None, Some(78))
        );
    }

    #[test]
    fn health_is_decided_in_priority_order() {
        let l = Some(Path::new("/l.log"));
        assert_eq!(classify("a", true, Some(1), Some(0), true, l).0, Health::Ok);
        assert_eq!(
            classify("a", false, None, None, true, l).0,
            Health::NotLoaded
        );
        assert_eq!(
            classify("a", true, None, Some(78), true, l).0,
            Health::Crashing
        );
        // Idle between runs with a clean exit is fine; a nonzero exit while running is the next restart's business.
        assert_eq!(classify("a", true, None, Some(0), true, l).0, Health::Ok);
        assert_eq!(classify("a", true, Some(9), Some(1), true, l).0, Health::Ok);
        // A missing program outranks everything, and the hint names the install command.
        let (h, w) = classify("dev.zyvor.fluxvm.kube", false, None, None, false, l);
        assert_eq!(h, Health::StaleProgram);
        assert!(w.unwrap().contains("fluxctl kube agent install"));
    }

    #[test]
    fn a_list_names_each_agent_and_puts_the_unhealthy_first() {
        let exe = std::env::current_exe().unwrap().display().to_string();
        let h = home_with(&[
            ("dev.zyvor.fluxvm", &exe),
            ("dev.zyvor.fluxvm.kube", &exe),
            ("dev.zyvor.fluxvm.vmnetd", "/no/such/program"),
            ("com.other.thing", &exe),
        ]);
        let mut fake = Fake::default();
        fake.printed
            .insert("dev.zyvor.fluxvm".into(), RUNNING.into());
        let r = list(h.path(), &fake);
        assert_eq!(r.agents.len(), 3, "only dev.zyvor.fluxvm* is listed");
        assert_ne!(
            r.agents[0].health,
            Health::Ok,
            "unhealthy agents come first"
        );
        assert_eq!(r.headline, "2 of 3 background services need attention.");
        let daemon = r
            .agents
            .iter()
            .find(|a| a.label == "dev.zyvor.fluxvm")
            .unwrap();
        assert_eq!(
            (daemon.health, daemon.pid, daemon.name.as_str()),
            (Health::Ok, Some(42), "FluxVM daemon")
        );
    }

    #[test]
    fn repair_loads_only_installed_but_not_loaded_agents_and_dry_run_loads_nothing() {
        let exe = std::env::current_exe().unwrap().display().to_string();
        let h = home_with(&[
            ("dev.zyvor.fluxvm", &exe),
            ("dev.zyvor.fluxvm.kube", &exe),
            ("dev.zyvor.fluxvm.usbd", "/gone"),
        ]);
        let mut fake = Fake::default();
        fake.printed
            .insert("dev.zyvor.fluxvm".into(), RUNNING.into());
        let dry = repair(h.path(), &fake, true);
        assert_eq!(dry.len(), 1);
        assert_eq!(
            (dry[0].label.as_str(), dry[0].detail.as_str()),
            ("dev.zyvor.fluxvm.kube", "would load")
        );
        assert!(fake.calls.borrow().is_empty());
        let done = repair(h.path(), &fake, false);
        assert!(done[0].ok);
        assert_eq!(fake.calls.borrow().len(), 1);
        assert!(
            fake.calls.borrow()[0].starts_with("bootstrap ")
                && fake.calls.borrow()[0].ends_with("dev.zyvor.fluxvm.kube.plist")
        );
    }

    #[test]
    fn short_names_resolve_and_unknown_ones_list_what_is_installed() {
        let labels = vec![
            "dev.zyvor.fluxvm".to_owned(),
            "dev.zyvor.fluxvm.kube".to_owned(),
            "dev.zyvor.fluxvm.docker-engine".to_owned(),
        ];
        assert_eq!(resolve("daemon", &labels).unwrap(), "dev.zyvor.fluxvm");
        assert_eq!(resolve("kube", &labels).unwrap(), "dev.zyvor.fluxvm.kube");
        assert_eq!(
            resolve("docker", &labels).unwrap(),
            "dev.zyvor.fluxvm.docker-engine"
        );
        assert_eq!(
            resolve("dev.zyvor.fluxvm.kube", &labels).unwrap(),
            "dev.zyvor.fluxvm.kube"
        );
        let more = vec!["dev.zyvor.fluxvm-central".to_owned()];
        assert_eq!(
            resolve("central", &more).unwrap(),
            "dev.zyvor.fluxvm-central"
        );
        assert_eq!(
            describe("dev.zyvor.fluxvm-central"),
            "FluxVM central service"
        );
        let e = resolve("usb", &labels).unwrap_err();
        assert!(e.contains("installed: dev.zyvor.fluxvm,"), "{e}");
    }

    #[test]
    fn restart_kickstarts_a_loaded_agent_and_bootstraps_an_unloaded_one() {
        let exe = std::env::current_exe().unwrap().display().to_string();
        let h = home_with(&[("dev.zyvor.fluxvm", &exe), ("dev.zyvor.fluxvm.kube", &exe)]);
        let mut fake = Fake::default();
        fake.printed
            .insert("dev.zyvor.fluxvm".into(), RUNNING.into());
        assert_eq!(
            restart(h.path(), &fake, "daemon").unwrap(),
            "dev.zyvor.fluxvm"
        );
        assert_eq!(fake.calls.borrow()[0], "kickstart dev.zyvor.fluxvm");
        restart(h.path(), &fake, "kube").unwrap();
        assert!(fake.calls.borrow()[1].starts_with("bootstrap "));
        assert!(restart(h.path(), &fake, "nope").is_err());
    }

    #[test]
    fn worker_keepers_are_described_and_have_an_install_command() {
        assert_eq!(
            describe("dev.zyvor.fluxvm.kube.dev-w2"),
            "Keeps Kubernetes worker dev-w2 running"
        );
        assert_eq!(
            install_command("dev.zyvor.fluxvm.kube.dev-w2"),
            "fluxctl kube agent node install --name dev --worker 2"
        );
    }

    #[test]
    fn a_log_tail_returns_the_last_lines_and_never_reads_the_whole_file() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("a.log");
        std::fs::write(&f, "one\ntwo\nthree\nfour\n").unwrap();
        assert_eq!(tail(&f, 2).unwrap(), "three\nfour");
        assert_eq!(tail(&f, 99).unwrap(), "one\ntwo\nthree\nfour");
        // Bigger than the window: only the end is read, and the cut first line is dropped.
        let big: String = (0..100_000).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&f, &big).unwrap();
        let t = tail(&f, 3).unwrap();
        assert_eq!(t, "line 99997\nline 99998\nline 99999");
        assert!(tail(&d.path().join("missing"), 1).is_err());
    }

    #[test]
    fn an_agents_log_is_found_through_its_plist() {
        let exe = std::env::current_exe().unwrap().display().to_string();
        let h = home_with(&[("dev.zyvor.fluxvm.kube", &exe)]);
        let fake = Fake::default();
        // home_with points StandardErrorPath at /tmp/<label>.log, which does not exist here.
        let e = log_tail(h.path(), &fake, "kube", 5).unwrap_err();
        assert!(
            e.contains("cannot read /tmp/dev.zyvor.fluxvm.kube.log"),
            "{e}"
        );
        assert!(log_tail(h.path(), &fake, "nope", 5).is_err());
    }

    #[test]
    fn runs_are_read_from_launchctl_print() {
        assert_eq!(
            parse_runs("x = {\n\tstate = waiting\n\truns = 41\n}"),
            Some(41)
        );
        assert_eq!(parse_runs("x = {\n\tstate = running\n}"), None);
        // `runs` must be the whole key: "run interval" and friends are not it.
        assert_eq!(parse_runs("\trun interval = 5 seconds\n"), None);
    }

    #[test]
    fn stop_unloads_a_loaded_agent_and_leaves_its_plist() {
        let d = home_with(&[("dev.zyvor.fluxvm-node", "/bin/sh")]);
        let mut fake = Fake::default();
        fake.printed
            .insert("dev.zyvor.fluxvm-node".into(), RUNNING.into());
        assert_eq!(
            stop(d.path(), &fake, "node").unwrap(),
            "dev.zyvor.fluxvm-node"
        );
        assert_eq!(*fake.calls.borrow(), vec!["bootout dev.zyvor.fluxvm-node"]);
        assert!(
            d.path()
                .join("Library/LaunchAgents/dev.zyvor.fluxvm-node.plist")
                .is_file()
        );
        // Not loaded: nothing to stop, and nothing was called.
        let fake = Fake::default();
        let e = stop(d.path(), &fake, "node").unwrap_err();
        assert!(e.contains("not loaded"), "{e}");
        assert!(fake.calls.borrow().is_empty());
    }

    #[test]
    fn replace_program_changes_only_the_first_program_string() {
        let t = "<key>Label</key><string>l</string><key>ProgramArguments</key>\n<array>\n<string>/old/fluxvm-agent</string>\n<string>node</string>\n<string>--name</string>\n</array>";
        let n = replace_program(t, "/new & better/fluxvm-agent").unwrap();
        assert!(
            n.contains("<string>/new &amp; better/fluxvm-agent</string>"),
            "{n}"
        );
        assert!(n.contains("<string>node</string>") && n.contains("<string>--name</string>"));
        assert!(n.contains("<string>l</string>"), "the label is untouched");
        assert!(!n.contains("/old/"));
        assert_eq!(
            parse_plist(&n).0.as_deref(),
            Some("/new & better/fluxvm-agent")
        );
        assert!(replace_program("<key>Label</key>", "/x").is_none());
    }

    #[test]
    fn only_the_two_fluxvm_binaries_are_guessed_for_a_stale_agent() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("fluxvm-agent"), "x").unwrap();
        assert_eq!(
            suggest_program("/gone/target/release/fluxvm-agent", d.path()),
            Some(d.path().join("fluxvm-agent"))
        );
        // The binary is not next to us, or it is a script: never guessed.
        assert_eq!(suggest_program("/gone/fluxctl", d.path()), None);
        assert_eq!(suggest_program("/gone/start-gha.sh", d.path()), None);
    }

    #[test]
    fn repoint_fixes_a_stale_agent_keeps_a_backup_and_reloads_it() {
        let d = home_with(&[("dev.zyvor.fluxvm-node", "/gone/fluxvm-agent")]);
        let bin = tempfile::tempdir().unwrap();
        std::fs::write(bin.path().join("fluxvm-agent"), "x").unwrap();
        let plist = d
            .path()
            .join("Library/LaunchAgents/dev.zyvor.fluxvm-node.plist");
        let before = std::fs::read_to_string(&plist).unwrap();
        // A dry run says what it would do and writes nothing.
        let fake = Fake::default();
        let r = repoint(d.path(), &fake, "node", None, bin.path(), true).unwrap();
        assert!(r.dry_run && !r.reloaded);
        assert_eq!(std::fs::read_to_string(&plist).unwrap(), before);
        assert!(fake.calls.borrow().is_empty());
        // For real, on a loaded agent: backup, new program, unload then load.
        let mut fake = Fake::default();
        fake.printed
            .insert("dev.zyvor.fluxvm-node".into(), DEAD.into());
        let r = repoint(d.path(), &fake, "node", None, bin.path(), false).unwrap();
        assert!(r.reloaded);
        assert_eq!(std::fs::read_to_string(&r.backup).unwrap(), before);
        let (prog, _) = parse_plist(&std::fs::read_to_string(&plist).unwrap());
        assert_eq!(
            prog.unwrap(),
            bin.path().join("fluxvm-agent").display().to_string()
        );
        let calls = fake.calls.borrow().clone();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0], "bootout dev.zyvor.fluxvm-node");
        assert!(calls[1].starts_with("bootstrap "));
    }

    #[test]
    fn repoint_refuses_a_healthy_agent_a_script_and_a_missing_program() {
        let bin = tempfile::tempdir().unwrap();
        std::fs::write(bin.path().join("fluxvm-agent"), "x").unwrap();
        // The program exists: nothing to repoint.
        let d = home_with(&[("dev.zyvor.fluxvm-node", "/bin/sh")]);
        let e = repoint(d.path(), &Fake::default(), "node", None, bin.path(), false).unwrap_err();
        assert!(e.contains("nothing to repoint"), "{e}");
        // A stale script is not guessed.
        let d = home_with(&[("dev.zyvor.fluxvm-gha", "/gone/start-gha.sh")]);
        let e = repoint(d.path(), &Fake::default(), "gha", None, bin.path(), false).unwrap_err();
        assert!(e.contains("--program"), "{e}");
        // An explicit program must exist.
        let e = repoint(
            d.path(),
            &Fake::default(),
            "gha",
            Some(Path::new("/nope/x")),
            bin.path(),
            false,
        )
        .unwrap_err();
        assert!(e.contains("not a file"), "{e}");
    }

    #[test]
    fn following_a_log_returns_only_what_was_appended_and_survives_truncation() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("a.log");
        std::fs::write(&f, "one\ntwo\n").unwrap();
        let (t, off) = read_from(&f, 0).unwrap();
        assert_eq!(t, "one\ntwo\n");
        let mut w = std::fs::OpenOptions::new().append(true).open(&f).unwrap();
        std::io::Write::write_all(&mut w, b"three\n").unwrap();
        let (t, off2) = read_from(&f, off).unwrap();
        assert_eq!(t, "three\n");
        assert_eq!(read_from(&f, off2).unwrap().0, "");
        // Truncated (rotated): read again from the start.
        std::fs::write(&f, "new\n").unwrap();
        assert_eq!(read_from(&f, off2).unwrap().0, "new\n");
    }
}
