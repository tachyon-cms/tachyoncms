//! Transactions that always end where the code says, never on drop.
//!
//! sqlx only queues a dropped transaction's ROLLBACK for the connection's next use, usually
//! when the pool takes the connection back on a task of its own. Until then the transaction
//! keeps its locks, though the code that dropped it has moved on. `in_tx` awaits the commit
//! or the rollback on every way out.

use sqlx::PgConnection;

use crate::{DbError, PgPool};

/// How a transaction's work ends, with its outcome either way.
pub enum End<T> {
    Commit(T),
    Rollback(T),
}

/// Runs `work` in a transaction on `pool` and ends it before returning: committed or rolled
/// back as `work` says, rolled back when it fails. A failed commit is the error. A failed
/// rollback is only logged: the outcome is already decided, and the pool closes a connection
/// that can't roll back, which ends the transaction anyway.
pub async fn in_tx<T, E>(
    pool: &PgPool,
    work: impl AsyncFnOnce(&mut PgConnection) -> Result<End<T>, E>,
) -> Result<T, E>
where
    E: From<DbError>,
{
    #[expect(
        clippy::disallowed_methods,
        reason = "the one place a pool's transaction begins"
    )]
    let mut tx = pool.begin().await.map_err(DbError::from)?;
    match work(&mut tx).await {
        Ok(End::Commit(t)) => {
            tx.commit().await.map_err(DbError::from)?;
            Ok(t)
        }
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
