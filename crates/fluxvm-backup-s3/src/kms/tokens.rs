// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! OAuth bearer tokens for the GCP and Azure KMS drivers, cached and refreshed before expiry like
//! [`crate::creds::CredentialCache`] does for AWS keys, on the same injectable clock.
//!
//! Sources: a token in an environment variable or a file (re-read every few minutes), the GCE metadata
//! server or Azure IMDS (opt-in, host only), GCP workload identity federation (STS token exchange of a
//! JWT read from a file), and Entra client credentials or a federated client assertion. Not
//! implemented: service-account key JWTs (needs RSA signing) and service-account impersonation.

use crate::creds::{Clock, EnvLookup};
use crate::http::{RetryPolicy, send_retry, uri_encode};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

const REREAD_SECS: i64 = 300;
const MARGIN_SECS: i64 = 300;
const GCE_METADATA: &str = "http://metadata.google.internal";
const AZURE_IMDS: &str = "http://169.254.169.254";
const GCP_STS: &str = "https://sts.googleapis.com";
const ENTRA: &str = "https://login.microsoftonline.com";
pub const GCP_SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
pub const AZURE_VAULT_SCOPE: &str = "https://vault.azure.net/.default";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cloud {
    Gcp,
    Azure,
}

/// Where a bearer token comes from. Carries names and paths only, never a token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum TokenSource {
    /// An access token in an environment variable.
    #[serde(rename_all = "camelCase")]
    Env { var: String },
    /// An access token in a file (written by a sidecar or a cron job).
    #[serde(rename_all = "camelCase")]
    File { path: PathBuf },
    /// GCE metadata server or Azure IMDS. Off unless `enabled`: guests must never reach metadata.
    #[serde(rename_all = "camelCase")]
    Metadata {
        #[serde(default)]
        enabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        endpoint: Option<String>,
        /// Azure user-assigned identity.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_id: Option<String>,
    },
    /// GCP workload identity federation: exchange the JWT in `tokenFile` at the STS endpoint.
    #[serde(rename_all = "camelCase")]
    ExternalAccount {
        /// `//iam.googleapis.com/projects/N/locations/global/workloadIdentityPools/P/providers/Q`
        audience: String,
        token_file: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sts_endpoint: Option<String>,
    },
    /// Entra client credentials; the secret is read from the environment variable `secretVar`.
    #[serde(rename_all = "camelCase")]
    ClientSecret {
        tenant: String,
        client_id: String,
        secret_var: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        authority_host: Option<String>,
    },
    /// Entra workload identity: a JWT in `tokenFile` is the client assertion.
    #[serde(rename_all = "camelCase")]
    FederatedAssertion {
        tenant: String,
        client_id: String,
        token_file: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        authority_host: Option<String>,
    },
}

impl TokenSource {
    /// Problems visible without network.
    pub fn check(&self, cloud: Cloud, env: &EnvLookup) -> Vec<String> {
        let mut out = vec![];
        let wrong = |what: &str, only: &str| format!("token source {what} only works with {only}");
        let file = |p: &PathBuf, out: &mut Vec<String>| {
            if let Err(e) = std::fs::read_to_string(p) {
                out.push(format!("cannot read token file {}: {e}", p.display()));
            }
        };
        match self {
            TokenSource::Env { var } => {
                if env(var).is_none() {
                    out.push(format!("environment variable {var} is not set"));
                }
            }
            TokenSource::File { path } => file(path, &mut out),
            TokenSource::Metadata { enabled, .. } => {
                if !enabled {
                    out.push(
                        "metadata token source is off: set \"enabled\": true to opt in (host only)"
                            .into(),
                    );
                }
            }
            TokenSource::ExternalAccount {
                audience,
                token_file,
                ..
            } => {
                if cloud != Cloud::Gcp {
                    out.push(wrong("external-account", "gcp-kms"));
                }
                if audience.is_empty() {
                    out.push("external-account audience is empty".into());
                }
                file(token_file, &mut out);
            }
            TokenSource::ClientSecret {
                tenant,
                client_id,
                secret_var,
                ..
            } => {
                if cloud != Cloud::Azure {
                    out.push(wrong("client-secret", "azure-keyvault"));
                }
                if tenant.is_empty() || client_id.is_empty() {
                    out.push("client-secret needs tenant and clientId".into());
                }
                if env(secret_var).is_none() {
                    out.push(format!("environment variable {secret_var} is not set"));
                }
            }
            TokenSource::FederatedAssertion {
                tenant,
                client_id,
                token_file,
                ..
            } => {
                if cloud != Cloud::Azure {
                    out.push(wrong("federated-assertion", "azure-keyvault"));
                }
                if tenant.is_empty() || client_id.is_empty() {
                    out.push("federated-assertion needs tenant and clientId".into());
                }
                file(token_file, &mut out);
            }
        }
        out
    }
}

struct Cached {
    token: String,
    refresh_at: DateTime<Utc>,
}

/// Resolves a [`TokenSource`] into a bearer token and refreshes it before it expires.
pub struct TokenCache {
    source: TokenSource,
    cloud: Cloud,
    scope: String,
    clock: Arc<dyn Clock>,
    http: reqwest::Client,
    retry: RetryPolicy,
    env: EnvLookup,
    cur: tokio::sync::Mutex<Option<Cached>>,
}

impl std::fmt::Debug for TokenCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenCache")
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

impl TokenCache {
    pub fn new(
        source: TokenSource,
        cloud: Cloud,
        scope: &str,
        clock: Arc<dyn Clock>,
        retry: RetryPolicy,
        env: EnvLookup,
    ) -> Result<Self> {
        Ok(Self {
            source,
            cloud,
            scope: scope.into(),
            clock,
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .build()?,
            retry,
            env,
            cur: tokio::sync::Mutex::new(None),
        })
    }

    pub async fn get(&self) -> Result<String> {
        let mut cur = self.cur.lock().await;
        let now = self.clock.now();
        if let Some(c) = cur.as_ref()
            && now < c.refresh_at
        {
            return Ok(c.token.clone());
        }
        let (token, expires_in) = self.fetch().await?;
        let now = self.clock.now();
        let refresh_at = match expires_in {
            Some(s) if s > MARGIN_SECS * 2 => now + Duration::seconds(s - MARGIN_SECS),
            Some(s) => now + Duration::seconds(s.max(2) / 2),
            None => now + Duration::seconds(REREAD_SECS),
        };
        *cur = Some(Cached {
            token: token.clone(),
            refresh_at,
        });
        Ok(token)
    }

    /// The service said the token is no good: fetch a new one next time.
    pub async fn invalidate(&self) {
        *self.cur.lock().await = None;
    }

    pub fn refreshable(&self) -> bool {
        true
    }

    async fn fetch(&self) -> Result<(String, Option<i64>)> {
        match &self.source {
            TokenSource::Env { var } => Ok((
                (self.env)(var)
                    .with_context(|| format!("environment variable {var} is not set"))?,
                None,
            )),
            TokenSource::File { path } => {
                let t = tokio::fs::read_to_string(path)
                    .await
                    .with_context(|| format!("reading token file {}", path.display()))?;
                let t = t.trim().to_string();
                if t.is_empty() {
                    bail!("token file {} is empty", path.display());
                }
                Ok((t, None))
            }
            TokenSource::Metadata {
                enabled,
                endpoint,
                client_id,
            } => {
                if !*enabled {
                    bail!(
                        "metadata token source is off; set \"enabled\": true to opt in (host only, never from a guest)"
                    );
                }
                self.metadata(endpoint.as_deref(), client_id.as_deref())
                    .await
            }
            TokenSource::ExternalAccount {
                audience,
                token_file,
                sts_endpoint,
            } => {
                let subject = read_jwt(token_file).await?;
                let url = format!(
                    "{}/v1/token",
                    sts_endpoint
                        .as_deref()
                        .unwrap_or(GCP_STS)
                        .trim_end_matches('/')
                );
                let body = serde_json::json!({
                    "grantType": "urn:ietf:params:oauth:grant-type:token-exchange",
                    "audience": audience,
                    "scope": self.scope,
                    "requestedTokenType": "urn:ietf:params:oauth:token-type:access_token",
                    "subjectToken": subject,
                    "subjectTokenType": "urn:ietf:params:oauth:token-type:jwt",
                })
                .to_string();
                let resp = send_retry(&self.retry, || {
                    self.http
                        .post(&url)
                        .header("content-type", "application/json")
                        .body(body.clone())
                })
                .await
                .with_context(|| format!("calling the STS endpoint {url}"))?;
                token_reply(resp, "GCP STS token exchange").await
            }
            TokenSource::ClientSecret {
                tenant,
                client_id,
                secret_var,
                authority_host,
            } => {
                let secret = (self.env)(secret_var)
                    .with_context(|| format!("environment variable {secret_var} is not set"))?;
                let form = format!(
                    "grant_type=client_credentials&client_id={}&client_secret={}&scope={}",
                    uri_encode(client_id, false),
                    uri_encode(&secret, false),
                    uri_encode(&self.scope, false)
                );
                self.entra(tenant, authority_host.as_deref(), form).await
            }
            TokenSource::FederatedAssertion {
                tenant,
                client_id,
                token_file,
                authority_host,
            } => {
                let jwt = read_jwt(token_file).await?;
                let form = format!(
                    "grant_type=client_credentials&client_id={}&scope={}&client_assertion_type={}&client_assertion={}",
                    uri_encode(client_id, false),
                    uri_encode(&self.scope, false),
                    uri_encode(
                        "urn:ietf:params:oauth:client-assertion-type:jwt-bearer",
                        false
                    ),
                    uri_encode(&jwt, false)
                );
                self.entra(tenant, authority_host.as_deref(), form).await
            }
        }
    }

    async fn entra(
        &self,
        tenant: &str,
        authority: Option<&str>,
        form: String,
    ) -> Result<(String, Option<i64>)> {
        let url = format!(
            "{}/{}/oauth2/v2.0/token",
            authority.unwrap_or(ENTRA).trim_end_matches('/'),
            uri_encode(tenant, false)
        );
        let resp = send_retry(&self.retry, || {
            self.http
                .post(&url)
                .header("content-type", "application/x-www-form-urlencoded")
                .body(form.clone())
        })
        .await
        .with_context(|| format!("calling the Entra token endpoint {url}"))?;
        token_reply(resp, "Entra token request").await
    }

    async fn metadata(
        &self,
        endpoint: Option<&str>,
        client_id: Option<&str>,
    ) -> Result<(String, Option<i64>)> {
        let resp = match self.cloud {
            Cloud::Gcp => {
                let url = format!(
                    "{}/computeMetadata/v1/instance/service-accounts/default/token",
                    endpoint.unwrap_or(GCE_METADATA).trim_end_matches('/')
                );
                send_retry(&self.retry, || {
                    self.http.get(&url).header("metadata-flavor", "Google")
                })
                .await
                .context("calling the GCE metadata server")?
            }
            Cloud::Azure => {
                let resource = self.scope.trim_end_matches("/.default");
                let mut url = format!(
                    "{}/metadata/identity/oauth2/token?api-version=2018-02-01&resource={}",
                    endpoint.unwrap_or(AZURE_IMDS).trim_end_matches('/'),
                    uri_encode(resource, false)
                );
                if let Some(c) = client_id {
                    url.push_str(&format!("&client_id={}", uri_encode(c, false)));
                }
                send_retry(&self.retry, || {
                    self.http.get(&url).header("metadata", "true")
                })
                .await
                .context("calling Azure IMDS")?
            }
        };
        token_reply(resp, "metadata token request").await
    }
}

async fn read_jwt(path: &PathBuf) -> Result<String> {
    let t = tokio::fs::read_to_string(path)
        .await
        .with_context(|| format!("reading token file {}", path.display()))?;
    let t = t.trim();
    if t.is_empty() {
        bail!("token file {} is empty", path.display());
    }
    Ok(t.to_string())
}

/// `access_token` and `expires_in` (a number or a string) from a token endpoint reply.
async fn token_reply(resp: reqwest::Response, what: &str) -> Result<(String, Option<i64>)> {
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        // Token endpoints name the problem in `error` and `error_description`; never echo the body whole.
        let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
        bail!(
            "{what}: {status} {} {}",
            super::short(v["error"].as_str().unwrap_or("")),
            super::short(v["error_description"].as_str().unwrap_or(""))
        );
    }
    let v: serde_json::Value =
        serde_json::from_str(&body).with_context(|| format!("{what}: reply is not JSON"))?;
    let token = v["access_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .with_context(|| format!("{what}: reply has no access_token"))?
        .to_string();
    let expires = match &v["expires_in"] {
        serde_json::Value::Number(n) => n.as_i64(),
        serde_json::Value::String(s) => s.parse().ok(),
        _ => None,
    };
    Ok((token, expires))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::creds::ManualClock;
    use crate::testutil::{FakeServer, Resp};
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn env(pairs: &[(&str, &str)]) -> EnvLookup {
        let m: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Arc::new(move |k| m.get(k).cloned())
    }

    fn cache(src: TokenSource, cloud: Cloud, clock: Arc<ManualClock>, e: EnvLookup) -> TokenCache {
        TokenCache::new(src, cloud, "scope", clock, RetryPolicy::fast(2), e).unwrap()
    }

    #[tokio::test]
    async fn gcp_federation_exchanges_the_jwt_and_refreshes_before_expiry() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("jwt");
        std::fs::write(&f, "JWT-1\n").unwrap();
        let n = Arc::new(AtomicU32::new(0));
        let n2 = n.clone();
        let sts = FakeServer::start(move |r| {
            let i = n2.fetch_add(1, Ordering::SeqCst) + 1;
            let v: serde_json::Value = serde_json::from_slice(&r.body).unwrap();
            assert_eq!(v["subjectToken"], "JWT-1");
            assert_eq!(v["audience"], "//iam/aud");
            Resp::ok(format!(r#"{{"access_token":"tok{i}","expires_in":3600}}"#))
        })
        .await;
        let clock = ManualClock::new(Utc::now());
        let c = cache(
            TokenSource::ExternalAccount {
                audience: "//iam/aud".into(),
                token_file: f,
                sts_endpoint: Some(sts.url()),
            },
            Cloud::Gcp,
            clock.clone(),
            env(&[]),
        );
        assert_eq!(c.get().await.unwrap(), "tok1");
        assert_eq!(c.get().await.unwrap(), "tok1");
        clock.advance(Duration::seconds(3600 - 200));
        assert_eq!(
            c.get().await.unwrap(),
            "tok2",
            "refreshed inside the margin"
        );
        assert_eq!(n.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn azure_client_secret_and_federated_assertion_post_the_right_form() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("jwt");
        std::fs::write(&f, "ASSERT").unwrap();
        let ep = FakeServer::start(|r| {
            assert_eq!(r.path, "/ten/oauth2/v2.0/token");
            let b = String::from_utf8(r.body.clone()).unwrap();
            assert!(b.contains("client_id=cid"), "{b}");
            if b.contains("client_assertion=ASSERT") {
                assert!(b.contains("client-assertion-type%3Ajwt-bearer"), "{b}");
            } else {
                assert!(b.contains("client_secret=s%2Fecret"), "{b}");
            }
            Resp::ok(r#"{"access_token":"entra-tok","expires_in":"3599"}"#)
        })
        .await;
        let clock = ManualClock::new(Utc::now());
        let a = cache(
            TokenSource::ClientSecret {
                tenant: "ten".into(),
                client_id: "cid".into(),
                secret_var: "SEC".into(),
                authority_host: Some(ep.url()),
            },
            Cloud::Azure,
            clock.clone(),
            env(&[("SEC", "s/ecret")]),
        );
        assert_eq!(a.get().await.unwrap(), "entra-tok");
        let b = cache(
            TokenSource::FederatedAssertion {
                tenant: "ten".into(),
                client_id: "cid".into(),
                token_file: f,
                authority_host: Some(ep.url()),
            },
            Cloud::Azure,
            clock,
            env(&[]),
        );
        assert_eq!(b.get().await.unwrap(), "entra-tok");
    }

    #[tokio::test]
    async fn metadata_is_off_by_default_and_sends_the_flavor_headers() {
        let clock = ManualClock::new(Utc::now());
        let off = cache(
            TokenSource::Metadata {
                enabled: false,
                endpoint: None,
                client_id: None,
            },
            Cloud::Gcp,
            clock.clone(),
            env(&[]),
        );
        assert!(off.get().await.unwrap_err().to_string().contains("off"));
        let gce = FakeServer::start(|r| {
            assert_eq!(r.header("metadata-flavor"), Some("Google"));
            Resp::ok(r#"{"access_token":"gce","expires_in":100}"#)
        })
        .await;
        let on = cache(
            TokenSource::Metadata {
                enabled: true,
                endpoint: Some(gce.url()),
                client_id: None,
            },
            Cloud::Gcp,
            clock.clone(),
            env(&[]),
        );
        assert_eq!(on.get().await.unwrap(), "gce");
        let imds = FakeServer::start(|r| {
            assert_eq!(r.header("metadata"), Some("true"));
            assert!(
                r.query.contains("resource=https%3A%2F%2Fvault.azure.net"),
                "{}",
                r.query
            );
            Resp::ok(r#"{"access_token":"imds","expires_in":"100"}"#)
        })
        .await;
        let az = TokenCache::new(
            TokenSource::Metadata {
                enabled: true,
                endpoint: Some(imds.url()),
                client_id: None,
            },
            Cloud::Azure,
            AZURE_VAULT_SCOPE,
            clock,
            RetryPolicy::fast(1),
            env(&[]),
        )
        .unwrap();
        assert_eq!(az.get().await.unwrap(), "imds");
    }

    #[tokio::test]
    async fn env_and_file_tokens_are_reread_and_errors_carry_no_token() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("t");
        std::fs::write(&f, "file-token").unwrap();
        let clock = ManualClock::new(Utc::now());
        let c = cache(
            TokenSource::File { path: f.clone() },
            Cloud::Gcp,
            clock.clone(),
            env(&[]),
        );
        assert_eq!(c.get().await.unwrap(), "file-token");
        std::fs::write(&f, "rotated").unwrap();
        assert_eq!(
            c.get().await.unwrap(),
            "file-token",
            "cached until the re-read time"
        );
        clock.advance(Duration::seconds(REREAD_SECS + 1));
        assert_eq!(c.get().await.unwrap(), "rotated");

        let e = cache(
            TokenSource::Env { var: "TOK".into() },
            Cloud::Azure,
            clock.clone(),
            env(&[]),
        );
        assert!(e.get().await.unwrap_err().to_string().contains("TOK"));

        let bad = FakeServer::start(|_| {
            Resp::status(
                400,
                r#"{"error":"invalid_client","error_description":"AADSTS7000215 bad secret"}"#,
            )
        })
        .await;
        let x = cache(
            TokenSource::ClientSecret {
                tenant: "t".into(),
                client_id: "c".into(),
                secret_var: "S".into(),
                authority_host: Some(bad.url()),
            },
            Cloud::Azure,
            clock,
            env(&[("S", "SUPER-SECRET")]),
        );
        let err = format!("{:#}", x.get().await.unwrap_err());
        assert!(err.contains("invalid_client"), "{err}");
        assert!(!err.contains("SUPER-SECRET"));
    }

    #[test]
    fn check_flags_wrong_cloud_and_missing_inputs() {
        let e = env(&[]);
        let p = TokenSource::ExternalAccount {
            audience: "a".into(),
            token_file: "/nope".into(),
            sts_endpoint: None,
        }
        .check(Cloud::Azure, &e);
        assert!(p.iter().any(|s| s.contains("only works with gcp-kms")));
        assert!(p.iter().any(|s| s.contains("cannot read token file")));
        assert!(
            TokenSource::Env { var: "X".into() }
                .check(Cloud::Gcp, &e)
                .iter()
                .any(|s| s.contains("X is not set"))
        );
        assert!(
            TokenSource::Metadata {
                enabled: false,
                endpoint: None,
                client_id: None
            }
            .check(Cloud::Gcp, &e)[0]
                .contains("opt in")
        );
    }
}
