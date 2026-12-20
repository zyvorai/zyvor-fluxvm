// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The `gcp-kms` driver: Cloud KMS `cryptoKeys.encrypt` and `cryptoKeys.decrypt` over REST with an
//! OAuth bearer token from [`super::tokens`]. The object's context is the request's
//! `additionalAuthenticatedData`, so Cloud KMS refuses a ciphertext presented under another context.
//! The data key is 32 random bytes generated here and wrapped; Cloud KMS has no data-key call.

use super::tokens::{Cloud, GCP_SCOPE, TokenCache, TokenSource};
use super::{Context, DataKey, KeyWrap, WrappedKey, b64, canonical_context, short, unb64};
use crate::creds::{Clock, EnvLookup};
use crate::http::{RetryPolicy, send_retry};
use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

const DEFAULT_ENDPOINT: &str = "https://cloudkms.googleapis.com";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GcpKmsConfig {
    /// `projects/P/locations/L/keyRings/R/cryptoKeys/K` (a version suffix is ignored for new keys).
    pub key_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    pub token: TokenSource,
}

/// The crypto key part of a key or key version name, if it is well formed.
fn crypto_key_name(name: &str) -> Option<String> {
    let parts: Vec<&str> = name.split('/').collect();
    let shape = matches!(parts.len(), 8 | 10)
        && parts[0] == "projects"
        && parts[2] == "locations"
        && parts[4] == "keyRings"
        && parts[6] == "cryptoKeys"
        && (parts.len() == 8 || parts[8] == "cryptoKeyVersions");
    let chars = parts.iter().all(|p| {
        !p.is_empty()
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
            && *p != ".."
            && *p != "."
    });
    (shape && chars).then(|| parts[..8].join("/"))
}

impl GcpKmsConfig {
    pub fn check_config(&self, env: &EnvLookup) -> Vec<String> {
        let mut out = vec![];
        if crypto_key_name(&self.key_id).is_none() {
            out.push("keyId must look like projects/P/locations/L/keyRings/R/cryptoKeys/K".into());
        }
        if let Some(e) = &self.endpoint
            && !(e.starts_with("https://") || e.starts_with("http://"))
        {
            out.push("endpoint needs an http:// or https:// URL".into());
        }
        out.extend(self.token.check(Cloud::Gcp, env));
        out
    }
}

pub struct GcpKms {
    cfg: GcpKmsConfig,
    endpoint: String,
    http: reqwest::Client,
    tokens: TokenCache,
    retry: RetryPolicy,
}

impl GcpKms {
    pub fn new(
        cfg: GcpKmsConfig,
        clock: Arc<dyn Clock>,
        retry: RetryPolicy,
        env: EnvLookup,
    ) -> Result<Self> {
        if crypto_key_name(&cfg.key_id).is_none() {
            bail!("gcp-kms keyId must look like projects/P/locations/L/keyRings/R/cryptoKeys/K");
        }
        let endpoint = cfg
            .endpoint
            .clone()
            .unwrap_or_else(|| DEFAULT_ENDPOINT.into())
            .trim_end_matches('/')
            .to_string();
        let tokens = TokenCache::new(cfg.token.clone(), Cloud::Gcp, GCP_SCOPE, clock, retry, env)?;
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()?,
            endpoint,
            tokens,
            retry,
            cfg,
        })
    }

    async fn call(&self, key: &str, op: &str, body: Value) -> Result<Value> {
        let url = format!("{}/v1/{key}:{op}", self.endpoint);
        let payload = body.to_string();
        let mut refreshed = false;
        loop {
            let token = self.tokens.get().await?;
            let resp = send_retry(&self.retry, || {
                self.http
                    .post(&url)
                    .bearer_auth(&token)
                    .header("content-type", "application/json")
                    .body(payload.clone())
            })
            .await
            .with_context(|| format!("Cloud KMS {op}"))?;
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if status.is_success() {
                return serde_json::from_str(&text)
                    .with_context(|| format!("Cloud KMS {op}: reply is not JSON"));
            }
            if status.as_u16() == 401 && !refreshed {
                self.tokens.invalidate().await;
                refreshed = true;
                continue;
            }
            let v: Value = serde_json::from_str(&text).unwrap_or_default();
            bail!(
                "Cloud KMS {op} failed: {status} {} {}",
                short(v["error"]["status"].as_str().unwrap_or("")),
                short(v["error"]["message"].as_str().unwrap_or(""))
            );
        }
    }
}

#[async_trait]
impl KeyWrap for GcpKms {
    fn provider(&self) -> &'static str {
        "gcp-kms"
    }

    fn describe(&self) -> String {
        format!("Cloud KMS key {}", self.cfg.key_id)
    }

    async fn wrap(&self, key: &DataKey, ctx: &Context) -> Result<WrappedKey> {
        let name = crypto_key_name(&self.cfg.key_id).expect("checked in new");
        let v = self
            .call(
                &name,
                "encrypt",
                json!({
                    "plaintext": b64(key.as_bytes()),
                    "additionalAuthenticatedData": b64(&canonical_context(ctx)),
                }),
            )
            .await?;
        let wrapped = v["ciphertext"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("Cloud KMS encrypt reply has no ciphertext")?
            .to_string();
        // The reply names the key version that encrypted; keep it so rotation is visible in the manifest.
        let key_id = v["name"]
            .as_str()
            .filter(|n| crypto_key_name(n).is_some())
            .unwrap_or(&name)
            .to_string();
        Ok(WrappedKey {
            provider: "gcp-kms".into(),
            key_id,
            wrapped,
            context: ctx.clone(),
            algorithm: None,
        })
    }

    async fn unwrap(&self, w: &WrappedKey, ctx: &Context) -> Result<DataKey> {
        // The recorded key, not the configured one: the key may have been replaced since this was written.
        let name = crypto_key_name(&w.key_id)
            .with_context(|| "the manifest's key id is not a Cloud KMS key name".to_string())?;
        let v = self
            .call(
                &name,
                "decrypt",
                json!({
                    "ciphertext": w.wrapped,
                    "additionalAuthenticatedData": b64(&canonical_context(ctx)),
                }),
            )
            .await?;
        let plain = zeroize::Zeroizing::new(unb64(
            v["plaintext"]
                .as_str()
                .context("Cloud KMS decrypt reply has no plaintext")?,
            "plaintext",
        )?);
        DataKey::from_bytes(&plain)
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use crate::testutil::{FakeServer, Req, Resp};
    use aes_gcm::aead::{Aead, KeyInit, Payload};
    use aes_gcm::{Aes256Gcm, Nonce};
    use rand::Rng;
    use std::collections::{HashMap, HashSet};
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct GcpState {
        /// crypto key name -> (KEK, version)
        pub keys: Mutex<HashMap<String, ([u8; 32], u32)>>,
        pub valid_tokens: Mutex<HashSet<String>>,
        /// "op key bearer" for every call that got past authentication
        pub calls: Mutex<Vec<String>>,
        pub unauthorized_once: Mutex<bool>,
    }

    pub struct FakeGcp {
        pub server: FakeServer,
        pub state: Arc<GcpState>,
    }

    fn gerr(status: u16, st: &str, msg: &str) -> Resp {
        Resp::status(
            status,
            json!({"error": {"code": status, "status": st, "message": msg}}).to_string(),
        )
    }

    fn handle(st: &GcpState, req: Req) -> Resp {
        let bearer = req
            .header("authorization")
            .and_then(|a| a.strip_prefix("Bearer "))
            .unwrap_or("")
            .to_string();
        {
            let mut once = st.unauthorized_once.lock().unwrap();
            if *once {
                *once = false;
                return gerr(401, "UNAUTHENTICATED", "token expired");
            }
        }
        if !st.valid_tokens.lock().unwrap().contains(&bearer) {
            return gerr(401, "UNAUTHENTICATED", "bad token");
        }
        let Some(path) = req.path.strip_prefix("/v1/") else {
            return gerr(404, "NOT_FOUND", "path");
        };
        let Some((key, op)) = path.rsplit_once(':') else {
            return gerr(404, "NOT_FOUND", "op");
        };
        st.calls.lock().unwrap().push(format!("{op} {key}"));
        let Some((kek, ver)) = st.keys.lock().unwrap().get(key).copied() else {
            return gerr(404, "NOT_FOUND", "no such key");
        };
        let body: Value = serde_json::from_slice(&req.body).unwrap_or_default();
        let aad = body["additionalAuthenticatedData"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let aad_full = format!("{key}|{aad}");
        let c = Aes256Gcm::new((&kek).into());
        match op {
            "encrypt" => {
                let pt = unb64(body["plaintext"].as_str().unwrap_or(""), "p").unwrap_or_default();
                let mut nonce = [0u8; 12];
                rand::rng().fill_bytes(&mut nonce);
                let ct = c
                    .encrypt(
                        &Nonce::from(nonce),
                        Payload {
                            msg: &pt,
                            aad: aad_full.as_bytes(),
                        },
                    )
                    .unwrap();
                let mut blob = vec![ver as u8];
                blob.extend_from_slice(&nonce);
                blob.extend_from_slice(&ct);
                Resp::ok(
                    json!({"name": format!("{key}/cryptoKeyVersions/{ver}"), "ciphertext": b64(&blob)})
                        .to_string(),
                )
            }
            "decrypt" => {
                let Ok(raw) = unb64(body["ciphertext"].as_str().unwrap_or(""), "c") else {
                    return gerr(400, "INVALID_ARGUMENT", "ciphertext");
                };
                if raw.len() < 13 {
                    return gerr(
                        400,
                        "INVALID_ARGUMENT",
                        "Decryption failed: the ciphertext is invalid",
                    );
                }
                let nonce: [u8; 12] = raw[1..13].try_into().unwrap();
                match c.decrypt(
                    &Nonce::from(nonce),
                    Payload {
                        msg: &raw[13..],
                        aad: aad_full.as_bytes(),
                    },
                ) {
                    Ok(pt) => Resp::ok(json!({"plaintext": b64(&pt)}).to_string()),
                    Err(_) => gerr(
                        400,
                        "INVALID_ARGUMENT",
                        "Decryption failed: the ciphertext is invalid",
                    ),
                }
            }
            _ => gerr(404, "NOT_FOUND", "op"),
        }
    }

    impl FakeGcp {
        pub async fn start() -> Self {
            let state = Arc::new(GcpState::default());
            state
                .valid_tokens
                .lock()
                .unwrap()
                .insert("good-token".into());
            let st = state.clone();
            let server = FakeServer::start(move |r| handle(&st, r)).await;
            Self { server, state }
        }

        pub fn add_key(&self, name: &str, byte: u8, version: u32) {
            self.state
                .keys
                .lock()
                .unwrap()
                .insert(name.into(), ([byte; 32], version));
        }

        pub fn client(&self, key: &str, token: &str) -> GcpKms {
            let t = token.to_string();
            GcpKms::new(
                GcpKmsConfig {
                    key_id: key.into(),
                    endpoint: Some(self.server.url()),
                    token: TokenSource::Env {
                        var: "GCP_TEST_TOKEN".into(),
                    },
                },
                Arc::new(crate::creds::SystemClock),
                RetryPolicy::fast(2),
                Arc::new(move |k| (k == "GCP_TEST_TOKEN").then(|| t.clone())),
            )
            .unwrap()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;
    use crate::kms::{object_context, open_key, probe_kms, seal_new};

    const K1: &str = "projects/p/locations/europe-west1/keyRings/r/cryptoKeys/backups";
    const K2: &str = "projects/p/locations/europe-west1/keyRings/r/cryptoKeys/backups2";

    #[test]
    fn key_names_are_validated() {
        assert_eq!(
            crypto_key_name(&format!("{K1}/cryptoKeyVersions/3")).unwrap(),
            K1
        );
        assert!(crypto_key_name("projects/p/locations/l/keyRings/r").is_none());
        assert!(crypto_key_name("projects/p/locations/l/keyRings/r/cryptoKeys/../x").is_none());
        assert!(crypto_key_name("projects/p/locations/l/keyRings/r/cryptoKeys/k?x=1").is_none());
    }

    #[tokio::test]
    async fn wraps_and_unwraps_with_aad_and_the_bearer_token() {
        let f = FakeGcp::start().await;
        f.add_key(K1, 1, 3);
        let kms = f.client(K1, "good-token");
        let (key, enc) = seal_new(&kms, "p/c/00000001-b").await.unwrap();
        let w = enc.wrapped_key.clone().unwrap();
        assert_eq!(w.key_id, format!("{K1}/cryptoKeyVersions/3"));
        let back = open_key(&kms, &enc, "p/c/00000001-b").await.unwrap();
        assert_eq!(back.as_bytes(), key.as_bytes());
        assert_eq!(
            f.state.calls.lock().unwrap().clone(),
            vec![format!("encrypt {K1}"), format!("decrypt {K1}")]
        );
        assert!(
            open_key(&kms, &enc, "other").await.is_err(),
            "driver context check"
        );
        let err = kms.unwrap(&w, &object_context("other")).await.unwrap_err();
        assert!(format!("{err:#}").contains("Decryption failed"), "{err:#}");
    }

    #[tokio::test]
    async fn tampering_and_bad_tokens_fail_closed_without_leaking_the_token() {
        let f = FakeGcp::start().await;
        f.add_key(K1, 1, 1);
        let kms = f.client(K1, "good-token");
        let (_, enc) = seal_new(&kms, "o").await.unwrap();
        let mut w = enc.wrapped_key.clone().unwrap();
        let mut raw = unb64(&w.wrapped, "").unwrap();
        raw[15] ^= 1;
        w.wrapped = b64(&raw);
        assert!(kms.unwrap(&w, &object_context("o")).await.is_err());

        let bad = f.client(K1, "SECRET-BAD-TOKEN");
        let err = format!("{:#}", seal_new(&bad, "o").await.unwrap_err());
        assert!(err.contains("UNAUTHENTICATED"), "{err}");
        assert!(!err.contains("SECRET-BAD-TOKEN"));
    }

    #[tokio::test]
    async fn a_401_refetches_the_token_once() {
        let f = FakeGcp::start().await;
        f.add_key(K1, 1, 1);
        let kms = f.client(K1, "good-token");
        *f.state.unauthorized_once.lock().unwrap() = true;
        probe_kms(&kms).await.unwrap();
    }

    #[tokio::test]
    async fn rotation_old_objects_open_with_the_recorded_key() {
        let f = FakeGcp::start().await;
        f.add_key(K1, 1, 1);
        f.add_key(K2, 2, 1);
        let old = f.client(K1, "good-token");
        let (k, e_old) = seal_new(&old, "o-old").await.unwrap();
        let new = f.client(K2, "good-token");
        let (_, e_new) = seal_new(&new, "o-new").await.unwrap();
        assert!(e_new.key_id.contains("backups2"));
        let back = open_key(&new, &e_old, "o-old").await.unwrap();
        assert_eq!(back.as_bytes(), k.as_bytes());
        assert!(
            f.state
                .calls
                .lock()
                .unwrap()
                .iter()
                .any(|c| c == &format!("decrypt {K1}"))
        );
    }

    #[test]
    fn check_config_flags_a_bad_key_name() {
        let env: EnvLookup = Arc::new(|_| None);
        let c = GcpKmsConfig {
            key_id: "nope".into(),
            endpoint: None,
            token: TokenSource::Env { var: "X".into() },
        };
        let p = c.check_config(&env).join("; ");
        assert!(
            p.contains("keyId must look like") && p.contains("X is not set"),
            "{p}"
        );
    }
}
