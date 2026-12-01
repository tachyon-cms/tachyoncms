mod common;

use axum::Router;
use common::{ADMIN, Res, add_user, admin_app, assert_problem, send, signed_in, with_key};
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
               "fields": [{"name": "path", "type": "text"}]}),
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

fn preview(res: &Res) -> &Value {
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.headers["cache-control"], "no-store");
    &res.json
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
        *preview(&call(&admin, "POST", &uri, None).await),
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
        *preview(&res),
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
        *preview(&res),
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
    assert_eq!(
        *preview(&res),
        json!({"preview": null, "livePreview": null})
    );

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
        *preview(&res),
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
            json!({"preview": {"url": "/p/{token}"}}),
            "admin.preview.url: `{token}` isn't available yet",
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
    assert_eq!(
        *preview(&res),
        json!({"preview": null, "livePreview": null})
    );
}

/// The first Admin, signed in, on an app without live preview settings.
async fn admin_app_again(pool: &PgPool) -> Router {
    signed_in(tachyon_api::router(pool.clone()).await.unwrap(), ADMIN).await
}
