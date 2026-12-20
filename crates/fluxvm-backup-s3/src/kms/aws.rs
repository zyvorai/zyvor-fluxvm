// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The `aws-kms` driver: AWS KMS over its JSON 1.1 protocol, SigV4-signed (service `kms`) with the
//! same signer and credential sources the S3 client uses. `GenerateDataKey` creates the data key,
//! `Encrypt` wraps a caller-supplied one (re-wrap), `Decrypt` opens it. The object's context goes in
//! `EncryptionContext`, so KMS itself refuses a ciphertext presented under another context.

use super::{Context, DataKey, KeyWrap, WrappedKey, b64, short, unb64};
use crate::creds::{Clock, CredentialCache, CredentialSource, Credentials, EnvLookup};
use crate::http::{RetryPolicy, send_retry};
use crate::s3::{SignInput, is_expired_token, sha256_hex, sign_service};
use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AwsKmsConfig {
    /// Key id, key ARN, alias name (`alias/x`) or alias ARN. Used for new data keys; objects already
    /// written are opened with the key ARN recorded in their manifest.
    pub key_id: String,
    pub region: String,
    /// Defaults to `https://kms.<region>.amazonaws.com`. VPC endpoints and test servers go here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub access_key_id: String,
    #[serde(default)]
    pub secret_access_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_token: Option<String>,
    /// Same sources as an S3 target: static keys, environment, shared file, web identity, instance metadata.
    #[serde(default, skip_serializing_if = "CredentialSource::is_static")]
    pub credentials: CredentialSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_margin_secs: Option<u64>,
}

impl std::fmt::Debug for AwsKmsConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AwsKmsConfig")
            .field("key_id", &self.key_id)
            .field("region", &self.region)
            .field("endpoint", &self.endpoint)
            .field("access_key_id", &self.access_key_id)
            .field("credentials", &self.credentials)
            .finish_non_exhaustive()
    }
}

impl AwsKmsConfig {
    fn endpoint_url(&self) -> String {
        self.endpoint
            .clone()
            .unwrap_or_else(|| format!("https://kms.{}.amazonaws.com", self.region))
    }

    pub fn check_config(&self, env: &EnvLookup) -> Vec<String> {
        let mut out = vec![];
        if self.key_id.is_empty() {
            out.push("keyId is empty".into());
        }
        if self.region.is_empty() {
            out.push("region is empty".into());
        }
        match self.endpoint_url().split_once("://") {
            Some(("http" | "https", rest)) if !rest.trim_matches('/').is_empty() => {}
            _ => out.push("endpoint must be an http:// or https:// URL".into()),
        }
        if self.credentials.is_static()
            && (self.access_key_id.is_empty() || self.secret_access_key.is_empty())
        {
            out.push("static credentials need accessKeyId and secretAccessKey".into());
        }
        if !self.credentials.is_static() && !self.access_key_id.is_empty() {
            out.push(
                "accessKeyId is set but credentials.type is not \"static\"; the keys would be ignored"
                    .into(),
            );
        }
        out.extend(self.credentials.check(env));
        out
    }
}

pub struct AwsKms {
    cfg: AwsKmsConfig,
    http: reqwest::Client,
    url: String,
    host: String,
    creds: CredentialCache,
    clock: Arc<dyn Clock>,
    retry: RetryPolicy,
}

impl AwsKms {
    pub fn new(
        cfg: AwsKmsConfig,
        clock: Arc<dyn Clock>,
        retry: RetryPolicy,
        env: EnvLookup,
    ) -> Result<Self> {
        let url = cfg.endpoint_url();
        let (scheme, rest) = url
            .split_once("://")
            .context("KMS endpoint needs a scheme, e.g. https://")?;
        if !matches!(scheme, "http" | "https") {
            bail!("KMS endpoint scheme must be http or https");
        }
        let host = rest.trim_end_matches('/').to_string();
        if host.is_empty() || host.contains('/') {
            bail!("KMS endpoint must be a bare host, e.g. https://kms.eu-west-1.amazonaws.com");
        }
        let fixed = Credentials {
            access_key_id: cfg.access_key_id.clone(),
            secret_access_key: cfg.secret_access_key.clone(),
            session_token: cfg.session_token.clone(),
            expires_at: None,
        };
        let creds = CredentialCache::new(
            cfg.credentials.clone(),
            Some(fixed),
            &cfg.region,
            cfg.refresh_margin_secs,
            clock.clone(),
            retry,
        )?
        .with_env(env);
        Ok(Self {
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()?,
            url: format!("{scheme}://{host}/"),
            host,
            creds,
            clock,
            retry,
            cfg,
        })
    }

    async fn call(&self, target: &str, body: Value) -> Result<Value> {
        let payload = serde_json::to_vec(&body)?;
        let hash = sha256_hex(&payload);
        let mut refreshed = false;
        loop {
            let creds = self.creds.get().await?;
            let mut hdrs = vec![
                (
                    "content-type".to_string(),
                    "application/x-amz-json-1.1".to_string(),
                ),
                ("x-amz-target".to_string(), format!("TrentService.{target}")),
            ];
            if let Some(t) = &creds.session_token {
                hdrs.push(("x-amz-security-token".into(), t.clone()));
            }
            let resp = send_retry(&self.retry, || {
                let (auth, amz_date) = sign_service(
                    "kms",
                    &creds.access_key_id,
                    &creds.secret_access_key,
                    &self.cfg.region,
                    &SignInput {
                        method: "POST",
                        host: &self.host,
                        path: "/",
                        query: &[],
                        headers: &hdrs,
                        payload_sha256: &hash,
                        now: self.clock.now(),
                    },
                );
                let mut r = self
                    .http
                    .post(&self.url)
                    .header("authorization", auth)
                    .header("x-amz-date", amz_date)
                    .header("x-amz-content-sha256", &hash);
                for (k, v) in &hdrs {
                    r = r.header(k, v);
                }
                r.body(payload.clone())
            })
            .await
            .with_context(|| format!("KMS {target}"))?;
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if status.is_success() {
                return serde_json::from_str(&text)
                    .with_context(|| format!("KMS {target}: reply is not JSON"));
            }
            if !refreshed
                && self.creds.refreshable()
                && matches!(status.as_u16(), 400 | 401 | 403)
                && is_expired_token(&text)
            {
                self.creds.invalidate().await;
                refreshed = true;
                continue;
            }
            let v: Value = serde_json::from_str(&text).unwrap_or_default();
            let kind = v["__type"].as_str().unwrap_or("");
            let msg = v["message"]
                .as_str()
                .or(v["Message"].as_str())
                .unwrap_or("");
            bail!(
                "KMS {target} failed: {status} {} {}",
                short(kind.rsplit('#').next().unwrap_or(kind)),
                short(msg)
            );
        }
    }
}

fn field<'a>(v: &'a Value, name: &str, what: &str) -> Result<&'a str> {
    v[name]
        .as_str()
        .filter(|s| !s.is_empty())
        .with_context(|| format!("KMS {what} reply has no {name}"))
}

fn ctx_json(ctx: &Context) -> Value {
    json!(ctx)
}

#[async_trait]
impl KeyWrap for AwsKms {
    fn provider(&self) -> &'static str {
        "aws-kms"
    }

    fn describe(&self) -> String {
        format!("AWS KMS key {} in {}", self.cfg.key_id, self.cfg.region)
    }

    async fn generate(&self, ctx: &Context) -> Result<(DataKey, WrappedKey)> {
        let v = self
            .call(
                "GenerateDataKey",
                json!({"KeyId": self.cfg.key_id, "KeySpec": "AES_256", "EncryptionContext": ctx_json(ctx)}),
            )
            .await?;
        let plain = zeroize::Zeroizing::new(unb64(
            field(&v, "Plaintext", "GenerateDataKey")?,
            "Plaintext",
        )?);
        Ok((
            DataKey::from_bytes(&plain)?,
            WrappedKey {
                provider: "aws-kms".into(),
                key_id: field(&v, "KeyId", "GenerateDataKey")?.to_string(),
                wrapped: field(&v, "CiphertextBlob", "GenerateDataKey")?.to_string(),
                context: ctx.clone(),
                algorithm: None,
            },
        ))
    }

    async fn wrap(&self, key: &DataKey, ctx: &Context) -> Result<WrappedKey> {
        let v = self
            .call(
                "Encrypt",
                json!({"KeyId": self.cfg.key_id, "Plaintext": b64(key.as_bytes()), "EncryptionContext": ctx_json(ctx)}),
            )
            .await?;
        Ok(WrappedKey {
            provider: "aws-kms".into(),
            key_id: field(&v, "KeyId", "Encrypt")?.to_string(),
            wrapped: field(&v, "CiphertextBlob", "Encrypt")?.to_string(),
            context: ctx.clone(),
            algorithm: None,
        })
    }

    async fn unwrap(&self, w: &WrappedKey, ctx: &Context) -> Result<DataKey> {
        let v = self
            .call(
                "Decrypt",
                json!({
                    "CiphertextBlob": w.wrapped,
                    "KeyId": w.key_id,
                    "EncryptionAlgorithm": "SYMMETRIC_DEFAULT",
                    "EncryptionContext": ctx_json(ctx),
                }),
            )
            .await?;
        if let Some(k) = v["KeyId"].as_str()
            && k != w.key_id
        {
            bail!(
                "KMS decrypted with key {k}, but the manifest records {}",
                w.key_id
            );
        }
        let plain =
            zeroize::Zeroizing::new(unb64(field(&v, "Plaintext", "Decrypt")?, "Plaintext")?);
        DataKey::from_bytes(&plain)
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use crate::creds::ManualClock;
    use crate::testutil::{FakeServer, Req, Resp};
    use aes_gcm::aead::{Aead, KeyInit, Payload};
    use aes_gcm::{Aes256Gcm, Nonce};
    use chrono::NaiveDateTime;
    use rand::Rng;
    use std::collections::{HashMap, HashSet};
    use std::sync::Mutex;

    pub const ACCESS: &str = "AKIAKMSTEST";
    pub const SECRET: &str = "kms-secret-key-value";

    #[derive(Default)]
    pub struct KmsState {
        /// ARN -> KEK
        pub keys: Mutex<HashMap<String, [u8; 32]>>,
        /// alias or id -> ARN
        pub aliases: Mutex<HashMap<String, String>>,
        pub secrets: Mutex<HashMap<String, String>>,
        pub expired: Mutex<HashSet<String>>,
        /// (target, KeyId sent) per authenticated call
        pub calls: Mutex<Vec<(String, String)>>,
        pub disabled: Mutex<HashSet<String>>,
    }

    pub struct FakeKms {
        pub server: FakeServer,
        pub state: Arc<KmsState>,
    }

    fn err(status: u16, kind: &str, msg: &str) -> Resp {
        Resp::status(status, json!({"__type": kind, "message": msg}).to_string())
            .header("content-type", "application/x-amz-json-1.1")
    }

    fn authenticate(st: &KmsState, req: &Req) -> Result<(), Resp> {
        let auth = req.header("authorization").unwrap_or("");
        let Some(rest) = auth.strip_prefix("AWS4-HMAC-SHA256 ") else {
            return Err(err(400, "MissingAuthenticationToken", "no SigV4"));
        };
        let field = |n: &str| {
            rest.split(", ")
                .find_map(|p| p.strip_prefix(&format!("{n}=")))
                .unwrap_or("")
                .to_string()
        };
        let cred = field("Credential");
        let mut c = cred.split('/');
        let ak = c.next().unwrap_or("").to_string();
        let _day = c.next();
        let region = c.next().unwrap_or("").to_string();
        let service = c.next().unwrap_or("").to_string();
        if service != "kms" {
            return Err(err(
                403,
                "InvalidSignatureException",
                "credential scope service is not kms",
            ));
        }
        let Some(secret) = st.secrets.lock().unwrap().get(&ak).cloned() else {
            return Err(err(
                400,
                "UnrecognizedClientException",
                "unknown access key",
            ));
        };
        if st.expired.lock().unwrap().contains(&ak) {
            return Err(err(
                400,
                "ExpiredTokenException",
                "The security token included in the request is expired",
            ));
        }
        let amz_date = req.header("x-amz-date").unwrap_or("");
        let Ok(now) = NaiveDateTime::parse_from_str(amz_date, "%Y%m%dT%H%M%SZ") else {
            return Err(err(403, "InvalidSignatureException", "bad date"));
        };
        let payload = req.header("x-amz-content-sha256").unwrap_or("").to_string();
        if sha256_hex(&req.body) != payload {
            return Err(err(
                400,
                "InvalidSignatureException",
                "payload hash differs",
            ));
        }
        let signed = field("SignedHeaders");
        let extra: Vec<(String, String)> = signed
            .split(';')
            .filter(|h| !matches!(*h, "host" | "x-amz-content-sha256" | "x-amz-date"))
            .map(|h| (h.to_string(), req.header(h).unwrap_or("").to_string()))
            .collect();
        for needed in ["content-type", "x-amz-target"] {
            if !signed.split(';').any(|h| h == needed) {
                return Err(err(403, "InvalidSignatureException", "header not signed"));
            }
        }
        let host = req.header("host").unwrap_or("").to_string();
        let (expect, _) = sign_service(
            "kms",
            &ak,
            &secret,
            &region,
            &SignInput {
                method: &req.method,
                host: &host,
                path: &req.path,
                query: &[],
                headers: &extra,
                payload_sha256: &payload,
                now: now.and_utc(),
            },
        );
        if !expect.ends_with(&format!("Signature={}", field("Signature"))) {
            return Err(err(403, "InvalidSignatureException", "signature differs"));
        }
        Ok(())
    }

    fn seal(arn: &str, kek: &[u8; 32], plain: &[u8], ctx: &Value) -> String {
        let mut nonce = [0u8; 12];
        rand::rng().fill_bytes(&mut nonce);
        let aad = serde_json::to_vec(&json!({"arn": arn, "ctx": ctx})).unwrap();
        let ct = Aes256Gcm::new(kek.into())
            .encrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: plain,
                    aad: &aad,
                },
            )
            .unwrap();
        let mut blob = serde_json::to_vec(&json!({"arn": arn})).unwrap();
        blob.push(b'|');
        blob.extend_from_slice(&nonce);
        blob.extend_from_slice(&ct);
        b64(&blob)
    }

    fn open(st: &KmsState, blob: &str, ctx: &Value) -> Result<(String, Vec<u8>), Resp> {
        let bad = || err(400, "InvalidCiphertextException", "");
        let raw = unb64(blob, "blob").map_err(|_| bad())?;
        let sep = raw.iter().position(|b| *b == b'|').ok_or_else(bad)?;
        let head: Value = serde_json::from_slice(&raw[..sep]).map_err(|_| bad())?;
        let arn = head["arn"].as_str().ok_or_else(bad)?.to_string();
        if st.disabled.lock().unwrap().contains(&arn) {
            return Err(err(400, "DisabledException", "key is disabled"));
        }
        let kek = *st.keys.lock().unwrap().get(&arn).ok_or_else(bad)?;
        let body = &raw[sep + 1..];
        if body.len() < 12 {
            return Err(bad());
        }
        let (nonce, ct) = body.split_at(12);
        let aad = serde_json::to_vec(&json!({"arn": arn, "ctx": ctx})).unwrap();
        let nonce: [u8; 12] = nonce.try_into().unwrap();
        let pt = Aes256Gcm::new((&kek).into())
            .decrypt(&Nonce::from(nonce), Payload { msg: ct, aad: &aad })
            .map_err(|_| bad())?;
        Ok((arn, pt))
    }

    fn handle(st: &KmsState, req: Req) -> Resp {
        if let Err(r) = authenticate(st, &req) {
            return r;
        }
        let target = req
            .header("x-amz-target")
            .and_then(|t| t.strip_prefix("TrentService."))
            .unwrap_or("")
            .to_string();
        let body: Value = serde_json::from_slice(&req.body).unwrap_or_default();
        let key_id = body["KeyId"].as_str().unwrap_or("").to_string();
        st.calls
            .lock()
            .unwrap()
            .push((target.clone(), key_id.clone()));
        let ctx = body["EncryptionContext"].clone();
        let resolve = |id: &str| -> Option<(String, [u8; 32])> {
            let arn = st.aliases.lock().unwrap().get(id).cloned().or_else(|| {
                st.keys
                    .lock()
                    .unwrap()
                    .contains_key(id)
                    .then(|| id.to_string())
            })?;
            let kek = *st.keys.lock().unwrap().get(&arn)?;
            Some((arn, kek))
        };
        let ok = |v: Value| Resp::ok(v.to_string());
        match target.as_str() {
            "GenerateDataKey" | "Encrypt" => {
                let Some((arn, kek)) = resolve(&key_id) else {
                    return err(400, "NotFoundException", "key not found");
                };
                if st.disabled.lock().unwrap().contains(&arn) {
                    return err(400, "DisabledException", "key is disabled");
                }
                let plain = if target == "Encrypt" {
                    unb64(body["Plaintext"].as_str().unwrap_or(""), "p").unwrap_or_default()
                } else {
                    assert_eq!(body["KeySpec"], "AES_256");
                    let mut k = vec![0u8; 32];
                    rand::rng().fill_bytes(&mut k);
                    k
                };
                let blob = seal(&arn, &kek, &plain, &ctx);
                if target == "Encrypt" {
                    ok(json!({"CiphertextBlob": blob, "KeyId": arn}))
                } else {
                    ok(json!({"CiphertextBlob": blob, "KeyId": arn, "Plaintext": b64(&plain)}))
                }
            }
            "Decrypt" => match open(st, body["CiphertextBlob"].as_str().unwrap_or(""), &ctx) {
                Ok((arn, pt)) => {
                    if !key_id.is_empty() && key_id != arn {
                        return err(
                            400,
                            "IncorrectKeyException",
                            "wrong key for this ciphertext",
                        );
                    }
                    ok(json!({"Plaintext": b64(&pt), "KeyId": arn}))
                }
                Err(r) => r,
            },
            _ => err(400, "UnknownOperationException", "no such operation"),
        }
    }

    impl FakeKms {
        pub async fn start() -> Self {
            let state = Arc::new(KmsState::default());
            state
                .secrets
                .lock()
                .unwrap()
                .insert(ACCESS.into(), SECRET.into());
            let st = state.clone();
            let server = FakeServer::start(move |req| handle(&st, req)).await;
            Self { server, state }
        }

        pub fn add_key(&self, alias: &str, arn: &str, byte: u8) {
            self.state
                .keys
                .lock()
                .unwrap()
                .insert(arn.into(), [byte; 32]);
            self.state
                .aliases
                .lock()
                .unwrap()
                .insert(alias.into(), arn.into());
        }

        pub fn config(&self, key: &str) -> AwsKmsConfig {
            AwsKmsConfig {
                key_id: key.into(),
                region: "eu-west-1".into(),
                endpoint: Some(self.server.url()),
                access_key_id: ACCESS.into(),
                secret_access_key: SECRET.into(),
                session_token: None,
                credentials: CredentialSource::Static,
                refresh_margin_secs: None,
            }
        }

        pub fn client(&self, key: &str) -> AwsKms {
            AwsKms::new(
                self.config(key),
                Arc::new(crate::creds::SystemClock),
                RetryPolicy::fast(3),
                crate::creds::process_env(),
            )
            .unwrap()
        }
    }

    pub fn manual_clock() -> Arc<ManualClock> {
        ManualClock::new(chrono::Utc::now())
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;
    use crate::kms::{object_context, open_key, probe_kms, seal_new};

    const ARN1: &str = "arn:aws:kms:eu-west-1:111122223333:key/1111";
    const ARN2: &str = "arn:aws:kms:eu-west-1:111122223333:key/2222";

    #[tokio::test]
    async fn generate_data_key_then_decrypt_with_sigv4_verified_by_the_fake() {
        let f = FakeKms::start().await;
        f.add_key("alias/backups", ARN1, 1);
        let kms = f.client("alias/backups");
        let (key, enc) = seal_new(&kms, "p/c/00000001-b").await.unwrap();
        let w = enc.wrapped_key.clone().unwrap();
        assert_eq!(w.provider, "aws-kms");
        assert_eq!(
            w.key_id, ARN1,
            "the manifest records the ARN, not the alias"
        );
        let back = open_key(&kms, &enc, "p/c/00000001-b").await.unwrap();
        assert_eq!(back.as_bytes(), key.as_bytes());
        let calls = f.state.calls.lock().unwrap().clone();
        assert_eq!(calls[0].0, "GenerateDataKey");
        assert_eq!(calls[1], ("Decrypt".to_string(), ARN1.to_string()));
    }

    #[tokio::test]
    async fn a_wrong_secret_or_unknown_key_is_rejected_by_the_fake_and_reported() {
        let f = FakeKms::start().await;
        f.add_key("alias/backups", ARN1, 1);
        let mut cfg = f.config("alias/backups");
        cfg.secret_access_key = "not-the-secret".into();
        let kms = AwsKms::new(
            cfg,
            Arc::new(crate::creds::SystemClock),
            RetryPolicy::fast(1),
            crate::creds::process_env(),
        )
        .unwrap();
        let err = format!("{:#}", seal_new(&kms, "o").await.unwrap_err());
        assert!(err.contains("InvalidSignatureException"), "{err}");
        assert!(!err.contains("not-the-secret"));
        let ok = f.client("alias/missing");
        let err = format!("{:#}", seal_new(&ok, "o").await.unwrap_err());
        assert!(err.contains("NotFoundException"), "{err}");
    }

    #[tokio::test]
    async fn encryption_context_is_enforced_by_kms_and_by_the_driver() {
        let f = FakeKms::start().await;
        f.add_key("alias/b", ARN1, 1);
        let kms = f.client("alias/b");
        let (_, enc) = seal_new(&kms, "obj-a").await.unwrap();
        // The driver refuses before calling KMS.
        let err = open_key(&kms, &enc, "obj-b").await.unwrap_err();
        assert!(format!("{err:#}").contains("context mismatch"));
        let before = f.state.calls.lock().unwrap().len();
        assert_eq!(before, 1, "no Decrypt was sent for the wrong object");
        // And KMS refuses it even if a manifest lies about its context.
        let w = enc.wrapped_key.clone().unwrap();
        let err = kms.unwrap(&w, &object_context("obj-b")).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("InvalidCiphertextException"),
            "{err:#}"
        );
    }

    #[tokio::test]
    async fn tampered_ciphertext_and_a_substituted_key_id_fail_closed() {
        let f = FakeKms::start().await;
        f.add_key("alias/b", ARN1, 1);
        f.add_key("alias/other", ARN2, 2);
        let kms = f.client("alias/b");
        let (_, enc) = seal_new(&kms, "o").await.unwrap();
        let mut w = enc.wrapped_key.clone().unwrap();
        let mut raw = unb64(&w.wrapped, "").unwrap();
        let n = raw.len();
        raw[n - 3] ^= 1;
        w.wrapped = b64(&raw);
        let ctx = object_context("o");
        assert!(
            kms.unwrap(&w, &ctx).await.is_err(),
            "flipped ciphertext byte"
        );

        let mut w2 = enc.wrapped_key.clone().unwrap();
        w2.key_id = ARN2.into();
        let err = kms.unwrap(&w2, &ctx).await.unwrap_err();
        assert!(
            format!("{err:#}").contains("IncorrectKeyException"),
            "{err:#}"
        );
    }

    #[tokio::test]
    async fn rotation_old_backups_open_with_the_recorded_key_new_ones_use_the_new_key() {
        let f = FakeKms::start().await;
        f.add_key("alias/b", ARN1, 1);
        let old = f.client("alias/b");
        let (k_old, e_old) = seal_new(&old, "o-old").await.unwrap();
        // Rotate: the alias now points at a new key. The old key stays enabled for decryption.
        f.add_key("alias/b", ARN2, 2);
        let cur = f.client("alias/b");
        let (_, e_new) = seal_new(&cur, "o-new").await.unwrap();
        assert_eq!(e_new.key_id, ARN2);
        assert_eq!(e_old.key_id, ARN1);
        assert_eq!(
            open_key(&cur, &e_old, "o-old").await.unwrap().as_bytes(),
            k_old.as_bytes(),
            "restore of an old-key object after rotation"
        );
        // Re-wrap moves it to the new key; then the old key can be disabled.
        let moved = crate::kms::rewrap(&cur, &e_old, "o-old", "o-old")
            .await
            .unwrap();
        assert_eq!(moved.key_id, ARN2);
        f.state.disabled.lock().unwrap().insert(ARN1.into());
        assert_eq!(
            open_key(&cur, &moved, "o-old").await.unwrap().as_bytes(),
            k_old.as_bytes()
        );
        let err = open_key(&cur, &e_old, "o-old").await.unwrap_err();
        assert!(format!("{err:#}").contains("DisabledException"), "{err:#}");
    }

    #[tokio::test]
    async fn web_identity_credentials_refresh_and_an_expired_token_retries_once() {
        let f = FakeKms::start().await;
        f.add_key("alias/b", ARN1, 1);
        let clock = manual_clock();
        let (sts, _n) = crate::testutil::fake_sts(clock.clone(), chrono::Duration::hours(1)).await;
        f.state
            .secrets
            .lock()
            .unwrap()
            .insert("AK1".into(), "SK1".into());
        f.state
            .secrets
            .lock()
            .unwrap()
            .insert("AK2".into(), "SK2".into());
        let d = tempfile::tempdir().unwrap();
        let tf = d.path().join("tok");
        std::fs::write(&tf, "jwt").unwrap();
        let mut cfg = f.config("alias/b");
        cfg.access_key_id.clear();
        cfg.secret_access_key.clear();
        cfg.credentials = CredentialSource::WebIdentity {
            role_arn: "arn:aws:iam::1:role/r".into(),
            token_file: tf,
            sts_endpoint: Some(sts.url()),
            session_name: "s".into(),
            duration_secs: None,
        };
        let kms = AwsKms::new(
            cfg,
            clock.clone(),
            RetryPolicy::fast(2),
            crate::creds::process_env(),
        )
        .unwrap();
        seal_new(&kms, "o1").await.unwrap();
        // The session token expires server side: one refresh, then success.
        f.state.expired.lock().unwrap().insert("AK1".into());
        seal_new(&kms, "o2").await.unwrap();
        let calls = f.state.calls.lock().unwrap().len();
        assert_eq!(calls, 2, "the expired call never reached the handler");
    }

    #[tokio::test]
    async fn probe_round_trips() {
        let f = FakeKms::start().await;
        f.add_key("alias/b", ARN1, 1);
        let kms = f.client("alias/b");
        let r = probe_kms(&kms).await.unwrap();
        assert_eq!(r.provider, "aws-kms");
        assert_eq!(r.key_id, ARN1);
    }

    #[test]
    fn debug_hides_secrets_and_check_config_names_problems_only() {
        let f = AwsKmsConfig {
            key_id: "alias/x".into(),
            region: "eu-west-1".into(),
            endpoint: None,
            access_key_id: "AKIDEXAMPLE".into(),
            secret_access_key: "TOP-SECRET".into(),
            session_token: Some("TOKEN-SECRET".into()),
            credentials: CredentialSource::Static,
            refresh_margin_secs: None,
        };
        let d = format!("{f:?}");
        assert!(
            !d.contains("TOP-SECRET") && !d.contains("TOKEN-SECRET"),
            "{d}"
        );
        let env: EnvLookup = Arc::new(|_| None);
        assert!(f.check_config(&env).is_empty());
        let bad = AwsKmsConfig {
            key_id: String::new(),
            region: String::new(),
            access_key_id: String::new(),
            secret_access_key: String::new(),
            session_token: None,
            ..f
        };
        let p = bad.check_config(&env).join("; ");
        assert!(
            p.contains("keyId") && p.contains("region") && p.contains("static credentials"),
            "{p}"
        );
    }
}
