//! The admin hides a field whose `admin.condition` fails (D13), and a save mustn't then
//! demand it: the server has to read every condition as the admin's resolver does. Its
//! fixtures say which fields show; each, made required and left empty, is refused only
//! where it shows.

use serde_json::{Map, Value};
use tachyon_core::CollectionSchema;
use tachyon_core::validate::{Mode, validate_document_in};

fn fixtures() -> Vec<Value> {
    // Read at run time: the fixture lives in the admin's tree, outside this crate.
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../admin/src/lib/form/fixtures/conditions.json"
    );
    let text = std::fs::read_to_string(path).expect("the admin's condition fixtures");
    serde_json::from_str(&text).unwrap()
}

/// Every named field with a condition in `v`, at any depth, made required.
fn require_conditioned(v: &mut Value) {
    match v {
        Value::Object(o) => {
            if o.contains_key("name")
                && o.get("admin").is_some_and(|a| a.get("condition").is_some())
            {
                o.insert("required".into(), Value::Bool(true));
            }
            o.values_mut().for_each(require_conditioned);
        }
        Value::Array(items) => items.iter_mut().for_each(require_conditioned),
        _ => {}
    }
}

/// `doc` without the value at the data path `path`.
fn remove(doc: &mut Value, path: &str) {
    let (parent, last) = path.rsplit_once('.').unwrap_or(("", path));
    let mut at = doc;
    for k in parent.split('.').filter(|k| !k.is_empty()) {
        at = match k.parse::<usize>() {
            Ok(i) if at.is_array() => &mut at[i],
            _ => &mut at[k],
        };
    }
    if let Some(o) = at.as_object_mut() {
        o.remove(last);
    }
}

#[test]
fn a_required_field_is_demanded_only_where_the_admin_shows_it() {
    let fixtures = fixtures();
    assert!(!fixtures.is_empty());
    let mut wrong = Vec::new();
    for f in fixtures {
        let name = f["name"].as_str().unwrap();
        let mut schemas = f["schemas"].clone();
        require_conditioned(&mut schemas);
        let all: Vec<CollectionSchema> = serde_json::from_value(schemas).unwrap();
        let find = |slug: &str| all.iter().find(|s| s.slug == slug);
        let schema = all.last().unwrap().expand(find).unwrap();
        let field = f["field"].as_str().unwrap();
        let mut doc = f["doc"].clone();
        remove(&mut doc, field);
        let errors = validate_document_in(Mode::Full, schema.data(), &doc, None::<&Map<_, _>>)
            .err()
            .unwrap_or_default();
        let demanded = errors
            .iter()
            .any(|e| e.path == field && e.message == "is required");
        if f["expected"] != demanded {
            wrong.push(format!("{name}: {errors:?}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
