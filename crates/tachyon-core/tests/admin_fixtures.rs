//! The admin encodes queries and works out data shapes itself, so its fixtures must come
//! out here as it expects.

use serde_json::{Value, json};
use tachyon_core::query::{
    Cond, Filter, Op, Operand, Scalar, Target, ValueKind, parse_filter_with, parse_query,
};
use tachyon_core::{Field, data_fields};

fn fixtures() -> Vec<Value> {
    // Read at run time: the fixture lives in the admin's tree, outside this crate.
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../admin/src/lib/api/fixtures/where.json"
    );
    let text = std::fs::read_to_string(path).expect("the admin's where fixtures");
    serde_json::from_str(&text).unwrap()
}

#[test]
fn admin_where_fixtures_parse_as_the_admin_expects() {
    let fixtures = fixtures();
    assert!(!fixtures.is_empty());
    for f in fixtures {
        let encoded = f["encoded"].as_str().unwrap();
        let parsed = parse_query(encoded).unwrap();
        assert_eq!(Value::Object(parsed), f["parsed"], "{encoded}");
    }
}

#[test]
fn admin_list_and_exists_fixture_becomes_the_filter_it_means() {
    // A comma-joined `in` list has to come out as separate values, not one string.
    let encoded = "where[color][in]=red,blue&where[summary][exists]=true";
    assert!(fixtures().iter().any(|f| f["encoded"] == encoded));
    let fields = serde_json::from_value::<Vec<_>>(json!([
        {"name": "color", "type": "select", "options": ["red", "blue"]},
        {"name": "summary", "type": "text"}
    ]))
    .unwrap();
    let params = parse_query(encoded).unwrap();
    let filter = parse_filter_with(&fields, &params["where"], &|_| None).unwrap();
    let field = |name: &str| Target::Field {
        path: vec![name.to_owned()],
        kind: ValueKind::Text,
    };
    let text = |s: &str| Scalar::Text(s.to_owned());
    assert_eq!(
        filter,
        Filter::All(vec![
            Filter::Cond(Cond {
                target: field("color"),
                op: Op::In,
                value: Operand::Many(vec![text("red"), text("blue")]),
            }),
            Filter::Cond(Cond {
                target: field("summary"),
                op: Op::Exists,
                value: Operand::One(Scalar::Bool(true)),
            }),
        ])
    );
}

#[test]
fn admin_status_fixture_filters_on_the_document_state() {
    // `_status` is the built-in state, not a field, so it parses with no field named that.
    let encoded = "where[_status][in]=draft,scheduled&count=true&limit=1";
    assert!(fixtures().iter().any(|f| f["encoded"] == encoded));
    let params = parse_query(encoded).unwrap();
    let filter = parse_filter_with(&[], &params["where"], &|_| None).unwrap();
    let text = |s: &str| Scalar::Text(s.to_owned());
    assert_eq!(
        filter,
        Filter::Cond(Cond {
            target: Target::Status,
            op: Op::In,
            value: Operand::Many(vec![text("draft"), text("scheduled")]),
        })
    );
}

#[test]
fn admin_data_fields_fixtures_match_the_server() {
    // The admin maps layout to data paths on its own, so it must agree with `data_fields`.
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../admin/src/lib/schema/fixtures/data-fields.json"
    );
    let text = std::fs::read_to_string(path).expect("the admin's data fields fixtures");
    let fixtures: Vec<Value> = serde_json::from_str(&text).unwrap();
    assert!(!fixtures.is_empty());
    for f in fixtures {
        let parse = |v: &Value| serde_json::from_value::<Vec<Field>>(v.clone()).unwrap();
        // Both through `Field`, since serializing spells out every default the fixture leaves out.
        // `Field` has no deny_unknown_fields, so a key it doesn't model in `data` is caught only
        // by the admin's own test.
        let data = serde_json::to_value(parse(&f["data"])).unwrap();
        assert_eq!(
            serde_json::to_value(data_fields(&parse(&f["fields"]))).unwrap(),
            data,
            "{}",
            f["name"]
        );
    }
}

#[test]
fn admin_defaults_fixtures_match_the_server() {
    // A new document opens with the admin's defaults, and the server fills a create with its
    // own, so the two must agree or a create would differ from what the editor saw.
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../admin/src/lib/form/fixtures/defaults.json"
    );
    let text = std::fs::read_to_string(path).expect("the admin's defaults fixtures");
    let fixtures: Vec<Value> = serde_json::from_str(&text).unwrap();
    assert!(!fixtures.is_empty());
    for f in fixtures {
        let fields = serde_json::from_value::<Vec<Field>>(f["fields"].clone()).unwrap();
        assert_eq!(
            Value::Object(tachyon_core::validate::defaults(&fields)),
            f["expected"],
            "{}",
            f["name"]
        );
    }
}
