mod common;

use std::time::Duration;

use common::send;
use serde_json::{Value, json};
use sqlx::PgPool;

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_second_server_sees_new_collections_without_a_restart(pool: PgPool) {
    let a = common::admin_app(pool.clone()).await;
    let b = tachyon_api::router(pool).await.unwrap();
    let body = r#"{"slug": "posts", "fields": [{"name": "title", "type": "text"}]}"#;
    assert_eq!(
        send(&a, "POST", "/api/admin/collections", Some(body))
            .await
            .status,
        201
    );

    // The creating server knows immediately; the other learns through NOTIFY.
    assert_eq!(send(&a, "GET", "/api/posts", None).await.status, 200);
    for _ in 0..50 {
        if send(&b, "GET", "/api/posts", None).await.status == 200 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("server b never saw the new collection");
}

/// Whether `app` holds `slug`, as `/api/access` lists what it holds. Not asked through
/// `/api/{slug}`, which catches up on a slug it doesn't hold.
async fn held(app: &axum::Router, slug: &str) -> bool {
    let res = send(app, "GET", "/api/access", None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    res.json["collections"].get(slug).is_some()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_listener_reloads_after_reconnecting(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;

    // A change the listener never hears about: written without NOTIFY. Its startup reload
    // can still land after the insert and pick it up, so try fresh slugs until one stays
    // unseen; once that reload has run, nothing else reloads.
    let mut unseen = None;
    for n in 0..50 {
        let slug = format!("posts{n}");
        let schema = serde_json::json!({"slug": slug, "fields": []});
        sqlx::query(
            "INSERT INTO collections (id, tenant_id, slug, kind, schema) VALUES ($1, $2, $3, 'collection', $4)",
        )
        .bind(uuid::Uuid::now_v7())
        .bind(tachyon_db::DEFAULT_TENANT)
        .bind(&slug)
        .bind(sqlx::types::Json(schema))
        .execute(&pool)
        .await
        .unwrap();
        if !held(&app, &slug).await {
            unseen = Some(slug);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let slug = unseen.expect("the startup reload never settled");

    // Drop the listener's connection; on reconnect it must reload and see the change.
    let pid: i32 = loop {
        let found = sqlx::query_scalar(
            "SELECT pid FROM pg_stat_activity WHERE datname = current_database() AND query LIKE 'LISTEN%'",
        )
        .fetch_optional(&pool)
        .await
        .unwrap();
        if let Some(pid) = found {
            break pid;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    sqlx::query("SELECT pg_terminate_backend($1)")
        .bind(pid)
        .execute(&pool)
        .await
        .unwrap();

    for _ in 0..100 {
        if held(&app, &slug).await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the listener never reloaded after reconnecting");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_access_slug_is_reserved(pool: PgPool) {
    let app = common::admin_app(pool).await;
    for kind in ["collection", "global"] {
        let body = serde_json::json!({"slug": "access", "kind": kind, "fields": []}).to_string();
        let res = send(&app, "POST", "/api/admin/collections", Some(&body)).await;
        common::assert_problem(&res, 422);
        assert_eq!(
            res.json["errors"][0]["message"],
            "collection slug `access` is reserved"
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn versions_of_the_wrong_type_is_named(pool: PgPool) {
    use serde_json::json;
    let app = common::admin_app(pool).await;
    let top = "versions: must be true, false or {\"drafts\": true, \"maxVersions\": 100}";
    let drafts = "versions.drafts: must be true, false or {\"autosave\": {\"interval\": 2000}}";
    let max = "versions.maxVersions: must be a whole number, 0 to keep every version";
    let autosave = "versions.drafts.autosave: must be {\"interval\": 2000}";
    let interval = "versions.drafts.autosave.interval: must be from 100 to 600000 milliseconds";
    for (versions, message) in [
        (json!(5), top),
        (json!("yes"), top),
        (json!([]), top),
        (json!({"drafts": 5}), drafts),
        (json!({"drafts": "yes"}), drafts),
        (json!({"maxVersions": "x"}), max),
        (json!({"maxVersions": -1}), max),
        (json!({"maxVersions": 1.5}), max),
        (json!({"maxVersions": null}), max),
        (json!({"drafts": {"autosave": true}}), autosave),
        (json!({"drafts": {"autosave": {}}}), interval),
        (
            json!({"drafts": {"autosave": {"interval": "2s"}}}),
            interval,
        ),
    ] {
        let body = json!({"slug": "posts", "versions": versions, "fields": []}).to_string();
        let res = send(&app, "POST", "/api/admin/collections", Some(&body)).await;
        common::assert_problem(&res, 422);
        assert_eq!(res.json["errors"][0]["message"], message, "{versions}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn published_at_is_reserved_only_where_drafts_are_on(pool: PgPool) {
    use serde_json::json;
    let app = common::admin_app(pool).await;
    let fields =
        json!([{"name": "title", "type": "text"}, {"name": "publishedAt", "type": "text"}]);
    let schema = |versions: serde_json::Value| json!({"slug": "events", "versions": versions, "fields": fields});
    let res = send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&schema(json!(null)).to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);

    // Without drafts there's no built-in publish time, so the field is the document's own.
    let body = json!({"title": "Launch", "publishedAt": "next week"}).to_string();
    let res = send(&app, "POST", "/api/events", Some(&body)).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["publishedAt"], "next week");
    let url = format!("/api/events/{}", res.json["id"].as_str().unwrap());
    let res = send(
        &app,
        "GET",
        &format!("{url}?select[publishedAt]=true"),
        None,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(
        res.json,
        json!({"id": res.json["id"], "publishedAt": "next week"})
    );

    // Turning drafts on, or creating a drafts collection with it, is refused.
    let body = json!({"schema": schema(json!({"drafts": true}))}).to_string();
    let res = send(&app, "PUT", "/api/admin/collections/events", Some(&body)).await;
    common::assert_problem(&res, 422);
    assert_eq!(
        res.json["errors"][0]["message"],
        "field name `publishedAt` is reserved"
    );
    let mut other = schema(json!({"drafts": true}));
    other["slug"] = json!("launches");
    let res = send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&other.to_string()),
    )
    .await;
    common::assert_problem(&res, 422);
    assert_eq!(
        res.json["errors"][0]["message"],
        "field name `publishedAt` is reserved"
    );
}

/// `body` sent as JSON, answering 2xx.
async fn ok(app: &axum::Router, method: &str, uri: &str, body: Value) -> Value {
    let body = (!body.is_null()).then(|| body.to_string());
    let res = send(app, method, uri, body.as_deref()).await;
    assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    res.json
}

/// A collection's entry in the schema list.
async fn entry(app: &axum::Router, slug: &str) -> Value {
    let list = ok(app, "GET", "/api/admin/collections", Value::Null).await;
    let found = list["docs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["schema"]["slug"] == slug);
    found
        .cloned()
        .unwrap_or_else(|| panic!("no {slug} in {list}"))
}

/// Posts with labels and every admin option, as an export writes it.
fn posts_with_every_key() -> Value {
    json!({"slug": "posts", "kind": "collection",
        "labels": {"singular": "Post", "plural": "Posts"},
        "admin": {
            "useAsTitle": "title", "defaultColumns": ["title", "summary", "updatedAt"],
            "listSearchableFields": ["title", "summary"], "group": "Content",
            "description": "Articles for the blog", "hidden": true, "hideAPIURL": true,
            "pagination": {"defaultLimit": 20, "limits": [10, 20, 50]},
        },
        "fields": [{"name": "title", "type": "text"}, {"name": "summary", "type": "textarea"}]})
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn admin_options_survive_export_and_apply(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let posts = posts_with_every_key();
    ok(&app, "POST", "/api/admin/collections", posts.clone()).await;
    let read = entry(&app, "posts").await;
    assert_eq!(read["schema"], posts);
    // Sent back unchanged, it's no change.
    let res = ok(
        &app,
        "PUT",
        "/api/admin/collections/posts",
        json!({"schema": read["schema"]}),
    )
    .await;
    assert_eq!(res["collection"]["schemaVersion"], 1, "{res}");
    assert_eq!(entry(&app, "posts").await["schema"], posts);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_reader_doesnt_see_hidden_names_in_admin_keys(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    let mut posts = posts_with_every_key();
    posts["fields"][0]["access"] = json!({"read": {"role": ["admin"]}});
    posts["admin"]["defaultColumns"] = json!(["title", "summary", "id"]);
    posts["admin"]["preview"] = json!({"url": "/posts/{title}"});
    ok(&app, "POST", "/api/admin/collections", posts.clone()).await;
    assert_eq!(
        entry(&app, "posts").await["schema"]["admin"],
        posts["admin"]
    );

    let editor = common::app_as(&pool, "e@example.com", "editor").await;
    let shown = entry(&editor, "posts").await;
    assert_eq!(
        shown["schema"]["admin"],
        json!({
            "defaultColumns": ["summary", "id"], "listSearchableFields": ["summary"],
            "group": "Content", "description": "Articles for the blog", "hidden": true,
            "hideAPIURL": true, "pagination": {"defaultLimit": 20, "limits": [10, 20, 50]},
        })
    );
    assert!(!shown.to_string().contains("title"), "{shown}");

    // With nothing readable left, a list key goes rather than naming no fields.
    posts["fields"][1]["access"] = json!({"read": {"role": ["admin"]}});
    posts["admin"]["defaultColumns"] = json!(["title", "summary"]);
    ok(
        &app,
        "PUT",
        "/api/admin/collections/posts",
        json!({"schema": posts}),
    )
    .await;
    // A server started now reads the change; the first one would learn it through NOTIFY.
    let editor = common::signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "e@example.com",
    )
    .await;
    let admin = &entry(&editor, "posts").await["schema"]["admin"];
    assert!(admin.get("defaultColumns").is_none(), "{admin}");
    assert!(admin.get("listSearchableFields").is_none(), "{admin}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_schema_without_labels_is_named_from_its_slug(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    let notes = json!({"slug": "notes", "fields": [{"name": "title", "type": "text"}]});
    ok(&app, "POST", "/api/admin/collections", notes.clone()).await;
    let read = entry(&app, "notes").await;
    assert_eq!(
        read["schema"]["labels"],
        json!({"singular": "Note", "plural": "Notes"})
    );
    // Sent back as read, it's no change, and the labels it was given aren't stored.
    let res = ok(
        &app,
        "PUT",
        "/api/admin/collections/notes",
        json!({"schema": read["schema"]}),
    )
    .await;
    assert_eq!(res["collection"]["schemaVersion"], 1, "{res}");
    let stored = tachyon_db::collections::get_by_slug(&pool, "notes")
        .await
        .unwrap();
    assert_eq!(stored.schema.labels, None);
    // Labels of its own are kept.
    let named = json!({"slug": "notes", "labels": {"singular": "Memo", "plural": "Memos"},
        "fields": [{"name": "title", "type": "text"}]});
    ok(
        &app,
        "PUT",
        "/api/admin/collections/notes",
        json!({"schema": named}),
    )
    .await;
    assert_eq!(
        entry(&app, "notes").await["schema"]["labels"],
        named["labels"]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn block_types_without_labels_are_named_from_their_slug(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    let cta = json!({"slug": "cta", "kind": "block", "fields": []});
    ok(&app, "POST", "/api/admin/collections", cta).await;
    let pages = json!({"slug": "pages", "labels": {"singular": "Page", "plural": "Pages"},
    "fields": [{"name": "layout", "type": "blocks", "blocks": [
        {"slug": "hero", "fields": [{"name": "title", "type": "text"}]},
        {"blockRef": "cta"}
    ]}]});
    ok(&app, "POST", "/api/admin/collections", pages.clone()).await;
    assert_eq!(
        entry(&app, "cta").await["schema"]["labels"],
        json!({"singular": "Cta", "plural": "Ctas"})
    );
    let read = entry(&app, "pages").await;
    let blocks = &read["schema"]["fields"][0]["blocks"];
    assert_eq!(
        blocks[0]["labels"],
        json!({"singular": "Hero", "plural": "Heroes"})
    );
    assert_eq!(blocks[1], json!({"blockRef": "cta"}));
    // Sent back as read, it's no change, and the labels it was given aren't stored.
    let res = ok(
        &app,
        "PUT",
        "/api/admin/collections/pages",
        json!({"schema": read["schema"]}),
    )
    .await;
    assert_eq!(res["collection"]["schemaVersion"], 1, "{res}");
    let stored = tachyon_db::collections::get_by_slug(&pool, "pages")
        .await
        .unwrap();
    assert_eq!(stored.schema.to_compact_json()["fields"], pages["fields"]);
    // Its own labels, the same as the slug makes, aren't stored either.
    assert_eq!(stored.schema.labels, None);
}

/// Each starter as a release before missing labels were made stored it: its labels written
/// out, every one of them what the slug would make or not.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_starter_stored_with_its_labels_saves_back_as_no_change(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    for starter in ["blog", "docs"] {
        let path = format!(
            "{}/../../admin/src/lib/setup/{starter}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let file: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        for schema in file["collections"].as_array().unwrap() {
            let slug = schema["slug"].as_str().unwrap();
            if tachyon_db::collections::get_by_slug(&pool, slug)
                .await
                .is_ok()
            {
                continue;
            }
            let schema: tachyon_core::CollectionSchema =
                serde_json::from_value(schema.clone()).unwrap();
            tachyon_db::collections::create(&pool, &schema)
                .await
                .unwrap();
            let read = entry(&app, slug).await;
            let base = format!("/api/admin/collections/{slug}");
            let body = json!({"schema": read["schema"]});
            let res = ok(&app, "POST", &format!("{base}/preview"), body.clone()).await;
            assert_eq!(res["diff"]["changes"], json!([]), "{slug}: {res}");
            let res = ok(&app, "PUT", &base, body).await;
            assert_eq!(
                res["collection"]["schemaVersion"], read["schemaVersion"],
                "{slug}: {res}"
            );
        }
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn builtin_marks_users_and_folders_only(pool: PgPool) {
    let app = common::admin_app(pool).await;
    ok(
        &app,
        "POST",
        "/api/admin/collections",
        posts_with_every_key(),
    )
    .await;
    for (slug, builtin) in [("users", true), ("folders", true), ("posts", false)] {
        assert_eq!(entry(&app, slug).await["builtin"], builtin, "{slug}");
    }
    // A `folders` of the owner's own isn't the system's.
    let mine = json!({"slug": "folders", "fields": [{"name": "title", "type": "text"}]});
    ok(&app, "POST", "/api/admin/collections", mine).await;
    assert_eq!(entry(&app, "folders").await["builtin"], false);
}

/// The entry in `fields` (a JSON list) named `name`.
fn named<'v>(fields: &'v Value, name: &str) -> &'v Value {
    let found = fields
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == name);
    found.unwrap_or_else(|| panic!("no {name} in {fields}"))
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn data_only_lists_upload_built_ins_marked(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    let media = json!({"slug": "media", "folders": true,
        "upload": {"imageSizes": [{"name": "thumbnail", "width": 10}]},
        "fields": [{"name": "alt", "type": "text"}]});
    ok(&app, "POST", "/api/admin/collections", media).await;
    let read = entry(&app, "media").await;
    let data_only = &read["dataOnly"];
    let filename = named(data_only, "filename");
    assert_eq!(filename["builtin"], true);
    assert!(filename.get("computed").is_none(), "{filename}");
    assert_eq!(named(data_only, "url")["computed"], true);
    let thumbnail = named(&named(data_only, "sizes")["fields"], "thumbnail");
    assert_eq!(thumbnail["builtin"], true);
    assert_eq!(named(&thumbnail["fields"], "url")["computed"], true);
    assert!(
        named(&thumbnail["fields"], "width")
            .get("computed")
            .is_none()
    );
    let folder = named(data_only, "folder");
    assert_eq!(folder["type"], "relationship");
    assert_eq!(folder["builtin"], true);
    assert!(
        data_only
            .as_array()
            .unwrap()
            .iter()
            .all(|f| f["name"] != "alt"),
        "{data_only}"
    );
    assert_eq!(
        read["schema"]["fields"],
        json!([{"name": "alt", "type": "text"}])
    );
    assert_eq!(read["schema"]["folders"], true);
    // Everything else has none.
    assert_eq!(entry(&app, "users").await["dataOnly"], json!([]));

    // A reader without the Schemas ability gets them too, pruned as fields are.
    let editor = common::app_as(&pool, "e@example.com", "editor").await;
    let shown = entry(&editor, "media").await;
    assert_eq!(named(&shown["dataOnly"], "filename")["builtin"], true);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn data_only_isnt_exported_or_needed_back(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let media = json!({"slug": "media", "upload": true,
        "fields": [{"name": "alt", "type": "text"}]});
    ok(&app, "POST", "/api/admin/collections", media).await;
    let read = entry(&app, "media").await;
    assert!(read["schema"].get("dataOnly").is_none());
    assert!(read["schema"].get("builtin").is_none());
    let res = ok(
        &app,
        "PUT",
        "/api/admin/collections/media",
        json!({"schema": read["schema"]}),
    )
    .await;
    assert_eq!(res["collection"]["schemaVersion"], 1, "{res}");
    assert_eq!(entry(&app, "media").await, read);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn removing_a_named_field_is_refused_with_the_key(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let mut posts = posts_with_every_key();
    posts["admin"] = json!({"useAsTitle": "title"});
    ok(&app, "POST", "/api/admin/collections", posts.clone()).await;
    posts["fields"] = json!([{"name": "summary", "type": "textarea"}]);
    let body = json!({"schema": posts, "confirm": true}).to_string();
    let res = send(&app, "PUT", "/api/admin/collections/posts", Some(&body)).await;
    common::assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "admin.useAsTitle");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_rename_follows_into_admin_keys(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let posts = posts_with_every_key();
    ok(&app, "POST", "/api/admin/collections", posts.clone()).await;
    // The admin keys still name `title`; the rename carries them across.
    let mut renamed = posts.clone();
    renamed["fields"][0]["name"] = json!("headline");
    let change = json!({"schema": renamed, "renames": {"title": "headline"}});
    ok(
        &app,
        "POST",
        "/api/admin/collections/posts/preview",
        change.clone(),
    )
    .await;
    ok(&app, "PUT", "/api/admin/collections/posts", change).await;
    let admin = &entry(&app, "posts").await["schema"]["admin"];
    assert_eq!(admin["useAsTitle"], "headline");
    assert_eq!(
        admin["defaultColumns"],
        json!(["headline", "summary", "updatedAt"])
    );
    assert_eq!(
        admin["listSearchableFields"],
        json!(["headline", "summary"])
    );

    // A swap whose admin keys already use the new names is left as it was sent.
    let mut swapped = renamed.clone();
    swapped["fields"] = json!([
        {"name": "summary", "type": "text"},
        {"name": "headline", "type": "textarea"},
    ]);
    swapped["admin"] = json!({"useAsTitle": "summary", "listSearchableFields": ["summary"]});
    let change =
        json!({"schema": swapped, "renames": {"headline": "summary", "summary": "headline"}});
    ok(&app, "PUT", "/api/admin/collections/posts", change).await;
    let admin = &entry(&app, "posts").await["schema"]["admin"];
    assert_eq!(admin["useAsTitle"], "summary");
    assert_eq!(admin["listSearchableFields"], json!(["summary"]));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_hidden_hash_hides_whether_hashing_was_skipped(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    // `hashSkipped` is read where `sha256` is, so it hides with it.
    let media = json!({"slug": "media", "upload": true, "fields": [
        {"name": "sha256", "type": "text", "access": {"read": {"role": ["admin"]}}},
    ]});
    ok(&app, "POST", "/api/admin/collections", media).await;
    assert_eq!(
        named(&entry(&app, "media").await["dataOnly"], "hashSkipped")["builtin"],
        true
    );
    let editor = common::app_as(&pool, "e@example.com", "editor").await;
    let shown = entry(&editor, "media").await;
    let names: Vec<&Value> = shown["dataOnly"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| &f["name"])
        .collect();
    assert!(names.contains(&&json!("filename")), "{shown}");
    assert!(!names.contains(&&json!("sha256")), "{shown}");
    assert!(!names.contains(&&json!("hashSkipped")), "{shown}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_virtual_title_that_cant_reach_is_pruned(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    let authors = json!({"slug": "authors", "fields": [
        {"name": "name", "type": "text", "access": {"read": {"role": ["admin"]}}},
    ]});
    ok(&app, "POST", "/api/admin/collections", authors).await;
    let posts = json!({"slug": "posts", "admin": {"useAsTitle": "authorName"}, "fields": [
        {"name": "author", "type": "relationship", "relationTo": "authors"},
        {"name": "authorName", "type": "text", "virtual": "author.name"},
    ]});
    ok(&app, "POST", "/api/admin/collections", posts).await;
    assert_eq!(
        entry(&app, "posts").await["schema"]["admin"]["useAsTitle"],
        "authorName"
    );
    let editor = common::app_as(&pool, "e@example.com", "editor").await;
    let shown = entry(&editor, "posts").await;
    assert!(!shown.to_string().contains("authorName"), "{shown}");
}

/// What a slug made from `secret`, a field with a read rule, is refused with.
const FROM_RULED: &str = "This slug can't be made from secret, which some people can't read: \
                          its value would show in the slug.";

/// `posts`: `secret`, with `read` as its read rule when given, then `title` and a slug made
/// `from` one of them.
fn slugged(read: Option<Value>, from: &str) -> Value {
    let mut secret = json!({"name": "secret", "type": "text"});
    if let Some(read) = read {
        secret["access"] = json!({"read": read});
    }
    json!({"slug": "posts", "fields": [secret, {"name": "title", "type": "text"},
                                       {"name": "slug", "type": "slug", "from": from}]})
}

/// Sends `schema` as a create, a preview and a save of `posts` (`new` for the create alone),
/// and checks each is refused with `FROM_RULED` at `path`.
async fn refused_at(app: &axum::Router, schema: &Value, new: bool, path: &str) {
    let base = "/api/admin/collections";
    let sends: Vec<(&str, String, Value)> = match new {
        true => vec![("POST", base.into(), schema.clone())],
        false => vec![
            (
                "POST",
                format!("{base}/posts/preview"),
                json!({"schema": schema}),
            ),
            ("PUT", format!("{base}/posts"), json!({"schema": schema})),
        ],
    };
    for (method, uri, body) in sends {
        let res = send(app, method, &uri, Some(&body.to_string())).await;
        common::assert_problem(&res, 422);
        assert_eq!(
            res.json["errors"],
            json!([{"path": path, "message": FROM_RULED}]),
            "{method} {uri}"
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_slug_from_a_ruled_field_is_refused(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    let editors = json!({"role": ["editor", "admin"]});
    // New, with any rule some callers fail.
    for read in [editors.clone(), json!(false), json!({"signedIn": true})] {
        refused_at(&app, &slugged(Some(read), "secret"), true, "fields.2.from").await;
    }
    // Inside a row, at the slug's own place.
    let mut rowed = slugged(Some(editors.clone()), "secret");
    rowed["fields"] = json!([{"type": "row", "fields": rowed["fields"].clone()}]);
    refused_at(&app, &rowed, true, "fields.0.fields.2.from").await;
    // Changed to come from the ruled field.
    ok(
        &app,
        "POST",
        "/api/admin/collections",
        slugged(Some(editors.clone()), "title"),
    )
    .await;
    refused_at(
        &app,
        &slugged(Some(editors), "secret"),
        false,
        "fields.2.from",
    )
    .await;
    // A rule everyone passes hides nothing.
    let open = json!({"schema": slugged(Some(json!(true)), "secret")});
    ok(&app, "PUT", "/api/admin/collections/posts", open).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_rule_on_a_slugs_source_is_refused(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    ok(
        &app,
        "POST",
        "/api/admin/collections",
        slugged(None, "secret"),
    )
    .await;
    let ruled = slugged(Some(json!({"role": ["admin"]})), "secret");
    refused_at(&app, &ruled, false, "fields.0.access.read").await;
    // With the slug made from another field in the same change, the rule is fine: no
    // document holds a slug copied from it.
    let moved = json!({"schema": slugged(Some(json!({"role": ["admin"]})), "title")});
    ok(&app, "PUT", "/api/admin/collections/posts", moved).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_rule_on_a_slugs_source_asks_about_the_slugs_it_leaves(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    ok(
        &app,
        "POST",
        "/api/admin/collections",
        slugged(None, "secret"),
    )
    .await;
    for secret in ["Top Secret Merger", "Second Deal"] {
        ok(&app, "POST", "/api/posts", json!({"secret": secret})).await;
    }
    // One without a slug isn't counted.
    ok(&app, "POST", "/api/posts", json!({"title": "no secret"})).await;
    // Moving `from` away while adding the rule leaves the slugs already copied.
    let moved = json!({"schema": slugged(Some(json!({"role": ["admin"]})), "title")});
    for uri in [
        "/api/admin/collections/posts/preview",
        "/api/admin/collections/posts",
    ] {
        let method = if uri.ends_with("preview") {
            "POST"
        } else {
            "PUT"
        };
        let res = send(&app, method, uri, Some(&moved.to_string())).await;
        if method == "POST" {
            assert_eq!(res.status, 200, "{}", res.json);
            assert_eq!(res.json["needsConfirmation"], true, "{}", res.json);
            assert_eq!(res.json["slugCopies"], json!({"secret": 2}), "{}", res.json);
            continue;
        }
        common::assert_problem(&res, 409);
        assert_eq!(res.json["code"], "confirm");
        assert_eq!(
            res.json["detail"],
            "2 documents already have slugs copied from secret. The read rule doesn't change \
             them: they stay visible to everyone who reads the slug until they're edited or \
             cleared. This change needs confirmation. Send it again with \"confirm\": true to \
             go ahead."
        );
    }
    let mut confirmed = moved.clone();
    confirmed["confirm"] = json!(true);
    ok(&app, "PUT", "/api/admin/collections/posts", confirmed).await;
    // Confirmed, the rule is in place; regenerating the slugs is the owner's to do.
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    let list = ok(&anon, "GET", "/api/posts", Value::Null).await;
    assert!(!list.to_string().contains("Top Secret"), "{list}");
    assert!(list.to_string().contains("top-secret-merger"), "{list}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_rule_added_with_a_rename_is_refused_on_the_rule(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    ok(
        &app,
        "POST",
        "/api/admin/collections",
        slugged(None, "secret"),
    )
    .await;
    let mut renamed = slugged(Some(json!({"role": ["admin"]})), "hidden");
    renamed["fields"][0]["name"] = json!("hidden");
    let body = json!({"schema": renamed, "renames": {"secret": "hidden"}});
    let res = send(
        &app,
        "PUT",
        "/api/admin/collections/posts",
        Some(&body.to_string()),
    )
    .await;
    common::assert_problem(&res, 422);
    assert_eq!(
        res.json["errors"],
        json!([{"path": "fields.0.access.read", "message": FROM_RULED.replace("secret", "hidden")}])
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn every_slug_from_a_ruled_field_is_named_at_once(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    let mut two = slugged(Some(json!({"role": ["admin"]})), "secret");
    two["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "alias", "type": "slug", "from": "secret"}));
    let res = send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&two.to_string()),
    )
    .await;
    common::assert_problem(&res, 422);
    assert_eq!(
        res.json["errors"],
        json!([{"path": "fields.2.from", "message": FROM_RULED},
               {"path": "fields.3.from", "message": FROM_RULED}])
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_slug_from_a_virtual_field_is_refused(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    let authors = json!({"slug": "authors", "fields": [{"name": "name", "type": "text"}]});
    ok(&app, "POST", "/api/admin/collections", authors).await;
    let posts = json!({"slug": "posts", "fields": [
        {"name": "author", "type": "relationship", "relationTo": "authors"},
        {"name": "authorName", "type": "text", "virtual": "author.name"},
        {"name": "slug", "type": "slug", "from": "authorName"}
    ]});
    let res = send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&posts.to_string()),
    )
    .await;
    common::assert_problem(&res, 422);
    assert_eq!(
        res.json["errors"],
        json!([{"path": "fields.2", "message": "field `slug`: from can't name `authorName`, a \
                virtual field: it holds no stored value to make a slug from"}])
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stored_slug_from_a_ruled_field_still_loads_and_warns(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    ok(
        &app,
        "POST",
        "/api/admin/collections",
        slugged(None, "title"),
    )
    .await;
    // Stored before the refusal: written past the checks, as an older server could.
    let stored = slugged(Some(json!({"role": ["admin"]})), "secret");
    sqlx::query("UPDATE collections SET schema = $1 WHERE slug = 'posts'")
        .bind(&stored)
        .execute(&pool)
        .await
        .unwrap();
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    let app = common::signed_in(app, common::ADMIN).await;
    let all = tachyon_db::collections::list(&pool).await.unwrap();
    assert_eq!(
        tachyon_api::slug_source_warnings(all.iter().map(|c| &c.schema.0)),
        [
            "slug posts.slug is made from secret, which has a read rule: its value shows in the \
          slug, so no slug is made from it until `from` changes"
        ]
    );
    // It makes no slug from the hidden field; one sent is kept.
    let doc = ok(&app, "POST", "/api/posts", json!({"secret": "Top Secret"})).await;
    assert_eq!(doc.get("slug"), None, "{doc}");
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    let list = ok(&anon, "GET", "/api/posts", Value::Null).await;
    assert!(
        !list.to_string().to_lowercase().contains("top-secret"),
        "{list}"
    );
    let doc = ok(
        &app,
        "POST",
        "/api/posts",
        json!({"secret": "x", "slug": "given"}),
    )
    .await;
    assert_eq!(doc["slug"], "given");
    // Saved unchanged, it's refused at the slug; made from another field, it saves.
    refused_at(&app, &stored, false, "fields.2.from").await;
    let fixed = json!({"schema": slugged(Some(json!({"role": ["admin"]})), "title")});
    ok(&app, "PUT", "/api/admin/collections/posts", fixed).await;
    let all = tachyon_db::collections::list(&pool).await.unwrap();
    assert!(tachyon_api::slug_source_warnings(all.iter().map(|c| &c.schema.0)).is_empty());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_title_field_they_cant_read_titles_nothing_for_them(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    let posts = json!({"slug": "posts", "admin": {"useAsTitle": "secret"}, "fields": [
        {"name": "secret", "type": "text", "access": {"read": {"role": ["admin"]}}},
        {"name": "title", "type": "text"},
    ]});
    ok(&app, "POST", "/api/admin/collections", posts).await;
    let notes = json!({"slug": "notes", "fields": [
        {"name": "post", "type": "relationship", "relationTo": "posts"},
    ]});
    ok(&app, "POST", "/api/admin/collections", notes).await;
    let post = ok(
        &app,
        "POST",
        "/api/posts",
        json!({"secret": "BLUEFIN", "title": "t"}),
    )
    .await;
    let note = ok(&app, "POST", "/api/notes", json!({"post": post["id"]})).await;
    // The admin names a document by its useAsTitle field, read from the document as the
    // caller reads it: an Editor is told of no such title, and is sent no value for it.
    let editor = common::app_as(&pool, "e@example.com", "editor").await;
    let shown = entry(&editor, "posts").await;
    assert!(
        shown["schema"]["admin"].get("useAsTitle").is_none(),
        "{shown}"
    );
    for uri in [
        "/api/posts".to_owned(),
        format!("/api/notes/{}?depth=1", note["id"].as_str().unwrap()),
    ] {
        let read = ok(&editor, "GET", &uri, Value::Null).await;
        assert!(!read.to_string().contains("BLUEFIN"), "{uri}: {read}");
    }
    assert_eq!(
        entry(&app, "posts").await["schema"]["admin"]["useAsTitle"],
        "secret"
    );
}
