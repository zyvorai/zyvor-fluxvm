// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! `-o json|table|wide` rendering and VM name/prefix resolution.

use anyhow::Result;
use fluxvm_core::agent_token;
use serde::Serialize;
use serde_json::Value;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum OutputFormat {
    #[default]
    Json,
    Table,
    Wide,
}

/// One table column: header, JSON pointer into each item, shown only in `wide`.
pub struct Column {
    pub header: &'static str,
    pub pointer: &'static str,
    pub wide_only: bool,
}

pub const fn col(header: &'static str, pointer: &'static str) -> Column {
    Column {
        header,
        pointer,
        wide_only: false,
    }
}

pub const fn wide(header: &'static str, pointer: &'static str) -> Column {
    Column {
        header,
        pointer,
        wide_only: true,
    }
}

pub const VM_COLUMNS: &[Column] = &[
    col("ID", "/id"),
    col("NAME", "/name"),
    col("STATUS", "/status"),
    col("BACKEND", "/backend"),
    col("IP", "/guest_ip"),
    wide("VCPUS", "/request/vcpus"),
    wide("MEMORY_MIB", "/request/memory_mib"),
    wide("TENANT", "/request/tenant"),
    wide("LABELS", "/labels"),
    wide("CREATED", "/created_at"),
];

pub const IMAGE_COLUMNS: &[Column] = &[
    col("NAME", "/name"),
    col("FORMAT", "/format"),
    col("SIGNED_BY", "/signed_by"),
    col("READ_ONLY", "/read_only"),
    wide("DISTRO", "/distro"),
    wide("VERSION", "/version"),
    wide("SHA256", "/sha256"),
    wide("SOURCE", "/source"),
];

pub const SNAPSHOT_COLUMNS: &[Column] = &[
    col("TAG", "/tag"),
    col("CREATED", "/created_at"),
    col("SIZE_BYTES", "/size_bytes"),
];

pub const DISK_COLUMNS: &[Column] = &[
    col("NAME", "/name"),
    col("BUS", "/bus"),
    col("FORMAT", "/format"),
    col("SIZE_BYTES", "/size_bytes"),
    col("ALLOCATED", "/allocated_bytes"),
    wide("PATH", "/path"),
];

pub const TEMPLATE_COLUMNS: &[Column] = &[
    col("NAME", "/name"),
    col("BACKEND", "/spec/backend"),
    col("VCPUS", "/spec/vcpus"),
    col("MEMORY_MIB", "/spec/memory_mib"),
    col("DESCRIPTION", "/description"),
    wide("IMAGE", "/spec/image"),
    wide("CREATED", "/created_at"),
];

pub const CONTEXT_COLUMNS: &[Column] = &[
    col("CURRENT", "/current"),
    col("NAME", "/name"),
    col("SERVER", "/server"),
    col("TOKEN", "/token"),
];

fn cell(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "-".into(),
        Some(Value::String(s)) if s.is_empty() => "-".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(m)) if m.is_empty() => "-".into(),
        Some(Value::Object(m)) => m
            .iter()
            .map(|(k, v)| match v {
                Value::String(s) => format!("{k}={s}"),
                other => format!("{k}={other}"),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(other) => other.to_string(),
    }
}

/// Render `items` (a JSON array) as an aligned table.
pub fn render_table(items: &Value, columns: &[Column], wide_mode: bool) -> String {
    let cols: Vec<&Column> = columns
        .iter()
        .filter(|c| wide_mode || !c.wide_only)
        .collect();
    let rows: Vec<Vec<String>> = items
        .as_array()
        .map(|a| a.as_slice())
        .unwrap_or_default()
        .iter()
        .map(|item| cols.iter().map(|c| cell(item.pointer(c.pointer))).collect())
        .collect();
    let mut widths: Vec<usize> = cols.iter().map(|c| c.header.len()).collect();
    for row in &rows {
        for (w, v) in widths.iter_mut().zip(row) {
            *w = (*w).max(v.chars().count());
        }
    }
    let fmt_row = |cells: Vec<&str>| {
        let last = cells.len().saturating_sub(1);
        cells
            .iter()
            .enumerate()
            .map(|(i, c)| {
                if i == last {
                    c.to_string()
                } else {
                    format!("{c:<width$}", width = widths[i])
                }
            })
            .collect::<Vec<_>>()
            .join("  ")
    };
    let mut out = fmt_row(cols.iter().map(|c| c.header).collect());
    out.push('\n');
    for row in &rows {
        out.push_str(&fmt_row(row.iter().map(String::as_str).collect()));
        out.push('\n');
    }
    out
}

/// Pretty JSON of a result that is printed: the same as `serde_json`'s, without guest agent tokens.
pub fn json_pretty<T: Serialize + ?Sized>(v: &T) -> serde_json::Result<String> {
    let text = serde_json::to_string_pretty(v)?;
    if !agent_token::may_hold(text.as_bytes()) {
        return Ok(text);
    }
    let mut value: Value = serde_json::from_str(&text)?;
    if !agent_token::strip(&mut value) {
        return Ok(text);
    }
    serde_json::to_string_pretty(&value)
}

/// Print a list result as JSON (unchanged legacy shape) or as a table.
pub fn print_list<T: Serialize>(format: OutputFormat, items: &T, columns: &[Column]) -> Result<()> {
    match format {
        OutputFormat::Json => println!("{}", json_pretty(items)?),
        OutputFormat::Table | OutputFormat::Wide => {
            let v = serde_json::to_value(items)?;
            print!(
                "{}",
                render_table(&v, columns, format == OutputFormat::Wide)
            );
        }
    }
    Ok(())
}

/// `(id, name)` of every VM of the one daemon or state directory this command works on, or why they could not be read.
static VM_INDEX: OnceLock<std::result::Result<VmSource, String>> = OnceLock::new();

/// Set while the command line is parsed for the first time, before it is known where its VMs live.
static DEFERRING: AtomicBool = AtomicBool::new(false);
static DEFERRED: AtomicBool = AtomicBool::new(false);

/// The VMs a name or id prefix is resolved against.
pub struct VmSource {
    pub vms: Vec<(Uuid, String)>,
    /// Where they were read from, for error messages.
    pub origin: String,
}

/// Run `parse` without resolving any VM name or id prefix: each one parses as the nil id. Returns what `parse`
/// returned and whether there was such a reference, in which case the caller must [`set_vm_source`] and parse again.
///
/// Where VMs live is decided by the global flags (`--server`, `--context`, `--config`, `--state-dir` and their
/// environment variables), which are only known once the whole command line has been parsed.
pub fn defer_vm_refs<T>(parse: impl FnOnce() -> T) -> (T, bool) {
    DEFERRING.store(true, Ordering::SeqCst);
    let out = parse();
    DEFERRING.store(false, Ordering::SeqCst);
    (out, DEFERRED.load(Ordering::SeqCst))
}

/// Name the VMs that references resolve against from now on. Only the first call counts.
pub fn set_vm_source(source: std::result::Result<VmSource, String>) {
    let _ = VM_INDEX.set(source);
}

/// The VMs recorded in `<state_dir>/vms.json`. No file means no VMs yet.
pub fn local_vm_source(state_dir: &Path) -> std::result::Result<VmSource, String> {
    let path = state_dir.join("vms.json");
    let origin = state_dir.display().to_string();
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(VmSource {
                vms: Vec::new(),
                origin,
            });
        }
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let map: serde_json::Map<String, Value> =
        serde_json::from_str(&raw).map_err(|e| format!("cannot parse {}: {e}", path.display()))?;
    let vms = map
        .iter()
        .filter_map(|(k, v)| {
            let id = k.parse().ok()?;
            let name = v.get("name").and_then(Value::as_str).unwrap_or_default();
            Some((id, name.to_string()))
        })
        .collect();
    Ok(VmSource { vms, origin })
}

/// Resolve a UUID, exact VM name, or unique UUID prefix (>= 4 chars).
pub fn name_is_free(index: &[(Uuid, String)], name: &str) -> Result<(), String> {
    match index.iter().find(|(_, n)| n == name) {
        Some((id, _)) => Err(format!(
            "a VM named {name:?} already exists ({id}); pick another name, or delete that VM first. \
             Two VMs with one name can then only be told apart by id"
        )),
        None => Ok(()),
    }
}

pub fn resolve_in(index: &[(Uuid, String)], s: &str) -> Result<Uuid, String> {
    if let Ok(id) = s.parse::<Uuid>() {
        return Ok(id);
    }
    let by_name: Vec<Uuid> = index
        .iter()
        .filter(|(_, n)| n == s)
        .map(|(id, _)| *id)
        .collect();
    match by_name.len() {
        1 => return Ok(by_name[0]),
        n if n > 1 => {
            let ids: Vec<String> = by_name.iter().map(Uuid::to_string).collect();
            return Err(format!(
                "VM name {s:?} is ambiguous ({n} matches: {}); use the id",
                ids.join(", ")
            ));
        }
        _ => {}
    }
    let lower = s.to_ascii_lowercase();
    if lower.len() >= 4 && lower.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        let by_prefix: Vec<Uuid> = index
            .iter()
            .filter(|(id, _)| id.to_string().starts_with(&lower))
            .map(|(id, _)| *id)
            .collect();
        match by_prefix.len() {
            1 => return Ok(by_prefix[0]),
            n if n > 1 => {
                return Err(format!(
                    "id prefix {s:?} is ambiguous ({n} matches); type more characters"
                ));
            }
            _ => {}
        }
    }
    Err(format!("no VM with id, name, or id prefix {s:?}"))
}

/// clap value parser for every VM-id argument.
pub fn parse_vm_ref(s: &str) -> Result<Uuid, String> {
    if let Ok(id) = s.parse::<Uuid>() {
        return Ok(id);
    }
    if DEFERRING.load(Ordering::SeqCst) {
        DEFERRED.store(true, Ordering::SeqCst);
        return Ok(Uuid::nil());
    }
    // Never guess a source: a name looked up in the wrong place can name the wrong VM.
    match VM_INDEX.get() {
        Some(Ok(source)) => {
            resolve_in(&source.vms, s).map_err(|e| format!("{e} (looked in {})", source.origin))
        }
        Some(Err(e)) => Err(format!("cannot look up VM {s:?}: {e}")),
        None => Err(format!(
            "cannot look up VM {s:?}: no daemon or state directory selected"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_taken_vm_name_is_refused_with_the_other_vm_id() {
        let id = Uuid::nil();
        let index = vec![(id, "a".to_owned())];
        assert!(name_is_free(&index, "b").is_ok());
        let e = name_is_free(&index, "a").unwrap_err();
        assert!(
            e.contains("already exists") && e.contains(&id.to_string()),
            "{e}"
        );
    }

    #[test]
    fn resolves_uuid_name_and_prefix() {
        let a: Uuid = "aaaa1111-0000-0000-0000-000000000001".parse().unwrap();
        let b: Uuid = "aaaa2222-0000-0000-0000-000000000002".parse().unwrap();
        let idx = vec![(a, "web".to_string()), (b, "db".to_string())];
        assert_eq!(resolve_in(&idx, &a.to_string()), Ok(a));
        assert_eq!(resolve_in(&idx, "db"), Ok(b));
        assert_eq!(resolve_in(&idx, "aaaa1"), Ok(a));
        assert!(resolve_in(&idx, "aaaa").unwrap_err().contains("ambiguous"));
        assert!(resolve_in(&idx, "nope").unwrap_err().contains("no VM"));
        let dup = vec![(a, "x".to_string()), (b, "x".to_string())];
        assert!(resolve_in(&dup, "x").unwrap_err().contains("ambiguous"));
    }

    #[test]
    fn table_hides_wide_columns_and_formats_cells() {
        let items = json!([
            {"id": "1", "name": "web", "status": "running", "backend": "qemu",
             "guest_ip": null, "labels": {"env": "prod"}, "request": {"vcpus": 2}}
        ]);
        let t = render_table(&items, VM_COLUMNS, false);
        assert!(t.starts_with("ID"));
        assert!(t.contains("running"));
        assert!(!t.contains("VCPUS"));
        let w = render_table(&items, VM_COLUMNS, true);
        assert!(w.contains("VCPUS"));
        assert!(w.contains("env=prod"));
    }
}
