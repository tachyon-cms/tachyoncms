//! Documents repository.
//!
//! Reads and writes take the copy they work on: `published`, or the working `draft` of a
//! collection with drafts. Callers pick `Draft` only for such a collection.

use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool};
use tachyon_core::FieldError;
use tachyon_core::query::Filter;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::collections::Collection;
use crate::{DEFAULT_TENANT, DbError, End, in_tx, map_unique};

#[derive(Debug, Clone, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Document {
    pub id: Uuid,
    pub status: String,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    /// When the copy read last changed: a published read never shows a draft-only save.
    #[serde(with = "time::serde::rfc3339")]
    pub updated_at: OffsetDateTime,
    /// When the published copy was last published, on collections with drafts; `None`
    /// while it never has been, and always on collections without drafts.
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub published_at: Option<OffsetDateTime>,
    /// When it went to the trash; only trash listings read it, so it's `None` elsewhere.
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    #[sqlx(default)]
    pub deleted_at: Option<OffsetDateTime>,
    #[serde(flatten)]
    pub data: Json<Map<String, Value>>,
}

pub use tachyon_core::query::DocCopy;

/// A link to store alongside a document.
#[derive(Debug, Clone)]
pub struct Relation {
    pub path: String,
    /// Where validation names the link, for errors about it (`RelationRef::at`).
    pub at: String,
    /// The link's schema position (`RelationRef::field`).
    pub field: String,
    pub collection_id: Uuid,
    pub id: Uuid,
}

/// A validated document ready to write, with the links it holds and what happens to the
/// stored file of the copy it's written to.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub data: Map<String, Value>,
    pub relations: Vec<Relation>,
    pub file: FileChange,
}

impl Prepared {
    pub fn plain(data: Map<String, Value>) -> Self {
        Self {
            data,
            relations: Vec::new(),
            file: FileChange::Keep,
        }
    }
}

/// What a write does to its copy's stored file (`files`). A file it drops is released.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileChange {
    /// Leaves it as it is. Publishing takes the draft's.
    Keep,
    /// Points the copy at this file, which goes live.
    Set(Uuid),
    /// Points the copy at no file.
    Clear,
    /// Points the copy at `to`, an edit of `from`: refused when the copy no longer holds
    /// `from`, since `to` was made from it.
    Edit { from: Uuid, to: Uuid },
}

impl FileChange {
    /// The file the copy takes, when it takes one.
    pub fn taken(self) -> Option<Uuid> {
        match self {
            FileChange::Set(f) | FileChange::Edit { to: f, .. } => Some(f),
            FileChange::Keep | FileChange::Clear => None,
        }
    }

    /// The copy's file after the write, `current` before it. A file it sets goes live, and
    /// must be one of `collection_id`'s. Both are locked first, in ID order.
    async fn apply(
        self,
        tx: &mut PgConnection,
        collection_id: Uuid,
        current: Option<Uuid>,
    ) -> Result<Option<Uuid>, DbError> {
        let Some(f) = self.taken() else {
            if self == FileChange::Clear {
                crate::files::lock_in(tx, &[current]).await?;
                return Ok(None);
            }
            return Ok(current);
        };
        crate::files::lock_in(tx, &[current, Some(f)]).await?;
        if let FileChange::Edit { from, .. } = self
            && current != Some(from)
        {
            return Err(DbError::Refused(
                "This document's file changed while it was being edited. Reload and try again."
                    .into(),
            ));
        }
        crate::files::go_live_in(tx, collection_id, f).await?;
        Ok(Some(f))
    }
}

/// The file `copy` of live document `id` of `collection_id` holds, if any; `NotFound`
/// without that copy.
pub async fn file_of<'e>(
    conn: impl sqlx::PgExecutor<'e>,
    collection_id: Uuid,
    id: Uuid,
    copy: DocCopy,
) -> Result<Option<Uuid>, DbError> {
    sqlx::query_scalar!(
        "SELECT CASE WHEN $4 THEN draft_file ELSE published_file END
         FROM documents
         WHERE tenant_id = $1 AND collection_id = $2 AND id = $3 AND deleted_at IS NULL
           AND CASE WHEN $4 THEN draft IS NOT NULL ELSE published IS NOT NULL END",
        DEFAULT_TENANT,
        collection_id,
        id,
        copy == DocCopy::Draft,
    )
    .fetch_optional(conn)
    .await?
    .ok_or(DbError::NotFound)
}

/// `data` as the copy taking file `f` (a `FileChange::Set` or `Edit`, its row locked) should hold it:
/// each size `data` lists takes the entry the file's row has, when a job has made it. The
/// `data` came from elsewhere (a version, a draft), read before the lock, and a size job
/// may have filled the file's sizes since; with the file locked, none can now until this
/// write commits, and the job then writes this copy too. `None` when there's nothing to
/// take.
async fn with_filled_sizes(
    tx: &mut PgConnection,
    change: FileChange,
    data: &Map<String, Value>,
) -> Result<Option<Map<String, Value>>, DbError> {
    let (Some(f), Some(Value::Object(sizes))) = (change.taken(), data.get("sizes")) else {
        return Ok(None);
    };
    let filled = sqlx::query_scalar!(
        r#"SELECT sizes AS "sizes: Json<Map<String, Value>>" FROM files
           WHERE tenant_id = $1 AND id = $2"#,
        DEFAULT_TENANT,
        f,
    )
    .fetch_optional(&mut *tx)
    .await?
    .map(|s| s.0)
    .unwrap_or_default();
    let mut sizes = sizes.clone();
    let mut changed = false;
    for (k, v) in &filled {
        if !v.is_null() && sizes.contains_key(k) && sizes.get(k) != Some(v) {
            sizes.insert(k.clone(), v.clone());
            changed = true;
        }
    }
    if !changed {
        return Ok(None);
    }
    let mut out = data.clone();
    out.insert("sizes".into(), Value::Object(sizes));
    Ok(Some(out))
}

/// Releases `old`, a copy's file before a write, unless the write kept it.
async fn release_old(
    tx: &mut PgConnection,
    old: Option<Uuid>,
    new: Option<Uuid>,
) -> Result<(), DbError> {
    if let Some(old) = old
        && Some(old) != new
    {
        crate::files::release_in(tx, &[old]).await?;
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize)]
pub struct Reference {
    pub collection: String,
    pub id: Uuid,
    pub path: String,
    /// The copy holding the link.
    pub copy: DocCopy,
}

pub async fn insert(
    pool: &PgPool,
    collection_id: Uuid,
    schema_version: i32,
    id: Option<Uuid>,
    doc: &Prepared,
) -> Result<Document, DbError> {
    insert_as(pool, collection_id, schema_version, id, doc, None).await
}

/// Who is writing, and whether they may only touch documents they created.
#[derive(Debug, Clone, Copy)]
pub struct Actor {
    pub id: Uuid,
    pub own_only: bool,
}

/// `insert`, recording `actor` as the document's creator and last editor.
pub async fn insert_as(
    pool: &PgPool,
    collection_id: Uuid,
    schema_version: i32,
    id: Option<Uuid>,
    doc: &Prepared,
    actor: Option<Uuid>,
) -> Result<Document, DbError> {
    in_tx(pool, async |tx| {
        let created = insert_in(
            tx,
            collection_id,
            schema_version,
            id,
            DocCopy::Published,
            doc,
            actor,
        )
        .await?;
        Ok(End::Commit(created))
    })
    .await
}

/// `insert_as` into `copy`, inside the caller's transaction. A new draft is unpublished:
/// `published` stays NULL until it's published.
pub async fn insert_in(
    conn: &mut PgConnection,
    collection_id: Uuid,
    schema_version: i32,
    id: Option<Uuid>,
    copy: DocCopy,
    doc: &Prepared,
    actor: Option<Uuid>,
) -> Result<Document, DbError> {
    check_schema(&mut *conn, collection_id, schema_version).await?;
    let draft = copy == DocCopy::Draft;
    let file = doc.file.apply(&mut *conn, collection_id, None).await?;
    let filled = with_filled_sizes(&mut *conn, doc.file, &doc.data).await?;
    let created = sqlx::query_as!(
        Document,
        r#"INSERT INTO documents (id, tenant_id, collection_id, status, published, draft, published_at,
                                  created_by, updated_by, published_file, draft_file)
           VALUES ($1, $2, $3, CASE WHEN $6 THEN 'draft' ELSE 'published' END,
                   CASE WHEN $6 THEN NULL ELSE $4::jsonb END, CASE WHEN $6 THEN $4::jsonb END,
                   CASE WHEN $6 THEN NULL ELSE now() END, $5, $5,
                   CASE WHEN $6 THEN NULL ELSE $7::uuid END, CASE WHEN $6 THEN $7::uuid END)
           RETURNING id, status, created_at, updated_at,
                     CASE WHEN draft IS NOT NULL THEN published_at END AS published_at, deleted_at,
                     CASE WHEN $6 THEN draft ELSE published END AS "data!: Json<Map<String, Value>>""#,
        id.unwrap_or_else(Uuid::now_v7),
        DEFAULT_TENANT,
        collection_id,
        Json(filled.as_ref().unwrap_or(&doc.data)) as _,
        actor,
        draft,
        file,
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(map_unique)?;
    sync_relations(&mut *conn, created.id, copy, &doc.relations).await?;
    Ok(created)
}

/// Refuses `id`, a client's, before anything is inserted under it, if it's taken: nil, max,
/// retired, a collection's, or any document's, live or trashed. Every taken id fails here,
/// at one point, so no other error the insert could give (a unique field, a link) answers
/// for some taken ids and not others. `claim_client_id_in` checks again after the insert.
pub async fn check_client_id_in(conn: &mut PgConnection, id: Uuid) -> Result<(), DbError> {
    let holders = id_holders(conn, id).await?;
    refuse_taken(id, holders > 0)
}

/// The second check of `id`, a client's, which the caller's transaction has just inserted a
/// document under: refused if something took it between `check_client_id_in` and the
/// insert, as a purge that retired it and committed while the insert waited on its row.
/// Under READ COMMITTED this later statement sees that commit. The new row is one holder.
pub async fn claim_client_id_in(tx: &mut PgConnection, id: Uuid) -> Result<(), DbError> {
    let holders = id_holders(tx, id).await?;
    refuse_taken(id, holders > 1)
}

/// How many of `retired_ids`, `collections` and `documents` hold `id`. All three are read
/// every time, nil and max too, so no kind of taken id costs less time than another.
async fn id_holders(conn: &mut PgConnection, id: Uuid) -> Result<i64, DbError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT (SELECT count(*) FROM retired_ids WHERE id = $1)
                + (SELECT count(*) FROM collections WHERE id = $1)
                + (SELECT count(*) FROM documents WHERE id = $1) AS "holders!""#,
        id,
    )
    .fetch_one(&mut *conn)
    .await?)
}

fn refuse_taken(id: Uuid, held: bool) -> Result<(), DbError> {
    if held || id.is_nil() || id.is_max() {
        Err(DbError::IdTaken)
    } else {
        Ok(())
    }
}

/// `e`, from inserting a document under a client's id: a clash on the primary key means
/// the id is taken, like every other way it can be.
pub fn clash_is_taken(e: DbError) -> DbError {
    match e {
        DbError::UniqueViolation(c) if c == "documents_pkey" => DbError::IdTaken,
        e => e,
    }
}

/// Locks the collection row for the rest of the transaction (shared with other writers,
/// exclusive with schema changes) and confirms nobody changed its fields meanwhile.
pub(crate) async fn check_schema(
    conn: &mut PgConnection,
    collection_id: Uuid,
    schema_version: i32,
) -> Result<(), DbError> {
    let current = sqlx::query_scalar!(
        "SELECT schema_version FROM collections WHERE id = $1 FOR KEY SHARE",
        collection_id,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(DbError::NotFound)?;
    if current == schema_version {
        Ok(())
    } else {
        Err(DbError::SchemaChanged(crate::SchemaAt {
            collection: collection_id,
            version: schema_version,
        }))
    }
}

/// Live document `id`, as its `copy`. A published read never finds one that's unpublished.
pub async fn get<'e>(
    conn: impl sqlx::PgExecutor<'e>,
    collection_id: Uuid,
    id: Uuid,
    copy: DocCopy,
) -> Result<Document, DbError> {
    sqlx::query_as!(
        Document,
        // `status_expr` in query.rs: a draft with a publish pending is `scheduled`.
        r#"SELECT id, CASE WHEN status = 'draft' AND id IN (SELECT document_id FROM jobs
                      WHERE tenant_id = $1 AND kind = 'publish'
                        AND state IN ('queued', 'running'))
                  THEN 'scheduled' ELSE status END AS "status!", created_at,
                  CASE WHEN $4 THEN updated_at ELSE published_updated_at END AS "updated_at!",
                  CASE WHEN draft IS NOT NULL THEN published_at END AS published_at, deleted_at,
                  CASE WHEN $4 THEN draft ELSE published END AS "data!: Json<Map<String, Value>>"
           FROM documents
           WHERE tenant_id = $1 AND collection_id = $2 AND id = $3 AND deleted_at IS NULL
             AND CASE WHEN $4 THEN draft IS NOT NULL ELSE published IS NOT NULL END"#,
        DEFAULT_TENANT,
        collection_id,
        id,
        copy == DocCopy::Draft,
    )
    .fetch_optional(conn)
    .await?
    .ok_or(DbError::NotFound)
}

/// The top-level `keys` of each live document of `ids` in `collection_id` that has a
/// `copy`, by id: the part of what an update to it would replace that the caller needs.
pub async fn data_many(
    pool: &PgPool,
    collection_id: Uuid,
    ids: &[Uuid],
    copy: DocCopy,
    keys: &[String],
) -> Result<Vec<(Uuid, Map<String, Value>)>, DbError> {
    let rows: Vec<(Uuid, Json<Map<String, Value>>)> = sqlx::query_as(
        "SELECT id, COALESCE((SELECT jsonb_object_agg(k, v)
                              FROM jsonb_each(CASE WHEN $4 THEN draft ELSE published END) AS e(k, v)
                              WHERE k = ANY($5)), '{}'::jsonb)
         FROM documents
         WHERE tenant_id = $1 AND collection_id = $2 AND id = ANY($3) AND deleted_at IS NULL
           AND CASE WHEN $4 THEN draft IS NOT NULL ELSE published IS NOT NULL END",
    )
    .bind(DEFAULT_TENANT)
    .bind(collection_id)
    .bind(ids)
    .bind(copy == DocCopy::Draft)
    .bind(keys)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, Json(data))| (id, data))
        .collect())
}

/// Live published documents with these IDs, from any collection, paired with their
/// collection ID.
pub async fn get_many(pool: &PgPool, ids: &[Uuid]) -> Result<Vec<(Uuid, Document)>, DbError> {
    let rows = sqlx::query!(
        r#"SELECT id, collection_id, status, created_at, published_updated_at AS updated_at,
                  CASE WHEN draft IS NOT NULL THEN published_at END AS published_at,
                  published AS "data!: Json<Map<String, Value>>"
           FROM documents
           WHERE tenant_id = $1 AND id = ANY($2) AND deleted_at IS NULL
             AND published IS NOT NULL"#,
        DEFAULT_TENANT,
        ids,
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let doc = Document {
                id: r.id,
                status: r.status,
                created_at: r.created_at,
                updated_at: r.updated_at,
                published_at: r.published_at,
                deleted_at: None,
                data: r.data,
            };
            (r.collection_id, doc)
        })
        .collect())
}

/// Locks the document, passes its current data to `apply`, and stores what `apply` returns.
pub async fn update<E: From<DbError>>(
    pool: &PgPool,
    collection_id: Uuid,
    schema_version: i32,
    id: Uuid,
    apply: impl FnOnce(&Map<String, Value>) -> Result<Prepared, E>,
) -> Result<Document, E> {
    update_as(pool, collection_id, schema_version, id, None, None, apply).await
}

/// `update`, as `actor`: recorded as the last editor, and refused with `NotOwner` when they
/// may only change their own documents and this isn't one. With a `guard`, the stored
/// document must match it, checked on the locked row, or the update is `Forbidden`.
pub async fn update_as<E: From<DbError>>(
    pool: &PgPool,
    collection_id: Uuid,
    schema_version: i32,
    id: Uuid,
    actor: Option<Actor>,
    guard: Option<&Filter>,
    apply: impl FnOnce(&Map<String, Value>) -> Result<Prepared, E>,
) -> Result<Document, E> {
    in_tx(pool, async |tx| {
        let doc = update_in(
            tx,
            collection_id,
            schema_version,
            id,
            DocCopy::Published,
            actor,
            guard,
            apply,
        )
        .await?;
        Ok(End::Commit(doc))
    })
    .await
}

/// `update_as` of `copy`, inside the caller's transaction, so other changes can commit
/// with it. `apply` sees that copy, and `guard` judges it; a document without it is
/// `NotFound`.
#[allow(clippy::too_many_arguments)] // `update_as`'s, plus the transaction and the copy
pub async fn update_in<E: From<DbError>>(
    tx: &mut PgConnection,
    collection_id: Uuid,
    schema_version: i32,
    id: Uuid,
    copy: DocCopy,
    actor: Option<Actor>,
    guard: Option<&Filter>,
    apply: impl FnOnce(&Map<String, Value>) -> Result<Prepared, E>,
) -> Result<Document, E> {
    update_any_in(
        tx,
        collection_id,
        schema_version,
        id,
        copy,
        false,
        actor,
        guard,
        apply,
    )
    .await
}

/// `update_in` of a document in the trash when `trashed`, which stays there: how a
/// folder's deletion moves what's trashed in it along with the rest.
#[allow(clippy::too_many_arguments)] // `update_in`'s, plus where the document is
pub async fn update_any_in<E: From<DbError>>(
    tx: &mut PgConnection,
    collection_id: Uuid,
    schema_version: i32,
    id: Uuid,
    copy: DocCopy,
    trashed: bool,
    actor: Option<Actor>,
    guard: Option<&Filter>,
    apply: impl FnOnce(&Map<String, Value>) -> Result<Prepared, E>,
) -> Result<Document, E> {
    check_schema(&mut *tx, collection_id, schema_version).await?;
    let draft = copy == DocCopy::Draft;
    let current = sqlx::query!(
        r#"SELECT CASE WHEN $4 THEN draft ELSE published END AS "data!: Json<Map<String, Value>>",
                  created_by, CASE WHEN $4 THEN draft_file ELSE published_file END AS file
           FROM documents
           WHERE tenant_id = $1 AND collection_id = $2 AND id = $3
             AND (deleted_at IS NOT NULL) = $5
             AND CASE WHEN $4 THEN draft ELSE published END IS NOT NULL
           FOR NO KEY UPDATE"#,
        DEFAULT_TENANT,
        collection_id,
        id,
        draft,
        trashed,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(DbError::from)?
    .ok_or(DbError::NotFound)?;
    if let Some(a) = actor
        && a.own_only
        && current.created_by != Some(a.id)
    {
        return Err(DbError::NotOwner.into());
    }
    check_guard(&mut *tx, id, copy, guard).await?;
    let next = apply(&current.data.0)?;
    let file = next
        .file
        .apply(&mut *tx, collection_id, current.file)
        .await?;
    let filled = with_filled_sizes(&mut *tx, next.file, &next.data).await?;
    let doc = sqlx::query_as!(
        Document,
        r#"UPDATE documents
           SET published = CASE WHEN $6 THEN published ELSE $4::jsonb END,
               draft = CASE WHEN $6 THEN $4::jsonb ELSE draft END,
               published_file = CASE WHEN $6 THEN published_file ELSE $7::uuid END,
               draft_file = CASE WHEN $6 THEN $7::uuid ELSE draft_file END,
               published_updated_at = CASE WHEN $6 THEN published_updated_at ELSE now() END,
               updated_at = now(), updated_by = COALESCE($5, updated_by)
           WHERE tenant_id = $1 AND collection_id = $2 AND id = $3
           RETURNING id, CASE WHEN status = 'draft' AND id IN (SELECT document_id FROM jobs
                      WHERE tenant_id = $1 AND kind = 'publish'
                        AND state IN ('queued', 'running'))
                  THEN 'scheduled' ELSE status END AS "status!",
                     created_at, updated_at,
                     CASE WHEN draft IS NOT NULL THEN published_at END AS published_at, deleted_at,
                     CASE WHEN $6 THEN draft ELSE published END AS "data!: Json<Map<String, Value>>""#,
        DEFAULT_TENANT,
        collection_id,
        id,
        Json(filled.as_ref().unwrap_or(&next.data)) as _,
        actor.map(|a| a.id),
        draft,
        file,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(map_unique)?;
    sync_relations(&mut *tx, id, copy, &next.relations).await?;
    release_old(&mut *tx, current.file, file).await?;
    Ok(doc)
}

/// Marks live document `id` of collection `collection_id` as changed now, both copies'
/// times, without touching its data or recording a version: how a change kept outside
/// the document, such as a user's role, shows in the `updatedAt` a client compares.
pub async fn touch_in(tx: &mut PgConnection, collection_id: Uuid, id: Uuid) -> Result<(), DbError> {
    sqlx::query!(
        "UPDATE documents SET updated_at = now(), published_updated_at = now()
         WHERE tenant_id = $1 AND collection_id = $2 AND id = $3 AND deleted_at IS NULL",
        DEFAULT_TENANT,
        collection_id,
        id,
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Locks live document `id` of collection `collection_id` for a write inside `tx`, and
/// returns its `copy`: `NotFound` without that copy, `Forbidden` unless that copy matches
/// `guard` and, with an `owner`, they created it. The collection is locked first, as every
/// write locks it, and must still be at `schema_version`. Publishing locks the draft this
/// way.
pub async fn lock_in(
    tx: &mut PgConnection,
    collection_id: Uuid,
    schema_version: i32,
    id: Uuid,
    copy: DocCopy,
    guard: Option<&Filter>,
    owner: Option<Uuid>,
) -> Result<Map<String, Value>, DbError> {
    let (data, ..) =
        lock_with_time_in(tx, collection_id, schema_version, id, copy, guard, owner).await?;
    Ok(data)
}

/// `lock_in`, with when that copy last changed, who created the document, and whether
/// the draft holds another file than the published copy.
pub async fn lock_with_time_in(
    tx: &mut PgConnection,
    collection_id: Uuid,
    schema_version: i32,
    id: Uuid,
    copy: DocCopy,
    guard: Option<&Filter>,
    owner: Option<Uuid>,
) -> Result<(Map<String, Value>, OffsetDateTime, Option<Uuid>, bool), DbError> {
    check_schema(&mut *tx, collection_id, schema_version).await?;
    let row = sqlx::query!(
        r#"SELECT CASE WHEN $4 THEN draft ELSE published END AS "data!: Json<Map<String, Value>>",
                  CASE WHEN $4 THEN updated_at ELSE published_updated_at END AS "updated_at!",
                  created_by,
                  draft_file IS DISTINCT FROM published_file AS "other_file!"
           FROM documents
           WHERE tenant_id = $1 AND collection_id = $2 AND id = $3 AND deleted_at IS NULL
             AND CASE WHEN $4 THEN draft ELSE published END IS NOT NULL
           FOR NO KEY UPDATE"#,
        DEFAULT_TENANT,
        collection_id,
        id,
        copy == DocCopy::Draft,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(DbError::NotFound)?;
    if owner.is_some_and(|o| row.created_by != Some(o)) {
        return Err(DbError::Forbidden);
    }
    check_guard(&mut *tx, id, copy, guard).await?;
    Ok((row.data.0, row.updated_at, row.created_by, row.other_file))
}

/// Publishes document `id` of `c`, a collection with drafts, inside `tx`: `doc` (the
/// stored draft and its links when `None`) becomes the published copy, the status
/// `published` and `published_at` now, and a `published` version is recorded. The
/// published copy takes `doc`'s file, or the draft's when it keeps it, and the file it
/// held before is released. The caller has locked the row with `lock_in`, which also
/// checked the schema, and validated what's published. A unique clash is a
/// `UniqueViolation`; a link to a document that's gone, a `Validation` error.
pub async fn publish_in(
    tx: &mut PgConnection,
    c: &Collection,
    id: Uuid,
    doc: Option<&Prepared>,
    by: Option<Uuid>,
) -> Result<Document, DbError> {
    let held = sqlx::query!(
        "SELECT published_file, draft_file FROM documents
         WHERE tenant_id = $1 AND collection_id = $2 AND id = $3 AND deleted_at IS NULL
           AND draft IS NOT NULL",
        DEFAULT_TENANT,
        c.id,
        id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(DbError::NotFound)?;
    let change = doc.map_or(FileChange::Keep, |d| d.file);
    // The published copy's file is the one replaced: all of them at once, in ID order.
    let set = change.taken();
    crate::files::lock_in(tx, &[held.published_file, held.draft_file, set]).await?;
    let file = change.apply(&mut *tx, c.id, held.draft_file).await?;
    let filled = match doc {
        Some(d) => with_filled_sizes(&mut *tx, change, &d.data).await?,
        None => None,
    };
    let published = sqlx::query_as!(
        Document,
        r#"UPDATE documents
           SET published = COALESCE($4::jsonb, draft), status = 'published',
               published_file = $6,
               published_at = now(), published_updated_at = now(), updated_at = now(),
               updated_by = COALESCE($5, updated_by)
           WHERE tenant_id = $1 AND collection_id = $2 AND id = $3 AND deleted_at IS NULL
             AND draft IS NOT NULL
           RETURNING id, status, created_at, updated_at, published_at, deleted_at,
                     published AS "data!: Json<Map<String, Value>>""#,
        DEFAULT_TENANT,
        c.id,
        id,
        doc.map(|d| Json(filled.as_ref().unwrap_or(&d.data))) as _,
        by,
        file,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_unique)?
    .ok_or(DbError::NotFound)?;
    match doc {
        Some(doc) => sync_relations(&mut *tx, id, DocCopy::Published, &doc.relations).await?,
        None => {
            sqlx::query!(
                "DELETE FROM relations WHERE from_doc = $1 AND copy = 'published'",
                id
            )
            .execute(&mut *tx)
            .await?;
            sqlx::query!(
                "INSERT INTO relations (tenant_id, from_doc, copy, field_path, to_doc)
                 SELECT tenant_id, from_doc, 'published', field_path, to_doc FROM relations
                 WHERE from_doc = $1 AND copy = 'draft'",
                id
            )
            .execute(&mut *tx)
            .await?;
        }
    }
    // Drafts imply versions, so a collection that publishes always keeps a history to add to.
    crate::versions::record_version(tx, id, c, DocCopy::Published, &published.data.0, by).await?;
    release_old(tx, held.published_file, file).await?;
    Ok(published)
}

/// Takes document `id` of `c` off the site inside `tx`: no published copy or links, status
/// `draft`, never published as far as reads tell. The draft stays as it is, and documents
/// that link here keep their links; the published copy's file is released. The caller has
/// locked the row (`lock_in`), and its share links are deleted here too; `read` and
/// `populate` tokens stay. A mint waiting on that lock inserts after this delete and its
/// link lives, as one minted a moment after the unpublish would. Returns the draft. One that isn't published is `Refused`, and nothing is
/// written.
pub async fn unpublish_in(
    tx: &mut PgConnection,
    c: &Collection,
    id: Uuid,
    by: Option<Uuid>,
) -> Result<Document, DbError> {
    let held = sqlx::query!(
        r#"SELECT published IS NOT NULL AS "published!", published_file FROM documents
           WHERE tenant_id = $1 AND collection_id = $2 AND id = $3 AND deleted_at IS NULL
             AND draft IS NOT NULL"#,
        DEFAULT_TENANT,
        c.id,
        id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(DbError::NotFound)?;
    if !held.published {
        return Err(DbError::Refused(format!("`{id}` isn't published")));
    }
    let draft = sqlx::query_as!(
        Document,
        r#"UPDATE documents
           SET published = NULL, published_file = NULL, status = 'draft', published_at = NULL,
               updated_at = now(), updated_by = COALESCE($4, updated_by)
           WHERE tenant_id = $1 AND collection_id = $2 AND id = $3 AND deleted_at IS NULL
             AND draft IS NOT NULL
           RETURNING id, status, created_at, updated_at, published_at, deleted_at,
                     draft AS "data!: Json<Map<String, Value>>""#,
        DEFAULT_TENANT,
        c.id,
        id,
        by,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(DbError::NotFound)?;
    sqlx::query!(
        "DELETE FROM relations WHERE from_doc = $1 AND copy = 'published'",
        id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM preview_tokens WHERE collection_id = $1 AND document_id = $2 AND scope = 'share'",
        c.id,
        id,
    )
    .execute(&mut *tx)
    .await?;
    release_old(tx, held.published_file, None).await?;
    Ok(draft)
}

/// Soft delete, to the trash (`restore_in`, `purge_in`). Refused while other live
/// documents link here.
pub async fn delete(pool: &PgPool, collection_id: Uuid, id: Uuid) -> Result<(), DbError> {
    delete_as(pool, collection_id, id, None, None, DocCopy::Published).await
}

/// `delete`, as `actor` and under `guard` (see `update_as`), which judges `copy`. Deleting
/// a user also wipes their login and ends their sessions and keys, and is refused when
/// they're the last Admin, and any scheduled publish or unpublish of it is cancelled, all
/// in the same transaction.
pub async fn delete_as(
    pool: &PgPool,
    collection_id: Uuid,
    id: Uuid,
    actor: Option<Actor>,
    guard: Option<&Filter>,
    copy: DocCopy,
) -> Result<(), DbError> {
    in_tx(pool, async |tx| {
        delete_in(tx, collection_id, id, actor, guard, copy).await?;
        Ok(End::Commit(()))
    })
    .await
}

/// Locks document `id`'s row as `delete_in` does, so the caller can read what's ordered after
/// it (its `doc_locks` row) before `delete_in` changes it. A row not there is left for
/// `delete_in` to answer.
pub async fn lock_for_delete_in(
    tx: &mut PgConnection,
    collection_id: Uuid,
    id: Uuid,
) -> Result<(), DbError> {
    sqlx::query!(
        r#"SELECT 1 AS "one!" FROM documents
           WHERE tenant_id = $1 AND collection_id = $2 AND id = $3 AND deleted_at IS NULL
           FOR UPDATE"#,
        DEFAULT_TENANT,
        collection_id,
        id,
    )
    .fetch_optional(&mut *tx)
    .await?;
    Ok(())
}

/// `delete_as`, inside the caller's transaction, so other changes can commit with it. Every
/// preview token of the document goes with it, share links included, and its lock.
pub async fn delete_in(
    tx: &mut PgConnection,
    collection_id: Uuid,
    id: Uuid,
    actor: Option<Actor>,
    guard: Option<&Filter>,
    copy: DocCopy,
) -> Result<(), DbError> {
    // Lock first, so a concurrent write can't add a link between the check and the delete.
    let created_by = sqlx::query_scalar!(
        r#"SELECT created_by FROM documents
           WHERE tenant_id = $1 AND collection_id = $2 AND id = $3 AND deleted_at IS NULL
           FOR UPDATE"#,
        DEFAULT_TENANT,
        collection_id,
        id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(DbError::NotFound)?;
    if let Some(a) = actor
        && a.own_only
        && created_by != Some(a.id)
    {
        return Err(DbError::NotOwner);
    }
    check_guard(&mut *tx, id, copy, guard).await?;
    // A link from either copy counts: a draft may be published later.
    let linked = sqlx::query_scalar!(
        r#"SELECT count(DISTINCT r.from_doc) AS "n!" FROM relations r
           JOIN documents d ON d.id = r.from_doc
           WHERE r.to_doc = $1 AND r.from_doc <> $1 AND d.deleted_at IS NULL"#,
        id,
    )
    .fetch_one(&mut *tx)
    .await?;
    if linked > 0 {
        return Err(DbError::Referenced(linked));
    }
    crate::auth::before_removing(&mut *tx, id).await?;
    sqlx::query!(
        "UPDATE documents SET deleted_at = now(), updated_by = COALESCE($2, updated_by) WHERE id = $1",
        id,
        actor.map(|a| a.id),
    )
    .execute(&mut *tx)
    .await?;
    delete_preview_tokens(&mut *tx, collection_id, &[id]).await?;
    // Nothing scheduled for it runs from the trash; the jobs' cascade only covers a purge.
    for kind in ["publish", "unpublish"] {
        crate::jobs::cancel(&mut *tx, &format!("{kind}:{id}")).await?;
    }
    // Nobody edits a document in the trash. `doc_locks` has no key to `documents`, so its
    // lock goes here, after the document's row lock, the order every write takes them in.
    sqlx::query!(
        "DELETE FROM doc_locks l USING collections c
         WHERE l.tenant_id = $1 AND c.tenant_id = $1 AND c.id = $2
           AND l.collection = c.slug AND l.doc_id = $3",
        DEFAULT_TENANT,
        collection_id,
        id,
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Both stored copies of trashed document `id` of `collection_id`, the draft then the
/// published copy. The caller has locked it (`query::lock_trash_in`).
pub async fn trashed_in(
    conn: &mut PgConnection,
    collection_id: Uuid,
    id: Uuid,
) -> Result<(Option<Map<String, Value>>, Option<Map<String, Value>>), DbError> {
    let row = sqlx::query!(
        r#"SELECT draft AS "draft: Json<Map<String, Value>>",
                  published AS "published: Json<Map<String, Value>>"
           FROM documents
           WHERE tenant_id = $1 AND collection_id = $2 AND id = $3 AND deleted_at IS NOT NULL"#,
        DEFAULT_TENANT,
        collection_id,
        id,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(DbError::NotFound)?;
    Ok((row.draft.map(|d| d.0), row.published.map(|d| d.0)))
}

/// `errors` about `copy` of a document of `c`, saying which copy when `c` has two: a
/// restore checks both.
pub fn copy_errors(c: &Collection, copy: DocCopy, errors: Vec<FieldError>) -> Vec<FieldError> {
    if !c.schema.drafts() {
        return errors;
    }
    let which = copy_name(copy);
    errors
        .into_iter()
        .map(|e| FieldError {
            message: format!("{which}: {}", e.message),
            ..e
        })
        .collect()
}

fn copy_name(copy: DocCopy) -> &'static str {
    match copy {
        DocCopy::Draft => "the draft",
        DocCopy::Published => "the published copy",
    }
}

/// Whether `message` is [`MISSING_LINK`], bare or said of one copy by [`copy_errors`].
pub fn is_missing_link(message: &str) -> bool {
    let of_copy = |copy| {
        message
            .strip_prefix(copy_name(copy))
            .and_then(|m| m.strip_prefix(": "))
    };
    [
        Some(message),
        of_copy(DocCopy::Draft),
        of_copy(DocCopy::Published),
    ]
    .contains(&Some(MISSING_LINK))
}

/// Takes trashed document `id` of `c` out of the trash inside `tx`: each of `prepared`,
/// validated against the current schema, replaces its copy and re-syncs that copy's links,
/// so a link to a document that's gone or in the trash is a `Validation` error at its path
/// (both copies' errors, each saying its copy). A unique clash with a live document is a
/// `UniqueViolation`. A file whose name another live document took meanwhile is renumbered
/// as `files::reserve` numbers, its `filename` changing with it. The caller has locked it
/// (`query::lock_trash_in`) and passes every copy it has. Returns the copy a write to `c`
/// changes (the draft, with drafts), and the files renamed, whose sizes' objects the
/// caller moves before it commits. No preview token survives it: none could be minted in
/// the trash, and any that somehow was is deleted.
pub async fn restore_in(
    tx: &mut PgConnection,
    c: &Collection,
    id: Uuid,
    prepared: &[(DocCopy, Prepared)],
    by: Option<Uuid>,
) -> Result<(Document, Vec<crate::files::Renamed>), DbError> {
    // Lock order: the document (by the caller), then every link target in id order, and
    // only then are its link rows replaced. A purge locks its targets FOR UPDATE, then
    // deletes the rows linking them; taking the targets before touching those rows means a
    // restore waits on the purge (and then finds the target gone) instead of deadlocking.
    let mut targets: Vec<Uuid> = prepared
        .iter()
        .flat_map(|(_, p)| p.relations.iter().map(|r| r.id))
        .collect();
    targets.sort_unstable();
    targets.dedup();
    if !targets.is_empty() {
        sqlx::query!(
            "SELECT id FROM documents WHERE tenant_id = $1 AND id = ANY($2) AND deleted_at IS NULL
             ORDER BY id FOR KEY SHARE",
            DEFAULT_TENANT,
            &targets,
        )
        .fetch_all(&mut *tx)
        .await?;
    }
    let data = |copy| {
        prepared
            .iter()
            .find(|(c, _)| *c == copy)
            .map(|(_, p)| Json(&p.data))
    };
    let doc = sqlx::query_as!(
        Document,
        r#"UPDATE documents
           SET published = COALESCE($4::jsonb, published), draft = COALESCE($5::jsonb, draft),
               published_updated_at = CASE WHEN $4::jsonb IS NULL THEN published_updated_at ELSE now() END,
               deleted_at = NULL, updated_at = now(), updated_by = COALESCE($6, updated_by)
           WHERE tenant_id = $1 AND collection_id = $2 AND id = $3 AND deleted_at IS NOT NULL
           RETURNING id, status, created_at, updated_at,
                     CASE WHEN draft IS NOT NULL THEN published_at END AS published_at, deleted_at,
                     CASE WHEN $7 THEN draft ELSE published END AS "data!: Json<Map<String, Value>>""#,
        DEFAULT_TENANT,
        c.id,
        id,
        data(DocCopy::Published) as _,
        data(DocCopy::Draft) as _,
        by,
        c.schema.drafts(),
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(map_unique)?
    .ok_or(DbError::NotFound)?;
    delete_preview_tokens(&mut *tx, c.id, &[id]).await?;
    let mut errors = Vec::new();
    for (copy, p) in prepared {
        match sync_relations(&mut *tx, id, *copy, &p.relations).await {
            Err(DbError::Validation(e)) => errors.extend(copy_errors(c, *copy, e)),
            other => other?,
        }
    }
    if !errors.is_empty() {
        return Err(DbError::Validation(errors));
    }
    let renamed = crate::files::renumber_in(tx, id).await?;
    if !renamed.is_empty() {
        let data = sqlx::query_scalar!(
            r#"SELECT CASE WHEN $2 THEN draft ELSE published END AS "data!: Json<Map<String, Value>>"
               FROM documents WHERE id = $1"#,
            id,
            c.schema.drafts(),
        )
        .fetch_one(&mut *tx)
        .await?;
        return Ok((Document { data, ..doc }, renamed));
    }
    Ok((doc, renamed))
}

/// Deletes the trashed documents of `collection_id` among `ids` for good inside `tx`,
/// with their versions and jobs, and returns how many went. The files they and their
/// versions held are released, and every preview token of theirs deleted. Links to them
/// from other trashed documents go first; a restore of those then says the link's target
/// is gone. The caller has locked them (`query::lock_trash_in`).
pub async fn purge_in(
    tx: &mut PgConnection,
    collection_id: Uuid,
    ids: &[Uuid],
) -> Result<u64, DbError> {
    // Only trashed documents' links: a live one can't link here (`sync_relations` refuses
    // a trashed target), and if one somehow did, its link's foreign key stops the purge.
    sqlx::query!(
        "DELETE FROM relations r USING documents d, documents f
         WHERE r.to_doc = d.id AND d.tenant_id = $1 AND d.collection_id = $2
           AND d.id = ANY($3) AND d.deleted_at IS NOT NULL
           AND f.id = r.from_doc AND f.deleted_at IS NOT NULL",
        DEFAULT_TENANT,
        collection_id,
        ids,
    )
    .execute(&mut *tx)
    .await?;
    let held: Vec<Uuid> = sqlx::query_scalar!(
        r#"SELECT f AS "f!" FROM documents d,
                  unnest(ARRAY[d.published_file, d.draft_file]
                         || ARRAY(SELECT v.file_id FROM versions v WHERE v.document_id = d.id)) AS f
           WHERE d.tenant_id = $1 AND d.collection_id = $2 AND d.id = ANY($3)
             AND d.deleted_at IS NOT NULL AND f IS NOT NULL"#,
        DEFAULT_TENANT,
        collection_id,
        ids,
    )
    .fetch_all(&mut *tx)
    .await?;
    let purged = sqlx::query_scalar!(
        "DELETE FROM documents
         WHERE tenant_id = $1 AND collection_id = $2 AND id = ANY($3) AND deleted_at IS NOT NULL
         RETURNING id",
        DEFAULT_TENANT,
        collection_id,
        ids,
    )
    .fetch_all(&mut *tx)
    .await?;
    // `doc_locks` has no key to `documents`; only purged ids, so a live one named keeps its lock.
    sqlx::query!(
        "DELETE FROM doc_locks l USING collections c
         WHERE l.tenant_id = $1 AND c.tenant_id = $1 AND c.id = $2
           AND l.collection = c.slug AND l.doc_id = ANY($3)",
        DEFAULT_TENANT,
        collection_id,
        &purged,
    )
    .execute(&mut *tx)
    .await?;
    delete_preview_tokens(&mut *tx, collection_id, &purged).await?;
    crate::files::release_in(tx, &held).await?;
    Ok(purged.len() as u64)
}

/// Deletes every preview token, of every scope, of documents `ids` of `collection_id`.
async fn delete_preview_tokens(
    conn: &mut PgConnection,
    collection_id: Uuid,
    ids: &[Uuid],
) -> Result<(), DbError> {
    sqlx::query!(
        "DELETE FROM preview_tokens WHERE collection_id = $1 AND document_id = ANY($2)",
        collection_id,
        ids,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Refuses the write unless the locked document's `copy` matches `guard`.
async fn check_guard(
    conn: &mut PgConnection,
    id: Uuid,
    copy: DocCopy,
    guard: Option<&Filter>,
) -> Result<(), DbError> {
    match guard {
        Some(f) if !crate::query::matches(conn, id, copy, f).await? => Err(DbError::Forbidden),
        _ => Ok(()),
    }
}

/// What a link to no document (in its collection) is told.
pub const MISSING_LINK: &str = "doesn't match any document in the related collection";

/// Checks every link points at a live document in the expected collection, then replaces
/// the document's rows in `relations` for `copy`. Targets are key-share locked: that blocks
/// a concurrent delete (which takes FOR UPDATE) but not an ordinary save (FOR NO KEY
/// UPDATE), so two documents linking to each other can be saved at the same time without
/// deadlock.
pub(crate) async fn sync_relations(
    conn: &mut PgConnection,
    from_doc: Uuid,
    copy: DocCopy,
    relations: &[Relation],
) -> Result<(), DbError> {
    sqlx::query!(
        "DELETE FROM relations WHERE from_doc = $1 AND copy = $2",
        from_doc,
        copy.as_str(),
    )
    .execute(&mut *conn)
    .await?;
    if relations.is_empty() {
        return Ok(());
    }
    let ids: Vec<Uuid> = relations.iter().map(|r| r.id).collect();
    let collections: Vec<Uuid> = relations.iter().map(|r| r.collection_id).collect();
    let found: std::collections::HashSet<(Uuid, Uuid)> = sqlx::query!(
        r#"SELECT d.id, d.collection_id FROM documents d
           JOIN unnest($1::uuid[], $2::uuid[]) AS t(id, collection_id)
             ON d.id = t.id AND d.collection_id = t.collection_id
           WHERE d.tenant_id = $3 AND d.deleted_at IS NULL
           FOR KEY SHARE OF d"#,
        &ids,
        &collections,
        DEFAULT_TENANT,
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|row| (row.id, row.collection_id))
    .collect();
    // Check the pair, not just the ID: a correct link elsewhere in the document must not
    // vouch for a link that names the wrong collection for the same ID. Looked up in a set:
    // a document may hold as many links as its body has room for.
    // Every one is named, no more than the links themselves: which the caller may see,
    // and so what counts toward the cap, is the API's to judge (`visible_errors`).
    let missing: Vec<FieldError> = relations
        .iter()
        .filter(|r| !found.contains(&(r.id, r.collection_id)))
        .map(|r| FieldError {
            path: r.at.clone(),
            message: MISSING_LINK.into(),
        })
        .collect();
    if !missing.is_empty() {
        return Err(DbError::Validation(missing));
    }
    let paths: Vec<String> = relations.iter().map(|r| r.path.clone()).collect();
    sqlx::query!(
        "INSERT INTO relations (tenant_id, from_doc, copy, field_path, to_doc)
         SELECT $1, $2, $3, path, id FROM unnest($4::text[], $5::uuid[]) AS t(path, id)",
        DEFAULT_TENANT,
        from_doc,
        copy.as_str(),
        &paths,
        &ids,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}
