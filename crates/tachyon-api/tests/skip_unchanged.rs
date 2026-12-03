//! `?skipUnchanged=true` on a collection PATCH: a write that changes nothing writes nothing.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use common::{
    ADMIN, PASSWORD, Res, admin_app, app_as, assert_problem, png, send, signed_in, upload,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{Options, UploadsConfig};
use tachyon_media::storage::{StorageConfig, Storages};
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

async fn versions(pool: &PgPool, id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM versions WHERE document_id = $1")
        .bind(id.parse::<Uuid>().unwrap())
        .fetch_one(pool)
        .await
        .unwrap()
}

/// `posts` with drafts and autosave: `title`, a `body` rich text with a `callout` block,
/// a `rows` array and a `layout` of blocks.
async fn blog(pool: &PgPool) -> Router {
    let admin = admin_app(pool.clone()).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(
            json!({"slug": "posts", "versions": {"drafts": {"autosave": {"interval": 2000}}},
            "fields": [
                {"name": "title", "type": "text"},
                {"name": "body", "type": "richText", "blocks": [
                    {"slug": "callout", "fields": [{"name": "kind", "type": "text"}]}
                ]},
                {"name": "rows", "type": "array", "fields": [{"name": "label", "type": "text"}]},
                {"name": "layout", "type": "blocks", "blocks": [
                    {"slug": "hero", "fields": [{"name": "heading", "type": "text"}]}
                ]}
            ]}),
        ),
    )
    .await;
    admin
}

/// A post with every field set, and its URL.
async fn post(admin: &Router) -> (Value, String) {
    let created = ok(
        admin,
        "POST",
        "/api/posts",
        Some(json!({"title": "A",
            "body": {"format": "markdown", "value": "::callout{kind=\"a\"}\n\nHello"},
            "rows": [{"label": "x"}, {"label": "y"}],
            "layout": [{"blockType": "hero", "heading": "H"}, {"blockType": "hero"}]})),
    )
    .await;
    let one = format!("/api/posts/{}", id_of(&created));
    (created, one)
}

fn skip(one: &str) -> String {
    format!("{one}?skipUnchanged=true")
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn identical_input_writes_nothing(pool: PgPool) {
    let admin = blog(&pool).await;
    let (created, one) = post(&admin).await;
    let id = id_of(&created);
    let before = versions(&pool, &id).await;
    let same = json!({"title": created["title"], "body": created["body"], "rows": created["rows"]});
    let res = ok(&admin, "PATCH", &skip(&one), Some(same)).await;
    assert_eq!(versions(&pool, &id).await, before);
    assert_eq!(res["updatedAt"], created["updatedAt"], "{res}");
    assert_eq!(res["title"], "A");
    assert_eq!(res["rows"], created["rows"]);
    let res = ok(&admin, "PATCH", &skip(&one), Some(json!({}))).await;
    assert_eq!(res["updatedAt"], created["updatedAt"], "an empty patch too");
    assert_eq!(versions(&pool, &id).await, before);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn one_changed_field_records_one_version(pool: PgPool) {
    let admin = blog(&pool).await;
    let (created, one) = post(&admin).await;
    let id = id_of(&created);
    let before = versions(&pool, &id).await;
    let res = ok(&admin, "PATCH", &skip(&one), Some(json!({"title": "B"}))).await;
    assert_eq!(res["title"], "B");
    assert_ne!(res["updatedAt"], created["updatedAt"]);
    assert_eq!(versions(&pool, &id).await, before + 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_draft_equal_to_itself_but_not_published_is_a_no_op(pool: PgPool) {
    let admin = blog(&pool).await;
    let (created, one) = post(&admin).await;
    let id = id_of(&created);
    ok(&admin, "POST", &format!("{one}/publish"), None).await;
    let changed = ok(&admin, "PATCH", &one, Some(json!({"title": "B"}))).await;
    let before = versions(&pool, &id).await;
    let res = ok(&admin, "PATCH", &skip(&one), Some(json!({"title": "B"}))).await;
    assert_eq!(res["updatedAt"], changed["updatedAt"]);
    assert_eq!(versions(&pool, &id).await, before);
    let live = ok(&admin, "GET", &one, None).await;
    assert_eq!(live["title"], "A", "the published copy is as it was");
}

/// An admin over an API with file storage under `base`, with an `images` upload collection
/// (`alt`) and one image in it, and that image.
async fn images(pool: &PgPool, base: &std::path::Path) -> (Router, Value) {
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
    let res = send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "setup: {}", res.json);
    let admin = signed_in(app, ADMIN).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(json!({"slug": "images", "upload": true, "versions": true,
                    "fields": [{"name": "alt", "type": "text"}]})),
    )
    .await;
    let alt = json!({"alt": "A"});
    let res = upload(
        &admin,
        "POST",
        "/api/images",
        Some(&png(2, 2)),
        "a.png",
        Some(&alt),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    (admin, res.json)
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_file_part_is_always_written(pool: PgPool) {
    let base = tempfile::tempdir().unwrap();
    let (admin, created) = images(&pool, base.path()).await;
    let image = png(2, 2);
    let id: Uuid = id_of(&created).parse().unwrap();
    let file = || async {
        sqlx::query_scalar::<_, Option<Uuid>>("SELECT published_file FROM documents WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let before = file().await;
    let uri = format!("/api/images/{id}?skipUnchanged=true");
    let res = upload(&admin, "PATCH", &uri, Some(&image), "a.png", None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_ne!(file().await, before, "the same file is written again");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_image_edit_is_always_written(pool: PgPool) {
    let base = tempfile::tempdir().unwrap();
    let (admin, created) = images(&pool, base.path()).await;
    let id = id_of(&created);
    let before = versions(&pool, &id).await;
    // The focal point it already has: an edit all the same.
    let edit = json!({"uploadEdits": {"focalPoint": {"x": 50, "y": 50}}});
    let uri = format!("/api/images/{id}?skipUnchanged=true");
    let res = ok(&admin, "PATCH", &uri, Some(edit)).await;
    assert_ne!(res["updatedAt"], created["updatedAt"], "{res}");
    assert_eq!(versions(&pool, &id).await, before + 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn hand_written_rows_without_ids_are_a_no_op(pool: PgPool) {
    let admin = blog(&pool).await;
    let (created, one) = post(&admin).await;
    let id = id_of(&created);
    let before = versions(&pool, &id).await;
    let rows = json!({"rows": [{"label": "x"}, {"label": "y"}],
        "layout": [{"blockType": "hero", "heading": "H"}, {"blockType": "hero"}]});
    let res = ok(&admin, "PATCH", &skip(&one), Some(rows)).await;
    assert_eq!(res["rows"], created["rows"]);
    assert!(created["layout"][1]["id"].is_string(), "{created}");
    assert_eq!(res["layout"], created["layout"], "the stored ids stay");
    assert_eq!(res["updatedAt"], created["updatedAt"]);
    assert_eq!(versions(&pool, &id).await, before);
}

fn block_ids(doc: &Value) -> Vec<Value> {
    doc["body"]["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|n| n["type"] == "block")
        .map(|n| n["attrs"]["id"].clone())
        .collect()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_changed_markdown_body_keeps_block_ids(pool: PgPool) {
    let admin = blog(&pool).await;
    let md = |s: &str| json!({"body": {"format": "markdown", "value": s}});
    let first = "::callout{kind=\"a\"}";
    let second = "::callout{kind=\"b\"}";
    let created = ok(
        &admin,
        "POST",
        "/api/posts",
        Some(md(&format!("{first}\n\nOne\n\n{second}"))),
    )
    .await;
    let id = id_of(&created);
    let one = skip(&format!("/api/posts/{id}"));
    let ids = block_ids(&created);
    assert_eq!(ids.len(), 2, "{created}");
    assert!(ids.iter().all(Value::is_string), "{created}");

    let before = versions(&pool, &id).await;
    let same = md(&format!("{first}\n\nOne\n\n{second}"));
    ok(&admin, "PATCH", &one, Some(same)).await;
    assert_eq!(
        versions(&pool, &id).await,
        before,
        "the same Markdown is a no-op"
    );

    let changed = ok(
        &admin,
        "PATCH",
        &one,
        Some(md(&format!("{first}\n\nTwo\n\n{second}"))),
    )
    .await;
    assert_eq!(block_ids(&changed), ids, "{changed}");
    assert_eq!(versions(&pool, &id).await, before + 1);

    let inserted = "::callout{kind=\"new\"}";
    let changed = ok(
        &admin,
        "PATCH",
        &one,
        Some(md(&format!("{inserted}\n\n{first}\n\nTwo\n\n{second}"))),
    )
    .await;
    let now = block_ids(&changed);
    assert_eq!(now.len(), 3, "{changed}");
    assert_eq!(
        now[..2],
        ids[..],
        "a block inserted first takes the old first id"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn no_update_right_is_403_even_when_nothing_changes(pool: PgPool) {
    let admin = blog(&pool).await;
    let (created, one) = post(&admin).await;
    let viewer = app_as(&pool, "viewer@example.com", "viewer").await;
    let same = json!({"title": created["title"]});
    assert_problem(&call(&viewer, "PATCH", &skip(&one), Some(same)).await, 403);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn without_the_parameter_identical_input_records_a_version(pool: PgPool) {
    let admin = blog(&pool).await;
    let (created, one) = post(&admin).await;
    let id = id_of(&created);
    let before = versions(&pool, &id).await;
    let same = json!({"title": created["title"], "body": created["body"], "rows": created["rows"]});
    let res = ok(&admin, "PATCH", &one, Some(same)).await;
    assert_ne!(res["updatedAt"], created["updatedAt"]);
    assert_eq!(versions(&pool, &id).await, before + 1);
    let res = ok(
        &admin,
        "PATCH",
        &format!("{one}?skipUnchanged=false"),
        Some(json!({})),
    )
    .await;
    assert_eq!(versions(&pool, &id).await, before + 2, "{res}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn autosave_then_save_without_the_parameter_records_one_version(pool: PgPool) {
    let admin = blog(&pool).await;
    let (created, one) = post(&admin).await;
    let id = id_of(&created);
    let before = versions(&pool, &id).await;
    let uri = format!("{one}?autosave=true");
    ok(&admin, "PATCH", &uri, Some(json!({"title": "B"}))).await;
    assert_eq!(
        versions(&pool, &id).await,
        before,
        "an autosave records none"
    );
    ok(&admin, "PATCH", &one, Some(json!({"title": "B"}))).await;
    assert_eq!(
        versions(&pool, &id).await,
        before + 1,
        "the Save records its own"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn skip_unchanged_must_be_a_boolean(pool: PgPool) {
    let admin = blog(&pool).await;
    let (_, one) = post(&admin).await;
    let res = call(
        &admin,
        "PATCH",
        &format!("{one}?skipUnchanged=yes"),
        Some(json!({})),
    )
    .await;
    assert_problem(&res, 400);
    assert_eq!(res.json["detail"], "`skipUnchanged` must be true or false");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_unchanged_upload_document_is_a_no_op(pool: PgPool) {
    let base = tempfile::tempdir().unwrap();
    let (admin, created) = images(&pool, base.path()).await;
    let id = id_of(&created);
    let before = versions(&pool, &id).await;
    assert_eq!(before, 1, "a create records its version");
    let uri = format!("/api/images/{id}?skipUnchanged=true");
    let res = ok(&admin, "PATCH", &uri, Some(json!({"alt": "A"}))).await;
    assert_eq!(res["updatedAt"], created["updatedAt"], "{res}");
    assert_eq!(versions(&pool, &id).await, before);
    // Its server-set fields sent back as they are, as a sidecar push would.
    let mut same = created.as_object().unwrap().clone();
    for meta in ["id", "createdAt", "updatedAt", "url", "thumbnailURL"] {
        same.remove(meta);
    }
    let res = ok(&admin, "PATCH", &uri, Some(Value::Object(same))).await;
    assert_eq!(res["updatedAt"], created["updatedAt"], "{res}");
    assert_eq!(versions(&pool, &id).await, before);
}

/// A `settings` global with drafts, `title`, a `rows` array and a `layout` of blocks, and
/// its URL.
async fn settings(pool: &PgPool) -> (Router, &'static str) {
    let admin = admin_app(pool.clone()).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(
            json!({"slug": "settings", "kind": "global", "versions": {"drafts": true},
            "fields": [
                {"name": "title", "type": "text"},
                {"name": "rows", "type": "array", "fields": [{"name": "label", "type": "text"}]},
                {"name": "layout", "type": "blocks", "blocks": [
                    {"slug": "hero", "fields": [{"name": "heading", "type": "text"}]}
                ]}
            ]}),
        ),
    )
    .await;
    (admin, "/api/globals/settings")
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn global_identical_input_writes_nothing(pool: PgPool) {
    let (admin, one) = settings(&pool).await;
    let sent = json!({"title": "A", "rows": [{"label": "x"}, {"label": "y"}],
        "layout": [{"blockType": "hero", "heading": "H"}, {"blockType": "hero"}]});
    // Never saved: the first save writes, whatever it holds.
    let saved = ok(&admin, "PATCH", &skip(one), Some(sent.clone())).await;
    let id = id_of(&saved);
    let before = versions(&pool, &id).await;
    assert_eq!(before, 1, "the first save records a version");
    let same = json!({"title": saved["title"], "rows": saved["rows"], "layout": saved["layout"]});
    let res = ok(&admin, "PATCH", &skip(one), Some(same)).await;
    assert_eq!(res["updatedAt"], saved["updatedAt"], "{res}");
    assert_eq!(res["rows"], saved["rows"]);
    // Block rows sent without their ids take the stored ones.
    let res = ok(&admin, "PATCH", &skip(one), Some(sent)).await;
    assert_eq!(res["updatedAt"], saved["updatedAt"], "rows without ids");
    assert!(saved["layout"][1]["id"].is_string(), "{saved}");
    assert_eq!(res["layout"], saved["layout"], "the stored ids stay");
    let res = ok(&admin, "PATCH", &skip(one), Some(json!({}))).await;
    assert_eq!(res["updatedAt"], saved["updatedAt"], "an empty patch too");
    assert_eq!(versions(&pool, &id).await, before);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn global_one_change_records_one_version(pool: PgPool) {
    let (admin, one) = settings(&pool).await;
    let saved = ok(&admin, "PATCH", one, Some(json!({"title": "A"}))).await;
    let id = id_of(&saved);
    let before = versions(&pool, &id).await;
    let res = ok(&admin, "PATCH", &skip(one), Some(json!({"title": "B"}))).await;
    assert_eq!(res["title"], "B");
    assert_ne!(res["updatedAt"], saved["updatedAt"]);
    assert_eq!(versions(&pool, &id).await, before + 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn global_without_the_parameter_records_a_version(pool: PgPool) {
    let (admin, one) = settings(&pool).await;
    let saved = ok(&admin, "PATCH", one, Some(json!({"title": "A"}))).await;
    let id = id_of(&saved);
    let before = versions(&pool, &id).await;
    let res = ok(&admin, "PATCH", one, Some(json!({"title": "A"}))).await;
    assert_ne!(res["updatedAt"], saved["updatedAt"]);
    assert_eq!(versions(&pool, &id).await, before + 1);
    let off = format!("{one}?skipUnchanged=false");
    ok(&admin, "PATCH", &off, Some(json!({}))).await;
    assert_eq!(versions(&pool, &id).await, before + 2);
    let res = call(&admin, "PATCH", &format!("{one}?skipUnchanged=yes"), None).await;
    assert_problem(&res, 400);
    assert_eq!(res.json["detail"], "`skipUnchanged` must be true or false");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn global_skip_still_checks_access(pool: PgPool) {
    let (admin, one) = settings(&pool).await;
    let saved = ok(&admin, "PATCH", one, Some(json!({"title": "A"}))).await;
    let viewer = app_as(&pool, "viewer@example.com", "viewer").await;
    let same = json!({"title": saved["title"]});
    assert_problem(&call(&viewer, "PATCH", &skip(one), Some(same)).await, 403);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn global_draft_equal_to_draft_is_a_no_op(pool: PgPool) {
    let (admin, one) = settings(&pool).await;
    let saved = ok(&admin, "PATCH", one, Some(json!({"title": "A"}))).await;
    let id = id_of(&saved);
    ok(&admin, "POST", &format!("{one}/publish"), None).await;
    let changed = ok(&admin, "PATCH", one, Some(json!({"title": "B"}))).await;
    let before = versions(&pool, &id).await;
    let res = ok(&admin, "PATCH", &skip(one), Some(json!({"title": "B"}))).await;
    assert_eq!(res["updatedAt"], changed["updatedAt"], "{res}");
    assert_eq!(versions(&pool, &id).await, before);
    let live = ok(&admin, "GET", one, None).await;
    assert_eq!(live["title"], "A", "the published copy is as it was");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_array_id_field_left_out_is_a_change(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(json!({"slug": "lists", "versions": true, "fields": [
            {"name": "rows", "type": "array", "fields": [
                {"name": "id", "type": "text"},
                {"name": "label", "type": "text"}
            ]}
        ]})),
    )
    .await;
    let created = ok(
        &admin,
        "POST",
        "/api/lists",
        Some(json!({"rows": [{"id": "mine", "label": "x"}]})),
    )
    .await;
    let id = id_of(&created);
    let before = versions(&pool, &id).await;
    let one = format!("/api/lists/{id}");
    let res = ok(
        &admin,
        "PATCH",
        &skip(&one),
        Some(json!({"rows": [{"label": "x"}]})),
    )
    .await;
    assert_eq!(res["rows"], json!([{"label": "x"}]), "the field is cleared");
    assert_eq!(versions(&pool, &id).await, before + 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn field_rules_hold_under_skip(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(json!({"slug": "notes", "versions": true,
        "access": {"update": {"role": ["editor", "viewer"]}},
        "fields": [
            {"name": "title", "type": "text"},
            {"name": "locked", "type": "text", "access": {"update": {"role": "editor"}}},
            {"name": "layout", "type": "blocks", "blocks": [{"slug": "hero", "fields": [
                {"name": "heading", "type": "text"},
                {"name": "secret", "type": "text", "access":
                    {"read": {"role": "editor"}, "update": {"role": ["editor", "viewer"]}}}
            ]}]},
            {"name": "secret", "type": "text",
             "access": {"read": {"role": "editor"}, "update": {"role": ["editor", "viewer"]}}}
        ]})),
    )
    .await;
    let created = ok(
        &admin,
        "POST",
        "/api/notes",
        Some(json!({"title": "A", "locked": "L", "secret": "S",
            "layout": [{"blockType": "hero", "heading": "H", "secret": "S"}]})),
    )
    .await;
    let id = id_of(&created);
    let one = format!("/api/notes/{id}");
    // Made before the viewer's server starts, which loads it then: one made after reaches
    // that server only through NOTIFY, which can land after the viewer's request.
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(json!({"slug": "prefs", "kind": "global", "versions": true,
            "access": {"update": {"role": ["editor", "viewer"]}},
            "fields": [{"name": "secret", "type": "text",
                "access": {"read": {"role": "editor"}, "update": {"role": ["editor", "viewer"]}}}]})),
    )
    .await;
    let viewer = app_as(&pool, "viewer@example.com", "viewer").await;
    let before = versions(&pool, &id).await;
    // A no-op would tell them their guess was right.
    let res = call(&viewer, "PATCH", &skip(&one), Some(json!({"secret": "S"}))).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(versions(&pool, &id).await, before + 1);
    assert_ne!(res.json["updatedAt"], created["updatedAt"]);
    // A field they may not change is refused even sent as it is.
    let same = json!({"locked": "L"});
    assert_problem(&call(&viewer, "PATCH", &skip(&one), Some(same)).await, 403);

    // One inside a block row too.
    let row = &created["layout"][0];
    let same = json!({"layout": [
        {"id": row["id"], "blockType": "hero", "heading": "H", "secret": "S"}
    ]});
    let before = versions(&pool, &id).await;
    let res = call(&viewer, "PATCH", &skip(&one), Some(same)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(versions(&pool, &id).await, before + 1, "a nested field");

    // A global's too.
    let prefs = "/api/globals/prefs";
    let saved = ok(&admin, "PATCH", prefs, Some(json!({"secret": "S"}))).await;
    let id = id_of(&saved);
    let before = versions(&pool, &id).await;
    let res = call(&viewer, "PATCH", &skip(prefs), Some(json!({"secret": "S"}))).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(versions(&pool, &id).await, before + 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_unchanged_link_out_of_its_filter_is_422_either_way(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let live = json!({"state": {"equals": "live"}});
    let tag = json!({"name": "tag", "type": "relationship", "relationTo": "tags",
        "filterOptions": live});
    for schema in [
        json!({"slug": "tags", "fields": [{"name": "state", "type": "text"}]}),
        json!({"slug": "cards", "versions": true, "fields": [tag]}),
        json!({"slug": "site", "kind": "global", "fields": [tag]}),
    ] {
        ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    }
    let t = id_of(&ok(&admin, "POST", "/api/tags", Some(json!({"state": "live"}))).await);
    let card = id_of(&ok(&admin, "POST", "/api/cards", Some(json!({"tag": t}))).await);
    let card = format!("/api/cards/{card}");
    let site = "/api/globals/site";
    ok(&admin, "PATCH", site, Some(json!({"tag": t}))).await;
    let tag_uri = format!("/api/tags/{t}");
    ok(&admin, "PATCH", &tag_uri, Some(json!({"state": "gone"}))).await;
    for one in [card.as_str(), site] {
        for uri in [one.to_owned(), skip(one)] {
            let res = call(&admin, "PATCH", &uri, Some(json!({"tag": t}))).await;
            assert_problem(&res, 422);
            assert_eq!(res.json["errors"][0]["path"], "tag", "{uri}: {}", res.json);
        }
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_compare_is_made_under_the_lock(pool: PgPool) {
    let admin = blog(&pool).await;
    let (created, one) = post(&admin).await;
    let id = id_of(&created);
    // Read while it holds A, then held until a write of B lands.
    let pause = tachyon_api::pause_next_update(id.parse().unwrap());
    let first = tokio::spawn({
        let (admin, uri) = (admin.clone(), skip(&one));
        async move { call(&admin, "PATCH", &uri, Some(json!({"title": "A"}))).await }
    });
    pause.reached().await;
    let b = ok(&admin, "PATCH", &one, Some(json!({"title": "B"}))).await;
    let before = versions(&pool, &id).await;
    pause.resume();
    let res = first.await.unwrap();
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["title"], "A", "B is changed back");
    assert_ne!(res.json["updatedAt"], b["updatedAt"]);
    assert_eq!(versions(&pool, &id).await, before + 1);
}
