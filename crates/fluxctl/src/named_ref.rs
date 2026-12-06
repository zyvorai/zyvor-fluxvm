// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! What `branch show NAME` and `agent rm 1a2b` mean. Branches and agent sessions live where the command acts (a daemon
//! or a state directory), so an argument is resolved at run time against a listing from there.

use anyhow::{Result, bail};
use serde_json::Value;
use uuid::Uuid;

/// The id meant by `wanted`: an id, an exact name, or a unique id prefix of at least 4 characters. `items` are the
/// listed objects (`id`, and `name` where they have one). Anything ambiguous or unknown is an error.
pub fn pick(noun: &str, list_command: &str, items: &[Value], wanted: &str) -> Result<Uuid> {
    if let Ok(id) = wanted.parse::<Uuid>() {
        return Ok(id);
    }
    let ids = |keep: &dyn Fn(&Value, &str) -> bool| -> Vec<(Uuid, String)> {
        items
            .iter()
            .filter_map(|i| {
                let text = i["id"].as_str()?;
                if !keep(i, text) {
                    return None;
                }
                let from = match i["source_name"].as_str() {
                    Some(vm) => format!("{text} (from VM {vm})"),
                    None => text.to_owned(),
                };
                Some((text.parse().ok()?, from))
            })
            .collect()
    };
    let mut found = ids(&|i, _| i["name"].as_str() == Some(wanted));
    if found.is_empty() {
        let prefix = wanted.to_ascii_lowercase();
        if prefix.len() >= 4 && prefix.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
            found = ids(&|_, id| id.starts_with(&prefix));
        }
    }
    match found.as_slice() {
        [(id, _)] => Ok(*id),
        [] => bail!(
            "no {noun} matches {wanted:?} (an id, a name where it has one, or at least 4 characters of an id); see `{list_command}`"
        ),
        many => bail!(
            "{wanted:?} matches {} {noun}s: {}; use the id",
            many.len(),
            many.iter()
                .map(|(_, shown)| shown.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn names_and_prefixes_resolve_only_when_unambiguous() {
        let (a, b, c) = (
            "aaaa1111-0000-0000-0000-000000000001",
            "aaaa2222-0000-0000-0000-000000000002",
            "bbbb0000-0000-0000-0000-000000000003",
        );
        let items = vec![
            json!({"id": a, "name": "base", "source_name": "web"}),
            json!({"id": b, "name": "base", "source_name": "db"}),
            json!({"id": c, "name": "clean"}),
        ];
        let get = |s: &str| pick("branch", "fluxctl branch list", &items, s);
        assert_eq!(get("clean").unwrap().to_string(), c);
        assert_eq!(get("aaaa1").unwrap().to_string(), a);
        assert_eq!(get(b).unwrap().to_string(), b);
        let two = get("base").unwrap_err().to_string();
        assert!(
            two.contains(a) && two.contains(b) && two.contains("from VM db"),
            "{two}"
        );
        assert!(get("aaaa").unwrap_err().to_string().contains("matches 2"));
        for unknown in ["nope", "bbb", ""] {
            assert!(
                get(unknown).unwrap_err().to_string().contains("no branch"),
                "{unknown}"
            );
        }
    }
}
