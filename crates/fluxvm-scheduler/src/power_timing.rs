// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Stopping a VM: asking the guest to power off, and the timing record of a stop.
//!
//! A stop that takes tens of seconds is one of: waiting for the VM lock behind another operation, a guest that
//! never acts on the power-off request (the wait for it is `GRACEFUL_SHUTDOWN_WAIT`), a VMM that needs
//! SIGKILL, or slow teardown of the sidecars and network. [`StopTiming`] records each so that
//! `journalctl -u fluxvm | grep "vm stop timing"` shows which one it was.

use anyhow::Result;
use std::future::Future;
use std::time::{Duration, Instant};

/// Asks the guest to power off. A paused guest has no running vCPUs, so it can neither see the ACPI power
/// button nor act on it: the request would sit unanswered until the grace wait ran out and the VMM was killed.
/// `resume` runs first for a paused guest (best effort; a failure is logged and the request is still sent).
/// Returns whether the request was accepted.
pub(crate) async fn ask_guest_to_power_off<R, S>(paused: bool, resume: R, power_off: S) -> bool
where
    R: Future<Output = Result<()>>,
    S: Future<Output = Result<()>>,
{
    if paused && let Err(e) = resume.await {
        tracing::warn!(
            error = %format!("{e:#}"),
            "could not resume a paused VM before asking it to power off"
        );
    }
    power_off.await.is_ok()
}

/// How one stop spent its time. Filled in by `stop_timed`, logged once at the end and added to the
/// `fluxvm_vm_stop_*` counters.
#[derive(Debug)]
pub(crate) struct StopTiming {
    began: Instant,
    pub(crate) was_paused: bool,
    pub(crate) asked: bool,
    pub(crate) ask: Duration,
    pub(crate) grace_wait: Duration,
    pub(crate) exited_gracefully: bool,
    pub(crate) terminate: Duration,
    pub(crate) forced: bool,
}

impl StopTiming {
    pub(crate) fn begin() -> Self {
        Self {
            began: Instant::now(),
            was_paused: false,
            asked: false,
            ask: Duration::ZERO,
            grace_wait: Duration::ZERO,
            exited_gracefully: false,
            terminate: Duration::ZERO,
            forced: false,
        }
    }

    /// Everything after the VMM was gone: sidecars, network, cgroup, record.
    pub(crate) fn teardown(&self, now: Instant) -> Duration {
        now.duration_since(self.began)
            .saturating_sub(self.ask + self.grace_wait + self.terminate)
    }

    pub(crate) fn finish(&self, id: uuid::Uuid, lock_wait: Duration) {
        let total = self.began.elapsed();
        fluxvm_core::metrics::record_vm_stop(total.as_millis() as u64, self.forced);
        tracing::info!(
            vm = %id,
            was_paused = self.was_paused,
            asked_guest = self.asked,
            exited_gracefully = self.exited_gracefully,
            forced_kill = self.forced,
            lock_wait_ms = lock_wait.as_millis() as u64,
            ask_ms = self.ask.as_millis() as u64,
            grace_wait_ms = self.grace_wait.as_millis() as u64,
            terminate_ms = self.terminate.as_millis() as u64,
            teardown_ms = self.teardown(Instant::now()).as_millis() as u64,
            total_ms = total.as_millis() as u64,
            "vm stop timing"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    async fn run(paused: bool, resume_ok: bool, power_off_ok: bool) -> (bool, Vec<&'static str>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let (c1, c2) = (calls.clone(), calls.clone());
        let accepted = ask_guest_to_power_off(
            paused,
            async move {
                c1.lock().unwrap().push("resume");
                if resume_ok {
                    Ok(())
                } else {
                    anyhow::bail!("cont refused")
                }
            },
            async move {
                c2.lock().unwrap().push("power_off");
                if power_off_ok {
                    Ok(())
                } else {
                    anyhow::bail!("no qmp")
                }
            },
        )
        .await;
        let order = calls.lock().unwrap().clone();
        (accepted, order)
    }

    #[tokio::test]
    async fn a_paused_guest_is_resumed_before_it_is_asked_to_power_off() {
        let (accepted, order) = run(true, true, true).await;
        assert!(accepted);
        assert_eq!(order, ["resume", "power_off"]);
    }

    #[tokio::test]
    async fn a_running_guest_is_not_resumed() {
        let (accepted, order) = run(false, true, true).await;
        assert!(accepted);
        assert_eq!(order, ["power_off"]);
    }

    #[tokio::test]
    async fn a_failed_resume_still_sends_the_request_and_a_refused_request_is_reported() {
        let (accepted, order) = run(true, false, true).await;
        assert!(accepted);
        assert_eq!(order, ["resume", "power_off"]);
        let (accepted, _) = run(true, true, false).await;
        assert!(!accepted);
    }

    #[test]
    fn teardown_is_what_the_other_phases_did_not_spend() {
        let mut t = StopTiming::begin();
        t.ask = Duration::from_millis(5);
        t.grace_wait = Duration::from_millis(10);
        t.terminate = Duration::from_millis(20);
        let teardown = t.teardown(t.began + Duration::from_millis(100));
        assert_eq!(teardown, Duration::from_millis(65));
        // Phases longer than the clock says never underflow.
        assert_eq!(t.teardown(t.began), Duration::ZERO);
    }
}
