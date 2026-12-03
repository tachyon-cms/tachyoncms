//! Seeded fuzz for `markdown_round_trip_loss`: random rich text, some of it holding what
//! Markdown can't say. Whenever the check says nothing is lost, the round trip is exact;
//! whenever it says something is, it says what and where (D10, M13).

use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::markdown_fuzz::{CTX, In, Rng, blocks, field, id_of, read_back};
use super::{markdown_normal, markdown_round_trip_loss, to_markdown};

/// What the check names, besides `a difference`.
const NAMED: &[&str] = &[
    "a superscript",
    "a subscript",
    "a cell span",
    "a link's newTab",
    "a link to a document with no slug",
    "an upload you can't read",
];

/// Adds to `v` what Markdown can't say: sub- and superscript marks, cells that span two
/// columns, links that open a new tab, and links to IDs that `id_of` can't name.
fn lossy(r: &mut Rng, v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(|x| lossy(r, x)),
        Value::Object(o) => {
            match o.get("type").and_then(Value::as_str) {
                Some("text") if r.n(60) == 0 => {
                    let m = r.pick(&["subscript", "superscript"]);
                    let marks = o.entry("marks").or_insert_with(|| json!([]));
                    marks.as_array_mut().unwrap().push(json!({"type": m}));
                }
                Some("tableCell" | "tableHeader") if r.n(25) == 0 => {
                    o.insert("attrs".into(), json!({"colspan": 2}));
                }
                Some("link") if r.n(15) == 0 => {
                    o["attrs"]["newTab"] = true.into();
                }
                Some("link") if o["attrs"].get("doc").is_some() && r.n(10) == 0 => {
                    o["attrs"]["doc"]["value"] = "0199d5c4-0000-7000-8000-00000000ffff".into();
                }
                _ => {}
            }
            o.values_mut().for_each(|x| lossy(r, x));
        }
        _ => {}
    }
}

/// Adds to `v` attributes that say only what Markdown reads back anyway: spans of 1, no
/// column width, `newTab` false or null, no code language, and an unchecked task item
/// with no `checked`.
fn defaults(r: &mut Rng, v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(|x| defaults(r, x)),
        Value::Object(o) => {
            let options: &[(&str, Value)] = match o.get("type").and_then(Value::as_str) {
                Some("tableCell" | "tableHeader") => &[
                    ("colspan", json!(1)),
                    ("rowspan", json!(1)),
                    ("colwidth", Value::Null),
                ],
                Some("link") => &[("newTab", json!(false)), ("newTab", Value::Null)],
                Some("codeBlock") => &[("language", Value::Null)],
                _ => &[],
            };
            let add = (!options.is_empty()).then(|| options[r.n(options.len())].clone());
            if let Some((k, x)) = add
                && r.n(2) == 0
            {
                let attrs = o.entry("attrs").or_insert_with(|| json!({}));
                if let Value::Object(a) = attrs {
                    a.entry(k).or_insert(x);
                }
            }
            if o.get("type").and_then(Value::as_str) == Some("taskItem")
                && o["attrs"]["checked"] == false
                && r.n(2) == 0
            {
                o.remove("attrs");
            }
            o.values_mut().for_each(|x| defaults(r, x));
        }
        _ => {}
    }
}

#[test]
fn markdown_loss_fuzz() {
    let kind = field().kind;
    let mut r = Rng(0x51ed_270b_27b1_5f1d);
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for _ in 0..5_000 {
        let mut doc = json!({"type": "doc", "content": blocks(&mut r, In::Root, 0, 4)});
        lossy(&mut r, &mut doc);
        let verdict = markdown_round_trip_loss(&doc, &kind, &CTX, &id_of);
        let mut sprinkled = doc.clone();
        defaults(&mut r, &mut sprinkled);
        assert_eq!(
            markdown_round_trip_loss(&sprinkled, &kind, &CTX, &id_of),
            verdict,
            "defaults changed the verdict: {sprinkled}"
        );
        let what = match verdict {
            None => {
                let back = read_back(&to_markdown(&doc, &kind, &CTX), &kind)
                    .unwrap_or_else(|e| panic!("said lossless, but doesn't read back: {e:?}"));
                assert_eq!(
                    markdown_normal(&back, &CTX),
                    markdown_normal(&doc, &CTX),
                    "said lossless: {doc}"
                );
                "nothing".to_owned()
            }
            Some(reason) => match reason.split_once(" at ") {
                Some((what, _)) => what.to_owned(),
                None if reason.starts_with("Markdown that doesn't read back") => reason,
                None => panic!("{reason:?} says neither what nor where: {doc}"),
            },
        };
        *seen.entry(what).or_default() += 1;
    }
    for what in NAMED.iter().chain(&["nothing"]) {
        assert!(seen.contains_key(*what), "never {what}: {seen:?}");
    }
    // Each loss added above is named, never left as a bare difference.
    assert!(!seen.contains_key("a difference"), "{seen:?}");
}
