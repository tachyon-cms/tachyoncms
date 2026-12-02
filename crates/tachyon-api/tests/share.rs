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
    let (la, _) = minted(&author, &share).await;
    let (le, te) = minted(&editor, &share).await;
    ok(&admin, "PUT", schema, put(None)).await;

    // An Author who may no longer publish: their own, never the Editor's.
    let res = call(&author, "DELETE", &format!("{share}/{le}"), None).await;
    assert_problem(&res, 404);
    assert_eq!(ok(&author, "DELETE", &share, None).await["revoked"], 1);
    assert_eq!(share_reads(&admin, &te, &id).await, 200);
    let (_, ta) = minted(&admin, &share).await;
    let res = call(&author, "DELETE", &format!("{share}/{la}"), None).await;
    assert_problem(&res, 404);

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
}
