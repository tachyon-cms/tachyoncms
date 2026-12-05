//! `Tachyon-If-Updated-At` on a collection's, a global's and a user's PATCH: the copy
//! written must still have the `updatedAt` the client last saw, judged under the row lock.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::Request;
use common::{
    ADMIN, PASSWORD, Res, admin_app, app_as, assert_problem, multipart, png, send, send_body,
    send_with, signed_in, upload,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{Options, UploadsConfig};
use tachyon_media::storage::{StorageConfig, Storages};
use tower::ServiceExt;
use uuid::Uuid;

const HEADER: &str = "tachyon-if-updated-at";

async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Res {
    send(app, method, uri, body.map(|b| b.to_string()).as_deref()).await
}

async fn ok(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Value {
    let res = call(app, method, uri, body).await;
    assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    res.json
}

/// A PATCH of `uri` with `body`, sending `at` as the precondition.
async fn patch_if(app: &Router, uri: &str, at: &str, body: Value) -> Res {
    let req = Request::builder()
        .method("PATCH")
        .uri(uri)
        .header(HEADER, at);
    send_with(app, req, Some(&body.to_string())).await
}

async fn versions(pool: &PgPool, id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM versions WHERE document_id = $1")
        .bind(id.parse::<Uuid>().unwrap())
        .fetch_one(pool)
        .await
        .unwrap()
}

/// `posts` with drafts and autosave, `notes` without drafts, and a global `site`.
async fn setup(pool: &PgPool) -> Router {
    let admin = admin_app(pool.clone()).await;
    let title = json!([{"name": "title", "type": "text"}]);
    for body in [
        json!({"slug": "posts", "versions": {"drafts": {"autosave": {"interval": 2000}}},
               "fields": title}),
        json!({"slug": "notes", "fields": title}),
        json!({"slug": "site", "kind": "global", "fields": title}),
    ] {
        ok(&admin, "POST", "/api/admin/collections", Some(body)).await;
    }
    admin
}

/// A new document of `slug` titled "A": its URL and what the create answered.
async fn made(admin: &Router, slug: &str) -> (String, Value) {
    let created = ok(
        admin,
        "POST",
        &format!("/api/{slug}"),
        Some(json!({"title": "A"})),
    )
    .await;
    (
        format!("/api/{slug}/{}", created["id"].as_str().unwrap()),
        created,
    )
}

fn at(v: &Value) -> String {
    v["updatedAt"].as_str().unwrap().to_owned()
}

fn assert_stale(res: &Res) {
    assert_problem(res, 409);
    assert_eq!(res.json["code"], "stale", "{}", res.json);
    assert_eq!(
        res.json["detail"],
        "This document changed since you read it."
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_matching_time_saves(pool: PgPool) {
    let admin = setup(&pool).await;
    for slug in ["posts", "notes"] {
        let (one, created) = made(&admin, slug).await;
        let res = patch_if(&admin, &one, &at(&created), json!({"title": "B"})).await;
        assert_eq!(res.status, 200, "{slug}: {}", res.json);
        assert_eq!(res.json["title"], "B");
        // The answer's time is the next precondition, and an instant however it's spelled.
        let next = at(&res.json);
        let spelled = next.strip_suffix('Z').expect("sent in UTC").to_owned() + "+00:00";
        let res = patch_if(&admin, &one, &spelled, json!({"title": "C"})).await;
        assert_eq!(res.status, 200, "{slug}: {}", res.json);
        // Kept to the millisecond, as a browser's `Date` keeps it, it still matches.
        let res = patch_if(&admin, &one, &to_ms(&at(&res.json)), json!({"title": "D"})).await;
        assert_eq!(res.status, 200, "{slug}: {}", res.json);
    }
}

/// `t`, a UTC time from a read, cut to the millisecond.
fn to_ms(t: &str) -> String {
    let (whole, frac) = t
        .strip_suffix('Z')
        .unwrap()
        .split_once('.')
        .unwrap_or((t, ""));
    format!("{whole}.{:0<3.3}Z", frac)
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_mismatched_time_is_409_stale_and_writes_nothing(pool: PgPool) {
    let admin = setup(&pool).await;
    for slug in ["posts", "notes"] {
        let (one, created) = made(&admin, slug).await;
        let id = created["id"].as_str().unwrap();
        let saved = ok(&admin, "PATCH", &one, Some(json!({"title": "B"}))).await;
        let before = versions(&pool, id).await;
        let res = patch_if(&admin, &one, &at(&created), json!({"title": "C"})).await;
        assert_stale(&res);
        let read = if slug == "posts" {
            format!("{one}?draft=true")
        } else {
            one
        };
        let now = ok(&admin, "GET", &read, None).await;
        assert_eq!(now["title"], "B", "{slug}");
        assert_eq!(now["updatedAt"], saved["updatedAt"], "{slug}");
        assert_eq!(versions(&pool, id).await, before, "{slug}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn no_header_is_todays_behaviour(pool: PgPool) {
    let admin = setup(&pool).await;
    let (one, _) = made(&admin, "posts").await;
    ok(&admin, "PATCH", &one, Some(json!({"title": "B"}))).await;
    // An `updatedAt` in the body is dropped, as before: no precondition.
    let res = call(
        &admin,
        "PATCH",
        &one,
        Some(json!({"title": "C", "updatedAt": "2000-01-01T00:00:00.000Z"})),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["title"], "C");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_malformed_header_is_400(pool: PgPool) {
    let admin = setup(&pool).await;
    let (one, created) = made(&admin, "posts").await;
    for (uri, bad) in [
        (one.as_str(), "yesterday"),
        (one.as_str(), "2026-12-05"),
        (one.as_str(), ""),
        ("/api/globals/site", "12:00"),
    ] {
        let res = patch_if(&admin, uri, bad, json!({"title": "B"})).await;
        assert_problem(&res, 400);
        assert_eq!(
            res.json["detail"], "`Tachyon-If-Updated-At` must be an RFC 3339 date-time",
            "{bad:?}"
        );
    }
    let now = ok(&admin, "GET", &format!("{one}?draft=true"), None).await;
    assert_eq!(now["updatedAt"], created["updatedAt"]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn autosave_checks_it_too(pool: PgPool) {
    let admin = setup(&pool).await;
    let (one, created) = made(&admin, "posts").await;
    let auto = format!("{one}?autosave=true");
    let saved = patch_if(&admin, &auto, &at(&created), json!({"title": "B"})).await;
    assert_eq!(saved.status, 200, "{}", saved.json);
    let res = patch_if(&admin, &auto, &at(&created), json!({"title": "C"})).await;
    assert_stale(&res);
    let res = patch_if(&admin, &auto, &at(&saved.json), json!({"title": "C"})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["title"], "C");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_global_checks_it_too(pool: PgPool) {
    let admin = setup(&pool).await;
    let site = "/api/globals/site";
    // Never saved: no time can match.
    let res = patch_if(
        &admin,
        site,
        "2026-12-05T10:00:00.000Z",
        json!({"title": "A"}),
    )
    .await;
    assert_stale(&res);
    assert!(ok(&admin, "GET", site, None).await["title"].is_null());
    let first = ok(&admin, "PATCH", site, Some(json!({"title": "A"}))).await;
    let second = patch_if(&admin, site, &at(&first), json!({"title": "B"})).await;
    assert_eq!(second.status, 200, "{}", second.json);
    let res = patch_if(&admin, site, &at(&first), json!({"title": "C"})).await;
    assert_stale(&res);
    assert_eq!(ok(&admin, "GET", site, None).await["title"], "B");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_write_between_read_and_lock_is_caught(pool: PgPool) {
    let admin = setup(&pool).await;
    let (one, created) = made(&admin, "posts").await;
    let id: Uuid = created["id"].as_str().unwrap().parse().unwrap();
    let pause = tachyon_api::pause_next_update(id);
    let first = tokio::spawn({
        let (admin, one, at) = (admin.clone(), one.clone(), at(&created));
        async move { patch_if(&admin, &one, &at, json!({"title": "B"})).await }
    });
    pause.reached().await;
    ok(&admin, "PATCH", &one, Some(json!({"title": "C"}))).await;
    pause.resume();
    assert_stale(&first.await.unwrap());
    let now = ok(&admin, "GET", &format!("{one}?draft=true"), None).await;
    assert_eq!(now["title"], "C");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn publish_moves_updated_at(pool: PgPool) {
    let admin = setup(&pool).await;
    let (one, created) = made(&admin, "posts").await;
    ok(&admin, "POST", &format!("{one}/publish"), None).await;
    let res = patch_if(&admin, &one, &at(&created), json!({"title": "B"})).await;
    assert_stale(&res);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_user_checks_it_too(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let body = json!({"email": "ed@example.com", "name": "Ed", "password": PASSWORD,
                      "role": "editor"});
    let created = ok(&admin, "POST", "/api/users", Some(body)).await;
    let one = format!("/api/users/{}", created["id"].as_str().unwrap());
    let fresh = patch_if(&admin, &one, &at(&created), json!({"name": "Eddie"})).await;
    assert_eq!(fresh.status, 200, "{}", fresh.json);
    assert_eq!(fresh.json["name"], "Eddie");
    let res = patch_if(
        &admin,
        &one,
        &at(&created),
        json!({"name": "Edward", "role": "author"}),
    )
    .await;
    assert_stale(&res);
    let now = ok(&admin, "GET", &one, None).await;
    assert_eq!(
        (&now["name"], &now["role"]),
        (&json!("Eddie"), &json!("editor"))
    );
    assert_eq!(now["updatedAt"], fresh.json["updatedAt"]);
    // A change kept outside the profile moves the time too, so it's caught the same way.
    let role = patch_if(&admin, &one, &at(&fresh.json), json!({"role": "author"})).await;
    assert_eq!(role.status, 200, "{}", role.json);
    assert_ne!(role.json["updatedAt"], fresh.json["updatedAt"]);
    let res = patch_if(&admin, &one, &at(&fresh.json), json!({"role": "viewer"})).await;
    assert_stale(&res);
    let now = ok(&admin, "GET", &one, None).await;
    assert_eq!(now["role"], "author");
    assert_eq!(now["updatedAt"], role.json["updatedAt"]);
    // Someone who can't change the account is refused as before: a 409 would say it moved.
    let other = app_as(&pool, "bo@example.com", "editor").await;
    let res = patch_if(&other, &one, &at(&created), json!({"name": "Bo"})).await;
    assert_problem(&res, 403);
}

/// An admin over an API with file storage under `base`, and an `images` upload collection.
async fn images(pool: &PgPool, base: &std::path::Path) -> Router {
    let (temp, root) = (base.join("spool"), base.join("store"));
    std::fs::create_dir_all(&temp).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    let storages = Storages::open(&BTreeMap::from([(
        "default".into(),
        StorageConfig::local(&root),
    )]))
    .unwrap();
    let options = Options {
        uploads: UploadsConfig {
            temp_dir: temp,
            storages: Arc::new(storages),
            ..UploadsConfig::default()
        },
        ..Options::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    let body = json!({"email": ADMIN, "name": "Ada", "password": PASSWORD});
    ok(&app, "POST", "/api/setup", Some(body)).await;
    let admin = signed_in(app, ADMIN).await;
    let images = json!({"slug": "images", "upload": true,
                        "fields": [{"name": "alt", "type": "text"}]});
    ok(&admin, "POST", "/api/admin/collections", Some(images)).await;
    admin
}

/// How many files there are anywhere under `dir`.
fn files_under(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .map(|p| if p.is_dir() { files_under(&p) } else { 1 })
        .sum()
}

async fn files_kept(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM files WHERE state <> 'gone'")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stale_file_replace_keeps_the_old_file(pool: PgPool) {
    let base = tempfile::tempdir().unwrap();
    let admin = images(&pool, base.path()).await;
    let old = png(2, 2);
    let created = upload(&admin, "POST", "/api/images", Some(&old), "a.png", None).await;
    assert_eq!(created.status, 201, "{}", created.json);
    let one = format!("/api/images/{}", created.json["id"].as_str().unwrap());
    let saved = ok(&admin, "PATCH", &one, Some(json!({"alt": "A"}))).await;
    let kept = files_kept(&pool).await;
    let store = base.path().join("store");
    let stored = files_under(&store);
    assert!(stored > 0, "the first upload is in the store");
    let (kind, body) = multipart(Some(&png(3, 3)), "b.png", None);
    let req = Request::builder()
        .method("PATCH")
        .uri(&one)
        .header("content-type", kind)
        .header(HEADER, at(&created.json));
    assert_stale(&send_body(&admin, req, Body::from(body)).await);
    let now = ok(&admin, "GET", &one, None).await;
    assert_eq!(now["updatedAt"], saved["updatedAt"]);
    assert_eq!(
        (&now["filename"], &now["width"]),
        (&json!("a.png"), &json!(2))
    );
    let served = now["url"]
        .as_str()
        .unwrap()
        .replace("http://localhost:3000", "");
    let req = Request::builder().method("GET").uri(served);
    let res = admin
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        bytes.as_ref(),
        old.as_slice(),
        "the old file is still served"
    );
    assert_eq!(files_kept(&pool).await, kept, "no new file is left behind");
    assert_eq!(files_under(&store), stored, "nor in storage");
}
