// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `?unique_name=true` on `POST /v1/vms` and `POST /v1/sandboxes`.
//!
//! A create goes on after its client stops waiting, and has no record until its
//! image is resolved, so a retry could not tell and would make a second VM.
//! With the flag it is refused with 409 while a flagged create of that name
//! runs, or while a VM of that name exists, in the same tenant. A create that
//! failed does not count.

use crate::ApiError;
use axum::http::StatusCode;
use fluxvm_scheduler::VmManager;
use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard};

type Key = (usize, Option<String>, String);

static CREATING: Mutex<Option<HashSet<Key>>> = Mutex::new(None);

fn creating() -> MutexGuard<'static, Option<HashSet<Key>>> {
    CREATING.lock().unwrap_or_else(|p| p.into_inner())
}

/// Held for the length of one create.
pub(crate) struct Claim(Key);

impl Drop for Claim {
    fn drop(&mut self) {
        if let Some(set) = creating().as_mut() {
            set.remove(&self.0);
        }
    }
}

fn conflict(message: String) -> ApiError {
    ApiError {
        status: StatusCode::CONFLICT,
        message,
    }
}

pub(crate) async fn claim(
    m: &VmManager,
    tenant: Option<&str>,
    name: &str,
) -> Result<Claim, ApiError> {
    let key = (
        m as *const VmManager as usize,
        tenant.map(String::from),
        name.to_string(),
    );
    if !creating()
        .get_or_insert_with(HashSet::new)
        .insert(key.clone())
    {
        return Err(conflict(format!(
            "a create of VM {name:?} is still in progress"
        )));
    }
    let claim = Claim(key);
    if let Some(vm) =
        m.list().await.into_iter().find(|v| {
            v.name == name && v.request.tenant.as_deref() == tenant && !v.is_failed_create()
        })
    {
        return Err(conflict(format!("VM {name:?} already exists ({})", vm.id)));
    }
    Ok(claim)
}
