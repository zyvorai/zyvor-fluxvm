// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl kube kairon auto`: install Kairon only when it makes sense, and say why when it does not. It looks first
//! (tools, cluster, existing release, node memory, chart registry), prints the decision and the install plan, and changes
//! the cluster only with `--yes`, through the same pinned and digest-verified install as `kube kairon install`. It is
//! safe to run again. Nothing calls it on its own: `kube up` and `kube cluster create` install no Kairon.

use super::exec::{Cmd, Runner};
use super::{Ctx, InstallArgs, collect, health, install, model, target};
use anyhow::{Context, Result, bail};
use serde_json::Value;

/// Below this much allocatable memory in the cluster the control plane would starve it.
pub const MIN_NODE_MEM_MIB: u64 = 3072;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Release {
    Absent,
    Healthy,
    Unhealthy,
}

#[derive(Debug, Clone)]
pub struct Facts {
    pub kubectl_present: bool,
    pub helm_present: bool,
    pub cluster_reachable: bool,
    pub release: Release,
    /// Allocatable memory of all nodes; `None` when the cluster did not say.
    pub node_mem_mib: Option<u64>,
    pub registry_reachable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Install,
    /// Already there and healthy.
    Nothing(String),
    Skip(String),
}

pub fn decide(f: &Facts, name: &str) -> Decision {
    let skip = |s: String| Decision::Skip(s);
    if !f.kubectl_present || !f.helm_present {
        let missing = match (f.kubectl_present, f.helm_present) {
            (false, false) => "kubectl and helm are",
            (false, true) => "kubectl is",
            _ => "helm is",
        };
        return skip(format!("{missing} not on PATH"));
    }
    if !f.cluster_reachable {
        return skip(format!(
            "the cluster does not answer (`fluxctl kube status --name {name}`)"
        ));
    }
    match f.release {
        Release::Healthy => {
            return Decision::Nothing("Kairon is already installed and healthy".into());
        }
        Release::Unhealthy => {
            return skip(format!(
                "Kairon is installed but not healthy; see `fluxctl kube kairon status --name {name}`"
            ));
        }
        Release::Absent => {}
    }
    if let Some(m) = f.node_mem_mib
        && m < MIN_NODE_MEM_MIB
    {
        return skip(format!(
            "the cluster has only {m} MiB of allocatable memory (Kairon needs a cluster with {MIN_NODE_MEM_MIB} MiB)"
        ));
    }
    if !f.registry_reachable {
        return skip("the chart registry ghcr.io is unreachable".into());
    }
    Decision::Install
}

/// A Kubernetes memory quantity as nodes report it, in MiB.
fn mib(q: &str) -> Option<u64> {
    for (suffix, per_mib) in [("Ki", 1024u64), ("Mi", 1), ("Gi", 0)] {
        if let Some(n) = q.strip_suffix(suffix) {
            let n: u64 = n.parse().ok()?;
            return Some(match per_mib {
                0 => n.saturating_mul(1024),
                d => n / d,
            });
        }
    }
    q.parse::<u64>().ok().map(|b| b / (1024 * 1024))
}

fn allocatable_mib(nodes_json: &str) -> Option<u64> {
    let v: Value = serde_json::from_str(nodes_json).ok()?;
    let items = v["items"].as_array().filter(|a| !a.is_empty())?;
    items
        .iter()
        .map(|n| n["status"]["allocatable"]["memory"].as_str().and_then(mib))
        .sum()
}

/// Reads only: nothing here changes the cluster or this machine.
fn probe(r: &dyn Runner, a: &InstallArgs) -> Result<Facts> {
    let mut f = Facts {
        kubectl_present: r.has("kubectl"),
        helm_present: r.has("helm"),
        cluster_reachable: false,
        release: Release::Absent,
        node_mem_mib: None,
        registry_reachable: false,
    };
    if !f.kubectl_present || !f.helm_present {
        return Ok(f);
    }
    let c = Ctx {
        r,
        t: target(&a.common)?,
    };
    let nodes = c.kubectl(&["get", "nodes", "-o", "json"])?;
    if !nodes.ok() {
        return Ok(f);
    }
    f.cluster_reachable = true;
    f.node_mem_mib = allocatable_mib(&nodes.stdout);
    // `list` succeeds with an empty list when there is no release, so a failure is a real failure, not "absent".
    let list = c.helm(&["list", "-n", model::NAMESPACE, "--all", "-q"])?;
    if !list.ok() {
        bail!("could not list the Helm releases: {}", list.why());
    }
    if list.stdout.lines().any(|l| l.trim() == model::RELEASE) {
        f.release = if health::failed(&collect(&c)) {
            Release::Unhealthy
        } else {
            Release::Healthy
        };
        return Ok(f);
    }
    // Any HTTP answer (ghcr.io says 401 to this) means the registry can be reached.
    f.registry_reachable = r
        .run(&Cmd::new(
            "curl",
            [
                "-sS",
                "--proto",
                "=https",
                "--max-time",
                "10",
                "-o",
                "/dev/null",
                "https://ghcr.io/v2/",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        ))?
        .ok();
    Ok(f)
}

/// Exit code 0 when Kairon is (now) there or the plan was shown, 1 when it was skipped or is unhealthy.
pub(super) fn run(r: &dyn Runner, a: &InstallArgs, yes: bool) -> Result<i32> {
    let name = &a.common.name;
    match decide(&probe(r, a)?, name) {
        Decision::Nothing(why) => {
            println!("{why}; nothing to do.");
            Ok(0)
        }
        Decision::Skip(why) => {
            println!("Kairon not installed by this run: {why}. Nothing was changed.");
            Ok(1)
        }
        Decision::Install if a.dry_run || !yes => {
            println!("Kairon can be installed on cluster {name}.");
            let mut plan = a.clone();
            plan.dry_run = true;
            install(r, &plan, false)?;
            println!("\nthis was only the plan. Run the same command with --yes to do it");
            Ok(0)
        }
        Decision::Install => {
            let code = install(r, a, false).with_context(|| {
                format!(
                    "Kairon install failed; the cluster itself is unaffected. `fluxctl kube kairon status --name {name}` shows what is there, `fluxctl kube kairon uninstall --name {name}` removes it"
                )
            })?;
            Ok(code)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kube_kairon::exec::fake::Fake;

    fn facts() -> Facts {
        Facts {
            kubectl_present: true,
            helm_present: true,
            cluster_reachable: true,
            release: Release::Absent,
            node_mem_mib: Some(3900),
            registry_reachable: true,
        }
    }

    fn skipped(f: Facts, needle: &str) {
        match decide(&f, "dev") {
            Decision::Skip(r) => assert!(r.contains(needle), "{r}"),
            d => panic!("{d:?}"),
        }
    }

    #[test]
    fn decisions() {
        assert_eq!(decide(&facts(), "dev"), Decision::Install);
        skipped(
            Facts {
                helm_present: false,
                ..facts()
            },
            "helm is",
        );
        skipped(
            Facts {
                cluster_reachable: false,
                ..facts()
            },
            "does not answer",
        );
        skipped(
            Facts {
                release: Release::Unhealthy,
                ..facts()
            },
            "not healthy",
        );
        skipped(
            Facts {
                node_mem_mib: Some(2000),
                ..facts()
            },
            "2000 MiB",
        );
        skipped(
            Facts {
                registry_reachable: false,
                ..facts()
            },
            "ghcr.io",
        );
        assert_eq!(
            decide(
                &Facts {
                    node_mem_mib: None,
                    ..facts()
                },
                "dev"
            ),
            Decision::Install
        );
        assert!(matches!(
            decide(
                &Facts {
                    release: Release::Healthy,
                    ..facts()
                },
                "dev"
            ),
            Decision::Nothing(_)
        ));
    }

    #[test]
    fn memory_quantities() {
        assert_eq!(mib("4096000Ki"), Some(4000));
        assert_eq!(mib("4Gi"), Some(4096));
        assert_eq!(mib("512Mi"), Some(512));
        assert_eq!(mib("2097152"), Some(2));
        assert_eq!(mib("x"), None);
        let j = r#"{"items":[{"status":{"allocatable":{"memory":"2Gi"}}},{"status":{"allocatable":{"memory":"1Gi"}}}]}"#;
        assert_eq!(allocatable_mib(j), Some(3072));
        assert_eq!(allocatable_mib(r#"{"items":[]}"#), None);
    }

    fn args(kc: &std::path::Path) -> InstallArgs {
        let mut a = crate::kube_kairon::tests::args(false);
        a.common.kubeconfig = Some(kc.to_path_buf());
        a
    }

    fn changes(f: &Fake) -> Vec<String> {
        f.shown()
            .into_iter()
            .filter(|c| {
                [" apply ", " upgrade ", " label ", " delete ", "helm pull"]
                    .iter()
                    .any(|w| c.contains(w))
            })
            .collect()
    }

    #[test]
    fn without_yes_it_only_reads() {
        let kc = tempfile::NamedTempFile::new().unwrap();
        for (dry, yes) in [(false, false), (true, false)] {
            let f = Fake::default();
            f.rule("get nodes", 0, r#"{"items":[]}"#);
            let mut a = args(kc.path());
            a.dry_run = dry;
            assert_eq!(run(&f, &a, yes).unwrap(), 0);
            assert!(changes(&f).is_empty(), "{:?}", f.shown());
        }
    }

    #[test]
    fn a_digest_mismatch_fails_with_a_way_back_and_changes_nothing() {
        let kc = tempfile::NamedTempFile::new().unwrap();
        let f = Fake::default();
        f.rule("get nodes", 0, r#"{"items":[]}"#);
        f.rule("status kairon", 1, "");
        f.rule(
            "helm pull",
            0,
            "Digest: sha256:0000000000000000000000000000000000000000000000000000000000000000\n",
        );
        let e = run(&f, &args(kc.path()), true).unwrap_err();
        let e = format!("{e:#}");
        assert!(
            e.contains("not the pinned") && e.contains("kube kairon uninstall"),
            "{e}"
        );
        assert!(!f.shown().iter().any(|c| c.contains("upgrade --install")));
    }

    #[test]
    fn an_unreachable_registry_or_cluster_skips() {
        let kc = tempfile::NamedTempFile::new().unwrap();
        for rule in ["ghcr.io/v2", "get nodes"] {
            let f = Fake::default();
            f.rule(rule, 7, "");
            f.rule("get nodes", 0, r#"{"items":[]}"#);
            assert_eq!(run(&f, &args(kc.path()), true).unwrap(), 1);
            assert!(changes(&f).is_empty());
        }
    }

    #[test]
    fn an_existing_release_is_not_installed_over() {
        let kc = tempfile::NamedTempFile::new().unwrap();
        let f = Fake::default();
        f.rule("helm --kubeconfig", 0, "kairon\n");
        assert_eq!(run(&f, &args(kc.path()), true).unwrap(), 1);
        assert!(changes(&f).is_empty());
    }
}
