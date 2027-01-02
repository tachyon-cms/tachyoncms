//! Transactions that end where the code says, not when they're dropped.
//!
//! sqlx only queues a dropped transaction's ROLLBACK for the connection's next use, usually
//! when the pool takes the connection back on a task of its own. Until then the transaction
//! keeps its locks, though the code that dropped it has moved on. `in_tx` awaits the commit
//! or the rollback on every way out the work returns by.
//!
//! Not when the work never returns: a caller's future cancelled mid-way (a request's time
//! limit, a client gone) or a panic still drops the transaction, which only queues its
//! rollback. Only `schema_change::run`'s write, on a task of its own, can't be cut short.

use sqlx::{Connection, PgConnection};

use crate::{DbError, PgPool};

/// How a transaction's work ends, with its outcome either way.
pub enum End<T> {
    Commit(T),
    Rollback(T),
}

/// Runs `work` in a transaction on `pool` and ends it before returning: committed or rolled
/// back as `work` says, rolled back when it fails. A failed commit is the error. A failed
/// rollback is only logged: the outcome is already decided, and the pool closes a connection
/// that can't roll back, which ends the transaction anyway. A failed commit's locks are gone
/// by the time it's returned, unless the connection was lost too. Cancelled, or should `work` panic, the transaction is dropped
/// as before (see the module's note).
pub async fn in_tx<T, E>(
    pool: &PgPool,
    work: impl AsyncFnOnce(&mut PgConnection) -> Result<End<T>, E>,
) -> Result<T, E>
where
    E: From<DbError>,
{
    // Held here, not in the transaction, so a failed commit can still be waited out on it.
    let mut conn = pool.acquire().await.map_err(DbError::from)?;
    #[expect(
        clippy::disallowed_methods,
        reason = "the one place a pool's transaction begins"
    )]
    let mut tx = conn.begin().await.map_err(DbError::from)?;
    match work(&mut tx).await {
        Ok(End::Commit(t)) => match tx.commit().await {
            Ok(()) => Ok(t),
            Err(e) => {
                // The server sends a failed COMMIT's error before it ends the transaction and
                // lets its locks go; the reply to the next round trip comes after both.
                if let Err(error) = conn.ping().await {
                    tracing::warn!(%error, "couldn't wait out a failed commit");
                }
                Err(DbError::from(e).into())
            }
        },
        Ok(End::Rollback(t)) => Ok(roll_back(tx, t).await),
        Err(e) => Err(roll_back(tx, e).await),
    }
}

/// Rolls `tx` back now and hands back `outcome`, already decided. A failed rollback is
/// logged, not returned: the pool closes that connection, which ends the transaction.
pub async fn roll_back<T>(tx: sqlx::Transaction<'_, sqlx::Postgres>, outcome: T) -> T {
    if let Err(error) = tx.rollback().await {
        tracing::warn!(%error, "couldn't roll back a transaction");
    }
    outcome
}

/// Runs `work` in a savepoint on `conn`, inside the transaction it's in (P2): released
/// when `work` succeeds, rolled back to when it fails, so a failure undoes `work` alone and
/// the transaction goes on. Each savepoint that writes takes one of the 64 subtransaction
/// ids a backend caches; a transaction running many should keep them well under that [M7].
/// One name serves every level: Postgres takes the innermost savepoint of a name.
pub async fn savepoint<T, E: From<DbError>>(
    conn: &mut PgConnection,
    work: impl AsyncFnOnce(&mut PgConnection) -> Result<T, E>,
) -> Result<T, E> {
    sqlx::query("SAVEPOINT tachyon_row")
        .execute(&mut *conn)
        .await
        .map_err(DbError::from)?;
    match work(&mut *conn).await {
        Ok(t) => {
            sqlx::query("RELEASE SAVEPOINT tachyon_row")
                .execute(&mut *conn)
                .await
                .map_err(DbError::from)?;
            Ok(t)
        }
        Err(e) => {
            sqlx::query("ROLLBACK TO SAVEPOINT tachyon_row")
                .execute(&mut *conn)
                .await
                .map_err(DbError::from)?;
            sqlx::query("RELEASE SAVEPOINT tachyon_row")
                .execute(&mut *conn)
                .await
                .map_err(DbError::from)?;
            Err(e)
        }
    }
}
