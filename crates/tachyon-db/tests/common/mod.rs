#![allow(dead_code)] // each test binary uses a different subset of these helpers

pub mod slow;

use std::time::Duration;

use sqlx::PgPool;
use tachyon_db::auth::{self, Limits, NewAccount};
use uuid::Uuid;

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
