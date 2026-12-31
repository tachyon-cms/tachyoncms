//! Collections repository.

use sqlx::types::Json;
use sqlx::{PgConnection, PgPool};
use tachyon_core::{CollectionKind, CollectionSchema};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DEFAULT_TENANT, DbError, End, in_tx};

#[derive(Debug, Clone)]
pub struct Collection {
    pub id: Uuid,
    pub schema: Json<CollectionSchema>,
    pub schema_version: i32,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    /// Made by the system for itself: only the folders, so far. A collection its owner
    /// made under the same slug before the system needed it is never builtin.
    pub builtin: bool,
}

impl Collection {
    /// Whether this is the system's folders collection, not one of the same slug its owner
    /// made before folders were built in.
    pub fn is_folders(&self) -> bool {
        self.builtin && self.schema.slug == tachyon_core::FOLDERS
    }
}

pub async fn create(pool: &PgPool, schema: &CollectionSchema) -> Result<Collection, DbError> {
    create_as(pool, schema, false).await
}

/// `create`, the collection marked `builtin` or not.
pub(crate) async fn create_as(
    pool: &PgPool,
    schema: &CollectionSchema,
    builtin: bool,
) -> Result<Collection, DbError> {
    in_tx(pool, async |tx| {
        // R42's lock, held to commit like every schema save, so a shared block this one names
        // can't change or go before it's stored.
        crate::auth::lock_rule_roles(tx).await?;
        crate::auth::check_rule_roles(tx, schema).await?;
        // Those name others in turn, but each of those was checked when it was saved, and
        // can't go while named.
        let refs = schema.block_refs();
        let found = sqlx::query_scalar!(
        "SELECT slug FROM collections WHERE tenant_id = $1 AND kind = 'block' AND slug = ANY($2)",
        DEFAULT_TENANT,
        &refs,
    )
    .fetch_all(&mut *tx)
    .await?;
        if let Some(missing) = refs.iter().find(|r| !found.contains(r)) {
            return Err(DbError::Refused(format!(
                "blockRef `{missing}` doesn't match a shared block"
            )));
        }
        // Its links were checked against a cache before the lock: a collection deleted since
        // must refuse it, or it'd be stored naming one that's gone. Only that's checked here;
        // what kind each target may be is its callers' to check.
        let kept = sqlx::query_scalar!(
            "SELECT slug FROM collections WHERE tenant_id = $1 AND kind <> 'block'",
            DEFAULT_TENANT,
        )
        .fetch_all(&mut *tx)
        .await?;
        let own = |t: &str| t == schema.slug && schema.kind != CollectionKind::Block;
        if let Some(t) = schema
            .relation_targets()
            .into_iter()
            .find(|t| !own(t) && !kept.iter().any(|k| k == t))
        {
            return Err(DbError::Refused(format!(
                "relationTo `{t}` doesn't match an existing collection"
            )));
        }
        if let Some(j) = schema
            .join_fields()
            .into_iter()
            .find(|j| j.collection != schema.slug && !kept.contains(&j.collection))
        {
            return Err(DbError::Refused(format!(
                "field `{}`: collection `{}` doesn't exist",
                j.name, j.collection
            )));
        }
        let created = insert(tx, Uuid::now_v7(), schema, builtin).await?;
        // Delivered to every listening server when the transaction commits.
        sqlx::query!("SELECT pg_notify('tachyon_schema', $1)", schema.slug)
            .execute(&mut *tx)
            .await?;
        Ok(End::Commit(created))
    })
    .await
}

/// Stores a new schema as `id`. Its checks are the caller's.
pub(crate) async fn insert(
    conn: &mut PgConnection,
    id: Uuid,
    schema: &CollectionSchema,
    builtin: bool,
) -> Result<Collection, DbError> {
    sqlx::query_as!(
        Collection,
        r#"INSERT INTO collections (id, tenant_id, slug, kind, schema, builtin)
           VALUES ($1, $2, $3, $4, $5, $6)
           RETURNING id, schema AS "schema: Json<CollectionSchema>", schema_version, created_at, updated_at, builtin"#,
        id,
        DEFAULT_TENANT,
        schema.slug,
        schema.kind.as_str(),
        Json(schema) as _,
        builtin,
    )
    .fetch_one(conn)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(ref db) if db.is_unique_violation() => {
            DbError::Conflict(format!("collection `{}`", schema.slug))
        }
        e => e.into(),
    })
}

/// Collection `slug`, on `conn`: a pool, or a caller's transaction.
pub async fn get_by_slug<'e>(
    conn: impl sqlx::PgExecutor<'e>,
    slug: &str,
) -> Result<Collection, DbError> {
    sqlx::query_as!(
        Collection,
        r#"SELECT id, schema AS "schema: Json<CollectionSchema>", schema_version, created_at, updated_at, builtin
           FROM collections WHERE tenant_id = $1 AND slug = $2"#,
        DEFAULT_TENANT,
        slug,
    )
    .fetch_optional(conn)
    .await?
    .ok_or(DbError::NotFound)
}

/// Collection `id`'s stored schema version, if it still exists.
pub async fn version(pool: &PgPool, id: Uuid) -> Result<Option<i32>, DbError> {
    Ok(
        sqlx::query_scalar!("SELECT schema_version FROM collections WHERE id = $1", id)
            .fetch_optional(pool)
            .await?,
    )
}

pub async fn list(pool: &PgPool) -> Result<Vec<Collection>, DbError> {
    Ok(sqlx::query_as!(
        Collection,
        r#"SELECT id, schema AS "schema: Json<CollectionSchema>", schema_version, created_at, updated_at, builtin
           FROM collections WHERE tenant_id = $1 ORDER BY slug"#,
        DEFAULT_TENANT,
    )
    .fetch_all(pool)
    .await?)
}

/// Removes the shared block `slug`, refused while any schema names it. Naming it through
/// another shared block counts: that block names it directly, so it's the one reported.
/// `version`, when given, must be the stored one: a block changed since its caller read it
/// is refused as stale.
pub async fn delete_block(pool: &PgPool, slug: &str, version: Option<i32>) -> Result<(), DbError> {
    in_tx(pool, async |tx| {
        // Under R42's lock, no schema naming it can be saved in between.
        crate::auth::lock_rule_roles(tx).await?;
        let rows = sqlx::query!(
            r#"SELECT schema AS "schema: Json<CollectionSchema>", schema_version FROM collections
           WHERE tenant_id = $1 ORDER BY slug"#,
            DEFAULT_TENANT,
        )
        .fetch_all(&mut *tx)
        .await?;
        let (block, stored) = rows
            .iter()
            .find(|r| r.schema.slug == slug)
            .map(|r| (&r.schema.0, r.schema_version))
            .ok_or(DbError::NotFound)?;
        if block.kind != CollectionKind::Block {
            return Err(DbError::Refused(format!("`{slug}` isn't a shared block")));
        }
        if version.is_some_and(|v| v != stored) {
            return Err(DbError::Stale {
                label: crate::schema_change::label_of(block),
            });
        }
        if let Some(user) = rows
            .iter()
            .map(|r| &r.schema.0)
            .find(|s| s.block_refs().iter().any(|r| r == slug))
        {
            return Err(DbError::SchemaInUse(format!(
                "{} uses the shared block `{slug}`; remove it there first",
                user.slug
            )));
        }
        sqlx::query!(
            "DELETE FROM collections WHERE tenant_id = $1 AND slug = $2",
            DEFAULT_TENANT,
            slug
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!("SELECT pg_notify('tachyon_schema', $1)", slug)
            .execute(&mut *tx)
            .await?;
        Ok(End::Commit(()))
    })
    .await
}

/// What deleting a collection or global would remove: its documents, those in its trash,
/// their versions, and the stored files it holds (not those already on their way out).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct DeleteCounts {
    pub documents: i64,
    pub trashed: i64,
    pub versions: i64,
    pub files: i64,
}

/// `DeleteCounts` for `slug`; `NotFound` when no schema has it.
pub async fn delete_counts(
    conn: impl sqlx::PgExecutor<'_>,
    slug: &str,
) -> Result<DeleteCounts, DbError> {
    sqlx::query_as!(
        DeleteCounts,
        r#"SELECT
             (SELECT count(*) FROM documents d
              WHERE d.collection_id = c.id AND d.deleted_at IS NULL) AS "documents!",
             (SELECT count(*) FROM documents d
              WHERE d.collection_id = c.id AND d.deleted_at IS NOT NULL) AS "trashed!",
             (SELECT count(*) FROM versions v WHERE v.collection_id = c.id) AS "versions!",
             (SELECT count(*) FROM files f
              WHERE f.collection_id = c.id AND f.state <> 'gone') AS "files!"
           FROM collections c WHERE c.tenant_id = $1 AND c.slug = $2"#,
        DEFAULT_TENANT,
        slug
    )
    .fetch_optional(conn)
    .await?
    .ok_or(DbError::NotFound)
}

/// `tachyon_core::referrers` of `slug`, over every schema as `conn` reads it, shared blocks
/// placed. A delete calls it in its own transaction after taking the schema lock, so no
/// schema naming `slug` can be saved between the check and the delete.
pub async fn referrers_in(
    conn: &mut PgConnection,
    slug: &str,
) -> Result<Vec<tachyon_core::Referrer>, DbError> {
    let raw: Vec<CollectionSchema> = sqlx::query_scalar!(
        r#"SELECT schema AS "schema: Json<CollectionSchema>" FROM collections
           WHERE tenant_id = $1"#,
        DEFAULT_TENANT,
    )
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|s| s.0)
    .collect();
    let find = |s: &str| raw.iter().find(|c| c.slug == s);
    // A collection or global that no longer expands is read as is, and listed as broken:
    // the delete fails closed, as a save would.
    let mut unexpanded = Vec::new();
    let world: Vec<CollectionSchema> = raw
        .iter()
        .map(|s| {
            s.expand(find).unwrap_or_else(|e| {
                if s.kind != CollectionKind::Block && s.slug != slug {
                    unexpanded.push(tachyon_core::Referrer {
                        slug: s.slug.clone(),
                        path: String::new(),
                        place: e.path().map(str::to_owned),
                        message: Some(e.into_unlocated().to_string()),
                        broken: true,
                    });
                }
                s.clone()
            })
        })
        .collect();
    let mut out = tachyon_core::referrers(&world, slug);
    unexpanded.retain(|u| !out.iter().any(|r| r.slug == u.slug));
    out.append(&mut unexpanded);
    out.sort();
    Ok(out)
}

/// Why a collection or global can't be deleted.
#[derive(Debug, thiserror::Error)]
pub enum DeleteError {
    /// Other schemas depend on it (see `tachyon_core::referrers`).
    #[error("other schemas depend on it")]
    Referenced(Vec<tachyon_core::Referrer>),
    /// It holds something, or folders list only it, and the caller didn't confirm.
    /// `widened` names the folders that would then hold any collection; `widened_in_trash`
    /// those in the trash that would once restored, which need no confirm of their own.
    #[error("deleting it needs confirming")]
    NeedsConfirmation {
        counts: DeleteCounts,
        widened: Vec<String>,
        widened_in_trash: Vec<String>,
    },
    /// The stored schema isn't at the version the caller read; its plural label, else slug.
    #[error("{0} changed since it was read")]
    Stale(String),
    /// `users`, or the system's own folders.
    #[error("built in")]
    Builtin,
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for DeleteError {
    fn from(e: sqlx::Error) -> Self {
        Self::Db(e.into())
    }
}

/// Deletes the collection or global `slug`, with every document of it (live and trashed),
/// their versions and links, its files (their objects queued for deletion), preview tokens
/// and pending jobs, in one transaction under R42's lock (as `delete_block`). Refused while
/// another schema depends on it, when `version` isn't the stored one, for a built-in one,
/// and, unless `confirm`, while it holds anything.
pub async fn delete_collection(
    pool: &PgPool,
    slug: &str,
    version: Option<i32>,
    confirm: bool,
) -> Result<(), DeleteError> {
    in_tx(pool, async |tx| {
        delete_collection_in(tx, slug, version, confirm).await?;
        Ok(End::Commit(()))
    })
    .await
}

/// `delete_collection`'s checks alone, without the lock, so a delete too big for its
/// request isn't queued only to be refused. The job checks again under the lock.
pub async fn check_delete(
    pool: &PgPool,
    slug: &str,
    version: Option<i32>,
    confirm: bool,
) -> Result<(), DeleteError> {
    let mut conn = pool.acquire().await?;
    checked_in(&mut conn, slug, version, confirm).await?;
    Ok(())
}

/// The ID of `slug` once every check passes, read through `conn`. Built-in before the
/// version, so a built-in one is refused as that whatever version the caller holds.
async fn checked_in(
    conn: &mut PgConnection,
    slug: &str,
    version: Option<i32>,
    confirm: bool,
) -> Result<Uuid, DeleteError> {
    let c = sqlx::query_as!(
        Collection,
        r#"SELECT id, schema AS "schema: Json<CollectionSchema>", schema_version, created_at, updated_at, builtin
           FROM collections WHERE tenant_id = $1 AND slug = $2 FOR UPDATE"#,
        DEFAULT_TENANT,
        slug,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(DbError::NotFound)?;
    // Locked above: a document or file written for it meanwhile holds the row until it
    // commits, so this waits for it and the delete below sees it, instead of meeting it
    // as a foreign key violation once its rows are gone.
    if c.schema.kind == CollectionKind::Block {
        return Err(DbError::Refused(format!("`{slug}` is a shared block")).into());
    }
    if c.is_folders() || slug == crate::auth::USERS {
        return Err(DeleteError::Builtin);
    }
    if version.is_some_and(|v| v != c.schema_version) {
        return Err(DeleteError::Stale(crate::schema_change::label_of(
            &c.schema,
        )));
    }
    let referrers = referrers_in(conn, slug).await?;
    if !referrers.is_empty() {
        return Err(DeleteError::Referenced(referrers));
    }
    let counts = delete_counts(&mut *conn, slug).await?;
    let widened = crate::folders::widened_by(&mut *conn, slug, false).await?;
    let held = counts.documents + counts.trashed + counts.versions + counts.files > 0;
    if (held || !widened.is_empty()) && !confirm {
        let widened_in_trash = crate::folders::widened_by(&mut *conn, slug, true).await?;
        return Err(DeleteError::NeedsConfirmation {
            counts,
            widened,
            widened_in_trash,
        });
    }
    Ok(c.id)
}

/// `delete_collection` in `tx`, left open for the caller: a job completes itself in it.
pub async fn delete_collection_in(
    tx: &mut PgConnection,
    slug: &str,
    version: Option<i32>,
    confirm: bool,
) -> Result<(), DeleteError> {
    // A big one runs on a job worker, with no time limit, as a schema change does.
    crate::unlimited(&mut *tx).await?;
    // Every schema save holds it to its commit, so none naming `slug` lands in between.
    crate::auth::lock_rule_roles(&mut *tx).await?;
    // Before its own row: a folder's delete moving its contents takes this, then each
    // item's collection row.
    crate::folders::lock_tree_in(&mut *tx).await?;
    let id = checked_in(&mut *tx, slug, version, confirm).await?;
    // Documents first, the order every write locks them in; then the links into them from
    // other documents, which have no cascade of their own.
    sqlx::query!(
        "SELECT id FROM documents WHERE tenant_id = $1 AND collection_id = $2
         ORDER BY id FOR UPDATE",
        DEFAULT_TENANT,
        id,
    )
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM relations r USING documents d
         WHERE r.tenant_id = $1 AND d.id = r.to_doc AND d.collection_id = $2",
        DEFAULT_TENANT,
        id,
    )
    .execute(&mut *tx)
    .await?;
    // Versions, links from them and their documents' jobs go with them; their IDs retire.
    sqlx::query!(
        "DELETE FROM documents WHERE tenant_id = $1 AND collection_id = $2",
        DEFAULT_TENANT,
        id,
    )
    .execute(&mut *tx)
    .await?;
    // `doc_locks` has no key to cascade by: a global's row keeps its slug in `collection`
    // too, so this takes both kinds, and a global made again under `slug` starts unlocked.
    sqlx::query!(
        "DELETE FROM doc_locks WHERE tenant_id = $1
           AND ((collection = $2 AND doc_id IS NOT NULL) OR global = $2)",
        DEFAULT_TENANT,
        slug,
    )
    .execute(&mut *tx)
    .await?;
    crate::files::drop_rows_in(&mut *tx, id).await?;
    // Its size jobs and walks. A file cleanup naming it is kept: that's a client's
    // staging object, which still has to go.
    sqlx::query!(
        r#"UPDATE jobs SET state = 'cancelled', locked_until = NULL, finished_at = clock_timestamp()
           WHERE tenant_id = $1 AND collection_id = $2 AND kind <> $3
             AND state IN ('queued', 'running')"#,
        DEFAULT_TENANT,
        id,
        crate::files::CLEANUP,
    )
    .execute(&mut *tx)
    .await?;
    // Preview tokens go by cascade.
    sqlx::query!("DELETE FROM collections WHERE id = $1", id)
        .execute(&mut *tx)
        .await?;
    crate::folders::forget_collection_in(&mut *tx, slug).await?;
    sqlx::query!("SELECT pg_notify('tachyon_schema', $1)", slug)
        .execute(&mut *tx)
        .await?;
    Ok(())
}
