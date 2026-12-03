// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl kube resolver install|remove|status`: make `<svc>.<ns>.svc.cluster.local` resolve from the Mac.
//!
//! macOS reads one file per domain from `/etc/resolver/` (`man 5 resolver`): `nameserver IP`, optional `port N`.
//! The cluster's CoreDNS (the `kube-dns` Service ClusterIP, usually 10.43.0.10) is reachable once `kube route` has
//! the Service network routed. Everything here is pure (no I/O); the caller gathers [`Facts`] and runs [`Step`]s.
//!
//! Test with `dscacheutil -q host -a name ...`: `dig` and `nslookup` bypass /etc/resolver and prove nothing.

#![allow(dead_code)]

pub const MARKER: &str = "# managed by fluxctl";
pub const RESOLVER_DIR: &str = "/etc/resolver";

/// Domains we install a resolver file for.
pub fn domains() -> [&'static str; 2] {
    ["cluster.local", "svc.cluster.local"]
}

/// Read at runtime, never assumed: `kubectl -n kube-system get svc kube-dns -o jsonpath={.spec.clusterIP}`.
pub const KUBE_DNS_LOOKUP: [&str; 8] = [
    "kubectl", "-n", "kube-system", "get", "svc", "kube-dns", "-o", "jsonpath={.spec.clusterIP}",
];

/// Only `[a-z0-9.-]`, labels non-empty, no leading/trailing `-` or `.`: nothing that can escape /etc/resolver.
pub fn valid_domain(d: &str) -> bool {
    !d.is_empty()
        && d.len() <= 253
        && d.split('.').all(|l| {
            !l.is_empty()
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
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

fn valid_ip(ip: &str) -> bool {
    ip.parse::<std::net::IpAddr>().is_ok()
}

#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub kube_dns_ip: Option<String>,
    pub route_ok: bool,
    /// (path, content) of files that exist under /etc/resolver.
    pub existing_files: Vec<(String, String)>,
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Run `argv` (via sudo already included), feeding `stdin` if present.
    Run { desc: String, argv: Vec<String>, stdin: Option<String> },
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
    if !valid_ip(ip) {
        return vec![Step::Blocked(format!("kube-dns IP {ip:?} is not an IP address"))];
    }
    if !facts.route_ok {
        return vec![Step::Blocked(
            "the Service network is not routed from this Mac, so CoreDNS is unreachable; run `fluxctl kube route --install` first".into(),
        )];
    }
    let mut steps = vec![sudo("create /etc/resolver".into(), &["mkdir", "-p", RESOLVER_DIR], None)];
    for d in domains() {
        let path = resolver_path(d).expect("static domains are valid");
        let want = resolver_file(d, ip, None);
        match find(&facts.existing_files, &path) {
            Some(c) if c == want => {
                steps.push(Step::Skip(format!("{path} is up to date")));
                continue;
            }
            Some(c) if !managed(c) && !facts.force => {
                return vec![Step::Blocked(format!(
                    "{path} exists and was not written by fluxctl (no `{MARKER}` line); not overwriting. Use --force to replace it"
                ))];
            }
            _ => {}
        }
        steps.push(sudo(format!("write {path}"), &["tee", &path], Some(want)));
        steps.push(sudo(format!("chmod 0644 {path}"), &["chmod", "0644", &path], None));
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

/// Post-install checks and the reason they are chosen.
pub fn verify_plan(host: &str) -> Vec<Vec<String>> {
    let sh = |s: String| vec!["sh".to_string(), "-c".to_string(), s];
    vec![
        sh("scutil --dns | grep cluster.local".into()),
        sh(format!("dscacheutil -q host -a name {host}")),
    ]
}

pub const VERIFY_NOTE: &str =
    "dig and nslookup query a nameserver directly and ignore /etc/resolver; verify with dscacheutil, scutil --dns, or a real client (curl, ping).";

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
    let mut st = ResolverStatus { installed: true, ..Default::default() };
    for d in domains() {
        let path = resolver_path(d).expect("static domains are valid");
        match find(files, &path) {
            None => st.installed = false,
            Some(c) if !managed(c) => {
                st.installed = false;
                st.foreign_file = true;
            }
            Some(c) => {
                let ns = c.lines().find_map(|l| l.trim().strip_prefix("nameserver ")).map(str::trim);
                if let (Some(want), Some(have)) = (kube_dns_ip, ns) {
                    if want != have {
                        st.stale_ip = true;
                    }
                }
            }
        }
    }
    st
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(d: &str) -> String {
        resolver_path(d).unwrap()
    }
    fn facts(files: Vec<(String, String)>) -> Facts {
        Facts { kube_dns_ip: Some("10.43.0.10".into()), route_ok: true, existing_files: files, force: false }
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
        assert!(s.iter().any(|x| matches!(x, Step::Run { argv, .. } if argv.contains(&"0644".to_string()))));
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
    fn foreign_refused_unless_force() {
        let f = facts(vec![(p("cluster.local"), "nameserver 1.1.1.1\n".into())]);
        assert!(matches!(&plan(&f)[..], [Step::Blocked(m)] if m.contains("--force")));
        let mut f2 = f.clone();
        f2.force = true;
        assert!(plan(&f2).iter().any(|x| matches!(x, Step::Run { stdin: Some(_), .. })));
    }

    #[test]
    fn up_to_date_is_skipped() {
        let want = resolver_file("cluster.local", "10.43.0.10", None);
        let s = plan(&facts(vec![(p("cluster.local"), want)]));
        assert!(s.iter().any(|x| matches!(x, Step::Skip(_))));
    }

    #[test]
    fn stale_ip_detected_and_rewritten() {
        let old = resolver_file("cluster.local", "10.43.0.99", None);
        let files = vec![(p("cluster.local"), old.clone()), (p("svc.cluster.local"), old)];
        let st = status(&files, Some("10.43.0.10"));
        assert!(st.installed && st.stale_ip && !st.foreign_file);
        assert!(plan(&facts(files)).iter().any(|x| matches!(x, Step::Run { stdin: Some(c), .. } if c.contains("10.43.0.10"))));
    }

    #[test]
    fn status_foreign_and_absent() {
        let st = status(&[(p("cluster.local"), "nameserver 8.8.8.8\n".into())], Some("10.43.0.10"));
        assert!(st.foreign_file && !st.installed);
        assert_eq!(status(&[], None), ResolverStatus::default());
    }

    #[test]
    fn remove_only_managed() {
        let files = vec![
            (p("cluster.local"), resolver_file("cluster.local", "10.43.0.10", None)),
            (p("svc.cluster.local"), "nameserver 8.8.8.8\n".into()),
        ];
        let s = remove_plan(&files);
        assert!(matches!(&s[0], Step::Run { argv, .. } if argv.last().unwrap() == &p("cluster.local")));
        assert!(matches!(&s[1], Step::Skip(m) if m.contains("left alone")));
    }

    #[test]
    fn domain_validation() {
        for bad in ["", "../etc/passwd", "a/b", "a..b", ".x", "x.", "-a.b", "a b", "A.b", "a\0b", "a;rm"] {
            assert!(!valid_domain(bad), "{bad:?}");
            assert!(resolver_path(bad).is_none());
        }
        assert!(valid_domain("svc.cluster.local"));
    }

    #[test]
    fn verify_has_dscacheutil() {
        let v = verify_plan("kubernetes.default.svc.cluster.local");
        assert!(v[1][2].contains("dscacheutil -q host -a name kubernetes.default.svc.cluster.local"));
        assert!(v[0][2].contains("scutil --dns"));
    }
}
