mod common;

use axum::Router;
use axum::http::Request;
use common::{Res, admin_app, app_as, assert_problem, send, send_with};
use serde_json::{Value, json};
use sqlx::PgPool;

async fn with_key(app: &Router, key: &str, method: &str, uri: &str, body: Option<Value>) -> Res {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {key}"));
    send_with(app, req, body.map(|b| b.to_string()).as_deref()).await
}

async fn site(pool: &PgPool) -> Router {
    let admin = admin_app(pool.clone()).await;
    for slug in ["posts", "pages"] {
        let schema = json!({"slug": slug, "fields": [{"name": "title", "type": "text"}]});
        send(
            &admin,
            "POST",
            "/api/admin/collections",
            Some(&schema.to_string()),
        )
        .await;
    }
    admin
}

async fn make_key(app: &Router, body: Value) -> Res {
    send(app, "POST", "/api/auth/keys", Some(&body.to_string())).await
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn keys_are_shown_once_and_stored_hashed(pool: PgPool) {
    let admin = site(&pool).await;
    let res = make_key(&admin, json!({"name": "website", "scopes": ["posts:read"]})).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.headers["cache-control"], "no-store");
    let key = res.json["key"].as_str().unwrap().to_owned();
    assert!(key.starts_with(&format!("tcy_{}_", res.json["prefix"].as_str().unwrap())));
    let list = send(&admin, "GET", "/api/auth/keys", None).await;
    assert_eq!(list.json["docs"][0]["name"], "website");
    assert!(
        list.json["docs"][0].get("key").is_none(),
        "the secret is never shown again"
    );
    let stored: Vec<u8> = sqlx::query_scalar("SELECT secret_hash FROM api_keys")
        .fetch_one(&pool)
        .await
        .unwrap();
    let secret = key.rsplit('_').next().unwrap();
    assert_ne!(stored, secret.as_bytes());
    assert_eq!(stored.len(), 32, "a SHA-256");
    assert!(list.json["docs"][0]["lastUsedAt"].is_null());
    with_key(&admin, &key, "GET", "/api/posts", None).await;
    let list = send(&admin, "GET", "/api/auth/keys", None).await;
    assert!(list.json["docs"][0]["lastUsedAt"].is_string());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn scopes_narrow_what_a_key_can_do(pool: PgPool) {
    let admin = site(&pool).await;
    let key = make_key(&admin, json!({"name": "site", "scopes": ["posts:read"]}))
        .await
        .json["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    assert_eq!(
        with_key(&anon, &key, "GET", "/api/posts", None)
            .await
            .status,
        200
    );
    assert_problem(&with_key(&anon, &key, "GET", "/api/pages", None).await, 403);
    assert_problem(
        &with_key(
            &anon,
            &key,
            "POST",
            "/api/posts",
            Some(json!({"title": "x"})),
        )
        .await,
        403,
    );
    assert_problem(&with_key(&anon, &key, "GET", "/api/users", None).await, 403);
    let schema = json!({"slug": "more", "fields": []});
    assert_problem(
        &with_key(&anon, &key, "POST", "/api/admin/collections", Some(schema)).await,
        403,
    );

    let writer = make_key(&admin, json!({"name": "w", "scopes": ["posts:write"]}))
        .await
        .json["key"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        with_key(
            &anon,
            &writer,
            "POST",
            "/api/posts",
            Some(json!({"title": "x"}))
        )
        .await
        .status,
        201
    );

    // A key can't make keys, and only a role that manages users can grant the admin scope.
    let res = with_key(
        &anon,
        &writer,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "k", "scopes": ["posts:read"]})),
    )
    .await;
    assert_problem(&res, 403);
    let editor = app_as(&pool, "e@example.com", "editor").await;
    let res = make_key(&editor, json!({"name": "k", "scopes": ["admin"]})).await;
    assert_problem(&res, 403);
    assert_eq!(
        res.json["detail"],
        "Only a role that can manage users can make a key with the admin scope."
    );
    assert_eq!(
        make_key(&editor, json!({"name": "k", "scopes": ["*:write"]}))
            .await
            .status,
        201
    );
    assert_problem(
        &make_key(&editor, json!({"name": "k", "scopes": ["posts:delete"]})).await,
        422,
    );
    assert_problem(
        &make_key(&editor, json!({"name": "", "scopes": ["posts:read"]})).await,
        422,
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn expired_and_revoked_keys_are_refused(pool: PgPool) {
    let admin = site(&pool).await;
    let past = make_key(
        &admin,
        json!({"name": "old", "scopes": ["posts:read"], "expiresAt": "2020-01-01T00:00:00Z"}),
    )
    .await;
    assert_problem(&past, 422);
    let res = make_key(
        &admin,
        json!({"name": "k", "scopes": ["posts:read"], "expiresAt": "2099-01-01T00:00:00Z"}),
    )
    .await;
    let key = res.json["key"].as_str().unwrap().to_owned();
    let id = res.json["id"].as_str().unwrap().to_owned();
    assert_eq!(
        with_key(&admin, &key, "GET", "/api/posts", None)
            .await
            .status,
        200
    );
    sqlx::query("UPDATE api_keys SET expires_at = now() - interval '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    assert_problem(
        &with_key(&admin, &key, "GET", "/api/posts", None).await,
        401,
    );
    sqlx::query("UPDATE api_keys SET expires_at = NULL")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        send(&admin, "DELETE", &format!("/api/auth/keys/{id}"), None)
            .await
            .status,
        204
    );
    assert_problem(
        &with_key(&admin, &key, "GET", "/api/posts", None).await,
        401,
    );
}

/// A key has no session to end: logout refuses it as the other session-only routes do,
/// a 403, not the 401 that tells someone to sign in.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_key_cant_sign_out(pool: PgPool) {
    let admin = site(&pool).await;
    let made = make_key(&admin, json!({"name": "k", "scopes": ["admin"]})).await;
    let key = made.json["key"].as_str().unwrap();
    let res = with_key(&admin, key, "POST", "/api/auth/logout", None).await;
    assert_problem(&res, 403);
    assert_eq!(
        res.json["detail"],
        "Sign out from a signed-in session, not with an API key."
    );
    let anon = tachyon_api::router(pool).await.unwrap();
    assert_problem(&send(&anon, "POST", "/api/auth/logout", None).await, 401);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn rotation_replaces_the_secret(pool: PgPool) {
    let admin = site(&pool).await;
    let res = make_key(&admin, json!({"name": "k", "scopes": ["posts:read"]})).await;
    let (old, id) = (
        res.json["key"].as_str().unwrap().to_owned(),
        res.json["id"].as_str().unwrap().to_owned(),
    );
    let rotated = send(&admin, "POST", &format!("/api/auth/keys/{id}/rotate"), None).await;
    assert_eq!(rotated.status, 201, "{}", rotated.json);
    assert_eq!(rotated.headers["cache-control"], "no-store");
    let new = rotated.json["key"].as_str().unwrap();
    assert_ne!(new, old);
    assert_eq!(rotated.json["name"], "k");
    assert_eq!(rotated.json["scopes"], json!(["posts:read"]));
    assert_problem(
        &with_key(&admin, &old, "GET", "/api/posts", None).await,
        401,
    );
    assert_eq!(
        with_key(&admin, new, "GET", "/api/posts", None)
            .await
            .status,
        200
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_new_password_revokes_every_key(pool: PgPool) {
    let admin = site(&pool).await;
    // Signed in before the Admin's password changes, since it shares the Admin's.
    let ed = app_as(&pool, "ed@example.com", "editor").await;
    let key = make_key(&admin, json!({"name": "mine", "scopes": ["posts:read"]})).await;
    let key = key.json["key"].as_str().unwrap().to_owned();
    assert_eq!(
        with_key(&admin, &key, "GET", "/api/posts", None)
            .await
            .status,
        200
    );
    let change = json!({"current": common::PASSWORD, "new": "another long passphrase"});
    let res = send(
        &admin,
        "POST",
        "/api/auth/password",
        Some(&change.to_string()),
    )
    .await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_problem(
        &with_key(&admin, &key, "GET", "/api/posts", None).await,
        401,
    );
    assert_eq!(
        send(&admin, "GET", "/api/auth/me", None).await.status,
        200,
        "this session stays"
    );

    // An Admin setting someone else's password revokes theirs too.
    let id = send(&ed, "GET", "/api/auth/me", None).await.json["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let key = make_key(&ed, json!({"name": "eds", "scopes": ["posts:read"]})).await;
    let key = key.json["key"].as_str().unwrap().to_owned();
    assert_eq!(
        with_key(&ed, &key, "GET", "/api/posts", None).await.status,
        200
    );
    let reset = json!({"password": "a reset long passphrase"});
    let res = send(
        &admin,
        "PATCH",
        &format!("/api/users/{id}"),
        Some(&reset.to_string()),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_problem(&with_key(&ed, &key, "GET", "/api/posts", None).await, 401);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_password_change_that_fails_part_way_changes_nothing(pool: PgPool) {
    let admin = site(&pool).await;
    let key = make_key(&admin, json!({"name": "mine", "scopes": ["posts:read"]})).await;
    let key = key.json["key"].as_str().unwrap().to_owned();
    // The database refuses the last step: revoking the keys.
    sqlx::query(
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN RAISE EXCEPTION 'the database is failing'; END $$",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("CREATE TRIGGER no_revoke BEFORE UPDATE ON api_keys EXECUTE FUNCTION refuse()")
        .execute(&pool)
        .await
        .unwrap();
    let change = json!({"current": common::PASSWORD, "new": "another long passphrase"});
    let res = send(
        &admin,
        "POST",
        "/api/auth/password",
        Some(&change.to_string()),
    )
    .await;
    assert_problem(&res, 500);
    let stays = json!({"email": common::ADMIN, "password": common::PASSWORD});
    let res = send(&admin, "POST", "/api/auth/login", Some(&stays.to_string())).await;
    assert_eq!(
        res.status, 200,
        "the old password still works: {}",
        res.json
    );
    // Using a key notes it in its row, so let updates through again.
    sqlx::query("DROP TRIGGER no_revoke ON api_keys")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        with_key(&admin, &key, "GET", "/api/posts", None)
            .await
            .status,
        200
    );
}

/// `posts` and `pages`, both with drafts, and the API with a site to share on.
async fn drafted(pool: &PgPool) -> (Router, Router) {
    let admin = admin_app(pool.clone()).await;
    for slug in ["posts", "pages"] {
        let schema = json!({"slug": slug, "versions": {"drafts": true},
                            "fields": [{"name": "title", "type": "text"}]});
        let res = send(
            &admin,
            "POST",
            "/api/admin/collections",
            Some(&schema.to_string()),
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    let options = tachyon_api::Options {
        live_preview: tachyon_api::LivePreviewConfig {
            site_url: Some("https://site.example".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    let site = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    (admin, site)
}

/// A key of whoever `app` is, with `scopes` and any more of `extra`: its secret and ID.
async fn key_of(app: &Router, scopes: &[&str], extra: Value) -> (String, String) {
    let mut body = json!({"name": "k", "scopes": scopes});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let res = make_key(app, body).await;
    assert_eq!(res.status, 201, "{}", res.json);
    (
        res.json["key"].as_str().unwrap().to_owned(),
        res.json["id"].as_str().unwrap().to_owned(),
    )
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_share_key_mints_but_never_publishes(pool: PgPool) {
    let (admin, site) = drafted(&pool).await;
    let editor = app_as(&pool, "ed@example.com", "editor").await;
    let author = app_as(&pool, "au@example.com", "author").await;
    let new = |app: Router| async move {
        let res = send(&app, "POST", "/api/posts", Some(r#"{"title": "t"}"#)).await;
        assert_eq!(res.status, 201, "{}", res.json);
        res.json["id"].as_str().unwrap().to_owned()
    };
    let post = new(editor.clone()).await;
    let share = format!("/api/posts/{post}/share");

    // An Editor's share key mints, and the row records the key.
    let (key, id) = key_of(&editor, &["posts:share"], json!({})).await;
    let res = with_key(&site, &key, "POST", &share, None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let via: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT api_key_id FROM preview_tokens WHERE id = $1::uuid")
            .bind(res.json["id"].as_str().unwrap())
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(via.unwrap().to_string(), id);
    // It still can't publish what it may share.
    for action in ["publish", "unpublish"] {
        let uri = format!("/api/posts/{post}/{action}");
        assert_problem(&with_key(&site, &key, "POST", &uri, None).await, 403);
    }

    // An Author's share key: the owner can't publish, so it can't share.
    let own = new(author.clone()).await;
    let (key, _) = key_of(&author, &["posts:share"], json!({})).await;
    let uri = format!("/api/posts/{own}/share");
    let res = with_key(&site, &key, "POST", &uri, None).await;
    assert_problem(&res, 403);
    assert_eq!(
        res.json["detail"],
        "Only someone who can publish this document can share it."
    );

    // Writing, reading drafts and publishing aren't sharing; sharing elsewhere isn't
    // sharing here. admin_fixtures.rs leans on this for the scope grid's Share column.
    for (scope, detail) in [
        (
            "posts:write",
            "This API key can't share `posts`; it needs the posts:share scope.",
        ),
        (
            "posts:read:drafts",
            "This API key can't share `posts`; it needs the posts:share scope.",
        ),
        (
            "posts:publish",
            "This API key can't share `posts`; it needs the posts:share scope.",
        ),
        (
            "pages:share",
            "This API key can't share `posts`; it needs the posts:share scope.",
        ),
    ] {
        let (key, _) = key_of(&editor, &[scope], json!({})).await;
        let res = with_key(&site, &key, "POST", &share, None).await;
        assert_problem(&res, 403);
        assert_eq!(res.json["detail"], detail, "{scope}");
    }

    // An `admin` key allows what any scope can.
    let (key, _) = key_of(&admin, &["admin"], json!({})).await;
    assert_eq!(
        with_key(&site, &key, "POST", &share, None).await.status,
        201
    );

    // A link never outlasts the key that minted it.
    let ends = common::db_now(&pool).await + time::Duration::days(1);
    let ends = ends
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let (key, _) = key_of(&editor, &["posts:share"], json!({"expiresAt": ends})).await;
    let week = json!({"expiresIn": 604800});
    let res = with_key(&site, &key, "POST", &share, Some(week)).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let parse = |v: &str| {
        time::OffsetDateTime::parse(v, &time::format_description::well_known::Rfc3339).unwrap()
    };
    let stored: time::OffsetDateTime =
        sqlx::query_scalar("SELECT expires_at FROM api_keys WHERE expires_at IS NOT NULL")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(parse(res.json["expiresAt"].as_str().unwrap()), stored);
}
