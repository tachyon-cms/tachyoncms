//! The admin encodes queries itself, so its fixtures must parse here as it expects.

use serde_json::Value;

#[test]
fn admin_where_fixtures_parse_as_the_admin_expects() {
    // Read at run time: the fixture lives in the admin's tree, outside this crate.
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../admin/src/lib/api/fixtures/where.json"
    );
    let text = std::fs::read_to_string(path).expect("the admin's where fixtures");
    let fixtures: Vec<Value> = serde_json::from_str(&text).unwrap();
    assert!(!fixtures.is_empty());
    for f in fixtures {
        let encoded = f["encoded"].as_str().unwrap();
        let parsed = tachyon_core::query::parse_query(encoded).unwrap();
        assert_eq!(Value::Object(parsed), f["parsed"], "{encoded}");
    }
}
