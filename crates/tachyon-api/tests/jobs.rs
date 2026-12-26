mod common;

use std::time::Duration;

use axum::Router;
use common::{Res, add_user, admin_app, app_as, assert_problem, db_now, send, with_key};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{JobsConfig, Options};
use tachyon_db::jobs::{self, NewJob};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

async fn app(pool: &PgPool, workers: usize) -> axum::Router {
    let options = Options {
        jobs: JobsConfig {
            workers,
            ..JobsConfig::default()
        },
        ..Options::default()
    };
    tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap()
}

/// A due job of a kind no handler knows, which a worker fails for good on its first run.
/// Due by the database's clock, which decides it: the host's can be ahead.
async fn enqueue(pool: &PgPool) -> Uuid {
    let now: OffsetDateTime = sqlx::query_scalar("SELECT now()")
        .fetch_one(pool)
        .await
        .unwrap();
    let job = NewJob {
        kind: "nothing-handles-this",
        document_id: None,
        collection_id: None,
        payload: json!({}),
        run_at: now,
        dedupe_key: None,
        created_by: None,
        key_id: None,
        max_attempts: None,
    };
    jobs::enqueue(&mut pool.acquire().await.unwrap(), &job)
        .await
        .unwrap()
}

async fn state(pool: &PgPool, id: Uuid) -> (String, i32, Option<String>) {
    sqlx::query_as("SELECT state, attempts, last_error FROM jobs WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn jobs_survive_restart(pool: PgPool) {
    let id = enqueue(&pool).await;
    drop(app(&pool, 0).await);

    let _app = app(&pool, 2).await;
    let mut seen = state(&pool, id).await;
    for _ in 0..100 {
        if seen.0 != "queued" && seen.0 != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        seen = state(&pool, id).await;
    }
    assert_eq!(
        seen,
        ("failed".to_owned(), 1, Some("unknown job kind".to_owned())),
        "it ran once, and an unknown kind isn't retried"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn workers_zero_disables(pool: PgPool) {
    let id = enqueue(&pool).await;
    let _app = app(&pool, 0).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(state(&pool, id).await, ("queued".to_owned(), 0, None));
}

/// A job of `kind`, put in `state` with its `run_at` `run_hours` from now (by the
/// database's clock) and, when given, its `finished_at` `finished_hours` from now.
async fn seed(
    pool: &PgPool,
    kind: &str,
    state: &str,
    run_hours: i32,
    finished_hours: Option<i32>,
) -> Uuid {
    let job = NewJob {
        kind,
        document_id: None,
        collection_id: None,
        payload: json!({}),
        run_at: db_now(pool).await + time::Duration::days(1),
        dedupe_key: None,
        created_by: None,
        key_id: None,
        max_attempts: None,
    };
    let id = jobs::enqueue(&mut pool.acquire().await.unwrap(), &job)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE jobs SET state = $2, run_at = now() + make_interval(hours => $3),
             finished_at = now() + make_interval(hours => $4)
         WHERE id = $1",
    )
    .bind(id)
    .bind(state)
    .bind(run_hours)
    .bind(finished_hours)
    .execute(pool)
    .await
    .unwrap();
    id
}

/// The API signed in as its first Admin, without the storage sweep starting it queued: a
/// router started after this queues another.
async fn admin(pool: &PgPool) -> Router {
    let app = admin_app(pool.clone()).await;
    sqlx::query("DELETE FROM jobs").execute(pool).await.unwrap();
    app
}

/// `hours` from the database's now, as a query parameter.
async fn at(pool: &PgPool, hours: i64) -> String {
    (db_now(pool).await + time::Duration::hours(hours))
        .format(&Rfc3339)
        .unwrap()
}

async fn get(app: &Router, uri: &str) -> Value {
    let res = send(app, "GET", uri, None).await;
    assert_eq!(res.status, 200, "{uri}: {}", res.json);
    res.json
}

/// The ids of a list's rows, in order.
fn ids(list: &Value) -> Vec<String> {
    list["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap().to_owned())
        .collect()
}

fn strs(ids: &[Uuid]) -> Vec<String> {
    ids.iter().map(Uuid::to_string).collect()
}

const ROW_KEYS: [&str; 13] = [
    "attempts",
    "canCancel",
    "canRetry",
    "createdAt",
    "createdBy",
    "document",
    "error",
    "finishedAt",
    "id",
    "kind",
    "maxAttempts",
    "runAt",
    "state",
];

fn keys(v: &Value) -> Vec<String> {
    let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
    k.sort();
    k
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_admin_lists_failures_from_the_last_day(pool: PgPool) {
    let admin = admin(&pool).await;
    // Due eight days ago, out of attempts yesterday: it failed in the last day.
    let late = seed(&pool, "publish", "failed", -192, Some(-20)).await;
    seed(&pool, "publish", "failed", -40, Some(-30)).await;
    seed(&pool, "publish", "queued", -1, None).await;

    let since = at(&pool, -24).await;
    let list = get(
        &admin,
        &format!("/api/admin/jobs?state=failed&since={since}"),
    )
    .await;
    assert_eq!(ids(&list), strs(&[late]), "{list}");
    assert_eq!(list["totalDocs"], 1);
    let row = &list["docs"][0];
    assert_eq!(keys(row), ROW_KEYS, "{row}");
    assert_eq!(row["state"], "failed");
    assert_eq!(row["maxAttempts"], jobs::DEFAULT_ATTEMPTS);
    assert_eq!(row["document"], Value::Null);
    assert_eq!(row["canRetry"], true);
    assert_eq!(row["canCancel"], false);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_policy_decides_can_retry_and_can_cancel(pool: PgPool) {
    let admin = admin(&pool).await;
    let failed = seed(&pool, "image_sizes", "failed", -1, Some(-1)).await;
    let queued = seed(&pool, "publish", "queued", -1, None).await;
    let list = get(&admin, "/api/admin/jobs").await;
    for row in list["docs"].as_array().unwrap() {
        let (retry, cancel) = if row["id"] == failed.to_string() {
            (true, false)
        } else {
            assert_eq!(row["id"], queued.to_string());
            (false, true)
        };
        assert_eq!(row["canRetry"], retry, "{row}");
        assert_eq!(row["canCancel"], cancel, "{row}");
    }
    assert_eq!(list["docs"].as_array().unwrap().len(), 2, "{list}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn non_admins_get_403(pool: PgPool) {
    let _admin = admin(&pool).await;
    let id = seed(&pool, "publish", "failed", -1, Some(-1)).await;
    let editor = app_as(&pool, "ed@example.com", "editor").await;
    for uri in [
        "/api/admin/jobs".to_owned(),
        format!("/api/admin/jobs/{id}"),
    ] {
        assert_problem(&send(&editor, "GET", &uri, None).await, 403);
    }
    let queued = seed(&pool, "schema_preview", "queued", 1, None).await;
    let retry_uri = format!("/api/admin/jobs/{id}/retry");
    let cancel_uri = format!("/api/admin/jobs/{queued}/cancel");
    assert_problem(&send(&editor, "POST", &retry_uri, None).await, 403);
    assert_problem(&send(&editor, "POST", &cancel_uri, None).await, 403);
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    assert_problem(&send(&anon, "GET", "/api/admin/jobs", None).await, 401);
    assert_problem(&send(&anon, "POST", &retry_uri, None).await, 401);
    assert_problem(&send(&anon, "POST", &cancel_uri, None).await, 401);
    assert_eq!(state(&pool, id).await.0, "failed");
    assert_eq!(state(&pool, queued).await.0, "queued");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_key_without_admin_scope_gets_403(pool: PgPool) {
    // Made first: a router starting queues a storage sweep, which `admin` takes out.
    let api = tachyon_api::router(pool.clone()).await.unwrap();
    let admin = admin(&pool).await;
    let id = seed(&pool, "publish", "failed", -1, Some(-1)).await;
    let key = |scopes: Value| {
        let admin = admin.clone();
        async move {
            let body = json!({"name": "k", "scopes": scopes}).to_string();
            let res = send(&admin, "POST", "/api/auth/keys", Some(&body)).await;
            assert_eq!(res.status, 201, "{}", res.json);
            res.json["key"].as_str().unwrap().to_owned()
        }
    };
    let narrow = with_key(api.clone(), &key(json!(["*:read"])).await);
    for uri in [
        "/api/admin/jobs".to_owned(),
        format!("/api/admin/jobs/{id}"),
    ] {
        assert_problem(&send(&narrow, "GET", &uri, None).await, 403);
    }
    assert_problem(&retry(&narrow, id).await, 403);
    let queued = seed(&pool, "schema_preview", "queued", 1, None).await;
    assert_problem(&cancel(&narrow, queued).await, 403);
    assert_eq!(state(&pool, queued).await.0, "queued");
    sqlx::query("DELETE FROM jobs WHERE id = $1")
        .bind(queued)
        .execute(&pool)
        .await
        .unwrap();
    let full = with_key(api, &key(json!(["admin"])).await);
    assert_eq!(ids(&get(&full, "/api/admin/jobs").await), strs(&[id]));
    assert_eq!(
        get(&full, &format!("/api/admin/jobs/{id}")).await["id"],
        id.to_string()
    );
    let res = retry(&full, id).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let actor: (String, Uuid) =
        sqlx::query_as("SELECT actor_type, actor_id FROM audit_log WHERE subject_id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let key_id: Uuid = sqlx::query_scalar("SELECT id FROM api_keys WHERE scopes = '{admin}'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(actor, ("key".to_owned(), key_id), "the key that retried it");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn filters_by_state_kind_and_time(pool: PgPool) {
    let admin = admin(&pool).await;
    let soon = seed(&pool, "publish", "queued", 2, None).await;
    seed(&pool, "publish", "queued", 50, None).await;
    let sized = seed(&pool, "image_sizes", "done", -100, Some(-1)).await;
    let failed = seed(&pool, "publish", "failed", -100, Some(-1)).await;
    let (now, later) = (at(&pool, 0).await, at(&pool, 10).await);

    let list = get(
        &admin,
        &format!("/api/admin/jobs?state=queued&until={later}"),
    )
    .await;
    assert_eq!(ids(&list), strs(&[soon]), "pending jobs go by run_at");
    let list = get(&admin, &format!("/api/admin/jobs?state=done&since={now}")).await;
    assert_eq!(
        ids(&list),
        Vec::<String>::new(),
        "finished ones by finished_at"
    );
    let list = get(&admin, "/api/admin/jobs?kind=image_sizes").await;
    assert_eq!(ids(&list), strs(&[sized]));
    let list = get(&admin, "/api/admin/jobs?state=done&kind=publish").await;
    assert_eq!(ids(&list), Vec::<String>::new());
    let (from, to) = (at(&pool, -3).await, at(&pool, 3).await);
    let list = get(&admin, &format!("/api/admin/jobs?since={from}&until={to}")).await;
    assert_eq!(
        ids(&list),
        strs(&[failed, sized, soon]),
        "without a state, whichever time a job has"
    );

    for bad in [
        "state=bogus",
        "since=yesterday",
        "until=2026-13-01T00:00:00Z",
        "after=not-an-id",
        "limit=-1",
        "page=0",
        "sort=id",
    ] {
        let res = send(&admin, "GET", &format!("/api/admin/jobs?{bad}"), None).await;
        assert_problem(&res, 400);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn pages_newest_first(pool: PgPool) {
    let admin = admin(&pool).await;
    let mut made = Vec::new();
    for _ in 0..5 {
        made.push(seed(&pool, "publish", "queued", 1, None).await);
    }
    made.reverse();
    let first = get(&admin, "/api/admin/jobs?limit=2").await;
    assert_eq!(ids(&first), strs(&made[..2]));
    assert_eq!(first["totalDocs"], 5);
    assert_eq!(first["page"], 1);
    assert_eq!(first["limit"], 2);
    assert_eq!(first["hasNextPage"], true);
    let last = get(&admin, "/api/admin/jobs?limit=2&page=3").await;
    assert_eq!(ids(&last), strs(&made[4..]));
    assert_eq!(last["hasNextPage"], false);
    let all = get(&admin, "/api/admin/jobs?limit=500").await;
    assert_eq!(all["limit"], 100, "limit is at most 100");
    assert_eq!(ids(&all), strs(&made));
    assert_eq!(get(&admin, "/api/admin/jobs").await["limit"], 20);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn limit_zero_answers_only_the_count(pool: PgPool) {
    let admin = admin(&pool).await;
    for _ in 0..3 {
        seed(&pool, "publish", "failed", -1, Some(-1)).await;
    }
    seed(&pool, "publish", "queued", 1, None).await;
    let count = get(&admin, "/api/admin/jobs?state=failed&limit=0").await;
    assert_eq!(count, json!({"totalDocs": 3}));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn after_narrows_to_newer_jobs(pool: PgPool) {
    let admin = admin(&pool).await;
    let a = seed(&pool, "publish", "queued", 1, None).await;
    let b = seed(&pool, "publish", "queued", 1, None).await;
    let c = seed(&pool, "publish", "queued", 1, None).await;
    let list = get(&admin, &format!("/api/admin/jobs?after={a}")).await;
    assert_eq!(ids(&list), strs(&[c, b]));
    assert_eq!(list["totalDocs"], 2);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn after_on_the_failed_list_goes_by_when_jobs_failed(pool: PgPool) {
    let admin = admin(&pool).await;
    let early = seed(&pool, "publish", "failed", -10, Some(-3)).await;
    // Made before the mark, failed after it.
    let older = seed(&pool, "publish", "queued", -10, None).await;
    let mark = seed(&pool, "publish", "failed", -10, Some(-2)).await;
    sqlx::query(
        "UPDATE jobs SET state = 'failed', finished_at = now() - interval '1 hour' WHERE id = $1",
    )
    .bind(older)
    .execute(&pool)
    .await
    .unwrap();
    let newer = seed(&pool, "publish", "failed", -10, Some(0)).await;

    let uri = format!("/api/admin/jobs?state=failed&after={mark}");
    let list = get(&admin, &uri).await;
    assert_eq!(ids(&list), strs(&[newer, older]), "{list}");
    assert_eq!(list["totalDocs"], 2);
    assert_eq!(
        get(&admin, &format!("{uri}&limit=0")).await,
        json!({"totalDocs": 2})
    );

    // Retried, the mark is no longer in the failed list, and counts for nothing.
    sqlx::query("UPDATE jobs SET state = 'queued', finished_at = NULL WHERE id = $1")
        .bind(mark)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(ids(&get(&admin, &uri).await), strs(&[newer, older, early]));
    sqlx::query("DELETE FROM jobs WHERE id = $1")
        .bind(mark)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(ids(&get(&admin, &uri).await), strs(&[newer, older, early]));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn rows_never_carry_payload_or_last_error(pool: PgPool) {
    const CANARY: &str = "canary-3f7a";
    let admin = admin(&pool).await;
    let id = seed(&pool, "publish", "failed", -1, Some(-1)).await;
    sqlx::query(
        "UPDATE jobs SET payload = $2, last_error = $3, dedupe_key = $3, error_code = 'fault',
             result = $2
         WHERE id = $1",
    )
    .bind(id)
    .bind(json!({"secret": CANARY, "problem": {"detail": CANARY}}))
    .bind(CANARY)
    .execute(&pool)
    .await
    .unwrap();
    let list = get(&admin, "/api/admin/jobs").await;
    let one = get(&admin, &format!("/api/admin/jobs/{id}")).await;
    assert_eq!(one, list["docs"][0]);
    assert_eq!(one["error"], json!({"code": "fault"}));
    for body in [list, one] {
        assert!(!body.to_string().contains(CANARY), "{body}");
    }
}

/// `posts`, read only where `stage` is `published`, with a hidden and a shown document; a
/// `manager` role (managing users, reading content); the Admin, a manager, the two
/// documents' ids and the collection's.
async fn ruled_blog(pool: &PgPool) -> (Router, Router, Uuid, Uuid, Uuid) {
    let admin = admin(pool).await;
    let call = |method: &'static str, uri: &'static str, body: Value| {
        let admin = admin.clone();
        async move {
            let res = send(&admin, method, uri, Some(&body.to_string())).await;
            assert!(res.status.is_success(), "{uri}: {}", res.json);
            res.json
        }
    };
    call(
        "POST",
        "/api/admin/roles",
        json!({"slug": "manager", "name": "Manager",
               "abilities": {"content": "read", "schemas": false, "users": true}}),
    )
    .await;
    call(
        "POST",
        "/api/admin/collections",
        json!({"slug": "posts", "access": {"read": {"stage": "published"}}, "fields": [
            {"name": "title", "type": "text"}, {"name": "stage", "type": "text"}
        ]}),
    )
    .await;
    let hidden = call(
        "POST",
        "/api/posts",
        json!({"title": "Hidden", "stage": "draft"}),
    )
    .await;
    let shown = call(
        "POST",
        "/api/posts",
        json!({"title": "Shown", "stage": "published"}),
    )
    .await;
    let id = |v: Value| v["id"].as_str().unwrap().parse().unwrap();
    let posts = sqlx::query_scalar("SELECT id FROM collections WHERE slug = 'posts'")
        .fetch_one(pool)
        .await
        .unwrap();
    let manager = app_as(pool, "manager@example.com", "manager").await;
    (admin, manager, id(hidden), id(shown), posts)
}

/// A failed publish of `doc`, stopped by a validation error on `title`.
async fn failed_publish(pool: &PgPool, collection: Uuid, doc: Uuid) -> Uuid {
    let id = seed(pool, "publish", "failed", -1, Some(-1)).await;
    let result = json!({"status": 422, "problem": {
        "type": "about:blank", "title": "Validation failed", "status": 422,
        "errors": [{"path": "title", "message": "is required"}]
    }});
    sqlx::query(
        "UPDATE jobs SET document_id = $2, collection_id = $3, error_code = 'invalid',
             result = $4
         WHERE id = $1",
    )
    .bind(id)
    .bind(doc)
    .bind(collection)
    .bind(result)
    .execute(pool)
    .await
    .unwrap();
    id
}

/// The row for job `id` in `app`'s list.
async fn row_of(app: &Router, id: Uuid) -> Value {
    let list = get(app, "/api/admin/jobs").await;
    let row = list["docs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id.to_string())
        .cloned()
        .unwrap();
    assert_eq!(row, get(app, &format!("/api/admin/jobs/{id}")).await);
    row
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_unreadable_documents_title_is_null(pool: PgPool) {
    let (admin, manager, hidden, shown, posts) = ruled_blog(&pool).await;
    let on_hidden = failed_publish(&pool, posts, hidden).await;
    let on_shown = failed_publish(&pool, posts, shown).await;

    let row = row_of(&manager, on_hidden).await;
    assert_eq!(
        row["document"],
        json!({"collection": "posts", "id": hidden, "title": null})
    );
    assert_eq!(
        row_of(&manager, on_shown).await["document"]["title"],
        "Shown"
    );
    assert_eq!(
        row_of(&admin, on_hidden).await["document"]["title"],
        "Hidden"
    );

    let res = send(&admin, "DELETE", &format!("/api/posts/{shown}"), None).await;
    assert!(res.status.is_success(), "{}", res.json);
    let row = row_of(&admin, on_shown).await;
    assert_eq!(row["document"]["title"], Value::Null, "trashed: {row}");
    assert_eq!(row["error"], json!({"code": "invalid"}), "{row}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_unreadable_documents_error_shows_only_its_code(pool: PgPool) {
    let (admin, manager, hidden, shown, posts) = ruled_blog(&pool).await;
    let on_hidden = failed_publish(&pool, posts, hidden).await;
    let on_shown = failed_publish(&pool, posts, shown).await;

    assert_eq!(
        row_of(&manager, on_hidden).await["error"],
        json!({"code": "invalid"})
    );
    for (app, job) in [(&manager, on_shown), (&admin, on_hidden)] {
        let error = row_of(app, job).await["error"].clone();
        assert_eq!(error["problem"]["errors"][0]["path"], "title", "{error}");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_killed_job_shows_lease_lost_and_two_attempts(pool: PgPool) {
    let admin = admin(&pool).await;
    let job = NewJob {
        kind: "publish",
        document_id: None,
        collection_id: None,
        payload: json!({}),
        run_at: db_now(&pool).await,
        dedupe_key: None,
        created_by: None,
        key_id: None,
        max_attempts: Some(2),
    };
    let id = jobs::enqueue(&mut pool.acquire().await.unwrap(), &job)
        .await
        .unwrap();
    // Each run's worker dies at once: its lease is gone as it's taken.
    for attempt in 1..=2 {
        let claimed = jobs::claim(&pool, Duration::ZERO, &jobs::Retention::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!((claimed.id, claimed.attempts), (id, attempt));
    }
    // The next claim finds it out of attempts, and fails it.
    assert!(
        jobs::claim(&pool, Duration::ZERO, &jobs::Retention::default())
            .await
            .unwrap()
            .is_none()
    );

    let row = row_of(&admin, id).await;
    assert_eq!(row["state"], "failed", "{row}");
    assert_eq!(row["attempts"], 2, "{row}");
    assert_eq!(row["error"], json!({"code": "lease_lost"}), "{row}");
    let failed = get(&admin, "/api/admin/jobs?state=failed").await;
    assert_eq!(ids(&failed), strs(&[id]));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_builder_still_polls_schema_jobs(pool: PgPool) {
    let admin = admin(&pool).await;
    let body = json!({"slug": "builder", "name": "Builder",
                      "abilities": {"content": "read", "schemas": true, "users": false}});
    let res: Res = send(&admin, "POST", "/api/admin/roles", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "{}", res.json);
    add_user(&pool, "builder@example.com", "builder").await;
    let builder = common::signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "builder@example.com",
    )
    .await;
    let preview = seed(&pool, "schema_preview", "done", -1, Some(-1)).await;
    sqlx::query("UPDATE jobs SET result = '{\"documents\": 3}' WHERE id = $1")
        .bind(preview)
        .execute(&pool)
        .await
        .unwrap();
    let publish = seed(&pool, "publish", "failed", -1, Some(-1)).await;

    for app in [&builder, &admin] {
        let old = get(app, &format!("/api/admin/jobs/{preview}")).await;
        assert_eq!(old["result"], json!({"documents": 3}), "{old}");
        assert_eq!(old["kind"], "schema_preview");
        assert!(old.get("maxAttempts").is_none(), "the old shape: {old}");
    }
    let res = send(&builder, "GET", &format!("/api/admin/jobs/{publish}"), None).await;
    assert_problem(&res, 404);
    assert_problem(&send(&builder, "GET", "/api/admin/jobs", None).await, 403);
    assert_eq!(
        keys(&get(&admin, &format!("/api/admin/jobs/{publish}")).await),
        ROW_KEYS
    );
}

async fn ok(app: &Router, method: &str, uri: &str, body: Value) -> Value {
    let res = send(app, method, uri, Some(&body.to_string())).await;
    assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    res.json
}

/// The Admin, with `collection` made, and a `manager` (managing users, reading content)
/// signed in; and the collection's id.
async fn admin_and_manager(pool: &PgPool, collection: Value) -> (Router, Router, Uuid) {
    let admin = admin(pool).await;
    let role = json!({"slug": "manager", "name": "Manager",
                      "abilities": {"content": "read", "schemas": false, "users": true}});
    ok(&admin, "POST", "/api/admin/roles", role).await;
    let slug = collection["slug"].as_str().unwrap().to_owned();
    ok(&admin, "POST", "/api/admin/collections", collection).await;
    let id = sqlx::query_scalar("SELECT id FROM collections WHERE slug = $1")
        .bind(slug)
        .fetch_one(pool)
        .await
        .unwrap();
    let manager = app_as(pool, "manager@example.com", "manager").await;
    (admin, manager, id)
}

fn id_of(doc: &Value) -> Uuid {
    doc["id"].as_str().unwrap().parse().unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_title_field_they_cant_read_names_nothing(pool: PgPool) {
    let notes = json!({"slug": "notes", "fields": [
        {"name": "title", "type": "text", "access": {"read": {"role": "editor"}}},
        {"name": "body", "type": "text"}
    ]});
    let (admin, manager, notes) = admin_and_manager(&pool, notes).await;
    let doc = ok(
        &admin,
        "POST",
        "/api/notes",
        json!({"title": "Secret", "body": "b"}),
    )
    .await;
    let job = failed_publish(&pool, notes, id_of(&doc)).await;

    let row = row_of(&manager, job).await;
    assert_eq!(
        row["document"],
        json!({"collection": "notes", "id": doc["id"], "title": null}),
        "{row}"
    );
    assert!(!row.to_string().contains("Secret"), "{row}");
    assert_eq!(row_of(&admin, job).await["document"]["title"], "Secret");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_reader_of_published_copies_sees_the_published_title(pool: PgPool) {
    let pages = json!({"slug": "pages", "versions": {"drafts": true},
                       "fields": [{"name": "title", "type": "text"}]});
    let (admin, manager, pages) = admin_and_manager(&pool, pages).await;
    let live = ok(&admin, "POST", "/api/pages", json!({"title": "Published"})).await;
    let one = format!("/api/pages/{}", id_of(&live));
    ok(&admin, "POST", &format!("{one}/publish"), json!({})).await;
    ok(&admin, "PATCH", &one, json!({"title": "Draft"})).await;
    let unpublished = ok(&admin, "POST", "/api/pages", json!({"title": "Never"})).await;
    let on_live = failed_publish(&pool, pages, id_of(&live)).await;
    let on_unpublished = failed_publish(&pool, pages, id_of(&unpublished)).await;

    let row = row_of(&manager, on_live).await;
    assert_eq!(row["document"]["title"], "Published", "{row}");
    // The problem is about the draft, which they can't read.
    assert_eq!(row["error"], json!({"code": "invalid"}), "{row}");
    let row = row_of(&manager, on_unpublished).await;
    assert_eq!(row["document"]["title"], Value::Null, "{row}");
    assert!(!row.to_string().contains("Never"), "{row}");

    let row = row_of(&admin, on_live).await;
    assert_eq!(row["document"]["title"], "Draft", "{row}");
    assert_eq!(
        row["error"]["problem"]["errors"][0]["path"], "title",
        "{row}"
    );
}

async fn retry(app: &Router, id: Uuid) -> Res {
    send(app, "POST", &format!("/api/admin/jobs/{id}/retry"), None).await
}

/// A retry refused with a 409 and `code`.
async fn refused(app: &Router, id: Uuid, code: &str) {
    let res = retry(app, id).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], code, "{}", res.json);
}

/// Makes every queued job due now, then waits until none is queued or running. The
/// storage sweep is left to its hour.
async fn run_due(pool: &PgPool) {
    for _ in 0..200 {
        sqlx::query(
            "UPDATE jobs SET run_at = now()
             WHERE state = 'queued' AND kind <> 'file_cleanup_sweep'",
        )
        .execute(pool)
        .await
        .unwrap();
        let pending: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM jobs
             WHERE state IN ('queued', 'running') AND kind <> 'file_cleanup_sweep'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if pending == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("jobs still pending");
}

/// Document `doc`'s jobs, oldest first.
async fn doc_jobs(pool: &PgPool, doc: Uuid) -> Vec<(Uuid, String)> {
    sqlx::query_as("SELECT id, state FROM jobs WHERE document_id = $1 ORDER BY created_at, id")
        .bind(doc)
        .fetch_all(pool)
        .await
        .unwrap()
}

/// A post whose scheduled publish failed on its link to an author who's only a draft, with
/// a worker running: the Admin, the post's id, the author's, and the failed job's.
async fn failed_schedule(pool: &PgPool) -> (Router, Uuid, Uuid, Uuid) {
    let admin = admin(pool).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        json!({"slug": "authors", "versions": {"drafts": true},
               "fields": [{"name": "name", "type": "text"}]}),
    )
    .await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        json!({"slug": "posts", "versions": {"drafts": true}, "fields": [
            {"name": "title", "type": "text"},
            {"name": "author", "type": "relationship", "relationTo": "authors"}
        ]}),
    )
    .await;
    let author = id_of(&ok(&admin, "POST", "/api/authors", json!({"name": "D"})).await);
    let post = id_of(
        &ok(
            &admin,
            "POST",
            "/api/posts",
            json!({"title": "Linked", "author": author}),
        )
        .await,
    );
    let publish_at = at(pool, 1).await;
    ok(
        &admin,
        "PUT",
        &format!("/api/posts/{post}/schedule"),
        json!({"publishAt": publish_at}),
    )
    .await;
    // Started now: workers run until the pool closes.
    drop(app(pool, 1).await);
    run_due(pool).await;
    let ran = doc_jobs(pool, post).await;
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert_eq!(ran[0].1, "failed", "{ran:?}");
    (admin, post, author, ran[0].0)
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn retrying_a_failed_publish_after_fixing_the_link_publishes(pool: PgPool) {
    let (admin, post, author, job) = failed_schedule(&pool).await;
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    assert_problem(
        &send(&anon, "GET", &format!("/api/posts/{post}"), None).await,
        404,
    );
    ok(
        &admin,
        "POST",
        &format!("/api/authors/{author}/publish"),
        json!({}),
    )
    .await;

    let res = retry(&admin, job).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["id"], job.to_string(), "{}", res.json);
    run_due(&pool).await;
    assert_eq!(doc_jobs(&pool, post).await, [(job, "done".to_owned())]);
    let live = send(&anon, "GET", &format!("/api/posts/{post}"), None).await;
    assert_eq!(live.status, 200, "{}", live.json);
    assert_eq!(live.json["title"], "Linked");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn retry_after_the_document_changed_is_changed_since(pool: PgPool) {
    let (admin, post, _, job) = failed_schedule(&pool).await;
    ok(
        &admin,
        "PATCH",
        &format!("/api/posts/{post}"),
        json!({"title": "Edited"}),
    )
    .await;
    refused(&admin, job, "changed_since").await;
    assert_eq!(doc_jobs(&pool, post).await, [(job, "failed".to_owned())]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn retry_after_the_published_copy_changed_is_changed_since(pool: PgPool) {
    let (admin, post, _, job) = failed_schedule(&pool).await;
    // Only the published copy's stamp moves, so the draft's can't be what's seen.
    sqlx::query("UPDATE documents SET published_updated_at = clock_timestamp() WHERE id = $1")
        .bind(post)
        .execute(&pool)
        .await
        .unwrap();
    refused(&admin, job, "changed_since").await;
    assert_eq!(doc_jobs(&pool, post).await, [(job, "failed".to_owned())]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn retrying_a_failed_unpublish_unpublishes(pool: PgPool) {
    let (admin, post, author, _) = failed_schedule(&pool).await;
    sqlx::query("DELETE FROM jobs")
        .execute(&pool)
        .await
        .unwrap();
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    ok(
        &admin,
        "POST",
        &format!("/api/authors/{author}/publish"),
        json!({}),
    )
    .await;
    ok(
        &admin,
        "POST",
        &format!("/api/posts/{post}/publish"),
        json!({}),
    )
    .await;
    let unpublish_at = at(&pool, 1).await;
    ok(
        &admin,
        "PUT",
        &format!("/api/posts/{post}/schedule"),
        json!({"unpublishAt": unpublish_at}),
    )
    .await;
    let ran = doc_jobs(&pool, post).await;
    assert_eq!(ran.len(), 1, "{ran:?}");
    let job = ran[0].0;
    // Failed for good, as a run out of attempts leaves it.
    sqlx::query(
        "UPDATE jobs SET state = 'failed', attempts = max_attempts, error_code = 'fault',
             finished_at = clock_timestamp()
         WHERE id = $1",
    )
    .bind(job)
    .execute(&pool)
    .await
    .unwrap();
    let res = retry(&admin, job).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["kind"], "unpublish", "{}", res.json);
    run_due(&pool).await;
    assert_eq!(doc_jobs(&pool, post).await, [(job, "done".to_owned())]);
    assert_problem(
        &send(&anon, "GET", &format!("/api/posts/{post}"), None).await,
        404,
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn retry_after_a_later_schedule_ran_is_changed_since(pool: PgPool) {
    let (admin, post, _, job) = failed_schedule(&pool).await;
    let publish_at = at(&pool, 1).await;
    ok(
        &admin,
        "PUT",
        &format!("/api/posts/{post}/schedule"),
        json!({"publishAt": publish_at}),
    )
    .await;
    run_due(&pool).await;
    assert_eq!(doc_jobs(&pool, post).await.len(), 2);
    refused(&admin, job, "changed_since").await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn retry_of_a_trashed_documents_job_is_changed_since(pool: PgPool) {
    let (admin, post, _, job) = failed_schedule(&pool).await;
    let res = send(&admin, "DELETE", &format!("/api/posts/{post}"), None).await;
    assert!(res.status.is_success(), "{}", res.json);
    refused(&admin, job, "changed_since").await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_schema_job_without_schema_version_is_not_retryable(pool: PgPool) {
    let admin = admin(&pool).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    let version: i32 =
        sqlx::query_scalar("SELECT schema_version FROM collections WHERE slug = 'posts'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let schema_job = |request: Value| {
        let pool = pool.clone();
        async move {
            let id = seed(&pool, "schema_change", "failed", -1, Some(-1)).await;
            sqlx::query("UPDATE jobs SET payload = $2 WHERE id = $1")
                .bind(id)
                .bind(json!({"slug": "posts", "request": request}))
                .execute(&pool)
                .await
                .unwrap();
            id
        }
    };
    let schema = json!({"slug": "posts", "fields": [{"name": "headline", "type": "text"}]});
    let unversioned = schema_job(json!({"schema": schema})).await;
    refused(&admin, unversioned, "not_retryable").await;
    let stale = schema_job(json!({"schema": schema, "schemaVersion": version + 1})).await;
    refused(&admin, stale, "changed_since").await;
    let current = schema_job(json!({"schema": schema, "schemaVersion": version})).await;
    let res = retry(&admin, current).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["state"], "queued", "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn retry_raises_the_ceiling_clears_deferred_and_keeps_attempts(pool: PgPool) {
    let admin = admin(&pool).await;
    let id = seed(&pool, "image_sizes", "failed", -1, Some(-1)).await;
    sqlx::query(
        "UPDATE jobs SET attempts = 5, payload = '{\"deferred\": 3, \"file\": \"f\"}',
             error_code = 'fault', result = '{\"status\": 500}', locked_until = now()
         WHERE id = $1",
    )
    .bind(id)
    .execute(&pool)
    .await
    .unwrap();

    let res = retry(&admin, id).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let row = &res.json;
    assert_eq!(row["state"], "queued", "{row}");
    assert_eq!(row["attempts"], 5, "{row}");
    assert_eq!(row["maxAttempts"], 10, "{row}");
    assert_eq!(row["error"], Value::Null, "{row}");
    assert_eq!(row["finishedAt"], Value::Null, "{row}");
    let (payload, result, locked, due): (Value, Option<Value>, Option<OffsetDateTime>, bool) =
        sqlx::query_as(
            "SELECT payload, result, locked_until, run_at <= now() FROM jobs WHERE id = $1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(payload, json!({"file": "f"}));
    assert_eq!((result, locked, due), (None, None, true));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stale_run_cannot_complete_a_retried_job(pool: PgPool) {
    let admin = admin(&pool).await;
    let id = seed(&pool, "image_sizes", "queued", -1, None).await;
    sqlx::query("UPDATE jobs SET attempts = 4 WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    let lease = Duration::from_secs(60);
    let old = jobs::claim(&pool, lease, &jobs::Retention::default())
        .await
        .unwrap()
        .unwrap();
    assert_eq!((old.id, old.attempts), (id, 5));
    jobs::fail(&pool, &old, "boom", "fault", false)
        .await
        .unwrap();

    let res = retry(&admin, id).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let new = jobs::claim(&pool, lease, &jobs::Retention::default())
        .await
        .unwrap()
        .unwrap();
    assert_eq!((new.id, new.attempts), (id, 6));
    let mut conn = pool.acquire().await.unwrap();
    assert!(!jobs::complete_in(&mut conn, &old).await.unwrap());
    assert!(jobs::complete_in(&mut conn, &new).await.unwrap());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_newer_pending_job_is_newer_pending(pool: PgPool) {
    let admin = admin(&pool).await;
    let failed = seed(&pool, "regenerate_sizes", "failed", -1, Some(-1)).await;
    let pending = seed(&pool, "regenerate_sizes", "queued", 1, None).await;
    sqlx::query("UPDATE jobs SET dedupe_key = 'regenerate:x' WHERE id = ANY($1)")
        .bind([failed, pending])
        .execute(&pool)
        .await
        .unwrap();
    refused(&admin, failed, "newer_pending").await;
    assert_eq!(state(&pool, failed).await.0, "failed");
    let audited: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(audited, 0, "a refused retry writes no audit row");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn retrying_a_queued_job_is_not_failed(pool: PgPool) {
    let admin = admin(&pool).await;
    let queued = seed(&pool, "image_sizes", "queued", 1, None).await;
    refused(&admin, queued, "not_failed").await;
    assert_problem(&retry(&admin, Uuid::now_v7()).await, 404);
    assert_problem(
        &send(&admin, "POST", "/api/admin/jobs/nope/retry", None).await,
        404,
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn two_retries_at_once_requeue_once(pool: PgPool) {
    let admin = admin(&pool).await;
    let id = seed(&pool, "image_sizes", "failed", -1, Some(-1)).await;
    let (a, b) = tokio::join!(retry(&admin, id), retry(&admin, id));
    let mut statuses = [a.status.as_u16(), b.status.as_u16()];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 409], "{} {}", a.json, b.json);
    let lost = if a.status == 409 { a } else { b };
    assert_eq!(lost.json["code"], "not_failed", "{}", lost.json);
    let audited: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log WHERE subject_id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(audited, 1);
    assert_eq!(state(&pool, id).await.0, "queued");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_retry_writes_its_audit_row(pool: PgPool) {
    let admin = admin(&pool).await;
    let ed = add_user(&pool, "ed@example.com", "editor").await;
    let id = seed(&pool, "image_sizes", "failed", -1, Some(-1)).await;
    sqlx::query("UPDATE jobs SET created_by = $2 WHERE id = $1")
        .bind(id)
        .bind(ed)
        .execute(&pool)
        .await
        .unwrap();
    let res = retry(&admin, id).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let me: Uuid = sqlx::query_scalar("SELECT user_id FROM accounts WHERE email = $1")
        .bind(common::ADMIN)
        .fetch_one(&pool)
        .await
        .unwrap();
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('actor_type', actor_type, 'actor_id', actor_id,
                    'action', action, 'subject_type', subject_type, 'subject_id', subject_id,
                    'client', host(client), 'detail', detail)
         FROM audit_log",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        [json!({
            "actor_type": "user",
            "actor_id": me,
            "action": "job.retried",
            "subject_type": "job",
            "subject_id": id,
            // Served without connect info, the client is a placeholder, never recorded.
            "client": null,
            "detail": {"kind": "image_sizes"},
        })]
    );
    let created_by: Option<Uuid> = sqlx::query_scalar("SELECT created_by FROM jobs WHERE id = $1")
        .bind(id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(created_by, Some(ed), "it still runs as whoever queued it");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn never_give_up_jobs_are_not_retryable(pool: PgPool) {
    let admin = admin(&pool).await;
    let sweep = seed(&pool, "file_cleanup_sweep", "failed", -1, Some(-1)).await;
    sqlx::query("UPDATE jobs SET max_attempts = 2147483647 WHERE id = $1")
        .bind(sweep)
        .execute(&pool)
        .await
        .unwrap();
    refused(&admin, sweep, "not_retryable").await;
    let preview = seed(&pool, "schema_preview", "failed", -1, Some(-1)).await;
    refused(&admin, preview, "not_retryable").await;
    assert_eq!(state(&pool, sweep).await.0, "failed");
}

async fn cancel(app: &Router, id: Uuid) -> Res {
    send(app, "POST", &format!("/api/admin/jobs/{id}/cancel"), None).await
}

/// A cancel refused with a 409 and `code`.
async fn cancel_refused(app: &Router, id: Uuid, code: &str) {
    let res = cancel(app, id).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], code, "{}", res.json);
}

/// The Admin, and a draft post of a `posts` collection with drafts.
async fn draft_post(pool: &PgPool) -> (Router, Uuid) {
    let admin = admin(pool).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        json!({"slug": "posts", "versions": {"drafts": true},
               "fields": [{"name": "title", "type": "text"}]}),
    )
    .await;
    let post = id_of(&ok(&admin, "POST", "/api/posts", json!({"title": "Draft"})).await);
    (admin, post)
}

/// The id of `doc`'s job of `kind`.
async fn job_of(pool: &PgPool, doc: Uuid, kind: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM jobs WHERE document_id = $1 AND kind = $2")
        .bind(doc)
        .bind(kind)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn cancelling_a_queued_publish_leaves_its_unpublish(pool: PgPool) {
    let (admin, post) = draft_post(&pool).await;
    let schedule = format!("/api/posts/{post}/schedule");
    let (on, off) = (at(&pool, 1).await, at(&pool, 2).await);
    ok(
        &admin,
        "PUT",
        &schedule,
        json!({"publishAt": on, "unpublishAt": off}),
    )
    .await;
    let publish = job_of(&pool, post, "publish").await;
    let unpublish = job_of(&pool, post, "unpublish").await;

    let res = cancel(&admin, publish).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(keys(&res.json), ROW_KEYS, "{}", res.json);
    assert_eq!(res.json["id"], publish.to_string(), "{}", res.json);
    assert_eq!(res.json["state"], "cancelled", "{}", res.json);
    assert_eq!(res.json["canCancel"], false, "{}", res.json);
    assert!(res.json["finishedAt"].is_string(), "{}", res.json);
    assert_eq!(state(&pool, unpublish).await.0, "queued");
    let left = send(&admin, "GET", &schedule, None).await;
    assert_eq!(
        left.json,
        json!({"publishAt": null, "unpublishAt": off}),
        "the unpublish is still scheduled"
    );
    cancel_refused(&admin, publish, "not_queued").await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn cancel_clears_scheduled_and_the_job_never_runs(pool: PgPool) {
    let (admin, post) = draft_post(&pool).await;
    let one = format!("/api/posts/{post}");
    let publish_at = at(&pool, 1).await;
    ok(
        &admin,
        "PUT",
        &format!("{one}/schedule"),
        json!({"publishAt": publish_at}),
    )
    .await;
    let draft = format!("{one}?draft=true");
    assert_eq!(
        send(&admin, "GET", &draft, None).await.json["status"],
        "scheduled"
    );
    let job = job_of(&pool, post, "publish").await;
    assert_eq!(cancel(&admin, job).await.status, 200);
    assert_eq!(
        send(&admin, "GET", &draft, None).await.json["status"],
        "draft"
    );

    // Started now: workers run until the pool closes.
    drop(app(&pool, 1).await);
    run_due(&pool).await;
    assert_eq!(doc_jobs(&pool, post).await, [(job, "cancelled".to_owned())]);
    assert_eq!(
        send(&admin, "GET", &draft, None).await.json["status"],
        "draft"
    );
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    assert_problem(&send(&anon, "GET", &one, None).await, 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn cancelling_a_running_job_is_409(pool: PgPool) {
    let admin = admin(&pool).await;
    let running = seed(&pool, "schema_preview", "running", -1, None).await;
    let res = cancel(&admin, running).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["code"], "running", "{}", res.json);
    assert_eq!(
        res.json["detail"], "Can't stop a running job.",
        "{}",
        res.json
    );
    assert_eq!(state(&pool, running).await.0, "running");
    // Running comes first, whatever its kind.
    let sweep = seed(&pool, "file_cleanup", "running", -1, None).await;
    cancel_refused(&admin, sweep, "running").await;
    for finished in ["done", "failed", "cancelled"] {
        let id = seed(&pool, "schema_preview", finished, -1, Some(-1)).await;
        cancel_refused(&admin, id, "not_queued").await;
        assert_eq!(state(&pool, id).await.0, finished);
    }
    assert_problem(&cancel(&admin, Uuid::now_v7()).await, 404);
    assert_problem(
        &send(&admin, "POST", "/api/admin/jobs/nope/cancel", None).await,
        404,
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn cancelling_a_cleanup_is_not_cancellable(pool: PgPool) {
    let admin = admin(&pool).await;
    let cleanup = seed(&pool, "file_cleanup", "queued", 1, None).await;
    cancel_refused(&admin, cleanup, "not_cancellable").await;
    assert_eq!(state(&pool, cleanup).await.0, "queued");
    let audited: i64 = sqlx::query_scalar("SELECT count(*) FROM audit_log")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(audited, 0, "a refused cancel writes no audit row");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_cancel_writes_its_audit_row(pool: PgPool) {
    let admin = admin(&pool).await;
    let id = seed(&pool, "schema_preview", "queued", 1, None).await;
    let res = cancel(&admin, id).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let me: Uuid = sqlx::query_scalar("SELECT user_id FROM accounts WHERE email = $1")
        .bind(common::ADMIN)
        .fetch_one(&pool)
        .await
        .unwrap();
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('actor_type', actor_type, 'actor_id', actor_id,
                    'action', action, 'subject_type', subject_type, 'subject_id', subject_id,
                    'client', host(client), 'detail', detail)
         FROM audit_log",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        rows,
        [json!({
            "actor_type": "user",
            "actor_id": me,
            "action": "job.cancelled",
            "subject_type": "job",
            "subject_id": id,
            "client": null,
            "detail": {"kind": "schema_preview"},
        })]
    );
}
