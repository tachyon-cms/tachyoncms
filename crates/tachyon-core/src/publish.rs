//! What a publish would change: the draft's fields that differ from the published
//! copy.

use serde_json::{Map, Value};
use uuid::Uuid;

use crate::schema::{Field, FieldKind, data_fields};
use crate::validate::defaults;

/// The top-level fields publishing `draft` would change on the live copy: those
/// `differing_fields` names, and those `published` holds a value for and the draft
/// doesn't, which publishing would take off. The server and the CLI's forecast both judge
/// so.
pub fn changes(
    fields: &[Field],
    draft: &Map<String, Value>,
    published: Option<&Map<String, Value>>,
    created_by: Option<Uuid>,
) -> Vec<String> {
    let mut out = differing_fields(fields, draft, published, created_by);
    // No default, creator or empty rule here: the value would go whatever it is.
    if let Some(p) = published {
        let held = |f: &&Field| p.get(&f.name).is_some_and(|v| !v.is_null());
        let data = data_fields(fields);
        let lost = data
            .iter()
            .filter(held)
            .filter(|f| !draft.contains_key(&f.name));
        out.extend(lost.map(|f| f.name.clone()));
    }
    out
}

/// The top-level fields where `draft` differs from `published`, or, where that has no
/// value for the field (or there's no published copy), from the field's default: null
/// where there's none, and `created_by` for a `$user.id` field, so publishing with
/// another key than the creator's doesn't count it. A field the draft doesn't hold (added
/// to the schema since) never differs, nor does an empty one (see `empty`) where there's
/// no value or default to compare with, since a field left untouched holds nothing
/// either.
fn differing_fields(
    fields: &[Field],
    draft: &Map<String, Value>,
    published: Option<&Map<String, Value>>,
    created_by: Option<Uuid>,
) -> Vec<String> {
    let defaults = defaults(fields);
    let creator = created_by.map_or(Value::Null, |id| Value::String(id.to_string()));
    data_fields(fields)
        .iter()
        .filter(|f| {
            let Some(value) = draft.get(&f.name) else {
                return false;
            };
            let base = match published.and_then(|p| p.get(&f.name)) {
                Some(v) => v,
                None if f.defaults_to_caller() => &creator,
                None => match defaults.get(&f.name) {
                    Some(d) => return !like_default(f, value, d),
                    None if empty(f, value) => return false,
                    None => &Value::Null,
                },
            };
            !same(value, base)
        })
        .map(|f| f.name.clone())
        .collect()
}

/// Whether `v` is what field `f` holds when nobody filled it in, judged by its kind: null;
/// `[]` for a list (rows, blocks or a `hasMany` field); `""` for a text-like field; a group
/// whose every subfield is empty by its own kind. A JSON value other than null is never
/// empty: its `{}` is what someone wrote.
pub fn empty(f: &Field, v: &Value) -> bool {
    use FieldKind as K;
    match (&f.kind, v) {
        (_, Value::Null) => true,
        (K::Json, _) => false,
        (_, Value::Array(items)) => items.is_empty(),
        (
            K::Text { .. }
            | K::Textarea { .. }
            | K::Email
            | K::Url
            | K::Code { .. }
            | K::Slug { .. }
            | K::Select { .. }
            | K::Radio { .. },
            Value::String(s),
        ) => s.is_empty(),
        (K::Group { fields }, Value::Object(obj)) => {
            let fields = data_fields(fields);
            obj.iter().all(|(k, v)| {
                fields
                    .iter()
                    .find(|sub| sub.name == *k)
                    .is_some_and(|sub| empty(sub, v))
            })
        }
        _ => false,
    }
}

/// Whether `v` of field `f` is its default `d`: as `same` judges, but a group's subfield
/// the default has no value for may be empty (see `empty`), as one left untouched is.
fn like_default(f: &Field, v: &Value, d: &Value) -> bool {
    let (FieldKind::Group { fields }, Value::Object(v), Value::Object(d)) = (&f.kind, v, d) else {
        return same(v, d);
    };
    let fields = data_fields(fields);
    d.keys().all(|k| v.contains_key(k))
        && v.iter().all(|(k, x)| {
            let sub = fields.iter().find(|s| s.name == *k);
            match (d.get(k), sub) {
                (Some(y), Some(sub)) => like_default(sub, x, y),
                (Some(y), None) => same(x, y),
                (None, Some(sub)) => empty(sub, x),
                (None, None) => false,
            }
        })
}

/// Equal as Postgres `jsonb` judges stored data: numbers by value (`3` is `3.0`), object
/// keys in any order.
pub fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let int =
                |n: &serde_json::Number| n.as_i64().map(i128::from).or(n.as_u64().map(i128::from));
            match (int(x), int(y)) {
                (Some(i), Some(j)) => i == j,
                // One integer, one float: through f64 an integer above 2^53 would round.
                (Some(i), None) | (None, Some(i)) => {
                    let f = x.as_f64().filter(|_| x.is_f64()).or(y.as_f64());
                    f.is_some_and(|f| f.fract() == 0.0 && f as i128 == i)
                }
                (None, None) => x.as_f64() == y.as_f64(),
            }
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(a, b)| same(a, b))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, a)| y.get(k).is_some_and(|b| same(a, b)))
        }
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fields() -> Vec<Field> {
        serde_json::from_value(json!([
            {"name": "title", "type": "text"},
            {"name": "featured", "type": "checkbox", "default": false},
            {"type": "row", "fields": [{"name": "rating", "type": "number"}]},
            {"name": "seo", "type": "group", "fields": [
                {"name": "title", "type": "text"}, {"name": "score", "type": "number"},
                {"name": "meta", "type": "json"}
            ]},
            {"name": "author", "type": "relationship", "relationTo": "users",
             "default": "$user.id", "access": {"create": false, "update": false}},
            {"name": "rows", "type": "array", "fields": [{"name": "label", "type": "text"}]},
            {"name": "tags", "type": "text", "hasMany": true},
            {"name": "data", "type": "json"}
        ]))
        .expect("fields JSON should parse")
    }

    fn obj(v: Value) -> Map<String, Value> {
        match v {
            Value::Object(m) => m,
            _ => unreachable!(),
        }
    }

    fn differ(draft: Value, published: Option<Value>, created_by: Option<Uuid>) -> Vec<String> {
        let published = published.map(obj);
        differing_fields(&fields(), &obj(draft), published.as_ref(), created_by)
    }

    #[test]
    fn an_explicit_null_published_value_isnt_replaced_by_the_default() {
        let published = json!({"featured": null});
        assert_eq!(
            differ(json!({"featured": false}), Some(published), None),
            ["featured"]
        );
    }

    #[test]
    fn a_large_integer_doesnt_round_to_a_float() {
        let published = json!({"rating": 9007199254740992.0});
        let draft = json!({"rating": 9007199254740993_u64});
        assert_eq!(differ(draft, Some(published.clone()), None), ["rating"]);
        let draft = json!({"rating": 9007199254740992_u64});
        assert_eq!(differ(draft, Some(published), None), [] as [&str; 0]);
        // Above `i64::MAX`, as a `u64`: 2^63 is a float exactly, `u64::MAX` isn't.
        let published = json!({"rating": 9223372036854775808.0});
        let draft = json!({"rating": 9223372036854775808_u64});
        assert_eq!(differ(draft, Some(published), None), [] as [&str; 0]);
        let published = json!({"rating": 18446744073709551615.0});
        let draft = json!({"rating": u64::MAX});
        assert_eq!(differ(draft, Some(published), None), ["rating"]);
        // A negative integer against a float.
        let published = json!({"rating": -3.0});
        assert_eq!(
            differ(json!({"rating": -3}), Some(published.clone()), None),
            [] as [&str; 0]
        );
        let published = json!({"rating": -3.5});
        assert_eq!(
            differ(json!({"rating": -3}), Some(published), None),
            ["rating"]
        );
    }

    #[test]
    fn a_defaulted_field_doesnt_differ() {
        assert_eq!(
            differ(json!({"featured": false}), None, None),
            [] as [&str; 0]
        );
        assert_eq!(differ(json!({"featured": true}), None, None), ["featured"]);
        // The published copy has no value for it: the default stands in.
        let published = json!({"title": "Hi"});
        assert_eq!(
            differ(
                json!({"title": "Hi", "featured": false}),
                Some(published),
                None
            ),
            [] as [&str; 0]
        );
    }

    #[test]
    fn a_field_with_no_default_compares_with_null() {
        assert_eq!(differ(json!({"title": null}), None, None), [] as [&str; 0]);
        assert_eq!(differ(json!({"title": "Hi"}), None, None), ["title"]);
    }

    #[test]
    fn an_absent_field_never_differs() {
        let published = json!({"title": "Hi", "featured": true, "rating": 4});
        assert_eq!(differ(json!({}), Some(published), None), [] as [&str; 0]);
    }

    #[test]
    fn a_caller_default_compares_with_created_by() {
        let a = Uuid::from_u128(1);
        let b = Uuid::from_u128(2);
        let draft = || json!({"author": a.to_string()});
        assert_eq!(differ(draft(), None, Some(a)), [] as [&str; 0]);
        assert_eq!(differ(draft(), None, Some(b)), ["author"]);
        assert_eq!(differ(draft(), None, None), ["author"]);
        assert_eq!(differ(json!({"author": null}), None, None), [] as [&str; 0]);
    }

    fn changed(draft: Value, published: Value, created_by: Option<Uuid>) -> Vec<String> {
        changes(&fields(), &obj(draft), Some(&obj(published)), created_by)
    }

    /// Whatever its default or creator says, a value the live copy holds and the draft
    /// lost would go.
    #[test]
    fn a_value_the_draft_lost_is_a_change() {
        let a = Uuid::from_u128(1);
        let published = json!({"title": "A", "featured": false, "author": a.to_string(),
                               "rows": [], "seo": {}, "data": null});
        assert_eq!(
            changed(json!({"title": "A"}), published, Some(a)),
            ["featured", "seo", "author", "rows"]
        );
        let same = json!({"title": "A", "featured": false});
        assert_eq!(changed(same.clone(), same, Some(a)), [] as [&str; 0]);
    }

    /// A subfield the default has no value for is judged as one with nothing to compare
    /// with: empty is untouched.
    #[test]
    fn an_empty_subfield_the_default_lacks_doesnt_differ() {
        let fields: Vec<Field> = serde_json::from_value(json!([
            {"name": "seo", "type": "group", "fields": [
                {"name": "title", "type": "text"},
                {"name": "score", "type": "number", "default": 5},
                {"name": "inner", "type": "group", "fields": [{"name": "t", "type": "text"}]}
            ]}
        ]))
        .unwrap();
        let differ = |draft: Value| differing_fields(&fields, &obj(draft), None, None);
        let untouched = json!({"seo": {"score": 5, "title": "", "inner": {"t": ""}}});
        assert_eq!(differ(untouched), [] as [&str; 0]);
        assert_eq!(differ(json!({"seo": {"score": 5}})), [] as [&str; 0]);
        assert_eq!(differ(json!({"seo": {"score": 5, "title": "x"}})), ["seo"]);
        assert_eq!(differ(json!({"seo": {"score": 6, "title": ""}})), ["seo"]);
        assert_eq!(differ(json!({"seo": {"title": ""}})), ["seo"]);
        assert_eq!(differ(json!({"seo": {"score": 5, "other": ""}})), ["seo"]);
    }

    #[test]
    fn a_changed_title_differs() {
        let published = json!({"title": "Hi", "featured": false});
        let draft = json!({"title": "Hello", "featured": false});
        assert_eq!(differ(draft, Some(published), None), ["title"]);
    }

    #[test]
    fn equal_copies_differ_nowhere() {
        let doc = json!({"title": "Hi", "featured": true, "rating": 4, "author": null});
        assert_eq!(differ(doc.clone(), Some(doc), None), [] as [&str; 0]);
    }

    #[test]
    fn a_layout_field_is_judged_by_its_stored_name() {
        let published = json!({"rating": 4});
        assert_eq!(
            differ(json!({"rating": 5}), Some(published), None),
            ["rating"]
        );
    }

    /// Stored JSON compares as Postgres `jsonb` does: `3` is `3.0`, key order doesn't
    /// count.
    #[test]
    fn numbers_compare_by_value_and_keys_in_any_order() {
        let published = json!({"rating": 3, "title": "Hi"});
        let draft = json!({"title": "Hi", "rating": 3.0});
        assert_eq!(differ(draft, Some(published), None), [] as [&str; 0]);
        let published = json!({"rating": 3});
        assert_eq!(
            differ(json!({"rating": 3.5}), Some(published), None),
            ["rating"]
        );
        let published = json!({"seo": {"title": "Hi", "score": 2}});
        let draft = json!({"seo": {"score": 2.0, "title": "Hi"}});
        assert_eq!(differ(draft, Some(published), None), [] as [&str; 0]);
        let published = json!({"seo": {"title": "Hi", "score": 2}});
        let draft = json!({"seo": {"score": 2.0, "title": "Hello"}});
        assert_eq!(differ(draft, Some(published), None), ["seo"]);
    }

    #[test]
    fn an_empty_list_or_group_with_nothing_to_compare_doesnt_differ() {
        let draft = json!({"rows": [], "tags": [], "seo": {}, "title": ""});
        assert_eq!(differ(draft, None, None), [] as [&str; 0]);
        let draft = json!({"seo": {"title": "", "score": null, "meta": null}});
        assert_eq!(differ(draft, None, None), [] as [&str; 0]);
        let draft = json!({"rows": [{"label": "x"}], "seo": {"title": "Hi"}});
        assert_eq!(differ(draft, None, None), ["seo", "rows"]);
        // A JSON value's `{}` was written by someone, at any depth.
        assert_eq!(differ(json!({"data": {}}), None, None), ["data"]);
        assert_eq!(differ(json!({"seo": {"meta": {}}}), None, None), ["seo"]);
        // A number's 0 and a checkbox's false are values.
        assert_eq!(differ(json!({"seo": {"score": 0}}), None, None), ["seo"]);
        // Against a published value, empty is a change like any other.
        let published = json!({"rows": [{"label": "x"}]});
        assert_eq!(differ(json!({"rows": []}), Some(published), None), ["rows"]);
    }
}
