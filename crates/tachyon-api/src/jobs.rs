//! Workers that run queued jobs, such as scheduled publishes.
//!
//! A short handler that changes the database calls `jobs::complete_in` before its work, in
//! one transaction, rolling back when `complete_in` returns false: another worker took the
//! job over, and its run is the one that counts. Rows the work locks are locked first, in
//! the order every write takes them (a document before its jobs), so a write waiting on
//! the document can't deadlock with the job's row. It must never call
//! `jobs::heartbeat`, which would wait forever on the row `complete_in` locked.
//! A long handler calls `jobs::heartbeat` at least every third of `LEASE`, stops when that
//! returns false, and calls `jobs::complete_in` only at the end. `keep_leased` does the
//! heartbeats, on a connection of its own; drop what it returns before `complete_in`.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tachyon_db::jobs::{self, Job, Retention};
use uuid::Uuid;

use crate::AppState;
use crate::error::ApiError;

/// How long a claimed job is a worker's before another may take it over.
pub(crate) const LEASE: Duration = Duration::from_secs(60);
/// How long an idle worker waits before looking for due jobs again.
const POLL: Duration = Duration::from_secs(1);

/// How many workers this server runs. The default runs none; the server binary asks for
/// two.
#[derive(Debug, Clone, Default)]
pub struct JobsConfig {
    /// 0 runs none, leaving the jobs to other servers.
    pub workers: usize,
    /// Where the workers note what they're running. Keep a clone to read it.
    pub running: RunningJobs,
    /// How long finished jobs are kept before a worker sweeps them away.
    pub keep: Retention,
}

/// The jobs some workers are in the middle of, such as to name the ones a shutdown cut
/// off. Clones share one set. Each run is noted by its job and attempt, so a run that
/// ends after this server took its job over doesn't hide the run that took it.
#[derive(Debug, Clone, Default)]
pub struct RunningJobs(Arc<Mutex<BTreeSet<(Uuid, i32)>>>);

impl RunningJobs {
    pub fn ids(&self) -> Vec<Uuid> {
        let mut ids: Vec<Uuid> = self.lock().iter().map(|(id, _)| *id).collect();
        ids.dedup();
        ids
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeSet<(Uuid, i32)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes `job`'s run until the returned guard drops.
    fn start(&self, job: &Job) -> impl Drop + Send + 'static {
        struct Started(RunningJobs, (Uuid, i32));
        impl Drop for Started {
            fn drop(&mut self) {
                self.0.lock().remove(&self.1);
            }
        }
        let run = (job.id, job.attempts);
        self.lock().insert(run);
        Started(self.clone(), run)
    }
}

/// What a failed run is recorded as in `jobs.error_code`, from a closed list: the one
/// thing about a failure anyone may be shown, as `last_error` is free text for operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Code {
    DocumentDeleted,
    NotScheduledByAnyone,
    SchedulerRemoved,
    Refused,
    Invalid,
    SchemaChanged,
    DeferredTooOften,
    /// Written by `jobs::claim` in SQL, never built here; a test holds the two names alike.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "`jobs::claim` writes it in SQL")
    )]
    LeaseLost,
    Panicked,
    Fault,
    UnknownKind,
    Storage,
    /// Held off by other work for now, such as a write holding the file.
    Busy,
}

impl Code {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::DocumentDeleted => "document_deleted",
            Self::NotScheduledByAnyone => "not_scheduled_by_anyone",
            Self::SchedulerRemoved => "scheduler_removed",
            Self::Refused => "refused",
            Self::Invalid => "invalid",
            Self::SchemaChanged => "schema_changed",
            Self::DeferredTooOften => "deferred_too_often",
            Self::LeaseLost => "lease_lost",
            Self::Panicked => "panicked",
            Self::Fault => "fault",
            Self::UnknownKind => "unknown_kind",
            Self::Storage => "storage",
            Self::Busy => "busy",
        }
    }

    /// The code of a run the route's answer `e` ended: what was asked for doesn't pass
    /// (`Invalid`), whoever asked may not have it (`Refused`), or a fault of ours.
    pub(crate) fn of(e: &ApiError) -> Self {
        match e {
            ApiError::Coded { inner: e, .. } | ApiError::InBatch { error: e, .. } => Self::of(e),
            ApiError::SchemaChanged(_) => Self::SchemaChanged,
            ApiError::Busy { .. } | ApiError::TooManyRequests { .. } => Self::Busy,
            ApiError::Conflict(d) if d == crate::error::TRY_AGAIN => Self::Fault,
            ApiError::MethodNotAllowed
            | ApiError::BadRequest(_)
            | ApiError::BodyTooLarge(_)
            | ApiError::UnsupportedMediaType(_)
            | ApiError::RangeNotSatisfiable(_)
            | ApiError::Validation(_)
            | ApiError::Unique(_)
            | ApiError::NeedsConfirmation { .. }
            | ApiError::OutsideFields { .. } => Self::Invalid,
            ApiError::NotFound
            | ApiError::Unauthorized(_)
            | ApiError::Forbidden(_)
            | ApiError::CrossSite
            | ApiError::Conflict(_)
            | ApiError::Lock { .. }
            | ApiError::Held(_)
            | ApiError::HeldIn(_)
            | ApiError::Stale
            | ApiError::Unchanged => Self::Refused,
            ApiError::Timeout | ApiError::Unavailable(_) | ApiError::Internal(_) => Self::Fault,
        }
    }
}

/// Why a run failed, with its code. A `Retry` runs again later, until the job is out of
/// attempts. Build one with `JobError::retry` and the rest, which take the code first.
#[derive(Debug)]
pub(crate) enum JobError {
    Retry {
        code: Code,
        error: String,
    },
    Permanent {
        code: Code,
        error: String,
    },
    /// Permanent, with the answer to keep for whoever waits on the job.
    Failed {
        code: Code,
        error: String,
        result: Value,
    },
    /// Held off by other work, such as a schema change or a user's write: run again soon
    /// without spending an attempt, `MAX_DEFERRALS` times at most, then as a `Retry`.
    Defer {
        code: Code,
        error: String,
    },
    /// Waiting for something of unknown length, such as an import its turn: run again
    /// after `after`, the attempt given back, the deferral count untouched, as often as it
    /// takes (`jobs::postpone`).
    Postpone {
        after: Duration,
    },
}

impl JobError {
    pub(crate) fn retry(code: Code, error: impl Into<String>) -> Self {
        Self::Retry {
            code,
            error: error.into(),
        }
    }

    pub(crate) fn permanent(code: Code, error: impl Into<String>) -> Self {
        Self::Permanent {
            code,
            error: error.into(),
        }
    }

    pub(crate) fn failed(code: Code, error: impl Into<String>, result: Value) -> Self {
        Self::Failed {
            code,
            error: error.into(),
            result,
        }
    }

    pub(crate) fn defer(code: Code, error: impl Into<String>) -> Self {
        Self::Defer {
            code,
            error: error.into(),
        }
    }
}

/// `e` with its errors capped, as logged and kept: as long as the answer, at most.
pub(crate) fn capped(e: ApiError) -> ApiError {
    match e {
        ApiError::Validation(errors) => ApiError::Validation(crate::error::capped(errors)),
        ApiError::Coded { code, extra, inner } => ApiError::Coded {
            code,
            extra,
            inner: Box::new(capped(*inner)),
        },
        e => e,
    }
}

/// What a failed job keeps as its result: the status and problem the route would have
/// answered with `e`, without a request ID, there being no request.
pub(crate) fn failed_answer(e: ApiError) -> Value {
    let (status, mut problem) = e.problem();
    if let Some(p) = problem.as_object_mut() {
        p.remove("requestId");
    }
    json!({ "status": status.as_u16(), "problem": problem })
}

/// A database error is worth another try, as `media_jobs::retry` has it.
impl From<tachyon_db::DbError> for JobError {
    fn from(e: tachyon_db::DbError) -> Self {
        Self::retry(Code::Fault, e.to_string())
    }
}

/// How long a deferred job waits before it's run again.
const DEFER: Duration = Duration::from_secs(2);

/// A long handler's lease, kept until this drops (see `keep_leased`).
pub(crate) struct Leased {
    beating: tokio::task::JoinHandle<()>,
    lost: Arc<AtomicBool>,
}

impl Leased {
    /// A heartbeat found the lease gone: another worker took the job over, or it was
    /// cancelled. The handler should stop, as its run can no longer complete.
    pub(crate) fn lost(&self) -> bool {
        self.lost.load(Ordering::Relaxed)
    }
}

impl Drop for Leased {
    fn drop(&mut self) {
        self.beating.abort();
    }
}

/// Keeps `job`'s lease for a long handler: a heartbeat now, then every third of `lease`
/// until the returned guard drops or one finds the lease gone. All of them run on one
/// connection taken first, so a busy pool can't starve them past the lease. Without a
/// connection to spare it's a `Retry`, before any work.
pub(crate) async fn keep_leased(
    state: &AppState,
    job: &Job,
    lease: Duration,
) -> Result<Leased, JobError> {
    let mut conn = state.pool.acquire().await.map_err(|e| {
        JobError::retry(
            Code::Fault,
            format!("no connection to keep the job's lease on: {e}"),
        )
    })?;
    let lost = Arc::new(AtomicBool::new(false));
    // The first one here, so a run that already lost the job stops before its work.
    match jobs::heartbeat(&mut *conn, job, lease).await {
        Ok(held) => lost.store(!held, Ordering::Relaxed),
        Err(e) => return Err(e.into()),
    }
    let (flag, job, state) = (lost.clone(), job.clone(), state.clone());
    let beating = tokio::spawn(async move {
        let every = lease / 3;
        let mut beats = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        beats.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        while !flag.load(Ordering::Relaxed) {
            beats.tick().await;
            match jobs::heartbeat(&mut *conn, &job, lease).await {
                Ok(held) => flag.store(!held, Ordering::Relaxed),
                // The next one may get through before the lease runs out, on a fresh
                // connection if this one has died.
                Err(error) => {
                    tracing::warn!(job = %job.id, %error, "couldn't extend a job's lease");
                    if let Ok(fresh) = state.pool.acquire().await {
                        conn.close_on_drop();
                        conn = fresh;
                    }
                }
            }
        }
    });
    Ok(Leased { beating, lost })
}

/// Starts `config.workers` workers, each its own task, until the pool closes.
pub fn spawn_workers(state: AppState, config: &JobsConfig) {
    for _ in 0..config.workers {
        tokio::spawn(work(state.clone(), config.running.clone(), config.keep));
    }
}

async fn work(state: AppState, running: RunningJobs, keep: Retention) {
    let pool = &state.pool;
    while !pool.is_closed() {
        match jobs::claim(pool, LEASE, &keep).await {
            Ok(Some(job)) => run(&state, &running, job).await,
            Ok(None) => idle(&state).await,
            Err(error) => {
                if pool.is_closed() {
                    break;
                }
                tracing::warn!(%error, "couldn't claim a job");
                idle(&state).await;
            }
        }
    }
}

async fn idle(state: &AppState) {
    tokio::select! {
        () = tokio::time::sleep(POLL) => {}
        () = state.pool.close_event() => {}
    }
}

/// Runs `job` in a task of its own, so a handler that panics fails its run, not the worker.
/// The task holds the note in `running`: dropping this future leaves the handler running,
/// and it stays listed until it ends.
pub(crate) async fn run(state: &AppState, running: &RunningJobs, job: Job) {
    let started = running.start(&job);
    let outcome = {
        let (state, job) = (state.clone(), job.clone());
        tokio::spawn(async move {
            let _running = started;
            dispatch(&state, &job).await
        })
        .await
    };
    let (code, error, retry, result) = match outcome {
        Ok(Ok(())) => return,
        Ok(Err(JobError::Defer { code, error })) => {
            match jobs::defer(&state.pool, &job, DEFER, &error, code.as_str()).await {
                Ok(true) => return,
                // Deferred too often: it spends an attempt now.
                Ok(false) => (Code::DeferredTooOften, error, true, None),
                Err(e) => {
                    tracing::warn!(job = %job.id, error = %e, "couldn't defer a job");
                    (code, error, true, None)
                }
            }
        }
        Ok(Err(JobError::Postpone { after })) => {
            if let Err(e) = jobs::postpone(&state.pool, &job, after).await {
                // Its lease runs out, and the job is claimed again.
                tracing::warn!(job = %job.id, error = %e, "couldn't postpone a job");
            }
            return;
        }
        Ok(Err(JobError::Retry { code, error })) => (code, error, true, None),
        Ok(Err(JobError::Permanent { code, error })) => (code, error, false, None),
        Ok(Err(JobError::Failed {
            code,
            error,
            result,
        })) => (code, error, false, Some(result)),
        Err(_) => (
            Code::Panicked,
            "the job's handler panicked".to_owned(),
            true,
            None,
        ),
    };
    let code = code.as_str();
    tracing::warn!(job = %job.id, kind = %job.kind, attempt = job.attempts, code, %error, retry, "job failed");
    if let Err(e) = jobs::fail_with(&state.pool, &job, &error, code, retry, result.as_ref()).await {
        // Its lease runs out, and the job is claimed again.
        tracing::warn!(job = %job.id, error = %e, "couldn't record a job's failure");
    }
}

async fn dispatch(state: &AppState, job: &Job) -> Result<(), JobError> {
    match job.kind.as_str() {
        "publish" | "unpublish" => crate::schedule::run(state, job).await,
        crate::collections::SCHEMA_CHANGE
        | crate::collections::SCHEMA_PREVIEW
        | crate::collections::SCHEMA_CREATE
        | crate::collections::SCHEMA_DELETE => crate::collections::run_job(state, job).await,
        tachyon_db::files::CLEANUP => crate::media_jobs::run_cleanup(state, job).await,
        crate::media_jobs::CLEANUP_SWEEP => crate::media_jobs::run_cleanup_sweep(state, job).await,
        crate::media_jobs::IMAGE_SIZES => crate::media_jobs::run_sizes(state, job).await,
        tachyon_db::files::REGENERATE => crate::media_jobs::run_regenerate(state, job).await,
        crate::media_jobs::FILE_ATTRIBUTES => crate::media_jobs::run_attributes(state, job).await,
        crate::media_jobs::HASH_FILES => crate::media_jobs::run_hashes(state, job).await,
        crate::import::KIND => crate::import::run(state, job).await,
        crate::export::KIND => crate::export::run(state, job).await,
        #[cfg(test)]
        "test-panic" => panic!("a handler panicked"),
        #[cfg(test)]
        "test-hang" => std::future::pending().await,
        #[cfg(test)]
        "test-defer" => Err(JobError::defer(Code::Busy, "held off")),
        #[cfg(test)]
        "test-postpone" => Err(JobError::Postpone {
            after: Duration::from_secs(30),
        }),
        _ => Err(JobError::permanent(Code::UnknownKind, "unknown job kind")),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use sqlx::PgPool;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
    use tachyon_db::jobs::NewJob;
    use time::OffsetDateTime;

    use super::*;
    use crate::Options;

    async fn add(pool: &PgPool, kind: &str, run_at: OffsetDateTime) -> Uuid {
        let job = NewJob {
            kind,
            document_id: None,
            collection_id: None,
            payload: json!({}),
            run_at,
            dedupe_key: None,
            created_by: None,
            key_id: None,
            max_attempts: None,
        };
        jobs::enqueue(&mut pool.acquire().await.unwrap(), &job)
            .await
            .unwrap()
    }

    /// The database's time, by which a job is due: the host's clock can be ahead of it.
    async fn db_now(pool: &PgPool) -> OffsetDateTime {
        sqlx::query_scalar("SELECT now()")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    async fn state(pool: &PgPool, id: Uuid) -> (String, i32, Option<String>) {
        sqlx::query_as("SELECT state, attempts, last_error FROM jobs WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    fn app_state(pool: &PgPool, schemas: crate::schemas::Schemas) -> AppState {
        AppState {
            limits: Default::default(),
            pool: pool.clone(),
            schemas: std::sync::Arc::new(schemas),
            auth: std::sync::Arc::new(crate::auth::AuthState::new(Default::default()).unwrap()),
            inline_rows: crate::collections::INLINE_ROWS,
            media: Default::default(),
            live_preview: Default::default(),
            fetch: tachyon_media::fetch::SafeFetch::new(std::time::Duration::from_secs(1)).unwrap(),
            allow_id_on_create: false,
            trash_empty_after_days: 0,
            import: Default::default(),
            imports: Default::default(),
            export: Default::default(),
            streams: crate::export::Streams::new(1),
            admin: crate::admin::AdminState::unbuilt(),
        }
    }

    /// A job of `kind` with one attempt, claimed and run to its end on this task.
    async fn run_last_attempt(pool: &PgPool, kind: &str) -> Uuid {
        let id = add(pool, kind, db_now(pool).await).await;
        sqlx::query("UPDATE jobs SET max_attempts = 1 WHERE id = $1")
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
        let state = app_state(pool, crate::schemas::Schemas::load(pool).await.unwrap());
        let job = jobs::claim(pool, LEASE, &Retention::default())
            .await
            .unwrap()
            .unwrap();
        run(&state, &RunningJobs::default(), job).await;
        id
    }

    async fn coded(pool: &PgPool, id: Uuid) -> (String, i32, Option<String>) {
        sqlx::query_as("SELECT state, attempts, error_code FROM jobs WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_panicking_job_fails_with_panicked(pool: PgPool) {
        let id = run_last_attempt(&pool, "test-panic").await;
        assert_eq!(
            coded(&pool, id).await,
            ("failed".to_owned(), 1, Some("panicked".to_owned()))
        );
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn an_unknown_kind_fails_with_unknown_kind(pool: PgPool) {
        let id = run_last_attempt(&pool, "nothing-handles-this").await;
        assert_eq!(
            coded(&pool, id).await,
            ("failed".to_owned(), 1, Some("unknown_kind".to_owned()))
        );
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_lost_lease_is_recorded_as_lease_lost(pool: PgPool) {
        let id = add(&pool, "test", db_now(&pool).await).await;
        sqlx::query("UPDATE jobs SET max_attempts = 2 WHERE id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        jobs::claim(&pool, Duration::ZERO, &Retention::default())
            .await
            .unwrap()
            .unwrap();
        let taken = jobs::claim(&pool, Duration::ZERO, &Retention::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!((taken.id, taken.attempts), (id, 2));
        assert_eq!(
            coded(&pool, id).await,
            (
                "running".to_owned(),
                2,
                Some(Code::LeaseLost.as_str().to_owned())
            ),
            "taken over"
        );
        sqlx::query("UPDATE jobs SET error_code = NULL WHERE id = $1")
            .bind(id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            jobs::claim(&pool, LEASE, &Retention::default())
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            coded(&pool, id).await,
            ("failed".to_owned(), 2, Some("lease_lost".to_owned())),
            "lost on its last attempt"
        );
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_postponed_run_waits_without_spending_anything(pool: PgPool) {
        let id = add(&pool, "test-postpone", db_now(&pool).await).await;
        let state = app_state(&pool, crate::schemas::Schemas::load(&pool).await.unwrap());
        for _ in 0..(jobs::MAX_DEFERRALS + 2) {
            sqlx::query("UPDATE jobs SET run_at = now() WHERE id = $1")
                .bind(id)
                .execute(&pool)
                .await
                .unwrap();
            let job = jobs::claim(&pool, LEASE, &Retention::default())
                .await
                .unwrap()
                .unwrap();
            run(&state, &RunningJobs::default(), job).await;
        }
        let (state, attempts, later): (String, i32, bool) = sqlx::query_as(
            "SELECT state, attempts, run_at > now() + interval '20 seconds' FROM jobs WHERE id = $1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            (state.as_str(), attempts, later),
            ("queued", 0, true),
            "postponed past the deferral limit, every attempt given back"
        );
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn deferring_too_often_fails_with_its_code(pool: PgPool) {
        let id = add(&pool, "test-defer", db_now(&pool).await).await;
        let state = app_state(&pool, crate::schemas::Schemas::load(&pool).await.unwrap());
        let job = jobs::claim(&pool, LEASE, &Retention::default())
            .await
            .unwrap()
            .unwrap();
        run(&state, &RunningJobs::default(), job).await;
        assert_eq!(
            coded(&pool, id).await,
            ("queued".to_owned(), 0, Some("busy".to_owned())),
            "deferred with the handler's code, spending nothing"
        );
        sqlx::query(
            "UPDATE jobs SET max_attempts = 1, run_at = now(),
                 payload = jsonb_build_object('deferred', $2::int)
             WHERE id = $1",
        )
        .bind(id)
        .bind(jobs::MAX_DEFERRALS)
        .execute(&pool)
        .await
        .unwrap();
        let job = jobs::claim(&pool, LEASE, &Retention::default())
            .await
            .unwrap()
            .unwrap();
        run(&state, &RunningJobs::default(), job).await;
        assert_eq!(
            coded(&pool, id).await,
            (
                "failed".to_owned(),
                1,
                Some("deferred_too_often".to_owned())
            )
        );
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_panicking_handler_is_retried_and_the_worker_goes_on(pool: PgPool) {
        let now = db_now(&pool).await;
        let panics = add(&pool, "test-panic", now - time::Duration::minutes(1)).await;
        let next = add(&pool, "nothing-handles-this", now).await;
        let running = RunningJobs::default();
        let options = Options {
            jobs: JobsConfig {
                workers: 1,
                running: running.clone(),
                ..JobsConfig::default()
            },
            ..Options::default()
        };
        let _app = crate::router_with(pool.clone(), options).await.unwrap();
        for _ in 0..100 {
            if state(&pool, next).await.0 == "failed" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(
            state(&pool, next).await.0,
            "failed",
            "the one worker ran the next job"
        );
        assert_eq!(
            state(&pool, panics).await,
            (
                "queued".to_owned(),
                1,
                Some("the job's handler panicked".to_owned())
            ),
            "queued again for a retry"
        );
        assert!(!running.ids().contains(&panics));
    }

    #[test]
    fn a_run_taken_over_in_this_process_leaves_the_new_one_listed() {
        let running = RunningJobs::default();
        let mut job = Job {
            id: Uuid::now_v7(),
            kind: "test".into(),
            document_id: None,
            collection_id: None,
            payload: json!({}),
            attempts: 1,
            max_attempts: 5,
            created_by: None,
            key_id: None,
            run_at: OffsetDateTime::now_utc(),
        };
        let first = running.start(&job);
        job.attempts = 2;
        let second = running.start(&job);
        assert_eq!(running.ids(), [job.id]);
        drop(first);
        assert_eq!(running.ids(), [job.id], "the takeover is still running");
        drop(second);
        assert!(running.ids().is_empty());
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_long_run_keeps_its_lease_until_it_lets_go(pool: PgPool) {
        let lease = Duration::from_millis(600);
        add(&pool, "test", db_now(&pool).await).await;
        let state = AppState {
            limits: Default::default(),
            pool: pool.clone(),
            schemas: std::sync::Arc::new(crate::schemas::Schemas::load(&pool).await.unwrap()),
            auth: std::sync::Arc::new(crate::auth::AuthState::new(Default::default()).unwrap()),
            inline_rows: crate::collections::INLINE_ROWS,
            media: Default::default(),
            live_preview: Default::default(),
            fetch: tachyon_media::fetch::SafeFetch::new(std::time::Duration::from_secs(1)).unwrap(),
            allow_id_on_create: false,
            trash_empty_after_days: 0,
            import: Default::default(),
            imports: Default::default(),
            export: Default::default(),
            streams: crate::export::Streams::new(1),
            admin: crate::admin::AdminState::unbuilt(),
        };
        let job = jobs::claim(&pool, lease, &Retention::default())
            .await
            .unwrap()
            .unwrap();
        let held = keep_leased(&state, &job, lease).await.unwrap();
        tokio::time::sleep(lease * 3).await;
        assert!(
            jobs::claim(&pool, lease, &Retention::default())
                .await
                .unwrap()
                .is_none(),
            "still leased three leases on"
        );
        drop(held);
        tokio::time::sleep(lease * 2).await;
        let taken = jobs::claim(&pool, lease, &Retention::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (taken.id, taken.attempts),
            (job.id, 2),
            "taken over once let go"
        );
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_lease_is_kept_while_the_pool_is_full(
        opts: PgPoolOptions,
        connect: PgConnectOptions,
    ) {
        let lease = Duration::from_millis(600);
        let pool = opts
            .max_connections(2)
            .acquire_timeout(Duration::from_secs(10))
            .connect_with(connect.clone())
            .await
            .unwrap();
        // Another server's workers, which the full pool doesn't hold up.
        let other = PgPool::connect_with(connect).await.unwrap();
        add(&pool, "test", db_now(&pool).await).await;
        let state = AppState {
            limits: Default::default(),
            pool: pool.clone(),
            schemas: std::sync::Arc::new(crate::schemas::Schemas::load(&pool).await.unwrap()),
            auth: std::sync::Arc::new(crate::auth::AuthState::new(Default::default()).unwrap()),
            inline_rows: crate::collections::INLINE_ROWS,
            media: Default::default(),
            live_preview: Default::default(),
            fetch: tachyon_media::fetch::SafeFetch::new(std::time::Duration::from_secs(1)).unwrap(),
            allow_id_on_create: false,
            trash_empty_after_days: 0,
            import: Default::default(),
            imports: Default::default(),
            export: Default::default(),
            streams: crate::export::Streams::new(1),
            admin: crate::admin::AdminState::unbuilt(),
        };
        let job = jobs::claim(&pool, lease, &Retention::default())
            .await
            .unwrap()
            .unwrap();
        let _held = keep_leased(&state, &job, lease).await.unwrap();
        // Takes the free slot however long a new connection takes to open, then checks
        // the pool's own count: a short acquire timeout fails when connecting is slow.
        let _busy = pool.acquire().await.unwrap();
        assert_eq!(
            (pool.size(), pool.num_idle()),
            (2, 0),
            "the heartbeats hold the other connection"
        );
        tokio::time::sleep(lease * 3).await;
        assert!(
            jobs::claim(&other, lease, &Retention::default())
                .await
                .unwrap()
                .is_none(),
            "still leased with the pool full"
        );
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_lease_is_kept_when_its_connection_dies(
        opts: PgPoolOptions,
        connect: PgConnectOptions,
    ) {
        let lease = Duration::from_millis(600);
        let pool = opts
            .max_connections(2)
            .connect_with(connect.clone())
            .await
            .unwrap();
        let other = PgPool::connect_with(connect).await.unwrap();
        add(&pool, "test", db_now(&pool).await).await;
        let state = AppState {
            limits: Default::default(),
            pool: pool.clone(),
            schemas: std::sync::Arc::new(crate::schemas::Schemas::load(&pool).await.unwrap()),
            auth: std::sync::Arc::new(crate::auth::AuthState::new(Default::default()).unwrap()),
            inline_rows: crate::collections::INLINE_ROWS,
            media: Default::default(),
            live_preview: Default::default(),
            fetch: tachyon_media::fetch::SafeFetch::new(std::time::Duration::from_secs(1)).unwrap(),
            allow_id_on_create: false,
            trash_empty_after_days: 0,
            import: Default::default(),
            imports: Default::default(),
            export: Default::default(),
            streams: crate::export::Streams::new(1),
            admin: crate::admin::AdminState::unbuilt(),
        };
        let job = jobs::claim(&pool, lease, &Retention::default())
            .await
            .unwrap()
            .unwrap();
        let _held = keep_leased(&state, &job, lease).await.unwrap();
        // Ends every connection but this one, the heartbeats' included, and waits until
        // they're gone: a beat still going out on the old one lands before `until` is read.
        let mut killer = other.acquire().await.unwrap();
        sqlx::query(
            "SELECT pg_terminate_backend(pid, 5000) FROM pg_stat_activity
             WHERE datname = current_database() AND pid <> pg_backend_pid()",
        )
        .execute(&mut *killer)
        .await
        .unwrap();
        drop(killer);
        let leased_until = async || -> OffsetDateTime {
            sqlx::query_scalar("SELECT locked_until FROM jobs WHERE id = $1")
                .bind(job.id)
                .fetch_one(&other)
                .await
                .unwrap()
        };
        let until = leased_until().await;
        // Only a beat on a fresh connection moves it now. Waiting on that, not a set time,
        // keeps how long a connection takes to open under load out of it.
        let mut renewed = false;
        for _ in 0..500 {
            if leased_until().await > until {
                renewed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            renewed,
            "no heartbeat after the heartbeats' connection died"
        );
        // The `renewed` check above is the proof; this only confirms the lease still holds.
        assert!(
            jobs::claim(&other, lease, &Retention::default())
                .await
                .unwrap()
                .is_none(),
            "still leased after the heartbeats' connection died"
        );
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_dropped_run_leaves_its_handler_listed(pool: PgPool) {
        let id = add(&pool, "test-hang", db_now(&pool).await).await;
        let state = AppState {
            limits: Default::default(),
            pool: pool.clone(),
            schemas: std::sync::Arc::new(crate::schemas::Schemas::load(&pool).await.unwrap()),
            auth: std::sync::Arc::new(crate::auth::AuthState::new(Default::default()).unwrap()),
            inline_rows: crate::collections::INLINE_ROWS,
            media: Default::default(),
            live_preview: Default::default(),
            fetch: tachyon_media::fetch::SafeFetch::new(std::time::Duration::from_secs(1)).unwrap(),
            allow_id_on_create: false,
            trash_empty_after_days: 0,
            import: Default::default(),
            imports: Default::default(),
            export: Default::default(),
            streams: crate::export::Streams::new(1),
            admin: crate::admin::AdminState::unbuilt(),
        };
        let job = jobs::claim(&pool, LEASE, &Retention::default())
            .await
            .unwrap()
            .unwrap();
        let running = RunningJobs::default();
        let task = {
            let running = running.clone();
            tokio::spawn(async move { run(&state, &running, job).await })
        };
        for _ in 0..100 {
            if running.ids().contains(&id) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(running.ids(), [id]);
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_eq!(running.ids(), [id], "its handler is still running");
    }
}
