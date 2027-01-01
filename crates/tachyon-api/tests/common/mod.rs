#![allow(dead_code)] // each test binary uses a different subset of these helpers

pub mod fixtures;
#[path = "../../../tachyon-db/tests/common/slow.rs"]
pub mod slow;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

/// A long test's pool, to the database sqlx made for it: as many connections as sqlx's
/// own test pools, an acquire timeout long enough for a loaded machine, and sqlx's options
/// (`opts`) left out. Every `#[sqlx::test]` in a binary borrows from the 20 connections of
/// one setup pool, and each test pool holds up to 5 of them for as long as its test runs,
/// so a few long tests would leave the tests behind them waiting 30 seconds, then failing
/// with `PoolTimedOut`. Off that semaphore, a slow connect is a wait, not a red test. The
/// test closes the pool, so sqlx can drop the database.
pub async fn heavy(
    _opts: sqlx::postgres::PgPoolOptions,
    connect: sqlx::postgres::PgConnectOptions,
) -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(std::time::Duration::from_secs(120))
        .connect_with(connect)
        .await
        .unwrap()
}

pub struct Res {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub json: Value,
}

pub async fn send(app: &Router, method: &str, uri: &str, body: Option<&str>) -> Res {
    send_with(app, Request::builder().method(method).uri(uri), body).await
}

pub async fn send_with(
    app: &Router,
    mut req: axum::http::request::Builder,
    body: Option<&str>,
) -> Res {
    if body.is_some() {
        req = req.header("content-type", "application/json");
    }
    let body = body.map_or_else(Body::empty, |b| Body::from(b.to_owned()));
    send_body(app, req, body).await
}

/// `req` with `body` as it is, headers and all left to the caller.
pub async fn send_body(app: &Router, req: axum::http::request::Builder, body: Body) -> Res {
    let res = app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    Res {
        status,
        headers,
        json,
    }
}

pub fn assert_problem(res: &Res, status: u16) {
    assert_eq!(res.status.as_u16(), status, "{}", res.json);
    assert_eq!(res.headers["content-type"], "application/problem+json");
    assert_eq!(res.json["status"], status);
    assert!(
        res.json["requestId"]
            .as_str()
            .is_some_and(|id| !id.is_empty()),
        "{}",
        res.json
    );
}

pub const PASSWORD: &str = "a long enough passphrase";
pub const ORIGIN: &str = "http://localhost:3000";
pub const ADMIN: &str = "admin@example.com";

/// Signs in as `email` and wraps `app` so every request carries that session cookie and a
/// matching `Origin` (unless the request brings its own credentials).
pub async fn signed_in(app: Router, email: &str) -> Router {
    let body = serde_json::json!({"email": email, "password": PASSWORD}).to_string();
    let res = send(&app, "POST", "/api/auth/login", Some(&body)).await;
    assert_eq!(res.status, 200, "login as {email}: {}", res.json);
    let cookie = res.headers["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let cookie = HeaderValue::from_str(&cookie).unwrap();
    app.layer(axum::middleware::map_request(
        move |mut req: Request<Body>| {
            let cookie = cookie.clone();
            async move {
                let headers = req.headers_mut();
                if !headers.contains_key("authorization") && !headers.contains_key("cookie") {
                    headers.insert("cookie", cookie);
                }
                if !headers.contains_key("origin") {
                    headers.insert("origin", HeaderValue::from_static(ORIGIN));
                }
                req
            }
        },
    ))
}

/// A new setup token for `pool`, as its owner reads it from `tachyon setup-token`; empty
/// once setup is done, when the route refuses before it looks at the token.
pub async fn setup_token(pool: &PgPool) -> String {
    match tachyon_api::auth::setup_token::replace(pool).await {
        Ok(token) => token,
        Err(tachyon_db::DbError::Conflict(_)) => String::new(),
        Err(e) => panic!("setup token: {e}"),
    }
}

/// `POST /api/setup`'s body for Ada at `email` with `password`, and a new setup token.
pub async fn setup_json(pool: &PgPool, email: &str, password: &str) -> Value {
    serde_json::json!({
        "email": email, "name": "Ada", "password": password, "token": setup_token(pool).await,
    })
}

/// The API, set up, signed in as its first Admin.
pub async fn admin_app(pool: PgPool) -> Router {
    let body = setup_json(&pool, ADMIN, PASSWORD).await;
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    // The router's startup build, finished. One still running when a test holds a
    // transaction open waits it out on a pooled connection, and the next router's build
    // holds another polling for its turn, until the pool under test runs dry.
    until_time_indexes(&pool).await;
    let res = send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "setup: {}", res.json);
    signed_in(app, ADMIN).await
}

/// The database's time. A job is due by it, and rows are stamped with it, so a test that
/// makes a job due now or looks for rows made since must use it: the host's clock can differ.
pub async fn db_now(pool: &PgPool) -> time::OffsetDateTime {
    sqlx::query_scalar("SELECT now()")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Adds a user with `role` and the shared test password (needs `admin_app` to have run).
pub async fn add_user(pool: &PgPool, email: &str, role: &str) -> Uuid {
    let hash: String = sqlx::query_scalar("SELECT password_hash FROM accounts WHERE email = $1")
        .bind(ADMIN)
        .fetch_one(pool)
        .await
        .unwrap();
    let users = tachyon_db::auth::ensure_users_collection(pool)
        .await
        .unwrap();
    let new = tachyon_db::auth::NewAccount {
        email,
        name: role,
        password_hash: &hash,
        role,
    };
    tachyon_db::auth::create_account(pool, &users, &new, None)
        .await
        .unwrap()
}

/// The API signed in as a new user with `role`.
pub async fn app_as(pool: &PgPool, email: &str, role: &str) -> Router {
    add_user(pool, email, role).await;
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    signed_in(app, email).await
}

/// `app` with `key` as the bearer token on every request.
pub fn with_key(app: Router, key: &str) -> Router {
    let bearer = HeaderValue::from_str(&format!("Bearer {key}")).unwrap();
    app.layer(axum::middleware::map_request(
        move |mut req: Request<Body>| {
            let bearer = bearer.clone();
            async move {
                req.headers_mut().insert("authorization", bearer);
                req
            }
        },
    ))
}

/// The boundary `multipart` separates its parts with.
pub const BOUNDARY: &str = "tachyon-test-boundary";

/// A `multipart/form-data` body and its content type: `file` (its bytes, sent as
/// `image/png` whatever they are, under `name`) and `_data` (JSON), each when given.
pub fn multipart(file: Option<&[u8]>, name: &str, payload: Option<&Value>) -> (String, Vec<u8>) {
    let mut body = Vec::new();
    if let Some(bytes) = file {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: image/png\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    if let Some(payload) = payload {
        body.extend_from_slice(
            format!(
                "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"_data\"\r\n\r\n{payload}\r\n"
            )
            .as_bytes(),
        );
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={BOUNDARY}"), body)
}

/// Sends `multipart`'s body to `uri`.
pub async fn upload(
    app: &Router,
    method: &str,
    uri: &str,
    file: Option<&[u8]>,
    name: &str,
    payload: Option<&Value>,
) -> Res {
    let (kind, body) = multipart(file, name, payload);
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", kind);
    send_body(app, req, Body::from(body)).await
}

/// A valid `w`×`h` grey PNG, its pixel data stored without compression.
pub fn png(w: u32, h: u32) -> Vec<u8> {
    fn crc(bytes: &[u8]) -> u32 {
        let mut c = !0u32;
        for &b in bytes {
            c ^= u32::from(b);
            for _ in 0..8 {
                c = if c & 1 == 1 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let sum = crc(&out[start..]);
        out.extend_from_slice(&sum.to_be_bytes());
    }
    // Each row: filter 0, then one grey byte per pixel.
    let mut raw = Vec::new();
    for _ in 0..h {
        raw.push(0);
        raw.extend(std::iter::repeat_n(0x80, w as usize));
    }
    // zlib with stored deflate blocks of at most 65,535 bytes.
    let mut z = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, block) in blocks.iter().enumerate() {
        z.push(u8::from(i + 1 == blocks.len()));
        let len = block.len() as u16;
        z.extend_from_slice(&len.to_le_bytes());
        z.extend_from_slice(&(!len).to_le_bytes());
        z.extend_from_slice(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + u32::from(x)) % 65_521;
        b = (b + a) % 65_521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 0, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

/// Sessions waiting to lock a file's holder documents, as a size write or the hash walk
/// does first (`lock_for_size_in`). Only those: another wait, such as an index build at a
/// worker's start waiting out an open transaction, says nothing about where the job is.
pub async fn holder_lock_waiters(pool: &PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
         WHERE datname = current_database() AND wait_event_type = 'Lock'
           AND query LIKE '%(published_file = $2 OR draft_file = $2)%FOR NO KEY UPDATE%'",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Takes job `id` over as another worker's claim does once a lease runs out: its next
/// attempt, leased for an hour so nothing claims it again. A run still on the attempt
/// before then finds the job isn't its own (`jobs::complete_in`). The taker's attempt.
pub async fn take_over(pool: &PgPool, id: Uuid) -> i32 {
    sqlx::query_scalar(
        "UPDATE jobs SET state = 'running', attempts = attempts + 1,
             locked_until = now() + interval '1 hour'
         WHERE id = $1 RETURNING attempts",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// `take_over`, then the taker's run done too, so the job's dedupe key is free again: a run
/// that lost the job and still went on could then queue its next batch under that key.
pub async fn take_over_and_finish(pool: &PgPool, id: Uuid) -> i32 {
    sqlx::query_scalar(
        "UPDATE jobs SET state = 'done', attempts = attempts + 1, locked_until = NULL,
             finished_at = clock_timestamp()
         WHERE id = $1 RETURNING attempts",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Job `id`'s state, attempts and result, as a run that lost it must leave them.
pub async fn job_row(pool: &PgPool, id: Uuid) -> (String, i32, Option<Value>) {
    sqlx::query_as("SELECT state, attempts, result FROM jobs WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The indexes lists sort on by time, built: every router's start builds them
/// (`ensure_time_indexes`), and this joins that build under its lock and returns once each
/// is there, so none of those builds is left waiting on a test's open transaction, holding
/// a pool connection the test needs.
pub async fn until_time_indexes(pool: &PgPool) {
    tachyon_db::indexes::ensure_time_indexes(pool)
        .await
        .expect("the time indexes were never built");
}

/// Waits until a session of this test's database waits on a lock in a statement whose
/// text is `like` (a `LIKE` pattern). Only that statement: an index build at a worker's
/// start can wait on a test's open transaction too.
pub async fn until_lock_wait(pool: &PgPool, like: &str) {
    for _ in 0..600 {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'
               AND query LIKE $1)",
        )
        .bind(like)
        .fetch_one(pool)
        .await
        .unwrap();
        if waiting {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("nothing waited on a lock in `{like}`");
}

/// Waits until `running` lists no job: every run its workers started has ended.
pub async fn until_runs_end(running: &tachyon_api::RunningJobs) {
    for _ in 0..600 {
        if running.ids().is_empty() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("a run never ended: {:?}", running.ids());
}

/// An API with one job worker, for running what's due.
pub async fn worker(pool: &PgPool) -> Router {
    let options = tachyon_api::Options {
        jobs: tachyon_api::JobsConfig {
            workers: 1,
            ..Default::default()
        },
        ..Default::default()
    };
    tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap()
}

/// Makes every queued job due now, then waits until none is queued or running. The hourly
/// file cleanup sweep is left to its hour: each run queues the next.
pub async fn run_due(pool: &PgPool) {
    sqlx::query(
        "UPDATE jobs SET run_at = now() WHERE state = 'queued' AND kind <> 'file_cleanup_sweep'",
    )
    .execute(pool)
    .await
    .unwrap();
    for _ in 0..200 {
        // A run that's to try again later counts as due now too.
        sqlx::query("UPDATE jobs SET run_at = now() WHERE state = 'queued' AND kind <> 'file_cleanup_sweep'")
            .execute(pool)
            .await
            .unwrap();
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
