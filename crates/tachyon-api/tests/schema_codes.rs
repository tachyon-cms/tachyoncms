//! Schema refusals a client acts on carry a machine word, `code`, so it can tell them apart
//! without reading their messages, which stay as they were.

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

const CONFIRM: &str = "This change removes or retypes fields, or leaves documents that won't validate. Send it again with \"confirm\": true to go ahead.";

fn text(name: &str) -> Value {
    json!({"name": name, "type": "text"})
}

/// Removing `posts.summary`, which holds a value, unconfirmed.
async fn needs_confirming(app: &Router) -> Res {
    let fields = json!([text("title"), text("summary")]);
    create(
        app,
        "/api/admin/collections",
        json!({"slug": "posts", "fields": fields}),
    )
    .await;
    create(app, "/api/posts", json!({"title": "T", "summary": "S"})).await;
    let schema = json!({"slug": "posts", "fields": [text("title")]});
    call(
        app,
        "PUT",
        "/api/admin/collections/posts",
        json!({"schema": schema}),
    )
    .await
}

/// A second change to `notes` while a first waits for a worker: the first's job, and the
/// second's answer.
async fn while_queued(pool: &PgPool, app: &Router) -> (String, Res) {
    create(
        app,
        "/api/admin/collections",
        json!({"slug": "notes", "fields": [text("title")]}),
    )
    .await;
    for i in 0..2 {
        create(app, "/api/notes", json!({"title": format!("N{i}")})).await;
    }
    let low = with(pool, Some(1), 0).await;
    let renamed = json!({"schema": {"slug": "notes", "fields": [text("headline")]},
                         "renames": {"title": "headline"}});
    let first = call(&low, "PUT", "/api/admin/collections/notes", renamed.clone()).await;
    assert_eq!(first.status, 202, "{}", first.json);
    let job = first.json["job"]["id"].as_str().unwrap().to_owned();
    (
        job,
        call(&low, "PUT", "/api/admin/collections/notes", renamed).await,
    )
}

/// Making `taken` twice.
async fn taken(app: &Router) -> Res {
    let schema = json!({"slug": "taken", "fields": [text("title")]});
    create(app, "/api/admin/collections", schema.clone()).await;
    call(app, "POST", "/api/admin/collections", schema).await
}

/// Turning drafts off `drafty` while a document there has one.
async fn pending_drafts(pool: &PgPool, app: &Router) -> Res {
    let schema = |drafts: bool| json!({"slug": "drafty", "versions": {"drafts": drafts}, "fields": [text("title")]});
    create(app, "/api/admin/collections", schema(true)).await;
    let doc = create(app, "/api/drafty", json!({"title": "T"})).await;
    sqlx::query("UPDATE documents SET draft = '{\"title\": \"Edited\"}' WHERE id = $1::uuid")
        .bind(doc["id"].as_str().unwrap())
        .execute(pool)
        .await
        .unwrap();
    let body = json!({"schema": schema(false), "confirm": true});
    call(app, "PUT", "/api/admin/collections/drafty", body).await
}

/// `dupes.title` made unique over two equal titles.
async fn duplicates(app: &Router) -> Res {
    create(
        app,
        "/api/admin/collections",
        json!({"slug": "dupes", "fields": [text("title")]}),
    )
    .await;
    for _ in 0..2 {
        create(app, "/api/dupes", json!({"title": "Same"})).await;
    }
    let unique = json!({"name": "title", "type": "text", "unique": true});
    let body = json!({"schema": {"slug": "dupes", "fields": [unique]}, "confirm": true});
    call(app, "PUT", "/api/admin/collections/dupes", body).await
}

/// `media` told to stop holding files while `posts_with_cover.cover` points at it.
async fn upload_referrer(app: &Router) -> Res {
    create(
        app,
        "/api/admin/collections",
        json!({"slug": "media", "upload": true, "fields": []}),
    )
    .await;
    let cover = json!({"name": "cover", "type": "upload", "relationTo": "media"});
    create(
        app,
        "/api/admin/collections",
        json!({"slug": "covered", "fields": [cover]}),
    )
    .await;
    let off = json!({"schema": {"slug": "media", "fields": []}, "confirm": true});
    call(app, "PUT", "/api/admin/collections/media", off).await
}

/// `articles` losing `category`, which a join on `categories` reads.
async fn dependent_join(app: &Router) -> Res {
    create(
        app,
        "/api/admin/collections",
        json!({"slug": "categories", "fields": [text("name")]}),
    )
    .await;
    let category = json!({"name": "category", "type": "relationship", "relationTo": "categories"});
    let schema = json!({"slug": "articles", "fields": [text("title"), category]});
    create(app, "/api/admin/collections", schema).await;
    let join =
        json!({"name": "articles", "type": "join", "collection": "articles", "on": "category"});
    let joined = json!({"schema": {"slug": "categories", "fields": [text("name"), join]}});
    let res = call(app, "PUT", "/api/admin/collections/categories", joined).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let dropped =
        json!({"schema": {"slug": "articles", "fields": [text("title")]}, "confirm": true});
    call(app, "PUT", "/api/admin/collections/articles", dropped).await
}

/// `tags` losing `name`, which a read rule on `tagged` filters by.
async fn dependent_rule(app: &Router) -> Res {
    create(
        app,
        "/api/admin/collections",
        json!({"slug": "tags", "fields": [text("name")]}),
    )
    .await;
    let tag = json!({"name": "tag", "type": "relationship", "relationTo": "tags"});
    let schema = json!({"slug": "tagged", "access": {"read": {"tag.name": "red"}},
                        "fields": [text("title"), tag]});
    create(app, "/api/admin/collections", schema).await;
    let dropped = json!({"schema": {"slug": "tags", "fields": []}, "confirm": true});
    call(app, "PUT", "/api/admin/collections/tags", dropped).await
}

/// Deleting the shared block `cta`, which `pages` uses.
async fn block_in_use(app: &Router) -> Res {
    let cta = json!({"slug": "cta", "kind": "block", "fields": [text("label")]});
    create(app, "/api/admin/collections", cta).await;
    let layout = json!({"name": "layout", "type": "blocks", "blocks": [{"blockRef": "cta"}]});
    create(
        app,
        "/api/admin/collections",
        json!({"slug": "pages", "fields": [layout]}),
    )
    .await;
    send(app, "DELETE", "/api/admin/collections/cta", None).await
}

/// Folders turned on while the owner's own collection has the slug: refused by the change
/// itself, while this server still takes `folders` for the built-in one, and before the
/// change, by a server that knows.
async fn folders_clash(pool: &PgPool, app: &Router) -> (Res, Res) {
    // Past the listener's first reload, so the change below is all this server hears of.
    // Should that reload come later, `unknown` is refused by the route's own check instead,
    // with the same answer; the unit test on `schema_error` pins the change's.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let made = sqlx::query("UPDATE collections SET builtin = false WHERE slug = 'folders'")
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(made.rows_affected(), 1);
    let filed = |slug: &str| json!({"slug": slug, "folders": true, "fields": [text("title")]});
    let unknown = call(app, "POST", "/api/admin/collections", filed("filed")).await;
    let fresh = with(pool, None, 0).await;
    let known = call(&fresh, "POST", "/api/admin/collections", filed("filed2")).await;
    (known, unknown)
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn confirmation_required_carries_code_confirm_and_the_preview(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let res = needs_confirming(&app).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "confirm", "{}", res.json);
    assert_eq!(res.json["title"], "Confirmation required");
    assert!(res.json["preview"]["diff"].is_object(), "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_change_while_one_is_queued_carries_code_queued_and_the_job(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    let (job, res) = while_queued(&pool, &app).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "queued", "{}", res.json);
    assert_eq!(res.json["job"], job.as_str());
    assert_eq!(
        res.json["detail"],
        format!("a change to `notes` is already queued; wait for job {job}")
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_taken_slug_carries_code_taken(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let res = taken(&app).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "taken", "{}", res.json);
    assert_eq!(res.json["detail"], "collection `taken` already exists");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn creating_users_is_a_taken_slug_too(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let schema = json!({"slug": "users", "fields": [text("title")]});
    let res = call(&app, "POST", "/api/admin/collections", schema).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "taken", "{}", res.json);
    assert_eq!(
        res.json["detail"],
        "users is built in; change its fields with PUT /api/admin/collections/users"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_queued_create_that_finds_its_slug_taken_keeps_code_taken(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    create(
        &app,
        "/api/admin/collections",
        json!({"slug": "archive", "fields": [text("title")]}),
    )
    .await;
    // More documents than an index build at a threshold of 1 may scan inline.
    sqlx::query(
        "INSERT INTO documents (id, tenant_id, collection_id, status, published)
         SELECT gen_random_uuid(), $1, id, 'published', '{}'
         FROM collections, generate_series(1, 100) WHERE schema->>'slug' = 'archive'",
    )
    .bind(tachyon_db::DEFAULT_TENANT)
    .execute(&pool)
    .await
    .unwrap();
    let low = with(&pool, Some(1), 0).await;
    let unique =
        json!({"slug": "pages", "fields": [{"name": "path", "type": "text", "unique": true}]});
    let res = call(&low, "POST", "/api/admin/collections", unique).await;
    assert_eq!(res.status, 202, "{}", res.json);
    let location = res.headers["location"].to_str().unwrap().to_owned();
    let pages = serde_json::from_value(json!({"slug": "pages", "fields": []})).unwrap();
    tachyon_db::collections::create(&pool, &pages)
        .await
        .unwrap();
    let _worker = with(&pool, None, 1).await;
    let done = finished(&app, &location).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert_eq!(done["result"]["status"], 409, "{done}");
    assert_eq!(done["result"]["problem"]["code"], "taken", "{done}");
    assert_eq!(
        done["result"]["problem"]["detail"],
        "collection `pages` already exists"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn turning_drafts_off_with_pending_drafts_carries_code_drafts(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    let res = pending_drafts(&pool, &app).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "drafts", "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn duplicates_at_save_carry_code_duplicates(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let res = duplicates(&app).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["code"], "duplicates", "{}", res.json);
    assert_eq!(res.json["errors"][0]["path"], "title");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn referrers_carry_code_referenced(pool: PgPool) {
    let app = common::admin_app(pool).await;
    for (res, status) in [
        (upload_referrer(&app).await, 409),
        (dependent_join(&app).await, 422),
        (dependent_rule(&app).await, 422),
        (block_in_use(&app).await, 409),
    ] {
        assert_problem(&res, status);
        assert_eq!(res.json["code"], "referenced", "{}", res.json);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_folders_slug_clash_carries_no_code(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    let (known, unknown) = folders_clash(&pool, &app).await;
    for res in [known, unknown] {
        assert_problem(&res, 409);
        assert_eq!(res.json["detail"], tachyon_db::folders::TAKEN);
        assert!(res.json.get("code").is_none(), "{}", res.json);
    }
}

/// The `detail`, or the first error's message for a 422.
fn said(res: &Res) -> &str {
    match res.json["detail"].as_str() {
        Some(d) => d,
        None => res.json["errors"][0]["message"].as_str().unwrap(),
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn statuses_and_details_are_unchanged(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    let (job, queued) = while_queued(&pool, &app).await;
    let queued_detail = format!("a change to `notes` is already queued; wait for job {job}");
    let (known, unknown) = folders_clash(&pool, &app).await;
    for (res, status, detail) in [
        (needs_confirming(&app).await, 409, CONFIRM),
        (queued, 409, queued_detail.as_str()),
        (taken(&app).await, 409, "collection `taken` already exists"),
        (
            pending_drafts(&pool, &app).await,
            409,
            "1 document has an unpublished draft; publish or delete it first",
        ),
        (
            duplicates(&app).await,
            422,
            "has duplicate values; make them unique first",
        ),
        (
            upload_referrer(&app).await,
            409,
            "media can't stop holding files while these upload fields point at it: covered.cover; change them first",
        ),
        (
            dependent_join(&app).await,
            422,
            "this change would break categories: field `articles`: articles has no field `category`",
        ),
        (
            dependent_rule(&app).await,
            422,
            "this change would break tagged: access.read: where[tag.name][equals]: `tag.name`: tags has no field `name`",
        ),
        (
            block_in_use(&app).await,
            409,
            "pages uses the shared block `cta`; remove it there first",
        ),
        (known, 409, tachyon_db::folders::TAKEN),
        (unknown, 409, tachyon_db::folders::TAKEN),
    ] {
        assert_problem(&res, status);
        assert_eq!(said(&res), detail, "{}", res.json);
    }
}

/// A change to the shared block at the bottom of `pages`' chain that nests it one block
/// too deep: only the change itself sees it, as a server's checks skip a schema that won't
/// expand.
async fn over_nested(app: &Router) -> Res {
    let deepest = tachyon_core::schema::MAX_BLOCK_NESTING;
    let block = |i: usize, inner: Option<String>| {
        let fields = match inner {
            Some(r) => json!([{"name": "inner", "type": "blocks", "blocks": [{"blockRef": r}]}]),
            None => json!([text("label")]),
        };
        json!({"slug": format!("b{i}"), "kind": "block", "fields": fields})
    };
    create(app, "/api/admin/collections", block(deepest + 1, None)).await;
    create(app, "/api/admin/collections", block(deepest, None)).await;
    for i in (1..deepest).rev() {
        create(
            app,
            "/api/admin/collections",
            block(i, Some(format!("b{}", i + 1))),
        )
        .await;
    }
    let layout = json!({"name": "layout", "type": "blocks", "blocks": [{"blockRef": "b1"}]});
    create(
        app,
        "/api/admin/collections",
        json!({"slug": "nested", "fields": [layout]}),
    )
    .await;
    let deeper =
        json!({"schema": block(deepest, Some(format!("b{}", deepest + 1))), "confirm": true});
    call(
        app,
        "PUT",
        &format!("/api/admin/collections/b{deepest}"),
        deeper,
    )
    .await
}

/// Turning drafts off `drafted` while `picks` filters it on `_status`.
async fn status_referrer(app: &Router) -> Res {
    let drafted = |on: bool| json!({"slug": "drafted", "versions": {"drafts": on}, "fields": [text("title")]});
    create(app, "/api/admin/collections", drafted(true)).await;
    let pick = json!({"name": "post", "type": "relationship", "relationTo": "drafted",
                      "filterOptions": {"_status": {"equals": "published"}}});
    create(
        app,
        "/api/admin/collections",
        json!({"slug": "picks", "fields": [pick]}),
    )
    .await;
    let off = json!({"schema": drafted(false), "confirm": true});
    call(app, "PUT", "/api/admin/collections/drafted", off).await
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn breaking_another_schema_inside_the_change_carries_code_referenced(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let res = over_nested(&app).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["code"], "referenced", "{}", res.json);
    assert_eq!(
        said(&res),
        "this change would break b1: field `inner`: shared blocks can nest at most 8 deep: b1 → b2 → b3 → b4 → b5 → b6 → b7 → b8 → b9"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn filters_on_status_carry_code_referenced(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let res = status_referrer(&app).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["code"], "referenced", "{}", res.json);
    assert_eq!(
        said(&res),
        "drafted can't turn drafts off while these filters use `_status` on it: picks.post; change them first"
    );
}
