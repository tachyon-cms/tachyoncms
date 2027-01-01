//! Work to run later, such as a scheduled publish, taken by workers on any server.
//!
//! A worker claims a due job, which leases it until `locked_until` and bumps `attempts`.
//! A lease that runs out lets another worker claim the job again, so every write that ends
//! a run is fenced on the attempt it claimed: the run whose lease was taken over can't
//! complete, fail or extend the job, and its transaction rolls back.
//!
//! A run is one of two shapes, never both:
//! - Short and transactional, all in one transaction: first lock the domain rows the work
//!   will change (a document before its jobs, the order every write takes them), then
//!   `complete_in`, then the work. The job's row lock keeps any other worker off the job
//!   until the transaction ends. It must never `heartbeat`, which runs on another
//!   connection and would wait on that lock forever.
//! - Long: `heartbeat` at least every third of the lease, stopping when it returns false,
//!   and `complete_in` only at the end.
//!
//! Finish times use `clock_timestamp()`, the moment of the write, not the start of the
//! transaction, which for a short run is when its work began.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::Value;
use sqlx::types::Json;
use sqlx::{PgConnection, PgExecutor, PgPool, Postgres, QueryBuilder};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DEFAULT_TENANT, DbError, map_unique, roll_back};

/// How long finished jobs are kept, so their outcome can be looked into, before `claim`
/// sweeps them away (Ruling F-3). A finished job holds no version. A failed one is the only
/// trace of what went wrong, so it stays longer than a done or cancelled one. The binary
/// checks both are 1 to 3650 days; a library caller must pass at least 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retention {
    /// Days a done or cancelled job is kept.
    pub finished_days: i32,
    /// Days a failed job is kept.
    pub failed_days: i32,
}

impl Default for Retention {
    fn default() -> Self {
        Self {
            finished_days: 30,
            failed_days: 90,
        }
    }
}

/// How many runs a job gets unless it says otherwise; the `jobs.max_attempts` column's
/// default too, which a test holds to this.
pub const DEFAULT_ATTEMPTS: i32 = 5;

/// A job to add. `dedupe_key` names what it's for, such as `publish:<document id>`; a new
/// one replaces the pending job of the same key.
pub struct NewJob<'a> {
    pub kind: &'a str,
    pub document_id: Option<Uuid>,
    /// Required with `document_id`: the document's own collection.
    pub collection_id: Option<Uuid>,
    pub payload: Value,
    pub run_at: OffsetDateTime,
    pub dedupe_key: Option<String>,
    pub created_by: Option<Uuid>,
    pub key_id: Option<Uuid>,
    /// How many runs it gets; `None` is `DEFAULT_ATTEMPTS`.
    pub max_attempts: Option<i32>,
}

/// A queued or running job. `attempts` counts this run, once claimed.
#[derive(Debug, Clone)]
pub struct Job {
    pub id: Uuid,
    pub kind: String,
    pub document_id: Option<Uuid>,
    pub collection_id: Option<Uuid>,
    pub payload: Value,
    pub attempts: i32,
    pub max_attempts: i32,
    pub created_by: Option<Uuid>,
    pub key_id: Option<Uuid>,
    pub run_at: OffsetDateTime,
}

/// Adds `job`, first cancelling any pending job with its `dedupe_key`, on `conn` so a
/// caller's transaction takes both or neither. A running job cancelled this way can't
/// complete, since completing is fenced on `running`. When other callers add a job of the
/// same key at the same moment, the last one wins: a caller whose insert clashes tries
/// again, which cancels the one that got in first.
pub async fn enqueue(conn: &mut PgConnection, job: &NewJob<'_>) -> Result<Uuid, DbError> {
    // Each clash means another caller committed in between; this many is far past real use.
    const TRIES: usize = 5;
    let mut tried = 0;
    loop {
        tried += 1;
        // A savepoint (or a transaction, outside one), so a clash leaves the caller's open.
        #[expect(
            clippy::disallowed_methods,
            reason = "a savepoint in the caller's transaction, or one of its own"
        )]
        let mut tx = sqlx::Connection::begin(&mut *conn).await?;
        match enqueue_once(&mut tx, job).await {
            Err(DbError::UniqueViolation(c)) if c == "jobs_one_pending" && tried < TRIES => {
                tx.rollback().await?;
            }
            Ok(id) => {
                tx.commit().await?;
                return Ok(id);
            }
            Err(e) => return Err(roll_back(tx, e).await),
        }
    }
}

async fn enqueue_once(conn: &mut PgConnection, job: &NewJob<'_>) -> Result<Uuid, DbError> {
    if let Some(key) = &job.dedupe_key {
        cancel(conn, key).await?;
    }
    add(conn, job).await
}

/// Adds `job`, leaving any pending job with its `dedupe_key` in place: then it's
/// `DbError::UniqueViolation("jobs_one_pending")`, and `pending_key` names the one there.
pub async fn add(conn: &mut PgConnection, job: &NewJob<'_>) -> Result<Uuid, DbError> {
    let id = Uuid::now_v7();
    sqlx::query!(
        r#"INSERT INTO jobs (id, tenant_id, kind, document_id, collection_id, payload, run_at,
                             state, dedupe_key, created_by, key_id, max_attempts)
           VALUES ($1, $2, $3, $4, $5, $6, $7, 'queued', $8, $9, $10,
                   $11)"#,
        id,
        DEFAULT_TENANT,
        job.kind,
        job.document_id,
        job.collection_id,
        Json(&job.payload) as _,
        job.run_at,
        job.dedupe_key,
        job.created_by,
        job.key_id,
        job.max_attempts.unwrap_or(DEFAULT_ATTEMPTS),
    )
    .execute(&mut *conn)
    .await
    .map_err(map_unique)?;
    Ok(id)
}

/// `add`, unless a job with its `dedupe_key` is pending: then nothing is added, and it's
/// false. In a savepoint (or a transaction, outside one), so that leaves the caller's open.
pub async fn add_once(conn: &mut PgConnection, job: &NewJob<'_>) -> Result<bool, DbError> {
    #[expect(
        clippy::disallowed_methods,
        reason = "a savepoint in the caller's transaction, or one of its own"
    )]
    let mut tx = sqlx::Connection::begin(&mut *conn).await?;
    match add(&mut tx, job).await {
        Ok(_) => {
            tx.commit().await?;
            Ok(true)
        }
        Err(DbError::UniqueViolation(c)) if c == "jobs_one_pending" => {
            tx.rollback().await?;
            Ok(false)
        }
        Err(e) => Err(roll_back(tx, e).await),
    }
}

/// `enqueue` for every one of `jobs` at once: the pending jobs of their dedupe keys
/// cancelled in one statement, then all of them added in one, without a savepoint per job
/// (each would take a subtransaction, and past 64 in one transaction Postgres's cache of
/// them overflows for every snapshot taken meanwhile). A key a concurrent caller adds in
/// between fails the statement, and with it the caller's transaction: only for keys
/// nothing else adds at once, such as those of rows the caller holds locked.
pub async fn enqueue_all(conn: &mut PgConnection, jobs: &[NewJob<'_>]) -> Result<(), DbError> {
    if jobs.is_empty() {
        return Ok(());
    }
    let keys: Vec<String> = jobs.iter().filter_map(|j| j.dedupe_key.clone()).collect();
    sqlx::query!(
        r#"UPDATE jobs SET state = 'cancelled', locked_until = NULL, finished_at = clock_timestamp()
           WHERE tenant_id = $1 AND dedupe_key = ANY($2) AND state IN ('queued', 'running')"#,
        DEFAULT_TENANT,
        &keys,
    )
    .execute(&mut *conn)
    .await?;
    let ids: Vec<Uuid> = jobs.iter().map(|_| Uuid::now_v7()).collect();
    let kinds: Vec<String> = jobs.iter().map(|j| j.kind.to_owned()).collect();
    let documents: Vec<Option<Uuid>> = jobs.iter().map(|j| j.document_id).collect();
    let collections: Vec<Option<Uuid>> = jobs.iter().map(|j| j.collection_id).collect();
    let payloads: Vec<Value> = jobs.iter().map(|j| j.payload.clone()).collect();
    let run_at: Vec<OffsetDateTime> = jobs.iter().map(|j| j.run_at).collect();
    let dedupe: Vec<Option<String>> = jobs.iter().map(|j| j.dedupe_key.clone()).collect();
    let created_by: Vec<Option<Uuid>> = jobs.iter().map(|j| j.created_by).collect();
    let key_ids: Vec<Option<Uuid>> = jobs.iter().map(|j| j.key_id).collect();
    let attempts: Vec<i32> = jobs
        .iter()
        .map(|j| j.max_attempts.unwrap_or(DEFAULT_ATTEMPTS))
        .collect();
    sqlx::query!(
        r#"INSERT INTO jobs (id, tenant_id, kind, document_id, collection_id, payload, run_at,
                             state, dedupe_key, created_by, key_id, max_attempts)
           SELECT id, $1, kind, document_id, collection_id, payload, run_at, 'queued',
                  dedupe_key, created_by, key_id, max_attempts
           FROM unnest($2::uuid[], $3::text[], $4::uuid[], $5::uuid[], $6::jsonb[],
                       $7::timestamptz[], $8::text[], $9::uuid[], $10::uuid[], $11::int[])
                AS t(id, kind, document_id, collection_id, payload, run_at, dedupe_key,
                     created_by, key_id, max_attempts)"#,
        DEFAULT_TENANT,
        &ids,
        &kinds,
        &documents as &[Option<Uuid>],
        &collections as &[Option<Uuid>],
        &payloads,
        &run_at,
        &dedupe as &[Option<String>],
        &created_by as &[Option<Uuid>],
        &key_ids as &[Option<Uuid>],
        &attempts,
    )
    .execute(&mut *conn)
    .await
    .map_err(map_unique)?;
    Ok(())
}

/// Cancels the pending (queued or running) job with `dedupe_key`. False when there was none.
pub async fn cancel(conn: &mut PgConnection, dedupe_key: &str) -> Result<bool, DbError> {
    let done = sqlx::query!(
        r#"UPDATE jobs SET state = 'cancelled', locked_until = NULL, finished_at = clock_timestamp()
           WHERE tenant_id = $1 AND dedupe_key = $2 AND state IN ('queued', 'running')"#,
        DEFAULT_TENANT,
        dedupe_key,
    )
    .execute(&mut *conn)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Cancels the queued job with `dedupe_key`, leaving a running one be. Whether one was.
pub async fn cancel_queued(conn: &mut PgConnection, dedupe_key: &str) -> Result<bool, DbError> {
    let done = sqlx::query!(
        r#"UPDATE jobs SET state = 'cancelled', locked_until = NULL, finished_at = clock_timestamp()
           WHERE tenant_id = $1 AND dedupe_key = $2 AND state = 'queued'"#,
        DEFAULT_TENANT,
        dedupe_key,
    )
    .execute(&mut *conn)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Cancels job `id` if it's queued, in the caller's transaction. Whether it was.
pub async fn cancel_queued_by_id(tx: &mut PgConnection, id: Uuid) -> Result<bool, DbError> {
    let done = sqlx::query!(
        r#"UPDATE jobs SET state = 'cancelled', locked_until = NULL, finished_at = clock_timestamp()
           WHERE tenant_id = $1 AND id = $2 AND state = 'queued'"#,
        DEFAULT_TENANT,
        id,
    )
    .execute(&mut *tx)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Adds `job` in place of a queued job with its `dedupe_key`, leaving a running one be:
/// then nothing is added, and it's false.
pub async fn replace_queued(conn: &mut PgConnection, job: &NewJob<'_>) -> Result<bool, DbError> {
    // A savepoint (or a transaction, outside one), so a clash leaves the caller's open.
    #[expect(
        clippy::disallowed_methods,
        reason = "a savepoint in the caller's transaction, or one of its own"
    )]
    let mut tx = sqlx::Connection::begin(&mut *conn).await?;
    let cancelled = sqlx::query!(
        r#"UPDATE jobs SET state = 'cancelled', locked_until = NULL, finished_at = clock_timestamp()
           WHERE tenant_id = $1 AND dedupe_key = $2 AND state = 'queued'"#,
        DEFAULT_TENANT,
        job.dedupe_key,
    )
    .execute(&mut *tx)
    .await;
    if let Err(e) = cancelled {
        return Err(roll_back(tx, e.into()).await);
    }
    match add(&mut tx, job).await {
        Ok(_) => {
            tx.commit().await?;
            Ok(true)
        }
        Err(DbError::UniqueViolation(c)) if c == "jobs_one_pending" => {
            tx.rollback().await?;
            Ok(false)
        }
        Err(e) => Err(roll_back(tx, e).await),
    }
}

/// What `claim` sweeps: finished jobs past their age, `$1` the tenant, `$2` and `$3` the days
/// to keep done/cancelled and failed ones. Shared so a test can EXPLAIN the very text.
#[doc(hidden)]
pub const SWEEP_SELECT: &str = r#"SELECT id FROM jobs
WHERE tenant_id = $1 AND state IN ('done', 'cancelled', 'failed')
      -- The first bound is what `jobs_finished` can serve; the second picks
      -- each state's own age.
      AND finished_at < now() - make_interval(days => LEAST($2::int, $3::int))
      AND finished_at < now() - make_interval(
              days => CASE state WHEN 'failed' THEN $3::int ELSE $2::int END)
      -- A failed cleanup is the only record of objects left in storage, so it's
      -- kept until the sweep gets it done: a file's while the file isn't live
      -- again, stale sizes' while it ran out of attempts (a refused payload never
      -- will be done).
      AND NOT (kind = 'file_cleanup' AND state = 'failed'
               AND CASE WHEN payload ? 'file' THEN EXISTS (
                            SELECT 1 FROM files f
                            WHERE f.id = CASE WHEN payload->>'file' ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
                                              THEN (payload->>'file')::uuid END
                              AND f.state <> 'live')
                        ELSE attempts >= max_attempts END)"#;

/// Leases one job for `lease`: a queued one that's due, or a running one whose lease ran
/// out, which is recorded as `lease_lost`. Rows another worker holds are skipped, not
/// waited for. A job that lost its lease
/// on its last attempt fails here instead, so one that kills its worker every time stops
/// being retried; one whose run still holds its row is left to that run.
/// Finished jobs older than `keep` are deleted here too, a batch at a time, except failed
/// file cleanups whose objects are still in storage.
pub async fn claim(
    pool: &PgPool,
    lease: Duration,
    keep: &Retention,
) -> Result<Option<Job>, DbError> {
    sqlx::query!(
        r#"UPDATE jobs SET state = 'failed', locked_until = NULL, finished_at = clock_timestamp(),
               last_error = 'its lease ran out on the last attempt', error_code = 'lease_lost'
           WHERE id IN (
               SELECT id FROM jobs
               WHERE tenant_id = $1 AND state = 'running' AND locked_until < now()
                 AND attempts >= max_attempts
               FOR UPDATE SKIP LOCKED)"#,
        DEFAULT_TENANT,
    )
    .execute(pool)
    .await?;
    // Only constants and numbers bound below go into the text.
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM jobs WHERE id IN ({SWEEP_SELECT} LIMIT 100 FOR UPDATE SKIP LOCKED)"
    )))
    .bind(DEFAULT_TENANT)
    .bind(keep.finished_days)
    .bind(keep.failed_days)
    .execute(pool)
    .await?;
    let job = sqlx::query_as!(
        Job,
        r#"UPDATE jobs SET state = 'running', attempts = attempts + 1,
               locked_until = now() + make_interval(secs => $2),
               error_code = CASE WHEN state = 'running' THEN 'lease_lost' ELSE error_code END
           WHERE id = (
               SELECT id FROM jobs
               WHERE tenant_id = $1
                 AND ((state = 'queued' AND run_at <= now())
                      OR (state = 'running' AND locked_until < now()
                          AND attempts < max_attempts))
               ORDER BY run_at, id
               LIMIT 1
               FOR UPDATE SKIP LOCKED)
           RETURNING id, kind, document_id, collection_id, payload, attempts, max_attempts,
                     created_by, key_id, run_at"#,
        DEFAULT_TENANT,
        lease.as_secs_f64(),
    )
    .fetch_optional(pool)
    .await?;
    Ok(job)
}

/// Extends `job`'s lease to `lease` from now, on `conn`: a pool, or a connection a long run
/// holds for it so a busy pool can't starve it. False when the lease was lost: another worker
/// took the job over, or it was cancelled. The caller should stop. Only for long runs: a
/// run that called `complete_in` holds the row, and this would wait on it forever.
pub async fn heartbeat<'e>(
    conn: impl PgExecutor<'e>,
    job: &Job,
    lease: Duration,
) -> Result<bool, DbError> {
    let done = sqlx::query!(
        r#"UPDATE jobs SET locked_until = now() + make_interval(secs => $3)
           WHERE id = $1 AND attempts = $2 AND state = 'running'"#,
        job.id,
        job.attempts,
        lease.as_secs_f64(),
    )
    .execute(conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// Marks `job` done in the caller's transaction, which holds the job's effects. False when
/// this run no longer holds the job; the caller must roll back, which is what makes a job's
/// effects commit once even when two workers ran it. A short run calls it after locking
/// the domain rows it will change and before its work: it locks the job's row, so no other
/// worker can take the job over until the transaction ends, and taking the domain rows
/// first keeps it from deadlocking with a write that locks a document, then its jobs. Such
/// a run must never `heartbeat`. A long run calls it at the end instead.
pub async fn complete_in(tx: &mut PgConnection, job: &Job) -> Result<bool, DbError> {
    complete_with(tx, job, None).await
}

/// `complete_in`, keeping `result` for whoever waits on the job.
pub async fn complete_with(
    tx: &mut PgConnection,
    job: &Job,
    result: Option<&Value>,
) -> Result<bool, DbError> {
    let done = sqlx::query!(
        r#"UPDATE jobs SET state = 'done', locked_until = NULL, finished_at = clock_timestamp(),
               result = $3, error_code = NULL
           WHERE id = $1 AND attempts = $2 AND state = 'running'"#,
        job.id,
        job.attempts,
        result.map(Json) as _,
    )
    .execute(&mut *tx)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// Records that `job`'s run failed with `error`, and `code` (one of the API's closed list,
/// the one part anyone may be shown). With `retry`, and attempts left, it's
/// queued again after 10 s × attempts², an hour at most, so a job that never runs out of
/// attempts still tries hourly after a long outage; otherwise it fails for good. Does nothing when this
/// run no longer holds the job.
pub async fn fail(
    pool: &PgPool,
    job: &Job,
    error: &str,
    code: &str,
    retry: bool,
) -> Result<(), DbError> {
    fail_with(pool, job, error, code, retry, None).await
}

/// `fail`, keeping `result` for whoever waits on the job once it fails for good.
pub async fn fail_with(
    pool: &PgPool,
    job: &Job,
    error: &str,
    code: &str,
    retry: bool,
    result: Option<&Value>,
) -> Result<(), DbError> {
    sqlx::query!(
        r#"UPDATE jobs SET
               state = CASE WHEN $4 AND attempts < max_attempts THEN 'queued' ELSE 'failed' END,
               run_at = CASE WHEN $4 AND attempts < max_attempts
                             THEN now() + make_interval(secs => least(10 * attempts::bigint * attempts, 3600))
                             ELSE run_at END,
               finished_at = CASE WHEN $4 AND attempts < max_attempts THEN NULL ELSE clock_timestamp() END,
               locked_until = NULL,
               last_error = $3,
               error_code = $6,
               result = CASE WHEN $4 AND attempts < max_attempts THEN NULL ELSE $5::jsonb END
           WHERE id = $1 AND attempts = $2 AND state = 'running'"#,
        job.id,
        job.attempts,
        error,
        retry,
        result.map(Json) as _,
        code,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// How often `defer` puts a job back before it must spend its attempts.
pub const MAX_DEFERRALS: i32 = 20;

/// Queues `job` again, due after `after`, without spending the attempt this run took:
/// it was held off by other work (a schema change, a user's write), not failing; `why` and
/// `code` are recorded as `fail` records them. Counted in
/// the payload's `deferred`; false, and nothing done, once that reaches `MAX_DEFERRALS`
/// or when this run no longer holds the job.
pub async fn defer(
    pool: &PgPool,
    job: &Job,
    after: Duration,
    why: &str,
    code: &str,
) -> Result<bool, DbError> {
    let done = sqlx::query!(
        r#"UPDATE jobs SET state = 'queued', attempts = attempts - 1, locked_until = NULL,
               run_at = now() + make_interval(secs => $3), last_error = $4, error_code = $6,
               payload = jsonb_set(payload, '{deferred}',
                   to_jsonb(coalesce((payload->>'deferred')::int, 0) + 1))
           WHERE id = $1 AND attempts = $2 AND state = 'running'
             AND coalesce((payload->>'deferred')::int, 0) < $5"#,
        job.id,
        job.attempts,
        after.as_secs_f64(),
        why,
        MAX_DEFERRALS,
        code,
    )
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// Queues `job` again, due after `after`, for a wait of unknown length (an import waiting
/// its turn): the attempt this run took is given back and the deferral count isn't
/// touched, so however often it waits, a budget meant for faults isn't spent on it. False,
/// and nothing done, when this run no longer holds the job. After `true` the caller must
/// stop: the next claim carries the same `attempts`, so this run's fence would match it.
/// Only for long runs, before any `complete_in`: it runs on the pool, and would wait on the
/// row lock a run that called `complete_in` holds.
pub async fn postpone(pool: &PgPool, job: &Job, after: Duration) -> Result<bool, DbError> {
    let done = sqlx::query!(
        r#"UPDATE jobs SET state = 'queued', attempts = attempts - 1, locked_until = NULL,
               run_at = now() + make_interval(secs => $3)
           WHERE id = $1 AND attempts = $2 AND state = 'running'"#,
        job.id,
        job.attempts,
        after.as_secs_f64(),
    )
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// `document_id`'s queued and running jobs, soonest first.
pub async fn pending<'e>(
    conn: impl sqlx::PgExecutor<'e>,
    document_id: Uuid,
) -> Result<Vec<Job>, DbError> {
    let jobs = sqlx::query_as!(
        Job,
        r#"SELECT id, kind, document_id, collection_id, payload, attempts, max_attempts,
                  created_by, key_id, run_at
           FROM jobs
           WHERE tenant_id = $1 AND document_id = $2 AND state IN ('queued', 'running')
           ORDER BY run_at, id"#,
        DEFAULT_TENANT,
        document_id,
    )
    .fetch_all(conn)
    .await?;
    Ok(jobs)
}

/// The pending (queued or running) publish and unpublish times of each of `ids` that has
/// one, soonest of each kind, in one query.
pub async fn pending_times(
    pool: &PgPool,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, (Option<OffsetDateTime>, Option<OffsetDateTime>)>, DbError> {
    let rows = sqlx::query!(
        r#"SELECT document_id AS "id!",
                  min(run_at) FILTER (WHERE kind = 'publish') AS publish_at,
                  min(run_at) FILTER (WHERE kind = 'unpublish') AS unpublish_at
           FROM jobs
           WHERE tenant_id = $1 AND document_id = ANY($2)
             AND kind IN ('publish', 'unpublish') AND state IN ('queued', 'running')
           GROUP BY document_id"#,
        DEFAULT_TENANT,
        ids,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| (r.id, (r.publish_at, r.unpublish_at)))
        .collect())
}

/// How a job stands, for whoever queued it. `result` is null until it finishes.
#[derive(Debug, Clone)]
pub struct Status {
    pub id: Uuid,
    pub kind: String,
    pub state: String,
    pub attempts: i32,
    pub max_attempts: i32,
    pub run_at: OffsetDateTime,
    pub finished_at: Option<OffsetDateTime>,
    pub result: Option<Value>,
}

/// Job `id`, whatever its state. `None` when there's no such job.
pub async fn status(pool: &PgPool, id: Uuid) -> Result<Option<Status>, DbError> {
    let status = sqlx::query_as!(
        Status,
        r#"SELECT id, kind, state, attempts, max_attempts, run_at, finished_at, result
           FROM jobs WHERE tenant_id = $1 AND id = $2"#,
        DEFAULT_TENANT,
        id,
    )
    .fetch_optional(pool)
    .await?;
    Ok(status)
}

/// A schema's pending job, as its entry shows it. Never its payload: that's an Admin's draft.
#[derive(Debug, Clone)]
pub struct PendingSchemaJob {
    pub slug: String,
    pub id: Uuid,
    pub kind: String,
    pub state: String,
    pub run_at: OffsetDateTime,
}

/// Each schema's pending (queued or running) change, preview, create or delete, by slug.
pub async fn pending_schema_jobs(
    pool: &PgPool,
) -> Result<HashMap<String, PendingSchemaJob>, DbError> {
    let rows = sqlx::query_as!(
        PendingSchemaJob,
        r#"SELECT substr(dedupe_key, 8) AS "slug!", id, kind, state, run_at
           FROM jobs
           WHERE tenant_id = $1 AND dedupe_key LIKE 'schema:%' AND state IN ('queued', 'running')"#,
        DEFAULT_TENANT,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(|r| (r.slug.clone(), r)).collect())
}

/// The pending (queued or running) job with `dedupe_key`, if any.
pub async fn pending_key(pool: &PgPool, dedupe_key: &str) -> Result<Option<Uuid>, DbError> {
    let id = sqlx::query_scalar!(
        r#"SELECT id FROM jobs
           WHERE tenant_id = $1 AND dedupe_key = $2 AND state IN ('queued', 'running')"#,
        DEFAULT_TENANT,
        dedupe_key,
    )
    .fetch_optional(pool)
    .await?;
    Ok(id)
}

/// What `list` narrows to. `since` and `until` are on `finished_at` for a finished state
/// (done, failed, cancelled), on `run_at` for a pending one, and on whichever a job has
/// without a `state`. `after` is a job id: only jobs later than it in the list's order,
/// for a failed list (`state` failed) by when they failed, a mark no longer failed
/// counting for nothing; otherwise by id, newer ones.
#[derive(Debug, Clone, Default)]
pub struct ListFilter {
    pub state: Option<String>,
    pub kind: Option<String>,
    pub since: Option<OffsetDateTime>,
    pub until: Option<OffsetDateTime>,
    pub after: Option<Uuid>,
    /// From 1.
    pub page: i64,
    /// `0` counts without reading a page.
    pub limit: i64,
}

/// A job as the jobs list reads it. `payload` stays out, and so does `last_error`.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct JobRow {
    pub id: Uuid,
    pub kind: String,
    pub state: String,
    pub attempts: i32,
    pub max_attempts: i32,
    pub run_at: OffsetDateTime,
    pub created_at: OffsetDateTime,
    pub finished_at: Option<OffsetDateTime>,
    pub document_id: Option<Uuid>,
    pub collection_id: Option<Uuid>,
    pub created_by: Option<Uuid>,
    pub error_code: Option<String>,
    pub result: Option<Value>,
    pub dedupe_key: Option<String>,
    /// How often `defer` put it back, from its payload.
    pub payload_deferred: Option<i32>,
}

/// Every state a job can be in.
pub const STATES: [&str; 5] = ["queued", "running", "done", "failed", "cancelled"];

const ROW_COLUMNS: &str = "SELECT id, kind, state, attempts, max_attempts, run_at, created_at, \
     finished_at, document_id, collection_id, created_by, error_code, result, dedupe_key, \
     CASE WHEN payload->>'deferred' ~ '^[0-9]{1,9}$' THEN (payload->>'deferred')::int END \
     AS payload_deferred FROM jobs";

/// ` WHERE …` for `f`.
fn push_list_where(qb: &mut QueryBuilder<Postgres>, f: &ListFilter) {
    qb.push(" WHERE tenant_id = ").push_bind(DEFAULT_TENANT);
    let at = match f.state.as_deref() {
        Some("done" | "failed" | "cancelled") => "finished_at",
        Some(_) => "run_at",
        None => "coalesce(finished_at, run_at)",
    };
    if let Some(state) = &f.state {
        // A literal from the fixed list, never the input, and not a bind: a generic plan
        // can't match a bound state to the `jobs_failed` index's `WHERE state = 'failed'`.
        match STATES.iter().find(|s| **s == state.as_str()) {
            Some(s) => qb.push(format!(" AND state = '{s}'")),
            None => qb.push(" AND FALSE"),
        };
    }
    if let Some(kind) = &f.kind {
        qb.push(" AND kind = ").push_bind(kind.clone());
    }
    if let Some(since) = f.since {
        qb.push(format!(" AND {at} >= ")).push_bind(since);
    }
    if let Some(until) = f.until {
        qb.push(format!(" AND {at} <= ")).push_bind(until);
    }
    if let Some(after) = f.after {
        if f.state.as_deref() == Some("failed") {
            qb.push(
                " AND NOT EXISTS (SELECT 1 FROM jobs m WHERE m.tenant_id = jobs.tenant_id \
                 AND m.state = 'failed' AND (m.finished_at, m.id) >= (jobs.finished_at, jobs.id) \
                 AND m.id = ",
            )
            .push_bind(after)
            .push(")");
        } else {
            qb.push(" AND id > ").push_bind(after);
        }
    }
}

/// A page of jobs matching `f`, newest first (a failed list, latest failure first), and
/// how many match in all.
pub async fn list(pool: &PgPool, f: &ListFilter) -> Result<(Vec<JobRow>, i64), DbError> {
    let mut count = QueryBuilder::new("SELECT count(*) FROM jobs");
    push_list_where(&mut count, f);
    let total: i64 = count.build_query_scalar().fetch_one(pool).await?;
    if f.limit == 0 {
        return Ok((Vec::new(), total));
    }
    let rows = page_query(f).build_query_as().fetch_all(pool).await?;
    Ok((rows, total))
}

/// The page query `list` runs for `f`.
fn page_query(f: &ListFilter) -> QueryBuilder<Postgres> {
    let mut qb = QueryBuilder::new(ROW_COLUMNS);
    push_list_where(&mut qb, f);
    qb.push(match f.state.as_deref() {
        Some("failed") => " ORDER BY finished_at DESC, id DESC",
        _ => " ORDER BY id DESC",
    });
    qb.push(" LIMIT ")
        .push_bind(f.limit)
        .push(" OFFSET ")
        .push_bind((f.page - 1).saturating_mul(f.limit));
    qb
}

/// The SQL of the page query `list` runs for `f`, its values as `$n` parameters, so a
/// test can check the plan Postgres gives it.
pub fn list_sql(f: &ListFilter) -> String {
    page_query(f).into_string()
}

/// Job `id` as `list` reads it.
pub async fn row(pool: &PgPool, id: Uuid) -> Result<Option<JobRow>, DbError> {
    let mut qb = QueryBuilder::new(ROW_COLUMNS);
    qb.push(" WHERE tenant_id = ")
        .push_bind(DEFAULT_TENANT)
        .push(" AND id = ")
        .push_bind(id);
    Ok(qb.build_query_as().fetch_optional(pool).await?)
}

/// Job `id` as `list` reads it, its row locked for the caller's transaction.
pub async fn row_locked(conn: &mut PgConnection, id: Uuid) -> Result<Option<JobRow>, DbError> {
    let mut qb = QueryBuilder::new(ROW_COLUMNS);
    qb.push(" WHERE tenant_id = ")
        .push_bind(DEFAULT_TENANT)
        .push(" AND id = ")
        .push_bind(id)
        .push(" FOR UPDATE");
    Ok(qb.build_query_as().fetch_optional(&mut *conn).await?)
}

/// Job `id`'s payload, which the jobs list never shows.
pub async fn payload(conn: &mut PgConnection, id: Uuid) -> Result<Option<Value>, DbError> {
    let payload = sqlx::query_scalar!(
        "SELECT payload FROM jobs WHERE tenant_id = $1 AND id = $2",
        DEFAULT_TENANT,
        id,
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(payload)
}

/// What `requeue_failed` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Requeue {
    Done,
    /// It isn't failed (or there's no such job): nothing changed.
    NotFailed,
    /// Another job with its dedupe key is pending: nothing changed.
    NewerPending,
}

/// Queues failed job `id` again, due now, in the caller's transaction: its row locked, its
/// outcome and deferrals cleared, and five more runs than it has had. `attempts` stays, so a
/// run still holding an earlier attempt can't complete it.
pub async fn requeue_failed(tx: &mut PgConnection, id: Uuid) -> Result<Requeue, DbError> {
    let failed = sqlx::query_scalar!(
        "SELECT state = 'failed' AS \"failed!\" FROM jobs WHERE tenant_id = $1 AND id = $2 FOR UPDATE",
        DEFAULT_TENANT,
        id,
    )
    .fetch_optional(&mut *tx)
    .await?;
    if failed != Some(true) {
        return Ok(Requeue::NotFailed);
    }
    // A savepoint, so a clash with a pending job leaves the caller's transaction open.
    #[expect(
        clippy::disallowed_methods,
        reason = "a savepoint in the caller's transaction, ended on every way out"
    )]
    let mut sp = sqlx::Connection::begin(&mut *tx).await?;
    let done = sqlx::query!(
        r#"UPDATE jobs SET state = 'queued', run_at = now(), finished_at = NULL,
               locked_until = NULL, result = NULL, error_code = NULL,
               payload = payload - 'deferred',
               max_attempts = least(attempts::bigint + 5, 2147483647)::int
           WHERE tenant_id = $1 AND id = $2"#,
        DEFAULT_TENANT,
        id,
    )
    .execute(&mut *sp)
    .await
    .map_err(map_unique);
    match done {
        Ok(_) => {
            sp.commit().await?;
            Ok(Requeue::Done)
        }
        Err(DbError::UniqueViolation(c)) if c == "jobs_one_pending" => {
            sp.rollback().await?;
            Ok(Requeue::NewerPending)
        }
        Err(e) => Err(roll_back(sp, e).await),
    }
}

/// Whether the world moved on since job `job_id` failed: its document was written or
/// published since, trashed or deleted, or a later job of its dedupe key was added. The
/// caller locks the document first, so no edit commits while it decides. A write that
/// began before the failure and committed after it carries its earlier `now()` stamp and
/// isn't seen: accepted, since the retried run checks everything again as its creator.
pub async fn changed_since(tx: &mut PgConnection, job_id: Uuid) -> Result<bool, DbError> {
    let changed = sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM jobs j
               LEFT JOIN documents d ON d.id = j.document_id
               WHERE j.tenant_id = $1 AND j.id = $2
                 AND ((j.document_id IS NOT NULL
                       AND (d.id IS NULL OR d.deleted_at IS NOT NULL
                            OR d.updated_at > j.finished_at
                            OR d.published_updated_at > j.finished_at))
                      OR EXISTS (SELECT 1 FROM jobs o
                                 WHERE o.tenant_id = j.tenant_id AND o.dedupe_key = j.dedupe_key
                                   AND o.id <> j.id AND o.created_at > j.created_at))
           ) AS "changed!""#,
        DEFAULT_TENANT,
        job_id,
    )
    .fetch_one(&mut *tx)
    .await?;
    Ok(changed)
}
