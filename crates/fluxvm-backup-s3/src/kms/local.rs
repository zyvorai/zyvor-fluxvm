// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The `local` driver: a KEK in a file (base64 of 32 bytes, the same format as a backup key file).
//! For tests and hosts with no cloud; the KEK is only as safe as the file's permissions.
//!
//! Wrapping is AES-256-GCM with a random nonce; the associated data binds the key id and the context.
//! `previous` lists retired KEKs so objects wrapped before a rotation still open.

use super::{Context, DataKey, KeyWrap, WrappedKey, b64, canonical_context, unb64};
use crate::crypto;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalConfig {
    /// Name stored with every wrapped key.
    pub key_id: String,
    pub key_file: PathBuf,
    /// Retired KEKs, kept so old backups restore.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub previous: Vec<LocalKeyRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalKeyRef {
    pub key_id: String,
    pub key_file: PathBuf,
}

impl LocalConfig {
    pub fn check_config(&self) -> Vec<String> {
        let mut out = vec![];
        if self.key_id.is_empty() {
            out.push("keyId is empty".into());
        }
        out.extend(check_file(&self.key_file, "keyFile"));
        for p in &self.previous {
            if p.key_id.is_empty() || p.key_id == self.key_id {
                out.push("a previous key needs its own non-empty keyId".into());
            }
            out.extend(check_file(&p.key_file, "previous keyFile"));
        }
        out
    }
}

fn check_file(path: &Path, what: &str) -> Vec<String> {
    let mut out = vec![];
    match std::fs::read_to_string(path) {
        Err(e) => out.push(format!("cannot read {what} {}: {e}", path.display())),
        Ok(s) => {
            if let Err(e) = crypto::parse_key(&s) {
                out.push(format!("{what} {}: {e}", path.display()));
            }
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(m) = std::fs::metadata(path)
            && m.permissions().mode() & 0o077 != 0
        {
            out.push(format!(
                "{what} {} is readable by group or others; chmod 600 it",
                path.display()
            ));
        }
    }
    out
}

pub struct LocalWrap {
    cfg: LocalConfig,
}

impl LocalWrap {
    pub fn new(cfg: LocalConfig) -> Self {
        Self { cfg }
    }

    fn kek(&self, key_id: &str) -> Result<Zeroizing<[u8; 32]>> {
        let file = if key_id == self.cfg.key_id {
            &self.cfg.key_file
        } else {
            &self
                .cfg
                .previous
                .iter()
                .find(|p| p.key_id == key_id)
                .with_context(|| format!("no local key with id {key_id:?} is configured"))?
                .key_file
        };
        let text = Zeroizing::new(
            std::fs::read_to_string(file)
                .with_context(|| format!("reading key file {}", file.display()))?,
        );
        Ok(Zeroizing::new(
            crypto::parse_key(&text).with_context(|| format!("key file {}", file.display()))?,
        ))
    }
}

fn aad(key_id: &str, ctx: &Context) -> Vec<u8> {
    let mut a = b"fluxvm-kms-local-v1\0".to_vec();
    a.extend_from_slice(key_id.as_bytes());
    a.push(0);
    a.extend_from_slice(&canonical_context(ctx));
    a
}

#[async_trait]
impl KeyWrap for LocalWrap {
    fn provider(&self) -> &'static str {
        "local"
    }

    fn describe(&self) -> String {
        format!("local KEK {}", self.cfg.key_id)
    }

    async fn wrap(&self, key: &DataKey, ctx: &Context) -> Result<WrappedKey> {
        let kek = self.kek(&self.cfg.key_id)?;
        let cipher = Aes256Gcm::new((&*kek).into());
        let mut nonce = [0u8; 12];
        rand::rng().fill_bytes(&mut nonce);
        let ct = cipher
            .encrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: key.as_bytes(),
                    aad: &aad(&self.cfg.key_id, ctx),
                },
            )
            .map_err(|_| anyhow::anyhow!("local wrap failed"))?;
        let mut blob = nonce.to_vec();
        blob.extend_from_slice(&ct);
        Ok(WrappedKey {
            provider: "local".into(),
            key_id: self.cfg.key_id.clone(),
            wrapped: b64(&blob),
            context: ctx.clone(),
            algorithm: None,
        })
    }

    async fn unwrap(&self, w: &WrappedKey, ctx: &Context) -> Result<DataKey> {
        let kek = self.kek(&w.key_id)?;
        let blob = unb64(&w.wrapped, "wrapped key")?;
        if blob.len() != 12 + 32 + 16 {
            bail!("wrapped key has the wrong length");
        }
        let (nonce, ct) = blob.split_at(12);
        let cipher = Aes256Gcm::new((&*kek).into());
        let nonce: [u8; 12] = nonce.try_into().expect("split at 12");
        let pt = Zeroizing::new(
            cipher
                .decrypt(
                    &Nonce::from(nonce),
                    Payload {
                        msg: ct,
                        aad: &aad(&w.key_id, ctx),
                    },
                )
                .map_err(|_| {
                    anyhow::anyhow!(
                        "the wrapped key failed authentication (wrong key, changed context or tampered data)"
                    )
                })?,
        );
        DataKey::from_bytes(&pt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kms::{object_context, open_key, seal_new};

    pub(crate) fn kek_file(dir: &Path, name: &str, byte: u8) -> PathBuf {
        use base64::Engine;
        let p = dir.join(name);
        std::fs::write(
            &p,
            base64::engine::general_purpose::STANDARD.encode([byte; 32]),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        p
    }

    fn wrapper(dir: &Path) -> LocalWrap {
        LocalWrap::new(LocalConfig {
            key_id: "kek-1".into(),
            key_file: kek_file(dir, "k1", 1),
            previous: vec![],
        })
    }

    #[tokio::test]
    async fn round_trips_and_binds_the_context() {
        let d = tempfile::tempdir().unwrap();
        let w = wrapper(d.path());
        let (key, enc) = seal_new(&w, "p/c/00000001-b").await.unwrap();
        assert_eq!(enc.key_id, "kek-1");
        let back = open_key(&w, &enc, "p/c/00000001-b").await.unwrap();
        assert_eq!(back.as_bytes(), key.as_bytes());
        // Another object id must not open it.
        let err = open_key(&w, &enc, "p/c/00000002-b").await.unwrap_err();
        assert!(format!("{err:#}").contains("context mismatch"), "{err:#}");
    }

    #[tokio::test]
    async fn tampering_with_the_blob_the_context_or_the_key_id_fails() {
        let d = tempfile::tempdir().unwrap();
        let w = wrapper(d.path());
        let ctx = object_context("o1");
        let key = DataKey::random();
        let good = w.wrap(&key, &ctx).await.unwrap();
        assert!(w.unwrap(&good, &ctx).await.is_ok());

        let mut raw = unb64(&good.wrapped, "").unwrap();
        raw[20] ^= 1;
        let bad = WrappedKey {
            wrapped: b64(&raw),
            ..good.clone()
        };
        assert!(
            w.unwrap(&bad, &ctx).await.is_err(),
            "flipped ciphertext byte"
        );

        assert!(
            w.unwrap(&good, &object_context("o2")).await.is_err(),
            "different context"
        );
        let unknown = WrappedKey {
            key_id: "other".into(),
            ..good.clone()
        };
        let err = w.unwrap(&unknown, &ctx).await.unwrap_err();
        assert!(err.to_string().contains("no local key"), "{err}");
        let short = WrappedKey {
            wrapped: b64(&raw[..20]),
            ..good
        };
        assert!(w.unwrap(&short, &ctx).await.is_err());
    }

    #[tokio::test]
    async fn rotation_new_writes_use_the_new_key_and_old_objects_still_open() {
        let d = tempfile::tempdir().unwrap();
        let old = wrapper(d.path());
        let (key_old, enc_old) = seal_new(&old, "o-old").await.unwrap();

        let rotated = LocalWrap::new(LocalConfig {
            key_id: "kek-2".into(),
            key_file: kek_file(d.path(), "k2", 2),
            previous: vec![LocalKeyRef {
                key_id: "kek-1".into(),
                key_file: d.path().join("k1"),
            }],
        });
        let (_, enc_new) = seal_new(&rotated, "o-new").await.unwrap();
        assert_eq!(enc_new.key_id, "kek-2");
        assert_eq!(
            open_key(&rotated, &enc_old, "o-old")
                .await
                .unwrap()
                .as_bytes(),
            key_old.as_bytes(),
            "an object wrapped by the retired key opens"
        );
        // Without the retired key listed, the old object fails closed.
        let forgot = LocalWrap::new(LocalConfig {
            key_id: "kek-2".into(),
            key_file: d.path().join("k2"),
            previous: vec![],
        });
        assert!(open_key(&forgot, &enc_old, "o-old").await.is_err());

        // Re-wrap moves the old object onto the new key; the retired key is then unneeded.
        let moved = crate::kms::rewrap(&rotated, &enc_old, "o-old", "o-old")
            .await
            .unwrap();
        assert_eq!(moved.key_id, "kek-2");
        assert_eq!(
            open_key(&forgot, &moved, "o-old").await.unwrap().as_bytes(),
            key_old.as_bytes()
        );
    }

    #[test]
    fn config_checks_find_missing_and_wrong_size_keys_without_printing_them() {
        let d = tempfile::tempdir().unwrap();
        let cfg = LocalConfig {
            key_id: "k".into(),
            key_file: d.path().join("missing"),
            previous: vec![],
        };
        assert!(cfg.check_config()[0].contains("cannot read keyFile"));
        let p = d.path().join("short");
        std::fs::write(&p, "c2VjcmV0LXZhbHVl").unwrap();
        let probs = LocalConfig { key_file: p, ..cfg }.check_config();
        assert!(
            probs.iter().any(|s| s.contains("bytes, want 32")),
            "{probs:?}"
        );
        assert!(!probs.join(" ").contains("c2VjcmV0"));
        assert!(
            LocalConfig {
                key_id: "k".into(),
                key_file: kek_file(d.path(), "ok", 3),
                previous: vec![]
            }
            .check_config()
            .is_empty()
        );
    }

    #[tokio::test]
    async fn probe_round_trips() {
        let d = tempfile::tempdir().unwrap();
        let cfg = KmsConfigForTest::local(d.path());
        let r = cfg.probe().await.unwrap();
        assert_eq!(r.provider, "local");
        assert_eq!(r.key_id, "kek-1");
    }

    struct KmsConfigForTest;
    impl KmsConfigForTest {
        fn local(dir: &Path) -> crate::kms::KmsConfig {
            crate::kms::KmsConfig::Local(LocalConfig {
                key_id: "kek-1".into(),
                key_file: kek_file(dir, "kp", 9),
                previous: vec![],
            })
        }
    }
}
