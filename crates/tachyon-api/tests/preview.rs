#![allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]

mod common;

use axum::Router;
use axum::http::Request;
use common::{
    ADMIN, PASSWORD, Res, add_user, admin_app, assert_problem, send, send_with, signed_in, with_key,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{LivePreviewConfig, Options};

const SITE: &str = "https://site.example/base";

async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Res {
    send(app, method, uri, body.map(|b| b.to_string()).as_deref()).await
}

async fn ok(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Value {
    let res = call(app, method, uri, body).await;
    assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    res.json
}

fn bp(name: &str, width: u32) -> Value {
    json!({"name": name, "label": name, "width": width, "height": 800})
}

/// `[live_preview]` with a site under a path (and a trailing `/`), and defaults for
/// `posts`, `notes`, `bare` and the `home` global.
fn config() -> LivePreviewConfig {
    LivePreviewConfig {
        site_url: Some(format!("{SITE}/")),
        url: Some("/root/{path}".into()),
        breakpoints: Some(vec![serde_json::from_value(bp("desktop", 1440)).unwrap()]),
        collections: vec!["posts".into(), "notes".into(), "bare".into()],
        globals: vec!["home".into()],
    }
}

async fn app_with(pool: &PgPool, email: &str, live_preview: LivePreviewConfig) -> Router {
    let options = Options {
        live_preview,
        ..Options::default()
    };
    signed_in(
        tachyon_api::router_with(pool.clone(), options)
            .await
            .unwrap(),
        email,
    )
    .await
}

async fn app(pool: &PgPool, email: &str) -> Router {
    app_with(pool, email, config()).await
}

/// `posts` (drafts, its own preview and live preview breakpoints), `notes` (no drafts,
/// no admin), `bare` (a `title`, no `path`) and `hidden` (not in the defaults); the
/// `home` global. Returns the Admin's app.
async fn site(pool: &PgPool) -> Router {
    let setup = admin_app(pool.clone()).await;
    for schema in [
        json!({"slug": "posts", "versions": {"drafts": true},
               "admin": {"preview": {"url": "/preview/{collection}/{path}?id={id}&l={locale}"},
                         "livePreview": {"breakpoints": [bp("mobile", 375)]}},
               "fields": [{"name": "path", "type": "text"},
                          {"name": "secret", "type": "text",
                           "access": {"read": {"role": ["admin"]}}}]}),
        json!({"slug": "notes", "fields": [{"name": "path", "type": "text"}]}),
        json!({"slug": "bare", "fields": [{"name": "title", "type": "text"}]}),
        json!({"slug": "hidden", "fields": [{"name": "path", "type": "text"}]}),
        json!({"slug": "home", "kind": "global", "versions": {"drafts": true},
               "admin": {"livePreview": {"url": "/{collection}/{headline}?id={id}"}},
               "fields": [{"name": "headline", "type": "text"}]}),
    ] {
        ok(&setup, "POST", "/api/admin/collections", Some(schema)).await;
    }
    app(pool, ADMIN).await
}

/// The answer, with `livePreview`'s token checked and taken out: there whenever its URL
/// is, `null` when it isn't.
fn preview(res: &Res) -> Value {
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.headers["cache-control"], "no-store");
    let mut answer = res.json.clone();
    if let Some(live) = answer["livePreview"].as_object_mut() {
        let token = live.remove("token").unwrap();
        let expires = live.remove("expiresAt").unwrap();
        if live["url"].is_null() {
            assert!(token.is_null() && expires.is_null(), "{}", res.json);
        } else {
            assert!(token.as_str().unwrap().starts_with("tcp_"), "{}", res.json);
            assert!(expires.is_string(), "{}", res.json);
        }
    }
    answer
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn previews_are_filled_from_the_draft(pool: PgPool) {
    let admin = site(&pool).await;
    let post = ok(&admin, "POST", "/api/posts", Some(json!({"path": "a b"}))).await;
    let id = post["id"].as_str().unwrap().to_owned();
    ok(&admin, "POST", &format!("/api/posts/{id}/publish"), None).await;
    ok(
        &admin,
        "PATCH",
        &format!("/api/posts/{id}"),
        Some(json!({"path": "draft/x"})),
    )
    .await;
    let uri = format!("/api/posts/{id}/preview");
    // The schema's breakpoints win; the url is the default's. The site's path is kept.
    assert_eq!(
        preview(&call(&admin, "POST", &uri, None).await),
        json!({
            "preview": format!("{SITE}/preview/posts/draft%2Fx?id={id}&l="),
            "livePreview": {"url": format!("{SITE}/root/draft%2Fx"),
                            "breakpoints": [bp("mobile", 375)]},
        })
    );

    // Without drafts, what's published; no admin of its own, the defaults.
    let note = ok(&admin, "POST", "/api/notes", Some(json!({"path": "n"}))).await;
    let res = call(
        &admin,
        "POST",
        &format!("/api/notes/{}/preview", note["id"].as_str().unwrap()),
        None,
    )
    .await;
    assert_eq!(
        preview(&res),
        json!({"preview": null, "livePreview": {"url": format!("{SITE}/root/n"),
                                                  "breakpoints": [bp("desktop", 1440)]}})
    );

    // A placeholder with no value gives no URL, as does a default naming a field the
    // collection lacks; a collection the defaults don't list has no live preview.
    let empty = ok(&admin, "POST", "/api/posts", Some(json!({}))).await;
    let res = call(
        &admin,
        "POST",
        &format!("/api/posts/{}/preview", empty["id"].as_str().unwrap()),
        None,
    )
    .await;
    assert_eq!(preview(&res)["preview"], Value::Null);
    assert_eq!(preview(&res)["livePreview"]["url"], Value::Null);
    let bare = ok(&admin, "POST", "/api/bare", Some(json!({"title": "t"}))).await;
    let res = call(
        &admin,
        "POST",
        &format!("/api/bare/{}/preview", bare["id"].as_str().unwrap()),
        None,
    )
    .await;
    assert_eq!(
        preview(&res),
        json!({"preview": null, "livePreview": {"url": null, "breakpoints": [bp("desktop", 1440)]}})
    );
    let hidden = ok(&admin, "POST", "/api/hidden", Some(json!({"path": "h"}))).await;
    let res = call(
        &admin,
        "POST",
        &format!("/api/hidden/{}/preview", hidden["id"].as_str().unwrap()),
        None,
    )
    .await;
    assert_eq!(preview(&res), json!({"preview": null, "livePreview": null}));

    // A global, from its draft, never saved or saved.
    let res = call(&admin, "POST", "/api/globals/home/preview", None).await;
    assert_eq!(preview(&res)["livePreview"]["url"], Value::Null);
    ok(
        &admin,
        "PATCH",
        "/api/globals/home",
        Some(json!({"headline": "Hi"})),
    )
    .await;
    // A global's `{id}` is its collection's.
    let home = ok(&admin, "GET", "/api/admin/collections/home", None).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let res = call(&admin, "POST", "/api/globals/home/preview", None).await;
    assert_eq!(
        preview(&res),
        json!({"preview": null, "livePreview": {"url": format!("{SITE}/home/Hi?id={home}"),
                                                  "breakpoints": [bp("desktop", 1440)]}})
    );

    // A value that would fill as a `..` segment, climbing out of the site's path, gives
    // no URL, as a value that's missing does.
    let dots = ok(&admin, "POST", "/api/posts", Some(json!({"path": ".."}))).await;
    let res = call(
        &admin,
        "POST",
        &format!("/api/posts/{}/preview", dots["id"].as_str().unwrap()),
        None,
    )
    .await;
    assert_eq!(preview(&res)["preview"], Value::Null);
    assert_eq!(preview(&res)["livePreview"]["url"], Value::Null);

    // Missing or malformed is a 404.
    for uri in [
        "/api/posts/00000000-0000-0000-0000-000000000000/preview",
        "/api/posts/nope/preview",
        "/api/nope/00000000-0000-0000-0000-000000000000/preview",
        "/api/globals/nope/preview",
    ] {
        assert_problem(&call(&admin, "POST", uri, None).await, 404);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn only_users_who_can_read_the_draft_may_preview(pool: PgPool) {
    let admin = site(&pool).await;
    let post = ok(&admin, "POST", "/api/posts", Some(json!({"path": "p"}))).await;
    let uri = format!("/api/posts/{}/preview", post["id"].as_str().unwrap());
    let note = ok(&admin, "POST", "/api/notes", Some(json!({"path": "n"}))).await;
    let note_uri = format!("/api/notes/{}/preview", note["id"].as_str().unwrap());

    // Signed out: 401.
    let anon = tachyon_api::router_with(
        pool.clone(),
        Options {
            live_preview: config(),
            ..Options::default()
        },
    )
    .await
    .unwrap();
    for u in [uri.as_str(), "/api/globals/home/preview"] {
        assert_problem(&call(&anon, "POST", u, None).await, 401);
    }
    // A key, even an admin one: 403.
    let key = ok(
        &admin,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "site", "scopes": ["admin"]})),
    )
    .await["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let keyed = with_key(anon.clone(), &key);
    for u in [uri.as_str(), note_uri.as_str(), "/api/globals/home/preview"] {
        assert_problem(&call(&keyed, "POST", u, None).await, 403);
    }

    // As the GET with ?draft=true answers: a Viewer may not read drafts (403); another
    // Author's own-only draft isn't there (404).
    add_user(&pool, "viewer@example.com", "viewer").await;
    add_user(&pool, "author@example.com", "author").await;
    let viewer = app(&pool, "viewer@example.com").await;
    let author = app(&pool, "author@example.com").await;
    let draft_get = format!("/api/posts/{}?draft=true", post["id"].as_str().unwrap());
    assert_problem(&call(&viewer, "GET", &draft_get, None).await, 403);
    for (u, slug) in [
        (uri.as_str(), "posts"),
        ("/api/globals/home/preview", "home"),
    ] {
        let res = call(&viewer, "POST", u, None).await;
        assert_problem(&res, 403);
        assert_eq!(
            res.json["detail"],
            format!("You don't have permission to preview the drafts of `{slug}`.")
        );
    }
    assert_problem(&call(&author, "GET", &draft_get, None).await, 404);
    assert_problem(&call(&author, "POST", &uri, None).await, 404);
    // Without drafts, a published read is enough.
    assert_eq!(
        preview(&call(&viewer, "POST", &note_uri, None).await)["livePreview"]["url"],
        format!("{SITE}/root/n")
    );

    // It takes no query parameters.
    for u in [
        format!("{uri}?draft=true"),
        "/api/globals/home/preview?depth=1".into(),
    ] {
        let res = call(&admin, "POST", &u, None).await;
        assert_problem(&res, 400);
        assert!(
            res.json.to_string().contains("draft") || res.json.to_string().contains("depth"),
            "{}",
            res.json
        );
    }
    // Accounts have their own routes; there's nothing to preview there.
    let me = add_user(&pool, "someone@example.com", "viewer").await;
    assert_problem(
        &call(&admin, "POST", &format!("/api/users/{me}/preview"), None).await,
        404,
    );

    // No site to preview on: 409, once the caller is let in and the document is found.
    let unset = app_with(&pool, ADMIN, LivePreviewConfig::default()).await;
    for u in [uri.as_str(), "/api/globals/home/preview"] {
        let res = call(&unset, "POST", u, None).await;
        assert_problem(&res, 409);
        assert_eq!(
            res.json["detail"],
            "Set [live_preview] site_url to preview."
        );
    }
    assert_problem(
        &call(
            &unset,
            "POST",
            "/api/posts/00000000-0000-0000-0000-000000000000/preview",
            None,
        )
        .await,
        404,
    );
    let viewer = app_with(&pool, "viewer@example.com", LivePreviewConfig::default()).await;
    for u in [uri.as_str(), "/api/globals/home/preview"] {
        assert_problem(&call(&viewer, "POST", u, None).await, 403);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn admin_is_checked_and_saved_as_a_change(pool: PgPool) {
    let admin = site(&pool).await;
    for (extra, detail) in [
        (
            json!({"preview": {"url": "/{collection}"}}),
            "admin.preview.url: `{collection}` is reserved",
        ),
        (
            json!({"livePreview": {"url": "/a/../b"}}),
            "admin.livePreview.url: can't have `.` or `..` segments",
        ),
        (
            json!({"livePreview": {"url": "/p/{token}"}}),
            "admin.livePreview.url: `{token}` goes only in shareUrl; live preview gets its token by postMessage",
        ),
        (json!({"zoom": 1}), "admin: unknown option `zoom`"),
        (
            json!({"livePreview": {"url": "/", "x": 1}}),
            "admin.livePreview: unknown option `x`",
        ),
        (
            json!({"livePreview": {"url": "https://evil.example/"}}),
            "admin.livePreview.url: must be a path starting with /, such as /blog/{slug}",
        ),
    ] {
        let res = call(
            &admin,
            "POST",
            "/api/admin/collections",
            Some(json!({"slug": "pages", "admin": extra,
                        "fields": [{"name": "collection", "type": "text"}]})),
        )
        .await;
        assert!(res.status.is_client_error(), "{extra}: {}", res.json);
        assert!(
            res.json.to_string().contains(detail),
            "{extra}: {}",
            res.json
        );
    }

    // Changing only `admin` is a change: saved, and used at once.
    let note = ok(&admin, "POST", "/api/notes", Some(json!({"path": "n"}))).await;
    let uri = format!("/api/notes/{}/preview", note["id"].as_str().unwrap());
    let res = ok(
        &admin,
        "PUT",
        "/api/admin/collections/notes",
        Some(
            json!({"schema": {"slug": "notes", "admin": {"preview": {"url": "/n/{path}"}},
                               "fields": [{"name": "path", "type": "text"}]}}),
        ),
    )
    .await;
    assert_eq!(res["collection"]["schemaVersion"], 2, "{res}");
    assert_eq!(
        res["preview"]["diff"]["changes"],
        json!([{"type": "adminChanged"}])
    );
    // Someone who can't change schemas isn't shown templates, which may name any field.
    add_user(&pool, "editor@example.com", "editor").await;
    let editor = app(&pool, "editor@example.com").await;
    let shown = ok(&editor, "GET", "/api/admin/collections/notes", None).await;
    assert!(shown["schema"].get("admin").is_none(), "{shown}");
    let full = ok(&admin, "GET", "/api/admin/collections/notes", None).await;
    assert_eq!(
        full["schema"]["admin"],
        json!({"preview": {"url": "/n/{path}"}})
    );
    assert_eq!(
        preview(&call(&admin, "POST", &uri, None).await)["preview"],
        format!("{SITE}/n/n")
    );
}

/// A field the caller can't read fills nothing, a global's read filter holds, and a
/// `livePreview` that comes to nothing after the defaults is `null`.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn previews_go_by_what_the_caller_can_read(pool: PgPool) {
    // Only its schemas: the Admin's instance is started below, once this test's exist too.
    let _ = site(&pool).await;
    let setup = admin_app_again(&pool).await;
    let private = json!({"name": "path", "type": "text", "access": {"read": false}});
    for schema in [
        json!({"slug": "secrets", "admin": {"preview": {"url": "/s/{path}"}},
               "fields": [private, {"name": "title", "type": "text"}]}),
        json!({"slug": "vault", "kind": "global",
               "admin": {"livePreview": {"url": "/v/{path}"}}, "fields": [private]}),
        json!({"slug": "notice", "kind": "global", "access": {"read": {"stage": "published"}},
               "admin": {"preview": {"url": "/n/{headline}"}},
               "fields": [{"name": "stage", "type": "select", "options": ["draft", "published"]},
                          {"name": "headline", "type": "text"}]}),
        json!({"slug": "empty", "admin": {"livePreview": {}},
               "fields": [{"name": "path", "type": "text"}]}),
    ] {
        ok(&setup, "POST", "/api/admin/collections", Some(schema)).await;
    }
    // Started after the schemas exist, so it has them without waiting for the NOTIFY that
    // tells an instance started earlier.
    let admin = app(&pool, ADMIN).await;
    let secret = ok(
        &admin,
        "POST",
        "/api/secrets",
        Some(json!({"path": "p", "title": "t"})),
    )
    .await;
    let secret_uri = format!("/api/secrets/{}/preview", secret["id"].as_str().unwrap());
    ok(
        &admin,
        "PATCH",
        "/api/globals/vault",
        Some(json!({"path": "p"})),
    )
    .await;
    add_user(&pool, "editor@example.com", "editor").await;
    let editor = app(&pool, "editor@example.com").await;
    // The Admin passes every rule; an Editor can't read `path`, so gets no URL.
    assert_eq!(
        preview(&call(&admin, "POST", &secret_uri, None).await)["preview"],
        format!("{SITE}/s/p")
    );
    assert_eq!(
        preview(&call(&editor, "POST", &secret_uri, None).await)["preview"],
        Value::Null
    );
    assert_eq!(
        preview(&call(&admin, "POST", "/api/globals/vault/preview", None).await)["livePreview"]["url"],
        format!("{SITE}/v/p")
    );
    let res = call(&editor, "POST", "/api/globals/vault/preview", None).await;
    assert_eq!(preview(&res)["livePreview"]["url"], Value::Null);

    // A global whose read rule is a filter: there until it matches, as its GET says.
    for stage in [None, Some("draft")] {
        if let Some(stage) = stage {
            ok(
                &admin,
                "PATCH",
                "/api/globals/notice",
                Some(json!({"stage": stage, "headline": "h"})),
            )
            .await;
        }
        assert_problem(
            &call(&editor, "GET", "/api/globals/notice", None).await,
            404,
        );
        assert_problem(
            &call(&editor, "POST", "/api/globals/notice/preview", None).await,
            404,
        );
    }
    ok(
        &admin,
        "PATCH",
        "/api/globals/notice",
        Some(json!({"stage": "published"})),
    )
    .await;
    assert_eq!(
        preview(&call(&editor, "POST", "/api/globals/notice/preview", None).await)["preview"],
        format!("{SITE}/n/h")
    );

    // `livePreview: {}`, listed, with no default url or breakpoints: nothing to show.
    let bare = LivePreviewConfig {
        site_url: Some(SITE.into()),
        collections: vec!["empty".into()],
        ..LivePreviewConfig::default()
    };
    let admin = app_with(&pool, ADMIN, bare).await;
    let doc = ok(&admin, "POST", "/api/empty", Some(json!({"path": "e"}))).await;
    let res = call(
        &admin,
        "POST",
        &format!("/api/empty/{}/preview", doc["id"].as_str().unwrap()),
        None,
    )
    .await;
    assert_eq!(preview(&res), json!({"preview": null, "livePreview": null}));
}

/// The first Admin, signed in, on an app without live preview settings.
async fn admin_app_again(pool: &PgPool) -> Router {
    signed_in(tachyon_api::router(pool.clone()).await.unwrap(), ADMIN).await
}

/// `site`, plus `pages` (drafts, a preview URL, a live preview, a link to `posts`, a
/// `parent` page and its `children` joined) and the `banner` global (drafts, a preview
/// URL).
async fn tokened(pool: &PgPool) -> Router {
    let admin = site(pool).await;
    for schema in [
        json!({"slug": "pages", "versions": {"drafts": true},
               "admin": {"preview": {"url": "/preview?path={path}"},
                         "livePreview": {"url": "/{path}"}},
               "fields": [{"name": "path", "type": "text"}, {"name": "title", "type": "text"},
                          {"name": "post", "type": "relationship", "relationTo": "posts"},
                          {"name": "parent", "type": "relationship", "relationTo": "pages"},
                          {"name": "children", "type": "join", "collection": "pages",
                           "on": "parent"}]}),
        json!({"slug": "banner", "kind": "global", "versions": {"drafts": true},
               "admin": {"preview": {"url": "/b"}},
               "fields": [{"name": "headline", "type": "text"}]}),
    ] {
        ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    }
    admin
}

/// The `read` token `uri` answers `{"previewToken": true}` with.
async fn read_token(app: &Router, uri: &str) -> String {
    let res = call(app, "POST", uri, Some(json!({"previewToken": true}))).await;
    assert_eq!(res.status, 200, "{}", res.json);
    res.json["previewToken"]["token"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// The API (with `config`) signed out, sending `token` as its bearer.
async fn bearer(pool: &PgPool, token: &str) -> Router {
    let options = Options {
        live_preview: config(),
        // On, so a read token's 404 on `/api/access` shows the flag stays hidden from it.
        allow_id_on_create: true,
        ..Options::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    with_key(app, token)
}

async fn count_tokens(pool: &PgPool, scope: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM preview_tokens WHERE scope = $1")
        .bind(scope)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_read_token_reads_its_draft_and_nothing_else(pool: PgPool) {
    let admin = tokened(&pool).await;
    let post = ok(
        &admin,
        "POST",
        "/api/posts",
        Some(json!({"path": "p", "secret": "s"})),
    )
    .await;
    let post_id = post["id"].as_str().unwrap().to_owned();
    let page = ok(
        &admin,
        "POST",
        "/api/pages",
        Some(json!({"path": "a", "title": "Draft", "post": post_id})),
    )
    .await;
    let id = page["id"].as_str().unwrap().to_owned();
    let other = ok(
        &admin,
        "POST",
        "/api/pages",
        Some(json!({"path": "b", "parent": id})),
    )
    .await;
    let other = other["id"].as_str().unwrap().to_owned();

    let token = read_token(&admin, &format!("/api/pages/{id}/preview")).await;
    let t = bearer(&pool, &token).await;
    let one = format!("/api/pages/{id}");

    // Its document's draft, populated to `depth` as the issuer reads it.
    let read = ok(&t, "GET", &format!("{one}?draft=true&depth=0"), None).await;
    assert_eq!(read["title"], "Draft");
    assert_eq!(read["post"], post_id.as_str());
    let deep = ok(&t, "GET", &format!("{one}?draft=true&depth=1"), None).await;
    assert_eq!(deep["post"]["path"], "p");
    // The linked draft comes with the minter's rights, fields only they may read included.
    assert_eq!(deep["post"]["secret"], "s");
    let res = call(&t, "GET", &format!("{one}?draft=true"), None).await;
    assert_eq!(res.headers["cache-control"], "no-store");

    // No joins: the pages that link to this one are theirs to read, not the token's.
    let mine = ok(&admin, "GET", &format!("{one}?draft=true"), None).await;
    assert_eq!(mine["children"]["docs"][0]["id"], other.as_str(), "{mine}");
    assert!(
        res.json.get("children").is_none_or(Value::is_null),
        "{}",
        res.json
    );

    // Only the ID as it was minted, on the route as it's spelled.
    let res = call(&t, "GET", &format!("{one}/?draft=true"), None).await;
    assert_eq!(res.status, 404, "{}", res.json);
    for spelt in [
        id.to_uppercase(),
        format!("%7B{id}%7D"),
        format!("urn:uuid:{id}"),
    ] {
        let res = call(&t, "GET", &format!("/api/pages/{spelt}?draft=true"), None).await;
        assert_problem(&res, 404);
    }

    // Every other parameter is refused, the shaping ones first.
    for query in [
        "select[title]=true",
        "populate[posts][path]=true",
        "joins=false",
        "format=json",
        "where[title][equals]=Draft",
        "limit=1",
        "trash=true",
        "locale=en",
        "depth[x]=1",
        "%73elect[title]=true",
    ] {
        let res = call(&t, "GET", &format!("{one}?draft=true&{query}"), None).await;
        assert_problem(&res, 404);
    }

    // No other document, collection or route; no writes; no minting.
    for (method, uri) in [
        ("GET", format!("/api/pages/{other}?draft=true")),
        ("GET", format!("/api/pages/{other}")),
        ("GET", "/api/pages".into()),
        ("GET", "/api/pages?draft=true".into()),
        ("GET", format!("/api/posts/{post_id}")),
        ("GET", format!("/api/posts/{id}")),
        ("PATCH", one.clone()),
        ("DELETE", one.clone()),
        ("POST", "/api/pages".into()),
        ("GET", format!("{one}/versions")),
        ("GET", format!("{one}/references")),
        ("GET", format!("{one}/diff")),
        ("GET", format!("{one}/schedule")),
        // Files, a linked draft's among them: its URL in the answer isn't the token's.
        ("GET", "/api/posts/file/p.png?draft=true".into()),
        ("POST", format!("{one}/publish")),
        ("POST", format!("{one}/preview")),
        ("GET", "/api/globals/home".into()),
        ("GET", "/api/globals/banner".into()),
        ("GET", "/api/access".into()),
        ("GET", "/api/admin/collections".into()),
        ("GET", "/api/auth/me".into()),
        ("GET", "/api/auth/sessions".into()),
        ("POST", "/api/auth/keys".into()),
        ("POST", "/api/auth/logout".into()),
        ("GET", "/api/users".into()),
        ("HEAD", one.clone()),
    ] {
        let body = matches!(method, "PATCH" | "POST").then_some("{}");
        let res = send(&t, method, &uri, body).await;
        assert_eq!(res.status, 404, "{method} {uri}: {}", res.json);
    }

    // Where there are no drafts, it reads what's published, `draft=true` or not.
    let leaflets = json!({"slug": "leaflets", "admin": {"preview": {"url": "/l"}},
                          "fields": [{"name": "title", "type": "text"}]});
    ok(&admin, "POST", "/api/admin/collections", Some(leaflets)).await;
    let leaflet = ok(
        &admin,
        "POST",
        "/api/leaflets",
        Some(json!({"title": "Out"})),
    )
    .await;
    let leaflet = format!("/api/leaflets/{}", leaflet["id"].as_str().unwrap());
    let lt = bearer(
        &pool,
        &read_token(&admin, &format!("{leaflet}/preview")).await,
    )
    .await;
    assert_eq!(ok(&lt, "GET", &leaflet, None).await["title"], "Out");
    let read = ok(&lt, "GET", &format!("{leaflet}?draft=true"), None).await;
    assert_eq!(read["title"], "Out");

    // The issuer's rights as they are now: an Editor's token stops reading the draft the
    // moment they can't.
    let editor_id = add_user(&pool, "editor@example.com", "editor").await;
    let editor = app(&pool, "editor@example.com").await;
    let theirs = bearer(
        &pool,
        &read_token(&editor, &format!("/api/pages/{id}/preview")).await,
    )
    .await;
    let deep = ok(&theirs, "GET", &format!("{one}?draft=true&depth=1"), None).await;
    assert_eq!(deep["post"]["path"], "p");
    assert!(deep["post"].get("secret").is_none(), "{deep}");
    ok(
        &admin,
        "PATCH",
        &format!("/api/users/{editor_id}"),
        Some(json!({"role": "viewer"})),
    )
    .await;
    // The 404 a missing document gets, body and all.
    let without_id = |res: Res| {
        let mut body = res.json;
        body.as_object_mut().unwrap().remove("requestId");
        body
    };
    let res = call(&theirs, "GET", &format!("{one}?draft=true"), None).await;
    assert_problem(&res, 404);
    let missing = format!("/api/pages/{}", uuid::Uuid::nil());
    let missing = call(&admin, "GET", &missing, None).await;
    assert_eq!(without_id(res), without_id(missing));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_global_read_token_reads_only_that_global(pool: PgPool) {
    let admin = tokened(&pool).await;
    ok(
        &admin,
        "PATCH",
        "/api/globals/banner",
        Some(json!({"headline": "Soon"})),
    )
    .await;
    let t = bearer(
        &pool,
        &read_token(&admin, "/api/globals/banner/preview").await,
    )
    .await;
    let read = ok(&t, "GET", "/api/globals/banner?draft=true", None).await;
    assert_eq!(read["headline"], "Soon");
    let banner = ok(&admin, "GET", "/api/admin/collections/banner", None).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for (method, uri) in [
        ("GET", "/api/globals/home?draft=true".to_owned()),
        ("GET", "/api/globals/banner?select[headline]=true".into()),
        ("PATCH", "/api/globals/banner".into()),
        ("GET", "/api/globals/banner/versions".into()),
        ("GET", format!("/api/banner/{banner}")),
        ("POST", "/api/globals/banner/preview".into()),
    ] {
        let body = matches!(method, "PATCH" | "POST").then_some("{}");
        let res = send(&t, method, &uri, body).await;
        assert_eq!(res.status, 404, "{method} {uri}: {}", res.json);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_preview_tokens_refusals_look_like_a_missing_document(pool: PgPool) {
    let admin = tokened(&pool).await;
    let without_id = |res: &Res| {
        let mut body = res.json.clone();
        body.as_object_mut().unwrap().remove("requestId");
        body
    };
    let missing = call(
        &admin,
        "GET",
        &format!("/api/pages/{}", uuid::Uuid::nil()),
        None,
    )
    .await;
    assert_problem(&missing, 404);
    let missing = without_id(&missing);

    let page = ok(&admin, "POST", "/api/pages", Some(json!({"path": "a"}))).await;
    let other = ok(&admin, "POST", "/api/pages", Some(json!({"path": "b"}))).await;
    let id = page["id"].as_str().unwrap().to_owned();
    let one = format!("/api/pages/{id}");
    let t = bearer(&pool, &read_token(&admin, &format!("{one}/preview")).await).await;
    // Off the allowlist: another document, a write, a refused parameter.
    for (method, uri, body) in [
        (
            "GET",
            format!("/api/pages/{}", other["id"].as_str().unwrap()),
            None,
        ),
        ("PATCH", one.clone(), Some(json!({}))),
        ("GET", format!("{one}?draft=true&limit=1"), None),
    ] {
        let res = call(&t, method, &uri, body).await;
        assert_problem(&res, 404);
        assert_eq!(without_id(&res), missing, "{method} {uri}");
    }

    // Its minter losing the right to read drafts gets that 404 too: see
    // `a_read_token_reads_its_draft_and_nothing_else`.

    // An unknown or expired token stays 401.
    sqlx::query("UPDATE preview_tokens SET expires_at = now() - interval '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    let unknown = bearer(&pool, "tcp_nope0000_x").await;
    for app in [&t, &unknown] {
        let res = call(app, "GET", &format!("{one}?draft=true"), None).await;
        assert_problem(&res, 401);
        assert_eq!(
            res.json["detail"],
            "This preview token isn't valid, or has expired."
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_preview_token_ends_with_its_time_and_its_session(pool: PgPool) {
    let admin = tokened(&pool).await;
    // Added now, while their password is still the Admin's.
    let ed = add_user(&pool, "ed@example.com", "editor").await;
    let page = ok(&admin, "POST", "/api/pages", Some(json!({"path": "a"}))).await;
    let id = page["id"].as_str().unwrap().to_owned();
    let mint = format!("/api/pages/{id}/preview");
    let read = format!("/api/pages/{id}?draft=true");
    let prefix_of = |token: &str| token.split('_').nth(1).unwrap().to_owned();

    // Stored by its prefix and its secret's SHA-256, never the token; 5 minutes to live.
    let token = read_token(&admin, &mint).await;
    let (prefix, secret) = token.strip_prefix("tcp_").unwrap().split_once('_').unwrap();
    let (hash, ttl): (Vec<u8>, f64) = sqlx::query_as(
        "SELECT token_hash, extract(epoch FROM expires_at - created_at)::float8
         FROM preview_tokens WHERE prefix = $1",
    )
    .bind(prefix)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(hash.len(), 32);
    assert_ne!(hash, secret.as_bytes());
    assert!((299.0..=301.0).contains(&ttl), "{ttl}");
    ok(&bearer(&pool, &token).await, "GET", &read, None).await;

    // A wrong or malformed token is a 401.
    for wrong in [
        format!("{token}x"),
        format!("tcp_{prefix}"),
        format!("tcp_{prefix}_"),
        format!("tcp_nope_{secret}"),
        "tcp_".into(),
    ] {
        let res = call(&bearer(&pool, &wrong).await, "GET", &read, None).await;
        assert_problem(&res, 401);
    }

    // Expired.
    sqlx::query(
        "UPDATE preview_tokens SET expires_at = now() - interval '1 second' WHERE prefix = $1",
    )
    .bind(prefix)
    .execute(&pool)
    .await
    .unwrap();
    assert_problem(
        &call(&bearer(&pool, &token).await, "GET", &read, None).await,
        401,
    );

    // Another tenant's.
    let token = read_token(&admin, &mint).await;
    sqlx::query(
        "INSERT INTO tenants (id, name) VALUES ('00000000-0000-0000-0000-000000000002', 'other')",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE preview_tokens SET tenant_id = '00000000-0000-0000-0000-000000000002'
         WHERE prefix = $1",
    )
    .bind(prefix_of(&token))
    .execute(&pool)
    .await
    .unwrap();
    assert_problem(
        &call(&bearer(&pool, &token).await, "GET", &read, None).await,
        401,
    );

    // Using one never keeps its session alive, and a session idle too long ends it.
    let token = read_token(&admin, &mint).await;
    let t = bearer(&pool, &token).await;
    let seen = "SELECT s.last_seen_at::text FROM sessions s
                JOIN preview_tokens t ON t.session_id = s.id WHERE t.prefix = $1";
    sqlx::query("UPDATE sessions SET last_seen_at = now() - interval '2 minutes'")
        .execute(&pool)
        .await
        .unwrap();
    let before: String = sqlx::query_scalar(seen)
        .bind(prefix_of(&token))
        .fetch_one(&pool)
        .await
        .unwrap();
    ok(&t, "GET", &read, None).await;
    let after: String = sqlx::query_scalar(seen)
        .bind(prefix_of(&token))
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(before, after);
    sqlx::query("UPDATE sessions SET last_seen_at = now() - interval '8 days'")
        .execute(&pool)
        .await
        .unwrap();
    assert_problem(&call(&t, "GET", &read, None).await, 401);
    sqlx::query("UPDATE sessions SET last_seen_at = now()")
        .execute(&pool)
        .await
        .unwrap();

    // Changing the password ends them, though the session that changed it goes on.
    let t = bearer(&pool, &read_token(&admin, &mint).await).await;
    let res = call(
        &admin,
        "POST",
        "/api/auth/password",
        Some(json!({"current": PASSWORD, "new": "another long enough passphrase"})),
    )
    .await;
    assert!(res.status.is_success(), "{}", res.json);
    assert_problem(&call(&t, "GET", &read, None).await, 401);
    assert_eq!(count_tokens(&pool, "read").await, 0);

    // A new email ends the tokens of every other session, and deleting the account
    // ends the rest.
    let here = app(&pool, "ed@example.com").await;
    let there = app(&pool, "ed@example.com").await;
    let theirs = bearer(&pool, &read_token(&there, &mint).await).await;
    let mine = bearer(&pool, &read_token(&here, &mint).await).await;
    let body = json!({"email": "ed2@example.com", "currentPassword": PASSWORD});
    ok(&here, "PATCH", &format!("/api/users/{ed}"), Some(body)).await;
    assert_problem(&call(&theirs, "GET", &read, None).await, 401);
    ok(&mine, "GET", &read, None).await;
    let res = call(&admin, "DELETE", &format!("/api/users/{ed}"), None).await;
    assert!(res.status.is_success(), "{}", res.json);
    assert_problem(&call(&mine, "GET", &read, None).await, 401);

    // Signing out ends the session's tokens with it.
    let t = bearer(&pool, &read_token(&admin, &mint).await).await;
    ok(&t, "GET", &read, None).await;
    let res = call(&admin, "POST", "/api/auth/logout", None).await;
    assert!(res.status.is_success(), "{}", res.json);
    assert_problem(&call(&t, "GET", &read, None).await, 401);
    assert_eq!(count_tokens(&pool, "read").await, 0);
    assert_eq!(count_tokens(&pool, "populate").await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn live_preview_gets_a_populate_token_and_rotates_it(pool: PgPool) {
    let admin = tokened(&pool).await;
    let page = ok(&admin, "POST", "/api/pages", Some(json!({"path": "a"}))).await;
    let id = page["id"].as_str().unwrap().to_owned();
    let mint = format!("/api/pages/{id}/preview");

    let answer = call(&admin, "POST", &mint, None).await.json;
    let token = answer["livePreview"]["token"].as_str().unwrap().to_owned();
    assert!(answer["livePreview"]["expiresAt"].is_string(), "{answer}");
    let ttl: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM expires_at - created_at)::float8 FROM preview_tokens
         WHERE scope = 'populate'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!((599.0..=601.0).contains(&ttl), "{ttl}");
    // Live preview's own route comes later; until then it reads nothing.
    let t = bearer(&pool, &token).await;
    assert_problem(
        &call(&t, "GET", &format!("/api/pages/{id}?draft=true"), None).await,
        404,
    );

    // A rotation answers only a fresh live preview token, minting no read token.
    let reads = count_tokens(&pool, "read").await;
    let res = call(&admin, "POST", &mint, Some(json!({"rotate": true}))).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.headers["cache-control"], "no-store");
    assert_eq!(res.json.as_object().unwrap().len(), 1, "{}", res.json);
    let live = res.json["livePreview"].as_object().unwrap();
    assert_eq!(live.len(), 2, "{}", res.json);
    assert_ne!(live["token"], token.as_str());
    assert!(live["expiresAt"].is_string());
    assert_eq!(count_tokens(&pool, "read").await, reads);
    assert_eq!(count_tokens(&pool, "populate").await, 2);
    // `false` is the full answer; anything else is a 400.
    let full = call(&admin, "POST", &mint, Some(json!({"rotate": false}))).await;
    assert!(full.json["preview"].is_string(), "{}", full.json);
    for body in [json!({"rotate": 1}), json!({"spin": true})] {
        assert_problem(&call(&admin, "POST", &mint, Some(body)).await, 400);
    }

    // No URL to show, no token: none is minted.
    let blank = ok(&admin, "POST", "/api/pages", Some(json!({}))).await;
    let uri = format!("/api/pages/{}/preview", blank["id"].as_str().unwrap());
    let before = count_tokens(&pool, "read").await + count_tokens(&pool, "populate").await;
    assert_eq!(
        preview(&call(&admin, "POST", &uri, None).await)["preview"],
        Value::Null
    );
    let res = call(&admin, "POST", &uri, Some(json!({"rotate": true}))).await;
    assert_eq!(res.json, json!({"livePreview": null}));
    let after = count_tokens(&pool, "read").await + count_tokens(&pool, "populate").await;
    assert_eq!(before, after);

    // Breakpoints but no URL is still nothing to rotate.
    let post = ok(&admin, "POST", "/api/posts", Some(json!({}))).await;
    let uri = format!("/api/posts/{}/preview", post["id"].as_str().unwrap());
    let full = preview(&call(&admin, "POST", &uri, None).await);
    assert_eq!(full["livePreview"]["url"], Value::Null, "{full}");
    assert!(full["livePreview"]["breakpoints"][0].is_object(), "{full}");
    let res = call(&admin, "POST", &uri, Some(json!({"rotate": true}))).await;
    assert_eq!(res.json, json!({"livePreview": null}));

    // An API key can't rotate one either.
    let key = ok(
        &admin,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "site", "scopes": ["admin"]})),
    )
    .await["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let keyed = bearer(&pool, &key).await;
    let req = Request::builder().method("POST").uri(&mint);
    assert_problem(
        &send_with(&keyed, req, Some(r#"{"rotate": true}"#)).await,
        403,
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_preview_token_comes_only_when_asked_for(pool: PgPool) {
    let admin = tokened(&pool).await;
    let page = ok(&admin, "POST", "/api/pages", Some(json!({"path": "a"}))).await;
    let id = page["id"].as_str().unwrap().to_owned();
    let mint = format!("/api/pages/{id}/preview");
    let asked = json!({"previewToken": true});

    // Not asked for, not minted.
    let full = preview(&call(&admin, "POST", &mint, None).await);
    assert!(full.get("previewToken").is_none(), "{full}");
    assert_eq!(full["preview"], format!("{SITE}/preview?path=a"));
    assert_eq!(count_tokens(&pool, "read").await, 0);

    // Asked for: the preview URL and a 5-minute `read` token, and nothing else.
    let populates = count_tokens(&pool, "populate").await;
    let res = call(&admin, "POST", &mint, Some(asked.clone())).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.headers["cache-control"], "no-store");
    let answer = res.json.as_object().unwrap();
    assert_eq!(answer.len(), 2, "{}", res.json);
    assert_eq!(answer["preview"], format!("{SITE}/preview?path=a"));
    let token = answer["previewToken"].as_object().unwrap();
    assert_eq!(token.len(), 2, "{}", res.json);
    let t = token["token"].as_str().unwrap();
    assert!(t.starts_with("tcp_"), "{t}");
    assert!(token["expiresAt"].is_string(), "{}", res.json);
    let ttl: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM expires_at - created_at)::float8 FROM preview_tokens
         WHERE scope = 'read'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!((299.0..=301.0).contains(&ttl), "{ttl}");
    assert_eq!(count_tokens(&pool, "read").await, 1);
    assert_eq!(count_tokens(&pool, "populate").await, populates);
    // It reads this document's draft.
    let reader = bearer(&pool, t).await;
    ok(&reader, "GET", &format!("/api/pages/{id}?draft=true"), None).await;

    // No preview URL, no token.
    let note = ok(&admin, "POST", "/api/notes", Some(json!({"path": "n"}))).await;
    let uri = format!("/api/notes/{}/preview", note["id"].as_str().unwrap());
    let res = call(&admin, "POST", &uri, Some(asked.clone())).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json, json!({"preview": null, "previewToken": null}));
    assert_eq!(count_tokens(&pool, "read").await, 1);

    // A global answers one too.
    let res = call(
        &admin,
        "POST",
        "/api/globals/banner/preview",
        Some(asked.clone()),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["preview"], format!("{SITE}/b"));
    assert!(
        res.json["previewToken"]["token"].is_string(),
        "{}",
        res.json
    );
    assert_eq!(count_tokens(&pool, "read").await, 2);

    // A rotation mints none, and can't be asked for with one.
    let res = call(&admin, "POST", &mint, Some(json!({"rotate": true}))).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(count_tokens(&pool, "read").await, 2);
    let both = json!({"rotate": true, "previewToken": true});
    let res = call(&admin, "POST", &mint, Some(both)).await;
    assert_problem(&res, 400);
    assert_eq!(
        res.json["detail"],
        "rotate and previewToken can't be asked together."
    );
    let res = call(&admin, "POST", &mint, Some(json!({"previewToken": 1}))).await;
    assert_problem(&res, 400);

    // Neither an API key nor a preview token may ask.
    let key = ok(
        &admin,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "site", "scopes": ["admin"]})),
    )
    .await["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let keyed = bearer(&pool, &key).await;
    let req = Request::builder().method("POST").uri(&mint);
    assert_problem(
        &send_with(&keyed, req, Some(r#"{"previewToken": true}"#)).await,
        403,
    );
    let req = Request::builder().method("POST").uri(&mint);
    assert_problem(
        &send_with(&reader, req, Some(r#"{"previewToken": true}"#)).await,
        404,
    );
    assert_eq!(count_tokens(&pool, "read").await, 2);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stored_token_placeholder_loads_and_fills_nothing(pool: PgPool) {
    let admin = site(&pool).await;
    let post = ok(&admin, "POST", "/api/posts", Some(json!({"path": "a"}))).await;
    let uri = format!("/api/posts/{}/preview", post["id"].as_str().unwrap());
    let before = preview(&call(&admin, "POST", &uri, None).await);
    // Saved before `{token}` was refused there; only SQL can store it now.
    sqlx::query(
        r#"UPDATE collections SET schema = jsonb_set(schema, '{admin,preview,url}',
           '"/p?token={token}"') WHERE slug = 'posts'"#,
    )
    .execute(&pool)
    .await
    .unwrap();

    let admin = app(&pool, ADMIN).await;
    let after = preview(&call(&admin, "POST", &uri, None).await);
    assert_eq!(after["preview"], Value::Null, "{after}");
    assert_eq!(after["livePreview"], before["livePreview"]);
    let res = call(&admin, "POST", &uri, Some(json!({"previewToken": true}))).await;
    assert_eq!(res.json, json!({"preview": null, "previewToken": null}));
    assert_eq!(count_tokens(&pool, "read").await, 0);
}

/// Asks `app` for document `id`'s preview and its `read` token while `delete` runs in a
/// transaction that commits only once the ask waits on its row lock: what's deleted is
/// gone between the ask's own checks, which read before the delete, and its token's
/// insert, which can't.
async fn mint_racing(pool: &PgPool, app: &Router, id: &str, delete: &'static str) -> Res {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(delete).execute(&mut *tx).await.unwrap();
    // Held from before the ask: under load the ask can take every other pooled
    // connection, and a poll that asks the pool each time then times out.
    let mut watch = pool.acquire().await.unwrap();
    let (app, uri) = (app.clone(), format!("/api/pages/{id}/preview"));
    let body = Some(json!({"previewToken": true}));
    let ask = tokio::spawn(async move { call(&app, "POST", &uri, body).await });
    // Only a real hang runs out this long.
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        while sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&mut *watch)
        .await
        .unwrap()
            == 0
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the preview never waited on the delete");
    drop(watch);
    tx.commit().await.unwrap();
    ask.await.unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_preview_asked_for_as_its_session_or_collection_goes_is_refused(pool: PgPool) {
    let admin = tokened(&pool).await;
    let page = ok(&admin, "POST", "/api/pages", Some(json!({"path": "a"}))).await;
    let id = page["id"].as_str().unwrap().to_owned();

    // Signed out after the ask was signed in: the 401 an ended session gets.
    let res = mint_racing(&pool, &admin, &id, "DELETE FROM sessions").await;
    assert_problem(&res, 401);
    assert_eq!(res.json["detail"], "This session has ended. Sign in again.");
    assert_eq!(count_tokens(&pool, "read").await, 0);

    // The collection deleted after the ask found it: a 404, as it now is.
    let admin = app(&pool, ADMIN).await;
    let res = mint_racing(
        &pool,
        &admin,
        &id,
        "DELETE FROM collections WHERE slug = 'pages'",
    )
    .await;
    assert_problem(&res, 404);
    assert_eq!(count_tokens(&pool, "read").await, 0);
}

/// The site's origin, as a browser sends it from a page there.
const SITE_ORIGIN: &str = "https://site.example";

/// `tokened`, plus `vault` (only Admins read it) and `articles` (drafts, a live preview
/// URL, and a field of each kind live preview parses: text, number, rich text, links to
/// `posts` and `vault`, one only Admins may change and one only Admins may read).
async fn live(pool: &PgPool) -> Router {
    let admin = tokened(pool).await;
    for schema in [
        json!({"slug": "vault", "access": {"read": {"role": ["admin"]}},
               "fields": [{"name": "code", "type": "text"}]}),
        json!({"slug": "articles", "versions": {"drafts": true},
               "admin": {"livePreview": {"url": "/a/{title}"}},
               "fields": [{"name": "title", "type": "text"},
                          {"name": "count", "type": "number"},
                          {"name": "body", "type": "richText"},
                          {"name": "post", "type": "relationship", "relationTo": "posts"},
                          {"name": "vault", "type": "relationship", "relationTo": "vault"},
                          {"name": "locked", "type": "text",
                           "access": {"update": {"role": ["admin"]}}},
                          {"name": "secret", "type": "text",
                           "access": {"read": {"role": ["admin"]}}}]}),
    ] {
        ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    }
    admin
}

fn text(s: &str) -> Value {
    json!({"type": "doc", "content": [{"type": "paragraph",
                                       "content": [{"type": "text", "text": s}]}]})
}

/// Every stored row a live preview could touch, as one fingerprint.
async fn stored(pool: &PgPool) -> String {
    sqlx::query_scalar(
        "SELECT concat_ws('|',
           (SELECT md5(coalesce(string_agg(d::text, ',' ORDER BY d::text), '')) FROM documents d),
           (SELECT md5(coalesce(string_agg(v::text, ',' ORDER BY v::text), '')) FROM versions v),
           (SELECT md5(coalesce(string_agg(j::text, ',' ORDER BY j::text), '')) FROM jobs j),
           (SELECT md5(coalesce(string_agg(r::text, ',' ORDER BY r::text), '')) FROM relations r),
           (SELECT md5(coalesce(string_agg(f::text, ',' ORDER BY f::text), '')) FROM files f),
           (SELECT md5(coalesce(string_agg(t::text, ',' ORDER BY t::text), ''))
              FROM preview_tokens t),
           (SELECT md5(coalesce(string_agg(s.last_seen_at::text, ',' ORDER BY s.id), ''))
              FROM sessions s))",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The `populate` token `mint` answers with.
async fn populate_token(app: &Router, mint: &str) -> String {
    let answer = call(app, "POST", mint, None).await.json;
    answer["livePreview"]["token"].as_str().unwrap().to_owned()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn live_preview_shows_unsaved_data_over_the_draft(pool: PgPool) {
    let admin = live(&pool).await;
    let post = ok(&admin, "POST", "/api/posts", Some(json!({"path": "p"}))).await;
    let post_id = post["id"].as_str().unwrap().to_owned();
    let article = ok(
        &admin,
        "POST",
        "/api/articles",
        Some(
            json!({"title": "Stored", "count": 1, "body": text("stored"), "post": post_id,
                    "locked": "kept", "secret": "s"}),
        ),
    )
    .await;
    let id = article["id"].as_str().unwrap().to_owned();
    let uri = format!("/api/articles/{id}/live-preview");
    let before = stored(&pool).await;

    // What's sent replaces the draft's field; what isn't keeps it; depth populates.
    let res = call(
        &admin,
        "POST",
        &uri,
        Some(json!({"data": {"title": "Typed", "body": text("typed")}, "depth": 1})),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.headers["cache-control"], "no-store");
    let got = res.json;
    assert_eq!(got["title"], "Typed");
    assert_eq!(got["body"], text("typed"));
    assert_eq!(got["count"], 1);
    assert_eq!(got["post"]["path"], "p", "{got}");
    assert_eq!(got["status"], "draft");
    // Depth 1 when not asked; 0 leaves the ID.
    let got = ok(&admin, "POST", &uri, Some(json!({"data": {}}))).await;
    assert_eq!(got["post"]["path"], "p", "{got}");
    let got = ok(&admin, "POST", &uri, Some(json!({"data": {}, "depth": 0}))).await;
    assert_eq!(got["post"], post_id.as_str());

    // Built-ins come from storage; unknown keys, join values and wrong types are
    // dropped, not coerced, and the stored value stays; `null` clears.
    let got = ok(
        &admin,
        "POST",
        &uri,
        Some(json!({"data": {
            "id": post_id, "createdAt": "2000-01-01T00:00:00Z",
            "updatedAt": "2000-01-01T00:00:00Z", "status": "published",
            "nope": 1, "count": "2", "title": 7, "post": "not-an-id",
            "body": {"type": "doc", "content": [{"type": "bogus"}]},
            "locked": null,
        }})),
    )
    .await;
    assert_eq!(got["id"], id.as_str());
    assert_eq!(got["createdAt"], article["createdAt"]);
    assert_eq!(got["updatedAt"], article["updatedAt"]);
    assert_eq!(got["status"], "draft");
    assert!(got.get("nope").is_none(), "{got}");
    assert_eq!(got["count"], 1);
    assert_eq!(got["title"], "Stored");
    assert_eq!(got["post"]["path"], "p", "{got}");
    assert_eq!(got["body"], text("stored"));
    assert!(got.get("locked").is_none_or(Value::is_null), "{got}");

    // Nothing is written: no document, version, job, link, file, token or session.
    assert_eq!(stored(&pool).await, before);
    let draft = ok(
        &admin,
        "GET",
        &format!("/api/articles/{id}?draft=true"),
        None,
    )
    .await;
    assert_eq!(draft["title"], "Stored");

    // The body is checked strictly; `data` leniently.
    for body in [
        json!({"data": {}, "depth": 6}),
        json!({"data": {}, "depth": "1"}),
        json!({"data": {}, "depth": -1}),
        json!({"data": []}),
        json!({"depth": 1}),
        json!({"data": {}, "select": {"title": true}}),
    ] {
        assert_problem(&call(&admin, "POST", &uri, Some(body)).await, 400);
    }
    let res = call(
        &admin,
        "POST",
        &format!("{uri}?depth=1"),
        Some(json!({"data": {}})),
    )
    .await;
    assert_problem(&res, 400);
    // Over the write size limit.
    let big = json!({"data": {"title": "x".repeat(11 * 1024 * 1024)}});
    assert_problem(&call(&admin, "POST", &uri, Some(big)).await, 413);
    // No such document: a 404.
    let missing = format!("/api/articles/{}/live-preview", uuid::Uuid::now_v7());
    let res = call(&admin, "POST", &missing, Some(json!({"data": {}}))).await;
    assert_problem(&res, 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn live_preview_keeps_to_the_callers_rules(pool: PgPool) {
    let admin = live(&pool).await;
    let vault = ok(&admin, "POST", "/api/vault", Some(json!({"code": "1234"}))).await;
    let vault_id = vault["id"].as_str().unwrap().to_owned();
    let article = ok(
        &admin,
        "POST",
        "/api/articles",
        Some(json!({"title": "A", "locked": "kept", "secret": "s"})),
    )
    .await;
    let id = article["id"].as_str().unwrap().to_owned();
    let uri = format!("/api/articles/{id}/live-preview");
    add_user(&pool, "editor@example.com", "editor").await;
    let editor = app(&pool, "editor@example.com").await;

    // A field they can't read stays hidden, even sent; one they can't change keeps its
    // stored value; so does one linking to what they can't read, as a save refuses it.
    let data = json!({"data": {"secret": "sent", "locked": "changed", "vault": vault_id},
                      "depth": 2});
    let got = ok(&editor, "POST", &uri, Some(data.clone())).await;
    assert!(got.get("secret").is_none(), "{got}");
    assert_eq!(got["locked"], "kept");
    assert!(got.get("vault").is_none_or(Value::is_null), "{got}");
    // The Admin may do all three.
    let got = ok(&admin, "POST", &uri, Some(data)).await;
    assert_eq!(got["secret"], "sent");
    assert_eq!(got["locked"], "changed");
    assert_eq!(got["vault"]["code"], "1234", "{got}");
    // A link to another collection's document keeps the stored value, as a save refuses
    // it, the document's own ID included.
    for wrong in [&vault_id, &id] {
        let data = json!({"data": {"post": wrong, "title": "B"}});
        let got = ok(&admin, "POST", &uri, Some(data)).await;
        assert_eq!(got["title"], "B");
        assert!(got.get("post").is_none_or(Value::is_null), "{got}");
    }

    // Only those who may read the draft: a Viewer can't; a key or nobody can't call it.
    add_user(&pool, "viewer@example.com", "viewer").await;
    let viewer = app(&pool, "viewer@example.com").await;
    let body = Some(json!({"data": {}}));
    assert_problem(&call(&viewer, "POST", &uri, body.clone()).await, 403);
    let key = ok(
        &admin,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "site", "scopes": ["admin"]})),
    )
    .await["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let keyed = bearer(&pool, &key).await;
    assert_problem(&call(&keyed, "POST", &uri, body.clone()).await, 403);
    let nobody = tachyon_api::router(pool.clone()).await.unwrap();
    assert_problem(&call(&nobody, "POST", &uri, body).await, 401);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn live_preview_adds_at_most_a_thousand_links(pool: PgPool) {
    let admin = live(&pool).await;
    let schema = json!({"slug": "lists", "fields": [
        {"name": "a", "type": "relationship", "relationTo": "posts", "hasMany": true},
        {"name": "b", "type": "relationship", "relationTo": "posts", "hasMany": true}]});
    ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    let post = ok(&admin, "POST", "/api/posts", Some(json!({"path": "p"}))).await;
    let post_id = post["id"].as_str().unwrap().to_owned();
    ok(
        &admin,
        "POST",
        &format!("/api/posts/{post_id}/publish"),
        None,
    )
    .await;
    let list = ok(
        &admin,
        "POST",
        "/api/lists",
        Some(json!({"a": [post_id], "b": [post_id]})),
    )
    .await;
    let uri = format!("/api/lists/{}/live-preview", list["id"].as_str().unwrap());
    let ids = |n: usize| vec![post_id.clone(); n];

    // Each link populates its own copy, so `data` adds no more than 1,000: a key that
    // would take it past keeps its stored value.
    let got = ok(
        &admin,
        "POST",
        &uri,
        Some(json!({"data": {"a": ids(1000)}})),
    )
    .await;
    assert_eq!(got["a"].as_array().unwrap().len(), 1000);
    assert_eq!(got["a"][999]["path"], "p", "{got}");
    let got = ok(
        &admin,
        "POST",
        &uri,
        Some(json!({"data": {"a": ids(1001)}})),
    )
    .await;
    assert_eq!(got["a"].as_array().unwrap().len(), 1);
    // Counted across keys.
    let data = json!({"data": {"a": ids(600), "b": ids(600)}, "depth": 0});
    let got = ok(&admin, "POST", &uri, Some(data)).await;
    assert_eq!(got["a"].as_array().unwrap().len(), 600);
    assert_eq!(got["b"], json!([post_id]));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_answer_populates_at_most_32_mib(pool: PgPool) {
    let admin = live(&pool).await;
    for schema in [
        json!({"slug": "fat", "fields": [{"name": "body", "type": "text"}]}),
        json!({"slug": "hubs", "fields": [
            {"name": "fs", "type": "relationship", "relationTo": "fat", "hasMany": true}]}),
    ] {
        ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    }
    let fat = ok(
        &admin,
        "POST",
        "/api/fat",
        Some(json!({"body": "x".repeat(40_000)})),
    )
    .await;
    let fat_id = fat["id"].as_str().unwrap().to_owned();
    let ids = |n: usize| vec![fat_id.clone(); n];
    let over = |res: &Res| {
        // Not the body: a populated one is 40 MB.
        assert_eq!(res.status, 400, "{} bytes", res.json.to_string().len());
        assert_problem(res, 400);
        let detail = res.json["detail"].as_str().unwrap();
        assert!(
            detail.contains("32 MiB") && detail.contains("depth"),
            "{detail}"
        );
    };

    // A stored document: 1,000 copies of a 40 KB document is 40 MB, refused before it's
    // built. Fewer copies, or none, answer as before. The write that stored it is saved,
    // so its answer keeps the links as IDs rather than refuse.
    let hub = ok(&admin, "POST", "/api/hubs", Some(json!({"fs": ids(1000)}))).await;
    assert_eq!(hub["fs"][999], fat_id.as_str());
    let get = format!("/api/hubs/{}", hub["id"].as_str().unwrap());
    over(&call(&admin, "GET", &format!("{get}?depth=1"), None).await);
    over(&call(&admin, "GET", "/api/hubs?depth=1", None).await);
    let got = ok(&admin, "GET", &format!("{get}?depth=0"), None).await;
    assert_eq!(got["fs"].as_array().unwrap().len(), 1000);
    let small = ok(&admin, "POST", "/api/hubs", Some(json!({"fs": ids(100)}))).await;
    let small = format!("/api/hubs/{}", small["id"].as_str().unwrap());
    let got = ok(&admin, "GET", &format!("{small}?depth=1"), None).await;
    assert_eq!(got["fs"][99]["body"].as_str().unwrap().len(), 40_000);

    // Live preview: the same links sent in `data` are refused the same way.
    let uri = format!("{small}/live-preview");
    over(
        &call(
            &admin,
            "POST",
            &uri,
            Some(json!({"data": {"fs": ids(1000)}})),
        )
        .await,
    );
    let got = ok(
        &admin,
        "POST",
        &uri,
        Some(json!({"data": {"fs": ids(200)}})),
    )
    .await;
    assert_eq!(got["fs"][199]["body"].as_str().unwrap().len(), 40_000);
}

/// A 400 for an answer over 32 MiB, checked without reading what it would have held.
fn too_big(res: &Res) {
    assert_eq!(res.status, 400, "{} bytes", res.json.to_string().len());
    let detail = res.json["detail"].as_str().unwrap();
    assert!(detail.contains("32 MiB"), "{detail}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn join_fields_share_one_answers_32_mib(pool: PgPool) {
    let admin = live(&pool).await;
    let joins: Vec<Value> = (1..=4)
        .map(|n| {
            json!({"name": format!("j{n}"), "type": "join", "collection": "items",
                        "on": format!("c{n}")})
        })
        .collect();
    let mut item_fields: Vec<Value> = (1..=4)
        .map(|n| json!({"name": format!("c{n}"), "type": "relationship", "relationTo": "cats"}))
        .collect();
    item_fields.push(json!({"name": "body", "type": "text"}));
    for schema in [
        json!({"slug": "cats", "fields": [{"name": "name", "type": "text"}]}),
        json!({"slug": "items", "fields": item_fields}),
    ] {
        ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    }
    let mut cats = json!({"slug": "cats", "fields": [{"name": "name", "type": "text"}]});
    cats["fields"].as_array_mut().unwrap().extend(joins);
    ok(
        &admin,
        "PUT",
        "/api/admin/collections/cats",
        Some(json!({"schema": cats})),
    )
    .await;
    let body = "x".repeat(1_000_000);
    let cat = ok(&admin, "POST", "/api/cats", Some(json!({"name": "a"}))).await;
    let cat_id = cat["id"].as_str().unwrap();
    // Ten 1 MB items, each in all four joins: 10 MB a join field, under 32 MiB alone,
    // 40 MB together.
    for _ in 0..10 {
        let item = json!({"c1": cat_id, "c2": cat_id, "c3": cat_id, "c4": cat_id,
                          "body": body});
        ok(&admin, "POST", "/api/items", Some(item)).await;
    }
    let get = format!("/api/cats/{cat_id}");
    too_big(&call(&admin, "GET", &format!("{get}?depth=1"), None).await);
    too_big(&call(&admin, "GET", "/api/cats?depth=1", None).await);

    // One full join field and three trimmed ones fit, as do all four at depth 0.
    let trimmed = "joins[j2][limit]=1&joins[j3][limit]=1&joins[j4][limit]=1";
    let got = ok(&admin, "GET", &format!("{get}?depth=1&{trimmed}"), None).await;
    assert_eq!(got["j1"]["docs"][9]["body"], body.as_str());
    let got = ok(&admin, "GET", &format!("{get}?depth=0"), None).await;
    assert!(got["j4"]["docs"][9].is_string(), "{}", got["j4"]);

    // A write is saved either way; its answer is a `depth=0` read's: joins as IDs.
    let res = call(&admin, "PATCH", &get, Some(json!({"name": "b"}))).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["name"], "b");
    for j in ["j1", "j2", "j3", "j4"] {
        let docs = res.json[j]["docs"].as_array().unwrap();
        assert_eq!(docs.len(), 10);
        assert!(docs.iter().all(Value::is_string), "{j}: {}", res.json[j]);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn virtual_fields_are_refused_before_they_are_copied(pool: PgPool) {
    let admin = live(&pool).await;
    for schema in [
        json!({"slug": "people", "fields": [{"name": "name", "type": "text"},
                                            {"name": "bio", "type": "text"}]}),
        json!({"slug": "jots", "admin": {"livePreview": {"url": "/n"}},
               "fields": [{"name": "title", "type": "text"},
                          {"name": "people", "type": "relationship", "relationTo": "people",
                           "hasMany": true},
                          {"name": "names", "type": "text", "virtual": "people.name"},
                          {"name": "bios", "type": "text", "virtual": "people.bio"}]}),
    ] {
        ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    }
    let big = ok(
        &admin,
        "POST",
        "/api/people",
        Some(json!({"name": "big", "bio": "x".repeat(1_000_000)})),
    )
    .await;
    let small = ok(
        &admin,
        "POST",
        "/api/people",
        Some(json!({"name": "small", "bio": "b"})),
    )
    .await;
    let note = ok(&admin, "POST", "/api/jots", Some(json!({"title": "t"}))).await;
    let uri = format!("/api/jots/{}/live-preview", note["id"].as_str().unwrap());
    let refs = |p: &Value, n: usize| vec![p["id"].clone(); n];

    // 1,000 references to a 1 MB bio would copy 1 GB at depth 0: refused before it's built.
    let sent = json!({"data": {"people": refs(&big, 1000)}, "depth": 0});
    too_big(&call(&admin, "POST", &uri, Some(sent)).await);
    // The same references to a small one answer, every name and bio filled.
    let sent = json!({"data": {"people": refs(&small, 1000)}, "depth": 0});
    let got = ok(&admin, "POST", &uri, Some(sent)).await;
    assert_eq!(got["names"].as_array().unwrap().len(), 1000);
    assert_eq!(got["bios"][999], "b");

    // Stored, the same: a read at depth 0 is a 400, unless `select` leaves the bios out.
    // The write is saved, and its answer is the document as stored, without the virtual
    // fields that are over.
    let res = call(
        &admin,
        "POST",
        "/api/jots",
        Some(json!({"title": "s", "people": refs(&big, 100)})),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["people"][99], big["id"]);
    assert!(res.json.get("bios").is_none() && res.json.get("names").is_none());
    let get = format!("/api/jots/{}", res.json["id"].as_str().unwrap());
    too_big(&call(&admin, "GET", &format!("{get}?depth=0"), None).await);
    let got = ok(
        &admin,
        "GET",
        &format!("{get}?depth=0&select[names]=true"),
        None,
    )
    .await;
    assert_eq!(got["names"][99], "big");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn rich_text_charges_what_it_shows_of_its_links(pool: PgPool) {
    let admin = live(&pool).await;
    for schema in [
        json!({"slug": "titled", "fields": [{"name": "name", "type": "text"}]}),
        json!({"slug": "essays", "fields": [{"name": "body", "type": "richText",
                                             "relationTo": ["titled"]}]}),
    ] {
        ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    }
    let titled = ok(
        &admin,
        "POST",
        "/api/titled",
        Some(json!({"name": "x".repeat(100_000)})),
    )
    .await;
    // 400 nodes, each showing the 100 KB title: 40 MB of HTML from an 80 KB document.
    let node = json!({"type": "relationship",
                      "attrs": {"relationTo": "titled", "value": titled["id"]}});
    let body = json!({"type": "doc", "content": vec![node; 400]});
    let essay = ok(&admin, "POST", "/api/essays", Some(json!({"body": body}))).await;
    let get = format!("/api/essays/{}", essay["id"].as_str().unwrap());
    too_big(&call(&admin, "GET", &format!("{get}?format=html"), None).await);
    let got = ok(&admin, "GET", &format!("{get}?depth=0"), None).await;
    assert_eq!(got["body"]["content"].as_array().unwrap().len(), 400);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn rich_text_charges_html_for_its_escaping(pool: PgPool) {
    let admin = live(&pool).await;
    for schema in [
        json!({"slug": "titled", "fields": [{"name": "name", "type": "text"}]}),
        json!({"slug": "essays", "fields": [{"name": "body", "type": "richText",
                                             "relationTo": ["titled"]}]}),
    ] {
        ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    }
    let quotes = "\"".repeat(1_000_000);
    let titled = ok(&admin, "POST", "/api/titled", Some(json!({"name": quotes}))).await;
    // 6 nodes showing a 1 MB title: 6 MB as written, but each `"` is `&quot;` in HTML,
    // 36 MB.
    let node = json!({"type": "relationship",
                      "attrs": {"relationTo": "titled", "value": titled["id"]}});
    let body = json!({"type": "doc", "content": vec![node; 6]});
    let essay = ok(&admin, "POST", "/api/essays", Some(json!({"body": body}))).await;
    let get = format!("/api/essays/{}", essay["id"].as_str().unwrap());
    too_big(&call(&admin, "GET", &format!("{get}?format=html"), None).await);
    // JSON copies the 1 MB title six times, as `\"`: 12 MB, under the budget.
    let got = ok(&admin, "GET", &format!("{get}?depth=1"), None).await;
    assert_eq!(
        got["body"]["content"][5]["attrs"]["value"]["name"],
        quotes.as_str()
    );
    ok(&admin, "GET", &format!("{get}?format=markdown"), None).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn live_preview_drops_every_bad_key_at_once(pool: PgPool) {
    let admin = live(&pool).await;
    let mut fields = vec![json!({"name": "title", "type": "text"})];
    for i in 0..20 {
        fields.push(json!({"name": format!("rows{i}"), "type": "array",
                           "fields": [{"name": "x", "type": "number"}]}));
    }
    let schema = json!({"slug": "wide", "fields": fields});
    ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    let doc = ok(&admin, "POST", "/api/wide", Some(json!({"title": "A"}))).await;
    let uri = format!("/api/wide/{}/live-preview", doc["id"].as_str().unwrap());

    // Each key over the error cap on its own; each is judged alone, so all are dropped
    // and the good key still shows.
    let mut data = serde_json::Map::new();
    data.insert("title".into(), json!("Typed"));
    for i in 0..20 {
        data.insert(format!("rows{i}"), json!(vec![json!({"x": "bad"}); 1001]));
    }
    let got = ok(&admin, "POST", &uri, Some(json!({"data": data}))).await;
    assert_eq!(got["title"], "Typed");
    for i in 0..20 {
        let rows = &got[format!("rows{i}")];
        assert!(rows.as_array().is_none_or(Vec::is_empty), "{rows}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_populate_token_reaches_only_its_live_preview(pool: PgPool) {
    let admin = live(&pool).await;
    let page = ok(&admin, "POST", "/api/pages", Some(json!({"path": "a"}))).await;
    let id = page["id"].as_str().unwrap().to_owned();
    let child = ok(
        &admin,
        "POST",
        "/api/pages",
        Some(json!({"path": "b", "parent": id})),
    )
    .await;
    let other = child["id"].as_str().unwrap().to_owned();
    let token = populate_token(&admin, &format!("/api/pages/{id}/preview")).await;
    let t = bearer(&pool, &token).await;
    let uri = format!("/api/pages/{id}/live-preview");

    let before = stored(&pool).await;
    let res = call(&t, "POST", &uri, Some(json!({"data": {"title": "Typed"}}))).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(stored(&pool).await, before);
    assert_eq!(res.json["title"], "Typed");
    assert_eq!(res.headers["cache-control"], "no-store");
    // No joins for a token, as for a read token; the Admin gets them.
    assert!(
        res.json.get("children").is_none_or(Value::is_null),
        "{}",
        res.json
    );
    let mine = ok(&admin, "POST", &uri, Some(json!({"data": {}}))).await;
    assert_eq!(mine["children"]["docs"][0]["id"], other.as_str(), "{mine}");

    // Nothing else: not another document's, not a read, not with a parameter.
    for (method, uri) in [
        ("POST", format!("/api/pages/{other}/live-preview")),
        (
            "POST",
            format!("/api/pages/{}/live-preview", id.to_uppercase()),
        ),
        ("POST", format!("{uri}?depth=1")),
        ("POST", "/api/globals/home/live-preview".into()),
        ("GET", format!("/api/pages/{id}?draft=true")),
        ("PATCH", format!("/api/pages/{id}")),
        ("POST", format!("/api/pages/{id}/preview")),
        ("OPTIONS", uri.clone()),
    ] {
        let res = send(&t, method, &uri, Some(r#"{"data": {}}"#)).await;
        assert_eq!(res.status, 404, "{method} {uri}: {}", res.json);
    }
    // A read token can't populate.
    let read = read_token(&admin, &format!("/api/pages/{id}/preview")).await;
    let read = bearer(&pool, &read).await;
    assert_problem(
        &call(&read, "POST", &uri, Some(json!({"data": {}}))).await,
        404,
    );

    // A global's, through its own route.
    ok(
        &admin,
        "PATCH",
        "/api/globals/home",
        Some(json!({"headline": "Hi"})),
    )
    .await;
    let token = populate_token(&admin, "/api/globals/home/preview").await;
    let t = bearer(&pool, &token).await;
    let got = ok(
        &t,
        "POST",
        "/api/globals/home/live-preview",
        Some(json!({"data": {"headline": "Typed", "nope": 1}})),
    )
    .await;
    assert_eq!(got["headline"], "Typed");
    assert!(got.get("nope").is_none(), "{got}");
    let res = call(&t, "POST", &uri, Some(json!({"data": {}}))).await;
    assert_problem(&res, 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn live_preview_answers_the_site_across_origins(pool: PgPool) {
    let admin = live(&pool).await;
    let page = ok(&admin, "POST", "/api/pages", Some(json!({"path": "a"}))).await;
    let id = page["id"].as_str().unwrap().to_owned();
    let token = populate_token(&admin, &format!("/api/pages/{id}/preview")).await;
    let uri = format!("/api/pages/{id}/live-preview");
    let options = Options {
        live_preview: config(),
        ..Options::default()
    };
    let anon = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    let from = |origin: &str, method: &str, uri: &str, auth: Option<&str>| {
        let mut req = Request::builder()
            .method(method)
            .uri(uri)
            .header("origin", origin);
        if method == "OPTIONS" {
            req = req.header("access-control-request-method", "POST").header(
                "access-control-request-headers",
                "authorization, content-type",
            );
        }
        if let Some(t) = auth {
            req = req.header("authorization", format!("Bearer {t}"));
        }
        req
    };
    let acao = |res: &Res| {
        res.headers
            .get("access-control-allow-origin")
            .map(|v| v.to_str().unwrap().to_owned())
    };
    let varies = |res: &Res| {
        res.headers
            .get_all("vary")
            .iter()
            .any(|v| v.to_str().unwrap().to_ascii_lowercase().contains("origin"))
    };

    // The site's preflight is answered.
    let res = send_with(&anon, from(SITE_ORIGIN, "OPTIONS", &uri, None), None).await;
    assert!(res.status.is_success(), "{}", res.status);
    assert_eq!(acao(&res).as_deref(), Some(SITE_ORIGIN));
    assert_eq!(res.headers["access-control-allow-methods"], "POST");
    assert_eq!(
        res.headers["access-control-allow-headers"],
        "authorization, content-type"
    );
    assert_eq!(res.headers["access-control-max-age"], "600");
    assert_eq!(res.headers["x-content-type-options"], "nosniff");
    assert!(res.headers.contains_key("x-request-id"));
    assert!(varies(&res));
    assert!(
        res.headers
            .get("access-control-allow-credentials")
            .is_none()
    );
    // Its POST, and its errors, carry the origin; never credentials.
    let body = Some(r#"{"data": {"path": "b"}}"#);
    let res = send_with(&anon, from(SITE_ORIGIN, "POST", &uri, Some(&token)), body).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["path"], "b");
    assert_eq!(acao(&res).as_deref(), Some(SITE_ORIGIN));
    assert!(varies(&res));
    assert!(
        res.headers
            .get("access-control-allow-credentials")
            .is_none()
    );
    for auth in [Some("tcp_nope_x"), None] {
        let res = send_with(&anon, from(SITE_ORIGIN, "POST", &uri, auth), body).await;
        assert_problem(&res, 401);
        assert_eq!(acao(&res).as_deref(), Some(SITE_ORIGIN));
        assert!(varies(&res));
    }
    let global = "/api/globals/home/live-preview";
    let res = send_with(&anon, from(SITE_ORIGIN, "OPTIONS", global, None), None).await;
    assert_eq!(acao(&res).as_deref(), Some(SITE_ORIGIN));

    // Another origin gets nothing it could use, though the answer still varies by it.
    for origin in [
        "https://evil.example",
        "https://site.example:444",
        "http://site.example",
        "null",
    ] {
        let res = send_with(&anon, from(origin, "OPTIONS", &uri, None), None).await;
        assert_eq!(acao(&res), None, "{origin}");
        assert!(res.headers.get("access-control-allow-methods").is_none());
        assert!(varies(&res));
        let res = send_with(&anon, from(origin, "POST", &uri, Some(&token)), body).await;
        assert_eq!(acao(&res), None, "{origin}");
        assert!(varies(&res));
    }
    // No other route answers across origins, the site's included.
    for (method, uri) in [
        ("OPTIONS", format!("/api/pages/{id}")),
        ("GET", format!("/api/pages/{id}")),
        ("POST", format!("/api/pages/{id}/preview")),
    ] {
        let res = send_with(&anon, from(SITE_ORIGIN, method, &uri, None), None).await;
        assert_eq!(acao(&res), None, "{method} {uri}");
        assert!(res.headers.get("access-control-allow-methods").is_none());
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn live_preview_without_a_site_is_refused_after_access(pool: PgPool) {
    let admin = live(&pool).await;
    let page = ok(&admin, "POST", "/api/pages", Some(json!({"path": "a"}))).await;
    let id = page["id"].as_str().unwrap().to_owned();
    let bare = admin_app_again(&pool).await;
    let body = Some(json!({"data": {}}));
    let missing = format!("/api/pages/{}/live-preview", uuid::Uuid::now_v7());
    assert_problem(&call(&bare, "POST", &missing, body.clone()).await, 404);
    let uri = format!("/api/pages/{id}/live-preview");
    let res = call(&bare, "POST", &uri, body.clone()).await;
    assert_problem(&res, 409);
    assert!(res.headers.get("access-control-allow-origin").is_none());
    let res = call(
        &bare,
        "POST",
        "/api/globals/home/live-preview",
        body.clone(),
    )
    .await;
    assert_problem(&res, 409);
    // Nobody signed in is told so first.
    let nobody = tachyon_api::router(pool.clone()).await.unwrap();
    assert_problem(&call(&nobody, "POST", &missing, body).await, 401);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_uploads_built_ins_come_from_storage(pool: PgPool) {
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
    let setup = tachyon_api::router_with(pool.clone(), options.clone())
        .await
        .unwrap();
    let body = common::setup_json(&pool, ADMIN, PASSWORD).await;
    let res = send(&setup, "POST", "/api/setup", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let admin = signed_in(setup, ADMIN).await;
    let schema = json!({"slug": "media", "versions": {"drafts": true},
                        "upload": {"focalPoint": true,
                                   "imageSizes": [{"name": "thumb", "width": 2}]},
                        "fields": [{"name": "alt", "type": "text"}]});
    ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    let res = common::upload(
        &admin,
        "POST",
        "/api/media",
        Some(&common::png(4, 4)),
        "a.png",
        None,
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let id = res.json["id"].as_str().unwrap().to_owned();
    let draft = ok(&admin, "GET", &format!("/api/media/{id}?draft=true"), None).await;
    // Real hashes, so keeping them is seen, not two nulls.
    for k in ["sha256", "storedSha256"] {
        assert_eq!(draft[k].as_str().map(str::len), Some(64), "{k}: {draft}");
    }
    let got = ok(
        &admin,
        "POST",
        &format!("/api/media/{id}/live-preview"),
        Some(json!({"data": {
            "alt": "typed", "filename": "b.png", "mimeType": "text/html", "filesize": 1,
            "width": 9, "height": 9, "focalX": 1, "focalY": 1, "url": "https://evil.example/x",
            "thumbnailURL": "https://evil.example/t", "blurhash": "x", "sha256": "x",
            "storedSha256": "x",
            "sizes": {"thumb": {"url": "https://evil.example/s", "width": 1}},
        }})),
    )
    .await;
    assert_eq!(got["alt"], "typed");
    for k in [
        "filename",
        "mimeType",
        "filesize",
        "width",
        "height",
        "focalX",
        "focalY",
        "url",
        "thumbnailURL",
        "blurhash",
        "sha256",
        "storedSha256",
        "sizes",
    ] {
        assert_eq!(got[k], draft[k], "{k}: {got}");
    }
    // A link a field's `filterOptions` doesn't match keeps the stored value, as a save
    // refuses it.
    let schema = json!({"slug": "cards", "fields": [
        {"name": "title", "type": "text"},
        {"name": "pic", "type": "upload", "relationTo": "media",
         "filterOptions": {"alt": {"equals": "ok"}}}]});
    ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    let card = ok(&admin, "POST", "/api/cards", Some(json!({"title": "c"}))).await;
    let uri = format!("/api/cards/{}/live-preview", card["id"].as_str().unwrap());
    let publish = format!("/api/media/{id}/publish");
    ok(&admin, "POST", &publish, None).await;
    let data = json!({"data": {"pic": id, "title": "d"}});
    let got = ok(&admin, "POST", &uri, Some(data.clone())).await;
    assert_eq!(got["title"], "d");
    assert!(got.get("pic").is_none_or(Value::is_null), "{got}");
    ok(
        &admin,
        "PATCH",
        &format!("/api/media/{id}"),
        Some(json!({"alt": "ok"})),
    )
    .await;
    ok(&admin, "POST", &publish, None).await;
    let got = ok(&admin, "POST", &uri, Some(data.clone())).await;
    assert_eq!(got["pic"]["id"], id.as_str(), "{got}");

    // Checking `filterOptions` locks nothing: the linked row's `xmax` stays as it was, and
    // a writer holding that row doesn't hold up the preview.
    let doc_id: uuid::Uuid = id.parse().unwrap();
    let xmax = async || -> String {
        sqlx::query_scalar("SELECT string_agg(xmax::text, ',') FROM documents WHERE id = $1")
            .bind(doc_id)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let before = xmax().await;
    ok(&admin, "POST", &uri, Some(data.clone())).await;
    assert_eq!(xmax().await, before);
    let mut hold = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM documents WHERE id = $1 FOR UPDATE")
        .bind(doc_id)
        .execute(&mut *hold)
        .await
        .unwrap();
    // The row stays held until the preview has answered, so one that locked it would wait
    // forever: only that hang runs out this long, not a slow machine.
    let res = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        call(&admin, "POST", &uri, Some(data)),
    )
    .await
    .expect("the preview doesn't wait on the writer");
    assert_eq!(res.json["pic"]["id"], id.as_str(), "{}", res.json);
    hold.rollback().await.unwrap();
}

/// A token for a collection made on another server is good on one whose listener hasn't
/// heard of it yet: checking the token catches that server up. A made-up token naming a
/// collection nothing holds is refused as before.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_server_behind_takes_a_token_for_a_collection_made_elsewhere(pool: PgPool) {
    let admin = site(&pool).await;
    tachyon_api::deafen_next_listener(&pool);
    let options = Options {
        live_preview: config(),
        ..Options::default()
    };
    let deaf = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();

    let schema = json!({"slug": "jots", "versions": {"drafts": true},
                        "admin": {"preview": {"url": "/{path}"}},
                        "fields": [{"name": "path", "type": "text"}]});
    ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    let jot = ok(&admin, "POST", "/api/jots", Some(json!({"path": "j"}))).await;
    let id = jot["id"].as_str().unwrap().to_owned();
    let token = read_token(&admin, &format!("/api/jots/{id}/preview")).await;

    let t = with_key(deaf.clone(), &token);
    let read = ok(&t, "GET", &format!("/api/jots/{id}?draft=true"), None).await;
    assert_eq!(read["path"], "j", "{read}");

    let made_up = with_key(deaf, "tcp_nothing_nothing");
    let res = call(
        &made_up,
        "GET",
        &format!("/api/ghosts/{id}?draft=true"),
        None,
    )
    .await;
    assert_problem(&res, 401);
}
