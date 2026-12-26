//! `/healthz` and `/readyz` as the server mounts them: outside the session and its limits,
//! inside the request ID and security headers, with bodies that name nothing.

use std::collections::BTreeSet;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt;

async fn call(
    app: &Router,
    method: &str,
    uri: &str,
    bearer: Option<&str>,
) -> (StatusCode, HeaderMap, Bytes) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(token) = bearer {
        req = req.header("authorization", format!("Bearer {token}"));
    }
    let res = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let (parts, body) = res.into_parts();
    (
        parts.status,
        parts.headers,
        body.collect().await.unwrap().to_bytes(),
    )
}

fn keys(v: &serde_json::Value) -> BTreeSet<&str> {
    v.as_object().unwrap().keys().map(String::as_str).collect()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn healthz_answers_ok_and_touches_nothing(pool: PgPool) {
    let app = tachyon_api::router(pool).await.unwrap();
    let (status, _, body) = call(&app, "GET", "/healthz", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        serde_json::json!({"status": "ok"})
    );
    let (status, _, body) = call(&app, "HEAD", "/healthz", None).await;
    assert_eq!((status, body.is_empty()), (StatusCode::OK, true));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn readyz_answers_ready_with_exactly_one_key(pool: PgPool) {
    let app = tachyon_api::router(pool).await.unwrap();
    let (status, _, body) = call(&app, "GET", "/readyz", None).await;
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, StatusCode::OK, "{json}");
    assert_eq!(keys(&json), BTreeSet::from(["status"]));
    assert_eq!(json["status"], "ready");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_not_ready_body_has_only_the_fixed_fields(pool: PgPool) {
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    // A migration recorded as failed: the database isn't at this binary's migrations.
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) \
         VALUES (1, 'test', false, '\\x00', 0)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let (status, headers, body) = call(&app, "GET", "/readyz", None).await;
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{json}");
    assert_eq!(headers["retry-after"], "5");
    assert_eq!(
        keys(&json),
        BTreeSet::from(["type", "title", "status", "checks"])
    );
    assert_eq!(
        keys(&json["checks"]),
        BTreeSet::from(["database", "migrations", "schemas", "starting", "draining"])
    );
    assert_eq!(json["checks"]["migrations"], "failed");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn health_answers_with_the_pool_exhausted(pool: PgPool) {
    let one = PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let app = tachyon_api::router(one.clone()).await.unwrap();
    // Held for the rest of the test: no request can get a pooled connection.
    let _held = one.acquire().await.unwrap();
    for uri in ["/healthz", "/readyz"] {
        let (status, _, body) = call(&app, "GET", uri, None).await;
        assert_eq!(
            status,
            StatusCode::OK,
            "{uri}: {}",
            String::from_utf8_lossy(&body)
        );
    }
}

/// The probes sit below every layer wrapped round the API routes: `principal::resolve`,
/// and `anonymous_wait` and `retry_stale` inside it. With the pool held, a session token's
/// lookup in `resolve` waits for a connection; the probes, given the same token, answer at
/// once. Moved inside those layers, they'd wait too.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn probes_skip_the_layers_round_the_api(pool: PgPool) {
    use std::time::Duration;
    let one = PgPoolOptions::new()
        .max_connections(1)
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let app = tachyon_api::router(one.clone()).await.unwrap();
    let _held = one.acquire().await.unwrap();
    let token = Some("tcs_not-a-real-session");
    let api = tokio::time::timeout(
        Duration::from_millis(500),
        call(&app, "GET", "/api/users?wait=true", token),
    )
    .await;
    assert!(api.is_err(), "the API answered without its session lookup");
    for uri in ["/healthz", "/readyz?wait=true"] {
        let probe = tokio::time::timeout(Duration::from_secs(5), call(&app, "GET", uri, token));
        let (status, _, body) = probe.await.expect("a probe waited on the session layer");
        assert_eq!(
            status,
            StatusCode::OK,
            "{uri}: {}",
            String::from_utf8_lossy(&body)
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn health_needs_no_session_and_carries_security_headers(pool: PgPool) {
    let app = tachyon_api::router(pool).await.unwrap();
    // The same token is refused on the API, so it reached the session layer there.
    let (status, _, _) = call(&app, "GET", "/api/users", Some("not-a-token")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    for uri in ["/healthz", "/readyz"] {
        let (status, headers, _) = call(&app, "GET", uri, Some("not-a-token")).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(headers["x-content-type-options"], "nosniff", "{uri}");
        assert!(headers.contains_key("x-request-id"), "{uri}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn health_bodies_name_no_version_host_or_database(pool: PgPool) {
    let db = pool.connect_options().get_database().unwrap().to_owned();
    let app = tachyon_api::router(pool.clone()).await.unwrap();
    let mut bodies = Vec::new();
    for uri in ["/healthz", "/readyz"] {
        bodies.push(call(&app, "GET", uri, None).await.2);
    }
    // And a not-ready answer, which says the most.
    sqlx::query(
        "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) \
         VALUES (1, 'test', false, '\\x00', 0)",
    )
    .execute(&pool)
    .await
    .unwrap();
    // Past the cached second, without sleeping: a new router has its own cache.
    let fresh = tachyon_api::router(pool).await.unwrap();
    let (status, _, body) = call(&fresh, "GET", "/readyz", None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    bodies.push(body);
    let host = std::process::Command::new("hostname")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default();
    for body in bodies {
        let text = String::from_utf8_lossy(&body);
        assert!(!text.contains(env!("CARGO_PKG_VERSION")), "{text}");
        assert!(!text.contains(&db), "{text}");
        assert!(
            !text.contains("127.0.0.1") && !text.contains("localhost"),
            "{text}"
        );
        assert!(host.is_empty() || !text.contains(&host), "{text}");
    }
}
