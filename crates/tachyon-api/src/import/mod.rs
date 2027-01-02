//! Imports (S3, S8): one job kind, `import`, reads a transfer's stored source a row at a
//! time and writes it in fenced batches through the write core, as a dry run that always
//! rolls back or for real.

pub(crate) mod batch;
pub(crate) mod map;
pub(crate) mod plan;
pub(crate) mod read;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::StreamExt as _;
use serde_json::{Value, json};
use sqlx::PgConnection;
use tachyon_db::collections::Collection;
use tachyon_db::jobs::{self, Job, NewJob};
use tachyon_db::transfers::{self, Transfer};
use tachyon_db::{DbError, End, in_tx};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::auth::principal::Principal;
use crate::import::batch::{
    Atomic, BatchEnd, PreparedRow, Run, prepare_rows, write_atomic, write_batch,
};
use crate::import::map::{Mapping, OFFSETLESS, Options, mapping};
use crate::import::read::{Format, ReadError, SourceRow};
use crate::jobs::{Code, JobError, LEASE, keep_leased};
use crate::{ApiError, AppState};

/// The job kind that runs an import, its dry run or its real run.
pub(crate) const KIND: &str = "import";

/// Whether the caller may import into `c` in `mode`: create for `create`, update for
/// `update`, both for `upsert`; either, when the mode isn't chosen yet (an upload, or a
/// transfer before its dry run). Update is judged per document by the write core: here,
/// only that some update is allowed. A key's scopes count, as `allows` counts them.
pub(crate) fn may_import(
    access: &crate::access::Access,
    c: &Collection,
    mode: Option<map::Mode>,
) -> bool {
    let create = access.may_create(c);
    let update = access.allows(tachyon_core::auth::Action::Update, c)
        != tachyon_core::access::Compiled::Deny;
    match mode {
        None => create || update,
        Some(map::Mode::Create) => create,
        Some(map::Mode::Update) => update,
        Some(map::Mode::Upsert) => create && update,
    }
}

/// Whether `c`'s schema lets anyone import into it (S10): a 403 saying so when it doesn't.
/// Users never do.
pub(crate) fn allowed(c: &Collection) -> Result<(), crate::ApiError> {
    match c.schema.allows_import() {
        true => Ok(()),
        false => Err(crate::ApiError::Forbidden(
            "This collection doesn't allow import.".into(),
        )),
    }
}

/// `may_import` by a key's scopes alone, whatever its owner's rules: what an Admin's key
/// must reach to see an import of `slug`.
pub(crate) fn key_may_import(
    access: &crate::access::Access,
    slug: &str,
    mode: Option<map::Mode>,
) -> bool {
    use tachyon_core::auth::Action;
    let create = access.scope(Action::Create, slug).is_ok();
    let update = access.scope(Action::Update, slug).is_ok();
    match mode {
        None => create || update,
        Some(map::Mode::Create) => create,
        Some(map::Mode::Update) => update,
        Some(map::Mode::Upsert) => create && update,
    }
}

/// The mode transfer `t`'s options choose, once it has them.
pub(crate) fn mode_of(t: &Transfer) -> Option<map::Mode> {
    let options = t.options.as_ref()?;
    serde_json::from_value::<Options>(options.clone())
        .ok()
        .map(|o| o.mode)
}

/// How long a batch reads before it writes what it has, however few rows.
const BATCH_READING: Duration = Duration::from_secs(2);
/// The most problems a dry run's plan lists; the ledger holds every one.
const PLAN_PROBLEMS: i64 = 1_000;

/// The one import this server runs at a time [M6]: imports are long and write-heavy, and
/// two workers share a small pool, so a second waits its turn.
#[derive(Clone)]
pub(crate) struct OneAtATime(pub(crate) Arc<tokio::sync::Semaphore>);

impl Default for OneAtATime {
    fn default() -> Self {
        Self(Arc::new(tokio::sync::Semaphore::new(1)))
    }
}

/// How long an import waits for its turn before it's tried again.
pub(crate) const WAIT_TURN: Duration = Duration::from_secs(30);

/// Which run: the dry run, whose batches always roll back, or the real one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pass {
    Dry,
    Real,
}

impl Pass {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Dry => "dry",
            Self::Real => "real",
        }
    }

    /// The state a transfer is in while this pass runs.
    pub(crate) fn running(self) -> &'static str {
        match self {
            Self::Dry => "dry_running",
            Self::Real => "running",
        }
    }
}

/// Queues transfer `t`'s `pass`, in `tx`, as the caller who asked: a new job replaces any
/// pending one of the transfer.
pub(crate) async fn queue(
    tx: &mut PgConnection,
    t: &Transfer,
    pass: Pass,
    created_by: Uuid,
    key_id: Option<Uuid>,
) -> Result<Uuid, DbError> {
    let job = NewJob {
        kind: KIND,
        document_id: None,
        collection_id: None,
        payload: json!({"transfer": t.id, "pass": pass.as_str()}),
        run_at: OffsetDateTime::now_utc(),
        dedupe_key: Some(format!("transfer:{}", t.id)),
        created_by: Some(created_by),
        key_id,
        max_attempts: None,
    };
    let id = jobs::enqueue(tx, &job).await?;
    transfers::set_job_in(tx, t.id, id).await?;
    Ok(id)
}

/// The import job: takes its transfer over, runs its pass from where it left off, and
/// ends the transfer as the run ends. A transfer no longer in its pass's running state
/// (cancelled, say) is left alone.
pub(crate) async fn run(state: &AppState, job: &Job) -> Result<(), JobError> {
    let id = job
        .payload
        .get("transfer")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<Uuid>().ok())
        .ok_or_else(|| JobError::permanent(Code::Invalid, "the job names no transfer"))?;
    let pass = match job.payload.get("pass").and_then(Value::as_str) {
        Some("real") => Pass::Real,
        _ => Pass::Dry,
    };
    // Its turn first, before its lease or its transfer is touched: a wait doesn't spend
    // an attempt, and the transfer's attempt counts runs, not waits.
    let Ok(_turn) = state.imports.0.clone().try_acquire_owned() else {
        return Err(JobError::Postpone { after: WAIT_TURN });
    };
    let leased = keep_leased(state, job, LEASE).await?;
    if leased.lost() {
        return Ok(());
    }
    let outcome = match transfers::take_over(&state.pool, id, pass.running()).await? {
        Some(attempt) => go(state, id, attempt, pass).await,
        None => Ok(()),
    };
    drop(leased);
    outcome?;
    in_tx::<_, JobError>(&state.pool, async |tx| {
        jobs::complete_in(tx, job).await?;
        Ok(End::Commit(()))
    })
    .await
}

/// Why a run stopped short of its end without failing its transfer: another run owns it,
/// it was cancelled, or it's paused.
enum Stopped {
    Lost,
    Paused,
    /// An all-or-nothing run wrote nothing: this many rows were refused.
    Refused(usize),
    /// The run can't go on, for this reason: the transfer fails.
    Ended(String),
}

/// Runs transfer `id`'s `pass` as `attempt`, ending the transfer: reviewed, done, paused or
/// failed. A fault worth another try is the job's `Retry`, the transfer left running for
/// the next attempt to resume.
async fn go(state: &AppState, id: Uuid, attempt: i32, pass: Pass) -> Result<(), JobError> {
    let keep_days = i32::try_from(state.import.keep_days).unwrap_or(i32::MAX);
    let Some(t) = transfers::get(&state.pool, id).await? else {
        return Ok(());
    };
    let fail = async |message: String, line: Option<u32>| -> Result<(), JobError> {
        let mut plan = t.plan.clone().unwrap_or_else(|| json!({}));
        plan["error"] = json!({"message": message, "line": line});
        transfers::finish(
            &state.pool,
            id,
            attempt,
            pass.running(),
            "failed",
            Some(&plan),
            keep_days,
        )
        .await?;
        Ok(())
    };
    let prepared = match setup(state, &t, attempt, pass).await {
        Ok(p) => p,
        Err(Setup::Fail(message)) => return fail(message, None).await,
        Err(Setup::Job(e)) => return Err(e),
    };
    let stopped_at = match read_and_write(state, &t, &prepared).await? {
        Ok(Ok(stopped_at)) => stopped_at,
        Ok(Err(Stopped::Lost)) => return Ok(()),
        Ok(Err(Stopped::Ended(why))) => return fail(why, None).await,
        Ok(Err(Stopped::Refused(n))) => {
            return fail(
                format!("Nothing was written: {n} of the rows were refused."),
                None,
            )
            .await;
        }
        Ok(Err(Stopped::Paused)) => {
            transfers::finish(
                &state.pool,
                id,
                attempt,
                pass.running(),
                "paused",
                None,
                keep_days,
            )
            .await?;
            return Ok(());
        }
        Err(ReadError::Fatal { line, message }) => return fail(message, Some(line)).await,
    };
    let plan = match pass {
        Pass::Real => None,
        Pass::Dry => Some(dry_plan(state, id, &prepared, stopped_at).await?),
    };
    if pass == Pass::Dry {
        // What a dry run costs [M19]: every row written and rolled back.
        let rows = plan.as_ref().and_then(|p| p.get("counts")).cloned();
        tracing::info!(transfer = %id, ?rows, "a dry run wrote and rolled back each row of its file");
    }
    let to = match pass {
        Pass::Dry => "reviewed",
        Pass::Real => "done",
    };
    transfers::finish(
        &state.pool,
        id,
        attempt,
        pass.running(),
        to,
        plan.as_ref(),
        keep_days,
    )
    .await?;
    Ok(())
}

enum Setup {
    Fail(String),
    Job(JobError),
}

impl From<JobError> for Setup {
    fn from(e: JobError) -> Self {
        Self::Job(e)
    }
}

impl From<DbError> for Setup {
    fn from(e: DbError) -> Self {
        Self::Job(e.into())
    }
}

/// Everything a run needs before its first row: its options, collection and mapping, the
/// importer as they are now, and the source stored locally.
pub(crate) struct Prepared {
    pub run: Run,
    pub file: tempfile::NamedTempFile,
    pub gzip: bool,
    pub format: Format,
    pub plan: Value,
}

async fn setup(
    state: &AppState,
    t: &Transfer,
    attempt: i32,
    pass: Pass,
) -> Result<Prepared, Setup> {
    let options: Options = serde_json::from_value(t.options.clone().unwrap_or_default())
        .map_err(|e| Setup::Fail(format!("The import's options can't be read: {e}")))?;
    let c = crate::documents::collection(state, &options.collection)
        .map_err(|_| Setup::Fail("The collection this imports into is gone.".into()))?;
    let plan = t.plan.clone().unwrap_or_else(|| json!({}));
    if schema_changed(&c, &plan) {
        return Err(Setup::Fail(
            "The collection changed since the dry run. Dry-run again.".into(),
        ));
    }
    // Checked here to fail early; each batch reads the importer again [M16].
    Principal::for_job(state, t.created_by, t.key_id)
        .await
        .map_err(|e| Setup::Job(JobError::retry(Code::Fault, format!("{e:?}"))))?
        .ok_or_else(|| Setup::Fail(batch::GONE.into()))?;
    let file = local_copy(state, t, None).await.map_err(Setup::Job)?;
    let (format, gzip) = sniff_file(file.path())
        .await
        .map_err(|e| Setup::Fail(problem_text(e)))?;
    let (columns, delimiter) = columns_of(file.path(), format, gzip, options.delimiter)
        .await
        .map_err(|e| Setup::Fail(problem_text(e)))?;
    // The delimiter the columns were judged with is the one the rows are read with.
    let options = Options {
        delimiter,
        ..options
    };
    let mapping = mapping(&c, &columns, &options.map, state.allow_id_on_create)
        .map_err(|errors| Setup::Fail(plan_errors_text(&errors)))?;
    let tz = match &options.time_zone {
        Some(zone) => jiff::tz::TimeZone::get(zone)
            .map_err(|_| Setup::Fail(format!("\"{zone}\" isn't a time zone.")))?,
        None => jiff::tz::TimeZone::UTC,
    };
    Ok(Prepared {
        run: Run {
            state: state.clone(),
            transfer: t.id,
            attempt,
            pass,
            c,
            options,
            created_by: t.created_by,
            key_id: t.key_id,
            mapping,
            tz,
            format: match format {
                Format::Csv => "csv",
                _ => "json",
            },
        },
        file,
        gzip,
        format,
        plan,
    })
}

/// Whether `c` isn't at the schema version `plan` was judged against [M16, R5].
pub(crate) fn schema_changed(c: &Collection, plan: &Value) -> bool {
    let at = plan
        .get("schemaVersions")
        .and_then(|v| v.get(c.id.to_string()))
        .and_then(Value::as_i64);
    at.is_some_and(|v| v != i64::from(c.schema_version))
}

/// The schema versions a plan for `c` is judged against.
pub(crate) fn schema_versions(c: &Collection) -> Value {
    json!({"schemaVersions": {c.id.to_string(): c.schema_version}})
}

fn problem_text(e: ApiError) -> String {
    let (_, p) = e.problem();
    match p.get("errors").and_then(Value::as_array) {
        Some(errors) => errors
            .iter()
            .filter_map(|e| e.get("message").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join(" "),
        None => p
            .get("detail")
            .and_then(Value::as_str)
            .unwrap_or("The file can't be read.")
            .to_owned(),
    }
}

fn plan_errors_text(errors: &[tachyon_core::FieldError]) -> String {
    errors
        .iter()
        .map(|e| format!("{}: {}", e.path, e.message))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Transfer `t`'s stored file, or its first `range` bytes, in a local spool.
pub(crate) async fn local_copy(
    state: &AppState,
    t: &Transfer,
    range: Option<std::ops::Range<u64>>,
) -> Result<tempfile::NamedTempFile, JobError> {
    let fault = |what: String| JobError::retry(Code::Storage, what);
    let storage = state.media.storages.get(&t.storage).ok_or_else(|| {
        JobError::permanent(
            Code::Storage,
            format!("storage `{}` isn't configured", t.storage),
        )
    })?;
    let range = range.map(|r| r.start..r.end.min(u64::try_from(t.size).unwrap_or(0)));
    let got = storage
        .get_range(&t.key, range)
        .await
        .map_err(|e| fault(format!("can't read a transfer's file: {e}")))?;
    let file = tachyon_media::spool_in(&state.media.temp_dir)
        .map_err(|e| fault(format!("can't spool a transfer's file: {e}")))?;
    let mut out = file.reopen().map_err(|e| fault(e.to_string()))?;
    let mut stream = got.into_stream();
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let next = stream.next().await;
        let done = next.is_none();
        if let Some(chunk) = next {
            buf.extend_from_slice(
                &chunk.map_err(|e| fault(format!("can't read a transfer's file: {e}")))?,
            );
        }
        // Written a megabyte at a time, off the runtime's threads.
        if done || buf.len() >= 1 << 20 {
            let chunk = std::mem::take(&mut buf);
            out = tokio::task::spawn_blocking(move || {
                std::io::Write::write_all(&mut out, &chunk).map(|()| out)
            })
            .await
            .map_err(|e| fault(e.to_string()))?
            .map_err(|e| fault(format!("can't spool a transfer's file: {e}")))?;
        }
        if done {
            return Ok(file);
        }
    }
}

/// The format and gzip of the spooled file at `path`, by its first bytes.
async fn sniff_file(path: &std::path::Path) -> Result<(Format, bool), ApiError> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        let mut head = vec![0; 8 * 1024];
        let mut f = std::fs::File::open(&path).map_err(|e| ApiError::Internal(e.to_string()))?;
        let n = std::io::Read::read(&mut f, &mut head)
            .map_err(|e| ApiError::Internal(e.to_string()))?;
        head.truncate(n);
        read::sniff(&head)
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?
}

/// A source's columns as its preview has them, a CSV's header read with `delimiter` (or
/// the guess) or the keys of a JSON source's first 100 objects, and the delimiter a CSV
/// is read with. 422 when a name holds a NUL character.
pub(crate) async fn columns_of(
    path: &std::path::Path,
    format: Format,
    gzip: bool,
    delimiter: Option<char>,
) -> Result<(Vec<String>, Option<char>), ApiError> {
    let path = path.to_owned();
    let d = read::delimiter_byte(delimiter);
    let preview = tokio::task::spawn_blocking(move || read::preview(&path, format, gzip, d))
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))??;
    let (columns, delimiter) = read::columns_in(&preview);
    // A column's name goes into the stored plan, which Postgres would refuse.
    if columns.iter().any(|c| c.contains('\0')) {
        return Err(ApiError::Validation(vec![tachyon_core::FieldError {
            path: "file".into(),
            message: "A column name in this file holds a NUL character.".into(),
        }]));
    }
    Ok((columns, delimiter))
}

/// The columns of transfer `t`'s file, read from its first 8 MiB with `delimiter` (or the
/// guess), and that delimiter, for options to be judged against before a run starts.
pub(crate) async fn stored_columns(
    state: &AppState,
    t: &Transfer,
    delimiter: Option<char>,
) -> Result<(Vec<String>, Option<char>), ApiError> {
    let file = local_copy(state, t, Some(0..8 << 20))
        .await
        .map_err(|_| ApiError::Unavailable("The import's file can't be read now.".into()))?;
    let (format, gzip) = sniff_file(file.path()).await?;
    columns_of(file.path(), format, gzip, delimiter).await
}

/// Reads the source and writes it a batch at a time from the run's cursor, until the end,
/// a fatal read error (the outer `Err`'s inner one), or a stop; at the end, the row from
/// which a dry run's checks between rows stopped, if they did. An all-or-nothing import
/// takes at most `atomic_rows` rows and `atomic_bytes` of them (P12), and its real run
/// writes them all at once.
async fn read_and_write(
    state: &AppState,
    t: &Transfer,
    p: &Prepared,
) -> Result<Result<Result<Option<u32>, Stopped>, ReadError>, JobError> {
    let cfg = state.import.clone();
    let cursor = t
        .progress
        .pointer("/cursors/write")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let mut read = t.progress.get("read").and_then(Value::as_u64).unwrap_or(0);
    let bytes = Arc::new(AtomicU64::new(0));
    let delimiter = read::delimiter_byte(p.run.options.delimiter).unwrap_or(b',');
    let src = read::source(p.file.path(), p.gzip, cfg.max_file_size, bytes.clone())
        .map_err(|e| JobError::retry(Code::Fault, problem_text(e)))?;
    let rows = read::rows(src, p.format, delimiter, &cfg);
    let (mut rx, budget, reading) = read_ahead(rows, READ_AHEAD_BYTES);
    let mut seen = seen_before(state, t, p, cursor).await?;
    let mut planned = plan::Planned::default();
    let atomic = p.run.options.atomic;
    let mut all: Vec<SourceRow> = Vec::new();
    let mut atomic_bytes = 0u64;
    // Rows over more than one line, counted in the progress, so a run taken over goes on
    // from the count its cursor stands at.
    let mut multiline = t
        .progress
        .get("multiline")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let outcome = loop {
        let mut batch: Vec<SourceRow> = Vec::new();
        let mut started = tokio::time::Instant::now();
        let mut ended = false;
        let mut fatal = None;
        while batch.len() < state.import.batch_rows {
            // An empty batch waits for its first row; from there it reads for at most
            // `BATCH_READING` before it writes.
            let next = match batch.is_empty() {
                true => Ok(rx.recv().await),
                false => {
                    let left = BATCH_READING.saturating_sub(started.elapsed());
                    tokio::time::timeout(left, rx.recv()).await
                }
            };
            // The row's out of the read-ahead: its bytes are free for the next.
            let next = next.map(|got| got.map(|(row, _bytes)| row));
            if let Ok(Some(Ok(row))) = &next {
                atomic_bytes += row.size as u64;
            }
            match next {
                Ok(Some(Ok(row))) if atomic && atomic_bytes > state.import.atomic_bytes => {
                    let n = state.import.atomic_bytes;
                    fatal = Some(ReadError::Fatal {
                        line: row.line,
                        message: format!(
                            "An all-or-nothing import takes at most {n} bytes of rows."
                        ),
                    });
                    break;
                }
                Ok(Some(Ok(row))) if atomic && row.seq as usize > state.import.atomic_rows => {
                    let n = state.import.atomic_rows;
                    fatal = Some(ReadError::Fatal {
                        line: row.line,
                        message: format!("An all-or-nothing import takes at most {n} rows."),
                    });
                    break;
                }
                Ok(Some(Ok(row))) => {
                    read = read.max(u64::from(row.seq));
                    if u64::from(row.seq) > cursor {
                        if batch.is_empty() {
                            started = tokio::time::Instant::now();
                        }
                        multiline += u64::from(row.last_line > row.line);
                        batch.push(row);
                    }
                }
                Ok(Some(Err(e))) => {
                    fatal = Some(e);
                    break;
                }
                Ok(None) => {
                    ended = true;
                    break;
                }
                Err(_) => break,
            }
        }
        if atomic && p.run.pass == Pass::Real {
            all.append(&mut batch);
        }
        if !batch.is_empty() {
            let rows: Vec<PreparedRow> = prepare_rows(&p.run, batch, &mut seen);
            let progress = json!({
                "pass": p.run.pass.as_str(),
                "phase": "write",
                "cursors": {"write": rows.last().map_or(cursor, |r| u64::from(r.seq))},
                "read": read,
                "bytesRead": bytes.load(Ordering::Relaxed),
                "multiline": multiline,
            });
            match write_batch(&p.run, rows, &progress, &mut planned).await? {
                BatchEnd::Committed => {}
                BatchEnd::Stop => break Ok(Err(Stopped::Lost)),
                BatchEnd::Paused => break Ok(Err(Stopped::Paused)),
                BatchEnd::Ended(why) => break Ok(Err(Stopped::Ended(why))),
            }
        }
        if let Some(e) = fatal {
            break Err(e);
        }
        if ended && !all.is_empty() {
            let rows = prepare_rows(&p.run, std::mem::take(&mut all), &mut seen);
            let progress = json!({
                "pass": p.run.pass.as_str(),
                "phase": "write",
                "cursors": {"write": read},
                "read": read,
                "bytesRead": bytes.load(Ordering::Relaxed),
                "multiline": multiline,
            });
            break Ok(match write_atomic(&p.run, rows, &progress).await? {
                Atomic::Written => Ok(None),
                Atomic::Stop => Err(Stopped::Lost),
                Atomic::Paused => Err(Stopped::Paused),
                Atomic::Refused(n) => Err(Stopped::Refused(n)),
                Atomic::Ended(why) => Err(Stopped::Ended(why)),
            });
        }
        if ended {
            // Every row is read: how many there were, for progress to show against.
            let progress = json!({
                "pass": p.run.pass.as_str(),
                "phase": "write",
                "cursors": {"write": read},
                "read": read,
                "total": read,
                "bytesRead": bytes.load(Ordering::Relaxed),
                "multiline": multiline,
            });
            let fenced = in_tx::<_, JobError>(&state.pool, async |tx: &mut PgConnection| {
                let none = json!({});
                let fenced = transfers::fence_in(tx, t.id, p.run.attempt, &progress, &none);
                Ok(End::Commit(fenced.await?))
            })
            .await?;
            break Ok(match fenced {
                true => Ok(planned.stopped_at),
                false => Err(Stopped::Lost),
            });
        }
    };
    drop(rx);
    budget.close();
    let _ = reading.await;
    Ok(outcome)
}

/// Bytes of rows read ahead of the batch being written, counted as each row's raw bytes in
/// the file: its parsed cells take more. A batch itself holds up to `batch_rows` rows of
/// up to `max_row_bytes` each, which those settings size.
const READ_AHEAD_BYTES: usize = 16 << 20;

/// A row as read ahead, with the share of the read-ahead's bytes it holds until dropped.
type Ahead = (
    Result<SourceRow, ReadError>,
    tokio::sync::OwnedSemaphorePermit,
);

/// Reads `rows` on a blocking thread ahead of the writes, never holding more than `budget`
/// bytes of rows not yet taken (a row larger than it, alone): a count of rows would let
/// `max_row_bytes` rows pile up. Close the semaphore once done with the receiver, so a read
/// waiting on it ends.
fn read_ahead(
    rows: impl Iterator<Item = Result<SourceRow, ReadError>> + Send + 'static,
    budget: usize,
) -> (
    tokio::sync::mpsc::UnboundedReceiver<Ahead>,
    Arc<tokio::sync::Semaphore>,
    tokio::task::JoinHandle<()>,
) {
    let sem = Arc::new(tokio::sync::Semaphore::new(budget));
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Ahead>();
    let (held, handle) = (sem.clone(), tokio::runtime::Handle::current());
    let reading = tokio::task::spawn_blocking(move || {
        for row in rows {
            let size = row.as_ref().map_or(0, |r| r.size).clamp(1, budget);
            let n = u32::try_from(size).unwrap_or(u32::MAX);
            let Ok(permit) = handle.block_on(held.clone().acquire_many_owned(n)) else {
                return;
            };
            if tx.send((row, permit)).is_err() {
                return;
            }
        }
    });
    (rx, sem, reading)
}

/// The match keys of the rows a resumed run wrote before `cursor`, as its ledger has them,
/// so a duplicate across the resume point is still told.
async fn seen_before(
    state: &AppState,
    t: &Transfer,
    p: &Prepared,
    cursor: u64,
) -> Result<plan::SeenKeys, JobError> {
    const PAGE: i64 = 1_000;
    let mut seen = plan::SeenKeys::default();
    if cursor == 0 || p.run.options.mode == map::Mode::Create {
        return Ok(seen);
    }
    let cap = state.import.planned_entries;
    let pass = p.run.pass.as_str();
    let mut after: Option<(i32, String)> = None;
    loop {
        let at = after.as_ref().map(|(s, phase)| (*s, phase.as_str()));
        let page = transfers::rows_after(&state.pool, t.id, pass, None, at, PAGE).await?;
        for r in &page {
            if let (Some(key), Some(line)) = (&r.source_key, r.line) {
                seen.see(key, u32::try_from(line).unwrap_or(0), cap);
            }
        }
        match page.last() {
            Some(r) if page.len() as i64 == PAGE => after = Some((r.seq, r.phase.clone())),
            _ => return Ok(seen),
        }
    }
}

/// A finished dry run's plan: what it was judged against, its counts and the first
/// problems, and its notes.
async fn dry_plan(
    state: &AppState,
    id: Uuid,
    p: &Prepared,
    stopped_at: Option<u32>,
) -> Result<Value, JobError> {
    let t = transfers::get(&state.pool, id).await?.ok_or_else(|| {
        JobError::permanent(Code::Fault, "the transfer went while its dry run ended")
    })?;
    let (failed, _) =
        transfers::rows(&state.pool, id, "dry", Some("failed"), 1, PLAN_PROBLEMS).await?;
    let problems: Vec<Value> = failed
        .iter()
        .map(|r| json!({"line": r.line, "key": r.source_key, "notes": r.notes}))
        .collect();
    let offsetless = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM transfer_rows, jsonb_array_elements(notes) AS n
           WHERE transfer_id = $1 AND pass = 'dry' AND n ->> 'code' = $2"#,
        id,
        OFFSETLESS,
    )
    .fetch_one(&state.pool)
    .await
    .map_err(DbError::from)?;
    let mut plan = p.plan.clone();
    plan["counts"] = t.counts.clone();
    plan["problems"] = Value::Array(problems);
    let mut notes = p.run.mapping.notes.clone();
    if let Some(n) = stopped_at {
        notes.push(format!("Checks between rows stopped at row {n}."));
    }
    let multiline = t
        .progress
        .get("multiline")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if multiline > 0 {
        notes.push(format!(
            "{multiline} rows run over more than one line, with a line break in a quoted cell; \
             those over {} lines have a note, in case a quote in them isn't closed.",
            map::MULTILINE_NOTE_LINES
        ));
    }
    plan["multiline"] = json!(multiline);
    plan["notes"] = json!(notes);
    plan["offsetless"] = json!(offsetless);
    plan["columns"] = json!(mapped(&p.run.mapping));
    Ok(plan)
}

/// Where each column went, for the review.
pub(crate) fn mapped(m: &Mapping) -> BTreeMap<String, Option<String>> {
    m.columns
        .iter()
        .map(|(c, p)| (c.clone(), p.as_ref().map(map::FieldPath::dotted)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::read::RowCells;

    fn row(seq: u32) -> Result<SourceRow, ReadError> {
        Ok(SourceRow {
            seq,
            line: seq,
            last_line: seq,
            size: 8,
            cells: RowCells::Csv(Vec::new()),
        })
    }

    #[tokio::test]
    async fn read_ahead_holds_no_more_than_its_bytes() {
        let (mut rx, budget, reading) = read_ahead(vec![row(1), row(2), row(3)].into_iter(), 10);
        let first = rx.recv().await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            rx.try_recv().is_err(),
            "a second 8-byte row doesn't fit in 10"
        );
        drop(first);
        let second = rx.recv().await.unwrap();
        assert_eq!(second.0.unwrap().seq, 2);
        drop(rx);
        budget.close();
        reading.await.unwrap();
    }
}
