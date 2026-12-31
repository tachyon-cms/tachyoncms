use std::time::Duration;

use sqlx::PgPool;
use tachyon_db::rates;

const MINUTE: Duration = Duration::from_secs(60);

async fn stored(pool: &PgPool, rule: &str) -> Vec<i32> {
    sqlx::query_scalar("SELECT hits FROM rate_counts WHERE rule = $1 ORDER BY window_start")
        .bind(rule)
        .fetch_all(pool)
        .await
        .unwrap()
}

/// A day keeps each test inside one window unless it runs across midnight UTC.
const DAY: Duration = Duration::from_secs(86_400);

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn hits_count_up_to_the_limit_then_refuse(pool: PgPool) {
    for n in 1..=3 {
        let h = rates::hit(&pool, "w", "1.2.3.4", DAY, 3).await.unwrap();
        assert!(h.allowed, "hit {n}: {h:?}");
    }
    let h = rates::hit(&pool, "w", "1.2.3.4", DAY, 3).await.unwrap();
    // A window ending under the day's hits weighs them in still, so the fourth is refused
    // either way; only its count of this window's hits differs.
    assert!(!h.allowed, "{h:?}");
    if stored(&pool, "w").await.len() == 1 {
        assert_eq!((h.current, h.previous), (3, 0));
    }
    // Another client and another rule count apart.
    assert!(
        rates::hit(&pool, "w", "5.6.7.8", DAY, 3)
            .await
            .unwrap()
            .allowed
    );
    assert!(
        rates::hit(&pool, "x", "1.2.3.4", DAY, 3)
            .await
            .unwrap()
            .allowed
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_refused_hit_does_not_raise_the_count(pool: PgPool) {
    for _ in 0..13 {
        rates::hit(&pool, "w", "c", DAY, 3).await.unwrap();
    }
    let rows = stored(&pool, "w").await;
    // Crossing midnight UTC mid-test splits the hits over two windows.
    if rows.len() == 1 {
        assert_eq!(rows, [3]);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn window_starts_come_from_date_bin(pool: PgPool) {
    let bin = "SELECT date_bin('1 minute', now(), 'epoch')";
    let before: sqlx::types::time::OffsetDateTime =
        sqlx::query_scalar(bin).fetch_one(&pool).await.unwrap();
    rates::hit(&pool, "w", "c", MINUTE, 3).await.unwrap();
    let after: sqlx::types::time::OffsetDateTime =
        sqlx::query_scalar(bin).fetch_one(&pool).await.unwrap();
    let start: sqlx::types::time::OffsetDateTime =
        sqlx::query_scalar("SELECT window_start FROM rate_counts")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(
        start == before || start == after,
        "{start} not {before} or {after}"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_previous_window_weighs_in(pool: PgPool) {
    type At = sqlx::types::time::OffsetDateTime;
    let bin = "SELECT date_bin('1 minute', now(), 'epoch')";
    // So many hits last minute that even a microsecond before this window ends they
    // weigh more than the limit: Postgres's clock has microseconds, so 1 − elapsed is at
    // least 1/60,000,000 and the slide leaves over 35 of them.
    let seeded = i32::MAX;
    for attempt in 0..2 {
        sqlx::query("DELETE FROM rate_counts")
            .execute(&pool)
            .await
            .unwrap();
        let before: At = sqlx::query_scalar(bin).fetch_one(&pool).await.unwrap();
        sqlx::query("INSERT INTO rate_counts VALUES ('w', 'c', $1 - interval '1 minute', $2)")
            .bind(before)
            .bind(seeded)
            .execute(&pool)
            .await
            .unwrap();
        let h = rates::hit(&pool, "w", "c", MINUTE, 3).await.unwrap();
        let after: At = sqlx::query_scalar(bin).fetch_one(&pool).await.unwrap();
        if before != after {
            // A minute ended mid-attempt; two can't end in one test run.
            assert_eq!(attempt, 0, "two minute boundaries in one test");
            continue;
        }
        assert!((0.0..1.0).contains(&h.elapsed), "{h:?}");
        assert_eq!(h.previous, seeded, "{h:?}");
        assert!(!h.allowed, "{h:?}");
        assert_eq!(h.current, 0);
        // Refused before any row for this window existed: none was made.
        assert_eq!(stored(&pool, "w").await, [seeded]);
        break;
    }
    // The window before last doesn't count.
    sqlx::query("UPDATE rate_counts SET window_start = window_start - interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM rate_counts WHERE hits < $1")
        .bind(seeded)
        .execute(&pool)
        .await
        .unwrap();
    let h = rates::hit(&pool, "w", "c", MINUTE, 3).await.unwrap();
    assert!(h.allowed, "{h:?}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn sweep_deletes_only_old_rows(pool: PgPool) {
    sqlx::query(
        "INSERT INTO rate_counts
         SELECT 'w', 'c' || n, now() - interval '3 hours', 1 FROM generate_series(1, 2500) n
         UNION ALL SELECT 'w', 'fresh', now() - interval '30 minutes', 1",
    )
    .execute(&pool)
    .await
    .unwrap();
    let gone = rates::sweep(&pool, Duration::from_secs(7_200))
        .await
        .unwrap();
    assert_eq!(gone, 2_500);
    let left: Vec<String> = sqlx::query_scalar("SELECT client FROM rate_counts")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(left, ["fresh"]);
}
