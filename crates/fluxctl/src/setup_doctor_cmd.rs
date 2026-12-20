// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl doctor`: one command that checks the whole setup and fixes what it safely can.
//!
//! It adds no checks of its own to the machine. It runs what `fluxctl cluster status` already runs (the host doctors, the
//! daemon, Kubernetes, the Mac fleet, the gateway add-on), sorts the answer into a short green/yellow/red list
//! (`fluxvm_core::setup_doctor`, which `GET /v1/doctor` also uses), and adds the two things that model does not look at:
//! the Docker context and registry logins. `--fix` applies the same few safe fixes as `fluxctl fix` (never sudo, never a
//! security setting), the stale MCP paths the classic doctor repairs, and the missing Docker context. The per-check
//! report this command used to print is still there as `--classic` (and `--host-only`).

use crate::cluster_cmd::{self, Env};
use crate::mac_fleet::Conn;
use crate::support_cmd::{self, SupportBundleArgs};
use anyhow::Result;
use fluxvm_api::docker_context as ctx;
use fluxvm_core::config::Config;
use fluxvm_core::health::{self, Severity};
use fluxvm_core::setup_doctor::{self, HostFacts, SetupCheck, SetupReport};
use serde_json::{Value, json};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;

#[derive(clap::Args, Clone, Default)]
pub struct More {
    /// Print the older per-check report of this host (daemon, binaries, KVM, disk) instead of the whole-setup list.
    #[arg(long)]
    pub classic: bool,
    /// Machine-readable output (what Studio reads from `GET /v1/doctor`).
    #[arg(long)]
    pub json: bool,
    /// Also check the Macs of this fleet inventory (YAML or JSON) over ssh, read-only.
    #[arg(long, short = 'f', value_name = "FILE", env = "FLUXVM_FLEET_INVENTORY")]
    pub inventory: Option<PathBuf>,
    /// If something is red, write a support bundle without asking.
    #[arg(long)]
    pub bundle: bool,
    /// On a cloud VM, also read the instance type from the cloud's metadata service (one request, one second, off by
    /// default; nothing else depends on it). Without this flag no metadata service is ever called.
    #[arg(long)]
    pub probe_metadata: bool,
    /// ssh private key for Macs that do not set their own.
    #[arg(long, short = 'i', value_name = "FILE")]
    pub identity: Option<PathBuf>,
    /// Trust a fleet host key the first time it is seen.
    #[arg(long)]
    pub accept_new_hostkey: bool,
    /// Also check this backup target (the JSON file `fluxctl backup-verify verify --target` takes: S3, GCS
    /// interoperability, Azure Blob or a directory). An `"encryption": {"kms": {...}}` block in it is checked too.
    /// Without `--probe` nothing leaves the machine.
    #[arg(
        long,
        value_name = "FILE",
        env = "FLUXVM_BACKUP_TARGET",
        hide_env_values = true
    )]
    pub backup_target: Option<PathBuf>,
    /// With `--backup-target`: also put, read back and delete one tiny object, which proves the credentials and the
    /// network path (it contacts the object store, and for web-identity sources the STS endpoint). With an
    /// `encryption.kms` block it also wraps and unwraps 32 random bytes under a throwaway context.
    #[arg(long)]
    pub probe: bool,
}

// ---- the lines the health model does not have ---------------------------------------------------------------------------

/// The Docker context line, from `fluxvm_api::docker_context::status`.
pub fn docker_line(v: &Value) -> (SetupCheck, bool) {
    let title = "Docker context";
    let state = v["state"].as_str().unwrap_or("");
    let summary = v["summary"].as_str().unwrap_or("").to_owned();
    match state {
        "current" | "ready" => (
            SetupCheck::ok(
                "docker",
                title,
                "`docker --context fluxvm ps` reaches the FluxVM engine.",
            ),
            false,
        ),
        // Not everyone uses the docker command: nothing to fix until they install it.
        "no-docker-cli" => (
            SetupCheck::ok(
                "docker",
                title,
                "The docker command is not installed here (optional); the context is made when you install it.",
            ),
            false,
        ),
        "socket-down" => (
            SetupCheck::problem(
                "docker",
                title,
                Severity::Warn,
                "The `fluxvm` docker context exists but the engine is not running.",
                Some("fluxctl docker up"),
                "Start the engine.",
            ),
            false,
        ),
        _ => {
            let mut c = SetupCheck::problem(
                "docker",
                title,
                Severity::Warn,
                summary,
                Some("fluxctl doctor --fix"),
                "This is safe to do for you.",
            );
            c.safe_fix = true;
            (c, true)
        }
    }
}

/// The registry logins line: a login file other users can read, or one that is damaged, is worth a yellow.
pub fn registry_line(logins: Result<Vec<(String, String)>, String>) -> SetupCheck {
    let title = "Registry logins";
    match logins {
        Ok(l) if l.is_empty() => SetupCheck::ok(
            "registry",
            title,
            "No registry logins saved. You only need one for private images (`fluxctl mac login REGISTRY`).",
        ),
        Ok(l) => SetupCheck::ok(
            "registry",
            title,
            format!(
                "Logged in to {}.",
                l.iter()
                    .map(|(r, u)| format!("{r} as {u}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ),
        Err(e) => SetupCheck::problem(
            "registry",
            title,
            Severity::Warn,
            format!("The saved registry logins cannot be used ({e})."),
            Some("fluxctl mac login REGISTRY"),
            "Log in again to replace the damaged login file.",
        ),
    }
}

/// The backup-target line. `config` is the secret-free description and the problems found without network;
/// `probe` is the result of the optional put/get/delete.
pub fn backup_store_line(
    config: Result<(String, Vec<String>), String>,
    probe: Option<Result<String, String>>,
) -> SetupCheck {
    let title = "Backup target";
    let (desc, problems) = match config {
        Ok(c) => c,
        Err(e) => {
            return SetupCheck::problem(
                "backup-target",
                title,
                Severity::Fail,
                format!("The backup target file cannot be read ({e})."),
                None,
                "Give a JSON file like {\"type\":\"s3\",\"endpoint\":...} or {\"type\":\"azure_blob\",...}; see docs/cloud/backups-object-storage.md.",
            );
        }
    };
    if !problems.is_empty() {
        return SetupCheck::problem(
            "backup-target",
            title,
            Severity::Fail,
            format!("{desc}: {}.", problems.join("; ")),
            None,
            "Fix the backup target configuration; nothing was sent over the network.",
        );
    }
    match probe {
        None => SetupCheck::ok(
            "backup-target",
            title,
            format!("{desc}: configuration is valid. Not contacted; add --probe to test a write."),
        ),
        Some(Ok(what)) => SetupCheck::ok("backup-target", title, format!("{desc}: {what}.")),
        Some(Err(e)) => SetupCheck::problem(
            "backup-target",
            title,
            Severity::Fail,
            format!("{desc}: the probe failed ({e})."),
            None,
            "Check the credentials, the endpoint and network access from this host, then run `fluxctl doctor --probe` again.",
        ),
    }
}

async fn backup_store_check(path: &std::path::Path, probe: bool) -> SetupCheck {
    let target =
        fluxvm_scheduler::backup_verify::target_from_file(path).map_err(|e| format!("{e:#}"));
    let target = match target {
        Ok(t) => t,
        Err(e) => return backup_store_line(Err(e), None),
    };
    let config = (target.describe(), target.check_config());
    let probe = if probe && config.1.is_empty() {
        Some(
            target
                .probe()
                .await
                .map(|r| format!("wrote, read back and deleted {} bytes", r.bytes))
                .map_err(|e| format!("{e:#}")),
        )
    } else {
        None
    };
    backup_store_line(Ok(config), probe)
}

/// The backup-encryption line: the `encryption.kms` block of the backup target file. `config` is the secret-free
/// description and the problems found without network; `probe` is the result of the optional wrap/unwrap round trip.
pub fn backup_encryption_line(
    config: Result<(String, Vec<String>), String>,
    probe: Option<Result<String, String>>,
) -> SetupCheck {
    let title = "Backup encryption";
    let id = "backup-encryption";
    let (desc, problems) = match config {
        Ok(c) => c,
        Err(e) => {
            return SetupCheck::problem(
                id,
                title,
                Severity::Fail,
                format!("The encryption block of the backup target file is not valid ({e})."),
                None,
                "Use {\"encryption\": {\"kms\": {\"driver\": \"aws-kms\", ...}}}; see docs/cloud/kms-envelope-encryption.md.",
            );
        }
    };
    if !problems.is_empty() {
        return SetupCheck::problem(
            id,
            title,
            Severity::Fail,
            format!("{desc}: {}.", problems.join("; ")),
            None,
            "Fix the encryption.kms configuration; nothing was sent over the network.",
        );
    }
    match probe {
        None => SetupCheck::ok(
            id,
            title,
            format!(
                "{desc}: configuration is valid. Not contacted; add --probe to test a wrap and unwrap."
            ),
        ),
        Some(Ok(what)) => SetupCheck::ok(id, title, format!("{desc}: {what}.")),
        Some(Err(e)) => SetupCheck::problem(
            id,
            title,
            Severity::Fail,
            format!("{desc}: the probe failed ({e})."),
            None,
            "Check the key id, the role's permissions on the key, the credentials and network access, then run `fluxctl doctor --probe` again.",
        ),
    }
}

/// `None` when the target file has no `encryption` block (or cannot be read: the backup-target line says so).
async fn backup_encryption_check(path: &std::path::Path, probe: bool) -> Option<SetupCheck> {
    let raw = std::fs::read(path).ok()?;
    let kms = match fluxvm_backup_s3::kms::kms_from_target_json(&raw) {
        Ok(Some(k)) => k,
        Ok(None) => return None,
        Err(e) => return Some(backup_encryption_line(Err(format!("{e:#}")), None)),
    };
    let config = (kms.describe(), kms.check_config());
    let probe = if probe && config.1.is_empty() {
        Some(
            kms.probe()
                .await
                .map(|r| {
                    format!(
                        "wrapped and unwrapped 32 random bytes with {} key {}",
                        r.provider, r.key_id
                    )
                })
                .map_err(|e| format!("{e:#}")),
        )
    } else {
        None
    };
    Some(backup_encryption_line(Ok(config), probe))
}

fn docker_status() -> Value {
    let socket = crate::docker_host::default_socket();
    let dir = ctx::config_dir_from_env();
    let (ec, eh) = (
        std::env::var("DOCKER_CONTEXT").ok(),
        std::env::var("DOCKER_HOST").ok(),
    );
    ctx::status(&ctx::StatusInput {
        dir: dir.as_deref(),
        socket: &socket,
        socket_answers: crate::docker_host::ping(&socket),
        docker_cli: ctx::docker_cli_in(std::env::var_os("PATH").as_deref()).is_some(),
        env_context: ec.as_deref(),
        env_host: eh.as_deref(),
    })
}

fn registry_logins() -> Result<Vec<(String, String)>, String> {
    let path = crate::mac_login::default_path().map_err(|e| format!("{e:#}"))?;
    crate::mac_login::logins(&path).map_err(|e| format!("{e:#}"))
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn conn(a: &More) -> Conn {
    Conn {
        identity: a.identity.clone(),
        known_hosts: None,
        accept_new_hostkey: a.accept_new_hostkey,
        jobs: 8,
        connect_timeout: 10,
        dry_run: false,
        json: false,
        step_timeout: 60,
    }
}

struct Snapshot {
    health: health::ClusterHealth,
    report: SetupReport,
    docker_fixable: bool,
}

async fn snapshot(a: &More, env: &Env, cfg: &Config) -> Result<Snapshot> {
    let nodes = cluster_cmd::gather(env, a.inventory.as_deref(), false, &conn(a)).await?;
    let h = health::assess_with(&nodes, cluster_cmd::gateway_items_now().await, now());
    let (docker, docker_fixable) = docker_line(&docker_status());
    let mut extras = vec![docker, registry_line(registry_logins())];
    if cfg!(target_os = "linux") {
        let opts = crate::cloud_doctor::Opts {
            probe_metadata: a.probe_metadata,
            mode: cfg.network.block_metadata_from_guests,
        };
        let o = crate::cloud_doctor::observe(std::path::Path::new("/"), &opts).await;
        extras.extend(crate::cloud_doctor::setup_checks(&o));
    }
    if let Some(p) = &a.backup_target {
        extras.push(backup_store_check(p, a.probe).await);
        extras.extend(backup_encryption_check(p, a.probe).await);
    }
    let host = HostFacts {
        thermal_limit: tokio::task::spawn_blocking(fluxvm_apple::host_health::probe_thermal_limit)
            .await
            .unwrap_or(None),
        disk_free_gib: nodes.first().and_then(|n| n.disk_free_gib),
    };
    let report = setup_doctor::build(&h, &host, extras, nodes.len().saturating_sub(1), now());
    Ok(Snapshot {
        health: h,
        report,
        docker_fixable,
    })
}

// ---- fixing -----------------------------------------------------------------------------------------------------------

struct Done {
    what: String,
    ok: bool,
    detail: String,
}

fn fix_docker_context() -> Result<String> {
    let dir = ctx::config_dir_from_env()
        .ok_or_else(|| anyhow::anyhow!("cannot tell where the Docker CLI keeps its settings"))?;
    let i = ctx::install(&dir, &crate::docker_host::default_socket(), false)?;
    Ok(crate::docker_context_cmd::install_line(&i))
}

fn apply_safe(s: &Snapshot, state_dir: &std::path::Path) -> Vec<Done> {
    let mut out = vec![];
    // The same safe fixes as `fluxctl fix` (no sudo, no security settings), recorded in the same change log.
    let plan = cluster_cmd::plan(&s.health);
    let applied = cluster_cmd::apply(&plan, false, &cluster_cmd::RealApplier);
    let log = cluster_cmd::journal_path(state_dir);
    let _ = cluster_cmd::record(&log, &applied);
    out.extend(applied.into_iter().map(|a| Done {
        what: a.what,
        ok: a.ok,
        detail: a.output,
    }));
    if s.docker_fixable {
        let r = fix_docker_context();
        out.push(Done {
            what: "create the `fluxvm` docker context".into(),
            ok: r.is_ok(),
            detail: r.unwrap_or_else(|e| format!("{e:#}")),
        });
    }
    if let Ok(exe) = crate::stable_exe::stable_exe()
        && let Ok(fixed) = crate::mcp_install::repair_stale(false, "fluxvm", &exe)
    {
        for f in fixed {
            out.push(Done {
                what: format!(
                    "point the {} MCP entry at the current fluxctl",
                    f["client"].as_str().unwrap_or("client")
                ),
                ok: true,
                detail: format!(
                    "{} -> {}",
                    f["was"].as_str().unwrap_or("?"),
                    f["now"].as_str().unwrap_or("?")
                ),
            });
        }
    }
    out
}

// ---- the command ------------------------------------------------------------------------------------------------------------

fn color_on() -> bool {
    std::env::var_os("NO_COLOR").is_none() && std::io::stdout().is_terminal()
}

pub async fn run(a: &More, fix: bool, env: &Env, cfg: &Config) -> Result<i32> {
    let mut snap = snapshot(a, env, cfg).await?;
    let mut done: Vec<Done> = vec![];
    if fix {
        done = apply_safe(&snap, &cfg.state_dir);
        // Look again so the report is the state the user is left with.
        if !done.is_empty() {
            snap = snapshot(a, env, cfg).await?;
        }
    }
    let r = &snap.report;
    let red = r.light == Severity::Fail;
    if a.json {
        let mut v = serde_json::to_value(r)?;
        v["ok"] = json!(!red);
        v["fixed"] = json!(
            done.iter()
                .map(|d| json!({"what": d.what, "ok": d.ok, "detail": d.detail}))
                .collect::<Vec<_>>()
        );
        println!("{}", serde_json::to_string_pretty(&v)?);
    } else {
        for d in &done {
            println!(
                "{} {}{}",
                if d.ok { "fixed:" } else { "could not:" },
                d.what,
                if d.detail.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", d.detail)
                }
            );
        }
        if !done.is_empty() {
            println!();
        }
        print!("{}", setup_doctor::render(r, color_on()));
        if r.checks.iter().any(|c| c.safe_fix) && !fix {
            println!(
                "\n`fluxctl doctor --fix` applies the safe fixes above; nothing else is changed."
            );
        }
    }
    if red && r.offer_support_bundle && offer_bundle(a, env, cfg).await? && !a.json {
        println!();
    }
    Ok(i32::from(red))
}

/// Something is red: write the bundle now with `--bundle`, or ask when a person is at the terminal.
async fn offer_bundle(a: &More, env: &Env, cfg: &Config) -> Result<bool> {
    let go = if a.bundle {
        true
    } else if a.json || !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        false
    } else {
        eprint!("\nSomething is red. Create a support bundle now? [y/N] ");
        std::io::stderr().flush().ok();
        let mut s = String::new();
        std::io::stdin().read_line(&mut s)?;
        matches!(s.trim().to_ascii_lowercase().as_str(), "y" | "yes")
    };
    if !go {
        return Ok(false);
    }
    support_cmd::run(
        &SupportBundleArgs {
            out: None,
            log_lines: None,
            json: false,
            list: false,
            yes: true,
        },
        env,
        cfg,
    )
    .await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(state: &str) -> Value {
        json!({"state": state, "summary": "the summary"})
    }

    #[test]
    fn docker_states_map_to_lights() {
        for ok in ["current", "ready", "no-docker-cli"] {
            let (c, fixable) = docker_line(&st(ok));
            assert_eq!(c.light, Severity::Ok, "{ok}");
            assert!(!fixable);
        }
        for fixable_state in ["not-installed", "stale"] {
            let (c, fixable) = docker_line(&st(fixable_state));
            assert_eq!(c.light, Severity::Warn);
            assert!(fixable && c.safe_fix && c.command.as_deref() == Some("fluxctl doctor --fix"));
        }
        let (c, fixable) = docker_line(&st("socket-down"));
        assert!(!fixable && c.command.as_deref() == Some("fluxctl docker up"));
    }

    #[test]
    fn registry_lines() {
        assert_eq!(registry_line(Ok(vec![])).light, Severity::Ok);
        let c = registry_line(Ok(vec![("ghcr.io".into(), "alice".into())]));
        assert!(c.message.contains("ghcr.io as alice"));
        let bad = registry_line(Err("chmod 600 /x".into()));
        assert_eq!(bad.light, Severity::Warn);
        assert!(bad.message.contains("chmod 600"));
        assert!(bad.next.unwrap().contains("fluxctl mac login"));
    }

    #[test]
    fn backup_target_lines() {
        let ok = backup_store_line(Ok(("S3 bucket b at http://m".into(), vec![])), None);
        assert_eq!(ok.light, Severity::Ok);
        assert!(ok.message.contains("Not contacted"));
        let bad = backup_store_line(
            Ok((
                "S3 bucket b".into(),
                vec!["environment variable X is not set".into()],
            )),
            None,
        );
        assert_eq!(bad.light, Severity::Fail);
        assert!(bad.message.contains("environment variable X"));
        let probed = backup_store_line(
            Ok(("d".into(), vec![])),
            Some(Err("put: 403 AccessDenied".into())),
        );
        assert_eq!(probed.light, Severity::Fail);
        assert!(probed.message.contains("AccessDenied"));
        let done = backup_store_line(Ok(("d".into(), vec![])), Some(Ok("wrote".into())));
        assert_eq!(done.light, Severity::Ok);
        assert_eq!(
            backup_store_line(Err("no such file".into()), None).light,
            Severity::Fail
        );
    }

    #[tokio::test]
    async fn backup_target_check_reads_a_dir_target_file_and_probes_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("store");
        std::fs::create_dir(&store).unwrap();
        let f = dir.path().join("target.json");
        std::fs::write(
            &f,
            format!(
                r#"{{"type":"dir","path":{:?}}}"#,
                store.display().to_string()
            ),
        )
        .unwrap();
        let c = backup_store_check(&f, false).await;
        assert_eq!(c.light, Severity::Ok, "{}", c.message);
        let c = backup_store_check(&f, true).await;
        assert_eq!(c.light, Severity::Ok, "{}", c.message);
        assert!(c.message.contains("deleted"));
        std::fs::write(&f, r#"{"type":"azure_blob","account":"a","container":"c"}"#).unwrap();
        let c = backup_store_check(&f, true).await;
        assert_eq!(c.light, Severity::Fail);
        assert!(c.message.contains("accountKey"), "{}", c.message);
        assert_eq!(
            backup_store_check(&dir.path().join("missing"), false)
                .await
                .light,
            Severity::Fail
        );
    }

    #[test]
    fn backup_encryption_lines() {
        let ok = backup_encryption_line(Ok(("local KEK k".into(), vec![])), None);
        assert_eq!(ok.light, Severity::Ok);
        assert!(ok.message.contains("Not contacted"));
        let bad = backup_encryption_line(
            Ok(("AWS KMS key k".into(), vec!["region is empty".into()])),
            None,
        );
        assert_eq!(bad.light, Severity::Fail);
        let probed = backup_encryption_line(
            Ok(("d".into(), vec![])),
            Some(Err("KMS Decrypt failed: 400 AccessDeniedException".into())),
        );
        assert_eq!(probed.light, Severity::Fail);
        assert!(probed.message.contains("AccessDeniedException"));
        assert_eq!(
            backup_encryption_line(Err("bad".into()), None).light,
            Severity::Fail
        );
    }

    #[tokio::test]
    async fn backup_encryption_check_reads_the_kms_block_and_probes_a_local_kek() {
        use base64::Engine;
        let dir = tempfile::tempdir().unwrap();
        let kek = dir.path().join("kek");
        std::fs::write(
            &kek,
            base64::engine::general_purpose::STANDARD.encode([4u8; 32]),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&kek, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let f = dir.path().join("target.json");
        let write = |kms: &str| {
            std::fs::write(
                &f,
                format!(
                    r#"{{"type":"dir","path":{:?},"encryption":{{"kms":{kms}}}}}"#,
                    dir.path().display().to_string()
                ),
            )
            .unwrap();
        };
        write(&format!(
            r#"{{"driver":"local","keyId":"k1","keyFile":{:?}}}"#,
            kek.display().to_string()
        ));
        let c = backup_encryption_check(&f, false).await.unwrap();
        assert_eq!(c.light, Severity::Ok, "{}", c.message);
        assert!(c.message.contains("Not contacted"));
        let c = backup_encryption_check(&f, true).await.unwrap();
        assert_eq!(c.light, Severity::Ok, "{}", c.message);
        assert!(c.message.contains("wrapped and unwrapped"), "{}", c.message);
        assert!(
            !c.message.contains("BAQEBAQE"),
            "no key material in the line"
        );

        write(r#"{"driver":"aws-kms","keyId":"","region":""}"#);
        let c = backup_encryption_check(&f, true).await.unwrap();
        assert_eq!(c.light, Severity::Fail);
        assert!(c.message.contains("keyId is empty"), "{}", c.message);

        write(r#"{"driver":"nope"}"#);
        assert_eq!(
            backup_encryption_check(&f, false).await.unwrap().light,
            Severity::Fail
        );
        std::fs::write(&f, r#"{"type":"dir","path":"/x"}"#).unwrap();
        assert!(backup_encryption_check(&f, true).await.is_none());
    }

    #[test]
    fn registry_lines_never_print_a_secret() {
        // `logins` returns only registry and user; the line is built from those two.
        let c = registry_line(Ok(vec![("r.io".into(), "u".into())]));
        assert!(!c.message.contains("pass") && !c.message.contains("token"));
    }
}
