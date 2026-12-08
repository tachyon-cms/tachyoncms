//! Collections repository.

use sqlx::types::Json;
use sqlx::{PgConnection, PgPool};
use tachyon_core::{CollectionKind, CollectionSchema};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DEFAULT_TENANT, DbError};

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
    let mut tx = pool.begin().await?;
    // R42's lock, held to commit like every schema save, so a shared block this one names
    // can't change or go before it's stored.
    crate::auth::lock_rule_roles(&mut tx).await?;
    crate::auth::check_rule_roles(&mut tx, schema).await?;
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
    let created = insert(&mut tx, Uuid::now_v7(), schema, builtin).await?;
    // Delivered to every listening server when the transaction commits.
    sqlx::query!("SELECT pg_notify('tachyon_schema', $1)", schema.slug)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(created)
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

pub async fn get_by_slug(pool: &PgPool, slug: &str) -> Result<Collection, DbError> {
    sqlx::query_as!(
        Collection,
        r#"SELECT id, schema AS "schema: Json<CollectionSchema>", schema_version, created_at, updated_at, builtin
           FROM collections WHERE tenant_id = $1 AND slug = $2"#,
        DEFAULT_TENANT,
        slug,
    )
    .fetch_optional(pool)
    .await?
    .ok_or(DbError::NotFound)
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
    let mut tx = pool.begin().await?;
    // Under R42's lock, no schema naming it can be saved in between.
    crate::auth::lock_rule_roles(&mut tx).await?;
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
        return Err(DbError::Refused(format!(
            "`{slug}` isn't a shared block; collections and globals can't be deleted yet"
        )));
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
    tx.commit().await?;
    Ok(())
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
pub async fn delete_counts(pool: &PgPool, slug: &str) -> Result<DeleteCounts, DbError> {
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
    .fetch_optional(pool)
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
    // Stored references were checked when stored; one that no longer expands is read as is.
    let world: Vec<CollectionSchema> = raw
        .iter()
        .map(|s| s.expand(find).unwrap_or_else(|_| s.clone()))
        .collect();
    Ok(tachyon_core::referrers(&world, slug))
}
