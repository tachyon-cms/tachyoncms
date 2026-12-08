//! The admin's shared fixtures hold only schemas the server accepts, so a condition path
//! the server refuses never becomes a fixture.

mod common;

use common::{admin_app, send};
use serde_json::Value;
use sqlx::PgPool;

/// `v` with every slug in `slugs` that it names given `suffix`: in `blockRef`, in
/// `relationTo`, and as a key of an upload field's `collections`.
fn suffix_slugs(v: &mut Value, slugs: &[String], suffix: &str) {
    let rename = |s: &mut String| {
        if slugs.contains(s) {
            s.push_str(suffix);
        }
    };
    match v {
        Value::Object(o) => {
            if let Some(Value::Object(nodes)) = o.get_mut("collections") {
                *nodes = std::mem::take(nodes)
                    .into_iter()
                    .map(|(mut k, v)| {
                        rename(&mut k);
                        (k, v)
                    })
                    .collect();
            }
            for (k, inner) in o.iter_mut() {
                match (k.as_str(), inner) {
                    ("blockRef" | "relationTo" | "collection", Value::String(s)) => rename(s),
                    ("relationTo", Value::Array(a)) => a
                        .iter_mut()
                        .filter_map(|x| match x {
                            Value::String(s) => Some(s),
                            _ => None,
                        })
                        .for_each(rename),
                    (_, inner) => suffix_slugs(inner, slugs, suffix),
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| suffix_slugs(x, slugs, suffix)),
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
        let schemas = fixture["schemas"].as_array().unwrap();
        let slugs: Vec<String> = schemas
            .iter()
            .map(|s| s["slug"].as_str().unwrap().to_owned())
            .collect();
        for s in schemas {
            let mut s = s.clone();
            let slug = format!("{}{suffix}", s["slug"].as_str().unwrap());
            s["slug"] = slug.into();
            suffix_slugs(&mut s, &slugs, &suffix);
            let res = send(&app, "POST", "/api/admin/collections", Some(&s.to_string())).await;
            assert_eq!(res.status, 201, "{}: {}", fixture["name"], res.json);
        }
    }
}

#[test]
fn admin_roundtrip_fixtures_are_in_the_servers_compact_form() {
    // The builder's draft is clean only if what it loaded is what the server stores, so each
    // fixture has to come back from `to_compact_json` unchanged.
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../admin/src/lib/builder/fixtures/roundtrip.json"
    );
    let fixtures: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert!(!fixtures.is_empty());
    for f in fixtures {
        let schema: tachyon_core::schema::CollectionSchema =
            serde_json::from_value(f.clone()).unwrap();
        assert_eq!(schema.to_compact_json(), f, "{}", f["slug"]);
    }
}
