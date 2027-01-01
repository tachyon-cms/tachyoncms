//! PostgreSQL storage for TachyonCMS.

pub mod audit;
pub mod auth;
pub mod collections;
pub mod documents;
pub mod files;
pub mod folders;
pub mod indexes;
pub mod jobs;
pub mod locks;
pub mod query;
pub mod rates;
pub mod schema_change;
pub mod transfers;
pub mod tx;
pub mod versions;

pub use documents::DocCopy;
pub use sqlx::PgPool;
pub use tx::{End, in_tx, roll_back};
use uuid::Uuid;

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!();

/// Whether the migrations applied to `pool`'s database are exactly the ones this binary
/// carries, each with the same checksum, so a command that doesn't migrate may run against
/// it. Only successful ones count; a database never migrated doesn't match.
pub async fn migrations_match(pool: &PgPool) -> Result<bool, DbError> {
    let applied: Vec<(i64, Vec<u8>)> = match sqlx::query_as(
        "SELECT version, checksum FROM _sqlx_migrations WHERE success ORDER BY version",
    )
    .fetch_all(pool)
    .await
    {
        Ok(v) => v,
        // undefined_table: never migrated.
        Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("42P01") => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let mut ours: Vec<(i64, Vec<u8>)> = MIGRATOR
        .iter()
        .filter(|m| m.migration_type.is_up_migration())
        .map(|m| (m.version, m.checksum.to_vec()))
        .collect();
    ours.sort_unstable();
    Ok(applied == ours)
}

/// How long a serving connection's transaction may sit idle before Postgres ends it: past
/// any storage call a job makes inside one, short of leaving locks held for good.
pub const IDLE_IN_TRANSACTION: std::time::Duration = std::time::Duration::from_secs(600);

/// A pool for serving requests, whose statements Postgres cancels after `statement`: a
/// request's time limit only stops waiting for its query, which would otherwise carry on.
/// Schema changes and index builds, which may rightly take longer, lift it for themselves.
pub fn serving_pool(statement: std::time::Duration) -> sqlx::postgres::PgPoolOptions {
    let (statement, idle) = (
        format!("{}ms", statement.as_millis()),
        format!("{}ms", IDLE_IN_TRANSACTION.as_millis()),
    );
    sqlx::postgres::PgPoolOptions::new().after_connect(move |conn, _| {
        let (statement, idle) = (statement.clone(), idle.clone());
        Box::pin(async move {
            sqlx::query(
                "SELECT set_config('statement_timeout', $1, false),
                        set_config('idle_in_transaction_session_timeout', $2, false)",
            )
            .bind(statement)
            .bind(idle)
            .execute(conn)
            .await
            .map(drop)
        })
    })
}

/// Lifts the statement limit `serving_pool` sets for the rest of `conn`'s transaction.
pub(crate) async fn unlimited(conn: &mut sqlx::PgConnection) -> Result<(), DbError> {
    sqlx::query("SET LOCAL statement_timeout = 0")
        .execute(conn)
        .await?;
    Ok(())
}

/// Every row belongs to a tenant. Until multi-tenancy ships, this is the only one.
pub const DEFAULT_TENANT: Uuid = Uuid::from_u128(1);

/// A collection, and the version of its schema a write was judged against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchemaAt {
    pub collection: Uuid,
    pub version: i32,
}

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("not found")]
    NotFound,
    #[error("{0} already exists")]
    Conflict(String),
    /// Field-level problems only the database can spot, such as a link to a missing document.
    #[error("invalid document")]
    Validation(Vec<tachyon_core::FieldError>),
    /// A unique index rejected the write. Holds the constraint name.
    #[error("unique violation on {0}")]
    UniqueViolation(String),
    /// Other live documents still link to this one.
    #[error("referenced by {0} documents")]
    Referenced(i64),
    /// A list request that can't be answered as asked.
    #[error("{0}")]
    InvalidQuery(&'static str),
    /// The caller may only change documents they created, and this isn't one.
    #[error("not the owner")]
    NotOwner,
    /// The stored document doesn't match the caller's update or delete rule.
    #[error("refused by an access rule")]
    Forbidden,
    /// A change the rules don't allow, explained in a sentence for the person making it.
    #[error("{0}")]
    Refused(String),
    /// A schema other schemas use, such as a shared block a collection names, explained in
    /// a sentence.
    #[error("{0}")]
    SchemaInUse(String),
    /// The stored schema isn't at the version the caller last read. `label` is its plural
    /// label, else its slug.
    #[error("{label} changed since it was read")]
    Stale { label: String },
    /// The collection's schema changed after the caller validated against it; carries the
    /// collection and the version it was validated against.
    #[error("schema changed")]
    SchemaChanged(SchemaAt),
    /// A client's id for a new document that's taken: in use, retired, a collection's, nil
    /// or max. Which of those is never said.
    #[error("id taken")]
    IdTaken,
    /// A first account whose setup token is missing, wrong or replaced.
    #[error("the setup token is missing or wrong")]
    SetupToken,
    #[error(transparent)]
    Sqlx(#[from] sqlx::Error),
}

pub(crate) fn map_unique(e: sqlx::Error) -> DbError {
    match e {
        sqlx::Error::Database(ref db) if db.is_unique_violation() => {
            DbError::UniqueViolation(db.constraint().unwrap_or_default().to_owned())
        }
        e => e.into(),
    }
}
