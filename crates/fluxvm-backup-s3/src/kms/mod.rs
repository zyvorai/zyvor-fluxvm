// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Envelope encryption for backups: a fresh 256-bit data key per backup
//! encrypts that backup's layers (the format in [`crate::crypto`] is
//! unchanged), and a key-encryption key (KEK) that never leaves a KMS wraps the data key. The wrapped
//! key, the id of the KEK that wrapped it and the encryption context travel in the manifest.
//!
//! Drivers implement [`KeyWrap`]: `local` (a KEK in a file; tests and air-gapped hosts), `aws-kms`,
//! `gcp-kms` and `azure-keyvault`. All fail closed: a wrong key, a changed context, a damaged wrapped
//! key or an unreachable KMS is an error, never plaintext and never a silent fallback.
//!
//! Nothing here logs or prints key material. [`DataKey`] zeroizes on drop and has a redacting `Debug`.
//! This is best effort: the HTTP response buffers and the AES key schedule are not zeroized.

pub mod aws;
pub mod azure;
pub mod gcp;
pub mod local;
pub mod tokens;

use crate::creds::{Clock, EnvLookup, SystemClock, process_env};
use crate::http::RetryPolicy;
use crate::manifest::LayerEncryption;
use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use base64::Engine;
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use zeroize::Zeroizing;

/// The authenticated context bound to a wrapped key (AWS encryption context, GCP additional
/// authenticated data, the local driver's AEAD data, a hash inside the Azure payload).
pub type Context = BTreeMap<String, String>;

pub const PURPOSE_KEY: &str = "fluxvm:purpose";
pub const OBJECT_KEY: &str = "fluxvm:object";
pub const BACKUP_PURPOSE: &str = "backup-data-key";

/// The context for the data key of the backup stored under `object_id` (its key directory).
pub fn object_context(object_id: &str) -> Context {
    Context::from([
        (PURPOSE_KEY.to_string(), BACKUP_PURPOSE.to_string()),
        (OBJECT_KEY.to_string(), object_id.to_string()),
    ])
}

/// The context bytes every driver authenticates: sorted JSON.
pub fn canonical_context(ctx: &Context) -> Vec<u8> {
    serde_json::to_vec(ctx).expect("a string map serializes")
}

/// A 256-bit data key. Zeroized on drop; never printed.
#[derive(Clone)]
pub struct DataKey(Zeroizing<[u8; 32]>);

impl DataKey {
    pub fn random() -> Self {
        let mut k = Zeroizing::new([0u8; 32]);
        rand::rng().fill_bytes(&mut k[..]);
        Self(k)
    }

    pub fn from_bytes(b: &[u8]) -> Result<Self> {
        let k: [u8; 32] = b
            .try_into()
            .map_err(|_| anyhow::anyhow!("data key is {} bytes, want 32", b.len()))?;
        Ok(Self(Zeroizing::new(k)))
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    fn ct_eq(&self, other: &DataKey) -> bool {
        self.0
            .iter()
            .zip(other.0.iter())
            .fold(0u8, |a, (x, y)| a | (x ^ y))
            == 0
    }
}

impl std::fmt::Debug for DataKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DataKey(<redacted>)")
    }
}

/// A data key as stored in a manifest: ciphertext only, safe to keep next to the data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WrappedKey {
    /// `local`, `aws-kms`, `gcp-kms` or `azure-keyvault`.
    pub provider: String,
    /// The KEK that wrapped it, as the service reported it (AWS key ARN, GCP key version name, Key Vault
    /// key id, the local key id). Restores use this, not the current configuration, so old backups keep
    /// opening after the configured key changes.
    pub key_id: String,
    /// The wrapped key (base64; base64url for Key Vault).
    pub wrapped: String,
    /// The context it was wrapped under. A restore compares it with the context it computes from where
    /// the object lives, and the KMS authenticates it again.
    pub context: Context,
    /// Wrapping algorithm where the service needs one (Key Vault).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub algorithm: Option<String>,
}

/// A key-encryption key that can wrap and unwrap 256-bit data keys.
#[async_trait]
pub trait KeyWrap: Send + Sync {
    fn provider(&self) -> &'static str;
    /// A secret-free description for logs and `doctor`.
    fn describe(&self) -> String;

    /// A fresh data key and its wrapped form. The default draws 32 random bytes locally and wraps them;
    /// AWS overrides it with `GenerateDataKey`, so the plaintext never needs a second call.
    async fn generate(&self, ctx: &Context) -> Result<(DataKey, WrappedKey)> {
        let key = DataKey::random();
        let wrapped = self.wrap(&key, ctx).await?;
        Ok((key, wrapped))
    }

    async fn wrap(&self, key: &DataKey, ctx: &Context) -> Result<WrappedKey>;

    /// The data key, or an error: wrong KEK, tampered ciphertext, changed context, denied access.
    async fn unwrap(&self, wrapped: &WrappedKey, ctx: &Context) -> Result<DataKey>;
}

/// Which KEK, and how to reach it. The `encryption.kms` block of a backup target or request.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "driver", rename_all = "kebab-case")]
pub enum KmsConfig {
    Local(local::LocalConfig),
    AwsKms(aws::AwsKmsConfig),
    GcpKms(gcp::GcpKmsConfig),
    AzureKeyvault(azure::AzureKeyVaultConfig),
}

impl KmsConfig {
    pub fn open(&self) -> Result<Arc<dyn KeyWrap>> {
        self.open_with(Arc::new(SystemClock), RetryPolicy::default(), process_env())
    }

    pub fn open_with(
        &self,
        clock: Arc<dyn Clock>,
        retry: RetryPolicy,
        env: EnvLookup,
    ) -> Result<Arc<dyn KeyWrap>> {
        Ok(match self {
            KmsConfig::Local(c) => Arc::new(local::LocalWrap::new(c.clone())),
            KmsConfig::AwsKms(c) => Arc::new(aws::AwsKms::new(c.clone(), clock, retry, env)?),
            KmsConfig::GcpKms(c) => Arc::new(gcp::GcpKms::new(c.clone(), clock, retry, env)?),
            KmsConfig::AzureKeyvault(c) => {
                Arc::new(azure::AzureKeyVault::new(c.clone(), clock, retry, env)?)
            }
        })
    }

    /// Problems found without any network. Never includes a secret value.
    pub fn check_config(&self) -> Vec<String> {
        self.check_config_with(&process_env())
    }

    pub fn check_config_with(&self, env: &EnvLookup) -> Vec<String> {
        match self {
            KmsConfig::Local(c) => c.check_config(),
            KmsConfig::AwsKms(c) => c.check_config(env),
            KmsConfig::GcpKms(c) => c.check_config(env),
            KmsConfig::AzureKeyvault(c) => c.check_config(env),
        }
    }

    pub fn describe(&self) -> String {
        match self {
            KmsConfig::Local(c) => format!("local KEK {} ({})", c.key_id, c.key_file.display()),
            KmsConfig::AwsKms(c) => format!("AWS KMS key {} in {}", c.key_id, c.region),
            KmsConfig::GcpKms(c) => format!("Cloud KMS key {}", c.key_id),
            KmsConfig::AzureKeyvault(c) => format!("Key Vault {} key {}", c.vault, c.key_name),
        }
    }

    /// A wrap/unwrap round trip of 32 random bytes under a throwaway context. The only call here that
    /// touches the network (except for the local driver, which touches only its key file).
    pub async fn probe(&self) -> Result<KmsProbe> {
        probe_kms(self.open()?.as_ref()).await
    }
}

/// What a probe did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KmsProbe {
    pub provider: String,
    pub key_id: String,
}

/// Wraps and unwraps 32 random bytes under a context nothing else uses, and checks they match.
pub async fn probe_kms(kw: &dyn KeyWrap) -> Result<KmsProbe> {
    let mut rnd = [0u8; 8];
    rand::rng().fill_bytes(&mut rnd);
    let ctx = Context::from([
        (PURPOSE_KEY.to_string(), "probe".to_string()),
        (
            OBJECT_KEY.to_string(),
            format!("probe-{}", hex::encode(rnd)),
        ),
    ]);
    let key = DataKey::random();
    let wrapped = kw.wrap(&key, &ctx).await.context("probe: wrap")?;
    let back = kw.unwrap(&wrapped, &ctx).await.context("probe: unwrap")?;
    if !key.ct_eq(&back) {
        bail!("probe: the unwrapped key differs from the key that was wrapped");
    }
    Ok(KmsProbe {
        provider: wrapped.provider,
        key_id: wrapped.key_id,
    })
}

/// A new data key for the backup stored under `object_id`, and the manifest entry that describes it.
pub async fn seal_new(kw: &dyn KeyWrap, object_id: &str) -> Result<(DataKey, LayerEncryption)> {
    let ctx = object_context(object_id);
    let (key, wrapped) = kw
        .generate(&ctx)
        .await
        .with_context(|| format!("wrapping a data key with {}", kw.describe()))?;
    Ok((
        key,
        LayerEncryption {
            algorithm: crate::crypto::ALGORITHM.into(),
            key_id: wrapped.key_id.clone(),
            wrapped_key: Some(wrapped),
        },
    ))
}

/// Unwraps the data key a manifest entry names, for the backup stored under `object_id`. The context
/// is computed from where the object lives, not trusted from the manifest, so a layer copied under
/// another backup's manifest does not open.
pub async fn open_key(kw: &dyn KeyWrap, enc: &LayerEncryption, object_id: &str) -> Result<DataKey> {
    let wrapped = enc.wrapped_key.as_ref().with_context(|| {
        format!(
            "layer is encrypted with caller-supplied key {:?}, not a KMS-wrapped key",
            enc.key_id
        )
    })?;
    if wrapped.provider != kw.provider() {
        bail!(
            "the backup's data key was wrapped by {}, but the configured driver is {}",
            wrapped.provider,
            kw.provider()
        );
    }
    let expected = object_context(object_id);
    if wrapped.context != expected {
        bail!(
            "encryption context mismatch: the manifest says {:?}, this object needs {:?}",
            wrapped.context,
            expected
        );
    }
    kw.unwrap(wrapped, &expected).await.with_context(|| {
        format!(
            "unwrapping the data key of {object_id} (key {})",
            wrapped.key_id
        )
    })
}

/// Re-wraps `enc` with the configured key under `new_object_id`: unwrap with the recorded key, wrap
/// with the current one. The layers do not change, only the manifest entry does.
pub async fn rewrap(
    kw: &dyn KeyWrap,
    enc: &LayerEncryption,
    object_id: &str,
    new_object_id: &str,
) -> Result<LayerEncryption> {
    let key = open_key(kw, enc, object_id).await?;
    let wrapped = kw
        .wrap(&key, &object_context(new_object_id))
        .await
        .context("re-wrapping the data key")?;
    Ok(LayerEncryption {
        algorithm: enc.algorithm.clone(),
        key_id: wrapped.key_id.clone(),
        wrapped_key: Some(wrapped),
    })
}

/// Unwraps each distinct wrapped key once per restore, however many layers share it.
pub struct Opener {
    kw: Arc<dyn KeyWrap>,
    cache: tokio::sync::Mutex<HashMap<String, DataKey>>,
}

impl Opener {
    pub fn new(kw: Arc<dyn KeyWrap>) -> Self {
        Self {
            kw,
            cache: Default::default(),
        }
    }

    pub async fn open(&self, enc: &LayerEncryption, object_id: &str) -> Result<DataKey> {
        let id = enc
            .wrapped_key
            .as_ref()
            .map(|w| format!("{object_id}\0{}\0{}", w.key_id, w.wrapped));
        if let Some(id) = &id
            && let Some(k) = self.cache.lock().await.get(id)
        {
            return Ok(k.clone());
        }
        let key = open_key(self.kw.as_ref(), enc, object_id).await?;
        if let Some(id) = id {
            self.cache.lock().await.insert(id, key.clone());
        }
        Ok(key)
    }
}

/// How a restore or verify finds the data key of an encrypted layer.
pub enum LayerKeys {
    /// A caller-supplied key, as before KMS support.
    Raw {
        key_id: String,
        key: DataKey,
    },
    Kms(Opener),
}

impl LayerKeys {
    pub async fn data_key(&self, enc: &LayerEncryption, object_id: &str) -> Result<DataKey> {
        match self {
            LayerKeys::Raw { key_id, key } => {
                if enc.wrapped_key.is_some() {
                    bail!(
                        "layer's key is KMS-wrapped (key {:?}); configure the KMS instead of a raw key",
                        enc.key_id
                    );
                }
                if *key_id != enc.key_id {
                    bail!(
                        "layer is encrypted with key {:?}, not {:?}",
                        enc.key_id,
                        key_id
                    );
                }
                Ok(key.clone())
            }
            LayerKeys::Kms(o) => o.open(enc, object_id).await,
        }
    }
}

/// The object id (backup directory) of a manifest stored at `manifest_key`.
pub fn object_id_of_manifest(manifest_key: &str) -> &str {
    manifest_key
        .rsplit_once('/')
        .map(|(d, _)| d)
        .unwrap_or_default()
}

/// The `encryption.kms` block of a backup target file, if there is one. The target itself parses
/// without it, so unencrypted targets are untouched.
pub fn kms_from_target_json(data: &[u8]) -> Result<Option<KmsConfig>> {
    let v: serde_json::Value = serde_json::from_slice(data).context("parsing target JSON")?;
    let Some(enc) = v.get("encryption") else {
        return Ok(None);
    };
    let Some(kms) = enc.get("kms") else {
        bail!("encryption block has no \"kms\" key");
    };
    serde_json::from_value(kms.clone())
        .map(Some)
        .map_err(|e| anyhow::anyhow!("encryption.kms: {e}"))
}

pub(crate) fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

pub(crate) fn unb64(s: &str, what: &str) -> Result<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(s.trim())
        .with_context(|| format!("{what} is not base64"))
}

/// Cuts a service error message to something safe to print.
pub(crate) fn short(s: &str) -> String {
    let s: String = s.chars().filter(|c| !c.is_control()).take(200).collect();
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_key_debug_is_redacted_and_lengths_are_checked() {
        let k = DataKey::from_bytes(&[7u8; 32]).unwrap();
        assert_eq!(format!("{k:?}"), "DataKey(<redacted>)");
        assert!(DataKey::from_bytes(&[1u8; 31]).is_err());
    }

    #[test]
    fn context_is_canonical_and_object_id_comes_from_the_manifest_key() {
        let c = object_context("a/b/c1/00000001-b1");
        let json = String::from_utf8(canonical_context(&c)).unwrap();
        assert_eq!(
            json,
            r#"{"fluxvm:object":"a/b/c1/00000001-b1","fluxvm:purpose":"backup-data-key"}"#
        );
        assert_eq!(
            object_id_of_manifest("a/b/c1/00000001-b1/manifest.json"),
            "a/b/c1/00000001-b1"
        );
    }

    #[test]
    fn target_json_without_an_encryption_block_has_no_kms() {
        assert!(
            kms_from_target_json(br#"{"type":"dir","path":"/x"}"#)
                .unwrap()
                .is_none()
        );
        let c = kms_from_target_json(
            br#"{"type":"dir","path":"/x","encryption":{"kms":{"driver":"local","keyId":"k1","keyFile":"/k"}}}"#,
        )
        .unwrap()
        .unwrap();
        assert!(matches!(c, KmsConfig::Local(_)));
        assert!(kms_from_target_json(br#"{"encryption":{"key":"x"}}"#).is_err());
        assert!(kms_from_target_json(br#"{"encryption":{"kms":{"driver":"nope"}}}"#).is_err());
    }
}
