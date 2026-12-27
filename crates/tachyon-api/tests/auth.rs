#![allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]

mod common;

use std::time::Duration;

use axum::Router;
use axum::http::Request;
use common::{Res, assert_problem, send, send_with};
use serde_json::{Value, json};
use sqlx::PgPool;

const PASSWORD: &str = "a long enough passphrase";
const ORIGIN: &str = "http://localhost:3000";

async fn setup(app: &Router, pool: &PgPool) -> Res {
    setup_with(app, &common::setup_token(pool).await).await
}

/// Setup with `token`, which may be wrong.
async fn setup_with(app: &Router, token: &str) -> Res {
    let body = json!({"email": "Admin@Example.com", "name": "Ada", "password": PASSWORD,
                      "token": token});
    send_with(
        app,
        Request::builder().method("POST").uri("/api/setup"),
        Some(&body.to_string()),
    )
    .await
}

async fn login(app: &Router, email: &str, password: &str, bearer: bool) -> Res {
    let body = json!({"email": email, "password": password, "bearer": bearer});
    send_with(
        app,
        Request::builder().method("POST").uri("/api/auth/login"),
        Some(&body.to_string()),
    )
    .await
}

/// The session cookie a response set, as `name=value`.
fn cookie(res: &Res) -> String {
    let set = res.headers["set-cookie"].to_str().unwrap();
    set.split(';').next().unwrap().to_owned()
}

async fn as_cookie(
    app: &Router,
    cookie: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> Res {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("cookie", cookie)
        .header("origin", ORIGIN);
    send_with(app, req, body.map(|b| b.to_string()).as_deref()).await
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn setup_creates_the_first_admin_once(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    assert_eq!(
        send(&app, "GET", "/api/setup", None).await.json,
        json!({"needed": true, "publicUrl": "http://localhost:3000", "tokenRequired": true})
    );
    // Both with the one token, as two tabs opened from the same link would send it.
    let token = common::setup_token(&pool).await;
    let (a, b) = tokio::join!(setup_with(&app, &token), setup_with(&app, &token));
    let mut statuses = [a.status.as_u16(), b.status.as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [201, 409], "exactly one setup wins");
    assert_eq!(count_admins(&pool).await, 1);
    let winner = if a.status == 201 { a } else { b };
    assert_eq!(winner.json["email"], "admin@example.com");
    assert_eq!(winner.json["role"], "admin");
    assert_eq!(winner.json["name"], "Ada");
    assert!(
        winner.json.get("passwordHash").is_none() && winner.json.get("password_hash").is_none()
    );
    assert_eq!(
        send(&app, "GET", "/api/setup", None).await.json,
        json!({"needed": false, "publicUrl": "http://localhost:3000", "tokenRequired": true})
    );
}

async fn count_admins(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM accounts WHERE role = 'admin'")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn stored_tokens(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM setup_tokens")
        .fetch_one(pool)
        .await
        .unwrap()
}

const SETUP_TOKEN_DETAIL: &str = "The setup token is missing or wrong. It's in the server log, \
                                  or run tachyon setup-token on the host.";

fn assert_setup_token_refused(res: &Res) {
    assert_problem(res, 403);
    assert_eq!(res.json["code"], "setup_token");
    assert_eq!(res.json["detail"], SETUP_TOKEN_DETAIL);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn setup_needs_the_token(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    // Before any token is stored, every token is wrong.
    assert_setup_token_refused(&setup_with(&app, "").await);
    let token = common::setup_token(&pool).await;
    let body = json!({"email": "a@b.co", "name": "A", "password": PASSWORD});
    let missing = send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
    assert_setup_token_refused(&missing);
    for wrong in [
        "",
        "x",
        &token[1..],
        &format!("{token}x"),
        &token.to_uppercase(),
    ] {
        assert_setup_token_refused(&setup_with(&app, wrong).await);
    }
    assert_eq!(count_admins(&pool).await, 0);
    assert_eq!(setup_with(&app, &token).await.status, 201);
    // The token is never sent back.
    let after = send(&app, "GET", "/api/setup", None).await;
    assert!(!after.json.to_string().contains(&token));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_wrong_token_is_refused_before_hashing(pool: PgPool) {
    // A breach service that never answers, which every password goes to before it's hashed:
    // a wrong token must reach neither it nor the password rules.
    let options = tachyon_api::Options {
        auth: tachyon_api::auth::AuthConfig {
            breach_check: true,
            breach_check_url: "http://192.0.2.1:9".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    common::setup_token(&pool).await;
    let start = std::time::Instant::now();
    for password in ["short", PASSWORD] {
        let body = json!({"email": "a@b.co", "name": "A", "password": password,
                          "token": "wrong"});
        let res = send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
        assert_setup_token_refused(&res);
    }
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(
        stored_tokens(&pool).await,
        1,
        "a wrong token leaves the right one"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn setup_deletes_the_token(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    let token = common::setup_token(&pool).await;
    // A refused setup keeps it, for the owner to try again.
    let body = json!({"email": "nope", "name": "A", "password": PASSWORD, "token": token});
    assert_problem(
        &send(&app, "POST", "/api/setup", Some(&body.to_string())).await,
        422,
    );
    assert_eq!(stored_tokens(&pool).await, 1);
    assert_eq!(setup_with(&app, &token).await.status, 201);
    assert_eq!(stored_tokens(&pool).await, 0);
    // Used once: setup is done, so the same token now meets a 409, and no new token can be
    // made.
    assert_problem(&setup_with(&app, &token).await, 409);
    assert!(matches!(
        tachyon_api::auth::setup_token::replace(&pool).await,
        Err(tachyon_db::DbError::Conflict(_))
    ));
    assert_eq!(
        tachyon_api::auth::setup_token::on_start(&pool)
            .await
            .unwrap(),
        None
    );
    assert_eq!(stored_tokens(&pool).await, 0);
    assert_eq!(count_admins(&pool).await, 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_replaced_token_no_longer_works(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    let old = common::setup_token(&pool).await;
    let new = common::setup_token(&pool).await;
    assert_ne!(old, new);
    assert_setup_token_refused(&setup_with(&app, &old).await);
    assert_eq!(setup_with(&app, &new).await.status, 201);
}

/// Setup counts a deleted user's account as setup done, everywhere, so deleting every user
/// never leaves a setup screen asking for a token nobody can get.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn setup_stays_done_with_every_user_deleted(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    let token = common::setup_token(&pool).await;
    assert_eq!(setup_with(&app, &token).await.status, 201);
    sqlx::query(
        "UPDATE documents SET deleted_at = now() WHERE id IN (SELECT user_id FROM accounts)",
    )
    .execute(&pool)
    .await
    .unwrap();
    // Setup is done, whichever way it's asked.
    let get = send(&app, "GET", "/api/setup", None).await;
    assert_eq!(get.json["needed"], false, "{}", get.json);
    assert_problem(&setup_with(&app, &token).await, 409);
    assert_problem(&setup_with(&app, "").await, 409);
    // `tachyon setup-token` refuses, and a starting server stores no token.
    assert!(matches!(
        tachyon_api::auth::setup_token::replace(&pool).await,
        Err(tachyon_db::DbError::Conflict(_))
    ));
    assert_eq!(
        tachyon_api::auth::setup_token::on_start(&pool)
            .await
            .unwrap(),
        None
    );
    assert!(tachyon_db::auth::has_accounts(&pool).await.unwrap());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn two_servers_starting_make_one_token(pool: PgPool) {
    use tachyon_api::auth::setup_token::on_start;
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    let started = futures_util::future::join_all((0..8).map(|_| on_start(&pool))).await;
    let tokens: Vec<String> = started.into_iter().filter_map(|t| t.unwrap()).collect();
    assert_eq!(
        tokens.len(),
        1,
        "only one server stores, and so knows, the token"
    );
    assert_eq!(stored_tokens(&pool).await, 1);
    // A later start leaves it be, and it's the one that works.
    assert_eq!(on_start(&pool).await.unwrap(), None);
    assert_eq!(setup_with(&app, &tokens[0]).await.status, 201);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn setup_answers_public_url_before_and_after_setup(pool: PgPool) {
    let options = tachyon_api::Options {
        auth: tachyon_api::auth::AuthConfig {
            public_url: "https://user:secret@cms.example.com/base/".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    // Only the origin goes out: never the path, never userinfo.
    let before = send(&app, "GET", "/api/setup", None).await.json;
    assert_eq!(before["publicUrl"], "https://cms.example.com");
    assert_eq!(before["needed"], true);
    assert_eq!(setup(&app, &pool).await.status, 201);
    let after = send(&app, "GET", "/api/setup", None).await.json;
    assert_eq!(after["publicUrl"], "https://cms.example.com");
    assert_eq!(after["needed"], false);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn login_sets_a_secure_host_cookie_and_can_return_a_bearer_token(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    setup(&app, &pool).await;
    let res = login(&app, "admin@EXAMPLE.com", PASSWORD, false).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.headers["cache-control"], "no-store");
    let set = res.headers["set-cookie"].to_str().unwrap();
    for part in [
        "__Host-tachyon_session=tcs_",
        "HttpOnly",
        "Secure",
        "SameSite=Strict",
        "Path=/",
    ] {
        assert!(set.contains(part), "{part} missing from {set}");
    }
    assert!(res.json.get("token").is_none());
    assert_eq!(res.json["user"]["email"], "admin@example.com");
    let me = as_cookie(&app, &cookie(&res), "GET", "/api/auth/me", None).await;
    assert_eq!(me.status, 200, "{}", me.json);
    assert_eq!(me.json["role"], "admin");

    let res = login(&app, "admin@example.com", PASSWORD, true).await;
    assert_eq!(res.headers["cache-control"], "no-store");
    let token = res.json["token"].as_str().unwrap().to_owned();
    assert!(token.starts_with("tcs_"));
    let req = Request::builder()
        .uri("/api/auth/me")
        .header("authorization", format!("Bearer {token}"));
    assert_eq!(send_with(&app, req, None).await.status, 200);
    assert_problem(&send(&app, "GET", "/api/auth/me", None).await, 401);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn wrong_password_unknown_email_and_lockout_look_the_same(pool: PgPool) {
    // That each also takes as long, one Argon2 check, is counted in the login's unit test,
    // `every_login_runs_one_argon2_check`. Three wrong passwords stay under the
    // lockout of five.
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    setup(&app, &pool).await;
    for (email, password) in [
        ("nobody@example.com", PASSWORD),
        ("admin@example.com", "not the right password"),
    ] {
        for _ in 0..3 {
            let res = login(&app, email, password, false).await;
            assert_problem(&res, 401);
            assert_eq!(res.json["detail"], "Email or password is wrong.");
        }
    }

    for _ in 0..2 {
        login(&app, "admin@example.com", "not the right password", false).await;
    }
    let locked = login(&app, "admin@example.com", PASSWORD, false).await;
    assert_problem(&locked, 401);
    assert_eq!(
        locked.json,
        json!({
            "type": locked.json["type"], "title": locked.json["title"], "status": 401,
            "detail": "Email or password is wrong.", "requestId": locked.json["requestId"]
        }),
        "a locked account looks like a wrong password"
    );
}

/// The account's failures from the address a request without connect info comes from.
async fn failed_logins(pool: &PgPool, email: &str) -> i32 {
    sqlx::query_scalar(
        "SELECT coalesce(max(f.failures), 0) FROM login_failures f
         JOIN accounts a ON a.user_id = f.user_id
         WHERE a.email = $1 AND f.client = '0.0.0.0'",
    )
    .bind(email)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn parallel_logins_get_no_more_checks_than_the_lockout_allows(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    setup(&app, &pool).await;
    let tries = (0..20).map(|i| {
        let app = app.clone();
        async move {
            login(
                &app,
                "admin@example.com",
                &format!("wrong guess {i:02}"),
                false,
            )
            .await
        }
    });
    // A slow machine turns some away busy (429); those were never checked or counted.
    let mut checked = 0;
    for res in futures_util::future::join_all(tries).await {
        if res.status == 429 {
            assert_problem(&res, 429);
        } else {
            assert_problem(&res, 401);
            checked += 1;
        }
    }
    // Each attempt that got a real check was counted first, up to the default limit of
    // five; the ones after it were turned away locked.
    let failed = failed_logins(&pool, "admin@example.com").await;
    assert_eq!(failed, checked.min(5), "{checked} checked");
    if failed == 5 {
        assert_problem(
            &login(&app, "admin@example.com", PASSWORD, false).await,
            401,
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn wrong_current_passwords_count_toward_the_lockout(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    setup(&app, &pool).await;
    common::add_user(&pool, "ed@example.com", "editor").await;
    let session = cookie(&login(&app, "ed@example.com", PASSWORD, false).await);
    let me = as_cookie(&app, &session, "GET", "/api/auth/me", None)
        .await
        .json["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for _ in 0..3 {
        let body = json!({"current": "not it at all", "new": "another long passphrase"});
        let res = as_cookie(&app, &session, "POST", "/api/auth/password", Some(body)).await;
        assert_problem(&res, 403);
    }
    let users = format!("/api/users/{me}");
    for _ in 0..2 {
        let body = json!({"email": "ed2@example.com", "currentPassword": "not it at all"});
        let res = as_cookie(&app, &session, "PATCH", &users, Some(body)).await;
        assert_eq!(res.status, 403, "{}", res.json);
    }
    assert_eq!(failed_logins(&pool, "ed@example.com").await, 5);
    let right = json!({"current": PASSWORD, "new": "another long passphrase"});
    let res = as_cookie(&app, &session, "POST", "/api/auth/password", Some(right)).await;
    assert_problem(&res, 403);
    // A lockout answers as a wrong password does, so it can't be told apart.
    assert_eq!(res.json["code"], "current_password");
    assert_problem(&login(&app, "ed@example.com", PASSWORD, false).await, 401);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn logout_and_session_revocation_end_access(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    setup(&app, &pool).await;
    let first = cookie(&login(&app, "admin@example.com", PASSWORD, false).await);
    let second = cookie(&login(&app, "admin@example.com", PASSWORD, false).await);
    let sessions = as_cookie(&app, &first, "GET", "/api/auth/sessions", None).await;
    assert_eq!(
        sessions.json["docs"].as_array().unwrap().len(),
        2,
        "{}",
        sessions.json
    );
    let current: Vec<&Value> = sessions.json["docs"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["current"] == true)
        .collect();
    assert_eq!(current.len(), 1);
    let other_id = sessions.json["docs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["current"] == false)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let revoked = as_cookie(
        &app,
        &first,
        "DELETE",
        &format!("/api/auth/sessions/{other_id}"),
        None,
    )
    .await;
    assert_eq!(revoked.status, 204);
    assert_problem(
        &as_cookie(&app, &second, "GET", "/api/auth/me", None).await,
        401,
    );

    let out = as_cookie(&app, &first, "POST", "/api/auth/logout", None).await;
    assert_eq!(out.status, 204);
    assert!(
        out.headers["set-cookie"]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
    assert_problem(
        &as_cookie(&app, &first, "GET", "/api/auth/me", None).await,
        401,
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn changing_password_signs_out_other_sessions(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    setup(&app, &pool).await;
    let here = cookie(&login(&app, "admin@example.com", PASSWORD, false).await);
    let there = cookie(&login(&app, "admin@example.com", PASSWORD, false).await);
    let wrong = as_cookie(
        &app,
        &here,
        "POST",
        "/api/auth/password",
        Some(json!({"current": "not it at all", "new": "another long passphrase"})),
    )
    .await;
    assert_problem(&wrong, 403);
    let changed = as_cookie(
        &app,
        &here,
        "POST",
        "/api/auth/password",
        Some(json!({"current": PASSWORD, "new": "another long passphrase"})),
    )
    .await;
    assert_eq!(changed.status, 204, "{}", changed.json);
    assert_eq!(
        as_cookie(&app, &here, "GET", "/api/auth/me", None)
            .await
            .status,
        200
    );
    assert_problem(
        &as_cookie(&app, &there, "GET", "/api/auth/me", None).await,
        401,
    );
    assert_eq!(
        login(&app, "admin@example.com", "another long passphrase", false)
            .await
            .status,
        200
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn short_passwords_and_bad_emails_are_refused(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    let token = common::setup_token(&pool).await;
    for (mut body, path, message) in [
        (
            json!({"email": "a@b.co", "name": "A", "password": "short"}),
            "password",
            "a password needs at least 12 characters",
        ),
        (
            json!({"email": "Ada@Example.com", "name": "A", "password": "ada@example.com"}),
            "password",
            "a password can't be the account's email",
        ),
        (
            json!({"email": "nope", "name": "A", "password": PASSWORD}),
            "email",
            "expected an email address",
        ),
        (
            json!({"email": "a@b.co", "name": "", "password": PASSWORD}),
            "name",
            "is required",
        ),
    ] {
        body["token"] = json!(token);
        let res = send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
        assert_problem(&res, 422);
        assert_eq!(res.json["errors"][0]["path"], path);
        assert_eq!(res.json["errors"][0]["message"], message);
    }
}

/// A stand-in for the breach service that knows one password.
async fn breach_stub(known: &'static str) -> String {
    use axum::extract::Path;
    use sha1::Digest;
    let hash = hex::encode_upper(sha1::Sha1::digest(known.as_bytes()));
    let (prefix, suffix) = (hash[..5].to_owned(), hash[5..].to_owned());
    let app = axum::Router::new().route(
        "/range/{prefix}",
        axum::routing::get(move |Path(p): Path<String>| {
            let body = if p == prefix {
                format!("{suffix}:7\r\n")
            } else {
                String::new()
            };
            async move { body }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    url
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn breached_passwords_are_refused_at_setup_and_change(pool: PgPool) {
    let url = breach_stub("password1234567").await;
    let options = tachyon_api::Options {
        auth: tachyon_api::auth::AuthConfig {
            breach_check: true,
            breach_check_url: url,
            ..Default::default()
        },
        ..Default::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    let token = common::setup_token(&pool).await;
    let body = json!({"email": "a@b.co", "name": "A", "password": "password1234567",
                      "token": token});
    let res = send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
    assert_problem(&res, 422);
    assert_eq!(
        res.json["errors"][0]["message"],
        "This password has appeared in a data breach. Choose another."
    );
    assert_eq!(setup(&app, &pool).await.status, 201);
    let session = cookie(&login(&app, "admin@example.com", PASSWORD, false).await);
    let res = as_cookie(
        &app,
        &session,
        "POST",
        "/api/auth/password",
        Some(json!({"current": PASSWORD, "new": "password1234567"})),
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "new");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn cookie_writes_need_a_matching_origin(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    setup(&app, &pool).await;
    let session = cookie(&login(&app, "admin@example.com", PASSWORD, false).await);
    // Deeply nested `blob:` origins once overflowed the stack in the URL parser.
    let nested = format!("{}http://localhost:3000", "blob:".repeat(100_000));
    for origin in [Some("https://evil.example"), Some(nested.as_str()), None] {
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/auth/logout")
            .header("cookie", &session);
        if let Some(o) = origin {
            req = req.header("origin", o);
        }
        let res = send_with(&app, req, None).await;
        assert_problem(&res, 403);
        assert_eq!(res.json["detail"], "This request came from another site.");
    }
    // Reads don't need it.
    let req = Request::builder()
        .uri("/api/auth/me")
        .header("cookie", &session);
    assert_eq!(send_with(&app, req, None).await.status, 200);
    assert_eq!(
        as_cookie(&app, &session, "POST", "/api/auth/logout", None)
            .await
            .status,
        204
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn bearer_tokens_skip_the_origin_check(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    setup(&app, &pool).await;
    let token = login(&app, "admin@example.com", PASSWORD, true).await.json["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let req = Request::builder()
        .method("POST")
        .uri("/api/auth/logout")
        .header("authorization", format!("Bearer {token}"))
        .header("origin", "https://another-front-end.example");
    assert_eq!(send_with(&app, req, None).await.status, 204);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_cross_site_write_carries_code_origin(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    setup(&app, &pool).await;
    let session = cookie(&login(&app, "admin@example.com", PASSWORD, false).await);
    let req = Request::builder()
        .method("POST")
        .uri("/api/auth/logout")
        .header("cookie", &session)
        .header("origin", "https://evil.test");
    let res = send_with(&app, req, None).await;
    assert_problem(&res, 403);
    assert_eq!(res.json["code"], "origin");
    assert_eq!(res.json["title"], "Forbidden");
    assert_eq!(res.json["detail"], "This request came from another site.");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn bad_or_revoked_credentials_are_401_not_anonymous(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    setup(&app, &pool).await;
    for header in [
        "Bearer tcs_nope",
        "Bearer tcy_abcd1234_nope",
        "Basic abc",
        "Bearer something",
    ] {
        let req = Request::builder()
            .uri("/api/setup")
            .header("authorization", header);
        assert_problem(&send_with(&app, req, None).await, 401);
    }
    // A stale cookie is just signed out.
    let req = Request::builder()
        .uri("/api/setup")
        .header("cookie", "__Host-tachyon_session=tcs_gone");
    assert_eq!(send_with(&app, req, None).await.status, 200);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn public_urls_with_a_path_and_extra_origins_match(pool: PgPool) {
    let options = tachyon_api::Options {
        auth: tachyon_api::auth::AuthConfig {
            public_url: "https://cms.example.com/admin/".into(),
            allowed_origins: vec!["https://www.example.com".into()],
            ..Default::default()
        },
        ..Default::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    setup(&app, &pool).await;
    for (origin, status) in [
        ("https://cms.example.com", 204),
        ("https://www.example.com", 204),
        ("https://CMS.example.com:443", 204),
        ("http://cms.example.com", 403),
    ] {
        let session = cookie(&login(&app, "admin@example.com", PASSWORD, false).await);
        let req = Request::builder()
            .method("POST")
            .uri("/api/auth/logout")
            .header("cookie", &session)
            .header("origin", origin);
        assert_eq!(
            send_with(&app, req, None).await.status.as_u16(),
            status,
            "{origin}"
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn signed_in_answers_are_never_cached(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    setup(&app, &pool).await;
    let session = cookie(&login(&app, "admin@example.com", PASSWORD, false).await);
    let me = as_cookie(&app, &session, "GET", "/api/auth/me", None).await;
    assert_eq!(me.headers["cache-control"], "no-store");
    let users = as_cookie(&app, &session, "GET", "/api/users", None).await;
    assert_eq!(users.headers["cache-control"], "no-store");
    // A signed-out answer is the same for everyone, so it may be cached.
    let open = send(&app, "GET", "/api/setup", None).await;
    assert!(open.headers.get("cache-control").is_none());
    assert!(
        open.headers.get("strict-transport-security").is_none(),
        "not over http"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_https_public_url_turns_on_hsts(pool: PgPool) {
    let options = tachyon_api::Options {
        auth: tachyon_api::auth::AuthConfig {
            public_url: "https://cms.example.com".into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options.clone())
        .await
        .unwrap();
    // Including a route that doesn't exist, which no handler answers.
    for uri in ["/api/setup", "/api/auth/me", "/nowhere"] {
        let res = send(&app, "GET", uri, None).await;
        assert_eq!(
            res.headers["strict-transport-security"], "max-age=31536000",
            "{uri}"
        );
    }
    // And a request cut off by its time limit: the accounts table is held, so the answer
    // waits on it for longer than the limit allows.
    let hurried = tachyon_api::Options {
        request_timeout: Some(Duration::from_millis(200)),
        ..options
    };
    let app = tachyon_api::router_with(pool.clone(), hurried)
        .await
        .unwrap();
    let mut held = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE accounts IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *held)
        .await
        .unwrap();
    let res = send(&app, "GET", "/api/setup", None).await;
    held.rollback().await.unwrap();
    assert_problem(&res, 503);
    assert_eq!(res.headers["strict-transport-security"], "max-age=31536000");
}

/// A login as if from `ip`, the socket's peer, with an `X-Forwarded-For` when given.
async fn login_from(app: &Router, ip: &str, xff: Option<&str>, email: &str, password: &str) -> Res {
    let peer = std::net::SocketAddr::new(ip.parse().unwrap(), 40_000);
    let mut req = Request::builder()
        .method("POST")
        .uri("/api/auth/login")
        .extension(axum::extract::ConnectInfo(peer));
    if let Some(xff) = xff {
        req = req.header("x-forwarded-for", xff);
    }
    let body = json!({"email": email, "password": password});
    send_with(app, req, Some(&body.to_string())).await
}

/// The API with `lockout_attempts` set, so the ceilings (ten and twenty times it) are cheap
/// to reach.
async fn with_attempts(pool: PgPool, attempts: i32) -> Router {
    let options = tachyon_api::Options {
        auth: tachyon_api::auth::AuthConfig {
            lockout_attempts: attempts,
            ..Default::default()
        },
        ..Default::default()
    };
    tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap()
}

const ADMIN: &str = "admin@example.com";
const WRONG: &str = "not the right password";

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_lockout_from_one_address_doesnt_lock_out_the_owner_elsewhere(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    setup(&app, &pool).await;
    for _ in 0..5 {
        assert_problem(
            &login_from(&app, "203.0.113.1", None, ADMIN, WRONG).await,
            401,
        );
    }
    assert_problem(
        &login_from(&app, "203.0.113.1", None, ADMIN, PASSWORD).await,
        401,
    );
    let elsewhere = login_from(&app, "198.51.100.7", None, ADMIN, PASSWORD).await;
    assert_eq!(elsewhere.status, 200, "{}", elsewhere.json);
    // The same address written as IPv4-mapped IPv6 is the same client.
    assert_problem(
        &login_from(&app, "::ffff:203.0.113.1", None, ADMIN, PASSWORD).await,
        401,
    );
    // IPv6 counts by /64: another address in it is the same client, the next /64 isn't.
    for i in 1..=5 {
        login_from(&app, &format!("2001:db8:1:2::{i}"), None, ADMIN, WRONG).await;
    }
    assert_problem(
        &login_from(&app, "2001:db8:1:2::99", None, ADMIN, PASSWORD).await,
        401,
    );
    assert_eq!(
        login_from(&app, "2001:db8:1:3::1", None, ADMIN, PASSWORD)
            .await
            .status,
        200
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn wrong_passwords_from_many_addresses_lock_the_account_for_everyone(pool: PgPool) {
    let app = with_attempts(pool.clone(), 1).await;
    setup(&app, &pool).await;
    // The ceiling is ten times lockout_attempts, across every address.
    for i in 0..9 {
        login_from(&app, &format!("203.0.113.{i}"), None, ADMIN, WRONG).await;
    }
    assert_eq!(
        login_from(&app, "198.51.100.1", None, ADMIN, PASSWORD)
            .await
            .status,
        200
    );
    for i in 10..20 {
        login_from(&app, &format!("203.0.113.{i}"), None, ADMIN, WRONG).await;
    }
    let locked = login_from(&app, "198.51.100.2", None, ADMIN, PASSWORD).await;
    assert_problem(&locked, 401);
    assert_eq!(locked.json["detail"], "Email or password is wrong.");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn one_address_failing_on_many_accounts_is_told_to_wait(pool: PgPool) {
    let app = with_attempts(pool.clone(), 1).await;
    setup(&app, &pool).await;
    let session = cookie(&login_from(&app, "198.51.100.1", None, ADMIN, PASSWORD).await);
    // Twenty times lockout_attempts from one address, unknown emails counted too.
    for i in 0..20 {
        let res = login_from(
            &app,
            "203.0.113.5",
            None,
            &format!("u{i}@example.com"),
            WRONG,
        )
        .await;
        assert_problem(&res, 401);
    }
    for email in ["someone@example.com", ADMIN] {
        let res = login_from(&app, "203.0.113.5", None, email, PASSWORD).await;
        assert_problem(&res, 429);
        let wait: u64 = res.headers["retry-after"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!((1..=15 * 60).contains(&wait), "{wait}");
    }
    // A current password checked from that address is turned away the same way.
    let peer = std::net::SocketAddr::new("203.0.113.5".parse().unwrap(), 1);
    let req = Request::builder()
        .method("POST")
        .uri("/api/auth/password")
        .header("cookie", session)
        .header("origin", ORIGIN)
        .extension(axum::extract::ConnectInfo(peer));
    let body = json!({"current": PASSWORD, "new": "another long passphrase"});
    assert_problem(&send_with(&app, req, Some(&body.to_string())).await, 429);
    // Other addresses aren't held up.
    assert_eq!(
        login_from(&app, "198.51.100.1", None, ADMIN, PASSWORD)
            .await
            .status,
        200
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_locked_account_and_an_unknown_email_reach_the_429_together(pool: PgPool) {
    let app = with_attempts(pool.clone(), 1).await;
    setup(&app, &pool).await;
    // How many wrong passwords on `email` from `ip` until the client is told to wait.
    let until_429 = |ip: &'static str, email: &'static str| {
        let app = app.clone();
        async move {
            for n in 1..=30 {
                if login_from(&app, ip, None, email, WRONG).await.status == 429 {
                    return n;
                }
            }
            panic!("no 429 from {ip}");
        }
    };
    // The account locks for 203.0.113.1 at its first wrong password; the attempts after
    // it still count toward the client's ceiling, as an unknown email's do, so the 429
    // says nothing about which emails have accounts.
    let known = until_429("203.0.113.1", ADMIN).await;
    let unknown = until_429("203.0.113.2", "nobody@example.com").await;
    assert_eq!(known, unknown);
    assert_eq!(known, 21);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_owner_signs_in_through_an_account_wide_lock_from_a_signed_in_client(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    setup(&app, &pool).await;
    // The owner is signed in at home (a /64), and on a network written as IPv4-mapped.
    let home = login_from(&app, "2001:db8:aa:ff::7", None, ADMIN, PASSWORD).await;
    assert_eq!(home.status, 200, "{}", home.json);
    let mapped = login_from(&app, "::ffff:198.51.100.20", None, ADMIN, PASSWORD).await;
    assert_eq!(mapped.status, 200, "{}", mapped.json);
    // And was, until that session ran out, at another address.
    login_from(&app, "198.51.100.9", None, ADMIN, PASSWORD).await;
    sqlx::query("UPDATE sessions SET expires_at = now() WHERE ip = '198.51.100.9'")
        .execute(&pool)
        .await
        .unwrap();
    // Five wrong passwords from each of ten /64s in one /48 lock the account for everyone.
    for i in 1..=10 {
        for _ in 0..5 {
            login_from(&app, &format!("2001:db8:aa:{i}::1"), None, ADMIN, WRONG).await;
        }
    }
    for fresh in ["2001:db8:bb::1", "198.51.100.9"] {
        assert_problem(&login_from(&app, fresh, None, ADMIN, PASSWORD).await, 401);
    }
    // Clients with a live session are judged on their own failures alone.
    for owner in ["2001:db8:aa:ff::8", "198.51.100.20"] {
        let res = login_from(&app, owner, None, ADMIN, PASSWORD).await;
        assert_eq!(res.status, 200, "{owner}: {}", res.json);
    }
    // Its own wrong passwords still lock it.
    for _ in 0..5 {
        login_from(&app, "2001:db8:aa:ff::8", None, ADMIN, WRONG).await;
    }
    let res = login_from(&app, "2001:db8:aa:ff::8", None, ADMIN, PASSWORD).await;
    assert_problem(&res, 401);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn only_the_accounts_own_live_sessions_pass_its_lock_for_everyone(pool: PgPool) {
    let app = with_attempts(pool.clone(), 1).await;
    let admin = setup(&app, &pool).await.json["id"]
        .as_str()
        .unwrap()
        .to_owned();
    common::add_user(&pool, "ed@example.com", "editor").await;
    // Someone else signed in at one address; the owner idle too long at another, and
    // signed in at a third.
    let ed = login_from(&app, "198.51.100.30", None, "ed@example.com", PASSWORD).await;
    assert_eq!(ed.status, 200, "{}", ed.json);
    for ip in ["198.51.100.40", "198.51.100.50"] {
        assert_eq!(
            login_from(&app, ip, None, ADMIN, PASSWORD).await.status,
            200
        );
    }
    sqlx::query(
        "UPDATE sessions SET last_seen_at = now() - interval '8 days' WHERE ip = '198.51.100.40'",
    )
    .execute(&pool)
    .await
    .unwrap();
    // Ten wrong from ten addresses lock the account for everyone.
    for i in 0..10 {
        login_from(&app, &format!("203.0.113.{i}"), None, ADMIN, WRONG).await;
    }
    for ip in ["198.51.100.30", "198.51.100.40"] {
        let res = login_from(&app, ip, None, ADMIN, PASSWORD).await;
        assert_problem(&res, 401);
    }
    // The owner's own wrong password at its signed-in address leaves the lock as it was.
    let everyone = || {
        sqlx::query_as::<_, (i32, Option<time::OffsetDateTime>)>(
            "SELECT failures, locked_until FROM login_failures
             WHERE user_id = $1::uuid AND client = ''",
        )
        .bind(&admin)
        .fetch_one(&pool)
    };
    let before = everyone().await.unwrap();
    assert_problem(
        &login_from(&app, "198.51.100.50", None, ADMIN, WRONG).await,
        401,
    );
    assert_eq!(everyone().await.unwrap(), before);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_forwarded_for_from_an_untrusted_peer_is_ignored(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    setup(&app, &pool).await;
    for i in 0..5 {
        let spoof = format!("198.51.100.{i}");
        login_from(&app, "203.0.113.1", Some(&spoof), ADMIN, WRONG).await;
    }
    let res = login_from(&app, "203.0.113.1", Some("198.51.100.200"), ADMIN, PASSWORD).await;
    assert_problem(&res, 401);
    assert_eq!(
        login_from(&app, "203.0.113.2", None, ADMIN, PASSWORD)
            .await
            .status,
        200
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn behind_a_trusted_proxy_the_client_is_the_hop_it_heard_from(pool: PgPool) {
    let options = tachyon_api::Options {
        auth: tachyon_api::auth::AuthConfig {
            trusted_proxies: vec!["10.0.0.0/8".parse().unwrap()],
            ..Default::default()
        },
        ..Default::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    setup(&app, &pool).await;
    // Whatever the client wrote on the left, the proxy appended the address it heard from.
    for _ in 0..5 {
        let xff = Some("6.6.6.6, 203.0.113.9");
        login_from(&app, "10.0.0.1", xff, ADMIN, WRONG).await;
    }
    for (peer, xff) in [
        ("10.0.0.2", Some("203.0.113.9")),
        ("10.0.0.1", Some("198.51.100.1, 203.0.113.9, 10.0.0.3")),
        ("203.0.113.9", None),
    ] {
        let res = login_from(&app, peer, xff, ADMIN, PASSWORD).await;
        assert_problem(&res, 401);
    }
    // 203.0.113.9 spoofed on the left is just a claim; the client is 198.51.100.1.
    let res = login_from(
        &app,
        "10.0.0.1",
        Some("203.0.113.9, 198.51.100.1"),
        ADMIN,
        PASSWORD,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    // The session records the client's address, not the proxy's.
    let sessions = as_cookie(&app, &cookie(&res), "GET", "/api/auth/sessions", None).await;
    assert_eq!(
        sessions.json["docs"][0]["ip"], "198.51.100.1",
        "{}",
        sessions.json
    );
}

/// Logins on `email` from `peers`, all at once; how many came back 401 (not turned away
/// with a 429, whether busy or for the client's failures).
async fn all_at_once(app: &Router, peers: &[String], emails: &[String]) -> usize {
    let tries = peers.iter().zip(emails).map(|(peer, email)| {
        let app = app.clone();
        async move { login_from(&app, peer, None, email, WRONG).await }
    });
    let mut refused = 0;
    for res in futures_util::future::join_all(tries).await {
        if res.status == 429 {
            assert_problem(&res, 429);
        } else {
            assert_problem(&res, 401);
            refused += 1;
        }
    }
    refused
}

async fn failures(pool: &PgPool, user_id: &str, client: &str) -> i32 {
    sqlx::query_scalar(
        "SELECT coalesce(max(failures), 0) FROM login_failures
         WHERE user_id = $1::uuid AND client = $2",
    )
    .bind(user_id)
    .bind(client)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn parallel_logins_get_no_more_checks_than_the_ceilings_allow(pool: PgPool) {
    let app = with_attempts(pool.clone(), 1).await;
    let admin = setup(&app, &pool).await.json["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // On one account from thirty addresses: at most ten counted, the ceiling.
    let peers: Vec<String> = (0..30).map(|i| format!("203.0.113.{i}")).collect();
    let refused = all_at_once(&app, &peers, &vec![ADMIN.to_owned(); 30]).await;
    assert_eq!(failures(&pool, &admin, "").await, refused.min(10) as i32);
    // From one address on forty unknown emails: each counted one a 401, at most twenty.
    let nil = "00000000-0000-0000-0000-000000000000";
    let emails: Vec<String> = (0..40).map(|i| format!("u{i}@example.com")).collect();
    let refused = all_at_once(&app, &vec!["192.0.2.1".to_owned(); 40], &emails).await;
    assert!(refused <= 20, "{refused}");
    assert_eq!(failures(&pool, nil, "192.0.2.1").await, refused as i32);
}

async fn add_reviewer(admin: &Router) {
    let role = json!({"slug": "reviewer", "name": "Reviewer",
        "abilities": {"content": "read", "schemas": false, "users": true}});
    let res = send(admin, "POST", "/api/admin/roles", Some(&role.to_string())).await;
    assert_eq!(res.status, 201, "{}", res.json);
}

/// The admin compares these with what it last saw, so it notices a change to the caller's role.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn me_carries_the_roles_abilities(pool: PgPool) {
    let admin = common::admin_app(pool.clone()).await;
    add_reviewer(&admin).await;
    let admin_me = send(&admin, "GET", "/api/auth/me", None).await;
    assert_eq!(admin_me.status, 200, "{}", admin_me.json);
    assert_eq!(admin_me.json["role"], "admin");
    assert_eq!(
        admin_me.json["abilities"],
        json!({"content": "all", "schemas": true, "users": true})
    );
    for (role, abilities) in [
        (
            "editor",
            json!({"content": "all", "schemas": false, "users": false}),
        ),
        (
            "author",
            json!({"content": "own", "schemas": false, "users": false}),
        ),
        (
            "viewer",
            json!({"content": "read", "schemas": false, "users": false}),
        ),
        (
            "reviewer",
            json!({"content": "read", "schemas": false, "users": true}),
        ),
    ] {
        let app = common::app_as(&pool, &format!("{role}@example.com"), role).await;
        let res = send(&app, "GET", "/api/auth/me", None).await;
        assert_eq!(res.status, 200, "{}", res.json);
        assert_eq!(res.json["role"], role);
        assert_eq!(res.json["abilities"], abilities, "{role}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn me_abilities_follow_a_change_to_the_role(pool: PgPool) {
    let admin = common::admin_app(pool.clone()).await;
    add_reviewer(&admin).await;
    let reviewer = common::app_as(&pool, "r@example.com", "reviewer").await;
    let before = send(&reviewer, "GET", "/api/auth/me", None).await;
    assert_eq!(
        before.json["abilities"]["content"], "read",
        "{}",
        before.json
    );
    let change = json!({"name": "Reviewer",
        "abilities": {"content": "own", "schemas": false, "users": true}});
    let res = send(
        &admin,
        "PUT",
        "/api/admin/roles/reviewer",
        Some(&change.to_string()),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let after = send(&reviewer, "GET", "/api/auth/me", None).await;
    assert_eq!(after.status, 200, "{}", after.json);
    assert_eq!(
        after.json["abilities"],
        json!({"content": "own", "schemas": false, "users": true})
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn other_user_reads_have_no_abilities(pool: PgPool) {
    let admin = common::admin_app(pool.clone()).await;
    let ed = common::add_user(&pool, "ed@example.com", "editor").await;
    let res = send(&admin, "GET", &format!("/api/users/{ed}"), None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["role"], "editor");
    assert!(res.json.get("abilities").is_none(), "{}", res.json);
    let list = send(&admin, "GET", "/api/users", None).await;
    assert_eq!(list.status, 200, "{}", list.json);
    for user in list.json["docs"].as_array().unwrap() {
        assert!(user.get("abilities").is_none(), "{user}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_wrong_current_password_on_a_password_change_is_coded(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    setup(&app, &pool).await;
    let session = cookie(&login(&app, "admin@example.com", PASSWORD, false).await);
    let body = json!({"current": "wrong passphrase here", "new": "another long passphrase"});
    let res = as_cookie(&app, &session, "POST", "/api/auth/password", Some(body)).await;
    assert_problem(&res, 403);
    assert_eq!(res.json["code"], "current_password");
    assert_eq!(res.json["detail"], "Your current password is wrong.");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_key_changing_a_password_carries_no_code(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    setup(&app, &pool).await;
    let session = cookie(&login(&app, "admin@example.com", PASSWORD, false).await);
    let made = as_cookie(
        &app,
        &session,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "k", "scopes": ["users:read"]})),
    )
    .await;
    assert_eq!(made.status, 201, "{}", made.json);
    let keyed = common::with_key(app, made.json["key"].as_str().unwrap());
    let body = json!({"current": "wrong passphrase here", "new": "another long passphrase"});
    let res = send(
        &keyed,
        "POST",
        "/api/auth/password",
        Some(&body.to_string()),
    )
    .await;
    assert_problem(&res, 403);
    assert!(res.json.get("code").is_none(), "{}", res.json);
}
