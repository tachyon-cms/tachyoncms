//! `GET /api/{collection}/{id}/access` and `GET /api/globals/{slug}/access`: what the
//! caller may do with one document, each of `/api/access`'s conditional answers settled
//! for it. Each answer is checked against the request it stands for.

mod common;

use axum::Router;
use common::{add_user, admin_app, app_as, send, signed_in, with_key};
use serde_json::{Value, json};
use sqlx::PgPool;

async fn ok(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Value {
    let body = body.map(|b| b.to_string());
    let res = send(app, method, uri, body.as_deref()).await;
    assert!(
        res.status.is_success(),
        "{method} {uri}: {} {}",
        res.status,
        res.json
    );
    res.json
}

async fn collection(admin: &Router, schema: Value) {
    ok(admin, "POST", "/api/admin/collections", Some(schema)).await;
}

fn id(doc: &Value) -> String {
    let doc = doc.get("doc").unwrap_or(doc);
    doc["id"].as_str().unwrap().to_owned()
}

/// The caller's answers for document `id` of `slug`.
async fn answers(app: &Router, slug: &str, id: &str) -> Value {
    ok(app, "GET", &format!("/api/{slug}/{id}/access"), None).await
}

/// `/api/access`'s entry for collection `slug`.
async fn entry(app: &Router, slug: &str) -> Value {
    ok(app, "GET", "/api/access", None).await["collections"][slug].clone()
}

/// Whether the request each answer stands for succeeds exactly where the answer is true.
/// Deletes last, so it ends with the document gone when the caller may delete it.
async fn agrees(app: &Router, slug: &str, id: &str, a: &Value) {
    let url = format!("/api/{slug}/{id}");
    let mut checks = vec![("read", "GET", url.clone())];
    if a.get("readDrafts").is_some() {
        checks.push(("readDrafts", "GET", format!("{url}?draft=true")));
    }
    if a.get("readVersions").is_some() {
        checks.push(("readVersions", "GET", format!("{url}/versions")));
    }
    checks.push(("update", "PATCH", url.clone()));
    if a.get("publish").is_some() {
        checks.push(("publish", "POST", format!("{url}/publish")));
    }
    checks.push(("delete", "DELETE", url.clone()));
    for (key, method, uri) in checks {
        let body = (method == "PATCH").then_some("{}");
        let res = send(app, method, &uri, body).await;
        assert_eq!(
            res.status.is_success(),
            a[key] == true,
            "{key}: {method} {uri} answered {} {}, the access answer {a}",
            res.status,
            res.json
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_author_can_update_their_own_post_not_anothers(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    collection(
        &admin,
        json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    let theirs = id(&ok(
        &admin,
        "POST",
        "/api/posts",
        Some(json!({"title": "admin's"})),
    )
    .await);
    let author = app_as(&pool, "ann@example.com", "author").await;
    let own = id(&ok(
        &author,
        "POST",
        "/api/posts",
        Some(json!({"title": "ann's"})),
    )
    .await);

    let e = entry(&author, "posts").await;
    assert_eq!(e["update"], "conditional", "{e}");
    assert_eq!(e["delete"], "conditional", "{e}");

    let mine = answers(&author, "posts", &own).await;
    assert_eq!(mine["read"], true, "{mine}");
    assert_eq!(mine["update"], true, "{mine}");
    assert_eq!(mine["delete"], true, "{mine}");
    assert_eq!(mine["create"], e["create"], "{mine}");
    assert_eq!(mine["fields"]["title"]["update"], true, "{mine}");
    let other = answers(&author, "posts", &theirs).await;
    assert_eq!(other["read"], true, "{other}");
    assert_eq!(other["update"], false, "{other}");
    assert_eq!(other["delete"], false, "{other}");
    // A field allows no more than its document does.
    assert_eq!(other["fields"]["title"]["update"], false, "{other}");
    assert_eq!(other["fields"]["title"]["read"], true, "{other}");

    agrees(&author, "posts", &theirs, &other).await;
    agrees(&author, "posts", &own, &mine).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_filter_rule_resolves_per_document(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    collection(
        &admin,
        json!({"slug": "posts", "access": {"update": {"locked": {"equals": false}}},
               "fields": [{"name": "title", "type": "text"}, {"name": "locked", "type": "checkbox"}]}),
    )
    .await;
    let post = |locked: bool| json!({"title": "t", "locked": locked});
    let locked = id(&ok(&admin, "POST", "/api/posts", Some(post(true))).await);
    let open = id(&ok(&admin, "POST", "/api/posts", Some(post(false))).await);
    let editor = app_as(&pool, "ed@example.com", "editor").await;

    assert_eq!(entry(&editor, "posts").await["update"], "conditional");
    let a = answers(&editor, "posts", &locked).await;
    assert_eq!(a["update"], false, "{a}");
    assert_eq!(a["delete"], true, "{a}");
    let b = answers(&editor, "posts", &open).await;
    assert_eq!(b["update"], true, "{b}");

    agrees(&editor, "posts", &locked, &a).await;
    agrees(&editor, "posts", &open, &b).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_drafts_only_reader_sees_read_drafts_per_document(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    collection(
        &admin,
        json!({"slug": "posts", "versions": {"drafts": {}},
               "access": {"readDrafts": {"owner": "$user.id"}},
               "fields": [{"name": "title", "type": "text"},
                          {"name": "owner", "type": "relationship", "relationTo": "users"}]}),
    )
    .await;
    let me = add_user(&pool, "ed@example.com", "editor")
        .await
        .to_string();
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    let editor = signed_in(app, "ed@example.com").await;
    let own = id(&ok(
        &editor,
        "POST",
        "/api/posts",
        Some(json!({"title": "mine", "owner": me})),
    )
    .await);
    let theirs = id(&ok(
        &admin,
        "POST",
        "/api/posts",
        Some(json!({"title": "theirs"})),
    )
    .await);
    ok(
        &admin,
        "POST",
        &format!("/api/posts/{theirs}/publish"),
        None,
    )
    .await;

    let e = entry(&editor, "posts").await;
    assert_eq!(e["readDrafts"], "conditional", "{e}");
    let mine = answers(&editor, "posts", &own).await;
    assert_eq!(mine["readDrafts"], true, "{mine}");
    // A right, not a copy: what's published, once it is, they may read.
    assert_eq!(mine["read"], true, "{mine}");
    assert_eq!(mine["update"], true, "{mine}");
    let other = answers(&editor, "posts", &theirs).await;
    assert_eq!(other["read"], true, "{other}");
    assert_eq!(other["readDrafts"], false, "{other}");
    // Every write changes the draft, which they can't read.
    assert_eq!(other["update"], false, "{other}");
    assert_eq!(other["publish"], false, "{other}");

    agrees(&editor, "posts", &theirs, &other).await;
    ok(&editor, "POST", &format!("/api/posts/{own}/publish"), None).await;
    agrees(&editor, "posts", &own, &mine).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_key_gets_its_answers(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    collection(
        &admin,
        json!({"slug": "posts", "versions": {"drafts": {}},
               "access": {"update": {"title": {"not_equals": "frozen"}}},
               "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    let post = id(&ok(
        &admin,
        "POST",
        "/api/posts",
        Some(json!({"title": "admin's"})),
    )
    .await);
    let frozen = id(&ok(
        &admin,
        "POST",
        "/api/posts",
        Some(json!({"title": "frozen"})),
    )
    .await);
    ok(&admin, "POST", &format!("/api/posts/{post}/publish"), None).await;
    let editor = app_as(&pool, "ed@example.com", "editor").await;
    let made = ok(
        &editor,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "k", "scopes": ["posts:write", "posts:publish"]})),
    )
    .await;
    let visitor = tachyon_api::router(pool.clone()).await.unwrap();
    let key = with_key(visitor.clone(), made["key"].as_str().unwrap());

    let a = answers(&key, "posts", &post).await;
    for k in ["read", "readDrafts", "update", "delete", "publish"] {
        assert_eq!(a[k], true, "{k}: {a}");
    }
    let f = answers(&key, "posts", &frozen).await;
    assert_eq!(f["update"], false, "{f}");
    // Many at once through the key: its scopes limit the batch as they do each one.
    let both = many(&key, "posts", &[&post, &frozen]).await;
    assert_eq!(both, json!({ post.clone(): a, frozen.clone(): f }));

    // A key that may only read: nothing to change, and drafts are out of reach, so a
    // document never published isn't there for it.
    let read = ok(
        &editor,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "r", "scopes": ["posts:read"]})),
    )
    .await;
    let reader = with_key(visitor, read["key"].as_str().unwrap());
    let r = answers(&reader, "posts", &post).await;
    for k in ["readDrafts", "update", "delete", "publish"] {
        assert_eq!(r[k], false, "{k}: {r}");
    }
    let res = send(&reader, "GET", &format!("/api/posts/{frozen}/access"), None).await;
    common::assert_problem(&res, 404);
    // The batch leaves the draft out for a read-only key, as the one route does.
    let rb = many(&reader, "posts", &[&post, &frozen]).await;
    assert_eq!(rb, json!({ post.clone(): r }));
    ok(
        &admin,
        "POST",
        &format!("/api/posts/{frozen}/publish"),
        None,
    )
    .await;
    // Published, it's there, and its batch answer is what the key's requests do.
    let rb = many(&reader, "posts", &[&post, &frozen]).await;
    assert_eq!(rb[&frozen]["update"], false, "{rb}");
    agrees(&reader, "posts", &frozen, &rb[&frozen]).await;

    agrees(&reader, "posts", &post, &r).await;
    agrees(&key, "posts", &frozen, &f).await;
    agrees(&key, "posts", &post, &a).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_global_resolves(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    collection(
        &admin,
        json!({"slug": "site", "kind": "global",
               "access": {"update": {"editable": {"equals": true}}},
               "fields": [{"name": "name", "type": "text"}, {"name": "editable", "type": "checkbox"}]}),
    )
    .await;
    let editor = app_as(&pool, "ed@example.com", "editor").await;
    let global = async || ok(&editor, "GET", "/api/globals/site/access", None).await;
    let e = ok(&editor, "GET", "/api/access", None).await["globals"]["site"].clone();
    assert_eq!(e["update"], "conditional", "{e}");

    // Never saved: a filter rule has nothing to match, and the update is refused.
    let a = global().await;
    assert_eq!(a["read"], true, "{a}");
    assert_eq!(a["update"], false, "{a}");
    assert!(a.get("create").is_none(), "{a}");
    let patch = |name: &str| json!({"name": name}).to_string();
    let res = send(&editor, "PATCH", "/api/globals/site", Some(&patch("x"))).await;
    assert!(!res.status.is_success(), "{}", res.json);

    ok(
        &admin,
        "PATCH",
        "/api/globals/site",
        Some(json!({"editable": false})),
    )
    .await;
    let a = global().await;
    assert_eq!(a["update"], false, "{a}");
    assert_eq!(a["fields"]["name"]["update"], false, "{a}");
    let res = send(&editor, "PATCH", "/api/globals/site", Some(&patch("x"))).await;
    assert_eq!(res.status, 403, "{}", res.json);

    ok(
        &admin,
        "PATCH",
        "/api/globals/site",
        Some(json!({"editable": true})),
    )
    .await;
    let a = global().await;
    assert_eq!(a["update"], true, "{a}");
    assert_eq!(a["fields"]["name"]["update"], true, "{a}");
    let res = send(&editor, "PATCH", "/api/globals/site", Some(&patch("y"))).await;
    assert_eq!(res.status, 200, "{}", res.json);

    // A global with drafts: publishing and its history settled on its draft.
    collection(
        &admin,
        json!({"slug": "banner", "kind": "global", "versions": {"drafts": {}, "maxVersions": 5},
               "access": {"publish": {"live": {"equals": true}},
                          "readVersions": {"live": {"equals": true}}},
               "fields": [{"name": "name", "type": "text"}, {"name": "live", "type": "checkbox"}]}),
    )
    .await;
    let editor = app_as(&pool, "ed2@example.com", "editor").await;
    let e = ok(&editor, "GET", "/api/access", None).await["globals"]["banner"].clone();
    assert_eq!(e["publish"], "conditional", "{e}");
    assert_eq!(e["readVersions"], "conditional", "{e}");
    for live in [false, true] {
        let body = json!({"name": "n", "live": live});
        ok(&admin, "PATCH", "/api/globals/banner", Some(body)).await;
        let a = ok(&editor, "GET", "/api/globals/banner/access", None).await;
        assert_eq!(a["publish"], live, "{a}");
        assert_eq!(a["readVersions"], live, "{a}");
        let versions = send(&editor, "GET", "/api/globals/banner/versions", None).await;
        assert_eq!(versions.status.is_success(), live, "{}", versions.json);
        let publish = send(&editor, "POST", "/api/globals/banner/publish", None).await;
        assert_eq!(publish.status.is_success(), live, "{}", publish.json);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn unreadable_documents_are_404(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    collection(
        &admin,
        json!({"slug": "posts", "access": {"read": {"title": {"equals": "open"}}},
               "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    collection(
        &admin,
        json!({"slug": "vault", "access": {"read": false},
               "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    collection(
        &admin,
        json!({"slug": "hush", "kind": "global", "access": {"read": false, "update": false},
               "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    let open = id(&ok(&admin, "POST", "/api/posts", Some(json!({"title": "open"}))).await);
    let secret = id(&ok(
        &admin,
        "POST",
        "/api/posts",
        Some(json!({"title": "secret"})),
    )
    .await);
    let hidden = id(&ok(&admin, "POST", "/api/vault", Some(json!({"title": "x"}))).await);
    let unknown = uuid::Uuid::new_v4();
    let editor = app_as(&pool, "ed@example.com", "editor").await;
    let anon = tachyon_api::router(pool.clone()).await.unwrap();

    assert_eq!(answers(&editor, "posts", &open).await["read"], true);
    // Whatever is missing, refused or malformed answers alike, `requestId` aside.
    let body = |res: &common::Res| {
        let mut v = res.json.clone();
        v.as_object_mut().unwrap().remove("requestId");
        (res.status, v)
    };
    for app in [&editor, &anon] {
        let missing = send(app, "GET", &format!("/api/posts/{unknown}/access"), None).await;
        common::assert_problem(&missing, 404);
        for uri in [
            format!("/api/posts/{secret}/access"),
            format!("/api/vault/{hidden}/access"),
            format!("/api/vault/{unknown}/access"),
            format!("/api/nothing/{unknown}/access"),
            "/api/posts/not-an-id/access".to_owned(),
            format!("/api/hush/{unknown}/access"),
            format!("/api/users/{unknown}/access"),
            "/api/globals/nothing/access".to_owned(),
            "/api/globals/hush/access".to_owned(),
        ] {
            let res = send(app, "GET", &uri, None).await;
            assert_eq!(body(&res), body(&missing), "{uri}");
        }
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn answers_never_exceed_api_access(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    collection(
        &admin,
        json!({"slug": "posts", "versions": {"drafts": {}, "maxVersions": 5},
               "access": {
                   "read": {"or": [{"locked": {"equals": false}}, {"title": {"equals": "pinned"}}]},
                   "update": {"locked": {"equals": false}},
                   "publish": {"title": {"not_equals": "embargoed"}}
               },
               "fields": [{"name": "title", "type": "text"},
                          {"name": "locked", "type": "checkbox"},
                          {"name": "note", "type": "text", "access": {"read": false, "update": false}}]}),
    )
    .await;
    collection(
        &admin,
        json!({"slug": "notes", "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    let author = app_as(&pool, "ann@example.com", "author").await;
    let editor = app_as(&pool, "ed@example.com", "editor").await;
    let mut docs = vec![];
    for (who, title, locked, publish) in [
        (&admin, "a", false, true),
        (&admin, "pinned", true, true),
        (&admin, "embargoed", false, false),
        (&author, "ann", false, false),
        (&editor, "ed", false, true),
    ] {
        let d = id(&ok(
            who,
            "POST",
            "/api/posts",
            Some(json!({"title": title, "locked": locked})),
        )
        .await);
        if publish {
            ok(&admin, "POST", &format!("/api/posts/{d}/publish"), None).await;
        }
        docs.push(("posts", d));
    }
    for who in [&admin, &author] {
        let d = id(&ok(who, "POST", "/api/notes", Some(json!({"title": "n"}))).await);
        docs.push(("notes", d));
    }
    // A settled answer is true only where `/api/access` isn't false.
    let within = |v: &Value, most: &Value| v == false || (!most.is_null() && most != false);
    let mut answered = 0;
    let viewer = app_as(&pool, "viv@example.com", "viewer").await;
    for app in [&admin, &author, &editor, &viewer] {
        for (slug, d) in &docs {
            let whole = entry(app, slug).await;
            let res = send(app, "GET", &format!("/api/{slug}/{d}/access"), None).await;
            if res.status == 404 {
                // Only what they can't read in either copy.
                for uri in [
                    format!("/api/{slug}/{d}"),
                    format!("/api/{slug}/{d}?draft=true"),
                ] {
                    let got = send(app, "GET", &uri, None).await;
                    assert!(!got.status.is_success(), "{uri}: {}", got.json);
                }
                continue;
            }
            let a = res.json;
            answered += 1;
            // What can be asked without publishing or deleting agrees with the answer. A
            // `read` that was `true` already is a right, whether or not it's published yet.
            let url = format!("/api/{slug}/{d}");
            let mut asks = vec![
                ("readDrafts", "GET", format!("{url}?draft=true")),
                ("readVersions", "GET", format!("{url}/versions")),
                ("update", "PATCH", url.clone()),
            ];
            if whole["read"] == "conditional" {
                asks.push(("read", "GET", url.clone()));
            }
            for (k, method, uri) in asks {
                if a.get(k).is_none() {
                    continue;
                }
                let got = send(app, method, &uri, (method == "PATCH").then_some("{}")).await;
                assert_eq!(
                    got.status.is_success(),
                    a[k] == true,
                    "{k}: {method} {uri}: {} {}, the answer {a}",
                    got.status,
                    got.json
                );
            }
            let keys = |v: &Value| {
                let mut k: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
                k.sort();
                k
            };
            assert_eq!(keys(&a), keys(&whole), "the same shape: {a} {whole}");
            for (k, v) in a.as_object().unwrap() {
                if k == "fields" {
                    continue;
                }
                assert!(v.is_boolean(), "{k} settled: {a}");
                assert!(within(v, &whole[k]), "{k}: {a} over {whole}");
            }
            // No field the caller can't see named in `/api/access` is named here.
            for (path, f) in a["fields"].as_object().unwrap() {
                assert!(whole["fields"].get(path).is_some(), "{path}: {a} {whole}");
                for (k, v) in f.as_object().unwrap() {
                    let most = &whole["fields"][path][k];
                    assert!(within(v, most), "{path}.{k}: {a} over {whole}");
                }
            }
        }
    }
    assert!(answered >= 20, "{answered}");
    // A publish rule's answer against a real publish.
    let (_, embargoed) = &docs[2];
    let a = answers(&editor, "posts", embargoed).await;
    assert_eq!(a["publish"], false, "{a}");
    agrees(&editor, "posts", embargoed, &a).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_draft_only_document_still_shows_its_fields(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    collection(
        &admin,
        json!({"slug": "posts", "versions": {"drafts": {}},
               "access": {"read": {"title": {"not_equals": "secret"}}},
               "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    let author = app_as(&pool, "ann@example.com", "author").await;
    let own = id(&ok(
        &author,
        "POST",
        "/api/posts",
        Some(json!({"title": "mine"})),
    )
    .await);
    let a = answers(&author, "posts", &own).await;
    // Nothing published to read, but the draft is theirs, and so are its fields.
    assert_eq!(a["read"], false, "{a}");
    assert_eq!(a["readDrafts"], true, "{a}");
    assert_eq!(a["fields"]["title"]["read"], true, "{a}");
    assert_eq!(a["fields"]["title"]["update"], true, "{a}");
    agrees(&author, "posts", &own, &a).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_hidden_draft_says_nothing_through_its_history(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    collection(
        &admin,
        json!({"slug": "posts", "versions": {"drafts": {}, "maxVersions": 5},
               "access": {"readDrafts": {"title": {"equals": "never"}},
                          "readVersions": {"title": {"not_equals": "hidden"}}},
               "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    let editor = app_as(&pool, "ed@example.com", "editor").await;
    // Both drafts are hidden from the editor; only one would pass `readVersions`.
    for draft in ["hidden", "other"] {
        let d = id(&ok(&admin, "POST", "/api/posts", Some(json!({"title": "ok"}))).await);
        ok(&admin, "POST", &format!("/api/posts/{d}/publish"), None).await;
        let body = json!({"title": draft});
        ok(&admin, "PATCH", &format!("/api/posts/{d}"), Some(body)).await;
        let versions = send(&editor, "GET", &format!("/api/posts/{d}/versions"), None).await;
        assert_eq!(versions.status, 200, "{draft}: {}", versions.json);
        let a = answers(&editor, "posts", &d).await;
        assert_eq!(a["readVersions"], true, "{draft}: {a}");
        assert_eq!(a["readDrafts"], false, "{draft}: {a}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn accounts_are_settled_as_the_account_routes_judge_them(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let ann = add_user(&pool, "ann@example.com", "editor")
        .await
        .to_string();
    let bob = add_user(&pool, "bob@example.com", "editor")
        .await
        .to_string();
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    let ann_app = signed_in(app, "ann@example.com").await;
    let e = entry(&ann_app, "users").await;
    assert_eq!(e["update"], "conditional", "{e}");

    let patch = json!({"name": "New name"}).to_string();
    let mine = answers(&ann_app, "users", &ann).await;
    assert_eq!(mine["read"], true, "{mine}");
    assert_eq!(mine["update"], true, "{mine}");
    assert_eq!(mine["delete"], false, "{mine}");
    let res = send(
        &ann_app,
        "PATCH",
        &format!("/api/users/{ann}"),
        Some(&patch),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);

    // Someone else's account is the account routes' 403, and here the 404 of nobody.
    let body = |res: &common::Res| {
        let mut v = res.json.clone();
        v.as_object_mut().unwrap().remove("requestId");
        (res.status, v)
    };
    let other = send(&ann_app, "GET", &format!("/api/users/{bob}/access"), None).await;
    let unknown = uuid::Uuid::new_v4();
    let nobody = send(
        &ann_app,
        "GET",
        &format!("/api/users/{unknown}/access"),
        None,
    )
    .await;
    common::assert_problem(&other, 404);
    assert_eq!(body(&other), body(&nobody));
    let res = send(
        &ann_app,
        "PATCH",
        &format!("/api/users/{bob}"),
        Some(&patch),
    )
    .await;
    assert_eq!(res.status, 403, "{}", res.json);

    let theirs = answers(&admin, "users", &bob).await;
    for k in ["read", "create", "update", "delete"] {
        assert_eq!(theirs[k], true, "{k}: {theirs}");
    }

    // Many at once: the same answers, someone else's account left out as nobody's is.
    let both = many(&ann_app, "users", &[&ann, &bob, &unknown.to_string()]).await;
    assert_eq!(both, json!({ ann.clone(): mine }));
    let both = many(&admin, "users", &[&ann, &bob]).await;
    assert_eq!(both[&bob], theirs, "{both}");
    assert_eq!(both[&ann], answers(&admin, "users", &ann).await, "{both}");
    let res = send(&admin, "PATCH", &format!("/api/users/{bob}"), Some(&patch)).await;
    assert_eq!(res.status, 200, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_key_reads_its_own_account_as_the_account_route_does(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let ann = add_user(&pool, "ann@example.com", "editor")
        .await
        .to_string();
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    let ann_app = signed_in(app, "ann@example.com").await;
    let me = ok(&admin, "GET", "/api/auth/me", None).await;
    let me = me.get("user").unwrap_or(&me)["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let key = async |owner: &Router, scopes: Value| {
        let made = ok(
            owner,
            "POST",
            "/api/auth/keys",
            Some(json!({"name": "k", "scopes": scopes})),
        )
        .await;
        let visitor = tachyon_api::router(pool.clone()).await.unwrap();
        with_key(visitor, made["key"].as_str().unwrap())
    };
    // A key the account routes don't serve: refused there, and nothing here.
    for scopes in [
        json!(["posts:write"]),
        json!(["*:read"]),
        json!(["users:read"]),
    ] {
        let k = key(&ann_app, scopes.clone()).await;
        let get = send(&k, "GET", &format!("/api/users/{ann}"), None).await;
        assert_eq!(get.status, 403, "{scopes}: {}", get.json);
        let a = send(&k, "GET", &format!("/api/users/{ann}/access"), None).await;
        common::assert_problem(&a, 404);
    }
    // One they serve reads its own account, fields and all.
    let k = key(&admin, json!(["admin"])).await;
    let get = send(&k, "GET", &format!("/api/users/{me}"), None).await;
    assert_eq!(get.status, 200, "{}", get.json);
    let a = answers(&k, "users", &me).await;
    assert_eq!(a["read"], true, "{a}");
    assert_eq!(a["update"], true, "{a}");
    assert_eq!(a["fields"]["name"]["read"], true, "{a}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_draft_failing_read_versions_shows_only_what_was_published(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    collection(
        &admin,
        json!({"slug": "posts", "versions": {"drafts": {}, "maxVersions": 10},
               "access": {"readVersions": {"title": {"not_equals": "hidden"}}},
               "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    let editor = app_as(&pool, "ed@example.com", "editor").await;
    let d = id(&ok(&admin, "POST", "/api/posts", Some(json!({"title": "ok"}))).await);
    ok(&admin, "POST", &format!("/api/posts/{d}/publish"), None).await;
    let body = json!({"title": "hidden"});
    ok(&admin, "PATCH", &format!("/api/posts/{d}"), Some(body)).await;
    let all = ok(&admin, "GET", &format!("/api/posts/{d}/versions"), None).await;
    let kinds = |v: &Value| -> Vec<String> {
        v["docs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["kind"].as_str().unwrap().to_owned())
            .collect()
    };
    let draft = all["docs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["kind"] == "draft")
        .unwrap_or_else(|| panic!("a draft version: {all}"))["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // The editor reads the draft, but it fails `readVersions`: only published history.
    let a = answers(&editor, "posts", &d).await;
    assert_eq!(a["readDrafts"], true, "{a}");
    assert_eq!(a["readVersions"], true, "{a}");
    let seen = ok(&editor, "GET", &format!("/api/posts/{d}/versions"), None).await;
    assert!(!kinds(&seen).is_empty(), "{seen}");
    assert!(kinds(&seen).iter().all(|k| k == "published"), "{seen}");
    let get = send(
        &editor,
        "GET",
        &format!("/api/posts/{d}/versions/{draft}"),
        None,
    )
    .await;
    common::assert_problem(&get, 404);
    let restore = format!("/api/posts/{d}/versions/{draft}/restore");
    let res = send(&editor, "POST", &restore, None).await;
    assert!(!res.status.is_success(), "{}", res.json);
}

/// `GET /api/{slug}/access?ids=…`: the caller's answers for many documents at once.
async fn many(app: &Router, slug: &str, ids: &[&str]) -> Value {
    let uri = format!("/api/{slug}/access?ids={}", ids.join(","));
    ok(app, "GET", &uri, None).await
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn many_documents_answer_as_each_one_does(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    collection(
        &admin,
        json!({"slug": "posts", "versions": {"drafts": true},
               "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    let post = |title: &str| Some(json!({ "title": title }));
    let live = id(&ok(&admin, "POST", "/api/posts", post("live")).await);
    ok(&admin, "POST", &format!("/api/posts/{live}/publish"), None).await;
    // Never published: an Author can't read it in either copy.
    let hidden = id(&ok(&admin, "POST", "/api/posts", post("hidden")).await);
    let author = app_as(&pool, "ann@example.com", "author").await;
    let own = id(&ok(&author, "POST", "/api/posts", post("ann's")).await);
    let unknown = uuid::Uuid::new_v4().to_string();

    let all = many(
        &author,
        "posts",
        &[&live, &own, &hidden, &unknown, "not-an-id"],
    )
    .await;
    assert_eq!(all.as_object().unwrap().len(), 2, "{all}");
    // Each answer is the one-document route's, word for word.
    for doc in [&live, &own] {
        assert_eq!(
            all[doc.as_str()],
            answers(&author, "posts", doc).await,
            "{doc}"
        );
    }
    assert_eq!(all[live.as_str()]["update"], false, "{all}");
    assert_eq!(all[own.as_str()]["update"], true, "{all}");
    // An id asked for twice is answered once.
    assert_eq!(many(&author, "posts", &[&own, &own, &live]).await, all);
    // A document the caller can't read leaves no more trace than one that isn't there.
    assert_eq!(many(&author, "posts", &[&hidden]).await, json!({}));
    assert_eq!(many(&author, "posts", &[&unknown]).await, json!({}));
    assert_eq!(many(&author, "posts", &[]).await, json!({}));

    let ids: Vec<String> = (0..101).map(|_| uuid::Uuid::new_v4().to_string()).collect();
    let uri = |n: usize| format!("/api/posts/access?ids={}", ids[..n].join(","));
    let res = send(&author, "GET", &uri(100), None).await;
    assert!(res.status.is_success(), "{}", res.json);
    common::assert_problem(&send(&author, "GET", &uri(101), None).await, 400);
    // The cap counts distinct ids: repeats and malformed ones don't use it up.
    for extra in [ids[0].as_str(), "not-an-id"] {
        let res = send(&author, "GET", &format!("{},{extra}", uri(100)), None).await;
        assert!(
            res.status.is_success(),
            "{extra}: {} {}",
            res.status,
            res.json
        );
    }
    let res = send(&author, "GET", "/api/posts/access", None).await;
    common::assert_problem(&res, 400);
    // `access` is the route's, never a document id: any other method is a 405, not a 404.
    for method in ["POST", "PATCH", "DELETE"] {
        for slug in ["posts", "users"] {
            let res = send(&author, method, &format!("/api/{slug}/access"), Some("{}")).await;
            common::assert_problem(&res, 405);
        }
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_mixed_batch_answers_as_each_document_is_judged(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    collection(
        &admin,
        json!({"slug": "posts", "versions": {"drafts": {}, "maxVersions": 10},
               "access": {"readVersions": {"title": {"not_equals": "hidden"}}},
               "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    let published = async |title: &str| {
        let d = id(&ok(
            &admin,
            "POST",
            "/api/posts",
            Some(json!({ "title": title })),
        )
        .await);
        ok(&admin, "POST", &format!("/api/posts/{d}/publish"), None).await;
        d
    };
    // History through its draft; through its published copy only, the draft failing the
    // rule; and through neither.
    let open = published("ok").await;
    let behind = published("ok").await;
    let body = Some(json!({"title": "hidden"}));
    ok(&admin, "PATCH", &format!("/api/posts/{behind}"), body).await;
    let shut = published("hidden").await;
    let editor = app_as(&pool, "ed@example.com", "editor").await;

    let all = many(&editor, "posts", &[&open, &behind, &shut]).await;
    let got: Vec<&Value> = [&open, &behind, &shut]
        .iter()
        .map(|d| &all[d.as_str()]["readVersions"])
        .collect();
    assert_eq!(got, [&json!(true), &json!(true), &json!(false)], "{all}");
    // Each answer, as the batch gave it, is what its requests do.
    for d in [&open, &behind, &shut] {
        agrees(&editor, "posts", d, &all[d.as_str()]).await;
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn many_documents_of_a_hidden_collection_are_404(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    collection(
        &admin,
        json!({"slug": "vault", "access": {"read": false, "create": false, "update": false, "delete": false},
               "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    let x = id(&ok(&admin, "POST", "/api/vault", Some(json!({"title": "x"}))).await);
    let editor = app_as(&pool, "ed@example.com", "editor").await;
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    let body = |res: &common::Res| {
        let mut v = res.json.clone();
        v.as_object_mut().unwrap().remove("requestId");
        (res.status, v)
    };
    for app in [&editor, &anon] {
        let missing = send(app, "GET", &format!("/api/nothing/access?ids={x}"), None).await;
        common::assert_problem(&missing, 404);
        let res = send(app, "GET", &format!("/api/vault/access?ids={x}"), None).await;
        assert_eq!(body(&res), body(&missing));
    }
}
