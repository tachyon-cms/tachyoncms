//! The publish body: `updatedAt`, `onlyFields` and `skipUnchanged` on a collection's and a
//! global's publish, judged under the row lock.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use common::{
    ADMIN, PASSWORD, Res, admin_app, app_as, assert_problem, png, send, signed_in, upload, with_key,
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

/// `posts` with drafts: `title`, `summary`, a `featured` checkbox defaulting to false, two
/// fields only Admins read, `rows`, a `seo` group with one, `tags` and an `author` the
/// server sets.
async fn blog(pool: &PgPool) -> Router {
    let admin = admin_app(pool.clone()).await;
    let admins = json!({"read": {"role": "admin"}});
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(json!({"slug": "posts", "versions": {"drafts": true},
        "fields": [
            {"name": "title", "type": "text"},
            {"name": "summary", "type": "text"},
            {"name": "featured", "type": "checkbox", "default": false},
            {"name": "secret", "type": "text", "access": admins},
            {"name": "note", "type": "text", "access": admins},
            {"name": "rows", "type": "array", "fields": [{"name": "label", "type": "text"}]},
            {"name": "seo", "type": "group", "fields": [
                {"name": "title", "type": "text"},
                {"name": "secret", "type": "text", "access": admins}
            ]},
            {"name": "tags", "type": "text", "hasMany": true},
            {"name": "author", "type": "relationship", "relationTo": "users",
             "default": "$user.id", "access": {"create": false, "update": false}}
        ]})),
    )
    .await;
    admin
}

/// A published post titled "A", and its URL.
async fn published(admin: &Router) -> String {
    let created = ok(admin, "POST", "/api/posts", Some(json!({"title": "A"}))).await;
    let one = format!("/api/posts/{}", id_of(&created));
    ok(admin, "POST", &format!("{one}/publish"), None).await;
    one
}

async fn publish(app: &Router, one: &str, body: Value) -> Res {
    call(app, "POST", &format!("{one}/publish"), Some(body)).await
}

async fn live(admin: &Router, one: &str) -> Value {
    ok(admin, "GET", one, None).await
}

async fn draft(admin: &Router, one: &str) -> Value {
    ok(admin, "GET", &format!("{one}?draft=true"), None).await
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn no_body_publishes_as_today(pool: PgPool) {
    let admin = blog(&pool).await;
    let one = published(&admin).await;
    for (i, body) in [None, Some(""), Some(" \r\n\t"), Some("{}")]
        .into_iter()
        .enumerate()
    {
        let title = format!("T{i}");
        ok(&admin, "PATCH", &one, Some(json!({"title": title}))).await;
        let uri = format!("{one}/publish");
        let res = send(&admin, "POST", &uri, body).await;
        assert_eq!(res.status, 200, "{body:?}: {}", res.json);
        assert_eq!(live(&admin, &one).await["title"], title, "{body:?}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_malformed_or_unknown_body_is_400(pool: PgPool) {
    let admin = blog(&pool).await;
    let one = published(&admin).await;
    let uri = format!("{one}/publish");
    for body in [
        "{",
        "[]",
        r#"{"onlyField": ["title"]}"#,
        r#"{"updatedAt": "yesterday"}"#,
    ] {
        assert_problem(&send(&admin, "POST", &uri, Some(body)).await, 400);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn no_publish_right_is_403_whatever_the_body(pool: PgPool) {
    let admin = blog(&pool).await;
    let one = published(&admin).await;
    let viewer = app_as(&pool, "viewer@example.com", "viewer").await;
    for body in [
        json!({"bogus": 1}),
        json!({"updatedAt": "2000-01-01T00:00:00Z"}),
    ] {
        assert_problem(&publish(&viewer, &one, body).await, 403);
    }
}

/// A caller with the scope, refused only by the publish rule on this document: the rule's
/// 403 comes before the body is read.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_publish_rule_refusal_comes_before_the_body(pool: PgPool) {
    let admin = blog(&pool).await;
    let mut schema =
        ok(&admin, "GET", "/api/admin/collections/posts", None).await["schema"].clone();
    schema["access"] = json!({"publish": {"title": "ok"}});
    ok(
        &admin,
        "PUT",
        "/api/admin/collections/posts",
        Some(json!({"schema": schema})),
    )
    .await;
    let editor = app_as(&pool, "editor@example.com", "editor").await;
    let made = |title: &str| {
        let admin = admin.clone();
        let title = title.to_owned();
        async move {
            let created = ok(&admin, "POST", "/api/posts", Some(json!({"title": title}))).await;
            format!("/api/posts/{}", id_of(&created))
        }
    };
    // Live, so it's known to them, with a draft the rule refuses.
    let refused = made("ok").await;
    ok(&admin, "POST", &format!("{refused}/publish"), None).await;
    ok(&admin, "PATCH", &refused, Some(json!({"title": "A"}))).await;
    assert_problem(&publish(&editor, &refused, json!({"bogus": 1})).await, 403);
    // The same body where the rule lets them: refused for what it is.
    let allowed = made("ok").await;
    assert_problem(&publish(&editor, &allowed, json!({"bogus": 1})).await, 400);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn only_fields_names_at_most_1000_fields(pool: PgPool) {
    let admin = blog(&pool).await;
    let one = published(&admin).await;
    let names = |n: usize| (0..n).map(|i| format!("f{i}")).collect::<Vec<_>>();
    let res = publish(&admin, &one, json!({"onlyFields": names(1001)})).await;
    assert_problem(&res, 400);
    assert_eq!(
        res.json["detail"],
        "onlyFields can name at most 1000 fields"
    );
    // Names that aren't fields are ignored.
    let res = publish(&admin, &one, json!({"onlyFields": names(1000)})).await;
    assert_eq!(res.status, 200, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_key_the_draft_lost_is_a_change(pool: PgPool) {
    let admin = blog(&pool).await;
    // The first version comes before `featured` and `author` were fields. A restore
    // gives the checkbox its `false` again, but leaves the author out.
    let uri = "/api/admin/collections/posts";
    let schema = ok(&admin, "GET", uri, None).await["schema"].clone();
    let mut before = schema.clone();
    let kept = |f: &Value| !["featured", "author"].contains(&f["name"].as_str().unwrap());
    before["fields"] = before["fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| kept(f))
        .cloned()
        .collect();
    let confirmed = json!({"schema": before, "confirm": true});
    ok(&admin, "PUT", uri, Some(confirmed)).await;
    let created = ok(&admin, "POST", "/api/posts", Some(json!({"title": "A"}))).await;
    let id = id_of(&created);
    let one = format!("/api/posts/{id}");
    let list = ok(&admin, "GET", &format!("{one}/versions"), None).await;
    let first = list["docs"][0]["id"].as_str().unwrap().to_owned();
    ok(&admin, "PUT", uri, Some(json!({"schema": schema}))).await;
    let me = id_of(&ok(&admin, "GET", "/api/auth/me", None).await);
    let edit = json!({"summary": "S", "featured": false, "author": me});
    ok(&admin, "PATCH", &one, Some(edit)).await;
    ok(&admin, "POST", &format!("{one}/publish"), None).await;
    let was = live(&admin, &one).await;
    assert_eq!(was["summary"], "S");
    // The creator, as its default would have it: still not to go unnamed.
    assert_eq!(was["author"]["id"], me, "{was}");
    // The first version never had them: the draft restored from it has none.
    let uri = format!("{one}/versions/{first}/restore");
    ok(&admin, "POST", &uri, None).await;
    let restored: Value = sqlx::query_scalar("SELECT draft FROM documents WHERE id = $1")
        .bind(id.parse::<Uuid>().unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    for lost in ["summary", "author"] {
        assert!(restored.get(lost).is_none(), "{lost}: {restored}");
    }
    ok(&admin, "PATCH", &one, Some(json!({"title": "B"}))).await;
    let res = publish(&admin, &one, json!({"onlyFields": ["title"]})).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "outside");
    assert_eq!(res.json["fields"], json!(["summary", "author"]));
    assert_eq!(live(&admin, &one).await["summary"], "S");
    let res = publish(&admin, &one, json!({"skipUnchanged": true})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert!(live(&admin, &one).await.get("summary").is_none());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stale_updated_at_is_409_and_nothing_is_published(pool: PgPool) {
    let admin = blog(&pool).await;
    let one = published(&admin).await;
    let read = ok(&admin, "PATCH", &one, Some(json!({"title": "B"}))).await;
    ok(&admin, "PATCH", &one, Some(json!({"title": "C"}))).await;
    let id = id_of(&read);
    let before = versions(&pool, &id).await;
    let res = publish(&admin, &one, json!({"updatedAt": read["updatedAt"]})).await;
    assert_problem(&res, 409);
    assert_eq!(
        res.json["detail"],
        "This document changed since you read it."
    );
    assert_eq!(res.json["code"], "stale");
    assert_eq!(live(&admin, &one).await["title"], "A");
    assert_eq!(versions(&pool, &id).await, before);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn updated_at_compares_as_an_instant(pool: PgPool) {
    let admin = blog(&pool).await;
    let one = published(&admin).await;
    let read = ok(&admin, "PATCH", &one, Some(json!({"title": "B"}))).await;
    let at = read["updatedAt"].as_str().unwrap();
    let spelled = at.strip_suffix('Z').expect("sent in UTC").to_owned() + "+00:00";
    let res = publish(&admin, &one, json!({"updatedAt": spelled})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(live(&admin, &one).await["title"], "B");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_draft_change_between_read_and_lock_is_409(pool: PgPool) {
    let admin = blog(&pool).await;
    let one = published(&admin).await;
    let read = ok(&admin, "PATCH", &one, Some(json!({"title": "B"}))).await;
    let pause = tachyon_api::pause_next_publish(id_of(&read).parse().unwrap());
    let body = json!({"updatedAt": read["updatedAt"]});
    let publishing = tokio::spawn({
        let (admin, one) = (admin.clone(), one.clone());
        async move { publish(&admin, &one, body).await }
    });
    pause.reached().await;
    ok(&admin, "PATCH", &one, Some(json!({"title": "C"}))).await;
    pause.resume();
    let res = publishing.await.unwrap();
    assert_problem(&res, 409);
    assert_eq!(
        res.json["detail"],
        "This document changed since you read it."
    );
    assert_eq!(res.json["code"], "stale");
    assert_eq!(live(&admin, &one).await["title"], "A");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn skip_unchanged_with_equal_copies_writes_nothing(pool: PgPool) {
    let admin = blog(&pool).await;
    let one = published(&admin).await;
    let before = live(&admin, &one).await;
    let id = id_of(&before);
    let count = versions(&pool, &id).await;
    let res = publish(&admin, &one, json!({"skipUnchanged": true})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["title"], "A");
    assert_eq!(res.json["publishedAt"], before["publishedAt"]);
    assert_eq!(
        live(&admin, &one).await["publishedAt"],
        before["publishedAt"]
    );
    assert_eq!(versions(&pool, &id).await, count);
    // A draft that differs is published as ever.
    ok(&admin, "PATCH", &one, Some(json!({"title": "B"}))).await;
    let res = publish(&admin, &one, json!({"skipUnchanged": true})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(live(&admin, &one).await["title"], "B");
    assert_eq!(versions(&pool, &id).await, count + 2);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn only_fields_covering_the_change_publishes(pool: PgPool) {
    let admin = blog(&pool).await;
    let one = published(&admin).await;
    ok(&admin, "PATCH", &one, Some(json!({"title": "B"}))).await;
    let res = publish(&admin, &one, json!({"onlyFields": ["title", "summary"]})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(live(&admin, &one).await["title"], "B");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_change_outside_only_fields_is_409_naming_it(pool: PgPool) {
    let admin = blog(&pool).await;
    let one = published(&admin).await;
    let changes = json!({"title": "B", "summary": "S", "featured": true});
    ok(&admin, "PATCH", &one, Some(changes)).await;
    let res = publish(&admin, &one, json!({"onlyFields": ["title"]})).await;
    assert_problem(&res, 409);
    assert_eq!(
        res.json["detail"],
        "the draft has changes outside onlyFields"
    );
    assert_eq!(res.json["fields"], json!(["summary", "featured"]));
    assert_eq!(res.json["code"], "outside");
    assert_eq!(res.json["hidden"], false);
    assert_eq!(live(&admin, &one).await["title"], "A");
    // All three alone and together: an up-to-date `updatedAt` and `skipUnchanged` don't
    // let it through.
    let at = draft(&admin, &one).await["updatedAt"].clone();
    let all = json!({"updatedAt": at, "skipUnchanged": true, "onlyFields": ["title"]});
    assert_problem(&publish(&admin, &one, all).await, 409);
    let all = json!({"updatedAt": at, "skipUnchanged": true,
                     "onlyFields": ["title", "summary", "featured"]});
    let res = publish(&admin, &one, all).await;
    assert_eq!(res.status, 200, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_hidden_field_edit_blocks_and_isnt_counted(pool: PgPool) {
    let admin = blog(&pool).await;
    let one = published(&admin).await;
    let key = publish_key(&pool).await;
    ok(
        &admin,
        "PATCH",
        &one,
        Some(json!({"title": "B", "secret": "s"})),
    )
    .await;
    let res = publish(&key, &one, json!({"onlyFields": ["title"]})).await;
    assert_problem(&res, 409);
    assert_eq!(
        res.json["detail"],
        "the draft has changes outside onlyFields, in fields you can't read"
    );
    assert_eq!(res.json["fields"], json!([]), "{}", res.json);
    assert_eq!(res.json["code"], "outside");
    assert_eq!(res.json["hidden"], true);
    ok(
        &admin,
        "PATCH",
        &one,
        Some(json!({"note": "n", "summary": "S"})),
    )
    .await;
    let res = publish(&key, &one, json!({"onlyFields": ["title"]})).await;
    assert_problem(&res, 409);
    assert_eq!(
        res.json["detail"],
        "the draft has changes outside onlyFields"
    );
    assert_eq!(res.json["fields"], json!(["summary"]));
    assert_eq!(res.json["code"], "outside");
    assert_eq!(res.json["hidden"], false);
    assert_eq!(live(&admin, &one).await["title"], "A");
    // Naming a hidden field changes nothing, so it can't find out which changed; nor
    // does a name that isn't a field.
    for named in [
        json!(["title", "summary", "secret"]),
        json!(["title", "summary", "secret", "note", "nothing"]),
    ] {
        let res = publish(&key, &one, json!({"onlyFields": named})).await;
        assert_problem(&res, 409);
        assert_eq!(
            res.json["detail"],
            "the draft has changes outside onlyFields, in fields you can't read"
        );
        assert_eq!(res.json["fields"], json!([]), "{named}");
        assert_eq!(res.json["code"], "outside");
        assert_eq!(res.json["hidden"], true);
    }
    ok(&admin, "PATCH", &one, Some(json!({"note": null}))).await;
    // `summary` holds it back, so the hidden `secret` isn't mentioned.
    let res = publish(&key, &one, json!({"onlyFields": ["title", "secret"]})).await;
    assert_eq!(
        res.json["detail"],
        "the draft has changes outside onlyFields"
    );
    assert_eq!(res.json["fields"], json!(["summary"]));
    // Without `onlyFields` it publishes everything, as they asked.
    assert_eq!(publish(&key, &one, json!({})).await.status, 200);
    assert_eq!(live(&admin, &one).await["secret"], "s");
}

/// A key for `editor@example.com` with only `posts:publish`: it reads no Admin-only field.
async fn publish_key(pool: &PgPool) -> Router {
    let editor = app_as(pool, "editor@example.com", "editor").await;
    let made = ok(
        &editor,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "k", "scopes": ["posts:publish"]})),
    )
    .await;
    with_key(
        tachyon_api::router(pool.clone()).await.unwrap(),
        made["key"].as_str().unwrap(),
    )
}

/// Beside a field the caller reads, the refusal is the same however many hidden fields
/// changed, none included, so a publisher can't count them, or tell whether any did.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_refusal_is_the_same_however_many_hidden_fields_changed(pool: PgPool) {
    let admin = blog(&pool).await;
    let key = publish_key(&pool).await;
    let mut seen = Vec::new();
    for hidden in [
        json!({}),
        json!({"secret": "s"}),
        json!({"secret": "s", "note": "n"}),
    ] {
        let one = published(&admin).await;
        let mut edit = json!({"title": "B", "summary": "S"});
        edit.as_object_mut()
            .unwrap()
            .extend(hidden.as_object().unwrap().clone());
        ok(&admin, "PATCH", &one, Some(edit)).await;
        let res = publish(&key, &one, json!({"onlyFields": ["title"]})).await;
        assert_problem(&res, 409);
        let mut body = res.json.clone();
        body.as_object_mut().unwrap().remove("requestId");
        let headers: Vec<_> = (res.headers.iter())
            .filter(|(k, _)| *k != "x-request-id")
            .map(|(k, v)| format!("{k}: {v:?}"))
            .collect();
        seen.push((hidden, body, headers));
    }
    let (_, first, first_headers) = &seen[0];
    assert_eq!(first["fields"], json!(["summary"]), "{first}");
    assert_eq!(first["hidden"], false, "{first}");
    for (hidden, body, headers) in &seen[1..] {
        assert_eq!(body, first, "{hidden} changed");
        assert_eq!(headers, first_headers, "{hidden} changed");
    }
}

/// A field holding a subfield the caller can't read is one they can't read: naming it
/// can't let a hidden edit through, nor find out that it changed.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_hidden_subfield_edit_blocks_even_when_named(pool: PgPool) {
    let admin = blog(&pool).await;
    let one = published(&admin).await;
    let key = publish_key(&pool).await;
    let seo = json!({"seo": {"title": "", "secret": "x"}});
    ok(&admin, "PATCH", &one, Some(seo)).await;
    let hidden = "the draft has changes outside onlyFields, in fields you can't read";
    for named in [json!(["title"]), json!(["seo"]), json!(["title", "seo"])] {
        let res = publish(&key, &one, json!({"onlyFields": named})).await;
        assert_problem(&res, 409);
        assert_eq!(res.json["detail"], hidden, "{named}");
        assert_eq!(res.json["fields"], json!([]), "{named}");
    }
    assert!(live(&admin, &one).await["seo"].get("secret").is_none());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_partly_named_group_is_judged_by_its_subfields(pool: PgPool) {
    let admin = blog(&pool).await;
    let one = published(&admin).await;
    ok(&admin, "PATCH", &one, Some(json!({"seo": {"title": "T"}}))).await;
    let res = publish(&admin, &one, json!({"onlyFields": ["seo.title"]})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(live(&admin, &one).await["seo"]["title"], "T");

    // A subfield left out holds it back, named by its path.
    let seo = json!({"seo": {"title": "U", "secret": "x"}});
    ok(&admin, "PATCH", &one, Some(seo)).await;
    let res = publish(&admin, &one, json!({"onlyFields": ["title", "seo.title"]})).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "outside");
    assert_eq!(res.json["fields"], json!(["seo.secret"]));
    assert_eq!(res.json["hidden"], false);
    assert_eq!(live(&admin, &one).await["seo"]["title"], "T");
    // Naming both, or the group, covers it.
    let res = publish(
        &admin,
        &one,
        json!({"onlyFields": ["seo.title", "seo.secret"]}),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(live(&admin, &one).await["seo"]["secret"], "x");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_key_names_the_subfield_it_reads_in_a_group_it_cant_read_whole(pool: PgPool) {
    let admin = blog(&pool).await;
    let one = published(&admin).await;
    let key = publish_key(&pool).await;
    ok(&admin, "PATCH", &one, Some(json!({"seo": {"title": "T"}}))).await;
    // The change is to a subfield it reads, so it's named as one, not as a hidden change.
    let res = publish(&key, &one, json!({"onlyFields": ["title"]})).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["fields"], json!(["seo.title"]), "{}", res.json);
    assert_eq!(res.json["hidden"], false, "{}", res.json);
    // Naming the group names what's in it; a hidden subfield would still block.
    let res = publish(&key, &one, json!({"onlyFields": ["seo"]})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(live(&admin, &one).await["seo"]["title"], "T");
    ok(&admin, "PATCH", &one, Some(json!({"seo": {"title": "T2"}}))).await;
    let res = publish(&key, &one, json!({"onlyFields": ["seo.title"]})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(live(&admin, &one).await["seo"]["title"], "T2");

    // A hidden subfield that changed blocks, named or not, and is only flagged.
    let seo = json!({"seo": {"title": "U", "secret": "x"}});
    ok(&admin, "PATCH", &one, Some(seo)).await;
    for named in [json!(["seo.title"]), json!(["seo.title", "seo.secret"])] {
        let res = publish(&key, &one, json!({"onlyFields": named})).await;
        assert_problem(&res, 409);
        assert_eq!(res.json["fields"], json!([]), "{named}");
        assert_eq!(res.json["hidden"], true, "{named}");
    }
    assert!(live(&admin, &one).await["seo"].get("secret").is_none());
}

/// A change to a subfield the caller reads, in a group holding one they can't, is named
/// as theirs, and answered the same whether a hidden subfield changed beside it or not.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_readable_subfield_change_isnt_reported_as_hidden(pool: PgPool) {
    let admin = blog(&pool).await;
    let key = publish_key(&pool).await;
    let mut seen = Vec::new();
    for seo in [json!({"title": "T"}), json!({"title": "T", "secret": "x"})] {
        let one = published(&admin).await;
        ok(&admin, "PATCH", &one, Some(json!({"seo": seo}))).await;
        let res = publish(&key, &one, json!({"onlyFields": ["title"]})).await;
        assert_problem(&res, 409);
        let mut body = res.json.clone();
        body.as_object_mut().unwrap().remove("requestId");
        seen.push(body);
    }
    assert_eq!(seen[0]["fields"], json!(["seo.title"]), "{}", seen[0]);
    assert_eq!(seen[0]["hidden"], false, "{}", seen[0]);
    assert_eq!(seen[0], seen[1]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_path_into_rows_names_nothing(pool: PgPool) {
    let admin = blog(&pool).await;
    let one = published(&admin).await;
    ok(
        &admin,
        "PATCH",
        &one,
        Some(json!({"rows": [{"label": "L"}]})),
    )
    .await;
    let res = publish(
        &admin,
        &one,
        json!({"onlyFields": ["rows.label", "rows.0.label"]}),
    )
    .await;
    assert_problem(&res, 409);
    assert_eq!(res.json["fields"], json!(["rows"]));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn skip_unchanged_publishes_a_hidden_change(pool: PgPool) {
    let admin = blog(&pool).await;
    let one = published(&admin).await;
    let key = publish_key(&pool).await;
    ok(&admin, "PATCH", &one, Some(json!({"secret": "s"}))).await;
    let res = publish(&key, &one, json!({"skipUnchanged": true})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(live(&admin, &one).await["secret"], "s");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn skip_unchanged_publishes_a_never_published_document(pool: PgPool) {
    let admin = blog(&pool).await;
    let created = ok(&admin, "POST", "/api/posts", Some(json!({"title": "A"}))).await;
    let one = format!("/api/posts/{}", id_of(&created));
    let res = publish(&admin, &one, json!({"skipUnchanged": true})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["status"], "published");
    assert_eq!(live(&admin, &one).await["title"], "A");
}

/// A key that may publish but not read Admin-only fields publishes with no body as it
/// did before there was one: everything, hidden fields included.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_restricted_key_without_a_body_publishes_as_today(pool: PgPool) {
    let admin = blog(&pool).await;
    let one = published(&admin).await;
    let key = publish_key(&pool).await;
    let edit = json!({"title": "B", "secret": "s", "seo": {"secret": "x"}});
    ok(&admin, "PATCH", &one, Some(edit)).await;
    let res = send(&key, "POST", &format!("{one}/publish"), None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert!(res.json.get("secret").is_none(), "{}", res.json);
    let now = live(&admin, &one).await;
    assert_eq!((&now["title"], &now["secret"]), (&json!("B"), &json!("s")));
    assert_eq!(now["seo"]["secret"], "x");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_defaulted_field_doesnt_block(pool: PgPool) {
    let admin = blog(&pool).await;
    let created = ok(&admin, "POST", "/api/posts", Some(json!({"title": "A"}))).await;
    assert_eq!(created["featured"], false, "{created}");
    let one = format!("/api/posts/{}", id_of(&created));
    let res = publish(&admin, &one, json!({"onlyFields": ["title"]})).await;
    assert_eq!(res.status, 200, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn untouched_or_empty_rows_and_groups_dont_block_a_first_publish(pool: PgPool) {
    let admin = blog(&pool).await;
    // As a client that sends only what it sets leaves them, and as one sending the whole
    // form would: empty, never published.
    for body in [
        json!({"title": "A"}),
        json!({"title": "A", "rows": [], "seo": {}, "tags": []}),
        json!({"title": "A", "summary": "", "seo": {"title": ""}}),
    ] {
        let created = ok(&admin, "POST", "/api/posts", Some(body.clone())).await;
        let one = format!("/api/posts/{}", id_of(&created));
        let res = publish(&admin, &one, json!({"onlyFields": ["title"]})).await;
        assert_eq!(res.status, 200, "{body}: {}", res.json);
    }
    // A row someone added still blocks.
    let body = json!({"title": "A", "rows": [{"label": "x"}]});
    let created = ok(&admin, "POST", "/api/posts", Some(body)).await;
    let one = format!("/api/posts/{}", id_of(&created));
    let res = publish(&admin, &one, json!({"onlyFields": ["title"]})).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["fields"], json!(["rows"]));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_caller_default_set_by_key_a_doesnt_block_key_b(pool: PgPool) {
    let admin = blog(&pool).await;
    let editor = app_as(&pool, "editor@example.com", "editor").await;
    let key = |app: &Router, scopes: Value| {
        let app = app.clone();
        let pool = pool.clone();
        async move {
            let made = ok(
                &app,
                "POST",
                "/api/auth/keys",
                Some(json!({"name": "k", "scopes": scopes})),
            )
            .await;
            let visitor = tachyon_api::router(pool).await.unwrap();
            with_key(visitor, made["key"].as_str().unwrap())
        }
    };
    let a = key(&editor, json!(["posts:write"])).await;
    let b = key(&admin, json!(["posts:publish"])).await;
    let created = ok(&a, "POST", "/api/posts", Some(json!({"title": "A"}))).await;
    let one = format!("/api/posts/{}", id_of(&created));
    assert!(
        !draft(&admin, &one).await["author"].is_null(),
        "key A is the author"
    );
    let res = publish(&b, &one, json!({"onlyFields": ["title"]})).await;
    assert_eq!(res.status, 200, "{}", res.json);
}

/// An admin over an API with file storage under `base`, with an `images` upload collection
/// with drafts (`alt`), and one image in it, published.
async fn images(pool: &PgPool, base: &std::path::Path) -> (Router, String, Router) {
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
    let admin = signed_in(app.clone(), ADMIN).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(
            json!({"slug": "images", "upload": true, "versions": {"drafts": true},
                    "fields": [{"name": "alt", "type": "text"},
                               {"name": "credit", "type": "text",
                                "access": {"read": {"role": "admin"}}}]}),
        ),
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
    let one = format!("/api/images/{}", id_of(&res.json));
    ok(&admin, "POST", &format!("{one}/publish"), None).await;
    (admin, one, app)
}

/// Nothing the server fills in on publish (`sizes` among them) counts as a change.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn skip_unchanged_leaves_an_unchanged_upload(pool: PgPool) {
    let base = tempfile::tempdir().unwrap();
    let (admin, one, _) = images(&pool, base.path()).await;
    let before = live(&admin, &one).await;
    let id = id_of(&before);
    let count = versions(&pool, &id).await;
    let res = publish(&admin, &one, json!({"skipUnchanged": true})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["publishedAt"], before["publishedAt"]);
    assert_eq!(versions(&pool, &id).await, count);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn upload_built_ins_in_only_fields_let_a_draft_upload_publish(pool: PgPool) {
    let base = tempfile::tempdir().unwrap();
    let (admin, one, _) = images(&pool, base.path()).await;
    let alt = json!({"alt": "B"});
    let res = upload(&admin, "PATCH", &one, Some(&png(3, 3)), "b.png", Some(&alt)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = publish(&admin, &one, json!({"onlyFields": ["alt"]})).await;
    assert_problem(&res, 409);
    let named = res.json["fields"].as_array().unwrap().clone();
    for built_in in ["filename", "filesize", "width", "height"] {
        assert!(named.contains(&json!(built_in)), "{built_in}: {}", res.json);
    }
    assert_eq!(live(&admin, &one).await["width"], 2);
    let mut only = vec![json!("alt")];
    only.extend(tachyon_core::uploads::SERVER_SET.iter().map(|f| json!(f)));
    let res = publish(&admin, &one, json!({"onlyFields": only})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let now = live(&admin, &one).await;
    assert_eq!(
        (now["width"].clone(), now["alt"].clone()),
        (json!(3), json!("B"))
    );
}

/// A publish-only key that can't read `credit`: the built-ins are fields it reads.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_restricted_key_names_upload_built_ins(pool: PgPool) {
    let base = tempfile::tempdir().unwrap();
    let (admin, one, app) = images(&pool, base.path()).await;
    common::add_user(&pool, "editor@example.com", "editor").await;
    let editor = signed_in(app.clone(), "editor@example.com").await;
    let made = ok(
        &editor,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "k", "scopes": ["images:publish"]})),
    )
    .await;
    let key = with_key(app, made["key"].as_str().unwrap());
    let mut only = vec![json!("alt")];
    only.extend(tachyon_core::uploads::SERVER_SET.iter().map(|f| json!(f)));

    let alt = json!({"alt": "B", "credit": "C"});
    let res = upload(&admin, "PATCH", &one, Some(&png(3, 3)), "b.png", Some(&alt)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = publish(&key, &one, json!({"onlyFields": ["alt"]})).await;
    assert_problem(&res, 409);
    assert_eq!(
        res.json["detail"],
        "the draft has changes outside onlyFields"
    );
    let named = res.json["fields"].as_array().unwrap().clone();
    for built_in in ["filename", "filesize", "width", "height"] {
        assert!(named.contains(&json!(built_in)), "{built_in}: {}", res.json);
    }
    let res = publish(&key, &one, json!({"onlyFields": only.clone()})).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["fields"], json!([]), "{}", res.json);

    // With only the file changed, the built-ins let it through.
    ok(&admin, "POST", &format!("{one}/publish"), None).await;
    let res = upload(&admin, "PATCH", &one, Some(&png(4, 4)), "c.png", None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = publish(&key, &one, json!({"onlyFields": only})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(live(&admin, &one).await["width"], 4);
}

/// A new file with the same name, type and length gives the same fields as the published
/// one, bar its hashes: the file itself is the change. `unhashed` strips the hashes from
/// both copies first, as for a file stored before hashing, so only the file's identity
/// can catch the swap.
async fn same_looking_swap(pool: &PgPool, unhashed: bool) {
    const HASHES: [&str; 2] = ["sha256", "storedSha256"];
    let base = tempfile::tempdir().unwrap();
    let (admin, _, _) = images(pool, base.path()).await;
    let res = upload(&admin, "POST", "/api/images", Some(b"aaaa"), "a.txt", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let id = id_of(&res.json);
    let one = format!("/api/images/{id}");
    ok(&admin, "POST", &format!("{one}/publish"), None).await;
    let before = live(&admin, &one).await;
    let res = upload(&admin, "PATCH", &one, Some(b"bbbb"), "a.txt", None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    for f in tachyon_core::uploads::SERVER_SET {
        if HASHES.contains(f) {
            assert_ne!(res.json[f], before[f], "{f}: the hashes see the swap");
        } else {
            assert_eq!(res.json[f], before[f], "{f}: the swap looks the same");
        }
    }
    if unhashed {
        sqlx::query(
            "UPDATE documents SET draft = draft - 'sha256' - 'storedSha256',
                    published = published - 'sha256' - 'storedSha256' WHERE id = $1",
        )
        .bind(id.parse::<Uuid>().unwrap())
        .execute(pool)
        .await
        .unwrap();
    }
    let res = publish(&admin, &one, json!({"onlyFields": []})).await;
    assert_problem(&res, 409);
    let named = res.json["fields"].as_array().unwrap().clone();
    for f in tachyon_core::uploads::SERVER_SET {
        assert!(named.contains(&json!(f)), "{f}: {}", res.json);
    }
    let res = publish(&admin, &one, json!({"skipUnchanged": true})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_ne!(
        live(&admin, &one).await["publishedAt"],
        before["publishedAt"],
        "published, not skipped"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_same_looking_file_swap_is_a_change(pool: PgPool) {
    same_looking_swap(&pool, false).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_same_looking_swap_of_an_unhashed_file_is_a_change(pool: PgPool) {
    same_looking_swap(&pool, true).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn global_publish_takes_the_same_body(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(
            json!({"slug": "settings", "kind": "global", "versions": {"drafts": true},
            "fields": [{"name": "title", "type": "text"}, {"name": "footer", "type": "text"}]}),
        ),
    )
    .await;
    let one = "/api/globals/settings";
    let read = ok(&admin, "PATCH", one, Some(json!({"title": "A"}))).await;
    ok(&admin, "POST", &format!("{one}/publish"), None).await;
    let before = ok(&admin, "GET", one, None).await;

    let res = publish(&admin, one, json!({"skipUnchanged": true})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["publishedAt"], before["publishedAt"]);

    ok(
        &admin,
        "PATCH",
        one,
        Some(json!({"title": "B", "footer": "F"})),
    )
    .await;
    let res = publish(&admin, one, json!({"updatedAt": read["updatedAt"]})).await;
    assert_problem(&res, 409);
    assert_eq!(
        res.json["detail"],
        "This document changed since you read it."
    );
    assert_eq!(res.json["code"], "stale");
    let res = publish(&admin, one, json!({"onlyFields": ["title"]})).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["fields"], json!(["footer"]));
    assert_problem(&publish(&admin, one, json!({"nope": true})).await, 400);
    let res = publish(&admin, one, json!({"onlyFields": ["title", "footer"]})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(ok(&admin, "GET", one, None).await["title"], "B");
}

/// `notes` with drafts and a `title`, plus `secret`: a field, or a group holding it, the
/// editor may write but only an Admin reads. The Admin publishes it as "s"; the answer is
/// the Admin's app, the editor's and the document's URL.
async fn notes(pool: &PgPool, in_group: bool) -> (Router, Router, String) {
    let admin = admin_app(pool.clone()).await;
    let access = json!({"read": {"role": "admin"}, "update": {"role": ["admin", "editor"]}});
    let secret = json!({"name": "secret", "type": "text", "access": access});
    let secret = if in_group {
        json!({"name": "box", "type": "group", "fields": [secret]})
    } else {
        secret
    };
    let fields = json!([{"name": "title", "type": "text"}, secret]);
    let body = json!({"slug": "notes", "versions": {"drafts": true}, "fields": fields});
    ok(&admin, "POST", "/api/admin/collections", Some(body)).await;
    let s = |v: &str| {
        if in_group {
            json!({"title": "A", "box": {"secret": v}})
        } else {
            json!({"title": "A", "secret": v})
        }
    };
    let created = ok(&admin, "POST", "/api/notes", Some(s("s"))).await;
    let one = format!("/api/notes/{}", id_of(&created));
    ok(&admin, "POST", &format!("{one}/publish"), None).await;
    let editor = app_as(pool, "editor@example.com", "editor").await;
    (admin, editor, one)
}

/// Whether `skipUnchanged` left a document alone can't tell a caller what a field they
/// can't read holds: for them it always publishes, a right guess as a wrong one.
async fn guesses_always_publish(pool: &PgPool, in_group: bool) {
    let (admin, editor, one) = notes(pool, in_group).await;
    let id = id_of(&live(&admin, &one).await);
    for guess in ["s", "wrong"] {
        let patch = if in_group {
            json!({"box": {"secret": guess}})
        } else {
            json!({"secret": guess})
        };
        ok(&editor, "PATCH", &one, Some(patch)).await;
        let before = live(&admin, &one).await["publishedAt"].clone();
        let count = versions(pool, &id).await;
        let res = publish(&editor, &one, json!({"skipUnchanged": true})).await;
        assert_eq!(res.status, 200, "{guess}: {}", res.json);
        assert_ne!(res.json["publishedAt"], before, "{guess}");
        assert_eq!(versions(pool, &id).await, count + 1, "{guess}");
    }
    // The Admin reads every field, so for them it still skips.
    let before = live(&admin, &one).await["publishedAt"].clone();
    let count = versions(pool, &id).await;
    let res = publish(&admin, &one, json!({"skipUnchanged": true})).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["publishedAt"], before);
    assert_eq!(versions(pool, &id).await, count);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn skip_unchanged_never_skips_for_a_caller_blind_to_a_field(pool: PgPool) {
    guesses_always_publish(&pool, false).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn skip_unchanged_never_skips_for_a_caller_blind_to_a_subfield(pool: PgPool) {
    guesses_always_publish(&pool, true).await;
}
