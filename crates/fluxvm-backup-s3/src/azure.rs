// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! An Azure Blob Storage client for block blobs: SharedKey or SAS
//! authorisation, single-request or staged-block upload, whole and ranged
//! reads, HEAD, LIST and DELETE. Hand-written like the S3 client; no SDK.
//!
//! Not covered: Entra ID / managed-identity tokens, and immutability
//! policies (the Object Lock analogue), so a write that asks for retention
//! is refused rather than silently stored without it.

use crate::creds::{Clock, SystemClock};
use crate::http::{
    RetryPolicy, send_retry, uri_encode, xml_all, xml_escape, xml_text, xml_unescape,
};
use crate::{DeleteOutcome, ObjectMeta, ObjectStore, PutOptions};
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use base64::Engine;
use chrono::{DateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use md5::{Digest as _, Md5};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::path::Path;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Blobs above this go up as staged blocks of this size.
const BLOCK_SIZE: usize = 64 << 20;
pub(crate) const API_VERSION: &str = "2021-08-06";

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AzureTarget {
    /// The storage account name.
    pub account: String,
    pub container: String,
    /// Defaults to `https://<account>.blob.core.windows.net`. For Azurite or a test
    /// server give the full base URL including the account path, e.g. `http://127.0.0.1:10000/devstoreaccount1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// Base64 account key (SharedKey authorisation). Give this or `sasToken`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_key: Option<String>,
    /// A SAS token (the query string, with or without the leading `?`). Give this or `accountKey`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sas_token: Option<String>,
}

impl std::fmt::Debug for AzureTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AzureTarget")
            .field("account", &self.account)
            .field("container", &self.container)
            .field("endpoint", &self.endpoint)
            .field(
                "auth",
                &if self.account_key.is_some() {
                    "shared-key"
                } else {
                    "sas"
                },
            )
            .finish_non_exhaustive()
    }
}

impl AzureTarget {
    /// Problems visible without any network.
    pub fn check_config(&self) -> Vec<String> {
        let mut out = vec![];
        if self.account.is_empty() {
            out.push("account is empty".into());
        }
        if self.container.is_empty() {
            out.push("container is empty".into());
        }
        if let Some(e) = &self.endpoint
            && !(e.starts_with("https://") || e.starts_with("http://"))
        {
            out.push("endpoint must be an http:// or https:// URL".into());
        }
        match (&self.account_key, &self.sas_token) {
            (None, None) => out.push("give accountKey (SharedKey) or sasToken".into()),
            (Some(_), Some(_)) => out.push("give accountKey or sasToken, not both".into()),
            (Some(k), None) => {
                if base64::engine::general_purpose::STANDARD
                    .decode(k.trim())
                    .is_err()
                {
                    out.push("accountKey is not valid base64".into());
                }
            }
            (None, Some(s)) => {
                if !s.contains("sig=") {
                    out.push("sasToken has no sig= parameter".into());
                }
            }
        }
        out
    }
}

pub struct AzureStore {
    t: AzureTarget,
    key: Option<Vec<u8>>,
    http: reqwest::Client,
    scheme: String,
    host: String,
    base_path: String,
    clock: Arc<dyn Clock>,
    retry: RetryPolicy,
    block_size: usize,
}

fn hmac_b64(key: &[u8], data: &str) -> String {
    let mut m = Hmac::<Sha256>::new_from_slice(key).expect("hmac takes any key length");
    m.update(data.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(m.finalize().into_bytes())
}

/// The inputs of a SharedKey signature (version 2009-09-19 and later string-to-sign).
pub(crate) struct SharedKeyInput<'a> {
    pub method: &'a str,
    pub account: &'a str,
    /// The URL path as sent (percent-encoded).
    pub path: &'a str,
    pub query: &'a [(String, String)],
    /// Request headers by lower-case name; only `x-ms-*`, `content-md5` and `content-type` matter.
    pub headers: &'a [(String, String)],
    /// 0 is signed as an empty string.
    pub content_length: usize,
}

/// The Azure Storage SharedKey string-to-sign.
pub(crate) fn string_to_sign(i: &SharedKeyInput<'_>) -> String {
    let h = |name: &str| {
        i.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.trim().to_string())
            .unwrap_or_default()
    };
    let mut ms: Vec<(String, String)> = i
        .headers
        .iter()
        .filter(|(k, _)| k.starts_with("x-ms-"))
        .map(|(k, v)| (k.clone(), v.trim().to_string()))
        .collect();
    ms.sort();
    let canon_headers: String = ms.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let mut q: Vec<(String, String)> = i
        .query
        .iter()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
        .collect();
    q.sort();
    let mut canon_resource = format!("/{}{}", i.account, i.path);
    for (k, v) in &q {
        canon_resource.push_str(&format!("\n{k}:{v}"));
    }
    let len = if i.content_length == 0 {
        String::new()
    } else {
        i.content_length.to_string()
    };
    format!(
        "{}\n\n\n{len}\n{}\n{}\n\n\n\n\n\n\n{canon_headers}{canon_resource}",
        i.method,
        h("content-md5"),
        h("content-type"),
    )
}

pub(crate) fn shared_key_signature(key: &[u8], input: &SharedKeyInput<'_>) -> String {
    hmac_b64(key, &string_to_sign(input))
}

fn http_date(t: DateTime<Utc>) -> String {
    t.format("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

fn block_id(n: u32) -> String {
    base64::engine::general_purpose::STANDARD.encode(format!("{n:08}"))
}

enum Reply {
    Ok(reqwest::Response),
    Failed {
        status: reqwest::StatusCode,
        body: String,
    },
}

impl AzureStore {
    pub fn new(t: AzureTarget) -> Result<Self> {
        Self::with_clock(t, Arc::new(SystemClock), RetryPolicy::default())
    }

    pub fn with_clock(t: AzureTarget, clock: Arc<dyn Clock>, retry: RetryPolicy) -> Result<Self> {
        let problems = t.check_config();
        if !problems.is_empty() {
            bail!("Azure Blob target: {}", problems.join("; "));
        }
        let endpoint = t
            .endpoint
            .clone()
            .unwrap_or_else(|| format!("https://{}.blob.core.windows.net", t.account));
        let (scheme, rest) = endpoint
            .split_once("://")
            .context("endpoint needs a scheme")?;
        let rest = rest.trim_end_matches('/');
        let (host, base_path) = match rest.split_once('/') {
            Some((h, p)) => (h.to_string(), format!("/{p}")),
            None => (rest.to_string(), String::new()),
        };
        let key = match &t.account_key {
            Some(k) => Some(
                base64::engine::general_purpose::STANDARD
                    .decode(k.trim())
                    .context("accountKey is not valid base64")?,
            ),
            None => None,
        };
        Ok(Self {
            scheme: scheme.into(),
            host,
            base_path,
            key,
            http: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(15 * 60))
                .build()?,
            clock,
            retry,
            block_size: BLOCK_SIZE,
            t,
        })
    }

    #[cfg(test)]
    fn with_block_size(mut self, n: usize) -> Self {
        self.block_size = n;
        self
    }

    /// The encoded URL path of a blob, or of the container when `blob` is empty.
    fn path(&self, blob: &str) -> String {
        let c = uri_encode(&self.t.container, false);
        if blob.is_empty() {
            format!("{}/{c}", self.base_path)
        } else {
            format!("{}/{c}/{}", self.base_path, uri_encode(blob, true))
        }
    }

    async fn send(
        &self,
        method: reqwest::Method,
        blob: &str,
        query: &[(String, String)],
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    ) -> Result<Reply> {
        let path = self.path(blob);
        let mut url_query: Vec<String> = query
            .iter()
            .map(|(k, v)| format!("{}={}", uri_encode(k, false), uri_encode(v, false)))
            .collect();
        if let Some(sas) = &self.t.sas_token {
            url_query.push(sas.trim_start_matches('?').to_string());
        }
        let mut url = format!("{}://{}{path}", self.scheme, self.host);
        if !url_query.is_empty() {
            url.push('?');
            url.push_str(&url_query.join("&"));
        }
        let resp = send_retry(&self.retry, || {
            let mut hdrs = headers.clone();
            hdrs.push(("x-ms-version".into(), API_VERSION.into()));
            hdrs.push(("x-ms-date".into(), http_date(self.clock.now())));
            let mut req = self.http.request(method.clone(), &url);
            if let Some(key) = &self.key {
                let sig = shared_key_signature(
                    key,
                    &SharedKeyInput {
                        method: method.as_str(),
                        account: &self.t.account,
                        path: &path,
                        query,
                        headers: &hdrs,
                        content_length: body.len(),
                    },
                );
                req = req.header(
                    "authorization",
                    format!("SharedKey {}:{sig}", self.t.account),
                );
            }
            for (k, v) in &hdrs {
                req = req.header(k, v);
            }
            req.body(body.clone())
        })
        .await
        .context("Azure Blob request")?;
        if resp.status().is_success() {
            return Ok(Reply::Ok(resp));
        }
        let status = resp.status();
        Ok(Reply::Failed {
            status,
            body: resp.text().await.unwrap_or_default(),
        })
    }

    fn fail(status: reqwest::StatusCode, body: &str, what: &str) -> anyhow::Error {
        let code = xml_text(body, "Code").unwrap_or("");
        let msg = xml_text(body, "Message").unwrap_or(body.trim());
        anyhow::anyhow!(
            "Azure Blob {what}: {status} {code} {}",
            msg.lines().next().unwrap_or("")
        )
    }

    fn checked(reply: Reply, what: &str) -> Result<reqwest::Response> {
        match reply {
            Reply::Ok(r) => Ok(r),
            Reply::Failed { status, body } => Err(Self::fail(status, &body, what)),
        }
    }

    fn refuse_retention(opts: &PutOptions) -> Result<()> {
        if opts.retain_until.is_some() {
            bail!(
                "Azure Blob immutability policies are not implemented, so a retention request cannot be honoured; \
                 use a container-level immutability policy or leave retention off"
            );
        }
        Ok(())
    }

    fn md5_header(data: &[u8]) -> (String, String) {
        (
            "content-md5".into(),
            base64::engine::general_purpose::STANDARD.encode(Md5::digest(data)),
        )
    }

    async fn put_block(&self, key: &str, n: u32, data: Vec<u8>) -> Result<String> {
        let id = block_id(n);
        let md5 = Self::md5_header(&data);
        let r = self
            .send(
                reqwest::Method::PUT,
                key,
                &[
                    ("comp".into(), "block".into()),
                    ("blockid".into(), id.clone()),
                ],
                vec![md5],
                data,
            )
            .await?;
        Self::checked(r, &format!("put block {n} of {key}"))?;
        Ok(id)
    }

    async fn commit(&self, key: &str, ids: &[String]) -> Result<()> {
        let mut xml = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?><BlockList>");
        for id in ids {
            xml.push_str(&format!("<Latest>{}</Latest>", xml_escape(id)));
        }
        xml.push_str("</BlockList>");
        let r = self
            .send(
                reqwest::Method::PUT,
                key,
                &[("comp".into(), "blocklist".into())],
                vec![],
                xml.into_bytes(),
            )
            .await?;
        Self::checked(r, &format!("commit block list of {key}"))?;
        Ok(())
    }

    async fn staged(
        &self,
        key: &str,
        first: Vec<u8>,
        file: Option<&mut tokio::fs::File>,
    ) -> Result<()> {
        let mut ids = vec![self.put_block(key, 1, first).await?];
        if let Some(file) = file {
            let mut n = 1u32;
            loop {
                let mut buf = vec![0u8; self.block_size];
                let got = read_full(file, &mut buf).await?;
                if got == 0 {
                    break;
                }
                buf.truncate(got);
                n += 1;
                ids.push(self.put_block(key, n, buf).await?);
            }
        }
        self.commit(key, &ids).await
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
impl ObjectStore for AzureStore {
    async fn put_file(&self, key: &str, path: &Path, opts: &PutOptions) -> Result<()> {
        Self::refuse_retention(opts)?;
        let mut f = tokio::fs::File::open(path)
            .await
            .with_context(|| format!("opening {}", path.display()))?;
        let mut first = vec![0u8; self.block_size];
        let n = read_full(&mut f, &mut first).await?;
        first.truncate(n);
        if n < self.block_size {
            return self.put_bytes(key, first, opts).await;
        }
        self.staged(key, first, Some(&mut f)).await
    }

    async fn put_bytes(&self, key: &str, data: Vec<u8>, opts: &PutOptions) -> Result<()> {
        Self::refuse_retention(opts)?;
        if data.len() > self.block_size {
            let mut chunks = data.chunks(self.block_size);
            let first = chunks.next().unwrap_or_default().to_vec();
            let mut ids = vec![self.put_block(key, 1, first).await?];
            for (i, c) in chunks.enumerate() {
                ids.push(self.put_block(key, i as u32 + 2, c.to_vec()).await?);
            }
            return self.commit(key, &ids).await;
        }
        let md5 = Self::md5_header(&data);
        let r = self
            .send(
                reqwest::Method::PUT,
                key,
                &[],
                vec![("x-ms-blob-type".into(), "BlockBlob".into()), md5],
                data,
            )
            .await?;
        Self::checked(r, &format!("put {key}"))?;
        Ok(())
    }

    async fn get_file(&self, key: &str, dest: &Path) -> Result<()> {
        let r = self
            .send(reqwest::Method::GET, key, &[], vec![], Vec::new())
            .await?;
        let mut r = Self::checked(r, &format!("get {key}"))?;
        let mut out = tokio::fs::File::create(dest)
            .await
            .with_context(|| format!("creating {}", dest.display()))?;
        while let Some(chunk) = r.chunk().await.context("reading blob")? {
            out.write_all(&chunk).await?;
        }
        out.sync_all().await?;
        Ok(())
    }

    async fn get_bytes(&self, key: &str) -> Result<Vec<u8>> {
        let r = self
            .send(reqwest::Method::GET, key, &[], vec![], Vec::new())
            .await?;
        Ok(Self::checked(r, &format!("get {key}"))?
            .bytes()
            .await?
            .to_vec())
    }

    async fn get_range(&self, key: &str, start: u64, len: u64) -> Result<Vec<u8>> {
        if len == 0 {
            return Ok(vec![]);
        }
        let r = self
            .send(
                reqwest::Method::GET,
                key,
                &[],
                vec![(
                    "x-ms-range".into(),
                    format!("bytes={start}-{}", start + len - 1),
                )],
                Vec::new(),
            )
            .await?;
        let r = Self::checked(r, &format!("get {key} bytes {start}+{len}"))?;
        let partial = r.status().as_u16() == 206;
        let bytes = r.bytes().await?.to_vec();
        if partial {
            Ok(bytes)
        } else {
            let s = (start as usize).min(bytes.len());
            Ok(bytes[s..(s + len as usize).min(bytes.len())].to_vec())
        }
    }

    async fn head(&self, key: &str) -> Result<Option<ObjectMeta>> {
        match self
            .send(reqwest::Method::HEAD, key, &[], vec![], Vec::new())
            .await?
        {
            Reply::Failed { status, .. } if status.as_u16() == 404 => Ok(None),
            Reply::Failed { status, body } => {
                Err(Self::fail(status, &body, &format!("head {key}")))
            }
            Reply::Ok(r) => Ok(Some(ObjectMeta {
                key: key.to_string(),
                size: r
                    .headers()
                    .get("content-length")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse().ok())
                    .context("Azure HEAD returned no Content-Length")?,
            })),
        }
    }

    async fn list(&self, prefix: &str) -> Result<Vec<ObjectMeta>> {
        let mut out = vec![];
        let mut marker: Option<String> = None;
        loop {
            let mut q = vec![
                ("restype".to_string(), "container".to_string()),
                ("comp".into(), "list".into()),
            ];
            if !prefix.is_empty() {
                q.push(("prefix".into(), prefix.into()));
            }
            if let Some(m) = &marker {
                q.push(("marker".into(), m.clone()));
            }
            let r = self
                .send(reqwest::Method::GET, "", &q, vec![], Vec::new())
                .await?;
            let body = Self::checked(r, &format!("list {prefix}"))?.text().await?;
            for b in xml_all(&body, "Blob") {
                let name = xml_text(b, "Name").context("Azure listing entry without a Name")?;
                out.push(ObjectMeta {
                    key: xml_unescape(name),
                    size: xml_text(b, "Content-Length")
                        .and_then(|s| s.trim().parse().ok())
                        .unwrap_or(0),
                });
            }
            match xml_text(&body, "NextMarker")
                .map(str::trim)
                .filter(|m| !m.is_empty())
            {
                Some(m) => marker = Some(xml_unescape(m)),
                None => return Ok(out),
            }
        }
    }

    async fn delete(&self, key: &str) -> Result<DeleteOutcome> {
        match self
            .send(reqwest::Method::DELETE, key, &[], vec![], Vec::new())
            .await?
        {
            Reply::Ok(_) => Ok(DeleteOutcome::Deleted),
            Reply::Failed { status, body } => match status.as_u16() {
                404 => Ok(DeleteOutcome::NotFound),
                409 | 403
                    if body.contains("ImmutableDueToPolicy") || body.contains("LegalHold") =>
                {
                    Ok(DeleteOutcome::RetentionHeld)
                }
                _ => Err(Self::fail(status, &body, &format!("delete {key}"))),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{AzureAuth, FAKE_ACCOUNT, FakeAzure};
    use chrono::TimeZone;
    use std::sync::atomic::Ordering;

    /// A key that is not secret: base64 of 32 known bytes.
    fn test_key() -> (String, Vec<u8>) {
        let raw = b"0123456789abcdef0123456789abcdef".to_vec();
        (base64::engine::general_purpose::STANDARD.encode(&raw), raw)
    }

    fn target(endpoint: &str, key_b64: Option<String>, sas: Option<&str>) -> AzureTarget {
        AzureTarget {
            account: FAKE_ACCOUNT.into(),
            container: "backups".into(),
            endpoint: Some(endpoint.into()),
            account_key: key_b64,
            sas_token: sas.map(str::to_string),
        }
    }

    /// The string-to-sign for "List Containers" in Microsoft's "Authorize with Shared Key" documentation:
    /// `GET`, eleven empty standard-header slots, the sorted `x-ms-*` headers, then
    /// `/account/` and the query parameters. The signature is then computed here with a plain HMAC-SHA256
    /// over a known key, independently of the client's helper. (Microsoft's page shows the string, not a
    /// signature for a published key, so the signature check is against this test's own computation.)
    #[test]
    fn matches_the_documented_shared_key_string_to_sign() {
        let headers = vec![
            ("x-ms-version".to_string(), "2015-02-21".to_string()),
            (
                "x-ms-date".to_string(),
                "Fri, 26 Jun 2015 23:39:12 GMT".to_string(),
            ),
        ];
        let input = SharedKeyInput {
            method: "GET",
            account: "myaccount",
            path: "/",
            query: &[("comp".into(), "list".into())],
            headers: &headers,
            content_length: 0,
        };
        let s = string_to_sign(&input);
        assert_eq!(
            s,
            "GET\n\n\n\n\n\n\n\n\n\n\n\nx-ms-date:Fri, 26 Jun 2015 23:39:12 GMT\nx-ms-version:2015-02-21\n/myaccount/\ncomp:list"
        );
        let (_, raw) = test_key();
        let mut m = Hmac::<Sha256>::new_from_slice(&raw).unwrap();
        m.update(s.as_bytes());
        let expect = base64::engine::general_purpose::STANDARD.encode(m.finalize().into_bytes());
        assert_eq!(shared_key_signature(&raw, &input), expect);
    }

    #[test]
    fn a_put_signs_length_md5_and_sorted_headers_and_query_in_order() {
        let headers = vec![
            ("x-ms-version".to_string(), "2021-08-06".to_string()),
            ("x-ms-blob-type".to_string(), "BlockBlob".to_string()),
            ("content-md5".to_string(), "MD5VALUE==".to_string()),
            (
                "x-ms-date".to_string(),
                "Sun, 20 Dec 2026 10:00:00 GMT".to_string(),
            ),
        ];
        let s = string_to_sign(&SharedKeyInput {
            method: "PUT",
            account: "acct",
            path: "/c/a%20b",
            query: &[
                ("comp".into(), "block".into()),
                ("BlockId".into(), "MDAwMDAwMDE=".into()),
            ],
            headers: &headers,
            content_length: 11,
        });
        assert_eq!(
            s,
            "PUT\n\n\n11\nMD5VALUE==\n\n\n\n\n\n\n\n\
             x-ms-blob-type:BlockBlob\nx-ms-date:Sun, 20 Dec 2026 10:00:00 GMT\nx-ms-version:2021-08-06\n\
             /acct/c/a%20b\nblockid:MDAwMDAwMDE=\ncomp:block"
        );
    }

    #[test]
    fn config_checks_and_redacted_debug() {
        let (k, _) = test_key();
        assert!(
            target("http://x", Some(k.clone()), None)
                .check_config()
                .is_empty()
        );
        assert!(
            target("http://x", None, Some("sv=1&sig=abc"))
                .check_config()
                .is_empty()
        );
        assert!(!target("http://x", None, None).check_config().is_empty());
        assert!(
            !target("http://x", Some(k.clone()), Some("sig=1"))
                .check_config()
                .is_empty()
        );
        assert!(
            !target("http://x", Some("not base64!".into()), None)
                .check_config()
                .is_empty()
        );
        assert!(
            !target("ftp://x", Some(k.clone()), None)
                .check_config()
                .is_empty()
        );
        let d = format!(
            "{:?}",
            target("http://x", Some(k.clone()), Some("sig=SASSECRET"))
        );
        assert!(!d.contains(&k) && !d.contains("SASSECRET"), "{d}");
        let parsed: AzureTarget =
            serde_json::from_str(r#"{"account":"a","container":"c","sasToken":"?sv=1&sig=z"}"#)
                .unwrap();
        assert!(parsed.endpoint.is_none() && parsed.check_config().is_empty());
    }

    #[tokio::test]
    async fn shared_key_round_trip_against_a_verifying_fake() {
        let (k, raw) = test_key();
        let fake = FakeAzure::start(AzureAuth::SharedKey(raw)).await;
        fake.state.page.store(2, Ordering::SeqCst);
        let s = AzureStore::with_clock(
            target(&fake.endpoint(), Some(k), None),
            Arc::new(SystemClock),
            RetryPolicy::fast(1),
        )
        .unwrap();
        let o = PutOptions::default();
        for (key, v) in [
            ("p/a b", "AAAA"),
            ("p/b&c", "0123456789"),
            ("p/c", "x"),
            ("q/d", "y"),
        ] {
            s.put_bytes(key, v.as_bytes().to_vec(), &o).await.unwrap();
        }
        assert_eq!(s.get_bytes("p/a b").await.unwrap(), b"AAAA");
        assert_eq!(s.get_range("p/b&c", 3, 4).await.unwrap(), b"3456");
        assert_eq!(s.head("p/b&c").await.unwrap().unwrap().size, 10);
        assert!(s.head("zzz").await.unwrap().is_none());
        let listed = s.list("p/").await.unwrap();
        assert_eq!(
            listed
                .iter()
                .map(|m| (m.key.as_str(), m.size))
                .collect::<Vec<_>>(),
            vec![("p/a b", 4), ("p/b&c", 10), ("p/c", 1)]
        );
        assert_eq!(s.delete("p/c").await.unwrap(), DeleteOutcome::Deleted);
        assert_eq!(s.delete("p/c").await.unwrap(), DeleteOutcome::NotFound);
        let dir = tempfile::tempdir().unwrap();
        s.get_file("p/b&c", &dir.path().join("o")).await.unwrap();
        assert_eq!(std::fs::read(dir.path().join("o")).unwrap(), b"0123456789");
        // every request carried the pinned API version and a SharedKey header
        assert!(fake.server.requests().iter().all(|r| {
            r.header("x-ms-version") == Some(API_VERSION)
                && r.header("authorization")
                    .is_some_and(|a| a.starts_with("SharedKey devstoreaccount1:"))
        }));
    }

    #[tokio::test]
    async fn a_wrong_key_is_rejected_without_leaking_it() {
        let (_, raw) = test_key();
        let fake = FakeAzure::start(AzureAuth::SharedKey(raw)).await;
        let wrong =
            base64::engine::general_purpose::STANDARD.encode(b"WRONGKEYWRONGKEYWRONGKEYWRONGKEY");
        let s = AzureStore::with_clock(
            target(&fake.endpoint(), Some(wrong.clone()), None),
            Arc::new(SystemClock),
            RetryPolicy::fast(3),
        )
        .unwrap();
        let err = format!("{:#}", s.get_bytes("x").await.unwrap_err());
        assert!(
            err.contains("403") && err.contains("AuthenticationFailed"),
            "{err}"
        );
        assert!(!err.contains(&wrong));
        assert_eq!(fake.server.requests().len(), 1, "403 is not retried");
    }

    #[tokio::test]
    async fn sas_tokens_travel_in_the_query_with_no_authorization_header() {
        let sas = "sv=2021-08-06&ss=b&sig=abc%2Fdef%3D";
        let fake = FakeAzure::start(AzureAuth::Sas(sas.into())).await;
        let s = AzureStore::with_clock(
            target(&fake.endpoint(), None, Some(&format!("?{sas}"))),
            Arc::new(SystemClock),
            RetryPolicy::fast(1),
        )
        .unwrap();
        s.put_bytes("k", b"v".to_vec(), &PutOptions::default())
            .await
            .unwrap();
        assert_eq!(s.get_bytes("k").await.unwrap(), b"v");
        assert!(
            fake.server
                .requests()
                .iter()
                .all(|r| r.header("authorization").is_none())
        );
        let bad = AzureStore::with_clock(
            target(&fake.endpoint(), None, Some("sv=2021-08-06&ss=b&sig=nope")),
            Arc::new(SystemClock),
            RetryPolicy::fast(1),
        )
        .unwrap();
        assert!(bad.get_bytes("k").await.is_err());
    }

    #[tokio::test]
    async fn big_blobs_are_staged_as_blocks_and_committed_in_order() {
        let (k, raw) = test_key();
        let fake = FakeAzure::start(AzureAuth::SharedKey(raw)).await;
        let s = AzureStore::with_clock(
            target(&fake.endpoint(), Some(k), None),
            Arc::new(SystemClock),
            RetryPolicy::fast(1),
        )
        .unwrap()
        .with_block_size(8);
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("big");
        let data: Vec<u8> = (0..30u8).collect();
        std::fs::write(&f, &data).unwrap();
        s.put_file("big", &f, &PutOptions::default()).await.unwrap();
        assert_eq!(fake.state.blobs.lock().unwrap().get("big").unwrap(), &data);
        assert_eq!(fake.state.committed_lists.load(Ordering::SeqCst), 1);
        s.put_bytes("big2", data.clone(), &PutOptions::default())
            .await
            .unwrap();
        assert_eq!(fake.state.blobs.lock().unwrap().get("big2").unwrap(), &data);
        // small file: one Put Blob, no block list
        std::fs::write(&f, b"tiny").unwrap();
        s.put_file("small", &f, &PutOptions::default())
            .await
            .unwrap();
        assert_eq!(fake.state.committed_lists.load(Ordering::SeqCst), 2);
        assert_eq!(
            s.get_range("big", 10, 5).await.unwrap(),
            data[10..15].to_vec()
        );
    }

    #[tokio::test]
    async fn immutability_and_retention_requests_are_handled_honestly() {
        let (k, raw) = test_key();
        let fake = FakeAzure::start(AzureAuth::SharedKey(raw)).await;
        let s = AzureStore::with_clock(
            target(&fake.endpoint(), Some(k), None),
            Arc::new(SystemClock),
            RetryPolicy::fast(1),
        )
        .unwrap();
        s.put_bytes("held", b"x".to_vec(), &PutOptions::default())
            .await
            .unwrap();
        fake.state.immutable.lock().unwrap().insert("held".into());
        assert_eq!(
            s.delete("held").await.unwrap(),
            DeleteOutcome::RetentionHeld
        );
        let err = s
            .put_bytes(
                "n",
                b"x".to_vec(),
                &PutOptions {
                    retain_until: Some(chrono::Utc.with_ymd_and_hms(2030, 1, 1, 0, 0, 0).unwrap()),
                },
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("not implemented"), "{err}");
    }

    #[tokio::test]
    async fn busy_servers_are_retried() {
        let (k, raw) = test_key();
        let fake = FakeAzure::start(AzureAuth::SharedKey(raw)).await;
        let s = AzureStore::with_clock(
            target(&fake.endpoint(), Some(k), None),
            Arc::new(SystemClock),
            RetryPolicy::fast(4),
        )
        .unwrap();
        fake.state.fail_next.store(2, Ordering::SeqCst);
        s.put_bytes("k", b"v".to_vec(), &PutOptions::default())
            .await
            .unwrap();
        assert_eq!(fake.server.requests().len(), 3);
        fake.state.fail_next.store(9, Ordering::SeqCst);
        let err = s.get_bytes("k").await.unwrap_err().to_string();
        assert!(err.contains("503") && err.contains("ServerBusy"), "{err}");
    }

    #[test]
    fn dates_are_rfc1123_in_gmt() {
        let t = chrono::Utc
            .with_ymd_and_hms(2015, 6, 26, 23, 39, 12)
            .unwrap();
        assert_eq!(http_date(t), "Fri, 26 Jun 2015 23:39:12 GMT");
        assert_eq!(block_id(1), "MDAwMDAwMDE=");
    }
}
