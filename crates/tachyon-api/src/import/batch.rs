//! Fenced batches (S3, Postgres): an import's rows written a batch per transaction, with no
//! savepoints; a batch with a refused row replayed in chunks of at most 50, each row in a
//! savepoint; a lock timeout or deadlock replayed row by row. Each transaction starts with
//! the transfer's fence, so a run that lost the transfer writes nothing [M5].

use std::collections::BTreeMap;
use std::sync::Arc;

use jiff::tz::TimeZone;
use serde_json::{Value, json};
use sqlx::PgConnection;
use tachyon_core::FieldError;
use tachyon_core::auth::Action;
use tachyon_db::collections::Collection;
use tachyon_db::transfers::{self, LedgerRow};
use tachyon_db::{DbError, End, in_tx};
use uuid::Uuid;

use crate::access::{Access, Reach};
use crate::auth::principal::Principal;
use crate::documents::paused;
use crate::import::Pass;
use crate::import::map::{ID, Mapping, Mode, OnExisting, Options, STATUS, row_input};
use crate::import::plan::{self, Planned, SeenKeys, key_of};
use crate::import::read::SourceRow;
use crate::jobs::{Code, JobError};
use crate::params::LockCheck;
use crate::versions::{Doc, PublishBody};
use crate::write::{Input, Updated, WriteCtx, WriteOpts, create_in, publish_in, update_in};
use crate::{ApiError, AppState, locks};
use tachyon_core::access::Compiled;

/// Rows a replay writes per transaction, each in a savepoint: under the 64 subtransaction
/// ids a backend caches, with room for the write core's own [M7].
pub(crate) const REPLAY_ROWS: usize = 50;

/// An import's run: who it writes as, where, how, and the transfer attempt it owns.
pub(crate) struct Run {
    pub state: AppState,
    pub transfer: Uuid,
    pub attempt: i32,
    pub pass: Pass,
    pub c: Arc<Collection>,
    pub options: Options,
    /// Who the import writes as: the transfer's creator, and its key, read afresh each
    /// batch [M16].
    pub created_by: Uuid,
    pub key_id: Option<Uuid>,
    pub mapping: Mapping,
    pub tz: TimeZone,
    #[allow(dead_code)]
    pub format: &'static str,
}

/// How a batch ended.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BatchEnd {
    Committed,
    /// The fence failed: another run owns the transfer, or it was cancelled.
    Stop,
    /// The collection's schema changed: the transfer pauses [M6, R5].
    Paused,
    /// The import can't go on, for the reason given (its account or key is gone, or may
    /// no longer import here): the transfer fails.
    Ended(String),
}

/// Why a run ends when its importer's account or key is gone.
pub(crate) const GONE: &str = "The account or key that made this import is gone.";

/// The importer as they are now, their role and key read again, so a change takes effect
/// at the next batch [M16]: or why the import ends, when they're gone or may no longer
/// create in its collection, as the import routes ask.
async fn importer(run: &Run) -> Result<Result<Access, String>, JobError> {
    let fault = |e: ApiError| JobError::retry(Code::Fault, format!("{e:?}"));
    let Some(who) = Principal::for_job(&run.state, run.created_by, run.key_id)
        .await
        .map_err(fault)?
    else {
        return Ok(Err(GONE.into()));
    };
    let access = Access::new(&run.state, who, Reach::Everything)
        .await
        .map_err(fault)?;
    let slug = &run.c.schema.slug;
    // The collection as it is now: its switch may have been turned off mid-import.
    if run
        .state
        .schemas
        .get_by_id(run.c.id)
        .is_some_and(|c| !c.schema.allows_import())
    {
        return Ok(Err(format!("{slug} no longer allows import.")));
    }
    if !crate::import::may_import(&access, &run.c, Some(run.options.mode)) {
        return Ok(Err(format!(
            "The account or key that made this import may no longer import into {slug}."
        )));
    }
    Ok(Ok(access))
}

/// A refusal's detail, for a transfer that fails with it.
fn detail(e: ApiError) -> String {
    let (_, problem) = e.problem();
    problem["detail"]
        .as_str()
        .unwrap_or("The import was refused.")
        .to_owned()
}

/// Holds transfer `transfer`'s next batch just after its fence, before its writes, until
/// `resume` (P5).
#[doc(hidden)]
pub fn pause_next_batch(transfer: Uuid) -> Arc<crate::Pause> {
    crate::documents::pause_next("batch", transfer)
}

/// What a row writes to, once its batch has looked it up.
#[derive(Debug, Clone)]
enum Target {
    Create,
    Update(Uuid),
    /// Matched, and left alone (`onExisting: skip`).
    Skip(Uuid),
    /// Matched nothing the importer may change: the row's error.
    Missing(String),
}

/// A source row made ready to write: its body, or its errors already.
#[derive(Debug, Clone)]
pub(crate) struct PreparedRow {
    pub seq: u32,
    pub line: u32,
    body: Result<Value, Vec<FieldError>>,
    key: Option<String>,
    publish: bool,
    notes: Vec<Value>,
    target: Target,
}

/// What became of a row.
#[derive(Debug, Clone)]
struct Done {
    seq: u32,
    line: u32,
    key: Option<String>,
    outcome: &'static str,
    document: Option<Uuid>,
    notes: Vec<Value>,
    /// The id a dry run's row got in its rolled-back batch, for later batches to plan by.
    planned: Option<Uuid>,
}

/// Why a row didn't write: the row's own refusal, or something that ends the attempt.
enum Fail {
    Row(ApiError, Option<Uuid>),
    /// A lock waited on too long, or a deadlock [M13].
    Lock,
    Paused,
    Fault(JobError),
}

/// `batch` made ready: each row's body, its match key (`id` or the match field's cell), a
/// second row with a match value already seen refused, and `_status` and `id` taken out.
pub(crate) fn prepare_rows(
    run: &Run,
    batch: Vec<SourceRow>,
    seen: &mut SeenKeys,
) -> Vec<PreparedRow> {
    let o = &run.options;
    let cap = run.state.import.planned_entries;
    let matching = o.mode != Mode::Create;
    batch
        .into_iter()
        .map(|row| {
            let (seq, line) = (row.seq, row.line);
            let mut out = PreparedRow {
                seq,
                line,
                body: Ok(Value::Null),
                key: None,
                publish: false,
                notes: Vec::new(),
                target: Target::Create,
            };
            let (mut body, notes) = match row_input(&run.mapping, &row, &run.tz) {
                Ok(ok) => ok,
                Err(errors) => {
                    out.body = Err(errors);
                    return out;
                }
            };
            out.notes = notes
                .into_iter()
                .map(|n| json!({"code": n.code, "message": n.message}))
                .collect();
            let obj = body.as_object_mut().expect("a row's body is an object");
            let id = obj.remove(ID);
            out.publish = obj
                .remove(STATUS)
                .and_then(|s| s.as_str().map(str::to_owned))
                == Some("published".into());
            out.key = match o.match_field.as_deref() {
                Some(ID) => id.as_ref().and_then(key_of),
                Some(f) => obj.get(f).and_then(key_of),
                None => None,
            };
            if let (Some(id), true) = (id, run.state.allow_id_on_create && o.mode == Mode::Create) {
                obj.insert(ID.into(), id);
            }
            let field = o.match_field.clone().unwrap_or_default();
            let column = column_of(&run.mapping, &field).unwrap_or(field.clone());
            match (&out.key, matching) {
                (None, true) => {
                    out.body = Err(vec![FieldError {
                        path: column,
                        message: format!("This row has no {field} to match on."),
                    }]);
                    return out;
                }
                (Some(key), true) => {
                    if let Some(first) = seen.see(&plan::ledger_key(key), line, cap) {
                        out.body = Err(vec![FieldError {
                            path: column,
                            message: plan::duplicate(line, &field, first),
                        }]);
                        return out;
                    }
                }
                _ => {}
            }
            out.body = Ok(body);
            out
        })
        .collect()
}

/// The column that writes field path `path`, and the rest of the path past it: `seo.title`
/// written by column "SEO title" is "SEO title"; `tags.0` by "Tags" is "Tags.0".
fn column_of(m: &Mapping, path: &str) -> Option<String> {
    m.columns.iter().find_map(|(column, p)| {
        let dotted = p.as_ref()?.dotted();
        match path.strip_prefix(&dotted) {
            Some("") => Some(column.clone()),
            Some(rest) if rest.starts_with('.') => Some(format!("{column}{rest}")),
            _ => None,
        }
    })
}

/// Writes one batch of `rows` as `run`, with `progress` as the transfer's cursor once it's
/// in: all at once, else replayed (see the module's note). A dry run's batch always rolls
/// back, its ledger rows written after in a short transaction of their own; `planned` keeps
/// what its earlier batches would have written [M3].
pub(crate) async fn write_batch(
    run: &Run,
    mut rows: Vec<PreparedRow>,
    progress: &Value,
    planned: &mut Planned,
) -> Result<BatchEnd, JobError> {
    let state = &run.state;
    let dry = run.pass == Pass::Dry;
    let now = state.schemas.get(&run.c.schema.slug);
    if now.is_none_or(|c| c.schema_version != run.c.schema_version) {
        return Ok(BatchEnd::Paused);
    }
    // Rebuilt every batch, so a role or key change takes effect at the next one [M16].
    let access = match importer(run).await? {
        Ok(a) => a,
        Err(why) => return Ok(BatchEnd::Ended(why)),
    };
    enum First {
        Stop,
        Replay,
        Lock,
        Paused,
        Ended(String),
        Done(Vec<Done>),
    }
    let first = in_tx::<_, JobError>(&state.pool, async |tx: &mut PgConnection| {
        if !fence(tx, run, progress, &json!({})).await? {
            return Ok(End::Rollback(First::Stop));
        }
        lock_timeout(tx).await?;
        paused("batch", run.transfer).await;
        match lookups(tx, run, &access, &mut rows, planned).await {
            Ok(()) => {}
            Err(Fail::Lock) => return Ok(End::Rollback(First::Lock)),
            Err(Fail::Paused) => return Ok(End::Rollback(First::Paused)),
            Err(Fail::Fault(e)) => return Err(e),
            // Refused before any row: every row would be, so the import ends.
            Err(Fail::Row(e, _)) => return Ok(End::Rollback(First::Ended(detail(e)))),
        }
        let mut done = Vec::with_capacity(rows.len());
        for row in &rows {
            match apply(tx, run, &access, row, planned, dry).await {
                Ok(d) => done.push(d),
                Err(Fail::Row(..)) => return Ok(End::Rollback(First::Replay)),
                Err(Fail::Lock) => return Ok(End::Rollback(First::Lock)),
                Err(Fail::Paused) => return Ok(End::Rollback(First::Paused)),
                Err(Fail::Fault(e)) => return Err(e),
            }
        }
        if run.pass == Pass::Dry {
            return Ok(End::Rollback(First::Done(done)));
        }
        record(tx, run, progress, &done).await?;
        Ok(End::Commit(First::Done(Vec::new())))
    })
    .await?;
    match first {
        First::Stop => Ok(BatchEnd::Stop),
        First::Paused => Ok(BatchEnd::Paused),
        First::Ended(why) => Ok(BatchEnd::Ended(why)),
        First::Done(done) if dry => {
            note_planned(run, planned, &rows, &done);
            dry_record(run, progress, &done).await
        }
        First::Done(_) => Ok(BatchEnd::Committed),
        First::Replay => replay(run, &access, &rows, progress, REPLAY_ROWS, planned).await,
        First::Lock => replay(run, &access, &rows, progress, 1, planned).await,
    }
}

/// How an all-or-nothing import's real run ended.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Atomic {
    Written,
    Stop,
    Paused,
    /// Nothing written: this many rows were refused, each in the ledger.
    Refused(usize),
    /// Nothing written, and the import ends for the reason given, as `BatchEnd::Ended`.
    Ended(String),
}

/// Writes every row of an all-or-nothing import in one fenced transaction with no
/// savepoints [M7]. On the first refused row it rolls back, then checks every row as a dry
/// batch would, so the ledger names each failure (the rest `skipped`, since none was
/// written). Long by design: every row it writes, up to `atomic_rows`, stays locked until
/// the one commit, and others' saves of them wait (each under `lock_timeout`) that long.
pub(crate) async fn write_atomic(
    run: &Run,
    mut rows: Vec<PreparedRow>,
    progress: &Value,
) -> Result<Atomic, JobError> {
    let state = &run.state;
    let access = match importer(run).await? {
        Ok(a) => a,
        Err(why) => return Ok(Atomic::Ended(why)),
    };
    let planned = Planned::default();
    let lock = || {
        JobError::retry(
            Code::Busy,
            "a row waited too long on a lock held by another write",
        )
    };
    let out = in_tx::<_, JobError>(&state.pool, async |tx: &mut PgConnection| {
        if !fence(tx, run, progress, &json!({})).await? {
            return Ok(End::Rollback(Some(Atomic::Stop)));
        }
        lock_timeout(tx).await?;
        paused("batch", run.transfer).await;
        match lookups(tx, run, &access, &mut rows, &planned).await {
            Ok(()) => {}
            Err(Fail::Lock) => return Err(lock()),
            Err(Fail::Paused) => return Ok(End::Rollback(Some(Atomic::Paused))),
            Err(Fail::Fault(e)) => return Err(e),
            Err(Fail::Row(e, _)) => return Ok(End::Rollback(Some(Atomic::Ended(detail(e))))),
        }
        let mut done = Vec::with_capacity(rows.len());
        for row in &rows {
            match apply(tx, run, &access, row, &planned, false).await {
                Ok(d) if d.outcome == "failed" => return Ok(End::Rollback(None)),
                Ok(d) => done.push(d),
                Err(Fail::Row(..)) => return Ok(End::Rollback(None)),
                Err(Fail::Lock) => return Err(lock()),
                Err(Fail::Paused) => return Ok(End::Rollback(Some(Atomic::Paused))),
                Err(Fail::Fault(e)) => return Err(e),
            }
        }
        record(tx, run, progress, &done).await?;
        Ok(End::Commit(Some(Atomic::Written)))
    })
    .await?;
    if let Some(end) = out {
        return Ok(end);
    }
    // Every row checked as a dry batch checks it, nothing kept.
    let mut done = Vec::with_capacity(rows.len());
    for part in rows.chunks(REPLAY_ROWS) {
        let checked = in_tx::<_, JobError>(&state.pool, async |tx: &mut PgConnection| {
            if !fence(tx, run, progress, &json!({})).await? {
                return Ok(End::Rollback(None));
            }
            lock_timeout(tx).await?;
            let mut out = Vec::with_capacity(part.len());
            for row in part {
                let applied = tachyon_db::tx::savepoint(tx, async |tx| {
                    apply(tx, run, &access, row, &planned, true)
                        .await
                        .map_err(Saved::Fail)
                })
                .await;
                out.push(match applied {
                    Ok(d) if d.outcome == "failed" => d,
                    Ok(_) => Done {
                        outcome: "skipped",
                        ..failed(row, Vec::new())
                    },
                    Err(Saved::Fail(Fail::Row(e, id))) => {
                        failed(row, row_notes(run, &access, e, id).await?)
                    }
                    Err(Saved::Fail(Fail::Lock)) => return Err(lock()),
                    Err(Saved::Fail(Fail::Paused)) => return Ok(End::Rollback(None)),
                    Err(Saved::Fail(Fail::Fault(e))) => return Err(e),
                    Err(Saved::Db(e)) => return Err(e.into()),
                });
            }
            Ok(End::Rollback(Some(out)))
        })
        .await?;
        match checked {
            Some(out) => done.extend(out),
            None => return Ok(Atomic::Stop),
        }
    }
    let refused = done.iter().filter(|d| d.outcome == "failed").count();
    let recorded = in_tx::<_, JobError>(&state.pool, async |tx: &mut PgConnection| {
        if !fence(tx, run, progress, &counts(&done)).await? {
            return Ok(End::Rollback(false));
        }
        transfers::insert_rows_in(tx, run.transfer, "real", &ledger(run, &done)).await?;
        Ok(End::Commit(true))
    })
    .await?;
    Ok(match recorded {
        true => Atomic::Refused(refused),
        false => Atomic::Stop,
    })
}

/// Notes in `planned` each row of `rows` a dry batch would have written [M3].
fn note_planned(run: &Run, planned: &mut Planned, rows: &[PreparedRow], done: &[Done]) {
    let cap = run.state.import.planned_entries;
    for d in done {
        let (Some(id), Some(row)) = (d.planned, rows.iter().find(|r| r.seq == d.seq)) else {
            continue;
        };
        if let Ok(body) = &row.body {
            planned.note(&run.c, d.seq, body, row.key.as_deref(), id, cap);
        }
    }
}

/// Replays `rows` in chunks of `chunk`, each its own fenced transaction with each row in a
/// savepoint, so a refused row is recorded as failed and the rest write. A lock trouble in
/// a chunk replays from that chunk row by row; row by row, it's the job's `Retry` [M13].
/// Only each single wait on another's lock stops at `lock_timeout` (5 s): a chunk whose
/// every row waits just short of it holds the rows it already wrote up to `chunk` × 5 s,
/// as a whole batch's transaction can for `batch_rows` × 5 s.
async fn replay(
    run: &Run,
    access: &Access,
    rows: &[PreparedRow],
    progress: &Value,
    chunk: usize,
    planned: &mut Planned,
) -> Result<BatchEnd, JobError> {
    let state = &run.state;
    let dry = run.pass == Pass::Dry;
    for (i, part) in rows.chunks(chunk).enumerate() {
        let mut progress = progress.clone();
        if let Some(last) = part.last() {
            progress["cursors"]["write"] = json!(last.seq);
        }
        enum Chunk {
            Stop,
            Lock,
            Paused,
            Done(Vec<Done>),
        }
        let out = in_tx::<_, JobError>(&state.pool, async |tx: &mut PgConnection| {
            if !fence(tx, run, &progress, &json!({})).await? {
                return Ok(End::Rollback(Chunk::Stop));
            }
            lock_timeout(tx).await?;
            let mut done = Vec::with_capacity(part.len());
            for row in part {
                let applied = tachyon_db::tx::savepoint(tx, async |tx| {
                    apply(tx, run, access, row, planned, dry)
                        .await
                        .map_err(Saved::Fail)
                })
                .await;
                match applied {
                    Ok(d) => done.push(d),
                    Err(Saved::Fail(Fail::Row(e, id))) => {
                        done.push(failed(row, row_notes(run, access, e, id).await?));
                    }
                    Err(Saved::Fail(Fail::Lock)) => return Ok(End::Rollback(Chunk::Lock)),
                    Err(Saved::Fail(Fail::Paused)) => return Ok(End::Rollback(Chunk::Paused)),
                    Err(Saved::Fail(Fail::Fault(e))) => return Err(e),
                    Err(Saved::Db(e)) => return Err(e.into()),
                }
            }
            #[cfg(test)]
            note_subxacts(tx).await;
            if dry {
                return Ok(End::Rollback(Chunk::Done(done)));
            }
            record(tx, run, &progress, &done).await?;
            Ok(End::Commit(Chunk::Done(Vec::new())))
        })
        .await?;
        match out {
            Chunk::Stop => return Ok(BatchEnd::Stop),
            Chunk::Paused => return Ok(BatchEnd::Paused),
            Chunk::Lock if chunk > 1 => {
                let rest = &rows[i * chunk..];
                return Box::pin(replay(run, access, rest, &progress, 1, planned)).await;
            }
            Chunk::Lock => {
                return Err(JobError::retry(
                    Code::Busy,
                    "a row waited too long on a lock held by another write",
                ));
            }
            Chunk::Done(done) if dry => {
                note_planned(run, planned, part, &done);
                if dry_record(run, &progress, &done).await? == BatchEnd::Stop {
                    return Ok(BatchEnd::Stop);
                }
            }
            Chunk::Done(_) => {}
        }
    }
    Ok(BatchEnd::Committed)
}

/// A savepoint's failure: the row's, or the savepoint's own.
enum Saved {
    Fail(Fail),
    Db(DbError),
}

impl From<DbError> for Saved {
    fn from(e: DbError) -> Self {
        Self::Db(e)
    }
}

#[cfg(test)]
thread_local! {
    /// The subtransactions the last replayed chunk's transaction held, and whether they
    /// overflowed the backend's cache, as Postgres counted them just before it ended.
    pub(crate) static SUBXACTS: std::cell::Cell<Option<(i32, bool)>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
thread_local! {
    /// Set, a batch's lookups are refused, as a refusal the write core gave would be.
    pub(crate) static REFUSE_LOOKUPS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
async fn note_subxacts(tx: &mut PgConnection) {
    let got: Option<(i32, bool)> = sqlx::query_as(
        "SELECT s.subxact_count, s.subxact_overflowed
         FROM pg_stat_get_backend_idset() AS b(id), pg_stat_get_backend_subxact(b.id) AS s
         WHERE pg_stat_get_backend_pid(b.id) = pg_backend_pid()",
    )
    .fetch_optional(&mut *tx)
    .await
    .ok()
    .flatten();
    SUBXACTS.with(|s| s.set(got));
}

/// The fence [M5], taking the transfer's row lock: false when this run no longer owns it.
async fn fence(
    tx: &mut PgConnection,
    run: &Run,
    progress: &Value,
    counts: &Value,
) -> Result<bool, JobError> {
    Ok(transfers::fence_in(tx, run.transfer, run.attempt, progress, counts).await?)
}

async fn lock_timeout(tx: &mut PgConnection) -> Result<(), JobError> {
    sqlx::query("SET LOCAL lock_timeout = '5s'")
        .execute(&mut *tx)
        .await
        .map_err(DbError::from)?;
    Ok(())
}

/// How many rows came out each way.
fn counts(done: &[Done]) -> Value {
    let mut n: BTreeMap<&str, u64> = BTreeMap::new();
    for d in done {
        *n.entry(d.outcome).or_default() += 1;
    }
    json!(n)
}

fn ledger(run: &Run, done: &[Done]) -> Vec<LedgerRow> {
    done.iter()
        .map(|d| LedgerRow {
            phase: "write".into(),
            seq: i32::try_from(d.seq).unwrap_or(i32::MAX),
            line: i32::try_from(d.line).ok(),
            source_key: d.key.as_deref().map(plan::ledger_key),
            outcome: d.outcome.into(),
            collection_id: Some(run.c.id),
            document_id: d.document,
            notes: (!d.notes.is_empty()).then(|| Value::Array(d.notes.clone())),
        })
        .collect()
}

/// A real batch's ledger rows and counts, in its transaction.
async fn record(
    tx: &mut PgConnection,
    run: &Run,
    progress: &Value,
    done: &[Done],
) -> Result<(), JobError> {
    transfers::insert_rows_in(tx, run.transfer, run.pass.as_str(), &ledger(run, done)).await?;
    fence(tx, run, progress, &counts(done)).await?;
    Ok(())
}

/// A dry batch's ledger rows and counts, in a short fenced transaction of their own once
/// its writes rolled back.
async fn dry_record(run: &Run, progress: &Value, done: &[Done]) -> Result<BatchEnd, JobError> {
    in_tx::<_, JobError>(&run.state.pool, async |tx: &mut PgConnection| {
        if !fence(tx, run, progress, &counts(done)).await? {
            return Ok(End::Rollback(BatchEnd::Stop));
        }
        transfers::insert_rows_in(tx, run.transfer, "dry", &ledger(run, done)).await?;
        Ok(End::Commit(BatchEnd::Committed))
    })
    .await
}

/// What becomes of an error from the write core.
fn classify(e: ApiError, id: Option<Uuid>) -> Fail {
    let inner = match &e {
        ApiError::Coded { inner, .. } => inner.as_ref(),
        e => e,
    };
    match inner {
        ApiError::Conflict(d) if d == crate::error::TRY_AGAIN => Fail::Lock,
        ApiError::SchemaChanged(_) => Fail::Paused,
        e if Code::of(e) == Code::Fault => {
            Fail::Fault(JobError::retry(Code::Fault, format!("{e:?}")))
        }
        _ => Fail::Row(e, id),
    }
}

fn failed(row: &PreparedRow, notes: Vec<Value>) -> Done {
    Done {
        seq: row.seq,
        line: row.line,
        key: row.key.clone(),
        outcome: "failed",
        document: None,
        notes,
        planned: None,
    }
}

/// A conversion's errors as ledger notes. A message about a field the importer can't read
/// doesn't quote their cell: nothing of a field they can't read is told back to them.
fn cell_notes(run: &Run, access: &Access, errors: &[FieldError]) -> Vec<Value> {
    errors
        .iter()
        .map(|e| {
            let field = run
                .mapping
                .columns
                .iter()
                .find(|(c, _)| {
                    e.path
                        .strip_prefix(c.as_str())
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
                })
                .and_then(|(_, p)| p.as_ref())
                .map(|p| p.dotted());
            let hidden = field.is_some_and(|f| !access.reads(&run.c, &f));
            let message = match hidden {
                true => "This cell can't be read as its field's value.".to_owned(),
                false => e.message.clone(),
            };
            json!({"path": e.path, "message": message})
        })
        .collect()
}

/// A row's refusal as ledger notes: the write core's errors with their field paths turned
/// back into source columns, or its problem's detail. A held lock is named as the lock
/// routes name it; nothing of the document is quoted.
async fn row_notes(
    run: &Run,
    access: &Access,
    e: ApiError,
    id: Option<Uuid>,
) -> Result<Vec<Value>, JobError> {
    let e = match (e, id) {
        (ApiError::Held(user), Some(id)) => {
            let d = Doc {
                c: run.c.clone(),
                id,
            };
            let named = locks::named::<()>(&run.state, access, &d, Err(ApiError::Held(user))).await;
            named.err().unwrap_or(ApiError::Conflict(
                "Someone else is editing this document.".into(),
            ))
        }
        (e, _) => e,
    };
    let (_, problem) = e.problem();
    let notes = match problem.get("errors").and_then(Value::as_array) {
        Some(errors) => errors
            .iter()
            .map(|e| {
                let path = e.get("path").and_then(Value::as_str).unwrap_or_default();
                let path = column_of(&run.mapping, path).unwrap_or_else(|| path.to_owned());
                json!({"path": path, "message": e.get("message").cloned().unwrap_or_default()})
            })
            .collect(),
        None => vec![json!({
            "path": "",
            "message": problem.get("detail").or_else(|| problem.get("title")).cloned().unwrap_or_default(),
            "code": problem.get("code").cloned().unwrap_or(Value::Null),
        })],
    };
    Ok(notes)
}

/// Each row's document: matched by its key for an update or upsert, as the importer reads
/// [M16]; and links given by slug turned into ids.
async fn lookups(
    tx: &mut PgConnection,
    run: &Run,
    access: &Access,
    rows: &mut [PreparedRow],
    planned: &Planned,
) -> Result<(), Fail> {
    let la = access.fresh();
    let ctx = WriteCtx {
        state: &run.state,
        access: &la,
    };
    let c = &run.c;
    let o = &run.options;
    la.write_copy(c).map_err(|e| classify(e, None))?;
    #[cfg(test)]
    if REFUSE_LOOKUPS.with(std::cell::Cell::get) {
        return Err(classify(
            ApiError::Forbidden("Lookups refused.".into()),
            None,
        ));
    }
    if let (Some(field), true) = (&o.match_field, o.mode != Mode::Create) {
        let values: Vec<Value> = rows
            .iter()
            .filter(|r| r.body.is_ok())
            .filter_map(|r| r.key.clone().map(Value::String))
            .collect();
        let found = plan::matches(tx, &ctx, c, field, &values)
            .await
            .map_err(|e| classify(e, None))?;
        for row in rows.iter_mut().filter(|r| r.body.is_ok()) {
            let id = row.key.as_ref().and_then(|k| found.get(k)).copied();
            row.target = match (id, o.mode, o.on_existing) {
                (Some(id), Mode::Upsert, Some(OnExisting::Skip)) => Target::Skip(id),
                (Some(id), _, _) => Target::Update(id),
                (None, Mode::Upsert, _) => Target::Create,
                (None, _, _) => {
                    Target::Missing(format!("No document you can change has this {field}."))
                }
            };
        }
    }
    let mut bodies: Vec<Value> = rows
        .iter_mut()
        .filter_map(|r| r.body.as_mut().ok().map(std::mem::take))
        .collect();
    let errors = plan::resolve_links(tx, &ctx, c, &mut bodies, planned)
        .await
        .map_err(|e| classify(e, None))?;
    let mut back = bodies.into_iter().zip(errors);
    for row in rows.iter_mut() {
        let Ok(body) = &mut row.body else { continue };
        let Some((resolved, mut errors)) = back.next() else {
            break;
        };
        *body = resolved;
        // What an earlier, rolled-back batch planned: a unique value it took is taken, as
        // the database would say, where the database would judge it (what's published).
        let published = !c.schema.drafts() || (o.publish && row.publish);
        if run.pass == Pass::Dry && published {
            for f in tachyon_core::data_fields(&c.schema.fields)
                .iter()
                .filter(|f| f.unique)
            {
                let taken = body.get(&f.name).and_then(key_of);
                if taken.is_some_and(|v| planned.clash(c, &f.name, &v)) {
                    errors.push(FieldError {
                        path: f.name.clone(),
                        message: "must be unique; another document already uses this value".into(),
                    });
                }
            }
        }
        if !errors.is_empty() {
            row.body = Err(errors
                .into_iter()
                .map(|e| FieldError {
                    path: column_of(&run.mapping, &e.path).unwrap_or(e.path),
                    message: e.message,
                })
                .collect());
        }
    }
    Ok(())
}

/// Writes one row through the write core, as a fresh request of the importer's would:
/// created, updated or left unchanged, then published when it asks and they may [M4].
async fn apply(
    tx: &mut PgConnection,
    run: &Run,
    access: &Access,
    row: &PreparedRow,
    planned: &Planned,
    dry: bool,
) -> Result<Done, Fail> {
    let c = &run.c;
    let mut done = Done {
        seq: row.seq,
        line: row.line,
        key: row.key.clone(),
        outcome: "failed",
        document: None,
        notes: row.notes.clone(),
        planned: None,
    };
    let body = match &row.body {
        Ok(body) if dry => without_planned(&c.schema.fields, body.clone(), planned),
        Ok(body) => body.clone(),
        Err(errors) => {
            done.notes = cell_notes(run, access, errors);
            return Ok(done);
        }
    };
    let a = access.fresh();
    let ctx = WriteCtx {
        state: &run.state,
        access: &a,
    };
    let copy = a.write_copy(c).map_err(|e| classify(e, None))?;
    let mut opts = WriteOpts::new(copy);
    opts.skip_unchanged = true;
    opts.dry = dry;
    opts.lock = Some(LockCheck { token: None });
    opts.transfer = Some(run.transfer);
    let (outcome, id) = match &row.target {
        Target::Missing(message) => {
            done.notes = vec![
                json!({"path": column_of(&run.mapping, run.options.match_field.as_deref().unwrap_or_default()), "message": message}),
            ];
            return Ok(done);
        }
        Target::Skip(id) => {
            done.outcome = "skipped";
            done.document = Some(*id);
            return Ok(done);
        }
        Target::Create => {
            let w = create_in(tx, &ctx, c, Input::Json(body), &opts)
                .await
                .map_err(|e| classify(e, None))?;
            ("created", w.doc.id)
        }
        Target::Update(id) => match update_in(tx, &ctx, c, *id, Input::Json(body), &opts)
            .await
            .map_err(|e| classify(e, Some(*id)))?
        {
            Updated::Changed(_) => ("updated", *id),
            Updated::Unchanged(_) => ("unchanged", *id),
        },
    };
    if row.publish && c.schema.drafts() {
        // A key without the publish scope saves a draft, as a role without the right does.
        let may = a.allows(Action::Publish, c) != Compiled::Deny
            && a.scope(Action::Publish, &c.schema.slug).is_ok();
        match (run.options.publish, may) {
            (true, true) => {
                let body = PublishBody {
                    skip_unchanged: true,
                    ..PublishBody::default()
                };
                publish_in(tx, &ctx, c, id, body, &opts)
                    .await
                    .map_err(|e| classify(e, Some(id)))?;
            }
            (true, false) => done.notes.push(json!({
                "code": "draft",
                "message": "Saved as a draft: publishing needs the right to publish.",
            })),
            (false, _) => done.notes.push(json!({
                "code": "draft",
                "message": "Saved as a draft: this import doesn't publish.",
            })),
        }
    }
    done.outcome = match (outcome, dry) {
        ("created", true) => "would_create",
        ("updated", true) => "would_update",
        (o, _) => o,
    };
    done.document = (!dry || outcome != "created").then_some(id);
    done.planned = dry.then_some(id);
    Ok(done)
}

/// `body` without its links to documents only a rolled-back batch wrote: the dry run has
/// judged those against its plan [M3], and the write core can't find them.
/// shortcut: a required link to a planned document then reads as missing in a collection
/// without drafts; judge links against the plan inside the write core if that's reported.
fn without_planned(fields: &[tachyon_core::Field], mut body: Value, planned: &Planned) -> Value {
    fn strip(
        fields: &[tachyon_core::Field],
        obj: &mut serde_json::Map<String, Value>,
        planned: &Planned,
    ) {
        let is_planned = |v: &Value| {
            let id = v.get("value").unwrap_or(v).as_str();
            id.and_then(|s| s.parse::<Uuid>().ok())
                .is_some_and(|id| planned.is_planned(id))
        };
        for f in tachyon_core::data_fields(fields).iter() {
            let gone = match (&f.kind, obj.get_mut(&f.name)) {
                (tachyon_core::FieldKind::Group { fields }, Some(Value::Object(inner))) => {
                    strip(fields, inner, planned);
                    false
                }
                (kind, Some(Value::Array(list))) if kind.link().is_some() => {
                    list.retain(|v| !is_planned(v));
                    false
                }
                (kind, Some(v)) => kind.link().is_some() && is_planned(v),
                (_, None) => false,
            };
            if gone {
                obj.remove(&f.name);
            }
        }
    }
    if let Value::Object(obj) = &mut body {
        strip(fields, obj, planned);
    }
    body
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use sqlx::PgPool;
    use tachyon_db::transfers::NewTransfer;

    use super::*;
    use crate::import::map::mapping;
    use crate::import::read::RowCells;
    use crate::write::tests::{collection, principal, state};

    /// A running import into `products` (title, price) and its run.
    async fn running(pool: &PgPool, dir: &std::path::Path) -> Run {
        let schema = json!({"slug": "products", "fields": [
            {"name": "title", "type": "text"}, {"name": "price", "type": "number"}]});
        let state = state(pool, dir, &[schema]).await;
        let c = collection(&state, "products");
        let who = principal(&state, "ada@example.com", "admin").await;
        let id = Uuid::now_v7();
        let t = NewTransfer {
            id,
            kind: "import",
            format: "json",
            collection_id: Some(c.id),
            storage: "default",
            key: "k",
            filename: "a.json",
            size: 1,
            sha256: &[0; 32],
            created_by: who.identity().unwrap().user_id,
            key_id: None,
        };
        transfers::insert(pool, &t).await.unwrap();
        sqlx::query("UPDATE transfers SET state = 'running', attempt = 1 WHERE id = $1")
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
        let columns = vec!["title".to_owned(), "price".to_owned()];
        let options: Options =
            serde_json::from_value(json!({"collection": "products", "mode": "create"})).unwrap();
        Run {
            state: state.clone(),
            transfer: id,
            attempt: 1,
            pass: Pass::Real,
            c: c.clone(),
            mapping: mapping(&c, &columns, &options.map, false).unwrap(),
            options,
            created_by: who.identity().unwrap().user_id,
            key_id: None,
            tz: TimeZone::UTC,
            format: "json",
        }
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_replayed_batch_never_overflows_the_subtransaction_cache(pool: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        let run = running(&pool, dir.path()).await;
        let id = run.transfer;
        let source: Vec<SourceRow> = (1..=50u32)
            .map(|i| {
                let price = match i {
                    25 => json!("not a number"),
                    i => json!(i),
                };
                let cells = json!({"title": format!("t{i}"), "price": price});
                SourceRow {
                    seq: i,
                    line: i,
                    last_line: i,
                    size: 0,
                    cells: RowCells::Json(cells.as_object().unwrap().clone()),
                }
            })
            .collect();
        let rows = prepare_rows(&run, source, &mut SeenKeys::default());
        SUBXACTS.with(|s| s.set(None));
        let progress = json!({"pass": "real", "cursors": {"write": 50}});
        let end = write_batch(&run, rows, &progress, &mut Planned::default())
            .await
            .unwrap();
        assert_eq!(end, BatchEnd::Committed);
        let (count, overflowed) = SUBXACTS
            .with(std::cell::Cell::get)
            .expect("the batch was replayed");
        assert!(!overflowed, "the subtransaction cache overflowed");
        assert!(count <= 50, "{count} subtransactions");
        let t = transfers::get(&pool, id).await.unwrap().unwrap();
        assert_eq!(t.counts, json!({"created": 49, "failed": 1}));
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_refusal_in_the_lookups_ends_the_import_at_once(pool: PgPool) {
        let dir = tempfile::tempdir().unwrap();
        let run = running(&pool, dir.path()).await;
        let source: Vec<SourceRow> = (1..=3u32)
            .map(|i| {
                let cells = json!({"title": format!("t{i}"), "price": i});
                SourceRow {
                    seq: i,
                    line: i,
                    last_line: i,
                    size: 0,
                    cells: RowCells::Json(cells.as_object().unwrap().clone()),
                }
            })
            .collect();
        let rows = prepare_rows(&run, source, &mut SeenKeys::default());
        let progress = json!({"pass": "real", "cursors": {"write": 3}});
        REFUSE_LOOKUPS.with(|r| r.set(true));
        let end = write_batch(&run, rows, &progress, &mut Planned::default()).await;
        REFUSE_LOOKUPS.with(|r| r.set(false));
        assert_eq!(
            end.unwrap(),
            BatchEnd::Ended("Lookups refused.".into()),
            "no retry, no replay row by row"
        );
        let t = transfers::get(&pool, run.transfer).await.unwrap().unwrap();
        assert_eq!(t.counts, json!({}), "nothing counted");
        let (ledger, _) = transfers::rows(&pool, run.transfer, "real", None, 1, 10)
            .await
            .unwrap();
        assert!(ledger.is_empty(), "nothing in the ledger: {ledger:?}");
        let docs: i64 =
            sqlx::query_scalar("SELECT count(*) FROM documents WHERE collection_id = $1")
                .bind(run.c.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(docs, 0, "nothing written");
    }
}
