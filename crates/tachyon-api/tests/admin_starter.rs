//! The admin's starters (`admin/src/lib/setup/blog.json`, `business.json` and `docs.json`)
//! are applied through `POST /api/admin/collections`, one entry at a time, as the admin
//! applies them. Checking them here keeps each a schema the server takes, so none can rot.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use axum::Router;
use common::{ADMIN, PASSWORD, png, send, signed_in, upload};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{Options, UploadsConfig};
use tachyon_core::{CollectionSchema, explain_parse_error};
use tachyon_media::storage::{StorageConfig, Storages};

/// A starter's entries, in the order the admin sends them.
fn starter(file: &str) -> Vec<Value> {
    let path = format!(
        "{}/../../admin/src/lib/setup/{file}",
        env!("CARGO_MANIFEST_DIR")
    );
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let bundle: Value = serde_json::from_str(&text).unwrap();
    bundle["collections"]
        .as_array()
        .expect("`tachyon schema export` format: a \"collections\" list")
        .clone()
}

/// A starter's slugs.
fn slugs(file: &str) -> BTreeSet<String> {
    starter(file)
        .iter()
        .map(|e| e["slug"].as_str().unwrap().to_owned())
        .collect()
}

/// Sends each of a starter's entries, in order, expecting each made.
async fn apply(app: &Router, file: &str) {
    for entry in starter(file) {
        let res = send(
            app,
            "POST",
            "/api/admin/collections",
            Some(&entry.to_string()),
        )
        .await;
        assert_eq!(res.status, 201, "{}: {}", entry["slug"], res.json);
    }
}

/// Uploads an image to `media` and answers its id.
async fn image(app: &Router) -> String {
    let file = upload(
        app,
        "POST",
        "/api/media",
        Some(&png(4, 3)),
        "sunrise.png",
        Some(&json!({"alt": "The sun over the hills"})),
    )
    .await;
    assert_eq!(file.status, 201, "{}", file.json);
    file.json["id"].as_str().unwrap().to_owned()
}

/// Publishes a draft document.
async fn publish(app: &Router, collection: &str, doc: &Value) {
    let uri = format!("/api/{collection}/{}/publish", doc["id"].as_str().unwrap());
    let res = send(app, "POST", &uri, None).await;
    assert!(
        res.status.is_success(),
        "publish {collection}: {}",
        res.json
    );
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
fn the_starters_parse_as_schema_files() {
    // Each before anything that links to it.
    let orders: [(&str, &[&str]); 3] = [
        (
            "blog.json",
            &["media", "categories", "pages", "posts", "site"],
        ),
        (
            "business.json",
            &[
                "media",
                "hero",
                "cta",
                "services",
                "team",
                "testimonials",
                "pages",
                "site",
                "navigation",
            ],
        ),
        (
            "docs.json",
            &["media", "sections", "docs", "site", "docs_nav"],
        ),
    ];
    for (file, order) in orders {
        let entries = starter(file);
        let slugs: Vec<&str> = entries
            .iter()
            .map(|e| e["slug"].as_str().unwrap())
            .collect();
        assert_eq!(slugs, order, "{file}");
        for item in &entries {
            parses(item);
        }
    }
}

/// As `tachyon schema apply` reads a file: option types, then unknown keys refused.
fn parses(item: &Value) {
    CollectionSchema::check_option_types(item).unwrap();
    let schema = CollectionSchema::deserialize(item)
        .unwrap_or_else(|e| panic!("{}", explain_parse_error(item, &e)));
    schema.reject_unknown_options(item).unwrap();
    schema.check().unwrap();
    // What the server stores and `tachyon schema export` writes reads back the same.
    let exported = schema.to_compact_json();
    assert_eq!(CollectionSchema::deserialize(&exported).unwrap(), schema);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_blog_starter_applies_to_a_fresh_database(pool: PgPool) {
    let base = tempfile::tempdir().unwrap();
    let app = admin(&pool, base.path()).await;
    apply(&app, "blog.json").await;

    let image = image(&app).await;
    let category = ok(&app, "POST", "/api/categories", json!({"title": "News"})).await;
    assert_eq!(category["slug"], "news");
    let page = ok(&app, "POST", "/api/pages", json!({"title": "About"})).await;
    publish(&app, "pages", &page).await;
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
    publish(&app, "posts", &post).await;
    let id = post["id"].as_str().unwrap();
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

/// The admin skips a 409 with code `taken` and goes on, so every entry of a starter applied
/// again must answer that, not 422.
async fn applying_again_is_taken_for_every_entry(pool: PgPool, file: &str) {
    let base = tempfile::tempdir().unwrap();
    let app = admin(&pool, base.path()).await;
    apply(&app, file).await;
    for entry in starter(file) {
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

// One database each: the starters share slugs, so they can't be applied side by side.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn applying_the_blog_starter_again_is_a_conflict_for_every_entry(pool: PgPool) {
    applying_again_is_taken_for_every_entry(pool, "blog.json").await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn applying_the_business_starter_again_is_a_conflict_for_every_entry(pool: PgPool) {
    applying_again_is_taken_for_every_entry(pool, "business.json").await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn applying_the_docs_starter_again_is_a_conflict_for_every_entry(pool: PgPool) {
    applying_again_is_taken_for_every_entry(pool, "docs.json").await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_business_starter_applies_and_takes_a_document_in_each_entry(pool: PgPool) {
    let base = tempfile::tempdir().unwrap();
    let app = admin(&pool, base.path()).await;
    apply(&app, "business.json").await;

    let image = image(&app).await;
    let rich = |text: &str| {
        json!({"type": "doc", "content": [
            {"type": "paragraph", "content": [{"type": "text", "text": text}]}
        ]})
    };
    let service = ok(
        &app,
        "POST",
        "/api/services",
        json!({
            "title": "Garden design",
            "summary": "A plan for your garden.",
            "image": image,
            "description": rich("We draw it, you plant it."),
            "price": "From $40",
        }),
    )
    .await;
    assert_eq!(service["slug"], "garden-design");
    publish(&app, "services", &service).await;
    let member = ok(
        &app,
        "POST",
        "/api/team",
        json!({"name": "Ada", "jobTitle": "Designer", "photo": image, "bio": "Plants.", "order": 1}),
    )
    .await;
    assert_eq!(member["order"], 1);
    let quote = ok(
        &app,
        "POST",
        "/api/testimonials",
        json!({"quote": "Lovely work.", "name": "Grace", "company": "Hopper Ltd", "photo": image}),
    )
    .await;
    let page = ok(
        &app,
        "POST",
        "/api/pages",
        json!({
            "title": "Home",
            "layout": [
                {"blockType": "hero", "heading": "Gardens", "text": "Made for you.", "image": image,
                 "buttonLabel": "See services", "buttonLink": "/services"},
                {"blockType": "text", "content": rich("Welcome.")},
                {"blockType": "features", "heading": "Why us", "items": [
                    {"title": "Local", "text": "Down the road.", "image": image}
                ]},
                {"blockType": "testimonials", "heading": "Said of us", "items": [quote["id"]]},
                {"blockType": "cta", "heading": "Ready?", "text": "Call us.",
                 "buttonLabel": "Contact", "buttonLink": "https://example.com/contact"}
            ],
            "seo": {"title": "Home", "description": "Gardens made for you.", "image": image},
        }),
    )
    .await;
    assert_eq!(page["slug"], "home");
    publish(&app, "pages", &page).await;
    let stored = ok(
        &app,
        "GET",
        &format!("/api/pages/{}?depth=0", page["id"].as_str().unwrap()),
        json!(null),
    )
    .await;
    assert_eq!(stored["layout"].as_array().unwrap().len(), 5);
    assert_eq!(stored["seo"]["title"], "Home");

    let site = ok(
        &app,
        "PATCH",
        "/api/globals/site",
        json!({
            "siteName": "Green Gardens",
            "logo": image,
            "contact": {"email": "hello@example.com", "phone": "01234 567890", "address": "1 High Street"},
            "openingHours": [{"days": "Monday to Friday", "hours": "9am to 5pm"}],
            "social": [{"network": "instagram", "url": "https://instagram.com/example"}],
        }),
    )
    .await;
    assert_eq!(site["siteName"], "Green Gardens");
    let nav = ok(
        &app,
        "PATCH",
        "/api/globals/navigation",
        json!({
            "header": [{"label": "Home", "page": page["id"]}],
            "footer": [{"label": "Home", "page": page["id"]}],
        }),
    )
    .await;
    assert_eq!(nav["header"][0]["label"], "Home");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_docs_starter_applies_and_takes_a_document_in_each_entry(pool: PgPool) {
    let base = tempfile::tempdir().unwrap();
    let app = admin(&pool, base.path()).await;
    apply(&app, "docs.json").await;

    let image = image(&app).await;
    let section = ok(
        &app,
        "POST",
        "/api/sections",
        json!({"title": "Getting started", "description": "The first steps.", "order": 1}),
    )
    .await;
    assert_eq!(section["slug"], "getting-started");
    let intro = ok(
        &app,
        "POST",
        "/api/docs",
        json!({"title": "Introduction", "section": section["id"], "order": 1}),
    )
    .await;
    // A published doc may link only to published docs.
    publish(&app, "docs", &intro).await;
    let content = json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [
            {"type": "text", "text": "Read the "},
            {"type": "text", "text": "introduction", "marks": [{"type": "link", "attrs": {"doc": {"relationTo": "docs", "value": intro["id"]}}}]}
        ]},
        {"type": "upload", "attrs": {"relationTo": "media", "value": image, "fields": {"caption": "The installer"}}},
        {"type": "block", "attrs": {"blockType": "callout", "fields": {"kind": "tip", "text": "Back up first."}}}
    ]});
    let doc = ok(
        &app,
        "POST",
        "/api/docs",
        json!({
            "title": "Install",
            "summary": "Put it on your server.",
            "content": content,
            "section": section["id"],
            "parent": intro["id"],
            "order": 2,
        }),
    )
    .await;
    assert_eq!(doc["slug"], "install");
    publish(&app, "docs", &doc).await;
    let stored = ok(
        &app,
        "GET",
        &format!("/api/docs/{}?depth=0", doc["id"].as_str().unwrap()),
        json!(null),
    )
    .await;
    let nodes = &stored["content"]["content"];
    assert_eq!(nodes[1]["attrs"]["fields"]["caption"], "The installer");
    assert_eq!(nodes[2]["attrs"]["blockType"], "callout");
    assert_eq!(nodes[2]["attrs"]["fields"]["kind"], "tip");
    assert_eq!(nodes[2]["attrs"]["fields"]["text"], "Back up first.");

    let site = ok(
        &app,
        "PATCH",
        "/api/globals/site",
        json!({"siteTitle": "Widget docs", "description": "How to use Widget.", "logo": image}),
    )
    .await;
    assert_eq!(site["siteTitle"], "Widget docs");
    let nav = ok(
        &app,
        "PATCH",
        "/api/globals/docs_nav",
        json!({"header": [{"label": "Install", "link": doc["id"]}]}),
    )
    .await;
    assert_eq!(nav["header"][0]["link"]["id"], doc["id"]);
}

/// The slugs two templates share: what the Content types screen names when it refuses
/// one on a site that already has the other.
#[test]
fn template_clashes_are_pinned() {
    let shared =
        |a: &str, b: &str| -> Vec<String> { slugs(a).intersection(&slugs(b)).cloned().collect() };
    assert_eq!(
        shared("business.json", "blog.json"),
        ["media", "pages", "site"]
    );
    assert_eq!(shared("docs.json", "business.json"), ["media", "site"]);
    assert_eq!(shared("docs.json", "blog.json"), ["media", "site"]);
}
