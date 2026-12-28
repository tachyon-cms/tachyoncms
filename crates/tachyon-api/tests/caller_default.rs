//! A relationship to users whose default is `$user.id`: the server names whoever creates
//! the document, so nobody can create one under someone else's name.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use common::{
    ADMIN, PASSWORD, Res, add_user, admin_app, assert_problem, png, send, signed_in, upload,
    with_key,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{Options, UploadsConfig};
use tachyon_media::fixtures;
use tachyon_media::storage::{StorageConfig, Storages};

async fn call(app: &Router, method: &str, uri: &str, body: Value) -> Res {
    send(app, method, uri, Some(&body.to_string())).await
}

async fn create(app: &Router, url: &str, body: Value) -> Value {
    let res = call(app, "POST", url, body).await;
    assert_eq!(res.status, 201, "{url}: {}", res.json);
    res.json
}

async fn get(app: &Router, url: &str) -> Value {
    let res = send(app, "GET", url, None).await;
    assert_eq!(res.status, 200, "{url}: {}", res.json);
    res.json
}

fn id(doc: &Value) -> String {
    doc["id"].as_str().unwrap().to_owned()
}

/// The user a document's `author` names, whether populated or not; `None` when empty.
fn author(doc: &Value) -> Option<String> {
    let a = doc.get("author")?;
    Some(a.get("id").unwrap_or(a).as_str().unwrap().to_owned())
}

/// Only Admins may set `author` themselves; everyone else gets themselves.
fn author_field() -> Value {
    json!({"name": "author", "type": "relationship", "relationTo": "users",
           "default": "$user.id", "access": {"create": false, "update": false}})
}

/// `notes` (anyone may create; its author may change it) and `posts` (the same, with
/// drafts and versions), each with an `author` the server sets.
async fn site(pool: &PgPool) -> Router {
    let admin = admin_app(pool.clone()).await;
    for (slug, versions) in [
        ("notes", Value::Null),
        ("posts", json!({"drafts": {}, "maxVersions": 10})),
    ] {
        create(
            &admin,
            "/api/admin/collections",
            json!({"slug": slug, "versions": versions,
            "access": {
                "create": {"or": [{"signedIn": true}, {"signedIn": false}]},
                "update": {"author": "$user.id"}
            },
            "fields": [
                {"name": "title", "type": "text"},
                {"name": "body", "type": "richText"},
                author_field()
            ]}),
        )
        .await;
    }
    admin
}

/// The API signed in as a new user with `role`, and their ID.
async fn user(pool: &PgPool, email: &str, role: &str) -> (Router, String) {
    let id = add_user(pool, email, role).await.to_string();
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    (signed_in(app, email).await, id)
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_create_names_whoever_makes_it(pool: PgPool) {
    let admin = site(&pool).await;
    let admin_id = id(&get(&admin, "/api/auth/me").await);
    let (ann, ann_id) = user(&pool, "ann@example.com", "author").await;
    let (bob, bob_id) = user(&pool, "bob@example.com", "author").await;

    // Sent nothing, Ann is the author: by session, and by a key she made that can write
    // notes and nothing else, users not even read.
    let note = create(&ann, "/api/notes", json!({"title": "mine"})).await;
    assert_eq!(author(&note), Some(ann_id.clone()), "{note}");
    let made = create(
        &ann,
        "/api/auth/keys",
        json!({"name": "k", "scopes": ["notes:write"]}),
    )
    .await;
    let visitor = tachyon_api::router(pool.clone()).await.unwrap();
    let key = with_key(visitor.clone(), made["key"].as_str().unwrap());
    let by_key = create(&key, "/api/notes", json!({"title": "by key"})).await;
    assert_eq!(author(&by_key), Some(ann_id.clone()), "{by_key}");

    // Naming anyone, Bob or herself, is writing a field she may not write: a 403, and
    // nothing is created under Bob's name for him to be handed.
    for who in [&bob_id, &ann_id] {
        let res = call(
            &ann,
            "POST",
            "/api/notes",
            json!({"title": "planted", "author": who}),
        )
        .await;
        assert_problem(&res, 403);
        assert_eq!(
            res.json["detail"],
            "You don't have permission to write `author`."
        );
    }
    let res = call(
        &ann,
        "POST",
        "/api/notes",
        json!({"title": "planted", "author": null}),
    )
    .await;
    assert_problem(&res, 403);
    let bobs = get(
        &admin,
        &format!("/api/notes?where[author][equals]={bob_id}"),
    )
    .await;
    assert_eq!(bobs["docs"], json!([]), "{bobs}");
    // Nor can she hand her own note over later.
    let url = format!("/api/notes/{}", id(&note));
    let res = call(&ann, "PATCH", &url, json!({"author": bob_id})).await;
    assert_problem(&res, 403);
    // And Bob, not its author, can't change it.
    assert_problem(&call(&bob, "PATCH", &url, json!({"title": "x"})).await, 403);

    // An Admin may name someone else, or be named by sending nothing.
    let theirs = create(
        &admin,
        "/api/notes",
        json!({"title": "for Bob", "author": bob_id}),
    )
    .await;
    assert_eq!(author(&theirs), Some(bob_id.clone()), "{theirs}");
    let own = create(&admin, "/api/notes", json!({"title": "admin's"})).await;
    assert_eq!(author(&own), Some(admin_id), "{own}");
    // A `null` from someone who may write it means nobody, and is kept.
    let nobody = create(
        &admin,
        "/api/notes",
        json!({"title": "unsigned", "author": null}),
    )
    .await;
    assert_eq!(author(&nobody), None, "{nobody}");

    // `/api/access` tells Ann she can neither set nor change it.
    let access = get(&ann, "/api/access").await;
    let field = &access["collections"]["notes"]["fields"]["author"];
    assert_eq!(field["create"], false, "{access}");
    assert_eq!(field["update"], false, "{access}");

    // Nobody signed in, nobody named: the field stays empty.
    let anon = create(&visitor, "/api/notes", json!({"title": "anon"})).await;
    assert_eq!(author(&anon), None, "{anon}");

    // Markdown input takes the same path.
    let md = create(
        &ann,
        "/api/notes",
        json!({"title": "md", "body": {"format": "markdown", "value": "Hello *there*"}}),
    )
    .await;
    assert_eq!(author(&md), Some(ann_id), "{md}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn drafts_and_restores_keep_whoever_made_it(pool: PgPool) {
    let admin = site(&pool).await;
    let admin_id = id(&get(&admin, "/api/auth/me").await);
    let (ann, ann_id) = user(&pool, "ann@example.com", "author").await;

    // A create lands in the draft, which names Ann; so does what's published from it.
    let post = create(&ann, "/api/posts", json!({"title": "v1"})).await;
    let url = format!("/api/posts/{}", id(&post));
    let draft = get(&admin, &format!("{url}?draft=true")).await;
    assert_eq!(author(&draft), Some(ann_id.clone()), "{draft}");
    let res = send(&admin, "POST", &format!("{url}/publish"), None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(author(&get(&admin, &url).await), Some(ann_id.clone()));

    // An Admin hands it to themselves, then restores the first version: it names Ann
    // again, as stored, not whoever restored it.
    let res = call(&admin, "PATCH", &url, json!({"author": admin_id})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    // Newest first, so the create's is last.
    let versions = get(&admin, &format!("{url}/versions")).await;
    let first = versions["docs"].as_array().unwrap().last().unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let res = send(
        &admin,
        "POST",
        &format!("{url}/versions/{first}/restore"),
        None,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(author(&res.json), Some(ann_id), "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn adding_the_field_names_nobody_on_what_exists(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let title = json!({"name": "title", "type": "text"});
    create(
        &admin,
        "/api/admin/collections",
        json!({"slug": "notes", "fields": [title]}),
    )
    .await;
    let old = create(&admin, "/api/notes", json!({"title": "old"})).await;
    // There's nobody to name on documents made before the field, so they stay empty.
    let res = call(
        &admin,
        "PUT",
        "/api/admin/collections/notes",
        json!({"schema": {"slug": "notes", "fields": [title, author_field()]}}),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let old = get(&admin, &format!("/api/notes/{}", id(&old))).await;
    assert_eq!(author(&old), None, "{old}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_default_fits_only_where_it_means_something(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    create(
        &admin,
        "/api/admin/collections",
        json!({"slug": "tags", "fields": [{"name": "name", "type": "text"}]}),
    )
    .await;
    let guarded = json!({"create": false, "update": false});
    let fits = "default: `$user.id` names whoever creates the document, so it fits only a top-level relationship to users holding one user";
    let unguarded = "default: `$user.id` needs access.create and access.update on the field, saying who else may set it (false: only Admins)";
    let kind = "default: `$user.id` names whoever creates the document, so it fits only a collection's own documents, not a global's or a user's";
    let list = "default: `$user.id` needs \"relationTo\": \"users\", the string, not a list: a list stores which collection each link is in";
    let anyone = |action: &str| {
        format!(
            "default: `$user.id` can't stand with access.{action} letting in anyone signed in or out, who could then name someone else; name roles, or false for only Admins"
        )
    };
    let (any_create, any_update) = (anyone("create"), anyone("update"));
    let filter = "field `author`: default: `$user.id` can't take filterOptions: the server fills in whoever creates the document, so a filter is never checked against what's sent and could refuse the creator";
    let with = |f: Value| json!([{"name": "title", "type": "text"}, f]);
    let rel = |extra: Value| {
        let mut f = json!({"name": "author", "type": "relationship", "relationTo": "users",
                           "default": "$user.id", "access": guarded});
        f.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        f
    };
    for (fields, message) in [
        (
            with(
                json!({"name": "author", "type": "text", "default": "$user.id", "access": guarded}),
            ),
            fits,
        ),
        (with(rel(json!({"hasMany": true}))), fits),
        (with(rel(json!({"relationTo": "tags"}))), fits),
        (with(rel(json!({"relationTo": ["users", "tags"]}))), fits),
        (
            with(json!({"name": "meta", "type": "group", "fields": [rel(json!({}))]})),
            fits,
        ),
        // A named tab is a group too.
        (
            with(
                json!({"type": "tabs", "tabs": [{"name": "meta", "label": "Meta", "fields": [rel(json!({}))]}]}),
            ),
            fits,
        ),
        (with(rel(json!({"relationTo": ["users"]}))), list),
        (with(rel(json!({"access": null}))), unguarded),
        (with(rel(json!({"access": {"create": false}}))), unguarded),
        (with(rel(json!({"access": {"update": false}}))), unguarded),
        (
            with(rel(json!({"access": {"create": true, "update": false}}))),
            any_create.as_str(),
        ),
        (
            with(rel(
                json!({"access": {"create": false, "update": {"signedIn": true}}}),
            )),
            any_update.as_str(),
        ),
        (
            with(rel(
                json!({"access": {"create": {"or": [{"role": "editor"}, {"signedIn": true}]}, "update": false}}),
            )),
            any_create.as_str(),
        ),
        (
            with(rel(
                json!({"access": {"create": {"signedIn": false}, "update": false}}),
            )),
            any_create.as_str(),
        ),
        (
            with(rel(
                json!({"access": {"create": {"and": [{"signedIn": true}]}, "update": false}}),
            )),
            any_create.as_str(),
        ),
        (
            with(rel(
                json!({"access": {"create": false, "update": {"or": [{"role": "editor"}, {"and": [true]}]}}}),
            )),
            any_update.as_str(),
        ),
        // The server fills the value, so a filter could only refuse the creator.
        (
            with(rel(
                json!({"filterOptions": {"role": {"equals": "author"}}}),
            )),
            filter,
        ),
    ] {
        let res = call(
            &admin,
            "POST",
            "/api/admin/collections",
            json!({"slug": "notes", "fields": fields}),
        )
        .await;
        assert_problem(&res, 422);
        assert!(
            res.json["errors"][0]["message"]
                .as_str()
                .is_some_and(|m| m.contains(message)),
            "{fields}: {}",
            res.json
        );
    }

    let res = call(
        &admin,
        "POST",
        "/api/admin/collections",
        json!({"slug": "site", "kind": "global", "fields": with(rel(json!({})))}),
    )
    .await;
    assert_problem(&res, 422);
    assert!(
        res.json["errors"][0]["message"]
            .as_str()
            .is_some_and(|m| m.ends_with(kind)),
        "{}",
        res.json
    );
    let users = get(&admin, "/api/admin/collections/users").await;
    let mut schema = users["schema"].clone();
    schema["fields"]
        .as_array_mut()
        .unwrap()
        .push(rel(json!({"name": "manager"})));
    let res = call(
        &admin,
        "PUT",
        "/api/admin/collections/users",
        json!({"schema": schema}),
    )
    .await;
    assert_problem(&res, 422);
    assert!(
        res.json["errors"][0]["message"]
            .as_str()
            .is_some_and(|m| m.ends_with(kind)),
        "{}",
        res.json
    );

    // Where it fits, it saves, and reads back as written.
    let res = call(
        &admin,
        "POST",
        "/api/admin/collections",
        json!({"slug": "notes", "fields": with(rel(json!({})))}),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let saved = get(&admin, "/api/admin/collections/notes").await;
    assert_eq!(
        saved["schema"]["fields"][1]["default"], "$user.id",
        "{saved}"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_field_rule_decides_who_else_may_name_someone(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let mut field = author_field();
    field["access"] = json!({"create": {"role": "editor"}, "update": {"role": "editor"}});
    create(
        &admin,
        "/api/admin/collections",
        json!({"slug": "memos", "fields": [{"name": "title", "type": "text"}, field]}),
    )
    .await;
    let (ed, ed_id) = user(&pool, "ed@example.com", "editor").await;
    let (ann, ann_id) = user(&pool, "ann@example.com", "author").await;

    let theirs = create(&ed, "/api/memos", json!({"title": "t", "author": ann_id})).await;
    assert_eq!(author(&theirs), Some(ann_id.clone()), "{theirs}");
    let own = create(&ed, "/api/memos", json!({"title": "o"})).await;
    assert_eq!(author(&own), Some(ed_id.clone()), "{own}");
    let res = call(
        &ann,
        "POST",
        "/api/memos",
        json!({"title": "p", "author": ed_id}),
    )
    .await;
    assert_problem(&res, 403);
    let mine = create(&ann, "/api/memos", json!({"title": "m"})).await;
    assert_eq!(author(&mine), Some(ann_id), "{mine}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn rows_collapsibles_and_unnamed_tabs_are_top_level(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let named = |name: &str| {
        let mut f = author_field();
        f["name"] = name.into();
        f
    };
    create(
        &admin,
        "/api/admin/collections",
        json!({"slug": "wrapped", "fields": [
            {"type": "row", "fields": [named("a1")]},
            {"type": "collapsible", "label": "More", "fields": [named("a2")]},
            {"type": "tabs", "tabs": [{"label": "Tab", "fields": [named("a3")]}]}
        ]}),
    )
    .await;
    let (ann, ann_id) = user(&pool, "ann@example.com", "author").await;
    let doc = create(&ann, "/api/wrapped", json!({})).await;
    for name in ["a1", "a2", "a3"] {
        assert_eq!(doc[name]["id"], json!(ann_id), "{name}: {doc}");
    }
}

/// Before `$user.id` meant anything, it was a literal default like any other string. A
/// schema stored then, never saved again, keeps storing the string.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stored_literal_default_keeps_its_meaning(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    create(
        &admin,
        "/api/admin/collections",
        json!({"slug": "legacy", "fields": [
            {"name": "owner", "type": "text", "maxLength": 10},
            {"name": "pick", "type": "select", "options": ["$user.id", "x"]}
        ]}),
    )
    .await;
    // Straight into the stored schema, past the checks a save would run now.
    sqlx::query(
        "UPDATE collections SET schema = jsonb_set(jsonb_set(schema, \
         '{fields,0,default}', '\"$user.id\"'), '{fields,1,default}', '\"$user.id\"') \
         WHERE slug = 'legacy'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let (ann, _) = user(&pool, "ann@example.com", "author").await;
    let doc = create(&ann, "/api/legacy", json!({})).await;
    assert_eq!(doc["owner"], "$user.id", "{doc}");
    assert_eq!(doc["pick"], "$user.id", "{doc}");
}

/// The API with a local store for files, set up with its Admin, and the directory that
/// holds the store.
async fn with_files(pool: &PgPool) -> (Router, tempfile::TempDir) {
    let base = tempfile::Builder::new()
        .prefix("tachyon-caller-")
        .tempdir()
        .unwrap();
    let (temp, root) = (base.path().join("spool"), base.path().join("store"));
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
            // Pastes reach fixture servers on 127.0.0.1 through skipSafeFetch.
            allow_skip_safe_fetch: true,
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
    (app, base)
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn uploads_name_whoever_makes_them(pool: PgPool) {
    let (app, _dir) = with_files(&pool).await;
    let admin = signed_in(app.clone(), ADMIN).await;
    create(
        &admin,
        "/api/admin/collections",
        json!({"slug": "media", "upload": {"skipSafeFetch": true},
               "fields": [{"name": "alt", "type": "text"}, author_field()]}),
    )
    .await;
    let ann_id = add_user(&pool, "ann@example.com", "author")
        .await
        .to_string();
    let ann = signed_in(app, "ann@example.com").await;
    let image = png(3, 2);

    // A multipart upload, its fields in `_data`.
    let res = upload(
        &ann,
        "POST",
        "/api/media",
        Some(&image),
        "a.png",
        Some(&json!({"alt": "x"})),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(author(&res.json), Some(ann_id.clone()), "{}", res.json);
    let res = upload(
        &ann,
        "POST",
        "/api/media",
        Some(&image),
        "b.png",
        Some(&json!({"alt": "x", "author": ann_id})),
    )
    .await;
    assert_problem(&res, 403);

    // A pasted URL.
    let served = image.clone();
    let addr = fixtures::serve(move |_| {
        let head = format!("Content-Length: {}", served.len());
        vec![fixtures::response("200 OK", &[&head], &served)]
    })
    .await;
    let pasted = create(
        &ann,
        "/api/media",
        json!({"alt": "p", "file": {"url": format!("http://{addr}/cat.png")}}),
    )
    .await;
    assert_eq!(author(&pasted), Some(ann_id), "{pasted}");
}
