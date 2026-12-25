// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Studio username/password login: `GET/DELETE /v1/auth/sessions` (own sessions), `POST /v1/auth/login`, `POST /v1/auth/logout`, `GET /v1/auth/session`, and the
//! cookie-session branch of `auth_middleware`.
//!
//! Model, in one paragraph. A user in `[[auth.users]]` (or `auth.users_file`) signs in with a name and a password
//! checked against an argon2id hash. The daemon answers with an opaque session id, HMAC-signed with a key that is
//! kept in `<state_dir>/studio-sessions.json` (mode 0600) so a restart keeps people signed in; `auth.persist_sessions =
//! false` generates it at start instead, in memory only), in an `HttpOnly`,
//! `SameSite=Strict` cookie (`Secure` when this daemon or a trusted proxy terminates TLS). The id keys a server-side
//! table, which is the revocation list: logout, expiry, a changed password or a removed user all end a session
//! immediately. A session has an idle timeout (sliding) and an absolute lifetime. Changing requests made with the
//! cookie must carry that session's CSRF token in `X-CSRF-Token` (and a matching `Origin`, when the browser sends
//! one). Bearer tokens never touch any of this and keep working unchanged.
//!
//! Abuse controls: failed attempts are counted per user name (known or not) and per client address, with a lockout
//! that doubles on repeats; an unknown user costs the same argon2 verification as a wrong password and gets the
//! same answer; at most a few verifications run at once.

use axum::{
    Extension, Json,
    body::Bytes,
    extract::{ConnectInfo, Request},
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use fluxvm_core::config::{AuthConfig, AuthUser, Config, Role};
use fluxvm_core::passwd;
use http_body_util::BodyExt as _;
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant, SystemTime};

pub const CSRF_HEADER: &str = "x-csrf-token";
const MAX_BODY: usize = 8 * 1024;
const MAX_NAME_LEN: usize = 128;
const MAX_SESSIONS: usize = 2000;
const MAX_SESSIONS_PER_USER: usize = 8;
const MAX_TRACKED: usize = 10_000;
const FAIL_WINDOW_SECS: u64 = 900;
const MAX_LOCK_SECS: u64 = 3600;
const CONCURRENT_HASHES: usize = 4;
/// Defaults for `auth.session_idle_minutes` (4 h: a sleeping laptop or a parked tab keeps its session) and
/// `auth.session_max_hours`. Both are clamped to at least 1.
pub const DEFAULT_IDLE_MINUTES: u64 = 240;
pub const DEFAULT_MAX_HOURS: u64 = 24;
const GENERIC_FAILURE: &str = "Incorrect username or password";

#[derive(Clone, serde::Serialize, Deserialize)]
struct Session {
    user: String,
    fp: String,
    created: u64,
    last: u64,
    csrf: String,
}

#[derive(Default)]
struct Fail {
    count: u32,
    window_start: u64,
    locked_until: u64,
    level: u32,
    last: u64,
}

#[derive(Default)]
struct Inner {
    sessions: HashMap<String, Session>,
    fails: HashMap<String, Fail>,
}

struct UserStore {
    inline: Vec<AuthUser>,
    file: Option<PathBuf>,
    cache: Mutex<FileCache>,
}

struct FileCache {
    checked: Option<Instant>,
    mtime: Option<SystemTime>,
    users: Vec<AuthUser>,
}

impl UserStore {
    fn new(auth: &AuthConfig) -> Self {
        let file_users = auth
            .users_file
            .as_deref()
            .and_then(|p| fluxvm_core::users::load(p).ok())
            .unwrap_or_default();
        let inline = auth
            .users
            .iter()
            .filter(|u| {
                !file_users
                    .iter()
                    .any(|f| f.name.eq_ignore_ascii_case(&u.name))
            })
            .cloned()
            .collect();
        let mtime = auth
            .users_file
            .as_ref()
            .and_then(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok());
        Self {
            inline,
            file: auth.users_file.clone(),
            cache: Mutex::new(FileCache {
                checked: Some(Instant::now()),
                mtime,
                users: file_users,
            }),
        }
    }

    /// How many users exist right now (file plus inline).
    fn count(&self) -> usize {
        let from_file = match &self.file {
            Some(_) => {
                self.refresh();
                self.cache.lock().unwrap().users.len()
            }
            None => 0,
        };
        from_file
            + self
                .inline
                .iter()
                .filter(|u| {
                    !self
                        .cache
                        .lock()
                        .unwrap()
                        .users
                        .iter()
                        .any(|f| f.name.eq_ignore_ascii_case(&u.name))
                })
                .count()
    }

    fn refresh(&self) {
        if let Some(path) = &self.file {
            let mut c = self.cache.lock().unwrap();
            if c.checked
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
            {
                c.checked = Some(Instant::now());
                let m = std::fs::metadata(path).and_then(|m| m.modified()).ok();
                if m != c.mtime
                    && let Ok(u) = fluxvm_core::users::load(path)
                {
                    c.users = u;
                    c.mtime = m;
                }
            }
        }
    }

    /// Looks a user up by name (case-insensitive). The users file is re-read when its mtime changes, checked at
    /// most every two seconds, so `fluxctl user remove|passwd` takes effect without a restart.
    fn find(&self, name: &str) -> Option<AuthUser> {
        if let Some(path) = &self.file {
            let mut c = self.cache.lock().unwrap();
            if c.checked
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
            {
                c.checked = Some(Instant::now());
                let m = std::fs::metadata(path).and_then(|m| m.modified()).ok();
                if m != c.mtime {
                    // A file that cannot be read or parsed keeps the last good list.
                    if let Ok(u) = fluxvm_core::users::load(path) {
                        c.users = u;
                        c.mtime = m;
                    }
                }
            }
            if let Some(u) = c.users.iter().find(|u| u.name.eq_ignore_ascii_case(name)) {
                return Some(u.clone());
            }
        }
        self.inline
            .iter()
            .find(|u| u.name.eq_ignore_ascii_case(name))
            .cloned()
    }
}

/// What a valid session cookie resolves to.
#[derive(Clone, Debug)]
pub struct SessionView {
    pub user: String,
    pub role: Role,
    pub tenant: Option<String>,
    pub csrf: String,
    pub sid: String,
    /// Unix seconds when the session was created (its absolute end is this plus the lifetime).
    pub created: u64,
}

pub struct LoginService {
    enabled: bool,
    blocked: Option<String>,
    secure_cookies: bool,
    trusted_proxy: bool,
    /// Where sessions and the signing key are kept so a restart does not sign everybody out (`None` = in memory only).
    store: Option<PathBuf>,
    saved: AtomicU64,
    idle: u64,
    max_age: u64,
    max_fail: u32,
    lock_base: u64,
    users: UserStore,
    key: [u8; 32],
    dummy: String,
    inner: Mutex<Inner>,
    sem: tokio::sync::Semaphore,
    start: Instant,
    /// Unix time when this service started; `now()` is wall-clock seconds so saved sessions age across restarts.
    wall0: u64,
    skew: AtomicU64,
}

fn b64(b: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

fn ct_eq(a: &str, b: &str) -> bool {
    fluxvm_core::config::constant_time_eq(a, b)
}

impl LoginService {
    pub fn new(cfg: &Config) -> Arc<Self> {
        let a = &cfg.auth;
        let enabled = a.login_configured();
        let loopback = fluxvm_core::config::is_loopback_listen(&cfg.listen);
        let blocked = (enabled && !loopback && !cfg.tls.enabled() && !a.trusted_proxy).then(|| {
            "Password sign-in is turned off because this daemon is reachable over plain HTTP. Put it behind a TLS proxy (auth.trusted_proxy) or configure [tls].".to_string()
        });
        let wall0 = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let idle = a
            .session_idle_minutes
            .unwrap_or(DEFAULT_IDLE_MINUTES)
            .max(1)
            * 60;
        let max_age = a.session_max_hours.unwrap_or(DEFAULT_MAX_HOURS).max(1) * 3600;
        let store = (enabled && a.persist_sessions.unwrap_or(true))
            .then(|| cfg.state_dir.join("studio-sessions.json"));
        let (key, sessions) = store
            .as_deref()
            .and_then(|p| load_store(p, wall0, idle, max_age))
            .unwrap_or_else(|| (passwd::random_bytes(), HashMap::new()));
        Arc::new(Self {
            enabled,
            blocked,
            store,
            saved: AtomicU64::new(wall0),
            wall0,
            secure_cookies: a.secure_cookies(&cfg.tls),
            trusted_proxy: a.trusted_proxy,
            idle,
            max_age,
            max_fail: a.login_max_failures.unwrap_or(5).max(1),
            lock_base: a.login_lockout_seconds.unwrap_or(300).max(1),
            users: UserStore::new(a),
            key,
            dummy: if enabled {
                passwd::dummy_hash()
            } else {
                String::new()
            },
            inner: Mutex::new(Inner {
                sessions,
                ..Inner::default()
            }),
            sem: tokio::sync::Semaphore::new(CONCURRENT_HASHES),
            start: Instant::now(),
            skew: AtomicU64::new(0),
        })
    }

    /// Writes the signing key and live sessions to `studio-sessions.json` (mode 0600, atomic rename). Best effort:
    /// a failure is logged and sign-in keeps working from memory.
    fn persist(&self, g: &Inner) {
        let Some(path) = &self.store else { return };
        let now = self.now();
        self.saved.store(now, Ordering::Relaxed);
        let live: HashMap<&String, &Session> = g
            .sessions
            .iter()
            .filter(|(_, s)| {
                now.saturating_sub(s.last) < self.idle
                    && now.saturating_sub(s.created) < self.max_age
            })
            .collect();
        let body = json!({"version": 1, "key": b64(&self.key), "sessions": live}).to_string();
        if let Err(e) = write_private(path, body.as_bytes()) {
            tracing::warn!(error = %e, path = %path.display(), "could not save Studio sessions");
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled && self.blocked.is_none()
    }

    fn now(&self) -> u64 {
        self.wall0 + self.start.elapsed().as_secs() + self.skew.load(Ordering::Relaxed)
    }

    /// Test hook: moves this service's clock forward.
    #[cfg(test)]
    pub fn advance(&self, secs: u64) {
        self.skew.fetch_add(secs, Ordering::Relaxed);
    }

    fn cookie_name(&self) -> &'static str {
        if self.secure_cookies {
            "__Host-fluxvm_session"
        } else {
            "fluxvm_session"
        }
    }

    fn sign(&self, sid: &str) -> String {
        use hmac::{Hmac, KeyInit, Mac};
        let mut m = Hmac::<sha2::Sha256>::new_from_slice(&self.key).expect("hmac key");
        m.update(sid.as_bytes());
        b64(&m.finalize().into_bytes())
    }

    fn cookie_value(&self, sid: &str) -> String {
        format!("{sid}.{}", self.sign(sid))
    }

    fn set_cookie(&self, value: &str, max_age: u64) -> HeaderValue {
        let secure = if self.secure_cookies { "; Secure" } else { "" };
        HeaderValue::from_str(&format!(
            "{}={value}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}{secure}",
            self.cookie_name()
        ))
        .expect("cookie is ascii")
    }

    fn clear_cookie(&self) -> HeaderValue {
        self.set_cookie("", 0)
    }

    fn cookie_sid(&self, headers: &HeaderMap) -> Option<String> {
        let name = self.cookie_name();
        for h in headers.get_all(header::COOKIE) {
            for part in h.to_str().ok()?.split(';') {
                if let Some((k, v)) = part.trim().split_once('=')
                    && k == name
                    && let Some((sid, mac)) = v.split_once('.')
                    && ct_eq(&self.sign(sid), mac)
                {
                    return Some(sid.to_string());
                }
            }
        }
        None
    }

    /// The session behind the request's cookie, if it is valid, unexpired, and its user still exists with the same
    /// password. Sliding idle expiry: a hit refreshes `last`.
    pub fn session(&self, headers: &HeaderMap) -> Option<SessionView> {
        if !self.enabled() {
            return None;
        }
        let sid = self.cookie_sid(headers)?;
        let now = self.now();
        let s = {
            let g = self.inner.lock().unwrap();
            g.sessions.get(&sid)?.clone()
        };
        let user = self.users.find(&s.user);
        let alive = now.saturating_sub(s.last) < self.idle
            && now.saturating_sub(s.created) < self.max_age
            && user
                .as_ref()
                .is_some_and(|u| passwd::fingerprint(&u.password_hash) == s.fp);
        let mut g = self.inner.lock().unwrap();
        if !alive {
            g.sessions.remove(&sid);
            self.persist(&g);
            return None;
        }
        let user = user?;
        if let Some(e) = g.sessions.get_mut(&sid) {
            e.last = now;
        }
        if now.saturating_sub(self.saved.load(Ordering::Relaxed)) >= 60 {
            self.persist(&g);
        }
        Some(SessionView {
            user: user.name,
            role: user.role,
            tenant: user.tenant,
            csrf: s.csrf,
            sid,
            created: s.created,
        })
    }

    /// CSRF rules for a request authenticated by cookie: reads pass; anything else needs the session's token in
    /// `X-CSRF-Token`, and an `Origin` (when present) equal to the host the request was sent to.
    pub fn csrf_ok(
        &self,
        method: &Method,
        uri: &Uri,
        headers: &HeaderMap,
        s: &SessionView,
    ) -> bool {
        if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
            return true;
        }
        let tok = headers.get(CSRF_HEADER).and_then(|v| v.to_str().ok());
        tok.is_some_and(|t| ct_eq(t, &s.csrf)) && self.origin_ok(uri, headers)
    }

    fn origin_ok(&self, uri: &Uri, headers: &HeaderMap) -> bool {
        if headers
            .get("sec-fetch-site")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v == "cross-site")
        {
            return false;
        }
        let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
            return true;
        };
        let host = self.request_host(uri, headers);
        let Some(host) = host else { return false };
        origin
            .split_once("://")
            .is_some_and(|(_, o)| o.eq_ignore_ascii_case(&host))
    }

    /// The host (and port) the request was sent to: with `trusted_proxy` the proxy's `X-Forwarded-Host`, else the
    /// `Host` header, else the URI authority. HTTP/2 has no `Host` header: the authority travels as the
    /// `:authority` pseudo-header, which hyper puts in the request URI.
    fn request_host(&self, uri: &Uri, headers: &HeaderMap) -> Option<String> {
        let fwd = if self.trusted_proxy {
            headers.get("x-forwarded-host")
        } else {
            None
        };
        match fwd.or_else(|| headers.get(header::HOST)) {
            Some(v) => v
                .to_str()
                .ok()
                .map(|h| h.split(',').next().unwrap_or("").trim().to_string()),
            // Never compare userinfo.
            None => uri
                .authority()
                .map(|a| a.as_str().rsplit('@').next().unwrap_or("").to_string()),
        }
    }

    /// Client address for rate limiting: the socket peer, or with `trusted_proxy` the last `X-Forwarded-For`
    /// entry (the one the proxy itself appended).
    fn client_ip(&self, headers: &HeaderMap, peer: Option<IpAddr>) -> String {
        if self.trusted_proxy
            && let Some(ip) = headers
                .get("x-forwarded-for")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.rsplit(',').next())
                .map(str::trim)
                .and_then(|v| v.parse::<IpAddr>().ok())
        {
            return ip.to_string();
        }
        peer.map_or_else(|| "unknown".into(), |p| p.to_string())
    }

    fn locked_for(&self, keys: &[String]) -> Option<u64> {
        let now = self.now();
        let g = self.inner.lock().unwrap();
        keys.iter()
            .filter_map(|k| g.fails.get(k))
            .filter(|f| f.locked_until > now)
            .map(|f| f.locked_until - now)
            .max()
    }

    /// Records a failure against each key; returns the lockout it triggered, if any.
    fn fail(&self, keys: &[(String, u32)]) -> Option<u64> {
        let now = self.now();
        let mut g = self.inner.lock().unwrap();
        if g.fails.len() >= MAX_TRACKED {
            g.fails.retain(|_, f| {
                f.locked_until > now || now.saturating_sub(f.last) < FAIL_WINDOW_SECS
            });
            if g.fails.len() >= MAX_TRACKED {
                // Still full of live entries: forget the oldest so memory stays bounded.
                if let Some(k) = g
                    .fails
                    .iter()
                    .min_by_key(|(_, f)| f.last)
                    .map(|(k, _)| k.clone())
                {
                    g.fails.remove(&k);
                }
            }
        }
        let mut locked = None;
        for (k, limit) in keys {
            let f = g.fails.entry(k.clone()).or_default();
            if now.saturating_sub(f.last) > MAX_LOCK_SECS * 2 {
                f.level = 0;
            }
            if now.saturating_sub(f.window_start) > FAIL_WINDOW_SECS || f.count == 0 {
                f.window_start = now;
                f.count = 0;
            }
            f.count += 1;
            f.last = now;
            if f.count >= *limit {
                let dur = (self.lock_base << f.level.min(10)).min(MAX_LOCK_SECS);
                f.locked_until = now + dur;
                f.level += 1;
                f.count = 0;
                locked = Some(locked.map_or(dur, |l: u64| l.max(dur)));
            }
        }
        locked
    }

    fn forget_user(&self, key: &str) {
        let mut g = self.inner.lock().unwrap();
        if let Some(f) = g.fails.get_mut(key) {
            f.count = 0;
            f.level = 0;
        }
    }

    fn create_session(&self, u: &AuthUser) -> (String, SessionView, u64) {
        let now = self.now();
        let sid = b64(&passwd::random_bytes::<32>());
        let csrf = b64(&passwd::random_bytes::<32>());
        let mut g = self.inner.lock().unwrap();
        let (idle, max_age) = (self.idle, self.max_age);
        g.sessions.retain(|_, s| {
            now.saturating_sub(s.last) < idle && now.saturating_sub(s.created) < max_age
        });
        let mut mine: Vec<(String, u64)> = g
            .sessions
            .iter()
            .filter(|(_, s)| s.user.eq_ignore_ascii_case(&u.name))
            .map(|(k, s)| (k.clone(), s.created))
            .collect();
        mine.sort_by_key(|(_, c)| *c);
        while mine.len() >= MAX_SESSIONS_PER_USER {
            let (k, _) = mine.remove(0);
            g.sessions.remove(&k);
        }
        if g.sessions.len() >= MAX_SESSIONS
            && let Some(k) = g
                .sessions
                .iter()
                .min_by_key(|(_, s)| s.last)
                .map(|(k, _)| k.clone())
        {
            g.sessions.remove(&k);
        }
        g.sessions.insert(
            sid.clone(),
            Session {
                user: u.name.clone(),
                fp: passwd::fingerprint(&u.password_hash),
                created: now,
                last: now,
                csrf: csrf.clone(),
            },
        );
        self.persist(&g);
        let view = SessionView {
            user: u.name.clone(),
            role: u.role,
            tenant: u.tenant.clone(),
            csrf,
            sid: sid.clone(),
            created: now,
        };
        (self.cookie_value(&sid), view, self.max_age)
    }

    /// Verifies on a blocking thread, bounded in parallelism. Always does one full argon2 verification.
    async fn verify(&self, hash: String, password: String) -> bool {
        let Ok(_permit) = self.sem.acquire().await else {
            return false;
        };
        tokio::task::spawn_blocking(move || passwd::verify_password(&hash, &password))
            .await
            .unwrap_or(false)
    }
}

/// Reads `studio-sessions.json`: the signing key and the sessions still inside their idle and absolute limits.
/// `None` when the file is absent, unreadable or malformed (the caller then starts fresh).
fn load_store(
    path: &std::path::Path,
    now: u64,
    idle: u64,
    max_age: u64,
) -> Option<([u8; 32], HashMap<String, Session>)> {
    #[derive(Deserialize)]
    struct File {
        key: String,
        #[serde(default)]
        sessions: HashMap<String, Session>,
    }
    use base64::Engine as _;
    let f: File = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let key: [u8; 32] = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(f.key)
        .ok()?
        .try_into()
        .ok()?;
    let sessions = f
        .sessions
        .into_iter()
        .filter(|(_, s)| {
            now.saturating_sub(s.last) < idle && now.saturating_sub(s.created) < max_age
        })
        .collect();
    Some((key, sessions))
}

fn write_private(path: &std::path::Path, body: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        o.mode(0o600);
    }
    let mut f = o.open(&tmp)?;
    f.write_all(body)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

fn audit(event: &str, user: &str, ip: &str, status: u16) {
    let user: String = user.chars().filter(|c| !c.is_control()).take(64).collect();
    tracing::info!(target: "fluxvm_audit", event = event, user = %user, client = %ip, status = status, "audit");
    fluxvm_scheduler::audit::record(
        fluxvm_scheduler::audit::Entry::new(event)
            .target(&user)
            .actor(&user)
            .source("studio-login")
            .outcome(fluxvm_scheduler::audit::Outcome::from_status(status))
            .detail("client", ip),
    );
}

fn no_store(mut r: Response) -> Response {
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn err(status: StatusCode, code: &str, msg: &str) -> Response {
    no_store((status, Json(json!({"error": msg, "code": code}))).into_response())
}

fn peer_of(req: &Request) -> Option<IpAddr> {
    req.extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip())
}

fn role_str(r: Role) -> &'static str {
    match r {
        Role::Admin => "admin",
        Role::ReadOnly => "read-only",
    }
}

/// `GET /v1/auth/session`: public. Tells the sign-in page what is on offer and, with a valid cookie, who is signed
/// in and the CSRF token to send with changes.
pub async fn session_info(Extension(svc): Extension<Arc<LoginService>>, req: Request) -> Response {
    // Password login is set up but nobody has been added yet: the page explains how to create the first account.
    let setup_required = svc.enabled() && svc.users.count() == 0;
    let mut body = json!({
        "login_enabled": svc.enabled() && !setup_required,
        "setup_required": setup_required,
        "authenticated": false,
        "version": env!("CARGO_PKG_VERSION"),
    });
    if let Some(reason) = &svc.blocked {
        body["login_blocked_reason"] = json!(reason);
    }
    if let Some(s) = svc.session(req.headers()) {
        body["authenticated"] = json!(true);
        body["user"] = json!(s.user);
        body["role"] = json!(role_str(s.role));
        body["csrf"] = json!(s.csrf);
        body["idle_seconds"] = json!(svc.idle);
        // Lets Studio warn before the session ends. Times only, never an id or token. `now` is the daemon's clock so
        // the browser can correct for its own skew; idle is sliding (each request moves it), the absolute end is fixed.
        body["max_seconds"] = json!(svc.max_age);
        body["expires_at"] = json!(s.created.saturating_add(svc.max_age));
        body["now"] = json!(svc.now());
    }
    no_store(Json(body).into_response())
}

#[derive(Deserialize)]
struct LoginBody {
    username: String,
    password: String,
}

/// `POST /v1/auth/login`.
pub async fn login(Extension(svc): Extension<Arc<LoginService>>, req: Request) -> Response {
    if !svc.enabled() {
        return match &svc.blocked {
            Some(m) => err(StatusCode::FORBIDDEN, "LOGIN_DISABLED", m),
            None => err(
                StatusCode::NOT_FOUND,
                "LOGIN_DISABLED",
                "password sign-in is not enabled on this daemon",
            ),
        };
    }
    let (parts, body) = req.into_parts();
    let headers = &parts.headers;
    let peer = parts
        .extensions
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip());
    if parts.method != Method::POST {
        return err(StatusCode::METHOD_NOT_ALLOWED, "METHOD", "use POST");
    }
    if svc.trusted_proxy
        && !headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| {
                v.split(',')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case("https")
            })
    {
        return err(
            StatusCode::BAD_REQUEST,
            "HTTPS_REQUIRED",
            "Sign-in is only available over HTTPS. Open the https:// address of this site.",
        );
    }
    if !svc.origin_ok(&parts.uri, headers) {
        return err(
            StatusCode::FORBIDDEN,
            "CSRF",
            "cross-site sign-in request refused",
        );
    }
    if !headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"))
    {
        return err(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "CONTENT_TYPE",
            "send application/json",
        );
    }
    let bytes: Bytes = match http_body_util::Limited::new(body, MAX_BODY).collect().await {
        Ok(b) => b.to_bytes(),
        Err(_) => {
            return err(
                StatusCode::PAYLOAD_TOO_LARGE,
                "TOO_LARGE",
                "request too large",
            );
        }
    };
    let Ok(LoginBody { username, password }) = serde_json::from_slice(&bytes) else {
        return err(
            StatusCode::BAD_REQUEST,
            "BAD_REQUEST",
            "expected {\"username\",\"password\"}",
        );
    };
    let ip = svc.client_ip(headers, peer);
    let ukey = format!(
        "u:{}",
        username
            .to_lowercase()
            .chars()
            .take(MAX_NAME_LEN)
            .collect::<String>()
    );
    let ikey = format!("ip:{ip}");
    if let Some(wait) = svc.locked_for(&[ukey.clone(), ikey.clone()]) {
        audit("auth.login_locked", &username, &ip, 429);
        return locked_response(wait);
    }
    let too_long = username.len() > MAX_NAME_LEN || password.len() > passwd::MAX_PASSWORD_LEN;
    let user = if too_long {
        None
    } else {
        svc.users.find(&username)
    };
    // One argon2 verification whether or not the user exists.
    let hash = user
        .as_ref()
        .map_or_else(|| svc.dummy.clone(), |u| u.password_hash.clone());
    let pw = if too_long { String::new() } else { password };
    let matched = svc.verify(hash, pw).await;
    match user {
        Some(u) if matched => {
            svc.forget_user(&ukey);
            let (cookie, view, max_age) = svc.create_session(&u);
            audit("auth.login_success", &u.name, &ip, 200);
            let mut r = Json(json!({
                "ok": true,
                "user": view.user,
                "role": role_str(view.role),
                "csrf": view.csrf,
                "idle_seconds": svc.idle,
                "max_seconds": max_age,
            }))
            .into_response();
            r.headers_mut()
                .append(header::SET_COOKIE, svc.set_cookie(&cookie, max_age));
            no_store(r)
        }
        _ => {
            let locked = svc.fail(&[(ukey, svc.max_fail), (ikey, svc.max_fail.saturating_mul(4))]);
            audit("auth.login_failed", &username, &ip, 401);
            fluxvm_core::metrics::inc_auth_deny();
            match locked {
                Some(wait) => locked_response(wait),
                None => err(
                    StatusCode::UNAUTHORIZED,
                    "INVALID_CREDENTIALS",
                    GENERIC_FAILURE,
                ),
            }
        }
    }
}

fn locked_response(wait: u64) -> Response {
    let mut r = no_store(
        (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({
                "error": "Too many attempts. Try again later.",
                "code": "LOCKED_OUT",
                "retry_after_seconds": wait,
            })),
        )
            .into_response(),
    );
    r.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(wait));
    r
}

/// `POST /v1/auth/logout`: ends the cookie session (needs its CSRF token) and clears the cookie.
pub async fn logout(Extension(svc): Extension<Arc<LoginService>>, req: Request) -> Response {
    let ip = svc.client_ip(req.headers(), peer_of(&req));
    let Some(s) = svc.session(req.headers()) else {
        let mut r = Json(json!({"ok": true})).into_response();
        r.headers_mut()
            .append(header::SET_COOKIE, svc.clear_cookie());
        return no_store(r);
    };
    if !svc.csrf_ok(req.method(), req.uri(), req.headers(), &s) {
        return err(
            StatusCode::FORBIDDEN,
            "CSRF",
            "missing or wrong X-CSRF-Token",
        );
    }
    {
        let mut g = svc.inner.lock().unwrap();
        g.sessions.remove(&s.sid);
        svc.persist(&g);
    }
    audit("auth.logout", &s.user, &ip, 200);
    let mut r = Json(json!({"ok": true})).into_response();
    r.headers_mut()
        .append(header::SET_COOKIE, svc.clear_cookie());
    no_store(r)
}

impl LoginService {
    /// Opaque, stable (key-derived) handle for a session: safe to show, useless as a credential.
    fn short_id(&self, sid: &str) -> String {
        self.sign(&format!("short-id:{sid}"))
            .chars()
            .take(16)
            .collect()
    }
}

/// Resolves the caller for the session-management routes: a cookie session whose CSRF rules pass.
#[allow(clippy::result_large_err)]
fn own_session(svc: &LoginService, req: &Request) -> Result<SessionView, Response> {
    let Some(s) = svc.session(req.headers()) else {
        return Err(err(
            StatusCode::UNAUTHORIZED,
            "UNAUTHENTICATED",
            "sign in first",
        ));
    };
    if !svc.csrf_ok(req.method(), req.uri(), req.headers(), &s) {
        return Err(err(
            StatusCode::FORBIDDEN,
            "CSRF",
            "missing or wrong X-CSRF-Token",
        ));
    }
    Ok(s)
}

/// `GET /v1/auth/sessions`: the caller's own live sessions, newest first. Each has an opaque short `id`, never the
/// session id, cookie or CSRF token.
pub async fn list_sessions(Extension(svc): Extension<Arc<LoginService>>, req: Request) -> Response {
    let me = match own_session(&svc, &req) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let now = svc.now();
    let mut rows: Vec<(u64, serde_json::Value)> = {
        let g = svc.inner.lock().unwrap();
        g.sessions
            .iter()
            .filter(|(_, s)| {
                s.user.eq_ignore_ascii_case(&me.user)
                    && now.saturating_sub(s.last) < svc.idle
                    && now.saturating_sub(s.created) < svc.max_age
            })
            .map(|(sid, s)| {
                (
                    s.created,
                    json!({
                        "id": svc.short_id(sid),
                        "created": s.created,
                        "last_seen": s.last,
                        "current": *sid == me.sid,
                    }),
                )
            })
            .collect()
    };
    rows.sort_by_key(|(c, _)| std::cmp::Reverse(*c));
    let rows: Vec<_> = rows.into_iter().map(|(_, v)| v).collect();
    no_store(Json(json!({"sessions": rows, "now": now})).into_response())
}

/// `DELETE /v1/auth/sessions/{id}`: ends one of the caller's other sessions by its short id.
pub async fn revoke_session(
    Extension(svc): Extension<Arc<LoginService>>,
    axum::extract::Path(id): axum::extract::Path<String>,
    req: Request,
) -> Response {
    let me = match own_session(&svc, &req) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let ip = svc.client_ip(req.headers(), peer_of(&req));
    let found = {
        let mut g = svc.inner.lock().unwrap();
        let key = g
            .sessions
            .iter()
            .find(|(sid, s)| {
                s.user.eq_ignore_ascii_case(&me.user) && ct_eq(&svc.short_id(sid), &id)
            })
            .map(|(k, _)| k.clone());
        match key {
            Some(k) if k == me.sid => {
                return err(
                    StatusCode::CONFLICT,
                    "CURRENT_SESSION",
                    "this is the session you are using; sign out instead",
                );
            }
            Some(k) => {
                g.sessions.remove(&k);
                svc.persist(&g);
                true
            }
            None => false,
        }
    };
    if !found {
        return err(StatusCode::NOT_FOUND, "NOT_FOUND", "no such session");
    }
    audit("auth.session.revoke", &me.user, &ip, 200);
    no_store(Json(json!({"ok": true, "revoked": 1})).into_response())
}

/// `DELETE /v1/auth/sessions`: ends every other session of the caller; the current one stays.
pub async fn revoke_other_sessions(
    Extension(svc): Extension<Arc<LoginService>>,
    req: Request,
) -> Response {
    let me = match own_session(&svc, &req) {
        Ok(s) => s,
        Err(r) => return r,
    };
    let ip = svc.client_ip(req.headers(), peer_of(&req));
    let n = {
        let mut g = svc.inner.lock().unwrap();
        let before = g.sessions.len();
        g.sessions
            .retain(|sid, s| *sid == me.sid || !s.user.eq_ignore_ascii_case(&me.user));
        let n = before - g.sessions.len();
        svc.persist(&g);
        n
    };
    audit("auth.session.revoke_others", &me.user, &ip, 200);
    no_store(Json(json!({"ok": true, "revoked": n})).into_response())
}

/// Result of looking for a cookie session in `auth_middleware`.
pub enum CookieAuth {
    /// No usable cookie.
    None,
    Ok(SessionView),
    /// A valid session, but a changing request without its CSRF token.
    CsrfFailed(SessionView),
}

impl LoginService {
    pub fn authenticate(&self, req: &Request) -> CookieAuth {
        match self.session(req.headers()) {
            None => CookieAuth::None,
            Some(s) if self.csrf_ok(req.method(), req.uri(), req.headers(), &s) => {
                CookieAuth::Ok(s)
            }
            Some(s) => CookieAuth::CsrfFailed(s),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use axum::body::Body;
    use fluxvm_core::config::{ApiToken, Config, TlsConfig};
    use fluxvm_scheduler::VmManager;
    use tower::ServiceExt as _;

    const PW: &str = "correct horse battery staple";

    fn user(name: &str, role: Role, pw: &str) -> AuthUser {
        AuthUser {
            name: name.into(),
            role,
            password_hash: passwd::hash_password(pw).unwrap(),
            tenant: None,
        }
    }

    struct Rig {
        app: Router,
        svc: Arc<LoginService>,
    }

    fn rig_with(cfg_edit: impl FnOnce(&mut Config)) -> Rig {
        let dir = Box::leak(Box::new(tempfile::tempdir().unwrap()));
        let mut cfg = Config {
            state_dir: dir.path().join("state"),
            run_dir: dir.path().join("run"),
            ..Config::default()
        };
        cfg.auth.users = vec![
            user("alice", Role::Admin, PW),
            user("bob", Role::ReadOnly, PW),
        ];
        cfg.auth.tokens = vec![ApiToken {
            token: "tok-admin-0123456789abcdef".into(),
            role: Role::Admin,
            name: Some("ci".into()),
            tenant: None,
        }];
        cfg_edit(&mut cfg);
        let svc = LoginService::new(&cfg);
        let m = VmManager::new(cfg).unwrap();
        Rig {
            app: crate::router_with_login(m, svc.clone()),
            svc,
        }
    }

    fn rig() -> Rig {
        rig_with(|c| c.auth.login_max_failures = Some(3))
    }

    struct Reply {
        status: StatusCode,
        headers: HeaderMap,
        body: serde_json::Value,
    }

    impl Reply {
        fn cookie(&self) -> Option<String> {
            self.headers
                .get(header::SET_COOKIE)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        }
        /// `name=value` part only, for sending back.
        fn cookie_pair(&self) -> String {
            self.cookie()
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .to_string()
        }
    }

    async fn send(
        app: &Router,
        method: &str,
        uri: &str,
        headers: &[(&str, &str)],
        body: Option<serde_json::Value>,
    ) -> Reply {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header("host", "studio.test");
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let body = match body {
            Some(j) => {
                b = b.header("content-type", "application/json");
                Body::from(j.to_string())
            }
            None => Body::empty(),
        };
        let resp = app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
        let (parts, body) = resp.into_parts();
        let bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap();
        Reply {
            status: parts.status,
            headers: parts.headers,
            body: serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        }
    }

    async fn login(app: &Router, user: &str, pw: &str, extra: &[(&str, &str)]) -> Reply {
        send(
            app,
            "POST",
            "/v1/auth/login",
            extra,
            Some(json!({"username": user, "password": pw})),
        )
        .await
    }

    const ADMIN_POST: &str = "/v1/host/hibernation/check";

    #[tokio::test]
    async fn login_sets_a_locked_down_cookie_and_the_session_works() {
        let r = rig();
        let l = login(&r.app, "alice", PW, &[]).await;
        assert_eq!(l.status, StatusCode::OK, "{:?}", l.body);
        let c = l.cookie().unwrap();
        assert!(
            c.contains("HttpOnly") && c.contains("SameSite=Strict") && c.contains("Path=/"),
            "{c}"
        );
        assert!(
            !c.contains("Secure"),
            "plain loopback http must not set Secure: {c}"
        );
        assert!(l.body["csrf"].as_str().unwrap().len() >= 32);
        assert_eq!(l.body["role"], "admin");
        // Not the password anywhere in the reply.
        assert!(!l.body.to_string().contains(PW) && !c.contains(PW));
        let v = send(
            &r.app,
            "GET",
            "/v1/vms",
            &[("cookie", &l.cookie_pair())],
            None,
        )
        .await;
        assert_eq!(v.status, StatusCode::OK);
        let s = send(
            &r.app,
            "GET",
            "/v1/auth/session",
            &[("cookie", &l.cookie_pair())],
            None,
        )
        .await;
        assert_eq!(s.body["authenticated"], true);
        assert_eq!(s.body["user"], "alice");
        let anon = send(&r.app, "GET", "/v1/auth/session", &[], None).await;
        assert_eq!(anon.body["authenticated"], false);
        assert_eq!(anon.body["login_enabled"], true);
        // And without any credential the API still refuses.
        assert_eq!(
            send(&r.app, "GET", "/v1/vms", &[], None).await.status,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn behind_a_trusted_proxy_the_cookie_is_secure_host_prefixed_and_https_is_required() {
        let r = rig_with(|c| c.auth.trusted_proxy = true);
        let plain = login(&r.app, "alice", PW, &[("x-forwarded-proto", "http")]).await;
        assert_eq!(plain.status, StatusCode::BAD_REQUEST);
        assert!(plain.cookie().is_none());
        let none = login(&r.app, "alice", PW, &[]).await;
        assert_eq!(none.status, StatusCode::BAD_REQUEST);
        let ok = login(&r.app, "alice", PW, &[("x-forwarded-proto", "https")]).await;
        assert_eq!(ok.status, StatusCode::OK);
        let c = ok.cookie().unwrap();
        assert!(
            c.starts_with("__Host-fluxvm_session=")
                && c.contains("; Secure")
                && c.contains("HttpOnly")
                && c.contains("SameSite=Strict"),
            "{c}"
        );
    }

    #[tokio::test]
    async fn plain_http_beyond_loopback_disables_password_login() {
        let r = rig_with(|c| c.listen = "0.0.0.0:7788".into());
        let l = login(&r.app, "alice", PW, &[]).await;
        assert_eq!(l.status, StatusCode::FORBIDDEN);
        assert!(l.cookie().is_none());
        let s = send(&r.app, "GET", "/v1/auth/session", &[], None).await;
        assert_eq!(s.body["login_enabled"], false);
        assert!(
            s.body["login_blocked_reason"]
                .as_str()
                .unwrap()
                .contains("plain HTTP")
        );
        // With TLS configured the daemon terminates TLS itself: allowed.
        let r = rig_with(|c| {
            c.listen = "0.0.0.0:7788".into();
            c.tls = TlsConfig {
                cert: Some("c".into()),
                key: Some("k".into()),
                ..Default::default()
            };
        });
        assert_eq!(login(&r.app, "alice", PW, &[]).await.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn unknown_user_and_wrong_password_are_indistinguishable_and_cost_the_same() {
        let r = rig_with(|c| c.auth.login_max_failures = Some(1000));
        let a = login(&r.app, "alice", "not the password at all", &[]).await;
        let b = login(&r.app, "nobody-here", "not the password at all", &[]).await;
        assert_eq!(a.status, StatusCode::UNAUTHORIZED);
        assert_eq!(a.status, b.status);
        assert_eq!(a.body, b.body);
        assert_eq!(a.body["error"], "Incorrect username or password");
        assert!(a.cookie().is_none() && b.cookie().is_none());
        let time = |name: &'static str| {
            let app = r.app.clone();
            async move {
                let mut v = Vec::new();
                for _ in 0..5 {
                    let t = Instant::now();
                    login(&app, name, "not the password at all", &[]).await;
                    v.push(t.elapsed());
                }
                v.sort();
                v[2]
            }
        };
        let (known, unknown) = (time("alice").await, time("nobody-here").await);
        // Both run one argon2 verification, so neither is "fast": within a factor of two of each other.
        let (lo, hi) = (known.min(unknown), known.max(unknown));
        assert!(hi < lo * 2, "known {known:?} vs unknown {unknown:?}");
        assert!(
            unknown > Duration::from_millis(5),
            "unknown user skipped hashing: {unknown:?}"
        );
    }

    #[tokio::test]
    async fn repeated_failures_lock_out_even_the_right_password_then_recover() {
        let r = rig();
        for i in 0..2 {
            assert_eq!(
                login(&r.app, "alice", "wrong wrong wrong", &[])
                    .await
                    .status,
                StatusCode::UNAUTHORIZED,
                "{i}"
            );
        }
        let third = login(&r.app, "alice", "wrong wrong wrong", &[]).await;
        assert_eq!(third.status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(third.body["retry_after_seconds"], 300);
        assert_eq!(third.headers.get(header::RETRY_AFTER).unwrap(), "300");
        let locked = login(&r.app, "alice", PW, &[]).await;
        assert_eq!(
            locked.status,
            StatusCode::TOO_MANY_REQUESTS,
            "the right password does not unlock early"
        );
        // An unknown name locks identically (no enumeration through the lockout either).
        for _ in 0..2 {
            login(&r.app, "ghost", "wrong wrong wrong", &[]).await;
        }
        assert_eq!(
            login(&r.app, "ghost", "wrong wrong wrong", &[])
                .await
                .status,
            StatusCode::TOO_MANY_REQUESTS
        );
        // bob is unaffected by alice's lockout.
        assert_eq!(login(&r.app, "bob", PW, &[]).await.status, StatusCode::OK);
        r.svc.advance(301);
        assert_eq!(login(&r.app, "alice", PW, &[]).await.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn a_client_address_is_locked_out_across_user_names() {
        let r = rig_with(|c| c.auth.login_max_failures = Some(2)); // ip limit = 8
        let ip: SocketAddr = "198.51.100.7:4000".parse().unwrap();
        let mut last = StatusCode::OK;
        for i in 0..8 {
            let mut req = Request::builder()
                .method("POST")
                .uri("/v1/auth/login")
                .header("host", "studio.test")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"username": format!("name{i}"), "password": "x"}).to_string(),
                ))
                .unwrap();
            req.extensions_mut().insert(ConnectInfo(ip));
            last = r.app.clone().oneshot(req).await.unwrap().status();
        }
        assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
        // Another address can still sign in.
        assert_eq!(login(&r.app, "alice", PW, &[]).await.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn sessions_expire_idle_and_absolute_and_are_revoked_by_logout() {
        let r = rig();
        let l = login(&r.app, "alice", PW, &[]).await;
        let ck = l.cookie_pair();
        let get = |app: &Router, ck: String| {
            let app = app.clone();
            async move {
                send(&app, "GET", "/v1/vms", &[("cookie", &ck)], None)
                    .await
                    .status
            }
        };
        // Defaults: 4 h idle, 24 h in all.
        r.svc.advance(239 * 60);
        assert_eq!(
            get(&r.app, ck.clone()).await,
            StatusCode::OK,
            "activity refreshes the idle timer"
        );
        r.svc.advance(239 * 60);
        assert_eq!(get(&r.app, ck.clone()).await, StatusCode::OK);
        r.svc.advance(241 * 60);
        assert_eq!(
            get(&r.app, ck.clone()).await,
            StatusCode::UNAUTHORIZED,
            "idle expiry"
        );
        // Absolute lifetime: stay active every 2 hours and still lose the session at 24 h.
        let l = login(&r.app, "alice", PW, &[]).await;
        let ck = l.cookie_pair();
        for _ in 0..11 {
            r.svc.advance(120 * 60);
            assert_eq!(get(&r.app, ck.clone()).await, StatusCode::OK);
        }
        r.svc.advance(120 * 60);
        assert_eq!(
            get(&r.app, ck.clone()).await,
            StatusCode::UNAUTHORIZED,
            "absolute expiry"
        );
        // Logout needs the CSRF token, then the session is gone server-side (the old cookie is dead).
        let l = login(&r.app, "alice", PW, &[]).await;
        let ck = l.cookie_pair();
        let csrf = l.body["csrf"].as_str().unwrap().to_string();
        assert_eq!(
            send(&r.app, "POST", "/v1/auth/logout", &[("cookie", &ck)], None)
                .await
                .status,
            StatusCode::FORBIDDEN
        );
        let out = send(
            &r.app,
            "POST",
            "/v1/auth/logout",
            &[("cookie", &ck), ("x-csrf-token", &csrf)],
            None,
        )
        .await;
        assert_eq!(out.status, StatusCode::OK);
        assert!(out.cookie().unwrap().contains("Max-Age=0"));
        assert_eq!(get(&r.app, ck).await, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn the_defaults_are_four_hours_idle_and_a_day_in_all_and_keep_their_minimum() {
        assert_eq!((DEFAULT_IDLE_MINUTES, DEFAULT_MAX_HOURS), (240, 24));
        let r = rig();
        assert_eq!((r.svc.idle, r.svc.max_age), (240 * 60, 24 * 3600));
        let r = rig_with(|c| {
            c.auth.session_idle_minutes = Some(0);
            c.auth.session_max_hours = Some(0);
        });
        assert_eq!((r.svc.idle, r.svc.max_age), (60, 3600), "clamped to 1");
        let r = rig_with(|c| {
            c.auth.session_idle_minutes = Some(30);
            c.auth.session_max_hours = Some(12);
        });
        assert_eq!(
            (r.svc.idle, r.svc.max_age),
            (1800, 12 * 3600),
            "settings still win"
        );
    }

    #[tokio::test]
    async fn the_session_endpoint_tells_studio_when_the_session_ends_and_nothing_secret() {
        let r = rig();
        // The clock follows real elapsed time, so bracket sign-in rather than assume it
        // landed on one exact second.
        let before = r.svc.now();
        let l = login(&r.app, "alice", PW, &[]).await;
        let after = r.svc.now();
        let ck = l.cookie_pair();
        r.svc.advance(3600);
        let s = send(&r.app, "GET", "/v1/auth/session", &[("cookie", &ck)], None).await;
        assert_eq!(s.body["authenticated"], true);
        assert_eq!(s.body["idle_seconds"], 240 * 60);
        assert_eq!(s.body["max_seconds"], 24 * 3600);
        let (now, end) = (
            s.body["now"].as_u64().unwrap(),
            s.body["expires_at"].as_u64().unwrap(),
        );
        assert!(
            (before + 24 * 3600..=after + 24 * 3600).contains(&end),
            "absolute end is fixed at sign-in + 24 h: end {end}, sign-in in {before}..={after}"
        );
        // One hour of skew was added after sign-in; the end must not have moved with it.
        assert!(
            (23 * 3600 - 2..=23 * 3600).contains(&(end - now)),
            "activity does not slide the end: {} s left",
            end - now
        );
        let anon = send(&r.app, "GET", "/v1/auth/session", &[], None).await;
        assert!(anon.body.get("expires_at").is_none() && anon.body.get("now").is_none());
    }

    #[tokio::test]
    async fn changing_requests_with_the_cookie_need_the_csrf_token_and_a_same_origin() {
        let r = rig();
        let l = login(&r.app, "alice", PW, &[]).await;
        let ck = l.cookie_pair();
        let csrf = l.body["csrf"].as_str().unwrap().to_string();
        let post = |h: Vec<(&'static str, String)>| {
            let app = r.app.clone();
            async move {
                let h: Vec<(&str, &str)> = h.iter().map(|(k, v)| (*k, v.as_str())).collect();
                send(&app, "POST", ADMIN_POST, &h, None).await
            }
        };
        let no = post(vec![("cookie", ck.clone())]).await;
        assert_eq!(no.status, StatusCode::FORBIDDEN);
        assert_eq!(no.body["code"], "CSRF");
        assert_eq!(
            post(vec![
                ("cookie", ck.clone()),
                ("x-csrf-token", "x".repeat(43))
            ])
            .await
            .status,
            StatusCode::FORBIDDEN
        );
        let ok = post(vec![("cookie", ck.clone()), ("x-csrf-token", csrf.clone())]).await;
        assert!(
            ok.status != StatusCode::FORBIDDEN && ok.status != StatusCode::UNAUTHORIZED,
            "{:?}",
            ok.status
        );
        let ok = post(vec![
            ("cookie", ck.clone()),
            ("x-csrf-token", csrf.clone()),
            ("origin", "http://studio.test".into()),
        ])
        .await;
        assert!(ok.status != StatusCode::FORBIDDEN, "{:?}", ok.status);
        let evil = post(vec![
            ("cookie", ck.clone()),
            ("x-csrf-token", csrf.clone()),
            ("origin", "https://evil.example".into()),
        ])
        .await;
        assert_eq!(evil.status, StatusCode::FORBIDDEN);
        let cross = post(vec![
            ("cookie", ck.clone()),
            ("x-csrf-token", csrf),
            ("sec-fetch-site", "cross-site".into()),
        ])
        .await;
        assert_eq!(cross.status, StatusCode::FORBIDDEN);
        // Cross-site login attempts are refused too.
        let bad = login(&r.app, "alice", PW, &[("origin", "https://evil.example")]).await;
        assert_eq!(bad.status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn bearer_tokens_keep_working_unchanged_and_need_no_csrf() {
        let r = rig();
        let h = [("authorization", "Bearer tok-admin-0123456789abcdef")];
        assert_eq!(
            send(&r.app, "GET", "/v1/vms", &h, None).await.status,
            StatusCode::OK
        );
        let p = send(&r.app, "POST", ADMIN_POST, &h, None).await;
        assert!(
            p.status != StatusCode::FORBIDDEN && p.status != StatusCode::UNAUTHORIZED,
            "{:?}",
            p.status
        );
        let bad = [("authorization", "Bearer nope")];
        assert_eq!(
            send(&r.app, "GET", "/v1/vms", &bad, None).await.status,
            StatusCode::UNAUTHORIZED
        );
        // A cookie does not rescue a wrong bearer: the bearer path decides.
        let l = login(&r.app, "alice", PW, &[]).await;
        let both = [
            ("authorization", "Bearer nope"),
            ("cookie", &l.cookie_pair()),
        ];
        assert_eq!(
            send(&r.app, "GET", "/v1/vms", &both, None).await.status,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn roles_apply_to_cookie_sessions_and_tampered_cookies_are_refused() {
        let r = rig();
        let l = login(&r.app, "bob", PW, &[]).await;
        let ck = l.cookie_pair();
        assert_eq!(
            send(&r.app, "GET", "/v1/vms", &[("cookie", &ck)], None)
                .await
                .status,
            StatusCode::OK
        );
        let w = send(
            &r.app,
            "GET",
            "/v1/backups/nope.qcow2/root",
            &[("cookie", &ck)],
            None,
        )
        .await;
        assert_eq!(
            w.status,
            StatusCode::FORBIDDEN,
            "read-only user cannot reach admin routes"
        );
        let a = login(&r.app, "alice", PW, &[]).await;
        let a = send(
            &r.app,
            "GET",
            "/v1/backups/nope.qcow2/root",
            &[("cookie", &a.cookie_pair())],
            None,
        )
        .await;
        assert_eq!(
            a.status,
            StatusCode::NOT_FOUND,
            "an admin passes the role check"
        );
        let (name, val) = ck.split_once('=').unwrap();
        let (sid, mac) = val.split_once('.').unwrap();
        let forged = format!("{name}={sid}.{}", mac.chars().rev().collect::<String>());
        assert_eq!(
            send(&r.app, "GET", "/v1/vms", &[("cookie", &forged)], None)
                .await
                .status,
            StatusCode::UNAUTHORIZED
        );
        let unsigned = format!("{name}={sid}");
        assert_eq!(
            send(&r.app, "GET", "/v1/vms", &[("cookie", &unsigned)], None)
                .await
                .status,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn removing_a_user_or_changing_their_password_ends_their_sessions() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("users.toml");
        fluxvm_core::users::save(&f, &[user("carol", Role::Admin, PW)]).unwrap();
        let fc = f.clone();
        let r = rig_with(move |c| {
            c.auth.users = fluxvm_core::users::load(&fc).unwrap();
            c.auth.users_file = Some(fc);
        });
        let l = login(&r.app, "carol", PW, &[]).await;
        assert_eq!(l.status, StatusCode::OK);
        let ck = l.cookie_pair();
        assert_eq!(
            send(&r.app, "GET", "/v1/vms", &[("cookie", &ck)], None)
                .await
                .status,
            StatusCode::OK
        );
        // New password: the file's mtime changes; the store notices within a couple of seconds.
        tokio::time::sleep(Duration::from_millis(1100)).await;
        fluxvm_core::users::save(
            &f,
            &[user("carol", Role::Admin, "an entirely new password")],
        )
        .unwrap();
        tokio::time::sleep(Duration::from_millis(2100)).await;
        assert_eq!(
            send(&r.app, "GET", "/v1/vms", &[("cookie", &ck)], None)
                .await
                .status,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            login(&r.app, "carol", PW, &[]).await.status,
            StatusCode::UNAUTHORIZED
        );
        let l2 = login(&r.app, "carol", "an entirely new password", &[]).await;
        assert_eq!(l2.status, StatusCode::OK);
        tokio::time::sleep(Duration::from_millis(1100)).await;
        fluxvm_core::users::save(&f, &[]).unwrap();
        tokio::time::sleep(Duration::from_millis(2100)).await;
        assert_eq!(
            send(
                &r.app,
                "GET",
                "/v1/vms",
                &[("cookie", &l2.cookie_pair())],
                None
            )
            .await
            .status,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn the_sign_in_page_is_served_without_a_session_under_the_strict_csp() {
        let r = rig();
        let p = send(&r.app, "GET", "/console/login.html", &[], None).await;
        assert_eq!(p.status, StatusCode::OK);
        let csp = p
            .headers
            .get(header::CONTENT_SECURITY_POLICY)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(
            csp.contains("script-src 'self'") && !csp.contains("script-src 'self' 'unsafe-inline'"),
            "{csp}"
        );
        assert_eq!(
            send(&r.app, "GET", "/console/login.js", &[], None)
                .await
                .status,
            StatusCode::OK
        );
        assert_eq!(
            send(&r.app, "GET", "/console/login.css", &[], None)
                .await
                .status,
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn an_empty_users_file_is_a_setup_state_until_the_first_user_appears() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("users.toml");
        let fc = f.clone();
        let r = rig_with(move |c| {
            c.auth.users = vec![];
            c.auth.tokens = vec![];
            c.auth.users_file = Some(fc);
        });
        let s = send(&r.app, "GET", "/v1/auth/session", &[], None).await;
        assert_eq!(s.body["setup_required"], true);
        assert_eq!(s.body["login_enabled"], false);
        // Nobody can sign in yet, and the answer is the same generic one.
        assert_eq!(
            login(&r.app, "anyone", PW, &[]).await.status,
            StatusCode::UNAUTHORIZED
        );
        fluxvm_core::users::save(&f, &[user("erin", Role::Admin, PW)]).unwrap();
        tokio::time::sleep(Duration::from_millis(2200)).await;
        let s = send(&r.app, "GET", "/v1/auth/session", &[], None).await;
        assert_eq!(s.body["setup_required"], false);
        assert_eq!(s.body["login_enabled"], true);
        assert_eq!(login(&r.app, "erin", PW, &[]).await.status, StatusCode::OK);
        // With users configured, the flag is simply false.
        let r2 = rig();
        assert_eq!(
            send(&r2.app, "GET", "/v1/auth/session", &[], None)
                .await
                .body["setup_required"],
            false
        );
    }

    /// A login as HTTP/2 delivers it: absolute-form URI (`:scheme` + `:authority`), no `Host` header.
    async fn login_abs(app: &Router, uri: &str, extra: &[(&str, &str)]) -> Reply {
        let mut b = Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json");
        for (k, v) in extra {
            b = b.header(*k, *v);
        }
        let body = json!({"username": "alice", "password": "wrong password"}).to_string();
        let resp = app
            .clone()
            .oneshot(b.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        let (parts, body) = resp.into_parts();
        let bytes = axum::body::to_bytes(body, 1 << 20).await.unwrap();
        Reply {
            status: parts.status,
            headers: parts.headers,
            body: serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        }
    }

    const H2_LOGIN: &str = "https://192.168.1.19:9443/v1/auth/login";

    #[tokio::test]
    async fn authority_only_requests_like_http2_pass_the_same_origin_check() {
        // Many wrong passwords from one client: keep the lockout out of the way.
        let r = rig_with(|c| c.auth.login_max_failures = Some(1000));
        // Same origin, no Host header: reaches the credential check (wrong password -> 401, not CSRF 403).
        let ok = login_abs(&r.app, H2_LOGIN, &[("origin", "https://192.168.1.19:9443")]).await;
        assert_eq!(ok.status, StatusCode::UNAUTHORIZED, "{:?}", ok.body);
        assert_eq!(ok.body["code"], "INVALID_CREDENTIALS");
        // Case-insensitive.
        let ci = login_abs(
            &r.app,
            "https://Studio.Test/v1/auth/login",
            &[("origin", "https://STUDIO.test")],
        )
        .await;
        assert_eq!(ci.status, StatusCode::UNAUTHORIZED, "{:?}", ci.body);
        // No Origin stays allowed.
        let none = login_abs(&r.app, H2_LOGIN, &[]).await;
        assert_eq!(none.status, StatusCode::UNAUTHORIZED);
        // A different host or port is still refused.
        for o in [
            "https://192.168.1.20:9443",
            "https://192.168.1.19:9444",
            "https://192.168.1.19",
            "https://evil.example",
        ] {
            let bad = login_abs(&r.app, H2_LOGIN, &[("origin", o)]).await;
            assert_eq!(bad.status, StatusCode::FORBIDDEN, "{o}");
            assert_eq!(bad.body["code"], "CSRF", "{o}");
        }
        // sec-fetch-site: cross-site is refused even when the origin matches.
        let cross = login_abs(
            &r.app,
            H2_LOGIN,
            &[
                ("origin", "https://192.168.1.19:9443"),
                ("sec-fetch-site", "cross-site"),
            ],
        )
        .await;
        assert_eq!(cross.status, StatusCode::FORBIDDEN);
        // Userinfo in the authority is never part of the comparison.
        let ui = login_abs(
            &r.app,
            "https://evil.example@192.168.1.19:9443/v1/auth/login",
            &[("origin", "https://evil.example")],
        )
        .await;
        assert_eq!(ui.status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn host_header_wins_over_the_uri_authority() {
        let r = rig();
        let h = |o: &str| {
            [("host", "studio.test"), ("origin", o)].map(|(k, v)| (k.to_string(), v.to_string()))
        };
        for (o, want) in [
            ("http://studio.test", StatusCode::UNAUTHORIZED),
            ("https://192.168.1.19:9443", StatusCode::FORBIDDEN),
        ] {
            let hv = h(o);
            let refs: Vec<(&str, &str)> =
                hv.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            let x = login_abs(&r.app, H2_LOGIN, &refs).await;
            assert_eq!(x.status, want, "{o}");
        }
        // The plain HTTP/1.1 path (origin-form + Host) is unchanged.
        let ok = login(&r.app, "alice", "nope", &[("origin", "http://studio.test")]).await;
        assert_eq!(ok.status, StatusCode::UNAUTHORIZED);
        let bad = login(
            &r.app,
            "alice",
            "nope",
            &[("origin", "http://studio.test:81")],
        )
        .await;
        assert_eq!(bad.status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn forwarded_host_is_used_only_behind_a_trusted_proxy() {
        let proxied = rig_with(|c| c.auth.trusted_proxy = true);
        let fwd = [
            ("x-forwarded-proto", "https"),
            ("x-forwarded-host", "studio.example.com"),
        ];
        let mut good = fwd.to_vec();
        good.push(("origin", "https://studio.example.com"));
        assert_eq!(
            login(&proxied.app, "alice", "nope", &good).await.status,
            StatusCode::UNAUTHORIZED
        );
        // Even when the hop to the daemon is authority-only (no Host), X-Forwarded-Host still decides.
        let abs = login_abs(&proxied.app, H2_LOGIN, &good).await;
        assert_eq!(abs.status, StatusCode::UNAUTHORIZED, "{:?}", abs.body);
        let mut bad = fwd.to_vec();
        bad.push(("origin", "https://studio.test"));
        assert_eq!(
            login(&proxied.app, "alice", "nope", &bad).await.status,
            StatusCode::FORBIDDEN
        );
        // Without trusted_proxy the header is ignored: the Host (or authority) is what counts.
        let direct = rig();
        let spoof = [
            ("x-forwarded-host", "evil.example"),
            ("origin", "https://evil.example"),
        ];
        assert_eq!(
            login(&direct.app, "alice", "nope", &spoof).await.status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            login_abs(&direct.app, H2_LOGIN, &spoof).await.status,
            StatusCode::FORBIDDEN
        );
    }

    /// A real HTTP/2 connection (prior knowledge, in memory): the `:authority` pseudo-header is the only host.
    #[tokio::test]
    async fn sign_in_works_over_a_real_http2_connection() {
        use hyper_util::rt::{TokioExecutor, TokioIo};
        use hyper_util::service::TowerToHyperService;
        let r = rig();
        let (c, s) = tokio::io::duplex(1 << 16);
        tokio::spawn(async move {
            let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                .serve_connection(TokioIo::new(s), TowerToHyperService::new(r.app))
                .await;
        });
        let (mut tx, conn) =
            hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(c))
                .await
                .unwrap();
        tokio::spawn(conn);
        for (origin, want) in [
            ("https://192.168.1.19:9443", StatusCode::UNAUTHORIZED),
            ("https://192.168.1.19:9444", StatusCode::FORBIDDEN),
        ] {
            let req = Request::builder()
                .method("POST")
                .uri(H2_LOGIN)
                .header("origin", origin)
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({"username": "alice", "password": "wrong"}).to_string(),
                ))
                .unwrap();
            let resp = tx.send_request(req).await.unwrap();
            assert_eq!(resp.status(), want, "origin {origin}");
        }
    }

    #[test]
    fn audit_lines_never_carry_the_password() {
        // `audit` takes no password at all; this pins the signature so a change has to think about it.
        let _: fn(&str, &str, &str, u16) = audit;
    }

    fn persist_cfg(dir: &std::path::Path, persist: Option<bool>) -> Config {
        let mut cfg = Config {
            state_dir: dir.join("state"),
            run_dir: dir.join("run"),
            ..Config::default()
        };
        cfg.auth.users = vec![user("alice", Role::Admin, PW)];
        cfg.auth.persist_sessions = persist;
        cfg
    }

    fn cookie_header(svc: &LoginService, value: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("{}={value}", svc.cookie_name())).unwrap(),
        );
        h
    }

    #[test]
    fn a_restart_keeps_sessions_until_they_expire_or_end() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = persist_cfg(dir.path(), None);
        let first = LoginService::new(&cfg);
        let alice = cfg.auth.users[0].clone();
        let (cookie, view, _) = first.create_session(&alice);
        assert!(first.session(&cookie_header(&first, &cookie)).is_some());

        let second = LoginService::new(&cfg);
        let again = second
            .session(&cookie_header(&second, &cookie))
            .expect("session survives a restart");
        assert_eq!(again.user, "alice");
        assert_eq!(again.csrf, view.csrf);

        // Ending it persists too.
        {
            let mut g = second.inner.lock().unwrap();
            g.sessions.remove(&view.sid);
            second.persist(&g);
        }
        let third = LoginService::new(&cfg);
        assert!(third.session(&cookie_header(&third, &cookie)).is_none());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(cfg.state_dir.join("studio-sessions.json"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn persist_sessions_false_signs_everyone_out_on_restart() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = persist_cfg(dir.path(), Some(false));
        let first = LoginService::new(&cfg);
        let (cookie, _, _) = first.create_session(&cfg.auth.users[0].clone());
        let second = LoginService::new(&cfg);
        assert!(second.session(&cookie_header(&second, &cookie)).is_none());
        assert!(!cfg.state_dir.join("studio-sessions.json").exists());
    }

    #[test]
    fn a_saved_session_past_its_lifetime_or_a_corrupt_file_is_not_trusted() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = persist_cfg(dir.path(), None);
        cfg.auth.session_idle_minutes = Some(1);
        let first = LoginService::new(&cfg);
        let (cookie, _, _) = first.create_session(&cfg.auth.users[0].clone());
        let path = cfg.state_dir.join("studio-sessions.json");
        // Pretend the restart came after the idle limit: rewrite `last` into the past.
        let mut v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        for (_, s) in v["sessions"].as_object_mut().unwrap() {
            s["last"] = json!(1);
            s["created"] = json!(1);
        }
        std::fs::write(&path, v.to_string()).unwrap();
        let second = LoginService::new(&cfg);
        assert!(second.session(&cookie_header(&second, &cookie)).is_none());

        std::fs::write(&path, b"not json").unwrap();
        let third = LoginService::new(&cfg);
        assert!(third.session(&cookie_header(&third, &cookie)).is_none());
        // And it still works from a fresh start.
        let (c2, _, _) = third.create_session(&cfg.auth.users[0].clone());
        assert!(third.session(&cookie_header(&third, &c2)).is_some());
    }

    async fn sessions_of(r: &Rig, ck: &str) -> Reply {
        send(&r.app, "GET", "/v1/auth/sessions", &[("cookie", ck)], None).await
    }

    fn current_id(l: &Reply) -> String {
        l.body["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["current"] == true)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[tokio::test]
    async fn session_list_shows_only_own_sessions_and_never_secrets() {
        let r = rig();
        let a1 = login(&r.app, "alice", PW, &[]).await;
        let a2 = login(&r.app, "alice", PW, &[]).await;
        let _b = login(&r.app, "bob", PW, &[]).await;
        let (ck1, ck2) = (a1.cookie_pair(), a2.cookie_pair());
        let l = sessions_of(&r, &ck1).await;
        assert_eq!(l.status, StatusCode::OK);
        let rows = l.body["sessions"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "bob's session is not listed");
        assert_eq!(rows.iter().filter(|s| s["current"] == true).count(), 1);
        let raw = l.body.to_string();
        let value = ck1.split_once('=').unwrap().1;
        let sid = value.split('.').next().unwrap();
        for secret in [
            value,
            sid,
            a1.body["csrf"].as_str().unwrap(),
            a2.body["csrf"].as_str().unwrap(),
        ] {
            assert!(!raw.contains(secret), "secret leaked in list");
        }
        for s in rows {
            assert!(s.get("csrf").is_none() && s.get("sid").is_none());
            assert_eq!(s["id"].as_str().unwrap().len(), 16);
        }
        let l2 = sessions_of(&r, &ck2).await;
        assert_ne!(current_id(&l), current_id(&l2));
        assert_eq!(
            send(&r.app, "GET", "/v1/auth/sessions", &[], None)
                .await
                .status,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn one_cannot_revoke_another_users_session() {
        let r = rig();
        let a = login(&r.app, "alice", PW, &[]).await;
        let b = login(&r.app, "bob", PW, &[]).await;
        let (ack, bck) = (a.cookie_pair(), b.cookie_pair());
        let bcsrf = b.body["csrf"].as_str().unwrap().to_string();
        let aid = current_id(&sessions_of(&r, &ack).await);
        let del = send(
            &r.app,
            "DELETE",
            &format!("/v1/auth/sessions/{aid}"),
            &[("cookie", &bck), ("x-csrf-token", &bcsrf)],
            None,
        )
        .await;
        assert_eq!(del.status, StatusCode::NOT_FOUND);
        let all = send(
            &r.app,
            "DELETE",
            "/v1/auth/sessions",
            &[("cookie", &bck), ("x-csrf-token", &bcsrf)],
            None,
        )
        .await;
        assert_eq!(all.body["revoked"], 0);
        assert_eq!(sessions_of(&r, &ack).await.status, StatusCode::OK);
    }

    #[tokio::test]
    async fn sign_out_others_keeps_the_current_session_and_one_can_be_revoked() {
        let r = rig();
        let a1 = login(&r.app, "alice", PW, &[]).await;
        let a2 = login(&r.app, "alice", PW, &[]).await;
        let a3 = login(&r.app, "alice", PW, &[]).await;
        let (c1, c2, c3) = (a1.cookie_pair(), a2.cookie_pair(), a3.cookie_pair());
        let t1 = a1.body["csrf"].as_str().unwrap().to_string();
        let id2 = current_id(&sessions_of(&r, &c2).await);
        let one = send(
            &r.app,
            "DELETE",
            &format!("/v1/auth/sessions/{id2}"),
            &[("cookie", &c1), ("x-csrf-token", &t1)],
            None,
        )
        .await;
        assert_eq!(one.status, StatusCode::OK);
        assert_eq!(sessions_of(&r, &c2).await.status, StatusCode::UNAUTHORIZED);
        let me = current_id(&sessions_of(&r, &c1).await);
        let own = send(
            &r.app,
            "DELETE",
            &format!("/v1/auth/sessions/{me}"),
            &[("cookie", &c1), ("x-csrf-token", &t1)],
            None,
        )
        .await;
        assert_eq!(own.status, StatusCode::CONFLICT);
        let all = send(
            &r.app,
            "DELETE",
            "/v1/auth/sessions",
            &[("cookie", &c1), ("x-csrf-token", &t1)],
            None,
        )
        .await;
        assert_eq!(all.body["revoked"], 1);
        assert_eq!(sessions_of(&r, &c3).await.status, StatusCode::UNAUTHORIZED);
        let after = sessions_of(&r, &c1).await;
        assert_eq!(after.status, StatusCode::OK);
        assert_eq!(after.body["sessions"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn revoking_sessions_needs_the_csrf_token() {
        let r = rig();
        let a1 = login(&r.app, "alice", PW, &[]).await;
        let a2 = login(&r.app, "alice", PW, &[]).await;
        let c1 = a1.cookie_pair();
        let other = sessions_of(&r, &a2.cookie_pair()).await;
        let id = current_id(&other);
        let uri_one = format!("/v1/auth/sessions/{id}");
        for (uri, hdrs) in [
            ("/v1/auth/sessions", vec![("cookie", c1.as_str())]),
            (
                "/v1/auth/sessions",
                vec![("cookie", c1.as_str()), ("x-csrf-token", "wrong")],
            ),
            (uri_one.as_str(), vec![("cookie", c1.as_str())]),
        ] {
            let d = send(&r.app, "DELETE", uri, &hdrs, None).await;
            assert_eq!(d.status, StatusCode::FORBIDDEN, "{uri}");
        }
        assert_eq!(
            sessions_of(&r, &a2.cookie_pair()).await.status,
            StatusCode::OK,
            "nothing was revoked"
        );
    }

    #[test]
    fn a_revoked_session_stays_revoked_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = persist_cfg(dir.path(), None);
        let first = LoginService::new(&cfg);
        let alice = cfg.auth.users[0].clone();
        let (keep, _, _) = first.create_session(&alice);
        let (gone, gone_view, _) = first.create_session(&alice);
        let id = first.short_id(&gone_view.sid);
        {
            let mut g = first.inner.lock().unwrap();
            let k = g
                .sessions
                .keys()
                .find(|k| first.short_id(k) == id)
                .cloned()
                .unwrap();
            g.sessions.remove(&k);
            first.persist(&g);
        }
        let second = LoginService::new(&cfg);
        assert!(second.session(&cookie_header(&second, &keep)).is_some());
        assert!(second.session(&cookie_header(&second, &gone)).is_none());
        // The short id derives from the persisted key, so it is stable across the restart.
        assert_eq!(second.short_id(&gone_view.sid), id);
    }
}
