//! Before a collection or global is deleted, the Admin sees what would go with it and which
//! other schemas still depend on it.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use common::{ADMIN, PASSWORD, Res, app_as, assert_problem, png, send, signed_in, upload};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{Options, UploadsConfig};
use tachyon_media::storage::{StorageConfig, Storages};

/// A test's spool and store, removed with everything in them when the test is done.
fn dir() -> tempfile::TempDir {
    let base = tempfile::Builder::new()
        .prefix("tachyon-schema-delete-")
        .tempdir()
        .unwrap();
    for sub in ["spool", "store"] {
        std::fs::create_dir_all(base.path().join(sub)).unwrap();
    }
    base
}

/// The API with a local store, set up and signed in as its first Admin.
async fn admin(pool: &PgPool, d: &tempfile::TempDir) -> Router {
    let storages = Storages::open(&BTreeMap::from([(
        "default".into(),
        StorageConfig::local(d.path().join("store")),
    )]))
    .unwrap();
    let options = Options {
        uploads: UploadsConfig {
            temp_dir: d.path().join("spool"),
            storages: Arc::new(storages),
            ..UploadsConfig::default()
        },
        ..Options::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    let body = json!({"email": ADMIN, "name": "Ada", "password": PASSWORD});
    let res = send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "setup: {}", res.json);
    signed_in(app, ADMIN).await
}

async fn ok(app: &Router, method: &str, uri: &str, body: Value) -> Value {
    let text = (!body.is_null()).then(|| body.to_string());
    let res = send(app, method, uri, text.as_deref()).await;
    assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    res.json
}

async fn schema(app: &Router, schema: Value) {
    ok(app, "POST", "/api/admin/collections", schema).await;
}

async fn preview(app: &Router, slug: &str) -> Res {
    send(
        app,
        "POST",
        &format!("/api/admin/collections/{slug}/delete-preview"),
        None,
    )
    .await
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn delete_preview_counts_documents_trash_versions_and_files(pool: PgPool) {
    let d = dir();
    let app = admin(&pool, &d).await;
    schema(
        &app,
        json!({"slug": "notes", "versions": {"drafts": true},
               "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    let mut ids = Vec::new();
    for title in ["a", "b", "c", "d"] {
        let doc = ok(&app, "POST", "/api/notes", json!({"title": title})).await;
        ids.push(doc["id"].as_str().unwrap().to_owned());
    }
    ok(
        &app,
        "PATCH",
        &format!("/api/notes/{}", ids[0]),
        json!({"title": "a2"}),
    )
    .await;
    let res = send(&app, "DELETE", &format!("/api/notes/{}", ids[3]), None).await;
    assert_eq!(res.status, 204, "{}", res.json);

    let res = preview(&app, "notes").await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(
        res.json,
        // Each save keeps a version: four creates and one edit.
        json!({"documents": 3, "trashed": 1, "versions": 5, "files": 0, "referrers": []})
    );

    schema(&app, json!({"slug": "media", "upload": true, "fields": []})).await;
    for name in ["one.png", "two.png"] {
        let res = upload(&app, "POST", "/api/media", Some(&png(4, 4)), name, None).await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    // A file uploaded but not yet claimed goes with the collection; one already on its
    // way out doesn't count.
    for state in ["pending", "gone"] {
        sqlx::query(
            "INSERT INTO files (id, tenant_id, collection_id, storage, key, filename, mime_type,
                                filesize, names, state)
             SELECT gen_random_uuid(), tenant_id, collection_id, storage, key || $1, filename,
                    mime_type, filesize, names, $1
             FROM files LIMIT 1",
        )
        .bind(state)
        .execute(&pool)
        .await
        .unwrap();
    }
    let res = preview(&app, "media").await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(
        res.json,
        json!({"documents": 2, "trashed": 0, "versions": 0, "files": 3, "referrers": []})
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn delete_preview_lists_each_referrer(pool: PgPool) {
    let d = dir();
    let app = admin(&pool, &d).await;
    schema(
        &app,
        json!({"slug": "notes", "fields": [{"name": "body", "type": "text"}]}),
    )
    .await;
    schema(
        &app,
        json!({"slug": "products", "upload": true, "fields": [
            {"name": "title", "type": "text"},
            {"name": "note", "type": "relationship", "relationTo": "notes"}
        ]}),
    )
    .await;
    schema(
        &app,
        json!({"slug": "reviews", "fields": [{"name": "body", "type": "text"}]}),
    )
    .await;
    schema(
        &app,
        json!({"slug": "posts", "fields": [
            {"name": "product", "type": "relationship", "relationTo": "products"},
            {"name": "productTitle", "type": "text", "virtual": "product.title"},
            {"name": "review", "type": "relationship", "relationTo": "reviews"}
        ]}),
    )
    .await;
    schema(
        &app,
        json!({"slug": "pages", "fields": [
            {"name": "featured", "type": "upload", "relationTo": "products"}
        ]}),
    )
    .await;
    // The join on notes names products itself.
    let notes = json!({"slug": "notes", "fields": [
        {"name": "body", "type": "text"},
        {"name": "links", "type": "join", "collection": "products", "on": "note"}
    ]});
    ok(
        &app,
        "PUT",
        "/api/admin/collections/notes",
        json!({"schema": notes}),
    )
    .await;
    // Reviews never name products, but their join filters through posts.product.
    let reviews = json!({"slug": "reviews", "fields": [
        {"name": "body", "type": "text"},
        {"name": "posts", "type": "join", "collection": "posts", "on": "review",
         "where": {"product.title": {"equals": "x"}}}
    ]});
    ok(
        &app,
        "PUT",
        "/api/admin/collections/reviews",
        json!({"schema": reviews}),
    )
    .await;

    let res = preview(&app, "products").await;
    assert_eq!(res.status, 200, "{}", res.json);
    let mut referrers = res.json["referrers"].clone();
    // The message is the filter check's own; only that there is one matters here.
    let message = referrers[4]["message"].take();
    assert!(message.is_string(), "{}", res.json);
    assert_eq!(
        referrers,
        json!([
            {"slug": "notes", "path": "links"},
            {"slug": "pages", "path": "featured"},
            {"slug": "posts", "path": "product"},
            {"slug": "posts", "path": "productTitle"},
            {"slug": "reviews", "place": "fields.1.where", "message": null}
        ])
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn delete_preview_of_a_shared_block_is_404(pool: PgPool) {
    let d = dir();
    let app = admin(&pool, &d).await;
    schema(
        &app,
        json!({"slug": "cta", "kind": "block", "fields": [{"name": "label", "type": "text"}]}),
    )
    .await;
    assert_problem(&preview(&app, "cta").await, 404);
    assert_problem(&preview(&app, "nothing").await, 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn delete_preview_needs_the_schemas_ability(pool: PgPool) {
    let d = dir();
    let app = admin(&pool, &d).await;
    schema(
        &app,
        json!({"slug": "notes", "fields": [{"name": "body", "type": "text"}]}),
    )
    .await;
    let editor = app_as(&pool, "editor@example.com", "editor").await;
    assert_problem(&preview(&editor, "notes").await, 403);
    // No probing for which slugs exist.
    assert_problem(&preview(&editor, "nothing").await, 403);
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    assert_problem(&preview(&anon, "notes").await, 401);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn delete_preview_of_a_built_in_collection_is_refused(pool: PgPool) {
    let d = dir();
    let app = admin(&pool, &d).await;
    schema(
        &app,
        json!({"slug": "notes", "folders": true, "fields": [{"name": "body", "type": "text"}]}),
    )
    .await;
    for slug in ["users", "folders"] {
        let res = preview(&app, slug).await;
        assert_problem(&res, 409);
        assert_eq!(
            res.json["detail"],
            format!("{slug} is built in and can't be deleted.")
        );
    }
}
