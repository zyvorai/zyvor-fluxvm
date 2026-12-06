// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Keeps guest agent tokens out of what is shown. A VM record holds the token its guest agent accepts
//! (`request.agent.token`, and on a vz guest sometimes a cloud-init file of the same text); the record is stored with
//! it, and every copy shown to a person or a client goes through [`strip`] first.

use serde_json::Value;

/// The guest file the token is written to (`fluxvm_guest_protocol::TOKEN_FILE_PATH`).
const TOKEN_FILE: &str = "/etc/fluxvm-guest-agent.token";

/// Request header with which an admin asks the REST API to leave the tokens in its answer, with the value
/// [`INCLUDE_VALUE`]. For clients that speak to a guest agent themselves (the containerd shim) or recreate a VM
/// elsewhere under the same token (migration).
pub const INCLUDE_HEADER: &str = "x-fluxvm-include";
pub const INCLUDE_VALUE: &str = "agent-token";

/// Whether this JSON text could hold a token: a cheap test before parsing it.
pub fn may_hold(json: &[u8]) -> bool {
    let has = |needle: &[u8]| json.windows(needle.len()).any(|w| w == needle);
    (has(b"\"agent\"") && has(b"\"token\"")) || has(TOKEN_FILE.as_bytes())
}

/// Removes every guest agent token in `v`, however deeply a record is nested. Removed rather than masked, so that a
/// spec copied from an answer gets a fresh token instead of a literal placeholder as its token. Returns whether
/// anything was removed.
pub fn strip(v: &mut Value) -> bool {
    let mut removed = false;
    match v {
        Value::Object(map) => {
            if let Some(Value::Object(agent)) = map.get_mut("agent")
                && agent.contains_key("enabled")
                && agent.get("token").is_some_and(Value::is_string)
            {
                agent.remove("token");
                removed = true;
            }
            if let Some(Value::Array(files)) = map.get_mut("write_files") {
                let before = files.len();
                files.retain(|f| f["path"] != TOKEN_FILE);
                removed |= files.len() != before;
            }
            for child in map.values_mut() {
                removed |= strip(child);
            }
        }
        Value::Array(items) => {
            for child in items {
                removed |= strip(child);
            }
        }
        _ => {}
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tokens_are_removed_wherever_a_record_is() {
        let mut v = json!({"items": [{"request": {
            "agent": {"enabled": true, "port": 17777, "token": "s3cret"},
            "cloud_init": {"write_files": [
                {"path": "/etc/fluxvm-guest-agent.token", "content": "s3cret"},
                {"path": "/etc/motd", "content": "hi"},
            ]},
        }}]});
        assert!(may_hold(v.to_string().as_bytes()));
        assert!(strip(&mut v));
        assert!(!v.to_string().contains("s3cret"), "{v}");
        let request = &v["items"][0]["request"];
        assert_eq!(request["agent"], json!({"enabled": true, "port": 17777}));
        assert_eq!(request["cloud_init"]["write_files"][0]["path"], "/etc/motd");
        assert!(!strip(&mut v));
    }

    #[test]
    fn other_tokens_and_agents_are_left_alone() {
        let before = json!({"token": "fvt_shown_once", "agent": "claude-code", "x": {"agent": {"token": "t"}}});
        let mut v = before.clone();
        assert!(!strip(&mut v));
        assert_eq!(v, before);
    }
}
