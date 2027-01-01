use serde_json::json;
use sqlx::{PgConnection, PgPool};
use tachyon_db::transfers::{self, LedgerRow, ListFilter, NewTransfer};
use tachyon_db::{DbError, End, in_tx};
use uuid::Uuid;

async fn transfer(pool: &PgPool, by: Uuid) -> Uuid {
    let id = Uuid::now_v7();
    let key = format!("_transfers/t/{id}");
    let t = NewTransfer {
        id,
        kind: "import",
        format: "csv",
        collection_id: None,
        storage: "default",
        key: &key,
        filename: "a.csv",
        size: 3,
        sha256: &[0; 32],
        created_by: by,
        key_id: None,
        keep_days: 7,
    };
    transfers::insert(pool, &t).await.unwrap()
}

fn row(phase: &str, seq: i32) -> LedgerRow {
    LedgerRow {
        phase: phase.into(),
        seq,
        line: Some(seq + 1),
        source_key: Some(format!("k{seq}")),
        outcome: "created".into(),
        collection_id: None,
        document_id: None,
        notes: Some(json!([{"path": "title", "message": "x", "code": "c"}])),
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_fence_with_a_stale_attempt_updates_nothing(pool: PgPool) {
    let id = transfer(&pool, Uuid::now_v7()).await;
    sqlx::query("UPDATE transfers SET attempt = 2 WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    let fence = async |attempt: i32, write: i64| {
        in_tx::<_, DbError>(&pool, async |tx: &mut PgConnection| {
            let progress = json!({"phase": "write", "cursors": {"write": write}});
            let fenced =
                transfers::fence_in(tx, id, attempt, &progress, &json!({"created": 2})).await?;
            Ok(End::Commit(fenced))
        })
        .await
        .unwrap()
    };
    assert!(!fence(1, 10).await, "a stale attempt is fenced out");
    let t = transfers::get(&pool, id).await.unwrap().unwrap();
    assert_eq!(t.progress, json!({}));
    assert_eq!(t.counts, json!({}));
    assert!(fence(2, 10).await);
    assert!(fence(2, 20).await);
    let t = transfers::get(&pool, id).await.unwrap().unwrap();
    assert_eq!(t.progress["cursors"]["write"], 20);
    assert_eq!(t.counts, json!({"created": 4}), "counts add up");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn ledger_rows_are_kept_apart_by_pass(pool: PgPool) {
    let id = transfer(&pool, Uuid::now_v7()).await;
    in_tx::<_, DbError>(&pool, async |tx: &mut PgConnection| {
        transfers::insert_rows_in(tx, id, "dry", &[row("write", 0), row("write", 1)]).await?;
        transfers::insert_rows_in(tx, id, "real", &[row("write", 0)]).await?;
        Ok(End::Commit(()))
    })
    .await
    .unwrap();
    let (dry, n) = transfers::rows(&pool, id, "dry", None, 1, 100)
        .await
        .unwrap();
    assert_eq!((dry.len(), n), (2, 2));
    assert_eq!(dry[0], row("write", 0));
    in_tx::<_, DbError>(&pool, async |tx: &mut PgConnection| {
        transfers::delete_rows_in(tx, id, "dry").await?;
        Ok(End::Commit(()))
    })
    .await
    .unwrap();
    let (dry, n) = transfers::rows(&pool, id, "dry", None, 1, 100)
        .await
        .unwrap();
    assert_eq!((dry.len(), n), (0, 0));
    let (real, n) = transfers::rows(&pool, id, "real", Some("created"), 1, 100)
        .await
        .unwrap();
    assert_eq!((real.len(), n), (1, 1));
    let (failed, _) = transfers::rows(&pool, id, "real", Some("failed"), 1, 100)
        .await
        .unwrap();
    assert!(failed.is_empty());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn list_pages_newest_first(pool: PgPool) {
    let (ada, bo) = (Uuid::now_v7(), Uuid::now_v7());
    let mut mine = Vec::new();
    for _ in 0..3 {
        mine.push(transfer(&pool, ada).await);
    }
    let theirs = transfer(&pool, bo).await;
    let filter = ListFilter {
        created_by: Some(ada),
        ..ListFilter::default()
    };
    let (page1, total) = transfers::list(&pool, &filter, 1, 2).await.unwrap();
    let (page2, _) = transfers::list(&pool, &filter, 2, 2).await.unwrap();
    assert_eq!(total, 3);
    let ids: Vec<Uuid> = page1.iter().chain(&page2).map(|t| t.id).collect();
    mine.reverse();
    assert_eq!(ids, mine);
    let (all, total) = transfers::list(&pool, &ListFilter::default(), 1, 10)
        .await
        .unwrap();
    assert_eq!((all[0].id, total), (theirs, 4));
    // A key's scopes reach only the collections they name: none here.
    let scoped = ListFilter {
        scoped: true,
        ..ListFilter::default()
    };
    assert_eq!(transfers::list(&pool, &scoped, 1, 10).await.unwrap().1, 0);
}
