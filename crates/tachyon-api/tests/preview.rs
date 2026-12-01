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
               "admin": {"livePreview": {"url": "/{collection}/{headline}"}},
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
    let res = call(&admin, "POST", "/api/globals/home/preview", None).await;
    assert_eq!(
        *preview(&res),
        json!({"preview": null, "livePreview": {"url": format!("{SITE}/home/Hi"),
                                                  "breakpoints": [bp("desktop", 1440)]}})
    );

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
    assert_problem(&call(&viewer, "POST", &uri, None).await, 403);
    assert_problem(
        &call(&viewer, "POST", "/api/globals/home/preview", None).await,
        403,
    );
    assert_problem(&call(&author, "GET", &draft_get, None).await, 404);
    assert_problem(&call(&author, "POST", &uri, None).await, 404);
    // Without drafts, a published read is enough.
    assert_eq!(
        preview(&call(&viewer, "POST", &note_uri, None).await)["livePreview"]["url"],
        format!("{SITE}/root/n")
    );

    // No site to preview on: 409, once the caller is let in.
    let unset = app_with(&pool, ADMIN, LivePreviewConfig::default()).await;
    for u in [uri.as_str(), "/api/globals/home/preview"] {
        let res = call(&unset, "POST", u, None).await;
        assert_problem(&res, 409);
        assert_eq!(
            res.json["detail"],
            "Set [live_preview] site_url to preview."
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn admin_is_checked_and_saved_as_a_change(pool: PgPool) {
    let admin = site(&pool).await;
    for (extra, detail) in [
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
            Some(json!({"slug": "pages", "admin": extra, "fields": []})),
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
        preview(&call(&admin, "POST", &uri, None).await)["preview"],
        format!("{SITE}/n/n")
    );
}
