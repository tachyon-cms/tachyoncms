//! `POST /api/publish-batch`: drafts published together or not at all, so drafts that link
//! each other can go live.
#![allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]

mod common;

use std::time::Duration;

use axum::Router;
use axum::http::Request;
use common::{
    Res, add_user, admin_app, app_as, assert_problem, send, send_with, signed_in, with_key,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_db::documents::MISSING_LINK;
use uuid::Uuid;

async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Res {
    send(app, method, uri, body.map(|b| b.to_string()).as_deref()).await
}

async fn ok(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Value {
    let res = call(app, method, uri, body).await;
    assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    res.json
}

/// `posts` with drafts: a unique `code`, a `state`, two links to posts, `many` links,
/// `live` (only to a live post) and `hid`, a link only Admins read.
async fn blog(pool: &PgPool) -> Router {
    let admin = admin_app(pool.clone()).await;
    let posts = |name: &str| json!({"name": name, "type": "relationship", "relationTo": "posts"});
    let mut live = posts("live");
    live["filterOptions"] = json!({"state": {"equals": "live"}});
    let mut many = posts("many");
    many["hasMany"] = json!(true);
    let mut hid = posts("hid");
    hid["access"] = json!({"read": {"role": "admin"}});
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(
            json!({"slug": "posts", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "code", "type": "text", "unique": true},
                {"name": "state", "type": "text"},
                posts("next"), posts("also"), many, live, hid
            ]}),
        ),
    )
    .await;
    admin
}

/// A new draft of a post, and its ID.
async fn draft(admin: &Router, data: Value) -> String {
    ok(admin, "POST", "/api/posts", Some(data)).await["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

async fn edit(admin: &Router, id: &str, data: Value) -> Value {
    ok(admin, "PATCH", &format!("/api/posts/{id}"), Some(data)).await
}

fn entry(id: &str) -> Value {
    json!({"collection": "posts", "id": id})
}

async fn batch(app: &Router, entries: Vec<Value>) -> Res {
    call(
        app,
        "POST",
        "/api/publish-batch",
        Some(json!({ "documents": entries })),
    )
    .await
}

/// The published copy of post `id`, if there is one.
async fn live(admin: &Router, id: &str) -> Option<Value> {
    let res = call(admin, "GET", &format!("/api/posts/{id}"), None).await;
    (res.status == 200).then_some(res.json)
}

async fn versions(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM versions")
        .fetch_one(pool)
        .await
        .unwrap()
}

fn errors(res: &Res) -> Vec<(String, String)> {
    res.json["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let s = |k: &str| e[k].as_str().unwrap().to_owned();
            (s("path"), s("message"))
        })
        .collect()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_pair_that_links_each_other_goes_live(pool: PgPool) {
    let admin = blog(&pool).await;
    let a = draft(&admin, json!({"title": "A"})).await;
    let b = draft(&admin, json!({"title": "B", "next": a})).await;
    edit(&admin, &a, json!({"next": b})).await;
    // Alone, neither can.
    let one = call(&admin, "POST", &format!("/api/posts/{a}/publish"), None).await;
    assert_problem(&one, 422);
    assert_eq!(one.json["code"], "missing-link");
    let res = batch(&admin, vec![entry(&b), entry(&a)]).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let docs = res.json["docs"].as_array().unwrap();
    let keys: Vec<_> = docs[0].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["id", "publishedAt", "updatedAt"]);
    assert_eq!(
        (docs[0]["id"].as_str(), docs[1]["id"].as_str()),
        (Some(&*b), Some(&*a))
    );
    // One transaction, one time.
    assert_eq!(docs[0]["publishedAt"], docs[1]["publishedAt"]);
    assert_eq!(docs[0]["updatedAt"], docs[0]["publishedAt"]);
    assert_eq!(live(&admin, &a).await.unwrap()["next"]["id"], b);
    assert_eq!(live(&admin, &b).await.unwrap()["next"]["id"], a);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_ring_of_three_goes_live(pool: PgPool) {
    let admin = blog(&pool).await;
    let a = draft(&admin, json!({})).await;
    let c = draft(&admin, json!({"next": a})).await;
    let b = draft(&admin, json!({"next": c})).await;
    edit(&admin, &a, json!({"next": b})).await;
    let res = batch(&admin, vec![entry(&a), entry(&b), entry(&c)]).await;
    assert_eq!(res.status, 200, "{}", res.json);
    for id in [&a, &b, &c] {
        assert!(live(&admin, id).await.is_some());
    }
}

/// A member linking a draft outside the batch is refused, and so is the whole batch.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_link_out_to_a_draft_refuses_the_batch(pool: PgPool) {
    let admin = blog(&pool).await;
    let outsider = draft(&admin, json!({})).await;
    let a = draft(&admin, json!({})).await;
    let b = draft(&admin, json!({"next": a, "also": outsider})).await;
    edit(&admin, &a, json!({"next": b})).await;
    let before = versions(&pool).await;
    let res = batch(&admin, vec![entry(&a), entry(&b)]).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["documents"], json!([1]));
    assert_eq!(res.json["code"], "missing-link");
    assert_eq!(
        errors(&res),
        [("documents.1.also".to_owned(), MISSING_LINK.to_owned())]
    );
    assert!(live(&admin, &a).await.is_none());
    assert!(live(&admin, &b).await.is_none());
    assert_eq!(versions(&pool).await, before, "no version is recorded");
}

/// Every entry refused for its links is named, and the merged list is capped once.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn every_entry_refused_for_its_links_is_named(pool: PgPool) {
    let admin = blog(&pool).await;
    let outsider = draft(&admin, json!({})).await;
    let fine = draft(&admin, json!({})).await;
    let a = draft(&admin, json!({"next": outsider})).await;
    let b = draft(&admin, json!({"also": outsider, "next": fine})).await;
    let res = batch(&admin, vec![entry(&a), entry(&fine), entry(&b)]).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["documents"], json!([0, 2]));
    assert_eq!(
        errors(&res),
        [
            ("documents.0.next".to_owned(), MISSING_LINK.to_owned()),
            ("documents.2.also".to_owned(), MISSING_LINK.to_owned()),
        ]
    );
    // Past the cap, the list is cut once, after every entry's errors are in: the first
    // fills it, yet the second is still named.
    let max = tachyon_core::validate::MAX_ERRORS;
    let full = draft(&admin, json!({"many": vec![&outsider; max]})).await;
    let more = draft(&admin, json!({"many": [outsider]})).await;
    let res = batch(&admin, vec![entry(&full), entry(&more)]).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["documents"], json!([0, 1]));
    assert_eq!(res.json["code"], "missing-link");
    let got = errors(&res);
    assert_eq!(got.len(), max + 1);
    assert_eq!(got[max - 1].0, format!("documents.0.many.{}", max - 1));
    assert_eq!(
        got[max],
        (String::new(), "and more errors, not listed".into())
    );
}

/// A link in a field the key can't read doesn't hold the batch back, even to a draft that
/// stays unpublished: refusing it would tell the key what the field holds. It goes live as
/// it is, as an update keeps what it can't see.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_hidden_link_doesnt_hold_the_batch_back(pool: PgPool) {
    let admin = blog(&pool).await;
    let key = publish_key(&pool).await;
    let outsider = draft(&admin, json!({})).await;
    let a = draft(&admin, json!({})).await;
    let b = draft(&admin, json!({"next": a, "hid": outsider})).await;
    edit(&admin, &a, json!({"next": b})).await;
    let res = batch(&key, vec![entry(&a), entry(&b)]).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(live(&admin, &b).await.unwrap()["hid"], json!(outsider));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stale_or_outside_entry_refuses_the_batch(pool: PgPool) {
    let admin = blog(&pool).await;
    let a = draft(&admin, json!({"title": "A"})).await;
    let b = draft(&admin, json!({"next": a})).await;
    let read = edit(&admin, &a, json!({"next": b})).await;
    edit(&admin, &a, json!({"title": "A2"})).await;
    let mut stale = entry(&a);
    stale["updatedAt"] = read["updatedAt"].clone();
    let res = batch(&admin, vec![entry(&b), stale]).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "stale");
    assert_eq!(res.json["documents"], json!([1]));
    assert!(live(&admin, &b).await.is_none());
    let mut outside = entry(&b);
    outside["onlyFields"] = json!(["title"]);
    let res = batch(&admin, vec![entry(&a), outside]).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "outside");
    assert_eq!(res.json["fields"], json!(["next"]));
    assert_eq!(res.json["documents"], json!([1]));
    assert!(live(&admin, &a).await.is_none());
}

/// `filterOptions` are judged against what the batch is about to make live.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn filter_options_are_judged_against_the_batch(pool: PgPool) {
    let admin = blog(&pool).await;
    let b = draft(&admin, json!({"state": "off"})).await;
    assert_eq!(batch(&admin, vec![entry(&b)]).await.status, 200);
    edit(&admin, &b, json!({"state": "live"})).await;
    let a = draft(&admin, json!({"live": b})).await;
    // Live, `b` is off: alone `a` is refused.
    let one = call(&admin, "POST", &format!("/api/posts/{a}/publish"), None).await;
    assert_problem(&one, 422);
    let res = batch(&admin, vec![entry(&a), entry(&b)]).await;
    assert_eq!(res.status, 200, "{}", res.json);
    // And the other way: a live `b` going off takes `a`'s link with it.
    edit(&admin, &b, json!({"state": "off"})).await;
    edit(&admin, &a, json!({"title": "again"})).await;
    let res = batch(&admin, vec![entry(&a), entry(&b)]).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["documents"], json!([0]));
    assert_eq!(live(&admin, &b).await.unwrap()["state"], "live");
}

/// Each entry is refused as a single publish refuses it, in the same order, and entries
/// are judged in list order.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn rights_are_judged_per_entry_in_route_order(pool: PgPool) {
    let admin = blog(&pool).await;
    let plain = json!({"slug": "plain", "fields": [{"name": "t", "type": "text"}]});
    ok(&admin, "POST", "/api/admin/collections", Some(plain)).await;
    let notes = json!({"slug": "notes", "versions": {"drafts": true},
        "access": {"read": {"state": {"equals": "open"}}},
        "fields": [{"name": "state", "type": "text"}]});
    ok(&admin, "POST", "/api/admin/collections", Some(notes)).await;
    let a = draft(&admin, json!({})).await;
    let key = publish_key(&pool).await;
    // A key's scope comes before the ID is read.
    let res = batch(
        &key,
        vec![entry(&a), json!({"collection": "notes", "id": "nope"})],
    )
    .await;
    assert_problem(&res, 403);
    assert_eq!(res.json["documents"], json!([1]));
    // The first entry refused, in list order.
    let missing = Uuid::now_v7().to_string();
    let res = batch(
        &key,
        vec![entry(&missing), json!({"collection": "notes", "id": a})],
    )
    .await;
    assert_problem(&res, 404);
    assert_eq!(res.json["documents"], json!([0]));
    // A bad ID, an unknown collection, and no drafts.
    for (e, status) in [
        (entry("nope"), 404),
        (json!({"collection": "nothing", "id": a}), 404),
        (json!({"collection": "plain", "id": a}), 400),
    ] {
        let res = batch(&admin, vec![entry(&a), e]).await;
        assert_problem(&res, status);
        assert_eq!(res.json["documents"], json!([1]), "{}", res.json);
    }
    // A draft the caller can't read is a missing one.
    let editor = app_as(&pool, "ed@example.com", "editor").await;
    let made = ok(&admin, "POST", "/api/notes", Some(json!({"state": "shut"}))).await;
    let shut = made["id"].as_str().unwrap();
    let res = |id: &str| batch(&editor, vec![json!({"collection": "notes", "id": id})]);
    let (hidden, gone) = (res(shut).await, res(&missing).await);
    assert_problem(&hidden, 404);
    let strip = |mut v: Value| {
        v.as_object_mut().unwrap().remove("requestId");
        v
    };
    assert_eq!(strip(hidden.json), strip(gone.json));
    // An unknown key in an entry is refused only after its rights.
    let viewer = app_as(&pool, "v@example.com", "viewer").await;
    let mut bogus = entry(&a);
    bogus["bogus"] = json!(1);
    assert_problem(&batch(&viewer, vec![bogus.clone()]).await, 403);
    let res = batch(&admin, vec![bogus]).await;
    assert_problem(&res, 400);
    assert_eq!(res.json["documents"], json!([0]));
    assert!(live(&admin, &a).await.is_none());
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

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_publish_key_publishes_a_batch(pool: PgPool) {
    let admin = blog(&pool).await;
    let key = publish_key(&pool).await;
    let a = draft(&admin, json!({})).await;
    let b = draft(&admin, json!({"next": a})).await;
    edit(&admin, &a, json!({"next": b})).await;
    let res = batch(&key, vec![entry(&a), entry(&b)]).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["docs"][1]["id"], b);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_malformed_batch_is_400_before_any_rights(pool: PgPool) {
    let admin = blog(&pool).await;
    let viewer = app_as(&pool, "v@example.com", "viewer").await;
    let a = draft(&admin, json!({})).await;
    let many: Vec<_> = (0..101)
        .map(|_| entry(&Uuid::now_v7().to_string()))
        .collect();
    let upper = entry(&a.to_uppercase());
    for body in [
        json!({"documents": []}),
        json!({"documents": many}),
        json!({"documents": [entry(&a), upper]}),
        json!({"documents": [{"collection": "posts"}]}),
        json!({"documents": [entry(&a)], "bogus": 1}),
        json!([entry(&a)]),
    ] {
        let res = call(&viewer, "POST", "/api/publish-batch", Some(body.clone())).await;
        assert_problem(&res, 400);
        assert_eq!(res.json["documents"], json!(null), "{body}");
    }
    let res = batch(&admin, vec![entry(&a), entry(&a.to_uppercase())]).await;
    assert_eq!(
        res.json["detail"],
        "documents.1: names the same document as documents.0"
    );
    let res = call(
        &admin,
        "POST",
        "/api/publish-batch?x=1",
        Some(json!({"documents": [entry(&a)]})),
    )
    .await;
    assert_problem(&res, 400);
    // `skipUnchanged` isn't taken, even as false.
    for skip in [true, false] {
        let mut e = entry(&a);
        e["skipUnchanged"] = json!(skip);
        let res = batch(&admin, vec![e]).await;
        assert_problem(&res, 400);
        assert_eq!(res.json["documents"], json!([0]));
    }
    // A repeated `collection` or `id`, or one that isn't a string, is the body's shape.
    for raw in [
        format!(
            r#"{{"documents": [{{"collection": "posts", "collection": "posts", "id": "{a}"}}]}}"#
        ),
        format!(r#"{{"documents": [{{"collection": "posts", "id": "{a}", "id": "{a}"}}]}}"#),
        r#"{"documents": [{"collection": "posts", "id": 7}]}"#.to_owned(),
    ] {
        let res = send(&viewer, "POST", "/api/publish-batch", Some(&raw)).await;
        assert_problem(&res, 400);
        assert_eq!(res.json["documents"], json!(null), "{raw}");
    }
    // Exactly 100 passes the shape check, on to each entry's own answer.
    let hundred: Vec<_> = (0..100)
        .map(|_| entry(&Uuid::now_v7().to_string()))
        .collect();
    let res = batch(&admin, hundred).await;
    assert_problem(&res, 404);
    assert_eq!(res.json["documents"], json!([0]));
    assert!(live(&admin, &a).await.is_none());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_globals_slug_is_an_unknown_collection(pool: PgPool) {
    let admin = blog(&pool).await;
    let site = json!({"slug": "site", "kind": "global", "versions": {"drafts": true},
        "fields": [{"name": "t", "type": "text"}]});
    ok(&admin, "POST", "/api/admin/collections", Some(site)).await;
    ok(
        &admin,
        "PATCH",
        "/api/globals/site",
        Some(json!({"t": "x"})),
    )
    .await;
    // A global's document has the global's own ID.
    let id: Uuid = sqlx::query_scalar(
        "SELECT d.id FROM documents d JOIN collections c ON c.id = d.collection_id
         WHERE c.slug = 'site' AND d.id = c.id AND d.draft IS NOT NULL",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let res = batch(
        &admin,
        vec![json!({"collection": "site", "id": id.to_string()})],
    )
    .await;
    assert_problem(&res, 404);
    assert_eq!(res.json["documents"], json!([0]));
}

/// Two members can't both take one unique value: the second written is refused.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_unique_clash_between_members_is_refused(pool: PgPool) {
    let admin = blog(&pool).await;
    let a = draft(&admin, json!({"code": "x"})).await;
    let b = draft(&admin, json!({"code": "x", "next": a})).await;
    let res = batch(&admin, vec![entry(&a), entry(&b)]).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["documents"], json!([1]));
    assert_eq!(errors(&res)[0].0, "documents.1.code");
    assert!(live(&admin, &a).await.is_none());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn publish_batch_is_a_reserved_slug(pool: PgPool) {
    let admin = admin_app(pool).await;
    let body = json!({"slug": "publish-batch", "fields": []});
    let res = call(&admin, "POST", "/api/admin/collections", Some(body)).await;
    assert_problem(&res, 422);
    assert_eq!(
        res.json["errors"][0]["message"],
        "collection slug `publish-batch` is reserved"
    );
}

/// Waits, up to 30 s, until a query holding `text` waits on a lock: not, say, an index
/// build waiting for transactions to end.
async fn lock_waited(pool: &PgPool, text: &str) {
    for _ in 0..3000 {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'
               AND strpos(query, $1) > 0",
        )
        .bind(text)
        .fetch_one(pool)
        .await
        .unwrap();
        if waiting > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("nothing waited on a lock");
}

/// Two batches over the same pair, listed in opposite orders, lock it in one order, so
/// neither deadlocks: the second waits for the first, then publishes too.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn batches_in_opposite_orders_dont_deadlock(pool: PgPool) {
    let admin = blog(&pool).await;
    let x = draft(&admin, json!({})).await;
    let y = draft(&admin, json!({"next": x})).await;
    edit(&admin, &x, json!({"next": y})).await;
    let (first, second) = match x < y {
        true => (x.clone(), y.clone()),
        false => (y.clone(), x.clone()),
    };
    // The first batch holds `first` and stops before `second`.
    let at_second = tachyon_api::pause_next_batch_lock(second.parse().unwrap());
    let one = tokio::spawn({
        let (admin, f, s) = (admin.clone(), first.clone(), second.clone());
        async move { batch(&admin, vec![entry(&f), entry(&s)]).await }
    });
    at_second.reached().await;
    // The second, listed the other way round, still goes for `first` first, and waits.
    let at_first = tachyon_api::pause_next_batch_lock(first.parse().unwrap());
    let two = tokio::spawn({
        let (admin, f, s) = (admin.clone(), first.clone(), second.clone());
        async move { batch(&admin, vec![entry(&s), entry(&f)]).await }
    });
    at_first.reached().await;
    at_first.resume();
    lock_waited(&pool, "FOR NO KEY UPDATE").await;
    at_second.resume();
    let (one, two) = (one.await.unwrap(), two.await.unwrap());
    assert_eq!(one.status, 200, "{}", one.json);
    assert_eq!(two.status, 200, "{}", two.json);
}

/// A deadlock with another write undoes the batch, and the answer names no entry: it was
/// none of theirs.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_deadlock_is_409_naming_no_entry(pool: PgPool) {
    let admin = blog(&pool).await;
    let x = draft(&admin, json!({})).await;
    let y = draft(&admin, json!({"next": x})).await;
    edit(&admin, &x, json!({"next": y})).await;
    let (first, second) = match x < y {
        true => (x.clone(), y.clone()),
        false => (y.clone(), x.clone()),
    };
    let row = |id: &str| {
        sqlx::query("SELECT 1 FROM documents WHERE id = $1 FOR UPDATE")
            .bind(id.parse::<Uuid>().unwrap())
    };
    let mut other = pool.begin().await.unwrap();
    // Postgres checks for a deadlock once, `deadlock_timeout` after a wait starts, and
    // undoes whoever checks. This one waits first, so it puts its check off past the
    // batch's. Setting it needs a superuser, which the `tachyon` role is in dev and CI.
    sqlx::query("SET LOCAL deadlock_timeout = '1min'")
        .execute(&mut *other)
        .await
        .unwrap();
    // The batch holds `first` and stops before `second`, which this one takes.
    let at_second = tachyon_api::pause_next_batch_lock(second.parse().unwrap());
    let publishing = tokio::spawn({
        let (admin, f, s) = (admin.clone(), first.clone(), second.clone());
        async move { batch(&admin, vec![entry(&f), entry(&s)]).await }
    });
    at_second.reached().await;
    row(&second).execute(&mut *other).await.unwrap();
    // This one waits on the batch's `first`; once the batch goes for `second`, the cycle
    // is closed from the batch's side, and the batch's own check finds it.
    let waiting = tokio::spawn({
        let first = first.clone();
        async move {
            let got = row(&first).execute(&mut *other).await;
            (got, other)
        }
    });
    lock_waited(&pool, "FOR UPDATE").await;
    at_second.resume();
    let res = publishing.await.unwrap();
    let (got, other) = waiting.await.unwrap();
    got.unwrap();
    other.rollback().await.unwrap();
    assert_problem(&res, 409);
    assert_eq!(res.json["documents"], json!(null));
    assert!(res.json["detail"].as_str().unwrap().contains("try again"));
    assert!(live(&admin, &x).await.is_none());
}

/// One entry's missing link beside another's hidden error: both named, and no
/// `missing-link`, since the hidden one may be anything. The hidden error is a link too,
/// in a field the key's owner writes but can't read: such a link may be theirs, so it's
/// judged, and its draft isn't live.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_hidden_error_beside_a_missing_link_gives_no_code(pool: PgPool) {
    let admin = blog(&pool).await;
    let mut schema = ok(&admin, "GET", "/api/admin/collections/posts", None).await["schema"].take();
    let wo = json!({"name": "wo", "type": "relationship", "relationTo": "posts",
                    "access": {"read": {"role": "admin"}, "update": true}});
    schema["fields"].as_array_mut().unwrap().push(wo);
    let body = json!({"schema": schema, "confirm": true});
    ok(&admin, "PUT", "/api/admin/collections/posts", Some(body)).await;
    // A second server: made after the change, so it never holds the old fields.
    let key = publish_key(&pool).await;
    let outsider = draft(&admin, json!({})).await;
    let a = draft(&admin, json!({"next": outsider})).await;
    let b = draft(&admin, json!({"wo": outsider})).await;
    let res = batch(&key, vec![entry(&a), entry(&b)]).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["documents"], json!([0, 1]));
    assert_eq!(res.json["code"], json!(null));
    assert_eq!(
        errors(&res),
        [
            ("documents.0.next".to_owned(), MISSING_LINK.to_owned()),
            (
                "documents.1".to_owned(),
                tachyon_core::validate::HIDDEN_ERRORS.to_owned()
            ),
        ]
    );
}

/// A required field only Admins read, left empty, holds its entry back with the generic
/// notice and no code: the key learns it's empty, never which field (A28). Validation
/// finds it before any link is judged, so the entry beside it isn't reached.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_hidden_required_field_left_empty_holds_its_entry_back(pool: PgPool) {
    let admin = blog(&pool).await;
    let a = draft(&admin, json!({})).await;
    let b = draft(&admin, json!({})).await;
    let mut schema = ok(&admin, "GET", "/api/admin/collections/posts", None).await["schema"].take();
    let must = json!({"name": "must", "type": "text", "required": true,
                      "access": {"read": {"role": "admin"}}});
    schema["fields"].as_array_mut().unwrap().push(must);
    let body = json!({"schema": schema, "confirm": true});
    ok(&admin, "PUT", "/api/admin/collections/posts", Some(body)).await;
    // A second server: made after the change, so it never holds the old fields.
    let key = publish_key(&pool).await;
    edit(&admin, &a, json!({"must": "m"})).await;
    let res = batch(&key, vec![entry(&a), entry(&b)]).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["documents"], json!([1]));
    assert_eq!(res.json["code"], json!(null));
    assert_eq!(
        errors(&res),
        [(
            "documents.1".to_owned(),
            tachyon_core::validate::HIDDEN_ERRORS.to_owned()
        )]
    );
    edit(&admin, &b, json!({"must": "m"})).await;
    let res = batch(&key, vec![entry(&a), entry(&b)]).await;
    assert_eq!(res.status, 200, "{}", res.json);
}

/// A draft trashed after its rights passed is missing at its lock, and the batch with it.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_draft_gone_by_its_lock_is_404(pool: PgPool) {
    let admin = blog(&pool).await;
    let a = draft(&admin, json!({})).await;
    // Nothing links `b`, so it can go to the trash.
    let b = draft(&admin, json!({"next": a})).await;
    let pause = tachyon_api::pause_next_batch_lock(b.parse().unwrap());
    let publishing = tokio::spawn({
        let (admin, a, b) = (admin.clone(), a.clone(), b.clone());
        async move { batch(&admin, vec![entry(&a), entry(&b)]).await }
    });
    pause.reached().await;
    let res = call(&admin, "DELETE", &format!("/api/posts/{b}"), None).await;
    assert!(res.status.is_success(), "{}", res.json);
    pause.resume();
    let res = publishing.await.unwrap();
    assert_problem(&res, 404);
    assert_eq!(res.json["documents"], json!([1]));
    assert!(live(&admin, &a).await.is_none());
}

/// An entry's body is refused as a single publish's is: a bad `updatedAt`, too many
/// `onlyFields`, a key given twice.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_entrys_body_is_refused_as_a_single_publishs(pool: PgPool) {
    let admin = blog(&pool).await;
    let a = draft(&admin, json!({})).await;
    let names: Vec<_> = (0..1001).map(|i| format!("f{i}")).collect();
    let mut stale = entry(&a);
    stale["updatedAt"] = json!("yesterday");
    let mut many = entry(&a);
    many["onlyFields"] = json!(names);
    for (e, detail) in [
        (stale, "`updatedAt` must be an RFC 3339 date-time"),
        (many, "onlyFields can name at most 1000 fields"),
    ] {
        let res = batch(&admin, vec![e]).await;
        assert_problem(&res, 400);
        assert_eq!(res.json["detail"], detail);
        assert_eq!(res.json["documents"], json!([0]));
    }
    let twice = format!(
        r#"{{"documents": [{{"collection": "posts", "id": "{a}",
            "updatedAt": "2000-01-01T00:00:00Z", "updatedAt": "2001-01-01T00:00:00Z"}}]}}"#
    );
    let res = send(&admin, "POST", "/api/publish-batch", Some(&twice)).await;
    assert_problem(&res, 400);
    assert_eq!(res.json["documents"], json!([0]));
    assert!(
        res.json["detail"]
            .as_str()
            .unwrap()
            .contains("duplicate field `updatedAt`"),
        "{}",
        res.json
    );
    assert!(live(&admin, &a).await.is_none());
}

/// An entry with more missing links than are listed is answered as a single publish of
/// it is, but under the entry.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_entry_past_the_cap_answers_as_a_single_publish(pool: PgPool) {
    let admin = blog(&pool).await;
    let outsider = draft(&admin, json!({})).await;
    let max = tachyon_core::validate::MAX_ERRORS;
    let a = draft(&admin, json!({"many": vec![&outsider; max + 1]})).await;
    let one = call(&admin, "POST", &format!("/api/posts/{a}/publish"), None).await;
    let res = batch(&admin, vec![entry(&a)]).await;
    assert_problem(&one, 422);
    assert_problem(&res, 422);
    assert_eq!(res.json["documents"], json!([0]));
    assert_eq!(res.json["code"], one.json["code"]);
    let (single, batched) = (errors(&one), errors(&res));
    assert_eq!(single.len(), batched.len());
    for (s, b) in single.iter().zip(&batched) {
        let path = match s.0.is_empty() {
            true => String::new(),
            false => format!("documents.0.{}", s.0),
        };
        assert_eq!((&path, &s.1), (&b.0, &b.1));
    }
}

/// The API signed in as a new Editor named `name`, and their ID.
async fn editor_named(pool: &PgPool, name: &str) -> (Router, Uuid) {
    let email = format!("{name}@example.com");
    let id = add_user(pool, &email, "editor").await;
    sqlx::query(
        "UPDATE documents SET published = jsonb_set(published, '{name}', to_jsonb($2::text))
         WHERE id = $1",
    )
    .bind(id)
    .bind(name)
    .execute(pool)
    .await
    .unwrap();
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    (signed_in(app, &email).await, id)
}

/// Takes the lock on `collection`'s document `id` as `app`, and its token.
async fn hold(app: &Router, collection: &str, id: &str) -> String {
    let res = call(app, "POST", &format!("/api/{collection}/{id}/lock"), None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    res.json["lockToken"].as_str().unwrap().to_owned()
}

/// A batch sending `headers`.
async fn batch_with(app: &Router, entries: Vec<Value>, headers: &[(&str, &str)]) -> Res {
    let mut req = Request::builder().method("POST").uri("/api/publish-batch");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let body = json!({ "documents": entries }).to_string();
    send_with(app, req, Some(&body)).await
}

const IF_NOT_LOCKED: (&str, &str) = ("tachyon-if-not-locked", "true");

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_locked_entry_refuses_the_whole_batch(pool: PgPool) {
    let admin = blog(&pool).await;
    let ids = [
        draft(&admin, json!({})).await,
        draft(&admin, json!({})).await,
        draft(&admin, json!({})).await,
    ];
    let (editor, editor_id) = editor_named(&pool, "editor").await;
    let (editor2, _) = editor_named(&pool, "editor2").await;
    hold(&editor, "posts", &ids[1]).await;
    hold(&editor, "posts", &ids[2]).await;
    let before = (versions(&pool).await, jobs(&pool).await);
    let entries = ids.iter().map(|id| entry(id)).collect();
    let res = batch_with(&editor2, entries, &[IF_NOT_LOCKED]).await;
    assert_problem(&res, 423);
    assert_eq!(res.json["code"], "locked");
    assert_eq!(res.json["detail"], "editor is editing this document.");
    let by = json!({"id": editor_id, "name": "editor"});
    assert_eq!(
        res.json["entries"],
        json!([
            {"index": 1, "collection": "posts", "id": ids[1], "lockedBy": by},
            {"index": 2, "collection": "posts", "id": ids[2], "lockedBy": by},
        ])
    );
    assert_eq!(res.json["lockedBy"], res.json["entries"][0]["lockedBy"]);
    for id in &ids {
        assert!(live(&admin, id).await.is_none());
    }
    assert_eq!((versions(&pool).await, jobs(&pool).await), before);
}

async fn jobs(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM jobs")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A held entry refuses before another entry's body is judged, as a single publish does.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_held_entry_refuses_before_a_bad_body(pool: PgPool) {
    let admin = blog(&pool).await;
    let (a, b) = (
        draft(&admin, json!({})).await,
        draft(&admin, json!({})).await,
    );
    let (editor, editor_id) = editor_named(&pool, "editor").await;
    let (editor2, _) = editor_named(&pool, "editor2").await;
    hold(&editor, "posts", &a).await;
    let mut bad = entry(&b);
    bad["bogus"] = json!(1);
    let res = batch_with(&editor2, vec![entry(&a), bad.clone()], &[IF_NOT_LOCKED]).await;
    assert_problem(&res, 423);
    assert_eq!(res.json["lockedBy"]["id"], editor_id.to_string());
    // Without a held entry the body is refused as before.
    let res = batch_with(&editor2, vec![bad], &[IF_NOT_LOCKED]).await;
    assert_problem(&res, 400);
    assert_eq!(res.json["documents"], json!([0]));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn without_the_header_the_batch_publishes(pool: PgPool) {
    let admin = blog(&pool).await;
    let ids = [
        draft(&admin, json!({})).await,
        draft(&admin, json!({})).await,
        draft(&admin, json!({})).await,
    ];
    let (editor, _) = editor_named(&pool, "editor").await;
    let (editor2, _) = editor_named(&pool, "editor2").await;
    hold(&editor, "posts", &ids[1]).await;
    hold(&editor, "posts", &ids[2]).await;
    let entries = ids.iter().map(|id| entry(id)).collect();
    let res = batch_with(&editor2, entries, &[]).await;
    assert_eq!(res.status, 200, "{}", res.json);
    for id in &ids {
        assert!(live(&admin, id).await.is_some());
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_holders_own_lock_doesnt_refuse_the_batch(pool: PgPool) {
    let admin = blog(&pool).await;
    let ids = [
        draft(&admin, json!({})).await,
        draft(&admin, json!({})).await,
        draft(&admin, json!({})).await,
    ];
    let (editor, _) = editor_named(&pool, "editor").await;
    let t = hold(&editor, "posts", &ids[0]).await;
    let entries = ids.iter().map(|id| entry(id)).collect();
    let res = batch_with(
        &editor,
        entries,
        &[IF_NOT_LOCKED, ("tachyon-lock-token", &t)],
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    for id in &ids {
        assert!(live(&admin, id).await.is_some());
    }
}

/// Each entry names its holder only to a caller who may change that document.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_batch_withholds_a_holder_the_caller_may_not_update(pool: PgPool) {
    let admin = blog(&pool).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(json!({"slug": "pages", "versions": {"drafts": true},
                    "access": {"update": {"frozen": {"equals": false}}},
                    "fields": [{"name": "title", "type": "text"},
                               {"name": "frozen", "type": "checkbox"}]})),
    )
    .await;
    let made = ok(&admin, "POST", "/api/pages", Some(json!({"frozen": false}))).await;
    let page = made["id"].as_str().unwrap().to_owned();
    let post = draft(&admin, json!({})).await;
    let (editor, editor_id) = editor_named(&pool, "editor").await;
    let (editor2, _) = editor_named(&pool, "editor2").await;
    hold(&editor, "pages", &page).await;
    hold(&editor, "posts", &post).await;
    // Frozen, it may still be published by an Editor, but no longer changed.
    ok(
        &admin,
        "PATCH",
        &format!("/api/pages/{page}"),
        Some(json!({"frozen": true})),
    )
    .await;
    let entries = vec![json!({"collection": "pages", "id": page}), entry(&post)];
    let res = batch_with(&editor2, entries, &[IF_NOT_LOCKED]).await;
    assert_problem(&res, 423);
    assert_eq!(res.json["detail"], "Someone else is editing this document.");
    assert_eq!(res.json["lockedBy"], Value::Null, "{}", res.json);
    assert_eq!(
        res.json["entries"],
        json!([
            {"index": 0, "collection": "pages", "id": page, "lockedBy": null},
            {"index": 1, "collection": "posts", "id": post,
             "lockedBy": {"id": editor_id, "name": "editor"}},
        ])
    );
    assert!(live(&admin, &post).await.is_none());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_member_with_locking_off_is_never_held(pool: PgPool) {
    let admin = blog(&pool).await;
    let notes = json!({"slug": "notes", "versions": {"drafts": true},
                       "fields": [{"name": "title", "type": "text"}]});
    ok(&admin, "POST", "/api/admin/collections", Some(notes)).await;
    let made = ok(&admin, "POST", "/api/notes", Some(json!({"title": "N"}))).await;
    let note = made["id"].as_str().unwrap().to_owned();
    let post = draft(&admin, json!({})).await;
    let (editor, _) = editor_named(&pool, "editor").await;
    hold(&editor, "notes", &note).await;
    let off = json!({"schema": {"slug": "notes", "versions": {"drafts": true},
                                "lockDocuments": false,
                                "fields": [{"name": "title", "type": "text"}]}});
    ok(&admin, "PUT", "/api/admin/collections/notes", Some(off)).await;
    // Built after the change, so its schemas have it.
    let (editor2, _) = editor_named(&pool, "editor2").await;
    // The row from before locking went off is still live, and counts for nothing.
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM doc_locks WHERE expires_at > now()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 1);
    let entries = vec![json!({"collection": "notes", "id": note}), entry(&post)];
    let res = batch_with(&editor2, entries, &[IF_NOT_LOCKED]).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert!(live(&admin, &post).await.is_some());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_bad_lock_header_is_a_400(pool: PgPool) {
    let admin = blog(&pool).await;
    let a = draft(&admin, json!({})).await;
    let res = batch_with(&admin, vec![entry(&a)], &[("tachyon-if-not-locked", "yes")]).await;
    assert_problem(&res, 400);
    assert!(live(&admin, &a).await.is_none());
}

/// Without the header, a bad body refuses as soon as its entry is locked, before a later
/// entry's row lock fails.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn without_the_header_a_bad_body_beats_a_later_row_lock(pool: PgPool) {
    let admin = blog(&pool).await;
    let a = draft(&admin, json!({})).await;
    let b = draft(&admin, json!({})).await;
    // Nothing links `c`, so it can go to the trash.
    let c = draft(&admin, json!({})).await;
    let mut bad = entry(&b);
    bad["bogus"] = json!(1);
    let pause = tachyon_api::pause_next_batch_lock(a.parse().unwrap());
    let publishing = tokio::spawn({
        let (admin, a, c) = (admin.clone(), a.clone(), c.clone());
        async move { batch(&admin, vec![entry(&a), bad, entry(&c)]).await }
    });
    pause.reached().await;
    let res = call(&admin, "DELETE", &format!("/api/posts/{c}"), None).await;
    assert!(res.status.is_success(), "{}", res.json);
    pause.resume();
    let res = publishing.await.unwrap();
    assert_problem(&res, 400);
    assert_eq!(res.json["documents"], json!([1]), "{}", res.json);
}

/// Without the header, every body is judged before any entry's `updatedAt`.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn without_the_header_a_bad_body_beats_an_earlier_stale_entry(pool: PgPool) {
    let admin = blog(&pool).await;
    let (a, b) = (
        draft(&admin, json!({})).await,
        draft(&admin, json!({})).await,
    );
    let mut stale = entry(&a);
    stale["updatedAt"] = json!("2000-01-01T00:00:00Z");
    let mut bad = entry(&b);
    bad["bogus"] = json!(1);
    let res = batch(&admin, vec![stale, bad]).await;
    assert_problem(&res, 400);
    assert_eq!(res.json["documents"], json!([1]), "{}", res.json);
}
