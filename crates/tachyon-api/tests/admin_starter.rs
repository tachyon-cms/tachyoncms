//! The setup wizard's Blog starter (`admin/src/lib/setup/blog.json`) is applied through
//! `POST /api/admin/collections`, one entry at a time, as the admin applies it. Checking it
//! here keeps it a schema the server takes, so the starter can't rot.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use common::{ADMIN, PASSWORD, png, send, signed_in, upload};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{Options, UploadsConfig};
use tachyon_core::{CollectionSchema, explain_parse_error};
use tachyon_media::storage::{StorageConfig, Storages};

/// The starter's entries, in the order the admin sends them.
fn starter() -> Vec<Value> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../admin/src/lib/setup/blog.json"
    );
    let text = std::fs::read_to_string(path).expect("blog.json is there");
    let bundle: Value = serde_json::from_str(&text).unwrap();
    bundle["collections"]
        .as_array()
        .expect("`tachyon schema export` format: a \"collections\" list")
        .clone()
}

/// An Admin over an API that can store files under `base`.
async fn admin(pool: &PgPool, base: &std::path::Path) -> Router {
    let (temp, root) = (base.join("spool"), base.join("store"));
    std::fs::create_dir_all(&temp).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    let storages = Storages::open(&BTreeMap::from([(
        "default".into(),
        StorageConfig::local(&root),
    )]))
    .unwrap();
    let options = Options {
        uploads: UploadsConfig {
            temp_dir: temp,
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
    signed_in(app, ADMIN).await
}

async fn ok(app: &Router, method: &str, uri: &str, body: Value) -> Value {
    let res = send(app, method, uri, Some(&body.to_string())).await;
    assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    res.json
}

#[test]
fn the_blog_starter_parses_as_a_schema_file() {
    let entries = starter();
    let slugs: Vec<&str> = entries
        .iter()
        .map(|e| e["slug"].as_str().unwrap())
        .collect();
    // Each before anything that links to it.
    assert_eq!(slugs, ["media", "categories", "pages", "posts", "site"]);
    for item in &entries {
        // As `tachyon schema apply` reads a file: option types, then unknown keys refused.
        CollectionSchema::check_option_types(item).unwrap();
        let schema = CollectionSchema::deserialize(item)
            .unwrap_or_else(|e| panic!("{}", explain_parse_error(item, &e)));
        schema.reject_unknown_options(item).unwrap();
        schema.check().unwrap();
        // What the server stores and `tachyon schema export` writes reads back the same.
        let exported = schema.to_compact_json();
        assert_eq!(CollectionSchema::deserialize(&exported).unwrap(), schema);
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_blog_starter_applies_to_a_fresh_database(pool: PgPool) {
    let base = tempfile::tempdir().unwrap();
    let app = admin(&pool, base.path()).await;
    for entry in starter() {
        let res = send(
            &app,
            "POST",
            "/api/admin/collections",
            Some(&entry.to_string()),
        )
        .await;
        assert_eq!(res.status, 201, "{}: {}", entry["slug"], res.json);
    }

    let file = upload(
        &app,
        "POST",
        "/api/media",
        Some(&png(4, 3)),
        "sunrise.png",
        Some(&json!({"alt": "The sun over the hills"})),
    )
    .await;
    assert_eq!(file.status, 201, "{}", file.json);
    let image = file.json["id"].as_str().unwrap().to_owned();
    let category = ok(&app, "POST", "/api/categories", json!({"title": "News"})).await;
    assert_eq!(category["slug"], "news");
    let page = ok(&app, "POST", "/api/pages", json!({"title": "About"})).await;
    let about = format!("/api/pages/{}/publish", page["id"].as_str().unwrap());
    let res = send(&app, "POST", &about, None).await;
    assert!(res.status.is_success(), "publish the page: {}", res.json);
    let content = json!({"type": "doc", "content": [
        {"type": "heading", "attrs": {"level": 2}, "content": [{"type": "text", "text": "Hello"}]},
        {"type": "paragraph", "content": [
            {"type": "text", "text": "Elsewhere", "marks": [{"type": "link", "attrs": {"href": "https://example.com/"}}]},
            {"type": "text", "text": " and "},
            {"type": "text", "text": "about us", "marks": [{"type": "link", "attrs": {"doc": {"relationTo": "pages", "value": page["id"]}}}]}
        ]},
        {"type": "upload", "attrs": {"relationTo": "media", "value": image}}
    ]});
    let post = ok(
        &app,
        "POST",
        "/api/posts",
        json!({
            "title": "Hello world",
            "excerpt": "The first post.",
            "content": content,
            "featuredImage": image,
            "categories": [category["id"]],
        }),
    )
    .await;
    assert_eq!(post["slug"], "hello-world");
    let id = post["id"].as_str().unwrap();
    let res = send(&app, "POST", &format!("/api/posts/{id}/publish"), None).await;
    assert!(res.status.is_success(), "publish: {}", res.json);
    let published = ok(
        &app,
        "GET",
        &format!("/api/posts/{id}?depth=0"),
        json!(null),
    )
    .await;
    assert_eq!(published["status"], "published");
    assert_eq!(published["featuredImage"], image.as_str());

    let site = ok(
        &app,
        "PATCH",
        "/api/globals/site",
        json!({"siteTitle": "My blog", "tagline": "Notes"}),
    )
    .await;
    assert_eq!(site["siteTitle"], "My blog");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn applying_the_blog_starter_again_is_a_conflict_for_every_entry(pool: PgPool) {
    let base = tempfile::tempdir().unwrap();
    let app = admin(&pool, base.path()).await;
    let entries = starter();
    for entry in &entries {
        let res = send(
            &app,
            "POST",
            "/api/admin/collections",
            Some(&entry.to_string()),
        )
        .await;
        assert_eq!(res.status, 201, "{}: {}", entry["slug"], res.json);
    }
    // The admin skips a 409 with code `taken` and goes on, so every entry must answer
    // that, not 422.
    for entry in &entries {
        let res = send(
            &app,
            "POST",
            "/api/admin/collections",
            Some(&entry.to_string()),
        )
        .await;
        assert_eq!(res.status, 409, "{}: {}", entry["slug"], res.json);
        assert_eq!(res.json["code"], "taken", "{}: {}", entry["slug"], res.json);
    }
}
