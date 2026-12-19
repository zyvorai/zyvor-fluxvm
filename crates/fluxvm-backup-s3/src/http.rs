// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0

//! Pieces the object-store clients share: URI encoding, a small XML reader for
//! the flat documents S3, STS and Blob return, and a retry loop.

use anyhow::{Result, bail};
use std::time::Duration;

/// How hard a client tries before it gives up on a transient failure
/// (connection error, 408, 429, 500, 502, 503, 504).
#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    /// Total tries, including the first. `1` disables retries.
    pub max_attempts: u32,
    /// Delay before the second try; doubles each time, capped at 5 s.
    pub base_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 4,
            base_delay: Duration::from_millis(250),
        }
    }
}

impl RetryPolicy {
    /// A policy that waits only a millisecond between tries; for tests.
    pub fn fast(max_attempts: u32) -> Self {
        Self {
            max_attempts,
            base_delay: Duration::from_millis(1),
        }
    }

    fn delay(&self, attempt: u32) -> Duration {
        (self.base_delay * 2u32.saturating_pow(attempt.saturating_sub(1)))
            .min(Duration::from_secs(5))
    }
}

pub(crate) fn retryable_status(status: u16) -> bool {
    matches!(status, 408 | 429 | 500 | 502 | 503 | 504)
}

/// Sends the request `build` makes, again (rebuilt, so signatures carry a
/// fresh date) while it fails transiently. Returns the last response even
/// when it is a retryable status, so the caller can read the error body.
pub(crate) async fn send_retry(
    policy: &RetryPolicy,
    build: impl Fn() -> reqwest::RequestBuilder,
) -> Result<reqwest::Response> {
    let attempts = policy.max_attempts.max(1);
    let mut attempt = 1;
    loop {
        match build().send().await {
            Ok(resp) if retryable_status(resp.status().as_u16()) && attempt < attempts => {
                tracing::debug!(status = %resp.status(), attempt, "transient object-store failure, retrying");
            }
            Ok(resp) => return Ok(resp),
            Err(e)
                if attempt < attempts && (e.is_connect() || e.is_timeout() || e.is_request()) =>
            {
                tracing::debug!(error = %e, attempt, "object-store request failed, retrying");
            }
            // The error text of a reqwest error can carry the URL; callers add context, not secrets.
            Err(e) => bail!("request failed: {}", e.without_url()),
        }
        tokio::time::sleep(policy.delay(attempt)).await;
        attempt += 1;
    }
}

/// URI encoding as SigV4 and Azure canonicalisation define it: everything
/// but unreserved characters, and `/` too unless `keep_slash`.
pub(crate) fn uri_encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'~')
            || (keep_slash && b == b'/')
        {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The first `<tag>` element's text in an XML body.
pub(crate) fn xml_text<'a>(body: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let start = body.find(&open)? + open.len();
    let end = body[start..].find(&format!("</{tag}>"))? + start;
    Some(&body[start..end])
}

/// The inner text of every `<tag>…</tag>` element, in order.
pub(crate) fn xml_all<'a>(body: &'a str, tag: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut out = vec![];
    let mut rest = body;
    while let Some(s) = rest.find(&open) {
        let from = s + open.len();
        let Some(e) = rest[from..].find(&close) else {
            break;
        };
        out.push(&rest[from..from + e]);
        rest = &rest[from + e + close.len()..];
    }
    out
}

/// Undoes the five predefined XML entities.
pub(crate) fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Escapes text for an XML element.
pub(crate) fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_flat_xml() {
        let x = "<R><C><Key>a&amp;b</Key></C><C><Key>c</Key></C><T>true</T></R>";
        assert_eq!(xml_all(x, "Key"), vec!["a&amp;b", "c"]);
        assert_eq!(xml_unescape("a&amp;b"), "a&b");
        assert_eq!(xml_text(x, "T"), Some("true"));
        assert_eq!(xml_text(x, "Nope"), None);
        assert_eq!(xml_escape("a<&"), "a&lt;&amp;");
    }

    #[test]
    fn backoff_doubles_and_caps() {
        let p = RetryPolicy::default();
        assert_eq!(p.delay(1), Duration::from_millis(250));
        assert_eq!(p.delay(2), Duration::from_millis(500));
        assert_eq!(p.delay(30), Duration::from_secs(5));
    }
}
