//! `allow_id_on_create`: a create that sends `id` keeps it when the setting is on and the id
//! isn't taken, and has it ignored when the setting is off.

mod common;

use axum::Router;
use common::{ADMIN, PASSWORD, Res, assert_problem, png, send, signed_in, upload};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_db::{DEFAULT_TENANT, MIGRATOR};
use uuid::Uuid;

const TAKEN: &str = "that id is taken; leave `id` out to get a new one";

/// How long a step of a race test may take before it counts as hung.
const LIMIT: std::time::Duration = std::time::Duration::from_secs(10);

/// `f`'s output, or a failed test if it takes longer than `LIMIT`.
async fn within<T>(what: &str, f: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(LIMIT, f)
        .await
        .unwrap_or_else(|_| panic!("{what} hung"))
}

/// The API with `allow_id_on_create` set as given, set up and signed in as its first Admin,
/// with `posts`, the `settings` global and the `media` upload collection.
async fn admin(pool: &PgPool, on: bool) -> Router {
    let options = tachyon_api::Options {
        allow_id_on_create: on,
        ..Default::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    let body = json!({"email": ADMIN, "name": "Ada", "password": PASSWORD});
    let res = send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "setup: {}", res.json);
    let app = signed_in(app, ADMIN).await;
    for schema in [
        json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]}),
        json!({"slug": "settings", "kind": "global", "fields": [{"name": "name", "type": "text"}]}),
        json!({"slug": "media", "upload": true, "fields": [{"name": "alt", "type": "text"}]}),
    ] {
        let res = post(&app, "/api/admin/collections", schema).await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    app
}

async fn post(app: &Router, uri: &str, body: Value) -> Res {
    send(app, "POST", uri, Some(&body.to_string())).await
}

async fn create_post(app: &Router, id: Option<Uuid>) -> Res {
    let mut body = json!({"title": "Hi"});
    if let Some(id) = id {
        body["id"] = json!(id);
    }
    post(app, "/api/posts", body).await
}

fn id_of(res: &Res) -> Uuid {
    assert_eq!(res.status, 201, "{}", res.json);
    res.json["id"].as_str().unwrap().parse().unwrap()
}

/// The 409 every taken id gets.
fn assert_taken(res: &Res) {
    assert_problem(res, 409);
    assert_eq!(res.json["detail"], TAKEN, "{}", res.json);
}

async fn exists(pool: &PgPool, id: Uuid) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM documents WHERE id = $1)")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A response's body with what differs per request taken out.
fn body_of(res: &Res) -> Value {
    let mut body = res.json.clone();
    body.as_object_mut().unwrap().remove("requestId");
    body
}

async fn collection_id(pool: &PgPool, slug: &str) -> Uuid {
    sqlx::query_scalar("SELECT id FROM collections WHERE slug = $1")
        .bind(slug)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn off_a_sent_id_is_ignored(pool: PgPool) {
    let app = admin(&pool, false).await;
    let sent = Uuid::new_v4();
    let got = id_of(&create_post(&app, Some(sent)).await);
    assert_ne!(got, sent);
    // Malformed or not, it's ignored.
    let res = post(&app, "/api/posts", json!({"title": "Hi", "id": "x"})).await;
    id_of(&res);
    let res = post(&app, "/api/posts", json!({"title": "Hi", "id": 7})).await;
    id_of(&res);
    let user = Uuid::new_v4();
    let body = json!({"id": user, "email": "e@example.com", "name": "Eve", "password": PASSWORD});
    assert_ne!(id_of(&post(&app, "/api/users", body).await), user);
    let file = Uuid::new_v4();
    let payload = json!({"id": file, "alt": "grey"});
    let res = upload(
        &app,
        "POST",
        "/api/media",
        Some(&png(2, 2)),
        "a.png",
        Some(&payload),
    )
    .await;
    assert_ne!(id_of(&res), file);
    // A PATCH still checks it against the document's own.
    let res = send(
        &app,
        "PATCH",
        &format!("/api/posts/{got}"),
        Some(&json!({"id": sent}).to_string()),
    )
    .await;
    assert_problem(&res, 422);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn on_a_sent_id_is_used_in_plain_auth_and_upload_collections(pool: PgPool) {
    let app = admin(&pool, true).await;
    let sent = Uuid::new_v4();
    assert_eq!(id_of(&create_post(&app, Some(sent)).await), sent);
    let res = send(&app, "GET", &format!("/api/posts/{sent}"), None).await;
    assert_eq!(res.status, 200, "{}", res.json);

    let user = Uuid::new_v4();
    let body = json!({"id": user, "email": "e@example.com", "name": "Eve", "password": PASSWORD,
        "role": "editor"});
    assert_eq!(id_of(&post(&app, "/api/users", body).await), user);

    let file = Uuid::new_v4();
    let payload = json!({"id": file, "alt": "grey"});
    let res = upload(
        &app,
        "POST",
        "/api/media",
        Some(&png(2, 2)),
        "a.png",
        Some(&payload),
    )
    .await;
    assert_eq!(id_of(&res), file);

    // A server-made id still works, and a malformed one is refused as any input is.
    id_of(&create_post(&app, None).await);
    let res = post(&app, "/api/posts", json!({"title": "Hi", "id": "x"})).await;
    assert_problem(&res, 422);
    // On the users create, it's told with the other field errors.
    let body = json!({"id": "x", "email": "nope", "name": "Eve", "password": PASSWORD});
    let res = post(&app, "/api/users", body).await;
    assert_problem(&res, 422);
    assert_eq!(
        res.json["errors"],
        json!([{"path": "id", "message": "expected a UUID"},
               {"path": "email", "message": "expected an email address"}])
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_collection_id_is_taken_before_a_globals_first_save_and_the_global_still_saves(
    pool: PgPool,
) {
    let app = admin(&pool, true).await;
    for slug in ["settings", "posts"] {
        let id = collection_id(&pool, slug).await;
        assert_taken(&create_post(&app, Some(id)).await);
    }
    let res = send(
        &app,
        "PATCH",
        "/api/globals/settings",
        Some(&json!({"name": "Site"}).to_string()),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn nil_and_max_are_taken(pool: PgPool) {
    let app = admin(&pool, true).await;
    for id in [Uuid::nil(), Uuid::max()] {
        assert_taken(&create_post(&app, Some(id)).await);
        assert!(!exists(&pool, id).await);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_live_id_in_another_collection_is_taken(pool: PgPool) {
    let app = admin(&pool, true).await;
    let res = upload(&app, "POST", "/api/media", Some(&png(2, 2)), "a.png", None).await;
    let file = id_of(&res);
    assert_taken(&create_post(&app, Some(file)).await);
    let me = send(&app, "GET", "/api/auth/me", None).await;
    let me: Uuid = me.json["id"].as_str().unwrap().parse().unwrap();
    assert_taken(&create_post(&app, Some(me)).await);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_trashed_id_is_taken(pool: PgPool) {
    let app = admin(&pool, true).await;
    let id = id_of(&create_post(&app, None).await);
    let res = send(&app, "DELETE", &format!("/api/posts/{id}"), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_taken(&create_post(&app, Some(id)).await);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_purged_id_is_taken(pool: PgPool) {
    let app = admin(&pool, true).await;
    let id = id_of(&create_post(&app, None).await);
    for uri in [format!("/api/posts/{id}"), format!("/api/posts/trash/{id}")] {
        let res = send(&app, "DELETE", &uri, None).await;
        assert_eq!(res.status, 204, "{}", res.json);
    }
    assert_taken(&create_post(&app, Some(id)).await);
    assert!(!exists(&pool, id).await);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_deleted_collections_document_id_is_taken(pool: PgPool) {
    let app = admin(&pool, true).await;
    let res = post(
        &app,
        "/api/admin/collections",
        json!({"slug": "spare", "fields": [{"name": "x", "type": "text"}]}),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let id = id_of(&post(&app, "/api/spare", json!({"x": "y"})).await);
    // No route deletes a collection with documents yet; the cascade is what's tested.
    sqlx::query("DELETE FROM collections WHERE slug = 'spare'")
        .execute(&pool)
        .await
        .unwrap();
    assert_taken(&create_post(&app, Some(id)).await);
    assert!(!exists(&pool, id).await);
}

/// Whichever commits first, the purged id is never handed out. The row and its
/// `retired_ids` entry commit together, in the purge's transaction, so a create's check
/// before its insert sees one or the other: the row while the purge is open (its delete
/// isn't committed), the retired id once it has committed.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn purge_and_create_racing_never_yield_the_purged_id(pool: PgPool) {
    let app = admin(&pool, true).await;
    let id = id_of(&create_post(&app, None).await);
    let res = send(&app, "DELETE", &format!("/api/posts/{id}"), None).await;
    assert_eq!(res.status, 204, "{}", res.json);

    let pause = tachyon_api::pause_next_purge(id);
    let purging = tokio::spawn({
        let app = app.clone();
        async move { send(&app, "DELETE", &format!("/api/posts/trash/{id}"), None).await }
    });
    pause.reached().await;
    // Deleted, not committed: the check still sees the row, and answers without waiting.
    assert_taken(&within("the create", create_post(&app, Some(id))).await);
    pause.resume();
    assert_eq!(purging.await.unwrap().status, 204);
    assert_taken(&create_post(&app, Some(id)).await);
    assert!(!exists(&pool, id).await);
}

/// A create whose id was free when it checked, and taken before it inserted, is refused
/// after the insert: by the primary key while the other document lives, and by
/// `retired_ids` once it was purged (the insert then goes in; the check after it, a later
/// statement under READ COMMITTED, sees the purge's committed retired id).
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_id_taken_between_the_check_and_the_insert_is_refused(pool: PgPool) {
    let app = admin(&pool, true).await;
    for purge in [false, true] {
        let id = Uuid::new_v4();
        let pause = tachyon_api::pause_next_create(id);
        let creating = tokio::spawn({
            let app = app.clone();
            async move { create_post(&app, Some(id)).await }
        });
        pause.reached().await;
        assert_eq!(id_of(&create_post(&app, Some(id)).await), id);
        if purge {
            for uri in [format!("/api/posts/{id}"), format!("/api/posts/trash/{id}")] {
                assert_eq!(send(&app, "DELETE", &uri, None).await.status, 204);
            }
        }
        pause.resume();
        assert_taken(&creating.await.unwrap());
        assert_eq!(exists(&pool, id).await, !purge);
    }
}

/// A create that passed its check, then met a purge of the same id held after its delete:
/// its insert waits on the deleted row, goes in once the purge commits, and the check after
/// it sees the retired id the purge's trigger wrote.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_create_waiting_on_a_purge_sees_the_retired_id(pool: PgPool) {
    let app = admin(&pool, true).await;
    let id = Uuid::new_v4();
    let held = tachyon_api::pause_next_create(id);
    let creating = tokio::spawn({
        let app = app.clone();
        async move { create_post(&app, Some(id)).await }
    });
    within("the create's check", held.reached()).await;
    // Another create takes the id, and the document goes to the trash.
    assert_eq!(id_of(&create_post(&app, Some(id)).await), id);
    let res = send(&app, "DELETE", &format!("/api/posts/{id}"), None).await;
    assert_eq!(res.status, 204, "{}", res.json);
    let purge = tachyon_api::pause_next_purge(id);
    let purging = tokio::spawn({
        let app = app.clone();
        async move { send(&app, "DELETE", &format!("/api/posts/trash/{id}"), None).await }
    });
    within("the purge's delete", purge.reached()).await;
    held.resume();
    within("the create's insert to wait", wait_for_insert(&pool)).await;
    purge.resume();
    assert_eq!(within("the purge", purging).await.unwrap().status, 204);
    assert_taken(&within("the create", creating).await.unwrap());
    assert!(!exists(&pool, id).await);
}

/// Returns once a document insert in this database is waiting on a lock.
async fn wait_for_insert(pool: &PgPool) {
    loop {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                            WHERE datname = current_database() AND wait_event_type = 'Lock'
                              AND query LIKE 'INSERT INTO documents%')",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if waiting {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn every_taken_case_has_the_same_body(pool: PgPool) {
    let app = admin(&pool, true).await;
    let live = id_of(&create_post(&app, None).await);
    let trashed = id_of(&create_post(&app, None).await);
    let purged = id_of(&create_post(&app, None).await);
    for uri in [
        format!("/api/posts/{trashed}"),
        format!("/api/posts/{purged}"),
        format!("/api/posts/trash/{purged}"),
    ] {
        assert_eq!(send(&app, "DELETE", &uri, None).await.status, 204);
    }
    let global = collection_id(&pool, "settings").await;
    // Live in another collection, and retired when its collection went.
    for slug in ["spare", "gone"] {
        let schema = json!({"slug": slug, "fields": [{"name": "x", "type": "text"}]});
        assert_eq!(
            post(&app, "/api/admin/collections", schema).await.status,
            201
        );
    }
    let elsewhere = id_of(&post(&app, "/api/spare", json!({"x": "y"})).await);
    let cascaded = id_of(&post(&app, "/api/gone", json!({"x": "y"})).await);
    sqlx::query("DELETE FROM collections WHERE slug = 'gone'")
        .execute(&pool)
        .await
        .unwrap();
    let ids = [
        live,
        trashed,
        purged,
        global,
        Uuid::nil(),
        Uuid::max(),
        elsewhere,
        cascaded,
    ];
    let mut bodies = Vec::new();
    for id in ids {
        let res = create_post(&app, Some(id)).await;
        assert_taken(&res);
        bodies.push(body_of(&res));
        // The users create answers alike.
        let body = json!({"id": id, "email": format!("{id}@example.com"),
            "name": "Eve", "password": PASSWORD});
        let res = post(&app, "/api/users", body).await;
        assert_taken(&res);
        bodies.push(body_of(&res));
        // So does an upload.
        let payload = json!({"id": id});
        let res = upload(
            &app,
            "POST",
            "/api/media",
            Some(&png(2, 2)),
            "a.png",
            Some(&payload),
        )
        .await;
        assert_taken(&res);
        bodies.push(body_of(&res));
    }
    assert!(bodies.windows(2).all(|w| w[0] == w[1]), "{bodies:#?}");
    // Each refused upload gave its stored file up.
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM files WHERE state <> 'gone'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(kept, 0);
}

/// A taken id sent with a value another document holds in a unique field: the id is
/// refused first, the same way, whatever took it.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_taken_id_with_a_duplicate_unique_value_is_the_same_409(pool: PgPool) {
    let app = admin(&pool, true).await;
    let schema =
        json!({"slug": "tags", "fields": [{"name": "name", "type": "text", "unique": true}]});
    let res = post(&app, "/api/admin/collections", schema).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let live = id_of(&post(&app, "/api/tags", json!({"name": "rust"})).await);
    let purged = id_of(&post(&app, "/api/tags", json!({"name": "gone"})).await);
    for uri in [
        format!("/api/tags/{purged}"),
        format!("/api/tags/trash/{purged}"),
    ] {
        assert_eq!(send(&app, "DELETE", &uri, None).await.status, 204);
    }
    let global = collection_id(&pool, "settings").await;
    let mut bodies = Vec::new();
    for id in [live, purged, global, Uuid::nil(), Uuid::max()] {
        let res = post(&app, "/api/tags", json!({"id": id, "name": "rust"})).await;
        assert_taken(&res);
        bodies.push(body_of(&res));
    }
    assert!(bodies.windows(2).all(|w| w[0] == w[1]), "{bodies:#?}");
}

/// Setup takes no id, whatever the setting.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn setup_never_takes_a_sent_id(pool: PgPool) {
    let options = tachyon_api::Options {
        allow_id_on_create: true,
        ..Default::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    let sent = Uuid::new_v4();
    let body = json!({"id": sent, "email": ADMIN, "name": "Ada", "password": PASSWORD});
    let res = send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let kept: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM documents WHERE id = $1)")
        .bind(sent)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!kept, "{}", res.json);
}

/// A user removed before `retired_ids` existed, whose id a post still names as its creator.
#[sqlx::test(migrations = false)]
async fn a_seeded_user_id_cant_be_reused(pool: PgPool) {
    // The last migration before `retired_ids`.
    MIGRATOR.run_to(20261203000000, &pool).await.unwrap();
    let posts = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO collections (id, tenant_id, slug, kind, schema)
         VALUES ($1, $2, 'old', 'collection', $3)",
    )
    .bind(posts)
    .bind(DEFAULT_TENANT)
    .bind(json!({"slug": "old", "fields": [{"name": "title", "type": "text"}]}))
    .execute(&pool)
    .await
    .unwrap();
    let [gone, doc] = [Uuid::now_v7(), Uuid::now_v7()];
    for (id, by) in [(gone, None), (doc, Some(gone))] {
        sqlx::query(
            "INSERT INTO documents (id, tenant_id, collection_id, status, published,
                                    published_at, created_by)
             VALUES ($1, $2, $3, 'published', '{}', now(), $4)",
        )
        .bind(id)
        .bind(DEFAULT_TENANT)
        .bind(posts)
        .bind(by)
        .execute(&pool)
        .await
        .unwrap();
    }
    sqlx::query("DELETE FROM documents WHERE id = $1")
        .bind(gone)
        .execute(&pool)
        .await
        .unwrap();
    MIGRATOR.run(&pool).await.unwrap();
    let app = admin(&pool, true).await;
    let body = json!({"id": gone, "email": "e@example.com", "name": "Eve", "password": PASSWORD});
    assert_taken(&post(&app, "/api/users", body).await);
    assert!(!exists(&pool, gone).await);
}
