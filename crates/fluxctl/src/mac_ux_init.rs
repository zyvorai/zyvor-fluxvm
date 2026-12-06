// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-1.0

//! `fluxctl mac-fleet init`: write the inventory file (`fleet.yaml`) that `mac-fleet apply` converges, from hosts given on the
//! command line, from `~/.ssh/config`, or by asking (on a terminal only). The result is read back through the real inventory
//! parser before it is written, so a generated file is always one `apply` accepts. It holds no secret: the join token is only
//! ever a path.

use crate::mac_fleet_inv::Inventory;
use crate::mac_fleet_ssh::{Target, sanitize_name, valid_host};
use crate::mac_ux_base::Ask;
use anyhow::{Context, Result, bail};
use serde_yaml::{Mapping, Value};
use std::io::Write;
use std::path::PathBuf;

#[derive(clap::Args, Debug, Clone, Default)]
pub struct InitArgs {
    /// Macs as `[user@]host[:port]`. Without any (and no --from-ssh-config) a terminal is asked.
    pub hosts: Vec<String>,
    /// Take the Macs from ~/.ssh/config: every `Host` block that is not a wildcard (narrow it with --match).
    #[arg(long)]
    pub from_ssh_config: bool,
    /// The ssh config to read.
    #[arg(long, value_name = "FILE", requires = "from_ssh_config")]
    pub ssh_config: Option<PathBuf>,
    /// Only ssh-config hosts whose alias matches this glob (`mini-*`). Repeatable.
    #[arg(long = "match", value_name = "GLOB", requires = "from_ssh_config")]
    pub pattern: Vec<String>,
    /// Where to write the inventory.
    #[arg(long, default_value = "fleet.yaml", value_name = "FILE")]
    pub output: PathBuf,
    /// Print the inventory instead of writing a file.
    #[arg(long)]
    pub stdout: bool,
    /// Overwrite an existing file.
    #[arg(long)]
    pub force: bool,
    /// Default ssh user of the Macs.
    #[arg(long)]
    pub user: Option<String>,
    /// The fleet registry (`fluxvm-agent central`) to enroll into. Without it the Macs are installed, not enrolled.
    #[arg(long, value_name = "URL")]
    pub central: Option<String>,
    /// A file on this machine with the join token (a path only; the token itself never goes in the inventory).
    #[arg(long, value_name = "FILE")]
    pub token_file: Option<PathBuf>,
    /// Prepare a k3s guest on every Mac.
    #[arg(long)]
    pub k3s: bool,
    /// Pin the FluxVM release (default: the version of this fluxctl).
    #[arg(long, value_name = "VERSION")]
    pub release: Option<String>,
    /// Do not ask: use the flags and defaults.
    #[arg(short = 'y', long)]
    pub yes: bool,
}

/// One `Host` of an ssh config.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SshHost {
    pub alias: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity: Option<String>,
}

/// The concrete hosts of an ssh config: wildcard and negated patterns, `Match` blocks and the defaults before the first `Host`
/// are skipped. A line is `Keyword value` or `Keyword=value`, keywords in any case.
pub fn parse_ssh_config(text: &str) -> Vec<SshHost> {
    let mut out: Vec<SshHost> = vec![];
    let mut current: Vec<usize> = vec![];
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let (key, val) = match line.split_once(|c: char| c.is_whitespace() || c == '=') {
            Some((k, v)) => (
                k.to_ascii_lowercase(),
                v.trim_start_matches(['=', ' ', '\t']).trim(),
            ),
            None => continue,
        };
        match key.as_str() {
            "host" => {
                current.clear();
                for p in val.split_whitespace() {
                    if p.contains(['*', '?', '!']) {
                        continue;
                    }
                    out.push(SshHost {
                        alias: p.trim_matches('"').to_owned(),
                        ..SshHost::default()
                    });
                    current.push(out.len() - 1);
                }
            }
            "match" => current.clear(),
            "hostname" => current
                .iter()
                .for_each(|&i| out[i].hostname = Some(val.trim_matches('"').to_owned())),
            "user" => current
                .iter()
                .for_each(|&i| out[i].user = Some(val.to_owned())),
            "port" => {
                if let Ok(p) = val.parse::<u16>() {
                    current.iter().for_each(|&i| out[i].port = Some(p));
                }
            }
            "identityfile" => current.iter().for_each(|&i| {
                if out[i].identity.is_none() {
                    out[i].identity = Some(val.trim_matches('"').to_owned());
                }
            }),
            _ => {}
        }
    }
    out
}

/// `*` and `?` globbing of an alias.
pub fn glob(pattern: &str, s: &str) -> bool {
    let (p, s): (Vec<char>, Vec<char>) = (pattern.chars().collect(), s.chars().collect());
    fn go(p: &[char], s: &[char]) -> bool {
        match p.split_first() {
            None => s.is_empty(),
            Some(('*', rest)) => (0..=s.len()).any(|i| go(rest, &s[i..])),
            Some(('?', rest)) => !s.is_empty() && go(rest, &s[1..]),
            Some((c, rest)) => s.first() == Some(c) && go(rest, &s[1..]),
        }
    }
    go(&p, &s)
}

/// One Mac as the inventory will list it.
#[derive(Debug, Clone, PartialEq, Default)]
struct Entry {
    name: Option<String>,
    host: String,
    user: Option<String>,
    port: Option<u16>,
    identity: Option<String>,
}

fn entry_from_cli(h: &str) -> Result<Entry> {
    let t = Target::parse(h)?;
    Ok(Entry {
        host: t.host,
        user: t.user,
        port: t.port,
        ..Entry::default()
    })
}

fn entry_from_ssh(h: &SshHost) -> Option<Entry> {
    let host = h.hostname.clone().unwrap_or_else(|| h.alias.clone());
    if !valid_host(&host) {
        return None;
    }
    let by_host = Target::parse(&host).ok()?.name;
    let alias = sanitize_name(&h.alias);
    Some(Entry {
        name: (alias != by_host && !alias.is_empty()).then_some(alias),
        host,
        user: h.user.clone(),
        port: h.port,
        identity: h.identity.clone(),
    })
}

/// Builds, validates and returns the inventory text, asking (when `ask` is interactive and `--yes` is not given) for what the flags
/// did not say. Progress goes to `w`.
pub fn build(
    a: &InitArgs,
    ask: &dyn Ask,
    ssh_config: Option<&str>,
    w: &mut dyn Write,
) -> Result<String> {
    let interactive = ask.interactive() && !a.yes;
    let mut entries: Vec<Entry> = vec![];
    for h in &a.hosts {
        entries.push(entry_from_cli(h)?);
    }
    if a.from_ssh_config {
        let text = ssh_config.context("no ssh config to read (use --ssh-config FILE)")?;
        let mut skipped = vec![];
        for h in parse_ssh_config(text) {
            if !a.pattern.is_empty() && !a.pattern.iter().any(|p| glob(p, &h.alias)) {
                continue;
            }
            match entry_from_ssh(&h) {
                Some(e) => {
                    if interactive
                        && !ask.confirm(&format!("Include {} ({})?", h.alias, e.host), true)
                    {
                        continue;
                    }
                    entries.push(e);
                }
                None => skipped.push(h.alias),
            }
        }
        if !skipped.is_empty() {
            let _ = writeln!(
                w,
                "skipped (not a usable host name): {}",
                skipped.join(", ")
            );
        }
    }
    if entries.is_empty() && interactive {
        let line = ask.input(
            "Macs to manage, as user@host (separate with spaces or commas)",
            "",
        );
        for h in line.split([' ', ',']).filter(|s| !s.is_empty()) {
            entries.push(entry_from_cli(h)?);
        }
    }
    if entries.is_empty() {
        bail!(
            "no Macs given: pass them (`fluxctl mac-fleet init admin@mini-1.local admin@mini-2.local`), use --from-ssh-config, or run on a terminal to be asked"
        );
    }

    let mut user = a.user.clone();
    if user.is_none() {
        let users: std::collections::BTreeSet<_> = entries.iter().map(|e| e.user.clone()).collect();
        if users.len() == 1 {
            user = users.into_iter().next().flatten();
        } else if interactive {
            let u = ask.input(
                "Default ssh user of the Macs",
                &std::env::var("USER").unwrap_or_default(),
            );
            user = (!u.is_empty()).then_some(u);
        }
    }
    let mut central = a.central.clone();
    if central.is_none() && interactive {
        let c = ask.input(
            "Fleet registry URL to enroll into (empty: install only, no enrolment)",
            "",
        );
        central = (!c.is_empty()).then_some(c);
    }
    let mut token_file = a.token_file.clone();
    if central.is_some() && token_file.is_none() {
        token_file = Some(PathBuf::from(if interactive {
            ask.input(
                "File with the join token (a path; never the token itself)",
                "~/join.token",
            )
        } else {
            "~/join.token".to_owned()
        }));
    }
    let k3s = a.k3s || (interactive && ask.confirm("Prepare a k3s guest on every Mac?", false));

    let mut m = Mapping::new();
    let s = |v: &str| Value::String(v.to_owned());
    if let Some(r) = &a.release {
        m.insert(s("version"), s(r));
    }
    if let Some(c) = &central {
        m.insert(s("central"), s(c));
    }
    if let Some(t) = &token_file {
        m.insert(s("token_file"), s(&t.display().to_string()));
    }
    if let Some(u) = &user {
        m.insert(s("user"), s(u));
    }
    let hosts: Vec<Value> = entries
        .iter()
        .map(|e| {
            let mut h = Mapping::new();
            h.insert(s("host"), s(&e.host));
            if let Some(n) = &e.name {
                h.insert(s("name"), s(n));
            }
            if e.user.is_some() && e.user != user {
                h.insert(s("user"), s(e.user.as_deref().unwrap_or_default()));
            }
            if let Some(p) = e.port {
                h.insert(s("port"), Value::Number(p.into()));
            }
            if let Some(i) = &e.identity {
                h.insert(s("identity"), s(i));
            }
            if k3s {
                h.insert(s("k3s"), Value::Bool(true));
            }
            Value::Mapping(h)
        })
        .collect();
    m.insert(s("hosts"), Value::Sequence(hosts));
    let body = serde_yaml::to_string(&Value::Mapping(m))?;
    let text = format!(
        "# Mac fleet inventory, made by `fluxctl mac-fleet init`. It holds no secret: token_file is a path.\n# Read the ssh commands first: fluxctl mac-fleet apply {} --dry-run\n{body}",
        "fleet"
    );
    Inventory::parse(&text).context(
        "the generated inventory does not validate (this is a bug; the hosts above are the input)",
    )?;
    Ok(text)
}

pub fn run(a: &InitArgs, ask: &dyn Ask) -> Result<()> {
    let cfg = a.from_ssh_config.then(|| {
        let p = a
            .ssh_config
            .clone()
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".ssh/config")));
        p.and_then(|p| std::fs::read_to_string(p).ok())
    });
    let mut err = std::io::stderr();
    let text = build(a, ask, cfg.flatten().as_deref(), &mut err)?;
    if a.stdout {
        print!("{text}");
        return Ok(());
    }
    write_inventory(a, &text)?;
    let file = a.output.display();
    println!("wrote {file} ({} hosts)", text.matches("- host:").count());
    println!("\nNext:");
    println!(
        "  fluxctl mac-fleet doctor -f {file}              check each Mac over ssh (read-only)"
    );
    println!(
        "  fluxctl mac-fleet apply {file} --dry-run        read every ssh command, send nothing"
    );
    println!(
        "  fluxctl mac-fleet apply {file}                  converge, then print the status table"
    );
    println!(
        "  (a Mac whose host key is not in known_hosts is refused: `fluxctl explain MAC_SSH_HOSTKEY_UNKNOWN`)"
    );
    Ok(())
}

fn write_inventory(a: &InitArgs, text: &str) -> Result<()> {
    if a.output.exists() && !a.force {
        bail!(
            "{} already exists: choose another file with --output, print with --stdout, or pass --force to replace it",
            a.output.display()
        );
    }
    std::fs::write(&a.output, text).with_context(|| format!("writing {}", a.output.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mac_ux_base::fake::FakeAsk;

    const CONFIG: &str = "
# my macs
Host *
    ServerAliveInterval 30
Host mini-1
    HostName 10.0.0.11
    User admin
    IdentityFile ~/.ssh/fleet_ed25519
Host mini-2
    HostName 10.0.0.12
    User admin
Host Studio
    HostName=studio.local
    User ops
    Port 2222
Host github.com
    User git
Host bad*
    HostName x
Match host foo
    User nobody
";

    fn args(f: impl FnOnce(&mut InitArgs)) -> InitArgs {
        let mut a = InitArgs::default();
        f(&mut a);
        a
    }

    #[test]
    fn ssh_config_is_read_without_wildcards() {
        let h = parse_ssh_config(CONFIG);
        let aliases: Vec<_> = h.iter().map(|h| h.alias.as_str()).collect();
        assert_eq!(aliases, ["mini-1", "mini-2", "Studio", "github.com"]);
        let studio = h.iter().find(|h| h.alias == "Studio").unwrap();
        assert_eq!(
            (
                studio.hostname.as_deref(),
                studio.user.as_deref(),
                studio.port
            ),
            (Some("studio.local"), Some("ops"), Some(2222))
        );
        assert!(
            parse_ssh_config("Host a\n  Port banana\n")[0]
                .port
                .is_none()
        );
    }

    #[test]
    fn globs_match_aliases() {
        assert!(glob("mini-*", "mini-12") && glob("m?ni-1", "mini-1") && glob("*", "x"));
        assert!(!glob("mini-*", "studio") && !glob("mini", "mini-1"));
    }

    #[test]
    fn hosts_on_the_command_line_become_a_valid_inventory() {
        let a = args(|a| {
            a.hosts = vec![
                "admin@mini-1.local".into(),
                "admin@mini-2.local:2222".into(),
            ];
            a.central = Some("https://fleet.example:7790".into());
            a.k3s = true;
            a.yes = true;
        });
        let mut w = vec![];
        let t = build(&a, &FakeAsk::new(false, &[]), None, &mut w).unwrap();
        let inv = Inventory::parse(&t).unwrap();
        let tg = inv.targets().unwrap();
        assert_eq!(tg.len(), 2);
        assert_eq!(
            inv.user.as_deref(),
            Some("admin"),
            "common user is hoisted: {t}"
        );
        assert_eq!(tg[1].port, Some(2222));
        assert!(tg.iter().all(|t| t.k3s));
        assert_eq!(inv.token_file, Some("~/join.token".into()));
        assert_eq!(inv.central.as_deref(), Some("https://fleet.example:7790"));
        assert!(!t.contains("fvjt_"), "no token in the file");
    }

    #[test]
    fn ssh_config_hosts_can_be_filtered_and_keep_user_port_and_key() {
        let a = args(|a| {
            a.from_ssh_config = true;
            a.pattern = vec!["Studio".into(), "mini-1".into()];
            a.yes = true;
        });
        let mut w = vec![];
        let t = build(&a, &FakeAsk::new(false, &[]), Some(CONFIG), &mut w).unwrap();
        let tg = Inventory::parse(&t).unwrap().targets().unwrap();
        let studio = tg.iter().find(|t| t.host == "studio.local").unwrap();
        assert_eq!(
            (studio.name.as_str(), studio.user.as_deref(), studio.port),
            ("studio", Some("ops"), Some(2222))
        );
        let mini = tg.iter().find(|t| t.host == "10.0.0.11").unwrap();
        assert_eq!(mini.name, "mini-1", "{t}");
        assert!(mini.identity.is_some());
        assert_eq!(tg.len(), 2);
    }

    #[test]
    fn a_terminal_is_asked_for_what_is_missing() {
        let ask = FakeAsk::new(
            true,
            &[
                "admin@mini-1.local admin@mini-2.local",
                "https://f:7790",
                "",
                "y",
            ],
        );
        let a = args(|_| {});
        let mut w = vec![];
        let t = build(&a, &ask, None, &mut w).unwrap();
        let inv = Inventory::parse(&t).unwrap();
        assert_eq!(inv.hosts.len(), 2);
        assert!(inv.hosts.iter().all(|h| h.k3s), "{t}");
        assert_eq!(inv.central.as_deref(), Some("https://f:7790"));
        assert_eq!(ask.asked.lock().unwrap().len(), 4);
    }

    #[test]
    fn without_hosts_and_without_a_terminal_it_says_what_to_pass() {
        let mut w = vec![];
        let e = build(
            &args(|a| a.yes = true),
            &FakeAsk::new(true, &[]),
            None,
            &mut w,
        )
        .unwrap_err();
        assert!(
            e.to_string().contains("mac-fleet init admin@mini-1.local"),
            "{e}"
        );
        let e = build(&args(|_| {}), &FakeAsk::new(false, &[]), None, &mut w).unwrap_err();
        assert!(e.to_string().contains("--from-ssh-config"), "{e}");
    }

    #[test]
    fn bad_hosts_are_refused_and_existing_files_are_kept() {
        let mut w = vec![];
        let a = args(|a| {
            a.hosts = vec!["-oProxyCommand=x".into()];
            a.yes = true;
        });
        assert!(build(&a, &FakeAsk::new(false, &[]), None, &mut w).is_err());
        let d = tempfile::tempdir().unwrap();
        let out = d.path().join("fleet.yaml");
        std::fs::write(&out, "keep me").unwrap();
        let a = args(|a| a.output = out.clone());
        assert!(
            write_inventory(&a, "new")
                .unwrap_err()
                .to_string()
                .contains("--force")
        );
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "keep me");
        let a = args(|a| {
            a.output = out.clone();
            a.force = true;
        });
        write_inventory(&a, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&out).unwrap(), "new");
    }
}
