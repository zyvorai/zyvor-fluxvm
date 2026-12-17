// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `studio status` (health checks), the verification at the end of `publish`, and `studio unpublish`.

use super::facts::{Facts, Os, gather};
use super::render;
use super::*;
use anyhow::{Context, anyhow};

#[derive(Clone, Debug, Serialize)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    /// A warning does not fail the run.
    pub warn: bool,
    pub detail: String,
}

fn chk(name: &str, ok: bool, detail: impl Into<String>) -> Check {
    Check {
        name: name.into(),
        ok,
        warn: false,
        detail: detail.into(),
    }
}
fn warn(name: &str, detail: impl Into<String>) -> Check {
    Check {
        name: name.into(),
        ok: false,
        warn: true,
        detail: detail.into(),
    }
}

pub fn print_checks(ctx: &Ctx, v: &[Check]) {
    ctx.say("Checks:");
    for c in v {
        let s = if c.ok {
            "ok  "
        } else if c.warn {
            "warn"
        } else {
            "FAIL"
        };
        ctx.say(&format!("  [{s}] {}: {}", c.name, c.detail));
    }
}

pub fn verify(
    ctx: &Ctx,
    a: &PublishArgs,
    f: &Facts,
    st: &State,
    vms_before: Option<u32>,
) -> Vec<Check> {
    let base = format!("http://127.0.0.1:{}", f.daemon_port);
    let mut v = vec![];
    let get = |u: &str| {
        ctx.curl(
            u,
            &CurlOpts {
                insecure: true,
                ..Default::default()
            },
        )
    };
    v.push(match get(&format!("{base}/healthz")) {
        Ok(r) if r.status == 200 => chk("daemon health", true, "GET /healthz is 200"),
        Ok(r) => chk(
            "daemon health",
            false,
            format!("GET /healthz is {}", r.status),
        ),
        Err(c) => chk(
            "daemon health",
            false,
            format!("daemon not reachable on {base} (curl exit {c})"),
        ),
    });
    v.push(match get(&format!("{base}/v1/auth/session")) {
        Ok(r) => match serde_json::from_str::<serde_json::Value>(&r.body) {
            Ok(j) if j["login_enabled"] == true => {
                chk("sign-in", true, "session endpoint says login_enabled")
            }
            Ok(j) if j["setup_required"] == true => warn(
                "sign-in",
                "login is on but no user exists yet: run `sudo fluxctl user add NAME --role admin`",
            ),
            _ => chk(
                "sign-in",
                false,
                "the session endpoint does not say login_enabled",
            ),
        },
        Err(c) => chk(
            "sign-in",
            false,
            format!("session endpoint unreachable (curl exit {c})"),
        ),
    });
    v.push(match get(&format!("{base}/v1/vms")) {
        Ok(r) if r.status == 401 => chk("anonymous API", true, "unauthenticated /v1/vms is 401"),
        Ok(r) => chk(
            "anonymous API",
            false,
            format!(
                "unauthenticated /v1/vms is {} (auth is not enforced)",
                r.status
            ),
        ),
        Err(c) => chk(
            "anonymous API",
            false,
            format!("unreachable (curl exit {c})"),
        ),
    });
    if !st.url.is_empty() {
        let page = format!("{}console/login.html", st.url);
        v.push(match get(&page) {
            Ok(r) if r.status == 200 && r.header("content-security-policy").is_some() => chk(
                "https login page",
                true,
                format!("{page} is 200 with a Content-Security-Policy"),
            ),
            Ok(r) if r.status == 200 => {
                chk("https login page", false, "served, but without CSP headers")
            }
            Ok(r) => chk("https login page", false, format!("{page} is {}", r.status)),
            Err(c) => chk(
                "https login page",
                false,
                format!("{page} unreachable (curl exit {c}); DNS, the gateway or the certificate"),
            ),
        });
        let plain = st.url.replacen("https://", "http://", 1);
        v.push(match get(&plain) {
            Err(_) => chk("plain http refused", true, format!("{plain} is refused")),
            Ok(r) if !(200..300).contains(&r.status) => chk(
                "plain http refused",
                true,
                format!("{plain} answers {} (not the page)", r.status),
            ),
            Ok(_) => chk(
                "plain http refused",
                false,
                format!("{plain} serves content over plain http"),
            ),
        });
    }
    v.push(match &f.public_ip {
        Some(ip) => match get(&format!("http://{ip}:{}/healthz", f.daemon_port)) {
            Err(_) => chk(
                "daemon port not public",
                true,
                format!("{ip}:{} is not reachable from this node", f.daemon_port),
            ),
            Ok(_) => chk(
                "daemon port not public",
                false,
                format!(
                    "the daemon answers on the public address {ip}:{}: close it",
                    f.daemon_port
                ),
            ),
        },
        None => warn(
            "daemon port not public",
            "this node has no public IPv4 address to test from",
        ),
    });
    let tp = token_path(&a.service_token_name);
    v.push(match ctx.read_token_file(&tp) {
        Some(t) => match ctx.curl(
            &format!("{base}/v1/vms"),
            &CurlOpts {
                token: Some(t),
                ..Default::default()
            },
        ) {
            Ok(r) if r.status == 200 => chk(
                "service token",
                true,
                format!("{} works against /v1/vms", a.service_token_name),
            ),
            Ok(r) => chk(
                "service token",
                false,
                format!("the service token gets {}", r.status),
            ),
            Err(c) => chk(
                "service token",
                false,
                format!("unreachable (curl exit {c})"),
            ),
        },
        None => warn("service token", format!("no token file {tp}")),
    });
    let now_vms = ctx.vm_count(&base, a);
    v.push(match (vms_before, now_vms) {
        (Some(b), Some(n)) if b == n => chk("running VMs", true, format!("{n} running, unchanged")),
        (Some(b), Some(n)) => chk("running VMs", false, format!("{b} running before, {n} now")),
        (_, n) => warn(
            "running VMs",
            format!(
                "count unavailable (now: {})",
                n.map(|n| n.to_string()).unwrap_or_else(|| "?".into())
            ),
        ),
    });
    // Certificate.
    let crt = ctx.p("/etc/fluxvm/studio-tls/tls.crt");
    if crt.exists() {
        let p = crt.display().to_string();
        let alive30 = ctx
            .run
            .run(
                "openssl",
                &["x509", "-checkend", "2592000", "-noout", "-in", &p],
                None,
            )
            .ok();
        let alive = ctx
            .run
            .run(
                "openssl",
                &["x509", "-checkend", "0", "-noout", "-in", &p],
                None,
            )
            .ok();
        v.push(if alive30 {
            chk("certificate", true, "self-signed certificate valid for more than 30 days")
        } else if alive {
            warn("certificate", "the self-signed certificate expires within 30 days: run `sudo fluxctl studio publish --apply` to renew it")
        } else {
            chk("certificate", false, "the self-signed certificate has EXPIRED: run `sudo fluxctl studio publish --apply`")
        });
    }
    // Modes.
    let mut bad = vec![];
    for p in [
        f.config_path.clone(),
        f.users_file.clone(),
        tp.clone(),
        "/etc/fluxvm/studio-tls/tls.key".to_string(),
    ] {
        let real = ctx.p(&p);
        if let Some(m) = mode_of(&real)
            && m & 0o077 != 0
            && std::fs::read_to_string(&real)
                .map(|t| render::has_credentials(&t))
                .unwrap_or(false)
        {
            bad.push(format!("{p} is {m:04o}"));
        }
    }
    v.push(if bad.is_empty() {
        chk(
            "credential file modes",
            true,
            "no world- or group-readable file with credentials",
        )
    } else {
        chk(
            "credential file modes",
            false,
            format!(
                "{}: chmod 0600 (publish --apply fixes this)",
                bad.join(", ")
            ),
        )
    });
    if f.os == Os::LinuxSystemd {
        let mut units = vec![render::FW_SERVICE];
        if st.mode == Some(Mode::Gateway) {
            units.push(render::PROXY_SOCKET);
        }
        for u in units {
            if ctx.p(&format!("/etc/systemd/system/{u}")).exists() {
                let ok = ctx
                    .run
                    .run("systemctl", &["is-active", "--quiet", u], None)
                    .ok();
                v.push(chk(
                    u,
                    ok,
                    if ok {
                        "active"
                    } else {
                        "installed but not active"
                    },
                ));
            }
        }
    }
    v
}

pub fn status(ctx: &Ctx, s: &StatusArgs, config: &str) -> Result<i32> {
    let Some(st) = load_state(ctx)? else {
        ctx.say("Studio is not published by this tool (no /var/lib/fluxvm/studio-publish.json). Plan it with: fluxctl studio publish");
        return Ok(1);
    };
    let a = PublishArgs {
        service_token_name: if st.service_token_name.is_empty() {
            "kairon".into()
        } else {
            st.service_token_name.clone()
        },
        service_token_secret: if st.service_token_secret.is_empty() {
            PublishArgs::default().service_token_secret
        } else {
            st.service_token_secret.clone()
        },
        no_kube: true,
        ..Default::default()
    };
    let a = PublishArgs {
        service_token_secret: if a.service_token_secret.is_empty() {
            "kairon-system/fluxvm-token".into()
        } else {
            a.service_token_secret.clone()
        },
        namespace: if st.namespace.is_empty() {
            "fluxvm-system".into()
        } else {
            st.namespace.clone()
        },
        ..a
    };
    let f = gather(ctx, &a, config);
    let checks = verify(ctx, &a, &f, &st, st.vms_running_before);
    if s.json {
        let j = serde_json::json!({"mode": st.mode, "host": st.host, "url": st.url, "changes": st.changes.len(), "service_token_file": st.service_token_file, "checks": checks});
        ctx.say(&serde_json::to_string_pretty(&j)?);
    } else {
        ctx.say(&format!(
            "Published: {} mode, {}  (state {STATE_PATH}, {} recorded change(s))",
            st.mode
                .map(|m| format!("{m:?}").to_lowercase())
                .unwrap_or_default(),
            st.url,
            st.changes.len()
        ));
        print_checks(ctx, &checks);
    }
    Ok(if checks.iter().any(|c| !c.ok && !c.warn) {
        3
    } else {
        0
    })
}

fn octal(s: &str) -> u32 {
    u32::from_str_radix(s, 8).unwrap_or(0o600)
}

fn strip_meta(mut v: serde_json::Value) -> serde_json::Value {
    if let Some(m) = v.get_mut("metadata").and_then(|m| m.as_object_mut()) {
        for k in [
            "resourceVersion",
            "uid",
            "creationTimestamp",
            "managedFields",
            "selfLink",
            "generation",
        ] {
            m.remove(k);
        }
    }
    v
}

/// Reverse one recorded change. `force` restores a file even if it was edited after publish wrote it.
pub fn undo_change(ctx: &Ctx, c: &Change, force: bool) -> Result<String> {
    use std::os::unix::fs::PermissionsExt as _;
    let kube = |args: &[&str], stdin: Option<&[u8]>| -> Result<runner::Out> {
        let o = ctx.run.run("kubectl", args, stdin);
        if o.ok() {
            Ok(o)
        } else {
            Err(anyhow!(
                "kubectl {} failed: {}",
                args.join(" "),
                o.stderr.trim()
            ))
        }
    };
    match c {
        Change::FileCreated { path, .. } => {
            let real = ctx.p(path);
            if let Ok(t) = std::fs::read_to_string(&real)
                && render::has_credentials(&t)
            {
                let b = format!(
                    "{BACKUP_DIR}/{}-removed-{}",
                    ctx.now,
                    path.trim_start_matches('/').replace('/', "_")
                );
                std::fs::create_dir_all(ctx.p(&b).parent().unwrap())?;
                std::fs::write(ctx.p(&b), t)?;
                std::fs::set_permissions(ctx.p(&b), std::fs::Permissions::from_mode(0o600))?;
                std::fs::remove_file(&real)?;
                return Ok(format!(
                    "removed {path} (it held credentials; a copy is in {b}, mode 0600)"
                ));
            }
            match std::fs::remove_file(&real) {
                Ok(()) => Ok(format!("removed {path}")),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    Ok(format!("{path} was already gone"))
                }
                Err(e) => Err(e.into()),
            }
        }
        Change::FileModified {
            path,
            backup,
            after_sha256,
            before_mode,
            ..
        } => {
            let real = ctx.p(path);
            let cur = std::fs::read(&real).unwrap_or_default();
            let mut note = String::new();
            if sha256_hex(&cur) != *after_sha256 {
                if !force {
                    return Err(anyhow!(
                        "{path} was changed after publish wrote it; not restoring over those edits. Review it, or pass --force (a copy of the current file is kept)."
                    ));
                }
                let keep = format!(
                    "{BACKUP_DIR}/{}-later-edits-{}",
                    ctx.now,
                    path.trim_start_matches('/').replace('/', "_")
                );
                std::fs::write(ctx.p(&keep), &cur)?;
                std::fs::set_permissions(ctx.p(&keep), std::fs::Permissions::from_mode(0o600))?;
                note = format!(" (the edits made since are kept in {keep})");
            }
            let data = std::fs::read(ctx.p(backup))
                .with_context(|| format!("reading the backup {backup}"))?;
            std::fs::write(&real, data)?;
            std::fs::set_permissions(&real, std::fs::Permissions::from_mode(octal(before_mode)))?;
            Ok(format!(
                "restored {path} from {backup} (mode {before_mode}){note}"
            ))
        }
        Change::ModeChanged { path, before_mode } => {
            let real = ctx.p(path);
            if real.exists() {
                std::fs::set_permissions(
                    &real,
                    std::fs::Permissions::from_mode(octal(before_mode)),
                )?;
            }
            Ok(format!("{path} mode back to {before_mode}"))
        }
        Change::UnitEnabled { unit } => {
            ctx.run.run("systemctl", &["disable", "--now", unit], None);
            Ok(format!("disabled and stopped {unit}"))
        }
        Change::NftTable { table } => {
            ctx.run
                .run("nft", &["delete", "table", "inet", table], None);
            Ok(format!("deleted nft table inet {table} (if loaded)"))
        }
        Change::KubeCreated {
            api_kind,
            namespace,
            name,
        } => {
            if api_kind == "namespace" {
                let o = ctx.run.run(
                    "kubectl",
                    &[
                        "get",
                        "all,cm,secret,gateway,httproute,endpointslice",
                        "-n",
                        name,
                        "-o",
                        "name",
                    ],
                    None,
                );
                let rest: Vec<&str> = o
                    .stdout
                    .lines()
                    .filter(|l| !l.trim().is_empty() && !l.contains("kube-root-ca.crt"))
                    .collect();
                if !rest.is_empty() {
                    return Ok(format!(
                        "namespace {name} left in place: it still holds {}",
                        rest.join(", ")
                    ));
                }
                kube(&["delete", "namespace", name, "--ignore-not-found"], None)?;
                return Ok(format!("deleted namespace {name}"));
            }
            kube(
                &[
                    "delete",
                    api_kind,
                    name,
                    "-n",
                    namespace,
                    "--ignore-not-found",
                ],
                None,
            )?;
            Ok(format!("deleted {api_kind} {namespace}/{name}"))
        }
        Change::KubeSecretUpdated {
            namespace,
            name,
            backup,
        } => {
            let old: serde_json::Value = serde_json::from_slice(&std::fs::read(ctx.p(backup))?)?;
            kube(
                &["apply", "-f", "-"],
                Some(strip_meta(old).to_string().as_bytes()),
            )?;
            Ok(format!("restored Secret {namespace}/{name} from {backup}"))
        }
        Change::KubeServicePortAdded {
            namespace,
            name,
            port,
            ..
        } => {
            let o = kube(
                &["get", "service", name, "-n", namespace, "-o", "json"],
                None,
            )?;
            let j: serde_json::Value = serde_json::from_str(&o.stdout)?;
            let idx = j["spec"]["ports"].as_array().and_then(|p| {
                p.iter()
                    .position(|p| p["port"] == *port && p["name"] == "fluxvm-studio")
            });
            match idx {
                Some(i) => {
                    kube(
                        &[
                            "-n",
                            namespace,
                            "patch",
                            "service",
                            name,
                            "--type=json",
                            "-p",
                            &format!("[{{\"op\":\"remove\",\"path\":\"/spec/ports/{i}\"}}]"),
                        ],
                        None,
                    )?;
                    Ok(format!(
                        "removed port {port} from the shared Service {namespace}/{name}"
                    ))
                }
                None => Ok(format!(
                    "port {port} is no longer on Service {namespace}/{name}"
                )),
            }
        }
    }
}

pub fn unpublish(ctx: &Ctx, a: &UnpublishArgs) -> Result<i32> {
    let Some(mut st) = load_state(ctx)? else {
        ctx.say("Nothing to unpublish: no /var/lib/fluxvm/studio-publish.json.");
        return Ok(1);
    };
    ctx.say(&format!(
        "fluxctl studio unpublish: {} change(s) recorded, reversed newest first:",
        st.changes.len()
    ));
    let rev: Vec<Change> = st.changes.iter().rev().cloned().collect();
    for c in &rev {
        ctx.say(&format!("  - {}", describe(c)));
    }
    if a.dry_run {
        ctx.say("Dry run: nothing was changed.");
        return Ok(0);
    }
    if !a.yes && !(ctx.confirm)("Reverse all of these?") {
        ctx.say("Not confirmed; nothing was changed.");
        return Ok(1);
    }
    if !ctx.is_root {
        ctx.say("REFUSED: unpublish must run as root (sudo).");
        return Ok(2);
    }
    let mut failed = vec![];
    let mut config_restored = false;
    for c in &rev {
        match undo_change(ctx, c, a.force) {
            Ok(m) => {
                ctx.say(&format!("  [undo] {m}"));
                if let Change::FileModified { path, .. } = c
                    && path.ends_with("fluxvm.toml")
                {
                    config_restored = true;
                }
            }
            Err(e) => {
                ctx.say(&format!("  [FAILED] {}: {e:#}", describe(c)));
                failed.push(c.clone());
            }
        }
    }
    ctx.run.run("systemctl", &["daemon-reload"], None);
    if failed.is_empty() {
        let _ = std::fs::remove_file(ctx.p(STATE_PATH));
        ctx.say("Unpublished. The state file is removed; backups stay in /var/lib/fluxvm/studio-publish.d/backups.");
    } else {
        failed.reverse();
        st.changes = failed;
        std::fs::write(ctx.p(STATE_PATH), serde_json::to_string_pretty(&st)? + "\n")?;
        ctx.say(&format!("{} change(s) could not be reversed and stay in {STATE_PATH}; fix the cause and run unpublish again.", st.changes.len()));
        return Ok(1);
    }
    if config_restored {
        ctx.say("The configuration is restored. Restart the daemon to apply it: sudo systemctl restart fluxvm (running VMs survive a restart). Clients that use the service token keep working only while auth stays on in your config.");
    }
    Ok(0)
}

fn describe(c: &Change) -> String {
    match c {
        Change::FileCreated { path, .. } => format!("remove {path} (created by publish)"),
        Change::FileModified { path, backup, .. } => format!("restore {path} from {backup}"),
        Change::ModeChanged { path, before_mode } => {
            format!("set {path} back to mode {before_mode}")
        }
        Change::UnitEnabled { unit } => format!("disable and stop {unit}"),
        Change::NftTable { table } => format!("delete nft table inet {table}"),
        Change::KubeCreated {
            api_kind,
            namespace,
            name,
        } => format!("delete {api_kind} {namespace}/{name}"),
        Change::KubeSecretUpdated {
            namespace,
            name,
            backup,
        } => format!("restore Secret {namespace}/{name} from {backup}"),
        Change::KubeServicePortAdded {
            namespace,
            name,
            port,
            ..
        } => format!("remove port {port} from the shared Service {namespace}/{name}"),
    }
}
