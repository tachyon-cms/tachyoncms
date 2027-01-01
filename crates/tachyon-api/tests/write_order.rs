//! The order a create refuses in: collection before scope, refusal before any byte is
//! spooled, validation before a file is stored, and a field's error before a link's.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use common::{
    ADMIN, PASSWORD, Res, add_user, admin_app, assert_problem, png, send, send_with, signed_in,
    upload,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{Options, UploadsConfig};
use tachyon_media::storage::{StorageConfig, Storages};

/// A spool directory and a storage root of a test's own.
struct Dirs {
    temp: PathBuf,
    root: PathBuf,
    _base: tempfile::TempDir,
}

fn dirs() -> Dirs {
    let base = tempfile::Builder::new()
        .prefix("tachyon-write-order-")
        .tempdir()
        .unwrap();
    let d = Dirs {
        temp: base.path().join("spool"),
        root: base.path().join("store"),
        _base: base,
    };
    std::fs::create_dir_all(&d.temp).unwrap();
    std::fs::create_dir_all(&d.root).unwrap();
    d
}

async fn router(pool: &PgPool, d: &Dirs) -> Router {
    let storages = Storages::open(&BTreeMap::from([(
        "default".into(),
        StorageConfig::local(&d.root),
    )]))
    .unwrap();
    let options = Options {
        uploads: UploadsConfig {
            temp_dir: d.temp.clone(),
            storages: Arc::new(storages),
            ..UploadsConfig::default()
        },
        ..Options::default()
    };
    tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap()
}

/// The API over `d`, set up and signed in as its first Admin.
async fn admin(pool: &PgPool, d: &Dirs) -> Router {
    let app = router(pool, d).await;
    let body = common::setup_json(pool, ADMIN, PASSWORD).await;
    let res = send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "setup: {}", res.json);
    signed_in(app, ADMIN).await
}

async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Res {
    send(app, method, uri, body.map(|b| b.to_string()).as_deref()).await
}

async fn ok(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Value {
    let res = call(app, method, uri, body).await;
    assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    res.json
}

/// Everything under `dir`, recursively.
fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(files_in(&path));
        } else {
            out.push(path);
        }
    }
    out.sort();
    out
}

async fn file_rows(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM files")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn create_refuses_an_unknown_collection_before_a_key_scope(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    for slug in ["posts", "pages"] {
        let schema = json!({"slug": slug, "fields": [{"name": "title", "type": "text"}]});
        ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    }
    let made = ok(
        &admin,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "site", "scopes": ["posts:read"]})),
    )
    .await;
    let key = made["key"].as_str().unwrap();
    let post = |uri: &str| {
        axum::http::Request::builder()
            .method("POST")
            .uri(uri)
            .header("authorization", format!("Bearer {key}"))
    };
    // A collection that isn't there is a 404 whatever the key's scopes.
    let res = send_with(&admin, post("/api/nope"), Some(r#"{"title": "x"}"#)).await;
    assert_problem(&res, 404);
    // One that is, outside them, is the scope's 403.
    let res = send_with(&admin, post("/api/pages"), Some(r#"{"title": "x"}"#)).await;
    assert_problem(&res, 403);
    // Inside the collection but short of write, the same.
    let res = send_with(&admin, post("/api/posts"), Some(r#"{"title": "x"}"#)).await;
    assert_problem(&res, 403);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn create_refuses_before_any_byte_is_spooled(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    let media =
        json!({"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]});
    ok(&app, "POST", "/api/admin/collections", Some(media)).await;
    add_user(&pool, "viewer@example.com", "viewer").await;
    let viewer = signed_in(router(&pool, &d).await, "viewer@example.com").await;
    let before = files_in(&d.temp);
    let big = vec![b'a'; 5 * 1024 * 1024];
    let res = upload(&viewer, "POST", "/api/media", Some(&big), "a.png", None).await;
    assert_problem(&res, 403);
    assert_eq!(files_in(&d.temp), before, "nothing was spooled");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_create_422_stores_no_file(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    let media = json!({
        "slug": "media", "upload": true,
        "fields": [{"name": "alt", "type": "text", "required": true}]
    });
    ok(&app, "POST", "/api/admin/collections", Some(media)).await;
    let (rows, stored) = (file_rows(&pool).await, files_in(&d.root));
    let image = png(3, 2);
    let res = upload(&app, "POST", "/api/media", Some(&image), "a.png", None).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "alt", "{}", res.json);
    assert_eq!(file_rows(&pool).await, rows, "no file row");
    assert_eq!(files_in(&d.root), stored, "nothing in storage");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_create_link_to_a_missing_doc_is_422_after_validation(pool: PgPool) {
    let app = admin_app(pool.clone()).await;
    let authors = json!({"slug": "authors", "fields": [{"name": "name", "type": "text"}]});
    ok(&app, "POST", "/api/admin/collections", Some(authors)).await;
    let posts = json!({"slug": "posts", "fields": [
        {"name": "title", "type": "text", "required": true},
        {"name": "author", "type": "relationship", "relationTo": "authors"}
    ]});
    ok(&app, "POST", "/api/admin/collections", Some(posts)).await;
    let missing = uuid::Uuid::now_v7();
    // The link alone is refused as a missing document.
    let res = call(
        &app,
        "POST",
        "/api/posts",
        Some(json!({"title": "t", "author": missing})),
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "author", "{}", res.json);
    // With a bad field too, the field's error is what's told: links are checked after.
    let res = call(&app, "POST", "/api/posts", Some(json!({"author": missing}))).await;
    assert_problem(&res, 422);
    let errors = res.json["errors"].as_array().unwrap();
    assert_eq!(errors[0]["path"], "title", "{}", res.json);
    assert!(errors.iter().all(|e| e["path"] != "author"), "{}", res.json);
}
