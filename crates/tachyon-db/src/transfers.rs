//! Transfers: the record of an import or export, its stored source file, and its ledger
//! (`transfer_rows`), one row per source item per phase, kept apart by pass (`dry`, `real`).
//!
//! A batch's writes, its ledger rows and its progress go in one transaction, which starts
//! with `fence_in`: the fence takes the transfer's row lock, and a run whose attempt isn't
//! the stored one updates nothing, so it stops before it writes.

use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DEFAULT_TENANT, DbError};

/// One stored transfer.
#[derive(Debug, Clone)]
pub struct Transfer {
    pub id: Uuid,
    pub kind: String,
    pub format: String,
    pub collection_id: Option<Uuid>,
    pub state: String,
    pub options: Option<Value>,
    pub plan: Option<Value>,
    pub attempt: i32,
    pub storage: String,
    pub key: String,
    pub filename: String,
    pub size: i64,
    pub sha256: Vec<u8>,
    pub counts: Value,
    pub progress: Value,
    pub job_id: Option<Uuid>,
    pub created_by: Uuid,
    pub key_id: Option<Uuid>,
    pub created_at: OffsetDateTime,
    pub started_at: Option<OffsetDateTime>,
    pub finished_at: Option<OffsetDateTime>,
    pub expires_at: Option<OffsetDateTime>,
}

/// A transfer to record, in state `uploaded`, expiring in an hour: its file isn't stored
/// yet, and `keep` sets its real expiry once it is. A record whose file never arrived goes
/// on the next sweep after that hour.
pub struct NewTransfer<'a> {
    pub id: Uuid,
    pub kind: &'a str,
    pub format: &'a str,
    pub collection_id: Option<Uuid>,
    pub storage: &'a str,
    pub key: &'a str,
    pub filename: &'a str,
    pub size: i64,
    pub sha256: &'a [u8],
    pub created_by: Uuid,
    pub key_id: Option<Uuid>,
}

/// Which transfers `list` answers. `created_by` `None` is everyone's. With `scoped`, only
/// imports their mode reaches, as `import::may_import` judges one, where the caller may
/// create (`imports`) or update (`import_updates`), and exports of `exports`.
#[derive(Debug, Default)]
pub struct ListFilter {
    pub created_by: Option<Uuid>,
    pub kind: Option<String>,
    pub state: Option<String>,
    pub collection_id: Option<Uuid>,
    pub scoped: bool,
    pub imports: Vec<Uuid>,
    pub import_updates: Vec<Uuid>,
    pub exports: Vec<Uuid>,
}

/// One ledger row.
#[derive(Debug, Clone, PartialEq)]
pub struct LedgerRow {
    pub phase: String,
    pub seq: i32,
    pub line: Option<i32>,
    pub source_key: Option<String>,
    pub outcome: String,
    pub collection_id: Option<Uuid>,
    pub document_id: Option<Uuid>,
    pub notes: Option<Value>,
}

pub async fn insert<'e>(
    conn: impl sqlx::PgExecutor<'e>,
    t: &NewTransfer<'_>,
) -> Result<Uuid, DbError> {
    let id = sqlx::query_scalar!(
        r#"INSERT INTO transfers (id, tenant_id, kind, format, collection_id, state, storage,
                                  key, filename, size, sha256, created_by, key_id, expires_at)
           VALUES ($1, $2, $3, $4, $5, 'uploaded', $6, $7, $8, $9, $10, $11, $12,
                   now() + interval '1 hour')
           RETURNING id"#,
        t.id,
        DEFAULT_TENANT,
        t.kind,
        t.format,
        t.collection_id,
        t.storage,
        t.key,
        t.filename,
        t.size,
        t.sha256,
        t.created_by,
        t.key_id,
    )
    .fetch_one(conn)
    .await?;
    Ok(id)
}

pub async fn get<'e>(
    conn: impl sqlx::PgExecutor<'e>,
    id: Uuid,
) -> Result<Option<Transfer>, DbError> {
    Ok(sqlx::query_as!(
        Transfer,
        r#"SELECT id, kind, format, collection_id, state, options, plan, attempt, storage, key,
                  filename, size, sha256, counts, progress, job_id, created_by, key_id,
                  created_at, started_at, finished_at, expires_at
           FROM transfers WHERE tenant_id = $1 AND id = $2"#,
        DEFAULT_TENANT,
        id,
    )
    .fetch_optional(conn)
    .await?)
}

/// Transfer `id` expires `keep_days` from now: its file is stored.
pub async fn keep(pool: &PgPool, id: Uuid, keep_days: i32) -> Result<(), DbError> {
    sqlx::query!(
        "UPDATE transfers SET expires_at = now() + make_interval(days => $3)
         WHERE tenant_id = $1 AND id = $2",
        DEFAULT_TENANT,
        id,
        keep_days,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Page `page` (from 1) of `limit` transfers `filter` lets through, newest first, and how
/// many there are in all.
pub async fn list(
    pool: &PgPool,
    filter: &ListFilter,
    page: i64,
    limit: i64,
) -> Result<(Vec<Transfer>, i64), DbError> {
    let docs = sqlx::query_as!(
        Transfer,
        r#"SELECT id, kind, format, collection_id, state, options, plan, attempt, storage, key,
                  filename, size, sha256, counts, progress, job_id, created_by, key_id,
                  created_at, started_at, finished_at, expires_at
           FROM transfers
           WHERE tenant_id = $1
             AND ($2::uuid IS NULL OR created_by = $2)
             AND ($3::text IS NULL OR kind = $3)
             AND ($4::text IS NULL OR state = $4)
             AND ($5::uuid IS NULL OR collection_id = $5)
             AND (NOT $6 OR (kind = 'import' AND CASE options ->> 'mode'
                                 WHEN 'create' THEN collection_id = ANY($7)
                                 WHEN 'update' THEN collection_id = ANY($11)
                                 WHEN 'upsert' THEN collection_id = ANY($7) AND collection_id = ANY($11)
                                 ELSE collection_id = ANY($7) OR collection_id = ANY($11) END)
                         OR (kind = 'export' AND collection_id = ANY($8)))
           ORDER BY created_at DESC, id DESC
           LIMIT $9 OFFSET $10"#,
        DEFAULT_TENANT,
        filter.created_by,
        filter.kind,
        filter.state,
        filter.collection_id,
        filter.scoped,
        &filter.imports,
        &filter.exports,
        limit,
        (page - 1).saturating_mul(limit),
        &filter.import_updates,
    )
    .fetch_all(pool)
    .await?;
    let total = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM transfers
           WHERE tenant_id = $1
             AND ($2::uuid IS NULL OR created_by = $2)
             AND ($3::text IS NULL OR kind = $3)
             AND ($4::text IS NULL OR state = $4)
             AND ($5::uuid IS NULL OR collection_id = $5)
             AND (NOT $6 OR (kind = 'import' AND CASE options ->> 'mode'
                                 WHEN 'create' THEN collection_id = ANY($7)
                                 WHEN 'update' THEN collection_id = ANY($9)
                                 WHEN 'upsert' THEN collection_id = ANY($7) AND collection_id = ANY($9)
                                 ELSE collection_id = ANY($7) OR collection_id = ANY($9) END)
                         OR (kind = 'export' AND collection_id = ANY($8)))"#,
        DEFAULT_TENANT,
        filter.created_by,
        filter.kind,
        filter.state,
        filter.collection_id,
        filter.scoped,
        &filter.imports,
        &filter.exports,
        &filter.import_updates,
    )
    .fetch_one(pool)
    .await?;
    Ok((docs, total))
}

/// Moves transfer `id` to `to` if it's in one of `from`. False when it isn't (or is gone).
pub async fn set_state_in(
    tx: &mut PgConnection,
    id: Uuid,
    from: &[&str],
    to: &str,
) -> Result<bool, DbError> {
    let from: Vec<String> = from.iter().map(|s| (*s).to_owned()).collect();
    let moved = sqlx::query!(
        "UPDATE transfers SET state = $3 WHERE tenant_id = $1 AND id = $2 AND state = ANY($4)",
        DEFAULT_TENANT,
        id,
        to,
        &from,
    )
    .execute(tx)
    .await?;
    Ok(moved.rows_affected() == 1)
}

/// A batch's fence [M5]: sets `progress` and adds `counts_delta`'s numbers to `counts`, only
/// while `attempt` is the stored one and the transfer is running (or dry-running), taking
/// the transfer's row lock. False means another run owns the transfer, or it was cancelled:
/// the caller rolls back and stops.
pub async fn fence_in(
    tx: &mut PgConnection,
    id: Uuid,
    attempt: i32,
    progress: &Value,
    counts_delta: &Value,
) -> Result<bool, DbError> {
    let fenced = sqlx::query_scalar!(
        r#"UPDATE transfers SET progress = $4,
               counts = counts || COALESCE((
                   SELECT jsonb_object_agg(d.key, COALESCE((counts ->> d.key)::bigint, 0)
                                                  + (d.value #>> '{}')::bigint)
                   FROM jsonb_each($5) AS d), '{}')
           WHERE tenant_id = $1 AND id = $2 AND attempt = $3
             AND state IN ('dry_running', 'running')
           RETURNING id"#,
        DEFAULT_TENANT,
        id,
        attempt,
        progress,
        counts_delta,
    )
    .fetch_optional(tx)
    .await?;
    Ok(fenced.is_some())
}

/// Page `page` (from 1) of `limit` ledger rows of `pass`, only `outcome`'s when given, in
/// source order, and how many there are in all.
pub async fn rows(
    pool: &PgPool,
    id: Uuid,
    pass: &str,
    outcome: Option<&str>,
    page: i64,
    limit: i64,
) -> Result<(Vec<LedgerRow>, i64), DbError> {
    let rows = sqlx::query_as!(
        LedgerRow,
        r#"SELECT phase, seq, line, source_key, outcome, collection_id, document_id, notes
           FROM transfer_rows
           WHERE transfer_id = $1 AND pass = $2 AND ($3::text IS NULL OR outcome = $3)
           ORDER BY seq, phase
           LIMIT $4 OFFSET $5"#,
        id,
        pass,
        outcome,
        limit,
        (page - 1).saturating_mul(limit),
    )
    .fetch_all(pool)
    .await?;
    let total = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM transfer_rows
           WHERE transfer_id = $1 AND pass = $2 AND ($3::text IS NULL OR outcome = $3)"#,
        id,
        pass,
        outcome,
    )
    .fetch_one(pool)
    .await?;
    Ok((rows, total))
}

/// Up to `limit` ledger rows of `pass` after `(seq, phase)` `after` (from the start when
/// `None`), only `outcome`'s when given, in source order: a report's pages, each one an
/// index range however far in it is, with no count.
pub async fn rows_after(
    pool: &PgPool,
    id: Uuid,
    pass: &str,
    outcome: Option<&str>,
    after: Option<(i32, &str)>,
    limit: i64,
) -> Result<Vec<LedgerRow>, DbError> {
    let (seq, phase) = after.unwrap_or((i32::MIN, ""));
    Ok(sqlx::query_as!(
        LedgerRow,
        r#"SELECT phase, seq, line, source_key, outcome, collection_id, document_id, notes
           FROM transfer_rows
           WHERE transfer_id = $1 AND pass = $2 AND ($3::text IS NULL OR outcome = $3)
             AND (seq, phase) > ($4, $5)
           ORDER BY seq, phase
           LIMIT $6"#,
        id,
        pass,
        outcome,
        seq,
        phase,
        limit,
    )
    .fetch_all(pool)
    .await?)
}

pub async fn insert_rows_in(
    tx: &mut PgConnection,
    id: Uuid,
    pass: &str,
    rows: &[LedgerRow],
) -> Result<(), DbError> {
    let phases: Vec<String> = rows.iter().map(|r| r.phase.clone()).collect();
    let seqs: Vec<i32> = rows.iter().map(|r| r.seq).collect();
    let lines: Vec<Option<i32>> = rows.iter().map(|r| r.line).collect();
    let keys: Vec<Option<String>> = rows.iter().map(|r| r.source_key.clone()).collect();
    let outcomes: Vec<String> = rows.iter().map(|r| r.outcome.clone()).collect();
    let collections: Vec<Option<Uuid>> = rows.iter().map(|r| r.collection_id).collect();
    let documents: Vec<Option<Uuid>> = rows.iter().map(|r| r.document_id).collect();
    let notes: Vec<Option<Value>> = rows.iter().map(|r| r.notes.clone()).collect();
    // A real row's write time is its document's `updated_at`, read in the transaction
    // that wrote it; a dry run's rolled back, so it has none.
    sqlx::query!(
        r#"INSERT INTO transfer_rows (transfer_id, pass, phase, seq, line, source_key, outcome,
                                      collection_id, document_id, notes, written_at)
           SELECT $1, $2, u.*,
                  CASE WHEN $2 = 'real' THEN
                      (SELECT d.updated_at FROM documents d
                       WHERE d.id = u.document_id AND d.collection_id = u.collection_id)
                  END
           FROM unnest($3::text[], $4::int[], $5::int[], $6::text[], $7::text[], $8::uuid[],
                       $9::uuid[], $10::jsonb[])
                AS u(phase, seq, line, source_key, outcome, collection_id, document_id, notes)"#,
        id,
        pass,
        &phases,
        &seqs,
        &lines as &[Option<i32>],
        &keys as &[Option<String>],
        &outcomes,
        &collections as &[Option<Uuid>],
        &documents as &[Option<Uuid>],
        &notes as &[Option<Value>],
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// When transfer `id`'s ledger row `(pass, phase, seq)` was written, in `tx`: the
/// `updated_at` the import gave the row's document, which is `now()`, the start of its
/// batch's transaction, not the moment of the write. `None` for a dry run's row, or for no
/// such row.
pub async fn written_at_in(
    tx: &mut PgConnection,
    id: Uuid,
    pass: &str,
    phase: &str,
    seq: i32,
) -> Result<Option<OffsetDateTime>, DbError> {
    Ok(sqlx::query_scalar!(
        "SELECT written_at FROM transfer_rows
         WHERE transfer_id = $1 AND pass = $2 AND phase = $3 AND seq = $4",
        id,
        pass,
        phase,
        seq,
    )
    .fetch_optional(tx)
    .await?
    .flatten())
}

/// How long one hold of an undo lasts, just past the request's 30 s time limit; it's
/// renewed with each page it trashes.
const UNDO_HOLD: &str = "60 seconds";

/// Holds transfer `id` for an undo: until `undo_end`, or `UNDO_HOLD` past the last
/// `undo_renew`, no run, dry run, resume or other undo starts. `Ok(None)` when it's held;
/// else its state, `running` or `dry_running` meaning it wasn't taken.
pub async fn undo_begin(pool: &PgPool, id: Uuid) -> Result<Option<String>, DbError> {
    let row = sqlx::query!(
        r#"WITH now_is AS (
               SELECT state, undo_until FROM transfers
               WHERE tenant_id = $1 AND id = $2 FOR UPDATE
           ), taken AS (
               UPDATE transfers t SET undo_until = now() + $3::text::interval
               FROM now_is
               WHERE t.tenant_id = $1 AND t.id = $2
                 AND now_is.state NOT IN ('running', 'dry_running')
                 AND (now_is.undo_until IS NULL OR now_is.undo_until < now())
               RETURNING t.id
           )
           SELECT now_is.state, EXISTS (SELECT 1 FROM taken) AS "taken!" FROM now_is"#,
        DEFAULT_TENANT,
        id,
        UNDO_HOLD,
    )
    .fetch_optional(pool)
    .await?
    .ok_or(DbError::NotFound)?;
    Ok((!row.taken).then_some(row.state))
}

/// Keeps transfer `id` held for its undo `UNDO_HOLD` longer.
pub async fn undo_renew(pool: &PgPool, id: Uuid) -> Result<(), DbError> {
    sqlx::query!(
        "UPDATE transfers SET undo_until = now() + $3::text::interval
         WHERE tenant_id = $1 AND id = $2",
        DEFAULT_TENANT,
        id,
        UNDO_HOLD,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Lets transfer `id` go once its undo's done.
pub async fn undo_end(pool: &PgPool, id: Uuid) -> Result<(), DbError> {
    sqlx::query!(
        "UPDATE transfers SET undo_until = NULL WHERE tenant_id = $1 AND id = $2",
        DEFAULT_TENANT,
        id,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Whether an undo holds transfer `id` now.
pub async fn undoing(pool: &PgPool, id: Uuid) -> Result<bool, DbError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT undo_until > now() AS "held!" FROM transfers
           WHERE tenant_id = $1 AND id = $2 AND undo_until IS NOT NULL"#,
        DEFAULT_TENANT,
        id,
    )
    .fetch_optional(pool)
    .await?
    .unwrap_or(false))
}

/// Deletes transfer `id`'s ledger rows of `pass`.
pub async fn delete_rows_in(tx: &mut PgConnection, id: Uuid, pass: &str) -> Result<(), DbError> {
    sqlx::query!(
        "DELETE FROM transfer_rows WHERE transfer_id = $1 AND pass = $2",
        id,
        pass,
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// Deletes transfer `id`, its ledger and its media rows, unless it's running (or its dry
/// run is): the transfer as it was, or `None` when it's gone or was left.
pub async fn delete_in(tx: &mut PgConnection, id: Uuid) -> Result<Option<Transfer>, DbError> {
    Ok(sqlx::query_as!(
        Transfer,
        r#"DELETE FROM transfers
           WHERE tenant_id = $1 AND id = $2 AND state NOT IN ('dry_running', 'running')
           RETURNING id, kind, format, collection_id, state, options, plan, attempt, storage,
                     key, filename, size, sha256, counts, progress, job_id, created_by, key_id,
                     created_at, started_at, finished_at, expires_at"#,
        DEFAULT_TENANT,
        id,
    )
    .fetch_optional(tx)
    .await?)
}

/// The keys of transfer `id`'s staged media, as `(storage, key)`.
pub async fn media_keys_in(
    tx: &mut PgConnection,
    id: Uuid,
) -> Result<Vec<(String, String)>, DbError> {
    let rows = sqlx::query!(
        "SELECT storage, key FROM transfer_media WHERE transfer_id = $1 ORDER BY wp_id",
        id
    )
    .fetch_all(tx)
    .await?;
    Ok(rows.into_iter().map(|r| (r.storage, r.key)).collect())
}

/// Up to `limit` transfers past `expires_at` that aren't running, oldest first.
pub async fn expired(pool: &PgPool, limit: i64) -> Result<Vec<Transfer>, DbError> {
    Ok(sqlx::query_as!(
        Transfer,
        r#"SELECT id, kind, format, collection_id, state, options, plan, attempt, storage, key,
                  filename, size, sha256, counts, progress, job_id, created_by, key_id,
                  created_at, started_at, finished_at, expires_at
           FROM transfers
           WHERE tenant_id = $1 AND expires_at <= now()
             AND state NOT IN ('dry_running', 'running')
           ORDER BY expires_at
           LIMIT $2"#,
        DEFAULT_TENANT,
        limit,
    )
    .fetch_all(pool)
    .await?)
}

/// Starts transfer `id`'s dry run with `options` and `plan` (what it's judged against),
/// from `uploaded`, `reviewed`, or a dry run that failed or was cancelled: never once a real
/// run has begun. Its counts, progress and dry ledger start afresh; its attempt moves on, so
/// a run of an earlier dry run still going is fenced out; it doesn't expire while it runs.
/// False when it can't start.
pub async fn begin_dry_in(
    tx: &mut PgConnection,
    id: Uuid,
    options: &Value,
    plan: &Value,
) -> Result<bool, DbError> {
    let started = sqlx::query!(
        r#"UPDATE transfers SET state = 'dry_running', options = $3, plan = $4, counts = '{}',
               progress = '{"pass": "dry"}', attempt = attempt + 1, started_at = now(),
               finished_at = NULL, expires_at = NULL
           WHERE tenant_id = $1 AND id = $2 AND (undo_until IS NULL OR undo_until < now())
             AND (state IN ('uploaded', 'reviewed')
                  OR (state IN ('failed', 'cancelled')
                      AND progress ->> 'pass' IS DISTINCT FROM 'real'))"#,
        DEFAULT_TENANT,
        id,
        options,
        plan,
    )
    .execute(&mut *tx)
    .await?;
    if started.rows_affected() == 0 {
        return Ok(false);
    }
    delete_rows_in(tx, id, "dry").await?;
    Ok(true)
}

/// Starts transfer `id`'s real run, from `reviewed` only: its dry ledger goes, its counts
/// and progress start afresh, its attempt moves on, and it doesn't expire while it runs.
/// False when it isn't reviewed.
pub async fn begin_real_in(tx: &mut PgConnection, id: Uuid) -> Result<bool, DbError> {
    let started = sqlx::query!(
        r#"UPDATE transfers SET state = 'running', counts = '{}', progress = '{"pass": "real"}',
               attempt = attempt + 1, started_at = now(), finished_at = NULL, expires_at = NULL
           WHERE tenant_id = $1 AND id = $2 AND state = 'reviewed'
             AND (undo_until IS NULL OR undo_until < now())"#,
        DEFAULT_TENANT,
        id,
    )
    .execute(&mut *tx)
    .await?;
    if started.rows_affected() == 0 {
        return Ok(false);
    }
    delete_rows_in(tx, id, "dry").await?;
    Ok(true)
}

/// Notes `job` as the job running transfer `id`.
pub async fn set_job_in(tx: &mut PgConnection, id: Uuid, job: Uuid) -> Result<(), DbError> {
    sqlx::query!(
        "UPDATE transfers SET job_id = $3 WHERE tenant_id = $1 AND id = $2",
        DEFAULT_TENANT,
        id,
        job,
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// A run taking transfer `id` over while it's in `state`: its attempt moves on, fencing out
/// any run before it, and it doesn't expire while it runs. The run's attempt, or `None` when
/// it isn't in `state` (cancelled, say, or gone).
pub async fn take_over(pool: &PgPool, id: Uuid, state: &str) -> Result<Option<i32>, DbError> {
    Ok(sqlx::query_scalar!(
        "UPDATE transfers SET attempt = attempt + 1, expires_at = NULL
         WHERE tenant_id = $1 AND id = $2 AND state = $3
         RETURNING attempt",
        DEFAULT_TENANT,
        id,
        state,
    )
    .fetch_optional(pool)
    .await?)
}

/// Ends run `attempt` of transfer `id`, moving it from `from` to `to` with `plan` when
/// given: finished now and kept `keep_days` from now, except `paused`, which is mid-flow and
/// doesn't expire. False when the run no longer owns it.
pub async fn finish(
    pool: &PgPool,
    id: Uuid,
    attempt: i32,
    from: &str,
    to: &str,
    plan: Option<&Value>,
    keep_days: i32,
) -> Result<bool, DbError> {
    let done = sqlx::query!(
        r#"UPDATE transfers SET state = $5, plan = COALESCE($6, plan),
               finished_at = CASE WHEN $5 = 'paused' THEN NULL ELSE now() END,
               expires_at = CASE WHEN $5 = 'paused' THEN NULL
                                 ELSE now() + make_interval(days => $7) END
           WHERE tenant_id = $1 AND id = $2 AND attempt = $3 AND state = $4"#,
        DEFAULT_TENANT,
        id,
        attempt,
        from,
        to,
        plan,
        keep_days,
    )
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// Fails every transfer left running (or dry-running) whose job is no longer queued or
/// running: its worker died on its last attempt, say. Kept `keep_days` from now, an export
/// `export_keep_days`; an import resumable. How many.
pub async fn recover_stuck(
    pool: &PgPool,
    keep_days: i32,
    export_keep_days: i32,
) -> Result<u64, DbError> {
    let done = sqlx::query!(
        r#"UPDATE transfers t SET state = 'failed', finished_at = now(),
               expires_at = now() + make_interval(days => CASE WHEN kind = 'export' THEN $3::int
                                                               ELSE $2::int END),
               plan = COALESCE(plan, '{}') || jsonb_build_object('error', jsonb_build_object(
                   'message', 'The run stopped before it finished.'))
           WHERE tenant_id = $1 AND state IN ('dry_running', 'running')
             AND NOT EXISTS (SELECT 1 FROM jobs j
                             WHERE j.id = t.job_id AND j.state IN ('queued', 'running'))"#,
        DEFAULT_TENANT,
        keep_days,
        export_keep_days,
    )
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}

/// Cancels transfer `id` while it runs (or dry-runs), kept `keep_days` from now: the
/// caller's transaction takes its row lock alone, so it waits for a batch in progress to
/// commit, and the next batch's fence stops the run. A cancelled dry run's ledger goes.
/// The pass it cancelled, `dry` or `real`; `None` when it wasn't running.
pub async fn cancel_in(
    tx: &mut PgConnection,
    id: Uuid,
    keep_days: i32,
) -> Result<Option<String>, DbError> {
    let pass = sqlx::query_scalar!(
        r#"UPDATE transfers SET state = 'cancelled', finished_at = now(),
               expires_at = now() + make_interval(days => $3)
           WHERE tenant_id = $1 AND id = $2 AND state IN ('dry_running', 'running')
           RETURNING COALESCE(progress ->> 'pass', 'dry') AS "pass!""#,
        DEFAULT_TENANT,
        id,
        keep_days,
    )
    .fetch_optional(&mut *tx)
    .await?;
    if pass.as_deref() == Some("dry") {
        delete_rows_in(tx, id, "dry").await?;
    }
    Ok(pass)
}

/// Runs transfer `id`'s real run again, from its cursors, once it failed, was cancelled or
/// paused: its attempt moves on, it doesn't expire while it runs, and its plan's error goes
/// (its plan replaced by `plan` when given). False when it's no such run.
pub async fn resume_in(
    tx: &mut PgConnection,
    id: Uuid,
    plan: Option<&Value>,
) -> Result<bool, DbError> {
    let resumed = sqlx::query!(
        r#"UPDATE transfers SET state = 'running', attempt = attempt + 1, finished_at = NULL,
               expires_at = NULL, plan = COALESCE($3, plan) - 'error'
           WHERE tenant_id = $1 AND id = $2 AND state IN ('failed', 'cancelled', 'paused')
             AND progress ->> 'pass' = 'real' AND (undo_until IS NULL OR undo_until < now())"#,
        DEFAULT_TENANT,
        id,
        plan,
    )
    .execute(tx)
    .await?;
    Ok(resumed.rows_affected() == 1)
}

/// Starts transfer `id`'s real run straight from `uploaded`, with `options` and `plan` and
/// no dry run: a script's one-shot import. As `begin_real_in` starts one. False when it
/// isn't `uploaded`.
pub async fn begin_direct_in(
    tx: &mut PgConnection,
    id: Uuid,
    options: &Value,
    plan: &Value,
) -> Result<bool, DbError> {
    let started = sqlx::query!(
        r#"UPDATE transfers SET state = 'running', options = $3, plan = $4, counts = '{}',
               progress = '{"pass": "real"}', attempt = attempt + 1, started_at = now(),
               finished_at = NULL, expires_at = NULL
           WHERE tenant_id = $1 AND id = $2 AND state = 'uploaded'"#,
        DEFAULT_TENANT,
        id,
        options,
        plan,
    )
    .execute(tx)
    .await?;
    Ok(started.rows_affected() == 1)
}

/// What an export's file was made with (see `finish_export`).
pub struct Made<'a> {
    pub size: i64,
    pub sha256: &'a [u8],
    pub counts: &'a Value,
    /// The digest of its maker's rights it was read with.
    pub rights: &'a [u8],
}

/// Ends export run `attempt` of transfer `id` done, its file stored as `made` says, kept
/// `keep_days` from now. False when the run no longer owns it (cancelled as it ended, say).
pub async fn finish_export(
    pool: &PgPool,
    id: Uuid,
    attempt: i32,
    made: &Made<'_>,
    keep_days: i32,
) -> Result<bool, DbError> {
    let done = sqlx::query!(
        r#"UPDATE transfers SET state = 'done', size = $4, sha256 = $5, counts = $6,
               rights = $8, finished_at = now(),
               expires_at = now() + make_interval(days => $7)
           WHERE tenant_id = $1 AND id = $2 AND attempt = $3 AND state = 'running'
             AND kind = 'export'"#,
        DEFAULT_TENANT,
        id,
        attempt,
        made.size,
        made.sha256,
        made.counts,
        keep_days,
        made.rights,
    )
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// The digest of its maker's rights export `id` was made with, if it has one.
pub async fn rights(pool: &PgPool, id: Uuid) -> Result<Option<Vec<u8>>, DbError> {
    Ok(sqlx::query_scalar!(
        "SELECT rights FROM transfers WHERE tenant_id = $1 AND id = $2",
        DEFAULT_TENANT,
        id,
    )
    .fetch_optional(pool)
    .await?
    .flatten())
}

/// How many exports `created_by` has waiting or running, counted in `tx` after taking a
/// lock on `created_by`'s exports held until `tx` ends: two counts of one creator's can't
/// both pass before either's export is recorded.
pub async fn exports_under_way_in(tx: &mut PgConnection, created_by: Uuid) -> Result<i64, DbError> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('transfers.export:' || $1::text, 0))",
    )
    .bind(created_by)
    .execute(&mut *tx)
    .await?;
    Ok(sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM transfers
           WHERE tenant_id = $1 AND created_by = $2 AND kind = 'export'
             AND state IN ('uploaded', 'running')"#,
        DEFAULT_TENANT,
        created_by,
    )
    .fetch_one(&mut *tx)
    .await?)
}

/// Starts export transfer `id` from `uploaded`, with `options`: running, its attempt moved
/// on, not expiring while it runs. An export has no pass: nothing may dry-run, run or
/// resume it as an import. False when it isn't `uploaded`.
pub async fn begin_export_in(
    tx: &mut PgConnection,
    id: Uuid,
    options: &Value,
) -> Result<bool, DbError> {
    let started = sqlx::query!(
        r#"UPDATE transfers SET state = 'running', options = $3, plan = '{}', counts = '{}',
               progress = '{}', attempt = attempt + 1, started_at = now(),
               finished_at = NULL, expires_at = NULL
           WHERE tenant_id = $1 AND id = $2 AND state = 'uploaded' AND kind = 'export'"#,
        DEFAULT_TENANT,
        id,
        options,
    )
    .execute(tx)
    .await?;
    Ok(started.rows_affected() == 1)
}
