//! Compiled collection schemas, held in memory so requests never wait on a lookup.
//! Every server reloads when any server changes a schema, via Postgres LISTEN/NOTIFY.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use arc_swap::ArcSwap;
use sqlx::PgPool;
use sqlx::postgres::{PgListener, PgPoolOptions};
use tachyon_core::{CollectionKind, CollectionSchema, SchemaError};
use tachyon_db::DbError;
use tachyon_db::collections::{self, Collection};
use uuid::Uuid;

pub const CHANNEL: &str = "tachyon_schema";

pub struct Schemas {
    current: ArcSwap<Snapshot>,
    /// One reload at a time, so a slow one can't store an older read over a newer one.
    reloading: tokio::sync::Mutex<()>,
    /// Room for this server's schema saves run inside a request (see `Schemas::write`).
    writes: Arc<tokio::sync::Semaphore>,
    /// Index builds a saved change left to the background.
    pub(crate) indexing: Arc<Indexing>,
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

    /// `reload`, running `before_store` between reading and storing (a seam for tests).
    async fn reload_then(
        &self,
        pool: &PgPool,
        before_store: impl Future<Output = ()>,
    ) -> Result<(), DbError> {
        let _one_at_a_time = self.reloading.lock().await;
        let mut next = Snapshot::default();
        for c in collections::list(pool).await? {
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
        before_store.await;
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

/// Keeps `schemas` current until the pool closes. Reconnects after errors. Listens on a
/// connection of its own, so requests keep every pooled connection.
pub fn spawn_listener(pool: PgPool, schemas: Arc<Schemas>) {
    tokio::spawn(async move {
        let own = PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy_with((*pool.connect_options()).clone());
        while !pool.is_closed() {
            if let Err(error) = listen(&pool, &own, &schemas).await {
                if pool.is_closed() {
                    break;
                }
                tracing::warn!(%error, "schema listener failed; retrying");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
        own.close().await;
    });
}

async fn listen(pool: &PgPool, own: &PgPool, schemas: &Schemas) -> Result<(), DbError> {
    let mut listener = PgListener::connect_with(own).await?;
    listener.listen(CHANNEL).await?;
    // Catch anything that changed while we were (re)connecting.
    schemas.reload(pool).await?;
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
        spawn_listener(small.clone(), schemas.clone());
        tokio::time::sleep(Duration::from_millis(300)).await;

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
