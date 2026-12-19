// Copyright 2026 Zyvor AI Labs · https://zyvor.dev
// SPDX-License-Identifier: LicenseRef-Zyvor-Production-2.0
//
// FluxVM Studio: the web UI. The built SPA (`ui/node/dist`, committed so `cargo build` stays Node-free; CI
// rebuilds and fails if it is stale) is embedded in the binary and served under `/console/`.
//
// The files hold no data and no token, so they are served without auth for GET/HEAD; the app asks for a bearer
// token (kept in sessionStorage) and calls `/v1` same-origin, so there is no CORS. Routing in the app is
// hash-based, which means any reverse-proxy prefix works and the only server-side rule is the SPA fallback.

use axum::{
    extract::Path,
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Redirect, Response},
};
use include_dir::{Dir, include_dir};
use sha2::{Digest, Sha256};

static DIST: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/../../ui/node/dist");

/// Scripts and styles are same-origin files only (no inline script). Inline `style` attributes are used by
/// charts and the segmented control, hence `'unsafe-inline'` for styles, as in the legacy console.
pub const STUDIO_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
     connect-src 'self'; img-src 'self' data: blob:; font-src 'self' data:; base-uri 'none'; \
     form-action 'none'; frame-ancestors 'none'";

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "json" | "map" => "application/json",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn respond(path: &str, req_headers: &HeaderMap) -> Response {
    let Some(file) = DIST.get_file(path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let body = file.contents();
    let hex: String = Sha256::digest(body)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let etag = format!("\"{hex}\"");
    let fresh = req_headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag));
    let common = [
        (header::CONTENT_SECURITY_POLICY, STUDIO_CSP.to_string()),
        (header::X_FRAME_OPTIONS, "DENY".to_string()),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
        (header::REFERRER_POLICY, "no-referrer".to_string()),
        // Fixed file names, so always revalidate; the ETag makes that a cheap 304.
        (header::CACHE_CONTROL, "no-cache".to_string()),
        (header::ETAG, etag),
        // The page differs for a cookie-less cross-site navigation (see `needs_same_site_hop`).
        (
            header::VARY,
            "Cookie, Sec-Fetch-Site, Sec-Fetch-Mode".to_string(),
        ),
    ];
    if fresh {
        return (StatusCode::NOT_MODIFIED, common).into_response();
    }
    (
        [(header::CONTENT_TYPE, content_type(path).to_string())],
        common,
        body,
    )
        .into_response()
}

/// `/console` -> `/console/`: the app's asset URLs are relative, so the trailing slash is required.
pub async fn studio_root() -> Redirect {
    Redirect::permanent("/console/")
}

/// Studio's session cookie is `SameSite=Strict`, so a top-level navigation arriving from a link on another site (Kairon,
/// chat, email) carries no cookie and the first load looks signed out. When a GET navigation to the console page is
/// marked cross-site, has no Studio session cookie and has not hopped yet, answer a tiny page that re-navigates to the same
/// address from our own origin: that navigation is same-site, so the browser sends the cookie. The cookie stays Strict and
/// nothing about CSRF changes. The loop guard is the `_hop=1` query flag, set by the hop itself.
fn needs_same_site_hop(method: &Method, uri: &Uri, headers: &HeaderMap) -> bool {
    let h = |n: &str| headers.get(n).and_then(|v| v.to_str().ok()).unwrap_or("");
    *method == Method::GET
        && h("sec-fetch-site") == "cross-site"
        && h("sec-fetch-mode") == "navigate"
        && matches!(h("sec-fetch-dest"), "document" | "")
        && !uri
            .query()
            .is_some_and(|q| q.split('&').any(|p| p == "_hop=1"))
        && !headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .any(|c| c.contains("fluxvm_session="))
}

/// The hop page. `ups` is how many directories up `hop.js` is from the requested URL. `hop.js` keeps the `#/route`; the
/// `<noscript>` refresh (which cannot) is the fallback. No request data is reflected into the page.
fn hop_page(ups: usize) -> Response {
    let src = if ups == 0 {
        "./hop.js".to_string()
    } else {
        format!("{}hop.js", "../".repeat(ups))
    };
    let body = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <meta name=\"robots\" content=\"noindex\"><title>FluxVM Studio</title>\
         <noscript><meta http-equiv=\"refresh\" content=\"0;url=?_hop=1\"></noscript></head>\
         <body><script src=\"{src}\"></script></body></html>"
    );
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_SECURITY_POLICY, STUDIO_CSP),
            (header::X_FRAME_OPTIONS, "DENY"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::VARY, "Cookie, Sec-Fetch-Site, Sec-Fetch-Mode"),
        ],
        body,
    )
        .into_response()
}

pub async fn studio_index(method: Method, uri: Uri, headers: HeaderMap) -> Response {
    if needs_same_site_hop(&method, &uri, &headers) {
        return hop_page(0);
    }
    respond("index.html", &headers)
}

/// `/console/{*path}`: an embedded file, or `index.html` for an extension-less path (client-side routes). A missing
/// file with an extension (a stale asset URL) is a real 404, never an HTML page served as JavaScript.
pub async fn studio_file(
    Path(path): Path<String>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let p = path.trim_start_matches('/');
    if p.split('/').any(|s| s == "..") {
        return StatusCode::NOT_FOUND.into_response();
    }
    if DIST.get_file(p).is_some() {
        return respond(p, &headers);
    }
    if p.rsplit('/').next().unwrap_or("").contains('.') {
        return StatusCode::NOT_FOUND.into_response();
    }
    if needs_same_site_hop(&method, &uri, &headers) {
        return hop_page(p.matches('/').count());
    }
    respond("index.html", &headers)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nav(site: &str, cookie: Option<&str>) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("sec-fetch-site", site.parse().unwrap());
        h.insert("sec-fetch-mode", "navigate".parse().unwrap());
        h.insert("sec-fetch-dest", "document".parse().unwrap());
        if let Some(c) = cookie {
            h.insert(header::COOKIE, c.parse().unwrap());
        }
        h
    }

    async fn body_of(r: Response) -> String {
        let b = axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap();
        String::from_utf8(b.to_vec()).unwrap()
    }

    #[tokio::test]
    async fn a_cross_site_navigation_without_a_cookie_gets_the_same_site_hop_once() {
        let get = Method::GET;
        let u = |s: &str| s.parse::<Uri>().unwrap();
        let r = studio_index(get.clone(), u("/console/"), nav("cross-site", None)).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CACHE_CONTROL], "no-store");
        assert!(r.headers().get(header::ETAG).is_none());
        let b = body_of(r).await;
        assert!(b.contains("src=\"./hop.js\"") && b.contains("url=?_hop=1"));
        assert!(!b.contains("<script>"), "no inline script under the CSP");
        // A deep route climbs to the same hop.js.
        let r = studio_file(
            Path("machines/web".into()),
            get.clone(),
            u("/console/machines/web"),
            nav("cross-site", None),
        )
        .await;
        assert!(body_of(r).await.contains("src=\"../hop.js\""));
        // Loop guard, a cookie, same-origin, same-site, other modes, other methods, subresources: the normal page.
        let page = |r: Response| r.headers().contains_key(header::ETAG);
        assert!(page(
            studio_index(get.clone(), u("/console/?_hop=1"), nav("cross-site", None)).await
        ));
        assert!(page(
            studio_index(
                get.clone(),
                u("/console/?x=1&_hop=1"),
                nav("cross-site", None)
            )
            .await
        ));
        assert!(page(
            studio_index(
                get.clone(),
                u("/console/"),
                nav("cross-site", Some("a=b; __Host-fluxvm_session=x.y"))
            )
            .await
        ));
        assert!(page(
            studio_index(
                get.clone(),
                u("/console/"),
                nav("cross-site", Some("fluxvm_session=x.y"))
            )
            .await
        ));
        assert!(page(
            studio_index(get.clone(), u("/console/"), nav("same-origin", None)).await
        ));
        assert!(page(
            studio_index(get.clone(), u("/console/"), nav("same-site", None)).await
        ));
        assert!(page(
            studio_index(get.clone(), u("/console/"), nav("none", None)).await
        ));
        assert!(page(
            studio_index(get.clone(), u("/console/"), HeaderMap::new()).await
        ));
        let mut cors = nav("cross-site", None);
        cors.insert("sec-fetch-mode", "cors".parse().unwrap());
        assert!(page(studio_index(get.clone(), u("/console/"), cors).await));
        let mut frame = nav("cross-site", None);
        frame.insert("sec-fetch-dest", "iframe".parse().unwrap());
        assert!(page(studio_index(get.clone(), u("/console/"), frame).await));
        assert!(page(
            studio_index(Method::HEAD, u("/console/"), nav("cross-site", None)).await
        ));
        // Files are never hopped: only the HTML page.
        let r = studio_file(
            Path("hop.js".into()),
            get.clone(),
            u("/console/hop.js"),
            nav("cross-site", None),
        )
        .await;
        assert_eq!(r.status(), StatusCode::OK);
        assert!(r.headers().contains_key(header::ETAG));
    }

    #[test]
    fn hop_js_keeps_the_route_and_sets_the_loop_guard() {
        let js = std::str::from_utf8(DIST.get_file("hop.js").expect("hop.js").contents()).unwrap();
        assert!(js.contains("_hop=1") && js.contains(".hash") && js.contains("replace"));
    }

    #[test]
    fn the_embedded_build_has_an_entry_point_and_no_inline_script() {
        let html = std::str::from_utf8(DIST.get_file("index.html").expect("index.html").contents())
            .unwrap();
        assert!(
            html.contains("./assets/app.js"),
            "entry script must be relative"
        );
        for (i, _) in html.match_indices("<script") {
            let tag = &html[i..html[i..].find('>').map_or(html.len(), |e| i + e)];
            assert!(
                tag.contains("src="),
                "inline script is blocked by the CSP: {tag}"
            );
        }
        assert!(DIST.get_file("assets/app.js").is_some());
        assert!(DIST.get_file("theme-init.js").is_some());
    }

    #[test]
    fn the_embedded_build_has_the_sign_in_page_with_no_inline_code_or_external_files() {
        for f in [
            "login.html",
            "login.css",
            "login.js",
            "favicon.svg",
            "theme-init.js",
        ] {
            assert!(DIST.get_file(f).is_some(), "{f} is embedded");
        }
        let html = std::str::from_utf8(DIST.get_file("login.html").unwrap().contents()).unwrap();
        assert!(html.contains("src=\"./login.js\"") && html.contains("href=\"./login.css\""));
        assert!(
            !html.contains(" style=") && !html.contains("<link rel=\"stylesheet\" href=\"http")
        );
        let js = std::str::from_utf8(DIST.get_file("login.js").unwrap().contents()).unwrap();
        assert!(js.contains("/v1/auth/login") && js.contains("/v1/auth/session"));
    }

    #[test]
    fn content_types() {
        assert!(content_type("assets/app.js").starts_with("text/javascript"));
        assert!(content_type("assets/index.css").starts_with("text/css"));
        assert_eq!(content_type("favicon.svg"), "image/svg+xml");
    }
}
