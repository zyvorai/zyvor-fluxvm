// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! No answer of the API carries a guest agent token unless an admin asks for it (see [`fluxvm_core::agent_token`]).
//! Done on the way out, for every route, so that a new one that returns a VM record cannot forget it.

use axum::{
    body::{Body, to_bytes},
    extract::Request,
    http::{StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use fluxvm_core::{agent_token, config::Role};

pub async fn middleware(req: Request, next: Next) -> Response {
    let asked = req
        .headers()
        .get(agent_token::INCLUDE_HEADER)
        .is_some_and(|v| v.as_bytes() == agent_token::INCLUDE_VALUE.as_bytes());
    // An agent-session token never gets them, whatever it asks.
    let allowed = req.extensions().get::<Role>() == Some(&Role::Admin)
        && req
            .extensions()
            .get::<crate::agent_session_auth::SessionScope>()
            .is_none();
    let response = next.run(req).await;
    if asked && allowed {
        return response;
    }
    let json = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    if !json {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let Ok(bytes) = to_bytes(body, usize::MAX).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if !agent_token::may_hold(&bytes) {
        return Response::from_parts(parts, Body::from(bytes));
    }
    let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if !agent_token::strip(&mut value) {
        return Response::from_parts(parts, Body::from(bytes));
    }
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, Body::from(value.to_string()))
}
