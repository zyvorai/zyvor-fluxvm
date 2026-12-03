// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl kube resolver install|remove|status`: make `<svc>.<ns>.svc.cluster.local` resolve from the Mac.
//!
//! macOS reads one file per domain from `/etc/resolver/` (`man 5 resolver`): `nameserver IP`, optional `port N`.
//! The cluster's CoreDNS (the `kube-dns` Service ClusterIP, usually 10.43.0.10) is reachable once `kube route` has
//! the Service network routed. `install` and `remove` print their plan and change nothing without `--yes`; with it they
//! run the sudo commands shown. A file fluxctl did not write is never overwritten or removed. Planning is pure: it
//! takes [`Facts`] and returns [`Step`]s; the commands at the bottom gather the facts and run the steps.
//!
//! Test with `dscacheutil -q host -a name ...`: `dig` and `nslookup` bypass /etc/resolver and prove nothing.

use crate::gateway::kube::{KubeRun, SystemKubectl};
use crate::kube_host::{self, KubeOptions};
use crate::kube_route;
use crate::run::VmApi;
use anyhow::{Context, Result, bail};
use clap::Args;
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

pub const MARKER: &str = "# managed by fluxctl";
pub const RESOLVER_DIR: &str = "/etc/resolver";

/// Domains we install a resolver file for.
pub fn domains() -> [&'static str; 2] {
    ["cluster.local", "svc.cluster.local"]
}

/// Read at runtime, never assumed.
const KUBE_DNS_LOOKUP: [&str; 7] = [
    "-n",
    "kube-system",
    "get",
    "svc",
    "kube-dns",
    "-o",
    "jsonpath={.spec.clusterIP}",
];

/// Only `[a-z0-9.-]`, labels non-empty, no leading/trailing `-` or `.`: nothing that can escape /etc/resolver.
pub fn valid_domain(d: &str) -> bool {
    !d.is_empty()
        && d.len() <= 253
        && d.split('.').all(|l| {
            !l.is_empty()
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

pub fn resolver_path(domain: &str) -> Option<String> {
    valid_domain(domain).then(|| format!("{RESOLVER_DIR}/{domain}"))
}

pub fn resolver_file(domain: &str, nameserver: &str, port: Option<u16>) -> String {
    let mut s = format!("{MARKER}\n# domain: {domain}\nnameserver {nameserver}\n");
    if let Some(p) = port {
        s.push_str(&format!("port {p}\n"));
    }
    s
}

/// The nameserver must be in k3s's Service network (10.43.0.0/16, the one `kube route` routes), so that whatever a
/// cluster answers can never point this Mac's lookups at a server elsewhere.
fn service_ip(ip: &str) -> bool {
    ip.parse::<std::net::Ipv4Addr>()
        .is_ok_and(|a| a.octets()[0] == 10 && a.octets()[1] == 43)
}

#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub kube_dns_ip: Option<String>,
    pub route_ok: bool,
    /// (path, content) of files that exist under /etc/resolver.
    pub existing_files: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Run `argv` (via sudo already included), feeding `stdin` if present.
    Run {
        desc: String,
        argv: Vec<String>,
        stdin: Option<String>,
    },
    /// Nothing to do for this item.
    Skip(String),
    /// Install cannot proceed; show the message and exit non-zero.
    Blocked(String),
}

fn sudo(desc: String, args: &[&str], stdin: Option<String>) -> Step {
    let mut argv = vec!["sudo".to_string()];
    argv.extend(args.iter().map(|s| s.to_string()));
    Step::Run { desc, argv, stdin }
}

fn managed(content: &str) -> bool {
    content.lines().next().map(str::trim) == Some(MARKER)
}

fn find<'a>(f: &'a [(String, String)], path: &str) -> Option<&'a str> {
    f.iter().find(|(p, _)| p == path).map(|(_, c)| c.as_str())
}

/// Steps for `kube resolver install`.
pub fn plan(facts: &Facts) -> Vec<Step> {
    let Some(ip) = facts.kube_dns_ip.as_deref().filter(|s| !s.is_empty()) else {
        return vec![Step::Blocked(
            "cannot read the kube-dns Service IP (kubectl -n kube-system get svc kube-dns); is the cluster up?".into(),
        )];
    };
    if !service_ip(ip) {
        return vec![Step::Blocked(format!(
            "kube-dns IP {ip:?} is not in the Service network {}; custom ranges are not supported",
            kube_route::SERVICE_CIDR
        ))];
    }
    if !facts.route_ok {
        return vec![Step::Blocked(
            "the Service network is not routed from this Mac, so CoreDNS is unreachable; run `fluxctl kube route --install` first".into(),
        )];
    }
    let mut steps = vec![];
    for d in domains() {
        let path = resolver_path(d).expect("static domains are valid");
        let want = resolver_file(d, ip, None);
        match find(&facts.existing_files, &path) {
            Some(c) if c == want => {
                steps.push(Step::Skip(format!("{path} is up to date")));
                continue;
            }
            Some(c) if !managed(c) => {
                return vec![Step::Blocked(format!(
                    "{path} exists and was not written by fluxctl (no `{MARKER}` line); it is left alone. Move it away yourself to use this"
                ))];
            }
            _ => {}
        }
        steps.push(sudo(format!("write {path}"), &["tee", &path], Some(want)));
        steps.push(sudo(
            format!("chmod 0644 {path}"),
            &["chmod", "0644", &path],
            None,
        ));
    }
    if steps.iter().any(|s| matches!(s, Step::Run { .. })) {
        steps.insert(
            0,
            sudo(
                format!("create {RESOLVER_DIR}"),
                &["mkdir", "-p", RESOLVER_DIR],
                None,
            ),
        );
    }
    steps
}

/// Steps for `kube resolver remove`: only files that carry the marker.
pub fn remove_plan(files: &[(String, String)]) -> Vec<Step> {
    domains()
        .iter()
        .map(|d| {
            let path = resolver_path(d).expect("static domains are valid");
            match find(files, &path) {
                None => Step::Skip(format!("{path} is not present")),
                Some(c) if managed(c) => sudo(format!("remove {path}"), &["rm", "-f", &path], None),
                Some(_) => Step::Skip(format!("{path} was not written by fluxctl; left alone")),
            }
        })
        .collect()
}

/// How to check it worked, and why with these.
pub const VERIFY_NOTE: &str = "Check with `scutil --dns | grep cluster.local` and `dscacheutil -q host -a name kubernetes.default.svc.cluster.local`.\ndig and nslookup query a nameserver directly and ignore /etc/resolver, so they prove nothing.";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolverStatus {
    /// Every domain has a managed file.
    pub installed: bool,
    /// A managed file points at an IP other than `kube_dns_ip` (only judged when it is known).
    pub stale_ip: bool,
    /// A file at one of our paths is not ours.
    pub foreign_file: bool,
}

pub fn status(files: &[(String, String)], kube_dns_ip: Option<&str>) -> ResolverStatus {
    let mut st = ResolverStatus {
        installed: true,
        ..Default::default()
    };
    for d in domains() {
        let path = resolver_path(d).expect("static domains are valid");
        match find(files, &path) {
            None => st.installed = false,
            Some(c) if !managed(c) => {
                st.installed = false;
                st.foreign_file = true;
            }
            Some(c) => {
                let ns = c
                    .lines()
                    .find_map(|l| l.trim().strip_prefix("nameserver "))
                    .map(str::trim);
                if let (Some(want), Some(have)) = (kube_dns_ip, ns)
                    && want != have
                {
                    st.stale_ip = true;
                }
            }
        }
    }
    st
}

#[derive(Args, Debug, Clone)]
pub struct Confirm {
    /// Print the plan and change nothing (also what happens without --yes).
    #[arg(long, conflicts_with = "yes")]
    pub dry_run: bool,
    /// Run the sudo commands of the plan.
    #[arg(long, short = 'y')]
    pub yes: bool,
}

/// The files under `dir` at our names, keyed by their /etc/resolver path. A symlink is reported as a file that is not
/// ours, and a file that cannot be read is an error, never "absent".
pub fn read_files(dir: &Path) -> Result<Vec<(String, String)>> {
    let mut out = vec![];
    for d in domains() {
        let at = dir.join(d);
        let key = resolver_path(d).expect("static domains are valid");
        match std::fs::symlink_metadata(&at) {
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("reading {}", at.display())),
            Ok(m) if !m.is_file() => out.push((key, String::new())),
            Ok(_) => out.push((
                key,
                std::fs::read_to_string(&at)
                    .with_context(|| format!("reading {}", at.display()))?,
            )),
        }
    }
    Ok(out)
}

pub fn render(steps: &[Step]) -> String {
    let mut s = String::new();
    for st in steps {
        match st {
            Step::Run { desc, argv, stdin } => {
                s.push_str(&format!(
                    "  {desc}: {}\n",
                    crate::gateway::kube::shell_join(argv)
                ));
                for l in stdin.iter().flat_map(|c| c.lines()) {
                    s.push_str(&format!("      | {l}\n"));
                }
            }
            Step::Skip(m) => s.push_str(&format!("  skip: {m}\n")),
            Step::Blocked(m) => s.push_str(&format!("  blocked: {m}\n")),
        }
    }
    s
}

pub trait Exec {
    fn run(&self, argv: &[String], stdin: Option<&str>) -> Result<()>;
}

/// Runs a step on this machine. sudo asks for the password on the terminal.
struct Sudo;

impl Exec for Sudo {
    fn run(&self, argv: &[String], stdin: Option<&str>) -> Result<()> {
        let (program, args) = argv.split_first().context("empty command")?;
        let mut child = Command::new(program)
            .args(args)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::inherit()
            })
            // `tee` would echo the file back.
            .stdout(Stdio::null())
            .spawn()
            .with_context(|| format!("starting {program}"))?;
        if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
            pipe.write_all(text.as_bytes())?;
        }
        let status = child.wait()?;
        if !status.success() {
            bail!("{} failed ({status})", argv.join(" "));
        }
        Ok(())
    }
}

/// Prints the plan and, with `--yes`, runs it. A blocked plan runs nothing and is an error.
pub fn apply(what: &str, steps: &[Step], c: &Confirm, exec: &dyn Exec) -> Result<String> {
    if let Some(Step::Blocked(m)) = steps.iter().find(|s| matches!(s, Step::Blocked(_))) {
        bail!("{m}");
    }
    let plan = format!("Plan: {what}\n{}", render(steps));
    if !steps.iter().any(|s| matches!(s, Step::Run { .. })) {
        return Ok(format!("{plan}nothing to do\n"));
    }
    if c.dry_run || !c.yes {
        return Ok(format!(
            "{plan}\nthis was only the plan (it changes {RESOLVER_DIR} and asks for your password). Run the same command with --yes to do it\n"
        ));
    }
    print!("{plan}");
    for s in steps {
        if let Step::Run { argv, stdin, .. } = s {
            exec.run(argv, stdin.as_deref()).with_context(|| {
                "stopped part-way; `fluxctl kube resolver remove` shows how to undo what was written"
            })?;
        }
    }
    Ok("done\n".into())
}

fn kube_dns_ip(o: &KubeOptions, runner: &dyn KubeRun) -> Option<String> {
    let kc = kube_host::home_kube(o).ok().filter(|p| p.is_file())?;
    let mut argv = vec![
        "kubectl".to_owned(),
        "--kubeconfig".into(),
        kc.display().to_string(),
        "--request-timeout=10s".into(),
    ];
    argv.extend(KUBE_DNS_LOOKUP.iter().map(|s| s.to_string()));
    let r = runner.run(&argv, None, Duration::from_secs(20)).ok()?;
    (r.code == 0)
        .then(|| r.stdout.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn macos_only() -> Result<()> {
    if !cfg!(target_os = "macos") {
        bail!("`kube resolver` writes {RESOLVER_DIR}, which only macOS reads");
    }
    Ok(())
}

pub async fn install<A: VmApi>(api: &A, o: &KubeOptions, c: &Confirm) -> Result<()> {
    macos_only()?;
    let facts = Facts {
        kube_dns_ip: kube_dns_ip(o, &SystemKubectl),
        route_ok: kube_route::routes_current(api, o).await == Some(true),
        existing_files: read_files(Path::new(RESOLVER_DIR))?,
    };
    let out = apply(
        &format!(
            "resolve *.cluster.local on this Mac through cluster {}",
            o.name
        ),
        &plan(&facts),
        c,
        &Sudo,
    )?;
    print!("{out}");
    if c.yes {
        println!("{VERIFY_NOTE}\nUndo with: fluxctl kube resolver remove --yes");
    }
    Ok(())
}

pub fn remove(c: &Confirm) -> Result<()> {
    macos_only()?;
    let files = read_files(Path::new(RESOLVER_DIR))?;
    print!(
        "{}",
        apply(
            "remove the resolver files fluxctl wrote",
            &remove_plan(&files),
            c,
            &Sudo
        )?
    );
    Ok(())
}

pub fn show_status(o: &KubeOptions, json: bool) -> Result<()> {
    macos_only()?;
    let ip = kube_dns_ip(o, &SystemKubectl);
    let st = status(&read_files(Path::new(RESOLVER_DIR))?, ip.as_deref());
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "installed": st.installed,
                "stale_ip": st.stale_ip,
                "foreign_file": st.foreign_file,
                "kube_dns_ip": ip,
            }))?
        );
        return Ok(());
    }
    println!(
        "{}",
        match (st.installed, st.stale_ip, st.foreign_file) {
            (_, _, true) => "a resolver file for cluster.local exists that fluxctl did not write",
            (true, true, _) =>
                "installed, but it points at another address than the cluster's DNS: run `fluxctl kube resolver install`",
            (true, false, _) if ip.is_none() =>
                "installed (the cluster did not answer, so its DNS address was not compared)",
            (true, false, _) => "installed and pointing at the cluster's DNS",
            (false, ..) => "not installed",
        }
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(d: &str) -> String {
        resolver_path(d).unwrap()
    }
    fn facts(files: Vec<(String, String)>) -> Facts {
        Facts {
            kube_dns_ip: Some("10.43.0.10".into()),
            route_ok: true,
            existing_files: files,
        }
    }

    #[test]
    fn file_text() {
        assert_eq!(
            resolver_file("cluster.local", "10.43.0.10", None),
            "# managed by fluxctl\n# domain: cluster.local\nnameserver 10.43.0.10\n"
        );
        assert!(resolver_file("cluster.local", "10.43.0.10", Some(5353)).ends_with("port 5353\n"));
    }

    #[test]
    fn fresh_install_writes_both_via_sudo_tee() {
        let s = plan(&facts(vec![]));
        let writes: Vec<_> = s
            .iter()
            .filter(|x| matches!(x, Step::Run { argv, stdin: Some(_), .. } if argv[..2] == ["sudo", "tee"]))
            .collect();
        assert_eq!(writes.len(), 2);
        assert!(
            s.iter()
                .any(|x| matches!(x, Step::Run { argv, .. } if argv.contains(&"0644".to_string())))
        );
    }

    #[test]
    fn route_missing_blocks() {
        let mut f = facts(vec![]);
        f.route_ok = false;
        let s = plan(&f);
        assert!(matches!(&s[..], [Step::Blocked(m)] if m.contains("kube route --install")));
    }

    #[test]
    fn missing_ip_blocks() {
        let mut f = facts(vec![]);
        f.kube_dns_ip = None;
        assert!(matches!(&plan(&f)[..], [Step::Blocked(_)]));
    }

    #[test]
    fn foreign_files_are_never_overwritten() {
        let f = facts(vec![(p("cluster.local"), "nameserver 1.1.1.1\n".into())]);
        assert!(matches!(&plan(&f)[..], [Step::Blocked(m)] if m.contains("left alone")));
    }

    #[test]
    fn up_to_date_is_skipped_without_sudo() {
        let files = domains()
            .iter()
            .map(|d| (p(d), resolver_file(d, "10.43.0.10", None)))
            .collect();
        let s = plan(&facts(files));
        assert!(s.iter().all(|x| matches!(x, Step::Skip(_))), "{s:?}");
    }

    #[test]
    fn a_nameserver_outside_the_service_network_is_refused() {
        for bad in ["8.8.8.8", "192.168.1.1", "10.42.0.1", "fd00::a", "x"] {
            let mut f = facts(vec![]);
            f.kube_dns_ip = Some(bad.into());
            assert!(matches!(&plan(&f)[..], [Step::Blocked(_)]), "{bad}");
        }
    }

    struct Rec(std::cell::RefCell<Vec<String>>, bool);
    impl Exec for Rec {
        fn run(&self, argv: &[String], _: Option<&str>) -> Result<()> {
            self.0.borrow_mut().push(argv.join(" "));
            if self.1 {
                bail!("no")
            }
            Ok(())
        }
    }

    fn confirm(dry_run: bool, yes: bool) -> Confirm {
        Confirm { dry_run, yes }
    }

    #[test]
    fn nothing_runs_without_yes_or_when_blocked() {
        let r = Rec(Default::default(), false);
        let steps = plan(&facts(vec![]));
        for c in [confirm(false, false), confirm(true, false)] {
            let out = apply("x", &steps, &c, &r).unwrap();
            assert!(
                out.contains("only the plan")
                    && out.contains("sudo tee /etc/resolver/cluster.local")
            );
            assert!(out.contains("| nameserver 10.43.0.10"));
        }
        let mut f = facts(vec![]);
        f.route_ok = false;
        assert!(apply("x", &plan(&f), &confirm(false, true), &r).is_err());
        assert!(r.0.borrow().is_empty());
        apply("x", &steps, &confirm(false, true), &r).unwrap();
        assert_eq!(r.0.borrow().len(), 5);
        assert!(r.0.borrow().iter().all(|c| c.starts_with("sudo ")));
    }

    #[test]
    fn a_failed_step_stops_the_rest() {
        let r = Rec(Default::default(), true);
        let e = apply("x", &plan(&facts(vec![])), &confirm(false, true), &r).unwrap_err();
        assert!(format!("{e:#}").contains("resolver remove"));
        assert_eq!(r.0.borrow().len(), 1);
    }

    #[test]
    fn files_are_read_and_a_symlink_is_not_ours() {
        let d = tempfile::tempdir().unwrap();
        assert!(read_files(d.path()).unwrap().is_empty());
        let ours = resolver_file("cluster.local", "10.43.0.10", None);
        std::fs::write(d.path().join("cluster.local"), &ours).unwrap();
        std::os::unix::fs::symlink(
            d.path().join("cluster.local"),
            d.path().join("svc.cluster.local"),
        )
        .unwrap();
        let f = read_files(d.path()).unwrap();
        assert_eq!(f[0], (p("cluster.local"), ours));
        assert!(status(&f, None).foreign_file);
    }

    #[test]
    fn stale_ip_detected_and_rewritten() {
        let old = resolver_file("cluster.local", "10.43.0.99", None);
        let files = vec![
            (p("cluster.local"), old.clone()),
            (p("svc.cluster.local"), old),
        ];
        let st = status(&files, Some("10.43.0.10"));
        assert!(st.installed && st.stale_ip && !st.foreign_file);
        assert!(
            plan(&facts(files))
                .iter()
                .any(|x| matches!(x, Step::Run { stdin: Some(c), .. } if c.contains("10.43.0.10")))
        );
    }

    #[test]
    fn status_foreign_and_absent() {
        let st = status(
            &[(p("cluster.local"), "nameserver 8.8.8.8\n".into())],
            Some("10.43.0.10"),
        );
        assert!(st.foreign_file && !st.installed);
        assert_eq!(status(&[], None), ResolverStatus::default());
    }

    #[test]
    fn remove_only_managed() {
        let files = vec![
            (
                p("cluster.local"),
                resolver_file("cluster.local", "10.43.0.10", None),
            ),
            (p("svc.cluster.local"), "nameserver 8.8.8.8\n".into()),
        ];
        let s = remove_plan(&files);
        assert!(
            matches!(&s[0], Step::Run { argv, .. } if argv.last().unwrap() == &p("cluster.local"))
        );
        assert!(matches!(&s[1], Step::Skip(m) if m.contains("left alone")));
    }

    #[test]
    fn domain_validation() {
        for bad in [
            "",
            "../etc/passwd",
            "a/b",
            "a..b",
            ".x",
            "x.",
            "-a.b",
            "a b",
            "A.b",
            "a\0b",
            "a;rm",
        ] {
            assert!(!valid_domain(bad), "{bad:?}");
            assert!(resolver_path(bad).is_none());
        }
        assert!(valid_domain("svc.cluster.local"));
    }
}
