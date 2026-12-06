// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-1.0

//! `fluxctl apple`: one umbrella over everything Apple-silicon. `apple status` answers "is everything fine, and what do I do
//! next" in one screen: this Mac's health (`mac doctor`), the macOS instances (n of 2), the templates, the k3s clusters and,
//! when an inventory exists, the Mac fleet; each section ends in concrete next-step suggestions.
//!
//! Gathering runs the existing commands through [`Cmd`] (and reads the k3s journals directly), so the numbers are the ones
//! `mac ps`, `mac images`, `mac doctor` and `mac-fleet status` print. [`render`] and [`next_steps`] are pure and tested on made-up
//! snapshots. Not run against a real daemon, cluster or fleet.

use crate::mac_ux_base::{
    Cmd, DEFAULT_DAEMON, DoctorCheck, Out, Prog, default_inventory, local_images, parse_doctor,
};
use anyhow::Result;
use clap::Subcommand;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// Apple's limit on concurrent macOS guests per Mac.
const SLOTS: usize = 2;

#[derive(clap::Args, Debug)]
pub struct AppleArgs {
    #[command(subcommand)]
    pub command: Option<AppleCommand>,
}

#[derive(Subcommand, Debug)]
pub enum AppleCommand {
    /// This Mac's health, macOS instances (n of 2), templates, k3s clusters and the Mac fleet, with next steps. The default.
    Status(StatusArgs),
    /// Guided first run (same as `fluxctl mac quickstart`).
    #[command(alias = "setup")]
    Quickstart(crate::mac_ux::QuickstartArgs),
    /// The commands you need every day (same as `fluxctl mac cheatsheet`).
    Cheatsheet,
}

#[derive(clap::Args, Debug, Clone, Default)]
pub struct StatusArgs {
    /// Fleet inventory (default: ./fleet.yaml, then ~/.config/fluxvm/fleet.yaml).
    #[arg(short = 'f', long, value_name = "FILE")]
    pub inventory: Option<PathBuf>,
    /// Do not contact the fleet over ssh.
    #[arg(long)]
    pub no_fleet: bool,
    /// Machine-readable output.
    #[arg(long)]
    pub json: bool,
}

pub async fn run(a: AppleArgs) -> Result<()> {
    match a
        .command
        .unwrap_or(AppleCommand::Status(StatusArgs::default()))
    {
        AppleCommand::Quickstart(q) => {
            crate::mac_ux::run(crate::mac_ux::MacUx::Quickstart(q)).await
        }
        AppleCommand::Cheatsheet => {
            crate::mac_ux::run(crate::mac_ux::MacUx::Cheatsheet { json: false }).await
        }
        AppleCommand::Status(s) => {
            let snap = tokio::task::block_in_place(|| {
                gather(&s, &crate::mac_ux_base::SelfCmd::from_argv(), &k3s_root())
            });
            if s.json {
                println!("{}", serde_json::to_string_pretty(&snap.json())?);
            } else {
                print!("{}", render(&snap));
            }
            Ok(())
        }
    }
}

fn k3s_root() -> PathBuf {
    crate::kube_apple::model::default_root().unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq)]
pub struct Instance {
    pub name: String,
    pub image: String,
    pub status: String,
}

impl Instance {
    /// Holds a macOS slot: anything that is not stopped.
    pub fn active(&self) -> bool {
        matches!(
            self.status.as_str(),
            "running" | "paused" | "starting" | "booting"
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Template {
    pub reference: String,
    pub size_bytes: u64,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cluster {
    pub name: String,
    pub phase: String,
    pub nodes_joined: usize,
    pub nodes: usize,
    pub version: String,
    pub api_port: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FleetRow {
    pub host: String,
    pub state: String,
    pub daemon: String,
    pub macos_slots: String,
    pub k3s: String,
    pub node: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Fleet {
    /// No inventory file found.
    None,
    /// `--no-fleet`.
    Skipped,
    Rows {
        file: String,
        rows: Vec<FleetRow>,
    },
    Failed {
        file: String,
        why: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Daemon {
    Up,
    /// Nothing answers on the default address and none is configured.
    Missing,
    /// Configured, but a command against it failed.
    Error(String),
}

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub checks: Option<Vec<DoctorCheck>>,
    pub daemon: Daemon,
    pub instances: Vec<Instance>,
    pub templates: Vec<Template>,
    pub clusters: Vec<Cluster>,
    pub fleet: Fleet,
}

pub fn gather(a: &StatusArgs, cmd: &dyn Cmd, k3s_root: &Path) -> Snapshot {
    let mut extra: Vec<String> = vec![];
    let mut daemon = Daemon::Up;
    if !cmd.has_server() {
        if cmd.reachable(DEFAULT_DAEMON) {
            extra = vec!["--server".into(), format!("http://{DEFAULT_DAEMON}")];
        } else {
            daemon = Daemon::Missing;
        }
    }
    let call = |args: &[&str]| -> Out {
        let mut v = extra.clone();
        v.extend(args.iter().map(|x| (*x).to_owned()));
        cmd.run(Prog::Fluxctl, &v)
    };
    let (checks, parsed) = parse_doctor(&call(&["mac", "doctor", "--json"]).stdout);
    let mut instances = vec![];
    if daemon == Daemon::Up {
        let ps = call(&["mac", "ps", "-a", "--json"]);
        match parse_instances(&ps) {
            Some(i) => instances = i,
            None => daemon = Daemon::Error(ps.why()),
        }
    }
    let templates = parse_templates(&call(&["mac", "images", "--json"]));
    let fleet = if a.no_fleet {
        Fleet::Skipped
    } else {
        match a.inventory.clone().or_else(default_inventory) {
            None => Fleet::None,
            Some(p) => {
                let file = p.display().to_string();
                let out = cmd.run(
                    Prog::Fluxctl,
                    &[
                        "mac-fleet",
                        "status",
                        "-f",
                        &file,
                        "--json",
                        "--connect-timeout",
                        "5",
                    ]
                    .map(str::to_owned),
                );
                match parse_fleet(&out.stdout) {
                    Some(rows) => Fleet::Rows { file, rows },
                    None => Fleet::Failed {
                        file,
                        why: out.why(),
                    },
                }
            }
        }
    };
    Snapshot {
        checks: parsed.then_some(checks),
        daemon,
        instances,
        templates,
        clusters: read_clusters(k3s_root),
        fleet,
    }
}

pub fn parse_instances(o: &Out) -> Option<Vec<Instance>> {
    if !o.ok() {
        return None;
    }
    let v: Value = serde_json::from_str(&o.stdout).ok()?;
    Some(
        v.as_array()?
            .iter()
            .map(|r| Instance {
                name: r["name"].as_str().unwrap_or("?").to_owned(),
                image: r["image"].as_str().unwrap_or("-").to_owned(),
                status: r["status"].as_str().unwrap_or("?").to_owned(),
            })
            .collect(),
    )
}

pub fn parse_templates(o: &Out) -> Vec<Template> {
    if !o.ok() {
        return vec![];
    }
    let refs = local_images(o);
    let v: Value = serde_json::from_str(&o.stdout).unwrap_or(Value::Null);
    refs.into_iter()
        .enumerate()
        .map(|(i, reference)| Template {
            reference,
            size_bytes: v[i]["size_bytes"].as_u64().unwrap_or(0),
            source: v[i]["source"].as_str().unwrap_or("-").to_owned(),
        })
        .collect()
}

/// The `mac-fleet status --json` rows. It prints them even when some Mac is unreachable (and then exits 1).
pub fn parse_fleet(text: &str) -> Option<Vec<FleetRow>> {
    let v: Value = serde_json::from_str(text).ok()?;
    let g = |r: &Value, k: &str| r[k].as_str().unwrap_or("-").to_owned();
    Some(
        v.as_array()?
            .iter()
            .map(|r| FleetRow {
                host: g(r, "host"),
                state: g(r, "state"),
                daemon: g(r, "daemon"),
                macos_slots: g(r, "macos_slots"),
                k3s: g(r, "k3s"),
                node: g(r, "node"),
                error: r["error"].as_str().unwrap_or_default().to_owned(),
            })
            .collect(),
    )
}

/// The `kube apple` journals (`NAME.json` in the k3s home), read tolerantly: a file that does not parse is skipped.
pub fn read_clusters(root: &Path) -> Vec<Cluster> {
    let Ok(rd) = std::fs::read_dir(root) else {
        return vec![];
    };
    let mut out: Vec<Cluster> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| {
            let v: Value = serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok()?;
            let nodes = v["nodes"].as_array()?;
            Some(Cluster {
                name: v["name"].as_str()?.to_owned(),
                phase: v["phase"].as_str().unwrap_or("?").to_owned(),
                nodes_joined: nodes.iter().filter(|n| n["joined"] == true).count(),
                nodes: nodes.len(),
                version: v["k3s_version"].as_str().unwrap_or("-").to_owned(),
                api_port: v["api_port"].as_u64().unwrap_or(0),
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

impl Snapshot {
    pub fn active_slots(&self) -> usize {
        self.instances.iter().filter(|i| i.active()).count()
    }

    pub fn json(&self) -> Value {
        let checks = self.checks.as_ref().map(|c| {
            c.iter()
                .map(|c| json!({"name": c.name, "status": c.status, "detail": c.detail, "fix": c.fix}))
                .collect::<Vec<_>>()
        });
        json!({
            "host": {"checks": checks},
            "daemon": match &self.daemon {
                Daemon::Up => json!("up"),
                Daemon::Missing => json!("missing"),
                Daemon::Error(e) => json!({"error": e}),
            },
            "macos_slots": {"used": self.active_slots(), "max": SLOTS},
            "instances": self.instances.iter().map(|i| json!({"name": i.name, "image": i.image, "status": i.status})).collect::<Vec<_>>(),
            "templates": self.templates.iter().map(|t| json!({"reference": t.reference, "size_bytes": t.size_bytes, "source": t.source})).collect::<Vec<_>>(),
            "k3s_clusters": self.clusters.iter().map(|c| json!({"name": c.name, "phase": c.phase, "nodes_joined": c.nodes_joined, "nodes": c.nodes, "k3s_version": c.version, "api_port": c.api_port})).collect::<Vec<_>>(),
            "fleet": match &self.fleet {
                Fleet::None => json!({"state": "none"}),
                Fleet::Skipped => json!({"state": "skipped"}),
                Fleet::Failed { file, why } => json!({"state": "failed", "file": file, "error": why}),
                Fleet::Rows { file, rows } => json!({"state": "ok", "file": file, "hosts": rows.iter().map(|r| json!({"host": r.host, "state": r.state, "daemon": r.daemon, "macos_slots": r.macos_slots, "k3s": r.k3s, "node": r.node, "error": r.error})).collect::<Vec<_>>()}),
            },
            "next": next_steps(self),
        })
    }
}

fn gb(b: u64) -> String {
    format!("{:.1} GB", b as f64 / 1e9)
}

pub fn render(s: &Snapshot) -> String {
    let mut o = String::new();
    // Host
    match &s.checks {
        None => o.push_str("This Mac         could not run `fluxctl mac doctor`\n"),
        Some(c) => {
            let (w, f) = (
                c.iter().filter(|c| c.status == "warn").count(),
                c.iter().filter(|c| c.status == "fail").count(),
            );
            let verdict = match (f, w) {
                (0, 0) => "healthy".to_owned(),
                (0, w) => format!("ok, {w} warning{}", if w == 1 { "" } else { "s" }),
                (f, _) => format!("{f} problem{} to fix", if f == 1 { "" } else { "s" }),
            };
            o.push_str(&format!("This Mac         {verdict}\n"));
            for c in c.iter().filter(|c| c.status != "ok") {
                o.push_str(&format!("  {:<4} {}: {}\n", c.status, c.name, c.detail));
                if !c.fix.is_empty() {
                    o.push_str(&format!("       fix: {}\n", c.fix));
                }
            }
        }
    }
    // Daemon and instances
    match &s.daemon {
        Daemon::Up => {
            o.push_str(&format!(
                "macOS instances  {} of {SLOTS} slots in use\n",
                s.active_slots()
            ));
            for i in &s.instances {
                o.push_str(&format!("  {:<18} {:<10} {}\n", i.name, i.status, i.image));
            }
        }
        Daemon::Missing => o.push_str(&format!(
            "macOS instances  no daemon answers on {DEFAULT_DAEMON} (fluxctl service install)\n"
        )),
        Daemon::Error(e) => o.push_str(&format!(
            "macOS instances  the daemon did not answer: {e}\n"
        )),
    }
    // Templates
    let total: u64 = s.templates.iter().map(|t| t.size_bytes).sum();
    o.push_str(&format!(
        "Templates        {}{}\n",
        s.templates.len(),
        if s.templates.is_empty() {
            String::new()
        } else {
            format!(" ({})", gb(total))
        }
    ));
    for t in &s.templates {
        o.push_str(&format!(
            "  {:<32} {:>9}  {}\n",
            t.reference,
            gb(t.size_bytes),
            t.source
        ));
    }
    // k3s
    o.push_str(&format!("k3s clusters     {}\n", s.clusters.len()));
    for c in &s.clusters {
        o.push_str(&format!(
            "  {:<12} {:<13} {}/{} nodes  {}  api 127.0.0.1:{}\n",
            c.name, c.phase, c.nodes_joined, c.nodes, c.version, c.api_port
        ));
    }
    // Fleet
    match &s.fleet {
        Fleet::None => o.push_str("Fleet            no inventory (fluxctl mac-fleet init)\n"),
        Fleet::Skipped => o.push_str("Fleet            skipped (--no-fleet)\n"),
        Fleet::Failed { file, why } => o.push_str(&format!(
            "Fleet            {file}: could not read status: {why}\n"
        )),
        Fleet::Rows { file, rows } => {
            let bad = rows.iter().filter(|r| r.state != "ok").count();
            o.push_str(&format!(
                "Fleet            {} Mac{} in {file}{}\n",
                rows.len(),
                if rows.len() == 1 { "" } else { "s" },
                if bad > 0 {
                    format!(", {bad} unreachable")
                } else {
                    String::new()
                }
            ));
            let table: Vec<Vec<String>> = rows
                .iter()
                .map(|r| {
                    vec![
                        r.host.clone(),
                        r.state.clone(),
                        r.daemon.clone(),
                        r.macos_slots.clone(),
                        r.k3s.clone(),
                        r.node.clone(),
                    ]
                })
                .collect();
            for l in crate::mac_fleet::render_table(
                &["HOST", "STATE", "DAEMON", "MACOS", "K3S", "NODE"],
                &table,
            )
            .lines()
            {
                o.push_str(&format!("  {l}\n"));
            }
            for r in rows.iter().filter(|r| !r.error.is_empty()) {
                o.push_str(&format!("  {}: {}\n", r.host, r.error));
            }
        }
    }
    o.push_str("\nNext:\n");
    for n in next_steps(s) {
        o.push_str(&format!("  {n}\n"));
    }
    o
}

/// What to do now, most important first. Never empty.
pub fn next_steps(s: &Snapshot) -> Vec<String> {
    let mut n = vec![];
    match &s.checks {
        None => n.push("fluxctl mac doctor    (see why the checks could not run)".to_owned()),
        Some(c) => {
            for c in c.iter().filter(|c| c.status == "fail") {
                n.push(format!("fix {}: {}", c.name, c.fix));
            }
        }
    }
    match &s.daemon {
        Daemon::Missing => {
            n.push("fluxctl service install    (start the daemon; or pass --server URL)".to_owned())
        }
        Daemon::Error(_) => n.push(
            "fluxctl mac host headless-check    (is the session unlocked? is the daemon up?)"
                .to_owned(),
        ),
        Daemon::Up => {}
    }
    if s.templates.is_empty() {
        n.push("fluxctl mac quickstart    (or: fluxctl mac import DIR macos-base:latest | fluxctl mac pull REGISTRY/REPO:TAG)".to_owned());
    } else if s.daemon == Daemon::Up && s.instances.is_empty() {
        n.push(format!(
            "fluxctl mac run --rm {} -- sw_vers",
            s.templates[0].reference
        ));
    }
    if s.active_slots() >= SLOTS {
        n.push("both macOS slots are taken: `fluxctl mac rm NAME` frees one (fluxctl explain MAC_SLOTS_FULL)".to_owned());
    }
    if s.clusters.is_empty() {
        n.push("fluxctl mac quickstart --k3s    (a one-node Apple k3s cluster; docs/tutorial-mac-fleet-k3s.md)".to_owned());
    }
    for c in &s.clusters {
        if c.phase != "ready" {
            n.push(format!(
                "fluxctl kube apple create {}    (run the same command again: it resumes)",
                c.name
            ));
        } else if c.nodes_joined < c.nodes {
            n.push(format!(
                "fluxctl kube apple status {}    ({} of {} nodes joined)",
                c.name, c.nodes_joined, c.nodes
            ));
        }
    }
    match &s.fleet {
        Fleet::None => n.push("fluxctl mac-fleet init    (several Macs: write fleet.yaml)".to_owned()),
        Fleet::Failed { file, .. } => n.push(format!("fluxctl mac-fleet doctor -f {file}    (why the fleet cannot be read)")),
        Fleet::Rows { file, rows } if rows.iter().any(|r| r.state != "ok") => {
            n.push(format!("fluxctl mac-fleet doctor -f {file}    (unreachable Macs: fluxctl explain MAC_SSH_KEY_REFUSED)"))
        }
        _ => {}
    }
    if n.is_empty() {
        n.push("fluxctl mac cheatsheet    (everything is fine)".to_owned());
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mac_ux_base::fake::FakeCmd;

    const DOCTOR: &str = r#"{"ok":true,"checks":[{"name":"apple-silicon","status":"ok","detail":"arm64","fix":null},{"name":"filevault","status":"warn","detail":"on","fix":"turn it off for unattended use"}]}"#;
    const PS: &str = r#"[{"name":"ci-1","image":"macos-base:latest","status":"running"},{"name":"old","image":"macos-base:latest","status":"stopped"}]"#;
    const IMAGES: &str =
        r#"[{"reference":"macos-base:latest","source":"local","size_bytes":21000000000}]"#;
    const FLEET: &str = r#"[{"host":"admin@mini-1","state":"ok","version":"0.4.21","daemon":"up","vms":"1","macos_slots":"1/2","k3s":"running","node":"enrolled","error":null},{"host":"admin@mini-2","state":"unreachable","version":"-","daemon":"-","vms":"-","macos_slots":"-","k3s":"-","node":"-","error":"refused the key"}]"#;

    fn journal(dir: &Path) {
        std::fs::write(
            dir.join("dev.json"),
            r#"{"name":"dev","phase":"ready","api_port":16443,"k3s_version":"v1.31.4+k3s1","nodes":[{"name":"dev-s","joined":true},{"name":"dev-a1","joined":false}]}"#,
        )
        .unwrap();
        std::fs::write(dir.join("dev.known_hosts"), "x").unwrap();
        std::fs::write(dir.join("broken.json"), "{").unwrap();
    }

    #[test]
    fn everything_is_gathered_and_slots_count_only_active_instances() {
        let d = tempfile::tempdir().unwrap();
        journal(d.path());
        let inv = d.path().join("fleet.yaml");
        std::fs::write(&inv, "hosts: [{host: mini-1}]").unwrap();
        let cmd = FakeCmd::new(&[
            ("mac doctor", 0, DOCTOR),
            ("mac ps", 0, PS),
            ("mac images", 0, IMAGES),
            ("mac-fleet status", 1, FLEET),
        ]);
        let a = StatusArgs {
            inventory: Some(inv.clone()),
            ..Default::default()
        };
        let s = gather(&a, &cmd, d.path());
        assert_eq!(s.active_slots(), 1);
        assert_eq!(s.templates[0].size_bytes, 21_000_000_000);
        assert_eq!(s.clusters.len(), 1, "the broken journal is skipped");
        assert_eq!((s.clusters[0].nodes_joined, s.clusters[0].nodes), (1, 2));
        let Fleet::Rows { rows, .. } = &s.fleet else {
            panic!("{:?}", s.fleet)
        };
        assert_eq!(rows.len(), 2);
        let calls = cmd.calls();
        assert!(
            calls
                .iter()
                .any(|c| c.contains("--server http://127.0.0.1:7788 mac ps -a --json")),
            "{calls:?}"
        );
        assert!(
            calls
                .iter()
                .any(|c| c.contains("mac-fleet status -f") && c.contains("--connect-timeout 5")),
            "{calls:?}"
        );
    }

    #[test]
    fn the_screen_shows_each_section_and_the_next_steps() {
        let d = tempfile::tempdir().unwrap();
        journal(d.path());
        let inv = d.path().join("fleet.yaml");
        std::fs::write(&inv, "hosts: [{host: mini-1}]").unwrap();
        let cmd = FakeCmd::new(&[
            ("mac doctor", 0, DOCTOR),
            ("mac ps", 0, PS),
            ("mac images", 0, IMAGES),
            ("mac-fleet status", 1, FLEET),
        ]);
        let s = gather(
            &StatusArgs {
                inventory: Some(inv),
                ..Default::default()
            },
            &cmd,
            d.path(),
        );
        let t = render(&s);
        for want in [
            "ok, 1 warning",
            "fix: turn it off for unattended use",
            "1 of 2 slots in use",
            "macos-base:latest",
            "21.0 GB",
            "dev          ready         1/2 nodes",
            "2 Macs in",
            "1 unreachable",
            "refused the key",
            "MAC_SSH_KEY_REFUSED",
            "kube apple status dev",
        ] {
            assert!(t.contains(want), "missing {want:?} in\n{t}");
        }
    }

    #[test]
    fn a_bare_mac_is_told_what_to_do_in_order() {
        let mut cmd = FakeCmd::new(&[
            (
                "mac doctor",
                1,
                r#"{"ok":false,"checks":[{"name":"disk","status":"fail","detail":"9 GB","fix":"free 25 GB"}]}"#,
            ),
            ("mac images", 0, "[]"),
        ]);
        cmd.daemon_up = false;
        let d = tempfile::tempdir().unwrap();
        let s = gather(
            &StatusArgs {
                no_fleet: true,
                ..Default::default()
            },
            &cmd,
            d.path(),
        );
        assert_eq!(s.daemon, Daemon::Missing);
        assert!(
            !cmd.calls().iter().any(|c| c.contains("mac ps")),
            "no daemon: no ps"
        );
        let n = next_steps(&s);
        assert_eq!(n[0], "fix disk: free 25 GB");
        assert!(n[1].contains("service install"));
        assert!(n[2].contains("mac quickstart"));
        assert!(
            n.iter().any(|x| x.contains("--k3s"))
                && n.iter().any(|x| x.contains("mac-fleet init")) == false
        );
        let t = render(&s);
        assert!(
            t.contains("1 problem to fix") && t.contains("Fleet            skipped"),
            "{t}"
        );
    }

    #[test]
    fn full_slots_point_at_the_409_help() {
        let mut s = gather(
            &StatusArgs {
                no_fleet: true,
                ..Default::default()
            },
            &FakeCmd::new(&[
                ("mac doctor", 0, DOCTOR),
                ("mac images", 0, IMAGES),
                (
                    "mac ps",
                    0,
                    r#"[{"name":"a","status":"running"},{"name":"b","status":"paused"}]"#,
                ),
            ]),
            Path::new("/nonexistent-k3s-home"),
        );
        assert_eq!(s.active_slots(), 2);
        assert!(next_steps(&s).iter().any(|x| x.contains("MAC_SLOTS_FULL")));
        s.instances.clear();
        assert!(
            next_steps(&s)
                .iter()
                .any(|x| x.contains("mac run --rm macos-base:latest"))
        );
    }

    #[test]
    fn a_failing_daemon_is_reported_not_hidden() {
        let cmd = FakeCmd::new(&[
            ("mac doctor", 0, DOCTOR),
            ("mac images", 0, "[]"),
            ("mac ps", 1, "connection refused"),
        ]);
        let mut cmd = cmd;
        cmd.has_server = true;
        let s = gather(
            &StatusArgs {
                no_fleet: true,
                ..Default::default()
            },
            &cmd,
            Path::new("/nonexistent"),
        );
        assert_eq!(s.daemon, Daemon::Error("connection refused".into()));
        assert!(render(&s).contains("the daemon did not answer: connection refused"));
    }

    #[test]
    fn json_has_the_same_facts() {
        let d = tempfile::tempdir().unwrap();
        let cmd = FakeCmd::new(&[
            ("mac doctor", 0, DOCTOR),
            ("mac ps", 0, PS),
            ("mac images", 0, IMAGES),
        ]);
        let s = gather(
            &StatusArgs {
                no_fleet: true,
                ..Default::default()
            },
            &cmd,
            d.path(),
        );
        let v = s.json();
        assert_eq!(v["macos_slots"], json!({"used": 1, "max": 2}));
        assert_eq!(v["daemon"], "up");
        assert_eq!(v["fleet"]["state"], "skipped");
        assert!(!v["next"].as_array().unwrap().is_empty());
    }

    #[test]
    fn an_all_green_mac_still_gets_a_suggestion() {
        let s = Snapshot {
            checks: Some(vec![]),
            daemon: Daemon::Up,
            instances: vec![Instance {
                name: "a".into(),
                image: "i".into(),
                status: "running".into(),
            }],
            templates: vec![Template {
                reference: "i".into(),
                size_bytes: 1,
                source: "local".into(),
            }],
            clusters: vec![Cluster {
                name: "dev".into(),
                phase: "ready".into(),
                nodes_joined: 1,
                nodes: 1,
                version: "v".into(),
                api_port: 1,
            }],
            fleet: Fleet::Skipped,
        };
        assert_eq!(
            next_steps(&s),
            ["fluxctl mac cheatsheet    (everything is fine)"]
        );
    }
}
