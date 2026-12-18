// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl token list|create|rotate|revoke`: the static API tokens, `[[auth.tokens]]` in the daemon config.
//!
//! What the daemon supports decides what this does:
//! - The daemon compares a presented bearer with the `token` field in constant time, so the config must hold the token
//!   itself (there is no hashed form). The file is therefore kept at mode 0600 and written atomically.
//! - The daemon reads its tokens only when it starts (unlike `users.toml`, which it re-reads), so every change here
//!   needs a restart, and the command says so with the exact restart command.
//! - There is no expiry on an entry, so `rotate` has no `--grace`: the old value works until the restart, the new one
//!   from the restart. For an overlap, `create` a second token, restart, move the clients, then `revoke` the old one.
//!
//! A new value is printed once, alone on stdout, so `TOKEN=$(fluxctl token create ci)` captures it. Everything else goes
//! to stderr. `list` shows names only. Tokens are never arguments, never logged and never part of an error message.

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use fluxvm_core::users;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::kube_kairon::exec::{Cmd, RealRunner, Runner};
use crate::user_cmd::RoleArg;

#[derive(Subcommand)]
pub enum TokenCommand {
    /// List tokens: name, role and tenant. Values are never shown.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Make a token with 256 random bits and add it to the config. The value is printed once on stdout.
    Create {
        name: String,
        /// admin can change things; read-only can only look.
        #[arg(long, value_enum, default_value = "read-only")]
        role: RoleArg,
        /// Tenant the token is confined to.
        #[arg(long)]
        tenant: Option<String>,
        /// Also store the value in a Kubernetes Secret, `NAMESPACE/NAME[:KEY]` (key defaults to `token`), through kubectl.
        #[arg(long, value_name = "NS/NAME[:KEY]")]
        kube_secret: Option<String>,
    },
    /// Replace a token's value (role, tenant and position are kept). The new value is printed once on stdout. The old
    /// value stops working when the daemon restarts, unless `--keep-old` is given. Rotating the only credential is
    /// fine: it replaces it, so the daemon is never left without one.
    Rotate {
        name: String,
        /// Keep the old value valid under the name NAME-previous (same role and tenant), so clients can move over.
        /// Remove it later with `fluxctl token revoke NAME-previous`.
        #[arg(long)]
        keep_old: bool,
        /// Accepted so the same flags work on `revoke` and `rotate` in scripts; rotate never needs it.
        #[arg(long, hide = true)]
        yes: bool,
        /// Also store the new value in a Kubernetes Secret, `NAMESPACE/NAME[:KEY]`, through kubectl.
        #[arg(long, value_name = "NS/NAME[:KEY]")]
        kube_secret: Option<String>,
    },
    /// Remove a token from the config. It stops working when the daemon restarts.
    Revoke {
        name: String,
        /// Needed when this removes the last credential, which can leave a loopback daemon open to anonymous admins.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: Option<String>,
    pub role: String,
    pub tenant: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubeTarget {
    pub namespace: String,
    pub name: String,
    pub key: String,
}

impl KubeTarget {
    pub fn parse(s: &str) -> Result<Self> {
        let (path, key) = match s.split_once(':') {
            Some((p, k)) => (p, k),
            None => (s, "token"),
        };
        let Some((ns, name)) = path.split_once('/') else {
            bail!("--kube-secret takes NAMESPACE/NAME or NAMESPACE/NAME:KEY");
        };
        let dns = |v: &str| {
            !v.is_empty()
                && v.len() <= 253
                && v.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
        };
        let key_ok = !key.is_empty()
            && key.len() <= 253
            && key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !dns(ns) || !dns(name) || !key_ok {
            bail!("--kube-secret {s:?} is not a valid NAMESPACE/NAME[:KEY]");
        }
        Ok(KubeTarget {
            namespace: ns.into(),
            name: name.into(),
            key: key.into(),
        })
    }
}

/// 256 random bits from the operating system, as 64 hex characters.
pub fn generate() -> Result<String> {
    use std::io::Read;
    let mut b = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .context("reading /dev/urandom")?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn parse_doc(raw: &str) -> Result<toml_edit::DocumentMut> {
    // The parser's own message quotes the offending line, which may hold a token: report the position only.
    raw.parse().map_err(|e: toml_edit::TomlError| {
        anyhow::anyhow!(
            "the config is not valid TOML: {} (byte {})",
            e.message(),
            e.span().map_or(0, |s| s.start)
        )
    })
}

fn tokens_of(doc: &toml_edit::DocumentMut) -> Result<Vec<Entry>> {
    let Some(item) = doc.get("auth").and_then(|a| a.get("tokens")) else {
        return Ok(Vec::new());
    };
    let Some(aot) = item.as_array_of_tables() else {
        bail!("auth.tokens is not written as [[auth.tokens]] tables; edit it by hand");
    };
    Ok(aot
        .iter()
        .map(|t| Entry {
            name: t.get("name").and_then(|v| v.as_str()).map(str::to_string),
            role: t
                .get("role")
                .and_then(|v| v.as_str())
                .unwrap_or("?")
                .to_string(),
            tenant: t.get("tenant").and_then(|v| v.as_str()).map(str::to_string),
        })
        .collect())
}

fn index_of(entries: &[Entry], name: &str) -> Option<usize> {
    entries.iter().position(|e| {
        e.name
            .as_deref()
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
    })
}

fn other_credentials(doc: &toml_edit::DocumentMut) -> bool {
    let a = doc.get("auth");
    let has = |k: &str| a.and_then(|a| a.get(k)).is_some();
    has("users_file") || has("users") || has("oidc_issuer")
}

/// Writes `text` to `path` through a private temporary file in the same folder, then renames it over: mode 0600, never
/// half-written.
fn write_private_atomic(path: &Path, text: &str) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let tmp = dir.join(format!(
        ".{}.tok-{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("config"),
        std::process::id()
    ));
    let _ = std::fs::remove_file(&tmp);
    let res = (|| -> std::io::Result<()> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("writing {}", path.display()));
    }
    Ok(())
}

fn redact(s: &str, token: &str) -> String {
    if token.is_empty() {
        s.to_string()
    } else {
        s.replace(token, "<redacted>")
    }
}

/// Stores `token` in the Secret with `kubectl apply`, the manifest on stdin (never in an argument). Other keys already in
/// the Secret are kept.
pub fn update_secret(runner: &dyn Runner, t: &KubeTarget, token: &str) -> Result<()> {
    if !runner.has("kubectl") {
        bail!("kubectl is not on PATH, so the Secret was not updated");
    }
    let manifest = serde_json::json!({
        "apiVersion": "v1",
        "kind": "Secret",
        "metadata": {"name": t.name, "namespace": t.namespace},
        "type": "Opaque",
        "stringData": {t.key.clone(): token},
    });
    let cmd = Cmd::new("kubectl", vec!["apply".into(), "-f".into(), "-".into()])
        .stdin(manifest.to_string());
    let out = runner.run(&cmd).map_err(|e| {
        anyhow::anyhow!(
            "kubectl failed to start: {}",
            redact(&format!("{e:#}"), token)
        )
    })?;
    if !out.ok() {
        bail!(
            "kubectl could not update Secret {}/{}: {}",
            t.namespace,
            t.name,
            redact(&out.why(), token)
        );
    }
    Ok(())
}

fn role_str(r: RoleArg) -> &'static str {
    match r {
        RoleArg::Admin => "admin",
        RoleArg::ReadOnly => "read-only",
    }
}

fn config_path(given: Option<&Path>) -> Result<PathBuf> {
    given.map(Path::to_path_buf).context(
        "no config file: pass --config FILE (or set FLUXVM_CONFIG). The default is ~/.config/fluxvm/config.toml on a Mac \
         and /etc/fluxvm.toml (when it exists) on Linux",
    )
}

pub fn run(cmd: TokenCommand, config: Option<&Path>) -> Result<()> {
    let restart = || {
        crate::daemon_service::restart_command(
            &crate::studio_publish::runner::SystemRunner,
            cfg!(target_os = "macos"),
        )
    };
    run_with(
        cmd,
        config,
        &RealRunner,
        &restart,
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    )
}

pub fn run_with(
    cmd: TokenCommand,
    config: Option<&Path>,
    runner: &dyn Runner,
    restart: &dyn Fn() -> String,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<()> {
    let path = config_path(config)?;
    let raw = match std::fs::read_to_string(&path) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let mut doc = parse_doc(&raw)?;
    let entries = tokens_of(&doc)?;
    let missing = |name: &str| {
        anyhow::anyhow!(
            "no token named {name} in {} (`fluxctl token list` shows the names)",
            path.display()
        )
    };
    match cmd {
        TokenCommand::List { json } => {
            if json {
                let v: Vec<_> = entries
                    .iter()
                    .map(
                        |e| serde_json::json!({"name": e.name, "role": e.role, "tenant": e.tenant}),
                    )
                    .collect();
                writeln!(out, "{}", serde_json::to_string_pretty(&v)?)?;
            } else if entries.is_empty() {
                writeln!(out, "no tokens (make one with `fluxctl token create NAME`)")?;
            } else {
                for e in &entries {
                    writeln!(
                        out,
                        "{:<24} {:<10} {}",
                        e.name.as_deref().unwrap_or("(unnamed)"),
                        e.role,
                        e.tenant.as_deref().unwrap_or("-")
                    )?;
                }
            }
        }
        TokenCommand::Create {
            name,
            role,
            tenant,
            kube_secret,
        } => {
            if !users::valid_name(&name) {
                bail!("a token name is 1 to 64 letters, digits, '.', '_', '-' or '@'");
            }
            if index_of(&entries, &name).is_some() {
                bail!(
                    "a token named {name} exists; `fluxctl token rotate {name}` replaces its value"
                );
            }
            let kube = kube_secret.as_deref().map(KubeTarget::parse).transpose()?;
            let token = generate()?;
            if !doc.contains_key("auth") {
                doc["auth"] = toml_edit::table();
            }
            if doc["auth"].get("tokens").is_none() {
                doc["auth"]["tokens"] = toml_edit::Item::ArrayOfTables(Default::default());
            }
            let mut t = toml_edit::Table::new();
            t["name"] = toml_edit::value(name.clone());
            t["token"] = toml_edit::value(token.clone());
            t["role"] = toml_edit::value(role_str(role));
            if let Some(tn) = &tenant {
                t["tenant"] = toml_edit::value(tn.clone());
            }
            doc["auth"]["tokens"]
                .as_array_of_tables_mut()
                .context("auth.tokens is not written as [[auth.tokens]] tables; edit it by hand")?
                .push(t);
            write_private_atomic(&path, &doc.to_string())?;
            writeln!(out, "{token}")?;
            out.flush()?;
            writeln!(
                err,
                "Created {} token {name} in {} (mode 0600; the config holds the value in plain text, this daemon has no hashed tokens). The value above is shown once.",
                role_str(role),
                path.display()
            )?;
            finish(err, runner, kube.as_ref(), &token, &restart())?;
        }
        TokenCommand::Rotate {
            name,
            keep_old,
            yes: _,
            kube_secret,
        } => {
            let i = index_of(&entries, &name).ok_or_else(|| missing(&name))?;
            let kube = kube_secret.as_deref().map(KubeTarget::parse).transpose()?;
            let prev_name = format!("{}-previous", entries[i].name.as_deref().unwrap_or(&name));
            if keep_old {
                if !users::valid_name(&prev_name) {
                    bail!(
                        "{prev_name} would be too long for a token name; rotate without --keep-old"
                    );
                }
                if index_of(&entries, &prev_name).is_some() {
                    bail!(
                        "{prev_name} already exists: move its clients and `fluxctl token revoke {prev_name}` first"
                    );
                }
            }
            let token = generate()?;
            let aot = doc["auth"]["tokens"]
                .as_array_of_tables_mut()
                .context("token entry vanished")?;
            let mut old_copy = None;
            if keep_old {
                let src = aot.get(i).context("token entry vanished")?;
                let Some(old) = src.get("token").and_then(|o| o.as_str()) else {
                    bail!("{name} has no token value to keep");
                };
                let mut t = toml_edit::Table::new();
                t["name"] = toml_edit::value(prev_name.clone());
                t["token"] = toml_edit::value(old);
                t["role"] = toml_edit::value(
                    src.get("role")
                        .and_then(|v| v.as_str())
                        .unwrap_or("read-only"),
                );
                if let Some(tn) = src.get("tenant").and_then(|v| v.as_str()) {
                    t["tenant"] = toml_edit::value(tn);
                }
                old_copy = Some(t);
            }
            let tbl = aot.get_mut(i).context("token entry vanished")?;
            let mut v = toml_edit::Value::from(token.clone());
            if let Some(old) = tbl.get("token").and_then(|o| o.as_value()) {
                *v.decor_mut() = old.decor().clone();
            }
            tbl["token"] = toml_edit::Item::Value(v);
            if let Some(t) = old_copy {
                // Insert right after the rotated entry: ArrayOfTables has no insert, so rebuild the tail.
                let aot = doc["auth"]["tokens"]
                    .as_array_of_tables_mut()
                    .context("token entry vanished")?;
                let tail: Vec<toml_edit::Table> = (i + 1..aot.len())
                    .map(|k| aot.get(k).cloned().expect("in range"))
                    .collect();
                while aot.len() > i + 1 {
                    aot.remove(aot.len() - 1);
                }
                aot.push(t);
                for t in tail {
                    aot.push(t);
                }
            }
            write_private_atomic(&path, &doc.to_string())?;
            writeln!(out, "{token}")?;
            out.flush()?;
            if keep_old {
                writeln!(
                    err,
                    "Rotated token {name} in {} (mode 0600). The value above is shown once. The old value stays valid as {prev_name} until you run `fluxctl token revoke {prev_name}` and restart the daemon.",
                    path.display()
                )?;
            } else {
                writeln!(
                    err,
                    "Rotated token {name} in {} (mode 0600). The value above is shown once. The daemon accepts the old value until it restarts and only the new one after (use --keep-old to overlap).",
                    path.display()
                )?;
            }
            finish(err, runner, kube.as_ref(), &token, &restart())?;
        }
        TokenCommand::Revoke { name, yes } => {
            let i = index_of(&entries, &name).ok_or_else(|| missing(&name))?;
            if entries.len() == 1 && !other_credentials(&doc) && !yes {
                bail!(
                    "{name} is the only credential in {}: with none left a daemon on a loopback address treats every caller as an anonymous admin, and one on another address refuses mutating requests. Add another token or a user first, or repeat with --yes",
                    path.display()
                );
            }
            doc["auth"]["tokens"]
                .as_array_of_tables_mut()
                .context("auth.tokens is not written as [[auth.tokens]] tables")?
                .remove(i);
            write_private_atomic(&path, &doc.to_string())?;
            writeln!(
                err,
                "Revoked token {name} from {}. It keeps working until the daemon restarts (tokens are read at start only):\n  {}\nAny Kubernetes Secret or file that held it is untouched: delete it yourself.",
                path.display(),
                restart()
            )?;
        }
    }
    Ok(())
}

/// The shared tail of `create` and `rotate`: the optional Secret, then the restart note.
fn finish(
    err: &mut dyn Write,
    runner: &dyn Runner,
    kube: Option<&KubeTarget>,
    token: &str,
    restart: &str,
) -> Result<()> {
    if let Some(k) = kube {
        update_secret(runner, k, token).map_err(|e| {
            anyhow::anyhow!(
                "the config was written but {e:#}. Fix that and store the value yourself (it was printed once above)"
            )
        })?;
        writeln!(
            err,
            "Updated Secret {}/{} (key {}). Consumers read a Secret at start: roll them (kubectl rollout restart) before restarting the daemon.",
            k.namespace, k.name, k.key
        )?;
    }
    writeln!(
        err,
        "The daemon reads tokens only when it starts: restart it for this to take effect:\n  {restart}"
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kube_kairon::exec::fake::Fake;

    const START: &str = "# daemon config\nlisten = \"127.0.0.1:7788\" # local\n\n[auth]\nrequire = true\n\n# the CI token\n[[auth.tokens]]\nname = \"ci\"\ntoken = \"dummy-old-ci-token\" # keep me\nrole = \"admin\"\ntenant = \"team-a\"\n";

    fn setup(body: &str) -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("fluxvm.toml");
        std::fs::write(&p, body).unwrap();
        (d, p)
    }

    struct Res {
        r: Result<()>,
        out: String,
        err: String,
    }

    fn go(p: &Path, cmd: TokenCommand, fake: &Fake) -> Res {
        let (mut o, mut e) = (Vec::new(), Vec::new());
        let r = run_with(
            cmd,
            Some(p),
            fake,
            &|| "RESTART-CMD".to_string(),
            &mut o,
            &mut e,
        );
        Res {
            r,
            out: String::from_utf8(o).unwrap(),
            err: String::from_utf8(e).unwrap(),
        }
    }

    fn create(name: &str, kube: Option<&str>) -> TokenCommand {
        TokenCommand::Create {
            name: name.into(),
            role: RoleArg::Admin,
            tenant: None,
            kube_secret: kube.map(str::to_string),
        }
    }

    fn mode(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn create_prints_once_stores_in_config_and_keeps_comments() {
        let (_d, p) = setup(START);
        std::fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
        let r = go(&p, create("kairon", None), &Fake::default());
        r.r.unwrap();
        let tok = r.out.trim().to_string();
        assert_eq!(tok.len(), 64);
        assert!(tok.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(!r.err.contains(&tok), "stderr must not repeat the value");
        assert!(r.err.contains("RESTART-CMD") && r.err.contains("only when it starts"));
        let after = std::fs::read_to_string(&p).unwrap();
        assert!(after.contains(&tok));
        assert!(after.starts_with("# daemon config\nlisten = \"127.0.0.1:7788\" # local"));
        assert!(
            after.contains("# the CI token") && after.contains("dummy-old-ci-token\" # keep me")
        );
        assert_eq!(mode(&p), 0o600);
        let l = go(&p, TokenCommand::List { json: false }, &Fake::default());
        assert!(l.out.contains("ci") && l.out.contains("kairon") && !l.out.contains(&tok));
        assert!(!l.out.contains("dummy-old-ci-token"));
    }

    #[test]
    fn create_in_a_missing_config_makes_it_private() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub/fluxvm.toml");
        go(&p, create("a", None), &Fake::default()).r.unwrap();
        assert_eq!(mode(&p), 0o600);
        assert!(
            std::fs::read_to_string(&p)
                .unwrap()
                .contains("[[auth.tokens]]")
        );
    }

    #[test]
    fn create_refuses_duplicates_and_bad_names_without_writing() {
        let (_d, p) = setup(START);
        assert!(go(&p, create("CI", None), &Fake::default()).r.is_err());
        assert!(
            go(&p, create("bad name", None), &Fake::default())
                .r
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(&p).unwrap(), START);
    }

    #[test]
    fn rotate_replaces_the_value_and_keeps_role_tenant_and_comments() {
        let (_d, p) = setup(START);
        let r = go(
            &p,
            TokenCommand::Rotate {
                name: "ci".into(),
                keep_old: false,
                yes: false,
                kube_secret: None,
            },
            &Fake::default(),
        );
        r.r.unwrap();
        let tok = r.out.trim();
        let after = std::fs::read_to_string(&p).unwrap();
        assert!(
            after.contains(&format!("token = \"{tok}\" # keep me")),
            "{after}"
        );
        assert!(!after.contains("dummy-old-ci-token"));
        assert!(after.contains("role = \"admin\"") && after.contains("tenant = \"team-a\""));
        assert!(after.contains("# the CI token"));
        assert!(r.err.contains("--keep-old") && r.err.contains("RESTART-CMD"));
        assert!(!r.err.contains(tok));
        assert_eq!(mode(&p), 0o600);
        assert!(
            go(
                &p,
                TokenCommand::Rotate {
                    name: "nope".into(),
                    keep_old: false,
                    yes: false,
                    kube_secret: None
                },
                &Fake::default()
            )
            .r
            .is_err()
        );
    }

    fn rot(name: &str, keep_old: bool, yes: bool) -> TokenCommand {
        TokenCommand::Rotate {
            name: name.into(),
            keep_old,
            yes,
            kube_secret: None,
        }
    }

    #[test]
    fn rotating_the_only_credential_works_without_yes_and_never_logs_it() {
        let (_d, p) = setup(START);
        let r = go(&p, rot("ci", false, false), &Fake::default());
        r.r.unwrap();
        let tok = r.out.trim();
        assert_eq!(tok.len(), 64);
        assert_eq!(r.out.lines().count(), 1, "stdout is the token alone");
        assert!(!r.err.contains(tok));
        let l = go(&p, TokenCommand::List { json: true }, &Fake::default());
        assert!(l.out.contains("\"ci\"") && !l.out.contains(tok));
        // Still exactly one credential, and --yes is accepted too.
        let r2 = go(&p, rot("ci", false, true), &Fake::default());
        r2.r.unwrap();
        assert_ne!(r2.out.trim(), tok);
        assert_eq!(
            std::fs::read_to_string(&p)
                .unwrap()
                .matches("[[auth.tokens]]")
                .count(),
            1
        );
    }

    #[test]
    fn keep_old_leaves_the_old_value_valid_as_name_previous() {
        let body = format!(
            "{START}\n[[auth.tokens]]\nname = \"zz\"\ntoken = \"dummy-zz\"\nrole = \"read-only\"\n"
        );
        let (_d, p) = setup(&body);
        let r = go(&p, rot("ci", true, false), &Fake::default());
        r.r.unwrap();
        let tok = r.out.trim().to_string();
        let after = std::fs::read_to_string(&p).unwrap();
        assert!(after.contains(&tok) && after.contains("name = \"ci-previous\""));
        assert_eq!(after.matches("dummy-old-ci-token").count(), 1);
        assert!(!r.err.contains(&tok) && !r.err.contains("dummy-old-ci-token"));
        assert!(r.err.contains("ci-previous"));
        let l = go(&p, TokenCommand::List { json: false }, &Fake::default());
        let names: Vec<&str> = l
            .out
            .lines()
            .map(|x| x.split_whitespace().next().unwrap())
            .collect();
        assert_eq!(names, ["ci", "ci-previous", "zz"]);
        assert!(l.out.lines().nth(1).unwrap().contains("admin") && l.out.contains("team-a"));
        assert_eq!(mode(&p), 0o600);
        // A second --keep-old would clobber the first: refused, nothing written.
        assert!(go(&p, rot("ci", true, false), &Fake::default()).r.is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), after);
        // Revoking the old copy ends the overlap.
        go(
            &p,
            TokenCommand::Revoke {
                name: "ci-previous".into(),
                yes: false,
            },
            &Fake::default(),
        )
        .r
        .unwrap();
        assert!(
            !std::fs::read_to_string(&p)
                .unwrap()
                .contains("dummy-old-ci-token")
        );
    }

    #[test]
    fn revoke_removes_one_and_guards_the_last_credential() {
        let (_d, p) = setup(START);
        let e = go(
            &p,
            TokenCommand::Revoke {
                name: "ci".into(),
                yes: false,
            },
            &Fake::default(),
        );
        assert!(e.r.is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), START);
        go(&p, create("second", None), &Fake::default()).r.unwrap();
        let r = go(
            &p,
            TokenCommand::Revoke {
                name: "ci".into(),
                yes: false,
            },
            &Fake::default(),
        );
        r.r.unwrap();
        assert!(r.err.contains("RESTART-CMD"));
        let after = std::fs::read_to_string(&p).unwrap();
        assert!(!after.contains("dummy-old-ci-token") && after.contains("second"));
        go(
            &p,
            TokenCommand::Revoke {
                name: "second".into(),
                yes: true,
            },
            &Fake::default(),
        )
        .r
        .unwrap();
        assert!(
            go(&p, TokenCommand::List { json: true }, &Fake::default())
                .out
                .trim()
                == "[]"
        );
    }

    #[test]
    fn kube_secret_gets_the_value_on_stdin_only() {
        let (_d, p) = setup(START);
        let fake = Fake::default();
        let r = go(
            &p,
            create("kairon", Some("kairon-system/fluxvm-token")),
            &fake,
        );
        r.r.unwrap();
        let tok = r.out.trim();
        let calls = fake.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].args, vec!["apply", "-f", "-"]);
        let stdin = calls[0].stdin.as_deref().unwrap();
        assert!(stdin.contains(tok) && stdin.contains("\"namespace\":\"kairon-system\""));
        assert!(stdin.contains("\"token\""));
        assert!(!calls[0].args.iter().any(|a| a.contains(tok)));
        assert!(!r.err.contains(tok));
        assert!(r.err.contains("rollout restart"));
        // No flag, no kubectl.
        let none = Fake::default();
        go(&p, create("other", None), &none).r.unwrap();
        assert!(none.calls.borrow().is_empty());
    }

    #[test]
    fn kube_failure_is_reported_without_the_value() {
        let (_d, p) = setup(START);
        let fake = Fake::default();
        fake.rules.borrow_mut().push((
            "kubectl".into(),
            crate::kube_kairon::exec::Out {
                code: 1,
                stdout: String::new(),
                stderr: "error: namespace nope not found".into(),
            },
        ));
        let r = go(&p, create("kairon", Some("nope/x:k")), &fake);
        let e = format!("{:#}", r.r.unwrap_err());
        let tok = r.out.trim();
        assert_eq!(tok.len(), 64, "the value was still printed once");
        assert!(e.contains("namespace nope not found") && !e.contains(tok));
        assert!(e.contains("config was written"));
        // kubectl echoing the value is scrubbed.
        assert_eq!(
            redact("bad dummy-tok-123 here", "dummy-tok-123"),
            "bad <redacted> here"
        );
    }

    #[test]
    fn kube_target_parsing() {
        let t = KubeTarget::parse("ns/name").unwrap();
        assert_eq!(
            (t.namespace.as_str(), t.name.as_str(), t.key.as_str()),
            ("ns", "name", "token")
        );
        assert_eq!(KubeTarget::parse("ns/name:api-key").unwrap().key, "api-key");
        for bad in [
            "name", "/n", "ns/", "NS/name", "ns/na me", "ns/n:", "ns/n:a/b",
        ] {
            assert!(KubeTarget::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_parse_error_does_not_quote_the_config() {
        let (_d, p) = setup("[[auth.tokens]]\ntoken = \"dummy-leaky-token\" role = oops\n");
        let e = format!(
            "{:#}",
            go(&p, TokenCommand::List { json: false }, &Fake::default())
                .r
                .unwrap_err()
        );
        assert!(!e.contains("dummy-leaky-token"), "{e}");
    }
}
