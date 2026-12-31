//! The caps on requests in flight: `max_in_flight` for all of them, and
//! `anonymous_in_flight` for callers who aren't signed in.

mod common;

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use std::net::SocketAddr;

use axum::extract::ConnectInfo;
use axum::http::Request;
use common::{ADMIN, PASSWORD, Res, assert_problem, png, send, send_with, signed_in, upload};
use http_body_util::BodyExt;
use serde_json::json;
use sqlx::PgPool;
use tachyon_api::{LimitsConfig, Options, Pause, Rate, UploadsConfig};
use tachyon_media::storage::{StorageConfig, Storages};
use tokio::task::JoinHandle;
use tower::ServiceExt;
use uuid::Uuid;

const BUSY: &str = "The server is busy.";

/// What a test waits on, bounded.
async fn within<T>(what: &str, f: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(30), f)
        .await
        .unwrap_or_else(|_| panic!("{what} hung"))
}

/// A test's spool and store, removed when it's done.
fn dirs() -> tempfile::TempDir {
    let base = tempfile::Builder::new()
        .prefix("tachyon-in-flight-")
        .tempdir()
        .unwrap();
    for dir in ["spool", "store"] {
        std::fs::create_dir_all(base.path().join(dir)).unwrap();
    }
    base
}

/// Options with the two caps as given, rate limits off and client ids on.
fn options(dirs: &tempfile::TempDir, max: usize, anonymous: usize) -> Options {
    let storages = Storages::open(&BTreeMap::from([(
        "default".into(),
        StorageConfig::local(dirs.path().join("store")),
    )]))
    .unwrap();
    Options {
        limits: LimitsConfig {
            anonymous_writes: None,
            credential_failures: None,
            max_in_flight: max,
            anonymous_in_flight: anonymous,
            ..LimitsConfig::default()
        },
        allow_id_on_create: true,
        uploads: UploadsConfig {
            temp_dir: dirs.path().join("spool"),
            storages: Arc::new(storages),
            ..UploadsConfig::default()
        },
        ..Options::default()
    }
}

/// Sets the database up, uncapped: its Admin, `messages` (anyone may create and read) and
/// `media` (uploads). Returns the Admin's app.
async fn setup(pool: &PgPool, dirs: &tempfile::TempDir) -> Router {
    let app = tachyon_api::router_with(pool.clone(), options(dirs, 0, 0))
        .await
        .unwrap();
    let body = common::setup_json(pool, ADMIN, PASSWORD).await;
    let res = send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "setup: {}", res.json);
    let admin = signed_in(app, ADMIN).await;
    let anyone = json!({"or": [{"signedIn": true}, {"signedIn": false}]});
    for schema in [
        json!({"slug": "messages", "access": {"create": anyone, "read": anyone},
               "fields": [{"name": "title", "type": "text"}]}),
        json!({"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]}),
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
    admin
}

/// The API on the set-up database with `options`: as anyone, and as its Admin.
async fn capped(pool: &PgPool, options: Options) -> (Router, Router) {
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    let admin = signed_in(app.clone(), ADMIN).await;
    (app, admin)
}

/// A create in `messages` through `app`, held open in its handler until resumed.
async fn hold(app: &Router) -> (Arc<Pause>, JoinHandle<Res>) {
    let id = Uuid::now_v7();
    let pause = tachyon_api::pause_next_create(id);
    let body = json!({"id": id, "title": "hi"}).to_string();
    let app = app.clone();
    let task = tokio::spawn(async move { send(&app, "POST", "/api/messages", Some(&body)).await });
    within("the create", pause.reached()).await;
    (pause, task)
}

async fn finish(held: Vec<(Arc<Pause>, JoinHandle<Res>)>) {
    for (pause, task) in held {
        pause.resume();
        let res = within("the held create", task).await.unwrap();
        assert_eq!(res.status, 201, "{}", res.json);
    }
}

fn assert_busy(res: &Res) {
    assert_problem(res, 503);
    assert_eq!(res.json["detail"], BUSY, "{}", res.json);
    assert_eq!(res.headers["retry-after"], "1");
}

async fn list(app: &Router) -> Res {
    send(app, "GET", "/api/messages", None).await
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_request_past_the_cap_is_503_with_headers(pool: PgPool) {
    let d = dirs();
    let _ = setup(&pool, &d).await;
    let (_, admin) = capped(&pool, options(&d, 2, 0)).await;
    let held = vec![hold(&admin).await, hold(&admin).await];
    let res = list(&admin).await;
    assert_busy(&res);
    assert!(!res.headers["x-request-id"].is_empty());
    assert_eq!(res.headers["x-content-type-options"], "nosniff");
    finish(held).await;
    assert_eq!(list(&admin).await.status, 200);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_full_caps_503_answers_the_live_preview_site_across_origins(pool: PgPool) {
    const SITE: &str = "https://site.example";
    let d = dirs();
    let _ = setup(&pool, &d).await;
    let mut options = options(&d, 2, 0);
    options.live_preview.site_url = Some(format!("{SITE}/"));
    let (app, admin) = capped(&pool, options).await;
    let held = vec![hold(&admin).await, hold(&admin).await];
    let uri = format!("/api/messages/{}/live-preview", Uuid::now_v7());
    let from = |origin: &str, method: &str| {
        Request::builder()
            .method(method)
            .uri(uri.as_str())
            .header("origin", origin)
            .header("authorization", "Bearer tcp_nope_x")
    };

    // The site can read the 503 and how long to wait.
    let res = send_with(&app, from(SITE, "POST"), Some(r#"{"data": {}}"#)).await;
    assert_busy(&res);
    assert_eq!(res.headers["access-control-allow-origin"], SITE);
    assert_eq!(res.headers["access-control-expose-headers"], "retry-after");
    // Its preflight costs no slot, so it's answered even at a full cap.
    let res = send_with(&app, from(SITE, "OPTIONS"), None).await;
    assert_eq!(res.status, 204);
    assert_eq!(res.headers["access-control-allow-origin"], SITE);

    // Another origin gets the 503 and nothing that lets its script read it.
    for (method, body) in [("POST", Some(r#"{"data": {}}"#)), ("OPTIONS", None)] {
        let res = send_with(&app, from("https://evil.example", method), body).await;
        if method == "POST" {
            assert_busy(&res);
        }
        assert!(res.headers.get("access-control-allow-origin").is_none());
        assert!(res.headers.get("access-control-expose-headers").is_none());
    }
    finish(held).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn health_answers_at_the_cap(pool: PgPool) {
    let d = dirs();
    let _ = setup(&pool, &d).await;
    let (app, admin) = capped(&pool, options(&d, 2, 1)).await;
    // A full cap, anonymous or outer, never turns them away, and what they carry is never
    // admitted or looked up: a guessed bearer and a made-up cookie are no one there.
    let probes = |app: Router| async move {
        for path in ["/healthz", "/readyz"] {
            for (name, value) in [
                ("x-none", "none"),
                ("authorization", "Bearer tcy_nope_0123456789abcdef"),
                ("cookie", "__Host-tachyon_session=tcs_made_up"),
            ] {
                let req = Request::get(path).header(name, value);
                let res = send_with(&app, req, None).await;
                assert_ne!(res.json["detail"], BUSY, "{path} {name}");
                assert_eq!(res.status, 200, "{path} {name}: {}", res.json);
            }
        }
    };
    let mut held = vec![hold(&app).await];
    // The anonymous cap is full; the outer one has a slot left.
    assert_busy(&list(&app).await);
    probes(app.clone()).await;
    held.push(hold(&admin).await);
    // Both are full.
    assert_busy(&list(&admin).await);
    probes(app.clone()).await;
    finish(held).await;
    // With every lookup's table locked, they still answer.
    #[allow(clippy::disallowed_methods)]
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE sessions, api_keys IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await
        .unwrap();
    within("the probes behind the locks", probes(app.clone())).await;
    tx.rollback().await.unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn anonymous_stops_at_its_cap_while_signed_in_passes(pool: PgPool) {
    let d = dirs();
    let _ = setup(&pool, &d).await;
    let (app, admin) = capped(&pool, options(&d, 3, 1)).await;
    let held = hold(&app).await;
    assert_busy(&list(&app).await);
    assert_eq!(list(&admin).await.status, 200);
    finish(vec![held]).await;
    assert_eq!(list(&app).await.status, 200);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_refused_client_hears_its_real_wait_at_a_full_cap(pool: PgPool) {
    let d = dirs();
    let _ = setup(&pool, &d).await;
    let mut options = options(&d, 0, 1);
    options.limits.anonymous_writes = Some(Rate {
        limit: 1,
        window: Duration::from_secs(3_600),
    });
    let (app, _) = capped(&pool, options).await;
    let write = || {
        let peer = SocketAddr::from(([198, 51, 100, 9], 40_000));
        let req = Request::post("/api/messages").extension(ConnectInfo(peer));
        send_with(&app, req, Some(r#"{"title": "hi"}"#))
    };
    assert_eq!(write().await.status, 201);
    assert_eq!(write().await.status, 429);
    // Another client, with no address, fills the anonymous cap.
    let held = hold(&app).await;
    assert_busy(&list(&app).await);
    let res = write().await;
    assert_problem(&res, 429);
    assert_eq!(res.json["code"], "rate_limited", "{}", res.json);
    let wait: u64 = res.headers["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!(wait > 1, "{wait}");
    finish(vec![held]).await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_slot_comes_back_after_a_timeout(pool: PgPool) {
    let d = dirs();
    let _ = setup(&pool, &d).await;
    let mut tight = options(&d, 1, 1);
    tight.request_timeout = Some(Duration::from_secs(2));
    let app = tachyon_api::router_with(pool.clone(), tight).await.unwrap();
    let (_pause, task) = hold(&app).await;
    // Never resumed: the time limit ends it.
    let res = within("the time limit", task).await.unwrap();
    assert_problem(&res, 503);
    assert_ne!(res.json["detail"], BUSY, "{}", res.json);
    assert_eq!(list(&app).await.status, 200);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_slot_comes_back_when_the_client_disconnects(pool: PgPool) {
    let d = dirs();
    let _ = setup(&pool, &d).await;
    let (app, _) = capped(&pool, options(&d, 1, 1)).await;
    let (_pause, task) = hold(&app).await;
    assert_busy(&list(&app).await);
    // The client goes: its request's future is dropped mid-handler.
    task.abort();
    // An aborted task has dropped its future by the time its handle answers.
    assert!(
        within("the abort", task)
            .await
            .is_err_and(|e| e.is_cancelled())
    );
    assert_eq!(list(&app).await.status, 200);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_slot_is_held_while_the_body_streams(pool: PgPool) {
    let d = dirs();
    let setup_admin = setup(&pool, &d).await;
    let file = png(1_000, 1_000);
    let res = upload(
        &setup_admin,
        "POST",
        "/api/media",
        Some(&file),
        "big.png",
        None,
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let name = res.json["filename"].as_str().unwrap().to_owned();
    let (_, admin) = capped(&pool, options(&d, 1, 0)).await;
    let req = Request::get(format!("/api/media/file/{name}"))
        .body(Body::empty())
        .unwrap();
    let res = admin.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), 200);
    let mut body = res.into_body();
    let first = within("the first chunk", body.frame())
        .await
        .unwrap()
        .unwrap()
        .into_data()
        .unwrap();
    assert!(first.len() < file.len(), "the whole file came in one chunk");
    assert_busy(&list(&admin).await);
    drop(body);
    assert_eq!(list(&admin).await.status, 200);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn zero_turns_a_cap_off(pool: PgPool) {
    let d = dirs();
    let _ = setup(&pool, &d).await;
    let (app, _) = capped(&pool, options(&d, 0, 0)).await;
    let mut held = Vec::new();
    for _ in 0..3 {
        held.push(hold(&app).await);
    }
    assert_eq!(list(&app).await.status, 200);
    finish(held).await;
}
