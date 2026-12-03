//! Seeded fuzz for `markdown_round_trip_loss`: random rich text, some of it holding what
//! Markdown can't say. Whenever the check says nothing is lost, the round trip is exact;
//! whenever it says something is, it says what and where (D10, M13).

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use super::markdown_fuzz::{CTX, In, Rng, blocks, field, id_of, read_back};
use super::{markdown_round_trip_loss, to_markdown};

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
            by_key(o).into_iter().for_each(|(_, x)| lossy(r, x));
        }
        _ => {}
    }
}

/// `o`'s entries in key order, whatever order the map keeps, so the cases don't hang on it.
fn by_key(o: &mut Map<String, Value>) -> Vec<(&String, &mut Value)> {
    let mut entries: Vec<_> = o.iter_mut().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    entries
}

/// Adds to `v` attributes that say only what Markdown reads back anyway: spans of 1, no
/// column width, `newTab` false or null, no code language, an unchecked task item with
/// no `checked`, a block node's ID (D6), empty `marks`, null `fields` for none, and no
/// `content` for rich text holding only empty paragraphs. A json field's data is left be.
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
            match o.get("type").and_then(Value::as_str) {
                Some("block") if r.n(2) == 0 => {
                    o["attrs"]["id"] = "0199d5c4-0000-7000-8000-0000000000e1".into();
                }
                Some("text") if !o.contains_key("marks") && r.n(4) == 0 => {
                    o.insert("marks".into(), json!([]));
                }
                _ => {}
            }
            if matches!(
                o.get("type").and_then(Value::as_str),
                Some("block" | "upload")
            ) && let Some(Value::Object(a)) = o.get_mut("attrs")
                && a.get("fields").is_none_or(|f| *f == json!({}))
                && r.n(2) == 0
            {
                a.insert("fields".into(), Value::Null);
            }
            if o.get("type").and_then(Value::as_str) == Some("doc")
                && let Some(Value::Array(content)) = o.get("content")
                && !content.is_empty()
                && content.iter().all(|b| *b == json!({"type": "paragraph"}))
                && r.n(2) == 0
            {
                o.remove("content");
            }
            for (k, x) in by_key(o) {
                if k != "meta" {
                    defaults(r, x);
                }
            }
        }
        _ => {}
    }
}

/// Whether `v` has a table cell the writer reshapes: one holding a block that isn't a
/// paragraph, bar a lone upload with no fields, or one whose type isn't its row's.
fn reshapes_a_cell(v: &Value) -> bool {
    match v {
        Value::Array(a) => a.iter().any(reshapes_a_cell),
        Value::Object(o) if o.get("type") == Some(&json!("table")) => {
            let rows = o["content"].as_array().unwrap();
            rows.iter().enumerate().any(|(i, row)| {
                row["content"].as_array().unwrap().iter().any(|cell| {
                    let blocks = cell["content"].as_array().unwrap();
                    let lone_bare_upload = blocks.len() == 1
                        && blocks[0]["type"] == "upload"
                        && [Value::Null, json!({})].contains(&blocks[0]["attrs"]["fields"]);
                    let own = ["tableCell", "tableHeader"][usize::from(i == 0)];
                    cell["type"] != own
                        || !lone_bare_upload && blocks.iter().any(|b| b["type"] != "paragraph")
                })
            })
        }
        Value::Object(o) => o.values().any(reshapes_a_cell),
        _ => false,
    }
}

/// What no normal form may change, tallied from `v` itself: how many nodes of each type
/// but paragraph, text and hard break; how many characters, bar line breaks, each mark
/// type covers; each block and upload node's fields, their rich text left to the
/// counts and absent fields as none; and all the text, bar line breaks, in order.
type Tally = (BTreeMap<String, usize>, Vec<Value>, String);

fn tally(v: &Value, out: &mut Tally) {
    let (counts, fields, all) = out;
    match v {
        Value::Array(a) => a.iter().for_each(|x| tally(x, out)),
        Value::Object(o) => {
            let t = o.get("type").and_then(Value::as_str).unwrap_or("");
            if t == "text" {
                let text = o["text"].as_str().unwrap();
                all.extend(text.chars().filter(|c| !matches!(c, '\n' | '\r')));
                let n = text.chars().filter(|c| !matches!(c, '\n' | '\r')).count();
                let marks = o.get("marks").and_then(Value::as_array);
                for mark in marks.into_iter().flatten().filter(|_| n > 0) {
                    let t = mark["type"].as_str().unwrap();
                    *counts.entry(format!("{t} mark")).or_default() += n;
                }
            } else if !matches!(t, "" | "paragraph" | "hardBreak") {
                *counts.entry(t.to_owned()).or_default() += 1;
            }
            if matches!(t, "block" | "upload") {
                let mut f = o["attrs"].get("fields").cloned().unwrap_or(json!({}));
                for x in f.as_object_mut().into_iter().flat_map(|f| f.values_mut()) {
                    if x["type"] == "doc" {
                        *x = "rich text".into();
                    }
                }
                fields.push(f);
            }
            for (k, x) in o {
                if k != "marks" {
                    tally(x, out);
                }
            }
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
        let reshaped = reshapes_a_cell(&doc);
        let what = match verdict {
            None => {
                assert!(!reshaped, "said lossless, but a cell is reshaped: {doc}");
                let back = read_back(&to_markdown(&doc, &kind, &CTX), &kind)
                    .unwrap_or_else(|e| panic!("said lossless, but doesn't read back: {e:?}"));
                let (mut want, mut got) = (Tally::default(), Tally::default());
                tally(&doc, &mut want);
                tally(&back, &mut got);
                assert_eq!(got, want, "said lossless: {doc}");
                "nothing".to_owned()
            }
            Some(reason) => match reason.split_once(" at ") {
                Some((what, _)) => what.to_owned(),
                None if reason.starts_with("Markdown that doesn't read back") => reason,
                None => panic!("{reason:?} says neither what nor where: {doc}"),
            },
        };
        // Each loss added above is named; only a reshaped cell is a bare difference.
        assert!(
            what != "a difference" || reshaped,
            "a bare difference: {doc}"
        );
        *seen.entry(what).or_default() += 1;
    }
    for what in NAMED.iter().chain(&["nothing", "a difference"]) {
        assert!(seen.contains_key(*what), "never {what}: {seen:?}");
    }
}
