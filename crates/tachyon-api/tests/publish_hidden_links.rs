//! Publishing judges links the way a save does: a link the publisher can't read, already in
//! the draft and so not theirs, doesn't stop the publish, and a draft holding one answers
//! exactly as its twin without it. Links the publisher could have added are checked as
//! ever (#329).

mod common;

use axum::Router;
use common::{Res, admin_app, app_as, assert_problem, send};
use serde_json::{Value, json};
use sqlx::PgPool;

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

/// A rich text value linking to the secret `id`.
fn links_to(id: &str) -> Value {
    json!({"type": "doc", "content": [{"type": "paragraph", "content": [
        {"type": "text", "text": "see", "marks": [
            {"type": "link", "attrs": {"doc": {"relationTo": "secrets", "value": id}}}
        ]}
    ]}]})
}

/// The fields of a post or of the `site` global, linking to `secrets` (which only an admin
/// may read) and to `open` (which anyone may), in a relationship and in rich text.
fn fields() -> Value {
    json!([
        {"name": "title", "type": "text"},
        {"name": "secret", "type": "relationship", "relationTo": "secrets"},
        {"name": "open", "type": "relationship", "relationTo": "open"},
        {"name": "body", "type": "richText", "relationTo": ["secrets", "open"]}
    ])
}

struct Site {
    admin: Router,
    editor: Router,
    /// A published secret the editor can't read; `secrets` has drafts.
    secret: String,
}

async fn site(pool: &PgPool) -> Site {
    let admin = admin_app(pool.clone()).await;
    for schema in [
        json!({"slug": "secrets", "versions": {"drafts": true},
               "access": {"read": {"role": "admin"}},
               "fields": [{"name": "name", "type": "text"}]}),
        json!({"slug": "open", "versions": {"drafts": true},
               "fields": [{"name": "name", "type": "text"}]}),
        json!({"slug": "posts", "versions": {"drafts": true}, "fields": fields()}),
        json!({"slug": "site", "kind": "global", "versions": {"drafts": true},
               "fields": fields()}),
    ] {
        ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    }
    let secret = id_of(&ok(&admin, "POST", "/api/secrets", Some(json!({"name": "S"}))).await);
    ok(
        &admin,
        "POST",
        &format!("/api/secrets/{secret}/publish"),
        None,
    )
    .await;
    let editor = app_as(pool, "editor@example.com", "editor").await;
    Site {
        admin,
        editor,
        secret,
    }
}

/// `doc` without what differs between two documents: their ids and times.
fn settled(mut doc: Value) -> Value {
    for k in ["id", "createdAt", "updatedAt", "publishedAt"] {
        doc.as_object_mut().unwrap().remove(k);
    }
    doc
}

/// The id of a link, populated or not.
fn linked(link: &Value) -> Value {
    match link {
        Value::Object(o) => o["id"].clone(),
        v => v.clone(),
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_editor_publishes_a_draft_holding_a_link_they_cant_read(pool: PgPool) {
    let s = site(&pool).await;
    let body = json!({"title": "T", "secret": s.secret, "body": links_to(&s.secret)});
    let post = id_of(&ok(&s.admin, "POST", "/api/posts", Some(body)).await);
    let one = format!("/api/posts/{post}");
    // The editor's own save keeps the link, as ever.
    ok(
        &s.editor,
        "PATCH",
        &one,
        Some(json!({"title": "Typo fixed"})),
    )
    .await;

    let res = call(&s.editor, "POST", &format!("{one}/publish"), None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let live = ok(&s.admin, "GET", &one, None).await;
    assert_eq!(live["title"], "Typo fixed", "{live}");
    assert_eq!(linked(&live["secret"]), json!(s.secret), "{live}");
    let mark = &live["body"]["content"][0]["content"][0]["marks"][0]["attrs"]["doc"];
    assert_eq!(linked(&mark["value"]), json!(s.secret), "{live}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_hidden_link_publishes_as_its_twin_without_one(pool: PgPool) {
    let s = site(&pool).await;
    let with = json!({"title": "T", "secret": s.secret, "body": links_to(&s.secret)});
    let without = json!({"title": "T"});
    let mut answers = vec![];
    for body in [with, without] {
        let post = id_of(&ok(&s.admin, "POST", "/api/posts", Some(body)).await);
        let one = format!("/api/posts/{post}");
        let mut read = settled(ok(&s.editor, "GET", &format!("{one}?draft=true"), None).await);
        let res = call(&s.editor, "POST", &format!("{one}/publish"), None).await;
        let mut answer = settled(res.json);
        // Nothing in the answer the editor's own read of the draft didn't already show.
        assert_eq!(
            answer.as_object_mut().unwrap().remove("status"),
            Some(json!("published"))
        );
        read.as_object_mut().unwrap().remove("status");
        assert_eq!(answer, read);
        answers.push((res.status, answer.get("code").cloned()));
    }
    assert_eq!(answers[0], answers[1]);
    assert_eq!(answers[0].0, 200);
}

/// What's live links only to what's live, whoever publishes: a hidden link to a secret
/// that was never published is refused exactly as a link to nothing at all.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_hidden_link_to_nothing_live_is_refused_as_a_missing_one(pool: PgPool) {
    let s = site(&pool).await;
    let unpublished =
        id_of(&ok(&s.admin, "POST", "/api/secrets", Some(json!({"name": "D"}))).await);
    let missing = uuid::Uuid::now_v7().to_string();
    let mut answers = vec![];
    for id in [unpublished, missing] {
        let post = id_of(&ok(&s.admin, "POST", "/api/posts", Some(json!({"title": "T"}))).await);
        // Stored as an admin's save would store it, the missing one included.
        sqlx::query("UPDATE documents SET draft = draft || jsonb_build_object('secret', $1::text) WHERE id = $2")
            .bind(&id)
            .bind(post.parse::<uuid::Uuid>().unwrap())
            .execute(&pool)
            .await
            .unwrap();
        let res = call(
            &s.editor,
            "POST",
            &format!("/api/posts/{post}/publish"),
            None,
        )
        .await;
        assert_problem(&res, 422);
        answers.push((res.json["code"].clone(), res.json["errors"].clone()));
    }
    assert_eq!(answers[0], answers[1]);
    assert_eq!(answers[0].1[0]["path"], "secret", "{:?}", answers[0]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn links_the_publisher_adds_are_checked_as_ever(pool: PgPool) {
    let s = site(&pool).await;
    let post = id_of(&ok(&s.admin, "POST", "/api/posts", Some(json!({"title": "T"}))).await);
    let one = format!("/api/posts/{post}");
    // A link to something they can't read is refused when they add it, as a missing one is.
    let res = call(&s.editor, "PATCH", &one, Some(json!({"secret": s.secret}))).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "secret", "{}", res.json);
    // One they may add to a draft, to a draft they can read, still can't go live unpublished.
    let draft = id_of(&ok(&s.editor, "POST", "/api/open", Some(json!({"name": "O"}))).await);
    ok(&s.editor, "PATCH", &one, Some(json!({"open": draft}))).await;
    let res = call(&s.editor, "POST", &format!("{one}/publish"), None).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "open", "{}", res.json);
    // Next to a hidden link, it's refused just the same, and only it is named.
    ok(&s.admin, "PATCH", &one, Some(json!({"secret": s.secret}))).await;
    let res = call(&s.editor, "POST", &format!("{one}/publish"), None).await;
    assert_problem(&res, 422);
    assert_eq!(
        res.json["errors"],
        json!([{"path": "open", "message": res.json["errors"][0]["message"]}]),
        "{}",
        res.json
    );
    assert!(call(&s.admin, "GET", &one, None).await.status == 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_editor_publishes_a_global_holding_a_link_they_cant_read(pool: PgPool) {
    let s = site(&pool).await;
    let body = json!({"title": "T", "secret": s.secret, "body": links_to(&s.secret)});
    ok(&s.admin, "PATCH", "/api/globals/site", Some(body)).await;
    ok(
        &s.editor,
        "PATCH",
        "/api/globals/site",
        Some(json!({"title": "Typo fixed"})),
    )
    .await;
    let res = call(&s.editor, "POST", "/api/globals/site/publish", None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let live = ok(&s.admin, "GET", "/api/globals/site", None).await;
    assert_eq!(live["title"], "Typo fixed", "{live}");
    assert_eq!(linked(&live["secret"]), json!(s.secret), "{live}");

    // A link they add to it is still checked.
    let draft = id_of(&ok(&s.editor, "POST", "/api/open", Some(json!({"name": "O"}))).await);
    let body = json!({"open": draft});
    ok(&s.editor, "PATCH", "/api/globals/site", Some(body)).await;
    let res = call(&s.editor, "POST", "/api/globals/site/publish", None).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "open", "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_batch_publishes_a_draft_holding_a_link_they_cant_read(pool: PgPool) {
    let s = site(&pool).await;
    let body = json!({"title": "T", "secret": s.secret, "body": links_to(&s.secret)});
    let hidden = id_of(&ok(&s.admin, "POST", "/api/posts", Some(body)).await);
    let plain = id_of(&ok(&s.admin, "POST", "/api/posts", Some(json!({"title": "P"}))).await);
    let entries: Vec<Value> = [&hidden, &plain]
        .iter()
        .map(|id| json!({"collection": "posts", "id": id}))
        .collect();
    let res = call(
        &s.editor,
        "POST",
        "/api/publish-batch",
        Some(json!({ "documents": entries })),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let live = ok(&s.admin, "GET", &format!("/api/posts/{hidden}"), None).await;
    assert_eq!(linked(&live["secret"]), json!(s.secret), "{live}");
}
