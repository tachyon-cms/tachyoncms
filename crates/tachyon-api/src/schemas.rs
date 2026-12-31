//! Compiled collection schemas, held in memory so requests never wait on a lookup.
//! Every server reloads when any server changes a schema, via Postgres LISTEN/NOTIFY.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::Poll;
use std::time::Duration;

use arc_swap::ArcSwap;
use axum::body::{Body, Bytes, HttpBody};
use axum::extract::{FromRequestParts, MatchedPath, RawPathParams, Request, State};
use axum::http::{Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use futures_util::StreamExt;
use sqlx::PgPool;
use sqlx::postgres::{PgListener, PgPoolOptions};
use tachyon_core::{CollectionKind, CollectionSchema, SchemaError};
use tachyon_db::collections::{self, Collection};
use tachyon_db::{DEFAULT_TENANT, DbError, SchemaAt};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::AppState;
use crate::documents::JSON_LIMIT;
use crate::error::SchemaChangedIn;

pub const CHANNEL: &str = "tachyon_schema";

pub struct Schemas {
    current: ArcSwap<Snapshot>,
    /// One reload at a time, so a slow one can't store an older read over a newer one.
    reloading: tokio::sync::Mutex<()>,
    /// Room for this server's schema saves run inside a request (see `Schemas::write`).
    writes: Arc<tokio::sync::Semaphore>,
    /// Index builds a saved change left to the background.
    pub(crate) indexing: Arc<Indexing>,
    /// Full reads of every schema so far, for tests of `catch_up`.
    reloads: AtomicUsize,
    /// Per collection, the newest version a catch-up found stale (`caught_up_past`).
    superseded: std::sync::Mutex<HashMap<Uuid, i32>>,
}

/// What changes whenever any schema is created, changed or removed: how many there are, the
/// latest `updated_at`, and the sum of their `schema_version`s. Cheap to ask the database for.
type Seen = (i64, Option<OffsetDateTime>, i64);

/// `Seen` as stored now.
async fn stored_seen(pool: &PgPool) -> Result<Seen, DbError> {
    Ok(sqlx::query_as(
        "SELECT count(*), max(updated_at), coalesce(sum(schema_version), 0)::bigint
         FROM collections WHERE tenant_id = $1",
    )
    .bind(DEFAULT_TENANT)
    .fetch_one(pool)
    .await?)
}

/// How long a schema save waits for room before it's turned away with `indexes::BUSY`.
const WRITE_WAIT: Duration = Duration::from_secs(5);

/// Collections and globals with their shared blocks expanded, so code past the cache never
/// sees a reference. Shared blocks have no documents, so only `raw` holds them.
#[derive(Default)]
struct Snapshot {
    by_slug: HashMap<String, Arc<Collection>>,
    by_id: HashMap<Uuid, Arc<Collection>>,
    /// Every schema as stored, shared blocks included.
    raw: HashMap<String, Arc<Collection>>,
    /// `Seen` as these were read.
    seen: Seen,
}

/// `c` with its references swapped for the definitions in `raw`, or `c` itself when it has
/// none. A reference that finds nothing (saving refuses that) stays, and its rows are
/// treated as a type the schema doesn't know.
fn expand_in(raw: &HashMap<String, Arc<Collection>>, c: &Arc<Collection>) -> Arc<Collection> {
    if c.schema.block_refs().is_empty() {
        return c.clone();
    }
    match c
        .schema
        .expand(|slug: &str| raw.get(slug).map(|b| &b.schema.0))
    {
        Ok(schema) => Arc::new(Collection {
            schema: sqlx::types::Json(schema),
            ..(**c).clone()
        }),
        Err(error) => {
            tracing::warn!(%error, collection = %c.schema.slug, "couldn't expand shared blocks");
            c.clone()
        }
    }
}

/// Collections whose indexes a saved change left to the background, and the one task that
/// builds them. One, on one connection, as builds on `documents` take turns anyway: a task
/// per collection would each hold a connection while it waits.
pub(crate) struct Indexing {
    pool: PgPool,
    queue: std::sync::Mutex<IndexQueue>,
}

#[derive(Default)]
struct IndexQueue {
    waiting: HashSet<Uuid>,
    /// The one being reconciled, which read its schema when it started.
    current: Option<Uuid>,
    running: bool,
}

impl Indexing {
    fn queue(&self) -> std::sync::MutexGuard<'_, IndexQueue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether `id` is waiting or being reconciled, so a change to it would wait in vain.
    pub(crate) fn has(&self, id: Uuid) -> bool {
        let q = self.queue();
        q.waiting.contains(&id) || q.current == Some(id)
    }

    /// Reconciles `id`'s indexes in the background. Queued again if it's being reconciled
    /// now, as that reconcile may have read the schema before this change.
    pub(crate) fn later(self: &Arc<Self>, id: Uuid) {
        self.queue().waiting.insert(id);
        self.wake();
    }

    fn wake(self: &Arc<Self>) {
        let mut q = self.queue();
        if !q.running && !q.waiting.is_empty() {
            q.running = true;
            tokio::spawn(self.clone().drain());
        }
    }

    async fn drain(self: Arc<Self>) {
        let mut running = Running(Some(self.clone()));
        loop {
            let next = {
                let mut q = self.queue();
                let next = q.waiting.iter().next().copied();
                if let Some(id) = next {
                    q.waiting.remove(&id);
                }
                q.current = next;
                next
            };
            let Some(id) = next else {
                // A delete outside the write room may have skipped an index built for it.
                if let Err(error) = tachyon_db::indexes::drop_orphans(&self.pool).await {
                    tracing::warn!(%error, "couldn't drop indexes left by a deleted collection");
                }
                let mut q = self.queue();
                if q.waiting.is_empty() {
                    q.running = false;
                    running.0 = None;
                    return;
                }
                continue;
            };
            // Reads the schema under the collection's lock, so the newest wins.
            match tachyon_db::indexes::reconcile_indexes(&self.pool, id).await {
                Ok(()) | Err(DbError::NotFound) => {}
                Err(error) => tracing::warn!(
                    %error,
                    collection = %id,
                    "couldn't build indexes; startup will retry"
                ),
            }
        }
    }
}

/// Lets go of `Indexing` if its task ends early, by a panic, starting another for what's
/// left; set to `None` when it ends as it should.
struct Running(Option<Arc<Indexing>>);

impl Drop for Running {
    fn drop(&mut self) {
        let Some(indexing) = self.0.take() else {
            return;
        };
        {
            let mut q = indexing.queue();
            q.running = false;
            q.current = None;
        }
        if tokio::runtime::Handle::try_current().is_ok() {
            indexing.wake();
        }
    }
}

impl Schemas {
    pub async fn load(pool: &PgPool) -> Result<Self, DbError> {
        let schemas = Self {
            current: ArcSwap::from_pointee(Snapshot::default()),
            reloading: tokio::sync::Mutex::new(()),
            writes: Arc::new(tokio::sync::Semaphore::new(1)),
            indexing: Arc::new(Indexing {
                pool: pool.clone(),
                queue: std::sync::Mutex::default(),
            }),
            reloads: AtomicUsize::new(0),
            superseded: std::sync::Mutex::default(),
        };
        schemas.reload(pool).await?;
        Ok(schemas)
    }

    /// Lets `pool_size` connections, less what `workers` job workers can hold (three each),
    /// one for requests and one for `Indexing`, go to schema saves inside requests: two
    /// each, as one building a unique index holds its index session and its transaction.
    /// One at least.
    pub(crate) fn fit_writes(&self, pool_size: u32, workers: usize) {
        let spare = (pool_size as usize).saturating_sub(3 * workers + 2);
        self.writes.add_permits((spare / 2).saturating_sub(1));
    }

    /// Room for one schema save inside a request, held until it's done, so saves at once
    /// can't take the connections requests need. Turned away with `indexes::BUSY` when none
    /// frees up soon. Owned, so the save's own task can hold it past its request.
    pub(crate) async fn write(&self) -> Result<tokio::sync::OwnedSemaphorePermit, DbError> {
        match tokio::time::timeout(WRITE_WAIT, self.writes.clone().acquire_owned()).await {
            Ok(Ok(permit)) => Ok(permit),
            _ => Err(DbError::Refused(tachyon_db::indexes::BUSY.into())),
        }
    }

    // NOTE: reloads every schema on any change; reload per collection if there are thousands.
    pub async fn reload(&self, pool: &PgPool) -> Result<(), DbError> {
        self.reload_then(pool, async {}).await
    }

    /// Reloads only when what's stored has moved on from what's held, as a server whose
    /// listener hasn't heard yet would be. Always asks the database first, one cheap query,
    /// so a caller can't tell from the time taken whether it was needed. Callers waiting at
    /// once share one reload: each checks again once it has its turn.
    pub(crate) async fn catch_up(&self, pool: &PgPool) -> Result<(), DbError> {
        let stored = stored_seen(pool).await?;
        if self.current.load().seen == stored {
            return Ok(());
        }
        let turn = self.reloading.lock().await;
        // Asked again: what's stored may have moved on while this waited its turn.
        if self.current.load().seen == stored_seen(pool).await? {
            return Ok(());
        }
        self.reload_locked(pool, async {}, turn, true).await
    }

    /// Whether a catch-up found `at`'s version of its collection stale: a write judged
    /// against it was judged on a server that was behind, not one that had heard.
    pub(crate) fn caught_up_past(&self, at: SchemaAt) -> bool {
        let superseded = self.superseded.lock().unwrap();
        superseded
            .get(&at.collection)
            .is_some_and(|v| at.version <= *v)
    }

    /// How many full reads of every schema this has made.
    #[cfg(test)]
    fn reload_count(&self) -> usize {
        self.reloads.load(Ordering::Relaxed)
    }

    /// `reload`, running `before_store` between reading and storing (a seam for tests).
    async fn reload_then(
        &self,
        pool: &PgPool,
        before_store: impl Future<Output = ()>,
    ) -> Result<(), DbError> {
        let turn = self.reloading.lock().await;
        self.reload_locked(pool, before_store, turn, false).await
    }

    /// `reload_then`, holding the reload lock as `_turn`. A catch-up (`caught_up`) records,
    /// before it stores what it read and while it holds the lock, each version it replaces
    /// (`caught_up_past`), so no other caller sees the new schemas before the record.
    async fn reload_locked(
        &self,
        pool: &PgPool,
        before_store: impl Future<Output = ()>,
        _turn: tokio::sync::MutexGuard<'_, ()>,
        caught_up: bool,
    ) -> Result<(), DbError> {
        self.reloads.fetch_add(1, Ordering::Relaxed);
        let mut next = Snapshot::default();
        let all = collections::list(pool).await?;
        next.seen = (
            all.len() as i64,
            all.iter().map(|c| c.updated_at).max(),
            all.iter().map(|c| i64::from(c.schema_version)).sum(),
        );
        for c in all {
            next.raw.insert(c.schema.slug.clone(), Arc::new(c));
        }
        for c in next.raw.values() {
            if c.schema.kind == CollectionKind::Block {
                continue;
            }
            let c = expand_in(&next.raw, c);
            next.by_id.insert(c.id, c.clone());
            next.by_slug.insert(c.schema.slug.clone(), c);
        }
        for warning in crate::slug_source_warnings(next.by_slug.values().map(|c| &c.schema.0)) {
            tracing::warn!("{warning}");
        }
        before_store.await;
        if caught_up {
            let held = self.current.load();
            let mut superseded = self.superseded.lock().unwrap();
            for (id, c) in &held.by_id {
                if next.by_id.get(id).map(|c| c.schema_version) != Some(c.schema_version) {
                    let v = superseded.entry(*id).or_insert(c.schema_version);
                    *v = (*v).max(c.schema_version);
                }
            }
        }
        self.current.store(Arc::new(next));
        Ok(())
    }

    /// A collection or global by slug, expanded. Shared blocks aren't found here.
    pub fn get(&self, slug: &str) -> Option<Arc<Collection>> {
        self.current.load().by_slug.get(slug).cloned()
    }

    /// Every collection and global, expanded, as it would be with `changed` saved: one of
    /// the same slug is replaced, and a shared block's new definition reaches every schema
    /// naming it. `changed` itself is first in the list, expanded.
    /// Refuses when `changed` names a shared block that doesn't exist.
    // NOTE: expands every schema per schema save; fine for admin-rate saves, keep the
    // expanded snapshot and redo only the schemas naming `changed` if that ever shows.
    pub fn with_saved(
        &self,
        changed: &CollectionSchema,
    ) -> Result<Vec<CollectionSchema>, SchemaError> {
        let snapshot = self.current.load();
        let raw = |slug: &str| {
            if slug == changed.slug {
                Some(changed)
            } else {
                snapshot.raw.get(slug).map(|c| &c.schema.0)
            }
        };
        // A shared block too, so one naming itself through others is refused here.
        let mut out = vec![changed.expand(raw)?];
        for c in snapshot.raw.values() {
            if c.schema.slug != changed.slug && c.schema.kind != CollectionKind::Block {
                // Stored references were checked when stored, and blocks naming one can't go.
                out.push(c.schema.expand(raw).unwrap_or_else(|_| c.schema.0.clone()));
            }
        }
        Ok(out)
    }

    /// A collection's schema by slug, for filters that reach through relationships. Globals
    /// aren't linkable, so they're left out.
    // NOTE: clones the schema per relationship a filter crosses; borrow from the
    // snapshot if that shows up in a profile.
    pub fn lookup(&self, slug: &str) -> Option<CollectionSchema> {
        self.get(slug)
            .filter(|c| c.schema.kind == CollectionKind::Collection)
            .map(|c| c.schema.0.clone())
    }

    /// Every collection and global, in no particular order. Shared blocks aren't listed.
    pub fn all(&self) -> Vec<Arc<Collection>> {
        self.current.load().by_id.values().cloned().collect()
    }

    pub fn get_by_id(&self, id: Uuid) -> Option<Arc<Collection>> {
        self.current.load().by_id.get(&id).cloned()
    }
}

/// Whether the schema listener is subscribed, for the readiness check.
pub struct ListenerState {
    /// When the listener last lost (or had not yet made) its subscription; `None` while
    /// subscribed.
    pub(crate) down_since: std::sync::Mutex<Option<tokio::time::Instant>>,
}

impl ListenerState {
    fn down(&self) {
        let mut down = self.down_since.lock().unwrap_or_else(|e| e.into_inner());
        down.get_or_insert_with(tokio::time::Instant::now);
    }
}

/// Keeps `schemas` current until the pool closes. Reconnects after errors. Listens on a
/// connection of its own, so requests keep every pooled connection.
pub fn spawn_listener(pool: PgPool, schemas: Arc<Schemas>) -> Arc<ListenerState> {
    let state = Arc::new(ListenerState {
        down_since: std::sync::Mutex::new(Some(tokio::time::Instant::now())),
    });
    // Never up, as a server that never hears isn't.
    if deafened(&pool) {
        return state;
    }
    let watched = state.clone();
    tokio::spawn(async move {
        let own = PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy_with((*pool.connect_options()).clone());
        while !pool.is_closed() {
            let listened = listen(&pool, &own, &schemas, &watched).await;
            watched.down();
            if let Err(error) = listened {
                if pool.is_closed() {
                    break;
                }
                tracing::warn!(%error, "schema listener failed; retrying");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
        own.close().await;
    });
    state
}

/// Databases whose next listener is never started, once each (`deafen_next_listener`).
static DEAF: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// The next router built on `pool`'s database never hears of another server's schema
/// changes, as a server whose notices are late: how a test keeps one behind.
#[doc(hidden)]
pub fn deafen_next_listener(pool: &PgPool) {
    DEAF.lock().unwrap().push(database(pool));
}

fn deafened(pool: &PgPool) -> bool {
    let mut deaf = DEAF.lock().unwrap();
    let at = deaf.iter().position(|d| *d == database(pool));
    at.map(|i| deaf.remove(i)).is_some()
}

fn database(pool: &PgPool) -> String {
    let db = pool.connect_options().get_database().map(str::to_owned);
    db.unwrap_or_default()
}

async fn listen(
    pool: &PgPool,
    own: &PgPool,
    schemas: &Schemas,
    state: &ListenerState,
) -> Result<(), DbError> {
    let mut listener = PgListener::connect_with(own).await?;
    listener.listen(CHANNEL).await?;
    // Catch anything that changed while we were (re)connecting.
    schemas.reload(pool).await?;
    // Up only once subscribed and current: a listener that can't reload counts as down.
    *state.down_since.lock().unwrap_or_else(|e| e.into_inner()) = None;
    loop {
        // `None` means the connection dropped. Start over with a fresh listener, which
        // re-subscribes and reloads, so nothing announced while we were away is missed.
        tokio::select! {
            received = listener.try_recv() => {
                if received?.is_none() {
                    return Ok(());
                }
            }
            () = pool.close_event() => return Ok(()),
        }
        schemas.reload(pool).await?;
    }
}

/// How many times a write to the folders runs again when their schema moved under it.
const FOLDER_RETRIES: usize = 3;

/// Runs a write again, once, when it was refused as `SchemaChanged` only because this server
/// was behind: its listener hadn't heard of a change yet, so the caller sent nothing stale.
/// Behind means a catch-up (this one or one at the same time) found the version the write
/// was judged against stale (`Schemas::caught_up_past`). When none did, the listener or a
/// save on this server had moved the cache on, so the write raced a change this server
/// knew of, and the 409 stands. So does one whose listener heard in the moment between the
/// refusal and the catch-up: that's told from a race only by when, which nothing records.
///
/// Only the routes `replayable` lists, each of which reads, then writes only in
/// transactions a refusal leaves uncommitted, so a second run can't repeat anything. Of
/// those, a create, an update or a restore may store, fetch, claim or copy a file before its
/// transaction, so in an upload collection (as judged, or as caught up) it never runs
/// again; a publish, a batch, a schedule or a purge does no file work outside its
/// transaction, so it does. A multipart body never runs again either.
///
/// The body isn't read here: it's kept as the handler reads it, so a write refused before
/// it reads its body (by its rights, say) never has it held. Only a body read to its end,
/// within the JSON limit, runs again.
///
/// The folders' options are rewritten by any collection added or deleted anywhere, which a
/// caller can't act on, so a write to them runs again even after a race, up to
/// `FOLDER_RETRIES` times; and so does one refused as invalid while this server was behind
/// on them, which may have named a collection added elsewhere (`folders_behind`). Inside
/// the rate limits, so a run again isn't counted again.
///
/// First, a route naming a collection or global this server doesn't hold catches up, so
/// one just made elsewhere isn't a 404 here (`caught_up_on_unknown`).
pub(crate) async fn retry_stale(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let req = caught_up_on_unknown(&state, req).await;
    let Some(route) = replayable(&req) else {
        let path = req.uri().path().to_owned();
        let res = next.run(req).await;
        let invalid = res.status() == StatusCode::UNPROCESSABLE_ENTITY;
        let behind = changed_in(&res).is_some()
            || (invalid && folders_behind(&state, &path).await.is_some());
        // Caught up all the same, so the caller's own retry lands.
        if behind && let Err(error) = state.schemas.catch_up(&state.pool).await {
            tracing::warn!(%error, "couldn't catch up on a schema change");
        }
        return res;
    };
    let (parts, body) = req.into_parts();
    // A body with nothing in it may never be read, and needn't be.
    let read = Arc::new(std::sync::Mutex::new(Read {
        whole: body.size_hint().exact() == Some(0),
        ..Read::default()
    }));
    let first = Request::from_parts(parts.clone(), recording(body, read.clone()));
    let mut res = next.clone().run(first).await;
    let refused = match changed_in(&res) {
        Some(at) => Some(at),
        None if res.status() == StatusCode::UNPROCESSABLE_ENTITY => {
            folders_behind(&state, parts.uri.path()).await
        }
        None => None,
    };
    let Some(mut at) = refused else {
        return res;
    };
    let body = read.lock().unwrap().take(route.bodiless);
    let mut runs = 0;
    loop {
        let Some(c) = caught_up(&state, at, route.files_first).await else {
            return res;
        };
        let tries = if c.is_folders() { FOLDER_RETRIES } else { 1 };
        let Some(body) = body.clone().filter(|_| runs < tries) else {
            return res;
        };
        runs += 1;
        res = next
            .clone()
            .run(Request::from_parts(parts.clone(), Body::from(body)))
            .await;
        match changed_in(&res) {
            Some(again) => at = again,
            None => return res,
        }
    }
}

/// What a handler has read of its request's body, kept as it read it.
#[derive(Default)]
struct Read {
    chunks: Vec<Bytes>,
    len: usize,
    /// Asked for any of it.
    polled: bool,
    /// Read to its end.
    whole: bool,
}

impl Read {
    /// The body to run again with: what was read, when that was all of it within
    /// `JSON_LIMIT`, taken rather than copied. Else, for a route whose handler takes no body
    /// (`bodiless`) and asked for none of it, an empty one: what a client sent there anyway,
    /// as `{}` to an unpublish, can't have swayed the run.
    fn take(&mut self, bodiless: bool) -> Option<Bytes> {
        if self.whole && self.len <= JSON_LIMIT {
            let chunks = std::mem::take(&mut self.chunks);
            return Some(match <[Bytes; 1]>::try_from(chunks) {
                Ok([one]) => one,
                Err(chunks) => Bytes::from(chunks.concat()),
            });
        }
        (bodiless && !self.polled).then(Bytes::new)
    }
}

/// `body`, keeping in `read` what's pulled from it, up to `JSON_LIMIT`; past that, nothing.
fn recording(body: Body, read: Arc<std::sync::Mutex<Read>>) -> Body {
    let mut inner = body.into_data_stream();
    Body::from_stream(futures_util::stream::poll_fn(move |cx| {
        let next = inner.poll_next_unpin(cx);
        let mut read = read.lock().unwrap();
        read.polled = true;
        match &next {
            Poll::Ready(Some(Ok(chunk))) => {
                read.len = read.len.saturating_add(chunk.len());
                if read.len <= JSON_LIMIT {
                    read.chunks.push(chunk.clone());
                } else {
                    read.chunks = Vec::new();
                }
            }
            Poll::Ready(None) => read.whole = true,
            _ => {}
        }
        next
    }))
}

/// A write `replayable` lets run again.
struct Route {
    /// It may do file work before its transaction: a create, an update, or a restore of a
    /// version or from the trash.
    files_first: bool,
    /// Its handler takes no body, so one sent anyway is never read.
    bodiless: bool,
}

/// The write `req` is, when its refusal leaves nothing behind: a create, an update, a
/// document's delete, a publish, an unpublish, a version's restore, a publish batch, a
/// trash restore, a purge or an emptied trash, and setting or cancelling a schedule, of a
/// collection's document or a global. A multipart body is never one.
fn replayable(req: &Request) -> Option<Route> {
    if crate::uploads::is_multipart(req.headers()) {
        return None;
    }
    let route = req
        .extensions()
        .get::<MatchedPath>()
        .map(MatchedPath::as_str)?;
    let (files_first, bodiless) = match (req.method(), route) {
        (&Method::POST, "/api/{collection}")
        | (&Method::PATCH, "/api/{collection}/{id}" | "/api/globals/{slug}") => (true, false),
        (
            &Method::POST,
            "/api/{collection}/{id}/versions/{vid}/restore"
            | "/api/{collection}/trash/{id}/restore"
            | "/api/globals/{slug}/versions/{vid}/restore",
        ) => (true, true),
        (
            &Method::POST,
            "/api/publish-batch" | "/api/{collection}/{id}/publish" | "/api/globals/{slug}/publish",
        )
        | (&Method::PUT, "/api/{collection}/{id}/schedule" | "/api/globals/{slug}/schedule") => {
            (false, false)
        }
        (&Method::POST, "/api/{collection}/{id}/unpublish" | "/api/globals/{slug}/unpublish")
        | (
            &Method::DELETE,
            "/api/{collection}/{id}"
            | "/api/{collection}/trash/{id}"
            | "/api/{collection}/trash"
            | "/api/{collection}/{id}/schedule"
            | "/api/globals/{slug}/schedule",
        ) => (false, true),
        _ => return None,
    };
    Some(Route {
        files_first,
        bodiless,
    })
}

/// The folders as held, when a write to `path` is to them and this server is behind on what's
/// stored: a write refused as invalid may have named a collection added elsewhere, which
/// the folders' `collections` options gained there and this server hasn't heard of. Asked
/// only after such a refusal, so a write that passes costs nothing, and a body is read
/// only by the handler.
async fn folders_behind(state: &AppState, path: &str) -> Option<SchemaAt> {
    let ours = path
        .strip_prefix("/api/folders")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    let c = state
        .schemas
        .get(tachyon_db::folders::FOLDERS)
        .filter(|c| ours && c.is_folders())?;
    match collections::version(&state.pool, c.id).await {
        Ok(v) if v.is_some_and(|v| v > c.schema_version) => Some(SchemaAt {
            collection: c.id,
            version: c.schema_version,
        }),
        Ok(_) => None,
        Err(error) => {
            tracing::warn!(%error, "couldn't read the folders' version");
            None
        }
    }
}

/// `req`, once this server has caught up when its route names a collection or global this
/// server doesn't hold: one made on another server may not have reached its listener yet.
/// A slug nothing holds costs one cheap query (`catch_up`) and is answered as before.
async fn caught_up_on_unknown(state: &AppState, req: Request) -> Request {
    let (mut parts, body) = req.into_parts();
    let route = parts
        .extensions
        .get::<MatchedPath>()
        .map(MatchedPath::as_str);
    if let Some(name) = route.and_then(schema_param) {
        let params = RawPathParams::from_request_parts(&mut parts, state).await;
        let unknown = params.is_ok_and(|params| {
            params
                .iter()
                .any(|(k, slug)| k == name && state.schemas.get(slug).is_none())
        });
        if unknown && let Err(error) = state.schemas.catch_up(&state.pool).await {
            tracing::warn!(%error, "couldn't catch up on a schema change");
        }
    }
    Request::from_parts(parts, body)
}

/// The path parameter of `route` that names a collection or global, if one does. Listed,
/// not guessed from the name: `/api/admin/roles/{slug}` names a role, which no catch-up
/// can find.
fn schema_param(route: &str) -> Option<&'static str> {
    if route.starts_with("/api/globals/") || route.starts_with("/api/admin/collections/") {
        Some("slug")
    } else if route.starts_with("/api/{collection}") {
        Some("collection")
    } else {
        None
    }
}

/// The collection and version `res` refused a write as `SchemaChanged` at, if it did.
fn changed_in(res: &Response) -> Option<SchemaAt> {
    res.extensions().get::<SchemaChangedIn>().map(|c| c.0)
}

/// Catches this server up after a write was refused as `SchemaChanged` at `at`, and gives
/// the collection as it now holds it when the write may run again: this server was behind
/// on it, or it's the folders, and, for a write that may do file work first (`files_first`),
/// it isn't an upload collection as judged or as caught up.
async fn caught_up(state: &AppState, at: SchemaAt, files_first: bool) -> Option<Arc<Collection>> {
    let judged = state.schemas.get_by_id(at.collection);
    if let Err(error) = state.schemas.catch_up(&state.pool).await {
        tracing::warn!(%error, "couldn't catch up on a schema change");
        return None;
    }
    let c = state.schemas.get_by_id(at.collection)?;
    let behind = state.schemas.caught_up_past(at) || c.is_folders();
    let upload = |c: &Collection| c.schema.upload.is_some();
    let files = files_first && (upload(&c) || judged.is_some_and(|j| upload(&j)));
    (behind && !files).then_some(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    async fn posts(pool: &PgPool) -> Collection {
        let schema: CollectionSchema =
            serde_json::from_value(json!({"slug": "posts", "fields": []})).unwrap();
        collections::create(pool, &schema).await.unwrap()
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_slow_reload_never_overwrites_a_newer_one(pool: PgPool) {
        let created = posts(&pool).await;
        let schemas = Arc::new(Schemas::load(&pool).await.unwrap());

        // Reload A reads version 1, then stalls before storing it.
        let (release, stalled) = tokio::sync::oneshot::channel::<()>();
        let a = {
            let (schemas, pool) = (schemas.clone(), pool.clone());
            tokio::spawn(async move {
                schemas
                    .reload_then(&pool, async {
                        stalled.await.ok();
                    })
                    .await
            })
        };
        tokio::time::sleep(Duration::from_millis(100)).await;
        // Meanwhile the schema moves on, and reload B starts after that.
        sqlx::query("UPDATE collections SET schema_version = 2 WHERE id = $1")
            .bind(created.id)
            .execute(&pool)
            .await
            .unwrap();
        let b = {
            let (schemas, pool) = (schemas.clone(), pool.clone());
            tokio::spawn(async move { schemas.reload(&pool).await })
        };
        tokio::time::sleep(Duration::from_millis(100)).await;
        release.send(()).unwrap();
        a.await.unwrap().unwrap();
        b.await.unwrap().unwrap();

        assert_eq!(schemas.get("posts").unwrap().schema_version, 2);
    }

    /// Only a catch-up marks a version as one this server was behind on, so every write
    /// judged against it runs again, whichever caught up first; a reload, as the listener or
    /// this server's own save makes, marks none.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_catch_up_marks_what_it_found_stale(pool: PgPool) {
        let created = posts(&pool).await;
        let schemas = Schemas::load(&pool).await.unwrap();
        let at = |version| SchemaAt {
            collection: created.id,
            version,
        };
        let bump = || {
            sqlx::query(
                "UPDATE collections SET schema_version = schema_version + 1, updated_at = now()
                 WHERE id = $1",
            )
            .bind(created.id)
            .execute(&pool)
        };
        bump().await.unwrap();
        schemas.reload(&pool).await.unwrap();
        assert!(!schemas.caught_up_past(at(1)), "a reload marks nothing");
        bump().await.unwrap();
        schemas.catch_up(&pool).await.unwrap();
        assert!(schemas.caught_up_past(at(1)));
        assert!(schemas.caught_up_past(at(2)));
        assert!(!schemas.caught_up_past(at(3)), "what it holds now");
    }

    /// A miss on a cache that's current costs one small query, not a reload; one that's
    /// behind reloads once, however many ask at once.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn catching_up_reloads_only_when_behind_and_once(pool: PgPool) {
        let created = posts(&pool).await;
        let schemas = Arc::new(Schemas::load(&pool).await.unwrap());
        let before = schemas.reload_count();
        for _ in 0..3 {
            schemas.catch_up(&pool).await.unwrap();
        }
        assert_eq!(schemas.reload_count(), before, "current, so no reload");

        // Changed behind the cache's back, as another server's save would be.
        sqlx::query(
            "UPDATE collections SET schema_version = schema_version + 1, updated_at = now()
             WHERE id = $1",
        )
        .bind(created.id)
        .execute(&pool)
        .await
        .unwrap();
        let ask = || {
            let (schemas, pool) = (schemas.clone(), pool.clone());
            tokio::spawn(async move { schemas.catch_up(&pool).await })
        };
        let asked: Vec<_> = (0..8).map(|_| ask()).collect();
        for a in asked {
            a.await.unwrap().unwrap();
        }
        assert_eq!(
            schemas.reload_count(),
            before + 1,
            "one reload for all of them"
        );
        assert_eq!(schemas.get("posts").unwrap().schema_version, 2);

        // Two changes while one waits its turn: the first one's reload, which this waits
        // behind, reads it; the second lands before that reload stores. Asked again with
        // its turn, it sees the second and reloads.
        let bump = || {
            sqlx::query(
                "UPDATE collections SET schema_version = schema_version + 1, updated_at = now()
                 WHERE id = $1",
            )
            .bind(created.id)
            .execute(&pool)
        };
        let turn = schemas.reloading.lock().await;
        bump().await.unwrap();
        let waiting = ask();
        tokio::time::sleep(Duration::from_millis(100)).await;
        schemas
            .reload_locked(
                &pool,
                async {
                    bump().await.unwrap();
                },
                turn,
                false,
            )
            .await
            .unwrap();
        assert_eq!(schemas.get("posts").unwrap().schema_version, 3);
        waiting.await.unwrap().unwrap();
        assert_eq!(schemas.get("posts").unwrap().schema_version, 4);

        // A removal counts too.
        sqlx::query("DELETE FROM collections WHERE id = $1")
            .bind(created.id)
            .execute(&pool)
            .await
            .unwrap();
        schemas.catch_up(&pool).await.unwrap();
        assert!(schemas.get("posts").is_none());
    }

    #[test]
    fn only_collection_and_global_routes_catch_up_on_a_slug() {
        assert_eq!(schema_param("/api/{collection}/{id}"), Some("collection"));
        assert_eq!(schema_param("/api/globals/{slug}/publish"), Some("slug"));
        assert_eq!(schema_param("/api/admin/collections/{slug}"), Some("slug"));
        assert_eq!(schema_param("/api/admin/roles/{slug}"), None);
        assert_eq!(schema_param("/api/publish-batch"), None);
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn finds_collections_by_id(pool: PgPool) {
        let created = posts(&pool).await;
        let schemas = Schemas::load(&pool).await.unwrap();
        assert_eq!(schemas.get_by_id(created.id).unwrap().schema.slug, "posts");
        assert!(schemas.get_by_id(Uuid::now_v7()).is_none());
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn the_listener_leaves_the_pool_alone(pool: PgPool) {
        let small = sqlx::postgres::PgPoolOptions::new()
            .max_connections(2)
            .acquire_timeout(Duration::from_secs(1))
            .connect_with((*pool.connect_options()).clone())
            .await
            .unwrap();
        let schemas = Arc::new(Schemas::load(&small).await.unwrap());
        let state = spawn_listener(small.clone(), schemas.clone());
        for _ in 0..100 {
            if state.down_since.lock().unwrap().is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            state.down_since.lock().unwrap().is_none(),
            "the listener never subscribed"
        );

        let (a, b) = tokio::join!(small.acquire(), small.acquire());
        assert!(
            a.is_ok() && b.is_ok(),
            "the listener took a pooled connection"
        );
        drop((a, b));

        // It still hears changes.
        posts(&small).await;
        for _ in 0..50 {
            if schemas.get("posts").is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(schemas.get("posts").is_some());
        small.close().await;
    }
}
