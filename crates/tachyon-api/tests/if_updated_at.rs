//! `Tachyon-If-Updated-At` on a collection's and a global's PATCH: the copy written must
//! still have the `updatedAt` the client last saw, judged under the row lock.

mod common;

use axum::Router;
use axum::http::Request;
use common::{Res, admin_app, assert_problem, send, send_with};
use serde_json::{Value, json};
use sqlx::PgPool;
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
