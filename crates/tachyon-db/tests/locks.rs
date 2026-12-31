#![allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_core::CollectionSchema;
use tachyon_db::documents::{self, Prepared};
use tachyon_db::locks::{self, LockKey};
use tachyon_db::{DEFAULT_TENANT, collections};
use uuid::Uuid;

const A: &[u8] = b"token a";
const B: &[u8] = b"token b";

async fn put(
    pool: &PgPool,
    key: &LockKey<'_>,
    user: Uuid,
    token: &[u8],
    from: Option<&[u8]>,
) -> bool {
    let mut tx = pool.begin().await.unwrap();
    let taken = locks::put(&mut tx, key, user, token, 60, from)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    taken.is_some()
}

async fn row(pool: &PgPool, key: &LockKey<'_>) -> Option<locks::LockRow> {
    let mut tx = pool.begin().await.unwrap();
    let row = locks::row_for_update(&mut tx, key).await.unwrap();
    tx.commit().await.unwrap();
    row
}

async fn count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM doc_locks")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_put_replaces_a_lapsed_row(pool: PgPool) {
    let id = Uuid::now_v7();
    let key = LockKey::Doc {
        collection: "posts",
        id,
    };
    let (alice, bob) = (Uuid::now_v7(), Uuid::now_v7());
    assert!(put(&pool, &key, alice, A, None).await);
    let first = row(&pool, &key).await.unwrap();
    assert!(first.live);
    assert_eq!((first.user_id, first.doc_id), (alice, Some(id)));

    sqlx::query("UPDATE doc_locks SET expires_at = now() - interval '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(!row(&pool, &key).await.unwrap().live);

    assert!(put(&pool, &key, bob, B, None).await);
    assert_eq!(count(&pool).await, 1);
    let second = row(&pool, &key).await.unwrap();
    assert!(second.live);
    assert_eq!((second.user_id, second.token_hash.as_slice()), (bob, B));
    assert_eq!(second.taken_from_token_hash, None);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_put_never_replaces_a_live_row(pool: PgPool) {
    let key = LockKey::Doc {
        collection: "posts",
        id: Uuid::now_v7(),
    };
    let (alice, bob) = (Uuid::now_v7(), Uuid::now_v7());
    assert!(put(&pool, &key, alice, A, None).await);
    assert!(!put(&pool, &key, bob, B, None).await);
    assert_eq!(row(&pool, &key).await.unwrap().token_hash, A);

    // A takeover names the token it takes from, and only that one.
    assert!(!put(&pool, &key, bob, B, Some(b"not a")).await);
    assert_eq!(row(&pool, &key).await.unwrap().token_hash, A);
    assert!(put(&pool, &key, bob, B, Some(A)).await);
    let taken = row(&pool, &key).await.unwrap();
    assert_eq!((taken.user_id, taken.token_hash.as_slice()), (bob, B));
    assert_eq!(taken.taken_from_token_hash.as_deref(), Some(A));
    assert_eq!(count(&pool).await, 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn two_first_takes_at_once_leave_one_winner(pool: PgPool) {
    let id = Uuid::now_v7();
    let key = LockKey::Doc {
        collection: "posts",
        id,
    };
    let mut first = pool.begin().await.unwrap();
    let won = locks::put(&mut first, &key, Uuid::now_v7(), A, 60, None)
        .await
        .unwrap();
    assert!(won.is_some());

    // The second take starts before the first commits, so it waits on the first's row.
    let second = tokio::spawn({
        let pool = pool.clone();
        async move {
            let key = LockKey::Doc {
                collection: "posts",
                id,
            };
            let mut tx = pool.begin().await.unwrap();
            let taken = locks::put(&mut tx, &key, Uuid::now_v7(), B, 60, None)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            taken
        }
    });
    let started = Instant::now();
    while sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM pg_stat_activity
         WHERE datname = current_database() AND wait_event_type = 'Lock'
           AND query LIKE 'INSERT INTO doc_locks%'",
    )
    .fetch_one(&pool)
    .await
    .unwrap()
        == 0
    {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the second take never waited"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    first.commit().await.unwrap();

    assert_eq!(second.await.unwrap(), None);
    assert_eq!(row(&pool, &key).await.unwrap().token_hash, A);
    assert_eq!(count(&pool).await, 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_release_needs_the_token(pool: PgPool) {
    let key = LockKey::Doc {
        collection: "posts",
        id: Uuid::now_v7(),
    };
    assert!(put(&pool, &key, Uuid::now_v7(), A, None).await);

    let mut tx = pool.begin().await.unwrap();
    locks::release(&mut tx, &key, B).await.unwrap();
    tx.commit().await.unwrap();
    assert!(row(&pool, &key).await.is_some());

    let mut tx = pool.begin().await.unwrap();
    locks::release(&mut tx, &key, A).await.unwrap();
    tx.commit().await.unwrap();
    assert!(row(&pool, &key).await.is_none());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_renew_and_a_drop_need_no_token(pool: PgPool) {
    let key = LockKey::Global("site");
    assert!(put(&pool, &key, Uuid::now_v7(), A, None).await);
    let before = row(&pool, &key).await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    let until = locks::renew(&mut tx, &key, 600).await.unwrap();
    tx.commit().await.unwrap();
    let after = row(&pool, &key).await.unwrap();
    assert_eq!(after.expires_at, until);
    assert!(until > before.expires_at);
    assert_eq!(after.taken_at, before.taken_at);

    let mut tx = pool.begin().await.unwrap();
    locks::drop_in(&mut tx, &key).await.unwrap();
    assert!(matches!(
        locks::renew(&mut tx, &key, 60).await,
        Err(tachyon_db::DbError::NotFound)
    ));
    tx.commit().await.unwrap();
    assert!(row(&pool, &key).await.is_none());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_document_and_a_global_never_share_a_row(pool: PgPool) {
    let id = Uuid::now_v7();
    let doc = LockKey::Doc {
        collection: "site",
        id,
    };
    let global = LockKey::Global("site");
    let user = Uuid::now_v7();
    assert!(put(&pool, &doc, user, A, None).await);
    assert!(put(&pool, &global, user, B, None).await);
    assert_eq!(count(&pool).await, 2);
    assert_eq!(row(&pool, &doc).await.unwrap().doc_id, Some(id));
    assert_eq!(row(&pool, &global).await.unwrap().doc_id, None);

    // A second take of the global lands on its row.
    assert!(put(&pool, &global, user, A, Some(B)).await);
    assert_eq!(count(&pool).await, 2);
    assert_eq!(row(&pool, &global).await.unwrap().token_hash, A);

    // A global named like the collection never shows among its documents' locks.
    let live = locks::live_in(&pool, "site", 10).await.unwrap();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].doc_id, Some(id));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn live_in_lists_live_locks_most_recent_first(pool: PgPool) {
    let (a, b, lapsed, other) = (
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    );
    for (collection, id) in [
        ("posts", a),
        ("posts", b),
        ("posts", lapsed),
        ("pages", other),
    ] {
        assert!(
            put(
                &pool,
                &LockKey::Doc { collection, id },
                Uuid::now_v7(),
                A,
                None
            )
            .await
        );
    }
    sqlx::query("UPDATE doc_locks SET renewed_at = now() - interval '1 minute' WHERE doc_id = $1")
        .bind(a)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE doc_locks SET expires_at = now() - interval '1 second' WHERE doc_id = $1")
        .bind(lapsed)
        .execute(&pool)
        .await
        .unwrap();

    let ids =
        |rows: Vec<locks::LockRow>| rows.iter().map(|r| r.doc_id.unwrap()).collect::<Vec<_>>();
    assert_eq!(
        ids(locks::live_in(&pool, "posts", 10).await.unwrap()),
        [b, a]
    );
    assert_eq!(ids(locks::live_in(&pool, "posts", 1).await.unwrap()), [b]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn two_tenants_never_share_a_lock(pool: PgPool) {
    // Every query runs as DEFAULT_TENANT, so another tenant's rows are written here directly.
    let other = Uuid::from_u128(2);
    assert_ne!(other, DEFAULT_TENANT);
    let id = Uuid::now_v7();
    let theirs = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO doc_locks (id, tenant_id, collection, doc_id, global, user_id, token_hash,
                                taken_at, renewed_at, expires_at)
         VALUES (gen_random_uuid(), $1, 'posts', $2, NULL, $3, $4, now(), now(), now() + interval '1 hour'),
                (gen_random_uuid(), $1, 'site', NULL, 'site', $3, $4, now(), now(), now() + interval '1 hour')",
    )
    .bind(other)
    .bind(id)
    .bind(theirs)
    .bind(B)
    .execute(&pool)
    .await
    .unwrap();

    for key in [
        LockKey::Doc {
            collection: "posts",
            id,
        },
        LockKey::Global("site"),
    ] {
        assert!(row(&pool, &key).await.is_none());
        assert!(locks::live_in(&pool, "posts", 10).await.unwrap().is_empty());
        let mine = Uuid::now_v7();
        assert!(put(&pool, &key, mine, A, None).await);
        assert_eq!(row(&pool, &key).await.unwrap().user_id, mine);

        let mut tx = pool.begin().await.unwrap();
        locks::release(&mut tx, &key, B).await.unwrap();
        locks::release(&mut tx, &key, A).await.unwrap();
        tx.commit().await.unwrap();
        assert!(row(&pool, &key).await.is_none());
    }
    assert_eq!(count(&pool).await, 2, "the other tenant's locks stay");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_trash_and_a_purge_drop_the_documents_lock(pool: PgPool) {
    let schema: CollectionSchema = serde_json::from_value(
        json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]}),
    )
    .unwrap();
    let c = collections::create(&pool, &schema).await.unwrap().id;
    let mut ids = vec![];
    for _ in 0..2 {
        let doc = Prepared::plain(json!({"title": "t"}).as_object().unwrap().clone());
        ids.push(documents::insert(&pool, c, 1, None, &doc).await.unwrap().id);
    }
    let [trashed, live] = ids[..] else {
        unreachable!()
    };
    for id in [trashed, live] {
        assert!(
            put(
                &pool,
                &LockKey::Doc {
                    collection: "posts",
                    id
                },
                Uuid::now_v7(),
                A,
                None
            )
            .await
        );
    }
    let key = LockKey::Doc {
        collection: "posts",
        id: trashed,
    };
    // The trash drops a document's lock, and only that document's.
    documents::delete(&pool, c, trashed).await.unwrap();
    assert!(row(&pool, &key).await.is_none());
    assert_eq!(count(&pool).await, 1);
    // A row left on it (a take that raced the trash) goes at the purge.
    assert!(put(&pool, &key, Uuid::now_v7(), A, None).await);

    // A live document named among the ids isn't purged, so its lock stays.
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        documents::purge_in(&mut tx, c, &[trashed, live])
            .await
            .unwrap(),
        1
    );
    tx.commit().await.unwrap();
    assert!(
        row(
            &pool,
            &LockKey::Doc {
                collection: "posts",
                id: trashed
            }
        )
        .await
        .is_none()
    );
    assert!(
        row(
            &pool,
            &LockKey::Doc {
                collection: "posts",
                id: live
            }
        )
        .await
        .is_some()
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_lock_wait_times_out_after_two_seconds(pool: PgPool) {
    let key = LockKey::Doc {
        collection: "posts",
        id: Uuid::now_v7(),
    };
    assert!(put(&pool, &key, Uuid::now_v7(), A, None).await);

    let mut holder = pool.begin().await.unwrap();
    assert!(
        locks::row_for_update(&mut holder, &key)
            .await
            .unwrap()
            .is_some()
    );

    let mut waiter = pool.begin().await.unwrap();
    locks::busy_wait(&mut waiter).await.unwrap();
    let started = Instant::now();
    let e = locks::row_for_update(&mut waiter, &key).await.unwrap_err();
    let waited = started.elapsed();
    assert!(locks::is_lock_timeout(&e), "{e:?}");
    // Postgres times the wait on its own clock: under Docker Desktop that VM clock runs a
    // few percent fast, so 2 s there can be under 1.9 s here.
    assert!(
        waited >= Duration::from_millis(1500) && waited < Duration::from_secs(3),
        "{waited:?}"
    );
    waiter.rollback().await.unwrap();

    // A shared read waits on the same holder.
    let mut reader = pool.begin().await.unwrap();
    locks::busy_wait(&mut reader).await.unwrap();
    assert!(locks::is_lock_timeout(
        &locks::row_for_share(&mut reader, &key).await.unwrap_err()
    ));
    reader.rollback().await.unwrap();
    holder.commit().await.unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn deleting_a_collection_or_a_global_drops_its_locks(pool: PgPool) {
    let make = async |s: Value| {
        let schema: CollectionSchema = serde_json::from_value(s).unwrap();
        collections::create(&pool, &schema).await.unwrap().id
    };
    let posts = make(json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]})).await;
    make(json!({"slug": "site", "kind": "global", "fields": []})).await;
    let doc = Prepared::plain(json!({"title": "t"}).as_object().unwrap().clone());
    let id = documents::insert(&pool, posts, 1, None, &doc)
        .await
        .unwrap()
        .id;
    let kept = Uuid::now_v7();
    for key in [
        LockKey::Doc {
            collection: "posts",
            id,
        },
        LockKey::Global("site"),
        LockKey::Doc {
            collection: "pages",
            id: kept,
        },
    ] {
        assert!(put(&pool, &key, Uuid::now_v7(), A, None).await);
    }

    for slug in ["posts", "site"] {
        collections::delete_collection(&pool, slug, None, true)
            .await
            .unwrap();
    }
    make(json!({"slug": "site", "kind": "global", "fields": []})).await;
    assert!(row(&pool, &LockKey::Global("site")).await.is_none());
    assert!(
        row(
            &pool,
            &LockKey::Doc {
                collection: "posts",
                id
            }
        )
        .await
        .is_none()
    );
    assert!(
        row(
            &pool,
            &LockKey::Doc {
                collection: "pages",
                id: kept
            }
        )
        .await
        .is_some()
    );
}
