// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl kube drain NODE` and `fluxctl kube uncordon NODE`: move the pods off one node before maintenance, through the
//! kubectl on this machine. `drain` prints its plan and changes nothing without `--yes`. Evictions respect
//! PodDisruptionBudgets (no `--disable-eviction`) and pods without a controller are never deleted (`--force=false`), so a
//! blocked pod fails the drain instead of being killed. A drained node stays cordoned until `uncordon`.

use crate::gateway::Target;
use crate::gateway::kube::{Cluster, KubeRun, SystemKubectl};
use crate::kube_app_cmd::{kc, kerr, selection};
use anyhow::{Result, anyhow, bail};
use clap::Args;
use serde_json::Value;

pub const MIN_TIMEOUT_SECS: u32 = 10;
pub const MAX_TIMEOUT_SECS: u32 = 3600;

#[derive(Args, Debug)]
pub struct DrainArgs {
    /// The node to drain, as `kubectl get nodes` shows it.
    pub node: String,
    #[command(flatten)]
    pub target: Target,
    /// Seconds kubectl may spend evicting before it gives up (10 to 3600).
    #[arg(long, default_value_t = 120)]
    pub timeout: u32,
    /// Drain even when no other node can take the evicted pods. PodDisruptionBudgets are still respected and pods
    /// without a controller are still not deleted.
    #[arg(long)]
    pub force: bool,
    /// Print the plan and change nothing (also what happens without --yes).
    #[arg(long, conflicts_with = "yes")]
    pub dry_run: bool,
    /// Do it. Deletes the emptyDir data of the evicted pods.
    #[arg(long, short = 'y')]
    pub yes: bool,
}

#[derive(Args, Debug)]
pub struct UncordonArgs {
    /// The node to let pods onto again.
    pub node: String,
    #[command(flatten)]
    pub target: Target,
    /// Print the kubectl command and change nothing.
    #[arg(long)]
    pub dry_run: bool,
}

/// A Kubernetes node name (a DNS subdomain). It becomes a kubectl argument, so it can never start with `-`.
pub fn node_name_ok(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 253
        && n.split('.').all(|l| {
            !l.is_empty()
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

fn check_node(n: &str) -> Result<()> {
    if !node_name_ok(n) {
        bail!("{n:?} is not a valid node name");
    }
    Ok(())
}

pub fn drain_args(node: &str, timeout_secs: u32) -> Result<Vec<String>> {
    check_node(node)?;
    if !(MIN_TIMEOUT_SECS..=MAX_TIMEOUT_SECS).contains(&timeout_secs) {
        bail!(
            "--timeout must be {MIN_TIMEOUT_SECS} to {MAX_TIMEOUT_SECS} seconds, got {timeout_secs}"
        );
    }
    Ok([
        "drain",
        node,
        "--ignore-daemonsets",
        "--delete-emptydir-data",
        &format!("--timeout={timeout_secs}s"),
        "--force=false",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Blocked {
    pub pod: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DrainReport {
    pub evicted: Vec<String>,
    pub blocked: Vec<Blocked>,
}

const PDB_MSG: &str = "Cannot evict pod as it would violate the pod's disruption budget";
const FORCE_HINT: &str = "(use --force to override):";

fn block(r: &mut DrainReport, pod: String, reason: &str) {
    if !r.blocked.iter().any(|b| b.pod == pod) {
        r.blocked.push(Blocked {
            pod,
            reason: reason.into(),
        });
    }
}

/// Reads `kubectl drain` output (stdout and stderr together) for what was evicted and what stood in the way. Whether
/// the drain worked is kubectl's exit code, not this.
pub fn parse_drain_output(out: &str) -> DrainReport {
    let mut r = DrainReport::default();
    // Pods kubectl said it was evicting, as `namespace/name`.
    let mut evicting: Vec<String> = vec![];
    let mut drained = false;
    for line in out.lines().map(str::trim) {
        if let Some(p) = line.strip_prefix("evicting pod ") {
            evicting.push(p.trim().to_owned());
        } else if let Some(p) = line
            .strip_prefix("pod/")
            .and_then(|l| l.strip_suffix(" evicted"))
        {
            let p = p.trim().to_owned();
            if !r.evicted.contains(&p) {
                r.evicted.push(p);
            }
        } else if line.contains(PDB_MSG) {
            // `error when evicting pods/"x" -n "ns" (will retry after 5s): Cannot evict pod ...`
            let pod = pod_in_error(line)
                .or_else(|| evicting.last().cloned())
                .unwrap_or_default();
            block(&mut r, pod, "would violate its PodDisruptionBudget");
        } else if line.contains("cannot delete")
            && let Some((_, list)) = line.split_once(FORCE_HINT)
        {
            // Pods nothing would recreate. The list is comma separated; kubectl may append more text after it.
            for p in list.split(',').map(str::trim) {
                let p = p.split_whitespace().next().unwrap_or("");
                if p.contains('/') {
                    block(
                        &mut r,
                        p.to_owned(),
                        "has no controller to recreate it (delete it yourself if it is disposable)",
                    );
                }
            }
        } else if line.starts_with("node/") && line.ends_with(" drained") {
            drained = true;
        }
    }
    // A pod that was blocked and later evicted is no longer blocked. `pod/x evicted` names no namespace, so it only
    // clears `ns/x` when no other namespace had a pod called `x` being evicted.
    if drained {
        r.blocked.clear();
    } else {
        let evicted = r.evicted.clone();
        r.blocked.retain(|b| {
            let name = b.pod.rsplit('/').next().unwrap_or("");
            let mut same: Vec<&String> = evicting
                .iter()
                .filter(|p| p.rsplit('/').next() == Some(name))
                .collect();
            same.sort();
            same.dedup();
            !(evicted.iter().any(|e| e == name) && same.len() <= 1)
        });
    }
    r
}

fn pod_in_error(line: &str) -> Option<String> {
    let rest = line.split("evicting pods/\"").nth(1)?;
    let name = rest.split('"').next()?;
    let ns = rest.split("-n \"").nth(1).and_then(|s| s.split('"').next());
    Some(match ns {
        Some(ns) => format!("{ns}/{name}"),
        None => name.to_owned(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeState {
    pub name: String,
    pub ready: bool,
    /// Not cordoned and without a NoSchedule or NoExecute taint, so ordinary pods can move onto it.
    pub schedulable: bool,
}

pub fn parse_node_states(v: &Value) -> Vec<NodeState> {
    v["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| {
            let tainted = n["spec"]["taints"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|t| t["effect"] == "NoSchedule" || t["effect"] == "NoExecute");
            Some(NodeState {
                name: n["metadata"]["name"].as_str()?.to_owned(),
                ready: n["status"]["conditions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|c| c["type"] == "Ready" && c["status"] == "True"),
                schedulable: n["spec"]["unschedulable"] != true && !tainted,
            })
        })
        .collect()
}

/// Refuses a node that does not exist, and (without `force`) one whose pods would have nowhere to go.
pub fn check_drain(nodes: &[NodeState], target: &str, force: bool) -> Result<()> {
    check_node(target)?;
    if !nodes.iter().any(|n| n.name == target) {
        let known: Vec<&str> = nodes.iter().map(|n| n.name.as_str()).collect();
        bail!(
            "no node named {target} in the cluster (there are: {})",
            known.join(", ")
        );
    }
    if !force
        && !nodes
            .iter()
            .any(|n| n.name != target && n.ready && n.schedulable)
    {
        bail!(
            "{target} is the only node that can run pods, so the evicted pods would stay Pending: add a node or use --force"
        );
    }
    Ok(())
}

fn flags(t: &Target) -> String {
    let mut s = String::new();
    if let Some(c) = &t.cluster {
        s.push_str(&format!(" --cluster {c}"));
    }
    if let Some(c) = &t.kube_context {
        s.push_str(&format!(" --kube-context {c}"));
    }
    s
}

fn read_nodes(c: &Cluster) -> Result<Vec<NodeState>> {
    let r = kc(c, None, &["get", "nodes", "-o", "json"], None, 30)?;
    if r.code != 0 {
        return Err(kerr("reading the nodes", &r));
    }
    let v: Value = serde_json::from_str(&r.stdout)
        .map_err(|e| anyhow!("kubectl answered something that is not JSON: {e}"))?;
    Ok(parse_node_states(&v))
}

pub fn render_plan(c: &Cluster, label: &str, node: &str, args: &[String], undo: &str) -> String {
    let mut cmd = c.cmd.clone();
    cmd.extend(args.iter().cloned());
    format!(
        "Plan: drain {node} in {label}\n  {}\n  - {node} is cordoned: no new pods land on it\n  - its pods are evicted, respecting PodDisruptionBudgets; DaemonSet pods stay\n  - the emptyDir data of the evicted pods is deleted\n  - a pod without a controller is not deleted: it stops the drain\n  - undo the cordon with: {undo}\n",
        crate::gateway::kube::shell_join(&cmd)
    )
}

/// `drain` against an already selected cluster; returns what to print.
pub fn drain_on(c: &Cluster, label: &str, a: &DrainArgs) -> Result<String> {
    let args = drain_args(&a.node, a.timeout)?;
    check_drain(&read_nodes(c)?, &a.node, a.force)?;
    let undo = format!("fluxctl kube uncordon {}{}", a.node, flags(&a.target));
    let mut out = render_plan(c, label, &a.node, &args, &undo);
    if a.dry_run || !a.yes {
        out.push_str("\nthis was only the plan. Run the same command with --yes to do it\n");
        return Ok(out);
    }
    print!("{out}");
    let rest: Vec<&str> = args.iter().map(String::as_str).collect();
    let r = kc(c, None, &rest, None, u64::from(a.timeout) + 60)
        .map_err(|e| anyhow!("{e}\n{} may be left cordoned; undo with: {undo}", a.node))?;
    let both = format!("{}\n{}", r.stdout, r.stderr);
    let report = parse_drain_output(&both);
    if r.code == 0 {
        return Ok(format!(
            "\n{} drained ({} pod(s) evicted). It stays cordoned; when you are done: {undo}\n",
            a.node,
            report.evicted.len()
        ));
    }
    let mut msg = format!(
        "{} was not drained ({} pod(s) evicted before it stopped)",
        a.node,
        report.evicted.len()
    );
    for b in &report.blocked {
        msg.push_str(&format!("\n  blocked: {} {}", b.pod, b.reason));
    }
    let tail: Vec<&str> = both.lines().filter(|l| !l.trim().is_empty()).collect();
    for l in &tail[tail.len().saturating_sub(3)..] {
        msg.push_str(&format!("\n  kubectl: {}", l.trim()));
    }
    msg.push_str(&format!(
        "\nthe node may be left cordoned; undo with: {undo}"
    ));
    bail!(msg)
}

pub fn uncordon_on(c: &Cluster, a: &UncordonArgs) -> Result<String> {
    check_node(&a.node)?;
    if a.dry_run {
        let mut cmd = c.cmd.clone();
        cmd.extend(["uncordon".to_owned(), a.node.clone()]);
        return Ok(format!(
            "dry run, nothing changed: {}\n",
            crate::gateway::kube::shell_join(&cmd)
        ));
    }
    let r = kc(c, None, &["uncordon", &a.node], None, 30)?;
    if r.code != 0 {
        return Err(kerr("uncordon", &r));
    }
    Ok(format!("{}\n", r.stdout.trim()))
}

fn with_cluster<T>(
    t: &Target,
    runner: &dyn KubeRun,
    f: impl FnOnce(&Cluster, &str) -> Result<T>,
) -> Result<T> {
    let (sel, prefix) = selection(t)?;
    let label = match (&sel.cluster, &sel.kube_context) {
        (Some(c), _) => format!("cluster {c}"),
        (None, Some(c)) => format!("context {c}"),
        (None, None) => "kubectl's current context".into(),
    };
    f(&Cluster::new(prefix, runner), &label)
}

pub fn run_drain(a: DrainArgs) -> Result<()> {
    let out = with_cluster(&a.target, &SystemKubectl, |c, label| drain_on(c, label, &a))?;
    print!("{out}");
    Ok(())
}

pub fn run_uncordon(a: UncordonArgs) -> Result<()> {
    let out = with_cluster(&a.target, &SystemKubectl, |c, _| uncordon_on(c, &a))?;
    print!("{out}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::kube::RunOut;
    use std::cell::RefCell;
    use std::time::Duration;

    struct Fake {
        nodes: String,
        drain: RunOut,
        calls: RefCell<Vec<Vec<String>>>,
    }

    impl KubeRun for Fake {
        fn run(&self, argv: &[String], _: Option<&[u8]>, _: Duration) -> Result<RunOut, String> {
            self.calls.borrow_mut().push(argv.to_vec());
            Ok(if argv.iter().any(|a| a == "get") {
                RunOut {
                    code: 0,
                    stdout: self.nodes.clone(),
                    stderr: String::new(),
                }
            } else {
                self.drain.clone()
            })
        }
    }

    fn nodes(list: &[(&str, bool, bool)]) -> String {
        let items: Vec<Value> = list
            .iter()
            .map(|(n, ready, cordoned)| {
                serde_json::json!({"metadata": {"name": n}, "spec": {"unschedulable": cordoned},
                    "status": {"conditions": [{"type": "Ready", "status": if *ready {"True"} else {"False"}}]}})
            })
            .collect();
        serde_json::json!({ "items": items }).to_string()
    }

    fn fake(list: &[(&str, bool, bool)], code: i32, stdout: &str, stderr: &str) -> Fake {
        Fake {
            nodes: nodes(list),
            drain: RunOut {
                code,
                stdout: stdout.into(),
                stderr: stderr.into(),
            },
            calls: RefCell::new(vec![]),
        }
    }

    #[derive(clap::Parser)]
    struct W {
        #[command(flatten)]
        a: DrainArgs,
    }
    fn args(v: &[&str]) -> Result<DrainArgs, clap::Error> {
        use clap::Parser;
        W::try_parse_from(std::iter::once("drain").chain(v.iter().copied())).map(|w| w.a)
    }

    fn go(f: &Fake, v: &[&str]) -> Result<String> {
        let c = Cluster::new(vec!["kubectl".into()], f);
        drain_on(&c, "cluster dev", &args(v).unwrap())
    }

    const TWO: [(&str, bool, bool); 2] = [("a", true, false), ("b", true, false)];

    #[test]
    fn parsing() {
        let a = args(&["web-1", "--cluster", "dev"]).unwrap();
        assert!(!a.yes && !a.dry_run && !a.force);
        assert_eq!(a.timeout, 120);
        assert!(args(&[]).is_err());
        assert!(args(&["a", "--dry-run", "--yes"]).is_err());
    }

    #[test]
    fn argv_is_safe() {
        assert_eq!(
            drain_args("dev-a1", 120).unwrap().join(" "),
            "drain dev-a1 --ignore-daemonsets --delete-emptydir-data --timeout=120s --force=false"
        );
        for bad in ["", "A", "a b", "a;rm", "-a", "a-", "$(x)", "--all", "a..b"] {
            assert!(drain_args(bad, 60).is_err(), "{bad}");
        }
        assert!(drain_args("ip-10-0-0-1.ec2.internal", 60).is_ok());
        assert!(drain_args("a", 9).is_err());
        assert!(drain_args("a", 3601).is_err());
    }

    #[test]
    fn without_yes_only_reads() {
        for v in [&["a"][..], &["a", "--dry-run"]] {
            let f = fake(&TWO, 0, "", "");
            let out = go(&f, v).unwrap();
            assert!(out.contains("only the plan") && out.contains("emptyDir"));
            assert!(out.contains("fluxctl kube uncordon a"));
            assert_eq!(f.calls.borrow().len(), 1);
            assert!(f.calls.borrow()[0].contains(&"get".to_string()));
        }
    }

    #[test]
    fn refusals_run_no_drain() {
        for (list, node, needle) in [
            (&[("a", true, false)][..], "a", "only node"),
            (&[("a", true, false), ("b", false, false)], "a", "only node"),
            (&[("a", true, false), ("b", true, true)], "a", "only node"),
            (&TWO, "zzz", "no node named"),
        ] {
            let f = fake(list, 0, "", "");
            let e = go(&f, &[node, "--yes"]).unwrap_err().to_string();
            assert!(e.contains(needle), "{e}");
            assert_eq!(f.calls.borrow().len(), 1);
        }
        let f = fake(&[("a", true, false)], 0, "node/a drained\n", "");
        assert!(go(&f, &["a", "--yes", "--force"]).is_ok());
        assert!(f.calls.borrow()[1].contains(&"--force=false".to_string()));
    }

    #[test]
    fn a_taint_makes_a_node_unusable_as_a_target_for_evicted_pods() {
        let v = serde_json::json!({"items": [{"metadata": {"name": "s"},
            "spec": {"taints": [{"key": "k", "effect": "NoSchedule"}]}, "status": {}}]});
        assert!(!parse_node_states(&v)[0].schedulable);
    }

    #[test]
    fn success_and_failure_follow_the_exit_code() {
        let f = fake(
            &TWO,
            0,
            "evicting pod d/w\npod/w evicted\nnode/a drained\n",
            "",
        );
        assert!(
            go(&f, &["a", "--yes"])
                .unwrap()
                .contains("1 pod(s) evicted")
        );
        let f = fake(
            &TWO,
            1,
            "evicting pod db/pg-0\n",
            "error when evicting pods/\"pg-0\" -n \"db\" (will retry after 5s): Cannot evict pod as it would violate the pod's disruption budget.\nerror: unable to drain node \"a\"\n",
        );
        let e = go(&f, &["a", "--yes"]).unwrap_err().to_string();
        assert!(
            e.contains("blocked: db/pg-0") && e.contains("uncordon a"),
            "{e}"
        );
    }

    #[test]
    fn unmanaged_pods_are_reported() {
        let r = parse_drain_output(
            "error: unable to drain node \"a\" due to error: cannot delete Pods that declare no controller (use --force to override): default/bare, x/y, continuing command...\n",
        );
        let pods: Vec<_> = r.blocked.iter().map(|b| b.pod.as_str()).collect();
        assert_eq!(pods, ["default/bare", "x/y"]);
    }

    #[test]
    fn blocked_then_evicted() {
        let line = "error when evicting pods/\"pg-0\" -n \"db\": Cannot evict pod as it would violate the pod's disruption budget.";
        let out = format!("evicting pod db/pg-0\n{line}\npod/pg-0 evicted\n");
        assert!(parse_drain_output(&out).blocked.is_empty());
        // The same name in another namespace was evicted: that says nothing about db/pg-0.
        let out = format!("evicting pod db/pg-0\nevicting pod qa/pg-0\n{line}\npod/pg-0 evicted\n");
        assert_eq!(parse_drain_output(&out).blocked[0].pod, "db/pg-0");
    }

    #[test]
    fn uncordon_dry_run_runs_nothing() {
        let f = fake(&TWO, 0, "node/a uncordoned\n", "");
        let c = Cluster::new(vec!["kubectl".into()], &f);
        let mut a = UncordonArgs {
            node: "a".into(),
            target: Target {
                kube_context: None,
                cluster: None,
            },
            dry_run: true,
        };
        assert!(uncordon_on(&c, &a).unwrap().contains("kubectl uncordon a"));
        assert!(f.calls.borrow().is_empty());
        a.dry_run = false;
        assert!(uncordon_on(&c, &a).unwrap().contains("uncordoned"));
        a.node = "--all".into();
        assert!(uncordon_on(&c, &a).is_err());
        assert_eq!(f.calls.borrow().len(), 1);
    }
}
