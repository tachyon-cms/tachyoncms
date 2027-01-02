mod common;

use axum::Router;
use common::{admin_app, app_as, assert_problem, send};
use serde_json::{Value, json};
use sqlx::PgPool;

/// An Admin who has made `posts` and the `settings` global, with one post of their own.
async fn site(pool: &PgPool) -> (Router, String) {
    let admin = admin_app(pool.clone()).await;
    for schema in [
        json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]}),
        json!({"slug": "settings", "kind": "global", "fields": [{"name": "name", "type": "text"}]}),
    ] {
        let res = send(
            &admin,
            "POST",
            "/api/admin/collections",
            Some(&schema.to_string()),
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    let post = send(
        &admin,
        "POST",
        "/api/posts",
        Some(r#"{"title": "admin's"}"#),
    )
    .await;
    (admin, post.json["id"].as_str().unwrap().to_owned())
}

fn status(res: &common::Res) -> u16 {
    res.status.as_u16()
}

async fn try_everything(app: &Router, post: &str) -> Vec<u16> {
    vec![
        status(&send(app, "GET", "/api/posts", None).await),
        status(&send(app, "GET", &format!("/api/posts/{post}"), None).await),
        status(&send(app, "POST", "/api/posts", Some(r#"{"title": "new"}"#)).await),
        status(
            &send(
                app,
                "PATCH",
                &format!("/api/posts/{post}"),
                Some(r#"{"title": "x"}"#),
            )
            .await,
        ),
        status(
            &send(
                app,
                "PATCH",
                "/api/globals/settings",
                Some(r#"{"name": "x"}"#),
            )
            .await,
        ),
        status(&send(app, "GET", "/api/admin/collections", None).await),
        status(
            &send(
                app,
                "POST",
                "/api/admin/collections",
                Some(&json!({"slug": "more", "fields": []}).to_string()),
            )
            .await,
        ),
    ]
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn anonymous_reads_but_cant_write(pool: PgPool) {
    let (_, post) = site(&pool).await;
    let anon = tachyon_api::router(pool).await.unwrap();
    assert_eq!(
        try_everything(&anon, &post).await,
        [200, 200, 401, 401, 401, 401, 401]
    );
    assert_eq!(
        send(&anon, "GET", "/api/globals/settings", None)
            .await
            .status,
        200
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn viewers_read_only(pool: PgPool) {
    let (_, post) = site(&pool).await;
    let viewer = app_as(&pool, "v@example.com", "viewer").await;
    assert_eq!(
        try_everything(&viewer, &post).await,
        [200, 200, 403, 403, 403, 200, 403]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn authors_edit_only_their_own(pool: PgPool) {
    let (_, admins_post) = site(&pool).await;
    let author = app_as(&pool, "a@example.com", "author").await;
    let mine = send(&author, "POST", "/api/posts", Some(r#"{"title": "mine"}"#)).await;
    assert_eq!(mine.status, 201, "{}", mine.json);
    let mine = mine.json["id"].as_str().unwrap();
    assert_eq!(
        send(
            &author,
            "PATCH",
            &format!("/api/posts/{mine}"),
            Some(r#"{"title": "edited"}"#)
        )
        .await
        .status,
        200
    );
    let theirs = send(
        &author,
        "PATCH",
        &format!("/api/posts/{admins_post}"),
        Some(r#"{"title": "x"}"#),
    )
    .await;
    assert_problem(&theirs, 403);
    assert_eq!(
        theirs.json["detail"],
        "You can only change documents you created."
    );
    assert_problem(
        &send(
            &author,
            "DELETE",
            &format!("/api/posts/{admins_post}"),
            None,
        )
        .await,
        403,
    );
    assert_problem(
        &send(
            &author,
            "PATCH",
            "/api/globals/settings",
            Some(r#"{"name": "x"}"#),
        )
        .await,
        403,
    );
    assert_eq!(
        send(&author, "DELETE", &format!("/api/posts/{mine}"), None)
            .await
            .status,
        204
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn editors_edit_everything_but_schemas(pool: PgPool) {
    let (_, post) = site(&pool).await;
    let editor = app_as(&pool, "e@example.com", "editor").await;
    assert_eq!(
        try_everything(&editor, &post).await,
        [200, 200, 201, 200, 200, 200, 403]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn created_by_and_updated_by_are_filled(pool: PgPool) {
    let (admin, post) = site(&pool).await;
    let editor_id = common::add_user(&pool, "e@example.com", "editor").await;
    let editor = common::signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "e@example.com",
    )
    .await;
    send(
        &editor,
        "PATCH",
        &format!("/api/posts/{post}"),
        Some(r#"{"title": "edited"}"#),
    )
    .await;
    let row: (Option<uuid::Uuid>, Option<uuid::Uuid>) =
        sqlx::query_as("SELECT created_by, updated_by FROM documents WHERE id = $1::uuid")
            .bind(&post)
            .fetch_one(&pool)
            .await
            .unwrap();
    let me = send(&admin, "GET", "/api/auth/me", None).await;
    let admin_id: uuid::Uuid = me.json["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(row, (Some(admin_id), Some(editor_id)));
    let _: Value = me.json;
}

/// The API with `allow_id_on_create` set as given, signed in as `email` when one is named.
async fn ids_app(pool: &PgPool, on: bool, email: Option<&str>) -> Router {
    let options = tachyon_api::Options {
        allow_id_on_create: on,
        ..Default::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    match email {
        Some(email) => common::signed_in(app, email).await,
        None => app,
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn access_shows_allow_id_on_create_both_ways_to_a_creator(pool: PgPool) {
    let _ = site(&pool).await;
    common::add_user(&pool, "e@example.com", "editor").await;
    for on in [true, false] {
        let editor = ids_app(&pool, on, Some("e@example.com")).await;
        let res = send(&editor, "GET", "/api/access", None).await;
        assert_eq!(res.status, 200, "{}", res.json);
        assert_eq!(res.json["collections"]["posts"]["create"], true);
        assert_eq!(res.json["allowIDOnCreate"], on, "{}", res.json);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn allow_id_on_create_is_omitted_for_signed_out_and_read_only_keys(pool: PgPool) {
    let (admin, _) = site(&pool).await;
    let key = send(
        &admin,
        "POST",
        "/api/auth/keys",
        Some(&json!({"name": "site", "scopes": ["posts:read"]}).to_string()),
    )
    .await;
    assert_eq!(key.status, 201, "{}", key.json);
    let key = key.json["key"].as_str().unwrap().to_owned();
    common::add_user(&pool, "v@example.com", "viewer").await;
    let callers = [
        ids_app(&pool, true, None).await,
        common::with_key(ids_app(&pool, true, None).await, &key),
        ids_app(&pool, true, Some("v@example.com")).await,
    ];
    for app in &callers {
        let res = send(app, "GET", "/api/access", None).await;
        assert_eq!(res.status, 200, "{}", res.json);
        let body = res.json.as_object().unwrap();
        assert!(!body.contains_key("allowIDOnCreate"), "{}", res.json);
    }
}

/// No key scope opens `users` without content create too (only `admin` does), so a role
/// that manages users but only reads content is the caller whose one create is on users.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn allow_id_on_create_shows_where_the_only_create_is_on_users(pool: PgPool) {
    let (admin, _) = site(&pool).await;
    let role = json!({"slug": "people", "name": "People",
        "abilities": {"content": "read", "schemas": false, "users": true}});
    let res = send(&admin, "POST", "/api/admin/roles", Some(&role.to_string())).await;
    assert_eq!(res.status, 201, "{}", res.json);
    common::add_user(&pool, "p@example.com", "people").await;
    let people = ids_app(&pool, true, Some("p@example.com")).await;
    let res = send(&people, "GET", "/api/access", None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["collections"]["posts"]["create"], false);
    assert_eq!(res.json["collections"]["users"]["create"], true);
    assert_eq!(res.json["allowIDOnCreate"], true, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn authors_edit_only_their_own_with_a_read_rule(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let schema = json!({
        "slug": "posts",
        "access": {
            "read": {
                "title": { "not_equals": "hidden" }
            }
        },
        "fields": [
            { "name": "title", "type": "text" }
        ]
    });
    let res = send(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(&schema.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);

    let alice = app_as(&pool, "alice@example.com", "author").await;
    let bob = app_as(&pool, "bob@example.com", "author").await;

    let visible = send(
        &alice,
        "POST",
        "/api/posts",
        Some(r#"{"title": "visible"}"#),
    )
    .await;
    assert_eq!(visible.status, 201, "{}", visible.json);
    let visible = visible.json["id"].as_str().unwrap();
    let visible_uri = format!("/api/posts/{visible}");

    let hidden = send(&admin, "POST", "/api/posts", Some(r#"{"title": "hidden"}"#)).await;
    assert_eq!(hidden.status, 201, "{}", hidden.json);
    let hidden = hidden.json["id"].as_str().unwrap();
    let hidden_uri = format!("/api/posts/{hidden}");

    // Bob can read Alice's visible document.
    let read = send(&bob, "GET", &visible_uri, None).await;
    assert_eq!(read.status, 200, "{}", read.json);

    // Alice can still update her own document.
    let edited = send(
        &alice,
        "PATCH",
        &visible_uri,
        Some(r#"{"title": "edited"}"#),
    )
    .await;
    assert_eq!(edited.status, 200, "{}", edited.json);

    // Ownership is the only reason Bob cannot update it.
    let refused = send(
        &bob,
        "PATCH",
        &visible_uri,
        Some(r#"{"title": "changed by Bob"}"#),
    )
    .await;
    assert_problem(&refused, 403);
    assert_eq!(
        refused.json["detail"],
        "You can only change documents you created."
    );

    // A refused update must leave the document unchanged.
    let stored = send(&alice, "GET", &visible_uri, None).await;
    assert_eq!(stored.status, 200, "{}", stored.json);
    assert_eq!(stored.json["title"], "edited");

    // Unreadable documents must remain hidden.
    let read = send(&bob, "GET", &hidden_uri, None).await;
    assert_problem(&read, 404);

    let refused = send(&bob, "PATCH", &hidden_uri, Some(r#"{"title": "changed"}"#)).await;
    assert_problem(&refused, 404);
    assert!(refused.json.get("detail").is_none());

    // A missing document gives the same kind of refusal.
    let missing_uri = format!("/api/posts/{}", uuid::Uuid::new_v4());
    let missing = send(&bob, "PATCH", &missing_uri, Some(r#"{"title": "changed"}"#)).await;
    assert_problem(&missing, 404);

    let without_request_id = |res: &common::Res| {
        let mut body = res.json.clone();
        body.as_object_mut().unwrap().remove("requestId");
        body
    };
    assert_eq!(without_request_id(&refused), without_request_id(&missing));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn other_update_rules_keep_the_generic_refusal(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let schema = json!({
        "slug": "posts",
        "access": {
            "read": {
                "title": { "not_equals": "hidden" }
            },
            "update": {
                "title": { "equals": "editable" }
            }
        },
        "fields": [
            { "name": "title", "type": "text" }
        ]
    });
    let res = send(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(&schema.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);

    let author = app_as(&pool, "author@example.com", "author").await;
    let post = send(
        &author,
        "POST",
        "/api/posts",
        Some(r#"{"title": "locked"}"#),
    )
    .await;
    assert_eq!(post.status, 201, "{}", post.json);
    let id = post.json["id"].as_str().unwrap();
    let uri = format!("/api/posts/{id}");

    // An explicit update rule replaces the default ownership-only restriction.
    // This test guards the existing generic refusal behavior.
    let read = send(&author, "GET", &uri, None).await;
    assert_eq!(read.status, 200, "{}", read.json);

    // The explicit update rule must keep its generic refusal.
    let refused = send(&author, "PATCH", &uri, Some(r#"{"title": "changed"}"#)).await;
    assert_problem(&refused, 403);
    assert_eq!(
        refused.json["detail"],
        "An access rule doesn't let you change this document."
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn authors_publish_only_their_own_documents(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let schema = json!({
        "slug": "posts",
        "versions": {"drafts": true},
        "access": {"publish": {"title": {"not_equals": "blocked"}}},
        "fields": [{"name": "title", "type": "text"}]
    });
    let res = send(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(&schema.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);

    let alice = app_as(&pool, "alice@example.com", "author").await;
    let bob = app_as(&pool, "bob@example.com", "author").await;

    let visible = send(
        &alice,
        "POST",
        "/api/posts",
        Some(r#"{"title": "visible"}"#),
    )
    .await;
    assert_eq!(visible.status, 201, "{}", visible.json);
    let visible = visible.json["id"].as_str().unwrap();

    let hidden = send(&alice, "POST", "/api/posts", Some(r#"{"title": "hidden"}"#)).await;
    assert_eq!(hidden.status, 201, "{}", hidden.json);
    let hidden = hidden.json["id"].as_str().unwrap();

    // An Author may publish their own document.
    let published = send(
        &alice,
        "POST",
        &format!("/api/posts/{visible}/publish"),
        None,
    )
    .await;
    assert_eq!(published.status, 200, "{}", published.json);

    // Bob can read the published copy, but not Alice's unpublished draft.
    assert_eq!(
        send(&bob, "GET", &format!("/api/posts/{visible}"), None)
            .await
            .status,
        200
    );
    assert_problem(
        &send(&bob, "GET", &format!("/api/posts/{hidden}"), None).await,
        404,
    );

    let missing = uuid::Uuid::now_v7().to_string();

    for (id, expected) in [(visible, 403), (hidden, 404), (missing.as_str(), 404)] {
        let batch = json!({
            "documents": [{"collection": "posts", "id": id}]
        })
        .to_string();

        for (uri, body) in [
            (format!("/api/posts/{id}/publish"), None),
            (format!("/api/posts/{id}/unpublish"), None),
            ("/api/publish-batch".to_owned(), Some(batch.as_str())),
        ] {
            let res = send(&bob, "POST", &uri, body).await;
            assert_problem(&res, expected);
            if expected == 403 {
                assert_eq!(
                    res.json["detail"],
                    "You can only change documents you created."
                );
            }
        }
    }

    // The refused operations must not change what is published.
    let live = send(&bob, "GET", &format!("/api/posts/{visible}"), None).await;
    assert_eq!(live.status, 200, "{}", live.json);
    assert_problem(
        &send(&bob, "GET", &format!("/api/posts/{hidden}"), None).await,
        404,
    );
    // The owner can still be refused by the publish rule.
    let edited = send(
        &alice,
        "PATCH",
        &format!("/api/posts/{visible}"),
        Some(r#"{"title": "blocked"}"#),
    )
    .await;
    assert_eq!(edited.status, 200, "{}", edited.json);

    let batch = json!({
        "documents": [{"collection": "posts", "id": visible}]
    })
    .to_string();

    for (uri, body) in [
        (format!("/api/posts/{visible}/publish"), None),
        (format!("/api/posts/{visible}/unpublish"), None),
        ("/api/publish-batch".to_owned(), Some(batch.as_str())),
    ] {
        let res = send(&alice, "POST", &uri, body).await;
        assert_problem(&res, 403);
        assert_eq!(res.json["detail"], "You don't have permission to do this.");
    }

    let live = send(&bob, "GET", &format!("/api/posts/{visible}"), None).await;
    assert_eq!(live.status, 200, "{}", live.json);
    assert_eq!(live.json["title"], "visible");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn access_reports_import_and_export(pool: PgPool) {
    let (admin, _) = site(&pool).await;
    let closed = json!({"slug": "closed", "import": false, "export": false,
                        "fields": [{"name": "title", "type": "text"}]});
    let res = send(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(&closed.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let answers = |app: Router| async move {
        let res = send(&app, "GET", "/api/access", None).await;
        assert_eq!(res.status, 200, "{}", res.json);
        res.json
    };
    let both = |a: &Value, slug: &str| {
        (
            a["collections"][slug]["import"].clone(),
            a["collections"][slug]["export"].clone(),
        )
    };
    let a = answers(admin.clone()).await;
    assert_eq!(both(&a, "posts"), (json!(true), json!(true)));
    assert_eq!(
        both(&a, "closed"),
        (json!(false), json!(false)),
        "the switches are off"
    );
    assert_eq!(
        both(&a, "users"),
        (json!(false), json!(true)),
        "users never import"
    );
    assert!(a["globals"]["settings"].get("import").is_none(), "{a}");
    let viewer = app_as(&pool, "viewer@example.com", "viewer").await;
    let a = answers(viewer).await;
    assert_eq!(
        both(&a, "posts"),
        (json!(false), json!(true)),
        "a viewer reads, writes nothing"
    );
    assert_eq!(
        both(&a, "users").1,
        json!(false),
        "a viewer can't list users: {a}"
    );
    let author = app_as(&pool, "author@example.com", "author").await;
    let a = answers(author).await;
    assert_eq!(both(&a, "posts"), (json!(true), json!(true)));
}
