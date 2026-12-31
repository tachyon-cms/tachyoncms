mod common;

use axum::Router;
use common::{assert_problem, send};
use serde_json::{Value, json};
use sqlx::PgPool;

async fn app(pool: PgPool) -> (Router, String) {
    let app = common::admin_app(pool).await;
    let schema = json!({"slug": "posts", "fields": [
        {"name": "title", "type": "text"}, {"name": "summary", "type": "textarea"}
    ]});
    assert_eq!(
        send(
            &app,
            "POST",
            "/api/admin/collections",
            Some(&schema.to_string())
        )
        .await
        .status,
        201
    );
    let doc = send(
        &app,
        "POST",
        "/api/posts",
        Some(r#"{"title": "Hello", "summary": "S"}"#),
    )
    .await;
    let url = format!("/api/posts/{}", doc.json["id"].as_str().unwrap());
    (app, url)
}

fn change(fields: Value, extra: Value) -> String {
    let mut body = json!({"schema": {"slug": "posts", "fields": fields}});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    body.to_string()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn reads_one_collection(pool: PgPool) {
    let (app, _) = app(pool).await;
    let res = send(&app, "GET", "/api/admin/collections/posts", None).await;
    assert_eq!(res.status, 200);
    assert_eq!(res.json["schema"]["slug"], "posts");
    assert_problem(
        &send(&app, "GET", "/api/admin/collections/nope", None).await,
        404,
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn renames_carry_data_across(pool: PgPool) {
    let (app, url) = app(pool).await;
    let body = change(
        json!([{"name": "headline", "type": "text"}, {"name": "summary", "type": "textarea"}]),
        json!({"renames": {"title": "headline"}}),
    );
    let res = send(&app, "PUT", "/api/admin/collections/posts", Some(&body)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["collection"]["schemaVersion"], 2);
    assert_eq!(
        res.json["preview"]["diff"]["changes"],
        json!([{"type": "renamed", "from": "title", "to": "headline"}])
    );
    let doc = send(&app, "GET", &url, None).await.json;
    assert_eq!(doc["headline"], "Hello");
    assert!(doc.get("title").is_none());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_new_url_is_its_own_change(pool: PgPool) {
    let (app, _) = app(pool).await;
    let body = json!({"schema": {"slug": "posts", "url": "/blog/{title}", "fields": [
        {"name": "title", "type": "text"}, {"name": "summary", "type": "textarea"}
    ]}});
    let path = "/api/admin/collections/posts";
    let res = send(&app, "PUT", path, Some(&body.to_string())).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(
        res.json["preview"]["diff"]["changes"],
        json!([{"type": "urlChanged"}])
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn destructive_changes_need_confirmation(pool: PgPool) {
    let (app, url) = app(pool).await;
    let fields = json!([{"name": "title", "type": "text"}]);
    let res = send(
        &app,
        "PUT",
        "/api/admin/collections/posts",
        Some(&change(fields.clone(), json!({}))),
    )
    .await;
    assert_problem(&res, 409);
    assert_eq!(res.json["preview"]["needsConfirmation"], true);
    assert_eq!(
        res.json["preview"]["diff"]["changes"][0],
        json!({"type": "removed", "path": "summary", "kind": "textarea"})
    );
    assert_eq!(send(&app, "GET", &url, None).await.json["summary"], "S");

    let res = send(
        &app,
        "PUT",
        "/api/admin/collections/posts",
        Some(&change(fields, json!({"confirm": true}))),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert!(
        send(&app, "GET", &url, None)
            .await
            .json
            .get("summary")
            .is_none()
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn preview_counts_documents_that_wont_validate(pool: PgPool) {
    let (app, _) = app(pool).await;
    let body = change(
        json!([
            {"name": "title", "type": "text"}, {"name": "summary", "type": "textarea"},
            {"name": "byline", "type": "text", "required": true}
        ]),
        json!({}),
    );
    let res = send(
        &app,
        "POST",
        "/api/admin/collections/posts/preview",
        Some(&body),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(
        (res.json["documents"].as_i64(), res.json["invalid"].as_i64()),
        (Some(1), Some(1))
    );
    assert_eq!(
        res.json["examples"][0]["errors"][0],
        json!({"path": "byline", "message": "is required"})
    );
    assert_eq!(res.json["needsConfirmation"], true);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn unique_over_duplicates_is_422(pool: PgPool) {
    let (app, _) = app(pool).await;
    send(&app, "POST", "/api/posts", Some(r#"{"title": "Hello"}"#)).await;
    let body = change(
        json!([{"name": "title", "type": "text", "unique": true}, {"name": "summary", "type": "textarea"}]),
        json!({"confirm": true}),
    );
    let res = send(&app, "PUT", "/api/admin/collections/posts", Some(&body)).await;
    assert_problem(&res, 422);
    assert_eq!(
        res.json["errors"][0],
        json!({"path": "title", "message": "has duplicate values; make them unique first"})
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn unsupported_or_malformed_changes_are_rejected(pool: PgPool) {
    let (app, _) = app(pool).await;
    let renamed_collection = json!({"schema": {"slug": "articles", "fields": []}}).to_string();
    let res = send(
        &app,
        "PUT",
        "/api/admin/collections/posts",
        Some(&renamed_collection),
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(
        res.json["errors"][0]["message"],
        "renaming a collection isn't supported yet"
    );

    let typo = change(
        json!([{"name": "title", "type": "text"}]),
        json!({"confrim": true}),
    );
    assert_problem(
        &send(&app, "PUT", "/api/admin/collections/posts", Some(&typo)).await,
        400,
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_failed_index_build_still_reloads_the_schema_and_startup_heals_it(pool: PgPool) {
    let (app, _) = app(pool.clone()).await;
    let posts = tachyon_db::collections::get_by_slug(&pool, "posts")
        .await
        .unwrap();
    let name = tachyon_db::indexes::index_name(
        posts.id,
        "rank",
        tachyon_db::indexes::IndexKind::Filter,
        tachyon_core::query::ValueKind::Number,
    );
    // Something already holds the index's name, so building it fails.
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE TABLE \"{name}\" ()")))
        .execute(&pool)
        .await
        .unwrap();
    let fields = json!([
        {"name": "title", "type": "text"}, {"name": "summary", "type": "textarea"},
        {"name": "rank", "type": "number", "filterable": true}
    ]);
    let res = send(
        &app,
        "PUT",
        "/api/admin/collections/posts",
        Some(&change(fields, json!({}))),
    )
    .await;
    assert_eq!(res.status, 200, "the change committed: {}", res.json);
    assert_eq!(res.json["collection"]["indexesPending"], true);
    let got = send(&app, "GET", "/api/admin/collections/posts", None).await;
    assert_eq!(
        got.json["schema"]["fields"][2]["name"], "rank",
        "the saved schema is served even though its index failed"
    );
    let res = send(&app, "POST", "/api/posts", Some(r#"{"rank": 3}"#)).await;
    assert_eq!(res.status, 201, "{}", res.json);

    sqlx::query(sqlx::AssertSqlSafe(format!("DROP TABLE \"{name}\"")))
        .execute(&pool)
        .await
        .unwrap();
    let _restarted = tachyon_api::router(pool.clone()).await.unwrap();
    assert!(
        index_appears(&pool, &name).await,
        "startup builds indexes a failed change left missing"
    );
}

/// Whether index `name` exists within 10 s.
async fn index_appears(pool: &PgPool, name: &str) -> bool {
    for _ in 0..200 {
        let built: bool =
            sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_indexes WHERE indexname = $1)")
                .bind(name)
                .fetch_one(pool)
                .await
                .unwrap();
        if built {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    false
}

fn number_index(id: uuid::Uuid, field: &str) -> String {
    tachyon_db::indexes::index_name(
        id,
        field,
        tachyon_db::indexes::IndexKind::Filter,
        tachyon_core::query::ValueKind::Number,
    )
}

/// The turn to build on `documents` every index build takes, held as another build would.
const BUILDING: i64 = 0x7461_6368_7969_6478;

async fn hold_building(pool: &PgPool) -> sqlx::pool::PoolConnection<sqlx::Postgres> {
    hold(pool, BUILDING).await
}

/// A connection holding advisory lock `key`, taken as the indexes module takes it: by trying
/// until it's free. Waiting in `pg_advisory_lock` holds a snapshot, which startup's index
/// build, holding the lock, waits out: a deadlock.
async fn hold(pool: &PgPool, key: i64) -> sqlx::pool::PoolConnection<sqlx::Postgres> {
    let mut other = pool.acquire().await.unwrap();
    loop {
        let taken: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(key)
            .fetch_one(&mut *other)
            .await
            .unwrap();
        if taken {
            return other;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

async fn release_building(other: &mut sqlx::PgConnection) {
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(BUILDING)
        .execute(other)
        .await
        .unwrap();
}

/// `fields` after the two `app` makes posts with.
fn posts_with(fields: &[Value]) -> String {
    let mut all = vec![
        json!({"name": "title", "type": "text"}),
        json!({"name": "summary", "type": "textarea"}),
    ];
    all.extend_from_slice(fields);
    change(json!(all), json!({}))
}

fn filterable(name: &str) -> Value {
    json!({"name": name, "type": "number", "filterable": true})
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_change_doesnt_wait_out_another_index_build(pool: PgPool) {
    let (app, _) = app(pool.clone()).await;
    let posts = tachyon_db::collections::get_by_slug(&pool, "posts")
        .await
        .unwrap();

    // With the turn free, a change builds its indexes before answering and says nothing.
    let body = posts_with(&[filterable("score")]);
    let res = send(&app, "PUT", "/api/admin/collections/posts", Some(&body)).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert!(res.json["collection"].get("indexesPending").is_none());
    assert!(index_appears(&pool, &number_index(posts.id, "score")).await);

    // Another build, on this server or another, holds the turn.
    let mut other = hold_building(&pool).await;
    let body = posts_with(&[filterable("score"), filterable("rank")]);
    let res = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        send(&app, "PUT", "/api/admin/collections/posts", Some(&body)),
    )
    .await
    .expect("the change answered before the other build ended");
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["collection"]["indexesPending"], true);
    let got = send(&app, "GET", "/api/admin/collections/posts", None).await;
    assert_eq!(got.json["schema"]["fields"][3]["name"], "rank");

    let schema = json!({"slug": "events", "fields": [filterable("day")]});
    let res = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        send(
            &app,
            "POST",
            "/api/admin/collections",
            Some(&schema.to_string()),
        ),
    )
    .await
    .expect("the create answered before the other build ended");
    assert_eq!(res.status, 201, "{}", res.json);
    assert_eq!(res.json["indexesPending"], true);
    let events = tachyon_db::collections::get_by_slug(&pool, "events")
        .await
        .unwrap();

    release_building(&mut other).await;
    assert!(index_appears(&pool, &number_index(posts.id, "rank")).await);
    assert!(index_appears(&pool, &number_index(events.id, "day")).await);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn startup_doesnt_wait_for_another_servers_index_build(pool: PgPool) {
    let (_app, _) = app(pool.clone()).await;
    let posts = tachyon_db::collections::get_by_slug(&pool, "posts")
        .await
        .unwrap();
    // Another server is mid-reconcile for this collection.
    let key = i64::from_le_bytes(posts.id.as_bytes()[..8].try_into().unwrap());
    let mut other = hold(&pool, key).await;
    // The proof is the lock check below, not a time limit: startup does a dozen queries, which
    // a loaded machine can stretch, and one that waited on the lock wouldn't return at all, as
    // it's held till after. The 120 s cap only stops such a regression hanging CI for an hour.
    let _started = tokio::time::timeout(
        std::time::Duration::from_secs(120),
        tachyon_api::router(pool.clone()),
    )
    .await
    .expect("startup never returned while another server held the lock")
    .unwrap();
    let held: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND granted
           AND pid = pg_backend_pid() AND objsubid = 1
           AND (classid::bigint << 32 | objid::bigint) = $1)",
    )
    .bind(key)
    .fetch_one(&mut *other)
    .await
    .unwrap();
    assert!(
        held,
        "the other server lost the lock before startup returned"
    );
    sqlx::query("SELECT pg_advisory_unlock($1)")
        .bind(key)
        .execute(&mut *other)
        .await
        .unwrap();
}

fn versioned(versions: Value, extra: Value) -> String {
    let fields =
        json!([{"name": "title", "type": "text"}, {"name": "summary", "type": "textarea"}]);
    let mut body = json!({"schema": {"slug": "posts", "versions": versions, "fields": fields}});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    body.to_string()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn drafts_off_is_refused_while_drafts_are_pending(pool: PgPool) {
    let (app, url) = app(pool.clone()).await;
    let put = |body: String| {
        let app = app.clone();
        async move { send(&app, "PUT", "/api/admin/collections/posts", Some(&body)).await }
    };
    let res = put(versioned(json!({"drafts": true}), json!({}))).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let id = url.rsplit('/').next().unwrap().to_owned();
    sqlx::query("UPDATE documents SET draft = '{\"title\": \"Edited\"}' WHERE id = $1::uuid")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();

    // `confirm` can't override it.
    let res = put(versioned(
        json!({"drafts": false}),
        json!({"confirm": true}),
    ))
    .await;
    assert_problem(&res, 409);
    assert_eq!(
        res.json["detail"],
        "1 document has an unpublished draft; publish or delete it first"
    );
    sqlx::query("UPDATE documents SET draft = published WHERE id = $1::uuid")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    let res = put(versioned(json!({"drafts": false}), json!({}))).await;
    assert_eq!(res.status, 200, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn pruning_versions_needs_confirmation(pool: PgPool) {
    let (app, url) = app(pool.clone()).await;
    let put = |body: String| {
        let app = app.clone();
        async move { send(&app, "PUT", "/api/admin/collections/posts", Some(&body)).await }
    };
    let res = put(versioned(json!({"maxVersions": 3}), json!({}))).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let id = url.rsplit('/').next().unwrap().to_owned();
    for _ in 0..3 {
        sqlx::query(
            "INSERT INTO versions (id, tenant_id, collection_id, document_id, kind, data)
             SELECT gen_random_uuid(), tenant_id, collection_id, id, 'published', published
             FROM documents WHERE id = $1::uuid",
        )
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    }
    let count = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM versions")
            .fetch_one(&pool)
            .await
            .unwrap()
    };

    let res = put(versioned(json!({"maxVersions": 1}), json!({}))).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["preview"]["pruned"], 2);
    assert_eq!(res.json["preview"]["needsConfirmation"], true);
    assert_eq!(
        res.json["detail"],
        "This change deletes 2 old versions. Send it again with \"confirm\": true to go ahead."
    );
    assert_eq!(count().await, 3);
    let res = put(versioned(
        json!({"maxVersions": 1}),
        json!({"confirm": true}),
    ))
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(count().await, 1);

    let res = put(versioned(json!(false), json!({}))).await;
    assert_problem(&res, 409);
    assert_eq!(res.json["preview"]["pruned"], 1);
    let res = put(versioned(json!(false), json!({"confirm": true}))).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(count().await, 0);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_change_normalises_drafts_as_drafts(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    let schema = |when: &str| {
        json!({"slug": "pages", "versions": {"drafts": true}, "fields": [
            {"name": "title", "type": "text", "required": true},
            {"name": "when", "type": when}
        ]})
    };
    let res = send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&schema("text").to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    // A draft without its required title saves, and records a version of itself.
    let when = "2026-10-12T09:30:00+02:00";
    let res = send(
        &app,
        "POST",
        "/api/pages",
        Some(&json!({"when": when}).to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let body = json!({"schema": schema("date"), "confirm": true});
    let res = send(
        &app,
        "PUT",
        "/api/admin/collections/pages",
        Some(&body.to_string()),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    // Both are stored as a draft save would store them: the text is now a date, in UTC.
    let utc = json!("2026-10-12T07:30:00.000Z");
    let draft: Option<Value> = sqlx::query_scalar(
        "SELECT d.draft->'when' FROM documents d JOIN collections c ON c.id = d.collection_id
         WHERE c.slug = 'pages'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(draft, Some(utc.clone()));
    let version: Vec<Option<Value>> =
        sqlx::query_scalar("SELECT data->'when' FROM versions WHERE kind = 'draft'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(version, [Some(utc)]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn saves_during_another_build_share_one_waiting_connection(pool: PgPool) {
    let (app, _) = app(pool.clone()).await;
    let schema = json!({"slug": "events", "fields": [{"name": "title", "type": "text"}]});
    let res = send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&schema.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let posts = tachyon_db::collections::get_by_slug(&pool, "posts")
        .await
        .unwrap();
    let events = tachyon_db::collections::get_by_slug(&pool, "events")
        .await
        .unwrap();
    let mut other = hold_building(&pool).await;

    for i in 0..2 {
        let fields: Vec<Value> = (0..=i).map(|j| filterable(&format!("n{j}"))).collect();
        let res = send(
            &app,
            "PUT",
            "/api/admin/collections/posts",
            Some(&posts_with(&fields)),
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.json);
        assert_eq!(res.json["collection"]["indexesPending"], true);
        let mut fields: Vec<Value> = (0..=i).map(|j| filterable(&format!("d{j}"))).collect();
        fields.insert(0, json!({"name": "title", "type": "text"}));
        let body = json!({"schema": {"slug": "events", "fields": fields}}).to_string();
        let res = send(&app, "PUT", "/api/admin/collections/events", Some(&body)).await;
        assert_eq!(res.status, 200, "{}", res.json);
        assert_eq!(res.json["collection"]["indexesPending"], true);
    }
    // One reconcile waits, on one connection, however many saves to however many
    // collections asked for one. The saves' own tries end with their sessions, which
    // Postgres may take a moment to let go. Only sessions holding one of the collections'
    // locks count: startup's time index check waits for the build lock too, holding none.
    let keys: Vec<i64> = [posts.id, events.id]
        .iter()
        .map(|id| i64::from_le_bytes(id.as_bytes()[..8].try_into().unwrap()))
        .collect();
    let mut waiting = 0_i64;
    for _ in 0..100 {
        waiting = sqlx::query_scalar(
            "SELECT count(DISTINCT a.pid) FROM pg_stat_activity a
             JOIN pg_locks l ON l.pid = a.pid
             WHERE a.datname = current_database() AND a.pid <> pg_backend_pid()
               AND a.query LIKE 'SELECT pg_try_advisory_lock%'
               AND l.locktype = 'advisory' AND l.granted
               AND ((l.classid::bigint << 32) | l.objid::bigint) = ANY($1)",
        )
        .bind(&keys)
        .fetch_one(&pool)
        .await
        .unwrap();
        if waiting == 1 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(waiting, 1, "sessions waiting for the build lock");

    release_building(&mut other).await;
    for (id, field) in [
        (posts.id, "n0"),
        (posts.id, "n1"),
        (events.id, "d0"),
        (events.id, "d1"),
    ] {
        assert!(
            index_appears(&pool, &number_index(id, field)).await,
            "{field}"
        );
    }
}

/// The session holding advisory lock `key` while it polls for another, other than `not`: its
/// `pg_try_advisory_lock` keeps running again, which a take that succeeded at once doesn't.
async fn polling_holder(pool: &PgPool, key: i64, not: Option<i32>) -> i32 {
    let holders = || {
        sqlx::query_as::<_, (i32, f64)>(
            "SELECT a.pid, extract(epoch FROM a.query_start)::float8
             FROM pg_locks l JOIN pg_stat_activity a ON a.pid = l.pid
             WHERE l.locktype = 'advisory' AND l.granted
               AND l.database = (SELECT oid FROM pg_database WHERE datname = current_database())
               AND ((l.classid::bigint << 32) | l.objid::bigint) = $1
               AND a.query LIKE 'SELECT pg_try_advisory_lock%'",
        )
        .bind(key)
        .fetch_all(pool)
    };
    for _ in 0..100 {
        let before = holders().await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let after = holders().await.unwrap();
        for (pid, at) in after {
            let polled = before.iter().any(|&(p, was)| p == pid && was != at);
            if polled && Some(pid) != not {
                return pid;
            }
        }
    }
    panic!("nothing held {key} while polling");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_save_while_its_reconcile_waits_is_built_too(pool: PgPool) {
    let (app, _) = app(pool.clone()).await;
    let posts = tachyon_db::collections::get_by_slug(&pool, "posts")
        .await
        .unwrap();
    let key = i64::from_le_bytes(posts.id.as_bytes()[..8].try_into().unwrap());
    let mut other = hold_building(&pool).await;

    let first = {
        let app = app.clone();
        tokio::spawn(async move {
            let body = posts_with(&[filterable("n0")]);
            send(&app, "PUT", "/api/admin/collections/posts", Some(&body)).await
        })
    };
    // The save's own try, then the background reconcile, which has read the schema by the
    // time it waits for its turn to build.
    let own = polling_holder(&pool, key, None).await;
    let res = first.await.unwrap();
    assert_eq!(res.json["collection"]["indexesPending"], true);
    polling_holder(&pool, key, Some(own)).await;

    let body = posts_with(&[filterable("n0"), filterable("n1")]);
    let res = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        send(&app, "PUT", "/api/admin/collections/posts", Some(&body)),
    )
    .await
    .expect("a save already queued doesn't wait its turn");
    assert_eq!(res.json["collection"]["indexesPending"], true);

    release_building(&mut other).await;
    assert!(index_appears(&pool, &number_index(posts.id, "n0")).await);
    assert!(
        index_appears(&pool, &number_index(posts.id, "n1")).await,
        "the reconcile went round again for the later save"
    );
}

/// Turning drafts on through a schema change builds a filterable field's draft sort
/// indexes, and turning them off drops them; the preview lists both before they happen.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn drafts_on_and_off_build_and_drop_the_draft_sort_indexes(pool: PgPool) {
    let (app, _) = app(pool.clone()).await;
    let posts = tachyon_db::collections::get_by_slug(&pool, "posts")
        .await
        .unwrap();
    let name = |kind| {
        tachyon_db::indexes::index_name(
            posts.id,
            "rank",
            kind,
            tachyon_core::query::ValueKind::Number,
        )
    };
    use tachyon_db::indexes::IndexKind::{Filter, FilterDesc, FilterDraft, FilterDraftDesc};
    let exists = |name: String| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT 1 FROM pg_indexes WHERE indexname = $1)",
            )
            .bind(name)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let body = |drafts: bool| {
        let fields = json!([
            {"name": "title", "type": "text"}, {"name": "summary", "type": "textarea"},
            {"name": "rank", "type": "number", "filterable": true}
        ]);
        json!({"schema": {"slug": "posts", "versions": {"drafts": drafts}, "fields": fields}})
            .to_string()
    };
    let draft_labels = json!(["rank (filter draft)", "rank (filter desc draft)"]);

    let res = send(
        &app,
        "PUT",
        "/api/admin/collections/posts",
        Some(&body(false)),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert!(exists(name(Filter)).await && exists(name(FilterDesc)).await);
    assert!(!exists(name(FilterDraft)).await && !exists(name(FilterDraftDesc)).await);

    for drafts in [true, false] {
        let preview = "/api/admin/collections/posts/preview";
        let res = send(&app, "POST", preview, Some(&body(drafts))).await;
        assert_eq!(res.status, 200, "{}", res.json);
        let (listed, empty) = match drafts {
            true => ("create", "drop"),
            false => ("drop", "create"),
        };
        let indexes = &res.json["indexes"];
        assert_eq!(indexes[listed], draft_labels, "{drafts}: {indexes}");
        assert_eq!(indexes[empty], json!([]), "{drafts}: {indexes}");

        let res = send(
            &app,
            "PUT",
            "/api/admin/collections/posts",
            Some(&body(drafts)),
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.json);
        for kind in [FilterDraft, FilterDraftDesc] {
            assert_eq!(exists(name(kind)).await, drafts, "{drafts} {kind:?}");
        }
        assert!(exists(name(Filter)).await && exists(name(FilterDesc)).await);
    }
}
