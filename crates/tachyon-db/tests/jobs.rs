#![allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]

use std::time::Duration;

use serde_json::json;
use sqlx::PgPool;
use tachyon_core::CollectionSchema;
use tachyon_db::documents::{self, FileChange, Prepared};
use tachyon_db::jobs::{self, Job, NewJob};
use tachyon_db::{DbError, collections};
use time::OffsetDateTime;
use uuid::Uuid;

const LEASE: Duration = Duration::from_secs(60);

fn job(run_at: OffsetDateTime, key: Option<&str>) -> NewJob<'static> {
    NewJob {
        kind: "test",
        document_id: None,
        collection_id: None,
        payload: json!({}),
        run_at,
        dedupe_key: key.map(str::to_owned),
        created_by: None,
        key_id: None,
        max_attempts: None,
    }
}

/// The database's time, which decides whether a job is due: the host's clock can be ahead
/// of it, and a job due by the host's then isn't claimed.
async fn now(pool: &PgPool) -> OffsetDateTime {
    sqlx::query_scalar("SELECT now()")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn add(pool: &PgPool, new: &NewJob<'_>) -> Uuid {
    jobs::enqueue(&mut pool.acquire().await.unwrap(), new)
        .await
        .unwrap()
}

async fn state(pool: &PgPool, id: Uuid) -> (String, Option<String>) {
    sqlx::query_as("SELECT state, last_error FROM jobs WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Ends `job`'s lease now, as if its worker had stalled past it.
async fn expire(pool: &PgPool, id: Uuid) {
    sqlx::query("UPDATE jobs SET locked_until = now() - interval '1 second' WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
}

/// Makes a retried job due now, instead of after its backoff.
async fn due_now(pool: &PgPool, id: Uuid) {
    sqlx::query("UPDATE jobs SET run_at = now() WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn enqueue_replaces_pending_by_key(pool: PgPool) {
    let schema: CollectionSchema =
        serde_json::from_value(json!({"slug": "posts", "fields": []})).unwrap();
    let posts = collections::create(&pool, &schema).await.unwrap().id;
    let prepared = Prepared {
        data: serde_json::Map::new(),
        relations: Vec::new(),
        file: FileChange::Keep,
    };
    let doc = documents::insert(&pool, posts, 1, None, &prepared)
        .await
        .unwrap()
        .id;
    let about = |run_at, key| NewJob {
        document_id: Some(doc),
        collection_id: Some(posts),
        ..job(run_at, Some(key))
    };

    let later = now(&pool).await + time::Duration::hours(1);
    let first = add(&pool, &about(later, "publish:a")).await;
    let other = add(&pool, &about(later, "unpublish:a")).await;
    let second = add(&pool, &about(later, "publish:a")).await;
    assert_eq!(state(&pool, first).await.0, "cancelled");
    let pending: Vec<Uuid> = jobs::pending(&pool, doc)
        .await
        .unwrap()
        .iter()
        .map(|j| j.id)
        .collect();
    assert_eq!(pending, [other, second], "one pending job per key");

    // Keyless jobs never replace each other.
    let a = add(&pool, &job(later, None)).await;
    let b = add(&pool, &job(later, None)).await;
    assert_eq!(state(&pool, a).await.0, "queued");
    assert_eq!(state(&pool, b).await.0, "queued");

    // Replacing a running job cancels it, so its run can't complete.
    let running = add(&pool, &job(now(&pool).await, Some("k"))).await;
    let claimed = jobs::claim(&pool, LEASE, &jobs::Retention::default())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.id, running);
    let replacement = add(&pool, &job(later, Some("k"))).await;
    let mut tx = pool.begin().await.unwrap();
    assert!(!jobs::complete_in(&mut tx, &claimed).await.unwrap());
    tx.rollback().await.unwrap();
    assert_eq!(state(&pool, running).await.0, "cancelled");

    let mut conn = pool.acquire().await.unwrap();
    assert!(jobs::cancel(&mut conn, "k").await.unwrap());
    assert!(!jobs::cancel(&mut conn, "k").await.unwrap(), "nothing left");
    assert_eq!(state(&pool, replacement).await.0, "cancelled");

    // The enqueue and its cancel share the caller's transaction.
    let kept = add(&pool, &job(later, Some("t"))).await;
    let mut tx = pool.begin().await.unwrap();
    jobs::enqueue(&mut tx, &job(later, Some("t")))
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(state(&pool, kept).await.0, "queued");

    // A job about a document must name the document's own collection.
    let wrong = NewJob {
        collection_id: Some(Uuid::now_v7()),
        ..about(later, "x")
    };
    let refused = jobs::enqueue(&mut conn, &wrong).await.unwrap_err();
    assert!(matches!(refused, DbError::Sqlx(_)), "{refused:?}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn claim_skips_locked_and_future(pool: PgPool) {
    add(
        &pool,
        &job(now(&pool).await + time::Duration::minutes(5), None),
    )
    .await;
    assert!(
        jobs::claim(&pool, LEASE, &jobs::Retention::default())
            .await
            .unwrap()
            .is_none(),
        "a job in the future waits"
    );

    // A row another worker is claiming is skipped, not waited for.
    let due = add(
        &pool,
        &job(now(&pool).await - time::Duration::seconds(1), None),
    )
    .await;
    let mut other = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM jobs WHERE id = $1 FOR UPDATE")
        .bind(due)
        .execute(&mut *other)
        .await
        .unwrap();
    let skipped = tokio::time::timeout(
        Duration::from_secs(5),
        jobs::claim(&pool, LEASE, &jobs::Retention::default()),
    )
    .await
    .expect("claim waited on a locked row")
    .unwrap();
    assert!(skipped.is_none());
    other.rollback().await.unwrap();

    let claimed = jobs::claim(&pool, LEASE, &jobs::Retention::default())
        .await
        .unwrap()
        .unwrap();
    assert_eq!((claimed.id, claimed.attempts), (due, 1));
    assert_eq!(state(&pool, due).await.0, "running");
    assert!(
        jobs::claim(&pool, LEASE, &jobs::Retention::default())
            .await
            .unwrap()
            .is_none(),
        "a leased job isn't claimed again"
    );

    // Concurrent claims never share a job.
    let one = add(&pool, &job(now(&pool).await, None)).await;
    let two = add(&pool, &job(now(&pool).await, None)).await;
    let keep = jobs::Retention::default();
    let (a, b) = tokio::join!(
        jobs::claim(&pool, LEASE, &keep),
        jobs::claim(&pool, LEASE, &keep)
    );
    let mut got = [a.unwrap().unwrap().id, b.unwrap().unwrap().id];
    got.sort();
    assert_eq!(got, [one, two]);

    let last = add(&pool, &job(now(&pool).await, None)).await;
    let claims = claims_at_once(&pool, 4).await;
    let ids: Vec<Uuid> = claims.into_iter().flatten().map(|j| j.id).collect();
    assert_eq!(ids, [last], "one claim wins, the others get nothing");
}

async fn claims_at_once(pool: &PgPool, n: usize) -> Vec<Option<Job>> {
    let mut tasks = Vec::new();
    for _ in 0..n {
        let pool = pool.clone();
        tasks.push(tokio::spawn(async move {
            jobs::claim(&pool, LEASE, &jobs::Retention::default()).await
        }));
    }
    let mut out = Vec::new();
    for t in tasks {
        out.push(t.await.unwrap().unwrap());
    }
    out
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn job_runs_once_across_workers(pool: PgPool) {
    sqlx::query("CREATE TABLE effects (job uuid NOT NULL, by text NOT NULL)")
        .execute(&pool)
        .await
        .unwrap();
    let id = add(&pool, &job(now(&pool).await, Some("publish:x"))).await;

    // Worker A claims, then stalls past its lease; worker B takes the job over.
    let a = jobs::claim(&pool, LEASE, &jobs::Retention::default())
        .await
        .unwrap()
        .unwrap();
    assert!(jobs::heartbeat(&pool, &a, LEASE).await.unwrap());
    expire(&pool, id).await;
    let b = jobs::claim(&pool, LEASE, &jobs::Retention::default())
        .await
        .unwrap()
        .unwrap();
    assert_eq!((b.id, a.attempts, b.attempts), (id, 1, 2));
    assert!(
        !jobs::heartbeat(&pool, &a, LEASE).await.unwrap(),
        "A's lease is gone"
    );

    // Both run the job's effect in a transaction that completes the job.
    let run = |worker: Job, by: &'static str| {
        let pool = pool.clone();
        async move {
            let mut tx = pool.begin().await.unwrap();
            sqlx::query("INSERT INTO effects VALUES ($1, $2)")
                .bind(worker.id)
                .bind(by)
                .execute(&mut *tx)
                .await
                .unwrap();
            if jobs::complete_in(&mut tx, &worker).await.unwrap() {
                tx.commit().await.unwrap();
                true
            } else {
                tx.rollback().await.unwrap();
                false
            }
        }
    };
    assert!(run(b, "B").await);
    assert!(!run(a.clone(), "A").await, "A can't commit after B");
    // A's failure report doesn't touch B's finished job either.
    jobs::fail(&pool, &a, "late", "fault", true).await.unwrap();

    let effects: Vec<(String,)> = sqlx::query_as("SELECT by FROM effects")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(effects, [("B".to_owned(),)], "one effect is recorded");
    assert_eq!(state(&pool, id).await, ("done".to_owned(), None));
    assert!(
        jobs::claim(&pool, LEASE, &jobs::Retention::default())
            .await
            .unwrap()
            .is_none()
    );

    // A stale run that completes first still loses to the takeover.
    let id = add(&pool, &job(now(&pool).await, None)).await;
    let a = jobs::claim(&pool, LEASE, &jobs::Retention::default())
        .await
        .unwrap()
        .unwrap();
    expire(&pool, id).await;
    let b = jobs::claim(&pool, LEASE, &jobs::Retention::default())
        .await
        .unwrap()
        .unwrap();
    assert!(!run(a, "A").await);
    assert!(run(b, "B").await);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn failures_retry_then_fail(pool: PgPool) {
    let id = add(&pool, &job(now(&pool).await, None)).await;
    let mut delays = Vec::new();
    for attempt in 1..=5 {
        let j = jobs::claim(&pool, LEASE, &jobs::Retention::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(j.attempts, attempt);
        jobs::fail(&pool, &j, &format!("try {attempt}"), "fault", true)
            .await
            .unwrap();
        let (state, error) = state(&pool, id).await;
        assert_eq!(error.as_deref(), Some(format!("try {attempt}").as_str()));
        if attempt < 5 {
            assert_eq!(state, "queued");
            let delay: f64 = sqlx::query_scalar(
                "SELECT extract(epoch FROM run_at - now())::float8 FROM jobs WHERE id = $1",
            )
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
            delays.push(delay.round());
            assert!(
                jobs::claim(&pool, LEASE, &jobs::Retention::default())
                    .await
                    .unwrap()
                    .is_none(),
                "it waits out the backoff"
            );
            due_now(&pool, id).await;
        } else {
            assert_eq!(state, "failed", "out of attempts");
        }
    }
    assert_eq!(delays, [10.0, 40.0, 90.0, 160.0], "10 s × attempts²");
    assert!(
        jobs::claim(&pool, LEASE, &jobs::Retention::default())
            .await
            .unwrap()
            .is_none()
    );

    // A permanent failure doesn't retry.
    let id = add(&pool, &job(now(&pool).await, None)).await;
    let j = jobs::claim(&pool, LEASE, &jobs::Retention::default())
        .await
        .unwrap()
        .unwrap();
    jobs::fail(&pool, &j, "user deleted", "scheduler_removed", false)
        .await
        .unwrap();
    assert_eq!(
        state(&pool, id).await,
        ("failed".to_owned(), Some("user deleted".to_owned()))
    );
    let finished: Option<OffsetDateTime> =
        sqlx::query_scalar("SELECT finished_at FROM jobs WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(finished.is_some());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_job_that_keeps_losing_its_lease_fails(pool: PgPool) {
    let id = add(&pool, &job(now(&pool).await, None)).await;
    for attempt in 1..=5 {
        let j = jobs::claim(&pool, LEASE, &jobs::Retention::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(j.attempts, attempt);
        expire(&pool, id).await;
    }
    assert!(
        jobs::claim(&pool, LEASE, &jobs::Retention::default())
            .await
            .unwrap()
            .is_none()
    );
    let (state, error) = state(&pool, id).await;
    assert_eq!(state, "failed");
    assert_eq!(
        error.as_deref(),
        Some("its lease ran out on the last attempt")
    );
    let attempts: i32 = sqlx::query_scalar("SELECT attempts FROM jobs WHERE id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(attempts, 5);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_locked_last_attempt_never_stalls_the_queue(pool: PgPool) {
    // A last-attempt run that holds its row (complete_in first) and outlives its lease.
    let stuck = add(
        &pool,
        &job(now(&pool).await - time::Duration::minutes(1), None),
    )
    .await;
    sqlx::query("UPDATE jobs SET max_attempts = 1 WHERE id = $1")
        .bind(stuck)
        .execute(&pool)
        .await
        .unwrap();
    let run = jobs::claim(&pool, LEASE, &jobs::Retention::default())
        .await
        .unwrap()
        .unwrap();
    assert_eq!((run.id, run.attempts, run.max_attempts), (stuck, 1, 1));
    expire(&pool, stuck).await;
    let mut holder = pool.begin().await.unwrap();
    assert!(jobs::complete_in(&mut holder, &run).await.unwrap());

    let other = add(&pool, &job(now(&pool).await, None)).await;
    let got = tokio::time::timeout(
        Duration::from_secs(5),
        jobs::claim(&pool, LEASE, &jobs::Retention::default()),
    )
    .await
    .expect("claim waited on the locked last attempt")
    .unwrap()
    .unwrap();
    assert_eq!(got.id, other);
    holder.commit().await.unwrap();
    assert_eq!(state(&pool, stuck).await.0, "done");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn completing_first_blocks_a_takeover_until_the_run_ends(pool: PgPool) {
    for commit in [false, true] {
        let id = add(&pool, &job(now(&pool).await, None)).await;
        let a = jobs::claim(&pool, LEASE, &jobs::Retention::default())
            .await
            .unwrap()
            .unwrap();
        expire(&pool, id).await;
        let mut tx = pool.begin().await.unwrap();
        assert!(jobs::complete_in(&mut tx, &a).await.unwrap());
        let during = tokio::time::timeout(
            Duration::from_secs(5),
            jobs::claim(&pool, LEASE, &jobs::Retention::default()),
        )
        .await
        .expect("claim waited on the running job")
        .unwrap();
        assert!(during.is_none(), "nobody takes over a job mid-commit");
        if commit {
            tx.commit().await.unwrap();
            assert!(
                jobs::claim(&pool, LEASE, &jobs::Retention::default())
                    .await
                    .unwrap()
                    .is_none()
            );
            assert_eq!(state(&pool, id).await.0, "done");
        } else {
            tx.rollback().await.unwrap();
            let b = jobs::claim(&pool, LEASE, &jobs::Retention::default())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                (b.id, b.attempts),
                (id, 2),
                "rolled back, so it's taken over"
            );
            let mut tx = pool.begin().await.unwrap();
            assert!(jobs::complete_in(&mut tx, &b).await.unwrap());
            tx.commit().await.unwrap();
        }
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn cancelling_a_run_ends_its_lease(pool: PgPool) {
    add(&pool, &job(now(&pool).await, Some("k"))).await;
    let run = jobs::claim(&pool, LEASE, &jobs::Retention::default())
        .await
        .unwrap()
        .unwrap();
    assert!(jobs::heartbeat(&pool, &run, LEASE).await.unwrap());
    assert!(
        jobs::cancel(&mut pool.acquire().await.unwrap(), "k")
            .await
            .unwrap()
    );
    assert!(!jobs::heartbeat(&pool, &run, LEASE).await.unwrap());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn concurrent_enqueues_on_one_key_leave_one(pool: PgPool) {
    let later = now(&pool).await + time::Duration::hours(1);
    let mut first = pool.begin().await.unwrap();
    let a = jobs::enqueue(&mut first, &job(later, Some("k")))
        .await
        .unwrap();
    // The others wait on the first's uncommitted row, then all find it taken at once.
    let others: Vec<_> = (0..4)
        .map(|n| {
            let pool = pool.clone();
            tokio::spawn(async move {
                let mut tx = pool.begin().await.unwrap();
                let new = NewJob {
                    payload: json!({"caller": n}),
                    ..job(later, Some("k"))
                };
                let id = jobs::enqueue(&mut tx, &new).await?;
                tx.commit().await.unwrap();
                Ok::<_, DbError>(id)
            })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(300)).await;
    first.commit().await.unwrap();
    let mut ids = vec![a];
    for t in others {
        ids.push(t.await.unwrap().expect("no caller gets an error"));
    }
    let pending: Vec<(Uuid,)> =
        sqlx::query_as("SELECT id FROM jobs WHERE dedupe_key = 'k' AND state = 'queued'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(pending.len(), 1, "one pending job per key");
    assert!(ids.contains(&pending[0].0), "a caller's job");
    let cancelled: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE dedupe_key = 'k' AND state = 'cancelled'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(cancelled, 4);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn dedupe_keys_belong_to_a_tenant(pool: PgPool) {
    let other = Uuid::from_u128(2);
    sqlx::query("INSERT INTO tenants (id, name) VALUES ($1, 'other')")
        .bind(other)
        .execute(&pool)
        .await
        .unwrap();
    let theirs = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO jobs (id, tenant_id, kind, run_at, state, dedupe_key)
         VALUES ($1, $2, 'test', now(), 'queued', 'k')",
    )
    .bind(theirs)
    .bind(other)
    .execute(&pool)
    .await
    .unwrap();
    let ours = add(&pool, &job(now(&pool).await, Some("k"))).await;
    assert_eq!(state(&pool, theirs).await.0, "queued", "left alone");
    assert_eq!(state(&pool, ours).await.0, "queued");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn finished_at_is_when_the_run_ended(pool: PgPool) {
    let id = add(&pool, &job(now(&pool).await, None)).await;
    let run = jobs::claim(&pool, LEASE, &jobs::Retention::default())
        .await
        .unwrap()
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    let started: OffsetDateTime = sqlx::query_scalar("SELECT now()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query("SELECT pg_sleep(0.3)")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(jobs::complete_in(&mut tx, &run).await.unwrap());
    tx.commit().await.unwrap();
    let finished: OffsetDateTime = sqlx::query_scalar("SELECT finished_at FROM jobs WHERE id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(
        finished - started >= time::Duration::milliseconds(250),
        "{started} {finished}"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn finished_jobs_are_swept_once_old_enough(pool: PgPool) {
    let later = now(&pool).await + time::Duration::days(1);
    let mut ids = Vec::new();
    for (state, days) in [
        ("done", 31),
        ("cancelled", 31),
        ("failed", 91),
        ("done", 29),
        ("failed", 31),
        ("queued", 91),
    ] {
        let id = add(&pool, &job(later, None)).await;
        sqlx::query(
            "UPDATE jobs SET state = $2,
                 finished_at = CASE WHEN $2 = 'queued' THEN NULL
                                    ELSE now() - make_interval(days => $3) END,
                 created_at = now() - make_interval(days => $3)
             WHERE id = $1",
        )
        .bind(id)
        .bind(state)
        .bind(days)
        .execute(&pool)
        .await
        .unwrap();
        ids.push(id);
    }
    assert!(
        jobs::claim(&pool, LEASE, &jobs::Retention::default())
            .await
            .unwrap()
            .is_none()
    );
    let left: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM jobs ORDER BY id")
        .fetch_all(&pool)
        .await
        .unwrap();
    // Done and cancelled go past 30 days, failed past 90; recent and queued ones stay.
    assert_eq!(left, ids[3..]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_default_attempts_match_the_column(pool: PgPool) {
    let default: String = sqlx::query_scalar(
        "SELECT column_default FROM information_schema.columns
         WHERE table_name = 'jobs' AND column_name = 'max_attempts'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(default, jobs::DEFAULT_ATTEMPTS.to_string());
    let id = add(&pool, &job(now(&pool).await, None)).await;
    let max: i32 = sqlx::query_scalar("SELECT max_attempts FROM jobs WHERE id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(max, jobs::DEFAULT_ATTEMPTS);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn backoff_stops_growing_at_an_hour(pool: PgPool) {
    let id = add(
        &pool,
        &NewJob {
            max_attempts: Some(i32::MAX),
            ..job(now(&pool).await, None)
        },
    )
    .await;
    let mut delays = Vec::new();
    // 18 is the last attempt under an hour (3,240 s), 19 the first over (3,610 s); 50,000
    // would overflow a 32-bit square.
    for attempts in [18, 19, 100, 50_000] {
        sqlx::query("UPDATE jobs SET attempts = $2 - 1, run_at = now() WHERE id = $1")
            .bind(id)
            .bind(attempts)
            .execute(&pool)
            .await
            .unwrap();
        let j = jobs::claim(&pool, LEASE, &jobs::Retention::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(j.attempts, attempts);
        jobs::fail(&pool, &j, "down", "fault", true).await.unwrap();
        let (state, delay): (String, f64) = sqlx::query_as(
            "SELECT state, extract(epoch FROM run_at - now())::float8 FROM jobs WHERE id = $1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(state, "queued");
        delays.push(delay.round());
    }
    assert_eq!(delays, [3240.0, 3600.0, 3600.0, 3600.0]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn add_once_with_one_pending_adds_none_and_leaves_the_callers_transaction(pool: PgPool) {
    let at = now(&pool).await;
    let first = add(&pool, &job(at, Some("once"))).await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("CREATE TEMP TABLE written (n int) ON COMMIT PRESERVE ROWS")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert!(
        !jobs::add_once(&mut tx, &job(at, Some("once")))
            .await
            .unwrap()
    );
    // The clash rolled back its savepoint only: the caller's transaction goes on.
    sqlx::query("INSERT INTO written VALUES (1)")
        .execute(&mut *tx)
        .await
        .unwrap();
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM written")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(n, 1);
    tx.commit().await.unwrap();
    let ids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM jobs WHERE dedupe_key = 'once'")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(ids, vec![first], "the pending one is left in place");
}

/// `conn`'s backend, to watch from another session.
async fn pid(conn: &mut sqlx::PgConnection) -> i32 {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *conn)
        .await
        .unwrap()
}

/// Backend `pid`'s state, as another session sees it: `idle in transaction (aborted)` while
/// a dropped transaction's rollback waits for the connection's next use.
async fn session_state(pool: &PgPool, pid: i32) -> String {
    sqlx::query_scalar("SELECT state FROM pg_stat_activity WHERE pid = $1")
        .bind(pid)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A job naming a document but no collection, which the table refuses.
fn refused(run_at: OffsetDateTime, key: &str) -> NewJob<'static> {
    NewJob {
        document_id: Some(Uuid::now_v7()),
        ..job(run_at, Some(key))
    }
}

/// An add that fails ends its transaction before it returns, rather than leaving the
/// rollback for the connection's next use.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_failed_add_ends_its_transaction(pool: PgPool) {
    let at = now(&pool).await;
    for (i, which) in ["enqueue", "add_once", "replace_queued"]
        .into_iter()
        .enumerate()
    {
        let mut conn = pool.acquire().await.unwrap();
        let pid = pid(&mut conn).await;
        let bad = refused(at, &format!("k{i}"));
        let out = match which {
            "enqueue" => jobs::enqueue(&mut conn, &bad).await.map(drop),
            "add_once" => jobs::add_once(&mut conn, &bad).await.map(drop),
            _ => jobs::replace_queued(&mut conn, &bad).await.map(drop),
        };
        assert!(out.is_err(), "{which} refused nothing");
        assert_eq!(session_state(&pool, pid).await, "idle", "{which}");
    }
}

/// So does a `replace_queued` whose cancel of the queued job fails, here past its wait for
/// a lock on that job.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_failed_replace_ends_its_transaction(pool: PgPool) {
    let at = now(&pool).await;
    let queued = add(&pool, &job(at, Some("k"))).await;
    let mut hold = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM jobs WHERE id = $1 FOR UPDATE")
        .bind(queued)
        .execute(&mut *hold)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let pid = pid(&mut conn).await;
    sqlx::query("SET lock_timeout = '50ms'")
        .execute(&mut *conn)
        .await
        .unwrap();
    let out = jobs::replace_queued(&mut conn, &job(at, Some("k"))).await;
    assert!(out.is_err(), "the cancel didn't wait on the held job");
    assert_eq!(session_state(&pool, pid).await, "idle");
    hold.rollback().await.unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_deferred_job_that_completes_carries_no_code(pool: PgPool) {
    let id = add(&pool, &job(now(&pool).await, None)).await;
    let claimed = jobs::claim(&pool, LEASE, &jobs::Retention::default())
        .await
        .unwrap()
        .unwrap();
    assert!(
        jobs::defer(&pool, &claimed, Duration::ZERO, "a write held it", "busy")
            .await
            .unwrap()
    );
    due_now(&pool, id).await;
    let claimed = jobs::claim(&pool, LEASE, &jobs::Retention::default())
        .await
        .unwrap()
        .unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert!(jobs::complete_in(&mut tx, &claimed).await.unwrap());
    tx.commit().await.unwrap();
    let (state, code, error): (String, Option<String>, Option<String>) =
        sqlx::query_as("SELECT state, error_code, last_error FROM jobs WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(state, "done");
    assert_eq!(code, None, "no stale code on a job that succeeded");
    assert_eq!(
        error.as_deref(),
        Some("a write held it"),
        "last_error is kept"
    );
}

/// Adds a job of `kind` and sets it to `state`, finished `days` ago. `ran_out` spends its attempts.
async fn finished(
    pool: &PgPool,
    kind: &'static str,
    payload: serde_json::Value,
    state: &str,
    days: i32,
    ran_out: bool,
) -> Uuid {
    let id = add(
        pool,
        &NewJob {
            kind,
            payload,
            ..job(now(pool).await, None)
        },
    )
    .await;
    sqlx::query(
        "UPDATE jobs SET state = $2, finished_at = now() - make_interval(days => $3),
                attempts = CASE WHEN $4 THEN max_attempts ELSE 1 END WHERE id = $1",
    )
    .bind(id)
    .bind(state)
    .bind(days)
    .bind(ran_out)
    .execute(pool)
    .await
    .unwrap();
    id
}

async fn exists(pool: &PgPool, id: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM jobs WHERE id = $1)")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn done_and_cancelled_go_after_keep_finished_days(pool: PgPool) {
    let keep = jobs::Retention::default();
    let old_done = finished(&pool, "test", json!({}), "done", 31, false).await;
    let old_cancelled = finished(&pool, "test", json!({}), "cancelled", 31, false).await;
    let new_done = finished(&pool, "test", json!({}), "done", 29, false).await;
    let new_cancelled = finished(&pool, "test", json!({}), "cancelled", 29, false).await;
    jobs::claim(&pool, LEASE, &keep).await.unwrap();
    assert!(!exists(&pool, old_done).await && !exists(&pool, old_cancelled).await);
    assert!(exists(&pool, new_done).await && exists(&pool, new_cancelled).await);

    // The setting decides, not a fixed 30.
    let short = jobs::Retention {
        finished_days: 10,
        ..keep
    };
    jobs::claim(&pool, LEASE, &short).await.unwrap();
    assert!(!exists(&pool, new_done).await && !exists(&pool, new_cancelled).await);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn failed_jobs_stay_until_keep_failed_days(pool: PgPool) {
    let old = finished(&pool, "test", json!({}), "failed", 91, false).await;
    let recent = finished(&pool, "test", json!({}), "failed", 31, false).await;
    jobs::claim(&pool, LEASE, &jobs::Retention::default())
        .await
        .unwrap();
    assert!(!exists(&pool, old).await, "gone after 90 days");
    assert!(
        exists(&pool, recent).await,
        "kept past the 30 done jobs get"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_failed_cleanup_with_objects_left_is_kept(pool: PgPool) {
    // No `file` to look up, so it stands while it has attempts spent.
    let keys = json!({"keys": ["a/b/c.png"], "storage": "default"});
    let spent = finished(&pool, "file_cleanup", keys.clone(), "failed", 91, true).await;
    let retryable = finished(&pool, "file_cleanup", keys, "failed", 91, false).await;
    let other = finished(&pool, "publish", json!({}), "failed", 91, true).await;
    jobs::claim(&pool, LEASE, &jobs::Retention::default())
        .await
        .unwrap();
    assert!(exists(&pool, spent).await, "the only record of the objects");
    assert!(!exists(&pool, retryable).await && !exists(&pool, other).await);
}

/// `job`'s attempts, deferral count, state and seconds until it's due.
async fn wait_state(pool: &PgPool, id: Uuid) -> (i32, Option<i32>, String, f64) {
    sqlx::query_as(
        "SELECT attempts, (payload->>'deferred')::int, state,
                extract(epoch FROM run_at - now())::float8
         FROM jobs WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn postpone_requeues_without_spending(pool: PgPool) {
    let id = add(&pool, &job(now(&pool).await, None)).await;
    let claimed = jobs::claim(&pool, LEASE, &jobs::Retention::default())
        .await
        .unwrap()
        .unwrap();
    // One deferral on record first, so leaving the count alone is visible.
    assert!(
        jobs::defer(&pool, &claimed, Duration::ZERO, "held", "busy")
            .await
            .unwrap()
    );
    due_now(&pool, id).await;
    let claimed = jobs::claim(&pool, LEASE, &jobs::Retention::default())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.attempts, 1);
    assert!(
        jobs::postpone(&pool, &claimed, Duration::from_secs(30))
            .await
            .unwrap()
    );
    let (attempts, deferred, state, due_in) = wait_state(&pool, id).await;
    assert_eq!((attempts, deferred, state.as_str()), (0, Some(1), "queued"));
    assert!((29.0..=31.0).contains(&due_in), "due in {due_in} s");
    let locked: Option<OffsetDateTime> =
        sqlx::query_scalar("SELECT locked_until FROM jobs WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(locked, None, "the lease is cleared");
    assert!(
        jobs::claim(&pool, LEASE, &jobs::Retention::default())
            .await
            .unwrap()
            .is_none(),
        "not due yet"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn postpone_a_hundred_times_never_fails_the_job(pool: PgPool) {
    let id = add(&pool, &job(now(&pool).await, None)).await;
    for _ in 0..100 {
        let claimed = jobs::claim(&pool, LEASE, &jobs::Retention::default())
            .await
            .unwrap()
            .expect("still claimable");
        assert_eq!(claimed.attempts, 1);
        assert!(
            jobs::postpone(&pool, &claimed, Duration::ZERO)
                .await
                .unwrap()
        );
        due_now(&pool, id).await;
    }
    let (attempts, deferred, state, _) = wait_state(&pool, id).await;
    assert_eq!((attempts, deferred, state.as_str()), (0, None, "queued"));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stale_run_cannot_postpone(pool: PgPool) {
    let id = add(&pool, &job(now(&pool).await, None)).await;
    let a = jobs::claim(&pool, LEASE, &jobs::Retention::default())
        .await
        .unwrap()
        .unwrap();
    expire(&pool, id).await;
    let b = jobs::claim(&pool, LEASE, &jobs::Retention::default())
        .await
        .unwrap()
        .unwrap();
    let before = wait_state(&pool, id).await;
    assert!(
        !jobs::postpone(&pool, &a, Duration::from_secs(30))
            .await
            .unwrap()
    );
    let after = wait_state(&pool, id).await;
    assert_eq!(
        (after.0, after.1, after.2.as_str()),
        (b.attempts, before.1, "running")
    );
    assert!(
        jobs::heartbeat(&pool, &b, LEASE).await.unwrap(),
        "B still holds it"
    );
}
