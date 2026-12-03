// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl kube connect`: one command that checks every way of reaching the cluster from this Mac and lists what is
//! missing, in the order to do it. The plan is pure (`plan`); `collect` only calls probes through [`Probe`]. Nothing here
//! runs a command that asks for a password: sudo steps are only named, and sort last.

use crate::{
    kube_host::{self, KubeOptions},
    kube_route,
    run::VmApi,
};
use anyhow::Result;
use serde::Serialize;
use serde_json::{Value, json};

/// The command that makes `*.cluster.local` names resolve on this Mac. It shows its plan; `--yes` runs it and asks for a
/// password.
pub const RESOLVER_FIX: &str = "fluxctl kube resolver install";

/// Which ways in work. `None` means "not applicable or not known": no step is planned for it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Paths {
    pub kubeconfig_written: bool,
    pub context_merged: bool,
    pub api_forward_up: bool,
    pub routes_ok: Option<bool>,
    pub localhost_names_ok: bool,
    pub resolver_ok: Option<bool>,
    pub lan_published: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    pub name: String,
    pub paths: Paths,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Step {
    pub id: String,
    pub what: String,
    pub why: String,
    /// The exact command to run.
    pub run: Option<String>,
    pub needs_sudo: bool,
}

/// The existing probes, behind one trait so tests can use a fake.
pub trait Probe {
    fn kubeconfig_written(&self) -> bool;
    fn context_merged(&self) -> bool;
    /// TCP connect to the forwarded API port on 127.0.0.1.
    fn api_forward_up(&self) -> bool;
    fn routes_ok(&self) -> Option<bool>;
    /// TCP connect to 127.0.0.1:80 (the name listener).
    fn localhost_names_ok(&self) -> bool;
    fn resolver_ok(&self) -> Option<bool>;
    fn lan_published(&self) -> Option<bool>;
}

pub fn collect<P: Probe>(name: &str, p: &P) -> Facts {
    Facts {
        name: name.to_owned(),
        paths: Paths {
            kubeconfig_written: p.kubeconfig_written(),
            context_merged: p.context_merged(),
            api_forward_up: p.api_forward_up(),
            routes_ok: p.routes_ok(),
            localhost_names_ok: p.localhost_names_ok(),
            resolver_ok: p.resolver_ok(),
            lan_published: p.lan_published(),
        },
    }
}

fn step(id: &str, what: &str, why: &str, run: String, needs_sudo: bool) -> Step {
    Step {
        id: id.into(),
        what: what.into(),
        why: why.into(),
        run: Some(run),
        needs_sudo,
    }
}

/// Only what is missing. Order: kubeconfig, merge, forward, names, LAN, then the steps that ask for a password.
pub fn plan(f: &Facts) -> Vec<Step> {
    let n = &f.name;
    let p = &f.paths;
    let mut v = vec![];
    if !p.kubeconfig_written {
        v.push(step(
            "kubeconfig",
            "write the cluster's kubeconfig",
            "kubectl has no file to read yet",
            format!("fluxctl kube up --name {n}"),
            false,
        ));
    }
    if !p.context_merged {
        v.push(step(
            "context",
            "add the cluster to ~/.kube/config",
            "plain kubectl, helm and k9s will not see it",
            format!("fluxctl kube use --name {n}"),
            false,
        ));
    }
    if !p.api_forward_up {
        v.push(step(
            "api-forward",
            "start the API forward on 127.0.0.1",
            "nothing answers on the API port, so kubectl cannot connect",
            format!("fluxctl kube up --name {n}"),
            false,
        ));
    }
    if !p.localhost_names_ok {
        v.push(step(
            "names",
            "serve http://<service>.localhost on port 80",
            "nothing listens on 127.0.0.1:80 (names work on this Mac only)",
            format!("fluxctl kube supervise --name {n}"),
            false,
        ));
    }
    if p.lan_published == Some(false) {
        v.push(step(
            "lan",
            "open a service to your LAN",
            "forwards bind 127.0.0.1, so other computers cannot reach them",
            format!("fluxctl kube share SERVICE --name {n}"),
            false,
        ));
    }
    if p.routes_ok == Some(false) {
        v.push(step(
            "routes",
            "route pod and Service addresses through the VM",
            "10.42.0.0/16 and 10.43.0.0/16 are not routed from this Mac",
            format!("fluxctl kube route --install --name {n}"),
            true,
        ));
    }
    if p.resolver_ok == Some(false) {
        v.push(step(
            "resolver",
            "set up the cluster.local resolver (shows its plan; add --yes to do it)",
            "the resolver files on this Mac are incomplete",
            format!("{RESOLVER_FIX} --name {n}"),
            true,
        ));
    }
    // Stable: sudo steps last, the rest keep their order.
    v.sort_by_key(|s| s.needs_sudo);
    v
}

pub fn render(steps: &[Step]) -> String {
    if steps.is_empty() {
        return "all paths work\n".into();
    }
    let mut s = String::from("Not working yet:\n");
    for st in steps {
        s.push_str(&format!("\n- {} ({})\n", st.what, st.why));
        if let Some(r) = &st.run {
            s.push_str(&format!("    {r}\n"));
        }
        if st.needs_sudo {
            s.push_str("    (asks for your password)\n");
        }
    }
    s
}

pub fn to_json(f: &Facts, steps: &[Step]) -> Value {
    let p = &f.paths;
    json!({
        "name": f.name,
        "ok": steps.is_empty(),
        "paths": {
            "kubeconfig_written": p.kubeconfig_written,
            "context_merged": p.context_merged,
            "api_forward_up": p.api_forward_up,
            "routes_ok": p.routes_ok,
            "localhost_names_ok": p.localhost_names_ok,
            "resolver_ok": p.resolver_ok,
            "lan_published": p.lan_published,
        },
        "steps": steps,
    })
}

/// The real probes. Routes are looked up once (async) and held here.
pub struct HostProbe {
    pub o: KubeOptions,
    pub routes: Option<bool>,
    pub lan: Option<bool>,
}

fn tcp_up(port: u16) -> bool {
    kube_host::api_answers(port)
}

impl Probe for HostProbe {
    fn kubeconfig_written(&self) -> bool {
        kube_host::home_kube(&self.o)
            .map(|p| p.exists())
            .unwrap_or(false)
    }
    fn context_merged(&self) -> bool {
        let Ok(home) = std::env::var("HOME") else {
            return false;
        };
        std::fs::read_to_string(std::path::Path::new(&home).join(".kube").join("config"))
            .map(|t| {
                t.lines()
                    .any(|l| l.trim() == format!("name: {}", self.o.name))
            })
            .unwrap_or(false)
    }
    fn api_forward_up(&self) -> bool {
        tcp_up(self.o.api_port)
    }
    fn routes_ok(&self) -> Option<bool> {
        self.routes
    }
    fn localhost_names_ok(&self) -> bool {
        tcp_up(80)
    }
    fn resolver_ok(&self) -> Option<bool> {
        // The resolver is opt-in: a Mac without it is not "missing" anything, one with half of it is.
        let dir = std::path::Path::new(crate::kube_resolver::RESOLVER_DIR);
        let files = crate::kube_resolver::read_files(dir).ok()?;
        let st = crate::kube_resolver::status(&files, None);
        (!files.is_empty() && !st.foreign_file).then_some(st.installed)
    }
    fn lan_published(&self) -> Option<bool> {
        self.lan
    }
}

/// `fluxctl kube connect [--json] [--lan]`: prints the plan; never runs a command. Exits 1 when something is missing.
pub async fn run<A: VmApi>(api: &A, o: &KubeOptions, json: bool, lan: bool) -> Result<()> {
    let probe = HostProbe {
        routes: kube_route::routes_current(api, o).await,
        lan: lan.then_some(false), // no probe for "published to the LAN": --lan always names the step
        o: o.clone(),
    };
    let f = collect(&o.name, &probe);
    let steps = plan(&f);
    if json {
        println!("{}", serde_json::to_string_pretty(&to_json(&f, &steps))?);
    } else {
        print!("{}", render(&steps));
    }
    if !steps.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> Facts {
        Facts {
            name: "dev".into(),
            paths: Paths {
                kubeconfig_written: true,
                context_merged: true,
                api_forward_up: true,
                routes_ok: Some(true),
                localhost_names_ok: true,
                resolver_ok: Some(true),
                lan_published: None,
            },
        }
    }

    struct Fake(Paths);
    impl Probe for Fake {
        fn kubeconfig_written(&self) -> bool {
            self.0.kubeconfig_written
        }
        fn context_merged(&self) -> bool {
            self.0.context_merged
        }
        fn api_forward_up(&self) -> bool {
            self.0.api_forward_up
        }
        fn routes_ok(&self) -> Option<bool> {
            self.0.routes_ok
        }
        fn localhost_names_ok(&self) -> bool {
            self.0.localhost_names_ok
        }
        fn resolver_ok(&self) -> Option<bool> {
            self.0.resolver_ok
        }
        fn lan_published(&self) -> Option<bool> {
            self.0.lan_published
        }
    }

    #[test]
    fn nothing_missing_means_all_paths_work() {
        let steps = plan(&good());
        assert!(steps.is_empty());
        assert_eq!(render(&steps), "all paths work\n");
    }

    #[test]
    fn missing_routes_is_a_sudo_route_install() {
        let mut f = good();
        f.paths.routes_ok = Some(false);
        let s = plan(&f);
        assert_eq!(s.len(), 1);
        assert_eq!(
            s[0].run.as_deref(),
            Some("fluxctl kube route --install --name dev")
        );
        assert!(s[0].needs_sudo);
        assert!(render(&s).contains("asks for your password"));
    }

    #[test]
    fn missing_resolver_is_a_step_and_unknown_is_not() {
        let mut f = good();
        f.paths.resolver_ok = None;
        assert!(plan(&f).is_empty());
        f.paths.resolver_ok = Some(false);
        let s = plan(&f);
        assert_eq!(s[0].id, "resolver");
        assert!(s[0].needs_sudo);
    }

    #[test]
    fn kubeconfig_first_sudo_last() {
        let f = collect(
            "dev",
            &Fake(Paths {
                lan_published: Some(false),
                routes_ok: Some(false),
                resolver_ok: Some(false),
                ..Paths::default()
            }),
        );
        let ids: Vec<_> = plan(&f).into_iter().map(|s| s.id).collect();
        assert_eq!(
            ids,
            [
                "kubeconfig",
                "context",
                "api-forward",
                "names",
                "lan",
                "routes",
                "resolver"
            ]
        );
    }

    #[test]
    fn json_shape_is_stable() {
        let mut f = good();
        f.paths.routes_ok = Some(false);
        let v = to_json(&f, &plan(&f));
        assert_eq!(v["ok"], false);
        assert_eq!(v["name"], "dev");
        assert_eq!(v["paths"]["routes_ok"], false);
        assert!(v["paths"]["lan_published"].is_null());
        let s = &v["steps"][0];
        for k in ["id", "what", "why", "run", "needs_sudo"] {
            assert!(s.get(k).is_some(), "{k}");
        }
        assert_eq!(s["needs_sudo"], true);
    }
}
