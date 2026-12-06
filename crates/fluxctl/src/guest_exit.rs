// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The commands that run something in a guest exit with that command's status, as `ssh` and `docker exec` do. The
//! command still prints what it always printed; [`set`] only records the status, and `main` exits with it once the
//! command has finished normally (so the audit record is written first).

use fluxvm_guest_protocol::AgentResponse;
use serde_json::Value;
use std::sync::atomic::{AtomicI32, Ordering};

static STATUS: AtomicI32 = AtomicI32::new(0);

/// The guest ran longer than its timeout and was killed (what `timeout(1)` uses).
const TIMED_OUT: i32 = 124;
/// There is a failure but no status a process can exit with: killed by a signal as an older guest agent or the QEMU
/// guest agent reports it (-1; current guest agents report 128+signal), or a Windows status above 255. `ssh` uses it too.
const NO_STATUS: i32 = 255;

pub fn set(status: i32) {
    STATUS.store(status, Ordering::Relaxed);
}

/// The status to exit with, if it is not success.
pub fn failed() -> Option<i32> {
    Some(STATUS.load(Ordering::Relaxed)).filter(|s| *s != 0)
}

/// A guest's exit code as this process's. Never turns a failure into 0 (256 would be truncated to it).
pub fn of_code(code: i64) -> i32 {
    u8::try_from(code).map_or(NO_STATUS, i32::from)
}

/// The agent answered with an error instead of a result: the command timed out, or was not run.
pub fn of_error(message: &str) -> i32 {
    if message.contains("timeout and was killed") {
        TIMED_OUT
    } else {
        1
    }
}

pub fn of_response(response: &AgentResponse) -> i32 {
    match response {
        AgentResponse::Exec { exit_code, .. } => of_code(i64::from(*exit_code)),
        AgentResponse::Error { message } => of_error(message),
        _ => 1,
    }
}

/// [`of_response`] for the same answer as JSON, from a REST route.
pub fn of_json(v: &Value) -> i32 {
    if v["result"] == "error" {
        return of_error(v["message"].as_str().unwrap_or_default());
    }
    v.get("exit_code")
        .or_else(|| v.get("exit_status"))
        .and_then(Value::as_i64)
        .map_or(0, of_code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn exec(exit_code: i32) -> AgentResponse {
        AgentResponse::Exec {
            exit_code,
            stdout: String::new(),
            stderr: String::new(),
            enforcement: None,
        }
    }

    #[test]
    fn the_guest_status_is_kept() {
        for code in [0, 1, 7, 124, 137, 255] {
            assert_eq!(of_response(&exec(code)), code);
        }
    }

    #[test]
    fn a_failure_never_becomes_success() {
        assert_eq!(of_response(&exec(-1)), 255);
        assert_eq!(of_code(256), 255);
        assert_eq!(of_code(0xC000_0005), 255);
    }

    #[test]
    fn an_error_answer_fails_and_a_timeout_is_124() {
        let timeout = "command exceeded 2s timeout and was killed";
        let refused = "policy could not be enforced, command not run: x";
        for (message, want) in [(timeout, 124), (refused, 1)] {
            let r = AgentResponse::Error {
                message: message.into(),
            };
            assert_eq!(of_response(&r), want);
            assert_eq!(of_json(&serde_json::to_value(&r).unwrap()), want);
        }
    }

    #[test]
    fn json_answers() {
        assert_eq!(of_json(&serde_json::to_value(exec(7)).unwrap()), 7);
        assert_eq!(of_json(&json!({"exit_status": 3})), 3);
        assert_eq!(of_json(&json!({"exit_code": 0})), 0);
        assert_eq!(of_json(&json!({})), 0);
    }
}
