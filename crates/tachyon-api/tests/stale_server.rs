//! Two servers on one database, one of which hasn't heard of a schema change yet: a write it
//! refuses only because it's behind runs again once it has caught up, where that can't do
//! anything twice. A write that raced a change on a server that had heard stays a 409.

mod common;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use common::{ADMIN, PASSWORD, Res, admin_app, assert_problem, png, send, signed_in, upload};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{Options, UploadsConfig};
use tachyon_media::storage::{StorageConfig, Storages};

const CHANGED: &str = "This collection's fields just changed. Reload and try again.";

async fn call(app: &Router, method: &str, uri: &str, body: Value) -> Res {
    send(app, method, uri, Some(&body.to_string())).await
}

async fn ok(app: &Router, method: &str, uri: &str, body: Value) -> Value {
    let res = call(app, method, uri, body).await;
    assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    res.json
}

fn id(doc: &Value) -> String {
    doc["id"].as_str().unwrap().to_owned()
}

/// `posts` with drafts, a `title` and a slug made from it for each of `slugs`.
fn posts(slugs: &[&str]) -> Value {
    let mut fields = vec![json!({"name": "title", "type": "text"})];
    for s in slugs {
        fields.push(json!({"name": s, "type": "slug", "from": "title"}));
    }
    json!({"slug": "posts", "versions": {"drafts": true}, "fields": fields})
}

/// Saves `schema` through `app`, which reloads its own cache before it answers.
async fn change(app: &Router, schema: Value) {
    let slug = schema["slug"].as_str().unwrap().to_owned();
    let uri = format!("/api/admin/collections/{slug}");
    ok(app, "PUT", &uri, json!({ "schema": schema })).await;
}

/// The first Admin on a server that never hears another's schema changes.
async fn deaf(pool: &PgPool, options: Options) -> Router {
    tachyon_api::deafen_next_listener(pool);
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    signed_in(app, ADMIN).await
}

async fn documents(pool: &PgPool, slug: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM documents d JOIN collections c ON c.id = d.collection_id
         WHERE c.schema->>'slug' = $1",
    )
    .bind(slug)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn versions(pool: &PgPool, doc: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM versions WHERE document_id = $1::uuid")
        .bind(doc)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_server_behind_catches_up_and_writes(pool: PgPool) {
    let a = admin_app(pool.clone()).await;
    ok(&a, "POST", "/api/admin/collections", posts(&[])).await;
    let edited = id(&ok(&a, "POST", "/api/posts", json!({"title": "Old"})).await);
    let published = id(&ok(&a, "POST", "/api/posts", json!({"title": "Draft"})).await);
    let batched = id(&ok(&a, "POST", "/api/posts", json!({"title": "Batch"})).await);
    let b = deaf(&pool, Options::default()).await;

    // Each change is one `b` hasn't heard of, so each write first fails its version check.
    // A new slug fills only on a create, which shows the run again judged the new fields.
    change(&a, posts(&["one"])).await;
    let made = call(&b, "POST", "/api/posts", json!({"title": "Hello"})).await;
    assert_eq!(made.status, 201, "{}", made.json);
    assert_eq!(made.json["one"], "hello", "judged by the new fields");
    assert_eq!(documents(&pool, "posts").await, 4, "made once");

    change(&a, posts(&["one", "two"])).await;
    let uri = format!("/api/posts/{edited}");
    let before = versions(&pool, &edited).await;
    let res = call(&b, "PATCH", &uri, json!({"title": "New"})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["title"], "New", "{}", res.json);
    assert_eq!(versions(&pool, &edited).await, before + 1, "recorded once");

    change(&a, posts(&["one", "two", "three"])).await;
    let uri = format!("/api/posts/{published}/publish");
    let res = call(&b, "POST", &uri, json!({})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["status"], "published", "{}", res.json);

    change(&a, posts(&["one", "two", "three", "four"])).await;
    let entries = json!({"documents": [{"collection": "posts", "id": batched}]});
    let res = call(&b, "POST", "/api/publish-batch", entries).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let live = ok(&a, "GET", &format!("/api/posts/{batched}"), Value::Null).await;
    assert_eq!(live["title"], "Batch", "{live}");
}

/// A collection made on one server is there on another that hasn't heard yet: its first
/// request catches up rather than answering 404. A slug nothing holds is still a 404.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_server_behind_finds_a_collection_made_elsewhere(pool: PgPool) {
    let a = admin_app(pool.clone()).await;
    let b = deaf(&pool, Options::default()).await;
    ok(&a, "POST", "/api/admin/collections", posts(&[])).await;
    let listed = ok(&b, "GET", "/api/posts", Value::Null).await;
    assert_eq!(listed["docs"], json!([]), "{listed}");

    ok(
        &a,
        "POST",
        "/api/admin/collections",
        json!({"slug": "jots", "fields": []}),
    )
    .await;
    let made = call(&b, "POST", "/api/jots", json!({})).await;
    assert_eq!(made.status, 201, "{}", made.json);

    let missing = call(&b, "GET", "/api/nothing", Value::Null).await;
    assert_problem(&missing, 404);
}

/// A server that had heard of the change, its write caught between reading the document
/// and writing it: nothing it holds is stale, so the caller is the one to reload.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_write_racing_a_change_on_a_current_server_is_409(pool: PgPool) {
    let a = admin_app(pool.clone()).await;
    ok(&a, "POST", "/api/admin/collections", posts(&[])).await;
    let doc = id(&ok(&a, "POST", "/api/posts", json!({"title": "Old"})).await);
    let pause = tachyon_api::pause_next_update(doc.parse().unwrap());
    let patch = tokio::spawn({
        let (a, uri) = (a.clone(), format!("/api/posts/{doc}"));
        async move { call(&a, "PATCH", &uri, json!({"title": "New"})).await }
    });
    pause.reached().await;
    change(&a, posts(&["one"])).await;
    pause.resume();
    let res = patch.await.unwrap();
    assert_problem(&res, 409);
    assert_eq!(res.json["detail"], CHANGED);
    let stored = ok(
        &a,
        "GET",
        &format!("/api/posts/{doc}?draft=true"),
        Value::Null,
    )
    .await;
    assert_eq!(stored["title"], "Old", "nothing written: {stored}");
}

/// `posts` with drafts, a `title` and `n` more text fields.
fn posts_with(n: usize) -> Value {
    let mut schema = posts(&[]);
    let fields = schema["fields"].as_array_mut().unwrap();
    fields.extend((0..n).map(|i| json!({"name": format!("f{i}"), "type": "text"})));
    schema
}

/// The rest of the routes that run again, each on a server behind a change it hasn't heard
/// of: a version's restore and a trash restore, with their rounds, a purge, setting and
/// cancelling a schedule, and a global's update. Sent without a body where the route takes
/// none, as the admin sends them: a body the route never reads isn't held to run again.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn every_kind_of_write_catches_up(pool: PgPool) {
    let a = admin_app(pool.clone()).await;
    ok(&a, "POST", "/api/admin/collections", posts_with(0)).await;
    let settings = |n: usize| {
        let mut s = posts_with(n);
        s["slug"] = json!("settings");
        s["kind"] = json!("global");
        s.as_object_mut().unwrap().remove("versions");
        s
    };
    ok(&a, "POST", "/api/admin/collections", settings(0)).await;
    let doc = id(&ok(&a, "POST", "/api/posts", json!({"title": "One"})).await);
    ok(
        &a,
        "PATCH",
        &format!("/api/posts/{doc}"),
        json!({"title": "Two"}),
    )
    .await;
    let vid = ok(
        &a,
        "GET",
        &format!("/api/posts/{doc}/versions"),
        Value::Null,
    )
    .await["docs"][1]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let live = id(&ok(&a, "POST", "/api/posts", json!({"title": "Live"})).await);
    ok(&a, "POST", &format!("/api/posts/{live}/publish"), json!({})).await;
    let trashed = id(&ok(&a, "POST", "/api/posts", json!({"title": "Gone"})).await);
    let purged = id(&ok(&a, "POST", "/api/posts", json!({"title": "Purged"})).await);
    for t in [&trashed, &purged] {
        let res = call(&a, "DELETE", &format!("/api/posts/{t}"), Value::Null).await;
        assert_eq!(res.status, 204, "{}", res.json);
    }
    let b = deaf(&pool, Options::default()).await;
    let mut n = 0;
    let mut behind = async |a: &Router| {
        n += 1;
        change(a, posts_with(n)).await;
    };

    behind(&a).await;
    let uri = format!("/api/posts/{doc}/versions/{vid}/restore");
    let res = send(&b, "POST", &uri, None).await;
    assert_eq!(res.status, 200, "version restore: {}", res.json);
    assert_eq!(res.json["title"], "One", "{}", res.json);

    behind(&a).await;
    let uri = format!("/api/posts/trash/{trashed}/restore");
    let res = send(&b, "POST", &uri, None).await;
    assert_eq!(res.status, 200, "trash restore: {}", res.json);

    behind(&a).await;
    let res = send(&b, "DELETE", &format!("/api/posts/trash/{purged}"), None).await;
    assert_eq!(res.status, 204, "purge: {}", res.json);

    behind(&a).await;
    let schedule = format!("/api/posts/{doc}/schedule");
    let when = (time::OffsetDateTime::now_utc() + time::Duration::hours(1))
        .replace_nanosecond(0)
        .unwrap()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let res = call(&b, "PUT", &schedule, json!({"publishAt": when})).await;
    assert_eq!(res.status, 200, "schedule: {}", res.json);

    behind(&a).await;
    let res = send(&b, "DELETE", &schedule, None).await;
    assert!(res.status.is_success(), "unschedule: {}", res.json);

    // A body sent to a route that takes none, as some clients send `{}`, isn't read, and
    // doesn't keep it from running again.
    behind(&a).await;
    let res = call(
        &b,
        "POST",
        &format!("/api/posts/{live}/unpublish"),
        json!({}),
    )
    .await;
    assert_eq!(res.status, 200, "unpublish: {}", res.json);

    change(&a, settings(1)).await;
    let res = call(
        &b,
        "PATCH",
        "/api/globals/settings",
        json!({"title": "Site"}),
    )
    .await;
    assert_eq!(res.status, 200, "global: {}", res.json);
}

/// A write refused by its rights is refused before its body is read, and the layer that
/// keeps a body to run again reads none of it either.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_refused_write_has_its_body_left_unread(pool: PgPool) {
    use axum::body::HttpBody;
    use http_body_util::BodyExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    let a = admin_app(pool.clone()).await;
    ok(&a, "POST", "/api/admin/collections", posts(&[])).await;
    let viewer = common::app_as(&pool, "v@example.com", "viewer").await;
    let pulled = Arc::new(AtomicBool::new(false));
    let body = {
        let pulled = pulled.clone();
        let big = json!({"title": "x".repeat(1024 * 1024)}).to_string();
        // Of exact size, as a JSON body with its length is: one a layer could buffer whole.
        http_body_util::Full::new(axum::body::Bytes::from(big))
            .inspect_frame(move |_| pulled.store(true, Ordering::SeqCst))
    };
    let req = axum::http::Request::builder()
        .method("POST")
        .uri("/api/posts")
        .header("content-type", "application/json");
    let body = axum::body::Body::new(body);
    assert!(body.size_hint().exact().is_some());
    let res = common::send_body(&viewer, req, body).await;
    assert_problem(&res, 403);
    assert!(!pulled.load(Ordering::SeqCst), "the body was read");
}

/// A spool directory and a local `default` storage, under one temporary directory.
struct Dirs {
    temp: PathBuf,
    root: PathBuf,
    _base: tempfile::TempDir,
}

fn dirs() -> Dirs {
    let base = tempfile::Builder::new()
        .prefix("tachyon-stale-")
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

fn options(d: &Dirs) -> Options {
    let storages = Storages::open(&BTreeMap::from([(
        "default".into(),
        StorageConfig::local(&d.root),
    )]))
    .unwrap();
    Options {
        uploads: UploadsConfig {
            temp_dir: d.temp.clone(),
            storages: Arc::new(storages),
            timeout: Duration::from_secs(600),
            ..UploadsConfig::default()
        },
        ..Options::default()
    }
}

/// Every file stored under `root`.
fn objects(root: &std::path::Path) -> usize {
    fn walk(dir: &std::path::Path) -> usize {
        std::fs::read_dir(dir).unwrap().fold(0, |n, e| {
            let path = e.unwrap().path();
            n + if path.is_dir() { walk(&path) } else { 1 }
        })
    }
    walk(root)
}

async fn files(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM files")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A create or update in an upload collection may store, fetch or claim its file before
/// its transaction, so a stale server refuses it as before rather than run it twice; it has
/// caught up after, so the caller's own retry lands. The multipart create pins the multipart
/// rule, which holds whatever the collection; the JSON update pins the upload rule, and
/// would land if it were gone. A publish does no file work outside its transaction, so in
/// the same collection it runs again.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_upload_on_a_server_behind_is_409_and_runs_once(pool: PgPool) {
    let d = dirs();
    let a = {
        let app = tachyon_api::router_with(pool.clone(), options(&d))
            .await
            .unwrap();
        let body = common::setup_json(&pool, ADMIN, PASSWORD).await;
        let res = send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
        assert_eq!(res.status, 201, "setup: {}", res.json);
        signed_in(app, ADMIN).await
    };
    let media = |fields: Value| json!({"slug": "media", "upload": true, "versions": {"drafts": true}, "fields": fields});
    let alt = json!({"name": "alt", "type": "text"});
    ok(&a, "POST", "/api/admin/collections", media(json!([alt]))).await;
    let image = png(2, 2);
    let first = upload(&a, "POST", "/api/media", Some(&image), "a.png", None).await;
    assert_eq!(first.status, 201, "{}", first.json);
    ok(&a, "POST", "/api/admin/collections", posts(&[])).await;
    let post = id(&ok(&a, "POST", "/api/posts", json!({"title": "P"})).await);
    let b = deaf(&pool, options(&d)).await;
    let (stored, rows) = (objects(&d.root), files(&pool).await);

    change(&a, media(json!([alt, {"name": "credit", "type": "text"}]))).await;
    let res = upload(&b, "POST", "/api/media", Some(&image), "b.png", None).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["detail"], CHANGED);
    // The file it stored was given up once, and not stored again by a second run.
    assert_eq!(files(&pool).await, rows);
    tokio::time::timeout(Duration::from_secs(10), async {
        while objects(&d.root) != stored {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the refused upload's objects were never removed");
    let again = upload(&b, "POST", "/api/media", Some(&image), "b.png", None).await;
    assert_eq!(again.status, 201, "caught up for the retry: {}", again.json);

    // A JSON update of an upload collection likewise, as it may claim or fetch a file.
    change(
        &a,
        media(json!([alt, {"name": "credit", "type": "text"}, {"name": "by", "type": "text"}])),
    )
    .await;
    let uri = format!("/api/media/{}", id(&first.json));
    let res = call(&b, "PATCH", &uri, json!({"alt": "x"})).await;
    assert_problem(&res, 409);
    let doc = ok(&a, "GET", &format!("{uri}?draft=true"), Value::Null).await;
    assert!(doc["alt"].is_null(), "nothing written: {doc}");

    change(
        &a,
        media(
            json!([alt, {"name": "credit", "type": "text"}, {"name": "by", "type": "text"},
            {"name": "on", "type": "text"}]),
        ),
    )
    .await;
    let entries = json!({"documents": [{"collection": "media", "id": id(&first.json)}]});
    let res = call(&b, "POST", "/api/publish-batch", entries).await;
    assert_eq!(res.status, 200, "{}", res.json);

    // A batch refused on a post, with an upload document beside it, runs again too.
    change(&a, posts(&["one"])).await;
    let entries = json!({"documents": [
        {"collection": "media", "id": id(&first.json)}, {"collection": "posts", "id": post}
    ]});
    let res = call(&b, "POST", "/api/publish-batch", entries).await;
    assert_eq!(res.status, 200, "{}", res.json);
}
