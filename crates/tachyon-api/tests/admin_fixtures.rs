//! The admin's shared fixtures hold only schemas the server accepts, so a condition path
//! the server refuses never becomes a fixture.

mod common;

use common::{admin_app, send};
use serde_json::Value;
use sqlx::PgPool;

/// `v` with every `blockRef` given `suffix`, so each fixture names its own shared blocks.
fn suffix_refs(v: &mut Value, suffix: &str) {
    match v {
        Value::Object(o) => {
            for (k, inner) in o.iter_mut() {
                match inner {
                    Value::String(s) if k == "blockRef" => s.push_str(suffix),
                    _ => suffix_refs(inner, suffix),
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| suffix_refs(x, suffix)),
        _ => {}
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn admin_condition_fixtures_are_accepted_schemas(pool: PgPool) {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../admin/src/lib/form/fixtures/conditions.json"
    );
    let fixtures: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert!(!fixtures.is_empty());
    let app = admin_app(pool).await;
    // Collections can't be deleted, so each fixture's slugs get its own suffix.
    for (i, fixture) in fixtures.iter().enumerate() {
        let suffix = format!("_{i}");
        for s in fixture["schemas"].as_array().unwrap() {
            let mut s = s.clone();
            let slug = format!("{}{suffix}", s["slug"].as_str().unwrap());
            s["slug"] = slug.into();
            suffix_refs(&mut s, &suffix);
            let res = send(&app, "POST", "/api/admin/collections", Some(&s.to_string())).await;
            assert_eq!(res.status, 201, "{}: {}", fixture["name"], res.json);
        }
    }
}
