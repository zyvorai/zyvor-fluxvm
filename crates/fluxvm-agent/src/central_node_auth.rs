// Copyright 2027 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The API token central presents to each node whose daemon requires one, read from `node-tokens.json` in central's
//! state directory (mode 0600):
//!
//! ```json
//! {"nodes": [{"name": "mac-1", "url": "http://mac-1:7788", "token": "..."}]}
//! ```
//!
//! An entry is used only when both the node's name and its registered API address match it. The address is what the
//! node itself reports, so a node that re-registers under another name or address is never sent this token.

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

pub(super) const FILE_NAME: &str = "node-tokens.json";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    nodes: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    name: String,
    url: String,
    token: String,
}

/// Deliberately not `Debug`: it holds secrets.
#[derive(Default)]
pub(super) struct NodeAuth {
    by_name: HashMap<String, (String, String)>,
}

fn normalize(url: &str) -> Option<String> {
    let u = reqwest::Url::parse(url).ok()?;
    matches!(u.scheme(), "http" | "https").then(|| u.as_str().trim_end_matches('/').to_owned())
}

impl NodeAuth {
    /// A missing file means no node needs a token. An unusable one is logged and sends none.
    pub(super) fn load(state_dir: &Path) -> Self {
        let path = state_dir.join(FILE_NAME);
        match Self::read(&path) {
            Ok(a) => a,
            Err(e) => {
                tracing::error!(path = %path.display(), error = %format!("{e:#}"), "ignoring the node token file");
                Self::default()
            }
        }
    }

    fn read(path: &Path) -> Result<Self> {
        let meta = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.into()),
        };
        ensure!(
            meta.mode() & 0o077 == 0,
            "it is readable by group or others (mode {:o}); chmod 600 it",
            meta.mode() & 0o777
        );
        let raw = std::fs::read_to_string(path)?;
        // serde_json errors quote the offending value, which here could be a token: report only the position.
        let file: File = serde_json::from_str(&raw).map_err(|e| {
            anyhow::anyhow!("invalid JSON at line {} column {}", e.line(), e.column())
        })?;
        let mut by_name = HashMap::new();
        for e in file.nodes {
            let url = normalize(&e.url)
                .with_context(|| format!("node '{}': url must be http(s)", e.name))?;
            let token = e.token.trim().to_owned();
            ensure!(
                !token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic()),
                "node '{}': token is empty or has spaces",
                e.name
            );
            ensure!(
                by_name.insert(e.name.clone(), (url, token)).is_none(),
                "node '{}' is listed twice",
                e.name
            );
        }
        Ok(Self { by_name })
    }

    /// The token for this node at this address.
    pub(super) fn token_for(&self, name: &str, url: &str) -> Option<&str> {
        let (want, token) = self.by_name.get(name)?;
        (normalize(url).as_deref() == Some(want.as_str())).then_some(token.as_str())
    }

    pub(super) fn authorize(
        &self,
        name: &str,
        url: &str,
        req: reqwest::RequestBuilder,
    ) -> reqwest::RequestBuilder {
        match self.token_for(name, url) {
            Some(t) => req.bearer_auth(t),
            None => req,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn write(dir: &Path, body: &str, mode: u32) {
        let p = dir.join(FILE_NAME);
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_token_goes_only_to_its_own_node_and_address() {
        let d = tempfile::tempdir().unwrap();
        write(
            d.path(),
            r#"{"nodes":[{"name":"a","url":"http://a:7788/","token":"ta"},
                        {"name":"b","url":"http://b:7788","token":"tb"}]}"#,
            0o600,
        );
        let auth = NodeAuth::load(d.path());
        assert_eq!(auth.token_for("a", "http://a:7788"), Some("ta"));
        assert_eq!(auth.token_for("b", "http://b:7788/"), Some("tb"));
        assert_eq!(auth.token_for("a", "http://b:7788"), None);
        assert_eq!(auth.token_for("b", "http://a:7788"), None);
        assert_eq!(auth.token_for("a", "http://a:7789"), None);
        assert_eq!(auth.token_for("a", "https://a:7788"), None);
        assert_eq!(auth.token_for("c", "http://a:7788"), None);
    }

    #[test]
    fn a_readable_or_broken_file_sends_nothing() {
        let d = tempfile::tempdir().unwrap();
        let good = r#"{"nodes":[{"name":"a","url":"http://a","token":"ta"}]}"#;
        write(d.path(), good, 0o644);
        assert_eq!(NodeAuth::load(d.path()).token_for("a", "http://a"), None);
        write(d.path(), r#"{"nodes":[{"name":"a","token":"ta"}]}"#, 0o600);
        assert_eq!(NodeAuth::load(d.path()).token_for("a", "http://a"), None);
        write(d.path(), good, 0o600);
        assert_eq!(
            NodeAuth::load(d.path()).token_for("a", "http://a"),
            Some("ta")
        );
    }
}
