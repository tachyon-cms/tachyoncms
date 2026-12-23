//! Shared by the tachyon-db and tachyon-api tests (the latter include it by path).

use std::time::{Duration, Instant};

use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

/// A pool on `pool`'s database whose connections go back slowly while any of them is still
/// in a transaction, as on a busy server, up to 5 s: a transaction dropped rather than
/// ended, its rollback left for that trip, keeps its locks all that time. Ended ones go back
/// at once.
pub async fn slow_pool(pool: &PgPool) -> PgPool {
    let watch = pool.clone();
    PgPoolOptions::new()
        .max_connections(40)
        .after_release(move |_, _| {
            let watch = watch.clone();
            Box::pin(async move {
                let start = Instant::now();
                while start.elapsed() < Duration::from_secs(5) && in_transaction(&watch).await {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Ok(true)
            })
        })
        .connect_with(
            (*pool.connect_options())
                .clone()
                .application_name("slow_pool"),
        )
        .await
        .unwrap()
}

async fn in_transaction(watch: &PgPool) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                        WHERE datname = current_database() AND application_name = 'slow_pool'
                          AND state LIKE 'idle in transaction%')",
    )
    .fetch_one(watch)
    .await
    .unwrap_or(false)
}
