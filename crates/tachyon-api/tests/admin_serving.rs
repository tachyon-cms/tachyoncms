//! `/admin`: the redirects, the app's files, its fallback, cache classes and encodings.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use sqlx::PgPool;
use tachyon_api::{AdminFile, AdminFiles, Options, UploadsConfig};
use tachyon_media::storage::{Adapter, Storage, StorageConfig, Storages};
use tower::ServiceExt;

const INDEX: &[u8] = b"<!doctype html><script>boot()</script><script type=\"module\" src=\"/admin/_app/immutable/a.js\"></script>";

fn fixture(path: &str) -> Option<AdminFile> {
    let (bytes, etag): (&'static [u8], &str) = match path {
        "index.html" => (INDEX, "\"index\""),
        "_app/immutable/a.js" => (b"console.log(1)", "\"a\""),
        "_app/immutable/a.js.br" => (b"BROTLI", "\"a-br\""),
        "_app/immutable/a.js.gz" => (b"GZIP", "\"a-gz\""),
        "favicon.ico" => (b"ICO", "\"ico\""),
        "robots.txt" => (b"User-agent: *\n", "\"robots\""),
        _ => return None,
    };
    Some(AdminFile {
        bytes: Cow::Borrowed(bytes),
        etag: etag.to_owned(),
    })
}

/// `fixture`, but a refused path reaching it panics, which answers 500, not 404.
fn guarded(path: &str) -> Option<AdminFile> {
    assert!(
        !path.split('/').any(|s| s == "..")
            && !path.starts_with('/')
            && !path.contains("//")
            && !path.contains(['\\', '\0']),
        "looked up {path:?}"
    );
    fixture(path)
}

fn unbuilt(_: &str) -> Option<AdminFile> {
    None
}

async fn app_with(pool: PgPool, files: fn(&str) -> Option<AdminFile>) -> Router {
    let options = Options {
        admin: AdminFiles(files),
        ..Options::default()
    };
    tachyon_api::router_with(pool, options).await.unwrap()
}

async fn app(pool: PgPool) -> Router {
    app_with(pool, fixture).await
}

struct Res {
    status: StatusCode,
    headers: HeaderMap,
    body: Bytes,
}

async fn get(app: &Router, uri: &str, headers: &[(&str, &str)]) -> Res {
    request(app, "GET", uri, headers).await
}

async fn request(app: &Router, method: &str, uri: &str, headers: &[(&str, &str)]) -> Res {
    let mut req = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    let res = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = res.into_body().collect().await.unwrap().to_bytes();
    Res {
        status,
        headers,
        body,
    }
}

fn header<'a>(res: &'a Res, name: &str) -> &'a str {
    res.headers.get(name).map_or("", |v| v.to_str().unwrap())
}

fn assert_problem_404(res: &Res) {
    assert_eq!(res.status, 404);
    assert_eq!(header(res, "content-type"), "application/problem+json");
    let json: serde_json::Value = serde_json::from_slice(&res.body).unwrap();
    assert_eq!(json["status"], 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn root_and_bare_admin_redirect_307(pool: PgPool) {
    let app = app(pool).await;
    for uri in ["/", "/admin"] {
        let res = get(&app, uri, &[]).await;
        assert_eq!(res.status, 307, "{uri}");
        assert_eq!(header(&res, "location"), "/admin/", "{uri}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_deep_link_gets_index_html_200(pool: PgPool) {
    let app = app(pool).await;
    for uri in [
        "/admin/",
        "/admin/collections/posts/0193",
        "/admin/collections/posts/",
    ] {
        let res = get(&app, uri, &[("accept-encoding", "br, gzip")]).await;
        assert_eq!(res.status, 200, "{uri}");
        assert_eq!(header(&res, "content-type"), "text/html; charset=utf-8");
        assert_eq!(header(&res, "cache-control"), "no-store");
        assert_eq!(header(&res, "content-encoding"), "");
        let nonce = nonce_of(&res);
        let body = std::str::from_utf8(&res.body).unwrap();
        assert_eq!(
            body.replace(&format!(" nonce=\"{nonce}\""), ""),
            std::str::from_utf8(INDEX).unwrap()
        );
        // The security headers still apply.
        assert_eq!(header(&res, "x-content-type-options"), "nosniff");
        assert!(!header(&res, "x-request-id").is_empty());
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_missing_chunk_is_a_404_not_html(pool: PgPool) {
    let app = app(pool).await;
    assert_problem_404(&get(&app, "/admin/_app/immutable/gone.js", &[]).await);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn dot_dot_backslash_and_nul_are_404_raw_and_encoded(pool: PgPool) {
    let app = app_with(pool, guarded).await;
    for uri in [
        "/admin/../x",
        "/admin/a/../../x",
        "/admin/%2e%2e/x",
        "/admin/%2E%2E",
        "/admin/a%5cb",
        "/admin/a\\b",
        "/admin/a%00",
        "/admin/%ff",
        "/admin//etc/passwd",
        "/admin/%2fetc/passwd",
        "/admin//_app/immutable/gone.js",
        "/admin/a//b",
    ] {
        assert_problem_404(&get(&app, uri, &[]).await);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn immutable_assets_cache_for_a_year(pool: PgPool) {
    let app = app(pool).await;
    let res = get(&app, "/admin/_app/immutable/a.js", &[]).await;
    assert_eq!(res.status, 200);
    assert_eq!(
        header(&res, "content-type"),
        "text/javascript; charset=utf-8"
    );
    assert_eq!(
        header(&res, "cache-control"),
        "public, max-age=31536000, immutable"
    );
    assert_eq!(res.body, &b"console.log(1)"[..]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn other_files_revalidate_with_an_etag(pool: PgPool) {
    let app = app(pool).await;
    let res = get(&app, "/admin/robots.txt", &[]).await;
    assert_eq!(res.status, 200);
    assert_eq!(header(&res, "content-type"), "text/plain; charset=utf-8");
    assert_eq!(header(&res, "cache-control"), "no-cache");
    assert_eq!(header(&res, "etag"), "\"robots\"");

    for tag in ["\"robots\"", "W/\"robots\"", "\"x\", \"robots\"", "*"] {
        let again = get(&app, "/admin/robots.txt", &[("if-none-match", tag)]).await;
        assert_eq!(again.status, 304, "{tag}");
        assert!(again.body.is_empty());
        assert_eq!(header(&again, "etag"), "\"robots\"");
    }
    let changed = get(&app, "/admin/robots.txt", &[("if-none-match", "\"old\"")]).await;
    assert_eq!(changed.status, 200);

    let icon = get(&app, "/admin/favicon.ico", &[]).await;
    assert_eq!(header(&icon, "content-type"), "image/x-icon");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn br_then_gzip_by_accept_encoding(pool: PgPool) {
    let app = app(pool).await;
    for (accept, encoding, body) in [
        (Some("br, gzip"), "br", &b"BROTLI"[..]),
        (Some("gzip, deflate, br;q=0"), "gzip", b"GZIP"),
        (Some("gzip"), "gzip", b"GZIP"),
        (Some("identity"), "", b"console.log(1)"),
        (None, "", b"console.log(1)"),
    ] {
        let headers: Vec<_> = accept.map(|a| ("accept-encoding", a)).into_iter().collect();
        let res = get(&app, "/admin/_app/immutable/a.js", &headers).await;
        assert_eq!(res.status, 200, "{accept:?}");
        assert_eq!(header(&res, "content-encoding"), encoding, "{accept:?}");
        assert_eq!(header(&res, "vary"), "accept-encoding", "{accept:?}");
        assert_eq!(
            header(&res, "content-type"),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(res.body, body, "{accept:?}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn siblings_arent_served_by_name(pool: PgPool) {
    let app = app(pool).await;
    for uri in [
        "/admin/_app/immutable/a.js.br",
        "/admin/_app/immutable/a.js.gz",
    ] {
        assert_problem_404(&get(&app, uri, &[]).await);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn head_works_like_get_without_a_body(pool: PgPool) {
    let app = app(pool).await;
    for uri in ["/admin/robots.txt", "/admin/collections"] {
        let got = get(&app, uri, &[]).await;
        let head = request(&app, "HEAD", uri, &[]).await;
        assert_eq!(head.status, 200, "{uri}");
        assert!(head.body.is_empty(), "{uri}");
        for name in ["content-type", "cache-control", "etag"] {
            assert_eq!(header(&head, name), header(&got, name), "{uri} {name}");
        }
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_unbuilt_admin_answers_the_placeholder_503(pool: PgPool) {
    let app = app_with(pool, unbuilt).await;
    for uri in [
        "/admin/",
        "/admin/collections",
        "/admin/_app/immutable/a.js",
    ] {
        let res = get(&app, uri, &[]).await;
        assert_eq!(res.status, 503, "{uri}");
        assert_eq!(header(&res, "content-type"), "text/plain; charset=utf-8");
        assert_eq!(header(&res, "cache-control"), "no-store");
        assert_eq!(
            res.body,
            "The admin isn't in this build. Run npm --prefix admin ci && npm --prefix admin \
             run build, then build tachyon again."
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_garbage_session_cookie_still_gets_the_file(pool: PgPool) {
    let app = app(pool).await;
    let cookie = [("cookie", "__Host-tachyon_session=garbage")];
    for uri in ["/admin/", "/admin/robots.txt"] {
        assert_eq!(get(&app, uri, &cookie).await.status, 200, "{uri}");
    }
    // The API still checks it.
    assert_eq!(get(&app, "/api/auth/me", &cookie).await.status, 401);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_post_to_the_admin_is_405(pool: PgPool) {
    let app = app(pool).await;
    for uri in ["/", "/admin/"] {
        let res = request(&app, "POST", uri, &[]).await;
        assert_eq!(res.status, 405, "{uri}");
        assert_eq!(header(&res, "content-type"), "application/problem+json");
    }
}

fn csp(res: &Res) -> &str {
    header(res, "content-security-policy")
}

/// The policy's `name` directive, its values space-joined.
fn directive<'a>(res: &'a Res, name: &str) -> &'a str {
    csp(res)
        .split("; ")
        .find_map(|d| d.strip_prefix(name)?.strip_prefix(' '))
        .unwrap_or_else(|| panic!("no {name} in {}", csp(res)))
}

fn nonce_of(res: &Res) -> &str {
    directive(res, "script-src")
        .strip_prefix("'self' 'nonce-")
        .and_then(|n| n.strip_suffix('\''))
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_nonce_differs_per_response_and_matches_every_script(pool: PgPool) {
    let app = app(pool).await;
    let mut nonces = Vec::new();
    for _ in 0..2 {
        let res = get(&app, "/admin/", &[]).await;
        let nonce = nonce_of(&res).to_owned();
        let body = std::str::from_utf8(&res.body).unwrap();
        assert_eq!(body.matches("<script").count(), 2);
        assert_eq!(
            body.matches(&format!("<script nonce=\"{nonce}\"")).count(),
            2
        );
        nonces.push(nonce);
    }
    assert_ne!(nonces[0], nonces[1]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn styles_are_self_with_attributes_allowed(pool: PgPool) {
    let app = app(pool).await;
    let res = get(&app, "/admin/", &[]).await;
    assert!(
        csp(&res).contains("style-src 'self'; style-src-attr 'unsafe-inline'"),
        "{}",
        csp(&res)
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn media_origins_are_exactly_the_storages(pool: PgPool) {
    let root = tempfile::tempdir().unwrap();
    let mut local = StorageConfig::local(root.path());
    local.public_url = Some("https://files.example.com/media/".parse().unwrap());
    let s3 = StorageConfig {
        adapter: Adapter::S3 {
            bucket: "b".into(),
            endpoint: None,
            region: Some("eu-west-2".into()),
        },
        ..StorageConfig::local("unused")
    };
    // Throwaway keys: nothing here reaches the network.
    let keys = |var: &str| {
        let var = var.to_ascii_lowercase();
        Ok(
            (var.ends_with("access_key_id") || var.ends_with("secret_access_key"))
                .then(|| "fake".to_owned()),
        )
    };
    let storages = Storages(HashMap::from([
        (
            "default".to_owned(),
            Arc::new(Storage::open("default", &local).unwrap()),
        ),
        (
            "s3".to_owned(),
            Arc::new(Storage::open_with("s3", &s3, keys).unwrap()),
        ),
    ]));
    let options = Options {
        admin: AdminFiles(fixture),
        uploads: UploadsConfig {
            storages: Arc::new(storages),
            ..UploadsConfig::default()
        },
        ..Options::default()
    };
    let app = tachyon_api::router_with(pool, options).await.unwrap();
    let res = get(&app, "/admin/", &[]).await;
    let origins = "https://b.s3.eu-west-2.amazonaws.com https://files.example.com \
                   https://s3.eu-west-2.amazonaws.com";
    assert_eq!(
        directive(&res, "img-src"),
        format!("'self' data: blob: {origins}")
    );
    assert_eq!(
        directive(&res, "media-src"),
        format!("'self' blob: {origins}")
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn coop_allows_popups_and_is_never_same_origin(pool: PgPool) {
    let app = app(pool).await;
    for (method, uri) in [
        ("GET", "/admin/"),
        ("GET", "/admin/robots.txt"),
        ("GET", "/admin/_app/immutable/gone.js"),
        ("GET", "/"),
        ("POST", "/admin/"),
    ] {
        let res = request(&app, method, uri, &[]).await;
        // Live preview's opener has to survive the hop to the site (D7.5).
        assert_eq!(
            header(&res, "cross-origin-opener-policy"),
            "same-origin-allow-popups",
            "{uri}"
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn corp_permissions_and_frame_headers(pool: PgPool) {
    let app = app(pool.clone()).await;
    for (method, uri) in [
        ("GET", "/admin/"),
        ("GET", "/admin/collections"),
        ("GET", "/admin/robots.txt"),
        ("GET", "/admin/_app/immutable/a.js"),
        ("GET", "/admin/_app/immutable/gone.js"),
        ("GET", "/"),
        ("POST", "/admin/"),
    ] {
        let res = request(&app, method, uri, &[]).await;
        assert_eq!(
            header(&res, "cross-origin-resource-policy"),
            "same-origin",
            "{uri}"
        );
        assert_eq!(
            header(&res, "permissions-policy"),
            "camera=(), microphone=(), geolocation=(), payment=(), usb=()",
            "{uri}"
        );
        assert_eq!(header(&res, "x-frame-options"), "DENY", "{uri}");
        assert_eq!(directive(&res, "frame-ancestors"), "'none'", "{uri}");
        assert_eq!(directive(&res, "default-src"), "'none'", "{uri}");
    }
    let unbuilt = app_with(pool, unbuilt).await;
    let res = get(&unbuilt, "/admin/", &[]).await;
    assert_eq!(
        csp(&res),
        "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'"
    );
    assert_eq!(header(&res, "cross-origin-resource-policy"), "same-origin");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn api_responses_carry_no_csp(pool: PgPool) {
    let app = app(pool).await;
    let res = get(&app, "/api/access", &[]).await;
    assert_eq!(res.status, 200);
    assert_eq!(csp(&res), "");
    assert_eq!(header(&res, "cross-origin-opener-policy"), "");
}

/// Why `policy` would let a script run that isn't the page's own, if it would: its script
/// sources (`script-src`, or `default-src` without one, and the `-elem` and `-attr` forms) may
/// be only `'self'`, a nonce, `'none'`, and `'strict-dynamic'` beside a nonce.
fn loose_script_sources(policy: &str) -> Vec<String> {
    let directives: Vec<(&str, Vec<&str>)> = policy
        .split(';')
        .filter_map(|d| {
            let mut words = d.split_ascii_whitespace();
            Some((words.next()?, words.collect()))
        })
        .collect();
    let sources = |name: &str| {
        directives
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
    };
    let fallback = sources("script-src").or_else(|| sources("default-src"));
    let mut loose = Vec::new();
    if fallback.is_none()
        && !directives
            .iter()
            .any(|(n, v)| *n == "sandbox" && !v.contains(&"allow-scripts"))
    {
        loose.push(format!("no script-src or default-src in {policy:?}"));
    }
    for (name, values) in [
        fallback,
        sources("script-src-elem"),
        sources("script-src-attr"),
    ]
    .into_iter()
    .flatten()
    {
        let nonce = values
            .iter()
            .any(|v| v.starts_with("'nonce-") && v.ends_with('\''));
        for v in values {
            let lower = v.to_ascii_lowercase();
            let ok = match lower.as_str() {
                "'self'" | "'none'" => true,
                "'strict-dynamic'" => nonce,
                _ => lower.starts_with("'nonce-") && lower.ends_with('\'') && lower.len() > 9,
            };
            if !ok {
                loose.push(format!("{name} {v}"));
            }
        }
    }
    loose
}

#[test]
fn the_script_rule_catches_each_loose_source() {
    for policy in [
        "script-src 'self' 'unsafe-inline'",
        "script-src 'self' 'unsafe-eval'",
        "script-src 'self' 'wasm-unsafe-eval'",
        "script-src 'self' 'unsafe-hashes'",
        "script-src 'self' 'strict-dynamic'",
        "script-src 'self' *",
        "script-src 'self' data:",
        "script-src 'self' blob:",
        "script-src 'self' https:",
        "script-src https://cdn.example.com",
        "default-src 'self' 'unsafe-inline'",
        "default-src 'none'; script-src-attr 'unsafe-inline'",
        "default-src 'none'; script-src-elem data:",
        "style-src 'self'",
        "sandbox allow-scripts",
    ] {
        assert!(!loose_script_sources(policy).is_empty(), "{policy}");
    }
    for policy in [
        "script-src 'self' 'nonce-abc123'",
        "script-src 'nonce-abc123' 'strict-dynamic'",
        "default-src 'none'; style-src 'unsafe-inline'",
        "sandbox",
    ] {
        assert_eq!(
            loose_script_sources(policy),
            Vec::<String>::new(),
            "{policy}"
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn no_admin_response_lets_an_inline_or_foreign_script_run(pool: PgPool) {
    let app = app(pool.clone()).await;
    let unbuilt = app_with(pool, unbuilt).await;
    for (app, method, uri) in [
        (&app, "GET", "/admin/"),
        (&app, "GET", "/admin/collections/posts/1/"),
        (&app, "GET", "/admin/robots.txt"),
        (&app, "GET", "/admin/favicon.ico"),
        (&app, "GET", "/admin/_app/immutable/a.js"),
        (&app, "GET", "/admin/_app/immutable/gone.js"),
        (&app, "GET", "/admin/%2e%2e/secret"),
        (&app, "GET", "/admin"),
        (&app, "GET", "/"),
        (&app, "POST", "/admin/"),
        (&unbuilt, "GET", "/admin/"),
    ] {
        let res = request(app, method, uri, &[]).await;
        let policy = csp(&res);
        assert!(!policy.is_empty(), "{method} {uri}: no policy");
        assert_eq!(
            loose_script_sources(policy),
            Vec::<String>::new(),
            "{method} {uri}: {policy}"
        );
        assert_eq!(
            header(&res, "content-security-policy-report-only"),
            "",
            "{method} {uri}"
        );
    }
}
