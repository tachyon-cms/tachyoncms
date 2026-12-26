//! Per-collection expression indexes. DDL can't take bind parameters, so the statements are
//! built from schema-validated field names (re-checked inside `field_expr`) and a `Uuid`.

use sqlx::pool::PoolConnection;
use sqlx::types::Json;
use sqlx::{AssertSqlSafe, PgConnection, PgPool, Postgres};
use tachyon_core::CollectionSchema;
use tachyon_core::query::{DocCopy, ValueKind, value_kind};
use uuid::Uuid;

use crate::DbError;
use crate::query::{field_expr, field_expr_for};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexKind {
    Unique,
    /// Filters, and sorts lowest first.
    Filter,
    /// Sorts highest first. One B-tree can't keep missing values last in both directions.
    FilterDesc,
    /// `Filter` on the draft copy, where drafts are on: the admin's lists read drafts.
    FilterDraft,
    /// `FilterDesc` on the draft copy.
    FilterDraftDesc,
    /// Equality on the published copy: an upload's hash lookups.
    Equal,
    /// Equality on the draft copy, where drafts are on.
    EqualDraft,
}

/// A stable name under Postgres's 63-byte limit. The comparison kind is part of the hash,
/// so retyping a field yields a new name and reconcile replaces the index.
pub fn index_name(collection_id: Uuid, field: &str, kind: IndexKind, value: ValueKind) -> String {
    let tag = match value {
        ValueKind::Text => b't',
        ValueKind::Number => b'n',
        ValueKind::Boolean => b'b',
        ValueKind::Date => b'd',
        ValueKind::List => b'l',
        ValueKind::LinkList => b'k',
        ValueKind::Point => b'p',
        // Never indexed (`is_indexable`), but named like any other kind.
        ValueKind::RichText => b'r',
    };
    // FNV-1a: tiny, stable across releases, and good enough to avoid collisions here.
    // Ascending names predate the other kinds, so only the others add bytes. Each starts
    // with a byte no field name has, so no field and kind can spell another's.
    let direction: &[u8] = match kind {
        IndexKind::Unique | IndexKind::Filter => b"",
        IndexKind::FilterDesc => b"-",
        IndexKind::Equal => b"=",
        IndexKind::EqualDraft => b"=d",
        IndexKind::FilterDraft => b":d",
        IndexKind::FilterDraftDesc => b"-:d",
    };
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in collection_id
        .as_bytes()
        .iter()
        .chain(field.as_bytes())
        .chain([tag].iter())
        .chain(direction)
    {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    let prefix = match kind {
        IndexKind::Unique => "uq",
        IndexKind::Filter
        | IndexKind::FilterDesc
        | IndexKind::FilterDraft
        | IndexKind::FilterDraftDesc => "ix",
        IndexKind::Equal | IndexKind::EqualDraft => "eq",
    };
    format!("documents_{prefix}_{hash:016x}")
}

/// An index a collection's schema asks for.
pub(crate) struct Wanted {
    pub name: String,
    pub field: String,
    pub kind: IndexKind,
    pub unique: bool,
    /// Everything after `CREATE [UNIQUE] INDEX [CONCURRENTLY] <name> `.
    pub definition: String,
}

pub(crate) fn wanted_indexes(collection_id: Uuid, schema: &CollectionSchema) -> Vec<Wanted> {
    let scope = format!("WHERE collection_id = '{collection_id}' AND deleted_at IS NULL");
    let mut out = Vec::new();
    for f in schema.data() {
        let Some(value) = value_kind(&f.kind) else {
            continue;
        };
        let expr = field_expr(std::slice::from_ref(&f.name), value);
        let draft = field_expr_for(DocCopy::Draft, std::slice::from_ref(&f.name), value);
        let mut want = |kind: IndexKind, definition: String| {
            out.push(Wanted {
                name: index_name(collection_id, &f.name, kind, value),
                field: f.name.clone(),
                kind,
                unique: kind == IndexKind::Unique,
                definition,
            });
        };
        if f.is_unique() {
            want(
                IndexKind::Unique,
                format!("ON documents (({expr})) {scope}"),
            );
        }
        // Both match `query::order_by`: missing values last, ties newest first.
        if f.filterable {
            want(
                IndexKind::Filter,
                format!("ON documents (({expr}), id DESC) {scope}"),
            );
            want(
                IndexKind::FilterDesc,
                format!("ON documents (({expr}) DESC NULLS LAST, id DESC) {scope}"),
            );
            // A draft list sorted by the field seeks too. They cost a draft save its
            // heap-only update: about 0.04 ms and 0.7 kB of WAL more per save.
            if schema.drafts() {
                want(
                    IndexKind::FilterDraft,
                    format!("ON documents (({draft}), id DESC) {scope}"),
                );
                want(
                    IndexKind::FilterDraftDesc,
                    format!("ON documents (({draft}) DESC NULLS LAST, id DESC) {scope}"),
                );
            }
        }
        // `content push` finds an upload by hash on either copy, so both get an index.
        if schema.uploads().is_some() && HASHES.contains(&f.name.as_str()) {
            want(IndexKind::Equal, format!("ON documents (({expr})) {scope}"));
            if schema.drafts() {
                want(
                    IndexKind::EqualDraft,
                    format!("ON documents (({draft})) {scope}"),
                );
            }
        }
    }
    out
}

/// The built-in upload fields looked up by equality.
const HASHES: &[&str] = &["sha256", "storedSha256"];

impl Wanted {
    /// How a person reads it in a preview: `title (unique)`.
    pub fn label(&self) -> String {
        let kind = match self.kind {
            IndexKind::Unique => "unique",
            IndexKind::Filter => "filter",
            IndexKind::FilterDesc => "filter desc",
            IndexKind::Equal => "equal",
            IndexKind::EqualDraft => "equal draft",
            IndexKind::FilterDraft => "filter draft",
            IndexKind::FilterDraftDesc => "filter desc draft",
        };
        format!("{} ({kind})", self.field)
    }
}

/// Makes a collection's indexes match its schema: creates missing ones, drops ones no field
/// asks for any more, and rebuilds any a failed `CREATE INDEX CONCURRENTLY` left invalid.
/// Only touches indexes it names itself. A per-collection advisory lock stops two servers
/// reconciling at once, and the schema is read inside that lock so the newest one wins.
pub async fn reconcile_indexes(pool: &PgPool, collection_id: Uuid) -> Result<(), DbError> {
    reconcile_indexes_by(pool, collection_id, None).await
}

/// `reconcile_indexes`, giving up with `BUSY` if it's still waiting for a lock at `until`.
/// What it built or dropped before then stays; the next reconcile does the rest.
pub async fn reconcile_indexes_by(
    pool: &PgPool,
    collection_id: Uuid,
    until: Option<tokio::time::Instant>,
) -> Result<(), DbError> {
    let mut conn = session(pool).await?;
    take_lock(&mut conn, collection_id, until).await?;
    reconcile_locked(&mut conn, collection_id, until).await
}

fn lock_key(collection_id: Uuid) -> i64 {
    i64::from_le_bytes(collection_id.as_bytes()[..8].try_into().expect("8 bytes"))
}

/// A connection of its own for index work: ended when dropped, so the advisory locks it
/// takes end with it, and with no statement limit, so a build can take as long as it takes.
pub(crate) async fn session(pool: &PgPool) -> Result<PoolConnection<Postgres>, DbError> {
    let mut conn = pool.acquire().await?;
    conn.close_on_drop();
    sqlx::query("SET statement_timeout = 0")
        .execute(&mut *conn)
        .await?;
    Ok(conn)
}

/// What a schema change answers when another holds what it needs past its wait.
pub const BUSY: &str = "another schema change or index build is running; try again in a moment";

/// Takes `collection_id`'s index lock on `conn`'s session, giving up with `BUSY` at
/// `until`. A session may hold several, so one connection serves every collection a
/// change reaches.
pub(crate) async fn take_lock(
    conn: &mut PgConnection,
    collection_id: Uuid,
    until: Option<tokio::time::Instant>,
) -> Result<(), DbError> {
    take(conn, lock_key(collection_id), until).await
}

/// How often `take` tries a lock that's held.
const POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// Takes the session advisory lock `key`, trying again until it's free rather than waiting
/// in a statement: a statement waiting holds a snapshot, which a concurrent index build
/// waits out, while the build's session may hold the lock it waits for.
async fn take(
    conn: &mut PgConnection,
    key: i64,
    until: Option<tokio::time::Instant>,
) -> Result<(), DbError> {
    loop {
        let taken: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(key)
            .fetch_one(&mut *conn)
            .await?;
        if taken {
            return Ok(());
        }
        if until.is_some_and(|u| tokio::time::Instant::now() >= u) {
            return Err(DbError::Refused(BUSY.into()));
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Drops indexes this module named for a collection that doesn't exist: ones a schema
/// change built for a new collection before it was cut short. One still being made holds
/// its collection's lock, so it's left alone.
pub async fn drop_orphans(pool: &PgPool) -> Result<(), DbError> {
    let orphans = sqlx::query!(
        r#"SELECT c.relname AS "name!",
                  substring(pg_get_expr(i.indpred, i.indrelid)
                            FROM 'collection_id = ''([0-9a-f-]{36})''::uuid')::uuid AS "collection"
           FROM pg_index i
           JOIN pg_class c ON c.oid = i.indexrelid
           WHERE i.indrelid = 'documents'::regclass
             AND left(c.relname, 13) IN ('documents_uq_', 'documents_ix_', 'documents_eq_')"#,
    )
    .fetch_all(pool)
    .await?;
    for o in orphans {
        let Some(collection) = o.collection else {
            continue;
        };
        let gone = sqlx::query_scalar!(
            r#"SELECT NOT EXISTS (SELECT 1 FROM collections WHERE id = $1) AS "gone!""#,
            collection
        )
        .fetch_one(pool)
        .await?;
        if !gone {
            continue;
        }
        let mut conn = session(pool).await?;
        let free: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(lock_key(collection))
            .fetch_one(&mut *conn)
            .await?;
        // Looked at again under the lock: a create may have committed in between.
        let gone = sqlx::query_scalar!(
            r#"SELECT NOT EXISTS (SELECT 1 FROM collections WHERE id = $1) AS "gone!""#,
            collection
        )
        .fetch_one(&mut *conn)
        .await?;
        if free && gone {
            let quoted = o.name.replace('"', "\"\"");
            concurrently(
                &mut conn,
                format!("DROP INDEX CONCURRENTLY IF EXISTS \"{quoted}\""),
                None,
            )
            .await?;
        }
    }
    Ok(())
}

/// The indexes every collection's lists sort on by time, `(time DESC, id DESC)` on live
/// documents: the draft copy's `updated_at`, the published copy's own
/// `published_updated_at`, and `created_at`, which both share. Descending, that's the
/// order itself; ascending (`time ASC, id DESC`), Postgres walks it backwards and sorts
/// only each run of equal times. Built here rather than by a migration so a server's start
/// never waits on, or dies in, a build: until they exist, lists are right, just slower.
pub const TIME_INDEXES: [(&str, &str); 3] = [
    ("documents_updated", "updated_at"),
    ("documents_published_updated", "published_updated_at"),
    ("documents_created", "created_at"),
];

/// The failed jobs, latest failure first, as the jobs list reads them with `state=failed`
/// (`jobs::list`): its name, and its definition after the name.
pub const JOBS_FAILED: (&str, &str) = (
    "jobs_failed",
    "ON jobs (tenant_id, finished_at DESC) WHERE state = 'failed'",
);

/// Builds any of `TIME_INDEXES`, then `JOBS_FAILED` (the name predates it), that's
/// missing, after dropping one a build cut short left invalid and any leftover of a
/// `REINDEX CONCURRENTLY` (`<name>_ccnew`, `_ccold`). Under the build lock, which is taken
/// by polling, so a server waiting its turn holds no snapshot for the build to wait out;
/// what's there is read once the lock is held.
///
/// This is where an index on a table that already has rows goes, never a migration (see
/// `scripts/check_migrations.py`). Another `(tenant_id, collection_id, <column> DESC, id
/// DESC)` index on live documents is one more `TIME_INDEXES` entry; any other is one more
/// `(table, name, definition)` in this loop, as `JOBS_FAILED` is, one index per turn of the
/// lock. Keep its name off the `documents_uq_`, `documents_ix_` and `documents_eq_`
/// prefixes: reconcile and `drop_orphans` own those.
pub async fn ensure_time_indexes(pool: &PgPool) -> Result<(), DbError> {
    let mut conn = session(pool).await?;
    let indexes = TIME_INDEXES
        .into_iter()
        .map(|(name, column)| {
            (
                "documents",
                name,
                format!(
                    "ON documents (tenant_id, collection_id, {column} DESC, id DESC) \
                     WHERE deleted_at IS NULL"
                ),
            )
        })
        .chain([("jobs", JOBS_FAILED.0, JOBS_FAILED.1.to_owned())]);
    // One at a time, so a schema change waiting on the lock waits out one build, not all.
    // Between them the lock is left free for longer than a waiter's poll, so it gets a turn.
    for (i, (table, name, definition)) in indexes.enumerate() {
        if i > 0 {
            tokio::time::sleep(POLL * 4).await;
        }
        take(&mut conn, BUILDING, None).await?;
        let result = ensure_index(&mut conn, table, name, &definition).await;
        sqlx::query("SELECT pg_advisory_unlock($1)")
            .bind(BUILDING)
            .execute(&mut *conn)
            .await?;
        result?;
    }
    Ok(())
}

/// Builds index `name` on `table` as `CREATE INDEX CONCURRENTLY <name> <definition>`
/// unless a valid one is there, first dropping an invalid one and any `REINDEX
/// CONCURRENTLY` leftover. `name` and `definition` are ours, never input.
async fn ensure_index(
    conn: &mut PgConnection,
    table: &str,
    name: &str,
    definition: &str,
) -> Result<(), DbError> {
    let existing: Vec<(String, bool)> = sqlx::query_as(
        "SELECT c.relname::text, i.indisvalid FROM pg_index i
         JOIN pg_class c ON c.oid = i.indexrelid
         WHERE i.indrelid = $2::regclass
           AND (c.relname = $1 OR c.relname ~ ('^' || $1 || '_cc(new|old)[0-9]*$'))",
    )
    .bind(name)
    .bind(table)
    .fetch_all(&mut *conn)
    .await?;
    // A `REINDEX CONCURRENTLY` run by hand on one of these as a server starts can have its
    // `_ccnew` taken for a leftover: Postgres aborts one side, and the next start repairs it.
    for (index, valid) in &existing {
        if index != name || !valid {
            ddl(
                &mut *conn,
                format!("DROP INDEX CONCURRENTLY IF EXISTS {index}"),
            )
            .await?;
        }
    }
    if !existing
        .iter()
        .any(|(index, valid)| index == name && *valid)
    {
        ddl(
            &mut *conn,
            format!("CREATE INDEX CONCURRENTLY {name} {definition}"),
        )
        .await?;
    }
    Ok(())
}

async fn reconcile_locked(
    conn: &mut PgConnection,
    collection_id: Uuid,
    until: Option<tokio::time::Instant>,
) -> Result<(), DbError> {
    let schema = sqlx::query_scalar!(
        r#"SELECT schema AS "schema: Json<CollectionSchema>" FROM collections WHERE id = $1"#,
        collection_id,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(DbError::NotFound)?
    .0;
    let wanted = wanted_indexes(collection_id, &schema);
    let existing = existing_indexes(&mut *conn, collection_id).await?;

    for index in &existing {
        if !index.valid || !wanted.iter().any(|w| w.name == index.name) {
            let quoted = index.name.replace('"', "\"\"");
            concurrently(
                &mut *conn,
                format!("DROP INDEX CONCURRENTLY IF EXISTS \"{quoted}\""),
                until,
            )
            .await?;
        }
    }
    for w in wanted {
        if !existing.iter().any(|i| i.name == w.name && i.valid) {
            let unique = if w.unique { "UNIQUE " } else { "" };
            concurrently(
                &mut *conn,
                format!(
                    "CREATE {unique}INDEX CONCURRENTLY {} {}",
                    w.name, w.definition
                ),
                until,
            )
            .await?;
        }
    }
    Ok(())
}

pub(crate) struct Existing {
    pub name: String,
    pub valid: bool,
}

/// Indexes this module created for the collection (by name prefix and predicate).
pub(crate) async fn existing_indexes(
    conn: &mut PgConnection,
    collection_id: Uuid,
) -> Result<Vec<Existing>, DbError> {
    Ok(sqlx::query_as!(
        Existing,
        r#"SELECT c.relname AS "name!", i.indisvalid AS "valid!"
           FROM pg_index i
           JOIN pg_class c ON c.oid = i.indexrelid
           WHERE i.indrelid = 'documents'::regclass
             AND left(c.relname, 13) IN ('documents_uq_', 'documents_ix_', 'documents_eq_')
             AND pg_get_expr(i.indpred, i.indrelid) LIKE '%' || $1 || '%'"#,
        format!("collection_id = '{collection_id}'::uuid"),
    )
    .fetch_all(&mut *conn)
    .await?)
}

pub(crate) async fn ddl(conn: &mut PgConnection, sql: String) -> Result<(), DbError> {
    sqlx::query(AssertSqlSafe(sql)).execute(&mut *conn).await?;
    Ok(())
}

/// Held around each concurrent build or drop on `documents`, and the heal builds on `jobs`
/// (`ensure_time_indexes`). Two at once, even for different collections, can deadlock: each waits out the other's transaction. They take turns on
/// the table anyway, so nothing is lost by queueing here.
pub const BUILDING: i64 = 0x7461_6368_7969_6478;

/// `ddl` for a `CREATE` or `DROP INDEX CONCURRENTLY`, one at a time across every server.
/// The wait for its turn ends at `until`, with `BUSY`.
pub(crate) async fn concurrently(
    conn: &mut PgConnection,
    sql: String,
    until: Option<tokio::time::Instant>,
) -> Result<(), DbError> {
    take(&mut *conn, BUILDING, until).await?;
    let result = ddl(&mut *conn, sql).await;
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(BUILDING)
        .execute(&mut *conn)
        .await?;
    result
}
