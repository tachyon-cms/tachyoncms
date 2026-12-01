//! What a list read spends walking rich text, next to serialising the same documents.
//! `cargo test --release -p tachyon-core --test read_cost -- --ignored --nocapture`

use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use tachyon_core::CollectionSchema;
use tachyon_core::access::{has_blocks, strip_to};
use tachyon_core::richtext::{RenderCtx, to_html};
use tachyon_core::validate::{map_relations, relations};

fn schema(blocks: bool) -> CollectionSchema {
    let body = match blocks {
        true => json!({"name": "body", "type": "richText", "relationTo": ["posts", "media"],
            "blocks": [{"slug": "cta", "fields": [{"name": "label", "type": "text"}]}],
            "upload": {"collections": {"media": {"fields": [{"name": "caption", "type": "text"}]}}}}),
        false => json!({"name": "body", "type": "richText"}),
    };
    serde_json::from_value(json!({"slug": "posts", "fields": [
        {"name": "title", "type": "text"}, body]}))
    .unwrap()
}

/// A body of about `nodes` nodes: paragraphs of three texts, one in ten holding a link,
/// with `blocks` block nodes and `uploads` upload nodes spread through it.
fn body(nodes: usize, blocks: usize, uploads: usize) -> Value {
    let id = "00000000-0000-0000-0000-000000000001";
    let para = |i: usize| {
        let marks = match i % 10 {
            0 => json!([{"type": "link", "attrs": {"doc": {"relationTo": "posts", "value": id}}}]),
            _ => json!([{"type": "bold"}]),
        };
        json!({"type": "paragraph", "content": [
            {"type": "text", "text": "Some words in a sentence, "},
            {"type": "text", "text": "a marked run", "marks": marks},
            {"type": "text", "text": " and the end of it."}]})
    };
    let paras = (nodes - blocks - uploads) / 4;
    let mut content: Vec<Value> = (0..paras).map(para).collect();
    for i in 0..blocks {
        let at = i * content.len() / blocks.max(1);
        content.insert(
            at,
            json!({"type": "block", "attrs": {"id": format!("b{i}"),
            "blockType": "cta", "fields": {"label": "Sign up"}}}),
        );
    }
    for i in 0..uploads {
        let at = i * content.len() / uploads.max(1);
        content.insert(
            at,
            json!({"type": "upload", "attrs": {"relationTo": "media",
            "value": id, "fields": {"caption": "A picture"}}}),
        );
    }
    json!({"type": "doc", "content": content})
}

fn docs(n: usize, body: &Value) -> Vec<Map<String, Value>> {
    (0..n)
        .map(|i| {
            json!({"id": format!("doc-{i}"), "title": "A title", "body": body})
                .as_object()
                .unwrap()
                .clone()
        })
        .collect()
}

/// Median of `runs` timings of `f` on a fresh copy of `docs` each time.
fn median(
    docs: &[Map<String, Value>],
    mut f: impl FnMut(&mut Vec<Map<String, Value>>),
) -> Duration {
    let mut times: Vec<Duration> = (0..15)
        .map(|_| {
            let mut d = docs.to_vec();
            let t = Instant::now();
            f(&mut d);
            t.elapsed()
        })
        .collect();
    times.sort();
    times[times.len() / 2]
}

fn report(label: &str, s: &CollectionSchema, docs: &[Map<String, Value>]) {
    let fields = s.data();
    let blocks = has_blocks(fields);
    let strip = median(docs, |d| {
        if blocks {
            for doc in d.iter_mut() {
                strip_to(fields, fields, doc);
            }
        }
    });
    let rels = median(docs, |d| {
        for doc in d.iter() {
            std::hint::black_box(relations(fields, doc));
        }
    });
    let map = median(docs, |d| {
        for doc in d.iter_mut() {
            map_relations(fields, doc, &mut |_, _| None);
        }
    });
    let none = |_: &str, _: &Value| None;
    let ctx = RenderCtx {
        link_url: &none,
        title: &none,
        slug: &none,
        upload: &|_, _| None,
    };
    let html = median(docs, |d| {
        for doc in d.iter() {
            std::hint::black_box(to_html(&doc["body"], &ctx));
        }
    });
    let ser = median(docs, |d| {
        std::hint::black_box(serde_json::to_vec(&*d).unwrap());
    });
    let clone = median(docs, |d| {
        std::hint::black_box(d.clone());
    });
    let pct = |x: Duration| 100.0 * x.as_secs_f64() / ser.as_secs_f64();
    println!(
        "{label}: serialise {ser:.2?} | clone {clone:.2?} | strip {strip:.2?} ({:.0}%) | \
         relations {rels:.2?} ({:.0}%) | map_relations {map:.2?} ({:.0}%) | html {html:.2?}",
        pct(strip),
        pct(rels),
        pct(map),
    );
}

#[test]
#[ignore = "a timing report, not a check"]
fn read_cost() {
    let typical = body(2_000, 50, 20);
    report(
        "100 docs, 2k nodes, blocks+uploads",
        &schema(true),
        &docs(100, &typical),
    );
    report(
        "100 docs, 2k nodes, plain schema  ",
        &schema(false),
        &docs(100, &body(2_000, 0, 0)),
    );
    let worst = body(50_000, 1_250, 500);
    report(
        "1 doc, 50k nodes, blocks+uploads  ",
        &schema(true),
        &docs(1, &worst),
    );
    report(
        "1 doc, 50k nodes, plain schema    ",
        &schema(false),
        &docs(1, &body(50_000, 0, 0)),
    );
}
