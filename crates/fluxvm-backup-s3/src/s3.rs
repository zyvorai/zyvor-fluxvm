// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! A small S3 client: SigV4-signed PUT (single or multipart), GET (whole or
//! ranged), HEAD, LIST and DELETE against AWS S3, MinIO, Ceph RGW, Atlas S3
//! and, through its S3-interoperability endpoint, Google Cloud Storage.
//!
//! Every upload carries `Content-MD5`, which S3 requires for writes with
//! Object Lock retention and which lets the server reject a corrupted body.
//! Credentials come from a [`CredentialSource`] and are refreshed before they
//! expire; transient failures (5xx, 429, connection errors) are retried.

use crate::creds::{Clock, CredentialCache, CredentialSource, Credentials, SystemClock};
use crate::http::{RetryPolicy, send_retry, uri_encode, xml_all, xml_text, xml_unescape};
use crate::{DeleteOutcome, ObjectMeta, ObjectStore, PutOptions};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use base64::Engine;
use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use md5::Md5;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Files above this go up in parts of this size.
const PART_SIZE: usize = 64 << 20;
const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

/// Which S3 dialect the endpoint speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum S3Flavor {
    /// AWS S3 and the self-hosted stores that copy it (MinIO, Ceph RGW).
    #[default]
    Aws,
    /// Google Cloud Storage's S3-interoperability endpoint
    /// (`https://storage.googleapis.com`, HMAC keys, region `auto`). No Object Lock.
    Gcs,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct S3Target {
    /// `https://s3.eu-central-1.amazonaws.com`, `http://minio:9000`, `https://storage.googleapis.com` ...
    pub endpoint: String,
    pub bucket: String,
    #[serde(default = "default_region")]
    pub region: String,
    /// Static keys; with another `credentials` source these stay empty.
    #[serde(default)]
    pub access_key_id: String,
    #[serde(default)]
    pub secret_access_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_token: Option<String>,
    /// `endpoint/bucket/key` (MinIO, RGW, most self-hosted) rather than
    /// `bucket.endpoint/key`.
    #[serde(default = "default_true")]
    pub path_style: bool,
    /// Where credentials come from; static keys when absent.
    #[serde(default, skip_serializing_if = "CredentialSource::is_static")]
    pub credentials: CredentialSource,
    #[serde(default, skip_serializing_if = "is_aws")]
    pub flavor: S3Flavor,
    /// Refresh session credentials this long before they expire (default 300).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_margin_secs: Option<u64>,
}

fn is_aws(f: &S3Flavor) -> bool {
    *f == S3Flavor::Aws
}

impl std::fmt::Debug for S3Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3Target")
            .field("endpoint", &self.endpoint)
            .field("bucket", &self.bucket)
            .field("region", &self.region)
            .field("access_key_id", &self.access_key_id)
            .field("path_style", &self.path_style)
            .field("credentials", &self.credentials)
            .field("flavor", &self.flavor)
            .finish_non_exhaustive()
    }
}

impl S3Target {
    /// A target with static keys, the pre-credential-source shape.
    pub fn with_static_keys(
        endpoint: &str,
        bucket: &str,
        region: &str,
        access_key_id: &str,
        secret_access_key: &str,
        session_token: Option<String>,
        path_style: bool,
    ) -> Self {
        Self {
            endpoint: endpoint.into(),
            bucket: bucket.into(),
            region: region.into(),
            access_key_id: access_key_id.into(),
            secret_access_key: secret_access_key.into(),
            session_token,
            path_style,
            credentials: CredentialSource::Static,
            flavor: S3Flavor::Aws,
            refresh_margin_secs: None,
        }
    }

    /// Configuration problems that need no network: a malformed endpoint, missing keys, unset
    /// variables, an unreadable token file. Empty when the target looks usable.
    pub fn check_config(&self, env: &crate::creds::EnvLookup) -> Vec<String> {
        let mut out = vec![];
        match self.endpoint.split_once("://") {
            Some(("http" | "https", rest)) if !rest.trim_matches('/').is_empty() => {}
            _ => out.push("endpoint must be an http:// or https:// URL".into()),
        }
        if self.bucket.is_empty() {
            out.push("bucket is empty".into());
        }
        if self.credentials.is_static()
            && (self.access_key_id.is_empty() || self.secret_access_key.is_empty())
        {
            out.push("static credentials need accessKeyId and secretAccessKey".into());
        }
        if !self.credentials.is_static() && !self.access_key_id.is_empty() {
            out.push("accessKeyId is set but credentials.type is not \"static\"; the keys would be ignored".into());
        }
        if self.flavor == S3Flavor::Gcs && self.region != "auto" {
            out.push("GCS interoperability expects region \"auto\"".into());
        }
        out.extend(self.credentials.check(env));
        out
    }
}

fn default_region() -> String {
    "us-east-1".into()
}

fn default_true() -> bool {
    true
}

pub struct S3Store {
    t: S3Target,
    http: reqwest::Client,
    scheme: String,
    host: String,
    base_path: String,
    creds: CredentialCache,
    clock: Arc<dyn Clock>,
    retry: RetryPolicy,
    part_size: usize,
}

fn hmac(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).expect("hmac takes any key length");
    m.update(data);
    m.finalize().into_bytes().to_vec()
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// One request to sign.
pub(crate) struct SignInput<'a> {
    pub method: &'a str,
    pub host: &'a str,
    /// Already URI-encoded path.
    pub path: &'a str,
    pub query: &'a [(String, String)],
    /// Extra headers to sign, lower-case names.
    pub headers: &'a [(String, String)],
    pub payload_sha256: &'a str,
    pub now: DateTime<Utc>,
}

/// The SigV4 `Authorization` header value and the `x-amz-date` it signed.
pub(crate) fn sign(
    access_key: &str,
    secret: &str,
    region: &str,
    input: &SignInput<'_>,
) -> (String, String) {
    sign_service("s3", access_key, secret, region, input)
}

/// SigV4 for any AWS service (`s3`, `kms`, ...).
pub(crate) fn sign_service(
    service: &str,
    access_key: &str,
    secret: &str,
    region: &str,
    input: &SignInput<'_>,
) -> (String, String) {
    let amz_date = input.now.format("%Y%m%dT%H%M%SZ").to_string();
    let day = input.now.format("%Y%m%d").to_string();
    let mut headers: Vec<(String, String)> = vec![
        ("host".into(), input.host.into()),
        ("x-amz-content-sha256".into(), input.payload_sha256.into()),
        ("x-amz-date".into(), amz_date.clone()),
    ];
    headers.extend(input.headers.iter().cloned());
    headers.sort();
    let canonical_headers: String = headers
        .iter()
        .map(|(k, v)| format!("{k}:{}\n", v.trim()))
        .collect();
    let signed: Vec<&str> = headers.iter().map(|(k, _)| k.as_str()).collect();
    let signed = signed.join(";");
    let mut q: Vec<(String, String)> = input
        .query
        .iter()
        .map(|(k, v)| (uri_encode(k, false), uri_encode(v, false)))
        .collect();
    q.sort();
    let canonical_query: Vec<String> = q.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let canonical = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        input.method,
        input.path,
        canonical_query.join("&"),
        canonical_headers,
        signed,
        input.payload_sha256
    );
    let scope = format!("{day}/{region}/{service}/aws4_request");
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        sha256_hex(canonical.as_bytes())
    );
    let k = hmac(format!("AWS4{secret}").as_bytes(), day.as_bytes());
    let k = hmac(&k, region.as_bytes());
    let k = hmac(&k, service.as_bytes());
    let k = hmac(&k, b"aws4_request");
    let signature = hex::encode(hmac(&k, to_sign.as_bytes()));
    (
        format!(
            "AWS4-HMAC-SHA256 Credential={access_key}/{scope}, SignedHeaders={signed}, Signature={signature}"
        ),
        amz_date,
    )
}

/// What came back: a success to read, or a failure whose body has been read.
enum Reply {
    Ok(reqwest::Response),
    Failed {
        status: reqwest::StatusCode,
        body: String,
    },
}

/// Server codes that mean "these credentials are no longer good".
pub(crate) fn is_expired_token(body: &str) -> bool {
    ["ExpiredToken", "InvalidToken", "TokenRefreshRequired"]
        .iter()
        .any(|c| body.contains(c))
}

impl S3Store {
    pub fn new(t: S3Target) -> Result<Self> {
        Self::with_clock(t, Arc::new(SystemClock), RetryPolicy::default())
    }

    /// Like [`S3Store::new`] with a chosen clock (for credential expiry and signing) and retry policy.
    pub fn with_clock(mut t: S3Target, clock: Arc<dyn Clock>, retry: RetryPolicy) -> Result<Self> {
        if t.flavor == S3Flavor::Gcs && t.region.is_empty() {
            t.region = "auto".into();
        }
        let (scheme, rest) = t
            .endpoint
            .split_once("://")
            .context("S3 endpoint needs a scheme, e.g. https://")?;
        if !matches!(scheme, "http" | "https") {
            bail!("S3 endpoint scheme must be http or https");
        }
        let rest = rest.trim_end_matches('/');
        let (host, base_path) = match rest.split_once('/') {
            Some((h, p)) => (h.to_string(), format!("/{p}")),
            None => (rest.to_string(), String::new()),
        };
        if host.is_empty() || t.bucket.is_empty() {
            bail!("S3 target needs an endpoint host and a bucket");
        }
        let host = if t.path_style {
            host
        } else {
            format!("{}.{host}", t.bucket)
        };
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15 * 60))
            .build()?;
        let fixed = Credentials {
            access_key_id: t.access_key_id.clone(),
            secret_access_key: t.secret_access_key.clone(),
            session_token: t.session_token.clone(),
            expires_at: None,
        };
        let creds = CredentialCache::new(
            t.credentials.clone(),
            Some(fixed),
            &t.region,
            t.refresh_margin_secs,
            clock.clone(),
            retry,
        )?;
        Ok(Self {
            scheme: scheme.into(),
            host,
            base_path,
            http,
            creds,
            clock,
            retry,
            part_size: PART_SIZE,
            t,
        })
    }

    #[cfg(test)]
    fn with_part_size(mut self, n: usize) -> Self {
        self.part_size = n;
        self
    }

    fn path(&self, key: &str) -> String {
        let key = uri_encode(key, true);
        if self.t.path_style {
            format!(
                "{}/{}/{key}",
                self.base_path,
                uri_encode(&self.t.bucket, false)
            )
        } else {
            format!("{}/{key}", self.base_path)
        }
    }

    async fn send(
        &self,
        method: reqwest::Method,
        key: &str,
        query: &[(String, String)],
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    ) -> Result<Reply> {
        let payload = if body.is_empty() {
            EMPTY_SHA256.to_string()
        } else {
            sha256_hex(&body)
        };
        let path = self.path(key);
        let mut url = format!("{}://{}{path}", self.scheme, self.host);
        if !query.is_empty() {
            let q: Vec<String> = query
                .iter()
                .map(|(k, v)| {
                    if v.is_empty() {
                        uri_encode(k, false)
                    } else {
                        format!("{}={}", uri_encode(k, false), uri_encode(v, false))
                    }
                })
                .collect();
            url.push('?');
            url.push_str(&q.join("&"));
        }
        let mut refreshed = false;
        loop {
            let creds = self.creds.get().await?;
            let mut hdrs = headers.clone();
            if let Some(tok) = &creds.session_token {
                hdrs.push(("x-amz-security-token".into(), tok.clone()));
            }
            let resp = send_retry(&self.retry, || {
                let (auth, amz_date) = sign(
                    &creds.access_key_id,
                    &creds.secret_access_key,
                    &self.t.region,
                    &SignInput {
                        method: method.as_str(),
                        host: &self.host,
                        path: &path,
                        query,
                        headers: &hdrs,
                        payload_sha256: &payload,
                        now: self.clock.now(),
                    },
                );
                let mut req = self
                    .http
                    .request(method.clone(), &url)
                    .header("authorization", auth)
                    .header("x-amz-date", amz_date)
                    .header("x-amz-content-sha256", &payload);
                for (k, v) in &hdrs {
                    req = req.header(k, v);
                }
                req.body(body.clone())
            })
            .await
            .context("S3 request")?;
            if resp.status().is_success() {
                return Ok(Reply::Ok(resp));
            }
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if !refreshed
                && self.creds.refreshable()
                && matches!(status.as_u16(), 400 | 401 | 403)
                && is_expired_token(&text)
            {
                // The session token expired under us (or the clock drifted): fetch new credentials once.
                self.creds.invalidate().await;
                refreshed = true;
                continue;
            }
            return Ok(Reply::Failed { status, body: text });
        }
    }

    fn fail(status: reqwest::StatusCode, body: &str, what: &str) -> anyhow::Error {
        let code = xml_text(body, "Code").unwrap_or("");
        let msg = xml_text(body, "Message").unwrap_or(body.trim());
        anyhow::anyhow!("S3 {what}: {status} {code} {msg}")
    }

    fn checked(reply: Reply, what: &str) -> Result<reqwest::Response> {
        match reply {
            Reply::Ok(r) => Ok(r),
            Reply::Failed { status, body } => Err(Self::fail(status, &body, what)),
        }
    }

    fn put_headers(&self, data: &[u8], opts: &PutOptions) -> Result<Vec<(String, String)>> {
        let mut h = vec![(
            "content-md5".to_string(),
            base64::engine::general_purpose::STANDARD.encode(Md5::digest(data)),
        )];
        h.extend(self.lock_headers(opts)?);
        Ok(h)
    }

    fn lock_headers(&self, opts: &PutOptions) -> Result<Vec<(String, String)>> {
        if opts.retain_until.is_some() && self.t.flavor == S3Flavor::Gcs {
            bail!(
                "Object Lock retention is not available through the GCS interoperability API; \
                 use a bucket retention policy instead, or leave retention off"
            );
        }
        Ok(lock_headers(opts))
    }

    async fn put_part(
        &self,
        key: &str,
        upload_id: &str,
        number: u32,
        data: Vec<u8>,
    ) -> Result<String> {
        let md5 = base64::engine::general_purpose::STANDARD.encode(Md5::digest(&data));
        let resp = self
            .send(
                reqwest::Method::PUT,
                key,
                &[
                    ("partNumber".into(), number.to_string()),
                    ("uploadId".into(), upload_id.into()),
                ],
                vec![("content-md5".into(), md5)],
                data,
            )
            .await?;
        let resp = Self::checked(resp, &format!("upload part {number} of {key}"))?;
        resp.headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
            .context("S3 upload part returned no ETag")
    }

    async fn multipart(
        &self,
        key: &str,
        file: &mut tokio::fs::File,
        first: Vec<u8>,
        opts: &PutOptions,
    ) -> Result<()> {
        let resp = self
            .send(
                reqwest::Method::POST,
                key,
                &[("uploads".into(), String::new())],
                self.lock_headers(opts)?,
                Vec::new(),
            )
            .await?;
        let body = Self::checked(resp, &format!("start multipart upload of {key}"))?
            .text()
            .await?;
        let upload_id = xml_text(&body, "UploadId")
            .context("S3 multipart upload returned no UploadId")?
            .to_string();
        let result: Result<Vec<(u32, String)>> = async {
            let mut parts = Vec::new();
            let mut chunk = first;
            let mut number = 1u32;
            loop {
                let etag = self.put_part(key, &upload_id, number, chunk).await?;
                parts.push((number, etag));
                let mut next = vec![0u8; self.part_size];
                let n = read_full(file, &mut next).await?;
                if n == 0 {
                    break;
                }
                next.truncate(n);
                chunk = next;
                number += 1;
            }
            Ok(parts)
        }
        .await;
        let parts = match result {
            Ok(p) => p,
            Err(e) => {
                let _ = self
                    .send(
                        reqwest::Method::DELETE,
                        key,
                        &[("uploadId".into(), upload_id.clone())],
                        vec![],
                        Vec::new(),
                    )
                    .await;
                return Err(e);
            }
        };
        let mut xml = String::from("<CompleteMultipartUpload>");
        for (n, etag) in &parts {
            xml.push_str(&format!(
                "<Part><PartNumber>{n}</PartNumber><ETag>{etag}</ETag></Part>"
            ));
        }
        xml.push_str("</CompleteMultipartUpload>");
        let resp = self
            .send(
                reqwest::Method::POST,
                key,
                &[("uploadId".into(), upload_id)],
                vec![],
                xml.into_bytes(),
            )
            .await?;
        let body = Self::checked(resp, &format!("complete multipart upload of {key}"))?
            .text()
            .await?;
        // S3 can report a failed completion inside a 200 response.
        if body.contains("<Error>") {
            bail!(
                "S3 complete multipart upload of {key}: {} {}",
                xml_text(&body, "Code").unwrap_or(""),
                xml_text(&body, "Message").unwrap_or("")
            );
        }
        Ok(())
    }
}

fn lock_headers(opts: &PutOptions) -> Vec<(String, String)> {
    match opts.retain_until {
        Some(until) => vec![
            ("x-amz-object-lock-mode".into(), "COMPLIANCE".into()),
            (
                "x-amz-object-lock-retain-until-date".into(),
                until.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            ),
        ],
        None => vec![],
    }
}

async fn read_full(f: &mut tokio::fs::File, buf: &mut [u8]) -> Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..]).await? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

#[async_trait]
impl ObjectStore for S3Store {
    async fn put_file(&self, key: &str, path: &Path, opts: &PutOptions) -> Result<()> {
        let mut f = tokio::fs::File::open(path)
            .await
            .with_context(|| format!("opening {}", path.display()))?;
        let mut first = vec![0u8; self.part_size];
        let n = read_full(&mut f, &mut first).await?;
        first.truncate(n);
        if n < self.part_size {
            return self.put_bytes(key, first, opts).await;
        }
        self.multipart(key, &mut f, first, opts).await
    }

    async fn put_bytes(&self, key: &str, data: Vec<u8>, opts: &PutOptions) -> Result<()> {
        let headers = self.put_headers(&data, opts)?;
        let resp = self
            .send(reqwest::Method::PUT, key, &[], headers, data)
            .await?;
        Self::checked(resp, &format!("put {key}"))?;
        Ok(())
    }

    async fn get_file(&self, key: &str, dest: &Path) -> Result<()> {
        let resp = self
            .send(reqwest::Method::GET, key, &[], vec![], Vec::new())
            .await?;
        let mut resp = Self::checked(resp, &format!("get {key}"))?;
        let mut out = tokio::fs::File::create(dest)
            .await
            .with_context(|| format!("creating {}", dest.display()))?;
        while let Some(chunk) = resp.chunk().await.context("reading S3 object")? {
            out.write_all(&chunk).await?;
        }
        out.sync_all().await?;
        Ok(())
    }

    async fn get_bytes(&self, key: &str) -> Result<Vec<u8>> {
        let resp = self
            .send(reqwest::Method::GET, key, &[], vec![], Vec::new())
            .await?;
        let resp = Self::checked(resp, &format!("get {key}"))?;
        Ok(resp.bytes().await?.to_vec())
    }

    async fn get_range(&self, key: &str, start: u64, len: u64) -> Result<Vec<u8>> {
        if len == 0 {
            return Ok(vec![]);
        }
        let resp = self
            .send(
                reqwest::Method::GET,
                key,
                &[],
                vec![("range".into(), format!("bytes={start}-{}", start + len - 1))],
                Vec::new(),
            )
            .await?;
        let resp = Self::checked(resp, &format!("get {key} bytes {start}+{len}"))?;
        let partial = resp.status().as_u16() == 206;
        let bytes = resp.bytes().await?.to_vec();
        if partial {
            Ok(bytes)
        } else {
            // A server that ignores Range sends the whole object.
            let s = (start as usize).min(bytes.len());
            Ok(bytes[s..(s + len as usize).min(bytes.len())].to_vec())
        }
    }

    async fn head(&self, key: &str) -> Result<Option<ObjectMeta>> {
        let reply = self
            .send(reqwest::Method::HEAD, key, &[], vec![], Vec::new())
            .await?;
        match reply {
            Reply::Failed { status, .. } if status.as_u16() == 404 => Ok(None),
            Reply::Failed { status, body } => {
                Err(Self::fail(status, &body, &format!("head {key}")))
            }
            Reply::Ok(r) => {
                let size = r
                    .headers()
                    .get("content-length")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse().ok())
                    .context("S3 HEAD returned no Content-Length")?;
                Ok(Some(ObjectMeta {
                    key: key.to_string(),
                    size,
                }))
            }
        }
    }

    async fn list(&self, prefix: &str) -> Result<Vec<ObjectMeta>> {
        let mut out = vec![];
        let mut token: Option<String> = None;
        loop {
            let mut q = vec![("list-type".to_string(), "2".to_string())];
            if !prefix.is_empty() {
                q.push(("prefix".into(), prefix.into()));
            }
            if let Some(t) = &token {
                q.push(("continuation-token".into(), t.clone()));
            }
            let resp = self
                .send(reqwest::Method::GET, "", &q, vec![], Vec::new())
                .await?;
            let body = Self::checked(resp, &format!("list {prefix}"))?
                .text()
                .await?;
            for c in xml_all(&body, "Contents") {
                let key = xml_text(c, "Key").context("S3 listing entry without a Key")?;
                out.push(ObjectMeta {
                    key: xml_unescape(key),
                    size: xml_text(c, "Size")
                        .and_then(|s| s.trim().parse().ok())
                        .unwrap_or(0),
                });
            }
            if xml_text(&body, "IsTruncated").map(str::trim) == Some("true") {
                token = Some(
                    xml_text(&body, "NextContinuationToken")
                        .map(xml_unescape)
                        .context("truncated S3 listing without NextContinuationToken")?,
                );
            } else {
                return Ok(out);
            }
        }
    }

    async fn delete(&self, key: &str) -> Result<DeleteOutcome> {
        let reply = self
            .send(reqwest::Method::DELETE, key, &[], vec![], Vec::new())
            .await?;
        match reply {
            Reply::Ok(_) => Ok(DeleteOutcome::Deleted),
            Reply::Failed { status, body } => match status.as_u16() {
                404 => Ok(DeleteOutcome::NotFound),
                403 if body.to_ascii_lowercase().contains("retention")
                    || body.contains("ObjectLocked") =>
                {
                    Ok(DeleteOutcome::RetentionHeld)
                }
                403 => bail!(
                    "S3 delete {key}: 403 {}",
                    xml_text(&body, "Message").unwrap_or(body.trim())
                ),
                _ => Err(Self::fail(status, &body, &format!("delete {key}"))),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::creds::{ManualClock, process_env};
    use crate::testutil::{FAKE_BUCKET, FakeS3, fake_sts};
    use chrono::{Duration, TimeZone};
    use std::sync::atomic::Ordering;

    /// AWS's own worked example ("Example: GET Object" in the SigV4 docs
    /// for S3): GET /test.txt with a Range header.
    #[test]
    fn matches_the_aws_sigv4_get_object_example() {
        let (auth, date) = sign(
            "AKIAIOSFODNN7EXAMPLE",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            "us-east-1",
            &SignInput {
                method: "GET",
                host: "examplebucket.s3.amazonaws.com",
                path: "/test.txt",
                query: &[],
                headers: &[("range".into(), "bytes=0-9".into())],
                payload_sha256: EMPTY_SHA256,
                now: Utc.with_ymd_and_hms(2013, 5, 24, 0, 0, 0).unwrap(),
            },
        );
        assert_eq!(date, "20130524T000000Z");
        assert_eq!(
            auth,
            "AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request, \
             SignedHeaders=host;range;x-amz-content-sha256;x-amz-date, \
             Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"
        );
    }

    fn target(endpoint: &str) -> S3Target {
        S3Target::with_static_keys(
            endpoint,
            FAKE_BUCKET,
            "us-east-1",
            "AKTEST",
            "SKTEST",
            None,
            true,
        )
    }

    #[test]
    fn builds_path_and_virtual_host_urls() {
        let mut t = S3Target::with_static_keys(
            "http://minio:9000/",
            "backups",
            "us-east-1",
            "a",
            "s",
            None,
            true,
        );
        let s = S3Store::new(t.clone()).unwrap();
        assert_eq!(s.host, "minio:9000");
        assert_eq!(
            s.path("ns/db/c1/00000001-b 1/root.qcow2"),
            "/backups/ns/db/c1/00000001-b%201/root.qcow2"
        );
        t.endpoint = "https://s3.eu-central-1.amazonaws.com".into();
        t.path_style = false;
        let s = S3Store::new(t).unwrap();
        assert_eq!(s.host, "backups.s3.eu-central-1.amazonaws.com");
        assert_eq!(s.path("a/b"), "/a/b");
    }

    #[test]
    fn debug_hides_the_secret() {
        let t = S3Target::with_static_keys(
            "http://m",
            "b",
            "r",
            "a",
            "TOPSECRET",
            Some("TOKEN".into()),
            true,
        );
        let d = format!("{t:?}");
        assert!(!d.contains("TOPSECRET") && !d.contains("TOKEN"), "{d}");
    }

    #[test]
    fn lock_headers_use_compliance_mode() {
        let until = Utc.with_ymd_and_hms(2027, 1, 2, 3, 4, 5).unwrap();
        let h = lock_headers(&PutOptions {
            retain_until: Some(until),
        });
        assert_eq!(h[0], ("x-amz-object-lock-mode".into(), "COMPLIANCE".into()));
        assert_eq!(h[1].1, "2027-01-02T03:04:05Z");
        assert!(lock_headers(&PutOptions::default()).is_empty());
    }

    #[test]
    fn old_target_json_still_parses_and_round_trips_without_new_keys() {
        let old =
            r#"{"endpoint":"http://m:9000","bucket":"b","accessKeyId":"a","secretAccessKey":"s"}"#;
        let t: S3Target = serde_json::from_str(old).unwrap();
        assert!(t.credentials.is_static() && t.flavor == S3Flavor::Aws && t.path_style);
        let v = serde_json::to_value(&t).unwrap();
        assert!(
            v.get("credentials").is_none() && v.get("flavor").is_none(),
            "{v}"
        );
        let wi: S3Target = serde_json::from_str(
            r#"{"endpoint":"https://s3.eu-west-1.amazonaws.com","bucket":"b","region":"eu-west-1","pathStyle":false,
                "credentials":{"type":"web-identity","roleArn":"arn:aws:iam::1:role/r","tokenFile":"/tmp/nonexistent-token"}}"#,
        )
        .unwrap();
        assert!(!wi.credentials.is_static());
        let problems = wi.check_config(&process_env());
        assert!(
            problems.iter().any(|p| p.contains("token file")),
            "{problems:?}"
        );
        assert!(target("http://x").check_config(&process_env()).is_empty());
    }

    #[test]
    fn check_config_finds_the_obvious_mistakes() {
        let env = process_env();
        let mut t = target("minio:9000");
        assert!(t.check_config(&env).iter().any(|p| p.contains("endpoint")));
        t.endpoint = "http://x".into();
        t.access_key_id.clear();
        assert!(
            t.check_config(&env)
                .iter()
                .any(|p| p.contains("accessKeyId"))
        );
        let mut g = target("https://storage.googleapis.com");
        g.flavor = S3Flavor::Gcs;
        assert!(g.check_config(&env).iter().any(|p| p.contains("auto")));
        g.region = "auto".into();
        assert!(g.check_config(&env).is_empty());
    }

    #[tokio::test]
    async fn put_get_head_range_list_delete_against_a_signing_fake() {
        let fake = FakeS3::start(&[("AKTEST", "SKTEST")]).await;
        fake.state.page.store(2, Ordering::SeqCst);
        let s = S3Store::with_clock(
            target(&fake.url()),
            Arc::new(SystemClock),
            RetryPolicy::fast(1),
        )
        .unwrap();
        let o = PutOptions::default();
        for (k, v) in [
            ("p/a b.txt", "AAAA"),
            ("p/b&c", "0123456789"),
            ("p/c", "x"),
            ("q/d", "y"),
        ] {
            s.put_bytes(k, v.as_bytes().to_vec(), &o).await.unwrap();
        }
        assert_eq!(s.get_bytes("p/a b.txt").await.unwrap(), b"AAAA");
        assert_eq!(s.get_range("p/b&c", 3, 4).await.unwrap(), b"3456");
        assert_eq!(s.head("p/b&c").await.unwrap().unwrap().size, 10);
        assert!(s.head("nope").await.unwrap().is_none());
        let listed = s.list("p/").await.unwrap();
        assert_eq!(
            listed.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(),
            vec!["p/a b.txt", "p/b&c", "p/c"],
            "paged listing (2 per page) follows the continuation token and unescapes keys"
        );
        assert_eq!(listed[1].size, 10);
        assert_eq!(s.delete("p/c").await.unwrap(), DeleteOutcome::Deleted);
        assert_eq!(s.delete("p/c").await.unwrap(), DeleteOutcome::NotFound);
        let err = s.get_bytes("p/c").await.unwrap_err().to_string();
        assert!(err.contains("404") && err.contains("NoSuchKey"), "{err}");
        let dest = tempfile::tempdir().unwrap();
        s.get_file("p/b&c", &dest.path().join("o")).await.unwrap();
        assert_eq!(std::fs::read(dest.path().join("o")).unwrap(), b"0123456789");
    }

    #[tokio::test]
    async fn large_files_go_up_in_parts_and_reassemble() {
        let fake = FakeS3::start(&[("AKTEST", "SKTEST")]).await;
        let s = S3Store::with_clock(
            target(&fake.url()),
            Arc::new(SystemClock),
            RetryPolicy::fast(1),
        )
        .unwrap()
        .with_part_size(10);
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("big");
        std::fs::write(&f, b"0123456789abcdefghijKLMNO").unwrap();
        s.put_file("big", &f, &PutOptions::default()).await.unwrap();
        assert_eq!(
            fake.get_direct("big").unwrap(),
            b"0123456789abcdefghijKLMNO"
        );
        assert_eq!(fake.state.completed_multipart.load(Ordering::SeqCst), 1);
        // a file that fits one part is a single PUT
        std::fs::write(&f, b"tiny").unwrap();
        s.put_file("small", &f, &PutOptions::default())
            .await
            .unwrap();
        assert_eq!(fake.state.completed_multipart.load(Ordering::SeqCst), 1);
        assert_eq!(fake.get_direct("small").unwrap(), b"tiny");
    }

    #[tokio::test]
    async fn retention_blocks_delete() {
        let fake = FakeS3::start(&[("AKTEST", "SKTEST")]).await;
        let s = S3Store::with_clock(
            target(&fake.url()),
            Arc::new(SystemClock),
            RetryPolicy::fast(1),
        )
        .unwrap();
        let until = Utc::now() + Duration::days(1);
        s.put_bytes(
            "locked",
            b"x".to_vec(),
            &PutOptions {
                retain_until: Some(until),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            s.delete("locked").await.unwrap(),
            DeleteOutcome::RetentionHeld
        );
        assert!(fake.get_direct("locked").is_some());
    }

    #[tokio::test]
    async fn transient_failures_retry_and_hard_failures_do_not() {
        let fake = FakeS3::start(&[("AKTEST", "SKTEST")]).await;
        let s = S3Store::with_clock(
            target(&fake.url()),
            Arc::new(SystemClock),
            RetryPolicy::fast(4),
        )
        .unwrap();
        fake.state.fail_next.store(2, Ordering::SeqCst);
        s.put_bytes("k", b"v".to_vec(), &PutOptions::default())
            .await
            .unwrap();
        assert_eq!(fake.server.requests().len(), 3);
        // exhausting the attempts reports the last failure
        fake.state.fail_next.store(10, Ordering::SeqCst);
        let err = s.get_bytes("k").await.unwrap_err().to_string();
        assert!(err.contains("503") && err.contains("SlowDown"), "{err}");
        fake.state.fail_next.store(0, Ordering::SeqCst);
        // a wrong key is a 403 on the first try, no retries, and the secret stays out of the message
        let before = fake.server.requests().len();
        let mut bad = target(&fake.url());
        bad.access_key_id = "NOPE".into();
        bad.secret_access_key = "VERYSECRET".into();
        let s = S3Store::with_clock(bad, Arc::new(SystemClock), RetryPolicy::fast(4)).unwrap();
        let err = format!("{:#}", s.get_bytes("k").await.unwrap_err());
        assert!(
            err.contains("InvalidAccessKeyId") && !err.contains("VERYSECRET"),
            "{err}"
        );
        assert_eq!(fake.server.requests().len(), before + 1);
        // connection refused is retried then reported
        let dead = S3Store::with_clock(
            target("http://127.0.0.1:1"),
            Arc::new(SystemClock),
            RetryPolicy::fast(2),
        )
        .unwrap();
        assert!(dead.get_bytes("k").await.is_err());
    }

    fn web_identity_target(endpoint: &str, sts: &str, token_file: &Path) -> S3Target {
        let mut t = target(endpoint);
        t.access_key_id.clear();
        t.secret_access_key.clear();
        t.credentials = CredentialSource::WebIdentity {
            role_arn: "arn:aws:iam::1:role/fluxvm-backup".into(),
            token_file: token_file.to_path_buf(),
            sts_endpoint: Some(sts.into()),
            session_name: "t".into(),
            duration_secs: None,
        };
        t
    }

    #[tokio::test]
    async fn web_identity_credentials_refresh_before_expiry_across_requests() {
        let clock = ManualClock::new(Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap());
        let (sts, sts_calls) = fake_sts(clock.clone(), Duration::hours(1)).await;
        let fake = FakeS3::start(&[("AK1", "SK1"), ("AK2", "SK2")]).await;
        let dir = tempfile::tempdir().unwrap();
        let tf = dir.path().join("token");
        std::fs::write(&tf, "workload-jwt").unwrap();
        let s = S3Store::with_clock(
            web_identity_target(&fake.url(), &sts.url(), &tf),
            clock.clone(),
            RetryPolicy::fast(1),
        )
        .unwrap();
        s.put_bytes("a", b"1".to_vec(), &PutOptions::default())
            .await
            .unwrap();
        clock.advance(Duration::minutes(50));
        s.put_bytes("b", b"2".to_vec(), &PutOptions::default())
            .await
            .unwrap();
        assert_eq!(
            sts_calls.load(Ordering::SeqCst),
            1,
            "ten minutes left: no refresh yet"
        );
        clock.advance(Duration::minutes(6));
        s.put_bytes("c", b"3".to_vec(), &PutOptions::default())
            .await
            .unwrap();
        assert_eq!(
            sts_calls.load(Ordering::SeqCst),
            2,
            "four minutes left: refreshed before expiry"
        );
        assert_eq!(
            *fake.state.keys_seen.lock().unwrap(),
            vec!["AK1", "AK1", "AK2"]
        );
        let toks = fake.state.tokens.lock().unwrap().clone();
        assert_eq!(toks[0].as_deref(), Some("TOKEN-AK1"));
        assert_eq!(toks[2].as_deref(), Some("TOKEN-AK2"));
        assert!(
            sts.requests()[0]
                .body
                .windows(12)
                .any(|w| w == b"workload-jwt")
        );
    }

    #[tokio::test]
    async fn an_expired_token_answer_triggers_one_refresh_and_retry() {
        let clock = ManualClock::new(Utc.with_ymd_and_hms(2026, 12, 20, 10, 0, 0).unwrap());
        let (sts, sts_calls) = fake_sts(clock.clone(), Duration::hours(1)).await;
        let fake = FakeS3::start(&[("AK1", "SK1"), ("AK2", "SK2"), ("AK3", "SK3")]).await;
        fake.state.expired.lock().unwrap().insert("AK1".into());
        let dir = tempfile::tempdir().unwrap();
        let tf = dir.path().join("token");
        std::fs::write(&tf, "jwt").unwrap();
        let s = S3Store::with_clock(
            web_identity_target(&fake.url(), &sts.url(), &tf),
            clock,
            RetryPolicy::fast(1),
        )
        .unwrap();
        s.put_bytes("a", b"1".to_vec(), &PutOptions::default())
            .await
            .unwrap();
        assert_eq!(sts_calls.load(Ordering::SeqCst), 2);
        assert_eq!(fake.get_direct("a").unwrap(), b"1");
        // if the new credentials are expired too, it gives up instead of looping
        fake.state.expired.lock().unwrap().insert("AK2".into());
        fake.state.expired.lock().unwrap().insert("AK3".into());
        let err = s
            .put_bytes("b", b"2".to_vec(), &PutOptions::default())
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("ExpiredToken"), "{err}");
        assert_eq!(sts_calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn gcs_interop_signs_with_region_auto_and_refuses_object_lock() {
        let fake = FakeS3::start(&[("GOOGHMAC", "hmacsecret")]).await;
        let mut t = S3Target::with_static_keys(
            &fake.url(),
            FAKE_BUCKET,
            "auto",
            "GOOGHMAC",
            "hmacsecret",
            None,
            true,
        );
        t.flavor = S3Flavor::Gcs;
        let s =
            S3Store::with_clock(t.clone(), Arc::new(SystemClock), RetryPolicy::fast(1)).unwrap();
        s.put_bytes("k", b"v".to_vec(), &PutOptions::default())
            .await
            .unwrap();
        let sig = fake.server.requests()[0]
            .header("authorization")
            .unwrap()
            .to_string();
        assert!(sig.contains("/auto/s3/aws4_request"), "{sig}");
        let err = s
            .put_bytes(
                "k2",
                b"v".to_vec(),
                &PutOptions {
                    retain_until: Some(Utc::now() + Duration::days(1)),
                },
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("GCS") && err.contains("Object Lock"), "{err}");
        // region omitted: GCS defaults to auto
        t.region.clear();
        let s = S3Store::with_clock(t, Arc::new(SystemClock), RetryPolicy::fast(1)).unwrap();
        assert_eq!(s.t.region, "auto");
    }
}
