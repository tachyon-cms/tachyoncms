mod common;

use sqlx::PgPool;
use tachyon_db::{DbError, End, in_tx};

/// A row of a table of its own, locked by `work` in a transaction on a pool slow to take
/// its connections back; whether it's free the moment `in_tx` returns.
async fn free_after(
    pool: &PgPool,
    work: impl AsyncFnOnce(&mut sqlx::PgConnection) -> Result<End<()>, DbError>,
) -> (Result<(), DbError>, bool) {
    let slow = common::slow::slow_pool(pool).await;
    let out = in_tx(&slow, work).await;
    let free = sqlx::query("SELECT 1 FROM t WHERE id = 1 FOR UPDATE NOWAIT")
        .execute(pool)
        .await
        .is_ok();
    slow.close().await;
    (out, free)
}

async fn table(pool: &PgPool) {
    sqlx::query("CREATE TABLE t (id int PRIMARY KEY, n int NOT NULL)")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO t VALUES (1, 0)")
        .execute(pool)
        .await
        .unwrap();
}

async fn n(pool: &PgPool) -> i32 {
    sqlx::query_scalar("SELECT n FROM t WHERE id = 1")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn bump(conn: &mut sqlx::PgConnection) -> Result<(), DbError> {
    sqlx::query("UPDATE t SET n = n + 1 WHERE id = 1")
        .execute(&mut *conn)
        .await?;
    Ok(())
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_commit_keeps_the_work_and_lets_the_lock_go(pool: PgPool) {
    table(&pool).await;
    let (out, free) = free_after(&pool, async |c| {
        bump(c).await?;
        Ok(End::Commit(()))
    })
    .await;
    assert!(out.is_ok());
    assert!(free, "still locked");
    assert_eq!(n(&pool).await, 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_rollback_undoes_the_work_and_lets_the_lock_go(pool: PgPool) {
    table(&pool).await;
    let (out, free) = free_after(&pool, async |c| {
        bump(c).await?;
        Ok(End::Rollback(()))
    })
    .await;
    assert!(out.is_ok());
    assert!(free, "still locked");
    assert_eq!(n(&pool).await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_error_rolls_back_lets_the_lock_go_and_is_returned(pool: PgPool) {
    table(&pool).await;
    let (out, free) = free_after(&pool, async |c| {
        bump(c).await?;
        Err(DbError::Refused("no".into()))
    })
    .await;
    assert!(matches!(out, Err(DbError::Refused(m)) if m == "no"));
    assert!(free, "still locked");
    assert_eq!(n(&pool).await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_failed_commit_is_the_error_and_keeps_nothing(pool: PgPool) {
    table(&pool).await;
    // Checked only at commit, so the work itself goes through.
    sqlx::query("CREATE TABLE u (k int, CONSTRAINT u_k UNIQUE (k) DEFERRABLE INITIALLY DEFERRED)")
        .execute(&pool)
        .await
        .unwrap();
    let (out, free) = free_after(&pool, async |c| {
        bump(c).await?;
        sqlx::query("INSERT INTO u VALUES (1), (1)")
            .execute(&mut *c)
            .await?;
        Ok(End::Commit(()))
    })
    .await;
    assert!(out.is_err(), "the commit went through");
    assert!(free, "still locked");
    assert_eq!(n(&pool).await, 0);
}

/// A panic in the work never gets back to `in_tx`: the transaction is dropped, its rollback
/// queued, and the row stays locked until the connection goes back to the pool. Nothing is
/// committed.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_panic_drops_the_transaction_and_keeps_nothing(pool: PgPool) {
    table(&pool).await;
    let slow = common::slow::slow_pool(&pool).await;
    let run = {
        let slow = slow.clone();
        tokio::spawn(async move {
            in_tx(&slow, async |c| -> Result<End<()>, DbError> {
                bump(c).await?;
                panic!("the work failed");
            })
            .await
        })
    };
    assert!(run.await.unwrap_err().is_panic());
    let locked = sqlx::query("SELECT 1 FROM t WHERE id = 1 FOR UPDATE NOWAIT")
        .execute(&pool)
        .await
        .is_err();
    assert_eq!(n(&pool).await, 0);
    slow.close().await;
    assert!(
        locked,
        "the rollback was sent before the connection went back"
    );
    let free = sqlx::query("SELECT 1 FROM t WHERE id = 1 FOR UPDATE NOWAIT")
        .execute(&pool)
        .await
        .is_ok();
    assert!(free, "still locked once the connection went back");
    assert_eq!(n(&pool).await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_failed_savepoint_rolls_back_only_its_work(pool: PgPool) {
    table(&pool).await;
    let out = in_tx::<_, DbError>(&pool, async |tx| {
        bump(tx).await?;
        let failed = tachyon_db::tx::savepoint::<(), DbError>(tx, async |tx| {
            bump(tx).await?;
            sqlx::query("INSERT INTO t VALUES (1, 0)")
                .execute(&mut *tx)
                .await?;
            Ok(())
        })
        .await;
        assert!(matches!(failed, Err(DbError::Sqlx(_))), "{failed:?}");
        // The transaction goes on, as the savepoint left it.
        let kept = tachyon_db::tx::savepoint::<i32, DbError>(tx, async |tx| {
            bump(tx).await?;
            Ok(sqlx::query_scalar("SELECT n FROM t WHERE id = 1")
                .fetch_one(&mut *tx)
                .await?)
        })
        .await?;
        Ok(End::Commit(kept))
    })
    .await
    .unwrap();
    assert_eq!(
        out, 2,
        "the failed savepoint's bump is gone, the others stay"
    );
    assert_eq!(n(&pool).await, 2);
}
