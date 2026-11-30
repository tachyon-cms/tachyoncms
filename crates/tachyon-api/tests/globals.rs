mod common;

use common::{assert_problem, send};
use serde_json::json;
use sqlx::PgPool;

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn globals_hold_one_document(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let schema = json!({"slug": "settings", "kind": "global", "fields": [
        {"name": "siteName", "type": "text", "required": true},
        {"name": "tagline", "type": "text", "default": "Just launched"}
    ]});
    let res = send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&schema.to_string()),
    )
    .await;
    assert_eq!(res.status, 201);

    let empty = send(&app, "GET", "/api/globals/settings", None).await;
    assert_eq!(empty.status, 200);
    assert_eq!(empty.json, json!({"tagline": "Just launched"}));

    assert_problem(
        &send(&app, "PATCH", "/api/globals/settings", Some("{}")).await,
        422,
    );
    let saved = send(
        &app,
        "PATCH",
        "/api/globals/settings",
        Some(r#"{"siteName": "Tachyon"}"#),
    )
    .await;
    assert_eq!(saved.status, 200, "{}", saved.json);
    assert_eq!(saved.json["tagline"], "Just launched");

    let again = send(
        &app,
        "PATCH",
        "/api/globals/settings",
        Some(r#"{"tagline": "Fast"}"#),
    )
    .await;
    assert_eq!(
        (
            again.json["siteName"].as_str(),
            again.json["tagline"].as_str()
        ),
        (Some("Tachyon"), Some("Fast"))
    );
    assert_eq!(
        again.json["id"], saved.json["id"],
        "always the same document"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn globals_and_collections_dont_mix(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let global = r#"{"slug": "settings", "kind": "global", "fields": []}"#;
    send(&app, "POST", "/api/admin/collections", Some(global)).await;
    send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(r#"{"slug": "posts", "fields": []}"#),
    )
    .await;
    assert_problem(&send(&app, "GET", "/api/settings", None).await, 404);
    assert_problem(&send(&app, "GET", "/api/globals/posts", None).await, 404);
    assert_problem(&send(&app, "GET", "/api/globals/nope", None).await, 404);
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn globals_show_nested_defaults_before_first_save(pool: PgPool) {
    let app = common::admin_app(pool).await;
    let schema = json!({"slug": "settings", "kind": "global", "fields": [
        {"name": "seo", "type": "group", "fields": [
            {"name": "index", "type": "boolean", "default": true}
        ]},
        {"type": "tabs", "tabs": [
            {"name": "footer", "label": "Footer", "fields": [
                {"name": "note", "type": "text", "default": "Made with care"}
            ]}
        ]}
    ]});
    let res = send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&schema.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let empty = send(&app, "GET", "/api/globals/settings", None).await;
    assert_eq!(
        empty.json,
        json!({"seo": {"index": true}, "footer": {"note": "Made with care"}})
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_global_read_at_depth_saves_back_unchanged(pool: PgPool) {
    let app = common::admin_app(pool).await;
    for schema in [
        json!({"slug": "pages", "fields": [{"name": "title", "type": "text"}]}),
        json!({"slug": "settings", "kind": "global", "fields": [
            {"name": "home", "type": "relationship", "relationTo": "pages"}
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
    let page = send(&app, "POST", "/api/pages", Some(r#"{"title": "Home"}"#)).await;
    let home = page.json["id"].clone();
    let body = json!({"home": home}).to_string();
    let first = send(&app, "PATCH", "/api/globals/settings", Some(&body)).await;
    assert_eq!(first.status, 200, "{}", first.json);
    let read = send(&app, "GET", "/api/globals/settings", None).await.json;
    assert_eq!(read["home"]["title"], "Home", "{read}");
    let res = send(
        &app,
        "PATCH",
        "/api/globals/settings",
        Some(&read.to_string()),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    let flat = send(&app, "GET", "/api/globals/settings?depth=0", None).await;
    assert_eq!(flat.json["home"], home);
}

/// A caller who may change a global but not read it learns nothing from its `id` or
/// `createdAt`: a global that was saved and one that never was answer the same.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_global_id_says_nothing_about_whether_it_was_saved(pool: PgPool) {
    let app = common::admin_app(pool.clone()).await;
    let mut ids = Vec::new();
    for slug in ["g1", "g2"] {
        let schema = json!({"slug": slug, "kind": "global",
            "access": {"read": {"shown": true}, "update": {"role": ["admin", "viewer"]}},
            "fields": [{"name": "shown", "type": "checkbox"}, {"name": "t", "type": "text"}]});
        let res = send(
            &app,
            "POST",
            "/api/admin/collections",
            Some(&schema.to_string()),
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.json);
        ids.push(res.json["id"].as_str().unwrap().to_owned());
    }
    let res = send(
        &app,
        "PATCH",
        "/api/globals/g1",
        Some(r#"{"shown": false}"#),
    )
    .await;
    assert_eq!(res.status, 200, "{}", res.json);
    // g1's own creation time, which an admin reads; g2 has none.
    let created = send(&app, "GET", "/api/globals/g1", None).await.json["createdAt"].clone();
    assert!(created.is_string(), "{created}");
    let viewer = common::app_as(&pool, "viewer@example.com", "viewer").await;
    for sent in [
        ids.iter().map(|id| json!({ "id": id })).collect::<Vec<_>>(),
        vec![json!({ "createdAt": created }); 2],
    ] {
        let mut answers = Vec::new();
        for (slug, body) in ["g1", "g2"].into_iter().zip(&sent) {
            let res = send(
                &viewer,
                "PATCH",
                &format!("/api/globals/{slug}"),
                Some(&body.to_string()),
            )
            .await;
            answers.push((
                res.status,
                res.json["detail"].clone(),
                res.json["errors"].clone(),
            ));
        }
        assert_eq!(answers[0], answers[1], "{sent:?}: {answers:?}");
    }
}
