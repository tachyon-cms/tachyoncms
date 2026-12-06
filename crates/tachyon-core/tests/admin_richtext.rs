//! The admin turns its editor's output into stored rich text by its own rules, so every
//! value its fixtures say it may store has to pass the server's validation.

use std::path::Path;

use serde_json::Value;
use tachyon_core::Field;
use tachyon_core::richtext::validate;

// Read at run time: the fixtures live in the admin's tree, outside this crate.
const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../admin/src/lib/richtext");

fn read(path: &Path) -> Value {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn admin_richtext_fixtures_validate() {
    // The admin's tests use the same field, with no `features`, so every feature is on.
    let field: Field = serde_json::from_value(read(&Path::new(DIR).join("field.json"))).unwrap();
    let mut seen = 0;
    for entry in std::fs::read_dir(Path::new(DIR).join("fixtures")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let fixture = read(&path);
        let mut values = vec![
            ("stored", &fixture["stored"]),
            ("canonical", &fixture["canonical"]),
        ];
        // `edited` is optional; once there, its `expected` must be too, or a typo goes unchecked.
        if let Some(edited) = fixture.get("edited") {
            values.push(("edited.expected", &edited["expected"]));
        }
        for (key, value) in values {
            assert_eq!(
                validate(value, &field.kind, "body"),
                Ok(()),
                "{} {key}",
                path.display()
            );
        }
        seen += 1;
    }
    assert!(seen >= 10, "only {seen} fixtures found");
}
