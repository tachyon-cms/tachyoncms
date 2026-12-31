//! The authorization matrix (G4 item 1, auth routes; step 22 adds the rest), session and
//! key lifecycle (item 4) and cross-site rules (item 5). Driven by the route table: who
//! may call a route is its `Who`, never a list kept here.

mod common;
#[path = "common/needs.rs"]
mod needs;
#[path = "common/principals.rs"]
mod principals;

use std::time::Instant;

use axum::http::{HeaderValue, Method};
use serde_json::json;
use sqlx::PgPool;
use tachyon_api::{AuthConfig, AuthState, LimitRule, Who, route_table};

use needs::{PASSWORD, call, concrete, request_from};
use principals::{
    P, POSTS, SUCCESS, World, answer, cookie, expected, in_auth_area, lists_user, world,
};

/// What a password change or the recovery sets.
const NEW_PASSWORD: &str = "another horse battery";

/// Every route under `/api/auth`, `/api/setup`, `/api/users` and `/api/access`, sent as
/// every principal with its needs made for that principal, answers what `expected` reads
/// off the row's `Who`. Each (route, principal) that doesn't is one line of the failure.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn auth_routes_answer_each_principal_as_the_table_says(pool: PgPool) {
    let started = Instant::now();
    let mut world = world(pool).await;
    let rows: Vec<_> = route_table().into_iter().filter(in_auth_area).collect();
    let principals = P::all();
    let mut wrong = Vec::new();
    for row in &rows {
        for p in &principals {
            let want = expected(row, p);
            let (made, uri, body) = world.prepare(row, *p).await;
            let collection = made.collection.as_deref().unwrap_or(POSTS);
            let res = world
                .send_as(*p, collection, row.method.clone(), &uri, body.as_deref())
                .await;
            if res.status.as_u16() != want {
                wrong.push(format!(
                    "  {} {} as {p:?} ({uri}): expected {want}, got {} {}",
                    row.method, row.path, res.status, res.json
                ));
            } else if row.path == "/api/users/access" && want == 200 {
                // A 200 can still leak: the body answers for the user only when it may.
                let user = made.user.as_deref().unwrap();
                let body = match lists_user(p) {
                    true => res
                        .json
                        .as_object()
                        .is_some_and(|m| m.len() == 1 && m.contains_key(user)),
                    false => res.json == json!({}),
                };
                if !body {
                    wrong.push(format!(
                        "  {} {} as {p:?} ({uri}): {} the user, got {}",
                        row.method,
                        row.path,
                        if lists_user(p) {
                            "should answer for just"
                        } else {
                            "should answer {} for"
                        },
                        res.json
                    ));
                }
            }
            if row.path == "/api/auth/password" {
                world.restore().await;
            }
        }
    }
    eprintln!(
        "matrix: {} routes x {} principals = {} requests in {:?}",
        rows.len(),
        principals.len(),
        rows.len() * principals.len(),
        started.elapsed()
    );
    assert!(
        wrong.is_empty(),
        "{} of {} answers aren't what the table says:\n{}",
        wrong.len(),
        rows.len() * principals.len(),
        wrong.join("\n")
    );
}

/// Every row of the table has what the matrix needs: its sample's needs are ones the world
/// makes, for a principal's own fixtures and another's, filling every placeholder; and every
/// row the matrix covers has its answer in `SUCCESS`, which names no row that's gone.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_route_without_a_matrix_row_fails(pool: PgPool) {
    let world = world(pool).await;
    let table = route_table();
    const PLACEHOLDERS: [&str; 8] = [
        "{collection}",
        "{slug}",
        "{id}",
        "{vid}",
        "{share}",
        "{filename}",
        "{*path}",
        "{soon}",
    ];
    for row in &table {
        assert_ne!(row.who, Who::Host, "{} {} is served", row.method, row.path);
        for p in [P::Admin, P::AuthorOther] {
            let (_, uri, body) = world.prepare(row, p).await;
            let left = |text: &str| PLACEHOLDERS.iter().find(|ph| text.contains(*ph)).copied();
            let what = format!("{} {} for {p:?}", row.method, row.path);
            assert_eq!(left(&uri), None, "{what}: {uri}");
            assert_eq!(body.as_deref().and_then(left), None, "{what}: {body:?}");
        }
        if in_auth_area(row) {
            let rows = SUCCESS
                .iter()
                .filter(|(m, path, _)| row.method == *m && row.path == *path)
                .count();
            assert_eq!(rows, 1, "{} {} in SUCCESS", row.method, row.path);
        }
    }
    for (method, path, _) in SUCCESS {
        assert!(
            table
                .iter()
                .any(|r| r.method == *method && r.path == *path && in_auth_area(r)),
            "SUCCESS names {method} {path}, which isn't a covered row"
        );
    }
}

/// `/api/auth/me` as the browser holding `cookie`: its status.
async fn me_by_cookie(world: &World, cookie: &str) -> u16 {
    world
        .as_cookie(cookie, Method::GET, "/api/auth/me", None)
        .await
        .status
        .as_u16()
}

/// `uri` with `token` as the bearer: its status.
async fn by_bearer(world: &World, token: &str, uri: &str) -> u16 {
    world
        .as_bearer(token, Method::GET, uri)
        .await
        .status
        .as_u16()
}

/// A logout ends the session it's sent with, as a cookie or a bearer token, and no other.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn logout_ends_the_session(pool: PgPool) {
    let world = world(pool).await;
    let editor = world.ids["editor"];
    let (_, bearer) = world.session(editor).await;
    let browser = cookie(&world.session(editor).await.1);
    let (_, other) = world.session(editor).await;

    let res = world
        .as_cookie(&browser, Method::POST, "/api/auth/logout", None)
        .await;
    assert_eq!(res.status, 204, "{}", res.json);
    let cleared = res.headers["set-cookie"].to_str().unwrap();
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
    // A stale cookie reads as signed out.
    assert_eq!(me_by_cookie(&world, &browser).await, 401);

    let res = world
        .as_bearer(&bearer, Method::POST, "/api/auth/logout")
        .await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_eq!(by_bearer(&world, &bearer, "/api/auth/me").await, 401);
    assert_eq!(by_bearer(&world, &other, "/api/auth/me").await, 200);
}

/// A user's other sessions and keys, each working first.
struct Holdings {
    current: String,
    other: String,
    key: String,
}

async fn holdings(world: &World, user: uuid::Uuid) -> Holdings {
    let h = Holdings {
        current: cookie(&world.session(user).await.1),
        other: world.session(user).await.1,
        key: world.key(user, &[format!("{POSTS}:read")]).await.1,
    };
    assert_eq!(me_by_cookie(world, &h.current).await, 200);
    assert_eq!(by_bearer(world, &h.other, "/api/auth/me").await, 200);
    assert_eq!(by_bearer(world, &h.key, "/api/access").await, 200);
    h
}

/// Signing in as `email` with `password`: its status. One Argon2 check.
async fn login(world: &World, email: &str, password: &str) -> u16 {
    let body = json!({"email": email, "password": password}).to_string();
    let req = request_from(
        "198.51.100.1".parse().unwrap(),
        Method::POST,
        "/api/auth/login",
        Some(&body),
    );
    call(&world.site.app, req).await.status().as_u16()
}

/// A password change ends every other session and revokes every key, and keeps the session
/// it was made from; the old password no longer signs in.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_password_change_ends_other_sessions(pool: PgPool) {
    let world = world(pool).await;
    let h = holdings(&world, world.ids["editor"]).await;
    let body = json!({"current": PASSWORD, "new": NEW_PASSWORD});
    let res = world
        .as_cookie(&h.current, Method::POST, "/api/auth/password", Some(body))
        .await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_eq!(me_by_cookie(&world, &h.current).await, 200);
    assert_eq!(by_bearer(&world, &h.other, "/api/auth/me").await, 401);
    assert_eq!(by_bearer(&world, &h.key, "/api/access").await, 401);
    assert_eq!(login(&world, "editor@example.com", PASSWORD).await, 401);
    assert_eq!(login(&world, "editor@example.com", NEW_PASSWORD).await, 200);
}

/// `tachyon users set-password` (`users_cmd::set_password`), through the change it makes
/// (`auth::host_set_password`), minus its prompt: every session and key ends. The command
/// itself, end to end, is `crates/tachyon/tests/users.rs`'s `set_password_ends_every_session`
/// and `set_password_revokes_the_keys`; `--keep-keys` is `set_password_keep_keys_leaves_them_working`.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_recovery_cli_ends_every_session_and_key(pool: PgPool) {
    use tachyon_db::auth;
    let world = world(pool.clone()).await;
    let id = world.ids["editor"];
    let h = holdings(&world, id).await;
    let hash = AuthState::new(AuthConfig::default())
        .unwrap()
        .checked_hash(NEW_PASSWORD, "editor@example.com")
        .await
        .unwrap();
    let reset = auth::host_set_password(&pool, id, &hash, false, Default::default())
        .await
        .unwrap();
    // `holdings` made a cookie and a bearer session, and one key.
    assert_eq!((reset.sessions, reset.keys), (2, 1), "{reset:?}");
    assert_eq!(me_by_cookie(&world, &h.current).await, 401);
    assert_eq!(by_bearer(&world, &h.other, "/api/auth/me").await, 401);
    assert_eq!(by_bearer(&world, &h.key, "/api/access").await, 401);
    assert_eq!(login(&world, "editor@example.com", NEW_PASSWORD).await, 200);
}

/// A role change reaches a live session and the user's keys on their next request: up to
/// Admin, the Users routes open; down to Viewer, they close again, keys included.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_role_change_applies_on_the_next_request(pool: PgPool) {
    let world = world(pool).await;
    let id = world.ids["editor"];
    let (_, session) = world.session(id).await;
    let set = async |role: &str| {
        let body = json!({ "role": role });
        world
            .site
            .ok(Method::PATCH, &format!("/api/users/{id}"), body)
            .await;
    };
    // An `admin` key, made through the keys route while they're an Admin.
    set("admin").await;
    let body = json!({"name": "site", "scopes": ["admin"]});
    let browser = cookie(&world.session(id).await.1);
    let made = world
        .as_cookie(&browser, Method::POST, "/api/auth/keys", Some(body))
        .await;
    assert_eq!(made.status, 201, "{}", made.json);
    let key = made.json["key"].as_str().unwrap().to_owned();
    set("editor").await;
    let users = "/api/users";
    let both = async |want: u16| {
        assert_eq!(by_bearer(&world, &session, users).await, want, "session");
        assert_eq!(by_bearer(&world, &key, users).await, want, "key");
    };
    both(403).await;
    set("admin").await;
    both(200).await;
    set("viewer").await;
    both(403).await;
    let res = world.as_bearer(&session, Method::GET, "/api/auth/me").await;
    assert_eq!(res.json["role"], "viewer", "{}", res.json);
}

/// Deleting a user stops their sessions, cookie or bearer, their keys and their share
/// links on the next request.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_deleted_users_session_and_keys_stop_at_once(pool: PgPool) {
    let world = world(pool).await;
    let id = world.ids["editor"];
    let h = holdings(&world, id).await;
    let doc = &world.doc;
    let res = world
        .as_cookie(
            &h.current,
            Method::POST,
            &format!("/api/posts/{doc}/share"),
            None,
        )
        .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let link = res.json["token"].as_str().unwrap().to_owned();
    let read = format!("/api/posts/{doc}?draft=true");
    let shared = async || {
        let mut req = request_from("198.51.100.2".parse().unwrap(), Method::GET, &read, None);
        let headers = req.headers_mut();
        let bearer = HeaderValue::from_str(&format!("Bearer {link}")).unwrap();
        headers.insert("authorization", bearer);
        headers.insert("tachyon-share", HeaderValue::from_static("1"));
        answer(call(&world.site.app, req).await)
            .await
            .status
            .as_u16()
    };
    assert_eq!(shared().await, 200);

    let (status, json) = world
        .site
        .send(
            &Method::DELETE,
            &format!("/api/users/{id}"),
            None,
            Some(&world.site.admin),
        )
        .await;
    assert_eq!(status, 204, "{json}");
    assert_eq!(me_by_cookie(&world, &h.current).await, 401);
    assert_eq!(by_bearer(&world, &h.other, "/api/auth/me").await, 401);
    assert_eq!(by_bearer(&world, &h.key, "/api/access").await, 401);
    assert_eq!(shared().await, 401);
}

/// The session, key and share routes under `/api/auth` reach only the caller's own: an
/// Admin, by session or `admin` key, ending someone else's gets the 404 of one that isn't
/// there (`auth::revoke_session`, `revoke_api_key`, `revoke_share` all match on the
/// caller's user), and theirs keep working. An Admin ends another's sessions and keys by
/// changing their password instead (`users::update`).
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_admin_ends_only_their_own_sessions_keys_and_links(pool: PgPool) {
    let world = world(pool).await;
    let editor = world.ids["editor"];
    let (session, token) = world.session(editor).await;
    let (key, secret) = world.key(editor, &[format!("{POSTS}:read")]).await;
    let browser = cookie(&world.session(editor).await.1);
    let doc = &world.doc;
    let minted = world
        .as_cookie(
            &browser,
            Method::POST,
            &format!("/api/posts/{doc}/share"),
            None,
        )
        .await;
    assert_eq!(minted.status, 201, "{}", minted.json);
    let share = minted.json["id"].as_str().unwrap().to_owned();
    let theirs = |what: &str| match what {
        "session" => format!("/api/auth/sessions/{session}"),
        "key" => format!("/api/auth/keys/{key}"),
        _ => format!("/api/auth/shares/{share}"),
    };
    let admin = world.ids["admin"];
    let admin_key = world.key(admin, &["admin".to_owned()]).await.1;
    for what in ["session", "key", "share"] {
        let browser = cookie(&world.session(admin).await.1);
        let res = world
            .as_cookie(&browser, Method::DELETE, &theirs(what), None)
            .await;
        assert_eq!(res.status, 404, "Admin session, {what}: {}", res.json);
        let res = world
            .as_bearer(&admin_key, Method::DELETE, &theirs(what))
            .await;
        // Keys are managed from a session only.
        let want = if what == "key" { 403 } else { 404 };
        assert_eq!(res.status, want, "admin key, {what}: {}", res.json);
    }
    let res = world
        .as_bearer(&admin_key, Method::DELETE, "/api/auth/shares")
        .await;
    assert_eq!(res.json, json!({"revoked": 0}), "{}", res.status);
    assert_eq!(by_bearer(&world, &token, "/api/auth/me").await, 200);
    assert_eq!(by_bearer(&world, &secret, "/api/access").await, 200);
    let listed = world
        .as_cookie(&browser, Method::GET, "/api/auth/shares", None)
        .await;
    let ids: Vec<&str> = listed.json["docs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["id"].as_str())
        .collect();
    assert_eq!(ids, [share.as_str()], "{}", listed.json);
}

/// No key makes or rotates a key, whatever its scope, `admin` included; and a session
/// whose role can't manage users can't make an `admin` key.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_key_cant_create_a_wider_key(pool: PgPool) {
    let world = world(pool).await;
    let admin = world.ids["admin"];
    for scope in principals::KEY_SCOPES {
        let scope = scope.replace("{collection}", POSTS);
        let (id, key) = world.key(admin, std::slice::from_ref(&scope)).await;
        for scopes in [json!(["admin"]), json!([scope])] {
            let body = json!({"name": "wider", "scopes": scopes}).to_string();
            let mut req = request_from(
                "198.51.100.3".parse().unwrap(),
                Method::POST,
                "/api/auth/keys",
                Some(&body),
            );
            let bearer = HeaderValue::from_str(&format!("Bearer {key}")).unwrap();
            req.headers_mut().insert("authorization", bearer);
            let res = answer(call(&world.site.app, req).await).await;
            assert_eq!(res.status, 403, "{scope} makes {scopes}: {}", res.json);
        }
        let rotate = format!("/api/auth/keys/{id}/rotate");
        let res = world.as_bearer(&key, Method::POST, &rotate).await;
        assert_eq!(res.status, 403, "{scope} rotates itself: {}", res.json);
    }
    let body = json!({"name": "wider", "scopes": ["admin"]});
    for (name, want) in [
        ("viewer", 403),
        ("author", 403),
        ("editor", 403),
        ("admin", 201),
    ] {
        let browser = cookie(&world.session(world.ids[name]).await.1);
        let res = world
            .as_cookie(&browser, Method::POST, "/api/auth/keys", Some(body.clone()))
            .await;
        assert_eq!(res.status, want, "{name}: {}", res.json);
    }
}

/// Every write a cookie can make (from the table: an unsafe method on a route behind the
/// session layer whose `Who` isn't `Public`) is refused as cross-site with a foreign
/// `Origin`, a `null` one, or none; with our own it isn't.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn every_cookie_write_refuses_a_foreign_or_missing_origin(pool: PgPool) {
    let world = world(pool).await;
    let rows: Vec<_> = route_table()
        .into_iter()
        .filter(|r| !r.method.is_safe() && r.who != Who::Public && r.limit != LimitRule::None)
        .collect();
    assert!(rows.len() > 50, "{} writes", rows.len());
    let admin = world.ids["admin"];
    let mut wrong = Vec::new();
    for row in &rows {
        let uri = concrete(row.path);
        for origin in [
            Some("https://evil.example"),
            // Our host on another port or scheme is another origin.
            Some("http://localhost:3001"),
            Some("https://localhost:3000"),
            Some("null"),
            None,
            Some(common::ORIGIN),
        ] {
            // A session of its own, as a refusal that failed open could end one.
            let browser = cookie(&world.session(admin).await.1);
            let mut req = request_from(
                "198.51.100.4".parse().unwrap(),
                row.method.clone(),
                &uri,
                row.sample.body,
            );
            req.headers_mut().insert("cookie", browser.parse().unwrap());
            if let Some(origin) = origin {
                req.headers_mut()
                    .insert("origin", HeaderValue::from_str(origin).unwrap());
            }
            let res = answer(call(&world.site.app, req).await).await;
            let refused = res.status == 403 && res.json["code"] == "origin";
            if refused != (origin != Some(common::ORIGIN)) {
                wrong.push(format!(
                    "  {} {} with Origin {origin:?}: {} {}",
                    row.method, row.path, res.status, res.json
                ));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "cross-site answers:\n{}",
        wrong.join("\n")
    );
}

/// No route but the two live preview routes sends a CORS header, to the site's origin or
/// any other, on its own method or a preflight; those two name the site's origin alone,
/// never with credentials.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn only_the_preview_routes_send_cors_headers(pool: PgPool) {
    const SITE: &str = "https://site.example";
    const LIVE: [&str; 2] = [
        "/api/{collection}/{id}/live-preview",
        "/api/globals/{slug}/live-preview",
    ];
    let world = world(pool).await;
    let table = route_table();
    assert!(
        LIVE.iter().all(|l| table.iter().any(|r| r.path == *l)),
        "both live preview routes are in the table"
    );
    let mut wrong = Vec::new();
    for row in &table {
        let uri = concrete(row.path);
        for method in [row.method.clone(), Method::OPTIONS] {
            for origin in [SITE, "https://evil.example"] {
                let mut req = request_from(
                    "198.51.100.5".parse().unwrap(),
                    method.clone(),
                    &uri,
                    row.sample.body.filter(|_| method != Method::OPTIONS),
                );
                let headers = req.headers_mut();
                headers.insert("origin", HeaderValue::from_static(origin));
                if method == Method::OPTIONS {
                    headers.insert(
                        "access-control-request-method",
                        HeaderValue::from_static("POST"),
                    );
                }
                let res = answer(call(&world.site.app, req).await).await;
                let cors: Vec<String> = res
                    .headers
                    .keys()
                    .map(|k| k.as_str().to_owned())
                    .filter(|k| k.starts_with("access-control-"))
                    .collect();
                let allowed = LIVE.contains(&row.path) && origin == SITE;
                let names_site = res
                    .headers
                    .get("access-control-allow-origin")
                    .is_some_and(|v| v == SITE);
                let ok = match allowed {
                    true => names_site && !cors.iter().any(|k| k.ends_with("allow-credentials")),
                    false => cors.is_empty(),
                };
                if !ok {
                    wrong.push(format!(
                        "  {method} {} (row {}) from {origin}: {} {cors:?}",
                        row.path, row.method, res.status
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "CORS answers:\n{}", wrong.join("\n"));
}

/// Login takes JSON only, so a cross-site form can't sign a browser in to the attacker's
/// account: the right email and password as a form or plain text are refused, and no cookie
/// is set.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn login_refuses_a_body_that_isnt_json(pool: PgPool) {
    let world = world(pool).await;
    let json = json!({"email": "editor@example.com", "password": PASSWORD}).to_string();
    let form = format!(
        "email=editor%40example.com&password={}",
        PASSWORD.replace(' ', "+")
    );
    for (kind, body) in [
        ("application/x-www-form-urlencoded", form.as_str()),
        ("text/plain", json.as_str()),
        ("multipart/form-data; boundary=x", json.as_str()),
    ] {
        let mut req = request_from(
            "198.51.100.6".parse().unwrap(),
            Method::POST,
            "/api/auth/login",
            Some(body),
        );
        req.headers_mut()
            .insert("content-type", HeaderValue::from_static(kind));
        let res = answer(call(&world.site.app, req).await).await;
        assert!(
            res.status.is_client_error() && res.status != 429,
            "{kind}: {} {}",
            res.status,
            res.json
        );
        assert!(
            !res.headers.contains_key("set-cookie"),
            "{kind} set a cookie"
        );
    }
    // The same account signs in with JSON, so the refusals were the body's kind.
    assert_eq!(login(&world, "editor@example.com", PASSWORD).await, 200);
}
