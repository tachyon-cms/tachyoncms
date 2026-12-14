//! A required field whose `admin.condition` fails is hidden in the admin, so a save can't be
//! refused for leaving it empty: not on create, update or `POST /api/publish-batch`. What
//! it holds is still checked.

mod common;

use axum::Router;
use common::{Res, admin_app, assert_problem, send};
use serde_json::{Value, json};
use sqlx::PgPool;

async fn call(app: &Router, method: &str, uri: &str, body: Value) -> Res {
    send(app, method, uri, Some(&body.to_string())).await
}

/// `posts`, with a `description` of at most 3 characters, required and shown only while
/// `seo.enabled` is on.
async fn blog(pool: &PgPool, drafts: bool) -> Router {
    let admin = admin_app(pool.clone()).await;
    let res = call(
        &admin,
        "POST",
        "/api/admin/collections",
        json!({"slug": "posts", "versions": {"drafts": drafts}, "fields": [
            {"name": "seo", "type": "group", "fields": [{"name": "enabled", "type": "checkbox"}]},
            {"name": "description", "type": "text", "required": true, "maxLength": 3,
             "admin": {"condition": {"field": "seo.enabled", "equals": true}}}
        ]}),
    )
    .await;
    assert!(res.status.is_success(), "{}", res.json);
    admin
}

fn errors(res: &Res) -> Vec<(String, String)> {
    res.json["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            let s = |k: &str| e[k].as_str().unwrap().to_owned();
            (s("path"), s("message"))
        })
        .collect()
}

fn one(path: &str, message: &str) -> Vec<(String, String)> {
    vec![(path.to_owned(), message.to_owned())]
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn create_asks_for_a_required_field_only_where_it_shows(pool: PgPool) {
    let admin = blog(&pool, false).await;
    let hidden = call(
        &admin,
        "POST",
        "/api/posts",
        json!({"seo": {"enabled": false}}),
    )
    .await;
    assert_eq!(hidden.status, 201, "{}", hidden.json);
    let shown = call(
        &admin,
        "POST",
        "/api/posts",
        json!({"seo": {"enabled": true}}),
    )
    .await;
    assert_problem(&shown, 422);
    assert_eq!(errors(&shown), one("description", "is required"));
    let long = json!({"seo": {"enabled": false}, "description": "abcd"});
    let long = call(&admin, "POST", "/api/posts", long).await;
    assert_problem(&long, 422);
    assert_eq!(
        errors(&long),
        one("description", "must be at most 3 characters")
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn update_asks_for_a_required_field_only_where_it_shows(pool: PgPool) {
    let admin = blog(&pool, false).await;
    let made = json!({"seo": {"enabled": true}, "description": "abc"});
    let made = call(&admin, "POST", "/api/posts", made).await;
    assert_eq!(made.status, 201, "{}", made.json);
    let uri = format!("/api/posts/{}", made.json["id"].as_str().unwrap());
    let off = json!({"seo": {"enabled": false}, "description": null});
    let hidden = call(&admin, "PATCH", &uri, off).await;
    assert_eq!(hidden.status, 200, "{}", hidden.json);
    let long = call(&admin, "PATCH", &uri, json!({"description": "abcd"})).await;
    assert_problem(&long, 422);
    assert_eq!(
        errors(&long),
        one("description", "must be at most 3 characters")
    );
    let shown = call(&admin, "PATCH", &uri, json!({"seo": {"enabled": true}})).await;
    assert_problem(&shown, 422);
    assert_eq!(errors(&shown), one("description", "is required"));
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn publish_batch_asks_for_a_required_field_only_where_it_shows(pool: PgPool) {
    let admin = blog(&pool, true).await;
    let draft = |data: Value| {
        let admin = admin.clone();
        async move {
            let res = call(&admin, "POST", "/api/posts", data).await;
            assert!(res.status.is_success(), "{}", res.json);
            json!({"collection": "posts", "id": res.json["id"]})
        }
    };
    let batch = |entries: Vec<Value>| {
        call(
            &admin,
            "POST",
            "/api/publish-batch",
            json!({ "documents": entries }),
        )
    };
    let hidden = draft(json!({"seo": {"enabled": false}})).await;
    let res = batch(vec![hidden]).await;
    assert_eq!(res.status, 200, "{}", res.json);
    let shown = draft(json!({"seo": {"enabled": true}})).await;
    let res = batch(vec![shown]).await;
    assert_problem(&res, 422);
    assert_eq!(errors(&res), one("documents.0.description", "is required"));
    // A draft's value is checked as it's saved, hidden or not.
    let long = json!({"seo": {"enabled": false}, "description": "abcd"});
    let long = call(&admin, "POST", "/api/posts", long).await;
    assert_problem(&long, 422);
    assert_eq!(
        errors(&long),
        one("description", "must be at most 3 characters")
    );
}
