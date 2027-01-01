// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl scan`: inventory packages in an OCI image (a layout directory or the local FluxVM
//! image store) and match them against a local advisory file. See docs/SCAN.md.

use crate::image_supply;
use anyhow::{Context, Result, bail};
use clap::{Args, ValueEnum};
use fluxvm_core::config::Config;
use fluxvm_image::advisory::{self, AdvisoryFile, ScanReport, Severity};
use fluxvm_image::oci_registry::{self, BlobStore};
use fluxvm_image::sbom::{self, Subject};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
#[clap(rename_all = "lower")]
pub enum ScanFormat {
    #[default]
    Table,
    Json,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
#[clap(rename_all = "UPPER")]
pub enum ScanSeverity {
    Low,
    Medium,
    High,
    Critical,
}

impl ScanSeverity {
    pub fn as_advisory(self) -> Severity {
        match self {
            Self::Low => Severity::Low,
            Self::Medium => Severity::Medium,
            Self::High => Severity::High,
            Self::Critical => Severity::Critical,
        }
    }
}

#[derive(Args, Debug, Clone)]
pub struct ScanArgs {
    /// An OCI image layout directory, or an image reference already in the local FluxVM store.
    pub target: String,

    /// JSON or YAML advisory file (`id`, `package`, `ecosystem`, `introduced`/`fixed` or `ranges`,
    /// `severity`). Defaults to `<state_dir>/oci/advisories.json`, then `~/.fluxvm/advisories.json`. A sample is in
    /// `examples/scan/advisories.yaml`.
    #[arg(long, value_name = "FILE")]
    pub advisories: Option<PathBuf>,

    /// How to print findings (`table` or `json`).
    #[arg(long, value_enum, default_value_t = ScanFormat::Table, ignore_case = true)]
    pub format: ScanFormat,

    /// Only show findings at this severity or worse (`LOW`, `MEDIUM`, `HIGH`, `CRITICAL`).
    #[arg(long, value_enum, ignore_case = true)]
    pub severity: Option<ScanSeverity>,

    /// Exit 1 if a finding is at this severity or worse; exit 2 if there is no advisory data to
    /// judge by. Judged against every finding, not only those shown by `--severity`.
    #[arg(long, value_enum, ignore_case = true, value_name = "SEV")]
    pub fail_on: Option<ScanSeverity>,

    /// Never contact a registry: only an OCI layout or an image already in the local store.
    /// This command never pulls; the flag is accepted so scripts can share flags with
    /// `fluxctl image scan`.
    #[arg(long)]
    pub offline: bool,

    /// Platform when the layout is multi-arch (`linux/amd64`, `linux/arm64`). Default: this host,
    /// or the only image in the index.
    #[arg(long)]
    pub platform: Option<String>,
}

/// How `target` will be resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    Layout,
    StoreRef,
}

/// A directory is treated as an OCI layout; anything else as a local image reference.
pub fn target_kind(target: &str) -> TargetKind {
    if Path::new(target).is_dir() {
        TargetKind::Layout
    } else {
        TargetKind::StoreRef
    }
}

/// Load a JSON or YAML advisory file, or fail if it is missing or unusable.
pub fn load_advisories_file(path: &Path) -> Result<AdvisoryFile> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if bytes.len() > advisory::MAX_BYTES {
        bail!(
            "{} is larger than {} MiB",
            path.display(),
            advisory::MAX_BYTES >> 20
        );
    }
    let mtime = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let mut file = advisory::parse(&bytes, mtime)
        .with_context(|| format!("{} is not a usable advisory file", path.display()))?;
    if file.source.is_empty() {
        file.source = path.display().to_string();
    }
    Ok(file)
}

/// `~/.fluxvm/advisories.json`, the default of the earlier `fluxctl scan` entry point.
fn home_advisories() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".fluxvm").join("advisories.json"))
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// CI exit code: 0 if there is no threshold or nothing at/above it; 1 if there is; 2 if
/// `--fail-on` was given but there is no advisory data.
pub fn exit_code(report: &ScanReport, fail_on: Option<Severity>) -> i32 {
    let Some(t) = fail_on else {
        return 0;
    };
    if !report.advisory.present {
        return 2;
    }
    if report.worst().is_some_and(|w| w >= t) {
        1
    } else {
        0
    }
}

/// Copy of the report with findings below `min` removed (for display only).
pub fn filter_for_display(report: &ScanReport, min: Option<Severity>) -> ScanReport {
    let mut r = report.clone();
    let Some(min) = min else {
        return r;
    };
    r.findings.retain(|f| f.severity >= min);
    r.counts.clear();
    for f in &r.findings {
        *r.counts.entry(f.severity.as_str().to_string()).or_insert(0) += 1;
    }
    r
}

pub fn render_table(r: &ScanReport) -> String {
    let digest = r
        .manifest_digest
        .strip_prefix("sha256:")
        .unwrap_or(&r.manifest_digest);
    let short = &digest[..digest.len().min(12)];
    let mut o = format!("{}  {}  ({} packages)\n", r.reference, short, r.packages);
    o.push_str(&capitalize(&r.advisory.describe()));
    o.push('\n');
    if !r.advisory.source.is_empty() && r.advisory.present {
        o.push_str(&format!("Source: {}\n", r.advisory.source));
    }
    if !r.advisory.present {
        o.push_str("This is not a clean result: nothing was checked.\n");
        o.push_str(
            "Pass --advisories FILE (JSON or YAML). A sample is in examples/scan/advisories.yaml.\n",
        );
    } else if r.findings.is_empty() {
        o.push_str("No known problems in the advisory data for these packages.\n");
    } else {
        let counts: Vec<String> = [
            Severity::Critical,
            Severity::High,
            Severity::Medium,
            Severity::Low,
            Severity::Unknown,
        ]
        .iter()
        .filter_map(|s| {
            r.counts
                .get(s.as_str())
                .map(|n| format!("{n} {}", s.as_str()))
        })
        .collect();
        o.push_str(&format!("Findings: {}\n", counts.join(", ")));
        o.push_str(&format!(
            "{:<10} {:<22} {:<16} {:<16} {:<16} {}\n",
            "SEVERITY", "ID", "PACKAGE", "VERSION", "FIXED", "SUMMARY"
        ));
        for f in &r.findings {
            o.push_str(&format!(
                "{:<10} {:<22} {:<16} {:<16} {:<16} {}\n",
                f.severity.as_str().to_ascii_uppercase(),
                f.id,
                f.package,
                f.version,
                f.fixed.as_deref().unwrap_or("-"),
                f.summary
            ));
        }
    }
    for n in &r.notes {
        o.push_str(&format!("note: {n}\n"));
    }
    o
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        None => String::new(),
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
    }
}

fn resolve(target: &str, platform: Option<&str>, cfg: &Config) -> Result<(BlobStore, Subject)> {
    match target_kind(target) {
        TargetKind::Layout => {
            if !oci_registry::is_oci_layout(Path::new(target)) {
                bail!(
                    "{target} is a directory but not an OCI image layout (need index.json or oci-layout)"
                );
            }
            let (store, img) = oci_registry::open_layout(Path::new(target), platform)
                .with_context(|| format!("opening OCI layout {target}"))?;
            Ok((store, Subject::from(&img)))
        }
        TargetKind::StoreRef => {
            let Some((subject, _)) = image_supply::known(cfg, target) else {
                bail!(
                    "{target} is not an OCI layout directory and is not a known image in the local FluxVM store ({}); pull it first (`fluxctl oci pull {target}`) or pass a layout path",
                    cfg.state_dir.display()
                );
            };
            Ok((BlobStore::for_state_dir(&cfg.state_dir), subject))
        }
    }
}

/// Run the scan and print the report. Returns the process exit code (0, 1 or 2).
pub fn run(args: &ScanArgs, cfg: &Config) -> Result<i32> {
    let _ = args.offline; // accepted; this command never pulls
    let (store, subject) = resolve(&args.target, args.platform.as_deref(), cfg)?;
    let sbom = sbom::collect(&store, &subject, now())?;
    let data = match &args.advisories {
        Some(p) => Some(load_advisories_file(p)?),
        None => match advisory::load(&cfg.state_dir).with_context(|| {
            format!(
                "reading cached advisories under {}",
                advisory::path(&cfg.state_dir).display()
            )
        })? {
            Some(d) => Some(d),
            // Compatible with the first `fluxctl scan` entry point: ~/.fluxvm/advisories.json.
            None => match home_advisories() {
                Some(p) if p.is_file() => Some(load_advisories_file(&p)?),
                _ => None,
            },
        },
    };
    let report = advisory::scan(&sbom, data.as_ref(), now());
    let shown = filter_for_display(&report, args.severity.map(ScanSeverity::as_advisory));
    match args.format {
        ScanFormat::Json => println!("{}", serde_json::to_string_pretty(&shown)?),
        ScanFormat::Table => print!("{}", render_table(&shown)),
    }
    let code = exit_code(&report, args.fail_on.map(ScanSeverity::as_advisory));
    if code == 2 {
        eprintln!("--fail-on: there is no advisory data, so this image could not be judged");
        eprintln!("pass --advisories FILE (see examples/scan/advisories.yaml)");
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use fluxvm_image::advisory::{AdvisoryFile, FORMAT, Finding};
    use fluxvm_image::oci_registry::BlobStore;
    use sha2::{Digest, Sha256};
    use std::io::Write;

    fn parse_args(argv: &[&str]) -> Result<ScanArgs, clap::Error> {
        #[derive(clap::Parser)]
        struct App {
            #[command(flatten)]
            scan: ScanArgs,
        }
        App::try_parse_from(argv).map(|a| a.scan)
    }

    fn report(findings: Vec<(Severity, &str)>) -> ScanReport {
        let findings: Vec<Finding> = findings
            .into_iter()
            .map(|(severity, id)| Finding {
                id: id.into(),
                package: "openssl".into(),
                version: "1.0".into(),
                ecosystem: "deb".into(),
                severity,
                fixed: None,
                summary: String::new(),
            })
            .collect();
        let mut counts = std::collections::BTreeMap::new();
        for f in &findings {
            *counts.entry(f.severity.as_str().to_string()).or_insert(0) += 1;
        }
        ScanReport {
            reference: "img".into(),
            manifest_digest: format!("sha256:{}", "ab".repeat(32)),
            packages: 1,
            findings,
            counts,
            advisory: advisory::status(
                Some(&AdvisoryFile {
                    format: FORMAT.into(),
                    updated_unix: 1,
                    source: "t".into(),
                    advisories: vec![],
                }),
                1,
            ),
            notes: vec![],
        }
    }

    #[test]
    fn flags_parse_and_reject_unknown_enums() {
        let a = parse_args(&[
            "scan",
            "./layout",
            "--advisories",
            "a.yaml",
            "--format",
            "JSON",
            "--severity",
            "high",
            "--fail-on",
            "CRITICAL",
            "--offline",
            "--platform",
            "linux/amd64",
        ])
        .unwrap();
        assert_eq!(a.target, "./layout");
        assert_eq!(a.format, ScanFormat::Json);
        assert_eq!(a.severity, Some(ScanSeverity::High));
        assert_eq!(a.fail_on, Some(ScanSeverity::Critical));
        assert!(a.offline);
        assert_eq!(a.platform.as_deref(), Some("linux/amd64"));
        let err = parse_args(&["scan", "img", "--format", "sarif"])
            .unwrap_err()
            .to_string();
        assert!(err.contains("table") && err.contains("json"), "{err}");
        let err = parse_args(&["scan", "img", "--severity", "urgent"])
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("LOW") || err.contains("possible values"),
            "{err}"
        );
        assert!(parse_args(&["scan"]).is_err());
    }

    #[test]
    fn target_kind_is_layout_only_for_directories() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(target_kind(d.path().to_str().unwrap()), TargetKind::Layout);
        assert_eq!(target_kind("alpine:3.19"), TargetKind::StoreRef);
        assert_eq!(target_kind("/no/such/image:tag"), TargetKind::StoreRef);
    }

    #[test]
    fn exit_codes_follow_fail_on() {
        let empty = report(vec![]);
        assert_eq!(exit_code(&empty, None), 0);
        assert_eq!(exit_code(&empty, Some(Severity::High)), 0);
        let mixed = report(vec![(Severity::Medium, "C1"), (Severity::Critical, "C2")]);
        assert_eq!(exit_code(&mixed, Some(Severity::High)), 1);
        assert_eq!(exit_code(&mixed, Some(Severity::Critical)), 1);
        let mid = report(vec![(Severity::Medium, "C1")]);
        assert_eq!(exit_code(&mid, Some(Severity::High)), 0);
        let mut none = empty.clone();
        none.advisory.present = false;
        assert_eq!(exit_code(&none, Some(Severity::Low)), 2);
        assert_eq!(exit_code(&none, None), 0);
    }

    #[test]
    fn severity_filter_hides_lower_findings_but_exit_uses_all() {
        let r = report(vec![
            (Severity::Low, "L"),
            (Severity::High, "H"),
            (Severity::Critical, "C"),
        ]);
        let shown = filter_for_display(&r, Some(Severity::High));
        let ids: Vec<_> = shown.findings.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, ["H", "C"]);
        assert_eq!(shown.counts.get("low"), None);
        assert_eq!(shown.counts.get("high"), Some(&1));
        assert_eq!(exit_code(&r, Some(Severity::Low)), 1);
        assert_eq!(exit_code(&shown, Some(Severity::Low)), 1);
    }

    fn write_layout(dir: &Path, files: &[(&str, &str)], arch: &str) {
        let mut tar = tar::Builder::new(Vec::new());
        for (path, body) in files {
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            tar.append_data(&mut h, path, body.as_bytes()).unwrap();
        }
        let tarball = tar.into_inner().unwrap();
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(&tarball).unwrap();
        let layer = enc.finish().unwrap();
        let store = BlobStore::new(dir);
        let layer_d = format!("sha256:{}", hex::encode(Sha256::digest(&layer)));
        store.put(&layer_d, &layer).unwrap();
        let diff_id = format!("sha256:{}", hex::encode(Sha256::digest(&tarball)));
        let config = serde_json::to_vec(&serde_json::json!({
            "architecture": arch, "os": "linux",
            "rootfs": {"type": "layers", "diff_ids": [diff_id]}
        }))
        .unwrap();
        let config_d = format!("sha256:{}", hex::encode(Sha256::digest(&config)));
        store.put(&config_d, &config).unwrap();
        let manifest = serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.manifest.v1+json",
            "config": {"mediaType": "application/vnd.oci.image.config.v1+json", "digest": config_d, "size": config.len()},
            "layers": [{"mediaType": "application/vnd.oci.image.layer.v1.tar+gzip", "digest": layer_d, "size": layer.len()}]
        }))
        .unwrap();
        let manifest_d = format!("sha256:{}", hex::encode(Sha256::digest(&manifest)));
        store.put(&manifest_d, &manifest).unwrap();
        let index = serde_json::json!({
            "schemaVersion": 2,
            "mediaType": "application/vnd.oci.image.index.v1+json",
            "manifests": [{
                "mediaType": "application/vnd.oci.image.manifest.v1+json",
                "digest": manifest_d, "size": manifest.len(),
                "platform": {"architecture": arch, "os": "linux"}
            }]
        });
        std::fs::write(dir.join("index.json"), serde_json::to_vec(&index).unwrap()).unwrap();
        std::fs::write(dir.join("oci-layout"), br#"{"imageLayoutVersion":"1.0.0"}"#).unwrap();
    }

    #[test]
    fn run_scans_a_layout_and_fails_on_high() {
        let img = tempfile::tempdir().unwrap();
        write_layout(
            img.path(),
            &[(
                "var/lib/dpkg/status",
                "Package: openssl\nStatus: install ok installed\nArchitecture: amd64\nVersion: 3.0.11-1\n\n",
            )],
            "amd64",
        );
        let adv = img.path().join("advisories.yaml");
        std::fs::write(
            &adv,
            r#"
advisories:
  - id: CVE-2024-test
    package: openssl
    ecosystem: deb
    severity: high
    introduced: "3.0.0"
    fixed: "3.0.12"
    summary: test finding
"#,
        )
        .unwrap();
        let state = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.state_dir = state.path().to_path_buf();
        let args = parse_args(&[
            "scan",
            img.path().to_str().unwrap(),
            "--advisories",
            adv.to_str().unwrap(),
            "--format",
            "json",
            "--fail-on",
            "HIGH",
            "--platform",
            "linux/amd64",
        ])
        .unwrap();
        let code = run(&args, &cfg).unwrap();
        assert_eq!(code, 1);

        let args = parse_args(&[
            "scan",
            img.path().to_str().unwrap(),
            "--advisories",
            adv.to_str().unwrap(),
            "--format",
            "table",
            "--severity",
            "CRITICAL",
            "--fail-on",
            "CRITICAL",
            "--platform",
            "linux/amd64",
        ])
        .unwrap();
        assert_eq!(run(&args, &cfg).unwrap(), 0);

        let missing = parse_args(&[
            "scan",
            img.path().to_str().unwrap(),
            "--fail-on",
            "LOW",
            "--platform",
            "linux/amd64",
        ])
        .unwrap();
        assert_eq!(run(&missing, &cfg).unwrap(), 2);
    }

    #[test]
    fn yaml_advisories_load_and_unknown_target_is_an_error() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.yaml");
        std::fs::write(
            &p,
            "- id: CVE-1\n  package: musl\n  ecosystem: apk\n  severity: low\n",
        )
        .unwrap();
        let f = load_advisories_file(&p).unwrap();
        assert_eq!(f.advisories.len(), 1);
        assert_eq!(f.advisories[0].package, "musl");
        let mut cfg = Config::default();
        cfg.state_dir = d.path().to_path_buf();
        let args = parse_args(&["scan", "not-a-real-image:latest", "--offline"]).unwrap();
        let err = run(&args, &cfg).unwrap_err().to_string();
        assert!(
            err.contains("not an OCI layout") || err.contains("not a known image"),
            "{err}"
        );
    }

    #[test]
    fn render_table_names_the_counts() {
        let r = report(vec![(Severity::High, "CVE-1")]);
        let t = render_table(&r);
        assert!(t.contains("HIGH"), "{t}");
        assert!(t.contains("CVE-1"), "{t}");
        assert!(t.contains("openssl"), "{t}");
    }
}
