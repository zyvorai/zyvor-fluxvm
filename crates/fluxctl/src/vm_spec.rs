// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `fluxctl vm-spec check`: lint a VM spec (the JSON of `fluxctl create --spec` and `POST /v1/vms`) without a daemon.
//! See `fluxvm_core::spec_lint` for the rules. Read-only; needs no daemon, VM or privileges.

use anyhow::{Context, Result};
use fluxvm_core::config::Config;
use fluxvm_core::config_lint::{Finding, Severity};
use fluxvm_core::model::CreateVmRequest;
use fluxvm_core::spec_lint::{SpecEnv, lint_str};
use serde_json::json;
use std::path::{Path, PathBuf};

#[derive(clap::Subcommand, Debug, Clone)]
pub enum VmSpecCommand {
    /// Check a VM spec for unknown keys, values the daemon refuses, settings the chosen backend ignores and missing
    /// paths, with the key and the fix for each. Reads the file only (never starts a VM); exits 1 on an error (and on
    /// a warning with `--strict`).
    Check(CheckArgs),
}

#[derive(clap::Args, Debug, Clone)]
pub struct CheckArgs {
    /// VM spec JSON file.
    pub file: PathBuf,
    /// Skip the checks that look at this machine (does the image, kernel or a shared folder exist), for a spec written
    /// for another host.
    #[arg(long)]
    pub offline: bool,
    /// Exit 1 on warnings too.
    #[arg(long)]
    pub strict: bool,
    /// Machine-readable output.
    #[arg(long)]
    pub json: bool,
}

pub fn run(cmd: &VmSpecCommand, config: Option<&Path>) -> Result<i32> {
    let VmSpecCommand::Check(args) = cmd;
    // The config only supplies the catalog; a broken one is for `config check` to report.
    let cfg = Config::load(config).unwrap_or_default();
    let (out, code) = render(args, &cfg)?;
    print!("{out}");
    Ok(code)
}

pub fn render(args: &CheckArgs, cfg: &Config) -> Result<(String, i32)> {
    let raw = std::fs::read_to_string(&args.file)
        .with_context(|| format!("reading {}", args.file.display()))?;
    let host = |p: &Path| p.exists();
    let image_name = |name: &str| fluxvm_image::catalog::is_image_name(cfg, name);
    let env = SpecEnv {
        exists: (!args.offline).then_some(&host as &dyn Fn(&Path) -> bool),
        image_name: Some(&image_name),
    };
    let mut findings = lint_str(&raw, &env);
    if let Some(spec) = parsed(&raw) {
        let known = |name: &str| fluxvm_image::catalog::is_image_name(cfg, name);
        for (key, why) in fluxvm_scheduler::create_refusals(&spec, cfg, !args.offline, &known) {
            if findings
                .iter()
                .any(|f| f.severity == Severity::Error && f.key == key)
            {
                continue;
            }
            // The refusal replaces a warning about the same key.
            findings.retain(|f| !(f.severity == Severity::Warning && f.key == key));
            findings.push(Finding {
                severity: Severity::Error,
                key: key.to_string(),
                message: format!("create refuses this: {why}"),
                fix: None,
            });
        }
    }
    let count = |s: Severity| findings.iter().filter(|f| f.severity == s).count();
    let (errors, warnings, notes) = (
        count(Severity::Error),
        count(Severity::Warning),
        count(Severity::Info),
    );
    let code = i32::from(errors > 0 || (args.strict && warnings > 0));
    if args.json {
        let v = json!({
            "file": args.file.display().to_string(),
            "errors": errors,
            "warnings": warnings,
            "notes": notes,
            "findings": findings,
        });
        return Ok((serde_json::to_string_pretty(&v)? + "\n", code));
    }
    let mut out = String::new();
    for f in &findings {
        out.push_str(&render_finding(f));
    }
    out.push_str(&format!(
        "{}: {errors} error{}, {warnings} warning{}, {notes} note{}\n",
        args.file.display(),
        plural(errors),
        plural(warnings),
        plural(notes)
    ));
    Ok((out, code))
}

/// The request as `create` would parse it; `None` when [`lint_str`] already reports why it cannot.
fn parsed(raw: &str) -> Option<CreateVmRequest> {
    let value = serde_json::from_str(raw).ok()?;
    let (value, _) = fluxvm_core::instancetype::lint_prepare(value);
    serde_json::from_value(value).ok()
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn render_finding(f: &Finding) -> String {
    let mut s = format!("{:<8}{}  {}\n", f.severity.label(), f.key, f.message);
    if let Some(fix) = &f.fix {
        s.push_str(&format!("        fix: {fix}\n"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(tag: &str, body: &str) -> (PathBuf, PathBuf) {
        let d = std::env::temp_dir().join(format!("fluxctl-vmspec-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("spec.json");
        std::fs::write(&p, body).unwrap();
        (d, p)
    }
    fn args(file: PathBuf, strict: bool, json: bool) -> CheckArgs {
        CheckArgs {
            file,
            offline: true,
            strict,
            json,
        }
    }
    const GOOD: &str = r#"{"name":"t","backend":"qemu","image":"/a/b.qcow2"}"#;

    #[test]
    fn clean_spec_exits_0() {
        let (d, p) = write("clean", GOOD);
        let (out, code) = render(&args(p, true, false), &Config::default()).unwrap();
        assert_eq!(code, 0, "{out}");
        assert!(out.contains("0 errors, 0 warnings"), "{out}");
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn error_exits_1_with_key_and_fix() {
        let (d, p) = write(
            "err",
            r#"{"name":"t","backend":"qemu","image":"/a","vcpus":4,"max_vcpus":2}"#,
        );
        let (out, code) = render(&args(p, false, false), &Config::default()).unwrap();
        assert_eq!(code, 1);
        assert!(out.contains("error   max_vcpus"), "{out}");
        assert!(out.contains("fix: set max_vcpus to 4 or more"), "{out}");
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn strict_makes_warnings_fail() {
        let (d, p) = write(
            "warn",
            r#"{"name":"t","backend":"qemu","image":"/a","memory_mb":1024}"#,
        );
        assert_eq!(
            render(&args(p.clone(), false, false), &Config::default())
                .unwrap()
                .1,
            0
        );
        assert_eq!(
            render(&args(p, true, false), &Config::default()).unwrap().1,
            1
        );
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn json_output_counts_and_lists_findings() {
        let (d, p) = write(
            "json",
            r#"{"name":"t","backend":"qemu","image":"/a","bogus":1}"#,
        );
        let (out, code) = render(&args(p, false, true), &Config::default()).unwrap();
        assert_eq!(code, 0);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["warnings"], 1);
        assert_eq!(v["findings"][0]["key"], "bogus");
        assert_eq!(v["findings"][0]["severity"], "warning");
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn what_create_refuses_is_an_error() {
        for spec in [
            r#"{"name":"t","backend":"firecracker","image":"/a","network":{"mode":"user"}}"#,
            r#"{"name":"t","backend":"firecracker","image":"/a","qga":{"enabled":true}}"#,
            r#"{"name":"t","backend":"vz","image":"/a","cdroms":[{"name":"c","path":"/c.iso"}]}"#,
        ] {
            let (d, p) = write("refused", spec);
            let (out, code) = render(&args(p, false, false), &Config::default()).unwrap();
            assert_eq!(code, 1, "{spec}: {out}");
            assert!(out.contains("create refuses this"), "{spec}: {out}");
            std::fs::remove_dir_all(d).ok();
        }
    }

    #[test]
    fn missing_file_is_an_error_not_a_finding() {
        let missing = args(PathBuf::from("/nonexistent/spec.json"), false, false);
        let e = render(&missing, &Config::default()).unwrap_err();
        assert!(format!("{e:#}").contains("reading /nonexistent/spec.json"));
    }

    #[test]
    fn online_run_reports_a_missing_image() {
        let (d, p) = write("host", GOOD);
        let mut a = args(p, false, false);
        a.offline = false;
        let (out, code) = render(&a, &Config::default()).unwrap();
        assert_eq!(code, 0);
        assert!(out.contains("warning image"), "{out}");
        std::fs::remove_dir_all(d).ok();
    }

    #[test]
    fn built_in_and_catalog_image_names_are_not_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = dir.path().join("catalog.json");
        std::fs::write(
            &catalog,
            r#"[{"name":"my-golden","source":"/x","sha256":"00","format":"raw"}]"#,
        )
        .unwrap();
        let mut cfg = Config::default();
        cfg.catalog.path = Some(catalog);
        // `create` refuses a bare name it does not know, so that one is an error.
        for (image, refused) in [("debian-13", false), ("my-golden", false), ("nosuch", true)] {
            let spec = dir.path().join("vm.json");
            std::fs::write(
                &spec,
                format!(r#"{{"name":"t","backend":"qemu","image":"{image}"}}"#),
            )
            .unwrap();
            let args = CheckArgs {
                file: spec,
                offline: false,
                strict: true,
                json: false,
            };
            let (out, code) = render(&args, &cfg).unwrap();
            assert_eq!(out.contains("error   image"), refused, "{image}: {out}");
            assert_eq!(code, i32::from(refused), "{image}: {out}");
        }
    }
}
