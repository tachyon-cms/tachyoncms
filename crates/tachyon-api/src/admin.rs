//! `/admin`: the admin app's files, with the app's own page for any path it routes itself.

use std::borrow::Cow;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;

use crate::{ApiError, AppState};

/// One file of the admin's build.
#[derive(Debug, Clone)]
pub struct AdminFile {
    pub bytes: Cow<'static, [u8]>,
    /// Quoted, ready for the `ETag` header.
    pub etag: String,
}

/// Where the admin's files come from, by path relative to the build folder. Tests pass a
/// fixture so they don't depend on what's built.
#[derive(Clone, Copy, Debug)]
pub struct AdminFiles(pub fn(&str) -> Option<AdminFile>);

impl Default for AdminFiles {
    /// The files embedded in this binary.
    fn default() -> Self {
        Self(|path| {
            tachyon_admin::get(path).map(|file| AdminFile {
                etag: format!("\"{}\"", hex::encode(file.metadata.sha256_hash())),
                bytes: file.data,
            })
        })
    }
}

#[derive(Default)]
pub(crate) struct AdminState {
    pub files: AdminFiles,
}

const PLACEHOLDER: &str = "The admin isn't in this build. Run npm --prefix admin ci && npm \
                           --prefix admin run build, then build tachyon again.";

/// Outside the session layer: a broken cookie never turns one of these into a 401.
pub(crate) fn routes() -> Router<AppState> {
    let to_admin = || async { Redirect::temporary("/admin/") };
    Router::new()
        .route("/", get(to_admin))
        .route("/admin", get(to_admin))
        .route("/admin/", get(serve))
        .route("/admin/{*path}", get(serve))
        .method_not_allowed_fallback(|| async { ApiError::MethodNotAllowed })
}

async fn serve(State(state): State<AppState>, uri: Uri, headers: HeaderMap) -> Response {
    let files = state.admin.files.0;
    let Some(index) = files("index.html") else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [
                (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            PLACEHOLDER,
        )
            .into_response();
    };
    // The raw path, decoded once here, so `%2e%2e` is caught like `..`.
    let raw = uri.path().strip_prefix("/admin/").unwrap_or_default();
    if raw.is_empty() {
        return page(index);
    }
    let Some(path) = safe_path(raw) else {
        return ApiError::NotFound.into_response();
    };
    // A sibling is only ever served as its original's encoding.
    let sibling = path.ends_with(".br") || path.ends_with(".gz");
    match files(&path).filter(|_| !sibling && path != "index.html") {
        Some(file) => asset(files, &path, file, &headers),
        None if path.starts_with("_app/") => ApiError::NotFound.into_response(),
        None => page(index),
    }
}

/// `index.html`, for `/admin/` and every path the app routes itself. Never precompressed,
/// and never stored, since each copy will carry its own nonce.
fn page(index: AdminFile) -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        index.bytes,
    )
        .into_response()
}

fn asset(
    files: fn(&str) -> Option<AdminFile>,
    path: &str,
    file: AdminFile,
    headers: &HeaderMap,
) -> Response {
    let accept = headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    // br wins over gzip whatever their q-values, by design: both are precompressed.
    let (file, encoding) = ["br", "gzip"]
        .into_iter()
        .filter(|coding| accepts(accept, coding))
        .find_map(|coding| {
            let ext = if coding == "br" { "br" } else { "gz" };
            files(&format!("{path}.{ext}")).map(|f| (f, Some(coding)))
        })
        .unwrap_or((file, None));
    let mut res = if path.starts_with("_app/immutable/") {
        let mut res = file.bytes.into_response();
        res.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
        res
    } else {
        let etag = HeaderValue::from_str(&file.etag).ok();
        let fresh = etag.as_ref().is_some_and(|etag| matches(headers, etag));
        let mut res = if fresh {
            StatusCode::NOT_MODIFIED.into_response()
        } else {
            file.bytes.into_response()
        };
        let h = res.headers_mut();
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        if let Some(etag) = etag {
            h.insert(header::ETAG, etag);
        }
        res
    };
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(content_type(path)),
    );
    h.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    if let Some(coding) = encoding {
        h.insert(header::CONTENT_ENCODING, HeaderValue::from_static(coding));
    }
    res
}

/// Whether `If-None-Match` names `etag`, by weak comparison as RFC 9110 has it.
fn matches(headers: &HeaderMap, etag: &HeaderValue) -> bool {
    let Some(sent) = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    let ours = etag.to_str().unwrap_or_default();
    sent.split(',')
        .map(str::trim)
        .any(|tag| tag == "*" || tag.trim_start_matches("W/") == ours)
}

/// Whether `Accept-Encoding` allows `coding`: named with a q above 0, or else `*` is.
fn accepts(header: &str, coding: &str) -> bool {
    let q = |name: &str| {
        header.split(',').find_map(|item| {
            let mut parts = item.split(';');
            if !parts.next()?.trim().eq_ignore_ascii_case(name) {
                return None;
            }
            let q = parts
                .filter_map(|p| p.split_once('='))
                .find(|(k, _)| k.trim().eq_ignore_ascii_case("q"))
                .map_or(Some(1.0), |(_, v)| v.trim().parse::<f32>().ok());
            Some(q.unwrap_or(0.0))
        })
    };
    q(coding).or_else(|| q("*")).is_some_and(|q| q > 0.0)
}

/// `raw` percent-decoded, or `None` when it holds a `..` or empty segment (a trailing `/`
/// aside, which the app's own routes use), a backslash or a NUL, or isn't UTF-8: such a path
/// is never looked up.
fn safe_path(raw: &str) -> Option<String> {
    let raw = raw.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let escaped = (raw[i] == b'%')
            .then(|| raw.get(i + 1..i + 3).and_then(|h| hex::decode(h).ok()))
            .flatten();
        match escaped {
            Some(byte) => {
                bytes.extend(byte);
                i += 3;
            }
            None => {
                bytes.push(raw[i]);
                i += 1;
            }
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    let mut segments = path.strip_suffix('/').unwrap_or(&path).split('/');
    let bad = path.contains(['\\', '\0']) || segments.any(|s| s.is_empty() || s == "..");
    (!bad).then_some(path)
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map_or("", |(_, ext)| ext) {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "txt" => "text/plain; charset=utf-8",
        "webmanifest" => "application/manifest+json",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_path_decodes_once_and_refuses_escapes() {
        assert_eq!(safe_path("a/b%20c.js").as_deref(), Some("a/b c.js"));
        assert_eq!(safe_path("%252e%252e").as_deref(), Some("%2e%2e"));
        assert_eq!(safe_path("a%2").as_deref(), Some("a%2"));
        assert_eq!(safe_path("a..b/.x").as_deref(), Some("a..b/.x"));
        assert_eq!(safe_path("a/b/").as_deref(), Some("a/b/"));
        for bad in [
            "..",
            "",
            "/etc/passwd",
            "a//b",
            "a//",
            "%2fetc",
            "a/../b",
            "%2e%2E/x",
            "a%5cb",
            "a\\b",
            "a%00",
            "%ff",
        ] {
            assert_eq!(safe_path(bad), None, "{bad}");
        }
    }

    #[test]
    fn accept_encoding_honours_q_and_star() {
        assert!(accepts("gzip, br", "br"));
        assert!(accepts("BR;q=0.5", "br"));
        assert!(!accepts("br;q=0, gzip", "br"));
        assert!(!accepts("br;q=0.0", "br"));
        assert!(accepts("*", "gzip"));
        assert!(!accepts("*, gzip;q=0", "gzip"));
        assert!(!accepts("identity", "gzip"));
        assert!(!accepts("", "br"));
    }

    #[test]
    fn content_types_by_extension() {
        assert_eq!(
            content_type("a/site.webmanifest"),
            "application/manifest+json"
        );
        assert_eq!(content_type("x.woff2"), "font/woff2");
        assert_eq!(content_type("noext"), "application/octet-stream");
        assert_eq!(content_type("x.wasm"), "application/octet-stream");
    }
}
