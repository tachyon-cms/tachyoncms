//! The order a create, an update and a publish refuse in: collection before scope,
//! refusal before any byte is spooled, validation before a file is stored or a stale copy
//! is told, and a field's error before a link's.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use common::{
    ADMIN, PASSWORD, Res, add_user, admin_app, assert_problem, png, send, send_body, send_with,
    signed_in, upload,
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

async fn versions(pool: &PgPool, id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM versions WHERE document_id = $1")
        .bind(id.parse::<uuid::Uuid>().unwrap())
        .fetch_one(pool)
        .await
        .unwrap()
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

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn update_refuses_a_key_scope_before_a_malformed_id(pool: PgPool) {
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
    let patch = |uri: &str| {
        axum::http::Request::builder()
            .method("PATCH")
            .uri(uri)
            .header("authorization", format!("Bearer {key}"))
    };
    // Outside the key's scopes, a malformed ID is still the scope's 403.
    let res = send_with(
        &admin,
        patch("/api/pages/not-an-id"),
        Some(r#"{"title": "x"}"#),
    )
    .await;
    assert_problem(&res, 403);
    let res = send_with(
        &admin,
        patch("/api/posts/not-an-id"),
        Some(r#"{"title": "x"}"#),
    )
    .await;
    assert_problem(&res, 403);
    // With the scope, the malformed ID is the 404.
    let res = call(
        &admin,
        "PATCH",
        "/api/posts/not-an-id",
        Some(json!({"title": "x"})),
    )
    .await;
    assert_problem(&res, 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn update_404_comes_before_any_byte_is_spooled(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    // A read rule, so whether the caller sees the document is asked before the body.
    let media = json!({
        "slug": "media", "upload": true,
        "access": {"read": {"alt": {"not_equals": "hidden"}}},
        "fields": [{"name": "alt", "type": "text"}]
    });
    ok(&app, "POST", "/api/admin/collections", Some(media)).await;
    add_user(&pool, "author@example.com", "author").await;
    let author = signed_in(router(&pool, &d).await, "author@example.com").await;
    let before = files_in(&d.temp);
    let uri = format!("/api/media/{}", uuid::Uuid::now_v7());
    let big = vec![b'a'; 5 * 1024 * 1024];
    let res = upload(&author, "PATCH", &uri, Some(&big), "a.png", None).await;
    assert_problem(&res, 404);
    assert_eq!(files_in(&d.temp), before, "nothing was spooled");
    // A body that can't be read at all: the 404 is told, not the body's 400, so it was
    // never read.
    let req = axum::http::Request::builder()
        .method("PATCH")
        .uri(&uri)
        .header("content-type", "multipart/form-data; boundary=x");
    let res = send_body(&author, req, Body::from("not multipart")).await;
    assert_problem(&res, 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stale_invalid_update_is_422_before_409(pool: PgPool) {
    let app = admin_app(pool.clone()).await;
    let posts = json!({"slug": "posts", "fields": [
        {"name": "title", "type": "text", "required": true}
    ]});
    ok(&app, "POST", "/api/admin/collections", Some(posts)).await;
    let doc = ok(&app, "POST", "/api/posts", Some(json!({"title": "t"}))).await;
    let uri = format!("/api/posts/{}", doc["id"].as_str().unwrap());
    let req = |body: &'static str| {
        let uri = uri.clone();
        let app = app.clone();
        async move {
            let req = axum::http::Request::builder()
                .method("PATCH")
                .uri(&uri)
                .header("content-type", "application/json")
                .header("tachyon-if-updated-at", "2000-01-01T00:00:00Z");
            send_with(&app, req, Some(body)).await
        }
    };
    // Validation runs before the write locks the copy and compares its time.
    let res = req(r#"{"title": null}"#).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "title", "{}", res.json);
    // A valid body is told the copy is stale.
    let res = req(r#"{"title": "u"}"#).await;
    assert_problem(&res, 409);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_update_422_stores_no_file(pool: PgPool) {
    let d = dirs();
    let app = admin(&pool, &d).await;
    let media = json!({
        "slug": "media", "upload": true,
        "fields": [{"name": "alt", "type": "text", "required": true}]
    });
    ok(&app, "POST", "/api/admin/collections", Some(media)).await;
    let image = png(3, 2);
    let res = upload(
        &app,
        "POST",
        "/api/media",
        Some(&image),
        "a.png",
        Some(&json!({"alt": "a"})),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let uri = format!("/api/media/{}", res.json["id"].as_str().unwrap());
    let (rows, stored) = (file_rows(&pool).await, files_in(&d.root));
    let other = png(4, 4);
    let bad = json!({"alt": null});
    let res = upload(&app, "PATCH", &uri, Some(&other), "b.png", Some(&bad)).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "alt", "{}", res.json);
    assert_eq!(file_rows(&pool).await, rows, "no file row");
    assert_eq!(files_in(&d.root), stored, "nothing in storage");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn skip_unchanged_records_no_version(pool: PgPool) {
    let app = admin_app(pool.clone()).await;
    let posts = json!({"slug": "posts", "versions": {"drafts": true},
        "fields": [{"name": "title", "type": "text"}]});
    ok(&app, "POST", "/api/admin/collections", Some(posts)).await;
    let doc = ok(&app, "POST", "/api/posts", Some(json!({"title": "t"}))).await;
    let id = doc["id"].as_str().unwrap();
    let before = versions(&pool, id).await;
    let uri = format!("/api/posts/{id}?skipUnchanged=true");
    let same = ok(&app, "PATCH", &uri, Some(json!({"title": "t"}))).await;
    assert_eq!(same["updatedAt"], doc["updatedAt"], "{same}");
    assert_eq!(versions(&pool, id).await, before, "no version");
    // A change still records one.
    ok(&app, "PATCH", &uri, Some(json!({"title": "u"}))).await;
    assert_eq!(versions(&pool, id).await, before + 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn publish_scope_403_precedes_404(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    for slug in ["posts", "pages"] {
        let schema = json!({"slug": slug, "versions": {"drafts": true},
            "fields": [{"name": "title", "type": "text"}]});
        ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    }
    let made = ok(
        &admin,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "site", "scopes": ["posts:write"]})),
    )
    .await;
    let key = made["key"].as_str().unwrap();
    let publish = |uri: String| {
        axum::http::Request::builder()
            .method("POST")
            .uri(uri)
            .header("authorization", format!("Bearer {key}"))
    };
    let unknown = uuid::Uuid::now_v7();
    // Short of publish, a malformed ID and one that isn't there are both the scope's 403.
    for id in ["not-an-id".to_owned(), unknown.to_string()] {
        let res = send_with(&admin, publish(format!("/api/posts/{id}/publish")), None).await;
        assert_problem(&res, 403);
        let res = send_with(&admin, publish(format!("/api/pages/{id}/publish")), None).await;
        assert_problem(&res, 403);
    }
    // With the right, the same IDs are the 404, a lock header and a bad body told after it.
    let res = call(&admin, "POST", "/api/posts/not-an-id/publish", None).await;
    assert_problem(&res, 404);
    let req = axum::http::Request::builder()
        .method("POST")
        .uri(format!("/api/posts/{unknown}/publish"))
        .header("content-type", "application/json")
        .header("tachyon-if-not-locked", "true");
    let res = send_with(&admin, req, Some("not json")).await;
    assert_problem(&res, 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn publish_with_a_link_to_an_unpublished_doc_is_still_422(pool: PgPool) {
    let app = admin_app(pool.clone()).await;
    let authors = json!({"slug": "authors", "versions": {"drafts": true},
        "fields": [{"name": "name", "type": "text"}]});
    ok(&app, "POST", "/api/admin/collections", Some(authors)).await;
    let posts = json!({"slug": "posts", "versions": {"drafts": true}, "fields": [
        {"name": "title", "type": "text", "required": true},
        {"name": "author", "type": "relationship", "relationTo": "authors"}
    ]});
    ok(&app, "POST", "/api/admin/collections", Some(posts)).await;
    let author = ok(&app, "POST", "/api/authors", Some(json!({"name": "A"}))).await;
    let author = author["id"].as_str().unwrap();
    // A draft with a bad field too: full validation's error is told, links are checked after.
    let post = ok(&app, "POST", "/api/posts", Some(json!({"author": author}))).await;
    let uri = format!("/api/posts/{}", post["id"].as_str().unwrap());
    let res = call(&app, "POST", &format!("{uri}/publish"), None).await;
    assert_problem(&res, 422);
    let errors = res.json["errors"].as_array().unwrap();
    assert_eq!(errors[0]["path"], "title", "{}", res.json);
    assert!(errors.iter().all(|e| e["path"] != "author"), "{}", res.json);
    // Valid, the link to a draft that was never published is the refusal.
    ok(&app, "PATCH", &uri, Some(json!({"title": "t"}))).await;
    let res = call(&app, "POST", &format!("{uri}/publish"), None).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "author", "{}", res.json);
    let published: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM documents WHERE id = ANY($1) AND published IS NOT NULL",
    )
    .bind(vec![
        author.parse::<uuid::Uuid>().unwrap(),
        post["id"].as_str().unwrap().parse().unwrap(),
    ])
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(published, 0, "nothing went live");
}
