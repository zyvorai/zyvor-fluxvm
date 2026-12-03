// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Kairon as the default control plane: after `kube up` / `kube cluster create`, run the existing install step without ever
//! failing the create. The decision is pure ([`decide`]); [`run_after_create`] is a thin, non-fatal wrapper around an [`Installer`].

use super::model::Profile;
use anyhow::Result;
use serde_json::{Value, json};

/// Below this much free memory the control plane would starve the cluster, so Kairon is skipped.
pub const MIN_FREE_MEM_MIB: u64 = 3072;

#[derive(Debug, Clone)]
pub struct AutoInputs {
    pub no_kairon_flag: bool,
    /// `FLUXVM_KAIRON=0|1`; `None` when unset or unparsable.
    pub env_override: Option<bool>,
    pub offline: bool,
    pub helm_present: bool,
    pub kubectl_present: bool,
    pub registry_reachable: bool,
    pub already_deployed_and_healthy: bool,
    pub free_mem_mib: Option<u64>,
    pub profile: Profile,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoPlan {
    Install { profile: Profile },
    Skip { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutoOutcome {
    Installed,
    Skipped(String),
    Failed(String),
}

/// Parse `FLUXVM_KAIRON` (`0|1|false|true|off|on|no|yes`).
pub fn parse_env(v: Option<&str>) -> Option<bool> {
    match v?.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" => Some(true),
        "0" | "false" | "off" | "no" => Some(false),
        _ => None,
    }
}

fn retry(name: &str) -> String {
    format!("fluxctl kube kairon install --name {name}")
}

/// Pure decision. Precedence: `--no-kairon` beats `FLUXVM_KAIRON` beats default-on; then environment checks.
pub fn decide(i: &AutoInputs, name: &str) -> AutoPlan {
    let skip = |reason: String| AutoPlan::Skip { reason };
    if i.no_kairon_flag {
        return skip(format!("Kairon skipped (--no-kairon). Install later with `{}`.", retry(name)));
    }
    if i.env_override == Some(false) {
        return skip(format!("Kairon skipped (FLUXVM_KAIRON=0). Install later with `{}`.", retry(name)));
    }
    if i.already_deployed_and_healthy {
        return skip("Kairon is already installed and healthy; nothing to do.".into());
    }
    if i.offline {
        return skip(format!("Kairon skipped: offline mode. When online, run `{}`.", retry(name)));
    }
    if !i.kubectl_present || !i.helm_present {
        let missing = match (i.kubectl_present, i.helm_present) {
            (false, false) => "kubectl and helm are",
            (false, true) => "kubectl is",
            _ => "helm is",
        };
        return skip(format!("Kairon skipped: {missing} not on PATH. Install it, then run `{}`.", retry(name)));
    }
    if let Some(m) = i.free_mem_mib {
        if m < MIN_FREE_MEM_MIB {
            return skip(format!(
                "Warning: Kairon skipped: only {m} MiB free memory (need {MIN_FREE_MEM_MIB} MiB). Free some memory, then run `{}`.",
                retry(name)
            ));
        }
    }
    if !i.registry_reachable {
        return skip(format!("Kairon skipped: the chart registry is unreachable. Retry with `{}`.", retry(name)));
    }
    AutoPlan::Install { profile: i.profile }
}

/// The side-effecting half, injected so tests need no cluster.
pub trait Installer {
    fn install(&self, profile: Profile) -> Result<()>;
    fn registry_reachable(&self) -> bool;
    /// Idempotence probe: Kairon already deployed and healthy on this cluster.
    fn deployed_and_healthy(&self) -> bool {
        false
    }
}

/// Run the Kairon step after a create. Never returns an error; install failure becomes `Failed` with a retry hint.
/// `i.registry_reachable` and `i.already_deployed_and_healthy` are filled from the installer here.
pub fn run_after_create(inst: &dyn Installer, name: &str, mut i: AutoInputs) -> AutoOutcome {
    i.already_deployed_and_healthy = i.already_deployed_and_healthy || inst.deployed_and_healthy();
    // Only probe the network when it could matter.
    i.registry_reachable = if i.offline || i.no_kairon_flag { true } else { inst.registry_reachable() };
    match decide(&i, name) {
        AutoPlan::Skip { reason } => AutoOutcome::Skipped(reason),
        AutoPlan::Install { profile } => match inst.install(profile) {
            Ok(()) => AutoOutcome::Installed,
            Err(e) => {
                let first = format!("{e:#}").lines().next().unwrap_or("unknown error").to_string();
                AutoOutcome::Failed(format!("Kairon install failed ({first}). The cluster is fine; retry with `{}`.", retry(name)))
            }
        },
    }
}

pub fn outcome_json(o: &AutoOutcome) -> Value {
    match o {
        AutoOutcome::Installed => json!({"kairon": "installed", "detail": Value::Null}),
        AutoOutcome::Skipped(r) => json!({"kairon": "skipped", "detail": r}),
        AutoOutcome::Failed(m) => json!({"kairon": "failed", "detail": m}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct Fake {
        fail: bool,
        reg: bool,
        deployed: bool,
        calls: Cell<u32>,
    }
    impl Fake {
        fn new() -> Self {
            Fake { fail: false, reg: true, deployed: false, calls: Cell::new(0) }
        }
    }
    impl Installer for Fake {
        fn install(&self, _p: Profile) -> Result<()> {
            self.calls.set(self.calls.get() + 1);
            if self.fail { anyhow::bail!("helm exploded\nsecond line") } else { Ok(()) }
        }
        fn registry_reachable(&self) -> bool {
            self.reg
        }
        fn deployed_and_healthy(&self) -> bool {
            self.deployed
        }
    }

    fn inputs() -> AutoInputs {
        AutoInputs {
            no_kairon_flag: false,
            env_override: None,
            offline: false,
            helm_present: true,
            kubectl_present: true,
            registry_reachable: true,
            already_deployed_and_healthy: false,
            free_mem_mib: Some(8192),
            profile: Profile::Evaluation,
        }
    }
    fn is_skip(p: &AutoPlan) -> bool {
        matches!(p, AutoPlan::Skip { .. })
    }
    fn reason(p: AutoPlan) -> String {
        match p {
            AutoPlan::Skip { reason } => reason,
            other => panic!("expected skip, got {other:?}"),
        }
    }

    #[test]
    fn default_installs() {
        assert_eq!(decide(&inputs(), "c"), AutoPlan::Install { profile: Profile::Evaluation });
    }
    #[test]
    fn flag_beats_env() {
        let mut i = inputs();
        i.no_kairon_flag = true;
        i.env_override = Some(true);
        assert!(is_skip(&decide(&i, "c")));
    }
    #[test]
    fn env_off_skips_and_on_installs() {
        let mut i = inputs();
        i.env_override = Some(false);
        assert!(is_skip(&decide(&i, "c")));
        i.env_override = Some(true);
        assert!(!is_skip(&decide(&i, "c")));
    }
    #[test]
    fn env_parse() {
        assert_eq!(parse_env(Some("0")), Some(false));
        assert_eq!(parse_env(Some("1")), Some(true));
        assert_eq!(parse_env(Some("x")), None);
        assert_eq!(parse_env(None), None);
    }
    #[test]
    fn offline_skips() {
        let mut i = inputs();
        i.offline = true;
        assert!(reason(decide(&i, "dev")).contains("fluxctl kube kairon install --name dev"));
    }
    #[test]
    fn missing_helm_skips() {
        let mut i = inputs();
        i.helm_present = false;
        let r = reason(decide(&i, "dev"));
        assert!(r.contains("helm") && r.contains("--name dev"));
    }
    #[test]
    fn low_memory_skips_with_warning() {
        let mut i = inputs();
        i.free_mem_mib = Some(2048);
        let r = reason(decide(&i, "dev"));
        assert!(r.contains("Warning") && r.contains("2048") && r.contains("--name dev"));
        i.free_mem_mib = None; // unknown memory does not block
        assert!(!is_skip(&decide(&i, "dev")));
    }
    #[test]
    fn registry_unreachable_skips() {
        let mut i = inputs();
        i.registry_reachable = false;
        assert!(is_skip(&decide(&i, "dev")));
    }
    #[test]
    fn already_deployed_skips_without_install() {
        let mut f = Fake::new();
        f.deployed = true;
        let o = run_after_create(&f, "dev", inputs());
        assert!(matches!(o, AutoOutcome::Skipped(_)));
        assert_eq!(f.calls.get(), 0);
    }
    #[test]
    fn install_failure_is_failed_not_err() {
        let mut f = Fake::new();
        f.fail = true;
        match run_after_create(&f, "dev", inputs()) {
            AutoOutcome::Failed(m) => {
                assert!(m.contains("helm exploded") && !m.contains("second line"));
                assert!(m.contains("fluxctl kube kairon install --name dev"));
            }
            o => panic!("{o:?}"),
        }
    }
    #[test]
    fn success_is_installed() {
        let f = Fake::new();
        assert_eq!(run_after_create(&f, "dev", inputs()), AutoOutcome::Installed);
        assert_eq!(f.calls.get(), 1);
    }
    #[test]
    fn json_shape() {
        assert_eq!(outcome_json(&AutoOutcome::Installed)["kairon"], "installed");
        assert_eq!(outcome_json(&AutoOutcome::Skipped("r".into()))["detail"], "r");
        assert_eq!(outcome_json(&AutoOutcome::Failed("m".into()))["kairon"], "failed");
    }
}
