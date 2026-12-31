#![allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]

mod common;

use std::time::Duration;

use common::{account, limits};
use sqlx::PgPool;
use tachyon_core::auth::{Abilities, Content};
use tachyon_db::DbError;
use tachyon_db::auth::{self, Minted, NewAccount, NewShare, PreviewScope, ShareVia, Shares};
use uuid::Uuid;

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn users_collection_is_created_once(pool: PgPool) {
    let a = auth::ensure_users_collection(&pool).await.unwrap();
    let b = auth::ensure_users_collection(&pool).await.unwrap();
    assert_eq!(a.id, b.id);
    assert_eq!(a.schema.slug, "users");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn setup_creates_an_account_only_when_there_are_none(pool: PgPool) {
    assert!(!auth::has_accounts(&pool).await.unwrap());
    let users = auth::ensure_users_collection(&pool).await.unwrap();
    let new = NewAccount {
        email: "a@b.co",
        name: "A",
        password_hash: "h",
        role: "admin",
    };
    // Without the stored token, refused.
    assert!(matches!(
        auth::create_account(&pool, &users, &new, Some(b"token hash")).await,
        Err(DbError::SetupToken)
    ));
    assert!(
        auth::insert_setup_token(&pool, b"token hash")
            .await
            .unwrap()
    );
    assert!(matches!(
        auth::create_account(&pool, &users, &new, Some(b"another hash")).await,
        Err(DbError::SetupToken)
    ));
    auth::create_account(&pool, &users, &new, Some(b"token hash"))
        .await
        .unwrap();
    assert_eq!(auth::setup_token_hash(&pool).await.unwrap(), None);
    assert!(auth::has_accounts(&pool).await.unwrap());
    let again = NewAccount {
        email: "c@d.co",
        ..new
    };
    assert!(matches!(
        auth::create_account(&pool, &users, &again, Some(b"token hash")).await,
        Err(DbError::Conflict(_))
    ));
    // Once an account exists, no token is stored or replaced.
    assert!(
        !auth::insert_setup_token(&pool, b"token hash")
            .await
            .unwrap()
    );
    assert!(matches!(
        auth::replace_setup_token(&pool, b"token hash").await,
        Err(DbError::Conflict(_))
    ));
    assert_eq!(auth::setup_token_hash(&pool).await.unwrap(), None);
}

/// A server starting while a setup commits: its token insert waits on the setup lock, then
/// finds the account and stores nothing, so no token outlives setup and none is logged.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_server_starting_during_setup_waits_for_it_and_stores_no_token(pool: PgPool) {
    let users = auth::ensure_users_collection(&pool).await.unwrap();
    assert!(
        auth::insert_setup_token(&pool, b"token hash")
            .await
            .unwrap()
    );
    let new = NewAccount {
        email: "a@b.co",
        name: "A",
        password_hash: "h",
        role: "admin",
    };
    let profile = tachyon_db::documents::Prepared::plain(Default::default());
    // The setup, holding the lock with the token deleted and the account made, uncommitted.
    let mut setup = pool.begin().await.unwrap();
    auth::create_account_in(
        &mut setup,
        &users,
        &new,
        &profile,
        Some(b"token hash"),
        None,
        None,
    )
    .await
    .unwrap();
    let starting = tokio::spawn({
        let pool = pool.clone();
        async move { auth::insert_setup_token(&pool, b"another").await.unwrap() }
    });
    // Only once the insert is queued behind the setup's lock does the setup commit.
    let mut waits = 0;
    loop {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_locks l JOIN pg_database d ON d.oid = l.database
                            WHERE d.datname = current_database() AND l.locktype = 'advisory'
                              AND l.objid = 7311001 AND NOT l.granted)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if waiting {
            break;
        }
        waits += 1;
        assert!(
            waits < 500,
            "the token insert never waited on the setup lock"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    setup.commit().await.unwrap();
    assert!(!starting.await.unwrap(), "a token was stored after setup");
    assert_eq!(auth::setup_token_hash(&pool).await.unwrap(), None);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn accounts_are_unique_by_lowercased_email(pool: PgPool) {
    account(&pool, "Ann@Example.com", "editor").await;
    let users = auth::ensure_users_collection(&pool).await.unwrap();
    let dup = NewAccount {
        email: "ann@example.COM",
        name: "B",
        password_hash: "h",
        role: "viewer",
    };
    assert!(matches!(
        auth::create_account(&pool, &users, &dup, None).await,
        Err(DbError::Conflict(_))
    ));
    let found = auth::account_by_email(&pool, "ANN@example.com")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.email, "ann@example.com");
    assert_eq!(found.role, "editor");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn failures_lock_after_five_in_the_window(pool: PgPool) {
    use auth::Attempt::{Counted, Locked};
    let id = account(&pool, "a@b.co", "editor").await;
    let count = |user: Option<Uuid>, client: &'static str| {
        let pool = pool.clone();
        async move {
            auth::count_attempt(&pool, user, client, &limits())
                .await
                .unwrap()
        }
    };
    for _ in 0..5 {
        assert!(matches!(count(Some(id), "203.0.113.1").await, Counted(_)));
    }
    // Locked for that client until the lock runs out, and only for it. The locked attempt
    // still counts toward the client's total, as an unknown email's would.
    assert_eq!(count(Some(id), "203.0.113.1").await, Locked);
    let Counted(right) = count(Some(id), "203.0.113.2").await else {
        panic!("not counted");
    };
    // A right password clears the pair, and takes its own count back off the totals.
    auth::reset_failures(&pool, id, "203.0.113.2", &limits(), right)
        .await
        .unwrap();
    let rows: Vec<(Uuid, String, i32)> =
        sqlx::query_as("SELECT user_id, client, failures FROM login_failures ORDER BY 1, 2")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(
        rows,
        [
            (Uuid::nil(), "203.0.113.1".into(), 6),
            (Uuid::nil(), "203.0.113.2".into(), 0),
            (id, "".into(), 5),
            (id, "203.0.113.1".into(), 5),
        ]
    );

    // Failures spread beyond the window start counting again.
    let other = account(&pool, "c@d.co", "editor").await;
    for _ in 0..4 {
        assert!(matches!(
            count(Some(other), "198.51.100.1").await,
            Counted(_)
        ));
    }
    sqlx::query(
        "UPDATE login_failures SET first_failure_at = now() - interval '16 minutes' WHERE user_id = $1",
    )
    .bind(other)
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(
        count(Some(other), "198.51.100.1").await,
        Counted(_)
    ));
    assert!(matches!(
        count(Some(other), "198.51.100.1").await,
        Counted(_)
    ));

    // A lock runs out on its own, and attempts count from one again.
    sqlx::query(
        "UPDATE login_failures SET first_failure_at = now() - interval '16 minutes', locked_until = now() WHERE user_id = $1",
    )
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    assert!(matches!(count(Some(id), "203.0.113.1").await, Counted(_)));
    let failures: i32 = sqlx::query_scalar(
        "SELECT failures FROM login_failures WHERE user_id = $1 AND client = '203.0.113.1'",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(failures, 1);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_account_and_client_ceilings_lock_across_the_other(pool: PgPool) {
    use auth::Attempt::{ClientLocked, Counted, Locked};
    let id = account(&pool, "a@b.co", "editor").await;
    // Fifty from fifty addresses lock the account for everyone, a new address included.
    for i in 0..50 {
        let client = format!("203.0.113.{i}");
        let got = auth::count_attempt(&pool, Some(id), &client, &limits()).await;
        assert!(matches!(got.unwrap(), Counted(_)));
    }
    let fresh = auth::count_attempt(&pool, Some(id), "198.51.100.1", &limits()).await;
    assert_eq!(fresh.unwrap(), Locked);
    // A hundred from one address, unknown emails counted too, turn that client away on
    // every account, saying when to come back; other clients carry on.
    for _ in 0..100 {
        let got = auth::count_attempt(&pool, None, "192.0.2.1", &limits()).await;
        assert!(matches!(got.unwrap(), Counted(_)));
    }
    let other = account(&pool, "c@d.co", "editor").await;
    for user in [None, Some(other)] {
        match auth::count_attempt(&pool, user, "192.0.2.1", &limits())
            .await
            .unwrap()
        {
            ClientLocked(wait) => assert!((899..=900).contains(&wait), "{wait}"),
            got => panic!("{got:?}"),
        }
    }
    let elsewhere = auth::count_attempt(&pool, Some(other), "192.0.2.2", &limits()).await;
    assert!(matches!(elsewhere.unwrap(), Counted(_)));
    // Nothing the client was locked out of was counted.
    let client: i32 =
        sqlx::query_scalar("SELECT failures FROM login_failures WHERE client = '192.0.2.1'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(client, 100);
}

/// A client turned away lets its count's row go before it's told, not when its connection
/// is next used: the attempts queued on that row would wait till then.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_client_turned_away_lets_its_row_go_at_once(pool: PgPool) {
    let got = auth::count_attempt(&pool, None, "192.0.2.1", &limits()).await;
    assert!(matches!(got.unwrap(), auth::Attempt::Counted(_)));
    sqlx::query("UPDATE login_failures SET locked_until = now() + interval '15 minutes'")
        .execute(&pool)
        .await
        .unwrap();
    let slow = common::slow::slow_pool(&pool).await;
    let got = auth::count_attempt(&slow, None, "192.0.2.1", &limits()).await;
    assert!(matches!(got.unwrap(), auth::Attempt::ClientLocked(_)));
    let lock =
        sqlx::query("SELECT 1 FROM login_failures WHERE client = '192.0.2.1' FOR UPDATE NOWAIT")
            .execute(&pool)
            .await;
    slow.close().await;
    assert!(lock.is_ok(), "the row is still locked: {lock:?}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_right_password_takes_back_nothing_from_a_later_window(pool: PgPool) {
    let id = account(&pool, "a@b.co", "editor").await;
    let got = auth::count_attempt(&pool, Some(id), "203.0.113.1", &limits()).await;
    let auth::Attempt::Counted(right) = got.unwrap() else {
        panic!("not counted");
    };
    // While that password is checked, the window rolls over and a wrong one opens the next.
    sqlx::query("UPDATE login_failures SET first_failure_at = now() - interval '16 minutes'")
        .execute(&pool)
        .await
        .unwrap();
    auth::count_attempt(&pool, Some(id), "198.51.100.1", &limits())
        .await
        .unwrap();
    auth::reset_failures(&pool, id, "203.0.113.1", &limits(), right)
        .await
        .unwrap();
    let account: i32 = sqlx::query_scalar(
        "SELECT failures FROM login_failures WHERE user_id = $1 AND client = ''",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(account, 1, "the wrong password still counts");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_sweep_deletes_counts_that_have_run_out(pool: PgPool) {
    let id = account(&pool, "a@b.co", "editor").await;
    for client in ["203.0.113.1", "203.0.113.2"] {
        auth::count_attempt(&pool, Some(id), client, &limits())
            .await
            .unwrap();
    }
    // The pair's window passed and nothing locked: gone. A lock still running: kept.
    sqlx::query(
        "UPDATE login_failures SET first_failure_at = now() - interval '16 minutes'
         WHERE client = '203.0.113.1'",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE login_failures SET first_failure_at = now() - interval '16 minutes',
         locked_until = now() + interval '1 minute' WHERE client = '203.0.113.2' AND user_id = $1",
    )
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(
        auth::delete_old_failures(&pool, &limits()).await.unwrap(),
        2
    );
    let left: Vec<String> =
        sqlx::query_scalar("SELECT client FROM login_failures ORDER BY user_id, client")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(left, ["203.0.113.2", "", "203.0.113.2"]);
}

/// `n` counts from `n` clients, all run out.
async fn old_failures(pool: &PgPool, n: i32) {
    sqlx::query(
        "INSERT INTO login_failures (user_id, client, failures, first_failure_at)
         SELECT '00000000-0000-0000-0000-000000000000', 'c' || i, 1, now() - interval '1 hour'
         FROM generate_series(1, $1) i",
    )
    .bind(n)
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_sweep_keeps_up_with_more_than_one_batch(pool: PgPool) {
    // Anyone can make these, from as many addresses as they have, so one run takes them all.
    let n = auth::DEAD_SESSIONS_PER_RUN as i32 + 1;
    old_failures(&pool, n).await;
    let gone = auth::delete_old_failures(&pool, &limits()).await.unwrap();
    assert_eq!(gone, n as u64);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_sweep_passes_over_a_count_an_attempt_holds(pool: PgPool) {
    old_failures(&pool, 2).await;
    // An attempt holding a row, as one does while it takes its others.
    let mut held = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM login_failures WHERE client = 'c1' FOR UPDATE")
        .execute(&mut *held)
        .await
        .unwrap();
    let limits = limits();
    let sweep = auth::delete_old_failures(&pool, &limits);
    let gone = tokio::time::timeout(Duration::from_secs(5), sweep)
        .await
        .expect("the sweep waited on a held row")
        .unwrap();
    assert_eq!(gone, 1);
    held.rollback().await.unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_session_needs_the_password_that_was_checked(pool: PgPool) {
    let id = account(&pool, "a@b.co", "author").await;
    let checked = common::changed_at(&pool, id).await;
    // A change committed between the check and the session, even back to the same hash.
    auth::set_password(&pool, id, "hash").await.unwrap();
    assert!(matches!(
        auth::create_session(&pool, id, checked, b"old", &limits(), None, None).await,
        Err(DbError::NotFound)
    ));
    let none: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(none, 0);
    let now = common::changed_at(&pool, id).await;
    assert!(now > checked);
    auth::create_session(&pool, id, now, b"new", &limits(), None, None)
        .await
        .unwrap();
    // Two changes inside one clock tick still move it.
    let mut tx = pool.begin().await.unwrap();
    auth::set_password(&mut *tx, id, "a").await.unwrap();
    let first: time::OffsetDateTime =
        sqlx::query_scalar("SELECT password_changed_at FROM accounts WHERE user_id = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    auth::set_password(&mut *tx, id, "b").await.unwrap();
    let second: time::OffsetDateTime =
        sqlx::query_scalar("SELECT password_changed_at FROM accounts WHERE user_id = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert!(second > first);
}

/// Two logins on an outdated hash: the first rehashes it before the second starts its
/// session. The second checked the same password, so it still gets in.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_rehash_between_check_and_session_isnt_a_change(pool: PgPool) {
    let id = account(&pool, "a@b.co", "author").await;
    let checked = common::changed_at(&pool, id).await;
    assert!(
        auth::replace_hash(&pool, id, "hash", "rehashed")
            .await
            .unwrap()
    );
    assert_eq!(common::changed_at(&pool, id).await, checked);
    auth::create_session(&pool, id, checked, b"second", &limits(), None, None)
        .await
        .unwrap();
    // The hash it was told to replace is gone: nothing is stored.
    assert!(
        !auth::replace_hash(&pool, id, "hash", "stale")
            .await
            .unwrap()
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn sessions_expire_idle_and_absolute(pool: PgPool) {
    let id = account(&pool, "a@b.co", "author").await;
    let s = auth::create_session(
        &pool,
        id,
        common::changed_at(&pool, id).await,
        b"token-1",
        &limits(),
        Some("ua"),
        Some("1.2.3.4"),
    )
    .await
    .unwrap();
    let (session, who) = auth::session_by_hash(&pool, b"token-1", &limits())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(session, s);
    assert_eq!(who.user_id, id);
    assert_eq!(who.role, "author");
    assert_eq!(
        who.abilities,
        Abilities {
            content: Content::Own,
            schemas: false,
            users: false
        }
    );

    sqlx::query("UPDATE sessions SET last_seen_at = now() - interval '8 days' WHERE id = $1")
        .bind(s)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        auth::session_by_hash(&pool, b"token-1", &limits())
            .await
            .unwrap()
            .is_none(),
        "idle"
    );

    let s2 = auth::create_session(
        &pool,
        id,
        common::changed_at(&pool, id).await,
        b"token-2",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE sessions SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(s2)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        auth::session_by_hash(&pool, b"token-2", &limits())
            .await
            .unwrap()
            .is_none(),
        "absolute"
    );
    assert!(
        auth::session_by_hash(&pool, b"nope", &limits())
            .await
            .unwrap()
            .is_none()
    );

    // Both are gone for good once the sweep deletes them; a live one stays.
    auth::create_session(
        &pool,
        id,
        common::changed_at(&pool, id).await,
        b"token-3",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        auth::delete_dead_sessions(&pool, &limits()).await.unwrap(),
        2
    );
    let left: Vec<Vec<u8>> = sqlx::query_scalar("SELECT token_hash FROM sessions")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(left, [b"token-3".to_vec()]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn preview_tokens_are_swept_once_expired_and_go_with_keys(pool: PgPool) {
    let id = account(&pool, "ada@example.com", "admin").await;
    let users = auth::ensure_users_collection(&pool).await.unwrap();
    let s = auth::create_session(
        &pool,
        id,
        common::changed_at(&pool, id).await,
        b"token",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    let ttl = Duration::from_secs(300);
    let mint = |prefix: &'static str| {
        let pool = pool.clone();
        async move {
            auth::create_preview_token(
                &pool,
                s,
                id,
                PreviewScope::Read,
                users.id,
                id,
                prefix,
                b"h",
                ttl,
            )
            .await
            .unwrap()
        }
    };
    for prefix in ["live", "dead"] {
        mint(prefix).await;
    }
    let found = |prefix: &'static str| {
        let pool = pool.clone();
        async move {
            auth::preview_token_by_prefix(&pool, prefix, &limits())
                .await
                .unwrap()
                .is_some()
        }
    };
    sqlx::query(
        "UPDATE preview_tokens SET expires_at = now() - interval '1 second' WHERE prefix = 'dead'",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert!(!found("dead").await);
    assert_eq!(auth::delete_expired_preview_tokens(&pool).await.unwrap(), 1);
    assert!(found("live").await);
    // Minting one clears its session's expired ones without waiting for the sweep.
    sqlx::query(
        "UPDATE preview_tokens SET expires_at = now() - interval '1 second' WHERE prefix = 'live'",
    )
    .execute(&pool)
    .await
    .unwrap();
    mint("next").await;
    let left: Vec<String> = sqlx::query_scalar("SELECT prefix FROM preview_tokens")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(left, ["next"]);
    // A scope this build doesn't know grants nothing.
    sqlx::query("ALTER TABLE preview_tokens DROP CONSTRAINT preview_tokens_scope_check")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE preview_tokens SET scope = 'reed'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(!found("next").await);
    sqlx::query("UPDATE preview_tokens SET scope = 'read'")
        .execute(&pool)
        .await
        .unwrap();
    assert!(found("next").await);
    // Wherever a user's keys are revoked (a new password, a reset, a delete), so are these.
    auth::revoke_api_keys(&pool, id).await.unwrap();
    assert!(!found("next").await);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_preview_mint_keeps_a_session_to_its_newest_200(pool: PgPool) {
    let id = account(&pool, "ada@example.com", "admin").await;
    let users = auth::ensure_users_collection(&pool).await.unwrap();
    let s = auth::create_session(
        &pool,
        id,
        common::changed_at(&pool, id).await,
        b"token",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    for n in 0..201 {
        auth::create_preview_token(
            &pool,
            s,
            id,
            PreviewScope::Populate,
            users.id,
            id,
            &format!("p{n}"),
            b"h",
            Duration::from_secs(300),
        )
        .await
        .unwrap();
    }
    let left: Vec<String> = sqlx::query_scalar("SELECT prefix FROM preview_tokens ORDER BY id")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(left.len(), 200);
    assert_eq!(left[0], "p1", "the oldest went");
    assert_eq!(left[199], "p200");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_preview_mint_for_an_ended_session_is_not_found(pool: PgPool) {
    let id = account(&pool, "ada@example.com", "admin").await;
    let users = auth::ensure_users_collection(&pool).await.unwrap();
    let s = auth::create_session(
        &pool,
        id,
        common::changed_at(&pool, id).await,
        b"token",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    let mint = |session: Uuid, collection: Uuid| {
        let pool = pool.clone();
        async move {
            auth::create_preview_token(
                &pool,
                session,
                id,
                PreviewScope::Read,
                collection,
                id,
                "p",
                b"h",
                Duration::from_secs(300),
            )
            .await
        }
    };
    // As when the editor signs out while the mint is under way.
    assert!(auth::revoke_session(&pool, id, s).await.unwrap());
    assert!(matches!(mint(s, users.id).await, Err(DbError::NotFound)));
    // A collection that went meanwhile is left for the API to answer as missing.
    let s = auth::create_session(
        &pool,
        id,
        common::changed_at(&pool, id).await,
        b"token2",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    let err = mint(s, Uuid::now_v7()).await.unwrap_err();
    let DbError::Sqlx(sqlx::Error::Database(e)) = err else {
        panic!("{err:?}")
    };
    assert_eq!(e.constraint(), Some("preview_tokens_collection_id_fkey"));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_preview_sweep_passes_over_a_token_a_mint_holds(pool: PgPool) {
    let id = account(&pool, "ada@example.com", "admin").await;
    let users = auth::ensure_users_collection(&pool).await.unwrap();
    let s = auth::create_session(
        &pool,
        id,
        common::changed_at(&pool, id).await,
        b"token",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    for prefix in ["a", "b"] {
        auth::create_preview_token(
            &pool,
            s,
            id,
            PreviewScope::Read,
            users.id,
            id,
            prefix,
            b"h",
            Duration::from_secs(300),
        )
        .await
        .unwrap();
    }
    sqlx::query("UPDATE preview_tokens SET expires_at = now() - interval '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    // A mint holding a row, as its delete of the session's expired ones does.
    let mut held = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM preview_tokens WHERE prefix = 'a' FOR UPDATE")
        .execute(&mut *held)
        .await
        .unwrap();
    let sweep = auth::delete_expired_preview_tokens(&pool);
    let gone = tokio::time::timeout(Duration::from_secs(5), sweep)
        .await
        .expect("the sweep waited on a held row")
        .unwrap();
    assert_eq!(gone, 1);
    held.rollback().await.unwrap();
}

/// A `share` row for `doc` of `collection`, minted by `user` (through `key` when set),
/// ending `expires` from now (an interval, so `-1 second` is already over).
async fn share_row(
    pool: &PgPool,
    user: Uuid,
    key: Option<Uuid>,
    doc: Uuid,
    collection: Uuid,
    prefix: &str,
    expires: &str,
) {
    let t = tachyon_db::DEFAULT_TENANT;
    share_row_in(pool, t, user, key, doc, collection, prefix, expires).await;
}

/// `share_row` in tenant `tenant`.
#[allow(clippy::too_many_arguments)]
async fn share_row_in(
    pool: &PgPool,
    tenant: Uuid,
    user: Uuid,
    key: Option<Uuid>,
    doc: Uuid,
    collection: Uuid,
    prefix: &str,
    expires: &str,
) {
    sqlx::query(
        "INSERT INTO preview_tokens
           (id, tenant_id, user_id, api_key_id, scope, collection_id, document_id, prefix,
            token_hash, expires_at)
         VALUES ($1, $2, $3, $4, 'share', $5, $6, $7, 'h', now() + $8::interval)",
    )
    .bind(Uuid::now_v7())
    .bind(tenant)
    .bind(user)
    .bind(key)
    .bind(collection)
    .bind(doc)
    .bind(prefix)
    .bind(expires)
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn share_rows_have_no_session_and_others_need_one(pool: PgPool) {
    let id = account(&pool, "ada@example.com", "admin").await;
    let users = auth::ensure_users_collection(&pool).await.unwrap();
    let s = auth::create_session(
        &pool,
        id,
        common::changed_at(&pool, id).await,
        b"token",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    let insert =
        |prefix: &'static str, scope: &'static str, session: Option<Uuid>, note: String| {
            let pool = pool.clone();
            async move {
                sqlx::query(
                    "INSERT INTO preview_tokens
                   (id, tenant_id, session_id, user_id, scope, collection_id, document_id,
                    prefix, token_hash, expires_at, note)
                 VALUES ($1, $2, $3, $4, $5, $6, $4, $7, 'h', now() + interval '1 hour', $8)",
                )
                .bind(Uuid::now_v7())
                .bind(tachyon_db::DEFAULT_TENANT)
                .bind(session)
                .bind(id)
                .bind(scope)
                .bind(users.id)
                .bind(prefix)
                .bind(note)
                .execute(&pool)
                .await
                .map(|_| ())
            }
        };
    let check = |r: Result<(), sqlx::Error>| match r {
        Err(sqlx::Error::Database(e)) => e.constraint().map(str::to_owned),
        r => panic!("expected a check violation, got {r:?}"),
    };
    assert_eq!(
        check(insert("a", "share", Some(s), String::new()).await).as_deref(),
        Some("preview_tokens_share_sessionless")
    );
    assert_eq!(
        check(insert("b", "read", None, String::new()).await).as_deref(),
        Some("preview_tokens_share_sessionless")
    );
    assert_eq!(
        check(insert("c", "share", None, "x".repeat(201)).await).as_deref(),
        Some("preview_tokens_note_check")
    );
    // The cap counts characters, not bytes.
    insert("d", "share", None, "é".repeat(200)).await.unwrap();
    assert_eq!(
        check(insert("e", "bogus", Some(s), String::new()).await).as_deref(),
        Some("preview_tokens_scope_check")
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_share_link_is_found_only_while_everything_behind_it_is_live(pool: PgPool) {
    let ada = account(&pool, "ada@example.com", "editor").await;
    let bob = account(&pool, "bob@example.com", "editor").await;
    // The shared document is Bob's user document, so it and Ada's can be deleted apart.
    let users = auth::ensure_users_collection(&pool).await.unwrap();
    let c = users.id;
    let scopes = vec!["posts:share".to_owned()];
    let key = |user: Uuid, prefix: &'static str| {
        let (pool, scopes) = (pool.clone(), scopes.clone());
        async move {
            auth::create_api_key(&pool, user, "site", prefix, b"k", &scopes, None)
                .await
                .unwrap()
                .id
        }
    };
    let found = |prefix: &'static str| {
        let pool = pool.clone();
        async move { auth::share_link_by_prefix(&pool, prefix).await.unwrap() }
    };
    let exec = |sql: &'static str| {
        let pool = pool.clone();
        async move { sqlx::query(sql).execute(&pool).await.unwrap() }
    };

    share_row(&pool, ada, None, bob, c, "live0001", "1 hour").await;
    let (token, hash, who) = found("live0001").await.unwrap();
    assert_eq!(token.scope, PreviewScope::Share);
    assert_eq!((token.collection_id, token.document_id), (c, bob));
    assert_eq!((token.api_key_id, token.key_scopes), (None, None));
    assert_eq!(hash, b"h");
    assert_eq!(who.user_id, ada);
    assert_eq!(who.role, "editor");

    let k = key(ada, "keyada01").await;
    share_row(&pool, ada, Some(k), bob, c, "keyed001", "1 hour").await;
    let (token, _, _) = found("keyed001").await.unwrap();
    assert_eq!(token.api_key_id, Some(k));
    assert_eq!(token.key_scopes, Some(scopes.clone()));

    // Each of these ends the link.
    share_row(&pool, ada, None, bob, c, "expired1", "-1 second").await;
    assert!(found("expired1").await.is_none());
    let k2 = key(ada, "keyada02").await;
    share_row(&pool, ada, Some(k2), bob, c, "revoked1", "1 hour").await;
    assert!(auth::revoke_api_key(&pool, ada, k2).await.unwrap());
    assert!(found("revoked1").await.is_none());
    let k3 = key(ada, "keyada03").await;
    share_row(&pool, ada, Some(k3), bob, c, "keyexp01", "1 hour").await;
    exec("UPDATE api_keys SET expires_at = now() - interval '1 second' WHERE prefix = 'keyada03'")
        .await;
    assert!(found("keyexp01").await.is_none());
    let kb = key(bob, "keybob01").await;
    share_row(&pool, ada, Some(kb), bob, c, "otherkey", "1 hour").await;
    assert!(found("otherkey").await.is_none());
    // A row naming a collection that isn't its document's: the lookup's join is all that
    // refuses it.
    let posts = serde_json::from_value(serde_json::json!({"slug": "posts", "fields": []}));
    let posts = tachyon_db::collections::create(&pool, &posts.unwrap())
        .await
        .unwrap();
    share_row(&pool, ada, None, bob, posts.id, "elsecoll", "1 hour").await;
    assert!(found("elsecoll").await.is_none());

    // Neither lookup finds the other's rows.
    let s = auth::create_session(
        &pool,
        ada,
        common::changed_at(&pool, ada).await,
        b"token",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    auth::create_preview_token(
        &pool,
        s,
        ada,
        PreviewScope::Read,
        c,
        bob,
        "read0001",
        b"h",
        Duration::from_secs(300),
    )
    .await
    .unwrap();
    assert!(found("read0001").await.is_none());
    assert!(
        auth::preview_token_by_prefix(&pool, "read0001", &limits())
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        auth::preview_token_by_prefix(&pool, "live0001", &limits())
            .await
            .unwrap()
            .is_none()
    );

    // The shared document gone, then the minter's.
    let trash = |id: Uuid, at: Option<&'static str>| {
        let pool = pool.clone();
        async move {
            sqlx::query("UPDATE documents SET deleted_at = $2::timestamptz WHERE id = $1")
                .bind(id)
                .bind(at)
                .execute(&pool)
                .await
                .unwrap();
        }
    };
    trash(bob, Some("now")).await;
    assert!(found("live0001").await.is_none());
    trash(bob, None).await;
    assert!(found("live0001").await.is_some());
    trash(ada, Some("now")).await;
    assert!(found("live0001").await.is_none());
}

/// Mints a share link of `doc` in the users collection as `user` with `role`, through
/// `via`, for `expires_in`.
async fn mint_share(
    pool: &PgPool,
    user: Uuid,
    role: &str,
    via: ShareVia,
    doc: Uuid,
    prefix: &str,
    expires_in: Duration,
) -> Minted {
    let users = auth::ensure_users_collection(pool).await.unwrap();
    auth::create_share_link(
        pool,
        &NewShare {
            user_id: user,
            role,
            via,
            collection_id: users.id,
            document_id: doc,
            prefix,
            token_hash: b"h",
            expires_in,
            note: Some("for the freelancer"),
        },
        &limits(),
    )
    .await
    .unwrap()
}

async fn share_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM preview_tokens WHERE scope = 'share'")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_share_mint_inserts_only_past_every_guard(pool: PgPool) {
    let ada = account(&pool, "ada@example.com", "editor").await;
    // The shared document is Bob's user document, so it can be trashed apart from Ada's.
    let bob = account(&pool, "bob@example.com", "editor").await;
    let c = auth::ensure_users_collection(&pool).await.unwrap().id;
    let s = auth::create_session(
        &pool,
        ada,
        common::changed_at(&pool, ada).await,
        b"token",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    let exec = |sql: &'static str| {
        let pool = pool.clone();
        async move { sqlx::query(sql).execute(&pool).await.unwrap() }
    };
    let quarter = Duration::from_secs(900);

    // Made: a sessionless share row with the note, ending expires_in from now.
    let Minted::Made { id, expires_at } = mint_share(
        &pool,
        ada,
        "editor",
        ShareVia::Session(s),
        bob,
        "made0001",
        quarter,
    )
    .await
    else {
        panic!("not made")
    };
    let row: (
        String,
        Option<Uuid>,
        Option<Uuid>,
        Option<String>,
        time::OffsetDateTime,
    ) = sqlx::query_as(
        "SELECT scope, session_id, api_key_id, note, expires_at FROM preview_tokens
             WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        (row.0.as_str(), row.1, row.2, row.3.as_deref()),
        ("share", None, None, Some("for the freelancer"))
    );
    assert_eq!(row.4, expires_at);
    // Against the database's clock, which set it: a host clock a second off moves the window.
    let now: time::OffsetDateTime = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&pool)
        .await
        .unwrap();
    let left = (expires_at - now).whole_seconds();
    assert!((890..=900).contains(&left), "{left}");
    let made = share_count(&pool).await;
    assert_eq!(made, 1);

    // A prefix already taken is the unique violation create_preview_token gives.
    let users = auth::ensure_users_collection(&pool).await.unwrap();
    let clash = auth::create_share_link(
        &pool,
        &NewShare {
            user_id: ada,
            role: "editor",
            via: ShareVia::Session(s),
            collection_id: users.id,
            document_id: bob,
            prefix: "made0001",
            token_hash: b"h",
            expires_in: quarter,
            note: None,
        },
        &limits(),
    )
    .await;
    assert!(
        matches!(clash, Err(DbError::UniqueViolation(_))),
        "{clash:?}"
    );

    // Stale: the role asked with isn't the account's now.
    assert!(matches!(
        mint_share(
            &pool,
            ada,
            "admin",
            ShareVia::Session(s),
            bob,
            "stale001",
            quarter
        )
        .await,
        Minted::Stale
    ));
    // Stale: someone else's session, or one that ended by age or idleness.
    let bs = auth::create_session(
        &pool,
        bob,
        common::changed_at(&pool, bob).await,
        b"bob",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    assert!(matches!(
        mint_share(
            &pool,
            ada,
            "editor",
            ShareVia::Session(bs),
            bob,
            "stale002",
            quarter
        )
        .await,
        Minted::Stale
    ));
    exec("UPDATE sessions SET last_seen_at = now() - interval '8 days' WHERE token_hash = 'token'")
        .await;
    assert!(matches!(
        mint_share(
            &pool,
            ada,
            "editor",
            ShareVia::Session(s),
            bob,
            "stale003",
            quarter
        )
        .await,
        Minted::Stale
    ));
    exec(
        "UPDATE sessions SET last_seen_at = now(), expires_at = now() - interval '1 second'
         WHERE token_hash = 'token'",
    )
    .await;
    assert!(matches!(
        mint_share(
            &pool,
            ada,
            "editor",
            ShareVia::Session(s),
            bob,
            "stale004",
            quarter
        )
        .await,
        Minted::Stale
    ));

    // Through a key: live, it mints, and no link outlasts it.
    let day = time::OffsetDateTime::now_utc() + time::Duration::days(1);
    let scopes = vec!["users:share".to_owned()];
    let k = auth::create_api_key(&pool, ada, "site", "keyada01", b"k", &scopes, Some(day))
        .await
        .unwrap()
        .id;
    let week = Duration::from_secs(7 * 86400);
    let Minted::Made { id, expires_at } = mint_share(
        &pool,
        ada,
        "editor",
        ShareVia::Key(k),
        bob,
        "keyed001",
        week,
    )
    .await
    else {
        panic!("not made through the key")
    };
    let key_ends: time::OffsetDateTime =
        sqlx::query_scalar("SELECT expires_at FROM api_keys WHERE id = $1")
            .bind(k)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(expires_at, key_ends);
    let via: Option<Uuid> =
        sqlx::query_scalar("SELECT api_key_id FROM preview_tokens WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(via, Some(k));
    let made = share_count(&pool).await;

    // Stale: someone else's key, or one expired or revoked.
    let kb = auth::create_api_key(&pool, bob, "site", "keybob01", b"k", &scopes, None)
        .await
        .unwrap()
        .id;
    assert!(matches!(
        mint_share(
            &pool,
            ada,
            "editor",
            ShareVia::Key(kb),
            bob,
            "stale005",
            quarter
        )
        .await,
        Minted::Stale
    ));
    exec("UPDATE api_keys SET expires_at = now() - interval '1 second' WHERE prefix = 'keyada01'")
        .await;
    assert!(matches!(
        mint_share(
            &pool,
            ada,
            "editor",
            ShareVia::Key(k),
            bob,
            "stale006",
            quarter
        )
        .await,
        Minted::Stale
    ));
    let k2 = auth::create_api_key(&pool, ada, "site", "keyada02", b"k", &scopes, None)
        .await
        .unwrap()
        .id;
    assert!(auth::revoke_api_key(&pool, ada, k2).await.unwrap());
    assert!(matches!(
        mint_share(
            &pool,
            ada,
            "editor",
            ShareVia::Key(k2),
            bob,
            "stale007",
            quarter
        )
        .await,
        Minted::Stale
    ));
    assert_eq!(share_count(&pool).await, made, "nothing stale was stored");

    // Gone: the document is trashed, or was never stored.
    let k3 = auth::create_api_key(&pool, ada, "site", "keyada03", b"k", &scopes, None)
        .await
        .unwrap()
        .id;
    let key = ShareVia::Key(k3);
    sqlx::query("UPDATE documents SET deleted_at = now() WHERE id = $1")
        .bind(bob)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        mint_share(&pool, ada, "editor", key, bob, "gone0001", quarter).await,
        Minted::Gone
    ));
    sqlx::query("UPDATE documents SET deleted_at = NULL WHERE id = $1")
        .bind(bob)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        mint_share(
            &pool,
            ada,
            "editor",
            key,
            Uuid::now_v7(),
            "gone0002",
            quarter
        )
        .await,
        Minted::Gone
    ));
    assert_eq!(share_count(&pool).await, made, "nothing gone was stored");

    // Full: MAX_SHARES live links; expired ones and other users' don't count.
    sqlx::query("DELETE FROM preview_tokens")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO preview_tokens
           (id, tenant_id, user_id, scope, collection_id, document_id, prefix, token_hash,
            expires_at)
         SELECT gen_random_uuid(), $1, $2, 'share', $3, $4, 'cap' || n, 'h',
                now() + CASE WHEN n < $5 THEN interval '1 hour' ELSE interval '-1 second' END
         FROM generate_series(0, $5 + 4) n",
    )
    .bind(tachyon_db::DEFAULT_TENANT)
    .bind(ada)
    .bind(c)
    .bind(bob)
    .bind(auth::MAX_SHARES)
    .execute(&pool)
    .await
    .unwrap();
    share_row(&pool, bob, None, bob, c, "bobs0001", "1 hour").await;
    assert!(matches!(
        mint_share(&pool, ada, "editor", key, bob, "full0001", quarter).await,
        Minted::Full
    ));
    exec(
        "UPDATE preview_tokens SET expires_at = now() - interval '1 second' WHERE prefix = 'cap0'",
    )
    .await;
    assert!(matches!(
        mint_share(&pool, ada, "editor", key, bob, "full0002", quarter).await,
        Minted::Made { .. }
    ));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_share_mint_waits_for_a_role_change_and_then_refuses(pool: PgPool) {
    let ada = account(&pool, "ada@example.com", "editor").await;
    let s = auth::create_session(
        &pool,
        ada,
        common::changed_at(&pool, ada).await,
        b"token",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    // The demotion is under way, uncommitted, when the mint starts.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE accounts SET role = 'author' WHERE user_id = $1")
        .bind(ada)
        .execute(&mut *tx)
        .await
        .unwrap();
    let mint = tokio::spawn({
        let pool = pool.clone();
        async move {
            let q = Duration::from_secs(900);
            mint_share(
                &pool,
                ada,
                "editor",
                ShareVia::Session(s),
                ada,
                "race0001",
                q,
            )
            .await
        }
    });
    // Only a real hang runs out this long.
    tokio::time::timeout(Duration::from_secs(60), async {
        while sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
            == 0
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the mint never waited on the role change");
    tx.commit().await.unwrap();
    assert!(matches!(mint.await.unwrap(), Minted::Stale));
    assert_eq!(share_count(&pool).await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_session_sweep_finds_ended_sessions_by_index(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query("SET enable_seqscan = off")
        .execute(&mut *conn)
        .await
        .unwrap();
    let plan: Vec<String> = sqlx::query_scalar(
        "EXPLAIN SELECT id FROM sessions
         WHERE expires_at <= now() OR last_seen_at <= now() - interval '7 days'",
    )
    .fetch_all(&mut *conn)
    .await
    .unwrap();
    let plan = plan.join("\n");
    for index in ["sessions_expires", "sessions_last_seen"] {
        assert!(plan.contains(index), "{plan}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn revoking_other_sessions_keeps_the_current_one(pool: PgPool) {
    let id = account(&pool, "a@b.co", "author").await;
    let keep = auth::create_session(
        &pool,
        id,
        common::changed_at(&pool, id).await,
        b"keep",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    auth::create_session(
        &pool,
        id,
        common::changed_at(&pool, id).await,
        b"other",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    auth::revoke_other_sessions(&pool, id, Some(keep))
        .await
        .unwrap();
    assert!(
        auth::session_by_hash(&pool, b"keep", &limits())
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        auth::session_by_hash(&pool, b"other", &limits())
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        auth::list_sessions(&pool, id, &limits())
            .await
            .unwrap()
            .len(),
        1
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_last_admin_cant_be_demoted_or_removed(pool: PgPool) {
    let first = account(&pool, "a@b.co", "admin").await;
    assert!(matches!(
        auth::set_role(&mut pool.acquire().await.unwrap(), first, "editor").await,
        Err(DbError::Refused(_))
    ));
    let users = auth::ensure_users_collection(&pool).await.unwrap();
    assert!(matches!(
        tachyon_db::documents::delete(&pool, users.id, first).await,
        Err(DbError::Refused(_))
    ));
    let second = account(&pool, "c@d.co", "admin").await;
    auth::set_role(&mut pool.acquire().await.unwrap(), first, "editor")
        .await
        .unwrap();
    assert_eq!(auth::count_admins(&pool).await.unwrap(), 1);
    assert!(matches!(
        auth::set_role(&mut pool.acquire().await.unwrap(), second, "viewer").await,
        Err(DbError::Refused(_))
    ));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn roles_in_use_and_builtin_roles_cant_be_deleted(pool: PgPool) {
    let abilities = Abilities {
        content: Content::Read,
        schemas: false,
        users: false,
    };
    auth::role_create(&pool, "reviewer", "Reviewer", &abilities)
        .await
        .unwrap();
    assert!(
        auth::roles_list(&pool)
            .await
            .unwrap()
            .iter()
            .any(|r| r.slug == "reviewer")
    );
    assert!(matches!(
        auth::role_update(&pool, "admin", "Boss", &abilities, &abilities).await,
        Err(DbError::Refused(_))
    ));
    // An update never adds a role that isn't there.
    assert!(matches!(
        auth::role_update(&pool, "ghost", "Ghost", &abilities, &abilities).await,
        Err(DbError::NotFound)
    ));
    assert!(
        auth::role_abilities(&pool, "ghost")
            .await
            .unwrap()
            .is_none()
    );
    // A change judged against abilities the role no longer has is stale.
    let other = Abilities {
        content: Content::All,
        ..abilities.clone()
    };
    for stale in [
        auth::role_update(&pool, "reviewer", "Reviewer", &other, &other).await,
        auth::role_delete(&pool, "reviewer", &other).await,
    ] {
        assert!(matches!(stale, Err(DbError::Stale { .. })), "{stale:?}");
    }
    assert_eq!(
        auth::role_abilities(&pool, "reviewer").await.unwrap(),
        Some(abilities.clone())
    );
    assert!(matches!(
        auth::role_delete(&pool, "editor", &abilities).await,
        Err(DbError::Refused(_))
    ));
    let id = account(&pool, "a@b.co", "reviewer").await;
    assert!(matches!(
        auth::role_delete(&pool, "reviewer", &abilities).await,
        Err(DbError::Refused(_))
    ));
    auth::set_role(&mut pool.acquire().await.unwrap(), id, "viewer")
        .await
        .unwrap();
    auth::role_delete(&pool, "reviewer", &abilities)
        .await
        .unwrap();
    assert!(matches!(
        auth::role_delete(&pool, "reviewer", &abilities).await,
        Err(DbError::NotFound)
    ));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn api_keys_resolve_until_revoked_or_expired(pool: PgPool) {
    let id = account(&pool, "a@b.co", "editor").await;
    let scopes = vec!["posts:read".to_owned()];
    let key = auth::create_api_key(&pool, id, "site", "abcd1234", b"secret", &scopes, None)
        .await
        .unwrap();
    let (found, who) = auth::api_key_by_prefix(&pool, "abcd1234")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(found.id, key.id);
    assert_eq!(found.secret_hash, b"secret");
    assert_eq!(found.scopes, scopes);
    assert_eq!(who.user_id, id);
    auth::touch_api_key(&pool, key.id).await.unwrap();
    assert!(
        auth::list_api_keys(&pool, id).await.unwrap()[0]
            .last_used_at
            .is_some()
    );
    assert!(auth::revoke_api_key(&pool, id, key.id).await.unwrap());
    assert!(
        auth::api_key_by_prefix(&pool, "abcd1234")
            .await
            .unwrap()
            .is_none()
    );

    let past = time::OffsetDateTime::now_utc() - time::Duration::hours(1);
    auth::create_api_key(&pool, id, "old", "efgh5678", b"s", &scopes, Some(past))
        .await
        .unwrap();
    assert!(
        auth::api_key_by_prefix(&pool, "efgh5678")
            .await
            .unwrap()
            .is_none()
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_reused_key_prefix_is_a_unique_violation(pool: PgPool) {
    let id = account(&pool, "a@b.co", "editor").await;
    let scopes = vec!["posts:read".to_owned()];
    auth::create_api_key(&pool, id, "one", "samepfx1", b"a", &scopes, None)
        .await
        .unwrap();
    assert!(matches!(
        auth::create_api_key(&pool, id, "two", "samepfx1", b"b", &scopes, None).await,
        Err(DbError::UniqueViolation(_))
    ));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn rules_and_the_roles_they_name_stay_in_step(pool: PgPool) {
    let abilities = Abilities {
        content: Content::Read,
        schemas: false,
        users: false,
    };
    auth::role_create(&pool, "reviewer", "Reviewer", &abilities)
        .await
        .unwrap();
    let schema = |slug: &str, role: &str| {
        serde_json::from_value::<tachyon_core::CollectionSchema>(serde_json::json!({
            "slug": slug, "fields": [{"name": "title", "type": "text", "access": {"update": {"role": role}}}]
        }))
        .unwrap()
    };
    let refused = |r: Result<(), DbError>| match r {
        Err(DbError::Refused(why)) => why,
        other => panic!("{other:?}"),
    };

    // Saves recheck the roles inside their own transaction.
    let why = refused(
        tachyon_db::collections::create(&pool, &schema("posts", "ghost"))
            .await
            .map(drop),
    );
    assert_eq!(
        why,
        "access rules name the role `ghost`, which doesn't exist"
    );
    tachyon_db::collections::create(&pool, &schema("posts", "reviewer"))
        .await
        .unwrap();
    let change = tachyon_db::schema_change::apply(
        &pool,
        "posts",
        &schema("posts", "ghost"),
        &Default::default(),
        false,
        None,
    )
    .await;
    // The change rechecks every rule under the lock, roles included.
    assert!(
        matches!(&change, Err(tachyon_db::schema_change::ChangeError::Invalid(e))
            if e.to_string() == "field `title`: access.update: there's no role `ghost`"),
        "{change:?}"
    );

    // And a role a rule names can't go.
    assert_eq!(
        refused(auth::role_delete(&pool, "reviewer", &abilities).await),
        "access rules in posts name the role `reviewer`; change them first"
    );
    tachyon_db::schema_change::apply(
        &pool,
        "posts",
        &schema("posts", "editor"),
        &Default::default(),
        false,
        None,
    )
    .await
    .unwrap();
    auth::role_delete(&pool, "reviewer", &abilities)
        .await
        .unwrap();
}

/// Every preview token's prefix, in order.
async fn prefixes(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar("SELECT prefix FROM preview_tokens ORDER BY prefix")
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn token_id(pool: &PgPool, prefix: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM preview_tokens WHERE prefix = $1")
        .bind(prefix)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A `read` and a `populate` token of `doc` of `collection`, minted in session `s` of
/// `user`, prefixed `{tag}r` and `{tag}p`.
async fn session_rows(pool: &PgPool, s: Uuid, user: Uuid, collection: Uuid, doc: Uuid, tag: &str) {
    for (scope, end) in [(PreviewScope::Read, "r"), (PreviewScope::Populate, "p")] {
        let prefix = format!("{tag}{end}");
        let ttl = Duration::from_secs(300);
        auth::create_preview_token(pool, s, user, scope, collection, doc, &prefix, b"h", ttl)
            .await
            .unwrap();
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_role_change_deletes_the_users_share_links(pool: PgPool) {
    let ada = account(&pool, "ada@example.com", "editor").await;
    let bob = account(&pool, "bob@example.com", "editor").await;
    let c = auth::ensure_users_collection(&pool).await.unwrap().id;
    let s = auth::create_session(
        &pool,
        ada,
        common::changed_at(&pool, ada).await,
        b"token",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    session_rows(&pool, s, ada, c, bob, "ada").await;
    share_row(&pool, ada, None, bob, c, "adashare", "1 hour").await;
    share_row(&pool, bob, None, bob, c, "bobshare", "1 hour").await;
    let set_role = |role: &'static str| {
        let pool = pool.clone();
        async move {
            let mut tx = pool.begin().await.unwrap();
            auth::set_role(&mut tx, ada, role).await.unwrap();
            tx.commit().await.unwrap();
        }
    };

    set_role("admin").await;
    assert_eq!(prefixes(&pool).await, ["adap", "adar", "bobshare"]);
    // The same role again changes nothing, so nothing goes.
    share_row(&pool, ada, None, bob, c, "adashar2", "1 hour").await;
    set_role("admin").await;
    assert_eq!(
        prefixes(&pool).await,
        ["adap", "adar", "adashar2", "bobshare"]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_email_change_deletes_the_users_share_links(pool: PgPool) {
    let ada = account(&pool, "ada@example.com", "editor").await;
    let bob = account(&pool, "bob@example.com", "editor").await;
    let c = auth::ensure_users_collection(&pool).await.unwrap().id;
    let s = auth::create_session(
        &pool,
        ada,
        common::changed_at(&pool, ada).await,
        b"token",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    session_rows(&pool, s, ada, c, bob, "ada").await;
    share_row(&pool, ada, None, bob, c, "adashare", "1 hour").await;
    share_row(&pool, bob, None, bob, c, "bobshare", "1 hour").await;
    let mut tx = pool.begin().await.unwrap();
    auth::set_email(&mut tx, ada, "ada@example.org")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(prefixes(&pool).await, ["adap", "adar", "bobshare"]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn revoking_or_rotating_a_key_deletes_its_share_links(pool: PgPool) {
    let ada = account(&pool, "ada@example.com", "editor").await;
    let c = auth::ensure_users_collection(&pool).await.unwrap().id;
    let s = auth::create_session(
        &pool,
        ada,
        common::changed_at(&pool, ada).await,
        b"token",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    let scopes = vec!["users:share".to_owned()];
    let mut keys = Vec::new();
    for prefix in ["keyone01", "keytwo01", "keythr01"] {
        let k = auth::create_api_key(&pool, ada, "site", prefix, b"k", &scopes, None)
            .await
            .unwrap();
        keys.push(k.id);
    }
    session_rows(&pool, s, ada, c, ada, "ada").await;
    share_row(&pool, ada, None, ada, c, "session1", "1 hour").await;
    share_row(&pool, ada, Some(keys[0]), ada, c, "viaone01", "1 hour").await;
    share_row(&pool, ada, Some(keys[1]), ada, c, "viatwo01", "1 hour").await;
    share_row(&pool, ada, Some(keys[2]), ada, c, "viathr01", "1 hour").await;

    // Each takes its own key's links, never another key's.
    assert!(auth::revoke_api_key(&pool, ada, keys[0]).await.unwrap());
    assert_eq!(
        prefixes(&pool).await,
        ["adap", "adar", "session1", "viathr01", "viatwo01"]
    );
    auth::rotate_api_key(&pool, ada, keys[1], "keyfou01", b"k")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        prefixes(&pool).await,
        ["adap", "adar", "session1", "viathr01"]
    );
}

/// A mint of `user`'s, in flight: their account row (and `key`'s) share-locked and a
/// share link of `doc` inserted, uncommitted.
async fn mint_in_flight(
    pool: &PgPool,
    user: Uuid,
    key: Option<Uuid>,
    doc: Uuid,
    collection: Uuid,
    prefix: &str,
) -> sqlx::Transaction<'static, sqlx::Postgres> {
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM accounts WHERE user_id = $1 FOR SHARE")
        .bind(user)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("SELECT 1 FROM api_keys WHERE id = $1 FOR SHARE")
        .bind(key)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO preview_tokens
           (id, tenant_id, user_id, api_key_id, scope, collection_id, document_id, prefix,
            token_hash, expires_at)
         VALUES ($1, $2, $3, $4, 'share', $5, $6, $7, 'h', now() + interval '1 hour')",
    )
    .bind(Uuid::now_v7())
    .bind(tachyon_db::DEFAULT_TENANT)
    .bind(user)
    .bind(key)
    .bind(collection)
    .bind(doc)
    .bind(prefix)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx
}

/// Returns once some statement waits on a lock.
async fn a_lock_is_waited_on(pool: &PgPool) {
    // Only a real hang runs out this long.
    tokio::time::timeout(Duration::from_secs(60), async {
        while sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await
        .unwrap()
            == 0
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("nothing waited on the mint");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn what_waits_on_a_share_mint_then_deletes_its_link(pool: PgPool) {
    let ada = account(&pool, "ada@example.com", "editor").await;
    let c = auth::ensure_users_collection(&pool).await.unwrap().id;
    let scopes = vec!["users:share".to_owned()];
    let mut keys = Vec::new();
    for prefix in ["keyone01", "keytwo01"] {
        let k = auth::create_api_key(&pool, ada, "site", prefix, b"k", &scopes, None)
            .await
            .unwrap();
        keys.push(k.id);
    }

    let mint = mint_in_flight(&pool, ada, None, ada, c, "racerole").await;
    let change = tokio::spawn({
        let pool = pool.clone();
        async move {
            let mut tx = pool.begin().await.unwrap();
            auth::set_role(&mut tx, ada, "author").await.unwrap();
            tx.commit().await.unwrap();
        }
    });
    a_lock_is_waited_on(&pool).await;
    mint.commit().await.unwrap();
    change.await.unwrap();
    assert!(prefixes(&pool).await.is_empty(), "the role change");

    let mint = mint_in_flight(&pool, ada, Some(keys[0]), ada, c, "racerevk").await;
    let revoke = tokio::spawn({
        let pool = pool.clone();
        let k = keys[0];
        async move { auth::revoke_api_key(&pool, ada, k).await.unwrap() }
    });
    a_lock_is_waited_on(&pool).await;
    mint.commit().await.unwrap();
    assert!(revoke.await.unwrap());
    assert!(prefixes(&pool).await.is_empty(), "the revoke");

    let mint = mint_in_flight(&pool, ada, Some(keys[1]), ada, c, "racerota").await;
    let rotate = tokio::spawn({
        let pool = pool.clone();
        let k = keys[1];
        async move { auth::rotate_api_key(&pool, ada, k, "keythr01", b"k").await }
    });
    a_lock_is_waited_on(&pool).await;
    mint.commit().await.unwrap();
    assert!(rotate.await.unwrap().unwrap().is_some());
    assert!(prefixes(&pool).await.is_empty(), "the rotation");

    let mint = mint_in_flight(&pool, ada, None, ada, c, "raceemai").await;
    let change = tokio::spawn({
        let pool = pool.clone();
        async move {
            let mut tx = pool.begin().await.unwrap();
            auth::set_email(&mut tx, ada, "ada@example.net")
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
    });
    a_lock_is_waited_on(&pool).await;
    mint.commit().await.unwrap();
    change.await.unwrap();
    assert!(prefixes(&pool).await.is_empty(), "the email change");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn revoking_shares_matches_the_document_and_the_scope(pool: PgPool) {
    let ada = account(&pool, "ada@example.com", "editor").await;
    let bob = account(&pool, "bob@example.com", "editor").await;
    let c = auth::ensure_users_collection(&pool).await.unwrap().id;
    let s = auth::create_session(
        &pool,
        ada,
        common::changed_at(&pool, ada).await,
        b"token",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    session_rows(&pool, s, ada, c, bob, "ada").await;
    share_row(&pool, ada, None, bob, c, "adashare", "1 hour").await;
    share_row(&pool, bob, None, bob, c, "bobshare", "1 hour").await;
    share_row(&pool, ada, None, ada, c, "elsewher", "1 hour").await;
    let all = ["adap", "adar", "adashare", "bobshare", "elsewher"];
    let of = |minted_by| Shares::Of {
        collection_id: c,
        document_id: bob,
        minted_by,
    };

    // Another document's link, an editor's own tokens, another minter's link: none.
    for (prefix, by) in [
        ("elsewher", None),
        ("adar", None),
        ("adap", None),
        ("adashare", Some(bob)),
    ] {
        let id = token_id(&pool, prefix).await;
        assert!(
            !auth::revoke_share(&pool, id, &of(by)).await.unwrap(),
            "{prefix}"
        );
    }
    assert_eq!(prefixes(&pool).await, all);
    let id = token_id(&pool, "adashare").await;
    assert!(auth::revoke_share(&pool, id, &of(Some(ada))).await.unwrap());
    assert!(
        !auth::revoke_share(&pool, id, &of(None)).await.unwrap(),
        "gone"
    );

    share_row(&pool, ada, None, bob, c, "adashare", "1 hour").await;
    assert_eq!(auth::revoke_shares(&pool, &of(Some(ada))).await.unwrap(), 1);
    assert_eq!(
        prefixes(&pool).await,
        ["adap", "adar", "bobshare", "elsewher"]
    );
    share_row(&pool, ada, None, bob, c, "adashare", "1 hour").await;
    assert_eq!(auth::revoke_shares(&pool, &of(None)).await.unwrap(), 2);
    assert_eq!(prefixes(&pool).await, ["adap", "adar", "elsewher"]);
}

/// The prefixes of a page of share links, in its order, and the total.
async fn listed(pool: &PgPool, of: &Shares<'_>, limit: i64, offset: i64) -> (Vec<String>, i64) {
    let (page, total) = auth::list_shares(pool, of, limit, offset).await.unwrap();
    (page.into_iter().map(|s| s.prefix).collect(), total)
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_list_holds_only_live_links_newest_first(pool: PgPool) {
    let ada = account(&pool, "ada@example.com", "editor").await;
    let bob = account(&pool, "bob@example.com", "editor").await;
    let c = auth::ensure_users_collection(&pool).await.unwrap().id;
    // X is Bob's user document, Y Ada's.
    let (x, y) = (bob, ada);
    let scopes = vec!["users:share".to_owned()];
    let k = auth::create_api_key(&pool, ada, "site", "keyada01", b"k", &scopes, None)
        .await
        .unwrap()
        .id;
    for prefix in ["a1", "a2", "a4", "a5"] {
        share_row(&pool, ada, None, x, c, prefix, "1 hour").await;
    }
    share_row(&pool, ada, Some(k), x, c, "a3", "1 hour").await;
    share_row(&pool, ada, None, y, c, "a6", "1 hour").await;
    share_row(&pool, ada, None, x, c, "aold", "-1 hour").await;
    share_row(&pool, bob, None, x, c, "b1", "1 hour").await;
    let s = auth::create_session(
        &pool,
        ada,
        common::changed_at(&pool, ada).await,
        b"token",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    session_rows(&pool, s, ada, c, x, "ada").await;
    // Minutes ago, so the newest-first order is known.
    for (prefix, ago) in [
        ("b1", 6),
        ("a1", 5),
        ("a2", 4),
        ("a3", 3),
        ("a4", 2),
        ("a5", 1),
    ] {
        sqlx::query(
            "UPDATE preview_tokens SET created_at = now() - make_interval(mins => $2)
             WHERE prefix = $1",
        )
        .bind(prefix)
        .bind(ago)
        .execute(&pool)
        .await
        .unwrap();
    }
    let on_x = |minted_by| Shares::Of {
        collection_id: c,
        document_id: x,
        minted_by,
    };

    assert_eq!(
        listed(&pool, &on_x(None), 50, 0).await,
        (
            vec!["a5", "a4", "a3", "a2", "a1", "b1"]
                .into_iter()
                .map(String::from)
                .collect(),
            6
        )
    );
    assert_eq!(listed(&pool, &on_x(Some(ada)), 50, 0).await.1, 5);

    let by_ada = Shares::By {
        user_id: ada,
        collections: None,
    };
    let (page, total) = auth::list_shares(&pool, &by_ada, 50, 0).await.unwrap();
    assert_eq!(total, 6);
    assert_eq!(page.len(), 6);
    for share in &page {
        assert_eq!(share.collection, "users", "{}", share.prefix);
        assert_eq!(share.user_id, ada);
        let doc = if share.prefix == "a6" { y } else { x };
        assert_eq!(share.document_id, doc, "{}", share.prefix);
        assert_eq!(share.via_key, share.prefix == "a3", "{}", share.prefix);
        assert_eq!(share.note, None);
        assert!(share.expires_at > share.created_at);
    }
    let posts = ["posts".to_owned()];
    let by_ada_posts = Shares::By {
        user_id: ada,
        collections: Some(&posts),
    };
    assert_eq!(listed(&pool, &by_ada_posts, 50, 0).await, (vec![], 0));

    // One shared created_at: only the id breaks the tie, so pages neither repeat nor skip.
    sqlx::query(
        "UPDATE preview_tokens SET created_at = '2026-12-01T00:00:00Z'
         WHERE prefix IN ('a1', 'a2', 'a3', 'a4', 'a5', 'b1')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let mut seen = Vec::new();
    for offset in [0, 2, 4] {
        let (page, total) = listed(&pool, &on_x(None), 2, offset).await;
        assert_eq!((page.len(), total), (2, 6), "offset {offset}");
        seen.extend(page);
    }
    let by_id: Vec<String> = sqlx::query_scalar(
        "SELECT prefix FROM preview_tokens
         WHERE prefix IN ('a1', 'a2', 'a3', 'a4', 'a5', 'b1') ORDER BY id DESC",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(seen, by_id);

    assert_eq!(listed(&pool, &on_x(None), 2, 100).await, (vec![], 6));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn one_users_links_are_revoked_only_where_asked(pool: PgPool) {
    let ada = account(&pool, "ada@example.com", "editor").await;
    let bob = account(&pool, "bob@example.com", "editor").await;
    let c = auth::ensure_users_collection(&pool).await.unwrap().id;
    let (x, y) = (bob, ada);
    share_row(&pool, ada, None, x, c, "adax", "1 hour").await;
    share_row(&pool, ada, None, y, c, "aday", "1 hour").await;
    share_row(&pool, bob, None, x, c, "bobx", "1 hour").await;
    let s = auth::create_session(
        &pool,
        ada,
        common::changed_at(&pool, ada).await,
        b"token",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    session_rows(&pool, s, ada, c, x, "ada").await;
    let all = ["adap", "adar", "adax", "aday", "bobx"];
    let (posts, users) = (["posts".to_owned()], ["users".to_owned()]);
    let by = |collections| Shares::By {
        user_id: ada,
        collections,
    };

    // Another user's link, Ada's own session token, a collection not asked for: none.
    for (prefix, of) in [
        ("bobx", by(None)),
        ("adar", by(None)),
        ("adax", by(Some(&posts[..]))),
    ] {
        let id = token_id(&pool, prefix).await;
        assert!(
            !auth::revoke_share(&pool, id, &of).await.unwrap(),
            "{prefix}"
        );
    }
    assert_eq!(prefixes(&pool).await, all);
    let id = token_id(&pool, "adax").await;
    assert!(
        auth::revoke_share(&pool, id, &by(Some(&users)))
            .await
            .unwrap()
    );

    assert_eq!(auth::revoke_shares(&pool, &by(None)).await.unwrap(), 1);
    assert_eq!(prefixes(&pool).await, ["adap", "adar", "bobx"]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn another_tenants_links_are_out_of_reach(pool: PgPool) {
    let ada = account(&pool, "ada@example.com", "editor").await;
    let bob = account(&pool, "bob@example.com", "editor").await;
    let c = auth::ensure_users_collection(&pool).await.unwrap().id;
    let x = bob;
    let other = Uuid::from_u128(2);
    sqlx::query("INSERT INTO tenants (id, name) VALUES ($1, 'other')")
        .bind(other)
        .execute(&pool)
        .await
        .unwrap();
    share_row_in(&pool, other, ada, None, x, c, "tenant2x", "1 hour").await;
    share_row(&pool, ada, None, x, c, "adax", "1 hour").await;
    let on_x = Shares::Of {
        collection_id: c,
        document_id: x,
        minted_by: None,
    };
    let by_ada = Shares::By {
        user_id: ada,
        collections: None,
    };

    for of in [&on_x, &by_ada] {
        assert_eq!(listed(&pool, of, 50, 0).await, (vec!["adax".to_owned()], 1));
    }
    let id = token_id(&pool, "tenant2x").await;
    for of in [&on_x, &by_ada] {
        assert!(!auth::revoke_share(&pool, id, of).await.unwrap());
    }
    assert_eq!(auth::revoke_shares(&pool, &on_x).await.unwrap(), 1);
    share_row(&pool, ada, None, x, c, "adax", "1 hour").await;
    assert_eq!(auth::revoke_shares(&pool, &by_ada).await.unwrap(), 1);
    assert_eq!(prefixes(&pool).await, ["tenant2x"]);
}

/// A collection's delete locks its row, then its documents. A share mint takes the row
/// first too, before the document, so the two can't each hold what the other waits for.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_share_mint_waits_for_a_collection_being_deleted_before_its_document(pool: PgPool) {
    let ada = account(&pool, "ada@example.com", "editor").await;
    let s = auth::create_session(
        &pool,
        ada,
        common::changed_at(&pool, ada).await,
        b"token",
        &limits(),
        None,
        None,
    )
    .await
    .unwrap();
    let schema =
        serde_json::from_value(serde_json::json!({"slug": "posts", "fields": []})).unwrap();
    let posts = tachyon_db::collections::create(&pool, &schema)
        .await
        .unwrap();
    let doc = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO documents (id, tenant_id, collection_id, status, published)
         VALUES ($1, '00000000-0000-0000-0000-000000000001', $2, 'published', '{}')",
    )
    .bind(doc)
    .bind(posts.id)
    .execute(&pool)
    .await
    .unwrap();
    let mut delete = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM collections WHERE id = $1 FOR UPDATE")
        .bind(posts.id)
        .execute(&mut *delete)
        .await
        .unwrap();
    let minting = tokio::spawn({
        let pool = pool.clone();
        async move {
            auth::create_share_link(
                &pool,
                &NewShare {
                    user_id: ada,
                    role: "editor",
                    via: ShareVia::Session(s),
                    collection_id: posts.id,
                    document_id: doc,
                    prefix: "wait0001",
                    token_hash: b"h",
                    expires_in: Duration::from_secs(900),
                    note: None,
                },
                &limits(),
            )
            .await
        }
    });
    let mut seen = false;
    for _ in 0..200 {
        let blocked: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid
             WHERE NOT l.granted AND l.locktype IN ('transactionid', 'tuple')
               AND a.datname = current_database()",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if blocked > 0 {
            seen = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(seen, "the mint never waited for the collection");
    // The delete goes on to its documents: the mint holds none while it waits.
    let mut other = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM documents WHERE id = $1 FOR UPDATE NOWAIT")
        .bind(doc)
        .execute(&mut *other)
        .await
        .expect("the mint holds the document while it waits for its collection");
    other.rollback().await.unwrap();
    sqlx::query("DELETE FROM collections WHERE id = $1")
        .bind(posts.id)
        .execute(&mut *delete)
        .await
        .unwrap();
    delete.commit().await.unwrap();
    assert!(matches!(minting.await.unwrap(), Ok(Minted::Gone)));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn emails_and_roles_never_returns_a_tombstone(pool: PgPool) {
    account(&pool, "admin@example.com", "admin").await;
    let live = account(&pool, "live@example.com", "author").await;
    let gone = account(&pool, "gone@example.com", "author").await;
    let users = auth::ensure_users_collection(&pool).await.unwrap();
    tachyon_db::documents::delete(&pool, users.id, gone)
        .await
        .unwrap();
    let rows = auth::emails_and_roles(&pool, &[live, gone]).await.unwrap();
    assert_eq!(
        rows,
        [(live, "live@example.com".to_owned(), "author".to_owned())]
    );
    assert!(
        rows.iter()
            .all(|(_, email, _)| !email.starts_with("deleted:"))
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_guard_refused_user_delete_leaves_the_login_as_it_was(pool: PgPool) {
    account(&pool, "admin@example.com", "admin").await;
    let ann = account(&pool, "ann@example.com", "author").await;
    let users = auth::ensure_users_collection(&pool).await.unwrap();
    let schema: tachyon_core::CollectionSchema = serde_json::from_value(
        serde_json::json!({"slug": "users", "fields": [{"name": "name", "type": "text"}]}),
    )
    .unwrap();
    let params = tachyon_core::query::parse_query("where[name][equals]=Nobody").unwrap();
    let guard = tachyon_core::query::parse_filter(&schema.fields, &params["where"]).unwrap();
    let login = async || -> (String, String) {
        sqlx::query_as("SELECT email, password_hash FROM accounts WHERE user_id = $1")
            .bind(ann)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let before = login().await;
    let refused = tachyon_db::documents::delete_as(
        &pool,
        users.id,
        ann,
        None,
        Some(&guard),
        tachyon_db::DocCopy::Published,
    )
    .await;
    assert!(matches!(refused, Err(DbError::Forbidden)), "{refused:?}");
    assert_eq!(login().await, before);
    assert_eq!(before.0, "ann@example.com");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn old_deletes_are_wiped_once_by_the_migration_and_the_repair(pool: PgPool) {
    let ann = account(&pool, "ann@example.com", "editor").await;
    let bob = account(&pool, "bob@example.com", "editor").await;
    // An older server's delete trashes the user and leaves the login alone.
    let old_delete = |id: Uuid| {
        sqlx::query("UPDATE documents SET deleted_at = now() WHERE id = $1")
            .bind(id)
            .execute(&pool)
    };
    let login = async |id: Uuid| -> (String, String) {
        sqlx::query_as("SELECT email, password_hash FROM accounts WHERE user_id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let tombstone = |id: Uuid| (format!("deleted:{id}"), auth::DELETED_HASH.to_owned());

    old_delete(ann).await.unwrap();
    sqlx::raw_sql(include_str!(
        "../migrations/20261223000000_deleted_logins.sql"
    ))
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(login(ann).await, tombstone(ann));
    assert_eq!(
        login(bob).await,
        ("bob@example.com".to_owned(), "hash".to_owned())
    );

    old_delete(bob).await.unwrap();
    assert_eq!(auth::wipe_deleted_logins(&pool).await.unwrap(), 1);
    assert_eq!(auth::wipe_deleted_logins(&pool).await.unwrap(), 0);
    assert_eq!(login(ann).await, tombstone(ann));
    assert_eq!(login(bob).await, tombstone(bob));

    // A real address can start the way a tombstone does.
    assert!(tachyon_core::validate::is_email("deleted:ann@example.com"));
    let cat = account(&pool, "deleted:ann@example.com", "editor").await;
    old_delete(cat).await.unwrap();
    assert_eq!(auth::wipe_deleted_logins(&pool).await.unwrap(), 1);
    assert_eq!(login(cat).await, tombstone(cat));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_password_on_a_wiped_login_is_wiped_again(pool: PgPool) {
    let ann = account(&pool, "ann@example.com", "editor").await;
    let users = auth::ensure_users_collection(&pool).await.unwrap();
    tachyon_db::documents::delete(&pool, users.id, ann)
        .await
        .unwrap();
    // A hash that landed after the delete, the email still the tombstone.
    sqlx::query("UPDATE accounts SET password_hash = 'real' WHERE user_id = $1")
        .bind(ann)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(auth::wipe_deleted_logins(&pool).await.unwrap(), 1);
    let login: (String, String) =
        sqlx::query_as("SELECT email, password_hash FROM accounts WHERE user_id = $1")
            .bind(ann)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        login,
        (format!("deleted:{ann}"), auth::DELETED_HASH.to_owned())
    );
    assert_eq!(auth::wipe_deleted_logins(&pool).await.unwrap(), 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_sign_in_checked_before_a_delete_starts_no_session(pool: PgPool) {
    let ann = account(&pool, "ann@example.com", "editor").await;
    let checked = common::changed_at(&pool, ann).await;
    let users = auth::ensure_users_collection(&pool).await.unwrap();
    tachyon_db::documents::delete(&pool, users.id, ann)
        .await
        .unwrap();
    assert!(matches!(
        auth::create_session(&pool, ann, checked, b"late", &limits(), None, None).await,
        Err(DbError::NotFound)
    ));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn emails_and_roles_skips_a_user_deleted_the_old_way(pool: PgPool) {
    let ann = account(&pool, "ann@example.com", "editor").await;
    // An older server's delete: the user trashed, the login not yet wiped.
    sqlx::query("UPDATE documents SET deleted_at = now() WHERE id = $1")
        .bind(ann)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(auth::emails_and_roles(&pool, &[ann]).await.unwrap(), []);
}
