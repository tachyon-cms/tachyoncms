//! Jobs that look after stored files: making an image's sizes, deleting the files nothing
//! holds, and an hourly sweep that tries the deletes storage refused for longer than their
//! retries.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool};
use tachyon_core::uploads::{
    ImageFormat, ImageSize, numbered, rename_filenames, rename_sizes, sandboxed,
    suffixed_size_filename,
};
use tachyon_db::collections::Collection;
use tachyon_db::files::{self, Renamed, SizeLock};
use tachyon_db::jobs::{self, Job, NewJob};
use tachyon_db::{DbError, End, in_tx};
use tachyon_media::image::{self as picture, ImageError, Made, Original, SizeOut};
use tachyon_media::storage::Storage;
use time::OffsetDateTime;
use tokio::sync::SemaphorePermit;
use uuid::Uuid;

use crate::jobs::{Code, JobError, LEASE, Leased, keep_leased};
use crate::uploads::Decoding;
use crate::{ApiError, AppState};

/// Makes a file's `imageSizes`. Its payload is `{"file": id}`, its dedupe key
/// `image_sizes:<file id>`.
pub(crate) const IMAGE_SIZES: &str = "image_sizes";

/// Queues the sizes of file `file`, which a document of `c` is taking in `tx`. The job's
/// ID, or `None` when there's nothing to make: `c` has no `imageSizes`, or the file isn't
/// an image they can be made from (an SVG, say).
pub(crate) async fn queue_sizes(
    tx: &mut PgConnection,
    c: &Collection,
    file: Uuid,
) -> Result<Option<Uuid>, DbError> {
    if c.schema
        .upload
        .as_ref()
        .is_none_or(|u| u.image_sizes.is_empty())
    {
        return Ok(None);
    }
    let f = files::get(&mut *tx, file).await?;
    if picture::size_format(&f.mime_type).is_none() {
        return Ok(None);
    }
    jobs::enqueue(tx, &size_job(c.id, file, false))
        .await
        .map(Some)
}

/// The size job of `file`, in collection `collection`; one that `regenerate`s makes every
/// size again, not only those the file doesn't have yet, and drops those its collection
/// no longer has.
fn size_job(collection: Uuid, file: Uuid, regenerate: bool) -> NewJob<'static> {
    let payload = match regenerate {
        true => json!({ "file": file, "regenerate": true }),
        false => json!({ "file": file }),
    };
    NewJob {
        kind: IMAGE_SIZES,
        document_id: None,
        collection_id: Some(collection),
        payload,
        run_at: OffsetDateTime::now_utc(),
        dedupe_key: Some(format!("{IMAGE_SIZES}:{file}")),
        created_by: None,
        key_id: None,
        max_attempts: None,
    }
}

/// How many files one batch of a walk (`files::REGENERATE`) gives a size job.
const REGENERATE_BATCH: i64 = 100;

/// One batch of a collection's walk: queues a size job that makes every size again for each
/// of its next `REGENERATE_BATCH` live images, completes, then queues the next batch from
/// the last of them, all in one transaction. A walk a restart cuts off goes on from its
/// batch; one a newer change replaced (they share a dedupe key) can't complete, and its
/// jobs go with it. Each size job reads the file and the schema as they are when it runs,
/// so a file uploaded, cropped or refocused meanwhile, a new file, keeps its own sizes.
pub(crate) async fn run_regenerate(state: &AppState, job: &Job) -> Result<(), JobError> {
    let collection = job
        .collection_id
        .ok_or_else(|| JobError::permanent(Code::Fault, "the job names no collection"))?;
    let after = match job.payload.get("after") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_str()
                .and_then(|s| s.parse::<Uuid>().ok())
                .ok_or_else(|| {
                    JobError::permanent(Code::Fault, "the payload's `after` isn't a file")
                })?,
        ),
    };
    in_tx(&state.pool, async |tx: &mut PgConnection| {
        // One statement for the batch, not a savepoint per file. A size job queued for one of
        // these files meanwhile (only a restore or a first run does) fails it, and it retries.
        let batch =
            files::regenerate_batch_in(tx, collection, after, REGENERATE_BATCH, |file, mime| {
                picture::size_format(mime).map(|_| size_job(collection, file, true))
            })
            .await
            .map_err(retry)?;
        if !jobs::complete_in(tx, job).await.map_err(retry)? {
            return Ok(End::Rollback(()));
        }
        // Its own key, now this one's done: a newer walk then replaces it too.
        if let Some(last) = batch
            .last()
            .filter(|_| batch.len() as i64 == REGENERATE_BATCH)
        {
            jobs::add(tx, &files::regenerate_job(collection, Some(*last)))
                .await
                .map_err(retry)?;
        }
        Ok(End::Commit(()))
    })
    .await
}

/// Stores again, with the attributes `Storage::put_file` gives them now, the originals of
/// active types on a bucket, which were stored before they were made downloads there. Queued
/// by a migration, for a database that had files, each time those attributes change; an
/// object stored so already is passed over. A run takes a batch of live files after `after`
/// and queues the next batch from the last, as a size walk goes; one cut off goes on from its
/// batch, and storing a file again twice does no harm.
pub(crate) const FILE_ATTRIBUTES: &str = "file_attributes";
const ATTRIBUTES_BATCH: i64 = 50;
/// How many runs of a batch try a file its storage keeps refusing, before it's passed over
/// (and logged) so the walk goes on past it.
const ATTRIBUTE_TRIES: i32 = 5;

/// A walk's cursor: the file its payload's `after` names, or `None` to start from the first.
fn cursor(job: &Job) -> Result<Option<Uuid>, JobError> {
    match job.payload.get("after") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_str()
            .and_then(|s| s.parse::<Uuid>().ok())
            .map(Some)
            .ok_or_else(|| JobError::permanent(Code::Fault, "the payload's `after` isn't a file")),
    }
}

pub(crate) async fn run_attributes(state: &AppState, job: &Job) -> Result<(), JobError> {
    let after = cursor(job)?;
    let batch = files::live_after(&state.pool, after, ATTRIBUTES_BATCH)
        .await
        .map_err(retry)?;
    let leased = keep_leased(state, job, LEASE).await?;
    let grace = time::Duration::try_from(files::PENDING_GRACE).expect("an hour fits");
    for f in &batch {
        if leased.lost() {
            return Ok(());
        }
        // Raster images, audio, video and PDF are served inline as before.
        if !sandboxed(&f.mime_type) {
            continue;
        }
        let Some(storage) = state.media.storages.get(&f.storage) else {
            continue;
        };
        if storage.is_local() {
            continue;
        }
        // One read of a byte, not a download and an upload, for what an earlier walk stored.
        if storage
            .stored_as(&f.key, &f.mime_type)
            .await
            .unwrap_or(false)
        {
            continue;
        }
        // Kept while the file serves it; removed with it should the file go meanwhile. One
        // per key, however often the batch is tried.
        let mut conn = state.pool.acquire().await.map_err(retry)?;
        let at = OffsetDateTime::now_utc() + grace;
        files::queue_key_cleanup_once(&mut conn, storage.name(), &f.key, at)
            .await
            .map_err(retry)?;
        drop(conn);
        let size = u64::try_from(f.filesize).unwrap_or_default();
        let dir = &state.media.temp_dir;
        let stored = async {
            match crate::uploads::download(storage, &f.key, dir, &f.filename, size, false).await {
                Ok(Some(spool)) => storage
                    .put_file(&f.key, spool.file.path(), &f.mime_type)
                    .await
                    .map(|_| ()),
                // Bigger than it was checked at, or gone: nothing of it to store again.
                Ok(None) => Ok(()),
                Err(e) if e.is_not_found() => Ok(()),
                Err(e) => Err(e),
            }
        };
        if let Err(error) = stored.await {
            if job.attempts < ATTRIBUTE_TRIES {
                return Err(storage_fault(error));
            }
            tracing::error!(file = %f.id, storage = storage.name(), attempts = job.attempts, %error, "gave up storing a file again as a download; its bucket URL still serves it inline");
        }
        // A put that outlasted the grace, for a file released meanwhile, would leave its
        // object behind: looked at again now, and kept while the file serves it.
        let mut conn = state.pool.acquire().await.map_err(retry)?;
        let now = OffsetDateTime::now_utc();
        files::queue_key_cleanup_once(&mut conn, storage.name(), &f.key, now)
            .await
            .map_err(retry)?;
    }
    drop(leased);
    in_tx(&state.pool, async |tx: &mut PgConnection| {
        if !jobs::complete_in(tx, job).await.map_err(retry)? {
            return Ok(End::Rollback(()));
        }
        if let Some(last) = batch
            .last()
            .filter(|_| batch.len() as i64 == ATTRIBUTES_BATCH)
        {
            let next = NewJob {
                kind: FILE_ATTRIBUTES,
                document_id: None,
                collection_id: None,
                payload: json!({ "after": last.id }),
                run_at: OffsetDateTime::now_utc(),
                dedupe_key: Some(FILE_ATTRIBUTES.into()),
                created_by: None,
                key_id: None,
                // Past each file it can't store again (`ATTRIBUTE_TRIES`); these attempts are
                // for the database.
                max_attempts: Some(files::CLEANUP_ATTEMPTS),
            };
            jobs::add(tx, &next).await.map_err(retry)?;
        }
        Ok(End::Commit(()))
    })
    .await
}

/// Hashes the live files stored before files had hashes, and writes both hashes (the bytes
/// as first sent are gone: the stored ones stand for them) into each file's row and every
/// copy holding it, without a new `updated_at` or version. Queued by the migration that added
/// them; walks as `run_attributes` does, a batch a run. Each file is downloaded and hashed
/// first, then written in one short transaction of its own, so a cut leaves it whole or
/// untouched. A file a user's write holds is left for a later walk; one whose object is gone
/// is passed over at once, unless every object of the batch is (a wrong bucket or an
/// unmounted volume, more likely than a library lost whole), and one storage keeps refusing
/// or answers short after `HASH_TRIES` runs.
pub(crate) const HASH_FILES: &str = "hash_files";
const HASH_BATCH: i64 = 50;
const HASH_TRIES: i32 = 5;

pub(crate) async fn run_hashes(state: &AppState, job: &Job) -> Result<(), JobError> {
    let after = cursor(job)?;
    // What the walk did before this batch, for the line it logs when it ends. A lower bound:
    // what a run hashed before it failed and was retried is out of the batch, and uncounted.
    let so_far = |k: &str| job.payload.get(k).and_then(Value::as_i64).unwrap_or(0);
    let (mut hashed, mut skipped) = (so_far("hashed"), so_far("skipped"));
    let batch = files::hashes_after(&state.pool, after, HASH_BATCH)
        .await
        .map_err(retry)?;
    let leased = keep_leased(state, job, LEASE).await?;
    let mut missing = Vec::new();
    for f in &batch {
        if leased.lost() {
            return Ok(());
        }
        let hex = match hash_of(state, f).await {
            Ok(hex) => hex,
            Err((gone, error)) if gone => {
                missing.push((f, error));
                continue;
            }
            Err((_, error)) if job.attempts < HASH_TRIES => return Err(storage_fault(error)),
            Err((_, error)) => {
                skip(state, job, f, &error).await?;
                skipped += 1;
                continue;
            }
        };
        let filled = in_tx::<_, JobError>(&state.pool, async |tx: &mut PgConnection| {
            Ok(
                match files::lock_for_size_in(tx, f.collection_id, f.id)
                    .await
                    .map_err(retry)?
                {
                    // Hashed since the batch was read (a new upload's hashes, say): kept as
                    // they are.
                    SizeLock::Live { file, .. } if file.stored_sha256.is_some() => {
                        End::Commit(false)
                    }
                    SizeLock::Live { .. } => {
                        files::fill_hashes_in(tx, f.id, &hex).await.map_err(retry)?;
                        End::Commit(true)
                    }
                    SizeLock::Released => End::Commit(false),
                    // A user's write holds it: rolled back, so it goes on; a later walk hashes it.
                    SizeLock::Busy | SizeLock::Moved => End::Rollback(false),
                },
            )
        })
        .await?;
        if filled {
            hashed += 1;
        }
    }
    if !missing.is_empty() && missing.len() == batch.len() && job.attempts < HASH_TRIES {
        let (f, error) = &missing[0];
        return Err(storage_fault(format!(
            "every file of the batch is missing from storage, `{}`'s too: {error}",
            f.storage
        )));
    }
    for (f, error) in &missing {
        skip(state, job, f, error).await?;
        skipped += 1;
    }
    drop(leased);
    in_tx(&state.pool, async |tx: &mut PgConnection| {
        if !jobs::complete_in(tx, job).await.map_err(retry)? {
            return Ok(End::Rollback(()));
        }
        match batch.last().filter(|_| batch.len() as i64 == HASH_BATCH) {
            Some(last) => {
                let next =
                    hash_walk(json!({ "after": last.id, "hashed": hashed, "skipped": skipped }));
                jobs::add(tx, &next).await.map_err(retry)?;
            }
            None => tracing::info!("hashed {hashed} files ({skipped} skipped)"),
        }
        Ok(End::Commit(()))
    })
    .await
}

/// Passes over file `f`, which the walk can't read, for good.
async fn skip(
    state: &AppState,
    job: &Job,
    f: &files::FileRow,
    error: &str,
) -> Result<(), JobError> {
    tracing::warn!(file = %f.id, storage = %f.storage, attempts = job.attempts, %error, "passed over a file the hash walk can't read");
    files::skip_hash(&state.pool, f.id).await.map_err(retry)
}

/// A `hash_files` walk with `payload`.
fn hash_walk(payload: Value) -> NewJob<'static> {
    NewJob {
        kind: HASH_FILES,
        document_id: None,
        collection_id: None,
        payload,
        run_at: OffsetDateTime::now_utc(),
        dedupe_key: Some(HASH_FILES.into()),
        created_by: None,
        key_id: None,
        // Past each file it can't read (`HASH_TRIES`); these attempts are for the database.
        max_attempts: Some(files::CLEANUP_ATTEMPTS),
    }
}

/// Queues a walk from the start when files are left unhashed and none is pending: one cut
/// short (failed on an older replica as an unknown kind, or out of attempts) never resumes
/// otherwise. Whether it queued one. Run at start and then on `keep_requeuing_hashes`'s tick.
pub async fn requeue_hashes(pool: &PgPool) -> Result<bool, DbError> {
    // Two replicas racing between these checks and the add is benign: the unique index decides.
    // Pending first: a walk that ends between the checks leaves the files check fresh. The
    // other way round, files a walk hashed just before ending still read as left, and a walk
    // is queued for nothing.
    if jobs::pending_key(pool, HASH_FILES).await?.is_some() || !files::any_unhashed(pool).await? {
        return Ok(false);
    }
    jobs::add_once(
        &mut *pool.acquire().await?,
        &hash_walk(json!({ "after": null })),
    )
    .await
}

/// How often a running server checks again for files left unhashed with no walk pending:
/// during a rolling deploy an older replica can fail the walk, or store files without
/// hashes, after this one started, and an operator can clear `hash_skipped_at`.
pub const REQUEUE_HASHES_EVERY: std::time::Duration = std::time::Duration::from_secs(600);

/// `requeue_hashes` now and every `every` after, until `pool` closes: a task left holding
/// it would keep its connections' slots taken.
pub async fn keep_requeuing_hashes(pool: PgPool, every: std::time::Duration) {
    let mut tick = tokio::time::interval(every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            () = pool.close_event() => return,
        }
        if let Err(error) = requeue_hashes(&pool).await {
            tracing::warn!(%error, "couldn't check for files left unhashed");
        }
    }
}

/// The SHA-256 of file `f`'s stored bytes, streamed down from its storage. Failing, whether
/// the object is missing, and why.
async fn hash_of(state: &AppState, f: &files::FileRow) -> Result<String, (bool, String)> {
    let Some(storage) = state.media.storages.get(&f.storage) else {
        return Err((
            false,
            format!("no storage named `{}` is configured", f.storage),
        ));
    };
    let dir = &state.media.temp_dir;
    match crate::uploads::download(storage, &f.key, dir, &f.filename, u64::MAX, true).await {
        // A read cut short hashes the wrong bytes: retried like any storage error.
        Ok(Some(spool)) if i64::try_from(spool.len).ok() != Some(f.filesize) => Err((
            false,
            format!("got {} bytes, not the {} stored", spool.len, f.filesize),
        )),
        Ok(Some(spool)) => spool
            .sha256
            .ok_or_else(|| (false, "the download wasn't hashed".into())),
        Ok(None) => Err((false, "the object is too big to download".into())),
        Err(e) => Err((e.is_not_found(), e.to_string())),
    }
}

fn released() -> JobError {
    JobError::permanent(Code::DocumentDeleted, "file released")
}

/// The key of `name` in the directory of `key`, where a file's sizes sit.
fn beside(key: &str, name: &str) -> String {
    match key.rsplit_once('/') {
        Some((dir, _)) => format!("{dir}/{name}"),
        None => name.to_owned(),
    }
}

/// How often a size's write goes round again because a restore renamed the file under
/// it, before the job retries.
const STORE_TRIES: usize = 5;

/// How long after its last size the job's verify run looks for each size's objects: past
/// the longest a `{"keys"}` cleanup's delete can still be landing (`DELETE_TIMEOUT`).
const VERIFY_AFTER: std::time::Duration = std::time::Duration::from_secs(60);

/// Makes each of the file's sizes its row doesn't have yet from its stored original,
/// decoded once, all of them before any is stored. Each size's objects are stored with
/// nothing locked (a cleanup queued first in case nothing records them), then it's written
/// everywhere the file is described (`fill_size_in`) in a transaction of its own, the last
/// one completing the job and queuing a verify run (`{"file", "verify": true}`) that makes
/// again any size whose objects have gone. A size that can't be made is written as skipped
/// and logged. A run that lost its lease stops before its next size. A file deleted or
/// released meanwhile fails it for good; one a user's write or a schema change holds defers
/// it; storage and database errors retry it.
pub(crate) async fn run_sizes(state: &AppState, job: &Job) -> Result<(), JobError> {
    let id = file_of(job)?;
    let verify = job.payload.get("verify") == Some(&Value::Bool(true));
    let regenerate = job.payload.get("regenerate") == Some(&Value::Bool(true));
    let file = match files::get(&state.pool, id).await {
        Ok(f) if f.state == "live" => f,
        // Nothing left to verify.
        Ok(_) | Err(DbError::NotFound) if verify => return complete(state, job, None).await,
        Ok(_) | Err(DbError::NotFound) => return Err(released()),
        Err(e) => return Err(retry(e)),
    };
    // The document's, not the row's: a focal edit makes a new file for the copy it edits,
    // and the row keeps the point the file was created with. Read before the lease, which
    // holds a connection of its own, so a run never waits on a second.
    let focal = files::focal_of(&state.pool, id).await.map_err(retry)?;
    let leased = keep_leased(state, job, LEASE).await?;
    // Already taken over: the run that took it is the one that counts.
    if leased.lost() {
        return Ok(());
    }
    let c = state.schemas.get_by_id(file.collection_id);
    let upload = c.as_ref().and_then(|c| c.schema.upload.clone());
    let format = picture::size_format(&file.mime_type);
    let (Some(c), Some(u), Some(format)) = (c, upload, format) else {
        drop(leased);
        return complete(state, job, None).await;
    };
    let storage = storage(state, &file.storage)?;
    let mut todo: Vec<&ImageSize> = Vec::new();
    for s in &u.image_sizes {
        let entry = file.sizes.get(&s.name).filter(|e| !e.is_null());
        let wanted = match entry {
            _ if regenerate => true,
            // Those an earlier run made are kept.
            Some(_) if !verify => false,
            None => !verify,
            Some(e) => missing(storage, &file.key, e).await?,
        };
        if wanted {
            todo.push(s);
        }
    }
    if todo.is_empty() && regenerate {
        // No sizes left to make: only those the collection dropped go.
        drop(leased);
        return in_tx(&state.pool, async |tx: &mut PgConnection| {
            let file = locked(tx, &c, id).await?;
            forget_stale(tx, storage, &file.key, id, &u.image_sizes).await?;
            Ok(match jobs::complete_in(tx, job).await.map_err(retry)? {
                true => End::Commit(()),
                false => End::Rollback(()),
            })
        })
        .await;
    }
    if todo.is_empty() {
        drop(leased);
        return complete(state, job, None).await;
    }
    let cap = picture::cap(&u, state.media.max_pixels);
    let original = {
        // No bigger than the row says it is: what was stored is what was checked.
        let size = u64::try_from(file.filesize).unwrap_or_default();
        let fetched = crate::uploads::download(
            storage,
            &file.key,
            &state.media.temp_dir,
            &file.filename,
            size,
            false,
        )
        .await
        .map_err(storage_fault)?
        .ok_or_else(|| {
            JobError::permanent(
                Code::Storage,
                format!(
                    "the stored original of `{}` is bigger than the {size} bytes it was",
                    file.id
                ),
            )
        })?
        .file;
        open(fetched.path(), cap, u.with_metadata).await?
    };
    let focal = u.focal_point.then_some(focal);
    // Every size is made, into files, before any is stored: the decoded original and its
    // permits are given back before the job waits on storage or the database.
    let mut made = Vec::with_capacity(todo.len());
    for size in &todo {
        let m = match &original {
            Ok(o) => make(o.clone(), &file.filename, size, focal, format, cap, state).await?,
            Err(e) => Made::Failed(e.clone()),
        };
        made.push(match m {
            Made::Size(m) => Some(m),
            Made::Skipped => None,
            Made::Failed(error) => {
                tracing::error!(file = %id, size = %size.name, %error, "a size can't be made from this image; it's left empty");
                None
            }
        });
    }
    drop(original);
    let mut write = Write {
        state,
        storage,
        c: &c,
        job,
        sizes: &u.image_sizes,
        filename: file.filename.clone(),
        key: file.key.clone(),
        known: known(&file.sizes.0),
        lease: Some(leased),
        // A first run always verifies what it, or a run before it, stored.
        verify_after: !verify,
        regenerate,
    };
    for (i, (size, made)) in todo.iter().zip(&made).enumerate() {
        if write.lease.as_ref().is_some_and(Leased::lost) {
            return Ok(());
        }
        if !write
            .size(id, &size.name, made.as_ref(), i + 1 == todo.len())
            .await?
        {
            return Ok(());
        }
    }
    Ok(())
}

/// Whether any object size entry `e` names, in the directory of `key`, is gone.
async fn missing(storage: &Storage, key: &str, e: &Value) -> Result<bool, JobError> {
    let mut names: Vec<&str> = e
        .get("filename")
        .and_then(Value::as_str)
        .into_iter()
        .collect();
    names.extend(
        e.get("formats")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(Map::values)
            .filter_map(|f| f.get("filename")?.as_str()),
    );
    for name in names {
        match storage.head(&beside(key, name)).await {
            Ok(_) => {}
            Err(e) if e.is_not_found() => return Ok(true),
            Err(e) => return Err(storage_fault(e)),
        }
    }
    Ok(false)
}

fn file_of(job: &Job) -> Result<Uuid, JobError> {
    job.payload
        .get("file")
        .and_then(Value::as_str)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| JobError::permanent(Code::Fault, "the payload names no file"))
}

/// An original decoded for its sizes, holding a `decodes` permit for as long as any of
/// its sizes is being made from it, a blocking task's included. The job drops it once
/// they're all made, before it stores any.
struct Opened {
    original: Original,
    _decoding: Decoding,
    _job: SemaphorePermit<'static>,
}

/// The image at `path` decoded on a blocking thread, or why it can't be (each of its sizes
/// is then left empty). A file that can't be read retries.
async fn open(
    path: &Path,
    cap: u64,
    keep_metadata: bool,
) -> Result<Result<Arc<Opened>, ImageError>, JobError> {
    let job = crate::uploads::job_decodes()
        .acquire()
        .await
        .expect("the job_decodes semaphore is never closed");
    let permit = Decoding::permit().await;
    let path = path.to_owned();
    let opened = tokio::task::spawn_blocking(move || {
        let decoding = Decoding::running(permit);
        Original::open(&path, cap, keep_metadata).map(|original| {
            Arc::new(Opened {
                original,
                _decoding: decoding,
                _job: job,
            })
        })
    })
    .await
    .map_err(|e| retry(format!("decoding the original failed: {e}")))?;
    match opened {
        Err(ImageError::Internal(e)) => Err(retry(e)),
        other => Ok(other),
    }
}

/// `size` made from `original` on a blocking thread. What it makes is deleted when the
/// result drops, there too should this be dropped meanwhile. Only files that couldn't be
/// written retry.
async fn make(
    original: Arc<Opened>,
    filename: &str,
    size: &ImageSize,
    focal: Option<(f32, f32)>,
    format: ImageFormat,
    cap: u64,
    state: &AppState,
) -> Result<Made, JobError> {
    let (filename, size) = (filename.to_owned(), size.clone());
    let out_dir = state.media.temp_dir.clone();
    tokio::task::spawn_blocking(move || {
        original
            .original
            .make(&filename, &size, focal, format, cap, &out_dir)
    })
    .await
    .map_err(|e| retry(format!("making a size failed: {e}")))?
    .map_err(retry)
}

/// Each stored object of `sizes` (a file's) by name: the size it belongs to and its entry.
fn known(sizes: &Map<String, Value>) -> HashMap<String, (String, Value)> {
    let mut out = HashMap::new();
    for (size, entry) in sizes {
        let mut add = |e: &Value| {
            if let Some(name) = e.get("filename").and_then(Value::as_str) {
                out.insert(name.to_owned(), (size.clone(), e.clone()));
            }
        };
        add(entry);
        for f in entry
            .get("formats")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(Map::values)
        {
            add(f);
        }
    }
    out
}

/// What a run writes its sizes with.
struct Write<'a> {
    state: &'a AppState,
    storage: &'a Storage,
    c: &'a Collection,
    job: &'a Job,
    /// The collection's `imageSizes`, to tell whether two sizes make the same image.
    sizes: &'a [ImageSize],
    /// The file's name, as it was last seen locked.
    filename: String,
    key: String,
    known: HashMap<String, (String, Value)>,
    /// Dropped before the last size completes the job.
    lease: Option<Leased>,
    /// Whether the last size queues a verify run: always for a first run, and for a verify
    /// run once it has stored anything.
    verify_after: bool,
    /// Whether the last size drops what the collection's sizes no longer use.
    regenerate: bool,
}

impl Write<'_> {
    /// Whether sizes `a` and `b` make the same image from one original: alike in all but
    /// their names.
    fn same(&self, a: &str, b: &str) -> bool {
        let config = |n: &str| {
            self.sizes.iter().find(|s| s.name == n).map(|s| ImageSize {
                name: String::new(),
                ..s.clone()
            })
        };
        config(a).is_some() && config(a) == config(b)
    }

    /// Stores size `name` of file `id` as `made` (`None`: skipped or failed) and writes it
    /// in, completing the job when it's the `last`. False when the run lost the job.
    async fn size(
        &mut self,
        id: Uuid,
        name: &str,
        made: Option<&SizeOut>,
        last: bool,
    ) -> Result<bool, JobError> {
        let pool = &self.state.pool;
        // Made again (a verify run), its own objects don't count as another size's.
        let had: Vec<String> = self
            .known
            .iter()
            .filter(|(_, (owner, _))| owner == name)
            .map(|(n, _)| n.clone())
            .collect();
        self.known.retain(|_, (owner, _)| owner != name);
        for _ in 0..STORE_TRIES {
            let (entry, objects) = match made {
                // The reference's shape for a size it skips.
                None => (
                    json!({"width": null, "height": null, "mimeType": null, "filesize": null,
                           "filename": null}),
                    Vec::new(),
                ),
                Some(m) => {
                    let (entry, objects) = self.shared(name, named(m, name, &self.filename));
                    self.apart(id, entry, objects, &had).await?
                }
            };
            let keys: Vec<String> = objects
                .iter()
                .map(|(n, _, _)| beside(&self.key, n))
                .collect();
            if !keys.is_empty() {
                // Committed before anything is stored: should no write below record them,
                // this removes the objects, a crash's included.
                let grace = time::Duration::try_from(files::PENDING_GRACE).expect("an hour fits");
                let mut conn = pool.acquire().await.map_err(retry)?;
                let at = OffsetDateTime::now_utc() + grace;
                files::queue_key_cleanup(&mut conn, self.storage.name(), &keys, at)
                    .await
                    .map_err(retry)?;
                drop(conn);
                for (key, (_, path, mime)) in keys.iter().zip(&objects) {
                    self.storage
                        .put_file(key, path, mime)
                        .await
                        .map_err(storage_fault)?;
                }
                self.verify_after = true;
            }
            let names: Vec<String> = objects.iter().map(|(n, _, _)| n.clone()).collect();
            // None: go round again; Some(false): the run lost the job.
            let round = in_tx::<_, JobError>(pool, async |tx: &mut PgConnection| {
                let file = locked(tx, self.c, id).await?;
                // Renamed by a restore since: stored again under the new names.
                if file.filename != self.filename {
                    self.filename = file.filename;
                    return Ok(End::Rollback(None));
                }
                // The numbering lock after the rows, in the order `files` sets out, only tried: a
                // restore holding it may lock these rows next.
                if !files::try_numbering_lock_in(tx, id).await.map_err(retry)? {
                    return Err(JobError::defer(
                        Code::Busy,
                        "a restore was numbering its files as a size was written",
                    ));
                }
                // Taken since they were picked: stored again under free ones.
                if !files::names_taken_in(tx, id, &names)
                    .await
                    .map_err(retry)?
                    .is_empty()
                {
                    return Ok(End::Rollback(None));
                }
                files::fill_size_in(tx, id, name, &entry, &names)
                    .await
                    .map_err(retry)?;
                if last {
                    if self.regenerate {
                        forget_stale(tx, self.storage, &self.key, id, self.sizes).await?;
                    }
                    drop(self.lease.take());
                    if !jobs::complete_in(tx, self.job).await.map_err(retry)? {
                        return Ok(End::Rollback(Some(false)));
                    }
                    // A `{"keys"}` cleanup that decided before this commit may yet take an
                    // object stored above; the verify run, due once its delete can't still be
                    // landing, makes again what's gone.
                    if self.verify_after {
                        let after = time::Duration::try_from(VERIFY_AFTER).expect("a minute fits");
                        let verify = NewJob {
                            kind: IMAGE_SIZES,
                            document_id: None,
                            collection_id: Some(self.c.id),
                            payload: json!({ "file": id, "verify": true }),
                            run_at: OffsetDateTime::now_utc() + after,
                            // Its own key: sharing the size job's, either would cancel the other.
                            dedupe_key: Some(format!("{IMAGE_SIZES}_verify:{id}")),
                            created_by: None,
                            key_id: None,
                            max_attempts: None,
                        };
                        // One already running may have looked before these objects were
                        // stored, so it isn't cancelled (it would never finish) nor relied on:
                        // this job waits for it, then queues its own.
                        if !jobs::replace_queued(tx, &verify).await.map_err(retry)? {
                            return Err(JobError::defer(
                                Code::Busy,
                                "the file's verify run was running as its last size was written",
                            ));
                        }
                    }
                }
                Ok(End::Commit(Some(true)))
            })
            .await?;
            match round {
                None => continue,
                Some(false) => return Ok(false),
                Some(true) => {}
            }
            self.known
                .extend(known(&Map::from_iter([(name.to_owned(), entry)])));
            return Ok(true);
        }
        Err(retry(
            "the file kept being renamed while its size was written",
        ))
    }

    /// `named`'s entry and objects for size `size`. An object another size of the file
    /// already stores under the same name is left out and its entry taken from that size's
    /// when the two make the same image; otherwise each of this size's names gets its
    /// name as a suffix, so neither overwrites the other.
    fn shared(
        &self,
        size: &str,
        (mut entry, mut objects): (Value, Vec<(String, PathBuf, String)>),
    ) -> (Value, Vec<(String, PathBuf, String)>) {
        let clash = |n: &str| self.known.get(n).filter(|(owner, _)| owner != size);
        if objects
            .iter()
            .any(|(n, _, _)| clash(n).is_some_and(|(owner, _)| !self.same(owner, size)))
        {
            let mut rename = |e: &mut Value| {
                if let Some(n) = e.get("filename").and_then(Value::as_str) {
                    e["filename"] = suffixed_size_filename(n, size).into();
                }
            };
            rename(&mut entry);
            if let Some(Value::Object(formats)) = entry.get_mut("formats") {
                formats.values_mut().for_each(&mut rename);
            }
            for (n, _, _) in &mut objects {
                *n = suffixed_size_filename(n, size);
            }
            return (entry, objects);
        }
        let take = |e: &mut Value| {
            if let Some((_, k)) = e.get("filename").and_then(Value::as_str).and_then(clash) {
                *e = k.clone();
            }
        };
        take(&mut entry);
        if let Some(Value::Object(formats)) = entry.get_mut("formats") {
            formats.values_mut().for_each(take);
        }
        objects.retain(|(n, _, _)| clash(n).is_none());
        (entry, objects)
    }

    /// `entry` and `objects` of a size of file `id` with each object's name numbered
    /// (`a-640x400-1.webp`), at the first number free for all, when another file is
    /// already served under one: the file route would serve either for it. A size made
    /// again keeps the number it `had` while that's free, so its URLs don't change.
    async fn apart(
        &self,
        id: Uuid,
        mut entry: Value,
        mut objects: Vec<(String, PathBuf, String)>,
        had: &[String],
    ) -> Result<(Value, Vec<(String, PathBuf, String)>), JobError> {
        if objects.is_empty() {
            return Ok((entry, objects));
        }
        let mine: Vec<String> = objects.iter().map(|(n, _, _)| n.clone()).collect();
        let kept = had.iter().find_map(|h| {
            let n = h.rsplit_once('.').map_or(h.as_str(), |(stem, _)| stem);
            let n: u32 = n.rsplit_once('-')?.1.parse().ok()?;
            (n > 0 && numbered(&mine[0], n) == *h).then_some(n)
        });
        let numbered_by = |n: u32| -> Vec<String> {
            mine.iter()
                .map(|m| match n {
                    0 => m.clone(),
                    n => numbered(m, n),
                })
                .collect()
        };
        // Only a look: the write checks again under the numbering lock.
        let others: HashSet<String> = self.known.keys().cloned().collect();
        let n = in_tx::<_, JobError>(&self.state.pool, async |tx: &mut PgConnection| {
            Ok(End::Rollback(match kept {
                Some(k)
                    if numbered_by(k).iter().all(|m| !others.contains(m))
                        && files::names_taken_in(tx, id, &numbered_by(k))
                            .await
                            .map_err(retry)?
                            .is_empty() =>
                {
                    k
                }
                _ => files::free_number_in(tx, id, &mine, &others)
                    .await
                    .map_err(retry)?,
            }))
        })
        .await?;
        if n == 0 {
            return Ok((entry, objects));
        }
        let to = |m: &str| mine.contains(&m.to_owned()).then(|| numbered(m, n));
        rename_filenames(&mut entry, &to);
        for (name, _, _) in &mut objects {
            *name = numbered(name, n);
        }
        Ok((entry, objects))
    }
}

/// File `id` of `c` locked in `tx` with everything a size written to it changes
/// (`lock_for_size_in`), as it is now. A run that finds it released fails for good; one
/// that finds it taken or held, or its collection's schema changed since the run read it,
/// defers.
async fn locked(
    tx: &mut PgConnection,
    c: &Collection,
    id: Uuid,
) -> Result<Box<files::FileRow>, JobError> {
    match files::lock_for_size_in(tx, c.id, id).await.map_err(retry)? {
        SizeLock::Released => Err(released()),
        SizeLock::Moved => Err(JobError::defer(
            Code::Busy,
            "a document took the file as its size was written",
        )),
        SizeLock::Busy => Err(JobError::defer(
            Code::Busy,
            "a write held the file as its size was written",
        )),
        SizeLock::Live { schema_version, .. } if schema_version != c.schema_version => {
            Err(JobError::defer(
                Code::SchemaChanged,
                "the collection's schema changed; its sizes are made again",
            ))
        }
        SizeLock::Live { file, .. } => Ok(file),
    }
}

/// Under file `id`'s lock in `tx`, drops the sizes `sizes` (its collection's) no longer
/// name, and every name neither its original nor a size it keeps is stored under,
/// queuing the deletion of those objects (beside `key`) for once `tx` commits. Every copy
/// and version holding the file has had each kept size written in by then, so nothing
/// still names them; a cleanup keeps any a size is stored under again meanwhile.
async fn forget_stale(
    tx: &mut PgConnection,
    storage: &Storage,
    key: &str,
    id: Uuid,
    sizes: &[ImageSize],
) -> Result<(), JobError> {
    let keep: Vec<&str> = sizes.iter().map(|s| s.name.as_str()).collect();
    let stale = files::drop_stale_sizes_in(tx, id, &keep)
        .await
        .map_err(retry)?;
    if !stale.is_empty() {
        let keys: Vec<String> = stale.iter().map(|n| beside(key, n)).collect();
        files::queue_key_cleanup(tx, storage.name(), &keys, OffsetDateTime::now_utc())
            .await
            .map_err(retry)?;
    }
    Ok(())
}

/// `made`'s entry for size `name`, its copies under `formats`, named after `filename`, the
/// name the file has now, and the objects to store: (name, path, type).
fn named(made: &SizeOut, name: &str, filename: &str) -> (Value, Vec<(String, PathBuf, String)>) {
    let mut entry = made.entry.clone();
    if !made.formats.is_empty() {
        let formats: Map<String, Value> = made
            .formats
            .iter()
            .map(|(k, f)| ((*k).to_owned(), Value::Object(f.clone())))
            .collect();
        entry.insert("formats".into(), formats.into());
    }
    // A restore may have renamed the file since the size was made.
    let mut one = Map::from_iter([(name.to_owned(), Value::Object(entry))]);
    let moved = rename_sizes(&mut one, filename);
    let entry = one.remove(name).unwrap_or_default();
    let mime_of = |n: &str| {
        let of = |e: &Value| {
            (e.get("filename")?.as_str()? == n)
                .then(|| e.get("mimeType")?.as_str().map(str::to_owned))
                .flatten()
        };
        of(&entry)
            .or_else(|| entry.get("formats")?.as_object()?.values().find_map(of))
            .unwrap_or_else(|| "application/octet-stream".into())
    };
    let objects = made
        .files
        .iter()
        .map(|(n, path)| {
            let n = moved
                .iter()
                .find(|(old, _)| old == n)
                .map_or_else(|| n.clone(), |(_, new)| new.clone());
            let mime = mime_of(&n);
            (n, path.clone(), mime)
        })
        .collect();
    (entry, objects)
}

/// How often a restore goes round again because the names it would give its files
/// changed, so their sizes' objects weren't copied yet.
pub(crate) const RESTORE_TRIES: usize = 4;
/// How often it goes round again with the same names, because a size job filled more of
/// their sizes meanwhile.
pub(crate) const SIZE_ROUNDS: usize = 20;

/// The size objects a restore has copied to new names, by storage and key.
#[derive(Default)]
pub(crate) struct Copied(HashSet<(String, String)>);

impl Copied {
    fn pairs(r: &Renamed) -> impl Iterator<Item = (String, String)> + '_ {
        r.sizes
            .iter()
            .map(|(from, to)| (beside(&r.key, from), beside(&r.key, to)))
    }

    /// Whether every size `renamed` renames has its object at the new name.
    pub(crate) fn covers(&self, renamed: &[Renamed]) -> bool {
        renamed
            .iter()
            .all(|r| Self::pairs(r).all(|(_, to)| self.0.contains(&(r.storage.clone(), to))))
    }

    /// Copies each size object `renamed` moves that isn't copied yet to its new name, with
    /// nothing locked: a cleanup of the new names is committed first, due after the grace,
    /// so a restore that never commits leaves nothing behind; one that does keeps them.
    pub(crate) async fn copy(
        &mut self,
        state: &AppState,
        renamed: &[Renamed],
    ) -> Result<(), ApiError> {
        let grace = time::Duration::try_from(files::PENDING_GRACE).expect("an hour fits");
        for r in renamed {
            let todo: Vec<(String, String)> = Self::pairs(r)
                .filter(|(_, to)| !self.0.contains(&(r.storage.clone(), to.clone())))
                .collect();
            if todo.is_empty() {
                continue;
            }
            let storage = state.media.storages.get(&r.storage).ok_or_else(|| {
                ApiError::Internal(format!("no storage named `{}` is configured", r.storage))
            })?;
            let keys: Vec<String> = todo.iter().map(|(_, to)| to.clone()).collect();
            let mut conn = state.pool.acquire().await.map_err(DbError::from)?;
            files::queue_key_cleanup(
                &mut conn,
                &r.storage,
                &keys,
                OffsetDateTime::now_utc() + grace,
            )
            .await?;
            drop(conn);
            for (from, to) in todo {
                match storage.copy(&from, &to).await {
                    Ok(()) => {}
                    // A size whose object was never stored has nothing to move.
                    Err(e) if e.is_not_found() => {}
                    Err(e) => return Err(ApiError::Internal(format!("can't move a size: {e}"))),
                }
                self.0.insert((r.storage.clone(), to));
            }
        }
        Ok(())
    }
}

/// Queues, in the restore's `tx`, the cleanup of the old names' objects of the sizes
/// `renamed` moved; it runs once the restore commits, and keeps any still served.
pub(crate) async fn forget_old_in(
    tx: &mut PgConnection,
    renamed: &[Renamed],
) -> Result<(), ApiError> {
    for r in renamed.iter().filter(|r| !r.sizes.is_empty()) {
        let old: Vec<String> = Copied::pairs(r).map(|(from, _)| from).collect();
        files::queue_key_cleanup(tx, &r.storage, &old, OffsetDateTime::now_utc()).await?;
    }
    Ok(())
}

/// The longest a `{"keys"}` cleanup waits on one delete while it holds the file's row.
const DELETE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Re-queues cleanups that ran out of attempts; runs hourly.
pub(crate) const CLEANUP_SWEEP: &str = "file_cleanup_sweep";
const SWEEP_EVERY: time::Duration = time::Duration::HOUR;

fn sweep(run_at: OffsetDateTime) -> NewJob<'static> {
    NewJob {
        kind: CLEANUP_SWEEP,
        document_id: None,
        collection_id: None,
        payload: json!({}),
        run_at,
        dedupe_key: Some(CLEANUP_SWEEP.into()),
        created_by: None,
        key_id: None,
        // It's what keeps failed cleanups from being lost, so it never gives up.
        max_attempts: Some(i32::MAX),
    }
}

/// Queues the sweep an hour from now, unless one is already queued or running, and warns
/// about files left on a storage that's no longer configured.
pub(crate) async fn seed_sweep(pool: &PgPool, storages: &[String]) -> Result<(), DbError> {
    let stranded = files::on_unknown_storage(pool, storages).await?;
    if stranded > 0 {
        tracing::warn!(
            files = stranded,
            "files waiting to be deleted are on a storage that's no longer configured; configure it again to delete them"
        );
    }
    let first = sweep(OffsetDateTime::now_utc() + SWEEP_EVERY);
    match jobs::add(&mut *pool.acquire().await?, &first).await {
        Ok(_) => Ok(()),
        Err(DbError::UniqueViolation(c)) if c == "jobs_one_pending" => Ok(()),
        Err(e) => Err(e),
    }
}

fn retry(e: impl std::fmt::Display) -> JobError {
    JobError::retry(Code::Fault, e.to_string())
}

/// `retry`, for what a storage ran into.
fn storage_fault(e: impl std::fmt::Display) -> JobError {
    JobError::retry(Code::Storage, e.to_string())
}

fn storage<'a>(state: &'a AppState, name: &str) -> Result<&'a Arc<Storage>, JobError> {
    state
        .media
        .storages
        .get(name)
        // A retry: the storage may be configured again, and the sweep revives it then.
        .ok_or_else(|| storage_fault(format!("no storage named `{name}` is configured")))
}

/// Deletes a file's objects, then its row (`{"file": id}`), or only the objects named
/// (`{"keys": [..], "storage": name}`). A live file is left alone; a pending one only once
/// its grace is over. Storage errors are retried.
pub(crate) async fn run_cleanup(state: &AppState, job: &Job) -> Result<(), JobError> {
    if let Some(keys) = job.payload.get("keys") {
        let keys: Vec<String> = serde_json::from_value(keys.clone())
            .map_err(|e| JobError::permanent(Code::Fault, format!("bad keys: {e}")))?;
        // Guessing would delete from the wrong store.
        let name = job.payload["storage"]
            .as_str()
            .ok_or_else(|| JobError::permanent(Code::Fault, "the payload names no storage"))?;
        let storage = storage(state, name)?;
        let staging = job.payload.get("staging").is_some();
        for key in &keys {
            // The file is locked from the check until the delete is done, and a size is
            // only stored under that lock, so one can't be stored here in between.
            in_tx::<_, JobError>(&state.pool, async |tx: &mut PgConnection| {
                if files::key_in_use_in(tx, name, key).await.map_err(retry)? {
                    return Ok(End::Rollback(()));
                }
                // A claim under way reads what the client put, then deletes it itself; the row
                // is locked as the claim locks it, so it can't start or end in between. Asked
                // again later: a claim cut off leaves it to this job once its file expires.
                if staging
                    && files::staging_in_claim_in(tx, name, key)
                        .await
                        .map_err(retry)?
                {
                    return Err(JobError::defer(
                        Code::Busy,
                        format!("`{key}` is being claimed"),
                    ));
                }
                // Bounded, so a stalled store can't hold the file's row from the writes that
                // wait on it.
                let delete = async {
                    match staging {
                        true => storage.delete_staging(key).await,
                        false => storage.delete(key).await,
                    }
                };
                tokio::time::timeout(DELETE_TIMEOUT, delete)
                    .await
                    .map_err(|_| storage_fault(format!("deleting `{key}` took too long")))?
                    .map_err(storage_fault)?;
                Ok(End::Commit(()))
            })
            .await?;
        }
        return complete(state, job, None).await;
    }
    let id = file_of(job)?;
    let file = match files::get(&state.pool, id).await {
        Ok(file) => file,
        // Already cleaned up, by an earlier run whose completion was lost.
        Err(DbError::NotFound) => return complete(state, job, None).await,
        Err(e) => return Err(retry(e)),
    };
    match file.state.as_str() {
        "gone" => {}
        "pending" => {
            if !files::expire(&state.pool, id).await.map_err(retry)? {
                return Err(JobError::retry(
                    Code::Busy,
                    format!("the file `{id}` is still within its grace or was taken meanwhile"),
                ));
            }
        }
        _ => {
            return Err(JobError::permanent(
                Code::Refused,
                format!("the file `{id}` is in use, so it's kept"),
            ));
        }
    }
    let storage = storage(state, &file.storage)?;
    // Sizes sit beside the original, under the file's own prefix. The key keeps the name
    // the file had when stored, which a rename since may have changed in `names`.
    let dir = file.key.rsplit_once('/').map_or("", |(dir, _)| dir);
    storage.delete(&file.key).await.map_err(storage_fault)?;
    for name in &file.names {
        storage
            .delete(&format!("{dir}/{name}"))
            .await
            .map_err(storage_fault)?;
    }
    complete(state, job, Some(id)).await
}

/// Completes `job`, deleting gone file `forget`'s row in the same transaction.
async fn complete(state: &AppState, job: &Job, forget: Option<Uuid>) -> Result<(), JobError> {
    in_tx(&state.pool, async |tx: &mut PgConnection| {
        if let Some(id) = forget
            && !files::forget_in(tx, id).await.map_err(retry)?
        {
            match files::get(&mut *tx, id).await {
                // Its collection was deleted meanwhile, which queued its keys' cleanup itself.
                Err(DbError::NotFound) => {
                    tracing::debug!(file = %id, "a cleaned-up file's row went with its collection");
                }
                // Gone is final and nothing can point at a gone file, so this would mean a file
                // something holds just lost its objects.
                _ => {
                    let why = "a cleaned-up file was still referenced; its objects are deleted";
                    tracing::error!(file = %id, "{why}")
                }
            }
        }
        Ok(match jobs::complete_in(tx, job).await.map_err(retry)? {
            true => End::Commit(()),
            false => End::Rollback(()),
        })
    })
    .await
}

/// Queues the next sweep, then each failed cleanup still worth trying and each failed size
/// walk still its collection's latest, and deletes sessions that have ended, preview
/// tokens that have expired, wrong-password counts that have run out and transfers past
/// their `[import] keep_days`. The next run is queued first, in its own transaction, so
/// it's there whatever happens to this one's work, which is safe to repeat.
pub(crate) async fn run_cleanup_sweep(state: &AppState, job: &Job) -> Result<(), JobError> {
    let done = in_tx::<_, JobError>(&state.pool, async |tx: &mut PgConnection| {
        if !jobs::complete_in(tx, job).await.map_err(retry)? {
            return Ok(End::Rollback(false));
        }
        jobs::add(tx, &sweep(OffsetDateTime::now_utc() + SWEEP_EVERY))
            .await
            .map_err(retry)?;
        Ok(End::Commit(true))
    })
    .await?;
    if !done {
        return Ok(());
    }
    let names: Vec<String> = state.media.storages.0.keys().cloned().collect();
    // This run is done whatever happens now, and the next one is queued: a failure is only
    // logged, and the next run tries again.
    let limits = state.auth.config.limits();
    match tachyon_db::auth::delete_dead_sessions(&state.pool, &limits).await {
        Ok(0) => {}
        Ok(sessions) => tracing::info!(sessions, "deleted sessions that had ended"),
        Err(error) => {
            tracing::error!(%error, "couldn't delete ended sessions; the next sweep tries in an hour");
        }
    }
    match tachyon_db::auth::delete_expired_preview_tokens(&state.pool).await {
        Ok(0) => {}
        Ok(tokens) => tracing::info!(tokens, "deleted preview tokens that had expired"),
        Err(error) => {
            tracing::error!(%error, "couldn't delete expired preview tokens; the next sweep tries in an hour");
        }
    }
    match tachyon_db::auth::delete_old_failures(&state.pool, &limits).await {
        Ok(0) => {}
        Ok(counts) => tracing::info!(counts, "deleted wrong-password counts that had run out"),
        Err(error) => {
            tracing::error!(%error, "couldn't delete old wrong-password counts; the next sweep tries in an hour");
        }
    }
    if state.trash_empty_after_days > 0 {
        // As the config caps it: a longer limit would reach past the dates Postgres keeps.
        let days = state.trash_empty_after_days.min(crate::TRASH_MAX_DAYS) as i32;
        let documents = crate::trash::auto_purge(state, days).await;
        if documents > 0 {
            tracing::info!(documents, "purged documents past the trash's limit");
        }
    }
    let transfers = crate::transfers::sweep(state).await;
    if transfers > 0 {
        tracing::info!(transfers, "deleted transfers past their keep_days");
    }
    // Walks in a transaction of their own, so one that can't be queued again never takes
    // the cleanups with it.
    let walks = in_tx::<_, DbError>(&state.pool, async |tx: &mut PgConnection| {
        Ok(End::Commit(files::requeue_walks_in(tx).await?))
    });
    match walks.await {
        Ok(0) => {}
        Ok(walks) => tracing::info!(walks, "queued failed size walks again"),
        Err(error) => {
            tracing::error!(%error, "couldn't queue failed size walks again; the next sweep tries in an hour");
        }
    }
    let requeued = in_tx::<_, DbError>(&state.pool, async |tx: &mut PgConnection| {
        Ok(End::Commit(files::requeue_cleanups_in(tx, &names).await?))
    });
    let n = match requeued.await {
        Ok(n) => n,
        Err(error) => {
            tracing::error!(%error, "couldn't queue failed file cleanups again; the next sweep tries in an hour");
            return Ok(());
        }
    };
    if n > 0 {
        tracing::info!(cleanups = n, "queued failed file cleanups again");
    }
    sweep_staging(state).await;
    Ok(())
}

/// How long an object may sit in a storage's staging area before it's taken for a stray:
/// past any claim's grace, and an hour more for a slow `PUT` to finish landing.
const STAGING_KEPT: std::time::Duration =
    std::time::Duration::from_secs(files::PENDING_GRACE.as_secs() + 3600);

/// The most staging objects one sweep run tries to delete in a storage, from a different
/// place in the listing each run.
pub(crate) const STAGING_PER_RUN: usize = 1000;
/// How many staging keys are looked up at once.
const STAGING_BATCH: usize = 500;

/// Deletes from each storage's staging area what no pending file waits on and was written
/// before `STAGING_KEPT` ago: a `PUT` that landed after its key's own sweep, or one a
/// client never claimed. Only keys of a staging key's own shape, at the area's top level,
/// at most `STAGING_PER_RUN` a run. Failures are logged and passed over; a later run,
/// starting elsewhere, tries again.
async fn sweep_staging(state: &AppState) {
    let before = std::time::SystemTime::now() - STAGING_KEPT;
    for (name, storage) in &state.media.storages.0 {
        // Only a storage that signs can have a staging area, whether or not it still
        // takes client uploads.
        if !storage.may_hold_staging() {
            continue;
        }
        let mut keys = match storage.staging_before(before).await {
            Ok(keys) => keys,
            Err(error) => {
                tracing::error!(%error, storage = %name, "couldn't list the staging area; the next sweep tries in an hour");
                continue;
            }
        };
        if keys.len() > STAGING_PER_RUN {
            tracing::info!(storage = %name, left = keys.len() - STAGING_PER_RUN, "the staging area has more strays than one sweep takes; the next sweep goes on");
            // From another place in the listing each run, so strays that can't be deleted
            // can't hold the first places and keep the rest from ever being tried.
            let start = (Uuid::new_v4().as_u128() % keys.len() as u128) as usize;
            keys.rotate_left(start);
            keys.truncate(STAGING_PER_RUN);
        }
        for batch in keys.chunks(STAGING_BATCH) {
            let claimed = match files::staging_claimed(&state.pool, name, batch).await {
                Ok(claimed) => claimed,
                Err(error) => {
                    tracing::error!(%error, storage = %name, "couldn't check staging objects; the next sweep tries again");
                    continue;
                }
            };
            for key in batch.iter().filter(|k| !claimed.contains(*k)) {
                if let Err(error) = storage.delete_staging(key).await {
                    tracing::error!(%error, %key, "couldn't delete a stray staging object; the next sweep tries again");
                }
            }
        }
    }
}
