// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl doctor` on a cloud VM: which cloud, can it run KVM guests, and is the metadata guard in place.
//!
//! Detection is DMI only (`fluxvm_core::cloud_host`). The metadata service is called **only** with
//! `fluxctl doctor --probe-metadata`, once, with a one-second timeout, to read the instance type; nothing depends on
//! the answer. The pure part ([`lines`]) turns observations into report lines so each rule is unit-tested without a
//! cloud, a kernel or nftables.
//!
//! **Proof level: unit-tested with DMI/sysfs fixtures and a local fake metadata server. Never run on a real cloud.**

use crate::doctor::Level;
use fluxvm_core::cloud_host::{
    CloudProvider, Detection, GuardMode, PreflightLevel, VirtFacts, detect_at, preflight, read_virt,
};
use fluxvm_core::health::Severity;
use fluxvm_core::setup_doctor::SetupCheck;
use fluxvm_network::metadata_guard::{self, GuardState};
use std::path::Path;
use std::time::Duration;

/// One line of the report, before it becomes a classic `Check` or a `SetupCheck`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub name: &'static str,
    pub level: Level,
    pub detail: String,
    pub fix: Option<String>,
}

fn line(name: &'static str, level: Level, detail: impl Into<String>, fix: Option<String>) -> Line {
    Line {
        name,
        level,
        detail: detail.into(),
        fix,
    }
}

/// The result of the optional metadata probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// `--probe-metadata` was not given: nothing was called.
    NotAsked,
    InstanceType(String),
    /// Asked, but unreachable or refused. Never an error for the report.
    Unavailable(String),
}

#[derive(Debug, Clone)]
pub struct Observed {
    pub detection: Detection,
    pub virt: VirtFacts,
    /// A VM backend binary (qemu, cloud-hypervisor, firecracker) is installed, so FluxVM needs KVM here.
    pub backend_required: bool,
    pub mode: GuardMode,
    /// `None`: nft could not be read (not root, or not installed).
    pub guard: Option<GuardState>,
    pub probe: Probe,
}

/// Whether this report has anything to say. A host that is not a recognised cloud, with the guard left on `auto` and
/// no probe asked for, prints exactly what it printed before.
pub fn relevant(o: &Observed) -> bool {
    o.detection.provider.is_cloud() || o.mode == GuardMode::On || o.probe != Probe::NotAsked
}

pub fn lines(o: &Observed) -> Vec<Line> {
    let mut out = Vec::new();
    if !relevant(o) {
        return out;
    }
    let p = o.detection.provider;
    out.push(if p.is_cloud() {
        line(
            "cloud-provider",
            Level::Ok,
            format!(
                "{} (from DMI: {})",
                p.display(),
                o.detection.evidence.join(", ")
            ),
            None,
        )
    } else {
        line(
            "cloud-provider",
            Level::Skip,
            "no cloud recognised from DMI: unknown or bare metal",
            None,
        )
    });
    match &o.probe {
        Probe::NotAsked => {}
        Probe::InstanceType(t) => out.push(line(
            "cloud-metadata",
            Level::Ok,
            format!(
                "instance type {t} (read from the metadata service; optional, `--probe-metadata`)"
            ),
            None,
        )),
        Probe::Unavailable(why) => out.push(line(
            "cloud-metadata",
            Level::Skip,
            format!("instance type not read: {why}. Optional; nothing depends on it"),
            None,
        )),
    }
    if p.is_cloud() {
        let pf = preflight(&o.detection, &o.virt, o.backend_required);
        let level = match pf.level {
            PreflightLevel::Ok => Level::Ok,
            PreflightLevel::Warn => Level::Warn,
            PreflightLevel::Fail => Level::Fail,
        };
        out.push(line(
            "nested-virt",
            level,
            format!("{}; {}", pf.summary, pf.observed.join("; ")),
            pf.remediation,
        ));
    }
    out.push(guard_line(o));
    out
}

fn guard_line(o: &Observed) -> Line {
    let p = o.detection.provider;
    let wanted = o.mode.wanted(p);
    let name = "metadata-guard";
    if !wanted {
        return if p.is_cloud() {
            line(
                name,
                Level::Warn,
                "off by `network.block_metadata_from_guests = false` on a cloud host: guests behind NAT can \
                 read this VM's cloud credentials",
                Some("Set `[network] block_metadata_from_guests = \"auto\"` and restart `fluxctl serve`.".into()),
            )
        } else {
            line(
                name,
                Level::Skip,
                "not needed: no cloud detected (`network.block_metadata_from_guests = auto`)",
                None,
            )
        };
    }
    match o.guard {
        None => line(
            name,
            Level::Warn,
            "cannot tell whether the guard is active: nftables could not be read",
            Some("Run `sudo fluxctl doctor` (reading nftables needs root; install the `nftables` package).".into()),
        ),
        Some(GuardState { inet: false, .. }) => line(
            name,
            Level::Fail,
            "NOT active: guests could reach 169.254.169.254, fd00:ec2::254 and 168.63.129.16 through this host",
            Some(
                "Restart the daemon as root (`sudo systemctl restart fluxvm`); it installs table \
                 `inet fluxvm_metadata_guard` on start. Check `sudo nft list table inet fluxvm_metadata_guard`."
                    .into(),
            ),
        ),
        Some(GuardState {
            inet: true,
            bridge: false,
        }) => line(
            name,
            Level::Warn,
            "active for routed and NATed guests (inet table); the bridge table is missing, so frames switched \
             inside a bridge are not covered",
            Some(
                "Check `sudo nft list table bridge fluxvm_metadata_guard` and that the kernel has nf_tables_bridge."
                    .into(),
            ),
        ),
        Some(GuardState {
            inet: true,
            bridge: true,
        }) => line(
            name,
            Level::Ok,
            "active: guest traffic to 169.254.169.254, fd00:ec2::254 and 168.63.129.16 is dropped in the \
             forward path (inet and bridge tables). QEMU user-mode networking is covered by its own egress policy",
            None,
        ),
    }
}

/// The same lines for the whole-setup `fluxctl doctor` list.
pub fn setup_checks(o: &Observed) -> Vec<SetupCheck> {
    lines(o)
        .into_iter()
        .map(|l| {
            let (area, title) = match l.name {
                "cloud-provider" => ("cloud", "Cloud host"),
                "cloud-metadata" => ("cloud", "Cloud instance type"),
                "nested-virt" => ("cloud-kvm", "Cloud virtualization"),
                _ => ("cloud-guard", "Metadata guard"),
            };
            let light = match l.level {
                Level::Ok | Level::Skip => Severity::Ok,
                Level::Warn => Severity::Warn,
                Level::Fail => Severity::Fail,
            };
            if light == Severity::Ok {
                let mut c = SetupCheck::ok(area, title, l.detail);
                c.checked = l.level != Level::Skip || l.name == "cloud-provider";
                c
            } else {
                SetupCheck::problem(
                    area,
                    title,
                    light,
                    l.detail,
                    None,
                    l.fix.unwrap_or_default(),
                )
            }
        })
        .collect()
}

// ---- observing -----------------------------------------------------------------------------------------------------

/// What the command line and config say.
#[derive(Debug, Clone, Copy)]
pub struct Opts {
    /// `--probe-metadata`
    pub probe_metadata: bool,
    /// `network.block_metadata_from_guests`
    pub mode: GuardMode,
}

/// A VM backend binary is installed, so a missing `/dev/kvm` is a failure and not a note.
pub fn backend_installed() -> bool {
    [
        "qemu-system-x86_64",
        "qemu-system-aarch64",
        "cloud-hypervisor",
        "firecracker",
    ]
    .iter()
    .any(|b| crate::doctor::which(b).is_some())
}

/// Observe this host (root `/`) the way `fluxctl doctor` does.
pub async fn observe(root: &Path, o: &Opts) -> Observed {
    observe_with(root, o.probe_metadata, o.mode, backend_installed()).await
}

/// Read DMI, KVM and (if root) nftables under `root`; call the metadata service only when `probe` is set.
pub async fn observe_with(
    root: &Path,
    probe: bool,
    mode: GuardMode,
    backend_required: bool,
) -> Observed {
    let detection = detect_at(root);
    let virt = read_virt(root);
    let provider = detection.provider;
    let guard = if mode.wanted(provider) && root == Path::new("/") {
        tokio::task::spawn_blocking(metadata_guard::state)
            .await
            .unwrap_or(None)
    } else {
        None
    };
    let probe = if !probe {
        Probe::NotAsked
    } else if !provider.is_cloud() {
        Probe::Unavailable("no cloud detected, so the metadata service was not called".into())
    } else {
        match probe_instance_type(provider, DEFAULT_ENDPOINT, PROBE_TIMEOUT).await {
            Ok(t) => Probe::InstanceType(t),
            Err(e) => Probe::Unavailable(e),
        }
    };
    Observed {
        detection,
        virt,
        backend_required,
        mode,
        guard,
        probe,
    }
}

pub const DEFAULT_ENDPOINT: &str = "http://169.254.169.254";
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(1);

/// Ask the provider's metadata service for the instance type. IMDSv2 on AWS (token first), `Metadata-Flavor: Google`
/// on GCP, `Metadata: true` on Azure. One second per request; any failure is a plain message.
pub async fn probe_instance_type(
    provider: CloudProvider,
    base: &str,
    timeout: Duration,
) -> Result<String, String> {
    let client = reqwest::Client::builder()
        .timeout(timeout)
        .connect_timeout(timeout)
        .no_proxy()
        .build()
        .map_err(|e| e.to_string())?;
    let fail = |e: reqwest::Error| {
        if e.is_timeout() {
            format!("no answer within {}s", timeout.as_secs_f32())
        } else {
            format!("request failed ({})", e.without_url())
        }
    };
    let body = |r: reqwest::Response| async move {
        let st = r.status();
        if !st.is_success() {
            return Err(format!("HTTP {st}"));
        }
        r.text().await.map_err(|e| e.to_string())
    };
    let raw = match provider {
        CloudProvider::Aws => {
            let tok = client
                .put(format!("{base}/latest/api/token"))
                .header("X-aws-ec2-metadata-token-ttl-seconds", "60")
                .send()
                .await
                .map_err(fail)?;
            let tok = body(tok).await?;
            let r = client
                .get(format!("{base}/latest/meta-data/instance-type"))
                .header("X-aws-ec2-metadata-token", tok.trim())
                .send()
                .await
                .map_err(fail)?;
            body(r).await?
        }
        CloudProvider::Gcp => {
            let r = client
                .get(format!("{base}/computeMetadata/v1/instance/machine-type"))
                .header("Metadata-Flavor", "Google")
                .send()
                .await
                .map_err(fail)?;
            body(r).await?
        }
        CloudProvider::Azure => {
            let r = client
                .get(format!(
                    "{base}/metadata/instance/compute/vmSize?api-version=2021-02-01&format=text"
                ))
                .header("Metadata", "true")
                .send()
                .await
                .map_err(fail)?;
            body(r).await?
        }
        CloudProvider::Unknown => return Err("no cloud detected".into()),
    };
    // GCP answers `projects/<n>/machineTypes/<type>`.
    let t = raw.trim().rsplit('/').next().unwrap_or("").trim();
    if t.is_empty() || t.len() > 64 || !t.chars().all(|c| c.is_ascii_graphic()) {
        return Err("unexpected answer".into());
    }
    Ok(t.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fluxvm_core::cloud_host::{Detection, NestedParam};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn det(p: CloudProvider) -> Detection {
        Detection {
            provider: p,
            evidence: vec!["sys_vendor=Test".into()],
            bare_metal_instance: false,
        }
    }
    fn virt(kvm: bool) -> VirtFacts {
        VirtFacts {
            kvm_exists: kvm,
            kvm_usable: kvm,
            cpu_vmx: kvm,
            cpu_svm: false,
            nested_param: kvm.then_some(NestedParam {
                module: "kvm_intel",
                enabled: true,
            }),
        }
    }
    fn obs(p: CloudProvider, kvm: bool, guard: Option<GuardState>, mode: GuardMode) -> Observed {
        Observed {
            detection: det(p),
            virt: virt(kvm),
            backend_required: true,
            mode,
            guard,
            probe: Probe::NotAsked,
        }
    }
    const ACTIVE: GuardState = GuardState {
        inet: true,
        bridge: true,
    };

    #[test]
    fn a_non_cloud_host_prints_nothing_new() {
        let o = obs(CloudProvider::Unknown, true, None, GuardMode::Auto);
        assert!(lines(&o).is_empty());
        assert!(setup_checks(&o).is_empty());
    }

    #[test]
    fn a_healthy_cloud_host_is_all_green() {
        let l = lines(&obs(
            CloudProvider::Aws,
            true,
            Some(ACTIVE),
            GuardMode::Auto,
        ));
        let names: Vec<_> = l.iter().map(|l| l.name).collect();
        assert_eq!(names, ["cloud-provider", "nested-virt", "metadata-guard"]);
        assert!(l.iter().all(|l| l.level == Level::Ok), "{l:?}");
        assert!(l[0].detail.contains("AWS"));
    }

    #[test]
    fn missing_kvm_is_red_when_a_backend_is_required_else_yellow() {
        let mut o = obs(CloudProvider::Gcp, false, Some(ACTIVE), GuardMode::Auto);
        let n = |o: &Observed| {
            lines(o)
                .into_iter()
                .find(|l| l.name == "nested-virt")
                .unwrap()
        };
        assert_eq!(n(&o).level, Level::Fail);
        assert!(n(&o).fix.unwrap().contains("enable-nested-virtualization"));
        o.backend_required = false;
        assert_eq!(n(&o).level, Level::Warn);
    }

    #[test]
    fn guard_states_map_to_levels() {
        let g = |s, m| {
            lines(&obs(CloudProvider::Azure, true, s, m))
                .into_iter()
                .find(|l| l.name == "metadata-guard")
                .unwrap()
        };
        assert_eq!(g(Some(ACTIVE), GuardMode::Auto).level, Level::Ok);
        let none = g(
            Some(GuardState {
                inet: false,
                bridge: false,
            }),
            GuardMode::Auto,
        );
        assert_eq!(none.level, Level::Fail);
        assert!(none.detail.contains("NOT active") && none.fix.unwrap().contains("systemctl"));
        let half = g(
            Some(GuardState {
                inet: true,
                bridge: false,
            }),
            GuardMode::Auto,
        );
        assert_eq!(half.level, Level::Warn);
        assert_eq!(
            g(None, GuardMode::Auto).level,
            Level::Warn,
            "unreadable is not 'inactive'"
        );
        assert_eq!(g(Some(ACTIVE), GuardMode::Off).level, Level::Warn);
        assert!(g(Some(ACTIVE), GuardMode::Off).detail.contains("= false"));
    }

    #[test]
    fn forcing_the_guard_on_a_non_cloud_host_reports_it() {
        let l = lines(&obs(
            CloudProvider::Unknown,
            true,
            Some(ACTIVE),
            GuardMode::On,
        ));
        assert_eq!(l[0].level, Level::Skip);
        assert_eq!(l.last().unwrap().level, Level::Ok);
        assert!(l.iter().all(|l| l.name != "nested-virt"));
    }

    #[test]
    fn setup_checks_carry_the_fix_on_problems() {
        let o = obs(CloudProvider::Aws, false, Some(ACTIVE), GuardMode::Auto);
        let c = setup_checks(&o);
        let kvm = c.iter().find(|c| c.area == "cloud-kvm").unwrap();
        assert_eq!(kvm.light, Severity::Fail);
        assert!(kvm.next.as_deref().unwrap().contains(".metal"));
    }

    #[test]
    fn the_probe_lines_are_optional_and_never_red() {
        let mut o = obs(CloudProvider::Aws, true, Some(ACTIVE), GuardMode::Auto);
        o.probe = Probe::InstanceType("m8i.xlarge".into());
        let l = lines(&o);
        assert!(
            l.iter()
                .any(|l| l.name == "cloud-metadata" && l.detail.contains("m8i.xlarge"))
        );
        o.probe = Probe::Unavailable("no answer within 1s".into());
        let l = lines(&o);
        let m = l.iter().find(|l| l.name == "cloud-metadata").unwrap();
        assert_eq!(m.level, Level::Skip);
    }

    /// A tiny HTTP server that records each request and answers `answers[i]` to the i-th, then stops.
    async fn fake(answers: Vec<&'static str>) -> (String, Arc<Mutex<Vec<String>>>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s2 = seen.clone();
        tokio::spawn(async move {
            for a in answers {
                let (mut sock, _) = l.accept().await.unwrap();
                let mut buf = vec![0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap();
                s2.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf[..n]).to_string());
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{a}",
                    a.len()
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            }
        });
        (base, seen)
    }

    #[tokio::test]
    async fn aws_probe_uses_imdsv2_token_then_instance_type() {
        let (base, seen) = fake(vec!["TOKEN123", "m8i.xlarge"]).await;
        let t = probe_instance_type(CloudProvider::Aws, &base, Duration::from_secs(2)).await;
        assert_eq!(t.unwrap(), "m8i.xlarge");
        let s = seen.lock().unwrap().clone();
        assert!(s[0].starts_with("PUT /latest/api/token"), "{}", s[0]);
        assert!(
            s[0].to_ascii_lowercase()
                .contains("x-aws-ec2-metadata-token-ttl-seconds: 60")
        );
        assert!(s[1].starts_with("GET /latest/meta-data/instance-type"));
        assert!(
            s[1].to_ascii_lowercase()
                .contains("x-aws-ec2-metadata-token: token123")
        );
    }

    #[tokio::test]
    async fn gcp_probe_sends_the_flavor_header_and_keeps_the_last_segment() {
        let (base, seen) = fake(vec!["projects/123/machineTypes/n2-standard-4"]).await;
        let t = probe_instance_type(CloudProvider::Gcp, &base, Duration::from_secs(2)).await;
        assert_eq!(t.unwrap(), "n2-standard-4");
        let s = seen.lock().unwrap()[0].to_ascii_lowercase();
        assert!(s.contains("metadata-flavor: google"), "{s}");
        assert!(s.starts_with("get /computemetadata/v1/instance/machine-type"));
    }

    #[tokio::test]
    async fn azure_probe_sends_metadata_true() {
        let (base, seen) = fake(vec!["Standard_D4s_v5"]).await;
        let t = probe_instance_type(CloudProvider::Azure, &base, Duration::from_secs(2)).await;
        assert_eq!(t.unwrap(), "Standard_D4s_v5");
        let s = seen.lock().unwrap()[0].to_ascii_lowercase();
        assert!(
            s.contains("metadata: true") && s.contains("api-version="),
            "{s}"
        );
    }

    #[tokio::test]
    async fn an_unreachable_or_silent_endpoint_is_a_short_message() {
        // nothing listens on this port
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        drop(l);
        let e = probe_instance_type(CloudProvider::Gcp, &base, Duration::from_millis(300))
            .await
            .unwrap_err();
        assert!(!e.is_empty());
        // accepts but never answers: times out
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move {
            let _keep = l.accept().await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        });
        let e = probe_instance_type(CloudProvider::Gcp, &base, Duration::from_millis(200))
            .await
            .unwrap_err();
        assert!(e.contains("no answer"), "{e}");
        assert!(
            probe_instance_type(CloudProvider::Unknown, &base, Duration::from_millis(50))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn observe_without_the_flag_never_probes_and_reads_fixtures() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("sys/class/dmi/id");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("product_name"), "Google Compute Engine\n").unwrap();
        let o = observe_with(t.path(), false, GuardMode::Auto, true).await;
        assert_eq!(o.detection.provider, CloudProvider::Gcp);
        assert_eq!(o.probe, Probe::NotAsked);
        assert!(o.guard.is_none(), "a fixture root never runs nft");
        assert!(!o.virt.kvm_exists);
    }
}
