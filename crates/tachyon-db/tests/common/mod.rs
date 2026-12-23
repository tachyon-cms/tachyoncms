#![allow(dead_code)] // each test binary uses a different subset of these helpers

pub mod slow;

use std::time::Duration;

use sqlx::PgPool;
use tachyon_db::auth::{self, Limits, NewAccount};
use uuid::Uuid;

/// This thread's CPU time. A guard on how long work takes reads this, not the wall clock:
/// other work on a busy machine, such as tests running beside it, doesn't add to it.
pub fn cpu_time() -> std::time::Duration {
    let t = rustix::time::clock_gettime(rustix::time::ClockId::ThreadCPUTime);
    std::time::Duration::try_from(t).expect("CPU time is never negative")
}

pub fn limits() -> Limits {
    Limits {
        idle: Duration::from_secs(7 * 86400),
        absolute: Duration::from_secs(30 * 86400),
        attempts: 5,
        window: Duration::from_secs(15 * 60),
        lockout: Duration::from_secs(15 * 60),
    }
}

/// A new account with `role`, its password hash `hash`: its user ID.
pub async fn account(pool: &PgPool, email: &str, role: &str) -> Uuid {
    let users = auth::ensure_users_collection(pool).await.unwrap();
    auth::create_account(
        pool,
        &users,
        &NewAccount {
            email,
            name: "Someone",
            password_hash: "hash",
            role,
        },
        false,
    )
    .await
    .unwrap()
}

/// When `user_id`'s password last changed, as a login reads it before starting a session.
pub async fn changed_at(pool: &PgPool, user_id: Uuid) -> time::OffsetDateTime {
    sqlx::query_scalar("SELECT password_changed_at FROM accounts WHERE user_id = $1")
        .bind(user_id)
        .fetch_one(pool)
        .await
        .unwrap()
}
