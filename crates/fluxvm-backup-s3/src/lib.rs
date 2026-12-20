// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Where changed-block-tracking backups live: one manifest per backup and
//! one qcow2 layer per disk, in an S3-compatible bucket (or a directory).
//!
//! A chain is a full backup followed by incrementals, each layer holding
//! only the clusters that changed since its parent. Keys are
//! `<prefix>/<chain>/<sequence>-<backup>/{manifest.json,<disk>.qcow2}`, so a
//! listing sorts by sequence.

pub mod azure;
pub mod creds;
pub mod crypto;
pub mod dir;
mod http;
pub mod kms;
pub mod manifest;
pub mod mem;
pub mod s3;
#[cfg(test)]
mod testutil;
pub mod verify;

pub use manifest::{DiskLayer, LayerEncryption, Manifest, ManifestKind, ParentRef};

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// What happened to a delete.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeleteOutcome {
    Deleted,
    /// Already gone.
    NotFound,
    /// Object Lock retention hasn't expired.
    RetentionHeld,
}

/// Write options for one object.
#[derive(Debug, Clone, Default)]
pub struct PutOptions {
    /// S3 Object Lock COMPLIANCE retention: the object can't be deleted or
    /// overwritten before this instant, by anyone.
    pub retain_until: Option<chrono::DateTime<chrono::Utc>>,
}

/// An object's key and size, as `head` and `list` report them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectMeta {
    pub key: String,
    pub size: u64,
}

/// An object store holding backup layers and manifests.
#[async_trait]
pub trait ObjectStore: Send + Sync {
    async fn put_file(&self, key: &str, path: &Path, opts: &PutOptions) -> Result<()>;
    async fn put_bytes(&self, key: &str, data: Vec<u8>, opts: &PutOptions) -> Result<()>;
    async fn get_file(&self, key: &str, dest: &Path) -> Result<()>;
    async fn get_bytes(&self, key: &str) -> Result<Vec<u8>>;
    /// `len` bytes from offset `start` (fewer at the end of the object).
    async fn get_range(&self, key: &str, start: u64, len: u64) -> Result<Vec<u8>>;
    /// The object's size, or `None` when it does not exist.
    async fn head(&self, key: &str) -> Result<Option<ObjectMeta>>;
    /// Every object whose key starts with `prefix`, sorted by key.
    async fn list(&self, prefix: &str) -> Result<Vec<ObjectMeta>>;
    async fn delete(&self, key: &str) -> Result<DeleteOutcome>;
}

/// A backup destination as callers describe it. Credentials and keys travel
/// with each request and are never written to disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Target {
    S3(s3::S3Target),
    /// Azure Blob Storage block blobs, with SharedKey or SAS authorisation.
    #[serde(rename = "azure_blob", alias = "azureblob")]
    AzureBlob(azure::AzureTarget),
    /// A local or mounted directory; mainly for tests and air-gapped hosts.
    Dir {
        path: std::path::PathBuf,
    },
}

impl Target {
    pub fn open(&self) -> Result<Box<dyn ObjectStore>> {
        Ok(match self {
            Target::S3(t) => Box::new(s3::S3Store::new(t.clone())?),
            Target::AzureBlob(t) => Box::new(azure::AzureStore::new(t.clone())?),
            Target::Dir { path } => Box::new(dir::DirStore::new(path.clone())),
        })
    }

    /// Configuration problems that need no network (malformed URLs, missing keys, unset variables,
    /// an unreadable token file). Empty when the target looks usable. Never includes secret values.
    pub fn check_config(&self) -> Vec<String> {
        self.check_config_with(&creds::process_env())
    }

    pub fn check_config_with(&self, env: &creds::EnvLookup) -> Vec<String> {
        match self {
            Target::S3(t) => t.check_config(env),
            Target::AzureBlob(t) => t.check_config(),
            Target::Dir { path } => {
                if path.is_dir() {
                    vec![]
                } else {
                    vec![format!("{} is not a directory", path.display())]
                }
            }
        }
    }

    /// A short, secret-free description for logs and `doctor`.
    pub fn describe(&self) -> String {
        match self {
            Target::S3(t) => format!(
                "{} bucket {} at {} (credentials: {})",
                match t.flavor {
                    s3::S3Flavor::Aws => "S3",
                    s3::S3Flavor::Gcs => "GCS interoperability",
                },
                t.bucket,
                t.endpoint,
                match &t.credentials {
                    creds::CredentialSource::Static => "static keys",
                    creds::CredentialSource::Env { .. } => "environment",
                    creds::CredentialSource::SharedFile { .. } => "shared credentials file",
                    creds::CredentialSource::WebIdentity { .. } => "web identity",
                    creds::CredentialSource::InstanceMetadata { .. } => "instance metadata",
                }
            ),
            Target::AzureBlob(t) => format!(
                "Azure Blob container {} in account {} ({})",
                t.container,
                t.account,
                if t.account_key.is_some() {
                    "SharedKey"
                } else {
                    "SAS"
                }
            ),
            Target::Dir { path } => format!("directory {}", path.display()),
        }
    }

    /// Writes a tiny object, reads it back, and deletes it. This is the only call here that touches the network.
    pub async fn probe(&self) -> Result<ProbeReport> {
        let store = self.open()?;
        probe_store(store.as_ref()).await
    }
}

/// What a probe did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProbeReport {
    pub key: String,
    pub bytes: usize,
}

/// Put, head, get and delete one tiny object under `.fluxvm-probe/`.
pub async fn probe_store(store: &dyn ObjectStore) -> Result<ProbeReport> {
    use rand::Rng;
    let mut rnd = [0u8; 8];
    rand::rng().fill_bytes(&mut rnd);
    let key = format!(".fluxvm-probe/{}", hex::encode(rnd));
    let body = format!("fluxvm object-store probe {}", hex::encode(rnd)).into_bytes();
    store
        .put_bytes(&key, body.clone(), &PutOptions::default())
        .await
        .context("probe: put")?;
    let result = async {
        match store.head(&key).await.context("probe: head")? {
            Some(m) if m.size == body.len() as u64 => {}
            Some(m) => bail!(
                "probe: stored {} bytes but head reports {}",
                body.len(),
                m.size
            ),
            None => bail!("probe: object missing right after put"),
        }
        let got = store.get_bytes(&key).await.context("probe: get")?;
        if got != body {
            bail!("probe: read back different bytes than were written");
        }
        Ok(())
    }
    .await;
    // Always try to clean up, and say so if the delete is what failed.
    let deleted = store.delete(&key).await.context("probe: delete");
    result?;
    deleted?;
    Ok(ProbeReport {
        key,
        bytes: body.len(),
    })
}

/// Validates one `/`-separated key segment chosen by a caller (prefix
/// parts, chain and backup ids): no empty, `.`/`..`, or unusual bytes.
pub fn validate_key_segment(what: &str, s: &str) -> Result<()> {
    let ok = !s.is_empty()
        && s.len() <= 128
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if !ok {
        anyhow::bail!("invalid {what} {s:?}: use 1-128 of [A-Za-z0-9._-]");
    }
    Ok(())
}

/// Validates a caller-chosen key prefix (`a/b/c`, each segment checked).
pub fn validate_prefix(prefix: &str) -> Result<()> {
    for seg in prefix.split('/') {
        validate_key_segment("key prefix segment", seg)?;
    }
    Ok(())
}

/// The key directory of one backup.
pub fn backup_dir(prefix: &str, chain_id: &str, sequence: u64, backup_id: &str) -> String {
    format!("{prefix}/{chain_id}/{sequence:08}-{backup_id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_sort_by_sequence_and_reject_traversal() {
        assert_eq!(
            backup_dir("ns/db/uid", "c1", 7, "b-9"),
            "ns/db/uid/c1/00000007-b-9"
        );
        assert!(validate_prefix("ns/db/uid").is_ok());
        assert!(validate_prefix("ns/../x").is_err());
        assert!(validate_prefix("ns//x").is_err());
        assert!(validate_key_segment("chain", "a b").is_err());
    }

    #[tokio::test]
    async fn probe_round_trips_and_cleans_up() {
        let m = mem::MemStore::new();
        let r = probe_store(&m).await.unwrap();
        assert!(r.key.starts_with(".fluxvm-probe/"));
        assert!(m.keys().is_empty(), "the probe object is deleted");
        let d = tempfile::tempdir().unwrap();
        let t = Target::Dir {
            path: d.path().into(),
        };
        assert!(t.check_config().is_empty());
        t.probe().await.unwrap();
        assert!(
            !Target::Dir {
                path: d.path().join("nope")
            }
            .check_config()
            .is_empty()
        );
    }

    #[test]
    fn target_json_selects_the_backend() {
        let t: Target = serde_json::from_str(
            r#"{"type":"azure_blob","account":"a","container":"c","accountKey":"AAAA"}"#,
        )
        .unwrap();
        assert!(matches!(t, Target::AzureBlob(_)));
        assert!(t.describe().contains("Azure Blob container c"));
        let t: Target = serde_json::from_str(
            r#"{"type":"s3","endpoint":"https://storage.googleapis.com","bucket":"b","region":"auto","flavor":"gcs","accessKeyId":"A","secretAccessKey":"S"}"#,
        )
        .unwrap();
        assert!(t.describe().starts_with("GCS interoperability bucket b"));
        assert!(!t.describe().contains('S') || !t.describe().contains("secret"));
    }
}
