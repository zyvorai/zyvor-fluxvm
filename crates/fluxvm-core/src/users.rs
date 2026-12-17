// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The users file behind `fluxctl user` (`auth.users_file`): `[[users]]` tables with `name`, `role`,
//! `password_hash` and an optional `tenant`. Only hashes live here; it is written with mode 0600 through a
//! temporary file and a rename, so a reader never sees half a file.

use crate::config::AuthUser;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    users: Vec<AuthUser>,
}

/// A user name is 1 to 64 characters of letters, digits, `.`, `_`, `-` and `@`.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '@'))
}

/// The users in the file; a missing file is an empty list.
pub fn load(path: &Path) -> Result<Vec<AuthUser>> {
    match std::fs::read_to_string(path) {
        Ok(raw) => {
            let f: File = toml::from_str(&raw)
                .with_context(|| format!("parsing users file {}", path.display()))?;
            Ok(f.users)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("reading users file {}", path.display())),
    }
}

/// Writes the whole list, mode 0600, atomically.
pub fn save(path: &Path, users: &[AuthUser]) -> Result<()> {
    use std::io::Write as _;
    let body = toml::to_string_pretty(&File {
        users: users.to_vec(),
    })?;
    let text = format!(
        "# FluxVM Studio users. Written by `fluxctl user`; holds password hashes only, never passwords.\n{body}"
    );
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let tmp = dir.join(format!(
        ".{}.tmp{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("users"),
        std::process::id()
    ));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(&tmp)
        .with_context(|| format!("writing {}", tmp.display()))?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Role;

    #[test]
    fn roundtrip_is_0600_and_holds_no_plaintext() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("users.toml");
        assert!(load(&p).unwrap().is_empty());
        let h = crate::passwd::hash_password("a long enough password").unwrap();
        save(
            &p,
            &[AuthUser {
                name: "alice".into(),
                role: Role::Admin,
                password_hash: h.clone(),
                tenant: None,
            }],
        )
        .unwrap();
        let got = load(&p).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].password_hash, h);
        let raw = std::fs::read_to_string(&p).unwrap();
        assert!(!raw.contains("a long enough password"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(
                std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn names() {
        assert!(valid_name("alice.o-1@x"));
        assert!(!valid_name(""));
        assert!(!valid_name("a b"));
        assert!(!valid_name("a\nb"));
        assert!(!valid_name(&"x".repeat(65)));
    }
}
