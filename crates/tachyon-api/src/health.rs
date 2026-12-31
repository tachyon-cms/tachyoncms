//! Liveness and readiness, for load balancers and orchestrators.
//!
//! `/healthz` answers whenever the process serves HTTP. `/readyz` answers 200 only when
//! every check passes. Bodies carry only the fixed check names and their values: never a
//! version, host, database name or error text.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgConnection};
use sqlx::{Connection, PgExecutor};
use tokio::sync::Mutex;
use tokio::time::{Instant, timeout};

use crate::schemas::ListenerState;

/// How long one readiness evaluation is reused.
const CACHE_FOR: Duration = Duration::from_secs(1);
/// How long one database round trip, or a connect, may take.
const QUERY_TIMEOUT: Duration = Duration::from_secs(1);
/// How long the whole database check, reopen included, may take.
const DATABASE_BOUND: Duration = Duration::from_secs(2);
/// How long the schema listener may be down before the server stops being ready.
const LISTENER_GRACE: Duration = Duration::from_secs(10);

/// A failed check: `debug!` while starting, when the database may be mid-migration or not
/// yet migrated at all; `warn!` once started.
macro_rules! failed {
    ($starting:expr, $($arg:tt)+) => {
        if $starting {
            tracing::debug!($($arg)+)
        } else {
            tracing::warn!($($arg)+)
        }
    };
}

#[derive(Serialize, PartialEq, Clone, Copy, Debug)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Check {
    Ok,
    Failed,
    Starting,
    Draining,
}

/// The database checks of one evaluation, and when it finished.
#[derive(Clone, Copy)]
struct Evaluated {
    at: Instant,
    database: Check,
    migrations: Check,
}

pub struct Health {
    connect: PgConnectOptions,
    /// Its own connection, outside any pool, so a full pool can't fail the check.
    conn: Mutex<Option<PgConnection>>,
    /// Held while evaluating, so concurrent callers share one evaluation.
    cached: Mutex<Option<Evaluated>>,
    started: AtomicBool,
    draining: AtomicBool,
    listener: OnceLock<Arc<ListenerState>>,
    #[cfg(test)]
    evaluations: std::sync::atomic::AtomicUsize,
}

impl std::fmt::Debug for Health {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Health")
            .field("started", &self.started)
            .field("draining", &self.draining)
            .finish_non_exhaustive()
    }
}

impl Health {
    /// Connects lazily, on the first readiness check.
    pub fn new(connect: PgConnectOptions) -> Arc<Health> {
        Arc::new(Health {
            connect,
            conn: Mutex::new(None),
            cached: Mutex::new(None),
            started: AtomicBool::new(false),
            draining: AtomicBool::new(false),
            listener: OnceLock::new(),
            #[cfg(test)]
            evaluations: std::sync::atomic::AtomicUsize::new(0),
        })
    }

    /// Startup is done: migrations ran and the server is about to take traffic.
    pub fn finish_starting(&self) {
        self.started.store(true, Ordering::Relaxed);
    }

    /// The server is shutting down; readiness fails from now on.
    pub fn drain(&self) {
        self.draining.store(true, Ordering::Relaxed);
    }

    /// The schema listener whose subscription `schemas` reports. The first one wins.
    pub(crate) fn watch_listener(&self, l: Arc<ListenerState>) {
        let _ = self.listener.set(l);
    }

    pub(crate) async fn readiness(&self) -> BTreeMap<&'static str, Check> {
        let Evaluated {
            database,
            migrations,
            ..
        } = self.evaluated().await;
        let flag = |on: &AtomicBool, yes, no| if on.load(Ordering::Relaxed) { yes } else { no };
        BTreeMap::from([
            ("database", database),
            ("migrations", migrations),
            ("schemas", self.schemas()),
            ("starting", flag(&self.started, Check::Ok, Check::Starting)),
            ("draining", flag(&self.draining, Check::Draining, Check::Ok)),
        ])
    }

    async fn evaluated(&self) -> Evaluated {
        let mut cached = self.cached.lock().await;
        if let Some(fresh) = cached.filter(|c| c.at.elapsed() < CACHE_FOR) {
            return fresh;
        }
        #[cfg(test)]
        self.evaluations.fetch_add(1, Ordering::Relaxed);
        let mut conn = self.conn.lock().await;
        let starting = !self.started.load(Ordering::Relaxed);
        let database = self.database(&mut conn, starting).await;
        let migrations = if database == Check::Ok {
            migrations(&mut conn, starting).await
        } else {
            // Unreachable: `database` carries the failure, and the last verdict stands.
            cached.map_or(Check::Ok, |c| c.migrations)
        };
        let fresh = Evaluated {
            at: Instant::now(),
            database,
            migrations,
        };
        *cached = Some(fresh);
        fresh
    }

    /// `SELECT 1` on the held connection; on any error, reopens it and tries once more,
    /// all within `DATABASE_BOUND`.
    async fn database(&self, conn: &mut Option<PgConnection>, starting: bool) -> Check {
        let attempts = async {
            if self.attempt(conn).await.is_ok() {
                return Ok(());
            }
            *conn = None;
            self.attempt(conn).await
        };
        let result = match timeout(DATABASE_BOUND, attempts).await {
            Ok(result) => result,
            Err(elapsed) => Err(elapsed.into()),
        };
        match result {
            Ok(()) => Check::Ok,
            Err(error) => {
                *conn = None;
                failed!(starting, %error, "readiness: the database check failed");
                Check::Failed
            }
        }
    }

    async fn attempt(&self, conn: &mut Option<PgConnection>) -> Result<(), BoxError> {
        let c = match conn {
            Some(c) => c,
            None => conn.insert(within(PgConnection::connect_with(&self.connect)).await?),
        };
        within(select_1(c)).await
    }

    fn schemas(&self) -> Check {
        let Some(l) = self.listener.get() else {
            return Check::Failed;
        };
        match *l.down_since.lock().unwrap_or_else(|e| e.into_inner()) {
            Some(since) if since.elapsed() >= LISTENER_GRACE => Check::Failed,
            _ => Check::Ok,
        }
    }
}

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// `f` under `QUERY_TIMEOUT`.
async fn within<T>(f: impl Future<Output = Result<T, sqlx::Error>>) -> Result<T, BoxError> {
    Ok(timeout(QUERY_TIMEOUT, f).await??)
}

async fn select_1(c: impl PgExecutor<'_>) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT 1").execute(c).await.map(drop)
}

/// Every migration this binary needs has run, and none failed. A database ahead of the
/// binary passes: in a rolling upgrade the first new server migrates, and the old ones
/// must keep serving, which they can because migrations are online (expand, then
/// contract) by rule. Drops the connection when the query fails, so the next check
/// starts on a fresh one.
async fn migrations(conn: &mut Option<PgConnection>, starting: bool) -> Check {
    let Some(c) = conn.as_mut() else {
        return Check::Failed;
    };
    let needed = tachyon_db::MIGRATOR.iter().map(|m| m.version).max();
    let row = sqlx::query_as::<_, (Option<i64>, Option<bool>)>(
        "SELECT max(version) FILTER (WHERE success), bool_or(NOT success) \
         FROM _sqlx_migrations",
    )
    .fetch_one(c);
    match within(row).await {
        Ok((applied, failed)) if applied >= needed && failed != Some(true) => Check::Ok,
        Ok((applied, failed)) => {
            failed!(
                starting,
                ?applied,
                ?failed,
                ?needed,
                "readiness: the migrations check failed: a migration failed, or the database is behind this binary"
            );
            Check::Failed
        }
        Err(error) => {
            *conn = None;
            failed!(starting, %error, "readiness: the migrations check failed");
            Check::Failed
        }
    }
}

/// `/healthz` and `/readyz`. `GET` routes answer `HEAD` too.
pub fn router(h: Arc<Health>) -> Router {
    Router::new()
        .route("/healthz", get(|| async { Json(json!({"status": "ok"})) }))
        .route("/readyz", get(ready))
        .method_not_allowed_fallback(|| async { crate::ApiError::MethodNotAllowed })
        .with_state(h)
}

async fn ready(State(h): State<Arc<Health>>) -> Response {
    let checks = h.readiness().await;
    if checks.values().all(|c| *c == Check::Ok) {
        return Json(json!({"status": "ready"})).into_response();
    }
    let body = json!({
        "type": "about:blank",
        "title": "Not ready",
        "status": 503,
        "checks": checks,
    });
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [
            (header::CONTENT_TYPE, "application/problem+json"),
            (header::RETRY_AFTER, "5"),
        ],
        body.to_string(),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::body::Bytes;
    use axum::http::{HeaderMap, Request};
    use http_body_util::BodyExt;
    use sqlx::PgPool;
    use tower::ServiceExt;

    fn connected() -> Arc<ListenerState> {
        Arc::new(ListenerState {
            down_since: std::sync::Mutex::new(None),
        })
    }

    fn health(pool: &PgPool) -> Arc<Health> {
        let h = Health::new((*pool.connect_options()).clone());
        h.watch_listener(connected());
        h.finish_starting();
        h
    }

    fn all_ok() -> BTreeMap<&'static str, Check> {
        ["database", "migrations", "schemas", "starting", "draining"]
            .into_iter()
            .map(|k| (k, Check::Ok))
            .collect()
    }

    async fn expire(h: &Health) {
        *h.cached.lock().await = None;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn all_checks_pass_once_started(pool: PgPool) {
        let h = Health::new((*pool.connect_options()).clone());
        let schemas = Arc::new(crate::schemas::Schemas::load(&pool).await.unwrap());
        let listener = crate::schemas::spawn_listener(pool.clone(), schemas);
        h.watch_listener(listener.clone());
        // Subscribed for real, not passing on the startup grace.
        for _ in 0..100 {
            if listener.down_since.lock().unwrap().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            listener.down_since.lock().unwrap().is_none(),
            "the listener never subscribed"
        );
        assert_eq!(h.readiness().await["starting"], Check::Starting);
        expire(&h).await;
        h.finish_starting();
        assert_eq!(h.readiness().await, all_ok());
        pool.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_closed_health_connection_is_reopened_once(pool: PgPool) {
        let h = health(&pool);
        assert_eq!(h.readiness().await["database"], Check::Ok);
        let pid = async |h: &Health| -> i32 {
            let mut conn = h.conn.lock().await;
            sqlx::query_scalar("SELECT pg_backend_pid()")
                .fetch_one(conn.as_mut().unwrap())
                .await
                .unwrap()
        };
        let before = pid(&h).await;
        sqlx::query("SELECT pg_terminate_backend($1)")
            .bind(before)
            .execute(&pool)
            .await
            .unwrap();
        let mut alive = true;
        for _ in 0..100 {
            alive =
                sqlx::query_scalar("SELECT EXISTS (SELECT FROM pg_stat_activity WHERE pid = $1)")
                    .bind(before)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            if !alive {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!alive, "the old backend never went away");
        expire(&h).await;
        assert_eq!(h.readiness().await, all_ok());
        assert_ne!(pid(&h).await, before, "the old connection was kept");
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_dead_database_fails_only_database(pool: PgPool) {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        let h = Health::new(
            (*pool.connect_options())
                .clone()
                .host("127.0.0.1")
                .port(port),
        );
        h.watch_listener(connected());
        h.finish_starting();
        let mut want = all_ok();
        want.insert("database", Check::Failed);
        assert_eq!(h.readiness().await, want);
    }

    async fn newest(pool: &PgPool) -> i64 {
        sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn add_migration(pool: &PgPool, version: i64, success: bool) {
        sqlx::query(
            "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time) \
             VALUES ($1, 'test', $2, '\\x00', 0)",
        )
        .bind(version)
        .bind(success)
        .execute(pool)
        .await
        .unwrap();
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_newer_migration_row_keeps_an_old_server_ready(pool: PgPool) {
        let h = health(&pool);
        add_migration(&pool, newest(&pool).await + 1, true).await;
        assert_eq!(h.readiness().await["migrations"], Check::Ok);
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_database_behind_the_binary_fails_migrations(pool: PgPool) {
        let h = health(&pool);
        assert_eq!(h.readiness().await["migrations"], Check::Ok);
        sqlx::query("DELETE FROM _sqlx_migrations WHERE version = $1")
            .bind(newest(&pool).await)
            .execute(&pool)
            .await
            .unwrap();
        expire(&h).await;
        assert_eq!(h.readiness().await["migrations"], Check::Failed);
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_failed_migration_row_fails_migrations(pool: PgPool) {
        let h = health(&pool);
        add_migration(&pool, 1, false).await;
        assert_eq!(h.readiness().await["migrations"], Check::Failed);
    }

    #[tokio::test]
    async fn a_hung_database_fails_within_the_bound() {
        // Accepts connections (the kernel completes them) and never answers.
        let hung = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = hung.local_addr().unwrap().port();
        let h = Health::new(PgConnectOptions::new().host("127.0.0.1").port(port));
        h.watch_listener(connected());
        h.finish_starting();
        tokio::time::pause();
        let start = Instant::now();
        let checks = h.readiness().await;
        // Each attempt's connect times out at 1 s; nothing runs past the 2 s bound.
        let took = start.elapsed();
        assert!(
            took < DATABASE_BOUND + Duration::from_millis(100),
            "{took:?}"
        );
        assert_eq!(checks["database"], Check::Failed);
        assert!(h.conn.lock().await.is_none());
        drop(hung);
    }

    #[tokio::test]
    async fn a_listener_down_under_ten_seconds_still_passes() {
        tokio::time::pause();
        let h = Health::new(PgConnectOptions::new());
        let l = connected();
        *l.down_since.lock().unwrap() = Some(Instant::now() - Duration::from_secs(9));
        h.watch_listener(l);
        assert_eq!(h.schemas(), Check::Ok);
        tokio::time::advance(Duration::from_secs(2)).await;
        assert_eq!(h.schemas(), Check::Failed);
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn drain_turns_draining_at_once(pool: PgPool) {
        let h = health(&pool);
        assert_eq!(h.readiness().await["draining"], Check::Ok);
        h.drain();
        // Within the cached second: draining isn't cached.
        assert_eq!(h.readiness().await["draining"], Check::Draining);
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn results_are_cached_for_a_second(pool: PgPool) {
        let h = health(&pool);
        let calls = (0..50).map(|_| h.readiness());
        let all = futures_util::future::join_all(calls).await;
        assert!(all.iter().all(|r| *r == all_ok()));
        assert_eq!(h.evaluations.load(Ordering::Relaxed), 1);
        tokio::time::pause();
        h.readiness().await;
        assert_eq!(h.evaluations.load(Ordering::Relaxed), 1);
        tokio::time::advance(CACHE_FOR).await;
        // Real time again for the database round trip, so its timeout can't jump ahead.
        tokio::time::resume();
        assert_eq!(h.readiness().await, all_ok());
        assert_eq!(h.evaluations.load(Ordering::Relaxed), 2);
    }

    async fn call(h: &Arc<Health>, method: &str, uri: &str) -> (StatusCode, HeaderMap, Bytes) {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .body(Body::empty())
            .unwrap();
        let res = router(h.clone()).oneshot(req).await.unwrap();
        let (parts, body) = res.into_parts();
        (
            parts.status,
            parts.headers,
            body.collect().await.unwrap().to_bytes(),
        )
    }

    fn json_of(body: &Bytes) -> serde_json::Value {
        serde_json::from_slice(body).unwrap()
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn readyz_says_why_from_fixed_names_only(pool: PgPool) {
        let h = health(&pool);
        let (status, _, body) = call(&h, "GET", "/healthz").await;
        assert_eq!(
            (status, json_of(&body)),
            (StatusCode::OK, json!({"status": "ok"}))
        );
        let (status, headers, body) = call(&h, "GET", "/readyz").await;
        assert_eq!(
            (status, json_of(&body)),
            (StatusCode::OK, json!({"status": "ready"}))
        );
        assert!(headers.get(header::RETRY_AFTER).is_none());
        for uri in ["/healthz", "/readyz"] {
            let (status, _, body) = call(&h, "HEAD", uri).await;
            assert_eq!(
                (status, body.is_empty()),
                (StatusCode::OK, true),
                "HEAD {uri}"
            );
        }

        h.drain();
        let (status, headers, body) = call(&h, "GET", "/readyz").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(headers[header::CONTENT_TYPE], "application/problem+json");
        assert_eq!(headers[header::RETRY_AFTER], "5");
        assert_eq!(
            json_of(&body),
            json!({"type": "about:blank", "title": "Not ready", "status": 503, "checks": {
                "database": "ok", "migrations": "ok", "schemas": "ok",
                "starting": "ok", "draining": "draining",
            }})
        );
        let (status, _, body) = call(&h, "HEAD", "/readyz").await;
        assert_eq!(
            (status, body.is_empty()),
            (StatusCode::SERVICE_UNAVAILABLE, true)
        );
    }
}
