//! The two rate rules on requests: `anonymous_writes` and `credential_failures`.

mod common;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::Request;
use axum::http::request::Builder;
use common::{ADMIN, PASSWORD, Res, add_user, assert_problem, send, send_body, send_with};
use serde_json::json;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tachyon_api::{LimitsConfig, LivePreviewConfig, Options, parse_rate};
use tower::ServiceExt;

const WRITE: &str = r#"{"title": "hi"}"#;
const PROXY_TRAP: &str = "a proxy is forwarding client addresses but isn't in trusted_proxies, so every visitor may share one limit";

/// Options with the two rules set as the config writes them.
fn limits(anonymous_writes: &str, credential_failures: &str) -> Options {
    Options {
        limits: LimitsConfig {
            anonymous_writes: parse_rate(anonymous_writes).unwrap(),
            credential_failures: parse_rate(credential_failures).unwrap(),
            ..LimitsConfig::default()
        },
        live_preview: LivePreviewConfig {
            site_url: Some("https://site.example/".into()),
            ..LivePreviewConfig::default()
        },
        ..Options::default()
    }
}

/// `options` with the binary's 1 s check bound, for tests about what running out of it does.
fn short_bound(mut options: Options) -> Options {
    options.limits.check_bound = Duration::from_secs(1);
    options
}

fn trusting(mut options: Options, nets: &[&str]) -> Options {
    options.auth.trusted_proxies = nets.iter().map(|n| n.parse().unwrap()).collect();
    options
}

/// The API on `pool`, set up, with `messages` (anyone may create) and `pages` (drafts and
/// share links): the API as anyone, and as its Admin.
async fn site(pool: &PgPool, options: Options) -> (Router, Router) {
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    let body = common::setup_json(pool, ADMIN, PASSWORD).await;
    let res = send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "setup: {}", res.json);
    let admin = common::signed_in(app.clone(), ADMIN).await;
    for schema in [
        json!({"slug": "messages",
               "access": {"create": {"or": [{"signedIn": true}, {"signedIn": false}]}},
               "fields": [{"name": "title", "type": "text"}]}),
        json!({"slug": "pages", "versions": {"drafts": true},
               "admin": {"preview": {"url": "/p/{path}", "shareUrl": "/p/{path}"},
                         "livePreview": {"url": "/p/{path}"}},
               "fields": [{"name": "path", "type": "text"}]}),
    ] {
        let res = send(
            &admin,
            "POST",
            "/api/admin/collections",
            Some(&schema.to_string()),
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    (app, admin)
}

/// A request from `ip`, the socket's peer.
fn from(ip: &str, method: &str, uri: &str) -> Builder {
    let peer = SocketAddr::new(ip.parse().unwrap(), 40_000);
    Request::builder()
        .method(method)
        .uri(uri)
        .extension(axum::extract::ConnectInfo(peer))
}

/// An anonymous create in `messages` from `ip`.
async fn write(app: &Router, ip: &str) -> Res {
    send_with(app, from(ip, "POST", "/api/messages"), Some(WRITE)).await
}

/// The same, with a `X-Forwarded-For` of `xff`.
async fn write_via(app: &Router, ip: &str, xff: &str) -> Res {
    let req = from(ip, "POST", "/api/messages").header("x-forwarded-for", xff);
    send_with(app, req, Some(WRITE)).await
}

/// A `GET /api/messages` from `ip` with `Authorization: <authorization>`.
async fn bearing(app: &Router, ip: &str, authorization: &str) -> Res {
    let req = from(ip, "GET", "/api/messages").header("authorization", authorization);
    send_with(app, req, None).await
}

fn assert_limited(res: &Res) -> u64 {
    assert_problem(res, 429);
    assert_eq!(res.json["code"], "rate_limited", "{}", res.json);
    let secs: u64 = res.headers["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=3_600).contains(&secs), "{secs}");
    secs
}

/// The hits counted under `rule`, by client.
async fn counts(pool: &PgPool, rule: &str) -> Vec<(String, i64)> {
    sqlx::query_as(
        "SELECT client, sum(hits)::int8 FROM rate_counts WHERE rule = $1
         GROUP BY client ORDER BY client",
    )
    .bind(rule)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// Log lines written while the guard is held, on this thread.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Logs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Logs {
    fn capture() -> (Self, tracing::subscriber::DefaultGuard) {
        let logs = Self::default();
        let writer = logs.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        (logs, tracing::subscriber::set_default(subscriber))
    }

    fn count(&self, needle: &str) -> usize {
        String::from_utf8_lossy(&self.0.lock().unwrap())
            .matches(needle)
            .count()
    }
}

/// A pool of `size` on `pool`'s database, counting each connection given back.
async fn counted_pool(pool: &PgPool, size: u32, released: Arc<AtomicUsize>) -> PgPool {
    PgPoolOptions::new()
        .max_connections(size)
        .acquire_timeout(Duration::from_secs(60))
        .after_release(move |_, _| {
            released.fetch_add(1, SeqCst);
            Box::pin(async { Ok(true) })
        })
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap()
}

/// Takes every connection `pool` has.
async fn starve(pool: &PgPool) -> Vec<sqlx::pool::PoolConnection<sqlx::Postgres>> {
    let mut held = Vec::new();
    for _ in 0..pool.options().get_max_connections() {
        held.push(pool.acquire().await.unwrap());
    }
    held
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_write_over_the_limit_is_429_with_retry_after(pool: PgPool) {
    let (app, _) = site(&pool, limits("3/min", "off")).await;
    for _ in 0..3 {
        let res = write(&app, "203.0.113.1").await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    let secs = assert_limited(&write(&app, "203.0.113.1").await);
    assert!((1..=60).contains(&secs), "{secs}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn retry_after_holds_after_refused_tries(pool: PgPool) {
    // An hour, so the refusal's wait is minutes and every try below is from the cache. A
    // check with no answer within its bound on a loaded runner is a 429 with
    // `Retry-After: 1` and no cached refusal, so keep writing until the first real one.
    let (app, _) = site(&pool, limits("3/hour", "off")).await;
    let mut created = 0;
    let first = loop {
        let res = write(&app, "203.0.113.1").await;
        if res.status == 201 {
            created += 1;
            continue;
        }
        let secs = assert_limited(&res);
        if secs > 1 {
            break secs;
        }
        assert!(created < 3, "busy after {created} created");
    };
    assert!(created <= 3, "{created} created");
    for _ in 0..20 {
        let again = assert_limited(&write(&app, "203.0.113.1").await);
        assert!(again <= first, "{again} after {first}");
    }
    // The count is at the limit and the refused tries never raised it. A hit a busy check
    // sent may land after its 429, so this counts hits, not 201s.
    assert_eq!(
        counts(&pool, "anonymous_writes").await,
        [("203.0.113.1".into(), 3)]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_forged_forwarded_for_from_an_untrusted_peer_changes_nothing(pool: PgPool) {
    let (app, _) = site(&pool, limits("1/hour", "off")).await;
    assert_eq!(
        write_via(&app, "203.0.113.9", "198.51.100.1").await.status,
        201
    );
    assert_limited(&write_via(&app, "203.0.113.9", "198.51.100.2").await);
    assert_limited(&write_via(&app, "203.0.113.9", "198.51.100.3, 198.51.100.4").await);
    assert_limited(&write(&app, "203.0.113.9").await);
    assert_eq!(
        counts(&pool, "anonymous_writes").await,
        [("203.0.113.9".into(), 1)]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn two_routers_on_one_database_share_the_count(pool: PgPool) {
    let (a, _) = site(&pool, limits("3/hour", "off")).await;
    let b = tachyon_api::router_with(pool.clone(), limits("3/hour", "off"))
        .await
        .unwrap();
    for _ in 0..2 {
        assert_eq!(write(&a, "203.0.113.1").await.status, 201);
    }
    assert_eq!(write(&b, "203.0.113.1").await.status, 201);
    assert_limited(&write(&b, "203.0.113.1").await);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn signed_in_callers_on_the_same_address_are_never_refused(pool: PgPool) {
    let (app, admin) = site(&pool, limits("1/hour", "off")).await;
    assert_eq!(write(&app, "203.0.113.1").await.status, 201);
    assert_limited(&write(&app, "203.0.113.1").await);
    for _ in 0..5 {
        let res = write(&admin, "203.0.113.1").await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    assert_eq!(
        counts(&pool, "anonymous_writes").await,
        [("203.0.113.1".into(), 1)]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_deleted_users_cookie_writes_count_only_as_anonymous(pool: PgPool) {
    let (app, admin) = site(&pool, limits("2/hour", "1/hour")).await;
    let gone = add_user(&pool, "gone@example.com", "editor").await;
    let tab = common::signed_in(app.clone(), "gone@example.com").await;
    let res = send(&admin, "DELETE", &format!("/api/users/{gone}"), None).await;
    assert!(res.status.is_success(), "{}", res.json);
    // The tab replays its autosaves: signed out, so anonymous, and never a bad credential.
    for _ in 0..2 {
        let res = write(&tab, "203.0.113.1").await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    assert_limited(&write(&tab, "203.0.113.1").await);
    // The office's signed-in editors on the same address keep saving.
    for _ in 0..3 {
        assert_eq!(write(&admin, "203.0.113.1").await.status, 201);
    }
    assert_eq!(
        counts(&pool, "anonymous_writes").await,
        [("203.0.113.1".into(), 2)]
    );
    assert_eq!(counts(&pool, "credential_failures").await, []);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn valid_sign_in_key_and_share_link_are_not_counted(pool: PgPool) {
    let (app, admin) = site(&pool, limits("off", "1/hour")).await;
    let res = send(
        &admin,
        "POST",
        "/api/auth/keys",
        Some(&json!({"name": "site", "scopes": ["messages:read"]}).to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let key = res.json["key"].as_str().unwrap().to_owned();
    let res = send(&admin, "POST", "/api/pages", Some(r#"{"path": "a"}"#)).await;
    let page = res.json["id"].as_str().unwrap().to_owned();
    let res = send(&admin, "POST", &format!("/api/pages/{page}/share"), None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let link = res.json["token"].as_str().unwrap().to_owned();
    let login = json!({"email": ADMIN, "password": PASSWORD}).to_string();
    for _ in 0..3 {
        let res = send_with(
            &app,
            from("203.0.113.1", "POST", "/api/auth/login"),
            Some(&login),
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.json);
        let res = bearing(&app, "203.0.113.1", &format!("Bearer {key}")).await;
        assert_eq!(res.status, 200, "{}", res.json);
        let req = from(
            "203.0.113.1",
            "GET",
            &format!("/api/pages/{page}?draft=true"),
        )
        .header("authorization", format!("Bearer {link}"))
        .header("tachyon-share", "1");
        let res = send_with(&app, req, None).await;
        assert_eq!(res.status, 200, "{}", res.json);
    }
    assert_eq!(counts(&pool, "credential_failures").await, []);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn invalid_key_token_and_share_link_are_counted(pool: PgPool) {
    let (app, _) = site(&pool, limits("off", "2/hour")).await;
    assert_problem(
        &bearing(&app, "203.0.113.1", "Bearer tcy_nope_bad").await,
        401,
    );
    assert_problem(
        &bearing(&app, "203.0.113.1", "Bearer tcp_nope_bad").await,
        401,
    );
    assert_limited(&bearing(&app, "203.0.113.1", "Bearer tcl_nope_bad").await);
    // A session bearer that's ended, and an Authorization that isn't a bearer at all.
    assert_problem(&bearing(&app, "203.0.113.2", "Bearer tcs_nope").await, 401);
    assert_problem(&bearing(&app, "203.0.113.2", "Basic YTpi").await, 401);
    assert_limited(&bearing(&app, "203.0.113.2", "Bearer tcy_nope_bad").await);
    assert_eq!(
        counts(&pool, "credential_failures").await,
        [("203.0.113.1".into(), 2), ("203.0.113.2".into(), 2)]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_429_on_live_preview_answers_the_site_across_origins(pool: PgPool) {
    const SITE: &str = "https://site.example";
    let (app, _) = site(&pool, limits("off", "1/hour")).await;
    let uri = format!("/api/pages/{}/live-preview", uuid::Uuid::now_v7());
    let preview = |ip: &str, origin: &str| {
        from(ip, "POST", &uri)
            .header("origin", origin)
            .header("authorization", "Bearer tcp_nope_bad")
    };
    let body = Some(r#"{"data": {}}"#);
    for (ip, origin) in [
        ("203.0.113.1", SITE),
        ("203.0.113.2", "https://evil.example"),
    ] {
        assert_problem(&send_with(&app, preview(ip, origin), body).await, 401);
        let res = send_with(&app, preview(ip, origin), body).await;
        assert_limited(&res);
        let (acao, exposed) = (
            res.headers.get("access-control-allow-origin"),
            res.headers.get("access-control-expose-headers"),
        );
        if origin == SITE {
            assert_eq!(acao.unwrap(), SITE);
            assert_eq!(exposed.unwrap(), "retry-after");
        } else {
            assert!(acao.is_none() && exposed.is_none(), "{origin}");
        }
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stale_cookie_is_not_a_credential_failure(pool: PgPool) {
    // The production limits: 30 failed credentials a minute.
    let (app, _) = site(&pool, Options::default()).await;
    add_user(&pool, "ed@example.com", "editor").await;
    let stale = common::signed_in(app, "ed@example.com").await;
    let res = send(&stale, "POST", "/api/auth/logout", None).await;
    assert!(res.status.is_success(), "{}", res.json);
    for _ in 0..40 {
        let res = send_with(&stale, from("203.0.113.1", "GET", "/api/messages"), None).await;
        assert_eq!(res.status, 200, "{}", res.json);
    }
    assert_eq!(counts(&pool, "credential_failures").await, []);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn no_credential_passes_a_client_over_credential_failures(pool: PgPool) {
    let (app, admin) = site(&pool, limits("off", "1/hour")).await;
    let res = send(
        &admin,
        "POST",
        "/api/auth/keys",
        Some(&json!({"name": "site", "scopes": ["messages:read"]}).to_string()),
    )
    .await;
    let key = res.json["key"].as_str().unwrap().to_owned();
    assert_problem(
        &bearing(&app, "203.0.113.1", "Bearer tcy_nope_bad").await,
        401,
    );
    assert_limited(&bearing(&app, "203.0.113.1", "Bearer tcy_nope_bad").await);
    // Only the request carrying the bad credential is refused [M2].
    let res = send_with(&app, from("203.0.113.1", "GET", "/api/messages"), None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = bearing(&app, "203.0.113.1", &format!("Bearer {key}")).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let res = send_with(&admin, from("203.0.113.1", "GET", "/api/messages"), None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let login = json!({"email": ADMIN, "password": PASSWORD}).to_string();
    let res = send_with(
        &app,
        from("203.0.113.1", "POST", "/api/auth/login"),
        Some(&login),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn only_login_logout_and_setup_are_exempt_from_anonymous_writes(pool: PgPool) {
    let (app, admin) = site(&pool, limits("1/hour", "off")).await;
    let res = send(&admin, "POST", "/api/messages", Some(WRITE)).await;
    let id = res.json["id"].as_str().unwrap().to_owned();
    let wrong = json!({"email": ADMIN, "password": "not the passphrase"}).to_string();
    let setup = json!({"email": "b@example.com", "name": "B", "password": PASSWORD}).to_string();
    let tries: [(&str, Option<&str>, u16); 3] = [
        ("/api/auth/login", Some(&wrong), 401),
        ("/api/auth/logout", None, 401),
        ("/api/setup", Some(&setup), 409),
    ];
    for _ in 0..3 {
        for (uri, body, status) in tries {
            let res = send_with(&app, from("203.0.113.1", "POST", uri), body).await;
            assert_eq!(res.status, status, "{uri}: {}", res.json);
        }
    }
    assert_eq!(counts(&pool, "anonymous_writes").await, []);
    // Preview is for signed-in callers; an anonymous POST there is counted like any write.
    let preview = format!("/api/messages/{id}/preview");
    let res = send_with(&app, from("203.0.113.1", "POST", &preview), None).await;
    assert_problem(&res, 401);
    let req = from("203.0.113.1", "POST", "/api/globals/home/preview");
    assert_limited(&send_with(&app, req, None).await);
    assert_eq!(
        counts(&pool, "anonymous_writes").await,
        [("203.0.113.1".into(), 1)]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_valid_populate_token_on_live_preview_is_never_an_anonymous_write(pool: PgPool) {
    let (app, admin) = site(&pool, limits("1/hour", "off")).await;
    let res = send(&admin, "POST", "/api/pages", Some(r#"{"path": "a"}"#)).await;
    let page = res.json["id"].as_str().unwrap().to_owned();
    let res = send(&admin, "POST", &format!("/api/pages/{page}/preview"), None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let token = res.json["livePreview"]["token"]
        .as_str()
        .unwrap()
        .to_owned();
    for _ in 0..5 {
        let req = from(
            "203.0.113.1",
            "POST",
            &format!("/api/pages/{page}/live-preview"),
        )
        .header("authorization", format!("Bearer {token}"));
        let res = send_with(&app, req, Some(r#"{"data": {"path": "b"}}"#)).await;
        assert_eq!(res.status, 200, "{}", res.json);
    }
    assert_eq!(counts(&pool, "anonymous_writes").await, []);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_signed_in_callers_failed_setups_are_never_refused(pool: PgPool) {
    let (_, admin) = site(&pool, limits("off", "1/hour")).await;
    let setup = json!({"email": "b@example.com", "name": "B", "password": PASSWORD}).to_string();
    for _ in 0..5 {
        let res = send_with(
            &admin,
            from("203.0.113.1", "POST", "/api/setup"),
            Some(&setup),
        )
        .await;
        assert_problem(&res, 409);
        assert_eq!(res.json["code"], "setup_done", "{}", res.json);
    }
    assert_eq!(counts(&pool, "credential_failures").await, []);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn failed_setups_are_counted(pool: PgPool) {
    // Not set up yet: a setup that has run refuses before it reads the email.
    let app = tachyon_api::router_with(pool.clone(), limits("off", "2/hour"))
        .await
        .unwrap();
    let token = common::setup_token(&pool).await;
    let setup =
        |email: &str| json!({"email": email, "name": "B", "password": PASSWORD, "token": token});
    let post = |body: serde_json::Value| {
        let app = app.clone();
        async move {
            let req = from("203.0.113.1", "POST", "/api/setup");
            send_with(&app, req, Some(&body.to_string())).await
        }
    };
    // A 422 is the caller's typo, not a guess.
    for _ in 0..3 {
        assert_problem(&post(setup("not an email")).await, 422);
    }
    assert_eq!(post(setup(ADMIN)).await.status, 201);
    for _ in 0..2 {
        let res = post(setup("b@example.com")).await;
        assert_problem(&res, 409);
        assert_eq!(res.json["code"], "setup_done", "{}", res.json);
    }
    assert_limited(&post(setup("b@example.com")).await);
    // Refused from the cache, before the handler.
    assert_limited(&post(setup("not an email")).await);
    assert_eq!(
        counts(&pool, "credential_failures").await,
        [("203.0.113.1".into(), 2)]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn wrong_setup_tokens_are_counted(pool: PgPool) {
    let app = tachyon_api::router_with(pool.clone(), limits("off", "2/hour"))
        .await
        .unwrap();
    let token = common::setup_token(&pool).await;
    let setup = |token: &str| {
        json!({"email": ADMIN, "name": "B", "password": PASSWORD, "token": token}).to_string()
    };
    let post = |body: String| {
        let app = app.clone();
        async move {
            let req = from("203.0.113.1", "POST", "/api/setup");
            send_with(&app, req, Some(&body)).await
        }
    };
    let res = post(setup("wrong")).await;
    assert_problem(&res, 403);
    assert_eq!(res.json["code"], "setup_token", "{}", res.json);
    // Under the limit, the right token still sets up.
    assert_eq!(post(setup(&token)).await.status, 201);
    assert_eq!(
        counts(&pool, "credential_failures").await,
        [("203.0.113.1".into(), 1)]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn wrong_setup_tokens_over_the_limit_are_429(pool: PgPool) {
    let app = tachyon_api::router_with(pool.clone(), limits("off", "2/hour"))
        .await
        .unwrap();
    let token = common::setup_token(&pool).await;
    let setup = |token: &str| {
        json!({"email": ADMIN, "name": "B", "password": PASSWORD, "token": token}).to_string()
    };
    let post = |body: String| {
        let app = app.clone();
        async move {
            let req = from("203.0.113.1", "POST", "/api/setup");
            send_with(&app, req, Some(&body)).await
        }
    };
    for _ in 0..2 {
        let res = post(setup("wrong")).await;
        assert_problem(&res, 403);
        assert_eq!(res.json["code"], "setup_token", "{}", res.json);
    }
    assert_limited(&post(setup("wrong")).await);
    // Refused before the handler: even the right token waits out the limit.
    assert_limited(&post(setup(&token)).await);
    assert_eq!(
        counts(&pool, "credential_failures").await,
        [("203.0.113.1".into(), 2)]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_refused_requests_body_is_never_read(pool: PgPool) {
    let (app, _) = site(&pool, limits("1/hour", "off")).await;
    assert_eq!(write(&app, "203.0.113.1").await.status, 201);
    let untouchable =
        futures_util::stream::poll_fn(|_| -> Poll<Option<Result<Bytes, std::io::Error>>> {
            panic!("the body was read")
        });
    let req =
        from("203.0.113.1", "POST", "/api/messages").header("content-type", "application/json");
    assert_limited(&send_body(&app, req, Body::from_stream(untouchable)).await);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn credential_failures_fail_closed_on_a_starved_pool(pool: PgPool) {
    let small = counted_pool(&pool, 2, Arc::default()).await;
    let (app, _) = site(&small, short_bound(limits("off", "30/min"))).await;
    let held = starve(&small).await;
    let res = bearing(&app, "203.0.113.1", "Basic YTpi").await;
    assert_problem(&res, 503);
    assert_eq!(res.headers["retry-after"], "1");
    drop(held);
    small.close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn anonymous_writes_fail_open_when_the_counts_dont_answer(pool: PgPool) {
    let (app, _) = site(&pool, limits("20/min", "off")).await;
    // The counts' statement errors, as on a database that refuses it; the write itself
    // doesn't touch the table. One pool serves both, so this breaks only the counts. (A
    // hang is not this: it's refused, `slow_counts_refuse_rather_than_fail_open`.)
    sqlx::query("ALTER TABLE rate_counts RENAME TO rate_counts_gone")
        .execute(&pool)
        .await
        .unwrap();
    let res = write(&app, "203.0.113.1").await;
    assert_eq!(res.status, 201, "{}", res.json);
    sqlx::query("ALTER TABLE rate_counts_gone RENAME TO rate_counts")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(counts(&pool, "anonymous_writes").await, []);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn slow_counts_refuse_rather_than_fail_open(pool: PgPool) {
    let (app, _) = site(&pool, short_bound(limits("20/min", "off"))).await;
    // The counts' statement waits on this lock past the check's bound.
    let mut lock = pool.acquire().await.unwrap();
    for sql in [
        "BEGIN",
        "LOCK TABLE rate_counts IN SHARE ROW EXCLUSIVE MODE",
    ] {
        sqlx::query(sql).execute(&mut *lock).await.unwrap();
    }
    let res = write(&app, "203.0.113.1").await;
    let secs = assert_limited(&res);
    assert_eq!(secs, 1);
    sqlx::query("ROLLBACK").execute(&mut *lock).await.unwrap();
    let stored: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM documents d JOIN collections c ON c.id = d.collection_id
         WHERE c.slug = 'messages'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored, 0, "the refused write was stored");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn off_disables_a_rule(pool: PgPool) {
    let (app, _) = site(&pool, limits("off", "off")).await;
    for _ in 0..40 {
        assert_eq!(write(&app, "203.0.113.1").await.status, 201);
        assert_problem(
            &bearing(&app, "203.0.113.1", "Bearer tcy_nope_bad").await,
            401,
        );
    }
    let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM rate_counts")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_proxy_trap_is_warned_of_for_a_public_untrusted_peer(pool: PgPool) {
    let (logs, _guard) = Logs::capture();
    let (app, _) = site(&pool, limits("1/hour", "off")).await;
    assert_eq!(
        write_via(&app, "203.0.113.9", "198.51.100.1").await.status,
        201
    );
    assert_eq!(logs.count(PROXY_TRAP), 0, "only a refusal warns");
    // Another test thread registering the warning's callsite while this one set its
    // subscriber can leave the callsite marked as nobody's interest; asking again fixes it.
    tracing::callsite::rebuild_interest_cache();
    for _ in 0..3 {
        assert_limited(&write_via(&app, "203.0.113.9", "198.51.100.2").await);
    }
    assert_eq!(logs.count(PROXY_TRAP), 1);
    // A peer that sends no forwarding header is no proxy.
    assert_eq!(write(&app, "203.0.113.10").await.status, 201);
    assert_limited(&write(&app, "203.0.113.10").await);
    assert_eq!(logs.count(PROXY_TRAP), 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn addresses_in_one_v6_64_share_a_count_and_others_dont(pool: PgPool) {
    let (app, _) = site(&pool, limits("1/hour", "off")).await;
    assert_eq!(write(&app, "2001:db8::1").await.status, 201);
    assert_limited(&write(&app, "2001:db8::ffff:2").await);
    assert_eq!(write(&app, "2001:db8:0:1::1").await.status, 201);
    assert_eq!(
        counts(&pool, "anonymous_writes").await,
        [("2001:db8:0:1::/64".into(), 1), ("2001:db8::/64".into(), 1)]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_mapped_ipv4_peer_keys_as_ipv4(pool: PgPool) {
    let (app, _) = site(&pool, limits("1/hour", "off")).await;
    assert_eq!(write(&app, "::ffff:10.0.0.1").await.status, 201);
    assert_limited(&write(&app, "10.0.0.1").await);
    assert_eq!(
        counts(&pool, "anonymous_writes").await,
        [("10.0.0.1".into(), 1)]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_trusted_chain_keys_on_the_first_untrusted_hop(pool: PgPool) {
    let options = trusting(limits("1/hour", "off"), &["10.0.0.0/8", "203.0.113.5/32"]);
    let (app, _) = site(&pool, options).await;
    let chain = "198.51.100.7, 203.0.113.5, 10.0.0.2";
    assert_eq!(write_via(&app, "10.0.0.3", chain).await.status, 201);
    assert_limited(&write_via(&app, "10.0.0.3", chain).await);
    let other = "198.51.100.8, 203.0.113.5, 10.0.0.2";
    assert_eq!(write_via(&app, "10.0.0.3", other).await.status, 201);
    assert_eq!(
        counts(&pool, "anonymous_writes").await,
        [("198.51.100.7".into(), 1), ("198.51.100.8".into(), 1)]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn burst_of_ten_thousand_creates_stays_under_the_limit(pool: PgPool) {
    let released = Arc::new(AtomicUsize::new(0));
    let small = counted_pool(&pool, 10, released.clone()).await;
    // The production rates: 20 anonymous writes a minute, checked within the binary's 1 s.
    // The in-flight caps are off, or they'd turn most of the burst away with a 503 before
    // the rate rule saw it.
    let uncapped = Options {
        limits: LimitsConfig {
            max_in_flight: 0,
            anonymous_in_flight: 0,
            ..LimitsConfig::default()
        },
        ..Options::default()
    };
    let (app, admin) = site(&small, short_bound(uncapped)).await;
    let before = released.load(SeqCst);
    let signed_in = {
        let admin = admin.clone();
        tokio::spawn(async move { write(&admin, "203.0.113.1").await.status })
    };
    let burst: Vec<_> = (0..10_000)
        .map(|_| {
            let app = app.clone();
            tokio::spawn(async move {
                let start = tokio::time::Instant::now();
                let status = write(&app, "203.0.113.1").await.status;
                (status, start.elapsed())
            })
        })
        .collect();
    let (mut created, mut refused, mut slowest) = (0_i64, 0, Duration::ZERO);
    for request in burst {
        let (status, took) = request.await.unwrap();
        match status.as_u16() {
            201 => created += 1,
            429 => refused += 1,
            other => panic!("an anonymous create answered {other}"),
        }
        slowest = slowest.max(took);
    }
    assert_eq!(signed_in.await.unwrap(), 201);
    let acquires = released.load(SeqCst) - before;
    eprintln!("slowest of the burst: {slowest:?}; {acquires} pool acquires");
    assert!(created <= 20, "{created} created");
    assert_eq!(created + refused, 10_000);
    // A bound on the whole burst, not per request: a pool hook can't tie an acquire to the
    // request that made it, and counts releases, which match acquires once all are back.
    // Each create and each check that reached Postgres takes a connection or a few; were
    // refusals to take one each, there'd be thousands.
    assert!(
        acquires < 1_000,
        "{acquires} acquires for {refused} refusals"
    );
    // The signed-in one is the 21st.
    let stored: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM documents d JOIN collections c ON c.id = d.collection_id
         WHERE c.slug = 'messages'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored, created + 1);
    small.close().await;
}

/// `uri` through `app`, its response kept unread: its body holds the request's slots.
async fn held_open(app: &Router, uri: &str) -> axum::response::Response {
    let req = from("198.51.100.1", "GET", uri)
        .body(Body::empty())
        .unwrap();
    app.clone().oneshot(req).await.unwrap()
}

/// The same burst on the production caps (512 in flight, 384 anonymous) as well as rates,
/// checked within the binary's 1 s.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn burst_on_the_default_caps_gives_every_slot_back(pool: PgPool) {
    let released = Arc::new(AtomicUsize::new(0));
    let small = counted_pool(&pool, 10, released.clone()).await;
    let (app, admin) = site(&small, short_bound(Options::default())).await;
    let limits = LimitsConfig::default();
    let before = released.load(SeqCst);
    let signed_in = {
        let admin = admin.clone();
        tokio::spawn(async move { write(&admin, "203.0.113.1").await.status })
    };
    let burst: Vec<_> = (0..10_000)
        .map(|_| {
            let app = app.clone();
            tokio::spawn(async move { write(&app, "203.0.113.1").await.status })
        })
        .collect();
    let (mut created, mut refused, mut busy) = (0_i64, 0, 0);
    for request in burst {
        match request.await.unwrap().as_u16() {
            201 => created += 1,
            429 => refused += 1,
            503 => busy += 1,
            other => panic!("an anonymous create answered {other}"),
        }
    }
    // Under a burst, a signed-in write can lose an outer slot to anonymous requests that
    // `guard` will refuse; recorded, not asserted.
    let signed_in = signed_in.await.unwrap();
    let acquires = released.load(SeqCst) - before;
    eprintln!(
        "{created} created, {refused} refused, {busy} busy; signed-in write {signed_in}; \
         {acquires} pool acquires"
    );
    assert!(matches!(signed_in.as_u16(), 201 | 503), "{signed_in}");
    assert!(created <= 20, "{created} created");
    assert_eq!(created + refused + busy, 10_000);
    assert!(
        acquires < 1_000,
        "{acquires} acquires for {refused} refusals"
    );
    let stored: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM documents d JOIN collections c ON c.id = d.collection_id
         WHERE c.slug = 'messages'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored, created + i64::from(signed_in == 201));
    // Every slot is back: the anonymous cap fills at exactly 384, the outer one at 512.
    let mut held = Vec::new();
    for _ in 0..limits.anonymous_in_flight {
        held.push(held_open(&app, "/api/messages").await);
        assert_ne!(held.last().unwrap().status(), 503);
    }
    assert_eq!(held_open(&app, "/api/messages").await.status(), 503);
    for _ in limits.anonymous_in_flight..limits.max_in_flight {
        held.push(held_open(&admin, "/api/messages").await);
        assert_ne!(held.last().unwrap().status(), 503);
    }
    assert_eq!(held_open(&admin, "/api/messages").await.status(), 503);
    drop(held);
    assert_eq!(send(&admin, "GET", "/api/messages", None).await.status, 200);
    small.close().await;
}
