//! Graceful node drain before stop, sleep and upgrade: pure script builders, output parsing and planning.
//! Nothing here runs a command; callers send the scripts through the same guest shell as the other kube ops.

use crate::kube_apple::model::name_ok;
use crate::kube_apple::script::K3S_BIN;
use crate::kube_upgrade::NodeInfo;
use anyhow::{Result, bail};

pub const MIN_TIMEOUT_SECS: u32 = 10;
pub const MAX_TIMEOUT_SECS: u32 = 3600;
/// Target name meaning "every node, one at a time".
pub const ALL_NODES: &str = "*";

fn op(name: &str, body: &str) -> String {
    format!(": fluxvm-op {name}; {body}")
}

/// `kubectl drain` for one node. Evictions respect PodDisruptionBudgets (no `--disable-eviction`), and unmanaged pods
/// are not deleted (`--force=false`), so a blocked pod fails the drain instead of being killed.
pub fn drain_script(node: &str, timeout_secs: u32) -> Result<String> {
    if !name_ok(node) {
        bail!("{node:?} is not a valid node name");
    }
    if !(MIN_TIMEOUT_SECS..=MAX_TIMEOUT_SECS).contains(&timeout_secs) {
        bail!("drain timeout must be {MIN_TIMEOUT_SECS}..={MAX_TIMEOUT_SECS} seconds, got {timeout_secs}");
    }
    Ok(op(
        "drain",
        &format!(
            "sudo -n {K3S_BIN} kubectl drain {node} --ignore-daemonsets --delete-emptydir-data --timeout={timeout_secs}s --force=false 2>&1"
        ),
    ))
}

pub fn uncordon_script(node: &str) -> Result<String> {
    if !name_ok(node) {
        bail!("{node:?} is not a valid node name");
    }
    Ok(op(
        "uncordon",
        &format!("sudo -n {K3S_BIN} kubectl uncordon {node}"),
    ))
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
    pub ok: bool,
}

const PDB_MSG: &str = "Cannot evict pod as it would violate the pod's disruption budget";

/// Reads `kubectl drain` output (stdout and stderr together). `ok` means kubectl said the node was drained and nothing
/// was blocked.
pub fn parse_drain_output(out: &str) -> DrainReport {
    let mut r = DrainReport::default();
    let mut last_pod: Option<String> = None;
    let mut drained = false;
    for line in out.lines().map(str::trim) {
        if let Some(p) = line.strip_prefix("evicting pod ") {
            last_pod = Some(p.trim().to_owned());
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
            let pod = pod_in_error(line).or_else(|| last_pod.clone()).unwrap_or_default();
            if !r.blocked.iter().any(|b| b.pod == pod) {
                r.blocked.push(Blocked {
                    pod,
                    reason: "would violate its PodDisruptionBudget".into(),
                });
            }
        } else if line.starts_with("node/") && line.ends_with(" drained") {
            drained = true;
        }
    }
    // A pod that was blocked and later evicted is no longer blocked.
    r.blocked
        .retain(|b| !r.evicted.iter().any(|e| b.pod == *e || b.pod.ends_with(&format!("/{e}"))));
    r.ok = drained && r.blocked.is_empty();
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
pub struct DrainPlan {
    /// Nodes to drain, one at a time, in this order: agents first, then servers, each by name.
    pub steps: Vec<String>,
}

/// Which nodes to drain and in what order. `target` is a node name or [`ALL_NODES`]. Refuses a step that would leave no
/// other Ready node to run the evicted pods, unless the caller passes `--force` (which skips planning entirely).
pub fn plan(nodes: &[NodeInfo], target: &str) -> Result<DrainPlan> {
    let mut steps: Vec<&NodeInfo> = if target == ALL_NODES {
        nodes.iter().collect()
    } else {
        if !name_ok(target) {
            bail!("{target:?} is not a valid node name");
        }
        match nodes.iter().find(|n| n.name == target) {
            Some(n) => vec![n],
            None => bail!("no node named {target} in the cluster"),
        }
    };
    steps.sort_by(|a, b| (a.server, &a.name).cmp(&(b.server, &b.name)));
    for n in &steps {
        let others = nodes.iter().any(|o| o.name != n.name && o.ready);
        if !others {
            bail!(
                "{} is the only node that can run pods: add a node or use --force",
                n.name
            );
        }
    }
    Ok(DrainPlan {
        steps: steps.iter().map(|n| n.name.clone()).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(name: &str, server: bool, ready: bool) -> NodeInfo {
        NodeInfo { name: name.into(), version: "v1".into(), server, ready }
    }

    #[test]
    fn script_shape() {
        let s = drain_script("dev-a1", 120).unwrap();
        assert!(s.starts_with(": fluxvm-op drain;"));
        assert!(s.contains("kubectl drain dev-a1 --ignore-daemonsets --delete-emptydir-data --timeout=120s --force=false"));
        assert!(!s.contains("disable-eviction"));
        assert!(uncordon_script("dev-a1").unwrap().contains("kubectl uncordon dev-a1"));
    }

    #[test]
    fn bad_name_rejected() {
        for bad in ["", "A", "a b", "a;rm", "-a", "a-", "$(x)", &"a".repeat(41)] {
            assert!(drain_script(bad, 60).is_err(), "{bad}");
            assert!(uncordon_script(bad).is_err(), "{bad}");
            assert!(plan(&[n("x", false, true), n("y", false, true)], bad).is_err());
        }
    }

    #[test]
    fn timeout_bounds() {
        assert!(drain_script("a", 9).is_err());
        assert!(drain_script("a", 10).is_ok());
        assert!(drain_script("a", 3600).is_ok());
        assert!(drain_script("a", 3601).is_err());
    }

    #[test]
    fn parses_evictions() {
        let out = "node/a cordoned\nevicting pod default/web-1\nevicting pod default/web-2\npod/web-1 evicted\npod/web-2 evicted\nnode/a drained\n";
        let r = parse_drain_output(out);
        assert_eq!(r.evicted, vec!["web-1", "web-2"]);
        assert!(r.blocked.is_empty());
        assert!(r.ok);
    }

    #[test]
    fn pdb_blocks() {
        let out = "evicting pod db/pg-0\nerror when evicting pods/\"pg-0\" -n \"db\" (will retry after 5s): Cannot evict pod as it would violate the pod's disruption budget.\nerror: unable to drain node \"a\" due to error: timed out\n";
        let r = parse_drain_output(out);
        assert!(!r.ok);
        assert_eq!(r.blocked.len(), 1);
        assert_eq!(r.blocked[0].pod, "db/pg-0");
        assert!(r.blocked[0].reason.contains("PodDisruptionBudget"));
    }

    #[test]
    fn blocked_then_evicted_is_ok() {
        let out = "evicting pod db/pg-0\nerror when evicting pods/\"pg-0\" -n \"db\": Cannot evict pod as it would violate the pod's disruption budget.\npod/pg-0 evicted\nnode/a drained\n";
        assert!(parse_drain_output(out).ok);
    }

    #[test]
    fn only_node_refused() {
        let e = plan(&[n("s1", true, true)], "s1").unwrap_err().to_string();
        assert!(e.contains("only node that can run pods"));
        assert!(e.contains("--force"));
        // the other node is not Ready: still the only one
        assert!(plan(&[n("s1", true, true), n("a1", false, false)], "s1").is_err());
        assert!(plan(&[n("s1", true, true), n("a1", false, true)], "s1").is_ok());
    }

    #[test]
    fn order_agents_before_servers() {
        let nodes = [n("s1", true, true), n("b", false, true), n("a", false, true), n("s0", true, true)];
        assert_eq!(plan(&nodes, ALL_NODES).unwrap().steps, vec!["a", "b", "s0", "s1"]);
        assert_eq!(plan(&nodes, "b").unwrap().steps, vec!["b"]);
        assert!(plan(&nodes, "nope").is_err());
    }
}
