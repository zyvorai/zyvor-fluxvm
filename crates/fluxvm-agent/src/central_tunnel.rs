// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Tunnels: SSH and other TCP ports of a VM, reached through central so no Mac has to be exposed.
//!
//! A client (`fluxctl fleet ssh`, `tunnel-stdio`, `port-forward`) opens a WebSocket to
//! `GET /fleet/vms/{node}/{id}/tunnel?port=22` with its bearer token. Central checks that the caller owns the VM, that
//! the key may make changes, that the port is open to tunnels ([`TunnelPolicy`]) and that the tenant has a tunnel to
//! spare; then it opens a WebSocket of its own to the node's `GET /v1/vms/{id}/tunnel?port=22` (with that node's token from
//! `node-tokens.json`, if it has one; never the fleet token)
//! and relays binary messages both ways. The node connects to the guest's address on that port; central never connects
//! anywhere but a registered node's own API, so a tunnel cannot reach central's or a Mac's local services.
//!
//! Each direction is relayed by its own loop that waits for a message to be written before reading the next, so a slow
//! reader slows the writer down (backpressure) instead of filling memory. A tunnel with no traffic for the policy's idle
//! timeout is closed, as is one closed with `DELETE /fleet/tunnels/{id}`. Opening and closing are written to the
//! activity log (VM, port, bytes each way, how long, and why it ended). Tunnels live in this central's memory: a
//! restart ends them, and clients reconnect.

use super::*;
use crate::tenancy::TunnelPolicy;
use axum::extract::Query;
use axum::extract::ws::{
    CloseFrame, Message, WebSocket, WebSocketUpgrade, rejection::WebSocketUpgradeRejection,
};
use futures_util::{SinkExt, StreamExt};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::Duration;
use tokio_tungstenite::tungstenite::{self, Message as NodeMessage, client::IntoClientRequest};

/// Most tunnels one central keeps open, whatever the per-tenant limit.
const MAX_TUNNELS_TOTAL: usize = 4096;
/// Largest WebSocket message accepted from a client (nodes send at most 64 KiB at a time).
const MAX_MESSAGE: usize = 256 * 1024;
/// How long the node has to accept the tunnel.
const NODE_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

type NodeSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// One open tunnel.
pub(super) struct Tunnel {
    id: String,
    tenant: Option<String>,
    key: Option<String>,
    /// The console session's email when it was opened from a cookie session; its role is re-checked while it is open.
    user: Option<String>,
    node: String,
    vm_id: String,
    vm_name: String,
    /// `"tcp"` (a port of the guest) or `"vnc"` (the VM's graphical console, from a screen ticket).
    kind: &'static str,
    port: u16,
    opened_at: DateTime<Utc>,
    /// Bytes from the client to the VM.
    sent: AtomicU64,
    /// Bytes from the VM to the client.
    received: AtomicU64,
    /// Unix milliseconds of the last byte either way.
    last_active: AtomicI64,
    close: tokio::sync::Notify,
    closed_by: std::sync::Mutex<Option<&'static str>>,
}

impl Tunnel {
    fn touch(&self) {
        self.last_active
            .store(Utc::now().timestamp_millis(), Ordering::Relaxed);
    }

    fn idle_for(&self) -> Duration {
        let ms = Utc::now().timestamp_millis() - self.last_active.load(Ordering::Relaxed);
        Duration::from_millis(ms.max(0) as u64)
    }

    fn visible_to(&self, caller: &Caller) -> bool {
        match caller {
            Caller::Admin => true,
            Caller::Tenant(t) => self.tenant.as_deref() == Some(t.as_str()),
        }
    }

    fn public_json(&self) -> Value {
        let last = DateTime::<Utc>::from_timestamp_millis(self.last_active.load(Ordering::Relaxed))
            .unwrap_or(self.opened_at);
        json!({
            "id": self.id,
            "tenant": self.tenant,
            "key": self.key,
            "user": self.user,
            "node": self.node,
            "vm_id": self.vm_id,
            "vm_name": self.vm_name,
            "kind": self.kind,
            "port": self.port,
            "opened_at": self.opened_at,
            "last_active_at": last,
            "idle_seconds": self.idle_for().as_secs(),
            "bytes_sent": self.sent.load(Ordering::Relaxed),
            "bytes_received": self.received.load(Ordering::Relaxed),
        })
    }
}

/// Every tunnel open through this central.
#[derive(Default)]
pub(super) struct Tunnels {
    open: std::sync::Mutex<HashMap<String, Arc<Tunnel>>>,
    /// Screen tickets minted by `POST /fleet/vms/{node}/{id}/ws-ticket` and not yet redeemed.
    tickets: std::sync::Mutex<HashMap<String, Ticket>>,
}

/// How long a screen ticket can be redeemed.
const TICKET_SECS: u64 = 30;
/// Most screen tickets outstanding at once (a flood, not a person).
const MAX_TICKETS: usize = 256;

/// What a screen ticket stands for: who asked, and for which VM. A browser WebSocket cannot carry a bearer token and
/// a cookie-only upgrade is open to cross-site hijacking, so the page asks for a ticket with an ordinary
/// authenticated request and opens the socket with it.
struct Ticket {
    caller: Caller,
    key: Option<String>,
    user: Option<String>,
    node: String,
    vm_id: String,
    vm_name: String,
    expires: std::time::Instant,
}

/// Why a tunnel could not get a slot.
#[derive(Debug, PartialEq, Eq)]
enum SlotError {
    TenantLimit(u32),
    CentralFull,
}

impl Tunnels {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Tunnel>>> {
        self.open.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Takes a slot for `t` when its tenant is under `max_per_tenant` (counting and adding under one lock, so two
    /// opens at once cannot both take the last slot).
    fn reserve(self: &Arc<Self>, t: Tunnel, max_per_tenant: u32) -> Result<Slot, SlotError> {
        let mut open = self.lock();
        if open.len() >= MAX_TUNNELS_TOTAL {
            return Err(SlotError::CentralFull);
        }
        let mine = open.values().filter(|o| o.tenant == t.tenant).count();
        if mine >= max_per_tenant as usize {
            return Err(SlotError::TenantLimit(max_per_tenant));
        }
        let t = Arc::new(t);
        open.insert(t.id.clone(), t.clone());
        Ok(Slot {
            tunnels: self.clone(),
            tunnel: t,
        })
    }

    /// A new single-use ticket for `t`; `None` when too many are outstanding.
    fn mint(&self, t: Ticket) -> Option<String> {
        let now = std::time::Instant::now();
        let mut tickets = self.tickets.lock().unwrap_or_else(|p| p.into_inner());
        tickets.retain(|_, x| x.expires > now);
        if tickets.len() >= MAX_TICKETS {
            return None;
        }
        let id = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        tickets.insert(id.clone(), t);
        Some(id)
    }

    /// The ticket, removed: it works once, and only until it expires.
    fn redeem(&self, ticket: &str) -> Option<Ticket> {
        let t = self
            .tickets
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(ticket)?;
        (t.expires > std::time::Instant::now()).then_some(t)
    }

    fn get(&self, id: &str) -> Option<Arc<Tunnel>> {
        self.lock().get(id).cloned()
    }

    /// The tunnels `caller` may see, newest first.
    fn visible(&self, caller: &Caller) -> Vec<Arc<Tunnel>> {
        let mut out: Vec<Arc<Tunnel>> = self
            .lock()
            .values()
            .filter(|t| t.visible_to(caller))
            .cloned()
            .collect();
        out.sort_by(|a, b| b.opened_at.cmp(&a.opened_at).then(a.id.cmp(&b.id)));
        out
    }
}

/// A tunnel's place in [`Tunnels`]; dropping it (the relay ended, or the open failed half way) frees the slot.
struct Slot {
    tunnels: Arc<Tunnels>,
    tunnel: Arc<Tunnel>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.tunnels.lock().remove(&self.tunnel.id);
    }
}

fn new_tunnel_id() -> String {
    format!("tun_{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
}

/// `1.2 KiB`-style sizes for the activity log.
fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

fn human_duration(d: Duration) -> String {
    let s = d.as_secs();
    if s < 60 {
        format!("{s}s")
    } else if s < 3600 {
        format!("{}m", s / 60)
    } else {
        format!("{}h{:02}m", s / 3600, (s % 3600) / 60)
    }
}

/// The ports a policy opens, for error messages.
fn ports_text(p: &TunnelPolicy) -> String {
    if p.ports.is_empty() {
        "none".into()
    } else {
        p.ports.join(", ")
    }
}

/// `http(s)://host` as `ws(s)://host`; `None` for any other scheme.
fn ws_url(base: &str) -> Option<String> {
    let base = base.trim_end_matches('/');
    if let Some(rest) = base.strip_prefix("https://") {
        Some(format!("wss://{rest}"))
    } else {
        base.strip_prefix("http://")
            .map(|rest| format!("ws://{rest}"))
    }
}

/// One path segment, percent-escaped.
fn escape_segment(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b == b'-' {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// The node's tunnel endpoint for a VM: its API URL with `ws`/`wss`, the id as one escaped path segment.
fn node_tunnel_url(fluxvm_url: &str, vm_id: &str, port: u16) -> Option<String> {
    Some(format!(
        "{}/v1/vms/{}/tunnel?port={port}",
        ws_url(fluxvm_url)?,
        escape_segment(vm_id)
    ))
}

/// Records a tunnel event in the activity log (`OPEN` or `CLOSE` on the tunnel's path).
fn record(
    fleet: &Fleet,
    caller: &Caller,
    key: Option<String>,
    method: &str,
    (node, vm_id): (&str, &str),
    target: String,
    status: StatusCode,
) {
    fleet.audit.record(audit::event(
        caller,
        method.to_owned(),
        format!("/fleet/vms/{node}/{vm_id}/tunnel"),
        Some(target),
        status,
        key,
    ));
}

fn refuse(status: StatusCode, msg: impl Into<String>) -> AppError {
    AppError(status, msg.into())
}

/// Whether `caller` may open a tunnel (or a screen ticket) to VM `id` on `node`: it owns a live VM, and a key that is
/// only allowed to read is refused, since a tunnel can change anything in the VM. Returns the cloud's tunnel policy and
/// the VM's name. A refused read-only key is written to the activity log as `what`.
async fn authorize(
    fleet: &Fleet,
    caller: &Caller,
    key: &Option<String>,
    node: &str,
    id: &str,
    what: &str,
) -> Result<(TunnelPolicy, String), AppError> {
    let t = fleet.tenancy.lock().await;
    let entry = t.vm(node, id);
    let owned = t.owns(caller, node, id)
        && (caller.tenant().is_none() || entry.is_some_and(|v| v.active()));
    if !owned {
        return Err(refuse(
            StatusCode::NOT_FOUND,
            format!("no VM '{id}' on node '{node}'"),
        ));
    }
    // GET passes the read-only check in the middleware, but a tunnel can change anything in the VM.
    if let (Caller::Tenant(tenant), Some(name)) = (caller, key) {
        let read_only = t
            .tenants
            .get(tenant)
            .and_then(|x| x.keys.iter().find(|k| &k.name == name))
            .is_none_or(|k| k.read_only);
        if read_only {
            drop(t);
            record(
                fleet,
                caller,
                key.clone(),
                "OPEN",
                (node, id),
                what.to_owned(),
                StatusCode::FORBIDDEN,
            );
            return Err(refuse(
                StatusCode::FORBIDDEN,
                format!(
                    "API key '{name}' is read-only; a tunnel needs a key that may make changes"
                ),
            ));
        }
    }
    let name = entry
        .map(|v| v.name.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| id.to_owned());
    Ok((t.policy.tunnels.clone(), name))
}

/// `GET /fleet/vms/{node}/{id}/tunnel?port=N` (WebSocket; *tenant*: own VMs, keys that may make changes): one TCP
/// connection to port N (default 22) of the VM, relayed through central and the VM's node.
pub(super) async fn open_tunnel(
    State(fleet): State<Fleet>,
    Extension(caller): Extension<Caller>,
    Extension(key): Extension<KeyUsed>,
    Extension(who): Extension<sso::Who>,
    Path((node, id)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, AppError> {
    let port = match q.get("port") {
        None => 22,
        Some(p) => p
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or_else(|| {
                refuse(
                    StatusCode::BAD_REQUEST,
                    "port must be a number from 1 to 65535",
                )
            })?,
    };
    let key = key.0;
    let (policy, vm_name) =
        authorize(&fleet, &caller, &key, &node, &id, &format!("port {port}")).await?;
    let target = format!("{vm_name} port {port}");
    if !policy.enabled || !policy.allows_port(port) {
        record(
            &fleet,
            &caller,
            key,
            "OPEN",
            (node.as_str(), id.as_str()),
            target,
            StatusCode::FORBIDDEN,
        );
        return Err(refuse(
            StatusCode::FORBIDDEN,
            if policy.enabled {
                format!(
                    "port {port} is not open to tunnels (allowed: {})",
                    ports_text(&policy)
                )
            } else {
                "tunnels are turned off in this cloud's policy".to_owned()
            },
        ));
    }
    let ws = ws.map_err(|_| {
        refuse(
            StatusCode::UPGRADE_REQUIRED,
            "this is a WebSocket endpoint; connect with `fluxctl fleet ssh`, `fluxctl fleet tunnel-stdio` or \
             `fluxctl fleet port-forward`",
        )
    })?;
    let target_node = fleet
        .nodes
        .lock()
        .await
        .get(&node)
        .cloned()
        .ok_or_else(|| {
            refuse(
                StatusCode::NOT_FOUND,
                format!("no registered node named '{node}'"),
            )
        })?;
    let url = node_tunnel_url(&target_node.fluxvm_url, &id, port).ok_or_else(|| {
        refuse(
            StatusCode::BAD_GATEWAY,
            format!("node '{node}' has no http(s) API address"),
        )
    })?;

    let now = Utc::now();
    let slot = fleet
        .tunnels
        .reserve(
            Tunnel {
                id: new_tunnel_id(),
                tenant: caller.tenant().map(str::to_owned),
                key: key.clone(),
                user: who.0.as_ref().map(|u| u.email.clone()),
                node: node.clone(),
                vm_id: id.clone(),
                vm_name: vm_name.clone(),
                kind: "tcp",
                port,
                opened_at: now,
                sent: AtomicU64::new(0),
                received: AtomicU64::new(0),
                last_active: AtomicI64::new(now.timestamp_millis()),
                close: tokio::sync::Notify::new(),
                closed_by: std::sync::Mutex::new(None),
            },
            policy.max_per_tenant,
        )
        .map_err(|e| {
            record(
                &fleet,
                &caller,
                key.clone(),
                "OPEN",
                (node.as_str(), id.as_str()),
                target.clone(),
                StatusCode::TOO_MANY_REQUESTS,
            );
            match e {
                SlotError::TenantLimit(n) => refuse(
                    StatusCode::TOO_MANY_REQUESTS,
                    format!(
                        "{} {n} tunnels open, the most allowed; close one (`fluxctl fleet tunnels`) and try again",
                        if caller.tenant().is_some() {
                            "you already have"
                        } else {
                            "the operator already has"
                        }
                    ),
                ),
                SlotError::CentralFull => refuse(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "central has as many tunnels open as it can hold; try again later",
                ),
            }
        })?;

    let node_ws = connect_node(&url, node_token(&fleet, &target_node), &node, &id, port).await?;
    record(
        &fleet,
        &caller,
        key.clone(),
        "OPEN",
        (node.as_str(), id.as_str()),
        target,
        StatusCode::SWITCHING_PROTOCOLS,
    );
    let idle = policy.idle_timeout();
    let lifetime = policy.max_lifetime();
    Ok(ws
        .max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .on_upgrade(move |client| async move {
            relay(fleet, caller, slot, client, node_ws, idle, lifetime).await;
        }))
}

/// The token configured for this node at this address (see [`node_auth`]), if any. Never the fleet token: the node
/// chooses the address, so it would be handed the operator's credential.
fn node_token<'a>(fleet: &'a Fleet, target: &NodeInfo) -> Option<&'a str> {
    fleet.node_auth.token_for(&target.name, &target.fluxvm_url)
}

/// Opens the node's side of the tunnel, turning the node's refusal into an error the client can act on.
async fn connect_node(
    url: &str,
    token: Option<&str>,
    node: &str,
    id: &str,
    port: u16,
) -> Result<NodeSocket, AppError> {
    let mut req = url
        .into_client_request()
        .map_err(|e| refuse(StatusCode::BAD_GATEWAY, format!("bad node address: {e}")))?;
    if let Some(t) = token {
        let v: tungstenite::http::HeaderValue = format!("Bearer {t}")
            .parse()
            .map_err(|_| refuse(StatusCode::INTERNAL_SERVER_ERROR, "unusable node token"))?;
        req.headers_mut().insert("authorization", v);
    }
    match tokio::time::timeout(NODE_CONNECT_TIMEOUT, tokio_tungstenite::connect_async(req)).await {
        Err(_) => Err(refuse(
            StatusCode::GATEWAY_TIMEOUT,
            format!("node '{node}' did not open the tunnel within 15 seconds"),
        )),
        Ok(Ok((ws, _))) => Ok(ws),
        Ok(Err(tungstenite::Error::Http(resp))) => {
            let status = resp.status().as_u16();
            let body = resp.body().as_deref().unwrap_or_default();
            let msg = serde_json::from_slice::<Value>(body)
                .ok()
                .and_then(|v| v.get("error").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_else(|| {
                    String::from_utf8_lossy(&body[..body.len().min(512)])
                        .trim()
                        .to_owned()
                });
            Err(match status {
                404 => refuse(
                    StatusCode::NOT_FOUND,
                    format!("node '{node}' has no VM '{id}': {msg}"),
                ),
                409 => refuse(
                    StatusCode::CONFLICT,
                    format!("cannot reach port {port} of the VM: {msg}"),
                ),
                401 | 403 => refuse(
                    StatusCode::BAD_GATEWAY,
                    format!(
                        "node '{node}' refused central's tunnel ({status}); add this node's admin token to \
                         central's node-tokens.json"
                    ),
                ),
                _ => refuse(
                    StatusCode::BAD_GATEWAY,
                    format!("node '{node}' could not open the tunnel ({status}): {msg}"),
                ),
            })
        }
        Ok(Err(e)) => Err(refuse(
            StatusCode::BAD_GATEWAY,
            format!("could not reach node '{node}' for the tunnel: {e}"),
        )),
    }
}

/// Copies messages both ways until either side closes, the tunnel is idle too long, or it is closed by `DELETE`.
async fn relay(
    fleet: Fleet,
    caller: Caller,
    slot: Slot,
    client: WebSocket,
    node: NodeSocket,
    idle: Duration,
    lifetime: Duration,
) {
    let t = slot.tunnel.clone();
    let (mut c_tx, mut c_rx) = client.split();
    let (mut n_tx, mut n_rx) = node.split();
    let up = async {
        while let Some(Ok(msg)) = c_rx.next().await {
            let data: Vec<u8> = match msg {
                Message::Binary(b) => b.to_vec(),
                Message::Text(s) => s.as_str().as_bytes().to_vec(),
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) => continue,
            };
            let n = data.len() as u64;
            if n == 0 {
                continue;
            }
            if n_tx.send(NodeMessage::Binary(data.into())).await.is_err() {
                break;
            }
            t.sent.fetch_add(n, Ordering::Relaxed);
            t.touch();
        }
    };
    let down = async {
        while let Some(Ok(msg)) = n_rx.next().await {
            let data: Vec<u8> = match msg {
                NodeMessage::Binary(b) => b.to_vec(),
                NodeMessage::Text(s) => s.as_str().as_bytes().to_vec(),
                NodeMessage::Close(_) => break,
                _ => continue,
            };
            let n = data.len() as u64;
            if n == 0 {
                continue;
            }
            if c_tx.send(Message::Binary(data.into())).await.is_err() {
                break;
            }
            t.received.fetch_add(n, Ordering::Relaxed);
            t.touch();
        }
    };
    let watchdog = async {
        let every = idle.min(Duration::from_secs(30));
        loop {
            tokio::time::sleep(every).await;
            if t.idle_for() >= idle {
                return "idle timeout";
            }
            if (Utc::now() - t.opened_at).to_std().unwrap_or_default() >= lifetime {
                return "maximum lifetime reached";
            }
            if !still_allowed(&fleet, &t).await {
                return "access was revoked (the VM ended, or the tenant, key or member was disabled or demoted)";
            }
        }
    };
    let reason: &'static str = tokio::select! {
        _ = up => "the client disconnected",
        _ = down => "the VM closed the connection",
        why = watchdog => why,
        _ = t.close.notified() => {
            let by: Option<&'static str> = *t.closed_by.lock().unwrap_or_else(|p| p.into_inner());
            by.unwrap_or("closed")
        }
    };
    // Tell both ends, briefly: a peer that stopped reading must not hold the relay open.
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        let _ = c_tx
            .send(Message::Close(Some(CloseFrame {
                code: 1000,
                reason: reason.into(),
            })))
            .await;
        let _ = n_tx.send(NodeMessage::Close(None)).await;
    })
    .await;
    let lasted = (Utc::now() - t.opened_at).to_std().unwrap_or_default();
    record(
        &fleet,
        &caller,
        t.key.clone(),
        "CLOSE",
        (t.node.as_str(), t.vm_id.as_str()),
        format!(
            "{} port {}: {} sent, {} received in {}; {reason}",
            t.vm_name,
            t.port,
            human_bytes(t.sent.load(Ordering::Relaxed)),
            human_bytes(t.received.load(Ordering::Relaxed)),
            human_duration(lasted)
        ),
        StatusCode::OK,
    );
    drop(slot);
}

/// Whether an open tunnel's tenant may still use it: the tenant exists and is enabled, the key it was opened with still
/// exists, may make changes and has not expired, and the VM is still the tenant's. Checked by the relay's watchdog, so
/// revoking access ends open tunnels within half a minute instead of at the idle timeout.
async fn still_allowed(fleet: &Fleet, t: &Tunnel) -> bool {
    let Some(tenant) = t.tenant.as_deref() else {
        return true;
    };
    let s = fleet.tenancy.lock().await;
    let Some(x) = s.tenants.get(tenant) else {
        return false;
    };
    if x.disabled {
        return false;
    }
    if let Some(name) = &t.key {
        let now = Utc::now();
        let key_ok = x
            .keys
            .iter()
            .any(|k| &k.name == name && !k.read_only && k.expires_at.is_none_or(|e| e > now));
        if !key_ok {
            return false;
        }
    }
    // A tunnel opened from a console session belongs to that person: removing them or demoting them to a viewer
    // (who may not open tunnels) ends it.
    if let Some(email) = &t.user {
        let may = s
            .member(tenant, email)
            .is_some_and(|m| m.role >= crate::tenancy::MemberRole::Member);
        if !may {
            return false;
        }
    }
    s.vm(&t.node, &t.vm_id)
        .is_some_and(|v| v.active() && v.tenant.as_deref() == Some(tenant))
}

#[derive(Deserialize)]
pub(super) struct TicketRequest {
    kind: String,
}

/// `POST /fleet/vms/{node}/{id}/ws-ticket` `{"kind":"vnc"}` (*tenant*: own VMs, keys that may make changes): a 30 s
/// single-use ticket for `GET /fleet/ws/{ticket}`, a WebSocket carrying the VM's graphical console (raw RFB bytes, what
/// noVNC speaks) through central and the node. The same rules as a tunnel apply: the tenant's tunnel policy, its limit
/// of open tunnels, the activity log and the revoke watchdog.
pub(super) async fn screen_ticket(
    State(fleet): State<Fleet>,
    Extension(caller): Extension<Caller>,
    Extension(key): Extension<KeyUsed>,
    Extension(who): Extension<sso::Who>,
    Path((node, id)): Path<(String, String)>,
    Json(req): Json<TicketRequest>,
) -> Result<Json<Value>, AppError> {
    if req.kind != "vnc" {
        return Err(refuse(StatusCode::BAD_REQUEST, "kind must be \"vnc\""));
    }
    let key = key.0;
    let (policy, vm_name) = authorize(&fleet, &caller, &key, &node, &id, "screen").await?;
    if !policy.enabled {
        record(
            &fleet,
            &caller,
            key,
            "OPEN",
            (node.as_str(), id.as_str()),
            format!("{vm_name} screen"),
            StatusCode::FORBIDDEN,
        );
        return Err(refuse(
            StatusCode::FORBIDDEN,
            "tunnels are turned off in this cloud's policy",
        ));
    }
    let ticket = fleet
        .tunnels
        .mint(Ticket {
            caller,
            key,
            user: who.0.as_ref().map(|u| u.email.clone()),
            node,
            vm_id: id,
            vm_name,
            expires: std::time::Instant::now() + Duration::from_secs(TICKET_SECS),
        })
        .ok_or_else(|| {
            refuse(
                StatusCode::TOO_MANY_REQUESTS,
                "too many screen tickets outstanding; try again in a moment",
            )
        })?;
    Ok(Json(json!({
        "ticket": ticket,
        "expires_in": TICKET_SECS,
        "path": format!("/fleet/ws/{ticket}"),
    })))
}

/// `GET /fleet/ws/{ticket}` (WebSocket; public, the ticket is the credential): redeems a screen ticket. Central asks
/// the VM's node for a ticket of its own (with the fleet token) and relays the node's VNC socket to the client.
pub(super) async fn open_screen(
    State(fleet): State<Fleet>,
    Path(ticket): Path<String>,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, AppError> {
    let ws = ws.map_err(|_| {
        refuse(
            StatusCode::UPGRADE_REQUIRED,
            "this is a WebSocket endpoint; the console opens it with a screen ticket",
        )
    })?;
    let t = fleet
        .tunnels
        .redeem(&ticket)
        .ok_or_else(|| refuse(StatusCode::NOT_FOUND, "screen ticket not found or expired"))?;
    let Ticket {
        caller,
        key,
        user,
        node,
        vm_id: id,
        vm_name,
        ..
    } = t;
    let target = format!("{vm_name} screen");
    // The policy and the tenant may have changed in the seconds since the ticket was minted.
    let policy = fleet.tenancy.lock().await.policy.tunnels.clone();
    if !policy.enabled {
        return Err(refuse(
            StatusCode::FORBIDDEN,
            "tunnels are turned off in this cloud's policy",
        ));
    }
    let target_node = fleet
        .nodes
        .lock()
        .await
        .get(&node)
        .cloned()
        .ok_or_else(|| {
            refuse(
                StatusCode::NOT_FOUND,
                format!("no registered node named '{node}'"),
            )
        })?;
    let now = Utc::now();
    let slot = fleet
        .tunnels
        .reserve(
            Tunnel {
                id: new_tunnel_id(),
                tenant: caller.tenant().map(str::to_owned),
                key: key.clone(),
                user,
                node: node.clone(),
                vm_id: id.clone(),
                vm_name,
                kind: "vnc",
                port: 0,
                opened_at: now,
                sent: AtomicU64::new(0),
                received: AtomicU64::new(0),
                last_active: AtomicI64::new(now.timestamp_millis()),
                close: tokio::sync::Notify::new(),
                closed_by: std::sync::Mutex::new(None),
            },
            policy.max_per_tenant,
        )
        .map_err(|e| {
            record(
                &fleet,
                &caller,
                key.clone(),
                "OPEN",
                (node.as_str(), id.as_str()),
                target.clone(),
                StatusCode::TOO_MANY_REQUESTS,
            );
            match e {
                SlotError::TenantLimit(n) => refuse(
                    StatusCode::TOO_MANY_REQUESTS,
                    format!(
                        "{n} tunnels are already open, the most allowed; close one and try again"
                    ),
                ),
                SlotError::CentralFull => refuse(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "central has as many tunnels open as it can hold; try again later",
                ),
            }
        })?;
    if !still_allowed(&fleet, &slot.tunnel).await {
        return Err(refuse(
            StatusCode::FORBIDDEN,
            "access to this VM was revoked",
        ));
    }
    let node_ws = connect_node_screen(&fleet, &target_node, &node, &id).await?;
    record(
        &fleet,
        &caller,
        key,
        "OPEN",
        (node.as_str(), id.as_str()),
        target,
        StatusCode::SWITCHING_PROTOCOLS,
    );
    let idle = policy.idle_timeout();
    let lifetime = policy.max_lifetime();
    Ok(ws
        .max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE)
        .on_upgrade(move |client| async move {
            relay(fleet, caller, slot, client, node_ws, idle, lifetime).await;
        }))
}

/// Opens the VM's VNC socket on its node: asks for a node ticket, then connects to it.
async fn connect_node_screen(
    fleet: &Fleet,
    target: &NodeInfo,
    node: &str,
    id: &str,
) -> Result<NodeSocket, AppError> {
    let base = target.fluxvm_url.trim_end_matches('/');
    let esc = escape_segment(id);
    let mut post = fleet
        .http
        .post(format!("{base}/v1/vms/{esc}/ws-ticket"))
        .json(&json!({"kind": "vnc"}));
    let token = node_token(fleet, target);
    if let Some(t) = token {
        post = post.bearer_auth(t);
    }
    let resp = tokio::time::timeout(NODE_CONNECT_TIMEOUT, post.send())
        .await
        .map_err(|_| {
            refuse(
                StatusCode::GATEWAY_TIMEOUT,
                format!("node '{node}' did not answer within 15 seconds"),
            )
        })?
        .map_err(|e| {
            refuse(
                StatusCode::BAD_GATEWAY,
                format!("could not reach node '{node}': {e}"),
            )
        })?;
    let status = resp.status();
    let body: Value = resp.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        let msg = body
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("no reason given")
            .to_owned();
        return Err(match status.as_u16() {
            404 => refuse(
                StatusCode::NOT_FOUND,
                format!("node '{node}' has no VM '{id}': {msg}"),
            ),
            // The node says why there is no graphical console (not a QEMU VM, not running).
            409 => refuse(
                StatusCode::CONFLICT,
                format!("no screen for this VM: {msg}"),
            ),
            401 | 403 => refuse(
                StatusCode::BAD_GATEWAY,
                format!(
                    "node '{node}' refused central's request ({status}); add this node's admin token to central's \
                     node-tokens.json"
                ),
            ),
            _ => refuse(
                StatusCode::BAD_GATEWAY,
                format!("node '{node}' could not open the screen ({status}): {msg}"),
            ),
        });
    }
    let node_ticket = body
        .get("ticket")
        .and_then(Value::as_str)
        .filter(|t| t.bytes().all(|b| b.is_ascii_alphanumeric()))
        .ok_or_else(|| {
            refuse(
                StatusCode::BAD_GATEWAY,
                format!("node '{node}' sent no screen ticket"),
            )
        })?;
    let ws_base = ws_url(base).ok_or_else(|| {
        refuse(
            StatusCode::BAD_GATEWAY,
            format!("node '{node}' has no http(s) API address"),
        )
    })?;
    connect_node(
        &format!("{ws_base}/console/ws/{node_ticket}"),
        token,
        node,
        id,
        0,
    )
    .await
}

/// `GET /fleet/tunnels` (*tenant*: its own): the open tunnels, newest first, with bytes each way and idle time.
pub(super) async fn list_tunnels(
    State(fleet): State<Fleet>,
    Extension(caller): Extension<Caller>,
) -> Json<Value> {
    let policy = fleet.tenancy.lock().await.policy.tunnels.clone();
    let items: Vec<Value> = fleet
        .tunnels
        .visible(&caller)
        .iter()
        .map(|t| t.public_json())
        .collect();
    Json(json!({
        "items": items,
        "max_per_tenant": policy.max_per_tenant,
        "idle_timeout_minutes": policy.idle_timeout_minutes,
        "max_lifetime_minutes": policy.max_lifetime_minutes,
        "ports": policy.ports,
        "enabled": policy.enabled,
    }))
}

/// `DELETE /fleet/tunnels/{id}` (*tenant*: its own): closes a tunnel now.
pub(super) async fn close_tunnel(
    State(fleet): State<Fleet>,
    Extension(caller): Extension<Caller>,
    Path(id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let t = fleet
        .tunnels
        .get(&id)
        .filter(|t| t.visible_to(&caller))
        .ok_or_else(|| refuse(StatusCode::NOT_FOUND, format!("no open tunnel '{id}'")))?;
    *t.closed_by.lock().unwrap_or_else(|p| p.into_inner()) = Some(match caller {
        Caller::Admin => "closed by the operator",
        Caller::Tenant(_) => "closed by the tenant",
    });
    t.close.notify_one();
    Ok(Json(json!({"closed": true, "id": id})))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tunnel(tenant: Option<&str>) -> Tunnel {
        Tunnel {
            id: new_tunnel_id(),
            tenant: tenant.map(str::to_owned),
            key: None,
            user: None,
            node: "mac".into(),
            vm_id: "vm".into(),
            vm_name: "vm".into(),
            kind: "tcp",
            port: 22,
            opened_at: Utc::now(),
            sent: AtomicU64::new(0),
            received: AtomicU64::new(0),
            last_active: AtomicI64::new(Utc::now().timestamp_millis()),
            close: tokio::sync::Notify::new(),
            closed_by: std::sync::Mutex::new(None),
        }
    }

    fn fleet() -> Fleet {
        Fleet {
            nodes: Default::default(),
            http: reqwest::Client::new(),
            node_auth: Default::default(),
            persist_path: None,
            lock_path: None,
            token: None,
            tenancy: Default::default(),
            tenancy_path: None,
            ha: None,
            audit: Arc::new(super::audit::AuditLog::memory()),
            notify: Arc::default(),
            metrics: Arc::default(),
            tunnels: Arc::default(),
            sso: Arc::default(),
            signup: Arc::default(),
            registry: Arc::default(),
        }
    }

    /// A tunnel opened from a console session ends when its person is removed or demoted to a viewer.
    #[tokio::test]
    async fn a_session_tunnel_follows_its_members_role() {
        use crate::tenancy::{MemberRole, Quota, VmEntry};
        let fleet = fleet();
        let now = Utc::now();
        {
            let mut t = fleet.tenancy.lock().await;
            t.create_tenant("acme", None, Quota::default(), now)
                .unwrap();
            t.add_member("acme", "dev@acme.io", MemberRole::Member, None, now)
                .unwrap();
            t.vms.push(VmEntry {
                node: "mac".into(),
                vm_id: "vm".into(),
                name: "vm".into(),
                tenant: Some("acme".into()),
                vcpus: 2,
                memory_mib: 2048,
                macos_guest: false,
                created_at: now,
                ended_at: None,
                spec: None,
                warm_pool: None,
                claimed_at: None,
                expires_at: None,
                billed_from: None,
            });
        }
        let mut tun = tunnel(Some("acme"));
        tun.user = Some("dev@acme.io".into());
        assert!(still_allowed(&fleet, &tun).await, "a member keeps it");
        fleet
            .tenancy
            .lock()
            .await
            .set_member_role("acme", "dev@acme.io", MemberRole::Viewer)
            .unwrap();
        assert!(
            !still_allowed(&fleet, &tun).await,
            "a viewer may not hold a tunnel"
        );
        {
            let mut t = fleet.tenancy.lock().await;
            t.set_member_role("acme", "dev@acme.io", MemberRole::Member)
                .unwrap();
            // Another owner so the member can be removed.
            t.add_member("acme", "boss@acme.io", MemberRole::Owner, None, now)
                .unwrap();
            t.remove_member("acme", "dev@acme.io").unwrap();
        }
        assert!(
            !still_allowed(&fleet, &tun).await,
            "a removed member loses it"
        );
        // A token-opened tunnel (no console user) is not tied to any member.
        assert!(still_allowed(&fleet, &tunnel(Some("acme"))).await);
    }

    #[test]
    fn the_lifetime_policy_is_bounded_and_old_policies_get_the_default() {
        assert_eq!(
            TunnelPolicy::default().max_lifetime(),
            Duration::from_secs(8 * 3600)
        );
        for bad in [0, 7 * 24 * 60 + 1] {
            let p = TunnelPolicy {
                max_lifetime_minutes: bad,
                ..TunnelPolicy::default()
            };
            assert!(p.validate().is_err(), "{bad} was accepted");
        }
        let week = TunnelPolicy {
            max_lifetime_minutes: 7 * 24 * 60,
            ..TunnelPolicy::default()
        };
        assert!(week.validate().is_ok());
        // Policy JSON saved before the field existed loads with the default.
        let old: TunnelPolicy = serde_json::from_str(r#"{"enabled": true}"#).unwrap();
        assert_eq!(old.max_lifetime_minutes, 480);
    }

    #[test]
    fn port_policy() {
        let p = TunnelPolicy::default();
        assert!(p.validate().is_ok());
        assert!(p.allows_port(22));
        assert!(p.allows_port(1024) && p.allows_port(65535) && p.allows_port(8080));
        assert!(
            !p.allows_port(0) && !p.allows_port(23) && !p.allows_port(80) && !p.allows_port(1023)
        );
        let only_ssh = TunnelPolicy {
            ports: vec!["22".into()],
            ..TunnelPolicy::default()
        };
        assert!(only_ssh.allows_port(22) && !only_ssh.allows_port(2222));
        for bad in ["0", "70000", "10-5", "x", "1-", ""] {
            let p = TunnelPolicy {
                ports: vec![bad.into()],
                ..TunnelPolicy::default()
            };
            assert!(p.validate().is_err(), "{bad} was accepted");
        }
        for (field, p) in [
            (
                "idle 0",
                TunnelPolicy {
                    idle_timeout_minutes: 0,
                    ..TunnelPolicy::default()
                },
            ),
            (
                "max 0",
                TunnelPolicy {
                    max_per_tenant: 0,
                    ..TunnelPolicy::default()
                },
            ),
            (
                "too many rules",
                TunnelPolicy {
                    ports: vec!["22".into(); 65],
                    ..TunnelPolicy::default()
                },
            ),
        ] {
            assert!(p.validate().is_err(), "{field}");
        }
        assert_eq!(
            TunnelPolicy::default().idle_timeout(),
            Duration::from_secs(3600)
        );
        // A policy saved before tunnels existed loads with the defaults.
        let old: crate::tenancy::Policy = serde_json::from_str("{}").unwrap();
        assert_eq!(old.tunnels, TunnelPolicy::default());
    }

    #[test]
    fn tenant_routes() {
        use axum::http::Method;
        assert!(tenant_route_allowed(
            &Method::GET,
            "/fleet/vms/mac/vm/tunnel"
        ));
        assert!(!tenant_route_allowed(
            &Method::POST,
            "/fleet/vms/mac/vm/tunnel"
        ));
        assert!(tenant_route_allowed(&Method::GET, "/fleet/tunnels"));
        assert!(tenant_route_allowed(
            &Method::DELETE,
            "/fleet/tunnels/tun_1"
        ));
        assert!(!tenant_route_allowed(&Method::DELETE, "/fleet/tunnels"));
        assert!(tenant_route_allowed(
            &Method::POST,
            "/fleet/vms/mac/vm/ws-ticket"
        ));
        assert!(!tenant_route_allowed(
            &Method::GET,
            "/fleet/vms/mac/vm/ws-ticket"
        ));
    }

    #[test]
    fn slots_are_limited_per_tenant_and_freed_on_drop() {
        let tunnels = Arc::new(Tunnels::default());
        let a1 = tunnels.reserve(tunnel(Some("acme")), 2).unwrap();
        let a2 = tunnels.reserve(tunnel(Some("acme")), 2).unwrap();
        assert_eq!(
            tunnels.reserve(tunnel(Some("acme")), 2).err(),
            Some(SlotError::TenantLimit(2))
        );
        // Another tenant and the operator have their own count.
        let _g = tunnels.reserve(tunnel(Some("globex")), 2).unwrap();
        let _op = tunnels.reserve(tunnel(None), 2).unwrap();
        assert_eq!(tunnels.visible(&Caller::Admin).len(), 4);
        assert_eq!(tunnels.visible(&Caller::Tenant("acme".into())).len(), 2);
        assert!(
            tunnels
                .visible(&Caller::Tenant("acme".into()))
                .iter()
                .all(|t| t.tenant.as_deref() == Some("acme"))
        );
        let id = a1.tunnel.id.clone();
        drop(a1);
        assert!(tunnels.get(&id).is_none());
        assert!(tunnels.reserve(tunnel(Some("acme")), 2).is_ok());
        drop(a2);
    }

    #[test]
    fn node_urls_and_formatting() {
        assert_eq!(
            node_tunnel_url("http://10.0.0.5:7788/", "ab-12", 22).as_deref(),
            Some("ws://10.0.0.5:7788/v1/vms/ab-12/tunnel?port=22")
        );
        assert_eq!(
            node_tunnel_url("https://mac.lan", "x/../y", 8080).as_deref(),
            Some("wss://mac.lan/v1/vms/x%2F%2E%2E%2Fy/tunnel?port=8080")
        );
        assert_eq!(node_tunnel_url("unix:///tmp/s", "x", 22), None);
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(1536), "1.5 KiB");
        assert_eq!(human_duration(Duration::from_secs(3725)), "1h02m");
        let t = tunnel(Some("acme"));
        t.sent.fetch_add(5, Ordering::Relaxed);
        let v = t.public_json();
        assert_eq!(v["bytes_sent"], 5);
        assert_eq!(v["port"], 22);
        assert!(t.visible_to(&Caller::Tenant("acme".into())));
        assert!(!t.visible_to(&Caller::Tenant("globex".into())));
    }

    fn ticket(expires_in: Duration) -> Ticket {
        Ticket {
            caller: Caller::Admin,
            key: None,
            user: None,
            node: "mac".into(),
            vm_id: "vm".into(),
            vm_name: "vm".into(),
            expires: std::time::Instant::now() + expires_in,
        }
    }

    #[test]
    fn a_screen_ticket_works_once() {
        let t = Tunnels::default();
        let id = t.mint(ticket(Duration::from_secs(30))).unwrap();
        assert!(t.redeem(&id).is_some());
        assert!(t.redeem(&id).is_none(), "second use");
        assert!(t.redeem("not-a-ticket").is_none());
    }

    #[test]
    fn an_expired_screen_ticket_is_refused_and_swept() {
        let t = Tunnels::default();
        let old = t.mint(ticket(Duration::ZERO)).unwrap();
        assert!(t.redeem(&old).is_none());
        for _ in 0..MAX_TICKETS {
            assert!(
                t.mint(ticket(Duration::ZERO)).is_some(),
                "expired ones do not count"
            );
        }
    }

    #[test]
    fn too_many_outstanding_screen_tickets_are_refused() {
        let t = Tunnels::default();
        for _ in 0..MAX_TICKETS {
            assert!(t.mint(ticket(Duration::from_secs(30))).is_some());
        }
        assert!(t.mint(ticket(Duration::from_secs(30))).is_none());
    }

    #[test]
    fn websocket_urls_follow_the_scheme_and_escape_the_id() {
        assert_eq!(ws_url("http://mac:7788/").as_deref(), Some("ws://mac:7788"));
        assert_eq!(ws_url("https://mac").as_deref(), Some("wss://mac"));
        assert_eq!(ws_url("ftp://mac"), None);
        assert_eq!(
            node_tunnel_url("http://mac:7788", "a/b", 22).as_deref(),
            Some("ws://mac:7788/v1/vms/a%2Fb/tunnel?port=22")
        );
    }

    /// A fake node: hands out a ticket (and remembers the bearer token it was asked with), then echoes what the ticket's
    /// socket receives.
    async fn fake_node(bearer: Arc<std::sync::Mutex<Option<String>>>) -> String {
        use axum::routing::{get, post};
        let app = axum::Router::new()
            .route(
                "/v1/vms/{id}/ws-ticket",
                post(
                    move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
                        let bearer = bearer.clone();
                        async move {
                            *bearer.lock().unwrap() = headers
                                .get("authorization")
                                .and_then(|v| v.to_str().ok())
                                .map(str::to_owned);
                            assert_eq!(body["kind"], "vnc");
                            Json(json!({"ticket": "nodeticket1", "expires_in": 30}))
                        }
                    },
                ),
            )
            .route(
                "/console/ws/{ticket}",
                get(|Path(t): Path<String>, ws: WebSocketUpgrade| async move {
                    assert_eq!(t, "nodeticket1");
                    ws.on_upgrade(|mut s| async move {
                        while let Some(Ok(m)) = s.recv().await {
                            if matches!(m, Message::Binary(_)) && s.send(m).await.is_err() {
                                break;
                            }
                        }
                    })
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{addr}")
    }

    /// A screen ticket from central opens the node's VNC socket and carries bytes both ways; the ticket is spent, the
    /// open and close are in the activity log, and the node was not sent the fleet token.
    #[tokio::test]
    async fn a_screen_ticket_relays_the_nodes_vnc_socket() {
        let bearer = Arc::default();
        let node_url = fake_node(Arc::clone(&bearer)).await;
        let mut fleet = fleet();
        fleet.token = Some("fleet-secret".into());
        let info = NodeInfo {
            agent_version: String::new(),
            daemon_version: String::new(),
            proto: 0,
            capabilities: Vec::new(),
            outdated: false,
            name: "mac".into(),
            fluxvm_url: node_url,
            vcpus_total: 8,
            memory_mib_total: 16384,
            vm_count: 0,
            last_seen: Utc::now(),
            cordoned: false,
            labels: HashMap::new(),
            security: Default::default(),
            density: None,
            daemon: None,
            allocated: None,
            apple: None,
        };
        fleet.nodes.lock().await.insert("mac".into(), info);

        let app = axum::Router::new()
            .route(
                "/fleet/vms/{node}/{id}/ws-ticket",
                axum::routing::post(screen_ticket),
            )
            .route("/fleet/ws/{ticket}", axum::routing::get(open_screen))
            .layer(Extension(Caller::Admin))
            .layer(Extension(KeyUsed(None)))
            .layer(Extension(sso::Who(None)))
            .with_state(fleet.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let http = reqwest::Client::new();
        let bad = http
            .post(format!("http://{addr}/fleet/vms/mac/vm/ws-ticket"))
            .json(&json!({"kind": "console"}))
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status(), 400, "only the graphical console is offered");
        let got: Value = http
            .post(format!("http://{addr}/fleet/vms/mac/vm/ws-ticket"))
            .json(&json!({"kind": "vnc"}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let path = got["path"].as_str().unwrap().to_owned();
        assert!(path.starts_with("/fleet/ws/"));

        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}{path}"))
            .await
            .unwrap();
        ws.send(NodeMessage::Binary(b"RFB 003.008\n".to_vec().into()))
            .await
            .unwrap();
        match ws.next().await.unwrap().unwrap() {
            NodeMessage::Binary(b) => assert_eq!(&b[..], b"RFB 003.008\n"),
            other => panic!("expected an echo, got {other:?}"),
        }
        assert_eq!(bearer.lock().unwrap().as_deref(), None);
        let open: Vec<Value> = fleet
            .tunnels
            .visible(&Caller::Admin)
            .iter()
            .map(|t| t.public_json())
            .collect();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0]["kind"], "vnc");

        // The ticket is spent.
        assert!(
            tokio_tungstenite::connect_async(format!("ws://{addr}{path}"))
                .await
                .is_err()
        );
        drop(ws);
    }

    /// Through central's real router: asking for a ticket needs the bearer token, but redeeming one does not (the
    /// ticket is the credential), and nothing else under `/fleet` opens up.
    #[tokio::test]
    async fn only_redeeming_a_screen_ticket_skips_the_bearer_token() {
        use axum::body::Body;
        use tower::ServiceExt;
        let dir = std::env::temp_dir().join(format!("fluxvm-ticket-{}", uuid::Uuid::new_v4()));
        let app = super::super::router(super::super::CentralConfig {
            state_dir: dir.clone(),
            token: Some("t".into()),
            reconcile_interval: None,
            ha: None,
        });
        let send = |method: &str, uri: &str, token: bool, body: &str| {
            let mut req = axum::http::Request::builder().method(method).uri(uri);
            if token {
                req = req.header("authorization", "Bearer t");
            }
            let req = req
                .header("content-type", "application/json")
                .body(Body::from(body.to_owned()))
                .unwrap();
            app.clone().oneshot(req)
        };
        let ask = r#"{"kind":"vnc"}"#;
        assert_eq!(
            send("POST", "/fleet/vms/mac/vm/ws-ticket", false, ask)
                .await
                .unwrap()
                .status(),
            401
        );
        let minted = send("POST", "/fleet/vms/mac/vm/ws-ticket", true, ask)
            .await
            .unwrap();
        assert_eq!(minted.status(), 200);
        let bytes = axum::body::to_bytes(minted.into_body(), 4096)
            .await
            .unwrap();
        let path = serde_json::from_slice::<Value>(&bytes).unwrap()["path"]
            .as_str()
            .unwrap()
            .to_owned();
        // No bearer token, and not a WebSocket upgrade: it gets to the handler (426), not the 401.
        assert_eq!(send("GET", &path, false, "").await.unwrap().status(), 426);
        // The same open door does not extend to the rest of /fleet, nor to other methods on the ticket path.
        assert_eq!(
            send("GET", "/fleet/tunnels", false, "")
                .await
                .unwrap()
                .status(),
            401
        );
        assert_eq!(send("POST", &path, false, "").await.unwrap().status(), 401);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A node chooses its own `fluxvm_url`, so whatever central sends there it gives to the node: never the
    /// operator's fleet token.
    #[tokio::test]
    async fn the_fleet_token_is_never_sent_to_a_nodes_address() {
        use axum::routing::{get, post};
        let seen: Arc<std::sync::Mutex<Vec<Option<String>>>> = Arc::default();
        let note = {
            let seen = Arc::clone(&seen);
            move |h: &axum::http::HeaderMap| {
                seen.lock().unwrap().push(
                    h.get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned),
                )
            }
        };
        let (a, b, c) = (note.clone(), note.clone(), note);
        let app = axum::Router::new()
            .route(
                "/v1/vms/{id}/ws-ticket",
                post(move |h: axum::http::HeaderMap| async move {
                    a(&h);
                    Json(json!({"ticket": "t1"}))
                }),
            )
            .route(
                "/console/ws/{ticket}",
                get(
                    move |h: axum::http::HeaderMap, ws: WebSocketUpgrade| async move {
                        b(&h);
                        ws.on_upgrade(|_| async {})
                    },
                ),
            )
            .route(
                "/v1/vms/{id}/tunnel",
                get(
                    move |h: axum::http::HeaderMap, ws: WebSocketUpgrade| async move {
                        c(&h);
                        ws.on_upgrade(|_| async {})
                    },
                ),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let mut fleet = fleet();
        fleet.token = Some("fleet-secret".into());
        let node: NodeInfo = serde_json::from_value(json!({
            "name": "mac", "fluxvm_url": url, "vcpus_total": 1, "memory_mib_total": 1, "vm_count": 0,
            "last_seen": Utc::now(),
        }))
        .unwrap();
        assert!(
            connect_node_screen(&fleet, &node, "mac", "vm")
                .await
                .is_ok()
        );
        let target = node_tunnel_url(&node.fluxvm_url, "vm", 22).unwrap();
        assert!(
            connect_node(&target, node_token(&fleet, &node), "mac", "vm", 22)
                .await
                .is_ok()
        );
        assert_eq!(*seen.lock().unwrap(), vec![None, None, None]);
    }
}
