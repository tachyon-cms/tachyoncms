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
            "admin.livePreview.url: `{token}` can only go in a preview url",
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
    let admin = site(&pool).await;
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

/// `site`, plus `pages` (drafts, a preview URL with `{token}`, a live preview, a link to
/// `posts`, a `parent` page and its `children` joined) and the `banner` global (drafts, a
/// preview URL with `{token}`).
async fn tokened(pool: &PgPool) -> Router {
    let admin = site(pool).await;
    for schema in [
        json!({"slug": "pages", "versions": {"drafts": true},
               "admin": {"preview": {"url": "/preview?path={path}&token={token}"},
                         "livePreview": {"url": "/{path}"}},
               "fields": [{"name": "path", "type": "text"}, {"name": "title", "type": "text"},
                          {"name": "post", "type": "relationship", "relationTo": "posts"},
                          {"name": "parent", "type": "relationship", "relationTo": "pages"},
                          {"name": "children", "type": "join", "collection": "pages",
                           "on": "parent"}]}),
        json!({"slug": "banner", "kind": "global", "versions": {"drafts": true},
               "admin": {"preview": {"url": "/b?token={token}"}},
               "fields": [{"name": "headline", "type": "text"}]}),
    ] {
        ok(&admin, "POST", "/api/admin/collections", Some(schema)).await;
    }
    admin
}

/// The `read` token in the preview URL `uri` answers with.
async fn read_token(app: &Router, uri: &str) -> String {
    let answer = preview(&call(app, "POST", uri, None).await);
    let url = answer["preview"].as_str().unwrap().to_owned();
    url.split_once("token=").unwrap().1.to_owned()
}

/// The API signed out, sending `token` as its bearer.
async fn bearer(pool: &PgPool, token: &str) -> Router {
    with_key(tachyon_api::router(pool.clone()).await.unwrap(), token)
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

    let res = call(&admin, "POST", &format!("/api/pages/{id}/preview"), None).await;
    let url = preview(&res)["preview"].as_str().unwrap().to_owned();
    assert!(
        url.starts_with(&format!("{SITE}/preview?path=a&token=tcp_")),
        "{url}"
    );
    let token = url.split_once("token=").unwrap().1.to_owned();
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
        assert_problem(&res, 403);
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
        assert_problem(&res, 403);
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
        assert_eq!(res.status, 403, "{method} {uri}: {}", res.json);
    }

    // Where there are no drafts, it reads what's published.
    let leaflets = json!({"slug": "leaflets", "admin": {"preview": {"url": "/l?token={token}"}},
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
    assert_problem(
        &call(&theirs, "GET", &format!("{one}?draft=true"), None).await,
        403,
    );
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
        assert_eq!(res.status, 403, "{method} {uri}: {}", res.json);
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
        403,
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

/// Asks `app` for document `id`'s preview while `delete` runs in a transaction that
/// commits only once the ask waits on its row lock: what's deleted is gone between the
/// ask's own checks, which read before the delete, and its token's insert, which can't.
async fn mint_racing(pool: &PgPool, app: &Router, id: &str, delete: &'static str) -> Res {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(delete).execute(&mut *tx).await.unwrap();
    let (app, uri) = (app.clone(), format!("/api/pages/{id}/preview"));
    let ask = tokio::spawn(async move { call(&app, "POST", &uri, None).await });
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
    .expect("the preview never waited on the delete");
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
