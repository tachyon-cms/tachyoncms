mod common;

use std::time::Duration;

use axum::Router;
use axum::http::Request;
use common::{Res, add_user, admin_app, assert_problem, send, send_with, signed_in};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_db::documents::MISSING_LINK;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Res {
    send(app, method, uri, body.map(|b| b.to_string()).as_deref()).await
}

async fn ok(app: &Router, method: &str, uri: &str, body: Option<Value>) -> Value {
    let res = call(app, method, uri, body).await;
    assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    res.json
}

async fn with_key(app: &Router, key: &str, method: &str, uri: &str, body: Value) -> Res {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {key}"));
    send_with(app, req, Some(&body.to_string())).await
}

/// `hours` from now, to the second, as RFC 3339.
fn at(hours: i64) -> String {
    (OffsetDateTime::now_utc() + time::Duration::hours(hours))
        .replace_nanosecond(0)
        .unwrap()
        .format(&Rfc3339)
        .unwrap()
}

/// `authors`, and `posts` linking to them, both with drafts; posts keep 2 versions.
async fn blog(pool: &PgPool) -> Router {
    let admin = admin_app(pool.clone()).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(json!({"slug": "authors", "versions": {"drafts": true},
                    "fields": [{"name": "name", "type": "text"}]})),
    )
    .await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(
            json!({"slug": "posts", "versions": {"drafts": true, "maxVersions": 2},
            "fields": [
                {"name": "title", "type": "text", "required": true},
                {"name": "slug", "type": "slug"},
                {"name": "author", "type": "relationship", "relationTo": "authors"}
            ]}),
        ),
    )
    .await;
    admin
}

async fn post(admin: &Router, title: &str) -> String {
    let doc = ok(admin, "POST", "/api/posts", Some(json!({"title": title}))).await;
    doc["id"].as_str().unwrap().to_owned()
}

/// An API with one job worker, for running what's due.
async fn worker(pool: &PgPool) -> Router {
    let options = tachyon_api::Options {
        jobs: tachyon_api::JobsConfig {
            workers: 1,
            ..Default::default()
        },
        ..Default::default()
    };
    tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap()
}

/// Makes every queued job due now, then waits until none is queued or running. The hourly
/// file cleanup sweep is left to its hour: each run queues the next.
async fn run_due(pool: &PgPool) {
    sqlx::query(
        "UPDATE jobs SET run_at = now() WHERE state = 'queued' AND kind <> 'file_cleanup_sweep'",
    )
    .execute(pool)
    .await
    .unwrap();
    for _ in 0..200 {
        // A run that's to try again later counts as due now too.
        sqlx::query("UPDATE jobs SET run_at = now() WHERE state = 'queued' AND kind <> 'file_cleanup_sweep'")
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

/// Document `id`'s jobs, oldest first: kind, state, last error.
async fn jobs(pool: &PgPool, id: &str) -> Vec<(String, String, Option<String>)> {
    sqlx::query_as(
        "SELECT kind, state, last_error FROM jobs WHERE document_id = $1 ORDER BY created_at, id",
    )
    .bind(id.parse::<Uuid>().unwrap())
    .fetch_all(pool)
    .await
    .unwrap()
}

fn job(kind: &str, state: &str) -> (String, String, Option<String>) {
    (kind.to_owned(), state.to_owned(), None)
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn scheduled_publish_ships_the_snapshot(pool: PgPool) {
    let admin = blog(&pool).await;
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    let _worker = worker(&pool).await;
    let id = post(&admin, "Snapshot").await;
    let one = format!("/api/posts/{id}");
    let when = at(1);
    let res = ok(
        &admin,
        "PUT",
        &format!("{one}/schedule"),
        Some(json!({"publishAt": when})),
    )
    .await;
    assert_eq!(res, json!({"publishAt": when, "unpublishAt": null}));
    assert_eq!(
        ok(&admin, "GET", &format!("{one}/schedule"), None).await,
        json!({"publishAt": when, "unpublishAt": null})
    );
    // Edited after scheduling, more times than versions are kept: the snapshot stays.
    for title in ["Edit 1", "Edit 2", "Edit 3"] {
        ok(&admin, "PATCH", &one, Some(json!({"title": title}))).await;
    }
    assert_problem(&call(&anon, "GET", &one, None).await, 404);

    run_due(&pool).await;
    assert_eq!(jobs(&pool, &id).await, [job("publish", "done")]);
    let live = ok(&anon, "GET", &one, None).await;
    assert_eq!(live["title"], "Snapshot", "the snapshot, not the edit");
    assert_eq!(live["status"], "published");
    let draft = ok(&admin, "GET", &format!("{one}?draft=true"), None).await;
    assert_eq!(draft["title"], "Edit 3", "the draft is left alone");
    assert_eq!(
        ok(&admin, "GET", &format!("{one}/schedule"), None).await,
        json!({"publishAt": null, "unpublishAt": null})
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn rescheduling_cancels_the_earlier_job(pool: PgPool) {
    let admin = blog(&pool).await;
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    let id = post(&admin, "First").await;
    let one = format!("/api/posts/{id}");
    let schedule = format!("{one}/schedule");
    ok(&admin, "PUT", &schedule, Some(json!({"publishAt": at(1)}))).await;
    ok(&admin, "PATCH", &one, Some(json!({"title": "Second"}))).await;
    let later = at(2);
    ok(&admin, "PUT", &schedule, Some(json!({"publishAt": later}))).await;
    assert_eq!(
        jobs(&pool, &id).await,
        [job("publish", "cancelled"), job("publish", "queued")]
    );
    // A missing key leaves its side alone; null cancels it.
    let off = at(3);
    let both = ok(&admin, "PUT", &schedule, Some(json!({"unpublishAt": off}))).await;
    assert_eq!(both, json!({"publishAt": later, "unpublishAt": off}));
    let res = ok(&admin, "PUT", &schedule, Some(json!({"unpublishAt": null}))).await;
    assert_eq!(res, json!({"publishAt": later, "unpublishAt": null}));

    let _worker = worker(&pool).await;
    run_due(&pool).await;
    assert_eq!(
        ok(&anon, "GET", &one, None).await["title"],
        "Second",
        "the later snapshot"
    );

    // DELETE cancels both sides.
    ok(
        &admin,
        "PUT",
        &schedule,
        Some(json!({"publishAt": at(1), "unpublishAt": at(2)})),
    )
    .await;
    let res = call(&admin, "DELETE", &schedule, None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_eq!(
        ok(&admin, "GET", &schedule, None).await,
        json!({"publishAt": null, "unpublishAt": null})
    );
    let states = jobs(&pool, &id).await;
    assert!(states.iter().all(|(_, s, _)| s != "queued"), "{states:?}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn scheduled_unpublish(pool: PgPool) {
    let admin = blog(&pool).await;
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    let _worker = worker(&pool).await;
    let id = post(&admin, "Live").await;
    let one = format!("/api/posts/{id}");
    ok(&admin, "POST", &format!("{one}/publish"), None).await;
    ok(
        &admin,
        "PUT",
        &format!("{one}/schedule"),
        Some(json!({"unpublishAt": at(1)})),
    )
    .await;
    assert_eq!(ok(&anon, "GET", &one, None).await["title"], "Live");
    run_due(&pool).await;
    assert_eq!(jobs(&pool, &id).await, [job("unpublish", "done")]);
    assert_problem(&call(&anon, "GET", &one, None).await, 404);
    let draft = ok(&admin, "GET", &format!("{one}?draft=true"), None).await;
    assert_eq!(draft["title"], "Live");
    assert_eq!(draft["status"], "draft");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_global_can_be_scheduled(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(
            json!({"slug": "site", "kind": "global", "versions": {"drafts": true},
                    "fields": [{"name": "name", "type": "text"}]}),
        ),
    )
    .await;
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    let _worker = worker(&pool).await;
    ok(
        &admin,
        "PATCH",
        "/api/globals/site",
        Some(json!({"name": "Soon"})),
    )
    .await;
    let when = at(1);
    ok(
        &admin,
        "PUT",
        "/api/globals/site/schedule",
        Some(json!({"publishAt": when})),
    )
    .await;
    assert_eq!(
        ok(&admin, "GET", "/api/globals/site/schedule", None).await["publishAt"],
        when
    );
    run_due(&pool).await;
    assert_eq!(
        ok(&anon, "GET", "/api/globals/site", None).await["name"],
        "Soon"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn demoted_scheduler_job_fails(pool: PgPool) {
    let admin = blog(&pool).await;
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    add_user(&pool, "editor@example.com", "editor").await;
    let editor = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "editor@example.com",
    )
    .await;
    let _worker = worker(&pool).await;

    // Scheduled by an Editor who is an Author by the time it runs.
    let id = post(&admin, "Demoted").await;
    let one = format!("/api/posts/{id}");
    ok(
        &editor,
        "PUT",
        &format!("{one}/schedule"),
        Some(json!({"publishAt": at(1)})),
    )
    .await;
    sqlx::query("UPDATE accounts SET role = 'author' WHERE email = 'editor@example.com'")
        .execute(&pool)
        .await
        .unwrap();
    run_due(&pool).await;
    let ran = jobs(&pool, &id).await;
    assert_eq!(
        (ran[0].0.as_str(), ran[0].1.as_str()),
        ("publish", "failed")
    );
    assert!(
        ran[0].2.as_deref().unwrap().contains("permission"),
        "{ran:?}"
    );
    assert_problem(&call(&anon, "GET", &one, None).await, 404);

    // Scheduled with a key that's revoked by the time it runs.
    sqlx::query("UPDATE accounts SET role = 'editor' WHERE email = 'editor@example.com'")
        .execute(&pool)
        .await
        .unwrap();
    let key = ok(
        &editor,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "k", "scopes": ["posts:publish"]})),
    )
    .await["key"]
        .as_str()
        .unwrap()
        .to_owned();
    let id = post(&admin, "Revoked").await;
    let one = format!("/api/posts/{id}");
    let res = with_key(
        &editor,
        &key,
        "PUT",
        &format!("{one}/schedule"),
        json!({"publishAt": at(1)}),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(
        res.json,
        json!({"id": id}),
        "a publish-only key reads nothing back"
    );
    sqlx::query("UPDATE api_keys SET revoked_at = now()")
        .execute(&pool)
        .await
        .unwrap();
    run_due(&pool).await;
    let ran = jobs(&pool, &id).await;
    assert_eq!(
        (ran[0].0.as_str(), ran[0].1.as_str()),
        ("publish", "failed")
    );
    assert!(ran[0].2.as_deref().unwrap().contains("revoked"), "{ran:?}");
    assert_problem(&call(&anon, "GET", &one, None).await, 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_draft_that_no_longer_validates_fails_its_job(pool: PgPool) {
    let admin = blog(&pool).await;
    let _worker = worker(&pool).await;
    let id = post(&admin, "Fine").await;
    let one = format!("/api/posts/{id}");
    ok(
        &admin,
        "PUT",
        &format!("{one}/schedule"),
        Some(json!({"publishAt": at(1)})),
    )
    .await;
    // The held snapshot loses its required title, as a schema change could leave it.
    sqlx::query("UPDATE versions SET data = data - 'title' WHERE document_id = $1")
        .bind(id.parse::<Uuid>().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    run_due(&pool).await;
    let ran = jobs(&pool, &id).await;
    assert_eq!(ran[0].1, "failed");
    assert!(ran[0].2.as_deref().unwrap().contains("title"), "{ran:?}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn schedule_needs_publish_right(pool: PgPool) {
    let admin = blog(&pool).await;
    add_user(&pool, "author@example.com", "author").await;
    let author = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "author@example.com",
    )
    .await;
    let id = ok(
        &author,
        "POST",
        "/api/posts",
        Some(json!({"title": "Mine"})),
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let schedule = format!("/api/posts/{id}/schedule");
    let body = json!({"publishAt": at(1)});
    assert_problem(&call(&author, "PUT", &schedule, Some(body)).await, 403);
    // Refused before anything about the body.
    let bad = json!({"publishAt": "whenever", "other": 1});
    assert_problem(&call(&author, "PUT", &schedule, Some(bad)).await, 403);
    assert_problem(&call(&author, "DELETE", &schedule, None).await, 403);
    // Reading it takes readDrafts, which an Author has for their own.
    assert_eq!(
        ok(&author, "GET", &schedule, None).await,
        json!({"publishAt": null, "unpublishAt": null})
    );

    for (body, key) in [
        (json!({"publishAt": at(-1)}), "publishAt"),
        (
            json!({"unpublishAt": at(24 * 366 * 10 + 48)}),
            "unpublishAt",
        ),
        (json!({"publishAt": "tomorrow"}), "publishAt"),
        (json!({"unpublishAt": 5}), "unpublishAt"),
    ] {
        let res = call(&admin, "PUT", &schedule, Some(body.clone())).await;
        assert_problem(&res, 422);
        assert_eq!(res.json["errors"][0]["path"], key, "{body}: {}", res.json);
    }
    let res = call(&admin, "PUT", &schedule, Some(json!({"publish": at(1)}))).await;
    assert_problem(&res, 400);
    // A draft that wouldn't validate can't be scheduled.
    let empty = ok(&admin, "POST", "/api/posts", Some(json!({}))).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let res = call(
        &admin,
        "PUT",
        &format!("/api/posts/{empty}/schedule"),
        Some(json!({"publishAt": at(1)})),
    )
    .await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "title", "{}", res.json);
    assert!(jobs(&pool, &empty).await.is_empty());
    assert!(jobs(&pool, &id).await.is_empty());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_manual_publish_cancels_the_scheduled_one(pool: PgPool) {
    let admin = blog(&pool).await;
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    let _worker = worker(&pool).await;
    let (id, batched) = (post(&admin, "Old").await, post(&admin, "Old").await);
    for id in [&id, &batched] {
        let one = format!("/api/posts/{id}");
        ok(
            &admin,
            "PUT",
            &format!("{one}/schedule"),
            Some(json!({"publishAt": at(1)})),
        )
        .await;
        ok(&admin, "PATCH", &one, Some(json!({"title": "New"}))).await;
    }
    ok(&admin, "POST", &format!("/api/posts/{id}/publish"), None).await;
    let batch = json!({"documents": [{"collection": "posts", "id": batched}]});
    ok(&admin, "POST", "/api/publish-batch", Some(batch)).await;

    run_due(&pool).await;
    for id in [&id, &batched] {
        assert_eq!(jobs(&pool, id).await, [job("publish", "cancelled")]);
        let live = ok(&anon, "GET", &format!("/api/posts/{id}"), None).await;
        assert_eq!(live["title"], "New", "the manual publish stays live");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_manual_unpublish_cancels_the_schedule(pool: PgPool) {
    let admin = blog(&pool).await;
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    let _worker = worker(&pool).await;
    // One with only a publish scheduled, so that it stays down shows the job was cancelled.
    let (id, both) = (post(&admin, "Live").await, post(&admin, "Live").await);
    for (id, schedule) in [
        (&id, json!({"publishAt": at(1)})),
        (&both, json!({"publishAt": at(1), "unpublishAt": at(2)})),
    ] {
        let one = format!("/api/posts/{id}");
        ok(&admin, "POST", &format!("{one}/publish"), None).await;
        ok(&admin, "PUT", &format!("{one}/schedule"), Some(schedule)).await;
        ok(&admin, "POST", &format!("{one}/unpublish"), None).await;
    }

    run_due(&pool).await;
    assert_eq!(jobs(&pool, &id).await, [job("publish", "cancelled")]);
    assert_eq!(
        jobs(&pool, &both).await,
        [job("publish", "cancelled"), job("unpublish", "cancelled")]
    );
    for id in [&id, &both] {
        let one = format!("/api/posts/{id}");
        assert_problem(&call(&anon, "GET", &one, None).await, 404);
        let draft = ok(&admin, "GET", &format!("{one}?draft=true"), None).await;
        assert_eq!(draft["status"], "draft");
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_publish_that_skips_as_unchanged_still_cancels_the_scheduled_one(pool: PgPool) {
    let admin = blog(&pool).await;
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    let _worker = worker(&pool).await;
    let id = post(&admin, "A").await;
    let one = format!("/api/posts/{id}");
    ok(&admin, "POST", &format!("{one}/publish"), None).await;
    ok(&admin, "PATCH", &one, Some(json!({"title": "B"}))).await;
    ok(
        &admin,
        "PUT",
        &format!("{one}/schedule"),
        Some(json!({"publishAt": at(1)})),
    )
    .await;
    ok(&admin, "PATCH", &one, Some(json!({"title": "A"}))).await;
    let skip = json!({"skipUnchanged": true});
    ok(&admin, "POST", &format!("{one}/publish"), Some(skip)).await;

    run_due(&pool).await;
    assert_eq!(jobs(&pool, &id).await, [job("publish", "cancelled")]);
    assert_eq!(ok(&anon, "GET", &one, None).await["title"], "A");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_manual_publish_cancels_a_scheduled_one_already_running(pool: PgPool) {
    let admin = blog(&pool).await;
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    let id = post(&admin, "Old").await;
    let one = format!("/api/posts/{id}");
    ok(
        &admin,
        "PUT",
        &format!("{one}/schedule"),
        Some(json!({"publishAt": at(1)})),
    )
    .await;
    ok(&admin, "PATCH", &one, Some(json!({"title": "New"}))).await;
    let pause = tachyon_api::pause_next_scheduled(id.parse().unwrap());
    sqlx::query("UPDATE jobs SET run_at = now() WHERE kind = 'publish'")
        .execute(&pool)
        .await
        .unwrap();
    let _worker = worker(&pool).await;
    // Claimed, its snapshot read, and not yet holding the document's lock.
    pause.reached().await;
    ok(&admin, "POST", &format!("{one}/publish"), None).await;
    pause.resume();

    run_due(&pool).await;
    assert_eq!(jobs(&pool, &id).await, [job("publish", "cancelled")]);
    assert_eq!(ok(&anon, "GET", &one, None).await["title"], "New");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_unpublish_with_nothing_live_finishes(pool: PgPool) {
    let admin = blog(&pool).await;
    let _worker = worker(&pool).await;
    let id = post(&admin, "Draft").await;
    let one = format!("/api/posts/{id}");
    ok(
        &admin,
        "PUT",
        &format!("{one}/schedule"),
        Some(json!({"unpublishAt": at(1)})),
    )
    .await;

    run_due(&pool).await;
    assert_eq!(jobs(&pool, &id).await, [job("unpublish", "done")]);
    let draft = ok(&admin, "GET", &format!("{one}?draft=true"), None).await;
    assert_eq!(draft["status"], "draft");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_manual_publish_keeps_the_scheduled_unpublish(pool: PgPool) {
    let admin = blog(&pool).await;
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    let _worker = worker(&pool).await;
    let id = post(&admin, "Live").await;
    let one = format!("/api/posts/{id}");
    ok(
        &admin,
        "PUT",
        &format!("{one}/schedule"),
        Some(json!({"publishAt": at(1), "unpublishAt": at(2)})),
    )
    .await;
    ok(&admin, "POST", &format!("{one}/publish"), None).await;
    assert_eq!(
        ok(&admin, "GET", &format!("{one}/schedule"), None).await["publishAt"],
        Value::Null
    );

    run_due(&pool).await;
    assert_eq!(
        jobs(&pool, &id).await,
        [job("publish", "cancelled"), job("unpublish", "done")]
    );
    assert_problem(&call(&anon, "GET", &one, None).await, 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_unpublish_must_come_after_the_publish(pool: PgPool) {
    let admin = blog(&pool).await;
    let id = post(&admin, "Post").await;
    let schedule = format!("/api/posts/{id}/schedule");
    let same = at(2);
    for body in [
        json!({"publishAt": at(2), "unpublishAt": at(1)}),
        json!({"publishAt": same, "unpublishAt": same}),
    ] {
        let res = call(&admin, "PUT", &schedule, Some(body.clone())).await;
        assert_problem(&res, 422);
        assert_eq!(res.json["errors"][0]["path"], "unpublishAt", "{body}");
        assert_eq!(res.json["errors"][0]["message"], "must be after publishAt");
    }
    // Judged against the side already stored, either way round.
    ok(&admin, "PUT", &schedule, Some(json!({"publishAt": at(2)}))).await;
    let res = call(
        &admin,
        "PUT",
        &schedule,
        Some(json!({"unpublishAt": at(1)})),
    )
    .await;
    assert_problem(&res, 422);
    ok(
        &admin,
        "PUT",
        &schedule,
        Some(json!({"publishAt": null, "unpublishAt": at(1)})),
    )
    .await;
    // Only the publish was sent, so it's the one named.
    let res = call(&admin, "PUT", &schedule, Some(json!({"publishAt": at(3)}))).await;
    assert_problem(&res, 422);
    assert_eq!(res.json["errors"][0]["path"], "publishAt", "{}", res.json);
    assert_eq!(
        res.json["errors"][0]["message"],
        "must be before unpublishAt"
    );
    assert_eq!(
        jobs(&pool, &id).await,
        [job("publish", "cancelled"), job("unpublish", "queued")]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn trashing_cancels_schedule(pool: PgPool) {
    let admin = blog(&pool).await;
    let id = post(&admin, "Doomed").await;
    let one = format!("/api/posts/{id}");
    ok(&admin, "POST", &format!("{one}/publish"), None).await;
    ok(
        &admin,
        "PUT",
        &format!("{one}/schedule"),
        Some(json!({"publishAt": at(1), "unpublishAt": at(2)})),
    )
    .await;
    let res = call(&admin, "DELETE", &one, None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_eq!(
        jobs(&pool, &id).await,
        [job("publish", "cancelled"), job("unpublish", "cancelled")]
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn turning_drafts_off_cancels_schedule(pool: PgPool) {
    let admin = blog(&pool).await;
    let id = post(&admin, "Live").await;
    let one = format!("/api/posts/{id}");
    ok(&admin, "POST", &format!("{one}/publish"), None).await;
    ok(
        &admin,
        "PUT",
        &format!("{one}/schedule"),
        Some(json!({"publishAt": at(1), "unpublishAt": at(2)})),
    )
    .await;
    // Nothing pending in the draft, so drafts may go, and with them what's scheduled.
    let schema = json!({"slug": "posts", "versions": {"maxVersions": 2}, "fields": [
        {"name": "title", "type": "text", "required": true},
        {"name": "slug", "type": "slug"},
        {"name": "author", "type": "relationship", "relationTo": "authors"}
    ]});
    ok(
        &admin,
        "PUT",
        "/api/admin/collections/posts",
        Some(json!({"schema": schema})),
    )
    .await;
    assert_eq!(
        jobs(&pool, &id).await,
        [job("publish", "cancelled"), job("unpublish", "cancelled")]
    );
}

/// `id`'s one job failed, with a reason containing `why`.
async fn failed_with(pool: &PgPool, id: &str, why: &str) {
    let ran = jobs(pool, id).await;
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert_eq!(ran[0].1, "failed", "{ran:?}");
    assert!(ran[0].2.as_deref().unwrap().contains(why), "{ran:?}");
}

async fn new_key(app: &Router, scopes: &[&str]) -> (String, String) {
    let key = ok(
        app,
        "POST",
        "/api/auth/keys",
        Some(json!({"name": "k", "scopes": scopes})),
    )
    .await;
    (
        key["id"].as_str().unwrap().to_owned(),
        key["key"].as_str().unwrap().to_owned(),
    )
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_scheduler_who_lost_their_rights_fails_the_job(pool: PgPool) {
    let admin = blog(&pool).await;
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    let editor_id = add_user(&pool, "editor@example.com", "editor").await;
    let editor = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "editor@example.com",
    )
    .await;
    let _worker = worker(&pool).await;
    let schedule = async |key: &str, id: &str| {
        let res = with_key(
            &editor,
            key,
            "PUT",
            &format!("/api/posts/{id}/schedule"),
            json!({"publishAt": at(1)}),
        )
        .await;
        assert_eq!(res.status, 200, "{}", res.json);
    };

    // A key whose scopes no longer reach publishing.
    let (_, rescoped) = new_key(&editor, &["posts:publish"]).await;
    let a = post(&admin, "Rescoped").await;
    schedule(&rescoped, &a).await;
    sqlx::query("UPDATE api_keys SET scopes = '{posts:read}'")
        .execute(&pool)
        .await
        .unwrap();
    // A key rotated since: the old one is revoked (Ruling T7-1).
    let (old, rotated) = new_key(&editor, &["posts:publish"]).await;
    let b = post(&admin, "Rotated").await;
    schedule(&rotated, &b).await;
    ok(
        &editor,
        "POST",
        &format!("/api/auth/keys/{old}/rotate"),
        None,
    )
    .await;
    run_due(&pool).await;
    failed_with(&pool, &a, "can't publish it now").await;
    failed_with(&pool, &b, "revoked").await;

    // A user removed since.
    let c = post(&admin, "Removed").await;
    ok(
        &editor,
        "PUT",
        &format!("/api/posts/{c}/schedule"),
        Some(json!({"publishAt": at(1)})),
    )
    .await;
    let res = call(&admin, "DELETE", &format!("/api/users/{editor_id}"), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    run_due(&pool).await;
    failed_with(&pool, &c, "was removed").await;
    for id in [a, b, c] {
        assert_problem(
            &call(&anon, "GET", &format!("/api/posts/{id}"), None).await,
            404,
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_hidden_document_and_a_deleted_one_fail_for_their_own_reasons(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(json!({"slug": "notes", "versions": {"drafts": true},
                    "access": {"read": {"title": {"not_equals": "Hidden"}}},
                    "fields": [{"name": "title", "type": "text"}]})),
    )
    .await;
    add_user(&pool, "editor@example.com", "editor").await;
    let editor = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "editor@example.com",
    )
    .await;
    let _worker = worker(&pool).await;
    let mut ids = Vec::new();
    for title in ["Fine", "Gone"] {
        let id = ok(&admin, "POST", "/api/notes", Some(json!({"title": title}))).await["id"]
            .as_str()
            .unwrap()
            .to_owned();
        ok(
            &editor,
            "PUT",
            &format!("/api/notes/{id}/schedule"),
            Some(json!({"publishAt": at(1)})),
        )
        .await;
        ids.push(id);
    }
    // The Editor can no longer read the first; the second is gone without its jobs being
    // cancelled, as a trash would.
    let first = format!("/api/notes/{}", ids[0]);
    ok(&admin, "PATCH", &first, Some(json!({"title": "Hidden"}))).await;
    sqlx::query("UPDATE documents SET deleted_at = now() WHERE id = $1")
        .bind(ids[1].parse::<Uuid>().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    run_due(&pool).await;
    failed_with(&pool, &ids[0], "can no longer read it").await;
    failed_with(&pool, &ids[1], "document deleted").await;
    let draft = ok(&admin, "GET", &format!("{first}?draft=true"), None).await;
    assert_eq!(draft["status"], "draft", "nothing was published");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_snapshot_checks_links_and_unique_values_when_it_runs(pool: PgPool) {
    let admin = blog(&pool).await;
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    let _worker = worker(&pool).await;
    // Links to an author who's only a draft when it runs.
    let author = ok(&admin, "POST", "/api/authors", Some(json!({"name": "D"}))).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let linked = ok(
        &admin,
        "POST",
        "/api/posts",
        Some(json!({"title": "Linked", "author": author})),
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // Shares a slug with a post published since it was scheduled.
    let twin = ok(
        &admin,
        "POST",
        "/api/posts",
        Some(json!({"title": "Twin", "slug": "same"})),
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    for id in [&linked, &twin] {
        ok(
            &admin,
            "PUT",
            &format!("/api/posts/{id}/schedule"),
            Some(json!({"publishAt": at(1)})),
        )
        .await;
    }
    let first = ok(
        &admin,
        "POST",
        "/api/posts",
        Some(json!({"title": "First", "slug": "same"})),
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    ok(&admin, "POST", &format!("/api/posts/{first}/publish"), None).await;
    run_due(&pool).await;
    failed_with(&pool, &linked, "author").await;
    failed_with(&pool, &twin, "slug: must be unique").await;
    for id in [linked, twin] {
        assert_problem(
            &call(&anon, "GET", &format!("/api/posts/{id}"), None).await,
            404,
        );
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_failed_publish_stores_no_submitted_value(pool: PgPool) {
    // One in a unique value that clashes, one in a value that fails validation.
    const CANARY: &str = "canary-7f3a";
    const TITLE: &str = "canary-title-9b2e";
    let admin = blog(&pool).await;
    let _worker = worker(&pool).await;
    let create = async |body: Value| {
        ok(&admin, "POST", "/api/posts", Some(body)).await["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let twin = create(json!({"title": "Twin", "slug": CANARY})).await;
    let bad = create(json!({"title": "Bad"})).await;
    for id in [&twin, &bad] {
        ok(
            &admin,
            "PUT",
            &format!("/api/posts/{id}/schedule"),
            Some(json!({"publishAt": at(1)})),
        )
        .await;
    }
    // The snapshot's title stops being text, as a write since could never leave it.
    sqlx::query("UPDATE versions SET data = data || jsonb_build_object('title', jsonb_build_array($1::text)) WHERE document_id = $2")
        .bind(TITLE)
        .bind(bad.parse::<Uuid>().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    let first = create(json!({"title": "First", "slug": CANARY})).await;
    ok(&admin, "POST", &format!("/api/posts/{first}/publish"), None).await;
    run_due(&pool).await;
    for (id, path) in [(&twin, "slug"), (&bad, "title")] {
        let (state, code, result, last_error): (
            String,
            Option<String>,
            Option<Value>,
            Option<String>,
        ) = sqlx::query_as(
            "SELECT state, error_code, result, last_error FROM jobs WHERE document_id = $1",
        )
        .bind(id.parse::<Uuid>().unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(state, "failed");
        assert_eq!(code.as_deref(), Some("invalid"));
        let result = result.expect("a failed publish keeps its problem");
        assert_eq!(result["status"], 422, "{result}");
        assert_eq!(result["problem"]["errors"][0]["path"], path, "{result}");
        let last_error = last_error.unwrap();
        for canary in [CANARY, TITLE] {
            assert!(!result.to_string().contains(canary), "{result}");
            assert!(!last_error.contains(canary), "{last_error}");
        }
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_clash_enqueue_cant_retry_past_is_a_409(pool: PgPool) {
    let admin = blog(&pool).await;
    let id = post(&admin, "Busy").await;
    // Every insert clashes, as if more schedulers than enqueue retries for got in first.
    sqlx::raw_sql(
        "CREATE FUNCTION clash() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
             RAISE unique_violation USING CONSTRAINT = 'jobs_one_pending';
         END $$;
         CREATE TRIGGER clash BEFORE INSERT ON jobs FOR EACH ROW EXECUTE FUNCTION clash();",
    )
    .execute(&pool)
    .await
    .unwrap();
    let res = call(
        &admin,
        "PUT",
        &format!("/api/posts/{id}/schedule"),
        Some(json!({"publishAt": at(1)})),
    )
    .await;
    assert_problem(&res, 409);
    assert_eq!(
        res.json["detail"],
        "the schedule changed at the same time; try again"
    );
    let versions: i64 = sqlx::query_scalar("SELECT count(*) FROM versions WHERE document_id = $1")
        .bind(id.parse::<Uuid>().unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(versions, 1, "the snapshot rolled back with it");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn another_authors_schedule_reads_as_missing(pool: PgPool) {
    let _admin = blog(&pool).await;
    let mut authors = Vec::new();
    for email in ["one@example.com", "two@example.com"] {
        add_user(&pool, email, "author").await;
        authors.push(signed_in(tachyon_api::router(pool.clone()).await.unwrap(), email).await);
    }
    let theirs = ok(
        &authors[0],
        "POST",
        "/api/posts",
        Some(json!({"title": "Mine"})),
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut answers = Vec::new();
    for id in [theirs, Uuid::now_v7().to_string()] {
        let res = call(
            &authors[1],
            "GET",
            &format!("/api/posts/{id}/schedule"),
            None,
        )
        .await;
        assert_problem(&res, 404);
        answers.push((res.json["title"].clone(), res.json.get("detail").cloned()));
    }
    assert_eq!(answers[0], answers[1]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_global_refuses_its_schedule_with_a_403(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(
            json!({"slug": "site", "kind": "global", "versions": {"drafts": true},
                    "access": {"readDrafts": {"name": "Open"}},
                    "fields": [{"name": "name", "type": "text"}]}),
        ),
    )
    .await;
    add_user(&pool, "editor@example.com", "editor").await;
    let editor = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "editor@example.com",
    )
    .await;
    let uri = "/api/globals/site/schedule";
    // Never saved: refused, as when the rule fails.
    assert_problem(&call(&editor, "GET", uri, None).await, 403);
    ok(
        &admin,
        "PATCH",
        "/api/globals/site",
        Some(json!({"name": "Shut"})),
    )
    .await;
    assert_problem(&call(&editor, "GET", uri, None).await, 403);
    ok(
        &admin,
        "PATCH",
        "/api/globals/site",
        Some(json!({"name": "Open"})),
    )
    .await;
    ok(&editor, "GET", uri, None).await;
}

/// A draft holding a link its field no longer allows, stored before the field narrowed, is
/// scheduled and published as a publish now would publish it: the link stays, and one to a
/// document never published fails the job, as it would fail the publish.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_link_stored_before_its_field_narrowed_is_published_on_time(pool: PgPool) {
    let admin = blog(&pool).await;
    let pages = |to: Value| {
        json!({"slug": "pages", "versions": {"drafts": true}, "fields": [
            {"name": "body", "type": "richText", "relationTo": to}
        ]})
    };
    let collections = "/api/admin/collections";
    ok(
        &admin,
        "POST",
        collections,
        Some(pages(json!(["posts", "authors"]))),
    )
    .await;
    let author = ok(&admin, "POST", "/api/authors", Some(json!({"name": "A"}))).await;
    let author = author["id"].as_str().unwrap().to_owned();
    ok(
        &admin,
        "POST",
        &format!("/api/authors/{author}/publish"),
        None,
    )
    .await;
    let body = json!({"type": "doc", "content": [
        {"type": "relationship", "attrs": {"relationTo": "authors", "value": author}}
    ]});
    let page = ok(&admin, "POST", "/api/pages", Some(json!({ "body": body }))).await;
    let id = page["id"].as_str().unwrap().to_owned();
    let unpublished = ok(&admin, "POST", "/api/authors", Some(json!({"name": "U"}))).await;
    let linked = json!({"type": "doc", "content": [
        {"type": "relationship", "attrs": {"relationTo": "authors", "value": unpublished["id"]}}
    ]});
    let page = ok(
        &admin,
        "POST",
        "/api/pages",
        Some(json!({ "body": linked })),
    )
    .await;
    let early = page["id"].as_str().unwrap().to_owned();
    let narrowed = json!({"schema": pages(json!(["posts"])), "confirm": true});
    ok(
        &admin,
        "PUT",
        &format!("{collections}/pages"),
        Some(narrowed),
    )
    .await;
    // Started now, so it runs the job under the narrowed field.
    let _worker = worker(&pool).await;
    let one = format!("/api/pages/{id}");
    for page in [&id, &early] {
        ok(
            &admin,
            "PUT",
            &format!("/api/pages/{page}/schedule"),
            Some(json!({"publishAt": at(1)})),
        )
        .await;
    }
    run_due(&pool).await;
    assert_eq!(jobs(&pool, &id).await, [job("publish", "done")]);
    let failed = jobs(&pool, &early).await;
    assert_eq!(failed[0].1, "failed", "{failed:?}");
    assert_eq!(
        failed[0].2.as_deref(),
        Some(format!("body.content.0.attrs.value: {MISSING_LINK}").as_str())
    );
    let live = ok(&admin, "GET", &format!("{one}?depth=0"), None).await;
    assert_eq!(live["status"], "published");
    assert_eq!(live["body"], body);
}

/// A scheduled publish judges links as a publish does (#329), on the snapshot taken when
/// it was scheduled: a link the scheduler can't read that was in the draft then goes live
/// with it if its target is live, fails the job as a missing link if not, and goes live
/// even if the draft has dropped it since.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_scheduled_publish_keeps_a_hidden_link_in_its_snapshot(pool: PgPool) {
    let admin = blog(&pool).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(json!({"slug": "secrets", "versions": {"drafts": true},
                    "access": {"read": {"role": "admin"}},
                    "fields": [{"name": "name", "type": "text"}]})),
    )
    .await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(
            json!({"slug": "notes", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "secret", "type": "relationship", "relationTo": "secrets"}
            ]}),
        ),
    )
    .await;
    add_user(&pool, "editor@example.com", "editor").await;
    let editor = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "editor@example.com",
    )
    .await;
    let _worker = worker(&pool).await;
    let made = async |slug: &str, body: Value| {
        ok(&admin, "POST", &format!("/api/{slug}"), Some(body)).await["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let live = made("secrets", json!({"name": "L"})).await;
    ok(
        &admin,
        "POST",
        &format!("/api/secrets/{live}/publish"),
        None,
    )
    .await;
    let unpublished = made("secrets", json!({"name": "D"})).await;
    let kept = made("notes", json!({"title": "Kept", "secret": live})).await;
    let refused = made("notes", json!({"title": "Refused", "secret": unpublished})).await;
    let dropped = made("notes", json!({"title": "Dropped", "secret": live})).await;
    for id in [&kept, &refused, &dropped] {
        ok(
            &editor,
            "PUT",
            &format!("/api/notes/{id}/schedule"),
            Some(json!({"publishAt": at(1)})),
        )
        .await;
    }
    // Taken out of the draft after scheduling: the snapshot still holds it.
    let body = json!({"secret": null});
    ok(
        &admin,
        "PATCH",
        &format!("/api/notes/{dropped}"),
        Some(body),
    )
    .await;
    run_due(&pool).await;

    assert_eq!(jobs(&pool, &kept).await, [job("publish", "done")]);
    assert_eq!(jobs(&pool, &dropped).await, [job("publish", "done")]);
    failed_with(&pool, &refused, MISSING_LINK).await;
    for id in [&kept, &dropped] {
        let note = ok(&admin, "GET", &format!("/api/notes/{id}?depth=0"), None).await;
        assert_eq!(note["secret"], json!(live), "{note}");
    }
    let draft = ok(
        &admin,
        "GET",
        &format!("/api/notes/{dropped}?draft=true"),
        None,
    )
    .await;
    assert_eq!(draft["secret"], Value::Null, "{draft}");
    let res = call(&admin, "GET", &format!("/api/notes/{refused}"), None).await;
    assert_problem(&res, 404);
}

/// Where a draft read of post `id` says it stands.
async fn state(admin: &Router, id: &str) -> String {
    let doc = ok(admin, "GET", &format!("/api/posts/{id}?draft=true"), None).await;
    doc["status"].as_str().unwrap().to_owned()
}

/// The posts `where[_status]` finds as `state` among the drafts, checked against the count.
async fn listed_as(admin: &Router, state: &str) -> Vec<String> {
    let uri = format!("/api/posts?draft=true&count=true&where[_status][equals]={state}");
    let list = ok(admin, "GET", &uri, None).await;
    let ids: Vec<String> = list["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            assert_eq!(d["status"], state, "{d}");
            d["id"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(list["totalDocs"], ids.len(), "{state}: {list}");
    ids
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_scheduled_draft_reads_as_scheduled_until_its_job_publishes_it(pool: PgPool) {
    let admin = blog(&pool).await;
    let id = post(&admin, "Soon").await;
    let one = format!("/api/posts/{id}");
    let schedule = format!("{one}/schedule");
    ok(&admin, "PUT", &schedule, Some(json!({"publishAt": at(1)}))).await;
    assert_eq!(state(&admin, &id).await, "scheduled");
    assert_eq!(
        listed_as(&admin, "scheduled").await,
        std::slice::from_ref(&id)
    );
    assert!(listed_as(&admin, "draft").await.is_empty());
    // A draft save, its answer included, a new time and an unpublish time keep it so.
    let saved = ok(&admin, "PATCH", &one, Some(json!({"title": "Sooner"}))).await;
    assert_eq!(saved["status"], "scheduled");
    ok(&admin, "PUT", &schedule, Some(json!({"publishAt": at(2)}))).await;
    assert_eq!(state(&admin, &id).await, "scheduled");
    ok(
        &admin,
        "PUT",
        &schedule,
        Some(json!({"unpublishAt": at(3)})),
    )
    .await;
    assert_eq!(state(&admin, &id).await, "scheduled");

    let _worker = worker(&pool).await;
    ok(&admin, "PUT", &schedule, Some(json!({"unpublishAt": null}))).await;
    run_due(&pool).await;
    let ran = jobs(&pool, &id).await;
    assert!(ran.contains(&job("publish", "done")), "{ran:?}");
    assert_eq!(state(&admin, &id).await, "published");
    assert_eq!(listed_as(&admin, "published").await, [id]);
    assert!(listed_as(&admin, "scheduled").await.is_empty());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn cancelling_or_publishing_by_hand_ends_scheduled(pool: PgPool) {
    let admin = blog(&pool).await;
    let ids = [
        post(&admin, "Deleted").await,
        post(&admin, "Nulled").await,
        post(&admin, "Published").await,
        post(&admin, "Batched").await,
    ];
    for id in &ids {
        let schedule = format!("/api/posts/{id}/schedule");
        ok(&admin, "PUT", &schedule, Some(json!({"publishAt": at(1)}))).await;
    }
    assert_eq!(listed_as(&admin, "scheduled").await.len(), 4);
    let schedule = |id: &str| format!("/api/posts/{id}/schedule");
    let res = call(&admin, "DELETE", &schedule(&ids[0]), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    let body = Some(json!({"publishAt": null}));
    ok(&admin, "PUT", &schedule(&ids[1]), body).await;
    let uri = format!("/api/posts/{}/publish", ids[2]);
    assert_eq!(ok(&admin, "POST", &uri, None).await["status"], "published");
    let batch = json!({"documents": [{"collection": "posts", "id": ids[3]}]});
    ok(&admin, "POST", "/api/publish-batch", Some(batch)).await;

    for (id, expected) in ids.iter().zip(["draft", "draft", "published", "published"]) {
        assert_eq!(state(&admin, id).await, expected, "{id}");
    }
    assert!(listed_as(&admin, "scheduled").await.is_empty());
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_failed_job_or_the_trash_leaves_a_draft(pool: PgPool) {
    let admin = blog(&pool).await;
    let _worker = worker(&pool).await;
    let (failing, trashed) = (post(&admin, "Fails").await, post(&admin, "Trashed").await);
    for id in [&failing, &trashed] {
        let schedule = format!("/api/posts/{id}/schedule");
        ok(&admin, "PUT", &schedule, Some(json!({"publishAt": at(1)}))).await;
    }
    sqlx::query("UPDATE versions SET data = data - 'title' WHERE document_id = $1")
        .bind(failing.parse::<Uuid>().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    let res = call(&admin, "DELETE", &format!("/api/posts/{trashed}"), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    run_due(&pool).await;
    failed_with(&pool, &failing, "title").await;
    assert_eq!(state(&admin, &failing).await, "draft");

    let uri = "/api/posts/trash?where[_status][equals]=draft";
    let trash = ok(&admin, "GET", uri, None).await;
    assert_eq!(trash["docs"][0]["id"], trashed.as_str(), "{trash}");
    let restore = format!("/api/posts/trash/{trashed}/restore");
    ok(&admin, "POST", &restore, None).await;
    assert_eq!(state(&admin, &trashed).await, "draft");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_live_post_with_an_update_scheduled_stays_published(pool: PgPool) {
    let admin = blog(&pool).await;
    let id = post(&admin, "Live").await;
    let one = format!("/api/posts/{id}");
    ok(&admin, "POST", &format!("{one}/publish"), None).await;
    ok(&admin, "PATCH", &one, Some(json!({"title": "Update"}))).await;
    let schedule = format!("{one}/schedule");
    ok(&admin, "PUT", &schedule, Some(json!({"publishAt": at(1)}))).await;
    assert_eq!(state(&admin, &id).await, "published");
    assert!(listed_as(&admin, "scheduled").await.is_empty());
    // Taken down by hand, the schedule goes with it.
    ok(&admin, "POST", &format!("{one}/unpublish"), None).await;
    assert_eq!(state(&admin, &id).await, "draft");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_publish_running_now_still_reads_as_scheduled(pool: PgPool) {
    let admin = blog(&pool).await;
    let id = post(&admin, "Running").await;
    let schedule = format!("/api/posts/{id}/schedule");
    ok(&admin, "PUT", &schedule, Some(json!({"publishAt": at(1)}))).await;
    let pause = tachyon_api::pause_next_scheduled(id.parse().unwrap());
    sqlx::query("UPDATE jobs SET run_at = now() WHERE kind = 'publish'")
        .execute(&pool)
        .await
        .unwrap();
    let _worker = worker(&pool).await;
    // Claimed, and not yet holding the document's lock.
    pause.reached().await;
    assert_eq!(jobs(&pool, &id).await, [job("publish", "running")]);
    assert_eq!(state(&admin, &id).await, "scheduled");
    assert_eq!(
        listed_as(&admin, "scheduled").await,
        std::slice::from_ref(&id)
    );
    pause.resume();
    run_due(&pool).await;
    assert_eq!(state(&admin, &id).await, "published");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_publish_queued_again_to_retry_stays_scheduled(pool: PgPool) {
    let admin = blog(&pool).await;
    let id = post(&admin, "Retried").await;
    let schedule = format!("/api/posts/{id}/schedule");
    ok(&admin, "PUT", &schedule, Some(json!({"publishAt": at(1)}))).await;
    sqlx::query("UPDATE jobs SET run_at = now() WHERE kind = 'publish'")
        .execute(&pool)
        .await
        .unwrap();
    // As a worker would: claimed, then a fault worth trying again.
    let lease = Duration::from_secs(60);
    let claimed = tachyon_db::jobs::claim(&pool, lease, &tachyon_db::jobs::Retention::default())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.kind, "publish");
    assert_eq!(state(&admin, &id).await, "scheduled");
    tachyon_db::jobs::fail(&pool, &claimed, "the database blinked", "fault", true)
        .await
        .unwrap();
    let ran = jobs(&pool, &id).await;
    assert_eq!(ran[0].1, "queued", "{ran:?}");
    assert_eq!(state(&admin, &id).await, "scheduled");
    assert_eq!(listed_as(&admin, "scheduled").await, [id]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_scheduled_draft_reads_as_scheduled_through_joins_and_links(pool: PgPool) {
    let admin = blog(&pool).await;
    let authors = json!({"slug": "authors", "versions": {"drafts": true}, "fields": [
        {"name": "name", "type": "text"},
        {"name": "posts", "type": "join", "collection": "posts", "on": "author"}
    ]});
    let body = Some(json!({"schema": authors}));
    ok(&admin, "PUT", "/api/admin/collections/authors", body).await;
    let ann = ok(&admin, "POST", "/api/authors", Some(json!({"name": "Ann"}))).await;
    let ann = ann["id"].as_str().unwrap().to_owned();
    let (soon, draft) = (post(&admin, "Soon").await, post(&admin, "Draft").await);
    for id in [&soon, &draft] {
        let one = format!("/api/posts/{id}");
        ok(&admin, "PATCH", &one, Some(json!({"author": ann}))).await;
    }
    for uri in [
        format!("/api/posts/{soon}/schedule"),
        format!("/api/authors/{ann}/schedule"),
    ] {
        ok(&admin, "PUT", &uri, Some(json!({"publishAt": at(1)}))).await;
    }

    // A join reads each post's state, and filters on it.
    let joined = |q: &str| format!("/api/authors/{ann}?draft=true&joins[posts][sort]=title{q}");
    let author = ok(&admin, "GET", &joined(""), None).await;
    let states: Vec<_> = author["posts"]["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (d["title"].clone(), d["status"].clone()))
        .collect();
    assert_eq!(
        states,
        [
            (json!("Draft"), json!("draft")),
            (json!("Soon"), json!("scheduled"))
        ],
        "{author}"
    );
    let q = "&joins[posts][where][_status][equals]=scheduled";
    let author = ok(&admin, "GET", &joined(q), None).await;
    assert_eq!(
        author["posts"]["docs"].as_array().unwrap().len(),
        1,
        "{author}"
    );
    assert_eq!(author["posts"]["docs"][0]["id"], soon.as_str());

    // A link populated from a draft reads its target's state too.
    let uri = format!("/api/posts/{draft}?draft=true&depth=1");
    let read = ok(&admin, "GET", &uri, None).await;
    assert_eq!(read["author"]["status"], "scheduled", "{read}");
}

/// Another worker takes a scheduled publish over after this run claimed it and before it
/// locks the document: the run publishes nothing, and leaves the job as the taker has it.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_scheduled_publish_taken_over_leaves_the_job_to_the_taker(pool: PgPool) {
    let admin = blog(&pool).await;
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    let id = post(&admin, "Taken").await;
    let one = format!("/api/posts/{id}");
    ok(
        &admin,
        "PUT",
        &format!("{one}/schedule"),
        Some(json!({"publishAt": at(1)})),
    )
    .await;
    let pause = tachyon_api::pause_next_scheduled(id.parse().unwrap());
    let job: Uuid =
        sqlx::query_scalar("UPDATE jobs SET run_at = now() WHERE kind = 'publish' RETURNING id")
            .fetch_one(&pool)
            .await
            .unwrap();
    let running = tachyon_api::RunningJobs::default();
    let options = tachyon_api::Options {
        jobs: tachyon_api::JobsConfig {
            workers: 1,
            running: running.clone(),
            ..Default::default()
        },
        ..Default::default()
    };
    let _worker = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    pause.reached().await;
    let attempt = common::take_over(&pool, job).await;
    pause.resume();
    common::until_runs_end(&running).await;
    assert_eq!(
        common::job_row(&pool, job).await,
        ("running".to_owned(), attempt, None)
    );
    assert_problem(&call(&anon, "GET", &one, None).await, 404);
}

/// A scheduled publish runs on a document someone is editing: jobs never check locks.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_scheduled_publish_lands_on_a_held_document(pool: PgPool) {
    let admin = blog(&pool).await;
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    let _worker = worker(&pool).await;
    let id = post(&admin, "Held").await;
    let one = format!("/api/posts/{id}");
    ok(&admin, "POST", &format!("{one}/lock"), None).await;
    ok(
        &admin,
        "PUT",
        &format!("{one}/schedule"),
        Some(json!({"publishAt": at(1)})),
    )
    .await;
    run_due(&pool).await;
    assert_eq!(jobs(&pool, &id).await, [job("publish", "done")]);
    assert_eq!(ok(&anon, "GET", &one, None).await["title"], "Held");
}

/// Signed in as a new `role` account, `email`.
async fn as_role(pool: &PgPool, email: &str, role: &str) -> Router {
    add_user(pool, email, role).await;
    signed_in(tachyon_api::router(pool.clone()).await.unwrap(), email).await
}

/// `who`'s new post `title`, its ID.
async fn post_by(who: &Router, title: &str) -> String {
    let doc = ok(who, "POST", "/api/posts", Some(json!({"title": title}))).await;
    doc["id"].as_str().unwrap().to_owned()
}

async fn schedule(admin: &Router, id: &str, body: Value) {
    ok(
        admin,
        "PUT",
        &format!("/api/posts/{id}/schedule"),
        Some(body),
    )
    .await;
}

/// The rows of a list answer, by ID.
fn rows(list: &Value) -> Vec<(String, Value)> {
    list["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (d["id"].as_str().unwrap().to_owned(), d.clone()))
        .collect()
}

fn row<'a>(rows: &'a [(String, Value)], id: &str) -> &'a Value {
    &rows.iter().find(|(i, _)| i == id).expect(id).1
}

fn ids(list: &Value) -> Vec<String> {
    rows(list).into_iter().map(|(id, _)| id).collect()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn rows_carry_their_scheduled_times(pool: PgPool) {
    let admin = blog(&pool).await;
    let editor = as_role(&pool, "editor@example.com", "editor").await;
    let [a, b, c] = [
        post(&admin, "A").await,
        post(&admin, "B").await,
        post(&admin, "C").await,
    ];
    let (pa, pb, ub) = (at(48), at(24), at(72));
    schedule(&admin, &a, json!({"publishAt": pa})).await;
    schedule(&admin, &b, json!({"publishAt": pb, "unpublishAt": ub})).await;
    let list = rows(&ok(&editor, "GET", "/api/posts?draft=true", None).await);
    assert_eq!(row(&list, &a)["_scheduled"], json!({"publishAt": pa}));
    assert_eq!(
        row(&list, &b)["_scheduled"],
        json!({"publishAt": pb, "unpublishAt": ub})
    );
    assert!(row(&list, &c).get("_scheduled").is_none());
    let one = ok(&editor, "GET", &format!("/api/posts/{b}?draft=true"), None).await;
    assert_eq!(
        one["_scheduled"],
        json!({"publishAt": pb, "unpublishAt": ub})
    );
    let one = ok(&editor, "GET", &format!("/api/posts/{c}?draft=true"), None).await;
    assert!(one.get("_scheduled").is_none(), "{one}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn scheduled_times_show_only_where_the_draft_is_readable(pool: PgPool) {
    let admin = blog(&pool).await;
    let author = as_role(&pool, "author@example.com", "author").await;
    let editor = as_role(&pool, "editor@example.com", "editor").await;
    let viewer = as_role(&pool, "viewer@example.com", "viewer").await;
    let mine = post_by(&author, "Mine").await;
    let theirs = post_by(&editor, "Theirs").await;
    for id in [&mine, &theirs] {
        ok(&admin, "POST", &format!("/api/posts/{id}/publish"), None).await;
        schedule(&admin, id, json!({"unpublishAt": at(24)})).await;
    }
    // Theirs is published, so the author lists it as that: a fallback row.
    let list = rows(&ok(&author, "GET", "/api/posts?draft=true", None).await);
    assert!(row(&list, &mine).get("_scheduled").is_some());
    assert_eq!(row(&list, &theirs)["_draftHidden"], true);
    assert!(row(&list, &theirs).get("_scheduled").is_none());
    // A select keeps both: neither is a field it can name.
    let uri = "/api/posts?draft=true&select[title]=true";
    let list = rows(&ok(&author, "GET", uri, None).await);
    assert!(row(&list, &mine).get("_scheduled").is_some());
    assert_eq!(row(&list, &theirs)["_draftHidden"], true);
    assert!(row(&list, &theirs).get("_scheduled").is_none());
    let list = rows(&ok(&author, "GET", "/api/posts", None).await);
    assert!(row(&list, &mine).get("_scheduled").is_some());
    assert!(row(&list, &theirs).get("_scheduled").is_none());
    let one = ok(&author, "GET", &format!("/api/posts/{theirs}"), None).await;
    assert!(one.get("_scheduled").is_none(), "{one}");

    let list = rows(&ok(&viewer, "GET", "/api/posts", None).await);
    assert_eq!(list.len(), 2);
    assert!(list.iter().all(|(_, d)| d.get("_scheduled").is_none()));
    let one = ok(&viewer, "GET", &format!("/api/posts/{mine}"), None).await;
    assert!(one.get("_scheduled").is_none(), "{one}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn scheduled_never_rides_on_a_populated_document(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    for (slug, extra) in [
        ("authors", json!([])),
        (
            "posts",
            json!([{"name": "author", "type": "relationship", "relationTo": "authors"}]),
        ),
    ] {
        let mut fields = vec![json!({"name": "name", "type": "text"})];
        fields.extend(extra.as_array().unwrap().iter().cloned());
        ok(
            &admin,
            "POST",
            "/api/admin/collections",
            Some(json!({"slug": slug, "versions": {"drafts": true}, "fields": fields})),
        )
        .await;
    }
    let author = ok(&admin, "POST", "/api/authors", Some(json!({"name": "A"}))).await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    ok(
        &admin,
        "PUT",
        &format!("/api/authors/{author}/schedule"),
        Some(json!({"publishAt": at(5)})),
    )
    .await;
    let p = ok(
        &admin,
        "POST",
        "/api/posts",
        Some(json!({"name": "P", "author": author})),
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let list = ok(&admin, "GET", "/api/posts?draft=true&depth=1", None).await;
    let linked = &list["docs"][0]["author"];
    assert_eq!(linked["id"], author.as_str(), "{list}");
    assert!(linked.get("_scheduled").is_none(), "{linked}");
    let one = ok(&admin, "GET", &format!("/api/posts/{p}?draft=true"), None).await;
    assert!(one["author"].get("_scheduled").is_none(), "{one}");
    let own = ok(
        &admin,
        "GET",
        &format!("/api/authors/{author}?draft=true"),
        None,
    )
    .await;
    assert!(own.get("_scheduled").is_some(), "{own}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn select_never_hides_scheduled(pool: PgPool) {
    let admin = blog(&pool).await;
    let id = post(&admin, "A").await;
    let when = at(3);
    schedule(&admin, &id, json!({"publishAt": when})).await;
    let select = "select[title]=true";
    let list = ok(
        &admin,
        "GET",
        &format!("/api/posts?draft=true&{select}"),
        None,
    )
    .await;
    assert_eq!(list["docs"][0]["_scheduled"], json!({"publishAt": when}));
    assert!(list["docs"][0].get("slug").is_none(), "{list}");
    let one = ok(
        &admin,
        "GET",
        &format!("/api/posts/{id}?draft=true&{select}"),
        None,
    )
    .await;
    assert_eq!(one["_scheduled"], json!({"publishAt": when}));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn publish_at_sorts_soonest_first_unscheduled_last(pool: PgPool) {
    let admin = blog(&pool).await;
    let [a, b, c] = [
        post(&admin, "A").await,
        post(&admin, "B").await,
        post(&admin, "C").await,
    ];
    schedule(&admin, &a, json!({"publishAt": at(48)})).await;
    schedule(&admin, &b, json!({"publishAt": at(24)})).await;
    let up = ok(&admin, "GET", "/api/posts?draft=true&sort=_publishAt", None).await;
    assert_eq!(ids(&up), [b.clone(), a.clone(), c.clone()]);
    let down = ok(
        &admin,
        "GET",
        "/api/posts?draft=true&sort=-_publishAt",
        None,
    )
    .await;
    assert_eq!(ids(&down), [a.clone(), b.clone(), c.clone()]);
    // Paged by number, in the same order.
    let second = ok(
        &admin,
        "GET",
        "/api/posts?draft=true&sort=_publishAt&limit=1&page=2",
        None,
    )
    .await;
    assert_eq!(ids(&second), [a]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn publish_at_hides_others_pending_order(pool: PgPool) {
    let admin = blog(&pool).await;
    let author = as_role(&pool, "author@example.com", "author").await;
    let editor = as_role(&pool, "editor@example.com", "editor").await;
    let mine = post_by(&author, "Mine").await;
    let theirs = post_by(&editor, "Theirs").await;
    let plain = post(&admin, "Plain").await;
    for id in [&mine, &theirs, &plain] {
        ok(&admin, "POST", &format!("/api/posts/{id}/publish"), None).await;
    }
    schedule(&admin, &mine, json!({"publishAt": at(48)})).await;
    schedule(&admin, &theirs, json!({"publishAt": at(1)})).await;
    // Theirs sorts as unscheduled: after mine, among the rest newest first.
    let expected = [mine.clone(), plain.clone(), theirs.clone()];
    for uri in [
        "/api/posts?draft=true&sort=_publishAt",
        "/api/posts?sort=_publishAt",
    ] {
        assert_eq!(ids(&ok(&author, "GET", uri, None).await), expected, "{uri}");
    }
    // The editor reads every draft: theirs first.
    let all = ok(&editor, "GET", "/api/posts?sort=_publishAt", None).await;
    assert_eq!(ids(&all), [theirs, mine, plain]);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn publish_at_needs_read_drafts(pool: PgPool) {
    let admin = blog(&pool).await;
    let viewer = as_role(&pool, "viewer@example.com", "viewer").await;
    post(&admin, "A").await;
    for sort in ["_publishAt", "-_publishAt"] {
        let res = call(&viewer, "GET", &format!("/api/posts?sort={sort}"), None).await;
        assert_problem(&res, 400);
        assert_eq!(
            res.json["detail"],
            "sorting by `_publishAt` needs permission to read drafts"
        );
    }
    // The trash never sorts by it.
    let res = call(&admin, "GET", "/api/posts/trash?sort=_publishAt", None).await;
    assert_problem(&res, 400);
    assert_eq!(res.json["detail"], "sort: unknown field `_publishAt`");
}

/// `_status` filters naming `scheduled` are written apart from the others, to start from
/// the pending publishes: every form still picks the rows whose `status` says so.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn status_filters_agree_with_each_rows_status(pool: PgPool) {
    let admin = blog(&pool).await;
    let [draft, scheduled, live, live_update] = [
        post(&admin, "Draft").await,
        post(&admin, "Scheduled").await,
        post(&admin, "Live").await,
        post(&admin, "Live, update scheduled").await,
    ];
    for id in [&live, &live_update] {
        ok(&admin, "POST", &format!("/api/posts/{id}/publish"), None).await;
    }
    for id in [&scheduled, &live_update] {
        schedule(&admin, id, json!({"publishAt": at(5)})).await;
    }
    let all = rows(&ok(&admin, "GET", "/api/posts?draft=true", None).await);
    let status = |id: &str| row(&all, id)["status"].as_str().unwrap().to_owned();
    assert_eq!(
        [&draft, &scheduled, &live, &live_update].map(|id| status(id)),
        ["draft", "scheduled", "published", "published"]
    );
    let lists: [(&str, &[&str]); 7] = [
        ("[equals]=scheduled", &["scheduled"]),
        ("[equals]=draft", &["draft"]),
        ("[not_equals]=scheduled", &["draft", "published"]),
        ("[in]=scheduled", &["scheduled"]),
        ("[in]=draft,scheduled", &["draft", "scheduled"]),
        ("[in]=published,scheduled", &["published", "scheduled"]),
        ("[in]=draft,published", &["draft", "published"]),
    ];
    for (cond, keep) in lists {
        for read in ["draft=true&", ""] {
            let uri = format!("/api/posts?{read}where[_status]{cond}");
            let mut got = ids(&ok(&admin, "GET", &uri, None).await);
            got.sort();
            let listed = rows(&ok(&admin, "GET", &format!("/api/posts?{read}"), None).await);
            let mut want: Vec<String> = (listed.iter())
                .filter(|(_, d)| keep.contains(&d["status"].as_str().unwrap()))
                .map(|(id, _)| id.clone())
                .collect();
            want.sort();
            assert_eq!(got, want, "{uri}");
        }
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn publish_at_pages_by_number_only(pool: PgPool) {
    let admin = blog(&pool).await;
    post(&admin, "A").await;
    post(&admin, "B").await;
    let first = ok(&admin, "GET", "/api/posts?draft=true&limit=1", None).await;
    let cursor = first["nextCursor"].as_str().unwrap().to_owned();
    let res = call(
        &admin,
        "GET",
        &format!("/api/posts?draft=true&sort=_publishAt&limit=1&after={cursor}"),
        None,
    )
    .await;
    assert_problem(&res, 400);
    let page = ok(
        &admin,
        "GET",
        "/api/posts?draft=true&sort=_publishAt&limit=1",
        None,
    )
    .await;
    assert_eq!(page["hasNextPage"], true);
    assert!(page.get("nextCursor").is_none(), "{page}");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn scheduled_is_read_only(pool: PgPool) {
    let admin = blog(&pool).await;
    let id = post(&admin, "A").await;
    let one = format!("/api/posts/{id}");
    let nope = call(&admin, "PATCH", &one, Some(json!({"_nope": 1}))).await;
    let res = call(
        &admin,
        "PATCH",
        &one,
        Some(json!({"_scheduled": {"publishAt": at(2)}})),
    )
    .await;
    assert_eq!(res.status, nope.status, "{}", res.json);
    assert_eq!(res.json["code"], nope.json["code"], "{}", res.json);
    assert!(jobs(&pool, &id).await.is_empty());
}
/// A scheduled publish runs as whoever scheduled it, and judges the snapshot's links with
/// their rights: a link to a draft never published, in a field the Editor who scheduled it
/// can neither read nor write, goes live as it is, as their own publish would let it. The
/// same link in a field they write but can't read is judged, and so is the hidden field
/// when the Admin, who reads it, schedules the publish.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_scheduled_publish_judges_links_with_the_schedulers_rights(pool: PgPool) {
    let admin = blog(&pool).await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        Some(
            json!({"slug": "notes", "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "hidden", "type": "relationship", "relationTo": "authors",
                 "access": {"read": false}},
                {"name": "writeOnly", "type": "relationship", "relationTo": "authors",
                 "access": {"read": false, "update": true}}
            ]}),
        ),
    )
    .await;
    add_user(&pool, "editor@example.com", "editor").await;
    let editor = signed_in(
        tachyon_api::router(pool.clone()).await.unwrap(),
        "editor@example.com",
    )
    .await;
    let _worker = worker(&pool).await;
    let made = async |slug: &str, body: Value| {
        ok(&admin, "POST", &format!("/api/{slug}"), Some(body)).await["id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let unpublished = made("authors", json!({"name": "D"})).await;
    let kept = made("notes", json!({"title": "K", "hidden": unpublished})).await;
    let judged = made("notes", json!({"title": "J", "writeOnly": unpublished})).await;
    let by_admin = made("notes", json!({"title": "A", "hidden": unpublished})).await;
    for (app, id) in [(&editor, &kept), (&editor, &judged), (&admin, &by_admin)] {
        ok(
            app,
            "PUT",
            &format!("/api/notes/{id}/schedule"),
            Some(json!({"publishAt": at(1)})),
        )
        .await;
    }
    run_due(&pool).await;

    assert_eq!(jobs(&pool, &kept).await, [job("publish", "done")]);
    let note = ok(&admin, "GET", &format!("/api/notes/{kept}?depth=0"), None).await;
    assert_eq!(note["hidden"], json!(unpublished), "{note}");
    // The Editor's refusal is about a field they can't read, so it doesn't say why.
    failed_with(&pool, &judged, tachyon_core::validate::HIDDEN_ERRORS).await;
    failed_with(&pool, &by_admin, MISSING_LINK).await;
    for id in [&judged, &by_admin] {
        let res = call(&admin, "GET", &format!("/api/notes/{id}"), None).await;
        assert_problem(&res, 404);
    }
}
