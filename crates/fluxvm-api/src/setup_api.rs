// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `GET /v1/setup/status` (any role, never for a tenant token): how this daemon is reachable and signed in to, for the
//! Studio first-run wizard (`#/setup`). Read-only, and only facts the operator wrote in the configuration: the listen
//! address, whether the daemon terminates TLS (and mTLS) itself, whether a trusted proxy is declared, and which sign-in
//! paths are configured (a count of static tokens, never the tokens; OIDC on or off; whether a Studio users file is named).
//! Whether anyone has actually been added yet is `GET /v1/auth/session` (`setup_required`). No paths, no secrets.

use crate::{ApiError, ApiResult, TokenTenant};
use axum::{Extension, Json, extract::State};
use fluxvm_core::config::is_loopback_listen;
use fluxvm_core::detect::Os;
use fluxvm_scheduler::VmManager;
use serde::Serialize;
use std::sync::Arc;

pub(crate) fn routes() -> axum::Router<Arc<VmManager>> {
    axum::Router::new().route("/v1/setup/status", axum::routing::get(get_setup_status))
}

#[derive(Debug, Serialize, PartialEq)]
pub(crate) struct TlsState {
    /// The daemon terminates TLS itself (`[tls] cert` and `key`).
    pub enabled: bool,
    /// Client certificates are required as well (`[tls] client_ca`).
    pub mtls: bool,
    /// A reverse proxy or gateway in front terminates TLS (`auth.trusted_proxy`).
    pub trusted_proxy: bool,
}

#[derive(Debug, Serialize, PartialEq)]
pub(crate) struct AuthState {
    /// Number of `[[auth.tokens]]` entries (the tokens themselves are never returned).
    pub tokens: usize,
    pub oidc: bool,
    /// Studio password login is set up: users are named in the config or an `auth.users_file` is.
    pub login_configured: bool,
    /// `auth.require` is set.
    pub require: bool,
}

/// The body of `GET /v1/setup/status`.
#[derive(Debug, Serialize, PartialEq)]
pub(crate) struct SetupStatus {
    pub schema: u32,
    /// `linux` or `macos`.
    pub platform: String,
    /// `systemd` (Linux) or `launchd` (macOS): which command restarts the daemon.
    pub service_manager: String,
    pub version: String,
    /// The configured `listen` address, `host:port`.
    pub listen: String,
    pub listen_loopback: bool,
    pub tls: TlsState,
    pub auth: AuthState,
}

pub(crate) fn status_for(cfg: &fluxvm_core::config::Config, platform: &str) -> SetupStatus {
    SetupStatus {
        schema: 1,
        platform: platform.to_owned(),
        service_manager: if platform == "macos" {
            "launchd"
        } else {
            "systemd"
        }
        .into(),
        version: env!("CARGO_PKG_VERSION").into(),
        listen: cfg.listen.clone(),
        listen_loopback: is_loopback_listen(&cfg.listen),
        tls: TlsState {
            enabled: cfg.tls.enabled(),
            mtls: cfg.tls.mtls_enabled(),
            trusted_proxy: cfg.auth.trusted_proxy,
        },
        auth: AuthState {
            tokens: cfg.auth.tokens.len(),
            oidc: cfg.auth.oidc_enabled(),
            login_configured: cfg.auth.login_configured(),
            require: cfg.auth.require,
        },
    }
}

async fn get_setup_status(
    State(m): State<Arc<VmManager>>,
    token_tenant: Option<Extension<TokenTenant>>,
) -> ApiResult<Json<SetupStatus>> {
    if token_tenant.is_some() {
        return Err(ApiError::forbidden(
            "host setup is not visible to a tenant token",
        ));
    }
    Ok(Json(status_for(&m.cfg, Os::current().label())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Body,
        http::{Request, header},
    };
    use fluxvm_core::config::{ApiToken, AuthConfig, Config, Role};
    use std::path::Path;
    use tower::ServiceExt;

    async fn get(cfg: Config, token: Option<&str>) -> (u16, serde_json::Value) {
        let dir = Box::leak(Box::new(tempfile::tempdir().unwrap()));
        let cfg = Config {
            state_dir: dir.path().join("state"),
            run_dir: dir.path().join("run"),
            ..cfg
        };
        let m = VmManager::new(cfg).unwrap();
        let mut b = Request::builder().uri("/v1/setup/status");
        if let Some(t) = token {
            b = b.header(header::AUTHORIZATION, format!("Bearer {t}"));
        }
        let resp = crate::router(m)
            .oneshot(b.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let st = resp.status().as_u16();
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        (
            st,
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
        )
    }

    fn tok(t: &str, role: Role, tenant: Option<&str>) -> ApiToken {
        ApiToken {
            token: t.into(),
            role,
            name: None,
            tenant: tenant.map(Into::into),
        }
    }

    #[tokio::test]
    async fn reports_config_facts_to_every_role_and_never_a_secret() {
        let cfg = Config {
            listen: "0.0.0.0:7788".into(),
            auth: AuthConfig {
                tokens: vec![
                    tok("s3cret-admin", Role::Admin, None),
                    tok("s3cret-ro", Role::ReadOnly, None),
                    tok("s3cret-ten", Role::Admin, Some("acme")),
                ],
                users_file: Some("/etc/fluxvm-users.toml".into()),
                trusted_proxy: true,
                ..Default::default()
            },
            ..Config::default()
        };
        for t in ["s3cret-admin", "s3cret-ro"] {
            let (st, v) = get(cfg.clone(), Some(t)).await;
            assert_eq!(st, 200);
            assert_eq!(v["listen"], "0.0.0.0:7788");
            assert_eq!(v["listen_loopback"], false);
            assert_eq!(v["tls"]["enabled"], false);
            assert_eq!(v["tls"]["trusted_proxy"], true);
            assert_eq!(v["auth"]["tokens"], 3);
            assert_eq!(v["auth"]["login_configured"], true);
            assert_eq!(v["auth"]["oidc"], false);
            let text = v.to_string();
            assert!(
                !text.contains("s3cret") && !text.contains("fluxvm-users.toml"),
                "no secret or path: {text}"
            );
        }
        assert_eq!(
            get(cfg.clone(), Some("s3cret-ten")).await.0,
            403,
            "a tenant token is refused"
        );
        assert_eq!(get(cfg, Some("wrong")).await.0, 401);
    }

    #[tokio::test]
    async fn open_loopback_daemon_answers_without_a_token() {
        let (st, v) = get(Config::default(), None).await;
        assert_eq!(st, 200);
        assert_eq!(v["listen_loopback"], true);
        assert_eq!(v["auth"]["login_configured"], false);
        assert_eq!(v["auth"]["tokens"], 0);
    }

    #[test]
    fn service_manager_follows_the_platform() {
        let c = Config::default();
        assert_eq!(status_for(&c, "macos").service_manager, "launchd");
        assert_eq!(status_for(&c, "linux").service_manager, "systemd");
    }

    /// The ONE shape the UI mock must return: fails if the Rust struct and the committed golden differ.
    /// Regenerate with `UPDATE_GOLDEN=1 cargo test -p fluxvm-api setup_status_golden`.
    #[test]
    fn setup_status_golden() {
        let cfg = Config {
            listen: "127.0.0.1:7788".into(),
            auth: AuthConfig {
                users_file: Some("/etc/fluxvm-users.toml".into()),
                ..Default::default()
            },
            ..Config::default()
        };
        let mut s = status_for(&cfg, "linux");
        s.version = "0.0.0".into();
        let text = serde_json::to_string_pretty(&s).unwrap() + "\n";
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../ui/dev/fixture/setup-status-linux.json");
        if std::env::var_os("UPDATE_GOLDEN").is_some() {
            std::fs::write(&path, &text).unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(&path).unwrap_or_default(),
            text,
            "golden differs: UPDATE_GOLDEN=1"
        );
    }
}
