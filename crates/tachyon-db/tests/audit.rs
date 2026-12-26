mod common;

use serde_json::json;
use sqlx::PgPool;
use tachyon_db::audit::{self, Actor, Entry};
use tachyon_db::{DbError, End, in_tx};

fn entry() -> Entry<'static> {
    Entry {
        actor: Actor::Host,
        action: "host.recover",
        subject: None,
        client: Some("10.0.0.7".parse().unwrap()),
        detail: json!({"why": "test"}),
    }
}

async fn rows(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM audit_log")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_entry_is_written_in_the_callers_transaction(pool: PgPool) {
    in_tx(&pool, async |c| {
        audit::write(c, &entry()).await?;
        Ok::<_, DbError>(End::Rollback(()))
    })
    .await
    .unwrap();
    assert_eq!(rows(&pool).await, 0);

    in_tx(&pool, async |c| {
        audit::write(c, &entry()).await?;
        Ok::<_, DbError>(End::Commit(()))
    })
    .await
    .unwrap();
    assert_eq!(rows(&pool).await, 1);
    let (kind, client): (String, String) =
        sqlx::query_as("SELECT actor_type, host(client) FROM audit_log")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((kind.as_str(), client.as_str()), ("host", "10.0.0.7"));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_actor_type_is_checked(pool: PgPool) {
    let err = sqlx::query(
        "INSERT INTO audit_log (id, tenant_id, actor_type, action)
         VALUES (gen_random_uuid(), $1, 'robot', 'x')",
    )
    .bind(tachyon_db::DEFAULT_TENANT)
    .execute(&pool)
    .await
    .unwrap_err();
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some("23514")
    );
}
