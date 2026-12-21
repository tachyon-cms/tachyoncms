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
