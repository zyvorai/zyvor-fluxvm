// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! The `azure-keyvault` driver: Key Vault (or Managed HSM) `wrapkey` and `unwrapkey` over REST with
//! an Entra bearer token from [`super::tokens`].
//!
//! Key Vault has no associated-data parameter, so the context is bound client side: the wrapped
//! payload is `SHA-256(context) || data key` (64 bytes), and unwrap compares the hash. That binding is
//! only as strong as the wrap algorithm's integrity: AES key wrap (`A256KW`, Managed HSM) authenticates
//! the payload; RSA-OAEP does not, and anyone holding the public key can craft a blob. Prefer `A256KW`
//! where available **[verify]**.

use super::tokens::{AZURE_VAULT_SCOPE, Cloud, TokenCache, TokenSource};
use super::{Context, DataKey, KeyWrap, WrappedKey, canonical_context, short};
use crate::creds::{Clock, EnvLookup};
use crate::http::{RetryPolicy, send_retry};
use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use zeroize::Zeroizing;

const ALGORITHMS: &[&str] = &["RSA-OAEP", "RSA-OAEP-256", "A128KW", "A192KW", "A256KW"];
const DEFAULT_API: &str = "7.4";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AzureKeyVaultConfig {
    /// `https://<vault>.vault.azure.net` (or a Managed HSM URL).
    pub vault: String,
    pub key_name: String,
    /// Pin a key version; new data keys use the current version when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_version: Option<String>,
    /// Default `RSA-OAEP-256`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub algorithm: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_version: Option<String>,
    /// Token scope; default `https://vault.azure.net/.default` (Managed HSM: `https://managedhsm.azure.net/.default`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub token: TokenSource,
}

fn seg_ok(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl AzureKeyVaultConfig {
    fn algorithm(&self) -> &str {
        self.algorithm.as_deref().unwrap_or("RSA-OAEP-256")
    }

    pub fn check_config(&self, env: &EnvLookup) -> Vec<String> {
        let mut out = vec![];
        match self.vault.split_once("://") {
            Some(("https" | "http", rest))
                if !rest.trim_matches('/').is_empty()
                    && !rest.trim_end_matches('/').contains('/') => {}
            _ => out
                .push("vault must be a bare https:// URL like https://NAME.vault.azure.net".into()),
        }
        if !seg_ok(&self.key_name) {
            out.push("keyName must be 1+ of [A-Za-z0-9-]".into());
        }
        if let Some(v) = &self.key_version
            && !seg_ok(v)
        {
            out.push("keyVersion must be [A-Za-z0-9]".into());
        }
        if !ALGORITHMS.contains(&self.algorithm()) {
            out.push(format!(
                "algorithm must be one of {}",
                ALGORITHMS.join(", ")
            ));
        }
        out.extend(self.token.check(Cloud::Azure, env));
        out
    }
}

pub struct AzureKeyVault {
    cfg: AzureKeyVaultConfig,
    base: String,
    http: reqwest::Client,
    tokens: TokenCache,
    retry: RetryPolicy,
}

fn ctx_hash(ctx: &Context) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"fluxvm-kms-keyvault-v1\0");
    h.update(canonical_context(ctx));
    h.finalize().into()
}

fn b64u(data: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
}

fn unb64u(s: &str) -> Result<Vec<u8>> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s.trim_end_matches('='))
        .context("Key Vault value is not base64url")
}

impl AzureKeyVault {
    pub fn new(
        cfg: AzureKeyVaultConfig,
        clock: Arc<dyn Clock>,
        retry: RetryPolicy,
        env: EnvLookup,
    ) -> Result<Self> {
        let any_env: EnvLookup = Arc::new(|_| Some("x".into()));
        let problems: Vec<String> = cfg
            .check_config(&any_env)
            .into_iter()
            .filter(|p| {
                p.starts_with("vault")
                    || p.starts_with("keyName")
                    || p.starts_with("keyVersion")
                    || p.starts_with("algorithm")
            })
            .collect();
        if !problems.is_empty() {
            bail!("azure-keyvault: {}", problems.join("; "));
        }
        let scope = cfg
            .scope
            .clone()
            .unwrap_or_else(|| AZURE_VAULT_SCOPE.into());
        let tokens = TokenCache::new(cfg.token.clone(), Cloud::Azure, &scope, clock, retry, env)?;
        Ok(Self {
            base: cfg.vault.trim_end_matches('/').to_string(),
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()?,
            tokens,
            retry,
            cfg,
        })
    }

    fn api(&self) -> &str {
        self.cfg.api_version.as_deref().unwrap_or(DEFAULT_API)
    }

    /// `name[/version]` of a recorded kid, only if it lives in this vault: a manifest must not be able
    /// to send our bearer token to another host.
    fn kid_path<'a>(&self, kid: &'a str) -> Result<&'a str> {
        let rest = kid
            .strip_prefix(&format!("{}/keys/", self.base))
            .context("the manifest's key id is not in the configured vault")?;
        let parts: Vec<&str> = rest.split('/').collect();
        if !(1..=2).contains(&parts.len()) || !parts.iter().all(|p| seg_ok(p)) {
            bail!("the manifest's key id is malformed");
        }
        Ok(rest)
    }

    async fn call(&self, path: &str, op: &str, body: Value) -> Result<Value> {
        let url = format!("{}/keys/{path}/{op}?api-version={}", self.base, self.api());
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
            .with_context(|| format!("Key Vault {op}"))?;
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if status.is_success() {
                return serde_json::from_str(&text)
                    .with_context(|| format!("Key Vault {op}: reply is not JSON"));
            }
            if status.as_u16() == 401 && !refreshed {
                self.tokens.invalidate().await;
                refreshed = true;
                continue;
            }
            let v: Value = serde_json::from_str(&text).unwrap_or_default();
            bail!(
                "Key Vault {op} failed: {status} {} {}",
                short(v["error"]["code"].as_str().unwrap_or("")),
                short(v["error"]["message"].as_str().unwrap_or(""))
            );
        }
    }
}

#[async_trait]
impl KeyWrap for AzureKeyVault {
    fn provider(&self) -> &'static str {
        "azure-keyvault"
    }

    fn describe(&self) -> String {
        format!("Key Vault {} key {}", self.cfg.vault, self.cfg.key_name)
    }

    async fn wrap(&self, key: &DataKey, ctx: &Context) -> Result<WrappedKey> {
        let mut payload = Zeroizing::new(Vec::with_capacity(64));
        payload.extend_from_slice(&ctx_hash(ctx));
        payload.extend_from_slice(key.as_bytes());
        let path = match &self.cfg.key_version {
            Some(v) => format!("{}/{v}", self.cfg.key_name),
            None => self.cfg.key_name.clone(),
        };
        let alg = self.cfg.algorithm().to_string();
        let v = self
            .call(
                &path,
                "wrapkey",
                json!({"alg": alg, "value": b64u(&payload)}),
            )
            .await?;
        let kid = v["kid"]
            .as_str()
            .context("Key Vault wrapkey reply has no kid")?
            .to_string();
        // Versioned kid, so a later key rotation does not change which version opens this object.
        self.kid_path(&kid)?;
        Ok(WrappedKey {
            provider: "azure-keyvault".into(),
            key_id: kid,
            wrapped: v["value"]
                .as_str()
                .filter(|s| !s.is_empty())
                .context("Key Vault wrapkey reply has no value")?
                .to_string(),
            context: ctx.clone(),
            algorithm: Some(alg),
        })
    }

    async fn unwrap(&self, w: &WrappedKey, ctx: &Context) -> Result<DataKey> {
        let path = self.kid_path(&w.key_id)?;
        let alg = w.algorithm.as_deref().unwrap_or(self.cfg.algorithm());
        if !ALGORITHMS.contains(&alg) {
            bail!("the manifest names an unsupported wrap algorithm");
        }
        let v = self
            .call(path, "unwrapkey", json!({"alg": alg, "value": w.wrapped}))
            .await?;
        let payload = Zeroizing::new(unb64u(
            v["value"]
                .as_str()
                .context("Key Vault unwrapkey reply has no value")?,
        )?);
        if payload.len() != 64 {
            bail!("the unwrapped payload has the wrong length");
        }
        let (h, k) = payload.split_at(32);
        let want = ctx_hash(ctx);
        if h.iter().zip(want.iter()).fold(0u8, |a, (x, y)| a | (x ^ y)) != 0 {
            bail!("encryption context mismatch: the wrapped key was bound to a different object");
        }
        DataKey::from_bytes(k)
    }
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use crate::testutil::{FakeServer, Req, Resp};
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes256Gcm, Nonce};
    use rand::Rng;
    use std::collections::HashMap;
    use std::sync::Mutex;

    type Versions = (String, HashMap<String, [u8; 32]>);

    pub struct AzState {
        pub vault_url: Mutex<String>,
        /// key name -> (current version, version -> KEK)
        pub keys: Mutex<HashMap<String, Versions>>,
        pub calls: Mutex<Vec<String>>,
        pub token: String,
    }

    pub struct FakeVault {
        pub server: FakeServer,
        pub state: Arc<AzState>,
    }

    fn kv_err(status: u16, code: &str, msg: &str) -> Resp {
        Resp::status(
            status,
            json!({"error": {"code": code, "message": msg}}).to_string(),
        )
    }

    fn handle(st: &AzState, req: Req) -> Resp {
        if req.header("authorization") != Some(&format!("Bearer {}", st.token)) {
            return kv_err(401, "Unauthorized", "bad token");
        }
        if !req.query.contains("api-version=7.4") {
            return kv_err(400, "BadParameter", "api-version");
        }
        let parts: Vec<&str> = req.path.trim_start_matches('/').split('/').collect();
        // keys/{name}[/{version}]/{op}
        let (name, ver, op) = match parts.as_slice() {
            ["keys", n, o] => (*n, None, *o),
            ["keys", n, v, o] => (*n, Some(*v), *o),
            _ => return kv_err(404, "NotFound", "path"),
        };
        st.calls
            .lock()
            .unwrap()
            .push(format!("{op} {name}/{}", ver.unwrap_or("-")));
        let keys = st.keys.lock().unwrap();
        let Some((cur, versions)) = keys.get(name) else {
            return kv_err(404, "KeyNotFound", "no such key");
        };
        let ver = ver.unwrap_or(cur);
        let Some(kek) = versions.get(ver) else {
            return kv_err(404, "KeyNotFound", "no such version");
        };
        let body: Value = serde_json::from_slice(&req.body).unwrap_or_default();
        if !ALGORITHMS.contains(&body["alg"].as_str().unwrap_or("")) {
            return kv_err(400, "BadParameter", "alg");
        }
        let c = Aes256Gcm::new(kek.into());
        let value = unb64u(body["value"].as_str().unwrap_or("")).unwrap_or_default();
        match op {
            "wrapkey" => {
                let mut nonce = [0u8; 12];
                rand::rng().fill_bytes(&mut nonce);
                let mut out = nonce.to_vec();
                out.extend(c.encrypt(&Nonce::from(nonce), value.as_slice()).unwrap());
                let kid = format!("{}/keys/{name}/{ver}", st.vault_url.lock().unwrap());
                Resp::ok(json!({"kid": kid, "value": b64u(&out)}).to_string())
            }
            "unwrapkey" => {
                if value.len() < 13 {
                    return kv_err(400, "BadParameter", "value");
                }
                let nonce: [u8; 12] = value[..12].try_into().unwrap();
                match c.decrypt(&Nonce::from(nonce), &value[12..]) {
                    Ok(pt) => Resp::ok(json!({"kid": "x", "value": b64u(&pt)}).to_string()),
                    Err(_) => kv_err(400, "BadParameter", "The parameter is invalid"),
                }
            }
            _ => kv_err(404, "NotFound", "op"),
        }
    }

    impl FakeVault {
        pub async fn start() -> Self {
            let state = Arc::new(AzState {
                vault_url: Mutex::new(String::new()),
                keys: Mutex::new(HashMap::new()),
                calls: Mutex::new(vec![]),
                token: "entra-token".into(),
            });
            let st = state.clone();
            let server = FakeServer::start(move |r| handle(&st, r)).await;
            *state.vault_url.lock().unwrap() = server.url();
            Self { server, state }
        }

        /// Adds `version` of `name` and makes it current.
        pub fn add_version(&self, name: &str, version: &str, byte: u8) {
            let mut k = self.state.keys.lock().unwrap();
            let e = k
                .entry(name.into())
                .or_insert_with(|| (version.into(), HashMap::new()));
            e.0 = version.into();
            e.1.insert(version.into(), [byte; 32]);
        }

        pub fn config(&self, name: &str) -> AzureKeyVaultConfig {
            AzureKeyVaultConfig {
                vault: self.server.url(),
                key_name: name.into(),
                key_version: None,
                algorithm: None,
                api_version: None,
                scope: None,
                token: TokenSource::Env {
                    var: "AZ_TEST_TOKEN".into(),
                },
            }
        }

        pub fn client_with(&self, cfg: AzureKeyVaultConfig) -> AzureKeyVault {
            let t = self.state.token.clone();
            AzureKeyVault::new(
                cfg,
                Arc::new(crate::creds::SystemClock),
                RetryPolicy::fast(2),
                Arc::new(move |k| (k == "AZ_TEST_TOKEN").then(|| t.clone())),
            )
            .unwrap()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::*;
    use super::*;
    use crate::kms::{object_context, open_key, seal_new};

    #[tokio::test]
    async fn wraps_binds_the_context_client_side_and_records_the_versioned_kid() {
        let f = FakeVault::start().await;
        f.add_version("bk", "v1", 1);
        let kms = f.client_with(f.config("bk"));
        let (key, enc) = seal_new(&kms, "p/c/00000001-b").await.unwrap();
        let w = enc.wrapped_key.clone().unwrap();
        assert_eq!(w.key_id, format!("{}/keys/bk/v1", f.server.url()));
        assert_eq!(w.algorithm.as_deref(), Some("RSA-OAEP-256"));
        let back = open_key(&kms, &enc, "p/c/00000001-b").await.unwrap();
        assert_eq!(back.as_bytes(), key.as_bytes());
        // A manifest that lies about its context: the vault unwraps, the embedded hash refuses.
        let err = kms.unwrap(&w, &object_context("other")).await.unwrap_err();
        assert!(format!("{err:#}").contains("context mismatch"), "{err:#}");
        assert_eq!(
            f.state.calls.lock().unwrap().clone(),
            vec!["wrapkey bk/-", "unwrapkey bk/v1", "unwrapkey bk/v1"]
        );
    }

    #[tokio::test]
    async fn tampered_blob_foreign_vault_and_bad_algorithm_are_refused() {
        let f = FakeVault::start().await;
        f.add_version("bk", "v1", 1);
        let kms = f.client_with(f.config("bk"));
        let (_, enc) = seal_new(&kms, "o").await.unwrap();
        let ctx = object_context("o");
        let w = enc.wrapped_key.clone().unwrap();

        let mut raw = unb64u(&w.wrapped).unwrap();
        raw[20] ^= 1;
        let bad = WrappedKey {
            wrapped: b64u(&raw),
            ..w.clone()
        };
        assert!(kms.unwrap(&bad, &ctx).await.is_err());

        let calls = f.state.calls.lock().unwrap().len();
        let foreign = WrappedKey {
            key_id: "https://evil.example/keys/bk/v1".into(),
            ..w.clone()
        };
        let err = kms.unwrap(&foreign, &ctx).await.unwrap_err();
        assert!(
            err.to_string().contains("not in the configured vault"),
            "{err}"
        );
        let weird = WrappedKey {
            key_id: format!("{}/keys/bk/v1/../../x", f.server.url()),
            ..w.clone()
        };
        assert!(kms.unwrap(&weird, &ctx).await.is_err());
        let alg = WrappedKey {
            algorithm: Some("none".into()),
            ..w
        };
        assert!(kms.unwrap(&alg, &ctx).await.is_err());
        assert_eq!(
            f.state.calls.lock().unwrap().len(),
            calls,
            "nothing was sent to the network for those"
        );
    }

    #[tokio::test]
    async fn rotation_pins_the_recorded_version() {
        let f = FakeVault::start().await;
        f.add_version("bk", "v1", 1);
        let kms = f.client_with(f.config("bk"));
        let (k_old, e_old) = seal_new(&kms, "o-old").await.unwrap();
        f.add_version("bk", "v2", 2);
        let (_, e_new) = seal_new(&kms, "o-new").await.unwrap();
        assert!(e_new.key_id.ends_with("/v2") && e_old.key_id.ends_with("/v1"));
        assert_eq!(
            open_key(&kms, &e_old, "o-old").await.unwrap().as_bytes(),
            k_old.as_bytes()
        );
        assert!(
            f.state
                .calls
                .lock()
                .unwrap()
                .iter()
                .any(|c| c == "unwrapkey bk/v1")
        );
    }

    #[tokio::test]
    async fn a_wrong_bearer_token_is_an_error_not_a_fallback() {
        let f = FakeVault::start().await;
        f.add_version("bk", "v1", 1);
        let mut st = f.state.token.clone();
        st.push('x');
        let kms = AzureKeyVault::new(
            f.config("bk"),
            Arc::new(crate::creds::SystemClock),
            RetryPolicy::fast(1),
            Arc::new(move |_| Some(st.clone())),
        )
        .unwrap();
        let err = format!("{:#}", seal_new(&kms, "o").await.unwrap_err());
        assert!(err.contains("Unauthorized"), "{err}");
    }

    #[test]
    fn check_config_validates_vault_names_and_algorithm() {
        let env: EnvLookup = Arc::new(|_| None);
        let c = AzureKeyVaultConfig {
            vault: "https://v.vault.azure.net/keys".into(),
            key_name: "a/b".into(),
            key_version: None,
            algorithm: Some("ROT13".into()),
            api_version: None,
            scope: None,
            token: TokenSource::Env { var: "T".into() },
        };
        let p = c.check_config(&env).join("; ");
        assert!(
            p.contains("vault must be")
                && p.contains("keyName")
                && p.contains("algorithm")
                && p.contains("T is not set"),
            "{p}"
        );
    }
}
