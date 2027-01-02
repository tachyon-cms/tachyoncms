//! The route table's samples made real: what a sample's needs make, filled into its path,
//! query and body (`Made`), and the Admin's server that makes them (`Site`). Shared by
//! `tests/inventory.rs`, which sends each sample as the Admin, and `tests/authz_matrix.rs`,
//! which sends it as every principal.

#![allow(dead_code)] // each test binary uses a different subset

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode};
use http_body_util::BodyExt;
use object_store::local::LocalFileSystem;
use object_store::signer::Signer;
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{JobsConfig, LivePreviewConfig, Need, Options, UploadsConfig};
use tachyon_db::jobs::{self, NewJob};
use tachyon_media::storage::{Storage, StorageConfig, Storages};
use tower::ServiceExt;

pub const ID: &str = "0190f5d2-0000-7000-8000-000000000001";

/// What `Site::make` writes into documents: created, edited, trashed. Unlikely anywhere
/// else, so a body that holds one, inside any text, holds a document's value.
pub const DOC_VALUES: [&str; 3] = ["zqhi", "zqedited", "zqgone"];

/// `path` with each parameter filled with a value the router matches.
pub fn concrete(path: &str) -> String {
    path.replace("{collection}", "posts")
        .replace("{slug}", "posts")
        .replace("{filename}", "a.png")
        .replace("{*path}", "x")
        .replace("{id}", ID)
        .replace("{vid}", ID)
        .replace("{share}", ID)
}

/// A request from one address, as the server sees a socket's peer.
pub fn request(method: Method, uri: &str, body: Option<&str>) -> Request<Body> {
    request_from("203.0.113.9".parse().unwrap(), method, uri, body)
}

/// `request` from `ip`.
pub fn request_from(ip: IpAddr, method: Method, uri: &str, body: Option<&str>) -> Request<Body> {
    let peer = SocketAddr::new(ip, 40_000);
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .extension(axum::extract::ConnectInfo(peer));
    // A sample starting `--` is a multipart body, its first line its boundary.
    match body.and_then(|b| b.lines().next()?.strip_prefix("--")) {
        Some(boundary) => {
            let kind = format!("multipart/form-data; boundary={boundary}");
            req = req.header("content-type", kind);
        }
        None if body.is_some() => req = req.header("content-type", "application/json"),
        None => {}
    }
    req.body(body.map_or_else(Body::empty, |b| Body::from(b.to_owned())))
        .unwrap()
}

pub async fn call(app: &Router, req: Request<Body>) -> Response<Body> {
    app.clone().oneshot(req).await.unwrap()
}

/// What a sample's needs made, for filling in its path and body.
#[derive(Default)]
pub struct Made {
    pub collection: Option<String>,
    pub global: Option<String>,
    pub document: Option<String>,
    pub version: Option<String>,
    pub trashed: Option<String>,
    pub filename: Option<String>,
    pub share: Option<String>,
    pub job: Option<String>,
    pub session: Option<String>,
    pub key: Option<String>,
    pub user: Option<String>,
    pub role: Option<String>,
    pub transfer: Option<String>,
}

impl Made {
    pub fn fill(&self, row_path: &str, text: &str) -> String {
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
                &self.transfer,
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

/// The collection and global an earlier request made (`Made`'s), for another to reuse.
#[derive(Default, Clone)]
pub struct Schemas {
    pub collection: Option<String>,
    pub global: Option<String>,
}

/// The admin a sample test signs in as: the setup sample's account.
pub const EMAIL: &str = "ada@example.com";
pub const PASSWORD: &str = "correct horse battery";

pub struct Site {
    pub app: Router,
    pub pool: PgPool,
    /// The Admin's session cookie.
    pub admin: String,
}

impl Site {
    /// `method uri` with `body`, as `cookie` (anonymous for `None`): its status and JSON.
    /// `POST /api/setup` with its row's sample and a fresh setup token, which the sample
    /// leaves out: only the server's log holds one.
    pub async fn set_up(&self) -> (StatusCode, Value) {
        let row = tachyon_api::route_table()
            .into_iter()
            .find(|r| r.method == Method::POST && r.path == "/api/setup")
            .unwrap();
        let mut body: Value = serde_json::from_str(row.sample.body.unwrap()).unwrap();
        body["token"] = crate::common::setup_token(&self.pool).await.into();
        self.send(&row.method, row.path, Some(&body.to_string()), None)
            .await
    }

    pub async fn send(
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
            headers.insert("origin", crate::common::ORIGIN.parse().unwrap());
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
    pub async fn ok(&self, method: Method, uri: &str, body: Value) -> Value {
        self.ok_as(&self.admin, method, uri, body).await
    }

    /// As the browser holding `cookie`, expecting success: the JSON.
    pub async fn ok_as(&self, cookie: &str, method: Method, uri: &str, body: Value) -> Value {
        let body = (!body.is_null()).then(|| body.to_string());
        let (status, json) = self.send(&method, uri, body.as_deref(), Some(cookie)).await;
        assert!(status.is_success(), "{method} {uri}: {status} {json}");
        json
    }

    pub async fn id(&self, method: Method, uri: &str, body: Value) -> String {
        self.id_as(&self.admin, method, uri, body).await
    }

    /// `id`, as the browser holding `cookie`.
    pub async fn id_as(&self, cookie: &str, method: Method, uri: &str, body: Value) -> String {
        let json = self.ok_as(cookie, method, uri, body).await;
        json["id"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| json["doc"]["id"].as_str().map(str::to_owned))
            .unwrap_or_else(|| panic!("{uri}: no id in {json}"))
    }

    /// A fresh session cookie for the Admin.
    pub async fn login(&self) -> String {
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

    /// Puts transfer `id` in `state` with `options`, as a run would have left it.
    pub async fn transfer_state(&self, id: &str, state: &str, options: &Value) {
        sqlx::query(
            "UPDATE transfers SET state = $2, options = $3, plan = '{}',
                 progress = CASE WHEN $2 = 'reviewed' THEN '{\"pass\": \"dry\"}'
                                 ELSE '{\"pass\": \"real\"}' END::jsonb
             WHERE id = $1",
        )
        .bind(id.parse::<uuid::Uuid>().unwrap())
        .bind(state)
        .bind(options)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    pub async fn job(&self, kind: &str, state: &str) -> String {
        let job = NewJob {
            kind,
            document_id: None,
            collection_id: None,
            payload: json!({}),
            run_at: crate::common::db_now(&self.pool).await + time::Duration::days(1),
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
    pub async fn make(&self, n: usize, needs: &[Need]) -> Made {
        self.make_as(n, needs, &self.admin, Schemas::default())
            .await
    }

    /// `make`, with a collection's documents written (created, edited, trashed) by the
    /// browser holding `writer`, so they're its user's own; the rest is the Admin's. A
    /// collection or global in `reuse` is made into rather than made anew.
    pub async fn make_as(&self, n: usize, needs: &[Need], writer: &str, reuse: Schemas) -> Made {
        let has = |need| needs.contains(&need);
        let mut made = Made::default();
        let admin = has(Need::PreviewUrl).then(|| {
            json!({"preview": {"url": "/p/{id}", "shareUrl": "/p/{id}"},
                   "livePreview": {"url": "/p/{id}"}})
        });
        let title = json!([{"name": "title", "type": "text"}]);
        if has(Need::UploadCollection) || has(Need::File) {
            let slug = match reuse.collection.clone() {
                Some(slug) => slug,
                None => {
                    let slug = format!("u{n}");
                    let upload = match has(Need::UploadCollection) {
                        true => json!({"storage": "bucket"}),
                        false => json!(true),
                    };
                    let schema = json!({"slug": slug, "upload": upload, "fields": []});
                    self.ok(Method::POST, "/api/admin/collections", schema)
                        .await;
                    slug
                }
            };
            if has(Need::File) {
                let res = crate::common::upload(
                    &self.signed_in(),
                    "POST",
                    &format!("/api/{slug}"),
                    Some(&crate::common::png(2, 2)),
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
        let in_collection = [
            Need::Collection,
            Need::Document,
            Need::Trashed,
            Need::Transfer,
        ]
        .into_iter()
        .any(has)
            || (!global && (has(Need::Version) || has(Need::Share)));
        if in_collection && let Some(slug) = reuse.collection.clone() {
            made.collection = Some(slug);
        } else if in_collection {
            let slug = format!("c{n}");
            let mut schema = json!({"slug": slug, "versions": {"drafts": true}, "fields": title});
            if let Some(admin) = &admin {
                schema["admin"] = admin.clone();
            }
            self.ok(Method::POST, "/api/admin/collections", schema)
                .await;
            made.collection = Some(slug);
        }
        if global && let Some(slug) = reuse.global.clone() {
            made.global = Some(slug);
        } else if global {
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
            self.ok(Method::PATCH, &at, json!({"title": DOC_VALUES[0]}))
                .await;
            made.global = Some(slug);
        }
        let docs = made.collection.as_ref().map(|c| format!("/api/{c}"));
        if in_collection && (has(Need::Document) || has(Need::Version) || has(Need::Share)) {
            let docs = docs.as_ref().unwrap();
            let body = json!({"title": DOC_VALUES[0]});
            made.document = Some(self.id_as(writer, Method::POST, docs, body).await);
        }
        if has(Need::Version) {
            let (at, by) = match (&made.global, &made.document) {
                (Some(g), _) => (format!("/api/globals/{g}"), self.admin.as_str()),
                (None, Some(d)) => (format!("{}/{d}", docs.as_ref().unwrap()), writer),
                (None, None) => unreachable!(),
            };
            self.ok_as(by, Method::PATCH, &at, json!({"title": DOC_VALUES[1]}))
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
            let body = json!({"title": DOC_VALUES[2]});
            let id = self.id_as(writer, Method::POST, docs, body).await;
            let (status, json) = self
                .send(&Method::DELETE, &format!("{docs}/{id}"), None, Some(writer))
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
        if has(Need::Transfer) {
            let sample = tachyon_api::route_table()
                .into_iter()
                .find(|r| r.method == Method::POST && r.path == "/api/admin/transfers")
                .and_then(|r| r.sample.body)
                .unwrap();
            let uri = format!(
                "/api/admin/transfers?collection={}",
                made.collection.as_ref().unwrap()
            );
            let (status, json) = self
                .send(&Method::POST, &uri, Some(sample), Some(writer))
                .await;
            assert_eq!(status, 201, "a transfer: {json}");
            made.transfer = json["id"].as_str().map(str::to_owned);
        }
        let stages = [
            (Need::Reviewed, "reviewed"),
            (Need::Running, "running"),
            (Need::Stopped, "failed"),
        ];
        for (_, state) in stages.into_iter().filter(|(need, _)| has(*need)) {
            let options =
                json!({"collection": made.collection.as_ref().unwrap(), "mode": "create"});
            self.transfer_state(made.transfer.as_deref().unwrap(), state, &options)
                .await;
        }
        made
    }

    /// The app wrapped to send the Admin's cookie, for helpers that take a `Router`.
    pub fn signed_in(&self) -> Router {
        let cookie: axum::http::HeaderValue = self.admin.parse().unwrap();
        self.app.clone().layer(axum::middleware::map_request(
            move |mut req: Request<Body>| {
                let cookie = cookie.clone();
                async move {
                    req.headers_mut().insert("cookie", cookie);
                    req.headers_mut()
                        .insert("origin", crate::common::ORIGIN.parse().unwrap());
                    req
                }
            },
        ))
    }
}

/// Signs nothing: enough for upload instructions to name a URL.
#[derive(Debug)]
pub struct FakeSigner;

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

/// Options under which every sample can get through: local storage, a bucket that takes
/// files straight from clients (`Need::UploadCollection`), no job workers, and a live
/// preview site. Its directories go under `dir`.
pub fn sample_options(dir: &Path) -> Options {
    let (temp, root, bucket) = (dir.join("t"), dir.join("r"), dir.join("b"));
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
    Options {
        // No worker runs a one-shot import here: it answers 202 at once.
        import: tachyon_api::ImportConfig {
            one_shot_wait: std::time::Duration::ZERO,
            ..tachyon_api::ImportConfig::default()
        },
        // Every swept caller streams exports at once, and asks for many export jobs.
        export: tachyon_api::ExportConfig {
            max_streams: Some(256),
            per_caller: 1_000,
            ..tachyon_api::ExportConfig::default()
        },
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
    }
}
