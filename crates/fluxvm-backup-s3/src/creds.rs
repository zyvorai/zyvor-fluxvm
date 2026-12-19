// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Where S3 credentials come from, and keeping them fresh.
//!
//! A [`CredentialSource`] is the (secret-free) description that travels in the
//! backup target JSON. A [`CredentialCache`] resolves it into
//! [`Credentials`], remembers them, and fetches new ones shortly before they
//! expire, so a multi-hour multipart upload does not die on an expired session
//! token. Time comes from an injectable [`Clock`].
//!
//! Secrets are never logged: [`Credentials`] has a redacting `Debug`, and the
//! errors here name files, variables and endpoints, never values.

use crate::http::{RetryPolicy, send_retry, uri_encode, xml_text};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;

/// How long before expiry a refresh happens unless the target says otherwise.
pub const DEFAULT_REFRESH_MARGIN_SECS: u64 = 300;
/// Credentials without an expiry (environment, shared file) are re-read this often.
const REREAD_SECS: i64 = 300;
const DEFAULT_IMDS: &str = "http://169.254.169.254";
const ECS_HOST: &str = "http://169.254.170.2";

/// The source of "now"; tests move it by hand.
pub trait Clock: Send + Sync {
    fn now(&self) -> DateTime<Utc>;
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// A clock that only moves when told to.
pub struct ManualClock(std::sync::Mutex<DateTime<Utc>>);

impl ManualClock {
    pub fn new(at: DateTime<Utc>) -> Arc<Self> {
        Arc::new(Self(std::sync::Mutex::new(at)))
    }
    pub fn advance(&self, by: Duration) {
        let mut g = self.0.lock().unwrap_or_else(|p| p.into_inner());
        *g += by;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// One set of S3 credentials.
#[derive(Clone)]
pub struct Credentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
    /// When the session token stops working; `None` for long-lived keys.
    pub expires_at: Option<DateTime<Utc>>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("access_key_id", &self.access_key_id)
            .field("has_session_token", &self.session_token.is_some())
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// Where credentials come from. Carries no secrets, only names and paths.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum CredentialSource {
    /// `accessKeyId`, `secretAccessKey` and `sessionToken` on the target itself.
    #[default]
    Static,
    /// Read from environment variables each time they are needed (re-read every few minutes).
    #[serde(rename_all = "camelCase")]
    Env {
        #[serde(default = "d_ak_var")]
        access_key_id_var: String,
        #[serde(default = "d_sk_var")]
        secret_access_key_var: String,
        #[serde(default = "d_st_var")]
        session_token_var: String,
    },
    /// A profile in an AWS shared-credentials file (`~/.aws/credentials`).
    #[serde(rename_all = "camelCase")]
    SharedFile {
        /// Defaults to `AWS_SHARED_CREDENTIALS_FILE`, then `~/.aws/credentials`.
        #[serde(default)]
        path: Option<PathBuf>,
        #[serde(default = "d_profile")]
        profile: String,
    },
    /// `AssumeRoleWithWebIdentity` with a token read from a file (a Kubernetes
    /// projected token, an IRSA token, or a Haven-issued workload token). The
    /// token file is re-read on every refresh, so rotation just works.
    #[serde(rename_all = "camelCase")]
    WebIdentity {
        role_arn: String,
        token_file: PathBuf,
        /// Defaults to `https://sts.<region>.amazonaws.com`.
        #[serde(default)]
        sts_endpoint: Option<String>,
        #[serde(default = "d_session")]
        session_name: String,
        #[serde(default)]
        duration_secs: Option<u32>,
    },
    /// ECS task credentials, else EC2 IMDSv2 instance profile. Off unless
    /// `enabled` is true: guests cannot reach metadata (and must not), so this is
    /// for the host only.
    #[serde(rename_all = "camelCase")]
    InstanceMetadata {
        #[serde(default)]
        enabled: bool,
        /// IMDS base URL; defaults to `http://169.254.169.254`.
        #[serde(default)]
        endpoint: Option<String>,
        /// Full URL of an ECS-style credentials endpoint; defaults to the
        /// `AWS_CONTAINER_CREDENTIALS_FULL_URI` / `..._RELATIVE_URI` variables.
        #[serde(default)]
        container_credentials_uri: Option<String>,
    },
}

fn d_ak_var() -> String {
    "AWS_ACCESS_KEY_ID".into()
}
fn d_sk_var() -> String {
    "AWS_SECRET_ACCESS_KEY".into()
}
fn d_st_var() -> String {
    "AWS_SESSION_TOKEN".into()
}
fn d_profile() -> String {
    "default".into()
}
fn d_session() -> String {
    "fluxvm-backup".into()
}

/// Environment lookup; tests pass a map instead of touching the process environment.
pub type EnvLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

pub fn process_env() -> EnvLookup {
    Arc::new(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
}

impl CredentialSource {
    pub fn is_static(&self) -> bool {
        matches!(self, CredentialSource::Static)
    }

    /// Problems visible without any network: unset variables, a missing token file, a disabled opt-in.
    pub fn check(&self, env: &EnvLookup) -> Vec<String> {
        let mut out = vec![];
        match self {
            CredentialSource::Static => {}
            CredentialSource::Env {
                access_key_id_var,
                secret_access_key_var,
                ..
            } => {
                for v in [access_key_id_var, secret_access_key_var] {
                    if env(v).is_none() {
                        out.push(format!("environment variable {v} is not set"));
                    }
                }
            }
            CredentialSource::SharedFile { path, profile } => {
                let p = shared_path(path, env);
                match std::fs::read_to_string(&p) {
                    Err(e) => {
                        out.push(format!("cannot read credentials file {}: {e}", p.display()))
                    }
                    Ok(text) => {
                        if parse_profile(&text, profile).is_none() {
                            out.push(format!(
                                "profile {profile:?} with an access key is not in {}",
                                p.display()
                            ));
                        }
                    }
                }
            }
            CredentialSource::WebIdentity {
                role_arn,
                token_file,
                sts_endpoint,
                ..
            } => {
                if !role_arn.starts_with("arn:") {
                    out.push(format!("roleArn {role_arn:?} is not an ARN"));
                }
                if let Err(e) = std::fs::read_to_string(token_file) {
                    out.push(format!(
                        "cannot read token file {}: {e}",
                        token_file.display()
                    ));
                }
                if let Some(e) = sts_endpoint
                    && !(e.starts_with("https://") || e.starts_with("http://"))
                {
                    out.push("stsEndpoint needs an http:// or https:// URL".into());
                }
            }
            CredentialSource::InstanceMetadata { enabled, .. } => {
                if !enabled {
                    out.push(
                        "instance-metadata credentials are off: set \"enabled\": true to opt in (host only; guests cannot reach metadata)"
                            .into(),
                    );
                }
            }
        }
        out
    }
}

fn shared_path(path: &Option<PathBuf>, env: &EnvLookup) -> PathBuf {
    if let Some(p) = path {
        return p.clone();
    }
    if let Some(p) = env("AWS_SHARED_CREDENTIALS_FILE") {
        return PathBuf::from(p);
    }
    PathBuf::from(env("HOME").unwrap_or_default())
        .join(".aws")
        .join("credentials")
}

/// The keys of `[profile]` in an INI-style credentials file (`[profile name]` is accepted too).
fn parse_profile(text: &str, profile: &str) -> Option<Credentials> {
    let mut in_section = false;
    let (mut ak, mut sk, mut st) = (None, None, None);
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            let name = name.trim();
            let name = name.strip_prefix("profile ").unwrap_or(name).trim();
            in_section = name == profile;
            continue;
        }
        if !in_section {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let v = v.trim().to_string();
            match k.trim() {
                "aws_access_key_id" => ak = Some(v),
                "aws_secret_access_key" => sk = Some(v),
                "aws_session_token" | "aws_security_token" => st = Some(v),
                _ => {}
            }
        }
    }
    Some(Credentials {
        access_key_id: ak?,
        secret_access_key: sk?,
        session_token: st,
        expires_at: None,
    })
}

struct Cached {
    creds: Credentials,
    /// Fetch again at or after this instant; `None` means never (long-lived static keys).
    refresh_at: Option<DateTime<Utc>>,
}

/// Resolves a [`CredentialSource`] and refreshes before expiry.
pub struct CredentialCache {
    source: CredentialSource,
    fixed: Option<Credentials>,
    region: String,
    clock: Arc<dyn Clock>,
    margin: Duration,
    http: reqwest::Client,
    retry: RetryPolicy,
    env: EnvLookup,
    cur: tokio::sync::Mutex<Option<Cached>>,
}

impl CredentialCache {
    /// `fixed` holds the keys that sit on the target itself; only `Static` uses them.
    pub fn new(
        source: CredentialSource,
        fixed: Option<Credentials>,
        region: &str,
        margin_secs: Option<u64>,
        clock: Arc<dyn Clock>,
        retry: RetryPolicy,
    ) -> Result<Self> {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()?;
        Ok(Self {
            source,
            fixed,
            region: region.to_string(),
            clock,
            margin: Duration::seconds(margin_secs.unwrap_or(DEFAULT_REFRESH_MARGIN_SECS) as i64),
            http,
            retry,
            env: process_env(),
            cur: tokio::sync::Mutex::new(None),
        })
    }

    pub fn with_env(mut self, env: EnvLookup) -> Self {
        self.env = env;
        self
    }

    /// True when `invalidate` can lead to different credentials.
    pub fn refreshable(&self) -> bool {
        !self.source.is_static()
    }

    /// The credentials to sign with now, refreshed if they are about to expire.
    pub async fn get(&self) -> Result<Credentials> {
        let mut cur = self.cur.lock().await;
        let now = self.clock.now();
        if let Some(c) = cur.as_ref()
            && c.refresh_at.is_none_or(|t| now < t)
        {
            return Ok(c.creds.clone());
        }
        let creds = self.fetch().await?;
        let now = self.clock.now();
        let refresh_at = match (&self.source, creds.expires_at) {
            (CredentialSource::Static, _) => None,
            (_, Some(exp)) if exp - self.margin > now => Some(exp - self.margin),
            // Shorter-lived than the margin: refresh halfway to expiry instead of on every call.
            (_, Some(exp)) => Some(now + (exp - now) / 2),
            (_, None) => Some(now + Duration::seconds(REREAD_SECS)),
        };
        *cur = Some(Cached {
            creds: creds.clone(),
            refresh_at,
        });
        Ok(creds)
    }

    /// Drops the cached credentials, so the next `get` fetches again (the server said they are expired).
    pub async fn invalidate(&self) {
        *self.cur.lock().await = None;
    }

    async fn fetch(&self) -> Result<Credentials> {
        match &self.source {
            CredentialSource::Static => self
                .fixed
                .clone()
                .filter(|c| !c.access_key_id.is_empty() && !c.secret_access_key.is_empty())
                .context("static credentials need accessKeyId and secretAccessKey"),
            CredentialSource::Env {
                access_key_id_var,
                secret_access_key_var,
                session_token_var,
            } => {
                let need = |v: &str| {
                    (self.env)(v).with_context(|| format!("environment variable {v} is not set"))
                };
                Ok(Credentials {
                    access_key_id: need(access_key_id_var)?,
                    secret_access_key: need(secret_access_key_var)?,
                    session_token: (self.env)(session_token_var),
                    expires_at: None,
                })
            }
            CredentialSource::SharedFile { path, profile } => {
                let p = shared_path(path, &self.env);
                let text = tokio::fs::read_to_string(&p)
                    .await
                    .with_context(|| format!("reading credentials file {}", p.display()))?;
                parse_profile(&text, profile).with_context(|| {
                    format!(
                        "profile {profile:?} with an access key is not in {}",
                        p.display()
                    )
                })
            }
            CredentialSource::WebIdentity {
                role_arn,
                token_file,
                sts_endpoint,
                session_name,
                duration_secs,
            } => {
                self.web_identity(
                    role_arn,
                    token_file,
                    sts_endpoint,
                    session_name,
                    *duration_secs,
                )
                .await
            }
            CredentialSource::InstanceMetadata {
                enabled,
                endpoint,
                container_credentials_uri,
            } => {
                if !*enabled {
                    bail!(
                        "instance-metadata credentials are off; set \"enabled\": true to opt in (host only, never from a guest)"
                    );
                }
                self.metadata(endpoint.as_deref(), container_credentials_uri.as_deref())
                    .await
            }
        }
    }

    async fn web_identity(
        &self,
        role_arn: &str,
        token_file: &PathBuf,
        sts_endpoint: &Option<String>,
        session_name: &str,
        duration_secs: Option<u32>,
    ) -> Result<Credentials> {
        let token = tokio::fs::read_to_string(token_file)
            .await
            .with_context(|| format!("reading web identity token file {}", token_file.display()))?;
        let token = token.trim();
        if token.is_empty() {
            bail!("web identity token file {} is empty", token_file.display());
        }
        let endpoint = sts_endpoint
            .clone()
            .unwrap_or_else(|| format!("https://sts.{}.amazonaws.com", self.region));
        let mut form = format!(
            "Action=AssumeRoleWithWebIdentity&Version=2011-06-15&RoleArn={}&RoleSessionName={}&WebIdentityToken={}",
            uri_encode(role_arn, false),
            uri_encode(session_name, false),
            uri_encode(token, false),
        );
        if let Some(d) = duration_secs {
            form.push_str(&format!("&DurationSeconds={d}"));
        }
        let resp = send_retry(&self.retry, || {
            self.http
                .post(&endpoint)
                .header("content-type", "application/x-www-form-urlencoded")
                .header("accept", "text/xml")
                .body(form.clone())
        })
        .await
        .with_context(|| format!("calling STS at {endpoint}"))?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!(
                "STS AssumeRoleWithWebIdentity at {endpoint}: {status} {} {}",
                xml_text(&body, "Code").unwrap_or(""),
                xml_text(&body, "Message").unwrap_or("")
            );
        }
        let field = |t: &str| {
            xml_text(&body, t)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .with_context(|| format!("STS response has no {t}"))
        };
        Ok(Credentials {
            access_key_id: field("AccessKeyId")?.to_string(),
            secret_access_key: field("SecretAccessKey")?.to_string(),
            session_token: Some(field("SessionToken")?.to_string()),
            expires_at: Some(parse_time(field("Expiration")?)?),
        })
    }

    async fn metadata(
        &self,
        imds: Option<&str>,
        container_uri: Option<&str>,
    ) -> Result<Credentials> {
        // ECS task role, when the platform set it up.
        let ecs = container_uri.map(str::to_string).or_else(|| {
            (self.env)("AWS_CONTAINER_CREDENTIALS_FULL_URI").or_else(|| {
                (self.env)("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI")
                    .map(|r| format!("{ECS_HOST}{r}"))
            })
        });
        if let Some(url) = ecs {
            let auth = match (self.env)("AWS_CONTAINER_AUTHORIZATION_TOKEN") {
                Some(t) => Some(t),
                None => match (self.env)("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE") {
                    Some(f) => Some(
                        tokio::fs::read_to_string(&f)
                            .await
                            .with_context(|| format!("reading {f}"))?
                            .trim()
                            .to_string(),
                    ),
                    None => None,
                },
            };
            let resp = send_retry(&self.retry, || {
                let r = self.http.get(&url);
                match &auth {
                    Some(a) => r.header("authorization", a),
                    None => r,
                }
            })
            .await
            .with_context(|| format!("calling the container credentials endpoint {url}"))?;
            return metadata_json(resp, "container credentials endpoint").await;
        }
        // EC2 IMDSv2: session token first, then role name, then the credentials.
        let base = imds
            .unwrap_or(DEFAULT_IMDS)
            .trim_end_matches('/')
            .to_string();
        let tok = send_retry(&self.retry, || {
            self.http
                .put(format!("{base}/latest/api/token"))
                .header("x-aws-ec2-metadata-token-ttl-seconds", "300")
        })
        .await
        .with_context(|| format!("calling IMDS at {base}"))?;
        if !tok.status().is_success() {
            bail!("IMDSv2 token request at {base}: {}", tok.status());
        }
        let tok = tok.text().await?;
        let get = |path: String| {
            let tok = tok.clone();
            let base = base.clone();
            async move {
                send_retry(&self.retry, || {
                    self.http
                        .get(format!("{base}{path}"))
                        .header("x-aws-ec2-metadata-token", &tok)
                })
                .await
            }
        };
        let role = get("/latest/meta-data/iam/security-credentials/".into()).await?;
        if !role.status().is_success() {
            bail!(
                "IMDS role lookup: {} (is an instance profile attached?)",
                role.status()
            );
        }
        let role = role.text().await?;
        let role = role.lines().next().unwrap_or("").trim().to_string();
        if role.is_empty() {
            bail!("IMDS reports no instance profile role");
        }
        let resp = get(format!("/latest/meta-data/iam/security-credentials/{role}")).await?;
        metadata_json(resp, "IMDS credentials").await
    }
}

async fn metadata_json(resp: reqwest::Response, what: &str) -> Result<Credentials> {
    let status = resp.status();
    if !status.is_success() {
        bail!("{what}: {status}");
    }
    let text = resp.text().await?;
    let v: serde_json::Value =
        serde_json::from_str(&text).with_context(|| format!("{what} returned invalid JSON"))?;
    let s = |k: &str| {
        v[k].as_str()
            .map(str::to_string)
            .with_context(|| format!("{what} response has no {k}"))
    };
    Ok(Credentials {
        access_key_id: s("AccessKeyId")?,
        secret_access_key: s("SecretAccessKey")?,
        session_token: Some(s("Token")?),
        expires_at: Some(parse_time(&s("Expiration")?)?),
    })
}

fn parse_time(s: &str) -> Result<DateTime<Utc>> {
    Ok(DateTime::parse_from_rfc3339(s)
        .with_context(|| format!("unparseable expiration {s:?}"))?
        .with_timezone(&Utc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{FakeServer, Resp};
    use chrono::TimeZone;
    use std::collections::HashMap;
    use std::sync::Mutex;

    fn t0() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap()
    }

    fn env_of(pairs: &[(&str, &str)]) -> EnvLookup {
        let m: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Arc::new(move |k| m.get(k).cloned())
    }

    fn cache(source: CredentialSource, clock: Arc<dyn Clock>, env: EnvLookup) -> CredentialCache {
        CredentialCache::new(source, None, "eu-west-1", None, clock, RetryPolicy::fast(3))
            .unwrap()
            .with_env(env)
    }

    fn sts_xml(ak: &str, exp: &str) -> String {
        format!(
            "<AssumeRoleWithWebIdentityResponse><AssumeRoleWithWebIdentityResult><Credentials>\
             <AccessKeyId>{ak}</AccessKeyId><SecretAccessKey>SECRET-{ak}</SecretAccessKey>\
             <SessionToken>TOKEN-{ak}</SessionToken><Expiration>{exp}</Expiration>\
             </Credentials></AssumeRoleWithWebIdentityResult></AssumeRoleWithWebIdentityResponse>"
        )
    }

    #[tokio::test]
    async fn static_keys_never_refresh() {
        let clock = ManualClock::new(t0());
        let c = CredentialCache::new(
            CredentialSource::Static,
            Some(Credentials {
                access_key_id: "AK".into(),
                secret_access_key: "SK".into(),
                session_token: None,
                expires_at: None,
            }),
            "us-east-1",
            None,
            clock.clone(),
            RetryPolicy::fast(1),
        )
        .unwrap();
        assert_eq!(c.get().await.unwrap().access_key_id, "AK");
        clock.advance(Duration::days(400));
        assert_eq!(c.get().await.unwrap().access_key_id, "AK");
        assert!(!c.refreshable());
        let none = CredentialCache::new(
            CredentialSource::Static,
            None,
            "r",
            None,
            clock,
            RetryPolicy::fast(1),
        )
        .unwrap();
        assert!(none.get().await.is_err());
    }

    #[tokio::test]
    async fn env_source_reads_named_variables_and_rereads() {
        let source = CredentialSource::Env {
            access_key_id_var: "MY_AK".into(),
            secret_access_key_var: "MY_SK".into(),
            session_token_var: "MY_ST".into(),
        };
        let c = cache(
            source.clone(),
            ManualClock::new(t0()),
            env_of(&[("MY_AK", "a"), ("MY_SK", "s"), ("MY_ST", "t")]),
        );
        let got = c.get().await.unwrap();
        assert_eq!(
            (got.access_key_id.as_str(), got.session_token.as_deref()),
            ("a", Some("t"))
        );
        let missing = cache(
            source.clone(),
            ManualClock::new(t0()),
            env_of(&[("MY_AK", "a")]),
        );
        let err = format!("{:#}", missing.get().await.unwrap_err());
        assert!(err.contains("MY_SK"), "{err}");
        let problems = source.check(&env_of(&[]));
        assert_eq!(problems.len(), 2);
    }

    #[tokio::test]
    async fn shared_file_profile() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("credentials");
        std::fs::write(
            &p,
            "[default]\naws_access_key_id = DEFAULTKEY\naws_secret_access_key = d\n\n\
             # comment\n[backup]\naws_access_key_id=BKEY\naws_secret_access_key=bsecret\naws_session_token=btok\n",
        )
        .unwrap();
        let src = |profile: &str| CredentialSource::SharedFile {
            path: Some(p.clone()),
            profile: profile.into(),
        };
        let got = cache(src("backup"), ManualClock::new(t0()), env_of(&[]))
            .get()
            .await
            .unwrap();
        assert_eq!(got.access_key_id, "BKEY");
        assert_eq!(got.session_token.as_deref(), Some("btok"));
        let got = cache(src("default"), ManualClock::new(t0()), env_of(&[]))
            .get()
            .await
            .unwrap();
        assert_eq!(got.access_key_id, "DEFAULTKEY");
        assert!(
            cache(src("nope"), ManualClock::new(t0()), env_of(&[]))
                .get()
                .await
                .is_err()
        );
        assert!(!src("nope").check(&env_of(&[])).is_empty());
        assert!(src("backup").check(&env_of(&[])).is_empty());
        // default path comes from AWS_SHARED_CREDENTIALS_FILE
        let via_env = CredentialSource::SharedFile {
            path: None,
            profile: "backup".into(),
        };
        let pe = p.to_string_lossy().to_string();
        let got = cache(
            via_env,
            ManualClock::new(t0()),
            env_of(&[("AWS_SHARED_CREDENTIALS_FILE", &pe)]),
        )
        .get()
        .await
        .unwrap();
        assert_eq!(got.access_key_id, "BKEY");
    }

    #[tokio::test]
    async fn web_identity_exchanges_the_token_and_refreshes_before_expiry() {
        let dir = tempfile::tempdir().unwrap();
        let tf = dir.path().join("token");
        std::fs::write(&tf, "jwt-one\n").unwrap();
        let clock = ManualClock::new(t0());
        // Credentials live one hour; the margin is the default five minutes.
        let calls = Arc::new(Mutex::new(Vec::<String>::new()));
        let n = Arc::new(Mutex::new(0u32));
        let (calls2, n2, clock2) = (calls.clone(), n.clone(), clock.clone());
        let sts = FakeServer::start(move |req| {
            calls2
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&req.body).to_string());
            let mut n = n2.lock().unwrap();
            *n += 1;
            let exp = (clock2.now() + Duration::hours(1))
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            Resp::ok(sts_xml(&format!("AK{n}"), &exp))
        })
        .await;
        let source = CredentialSource::WebIdentity {
            role_arn: "arn:aws:iam::123456789012:role/fluxvm-backup".into(),
            token_file: tf.clone(),
            sts_endpoint: Some(sts.url()),
            session_name: "s 1".into(),
            duration_secs: Some(3600),
        };
        let c = cache(source, clock.clone(), env_of(&[]));
        let a = c.get().await.unwrap();
        assert_eq!(a.access_key_id, "AK1");
        assert_eq!(a.session_token.as_deref(), Some("TOKEN-AK1"));
        assert_eq!(a.expires_at, Some(t0() + Duration::hours(1)));
        {
            let body = calls.lock().unwrap()[0].clone();
            assert!(body.contains("Action=AssumeRoleWithWebIdentity"), "{body}");
            assert!(
                body.contains("RoleArn=arn%3Aaws%3Aiam%3A%3A123456789012%3Arole%2Ffluxvm-backup"),
                "{body}"
            );
            assert!(body.contains("WebIdentityToken=jwt-one"), "{body}");
            assert!(body.contains("RoleSessionName=s%201"), "{body}");
            assert!(body.contains("DurationSeconds=3600"), "{body}");
        }
        // 54 minutes in: more than five minutes remain, still cached.
        clock.advance(Duration::minutes(54));
        assert_eq!(c.get().await.unwrap().access_key_id, "AK1");
        assert_eq!(*n.lock().unwrap(), 1);
        // The projected token rotates; 56 minutes in is inside the margin, so it refreshes with the new token.
        std::fs::write(&tf, "jwt-two").unwrap();
        clock.advance(Duration::minutes(2));
        assert_eq!(c.get().await.unwrap().access_key_id, "AK2");
        assert_eq!(*n.lock().unwrap(), 2);
        assert!(calls.lock().unwrap()[1].contains("WebIdentityToken=jwt-two"));
        // Invalidate forces a fetch even when not near expiry.
        c.invalidate().await;
        assert_eq!(c.get().await.unwrap().access_key_id, "AK3");
    }

    #[tokio::test]
    async fn web_identity_errors_carry_no_secrets_and_transient_ones_retry() {
        let dir = tempfile::tempdir().unwrap();
        let tf = dir.path().join("token");
        std::fs::write(&tf, "SUPER-SECRET-JWT").unwrap();
        let hits = Arc::new(Mutex::new(0u32));
        let h2 = hits.clone();
        let sts = FakeServer::start(move |_| {
            let mut h = h2.lock().unwrap();
            *h += 1;
            if *h < 3 {
                Resp::status(503, "<Error><Code>ServiceUnavailable</Code></Error>")
            } else {
                Resp::status(
                    400,
                    "<ErrorResponse><Error><Code>InvalidIdentityToken</Code><Message>Token expired</Message></Error></ErrorResponse>",
                )
            }
        })
        .await;
        let source = CredentialSource::WebIdentity {
            role_arn: "arn:aws:iam::1:role/r".into(),
            token_file: tf,
            sts_endpoint: Some(sts.url()),
            session_name: "x".into(),
            duration_secs: None,
        };
        let c = cache(source, ManualClock::new(t0()), env_of(&[]));
        let err = format!("{:#}", c.get().await.unwrap_err());
        assert!(
            err.contains("InvalidIdentityToken") && err.contains("Token expired"),
            "{err}"
        );
        assert!(!err.contains("SUPER-SECRET-JWT"), "{err}");
        assert_eq!(
            *hits.lock().unwrap(),
            3,
            "two 503s are retried, the 400 is not"
        );
    }

    #[tokio::test]
    async fn web_identity_needs_a_readable_nonempty_token() {
        let dir = tempfile::tempdir().unwrap();
        let tf = dir.path().join("token");
        let source = CredentialSource::WebIdentity {
            role_arn: "arn:aws:iam::1:role/r".into(),
            token_file: tf.clone(),
            sts_endpoint: Some("http://127.0.0.1:1".into()),
            session_name: "x".into(),
            duration_secs: None,
        };
        assert!(!source.check(&env_of(&[])).is_empty());
        let c = cache(source.clone(), ManualClock::new(t0()), env_of(&[]));
        assert!(c.get().await.is_err());
        std::fs::write(&tf, "  \n").unwrap();
        let err = format!("{:#}", c.get().await.unwrap_err());
        assert!(err.contains("empty"), "{err}");
    }

    #[tokio::test]
    async fn instance_metadata_is_off_unless_enabled() {
        let off = CredentialSource::InstanceMetadata {
            enabled: false,
            endpoint: Some("http://127.0.0.1:1".into()),
            container_credentials_uri: None,
        };
        assert!(!off.check(&env_of(&[])).is_empty());
        let err = format!(
            "{:#}",
            cache(off, ManualClock::new(t0()), env_of(&[]))
                .get()
                .await
                .unwrap_err()
        );
        assert!(err.contains("opt in"), "{err}");
        // and the default of a JSON object without the flag is off
        let parsed: CredentialSource =
            serde_json::from_str(r#"{"type":"instance-metadata"}"#).unwrap();
        assert!(matches!(
            parsed,
            CredentialSource::InstanceMetadata { enabled: false, .. }
        ));
    }

    #[tokio::test]
    async fn imdsv2_flow() {
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let s2 = seen.clone();
        let imds = FakeServer::start(move |req| {
            s2.lock().unwrap().push(format!("{} {}", req.method, req.path));
            match (req.method.as_str(), req.path.as_str()) {
                ("PUT", "/latest/api/token") => Resp::ok("imds-session"),
                ("GET", "/latest/meta-data/iam/security-credentials/") => {
                    if req.header("x-aws-ec2-metadata-token") != Some("imds-session") {
                        return Resp::status(401, "");
                    }
                    Resp::ok("fluxvm-host-role\n")
                }
                ("GET", "/latest/meta-data/iam/security-credentials/fluxvm-host-role") => Resp::ok(
                    r#"{"Code":"Success","AccessKeyId":"IAK","SecretAccessKey":"ISK","Token":"ITOK","Expiration":"2026-12-20T16:00:00Z"}"#,
                ),
                _ => Resp::status(404, ""),
            }
        })
        .await;
        let c = cache(
            CredentialSource::InstanceMetadata {
                enabled: true,
                endpoint: Some(imds.url()),
                container_credentials_uri: None,
            },
            ManualClock::new(t0()),
            env_of(&[]),
        );
        let got = c.get().await.unwrap();
        assert_eq!(
            (got.access_key_id.as_str(), got.session_token.as_deref()),
            ("IAK", Some("ITOK"))
        );
        assert_eq!(seen.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn ecs_endpoint_with_authorization_token() {
        let ecs = FakeServer::start(|req| {
            if req.path == "/creds" && req.header("authorization") == Some("ecs-secret") {
                Resp::ok(
                    r#"{"AccessKeyId":"EAK","SecretAccessKey":"ESK","Token":"ETOK","Expiration":"2026-12-20T11:00:00Z"}"#,
                )
            } else {
                Resp::status(403, "")
            }
        })
        .await;
        let uri = format!("{}/creds", ecs.url());
        let c = cache(
            CredentialSource::InstanceMetadata {
                enabled: true,
                endpoint: None,
                container_credentials_uri: None,
            },
            ManualClock::new(t0()),
            env_of(&[
                ("AWS_CONTAINER_CREDENTIALS_FULL_URI", &uri),
                ("AWS_CONTAINER_AUTHORIZATION_TOKEN", "ecs-secret"),
            ]),
        );
        assert_eq!(c.get().await.unwrap().access_key_id, "EAK");
    }

    #[tokio::test]
    async fn very_short_lived_credentials_refresh_halfway_not_every_call() {
        let dir = tempfile::tempdir().unwrap();
        let tf = dir.path().join("t");
        std::fs::write(&tf, "j").unwrap();
        let clock = ManualClock::new(t0());
        let n = Arc::new(Mutex::new(0u32));
        let (n2, clock2) = (n.clone(), clock.clone());
        let sts = FakeServer::start(move |_| {
            *n2.lock().unwrap() += 1;
            // expires in 2 minutes, which is inside the 5 minute margin
            let exp = (clock2.now() + Duration::minutes(2))
                .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
            Resp::ok(sts_xml("AK", &exp))
        })
        .await;
        let c = cache(
            CredentialSource::WebIdentity {
                role_arn: "arn:aws:iam::1:role/r".into(),
                token_file: tf,
                sts_endpoint: Some(sts.url()),
                session_name: "x".into(),
                duration_secs: None,
            },
            clock.clone(),
            env_of(&[]),
        );
        c.get().await.unwrap();
        c.get().await.unwrap();
        assert_eq!(*n.lock().unwrap(), 1);
        clock.advance(Duration::seconds(61));
        c.get().await.unwrap();
        assert_eq!(*n.lock().unwrap(), 2);
    }

    #[test]
    fn debug_never_prints_secrets_and_json_shapes_parse() {
        let c = Credentials {
            access_key_id: "AK".into(),
            secret_access_key: "TOPSECRET".into(),
            session_token: Some("TOKENVALUE".into()),
            expires_at: None,
        };
        let d = format!("{c:?}");
        assert!(!d.contains("TOPSECRET") && !d.contains("TOKENVALUE"), "{d}");
        let w: CredentialSource = serde_json::from_str(
            r#"{"type":"web-identity","roleArn":"arn:aws:iam::1:role/r","tokenFile":"/var/run/haven/token"}"#,
        )
        .unwrap();
        assert!(
            matches!(w, CredentialSource::WebIdentity { ref session_name, .. } if session_name == "fluxvm-backup")
        );
        let e: CredentialSource = serde_json::from_str(r#"{"type":"env"}"#).unwrap();
        assert!(
            matches!(e, CredentialSource::Env { ref access_key_id_var, .. } if access_key_id_var == "AWS_ACCESS_KEY_ID")
        );
    }
}
