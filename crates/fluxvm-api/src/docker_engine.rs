// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Docker Engine API subset on a unix socket.
//!
//! Maps containers to OCI sandboxes (a microVM each, or a native Linux container) and images to the FluxVM OCI cache.
//! Supported CLI: `docker pull|images|run|ps|rm|logs|exec|stop`.
//! Also: `restart|kill|pause|unpause|top|stats|rename|events|network ls|volume ls`.
//! List `filters` are honoured or refused (`filters`), never ignored.
//! `docker build` is forwarded to the FluxVM Mac builder (`docker_build`). Not supported (a Docker-shaped error says what to do): Compose, user-defined networks, named volumes; bind mounts only for a native Linux container.

use axum::{
    Json, Router,
    body::Body,
    extract::{Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use fluxvm_core::model::{VmPatch, VmRecord, VmStatus};
use fluxvm_guest_protocol::{AgentResponse, ExecProcess, ExecRunAs};
use fluxvm_oci_init::{config::ExitPolicy, supervise::RestartPolicy};
use fluxvm_scheduler::{
    SandboxCreateRequest, VmManager,
    oci_images::OciImageEntry,
    oci_sandbox::{OCI_IMAGE_LABEL, OciSandboxSpec, ProcessState, process_state},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path as FsPath, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::net::UnixListener;
use uuid::Uuid;

// 1.44 is the oldest API the current docker CLI (v29) accepts ("API version 1.43 is not supported by this client").
const API_VERSION: &str = "1.44";
const DOCKER_VERSION: &str = "24.0.0-fluxvm";
const PLATFORM_NAME: &str = "FluxVM";

#[derive(Clone)]
struct DockerState {
    manager: Arc<VmManager>,
    execs: Arc<Mutex<BTreeMap<String, ExecSession>>>,
    build: Arc<crate::docker_build::BuildEngine>,
    containers: lifecycle::Tracker,
}

#[derive(Clone)]
struct ExecSession {
    container: Uuid,
    cmd: Vec<String>,
    env: Vec<String>,
    working_dir: Option<String>,
    user: Option<String>,
    running: bool,
    exit_code: Option<i32>,
}

#[derive(Debug)]
pub(crate) struct DockerError {
    status: StatusCode,
    message: String,
}

impl DockerError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
    fn bad(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }
    fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, message)
    }
    /// HTTP status and message (for adapters that re-map shim errors).
    pub(crate) fn into_parts(self) -> (StatusCode, String) {
        (self.status, self.message)
    }
}

impl From<anyhow::Error> for DockerError {
    fn from(e: anyhow::Error) -> Self {
        Self::bad(format!("{e:#}"))
    }
}

impl IntoResponse for DockerError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "message": self.message }))).into_response()
    }
}

pub(crate) type DockerResult<T> = Result<T, DockerError>;

/// Axum router for the Docker Engine API subset (no FluxVM bearer auth).
pub fn router(manager: Arc<VmManager>) -> Router {
    let engine = crate::docker_build::BuildEngine::new(
        Arc::new(crate::docker_build::FluxctlBuilder::new(None, None)),
        Arc::new(crate::docker_build::History::new(None)),
    );
    router_with_build(manager, Arc::new(engine))
}

/// [`router`] with the builder and the build history to use for `docker build` (tests pass a fake builder).
pub fn router_with_build(
    manager: Arc<VmManager>,
    build: Arc<crate::docker_build::BuildEngine>,
) -> Router {
    routes(DockerState::new(manager, build))
}

impl DockerState {
    fn new(manager: Arc<VmManager>, build: Arc<crate::docker_build::BuildEngine>) -> Self {
        Self {
            manager,
            execs: Arc::new(Mutex::new(BTreeMap::new())),
            build,
            containers: lifecycle::Tracker::default(),
        }
    }
}

fn routes(state: DockerState) -> Router {
    let routes = Router::new()
        .route("/_ping", get(ping))
        .route("/version", get(version))
        .route("/info", get(info))
        .route("/containers/json", get(containers_list))
        .route("/containers/create", post(containers_create))
        .route("/containers/{id}/json", get(containers_inspect))
        .route("/containers/{id}/start", post(lifecycle::containers_start))
        .route("/containers/{id}/stop", post(lifecycle::containers_stop))
        .route("/containers/{id}/wait", post(lifecycle::containers_wait))
        .route("/containers/{id}/logs", get(lifecycle::containers_logs))
        .route(
            "/containers/{id}/attach",
            post(lifecycle::containers_attach),
        )
        .route("/containers/{id}/exec", post(containers_exec_create))
        .route("/containers/{id}", delete(lifecycle::containers_delete))
        // There is no terminal to resize; the CLI reports an error answer to the user.
        .route("/containers/{id}/resize", post(resize))
        .route("/exec/{id}/resize", post(resize))
        .route("/exec/{id}/start", post(lifecycle::exec_start))
        .route("/exec/{id}/json", get(exec_inspect))
        .route("/images/json", get(images_list))
        .route("/images/create", post(images_create))
        .route(
            "/images/load",
            post(images_load).layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route("/images/{name}", delete(images_delete))
        .route("/containers/{id}/restart", post(extra::containers_restart))
        .route("/containers/{id}/kill", post(extra::containers_kill))
        .route("/containers/{id}/pause", post(extra::containers_pause))
        .route("/containers/{id}/unpause", post(extra::containers_unpause))
        .route("/containers/{id}/top", get(extra::containers_top))
        .route("/containers/{id}/stats", get(extra::containers_stats))
        .route("/containers/{id}/rename", post(extra::containers_rename))
        .route("/events", get(extra::events_route))
        .route("/networks", get(extra::networks_list))
        .route("/networks/create", post(extra::networks_create))
        .route("/networks/{id}", get(extra::networks_inspect))
        .route("/volumes", get(extra::volumes_list))
        .route("/volumes/create", post(extra::volumes_create))
        .route(
            "/volumes/{name}",
            get(extra::volume_missing).delete(extra::volume_missing),
        )
        .route(
            "/build",
            post(build::build).layer(axum::extract::DefaultBodyLimit::disable()),
        )
        .route("/grpc", post(build::buildkit))
        .route("/session", post(build::buildkit))
        .fallback(extra::fallback)
        .method_not_allowed_fallback(extra::fallback)
        .with_state(state);
    // The version prefix (`/v1.43/...`) must be removed before routing, so the middleware wraps the whole router.
    use tower_layer::Layer as _;
    Router::new().fallback_service(middleware::from_fn(strip_api_version).layer(routes))
}

/// Bind `{path}` and serve the Docker shim until the process exits.
pub async fn serve_unix(
    path: PathBuf,
    manager: Arc<VmManager>,
    build: Arc<crate::docker_build::BuildEngine>,
) -> anyhow::Result<()> {
    let listener = bind_socket(&path).await?;
    tracing::info!(path = %path.display(), "Docker Engine API listening");
    let state = DockerState::new(manager, build);
    lifecycle::resume_auto_remove(state.clone()).await;
    axum::serve(listener, routes(state)).await?;
    Ok(())
}

/// Bind `path` with mode `0600`, replacing a stale socket. A socket that still accepts connections belongs to
/// another running daemon and is left alone.
async fn bind_socket(path: &std::path::Path) -> anyhow::Result<UnixListener> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    if tokio::net::UnixStream::connect(path).await.is_ok() {
        anyhow::bail!(
            "{} is already served by another process; not replacing it",
            path.display()
        );
    }
    let _ = tokio::fs::remove_file(path).await;
    let listener = UnixListener::bind(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(listener)
}

/// Spawn [`serve_unix`] when `cfg.docker_sock_path()` is set.
pub fn spawn_if_configured(manager: Arc<VmManager>, cfg: &fluxvm_core::config::Config) {
    let Some(path) = cfg.docker_sock_path() else {
        return;
    };
    // `docker build` goes to `fluxctl mac build` against this daemon: its address and an admin token travel in the child's
    // environment, never on a command line.
    let url = {
        let scheme = if cfg.tls.enabled() { "https" } else { "http" };
        let listen = cfg
            .listen
            .replace("0.0.0.0", "127.0.0.1")
            .replace("[::]", "[::1]");
        (!listen.is_empty()).then(|| format!("{scheme}://{listen}"))
    };
    let token = cfg
        .auth
        .tokens
        .iter()
        .find(|t| t.role == fluxvm_core::config::Role::Admin)
        .map(|t| t.token.clone());
    let history = crate::docker_build::History::new(
        path.parent()
            .map(|d| d.join(crate::docker_build::HISTORY_FILE)),
    );
    let mut engine = crate::docker_build::BuildEngine::new(
        Arc::new(crate::docker_build::FluxctlBuilder::new(url, token)),
        Arc::new(history),
    );
    engine.socket = Some(path.clone());
    let engine = Arc::new(engine);
    crate::docker_build::set_global(engine.clone());
    tokio::spawn(async move {
        if let Err(e) = serve_unix(path, manager, engine).await {
            tracing::error!(error = %e, "Docker Engine API socket exited");
        }
    });
}

async fn strip_api_version(mut req: Request, next: Next) -> Response {
    let path = req.uri().path().to_owned();
    if let Some(stripped) = strip_version_prefix(&path) {
        let new_pq = match req.uri().query() {
            Some(q) => format!("{stripped}?{q}"),
            None => stripped,
        };
        if let Ok(pq) = new_pq.parse::<axum::http::uri::PathAndQuery>() {
            let mut parts = req.uri().clone().into_parts();
            parts.path_and_query = Some(pq);
            if let Ok(uri) = Uri::from_parts(parts) {
                *req.uri_mut() = uri;
            }
        }
    }
    next.run(req).await
}

fn strip_version_prefix(path: &str) -> Option<String> {
    let rest = path.strip_prefix("/v")?;
    let (ver, after) = rest.split_once('/')?;
    if !ver.is_empty() && ver.chars().all(|c| c.is_ascii_digit() || c == '.') {
        Some(format!("/{after}"))
    } else {
        None
    }
}

fn docker_headers() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("Api-Version", HeaderValue::from_static(API_VERSION));
    h.insert("Docker-Experimental", HeaderValue::from_static("false"));
    h.insert("Ostype", HeaderValue::from_static("linux"));
    h.insert("Server", HeaderValue::from_static("FluxVM"));
    // The classic builder: the docker CLI then sends a plain `POST /build` and never tries BuildKit.
    h.insert("Builder-Version", HeaderValue::from_static("1"));
    h
}

async fn resize() -> StatusCode {
    StatusCode::OK
}

async fn ping() -> impl IntoResponse {
    let mut res = (StatusCode::OK, "OK").into_response();
    res.headers_mut().extend(docker_headers());
    res
}

async fn version(State(st): State<DockerState>) -> impl IntoResponse {
    let _ = &st;
    let body = json!({
        "Version": DOCKER_VERSION,
        "ApiVersion": API_VERSION,
        "MinAPIVersion": "1.24",
        "GitCommit": "fluxvm",
        "GoVersion": "go1.21",
        "Os": "linux",
        "Arch": std::env::consts::ARCH,
        "KernelVersion": PLATFORM_NAME,
        "Platform": { "Name": PLATFORM_NAME },
        "Components": []
    });
    let mut res = Json(body).into_response();
    res.headers_mut().extend(docker_headers());
    res
}

async fn info(State(st): State<DockerState>) -> impl IntoResponse {
    let containers = containers_with_state(&st.manager).await;
    let images = st.manager.oci_list().unwrap_or_default().len();
    let running = containers
        .iter()
        .filter(|(_, s)| *s == ProcessState::Running)
        .count();
    let stopped = containers.len().saturating_sub(running);
    let ncpu = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let body = json!({
        "ID": "fluxvm",
        "Containers": containers.len(),
        "ContainersRunning": running,
        "ContainersPaused": 0,
        "ContainersStopped": stopped,
        "Images": images,
        "Driver": "fluxvm-oci",
        "DriverStatus": [["Backend", "vz"], ["Isolation", "microVM"]],
        "MemoryLimit": true,
        "SwapLimit": false,
        "IPv4Forwarding": true,
        "Debug": false,
        "SystemTime": chrono::Utc::now().to_rfc3339(),
        "LoggingDriver": "json-file",
        "CgroupDriver": "none",
        "KernelVersion": PLATFORM_NAME,
        "OperatingSystem": "FluxVM (macOS host)",
        "OSType": "linux",
        "Architecture": std::env::consts::ARCH,
        "IndexServerAddress": "https://index.docker.io/v1/",
        "NCPU": ncpu,
        "MemTotal": 0,
        "DockerRootDir": st.manager.cfg.state_dir.join("oci").display().to_string(),
        "Name": "fluxvm",
        "Labels": ["com.zyvor.fluxvm=true"],
        "ExperimentalBuild": false,
        "ServerVersion": DOCKER_VERSION,
        "DefaultRuntime": "runc",
        "Runtimes": { "runc": { "path": "fluxvm-oci" } },
        "Swarm": { "LocalNodeState": "inactive" },
        "InitBinary": "fluxvm-oci-init",
        "SecurityOptions": ["name=fluxvm"],
        "ProductLicense": "LicenseRef-Zyvor-Production-2.0",
        "Warnings": [
            "FluxVM Docker API shim: containers are OCI sandboxes (one microVM each). build/compose/networks/bind-mounts are not supported."
        ]
    });
    let mut res = Json(body).into_response();
    res.headers_mut().extend(docker_headers());
    res
}

#[derive(Deserialize)]
struct ListQuery {
    #[serde(default)]
    all: Option<String>,
    limit: Option<i64>,
    filters: Option<String>,
    /// API versions before 1.24 narrowed the list with these; they are filters now.
    before: Option<String>,
    since: Option<String>,
}

async fn containers_list(
    State(st): State<DockerState>,
    Query(q): Query<ListQuery>,
) -> DockerResult<Json<Value>> {
    let all = match q.all.as_deref() {
        None | Some("false" | "0" | "") => false,
        Some("true" | "1") => true,
        _ => return Err(DockerError::bad("all must be true, false, 1 or 0")),
    };
    if q.before.is_some() || q.since.is_some() {
        return Err(DockerError::bad(
            "the `before` and `since` parameters are not supported; use --filter before=ID or since=ID",
        ));
    }
    let filter = filters::ContainerFilter::parse(&st.manager, q.filters.as_deref()).await?;
    let mut vms = containers_with_state(&st.manager).await;
    let limit = q.limit.filter(|n| *n > 0);
    if !all && limit.is_none() && !filter.includes_stopped() {
        vms.retain(|(_, state)| lifecycle::is_up(*state));
    }
    vms.sort_unstable_by_key(|(vm, _)| std::cmp::Reverse((vm.created_at, vm.id)));
    let limit = limit.map_or(usize::MAX, |n| usize::try_from(n).unwrap_or(usize::MAX));
    let mut items = Vec::new();
    for (vm, state) in &vms {
        if items.len() == limit {
            break;
        }
        let labels = filters::labels_of(vm).await?;
        if filter.matches(vm, *state, &labels) {
            items.push(container_summary(vm, *state, &labels));
        }
    }
    Ok(Json(Value::Array(items)))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CreateQuery {
    name: Option<String>,
}

/// The docker CLI (v29) sends `null` for empty lists and maps (`"Env": null`); read that as the default.
fn null_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// A query flag as Docker reads it: absent, empty, `0`, `no`, `false` and `none` are false, anything else is true.
/// The CLI sends `1`.
fn docker_flag(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        !matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "" | "0" | "no" | "false" | "none"
        )
    })
}

fn docker_bool<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    Ok(docker_flag(Option::<String>::deserialize(d)?.as_deref()))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ContainerCreateBody {
    #[serde(rename = "Image")]
    image: String,
    #[serde(rename = "Cmd")]
    cmd: Option<Vec<String>>,
    #[serde(rename = "Entrypoint")]
    entrypoint: Option<Value>,
    #[serde(rename = "Env", deserialize_with = "null_default")]
    env: Vec<String>,
    #[serde(rename = "WorkingDir", deserialize_with = "null_default")]
    working_dir: String,
    #[serde(rename = "User", deserialize_with = "null_default")]
    user: String,
    #[serde(rename = "Labels", deserialize_with = "null_default")]
    labels: BTreeMap<String, String>,
    #[serde(rename = "HostConfig", deserialize_with = "null_default")]
    host_config: HostConfigBody,
    #[serde(rename = "Tty", deserialize_with = "null_default")]
    tty: bool,
    #[serde(rename = "ExposedPorts", deserialize_with = "null_default")]
    exposed_ports: BTreeMap<String, Value>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct HostConfigBody {
    #[serde(rename = "PortBindings", deserialize_with = "null_default")]
    port_bindings: BTreeMap<String, Option<Vec<PortBinding>>>,
    #[serde(rename = "Memory", deserialize_with = "null_default")]
    memory: i64,
    #[serde(rename = "NanoCpus", deserialize_with = "null_default")]
    nano_cpus: i64,
    #[serde(rename = "AutoRemove", deserialize_with = "null_default")]
    auto_remove: bool,
    #[serde(rename = "Mounts", deserialize_with = "null_default")]
    mounts: Vec<Value>,
    #[serde(rename = "Binds", deserialize_with = "null_default")]
    binds: Vec<String>,
    #[serde(rename = "RestartPolicy", deserialize_with = "null_default")]
    restart_policy: RestartPolicyBody,
    /// `host` is the only mode that changes anything for a native container (the others get its loopback-only network).
    #[serde(rename = "NetworkMode", deserialize_with = "null_default")]
    network_mode: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct PortBinding {
    #[serde(rename = "HostIp")]
    host_ip: String,
    #[serde(rename = "HostPort")]
    host_port: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct RestartPolicyBody {
    #[serde(rename = "Name")]
    name: String,
}

fn map_create_request(
    body: ContainerCreateBody,
    name: Option<String>,
) -> DockerResult<SandboxCreateRequest> {
    if body.image.trim().is_empty() {
        return Err(DockerError::bad("Image is required"));
    }
    let bind_mounts = parse_bind_mounts(&body.host_config.binds, &body.host_config.mounts)?;
    let ports = port_bindings_to_specs(&body.host_config.port_bindings)?;
    let expose = exposed_ports_to_u16(&body.exposed_ports)?;
    let entrypoint = parse_string_or_vec(body.entrypoint);
    let memory_mib = if body.host_config.memory > 0 {
        Some(
            (body.host_config.memory as u64)
                .div_ceil(1024 * 1024)
                .max(512),
        )
    } else {
        None
    };
    let vcpus = if body.host_config.nano_cpus > 0 {
        Some(((body.host_config.nano_cpus as u64).div_ceil(1_000_000_000) as u8).max(1))
    } else {
        None
    };
    let restart = match body.host_config.restart_policy.name.as_str() {
        "always" | "unless-stopped" => RestartPolicy::Always,
        "on-failure" => RestartPolicy::OnFailure,
        _ => RestartPolicy::No,
    };
    let exit_policy = if body.host_config.auto_remove {
        ExitPolicy::Poweroff
    } else {
        ExitPolicy::Keep
    };
    let oci = OciSandboxSpec {
        image: body.image,
        platform: None,
        command: body.cmd,
        entrypoint,
        env: body.env,
        workdir: if body.working_dir.is_empty() {
            None
        } else {
            Some(body.working_dir)
        },
        user: if body.user.is_empty() {
            None
        } else {
            Some(body.user)
        },
        // Docker runs as the image's User, else root; the native runtime's own default is nobody.
        default_user: Some("0".into()),
        read_only_root: true,
        exit_policy,
        ports,
        expose,
        gateway_hosts: Vec::new(),
        restart,
        max_restarts: None,
        healthcheck: None,
        secret_env: BTreeMap::new(),
        networks: Vec::new(),
        hosts: Vec::new(),
        policy_override: false,
    };
    // The record's own labels are set by the OCI create path; `containers_create` keeps the Docker ones beside it.
    let _ = body.labels;
    // `trusted`: whoever can open a Docker socket here (mode 0600 in a 0700 directory) already controls the daemon, as with
    // Docker itself. It lets `auto` pick a native container on Linux; a Mac has none and keeps its microVM.
    let mut req: SandboxCreateRequest = serde_json::from_value(json!({ "trust": "trusted" }))
        .map_err(|e| DockerError::bad(format!("internal sandbox request defaults: {e}")))?;
    req.name = name;
    req.oci = Some(oci);
    req.vcpus = vcpus;
    req.memory_mib = memory_mib;
    if !bind_mounts.is_empty() {
        // Whether the runtime can honour them is only known after the choice: see `adjust_for_native`.
        req.container = Some(
            serde_json::from_value(json!({ "mounts": bind_mounts }))
                .map_err(|e| DockerError::bad(format!("internal container options: {e}")))?,
        );
    }
    Ok(req)
}

/// Option words of `-v SRC:DST:OPTS` that mean nothing to a native container (SELinux labels, consistency and propagation hints).
const IGNORED_BIND_OPTIONS: &[&str] = &[
    "z",
    "Z",
    "delegated",
    "cached",
    "consistent",
    "nocopy",
    "private",
    "rprivate",
    "shared",
    "rshared",
    "slave",
    "rslave",
];

/// Docker's `HostConfig.Binds` (`SRC:DST[:OPTS]`) and `HostConfig.Mounts` (`Type: bind`) as native bind mounts. A named volume,
/// a tmpfs or an anonymous volume is refused by name, not turned into something else.
fn parse_bind_mounts(binds: &[String], mounts: &[Value]) -> DockerResult<Vec<Value>> {
    let mut out = Vec::new();
    for b in binds {
        let parts: Vec<&str> = b.split(':').collect();
        let (src, dst, opts) = match parts.as_slice() {
            [src, dst] => (*src, *dst, ""),
            [src, dst, opts] => (*src, *dst, *opts),
            _ => return Err(DockerError::bad(format!("bind {b:?}: use SRC:DST[:ro]"))),
        };
        if !src.starts_with('/') {
            return Err(DockerError::bad(format!(
                "{src:?} is a named volume, which native Linux containers do not have yet; bind a host directory with an absolute path"
            )));
        }
        let mut read_only = false;
        for o in opts.split(',').filter(|o| !o.is_empty()) {
            match o {
                "ro" => read_only = true,
                "rw" => read_only = false,
                o if IGNORED_BIND_OPTIONS.contains(&o) => {}
                o => {
                    return Err(DockerError::bad(format!(
                        "bind {b:?}: the option {o:?} is not supported"
                    )));
                }
            }
        }
        out.push(json!({ "source": src, "target": dst, "read_only": read_only }));
    }
    for m in mounts {
        let kind = m["Type"].as_str().unwrap_or("volume");
        if kind != "bind" {
            return Err(DockerError::bad(format!(
                "mounts of type {kind:?} are not supported for native Linux containers; use a bind mount of a host directory"
            )));
        }
        let (Some(src), Some(dst)) = (m["Source"].as_str(), m["Target"].as_str()) else {
            return Err(DockerError::bad("a bind mount needs Source and Target"));
        };
        out.push(json!({
            "source": src,
            "target": dst,
            "read_only": m["ReadOnly"].as_bool().unwrap_or(false),
        }));
    }
    Ok(out)
}

/// Map a Docker `ContainerConfig` JSON body to a sandbox request, exactly as `POST /containers/create` here does
/// (shared with [`crate::docker_adapter`] so both Docker surfaces agree).
pub(crate) fn sandbox_request_from_json(
    body: Value,
    name: Option<String>,
) -> DockerResult<SandboxCreateRequest> {
    let body: ContainerCreateBody = serde_json::from_value(body)
        .map_err(|e| DockerError::bad(format!("invalid container config: {e}")))?;
    map_create_request(body, name)
}

/// What a native container is given or refused to match Docker. The microVM track (a Mac) keeps its read-only root and its port
/// relay, so a request is changed only here, after the runtime is known.
/// - Docker's root filesystem is writable.
/// - `--network host` becomes the native runtime's host network (trusted code only, which a Docker request is).
/// - Published ports have no network to land on yet: refused with what to do instead, not with a macOS message.
pub(crate) fn docker_semantics_for_runtime(
    m: &VmManager,
    req: &mut SandboxCreateRequest,
    host_network: bool,
) -> DockerResult<()> {
    let native = matches!(m.decide_runtime(req), Ok(Some(d)) if d.runtime.as_str() == "container");
    adjust_for_native(req, native, host_network)
}

fn adjust_for_native(
    req: &mut SandboxCreateRequest,
    native: bool,
    host_network: bool,
) -> DockerResult<()> {
    if !native {
        if req.container.as_ref().is_some_and(|c| !c.mounts.is_empty()) {
            return Err(DockerError::bad(
                "bind mounts are only supported for native Linux containers; on a Mac use named volumes via fluxctl",
            ));
        }
        return Ok(());
    }
    if let Some(oci) = req.oci.as_mut() {
        // `EXPOSE` / `ExposedPorts` only documents a port in Docker; `-p` is what publishes it (and the CLI sends both).
        oci.expose.clear();
        if host_network {
            // Docker drops published ports in host network mode: the container already listens on the host's addresses.
            oci.ports.clear();
        }
        oci.read_only_root = false;
    }
    if host_network {
        // keep the bind mounts (and anything else) the request already has
        let mut options = serde_json::to_value(req.container.clone().unwrap_or_default())
            .map_err(|e| DockerError::bad(format!("internal container options: {e}")))?;
        options["net"] = json!("host");
        req.container = Some(
            serde_json::from_value(options)
                .map_err(|e| DockerError::bad(format!("internal container options: {e}")))?,
        );
    }
    Ok(())
}

async fn containers_create(
    State(st): State<DockerState>,
    Query(q): Query<CreateQuery>,
    Json(body): Json<ContainerCreateBody>,
) -> DockerResult<impl IntoResponse> {
    if build::is_buildkit_image(&body.image) {
        return Err(build::buildkit_refusal());
    }
    if st.build.history.image_for(&body.image).is_some() {
        return Err(DockerError::new(
            StatusCode::NOT_IMPLEMENTED,
            format!(
                "{} is a macOS image that `docker build` made through FluxVM, and the Docker API cannot start macOS images yet. \
                 Run it with `fluxctl mac run {}` (add `-d` to keep it running).",
                body.image, body.image
            ),
        ));
    }
    let name = q
        .name
        .map(|n| n.trim_start_matches('/').to_string())
        .filter(|n| !n.is_empty());
    if let Some(name) = &name
        && let Some(other) = oci_containers(&st.manager)
            .await
            .into_iter()
            .find(|v| &v.name == name)
    {
        return Err(DockerError::new(
            StatusCode::CONFLICT,
            format!(
                "Conflict. The container name \"/{name}\" is already in use by container \"{}\". You have to remove (or rename) that container to be able to reuse that name.",
                docker_id(other.id)
            ),
        ));
    }
    let mut labels = BTreeMap::new();
    if body.tty {
        labels.insert(lifecycle::TTY_LABEL.to_string(), Some("true".to_string()));
    }
    if body.host_config.auto_remove {
        labels.insert(
            lifecycle::AUTO_REMOVE_LABEL.to_string(),
            Some("true".to_string()),
        );
    }
    let docker_labels = body.labels.clone();
    let host_network = body.host_config.network_mode == "host";
    let mut req = map_create_request(body, name)?;
    if let Some(oci) = req.oci.as_mut() {
        // A Docker container ends when its process does.
        oci.exit_policy = ExitPolicy::Poweroff;
    }
    docker_semantics_for_runtime(&st.manager, &mut req, host_network)?;
    // `docker run` attaches and waits between create and start, so create must not run the process.
    let vm = st
        .manager
        .create_sandbox_unstarted(req, None, Some("docker-api"))
        .await?;
    let labelled = async {
        filters::store_labels(&vm, &docker_labels).await?;
        if !labels.is_empty() {
            st.manager
                .patch(vm.id, VmPatch { name: None, labels })
                .await?;
        }
        anyhow::Ok(())
    };
    if let Err(e) = labelled.await {
        let _ = st.manager.delete(vm.id).await;
        return Err(e.into());
    }
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "Id": docker_id(vm.id),
            "Warnings": []
        })),
    ))
}

async fn containers_inspect(
    State(st): State<DockerState>,
    Path(id): Path<String>,
) -> DockerResult<Json<Value>> {
    let vm = resolve_container(&st.manager, &id).await?;
    let state = process_state(&vm).await;
    let labels = filters::labels_of(&vm).await?;
    Ok(Json(container_inspect(&vm, state, &labels)))
}

#[derive(Deserialize)]
struct StopQuery {
    t: Option<i64>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ExecCreateBody {
    #[serde(rename = "Cmd", deserialize_with = "null_default")]
    cmd: Vec<String>,
    #[serde(rename = "Env", deserialize_with = "null_default")]
    env: Vec<String>,
    #[serde(rename = "WorkingDir", deserialize_with = "null_default")]
    working_dir: String,
    #[serde(rename = "User", deserialize_with = "null_default")]
    user: String,
}

async fn containers_exec_create(
    State(st): State<DockerState>,
    Path(id): Path<String>,
    Json(body): Json<ExecCreateBody>,
) -> DockerResult<impl IntoResponse> {
    if body.cmd.is_empty() {
        return Err(DockerError::bad("Cmd is required"));
    }
    let vm = resolve_container(&st.manager, &id).await?;
    lifecycle::running_container(&st.manager, vm.id).await?;
    let exec_id = Uuid::new_v4().as_simple().to_string();
    st.execs.lock().unwrap().insert(
        exec_id.clone(),
        ExecSession {
            container: vm.id,
            cmd: body.cmd,
            env: body.env,
            working_dir: if body.working_dir.is_empty() {
                None
            } else {
                Some(body.working_dir)
            },
            user: if body.user.is_empty() {
                None
            } else {
                Some(body.user)
            },
            running: false,
            exit_code: None,
        },
    );
    Ok((StatusCode::CREATED, Json(json!({ "Id": exec_id }))))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct ExecStartBody {
    #[serde(rename = "Detach", deserialize_with = "null_default")]
    detach: bool,
    #[serde(rename = "Tty", deserialize_with = "null_default")]
    tty: bool,
}

async fn exec_inspect(
    State(st): State<DockerState>,
    Path(id): Path<String>,
) -> DockerResult<Json<Value>> {
    let session = st
        .execs
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .ok_or_else(|| DockerError::not_found(format!("No such exec instance: {id}")))?;
    Ok(Json(json!({
        "ID": id,
        "Running": session.running,
        "ExitCode": session.exit_code.unwrap_or(0),
        "ProcessConfig": {
            "entrypoint": session.cmd.first().cloned().unwrap_or_default(),
            "arguments": session.cmd.get(1..).unwrap_or(&[]),
            "privileged": false,
            "tty": false,
            "user": session.user.unwrap_or_default()
        },
        "OpenStdin": false,
        "OpenStderr": true,
        "OpenStdout": true,
        "ContainerID": docker_id(session.container)
    })))
}

#[derive(Deserialize)]
struct ImageListQuery {
    filters: Option<String>,
    /// The reference filter of API versions before 1.41.
    filter: Option<String>,
}

async fn images_list(
    State(st): State<DockerState>,
    Query(q): Query<ImageListQuery>,
) -> DockerResult<Json<Value>> {
    if q.filter.is_some() {
        return Err(DockerError::bad(
            "the `filter` parameter is not supported; use --filter reference=NAME",
        ));
    }
    let entries = st.manager.oci_list()?;
    let mut items: Vec<Value> = entries.iter().map(image_summary).collect();
    // Images built through this socket (macOS images in FluxVM's store), so `docker images` shows what `docker build` made.
    for (id, tags, created) in st.build.history.images() {
        items.push(json!({
            "Id": id, "RepoTags": tags, "RepoDigests": null, "Created": created as i64,
            "Size": 0, "SharedSize": -1, "VirtualSize": 0,
            "Labels": {"fluxvm.image": "macos"}, "Containers": -1
        }));
    }
    Ok(Json(Value::Array(filters::filter_images(
        items,
        q.filters.as_deref(),
    )?)))
}

#[derive(Deserialize)]
struct ImageCreateQuery {
    #[serde(rename = "fromImage")]
    from_image: Option<String>,
    tag: Option<String>,
    platform: Option<String>,
}

async fn images_create(
    State(st): State<DockerState>,
    Query(q): Query<ImageCreateQuery>,
) -> DockerResult<Response> {
    let image = q
        .from_image
        .ok_or_else(|| DockerError::bad("fromImage is required"))?;
    if build::is_buildkit_image(&image) {
        return Err(build::buildkit_refusal());
    }
    let reference = match q.tag.as_deref() {
        Some(t) if !t.is_empty() && !image.contains(':') && !image.contains('@') => {
            format!("{image}:{t}")
        }
        _ => image,
    };
    let platform = q.platform.filter(|p| !p.is_empty());
    let entry = st.manager.oci_pull(&reference, platform.as_deref()).await?;
    let lines = [
        json!({"status": format!("Pulling from {reference}")}),
        json!({"status": format!("Digest: {}", entry.manifest_digest)}),
        json!({"status": format!("Status: Image is up to date for {reference}")}),
    ];
    let mut body = String::new();
    for line in lines {
        body.push_str(&serde_json::to_string(&line).unwrap());
        body.push('\n');
    }
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap())
}

/// An uploaded archive, removed on every way out.
struct UploadFile(std::path::PathBuf);

impl Drop for UploadFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The largest `docker load` upload accepted.
const MAX_LOAD_BYTES: u64 = 32 * 1024 * 1024 * 1024;

/// `docker load`: the body is the tar from `docker save` (plain, gzip or zstd). The images are stored and their tags indexed, so
/// a later create of that tag finds them without a registry. The answer is Docker's stream of `{"stream": "Loaded image: ..."}`.
async fn images_load(State(st): State<DockerState>, body: Body) -> DockerResult<Response> {
    use tokio::io::AsyncWriteExt as _;
    let dir = st
        .manager
        .oci_scratch_dir()
        .map_err(|e| DockerError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    let path = dir.join(format!("load-{}.tar", Uuid::new_v4()));
    let upload = UploadFile(path.clone());
    let mut f = tokio::fs::File::create(&path).await.map_err(|e| {
        DockerError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("could not store the upload ({e}); free some space in the state directory"),
        )
    })?;
    let mut sent: u64 = 0;
    let mut stream = body.into_data_stream();
    while let Some(chunk) = futures::StreamExt::next(&mut stream).await {
        let chunk = chunk.map_err(|e| DockerError::bad(format!("the upload was cut off ({e})")))?;
        sent += chunk.len() as u64;
        if sent > MAX_LOAD_BYTES {
            return Err(DockerError::bad("the archive is larger than 32 GiB"));
        }
        f.write_all(&chunk).await.map_err(|e| {
            DockerError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("could not store the upload ({e}); free some space in the state directory"),
            )
        })?;
    }
    f.flush().await.ok();
    drop(f);
    if sent == 0 {
        return Err(DockerError::bad(
            "the request body is empty: send the tar from `docker save`",
        ));
    }
    let loaded = st
        .manager
        .oci_load(path)
        .await
        .map_err(|e| DockerError::bad(format!("{e:#}")))?;
    drop(upload);
    let mut out = String::new();
    for image in &loaded {
        let lines: Vec<String> = if image.tags.is_empty() {
            vec![format!("Loaded image ID: {}\n", image.image_id)]
        } else {
            image
                .tags
                .iter()
                .map(|t| format!("Loaded image: {t}\n"))
                .collect()
        };
        for l in lines {
            out.push_str(&serde_json::to_string(&json!({ "stream": l })).unwrap());
            out.push('\n');
        }
    }
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(out))
        .unwrap())
}

#[derive(Deserialize)]
struct ImageDeleteQuery {
    #[serde(default, deserialize_with = "docker_bool")]
    force: bool,
    platforms: Option<String>,
}

async fn images_delete(
    State(st): State<DockerState>,
    Path(name): Path<String>,
    Query(q): Query<ImageDeleteQuery>,
) -> DockerResult<Json<Value>> {
    if q.platforms.is_some() {
        return Err(DockerError::new(
            StatusCode::NOT_IMPLEMENTED,
            "the built-in engine cannot remove single platforms of an image; remove it without --platform",
        ));
    }
    let name = urlencoding_decode(&name);
    if !q.force {
        check_unforced_removal(&st.manager, &name).await?;
    }
    let removed = st.manager.oci_remove(&name)?;
    Ok(Json(json!([
        { "Untagged": removed.references.first().cloned().unwrap_or_default() },
        { "Deleted": removed.manifest_digest }
    ])))
}

/// Without `-f`, refuse what Docker refuses, and what here would remove more than was named: a removal drops the whole
/// image with every name it has.
async fn check_unforced_removal(m: &VmManager, name: &str) -> DockerResult<()> {
    let image = fluxvm_scheduler::oci_images::find(&m.cfg, name)?;
    let conflict = |why: String| {
        Err(DockerError::new(
            StatusCode::CONFLICT,
            format!("conflict: unable to delete {name} (must be forced) - {why}"),
        ))
    };
    let by_reference = image.references.iter().any(|r| r == name);
    let others: Vec<&str> = image
        .references
        .iter()
        .map(String::as_str)
        .filter(|r| *r != name)
        .collect();
    if others.len() > usize::from(!by_reference) {
        return conflict(format!(
            "the image also has the names {}, which would be removed with it",
            others.join(", ")
        ));
    }
    if let Some(vm) = oci_containers(m).await.into_iter().find(|v| {
        v.labels.get(fluxvm_scheduler::oci_images::OCI_LABEL) == Some(&image.manifest_digest)
    }) {
        return conflict(format!("container {} is using this image", vm.name));
    }
    Ok(())
}

fn urlencoding_decode(s: &str) -> String {
    // Docker encodes `/` as `%2F` in image names on the path.
    s.replace("%2F", "/").replace("%2f", "/")
}

pub(crate) async fn oci_containers(m: &VmManager) -> Vec<VmRecord> {
    m.list()
        .await
        .into_iter()
        .filter(|v| v.labels.contains_key(OCI_IMAGE_LABEL))
        .collect()
}

/// Every container with what its process is doing now.
async fn containers_with_state(m: &VmManager) -> Vec<(VmRecord, ProcessState)> {
    let mut out = Vec::new();
    for vm in oci_containers(m).await {
        let state = process_state(&vm).await;
        out.push((vm, state));
    }
    out
}

pub(crate) async fn resolve_container(m: &VmManager, id_or_name: &str) -> DockerResult<VmRecord> {
    let all = oci_containers(m).await;
    if let Ok(u) = Uuid::parse_str(id_or_name) {
        return all
            .into_iter()
            .find(|v| v.id == u)
            .ok_or_else(|| DockerError::not_found(format!("No such container: {id_or_name}")));
    }
    // Docker resolves an exact name first and falls back to an ID prefix only when no name matches. Matching both at once
    // made a container named `c` clash with any other container whose random ID happened to start with `c`.
    let name_of = |v: &VmRecord| {
        v.name == id_or_name || v.name.trim_start_matches('/') == id_or_name.trim_start_matches('/')
    };
    if all.iter().filter(|v| name_of(v)).count() == 1 {
        return Ok(all.into_iter().find(|v| name_of(v)).unwrap());
    }
    let needle = id_or_name.trim_start_matches('/').to_ascii_lowercase();
    let mut matches: Vec<VmRecord> = all
        .into_iter()
        .filter(|v| v.id.as_simple().to_string().starts_with(&needle) || name_of(v))
        .collect();
    match matches.len() {
        0 => Err(DockerError::not_found(format!(
            "No such container: {id_or_name}"
        ))),
        1 => Ok(matches.pop().unwrap()),
        _ => Err(DockerError::bad(format!(
            "Multiple containers match prefix {id_or_name}"
        ))),
    }
}

pub(crate) fn docker_id(id: Uuid) -> String {
    id.as_simple().to_string()
}

/// Docker's word for a state, and its `Status` column.
fn state_words(state: ProcessState) -> (&'static str, String) {
    match state {
        ProcessState::Created => ("created", "Created".into()),
        ProcessState::Running => ("running", "Up".into()),
        ProcessState::Paused => ("paused", "Up (paused)".into()),
        ProcessState::Exited(code) => ("exited", format!("Exited ({code})")),
    }
}

fn container_summary(
    vm: &VmRecord,
    process: ProcessState,
    labels: &BTreeMap<String, String>,
) -> Value {
    let image = vm
        .labels
        .get(OCI_IMAGE_LABEL)
        .cloned()
        .unwrap_or_else(|| "unknown".into());
    let (state, status) = state_words(process);
    let ports = Value::Array(vec![]);
    json!({
        "Id": docker_id(vm.id),
        "Names": [format!("/{}", vm.name)],
        "Image": image,
        "ImageID": vm.labels.get(fluxvm_scheduler::oci_images::OCI_LABEL).cloned().unwrap_or_default(),
        "Command": "",
        "Created": vm.created_at.timestamp(),
        "Ports": ports,
        "Labels": labels,
        "State": state,
        "Status": status,
        "HostConfig": { "NetworkMode": "default" },
        "NetworkSettings": { "Networks": {} },
        "Mounts": []
    })
}

fn container_inspect(
    vm: &VmRecord,
    process: ProcessState,
    labels: &BTreeMap<String, String>,
) -> Value {
    let image = vm
        .labels
        .get(OCI_IMAGE_LABEL)
        .cloned()
        .unwrap_or_else(|| "unknown".into());
    let (state, _) = state_words(process);
    let running = lifecycle::is_up(process);
    let exit_code = match process {
        ProcessState::Exited(code) => code,
        _ => 0,
    };
    json!({
        "Id": docker_id(vm.id),
        "Created": vm.created_at.to_rfc3339(),
        "Path": "",
        "Args": [],
        "State": {
            "Status": state,
            "Running": running,
            "Paused": process == ProcessState::Paused,
            "Restarting": false,
            "OOMKilled": false,
            "Dead": false,
            "Pid": if running { vm.pid.unwrap_or(0) } else { 0 },
            "ExitCode": exit_code,
            "Error": vm.error.clone().unwrap_or_default(),
            "StartedAt": vm.created_at.to_rfc3339(),
            "FinishedAt": "0001-01-01T00:00:00Z"
        },
        "Image": image,
        "ResolvConfPath": "",
        "HostnamePath": "",
        "HostsPath": "",
        "LogPath": vm.log_path.display().to_string(),
        "Name": format!("/{}", vm.name),
        "RestartCount": 0,
        "Driver": "fluxvm-oci",
        "Platform": "linux",
        "MountLabel": "",
        "ProcessLabel": "",
        "AppArmorProfile": "",
        "ExecIDs": null,
        "HostConfig": {
            "NetworkMode": "default",
            "PortBindings": {},
            "RestartPolicy": { "Name": "no", "MaximumRetryCount": 0 },
            "AutoRemove": vm.labels.contains_key(lifecycle::AUTO_REMOVE_LABEL),
            "Memory": vm.request.memory_mib.saturating_mul(1024 * 1024),
            "NanoCpus": (vm.request.vcpus as i64) * 1_000_000_000
        },
        "GraphDriver": { "Name": "fluxvm-oci", "Data": null },
        "Mounts": [],
        "Config": {
            "Hostname": vm.name,
            "Domainname": "",
            "User": "",
            "AttachStdin": false,
            "AttachStdout": true,
            "AttachStderr": true,
            "ExposedPorts": {},
            "Tty": vm.labels.contains_key(lifecycle::TTY_LABEL),
            "OpenStdin": false,
            "StdinOnce": false,
            "Env": [],
            "Cmd": null,
            "Image": image,
            "Volumes": null,
            "WorkingDir": "",
            "Entrypoint": null,
            "Labels": labels,
        },
        "NetworkSettings": {
            "Bridge": "",
            "SandboxID": "",
            "Ports": {},
            "Networks": {
                "bridge": {
                    "IPAddress": vm.guest_ip.clone().unwrap_or_default(),
                    "Gateway": "",
                    "MacAddress": ""
                }
            }
        }
    })
}

pub(crate) fn docker_state(status: &VmStatus) -> (&'static str, bool) {
    match status {
        VmStatus::Running => ("running", true),
        VmStatus::Paused => ("paused", true),
        VmStatus::Creating => ("created", false),
        VmStatus::Stopped | VmStatus::Failed => ("exited", false),
    }
}

pub(crate) fn docker_status_text(vm: &VmRecord) -> String {
    match vm.status {
        VmStatus::Running => "Up".into(),
        VmStatus::Paused => "Up (paused)".into(),
        VmStatus::Creating => "Created".into(),
        VmStatus::Stopped => "Exited".into(),
        VmStatus::Failed => "Exited (error)".into(),
    }
}

fn image_summary(entry: &OciImageEntry) -> Value {
    let repo_tags: Vec<String> = entry
        .references
        .iter()
        .filter(|r| !r.contains('@'))
        .cloned()
        .collect();
    let repo_digests: Vec<String> = entry
        .references
        .iter()
        .filter(|r| r.contains('@'))
        .cloned()
        .collect();
    let id = if entry.manifest_digest.starts_with("sha256:") {
        entry.manifest_digest.clone()
    } else {
        format!("sha256:{}", entry.manifest_digest)
    };
    json!({
        "Id": id,
        "RepoTags": if repo_tags.is_empty() { Value::Null } else { json!(repo_tags) },
        "RepoDigests": if repo_digests.is_empty() { Value::Null } else { json!(repo_digests) },
        "Created": entry.built_at as i64,
        "Size": entry.size_bytes,
        "SharedSize": -1,
        "VirtualSize": entry.size_bytes,
        "Labels": null,
        "Containers": -1
    })
}

fn parse_string_or_vec(v: Option<Value>) -> Option<Vec<String>> {
    match v {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(vec![s]),
        Some(Value::Array(a)) => Some(
            a.into_iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect(),
        ),
        Some(_) => None,
    }
}

fn port_bindings_to_specs(
    bindings: &BTreeMap<String, Option<Vec<PortBinding>>>,
) -> DockerResult<Vec<String>> {
    let mut out = Vec::new();
    for (key, binds) in bindings {
        let (port_s, proto) = match key.split_once('/') {
            Some((p, proto)) => (p, proto),
            None => (key.as_str(), "tcp"),
        };
        let guest: u16 = port_s
            .parse()
            .map_err(|_| DockerError::bad(format!("invalid port key {key}")))?;
        let Some(binds) = binds else { continue };
        for b in binds {
            let host: u16 = if b.host_port.is_empty() {
                guest
            } else {
                b.host_port
                    .parse()
                    .map_err(|_| DockerError::bad(format!("invalid HostPort {}", b.host_port)))?
            };
            // A host address is kept: a native container binds it, and the Mac relay accepts 0.0.0.0 and 127.0.0.1 only
            // (its own check says so when the request reaches it).
            let at = if b.host_ip.is_empty() {
                String::new()
            } else if b.host_ip.contains(':') {
                format!("[{}]:", b.host_ip)
            } else {
                format!("{}:", b.host_ip)
            };
            out.push(if proto.eq_ignore_ascii_case("udp") {
                format!("{at}{host}:{guest}/udp")
            } else {
                format!("{at}{host}:{guest}")
            });
        }
    }
    Ok(out)
}

fn exposed_ports_to_u16(exposed: &BTreeMap<String, Value>) -> DockerResult<Vec<u16>> {
    let mut out = Vec::new();
    for key in exposed.keys() {
        let port_s = key.split('/').next().unwrap_or(key.as_str());
        let p: u16 = port_s
            .parse()
            .map_err(|_| DockerError::bad(format!("invalid ExposedPorts key {key}")))?;
        out.push(p);
    }
    Ok(out)
}

fn mux_frame(stream_type: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.push(stream_type);
    out.extend_from_slice(&[0, 0, 0]);
    let len = payload.len() as u32;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn mux_stdout(payload: &[u8]) -> Vec<u8> {
    if payload.is_empty() {
        return Vec::new();
    }
    mux_frame(1, payload)
}

async fn run_exec(
    m: &Arc<VmManager>,
    session: &ExecSession,
) -> DockerResult<(String, String, i32)> {
    m.ensure_running_for_request(session.container).await?;
    let user = session.user.as_deref().map(exec_user).transpose()?;
    let process = ExecProcess {
        argv: session.cmd.clone(),
        env: session.env.clone(),
        clean_env: false,
        cwd: session.working_dir.clone(),
        user,
    };
    let resp = m
        .exec_process(session.container, process, Some(120))
        .await?;
    match resp {
        AgentResponse::Exec {
            exit_code,
            stdout,
            stderr,
            ..
        } => Ok((stdout, stderr, exit_code)),
        AgentResponse::Error { message } => Err(DockerError::bad(message)),
        other => Err(DockerError::bad(format!(
            "unexpected agent response: {other:?}"
        ))),
    }
}

/// `docker exec -u`: `root` or a numeric `uid[:gid]`. A name would need the image's `/etc/passwd`; running the
/// command as another user than asked is worse than refusing.
fn exec_user(user: &str) -> DockerResult<ExecRunAs> {
    let (uid, gid) = match user.split_once(':') {
        Some((u, g)) => (u, Some(g)),
        None => (user, None),
    };
    let id = |s: &str| {
        if s == "root" {
            Some(0)
        } else {
            s.parse::<u32>().ok()
        }
    };
    let refuse = || {
        DockerError::bad(format!(
            "exec -u {user:?}: the built-in engine takes root or a numeric uid[:gid]"
        ))
    };
    let uid = id(uid).ok_or_else(refuse)?;
    let gid = match gid {
        Some(g) => id(g).ok_or_else(refuse)?,
        None => uid,
    };
    Ok(ExecRunAs { uid, gid })
}

mod build;
mod extra;
mod filters;
mod lifecycle;

/// A container record for tests outside this module (e.g. `docker_adapter`).
#[cfg(test)]
pub(crate) use extra::tests::fixture as vm_fixture;

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn a_live_socket_is_kept_and_a_stale_one_replaced() {
        // Short names: a unix socket path is limited to about 100 bytes.
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("d.sock");
        let first = super::bind_socket(&sock).await.unwrap();
        let err = super::bind_socket(&sock).await.unwrap_err();
        assert!(err.to_string().contains("already served"), "{err}");
        // The first listener is still the one reached through the path.
        let (client, accepted) =
            tokio::join!(tokio::net::UnixStream::connect(&sock), first.accept());
        client.unwrap();
        accepted.unwrap();
        drop(first);
        assert!(sock.exists());
        super::bind_socket(&sock).await.unwrap();
    }

    use super::*;

    #[test]
    fn strips_engine_api_version_prefix() {
        assert_eq!(
            strip_version_prefix("/v1.43/containers/json").as_deref(),
            Some("/containers/json")
        );
        assert_eq!(strip_version_prefix("/version"), None);
        assert_eq!(strip_version_prefix("/_ping"), None);
        assert_eq!(
            strip_version_prefix("/v1.24/images/create").as_deref(),
            Some("/images/create")
        );
    }

    /// A `docker save` tar of one linux/amd64 image with a single uncompressed layer.
    fn docker_save_tar(tag: &str) -> Vec<u8> {
        use sha2::{Digest as _, Sha256};
        let layer = {
            let mut b = tar::Builder::new(Vec::new());
            let mut h = tar::Header::new_gnu();
            h.set_size(5);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, "hello.txt", &b"hello"[..]).unwrap();
            b.into_inner().unwrap()
        };
        let sum: String = Sha256::digest(&layer)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let diff = format!("sha256:{sum}");
        let cfg = json!({"architecture": "amd64", "os": "linux", "config": {"Cmd": ["cat", "/hello.txt"]},
            "rootfs": {"type": "layers", "diff_ids": [diff]}})
        .to_string();
        let manifest =
            json!([{"Config": "c.json", "RepoTags": [tag], "Layers": ["l/layer.tar"]}]).to_string();
        let mut b = tar::Builder::new(Vec::new());
        for (name, body) in [
            ("l/layer.tar", layer.as_slice()),
            ("c.json", cfg.as_bytes()),
            ("manifest.json", manifest.as_bytes()),
        ] {
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, name, body).unwrap();
        }
        b.into_inner().unwrap()
    }

    #[tokio::test]
    async fn docker_load_stores_the_image_and_a_create_of_its_tag_needs_no_registry() {
        use tower::ServiceExt as _;
        let dir = tempfile::tempdir().unwrap();
        let cfg = fluxvm_core::config::Config {
            state_dir: dir.path().join("state"),
            run_dir: dir.path().join("run"),
            ..Default::default()
        };
        let app = router(VmManager::new(cfg.clone()).unwrap());
        let post = |body: Vec<u8>| {
            let req = axum::http::Request::builder()
                .method("POST")
                .uri("/v1.43/images/load?quiet=0")
                .body(Body::from(body))
                .unwrap();
            let app = app.clone();
            async move {
                let resp = app.oneshot(req).await.unwrap();
                let status = resp.status().as_u16();
                let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
                    .await
                    .unwrap();
                (status, String::from_utf8_lossy(&bytes).into_owned())
            }
        };
        let (status, body) = post(docker_save_tar("registry.invalid/team/app:1")).await;
        assert_eq!(status, 200, "{body}");
        assert!(
            body.contains(r#"{"stream":"Loaded image: registry.invalid/team/app:1\n"}"#),
            "{body}"
        );
        // the same lookup a create of that tag does: found locally, though the registry host does not exist
        let image = fluxvm_scheduler::oci_images::pull(
            &cfg,
            "registry.invalid/team/app:1",
            fluxvm_image::oci_registry::Arch::Amd64,
        )
        .await
        .expect("a loaded image is found without a registry");
        assert_eq!(image.layers.len(), 1);
        assert_eq!(
            image.config.cmd.as_deref(),
            Some(&["cat".to_string(), "/hello.txt".to_string()][..])
        );
        // the upload is gone, and a bad body is a 400 that says what was wrong
        assert_eq!(
            std::fs::read_dir(cfg.state_dir.join("oci/tmp"))
                .unwrap()
                .count(),
            0
        );
        let (status, body) = post(Vec::new()).await;
        assert_eq!(status, 400);
        assert!(body.contains("docker save"), "{body}");
        let (status, body) = post(vec![7u8; 4096]).await;
        assert_eq!(status, 400, "{body}");
        assert_eq!(
            std::fs::read_dir(cfg.state_dir.join("oci/tmp"))
                .unwrap()
                .count(),
            0,
            "a refused upload is removed too"
        );
    }

    #[test]
    fn a_docker_create_is_trusted_and_runs_as_root_unless_the_image_says_otherwise() {
        let req =
            sandbox_request_from_json(serde_json::json!({"Image": "nginx:1.30"}), None).unwrap();
        // `auto` resolves a trusted image to a native container where there is one and to a microVM where there is not
        assert_eq!(
            serde_json::to_value(&req).unwrap()["trust"],
            "trusted",
            "Docker socket access is root-equivalent, so the request is trusted"
        );
        let oci = req.oci.as_ref().unwrap();
        // the Docker default for an image that names no user is root; an explicit User still wins
        assert_eq!(oci.default_user.as_deref(), Some("0"));
        assert_eq!(oci.user, None);
        let req =
            sandbox_request_from_json(serde_json::json!({"Image": "nginx", "User": "101"}), None)
                .unwrap();
        assert_eq!(req.oci.as_ref().unwrap().user.as_deref(), Some("101"));
        // no runtime is forced: a macOS host keeps its microVM
        assert_eq!(serde_json::to_value(&req).unwrap().get("runtime"), None);
    }

    #[test]
    fn only_a_native_container_is_adjusted_to_dockers_semantics() {
        let mut vm =
            sandbox_request_from_json(serde_json::json!({"Image": "alpine"}), None).unwrap();
        assert!(
            vm.oci.as_ref().unwrap().read_only_root,
            "the microVM track keeps its read-only root"
        );
        // a microVM (a Mac) is left alone, --network host included
        adjust_for_native(&mut vm, false, true).unwrap();
        assert!(vm.oci.as_ref().unwrap().read_only_root);
        assert!(vm.container.is_none());
        let mut native = vm.clone();
        adjust_for_native(&mut native, true, false).unwrap();
        assert!(
            !native.oci.as_ref().unwrap().read_only_root,
            "Docker's root filesystem is writable"
        );
        assert!(
            native.container.is_none(),
            "loopback only unless --network host"
        );
        let mut host = vm.clone();
        adjust_for_native(&mut host, true, true).unwrap();
        assert_eq!(
            serde_json::to_value(&host).unwrap()["container"]["net"],
            "host"
        );
    }

    #[test]
    fn a_native_container_publishes_ports_and_ignores_expose() {
        let body = serde_json::json!({
            "Image": "nginx", "ExposedPorts": {"8080/tcp": {}, "9090/udp": {}},
            "HostConfig": {"PortBindings": {
                "8080/tcp": [{"HostPort": "8080"}],
                "9090/udp": [{"HostIp": "0.0.0.0", "HostPort": "9091"}],
                "7000/tcp": [{"HostIp": "::1", "HostPort": "7001"}],
            }},
        });
        let mut req = sandbox_request_from_json(body.clone(), None).unwrap();
        adjust_for_native(&mut req, true, false).unwrap();
        let oci = req.oci.as_ref().unwrap();
        assert!(
            oci.expose.is_empty(),
            "ExposedPorts does not publish anything"
        );
        assert_eq!(
            oci.ports,
            vec!["[::1]:7001:7000", "8080:8080", "0.0.0.0:9091:9090/udp"]
        );
        // --network host: Docker drops the published ports, the container is on the host's network
        let mut req = sandbox_request_from_json(body.clone(), None).unwrap();
        adjust_for_native(&mut req, true, true).unwrap();
        assert!(req.oci.as_ref().unwrap().ports.is_empty());
        // a Mac keeps relaying them, with its own rules
        let mut req = sandbox_request_from_json(body, None).unwrap();
        adjust_for_native(&mut req, false, false).unwrap();
        assert_eq!(req.oci.as_ref().unwrap().ports.len(), 3);
    }

    #[test]
    fn maps_port_bindings_like_docker_run_p() {
        let mut bindings = BTreeMap::new();
        bindings.insert(
            "80/tcp".into(),
            Some(vec![PortBinding {
                host_ip: String::new(),
                host_port: "8080".into(),
            }]),
        );
        bindings.insert(
            "53/udp".into(),
            Some(vec![PortBinding {
                host_ip: "127.0.0.1".into(),
                host_port: "5353".into(),
            }]),
        );
        let ports = port_bindings_to_specs(&bindings).unwrap();
        assert!(ports.contains(&"8080:80".into()));
        assert!(
            ports.contains(&"127.0.0.1:5353:53/udp".into()),
            "a host address is kept: {ports:?}"
        );
    }

    #[test]
    fn create_maps_env_cmd_and_memory() {
        let body = ContainerCreateBody {
            image: "alpine:3.22".into(),
            cmd: Some(vec!["echo".into(), "hi".into()]),
            env: vec!["FOO=bar".into()],
            working_dir: "/tmp".into(),
            host_config: HostConfigBody {
                memory: 512 * 1024 * 1024,
                nano_cpus: 2_000_000_000,
                auto_remove: true,
                ..Default::default()
            },
            ..Default::default()
        };
        let req = map_create_request(body, Some("demo".into())).unwrap();
        assert_eq!(req.name.as_deref(), Some("demo"));
        let oci = req.oci.unwrap();
        assert_eq!(oci.image, "alpine:3.22");
        assert_eq!(oci.command.as_ref().unwrap(), &["echo", "hi"]);
        assert_eq!(oci.env, ["FOO=bar"]);
        assert_eq!(oci.workdir.as_deref(), Some("/tmp"));
        assert_eq!(oci.exit_policy, ExitPolicy::Poweroff);
        assert_eq!(req.memory_mib, Some(512));
        assert_eq!(req.vcpus, Some(2));
    }

    #[test]
    fn create_accepts_the_nulls_docker_29_sends() {
        let b: ContainerCreateBody = serde_json::from_value(json!({
            "Image": "alpine", "Cmd": null, "Env": null, "WorkingDir": null, "User": null,
            "Labels": null, "ExposedPorts": null,
            "HostConfig": {"Binds": null, "PortBindings": null, "Memory": 0}
        }))
        .unwrap();
        assert!(b.env.is_empty() && b.host_config.binds.is_empty());
        assert!(map_create_request(b, None).is_ok());
    }

    fn create_with(binds: &[&str], mounts: Vec<Value>) -> DockerResult<SandboxCreateRequest> {
        map_create_request(
            ContainerCreateBody {
                image: "alpine:3.22".into(),
                host_config: HostConfigBody {
                    binds: binds.iter().map(|s| s.to_string()).collect(),
                    mounts,
                    ..Default::default()
                },
                ..Default::default()
            },
            None,
        )
    }

    #[test]
    fn dash_v_and_bind_mounts_become_container_mounts() {
        let req = create_with(
            &[
                "/srv/a:/data",
                "/srv/b:/etc/b.conf:ro",
                "/srv/c:/c:rw,z",
                "/srv/d:/d:ro,rslave,Z",
            ],
            vec![json!({"Type": "bind", "Source": "/srv/e", "Target": "/e", "ReadOnly": true})],
        )
        .unwrap();
        let got: Vec<(String, String, bool)> = req
            .container
            .unwrap()
            .mounts
            .iter()
            .map(|m| {
                (
                    m.source.display().to_string(),
                    m.target.clone(),
                    m.read_only,
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                ("/srv/a".into(), "/data".into(), false),
                ("/srv/b".into(), "/etc/b.conf".into(), true),
                ("/srv/c".into(), "/c".into(), false),
                ("/srv/d".into(), "/d".into(), true),
                ("/srv/e".into(), "/e".into(), true),
            ]
        );
        assert!(create_with(&[], vec![]).unwrap().container.is_none());
    }

    #[test]
    fn what_is_not_a_host_bind_is_refused_by_name() {
        for (binds, mounts, why) in [
            (vec!["myvol:/data"], vec![], "named volume"),
            (vec!["/srv"], vec![], "SRC:DST"),
            (vec!["/a:/b:ro:x"], vec![], "SRC:DST"),
            (vec!["/a:/b:fast"], vec![], "not supported"),
            (
                vec![],
                vec![json!({"Type": "volume", "Source": "v", "Target": "/v"})],
                "\"volume\"",
            ),
            (
                vec![],
                vec![json!({"Type": "tmpfs", "Target": "/t"})],
                "\"tmpfs\"",
            ),
            (
                vec![],
                vec![json!({"Type": "bind", "Source": "/a"})],
                "Source and Target",
            ),
        ] {
            let e = create_with(&binds, mounts).unwrap_err().message;
            assert!(e.contains(why), "{e}");
        }
    }

    #[test]
    fn mounts_are_native_only_and_survive_network_host() {
        // not a native container (a Mac): refused with the way out
        let mut req = create_with(&["/srv/a:/data"], vec![]).unwrap();
        let e = adjust_for_native(&mut req, false, false)
            .unwrap_err()
            .message;
        assert!(
            e.contains("only supported for native Linux containers"),
            "{e}"
        );
        // native: kept, and --network host adds to them instead of replacing them
        let mut req = create_with(&["/srv/a:/data"], vec![]).unwrap();
        adjust_for_native(&mut req, true, true).unwrap();
        let c = req.container.unwrap();
        assert_eq!(c.mounts.len(), 1);
        assert_eq!(serde_json::to_value(c.net).unwrap(), json!("host"));
        assert!(!req.oci.unwrap().read_only_root);
        // no mounts, not native: nothing to say
        let mut req = create_with(&[], vec![]).unwrap();
        adjust_for_native(&mut req, false, false).unwrap();
    }

    #[test]
    fn mux_frame_has_docker_header() {
        let frame = mux_frame(1, b"hi\n");
        assert_eq!(frame[0], 1);
        assert_eq!(&frame[1..4], &[0, 0, 0]);
        assert_eq!(u32::from_be_bytes(frame[4..8].try_into().unwrap()), 3);
        assert_eq!(&frame[8..], b"hi\n");
    }
}
