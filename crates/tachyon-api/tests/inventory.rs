//! The route table against the live router and the source, and `security/routes.md`
//! against the table.

mod common;

use std::collections::HashMap;
use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode};
use http_body_util::BodyExt;
use object_store::local::LocalFileSystem;
use object_store::signer::Signer;
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::UploadsConfig;
use tachyon_api::{
    JobsConfig, LimitRule, LimitsConfig, LivePreviewConfig, Need, Options, RouteInfo, Who,
    parse_rate, route_table,
};
use tachyon_db::jobs::{self, NewJob};
use tachyon_media::storage::{Storage, StorageConfig, Storages};
use tower::ServiceExt;

const ID: &str = "0190f5d2-0000-7000-8000-000000000001";

const REGENERATE: &str = "TACHYON_WRITE_INVENTORY=1 SQLX_OFFLINE=true cargo test -p tachyon-api --test inventory security_routes_md_matches_the_table";

/// `path` with each parameter filled with a value the router matches.
fn concrete(path: &str) -> String {
    path.replace("{collection}", "posts")
        .replace("{slug}", "posts")
        .replace("{filename}", "a.png")
        .replace("{*path}", "x")
        .replace("{id}", ID)
        .replace("{vid}", ID)
        .replace("{share}", ID)
}

/// A request from one address, as the server sees a socket's peer.
fn request(method: Method, uri: &str, body: Option<&str>) -> Request<Body> {
    let peer = SocketAddr::new("203.0.113.9".parse().unwrap(), 40_000);
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .extension(axum::extract::ConnectInfo(peer));
    if body.is_some() {
        req = req.header("content-type", "application/json");
    }
    req.body(body.map_or_else(Body::empty, |b| Body::from(b.to_owned())))
        .unwrap()
}

async fn call(app: &Router, req: Request<Body>) -> Response<Body> {
    app.clone().oneshot(req).await.unwrap()
}

fn is_write(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

/// Every row is matched by the live router at its path and method, and its limit column
/// is the rule of the router it sits in: `None` exactly when it's outside the session
/// layer (`routes::tag` never sees it), and behind it, the rule `limits::guard` applies.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn every_route_answers_as_routed(pool: PgPool) {
    let app = tachyon_api::router_with(pool, Options::default())
        .await
        .unwrap();
    let table = route_table();
    let mut seen = BTreeSet::new();
    for row in &table {
        assert!(
            seen.insert((row.method.to_string(), row.path)),
            "{} {} is in the table twice",
            row.method,
            row.path
        );
        assert_ne!(row.who, Who::Host, "{} {} is served", row.method, row.path);
        let uri = concrete(row.path);
        let res = call(&app, request(row.method.clone(), &uri, row.sample.body)).await;
        let what = format!("{} {} ({uri}): {}", row.method, row.path, res.status());
        let tagged = res.extensions().get::<RouteInfo>();
        if row.limit == LimitRule::None {
            assert_eq!(tagged, None, "{what}: behind the session layer");
            assert!(
                !matches!(
                    res.status(),
                    StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
                ),
                "{what}"
            );
            continue;
        }
        // Tagged only when the router matched this path and method to this row.
        assert_eq!(tagged, Some(row), "{what}");
        let rules: &[LimitRule] = if is_write(&row.method) && row.path.starts_with("/api/") {
            &[LimitRule::AnonymousWrites, LimitRule::Exempt]
        } else {
            &[LimitRule::CredentialOnly]
        };
        assert!(rules.contains(&row.limit), "{what}: {:?}", row.limit);
    }
    // `Routes::service` mounts the probes for the methods it records only.
    for path in ["/healthz", "/readyz"] {
        let res = call(&app, request(Method::POST, path, None)).await;
        assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED, "POST {path}");
    }
}

/// S6 as corrected on 12-26: the preview and live-preview routes are counted, so only
/// login, logout and setup are exempt. Proved on a router whose write limit is 1 a minute,
/// with a write that has no row still counted.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_exemptions_are_the_spec_list(pool: PgPool) {
    let exempt: BTreeSet<(String, &str)> = route_table()
        .into_iter()
        .filter(|r| r.limit == LimitRule::Exempt)
        .map(|r| (r.method.to_string(), r.path))
        .collect();
    let spec: BTreeSet<(String, &str)> = [
        ("POST", "/api/auth/login"),
        ("POST", "/api/auth/logout"),
        ("POST", "/api/setup"),
    ]
    .into_iter()
    .map(|(m, p)| (m.to_owned(), p))
    .collect();
    assert_eq!(exempt, spec);

    let options = Options {
        limits: LimitsConfig {
            anonymous_writes: parse_rate("1/min").unwrap(),
            ..LimitsConfig::default()
        },
        ..Options::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    for (method, path) in &spec {
        let row = route_table()
            .into_iter()
            .find(|r| r.method == method.as_str() && r.path == *path)
            .unwrap();
        for _ in 0..3 {
            let req = request(Method::POST, path, row.sample.body);
            let res = call(&app, req).await;
            assert_ne!(res.status(), StatusCode::TOO_MANY_REQUESTS, "{path}");
        }
    }
    let counted: i64 =
        sqlx::query_scalar("SELECT count(*) FROM rate_counts WHERE rule = 'anonymous_writes'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(counted, 0);
    // A write the route doesn't answer has no row, so no exemption: it's counted.
    let put = || request(Method::PUT, "/api/auth/login", Some("{}"));
    assert_eq!(call(&app, put()).await.status(), 405);
    assert_eq!(call(&app, put()).await.status(), 429);
}

/// The source text of the crates that build the served router, `tachyon-api` and the
/// `tachyon` binary, by path from `crates/`, with each inline `#[cfg(test)] mod … { … }` cut
/// off (they sit at the end of their files).
fn sources() -> Vec<(String, String)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for krate in ["tachyon-api", "tachyon"] {
        walk(&crates.join(krate).join("src"), &mut files);
    }
    files.sort();
    files
        .into_iter()
        .map(|path| {
            let text = std::fs::read_to_string(&path).unwrap();
            let lines: Vec<&str> = text.lines().collect();
            let end = (1..lines.len())
                .find(|&i| {
                    lines[i - 1].trim() == "#[cfg(test)]"
                        && lines[i].starts_with("mod ")
                        && lines[i].trim_end().ends_with('{')
                })
                .map_or(lines.len(), |i| i - 1);
            let rel = path
                .strip_prefix(&crates)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            (rel, lines[..end].join("\n"))
        })
        .collect()
}

/// The calls that add a route or a handler to an axum router, as methods or, like
/// `Router::route(r, …)`, as paths.
const ROUTER_CALLS: [&str; 14] = [
    ".route(",
    ".route_service(",
    ".nest(",
    ".nest_service(",
    ".merge(",
    ".fallback(",
    ".fallback_service(",
    "::route(",
    "::route_service(",
    "::nest(",
    "::nest_service(",
    "::merge(",
    "::fallback(",
    "::fallback_service(",
];

/// The name of the function `line` declares, if it declares one.
fn declared_fn(line: &str) -> Option<&str> {
    let mut words = line.split_whitespace();
    while let Some(word) = words.next() {
        if word == "fn" {
            let name = words.next()?;
            return name.split(['(', '<']).next();
        }
    }
    None
}

/// Each (file, enclosing function, call) in `text` that adds to a router.
fn router_calls(file: &str, text: &str) -> Vec<(String, String, &'static str)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    for (n, line) in lines.iter().enumerate() {
        if line.trim_start().starts_with("//") {
            continue;
        }
        for call in ROUTER_CALLS {
            for _ in line.matches(call) {
                let function = lines[..=n]
                    .iter()
                    .rev()
                    .find_map(|l| declared_fn(l))
                    .unwrap_or("(top level)");
                found.push((file.to_owned(), function.to_owned(), call));
            }
        }
    }
    found
}

/// Every router call allowed outside a test: (file, function, call, how many, why it adds no
/// route without a row).
const ALLOWED: &[(&str, &str, &str, usize, &str)] = &[
    (
        "tachyon-api/src/routes.rs",
        "add",
        ".route(",
        1,
        "the builder: records the row it routes",
    ),
    (
        "tachyon-api/src/routes.rs",
        "service",
        ".route(",
        1,
        "the builder: mounts a service for the methods it records",
    ),
    (
        "tachyon-api/src/routes.rs",
        "merge",
        ".merge(",
        1,
        "the builder: merges a router with its rows",
    ),
    (
        "tachyon-api/src/lib.rs",
        "api_routes",
        ".merge(",
        1,
        "`Routes::merge` of `auth::routes`, built by `Routes`",
    ),
    (
        "tachyon-api/src/lib.rs",
        "router_with",
        ".merge(",
        2,
        "`admin::routes` (rows from `admin::file_routes`) and `routes::probe_routes`, both built by `Routes`",
    ),
    (
        "tachyon-api/src/lib.rs",
        "layers",
        ".fallback(",
        1,
        "the 404 for an unmatched path, not a route",
    ),
    (
        "tachyon-api/src/health.rs",
        "router",
        ".route(",
        2,
        "the probes' own router, mounted whole by `routes::probe_routes` at the same two paths",
    ),
    (
        "tachyon-api/src/startup.rs",
        "router",
        ".fallback(",
        1,
        "the startup router's 503, which serves only while migrating (named in routes.md)",
    ),
    (
        "tachyon-api/src/startup.rs",
        "router",
        ".fallback_service(",
        1,
        "the startup router, which hands over to the built app once ready",
    ),
    (
        "tachyon/src/config.rs",
        "load",
        ".merge(",
        3,
        "figment's config layers, not a router",
    ),
    (
        "tachyon/src/content/uploads.rs",
        "send",
        "::route(",
        2,
        "the content client's `push::route`, which names an API path to call, not a router",
    ),
];

/// A route added anywhere but through `routes::Routes` would have no row: every router call
/// in the crate's source is one of `ALLOWED`, as many times as it says.
#[test]
fn every_route_is_added_through_the_builder() {
    let mut found: BTreeMap<(String, String, &str), usize> = BTreeMap::new();
    for (file, text) in sources() {
        for key in router_calls(&file, &text) {
            *found.entry(key).or_default() += 1;
        }
    }
    let allowed: BTreeMap<(String, String, &str), usize> = ALLOWED
        .iter()
        .map(|&(f, func, call, n, _)| ((f.to_owned(), func.to_owned(), call), n))
        .collect();
    let report = |m: &BTreeMap<(String, String, &str), usize>| {
        m.iter()
            .map(|((f, func, call), n)| format!("  {f}  {func}  {call}  x{n}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(
        found == allowed,
        "a router call outside `routes::Routes` adds a route the route table doesn't list. \
         Add the route with `Routes::add` or `Routes::service`, or, if it adds no route, \
         list it in ALLOWED with why.\nfound:\n{}\nallowed:\n{}",
        report(&found),
        report(&allowed)
    );
}

#[test]
fn the_router_call_scan_sees_what_it_should() {
    assert!(sources().iter().any(|(f, _)| f == "tachyon/src/main.rs"));
    assert_eq!(
        router_calls("f.rs", "fn c() {\n    Router::merge(r, x);\n}\n"),
        [("f.rs".into(), "c".into(), "::merge(")]
    );
    let text = "fn a() {\n    Router::new().route(\"/x\", get(h)).merge(b());\n}\n#[cfg(test)]\nfn b() {\n    // .route(\n    r.fallback(f)\n}\n";
    assert_eq!(
        router_calls("f.rs", text),
        [
            ("f.rs".into(), "a".into(), ".route("),
            ("f.rs".into(), "a".into(), ".merge("),
            ("f.rs".into(), "b".into(), ".fallback("),
        ]
    );
    assert!(
        sources()
            .iter()
            .any(|(f, t)| f == "tachyon-api/src/lib.rs" && !t.contains("mod tests {"))
    );
}

/// What a sample's needs made, for filling in its path and body.
#[derive(Default)]
struct Made {
    collection: Option<String>,
    global: Option<String>,
    document: Option<String>,
    version: Option<String>,
    trashed: Option<String>,
    filename: Option<String>,
    share: Option<String>,
    job: Option<String>,
    session: Option<String>,
    key: Option<String>,
    user: Option<String>,
    role: Option<String>,
}

impl Made {
    fn fill(&self, row_path: &str, text: &str) -> String {
        let get = |v: &Option<String>, what: &str| {
            v.clone()
                .unwrap_or_else(|| panic!("{row_path}: no need made a {what}"))
        };
        let mut out = text.to_owned();
        if out.contains("{collection}") {
            out = out.replace("{collection}", &get(&self.collection, "collection"));
        }
        if out.contains("{slug}") {
            let slug = if row_path.starts_with("/api/globals/") {
                get(&self.global, "global")
            } else if row_path.starts_with("/api/admin/roles/") {
                get(&self.role, "role")
            } else {
                get(&self.collection, "collection")
            };
            out = out.replace("{slug}", &slug);
        }
        if out.contains("{id}") {
            let id = [
                &self.trashed,
                &self.document,
                &self.job,
                &self.session,
                &self.key,
                &self.user,
            ]
            .into_iter()
            .find_map(Option::clone)
            .unwrap_or_else(|| panic!("{row_path}: no need made an id"));
            out = out.replace("{id}", &id);
        }
        for (param, v, what) in [
            ("{vid}", &self.version, "version"),
            ("{share}", &self.share, "share"),
            ("{filename}", &self.filename, "file"),
        ] {
            if out.contains(param) {
                out = out.replace(param, &get(v, what));
            }
        }
        let soon = (time::OffsetDateTime::now_utc() + time::Duration::days(1))
            .format(&time::format_description::well_known::Rfc3339)
            .unwrap();
        out.replace("{*path}", "x").replace("{soon}", &soon)
    }
}

/// The admin a sample test signs in as: the setup sample's account.
const EMAIL: &str = "ada@example.com";
const PASSWORD: &str = "correct horse battery";

struct Site {
    app: Router,
    pool: PgPool,
    /// The Admin's session cookie.
    admin: String,
}

impl Site {
    /// `method uri` with `body`, as `cookie` (anonymous for `None`): its status and JSON.
    async fn send(
        &self,
        method: &Method,
        uri: &str,
        body: Option<&str>,
        cookie: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut req = request(method.clone(), uri, body);
        if let Some(cookie) = cookie {
            let headers = req.headers_mut();
            headers.insert("cookie", cookie.parse().unwrap());
            headers.insert("origin", common::ORIGIN.parse().unwrap());
        }
        let res = call(&self.app, req).await;
        let status = res.status();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// As the Admin, expecting success: the JSON.
    async fn ok(&self, method: Method, uri: &str, body: Value) -> Value {
        let body = (!body.is_null()).then(|| body.to_string());
        let (status, json) = self
            .send(&method, uri, body.as_deref(), Some(&self.admin))
            .await;
        assert!(status.is_success(), "{method} {uri}: {status} {json}");
        json
    }

    async fn id(&self, method: Method, uri: &str, body: Value) -> String {
        let json = self.ok(method, uri, body).await;
        json["id"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| json["doc"]["id"].as_str().map(str::to_owned))
            .unwrap_or_else(|| panic!("{uri}: no id in {json}"))
    }

    /// A fresh session cookie for the Admin.
    async fn login(&self) -> String {
        let body = json!({"email": EMAIL, "password": PASSWORD}).to_string();
        let req = request(Method::POST, "/api/auth/login", Some(&body));
        let res = call(&self.app, req).await;
        assert_eq!(res.status(), 200);
        res.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    }

    async fn job(&self, kind: &str, state: &str) -> String {
        let job = NewJob {
            kind,
            document_id: None,
            collection_id: None,
            payload: json!({}),
            run_at: common::db_now(&self.pool).await + time::Duration::days(1),
            dedupe_key: None,
            created_by: None,
            key_id: None,
            max_attempts: None,
        };
        let id = jobs::enqueue(&mut self.pool.acquire().await.unwrap(), &job)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE jobs SET state = $2, attempts = max_attempts,
                 finished_at = CASE WHEN $2 = 'failed' THEN now() END
             WHERE id = $1",
        )
        .bind(id)
        .bind(state)
        .execute(&self.pool)
        .await
        .unwrap();
        id.to_string()
    }

    /// What `needs` asks for, made fresh for row `n`.
    async fn make(&self, n: usize, needs: &[Need]) -> Made {
        let has = |need| needs.contains(&need);
        let mut made = Made::default();
        let admin = has(Need::PreviewUrl).then(|| {
            json!({"preview": {"url": "/p/{id}", "shareUrl": "/p/{id}"},
                   "livePreview": {"url": "/p/{id}"}})
        });
        let title = json!([{"name": "title", "type": "text"}]);
        if has(Need::UploadCollection) || has(Need::File) {
            let slug = format!("u{n}");
            let upload = match has(Need::UploadCollection) {
                true => json!({"storage": "bucket"}),
                false => json!(true),
            };
            let schema = json!({"slug": slug, "upload": upload, "fields": []});
            self.ok(Method::POST, "/api/admin/collections", schema)
                .await;
            if has(Need::File) {
                let res = common::upload(
                    &self.signed_in(),
                    "POST",
                    &format!("/api/{slug}"),
                    Some(&common::png(2, 2)),
                    "cat.png",
                    None,
                )
                .await;
                assert!(res.status.is_success(), "upload: {}", res.json);
                made.filename = res.json["filename"].as_str().map(str::to_owned);
            }
            made.collection = Some(slug);
        }
        let global = has(Need::Global);
        let in_collection = [Need::Collection, Need::Document, Need::Trashed]
            .into_iter()
            .any(has)
            || (!global && (has(Need::Version) || has(Need::Share)));
        if in_collection {
            let slug = format!("c{n}");
            let mut schema = json!({"slug": slug, "versions": {"drafts": true}, "fields": title});
            if let Some(admin) = &admin {
                schema["admin"] = admin.clone();
            }
            self.ok(Method::POST, "/api/admin/collections", schema)
                .await;
            made.collection = Some(slug);
        }
        if global {
            let slug = format!("g{n}");
            let mut schema = json!({"slug": slug, "kind": "global",
                                    "versions": {"drafts": true}, "fields": title});
            if let Some(admin) = &admin {
                schema["admin"] = admin.clone();
            }
            self.ok(Method::POST, "/api/admin/collections", schema)
                .await;
            // Saved once: until then it has no document to read or share.
            let at = format!("/api/globals/{slug}");
            self.ok(Method::PATCH, &at, json!({"title": "hi"})).await;
            made.global = Some(slug);
        }
        let docs = made.collection.as_ref().map(|c| format!("/api/{c}"));
        if in_collection && (has(Need::Document) || has(Need::Version) || has(Need::Share)) {
            let docs = docs.as_ref().unwrap();
            let id = self.id(Method::POST, docs, json!({"title": "hi"})).await;
            made.document = Some(id);
        }
        if has(Need::Version) {
            let at = match (&made.global, &made.document) {
                (Some(g), _) => format!("/api/globals/{g}"),
                (None, Some(d)) => format!("{}/{d}", docs.as_ref().unwrap()),
                (None, None) => unreachable!(),
            };
            self.ok(Method::PATCH, &at, json!({"title": "edited"}))
                .await;
            let list = self
                .ok(Method::GET, &format!("{at}/versions"), Value::Null)
                .await;
            made.version = list["docs"][0]["id"].as_str().map(str::to_owned);
        }
        if has(Need::Published) {
            let at = match (&made.global, &made.document) {
                (Some(g), _) => format!("/api/globals/{g}/publish"),
                (None, Some(d)) => format!("{}/{d}/publish", docs.as_ref().unwrap()),
                (None, None) => unreachable!(),
            };
            self.ok(Method::POST, &at, Value::Null).await;
        }
        if has(Need::Trashed) {
            let docs = docs.as_ref().unwrap();
            let id = self.id(Method::POST, docs, json!({"title": "gone"})).await;
            let (status, json) = self
                .send(
                    &Method::DELETE,
                    &format!("{docs}/{id}"),
                    None,
                    Some(&self.admin),
                )
                .await;
            assert_eq!(status, 204, "{json}");
            made.trashed = Some(id);
        }
        if has(Need::Share) {
            let at = match (&made.global, &made.document) {
                (Some(g), _) => format!("/api/globals/{g}/share"),
                (None, Some(d)) => format!("{}/{d}/share", docs.as_ref().unwrap()),
                (None, None) => unreachable!(),
            };
            made.share = Some(self.id(Method::POST, &at, Value::Null).await);
        }
        if has(Need::FailedJob) {
            made.job = Some(self.job("hash_files", "failed").await);
        }
        if has(Need::QueuedJob) {
            made.job = Some(self.job("schema_preview", "queued").await);
        }
        if has(Need::Session) {
            self.login().await;
            let list = self
                .ok(Method::GET, "/api/auth/sessions", Value::Null)
                .await;
            made.session = list["docs"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["current"] == false)
                .and_then(|s| s["id"].as_str().map(str::to_owned));
        }
        if has(Need::Key) {
            let body = json!({"name": format!("k{n}"), "scopes": ["admin"]});
            made.key = Some(self.id(Method::POST, "/api/auth/keys", body).await);
        }
        if has(Need::User) {
            let body = json!({"email": format!("u{n}@example.com"), "name": "U",
                              "password": PASSWORD, "role": "editor"});
            made.user = Some(self.id(Method::POST, "/api/users", body).await);
        }
        if has(Need::Role) {
            let slug = format!("r{n}");
            let body = json!({"slug": slug, "name": "R",
                              "abilities": {"content": "read", "schemas": false, "users": false}});
            self.ok(Method::POST, "/api/admin/roles", body).await;
            made.role = Some(slug);
        }
        made
    }

    /// The app wrapped to send the Admin's cookie, for helpers that take a `Router`.
    fn signed_in(&self) -> Router {
        let cookie: axum::http::HeaderValue = self.admin.parse().unwrap();
        self.app.clone().layer(axum::middleware::map_request(
            move |mut req: Request<Body>| {
                let cookie = cookie.clone();
                async move {
                    req.headers_mut().insert("cookie", cookie);
                    req.headers_mut()
                        .insert("origin", common::ORIGIN.parse().unwrap());
                    req
                }
            },
        ))
    }
}

/// Signs nothing: enough for upload instructions to name a URL.
#[derive(Debug)]
struct FakeSigner;

#[async_trait::async_trait]
impl Signer for FakeSigner {
    async fn signed_url(
        &self,
        method: object_store::signer::Method,
        path: &object_store::path::Path,
        expires_in: std::time::Duration,
    ) -> object_store::Result<url::Url> {
        let options = object_store::signer::SignedUrlOptions::default();
        self.signed_url_opts(method, path, expires_in, &options)
            .await
    }

    async fn signed_url_opts(
        &self,
        _: object_store::signer::Method,
        path: &object_store::path::Path,
        _: std::time::Duration,
        _: &object_store::signer::SignedUrlOptions,
    ) -> object_store::Result<url::Url> {
        Ok(url::Url::parse("https://bucket.example/")
            .unwrap()
            .join(path.as_ref())
            .unwrap())
    }
}

/// Answers a sample may get besides success, each with why it's right.
const DOCUMENTED: &[(&str, &str, u16, &str)] = &[
    (
        "GET",
        "/",
        307,
        "sends the browser to the admin app at /admin/",
    ),
    (
        "GET",
        "/admin",
        307,
        "sends the browser to the admin app at /admin/",
    ),
    (
        "GET",
        "/admin/",
        503,
        "a build without the admin app serves its placeholder page",
    ),
    (
        "GET",
        "/admin/{*path}",
        503,
        "a build without the admin app serves its placeholder page",
    ),
];

/// B6a: every row's sample, sent with its needs made first, gets past validation when sent
/// as the Admin (anonymously for `Public` rows): a success, or an answer `DOCUMENTED` for
/// that row. Narrower callers, with fixtures of their own, are step 21's matrix.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn every_sample_gets_past_validation(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let (temp, root, bucket) = (
        dir.path().join("t"),
        dir.path().join("r"),
        dir.path().join("b"),
    );
    for d in [&temp, &root, &bucket] {
        std::fs::create_dir_all(d).unwrap();
    }
    let local = Storage::open("default", &StorageConfig::local(&root)).unwrap();
    // `bucket` takes files straight from clients, as `Need::UploadCollection` asks.
    let mut config = StorageConfig::local(&bucket);
    config.client_uploads = true;
    config.public_url = Some(url::Url::parse("https://media.example/").unwrap());
    let store = LocalFileSystem::new_with_prefix(&bucket).unwrap();
    let client = Storage::with_store("bucket", Arc::new(store), None, config)
        .with_signer(Arc::new(FakeSigner));
    let storages = Storages(HashMap::from([
        ("default".into(), Arc::new(local)),
        ("bucket".into(), Arc::new(client)),
    ]));
    let options = Options {
        uploads: UploadsConfig {
            temp_dir: temp,
            storages: Arc::new(storages),
            ..UploadsConfig::default()
        },
        jobs: JobsConfig {
            workers: 0,
            ..JobsConfig::default()
        },
        live_preview: LivePreviewConfig {
            site_url: Some("https://site.example/".into()),
            ..LivePreviewConfig::default()
        },
        ..Options::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    let table = route_table();
    let row = |m: Method, p: &str| table.iter().find(|r| r.method == m && r.path == p).unwrap();
    // Setup first, from its own sample: every other sample needs its Admin.
    let setup = row(Method::POST, "/api/setup");
    let mut site = Site {
        app,
        pool,
        admin: String::new(),
    };
    let (status, json) = site
        .send(&setup.method, setup.path, setup.sample.body, None)
        .await;
    assert_eq!(status, 201, "setup: {json}");
    site.admin = site.login().await;
    // Logout ends its session and the password change the Admin's password: last.
    let last = [
        row(Method::POST, "/api/auth/logout"),
        row(Method::POST, "/api/auth/password"),
    ];
    let order = table
        .iter()
        .filter(|r| r.path != "/api/setup" || r.method != Method::POST)
        .filter(|r| !last.contains(r))
        .chain(last);
    let mut wrong = Vec::new();
    for (n, r) in order.enumerate() {
        let made = site.make(n, r.sample.needs).await;
        let mut uri = made.fill(r.path, r.path);
        if let Some(query) = r.sample.query {
            uri = format!("{uri}?{}", made.fill(r.path, query));
        }
        let body = r.sample.body.map(|b| made.fill(r.path, b));
        let cookie = match r.who {
            Who::Public => None,
            _ if r.path == "/api/auth/logout" => Some(site.login().await),
            _ => Some(site.admin.clone()),
        };
        let (status, json) = site
            .send(&r.method, &uri, body.as_deref(), cookie.as_deref())
            .await;
        let documented = DOCUMENTED
            .iter()
            .any(|&(m, p, s, _)| r.method == m && r.path == p && status == s);
        if !(status.is_success() || documented) {
            wrong.push(format!(
                "  {} {} ({uri}): {status} {json}",
                r.method, r.path
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "samples that don't get through:\n{}",
        wrong.join("\n")
    );
}

/// The Markdown `security/routes.md` holds for `table`.
fn markdown(table: &[RouteInfo]) -> String {
    let mut out = String::from(
        "# Route inventory\n\n\
         Every route the server answers, generated from the route table in \
         `crates/tachyon-api/src/routes.rs`. Don't edit this file: change the table, then \
         regenerate it with\n\n",
    );
    out += &format!("```sh\n{REGENERATE}\n```\n\n");
    out += "While it migrates at startup, the server answers every other path with a 503 from \
            a separate router (`startup::Switch`); it holds no routes of its own, so it isn't \
            listed.\n\n\
            - **Who** is the identity gate the handler enforces, exactly. It names the \
            identity only: on a route with a collection or global in its path, that one's \
            access rules also apply after it (read, drafts, or the right to share), as on \
            the `/preview`, share and live-preview rows.\n  \
            - `Public`: no identity checked.\n  \
            - `Rules`: the collection's access rules decide, anonymous callers included; a \
            read or share token also reaches the read of its one document or global.\n  \
            - `SignedIn`: anyone but anonymous: a session or an API key with any scopes.\n  \
            - `Session`: a signed-in session only; API keys and preview tokens are refused.\n  \
            - `SessionOrAdminKey`: a session, or an API key with the `admin` scope.\n  \
            - `OwnOrUsers`: a session or `admin`-scoped key acting on its own account; \
            another account needs the Users ability.\n  \
            - `SessionOrShareOrAdminKey`: a session, an API key with the `admin` scope, or \
            an API key with a `share` scope (for that collection on a document's or global's \
            share routes, or any on `/api/auth/shares`).\n  \
            - `SessionOrPopulate`: a session, or a live-preview token for this document or \
            global.\n  \
            - `Users`, `Schemas`: that ability, through a session or an API key with the \
            `admin` scope.\n  \
            - `UsersOrSchemas`: either ability; with Schemas alone, only schema jobs.\n\
            - **Limit** is the per-address rate rule. `AnonymousWrites`: counted by \
            `anonymous_writes` when the caller isn't signed in. `Exempt`: a write \
            `anonymous_writes` never counts. `CredentialOnly`: only `credential_failures` \
            can refuse it. `None`: outside the session layer, so no rate rule sees it. \
            Every route but `/healthz` and `/readyz` also takes an in-flight slot, and \
            any route behind the session layer counts a credential that doesn't resolve.\n\
            - **Document data** says whether a response can carry document content.\n\
            - **Needs** is what must exist before a sample request gets past validation.\n\
            - Every `GET` route also answers `HEAD`.\n\n\
            | Method | Path | Who | Limit | Document data | Needs |\n\
            |---|---|---|---|---|---|\n";
    for r in table {
        let needs: Vec<String> = r.sample.needs.iter().map(|n| format!("{n:?}")).collect();
        out += &format!(
            "| {} | `{}` | {:?} | {:?} | {} | {} |\n",
            r.method,
            r.path,
            r.who,
            r.limit,
            if r.document_data { "yes" } else { "no" },
            needs.join(", "),
        );
    }
    out
}

/// With `TACHYON_WRITE_INVENTORY` set this only writes the file, and says so; it compares
/// only without it, so the check can't pass by comparing the file with itself. CI never
/// sets it.
#[test]
fn security_routes_md_matches_the_table() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../security/routes.md");
    let want = markdown(&route_table());
    if std::env::var_os("TACHYON_WRITE_INVENTORY").is_some() {
        std::fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
        std::fs::write(path, &want).unwrap();
        println!(
            "wrote security/routes.md; run the test again without TACHYON_WRITE_INVENTORY to check it"
        );
        return;
    }
    let have = std::fs::read_to_string(path).unwrap_or_default();
    assert!(
        have == want,
        "security/routes.md doesn't match the route table; from the repository root, run\n\n    {REGENERATE}\n"
    );
}
