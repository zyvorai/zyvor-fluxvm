// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Watching native containers: the exit status on the record, and the restart cap and health check, which a transient
//! systemd unit cannot express.
//!
//! A plain `restart` policy under systemd stays systemd's (`Restart=`). With `max_restarts` or a `healthcheck`, and for
//! any restart policy without systemd, the unit (or launcher) runs once and this supervisor starts it again, with the
//! same decisions vz sandboxes use (`fluxvm_oci_init::supervise`). It acts only on records that say `running`: a stop
//! or a delete ends the supervision.

use crate::VmManager;
use crate::container_sandbox::{self as ctr, ContainerMarker};
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use fluxvm_core::model::{VmRecord, VmStatus};
use fluxvm_ctr::render::{self, Manager};
use fluxvm_ctr::spec::ContainerSpec;
use fluxvm_guest_protocol::AgentResponse;
use fluxvm_oci_init::supervise::{self, HealthCheck, HealthEvent, HealthState, RestartPolicy};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// The exit code of a container whose record is `stopped`.
pub const EXIT_CODE_LABEL: &str = "fluxvm.runtime.exit_code";
const STATE_FILE: &str = "supervise.json";
const TICK: Duration = Duration::from_millis(500);

/// What the daemon, rather than systemd, does for a container. Kept in its marker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Supervision {
    pub restart: RestartPolicy,
    pub max_restarts: Option<u32>,
    pub healthcheck: Option<HealthCheck>,
}

/// `None` when nothing has to be done by the daemon.
pub fn supervision(
    oci: &crate::oci_sandbox::OciSandboxSpec,
    manager: Manager,
) -> Option<Supervision> {
    let needed = oci.healthcheck.is_some()
        || oci.max_restarts.is_some()
        || (manager == Manager::Direct && oci.restart != RestartPolicy::No);
    needed.then(|| Supervision {
        restart: oci.restart,
        max_restarts: oci.max_restarts,
        healthcheck: oci.healthcheck.clone(),
    })
}

/// Since the last start someone asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunState {
    pub restarts: u32,
    /// `healthy` / `unhealthy` once the health check has decided.
    pub health: Option<String>,
    /// Stopped for failing its health check, so it is started again even if it exited with code 0.
    pub unhealthy: bool,
    pub restart_at: Option<DateTime<Utc>>,
}

pub fn load_state(dir: &Path) -> RunState {
    std::fs::read(dir.join(STATE_FILE))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_state(dir: &Path, s: &RunState) -> Result<()> {
    let tmp = dir.join(format!("{STATE_FILE}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec(s)?).context("writing the supervision state")?;
    std::fs::rename(&tmp, dir.join(STATE_FILE)).context("writing the supervision state")
}

/// Forget the previous run: a start someone asked for counts restarts from zero.
pub(crate) fn reset(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(STATE_FILE));
    probes().retain(|_, p| p.dir != dir);
}

/// How long to wait before starting an exited container again, or `None` to leave it exited.
pub fn next_restart(s: &Supervision, run: &RunState, exit_code: i32) -> Option<Duration> {
    supervise::restart_delay(
        s.restart,
        s.max_restarts,
        run.restarts,
        exit_code,
        run.unhealthy,
    )
}

/// One container's health check in progress. In memory only: a restarted daemon starts counting failures again.
struct Probe {
    dir: std::path::PathBuf,
    /// The container's PID 1: a new one is a new run.
    pid: i32,
    since: Instant,
    next: Instant,
    in_flight: bool,
    result: Option<bool>,
    health: HealthState,
}

fn probes() -> std::sync::MutexGuard<'static, HashMap<Uuid, Probe>> {
    static PROBES: std::sync::LazyLock<Mutex<HashMap<Uuid, Probe>>> =
        std::sync::LazyLock::new(Mutex::default);
    PROBES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether the launcher (or its unit, which may be between two systemd restarts) is still there. While it is, the exit
/// code may not be written yet and the container is not finished.
async fn launcher_alive(spec: &ContainerSpec, manager: Manager) -> bool {
    match manager {
        Manager::Direct => std::fs::read_to_string(spec.state_dir.join("helper.pid"))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .and_then(|pid| std::fs::read(format!("/proc/{pid}/cmdline")).ok())
            // A zombie has an empty command line, and a reused pid another one.
            .is_some_and(|c| String::from_utf8_lossy(&c).contains(&render::spec_path(spec))),
        Manager::SystemdSystem | Manager::SystemdUser => {
            let mut cmd = tokio::process::Command::new("systemctl");
            if manager == Manager::SystemdUser {
                cmd.arg("--user");
            }
            cmd.arg("is-active").arg(spec.unit_name());
            cmd.output().await.is_ok_and(|o| {
                matches!(
                    String::from_utf8_lossy(&o.stdout).trim(),
                    "active" | "activating" | "deactivating" | "reloading"
                )
            })
        }
    }
}

impl VmManager {
    /// Runs [`Self::supervise_containers`] for as long as the daemon does.
    pub(crate) fn start_container_supervisor(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(TICK);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                me.supervise_containers().await;
            }
        });
    }

    /// One pass over the running containers: record the ones that exited, restart those that should be, run the due
    /// health checks.
    pub async fn supervise_containers(self: &Arc<Self>) {
        for vm in self.store.list().await {
            if vm.status != VmStatus::Running {
                continue;
            }
            let Ok(Some(m)) = ctr::load(&vm) else {
                continue;
            };
            if let Err(e) = self.supervise_container(&vm, &m).await {
                tracing::warn!(vm = %vm.id, error = %format!("{e:#}"), "supervising the container");
            }
        }
    }

    async fn supervise_container(
        self: &Arc<Self>,
        vm: &VmRecord,
        m: &ContainerMarker,
    ) -> Result<()> {
        let dir = &m.spec.state_dir;
        let st = ctr::state_of(dir);
        if st.running {
            if let (Some(s), Some(pid)) = (&m.supervision, st.pid) {
                self.check_health(vm, m, s, pid).await?;
            }
            return Ok(());
        }
        if launcher_alive(&m.spec, m.manager).await
            || crate::vm_lock::is_held(&self.cfg.state_dir, vm.id)?
        {
            return Ok(());
        }
        let _lock = self.lock_vm(vm.id).await?;
        // A stop, start or delete may have got in first.
        let mut vm = self.get(vm.id).await?;
        let st = ctr::state_of(dir);
        if vm.status != VmStatus::Running || st.running || launcher_alive(&m.spec, m.manager).await
        {
            return Ok(());
        }
        let code = st.exit_code.unwrap_or(crate::oci_sandbox::KILLED_EXIT_CODE);
        let mut run = load_state(dir);
        let expired = vm.expires_at.is_some_and(|t| t <= Utc::now());
        if let Some(delay) = m
            .supervision
            .as_ref()
            .and_then(|s| next_restart(s, &run, code))
            .filter(|_| !expired)
        {
            let Some(at) = run.restart_at else {
                run.restart_at = Some(Utc::now() + delay);
                return save_state(dir, &run);
            };
            if Utc::now() < at {
                return Ok(());
            }
            run = RunState {
                restarts: run.restarts + 1,
                ..Default::default()
            };
            save_state(dir, &run)?;
            tracing::info!(vm = %vm.id, restarts = run.restarts, exit_code = code, "restarting the container");
            // A failure leaves the record running: the next pass counts another restart or gives up.
            return self.relaunch_container(&vm, m).await;
        }
        if st.exit_code.is_none() {
            std::fs::write(dir.join("exit"), code.to_string())
                .context("recording the exit code")?;
        }
        ctr::teardown(&m.spec, m.manager).await;
        vm.status = VmStatus::Stopped;
        vm.labels.insert(EXIT_CODE_LABEL.into(), code.to_string());
        probes().remove(&vm.id);
        self.store.update(vm.clone()).await?;
        let id = vm.id.to_string();
        crate::audit_event("vm.exit", &[("vm_id", &id), ("code", &code.to_string())]);
        Ok(())
    }

    /// Take the last check's result, and start the next one when it is due. The check runs on its own task: a slow one
    /// must not hold up other containers, or a stop.
    async fn check_health(
        self: &Arc<Self>,
        vm: &VmRecord,
        m: &ContainerMarker,
        s: &Supervision,
        pid: i32,
    ) -> Result<()> {
        let Some(hc) = &s.healthcheck else {
            return Ok(());
        };
        let interval = Duration::from_secs(hc.interval_seconds);
        let (event, due) = {
            let mut all = probes();
            let now = Instant::now();
            let fresh = || Probe {
                dir: m.spec.state_dir.clone(),
                pid,
                since: now,
                next: now + interval,
                in_flight: false,
                result: None,
                health: HealthState::default(),
            };
            let p = all.entry(vm.id).or_insert_with(fresh);
            if p.pid != pid {
                *p = fresh();
            }
            let event = match p.result.take() {
                Some(ok) => {
                    p.in_flight = false;
                    let counts = p.since.elapsed().as_secs() >= hc.start_period_seconds;
                    p.health.record(ok, counts, hc.retries)
                }
                None => HealthEvent::Unchanged,
            };
            let due = !p.in_flight && now >= p.next;
            if due {
                p.in_flight = true;
                p.next = now + interval;
            }
            (event, due)
        };
        if due {
            let (me, vm, m, hc) = (self.clone(), vm.clone(), m.clone(), hc.clone());
            tokio::spawn(async move {
                let ok = matches!(
                    me.container_exec(&vm, &m, hc.command, Some(hc.timeout_seconds))
                        .await,
                    Ok(AgentResponse::Exec { exit_code: 0, .. })
                );
                if let Some(p) = probes().get_mut(&vm.id).filter(|p| p.pid == pid) {
                    p.result = Some(ok);
                }
            });
        }
        if event == HealthEvent::Unchanged {
            return Ok(());
        }
        let _lock = self.lock_vm(vm.id).await?;
        if self.get(vm.id).await?.status != VmStatus::Running {
            return Ok(());
        }
        let mut run = load_state(&m.spec.state_dir);
        let healthy = event == HealthEvent::Healthy;
        run.health = Some(if healthy { "healthy" } else { "unhealthy" }.into());
        // As on vz: an unhealthy process is stopped only when the restart policy will start another one.
        let restart = !healthy
            && supervise::restart_delay(s.restart, s.max_restarts, run.restarts, 0, true).is_some();
        run.unhealthy = restart;
        save_state(&m.spec.state_dir, &run)?;
        if restart {
            ctr::teardown(&m.spec, m.manager).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oci(v: serde_json::Value) -> crate::oci_sandbox::OciSandboxSpec {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn systemd_keeps_a_plain_restart_policy_and_the_daemon_does_the_rest() {
        let plain = oci(serde_json::json!({"image": "a", "restart": "always"}));
        assert_eq!(supervision(&plain, Manager::SystemdSystem), None);
        assert!(supervision(&plain, Manager::Direct).is_some());
        let once = oci(serde_json::json!({"image": "a"}));
        assert_eq!(supervision(&once, Manager::Direct), None);
        for v in [
            serde_json::json!({"image": "a", "restart": "on-failure", "max_restarts": 2}),
            serde_json::json!({"image": "a", "healthcheck": {"command": ["true"]}}),
        ] {
            assert!(supervision(&oci(v), Manager::SystemdSystem).is_some());
        }
    }

    #[test]
    fn the_cap_and_an_unhealthy_stop_decide_the_next_restart() {
        let s = Supervision {
            restart: RestartPolicy::OnFailure,
            max_restarts: Some(2),
            healthcheck: None,
        };
        let mut run = RunState::default();
        assert!(next_restart(&s, &run, 1).is_some());
        assert!(next_restart(&s, &run, 0).is_none());
        run.unhealthy = true;
        assert!(next_restart(&s, &run, 0).is_some());
        run.restarts = 2;
        assert!(next_restart(&s, &run, 1).is_none());
    }

    #[test]
    fn the_run_state_is_kept_and_reset() {
        let d = tempfile::tempdir().unwrap();
        let run = RunState {
            restarts: 3,
            health: Some("healthy".into()),
            ..Default::default()
        };
        save_state(d.path(), &run).unwrap();
        assert_eq!(load_state(d.path()), run);
        reset(d.path());
        assert_eq!(load_state(d.path()), RunState::default());
    }
}
