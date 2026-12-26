//! Before a collection or global is deleted, the Admin sees what would go with it and which
//! other schemas still depend on it.
#![allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use common::{ADMIN, PASSWORD, Res, app_as, assert_problem, png, send, signed_in, upload};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{LivePreviewConfig, Options, UploadsConfig};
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

/// A site to preview on, so preview tokens and share links can be minted.
fn site() -> LivePreviewConfig {
    LivePreviewConfig {
        site_url: Some("https://site.example/".into()),
        ..LivePreviewConfig::default()
    }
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
        live_preview: site(),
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
        json!({"documents": 3, "trashed": 1, "versions": 5, "files": 0, "referrers": [],
               "foldersWidened": [], "foldersWidenedInTrash": []})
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
        json!({"documents": 2, "trashed": 0, "versions": 0, "files": 3, "referrers": [],
               "foldersWidened": [], "foldersWidenedInTrash": []})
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

/// The API on `d`'s store, as `admin`, with the schema job threshold `inline_rows` and
/// `workers` job workers.
async fn api(
    pool: &PgPool,
    d: &tempfile::TempDir,
    inline_rows: Option<i64>,
    workers: usize,
) -> Router {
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
        jobs: tachyon_api::JobsConfig {
            workers,
            ..Default::default()
        },
        schema_inline_rows: inline_rows,
        live_preview: site(),
        ..Options::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    signed_in(app, ADMIN).await
}

async fn delete(app: &Router, uri: &str) -> Res {
    send(
        app,
        "DELETE",
        &format!("/api/admin/collections/{uri}"),
        None,
    )
    .await
}

/// How many rows of `table` hold `column = id`.
async fn rows(pool: &PgPool, table: &str, column: &str, id: &str) -> i64 {
    // Only this file's own literals reach it.
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM {table} WHERE {column}::text = $1"
    )))
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The stored ID of `slug`.
async fn id_of(app: &Router, slug: &str) -> String {
    let c = ok(
        app,
        "GET",
        &format!("/api/admin/collections/{slug}"),
        Value::Null,
    )
    .await;
    c["id"].as_str().unwrap().to_owned()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_empty_collection_is_deleted_without_confirm(pool: PgPool) {
    let d = dir();
    let app = admin(&pool, &d).await;
    schema(
        &app,
        json!({"slug": "notes", "fields": [{"name": "body", "type": "text"}]}),
    )
    .await;
    let res = delete(&app, "notes").await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_problem(
        &send(&app, "GET", "/api/admin/collections/notes", None).await,
        404,
    );
    assert_problem(&send(&app, "GET", "/api/notes", None).await, 404);
    assert_problem(&delete(&app, "notes").await, 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_collection_with_content_needs_confirm_then_goes(pool: PgPool) {
    let d = dir();
    let app = admin(&pool, &d).await;
    schema(
        &app,
        json!({"slug": "notes", "versions": {"drafts": true},
               "admin": {"preview": {"url": "/n/{title}", "shareUrl": "/s/{title}?token={token}"}},
               "fields": [
            {"name": "title", "type": "text"},
            {"name": "parent", "type": "relationship", "relationTo": "notes"}
        ]}),
    )
    .await;
    let first = ok(&app, "POST", "/api/notes", json!({"title": "a"})).await;
    let first = first["id"].as_str().unwrap().to_owned();
    // A preview token and a share link of one of its documents.
    ok(
        &app,
        "POST",
        &format!("/api/notes/{first}/preview"),
        json!({"previewToken": true}),
    )
    .await;
    ok(
        &app,
        "POST",
        &format!("/api/notes/{first}/share"),
        json!({"expiresIn": 3600}),
    )
    .await;
    for title in ["b", "c", "d"] {
        ok(
            &app,
            "POST",
            "/api/notes",
            json!({"title": title, "parent": first}),
        )
        .await;
    }
    let last: String = sqlx::query_scalar(
        "SELECT id::text FROM documents WHERE draft->>'title' = 'd' OR published->>'title' = 'd'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let res = send(&app, "DELETE", &format!("/api/notes/{last}"), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    let id = id_of(&app, "notes").await;
    assert_eq!(rows(&pool, "preview_tokens", "collection_id", &id).await, 2);
    // A link into it from another collection's document, left by a field since removed.
    schema(
        &app,
        json!({"slug": "others", "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    let other = ok(&app, "POST", "/api/others", json!({"title": "o"})).await;
    sqlx::query(
        "INSERT INTO relations (tenant_id, from_doc, field_path, to_doc)
         SELECT tenant_id, $1::uuid, 'gone', $2::uuid FROM documents WHERE id = $2::uuid",
    )
    .bind(other["id"].as_str().unwrap())
    .bind(&first)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(rows(&pool, "relations", "to_doc", &first).await, 4);

    let res = delete(&app, "notes").await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "confirm");
    assert_eq!(
        res.json["detail"],
        "Deleting notes removes 4 documents, 4 versions and 0 files. Send it again with confirm=true to go ahead."
    );
    assert_eq!(res.json["preview"]["documents"], 3);
    assert_eq!(res.json["preview"]["trashed"], 1);
    assert_eq!(res.json["preview"]["referrers"], json!([]));
    assert_eq!(rows(&pool, "documents", "collection_id", &id).await, 4);

    let res = delete(&app, "notes?confirm=true").await;
    assert_eq!(res.status, 204, "{}", res.json);
    for table in ["documents", "versions", "preview_tokens"] {
        assert_eq!(rows(&pool, table, "collection_id", &id).await, 0, "{table}");
    }
    assert_eq!(rows(&pool, "collections", "id", &id).await, 0);
    assert_eq!(rows(&pool, "relations", "to_doc", &first).await, 0);
    // Every ID it held stays retired.
    assert_eq!(rows(&pool, "retired_ids", "id", &first).await, 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn its_files_leave_storage_unless_another_holds_them(pool: PgPool) {
    let d = dir();
    let app = admin(&pool, &d).await;
    for slug in ["media", "other"] {
        schema(&app, json!({"slug": slug, "upload": true, "fields": []})).await;
    }
    for name in ["shared.png", "own.png"] {
        let res = upload(&app, "POST", "/api/media", Some(&png(4, 4)), name, None).await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    let id = id_of(&app, "media").await;
    let other = id_of(&app, "other").await;
    // Keys hold each file's own ID (`object_key`), so two files never share one on their
    // own; this row of another collection's is stored under `shared.png`'s key by hand.
    sqlx::query(
        "INSERT INTO files (id, tenant_id, collection_id, storage, key, filename, mime_type,
                            filesize, names, state)
         SELECT gen_random_uuid(), tenant_id, $2::uuid, storage, key, filename, mime_type,
                filesize, names, 'live'
         FROM files WHERE collection_id = $1::uuid AND filename = 'shared.png'",
    )
    .bind(&id)
    .bind(&other)
    .execute(&pool)
    .await
    .unwrap();
    // One already on its way out and one not yet claimed go too.
    for state in ["pending", "gone"] {
        sqlx::query(
            "INSERT INTO files (id, tenant_id, collection_id, storage, key, filename, mime_type,
                                filesize, names, state)
             SELECT gen_random_uuid(), tenant_id, collection_id, storage, key || $1, filename,
                    mime_type, filesize, names, $1
             FROM files WHERE collection_id = $2::uuid LIMIT 1",
        )
        .bind(state)
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    }
    let objects = |d: &tempfile::TempDir| {
        let mut names = Vec::new();
        collect(&d.path().join("store").join("media"), &mut names);
        names.sort();
        names
    };
    assert_eq!(objects(&d), ["own.png", "shared.png"]);

    let res = delete(&app, "media?confirm=true").await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_eq!(rows(&pool, "files", "collection_id", &id).await, 0);
    // The cleanups do the rest: the pending file's once its upload can't still be storing.
    sqlx::query("UPDATE jobs SET run_at = now() WHERE kind = 'file_cleanup' AND state = 'queued'")
        .execute(&pool)
        .await
        .unwrap();
    let _worker = api(&pool, &d, None, 1).await;
    for _ in 0..200 {
        let left: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM jobs WHERE kind = 'file_cleanup' AND state IN ('queued', 'running')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if left == 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    // The key another file still serves is kept.
    assert_eq!(objects(&d), ["shared.png"]);
}

/// The file names under `dir`, at any depth.
fn collect(dir: &std::path::Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries {
        let p = e.unwrap().path();
        if p.is_dir() {
            collect(&p, out);
        } else {
            out.push(p.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn each_referrer_kind_refuses_it(pool: PgPool) {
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
    let posts = json!({"slug": "posts", "fields": [
        {"name": "product", "type": "relationship", "relationTo": "products"}
    ]});
    let cases = [
        (
            "relationship",
            vec![posts.clone()],
            json!({"slug": "posts", "path": "product"}),
        ),
        (
            "upload",
            vec![json!({"slug": "pages", "fields": [
                {"name": "featured", "type": "upload", "relationTo": "products"}
            ]})],
            json!({"slug": "pages", "path": "featured"}),
        ),
        (
            "rich text",
            vec![json!({"slug": "articles", "fields": [
                {"name": "body", "type": "richText", "relationTo": ["products"]}
            ]})],
            json!({"slug": "articles", "path": "body"}),
        ),
        (
            "virtual",
            vec![json!({"slug": "cards", "fields": [
                {"name": "product", "type": "relationship", "relationTo": "products"},
                {"name": "productTitle", "type": "text", "virtual": "product.title"}
            ]})],
            json!({"slug": "cards", "path": "productTitle"}),
        ),
        (
            "access rule",
            vec![
                posts.clone(),
                json!({"slug": "ruled", "access": {"read": {"post.product.title": "x"}},
                       "fields": [{"name": "post", "type": "relationship", "relationTo": "posts"}]}),
            ],
            json!({"slug": "ruled", "place": "access.read"}),
        ),
    ];
    for (kind, schemas, listed) in cases {
        for s in &schemas {
            schema(&app, s.clone()).await;
        }
        let res = delete(&app, "products?confirm=true").await;
        assert_problem(&res, 409);
        assert_eq!(res.json["code"], "referenced", "{kind}: {}", res.json);
        let found = res.json["referrers"].as_array().unwrap().iter().any(|r| {
            r["slug"] == listed["slug"]
                && (r["path"] == listed["path"] || r["place"] == listed["place"])
        });
        assert!(found, "{kind}: {}", res.json);
        assert!(
            res.json["detail"].as_str().unwrap().contains("links here"),
            "{kind}: {}",
            res.json
        );
        ok(&app, "GET", "/api/admin/collections/products", Value::Null).await;
        for s in schemas.iter().rev() {
            let res = delete(&app, s["slug"].as_str().unwrap()).await;
            assert_eq!(res.status, 204, "{kind}: {}", res.json);
        }
    }
    // A join on notes, whose `on` is products' own field.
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
    let res = delete(&app, "products?confirm=true").await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "referenced");
    assert_eq!(
        res.json["referrers"],
        json!([{"slug": "notes", "path": "links"}])
    );
    assert_eq!(
        res.json["detail"],
        "products can't be deleted while other schemas depend on it: notes.links links here. Change those first."
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_broken_schema_refuses_it_saying_so(pool: PgPool) {
    let d = dir();
    let app = admin(&pool, &d).await;
    for slug in ["notes", "stale", "unplaced"] {
        schema(
            &app,
            json!({"slug": slug, "fields": [{"name": "body", "type": "text"}]}),
        )
        .await;
    }
    // Stored before such checks, or by hand: a join on a collection that's gone, and a
    // shared block that's gone.
    sqlx::query(
        r#"UPDATE collections SET schema = jsonb_set(schema, '{fields}',
               '[{"name": "ghosts", "type": "join", "collection": "ghosts", "on": "x"}]')
           WHERE slug = 'stale'"#,
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        r#"UPDATE collections SET schema = jsonb_set(schema, '{fields}',
               '[{"name": "layout", "type": "blocks", "blocks": [{"blockRef": "gone"}]}]')
           WHERE slug = 'unplaced'"#,
    )
    .execute(&pool)
    .await
    .unwrap();
    let res = delete(&app, "notes").await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "referenced", "{}", res.json);
    let referrers = res.json["referrers"].as_array().unwrap();
    let slugs: Vec<&str> = referrers
        .iter()
        .map(|r| r["slug"].as_str().unwrap())
        .collect();
    assert_eq!(slugs, ["stale", "unplaced"], "{}", res.json);
    assert!(
        referrers.iter().all(|r| r["broken"] == true),
        "{}",
        res.json
    );
    let detail = res.json["detail"].as_str().unwrap();
    assert!(detail.contains("stale is already broken: "), "{detail}");
    assert!(detail.contains("unplaced is already broken: "), "{detail}");
    assert!(!detail.contains("links here"), "{detail}");
    ok(&app, "GET", "/api/admin/collections/notes", Value::Null).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_referrer_saved_after_the_preview_still_refuses(pool: PgPool) {
    let d = dir();
    let app = admin(&pool, &d).await;
    schema(
        &app,
        json!({"slug": "notes", "fields": [{"name": "body", "type": "text"}]}),
    )
    .await;
    schema(
        &app,
        json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    let res = preview(&app, "notes").await;
    assert_eq!(res.json["referrers"], json!([]), "{}", res.json);
    let posts = json!({"slug": "posts", "fields": [
        {"name": "title", "type": "text"},
        {"name": "note", "type": "relationship", "relationTo": "notes"}
    ]});
    ok(
        &app,
        "PUT",
        "/api/admin/collections/posts",
        json!({"schema": posts}),
    )
    .await;
    let res = delete(&app, "notes").await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "referenced");
    assert_eq!(
        res.json["referrers"],
        json!([{"slug": "posts", "path": "note"}])
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_global_is_deleted(pool: PgPool) {
    let d = dir();
    let app = admin(&pool, &d).await;
    schema(
        &app,
        json!({"slug": "site", "kind": "global", "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    ok(
        &app,
        "PATCH",
        "/api/globals/site",
        json!({"title": "Hello"}),
    )
    .await;
    let res = delete(&app, "site").await;
    assert_eq!(res.json["code"], "confirm", "{}", res.json);
    let res = delete(&app, "site?confirm=true").await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_problem(
        &send(&app, "GET", "/api/admin/collections/site", None).await,
        404,
    );
    assert_problem(&send(&app, "GET", "/api/globals/site", None).await, 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn users_and_folders_are_refused(pool: PgPool) {
    let d = dir();
    let app = admin(&pool, &d).await;
    schema(
        &app,
        json!({"slug": "notes", "folders": true, "fields": [{"name": "body", "type": "text"}]}),
    )
    .await;
    // Before the version: it's built in whatever version the caller holds.
    for uri in [
        "users",
        "folders",
        "users?confirm=true",
        "folders?schemaVersion=999",
    ] {
        let res = delete(&app, uri).await;
        assert_problem(&res, 409);
        let slug = uri.split('?').next().unwrap();
        assert_eq!(
            res.json["detail"],
            format!("{slug} is built in and can't be deleted.")
        );
        assert!(res.json.get("code").is_none(), "{}", res.json);
    }
    ok(&app, "GET", "/api/admin/collections/folders", Value::Null).await;
}

/// A `folders` of your own, made where the built-in one was unused, is like any other.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn your_own_folders_can_be_deleted(pool: PgPool) {
    let d = dir();
    let app = admin(&pool, &d).await;
    let mine = json!({"slug": "folders", "fields": [{"name": "title", "type": "text"}]});
    ok(&app, "POST", "/api/admin/collections", mine).await;
    let res = preview(&app, "folders").await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = delete(&app, "folders").await;
    assert_eq!(res.status, 204, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_big_delete_runs_as_a_job(pool: PgPool) {
    let d = dir();
    let app = admin(&pool, &d).await;
    let app = {
        drop(app);
        api(&pool, &d, Some(1), 0).await
    };
    schema(
        &app,
        json!({"slug": "notes", "fields": [{"name": "body", "type": "text"}]}),
    )
    .await;
    for body in ["a", "b", "c"] {
        ok(&app, "POST", "/api/notes", json!({"body": body})).await;
    }
    // Refused before it's queued, not by the job.
    let res = delete(&app, "notes").await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "confirm");

    let res = delete(&app, "notes?confirm=true").await;
    assert_eq!(res.status, 202, "{}", res.json);
    let job = res.json["job"].clone();
    assert_eq!(job["kind"], "schema_delete");
    let location = res.headers["location"].to_str().unwrap().to_owned();
    assert_eq!(
        location,
        format!("/api/admin/jobs/{}", job["id"].as_str().unwrap())
    );
    // One change to a schema at a time.
    let res = delete(&app, "notes?confirm=true").await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "queued", "{}", res.json);

    let _worker = api(&pool, &d, None, 1).await;
    let mut state = Value::Null;
    for _ in 0..200 {
        let res = send(&app, "GET", &location, None).await;
        assert_eq!(res.status, 200, "{}", res.json);
        state = res.json["state"].clone();
        if state == "done" || state == "failed" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(state, "done");
    assert_problem(
        &send(&app, "GET", "/api/admin/collections/notes", None).await,
        404,
    );
    // This server learns of the worker's delete by notification, a moment later.
    let mut res = send(&app, "GET", "/api/notes", None).await;
    for _ in 0..200 {
        if res.status == 404 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        res = send(&app, "GET", "/api/notes", None).await;
    }
    assert_problem(&res, 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stale_delete_is_refused(pool: PgPool) {
    let d = dir();
    let app = admin(&pool, &d).await;
    schema(
        &app,
        json!({"slug": "notes", "fields": [{"name": "body", "type": "text"}]}),
    )
    .await;
    let res = delete(&app, "notes?schemaVersion=0").await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "stale");
    let version =
        ok(&app, "GET", "/api/admin/collections/notes", Value::Null).await["schemaVersion"].clone();
    let res = delete(&app, &format!("notes?schemaVersion={version}")).await;
    assert_eq!(res.status, 204, "{}", res.json);
}

/// A slug made again starts above every version its old schema reached, so a client still
/// holding one can't save over the new schema.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_recreated_slug_never_reuses_a_version(pool: PgPool) {
    let d = dir();
    let app = admin(&pool, &d).await;
    let notes = |n: usize| {
        let fields: Vec<Value> = (0..n)
            .map(|i| json!({"name": format!("f{i}"), "type": "text"}))
            .collect();
        json!({"slug": "notes", "fields": fields})
    };
    schema(&app, notes(1)).await;
    for n in 2..5 {
        ok(
            &app,
            "PUT",
            "/api/admin/collections/notes",
            json!({"schema": notes(n)}),
        )
        .await;
    }
    let old = ok(&app, "GET", "/api/admin/collections/notes", Value::Null).await["schemaVersion"]
        .as_i64()
        .unwrap();
    // Above whatever any other schema reached, so this test sees the delete's own mark.
    assert!(
        old > sqlx::query_scalar::<_, i32>(
            "SELECT max(schema_version) FROM collections WHERE slug <> 'notes'"
        )
        .fetch_one(&pool)
        .await
        .unwrap() as i64
    );
    let res = delete(&app, "notes").await;
    assert_eq!(res.status, 204, "{}", res.json);
    schema(&app, notes(1)).await;
    let new = ok(&app, "GET", "/api/admin/collections/notes", Value::Null).await["schemaVersion"]
        .as_i64()
        .unwrap();
    assert!(new > old, "{new} after {old}");
}

/// A folder's stored `collections`, in `copy`, by its name.
async fn listed(pool: &PgPool, name: &str, copy: &str) -> Option<Value> {
    sqlx::query_scalar(
        "SELECT CASE WHEN $2 = 'draft' THEN draft ELSE published END -> 'collections'
         FROM documents WHERE published ->> 'name' = $1",
    )
    .bind(name)
    .bind(copy)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn folders_forget_the_deleted_slug(pool: PgPool) {
    let d = dir();
    let app = admin(&pool, &d).await;
    for slug in ["notes", "posts"] {
        schema(
            &app,
            json!({"slug": slug, "folders": true, "fields": [{"name": "body", "type": "text"}]}),
        )
        .await;
    }
    let mut ids = BTreeMap::new();
    for (name, collections) in [
        ("Mixed", json!(["notes", "posts"])),
        ("Only", json!(["notes"])),
        ("Any", json!([])),
        ("Trashed", json!(["notes", "posts"])),
        ("TrashedOnly", json!(["notes"])),
    ] {
        let f = ok(
            &app,
            "POST",
            "/api/folders",
            json!({"name": name, "collections": collections}),
        )
        .await;
        ids.insert(name, f["id"].as_str().unwrap().to_owned());
    }
    for name in ["Trashed", "TrashedOnly"] {
        let res = send(&app, "DELETE", &format!("/api/folders/{}", ids[name]), None).await;
        assert_eq!(res.status, 204, "{}", res.json);
    }
    // Folders keep no drafts of their own; a draft copy stored all the same is rewritten too.
    sqlx::query(
        r#"UPDATE documents SET draft = jsonb_set(published, '{collections}', '["notes"]')
           WHERE published ->> 'name' = 'Mixed'"#,
    )
    .execute(&pool)
    .await
    .unwrap();
    let options = |c: &Value| c["schema"]["fields"][2]["options"].clone();
    let before = ok(&app, "GET", "/api/admin/collections/folders", Value::Null).await;
    assert_eq!(options(&before), json!(["notes", "posts", "users"]));

    // Those that would then hold anything: by either copy, and not in the trash.
    let res = preview(&app, "notes").await;
    assert_eq!(
        res.json["foldersWidened"],
        json!(["Mixed", "Only"]),
        "{}",
        res.json
    );
    // Those in the trash apart, needing no confirm: restoring one is when it'd hold anything.
    assert_eq!(
        res.json["foldersWidenedInTrash"],
        json!(["TrashedOnly"]),
        "{}",
        res.json
    );
    let res = delete(&app, "notes").await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "confirm");
    assert_eq!(
        res.json["detail"],
        "Deleting notes removes 0 documents, 0 versions and 0 files, and 2 folders will then hold any collection. Send it again with confirm=true to go ahead."
    );
    assert_eq!(
        res.json["preview"]["foldersWidened"],
        json!(["Mixed", "Only"])
    );
    assert_eq!(
        res.json["preview"]["foldersWidenedInTrash"],
        json!(["TrashedOnly"])
    );

    let res = delete(&app, "notes?confirm=true").await;
    assert_eq!(res.status, 204, "{}", res.json);
    let after = ok(&app, "GET", "/api/admin/collections/folders", Value::Null).await;
    assert_eq!(options(&after), json!(["posts", "users"]));
    assert_eq!(
        listed(&pool, "Mixed", "published").await,
        Some(json!(["posts"]))
    );
    assert_eq!(
        listed(&pool, "Trashed", "published").await,
        Some(json!(["posts"]))
    );
    // An emptied list is stored as no list, as a folder made with none is.
    assert_eq!(listed(&pool, "Mixed", "draft").await, None);
    assert_eq!(
        listed(&pool, "Only", "published").await,
        listed(&pool, "Any", "published").await
    );
    let read = |name: &str| {
        let uri = format!("/api/folders/{}", ids[name]);
        let app = app.clone();
        async move {
            let mut f = ok(&app, "GET", &uri, Value::Null).await;
            for key in ["id", "name", "createdAt", "updatedAt"] {
                f.as_object_mut().unwrap().remove(key);
            }
            f
        }
    };
    assert_eq!(read("Only").await, read("Any").await);
    let res = ok(
        &app,
        "GET",
        "/api/folders?where[collections][exists]=false&sort=name",
        Value::Null,
    )
    .await;
    let names: Vec<&str> = res["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Any", "Only"], "{res}");
    // Still saved: nothing it lists is missing from the options.
    ok(
        &app,
        "PATCH",
        &format!("/api/folders/{}", ids["Mixed"]),
        json!({"name": "Posts"}),
    )
    .await;
}

/// A queued delete makes its checks again when it runs: a schema that came to depend on
/// the collection meanwhile fails the job, and nothing is deleted.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_queued_delete_is_refused_by_a_referrer_saved_meanwhile(pool: PgPool) {
    let d = dir();
    drop(admin(&pool, &d).await);
    let app = api(&pool, &d, Some(1), 0).await;
    schema(
        &app,
        json!({"slug": "notes", "fields": [{"name": "body", "type": "text"}]}),
    )
    .await;
    for body in ["a", "b", "c"] {
        ok(&app, "POST", "/api/notes", json!({"body": body})).await;
    }
    let res = delete(&app, "notes?confirm=true").await;
    assert_eq!(res.status, 202, "{}", res.json);
    let location = res.headers["location"].to_str().unwrap().to_owned();
    schema(
        &app,
        json!({"slug": "posts", "fields": [
            {"name": "note", "type": "relationship", "relationTo": "notes"}
        ]}),
    )
    .await;

    let _worker = api(&pool, &d, None, 1).await;
    let mut job = Value::Null;
    for _ in 0..200 {
        let res = send(&app, "GET", &location, None).await;
        assert_eq!(res.status, 200, "{}", res.json);
        job = res.json;
        if job["state"] == "done" || job["state"] == "failed" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(job["state"], "failed", "{job}");
    assert_eq!(job["kind"], "schema_delete");
    assert_eq!(job["result"]["status"], 409, "{job}");
    let problem = &job["result"]["problem"];
    assert_eq!(problem["code"], "referenced", "{job}");
    assert_eq!(
        problem["referrers"],
        json!([{"slug": "posts", "path": "note"}])
    );
    ok(&app, "GET", "/api/admin/collections/notes", Value::Null).await;
    let notes = ok(&app, "GET", "/api/notes", Value::Null).await;
    assert_eq!(notes["docs"].as_array().unwrap().len(), 3, "{notes}");
}

/// Files count toward the job threshold too: each is an object to queue for deletion.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_delete_of_many_files_runs_as_a_job(pool: PgPool) {
    let d = dir();
    drop(admin(&pool, &d).await);
    let app = api(&pool, &d, Some(2), 0).await;
    schema(&app, json!({"slug": "media", "upload": true, "fields": []})).await;
    let res = upload(&app, "POST", "/api/media", Some(&png(4, 4)), "a.png", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let id = id_of(&app, "media").await;
    // One document, but three files.
    for n in 0..2 {
        sqlx::query(
            "INSERT INTO files (id, tenant_id, collection_id, storage, key, filename, mime_type,
                                filesize, names, state)
             SELECT gen_random_uuid(), tenant_id, collection_id, storage, key || $1, filename,
                    mime_type, filesize, names, 'pending'
             FROM files WHERE collection_id = $2::uuid LIMIT 1",
        )
        .bind(n.to_string())
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    }
    let res = delete(&app, "media?confirm=true").await;
    assert_eq!(res.status, 202, "{}", res.json);
}

/// Another worker takes a queued delete over while it waits to lock the collection's
/// documents: the run's delete rolls back with its completion, and the job is left as the
/// taker has it.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_delete_taken_over_as_it_runs_deletes_nothing(pool: PgPool) {
    let d = dir();
    let app = admin(&pool, &d).await;
    let app = {
        drop(app);
        api(&pool, &d, Some(1), 0).await
    };
    schema(
        &app,
        json!({"slug": "notes", "fields": [{"name": "body", "type": "text"}]}),
    )
    .await;
    for body in ["a", "b", "c"] {
        ok(&app, "POST", "/api/notes", json!({"body": body})).await;
    }
    let id = id_of(&app, "notes").await;
    let res = delete(&app, "notes?confirm=true").await;
    assert_eq!(res.status, 202, "{}", res.json);
    let job: uuid::Uuid = res.json["job"]["id"].as_str().unwrap().parse().unwrap();
    // Held as a write holds it, so the delete waits there, inside its transaction.
    let mut hold = pool.begin().await.unwrap();
    sqlx::query(
        "SELECT id FROM documents WHERE collection_id = $1::uuid ORDER BY id LIMIT 1
         FOR KEY SHARE",
    )
    .bind(&id)
    .execute(&mut *hold)
    .await
    .unwrap();
    let running = tachyon_api::RunningJobs::default();
    let options = Options {
        jobs: tachyon_api::JobsConfig {
            workers: 1,
            running: running.clone(),
            ..Default::default()
        },
        ..Options::default()
    };
    let _worker = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    common::until_lock_wait(
        &pool,
        "%FROM documents WHERE tenant_id = $1 AND collection_id = $2%ORDER BY id FOR UPDATE",
    )
    .await;
    let attempt = common::take_over(&pool, job).await;
    hold.commit().await.unwrap();
    common::until_runs_end(&running).await;
    assert_eq!(
        common::job_row(&pool, job).await,
        ("running".to_owned(), attempt, None)
    );
    assert_eq!(rows(&pool, "collections", "id", &id).await, 1);
    assert_eq!(rows(&pool, "documents", "collection_id", &id).await, 3);
}
