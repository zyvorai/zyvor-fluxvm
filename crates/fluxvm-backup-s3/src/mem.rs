// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! An in-memory object store, for hermetic tests of code that reads backup chains.

use crate::{DeleteOutcome, ObjectMeta, ObjectStore, PutOptions};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

#[derive(Default)]
pub struct MemStore {
    objects: Mutex<BTreeMap<String, Vec<u8>>>,
}

impl MemStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Vec<u8>>> {
        self.objects.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Keys currently stored, sorted.
    pub fn keys(&self) -> Vec<String> {
        self.lock().keys().cloned().collect()
    }

    /// Replaces an object's bytes without going through the trait; tests use it to corrupt one.
    pub fn overwrite(&self, key: &str, data: Vec<u8>) {
        self.lock().insert(key.to_string(), data);
    }
}

#[async_trait]
impl ObjectStore for MemStore {
    async fn put_file(&self, key: &str, path: &Path, _opts: &PutOptions) -> Result<()> {
        let data = tokio::fs::read(path)
            .await
            .with_context(|| format!("reading {}", path.display()))?;
        self.lock().insert(key.to_string(), data);
        Ok(())
    }

    async fn put_bytes(&self, key: &str, data: Vec<u8>, _opts: &PutOptions) -> Result<()> {
        self.lock().insert(key.to_string(), data);
        Ok(())
    }

    async fn get_file(&self, key: &str, dest: &Path) -> Result<()> {
        let data = self.get_bytes(key).await?;
        tokio::fs::write(dest, data)
            .await
            .with_context(|| format!("writing {}", dest.display()))
    }

    async fn get_bytes(&self, key: &str) -> Result<Vec<u8>> {
        match self.lock().get(key) {
            Some(d) => Ok(d.clone()),
            None => bail!("object {key} not found"),
        }
    }

    async fn get_range(&self, key: &str, start: u64, len: u64) -> Result<Vec<u8>> {
        let d = self.get_bytes(key).await?;
        let s = (start as usize).min(d.len());
        Ok(d[s..(s + len as usize).min(d.len())].to_vec())
    }

    async fn head(&self, key: &str) -> Result<Option<ObjectMeta>> {
        Ok(self.lock().get(key).map(|d| ObjectMeta {
            key: key.to_string(),
            size: d.len() as u64,
        }))
    }

    async fn list(&self, prefix: &str) -> Result<Vec<ObjectMeta>> {
        Ok(self
            .lock()
            .iter()
            .filter(|(k, _)| k.starts_with(prefix))
            .map(|(k, d)| ObjectMeta {
                key: k.clone(),
                size: d.len() as u64,
            })
            .collect())
    }

    async fn delete(&self, key: &str) -> Result<DeleteOutcome> {
        Ok(match self.lock().remove(key) {
            Some(_) => DeleteOutcome::Deleted,
            None => DeleteOutcome::NotFound,
        })
    }
}
