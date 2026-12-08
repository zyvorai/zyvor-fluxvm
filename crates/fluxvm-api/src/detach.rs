// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Requests that must finish even when the client stops waiting.
//!
//! The server drops a request's future when its connection closes. A create
//! slower than the client's timeout was therefore cancelled, rolled back by
//! `reconcile()` and started over by the retry, so it could never succeed. A
//! start cut off the same way could leave a VMM that no record names. These
//! routes run in their own task: a disconnect only drops the wait for it.
//!
//! This wraps the `Idempotency-Key` layer, so a key stays in progress for as
//! long as the work runs and its response is stored even with nobody waiting.
//! Snapshots and restores detach in the scheduler (`vm_ops`) instead.

use axum::{
    Json,
    body::{Body, to_bytes},
    extract::Request,
    http::{Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde_json::json;
use tracing::Instrument;
use uuid::Uuid;

const MAX_REQUEST_BODY: usize = 16 * 1024 * 1024;

/// Creates, and the lifecycle calls a retry cannot do twice. Not fork, clone or
/// hot-add: repeating one of those adds a second copy.
fn runs_to_completion(method: &Method, path: &str) -> bool {
    let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
    let id = |s: &str| Uuid::parse_str(s).is_ok();
    match (method.as_str(), segs.as_slice()) {
        ("POST", ["v1", "vms" | "sandboxes"]) => true,
        ("POST", ["v1", "vm-templates", _, "instantiate"]) => true,
        ("POST", ["v1", "vms", vm, "start"]) => id(vm),
        ("DELETE", ["v1", "vms", vm]) => id(vm),
        _ => false,
    }
}

fn error(status: StatusCode, message: &str) -> Response {
    (
        status,
        Json(json!({ "error": message, "code": crate::error_code(status) })),
    )
        .into_response()
}

pub(crate) async fn middleware(req: Request, next: Next) -> Response {
    if !runs_to_completion(req.method(), req.uri().path()) {
        return next.run(req).await;
    }
    let what = format!("{} {}", req.method(), req.uri().path());
    // Read the body while the connection is certainly there.
    let (parts, body) = req.into_parts();
    let Ok(body) = to_bytes(body, MAX_REQUEST_BODY).await else {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "request body too large");
    };
    let req = Request::from_parts(parts, Body::from(body));
    let work = async move {
        let resp = next.run(req).await;
        if !resp.status().is_success() {
            // Nobody may be waiting for the answer any more.
            tracing::warn!(request = %what, status = %resp.status(), "request failed");
        }
        resp
    };
    match tokio::spawn(work.in_current_span()).await {
        Ok(resp) => resp,
        Err(e) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("the request's task failed: {e}"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_listed_routes_are_detached() {
        let id = Uuid::new_v4();
        for (m, p) in [
            (Method::POST, "/v1/vms".to_string()),
            (Method::POST, "/v1/sandboxes".to_string()),
            (Method::POST, "/v1/vm-templates/web/instantiate".to_string()),
            (Method::POST, format!("/v1/vms/{id}/start")),
            (Method::DELETE, format!("/v1/vms/{id}")),
        ] {
            assert!(runs_to_completion(&m, &p), "{m} {p}");
        }
        for (m, p) in [
            (Method::GET, "/v1/vms".to_string()),
            (Method::GET, format!("/v1/vms/{id}")),
            (Method::POST, format!("/v1/vms/{id}/fork")),
            (Method::POST, format!("/v1/vms/{id}/hotplug/cpu")),
        ] {
            assert!(!runs_to_completion(&m, &p), "{m} {p}");
        }
    }
}
