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
    sqlx::query("UPDATE transfers SET attempt = 2, state = 'running' WHERE id = $1")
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
    sqlx::query("UPDATE transfers SET state = 'cancelled' WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(!fence(2, 30).await, "a cancelled transfer is fenced out");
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

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_new_transfer_expires_within_the_hour_until_kept(pool: PgPool) {
    let id = transfer(&pool, Uuid::now_v7()).await;
    let hours = async || -> f64 {
        sqlx::query_scalar(
            "SELECT extract(epoch FROM expires_at - now())::float8 / 3600 FROM transfers WHERE id = $1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let h = hours().await;
    assert!(h > 0.9 && h <= 1.0, "{h}");
    transfers::keep(&pool, id, 7).await.unwrap();
    let h = hours().await;
    assert!(h > 7.0 * 24.0 - 0.1, "{h}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn rows_after_pages_by_key(pool: PgPool) {
    let id = transfer(&pool, Uuid::now_v7()).await;
    let rows: Vec<LedgerRow> = (0..5)
        .flat_map(|i| [row("write", i), row("link", i)])
        .collect();
    in_tx::<_, DbError>(&pool, async |tx: &mut PgConnection| {
        transfers::insert_rows_in(tx, id, "real", &rows).await?;
        Ok(End::Commit(()))
    })
    .await
    .unwrap();
    let mut seen = Vec::new();
    let mut after: Option<(i32, String)> = None;
    loop {
        let cursor = after.as_ref().map(|(s, p)| (*s, p.as_str()));
        let page = transfers::rows_after(&pool, id, "real", None, cursor, 3)
            .await
            .unwrap();
        let Some(last) = page.last() else { break };
        after = Some((last.seq, last.phase.clone()));
        seen.extend(page.iter().map(|r| (r.seq, r.phase.clone())));
    }
    let want: Vec<(i32, String)> = (0..5)
        .flat_map(|i| [(i, "link".to_owned()), (i, "write".to_owned())])
        .collect();
    assert_eq!(seen, want);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_transfer_left_running_by_a_dead_job_fails_and_may_resume(pool: PgPool) {
    let (stuck, alive) = (
        transfer(&pool, Uuid::now_v7()).await,
        transfer(&pool, Uuid::now_v7()).await,
    );
    let job = |state: &'static str| {
        let pool = pool.clone();
        async move {
            let id = Uuid::now_v7();
            sqlx::query(
                "INSERT INTO jobs (id, tenant_id, kind, payload, run_at, state)
                 VALUES ($1, $2, 'import', '{}', now(), $3)",
            )
            .bind(id)
            .bind(tachyon_db::DEFAULT_TENANT)
            .bind(state)
            .execute(&pool)
            .await
            .unwrap();
            id
        }
    };
    let (dead, running) = (job("failed").await, job("running").await);
    for (t, j) in [(stuck, dead), (alive, running)] {
        sqlx::query(
            r#"UPDATE transfers SET state = 'running', job_id = $2, expires_at = NULL,
                   progress = '{"pass": "real"}' WHERE id = $1"#,
        )
        .bind(t)
        .bind(j)
        .execute(&pool)
        .await
        .unwrap();
    }
    assert_eq!(transfers::recover_stuck(&pool, 7, 2).await.unwrap(), 1);
    let t = transfers::get(&pool, stuck).await.unwrap().unwrap();
    assert_eq!(t.state, "failed");
    assert!(t.expires_at.is_some(), "kept for a while, then swept");
    assert!(t.plan.unwrap()["error"]["message"].is_string());
    let t = transfers::get(&pool, alive).await.unwrap().unwrap();
    assert_eq!(t.state, "running", "its job still runs it");
    let resumed = in_tx::<_, DbError>(&pool, async |tx: &mut PgConnection| {
        Ok(End::Commit(transfers::resume_in(tx, stuck, None).await?))
    })
    .await
    .unwrap();
    assert!(resumed);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stuck_export_is_kept_for_the_export_days(pool: PgPool) {
    let (import, export) = (
        transfer(&pool, Uuid::now_v7()).await,
        transfer(&pool, Uuid::now_v7()).await,
    );
    for (t, kind) in [(import, "import"), (export, "export")] {
        sqlx::query(
            "UPDATE transfers SET kind = $2, state = 'running', job_id = NULL, expires_at = NULL
             WHERE id = $1",
        )
        .bind(t)
        .bind(kind)
        .execute(&pool)
        .await
        .unwrap();
    }
    assert_eq!(transfers::recover_stuck(&pool, 7, 2).await.unwrap(), 2);
    let days = async |id: Uuid| -> f64 {
        sqlx::query_scalar(
            "SELECT (extract(epoch FROM expires_at - finished_at) / 86400)::float8
             FROM transfers WHERE id = $1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    assert!((days(import).await - 7.0).abs() < 0.01);
    assert!((days(export).await - 2.0).abs() < 0.01);
}
