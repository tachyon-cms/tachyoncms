mod common;

use axum::Router;
use axum::http::Request;
use common::{ADMIN, Res, add_user, admin_app, assert_problem, db_now, send, send_with};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};
use tachyon_api::{LivePreviewConfig, Options};
use tachyon_core::query::DocCopy;
use tachyon_db::auth;
use tachyon_db::documents;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

const SITE: &str = "https://site.example/base";

async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Res {
    send(app, method, uri, body.map(|b| b.to_string()).as_deref()).await
}

async fn ok(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Value {
    let res = call(app, method, uri, body).await;
    assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    res.json
}

/// `[live_preview]` as tests/preview.rs has it: a site under a path, with a trailing `/`.
fn config() -> LivePreviewConfig {
    LivePreviewConfig {
        site_url: Some(format!("{SITE}/")),
        ..LivePreviewConfig::default()
    }
}

async fn app_with(pool: &PgPool, email: &str, live_preview: LivePreviewConfig) -> Router {
    let options = Options {
        live_preview,
        ..Options::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    common::signed_in(app, email).await
}

async fn app(pool: &PgPool, email: &str) -> Router {
    app_with(pool, email, config()).await
}

/// `posts`, its schema with `access` when given: drafts, a share URL, a `path` and a
/// link to another post.
fn posts(access: Option<Value>) -> Value {
    let mut schema = json!({
        "slug": "posts", "versions": {"drafts": true},
        "admin": {"preview": {"url": "/p/{path}",
                              "shareUrl": "/blog/{path}?id={id}#token={token}"}},
        "fields": [{"name": "path", "type": "text"},
                   {"name": "link", "type": "relationship", "relationTo": "posts"}]});
    if let Some(access) = access {
        schema["access"] = access;
    }
    schema
}

/// `posts`, `pages` (drafts, folders, no share URL), `tokenless` (drafts, a share URL without
/// `{token}`), `notes` (no drafts), the `home` global (drafts, a share URL) and the `plain`
/// global (no drafts); an Editor, an Author and a Viewer. The Admin's app.
async fn shared(pool: &PgPool) -> Router {
    let setup = admin_app(pool.clone()).await;
    for schema in [
        posts(None),
        json!({"slug": "pages", "versions": {"drafts": true}, "folders": true,
               "admin": {"preview": {"url": "/pg/{path}"}},
               "fields": [{"name": "path", "type": "text"}]}),
        json!({"slug": "tokenless", "versions": {"drafts": true},
               "admin": {"preview": {"url": "/t/{path}", "shareUrl": "/t/{path}"}},
               "fields": [{"name": "path", "type": "text"}]}),
        json!({"slug": "notes", "fields": [{"name": "path", "type": "text"}]}),
        json!({"slug": "home", "kind": "global", "versions": {"drafts": true},
               "admin": {"preview": {"url": "/", "shareUrl": "/?token={token}"}},
               "fields": [{"name": "headline", "type": "text"}]}),
        json!({"slug": "plain", "kind": "global",
               "fields": [{"name": "headline", "type": "text"}]}),
    ] {
        ok(&setup, "POST", "/api/admin/collections", Some(schema)).await;
    }
    for role in ["editor", "author", "viewer"] {
        add_user(pool, &format!("{role}@example.com"), role).await;
    }
    app(pool, ADMIN).await
}

async fn editor_id(pool: &PgPool) -> Uuid {
    sqlx::query_scalar("SELECT user_id FROM accounts WHERE email = 'editor@example.com'")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn as_role(pool: &PgPool, role: &str) -> Router {
    app(pool, &format!("{role}@example.com")).await
}

/// A new post by whoever `app` is, with `path`: its ID.
async fn post(app: &Router, path: &str) -> String {
    let doc = ok(app, "POST", "/api/posts", Some(json!({"path": path}))).await;
    doc["id"].as_str().unwrap().to_owned()
}

fn at(v: &Value) -> OffsetDateTime {
    OffsetDateTime::parse(v.as_str().unwrap(), &Rfc3339).unwrap()
}

/// Asserts `t` is `secs` from now, give or take a minute.
async fn about(pool: &PgPool, t: &Value, secs: i64) {
    let want = db_now(pool).await + time::Duration::seconds(secs);
    assert!((at(t) - want).abs() < time::Duration::minutes(1), "{t}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_editor_mints_a_week_long_link(pool: PgPool) {
    let _admin = shared(&pool).await;
    let editor = as_role(&pool, "editor").await;
    let id = post(&editor, "a").await;
    let share = format!("/api/posts/{id}/share");
    let res = call(
        &editor,
        "POST",
        &share,
        Some(json!({"expiresIn": 604800, "note": "for Sam"})),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.headers["cache-control"], "no-store");
    let token = res.json["token"].as_str().unwrap();
    assert!(token.starts_with("tcl_"), "{token}");
    assert_eq!(
        res.json["url"],
        format!("{SITE}/blog/a?id={id}#token={token}")
    );
    assert_eq!(res.json["note"], "for Sam");
    about(&pool, &res.json["expiresAt"], 604_800).await;
    // Stored as a sessionless share row with its note; the prefix is the token's.
    let (scope, session, note, prefix): (String, Option<Uuid>, Option<String>, String) =
        sqlx::query_as(
            "SELECT scope, session_id, note, prefix FROM preview_tokens WHERE id = $1::uuid",
        )
        .bind(res.json["id"].as_str().unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        (scope.as_str(), session, note.as_deref()),
        ("share", None, Some("for Sam"))
    );
    assert!(token.starts_with(&format!("tcl_{prefix}_")), "{token}");

    // No body: 15 minutes, no note.
    let res = call(&editor, "POST", &share, None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    about(&pool, &res.json["expiresAt"], 900).await;
    assert_eq!(res.json["note"], Value::Null);

    // An empty `path`: no URL, but the link is minted.
    let empty = post(&editor, "").await;
    let res = call(&editor, "POST", &format!("/api/posts/{empty}/share"), None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["url"], Value::Null);
    assert!(res.json["token"].as_str().unwrap().starts_with("tcl_"));

    // No shareUrl, or one without `{token}`: no URL either.
    for slug in ["pages", "tokenless"] {
        let doc = ok(
            &editor,
            "POST",
            &format!("/api/{slug}"),
            Some(json!({"path": "x"})),
        )
        .await;
        let uri = format!("/api/{slug}/{}/share", doc["id"].as_str().unwrap());
        let res = call(&editor, "POST", &uri, None).await;
        assert_eq!(res.status, 201, "{slug}: {}", res.json);
        assert_eq!(res.json["url"], Value::Null, "{slug}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn only_a_publisher_of_the_document_may_share_it(pool: PgPool) {
    let admin = shared(&pool).await;
    let (author, viewer) = (
        as_role(&pool, "author").await,
        as_role(&pool, "viewer").await,
    );
    let own = post(&author, "mine").await;
    let others = post(&admin, "theirs").await;
    let share = |id: &str| format!("/api/posts/{id}/share");

    // Reads their own draft, but can't publish it.
    let res = call(&author, "POST", &share(&own), None).await;
    assert_problem(&res, 403);
    assert_eq!(
        res.json["detail"],
        "Only someone who can publish this document can share it."
    );
    // Can't read the draft: as if it weren't there.
    assert_problem(&call(&author, "POST", &share(&others), None).await, 404);
    assert_problem(&call(&viewer, "POST", &share(&others), None).await, 404);

    // A publish rule letting Authors publish lets them share their own.
    let rule = json!({"publish": {"role": ["admin", "editor", "author"]}});
    ok(
        &admin,
        "PUT",
        "/api/admin/collections/posts",
        Some(json!({"schema": posts(Some(rule))})),
    )
    .await;
    let res = call(&author, "POST", &share(&own), None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_problem(&call(&author, "POST", &share(&others), None).await, 404);

    // Signed out: 401. A preview token: the 404 it gets off its allowlist.
    let anon = tachyon_api::router_with(
        pool.clone(),
        Options {
            live_preview: config(),
            ..Options::default()
        },
    )
    .await
    .unwrap();
    let res = call(&anon, "POST", &share(&others), None).await;
    assert_problem(&res, 401);
    let minted = ok(
        &admin,
        "POST",
        &format!("/api/posts/{others}/preview"),
        Some(json!({"previewToken": true})),
    )
    .await;
    let read = minted["previewToken"]["token"].as_str().unwrap();
    assert!(read.starts_with("tcp_"), "{minted}");
    let req = Request::builder()
        .method("POST")
        .uri(share(&others))
        .header("authorization", format!("Bearer {read}"));
    assert_problem(&send_with(&anon, req, None).await, 404);
}

/// A raw body, so numbers go as written.
async fn raw(app: &Router, uri: &str, body: &str) -> Res {
    send(app, "POST", uri, Some(body)).await
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn sharing_refuses_what_it_cant_share(pool: PgPool) {
    let admin = shared(&pool).await;
    let editor = as_role(&pool, "editor").await;

    let note = ok(&admin, "POST", "/api/notes", Some(json!({"path": "n"}))).await;
    let uri = format!("/api/notes/{}/share", note["id"].as_str().unwrap());
    let res = call(&admin, "POST", &uri, None).await;
    assert_problem(&res, 400);
    assert_eq!(
        res.json["detail"],
        "`notes` has no drafts, so there's nothing to share before publishing."
    );
    let res = call(&admin, "POST", "/api/globals/plain/share", None).await;
    assert_problem(&res, 400);
    assert_eq!(
        res.json["detail"],
        "`plain` has no drafts, so there's nothing to share before publishing."
    );

    // Accounts and folders have no share route.
    let me = ok(&admin, "GET", "/api/auth/me", None).await;
    let uri = format!("/api/users/{}/share", me["id"].as_str().unwrap());
    assert_problem(&call(&admin, "POST", &uri, None).await, 404);
    let folder = ok(&admin, "POST", "/api/folders", Some(json!({"name": "F"}))).await;
    let uri = format!("/api/folders/{}/share", folder["id"].as_str().unwrap());
    assert_problem(&call(&admin, "POST", &uri, None).await, 404);

    // A global never saved has nothing to share; once saved, it does.
    assert_problem(
        &call(&admin, "POST", "/api/globals/home/share", None).await,
        404,
    );
    ok(
        &admin,
        "PATCH",
        "/api/globals/home",
        Some(json!({"headline": "Hi"})),
    )
    .await;
    let res = call(&admin, "POST", "/api/globals/home/share", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let token = res.json["token"].as_str().unwrap();
    assert_eq!(res.json["url"], format!("{SITE}/?token={token}"));

    // No site to send anyone to.
    let id = post(&editor, "a").await;
    let share = format!("/api/posts/{id}/share");
    let siteless = app_with(&pool, "editor@example.com", LivePreviewConfig::default()).await;
    let res = call(&siteless, "POST", &share, None).await;
    assert_problem(&res, 409);
    assert_eq!(
        res.json["detail"],
        "Set [live_preview] site_url to preview."
    );

    for bad in [
        "604801",
        "59",
        "900.5",
        "\"900\"",
        "-1",
        "1000.0",
        "1e3",
        "18446744073709551616",
    ] {
        let res = raw(&editor, &share, &format!("{{\"expiresIn\": {bad}}}")).await;
        assert_problem(&res, 400);
        assert_eq!(
            res.json["detail"], "expiresIn can be 60 to 604800 seconds (7 days).",
            "{bad}"
        );
    }
    let refused = "note can be at most 200 characters, with no control or bidi characters.";
    for bad in [
        "a\u{0007}b".to_owned(),
        "a\u{0085}b".into(),
        "a\u{202E}b".into(),
        "a\u{2066}b".into(),
        "x".repeat(201),
    ] {
        let res = call(&editor, "POST", &share, Some(json!({"note": bad}))).await;
        assert_problem(&res, 400);
        assert_eq!(res.json["detail"], refused, "{bad:?}");
    }
    // Characters, not bytes, in Rust and in Postgres alike.
    for good in ["é".repeat(200), "🙂".repeat(200)] {
        let res = call(&editor, "POST", &share, Some(json!({"note": good}))).await;
        assert_eq!(res.status, 201, "{}", res.json);
        assert_eq!(res.json["note"], good);
    }

    // 200 live links each; an expired one doesn't count. The Editor has 2; 197 more and
    // an expired one by SQL, to keep it fast.
    let editor_id = editor_id(&pool).await;
    sqlx::query(
        "INSERT INTO preview_tokens (id, tenant_id, user_id, scope, collection_id,
                                     document_id, prefix, token_hash, expires_at)
         SELECT gen_random_uuid(), t.tenant_id, t.user_id, 'share', t.collection_id,
                t.document_id, 'fill' || n, 'h', now() + interval '1 hour'
         FROM (SELECT * FROM preview_tokens WHERE user_id = $1 LIMIT 1) t,
              generate_series(1, 198) n",
    )
    .bind(editor_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE preview_tokens SET expires_at = now() - interval '1 second'
         WHERE prefix = 'fill1'",
    )
    .execute(&pool)
    .await
    .unwrap();
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM preview_tokens
         WHERE user_id = $1 AND scope = 'share' AND expires_at > now()",
    )
    .bind(editor_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(live, 199);
    let res = call(&editor, "POST", &share, None).await;
    assert_eq!(res.status, 201, "the 200th: {}", res.json);
    let res = call(&editor, "POST", &share, None).await;
    assert_problem(&res, 409);
    assert_eq!(
        res.json["detail"],
        "You have 200 live share links; revoke some first."
    );
}

/// How many share rows the share lookup still finds: what a holder could use.
async fn live_shares(pool: &PgPool) -> usize {
    let prefixes: Vec<String> =
        sqlx::query_scalar("SELECT prefix FROM preview_tokens WHERE scope = 'share'")
            .fetch_all(pool)
            .await
            .unwrap();
    let mut live = 0;
    for p in prefixes {
        live += usize::from(
            auth::share_link_by_prefix(pool, &p)
                .await
                .unwrap()
                .is_some(),
        );
    }
    live
}

/// Mints at `uri` through `app` while `tx` holds what it changed, waits until the mint
/// waits on one of `tx`'s locks, then commits `tx`: the mint's answer.
async fn mint_while(
    pool: &PgPool,
    app: &Router,
    uri: &str,
    tx: Transaction<'static, Postgres>,
) -> Res {
    let (app, uri) = (app.clone(), uri.to_owned());
    let mint = tokio::spawn(async move { call(&app, "POST", &uri, None).await });
    // Only a real hang runs out this long.
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        while sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await
        .unwrap()
            == 0
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the mint never waited on the change");
    tx.commit().await.unwrap();
    mint.await.unwrap()
}

async fn collection_id(pool: &PgPool, slug: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM collections WHERE slug = $1")
        .bind(slug)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_mint_racing_what_ends_a_link_leaves_no_live_row(pool: PgPool) {
    let admin = shared(&pool).await;
    let editor_id = editor_id(&pool).await;
    let id = post(&admin, "a").await;
    let share = format!("/api/posts/{id}/share");
    let refused_stale = |res: &Res| {
        assert_problem(res, 401);
        assert_eq!(res.json["detail"], "Sign in again.");
    };

    // A password change: the mint waits on the account, then finds its session gone.
    let editor = as_role(&pool, "editor").await;
    let hash: String = sqlx::query_scalar("SELECT password_hash FROM accounts WHERE user_id = $1")
        .bind(editor_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    auth::set_password(&mut *tx, editor_id, "new hash")
        .await
        .unwrap();
    auth::revoke_other_sessions(&mut *tx, editor_id, None)
        .await
        .unwrap();
    auth::revoke_api_keys(&mut *tx, editor_id).await.unwrap();
    refused_stale(&mint_while(&pool, &editor, &share, tx).await);
    assert_eq!(live_shares(&pool).await, 0);
    auth::set_password(&pool, editor_id, &hash).await.unwrap();

    // A role change: the mint waits on the account, then finds the role it judged gone.
    let editor = as_role(&pool, "editor").await;
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        auth::role_locked(&mut tx, editor_id).await.unwrap(),
        "editor"
    );
    auth::set_role(&mut tx, editor_id, "author").await.unwrap();
    refused_stale(&mint_while(&pool, &editor, &share, tx).await);
    assert_eq!(live_shares(&pool).await, 0);
    let mut tx = pool.begin().await.unwrap();
    auth::set_role(&mut tx, editor_id, "editor").await.unwrap();
    tx.commit().await.unwrap();

    // A key revoke, for a key's mint: the mint waits on the key, then finds it revoked.
    // As `auth::revoke_api_key` runs it, held open: the key's UPDATE, then its rows.
    let editor = as_role(&pool, "editor").await;
    let made = ok(
        &editor,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "cli", "scopes": ["posts:share"]})),
    )
    .await;
    let (key, key_id) = (
        made["key"].as_str().unwrap().to_owned(),
        made["id"].as_str().unwrap().parse::<Uuid>().unwrap(),
    );
    let anon = tachyon_api::router_with(
        pool.clone(),
        Options {
            live_preview: config(),
            ..Options::default()
        },
    )
    .await
    .unwrap();
    let keyed = common::with_key(anon, &key);
    // Used once, so using it again doesn't note the use under the revoke's lock.
    ok(&keyed, "GET", "/api/posts?draft=true", None).await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE api_keys SET revoked_at = now() WHERE id = $1")
        .bind(key_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("DELETE FROM preview_tokens WHERE api_key_id = $1")
        .bind(key_id)
        .execute(&mut *tx)
        .await
        .unwrap();
    refused_stale(&mint_while(&pool, &keyed, &share, tx).await);
    assert_eq!(live_shares(&pool).await, 0);

    // A trash: the mint waits on the document, then finds it gone.
    let posts = collection_id(&pool, "posts").await;
    let doc: Uuid = id.parse().unwrap();
    let mut tx = pool.begin().await.unwrap();
    documents::delete_in(&mut tx, posts, doc, None, None, DocCopy::Draft)
        .await
        .unwrap();
    assert_problem(&mint_while(&pool, &editor, &share, tx).await, 404);
    assert_eq!(live_shares(&pool).await, 0);

    // A user delete locks nothing a non-Admin's mint waits on, so the mint lands a row;
    // it's dead from birth, since the lookup needs the minter's user document live.
    let other = post(&admin, "b").await;
    let users = auth::ensure_users_collection(&pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    documents::delete_in(&mut tx, users.id, editor_id, None, None, DocCopy::Published)
        .await
        .unwrap();
    let res = call(&editor, "POST", &format!("/api/posts/{other}/share"), None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    tx.commit().await.unwrap();
    assert_eq!(live_shares(&pool).await, 0);
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM preview_tokens WHERE scope = 'share'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 1, "the row landed, and is dead");
}
