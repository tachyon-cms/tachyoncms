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
/// How long the schema listener may be down before the server stops being ready.
const LISTENER_GRACE: Duration = Duration::from_secs(10);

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
    #[cfg_attr(not(test), expect(dead_code, reason = "the server wires it up next"))]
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
        let database = self.database(&mut conn).await;
        let migrations = match conn.as_mut() {
            Some(c) if database == Check::Ok => migrations(c).await,
            // Unreachable: `database` carries the failure, and the last verdict stands.
            _ => cached.map_or(Check::Ok, |c| c.migrations),
        };
        let fresh = Evaluated {
            at: Instant::now(),
            database,
            migrations,
        };
        *cached = Some(fresh);
        fresh
    }

    /// `SELECT 1` on the held connection; on any error, reopens it and tries once more.
    async fn database(&self, conn: &mut Option<PgConnection>) -> Check {
        for _ in 0..2 {
            if conn.is_none() {
                *conn = timeout(QUERY_TIMEOUT, PgConnection::connect_with(&self.connect))
                    .await
                    .ok()
                    .and_then(Result::ok);
            }
            if let Some(c) = conn.as_mut()
                && matches!(timeout(QUERY_TIMEOUT, select_1(c)).await, Ok(Ok(())))
            {
                return Check::Ok;
            }
            *conn = None;
        }
        Check::Failed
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

async fn select_1(c: impl PgExecutor<'_>) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT 1").execute(c).await.map(drop)
}

/// The database is at exactly this binary's newest migration, and none failed.
async fn migrations(c: &mut PgConnection) -> Check {
    let newest = tachyon_db::MIGRATOR.iter().map(|m| m.version).max();
    let row = sqlx::query_as::<_, (Option<i64>, Option<bool>, Option<i64>)>(
        "SELECT max(version) FILTER (WHERE success), bool_or(NOT success), max(version) \
         FROM _sqlx_migrations",
    )
    .fetch_one(c);
    match timeout(QUERY_TIMEOUT, row).await {
        Ok(Ok((applied, failed, latest)))
            if applied == newest && failed != Some(true) && latest <= newest =>
        {
            Check::Ok
        }
        _ => Check::Failed,
    }
}

/// `/healthz` and `/readyz`. `GET` routes answer `HEAD` too.
pub fn router(h: Arc<Health>) -> Router {
    Router::new()
        .route("/healthz", get(|| async { Json(json!({"status": "ok"})) }))
        .route("/readyz", get(ready))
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
    use axum::http::Request;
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
        h.watch_listener(crate::schemas::spawn_listener(pool.clone(), schemas));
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
        for _ in 0..100 {
            let alive: bool =
                sqlx::query_scalar("SELECT EXISTS (SELECT FROM pg_stat_activity WHERE pid = $1)")
                    .bind(before)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
            if !alive {
                break;
            }
            tokio::task::yield_now().await;
        }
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
    async fn a_newer_migration_row_fails_migrations(pool: PgPool) {
        let h = health(&pool);
        assert_eq!(h.readiness().await["migrations"], Check::Ok);
        add_migration(&pool, newest(&pool).await + 1, true).await;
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

    async fn get_ready(h: Arc<Health>) -> (StatusCode, Option<String>, serde_json::Value) {
        let req = Request::get("/readyz").body(Body::empty()).unwrap();
        let res = router(h).oneshot(req).await.unwrap();
        let status = res.status();
        let retry = res
            .headers()
            .get(header::RETRY_AFTER)
            .map(|v| v.to_str().unwrap().to_owned());
        let body = res.into_body().collect().await.unwrap().to_bytes();
        (status, retry, serde_json::from_slice(&body).unwrap())
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn readyz_says_why_from_fixed_names_only(pool: PgPool) {
        let h = health(&pool);
        assert_eq!(
            get_ready(h.clone()).await,
            (StatusCode::OK, None, json!({"status": "ready"}))
        );
        h.drain();
        let (status, retry, body) = get_ready(h).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(retry.as_deref(), Some("5"));
        assert_eq!(
            body,
            json!({"type": "about:blank", "title": "Not ready", "status": 503, "checks": {
                "database": "ok", "migrations": "ok", "schemas": "ok",
                "starting": "ok", "draining": "draining",
            }})
        );
    }
}
