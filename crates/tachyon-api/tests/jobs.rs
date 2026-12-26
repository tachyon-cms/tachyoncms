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
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    assert_problem(&send(&anon, "GET", "/api/admin/jobs", None).await, 401);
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
    let full = with_key(api, &key(json!(["admin"])).await);
    assert_eq!(ids(&get(&full, "/api/admin/jobs").await), strs(&[id]));
    assert_eq!(
        get(&full, &format!("/api/admin/jobs/{id}")).await["id"],
        id.to_string()
    );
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
        let claimed = jobs::claim(&pool, Duration::ZERO).await.unwrap().unwrap();
        assert_eq!((claimed.id, claimed.attempts), (id, attempt));
    }
    // The next claim finds it out of attempts, and fails it.
    assert!(jobs::claim(&pool, Duration::ZERO).await.unwrap().is_none());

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
