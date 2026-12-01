//! A relationship to users whose default is `$user.id`: the server names whoever creates
//! the document, so nobody can create one under someone else's name.

mod common;

use axum::Router;
use common::{Res, add_user, admin_app, assert_problem, send, signed_in, with_key};
use serde_json::{Value, json};
use sqlx::PgPool;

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

    // Sent nothing, Ann is the author: by session, and by a key she made.
    let note = create(&ann, "/api/notes", json!({"title": "mine"})).await;
    assert_eq!(author(&note), Some(ann_id.clone()), "{note}");
    let made = create(
        &ann,
        "/api/auth/keys",
        json!({"name": "k", "scopes": ["*:write"]}),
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
        (with(rel(json!({"access": null}))), unguarded),
        (with(rel(json!({"access": {"create": false}}))), unguarded),
        (with(rel(json!({"access": {"update": false}}))), unguarded),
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
                .is_some_and(|m| m.ends_with(message)),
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
