// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Kubernetes certificate expiry check for `kube doctor`. The parsers and verdicts are pure; the guest script only reads.
//!
//! k3s facts (checked against docs.k3s.io/cli/certificate, Dec 2026): client and serving certificates are valid for 365
//! days; the CA roots for 10 years and are never renewed automatically. Certificates that are expired or close to expiry
//! are renewed (keys reused) every time k3s STARTS. The window is 120 days in current releases (v1.33.1, v1.32.5,
//! v1.31.9, v1.30.13 and later, May 2025); older releases used 90 days. So the 90-day figure is outdated. A cluster
//! that is never restarted is not renewed, which is exactly what this check catches.

use crate::kube_doctor::{Check, Level};

pub const NAME: &str = "Certificates";
/// Fewer days left than this is a warning.
pub const WARN_DAYS: i64 = 30;
/// This many days left or fewer is a failure (0 means expires today or is already expired).
pub const FAIL_DAYS: i64 = 0;
pub const FIX: &str = "sudo systemctl restart k3s  (inside the VM; k3s renews certificates near expiry when it starts)";
const SECS_PER_DAY: i64 = 86_400;

/// Days from 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parses `notAfter=Dec  2 13:00:00 2027 GMT` (the day is space-padded to two columns) into unix seconds.
/// Anything else is `None`.
pub fn parse_enddate(openssl_line: &str) -> Option<i64> {
    let rest = openssl_line.trim().strip_prefix("notAfter=")?;
    let mut it = rest.split_whitespace();
    let mon = it.next()?;
    let day: i64 = it.next()?.parse().ok()?;
    let time = it.next()?;
    let year: i64 = it.next()?.parse().ok()?;
    if it.next()? != "GMT" || it.next().is_some() {
        return None;
    }
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let m = MONTHS.iter().position(|x| *x == mon)? as i64 + 1;
    let mut t = time.split(':');
    let (h, mi, s): (i64, i64, i64) = (
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
    );
    if t.next().is_some() || !(1..=31).contains(&day) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    Some(days_from_civil(year, m, day) * SECS_PER_DAY + h * 3600 + mi * 60 + s)
}

pub fn classify(days_left: i64) -> Level {
    if days_left <= FAIL_DAYS {
        Level::Fail
    } else if days_left < WARN_DAYS {
        Level::Warn
    } else {
        Level::Ok
    }
}

/// Soonest expiry wins. An empty list is a warning (the script found nothing), never Ok.
pub fn check_from_certs(certs: &[(String, i64)], now: i64) -> Check {
    let Some((path, exp)) = certs.iter().min_by_key(|(_, e)| *e) else {
        return Check {
            name: NAME,
            level: Level::Warn,
            detail: "no certificates found".into(),
            fix: "sudo ls /var/lib/rancher/k3s/server/tls (inside the VM)".into(),
            remedy: None,
        };
    };
    // Floor division so 1 s before expiry is 0 days left (Fail), not rounded toward a later day.
    let days = (exp - now).div_euclid(SECS_PER_DAY);
    let level = classify(days);
    let detail = if *exp <= now {
        format!("{path} expired {} days ago", (now - exp) / SECS_PER_DAY)
    } else {
        format!("{path} expires in {days} days")
    };
    Check {
        name: NAME,
        level,
        detail,
        fix: if level == Level::Ok {
            String::new()
        } else {
            FIX.into()
        },
        remedy: None,
    }
}

/// Parses the script's `path<TAB>notAfter=...` lines; malformed lines are skipped.
pub fn parse_script_output(out: &str) -> Vec<(String, i64)> {
    out.lines()
        .filter_map(|l| {
            let (p, d) = l.split_once('\t')?;
            Some((p.trim().to_string(), parse_enddate(d)?))
        })
        .collect()
}

/// Read-only guest script: one `path<TAB>notAfter=...` line per serving or client certificate.
/// The CA roots (`server-ca.crt`, `client-ca.crt`, `request-header-ca.crt`, `etcd/*-ca.crt`) are skipped: they last 10
/// years and k3s never renews them, so they would only add noise.
pub fn certs_script() -> String {
    // The directory is root-only (`drwx------`): a glob in the ssh user's shell never expands, which made this check say "no
    // certificates found" on a healthy cluster. `sudo find` lists it as root.
    ": fluxvm-op read-cert-expiry; set -u; \
     sudo -n find /var/lib/rancher/k3s/server/tls -maxdepth 1 -name '*.crt' 2>/dev/null | while read -r f; do \
       case \"$f\" in *-ca.crt|*/ca.crt) continue;; esac; \
       d=$(sudo -n openssl x509 -noout -enddate -in \"$f\" 2>/dev/null) || continue; \
       printf '%s\\t%s\\n' \"$f\" \"$d\"; \
     done; true"
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEC2_2027: i64 = 1_827_752_400; // 2027-12-02 13:00:00 UTC

    #[test]
    fn parses_double_space_single_digit_day() {
        assert_eq!(
            parse_enddate("notAfter=Dec  2 13:00:00 2027 GMT"),
            Some(DEC2_2027)
        );
    }

    #[test]
    fn parses_two_digit_day_and_epoch() {
        assert_eq!(
            parse_enddate("notAfter=Dec 12 13:00:00 2027 GMT"),
            Some(DEC2_2027 + 10 * 86_400)
        );
        assert_eq!(parse_enddate("notAfter=Jan  1 00:00:00 1970 GMT"), Some(0));
        assert_eq!(
            parse_enddate("notAfter=Mar  1 00:00:00 2024 GMT"),
            Some(1_709_251_200)
        );
    }

    #[test]
    fn malformed_is_none() {
        for s in [
            "",
            "garbage",
            "notAfter=",
            "notAfter=Foo  2 13:00:00 2027 GMT",
            "notAfter=Dec 32 13:00:00 2027 GMT",
            "notAfter=Dec  2 25:00:00 2027 GMT",
            "notAfter=Dec  2 13:00:00 2027",
            "Dec  2 13:00:00 2027 GMT",
        ] {
            assert_eq!(parse_enddate(s), None, "{s}");
        }
    }

    #[test]
    fn classification_boundaries() {
        assert_eq!(classify(-5), Level::Fail);
        assert_eq!(classify(0), Level::Fail);
        assert_eq!(classify(1), Level::Warn);
        assert_eq!(classify(29), Level::Warn);
        assert_eq!(classify(30), Level::Ok);
    }

    #[test]
    fn soonest_wins() {
        let now = 1_000_000;
        let certs = vec![
            ("/a.crt".to_string(), now + 200 * 86_400),
            ("/b.crt".to_string(), now + 10 * 86_400 + 5),
            ("/c.crt".to_string(), now + 90 * 86_400),
        ];
        let c = check_from_certs(&certs, now);
        assert_eq!(c.level, Level::Warn);
        assert!(c.detail.contains("/b.crt") && c.detail.contains("10 days"));
        assert!(c.fix.contains("systemctl restart k3s"));
    }

    #[test]
    fn expired_fails_and_ok_has_no_fix() {
        let now = 10_000_000;
        let c = check_from_certs(&[("/x.crt".into(), now - 3 * 86_400)], now);
        assert_eq!(c.level, Level::Fail);
        assert!(c.detail.contains("expired"));
        let c = check_from_certs(&[("/x.crt".into(), now + 300 * 86_400)], now);
        assert_eq!(c.level, Level::Ok);
        assert!(c.fix.is_empty());
    }

    #[test]
    fn empty_is_warn_not_ok() {
        let c = check_from_certs(&[], 0);
        assert_eq!(c.level, Level::Warn);
        assert_eq!(c.detail, "no certificates found");
    }

    #[test]
    fn script_output_ignores_malformed_lines() {
        let out = "/a.crt\tnotAfter=Dec  2 13:00:00 2027 GMT\nnoise\n/b.crt\tnotAfter=bogus\n\n";
        assert_eq!(
            parse_script_output(out),
            vec![("/a.crt".to_string(), DEC2_2027)]
        );
    }

    #[test]
    fn script_is_read_only_and_skips_cas() {
        let s = certs_script();
        assert!(s.contains("fluxvm-op") && s.contains("sudo -n openssl x509 -noout -enddate"));
        assert!(s.contains("*-ca.crt") && !s.contains("rm ") && !s.contains("restart"));
        // The directory is root-only, so it must be listed with sudo, never with a plain glob.
        assert!(
            s.contains("sudo -n find /var/lib/rancher/k3s/server/tls"),
            "{s}"
        );
        assert!(!s.contains("for f in /var/lib"), "{s}");
    }
}
