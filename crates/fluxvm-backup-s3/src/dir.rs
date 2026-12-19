// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! A directory as an object store: keys map to files below `root`.

use crate::{DeleteOutcome, ObjectMeta, ObjectStore, PutOptions};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use std::path::{Path, PathBuf};

pub struct DirStore {
    root: PathBuf,
}

impl DirStore {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    fn path(&self, key: &str) -> Result<PathBuf> {
        if key.is_empty()
            || key.starts_with('/')
            || key
                .split('/')
                .any(|s| s.is_empty() || s == "." || s == "..")
        {
            bail!("invalid object key {key:?}");
        }
        Ok(self.root.join(key))
    }

    /// Writes via a temp file and rename, so a reader never sees half an
    /// object.
    async fn write(&self, key: &str, write: impl AsyncFnOnce(&Path) -> Result<()>) -> Result<()> {
        let dst = self.path(key)?;
        if let Some(dir) = dst.parent() {
            tokio::fs::create_dir_all(dir)
                .await
                .with_context(|| format!("creating {}", dir.display()))?;
        }
        let mut tmp = dst.clone().into_os_string();
        tmp.push(".part");
        let tmp = PathBuf::from(tmp);
        write(&tmp).await?;
        tokio::fs::rename(&tmp, &dst)
            .await
            .with_context(|| format!("storing {}", dst.display()))
    }
}

#[async_trait]
impl ObjectStore for DirStore {
    async fn put_file(&self, key: &str, path: &Path, _opts: &PutOptions) -> Result<()> {
        self.write(key, async |tmp| {
            tokio::fs::copy(path, tmp)
                .await
                .with_context(|| format!("copying {}", path.display()))?;
            Ok(())
        })
        .await
    }

    async fn put_bytes(&self, key: &str, data: Vec<u8>, _opts: &PutOptions) -> Result<()> {
        self.write(key, async |tmp| {
            tokio::fs::write(tmp, &data).await?;
            Ok(())
        })
        .await
    }

    async fn get_file(&self, key: &str, dest: &Path) -> Result<()> {
        let src = self.path(key)?;
        tokio::fs::copy(&src, dest)
            .await
            .with_context(|| format!("reading object {key}"))?;
        Ok(())
    }

    async fn get_bytes(&self, key: &str) -> Result<Vec<u8>> {
        tokio::fs::read(self.path(key)?)
            .await
            .with_context(|| format!("reading object {key}"))
    }

    async fn get_range(&self, key: &str, start: u64, len: u64) -> Result<Vec<u8>> {
        use tokio::io::{AsyncReadExt, AsyncSeekExt};
        let mut f = tokio::fs::File::open(self.path(key)?)
            .await
            .with_context(|| format!("reading object {key}"))?;
        f.seek(std::io::SeekFrom::Start(start)).await?;
        let mut out = Vec::new();
        f.take(len).read_to_end(&mut out).await?;
        Ok(out)
    }

    async fn head(&self, key: &str) -> Result<Option<ObjectMeta>> {
        match tokio::fs::metadata(self.path(key)?).await {
            Ok(m) if m.is_file() => Ok(Some(ObjectMeta {
                key: key.to_string(),
                size: m.len(),
            })),
            Ok(_) => Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("stat object {key}")),
        }
    }

    async fn list(&self, prefix: &str) -> Result<Vec<ObjectMeta>> {
        let root = self.root.clone();
        let prefix = prefix.to_string();
        tokio::task::spawn_blocking(move || {
            fn walk(dir: &Path, rel: &str, out: &mut Vec<ObjectMeta>) -> std::io::Result<()> {
                let rd = match std::fs::read_dir(dir) {
                    Ok(r) => r,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                    Err(e) => return Err(e),
                };
                for e in rd {
                    let e = e?;
                    let name = e.file_name().to_string_lossy().into_owned();
                    let key = if rel.is_empty() {
                        name
                    } else {
                        format!("{rel}/{name}")
                    };
                    let meta = e.metadata()?;
                    if meta.is_dir() {
                        walk(&e.path(), &key, out)?;
                    } else if !key.ends_with(".part") {
                        out.push(ObjectMeta {
                            key,
                            size: meta.len(),
                        });
                    }
                }
                Ok(())
            }
            let mut out = vec![];
            walk(&root, "", &mut out)?;
            out.retain(|m| m.key.starts_with(&prefix));
            out.sort_by(|a, b| a.key.cmp(&b.key));
            Ok(out)
        })
        .await?
    }

    async fn delete(&self, key: &str) -> Result<DeleteOutcome> {
        match tokio::fs::remove_file(self.path(key)?).await {
            Ok(()) => Ok(DeleteOutcome::Deleted),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(DeleteOutcome::NotFound),
            Err(e) => Err(e).with_context(|| format!("deleting object {key}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stores_reads_and_deletes_objects() {
        let dir = tempfile::tempdir().unwrap();
        let s = DirStore::new(dir.path().to_path_buf());
        s.put_bytes("a/b/manifest.json", b"{}".to_vec(), &PutOptions::default())
            .await
            .unwrap();
        assert_eq!(s.get_bytes("a/b/manifest.json").await.unwrap(), b"{}");
        assert_eq!(
            s.delete("a/b/manifest.json").await.unwrap(),
            DeleteOutcome::Deleted
        );
        assert_eq!(
            s.delete("a/b/manifest.json").await.unwrap(),
            DeleteOutcome::NotFound
        );
        assert!(s.get_bytes("../etc/passwd").await.is_err());
    }

    #[tokio::test]
    async fn heads_ranges_and_lists() {
        let dir = tempfile::tempdir().unwrap();
        let s = DirStore::new(dir.path().to_path_buf());
        let o = PutOptions::default();
        s.put_bytes("a/x", b"0123456789".to_vec(), &o)
            .await
            .unwrap();
        s.put_bytes("a/b/y", b"yy".to_vec(), &o).await.unwrap();
        s.put_bytes("z", b"z".to_vec(), &o).await.unwrap();
        assert_eq!(s.get_range("a/x", 3, 4).await.unwrap(), b"3456");
        assert_eq!(s.get_range("a/x", 8, 10).await.unwrap(), b"89");
        assert_eq!(s.head("a/x").await.unwrap().unwrap().size, 10);
        assert!(s.head("nope").await.unwrap().is_none());
        let keys: Vec<_> = s
            .list("a/")
            .await
            .unwrap()
            .into_iter()
            .map(|m| m.key)
            .collect();
        assert_eq!(keys, vec!["a/b/y", "a/x"]);
        assert_eq!(s.list("").await.unwrap().len(), 3);
    }
}
