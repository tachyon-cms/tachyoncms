mod common;

use common::{assert_problem, send};
use serde_json::{Value, json};
use sqlx::PgPool;

/// Every finite number JSON can carry, at the edges of f64 and past i64.
const EDGES: [&str; 12] = [
    "1.7976931348623157e308",
    "-1.7976931348623157e308",
    "1.7976931348623155e308",
    "-1.7976931348623153e308",
    "1e308",
    "5e-324",
    "-5e-324",
    "2.2250738585072014e-308",
    "9223372036854775807",
    "9223372036854775808",
    "-9223372036854775809",
    "18446744073709551616",
];

async fn things(pool: PgPool) -> axum::Router {
    let app = common::admin_app(pool).await;
    let schema = json!({"slug": "things", "fields": [
        {"name": "n", "type": "number", "filterable": true},
        {"name": "i", "type": "number", "integer": true},
        {"name": "m", "type": "number", "hasMany": true}
    ]});
    let res = send(
        &app,
        "POST",
        "/api/admin/collections",
        Some(&schema.to_string()),
    )
    .await;
    assert_eq!(res.status, 201, "{}", res.json);
    app
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_number_at_the_edge_of_f64_is_kept_as_sent(pool: PgPool) {
    let app = things(pool).await;
    for raw in EDGES {
        let sent: Value = serde_json::from_str(raw).unwrap();
        let body = format!(r#"{{"n": {raw}, "m": [{raw}, 1]}}"#);
        let made = send(&app, "POST", "/api/things", Some(&body)).await;
        assert_eq!(made.status, 201, "{raw}: {}", made.json);
        assert_eq!(made.json["n"].as_f64(), sent.as_f64(), "{raw}");
        let id = made.json["id"].as_str().unwrap();

        let read = send(&app, "GET", &format!("/api/things/{id}"), None).await;
        assert_eq!(read.status, 200, "{raw}: {}", read.json);
        assert_eq!(read.json["n"].as_f64(), sent.as_f64(), "{raw}");
        assert_eq!(read.json["m"][0].as_f64(), sent.as_f64(), "{raw}");

        let body = format!(r#"{{"n": 1, "m": [{raw}]}}"#);
        let res = send(&app, "PATCH", &format!("/api/things/{id}"), Some(&body)).await;
        assert_eq!(res.status, 200, "{raw}: {}", res.json);
        let body = format!(r#"{{"n": {raw}}}"#);
        let res = send(&app, "PATCH", &format!("/api/things/{id}"), Some(&body)).await;
        assert_eq!(res.status, 200, "{raw}: {}", res.json);
        assert_eq!(res.json["n"].as_f64(), sent.as_f64(), "{raw}");
    }
    let all = send(&app, "GET", "/api/things?sort=-n&limit=100", None).await;
    assert_eq!(all.status, 200, "{}", all.json);
    assert_eq!(all.json["docs"].as_array().unwrap().len(), EDGES.len());
    assert_eq!(all.json["docs"][0]["n"].as_f64(), Some(f64::MAX));

    let uri = "/api/things?where[n][equals]=1.7976931348623157e308";
    let found = send(&app, "GET", uri, None).await;
    assert_eq!(found.status, 200, "{}", found.json);
    assert_eq!(
        found.json["docs"].as_array().unwrap().len(),
        1,
        "{}",
        found.json
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_whole_number_past_i64_is_kept_or_refused_by_name(pool: PgPool) {
    let app = things(pool).await;
    for raw in EDGES {
        let sent: Value = serde_json::from_str(raw).unwrap();
        let body = format!(r#"{{"i": {raw}}}"#);
        let res = send(&app, "POST", "/api/things", Some(&body)).await;
        if sent.as_f64().unwrap().fract() == 0.0 {
            assert_eq!(res.status, 201, "{raw}: {}", res.json);
            assert_eq!(res.json["i"].as_f64(), sent.as_f64(), "{raw}");
        } else {
            assert_problem(&res, 422);
            assert_eq!(
                res.json["errors"],
                json!([{"path": "i", "message": "expected a whole number"}]),
                "{raw}"
            );
        }
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_number_past_f64_is_a_bad_request_naming_the_field(pool: PgPool) {
    let app = things(pool).await;
    for raw in ["1e309", "-1e400", "1.7976931348623159e308"] {
        let body = format!(r#"{{"n": {raw}}}"#);
        let res = send(&app, "POST", "/api/things", Some(&body)).await;
        assert_problem(&res, 400);
        let detail = res.json["detail"].as_str().unwrap();
        assert!(detail.contains("n: number out of range"), "{raw}: {detail}");
    }
}
