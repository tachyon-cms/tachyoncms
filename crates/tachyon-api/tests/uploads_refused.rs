//! An upload whose create or update is refused leaves nothing behind: no `files` row and
//! no stored object, at once, without waiting for a cleanup job.

mod common;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use axum::Router;
use common::{ADMIN, PASSWORD, Res, add_user, assert_problem, png, send, signed_in, upload};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{JobsConfig, Options, UploadsConfig};
use tachyon_media::storage::{Storage, StorageConfig, Storages};

/// The API with `allow_id_on_create` on, its uploads stored under `root`, no job workers
/// (so nothing is cleaned up behind the test's back), signed in as its first Admin and as
/// an editor, with `posts` and `media`, an upload collection with a unique `code` and a
/// `locked` field only an admin may write.
async fn admin(pool: &PgPool, temp: &Path, root: &Path) -> (Router, Router) {
    let local = Storage::open("default", &StorageConfig::local(root)).unwrap();
    let storages = Storages(HashMap::from([("default".into(), Arc::new(local))]));
    let options = Options {
        allow_id_on_create: true,
        jobs: JobsConfig {
            workers: 0,
            ..JobsConfig::default()
        },
        uploads: UploadsConfig {
            temp_dir: temp.to_path_buf(),
            storages: Arc::new(storages),
            ..UploadsConfig::default()
        },
        ..Options::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    let body = json!({"email": ADMIN, "name": "Ada", "password": PASSWORD});
    let res = send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "setup: {}", res.json);
    let raw = app;
    let app = signed_in(raw.clone(), ADMIN).await;
    for schema in [
        json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]}),
        json!({"slug": "media", "upload": true, "fields": [
            {"name": "code", "type": "text", "unique": true},
            {"name": "rank", "type": "number", "max": 10},
            {"name": "locked", "type": "text", "access": {"create": false, "update": false}}
        ]}),
    ] {
        let res = send(
            &app,
            "POST",
            "/api/admin/collections",
            Some(&schema.to_string()),
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    add_user(pool, "ed@example.com", "editor").await;
    (app, signed_in(raw, "ed@example.com").await)
}

/// Every object under `dir`, however deep.
fn objects(dir: &Path) -> usize {
    std::fs::read_dir(dir).map_or(0, |entries| {
        entries
            .map(|e| e.unwrap().path())
            .map(|p| if p.is_dir() { objects(&p) } else { 1 })
            .sum()
    })
}

async fn rows(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM files")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn send_file(app: &Router, method: &str, uri: &str, payload: Value) -> Res {
    upload(app, method, uri, Some(&png(2, 2)), "a.png", Some(&payload)).await
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_refused_upload_leaves_no_file_row_or_object(pool: PgPool) {
    let (temp, root) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (app, editor) = admin(&pool, temp.path(), root.path()).await;
    let post = send(&app, "POST", "/api/posts", Some(r#"{"title": "Hi"}"#)).await;
    assert_eq!(post.status, 201, "{}", post.json);
    let kept = send_file(&app, "POST", "/api/media", json!({"code": "a"})).await;
    assert_eq!(kept.status, 201, "{}", kept.json);
    let kept_id = kept.json["id"].as_str().unwrap().to_owned();
    assert_eq!((rows(&pool).await, objects(root.path())), (1, 1));

    let item = format!("/api/media/{kept_id}");
    let refusals = [
        // A taken id.
        (&app, json!({"id": post.json["id"]}), 409),
        // A value another document holds in a unique field.
        (&app, json!({"code": "a"}), 422),
        // An invalid field.
        (&app, json!({"rank": 11}), 422),
        // A field the caller may not write.
        (&editor, json!({"locked": "x"}), 403),
    ];
    let mut left = Vec::new();
    for (caller, payload, status) in refusals {
        let before = (rows(&pool).await, objects(root.path()));
        let res = send_file(caller, "POST", "/api/media", payload.clone()).await;
        assert_problem(&res, status);
        let after = (rows(&pool).await, objects(root.path()));
        if after != before {
            left.push(format!(
                "{payload}: (rows, objects) {before:?} became {after:?}"
            ));
        }
    }

    let other = send_file(&app, "POST", "/api/media", json!({"code": "b"})).await;
    assert_eq!(other.status, 201, "{}", other.json);
    let before = (rows(&pool).await, objects(root.path()));
    let res = send_file(&app, "PATCH", &item, json!({"code": "b"})).await;
    assert_problem(&res, 422);
    let after = (rows(&pool).await, objects(root.path()));
    if after != before {
        left.push(format!(
            "an update: (rows, objects) {before:?} became {after:?}"
        ));
    }
    assert!(left.is_empty(), "{left:#?}");
    let none: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs WHERE kind = 'file_cleanup' AND state = 'queued' AND run_at <= now()")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(none, 0, "nothing is left for a cleanup job");
}
