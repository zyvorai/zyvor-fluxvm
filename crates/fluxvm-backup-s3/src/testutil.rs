// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! A tiny in-process HTTP/1.1 server for tests, so object-store, STS and
//! metadata clients are exercised over real sockets with no cloud account.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Debug, Clone)]
pub struct Req {
    pub method: String,
    /// The path as sent (still percent-encoded), without the query.
    pub path: String,
    /// The raw query string, without `?`.
    pub query: String,
    /// Header names are lower-cased.
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl Req {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }

    /// Decoded query parameters in order.
    pub fn query_pairs(&self) -> Vec<(String, String)> {
        self.query
            .split('&')
            .filter(|p| !p.is_empty())
            .map(|p| {
                let (k, v) = p.split_once('=').unwrap_or((p, ""));
                (pct_decode(k), pct_decode(v))
            })
            .collect()
    }

    pub fn param(&self, name: &str) -> Option<String> {
        self.query_pairs()
            .into_iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v)
    }
}

pub fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub struct Resp {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Sent as Content-Length instead of the body length (for HEAD).
    pub length_override: Option<usize>,
}

impl Resp {
    pub fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self::status(200, body)
    }
    pub fn status(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: vec![],
            body: body.into(),
            length_override: None,
        }
    }
    pub fn header(mut self, k: &str, v: &str) -> Self {
        self.headers.push((k.into(), v.into()));
        self
    }
}

pub struct FakeServer {
    addr: std::net::SocketAddr,
    log: Arc<Mutex<Vec<Req>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeServer {
    pub async fn start(handler: impl Fn(Req) -> Resp + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let handler = Arc::new(handler);
        let log2 = log.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let (handler, log) = (handler.clone(), log2.clone());
                tokio::spawn(async move {
                    let Some(req) = read_request(&mut sock).await else {
                        return;
                    };
                    log.lock().unwrap().push(req.clone());
                    let resp = handler(req);
                    let len = resp.length_override.unwrap_or(resp.body.len());
                    let mut head = format!(
                        "HTTP/1.1 {} X\r\ncontent-length: {len}\r\nconnection: close\r\n",
                        resp.status
                    );
                    for (k, v) in &resp.headers {
                        head.push_str(&format!("{k}: {v}\r\n"));
                    }
                    head.push_str("\r\n");
                    let _ = sock.write_all(head.as_bytes()).await;
                    if resp.length_override.is_none() {
                        let _ = sock.write_all(&resp.body).await;
                    }
                    let _ = sock.shutdown().await;
                });
            }
        });
        Self { addr, log, task }
    }

    /// `http://127.0.0.1:PORT`
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn requests(&self) -> Vec<Req> {
        self.log.lock().unwrap().clone()
    }
}

async fn read_request(sock: &mut tokio::net::TcpStream) -> Option<Req> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    let head_end = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p;
        }
        let n = sock.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_string();
    let target = first.next()?.to_string();
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let headers: HashMap<String, String> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let want: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < want {
        let n = sock.read(&mut tmp).await.ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&tmp[..n]);
    }
    body.truncate(want);
    Some(Req {
        method,
        path: path.to_string(),
        query: query.to_string(),
        headers,
        body,
    })
}

// ---- a fake S3 ---------------------------------------------------------------------------------------------------------

use crate::s3::{SignInput, sign};
use chrono::{DateTime, NaiveDateTime, Utc};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap as Map, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};

pub const FAKE_BUCKET: &str = "bkt";

type StoredObject = (Vec<u8>, Option<DateTime<Utc>>);

#[derive(Default)]
pub struct S3State {
    /// key -> (bytes, retain-until)
    pub objects: Mutex<BTreeMap<String, StoredObject>>,
    /// access key id -> secret
    pub secrets: Mutex<Map<String, String>>,
    /// access keys whose requests get `ExpiredToken`
    pub expired: Mutex<HashSet<String>>,
    pub uploads: Mutex<Map<String, BTreeMap<u32, Vec<u8>>>>,
    /// answer the next N requests with 503
    pub fail_next: AtomicU32,
    pub completed_multipart: AtomicU32,
    /// session token seen on each request
    pub tokens: Mutex<Vec<Option<String>>>,
    /// access key used by each request
    pub keys_seen: Mutex<Vec<String>>,
    /// objects per list page
    pub page: AtomicU32,
}

pub struct FakeS3 {
    pub server: FakeServer,
    pub state: Arc<S3State>,
}

fn b64_md5(data: &[u8]) -> String {
    use base64::Engine;
    use md5::Md5;
    base64::engine::general_purpose::STANDARD.encode(Md5::digest(data))
}

fn s3_err(status: u16, code: &str, msg: &str) -> Resp {
    Resp::status(
        status,
        format!("<Error><Code>{code}</Code><Message>{msg}</Message></Error>"),
    )
}

impl FakeS3 {
    /// A path-style fake bucket `bkt` that verifies SigV4 for the given key pairs.
    pub async fn start(keys: &[(&str, &str)]) -> Self {
        let state = Arc::new(S3State::default());
        state.page.store(1000, Ordering::SeqCst);
        for (a, s) in keys {
            state
                .secrets
                .lock()
                .unwrap()
                .insert(a.to_string(), s.to_string());
        }
        let st = state.clone();
        let server = FakeServer::start(move |req| s3_handle(&st, req)).await;
        Self { server, state }
    }

    pub fn url(&self) -> String {
        self.server.url()
    }

    pub fn get_direct(&self, key: &str) -> Option<Vec<u8>> {
        self.state
            .objects
            .lock()
            .unwrap()
            .get(key)
            .map(|o| o.0.clone())
    }
}

fn verify_sigv4(st: &S3State, req: &Req) -> Result<String, Resp> {
    let auth = req.header("authorization").unwrap_or("");
    let Some(rest) = auth.strip_prefix("AWS4-HMAC-SHA256 ") else {
        return Err(s3_err(403, "AccessDenied", "no SigV4 Authorization header"));
    };
    let field = |name: &str| {
        rest.split(", ")
            .find_map(|p| p.strip_prefix(&format!("{name}=")))
            .unwrap_or("")
            .to_string()
    };
    let cred = field("Credential");
    let mut c = cred.split('/');
    let ak = c.next().unwrap_or("").to_string();
    let _day = c.next();
    let region = c.next().unwrap_or("").to_string();
    let signed = field("SignedHeaders");
    let given = field("Signature");
    let secret = st.secrets.lock().unwrap().get(&ak).cloned();
    st.keys_seen.lock().unwrap().push(ak.clone());
    st.tokens
        .lock()
        .unwrap()
        .push(req.header("x-amz-security-token").map(str::to_string));
    let Some(secret) = secret else {
        return Err(s3_err(403, "InvalidAccessKeyId", "unknown access key"));
    };
    if st.expired.lock().unwrap().contains(&ak) {
        return Err(s3_err(
            400,
            "ExpiredToken",
            "The provided token has expired.",
        ));
    }
    let amz_date = req.header("x-amz-date").unwrap_or("");
    let Ok(now) = NaiveDateTime::parse_from_str(amz_date, "%Y%m%dT%H%M%SZ") else {
        return Err(s3_err(403, "AccessDenied", "bad x-amz-date"));
    };
    let payload = req.header("x-amz-content-sha256").unwrap_or("").to_string();
    if hex::encode(Sha256::digest(&req.body)) != payload {
        return Err(s3_err(
            400,
            "XAmzContentSHA256Mismatch",
            "payload hash differs",
        ));
    }
    let extra: Vec<(String, String)> = signed
        .split(';')
        .filter(|h| !matches!(*h, "host" | "x-amz-content-sha256" | "x-amz-date"))
        .map(|h| (h.to_string(), req.header(h).unwrap_or("").to_string()))
        .collect();
    let query = req.query_pairs();
    let host = req.header("host").unwrap_or("").to_string();
    let (expect, _) = sign(
        &ak,
        &secret,
        &region,
        &SignInput {
            method: &req.method,
            host: &host,
            path: &req.path,
            query: &query,
            headers: &extra,
            payload_sha256: &payload,
            now: now.and_utc(),
        },
    );
    if !expect.ends_with(&format!("Signature={given}")) {
        return Err(s3_err(403, "SignatureDoesNotMatch", "signature differs"));
    }
    Ok(ak)
}

fn s3_handle(st: &S3State, req: Req) -> Resp {
    if st.fail_next.load(Ordering::SeqCst) > 0 {
        st.fail_next.fetch_sub(1, Ordering::SeqCst);
        return s3_err(503, "SlowDown", "try later");
    }
    if let Err(r) = verify_sigv4(st, &req) {
        return r;
    }
    let bucket_path = format!("/{FAKE_BUCKET}");
    let Some(rest) = req.path.strip_prefix(&bucket_path) else {
        return s3_err(404, "NoSuchBucket", "no such bucket");
    };
    let key = pct_decode(rest.strip_prefix('/').unwrap_or(rest));
    let mut objects = st.objects.lock().unwrap();
    match req.method.as_str() {
        "GET" if key.is_empty() => {
            let prefix = req.param("prefix").unwrap_or_default();
            let all: Vec<_> = objects
                .iter()
                .filter(|(k, _)| k.starts_with(&prefix))
                .collect();
            let start: usize = req
                .param("continuation-token")
                .and_then(|t| t.strip_prefix("tok").map(str::to_string))
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            let page = st.page.load(Ordering::SeqCst) as usize;
            let slice = &all[start.min(all.len())..(start + page).min(all.len())];
            let truncated = start + page < all.len();
            let mut x = String::from("<ListBucketResult>");
            for (k, (v, _)) in slice {
                x.push_str(&format!(
                    "<Contents><Key>{}</Key><Size>{}</Size></Contents>",
                    crate::http::xml_escape(k),
                    v.len()
                ));
            }
            x.push_str(&format!("<IsTruncated>{truncated}</IsTruncated>"));
            if truncated {
                x.push_str(&format!(
                    "<NextContinuationToken>tok{}</NextContinuationToken>",
                    start + page
                ));
            }
            x.push_str("</ListBucketResult>");
            Resp::ok(x)
        }
        "GET" | "HEAD" => {
            let Some((data, _)) = objects.get(&key) else {
                return if req.method == "HEAD" {
                    Resp::status(404, "")
                } else {
                    s3_err(404, "NoSuchKey", "The specified key does not exist.")
                };
            };
            if req.method == "HEAD" {
                let mut r = Resp::ok("");
                r.length_override = Some(data.len());
                return r;
            }
            if let Some(range) = req.header("range").and_then(|r| r.strip_prefix("bytes=")) {
                let (a, b) = range.split_once('-').unwrap_or(("0", "0"));
                let (a, b): (usize, usize) = (a.parse().unwrap_or(0), b.parse().unwrap_or(0));
                let end = (b + 1).min(data.len());
                return Resp::status(206, data[a.min(end)..end].to_vec());
            }
            Resp::ok(data.clone())
        }
        "PUT" => {
            if let Some(md5) = req.header("content-md5")
                && md5 != b64_md5(&req.body)
            {
                return s3_err(400, "BadDigest", "Content-MD5 mismatch");
            }
            if let (Some(n), Some(id)) = (req.param("partNumber"), req.param("uploadId")) {
                let mut ups = st.uploads.lock().unwrap();
                let Some(u) = ups.get_mut(&id) else {
                    return s3_err(404, "NoSuchUpload", "no such upload");
                };
                u.insert(n.parse().unwrap_or(0), req.body.clone());
                return Resp::ok("").header("etag", &format!("\"part{n}\""));
            }
            if let Some((_, Some(until))) = objects.get(&key)
                && *until > Utc::now()
            {
                return s3_err(403, "AccessDenied", "object is under retention");
            }
            let until = req
                .header("x-amz-object-lock-retain-until-date")
                .and_then(|d| DateTime::parse_from_rfc3339(d).ok())
                .map(|d| d.with_timezone(&Utc));
            if until.is_some() && req.header("x-amz-object-lock-mode") != Some("COMPLIANCE") {
                return s3_err(400, "InvalidArgument", "lock mode missing");
            }
            objects.insert(key, (req.body.clone(), until));
            Resp::ok("")
        }
        "POST" if req.query.starts_with("uploads") => {
            let id = format!("up{}", st.uploads.lock().unwrap().len() + 1);
            st.uploads
                .lock()
                .unwrap()
                .insert(id.clone(), BTreeMap::new());
            Resp::ok(format!(
                "<InitiateMultipartUploadResult><UploadId>{id}</UploadId></InitiateMultipartUploadResult>"
            ))
        }
        "POST" => {
            let id = req.param("uploadId").unwrap_or_default();
            let Some(parts) = st.uploads.lock().unwrap().remove(&id) else {
                return s3_err(404, "NoSuchUpload", "no such upload");
            };
            let body = String::from_utf8_lossy(&req.body).to_string();
            let order: Vec<u32> = crate::http::xml_all(&body, "PartNumber")
                .iter()
                .filter_map(|n| n.parse().ok())
                .collect();
            let mut all = vec![];
            for n in &order {
                match parts.get(n) {
                    Some(p) => all.extend_from_slice(p),
                    None => return s3_err(400, "InvalidPart", "missing part"),
                }
            }
            objects.insert(key, (all, None));
            st.completed_multipart.fetch_add(1, Ordering::SeqCst);
            Resp::ok(
                "<CompleteMultipartUploadResult><ETag>\"done\"</ETag></CompleteMultipartUploadResult>",
            )
        }
        "DELETE" => {
            if let Some(id) = req.param("uploadId") {
                st.uploads.lock().unwrap().remove(&id);
                return Resp::status(204, "");
            }
            match objects.get(&key) {
                None => s3_err(404, "NoSuchKey", "gone"),
                Some((_, Some(until))) if *until > Utc::now() => s3_err(
                    403,
                    "AccessDenied",
                    "Access Denied because object protected by object lock retention",
                ),
                Some(_) => {
                    objects.remove(&key);
                    Resp::status(204, "")
                }
            }
        }
        _ => s3_err(405, "MethodNotAllowed", "no"),
    }
}

/// A fake STS that issues `AK1`, `AK2`, ... (secret `SK<n>`, token `TOKEN-AK<n>`) living `ttl` from the clock.
pub async fn fake_sts(
    clock: Arc<crate::creds::ManualClock>,
    ttl: chrono::Duration,
) -> (FakeServer, Arc<AtomicU32>) {
    use crate::creds::Clock;
    let n = Arc::new(AtomicU32::new(0));
    let n2 = n.clone();
    let server = FakeServer::start(move |_| {
        let i = n2.fetch_add(1, Ordering::SeqCst) + 1;
        let exp = (clock.now() + ttl).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        Resp::ok(format!(
            "<AssumeRoleWithWebIdentityResponse><AssumeRoleWithWebIdentityResult><Credentials>\
             <AccessKeyId>AK{i}</AccessKeyId><SecretAccessKey>SK{i}</SecretAccessKey>\
             <SessionToken>TOKEN-AK{i}</SessionToken><Expiration>{exp}</Expiration>\
             </Credentials></AssumeRoleWithWebIdentityResult></AssumeRoleWithWebIdentityResponse>"
        ))
    })
    .await;
    (server, n)
}

// ---- a fake Azure Blob service -----------------------------------------------------------------------------------------

use crate::azure::{SharedKeyInput, shared_key_signature};

pub const FAKE_ACCOUNT: &str = "devstoreaccount1";
pub const FAKE_CONTAINER: &str = "backups";

pub enum AzureAuth {
    SharedKey(Vec<u8>),
    /// The SAS token (without `?`) a request must carry parameter for parameter.
    Sas(String),
}

pub struct AzureState {
    pub auth: AzureAuth,
    pub blobs: Mutex<BTreeMap<String, Vec<u8>>>,
    pub staged: Mutex<Map<(String, String), Vec<u8>>>,
    pub immutable: Mutex<HashSet<String>>,
    pub fail_next: AtomicU32,
    pub page: AtomicU32,
    pub committed_lists: AtomicU32,
}

pub struct FakeAzure {
    pub server: FakeServer,
    pub state: Arc<AzureState>,
}

fn az_err(status: u16, code: &str) -> Resp {
    Resp::status(
        status,
        format!(
            "<?xml version=\"1.0\"?><Error><Code>{code}</Code><Message>failed\nRequestId:r1</Message></Error>"
        ),
    )
}

impl FakeAzure {
    pub async fn start(auth: AzureAuth) -> Self {
        let state = Arc::new(AzureState {
            auth,
            blobs: Default::default(),
            staged: Default::default(),
            immutable: Default::default(),
            fail_next: AtomicU32::new(0),
            page: AtomicU32::new(1000),
            committed_lists: AtomicU32::new(0),
        });
        let st = state.clone();
        let server = FakeServer::start(move |req| azure_handle(&st, req)).await;
        Self { server, state }
    }

    /// Endpoint including the account path, the way Azurite is addressed.
    pub fn endpoint(&self) -> String {
        format!("{}/{FAKE_ACCOUNT}", self.server.url())
    }
}

fn azure_authorized(st: &AzureState, req: &Req) -> bool {
    if req.header("x-ms-version").is_none() || req.header("x-ms-date").is_none() {
        return false;
    }
    match &st.auth {
        AzureAuth::Sas(token) => token
            .split('&')
            .filter_map(|p| p.split_once('='))
            .all(|(k, v)| req.param(k).as_deref() == Some(&pct_decode(v))),
        AzureAuth::SharedKey(key) => {
            let headers: Vec<(String, String)> = req
                .headers
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let sig = shared_key_signature(
                key,
                &SharedKeyInput {
                    method: &req.method,
                    account: FAKE_ACCOUNT,
                    path: &req.path,
                    query: &req.query_pairs(),
                    headers: &headers,
                    content_length: req.body.len(),
                },
            );
            req.header("authorization") == Some(&format!("SharedKey {FAKE_ACCOUNT}:{sig}"))
        }
    }
}

fn azure_handle(st: &AzureState, req: Req) -> Resp {
    if st.fail_next.load(Ordering::SeqCst) > 0 {
        st.fail_next.fetch_sub(1, Ordering::SeqCst);
        return az_err(503, "ServerBusy");
    }
    if !azure_authorized(st, &req) {
        return az_err(403, "AuthenticationFailed");
    }
    let base = format!("/{FAKE_ACCOUNT}/{FAKE_CONTAINER}");
    let Some(rest) = req.path.strip_prefix(&base) else {
        return az_err(404, "ContainerNotFound");
    };
    let blob = pct_decode(rest.strip_prefix('/').unwrap_or(rest));
    let comp = req.param("comp").unwrap_or_default();
    let mut blobs = st.blobs.lock().unwrap();
    let md5_ok = |req: &Req| {
        req.header("content-md5")
            .is_none_or(|m| m == b64_md5(&req.body))
    };
    match req.method.as_str() {
        "PUT" if comp == "block" => {
            if !md5_ok(&req) {
                return az_err(400, "Md5Mismatch");
            }
            st.staged.lock().unwrap().insert(
                (blob, req.param("blockid").unwrap_or_default()),
                req.body.clone(),
            );
            Resp::status(201, "")
        }
        "PUT" if comp == "blocklist" => {
            let body = String::from_utf8_lossy(&req.body).to_string();
            let mut all = vec![];
            for id in crate::http::xml_all(&body, "Latest") {
                let id = crate::http::xml_unescape(id);
                match st.staged.lock().unwrap().get(&(blob.clone(), id)) {
                    Some(b) => all.extend_from_slice(b),
                    None => return az_err(400, "InvalidBlockList"),
                }
            }
            blobs.insert(blob, all);
            st.committed_lists.fetch_add(1, Ordering::SeqCst);
            Resp::status(201, "")
        }
        "PUT" => {
            if req.header("x-ms-blob-type") != Some("BlockBlob") {
                return az_err(400, "MissingRequiredHeader");
            }
            if !md5_ok(&req) {
                return az_err(400, "Md5Mismatch");
            }
            if st.immutable.lock().unwrap().contains(&blob) {
                return az_err(409, "BlobImmutableDueToPolicy");
            }
            blobs.insert(blob, req.body.clone());
            Resp::status(201, "")
        }
        "GET" if comp == "list" => {
            let prefix = req.param("prefix").unwrap_or_default();
            let all: Vec<_> = blobs
                .iter()
                .filter(|(k, _)| k.starts_with(&prefix))
                .collect();
            let start: usize = req
                .param("marker")
                .and_then(|m| m.strip_prefix('m').map(str::to_string))
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            let page = st.page.load(Ordering::SeqCst) as usize;
            let slice = &all[start.min(all.len())..(start + page).min(all.len())];
            let mut x = String::from("<?xml version=\"1.0\"?><EnumerationResults><Blobs>");
            for (k, v) in slice {
                x.push_str(&format!(
                    "<Blob><Name>{}</Name><Properties><Content-Length>{}</Content-Length></Properties></Blob>",
                    crate::http::xml_escape(k),
                    v.len()
                ));
            }
            x.push_str("</Blobs>");
            if start + page < all.len() {
                x.push_str(&format!("<NextMarker>m{}</NextMarker>", start + page));
            } else {
                x.push_str("<NextMarker />");
            }
            x.push_str("</EnumerationResults>");
            Resp::ok(x)
        }
        "GET" | "HEAD" => {
            let Some(data) = blobs.get(&blob) else {
                return if req.method == "HEAD" {
                    Resp::status(404, "")
                } else {
                    az_err(404, "BlobNotFound")
                };
            };
            if req.method == "HEAD" {
                let mut r = Resp::ok("");
                r.length_override = Some(data.len());
                return r;
            }
            if let Some(range) = req
                .header("x-ms-range")
                .and_then(|r| r.strip_prefix("bytes="))
            {
                let (a, b) = range.split_once('-').unwrap_or(("0", "0"));
                let (a, b): (usize, usize) = (a.parse().unwrap_or(0), b.parse().unwrap_or(0));
                let end = (b + 1).min(data.len());
                return Resp::status(206, data[a.min(end)..end].to_vec());
            }
            Resp::ok(data.clone())
        }
        "DELETE" => {
            if st.immutable.lock().unwrap().contains(&blob) {
                return az_err(409, "BlobImmutableDueToPolicy");
            }
            match blobs.remove(&blob) {
                Some(_) => Resp::status(202, ""),
                None => az_err(404, "BlobNotFound"),
            }
        }
        _ => az_err(405, "UnsupportedHttpVerb"),
    }
}
