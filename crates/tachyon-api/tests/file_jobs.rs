//! The jobs that delete stored files, run by a real worker against local storage, and
//! those that make every file's sizes again when its collection's schema changes.
#![allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]

mod common;

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use common::{ADMIN, PASSWORD, Res, png, send, signed_in, upload};
use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use http_body_util::BodyExt;
use object_store::local::LocalFileSystem;
use object_store::path::Path as Key;
use object_store::{
    CopyOptions, GetOptions, GetResult, ListResult, MultipartUpload, ObjectMeta, ObjectStore,
    PutMultipartOptions, PutOptions, PutPayload, PutResult,
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;
use tachyon_api::{JobsConfig, Options, UploadsConfig};
use tachyon_core::CollectionSchema;
use tachyon_db::collections::{self, Collection};
use tachyon_db::documents::{self, FileChange, Prepared};
use tachyon_db::files::{self, CLEANUP, CLEANUP_ATTEMPTS, FileRow, NewFile};
use tachyon_db::jobs::{self, NewJob};
use tachyon_db::{DbError, DocCopy};
use tachyon_media::fixtures;
use tachyon_media::storage::{Storage, StorageConfig, Storages, object_key};
use time::OffsetDateTime;
use tower::ServiceExt;
use uuid::Uuid;

/// Local storage whose deletes fail while `fails` is above 0, counting down.
/// Takes one from `n` unless it's 0, and says whether it did. A compare-and-swap loop, as
/// `try_update` is too new to rely on with no `rust-version` pinned.
fn take_one(n: &AtomicUsize) -> bool {
    let mut now = n.load(Ordering::SeqCst);
    while let Some(less) = now.checked_sub(1) {
        match n.compare_exchange(now, less, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return true,
            Err(seen) => now = seen,
        }
    }
    false
}

#[derive(Debug)]
struct Flaky {
    inner: LocalFileSystem,
    fails: AtomicUsize,
    /// Every read refused, as by a store that's down.
    reads_fail: bool,
}

impl fmt::Display for Flaky {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Flaky({})", self.inner)
    }
}

#[async_trait::async_trait]
impl ObjectStore for Flaky {
    async fn put_opts(
        &self,
        location: &Key,
        payload: PutPayload,
        opts: PutOptions,
    ) -> object_store::Result<PutResult> {
        self.inner.put_opts(location, payload, opts).await
    }

    async fn put_multipart_opts(
        &self,
        location: &Key,
        opts: PutMultipartOptions,
    ) -> object_store::Result<Box<dyn MultipartUpload>> {
        self.inner.put_multipart_opts(location, opts).await
    }

    async fn get_opts(
        &self,
        location: &Key,
        options: GetOptions,
    ) -> object_store::Result<GetResult> {
        if self.reads_fail {
            return Err(object_store::Error::Generic {
                store: "flaky",
                source: "storage is down".into(),
            });
        }
        self.inner.get_opts(location, options).await
    }

    fn delete_stream(
        &self,
        locations: BoxStream<'static, object_store::Result<Key>>,
    ) -> BoxStream<'static, object_store::Result<Key>> {
        let failing = take_one(&self.fails);
        if failing {
            return futures_util::stream::once(async {
                Err(object_store::Error::Generic {
                    store: "flaky",
                    source: "storage is down".into(),
                })
            })
            .boxed();
        }
        self.inner.delete_stream(locations)
    }

    fn list(&self, prefix: Option<&Key>) -> BoxStream<'static, object_store::Result<ObjectMeta>> {
        self.inner.list(prefix)
    }

    async fn list_with_delimiter(&self, prefix: Option<&Key>) -> object_store::Result<ListResult> {
        self.inner.list_with_delimiter(prefix).await
    }

    async fn copy_opts(
        &self,
        from: &Key,
        to: &Key,
        options: CopyOptions,
    ) -> object_store::Result<()> {
        self.inner.copy_opts(from, to, options).await
    }
}

/// Local storage whose object is written again (its ETag moves on) just after each of the
/// next `changes` HEADs, or that has no ETag at all, as a store might not.
#[derive(Debug)]
struct Shifting {
    inner: LocalFileSystem,
    changes: AtomicUsize,
    tag: AtomicUsize,
    no_etag: bool,
}

impl fmt::Display for Shifting {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Shifting({})", self.inner)
    }
}

impl Shifting {
    fn tag(&self) -> String {
        format!("v{}", self.tag.load(Ordering::SeqCst))
    }
}

#[async_trait::async_trait]
impl ObjectStore for Shifting {
    async fn put_opts(
        &self,
        location: &Key,
        payload: PutPayload,
        opts: PutOptions,
    ) -> object_store::Result<PutResult> {
        self.inner.put_opts(location, payload, opts).await
    }

    async fn put_multipart_opts(
        &self,
        location: &Key,
        opts: PutMultipartOptions,
    ) -> object_store::Result<Box<dyn MultipartUpload>> {
        self.inner.put_multipart_opts(location, opts).await
    }

    async fn get_opts(
        &self,
        location: &Key,
        mut options: GetOptions,
    ) -> object_store::Result<GetResult> {
        if options.head {
            let mut got = self.inner.get_opts(location, options).await?;
            got.meta.e_tag = (!self.no_etag).then(|| self.tag());
            let changing = take_one(&self.changes);
            if changing {
                self.tag.fetch_add(1, Ordering::SeqCst);
            }
            return Ok(got);
        }
        if let Some(tag) = options.if_match.take()
            && tag != self.tag()
        {
            return Err(object_store::Error::Precondition {
                path: location.to_string(),
                source: "written again".into(),
            });
        }
        self.inner.get_opts(location, options).await
    }

    fn delete_stream(
        &self,
        locations: BoxStream<'static, object_store::Result<Key>>,
    ) -> BoxStream<'static, object_store::Result<Key>> {
        self.inner.delete_stream(locations)
    }

    fn list(&self, prefix: Option<&Key>) -> BoxStream<'static, object_store::Result<ObjectMeta>> {
        self.inner.list(prefix)
    }

    async fn list_with_delimiter(&self, prefix: Option<&Key>) -> object_store::Result<ListResult> {
        self.inner.list_with_delimiter(prefix).await
    }

    async fn copy_opts(
        &self,
        from: &Key,
        to: &Key,
        options: CopyOptions,
    ) -> object_store::Result<()> {
        self.inner.copy_opts(from, to, options).await
    }
}

/// A fresh directory, removed on drop.
struct Temp(tempfile::TempDir);

impl std::ops::Deref for Temp {
    type Target = Path;
    fn deref(&self) -> &Path {
        self.0.path()
    }
}

fn temp_root() -> Temp {
    Temp(
        tempfile::Builder::new()
            .prefix("tachyon-file-jobs-")
            .tempdir()
            .unwrap(),
    )
}

/// `default` storage in a fresh directory, its deletes failing `fails` times.
fn storage(fails: usize) -> (Arc<Storage>, Temp) {
    named("default", fails)
}

/// Storage `name` in a fresh directory, its deletes failing `fails` times.
fn named(name: &str, fails: usize) -> (Arc<Storage>, Temp) {
    let root = temp_root();
    let store = Flaky {
        inner: LocalFileSystem::new_with_prefix(&*root).unwrap(),
        fails: AtomicUsize::new(fails),
        reads_fail: false,
    };
    let storage = Storage::with_store(name, Arc::new(store), None, StorageConfig::local(&*root));
    (Arc::new(storage), root)
}

/// The API with one job worker, files going to `storage`.
async fn serve(pool: &PgPool, storage: Arc<Storage>) -> axum::Router {
    serve_all(pool, vec![storage]).await
}

/// The API with one job worker and `storages`.
async fn serve_all(pool: &PgPool, storages: Vec<Arc<Storage>>) -> axum::Router {
    let storages = storages
        .into_iter()
        .map(|s| (s.name().to_owned(), s))
        .collect();
    let options = Options {
        jobs: JobsConfig {
            workers: 1,
            ..JobsConfig::default()
        },
        uploads: UploadsConfig {
            storages: Arc::new(Storages(storages)),
            ..UploadsConfig::default()
        },
        ..Options::default()
    };
    tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap()
}

/// `images`, an upload collection without versions.
async fn seed(pool: &PgPool) -> Collection {
    seed_with(pool, json!({})).await
}

/// `images`, with `extra` options.
async fn seed_with(pool: &PgPool, extra: serde_json::Value) -> Collection {
    let mut schema = json!({
        "slug": "images", "upload": true,
        "fields": [{"name": "alt", "type": "text"}]
    });
    schema
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let schema: CollectionSchema = serde_json::from_value(schema).unwrap();
    collections::create(pool, &schema).await.unwrap()
}

/// The API with one job worker, files going to `storage`, its runs noted in `running`.
async fn serve_noted(
    pool: &PgPool,
    storage: Arc<Storage>,
    running: &tachyon_api::RunningJobs,
) -> axum::Router {
    let options = Options {
        jobs: JobsConfig {
            workers: 1,
            running: running.clone(),
            ..Default::default()
        },
        uploads: UploadsConfig {
            storages: Arc::new(Storages(
                [(storage.name().to_owned(), storage)].into_iter().collect(),
            )),
            ..UploadsConfig::default()
        },
        ..Options::default()
    };
    tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap()
}

/// A pending file named `name`, with its original and one size put to `storage`.
async fn stored(pool: &PgPool, c: &Collection, storage: &Storage, name: &str) -> FileRow {
    let f = NewFile {
        collection_id: c.id,
        storage: storage.name(),
        filename: name,
        scope: "",
        mime_type: "image/png",
        filesize: 3,
        width: Some(4),
        height: Some(3),
        focal: (50.0, 50.0),
        blurhash: None,
        sha256: None,
        stored_sha256: None,
        issued_to: None,
        document: None,
    };
    let file = files::reserve(pool, &f, |id, name| {
        object_key(None, "images", id, name).map_err(|e| e.to_string())
    })
    .await
    .unwrap();
    let size = format!("small-{name}");
    sqlx::query("UPDATE files SET names = names || $2 WHERE id = $1")
        .bind(file.id)
        .bind(&size)
        .execute(pool)
        .await
        .unwrap();
    let dir = temp_root();
    let source = dir.join("source");
    std::fs::write(&source, b"png").unwrap();
    for key in [file.key.clone(), sibling(&file.key, &size)] {
        storage.put_file(&key, &source, "image/png").await.unwrap();
    }
    files::get(pool, file.id).await.unwrap()
}

/// `name` beside `key`.
fn sibling(key: &str, name: &str) -> String {
    format!("{}/{name}", key.rsplit_once('/').unwrap().0)
}

/// Every object of `file`, as paths under `root`.
fn objects(root: &Path, file: &FileRow) -> Vec<PathBuf> {
    file.names
        .iter()
        .map(|n| root.join(sibling(&file.key, n)))
        .collect()
}

fn with_file(file: FileChange) -> Prepared {
    Prepared {
        file,
        ..Prepared::plain(Map::new())
    }
}

/// A new document holding `file`.
async fn holding(pool: &PgPool, c: &Collection, file: Uuid) -> Uuid {
    let mut tx = pool.begin().await.unwrap();
    let doc = documents::insert_in(
        &mut tx,
        c.id,
        c.schema_version,
        None,
        DocCopy::Published,
        &with_file(FileChange::Set(file)),
        None,
    )
    .await
    .unwrap()
    .id;
    tx.commit().await.unwrap();
    doc
}

/// Gives `file` hashes, so the API queues no hash walk for it. The walk locks the file to
/// write them, which a test checking that nothing holds the file would catch.
async fn hashed(pool: &PgPool, file: Uuid) {
    sqlx::query("UPDATE files SET sha256 = 'x', stored_sha256 = 'x' WHERE id = $1")
        .bind(file)
        .execute(pool)
        .await
        .unwrap();
}

async fn set_file(pool: &PgPool, c: &Collection, doc: Uuid, file: Uuid) {
    let mut tx = pool.begin().await.unwrap();
    documents::update_in::<DbError>(
        &mut tx,
        c.id,
        c.schema_version,
        doc,
        DocCopy::Published,
        None,
        None,
        |_| Ok(with_file(FileChange::Set(file))),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

/// The newest `file_cleanup` of `file`: its state and attempts.
async fn cleanup(pool: &PgPool, file: Uuid) -> (Uuid, String, i32) {
    sqlx::query_as(
        "SELECT id, state, attempts FROM jobs WHERE kind = $1 AND payload->>'file' = $2
         ORDER BY id DESC LIMIT 1",
    )
    .bind(CLEANUP)
    .bind(file.to_string())
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Polls `check` until it holds, for up to 90 s: a debug build takes its time over AVIF.
async fn until<F: AsyncFn() -> bool>(what: &str, check: F) {
    for _ in 0..1800 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting until {what}");
}

async fn row_exists(pool: &PgPool, file: Uuid) -> bool {
    !matches!(files::get(pool, file).await, Err(DbError::NotFound))
}

/// A refused upload whose objects storage won't delete at once is left to its cleanup, due
/// now, which deletes them and its row.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_refused_upload_storage_wont_delete_is_cleaned_up_by_its_job(pool: PgPool) {
    let (storage, root) = named("default", 1);
    let app = serve(&pool, storage).await;
    let body = common::setup_json(&pool, ADMIN, PASSWORD).await;
    let res = send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let app = signed_in(app, ADMIN).await;
    let schema = json!({"slug": "media", "upload": true,
                        "fields": [{"name": "code", "type": "text", "unique": true}]});
    let res = send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&schema.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let code = json!({"code": "x"});
    let first = upload(
        &app,
        "POST",
        "/api/media",
        Some(&png(2, 2)),
        "a.png",
        Some(&code),
    )
    .await;
    assert_eq!(first.status, 201, "{}", first.json);
    let res = upload(
        &app,
        "POST",
        "/api/media",
        Some(&png(2, 2)),
        "b.png",
        Some(&code),
    )
    .await;
    assert_eq!(res.status, 422, "{}", res.json);
    let count = async || -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM files")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    until("the refused file's row is deleted", async || {
        count().await == 1
    })
    .await;
    fn under(dir: &Path) -> usize {
        std::fs::read_dir(dir).map_or(0, |entries| {
            entries
                .map(|e| e.unwrap().path())
                .map(|p| if p.is_dir() { under(&p) } else { 1 })
                .sum()
        })
    }
    assert_eq!(under(&root), 1, "only the first file's object");
    let by_job: i64 =
        sqlx::query_scalar("SELECT count(*) FROM jobs WHERE kind = $1 AND state = 'done'")
            .bind(CLEANUP)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(by_job, 1, "its cleanup did it");
}

/// Makes `job` due now, skipping a retry's back-off.
async fn due_now(pool: &PgPool, job: Uuid) {
    sqlx::query("UPDATE jobs SET run_at = now() WHERE id = $1 AND state = 'queued'")
        .bind(job)
        .execute(pool)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn cleanup_deletes_released_files(pool: PgPool) {
    let (storage, root) = storage(0);
    let c = seed(&pool).await;
    let a = stored(&pool, &c, &storage, "a.png").await;
    let b = stored(&pool, &c, &storage, "b.png").await;
    let doc = holding(&pool, &c, a.id).await;
    set_file(&pool, &c, doc, b.id).await;
    assert_eq!(files::get(&pool, a.id).await.unwrap().state, "gone");
    let _app = serve(&pool, storage).await;
    until("A's row is deleted", async || {
        !row_exists(&pool, a.id).await
    })
    .await;
    for path in objects(&root, &a) {
        assert!(!path.exists(), "{} deleted", path.display());
    }
    assert_eq!(cleanup(&pool, a.id).await.1, "done");
    assert_eq!(files::get(&pool, b.id).await.unwrap().state, "live");
    for path in objects(&root, &b) {
        assert!(path.exists(), "{} kept", path.display());
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn cleanup_retries_storage_errors(pool: PgPool) {
    let (storage, root) = storage(2);
    let c = seed(&pool).await;
    let a = stored(&pool, &c, &storage, "a.png").await;
    let b = stored(&pool, &c, &storage, "b.png").await;
    let doc = holding(&pool, &c, a.id).await;
    set_file(&pool, &c, doc, b.id).await;
    let _app = serve(&pool, storage).await;
    let job = cleanup(&pool, a.id).await.0;
    for failed in 1..=2 {
        until("the cleanup failed and waits to retry", async || {
            let (_, state, attempts) = cleanup(&pool, a.id).await;
            state == "queued" && attempts == failed
        })
        .await;
        assert!(row_exists(&pool, a.id).await, "kept while storage is down");
        due_now(&pool, job).await;
    }
    until("the cleanup is done", async || {
        cleanup(&pool, a.id).await.1 == "done"
    })
    .await;
    assert_eq!(cleanup(&pool, a.id).await, (job, "done".into(), 3));
    assert!(!row_exists(&pool, a.id).await);
    for path in objects(&root, &a) {
        assert!(!path.exists(), "{} deleted", path.display());
    }
    let max: i32 = sqlx::query_scalar("SELECT max_attempts FROM jobs WHERE id = $1")
        .bind(job)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(max, CLEANUP_ATTEMPTS);

    // A live file's cleanup deletes nothing and isn't retried.
    let mut conn = pool.acquire().await.unwrap();
    let live = jobs::enqueue(
        &mut conn,
        &NewJob {
            kind: CLEANUP,
            document_id: None,
            collection_id: None,
            payload: json!({ "file": b.id }),
            run_at: common::db_now(&pool).await,
            dedupe_key: Some(format!("{CLEANUP}:{}", b.id)),
            created_by: None,
            key_id: None,
            max_attempts: Some(CLEANUP_ATTEMPTS),
        },
    )
    .await
    .unwrap();
    until("the live file's cleanup failed", async || {
        cleanup(&pool, b.id).await.1 == "failed"
    })
    .await;
    assert_eq!(cleanup(&pool, b.id).await, (live, "failed".into(), 1));
    assert_eq!(files::get(&pool, b.id).await.unwrap().state, "live");
    for path in objects(&root, &b) {
        assert!(path.exists(), "{} kept", path.display());
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn failed_cleanups_are_requeued(pool: PgPool) {
    // Storage stays down, so the requeued cleanup can only fail and wait again.
    let (storage, _root) = storage(usize::MAX);
    let c = seed(&pool).await;
    let a = stored(&pool, &c, &storage, "a.png").await;
    let b = stored(&pool, &c, &storage, "b.png").await;
    let doc = holding(&pool, &c, a.id).await;
    set_file(&pool, &c, doc, b.id).await;
    let job = cleanup(&pool, a.id).await.0;
    // As if it had run out of attempts while storage was down.
    sqlx::query(
        "UPDATE jobs SET state = 'failed', attempts = max_attempts, finished_at = now(),
                last_error = 'storage is down' WHERE id = $1",
    )
    .bind(job)
    .execute(&pool)
    .await
    .unwrap();
    let _app = serve(&pool, storage).await;
    let sweep: (Uuid, OffsetDateTime) = sqlx::query_as(
        "SELECT id, run_at FROM jobs WHERE kind = 'file_cleanup_sweep' AND state = 'queued'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let hour = time::Duration::HOUR;
    assert!(
        sweep.1 > OffsetDateTime::now_utc() + hour - time::Duration::minutes(1),
        "startup queues the first sweep an hour on"
    );
    // Another server starting, with no workers of its own.
    let _again = tachyon_api::router(pool.clone()).await.unwrap();
    let sweeps: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE kind = 'file_cleanup_sweep' AND state IN ('queued', 'running')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(sweeps, 1, "a second server start doesn't add another");

    sqlx::query("UPDATE jobs SET run_at = now() WHERE id = $1")
        .bind(sweep.0)
        .execute(&pool)
        .await
        .unwrap();
    until("the sweep ran", async || {
        jobs::status(&pool, sweep.0).await.unwrap().unwrap().state == "done"
    })
    .await;
    // The worker may have run it once since, failing again; it's queued either way.
    until("the cleanup is queued with fresh attempts", async || {
        let (id, state, attempts) = cleanup(&pool, a.id).await;
        id == job && state == "queued" && attempts <= 1
    })
    .await;
    let next: OffsetDateTime = sqlx::query_scalar(
        "SELECT run_at FROM jobs WHERE kind = 'file_cleanup_sweep' AND state = 'queued'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let now = OffsetDateTime::now_utc();
    assert!(
        next > now + hour - time::Duration::minutes(1) && next <= now + hour,
        "the next sweep is an hour on: {next}"
    );
}

/// Moves `file`'s reservation two hours back, past its grace.
async fn backdate(pool: &PgPool, file: Uuid) {
    sqlx::query("UPDATE files SET created_at = now() - interval '2 hours' WHERE id = $1")
        .bind(file)
        .execute(pool)
        .await
        .unwrap();
}

async fn job_state(pool: &PgPool, job: Uuid) -> (String, i32) {
    let s = jobs::status(pool, job).await.unwrap().unwrap();
    (s.state, s.attempts)
}

/// Marks `job` failed for good, as if it had run out of attempts.
async fn fail_for_good(pool: &PgPool, job: Uuid) {
    sqlx::query(
        "UPDATE jobs SET state = 'failed', attempts = max_attempts, finished_at = now(),
                locked_until = NULL, last_error = 'storage is down' WHERE id = $1",
    )
    .bind(job)
    .execute(pool)
    .await
    .unwrap();
}

/// Queues a cleanup with `payload`, due now.
async fn queue_cleanup(pool: &PgPool, payload: serde_json::Value, key: Option<String>) -> Uuid {
    let mut conn = pool.acquire().await.unwrap();
    jobs::enqueue(
        &mut conn,
        &NewJob {
            kind: CLEANUP,
            document_id: None,
            collection_id: None,
            payload,
            run_at: common::db_now(pool).await,
            dedupe_key: key,
            created_by: None,
            key_id: None,
            max_attempts: Some(CLEANUP_ATTEMPTS),
        },
    )
    .await
    .unwrap()
}

/// The queued sweep's ID.
async fn queued_sweep(pool: &PgPool) -> Uuid {
    sqlx::query_scalar("SELECT id FROM jobs WHERE kind = 'file_cleanup_sweep' AND state = 'queued'")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Runs the queued sweep now and waits for it to finish one way or another.
async fn sweep_now(pool: &PgPool) -> Uuid {
    let sweep = queued_sweep(pool).await;
    due_now(pool, sweep).await;
    until("the sweep ran", async || {
        let (state, attempts) = job_state(pool, sweep).await;
        state == "done" || (state == "queued" && attempts > 0)
    })
    .await;
    sweep
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_version_keeps_a_file_until_its_pruned(pool: PgPool) {
    let (storage, root) = storage(0);
    let c = seed_with(&pool, json!({"versions": {"maxVersions": 1}})).await;
    let a = stored(&pool, &c, &storage, "a.png").await;
    let b = stored(&pool, &c, &storage, "b.png").await;
    let doc = holding(&pool, &c, a.id).await;
    let record = async || {
        let mut conn = pool.acquire().await.unwrap();
        tachyon_db::versions::record_version(
            &mut conn,
            doc,
            &c,
            DocCopy::Published,
            &Map::new(),
            None,
        )
        .await
        .unwrap();
    };
    record().await;
    set_file(&pool, &c, doc, b.id).await;
    let _app = serve(&pool, storage).await;
    // Long enough for the worker to have run anything due.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(
        files::get(&pool, a.id).await.unwrap().state,
        "live",
        "its version holds it"
    );
    let jobs_for_a: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE kind = $1 AND payload->>'file' = $2 AND state <> 'cancelled'",
    )
    .bind(CLEANUP)
    .bind(a.id.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(jobs_for_a, 0, "no cleanup while a version holds it");
    for path in objects(&root, &a) {
        assert!(path.exists(), "{} kept", path.display());
    }
    // The next version prunes the one holding A.
    record().await;
    until("A's row is deleted", async || {
        !row_exists(&pool, a.id).await
    })
    .await;
    for path in objects(&root, &a) {
        assert!(!path.exists(), "{} deleted", path.display());
    }
    for path in objects(&root, &b) {
        assert!(path.exists(), "{} kept", path.display());
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_pending_file_within_its_grace_is_kept(pool: PgPool) {
    let (storage, root) = storage(0);
    let c = seed(&pool).await;
    let p = stored(&pool, &c, &storage, "p.png").await;
    let (job, _, _) = cleanup(&pool, p.id).await;
    due_now(&pool, job).await;
    let _app = serve(&pool, storage).await;
    until("the cleanup waits to retry", async || {
        job_state(&pool, job).await == ("queued".into(), 1)
    })
    .await;
    assert_eq!(files::get(&pool, p.id).await.unwrap().state, "pending");
    let code: Option<String> = sqlx::query_scalar("SELECT error_code FROM jobs WHERE id = $1")
        .bind(job)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        code.as_deref(),
        Some("busy"),
        "waiting out its grace isn't a fault"
    );
    for path in objects(&root, &p) {
        assert!(path.exists(), "{} kept", path.display());
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_pending_file_past_its_grace_is_deleted(pool: PgPool) {
    let (storage, root) = storage(0);
    let c = seed(&pool).await;
    let p = stored(&pool, &c, &storage, "p.png").await;
    backdate(&pool, p.id).await;
    let (job, _, _) = cleanup(&pool, p.id).await;
    due_now(&pool, job).await;
    let _app = serve(&pool, storage).await;
    until("the cleanup is done", async || {
        job_state(&pool, job).await.0 == "done"
    })
    .await;
    assert!(!row_exists(&pool, p.id).await, "its row is deleted");
    for path in objects(&root, &p) {
        assert!(!path.exists(), "{} deleted", path.display());
    }
    // Nothing can take it now.
    let mut tx = pool.begin().await.unwrap();
    assert!(files::go_live_in(&mut tx, c.id, p.id).await.is_err());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_pending_file_taken_before_its_cleanup_is_kept(pool: PgPool) {
    let (storage, root) = storage(0);
    let c = seed(&pool).await;
    let p = stored(&pool, &c, &storage, "p.png").await;
    backdate(&pool, p.id).await;
    let (job, _, _) = cleanup(&pool, p.id).await;
    holding(&pool, &c, p.id).await;
    let _app = serve(&pool, storage).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(job_state(&pool, job).await, ("cancelled".into(), 0));
    assert_eq!(files::get(&pool, p.id).await.unwrap().state, "live");
    for path in objects(&root, &p) {
        assert!(path.exists(), "{} kept", path.display());
    }
}

/// A key still in use is skipped with the file's lock let go there and then. Left to the
/// connection's trip back to the pool, the rollback waits for that trip, and a size write
/// waits on the file until it lands.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_key_in_use_lets_its_files_lock_go_at_once(pool: PgPool) {
    let (storage, root) = storage(0);
    let c = seed(&pool).await;
    let b = stored(&pool, &c, &storage, "b.png").await;
    holding(&pool, &c, b.id).await;
    hashed(&pool, b.id).await;
    let size = sibling(&b.key, &b.names[1]);
    let slow = common::slow::slow_pool(&pool).await;
    let job = queue_cleanup(&pool, json!({"keys": [size], "storage": "default"}), None).await;
    let _app = serve(&slow, storage).await;
    until("the cleanup is done", async || {
        job_state(&pool, job).await.0 == "done"
    })
    .await;
    let lock = sqlx::query("SELECT 1 FROM files WHERE id = $1 FOR UPDATE NOWAIT")
        .bind(b.id)
        .execute(&pool)
        .await;
    slow.close().await;
    assert!(root.join(&size).exists(), "the key in use is kept");
    assert!(lock.is_ok(), "the file is still locked: {lock:?}");
}

/// A delete storage refuses lets the lock on its directory's files go before the job is
/// retried, as a skipped key does.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_refused_delete_lets_its_files_lock_go_at_once(pool: PgPool) {
    let (storage, _root) = storage(usize::MAX);
    let c = seed(&pool).await;
    let b = stored(&pool, &c, &storage, "b.png").await;
    holding(&pool, &c, b.id).await;
    hashed(&pool, b.id).await;
    let slow = common::slow::slow_pool(&pool).await;
    let stale = sibling(&b.key, "stale.png");
    let job = queue_cleanup(&pool, json!({"keys": [stale], "storage": "default"}), None).await;
    let _app = serve(&slow, storage).await;
    until("the delete is refused", async || {
        let why: Option<String> = sqlx::query_scalar("SELECT last_error FROM jobs WHERE id = $1")
            .bind(job)
            .fetch_one(&pool)
            .await
            .unwrap();
        why.is_some()
    })
    .await;
    let lock = sqlx::query("SELECT 1 FROM files WHERE id = $1 FOR UPDATE NOWAIT")
        .bind(b.id)
        .execute(&pool)
        .await;
    slow.close().await;
    assert!(lock.is_ok(), "the file is still locked: {lock:?}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn keys_cleanups_delete_only_the_named_keys(pool: PgPool) {
    let (default, root) = storage(0);
    let (other, other_root) = named("other", 0);
    let c = seed(&pool).await;
    // A live file whose size a stale cleanup still names.
    let b = stored(&pool, &c, &default, "b.png").await;
    holding(&pool, &c, b.id).await;
    let dir = temp_root();
    let source = dir.join("source");
    std::fs::write(&source, b"x").unwrap();
    let (stale, kept) = ("images/x/stale.png", "images/x/kept.png");
    for s in [&default, &other] {
        for key in [stale, kept] {
            s.put_file(key, &source, "image/png").await.unwrap();
        }
    }
    let size = sibling(&b.key, &b.names[1]);
    let job = queue_cleanup(
        &pool,
        json!({"keys": [stale, size], "storage": "default"}),
        None,
    )
    .await;
    let unnamed = queue_cleanup(&pool, json!({"keys": [kept]}), None).await;
    let _app = serve_all(&pool, vec![default, other]).await;
    until("the cleanup is done", async || {
        job_state(&pool, job).await.0 == "done"
    })
    .await;
    assert!(!root.join(stale).exists(), "the named key is deleted");
    assert!(root.join(kept).exists(), "another key isn't");
    assert!(
        other_root.join(stale).exists(),
        "nor the same key on another storage"
    );
    assert!(
        root.join(&size).exists(),
        "nor a key a live file still serves"
    );
    until("the unnamed cleanup failed", async || {
        job_state(&pool, unnamed).await == ("failed".into(), 1)
    })
    .await;
    assert!(
        root.join(kept).exists(),
        "a cleanup naming no storage deletes nothing"
    );
    let error: String = sqlx::query_scalar("SELECT last_error FROM jobs WHERE id = $1")
        .bind(unnamed)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(error, "the payload names no storage");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_missing_files_cleanup_is_done(pool: PgPool) {
    let (storage, _root) = storage(0);
    let gone = Uuid::now_v7();
    let job = queue_cleanup(
        &pool,
        json!({ "file": gone }),
        Some(format!("{CLEANUP}:{gone}")),
    )
    .await;
    let _app = serve(&pool, storage).await;
    until("the cleanup is done", async || {
        job_state(&pool, job).await == ("done".into(), 1)
    })
    .await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_sweep_requeues_only_what_still_waits(pool: PgPool) {
    // Storage stays down, so whatever is queued again can only fail and wait again.
    let (storage, _root) = storage(usize::MAX);
    let (old, _old_root) = named("old", 0);
    let c = seed(&pool).await;
    // An expired reservation whose cleanup failed.
    let p = stored(&pool, &c, &storage, "p.png").await;
    backdate(&pool, p.id).await;
    let p_job = cleanup(&pool, p.id).await.0;
    fail_for_good(&pool, p_job).await;
    // Gone files: `a` failed twice, `c` failed and has another cleanup queued, `d` sits on a
    // storage the server no longer has.
    let mut gone = Vec::new();
    for (name, on) in [("a.png", &storage), ("c.png", &storage), ("d.png", &old)] {
        let f = stored(&pool, &c, on, name).await;
        let keep = stored(&pool, &c, &storage, &format!("keep-{name}")).await;
        let doc = holding(&pool, &c, f.id).await;
        set_file(&pool, &c, doc, keep.id).await;
        let first = cleanup(&pool, f.id).await.0;
        fail_for_good(&pool, first).await;
        gone.push((f, first));
    }
    let [(a, a_older), (cf, c_failed), (d, d_job)] = gone.try_into().unwrap();
    let a_newer = queue_cleanup(
        &pool,
        json!({ "file": a.id }),
        Some(format!("{CLEANUP}:{}", a.id)),
    )
    .await;
    fail_for_good(&pool, a_newer).await;
    let c_queued = queue_cleanup(
        &pool,
        json!({ "file": cf.id }),
        Some(format!("{CLEANUP}:{}", cf.id)),
    )
    .await;
    // Stale sizes: one on a configured storage, one not.
    let keys = queue_cleanup(
        &pool,
        json!({"keys": ["images/x/s.png"], "storage": "default"}),
        None,
    )
    .await;
    fail_for_good(&pool, keys).await;
    // Refused for its payload: reviving it would only see it refused again.
    let refused = queue_cleanup(
        &pool,
        json!({"keys": "images/x/s.png", "storage": "default"}),
        None,
    )
    .await;
    let keys_old = queue_cleanup(
        &pool,
        json!({"keys": ["images/x/s.png"], "storage": "old"}),
        None,
    )
    .await;
    fail_for_good(&pool, keys_old).await;

    let _app = serve(&pool, storage).await;
    until("the refused cleanup failed", async || {
        job_state(&pool, refused).await == ("failed".into(), 1)
    })
    .await;
    let finished = async || -> Option<OffsetDateTime> {
        sqlx::query_scalar("SELECT finished_at FROM jobs WHERE id = $1")
            .bind(refused)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let refused_at = finished().await;
    sweep_now(&pool).await;
    for (what, job) in [
        ("the expired reservation's", p_job),
        ("the newest of a's", a_newer),
        ("the stale sizes'", keys),
    ] {
        until(&format!("{what} cleanup is queued again"), async || {
            let (state, attempts) = job_state(&pool, job).await;
            state == "queued" && attempts <= 1
        })
        .await;
    }
    for (what, job) in [
        ("a's older cleanup", a_older),
        ("c's failed cleanup, as another is queued", c_failed),
        ("d's cleanup, on a storage not configured", d_job),
        ("stale sizes on a storage not configured", keys_old),
    ] {
        assert_eq!(
            job_state(&pool, job).await,
            ("failed".into(), CLEANUP_ATTEMPTS),
            "{what} stays failed, never run again"
        );
    }
    assert_eq!(
        job_state(&pool, refused).await,
        ("failed".into(), 1),
        "a refused payload isn't revived"
    );
    assert_eq!(finished().await, refused_at, "nor run again");
    assert_ne!(job_state(&pool, c_queued).await.0, "failed");
    assert_eq!(files::get(&pool, d.id).await.unwrap().state, "gone");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_sweep_deletes_ended_sessions(pool: PgPool) {
    let (storage, _root) = storage(0);
    let app = serve(&pool, storage).await;
    let body = common::setup_json(&pool, ADMIN, PASSWORD).await;
    send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
    // Two sessions; one is about to end.
    let _first = signed_in(app.clone(), ADMIN).await;
    let _second = signed_in(app, ADMIN).await;
    sqlx::query(
        "UPDATE sessions SET expires_at = now() - interval '1 second'
         WHERE id = (SELECT id FROM sessions ORDER BY id LIMIT 1)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sweep_now(&pool).await;
    // The sweep marks itself done before its work, so wait for the delete too.
    until("only the live session is left", async || {
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
            .fetch_one(&pool)
            .await
            .unwrap();
        left == 1
    })
    .await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_failing_sweep_still_has_a_next_run(pool: PgPool) {
    let (storage, _root) = storage(usize::MAX);
    let c = seed(&pool).await;
    let a = stored(&pool, &c, &storage, "a.png").await;
    let b = stored(&pool, &c, &storage, "b.png").await;
    let doc = holding(&pool, &c, a.id).await;
    set_file(&pool, &c, doc, b.id).await;
    let failed = cleanup(&pool, a.id).await.0;
    fail_for_good(&pool, failed).await;
    // The database refuses the sweep's work: reviving a failed cleanup.
    sqlx::query(
        "CREATE FUNCTION refuse() RETURNS trigger LANGUAGE plpgsql AS
         $$ BEGIN RAISE EXCEPTION 'the database is failing'; END $$",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER no_revive BEFORE UPDATE ON jobs FOR EACH ROW
         WHEN (OLD.kind = 'file_cleanup' AND OLD.state = 'failed' AND NEW.state = 'queued')
         EXECUTE FUNCTION refuse()",
    )
    .execute(&pool)
    .await
    .unwrap();
    let _app = serve(&pool, storage).await;
    let first = sweep_now(&pool).await;
    assert_eq!(
        job_state(&pool, failed).await.0,
        "failed",
        "the work failed"
    );
    let next = queued_sweep(&pool).await;
    assert_ne!(next, first, "but the next sweep is queued");

    // The database refuses even queuing the next one: the sweep itself waits and retries.
    sqlx::query(
        "CREATE TRIGGER no_sweep BEFORE INSERT ON jobs FOR EACH ROW
         WHEN (NEW.kind = 'file_cleanup_sweep') EXECUTE FUNCTION refuse()",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(sweep_now(&pool).await, next);
    let status = jobs::status(&pool, next).await.unwrap().unwrap();
    assert_eq!((status.state.as_str(), status.attempts), ("queued", 1));
    assert_eq!(
        status.max_attempts,
        i32::MAX,
        "it never runs out of attempts"
    );

    // Once the database is back, the same sweep runs and revives the cleanup.
    sqlx::raw_sql("DROP TRIGGER no_sweep ON jobs; DROP TRIGGER no_revive ON jobs")
        .execute(&pool)
        .await
        .unwrap();
    due_now(&pool, next).await;
    until("the sweep is done", async || {
        job_state(&pool, next).await.0 == "done"
    })
    .await;
    until("the cleanup is queued again", async || {
        let (state, attempts) = job_state(&pool, failed).await;
        state == "queued" && attempts <= 1
    })
    .await;
    assert_ne!(queued_sweep(&pool).await, next);
}

// Regenerating sizes when a schema changes, and removing uploads.

/// A test's spool and store, removed with everything in them when the test is done.
struct Dirs {
    spool: PathBuf,
    store: PathBuf,
    _base: tempfile::TempDir,
}

fn dirs() -> Dirs {
    let base = temp_root().0;
    let d = Dirs {
        spool: base.path().join("spool"),
        store: base.path().join("store"),
        _base: base,
    };
    std::fs::create_dir_all(&d.spool).unwrap();
    std::fs::create_dir_all(&d.store).unwrap();
    d
}

fn api_options(d: &Dirs, workers: usize, inline_rows: Option<i64>) -> Options {
    let storages = Storages::open(&std::collections::BTreeMap::from([(
        "default".into(),
        StorageConfig::local(&d.store),
    )]))
    .unwrap();
    options_on(d, storages, workers, inline_rows)
}

fn options_on(d: &Dirs, storages: Storages, workers: usize, inline_rows: Option<i64>) -> Options {
    Options {
        jobs: JobsConfig {
            workers,
            ..JobsConfig::default()
        },
        uploads: UploadsConfig {
            temp_dir: d.spool.clone(),
            storages: Arc::new(storages),
            ..UploadsConfig::default()
        },
        schema_inline_rows: inline_rows,
        ..Options::default()
    }
}

/// The API over `d` with no workers, signed in as its first Admin.
async fn api(pool: &PgPool, d: &Dirs) -> Router {
    api_with(pool, d, None).await
}

async fn api_with(pool: &PgPool, d: &Dirs, inline_rows: Option<i64>) -> Router {
    let app = tachyon_api::router_with(pool.clone(), api_options(d, 0, inline_rows))
        .await
        .unwrap();
    let setup = common::setup_json(pool, ADMIN, PASSWORD).await;
    let res = send(&app, "POST", "/api/setup", Some(&setup.to_string())).await;
    if res.status != 201 {
        assert_eq!(res.status, 403, "setup: {}", res.json);
    }
    signed_in(app, ADMIN).await
}

/// The API with no workers, signed in as its first Admin, its files on `store` (over
/// `d.store`).
async fn api_on(pool: &PgPool, d: &Dirs, store: Arc<dyn ObjectStore>) -> Router {
    let storage = Storage::with_store("default", store, None, StorageConfig::local(&d.store));
    let storages = Storages(std::collections::HashMap::from([(
        "default".to_owned(),
        Arc::new(storage),
    )]));
    let app = tachyon_api::router_with(pool.clone(), options_on(d, storages, 0, None))
        .await
        .unwrap();
    let setup = common::setup_json(pool, ADMIN, PASSWORD).await;
    let res = send(&app, "POST", "/api/setup", Some(&setup.to_string())).await;
    assert_eq!(res.status, 201, "setup: {}", res.json);
    signed_in(app, ADMIN).await
}

/// A job worker over a pool of its own; closing that pool stops it.
async fn worker(pool: &PgPool, d: &Dirs) -> PgPool {
    worker_with(pool, api_options(d, 1, None)).await
}

/// A job worker with `options`, over a pool of its own; closing that pool stops it.
async fn worker_with(pool: &PgPool, options: Options) -> PgPool {
    let own = PgPoolOptions::new()
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    // Its workers run on their own; the router isn't needed.
    let _ = tachyon_api::router_with(own.clone(), options)
        .await
        .unwrap();
    own
}

/// How many size jobs a walk queued are done. Waited on rather than `busy`: a job's due
/// time comes from this server's clock, which can run ahead of the database's, and `busy`
/// passes over a job that isn't due there yet, such as the one a walk has just queued.
async fn sizes_remade(pool: &PgPool) -> i64 {
    count(
        pool,
        "SELECT count(*) FROM jobs
         WHERE kind = 'image_sizes' AND payload->>'regenerate' = 'true' AND state = 'done'",
    )
    .await
}

/// Whether any job is due or running, other than the hourly sweep.
async fn busy(pool: &PgPool) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM jobs WHERE kind <> 'file_cleanup_sweep'
           AND (state = 'running' OR (state = 'queued' AND run_at <= now())))",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn ok(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Value {
    let res = send(app, method, uri, body.map(|b| b.to_string()).as_deref()).await;
    assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    res.json
}

fn media(upload: Value, extra: Value) -> Value {
    let mut schema = json!({
        "slug": "media", "upload": upload,
        "fields": [{"name": "alt", "type": "text"}]
    });
    schema
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    schema
}

async fn change(app: &Router, slug: &str, schema: Value, confirm: bool) -> Res {
    let body = json!({"schema": schema, "confirm": confirm});
    send(
        app,
        "PUT",
        &format!("/api/admin/collections/{slug}"),
        Some(&body.to_string()),
    )
    .await
}

/// The status `url` (a full URL) is served with, and its bytes.
async fn fetch(app: &Router, url: &Value) -> (u16, Vec<u8>) {
    let url = url::Url::parse(url.as_str().unwrap_or_else(|| panic!("no url: {url}"))).unwrap();
    let res = app
        .clone()
        .oneshot(
            axum::http::Request::get(url.path())
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = res.status().as_u16();
    let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, body)
}

/// The file document `id` holds in its published copy, or else its draft.
async fn held(pool: &PgPool, id: &Value) -> Uuid {
    sqlx::query_scalar("SELECT coalesce(published_file, draft_file) FROM documents WHERE id = $1")
        .bind(id.as_str().unwrap().parse::<Uuid>().unwrap())
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn count(pool: &PgPool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn changing_image_sizes_regenerates(pool: PgPool) {
    let d = dirs();
    let app = api(&pool, &d).await;
    let thumb = |w: u32, h: u32| json!({"name": "thumbnail", "width": w, "height": h});
    let versions = json!({"versions": {"maxVersions": 10}});
    let schema = media(json!({"imageSizes": [thumb(400, 300)]}), versions.clone());
    ok(&app, "POST", "/api/admin/collections", Some(schema)).await;
    let mut ids = Vec::new();
    for n in 0..3 {
        let res = upload(
            &app,
            "POST",
            "/api/media",
            Some(&png(800, 600)),
            &format!("{n}.png"),
            None,
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.json);
        ids.push(res.json["id"].clone());
    }
    let first = ids[0].as_str().unwrap().to_owned();
    // A second version of the first, holding the same file.
    ok(
        &app,
        "PATCH",
        &format!("/api/media/{first}"),
        Some(json!({"alt": "two"})),
    )
    .await;
    let w = worker(&pool, &d).await;
    until("the first sizes are made", async || !busy(&pool).await).await;
    w.close().await;
    let mut old = Vec::new();
    for id in &ids {
        let file = files::get(&pool, held(&pool, id).await).await.unwrap();
        assert_eq!(file.sizes["thumbnail"]["width"], 400, "{:?}", file.sizes);
        for name in file.names.iter().filter(|n| n.contains("400x300")) {
            old.push(d.store.join(sibling(&file.key, name)));
        }
    }
    assert_eq!(old.len(), 9, "a png, avif and webp each: {old:?}");
    assert!(old.iter().all(|p| p.exists()));

    // The thumbnail shrinks and a card is added.
    let card = json!({"name": "card", "width": 768});
    let schema = media(json!({"imageSizes": [thumb(300, 200), card]}), versions);
    let res = change(&app, "media", schema, false).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM jobs WHERE kind = 'regenerate_sizes' AND state = 'queued'"
        )
        .await,
        1
    );
    // Until the jobs run, reads show the old sizes.
    for id in &ids {
        let doc = ok(
            &app,
            "GET",
            &format!("/api/media/{}", id.as_str().unwrap()),
            None,
        )
        .await;
        assert_eq!(doc["sizes"]["thumbnail"]["width"], 400, "{doc}");
        assert!(doc["sizes"]["card"].is_null(), "{doc}");
    }

    let w = worker(&pool, &d).await;
    until(
        "every size is made again and the old ones deleted",
        async || !busy(&pool).await && old.iter().all(|p| !p.exists()),
    )
    .await;
    w.close().await;
    for id in &ids {
        let doc = ok(
            &app,
            "GET",
            &format!("/api/media/{}", id.as_str().unwrap()),
            None,
        )
        .await;
        let sizes = &doc["sizes"];
        assert_eq!(
            (&sizes["thumbnail"]["width"], &sizes["thumbnail"]["height"]),
            (&json!(300), &json!(200)),
            "{sizes}"
        );
        assert_eq!(sizes["card"]["width"], 768, "{sizes}");
        for size in ["thumbnail", "card"] {
            assert_eq!(fetch(&app, &sizes[size]["url"]).await.0, 200, "{sizes}");
        }
        let file = files::get(&pool, held(&pool, id).await).await.unwrap();
        assert!(
            !file.names.iter().any(|n| n.contains("400x300")),
            "{:?}",
            file.names
        );
    }
    // Every version holding a file says what it has now.
    let stale = count(
        &pool,
        "SELECT count(*) FROM versions WHERE data->'sizes'->'thumbnail'->>'width' <> '300'
           OR data->'sizes'->'card' IS NULL OR data->'sizes'->'card' = 'null'",
    )
    .await;
    assert_eq!(stale, 0);
    // Restoring the first version serves working sizes.
    let list = ok(&app, "GET", &format!("/api/media/{first}/versions"), None).await;
    let docs = list["docs"].as_array().unwrap();
    let oldest = docs.last().unwrap()["id"].as_str().unwrap();
    let restored = ok(
        &app,
        "POST",
        &format!("/api/media/{first}/versions/{oldest}/restore"),
        None,
    )
    .await;
    let restored = match restored.get("doc") {
        Some(doc) => doc.clone(),
        None => restored,
    };
    for size in ["thumbnail", "card"] {
        let url = &restored["sizes"][size]["url"];
        assert_eq!(fetch(&app, url).await.0, 200, "{restored}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn regeneration_takes_the_focal_point_from_the_document(pool: PgPool) {
    let d = dirs();
    let app = api(&pool, &d).await;
    let square = json!({"imageSizes": [{"name": "square", "width": 200, "height": 200}]});
    let drafts = json!({"versions": {"drafts": true, "maxVersions": 10}});
    let mut off = square.clone();
    off["focalPoint"] = json!(false);
    let schema = media(off, drafts.clone());
    ok(&app, "POST", "/api/admin/collections", Some(schema)).await;
    let halves = image::RgbImage::from_fn(1000, 500, |x, _| {
        if x < 500 {
            image::Rgb([255, 0, 0])
        } else {
            image::Rgb([0, 0, 255])
        }
    });
    let image = fixtures::encoded(
        &image::DynamicImage::ImageRgb8(halves),
        image::ImageFormat::Png,
    );
    let res = upload(&app, "POST", "/api/media", Some(&image), "a.png", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let id = res.json["id"].as_str().unwrap().to_owned();
    ok(&app, "POST", &format!("/api/media/{id}/publish"), None).await;
    let uuid = id.parse::<Uuid>().unwrap();
    let (published, draft): (Option<Uuid>, Option<Uuid>) =
        sqlx::query_as("SELECT published_file, draft_file FROM documents WHERE id = $1")
            .bind(uuid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(published, draft, "one file for both copies");
    // Both copies holding one file, each with its own focalX, the published copy's on the
    // blue side, the draft's on the red. No write makes that now (without a focal point
    // there are no focal fields, and with one a focal write makes a new file), so it's set
    // here, to keep which copy wins pinned.
    sqlx::query(
        "UPDATE documents SET published = published || '{\"focalX\": 90}',
                              draft = draft || '{\"focalX\": 10}' WHERE id = $1",
    )
    .bind(uuid)
    .execute(&pool)
    .await
    .unwrap();

    let res = change(&app, "media", media(square, drafts), false).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let w = worker(&pool, &d).await;
    until("the sizes are made again", async || {
        !busy(&pool).await && sizes_remade(&pool).await == 1
    })
    .await;
    w.close().await;
    // The draft's focal point wins: it's the newer edit, and what publishing takes.
    let draft = ok(&app, "GET", &format!("/api/media/{id}?draft=true"), None).await;
    assert_eq!(draft["focalX"], 10, "{draft}");
    let (status, body) = fetch(&app, &draft["sizes"]["square"]["url"]).await;
    assert_eq!(status, 200, "{draft}");
    let made = image::load_from_memory(&body).unwrap().to_rgb8();
    let [r, _, b] = made.get_pixel(100, 100).0;
    assert!(r > 200 && b < 50, "the centre is red: {r} {b}");
    let published = ok(&app, "GET", &format!("/api/media/{id}"), None).await;
    assert_eq!(published["focalX"], 90, "{published}");
    let entry = |doc: &Value| {
        let e = &doc["sizes"]["square"];
        (e["filename"].clone(), e["filesize"].clone())
    };
    assert_eq!(
        entry(&published),
        entry(&draft),
        "one file, one set of sizes"
    );
}

/// `n` live files of `c`, each held by a document of its own, nothing stored.
async fn many(pool: &PgPool, c: &Collection, n: usize) -> Vec<Uuid> {
    let mut ids = Vec::new();
    for i in 0..n {
        let name = format!("{i}.png");
        let f = NewFile {
            collection_id: c.id,
            storage: "default",
            filename: &name,
            scope: "",
            mime_type: "image/png",
            filesize: 3,
            width: Some(4),
            height: Some(3),
            focal: (50.0, 50.0),
            blurhash: None,
            sha256: None,
            stored_sha256: None,
            issued_to: None,
            document: None,
        };
        let file = files::reserve(pool, &f, |id, name| {
            object_key(None, "images", id, name).map_err(|e| e.to_string())
        })
        .await
        .unwrap();
        holding(pool, c, file.id).await;
        ids.push(file.id);
    }
    ids.sort();
    ids
}

/// `c`'s schema with a `thumb` size `width` wide.
fn sized(c: &Collection, width: u32) -> CollectionSchema {
    let mut schema = c.schema.0.clone();
    let mut upload = schema.upload.clone().unwrap();
    upload.image_sizes =
        vec![serde_json::from_value(json!({"name": "thumb", "width": width})).unwrap()];
    schema.upload = Some(upload);
    schema
}

async fn apply(pool: &PgPool, schema: &CollectionSchema) {
    tachyon_db::schema_change::apply(
        pool,
        "images",
        schema,
        &tachyon_core::diff::Renames::new(),
        true,
        None,
    )
    .await
    .unwrap();
}

/// The walks of `c`: each batch's `after` and state, oldest first.
async fn walks(pool: &PgPool, c: &Collection) -> Vec<(Option<Uuid>, String)> {
    sqlx::query_as(
        "SELECT (payload->>'after')::uuid, state FROM jobs
         WHERE kind = 'regenerate_sizes' AND collection_id = $1 ORDER BY id",
    )
    .bind(c.id)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The files of `c` given a size job to make every size again since `since`.
async fn regenerated(pool: &PgPool, since: OffsetDateTime) -> Vec<Uuid> {
    sqlx::query_scalar(
        "SELECT DISTINCT (payload->>'file')::uuid FROM jobs
         WHERE kind = 'image_sizes' AND payload->>'regenerate' = 'true' AND created_at >= $1
         ORDER BY 1",
    )
    .bind(since)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn regeneration_walks_every_batch(pool: PgPool) {
    let c = seed_with(
        &pool,
        json!({"upload": {"imageSizes": [{"name": "thumb", "width": 10}]}}),
    )
    .await;
    let ids = many(&pool, &c, 250).await;
    let since = common::db_now(&pool).await;
    apply(&pool, &sized(&c, 20)).await;
    let (store, _root) = storage(0);
    let _app = serve(&pool, store).await;
    until("the walk is done", async || {
        walks(&pool, &c)
            .await
            .iter()
            .filter(|(_, s)| s == "done")
            .count()
            == 3
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let w = walks(&pool, &c).await;
    assert_eq!(
        w,
        [
            (None, "done".into()),
            (Some(ids[99]), "done".into()),
            (Some(ids[199]), "done".into()),
        ],
        "three batches, each from where the last stopped, and no fourth"
    );
    let keyed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE kind = 'regenerate_sizes'
         AND dedupe_key = 'regenerate_sizes:' || $1::text",
    )
    .bind(c.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(keyed, 3, "every batch can be replaced by a newer walk");
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM jobs WHERE kind = 'regenerate_sizes' AND max_attempts <> 20"
        )
        .await,
        0,
        "a walk keeps trying as a cleanup does"
    );
    assert_eq!(regenerated(&pool, since).await, ids);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_change_mid_walk_starts_it_again(pool: PgPool) {
    let c = seed_with(
        &pool,
        json!({"upload": {"imageSizes": [{"name": "thumb", "width": 10}]}}),
    )
    .await;
    let ids = many(&pool, &c, 150).await;
    apply(&pool, &sized(&c, 20)).await;
    // As if its first batch had run: the walk goes on from the 100th file.
    sqlx::query(
        "UPDATE jobs SET payload = jsonb_build_object('after', $2::text)
         WHERE kind = 'regenerate_sizes' AND collection_id = $1",
    )
    .bind(c.id)
    .bind(ids[99].to_string())
    .execute(&pool)
    .await
    .unwrap();
    let since = common::db_now(&pool).await;
    let c = collections::get_by_slug(&pool, "images").await.unwrap();
    apply(&pool, &sized(&c, 30)).await;
    assert_eq!(
        walks(&pool, &c).await,
        [(Some(ids[99]), "cancelled".into()), (None, "queued".into()),],
        "the newer walk replaces the older, from the start"
    );
    let (store, _root) = storage(0);
    let _app = serve(&pool, store).await;
    until("the new walk is done", async || {
        walks(&pool, &c)
            .await
            .iter()
            .filter(|(_, s)| s == "done")
            .count()
            == 2
    })
    .await;
    assert_eq!(
        regenerated(&pool, since).await,
        ids,
        "every file, the first 100 too"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn other_upload_options_dont_regenerate(pool: PgPool) {
    let c = seed_with(
        &pool,
        json!({"upload": {"imageSizes": [{"name": "thumb", "width": 10}]}}),
    )
    .await;
    many(&pool, &c, 1).await;
    let mut schema = c.schema.0.clone();
    let mut upload = schema.upload.clone().unwrap();
    upload.mime_types = vec!["image/*".into()];
    upload.static_dir = Some("pictures".into());
    schema.upload = Some(upload);
    apply(&pool, &schema).await;
    assert_eq!(walks(&pool, &c).await, []);
    // Options that shape only the original at upload, or how strictly it's decoded then:
    // sizes are made from the stored original, so nothing they make changes.
    let c = collections::get_by_slug(&pool, "images").await.unwrap();
    for option in [
        json!({"formatOptions": {"format": "webp"}}),
        json!({"resizeOptions": {"width": 100}}),
        json!({"trimOptions": {"threshold": 10}}),
        json!({"constructorOptions": {"failOn": "none"}}),
    ] {
        let mut upload = serde_json::to_value(c.schema.upload.clone().unwrap()).unwrap();
        upload
            .as_object_mut()
            .unwrap()
            .extend(option.as_object().unwrap().clone());
        let mut schema = c.schema.0.clone();
        schema.upload = Some(serde_json::from_value(upload).unwrap());
        apply(&pool, &schema).await;
        assert_eq!(walks(&pool, &c).await, [], "{option}");
        apply(&pool, &c.schema.0).await;
    }
    // Without sizes before or after, an option sizes are made with remakes nothing.
    let mut schema = collections::get_by_slug(&pool, "images")
        .await
        .unwrap()
        .schema
        .0;
    let mut upload = schema.upload.clone().unwrap();
    upload.image_sizes = Vec::new();
    schema.upload = Some(upload.clone());
    apply(&pool, &schema).await;
    let dropped = walks(&pool, &c).await.len();
    assert_eq!(dropped, 1, "dropping the sizes walks, to delete them");
    upload.with_metadata = true;
    schema.upload = Some(upload);
    apply(&pool, &schema).await;
    assert_eq!(walks(&pool, &c).await.len(), dropped);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn removing_upload_needs_confirm(pool: PgPool) {
    let d = dirs();
    let app = api(&pool, &d).await;
    let versions = json!({"versions": {"maxVersions": 10}});
    let schema = media(json!(true), versions);
    ok(&app, "POST", "/api/admin/collections", Some(schema)).await;
    let posts = json!({"slug": "posts", "fields": [
        {"name": "title", "type": "text"},
        {"name": "cover", "type": "upload", "relationTo": "media"}]});
    ok(&app, "POST", "/api/admin/collections", Some(posts)).await;
    let a = upload(&app, "POST", "/api/media", Some(&png(4, 3)), "a.png", None).await;
    assert_eq!(a.status, 201, "{}", a.json);
    let b = upload(&app, "POST", "/api/media", Some(&png(4, 3)), "b.png", None).await;
    assert_eq!(b.status, 201, "{}", b.json);
    let (a, b) = (a.json["id"].clone(), b.json["id"].clone());
    let (a_id, b_id) = (a.as_str().unwrap(), b.as_str().unwrap());
    let first_b = held(&pool, &b).await;
    // B's first file is now held only by a version of B.
    let res = upload(
        &app,
        "PATCH",
        &format!("/api/media/{b_id}"),
        Some(&png(5, 3)),
        "c.png",
        None,
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    // A is in the trash.
    ok(&app, "DELETE", &format!("/api/media/{a_id}"), None).await;
    // D's copies hold no file; only its version does.
    let d_doc = upload(&app, "POST", "/api/media", Some(&png(4, 3)), "e.png", None).await;
    assert_eq!(d_doc.status, 201, "{}", d_doc.json);
    let d_file = held(&pool, &d_doc.json["id"]).await;
    sqlx::query("UPDATE documents SET published_file = NULL, draft_file = NULL WHERE id = $1")
        .bind(d_doc.json["id"].as_str().unwrap().parse::<Uuid>().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    let held_files: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM files ORDER BY id")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(held_files.len(), 4);
    assert!(held_files.contains(&d_file));
    assert!(held_files.contains(&first_b));
    // An upload under way.
    let c = collections::get_by_slug(&pool, "media").await.unwrap();
    let pending = files::reserve(
        &pool,
        &NewFile {
            collection_id: c.id,
            storage: "default",
            filename: "d.png",
            scope: "",
            mime_type: "image/png",
            filesize: 3,
            width: Some(4),
            height: Some(3),
            focal: (50.0, 50.0),
            blurhash: None,
            sha256: None,
            stored_sha256: None,
            issued_to: None,
            document: None,
        },
        |id, name| object_key(None, "media", id, name).map_err(|e| e.to_string()),
    )
    .await
    .unwrap();
    // A walk and a size job waiting on the collection.
    let mut conn = pool.acquire().await.unwrap();
    jobs::add(&mut conn, &files::regenerate_job(c.id, None))
        .await
        .unwrap();
    jobs::add(
        &mut conn,
        &NewJob {
            kind: "image_sizes",
            document_id: None,
            collection_id: Some(c.id),
            payload: json!({"file": first_b}),
            run_at: common::db_now(&pool).await,
            dedupe_key: Some(format!("image_sizes:{first_b}")),
            created_by: None,
            key_id: None,
            max_attempts: None,
        },
    )
    .await
    .unwrap();
    drop(conn);

    // Upload fields point at media: no confirm passes that.
    let off = json!({"slug": "media", "versions": {"maxVersions": 10},
                     "fields": [{"name": "alt", "type": "text"}]});
    let referrer = "media can't stop holding files while these upload fields point at it: posts.cover; change them first";
    for confirm in [false, true] {
        let res = change(&app, "media", off.clone(), confirm).await;
        assert_eq!(res.status, 409, "{}", res.json);
        assert_eq!(res.json["detail"], referrer, "{}", res.json);
    }
    let posts = json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]});
    let res = change(&app, "posts", posts, true).await;
    assert_eq!(res.status, 200, "{}", res.json);

    // Without confirm: a 409 counting the documents holding files, trashed and
    // version-only ones too, and nothing changes.
    let res = change(&app, "media", off.clone(), false).await;
    assert_eq!(res.status, 409, "{}", res.json);
    assert_eq!(
        res.json["detail"],
        "3 documents hold files; they'll be removed. This change removes or retypes fields, \
         or leaves documents that won't validate. Send it again with \"confirm\": true to go ahead.",
        "{}",
        res.json
    );
    assert_eq!(res.json["preview"]["holdingFiles"], 3, "{}", res.json);
    let stored = ok(&app, "GET", "/api/admin/collections/media", None).await;
    assert_eq!(stored["schema"]["upload"], true, "{stored}");
    assert_eq!(
        count(&pool, "SELECT count(*) FROM files WHERE state = 'live'").await,
        4
    );

    // With it: every file reference goes, and every file is released.
    let res = change(&app, "media", off, true).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM documents
             WHERE published_file IS NOT NULL OR draft_file IS NOT NULL"
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM versions WHERE file_id IS NOT NULL"
        )
        .await,
        0
    );
    assert!(count(&pool, "SELECT count(*) FROM versions").await >= 4);
    // Nothing is left to make sizes for: the walk and the size job are cancelled, not
    // left to fail.
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM jobs WHERE kind IN ('image_sizes', 'regenerate_sizes')
             AND state <> 'cancelled'"
        )
        .await,
        0
    );
    for id in held_files.iter().chain([&pending.id]) {
        let row = files::get(&pool, *id).await.unwrap();
        assert_eq!(row.state, "gone", "{id}");
        let n: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM jobs WHERE kind = 'file_cleanup' AND state = 'queued'
             AND payload->>'file' = $1",
        )
        .bind(id.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(n, 1, "one cleanup for {id}");
    }
    // The pending file's cleanup keeps its grace: an upload still storing it may land.
    let (pending_job, _, _) = cleanup(&pool, pending.id).await;
    let at = jobs::status(&pool, pending_job)
        .await
        .unwrap()
        .unwrap()
        .run_at;
    assert!(at > OffsetDateTime::now_utc() + time::Duration::minutes(50));
    let doc = ok(&app, "GET", &format!("/api/media/{b_id}"), None).await;
    assert!(doc.get("filename").is_none(), "{doc}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn removing_upload_from_a_big_collection_runs_as_a_job(pool: PgPool) {
    let d = dirs();
    let app = api_with(&pool, &d, Some(0)).await;
    ok(
        &app,
        "POST",
        "/api/admin/collections",
        Some(media(json!(true), json!({}))),
    )
    .await;
    // An upload collection's hash indexes make its create a job too, at this limit.
    let w = worker(&pool, &d).await;
    until("the collection is made", async || !busy(&pool).await).await;
    w.close().await;
    // The worker made it; this server learns of it through NOTIFY, which can land after
    // the job is done.
    until("the server knows the collection", async || {
        send(&app, "GET", "/api/media", None).await.status == 200
    })
    .await;
    let res = upload(&app, "POST", "/api/media", Some(&png(4, 3)), "a.png", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let file = files::get(&pool, held(&pool, &res.json["id"]).await)
        .await
        .unwrap();
    let object = d.store.join(&file.key);
    assert!(object.exists());
    let off = json!({"slug": "media", "fields": [{"name": "alt", "type": "text"}]});
    let res = change(&app, "media", off, true).await;
    assert_eq!(res.status, 202, "{}", res.json);
    let w = worker(&pool, &d).await;
    until("the file is cleaned up", async || {
        !row_exists(&pool, file.id).await && !object.exists()
    })
    .await;
    w.close().await;
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM documents WHERE published_file IS NOT NULL"
        )
        .await,
        0
    );
}

/// `url` (a full URL) fetched, `If-None-Match` sent when there's a `tag`: its status, its
/// ETag and its bytes.
async fn fetch_tagged(app: &Router, url: &Value, tag: Option<&str>) -> (u16, String, Vec<u8>) {
    let url = url::Url::parse(url.as_str().unwrap_or_else(|| panic!("no url: {url}"))).unwrap();
    let mut req = axum::http::Request::get(url.path());
    if let Some(tag) = tag {
        req = req.header("if-none-match", tag);
    }
    let res = app
        .clone()
        .oneshot(req.body(axum::body::Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status().as_u16();
    let etag = res
        .headers()
        .get("etag")
        .map(|v| v.to_str().unwrap().to_owned())
        .unwrap_or_default();
    let body = res.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, etag, body)
}

/// The `Last-Modified` `url` (a full URL) is served with, if any.
async fn last_modified(app: &Router, url: &Value) -> Option<String> {
    let url = url::Url::parse(url.as_str().unwrap()).unwrap();
    let res = app
        .clone()
        .oneshot(
            axum::http::Request::get(url.path())
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    res.headers()
        .get("last-modified")
        .map(|v| v.to_str().unwrap().to_owned())
}

/// The red, green and blue of the centre of PNG `bytes`.
fn centre(bytes: &[u8]) -> [u8; 3] {
    let img = image::load_from_memory(bytes).unwrap().to_rgb8();
    img.get_pixel(img.width() / 2, img.height() / 2).0
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_size_remade_under_its_name_gets_a_new_etag(pool: PgPool) {
    let d = dirs();
    let app = api(&pool, &d).await;
    let square = |position: &str| {
        json!({"imageSizes": [{"name": "square", "width": 200, "height": 200,
                               "position": position}]})
    };
    let schema = media(square("left"), json!({}));
    ok(&app, "POST", "/api/admin/collections", Some(schema)).await;
    let halves = image::RgbImage::from_fn(1000, 500, |x, _| {
        if x < 500 {
            image::Rgb([255, 0, 0])
        } else {
            image::Rgb([0, 0, 255])
        }
    });
    let image = fixtures::encoded(
        &image::DynamicImage::ImageRgb8(halves),
        image::ImageFormat::Png,
    );
    let res = upload(&app, "POST", "/api/media", Some(&image), "a.png", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let id = res.json["id"].as_str().unwrap().to_owned();
    let w = worker(&pool, &d).await;
    until("the sizes are made", async || !busy(&pool).await).await;
    w.close().await;
    let before = ok(&app, "GET", &format!("/api/media/{id}"), None).await;
    let url = before["sizes"]["square"]["url"].clone();
    let (status, old_tag, old_bytes) = fetch_tagged(&app, &url, None).await;
    assert_eq!(status, 200);
    assert_eq!(centre(&old_bytes)[0], 255, "cut from the left: red");
    // A size has no date to go stale by; caches go by its ETag. The original keeps its.
    assert_eq!(last_modified(&app, &url).await, None);
    assert!(last_modified(&app, &before["url"]).await.is_some());

    let res = change(&app, "media", media(square("right"), json!({})), false).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let w = worker(&pool, &d).await;
    until("the size is made again", async || {
        !busy(&pool).await && sizes_remade(&pool).await == 1
    })
    .await;
    w.close().await;
    let after = ok(&app, "GET", &format!("/api/media/{id}"), None).await;
    assert_eq!(
        after["sizes"]["square"]["url"], url,
        "the same name: {after}"
    );

    let (status, new_tag, new_bytes) = fetch_tagged(&app, &url, None).await;
    assert_eq!(status, 200);
    assert_eq!(centre(&new_bytes)[2], 255, "cut from the right: blue");
    assert_ne!(new_tag, old_tag, "new bytes, a new ETag");
    // A cache holding the old bytes asks with their ETag, and gets the new ones.
    let (status, tag, bytes) = fetch_tagged(&app, &url, Some(&old_tag)).await;
    assert_eq!((status, tag.as_str()), (200, new_tag.as_str()));
    assert_eq!(bytes, new_bytes);
    // A date alone never passes for the size's bytes.
    let now = httpdate::fmt_http_date(std::time::SystemTime::now());
    let res = app
        .clone()
        .oneshot(
            axum::http::Request::get(url::Url::parse(url.as_str().unwrap()).unwrap().path())
                .header("if-modified-since", &now)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 200);
    // One holding the new bytes is told they're still good.
    let (status, _, bytes) = fetch_tagged(&app, &url, Some(&new_tag)).await;
    assert_eq!((status, bytes.len()), (304, 0));
}

/// A failed walk, its collection's `latest` or not, queued for collection `c`.
async fn failed_walk(pool: &PgPool, c: Uuid) -> Uuid {
    let mut conn = pool.acquire().await.unwrap();
    let id = jobs::add(&mut conn, &files::regenerate_job(c, None))
        .await
        .unwrap();
    sqlx::query(
        "UPDATE jobs SET state = 'failed', attempts = 20, finished_at = now() WHERE id = $1",
    )
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
    id
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn failed_walks_are_requeued_when_theyre_the_latest(pool: PgPool) {
    let (store, _root) = storage(0);
    let _app = serve(&pool, store).await;
    let (lone, older) = (Uuid::now_v7(), Uuid::now_v7());
    // The latest walk of its collection, failed: worth going on with.
    let latest = failed_walk(&pool, lone).await;
    // One a newer walk followed, which finished: that one's work stands.
    let stale = failed_walk(&pool, older).await;
    let newer = failed_walk(&pool, older).await;
    sqlx::query("UPDATE jobs SET state = 'done' WHERE id = $1")
        .bind(newer)
        .execute(&pool)
        .await
        .unwrap();
    sweep_now(&pool).await;
    until("the latest walk runs again", async || {
        job_state(&pool, latest).await.0 != "failed"
    })
    .await;
    assert_eq!(job_state(&pool, stale).await.0, "failed");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_walk_batch_takes_no_savepoint_per_file(pool: PgPool) {
    let c = seed_with(
        &pool,
        json!({"upload": {"imageSizes": [{"name": "thumb", "width": 10}]}}),
    )
    .await;
    many(&pool, &c, 100).await;
    // What the batch queues, as it queues it, on one connection in one transaction.
    let mut tx = pool.begin().await.unwrap();
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM files ORDER BY id")
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    let now = common::db_now(&pool).await;
    let batch: Vec<NewJob> = ids
        .iter()
        .map(|id| NewJob {
            kind: "image_sizes",
            document_id: None,
            collection_id: Some(c.id),
            payload: json!({"file": id, "regenerate": true}),
            run_at: now,
            dedupe_key: Some(format!("image_sizes:{id}")),
            created_by: None,
            key_id: None,
            max_attempts: None,
        })
        .collect();
    jobs::enqueue_all(&mut tx, &batch).await.unwrap();
    assert_eq!(subxacts(&mut tx).await, (0, false));
    tx.commit().await.unwrap();
    // And the walk itself, run by a worker, queues one job per file.
    apply(&pool, &sized(&c, 20)).await;
    let (store, _root) = storage(0);
    let _app = serve(&pool, store).await;
    until("the walk is done", async || {
        walks(&pool, &c).await.iter().any(|(_, s)| s == "done")
    })
    .await;
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM jobs WHERE kind = 'image_sizes' AND state <> 'cancelled'"
        )
        .await,
        100
    );
}

/// This connection's subtransactions in its open transaction: how many, and whether
/// Postgres's cache of them overflowed.
async fn subxacts(conn: &mut sqlx::PgConnection) -> (i32, bool) {
    sqlx::query_as(
        "SELECT subxact_count, subxact_overflowed FROM pg_stat_get_backend_subxact(
             (SELECT b FROM pg_stat_get_backend_idset() b
              WHERE pg_stat_get_backend_pid(b) = pg_backend_pid()))",
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_size_written_again_mid_read_is_read_again(pool: PgPool) {
    let d = dirs();
    let store = Arc::new(Shifting {
        inner: LocalFileSystem::new_with_prefix(&d.store).unwrap(),
        changes: AtomicUsize::new(0),
        tag: AtomicUsize::new(0),
        no_etag: false,
    });
    let app = api_on(&pool, &d, store.clone()).await;
    ok(
        &app,
        "POST",
        "/api/admin/collections",
        Some(media(json!(true), json!({}))),
    )
    .await;
    let res = upload(&app, "POST", "/api/media", Some(&png(4, 3)), "a.png", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let url = res.json["url"].clone();
    let (status, tag, bytes) = fetch_tagged(&app, &url, None).await;
    assert_eq!(status, 200);
    // Written again once between the HEAD and the read: read again, and the answer is
    // the new object's, ETag and all.
    store.changes.store(1, Ordering::SeqCst);
    let (status, again, same) = fetch_tagged(&app, &url, None).await;
    assert_eq!(status, 200);
    assert_ne!(again, tag, "the ETag of what was read");
    assert_eq!(same, bytes);
    // Written again each time: a 503 to try again in a moment, never a mismatched body.
    store.changes.store(2, Ordering::SeqCst);
    let res = app
        .clone()
        .oneshot(
            axum::http::Request::get(url::Url::parse(url.as_str().unwrap()).unwrap().path())
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 503);
    assert_eq!(res.headers()["retry-after"], "1");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_store_without_etags_still_versions_them(pool: PgPool) {
    let d = dirs();
    let store = Arc::new(Shifting {
        inner: LocalFileSystem::new_with_prefix(&d.store).unwrap(),
        changes: AtomicUsize::new(0),
        tag: AtomicUsize::new(0),
        no_etag: true,
    });
    let app = api_on(&pool, &d, store).await;
    ok(
        &app,
        "POST",
        "/api/admin/collections",
        Some(media(json!(true), json!({}))),
    )
    .await;
    let res = upload(&app, "POST", "/api/media", Some(&png(4, 3)), "a.png", None).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let url = res.json["url"].clone();
    let (status, tag, _) = fetch_tagged(&app, &url, None).await;
    assert_eq!(status, 200);
    let file = files::get(&pool, held(&pool, &res.json["id"]).await)
        .await
        .unwrap();
    // The file's id hashed, never the id: it's the secret half of the file's keys.
    let id = {
        use sha2::Digest;
        hex::encode(&sha2::Sha256::digest(file.id.as_bytes())[..8])
    };
    let prefix = format!("\"{id}-a.png-");
    let token = tag
        .strip_prefix(&prefix)
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or_else(|| panic!("{tag}"));
    assert_eq!(token.len(), 16, "{tag}");
    assert!(token.chars().all(|c| c.is_ascii_hexdigit()), "{tag}");
    assert_eq!(
        fetch_tagged(&app, &url, None).await.1,
        tag,
        "stable while unchanged"
    );
    // Written again (other bytes, another size): when and how big say so.
    std::fs::write(d.store.join(&file.key), png(9, 9)).unwrap();
    let (status, again, _) = fetch_tagged(&app, &url, None).await;
    assert_eq!(status, 200);
    assert_ne!(again, tag);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_wait_answers_with_what_is_made_when_a_walk_takes_its_job(pool: PgPool) {
    let d = dirs();
    let app = api(&pool, &d).await;
    let sizes = json!({"imageSizes": [{"name": "thumb", "width": 2}]});
    ok(
        &app,
        "POST",
        "/api/admin/collections",
        Some(media(sizes, json!({}))),
    )
    .await;
    let c = collections::get_by_slug(&pool, "media").await.unwrap();
    let waiting = {
        let app = app.clone();
        tokio::spawn(async move {
            upload(
                &app,
                "POST",
                "/api/media?wait=true",
                Some(&png(4, 3)),
                "a.png",
                None,
            )
            .await
        })
    };
    // Its first size job is queued (no worker runs it); a walk's batch takes its key.
    let queued = async || -> Option<Uuid> {
        sqlx::query_scalar(
            "SELECT (payload->>'file')::uuid FROM jobs WHERE kind = 'image_sizes' AND state = 'queued'",
        )
        .fetch_optional(&pool)
        .await
        .unwrap()
    };
    until("the size job is queued", async || queued().await.is_some()).await;
    let file = queued().await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    jobs::enqueue(
        &mut conn,
        &NewJob {
            kind: "image_sizes",
            document_id: None,
            collection_id: Some(c.id),
            payload: json!({"file": file, "regenerate": true}),
            run_at: common::db_now(&pool).await,
            dedupe_key: Some(format!("image_sizes:{file}")),
            created_by: None,
            key_id: None,
            max_attempts: None,
        },
    )
    .await
    .unwrap();
    // Call 5: it answers with what's made so far, at once, not at its time limit.
    let res = tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .expect("the wait ends when its job is taken")
        .unwrap();
    assert_eq!(res.status, 201, "{}", res.json);
    assert!(res.json["sizes"]["thumb"].is_null(), "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_walk_that_cant_be_requeued_doesnt_stop_the_cleanups(pool: PgPool) {
    // Storage stays down, so the requeued cleanup can only fail and wait again.
    let (storage, _root) = storage(usize::MAX);
    let c = seed(&pool).await;
    let a = stored(&pool, &c, &storage, "a.png").await;
    let b = stored(&pool, &c, &storage, "b.png").await;
    let doc = holding(&pool, &c, a.id).await;
    set_file(&pool, &c, doc, b.id).await;
    let failed_cleanup = cleanup(&pool, a.id).await.0;
    fail_for_good(&pool, failed_cleanup).await;
    // A walk running under a key, and a failed one under it that sorts after it, as a
    // server whose clock runs ahead would make.
    let walked = Uuid::now_v7();
    let mut conn = pool.acquire().await.unwrap();
    let running = jobs::add(&mut conn, &files::regenerate_job(walked, None))
        .await
        .unwrap();
    drop(conn);
    sqlx::query(
        "UPDATE jobs SET state = 'running', locked_until = now() + interval '1 hour' WHERE id = $1",
    )
    .bind(running)
    .execute(&pool)
    .await
    .unwrap();
    let stale = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO jobs (id, tenant_id, kind, collection_id, payload, run_at, state,
                           dedupe_key, attempts, max_attempts, finished_at)
         SELECT $1, tenant_id, kind, collection_id, payload, now(), 'failed', dedupe_key, 20, 20,
                now()
         FROM jobs WHERE id = $2",
    )
    .bind(stale)
    .bind(running)
    .execute(&pool)
    .await
    .unwrap();
    // Another collection's failed walk, its latest: the clash above mustn't keep it back.
    let lone = failed_walk(&pool, Uuid::now_v7()).await;
    let _app = serve(&pool, storage).await;
    sweep_now(&pool).await;
    until("the other walk runs again", async || {
        job_state(&pool, lone).await.0 != "failed"
    })
    .await;
    until("the failed cleanup is queued again", async || {
        let (state, attempts) = job_state(&pool, failed_cleanup).await;
        state == "queued" && attempts <= 1
    })
    .await;
    assert_eq!(
        job_state(&pool, stale).await.0,
        "failed",
        "its key has a walk going"
    );
    assert_eq!(job_state(&pool, running).await.0, "running");
}

// Hashing the files stored before they had hashes (`hash_files`).
/// Another worker takes a released file's cleanup over as it deletes the file's row: the
/// delete rolls back with its completion, and the job is left as the taker has it.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_cleanup_taken_over_as_it_completes_keeps_the_files_row(pool: PgPool) {
    let (storage, _root) = storage(0);
    let c = seed(&pool).await;
    let a = stored(&pool, &c, &storage, "a.png").await;
    let b = stored(&pool, &c, &storage, "b.png").await;
    let doc = holding(&pool, &c, a.id).await;
    set_file(&pool, &c, doc, b.id).await;
    let (job, _, _) = cleanup(&pool, a.id).await;
    let mut hold = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM files WHERE id = $1 FOR KEY SHARE")
        .bind(a.id)
        .execute(&mut *hold)
        .await
        .unwrap();
    let running = tachyon_api::RunningJobs::default();
    let _app = serve_noted(&pool, storage, &running).await;
    common::until_lock_wait(&pool, "DELETE FROM files f%").await;
    let attempt = common::take_over(&pool, job).await;
    hold.commit().await.unwrap();
    common::until_runs_end(&running).await;
    assert_eq!(
        common::job_row(&pool, job).await,
        ("running".to_owned(), attempt, None)
    );
    assert!(row_exists(&pool, a.id).await, "the taker deletes it");
}

/// Another worker takes a walk's batch over while it waits on its collection: the size
/// jobs it queued roll back with its completion, and no next batch is queued.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_walk_batch_taken_over_queues_nothing(pool: PgPool) {
    let c = seed_with(
        &pool,
        json!({"upload": {"imageSizes": [{"name": "thumb", "width": 10}]}}),
    )
    .await;
    many(&pool, &c, 1).await;
    let sizes = "SELECT count(*) FROM jobs WHERE kind = 'image_sizes'";
    let before = count(&pool, sizes).await;
    let job = jobs::add(
        &mut pool.acquire().await.unwrap(),
        &files::regenerate_job(c.id, None),
    )
    .await
    .unwrap();
    let mut hold = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM collections WHERE id = $1 FOR UPDATE")
        .bind(c.id)
        .execute(&mut *hold)
        .await
        .unwrap();
    let (store, _root) = storage(0);
    let running = tachyon_api::RunningJobs::default();
    let _app = serve_noted(&pool, store, &running).await;
    due_now(&pool, job).await;
    common::until_lock_wait(
        &pool,
        "SELECT id FROM collections WHERE tenant_id = $1 AND id = $2 FOR KEY SHARE",
    )
    .await;
    let attempt = common::take_over(&pool, job).await;
    hold.commit().await.unwrap();
    common::until_runs_end(&running).await;
    assert_eq!(
        common::job_row(&pool, job).await,
        ("running".to_owned(), attempt, None)
    );
    assert_eq!(count(&pool, sizes).await, before, "no size job is queued");
    assert_eq!(walks(&pool, &c).await.len(), 1, "nor a next batch");
}

/// A sweep run that finds its job taken over (here by a trigger, as the claim commits, so
/// the run's first statement is the one that finds it) queues no next run and requeues
/// nothing: the taker's run does both.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_sweep_taken_over_queues_no_next_run(pool: PgPool) {
    let (storage, _root) = storage(0);
    let failed = queue_cleanup(
        &pool,
        json!({"keys": ["images/x/a.png"], "storage": "default"}),
        None,
    )
    .await;
    fail_for_good(&pool, failed).await;
    // Run right after the sweep by the one worker, so its end says the sweep's run ended.
    let marker = queue_cleanup(&pool, json!({ "file": Uuid::now_v7() }), None).await;
    sqlx::query("UPDATE jobs SET run_at = now() + interval '1 hour' WHERE id = $1")
        .bind(marker)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE FUNCTION take_over_sweep() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             UPDATE jobs SET attempts = attempts + 1, locked_until = now() + interval '1 hour'
             WHERE id = NEW.id;
             RETURN NULL;
         END $$",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TRIGGER take_over_sweep AFTER UPDATE ON jobs FOR EACH ROW
         WHEN (OLD.state = 'queued' AND NEW.state = 'running'
               AND NEW.kind = 'file_cleanup_sweep')
         EXECUTE FUNCTION take_over_sweep()",
    )
    .execute(&pool)
    .await
    .unwrap();
    let _app = serve(&pool, storage).await;
    let sweep = queued_sweep(&pool).await;
    sqlx::query(
        "UPDATE jobs SET run_at = CASE WHEN id = $1 THEN now() - interval '1 minute' ELSE now() END
         WHERE id IN ($1, $2)",
    )
    .bind(sweep)
    .bind(marker)
    .execute(&pool)
    .await
    .unwrap();
    until("the marker is done", async || {
        job_state(&pool, marker).await.0 == "done"
    })
    .await;
    assert_eq!(
        common::job_row(&pool, sweep).await,
        ("running".to_owned(), 2, None)
    );
    assert_eq!(
        count(
            &pool,
            "SELECT count(*) FROM jobs WHERE kind = 'file_cleanup_sweep'"
        )
        .await,
        1,
        "no next run is queued"
    );
    assert_eq!(job_state(&pool, failed).await.0, "failed");
}

mod hash_walk {
    use super::*;
    use tachyon_media::sha256_hex as sha;

    /// `media`, with drafts and versions, over `d`; the API has no workers.
    async fn drafted(pool: &PgPool, d: &Dirs) -> Router {
        let app = api(pool, d).await;
        let versions = json!({"versions": {"drafts": true, "maxVersions": 10}});
        ok(
            &app,
            "POST",
            "/api/admin/collections",
            Some(media(json!({}), versions)),
        )
        .await;
        app
    }

    /// A new upload of a `w`×1 PNG named `name`, published when `publish` (draft and
    /// published then hold the same file). Its ID and file.
    async fn posted(
        app: &Router,
        pool: &PgPool,
        name: &str,
        w: u32,
        publish: bool,
    ) -> (String, Uuid) {
        let res = upload(app, "POST", "/api/media", Some(&png(w, 1)), name, None).await;
        assert_eq!(res.status, 201, "{}", res.json);
        let id = res.json["id"].as_str().unwrap().to_owned();
        if publish {
            ok(app, "POST", &format!("/api/media/{id}/publish"), None).await;
        }
        let file = sqlx::query_scalar("SELECT draft_file FROM documents WHERE id = $1::uuid")
            .bind(&id)
            .fetch_one(pool)
            .await
            .unwrap();
        (id, file)
    }

    /// Forgets `file`'s hashes, in its row and every copy holding it, as for a file stored
    /// before them.
    async fn unhash(pool: &PgPool, file: Uuid) {
        for sql in [
            "UPDATE files SET sha256 = NULL, stored_sha256 = NULL WHERE id = $1",
            "UPDATE documents SET draft = draft - 'sha256' - 'storedSha256' WHERE draft_file = $1",
            "UPDATE documents SET published = published - 'sha256' - 'storedSha256'
             WHERE published_file = $1",
            "UPDATE versions SET data = data - 'sha256' - 'storedSha256' WHERE file_id = $1",
        ] {
            sqlx::query(sql).bind(file).execute(pool).await.unwrap();
        }
    }

    /// The hash of `file`'s stored bytes, read off disk.
    async fn stored_hash(pool: &PgPool, d: &Dirs, file: Uuid) -> String {
        let row = files::get(pool, file).await.unwrap();
        sha(&std::fs::read(d.store.join(&row.key)).unwrap())
    }

    /// Every copy holding `file`: drafts and published copies, trashed ones too, and versions.
    async fn copies(pool: &PgPool, file: Uuid) -> Vec<Value> {
        sqlx::query_scalar(
            "SELECT draft FROM documents WHERE draft_file = $1
             UNION ALL SELECT published FROM documents WHERE published_file = $1
             UNION ALL SELECT data FROM versions WHERE file_id = $1",
        )
        .bind(file)
        .fetch_all(pool)
        .await
        .unwrap()
    }

    /// Asserts `file`'s row and every copy of it carry `hash` as both hashes.
    async fn hashed_everywhere(pool: &PgPool, file: Uuid, hash: &str) {
        let row = files::get(pool, file).await.unwrap();
        assert_eq!(row.sha256.as_deref(), Some(hash));
        assert_eq!(row.stored_sha256.as_deref(), Some(hash));
        let copies = copies(pool, file).await;
        assert!(!copies.is_empty());
        for c in &copies {
            assert_eq!(c["sha256"], hash, "{c}");
            assert_eq!(c["storedSha256"], hash, "{c}");
        }
    }

    /// Queues the walk, as the migration does, unless a server's start already has. Its ID.
    async fn walk(pool: &PgPool) -> Uuid {
        let mut conn = pool.acquire().await.unwrap();
        for _ in 0..5 {
            let job = NewJob {
                kind: "hash_files",
                document_id: None,
                collection_id: None,
                payload: json!({ "after": null }),
                run_at: common::db_now(pool).await,
                dedupe_key: Some("hash_files".into()),
                created_by: None,
                key_id: None,
                max_attempts: Some(CLEANUP_ATTEMPTS),
            };
            jobs::add_once(&mut conn, &job).await.unwrap();
            // None when the pending one finished in between: then add again.
            if let Some(id) = jobs::pending_key(pool, "hash_files").await.unwrap() {
                return id;
            }
        }
        panic!("a walk kept finishing before it could be read back");
    }

    /// Waits until walk `job` is done, its retries made due as they come.
    async fn walked(pool: &PgPool, job: Uuid) {
        until("the walk is done", async || {
            due_now(pool, job).await;
            job_state(pool, job).await.0 == "done"
        })
        .await;
    }

    /// Queues a walk and waits for it.
    async fn walk_now(pool: &PgPool) {
        let job = walk(pool).await;
        walked(pool, job).await;
    }

    /// The release note's count: live files the walk has yet to hash.
    async fn unhashed(pool: &PgPool) -> i64 {
        files::unhashed(pool).await.unwrap()
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn the_walk_hashes_and_patches_every_copy_without_touching_updated_at(pool: PgPool) {
        let d = dirs();
        let app = drafted(&pool, &d).await;
        let (id, file) = posted(&app, &pool, "a.png", 3, true).await;
        ok(
            &app,
            "PATCH",
            &format!("/api/media/{id}"),
            Some(json!({"alt": "two"})),
        )
        .await;
        // A trashed holder is patched too.
        let (gone, gone_file) = posted(&app, &pool, "b.png", 4, true).await;
        ok(&app, "DELETE", &format!("/api/media/{gone}"), None).await;
        unhash(&pool, file).await;
        unhash(&pool, gone_file).await;
        let state = async || {
            let at: Vec<(Uuid, OffsetDateTime, OffsetDateTime)> = sqlx::query_as(
                "SELECT id, updated_at, published_updated_at FROM documents ORDER BY id",
            )
            .fetch_all(&pool)
            .await
            .unwrap();
            (at, count(&pool, "SELECT count(*) FROM versions").await)
        };
        let before = state().await;
        assert!(
            copies(&pool, file).await.len() >= 4,
            "draft, published, versions"
        );
        let _w = worker(&pool, &d).await;
        walk_now(&pool).await;
        hashed_everywhere(&pool, file, &stored_hash(&pool, &d, file).await).await;
        hashed_everywhere(&pool, gone_file, &stored_hash(&pool, &d, gone_file).await).await;
        assert_eq!(
            state().await,
            before,
            "no updatedAt or published_updated_at changed, no version added"
        );
        assert_eq!(unhashed(&pool).await, 0);
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_missing_object_beside_a_found_one_is_skipped_at_once(pool: PgPool) {
        let d = dirs();
        let app = drafted(&pool, &d).await;
        let (_, file) = posted(&app, &pool, "a.png", 3, true).await;
        let (_, found) = posted(&app, &pool, "b.png", 4, true).await;
        unhash(&pool, file).await;
        unhash(&pool, found).await;
        std::fs::remove_file(d.store.join(files::get(&pool, file).await.unwrap().key)).unwrap();
        let _w = worker(&pool, &d).await;
        let job = walk(&pool).await;
        walked(&pool, job).await;
        assert_eq!(job_state(&pool, job).await.1, 1, "skipped on the first run");
        let row = files::get(&pool, file).await.unwrap();
        assert!(row.hash_skipped_at.is_some());
        assert_eq!(row.stored_sha256, None);
        hashed_everywhere(&pool, found, &stored_hash(&pool, &d, found).await).await;
    }

    /// A file the walk gives up on is marked `hashSkipped` in every copy, so a client
    /// asking which documents still wait for hashes can leave it out; a hash, or a new
    /// file, takes the mark away.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_skipped_file_is_marked_where_its_hashes_would_be(pool: PgPool) {
        let d = dirs();
        let app = drafted(&pool, &d).await;
        let (id, file) = posted(&app, &pool, "a.png", 3, true).await;
        let (_, waiting) = posted(&app, &pool, "b.png", 4, true).await;
        unhash(&pool, file).await;
        let key = files::get(&pool, file).await.unwrap().key;
        let bytes = std::fs::read(d.store.join(&key)).unwrap();
        std::fs::remove_file(d.store.join(&key)).unwrap();
        // Hashed already, so the walk only meets the missing one.
        files::skip_hash(&pool, file).await.unwrap();
        let skipped = copies(&pool, file).await;
        assert!(skipped.len() >= 3, "draft, published, versions");
        for c in &skipped {
            assert_eq!(c["hashSkipped"], true, "{c}");
        }
        assert!(
            copies(&pool, waiting)
                .await
                .iter()
                .all(|c| c.get("hashSkipped").is_none())
        );
        let doc = ok(&app, "GET", &format!("/api/media/{id}?draft=true"), None).await;
        assert_eq!(doc["hashSkipped"], true, "{doc}");
        let wait = "/api/media?where[sha256][exists]=false&where[hashSkipped][exists]=false";
        assert_eq!(ok(&app, "GET", wait, None).await["docs"], json!([]));
        let all = "/api/media?where[sha256][exists]=false";
        assert_eq!(ok(&app, "GET", all, None).await["docs"][0]["id"], id);
        // Sent back as read, it's no change; it can't be sent otherwise.
        let res = send(
            &app,
            "PATCH",
            &format!("/api/media/{id}"),
            Some(&json!({"hashSkipped": false}).to_string()),
        )
        .await;
        assert_eq!(res.status, 422, "{}", res.json);

        // The object is back and the operator clears the skip: the walk hashes it.
        std::fs::write(d.store.join(&key), &bytes).unwrap();
        sqlx::query("UPDATE files SET hash_skipped_at = NULL WHERE id = $1")
            .bind(file)
            .execute(&pool)
            .await
            .unwrap();
        let _w = worker(&pool, &d).await;
        walk_now(&pool).await;
        hashed_everywhere(&pool, file, &stored_hash(&pool, &d, file).await).await;
        assert!(
            copies(&pool, file)
                .await
                .iter()
                .all(|c| c.get("hashSkipped").is_none())
        );

        // Skipped again, then replaced: the new file isn't skipped.
        files::skip_hash(&pool, file).await.unwrap();
        let res = upload(
            &app,
            "PATCH",
            &format!("/api/media/{id}"),
            Some(&png(5, 1)),
            "c.png",
            None,
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.json);
        assert!(res.json.get("hashSkipped").is_none(), "{}", res.json);
    }

    /// A version restored with a file the walk has since given up on is marked from the
    /// file, not from what the version held when it was read: a skip landing in between
    /// isn't lost.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_restore_marks_a_skipped_file_from_its_row(pool: PgPool) {
        let d = dirs();
        let app = drafted(&pool, &d).await;
        let (id, file) = posted(&app, &pool, "a.png", 3, true).await;
        unhash(&pool, file).await;
        files::skip_hash(&pool, file).await.unwrap();
        // The version as a restore that read it just before the skip saw it.
        sqlx::query("UPDATE versions SET data = data - 'hashSkipped' WHERE file_id = $1")
            .bind(file)
            .execute(&pool)
            .await
            .unwrap();
        let version: Uuid =
            sqlx::query_scalar("SELECT id FROM versions WHERE file_id = $1 ORDER BY id LIMIT 1")
                .bind(file)
                .fetch_one(&pool)
                .await
                .unwrap();
        let uri = format!("/api/media/{id}/versions/{version}/restore");
        let restored = ok(&app, "POST", &uri, None).await;
        assert_eq!(restored["hashSkipped"], true, "{restored}");
    }

    /// A replacement takes a skipped file's mark away, a write to `hashSkipped` the field's
    /// update rule judges, as a restore's is: one who may not change it can't replace it.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_replace_that_drops_the_mark_is_judged_by_its_rule(pool: PgPool) {
        let d = dirs();
        let app = api(&pool, &d).await;
        let schema = json!({"slug": "media", "upload": true,
            "versions": {"drafts": true}, "fields": [
            {"name": "alt", "type": "text"},
            {"name": "hashSkipped", "type": "checkbox",
             "access": {"update": {"role": "admin"}}}
        ]});
        ok(&app, "POST", "/api/admin/collections", Some(schema)).await;
        let (skipped, file) = posted(&app, &pool, "a.png", 3, true).await;
        let (plain, _) = posted(&app, &pool, "b.png", 4, true).await;
        files::skip_hash(&pool, file).await.unwrap();
        common::add_user(&pool, "ed@example.com", "editor").await;
        let raw = tachyon_api::router_with(pool.clone(), api_options(&d, 0, None))
            .await
            .unwrap();
        let editor = signed_in(raw, "ed@example.com").await;
        let replace = async |id: &str| {
            let uri = format!("/api/media/{id}");
            upload(&editor, "PATCH", &uri, Some(&png(5, 1)), "c.png", None).await
        };
        let res = replace(&plain).await;
        assert_eq!(res.status, 200, "{}", res.json);
        let res = replace(&skipped).await;
        assert_eq!(res.status, 403, "{}", res.json);
        let res = upload(
            &app,
            "PATCH",
            &format!("/api/media/{skipped}"),
            Some(&png(5, 1)),
            "c.png",
            None,
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.json);
        assert!(res.json.get("hashSkipped").is_none(), "{}", res.json);
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_batch_with_every_object_missing_is_retried_before_skipping(pool: PgPool) {
        let d = dirs();
        let app = drafted(&pool, &d).await;
        let (_, file) = posted(&app, &pool, "a.png", 3, true).await;
        unhash(&pool, file).await;
        // As a wrong bucket or an unmounted volume looks: nothing the batch names is there.
        std::fs::remove_file(d.store.join(files::get(&pool, file).await.unwrap().key)).unwrap();
        let _w = worker(&pool, &d).await;
        let job = walk(&pool).await;
        until("the walk fails a first time", async || {
            job_state(&pool, job).await.1 >= 1
        })
        .await;
        assert_eq!(files::get(&pool, file).await.unwrap().hash_skipped_at, None);
        walked(&pool, job).await;
        assert_eq!(job_state(&pool, job).await.1, 5, "skipped after five tries");
        let row = files::get(&pool, file).await.unwrap();
        assert!(row.hash_skipped_at.is_some());
        assert_eq!(row.stored_sha256, None);
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_download_shorter_than_the_row_says_is_retried(pool: PgPool) {
        let d = dirs();
        let app = drafted(&pool, &d).await;
        let (_, file) = posted(&app, &pool, "a.png", 3, true).await;
        unhash(&pool, file).await;
        // The row says one byte more than storage gives back, as a cut-short read does.
        sqlx::query("UPDATE files SET filesize = filesize + 1 WHERE id = $1")
            .bind(file)
            .execute(&pool)
            .await
            .unwrap();
        let _w = worker(&pool, &d).await;
        let job = walk(&pool).await;
        walked(&pool, job).await;
        assert_eq!(job_state(&pool, job).await.1, 5, "retried, then skipped");
        let row = files::get(&pool, file).await.unwrap();
        assert!(row.hash_skipped_at.is_some());
        assert_eq!(row.stored_sha256, None, "no hash of the wrong bytes");
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_read_from_before_the_walk_writes_back_after_it(pool: PgPool) {
        let d = dirs();
        let app = drafted(&pool, &d).await;
        let (id, file) = posted(&app, &pool, "a.png", 3, true).await;
        unhash(&pool, file).await;
        let mut back = ok(&app, "GET", &format!("/api/media/{id}"), None).await;
        // A read leaves out what the document doesn't hold; no `null` comes back to clash.
        assert!(back.get("sha256").is_none(), "{back}");
        assert!(back.get("storedSha256").is_none(), "{back}");
        let _w = worker(&pool, &d).await;
        walk_now(&pool).await;
        for k in ["id", "createdAt", "updatedAt", "status"] {
            back.as_object_mut().unwrap().remove(k);
        }
        back["alt"] = "edited".into();
        let res = ok(&app, "PATCH", &format!("/api/media/{id}"), Some(back)).await;
        assert_eq!(res["alt"], "edited");
        // The write kept the hashes the walk gave it.
        hashed_everywhere(&pool, file, &stored_hash(&pool, &d, file).await).await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_storage_error_is_skipped_after_five_tries(pool: PgPool) {
        let d = dirs();
        let app = drafted(&pool, &d).await;
        let (_, file) = posted(&app, &pool, "a.png", 3, true).await;
        unhash(&pool, file).await;
        // A worker whose storage refuses every read.
        let store = Flaky {
            inner: LocalFileSystem::new_with_prefix(&d.store).unwrap(),
            fails: AtomicUsize::new(0),
            reads_fail: true,
        };
        let storage = Storage::with_store(
            "default",
            Arc::new(store),
            None,
            StorageConfig::local(&d.store),
        );
        let storages = Storages(std::collections::HashMap::from([(
            "default".to_owned(),
            Arc::new(storage),
        )]));
        let _w = worker_with(&pool, options_on(&d, storages, 1, None)).await;
        let job = walk(&pool).await;
        until("the walk fails a first time", async || {
            job_state(&pool, job).await.1 >= 1
        })
        .await;
        assert_eq!(files::get(&pool, file).await.unwrap().hash_skipped_at, None);
        walked(&pool, job).await;
        assert_eq!(job_state(&pool, job).await.1, 5);
        assert!(
            files::get(&pool, file)
                .await
                .unwrap()
                .hash_skipped_at
                .is_some()
        );
        assert_eq!(unhashed(&pool).await, 0);
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn the_count_query_reaches_zero_with_skipped_files_out(pool: PgPool) {
        let d = dirs();
        let app = drafted(&pool, &d).await;
        let (_, kept) = posted(&app, &pool, "a.png", 3, true).await;
        let (_, lost) = posted(&app, &pool, "b.png", 4, false).await;
        unhash(&pool, kept).await;
        unhash(&pool, lost).await;
        std::fs::remove_file(d.store.join(files::get(&pool, lost).await.unwrap().key)).unwrap();
        assert_eq!(unhashed(&pool).await, 2);
        let _w = worker(&pool, &d).await;
        walk_now(&pool).await;
        assert_eq!(unhashed(&pool).await, 0);
        hashed_everywhere(&pool, kept, &stored_hash(&pool, &d, kept).await).await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn pending_files_are_left_alone(pool: PgPool) {
        let d = dirs();
        let _app = drafted(&pool, &d).await;
        let c = seed(&pool).await;
        let (s, _root) = storage(0);
        let pending = stored(&pool, &c, &s, "p.png").await;
        let _w = worker(&pool, &d).await;
        walk_now(&pool).await;
        let row = files::get(&pool, pending.id).await.unwrap();
        assert_eq!(row.state, "pending");
        assert_eq!((row.stored_sha256, row.hash_skipped_at), (None, None));
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_second_walk_is_a_no_op(pool: PgPool) {
        let d = dirs();
        let app = drafted(&pool, &d).await;
        let (_, file) = posted(&app, &pool, "a.png", 3, true).await;
        unhash(&pool, file).await;
        let _w = worker(&pool, &d).await;
        walk_now(&pool).await;
        let rows = async || {
            sqlx::query_scalar::<_, String>(
                "SELECT xmin::text FROM files UNION ALL SELECT xmin::text FROM documents
                 UNION ALL SELECT xmin::text FROM versions",
            )
            .fetch_all(&pool)
            .await
            .unwrap()
        };
        let before = rows().await;
        walk_now(&pool).await;
        assert_eq!(rows().await, before, "no row written again");
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn killed_between_two_files_then_rerun_hashes_both(pool: PgPool) {
        let d = dirs();
        let app = drafted(&pool, &d).await;
        let (_, one) = posted(&app, &pool, "a.png", 3, true).await;
        let (_, two) = posted(&app, &pool, "b.png", 4, true).await;
        unhash(&pool, one).await;
        unhash(&pool, two).await;
        let (h1, h2) = (
            stored_hash(&pool, &d, one).await,
            stored_hash(&pool, &d, two).await,
        );
        // The first file's transaction commits; the run dies inside the second's.
        let c = collections::get_by_slug(&pool, "media").await.unwrap();
        let mut tx = pool.begin().await.unwrap();
        files::lock_for_size_in(&mut tx, c.id, one).await.unwrap();
        files::fill_hashes_in(&mut tx, one, &h1).await.unwrap();
        tx.commit().await.unwrap();
        let mut tx = pool.begin().await.unwrap();
        files::lock_for_size_in(&mut tx, c.id, two).await.unwrap();
        files::fill_hashes_in(&mut tx, two, &h2).await.unwrap();
        drop(tx);
        assert_eq!(files::get(&pool, two).await.unwrap().stored_sha256, None);
        let _w = worker(&pool, &d).await;
        walk_now(&pool).await;
        hashed_everywhere(&pool, one, &h1).await;
        hashed_everywhere(&pool, two, &h2).await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_draft_replaced_between_hash_and_patch_keeps_the_new_hashes(pool: PgPool) {
        let d = dirs();
        let app = drafted(&pool, &d).await;
        let (id, old) = posted(&app, &pool, "a.png", 3, true).await;
        let (_, new) = posted(&app, &pool, "b.png", 4, true).await;
        unhash(&pool, old).await;
        let new_hash = stored_hash(&pool, &d, new).await;
        // The document held, the walk hashes the old file and waits to patch it.
        let mut hold = pool.begin().await.unwrap();
        sqlx::query("SELECT id FROM documents WHERE id = $1::uuid FOR UPDATE")
            .bind(&id)
            .execute(&mut *hold)
            .await
            .unwrap();
        let _w = worker(&pool, &d).await;
        let job = walk(&pool).await;
        until("the walk waits", async || {
            count(
                &pool,
                "SELECT count(*) FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock'",
            )
            .await
                >= 1
        })
        .await;
        // Meanwhile a Save gives the draft the new file, with its hashes.
        sqlx::query(
            "UPDATE documents SET draft_file = $2,
                 draft = draft || jsonb_build_object('sha256', $3::text, 'storedSha256', $3::text)
             WHERE id = $1::uuid",
        )
        .bind(&id)
        .bind(new)
        .bind(&new_hash)
        .execute(&mut *hold)
        .await
        .unwrap();
        hold.commit().await.unwrap();
        walked(&pool, job).await;
        let (draft, published): (Value, Value) =
            sqlx::query_as("SELECT draft, published FROM documents WHERE id = $1::uuid")
                .bind(&id)
                .fetch_one(&pool)
                .await
                .unwrap();
        let old_hash = stored_hash(&pool, &d, old).await;
        assert_ne!(old_hash, new_hash);
        assert_eq!(draft["sha256"], new_hash, "{draft}");
        assert_eq!(draft["storedSha256"], new_hash, "{draft}");
        assert_eq!(published["sha256"], old_hash, "{published}");
        assert_eq!(
            files::get(&pool, old).await.unwrap().stored_sha256,
            Some(old_hash)
        );
    }

    /// Holds document `id` and starts a walk, which reads its batch, hashes the file and
    /// waits on the document to patch it. The hold, and the walk's ID.
    async fn walk_held_at(
        pool: &PgPool,
        d: &Dirs,
        id: &str,
    ) -> (sqlx::Transaction<'static, sqlx::Postgres>, Uuid, PgPool) {
        let mut hold = pool.begin().await.unwrap();
        sqlx::query("SELECT id FROM documents WHERE id = $1::uuid FOR UPDATE")
            .bind(id)
            .execute(&mut *hold)
            .await
            .unwrap();
        let w = worker(pool, d).await;
        let job = walk(pool).await;
        until("the walk waits", async || {
            common::holder_lock_waiters(pool).await >= 1
        })
        .await;
        (hold, job, w)
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_file_hashed_after_the_batch_was_read_keeps_its_hashes(pool: PgPool) {
        let d = dirs();
        let app = drafted(&pool, &d).await;
        let (id, file) = posted(&app, &pool, "a.png", 3, true).await;
        unhash(&pool, file).await;
        let (mut hold, job, _w) = walk_held_at(&pool, &d, &id).await;
        // Hashed by something else between the batch and the lock.
        sqlx::query("UPDATE files SET sha256 = 'sent', stored_sha256 = 'kept' WHERE id = $1")
            .bind(file)
            .execute(&mut *hold)
            .await
            .unwrap();
        hold.commit().await.unwrap();
        walked(&pool, job).await;
        let row = files::get(&pool, file).await.unwrap();
        assert_eq!(row.sha256.as_deref(), Some("sent"));
        assert_eq!(row.stored_sha256.as_deref(), Some("kept"));
        assert!(
            copies(&pool, file)
                .await
                .iter()
                .all(|c| c.get("sha256").is_none())
        );
    }

    /// A document taking the file after the walk locked its holders and before it locked the
    /// file: `Moved`. A real version restore can't be placed in that window without a pause
    /// in the job, so a plain write stands in for it: the walk is held on the one holder
    /// (its holder set read), and the other document takes the file meanwhile.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_moved_file_rolls_back_without_deadlock_and_is_hashed_next_walk(pool: PgPool) {
        let d = dirs();
        let app = drafted(&pool, &d).await;
        let (id, file) = posted(&app, &pool, "a.png", 3, true).await;
        let (other, _) = posted(&app, &pool, "b.png", 4, false).await;
        unhash(&pool, file).await;
        let (hold, job, _w) = walk_held_at(&pool, &d, &id).await;
        sqlx::query(
            "UPDATE documents SET draft_file = $2, draft = draft - 'sha256' - 'storedSha256'
             WHERE id = $1::uuid",
        )
        .bind(&other)
        .bind(file)
        .execute(&pool)
        .await
        .unwrap();
        hold.commit().await.unwrap();
        walked(&pool, job).await;
        let errors: Vec<Option<String>> =
            sqlx::query_scalar("SELECT last_error FROM jobs WHERE kind = 'hash_files'")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert!(
            errors.iter().flatten().all(|e| !e.contains("deadlock")),
            "{errors:?}"
        );
        let row = files::get(&pool, file).await.unwrap();
        assert_eq!((row.stored_sha256, row.hash_skipped_at), (None, None));
        assert!(
            copies(&pool, file)
                .await
                .iter()
                .all(|c| c.get("sha256").is_none())
        );
        walk_now(&pool).await;
        hashed_everywhere(&pool, file, &stored_hash(&pool, &d, file).await).await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_busy_file_rolls_back_without_deadlock_and_is_hashed_next_walk(pool: PgPool) {
        let d = dirs();
        let app = drafted(&pool, &d).await;
        let (_, file) = posted(&app, &pool, "a.png", 3, true).await;
        unhash(&pool, file).await;
        // A Save holding one of the file's versions.
        let mut hold = pool.begin().await.unwrap();
        sqlx::query("SELECT id FROM versions WHERE file_id = $1 LIMIT 1 FOR UPDATE")
            .bind(file)
            .execute(&mut *hold)
            .await
            .unwrap();
        let _w = worker(&pool, &d).await;
        let job = walk(&pool).await;
        walked(&pool, job).await;
        let errors: Vec<Option<String>> =
            sqlx::query_scalar("SELECT last_error FROM jobs WHERE kind = 'hash_files'")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert!(
            errors.iter().flatten().all(|e| !e.contains("deadlock")),
            "{errors:?}"
        );
        let row = files::get(&pool, file).await.unwrap();
        assert_eq!((row.stored_sha256, row.hash_skipped_at), (None, None));
        assert!(
            copies(&pool, file)
                .await
                .iter()
                .all(|c| c.get("sha256").is_none())
        );
        hold.commit().await.unwrap();
        walk_now(&pool).await;
        hashed_everywhere(&pool, file, &stored_hash(&pool, &d, file).await).await;
    }

    /// Another worker takes the walk over while it waits to write a file's hashes: that
    /// file's own write still commits, but the batch's completion rolls back, and no next
    /// batch is queued. The worker runs on a slow pool, so a transaction left open would
    /// keep its locks: the hashed file's rows are free as soon as the run ends.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_walk_taken_over_mid_batch_leaves_the_job_to_the_taker(pool: PgPool) {
        let d = dirs();
        let app = drafted(&pool, &d).await;
        let (id, file) = posted(&app, &pool, "a.png", 3, true).await;
        unhash(&pool, file).await;
        // A full batch and one more, so a run that completed would queue the next batch.
        for i in 0..50 {
            let (_, more) = posted(&app, &pool, &format!("b{i}.png"), 3, false).await;
            unhash(&pool, more).await;
        }
        let mut hold = pool.begin().await.unwrap();
        sqlx::query("SELECT id FROM documents WHERE id = $1::uuid FOR UPDATE")
            .bind(&id)
            .execute(&mut *hold)
            .await
            .unwrap();
        let running = tachyon_api::RunningJobs::default();
        let mut o = api_options(&d, 1, None);
        o.jobs.running = running.clone();
        let slow = common::slow::slow_pool(&pool).await;
        let _ = tachyon_api::router_with(slow.clone(), o).await.unwrap();
        let job = walk(&pool).await;
        until("the walk waits", async || {
            common::holder_lock_waiters(&pool).await >= 1
        })
        .await;
        let attempt = common::take_over_and_finish(&pool, job).await;
        hold.commit().await.unwrap();
        common::until_runs_end(&running).await;
        let mut check = pool.begin().await.unwrap();
        for sql in [
            "SELECT id FROM documents WHERE id = $1::uuid FOR UPDATE NOWAIT",
            "SELECT id FROM files WHERE id = (SELECT draft_file FROM documents WHERE id = $1::uuid)
             FOR UPDATE NOWAIT",
        ] {
            sqlx::query(sql)
                .bind(&id)
                .execute(&mut *check)
                .await
                .unwrap_or_else(|e| panic!("{sql}: {e}"));
        }
        check.rollback().await.unwrap();
        assert_eq!(
            common::job_row(&pool, job).await,
            ("done".to_owned(), attempt, None)
        );
        // A next batch starts after the last file it walked; a walk from the start (the
        // server's requeue, once the taker's done) isn't one.
        let next =
            "SELECT count(*) FROM jobs WHERE kind = 'hash_files' AND payload->>'after' IS NOT NULL";
        assert_eq!(count(&pool, next).await, 0, "the next batch was queued");
        slow.close().await;
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_hashed_draft_only_upload_is_found_by_stored_sha256_with_draft_true(pool: PgPool) {
        let d = dirs();
        let app = drafted(&pool, &d).await;
        let (id, file) = posted(&app, &pool, "a.png", 3, false).await;
        unhash(&pool, file).await;
        let hash = stored_hash(&pool, &d, file).await;
        let uri = format!("/api/media?where[storedSha256][equals]={hash}&draft=true&depth=0");
        let none = ok(&app, "GET", &uri, None).await;
        assert_eq!(none["docs"], json!([]), "{none}");
        let _w = worker(&pool, &d).await;
        walk_now(&pool).await;
        let found = ok(&app, "GET", &uri, None).await;
        let docs = found["docs"].as_array().unwrap();
        assert_eq!(docs.len(), 1, "{found}");
        assert_eq!(docs[0]["id"], id.as_str());
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn an_old_schema_rejects_the_new_keys(pool: PgPool) {
        let d = dirs();
        let app = drafted(&pool, &d).await;
        let (id, file) = posted(&app, &pool, "a.png", 3, true).await;
        unhash(&pool, file).await;
        let _w = worker(&pool, &d).await;
        walk_now(&pool).await;
        // An old replica's fields: no hash built-ins. It validates from the stored copy.
        let c = collections::get_by_slug(&pool, "media").await.unwrap();
        let old: Vec<_> = c
            .schema
            .data()
            .iter()
            .filter(|f| f.name != "sha256" && f.name != "storedSha256")
            .cloned()
            .collect();
        let stored: Value =
            sqlx::query_scalar("SELECT published FROM documents WHERE id = $1::uuid")
                .bind(&id)
                .fetch_one(&pool)
                .await
                .unwrap();
        let errors = tachyon_core::validate::validate_document(
            &old,
            &json!({"alt": "new"}),
            stored.as_object(),
        )
        .unwrap_err();
        for key in ["sha256", "storedSha256"] {
            assert!(
                errors
                    .iter()
                    .any(|e| e.path == key && e.message == "unknown field"),
                "{key}: {errors:?}"
            );
        }
    }

    // A walk cut short (an old replica's "unknown kind", or out of attempts) queued again
    // when a server starts.
    mod startup {
        use super::*;

        /// The pending walks, as (ID, payload).
        async fn pending(pool: &PgPool) -> Vec<(Uuid, Value)> {
            sqlx::query_as(
                "SELECT id, payload FROM jobs
                 WHERE kind = 'hash_files' AND state IN ('queued', 'running')",
            )
            .fetch_all(pool)
            .await
            .unwrap()
        }

        /// Fails walk `job` as an old replica's worker does, not knowing its kind.
        async fn fail_unknown(pool: &PgPool, job: Uuid) {
            sqlx::query(
                "UPDATE jobs SET state = 'failed', attempts = 1, finished_at = now(),
                        last_error = 'unknown job kind' WHERE id = $1",
            )
            .bind(job)
            .execute(pool)
            .await
            .unwrap();
        }

        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_walk_failed_as_unknown_kind_is_queued_again_at_start(pool: PgPool) {
            let d = dirs();
            let app = drafted(&pool, &d).await;
            let (_, file) = posted(&app, &pool, "a.png", 3, true).await;
            unhash(&pool, file).await;
            let old = walk(&pool).await;
            fail_unknown(&pool, old).await;
            assert!(pending(&pool).await.is_empty());
            let _app = tachyon_api::router_with(pool.clone(), api_options(&d, 0, None))
                .await
                .unwrap();
            until("the walk is queued again", async || {
                !pending(&pool).await.is_empty()
            })
            .await;
            let walks = pending(&pool).await;
            assert_eq!(walks.len(), 1, "{walks:?}");
            assert_ne!(walks[0].0, old);
            assert_eq!(walks[0].1, json!({"after": null}), "from the start");
            // And it hashes what was left.
            let _w = worker(&pool, &d).await;
            walked(&pool, walks[0].0).await;
            assert_eq!(unhashed(&pool).await, 0);
        }

        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_walk_failed_while_running_is_queued_again_on_a_later_tick(pool: PgPool) {
            let d = dirs();
            let app = drafted(&pool, &d).await;
            let (_, file) = posted(&app, &pool, "a.png", 3, true).await;
            unhash(&pool, file).await;
            // Pending when the loop starts, so its first check adds none.
            let old = walk(&pool).await;
            let every = Duration::from_millis(100);
            let looping = tokio::spawn(tachyon_api::keep_requeuing_hashes(pool.clone(), every));
            tokio::time::sleep(every * 2).await;
            assert_eq!(pending(&pool).await.len(), 1);
            // An old replica fails it mid-deploy, with this server still running.
            fail_unknown(&pool, old).await;
            until("a later tick queues it again", async || {
                pending(&pool).await.iter().any(|(id, _)| *id != old)
            })
            .await;
            let again = pending(&pool).await;
            assert_eq!(again.len(), 1, "never a second walk: {again:?}");
            // The file is passed over, then that walk fails too: nothing left, nothing queued.
            // Skipped first, so no tick in between sees it still waiting and queues a walk.
            files::skip_hash(&pool, file).await.unwrap();
            fail_unknown(&pool, again[0].0).await;
            assert_eq!(unhashed(&pool).await, 0);
            tokio::time::sleep(every * 3).await;
            assert!(pending(&pool).await.is_empty());
            // The loop goes on past zero: a manual reset is picked up without a restart.
            sqlx::query("UPDATE files SET hash_skipped_at = NULL WHERE id = $1")
                .bind(file)
                .execute(&pool)
                .await
                .unwrap();
            until("a tick after zero queues it", async || {
                !pending(&pool).await.is_empty()
            })
            .await;
            tokio::time::sleep(every * 3).await;
            assert_eq!(pending(&pool).await.len(), 1, "still one walk");
            assert!(!looping.is_finished());
            looping.abort();
        }

        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_start_with_one_pending_adds_none(pool: PgPool) {
            let d = dirs();
            let app = drafted(&pool, &d).await;
            let (_, file) = posted(&app, &pool, "a.png", 3, true).await;
            unhash(&pool, file).await;
            let queued = walk(&pool).await;
            // What each start runs, called directly so nothing races it.
            for _ in 0..2 {
                assert!(!tachyon_api::requeue_hashes(&pool).await.unwrap());
            }
            let walks = pending(&pool).await;
            assert_eq!(walks.len(), 1, "{walks:?}");
            assert_eq!(walks[0].0, queued, "the pending walk is left in place");
            assert_eq!(job_state(&pool, queued).await.0, "queued");
        }

        #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
        async fn a_start_with_nothing_left_adds_none(pool: PgPool) {
            let d = dirs();
            let app = drafted(&pool, &d).await;
            // One hashed as it was uploaded, one the walk passed over.
            posted(&app, &pool, "a.png", 3, true).await;
            let (_, skipped) = posted(&app, &pool, "b.png", 4, true).await;
            unhash(&pool, skipped).await;
            files::skip_hash(&pool, skipped).await.unwrap();
            let old = walk(&pool).await;
            fail_unknown(&pool, old).await;
            assert_eq!(unhashed(&pool).await, 0);
            assert!(!tachyon_api::requeue_hashes(&pool).await.unwrap());
            assert!(pending(&pool).await.is_empty());
        }
    }
}
