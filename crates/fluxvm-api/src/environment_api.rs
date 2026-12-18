// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! What already exists on the host, for Studio.
//!
//! * `GET /v1/environment` (any role): the Kubernetes distributions and container runtimes found on the host
//!   (`fluxvm_core::detect`), plus the ones FluxVM manages, each labelled `managed_by: "fluxvm" | "host"`. A read-only
//!   caller gets names, versions and states; an admin also gets paths (sockets, kubeconfig and data directories, binaries).
//! * `GET /v1/host/details` (any role): the machine itself (`fluxvm_core::host_details`); a read-only caller gets no
//!   addresses, MACs, directory paths or binary paths.
//! * `GET /v1/kube` and `GET /v1/docker` carry the same findings in a separate `detected` array. They are never mixed
//!   into `items` / `containers` and never mean FluxVM can manage them.
//!
//! The scan is cached for ten seconds (host details too), so a Studio that polls does not rescan. A running Kubernetes
//! API server on a loopback port gets one unauthenticated `GET /version`; a 401/403 is reported as "running, version
//! unknown". Credentials are only ever used for kubeconfigs the administrator lists under `[detect] extra_kubeconfigs`,
//! to read the version and the node list, and are never logged or returned.

use crate::{ApiResult, Role, TokenTenant};
use axum::{Extension, Json, extract::State};
use fluxvm_core::detect::{self, DetectConfig, Environment, ExecProbes, Finding, Os};
use fluxvm_core::host_details::{self, HostDetails};
use fluxvm_scheduler::VmManager;
use serde::Serialize;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

const TTL: Duration = Duration::from_secs(10);

pub(crate) fn routes() -> axum::Router<Arc<VmManager>> {
    use axum::routing::get;
    axum::Router::new()
        .route("/v1/environment", get(get_environment))
        .route("/v1/host/details", get(get_host_details))
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The body of `GET /v1/environment`.
#[derive(Debug, Serialize, PartialEq)]
pub(crate) struct EnvironmentResponse {
    pub schema: u32,
    /// `linux` or `macos`: what this daemon runs on.
    pub platform: String,
    pub enabled: bool,
    pub scanned_at: u64,
    /// Kubernetes clusters: FluxVM's own (`managed_by: "fluxvm"`) and the ones found on the host.
    pub kubernetes: Vec<Finding>,
    /// Container runtimes and client tools: FluxVM's Docker engine VM and the ones found on the host.
    pub runtimes: Vec<Finding>,
    /// Plain-language lines the UI can show as they are.
    pub summary: Vec<String>,
}

struct Cache<T>(Mutex<Option<(Instant, Arc<T>)>>);

static ENV: Cache<Environment> = Cache(Mutex::const_new(None));
static HOST: Cache<HostDetails> = Cache(Mutex::const_new(None));

/// Host-only findings, scanned and probed at most every ten seconds.
async fn host_findings(m: &VmManager) -> Arc<Environment> {
    let mut g = ENV.0.lock().await;
    if let Some((at, v)) = g.as_ref()
        && at.elapsed() < TTL
    {
        return v.clone();
    }
    let cfg = m.cfg.detect.clone();
    let env = scan_and_probe(&cfg).await;
    let env = Arc::new(env);
    *g = Some((Instant::now(), env.clone()));
    env
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

async fn scan_and_probe(cfg: &DetectConfig) -> Environment {
    let c = cfg.clone();
    let h = home();
    let mut env = tokio::task::spawn_blocking(move || {
        detect::scan(
            Path::new("/"),
            h.as_deref(),
            Os::current(),
            &c,
            &ExecProbes,
            now(),
        )
    })
    .await
    .unwrap_or_else(|_| {
        detect::scan(
            Path::new("/nonexistent"),
            None,
            Os::current(),
            &DetectConfig {
                enabled: false,
                ..Default::default()
            },
            &ExecProbes,
            now(),
        )
    });
    if !cfg.enabled {
        return env;
    }
    for f in env.kubernetes.iter_mut().filter(|f| f.state == "running") {
        probe_api(f).await;
    }
    for path in &cfg.extra_kubeconfigs {
        read_extra(&mut env, path).await;
    }
    env
}

/// One unauthenticated `GET /version` on the loopback ports the distribution uses. Nothing is sent but the request.
async fn probe_api(f: &mut Finding) {
    let Ok(client) = reqwest::Client::builder()
        .no_proxy()
        .danger_accept_invalid_certs(true)
        .connect_timeout(Duration::from_millis(800))
        .timeout(Duration::from_secs(2))
        .build()
    else {
        return;
    };
    let mut verdict = "unreachable";
    for port in f.api_ports.clone() {
        match client
            .get(format!("https://127.0.0.1:{port}/version"))
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => {
                verdict = "healthy";
                if let Ok(v) = r.json::<serde_json::Value>().await
                    && let Some(g) = v["gitVersion"].as_str().filter(|g| {
                        g.len() <= 40
                            && g.chars()
                                .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c))
                    })
                {
                    f.version = Some(g.to_owned());
                }
                break;
            }
            Ok(r) if r.status().as_u16() == 401 || r.status().as_u16() == 403 => {
                verdict = "needs-login";
                // Keep the reason the binary gave no version (`detect` set it), when there is one.
                let why = f.note.take().filter(|_| f.version.is_none());
                f.note = Some(if f.version.is_some() {
                    "Running. The API server asks for a login, so the node count is unknown: name its kubeconfig under [detect] extra_kubeconfigs to read it.".into()
                } else {
                    let base = "Running, version unknown: the API server asks for a login. Name its kubeconfig under [detect] extra_kubeconfigs to read the version and node count.";
                    match why {
                        Some(w) => format!("{base} {w}"),
                        None => base.into(),
                    }
                });
                break;
            }
            Ok(_) => verdict = "unhealthy",
            Err(_) => {}
        }
    }
    f.api = Some(verdict.into());
}

/// The kubeconfig fields used: client certificate (as `fluxctl kube` writes) or a bearer token.
#[derive(Debug, PartialEq)]
struct Login {
    server: SocketAddr,
    ca: Option<Vec<u8>>,
    cert: Option<Vec<u8>>,
    token: Option<String>,
}

fn parse_login(text: &str) -> Option<Login> {
    use base64::Engine;
    let field = |key: &str| {
        text.lines()
            .map(str::trim)
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
            .map(|v| v.trim().trim_matches('"').to_owned())
    };
    let b64 = |key: &str| {
        field(key).and_then(|v| base64::engine::general_purpose::STANDARD.decode(v).ok())
    };
    let server: SocketAddr = field("server")?
        .strip_prefix("https://")?
        .trim_end_matches('/')
        .parse()
        .ok()?;
    if !server.ip().is_loopback() {
        return None;
    }
    let cert = match (b64("client-certificate-data"), b64("client-key-data")) {
        (Some(mut c), Some(k)) => {
            c.push(b'\n');
            c.extend(k);
            Some(c)
        }
        _ => None,
    };
    Some(Login {
        server,
        ca: b64("certificate-authority-data"),
        cert,
        token: field("token"),
    })
}

/// Reads one admin-listed kubeconfig and asks its cluster for the version and the nodes (two GETs). Loopback only.
async fn read_extra(env: &mut Environment, path: &Path) {
    let Ok(text) = tokio::fs::read_to_string(path).await else {
        return;
    };
    let Some(login) = parse_login(&text) else {
        return;
    };
    let mut b = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(5))
        .resolve(crate::kube::API_NAME, login.server);
    b = match &login.ca {
        Some(ca) => match reqwest::Certificate::from_pem(ca) {
            Ok(c) => b.tls_certs_only([c]),
            Err(_) => return,
        },
        None => return,
    };
    if let Some(id) = &login.cert {
        match reqwest::Identity::from_pem(id) {
            Ok(i) => b = b.identity(i),
            Err(_) => return,
        }
    }
    let Ok(client) = b.build() else { return };
    let get = |p: &'static str| {
        let mut r = client.get(format!(
            "https://{}:{}{p}",
            crate::kube::API_NAME,
            login.server.port()
        ));
        if let Some(t) = &login.token {
            r = r.bearer_auth(t);
        }
        async move {
            r.send()
                .await
                .ok()?
                .error_for_status()
                .ok()?
                .json::<serde_json::Value>()
                .await
                .ok()
        }
    };
    let (version, nodes) = tokio::join!(get("/version"), get("/api/v1/nodes"));
    let nodes_n = nodes
        .as_ref()
        .and_then(|n| n["items"].as_array().map(|a| a.len() as u32));
    let ready = nodes.as_ref().and_then(|n| n["items"].as_array()).map(|a| {
        a.iter()
            .filter(|n| crate::kube::simplify_node(n)["ready"] == true)
            .count() as u32
    });
    let ver = version
        .as_ref()
        .and_then(|v| v["gitVersion"].as_str().map(str::to_owned));
    let port = login.server.port();
    let target = env
        .kubernetes
        .iter_mut()
        .find(|f| f.state == "running" && f.api_ports.contains(&port));
    match target {
        Some(f) => {
            if ver.is_some() {
                f.version = ver;
            }
            f.nodes = nodes_n;
            f.ready_nodes = ready;
            f.note = None;
            f.api = Some("healthy".into());
            f.detected_by
                .push("kubeconfig listed under [detect] extra_kubeconfigs".into());
        }
        None => {
            if version.is_none() && nodes_n.is_none() {
                return;
            }
            env.kubernetes.push(Finding {
                kind: "kubernetes".into(),
                id: "kubeconfig".into(),
                name: "Kubernetes (from a listed kubeconfig)".into(),
                flavor: None,
                version: ver,
                state: "running".into(),
                detected_by: vec!["kubeconfig listed under [detect] extra_kubeconfigs".into()],
                managed_by: "host".into(),
                studio: "Read-only here: FluxVM did not create it.".into(),
                api: Some("healthy".into()),
                nodes: nodes_n,
                ready_nodes: ready,
                note: None,
                units: vec![],
                paths: vec![],
                api_ports: vec![],
            });
        }
    }
}

/// FluxVM's own clusters and Docker engine VM, as findings with `managed_by: "fluxvm"`.
async fn managed(m: &Arc<VmManager>) -> (Vec<Finding>, Vec<Finding>) {
    let vms = m.list().await;
    let mk =
        |kind: &str, id: &str, name: String, state: String, by: String, studio: &str| Finding {
            kind: kind.into(),
            id: id.into(),
            name,
            flavor: None,
            version: None,
            state,
            detected_by: vec![by],
            managed_by: "fluxvm".into(),
            studio: studio.into(),
            api: None,
            nodes: None,
            ready_nodes: None,
            note: None,
            units: vec![],
            paths: vec![],
            api_ports: vec![],
        };
    let mut kube = vec![];
    for (name, nodes) in crate::kube::group(&vms) {
        let up = nodes
            .iter()
            .find(|v| v.name == name)
            .is_some_and(|v| v.status == fluxvm_core::model::VmStatus::Running);
        let mut f = mk(
            "kubernetes",
            "fluxvm-k3s",
            name,
            if up { "running" } else { "stopped" }.into(),
            "FluxVM VM label fluxvm.kube".into(),
            "Managed by FluxVM: open it on the Kubernetes page.",
        );
        f.nodes = Some(nodes.len() as u32);
        kube.push(f);
    }
    let mut rt = vec![];
    if let Some(v) = vms
        .iter()
        .find(|v| v.labels.contains_key("fluxvm.docker-engine"))
    {
        rt.push(mk(
            "container-runtime",
            "fluxvm-docker-engine",
            v.name.clone(),
            crate::kube::status_name(&v.status).to_owned(),
            "FluxVM engine VM".into(),
            "Managed by FluxVM: `docker build` runs here, builds appear on the Docker page.",
        ));
    }
    (kube, rt)
}

fn summary(platform: &str, kube: &[Finding], rt: &[Finding]) -> Vec<String> {
    let mut out = vec![];
    let host_k: Vec<&Finding> = kube.iter().filter(|f| f.managed_by == "host").collect();
    let own_k = kube.iter().filter(|f| f.managed_by == "fluxvm").count();
    for k in &host_k {
        out.push(format!(
            "{} is {} on this host{}. FluxVM did not create it, so it is shown read-only.{}",
            k.name,
            k.state,
            k.version
                .as_ref()
                .map(|v| format!(" ({v})"))
                .unwrap_or_default(),
            if own_k == 0 {
                " Use `fluxctl kube up` to create a cluster FluxVM manages."
            } else {
                ""
            }
        ));
    }
    let engine = rt.iter().any(|f| f.managed_by == "fluxvm");
    let found: Vec<String> = rt
        .iter()
        .filter(|f| f.managed_by == "host" && f.kind == "container-runtime")
        .map(|f| f.name.clone())
        .collect();
    if !found.is_empty() {
        out.push(format!(
            "{} found on this {} (not managed by FluxVM).{}",
            found.join(", "),
            if platform == "macos" { "Mac" } else { "host" },
            if engine { "" } else { " FluxVM's own engine does not exist yet: `fluxctl docker up` creates it, then `docker build` runs on it and builds appear in Studio." }
        ));
    }
    out
}

async fn build(m: &Arc<VmManager>, admin: bool, tenant: bool) -> EnvironmentResponse {
    let host = host_findings(m).await;
    let platform = Os::current().label().to_owned();
    let mut kubernetes = vec![];
    let mut runtimes = vec![];
    if !tenant {
        let (k, r) = managed(m).await;
        kubernetes = k;
        runtimes = r;
        kubernetes.extend(host.kubernetes.iter().cloned());
        runtimes.extend(host.runtimes.iter().cloned());
        if !admin {
            kubernetes
                .iter_mut()
                .chain(runtimes.iter_mut())
                .for_each(Finding::redact);
        }
    }
    let summary = summary(&platform, &kubernetes, &runtimes);
    EnvironmentResponse {
        schema: detect::SCHEMA,
        platform,
        enabled: host.enabled,
        scanned_at: host.scanned_at,
        kubernetes,
        runtimes,
        summary,
    }
}

/// `GET /v1/environment`.
pub(crate) async fn get_environment(
    State(m): State<Arc<VmManager>>,
    Extension(role): Extension<Role>,
    token_tenant: Option<Extension<TokenTenant>>,
) -> ApiResult<Json<EnvironmentResponse>> {
    Ok(Json(
        build(&m, role == Role::Admin, token_tenant.is_some()).await,
    ))
}

/// The host-labelled Kubernetes findings for `/v1/kube`'s `detected` array (empty for a tenant token or a read-only role's paths).
pub(crate) async fn detected_kube(m: &Arc<VmManager>, admin: bool, tenant: bool) -> Vec<Finding> {
    if tenant {
        return vec![];
    }
    let mut v = host_findings(m).await.kubernetes.clone();
    if !admin {
        v.iter_mut().for_each(Finding::redact);
    }
    v
}

/// The host-labelled runtimes for `/v1/docker`'s `detected` array.
pub(crate) async fn detected_runtimes(m: &Arc<VmManager>, admin: bool) -> Vec<Finding> {
    let mut v = host_findings(m).await.runtimes.clone();
    if !admin {
        v.iter_mut().for_each(Finding::redact);
    }
    v
}

fn host_ctx(m: &VmManager) -> host_details::Context {
    let c = &m.cfg;
    let tool = |name: &str, bin: &str| (name.to_owned(), bin.to_owned());
    let mut required = vec![
        tool("qemu", &c.qemu_binary),
        tool("qemu-img", &c.qemu_img_binary),
    ];
    if cfg!(target_os = "linux") {
        required.extend([
            tool("cloud-hypervisor", &c.cloud_hypervisor_binary),
            tool("firecracker", &c.firecracker_binary),
            tool("virtiofsd", &c.virtiofsd_binary),
            tool("cloud-localds", &c.cloud_localds_binary),
        ]);
    }
    let optional = [
        "k3s-server",
        "k3s",
        "rke2",
        "podman",
        "containerd",
        "docker",
        "kubectl",
    ]
    .iter()
    .map(|n| tool(n, n))
    .collect();
    host_details::Context {
        now: now(),
        dirs: vec![
            ("state".into(), c.state_dir.clone()),
            ("run".into(), c.run_dir.clone()),
        ],
        required_tools: required,
        optional_tools: optional,
        ifaddrs: host_details::ifaddrs(),
        ifnames: host_details::ifnames(),
    }
}

async fn host_details_cached(m: &Arc<VmManager>) -> Arc<HostDetails> {
    let mut g = HOST.0.lock().await;
    if let Some((at, v)) = g.as_ref()
        && at.elapsed() < TTL
    {
        return v.clone();
    }
    let ctx = host_ctx(m);
    let d =
        tokio::task::spawn_blocking(move || host_details::collect_current(&ctx, &ExecProbes)).await;
    let d = Arc::new(d.unwrap_or_else(|_| {
        host_details::collect_linux(
            Path::new("/nonexistent"),
            &host_details::Context::default(),
            &ExecProbes,
            &[],
        )
    }));
    *g = Some((Instant::now(), d.clone()));
    d
}

/// `GET /v1/host/details`.
pub(crate) async fn get_host_details(
    State(m): State<Arc<VmManager>>,
    Extension(role): Extension<Role>,
) -> ApiResult<Json<HostDetails>> {
    let mut d = (*host_details_cached(&m).await).clone();
    if role != Role::Admin {
        d.redact();
    }
    Ok(Json(d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kubeconfig_login_is_loopback_only() {
        let t = "clusters:\n- cluster:\n    server: https://127.0.0.1:6443\n    certificate-authority-data: QQ==\nusers:\n- user:\n    token: abc\n";
        let l = parse_login(t).unwrap();
        assert_eq!(l.server.port(), 6443);
        assert_eq!(l.token.as_deref(), Some("abc"));
        assert!(l.cert.is_none());
        assert!(parse_login("server: https://10.0.0.5:6443\n").is_none());
        assert!(parse_login("server: https://example.com:6443\n").is_none());
    }

    #[test]
    fn summary_wording() {
        let k = Finding {
            kind: "kubernetes".into(),
            id: "k3s".into(),
            name: "Kubeza (k3s)".into(),
            flavor: Some("kubeza".into()),
            version: Some("v1.36.6+k3s1".into()),
            state: "running".into(),
            detected_by: vec![],
            managed_by: "host".into(),
            studio: String::new(),
            api: None,
            nodes: None,
            ready_nodes: None,
            note: None,
            units: vec![],
            paths: vec![],
            api_ports: vec![],
        };
        let mut p = k.clone();
        p.kind = "container-runtime".into();
        p.name = "Podman".into();
        let s = summary("linux", &[k], &[p]);
        assert!(
            s[0].contains("Kubeza (k3s) is running on this host (v1.36.6+k3s1)")
                && s[0].contains("fluxctl kube up")
        );
        assert!(s[1].contains("Podman found on this host") && s[1].contains("fluxctl docker up"));
        assert!(summary("macos", &[], &[]).is_empty());
    }

    use axum::{
        body::Body,
        http::{Request, header},
    };
    use fluxvm_core::config::{ApiToken, AuthConfig, Config};
    use tower::ServiceExt;

    async fn json(detect_enabled: bool, uri: &str, token: &str) -> (u16, serde_json::Value) {
        let dir = Box::leak(Box::new(tempfile::tempdir().unwrap()));
        let cfg = Config {
            state_dir: dir.path().join("state"),
            run_dir: dir.path().join("run"),
            detect: DetectConfig {
                enabled: detect_enabled,
                ..Default::default()
            },
            auth: AuthConfig {
                tokens: vec![
                    ApiToken {
                        token: "adm".into(),
                        role: Role::Admin,
                        name: None,
                        tenant: None,
                    },
                    ApiToken {
                        token: "ro".into(),
                        role: Role::ReadOnly,
                        name: None,
                        tenant: None,
                    },
                    ApiToken {
                        token: "ten".into(),
                        role: Role::Admin,
                        name: None,
                        tenant: Some("acme".into()),
                    },
                ],
                ..Default::default()
            },
            ..Config::default()
        };
        let m = VmManager::new(cfg).unwrap();
        let req = Request::builder()
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        let resp = crate::router(m).oneshot(req).await.unwrap();
        let st = resp.status().as_u16();
        let b = axum::body::to_bytes(resp.into_body(), 1 << 22)
            .await
            .unwrap();
        (
            st,
            serde_json::from_slice(&b).unwrap_or(serde_json::Value::Null),
        )
    }

    /// The ONE shape the UI mock must return: this test fails if the Rust struct and the committed golden differ.
    /// Regenerate with `UPDATE_GOLDEN=1 cargo test -p fluxvm-api environment_golden`.
    #[test]
    fn environment_golden() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        let put = |rel: &str, text: &str| {
            let p = r.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        put(
            "etc/systemd/system/zkube-server.service",
            "[Unit]\nDescription=Zyvor Kubeza server (upstream K3s v1.3x)\n[Service]\nExecStart=/usr/local/bin/k3s-server server\n",
        );
        put(
            "etc/systemd/system/zkube-ui.service",
            "[Unit]\nDescription=Zyvor Kubeza console\n",
        );
        put(
            "lib/systemd/system/containerd.service",
            "[Unit]\nDescription=containerd\n",
        );
        put(
            "lib/systemd/system/podman.socket",
            "[Unit]\nDescription=Podman API Socket\n",
        );
        put("usr/local/bin/k3s-server", "#!/bin/sh\n");
        put("usr/bin/podman", "#!/bin/sh\n");
        for b in ["usr/local/bin/k3s-server", "usr/bin/podman"] {
            std::fs::set_permissions(r.join(b), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        put("etc/rancher/k3s/k3s.yaml", "x");
        for u in [
            "zkube-server.service",
            "zkube-ui.service",
            "containerd.service",
        ] {
            put(
                &format!("sys/fs/cgroup/system.slice/{u}/cgroup.procs"),
                "100\n",
            );
        }
        put("proc/100/comm", "k3s-server\n");
        let _a = std::os::unix::net::UnixListener::bind({
            std::fs::create_dir_all(r.join("run/k3s/containerd")).unwrap();
            r.join("run/k3s/containerd/containerd.sock")
        })
        .unwrap();
        let _b = std::os::unix::net::UnixListener::bind({
            std::fs::create_dir_all(r.join("run/podman")).unwrap();
            r.join("run/podman/podman.sock")
        })
        .unwrap();
        struct P;
        impl detect::Probes for P {
            fn version_of(&self, b: &Path) -> Option<String> {
                match b.file_name()?.to_str()? {
                    "k3s-server" => Some("v1.36.6+k3s1".into()),
                    "podman" => Some("5.7.0".into()),
                    _ => None,
                }
            }
        }
        let env = detect::scan(r, None, Os::Linux, &DetectConfig::default(), &P, 0);
        let mut kubernetes = env.kubernetes.clone();
        // The fixture files belong to whoever runs the test (501 on a Mac, 1001 on CI): pin the owner.
        let mut runtimes = env.runtimes.clone();
        for f in kubernetes.iter_mut().chain(runtimes.iter_mut()) {
            for p in f.paths.iter_mut().filter(|p| p.owner_uid.is_some()) {
                p.owner_uid = Some(1000);
            }
        }
        kubernetes[0].api = Some("needs-login".into());
        kubernetes[0].note = Some("Running. The API server asks for a login, so the node count is unknown: name its kubeconfig under [detect] extra_kubeconfigs to read it.".into());
        let sum = summary("linux", &kubernetes, &runtimes);
        let resp = EnvironmentResponse {
            schema: detect::SCHEMA,
            platform: "linux".into(),
            enabled: true,
            scanned_at: 0,
            kubernetes,
            runtimes,
            summary: sum,
        };
        let text = serde_json::to_string_pretty(&resp).unwrap() + "\n";
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../ui/dev/fixture/environment-linux.json");
        if std::env::var_os("UPDATE_GOLDEN").is_some() {
            std::fs::write(&path, &text).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(&path).unwrap_or_default(),
            text,
            "golden differs: UPDATE_GOLDEN=1"
        );
    }

    #[tokio::test]
    async fn environment_endpoint_roles_and_tenants() {
        let (st, v) = json(false, "/v1/environment", "ro").await;
        assert_eq!(st, 200);
        assert_eq!(v["enabled"], false);
        assert!(
            v["kubernetes"].as_array().unwrap().is_empty()
                && v["runtimes"].as_array().unwrap().is_empty()
        );
        assert_eq!(v["platform"], Os::current().label());
        let (st, v) = json(false, "/v1/environment", "ten").await;
        assert_eq!(st, 200);
        assert!(v["kubernetes"].as_array().unwrap().is_empty());
        assert_eq!(json(false, "/v1/environment", "nope").await.0, 401);
    }

    #[tokio::test]
    async fn kube_and_docker_carry_detected_separately() {
        let (st, v) = json(false, "/v1/kube", "ro").await;
        assert_eq!(st, 200);
        assert_eq!(v["items"], serde_json::json!([]));
        assert_eq!(v["detected"], serde_json::json!([]));
        let (st, v) = json(false, "/v1/docker", "adm").await;
        assert_eq!(st, 200);
        assert_eq!(v["detected"], serde_json::json!([]));
        assert_eq!(v["engine"]["vm"], serde_json::Value::Null);
        assert_eq!(v["containers"], serde_json::json!([]));
        assert_eq!(json(false, "/v1/docker", "ro").await.0, 403);
    }

    #[tokio::test]
    async fn host_details_endpoint_redacts_for_read_only() {
        let (st, ro) = json(false, "/v1/host/details", "ro").await;
        assert_eq!(st, 200);
        assert_eq!(ro["platform"], Os::current().label());
        assert!(ro["readiness"]["verdict"].is_string());
        for n in ro["network"].as_array().unwrap() {
            assert!(n["addresses"].as_array().unwrap().is_empty() && n["mac"].is_null());
        }
        for v in ro["storage"]["volumes"].as_array().unwrap() {
            assert!(v["path"].is_null());
        }
        let (_, adm) = json(false, "/v1/host/details", "adm").await;
        assert!(
            adm["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["state"] == "found" && t["path"].is_string())
                || adm["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|t| t["state"] == "missing")
        );
    }

    #[test]
    fn response_shape_is_stable() {
        let r = EnvironmentResponse {
            schema: 1,
            platform: "linux".into(),
            enabled: true,
            scanned_at: 5,
            kubernetes: vec![],
            runtimes: vec![],
            summary: vec![],
        };
        let v = serde_json::to_value(&r).unwrap();
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "enabled",
                "kubernetes",
                "platform",
                "runtimes",
                "scanned_at",
                "schema",
                "summary"
            ]
        );
    }
}
