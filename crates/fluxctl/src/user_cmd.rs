// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl user add|list|remove|passwd`: the Studio logins in `auth.users_file`.
//!
//! The password is read from a terminal prompt (no echo, asked twice) or, when stdin is not a terminal, from the first
//! line of stdin. It is never an argument or an environment variable, and it is never printed or logged. Only the
//! argon2id hash is written, to a users file with mode 0600 next to the config; the config gets one line
//! (`auth.users_file`) the first time.

use anyhow::{Context, Result, bail};
use clap::{Subcommand, ValueEnum};
use fluxvm_core::config::{AuthUser, Role};
use fluxvm_core::{passwd, users};
use std::io::{BufRead as _, IsTerminal as _};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, ValueEnum)]
pub enum RoleArg {
    Admin,
    ReadOnly,
}

impl From<RoleArg> for Role {
    fn from(r: RoleArg) -> Role {
        match r {
            RoleArg::Admin => Role::Admin,
            RoleArg::ReadOnly => Role::ReadOnly,
        }
    }
}

#[derive(Subcommand)]
pub enum UserCommand {
    /// Add a Studio login. The password comes from a hidden prompt (asked twice), or from the first line of stdin when
    /// stdin is not a terminal. It is never taken from an argument or an environment variable.
    Add {
        name: String,
        /// admin can change things; read-only can only look (same meaning as for `[[auth.tokens]]`).
        #[arg(long, value_enum, default_value = "read-only")]
        role: RoleArg,
        /// Tenant the user is confined to, like `tenant` on a token.
        #[arg(long)]
        tenant: Option<String>,
    },
    /// List users (names, roles and tenants; never hashes).
    List {
        #[arg(long)]
        json: bool,
    },
    /// Remove a user. Their open sessions end within seconds, with no restart.
    Remove { name: String },
    /// Set a new password (same prompt or stdin rules as `add`). The user's open sessions end.
    Passwd { name: String },
}

/// Where the config is, for commands that edit it.
fn config_path(given: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = given {
        return Ok(p.to_path_buf());
    }
    crate::default_config::for_editing(None).context(
        "no config file: pass --config FILE (or set FLUXVM_CONFIG); `fluxctl user` keeps the users file next to it. \
         The default is ~/.config/fluxvm/config.toml on a Mac and /etc/fluxvm.toml (when it exists) on Linux",
    )
}

pub struct Target {
    config: PathBuf,
    users_file: PathBuf,
    configured: bool,
    inline: Vec<AuthUser>,
    listen: String,
}

fn target(given: Option<&Path>) -> Result<Target> {
    let config = config_path(given)?;
    let raw = match std::fs::read_to_string(&config) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", config.display())),
    };
    let doc: toml::Table = raw
        .parse()
        .with_context(|| format!("parsing {}", config.display()))?;
    let auth = doc.get("auth").and_then(|a| a.as_table());
    let dir = config
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let (users_file, configured) = match auth
        .and_then(|a| a.get("users_file"))
        .and_then(|v| v.as_str())
    {
        Some(f) => (
            if Path::new(f).is_relative() {
                dir.join(f)
            } else {
                PathBuf::from(f)
            },
            true,
        ),
        None => (dir.join("fluxvm-users.toml"), false),
    };
    let inline: Vec<AuthUser> = match auth.and_then(|a| a.get("users")) {
        Some(v) => v.clone().try_into().context("reading [[auth.users]]")?,
        None => Vec::new(),
    };
    let listen = doc
        .get("listen")
        .and_then(|v| v.as_str())
        .unwrap_or("127.0.0.1:7788")
        .to_string();
    Ok(Target {
        config,
        users_file,
        configured,
        inline,
        listen,
    })
}

/// Adds `auth.users_file` to the config (comments and layout kept).
fn point_config_at(t: &Target) -> Result<()> {
    let raw = std::fs::read_to_string(&t.config).unwrap_or_default();
    let mut doc: toml_edit::DocumentMut = raw.parse().context("parsing the config")?;
    let creating = !t.config.exists();
    if creating && let Some(dir) = t.config.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    if !doc.contains_key("auth") {
        doc["auth"] = toml_edit::table();
    }
    doc["auth"]["users_file"] = toml_edit::value(t.users_file.display().to_string());
    std::fs::write(&t.config, doc.to_string())
        .with_context(|| format!("writing {}", t.config.display()))?;
    if creating {
        // A new config may later hold tokens: owner only, like the users file.
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&t.config, std::fs::Permissions::from_mode(0o600))
            .with_context(|| format!("securing {}", t.config.display()))?;
    }
    Ok(())
}

/// A password from the terminal (twice, hidden) or the first line of stdin.
pub fn read_password(confirm: bool) -> Result<String> {
    let pw = if std::io::stdin().is_terminal() {
        let a = rpassword::prompt_password("Password: ")?;
        if confirm {
            let b = rpassword::prompt_password("Password again: ")?;
            if a != b {
                bail!("the two passwords differ");
            }
        }
        a
    } else {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        line.trim_end_matches(['\n', '\r']).to_string()
    };
    check_password(&pw)?;
    Ok(pw)
}

pub(crate) fn check_password(pw: &str) -> Result<()> {
    if pw.chars().count() < passwd::MIN_PASSWORD_LEN {
        bail!(
            "the password must be at least {} characters",
            passwd::MIN_PASSWORD_LEN
        );
    }
    if pw.len() > passwd::MAX_PASSWORD_LEN {
        bail!(
            "the password is longer than {} bytes",
            passwd::MAX_PASSWORD_LEN
        );
    }
    Ok(())
}

/// What to tell the operator after `user add`: nothing about the password, and where to sign in.
///
/// `restart` is the exact command that restarts the daemon on this platform. It is shown when the daemon cannot have
/// picked the login up yet: `auth.users_file` was just added to the config (the daemon reads its config, and whether
/// sign-in is on, only when it starts), or this is the very first user (a daemon that started with none treats a loopback
/// caller as an anonymous admin until it restarts). Later users and password changes need no restart.
pub fn next_steps(name: &str, role: Role, t: &Target, first_user: bool, restart: &str) -> String {
    let url = if fluxvm_core::config::is_loopback_listen(&t.listen) {
        format!("http://{}/console/", t.listen)
    } else {
        "https://<your-host>/console/".to_string()
    };
    let kind = if matches!(role, Role::Admin) {
        "admin"
    } else {
        "read-only"
    };
    if !t.configured {
        format!(
            "Created {kind} user {name} and added auth.users_file to {}. A running daemon has not read that yet: restart it once to turn sign-in on, then sign in at {url}\n  {restart}\nUntil it restarts, a loopback caller may still be an anonymous admin.",
            t.config.display(),
        )
    } else if first_user {
        format!(
            "Created {kind} user {name}, the first login. If the daemon was already running before this, restart it once so it requires sign-in (until then a loopback caller may still be an anonymous admin), then sign in at {url}\n  {restart}\nAfter that the daemon re-reads {} when it changes, so more users need no restart.",
            t.users_file.display(),
        )
    } else {
        format!(
            "Created {kind} user {name}. The daemon re-reads {} when it changes, so no restart is needed. Sign in at {url}",
            t.users_file.display(),
        )
    }
}

pub fn run(cmd: UserCommand, config: Option<&Path>) -> Result<()> {
    run_with(cmd, config, &mut read_password, &|| {
        crate::daemon_service::restart_command(
            &crate::studio_publish::runner::SystemRunner,
            cfg!(target_os = "macos"),
        )
    })
}

pub fn run_with(
    cmd: UserCommand,
    config: Option<&Path>,
    password: &mut dyn FnMut(bool) -> Result<String>,
    restart: &dyn Fn() -> String,
) -> Result<()> {
    let t = target(config)?;
    let mut file_users = users::load(&t.users_file)?;
    match cmd {
        UserCommand::List { json } => {
            let rows: Vec<(String, Role, Option<String>, &str)> = file_users
                .iter()
                .map(|u| (u.name.clone(), u.role, u.tenant.clone(), "users file"))
                .chain(
                    t.inline
                        .iter()
                        .map(|u| (u.name.clone(), u.role, u.tenant.clone(), "config")),
                )
                .collect();
            let role = |r: Role| {
                if r == Role::Admin {
                    "admin"
                } else {
                    "read-only"
                }
            };
            if json {
                let v: Vec<_> = rows
                    .iter()
                    .map(|(n, r, tn, src)| serde_json::json!({"name": n, "role": role(*r), "tenant": tn, "source": src}))
                    .collect();
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else if rows.is_empty() {
                println!("no users (add one with `fluxctl user add NAME`)");
            } else {
                for (n, r, tn, src) in rows {
                    println!(
                        "{n:<24} {:<10} {:<16} {src}",
                        role(r),
                        tn.as_deref().unwrap_or("-")
                    );
                }
            }
        }
        UserCommand::Add { name, role, tenant } => {
            if !users::valid_name(&name) {
                bail!("a user name is 1 to 64 letters, digits, '.', '_', '-' or '@'");
            }
            if file_users
                .iter()
                .chain(&t.inline)
                .any(|u| u.name.eq_ignore_ascii_case(&name))
            {
                bail!(
                    "{name} already exists; use `fluxctl user passwd {name}` to change the password"
                );
            }
            let pw = password(true)?;
            check_password(&pw)?;
            let hash = passwd::hash_password(&pw)?;
            file_users.push(AuthUser {
                name: name.clone(),
                role: role.into(),
                password_hash: hash,
                tenant,
            });
            if let Some(dir) = t.users_file.parent().filter(|d| !d.as_os_str().is_empty()) {
                std::fs::create_dir_all(dir)
                    .with_context(|| format!("creating {}", dir.display()))?;
            }
            users::save(&t.users_file, &file_users)?;
            if !t.configured
                && let Err(e) = point_config_at(&t)
            {
                eprintln!(
                    "user saved to {}, but the config could not be updated ({e:#}). Add this to it:\n[auth]\nusers_file = \"{}\"",
                    t.users_file.display(),
                    t.users_file.display()
                );
            }
            let first_user = file_users.len() == 1 && t.inline.is_empty();
            let restart = if !t.configured || first_user {
                restart()
            } else {
                String::new()
            };
            println!(
                "{}",
                next_steps(&name, role.into(), &t, first_user, &restart)
            );
        }
        UserCommand::Remove { name } => {
            let before = file_users.len();
            file_users.retain(|u| !u.name.eq_ignore_ascii_case(&name));
            if file_users.len() == before {
                if t.inline.iter().any(|u| u.name.eq_ignore_ascii_case(&name)) {
                    bail!(
                        "{name} is defined inline as [[auth.users]] in {}; remove that entry there",
                        t.config.display()
                    );
                }
                bail!("no user named {name}");
            }
            users::save(&t.users_file, &file_users)?;
            println!("removed {name}");
        }
        UserCommand::Passwd { name } => {
            let Some(u) = file_users
                .iter_mut()
                .find(|u| u.name.eq_ignore_ascii_case(&name))
            else {
                if t.inline.iter().any(|u| u.name.eq_ignore_ascii_case(&name)) {
                    bail!(
                        "{name} is defined inline as [[auth.users]] in {}; replace its password_hash there",
                        t.config.display()
                    );
                }
                bail!("no user named {name}");
            };
            let pw = password(true)?;
            check_password(&pw)?;
            u.password_hash = passwd::hash_password(&pw)?;
            users::save(&t.users_file, &file_users)?;
            println!("password changed for {name}; their open sessions end");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("fluxvm.toml");
        std::fs::write(&p, "# my config\nlisten = \"127.0.0.1:7788\"\n").unwrap();
        (d, p)
    }

    fn run_t(
        cmd: UserCommand,
        config: Option<&Path>,
        pw: &mut dyn FnMut(bool) -> Result<String>,
    ) -> Result<()> {
        run_with(cmd, config, pw, &|| "RESTART-CMD".into())
    }

    #[test]
    fn add_writes_hash_only_points_config_and_keeps_comments() {
        let (d, p) = cfg();
        run_t(
            UserCommand::Add {
                name: "alice".into(),
                role: RoleArg::Admin,
                tenant: None,
            },
            Some(&p),
            &mut |_| Ok("a perfectly fine password".into()),
        )
        .unwrap();
        let f = d.path().join("fluxvm-users.toml");
        let got = users::load(&f).unwrap();
        assert_eq!(got.len(), 1);
        assert!(passwd::verify_password(
            &got[0].password_hash,
            "a perfectly fine password"
        ));
        let raw = std::fs::read_to_string(&f).unwrap();
        assert!(!raw.contains("perfectly fine"));
        let conf = std::fs::read_to_string(&p).unwrap();
        assert!(
            conf.contains("# my config") && conf.contains("users_file"),
            "{conf}"
        );
        // duplicate, then passwd, then remove
        assert!(
            run_t(
                UserCommand::Add {
                    name: "ALICE".into(),
                    role: RoleArg::ReadOnly,
                    tenant: None
                },
                Some(&p),
                &mut |_| Ok("another good password".into())
            )
            .is_err()
        );
        run_t(
            UserCommand::Passwd {
                name: "alice".into(),
            },
            Some(&p),
            &mut |_| Ok("a brand new password!".into()),
        )
        .unwrap();
        let got = users::load(&f).unwrap();
        assert!(passwd::verify_password(
            &got[0].password_hash,
            "a brand new password!"
        ));
        run_t(
            UserCommand::Remove {
                name: "alice".into(),
            },
            Some(&p),
            &mut |_| unreachable!(),
        )
        .unwrap();
        assert!(users::load(&f).unwrap().is_empty());
        assert!(
            run_t(
                UserCommand::Remove {
                    name: "alice".into()
                },
                Some(&p),
                &mut |_| unreachable!()
            )
            .is_err()
        );
    }

    #[test]
    fn next_steps_say_where_to_sign_in_and_never_mention_a_password() {
        let t = |listen: &str| Target {
            config: "/etc/fluxvm.toml".into(),
            users_file: "/etc/fluxvm-users.toml".into(),
            configured: true,
            inline: vec![],
            listen: listen.into(),
        };
        let a = next_steps("alice", Role::Admin, &t("127.0.0.1:7788"), false, "");
        assert_eq!(
            a,
            "Created admin user alice. The daemon re-reads /etc/fluxvm-users.toml when it changes, so no restart is needed. Sign in at http://127.0.0.1:7788/console/"
        );
        let b = next_steps("bob", Role::ReadOnly, &t("10.0.0.5:7788"), false, "");
        assert!(
            b.starts_with("Created read-only user bob.")
                && b.ends_with("https://<your-host>/console/"),
            "{b}"
        );
        assert!(!a.to_lowercase().contains("password"));
    }

    #[test]
    fn short_passwords_and_bad_names_are_refused() {
        assert!(check_password("short").is_err());
        assert!(check_password("long enough, yes").is_ok());
        let (_d, p) = cfg();
        assert!(
            run_t(
                UserCommand::Add {
                    name: "a b".into(),
                    role: RoleArg::Admin,
                    tenant: None
                },
                Some(&p),
                &mut |_| Ok("x".repeat(20))
            )
            .is_err()
        );
    }

    #[test]
    fn a_newly_added_users_file_says_restart_with_the_exact_command() {
        let t = Target {
            config: "/h/.config/fluxvm/config.toml".into(),
            users_file: "/h/.config/fluxvm/fluxvm-users.toml".into(),
            configured: false,
            inline: vec![],
            listen: "127.0.0.1:7788".into(),
        };
        let m = next_steps(
            "alice",
            Role::Admin,
            &t,
            true,
            "launchctl kickstart -k gui/501/dev.zyvor.fluxvm",
        );
        assert!(
            m.contains("added auth.users_file to /h/.config/fluxvm/config.toml")
                && m.contains("restart it once to turn sign-in on")
                && m.contains("\n  launchctl kickstart -k gui/501/dev.zyvor.fluxvm\n")
                && m.contains("anonymous admin")
                && !m.contains("no restart is needed"),
            "{m}"
        );
    }

    #[test]
    fn the_first_login_in_an_already_named_users_file_still_asks_for_one_restart() {
        let t = Target {
            config: "/etc/fluxvm.toml".into(),
            users_file: "/etc/fluxvm-users.toml".into(),
            configured: true,
            inline: vec![],
            listen: "127.0.0.1:7788".into(),
        };
        let m = next_steps("a", Role::Admin, &t, true, "sudo systemctl restart fluxvm");
        assert!(
            m.contains("the first login")
                && m.contains("sudo systemctl restart fluxvm")
                && m.contains("more users need no restart"),
            "{m}"
        );
    }

    #[test]
    fn the_restart_command_is_looked_up_only_for_the_first_user_or_a_new_users_file() {
        let (_d, p) = cfg();
        let asked = std::cell::Cell::new(0);
        let go = |name: &str| {
            run_with(
                UserCommand::Add {
                    name: name.into(),
                    role: RoleArg::Admin,
                    tenant: None,
                },
                Some(&p),
                &mut |_| Ok("a perfectly fine password".into()),
                &|| {
                    asked.set(asked.get() + 1);
                    "R".into()
                },
            )
            .unwrap()
        };
        go("alice");
        assert_eq!(asked.get(), 1, "users_file newly added");
        go("bob");
        assert_eq!(asked.get(), 1, "a second user needs no restart");
    }

    #[test]
    fn a_missing_default_config_is_created_private_with_its_folder() {
        use std::os::unix::fs::PermissionsExt as _;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join(".config/fluxvm/config.toml");
        run_t(
            UserCommand::Add {
                name: "alice".into(),
                role: RoleArg::Admin,
                tenant: None,
            },
            Some(&p),
            &mut |_| Ok("a perfectly fine password".into()),
        )
        .unwrap();
        let conf = std::fs::read_to_string(&p).unwrap();
        assert!(conf.contains("users_file"), "{conf}");
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(d.path().join(".config/fluxvm/fluxvm-users.toml").exists());
    }
}
