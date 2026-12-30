//! Changing a collection's fields after it has documents.
//!
//! One code path runs in two modes. Preview scans every document against the new fields
//! and rolls back. Apply does the same scan, decides, then rewrites every document,
//! re-syncs links, and stores the new schema, all in one transaction that holds the
//! collection row `FOR UPDATE`, so no document write can interleave.
//!
//! A shared block has no documents. Changing one changes every schema that reaches it,
//! directly or through other shared blocks, so each of those runs the same passes in the
//! same transaction. Several schemas can be saved as one change (`apply_all`), which a
//! schema file uses: all of it goes in, or none.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool};
use tachyon_core::access::check_rules;
use tachyon_core::diff::{
    Change, LinkChange, Renames, SchemaDiff, diff, error_change_path, filter_before_renames,
    holds_value, is_under, migrate_document, old_path, relink,
};
use tachyon_core::query::{Readable, check_status, parse_filter_with};
use tachyon_core::validate::RelationRef;
use tachyon_core::validate::{MAX_ERRORS, Mode};
use tachyon_core::{
    CollectionKind, CollectionSchema, FieldError, SchemaError, relations, validate_document_in,
};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::collections::Collection;
use crate::documents::{DocCopy, Relation, sync_relations};
use crate::indexes::{Wanted, concurrently, existing_indexes, wanted_indexes};
use crate::query::get_many_matching;
use crate::{DEFAULT_TENANT, DbError, End, in_tx};

const BATCH: i64 = 500;
const MAX_EXAMPLES: usize = 5;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub diff: SchemaDiff,
    /// Live documents in the collection.
    pub documents: i64,
    /// Live documents that won't validate against the new fields.
    pub invalid: i64,
    pub examples: Vec<InvalidDocument>,
    /// Unique fields whose values aren't unique across live documents.
    pub duplicates: Vec<String>,
    pub needs_confirmation: bool,
    /// Live documents that lose a link because its collection is no longer allowed, in
    /// their published copy, their draft, or both.
    pub cleared: i64,
    /// For each change that can lose data, the live documents it costs, keyed by the path
    /// the change names: a removed field's or block type's documents holding a value, a
    /// retyped field's holding one the new type refuses, a retargeted link's holding a link
    /// the new targets refuse. A document counts once when its published copy, its draft,
    /// or both lose it. Two changes naming one path (`x` removed, and `y` renamed to `x`
    /// and retyped) add up under it. A shared block's are under `collections`.
    pub holding: BTreeMap<String, i64>,
    pub indexes: IndexChanges,
    /// Versions the change deletes: those past a lowered `maxVersions`, or every one when
    /// `versions` goes. A version a pending job holds is kept.
    pub pruned: i64,
    /// Documents holding files, trashed ones and those only a version of holds included,
    /// when the collection stops holding files: their files are removed.
    pub holding_files: i64,
    /// File names documents would share under a narrower `filenameCompoundIndex`, at most
    /// 10: the change is refused while there are any.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub name_clashes: Vec<String>,
    /// For a shared block: the change in each schema that names it, by slug.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub collections: BTreeMap<String, Preview>,
    /// For each field the change gives a read rule that a stored slug was made from, the
    /// live documents holding a slug, which keep it: the change doesn't rewrite them.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub slug_copies: BTreeMap<String, i64>,
}

/// What a confirmation prompt is actually about: data the change costs, old versions it
/// deletes, or both. A lowered `maxVersions` costs neither fields nor documents.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfirmationScope {
    /// Fields go or change type, or live documents stop validating.
    pub fields: bool,
    /// Old document versions the change deletes.
    pub versions: i64,
    /// Documents whose files the change removes, as a collection stops holding files.
    pub files: i64,
    /// Live documents keeping a slug copied from a field the change gives a read rule, by
    /// that field (`Preview::slug_copies`).
    pub slug_copies: BTreeMap<String, i64>,
}

impl ConfirmationScope {
    /// Both scopes in one: either of them asking for data means asking.
    pub fn combine(mut self, other: Self) -> Self {
        for (field, n) in other.slug_copies {
            *self.slug_copies.entry(field).or_default() += n;
        }
        Self {
            fields: self.fields || other.fields,
            versions: self.versions + other.versions,
            files: self.files + other.files,
            slug_copies: self.slug_copies,
        }
    }

    /// The clause naming the cost, without the sentence that tells the caller how to go on.
    pub fn what(&self) -> String {
        const FIELDS: &str =
            "This change removes or retypes fields, or leaves documents that won't validate";
        let rest = match (self.fields, self.versions) {
            (true, 0) => format!("{FIELDS}."),
            (false, 0) => "This change needs confirmation.".to_owned(),
            (true, n) => format!("{FIELDS}, and deletes {n} old {}.", versions(n)),
            (false, n) => format!("This change deletes {n} old {}.", versions(n)),
        };
        let rest = match self.files {
            0 => rest,
            1 => format!("1 document holds files; they'll be removed. {rest}"),
            n => format!("{n} documents hold files; they'll be removed. {rest}"),
        };
        let slugs = self.slug_copies.iter().map(|(field, n)| {
            let held = match n {
                1 => "1 document already has a slug".to_owned(),
                n => format!("{n} documents already have slugs"),
            };
            format!(
                "{held} copied from {field}. The read rule doesn't change them: they stay visible to everyone who reads the slug until they're edited or cleared. "
            )
        });
        slugs.chain([rest]).collect()
    }
}

fn versions(n: i64) -> &'static str {
    if n == 1 { "version" } else { "versions" }
}

impl Preview {
    /// What confirming this change would actually cost. A shared block reports its schemas
    /// one level down, and their counts don't roll up into this preview's own.
    pub fn confirmation_scope(&self) -> ConfirmationScope {
        let mut scope = ConfirmationScope {
            fields: self.diff.is_destructive() || self.invalid > 0,
            versions: 0,
            files: self.holding_files,
            slug_copies: self.slug_copies.clone(),
        };
        if self.collections.is_empty() {
            scope.versions = self.pruned;
        } else {
            for part in self.collections.values() {
                scope = scope.combine(part.confirmation_scope());
            }
        }
        scope
    }
}

/// Indexes the change builds and drops, labelled like `title (unique)`.
#[derive(Debug, Clone, Default, Serialize)]
pub struct IndexChanges {
    pub create: Vec<String>,
    pub drop: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct InvalidDocument {
    pub id: Uuid,
    pub errors: Vec<FieldError>,
}

#[derive(Debug, thiserror::Error)]
pub enum ChangeError {
    #[error("collection not found")]
    NotFound,
    #[error("{0}")]
    Invalid(SchemaError),
    #[error("unique fields have duplicate values")]
    Duplicates(Box<Preview>),
    #[error("the change needs confirmation")]
    NeedsConfirmation(Box<Preview>),
    /// Turning drafts off would lose work that isn't published; no `confirm` overrides it.
    #[error("{0}")]
    PendingDrafts(String),
    /// A narrower `filenameCompoundIndex` would leave documents sharing these file names;
    /// no `confirm` overrides it.
    #[error("documents would share the file names {0:?}")]
    NameClashes(Vec<String>),
    /// The stored schema isn't at the version the caller last read: someone else changed
    /// it since. `label` is its plural label, made from the slug when it has none. Not
    /// under `Db`, whose errors a job retries: a stale change stays stale.
    #[error("{label} changed since it was read")]
    Stale { label: String },
    #[error(transparent)]
    Db(#[from] DbError),
}

impl From<sqlx::Error> for ChangeError {
    fn from(e: sqlx::Error) -> Self {
        Self::Db(e.into())
    }
}

/// One schema to save: a change to a stored one, or a new one when `new`.
pub struct Save<'a> {
    /// The stored schema it changes. A different `schema.slug` would rename it, which isn't
    /// supported.
    pub slug: &'a str,
    pub schema: &'a CollectionSchema,
    pub renames: &'a Renames,
    pub new: bool,
    /// The `schema_version` the caller last read, refused as stale when the stored row is
    /// at another; `None` doesn't check.
    pub version: Option<i32>,
    /// Whether the host allows `skipSafeFetch` (`[uploads] allow_skip_safe_fetch`). Off, a
    /// write that sets it to a value its locked stored row doesn't hold is refused; the
    /// stored value, sent back unchanged, passes. Helpers that build their own `Save` (such
    /// as `apply` and `create`) leave it off, so a caller is checked unless it opts in.
    pub allow_skip_safe_fetch: bool,
}

/// How a stale refusal names a schema, as the API names it: a collection by its plural
/// label, a global or shared block by its singular ("Cta changed since you opened it").
pub fn label_of(schema: &CollectionSchema) -> String {
    let labels = schema.labels_or_default();
    match schema.kind {
        CollectionKind::Collection => labels.plural,
        CollectionKind::Global | CollectionKind::Block => labels.singular,
    }
}

/// What a save did, or would do.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub collection: Collection,
    pub created: bool,
    pub preview: Preview,
}

pub async fn preview(
    pool: &PgPool,
    slug: &str,
    new: &CollectionSchema,
    renames: &Renames,
    version: Option<i32>,
) -> Result<Preview, ChangeError> {
    let save = Save {
        slug,
        schema: new,
        renames,
        new: false,
        version,
        allow_skip_safe_fetch: false,
    };
    let mut out = run(pool, &[save], None).await?;
    Ok(out.remove(0).preview)
}

pub async fn apply(
    pool: &PgPool,
    slug: &str,
    new: &CollectionSchema,
    renames: &Renames,
    confirm: bool,
    version: Option<i32>,
) -> Result<(Collection, Preview), ChangeError> {
    let save = Save {
        slug,
        schema: new,
        renames,
        new: false,
        version,
        allow_skip_safe_fetch: false,
    };
    let o = run(pool, &[save], Some(confirm)).await?.remove(0);
    Ok((o.collection, o.preview))
}

/// `apply`, in the caller's transaction, which it leaves open: commit it to keep the
/// change, or drop it to undo it, as after any error. A job uses this to mark itself done
/// in the transaction that holds its change, so a run that lost its job can't commit.
pub async fn apply_in(
    conn: &mut PgConnection,
    slug: &str,
    new: &CollectionSchema,
    renames: &Renames,
    confirm: bool,
    version: Option<i32>,
) -> Result<(Collection, Preview), ChangeError> {
    let save = Save {
        slug,
        schema: new,
        renames,
        new: false,
        version,
        allow_skip_safe_fetch: false,
    };
    let o = run_in(conn, &[save], Some(confirm), &HashMap::new())
        .await?
        .remove(0);
    Ok((o.collection, o.preview))
}

/// How many more times rows than `inline`'s `limit` an index build may scan inside a
/// request: it reads each document once, where a change validates and rewrites it.
const INDEX_ROWS: i64 = 50;

/// Whether changing `slug` to `new` is small enough to run inside a request, `limit` the
/// most rows it may scan there: documents, trashed ones included, and their versions, in it
/// or, for a shared block, in every schema reaching it. One building an index scans every
/// collection's documents too, so it must also find no more than `INDEX_ROWS * limit` of
/// them. A preview builds nothing, so `new` is `None` for one. Rows are counted no further
/// than the limits, so this is quick however big the tables are. True when there's no
/// `slug`, which the change itself reports.
pub async fn inline(
    pool: &PgPool,
    slug: &str,
    new: Option<&CollectionSchema>,
    limit: i64,
) -> Result<bool, DbError> {
    let stored = crate::collections::list(pool).await?;
    let before = |s: &str| stored.iter().map(|c| &c.schema.0).find(|c| c.slug == s);
    let Some(target) = stored.iter().find(|c| c.schema.slug == slug) else {
        return Ok(true);
    };
    // Who reaches a shared block doesn't change with it, so the stored schemas say.
    let reached: Vec<&Collection> = match target.schema.kind {
        CollectionKind::Block => stored
            .iter()
            .filter(|c| c.schema.kind != CollectionKind::Block)
            .filter(|c| {
                c.schema
                    .expand_placed(before)
                    .is_ok_and(|(_, placed)| placed.iter().any(|(_, s)| s == slug))
            })
            .collect(),
        _ => vec![target],
    };
    let ids: Vec<Uuid> = reached.iter().map(|c| c.id).collect();
    // Live and trashed documents apart, so each part reads its partial index.
    let rows = sqlx::query_scalar!(
        r#"SELECT (SELECT count(*) FROM (SELECT 1 FROM documents
                   WHERE tenant_id = $1 AND collection_id = ANY($2) AND deleted_at IS NULL
                   LIMIT $3) d)
                + (SELECT count(*) FROM (SELECT 1 FROM documents
                   WHERE tenant_id = $1 AND collection_id = ANY($2) AND deleted_at IS NOT NULL
                   LIMIT $3) t)
                + (SELECT count(*) FROM (SELECT 1 FROM versions
                   WHERE tenant_id = $1 AND collection_id = ANY($2) LIMIT $3) v)
                AS "rows!""#,
        DEFAULT_TENANT,
        &ids,
        limit.saturating_add(1),
    )
    .fetch_one(pool)
    .await?;
    let Some(new) = new.filter(|_| rows <= limit) else {
        return Ok(rows <= limit);
    };
    let after = |s: &str| if s == slug { Some(new) } else { before(s) };
    let mut conn = pool.acquire().await?;
    let mut builds = false;
    for c in reached {
        // A schema that doesn't expand is refused by the change itself.
        let raw = if c.schema.slug == slug {
            new
        } else {
            &c.schema.0
        };
        let Ok(expanded) = raw.expand(after) else {
            continue;
        };
        let existing = existing_indexes(&mut conn, c.id).await?;
        builds |= wanted_indexes(c.id, &expanded)
            .iter()
            .any(|w| !existing.iter().any(|e| e.name == w.name && e.valid));
    }
    if !builds {
        return Ok(true);
    }
    Ok(fits(
        rows,
        documents(&mut conn, limit).await?,
        builds,
        limit,
    ))
}

/// `inline` for creating `schema`: it has no rows yet, but building its indexes scans every
/// collection's documents.
pub async fn create_inline(
    pool: &PgPool,
    schema: &CollectionSchema,
    limit: i64,
) -> Result<bool, DbError> {
    let stored = crate::collections::list(pool).await?;
    let after = |s: &str| match s == schema.slug {
        true => Some(schema),
        false => stored.iter().map(|c| &c.schema.0).find(|c| c.slug == s),
    };
    // A schema that doesn't expand is refused by the create itself.
    let builds = schema.kind != CollectionKind::Block
        && schema
            .expand(after)
            .is_ok_and(|e| !wanted_indexes(Uuid::nil(), &e).is_empty());
    if !builds {
        return Ok(true);
    }
    let mut conn = pool.acquire().await?;
    Ok(fits(0, documents(&mut conn, limit).await?, builds, limit))
}

/// The rows of `documents`, every collection's, counted no further than an index build
/// inside a request may scan.
async fn documents(conn: &mut PgConnection, limit: i64) -> Result<i64, DbError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT count(*) AS "rows!" FROM (SELECT 1 FROM documents LIMIT $1) d"#,
        limit.saturating_mul(INDEX_ROWS).saturating_add(1),
    )
    .fetch_one(&mut *conn)
    .await?)
}

/// `inline`'s decision, from what it counted.
fn fits(rows: i64, documents: i64, builds_index: bool, limit: i64) -> bool {
    rows <= limit && !(builds_index && documents > limit.saturating_mul(INDEX_ROWS))
}

/// Several saves as one change, such as a schema file's: each sees the others' versions,
/// so a shared block's cascade reaches a schema the file also changes as the file has it.
pub async fn preview_all(pool: &PgPool, saves: &[Save<'_>]) -> Result<Vec<Outcome>, ChangeError> {
    run(pool, saves, None).await
}

/// Creates one schema, with every check a change gets, under the lock: its shared blocks
/// expanded (loops and depth refused) and every join, virtual and rule rechecked against
/// what's stored, not what a server's cache last heard.
pub async fn create(pool: &PgPool, schema: &CollectionSchema) -> Result<Collection, ChangeError> {
    let save = Save {
        slug: &schema.slug,
        schema,
        renames: &Renames::new(),
        new: true,
        version: None,
        allow_skip_safe_fetch: false,
    };
    Ok(run(pool, &[save], Some(true)).await?.remove(0).collection)
}

/// `apply_all`, in the caller's transaction, which it leaves open as `apply_in` does, with
/// the indexes `built` made for it (`prebuild`).
pub async fn apply_all_in(
    conn: &mut PgConnection,
    saves: &[Save<'_>],
    confirm: bool,
    built: &Prebuilt,
) -> Result<Vec<Outcome>, ChangeError> {
    run_in(conn, saves, Some(confirm), &built.ids).await
}

/// `preview_all`, applied in one transaction: all of it goes in, or none of it.
pub async fn apply_all(
    pool: &PgPool,
    saves: &[Save<'_>],
    confirm: bool,
) -> Result<Vec<Outcome>, ChangeError> {
    run(pool, saves, Some(confirm)).await
}

fn index_changes(id: Uuid, old: &CollectionSchema, new: &CollectionSchema) -> IndexChanges {
    let (before, after) = (wanted_indexes(id, old), wanted_indexes(id, new));
    let missing_from = |list: &[Wanted], w: &Wanted| !list.iter().any(|o| o.name == w.name);
    IndexChanges {
        create: after
            .iter()
            .filter(|w| missing_from(&before, w))
            .map(Wanted::label)
            .collect(),
        drop: before
            .iter()
            .filter(|w| missing_from(&after, w))
            .map(Wanted::label)
            .collect(),
    }
}

struct Row {
    id: Uuid,
    live: bool,
    /// The published copy, missing on a document never published.
    data: Option<Map<String, Value>>,
    draft: Option<Map<String, Value>>,
}

async fn batch(
    conn: &mut PgConnection,
    collection_id: Uuid,
    after: Option<Uuid>,
) -> Result<Vec<Row>, DbError> {
    let rows = sqlx::query!(
        r#"SELECT id, deleted_at IS NULL AS "live!",
                  published AS "data: Json<Map<String, Value>>",
                  draft AS "draft: Json<Map<String, Value>>"
           FROM documents
           WHERE tenant_id = $1 AND collection_id = $2 AND ($3::uuid IS NULL OR id > $3)
           ORDER BY id
           LIMIT $4"#,
        DEFAULT_TENANT,
        collection_id,
        after,
        BATCH,
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| Row {
            id: r.id,
            live: r.live,
            data: r.data.map(|d| d.0),
            draft: r.draft.map(|d| d.0),
        })
        .collect())
}

/// One collection's or global's part of a change, expanded before and after: a schema
/// saved, or one a saved shared block reaches. Shared blocks have no documents, so they're
/// never parts.
struct Part {
    id: Uuid,
    slug: String,
    old: CollectionSchema,
    new: CollectionSchema,
    /// Its own renames, and a shared block's: those name fields within the block (`note`),
    /// so here they become paths into this schema (`layout.cta.note`).
    renames: Renames,
    /// The saves it's reported under: its own, or every saved shared block reaching it. A
    /// schema reached by several shows their combined change under each.
    owners: Vec<usize>,
    /// Saved itself, rather than only reached.
    saved: bool,
}

impl Preview {
    fn of(diff: SchemaDiff) -> Self {
        Self {
            diff,
            documents: 0,
            invalid: 0,
            examples: Vec::new(),
            duplicates: Vec::new(),
            needs_confirmation: false,
            cleared: 0,
            holding: BTreeMap::new(),
            indexes: IndexChanges::default(),
            pruned: 0,
            holding_files: 0,
            name_clashes: Vec::new(),
            collections: BTreeMap::new(),
            slug_copies: BTreeMap::new(),
        }
    }
}

/// A shared block's preview: its own change, and each schema it reaches. It loses data only
/// through those, so only they can need confirmation.
/// `holding` stays with each of them: the same block sits at a different path in each.
fn summarize(own: &SchemaDiff, reached: Vec<(String, Preview)>) -> Preview {
    let mut duplicates: Vec<String> = reached
        .iter()
        .flat_map(|(_, p)| p.duplicates.iter().cloned())
        .collect();
    duplicates.sort();
    duplicates.dedup();
    Preview {
        documents: reached.iter().map(|(_, p)| p.documents).sum(),
        invalid: reached.iter().map(|(_, p)| p.invalid).sum(),
        cleared: reached.iter().map(|(_, p)| p.cleared).sum(),
        pruned: reached.iter().map(|(_, p)| p.pruned).sum(),
        needs_confirmation: reached.iter().any(|(_, p)| p.needs_confirmation),
        duplicates,
        collections: reached.into_iter().collect(),
        ..Preview::of(own.clone())
    }
}

/// `run_in`, in a transaction of its own: a write commits, a preview rolls back. A write's
/// unique indexes are built first (`prebuild`), and dropped again if it doesn't commit. A
/// write runs on a task of its own, so a caller giving up (a request's time limit, a client
/// gone) can't stop it halfway: it commits, or gives back what it built, either way.
async fn run(
    pool: &PgPool,
    saves: &[Save<'_>],
    write: Option<bool>,
) -> Result<Vec<Outcome>, ChangeError> {
    if write.is_none() {
        return in_tx(pool, async |tx| {
            Ok(End::Rollback(
                run_in(tx, saves, None, &HashMap::new()).await?,
            ))
        })
        .await;
    }
    type Owned = (String, CollectionSchema, Renames, bool, Option<i32>, bool);
    let owned: Vec<Owned> = saves
        .iter()
        .map(|s| {
            (
                s.slug.to_owned(),
                s.schema.clone(),
                s.renames.clone(),
                s.new,
                s.version,
                s.allow_skip_safe_fetch,
            )
        })
        .collect();
    let pool = pool.clone();
    let change = tokio::spawn(async move {
        let saves: Vec<Save> = owned
            .iter()
            .map(|(slug, schema, renames, new, version, allow)| Save {
                slug,
                schema,
                renames,
                new: *new,
                version: *version,
                allow_skip_safe_fetch: *allow,
            })
            .collect();
        let built = prebuild(&pool, &saves).await?;
        let mut committing = false;
        let out = in_tx(&pool, async |tx| {
            let out = run_in(tx, &saves, write, &built.ids).await?;
            committing = true;
            Ok(End::Commit(out))
        })
        .await;
        match out {
            Ok(_) => built.keep(),
            // It may have committed all the same, its answer lost with the connection.
            Err(_) if committing => built.settle(&pool).await,
            Err(_) => built.discard().await,
        }
        out
    });
    change.await.unwrap_or_else(|e| match e.try_into_panic() {
        Ok(panic) => std::panic::resume_unwind(panic),
        // Only a runtime shutting down cancels it.
        Err(_) => Err(DbError::Sqlx(sqlx::Error::Protocol(
            "the schema change was stopped as the server shut down".into(),
        ))
        .into()),
    })
}

/// How long `prebuild` waits for another change's or build's locks before giving up with
/// `indexes::BUSY`: inside a request's time limit.
const PREBUILD_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// The unique indexes a write's change needs, built before its transaction by `prebuild`,
/// with the index lock of every collection it reaches held, on one session, until this is
/// kept or given up: until then no reconcile drops them as unwanted and no sweep as
/// orphans. Dropped without `keep`, as by a run cut short, it drops what it built.
#[derive(Default)]
pub struct Prebuilt {
    /// The ID each new collection is created with, which its indexes already name.
    ids: HashMap<String, Uuid>,
    /// The session holding the locks, and the indexes built on it.
    conn: Option<sqlx::pool::PoolConnection<sqlx::Postgres>>,
    built: Vec<String>,
    /// Every collection it built for, and holds the lock of.
    collections: Vec<Uuid>,
}

impl Prebuilt {
    /// Keeps the indexes, for a change that committed, and lets the locks go.
    pub fn keep(mut self) {
        self.built.clear();
    }

    /// Drops the indexes built, for a change that didn't commit. One left behind by a drop
    /// that fails too is an orphan (for a new collection) or unwanted, and goes at the next
    /// sweep or reconcile.
    pub async fn discard(mut self) {
        if let Some(mut conn) = self.conn.take() {
            drop_all(&mut conn, std::mem::take(&mut self.built)).await;
        }
    }

    /// For a change whose commit failed, which may have committed all the same with only
    /// its answer lost: lets the locks go, keeping what was built, then reconciles each
    /// collection built for and sweeps orphans. Both go by what's stored, so the indexes
    /// stay exactly if the change did. A commit still under way on a server that hasn't
    /// yet seen its connection go may land after that, so it's all done again once more
    /// after `SETTLE_AGAIN`, which builds an index such a commit needs.
    pub async fn settle(mut self, pool: &PgPool) {
        let collections = std::mem::take(&mut self.collections);
        self.keep();
        reconcile_after_failed_commit(pool, &collections).await;
        let pool = pool.clone();
        tokio::spawn(async move {
            tokio::time::sleep(SETTLE_AGAIN).await;
            reconcile_after_failed_commit(&pool, &collections).await;
        });
    }
}

/// How long after a failed commit `Prebuilt::settle` reconciles a second time. 60 s is a
/// guess at the time a server takes to finish, or abort, a commit whose client has gone; a
/// commit held up longer is left to the reconcile the next startup runs.
#[cfg(not(test))]
const SETTLE_AGAIN: std::time::Duration = std::time::Duration::from_secs(60);
#[cfg(test)]
const SETTLE_AGAIN: std::time::Duration = std::time::Duration::from_millis(500);

async fn reconcile_after_failed_commit(pool: &PgPool, collections: &[Uuid]) {
    for &id in collections {
        match crate::indexes::reconcile_indexes(pool, id).await {
            // A new collection whose create didn't commit: its indexes are orphans.
            Ok(()) | Err(DbError::NotFound) => {}
            Err(error) => {
                tracing::warn!(%error, collection = %id, "couldn't reconcile indexes after a failed commit");
            }
        }
    }
    if let Err(error) = crate::indexes::drop_orphans(pool).await {
        tracing::warn!(%error, "couldn't sweep orphaned indexes after a failed commit");
    }
}

impl Drop for Prebuilt {
    fn drop(&mut self) {
        if self.built.is_empty() {
            return;
        }
        let (Some(mut conn), Ok(runtime)) =
            (self.conn.take(), tokio::runtime::Handle::try_current())
        else {
            return;
        };
        let built = std::mem::take(&mut self.built);
        runtime.spawn(async move { drop_all(&mut conn, built).await });
    }
}

async fn drop_all(conn: &mut PgConnection, names: Vec<String>) {
    for name in names {
        let quoted = name.replace('"', "\"\"");
        let sql = format!("DROP INDEX CONCURRENTLY IF EXISTS \"{quoted}\"");
        if let Err(error) = concurrently(conn, sql, None).await {
            tracing::warn!(%error, index = %name, "couldn't drop an index a change built; a reconcile or sweep will");
        }
    }
}

/// Builds the unique indexes `saves` will need, each with CREATE UNIQUE INDEX CONCURRENTLY,
/// before the change's transaction: a plain build inside it would scan all of `documents`
/// and hold back writes to every collection until it committed. A new collection's are
/// built for the ID it will be created with, before it has a document; an existing one's
/// on its documents as they are, the rewrite then keeping them unique. A build a duplicate
/// fails is dropped, and the change, finding its index missing, is refused for duplicates.
/// `Prebuilt::keep` it once the change commits. Only indexes on collections the change
/// reaches, its own or through a shared block it saves, are built, all on one connection.
pub async fn prebuild(pool: &PgPool, saves: &[Save<'_>]) -> Result<Prebuilt, DbError> {
    let stored = crate::collections::list(pool).await?;
    let saved = |slug: &str| saves.iter().find(|s| s.slug == slug);
    let after = |slug: &str| {
        saved(slug)
            .map(|s| s.schema)
            .or_else(|| stored.iter().map(|c| &c.schema.0).find(|c| c.slug == slug))
    };
    let mut ids = HashMap::new();
    for s in saves.iter().filter(|s| s.new) {
        ids.insert(s.slug.to_owned(), Uuid::now_v7());
    }
    let blocks: Vec<&str> = saves
        .iter()
        .filter(|s| s.schema.kind == CollectionKind::Block)
        .map(|s| s.slug)
        .collect();
    let mut wanted: Vec<(Uuid, Vec<Wanted>)> = Vec::new();
    let slugs = stored.iter().map(|c| c.schema.slug.as_str());
    for slug in slugs.chain(ids.keys().map(String::as_str)) {
        let Some(id) = ids
            .get(slug)
            .copied()
            .or_else(|| stored.iter().find(|c| c.schema.slug == slug).map(|c| c.id))
        else {
            continue;
        };
        // A schema that doesn't expand is refused by the change itself.
        let Some(Ok((schema, placed))) = after(slug).map(|s| s.expand_placed(after)) else {
            continue;
        };
        let reached = placed.iter().any(|(_, b)| blocks.contains(&b.as_str()));
        if schema.kind == CollectionKind::Block || !(saved(slug).is_some() || reached) {
            continue;
        }
        let unique: Vec<Wanted> = wanted_indexes(id, &schema)
            .into_iter()
            .filter(|w| w.unique)
            .collect();
        if !unique.is_empty() {
            wanted.push((id, unique));
        }
    }
    // Locked in one order, so two changes never wait on each other.
    wanted.sort_by_key(|(id, _)| *id);
    let mut out = Prebuilt {
        ids,
        conn: None,
        built: Vec::new(),
        collections: wanted.iter().map(|(id, _)| *id).collect(),
    };
    if wanted.is_empty() {
        return Ok(out);
    }
    let until = Some(tokio::time::Instant::now() + PREBUILD_WAIT);
    let conn = out.conn.insert(crate::indexes::session(pool).await?);
    let built = &mut out.built;
    let result = async {
        for (id, _) in &wanted {
            crate::indexes::take_lock(conn, *id, until).await?;
        }
        for (id, unique) in wanted {
            let existing = existing_indexes(conn, id).await?;
            for w in unique {
                if existing.iter().any(|e| e.name == w.name && e.valid) {
                    continue;
                }
                let drop = format!("DROP INDEX CONCURRENTLY IF EXISTS {}", w.name);
                concurrently(conn, drop.clone(), until).await?;
                let create = format!(
                    "CREATE UNIQUE INDEX CONCURRENTLY {} {}",
                    w.name, w.definition
                );
                // Counted before it's made, so a build that fails any way is given back.
                built.push(w.name.clone());
                match concurrently(conn, create, until).await {
                    Ok(()) => {}
                    // Left invalid: dropped, however long that waits, and the change refused
                    // for its duplicates.
                    Err(DbError::Sqlx(sqlx::Error::Database(e))) if e.is_unique_violation() => {
                        concurrently(conn, drop, None).await?;
                        built.pop();
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }
    .await;
    match result {
        Ok(()) => Ok(out),
        Err(e) => {
            out.discard().await;
            Err(e)
        }
    }
}

/// The whole change, in `tx`, left open for the caller. The API runs one too big for a
/// request on a job worker (`INLINE_ROWS` in `tachyon-api`).
async fn run_in(
    tx: &mut PgConnection,
    saves: &[Save<'_>],
    write: Option<bool>,
    ids: &HashMap<String, Uuid>,
) -> Result<Vec<Outcome>, ChangeError> {
    // Several saves name the one at fault; with one, the caller knows which.
    let named = saves.len() > 1;
    let own = |slug: &str, e: SchemaError| {
        ChangeError::Invalid(if named {
            SchemaError::InvalidChange(format!("{slug}: {e}"))
        } else {
            e
        })
    };
    let breaks = |slug: &str, e: SchemaError| {
        ChangeError::Invalid(SchemaError::Breaks(format!(
            "this change would break {slug}: {e}"
        )))
    };
    for s in saves {
        if s.slug != s.schema.slug {
            return Err(own(
                s.slug,
                SchemaError::InvalidChange("renaming a collection isn't supported yet".into()),
            ));
        }
        crate::auth::check_users_schema(s.schema).map_err(|e| own(s.slug, e))?;
    }
    // A change scans and rewrites every document it reaches, and builds unique indexes. It
    // takes the Schemas ability, and one too big for a request runs on a job worker.
    crate::unlimited(&mut *tx).await?;
    if write.is_some() {
        // Every schema save holds R42's lock to its commit (W1-R16), so what's read below
        // stays true until then: no other schema, shared block or role changes meanwhile.
        crate::auth::lock_rule_roles(&mut *tx).await?;
    }
    // A new `folders` is its owner's own, for which an unused built-in one gives way.
    let owns_folders = saves
        .iter()
        .any(|s| s.new && s.slug == crate::folders::FOLDERS);
    if owns_folders {
        crate::folders::give_way_in(&mut *tx).await?;
    }
    // Folders are made when a server starts; a change using them may come first, as a
    // schema file applied to a new database can. A preview rolls it back with the rest.
    if saves
        .iter()
        .any(|s| s.schema.folders || (s.slug == crate::folders::FOLDERS && !s.new))
    {
        let built_in = !owns_folders && crate::folders::ensure_in(&mut *tx).await?;
        if let Some(s) = saves.iter().find(|s| s.schema.folders && !built_in) {
            // A conflict however many saves there are, so not through `own`.
            let taken = crate::folders::TAKEN;
            return Err(ChangeError::Invalid(SchemaError::FoldersTaken(
                match named {
                    true => format!("{}: {taken}", s.slug),
                    false => taken.into(),
                },
            )));
        }
    }
    let stored = sqlx::query_as!(
        Collection,
        r#"SELECT id, schema AS "schema: Json<CollectionSchema>", schema_version, created_at, updated_at, builtin
           FROM collections WHERE tenant_id = $1 ORDER BY slug"#,
        DEFAULT_TENANT,
    )
    .fetch_all(&mut *tx)
    .await?;
    // Each save's stored row, or the one it'll create.
    let mut current = Vec::new();
    for s in saves {
        let found = stored.iter().find(|c| c.schema.slug == s.slug);
        current.push(match (found, s.new) {
            (Some(c), false) => c.clone(),
            (None, false) => return Err(ChangeError::NotFound),
            (Some(_), true) => {
                return Err(DbError::Conflict(format!("collection `{}`", s.slug)).into());
            }
            (None, true) => {
                let now = OffsetDateTime::now_utc();
                Collection {
                    id: ids.get(s.slug).copied().unwrap_or_else(Uuid::now_v7),
                    schema: Json(s.schema.clone()),
                    schema_version: 1,
                    created_at: now,
                    updated_at: now,
                    builtin: false,
                }
            }
        });
    }
    // Read after R42's lock for a write, which every schema save holds to its commit, so
    // a save that committed while this one waited for it is seen here.
    for (s, c) in saves.iter().zip(&current) {
        if s.version.is_some_and(|v| !s.new && v != c.schema_version) {
            return Err(ChangeError::Stale {
                label: label_of(&c.schema),
            });
        }
    }
    // A new or changed skipSafeFetch needs the host's consent. Compared with the row read
    // under R42's lock, not a server's cache, so a value cleared meanwhile can't come back
    // as "unchanged". The stored one, sent back as it is, passes: the fetch ignores it.
    for (s, c) in saves.iter().zip(&current) {
        let wanted = s.schema.upload.as_ref().map(|u| &u.skip_safe_fetch);
        let stored = (!s.new)
            .then(|| c.schema.upload.as_ref().map(|u| &u.skip_safe_fetch))
            .flatten();
        if !s.allow_skip_safe_fetch && wanted.is_some_and(|w| w.is_set()) && wanted != stored {
            return Err(own(
                s.slug,
                SchemaError::At {
                    path: "upload.skipSafeFetch".into(),
                    message: tachyon_core::uploads::SKIP_REFUSED.into(),
                },
            ));
        }
    }
    // A `folders` its owner made is theirs to change.
    for (s, c) in saves.iter().zip(&current) {
        if c.builtin {
            crate::folders::check_folders_schema(s.schema).map_err(|e| own(s.slug, e))?;
        }
    }
    let saved = |slug: &str| saves.iter().position(|s| s.slug == slug);
    let before = |slug: &str| stored.iter().map(|c| &c.schema.0).find(|c| c.slug == slug);
    let after = |slug: &str| {
        saved(slug)
            .map(|i| saves[i].schema)
            .or_else(|| before(slug))
    };

    // Every schema as it'll be, expanded, with where each shared block went.
    let mut world: Vec<(CollectionSchema, Vec<(String, String)>)> = Vec::new();
    let new_slugs = saves.iter().filter(|s| s.new).map(|s| s.slug);
    for slug in stored
        .iter()
        .map(|c| c.schema.slug.as_str())
        .chain(new_slugs)
    {
        let raw = after(slug).expect("every slug listed has a schema");
        world.push(raw.expand_placed(after).map_err(|e| match saved(slug) {
            Some(_) => own(slug, e),
            None => breaks(slug, e),
        })?);
    }
    let blocks: Vec<&str> = saves
        .iter()
        .filter(|s| s.schema.kind == CollectionKind::Block)
        .map(|s| s.slug)
        .collect();
    let reaches = |placed: &[(String, String)]| {
        blocks
            .iter()
            .copied()
            .find(|b| placed.iter().any(|(_, s)| s == b))
    };

    // Rechecked here, under the lock, against what's stored now: a cache can be a change
    // behind, and a join, virtual or rule must never be stored pointing at a field that's
    // gone, such as one a shared block dropped.
    let id_of = |slug: &str| {
        saved(slug)
            .map(|i| current[i].id)
            .or_else(|| stored.iter().find(|c| c.schema.slug == slug).map(|c| c.id))
    };
    let mut targets: HashMap<String, Uuid> = HashMap::new();
    for (schema, _) in &world {
        let kept = schema.kind == CollectionKind::Collection
            || (saved(&schema.slug).is_some() && schema.kind != CollectionKind::Block);
        if kept && let Some(id) = id_of(&schema.slug) {
            targets.insert(schema.slug.clone(), id);
        }
    }
    let roles = sqlx::query_scalar!(
        "SELECT slug FROM roles WHERE tenant_id = $1",
        DEFAULT_TENANT
    )
    .fetch_all(&mut *tx)
    .await?;
    let roles: Vec<&str> = roles.iter().map(String::as_str).collect();
    let lookup = |slug: &str| {
        world
            .iter()
            .map(|(s, _)| s)
            .find(|s| s.slug == slug)
            .cloned()
    };
    let users = lookup(crate::auth::USERS)
        .map(|u| u.fields)
        .unwrap_or_default();
    // Before every other check, and before any confirmation: `confirm` can't make links
    // point at something that holds no files, so it's a conflict naming the referrers.
    for (schema, _) in world.iter().filter(|(s, _)| saved(&s.slug).is_some()) {
        tachyon_core::check_upload_referrers(schema, world.iter().map(|(s, _)| s))
            .map_err(ChangeError::Invalid)?;
        tachyon_core::check_status_referrers(schema, world.iter().map(|(s, _)| s))
            .map_err(ChangeError::Invalid)?;
    }
    for (schema, placed) in &world {
        let slug = schema.slug.as_str();
        let fail = |e: SchemaError| match saved(slug) {
            Some(_) => own(slug, e),
            None => breaks(slug, e),
        };
        if saved(slug).is_some() || reaches(placed).is_some() {
            let builtin = stored.iter().any(|c| c.schema.slug == slug && c.builtin);
            schema.check_as(builtin).map_err(fail)?;
            if let Some(i) = saved(slug) {
                schema
                    .check_slug_sources(before(slug), saves[i].renames)
                    .map_err(fail)?;
            }
            let own_target = |t: &str| t == slug && schema.kind != CollectionKind::Block;
            if let Some(t) = schema
                .relation_targets()
                .into_iter()
                .find(|t| !targets.contains_key(*t) && !own_target(t))
            {
                return Err(fail(
                    SchemaError::InvalidChange(format!(
                        "relationTo `{t}` doesn't match an existing collection"
                    ))
                    .at(schema.relation_target_path(t).unwrap_or_default()),
                ));
            }
        }
        schema
            .check_virtual_targets(lookup)
            .and_then(|()| schema.check_join_targets(lookup))
            .and_then(|()| schema.check_link_targets(lookup))
            .and_then(|()| check_rules(schema, &users, &roles, &lookup))
            .map_err(fail)?;
    }

    // The parts, and each saved shared block's own change.
    let mut parts = Vec::new();
    for (schema, placed) in &world {
        let Some(row) = stored.iter().find(|c| c.schema.slug == schema.slug) else {
            continue; // New: no documents yet.
        };
        if schema.kind == CollectionKind::Block {
            continue;
        }
        let (old, old_placed) = row
            .schema
            .expand_placed(before)
            .map_err(|e| breaks(&schema.slug, e))?;
        let owners: Vec<usize> = match saved(&schema.slug) {
            Some(i) => vec![i],
            None => blocks
                .iter()
                .filter(|b| placed.iter().chain(&old_placed).any(|(_, s)| s == *b))
                .map(|b| saved(b).expect("a reaching block is saved"))
                .collect(),
        };
        if owners.is_empty() {
            continue;
        }
        let mut renames = match saved(&schema.slug) {
            Some(i) => saves[i].renames.clone(),
            None => Renames::new(),
        };
        for (path, slug) in &old_placed {
            if let Some(b) = saved(slug).filter(|_| blocks.contains(&slug.as_str())) {
                for (from, to) in saves[b].renames {
                    renames.insert(format!("{path}.{slug}.{from}"), to.clone());
                }
            }
        }
        parts.push(Part {
            id: row.id,
            slug: schema.slug.clone(),
            old,
            new: schema.clone(),
            renames,
            owners,
            saved: saved(&schema.slug).is_some(),
        });
    }
    let mut own_diffs = Vec::new();
    for (s, c) in saves.iter().zip(&current) {
        own_diffs.push(if s.new || s.schema.kind != CollectionKind::Block {
            None
        } else {
            let old = c.schema.expand(before).map_err(|e| own(s.slug, e))?;
            let new = lookup(s.slug).expect("a save is in the world");
            Some(diff(&old, &new, s.renames).map_err(|e| own(s.slug, e))?)
        });
    }

    // Pass 1: what would happen to every live document.
    let renamed: Renamed = parts
        .iter()
        .filter(|p| !p.renames.is_empty())
        .map(|p| (p.slug.as_str(), (&p.old, &p.renames)))
        .collect();
    let mut previews = Vec::new();
    for part in &parts {
        if write.is_some() {
            // Document writes hold this row FOR KEY SHARE, so none interleaves from here on.
            sqlx::query!(
                "SELECT id FROM collections WHERE id = $1 FOR UPDATE",
                part.id
            )
            .fetch_one(&mut *tx)
            .await?;
        }
        let changes = diff(&part.old, &part.new, &part.renames).map_err(|e| match part.saved {
            true => own(&part.slug, e),
            false => breaks(&part.slug, e),
        })?;
        previews.push(scan(&mut *tx, part, changes, &lookup, &targets, &renamed).await?);
    }
    let stored_differs: Vec<bool> = current
        .iter()
        .zip(saves)
        // Labels compared as named: a row stored with them written out is no different.
        .map(|(c, s)| c.schema.canonical() != s.schema.canonical())
        .collect();
    let entry = |i: usize, previews: &[Preview]| -> Preview {
        if saves[i].new {
            return Preview::of(SchemaDiff::default());
        }
        let mut p = match &own_diffs[i] {
            None => {
                let k = parts
                    .iter()
                    .position(|p| p.saved && p.owners.contains(&i))
                    .expect("a saved collection or global is a part");
                previews[k].clone()
            }
            Some(own) => summarize(
                own,
                parts
                    .iter()
                    .zip(previews)
                    .filter(|(p, _)| !p.saved && p.owners.contains(&i))
                    .map(|(p, preview)| (p.slug.clone(), preview.clone()))
                    .collect(),
            ),
        };
        // Swapping an inline block for a reference to the same definition stores nothing
        // new, but is still a change to save.
        if p.diff.is_empty() && stored_differs[i] {
            p.diff.changes.push(Change::LayoutChanged);
        }
        p
    };
    let out: Vec<Preview> = (0..saves.len()).map(|i| entry(i, &previews)).collect();
    let outcomes = |current: Vec<Collection>, out: Vec<Preview>| {
        current
            .into_iter()
            .zip(out)
            .zip(saves)
            .map(|((collection, preview), s)| Outcome {
                collection,
                created: s.new,
                preview,
            })
            .collect()
    };

    let Some(confirm) = write else {
        return Ok(outcomes(current, out));
    };
    let changed = |i: usize| saves[i].new || !out[i].diff.is_empty();
    if !(0..saves.len()).any(changed) {
        return Ok(outcomes(current, out));
    }
    if let Some(p) = out.iter().find(|p| !p.duplicates.is_empty()) {
        return Err(ChangeError::Duplicates(Box::new(p.clone())));
    }
    if let Some(p) = out.iter().find(|p| !p.name_clashes.is_empty()) {
        return Err(ChangeError::NameClashes(p.name_clashes.clone()));
    }
    for part in parts.iter().filter(|p| p.old.drafts() && !p.new.drafts()) {
        check_no_pending_drafts(&mut *tx, part.id).await?;
    }
    if !confirm && let Some(p) = out.iter().find(|p| p.needs_confirmation) {
        return Err(ChangeError::NeedsConfirmation(Box::new(p.clone())));
    }
    for s in saves {
        crate::auth::check_rule_roles(&mut *tx, s.schema).await?;
    }
    // New ones first, so links into them are kept.
    for (i, s) in saves.iter().enumerate().filter(|(_, s)| s.new) {
        current[i] = crate::collections::insert(&mut *tx, current[i].id, s.schema, false).await?;
        // Unique from its first write: another server can take one before the reconcile
        // after commit. `prebuild` made the indexes; one missing means a shared block it
        // uses changed in between, or the change wasn't prebuilt.
        let expanded = lookup(s.slug).expect("a save is in the world");
        let missing = unique_missing(&mut *tx, current[i].id, &expanded, &[]).await?;
        if !missing.is_empty() {
            return Err(DbError::Refused(format!(
                "`{}` changed while it was being saved; save it again",
                s.slug
            ))
            .into());
        }
    }

    // Pass 2.
    for k in 0..parts.len() {
        if previews[k].diff.is_empty() {
            continue;
        }
        let part = &parts[k];
        let drafts = (part.old.drafts(), part.new.drafts());
        if drafts == (true, false) {
            clear_drafts(&mut *tx, part.id).await?;
        }
        if part.old.versions != part.new.versions {
            prune(&mut *tx, part.id, kept(&part.new), true).await?;
        }
        if let Some(field) = rewrite(&mut *tx, part, &targets, &previews[k].diff.links).await? {
            previews[k].duplicates = vec![field];
            return Err(ChangeError::Duplicates(Box::new(entry(
                part.owners[0],
                &previews,
            ))));
        }
        if drafts == (false, true) {
            seed_drafts(&mut *tx, part.id).await?;
        }
        if part.old.upload.is_some() && part.new.upload.is_none() {
            crate::files::drop_collection_in(&mut *tx, part.id).await?;
        }
        let clashes =
            crate::files::rescope_in(&mut *tx, part.id, part.old.uploads(), part.new.uploads())
                .await?;
        if !clashes.is_empty() {
            return Err(ChangeError::NameClashes(clashes));
        }
        // Each file's sizes are made again once this commits, with what it saves; without
        // sizes before or after, there's nothing to make or drop.
        let remade = |c: &Change| matches!(c, Change::UploadChanged { removed: false, .. });
        let sized = |s: &CollectionSchema| s.uploads().is_some_and(|u| !u.image_sizes.is_empty());
        if previews[k].diff.changes.iter().any(remade) && (sized(&part.old) || sized(&part.new)) {
            crate::jobs::enqueue(&mut *tx, &crate::files::regenerate_job(part.id, None)).await?;
        }
        if !part.saved {
            // Its fields changed with a shared block, so writes validated against the old
            // ones must retry (see `documents::check_schema`).
            sqlx::query!(
                "UPDATE collections SET schema_version = schema_version + 1, updated_at = now() WHERE id = $1",
                part.id
            )
            .execute(&mut *tx)
            .await?;
        }
    }
    for (i, s) in saves.iter().enumerate() {
        if s.new || !changed(i) {
            continue;
        }
        current[i] = sqlx::query_as!(
            Collection,
            r#"UPDATE collections
               SET schema = $2, schema_version = schema_version + 1, updated_at = now()
               WHERE id = $1
               RETURNING id, schema AS "schema: Json<CollectionSchema>", schema_version, created_at, updated_at, builtin"#,
            current[i].id,
            Json(s.schema) as _,
        )
        .fetch_one(&mut *tx)
        .await?;
    }
    // The folders may name every collection; a save of them answers as refreshed.
    let listable = crate::folders::listable(world.iter().map(|(s, _)| s));
    if let Some(folders) = crate::folders::refresh_in(&mut *tx, listable).await?
        && let Some(i) = saved(crate::folders::FOLDERS)
    {
        current[i] = folders;
    }
    // Every unique index the change added, checked once more last: `prebuild`'s locks end
    // with its session, so if that died, another server's reconcile or sweep may have
    // dropped one since, and the change mustn't commit without it. A drop that marks one
    // invalid between this check and the commit still slips through: that window is a few
    // statements long, and the next reconcile, which reads the committed schema, builds the
    // index again.
    let mut checks: Vec<(Uuid, &str, CollectionSchema, Vec<Wanted>)> = parts
        .iter()
        .map(|p| {
            (
                p.id,
                p.slug.as_str(),
                p.new.clone(),
                wanted_indexes(p.id, &p.old),
            )
        })
        .collect();
    for (i, s) in saves.iter().enumerate().filter(|(_, s)| s.new) {
        let Some(expanded) = lookup(s.slug) else {
            return Err(DbError::Refused(format!(
                "`{}` changed while it was being saved; save it again",
                s.slug
            ))
            .into());
        };
        checks.push((current[i].id, s.slug, expanded, Vec::new()));
    }
    for (id, slug, schema, had) in checks {
        if !unique_missing(&mut *tx, id, &schema, &had)
            .await?
            .is_empty()
        {
            return Err(DbError::Refused(format!(
                "a unique index `{slug}` needs was dropped while it was being saved; save it again"
            ))
            .into());
        }
    }
    for s in saves {
        // Delivered to every listening server when the transaction commits.
        sqlx::query!("SELECT pg_notify('tachyon_schema', $1)", s.slug)
            .execute(&mut *tx)
            .await?;
    }
    Ok(outcomes(current, out))
}

/// Pass 1 for one part: what its diff would do to every live document.
/// `lookup` and `targets` give every collection after the change, by slug: its schema and
/// its ID, to check stored links against new `filterOptions`; `renamed`, the parts of the
/// change that rename fields.
async fn scan(
    conn: &mut PgConnection,
    part: &Part,
    changes: SchemaDiff,
    lookup: &(dyn Fn(&str) -> Option<CollectionSchema> + Sync),
    targets: &HashMap<String, Uuid>,
    renamed: &Renamed<'_>,
) -> Result<Preview, ChangeError> {
    let (old, new) = (&part.old, &part.new);
    let mut p = Preview {
        indexes: index_changes(part.id, old, new),
        ..Preview::of(changes)
    };
    let data = new.data();
    let unique: Vec<&str> = data
        .iter()
        .filter(|f| f.is_unique())
        .map(|f| f.name.as_str())
        .collect();
    // Relationships whose targets changed: links are reshaped, and dropped where their
    // collection is no longer allowed.
    let links = &p.diff.links;
    let losses: Vec<(String, Loss)> = p
        .diff
        .changes
        .iter()
        .filter_map(|c| match c {
            Change::Removed { path, .. } => Some((path.clone(), Loss::Removed)),
            Change::TypeChanged { path, to, .. } => Some((
                path.clone(),
                Loss::Retyped {
                    stored: old_path(&part.renames, path),
                    // As `migrate_document` prunes them: these store nothing.
                    gone: matches!(*to, "virtual" | "join"),
                },
            )),
            Change::Retargeted { path, .. } => Some((path.clone(), Loss::Retargeted)),
            _ => None,
        })
        .collect();
    for (path, _) in &losses {
        p.holding.insert(path.clone(), 0);
    }
    let mut lost = vec![false; losses.len()];
    let mut seen: HashMap<&str, HashSet<String>> = HashMap::new();
    let mut duplicates = BTreeSet::new();
    // A change to any `filterOptions` rechecks every filtered link: one that no longer fits
    // would refuse the document's next publish, so it counts as not validating.
    let refilter = old.link_filters() != new.link_filters();
    // Slugs copied from a field before this change gives it a read rule stay as stored.
    let ruled = match part.saved {
        true => new.ruled_slug_sources(old, &part.renames),
        false => Vec::new(),
    };
    let mut after = None;
    loop {
        let rows = batch(&mut *conn, part.id, after).await?;
        let Some(last) = rows.last() else { break };
        after = Some(last.id);
        let mut checked: Vec<(Uuid, Vec<FieldError>)> = Vec::new();
        let mut filtered = Vec::new();
        for row in rows.iter().filter(|r| r.live) {
            p.documents += 1;
            for (field, slug) in &ruled {
                let held = |copy: &Option<Map<String, Value>>| {
                    copy.as_ref()
                        .and_then(|c| c.get(slug))
                        .and_then(Value::as_str)
                        .is_some_and(|v| !v.is_empty())
                };
                if held(&row.data) || held(&row.draft) {
                    *p.slug_copies.entry(field.clone()).or_default() += 1;
                }
            }
            lost.fill(false);
            // A draft loses what its next publish would; one the same as the published copy
            // loses nothing more.
            let mut draft_dropped = false;
            if !losses.is_empty()
                && let Some(draft) = &row.draft
                && row.data.as_ref() != Some(draft)
            {
                draft_dropped = check_copy(part, links, &losses, draft, Mode::Draft, &mut lost).2;
            }
            let checked_copy = row
                .data
                .as_ref()
                .map(|d| check_copy(part, links, &losses, d, Mode::Full, &mut lost));
            for ((path, _), _) in losses.iter().zip(&lost).filter(|(_, l)| **l) {
                if let Some(n) = p.holding.get_mut(path) {
                    *n += 1;
                }
            }
            // A document loses a link when either copy does, as `holding` counts it.
            let dropped = checked_copy.as_ref().is_some_and(|(_, _, d)| *d);
            if dropped || draft_dropped {
                p.cleared += 1;
            }
            // A draft is checked when it's published, and drafts needn't be unique.
            let Some((migrated, errors, _)) = checked_copy else {
                continue;
            };
            if refilter {
                filtered.extend(
                    relations(data, &migrated)
                        .into_iter()
                        .filter(|r| r.filter_options.is_some())
                        .map(|r| (checked.len(), r)),
                );
            }
            checked.push((row.id, errors));
            for field in &unique {
                if let Some(value) = migrated.get(*field)
                    && !seen.entry(*field).or_default().insert(unique_key(value))
                {
                    duplicates.insert((*field).to_owned());
                }
            }
        }
        for (i, at) in unfit(&mut *conn, filtered, lookup, targets, renamed).await? {
            checked[i].1.push(FieldError {
                path: at,
                message: crate::documents::MISSING_LINK.into(),
            });
        }
        for (id, errors) in checked.into_iter().filter(|(_, e)| !e.is_empty()) {
            p.invalid += 1;
            if p.examples.len() < MAX_EXAMPLES {
                p.examples.push(InvalidDocument { id, errors });
            }
        }
    }
    p.duplicates = duplicates.into_iter().collect();
    if old.versions != new.versions {
        p.pruned = prune(&mut *conn, part.id, kept(new), false).await?;
    }
    if old.upload.is_some() && new.upload.is_none() {
        p.holding_files = crate::files::holding_documents(&mut *conn, part.id).await?;
    }
    p.name_clashes = crate::files::name_clashes_in(
        &mut *conn,
        part.id,
        old.uploads(),
        new.uploads(),
        &part.renames,
    )
    .await?;
    p.needs_confirmation = p.diff.is_destructive()
        || p.invalid > 0
        || p.pruned > 0
        || p.holding_files > 0
        || !p.slug_copies.is_empty();
    Ok(p)
}

/// A change that can lose data, as `scan` counts it in each document.
enum Loss {
    /// A removed field or block type: lost where the copy holds a value.
    Removed,
    /// A retyped field: lost where the copy holds a value at `stored`, its path before
    /// renames, that the new field refuses, or any value when it stores nothing (`gone`).
    Retyped { stored: String, gone: bool },
    /// A retargeted link: lost where a link the new targets refuse is dropped.
    Retargeted,
}

/// One copy of a document in `part`, migrated and relinked as a write would, with its
/// errors as `mode` judges them and whether a link was dropped. Sets `lost[i]` for each of
/// `losses` the copy loses.
fn check_copy(
    part: &Part,
    links: &[LinkChange],
    losses: &[(String, Loss)],
    copy: &Map<String, Value>,
    mode: Mode,
    lost: &mut [bool],
) -> (Map<String, Value>, Vec<FieldError>, bool) {
    let (old, new) = (part.old.data(), part.new.data());
    for (i, (path, loss)) in losses.iter().enumerate() {
        if matches!(loss, Loss::Removed) && !lost[i] && holds_value(old, copy, path) {
            lost[i] = true;
        }
    }
    let mut migrated = migrate_document(new, &part.renames, copy);
    // One link change at a time, as `relink` runs them, to tell each one's drops apart.
    let mut dropped = false;
    for link in links {
        if relink(new, &mut migrated, std::slice::from_ref(link)) {
            dropped = true;
            for (i, (path, loss)) in losses.iter().enumerate() {
                if matches!(loss, Loss::Retargeted) && *path == link.path {
                    lost[i] = true;
                }
            }
        }
    }
    let errors = validate_document_in(mode, new, &Value::Object(Map::new()), Some(&migrated))
        .err()
        .unwrap_or_default();
    // shortcut: past MAX_ERRORS a held value counts as lost; the errors that would say
    // otherwise were never built. Counting too many beats hiding a loss.
    let capped = errors.len() > MAX_ERRORS;
    // Each error mapped to the path a change names, once, for every retyped field.
    let mut named: Option<Vec<String>> = None;
    for (i, (path, loss)) in losses.iter().enumerate() {
        let Loss::Retyped { stored, gone } = loss else {
            continue;
        };
        if lost[i] {
            continue;
        }
        let refused = *gone
            || capped
            || named
                .get_or_insert_with(|| {
                    errors
                        .iter()
                        .map(|e| error_change_path(new, &migrated, &e.path))
                        .collect()
                })
                .iter()
                .any(|n| is_under(n, path));
        if refused && holds_value(old, copy, stored) {
            lost[i] = true;
        }
    }
    (migrated, errors, dropped)
}

/// A link, tagged with its document's place in a batch.
type Tagged = (usize, RelationRef);

/// The parts of a change that rename fields, by slug: each one's schema before the change
/// and its renames.
type Renamed<'a> = HashMap<&'a str, (&'a CollectionSchema, &'a Renames)>;

/// Of `links`, each tagged with its document's place in a batch, the published documents
/// that don't match their field's `filterOptions`, read as publishing reads them with no
/// caller's rules: each one's tag and where its document names it. A link to a document
/// that isn't there is left to the check at publish that it is.
async fn unfit(
    conn: &mut PgConnection,
    links: Vec<Tagged>,
    lookup: &(dyn Fn(&str) -> Option<CollectionSchema> + Sync),
    targets: &HashMap<String, Uuid>,
    renamed: &Renamed<'_>,
) -> Result<Vec<(usize, String)>, DbError> {
    // One group per filter and target collection, a handful per schema.
    let mut groups: Vec<(Map<String, Value>, String, Vec<Tagged>)> = Vec::new();
    for (i, r) in links {
        let Some(filter) = r.filter_options.clone() else {
            continue;
        };
        match groups
            .iter_mut()
            .find(|(f, slug, _)| *f == filter && *slug == r.relation_to)
        {
            Some((_, _, links)) => links.push((i, r)),
            None => groups.push((filter, r.relation_to.clone(), vec![(i, r)])),
        }
    }
    let mut out = Vec::new();
    for (filter, slug, links) in groups {
        let (Some(id), Some(target)) = (targets.get(&slug), lookup(&slug)) else {
            continue;
        };
        let reach = |s: &str| lookup(s).filter(|s| s.kind == CollectionKind::Collection);
        // The stored rows still hold the names a target this change renames had before,
        // so the filter runs as written for those.
        let (fields, filter) = match renamed.get(slug.as_str()) {
            Some((old, renames)) => (old.data(), filter_before_renames(renames, &filter)),
            None => (target.data(), filter),
        };
        // Checked against the target's fields when the schema was; one that doesn't parse
        // (naming a field the change adds to a renamed target) matches nothing.
        let parsed = parse_filter_with(fields, &Value::Object(filter), &reach)
            .ok()
            .filter(|f| match check_status(f, &target) {
                Ok(()) => true,
                Err(e) => {
                    let field = links.first().map_or("", |(_, r)| r.field.as_str());
                    tracing::warn!("the filterOptions of `{field}` matches nothing: {e}");
                    false
                }
            });
        let read = HashMap::from([(*id, Readable::published(None))]);
        let ids: Vec<Uuid> = links.iter().map(|(_, r)| r.id).collect();
        let found = |docs: Vec<(Uuid, crate::documents::Document)>| -> HashSet<Uuid> {
            docs.into_iter().map(|(_, d)| d.id).collect()
        };
        let there = found(get_many_matching(&mut *conn, &ids, &read, None).await?);
        let matched = match &parsed {
            Some(f) => found(get_many_matching(&mut *conn, &ids, &read, Some(f)).await?),
            None => HashSet::new(),
        };
        out.extend(
            links
                .into_iter()
                .filter(|(_, r)| there.contains(&r.id) && !matched.contains(&r.id))
                .map(|(i, r)| (i, r.at)),
        );
    }
    Ok(out)
}

/// How many versions a document keeps under `schema`: `None` for every one.
fn kept(schema: &CollectionSchema) -> Option<i64> {
    match &schema.versions {
        None => Some(0),
        Some(v) if v.max_versions == 0 => None,
        Some(v) => Some(v.max_versions.into()),
    }
}

/// Counts, or with `delete` deletes, a collection's versions past the newest `keep` of
/// each document. Never one a queued or running job holds, such as a scheduled publish's.
async fn prune(
    conn: &mut PgConnection,
    collection_id: Uuid,
    keep: Option<i64>,
    delete: bool,
) -> Result<i64, DbError> {
    let Some(keep) = keep else {
        return Ok(0);
    };
    // The same rows either way; counting stays a plain SELECT, so a preview runs on a
    // read-only transaction or a replica.
    let n = if delete {
        let dropped: Vec<Option<Uuid>> = sqlx::query_scalar!(
            r#"DELETE FROM versions WHERE id IN (
                   SELECT id FROM (
                       SELECT id, row_number() OVER (
                           PARTITION BY document_id ORDER BY created_at DESC, id DESC) AS n
                       FROM versions WHERE tenant_id = $1 AND collection_id = $2
                   ) ranked
                   WHERE n > $3 AND NOT EXISTS (
                       SELECT 1 FROM jobs j
                       WHERE j.tenant_id = $1 AND j.state IN ('queued', 'running')
                         AND j.payload->>'version' = ranked.id::text))
               RETURNING file_id"#,
            DEFAULT_TENANT,
            collection_id,
            keep,
        )
        .fetch_all(&mut *conn)
        .await?;
        let n = dropped.len().try_into().unwrap_or(i64::MAX);
        let files: Vec<Uuid> = dropped.into_iter().flatten().collect();
        crate::files::release_in(conn, &files).await?;
        n
    } else {
        sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM (
                   SELECT id, row_number() OVER (
                       PARTITION BY document_id ORDER BY created_at DESC, id DESC) AS n
                   FROM versions WHERE tenant_id = $1 AND collection_id = $2
               ) ranked
               WHERE n > $3 AND NOT EXISTS (
                   SELECT 1 FROM jobs j
                   WHERE j.tenant_id = $1 AND j.state IN ('queued', 'running')
                     AND j.payload->>'version' = ranked.id::text)"#,
            DEFAULT_TENANT,
            collection_id,
            keep,
        )
        .fetch_one(&mut *conn)
        .await?
    };
    Ok(n)
}

/// Refuses turning drafts off while a document's draft isn't what's published, its data or
/// its file, trashed documents included: there's no way to do it without publishing or
/// losing that work.
async fn check_no_pending_drafts(
    conn: &mut PgConnection,
    collection_id: Uuid,
) -> Result<(), ChangeError> {
    let row = sqlx::query!(
        r#"SELECT count(*) AS "n!", count(*) FILTER (WHERE deleted_at IS NOT NULL) AS "trashed!"
           FROM documents
           WHERE tenant_id = $1 AND collection_id = $2
             AND (draft IS DISTINCT FROM published OR published IS NULL
                  OR draft_file IS DISTINCT FROM published_file)"#,
        DEFAULT_TENANT,
        collection_id,
    )
    .fetch_one(&mut *conn)
    .await?;
    let trashed = match row.trashed {
        0 => String::new(),
        m => format!(" ({m} in trash)"),
    };
    match row.n {
        0 => Ok(()),
        1 => Err(ChangeError::PendingDrafts(format!(
            "1 document has an unpublished draft{trashed}; publish or delete it first"
        ))),
        n => Err(ChangeError::PendingDrafts(format!(
            "{n} documents have unpublished drafts{trashed}; publish or delete them first"
        ))),
    }
}

/// One copy of a document, or a version, as `part.new` stores it: valid ones normalized,
/// invalid ones as migrated, to fix on next edit. A draft (`Mode::Draft`) is judged as a
/// draft save would judge it, so a missing required field doesn't keep it unnormalized.
fn rewritten(
    part: &Part,
    links: &[LinkChange],
    data: &Map<String, Value>,
    mode: Mode,
) -> Map<String, Value> {
    let fields = part.new.data();
    let mut migrated = migrate_document(fields, &part.renames, data);
    relink(fields, &mut migrated, links);
    validate_document_in(mode, fields, &Value::Object(Map::new()), Some(&migrated))
        .unwrap_or(migrated)
}

/// Drafts turned off: every draft goes, with its links and its file reference (released
/// when nothing else holds it), and every scheduled publish or unpublish is cancelled.
/// Nothing is lost, since `check_no_pending_drafts` found each draft the same as what's
/// published.
async fn clear_drafts(conn: &mut PgConnection, collection_id: Uuid) -> Result<(), DbError> {
    sqlx::query!(
        "DELETE FROM relations r USING documents d
         WHERE r.from_doc = d.id AND r.copy = 'draft' AND d.tenant_id = $1 AND d.collection_id = $2",
        DEFAULT_TENANT,
        collection_id,
    )
    .execute(&mut *conn)
    .await?;
    let files: Vec<Option<Uuid>> = sqlx::query_scalar!(
        "WITH old AS (SELECT id, draft_file FROM documents
                      WHERE tenant_id = $1 AND collection_id = $2 FOR NO KEY UPDATE)
         UPDATE documents d SET draft = NULL, draft_file = NULL FROM old
         WHERE d.id = old.id
         RETURNING old.draft_file",
        DEFAULT_TENANT,
        collection_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    let files: Vec<Uuid> = files.into_iter().flatten().collect();
    crate::files::release_in(conn, &files).await?;
    // Publishing needs drafts, so what's scheduled could only fail; documents first, then
    // their jobs, the order every write locks them in.
    sqlx::query!(
        "UPDATE jobs SET state = 'cancelled', locked_until = NULL, finished_at = clock_timestamp()
         WHERE tenant_id = $1 AND collection_id = $2 AND kind IN ('publish', 'unpublish')
           AND state IN ('queued', 'running')",
        DEFAULT_TENANT,
        collection_id,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Drafts turned on: every document's draft starts as its published copy, links and file
/// included, trashed documents too.
async fn seed_drafts(conn: &mut PgConnection, collection_id: Uuid) -> Result<(), DbError> {
    sqlx::query!(
        "UPDATE documents SET draft = published, draft_file = published_file
         WHERE tenant_id = $1 AND collection_id = $2",
        DEFAULT_TENANT,
        collection_id,
    )
    .execute(&mut *conn)
    .await?;
    // The rewrite synced live drafts from nothing; a trashed one may hold stale rows.
    sqlx::query!(
        "DELETE FROM relations r USING documents d
         WHERE r.from_doc = d.id AND r.copy = 'draft' AND d.tenant_id = $1 AND d.collection_id = $2",
        DEFAULT_TENANT,
        collection_id,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "INSERT INTO relations (tenant_id, from_doc, copy, field_path, to_doc)
         SELECT r.tenant_id, r.from_doc, 'draft', r.field_path, r.to_doc
         FROM relations r JOIN documents d ON d.id = r.from_doc
         WHERE r.copy = 'published' AND d.tenant_id = $1 AND d.collection_id = $2",
        DEFAULT_TENANT,
        collection_id,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Pass 2 for one part: rewrites both copies of every document, deleted ones included so
/// a restore starts from the new fields, and every version, then builds its new unique
/// indexes. Returns a unique field whose index found duplicate values.
async fn rewrite(
    conn: &mut PgConnection,
    part: &Part,
    targets: &HashMap<String, Uuid>,
    links: &[LinkChange],
) -> Result<Option<String>, ChangeError> {
    let new = &part.new;
    let mut after = None;
    loop {
        let rows = batch(&mut *conn, part.id, after).await?;
        let Some(last) = rows.last() else { break };
        after = Some(last.id);
        for row in rows {
            let published = row
                .data
                .as_ref()
                .map(|d| rewritten(part, links, d, Mode::Full));
            let draft = row
                .draft
                .as_ref()
                .map(|d| rewritten(part, links, d, Mode::Draft));
            if published != row.data || draft != row.draft {
                let result = sqlx::query!(
                    "UPDATE documents SET published = $2, draft = $3 WHERE id = $1",
                    row.id,
                    published.as_ref().map(Json) as _,
                    draft.as_ref().map(Json) as _,
                )
                .execute(&mut *conn)
                .await;
                // A value that slipped past the scan meets the index `prebuild` made.
                if let Err(sqlx::Error::Database(e)) = &result
                    && e.is_unique_violation()
                {
                    let named = e.constraint().unwrap_or_default();
                    let field = wanted_indexes(part.id, new)
                        .into_iter()
                        .find(|w| w.name == named)
                        .map_or_else(String::new, |w| w.field);
                    return Ok(Some(field));
                }
                result?;
            }
            // Trashed documents keep their old link rows; a restore re-syncs both copies.
            if row.live {
                for (copy, data) in [(DocCopy::Published, &published), (DocCopy::Draft, &draft)] {
                    // Without drafts there are no draft rows to clear: skip the DELETE.
                    if copy == DocCopy::Draft && data.is_none() && !new.drafts() {
                        continue;
                    }
                    let links: Vec<Relation> = data
                        .iter()
                        .flat_map(|d| relations(new.data(), d))
                        .filter_map(|r| {
                            Some(Relation {
                                path: r.path,
                                at: r.at,
                                field: r.field,
                                collection_id: *targets.get(&r.relation_to)?,
                                id: r.id,
                            })
                        })
                        .collect();
                    sync_relations(&mut *conn, row.id, copy, &links).await?;
                }
            }
        }
    }
    let mut after: Option<Uuid> = None;
    loop {
        let rows = sqlx::query!(
            r#"SELECT id, kind, data AS "data: Json<Map<String, Value>>" FROM versions
               WHERE tenant_id = $1 AND collection_id = $2 AND ($3::uuid IS NULL OR id > $3)
               ORDER BY id
               LIMIT $4"#,
            DEFAULT_TENANT,
            part.id,
            after,
            BATCH,
        )
        .fetch_all(&mut *conn)
        .await?;
        let Some(last) = rows.last() else { break };
        after = Some(last.id);
        for v in rows {
            let mode = match v.kind == DocCopy::Draft.as_str() {
                true => Mode::Draft,
                false => Mode::Full,
            };
            let data = rewritten(part, links, &v.data.0, mode);
            if data != v.data.0 {
                sqlx::query!(
                    "UPDATE versions SET data = $2 WHERE id = $1",
                    v.id,
                    Json(&data) as _
                )
                .execute(&mut *conn)
                .await?;
            }
        }
    }

    // Each unique index the change adds was built before this transaction (`prebuild`).
    // One missing is one a duplicate failed, a value that slipped past the scan: the whole
    // change rolls back rather than leave a unique field without its constraint.
    let old = wanted_indexes(part.id, &part.old);
    Ok(unique_missing(&mut *conn, part.id, new, &old)
        .await?
        .into_iter()
        .next())
}

/// The fields of `schema`'s unique indexes, other than those in `had`, that `collection`
/// doesn't have valid.
async fn unique_missing(
    conn: &mut PgConnection,
    collection: Uuid,
    schema: &CollectionSchema,
    had: &[Wanted],
) -> Result<Vec<String>, DbError> {
    let existing = existing_indexes(&mut *conn, collection).await?;
    Ok(wanted_indexes(collection, schema)
        .into_iter()
        .filter(|w| w.unique && !had.iter().any(|h| h.name == w.name))
        .filter(|w| !existing.iter().any(|e| e.name == w.name && e.valid))
        .map(|w| w.field)
        .collect())
}

/// How a unique index sees a value: numbers by numeric value, so 1 and 1.0 collide.
fn unique_key(value: &Value) -> String {
    match value {
        Value::Number(n) => n.as_f64().map_or_else(|| n.to_string(), |f| f.to_string()),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_change_building_an_index_minds_the_whole_documents_table() {
        assert!(fits(2_000, 1_000_000, false, 2_000), "builds nothing");
        assert!(!fits(2_001, 0, false, 2_000), "too many rows of its own");
        assert!(fits(10, 100_000, true, 2_000), "at the index limit");
        assert!(!fits(10, 100_001, true, 2_000), "over it");
        assert!(
            fits(0, i64::MAX, true, i64::MAX),
            "a limit too big to multiply"
        );
    }

    #[test]
    fn a_versions_only_scope_names_the_versions() {
        let scope = ConfirmationScope {
            fields: false,
            versions: 340,
            files: 0,
            slug_copies: BTreeMap::new(),
        };
        assert_eq!(scope.what(), "This change deletes 340 old versions.");
        assert_eq!(
            ConfirmationScope {
                fields: false,
                versions: 1,
                files: 0,
                slug_copies: BTreeMap::new(),
            }
            .what(),
            "This change deletes 1 old version."
        );
    }

    #[test]
    fn a_scope_with_fields_keeps_the_field_warning() {
        assert_eq!(
            ConfirmationScope {
                fields: true,
                versions: 0,
                files: 0,
                slug_copies: BTreeMap::new(),
            }
            .what(),
            "This change removes or retypes fields, or leaves documents that won't validate."
        );
    }

    #[test]
    fn a_scope_with_both_names_both() {
        assert_eq!(
            ConfirmationScope {
                fields: true,
                versions: 340,
                files: 0,
                slug_copies: BTreeMap::new(),
            }
            .what(),
            "This change removes or retypes fields, or leaves documents that won't validate, and deletes 340 old versions."
        );
    }

    #[test]
    fn combining_scopes_adds_versions_and_keeps_either_field_warning() {
        let fields = ConfirmationScope {
            fields: true,
            versions: 0,
            files: 0,
            slug_copies: BTreeMap::new(),
        };
        let versions = ConfirmationScope {
            fields: false,
            versions: 2,
            files: 0,
            slug_copies: BTreeMap::new(),
        };
        assert_eq!(
            fields.clone().combine(versions.clone()),
            ConfirmationScope {
                fields: true,
                versions: 2,
                files: 0,
                slug_copies: BTreeMap::new(),
            }
        );
        assert_eq!(
            versions.combine(fields),
            ConfirmationScope {
                fields: true,
                versions: 2,
                files: 0,
                slug_copies: BTreeMap::new(),
            }
        );
    }

    #[test]
    fn a_scope_with_files_counts_their_documents_first() {
        let scope = |files| ConfirmationScope {
            fields: true,
            versions: 0,
            files,
            slug_copies: BTreeMap::new(),
        };
        let fields =
            "This change removes or retypes fields, or leaves documents that won't validate.";
        assert_eq!(
            scope(2).what(),
            format!("2 documents hold files; they'll be removed. {fields}")
        );
        assert_eq!(
            scope(1).what(),
            format!("1 document holds files; they'll be removed. {fields}")
        );
        assert_eq!(scope(1).combine(scope(2)).files, 3);
    }

    #[sqlx::test(migrator = "crate::MIGRATOR")]
    async fn a_commit_seen_late_gets_its_index_back(pool: PgPool) {
        let posts = |unique: bool| -> CollectionSchema {
            serde_json::from_value(serde_json::json!({"slug": "posts",
                "fields": [{"name": "title", "type": "text", "unique": unique}]}))
            .unwrap()
        };
        let id = crate::collections::create(&pool, &posts(false))
            .await
            .unwrap()
            .id;
        let unique = posts(true);
        let save = Save {
            slug: "posts",
            schema: &unique,
            renames: &Renames::new(),
            new: false,
            version: None,
            allow_skip_safe_fetch: false,
        };
        let built = prebuild(&pool, &[save]).await.unwrap();
        // The commit's answer was lost, and it isn't visible yet: the first reconcile goes
        // by the old schema and drops the index.
        built.settle(&pool).await;
        let valid = async || {
            let mut conn = pool.acquire().await.unwrap();
            let existing = existing_indexes(&mut conn, id).await.unwrap();
            existing
                .iter()
                .any(|e| e.valid && e.name.starts_with("documents_uq_"))
        };
        assert!(!valid().await, "dropped by the first reconcile");
        // Then the commit lands.
        sqlx::query("UPDATE collections SET schema = $2 WHERE id = $1")
            .bind(id)
            .bind(Json(&unique))
            .execute(&pool)
            .await
            .unwrap();
        for _ in 0..100 {
            if valid().await {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("the second reconcile never built the index back");
    }
}
