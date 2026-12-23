//! `GET /api/{target}?linkedFrom={source}.{field}`: a list narrowed to what the field's
//! `filterOptions` lets the save link, for callers the admin doesn't show the filter to.

mod common;

use std::collections::BTreeSet;

use axum::Router;
use common::{assert_problem, send};
use serde_json::{Value, json};
use sqlx::PgPool;

async fn ok(app: &Router, method: &str, url: &str, body: Value) -> Value {
    let body = (!body.is_null()).then(|| body.to_string());
    let res = send(app, method, url, body.as_deref()).await;
    assert!(res.status.is_success(), "{method} {url}: {}", res.json);
    res.json
}

async fn schema(app: &Router, body: Value) {
    ok(app, "POST", "/api/admin/collections", body).await;
}

/// The IDs a list answered.
async fn ids(app: &Router, url: &str) -> BTreeSet<String> {
    let res = send(app, "GET", url, None).await;
    assert_eq!(res.status, 200, "{url}: {}", res.json);
    res.json["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap().to_owned())
        .collect()
}

fn set(ids: &[&Value]) -> BTreeSet<String> {
    ids.iter().map(|v| v.as_str().unwrap().to_owned()).collect()
}

/// The `linkedFrom` 400's message.
async fn refused(app: &Router, url: &str) -> String {
    let res = send(app, "GET", url, None).await;
    assert_problem(&res, 400);
    res.json["detail"].as_str().unwrap().to_owned()
}

/// Tags, some live; `secret` only admins read. Posts link to them through every kind of
/// field place, each filtered on a field the Editor can't read.
async fn setup(pool: &PgPool) -> (Router, Router, Vec<Value>) {
    let admin = common::admin_app(pool.clone()).await;
    schema(
        &admin,
        json!({"slug": "tags", "access": {"read": true}, "fields": [
            {"name": "name", "type": "text"},
            {"name": "state", "type": "text"},
            {"name": "secret", "type": "text", "access": {"read": {"role": ["admin"]}}}
        ]}),
    )
    .await;
    schema(
        &admin,
        json!({"slug": "topics", "fields": [{"name": "state", "type": "text"}]}),
    )
    .await;
    schema(
        &admin,
        json!({"slug": "media", "upload": true, "fields": []}),
    )
    .await;
    let live = json!({"state": {"equals": "live"}});
    let hidden = json!({"secret": {"equals": "yes"}});
    schema(
        &admin,
        json!({"slug": "cta", "kind": "block", "fields": [
            {"name": "tag", "type": "relationship", "relationTo": "tags", "filterOptions": hidden}
        ]}),
    )
    .await;
    let admins = json!({"role": ["admin"]});
    schema(
        &admin,
        json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text"},
            {"name": "tag", "type": "relationship", "relationTo": "tags", "filterOptions": hidden},
            {"name": "anyTag", "type": "relationship", "relationTo": "tags"},
            {"name": "either", "type": "relationship", "relationTo": ["tags", "topics"],
             "filterOptions": live},
            {"name": "meta", "type": "group", "fields": [
                {"name": "tag", "type": "relationship", "relationTo": "tags", "filterOptions": live}
            ]},
            {"name": "rows", "type": "array", "fields": [
                {"name": "tags", "type": "relationship", "relationTo": "tags", "hasMany": true,
                 "filterOptions": live}
            ]},
            {"name": "layout", "type": "blocks", "blocks": [
                {"slug": "pick", "fields": [
                    {"name": "tag", "type": "relationship", "relationTo": "tags",
                     "filterOptions": hidden}
                ]},
                {"slug": "other", "fields": [
                    {"name": "tag", "type": "relationship", "relationTo": "tags",
                     "filterOptions": live}
                ]}
            ]},
            {"type": "tabs", "tabs": [
                {"name": "seo", "label": "SEO", "fields": [
                    {"name": "tag", "type": "relationship", "relationTo": "tags",
                     "filterOptions": live}
                ]},
                {"label": "Plain", "fields": [
                    {"name": "flatTag", "type": "relationship", "relationTo": "tags",
                     "filterOptions": live}
                ]}
            ]},
            {"name": "adminTag", "type": "relationship", "relationTo": "tags",
             "filterOptions": live, "access": {"read": {"role": ["admin"]}}},
            // Read by all, written by Admins only, directly or through its group.
            {"name": "lockedTag", "type": "relationship", "relationTo": "tags",
             "filterOptions": live, "access": {"create": admins, "update": admins}},
            // Writable by the Editor one way only: either way will do.
            {"name": "createOnly", "type": "relationship", "relationTo": "tags",
             "filterOptions": live, "access": {"update": admins}},
            {"name": "updateOnly", "type": "relationship", "relationTo": "tags",
             "filterOptions": live, "access": {"create": admins}},
            {"name": "locked", "type": "group", "access": {"create": admins, "update": admins},
             "fields": [
                {"name": "tag", "type": "relationship", "relationTo": "tags", "filterOptions": live}
            ]},
            {"type": "row", "fields": [
                {"type": "collapsible", "label": "More", "fields": [
                    {"name": "rowTag", "type": "relationship", "relationTo": "tags",
                     "filterOptions": hidden}
                ]}
            ]},
            {"name": "shared", "type": "blocks", "blocks": [{"blockRef": "cta"}]},
            {"name": "body", "type": "richText", "relationTo": ["media"],
             "blocks": [{"slug": "quote", "fields": [
                {"name": "tag", "type": "relationship", "relationTo": "tags", "filterOptions": live}
             ]}],
             "upload": {"collections": {"media": {"fields": [
                {"name": "credit", "type": "relationship", "relationTo": "tags",
                 "filterOptions": hidden}
             ]}}}}
        ]}),
    )
    .await;
    let mut tags = Vec::new();
    for (name, state, secret) in [
        ("a", "live", "yes"),
        ("b", "live", "no"),
        ("c", "old", "yes"),
        ("d", "old", "no"),
    ] {
        let tag = ok(
            &admin,
            "POST",
            "/api/tags",
            json!({"name": name, "state": state, "secret": secret}),
        )
        .await;
        tags.push(tag["id"].clone());
    }
    let editor = common::app_as(pool, "ed@example.com", "editor").await;
    (admin, editor, tags)
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_list_offers_only_what_the_field_takes(pool: PgPool) {
    let (_, editor, t) = setup(&pool).await;
    let (a, b, c) = (&t[0], &t[1], &t[2]);
    let list = |field: &str| format!("/api/tags?linkedFrom=posts.{field}");
    assert_eq!(ids(&editor, &list("tag")).await, set(&[a, c]));
    assert_eq!(ids(&editor, &list("either")).await, set(&[a, b]));
    assert_eq!(ids(&editor, &list("meta.tag")).await, set(&[a, b]));
    assert_eq!(ids(&editor, &list("rows.tags")).await, set(&[a, b]));
    assert_eq!(ids(&editor, &list("layout.pick.tag")).await, set(&[a, c]));
    assert_eq!(ids(&editor, &list("layout.other.tag")).await, set(&[a, b]));
    assert_eq!(ids(&editor, &list("seo.tag")).await, set(&[a, b]));
    assert_eq!(ids(&editor, &list("flatTag")).await, set(&[a, b]));
    assert_eq!(ids(&editor, &list("rowTag")).await, set(&[a, c]));
    assert_eq!(ids(&editor, &list("createOnly")).await, set(&[a, b]));
    assert_eq!(ids(&editor, &list("updateOnly")).await, set(&[a, b]));
    assert_eq!(ids(&editor, &list("shared.cta.tag")).await, set(&[a, c]));
    assert_eq!(ids(&editor, &list("body.quote.tag")).await, set(&[a, b]));
    assert_eq!(
        ids(&editor, &list("body.@media.credit")).await,
        set(&[a, c])
    );
    // No filter: everything readable.
    assert_eq!(ids(&editor, &list("anyTag")).await.len(), 4);
    // Without it, the Editor sees every tag.
    assert_eq!(ids(&editor, "/api/tags").await.len(), 4);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn it_works_with_where_sort_limit_and_paging(pool: PgPool) {
    let (_, editor, t) = setup(&pool).await;
    let (a, b) = (&t[0], &t[1]);
    let base = "/api/tags?linkedFrom=posts.meta.tag";
    let found = ids(&editor, &format!("{base}&where[name][like]=b")).await;
    assert_eq!(found, set(&[b]));
    let found = ids(&editor, &format!("{base}&where[state][equals]=old")).await;
    assert!(found.is_empty());
    let res = send(&editor, "GET", &format!("{base}&sort=-name&limit=1"), None).await;
    assert_eq!(res.json["docs"][0]["id"], *b, "{}", res.json);
    assert_eq!(res.json["hasNextPage"], true);
    let page2 = ids(&editor, &format!("{base}&sort=-name&limit=1&page=2")).await;
    assert_eq!(page2, set(&[a]));
    let cursor = res.json["nextCursor"].as_str().unwrap().to_owned();
    let next = format!("{base}&sort=-name&limit=1&after={cursor}");
    let res = send(&editor, "GET", &next, None).await;
    assert_eq!(res.json["docs"][0]["id"], *a, "{}", res.json);
    assert_eq!(res.json["hasNextPage"], false);
    let res = send(&editor, "GET", &format!("{base}&count=true"), None).await;
    assert_eq!(res.json["totalDocs"], 2);
}

/// For each tag and each field place, the list holds it exactly when a save takes it.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_list_and_the_save_agree(pool: PgPool) {
    let (_, editor, tags) = setup(&pool).await;
    let one = |id: &Value| id.clone();
    let poly = |id: &Value| json!({"relationTo": "tags", "value": id});
    type Body = Box<dyn Fn(Value) -> Value>;
    let cases: Vec<(&str, Body)> = vec![
        ("tag", Box::new(move |v| json!({"tag": one(&v)}))),
        ("either", Box::new(move |v| json!({"either": poly(&v)}))),
        ("meta.tag", Box::new(|v| json!({"meta": {"tag": v}}))),
        ("rows.tags", Box::new(|v| json!({"rows": [{"tags": [v]}]}))),
        (
            "layout.pick.tag",
            Box::new(|v| json!({"layout": [{"blockType": "pick", "tag": v}]})),
        ),
        (
            "layout.other.tag",
            Box::new(|v| json!({"layout": [{"blockType": "other", "tag": v}]})),
        ),
        ("seo.tag", Box::new(|v| json!({"seo": {"tag": v}}))),
        ("flatTag", Box::new(|v| json!({"flatTag": v}))),
        ("rowTag", Box::new(|v| json!({"rowTag": v}))),
        (
            "shared.cta.tag",
            Box::new(|v| json!({"shared": [{"blockType": "cta", "tag": v}]})),
        ),
        (
            "body.quote.tag",
            Box::new(|v| {
                let fields = json!({"tag": v});
                let node =
                    json!({"type": "block", "attrs": {"blockType": "quote", "fields": fields}});
                json!({"body": {"type": "doc", "content": [node]}})
            }),
        ),
    ];
    for (field, body) in cases {
        let listed = ids(&editor, &format!("/api/tags?linkedFrom=posts.{field}")).await;
        for tag in &tags {
            let res = send(
                &editor,
                "POST",
                "/api/posts",
                Some(&body(tag.clone()).to_string()),
            )
            .await;
            let saved = res.status == 201;
            assert!(saved || res.status == 422, "{field}: {}", res.json);
            let id = tag.as_str().unwrap();
            assert_eq!(saved, listed.contains(id), "{field}, {id}: {}", res.json);
        }
    }
}

/// The list reads the copy the save checks: a collection with drafts links to drafts, one
/// without to what's published.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn drafts_list_what_a_draft_links_to(pool: PgPool) {
    let admin = common::admin_app(pool.clone()).await;
    let live = json!({"state": {"equals": "live"}});
    schema(
        &admin,
        json!({"slug": "tags", "versions": {"drafts": true},
               "fields": [{"name": "state", "type": "text"}]}),
    )
    .await;
    for (slug, drafts) in [("notes", false), ("pages", true)] {
        schema(
            &admin,
            json!({"slug": slug, "versions": {"drafts": drafts}, "fields": [
                {"name": "tag", "type": "relationship", "relationTo": "tags", "filterOptions": live}
            ]}),
        )
        .await;
    }
    let tag = |first: &'static str, then: Option<&'static str>| {
        let admin = admin.clone();
        async move {
            let id = ok(&admin, "POST", "/api/tags", json!({"state": first})).await["id"].clone();
            let at = format!("/api/tags/{}", id.as_str().unwrap());
            if let Some(then) = then {
                ok(&admin, "POST", &format!("{at}/publish"), json!(null)).await;
                ok(&admin, "PATCH", &at, json!({"state": then})).await;
            }
            id
        }
    };
    // Published live, its draft old; only a draft, live; published old, its draft live.
    let a = tag("live", Some("old")).await;
    let b = tag("live", None).await;
    let c = tag("old", Some("live")).await;
    let editor = common::app_as(&pool, "ed@example.com", "editor").await;
    let published = ids(&editor, "/api/tags?linkedFrom=notes.tag").await;
    assert_eq!(published, set(&[&a]));
    let drafts = ids(&editor, "/api/tags?linkedFrom=pages.tag&draft=true").await;
    assert_eq!(drafts, set(&[&b, &c]));
    for (slug, listed) in [("notes", &published), ("pages", &drafts)] {
        for t in [&a, &b, &c] {
            let body = json!({"tag": t}).to_string();
            let res = send(&editor, "POST", &format!("/api/{slug}"), Some(&body)).await;
            let id = t.as_str().unwrap();
            assert_eq!(
                res.status == 201,
                listed.contains(id),
                "{slug}, {id}: {}",
                res.json
            );
        }
    }
}

/// A global's link field narrows a list as a collection's does.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_globals_field_narrows_too(pool: PgPool) {
    let (admin, _, t) = setup(&pool).await;
    schema(
        &admin,
        json!({"slug": "site", "kind": "global", "fields": [
            {"name": "tag", "type": "relationship", "relationTo": "tags",
             "filterOptions": {"state": {"equals": "live"}}}
        ]}),
    )
    .await;
    // A router started now has the global in its cache.
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    let editor = common::signed_in(app, "ed@example.com").await;
    let found = ids(&editor, "/api/tags?linkedFrom=site.tag").await;
    assert_eq!(found, set(&[&t[0], &t[1]]));
    // A Viewer reads the global but can't change it.
    let viewer = common::app_as(&pool, "v@example.com", "viewer").await;
    let refused_global = refused(&viewer, "/api/tags?linkedFrom=site.tag").await;
    let missing = refused(&viewer, "/api/tags?linkedFrom=nowhere.tag").await;
    assert_eq!(refused_global.replace("site", "nowhere"), missing);
}

/// A collection or field the caller can't see answers as one that isn't there, and a
/// field that doesn't link to the list's collection is refused the same way.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn hidden_and_missing_are_refused_alike(pool: PgPool) {
    let (admin, _, _) = setup(&pool).await;
    schema(
        &admin,
        json!({"slug": "vault", "access": {"read": {"role": ["admin"]}}, "fields": [
            {"name": "tag", "type": "relationship", "relationTo": "tags",
             "filterOptions": {"state": {"equals": "live"}}}
        ]}),
    )
    .await;
    // A router started now has `vault` in its cache, so the Editor's 400 is its rules'.
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    let editor = common::signed_in(app, "ed@example.com").await;
    let get = |q: &str| format!("/api/tags?linkedFrom={q}");
    let hidden = refused(&editor, &get("vault.tag")).await;
    let missing = refused(&editor, &get("nowhere.tag")).await;
    assert_eq!(
        hidden.replace("vault", "X"),
        missing.replace("nowhere", "X"),
        "{hidden} / {missing}"
    );
    // The Admin reads it.
    assert_eq!(ids(&admin, &get("vault.tag")).await.len(), 2);

    let message = |path: &str| {
        format!(
            "`linkedFrom`: `posts` has no relationship or upload field `{path}` that links to `tags`"
        )
    };
    for path in [
        "adminTag",    // hidden from the Editor
        "nothing",     // not there
        "title",       // not a link
        "meta",        // a group
        "rows.0.tags", // a data path, not the field's
        "layout.tag",  // no block type
        "seo",         // a tab
        "lockedTag",   // read, but not written, by the Editor
        "locked.tag",  // held by a group the Editor can't write
    ] {
        assert_eq!(
            refused(&editor, &get(&format!("posts.{path}"))).await,
            message(path)
        );
    }
    // It links elsewhere: one target of a list `relationTo` is `topics`, but `tag` isn't.
    let res = refused(&editor, "/api/topics?linkedFrom=posts.tag").await;
    assert!(res.contains("links to `topics`"), "{res}");
    let live = ok(&admin, "POST", "/api/topics", json!({"state": "live"})).await;
    ok(&admin, "POST", "/api/topics", json!({"state": "old"})).await;
    let found = ids(&admin, "/api/topics?linkedFrom=posts.either").await;
    assert_eq!(found, set(&[&live["id"]]));
    // The Admin is shown `adminTag`, and writes the locked ones.
    for path in ["adminTag", "lockedTag", "locked.tag"] {
        assert_eq!(ids(&admin, &get(&format!("posts.{path}"))).await.len(), 2);
    }

    for q in ["posts", "", ".tag"] {
        let res = send(&editor, "GET", &get(q), None).await;
        assert_problem(&res, 400);
    }
    let res = send(
        &editor,
        "GET",
        "/api/tags?linkedFrom=posts.tag&linkedFrom=posts.either",
        None,
    )
    .await;
    assert_problem(&res, 400);
}

/// The list stays under the target's read rules: the filter only narrows it.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn it_shows_nothing_the_caller_cant_read(pool: PgPool) {
    let admin = common::admin_app(pool.clone()).await;
    schema(
        &admin,
        json!({"slug": "people", "access": {"read": {"role": ["admin"]}},
               "fields": [{"name": "name", "type": "text"}]}),
    )
    .await;
    schema(
        &admin,
        json!({"slug": "tags", "access": {"read": {"public": {"equals": true}}}, "fields": [
            {"name": "public", "type": "checkbox"},
            {"name": "owner", "type": "relationship", "relationTo": "people"}
        ]}),
    )
    .await;
    schema(
        &admin,
        json!({"slug": "posts", "fields": [
            {"name": "tag", "type": "relationship", "relationTo": "tags",
             "filterOptions": {"owner.name": {"equals": "Ann"}}}
        ]}),
    )
    .await;
    let ann = ok(&admin, "POST", "/api/people", json!({"name": "Ann"})).await["id"].clone();
    let open = ok(
        &admin,
        "POST",
        "/api/tags",
        json!({"public": true, "owner": ann}),
    )
    .await;
    ok(
        &admin,
        "POST",
        "/api/tags",
        json!({"public": false, "owner": ann}),
    )
    .await;
    assert_eq!(ids(&admin, "/api/tags?linkedFrom=posts.tag").await.len(), 2);
    // The Editor can't read people, so a filter through them matches nothing for them, as
    // their save of the same link would be refused.
    let editor = common::app_as(&pool, "ed@example.com", "editor").await;
    assert!(
        ids(&editor, "/api/tags?linkedFrom=posts.tag")
            .await
            .is_empty()
    );
    let body = json!({"tag": open["id"]}).to_string();
    let res = send(&editor, "POST", "/api/posts", Some(&body)).await;
    assert_problem(&res, 422);
    // Signed out, the open tag is readable, but they can't save a post, so they may not ask.
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    assert_eq!(ids(&anon, "/api/tags").await.len(), 1);
    refused(&anon, "/api/tags?linkedFrom=posts.tag").await;
}

/// Only a caller who could save the link learns what its filter takes: someone who can
/// read posts but not write them gets the 400 a missing collection gets, so they can't
/// learn which tags hold `secret = yes`, nor which link fields exist.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn only_a_caller_who_could_save_the_link_may_ask(pool: PgPool) {
    let (admin, editor, _) = setup(&pool).await;
    let missing = refused(&editor, "/api/tags?linkedFrom=nowhere.tag").await;
    let same = |detail: String| assert_eq!(detail.replace("posts", "nowhere"), missing);

    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    assert_eq!(ids(&anon, "/api/tags").await.len(), 4);
    same(refused(&anon, "/api/tags?linkedFrom=posts.tag").await);
    same(refused(&anon, "/api/tags?linkedFrom=posts.nothing").await);

    let viewer = common::app_as(&pool, "v@example.com", "viewer").await;
    assert_eq!(ids(&viewer, "/api/tags").await.len(), 4);
    same(refused(&viewer, "/api/tags?linkedFrom=posts.tag").await);

    // A key acts within its scopes: without posts:write it can't save the link.
    let key = |scopes: Value| {
        let admin = admin.clone();
        async move {
            let body = json!({"name": "k", "scopes": scopes});
            ok(&admin, "POST", "/api/auth/keys", body).await["key"]
                .as_str()
                .unwrap()
                .to_owned()
        }
    };
    let reader = common::with_key(anon.clone(), &key(json!(["tags:read", "posts:read"])).await);
    same(refused(&reader, "/api/tags?linkedFrom=posts.tag").await);
    let writer = key(json!(["tags:read", "posts:read", "posts:write"])).await;
    let writer = common::with_key(anon.clone(), &writer);
    assert_eq!(
        ids(&writer, "/api/tags?linkedFrom=posts.tag").await.len(),
        2
    );
}

/// `users` is listed only by those who manage users, linkedFrom or not.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn users_are_listed_only_by_those_who_manage_them(pool: PgPool) {
    let admin = common::admin_app(pool.clone()).await;
    schema(
        &admin,
        json!({"slug": "posts", "fields": [
            {"name": "reviewer", "type": "relationship", "relationTo": "users",
             "filterOptions": {"name": {"equals": "editor"}}}
        ]}),
    )
    .await;
    let editor = common::app_as(&pool, "ed@example.com", "editor").await;
    let found = ids(&admin, "/api/users?linkedFrom=posts.reviewer").await;
    assert_eq!(found.len(), 1, "{found:?}");
    let res = send(&editor, "GET", "/api/users?linkedFrom=posts.reviewer", None).await;
    assert_problem(&res, 403);
}

/// A filter that no longer fits its target (stored before today's checks) matches nothing,
/// at save and in the list.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_filter_that_no_longer_fits_lists_nothing(pool: PgPool) {
    let admin = common::admin_app(pool.clone()).await;
    schema(
        &admin,
        json!({"slug": "tags", "fields": [{"name": "name", "type": "text"}]}),
    )
    .await;
    schema(
        &admin,
        json!({"slug": "posts", "fields": [
            {"name": "tag", "type": "relationship", "relationTo": "tags",
             "filterOptions": {"name": {"equals": "a"}}}
        ]}),
    )
    .await;
    let tag = ok(&admin, "POST", "/api/tags", json!({"name": "a"})).await["id"].clone();
    assert_eq!(ids(&admin, "/api/tags?linkedFrom=posts.tag").await.len(), 1);
    // Straight into the stored schema, past the checks a save would run now.
    sqlx::query(
        r#"UPDATE collections SET schema = jsonb_set(schema, '{fields,0,filterOptions}',
           '{"gone": {"equals": "a"}}') WHERE slug = 'posts'"#,
    )
    .execute(&pool)
    .await
    .unwrap();
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    let admin = common::signed_in(app, common::ADMIN).await;
    assert!(
        ids(&admin, "/api/tags?linkedFrom=posts.tag")
            .await
            .is_empty()
    );
    let body = json!({"tag": tag}).to_string();
    let res = send(&admin, "POST", "/api/posts", Some(&body)).await;
    assert_problem(&res, 422);
}

/// A field this server hasn't heard of yet is found: a miss reads the schemas again, hidden
/// or missing alike.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_miss_reads_the_schemas_again(pool: PgPool) {
    let (_, editor, t) = setup(&pool).await;
    // Saved as a save would, but straight into the table, so no server is told and every
    // cache is behind.
    sqlx::query(
        r#"UPDATE collections SET schema = jsonb_set(schema, '{fields}', schema->'fields' ||
           '[{"name": "newTag", "type": "relationship", "relationTo": "tags",
              "filterOptions": {"state": {"equals": "live"}}}]'),
           schema_version = schema_version + 1, updated_at = now() WHERE slug = 'posts'"#,
    )
    .execute(&pool)
    .await
    .unwrap();
    let found = ids(&editor, "/api/tags?linkedFrom=posts.newTag").await;
    assert_eq!(found, set(&[&t[0], &t[1]]));
}

/// Catching up refuses as before: a field just added that the caller can't see, or can't
/// write, is still a miss; and a filter naming a field the target just gained parses.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn catching_up_still_refuses_and_sees_the_new_target(pool: PgPool) {
    let (admin, editor, _) = setup(&pool).await;
    let admins = r#"{"role": ["admin"]}"#;
    let bump = |slug: &'static str, fields: String| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "UPDATE collections SET schema = jsonb_set(schema, '{fields}',
                 schema->'fields' || $1::jsonb), schema_version = schema_version + 1,
                 updated_at = now() WHERE slug = $2",
            )
            .bind(fields)
            .bind(slug)
            .execute(&pool)
            .await
            .unwrap()
        }
    };
    // Tags first, as two saves must go: posts' save checks `newFresh`'s filterOptions
    // against tags, and refuses them until tags has `fresh`. A reload reads every schema
    // in one query, so none can hold posts' new fields without tags' new one.
    bump("tags", r#"[{"name": "fresh", "type": "text"}]"#.into()).await;
    // The admin's server reloads between the two: a miss catches it up to tags alone.
    refused(&admin, "/api/tags?linkedFrom=posts.newFresh").await;
    bump(
        "posts",
        format!(
            r#"[{{"name": "newHidden", "type": "relationship", "relationTo": "tags",
                 "access": {{"read": {admins}}}}},
               {{"name": "newLocked", "type": "relationship", "relationTo": "tags",
                 "access": {{"create": {admins}, "update": {admins}}}}},
               {{"name": "newFresh", "type": "relationship", "relationTo": "tags",
                 "filterOptions": {{"fresh": {{"exists": false}}}}}}]"#
        ),
    )
    .await;
    // The editor's server is behind on posts, and on tags too unless its listener
    // reloaded between the writes. No tag has `fresh`, so all match; against the stale
    // tags, the filter wouldn't parse and would match none.
    let found = ids(&editor, "/api/tags?linkedFrom=posts.newFresh").await;
    assert_eq!(found.len(), 4);
    let found = ids(&admin, "/api/tags?linkedFrom=posts.newFresh").await;
    assert_eq!(found.len(), 4);
    let message = |path: &str| {
        format!(
            "`linkedFrom`: `posts` has no relationship or upload field `{path}` that links to `tags`"
        )
    };
    for path in ["newHidden", "newLocked"] {
        let url = format!("/api/tags?linkedFrom=posts.{path}");
        assert_eq!(refused(&editor, &url).await, message(path));
        assert_eq!(ids(&admin, &url).await.len(), 4, "{path}");
    }
}

/// An update replaces a list whole, so a field in an array is writable only when every
/// field in the array is: the save refuses the rest, and so does `linkedFrom`.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_list_the_caller_cant_replace_is_refused(pool: PgPool) {
    let (admin, _, t) = setup(&pool).await;
    let admins = json!({"role": ["admin"]});
    schema(
        &admin,
        json!({"slug": "notes", "access": {"create": admins}, "fields": [
            {"name": "rows", "type": "array", "fields": [
                {"name": "tag", "type": "relationship", "relationTo": "tags",
                 "filterOptions": {"secret": {"equals": "yes"}}},
                {"name": "note", "type": "text", "access": {"update": admins}}
            ]}
        ]}),
    )
    .await;
    let note = ok(&admin, "POST", "/api/notes", json!({"rows": []})).await;
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    let editor = common::signed_in(app, "ed@example.com").await;
    let url = format!("/api/notes/{}", note["id"].as_str().unwrap());
    let body = json!({"rows": [{"tag": t[0]}]}).to_string();
    let res = send(&editor, "PATCH", &url, Some(&body)).await;
    assert_problem(&res, 403);
    let detail = refused(&editor, "/api/tags?linkedFrom=notes.rows.tag").await;
    assert!(detail.contains("field `rows.tag`"), "{detail}");
    assert_eq!(
        ids(&admin, "/api/tags?linkedFrom=notes.rows.tag")
            .await
            .len(),
        2
    );
}

/// Profiles are written through the users routes: by those who manage users, and by
/// anyone signed in for their own.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_users_field_is_for_those_who_could_save_a_profile(pool: PgPool) {
    let (admin, editor, _) = setup(&pool).await;
    let users = ok(&admin, "GET", "/api/admin/collections/users", json!(null)).await;
    let mut users = users["schema"].clone();
    let fields = users["fields"].as_array_mut().unwrap();
    fields.push(
        json!({"name": "fav", "type": "relationship", "relationTo": "tags",
                       "filterOptions": {"state": {"equals": "live"}}}),
    );
    fields.push(
        json!({"name": "badge", "type": "relationship", "relationTo": "tags",
                       "access": {"update": {"role": ["admin"]}}}),
    );
    ok(
        &admin,
        "PUT",
        "/api/admin/collections/users",
        json!({"schema": users}),
    )
    .await;
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    let editor2 = common::signed_in(app, "ed@example.com").await;
    drop(editor);
    assert_eq!(ids(&admin, "/api/tags?linkedFrom=users.fav").await.len(), 2);
    assert_eq!(
        ids(&admin, "/api/tags?linkedFrom=users.badge").await.len(),
        4
    );
    // Their own profile's `fav` is theirs to change; `badge` isn't.
    assert_eq!(
        ids(&editor2, "/api/tags?linkedFrom=users.fav").await.len(),
        2
    );
    refused(&editor2, "/api/tags?linkedFrom=users.badge").await;
    // Signed out, nobody's.
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    let detail = refused(&anon, "/api/tags?linkedFrom=users.fav").await;
    assert!(
        detail.contains("no collection or global `users`"),
        "{detail}"
    );
}
