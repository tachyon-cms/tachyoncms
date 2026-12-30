//! Publishing judges links the way a save does: a link the publisher can't read, already in
//! the draft and so not theirs, doesn't stop the publish, and a draft holding one answers
//! exactly as its twin without it. Links the publisher could have added are checked as
//! ever (#329).

mod common;

use axum::Router;
use common::{Res, add_user, admin_app, assert_problem, send, signed_in, with_key};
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

/// A rich text value linking to the guarded `id`.
fn links_to(id: &str) -> Value {
    json!({"type": "doc", "content": [{"type": "paragraph", "content": [
        {"type": "text", "text": "see", "marks": [
            {"type": "link", "attrs": {"doc": {"relationTo": "admin_only", "value": id}}}
        ]}
    ]}]})
}

/// The fields of a post or of the `site` global, linking to `admin_only` (which only an admin
/// may read) and to `open` (which anyone may), in a relationship and in rich text; to
/// admin_only in an array row, in a block and through `filterOptions`; to `tagged` and to
/// `owned`.
fn fields() -> Value {
    let guarded = json!({"name": "guarded", "type": "relationship", "relationTo": "admin_only"});
    json!([
        {"name": "title", "type": "text"},
        guarded,
        {"name": "open", "type": "relationship", "relationTo": "open"},
        {"name": "body", "type": "richText", "relationTo": ["admin_only", "open"]},
        {"name": "rows", "type": "array", "fields": [guarded]},
        {"name": "layout", "type": "blocks", "blocks": [{"slug": "aside", "fields": [guarded]}]},
        {"name": "picky", "type": "relationship", "relationTo": "admin_only",
         "filterOptions": {"name": {"equals": "S"}}},
        {"name": "t", "type": "relationship", "relationTo": "tagged"},
        {"name": "own", "type": "relationship", "relationTo": "owned"}
    ])
}

struct Site {
    admin: Router,
    editor: Router,
    editor_id: String,
    /// A published guarded the editor can't read; `admin_only` has drafts.
    guarded: String,
}

async fn site(pool: &PgPool) -> Site {
    let admin = admin_app(pool.clone()).await;
    for schema in [
        json!({"slug": "admin_only", "versions": {"drafts": true},
               "access": {"read": {"role": "admin"}},
               "fields": [{"name": "name", "type": "text"}]}),
        json!({"slug": "open", "versions": {"drafts": true},
               "fields": [{"name": "name", "type": "text"}]}),
        json!({"slug": "tagged", "versions": {"drafts": true},
               "access": {"read": {"name": {"equals": "visible"}}},
               "fields": [{"name": "name", "type": "text"}]}),
        json!({"slug": "owned", "versions": {"drafts": true},
               "access": {"readDrafts": {"owner": "$user.id"}},
               "fields": [{"name": "owner", "type": "relationship", "relationTo": "users"}]}),
        json!({"slug": "posts", "versions": {"drafts": true}, "fields": fields()}),
        json!({"slug": "site", "kind": "global", "versions": {"drafts": true},
               "fields": fields()}),
    ] {
        ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    }
    let guarded = id_of(
        &ok(
            &admin,
            "POST",
            "/api/admin_only",
            Some(json!({"name": "S"})),
        )
        .await,
    );
    ok(
        &admin,
        "POST",
        &format!("/api/admin_only/{guarded}/publish"),
        None,
    )
    .await;
    let editor_id = add_user(pool, "editor@example.com", "editor").await;
    let editor = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "editor@example.com",
    )
    .await;
    Site {
        admin,
        editor,
        editor_id: editor_id.to_string(),
        guarded,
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
    let body = json!({"title": "T", "guarded": s.guarded, "body": links_to(&s.guarded)});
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
    assert_eq!(linked(&live["guarded"]), json!(s.guarded), "{live}");
    let mark = &live["body"]["content"][0]["content"][0]["marks"][0]["attrs"]["doc"];
    assert_eq!(linked(&mark["value"]), json!(s.guarded), "{live}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_hidden_link_publishes_as_its_twin_without_one(pool: PgPool) {
    let s = site(&pool).await;
    let with = json!({"title": "T", "guarded": s.guarded, "body": links_to(&s.guarded)});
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
        answers.push((res.status, answer));
    }
    // The same answer in full, but for the link itself, which the editor's read shows.
    let without = answers[1].1.clone();
    let with = answers[0].1.as_object_mut().unwrap();
    assert_eq!(with.remove("guarded"), Some(json!(s.guarded)));
    assert!(with.remove("body").is_some());
    assert_eq!(Value::Object(with.clone()), without);
    assert_eq!(answers[0].0, answers[1].0);
    assert_eq!(answers[0].0, 200);
}

/// What's live links only to what's live, whoever publishes: a hidden link to a guarded
/// that was never published is refused exactly as a link to nothing at all.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_hidden_link_to_nothing_live_is_refused_as_a_missing_one(pool: PgPool) {
    let s = site(&pool).await;
    let unpublished = id_of(
        &ok(
            &s.admin,
            "POST",
            "/api/admin_only",
            Some(json!({"name": "D"})),
        )
        .await,
    );
    let missing = uuid::Uuid::now_v7().to_string();
    let mut answers = vec![];
    for id in [unpublished, missing] {
        let post = stored_with_guarded(&s, &pool, &id).await;
        let res = publish(&s.editor, &post).await;
        assert_problem(&res, 422);
        answers.push((res.json["code"].clone(), res.json["errors"].clone()));
    }
    assert_eq!(answers[0], answers[1]);
    assert_eq!(answers[0].1[0]["path"], "guarded", "{:?}", answers[0]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn links_the_publisher_adds_are_checked_as_ever(pool: PgPool) {
    let s = site(&pool).await;
    let post = id_of(&ok(&s.admin, "POST", "/api/posts", Some(json!({"title": "T"}))).await);
    let one = format!("/api/posts/{post}");
    // A link to something they can't read is refused when they add it, as a missing one is.
    let res = call(
        &s.editor,
        "PATCH",
        &one,
        Some(json!({"guarded": s.guarded})),
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "guarded", "{}", res.json);
    // One they may add to a draft, to a draft they can read, still can't go live unpublished.
    let draft = id_of(&ok(&s.editor, "POST", "/api/open", Some(json!({"name": "O"}))).await);
    ok(&s.editor, "PATCH", &one, Some(json!({"open": draft}))).await;
    let res = call(&s.editor, "POST", &format!("{one}/publish"), None).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "open", "{}", res.json);
    // Next to a hidden link, it's refused just the same, and only it is named.
    ok(&s.admin, "PATCH", &one, Some(json!({"guarded": s.guarded}))).await;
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
    let body = json!({"title": "T", "guarded": s.guarded, "body": links_to(&s.guarded)});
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
    assert_eq!(linked(&live["guarded"]), json!(s.guarded), "{live}");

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
    let body = json!({"title": "T", "guarded": s.guarded, "body": links_to(&s.guarded)});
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
    assert_eq!(linked(&live["guarded"]), json!(s.guarded), "{live}");
}

async fn publish(app: &Router, id: &str) -> Res {
    call(app, "POST", &format!("/api/posts/{id}/publish"), None).await
}

/// A new post's draft, stored with `guarded` set to `id` as an admin's save could have
/// stored it before the target was trashed, or never existed.
async fn stored_with_guarded(s: &Site, pool: &PgPool, id: &str) -> String {
    let post = id_of(&ok(&s.admin, "POST", "/api/posts", Some(json!({"title": "T"}))).await);
    sqlx::query(
        "UPDATE documents SET draft = draft || jsonb_build_object('guarded', $1::text)
         WHERE id = $2",
    )
    .bind(id)
    .bind(post.parse::<uuid::Uuid>().unwrap())
    .execute(pool)
    .await
    .unwrap();
    post
}

/// A key is no more permissive than its owner: the links it can read are its owner's,
/// whatever its scopes (Ruling T1-2). A target whose draft the editor may read but whose
/// published copy they can't is refused alike, by session and by a publish key.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_publish_key_judges_links_as_its_owner_does(pool: PgPool) {
    let s = site(&pool).await;
    let t = id_of(
        &ok(
            &s.admin,
            "POST",
            "/api/tagged",
            Some(json!({"name": "hidden"})),
        )
        .await,
    );
    ok(&s.admin, "POST", &format!("/api/tagged/{t}/publish"), None).await;
    let body = json!({"name": "visible"});
    ok(&s.admin, "PATCH", &format!("/api/tagged/{t}"), Some(body)).await;
    let made = ok(
        &s.editor,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "k", "scopes": ["posts:publish"]})),
    )
    .await;
    let key = with_key(
        tachyon_api::router(pool.clone()).await.unwrap(),
        made["key"].as_str().unwrap(),
    );
    let mut answers = vec![];
    for app in [&s.editor, &key] {
        let post = id_of(&ok(&s.admin, "POST", "/api/posts", Some(json!({"t": t}))).await);
        let res = publish(app, &post).await;
        let errors = res.json["errors"].clone();
        answers.push((res.status, res.json["code"].clone(), errors));
    }
    assert_eq!(answers[0], answers[1]);
    assert_eq!(answers[0].0, 422);
    assert_eq!(answers[0].2[0]["path"], "t", "{:?}", answers[0]);
}

/// A kept hidden link isn't judged by its field's `filterOptions` on publish, as a save
/// doesn't judge it: whether it matches would tell the publisher something about a
/// document they can't read. Whoever can read it is still held to them.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_hidden_link_skips_filter_options(pool: PgPool) {
    let s = site(&pool).await;
    let body = json!({"picky": s.guarded});
    let post = id_of(&ok(&s.admin, "POST", "/api/posts", Some(body)).await);
    // Live, and no longer matched.
    let guarded = format!("/api/admin_only/{}", s.guarded);
    ok(&s.admin, "PATCH", &guarded, Some(json!({"name": "R"}))).await;
    ok(&s.admin, "POST", &format!("{guarded}/publish"), None).await;
    let res = publish(&s.editor, &post).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = publish(&s.admin, &post).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "picky", "{}", res.json);
}

/// Hidden links in an array row and in a block publish as they do at the top level.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn hidden_links_in_rows_and_blocks_publish(pool: PgPool) {
    let s = site(&pool).await;
    let body = json!({"rows": [{"guarded": s.guarded}],
                      "layout": [{"blockType": "aside", "guarded": s.guarded}]});
    let post = id_of(&ok(&s.admin, "POST", "/api/posts", Some(body)).await);
    let res = publish(&s.editor, &post).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let live = ok(&s.admin, "GET", &format!("/api/posts/{post}"), None).await;
    assert_eq!(
        linked(&live["rows"][0]["guarded"]),
        json!(s.guarded),
        "{live}"
    );
    assert_eq!(
        linked(&live["layout"][0]["guarded"]),
        json!(s.guarded),
        "{live}"
    );
}

/// A hidden target that's live but in the trash is refused as a missing one is.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_hidden_link_to_the_trash_is_refused_as_a_missing_one(pool: PgPool) {
    let s = site(&pool).await;
    let trashed = id_of(
        &ok(
            &s.admin,
            "POST",
            "/api/admin_only",
            Some(json!({"name": "S"})),
        )
        .await,
    );
    let one = format!("/api/admin_only/{trashed}");
    ok(&s.admin, "POST", &format!("{one}/publish"), None).await;
    let in_trash = stored_with_guarded(&s, &pool, &trashed).await;
    let res = call(&s.admin, "DELETE", &one, None).await;
    assert!(res.status.is_success(), "{}", res.json);
    let missing = stored_with_guarded(&s, &pool, &uuid::Uuid::now_v7().to_string()).await;
    let mut answers = vec![];
    for post in [in_trash, missing] {
        let res = publish(&s.editor, &post).await;
        assert_problem(&res, 422);
        answers.push((res.json["code"].clone(), res.json["errors"].clone()));
    }
    assert_eq!(answers[0], answers[1]);
    assert_eq!(answers[0].1[0]["path"], "guarded", "{:?}", answers[0]);
}

/// On a target whose drafts each reader reads only their own: the editor's own
/// unpublished draft is theirs to check, and someone else's isn't live, so both are
/// refused alike; someone else's, once published, goes live.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_own_only_draft_rule_on_the_target(pool: PgPool) {
    let s = site(&pool).await;
    let body = json!({"owner": s.editor_id});
    let mine = id_of(&ok(&s.editor, "POST", "/api/owned", Some(body)).await);
    let theirs = id_of(&ok(&s.admin, "POST", "/api/owned", Some(json!({}))).await);
    let mut answers = vec![];
    for target in [&mine, &theirs] {
        let body = json!({"own": target});
        let post = id_of(&ok(&s.admin, "POST", "/api/posts", Some(body)).await);
        let res = publish(&s.editor, &post).await;
        assert_problem(&res, 422);
        answers.push((res.json["code"].clone(), res.json["errors"].clone()));
    }
    assert_eq!(answers[0], answers[1]);
    assert_eq!(answers[0].1[0]["path"], "own", "{:?}", answers[0]);
    ok(
        &s.admin,
        "POST",
        &format!("/api/owned/{theirs}/publish"),
        None,
    )
    .await;
    let body = json!({"own": theirs});
    let post = id_of(&ok(&s.admin, "POST", "/api/posts", Some(body)).await);
    let res = publish(&s.editor, &post).await;
    assert_eq!(res.status, 200, "{}", res.json);
}

/// A link in a field the caller can't see is kept as it is by every write that writes a
/// whole copy (publish, batch publish, version restore, trash restore), whatever it points
/// at: a draft that isn't live, a document that no longer matches `filterOptions`, or one in
/// a collection the key can't read. Judging it would tell the caller what the field holds,
/// so twins differing only there answer alike.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_link_in_a_field_the_caller_cant_see_is_kept_by_whole_copy_writes(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let hidden = json!({"read": false});
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(
            json!({"slug": "notes", "versions": {"drafts": true}, "fields": [
                {"name": "kind", "type": "text"}
            ]}),
        ),
    )
    .await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(
            json!({"slug": "memos", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "hp", "type": "relationship", "relationTo": "notes", "access": hidden},
                {"name": "hf", "type": "relationship", "relationTo": "notes", "access": hidden,
                 "filterOptions": {"kind": {"equals": "post"}}}
            ]}),
        ),
    )
    .await;
    let note = async |kind: &str, live: bool| {
        let n = id_of(&ok(&admin, "POST", "/api/notes", Some(json!({"kind": kind}))).await);
        if live {
            ok(&admin, "POST", &format!("/api/notes/{n}/publish"), None).await;
        }
        n
    };
    let (live, draft_only, turns) = (
        note("post", true).await,
        note("post", false).await,
        note("post", true).await,
    );
    add_user(&pool, "editor@example.com", "editor").await;
    let editor = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "editor@example.com",
    )
    .await;
    let made = ok(
        &editor,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "k", "scopes": ["memos:write", "memos:publish"]})),
    )
    .await;
    let key = with_key(
        tachyon_api::router(pool.clone()).await.unwrap(),
        made["key"].as_str().unwrap(),
    );
    let twins = [
        json!({}),
        json!({"hp": live}),
        json!({"hp": draft_only}),
        json!({"hf": turns}),
    ];
    for (who, app) in [("editor", &editor), ("key", &key)] {
        let mut made = Vec::new();
        for set in &twins {
            let m = id_of(&ok(&admin, "POST", "/api/memos", Some(json!({"title": "M"}))).await);
            ok(
                &admin,
                "PATCH",
                &format!("/api/memos/{m}"),
                Some(set.clone()),
            )
            .await;
            ok(
                &admin,
                "PATCH",
                &format!("/api/memos/{m}"),
                Some(json!({"title": "N"})),
            )
            .await;
            made.push(m);
        }
        // `turns` stops matching `hf`'s `filterOptions` once it was linked.
        ok(
            &admin,
            "PATCH",
            &format!("/api/notes/{turns}"),
            Some(json!({"kind": "page"})),
        )
        .await;
        ok(&admin, "POST", &format!("/api/notes/{turns}/publish"), None).await;
        let mut answers = Vec::new();
        for (m, set) in made.iter().zip(&twins) {
            let one = format!("/api/memos/{m}");
            let versions = ok(&admin, "GET", &format!("{one}/versions"), None).await;
            let first = versions["docs"].as_array().unwrap().last().unwrap()["id"].clone();
            let steps = [
                call(app, "POST", &format!("{one}/publish"), None).await,
                call(
                    app,
                    "POST",
                    "/api/publish-batch",
                    Some(json!({"documents": [{"collection": "memos", "id": m}]})),
                )
                .await,
                call(
                    app,
                    "POST",
                    &format!("{one}/versions/{}/restore", first.as_str().unwrap()),
                    None,
                )
                .await,
                call(app, "DELETE", &one, None).await,
                call(app, "POST", &format!("/api/memos/trash/{m}/restore"), None).await,
            ];
            let statuses: Vec<u16> = steps.iter().map(|r| r.status.as_u16()).collect();
            assert!(
                statuses.iter().all(|s| *s < 300),
                "{who}: {set}: {statuses:?} {}",
                steps
                    .iter()
                    .map(|r| r.json.to_string())
                    .collect::<Vec<_>>()
                    .join(" | ")
            );
            // Kept as it was, in the draft and in what went live.
            for q in ["?draft=true&depth=0", "?depth=0"] {
                let doc = ok(&admin, "GET", &format!("{one}{q}"), None).await;
                for (k, v) in set.as_object().unwrap() {
                    assert_eq!(&doc[k], v, "{who}: {set}: {k}{q}");
                }
            }
            answers.push(statuses);
        }
        assert!(
            answers.windows(2).all(|w| w[0] == w[1]),
            "{who}: {answers:?}"
        );
        ok(
            &admin,
            "PATCH",
            &format!("/api/notes/{turns}"),
            Some(json!({"kind": "post"})),
        )
        .await;
        ok(&admin, "POST", &format!("/api/notes/{turns}/publish"), None).await;
    }
}

/// `notes` (drafts, a `kind`) and `memos` linking to them: `hb`, which an Editor can
/// neither read nor write; `wf` and `wp`, which they write but can't read; `vf`, which
/// they read; and `meta.mb`, in a group they read and write, which they can neither read
/// nor write. `hb`, `wf`, `vf` and `meta.mb` only take a note of kind `post`. With the
/// Editor's session and a key of theirs that reads notes, drafts too.
async fn memos(pool: &PgPool) -> (Router, Router, Router) {
    let admin = admin_app(pool.clone()).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(
            json!({"slug": "notes", "versions": {"drafts": true}, "fields": [
                {"name": "kind", "type": "text"}
            ]}),
        ),
    )
    .await;
    let post = json!({"kind": {"equals": "post"}});
    let (blind, wo) = (
        json!({"read": false}),
        json!({"read": false, "update": true}),
    );
    let link = |name: &str, access: &Value, filter: bool| {
        let mut f = json!({"name": name, "type": "relationship", "relationTo": "notes"});
        if !access.is_null() {
            f["access"] = access.clone();
        }
        if filter {
            f["filterOptions"] = post.clone();
        }
        f
    };
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(
            json!({"slug": "memos", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                link("hb", &blind, true),
                link("wf", &wo, true),
                link("wp", &wo, false),
                link("vf", &Value::Null, true),
                {"name": "meta", "type": "group", "fields": [
                    {"name": "topic", "type": "text"},
                    link("mb", &blind, true)
                ]}
            ]}),
        ),
    )
    .await;
    add_user(pool, "editor@example.com", "editor").await;
    let editor = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "editor@example.com",
    )
    .await;
    let made = ok(
        &editor,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "k", "scopes": ["memos:write", "memos:publish", "notes:read:drafts"]})),
    )
    .await;
    let key = with_key(
        tachyon_api::router(pool.clone()).await.unwrap(),
        made["key"].as_str().unwrap(),
    );
    (admin, editor, key)
}

/// A note of `kind`, published when `live`.
async fn note(admin: &Router, kind: &str, live: bool) -> String {
    let n = id_of(&ok(admin, "POST", "/api/notes", Some(json!({"kind": kind}))).await);
    if live {
        ok(admin, "POST", &format!("/api/notes/{n}/publish"), None).await;
    }
    n
}

/// A link the caller adds to a field they write but can't read is judged when it goes
/// live, as one in a field they read is: a draft never published, or a note whose draft
/// matches `filterOptions` but whose live copy doesn't, is refused, by a publish and a
/// batch publish alike. Only the field they read is named.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_link_added_to_a_write_only_field_is_judged_on_publish(pool: PgPool) {
    let (admin, editor, key) = memos(&pool).await;
    // Live as a page; its draft says post, which a draft save judges by.
    let turned = note(&admin, "page", true).await;
    ok(
        &admin,
        "PATCH",
        &format!("/api/notes/{turned}"),
        Some(json!({"kind": "post"})),
    )
    .await;
    let unpublished = note(&admin, "post", false).await;
    for (who, app) in [("editor", &editor), ("key", &key)] {
        for (field, target) in [("wf", &turned), ("wp", &unpublished), ("vf", &turned)] {
            let m = id_of(&ok(app, "POST", "/api/memos", Some(json!({"title": "M"}))).await);
            let one = format!("/api/memos/{m}");
            ok(app, "PATCH", &one, Some(json!({ field: target }))).await;
            let single = call(app, "POST", &format!("{one}/publish"), None).await;
            let entry = json!({"documents": [{"collection": "memos", "id": m}]});
            let batch = call(app, "POST", "/api/publish-batch", Some(entry)).await;
            for (how, res) in [("publish", &single), ("batch", &batch)] {
                assert_problem(res, 422);
                let named = res.json.to_string().contains(&format!("{field}\""));
                assert_eq!(named, field == "vf", "{who}: {field}: {how}: {}", res.json);
            }
            let live = call(&admin, "GET", &format!("{one}?depth=0"), None).await;
            assert_problem(&live, 404);
        }
    }
}

/// A link the caller set at create, in a field they create but can neither read nor
/// update, is theirs: publishing judges it in full, so a draft that isn't live, or a
/// target that no longer matches `filterOptions`, holds the publish back.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_link_set_at_create_in_a_create_only_field_is_judged_on_publish(pool: PgPool) {
    let (admin, editor, _) = memos(&pool).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(
            json!({"slug": "jots", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "cf", "type": "relationship", "relationTo": "notes",
                 "access": {"read": false, "create": true, "update": false},
                 "filterOptions": {"kind": {"equals": "post"}}}
            ]}),
        ),
    )
    .await;
    // Live as a page; its draft says post, which the create judges by.
    let turned = note(&admin, "page", true).await;
    let post = Some(json!({"kind": "post"}));
    ok(&admin, "PATCH", &format!("/api/notes/{turned}"), post).await;
    let unpublished = note(&admin, "post", false).await;
    for target in [&turned, &unpublished] {
        let body = json!({"title": "J", "cf": target});
        let j = id_of(&ok(&editor, "POST", "/api/jots", Some(body)).await);
        let one = format!("/api/jots/{j}");
        let single = call(&editor, "POST", &format!("{one}/publish"), None).await;
        let entry = json!({"documents": [{"collection": "jots", "id": j}]});
        let batch = call(&editor, "POST", "/api/publish-batch", Some(entry)).await;
        for (how, res) in [("publish", &single), ("batch", &batch)] {
            assert_problem(res, 422);
            assert!(
                // Only the errors: a request id can end in `cf` too.
                !res.json["errors"].to_string().contains("cf\""),
                "{how}: {}",
                res.json
            );
        }
        let live = call(&admin, "GET", &format!("{one}?depth=0"), None).await;
        assert_problem(&live, 404);
    }
}

/// A guess at a link in a field the caller writes but can't read gets one answer, whether
/// the field holds that link, another, or none: each is judged in full, the one stored
/// too, so a target that no longer matches `filterOptions` is refused every time.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_guess_at_a_write_only_link_gets_one_answer(pool: PgPool) {
    let (admin, editor, key) = memos(&pool).await;
    let (guess, other) = (
        note(&admin, "post", true).await,
        note(&admin, "post", true).await,
    );
    for (who, app) in [("editor", &editor), ("key", &key)] {
        let mut memos = Vec::new();
        for held in [json!(guess), json!(other), Value::Null] {
            let body = json!({"title": "M", "wf": held});
            memos.push(id_of(&ok(&admin, "POST", "/api/memos", Some(body)).await));
        }
        // The guess stops matching `wf`'s filter once it's held.
        let page = Some(json!({"kind": "page"}));
        ok(&admin, "PATCH", &format!("/api/notes/{guess}"), page).await;
        ok(&admin, "POST", &format!("/api/notes/{guess}/publish"), None).await;
        let mut answers = Vec::new();
        for m in &memos {
            let res = call(
                app,
                "PATCH",
                &format!("/api/memos/{m}"),
                Some(json!({"wf": guess})),
            )
            .await;
            let mut body = res.json.clone();
            body.as_object_mut().map(|o| o.remove("requestId"));
            answers.push((res.status.as_u16(), body));
        }
        assert_eq!(answers[0].0, 422, "{who}: {:?}", answers[0]);
        for a in &answers[1..] {
            assert_eq!(a, &answers[0], "{who}: a guess answered apart");
        }
        let post = Some(json!({"kind": "post"}));
        ok(&admin, "PATCH", &format!("/api/notes/{guess}"), post).await;
        ok(&admin, "POST", &format!("/api/notes/{guess}/publish"), None).await;
    }
}

/// An update that sends a group the caller reads keeps a link already in a subfield of it
/// they can neither read nor write, though its target no longer matches `filterOptions`:
/// judging it would tell them what the subfield holds. Its twin without the link answers
/// alike.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_update_keeps_a_link_in_a_subfield_the_caller_cant_see(pool: PgPool) {
    let (admin, editor, key) = memos(&pool).await;
    let turned = note(&admin, "post", true).await;
    for (who, app) in [("editor", &editor), ("key", &key)] {
        let mut twins = Vec::new();
        for meta in [json!({"topic": "t", "mb": turned}), json!({"topic": "t"})] {
            let body = json!({"title": "M", "meta": meta});
            twins.push(id_of(&ok(&admin, "POST", "/api/memos", Some(body)).await));
        }
        let page = Some(json!({"kind": "page"}));
        ok(&admin, "PATCH", &format!("/api/notes/{turned}"), page).await;
        ok(
            &admin,
            "POST",
            &format!("/api/notes/{turned}/publish"),
            None,
        )
        .await;
        let mut answers = Vec::new();
        for m in &twins {
            let one = format!("/api/memos/{m}");
            let res = call(app, "PATCH", &one, Some(json!({"meta": {"topic": "u"}}))).await;
            answers.push(res.status.as_u16());
            assert_eq!(res.status, 200, "{who}: {}", res.json);
        }
        let kept = ok(
            &admin,
            "GET",
            &format!("/api/memos/{}?draft=true&depth=0", twins[0]),
            None,
        )
        .await;
        assert_eq!(kept["meta"]["mb"], json!(turned), "{who}: {kept}");
        let post = Some(json!({"kind": "post"}));
        ok(&admin, "PATCH", &format!("/api/notes/{turned}"), post).await;
        ok(
            &admin,
            "POST",
            &format!("/api/notes/{turned}/publish"),
            None,
        )
        .await;
    }
}

/// What an update keeps is read under its lock: a hidden link changed after the update
/// read the document, to one that then stops matching `filterOptions`, is kept as the
/// locked copy holds it, not judged because the earlier read didn't hold it.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_hidden_link_changed_before_the_lock_is_kept(pool: PgPool) {
    let (admin, editor, _) = memos(&pool).await;
    let (first, second) = (
        note(&admin, "post", true).await,
        note(&admin, "post", true).await,
    );
    let body = json!({"title": "M", "meta": {"topic": "t", "mb": first}});
    let m = id_of(&ok(&admin, "POST", "/api/memos", Some(body)).await);
    let one = format!("/api/memos/{m}");
    let pause = tachyon_api::pause_next_update(m.parse().unwrap());
    let editing = tokio::spawn({
        let (editor, one) = (editor.clone(), one.clone());
        async move {
            call(
                &editor,
                "PATCH",
                &one,
                Some(json!({"meta": {"topic": "u"}})),
            )
            .await
        }
    });
    pause.reached().await;
    let body = json!({"meta": {"topic": "t", "mb": second}});
    ok(&admin, "PATCH", &one, Some(body)).await;
    let page = Some(json!({"kind": "page"}));
    ok(&admin, "PATCH", &format!("/api/notes/{second}"), page).await;
    ok(
        &admin,
        "POST",
        &format!("/api/notes/{second}/publish"),
        None,
    )
    .await;
    pause.resume();
    let res = editing.await.unwrap();
    assert_eq!(res.status, 200, "{}", res.json);
    let kept = ok(&admin, "GET", &format!("{one}?draft=true&depth=0"), None).await;
    assert_eq!(kept["meta"]["mb"], json!(second), "{kept}");
}
