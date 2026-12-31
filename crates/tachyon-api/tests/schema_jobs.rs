//! Schema changes too big to run inside a request, run on a job worker instead.
#![allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]

mod common;

use std::time::Duration;

use axum::Router;
use common::{ADMIN, PASSWORD, Res, add_user, assert_problem, send, signed_in, with_key};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_db::jobs::{self, NewJob};
use time::OffsetDateTime;
use uuid::Uuid;

/// Changes scanning more rows than this run on a worker, in these tests.
const ROWS: i64 = 2;

fn options(inline_rows: Option<i64>, workers: usize) -> tachyon_api::Options {
    tachyon_api::Options {
        jobs: tachyon_api::JobsConfig {
            workers,
            ..Default::default()
        },
        schema_inline_rows: inline_rows,
        ..Default::default()
    }
}

/// The API, set up and signed in as its first Admin, with no workers. Changes over `ROWS`
/// rows go to a worker.
async fn admin(pool: &PgPool) -> Router {
    let app = tachyon_api::router_with(pool.clone(), options(Some(ROWS), 0))
        .await
        .unwrap();
    let body = common::setup_json(pool, ADMIN, PASSWORD).await;
    let res = send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "setup: {}", res.json);
    signed_in(app, ADMIN).await
}

/// Signed in as `email`, with the same low threshold.
async fn app_as(pool: &PgPool, email: &str) -> Router {
    let app = tachyon_api::router_with(pool.clone(), options(Some(ROWS), 0))
        .await
        .unwrap();
    signed_in(app, email).await
}

/// One job worker, which runs whatever is queued.
async fn worker(pool: &PgPool) -> Router {
    tachyon_api::router_with(pool.clone(), options(None, 1))
        .await
        .unwrap()
}

async fn call(app: &Router, method: &str, uri: &str, body: Value) -> Res {
    send(app, method, uri, Some(&body.to_string())).await
}

/// Collection `slug` with a title and a summary, holding `docs` documents.
async fn collection(app: &Router, slug: &str, docs: usize) {
    let schema = json!({"slug": slug, "fields": [
        {"name": "title", "type": "text"}, {"name": "summary", "type": "textarea"}
    ]});
    let res = call(app, "POST", "/api/admin/collections", schema).await;
    assert_eq!(res.status, 201, "{}", res.json);
    for i in 0..docs {
        let doc = json!({"title": format!("Post {i}"), "summary": "S"});
        let res = call(app, "POST", &format!("/api/{slug}"), doc).await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
}

/// `title` renamed to `headline`.
fn rename(slug: &str) -> Value {
    json!({
        "schema": {"slug": slug, "fields": [
            {"name": "headline", "type": "text"}, {"name": "summary", "type": "textarea"}
        ]},
        "renames": {"title": "headline"},
    })
}

/// A 202 for a queued job: its `Location`, and the job.
fn queued(res: &Res) -> (String, Value) {
    assert_eq!(res.status, 202, "{}", res.json);
    let job = res.json["job"].clone();
    let location = res.headers["location"].to_str().unwrap().to_owned();
    assert_eq!(
        location,
        format!("/api/admin/jobs/{}", job["id"].as_str().unwrap())
    );
    assert_eq!(job["state"], "queued");
    assert_eq!(job["result"], Value::Null);
    (location, job)
}

/// Polls the job at `location` until it's finished, and returns it.
async fn finished(app: &Router, location: &str) -> Value {
    for _ in 0..200 {
        let res = send(app, "GET", location, None).await;
        assert_eq!(res.status, 200, "{}", res.json);
        if matches!(res.json["state"].as_str(), Some("done" | "failed")) {
            return res.json;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the job at {location} never finished");
}

/// The answer with each collection's own ID and slug taken out, to compare twins.
fn twin(mut v: Value, slug: &str) -> Value {
    if let Some(c) = v.get_mut("collection") {
        c["id"] = Value::Null;
        c["schema"]["slug"] = Value::Null;
        c["schema"]["labels"] = Value::Null;
    }
    let text = v.to_string().replace(&format!("\"{slug}\""), "\"twin\"");
    serde_json::from_str(&text).unwrap()
}

async fn schema_version(app: &Router, slug: &str) -> Value {
    send(app, "GET", &format!("/api/admin/collections/{slug}"), None)
        .await
        .json["schemaVersion"]
        .clone()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_change_at_the_threshold_runs_inline(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "posts", ROWS as usize).await;
    let res = call(
        &app,
        "POST",
        "/api/admin/collections/posts/preview",
        rename("posts"),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = call(&app, "PUT", "/api/admin/collections/posts", rename("posts")).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["collection"]["schemaVersion"], 2);
    let jobs: i64 =
        sqlx::query_scalar("SELECT count(*) FROM jobs WHERE kind <> 'file_cleanup_sweep'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(jobs, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_large_change_runs_on_a_worker(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "posts", 3).await;
    collection(&app, "twins", 3).await;

    let res = call(&app, "PUT", "/api/admin/collections/posts", rename("posts")).await;
    let (location, job) = queued(&res);
    assert_eq!(job["kind"], "schema_change");
    assert_eq!(schema_version(&app, "posts").await, 1, "nothing ran yet");
    let waiting = send(&app, "GET", &location, None).await;
    assert_eq!(waiting.status, 200, "{}", waiting.json);
    assert_eq!(waiting.json["state"], "queued");

    let _worker = worker(&pool).await;
    let done = finished(&app, &location).await;
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["attempts"], 1);
    assert!(done["finishedAt"].is_string(), "{done}");
    // `app` hears of the worker's change only through NOTIFY; one started now has it.
    let fresh = signed_in(tachyon_api::router(pool.clone()).await.unwrap(), ADMIN).await;
    let docs = send(&fresh, "GET", "/api/posts", None).await.json;
    assert_eq!(docs["docs"].as_array().unwrap().len(), 3, "{docs}");
    assert!(docs["docs"].as_array().unwrap().iter().all(|d| {
        d["headline"]
            .as_str()
            .is_some_and(|h| h.starts_with("Post"))
    }));

    // The same change on a twin small enough to run inline answers the same.
    let inline = tachyon_api::router_with(pool.clone(), options(None, 0))
        .await
        .unwrap();
    let inline = signed_in(inline, ADMIN).await;
    let res = call(
        &inline,
        "PUT",
        "/api/admin/collections/twins",
        rename("twins"),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(
        twin(done["result"].clone(), "posts"),
        twin(res.json, "twins")
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_large_preview_runs_on_a_worker(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "posts", 3).await;
    collection(&app, "twins", 3).await;
    // Dropping `summary` without confirming: the preview says it needs confirmation.
    let drop = |slug: &str| json!({"schema": {"slug": slug, "fields": [{"name": "title", "type": "text"}]}});

    let res = call(
        &app,
        "POST",
        "/api/admin/collections/posts/preview",
        drop("posts"),
    )
    .await;
    let (location, job) = queued(&res);
    assert_eq!(job["kind"], "schema_preview");
    let _worker = worker(&pool).await;
    let done = finished(&app, &location).await;
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["result"]["needsConfirmation"], true, "{done}");
    assert_eq!(done["result"]["documents"], 3);
    assert_eq!(
        schema_version(&app, "posts").await,
        1,
        "a preview changes nothing"
    );

    let inline = tachyon_api::router_with(pool.clone(), options(None, 0))
        .await
        .unwrap();
    let inline = signed_in(inline, ADMIN).await;
    let res = call(
        &inline,
        "POST",
        "/api/admin/collections/twins/preview",
        drop("twins"),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(
        twin(done["result"].clone(), "posts"),
        twin(res.json, "twins")
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_change_that_breaks_before_it_runs_fails(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "posts", 3).await;
    let unique = json!({"schema": {"slug": "posts", "fields": [
        {"name": "title", "type": "text", "unique": true}, {"name": "summary", "type": "textarea"}
    ]}});
    let res = call(&app, "PUT", "/api/admin/collections/posts", unique).await;
    let (location, _) = queued(&res);
    // Unique when it was queued; not by the time it runs.
    let res = call(
        &app,
        "POST",
        "/api/posts",
        json!({"title": "Post 0", "summary": "again"}),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);

    let _worker = worker(&pool).await;
    let done = finished(&app, &location).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(done["attempts"], 1, "a refused change isn't retried");
    let result = &done["result"];
    assert_eq!(result["status"], 422, "{done}");
    assert_eq!(result["problem"]["status"], 422);
    assert_eq!(result["problem"]["title"], "Validation failed");
    assert_eq!(result["problem"]["errors"][0]["path"], "title");
    assert!(done.get("lastError").is_none());
    assert_eq!(schema_version(&app, "posts").await, 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_change_that_needs_confirming_when_it_runs_fails_with_the_preview(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "posts", 3).await;
    let drop = json!({"schema": {"slug": "posts", "fields": [{"name": "title", "type": "text"}]}});
    let res = call(&app, "PUT", "/api/admin/collections/posts", drop).await;
    let (location, _) = queued(&res);

    let _worker = worker(&pool).await;
    let done = finished(&app, &location).await;
    assert_eq!(done["state"], "failed", "{done}");
    let result = &done["result"];
    assert_eq!(result["status"], 409, "{done}");
    assert_eq!(result["problem"]["title"], "Confirmation required");
    assert_eq!(result["problem"]["preview"]["needsConfirmation"], true);
    assert_eq!(result["problem"]["preview"]["documents"], 3);
    assert_eq!(schema_version(&app, "posts").await, 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_second_large_change_waits_for_the_first(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "posts", 3).await;
    let res = call(&app, "PUT", "/api/admin/collections/posts", rename("posts")).await;
    let (location, job) = queued(&res);
    let id = job["id"].as_str().unwrap();

    for (method, uri) in [
        ("PUT", "/api/admin/collections/posts"),
        ("POST", "/api/admin/collections/posts/preview"),
    ] {
        let res = call(&app, method, uri, rename("posts")).await;
        assert_problem(&res, 409);
        let detail = res.json["detail"].as_str().unwrap();
        assert_eq!(
            detail,
            format!("a change to `posts` is already queued; wait for job {id}")
        );
    }

    let _worker = worker(&pool).await;
    let done = finished(&app, &location).await;
    assert_eq!(done["state"], "done", "the first still ran: {done}");
    assert_eq!(schema_version(&app, "posts").await, 2);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_change_whose_creator_lost_schemas_fails(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "posts", 3).await;
    add_user(&pool, "second@example.com", "admin").await;
    let second = app_as(&pool, "second@example.com").await;
    let res = call(
        &second,
        "PUT",
        "/api/admin/collections/posts",
        rename("posts"),
    )
    .await;
    let (location, _) = queued(&res);
    sqlx::query("UPDATE accounts SET role = 'editor' WHERE email = 'second@example.com'")
        .execute(&pool)
        .await
        .unwrap();

    let _worker = worker(&pool).await;
    let done = finished(&app, &location).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(done["result"]["status"], 403, "{done}");
    assert_eq!(done["result"]["problem"]["title"], "Forbidden");
    assert_eq!(
        schema_version(&app, "posts").await,
        1,
        "the schema is unchanged"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_job_route_shows_schema_jobs_to_schema_admins(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "posts", 3).await;
    let res = call(&app, "PUT", "/api/admin/collections/posts", rename("posts")).await;
    let (location, _) = queued(&res);

    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    assert_problem(&send(&anon, "GET", &location, None).await, 401);
    add_user(&pool, "editor@example.com", "editor").await;
    let editor = app_as(&pool, "editor@example.com").await;
    assert_problem(&send(&editor, "GET", &location, None).await, 403);

    let schedule = NewJob {
        kind: "publish",
        document_id: None,
        collection_id: None,
        payload: json!({}),
        run_at: OffsetDateTime::now_utc() + time::Duration::hours(1),
        dedupe_key: None,
        created_by: None,
        key_id: None,
        max_attempts: None,
    };
    let other = jobs::enqueue(&mut pool.acquire().await.unwrap(), &schedule)
        .await
        .unwrap();
    // An Admin also manages users, so sees any job, as the jobs list shows it.
    let res = send(&app, "GET", &format!("/api/admin/jobs/{other}"), None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(
        res.json["maxAttempts"],
        jobs::DEFAULT_ATTEMPTS,
        "{}",
        res.json
    );
    assert!(res.json.get("result").is_none(), "{}", res.json);
    for uri in [
        format!("/api/admin/jobs/{}", Uuid::now_v7()),
        "/api/admin/jobs/not-an-id".to_owned(),
    ] {
        assert_problem(&send(&app, "GET", &uri, None).await, 404);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_admin_polls_a_schema_preview_to_its_result(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "posts", 3).await;
    let drop = json!({"schema": {"slug": "posts", "fields": [{"name": "title", "type": "text"}]}});
    let res = call(&app, "POST", "/api/admin/collections/posts/preview", drop).await;
    let (location, _) = queued(&res);
    let _worker = worker(&pool).await;
    let done = finished(&app, &location).await;
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["result"]["documents"], 3, "{done}");
    assert!(
        done.get("maxAttempts").is_none(),
        "the builder's shape: {done}"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_shared_block_counts_the_documents_it_reaches(pool: PgPool) {
    let app = admin(&pool).await;
    let cta = |fields: Value| json!({"slug": "cta", "kind": "block", "fields": fields});
    let res = call(
        &app,
        "POST",
        "/api/admin/collections",
        cta(json!([{"name": "label", "type": "text"}])),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let pages = json!({"slug": "pages", "fields": [
        {"name": "layout", "type": "blocks", "blocks": [{"blockRef": "cta"}]}
    ]});
    assert_eq!(
        call(&app, "POST", "/api/admin/collections", pages)
            .await
            .status,
        201
    );
    let change = json!({"schema": cta(json!([
        {"name": "label", "type": "text"}, {"name": "note", "type": "text"}
    ]))});
    // Up to two pages it runs inline; a third tips it onto a worker.
    for i in 0..4 {
        let res = call(
            &app,
            "POST",
            "/api/admin/collections/cta/preview",
            change.clone(),
        )
        .await;
        assert_eq!(
            res.status,
            if i <= ROWS { 200 } else { 202 },
            "{}",
            res.json
        );
        let res = call(&app, "POST", "/api/pages", json!({"layout": []})).await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_index_on_a_big_documents_table_is_built_on_a_worker(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "posts", 1).await;
    collection(&app, "archive", 0).await;
    // Every collection shares `documents`, so building any index scans all of these.
    sqlx::query(
        "INSERT INTO documents (id, tenant_id, collection_id, status, published)
         SELECT gen_random_uuid(), $1, id, 'published', '{}'
         FROM collections, generate_series(1, $2) WHERE schema->>'slug' = 'archive'",
    )
    .bind(tachyon_db::DEFAULT_TENANT)
    .bind(ROWS as i32 * 50)
    .execute(&pool)
    .await
    .unwrap();
    // `posts` is small, so a change building nothing still runs inline, and so does a
    // preview of one building an index.
    let res = call(&app, "PUT", "/api/admin/collections/posts", rename("posts")).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let unique = json!({"schema": {"slug": "posts", "fields": [
        {"name": "headline", "type": "text", "unique": true}, {"name": "summary", "type": "textarea"}
    ]}});
    let res = call(
        &app,
        "POST",
        "/api/admin/collections/posts/preview",
        unique.clone(),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = call(&app, "PUT", "/api/admin/collections/posts", unique).await;
    let (_, job) = queued(&res);
    assert_eq!(job["kind"], "schema_change");
}

/// An `archive` collection holding more documents than an index build may scan inline.
async fn big_documents_table(app: &Router, pool: &PgPool) {
    collection(app, "archive", 0).await;
    sqlx::query(
        "INSERT INTO documents (id, tenant_id, collection_id, status, published)
         SELECT gen_random_uuid(), $1, id, 'published', '{}'
         FROM collections, generate_series(1, $2) WHERE schema->>'slug' = 'archive'",
    )
    .bind(tachyon_db::DEFAULT_TENANT)
    .bind(ROWS as i32 * 50)
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn creating_a_taken_slug_on_a_big_database_is_refused_at_once(pool: PgPool) {
    let app = admin(&pool).await;
    big_documents_table(&app, &pool).await;
    let unique =
        json!({"slug": "archive", "fields": [{"name": "path", "type": "text", "unique": true}]});
    let res = call(&app, "POST", "/api/admin/collections", unique).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["detail"], "collection `archive` already exists");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_create_whose_slug_is_taken_meanwhile_fails_without_retrying(pool: PgPool) {
    let app = admin(&pool).await;
    big_documents_table(&app, &pool).await;
    let unique =
        json!({"slug": "pages", "fields": [{"name": "path", "type": "text", "unique": true}]});
    let res = call(&app, "POST", "/api/admin/collections", unique).await;
    let (location, _) = queued(&res);
    let taken: tachyon_core::CollectionSchema =
        serde_json::from_value(json!({"slug": "pages", "fields": []})).unwrap();
    tachyon_db::collections::create(&pool, &taken)
        .await
        .unwrap();
    let _worker = worker(&pool).await;
    let done = finished(&app, &location).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(done["attempts"], 1, "{done}");
    assert_eq!(done["result"]["status"], 409, "{done}");
    let left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pg_indexes WHERE indexname LIKE 'documents_uq_%'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(left, 0, "the job's index was given back");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_new_collection_indexed_on_a_big_documents_table_is_made_on_a_worker(pool: PgPool) {
    let app = admin(&pool).await;
    big_documents_table(&app, &pool).await;
    // Building no index, it's made here as ever.
    let plain = json!({"slug": "notes", "fields": [{"name": "title", "type": "text"}]});
    let res = call(&app, "POST", "/api/admin/collections", plain).await;
    assert_eq!(res.status, 201, "{}", res.json);

    let unique =
        json!({"slug": "pages", "fields": [{"name": "path", "type": "text", "unique": true}]});
    let res = call(&app, "POST", "/api/admin/collections", unique.clone()).await;
    let (location, job) = queued(&res);
    assert_eq!(job["kind"], "schema_create");
    let res = call(&app, "POST", "/api/admin/collections", unique).await;
    assert_problem(&res, 409);
    let missing = send(&app, "GET", "/api/admin/collections/pages", None).await;
    assert_eq!(missing.status, 404, "nothing made yet");

    let _worker = worker(&pool).await;
    let done = finished(&app, &location).await;
    assert_eq!(done["state"], "done", "{done}");
    assert_eq!(done["result"]["schema"]["slug"], "pages", "{done}");
    assert_eq!(done["result"]["schemaVersion"], 1, "{done}");
    let made = send(&app, "GET", "/api/admin/collections/pages", None).await;
    assert_eq!(made.status, 200, "{}", made.json);
    // This server hears of the new collection from the worker's, a moment later.
    let mut made = 0;
    for _ in 0..200 {
        let res = call(&app, "POST", "/api/pages", json!({"path": "/a"})).await;
        match res.status.as_u16() {
            404 => tokio::time::sleep(Duration::from_millis(50)).await,
            201 if made == 0 => made += 1,
            _ => {
                assert_problem(&res, 422);
                return;
            }
        }
    }
    panic!("`path` isn't unique, or `pages` never reached this server");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_inline_change_waits_for_a_queued_one(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "posts", 3).await;
    let res = call(&app, "PUT", "/api/admin/collections/posts", rename("posts")).await;
    let (_, job) = queued(&res);
    // Small enough to run inline here, yet it still waits its turn.
    let inline = tachyon_api::router_with(pool.clone(), options(None, 0))
        .await
        .unwrap();
    let inline = signed_in(inline, ADMIN).await;
    for (method, uri) in [
        ("PUT", "/api/admin/collections/posts"),
        ("POST", "/api/admin/collections/posts/preview"),
    ] {
        let res = call(&inline, method, uri, rename("posts")).await;
        assert_problem(&res, 409);
        assert_eq!(
            res.json["detail"],
            format!(
                "a change to `posts` is already queued; wait for job {}",
                job["id"].as_str().unwrap()
            )
        );
    }
    assert_eq!(schema_version(&app, "posts").await, 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_job_that_failed_without_an_answer_still_has_one(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "posts", 1).await;
    let now = common::db_now(&pool).await;
    let add = |payload: Value| NewJob {
        kind: "schema_change",
        document_id: None,
        collection_id: None,
        payload,
        run_at: now,
        dedupe_key: None,
        created_by: None,
        key_id: None,
        max_attempts: None,
    };
    let mut conn = pool.acquire().await.unwrap();
    // Nobody queued it, so it fails on its first run.
    let orphan = jobs::enqueue(
        &mut conn,
        &add(json!({"slug": "posts", "request": rename("posts")})),
    )
    .await
    .unwrap();
    // Its lease ran out on its last attempt.
    let lost = jobs::enqueue(&mut conn, &add(json!({}))).await.unwrap();
    sqlx::query(
        "UPDATE jobs SET state = 'running', attempts = max_attempts,
             locked_until = now() - interval '1 second' WHERE id = $1",
    )
    .bind(lost)
    .execute(&pool)
    .await
    .unwrap();
    drop(conn);

    let _worker = worker(&pool).await;
    for (id, detail) in [
        (orphan, "the job couldn't run; queue the change again"),
        (lost, "the job ran out of attempts; queue the change again"),
    ] {
        let done = finished(&app, &format!("/api/admin/jobs/{id}")).await;
        assert_eq!(done["state"], "failed", "{done}");
        assert_eq!(
            done["result"],
            json!({"status": 500, "problem": {
                "type": "about:blank", "title": "Internal server error", "status": 500,
                "detail": detail,
            }})
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_change_that_finds_many_dangling_links_keeps_a_short_error(pool: PgPool) {
    let app = admin(&pool).await;
    let fields = |title: &str| {
        json!([{"name": title, "type": "text"},
               {"name": "related", "type": "relationship", "relationTo": "posts", "hasMany": true}])
    };
    let schema = json!({"slug": "posts", "fields": fields("title")});
    let res = call(&app, "POST", "/api/admin/collections", schema).await;
    assert_eq!(res.status, 201, "{}", res.json);
    for i in 0..3 {
        let res = call(
            &app,
            "POST",
            "/api/posts",
            json!({"title": format!("P{i}")}),
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    // Links to thousands of documents that aren't there, stored behind the API's back.
    let gone: Vec<String> = (0..5_000).map(|_| Uuid::now_v7().to_string()).collect();
    sqlx::query(
        "UPDATE documents SET published = published || $1
         WHERE id = (SELECT id FROM documents WHERE published->>'title' = 'P0')",
    )
    .bind(json!({ "related": gone }))
    .execute(&pool)
    .await
    .unwrap();
    let change = json!({"schema": {"slug": "posts", "fields": fields("headline")},
                        "renames": {"title": "headline"}});
    let res = call(&app, "PUT", "/api/admin/collections/posts", change).await;
    let (_, job) = queued(&res);
    let id = Uuid::parse_str(job["id"].as_str().unwrap()).unwrap();

    let _worker = worker(&pool).await;
    let mut kept = None;
    for _ in 0..200 {
        kept = sqlx::query_scalar::<_, Option<String>>("SELECT last_error FROM jobs WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
        if kept.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let kept = kept.expect("the change never failed");
    // An entry a link would be hundreds of kilobytes; capped, it's what an answer holds.
    assert!(kept.contains("and more errors, not listed"), "{kept}");
    assert!(kept.len() < 150_000, "{} bytes kept", kept.len());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn swapping_a_block_type_for_a_reference_to_it_rewrites_nothing(pool: PgPool) {
    let app = admin(&pool).await;
    let fields = json!([{"name": "label", "type": "text"}]);
    let cta = json!({"slug": "cta", "kind": "block", "fields": fields});
    assert_eq!(
        call(&app, "POST", "/api/admin/collections", cta)
            .await
            .status,
        201
    );
    let pages = |block: Value| {
        json!({"slug": "pages", "fields": [
            {"name": "layout", "type": "blocks", "blocks": [block]}
        ]})
    };
    let inline = pages(json!({"slug": "cta", "fields": fields}));
    let res = call(&app, "POST", "/api/admin/collections", inline.clone()).await;
    assert_eq!(res.status, 201, "{}", res.json);
    for _ in 0..ROWS {
        let doc = json!({"layout": [{"blockType": "cta", "label": "Go"}]});
        let res = call(&app, "POST", "/api/pages", doc).await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    // A rewritten row gets a new xmin.
    let rows = || async {
        sqlx::query_scalar::<_, String>(
            "SELECT d.xmin::text FROM documents d JOIN collections c ON c.id = d.collection_id
             WHERE c.schema->>'slug' = 'pages' ORDER BY d.id",
        )
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    let before = rows().await;
    let path = "/api/admin/collections/pages";
    for schema in [pages(json!({"blockRef": "cta"})), inline] {
        let version = send(&app, "GET", path, None).await.json["schemaVersion"]
            .as_i64()
            .unwrap();
        let sent = schema["fields"][0]["blocks"][0].clone();
        let body = json!({"schema": schema, "confirm": true});
        let res = call(&app, "PUT", path, body).await;
        assert_eq!(res.status, 200, "inline, not queued: {}", res.json);
        assert_eq!(rows().await, before, "no document is rewritten");
        // The swap is saved, not taken for no change.
        let mut saved = send(&app, "GET", path, None).await.json;
        let block = &mut saved["schema"]["fields"][0]["blocks"][0];
        // Labels the slug makes are filled into every answer.
        if sent.get("labels").is_none() && block.get("labels").is_some() {
            block.as_object_mut().unwrap().remove("labels");
        }
        assert_eq!(*block, sent);
        assert_eq!(saved["schemaVersion"], version + 1);
    }
}

/// `slug`'s entry in the list and on its own, as `app` sees them.
async fn entries(app: &Router, slug: &str) -> (Value, Value) {
    let list = send(app, "GET", "/api/admin/collections", None).await;
    assert_eq!(list.status, 200, "{}", list.json);
    let listed = list.json["docs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["schema"]["slug"] == slug)
        .cloned()
        .unwrap();
    let one = send(app, "GET", &format!("/api/admin/collections/{slug}"), None).await;
    assert_eq!(one.status, 200, "{}", one.json);
    (listed, one.json)
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_queued_change_shows_pending_on_the_entry(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "posts", 3).await;
    collection(&app, "pages", 0).await;
    let res = call(&app, "PUT", "/api/admin/collections/posts", rename("posts")).await;
    let (_, job) = queued(&res);
    for entry in <[Value; 2]>::from(entries(&app, "posts").await) {
        assert_eq!(
            entry["pendingJob"],
            json!({
                "id": job["id"], "kind": "schema_change", "state": "queued", "runAt": job["runAt"]
            }),
            "{entry}"
        );
    }
    let (listed, one) = entries(&app, "pages").await;
    assert!(listed.get("pendingJob").is_none(), "{listed}");
    assert!(one.get("pendingJob").is_none(), "{one}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_running_change_shows_pending_running(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "posts", 3).await;
    let res = call(&app, "PUT", "/api/admin/collections/posts", rename("posts")).await;
    let (_, job) = queued(&res);
    let id: Uuid = job["id"].as_str().unwrap().parse().unwrap();
    // What a worker's claim does to it, without a worker that would go on to finish it.
    sqlx::query(
        "UPDATE jobs SET state = 'running', attempts = 1,
                locked_until = now() + interval '1 hour' WHERE id = $1",
    )
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    let (listed, one) = entries(&app, "posts").await;
    assert_eq!(listed["pendingJob"]["state"], "running", "{listed}");
    assert_eq!(one["pendingJob"]["state"], "running", "{one}");
    assert_eq!(one["pendingJob"]["id"], job["id"]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_finished_change_leaves_no_pending_key(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "posts", 3).await;
    let res = call(&app, "PUT", "/api/admin/collections/posts", rename("posts")).await;
    let (location, _) = queued(&res);
    let _worker = worker(&pool).await;
    assert_eq!(finished(&app, &location).await["state"], "done");
    let (listed, one) = entries(&app, "posts").await;
    assert!(listed.get("pendingJob").is_none(), "{listed}");
    assert!(one.get("pendingJob").is_none(), "{one}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn readers_without_the_ability_never_see_pending(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "posts", 3).await;
    let res = call(&app, "PUT", "/api/admin/collections/posts", rename("posts")).await;
    queued(&res);
    add_user(&pool, "editor@example.com", "editor").await;
    let editor = app_as(&pool, "editor@example.com").await;
    let (listed, one) = entries(&editor, "posts").await;
    let list = send(&editor, "GET", "/api/admin/collections", None).await;
    assert!(
        !list.json.to_string().contains("pendingJob"),
        "{}",
        list.json
    );
    assert!(listed.get("pendingJob").is_none(), "{listed}");
    assert!(one.get("pendingJob").is_none(), "{one}");
}

/// A queued job of `kind` keyed `key`, as anything else might queue one.
async fn job_keyed(pool: &PgPool, kind: &str, key: &str) -> Uuid {
    let job = NewJob {
        kind,
        document_id: None,
        collection_id: None,
        payload: json!({}),
        run_at: OffsetDateTime::now_utc() + time::Duration::hours(1),
        dedupe_key: Some(key.to_owned()),
        created_by: None,
        key_id: None,
        max_attempts: None,
    };
    jobs::add(&mut pool.acquire().await.unwrap(), &job)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn other_keys_never_show_pending(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "posts", 0).await;
    job_keyed(&pool, "file_cleanup", "file:posts").await;
    job_keyed(&pool, "schema_change", "xschema:posts").await;
    // `schema` and any one character, as a `LIKE 'schema_%'` would take it.
    job_keyed(&pool, "schema_change", "schemaxposts").await;
    job_keyed(&pool, "schema_change", "schema:post").await;
    job_keyed(&pool, "schema_change", "schema:postsx").await;
    let (listed, one) = entries(&app, "posts").await;
    assert!(listed.get("pendingJob").is_none(), "{listed}");
    assert!(one.get("pendingJob").is_none(), "{one}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_slug_with_an_underscore_shows_pending(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "blog_posts", 3).await;
    let res = call(
        &app,
        "PUT",
        "/api/admin/collections/blog_posts",
        rename("blog_posts"),
    )
    .await;
    let (_, job) = queued(&res);
    let (listed, one) = entries(&app, "blog_posts").await;
    assert_eq!(listed["pendingJob"]["id"], job["id"], "{listed}");
    assert_eq!(one["pendingJob"]["id"], job["id"], "{one}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_failed_or_cancelled_change_shows_no_pending(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "posts", 0).await;
    collection(&app, "pages", 0).await;
    for (slug, state) in [("posts", "failed"), ("pages", "cancelled")] {
        let id = job_keyed(&pool, "schema_change", &format!("schema:{slug}")).await;
        sqlx::query("UPDATE jobs SET state = $2, finished_at = now() WHERE id = $1")
            .bind(id)
            .bind(state)
            .execute(&pool)
            .await
            .unwrap();
        let (listed, one) = entries(&app, slug).await;
        assert!(listed.get("pendingJob").is_none(), "{state}: {listed}");
        assert!(one.get("pendingJob").is_none(), "{state}: {one}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_key_without_the_admin_scope_never_sees_pending(pool: PgPool) {
    let app = admin(&pool).await;
    collection(&app, "posts", 3).await;
    let res = call(&app, "PUT", "/api/admin/collections/posts", rename("posts")).await;
    queued(&res);
    let res = call(
        &app,
        "POST",
        "/api/auth/keys",
        json!({"name": "site", "scopes": ["posts:read"]}),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let key = res.json["key"].as_str().unwrap().to_owned();
    let reader = with_key(
        tachyon_api::router_with(pool.clone(), options(Some(ROWS), 0))
            .await
            .unwrap(),
        &key,
    );
    let list = send(&reader, "GET", "/api/admin/collections", None).await;
    assert_eq!(list.status, 200, "{}", list.json);
    assert!(
        !list.json.to_string().contains("pendingJob"),
        "{}",
        list.json
    );
    let (listed, one) = entries(&reader, "posts").await;
    assert!(listed.get("pendingJob").is_none(), "{listed}");
    assert!(one.get("pendingJob").is_none(), "{one}");
}

/// Another worker takes a change over while it waits to lock its collection: the run's
/// rewrite rolls back with its completion, and the job is left as the taker has it.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_change_taken_over_as_it_saves_commits_nothing(
    opts: sqlx::postgres::PgPoolOptions,
    connect: sqlx::postgres::PgConnectOptions,
) {
    // Past the test pool's 5: both routers' index builds can wait on `hold` with a
    // connection each, beside it, the run's heartbeats and change, and this test's polls.
    let pool = opts
        .max_connections(10)
        .connect_with(connect)
        .await
        .unwrap();
    let app = admin(&pool).await;
    collection(&app, "posts", ROWS as usize + 1).await;
    let before = send(&app, "GET", "/api/admin/collections/posts", None)
        .await
        .json;
    let res = call(&app, "PUT", "/api/admin/collections/posts", rename("posts")).await;
    let (_, job) = queued(&res);
    let job: Uuid = job["id"].as_str().unwrap().parse().unwrap();
    // Held as a document write holds it, so the change waits there, inside its transaction.
    let mut hold = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM collections WHERE id = $1::uuid FOR KEY SHARE")
        .bind(before["id"].as_str().unwrap())
        .execute(&mut *hold)
        .await
        .unwrap();
    let running = tachyon_api::RunningJobs::default();
    let mut o = options(None, 1);
    o.jobs.running = running.clone();
    let _worker = tachyon_api::router_with(pool.clone(), o).await.unwrap();
    common::until_lock_wait(&pool, "SELECT id FROM collections WHERE id = $1 FOR UPDATE").await;
    let attempt = common::take_over(&pool, job).await;
    hold.commit().await.unwrap();
    common::until_runs_end(&running).await;
    assert_eq!(
        common::job_row(&pool, job).await,
        ("running".to_owned(), attempt, None)
    );
    let after = send(&app, "GET", "/api/admin/collections/posts", None)
        .await
        .json;
    assert_eq!(after["schemaVersion"], before["schemaVersion"]);
    assert_eq!(after["schema"], before["schema"], "{after}");
    let titles: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM documents WHERE collection_id = $1::uuid AND published ? 'title'",
    )
    .bind(before["id"].as_str().unwrap())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(titles, ROWS + 1, "no document was rewritten");
}
