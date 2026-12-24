//! Who is editing a document or a global: one `doc_locks` row each, belonging to one take
//! and its token. A lapsed row stays until the next take replaces it.
//!
//! Lock routes touch only this table, and wait at most `busy_wait`'s 2 s on its rows. Every
//! function but `row` and `live_in` runs in the caller's transaction.

use sqlx::{PgConnection, PgPool};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::{DEFAULT_TENANT, DbError};

/// What a lock is on. A global's row keeps its slug as its collection too.
pub enum LockKey<'a> {
    Doc { collection: &'a str, id: Uuid },
    Global(&'a str),
}

#[derive(Debug, Clone)]
pub struct LockRow {
    pub user_id: Uuid,
    pub doc_id: Option<Uuid>,
    pub token_hash: Vec<u8>,
    pub taken_from_token_hash: Option<Vec<u8>>,
    pub taken_at: OffsetDateTime,
    pub renewed_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
    /// `expires_at` is still ahead, by the database's clock.
    pub live: bool,
}

/// Makes the rest of `tx`'s transaction give up on a row lock after 2 s, with an error
/// `is_lock_timeout` spots.
pub async fn busy_wait(tx: &mut PgConnection) -> Result<(), DbError> {
    sqlx::query!("SET LOCAL lock_timeout = '2s'")
        .execute(tx)
        .await?;
    Ok(())
}

/// Whether `e` is Postgres giving up on a lock after `busy_wait`'s limit.
pub fn is_lock_timeout(e: &DbError) -> bool {
    matches!(e, DbError::Sqlx(e) if crate::files::lock_taken(e))
}

/// `key`'s row, lapsed or live, locked `FOR UPDATE` for the rest of the transaction.
pub async fn row_for_update(
    tx: &mut PgConnection,
    key: &LockKey<'_>,
) -> Result<Option<LockRow>, DbError> {
    Ok(match *key {
        LockKey::Doc { collection, id } => {
            sqlx::query_as!(
                LockRow,
                r#"SELECT user_id, doc_id, token_hash, taken_from_token_hash, taken_at,
                          renewed_at, expires_at, expires_at > now() AS "live!"
                   FROM doc_locks WHERE tenant_id = $1 AND collection = $2 AND doc_id = $3
                   FOR UPDATE"#,
                DEFAULT_TENANT,
                collection,
                id,
            )
            .fetch_optional(tx)
            .await?
        }
        LockKey::Global(global) => {
            sqlx::query_as!(
                LockRow,
                r#"SELECT user_id, doc_id, token_hash, taken_from_token_hash, taken_at,
                          renewed_at, expires_at, expires_at > now() AS "live!"
                   FROM doc_locks WHERE tenant_id = $1 AND global = $2
                   FOR UPDATE"#,
                DEFAULT_TENANT,
                global,
            )
            .fetch_optional(tx)
            .await?
        }
    })
}

/// `key`'s row, lapsed or live, as a plain read: it never waits on a row lock, and never
/// makes a take wait. What `GET …/lock` answers from.
pub async fn row<'e>(
    conn: impl sqlx::PgExecutor<'e>,
    key: &LockKey<'_>,
) -> Result<Option<LockRow>, DbError> {
    Ok(match *key {
        LockKey::Doc { collection, id } => {
            sqlx::query_as!(
                LockRow,
                r#"SELECT user_id, doc_id, token_hash, taken_from_token_hash, taken_at,
                          renewed_at, expires_at, expires_at > now() AS "live!"
                   FROM doc_locks WHERE tenant_id = $1 AND collection = $2 AND doc_id = $3"#,
                DEFAULT_TENANT,
                collection,
                id,
            )
            .fetch_optional(conn)
            .await?
        }
        LockKey::Global(global) => {
            sqlx::query_as!(
                LockRow,
                r#"SELECT user_id, doc_id, token_hash, taken_from_token_hash, taken_at,
                          renewed_at, expires_at, expires_at > now() AS "live!"
                   FROM doc_locks WHERE tenant_id = $1 AND global = $2"#,
                DEFAULT_TENANT,
                global,
            )
            .fetch_optional(conn)
            .await?
        }
    })
}

/// `key`'s row, lapsed or live, locked `FOR SHARE`, so a take or a release waits for the
/// transaction, and it for them. For a write's lock check (S25); no route uses it yet.
pub async fn row_for_share(
    tx: &mut PgConnection,
    key: &LockKey<'_>,
) -> Result<Option<LockRow>, DbError> {
    Ok(match *key {
        LockKey::Doc { collection, id } => {
            sqlx::query_as!(
                LockRow,
                r#"SELECT user_id, doc_id, token_hash, taken_from_token_hash, taken_at,
                          renewed_at, expires_at, expires_at > now() AS "live!"
                   FROM doc_locks WHERE tenant_id = $1 AND collection = $2 AND doc_id = $3
                   FOR SHARE"#,
                DEFAULT_TENANT,
                collection,
                id,
            )
            .fetch_optional(tx)
            .await?
        }
        LockKey::Global(global) => {
            sqlx::query_as!(
                LockRow,
                r#"SELECT user_id, doc_id, token_hash, taken_from_token_hash, taken_at,
                          renewed_at, expires_at, expires_at > now() AS "live!"
                   FROM doc_locks WHERE tenant_id = $1 AND global = $2
                   FOR SHARE"#,
                DEFAULT_TENANT,
                global,
            )
            .fetch_optional(tx)
            .await?
        }
    })
}

/// Gives `key` to `user`'s take `token_hash` for `seconds`: a new row, or one that has
/// lapsed, or one whose token is `taken_from` (a takeover). Returns when the take ends, or
/// `None` when a live row with another token stands, as when two first takes race: both see
/// no row, and the one whose insert lands second finds the winner's row here. One statement,
/// so nothing comes between the check and the write.
pub async fn put(
    tx: &mut PgConnection,
    key: &LockKey<'_>,
    user: Uuid,
    token_hash: &[u8],
    seconds: u32,
    taken_from: Option<&[u8]>,
) -> Result<Option<OffsetDateTime>, DbError> {
    let seconds = f64::from(seconds);
    // Each conflict target repeats its unique index's predicate, so Postgres infers it.
    Ok(match *key {
        LockKey::Doc { collection, id } => {
            sqlx::query_scalar!(
                "INSERT INTO doc_locks (id, tenant_id, collection, doc_id, user_id, token_hash,
                                        taken_at, renewed_at, expires_at, taken_from_token_hash)
                 VALUES ($1, $2, $3, $4, $5, $6, now(), now(), now() + make_interval(secs => $7), $8)
                 ON CONFLICT (tenant_id, collection, doc_id) WHERE doc_id IS NOT NULL
                 DO UPDATE SET user_id = EXCLUDED.user_id, token_hash = EXCLUDED.token_hash,
                               taken_at = EXCLUDED.taken_at, renewed_at = EXCLUDED.renewed_at,
                               expires_at = EXCLUDED.expires_at,
                               taken_from_token_hash = EXCLUDED.taken_from_token_hash
                 WHERE doc_locks.expires_at <= now() OR doc_locks.token_hash = $8
                 RETURNING expires_at",
                Uuid::now_v7(),
                DEFAULT_TENANT,
                collection,
                id,
                user,
                token_hash,
                seconds,
                taken_from,
            )
            .fetch_optional(tx)
            .await?
        }
        LockKey::Global(global) => {
            sqlx::query_scalar!(
                "INSERT INTO doc_locks (id, tenant_id, collection, global, user_id, token_hash,
                                        taken_at, renewed_at, expires_at, taken_from_token_hash)
                 VALUES ($1, $2, $3, $3, $4, $5, now(), now(), now() + make_interval(secs => $6), $7)
                 ON CONFLICT (tenant_id, global) WHERE global IS NOT NULL
                 DO UPDATE SET user_id = EXCLUDED.user_id, token_hash = EXCLUDED.token_hash,
                               taken_at = EXCLUDED.taken_at, renewed_at = EXCLUDED.renewed_at,
                               expires_at = EXCLUDED.expires_at,
                               taken_from_token_hash = EXCLUDED.taken_from_token_hash
                 WHERE doc_locks.expires_at <= now() OR doc_locks.token_hash = $7
                 RETURNING expires_at",
                Uuid::now_v7(),
                DEFAULT_TENANT,
                global,
                user,
                token_hash,
                seconds,
                taken_from,
            )
            .fetch_optional(tx)
            .await?
        }
    })
}

/// Extends `key`'s row to `seconds` from now, whoever holds it: the caller has checked the
/// token under `row_for_update`. Returns when it ends now.
pub async fn renew(
    tx: &mut PgConnection,
    key: &LockKey<'_>,
    seconds: u32,
) -> Result<OffsetDateTime, DbError> {
    let seconds = f64::from(seconds);
    match *key {
        LockKey::Doc { collection, id } => {
            sqlx::query_scalar!(
                "UPDATE doc_locks SET renewed_at = now(),
                                      expires_at = now() + make_interval(secs => $4)
                 WHERE tenant_id = $1 AND collection = $2 AND doc_id = $3
                 RETURNING expires_at",
                DEFAULT_TENANT,
                collection,
                id,
                seconds,
            )
            .fetch_optional(tx)
            .await?
        }
        LockKey::Global(global) => {
            sqlx::query_scalar!(
                "UPDATE doc_locks SET renewed_at = now(),
                                      expires_at = now() + make_interval(secs => $3)
                 WHERE tenant_id = $1 AND global = $2
                 RETURNING expires_at",
                DEFAULT_TENANT,
                global,
                seconds,
            )
            .fetch_optional(tx)
            .await?
        }
    }
    .ok_or(DbError::NotFound)
}

/// Deletes `key`'s row only if it is still take `token_hash`'s: a late release from a take
/// that lost the lock changes nothing.
pub async fn release(
    tx: &mut PgConnection,
    key: &LockKey<'_>,
    token_hash: &[u8],
) -> Result<(), DbError> {
    match *key {
        LockKey::Doc { collection, id } => {
            sqlx::query!(
                "DELETE FROM doc_locks
                 WHERE tenant_id = $1 AND collection = $2 AND doc_id = $3 AND token_hash = $4",
                DEFAULT_TENANT,
                collection,
                id,
                token_hash,
            )
            .execute(tx)
            .await?
        }
        LockKey::Global(global) => {
            sqlx::query!(
                "DELETE FROM doc_locks WHERE tenant_id = $1 AND global = $2 AND token_hash = $3",
                DEFAULT_TENANT,
                global,
                token_hash,
            )
            .execute(tx)
            .await?
        }
    };
    Ok(())
}

/// Deletes `key`'s row whoever holds it, as trashing its document does.
pub async fn drop_in(tx: &mut PgConnection, key: &LockKey<'_>) -> Result<(), DbError> {
    match *key {
        LockKey::Doc { collection, id } => {
            sqlx::query!(
                "DELETE FROM doc_locks WHERE tenant_id = $1 AND collection = $2 AND doc_id = $3",
                DEFAULT_TENANT,
                collection,
                id,
            )
            .execute(tx)
            .await?
        }
        LockKey::Global(global) => {
            sqlx::query!(
                "DELETE FROM doc_locks WHERE tenant_id = $1 AND global = $2",
                DEFAULT_TENANT,
                global,
            )
            .execute(tx)
            .await?
        }
    };
    Ok(())
}

/// Up to `limit` live locks on documents of `collection`, most recently renewed first. A
/// plain read, which never waits on a row lock; a global's row never shows.
pub async fn live_in(pool: &PgPool, collection: &str, limit: i64) -> Result<Vec<LockRow>, DbError> {
    Ok(sqlx::query_as!(
        LockRow,
        r#"SELECT user_id, doc_id, token_hash, taken_from_token_hash, taken_at,
                  renewed_at, expires_at, expires_at > now() AS "live!"
           FROM doc_locks
           WHERE tenant_id = $1 AND collection = $2 AND doc_id IS NOT NULL
             AND expires_at > now()
           ORDER BY renewed_at DESC
           LIMIT $3"#,
        DEFAULT_TENANT,
        collection,
        limit,
    )
    .fetch_all(pool)
    .await?)
}
