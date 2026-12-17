// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Studio username/password login: `POST /v1/auth/login`, `POST /v1/auth/logout`, `GET /v1/auth/session`, and the
//! cookie-session branch of `auth_middleware`.
//!
//! Model, in one paragraph. A user in `[[auth.users]]` (or `auth.users_file`) signs in with a name and a password
//! checked against an argon2id hash. The daemon answers with an opaque session id, HMAC-signed with a key that is
//! generated at start (so a restart signs everybody out, and the key is never stored), in an `HttpOnly`,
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
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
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
const GENERIC_FAILURE: &str = "Incorrect username or password";

#[derive(Clone)]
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
}

pub struct LoginService {
    enabled: bool,
    blocked: Option<String>,
    secure_cookies: bool,
    trusted_proxy: bool,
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
        let enabled = a.login_enabled();
        let loopback = fluxvm_core::config::is_loopback_listen(&cfg.listen);
        let blocked = (enabled && !loopback && !cfg.tls.enabled() && !a.trusted_proxy).then(|| {
            "Password sign-in is turned off because this daemon is reachable over plain HTTP. Put it behind a TLS proxy (auth.trusted_proxy) or configure [tls].".to_string()
        });
        Arc::new(Self {
            enabled,
            blocked,
            secure_cookies: a.secure_cookies(&cfg.tls),
            trusted_proxy: a.trusted_proxy,
            idle: a.session_idle_minutes.unwrap_or(30).max(1) * 60,
            max_age: a.session_max_hours.unwrap_or(12).max(1) * 3600,
            max_fail: a.login_max_failures.unwrap_or(5).max(1),
            lock_base: a.login_lockout_seconds.unwrap_or(300).max(1),
            users: UserStore::new(a),
            key: passwd::random_bytes(),
            dummy: if enabled {
                passwd::dummy_hash()
            } else {
                String::new()
            },
            inner: Mutex::new(Inner::default()),
            sem: tokio::sync::Semaphore::new(CONCURRENT_HASHES),
            start: Instant::now(),
            skew: AtomicU64::new(0),
        })
    }

    pub fn enabled(&self) -> bool {
        self.enabled && self.blocked.is_none()
    }

    fn now(&self) -> u64 {
        self.start.elapsed().as_secs() + self.skew.load(Ordering::Relaxed)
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
            return None;
        }
        let user = user?;
        if let Some(e) = g.sessions.get_mut(&sid) {
            e.last = now;
        }
        Some(SessionView {
            user: user.name,
            role: user.role,
            tenant: user.tenant,
            csrf: s.csrf,
            sid,
        })
    }

    /// CSRF rules for a request authenticated by cookie: reads pass; anything else needs the session's token in
    /// `X-CSRF-Token`, and an `Origin` (when present) equal to the host the request was sent to.
    pub fn csrf_ok(&self, method: &Method, headers: &HeaderMap, s: &SessionView) -> bool {
        if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
            return true;
        }
        let tok = headers.get(CSRF_HEADER).and_then(|v| v.to_str().ok());
        tok.is_some_and(|t| ct_eq(t, &s.csrf)) && self.origin_ok(headers)
    }

    fn origin_ok(&self, headers: &HeaderMap) -> bool {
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
        let host = self.request_host(headers);
        let Some(host) = host else { return false };
        origin
            .split_once("://")
            .is_some_and(|(_, o)| o.eq_ignore_ascii_case(&host))
    }

    fn request_host(&self, headers: &HeaderMap) -> Option<String> {
        let fwd = if self.trusted_proxy {
            headers.get("x-forwarded-host")
        } else {
            None
        };
        fwd.or_else(|| headers.get(header::HOST))
            .and_then(|v| v.to_str().ok())
            .map(|h| h.split(',').next().unwrap_or("").trim().to_string())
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
        let view = SessionView {
            user: u.name.clone(),
            role: u.role,
            tenant: u.tenant.clone(),
            csrf,
            sid: sid.clone(),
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
    let mut body = json!({
        "login_enabled": svc.enabled(),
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
    if !svc.origin_ok(headers) {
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
    if !svc.csrf_ok(req.method(), req.headers(), &s) {
        return err(
            StatusCode::FORBIDDEN,
            "CSRF",
            "missing or wrong X-CSRF-Token",
        );
    }
    svc.inner.lock().unwrap().sessions.remove(&s.sid);
    audit("auth.logout", &s.user, &ip, 200);
    let mut r = Json(json!({"ok": true})).into_response();
    r.headers_mut()
        .append(header::SET_COOKIE, svc.clear_cookie());
    no_store(r)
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
            Some(s) if self.csrf_ok(req.method(), req.headers(), &s) => CookieAuth::Ok(s),
            Some(s) => CookieAuth::CsrfFailed(s),
        }
    }
}
