//! `/admin`: the admin app's files, with the app's own page for any path it routes itself.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse, Redirect, Response};

use crate::routes::{Info, RouteInfo, Routes, Who};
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

pub(crate) struct AdminState {
    pub files: AdminFiles,
    /// Where the browser may load media from besides `'self'`: each storage's origins.
    pub origins: BTreeSet<String>,
    /// `index.html` split at each `<script`, or `None` when the admin isn't built.
    pub index: Option<Vec<Vec<u8>>>,
}

impl AdminState {
    /// Fails when an origin can't go in a header, so no response goes out without a policy.
    pub fn new(files: AdminFiles, origins: BTreeSet<String>) -> Result<Self, String> {
        HeaderValue::from_str(&csp(&nonce(), &origins))
            .map_err(|_| format!("a storage origin can't go in a header: {origins:?}"))?;
        let index = files.0("index.html").map(|f| split(&f.bytes));
        Ok(Self {
            files,
            origins,
            index,
        })
    }
}

#[cfg(test)]
impl AdminState {
    /// No admin files and no storage origins, for tests that don't serve the admin.
    pub fn unbuilt() -> Arc<Self> {
        Arc::new(Self::new(AdminFiles(|_| None), BTreeSet::new()).unwrap())
    }
}

/// The split `index.html`: read now when `from_disk` (debug, where the files come from
/// disk, so a rebuilt admin shows up), else the copy split at startup.
fn index_parts(state: &AdminState, from_disk: bool) -> Option<Cow<'_, [Vec<u8>]>> {
    if from_disk {
        state.files.0("index.html").map(|f| Cow::Owned(split(&f.bytes)))
    } else {
        state.index.as_deref().map(Cow::Borrowed)
    }
}

/// D4's policy for every admin response, `nonce` allowing the page's own scripts.
pub(crate) fn csp(nonce: &str, media: &BTreeSet<String>) -> String {
    let media: String = media.iter().map(|o| format!(" {o}")).collect();
    format!(
        "default-src 'none'; script-src 'self' 'nonce-{nonce}'; style-src 'self'; \
         style-src-attr 'unsafe-inline'; img-src 'self' data: blob:{media}; \
         media-src 'self' blob:{media}; font-src 'self'; connect-src 'self'; \
         manifest-src 'self'; form-action 'self'; frame-src 'none'; frame-ancestors 'none'; \
         base-uri 'none'; object-src 'none'"
    )
}

/// 16 random bytes, as session tokens are made, in standard base64.
fn nonce() -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(rand::random::<[u8; 16]>())
}

/// `index` cut just after each `<script`, so rejoining with a nonce attribute tags them all.
fn split(index: &[u8]) -> Vec<Vec<u8>> {
    const TAG: &[u8] = b"<script";
    let mut parts = Vec::new();
    let mut start = 0;
    while let Some(at) = index[start..].windows(TAG.len()).position(|w| w == TAG) {
        parts.push(index[start..start + at + TAG.len()].to_vec());
        start += at + TAG.len();
    }
    parts.push(index[start..].to_vec());
    parts
}

/// The split page rejoined with every `<script` as `<script nonce="{nonce}"`.
fn with_nonce(parts: &[Vec<u8>], nonce: &str) -> Vec<u8> {
    parts.join(format!(" nonce=\"{nonce}\"").as_bytes())
}

const PLACEHOLDER: &str = "The admin isn't in this build. Run npm --prefix admin ci && npm \
                           --prefix admin run build, then build tachyon again.";

/// The admin app's routes, each with its row in the route table.
pub(crate) fn file_routes() -> (Router<AppState>, Vec<RouteInfo>) {
    let to_admin = || async { Redirect::temporary("/admin/") };
    let public = Info::outside(Who::Public);
    Routes::new()
        .add(Method::GET, "/", to_admin, public)
        .add(Method::GET, "/admin", to_admin, public)
        .add(Method::GET, "/admin/", serve, public)
        .add(Method::GET, "/admin/{*path}", serve, public)
        .finish()
}

/// Outside the session layer: a broken cookie never turns one of these into a 401.
pub(crate) fn routes(admin: Arc<AdminState>) -> Router<AppState> {
    file_routes()
        .0
        .method_not_allowed_fallback(|| async { ApiError::MethodNotAllowed })
        .layer(axum::middleware::map_response_with_state(admin, headers))
}

/// D4's headers, on every admin response. A response with its own policy keeps it.
async fn headers(State(admin): State<Arc<AdminState>>, mut res: Response) -> Response {
    if !res.headers().contains_key(header::CONTENT_SECURITY_POLICY) {
        // `AdminState::new` checked the origins, so this fails only closed.
        let Ok(policy) = HeaderValue::from_str(&csp(&nonce(), &admin.origins)) else {
            return ApiError::Internal("the admin's policy isn't a header".into()).into_response();
        };
        res.headers_mut()
            .insert(header::CONTENT_SECURITY_POLICY, policy);
    }
    let h = res.headers_mut();
    h.insert(
        "cross-origin-opener-policy",
        HeaderValue::from_static("same-origin-allow-popups"),
    );
    h.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        "permissions-policy",
        HeaderValue::from_static("camera=(), microphone=(), geolocation=(), payment=(), usb=()"),
    );
    res
}

async fn serve(State(state): State<AppState>, uri: Uri, headers: HeaderMap) -> Response {
    let files = state.admin.files.0;
    let Some(index) = index_parts(&state.admin, cfg!(debug_assertions)) else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [
                (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
                (
                    header::CONTENT_SECURITY_POLICY,
                    "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'",
                ),
            ],
            PLACEHOLDER,
        )
            .into_response();
    };
    // The raw path, decoded once here, so `%2e%2e` is caught like `..`.
    let raw = uri.path().strip_prefix("/admin/").unwrap_or_default();
    if raw.is_empty() {
        return page(&index, &state.admin.origins);
    }
    let Some(path) = safe_path(raw) else {
        return ApiError::NotFound.into_response();
    };
    // A sibling is only ever served as its original's encoding.
    let sibling = path.ends_with(".br") || path.ends_with(".gz");
    match files(&path).filter(|_| !sibling && path != "index.html") {
        Some(file) => asset(files, &path, file, &headers),
        None if path.starts_with("_app/") => ApiError::NotFound.into_response(),
        None => page(&index, &state.admin.origins),
    }
}

/// `index.html`, for `/admin/` and every path the app routes itself. Never precompressed,
/// and never stored, since each copy carries its own nonce.
fn page(index: &[Vec<u8>], media: &BTreeSet<String>) -> Response {
    let nonce = nonce();
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8".to_owned()),
            (header::CACHE_CONTROL, "no-store".to_owned()),
            (header::CONTENT_SECURITY_POLICY, csp(&nonce, media)),
        ],
        with_nonce(index, &nonce),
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

    const INDEX: &[u8] = b"<!doctype html><script>boot()</script><script src=\"a.js\"></script>";

    fn fixture(path: &str) -> Option<AdminFile> {
        (path == "index.html").then(|| AdminFile {
            bytes: Cow::Borrowed(INDEX),
            etag: "\"i\"".into(),
        })
    }

    #[test]
    fn release_serves_the_startup_split_and_debug_reads_it_again() {
        let built = AdminState::new(AdminFiles(fixture), BTreeSet::new()).unwrap();
        assert_eq!(built.index, Some(split(INDEX)));
        for from_disk in [false, true] {
            assert_eq!(
                index_parts(&built, from_disk).as_deref(),
                Some(&split(INDEX)[..]),
                "{from_disk}"
            );
        }
        let unbuilt = AdminState::new(AdminFiles(|_| None), BTreeSet::new()).unwrap();
        assert_eq!(unbuilt.index, None);
        for from_disk in [false, true] {
            assert!(index_parts(&unbuilt, from_disk).is_none(), "{from_disk}");
        }
    }

    #[test]
    fn an_origin_that_cant_be_a_header_stops_startup() {
        let bad = BTreeSet::from(["https://a\nb".to_owned()]);
        assert!(AdminState::new(AdminFiles(fixture), bad).is_err());
    }

    /// The split tags any `<script` byte run, so the real build must hold only whole tags.
    #[test]
    fn the_built_index_has_only_whole_script_tags() {
        if !tachyon_admin::built() {
            return;
        }
        let index = AdminFiles::default().0("index.html").unwrap();
        let page = std::str::from_utf8(&index.bytes).unwrap();
        let opens: Vec<_> = page.match_indices("<script").collect();
        assert_eq!(opens.len(), page.matches("</script>").count());
        for (at, tag) in opens {
            let next = page[at + tag.len()..].chars().next();
            assert!(
                next.is_some_and(|c| c == '>' || c.is_ascii_whitespace()),
                "{next:?} after <script"
            );
        }
    }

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
    fn every_script_tag_gets_the_nonce() {
        let tag = |page: &str| String::from_utf8(with_nonce(&split(page.as_bytes()), "n")).unwrap();
        assert_eq!(tag("<p>no scripts</p>"), "<p>no scripts</p>");
        assert_eq!(tag(""), "");
        assert_eq!(
            tag("<script><script>x</script>"),
            "<script nonce=\"n\"><script nonce=\"n\">x</script>"
        );
        assert_eq!(tag("a<script"), "a<script nonce=\"n\"");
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
