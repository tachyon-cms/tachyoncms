//! Document locks: `POST`, `GET` and `DELETE` on `/api/{collection}/{id}/lock` and
//! `/api/globals/{slug}/lock`.
#![allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]

mod common;

use std::time::{Duration, Instant};

use axum::Router;
use axum::http::Request;
use common::{
    Res, add_user, admin_app, app_as, assert_problem, db_now, send, send_with, signed_in, with_key,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Res {
    send(app, method, uri, body.map(|b| b.to_string()).as_deref()).await
}

async fn ok(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Value {
    let res = call(app, method, uri, body).await;
    assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    res.json
}

fn id_of(v: &Value) -> String {
    v["id"].as_str().unwrap().to_owned()
}

/// A lock route, with `token` as `Tachyon-Lock-Token` when there is one.
async fn lock(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: Option<&str>,
) -> Res {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(t) = token {
        req = req.header("tachyon-lock-token", t);
    }
    send_with(app, req, body.map(|b| b.to_string()).as_deref()).await
}

fn token(res: &Res) -> String {
    assert_eq!(res.status, 200, "{}", res.json);
    res.json["lockToken"].as_str().unwrap().to_owned()
}

fn time_of(v: &Value) -> OffsetDateTime {
    OffsetDateTime::parse(v.as_str().unwrap(), &Rfc3339).unwrap()
}

/// The API signed in as a new Editor named `name`, and their ID.
async fn editor_named(pool: &PgPool, name: &str) -> (Router, Uuid) {
    let email = format!("{name}@example.com");
    let id = add_user(pool, &email, "editor").await;
    sqlx::query(
        "UPDATE documents SET published = jsonb_set(published, '{name}', to_jsonb($2::text))
         WHERE id = $1",
    )
    .bind(id)
    .bind(name)
    .execute(pool)
    .await
    .unwrap();
    (signed_in_as(pool, name).await, id)
}

/// A new API signed in as the user named `name`.
async fn signed_in_as(pool: &PgPool, name: &str) -> Router {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    signed_in(app, &format!("{name}@example.com")).await
}

struct Posts {
    admin: Router,
    editor: Router,
    editor_id: Uuid,
    editor2: Router,
    editor2_id: Uuid,
    uri: String,
    id: String,
}

/// `posts`, with drafts, holding one document, and two Editors, "editor" and "editor2".
async fn posts(pool: &PgPool) -> Posts {
    posts_with(pool, &[]).await
}

/// `posts`, and `schemas` created by the Admin before the Editors sign in. A router loads
/// every schema when it's built and hears of a later change only through its listener, a
/// moment after it lands, so a test that needs one an Editor acts on makes it here.
async fn posts_with(pool: &PgPool, schemas: &[Value]) -> Posts {
    let admin = admin_app(pool.clone()).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(json!({"slug": "posts", "versions": {"drafts": true},
                    "fields": [{"name": "title", "type": "text"}]})),
    )
    .await;
    for schema in schemas {
        ok(
            &admin,
            "POST",
            "/api/admin/collections",
            Some(schema.clone()),
        )
        .await;
    }
    let id = id_of(&ok(&admin, "POST", "/api/posts", Some(json!({"title": "Hi"}))).await);
    let (editor, editor_id) = editor_named(pool, "editor").await;
    let (editor2, editor2_id) = editor_named(pool, "editor2").await;
    // Each router's start builds them, and a build waits on any open transaction.
    common::until_time_indexes(pool).await;
    Posts {
        admin,
        editor,
        editor_id,
        editor2,
        editor2_id,
        uri: format!("/api/posts/{id}/lock"),
        id,
    }
}

async fn rows(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM doc_locks")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Whether the one row's `token_hash` is the SHA-256 of `token`.
async fn hashed(pool: &PgPool, token: &str) -> bool {
    sqlx::query_scalar("SELECT token_hash = sha256(convert_to($1, 'UTF8')) FROM doc_locks")
        .bind(token)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_lock_token_is_not_a_bearer_credential(pool: PgPool) {
    let p = posts(&pool).await;
    let t = token(&lock(&p.editor, "POST", &p.uri, Some(json!({})), None).await);
    assert!(t.starts_with("tck_") && !t.starts_with("tcl_"), "{t}");
    let anyone = tachyon_api::router(pool.clone()).await.unwrap();
    let req = Request::builder()
        .method("GET")
        .uri(&p.uri)
        .header("authorization", format!("Bearer {t}"));
    assert_problem(&send_with(&anyone, req, None).await, 401);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_take_answers_a_token_and_until(pool: PgPool) {
    let p = posts(&pool).await;
    let res = lock(&p.editor, "POST", &p.uri, Some(json!({})), None).await;
    let t = token(&res);
    assert_eq!(res.headers["cache-control"], "no-store");
    assert!(t.starts_with("tck_"), "{t}");
    assert_eq!(t.len(), 4 + 43);
    let ahead = time_of(&res.json["until"]) - db_now(&pool).await;
    assert!(
        (Duration::from_secs(295)..=Duration::from_secs(301)).contains(&ahead.unsigned_abs()),
        "{ahead}"
    );
    assert!(hashed(&pool, &t).await);
    let stored: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM doc_locks")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_ne!(stored, t.as_bytes());
    // No body at all is `{}`.
    let res = lock(&p.editor2, "POST", &p.uri, None, None).await;
    assert_eq!(res.status, 409, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_same_token_renews(pool: PgPool) {
    let p = posts(&pool).await;
    let first = lock(&p.editor, "POST", &p.uri, Some(json!({})), None).await;
    let t = token(&first);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let again = lock(
        &p.editor,
        "POST",
        &p.uri,
        Some(json!({"lockToken": t})),
        None,
    )
    .await;
    assert_eq!(token(&again), t);
    assert!(time_of(&again.json["until"]) > time_of(&first.json["until"]));
    assert!(hashed(&pool, &t).await);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn another_take_is_refused_with_who(pool: PgPool) {
    let p = posts(&pool).await;
    token(&lock(&p.editor, "POST", &p.uri, Some(json!({})), None).await);
    let res = lock(&p.editor2, "POST", &p.uri, Some(json!({})), None).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "locked");
    assert_eq!(
        res.json["lockedBy"],
        json!({"id": p.editor_id, "name": "editor"})
    );
    time_of(&res.json["since"]);
    time_of(&res.json["lastActive"]);
    assert!(!res.json.to_string().contains("email"), "{}", res.json);
    assert!(
        !res.json.to_string().contains("@example.com"),
        "{}",
        res.json
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn your_own_second_take_is_refused_too(pool: PgPool) {
    let p = posts(&pool).await;
    token(&lock(&p.editor, "POST", &p.uri, Some(json!({})), None).await);
    let res = lock(&p.editor, "POST", &p.uri, Some(json!({})), None).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "locked");
    assert_eq!(res.json["lockedBy"]["id"], json!(p.editor_id));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn take_over_records_the_old_token(pool: PgPool) {
    let p = posts(&pool).await;
    let old = token(&lock(&p.editor, "POST", &p.uri, Some(json!({})), None).await);
    let new = token(
        &lock(
            &p.editor2,
            "POST",
            &p.uri,
            Some(json!({"takeOver": true})),
            None,
        )
        .await,
    );
    assert_ne!(old, new);
    assert!(hashed(&pool, &new).await);
    let renew = lock(
        &p.editor,
        "POST",
        &p.uri,
        Some(json!({"lockToken": old})),
        None,
    )
    .await;
    assert_problem(&renew, 409);
    assert_eq!(renew.json["code"], "lock_taken");
    assert_eq!(
        renew.json["takenBy"],
        json!({"id": p.editor2_id, "name": "editor2"})
    );
    let plain = lock(&p.editor, "POST", &p.uri, Some(json!({})), None).await;
    assert_problem(&plain, 409);
    assert_eq!(plain.json["code"], "locked");
    assert_eq!(plain.json["lockedBy"]["name"], "editor2");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn two_concurrent_first_takes_give_one_lock(pool: PgPool) {
    let p = posts(&pool).await;
    let (a, b) = tokio::join!(
        lock(&p.editor, "POST", &p.uri, Some(json!({})), None),
        lock(&p.editor2, "POST", &p.uri, Some(json!({})), None),
    );
    let (won, lost, winner) = match (a.status.as_u16(), b.status.as_u16()) {
        (200, 409) => (a, b, p.editor_id),
        (409, 200) => (b, a, p.editor2_id),
        s => panic!("{s:?}: {} {}", a.json, b.json),
    };
    assert_eq!(lost.json["code"], "locked");
    assert_eq!(lost.json["lockedBy"]["id"], json!(winner));
    assert_eq!(rows(&pool).await, 1);
    assert!(hashed(&pool, &token(&won)).await);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_lapsed_lock_is_absent(pool: PgPool) {
    let p = posts(&pool).await;
    token(&lock(&p.editor, "POST", &p.uri, Some(json!({})), None).await);
    sqlx::query("UPDATE doc_locks SET expires_at = now() - interval '1 hour'")
        .execute(&pool)
        .await
        .unwrap();
    let got = lock(&p.editor2, "GET", &p.uri, None, None).await;
    assert_eq!(got.json["lockedBy"], Value::Null, "{}", got.json);
    token(&lock(&p.editor2, "POST", &p.uri, Some(json!({})), None).await);
    let got = lock(&p.editor, "GET", &p.uri, None, None).await;
    assert_eq!(got.json["lockedBy"]["id"], json!(p.editor2_id));
    assert_eq!(rows(&pool).await, 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_release_with_an_old_token_frees_nothing(pool: PgPool) {
    let p = posts(&pool).await;
    let a = token(&lock(&p.editor, "POST", &p.uri, Some(json!({})), None).await);
    let b = token(
        &lock(
            &p.editor,
            "POST",
            &p.uri,
            Some(json!({"takeOver": true})),
            None,
        )
        .await,
    );
    let res = lock(&p.editor, "DELETE", &p.uri, None, Some(&a)).await;
    assert_eq!(res.status, 204, "{}", res.json);
    let res = lock(&p.editor, "DELETE", &p.uri, None, None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    let got = lock(&p.editor, "GET", &p.uri, None, Some(&b)).await;
    assert_eq!(got.json["lockedBy"]["id"], json!(p.editor_id));
    assert_eq!(got.json["yours"], true);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_release_with_the_token_frees_it(pool: PgPool) {
    let p = posts(&pool).await;
    let t = token(&lock(&p.editor, "POST", &p.uri, Some(json!({})), None).await);
    let res = lock(&p.editor, "DELETE", &p.uri, None, Some(&t)).await;
    assert_eq!(res.status, 204, "{}", res.json);
    let got = lock(&p.editor, "GET", &p.uri, None, Some(&t)).await;
    assert_eq!(
        got.json,
        json!({"lockedBy": null, "until": null, "yours": false})
    );
    assert_eq!(rows(&pool).await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn get_says_yours_only_with_the_token(pool: PgPool) {
    let p = posts(&pool).await;
    let res = lock(&p.editor, "POST", &p.uri, Some(json!({})), None).await;
    let t = token(&res);
    let got = lock(&p.editor, "GET", &p.uri, None, None).await;
    assert_eq!(got.status, 200, "{}", got.json);
    assert_eq!(
        got.json,
        json!({"lockedBy": {"id": p.editor_id, "name": "editor"},
               "until": res.json["until"], "yours": false})
    );
    let got = lock(&p.editor, "GET", &p.uri, None, Some("tck_nope")).await;
    assert_eq!(got.json["yours"], false);
    let got = lock(&p.editor, "GET", &p.uri, None, Some(&t)).await;
    assert_eq!(got.json["yours"], true);
    let got = lock(&p.editor2, "GET", &p.uri, None, None).await;
    assert_eq!(got.json["yours"], false);
    assert_eq!(got.json["lockedBy"]["name"], "editor");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_deleted_holder_is_still_named(pool: PgPool) {
    let p = posts(&pool).await;
    token(&lock(&p.editor, "POST", &p.uri, Some(json!({})), None).await);
    let res = call(
        &p.admin,
        "DELETE",
        &format!("/api/users/{}", p.editor_id),
        None,
    )
    .await;
    assert_eq!(res.status, 204, "{}", res.json);
    let got = lock(&p.editor2, "GET", &p.uri, None, None).await;
    assert_eq!(got.json["lockedBy"]["name"], "editor", "{}", got.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn lock_routes_need_update(pool: PgPool) {
    let p = posts(&pool).await;
    let t = token(&lock(&p.editor, "POST", &p.uri, Some(json!({})), None).await);
    let viewer = app_as(&pool, "viewer@example.com", "viewer").await;
    for method in ["POST", "GET", "DELETE"] {
        let res = lock(&viewer, method, &p.uri, Some(json!({})), Some(&t)).await;
        assert_problem(&res, 403);
        assert!(res.json.get("lockedBy").is_none(), "{}", res.json);
    }
    assert_eq!(rows(&pool).await, 1);

    // Anyone may read `pages`; only those who may change one see who is editing it.
    ok(
        &p.admin,
        "POST",
        "/api/admin/collections",
        Some(json!({"slug": "pages", "access": {"read": true},
                    "fields": [{"name": "title", "type": "text"}]})),
    )
    .await;
    let page = id_of(&ok(&p.admin, "POST", "/api/pages", Some(json!({"title": "P"}))).await);
    let anyone = tachyon_api::router(pool.clone()).await.unwrap();
    let res = lock(
        &anyone,
        "GET",
        &format!("/api/pages/{page}/lock"),
        None,
        None,
    )
    .await;
    assert_problem(&res, 401);

    // An Author changes only their own posts, and can't read another's draft: a 404.
    let author = app_as(&pool, "author@example.com", "author").await;
    for method in ["POST", "GET", "DELETE"] {
        let res = lock(&author, method, &p.uri, Some(json!({})), None).await;
        assert_problem(&res, 404);
        assert!(res.json.get("lockedBy").is_none(), "{}", res.json);
    }
    let mine = id_of(&ok(&author, "POST", "/api/posts", Some(json!({"title": "A"}))).await);
    token(
        &lock(
            &author,
            "POST",
            &format!("/api/posts/{mine}/lock"),
            None,
            None,
        )
        .await,
    );

    // A document that isn't there has no lock to take.
    let res = lock(
        &p.editor,
        "POST",
        &format!("/api/posts/{}/lock", Uuid::now_v7()),
        None,
        None,
    )
    .await;
    assert_problem(&res, 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn locking_off_is_a_404_coded(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(json!({"slug": "notes", "lockDocuments": false,
                    "fields": [{"name": "title", "type": "text"}]})),
    )
    .await;
    let id = id_of(&ok(&admin, "POST", "/api/notes", Some(json!({"title": "N"}))).await);
    for method in ["POST", "GET", "DELETE"] {
        let res = lock(&admin, method, &format!("/api/notes/{id}/lock"), None, None).await;
        assert_problem(&res, 404);
        assert_eq!(res.json["code"], "locking_off");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn users_have_no_lock_route(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let user = add_user(&pool, "ed@example.com", "editor").await;
    for method in ["POST", "GET", "DELETE"] {
        let res = lock(
            &admin,
            method,
            &format!("/api/users/{user}/lock"),
            None,
            None,
        )
        .await;
        assert_eq!(res.status, 404, "{}", res.json);
    }
    assert_eq!(rows(&pool).await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_global_locks_the_same_way(pool: PgPool) {
    let p = posts_with(
        &pool,
        &[json!({"slug": "site", "kind": "global",
                    "fields": [{"name": "title", "type": "text"}]})],
    )
    .await;
    let uri = "/api/globals/site/lock";
    let a = token(&lock(&p.editor, "POST", uri, None, None).await);
    let res = lock(&p.editor2, "POST", uri, Some(json!({})), None).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["lockedBy"]["name"], "editor");
    let b = token(
        &lock(
            &p.editor2,
            "POST",
            uri,
            Some(json!({"takeOver": true})),
            None,
        )
        .await,
    );
    let res = lock(&p.editor, "POST", uri, Some(json!({"lockToken": a})), None).await;
    assert_eq!(res.json["code"], "lock_taken", "{}", res.json);
    assert_eq!(
        lock(&p.editor, "DELETE", uri, None, Some(&a)).await.status,
        204
    );
    let got = lock(&p.editor2, "GET", uri, None, Some(&b)).await;
    assert_eq!(got.json["lockedBy"]["name"], "editor2");
    assert_eq!(got.json["yours"], true);
    assert_eq!(
        lock(&p.editor2, "DELETE", uri, None, Some(&b)).await.status,
        204
    );
    assert_eq!(rows(&pool).await, 0);
    let viewer = app_as(&pool, "viewer@example.com", "viewer").await;
    assert_problem(&lock(&viewer, "GET", uri, None, None).await, 403);
    let res = lock(&p.editor, "POST", "/api/globals/nope/lock", None, None).await;
    assert_eq!(res.status, 404);
}

/// Holds every lock row `FOR UPDATE` on a transaction of its own until it ends.
async fn hold_row(pool: &PgPool) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM doc_locks FOR UPDATE")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx
}

fn busy(res: &Res, started: Instant) {
    assert_problem(res, 503);
    assert_eq!(res.json["code"], "busy");
    assert_eq!(res.headers["retry-after"], "1");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_lock_held_past_two_seconds_is_busy(pool: PgPool) {
    let p = posts(&pool).await;
    let t = token(&lock(&p.editor, "POST", &p.uri, Some(json!({})), None).await);
    let held = hold_row(&pool).await;
    let started = Instant::now();
    let res = lock(
        &p.editor,
        "POST",
        &p.uri,
        Some(json!({"lockToken": t})),
        None,
    )
    .await;
    busy(&res, started);
    held.rollback().await.unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_release_is_busy_but_get_never_waits(pool: PgPool) {
    let p = posts(&pool).await;
    let t = token(&lock(&p.editor, "POST", &p.uri, Some(json!({})), None).await);
    let held = hold_row(&pool).await;
    let started = Instant::now();
    busy(
        &lock(&p.editor, "DELETE", &p.uri, None, Some(&t)).await,
        started,
    );
    // `GET` decides nothing, so it reads without a row lock and answers at once.
    let started = Instant::now();
    let got = lock(&p.editor, "GET", &p.uri, None, Some(&t)).await;
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(got.json["yours"], true, "{}", got.json);
    held.rollback().await.unwrap();
    assert_eq!(rows(&pool).await, 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_lock_take_never_waits_on_a_document_write(pool: PgPool) {
    let p = posts(&pool).await;
    let mut held = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM documents WHERE id = $1::uuid FOR UPDATE")
        .bind(&p.id)
        .execute(&mut *held)
        .await
        .unwrap();
    let started = Instant::now();
    token(&lock(&p.editor, "POST", &p.uri, Some(json!({})), None).await);
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    held.rollback().await.unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn trash_and_purge_drop_the_lock(pool: PgPool) {
    let p = posts(&pool).await;
    token(&lock(&p.editor, "POST", &p.uri, Some(json!({})), None).await);
    let res = call(&p.editor2, "DELETE", &format!("/api/posts/{}", p.id), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_eq!(rows(&pool).await, 0);
    // Trashed, a document has no lock to take, see or free.
    for method in ["POST", "GET", "DELETE"] {
        let res = lock(&p.editor, method, &p.uri, None, Some("tck_x")).await;
        assert_problem(&res, 404);
    }

    // A row left on a trashed document (as before this route dropped it) goes at its purge.
    let other = id_of(&ok(&p.admin, "POST", "/api/posts", Some(json!({"title": "B"}))).await);
    let uri = format!("/api/posts/{other}/lock");
    token(&lock(&p.editor, "POST", &uri, None, None).await);
    ok(&p.admin, "DELETE", &format!("/api/posts/{other}"), None).await;
    sqlx::query(
        "INSERT INTO doc_locks (id, tenant_id, collection, doc_id, user_id, token_hash,
                                taken_at, renewed_at, expires_at)
         SELECT gen_random_uuid(), tenant_id, 'posts', id, $2, '\\x00', now(), now(),
                now() + interval '5 minutes'
         FROM documents WHERE id = $1::uuid",
    )
    .bind(&other)
    .bind(p.editor_id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(rows(&pool).await, 1);
    let res = call(
        &p.admin,
        "DELETE",
        &format!("/api/posts/trash/{other}"),
        None,
    )
    .await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_eq!(rows(&pool).await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_bad_body_is_a_400(pool: PgPool) {
    let p = posts(&pool).await;
    for body in [json!({"lockToken": 5}), json!({"extra": 1}), json!([])] {
        let res = lock(&p.editor, "POST", &p.uri, Some(body), None).await;
        assert_problem(&res, 400);
    }
    let res = send(&p.editor, "POST", &p.uri, Some("{")).await;
    assert_problem(&res, 400);
    assert_eq!(rows(&pool).await, 0);
}

/// A refusal for each lock route on `uri`, with no word of who holds it.
async fn refused(app: &Router, uri: &str, token: &str) {
    for method in ["POST", "GET", "DELETE"] {
        let res = lock(
            app,
            method,
            uri,
            Some(json!({"takeOver": true})),
            Some(token),
        )
        .await;
        assert_problem(&res, 403);
        assert!(res.json.get("lockedBy").is_none(), "{method}: {}", res.json);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_filtered_update_rule_refuses_a_lock(pool: PgPool) {
    let p = posts(&pool).await;
    let stage = json!({"name": "stage", "type": "select", "options": ["open", "closed"]});
    let open = json!({"update": {"stage": "open"}});
    ok(
        &p.admin,
        "POST",
        "/api/admin/collections",
        Some(json!({"slug": "tasks", "access": open, "fields": [stage]})),
    )
    .await;
    for slug in ["site", "unsaved"] {
        ok(
            &p.admin,
            "POST",
            "/api/admin/collections",
            Some(json!({"slug": slug, "kind": "global", "access": open, "fields": [stage]})),
        )
        .await;
    }
    ok(
        &p.admin,
        "PATCH",
        "/api/globals/site",
        Some(json!({"stage": "closed"})),
    )
    .await;
    let closed = id_of(
        &ok(
            &p.admin,
            "POST",
            "/api/tasks",
            Some(json!({"stage": "closed"})),
        )
        .await,
    );
    let open_task = id_of(
        &ok(
            &p.admin,
            "POST",
            "/api/tasks",
            Some(json!({"stage": "open"})),
        )
        .await,
    );
    let (editor, _) = editor_named(&pool, "editor3").await;
    // Held by the Admin, whom the filtered caller must never learn of.
    let uris = [
        format!("/api/tasks/{closed}/lock"),
        "/api/globals/site/lock".to_owned(),
        "/api/globals/unsaved/lock".to_owned(),
    ];
    for uri in &uris {
        let t = token(&lock(&p.admin, "POST", uri, None, None).await);
        refused(&editor, uri, &t).await;
    }
    assert_eq!(rows(&pool).await, 3);
    // Where the rule matches, the lock is theirs to take.
    token(
        &lock(
            &editor,
            "POST",
            &format!("/api/tasks/{open_task}/lock"),
            None,
            None,
        )
        .await,
    );
    ok(
        &p.admin,
        "PATCH",
        "/api/globals/site",
        Some(json!({"stage": "open"})),
    )
    .await;
    let res = lock(&editor, "POST", "/api/globals/site/lock", None, None).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["lockedBy"]["name"], "Ada");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_rule_on_users_name_withholds_the_holder(pool: PgPool) {
    let p = posts(&pool).await;
    token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    let mut schema =
        ok(&p.admin, "GET", "/api/admin/collections/users", None).await["schema"].clone();
    for f in schema["fields"].as_array_mut().unwrap() {
        if f["name"] == "name" {
            f["access"] = json!({"read": {"role": "admin"}});
        }
    }
    ok(
        &p.admin,
        "PUT",
        "/api/admin/collections/users",
        Some(json!({"schema": schema})),
    )
    .await;
    // Signed in after the change, so its schemas have it.
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    let editor2 = signed_in(app, "editor2@example.com").await;
    let res = lock(&editor2, "POST", &p.uri, None, None).await;
    assert_problem(&res, 409);
    assert_eq!(
        res.json["lockedBy"],
        json!({"id": p.editor_id, "name": null})
    );
    assert_eq!(res.json["detail"], "Someone is editing this.");
    let got = lock(&editor2, "GET", &p.uri, None, None).await;
    assert_eq!(got.json["lockedBy"]["name"], Value::Null, "{}", got.json);
    let res = write(
        &editor2,
        "PATCH",
        &format!("/api/posts/{}", p.id),
        Some(json!({"title": "B"})),
        &[IF_NOT_LOCKED],
    )
    .await;
    assert_problem(&res, 423);
    assert_eq!(res.json["detail"], "Someone else is editing this document.");
    assert_eq!(res.json["lockedBy"]["name"], Value::Null, "{}", res.json);
}

/// A 409's body, which names the holder and never carries a token.
fn no_token(res: &Res, tokens: &[&str]) {
    assert_problem(res, 409);
    let body = res.json.to_string();
    assert!(!body.contains("lockToken"), "{body}");
    for t in tokens {
        assert!(!body.contains(t), "{body}");
    }
}

async fn lapse(pool: &PgPool) {
    sqlx::query("UPDATE doc_locks SET expires_at = now() - interval '1 hour'")
        .execute(pool)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_renew_after_the_lock_lapsed_is_a_new_take(pool: PgPool) {
    let p = posts(&pool).await;
    let t = token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    lapse(&pool).await;
    let res = lock(
        &p.editor,
        "POST",
        &p.uri,
        Some(json!({"lockToken": t})),
        None,
    )
    .await;
    let fresh = token(&res);
    assert_ne!(fresh, t);
    assert_eq!(res.headers["cache-control"], "no-store");
    assert!(hashed(&pool, &fresh).await);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_displaced_token_after_a_release_takes_afresh(pool: PgPool) {
    let p = posts(&pool).await;
    let a = token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    let b = token(
        &lock(
            &p.editor2,
            "POST",
            &p.uri,
            Some(json!({"takeOver": true})),
            None,
        )
        .await,
    );
    assert_eq!(
        lock(&p.editor2, "DELETE", &p.uri, None, Some(&b))
            .await
            .status,
        204
    );
    let fresh = token(
        &lock(
            &p.editor,
            "POST",
            &p.uri,
            Some(json!({"lockToken": a})),
            None,
        )
        .await,
    );
    assert_ne!(fresh, a);
    assert!(hashed(&pool, &fresh).await);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_takeover_of_a_lapsed_lock_records_no_old_token(pool: PgPool) {
    let p = posts(&pool).await;
    let a = token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    lapse(&pool).await;
    let b = token(
        &lock(
            &p.editor2,
            "POST",
            &p.uri,
            Some(json!({"takeOver": true})),
            None,
        )
        .await,
    );
    let from: Option<Vec<u8>> = sqlx::query_scalar("SELECT taken_from_token_hash FROM doc_locks")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(from, None);
    // A lapsed take wasn't taken over, so its token hears `locked`.
    let res = lock(
        &p.editor,
        "POST",
        &p.uri,
        Some(json!({"lockToken": a})),
        None,
    )
    .await;
    no_token(&res, &[&a, &b]);
    assert_eq!(res.json["code"], "locked");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn only_the_last_displaced_token_hears_lock_taken(pool: PgPool) {
    let p = posts(&pool).await;
    let a = token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    let b = token(
        &lock(
            &p.editor2,
            "POST",
            &p.uri,
            Some(json!({"takeOver": true})),
            None,
        )
        .await,
    );
    let c = token(
        &lock(
            &p.admin,
            "POST",
            &p.uri,
            Some(json!({"takeOver": true})),
            None,
        )
        .await,
    );
    let res = lock(
        &p.editor2,
        "POST",
        &p.uri,
        Some(json!({"lockToken": b})),
        None,
    )
    .await;
    no_token(&res, &[&a, &b, &c]);
    assert_eq!(res.json["code"], "lock_taken");
    assert_eq!(res.json["takenBy"]["name"], "Ada");
    // The row keeps one old token: the first holder's is just another take's.
    let res = lock(
        &p.editor,
        "POST",
        &p.uri,
        Some(json!({"lockToken": a})),
        None,
    )
    .await;
    no_token(&res, &[&a, &b, &c]);
    assert_eq!(res.json["code"], "locked");
    assert_eq!(res.json["lockedBy"]["name"], "Ada");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_global_lock_route_is_busy_too(pool: PgPool) {
    let p = posts_with(
        &pool,
        &[json!({"slug": "site", "kind": "global",
                    "fields": [{"name": "title", "type": "text"}]})],
    )
    .await;
    let uri = "/api/globals/site/lock";
    let t = token(&lock(&p.editor, "POST", uri, None, None).await);
    let held = hold_row(&pool).await;
    for (method, body) in [("POST", Some(json!({"lockToken": t}))), ("DELETE", None)] {
        let started = Instant::now();
        busy(&lock(&p.editor, method, uri, body, Some(&t)).await, started);
    }
    held.rollback().await.unwrap();
    assert_eq!(rows(&pool).await, 1);
}

/// A write sending `headers`.
async fn write(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    headers: &[(&str, &str)],
) -> Res {
    let mut req = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    send_with(app, req, body.map(|b| b.to_string()).as_deref()).await
}

const IF_NOT_LOCKED: (&str, &str) = ("tachyon-if-not-locked", "true");

/// A 423 naming "editor" as the holder.
fn locked_by_editor(res: &Res, editor: Uuid) {
    assert_problem(res, 423);
    assert_eq!(res.json["code"], "locked");
    assert_eq!(res.json["detail"], "editor is editing this document.");
    assert_eq!(res.json["lockedBy"]["name"], "editor");
    assert_eq!(res.json["lockedBy"]["id"], editor.to_string());
}

async fn draft_title(app: &Router, id: &str) -> Value {
    ok(app, "GET", &format!("/api/posts/{id}?draft=true"), None).await["title"].clone()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn without_the_header_a_write_lands_as_before(pool: PgPool) {
    let p = posts(&pool).await;
    token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    let doc = format!("/api/posts/{}", p.id);
    let res = write(&p.editor2, "PATCH", &doc, Some(json!({"title": "B"})), &[]).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let other = id_of(&ok(&p.admin, "POST", "/api/posts", Some(json!({"title": "C"}))).await);
    token(
        &lock(
            &p.editor,
            "POST",
            &format!("/api/posts/{other}/lock"),
            None,
            None,
        )
        .await,
    );
    let res = write(
        &p.editor2,
        "DELETE",
        &format!("/api/posts/{other}"),
        None,
        &[],
    )
    .await;
    assert_eq!(res.status, 204, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn with_the_header_a_held_document_refuses(pool: PgPool) {
    let p = posts(&pool).await;
    token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    let doc = format!("/api/posts/{}", p.id);
    let res = write(
        &p.editor2,
        "PATCH",
        &doc,
        Some(json!({"title": "B"})),
        &[IF_NOT_LOCKED],
    )
    .await;
    locked_by_editor(&res, p.editor_id);
    assert_eq!(draft_title(&p.admin, &p.id).await, "Hi");
    // A token that isn't the holder's is refused all the same.
    let res = write(
        &p.editor2,
        "PATCH",
        &doc,
        Some(json!({"title": "B"})),
        &[IF_NOT_LOCKED, ("tachyon-lock-token", "tck_not_it")],
    )
    .await;
    locked_by_editor(&res, p.editor_id);
    assert_eq!(draft_title(&p.admin, &p.id).await, "Hi");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn with_the_header_a_held_document_isnt_trashed(pool: PgPool) {
    let p = posts(&pool).await;
    token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    let doc = format!("/api/posts/{}", p.id);
    let res = write(&p.editor2, "DELETE", &doc, None, &[IF_NOT_LOCKED]).await;
    locked_by_editor(&res, p.editor_id);
    assert_eq!(draft_title(&p.admin, &p.id).await, "Hi", "still there");
    // Without the header it goes to the trash, lock and all.
    let res = write(&p.editor2, "DELETE", &doc, None, &[]).await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_eq!(rows(&pool).await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_holders_token_writes(pool: PgPool) {
    let p = posts(&pool).await;
    let t = token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    let res = write(
        &p.editor,
        "PATCH",
        &format!("/api/posts/{}", p.id),
        Some(json!({"title": "Mine"})),
        &[IF_NOT_LOCKED, ("tachyon-lock-token", &t)],
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(draft_title(&p.admin, &p.id).await, "Mine");
    // Writing keeps the lock: only a release or a lapse frees it.
    assert_eq!(rows(&pool).await, 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_lapsed_lock_lets_the_write_through(pool: PgPool) {
    let p = posts(&pool).await;
    token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    lapse(&pool).await;
    let res = write(
        &p.editor2,
        "PATCH",
        &format!("/api/posts/{}", p.id),
        Some(json!({"title": "B"})),
        &[IF_NOT_LOCKED],
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = write(
        &p.editor2,
        "DELETE",
        &format!("/api/posts/{}", p.id),
        None,
        &[IF_NOT_LOCKED],
    )
    .await;
    assert_eq!(res.status, 204, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_refused_trash_leaves_the_document_and_the_lock(pool: PgPool) {
    let p = posts(&pool).await;
    let t = token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    let doc = format!("/api/posts/{}", p.id);
    let res = write(&p.editor2, "DELETE", &doc, None, &[IF_NOT_LOCKED]).await;
    locked_by_editor(&res, p.editor_id);
    assert_eq!(draft_title(&p.admin, &p.id).await, "Hi");
    let got = lock(&p.editor, "GET", &p.uri, None, Some(&t)).await;
    assert_eq!(got.json["lockedBy"]["name"], "editor", "{}", got.json);
    assert_eq!(got.json["yours"], true);
    // The holder's own trash goes through, and takes the lock with it.
    let res = write(
        &p.editor,
        "DELETE",
        &doc,
        None,
        &[IF_NOT_LOCKED, ("tachyon-lock-token", &t)],
    )
    .await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_eq!(rows(&pool).await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_refused_trash_of_a_hidden_document_says_nothing_of_the_lock(pool: PgPool) {
    let p = posts_with(
        &pool,
        &[json!({"slug": "notes", "fields": [
            {"name": "post", "type": "relationship", "relationTo": "posts"}]})],
    )
    .await;
    token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    let doc = format!("/api/posts/{}", p.id);
    // A document something links to is refused for that first, as without the header.
    ok(&p.admin, "POST", &format!("{doc}/publish"), None).await;
    ok(&p.admin, "POST", "/api/notes", Some(json!({"post": p.id}))).await;
    let res = write(&p.editor2, "DELETE", &doc, None, &[IF_NOT_LOCKED]).await;
    assert_problem(&res, 409);
    assert_ne!(res.json["code"], "locked", "{}", res.json);
    let missing = format!("/api/posts/{}", Uuid::new_v4());
    let res = write(&p.editor2, "DELETE", &missing, None, &[IF_NOT_LOCKED]).await;
    assert_problem(&res, 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_global_patch_checks_too(pool: PgPool) {
    let p = posts_with(
        &pool,
        &[json!({"slug": "site", "kind": "global",
                    "fields": [{"name": "title", "type": "text"}]})],
    )
    .await;
    let (uri, global) = ("/api/globals/site/lock", "/api/globals/site");
    let t = token(&lock(&p.editor, "POST", uri, None, None).await);
    // Never saved: its first save checks as an update does.
    let res = write(
        &p.editor2,
        "PATCH",
        global,
        Some(json!({"title": "B"})),
        &[IF_NOT_LOCKED],
    )
    .await;
    locked_by_editor(&res, p.editor_id);
    assert_eq!(ok(&p.admin, "GET", global, None).await.get("title"), None);
    let res = write(
        &p.editor,
        "PATCH",
        global,
        Some(json!({"title": "A"})),
        &[IF_NOT_LOCKED, ("tachyon-lock-token", &t)],
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = write(
        &p.editor2,
        "PATCH",
        global,
        Some(json!({"title": "B"})),
        &[IF_NOT_LOCKED],
    )
    .await;
    locked_by_editor(&res, p.editor_id);
    assert_eq!(ok(&p.admin, "GET", global, None).await["title"], "A");
    let res = write(
        &p.editor2,
        "PATCH",
        global,
        Some(json!({"title": "B"})),
        &[],
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_header_value_other_than_true_is_a_400(pool: PgPool) {
    let p = posts(&pool).await;
    let doc = format!("/api/posts/{}", p.id);
    ok(
        &p.admin,
        "POST",
        "/api/admin/collections",
        Some(json!({"slug": "site", "kind": "global",
                    "fields": [{"name": "title", "type": "text"}]})),
    )
    .await;
    for (method, uri) in [
        ("PATCH", doc.as_str()),
        ("DELETE", &doc),
        ("PATCH", "/api/globals/site"),
    ] {
        let res = write(
            &p.admin,
            method,
            uri,
            Some(json!({"title": "B"})),
            &[("tachyon-if-not-locked", "yes")],
        )
        .await;
        assert_problem(&res, 400);
        assert!(
            res.json["detail"]
                .as_str()
                .unwrap()
                .contains("`Tachyon-If-Not-Locked` must be true"),
            "{}",
            res.json
        );
    }
    assert_eq!(draft_title(&p.admin, &p.id).await, "Hi");
    // Any case of `true` is `true`.
    let res = write(
        &p.admin,
        "PATCH",
        &doc,
        Some(json!({"title": "B"})),
        &[("tachyon-if-not-locked", "TRUE")],
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(draft_title(&p.admin, &p.id).await, "B");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn locking_off_never_refuses(pool: PgPool) {
    let p = posts(&pool).await;
    token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    ok(
        &p.admin,
        "PUT",
        "/api/admin/collections/posts",
        Some(
            json!({"schema": {"slug": "posts", "versions": {"drafts": true},
                               "lockDocuments": false,
                               "fields": [{"name": "title", "type": "text"}]}}),
        ),
    )
    .await;
    // Signed in after the change, so its schemas have it.
    let editor2 = signed_in_as(&pool, "editor2").await;
    // The row from before locking went off is still live, and counts for nothing.
    assert_eq!(rows(&pool).await, 1);
    let doc = format!("/api/posts/{}", p.id);
    let res = write(
        &editor2,
        "PATCH",
        &doc,
        Some(json!({"title": "B"})),
        &[IF_NOT_LOCKED],
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = write(&editor2, "DELETE", &doc, None, &[IF_NOT_LOCKED]).await;
    assert_eq!(res.status, 204, "{}", res.json);
    // Users never lock: the header changes nothing for them.
    let user = add_user(&pool, "u@example.com", "editor").await;
    let res = write(
        &p.admin,
        "PATCH",
        &format!("/api/users/{user}"),
        Some(json!({"name": "U"})),
        &[IF_NOT_LOCKED],
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_check_waits_for_the_row_lock(pool: PgPool) {
    let p = posts(&pool).await;
    let mut held = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM documents WHERE id = $1::uuid FOR UPDATE")
        .bind(&p.id)
        .execute(&mut *held)
        .await
        .unwrap();
    let editor2 = p.editor2.clone();
    let doc = format!("/api/posts/{}", p.id);
    let patch = tokio::spawn(async move {
        write(
            &editor2,
            "PATCH",
            &doc,
            Some(json!({"title": "B"})),
            &[IF_NOT_LOCKED],
        )
        .await
    });
    // `update_in`'s row lock, the first read of the PATCH that waits on it.
    common::until_lock_wait(&pool, "%FOR NO KEY UPDATE%").await;
    // Lock routes never wait on a document's row [B9].
    token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    held.rollback().await.unwrap();
    let res = patch.await.unwrap();
    locked_by_editor(&res, p.editor_id);
    assert_eq!(draft_title(&p.admin, &p.id).await, "Hi");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_trash_checks_after_the_row_lock_too(pool: PgPool) {
    let p = posts(&pool).await;
    let mut held = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM documents WHERE id = $1::uuid FOR UPDATE")
        .bind(&p.id)
        .execute(&mut *held)
        .await
        .unwrap();
    let editor2 = p.editor2.clone();
    let doc = format!("/api/posts/{}", p.id);
    let trash =
        tokio::spawn(async move { write(&editor2, "DELETE", &doc, None, &[IF_NOT_LOCKED]).await });
    // The trash's own row lock, taken before it reads the lock.
    common::until_lock_wait(&pool, "%SELECT 1 AS%FROM documents%").await;
    token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    held.rollback().await.unwrap();
    let res = trash.await.unwrap();
    locked_by_editor(&res, p.editor_id);
    assert_eq!(draft_title(&p.admin, &p.id).await, "Hi");
    assert_eq!(rows(&pool).await, 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_trash_by_who_may_not_update_withholds_the_holder(pool: PgPool) {
    let p = posts_with(
        &pool,
        &[
            json!({"slug": "pages", "access": {"update": {"frozen": {"equals": false}}},
                    "fields": [{"name": "title", "type": "text"},
                               {"name": "frozen", "type": "checkbox"}]}),
        ],
    )
    .await;
    let page = id_of(
        &ok(
            &p.admin,
            "POST",
            "/api/pages",
            Some(json!({"title": "P", "frozen": false})),
        )
        .await,
    );
    let uri = format!("/api/pages/{page}");
    token(&lock(&p.editor, "POST", &format!("{uri}/lock"), None, None).await);
    // Frozen, it may still be trashed by an Editor, but no longer changed.
    ok(&p.admin, "PATCH", &uri, Some(json!({"frozen": true}))).await;
    let res = write(&p.editor2, "DELETE", &uri, None, &[IF_NOT_LOCKED]).await;
    assert_problem(&res, 423);
    assert_eq!(res.json["code"], "locked");
    assert_eq!(res.json["detail"], "Someone else is editing this document.");
    assert_eq!(res.json["lockedBy"], Value::Null, "{}", res.json);
    let body = res.json.to_string();
    assert!(!body.contains(&p.editor_id.to_string()), "{body}");
    assert_eq!(call(&p.admin, "GET", &uri, None).await.status, 200);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_write_that_changes_nothing_is_refused_too(pool: PgPool) {
    let p = posts_with(
        &pool,
        &[json!({"slug": "site", "kind": "global",
                    "fields": [{"name": "title", "type": "text"}]})],
    )
    .await;
    token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    let doc = format!("/api/posts/{}?skipUnchanged=true", p.id);
    let res = write(
        &p.editor2,
        "PATCH",
        &doc,
        Some(json!({"title": "Hi"})),
        &[IF_NOT_LOCKED],
    )
    .await;
    locked_by_editor(&res, p.editor_id);
    // Without the header it answers the stored copy, as before.
    let res = write(&p.editor2, "PATCH", &doc, Some(json!({"title": "Hi"})), &[]).await;
    assert_eq!(res.status, 200, "{}", res.json);

    ok(
        &p.admin,
        "PATCH",
        "/api/globals/site",
        Some(json!({"title": "A"})),
    )
    .await;
    token(&lock(&p.editor, "POST", "/api/globals/site/lock", None, None).await);
    let res = write(
        &p.editor2,
        "PATCH",
        "/api/globals/site?skipUnchanged=true",
        Some(json!({"title": "A"})),
        &[IF_NOT_LOCKED],
    )
    .await;
    locked_by_editor(&res, p.editor_id);
}

/// A day from now, as a schedule takes it.
fn tomorrow() -> String {
    (OffsetDateTime::now_utc() + time::Duration::days(1))
        .replace_nanosecond(0)
        .unwrap()
        .format(&Rfc3339)
        .unwrap()
}

/// The ID of the oldest version of the document at `doc`.
async fn first_version(app: &Router, doc: &str) -> String {
    let list = ok(app, "GET", &format!("{doc}/versions"), None).await;
    let docs = list["docs"].as_array().unwrap();
    id_of(docs.last().unwrap())
}

async fn versions_of(pool: &PgPool, id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM versions WHERE document_id = $1::uuid")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn every_document_write_respects_the_header(pool: PgPool) {
    let p = posts(&pool).await;
    let doc = format!("/api/posts/{}", p.id);
    ok(&p.admin, "PATCH", &doc, Some(json!({"title": "Two"}))).await;
    let vid = first_version(&p.admin, &doc).await;
    let t = token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    let writes = [
        ("POST", format!("{doc}/publish"), None),
        ("POST", format!("{doc}/unpublish"), None),
        (
            "PUT",
            format!("{doc}/schedule"),
            Some(json!({"publishAt": tomorrow()})),
        ),
        ("DELETE", format!("{doc}/schedule"), None),
        ("POST", format!("{doc}/versions/{vid}/restore"), None),
    ];
    for (method, uri, body) in &writes {
        let res = write(&p.editor2, method, uri, body.clone(), &[IF_NOT_LOCKED]).await;
        locked_by_editor(&res, p.editor_id);
        let res = write(
            &p.editor,
            method,
            uri,
            body.clone(),
            &[IF_NOT_LOCKED, ("tachyon-lock-token", &t)],
        )
        .await;
        assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
        if let Some(doc) = uri.strip_suffix("/unpublish") {
            ok(&p.admin, "POST", &format!("{doc}/publish"), None).await;
        }
        let res = write(&p.editor2, method, uri, body.clone(), &[]).await;
        assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_refused_restore_records_no_version(pool: PgPool) {
    let p = posts(&pool).await;
    let doc = format!("/api/posts/{}", p.id);
    ok(&p.admin, "PATCH", &doc, Some(json!({"title": "Two"}))).await;
    let vid = first_version(&p.admin, &doc).await;
    token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    let before = versions_of(&pool, &p.id).await;
    let restore = format!("{doc}/versions/{vid}/restore");
    let res = write(&p.editor2, "POST", &restore, None, &[IF_NOT_LOCKED]).await;
    locked_by_editor(&res, p.editor_id);
    assert_eq!(versions_of(&pool, &p.id).await, before);
    assert_eq!(draft_title(&p.admin, &p.id).await, "Two");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn global_publish_and_restore_respect_it(pool: PgPool) {
    let p = posts_with(
        &pool,
        &[
            json!({"slug": "site", "kind": "global", "versions": {"drafts": true},
                    "fields": [{"name": "title", "type": "text"}]}),
        ],
    )
    .await;
    let global = "/api/globals/site";
    ok(&p.admin, "PATCH", global, Some(json!({"title": "A"}))).await;
    ok(&p.admin, "PATCH", global, Some(json!({"title": "B"}))).await;
    let vid = first_version(&p.admin, global).await;
    let t = token(&lock(&p.editor, "POST", "/api/globals/site/lock", None, None).await);
    let writes = [
        format!("{global}/publish"),
        format!("{global}/unpublish"),
        format!("{global}/versions/{vid}/restore"),
    ];
    for uri in &writes {
        let res = write(&p.editor2, "POST", uri, None, &[IF_NOT_LOCKED]).await;
        locked_by_editor(&res, p.editor_id);
        let res = write(
            &p.editor,
            "POST",
            uri,
            None,
            &[IF_NOT_LOCKED, ("tachyon-lock-token", &t)],
        )
        .await;
        assert!(res.status.is_success(), "{uri}: {}", res.json);
        if let Some(doc) = uri.strip_suffix("/unpublish") {
            ok(&p.admin, "POST", &format!("{doc}/publish"), None).await;
        }
        let res = write(&p.editor2, "POST", uri, None, &[]).await;
        assert!(res.status.is_success(), "{uri}: {}", res.json);
    }
    let schedule = format!("{global}/schedule");
    let body = json!({"publishAt": tomorrow()});
    let res = write(
        &p.editor2,
        "PUT",
        &schedule,
        Some(body.clone()),
        &[IF_NOT_LOCKED],
    )
    .await;
    locked_by_editor(&res, p.editor_id);
    let res = write(&p.editor2, "DELETE", &schedule, None, &[IF_NOT_LOCKED]).await;
    locked_by_editor(&res, p.editor_id);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_trash_restore_ignores_the_header(pool: PgPool) {
    let p = posts(&pool).await;
    ok(&p.admin, "DELETE", &format!("/api/posts/{}", p.id), None).await;
    let res = write(
        &p.editor2,
        "POST",
        &format!("/api/posts/trash/{}/restore", p.id),
        None,
        &[IF_NOT_LOCKED],
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
}

async fn queued_for(pool: &PgPool, id: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE document_id = $1::uuid AND state = 'queued'",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_refused_schedule_changes_no_job(pool: PgPool) {
    let p = posts(&pool).await;
    let t = token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    let schedule = format!("/api/posts/{}/schedule", p.id);
    let when = tomorrow();
    let body = json!({"publishAt": when});
    let res = write(
        &p.editor2,
        "PUT",
        &schedule,
        Some(body.clone()),
        &[IF_NOT_LOCKED],
    )
    .await;
    locked_by_editor(&res, p.editor_id);
    assert_eq!(queued_for(&pool, &p.id).await, 0);
    assert_eq!(
        ok(&p.admin, "GET", &schedule, None).await["publishAt"],
        Value::Null
    );
    let res = write(
        &p.editor,
        "PUT",
        &schedule,
        Some(body),
        &[IF_NOT_LOCKED, ("tachyon-lock-token", &t)],
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = write(&p.editor2, "DELETE", &schedule, None, &[IF_NOT_LOCKED]).await;
    locked_by_editor(&res, p.editor_id);
    assert_eq!(queued_for(&pool, &p.id).await, 1);
    assert_eq!(
        ok(&p.admin, "GET", &schedule, None).await["publishAt"],
        when
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_refused_publish_changes_nothing(pool: PgPool) {
    let p = posts(&pool).await;
    let doc = format!("/api/posts/{}", p.id);
    ok(&p.admin, "POST", &format!("{doc}/publish"), None).await;
    ok(&p.admin, "PATCH", &doc, Some(json!({"title": "Two"}))).await;
    token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    let before = ok(&p.admin, "GET", &doc, None).await;
    let versions = versions_of(&pool, &p.id).await;
    let res = write(
        &p.editor2,
        "POST",
        &format!("{doc}/publish"),
        None,
        &[IF_NOT_LOCKED],
    )
    .await;
    locked_by_editor(&res, p.editor_id);
    let after = ok(&p.admin, "GET", &doc, None).await;
    assert_eq!(after["publishedAt"], before["publishedAt"]);
    assert_eq!(after["title"], "Hi");
    assert_eq!(versions_of(&pool, &p.id).await, versions);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_unknown_global_is_a_404_before_a_bad_header(pool: PgPool) {
    let p = posts(&pool).await;
    let res = write(
        &p.admin,
        "POST",
        "/api/globals/nope/publish",
        None,
        &[("tachyon-if-not-locked", "yes")],
    )
    .await;
    assert_problem(&res, 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_bad_header_on_every_document_write_is_a_400(pool: PgPool) {
    let p = posts(&pool).await;
    let doc = format!("/api/posts/{}", p.id);
    ok(&p.admin, "PATCH", &doc, Some(json!({"title": "Two"}))).await;
    let vid = first_version(&p.admin, &doc).await;
    let writes = [
        ("POST", format!("{doc}/publish"), None),
        ("POST", format!("{doc}/unpublish"), None),
        (
            "PUT",
            format!("{doc}/schedule"),
            Some(json!({"publishAt": tomorrow()})),
        ),
        ("DELETE", format!("{doc}/schedule"), None),
        ("POST", format!("{doc}/versions/{vid}/restore"), None),
    ];
    for (method, uri, body) in &writes {
        let res = write(
            &p.admin,
            method,
            uri,
            body.clone(),
            &[("tachyon-if-not-locked", "yes")],
        )
        .await;
        assert_problem(&res, 400);
        assert!(
            res.json["detail"]
                .as_str()
                .unwrap()
                .contains("`Tachyon-If-Not-Locked` must be true"),
            "{method} {uri}: {}",
            res.json
        );
    }
}

/// A key without a global's scope hears 403 before its header is judged, as on a PATCH.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_global_write_judges_the_scope_before_the_header(pool: PgPool) {
    let p = posts(&pool).await;
    ok(
        &p.admin,
        "POST",
        "/api/admin/collections",
        Some(
            json!({"slug": "site", "kind": "global", "versions": {"drafts": true},
                    "fields": [{"name": "title", "type": "text"}]}),
        ),
    )
    .await;
    let global = "/api/globals/site";
    ok(&p.admin, "PATCH", global, Some(json!({"title": "A"}))).await;
    ok(&p.admin, "PATCH", global, Some(json!({"title": "B"}))).await;
    let vid = first_version(&p.admin, global).await;
    let made = ok(
        &p.admin,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "k", "scopes": ["posts:read"]})),
    )
    .await;
    let key = with_key(
        tachyon_api::router(pool.clone()).await.unwrap(),
        made["key"].as_str().unwrap(),
    );
    let writes = [
        ("POST", format!("{global}/publish"), None),
        ("POST", format!("{global}/unpublish"), None),
        (
            "PUT",
            format!("{global}/schedule"),
            Some(json!({"publishAt": tomorrow()})),
        ),
        ("DELETE", format!("{global}/schedule"), None),
        ("POST", format!("{global}/versions/{vid}/restore"), None),
        ("PATCH", global.to_owned(), Some(json!({"title": "C"}))),
    ];
    for (method, uri, body) in &writes {
        let res = write(
            &key,
            method,
            uri,
            body.clone(),
            &[("tachyon-if-not-locked", "yes")],
        )
        .await;
        assert_eq!(res.status, 403, "{method} {uri}: {}", res.json);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_global_schedule_takes_the_holders_token_and_no_header(pool: PgPool) {
    let p = posts_with(
        &pool,
        &[
            json!({"slug": "site", "kind": "global", "versions": {"drafts": true},
                    "fields": [{"name": "title", "type": "text"}]}),
        ],
    )
    .await;
    ok(
        &p.admin,
        "PATCH",
        "/api/globals/site",
        Some(json!({"title": "A"})),
    )
    .await;
    let t = token(&lock(&p.editor, "POST", "/api/globals/site/lock", None, None).await);
    let schedule = "/api/globals/site/schedule";
    let body = json!({"publishAt": tomorrow()});
    let mine = [IF_NOT_LOCKED, ("tachyon-lock-token", t.as_str())];
    for (app, headers) in [(&p.editor, &mine[..]), (&p.editor2, &[][..])] {
        let res = write(app, "PUT", schedule, Some(body.clone()), headers).await;
        assert_eq!(res.status, 200, "{}", res.json);
        let res = write(app, "DELETE", schedule, None, headers).await;
        assert!(res.status.is_success(), "{}", res.json);
    }
}

/// A caller who may publish a document but not change it hears that it is held, not by whom.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_publish_by_who_may_not_update_withholds_the_holder(pool: PgPool) {
    let p = posts_with(
        &pool,
        &[json!({"slug": "pages", "versions": {"drafts": true},
                    "access": {"update": {"frozen": {"equals": false}}},
                    "fields": [{"name": "title", "type": "text"},
                               {"name": "frozen", "type": "checkbox"}]})],
    )
    .await;
    let page = id_of(
        &ok(
            &p.admin,
            "POST",
            "/api/pages",
            Some(json!({"frozen": false})),
        )
        .await,
    );
    let uri = format!("/api/pages/{page}");
    token(&lock(&p.editor, "POST", &format!("{uri}/lock"), None, None).await);
    ok(&p.admin, "PATCH", &uri, Some(json!({"frozen": true}))).await;
    let res = write(
        &p.editor2,
        "POST",
        &format!("{uri}/publish"),
        None,
        &[IF_NOT_LOCKED],
    )
    .await;
    assert_problem(&res, 423);
    assert_eq!(res.json["detail"], "Someone else is editing this document.");
    assert_eq!(res.json["lockedBy"], Value::Null, "{}", res.json);
    assert!(!res.json.to_string().contains(&p.editor_id.to_string()));
}

/// `posts` with a second document, `b`, and its ID.
async fn second_post(p: &Posts) -> String {
    id_of(&ok(&p.admin, "POST", "/api/posts", Some(json!({"title": "B"}))).await)
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_list_of_locks_names_holders(pool: PgPool) {
    let p = posts(&pool).await;
    let b = second_post(&p).await;
    let free = second_post(&p).await;
    let ta = token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    let tb = token(
        &lock(
            &p.editor,
            "POST",
            &format!("/api/posts/{b}/lock"),
            None,
            None,
        )
        .await,
    );
    let res = call(&p.editor2, "GET", "/api/posts/locks", None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let locks = res.json["locks"].as_object().unwrap();
    assert_eq!(locks.len(), 2, "{}", res.json);
    for id in [&p.id, &b] {
        let l = &locks[id.as_str()];
        assert_eq!(
            l["lockedBy"],
            json!({"id": p.editor_id, "name": "editor"}),
            "{}",
            res.json
        );
        time_of(&l["until"]);
    }
    assert!(locks.get(&free).is_none());
    let body = res.json.to_string();
    for secret in ["email", "lockToken", &ta, &tb] {
        assert!(!body.contains(secret), "{body}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn lapsed_locks_are_left_out(pool: PgPool) {
    let p = posts(&pool).await;
    token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    lapse(&pool).await;
    let res = call(&p.editor2, "GET", "/api/posts/locks", None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["locks"], json!({}));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_author_sees_only_locks_on_what_they_may_update(pool: PgPool) {
    let p = posts(&pool).await;
    let author = app_as(&pool, "author@example.com", "author").await;
    let mine = id_of(&ok(&author, "POST", "/api/posts", Some(json!({"title": "A"}))).await);
    token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    token(
        &lock(
            &p.editor,
            "POST",
            &format!("/api/posts/{mine}/lock"),
            None,
            None,
        )
        .await,
    );
    let res = call(&author, "GET", "/api/posts/locks", None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let locks = res.json["locks"].as_object().unwrap();
    assert_eq!(locks.keys().collect::<Vec<_>>(), [&mine], "{}", res.json);
    assert_eq!(locks[&mine]["lockedBy"]["id"], json!(p.editor_id));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_filtered_update_rule_limits_the_list(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let stage = json!({"name": "stage", "type": "select", "options": ["open", "closed"]});
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(
            json!({"slug": "tasks", "access": {"update": {"stage": "open"}},
                    "fields": [stage]}),
        ),
    )
    .await;
    let mut ids = vec![];
    for s in ["open", "closed"] {
        let id = id_of(&ok(&admin, "POST", "/api/tasks", Some(json!({"stage": s}))).await);
        token(&lock(&admin, "POST", &format!("/api/tasks/{id}/lock"), None, None).await);
        ids.push(id);
    }
    let (editor, _) = editor_named(&pool, "editor3").await;
    let res = call(&editor, "GET", "/api/tasks/locks", None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let locks = res.json["locks"].as_object().unwrap();
    assert_eq!(locks.keys().collect::<Vec<_>>(), [&ids[0]], "{}", res.json);
    // The Admin may update both.
    let res = call(&admin, "GET", "/api/tasks/locks", None).await;
    assert_eq!(res.json["locks"].as_object().unwrap().len(), 2);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn viewers_and_anonymous_get_no_locks(pool: PgPool) {
    let p = posts(&pool).await;
    token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    let viewer = app_as(&pool, "viewer@example.com", "viewer").await;
    let res = call(&viewer, "GET", "/api/posts/locks", None).await;
    assert_problem(&res, 403);
    assert!(res.json.get("locks").is_none(), "{}", res.json);
    ok(
        &p.admin,
        "POST",
        "/api/admin/collections",
        Some(json!({"slug": "pages", "access": {"read": true},
                    "fields": [{"name": "title", "type": "text"}]})),
    )
    .await;
    let anyone = tachyon_api::router(pool.clone()).await.unwrap();
    for uri in ["/api/posts/locks", "/api/pages/locks"] {
        let res = call(&anyone, "GET", uri, None).await;
        assert_problem(&res, 401);
        assert!(res.json.get("locks").is_none(), "{}", res.json);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn locking_off_has_no_list_of_locks(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(json!({"slug": "notes", "lockDocuments": false,
                    "fields": [{"name": "title", "type": "text"}]})),
    )
    .await;
    let res = call(&admin, "GET", "/api/notes/locks", None).await;
    assert_problem(&res, 404);
    assert_eq!(res.json["code"], "locking_off");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn users_has_no_locks_route(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let locks = call(&admin, "GET", "/api/users/locks", None).await;
    let nope = call(&admin, "GET", "/api/users/nope", None).await;
    assert_eq!(locks.status, nope.status, "{}", locks.json);
    assert_eq!(locks.json["code"], nope.json["code"]);
    assert!(locks.json.get("locks").is_none(), "{}", locks.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_rule_on_users_name_withholds_listed_holders(pool: PgPool) {
    let p = posts(&pool).await;
    token(&lock(&p.editor, "POST", &p.uri, None, None).await);
    let mut schema =
        ok(&p.admin, "GET", "/api/admin/collections/users", None).await["schema"].clone();
    for f in schema["fields"].as_array_mut().unwrap() {
        if f["name"] == "name" {
            f["access"] = json!({"read": {"role": "admin"}});
        }
    }
    ok(
        &p.admin,
        "PUT",
        "/api/admin/collections/users",
        Some(json!({"schema": schema})),
    )
    .await;
    // Signed in after the change, so its schemas have it.
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    let editor2 = signed_in(app, "editor2@example.com").await;
    let res = call(&editor2, "GET", "/api/posts/locks", None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(
        res.json["locks"][&p.id]["lockedBy"],
        json!({"id": p.editor_id, "name": null})
    );
}
