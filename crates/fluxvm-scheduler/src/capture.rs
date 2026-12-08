// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Packet capture for a VM: picks how its traffic can be seen.
//!
//! A VM on the eBPF dataplane is captured with `tcpdump` on its interface
//! (`fluxvm_network::edge_contract`). A QEMU user-mode (NAT) guest has no host
//! interface, so QEMU records `net0` itself with a `filter-dump` object that is
//! added and removed over QMP. QEMU enforces no size limit and no filter, so
//! this module watches the dump's size and applies both once it has stopped.
//!
//! QEMU stamps each frame with its start time plus the guest's virtual uptime,
//! so timestamps are moved to the host clock: the offset is measured when the
//! first frame shows up in the file, to within one poll.

use crate::VmManager;
use anyhow::{Context, Result, bail};
use fluxvm_core::config::Config;
use fluxvm_core::model::{BackendKind, NetworkSpec, VmRecord, VmStatus};
use fluxvm_network::edge_capture::{self, METHOD_FILTER_DUMP, METHOD_TCPDUMP};
use fluxvm_network::edge_contract::{self, CaptureResult, CaptureSession};
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

const MAX_SECONDS: u32 = 30;
/// How often the dump's size and the VM are checked.
const POLL: Duration = Duration::from_millis(100);
/// Time past the capture window before a session nobody is watching (the daemon
/// restarted) is cleaned up.
const ORPHAN_GRACE_SECS: u64 = 5;

/// Whether, and how, a VM's traffic can be captured right now. Returned by
/// `GET /v1/vms/{id}/network/capture` so a caller can avoid offering a capture
/// that would be refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureSupport {
    pub supported: bool,
    /// `tcpdump` or `qemu-filter-dump`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<&'static str>,
    /// Whether a capture filter is accepted.
    pub filter: bool,
    pub max_seconds: u32,
    /// Why not, when `supported` is false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl CaptureSupport {
    fn yes(method: &'static str, filter: bool) -> Self {
        Self {
            supported: true,
            method: Some(method),
            filter,
            max_seconds: MAX_SECONDS,
            reason: None,
        }
    }

    fn no(reason: impl Into<String>) -> Self {
        Self {
            supported: false,
            method: None,
            filter: false,
            max_seconds: MAX_SECONDS,
            reason: Some(reason.into()),
        }
    }
}

pub fn capture_support(cfg: &Config, vm: &VmRecord) -> CaptureSupport {
    let attached = matches!(
        vm.request.network,
        NetworkSpec::Tap { .. } | NetworkSpec::Macvtap { .. }
    ) && edge_contract::attached(cfg, vm.id);
    let support = decide(vm, attached, edge_capture::tcpdump_available());
    // A filter-dump is added over QMP.
    if support.method == Some(METHOD_FILTER_DUMP)
        && let Some(socket) = fluxvm_qemu::missing_qmp_socket(vm)
    {
        return CaptureSupport::no(fluxvm_qemu::qmp_socket_lost_message(vm, &socket));
    }
    support
}

fn decide(vm: &VmRecord, attached: bool, tcpdump: bool) -> CaptureSupport {
    if !matches!(vm.status, VmStatus::Running | VmStatus::Paused) {
        return CaptureSupport::no(format!(
            "VM is {:?}; packet capture needs a running VM",
            vm.status
        ));
    }
    match vm.request.network {
        NetworkSpec::None => CaptureSupport::no(
            "VM has no network interface (network.mode=none), so there is nothing to capture",
        ),
        NetworkSpec::User { .. } if vm.backend == BackendKind::Qemu => {
            CaptureSupport::yes(METHOD_FILTER_DUMP, tcpdump)
        }
        NetworkSpec::User { .. } => CaptureSupport::no(format!(
            "user-mode (NAT) networking has no host interface, and capturing inside the VMM needs the \
             qemu backend (backend={:?})",
            vm.backend
        )),
        NetworkSpec::Tap { .. } | NetworkSpec::Macvtap { .. } => {
            if !attached {
                CaptureSupport::no(
                    "VM is not attached to the eBPF dataplane; there is no interface to capture on \
                     (see GET /v1/vms/{id}/network/status)",
                )
            } else if !tcpdump {
                CaptureSupport::no("tcpdump is not installed on this host")
            } else {
                CaptureSupport::yes(METHOD_TCPDUMP, true)
            }
        }
    }
}

/// Filter-dump captures this process is watching.
static ACTIVE: Mutex<Option<HashSet<(Uuid, String)>>> = Mutex::new(None);

struct Active(Uuid, String);

impl Active {
    fn claim(id: Uuid, token: &str) -> Option<Self> {
        ACTIVE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_default()
            .insert((id, token.to_string()))
            .then(|| Self(id, token.to_string()))
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        if let Some(set) = ACTIVE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            set.remove(&(self.0, std::mem::take(&mut self.1)));
        }
    }
}

/// The QOM id of a session's `filter-dump` object. The token is already limited
/// to characters a QOM id accepts.
fn object_id(token: &str) -> String {
    format!("fvcap-{token}")
}

/// Where QEMU writes: the VM's own workspace, which it can already write to
/// under any confinement it runs with.
fn raw_path(vm: &VmRecord, token: &str) -> PathBuf {
    vm.workspace.join(format!("capture-{token}.raw.pcap"))
}

impl VmManager {
    /// Starts a bounded capture of `id`'s traffic and returns it `running`.
    pub async fn start_capture(
        self: &Arc<Self>,
        id: Uuid,
        session: CaptureSession,
    ) -> Result<CaptureSession> {
        edge_contract::validate_capture(&session)?;
        let vm = self.get(id).await?;
        let support = capture_support(&self.cfg, &vm);
        if let Some(reason) = support.reason {
            bail!("{reason}");
        }
        if !session.filter.trim().is_empty() && !support.filter {
            bail!(
                "a capture filter for a user-mode (NAT) VM is applied with tcpdump, which is not \
                 installed on this host; leave the filter empty"
            );
        }
        let manager = self.clone();
        // Its own task: a caller that goes away must not leave a dump running
        // with nobody to stop it.
        tokio::spawn(async move {
            if support.method == Some(METHOD_FILTER_DUMP) {
                manager.start_dump(vm, session).await
            } else {
                let cfg = manager.cfg.clone();
                tokio::task::spawn_blocking(move || {
                    edge_contract::start_capture(&cfg, vm.id, session)
                })
                .await
                .context("capture start panicked")?
            }
        })
        .await
        .context("capture start panicked")?
    }

    async fn start_dump(
        self: &Arc<Self>,
        vm: VmRecord,
        session: CaptureSession,
    ) -> Result<CaptureSession> {
        if !session.filter.trim().is_empty() {
            let scratch = self.cfg.state_dir.join("network-edge").join("filter-check");
            let filter = session.filter.clone();
            tokio::task::spawn_blocking(move || edge_capture::check_filter(&scratch, &filter))
                .await
                .context("filter check panicked")??;
        }
        let active = Active::claim(vm.id, &session.token)
            .context("a capture is already running for this VM")?;
        let reservation =
            edge_contract::reserve_capture(&self.cfg, vm.id, session, METHOD_FILTER_DUMP)?;
        let token = reservation.session.token.clone();
        let raw = raw_path(&vm, &token);
        // Pre-created owner-only: QEMU truncates it and keeps the mode.
        let added = match edge_capture::create_private(&raw) {
            Ok(_) => {
                fluxvm_qemu::netdev_dump_add(&vm, &object_id(&token), &raw, edge_capture::SNAPLEN)
                    .await
            }
            Err(e) => Err(e),
        };
        if let Err(e) = added {
            // A timed-out object-add may still have taken effect.
            let _ = fluxvm_qemu::netdev_dump_remove(&vm, &object_id(&token)).await;
            let _ = fs::remove_file(&raw);
            edge_contract::release_capture(&self.cfg, vm.id, reservation);
            return Err(e.context("starting the QEMU packet dump"));
        }
        let started = reservation.session.clone();
        let manager = self.clone();
        let file = reservation.file;
        let session = reservation.session;
        tokio::spawn(async move {
            let _active = active;
            manager.watch_dump(vm, session, raw, file).await;
        });
        Ok(started)
    }

    /// The VM, if the QEMU the dump was added to is still the one running.
    async fn same_qemu(&self, vm: &VmRecord) -> bool {
        match (self.get(vm.id).await, vm.pid) {
            (Ok(now), Some(pid)) => {
                now.pid == Some(pid) && fluxvm_core::process::process_alive(pid).await
            }
            _ => false,
        }
    }

    /// Removes the dump object, retrying for as long as the QEMU that holds it
    /// lives: until then it keeps writing.
    async fn remove_dump(&self, vm: &VmRecord, token: &str) {
        let mut delay = Duration::from_millis(200);
        while let Err(e) = fluxvm_qemu::netdev_dump_remove(vm, &object_id(token)).await {
            if !self.same_qemu(vm).await {
                return;
            }
            tracing::warn!(vm = %vm.id, error = %e, "stopping the QEMU packet dump failed; retrying");
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(Duration::from_secs(5));
        }
    }

    async fn watch_dump(&self, vm: VmRecord, session: CaptureSession, raw: PathBuf, file: PathBuf) {
        let token = session.token.clone();
        let started = Instant::now();
        let window = Duration::from_secs(u64::from(session.seconds));
        let mut note = String::new();
        let mut shift = None;
        while started.elapsed() < window {
            tokio::time::sleep(POLL).await;
            shift = shift.or_else(|| clock_shift(&raw));
            if fs::metadata(&raw).is_ok_and(|m| m.len() >= edge_capture::MAX_DUMP_BYTES) {
                note = format!(
                    "stopped after {:.1}s at the {} MiB size limit",
                    started.elapsed().as_secs_f32(),
                    edge_capture::MAX_DUMP_BYTES >> 20
                );
                if !session.filter.trim().is_empty() {
                    note.push_str("; the limit counts traffic before the filter is applied");
                }
                break;
            }
            if !edge_contract::capture_recorded(&self.cfg, vm.id, &token) {
                break;
            }
            if !self.same_qemu(&vm).await {
                note = "the VM stopped during the capture".into();
                break;
            }
        }
        // Frames that arrived after the last poll.
        let shift = shift.or_else(|| clock_shift(&raw)).unwrap_or(0);
        self.remove_dump(&vm, &token).await;
        let end = DumpEnd {
            state: edge_capture::STATE_DONE,
            note,
            shift,
        };
        self.finalize_dump(vm.id, session, raw, file, end).await;
    }

    /// Turns the raw dump into the served pcap and records the outcome.
    async fn finalize_dump(
        &self,
        id: Uuid,
        session: CaptureSession,
        raw: PathBuf,
        file: PathBuf,
        end: DumpEnd,
    ) {
        let DumpEnd { state, note, shift } = end;
        let cfg = self.cfg.clone();
        let done = tokio::task::spawn_blocking(move || {
            let token = session.token.as_str();
            let result = if edge_contract::capture_recorded(&cfg, id, token) {
                match finish_pcap(&raw, &file, &session.filter, shift) {
                    Ok((packets, limited)) => CaptureResult {
                        state,
                        packets,
                        error: String::new(),
                        note: if limited && note.is_empty() {
                            format!("cut at {} packets", edge_capture::MAX_PACKETS)
                        } else {
                            note
                        },
                    },
                    Err(e) => CaptureResult {
                        state: edge_capture::STATE_FAILED,
                        packets: 0,
                        error: format!("{e:#}"),
                        note,
                    },
                }
            } else {
                // The VM was deleted: nothing to keep.
                CaptureResult {
                    state,
                    packets: 0,
                    error: String::new(),
                    note,
                }
            };
            let _ = fs::remove_file(&raw);
            edge_contract::finish_capture(&cfg, id, token, result);
        })
        .await;
        if let Err(e) = done {
            tracing::warn!(vm = %id, error = %e, "finishing the packet capture panicked");
        }
    }

    /// Reaper tick: expire old pcaps and stop dumps left behind by a daemon
    /// restart, whose QEMU would otherwise keep writing.
    pub async fn sweep_captures(&self) {
        let now = chrono::Utc::now().timestamp().max(0) as u64;
        for vm in self.store.list().await {
            let Ok(sessions) = edge_contract::stored_captures(&self.cfg, vm.id) else {
                continue;
            };
            for session in sessions {
                if session.method != METHOD_FILTER_DUMP
                    || session.state != edge_capture::STATE_RUNNING
                    || now < session.started_unix + u64::from(session.seconds) + ORPHAN_GRACE_SECS
                {
                    continue;
                }
                let Some(_active) = Active::claim(vm.id, &session.token) else {
                    continue;
                };
                // Re-read: its watcher may have finished since the list above.
                let still_running =
                    edge_contract::stored_captures(&self.cfg, vm.id).is_ok_and(|s| {
                        s.iter().any(|c| {
                            c.token == session.token && c.state == edge_capture::STATE_RUNNING
                        })
                    });
                if !still_running || edge_capture::validate(&session.token, "").is_err() {
                    continue;
                }
                if let Err(e) =
                    fluxvm_qemu::netdev_dump_remove(&vm, &object_id(&session.token)).await
                    && self.same_qemu(&vm).await
                {
                    tracing::warn!(vm = %vm.id, error = %e, "stopping an orphaned packet dump failed");
                    continue;
                }
                let raw = raw_path(&vm, &session.token);
                let file = self
                    .cfg
                    .state_dir
                    .join("network-edge")
                    .join("captures")
                    .join(vm.id.to_string())
                    .join(format!("{}.pcap", session.token));
                let end = DumpEnd {
                    state: edge_capture::STATE_INTERRUPTED,
                    note: "FluxVM restarted during the capture; packet timestamps are approximate"
                        .into(),
                    // Nobody saw the first frame arrive: place it at the start.
                    shift: edge_capture::first_timestamp(&raw)
                        .map_or(0, |t| session.started_unix as i64 * 1_000_000 - t),
                };
                self.finalize_dump(vm.id, session, raw, file, end).await;
            }
        }
        edge_contract::sweep_captures(&self.cfg);
    }
}

struct DumpEnd {
    state: &'static str,
    note: String,
    /// Microseconds to add to every timestamp.
    shift: i64,
}

/// Host clock minus QEMU's stamp on the first frame, once there is one.
fn clock_shift(raw: &Path) -> Option<i64> {
    let stamped = edge_capture::first_timestamp(raw)?;
    Some(chrono::Utc::now().timestamp_micros() - stamped)
}

/// Trims `raw` to complete records within the size limit, applies `filter`,
/// and caps the packet count. Returns the packets kept and whether any limit
/// cut the capture.
fn finish_pcap(raw: &Path, file: &Path, filter: &str, shift: i64) -> Result<(u64, bool)> {
    // `.pcap` names, for tcpdump's confinement; a token cannot contain a dot.
    let trimmed = file.with_extension("trimmed.pcap");
    let filtered = file.with_extension("filtered.pcap");
    let result = (|| {
        if filter.trim().is_empty() {
            let max = u64::from(edge_capture::MAX_PACKETS);
            return edge_capture::copy_pcap(raw, file, max, shift);
        }
        let (_, oversize) = edge_capture::copy_pcap(raw, &trimmed, u64::MAX, shift)?;
        edge_capture::filter_pcap(&trimmed, &filtered, filter)?;
        let (packets, capped) =
            edge_capture::copy_pcap(&filtered, file, u64::from(edge_capture::MAX_PACKETS), 0)?;
        Ok((packets, oversize || capped))
    })();
    let _ = fs::remove_file(&trimmed);
    let _ = fs::remove_file(&filtered);
    if result.is_err() {
        let _ = fs::remove_file(file);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn vm(backend: &str, status: &str, network: serde_json::Value) -> VmRecord {
        let mut vm: VmRecord = serde_json::from_value(json!({
            "id": Uuid::new_v4(), "name": "v", "backend": "qemu", "status": "running",
            "pid": null, "created_at": "2026-01-01T00:00:00Z", "expires_at": null,
            "workspace": "/tmp/x", "disk": "/tmp/x/root.qcow2", "seed_disk": null,
            "tap_name": null, "control_socket": null, "log_path": "/tmp/x/vm.log", "error": null,
            "request": {"name": "v", "backend": "qemu", "image": "/tmp/base.qcow2"},
        }))
        .unwrap();
        vm.backend = serde_json::from_value(json!(backend)).unwrap();
        vm.status = serde_json::from_value(json!(status)).unwrap();
        vm.request.network = serde_json::from_value(network).unwrap();
        vm
    }

    #[test]
    fn support_by_backend_state_and_network() {
        let user = json!({"mode": "user"});
        let s = decide(&vm("qemu", "running", user.clone()), false, true);
        assert_eq!(s, CaptureSupport::yes(METHOD_FILTER_DUMP, true));
        // No tcpdump: still capturable, without a filter.
        let s = decide(&vm("qemu", "running", user.clone()), false, false);
        assert!(s.supported && !s.filter);
        let reason = |v: &VmRecord, attached| decide(v, attached, true).reason.unwrap();
        assert!(reason(&vm("qemu", "stopped", user.clone()), false).contains("running VM"));
        assert!(reason(&vm("vz", "running", user), false).contains("qemu backend"));
        assert!(
            reason(&vm("qemu", "running", json!({"mode": "none"})), false)
                .contains("network.mode=none")
        );
        let tap = json!({"mode": "tap"});
        assert!(reason(&vm("qemu", "running", tap.clone()), false).contains("not attached"));
        let s = decide(&vm("qemu", "running", tap), true, true);
        assert_eq!(s.method, Some(METHOD_TCPDUMP));
    }

    #[test]
    fn support_serializes_in_camel_case() {
        let v = serde_json::to_value(CaptureSupport::no("why")).unwrap();
        assert_eq!(
            v,
            json!({"supported": false, "filter": false, "maxSeconds": 30, "reason": "why"})
        );
    }

    #[cfg(unix)]
    mod qemu {
        use super::*;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        use tokio::net::UnixListener;

        /// Speaks enough QMP for `filter-dump`: on `object-add` it writes a pcap
        /// holding one ARP frame into the requested file, as QEMU would.
        fn fake_qemu(listener: UnixListener, seen: Arc<Mutex<Vec<String>>>) {
            tokio::spawn(async move {
                loop {
                    let (stream, _) = listener.accept().await.unwrap();
                    let (r, mut w) = stream.into_split();
                    let mut lines = BufReader::new(r).lines();
                    w.write_all(b"{\"QMP\":{}}\n").await.unwrap();
                    while let Ok(Some(line)) = lines.next_line().await {
                        let v: serde_json::Value = serde_json::from_str(&line).unwrap();
                        let cmd = v["execute"].as_str().unwrap().to_string();
                        if cmd == "object-add" {
                            let mut pcap = Vec::new();
                            for word in [0xa1b2_c3d4u32, 0x0004_0002, 0, 0, 1600, 1] {
                                pcap.extend_from_slice(&word.to_le_bytes());
                            }
                            for word in [0u32, 0, 42, 42] {
                                pcap.extend_from_slice(&word.to_le_bytes());
                            }
                            let mut frame = [0u8; 42];
                            frame[..6].fill(0xff);
                            frame[12..14].copy_from_slice(&[8, 6]);
                            pcap.extend_from_slice(&frame);
                            fs::write(v["arguments"]["file"].as_str().unwrap(), pcap).unwrap();
                        }
                        if cmd != "qmp_capabilities" {
                            seen.lock().unwrap().push(cmd);
                        }
                        w.write_all(b"{\"return\":{}}\n").await.unwrap();
                    }
                }
            });
        }

        struct Fixture {
            manager: Arc<VmManager>,
            vm: VmRecord,
            seen: Arc<Mutex<Vec<String>>>,
            dir: PathBuf,
        }

        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.dir);
            }
        }

        async fn fixture() -> Fixture {
            // A short path: unix socket names are limited to about 100 bytes.
            let dir = PathBuf::from("/tmp").join(format!("fvc-{}", Uuid::new_v4().simple()));
            fs::create_dir_all(dir.join("ws")).unwrap();
            let manager = VmManager::new(Config {
                state_dir: dir.join("state"),
                run_dir: dir.join("run"),
                ..Config::default()
            })
            .unwrap();
            let mut vm = vm("qemu", "running", json!({"mode": "user"}));
            vm.workspace = dir.join("ws");
            vm.control_socket = Some(dir.join("qmp.sock"));
            vm.pid = Some(std::process::id());
            manager.store.insert(vm.clone()).await.unwrap();
            let seen = Arc::new(Mutex::new(Vec::new()));
            fake_qemu(
                UnixListener::bind(dir.join("qmp.sock")).unwrap(),
                seen.clone(),
            );
            Fixture {
                manager,
                vm,
                seen,
                dir,
            }
        }

        fn session(token: &str, filter: &str) -> CaptureSession {
            CaptureSession {
                token: token.into(),
                namespace: "demo".into(),
                machine: "web".into(),
                seconds: 1,
                filter: filter.into(),
                ..Default::default()
            }
        }

        async fn finished(f: &Fixture, token: &str) -> CaptureSession {
            for _ in 0..200 {
                let all = edge_contract::captures(&f.manager.cfg, f.vm.id).unwrap();
                let c = all.into_iter().find(|c| c.token == token).unwrap();
                if c.state != "running" {
                    return c;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("capture {token} did not finish");
        }

        #[tokio::test]
        async fn user_nat_capture_is_listed_and_downloadable() {
            use std::os::unix::fs::PermissionsExt;
            let f = fixture().await;
            let id = f.vm.id;
            let started = f
                .manager
                .start_capture(id, session("t1", ""))
                .await
                .unwrap();
            assert_eq!(started.state, "running");
            assert_eq!(started.method, METHOD_FILTER_DUMP);
            let err = f
                .manager
                .start_capture(id, session("t2", ""))
                .await
                .unwrap_err();
            assert!(err.to_string().contains("already running"), "{err:#}");
            let done = finished(&f, "t1").await;
            assert_eq!((done.state.as_str(), done.packets), ("done", 1), "{done:?}");
            let edge_contract::CaptureFile::Ready(path) =
                edge_contract::capture_file(&f.manager.cfg, id, "t1").unwrap()
            else {
                panic!("no pcap");
            };
            assert_eq!(fs::metadata(&path).unwrap().len(), 24 + 16 + 42);
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(*f.seen.lock().unwrap(), ["object-add", "object-del"]);
            assert!(!raw_path(&f.vm, "t1").exists());
        }

        #[tokio::test]
        async fn filter_is_applied_afterwards_and_a_bad_one_is_refused_up_front() {
            if !edge_capture::tcpdump_available() {
                return;
            }
            let f = fixture().await;
            let id = f.vm.id;
            let err = f
                .manager
                .start_capture(id, session("bad", "port port"))
                .await
                .unwrap_err();
            assert!(err.to_string().contains("tcpdump"), "{err:#}");
            assert!(f.seen.lock().unwrap().is_empty());
            f.manager
                .start_capture(id, session("t1", "tcp"))
                .await
                .unwrap();
            let done = finished(&f, "t1").await;
            // The only frame is ARP.
            assert_eq!((done.state.as_str(), done.packets), ("done", 0), "{done:?}");
        }

        #[tokio::test]
        async fn dump_orphaned_by_a_restart_is_stopped_and_kept() {
            let f = fixture().await;
            let id = f.vm.id;
            let mut s = session("lost", "");
            s.expires_at = String::new();
            // What a daemon that died mid-capture leaves: a running session, no watcher.
            edge_contract::reserve_capture(&f.manager.cfg, id, s, METHOD_FILTER_DUMP).unwrap();
            let state = f
                .manager
                .cfg
                .state_dir
                .join("network-edge")
                .join(format!("{id}.json"));
            let mut v: serde_json::Value =
                serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
            let started = v["captures"][0]["startedUnix"].as_u64().unwrap();
            v["captures"][0]["startedUnix"] = json!(started - 60);
            fs::write(&state, v.to_string()).unwrap();
            fs::write(raw_path(&f.vm, "lost"), b"").unwrap();
            f.manager.sweep_captures().await;
            let c = finished(&f, "lost").await;
            assert_eq!(c.state, "interrupted", "{c:?}");
            assert_eq!(*f.seen.lock().unwrap(), ["object-del"]);
            assert!(!raw_path(&f.vm, "lost").exists());
        }

        #[tokio::test]
        async fn unsupported_vm_gets_a_reason() {
            let f = fixture().await;
            let mut none = f.vm.clone();
            none.id = Uuid::new_v4();
            none.name = "none".into();
            none.request.network = NetworkSpec::None;
            f.manager.store.insert(none.clone()).await.unwrap();
            let err = f
                .manager
                .start_capture(none.id, session("t", ""))
                .await
                .unwrap_err();
            assert!(err.to_string().contains("network.mode=none"), "{err:#}");
        }
    }
}
