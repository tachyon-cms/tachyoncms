//! Sliding-window rate counts shared by every server on the database.

use std::time::Duration;

use sqlx::{PgPool, Row};

use crate::DbError;

/// What one hit found. The sliding count is `previous × (1 − elapsed) + current`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hit {
    pub allowed: bool,
    /// Hits in this window, counting this one when it was allowed.
    pub current: i32,
    /// Hits in the window before.
    pub previous: i32,
    /// How much of this window has gone, 0 to 1, by Postgres's clock.
    pub elapsed: f64,
}

/// Rows a sweep deletes per statement.
const SWEEP_BATCH: i64 = 1_000;

/// Counts a hit for `client` under `rule` unless that would take the sliding count over
/// `limit`; a refused hit changes nothing. The hit is one statement on `pool`, never in another
/// transaction: the row lock it takes lasts only as long as the statement. Within a
/// window, racing hits never count past the limit. At a window boundary they can: a hit
/// still landing in the old window after a hit in the new one read it isn't weighed, so
/// servers racing on one key may overshoot by the hits in flight. That is accepted;
/// closing it would mean locking the previous window's row.
pub async fn hit(
    pool: &PgPool,
    rule: &str,
    client: &str,
    window: Duration,
    limit: i32,
) -> Result<Hit, DbError> {
    // Both the insert and the update are gated, so a first hit in a new window still
    // weighs the window before. ON CONFLICT re-reads the row it locks, so concurrent
    // hits never count past the limit.
    let row = sqlx::query(
        r#"WITH w AS (
               SELECT date_bin(make_interval(secs => $3), now(), timestamptz 'epoch') AS start),
           p AS (
               SELECT w.start,
                      (extract(epoch FROM now() - w.start) / $3)::float8 AS elapsed,
                      coalesce((SELECT hits FROM rate_counts
                                WHERE rule = $1 AND client = $2
                                  AND window_start = w.start - make_interval(secs => $3)), 0)
                          AS previous,
                      coalesce((SELECT hits FROM rate_counts
                                WHERE rule = $1 AND client = $2 AND window_start = w.start), 0)
                          AS current
               FROM w),
           up AS (
               INSERT INTO rate_counts AS r (rule, client, window_start, hits)
               SELECT $1, $2, p.start, 1 FROM p WHERE p.previous * (1 - p.elapsed) + 1 <= $4
               ON CONFLICT (rule, client, window_start) DO UPDATE SET hits = r.hits + 1
               WHERE (SELECT p.previous * (1 - p.elapsed) FROM p) + r.hits + 1 <= $4
               RETURNING hits)
           SELECT up.hits IS NOT NULL AS allowed, coalesce(up.hits, p.current) AS current,
                  p.previous, p.elapsed, p.start
           FROM p LEFT JOIN up ON true"#,
    )
    .bind(rule)
    .bind(client)
    .bind(window.as_secs_f64())
    .bind(limit)
    .fetch_one(pool)
    .await?;
    let allowed: bool = row.try_get("allowed")?;
    let mut current: i32 = row.try_get("current")?;
    if !allowed {
        // The statement's snapshot can predate a racer's hit that refused this one; the
        // racer has committed by now, so read the count it left, for an honest wait.
        let start: time::OffsetDateTime = row.try_get("start")?;
        let now: Option<i32> = sqlx::query_scalar(
            "SELECT hits FROM rate_counts WHERE rule = $1 AND client = $2 AND window_start = $3",
        )
        .bind(rule)
        .bind(client)
        .bind(start)
        .fetch_optional(pool)
        .await?;
        current = current.max(now.unwrap_or(0));
    }
    Ok(Hit {
        allowed,
        current,
        previous: row.try_get("previous")?,
        elapsed: row.try_get("elapsed")?,
    })
}

/// Deletes counts whose window started more than `older_than` ago, `SWEEP_BATCH` at a
/// time until none are left. Returns how many went. Pass at least twice the longest
/// window: `hit` weighs the window before the current one, so that row must stay.
pub async fn sweep(pool: &PgPool, older_than: Duration) -> Result<u64, DbError> {
    let mut gone = 0;
    loop {
        // A row a hit holds is passed over, never waited on.
        let done = sqlx::query(
            r#"DELETE FROM rate_counts
               WHERE (rule, client, window_start) IN (
                       SELECT rule, client, window_start FROM rate_counts
                       WHERE window_start < now() - make_interval(secs => $1)
                       LIMIT $2
                       FOR UPDATE SKIP LOCKED)"#,
        )
        .bind(older_than.as_secs_f64())
        .bind(SWEEP_BATCH)
        .execute(pool)
        .await?
        .rows_affected();
        gone += done;
        if done < SWEEP_BATCH as u64 {
            return Ok(gone);
        }
    }
}
