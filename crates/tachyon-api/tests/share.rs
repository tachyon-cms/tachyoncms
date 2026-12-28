#![allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]

mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderValue, Request};
use common::{ADMIN, PASSWORD, Res, add_user, admin_app, assert_problem, db_now, send, send_with};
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

/// `posts`, its schema with `access` when given: drafts, a share URL, a `path`, links to
/// other posts (one, and many), a link to a page, and the one linked post's `path`.
fn posts(access: Option<Value>) -> Value {
    let mut schema = json!({
        "slug": "posts", "versions": {"drafts": true},
        "admin": {"preview": {"url": "/p/{path}",
                              "shareUrl": "/blog/{path}?id={id}#token={token}"}},
        "fields": [{"name": "path", "type": "text"},
                   {"name": "link", "type": "relationship", "relationTo": "posts"},
                   {"name": "links", "type": "relationship", "relationTo": "posts",
                    "hasMany": true},
                   {"name": "page", "type": "relationship", "relationTo": "pages"},
                   {"name": "linkPath", "type": "text", "virtual": "link.path"}]});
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
        json!({"slug": "pages", "versions": {"drafts": true}, "folders": true,
               "admin": {"preview": {"url": "/pg/{path}"}},
               "fields": [{"name": "path", "type": "text"}]}),
        posts(None),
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
    // On the Admin's server, so the publish rule it saves below is in force at once.
    let (author, viewer) = (on(&admin, "author").await, on(&admin, "viewer").await);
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

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_share_url_never_carries_a_field_the_minter_cant_read(pool: PgPool) {
    let admin = shared(&pool).await;
    let memos = json!({"slug": "memos", "versions": {"drafts": true},
                       "admin": {"preview": {"url": "/m/{id}", "shareUrl": "/m/{path}?t={token}"}},
                       "fields": [{"name": "path", "type": "text",
                                   "access": {"read": {"role": ["admin"]}}}]});
    ok(&admin, "POST", "/api/admin/collections", Some(memos)).await;
    let editor = on(&admin, "editor").await;
    let doc = ok(
        &admin,
        "POST",
        "/api/memos",
        Some(json!({"path": "SECRET"})),
    )
    .await;
    let share = format!("/api/memos/{}/share", doc["id"].as_str().unwrap());
    // The Editor may share it, but can't read `path`: the link is minted, with no URL.
    let res = call(&editor, "POST", &share, None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["url"], Value::Null);
    assert!(!res.json.to_string().contains("SECRET"), "{}", res.json);
    // Who reads it gets it.
    let res = call(&admin, "POST", &share, None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let token = res.json["token"].as_str().unwrap();
    assert_eq!(res.json["url"], format!("{SITE}/m/SECRET?t={token}"));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_publish_rule_that_filters_decides_each_mint_and_read(pool: PgPool) {
    let admin = shared(&pool).await;
    let rule = json!({"publish": {"path": "ok"}});
    let put = Some(json!({"schema": posts(Some(rule))}));
    ok(&admin, "PUT", "/api/admin/collections/posts", put).await;
    let editor = on(&admin, "editor").await;
    let (yes, no) = (post(&editor, "ok").await, post(&editor, "no").await);

    // Minting goes by the draft the filter matches.
    let token = link(&editor, "posts", &yes).await;
    let res = call(&editor, "POST", &format!("/api/posts/{no}/share"), None).await;
    assert_problem(&res, 403);
    assert_eq!(
        res.json["detail"],
        "Only someone who can publish this document can share it."
    );

    // So does every read: a save that stops the match refuses the link, and one that
    // matches again lets it back.
    let holder = as_link(&admin, &token, &["1"]);
    let read = format!("/api/posts/{yes}?draft=true");
    assert_eq!(ok(&holder, "GET", &read, None).await["path"], "ok");
    let doc = format!("/api/posts/{yes}");
    ok(&editor, "PATCH", &doc, Some(json!({"path": "no"}))).await;
    as_if_missing(&admin, &call(&holder, "GET", &read, None).await).await;
    ok(&editor, "PATCH", &doc, Some(json!({"path": "ok"}))).await;
    ok(&holder, "GET", &read, None).await;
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

    // Accounts and folders have no share route, whoever asks: a key without the share
    // scope gets the 404 too, never a 403 naming a scope that couldn't work there.
    let me = ok(&admin, "GET", "/api/auth/me", None).await;
    let folder = ok(&admin, "POST", "/api/folders", Some(json!({"name": "F"}))).await;
    let made = ok(
        &admin,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "w", "scopes": ["posts:write"]})),
    )
    .await;
    let writer = common::with_key(admin.clone(), made["key"].as_str().unwrap());
    for doc in [
        format!("/api/users/{}", me["id"].as_str().unwrap()),
        format!("/api/folders/{}", folder["id"].as_str().unwrap()),
    ] {
        for app in [&admin, &writer] {
            for (method, uri) in [
                ("POST", format!("{doc}/share")),
                ("DELETE", format!("{doc}/share")),
                ("DELETE", format!("{doc}/share/{}", Uuid::now_v7())),
            ] {
                assert_problem(&call(app, method, &uri, None).await, 404);
            }
        }
    }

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
        "a\u{061C}b".into(),
        "a\u{2028}b".into(),
        "a\u{2029}b".into(),
        "x".repeat(201),
    ] {
        let res = call(&editor, "POST", &share, Some(json!({"note": bad}))).await;
        assert_problem(&res, 400);
        assert_eq!(res.json["detail"], refused, "{bad:?}");
    }
    // `null` is as good as left out.
    let res = call(
        &editor,
        "POST",
        &share,
        Some(json!({"expiresIn": null, "note": null})),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    about(&pool, &res.json["expiresAt"], 900).await;
    assert_eq!(res.json["note"], Value::Null);
    // Characters, not bytes, in Rust and in Postgres alike.
    for good in ["é".repeat(200), "🙂".repeat(200)] {
        let res = call(&editor, "POST", &share, Some(json!({"note": good}))).await;
        assert_eq!(res.status, 201, "{}", res.json);
        assert_eq!(res.json["note"], good);
    }

    // 200 live links each; an expired one doesn't count. The Editor has 3; 196 more and
    // an expired one by SQL, to keep it fast.
    let editor_id = editor_id(&pool).await;
    sqlx::query(
        "INSERT INTO preview_tokens (id, tenant_id, user_id, scope, collection_id,
                                     document_id, prefix, token_hash, expires_at)
         SELECT gen_random_uuid(), t.tenant_id, t.user_id, 'share', t.collection_id,
                t.document_id, 'fill' || n, 'h', now() + interval '1 hour'
         FROM (SELECT * FROM preview_tokens WHERE user_id = $1 LIMIT 1) t,
              generate_series(1, 197) n",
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
    // `auth::revoke_api_key`'s own statements, held open.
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
    assert!(
        auth::revoke_api_key_in(&mut tx, editor_id, key_id)
            .await
            .unwrap()
    );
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

    // A user delete: wiping the login locks the account, so the mint waits, then finds
    // its session gone.
    let other = post(&admin, "b").await;
    let users = auth::ensure_users_collection(&pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    documents::delete_in(&mut tx, users.id, editor_id, None, None, DocCopy::Published)
        .await
        .unwrap();
    let uri = format!("/api/posts/{other}/share");
    refused_stale(&mint_while(&pool, &editor, &uri, tx).await);
    assert_eq!(live_shares(&pool).await, 0);
}

/// `app`'s server as a share link's holder calls it: `token` as the bearer, and each of
/// `share` as its own `Tachyon-Share` header. Through the Admin's server, so a schema
/// the Admin saves is in force for the very next request.
fn as_link(app: &Router, token: &str, share: &[&str]) -> Router {
    let bearer = HeaderValue::from_str(&format!("Bearer {token}")).unwrap();
    let share: Vec<HeaderValue> = share
        .iter()
        .map(|v| HeaderValue::from_str(v).unwrap())
        .collect();
    app.clone().layer(axum::middleware::map_request(
        move |mut req: Request<Body>| {
            let (bearer, share) = (bearer.clone(), share.clone());
            async move {
                let headers = req.headers_mut();
                headers.insert("authorization", bearer);
                for v in share {
                    headers.append("tachyon-share", v);
                }
                req
            }
        },
    ))
}

/// `role`'s user signed in on `app`'s server (see `as_link`).
async fn on(app: &Router, role: &str) -> Router {
    common::signed_in(app.clone(), &format!("{role}@example.com")).await
}

/// A share link to `doc` of `collection`, minted by `app`: its token.
async fn link(app: &Router, collection: &str, doc: &str) -> String {
    let uri = format!("/api/{collection}/{doc}/share");
    let res = call(app, "POST", &uri, None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    res.json["token"].as_str().unwrap().to_owned()
}

/// Asserts `res` is exactly the 404 a missing document gets, `requestId` aside.
async fn as_if_missing(app: &Router, res: &Res) {
    assert_problem(res, 404);
    let missing = call(app, "GET", &format!("/api/posts/{}", Uuid::now_v7()), None).await;
    let body = |r: &Res| {
        let mut b = r.json.clone();
        b.as_object_mut().unwrap().remove("requestId");
        b
    };
    assert_eq!(body(res), body(&missing));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_link_needs_exactly_one_share_header(pool: PgPool) {
    let admin = shared(&pool).await;
    let editor = on(&admin, "editor").await;
    let id = post(&editor, "draft-a").await;
    let token = link(&editor, "posts", &id).await;
    let read = format!("/api/posts/{id}?draft=true");
    let refused: [&[&str]; 7] = [
        &[],
        &["0"],
        &[""],
        &["true"],
        &["01"],
        &["1, 1"],
        &["1", "1"],
    ];
    for share in refused {
        let res = call(&as_link(&admin, &token, share), "GET", &read, None).await;
        as_if_missing(&admin, &res).await;
    }
    let res = ok(&as_link(&admin, &token, &["1"]), "GET", &read, None).await;
    assert_eq!(res["path"], "draft-a");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_link_reads_its_draft_and_links_as_published(pool: PgPool) {
    let admin = shared(&pool).await;
    let editor = on(&admin, "editor").await;
    // B is published linking to D, then given a draft; C is never published.
    let d = post(&editor, "pub-d").await;
    ok(&editor, "POST", &format!("/api/posts/{d}/publish"), None).await;
    let b = post(&editor, "pub-b").await;
    let b_doc = format!("/api/posts/{b}");
    ok(&editor, "PATCH", &b_doc, Some(json!({"link": d}))).await;
    ok(&editor, "POST", &format!("{b_doc}/publish"), None).await;
    ok(&editor, "PATCH", &b_doc, Some(json!({"path": "draft-b"}))).await;
    let c = post(&editor, "draft-c").await;
    let a = post(&editor, "draft-a").await;
    let a_doc = format!("/api/posts/{a}");
    let both = json!({"links": [b, c], "link": b});
    ok(&editor, "PATCH", &a_doc, Some(both)).await;

    // The editor's own draft read shows B's draft and C: the link shows neither.
    let theirs = ok(&editor, "GET", &format!("{a_doc}?draft=true&depth=1"), None).await;
    assert_eq!(theirs["links"][0]["path"], "draft-b");
    assert_eq!(theirs["links"][1]["path"], "draft-c");
    assert_eq!(theirs["linkPath"], "draft-b");

    let holder = as_link(&admin, &link(&editor, "posts", &a).await, &["1"]);
    let read = format!("{a_doc}?draft=true&depth=5");
    let res = ok(&holder, "GET", &read, None).await;
    assert_eq!(res["path"], "draft-a");
    assert_eq!(res["links"][0]["path"], "pub-b", "{res}");
    assert_eq!(res["links"][0]["link"], json!(d), "depth 1: D stays an ID");
    assert_eq!(res["links"][1], json!(c), "never published: an ID");
    assert_eq!(
        res["linkPath"], "pub-b",
        "a virtual reads it as published too"
    );

    // Signing out doesn't end it.
    let out = call(&editor, "POST", "/api/auth/logout", None).await;
    assert!(out.status.is_success(), "{}", out.json);
    assert_eq!(ok(&holder, "GET", &read, None).await, res);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_link_reaches_nothing_but_its_document(pool: PgPool) {
    let admin = shared(&pool).await;
    let editor = on(&admin, "editor").await;
    let id = post(&editor, "a").await;
    let other = post(&editor, "b").await;
    let token = link(&editor, "posts", &id).await;
    let holder = as_link(&admin, &token, &["1"]);
    let doc = format!("/api/posts/{id}");
    for (method, uri, body) in [
        (
            "POST",
            format!("{doc}/live-preview"),
            Some(json!({"data": {}})),
        ),
        ("GET", format!("/api/posts/{other}?draft=true"), None),
        ("GET", "/api/posts".into(), None),
        ("GET", "/api/posts/file/x.png".into(), None),
        ("GET", format!("{doc}/versions"), None),
        ("GET", format!("{doc}/references"), None),
        ("PATCH", doc.clone(), Some(json!({"path": "x"}))),
        ("POST", format!("{doc}/share"), None),
        ("DELETE", format!("{doc}/share"), None),
        ("DELETE", format!("{doc}/share/{}", Uuid::now_v7()), None),
        ("GET", "/api/auth/me".into(), None),
        ("GET", format!("{doc}?select%5Bpath%5D=true"), None),
        (
            "GET",
            format!("{doc}?draft=true&populate%5Bposts%5D%5Bpath%5D=true"),
            None,
        ),
    ] {
        let res = call(&holder, method, &uri, body).await;
        assert_eq!(res.status, 404, "{method} {uri}: {}", res.json);
        as_if_missing(&admin, &res).await;
    }
    let head = send(&holder, "HEAD", &doc, None).await;
    assert_eq!(head.status, 404);
    ok(&holder, "GET", &format!("{doc}?draft=true"), None).await;

    // Neither prefix passes for the other.
    let relabelled = token.replacen("tcl_", "tcp_", 1);
    let res = call(&as_link(&admin, &relabelled, &["1"]), "GET", &doc, None).await;
    assert_problem(&res, 401);
    assert_eq!(
        res.json["detail"],
        "This preview token isn't valid, or has expired."
    );
    let minted = ok(
        &editor,
        "POST",
        &format!("{doc}/preview"),
        Some(json!({"previewToken": true})),
    )
    .await;
    let read = minted["previewToken"]["token"].as_str().unwrap();
    let relabelled = read.replacen("tcp_", "tcl_", 1);
    let res = call(&as_link(&admin, &relabelled, &["1"]), "GET", &doc, None).await;
    assert_problem(&res, 401);
    // A bad secret and an unknown prefix: 401 too.
    for bad in [format!("{token}x"), "tcl_nope_nope".into(), "tcl_".into()] {
        let res = call(&as_link(&admin, &bad, &["1"]), "GET", &doc, None).await;
        assert_problem(&res, 401);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_link_ends_with_its_minters_rights(pool: PgPool) {
    let admin = shared(&pool).await;
    let ed = editor_id(&pool).await;
    let editor = on(&admin, "editor").await;
    let id = post(&editor, "a").await;
    let read = format!("/api/posts/{id}?draft=true");
    // A fresh link, signed in afresh, read once.
    let fresh = || async {
        let editor = on(&admin, "editor").await;
        let holder = as_link(&admin, &link(&editor, "posts", &id).await, &["1"]);
        ok(&holder, "GET", &read, None).await;
        (editor, holder)
    };
    let user = format!("/api/users/{ed}");
    let role = |r: &str| json!({"role": r});

    // A role change, either way, and back again.
    let (_, holder) = fresh().await;
    ok(&admin, "PATCH", &user, Some(role("admin"))).await;
    assert_problem(&call(&holder, "GET", &read, None).await, 401);
    ok(&admin, "PATCH", &user, Some(role("editor"))).await;
    let (_, holder) = fresh().await;
    ok(&admin, "PATCH", &user, Some(role("author"))).await;
    assert_problem(&call(&holder, "GET", &read, None).await, 401);
    ok(&admin, "PATCH", &user, Some(role("editor"))).await;
    assert_problem(&call(&holder, "GET", &read, None).await, 401);

    // A rule edit refuses it while it lasts.
    let (_, holder) = fresh().await;
    let put = |access: Option<Value>| json!({"schema": posts(access)});
    let schema = "/api/admin/collections/posts";
    let admins = json!({"role": ["admin"]});
    ok(
        &admin,
        "PUT",
        schema,
        Some(put(Some(json!({"publish": admins})))),
    )
    .await;
    as_if_missing(&admin, &call(&holder, "GET", &read, None).await).await;
    ok(&admin, "PUT", schema, Some(put(None))).await;
    ok(&holder, "GET", &read, None).await;
    ok(
        &admin,
        "PUT",
        schema,
        Some(put(Some(json!({"readDrafts": admins})))),
    )
    .await;
    as_if_missing(&admin, &call(&holder, "GET", &read, None).await).await;
    ok(&admin, "PUT", schema, Some(put(None))).await;
    ok(&holder, "GET", &read, None).await;

    // The minter's own password change.
    let (editor, holder) = fresh().await;
    let change = json!({"current": PASSWORD, "new": "another long enough passphrase"});
    let res = call(&editor, "POST", "/api/auth/password", Some(change)).await;
    assert!(res.status.is_success(), "{}", res.json);
    assert_problem(&call(&holder, "GET", &read, None).await, 401);
    ok(&admin, "PATCH", &user, Some(json!({"password": PASSWORD}))).await;

    // An Admin's reset of it.
    let (_, holder) = fresh().await;
    ok(&admin, "PATCH", &user, Some(json!({"password": PASSWORD}))).await;
    assert_problem(&call(&holder, "GET", &read, None).await, 401);

    // Its own end.
    let (_, holder) = fresh().await;
    sqlx::query("UPDATE preview_tokens SET expires_at = now() - interval '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    assert_problem(&call(&holder, "GET", &read, None).await, 401);

    // An email change, as it ends their other sessions.
    let (_, holder) = fresh().await;
    let email = |e: &str| json!({"email": e});
    ok(&admin, "PATCH", &user, Some(email("ed@example.com"))).await;
    assert_problem(&call(&holder, "GET", &read, None).await, 401);
    ok(&admin, "PATCH", &user, Some(email("editor@example.com"))).await;

    // Deleting the minter.
    let (_, holder) = fresh().await;
    let res = call(&admin, "DELETE", &user, None).await;
    assert!(res.status.is_success(), "{}", res.json);
    assert_problem(&call(&holder, "GET", &read, None).await, 401);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_globals_link_refused_by_a_rule_reads_as_missing(pool: PgPool) {
    let admin = shared(&pool).await;
    let editor = on(&admin, "editor").await;
    ok(
        &editor,
        "PATCH",
        "/api/globals/home",
        Some(json!({"headline": "Soon"})),
    )
    .await;
    let res = call(&editor, "POST", "/api/globals/home/share", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let holder = as_link(&admin, res.json["token"].as_str().unwrap(), &["1"]);
    let read = "/api/globals/home?draft=true";
    assert_eq!(ok(&holder, "GET", read, None).await["headline"], "Soon");
    // The read rule, the readDrafts rule and the publish rule each refuse it as the 404
    // a missing document gets, never a 403.
    let schema = |access: Value| {
        json!({"schema": {"slug": "home", "kind": "global", "versions": {"drafts": true},
               "admin": {"preview": {"url": "/", "shareUrl": "/?token={token}"}},
               "access": access,
               "fields": [{"name": "headline", "type": "text"}]}})
    };
    let admins = json!({"role": ["admin"]});
    for rule in ["read", "readDrafts", "publish"] {
        let put = schema(json!({rule: admins}));
        ok(&admin, "PUT", "/api/admin/collections/home", Some(put)).await;
        as_if_missing(&admin, &call(&holder, "GET", read, None).await).await;
    }
    ok(
        &admin,
        "PUT",
        "/api/admin/collections/home",
        Some(schema(json!({}))),
    )
    .await;
    ok(&holder, "GET", read, None).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_key_minted_link_reads_no_more_than_the_key(pool: PgPool) {
    let admin = shared(&pool).await;
    let page = ok(&admin, "POST", "/api/pages", Some(json!({"path": "p"}))).await;
    let page = page["id"].as_str().unwrap().to_owned();
    ok(&admin, "POST", &format!("/api/pages/{page}/publish"), None).await;
    let a = post(&admin, "a").await;
    let a_doc = format!("/api/posts/{a}");
    ok(&admin, "PATCH", &a_doc, Some(json!({"page": page}))).await;
    let read = format!("{a_doc}?draft=true&depth=1");
    // A key, and a link it mints.
    let keyed = |scopes: Value| {
        let admin = admin.clone();
        let a = a.clone();
        async move {
            let made = ok(
                &admin,
                "POST",
                "/api/auth/keys",
                Some(json!({"name": "k", "scopes": scopes})),
            )
            .await;
            let key = made["key"].as_str().unwrap().to_owned();
            let token = link(&common::with_key(admin, &key), "posts", &a).await;
            (made["id"].as_str().unwrap().to_owned(), token)
        }
    };

    // The Admin's own link populates the page; the key's leaves the ID the key sees.
    let theirs = as_link(&admin, &link(&admin, "posts", &a).await, &["1"]);
    assert_eq!(ok(&theirs, "GET", &read, None).await["page"]["path"], "p");
    let (key, token) = keyed(json!(["posts:share"])).await;
    let holder = as_link(&admin, &token, &["1"]);
    let res = ok(&holder, "GET", &read, None).await;
    assert_eq!(res["path"], "a");
    assert_eq!(res["page"], json!(page), "{res}");
    // Revoked.
    ok(&admin, "DELETE", &format!("/api/auth/keys/{key}"), None).await;
    assert_problem(&call(&holder, "GET", &read, None).await, 401);

    // Rotated.
    let (key, token) = keyed(json!(["posts:share"])).await;
    let holder = as_link(&admin, &token, &["1"]);
    ok(&holder, "GET", &read, None).await;
    ok(
        &admin,
        "POST",
        &format!("/api/auth/keys/{key}/rotate"),
        None,
    )
    .await;
    assert_problem(&call(&holder, "GET", &read, None).await, 401);

    // Expired.
    let (key, token) = keyed(json!(["posts:share"])).await;
    let holder = as_link(&admin, &token, &["1"]);
    ok(&holder, "GET", &read, None).await;
    sqlx::query("UPDATE api_keys SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(key.parse::<Uuid>().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    assert_problem(&call(&holder, "GET", &read, None).await, 401);

    // An `admin` key's link reads the document and nothing an Admin's session would.
    let (_, token) = keyed(json!(["admin"])).await;
    let holder = as_link(&admin, &token, &["1"]);
    assert_eq!(ok(&holder, "GET", &read, None).await["page"]["path"], "p");
    let refs = call(&holder, "GET", &format!("{a_doc}/references"), None).await;
    as_if_missing(&admin, &refs).await;
}

/// `config()` with a live preview for `posts`, so its Preview mints a `populate` token too.
fn live_config() -> LivePreviewConfig {
    LivePreviewConfig {
        url: Some("/live/{path}".into()),
        collections: vec!["posts".into()],
        ..config()
    }
}

/// `shared`, with the Admin's app on `live_config()`.
async fn shared_live(pool: &PgPool) -> Router {
    let _ = shared(pool).await;
    app_with(pool, ADMIN, live_config()).await
}

/// A share link minted at `uri` by `app`: its id and token.
async fn minted(app: &Router, uri: &str) -> (String, String) {
    let res = call(app, "POST", uri, None).await;
    assert_eq!(res.status, 201, "{uri}: {}", res.json);
    let field = |k: &str| res.json[k].as_str().unwrap().to_owned();
    (field("id"), field("token"))
}

/// The `read` and `populate` tokens Preview of post `id` hands `app`'s user.
async fn previewed(app: &Router, id: &str) -> (String, String) {
    let uri = format!("/api/posts/{id}/preview");
    let read = ok(app, "POST", &uri, Some(json!({"previewToken": true}))).await;
    let live = ok(app, "POST", &uri, None).await;
    let token = |v: &Value| v["token"].as_str().unwrap().to_owned();
    (token(&read["previewToken"]), token(&live["livePreview"]))
}

/// The status of reading post `id`'s draft with share link `token`.
async fn share_reads(app: &Router, token: &str, id: &str) -> u16 {
    let uri = format!("/api/posts/{id}?draft=true");
    call(&as_link(app, token, &["1"]), "GET", &uri, None)
        .await
        .status
        .as_u16()
}

/// The status of reading post `id`'s draft with `read` token `token`.
async fn token_reads(app: &Router, token: &str, id: &str) -> u16 {
    let uri = format!("/api/posts/{id}?draft=true");
    call(&as_link(app, token, &[]), "GET", &uri, None)
        .await
        .status
        .as_u16()
}

/// The status of a live preview of post `id` with `populate` token `token`.
async fn populates(app: &Router, token: &str, id: &str) -> u16 {
    let uri = format!("/api/posts/{id}/live-preview");
    let body = Some(json!({"data": {}}));
    call(&as_link(app, token, &[]), "POST", &uri, body)
        .await
        .status
        .as_u16()
}

/// The id of the `scope` row of document `id`.
async fn token_id(pool: &PgPool, scope: &str, id: &str) -> String {
    sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM preview_tokens WHERE scope = $1 AND document_id = $2::uuid",
    )
    .bind(scope)
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
    .to_string()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn revoking_one_or_all_ends_links_at_the_next_request(pool: PgPool) {
    let admin = shared_live(&pool).await;
    let editor = on(&admin, "editor").await;
    let (a, b) = (post(&editor, "a").await, post(&editor, "b").await);
    let share = |id: &str| format!("/api/posts/{id}/share");
    let one = |id: &str, link: &str| format!("/api/posts/{id}/share/{link}");
    let (l1, t1) = minted(&editor, &share(&a)).await;
    let (_, t2) = minted(&editor, &share(&a)).await;
    let (lb, tb) = minted(&editor, &share(&b)).await;
    let (read, populate) = previewed(&admin, &a).await;

    // One: that link ends, the other doesn't.
    let res = call(&editor, "DELETE", &one(&a, &l1), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_eq!(share_reads(&admin, &t1, &a).await, 401);
    assert_eq!(share_reads(&admin, &t2, &a).await, 200);
    // Gone already: 404.
    assert_problem(&call(&editor, "DELETE", &one(&a, &l1), None).await, 404);

    // All of A's: B's link and A's Preview tokens stay.
    let res = ok(&editor, "DELETE", &share(&a), None).await;
    assert_eq!(res, json!({"revoked": 1}));
    assert_eq!(share_reads(&admin, &t2, &a).await, 401);
    assert_eq!(share_reads(&admin, &tb, &b).await, 200);
    assert_eq!(token_reads(&admin, &read, &a).await, 200);
    assert_eq!(populates(&admin, &populate, &a).await, 200);
    assert_eq!(ok(&editor, "DELETE", &share(&a), None).await["revoked"], 0);

    // No path reaches another document's link, another collection's, or a Preview token.
    assert_problem(&call(&editor, "DELETE", &one(&a, &lb), None).await, 404);
    assert_eq!(share_reads(&admin, &tb, &b).await, 200);
    let page = ok(&editor, "POST", "/api/pages", Some(json!({"path": "p"}))).await;
    let page = page["id"].as_str().unwrap();
    let (lp, tp) = minted(&editor, &format!("/api/pages/{page}/share")).await;
    for id in [page, a.as_str()] {
        assert_problem(&call(&editor, "DELETE", &one(id, &lp), None).await, 404);
    }
    let res = call(
        &as_link(&admin, &tp, &["1"]),
        "GET",
        &format!("/api/pages/{page}?draft=true"),
        None,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    for scope in ["read", "populate"] {
        let row = token_id(&pool, scope, &a).await;
        assert_problem(&call(&admin, "DELETE", &one(&a, &row), None).await, 404);
    }
    assert_eq!(token_reads(&admin, &read, &a).await, 200);
    assert_eq!(populates(&admin, &populate, &a).await, 200);
    for bad in ["not-a-uuid", "1"] {
        assert_problem(&call(&editor, "DELETE", &one(&a, bad), None).await, 404);
    }

    // Can't read the draft: 404 on both, before any link is looked at.
    let viewer = on(&admin, "viewer").await;
    assert_problem(&call(&viewer, "DELETE", &share(&b), None).await, 404);
    assert_problem(&call(&viewer, "DELETE", &one(&b, &lb), None).await, 404);
    assert_eq!(share_reads(&admin, &tb, &b).await, 200);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn whose_links_a_revoke_reaches(pool: PgPool) {
    let admin = shared_live(&pool).await;
    let (editor, author) = (on(&admin, "editor").await, on(&admin, "author").await);
    let schema = "/api/admin/collections/posts";
    let authors = json!({"publish": {"role": ["admin", "editor", "author"]}});
    let put = |access: Option<Value>| Some(json!({"schema": posts(access)}));
    ok(&admin, "PUT", schema, put(Some(authors))).await;
    let id = post(&author, "theirs").await;
    let share = format!("/api/posts/{id}/share");
    minted(&author, &share).await;
    let (le, te) = minted(&editor, &share).await;
    ok(&admin, "PUT", schema, put(None)).await;

    // An Author who may no longer publish: their own, never the Editor's.
    let res = call(&author, "DELETE", &format!("{share}/{le}"), None).await;
    assert_problem(&res, 404);
    assert_eq!(ok(&author, "DELETE", &share, None).await["revoked"], 1);
    assert_eq!(share_reads(&admin, &te, &id).await, 200);
    // Nor the Admin's.
    let (lad, ta) = minted(&admin, &share).await;
    let res = call(&author, "DELETE", &format!("{share}/{lad}"), None).await;
    assert_problem(&res, 404);
    assert_eq!(share_reads(&admin, &ta, &id).await, 200);

    // A `posts:share` key of the Editor's: only the Editor's.
    let made = ok(
        &editor,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "k", "scopes": ["posts:share"]})),
    )
    .await;
    let key = common::with_key(admin.clone(), made["key"].as_str().unwrap());
    let (lk, _) = minted(&key, &share).await;
    let (la, ta2) = minted(&admin, &share).await;
    let res = call(&key, "DELETE", &format!("{share}/{la}"), None).await;
    assert_problem(&res, 404);
    let res = call(&key, "DELETE", &format!("{share}/{lk}"), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_eq!(ok(&key, "DELETE", &share, None).await["revoked"], 1);
    assert_eq!(share_reads(&admin, &te, &id).await, 401);
    assert_eq!(share_reads(&admin, &ta, &id).await, 200);
    // A key without `share` is refused as the mint refuses it.
    let made = ok(
        &editor,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "w", "scopes": ["posts:write"]})),
    )
    .await;
    let writer = common::with_key(admin.clone(), made["key"].as_str().unwrap());
    assert_problem(&call(&writer, "DELETE", &share, None).await, 403);

    // An Editor's takes everyone's.
    let (_, te) = minted(&editor, &share).await;
    assert_eq!(ok(&editor, "DELETE", &share, None).await["revoked"], 3);
    for t in [&ta, &ta2, &te] {
        assert_eq!(share_reads(&admin, t, &id).await, 401);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_globals_link_is_revoked_by_its_own_routes(pool: PgPool) {
    let admin = shared(&pool).await;
    let editor = on(&admin, "editor").await;
    let headline = Some(json!({"headline": "Soon"}));
    ok(&editor, "PATCH", "/api/globals/home", headline).await;
    let share = "/api/globals/home/share";
    let read = "/api/globals/home?draft=true";
    let (l1, t1) = minted(&editor, share).await;
    let (_, t2) = minted(&editor, share).await;
    let reads = |t: String| {
        let admin = admin.clone();
        async move {
            call(&as_link(&admin, &t, &["1"]), "GET", read, None)
                .await
                .status
        }
    };
    let res = call(&editor, "DELETE", &format!("{share}/{l1}"), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_eq!(reads(t1).await, 401);
    assert_eq!(reads(t2.clone()).await, 200);
    let res = call(&editor, "DELETE", &format!("{share}/{l1}"), None).await;
    assert_problem(&res, 404);
    assert_eq!(
        ok(&editor, "DELETE", share, None).await,
        json!({"revoked": 1})
    );
    assert_eq!(reads(t2).await, 401);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn links_stay_revocable_once_drafts_are_turned_off(pool: PgPool) {
    let admin = shared(&pool).await;
    let editor = on(&admin, "editor").await;
    let id = post(&editor, "a").await;
    let share = format!("/api/posts/{id}/share");
    let (l1, t1) = minted(&editor, &share).await;
    let (_, t2) = minted(&editor, &share).await;
    let (l3, t3) = minted(&admin, &share).await;
    let key = key_of(&admin, &editor, json!(["posts:share"])).await;
    let (l4, t4) = minted(&editor, &share).await;
    let (l5, t5) = minted(&key, &share).await;
    // Drafts go off only once nothing is left unpublished.
    ok(&editor, "POST", &format!("/api/posts/{id}/publish"), None).await;
    let mut schema = posts(None);
    schema.as_object_mut().unwrap().remove("versions");
    let put = Some(json!({"schema": schema, "confirm": true}));
    ok(&admin, "PUT", "/api/admin/collections/posts", put).await;
    // Refused while drafts are off, and still revocable: their own by anyone, everyone's
    // by an Admin.
    assert_eq!(share_reads(&admin, &t1, &id).await, 404);
    let res = call(&editor, "DELETE", &format!("{share}/{l1}"), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    // The Editor's key: its owner's links, minted through it or not, never the Admin's.
    assert_problem(
        &call(&key, "DELETE", &format!("{share}/{l3}"), None).await,
        404,
    );
    for l in [&l4, &l5] {
        let res = call(&key, "DELETE", &format!("{share}/{l}"), None).await;
        assert_eq!(res.status, 204, "{}", res.json);
    }
    // The Editor's session: its own, never the Admin's.
    assert_problem(
        &call(&editor, "DELETE", &format!("{share}/{l3}"), None).await,
        404,
    );
    // The Admin's own and the Editor's last.
    assert_eq!(ok(&admin, "DELETE", &share, None).await["revoked"], 2);
    ok(
        &admin,
        "PUT",
        "/api/admin/collections/posts",
        Some(json!({"schema": posts(None)})),
    )
    .await;
    for t in [&t1, &t2, &t3, &t4, &t5] {
        assert_eq!(share_reads(&admin, t, &id).await, 401);
    }

    // A global's too.
    let home = "/api/globals/home";
    ok(&editor, "PATCH", home, Some(json!({"headline": "Hi"}))).await;
    let share = format!("{home}/share");
    let (l1, t1) = minted(&editor, &share).await;
    let (_, t2) = minted(&admin, &share).await;
    let (_, t3) = minted(&editor, &share).await;
    ok(&editor, "POST", &format!("{home}/publish"), None).await;
    let off = json!({"slug": "home", "kind": "global",
                     "fields": [{"name": "headline", "type": "text"}]});
    let put = Some(json!({"schema": off, "confirm": true}));
    ok(&admin, "PUT", "/api/admin/collections/home", put).await;
    let read = format!("{home}?draft=true");
    let res = call(&as_link(&admin, &t1, &["1"]), "GET", &read, None).await;
    as_if_missing(&admin, &res).await;
    let res = call(&editor, "DELETE", &format!("{share}/{l1}"), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_eq!(ok(&admin, "DELETE", &share, None).await["revoked"], 2);
    for t in [&t2, &t3] {
        let res = call(&as_link(&admin, t, &["1"]), "GET", &read, None).await;
        assert_eq!(res.status, 401, "{}", res.json);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_globals_refusals_are_403s(pool: PgPool) {
    let admin = shared(&pool).await;
    let (editor, author) = (on(&admin, "editor").await, on(&admin, "author").await);
    let headline = Some(json!({"headline": "Soon"}));
    ok(&editor, "PATCH", "/api/globals/home", headline).await;
    let share = "/api/globals/home/share";
    let (le, te) = minted(&editor, share).await;
    let refused = |res: &Res, detail: &str| {
        assert_problem(res, 403);
        assert_eq!(res.json["detail"], detail);
    };
    let unreadable = "`draft`: you don't have permission to read the drafts of `home`";
    let no_publish = "Only someone who can publish this document can share it.";

    // A draft they can't read: 403 to mint and to revoke, as the global is no secret.
    refused(&call(&author, "POST", share, None).await, unreadable);
    refused(&call(&author, "DELETE", share, None).await, unreadable);
    let one = format!("{share}/{le}");
    refused(&call(&author, "DELETE", &one, None).await, unreadable);

    // One they can read but not publish: 403 to mint, and a revoke reaches only their own.
    let schema = |access: Value| {
        json!({"schema": {"slug": "home", "kind": "global", "versions": {"drafts": true},
               "admin": {"preview": {"url": "/", "shareUrl": "/?token={token}"}},
               "access": access, "fields": [{"name": "headline", "type": "text"}]}})
    };
    let everyone = json!({"role": ["admin", "editor", "author"]});
    let put = schema(json!({"readDrafts": everyone}));
    ok(&admin, "PUT", "/api/admin/collections/home", Some(put)).await;
    refused(&call(&author, "POST", share, None).await, no_publish);
    assert_eq!(ok(&author, "DELETE", share, None).await["revoked"], 0);
    assert_problem(&call(&author, "DELETE", &one, None).await, 404);

    // A key: without `home:share`, the scope it needs; with it, its owner's right decides.
    let key = |owner: Router, scopes: Value| {
        let admin = admin.clone();
        async move {
            let body = Some(json!({"name": "k", "scopes": scopes}));
            let made = ok(&owner, "POST", "/api/auth/keys", body).await;
            common::with_key(admin, made["key"].as_str().unwrap())
        }
    };
    let writer = key(editor.clone(), json!(["home:write"])).await;
    refused(
        &call(&writer, "POST", share, None).await,
        "This API key can't share `home`; it needs the home:share scope.",
    );
    let theirs = key(author.clone(), json!(["home:share"])).await;
    refused(&call(&theirs, "POST", share, None).await, no_publish);
    let ours = key(editor.clone(), json!(["home:share"])).await;
    minted(&ours, share).await;
    // The Editor's first link read throughout.
    let holder = as_link(&admin, &te, &["1"]);
    ok(&holder, "GET", "/api/globals/home?draft=true", None).await;
}

/// Points share link `link` at post `id`, which is in the trash, where no mint can: what
/// the next restore, purge or empty must still end.
async fn stray(pool: &PgPool, link: &str, id: &str) {
    sqlx::query("UPDATE preview_tokens SET document_id = $2::uuid WHERE id = $1::uuid")
        .bind(link)
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
}

async fn rows_of(pool: &PgPool, id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM preview_tokens WHERE document_id = $1::uuid")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn what_happens_to_the_document_ends_its_links(pool: PgPool) {
    let admin = shared_live(&pool).await;
    let editor = on(&admin, "editor").await;
    let share = |id: &str| format!("/api/posts/{id}/share");
    let doc = |id: &str| format!("/api/posts/{id}");
    let deleted = |res: Res| assert_eq!(res.status, 204, "{}", res.json);
    let spare = post(&editor, "spare").await;

    // Trash: every token of the document.
    let a = post(&editor, "a").await;
    let (_, link) = minted(&editor, &share(&a)).await;
    let (read, _) = previewed(&admin, &a).await;
    deleted(call(&editor, "DELETE", &doc(&a), None).await);
    assert_eq!(share_reads(&admin, &link, &a).await, 401);
    assert_eq!(token_reads(&admin, &read, &a).await, 401);
    assert_eq!(rows_of(&pool, &a).await, 0);

    // Restore, purge and empty trash each end any left.
    for end in ["restore", "purge", "empty"] {
        let (row, _) = minted(&editor, &share(&spare)).await;
        stray(&pool, &row, &a).await;
        assert_eq!(rows_of(&pool, &a).await, 1);
        match end {
            "restore" => {
                ok(
                    &editor,
                    "POST",
                    &format!("/api/posts/trash/{a}/restore"),
                    None,
                )
                .await;
                assert_eq!(rows_of(&pool, &a).await, 0, "{end}");
                deleted(call(&editor, "DELETE", &doc(&a), None).await);
            }
            "purge" => {
                deleted(call(&admin, "DELETE", &format!("/api/posts/trash/{a}"), None).await);
                assert_eq!(rows_of(&pool, &a).await, 0, "{end}");
            }
            _ => {
                let e = post(&editor, "e").await;
                deleted(call(&editor, "DELETE", &doc(&e), None).await);
                stray(&pool, &row, &e).await;
                let res = call(&admin, "DELETE", "/api/posts/trash", None).await;
                assert!(res.status.is_success(), "{}", res.json);
                assert_eq!(rows_of(&pool, &e).await, 0, "{end}");
            }
        }
    }

    // Unpublish: the share link, not the open live preview or Preview's read token.
    let b = post(&editor, "b").await;
    ok(&editor, "POST", &format!("{}/publish", doc(&b)), None).await;
    let (_, link) = minted(&editor, &share(&b)).await;
    let (read, populate) = previewed(&admin, &b).await;
    ok(&editor, "POST", &format!("{}/unpublish", doc(&b)), None).await;
    assert_eq!(share_reads(&admin, &link, &b).await, 401);
    assert_eq!(populates(&admin, &populate, &b).await, 200);
    assert_eq!(token_reads(&admin, &read, &b).await, 200);

    // Publish, save, version restore and schedule leave it reading, each save shown.
    let d = post(&editor, "d1").await;
    let (_, link) = minted(&editor, &share(&d)).await;
    let holder = as_link(&admin, &link, &["1"]);
    let draft = format!("{}?draft=true", doc(&d));
    let shows = |path: &'static str| {
        let (holder, draft) = (holder.clone(), draft.clone());
        async move { assert_eq!(ok(&holder, "GET", &draft, None).await["path"], path) }
    };
    ok(&editor, "POST", &format!("{}/publish", doc(&d)), None).await;
    shows("d1").await;
    ok(&editor, "PATCH", &doc(&d), Some(json!({"path": "d2"}))).await;
    shows("d2").await;
    let versions = ok(&editor, "GET", &format!("{}/versions", doc(&d)), None).await;
    let first = versions["docs"].as_array().unwrap().last().unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let restore = format!("{}/versions/{first}/restore", doc(&d));
    ok(&editor, "POST", &restore, None).await;
    shows("d1").await;
    let when = (OffsetDateTime::now_utc() + time::Duration::hours(1))
        .replace_nanosecond(0)
        .unwrap()
        .format(&Rfc3339)
        .unwrap();
    let schedule = format!("{}/schedule", doc(&d));
    ok(
        &editor,
        "PUT",
        &schedule,
        Some(json!({"unpublishAt": when})),
    )
    .await;
    shows("d1").await;

    // That unpublish, when it runs, ends the link as one by hand does.
    run_due(&pool).await;
    let state: String = sqlx::query_scalar(
        "SELECT state FROM jobs WHERE kind = 'unpublish' AND document_id = $1::uuid",
    )
    .bind(&d)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(state, "done");
    assert_eq!(share_reads(&admin, &link, &d).await, 401);
}

/// Makes every queued job due now and runs them on a worker until none is left.
async fn run_due(pool: &PgPool) {
    let options = Options {
        jobs: tachyon_api::JobsConfig {
            workers: 1,
            ..Default::default()
        },
        ..Options::default()
    };
    let _worker = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    // The hourly file sweep queues its next run each time, so it's never done.
    let due = "UPDATE jobs SET run_at = now()
               WHERE state = 'queued' AND kind <> 'file_cleanup_sweep'";
    for _ in 0..200 {
        sqlx::query(due).execute(pool).await.unwrap();
        let pending: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM jobs
             WHERE state IN ('queued', 'running') AND kind <> 'file_cleanup_sweep'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if pending == 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("jobs still pending");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn only_the_shared_uploads_file_url_asks_for_its_draft(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let storages = tachyon_media::storage::Storages::open(&std::collections::BTreeMap::from([(
        "default".into(),
        tachyon_media::storage::StorageConfig::local(dir.path()),
    )]))
    .unwrap();
    let options = Options {
        live_preview: config(),
        uploads: tachyon_api::UploadsConfig {
            temp_dir: dir.path().to_owned(),
            storages: std::sync::Arc::new(storages),
            ..Default::default()
        },
        ..Options::default()
    };
    let setup = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    let body = json!({"email": ADMIN, "name": "Ada", "password": PASSWORD});
    let res = send(&setup, "POST", "/api/setup", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let admin = common::signed_in(setup, ADMIN).await;
    for schema in [
        json!({"slug": "media", "versions": {"drafts": true}, "upload": {},
               "fields": [{"name": "alt", "type": "text"}]}),
        json!({"slug": "cards", "versions": {"drafts": true},
               "fields": [{"name": "pic", "type": "upload", "relationTo": "media"}]}),
    ] {
        ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    }
    let png = common::png(4, 4);
    let res = common::upload(&admin, "POST", "/api/media", Some(&png), "a.png", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let media = res.json["id"].as_str().unwrap().to_owned();
    ok(&admin, "POST", &format!("/api/media/{media}/publish"), None).await;
    let card = ok(&admin, "POST", "/api/cards", Some(json!({"pic": media}))).await;
    let card = card["id"].as_str().unwrap().to_owned();
    let asks_draft = |v: &Value| v.as_str().unwrap().contains("draft=true");

    // The Admin's own draft read links the media's draft; the card's link, its published
    // file, which is the one it shows.
    let read = format!("/api/cards/{card}?draft=true&depth=1");
    assert!(asks_draft(
        &ok(&admin, "GET", &read, None).await["pic"]["url"]
    ));
    let holder = as_link(&admin, &link(&admin, "cards", &card).await, &["1"]);
    let res = ok(&holder, "GET", &read, None).await;
    assert!(!asks_draft(&res["pic"]["url"]), "{res}");
    // A link to the upload itself shows its draft, and so its draft's file.
    let holder = as_link(&admin, &link(&admin, "media", &media).await, &["1"]);
    let res = ok(
        &holder,
        "GET",
        &format!("/api/media/{media}?draft=true"),
        None,
    )
    .await;
    assert!(asks_draft(&res["url"]), "{res}");
}

/// The list answer at `uri`, as `app` gets it.
async fn listed(app: &Router, uri: &str) -> Value {
    let res = call(app, "GET", uri, None).await;
    assert_eq!(res.status, 200, "GET {uri}: {}", res.json);
    assert_eq!(res.headers["cache-control"], "no-store", "GET {uri}");
    res.json
}

/// The link ids of a list answer, in order.
fn ids(list: &Value) -> Vec<String> {
    list["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap().to_owned())
        .collect()
}

/// A key of `app`'s user with `scopes`, on `admin`'s server.
async fn key_of(admin: &Router, app: &Router, scopes: Value) -> Router {
    let made = ok(
        app,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "k", "scopes": scopes})),
    )
    .await;
    common::with_key(admin.clone(), made["key"].as_str().unwrap())
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_documents_list_shows_each_caller_what_they_may_revoke(pool: PgPool) {
    let admin = shared_live(&pool).await;
    let (editor, author) = (on(&admin, "editor").await, on(&admin, "author").await);
    let schema = "/api/admin/collections/posts";
    let put = |access: Option<Value>| Some(json!({"schema": posts(access)}));
    let authors = json!({"publish": {"role": ["admin", "editor", "author"]}});
    ok(&admin, "PUT", schema, put(Some(authors.clone()))).await;
    let a = post(&author, "a").await;
    let share = format!("/api/posts/{a}/share");
    let (la, _) = minted(&author, &share).await;
    let (le, _) = minted(&editor, &share).await;
    let (lad, _) = minted(&admin, &share).await;
    let key = key_of(&admin, &editor, json!(["posts:share"])).await;
    let (lk, _) = minted(&key, &share).await;
    let every = vec![lk.clone(), lad.clone(), le.clone(), la.clone()];

    // A publisher of the document: every link, newest first.
    let list = listed(&editor, &share).await;
    assert_eq!(ids(&list), every);
    assert_eq!(
        (&list["totalDocs"], &list["limit"], &list["page"]),
        (&json!(4), &json!(100), &json!(1))
    );
    // An own-only publisher, on their own post.
    assert_eq!(ids(&listed(&author, &share).await), every);
    // The key: its owner's, never the Admin's or the Author's.
    assert_eq!(
        ids(&listed(&key, &share).await),
        vec![lk.clone(), le.clone()]
    );
    // An Author who may no longer publish: their own.
    ok(&admin, "PUT", schema, put(None)).await;
    let list = listed(&author, &share).await;
    assert_eq!(ids(&list), vec![la.clone()]);
    assert_eq!(list["totalDocs"], 1);
    // Their own post with only someone else's link: nothing, and no refusal.
    let bare = post(&author, "bare").await;
    minted(&editor, &format!("/api/posts/{bare}/share")).await;
    assert_eq!(
        listed(&author, &format!("/api/posts/{bare}/share")).await,
        json!({"docs": [], "totalDocs": 0, "limit": 100, "page": 1})
    );

    // A document they can't read is missing, links or not.
    let b = post(&editor, "b").await;
    let b_share = format!("/api/posts/{b}/share");
    minted(&editor, &b_share).await;
    let viewer = on(&admin, "viewer").await;
    as_if_missing(&admin, &call(&viewer, "GET", &share, None).await).await;
    as_if_missing(&admin, &call(&author, "GET", &b_share, None).await).await;
    let theirs = key_of(&admin, &author, json!(["posts:share"])).await;
    as_if_missing(&admin, &call(&theirs, "GET", &b_share, None).await).await;

    // A key without `share`: the mint's 403. Signed out: 401. A preview token: 404.
    let writer = key_of(&admin, &editor, json!(["posts:write"])).await;
    let res = call(&writer, "GET", &share, None).await;
    assert_problem(&res, 403);
    assert_eq!(
        res.json["detail"],
        "This API key can't share `posts`; it needs the posts:share scope."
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
    assert_problem(&call(&anon, "GET", &share, None).await, 401);
    let (read, _) = previewed(&editor, &b).await;
    assert!(read.starts_with("tcp_"), "{read}");
    let res = call(&as_link(&anon, &read, &[]), "GET", &b_share, None).await;
    assert_problem(&res, 404);

    // A publish rule that filters decides per document.
    let rule = json!({"publish": {"path": "ok"}});
    ok(&admin, "PUT", schema, put(Some(rule))).await;
    let (yes, no) = (post(&editor, "ok").await, post(&editor, "ok").await);
    let (y, n) = (
        format!("/api/posts/{yes}/share"),
        format!("/api/posts/{no}/share"),
    );
    // The Editor's link on `no` is minted while it matches, then the save stops the match.
    let (len, _) = minted(&editor, &n).await;
    let no_doc = format!("/api/posts/{no}");
    ok(&editor, "PATCH", &no_doc, Some(json!({"path": "no"}))).await;
    let (ly, _) = minted(&admin, &y).await;
    minted(&admin, &n).await;
    let list = listed(&editor, &y).await;
    assert_eq!(ids(&list), vec![ly]);
    assert_eq!(list["totalDocs"], 1);
    // On `no`, their own and never the Admin's.
    let list = listed(&editor, &n).await;
    assert_eq!(ids(&list), vec![len]);
    assert_eq!(list["totalDocs"], 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_list_row_names_its_minter_but_never_its_token(pool: PgPool) {
    let admin = shared(&pool).await;
    let (editor, author) = (on(&admin, "editor").await, on(&admin, "author").await);
    let a = post(&editor, "a").await;
    let share = format!("/api/posts/{a}/share");
    let res = call(
        &editor,
        "POST",
        &share,
        Some(json!({"note": "for the freelancer"})),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let (lnote, tnote) = (
        res.json["id"].as_str().unwrap().to_owned(),
        res.json["token"].as_str().unwrap().to_owned(),
    );
    let key = key_of(&admin, &editor, json!(["posts:share"])).await;
    let (lkey, tkey) = minted(&key, &share).await;
    let editor_id = editor_id(&pool).await.to_string();

    let list = listed(&admin, &share).await;
    let body = list.to_string();
    for (row, (id, token)) in list["docs"]
        .as_array()
        .unwrap()
        .iter()
        .zip([(&lkey, &tkey), (&lnote, &tnote)])
    {
        let mut keys: Vec<_> = row.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "createdAt",
                "createdBy",
                "expiresAt",
                "id",
                "note",
                "prefix",
                "viaKey"
            ]
        );
        assert_eq!(row["id"], json!(id));
        let prefix = row["prefix"].as_str().unwrap();
        let secret = token
            .strip_prefix(&format!("tcl_{prefix}_"))
            .expect("the prefix is the token's");
        assert!(!body.contains(token.as_str()) && !body.contains(secret));
        assert_eq!(row["viaKey"], json!(id == &lkey));
        // The Admin manages users: the minter's email.
        assert_eq!(
            row["createdBy"],
            json!({"id": editor_id, "email": "editor@example.com"})
        );
        at(&row["createdAt"]);
        about(&pool, &row["expiresAt"], 15 * 60).await;
    }
    assert_eq!(list["docs"][1]["note"], "for the freelancer");
    assert_eq!(list["docs"][0]["note"], Value::Null);

    // The Editor reads their own.
    let list = listed(&editor, &share).await;
    assert_eq!(list["docs"][0]["createdBy"]["email"], "editor@example.com");

    // Those who can't read the user: the id alone.
    let theirs = format!("/api/posts/{}/share", post(&author, "b").await);
    let rule = json!({"publish": {"role": ["admin", "editor", "author"]}});
    let put = Some(json!({"schema": posts(Some(rule))}));
    ok(&admin, "PUT", "/api/admin/collections/posts", put).await;
    minted(&editor, &theirs).await;
    let list = listed(&author, &theirs).await;
    assert_eq!(list["docs"][0]["createdBy"], json!({"id": editor_id}));
    let list = listed(&key, &share).await;
    assert_eq!(list["totalDocs"], 2);
    for row in list["docs"].as_array().unwrap() {
        assert_eq!(row["createdBy"], json!({"id": editor_id}));
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_documents_list_pages_and_drops_ended_links(pool: PgPool) {
    let admin = shared(&pool).await;
    let a = post(&admin, "a").await;
    let share = format!("/api/posts/{a}/share");
    let mut made = Vec::new();
    for _ in 0..5 {
        made.push(minted(&admin, &share).await.0);
    }
    made.reverse();
    let mut seen = Vec::new();
    for page in 1..=3 {
        let list = listed(&admin, &format!("{share}?limit=2&page={page}")).await;
        assert_eq!((&list["totalDocs"], &list["limit"]), (&json!(5), &json!(2)));
        assert_eq!(list["page"], page);
        seen.extend(ids(&list));
    }
    assert_eq!(seen, made, "each once, newest first");
    let list = listed(&admin, &format!("{share}?page=4&limit=2")).await;
    assert_eq!((&list["docs"], &list["totalDocs"]), (&json!([]), &json!(5)));
    let res = call(&admin, "GET", &format!("{share}?limit=201"), None).await;
    assert_problem(&res, 400);
    assert_eq!(res.json["detail"], "limit must be between 1 and 200");
    assert_problem(
        &call(&admin, "GET", &format!("{share}?select=id"), None).await,
        400,
    );

    // Expired: unlisted, then deleted.
    sqlx::query(
        "UPDATE preview_tokens SET expires_at = now() - interval '1 second' WHERE id = $1::uuid",
    )
    .bind(&made[0])
    .execute(&pool)
    .await
    .unwrap();
    let list = listed(&admin, &share).await;
    assert_eq!(ids(&list), made[1..]);
    assert_eq!(list["totalDocs"], 4);
    auth::delete_expired_preview_tokens(&pool).await.unwrap();
    assert_eq!(rows_of(&pool, &a).await, 4);
    // Revoked: unlisted at the next request.
    let res = call(&admin, "DELETE", &format!("{share}/{}", made[1]), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_eq!(ids(&listed(&admin, &share).await), made[2..]);

    // A global's.
    let editor = on(&admin, "editor").await;
    ok(
        &editor,
        "PATCH",
        "/api/globals/home",
        Some(json!({"headline": "Hi"})),
    )
    .await;
    let (lh, _) = minted(&editor, "/api/globals/home/share").await;
    assert_eq!(
        ids(&listed(&editor, "/api/globals/home/share").await),
        vec![lh]
    );
    // The plain global's link, minted while it had drafts, stays listed to its minter.
    let plain = |drafts: bool| {
        let mut s = json!({"slug": "plain", "kind": "global",
                           "fields": [{"name": "headline", "type": "text"}]});
        if drafts {
            s["versions"] = json!({"drafts": true});
        }
        Some(json!({"schema": s, "confirm": true}))
    };
    ok(&admin, "PUT", "/api/admin/collections/plain", plain(true)).await;
    ok(
        &editor,
        "PATCH",
        "/api/globals/plain",
        Some(json!({"headline": "Hi"})),
    )
    .await;
    let (lp, _) = minted(&editor, "/api/globals/plain/share").await;
    ok(&editor, "POST", "/api/globals/plain/publish", None).await;
    ok(&admin, "PUT", "/api/admin/collections/plain", plain(false)).await;
    assert_eq!(
        ids(&listed(&editor, "/api/globals/plain/share").await),
        vec![lp]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn your_own_links_are_listed_across_documents(pool: PgPool) {
    let admin = shared_live(&pool).await;
    let editor = on(&admin, "editor").await;
    let (a, b) = (post(&editor, "a").await, post(&editor, "b").await);
    let page = ok(&editor, "POST", "/api/pages", Some(json!({"path": "p"}))).await;
    let page = page["id"].as_str().unwrap().to_owned();
    let headline = Some(json!({"headline": "Hi"}));
    ok(&editor, "PATCH", "/api/globals/home", headline).await;
    // The global's own id, as its read answers it.
    let home = ok(&editor, "GET", "/api/globals/home?draft=true", None).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (la, ta) = minted(&editor, &format!("/api/posts/{a}/share")).await;
    let (lb, tb) = minted(&editor, &format!("/api/posts/{b}/share")).await;
    let (lp, tp) = minted(&editor, &format!("/api/pages/{page}/share")).await;
    let (lh, th) = minted(&editor, "/api/globals/home/share").await;
    let (lad, _) = minted(&admin, &format!("/api/posts/{a}/share")).await;
    let mine = "/api/auth/shares";

    let list = listed(&editor, mine).await;
    assert_eq!(
        ids(&list),
        vec![lh.clone(), lp.clone(), lb.clone(), la.clone()]
    );
    assert_eq!(
        (&list["totalDocs"], &list["limit"], &list["page"]),
        (&json!(4), &json!(100), &json!(1))
    );
    let wheres: Vec<_> = list["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (d["collection"].clone(), d["document"].clone()))
        .collect();
    assert_eq!(
        wheres,
        [
            ("home", &home),
            ("pages", &page),
            ("posts", &b),
            ("posts", &a)
        ]
        .map(|(c, d)| (json!(c), json!(d)))
    );
    let body = list.to_string();
    for (row, token) in list["docs"]
        .as_array()
        .unwrap()
        .iter()
        .zip([&th, &tp, &tb, &ta])
    {
        let mut keys: Vec<_> = row.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        assert_eq!(
            keys,
            [
                "collection",
                "createdAt",
                "createdBy",
                "document",
                "expiresAt",
                "id",
                "note",
                "prefix",
                "viaKey"
            ]
        );
        let secret = token
            .strip_prefix(&format!("tcl_{}_", row["prefix"].as_str().unwrap()))
            .expect("the prefix is the token's");
        assert!(!body.contains(token.as_str()) && !body.contains(secret));
    }
    let list = listed(&editor, &format!("{mine}?limit=1&page=2")).await;
    assert_eq!(ids(&list), vec![lp.clone()]);
    assert_eq!(list["totalDocs"], 4);
    let res = call(&editor, "GET", &format!("{mine}?limit=201"), None).await;
    assert_problem(&res, 400);
    assert_eq!(res.json["detail"], "limit must be between 1 and 200");

    // Still listed once posts' drafts go off, and once a rule hides them.
    for id in [&a, &b] {
        ok(&editor, "POST", &format!("/api/posts/{id}/publish"), None).await;
    }
    let mut off = posts(None);
    off.as_object_mut().unwrap().remove("versions");
    let schema = "/api/admin/collections/posts";
    ok(
        &admin,
        "PUT",
        schema,
        Some(json!({"schema": off, "confirm": true})),
    )
    .await;
    assert_eq!(listed(&editor, mine).await["totalDocs"], 4);
    let hidden = posts(Some(json!({"readDrafts": {"role": ["admin"]}})));
    ok(&admin, "PUT", schema, Some(json!({"schema": hidden}))).await;
    let res = call(&editor, "GET", &format!("/api/posts/{a}?draft=true"), None).await;
    assert_problem(&res, 403);
    assert_eq!(
        ids(&listed(&editor, mine).await),
        vec![lh.clone(), lp.clone(), lb.clone(), la.clone()]
    );

    // A key: its owner's, on the collections it may share.
    let key = key_of(&admin, &editor, json!(["posts:share"])).await;
    assert_eq!(ids(&listed(&key, mine).await), vec![lb.clone(), la.clone()]);
    let key = key_of(&admin, &editor, json!(["pages:share"])).await;
    let list = listed(&key, mine).await;
    assert_eq!(ids(&list), vec![lp.clone()]);
    assert_eq!(list["totalDocs"], 1);
    let key = key_of(&admin, &editor, json!(["*:share"])).await;
    assert_eq!(listed(&key, mine).await["totalDocs"], 4);
    // Only a user manager makes an `admin` key: the Admin's, with their own two.
    let (lap, _) = minted(&admin, &format!("/api/pages/{page}/share")).await;
    let key = key_of(&admin, &admin, json!(["admin"])).await;
    let list = listed(&key, mine).await;
    assert_eq!(ids(&list), vec![lap, lad]);
    assert_eq!(list["docs"][1]["collection"], "posts");
    for row in list["docs"].as_array().unwrap() {
        assert_eq!(row["createdBy"]["email"], ADMIN, "{row}");
    }
    let writer = key_of(&admin, &editor, json!(["posts:write"])).await;
    let res = call(&writer, "GET", mine, None).await;
    assert_problem(&res, 403);
    assert_eq!(
        res.json["detail"],
        "This API key can't share; it needs a share scope, like posts:share."
    );

    // Signed out: 401. A share link or a Preview token: 404.
    let anon = tachyon_api::router_with(
        pool.clone(),
        Options {
            live_preview: live_config(),
            ..Options::default()
        },
    )
    .await
    .unwrap();
    assert_problem(&call(&anon, "GET", mine, None).await, 401);
    assert_problem(
        &call(&as_link(&anon, &th, &["1"]), "GET", mine, None).await,
        404,
    );
    let (read, _) = previewed(&admin, &b).await;
    assert!(read.starts_with("tcp_"), "{read}");
    assert_problem(
        &call(&as_link(&anon, &read, &[]), "GET", mine, None).await,
        404,
    );

    // Expired: unlisted.
    sqlx::query(
        "UPDATE preview_tokens SET expires_at = now() - interval '1 second' WHERE id = $1::uuid",
    )
    .bind(&lh)
    .execute(&pool)
    .await
    .unwrap();
    let list = listed(&editor, mine).await;
    assert_eq!(ids(&list), vec![lp, lb, la]);
    assert_eq!(list["totalDocs"], 3);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn you_revoke_your_own_links_and_no_one_elses(pool: PgPool) {
    let admin = shared_live(&pool).await;
    let editor = on(&admin, "editor").await;
    let a = post(&editor, "a").await;
    let page = ok(&editor, "POST", "/api/pages", Some(json!({"path": "p"}))).await;
    let page = page["id"].as_str().unwrap().to_owned();
    let share = format!("/api/posts/{a}/share");
    let (la, ta) = minted(&editor, &share).await;
    let (lp, tp) = minted(&editor, &format!("/api/pages/{page}/share")).await;
    let (lad, tad) = minted(&admin, &share).await;
    let mine = "/api/auth/shares";
    let one = |id: &str| format!("{mine}/{id}");
    let page_reads = |t: String| {
        let (admin, page) = (admin.clone(), page.clone());
        async move {
            let uri = format!("/api/pages/{page}?draft=true");
            call(&as_link(&admin, &t, &["1"]), "GET", &uri, None)
                .await
                .status
                .as_u16()
        }
    };

    // Not theirs: 404, and it still reads.
    assert_problem(&call(&editor, "DELETE", &one(&lad), None).await, 404);
    assert_eq!(share_reads(&admin, &tad, &a).await, 200);
    // Theirs: it ends at once; a second time, 404.
    let res = call(&editor, "DELETE", &one(&la), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_eq!(share_reads(&admin, &ta, &a).await, 401);
    assert_problem(&call(&editor, "DELETE", &one(&la), None).await, 404);
    assert_problem(
        &call(&editor, "DELETE", &one("not-a-uuid"), None).await,
        404,
    );
    let res = call(&editor, "DELETE", &format!("{}?x=1", one(&lp)), None).await;
    assert_problem(&res, 400);
    assert_problem(
        &call(&editor, "DELETE", &format!("{mine}?x=1"), None).await,
        400,
    );
    assert_eq!(page_reads(tp.clone()).await, 200);

    // A `pages:share` key never reaches its owner's posts links.
    let (la2, ta2) = minted(&editor, &share).await;
    let key = key_of(&admin, &editor, json!(["pages:share"])).await;
    assert_problem(&call(&key, "DELETE", &one(&la2), None).await, 404);
    assert_eq!(share_reads(&admin, &ta2, &a).await, 200);
    assert_eq!(ok(&key, "DELETE", mine, None).await, json!({"revoked": 1}));
    assert_eq!(page_reads(tp).await, 401);
    assert_eq!(share_reads(&admin, &ta2, &a).await, 200);

    // All of theirs: never the Admin's, nor their own Preview tokens.
    let (read, populate) = previewed(&editor, &a).await;
    let headline = Some(json!({"headline": "Hi"}));
    ok(&editor, "PATCH", "/api/globals/home", headline).await;
    minted(&editor, "/api/globals/home/share").await;
    assert_eq!(
        ok(&editor, "DELETE", mine, None).await,
        json!({"revoked": 2})
    );
    assert_eq!(share_reads(&admin, &ta2, &a).await, 401);
    assert_eq!(share_reads(&admin, &tad, &a).await, 200);
    assert_eq!(token_reads(&admin, &read, &a).await, 200);
    assert_eq!(populates(&admin, &populate, &a).await, 200);
    assert_eq!(listed(&editor, mine).await["totalDocs"], 0);
    for scope in ["read", "populate"] {
        let row = token_id(&pool, scope, &a).await;
        assert_problem(&call(&editor, "DELETE", &one(&row), None).await, 404);
    }
    assert_eq!(token_reads(&admin, &read, &a).await, 200);
    assert_eq!(populates(&admin, &populate, &a).await, 200);
}
