// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `--help` of the real binary never shows a secret that is set in the environment.

use std::process::Command;

const SECRETS: &[&str] = &[
    "FLUXVM_AGENT_TOKEN",
    "FLUXVM_AGENT_JOIN_TOKEN",
    "FLUXVM_AGENT_METRICS_TOKEN",
    "FLUXVM_AGENT_HA_REDIS",
    "FLUXVM_SIGNUP_MAIL_WEBHOOK",
    "FLUXVM_OIDC_CLIENT_SECRET",
];

#[test]
fn help_shows_no_secret() {
    for sub in ["central", "gha-runners", "sim-node", "sim-fleet", "node"] {
        for help in ["--help", "-h"] {
            let out = Command::new(env!("CARGO_BIN_EXE_fluxvm-agent"))
                .args([sub, help])
                .env_clear()
                .envs(SECRETS.iter().map(|k| (k, format!("canary-{k}"))))
                .output()
                .unwrap();
            assert!(out.status.success(), "{sub} {help}");
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(!text.contains("canary-"), "{sub} {help}:\n{text}");
        }
    }
}
