// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl kube explain`: why is my cluster unhealthy and what do I run? One answer built from the facts `kube status`,
//! `kube doctor`, the supervisor LaunchAgent and the login session already collect. `explain` is pure; `collect` only calls
//! the existing probes.

use crate::{
    kube_checkpoint, kube_doctor,
    kube_host::{self, KubeOptions},
    run::VmApi,
};
use anyhow::Result;
use serde::Serialize;
use serde_json::Value;

/// Worst first: the derive order is the sort order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Problem,
    Warning,
    Info,
    Ok,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub severity: Severity,
    pub what: String,
    pub why: String,
    /// The exact command to run.
    pub fix: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Explanation {
    /// One plain sentence.
    pub verdict: String,
    /// Worst first, deduplicated.
    pub findings: Vec<Finding>,
}

impl Explanation {
    pub fn has_problems(&self) -> bool {
        self.findings
            .iter()
            .any(|f| f.severity == Severity::Problem)
    }
}

/// The supervisor LaunchAgent, as `kube agent status` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentFacts {
    pub installed: bool,
    pub loaded: bool,
    pub running: bool,
    pub runs: Option<u32>,
    pub last_exit: Option<String>,
}

/// One result of `kube doctor` worth showing (its `Ok` checks are left out).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorFact {
    pub name: String,
    pub severity: Severity,
    pub detail: String,
    pub fix: String,
}

/// Everything `explain` looks at, already collected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    pub name: String,
    /// `None`: no VM of that name. `Some("running")`, `Some("stopped")`, ...
    pub vm: Option<String>,
    pub api_answers: bool,
    /// Saved to disk by `kube sleep`.
    pub asleep: bool,
    /// `None`: not probed.
    pub agent: Option<AgentFacts>,
    /// The Mac's login session is locked or absent, so snapshot restores fail.
    pub screen_blocks_restore: bool,
    pub doctor: Vec<DoctorFact>,
}

fn finding(
    sev: Severity,
    what: impl Into<String>,
    why: impl Into<String>,
    fix: Option<String>,
) -> Finding {
    Finding {
        severity: sev,
        what: what.into(),
        why: why.into(),
        fix,
    }
}

pub fn explain(f: &Facts) -> Explanation {
    let n = &f.name;
    let mut out: Vec<Finding> = vec![];
    let running = f.vm.as_deref() == Some("running");

    match f.vm.as_deref() {
        None => out.push(finding(
            Severity::Problem,
            format!("no cluster named {n}"),
            "there is no VM of that name",
            Some(format!("fluxctl kube up --name {n}")),
        )),
        Some(_) if f.asleep => out.push(finding(
            Severity::Info,
            format!("cluster {n} is asleep"),
            "its state is saved to disk; the next kubectl call wakes it",
            Some(format!("fluxctl kube wake --name {n}")),
        )),
        Some("running") => {
            if f.api_answers {
                out.push(finding(
                    Severity::Ok,
                    format!("cluster {n} is running and its API answers"),
                    "the VM is up and the API server port is reachable",
                    None,
                ));
            } else {
                out.push(finding(
                    Severity::Problem,
                    "the Kubernetes API does not answer",
                    "the VM runs, so k3s is still starting or is failing; `fluxctl kube doctor` checks DNS, disk and the clock",
                    Some(format!("fluxctl kube logs --name {n}")),
                ));
            }
        }
        Some(status) => out.push(finding(
            Severity::Problem,
            format!("the VM of cluster {n} is {status}"),
            "the cluster cannot serve while its VM is not running",
            Some(format!("fluxctl kube up --name {n}")),
        )),
    }

    match &f.agent {
        Some(a) if !a.installed => out.push(finding(
            Severity::Info,
            "the supervisor LaunchAgent is not installed",
            "nothing restarts or wakes the cluster after a reboot or crash",
            Some("fluxctl kube agent install".to_string()),
        )),
        // A crash loop is a failing exit, not just several starts: an on-demand or interval agent is idle between runs.
        Some(a)
            if a.loaded
                && !a.running
                && a.runs.unwrap_or(0) > 3
                && a.last_exit.as_deref().is_some_and(|e| {
                    let e = e.trim();
                    e != "0" && !e.contains("never")
                }) =>
        {
            let exit = a
                .last_exit
                .as_deref()
                .map(|e| format!(", last exit code {e}"))
                .unwrap_or_default();
            out.push(finding(
                Severity::Problem,
                "the supervisor agent is crash-looping",
                format!(
                    "launchd started it {} times and it is not running now{exit}",
                    a.runs.unwrap_or(0)
                ),
                Some("fluxctl agents show kube; fluxctl agents logs kube".to_string()),
            ));
        }
        Some(a) if !a.loaded => out.push(finding(
            Severity::Warning,
            "the supervisor agent is installed but not loaded",
            "launchd is not running it, so the cluster is not supervised",
            Some("fluxctl agents show kube".to_string()),
        )),
        _ => {}
    }

    if f.screen_blocks_restore {
        out.push(finding(
            Severity::Warning,
            "the Mac's screen is locked or nobody is logged in",
            "snapshot restore and `kube wake` fail in this state",
            Some("unlock the Mac, or use an auto-login user with the screen lock off".to_string()),
        ));
    }

    // The doctor's in-VM checks only mean something while the VM runs; its VM-state check repeats the findings above.
    // Checks about the Mac itself (its disk, a VPN) are shown whatever the VM is doing.
    {
        for d in &f.doctor {
            let about_the_mac = d.name.starts_with("Mac ") || d.name == "VPN";
            if d.severity == Severity::Ok || d.name == "Cluster" || (!running && !about_the_mac) {
                continue;
            }
            out.push(finding(
                d.severity,
                d.name.clone(),
                d.detail.clone(),
                Some(d.fix.clone()).filter(|x| !x.is_empty()),
            ));
        }
    }

    out.sort_by_key(|x| x.severity); // stable: ties keep their order
    let mut seen = std::collections::HashSet::new();
    out.retain(|x| seen.insert((x.what.clone(), x.fix.clone())));

    let problems = out
        .iter()
        .filter(|x| x.severity == Severity::Problem)
        .count();
    let warnings = out
        .iter()
        .filter(|x| x.severity == Severity::Warning)
        .count();
    let verdict = if let Some(first) = out.iter().find(|x| x.severity == Severity::Problem) {
        let more = if problems > 1 {
            format!(" (and {} more)", problems - 1)
        } else {
            String::new()
        };
        format!("Cluster {n} is unhealthy: {}{more}.", first.what)
    } else if f.asleep && f.vm.is_some() {
        format!("Cluster {n} is asleep, not broken; it wakes on the next kubectl call.")
    } else if warnings > 0 {
        format!("Cluster {n} works, but {warnings} thing(s) need attention.")
    } else {
        format!("Cluster {n} is healthy.")
    };

    Explanation {
        verdict,
        findings: out,
    }
}

fn agent_facts(v: &Value) -> AgentFacts {
    AgentFacts {
        installed: v["installed"].as_bool().unwrap_or(false),
        loaded: v["loaded"].as_bool().unwrap_or(false),
        running: v["running"].as_bool().unwrap_or(false),
        runs: v["runs"].as_u64().map(|r| r as u32),
        last_exit: v["last_exit_code"].as_str().map(str::to_owned),
    }
}

/// Gathers the facts with the probes `kube status`, `kube doctor` and `kube agent status` already use.
pub async fn collect<A: VmApi>(api: &A, o: &KubeOptions) -> Result<Facts> {
    let status = kube_host::status(api, o).await?;
    let vm = status["vm"]["status"].as_str().map(str::to_owned);
    let asleep = vm.as_deref() != Some("running") && kube_checkpoint::is_asleep(api, o).await;
    let agent = kube_host::agent_status().ok().map(|v| agent_facts(&v));
    let doctor = match kube_doctor::run(api, o).await {
        Ok(checks) => checks
            .into_iter()
            .filter_map(|c| {
                let severity = match c.level {
                    kube_doctor::Level::Ok => return None,
                    kube_doctor::Level::Warn => Severity::Warning,
                    kube_doctor::Level::Fail => Severity::Problem,
                };
                Some(DoctorFact {
                    name: c.name.to_string(),
                    severity,
                    detail: c.detail,
                    fix: c.fix,
                })
            })
            .collect(),
        Err(_) => vec![],
    };
    Ok(Facts {
        name: o.name.clone(),
        vm,
        api_answers: status["api_answers"].as_bool().unwrap_or(false),
        asleep,
        agent,
        screen_blocks_restore: fluxvm_core::login_session::LoginSession::current().blocks_restore(),
        doctor,
    })
}

pub fn render(e: &Explanation) -> String {
    let mut s = format!("{}\n", e.verdict);
    for f in &e.findings {
        let tag = match f.severity {
            Severity::Problem => "PROBLEM",
            Severity::Warning => "WARN   ",
            Severity::Info => "INFO   ",
            Severity::Ok => "OK     ",
        };
        s.push_str(&format!("\n{tag} {}\n        why: {}\n", f.what, f.why));
        if let Some(fix) = &f.fix {
            s.push_str(&format!("        run: {fix}\n"));
        }
    }
    s
}

/// `fluxctl kube explain`: prints the explanation (text, or JSON with `json`) and exits 1 when something is a problem.
pub async fn run<A: VmApi>(api: &A, o: &KubeOptions, json: bool) -> Result<()> {
    let e = explain(&collect(api, o).await?);
    if json {
        println!("{}", serde_json::to_string_pretty(&e)?);
    } else {
        print!("{}", render(&e));
    }
    if e.has_problems() {
        std::process::exit(1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn healthy() -> Facts {
        Facts {
            name: "dev".into(),
            vm: Some("running".into()),
            api_answers: true,
            asleep: false,
            agent: Some(AgentFacts {
                installed: true,
                loaded: true,
                running: true,
                runs: Some(1),
                last_exit: Some("0".into()),
            }),
            screen_blocks_restore: false,
            doctor: vec![],
        }
    }

    fn fixes(e: &Explanation) -> Vec<String> {
        e.findings.iter().filter_map(|f| f.fix.clone()).collect()
    }

    #[test]
    fn healthy_cluster_has_no_problems() {
        let e = explain(&healthy());
        assert!(!e.has_problems());
        assert_eq!(e.verdict, "Cluster dev is healthy.");
        assert!(e.findings.iter().all(|f| f.severity == Severity::Ok));
    }

    #[test]
    fn stopped_vm_says_kube_up_with_the_name() {
        let mut f = healthy();
        f.vm = Some("stopped".into());
        let e = explain(&f);
        assert!(e.has_problems());
        assert!(fixes(&e).contains(&"fluxctl kube up --name dev".to_string()));
        assert!(e.verdict.contains("unhealthy"));
    }

    #[test]
    fn missing_vm_is_a_problem() {
        let mut f = healthy();
        f.vm = None;
        assert!(fixes(&explain(&f)).contains(&"fluxctl kube up --name dev".to_string()));
    }

    #[test]
    fn running_vm_with_a_silent_api_points_at_the_logs() {
        let mut f = healthy();
        f.api_answers = false;
        let e = explain(&f);
        assert!(e.has_problems());
        assert!(fixes(&e).contains(&"fluxctl kube logs --name dev".to_string()));
    }

    #[test]
    fn asleep_is_info_with_wake_and_not_a_problem() {
        let mut f = healthy();
        f.vm = Some("stopped".into());
        f.asleep = true;
        let e = explain(&f);
        assert!(!e.has_problems());
        assert_eq!(e.findings[0].severity, Severity::Info);
        assert!(fixes(&e).contains(&"fluxctl kube wake --name dev".to_string()));
        assert!(e.verdict.contains("asleep"));
    }

    #[test]
    fn crash_looping_agent_is_a_problem_with_show_and_logs() {
        let mut f = healthy();
        f.agent = Some(AgentFacts {
            installed: true,
            loaded: true,
            running: false,
            runs: Some(9),
            last_exit: Some("1".into()),
        });
        let e = explain(&f);
        assert!(e.has_problems());
        let fix = fixes(&e).join(" | ");
        assert!(fix.contains("fluxctl agents show kube"));
        assert!(fix.contains("fluxctl agents logs kube"));
    }

    #[test]
    fn an_idle_agent_that_exited_cleanly_is_not_a_crash_loop() {
        let mut f = healthy();
        f.agent = Some(AgentFacts {
            installed: true,
            loaded: true,
            running: false,
            runs: Some(40),
            last_exit: Some("0".into()),
        });
        assert!(!explain(&f).has_problems());
    }

    #[test]
    fn a_few_runs_is_not_a_crash_loop() {
        let mut f = healthy();
        f.agent = Some(AgentFacts {
            installed: true,
            loaded: true,
            running: false,
            runs: Some(2),
            last_exit: None,
        });
        assert!(!explain(&f).has_problems());
    }

    #[test]
    fn agent_not_installed_is_info_only() {
        let mut f = healthy();
        f.agent = Some(AgentFacts::default());
        let e = explain(&f);
        assert!(!e.has_problems());
        assert!(e.findings.iter().any(|x| x.severity == Severity::Info));
    }

    #[test]
    fn locked_screen_warns_about_restore_and_wake() {
        let mut f = healthy();
        f.screen_blocks_restore = true;
        let e = explain(&f);
        let w = e
            .findings
            .iter()
            .find(|x| x.severity == Severity::Warning)
            .expect("a warning");
        assert!(w.why.contains("restore") && w.why.contains("wake"));
        assert!(!e.has_problems());
    }

    #[test]
    fn worst_findings_come_first() {
        let mut f = healthy();
        f.screen_blocks_restore = true; // warning
        f.agent = Some(AgentFacts::default()); // info
        f.api_answers = false; // problem
        let e = explain(&f);
        let sev: Vec<_> = e.findings.iter().map(|x| x.severity).collect();
        let mut sorted = sev.clone();
        sorted.sort();
        assert_eq!(sev, sorted);
        assert_eq!(sev[0], Severity::Problem);
    }

    #[test]
    fn a_full_mac_disk_is_shown_even_when_the_vm_is_stopped() {
        let mut f = healthy();
        f.vm = Some("stopped".into());
        f.api_answers = false;
        f.doctor = vec![DoctorFact {
            name: "Mac disk".into(),
            severity: Severity::Problem,
            detail: "1 GiB free".into(),
            fix: "free some space".into(),
        }];
        let e = explain(&f);
        assert!(e.findings.iter().any(|x| x.what == "Mac disk"));
    }

    #[test]
    fn doctor_findings_are_included_and_deduplicated() {
        let mut f = healthy();
        let d = DoctorFact {
            name: "Mac disk".into(),
            severity: Severity::Warning,
            detail: "5 GiB free".into(),
            fix: "free some space".into(),
        };
        f.doctor = vec![
            d.clone(),
            d,
            DoctorFact {
                name: "Cluster".into(),
                severity: Severity::Problem,
                detail: "VM is stopped".into(),
                fix: "fluxctl kube up".into(),
            },
        ];
        let e = explain(&f);
        assert_eq!(
            e.findings.iter().filter(|x| x.what == "Mac disk").count(),
            1
        );
        assert!(!e.has_problems());
    }

    #[test]
    fn every_problem_has_a_fix_naming_the_cluster() {
        let mut f = healthy();
        f.name = "prod-1".into();
        f.vm = Some("stopped".into());
        for fix in fixes(&explain(&f)) {
            assert!(fix.contains("prod-1"), "{fix}");
        }
    }

    #[test]
    fn render_shows_verdict_and_fix() {
        let mut f = healthy();
        f.vm = Some("stopped".into());
        let text = render(&explain(&f));
        assert!(text.starts_with("Cluster dev is unhealthy"));
        assert!(text.contains("run: fluxctl kube up --name dev"));
    }
}
