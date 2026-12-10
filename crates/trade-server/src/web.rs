//! The workbench: the files `web/` builds (`npm run build` writes them to `web/dist`),
//! served by `trade serve --web DIR` from the same address as the API. One server is
//! enough, and the pages call the API on their own origin, so no CORS is needed.
//!
//! What is served, and what never is:
//! - `/v1/...` and `/health` belong to the API: a path there that names no endpoint stays
//!   a 404 and never becomes a page.
//! - A path is looked up under DIR through plain names only. A name that starts with a dot
//!   (so `..` too) or holds a backslash, a colon or a percent sign (an encoded name) is
//!   refused: nothing outside DIR, and no hidden file in it, is served.
//! - A path that names no file and whose last part has no extension is a page of the app,
//!   such as `/tasks/TASK-1`: it gets `index.html`, and the app shows that page.
//! - The built assets carry a hash of their content in their names (`/assets/...`) and may
//!   be kept for a year; `index.html` is asked for again on every load, so a new build
//!   shows at once.
//! - The headers are those Modern Web Guidance's security guide asks of a page that is never
//!   framed and embeds nothing: a content security policy with Trusted Types, no framing,
//!   a strict referrer, no camera, microphone or location, an opener policy, and files that
//!   only this origin may load. HSTS is left out: the server speaks plain HTTP on a local
//!   address.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::http::{HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

/// What a page may load and call: its own origin's files and API, and nothing else. The
/// pages show text from filings and from models; this keeps any of it from running, and
/// Trusted Types refuse any string written into the page as markup.
const POLICY: &str = "default-src 'self'; img-src 'self' data:; object-src 'none'; \
    base-uri 'none'; form-action 'self'; frame-ancestors 'none'; \
    require-trusted-types-for 'script'; trusted-types 'none'";

/// Headers every page carries beside its policy.
const PAGE_HEADERS: [(header::HeaderName, &str); 4] = [
    (header::X_FRAME_OPTIONS, "DENY"),
    (header::REFERRER_POLICY, "strict-origin-when-cross-origin"),
    (
        header::HeaderName::from_static("permissions-policy"),
        "camera=(), microphone=(), geolocation=()",
    ),
    (
        header::HeaderName::from_static("cross-origin-opener-policy"),
        "same-origin-allow-popups",
    ),
];

/// `router` with the files under `dir` behind every path the router does not answer.
pub fn with_files(router: Router, dir: PathBuf) -> Router {
    let dir = Arc::new(dir);
    router.fallback(move |method: Method, uri: Uri| {
        let dir = Arc::clone(&dir);
        async move { file(&dir, &method, uri.path()).await }
    })
}

/// The response to `method` on `path`, from the files under `dir`.
pub async fn file(dir: &Path, method: &Method, path: &str) -> Response {
    if is_api(path) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let Some(named) = under(dir, path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if let Ok(bytes) = tokio::fs::read(&named).await {
        return respond(&named, bytes, path.starts_with("/assets/"));
    }
    if is_page(path) {
        let index = dir.join("index.html");
        if let Ok(bytes) = tokio::fs::read(&index).await {
            return respond(&index, bytes, false);
        }
    }
    StatusCode::NOT_FOUND.into_response()
}

fn is_api(path: &str) -> bool {
    path == "/health" || path == "/v1" || path.starts_with("/v1/")
}

/// A path of the app rather than of a file: its last part has no extension.
fn is_page(path: &str) -> bool {
    !path.rsplit('/').next().unwrap_or_default().contains('.')
}

/// The file `path` names under `dir`, when every part of it is a plain name.
fn under(dir: &Path, path: &str) -> Option<PathBuf> {
    let mut named = dir.to_path_buf();
    for part in path.split('/').filter(|part| !part.is_empty()) {
        if part.starts_with('.') || part.contains(['\\', ':', '%']) {
            return None;
        }
        named.push(part);
    }
    Some(named)
}

fn respond(file: &Path, bytes: Vec<u8>, immutable: bool) -> Response {
    let kind = content_type(file);
    let mut response = (StatusCode::OK, bytes).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    let cache = match immutable {
        true => "public, max-age=31536000, immutable",
        false => "no-cache",
    };
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    headers.insert(
        header::HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("same-origin"),
    );
    if kind.starts_with("text/html") {
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(POLICY),
        );
        for (name, value) in PAGE_HEADERS {
            headers.insert(name, HeaderValue::from_static(value));
        }
    }
    response
}

fn content_type(file: &Path) -> &'static str {
    let extension = file
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    match extension.to_ascii_lowercase().as_str() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A built folder: a page, a hashed asset, and a hidden file beside them.
    fn built(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("trade-web-{name}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("index.html"), "<!doctype html><title>t</title>").unwrap();
        std::fs::write(dir.join("assets/index-abc123.js"), "export {}").unwrap();
        std::fs::write(dir.join(".env"), "SECRET=1").unwrap();
        dir
    }

    fn header_of(response: &Response, name: header::HeaderName) -> &str {
        response.headers()[name].to_str().unwrap()
    }

    #[tokio::test]
    async fn the_page_and_its_assets_are_served_with_their_types_and_caching() {
        let dir = built("served");
        let page = file(&dir, &Method::GET, "/").await;
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(
            header_of(&page, header::CONTENT_TYPE),
            "text/html; charset=utf-8"
        );
        assert_eq!(header_of(&page, header::CACHE_CONTROL), "no-cache");
        let policy = header_of(&page, header::CONTENT_SECURITY_POLICY);
        assert!(policy.starts_with("default-src 'self'"), "{policy}");
        assert!(
            policy.contains("require-trusted-types-for 'script'"),
            "{policy}"
        );
        assert_eq!(header_of(&page, header::X_FRAME_OPTIONS), "DENY");
        let referrer = header_of(&page, header::REFERRER_POLICY);
        assert_eq!(referrer, "strict-origin-when-cross-origin");
        let opener = header::HeaderName::from_static("cross-origin-opener-policy");
        assert_eq!(header_of(&page, opener), "same-origin-allow-popups");

        let asset = file(&dir, &Method::GET, "/assets/index-abc123.js").await;
        assert_eq!(asset.status(), StatusCode::OK);
        assert!(header_of(&asset, header::CONTENT_TYPE).starts_with("text/javascript"));
        assert!(header_of(&asset, header::CACHE_CONTROL).contains("immutable"));
        assert!(
            !asset
                .headers()
                .contains_key(header::CONTENT_SECURITY_POLICY)
        );
        assert_eq!(header_of(&asset, header::X_CONTENT_TYPE_OPTIONS), "nosniff");
        let resource = header::HeaderName::from_static("cross-origin-resource-policy");
        assert_eq!(header_of(&asset, resource), "same-origin");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_page_of_the_app_gets_the_index_and_a_missing_file_does_not() {
        let dir = built("pages");
        for path in ["/tasks/TASK-1", "/inbox", "/assets"] {
            let response = file(&dir, &Method::GET, path).await;
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert!(header_of(&response, header::CONTENT_TYPE).starts_with("text/html"));
        }
        let missing = file(&dir, &Method::GET, "/assets/gone-1.js").await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn nothing_outside_the_folder_and_no_api_path_is_served() {
        let dir = built("outside");
        for path in [
            "/../Cargo.toml",
            "/assets/../../secret",
            "/%2e%2e/secret",
            "/.env",
            "/C:/Windows",
            "/a\\b",
            "/v1/nothing-here",
            "/v1",
            "/health",
        ] {
            let response = file(&dir, &Method::GET, path).await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        }
        let posted = file(&dir, &Method::POST, "/").await;
        assert_eq!(posted.status(), StatusCode::METHOD_NOT_ALLOWED);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
