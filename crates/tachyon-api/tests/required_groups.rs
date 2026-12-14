//! A required field inside a group is asked for even when the write leaves the whole group
//! out, as the admin's own check asks for it.

mod common;

use axum::Router;
use common::{Res, admin_app, assert_problem, send};
use serde_json::{Value, json};
use sqlx::PgPool;

async fn call(app: &Router, method: &str, uri: &str, body: Value) -> Res {
    send(app, method, uri, Some(&body.to_string())).await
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

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_group_left_out_still_has_its_required_fields_asked_for(pool: PgPool) {
    let admin = admin_app(pool.clone()).await;
    let res = call(
        &admin,
        "POST",
        "/api/admin/collections",
        json!({"slug": "posts", "fields": [
            {"name": "seo", "type": "group", "fields": [
                {"name": "title", "type": "text", "required": true}
            ]}
        ]}),
    )
    .await;
    assert!(res.status.is_success(), "{}", res.json);
    let asked = vec![("seo.title".to_owned(), "is required".to_owned())];
    let left_out = call(&admin, "POST", "/api/posts", json!({})).await;
    assert_problem(&left_out, 422);
    assert_eq!(errors(&left_out), asked);
    let made = call(&admin, "POST", "/api/posts", json!({"seo": {"title": "A"}})).await;
    assert_eq!(made.status, 201, "{}", made.json);
    let uri = format!("/api/posts/{}", made.json["id"].as_str().unwrap());
    let cleared = call(&admin, "PATCH", &uri, json!({"seo": null})).await;
    assert_problem(&cleared, 422);
    assert_eq!(errors(&cleared), asked);
}
