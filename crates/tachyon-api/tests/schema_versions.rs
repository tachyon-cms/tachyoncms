//! A save, preview or delete that sends the `schemaVersion` it last read is refused when
//! the stored schema has moved on since, so two Admins can't overwrite each other unseen.

mod common;

use std::time::Duration;

use axum::Router;
use common::{ADMIN, Res, assert_problem, send, signed_in};
use serde_json::{Value, json};
use sqlx::PgPool;

async fn call(app: &Router, method: &str, uri: &str, body: Value) -> Res {
    send(app, method, uri, Some(&body.to_string())).await
}

async fn create(app: &Router, uri: &str, body: Value) -> Value {
    let res = call(app, "POST", uri, body).await;
    assert_eq!(res.status, 201, "{}", res.json);
    res.json
}

fn text(name: &str) -> Value {
    json!({"name": name, "type": "text"})
}

fn posts(fields: Value) -> Value {
    json!({"slug": "posts", "labels": {"singular": "Post", "plural": "Posts"}, "fields": fields})
}

async fn version(app: &Router, slug: &str) -> i64 {
    let res = send(app, "GET", &format!("/api/admin/collections/{slug}"), None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    res.json["schemaVersion"].as_i64().unwrap()
}

async fn stored_fields(app: &Router, slug: &str) -> Value {
    let res = send(app, "GET", &format!("/api/admin/collections/{slug}"), None).await;
    res.json["schema"]["fields"].clone()
}

const STALE: &str = "Posts changed since you opened it. Reload it and try again.";

fn assert_stale(res: &Res, detail: &str) {
    assert_problem(res, 409);
    assert_eq!(res.json["code"], "stale", "{}", res.json);
    assert_eq!(res.json["detail"], detail);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_matching_version_goes_through(pool: PgPool) {
    let app = common::admin_app(pool).await;
    create(
        &app,
        "/api/admin/collections",
        posts(json!([text("title")])),
    )
    .await;
    let n = version(&app, "posts").await;
    let body = json!({"schema": posts(json!([text("title"), text("body")])), "schemaVersion": n});
    let res = call(&app, "PUT", "/api/admin/collections/posts", body).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["collection"]["schemaVersion"], n + 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stale_version_is_refused_on_put_and_preview(pool: PgPool) {
    let app = common::admin_app(pool).await;
    create(
        &app,
        "/api/admin/collections",
        posts(json!([text("title")])),
    )
    .await;
    let first = json!({"schema": posts(json!([text("title"), text("summary")]))});
    let res = call(&app, "PUT", "/api/admin/collections/posts", first).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let n = version(&app, "posts").await;
    let before = stored_fields(&app, "posts").await;

    let body =
        json!({"schema": posts(json!([text("title"), text("body")])), "schemaVersion": n - 1});
    let res = call(&app, "PUT", "/api/admin/collections/posts", body.clone()).await;
    assert_stale(&res, STALE);
    let res = call(&app, "POST", "/api/admin/collections/posts/preview", body).await;
    assert_stale(&res, STALE);
    assert_eq!(stored_fields(&app, "posts").await, before);
    assert_eq!(version(&app, "posts").await, n);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stale_version_is_refused_on_delete(pool: PgPool) {
    let app = common::admin_app(pool).await;
    create(
        &app,
        "/api/admin/collections",
        json!({"slug": "cta", "kind": "block", "fields": [text("label")]}),
    )
    .await;
    let res = send(
        &app,
        "DELETE",
        "/api/admin/collections/cta?schemaVersion=0",
        None,
    )
    .await;
    assert_stale(
        &res,
        "Cta changed since you opened it. Reload it and try again.",
    );
    assert_eq!(version(&app, "cta").await, 1);

    let res = send(
        &app,
        "DELETE",
        "/api/admin/collections/cta?schemaVersion=1",
        None,
    )
    .await;
    assert_eq!(res.status, 204, "{}", res.json);
}

/// The same API with `inline_rows` as its threshold and `workers` job workers, signed in as
/// the Admin `common::admin_app` set up.
async fn with(pool: &PgPool, inline_rows: Option<i64>, workers: usize) -> Router {
    let options = tachyon_api::Options {
        jobs: tachyon_api::JobsConfig {
            workers,
            ..Default::default()
        },
        schema_inline_rows: inline_rows,
        ..Default::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    signed_in(app, ADMIN).await
}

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

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_queued_change_whose_base_moved_fails_stale(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    create(
        &app,
        "/api/admin/collections",
        posts(json!([text("title")])),
    )
    .await;
    for i in 0..2 {
        create(&app, "/api/posts", json!({"title": format!("P{i}")})).await;
    }
    let queued = with(&pool, Some(1), 0).await;
    let body = json!({"schema": posts(json!([text("title"), text("body")])), "schemaVersion": 1});
    let res = call(&queued, "PUT", "/api/admin/collections/posts", body).await;
    assert_eq!(res.status, 202, "{}", res.json);
    let location = res.headers["location"].to_str().unwrap().to_owned();

    // Another change lands before a worker takes the job.
    let moved: tachyon_core::CollectionSchema =
        serde_json::from_value(posts(json!([text("title"), text("summary")]))).unwrap();
    let renames = tachyon_core::diff::Renames::new();
    tachyon_db::schema_change::apply(&pool, "posts", &moved, &renames, false, None)
        .await
        .unwrap();

    let worker = with(&pool, Some(1), 1).await;
    let job = finished(&worker, &location).await;
    assert_eq!(job["state"], "failed", "{job}");
    assert_eq!(job["result"]["status"], 409, "{job}");
    assert_eq!(job["result"]["problem"]["code"], "stale", "{job}");
    assert_eq!(job["result"]["problem"]["detail"], STALE);
    assert_eq!(stored_fields(&app, "posts").await[1]["name"], "summary");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_shared_block_change_makes_reaching_schemas_stale(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let cta = |fields: Value| json!({"slug": "cta", "kind": "block", "fields": fields});
    create(&app, "/api/admin/collections", cta(json!([text("label")]))).await;
    let pages = json!({"slug": "pages", "fields": [
        text("title"),
        {"name": "layout", "type": "blocks", "blocks": [{"blockRef": "cta"}]}
    ]});
    create(&app, "/api/admin/collections", pages.clone()).await;
    assert_eq!(version(&app, "pages").await, 1);

    let res = call(
        &app,
        "PUT",
        "/api/admin/collections/cta",
        json!({"schema": cta(json!([text("label"), text("href")]))}),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);

    let mut changed = pages;
    changed["fields"][0] = text("headline");
    let body = json!({"schema": changed, "renames": {"title": "headline"}, "schemaVersion": 1});
    let res = call(&app, "PUT", "/api/admin/collections/pages", body).await;
    assert_stale(
        &res,
        "Pages changed since you opened it. Reload it and try again.",
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn no_version_behaves_as_before(pool: PgPool) {
    let app = common::admin_app(pool).await;
    create(
        &app,
        "/api/admin/collections",
        posts(json!([text("title")])),
    )
    .await;
    for fields in [
        json!([text("title"), text("a")]),
        json!([text("title"), text("a"), text("b")]),
    ] {
        let body = json!({"schema": posts(fields.clone())});
        let res = call(
            &app,
            "POST",
            "/api/admin/collections/posts/preview",
            body.clone(),
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.json);
        let res = call(&app, "PUT", "/api/admin/collections/posts", body).await;
        assert_eq!(res.status, 200, "{}", res.json);
    }
    assert_eq!(version(&app, "posts").await, 3);
    create(
        &app,
        "/api/admin/collections",
        json!({"slug": "cta", "kind": "block", "fields": [text("label")]}),
    )
    .await;
    let res = send(&app, "DELETE", "/api/admin/collections/cta", None).await;
    assert_eq!(res.status, 204, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stale_change_too_big_to_run_inline_is_refused_not_queued(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    create(
        &app,
        "/api/admin/collections",
        posts(json!([text("title")])),
    )
    .await;
    for i in 0..2 {
        create(&app, "/api/posts", json!({"title": format!("P{i}")})).await;
    }
    let first = json!({"schema": posts(json!([text("title"), text("summary")]))});
    assert_eq!(
        call(&app, "PUT", "/api/admin/collections/posts", first)
            .await
            .status,
        200
    );
    let queued = with(&pool, Some(1), 0).await;
    let body = json!({"schema": posts(json!([text("title"), text("body")])), "schemaVersion": 1});
    for uri in [
        "/api/admin/collections/posts",
        "/api/admin/collections/posts/preview",
    ] {
        let method = if uri.ends_with("preview") {
            "POST"
        } else {
            "PUT"
        };
        let res = call(&queued, method, uri, body.clone()).await;
        assert_stale(&res, STALE);
    }
    let jobs: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs WHERE kind LIKE 'schema_%'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(jobs, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_version_read_before_a_delete_is_stale_after_a_recreate(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let cta = |fields: Value| json!({"slug": "cta", "kind": "block", "fields": fields});
    create(&app, "/api/admin/collections", cta(json!([text("label")]))).await;
    let old = version(&app, "cta").await;
    let res = send(&app, "DELETE", "/api/admin/collections/cta", None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    create(&app, "/api/admin/collections", cta(json!([text("label")]))).await;

    let body = json!({"schema": cta(json!([text("label"), text("href")])), "schemaVersion": old});
    let res = call(&app, "PUT", "/api/admin/collections/cta", body).await;
    assert_stale(
        &res,
        "Cta changed since you opened it. Reload it and try again.",
    );
    let uri = format!("/api/admin/collections/cta?schemaVersion={old}");
    assert_stale(
        &send(&app, "DELETE", &uri, None).await,
        "Cta changed since you opened it. Reload it and try again.",
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_delete_with_an_empty_version_is_a_bad_request(pool: PgPool) {
    let app = common::admin_app(pool).await;
    create(
        &app,
        "/api/admin/collections",
        json!({"slug": "cta", "kind": "block", "fields": [text("label")]}),
    )
    .await;
    let res = send(
        &app,
        "DELETE",
        "/api/admin/collections/cta?schemaVersion=",
        None,
    )
    .await;
    assert_problem(&res, 400);
    assert_eq!(version(&app, "cta").await, 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn deleting_a_collection_says_why_before_its_version(pool: PgPool) {
    let app = common::admin_app(pool).await;
    // Built in whatever version the caller holds: that's said, not that it's stale.
    let res = send(
        &app,
        "DELETE",
        "/api/admin/collections/users?schemaVersion=9",
        None,
    )
    .await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], Value::Null, "{}", res.json);
    assert_eq!(
        res.json["detail"],
        "users is built in and can't be deleted."
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn blank_labels_name_a_stale_schema_by_its_slug(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let notes = json!({"slug": "notes", "labels": {"singular": "", "plural": " "}, "fields": []});
    create(&app, "/api/admin/collections", notes.clone()).await;
    let res = call(
        &app,
        "PUT",
        "/api/admin/collections/notes",
        json!({"schema": notes, "schemaVersion": 0}),
    )
    .await;
    assert_stale(
        &res,
        "Notes changed since you opened it. Reload it and try again.",
    );
}
