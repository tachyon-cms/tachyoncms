//! Seeded round-trip fuzz for Markdown: random rich text through `to_markdown` and back
//! through `from_markdown` must come back as written, once what Markdown can't say is
//! normalised the documented way (W1-R34, R35, R37, R38, R39).

use serde_json::{Map, Value, json};

use super::loss::first_difference;
use super::normal::{ORDER, br, empty, para};
use super::{
    MAX_START, RenderCtx, UploadView, from_markdown, from_markdown_with_files, local_files_mut,
    markdown_normal, slug_refs_mut, to_markdown,
};
use crate::schema::{Field, FieldKind};
use crate::validate::FieldError;

/// A callout holding text (which may hold an aside holding text, and files) and a video
/// leaf, and files from `media` whose nodes carry a caption, a number and a note.
pub(super) fn field() -> Field {
    serde_json::from_value(json!({"name": "body", "type": "richText",
        "relationTo": ["posts", "authors", "media"],
        "upload": {"collections": {"media": {"fields": [
            {"name": "caption", "type": "text"},
            {"name": "n", "type": "number"},
            {"name": "note", "type": "richText"}
        ]}}}, "blocks": [
        {"slug": "callout", "fields": [
            {"name": "kind", "type": "text"},
            {"name": "body", "type": "richText", "relationTo": ["posts", "media"],
             "upload": {"collections": {"media": {}}}, "blocks": [
                {"slug": "aside", "fields": [
                    {"name": "tone", "type": "text"},
                    {"name": "text", "type": "richText"}]}
            ]}
        ]},
        {"slug": "video", "fields": [
            {"name": "url", "type": "text", "required": true},
            {"name": "start", "type": "number"},
            {"name": "autoplay", "type": "boolean"},
            {"name": "meta", "type": "json"}
        ]}
    ]}))
    .unwrap()
}

/// xorshift64: the same cases every run.
pub(super) struct Rng(pub(super) u64);

impl Rng {
    pub(super) fn n(&mut self, m: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % m as u64) as usize
    }

    pub(super) fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
        xs[self.n(xs.len())]
    }
}

/// Markdown's punctuation and markers, line breaks, entities and awkward Unicode.
const FRAGS: &[&str] = &[
    "a",
    "b",
    "1",
    " ",
    "\t",
    "*",
    "_",
    // Inside a word an `_` is written bare; beside a symbol or an edge, escaped.
    "x86_64",
    "a__b",
    "1_",
    "_z",
    "\u{24b6}_",
    "~",
    "`",
    "``",
    "[",
    "]",
    "]:",
    "!",
    "&",
    "#",
    "\\",
    "<",
    ">",
    "|",
    "é",
    "\u{2014}",
    "\u{24B6}",
    "e\u{301}",
    "\u{a0}",
    "中",
    "(",
    ")",
    ":",
    "-",
    "=",
    "+",
    ".",
    "'",
    "\"",
    "\u{200b}",
    "\u{3000}",
    "$",
    "\u{20ac}",
    "<u>",
    "<br>",
    "**",
    "__",
    "&amp;",
    "&#32;",
    "\u{ff01}",
    "\u{2028}",
    "\u{85}",
    "\u{c}",
    "\u{b}",
    "\u{ad}",
    "\n",
    "\r",
    "\r\n",
    "<br/>",
    "<BR>",
    "::",
    ":::",
    "{",
    "}",
    "doc:",
    "]: x \"",
    "]: x '",
    "\u{301}",
    "\u{2029}",
    "\u{feff}",
    "&#10;",
    "<script>",
    "[x](/y)",
    "<!--",
    "-->",
    "1.",
    "- ",
    "> ",
    "   ",
    "\\\\",
    "&lt;br&gt;",
    "\u{1F600}",
    "<https://x.y>",
    "www.x.com",
];

/// Hostile directive attribute values.
const VALS: &[&str] = &[
    "a",
    " ",
    "\"",
    "\r\n",
    "\r",
    "\n",
    "\\",
    "\\n",
    "}",
    "{",
    "=",
    "é",
    "中",
    "\t",
    "::",
    ":::",
    "<br>",
    "<script>",
    "]:",
    "#",
    "\u{85}",
    "\u{2028}",
    "`",
    "```",
    "&amp;",
    "x y",
    "\u{1F600}",
    "\"}",
    "\\\"",
];

/// Documents links may name: collection, ID and slug.
pub(super) const DOCS: &[(&str, &str, &str)] = &[
    ("posts", "0199d5c4-0000-7000-8000-0000000000a1", "hello"),
    (
        "posts",
        "0199d5c4-0000-7000-8000-0000000000a2",
        "my-first-post",
    ),
    ("authors", "0199d5c4-0000-7000-8000-0000000000b1", "ann"),
    ("authors", "0199d5c4-0000-7000-8000-0000000000b2", "b-2"),
];

/// Files upload nodes may hold: the first readable, its alt text hostile; the second not.
pub(super) const FILES: &[&str] = &[
    "0199d5c4-0000-7000-8000-0000000000d1",
    "0199d5c4-0000-7000-8000-0000000000d2",
];

/// The render context's file: `FILES[0]` reads, with alt text Markdown must escape.
fn file(to: &str, v: &Value) -> Option<UploadView> {
    (to == "media" && v.as_str() == Some(FILES[0])).then(|| UploadView {
        url: "/api/media/file/a.png".into(),
        width: Some(8),
        height: None,
        alt: Some("a *b* ](x) ![c] \\ \n|".into()),
        mime_type: "image/png".into(),
        filename: "a.png".into(),
        srcset: Vec::new(),
        sources: Vec::new(),
    })
}

fn no_text(_: &str, _: &Value) -> Option<String> {
    None
}

/// The slug of each of `DOCS`.
fn slug(to: &str, v: &Value) -> Option<String> {
    DOCS.iter()
        .find(|d| d.0 == to && Some(d.1) == v.as_str())
        .map(|d| d.2.to_owned())
}

/// The ID of the document `slug` names in `to`, among `DOCS`.
pub(super) fn id_of(to: &str, slug: &str) -> Option<String> {
    DOCS.iter()
        .find(|d| d.0 == to && d.2 == slug)
        .map(|d| d.1.to_owned())
}

/// The fuzz's render context: slugs from `DOCS`, files from `file`, nothing else.
pub(super) const CTX: RenderCtx<'static> = RenderCtx {
    link_url: &no_text,
    title: &no_text,
    slug: &slug,
    upload: &file,
};

fn text(r: &mut Rng) -> String {
    (0..1 + r.n(3)).map(|_| r.pick(FRAGS)).collect()
}

fn val(r: &mut Rng) -> String {
    (0..r.n(4)).map(|_| r.pick(VALS)).collect()
}

fn target(r: &mut Rng, rels: &[&str]) -> Option<(&'static str, &'static str)> {
    let found: Vec<_> = DOCS.iter().filter(|d| rels.contains(&d.0)).collect();
    match found.is_empty() {
        true => None,
        false => {
            let d = found[r.n(found.len())];
            Some((d.0, d.1))
        }
    }
}

/// Text nodes under random marks, with hard breaks anywhere.
fn inline(r: &mut Rng, rels: &[&str], breaks: bool) -> Vec<Value> {
    let mut nodes = Vec::new();
    for i in 0..1 + r.n(6) {
        if breaks && r.n(5) == 0 && (i > 0 || r.n(3) == 0) {
            nodes.push(br());
            if r.n(4) == 0 {
                nodes.push(br());
            }
        }
        let s = text(r);
        let mut marks = Vec::new();
        for m in ORDER {
            if r.n(3) == 0 {
                marks.push(match (m, r.n(3), target(r, rels)) {
                    ("link", 0, Some((to, v))) => {
                        json!({"type": "link", "attrs": {"doc": {"relationTo": to, "value": v}}})
                    }
                    ("link", ..) => {
                        let href = r.pick(&["/a", "/b", "https://x.y/(p)", "#t", "/a|b", "/]:"]);
                        json!({"type": "link", "attrs": {"href": href}})
                    }
                    (m, ..) => json!({"type": m}),
                });
            }
        }
        nodes.push(match marks.is_empty() {
            true => json!({"type": "text", "text": s}),
            false => json!({"type": "text", "text": s, "marks": marks}),
        });
    }
    if breaks && r.n(8) == 0 {
        nodes.push(br());
    }
    nodes
}

/// Which rich text a block sits in: the field's, a callout's or an aside's (or a file's
/// note, which is as plain).
#[derive(Clone, Copy)]
pub(super) enum In {
    Root,
    Callout,
    Aside,
}

/// An upload node of either file, if text at `at` holds files; at the root, with fields.
fn upload(r: &mut Rng, at: In, depth: usize) -> Option<Value> {
    let mut attrs = json!({"relationTo": "media", "value": FILES[r.n(FILES.len())]});
    match at {
        In::Aside => return None,
        In::Callout => {}
        In::Root => {
            let mut fields = Map::new();
            if r.n(2) == 0 {
                fields.insert("caption".into(), val(r).into());
            }
            if r.n(3) == 0 {
                fields.insert(
                    "n".into(),
                    [json!(30), json!(-2), json!(1.5)][r.n(3)].clone(),
                );
            }
            if r.n(3) == 0 {
                let note = json!({"type": "doc", "content": blocks(r, In::Aside, depth + 1, 2)});
                fields.insert("note".into(), note);
            }
            attrs["fields"] = fields.into();
        }
    }
    Some(json!({"type": "upload", "attrs": attrs}))
}

impl In {
    fn rels(self) -> &'static [&'static str] {
        match self {
            In::Root => &["posts", "authors"],
            In::Callout => &["posts"],
            In::Aside => &[],
        }
    }
}

pub(super) fn blocks(r: &mut Rng, at: In, depth: usize, max: usize) -> Vec<Value> {
    (0..1 + r.n(max))
        .map(|_| match r.n(8) {
            0 => empty(),
            _ => block(r, at, depth),
        })
        .collect()
}

fn block(r: &mut Rng, at: In, depth: usize) -> Value {
    let rels = at.rels();
    // Deep in lists, quotes and cells too.
    if r.n(12) == 0
        && let Some(file) = upload(r, at, depth)
    {
        return file;
    }
    match r.n(if depth >= 3 { 4 } else { 14 }) {
        0 | 1 => para(inline(r, rels, true)),
        2 => {
            json!({"type": "heading", "attrs": {"level": 1 + r.n(6)}, "content": inline(r, rels, true)})
        }
        3 => {
            let parts = [
                "a", "\n", "```", "~~~", " ", "\t", "<br>", ":::", "\r\n", "é", "\r",
            ];
            let code: String = (0..r.n(4)).map(|_| r.pick(&parts)).collect();
            let mut n = json!({"type": "codeBlock"});
            if !code.is_empty() {
                n["content"] = json!([{"type": "text", "text": code}]);
            }
            if r.n(2) == 0 {
                n["attrs"] = json!({"language": r.pick(&["rust", "c++", "a_b-c"])});
            }
            n
        }
        4 => json!({"type": "horizontalRule"}),
        5 => match r.n(4) {
            0 => json!({"type": "blockquote", "content": [empty()]}),
            _ => json!({"type": "blockquote", "content": blocks(r, at, depth + 1, 3)}),
        },
        6 | 7 => list(r, at, depth),
        8 => {
            let cols = 1 + r.n(3);
            // Some tables have no header row, as an editor allows.
            let headed = r.n(4) != 0;
            let rows: Vec<Value> = (0..1 + r.n(3))
                .map(|i| {
                    let t = if i == 0 && headed {
                        "tableHeader"
                    } else {
                        "tableCell"
                    };
                    let cells: Vec<Value> = (0..cols)
                        .map(|_| {
                            let content = match r.n(6) {
                                0 => blocks(r, at, 3, 2),
                                1 => vec![empty()],
                                2 => upload(r, at, 3).map_or_else(|| vec![empty()], |f| vec![f]),
                                _ => vec![para(inline(r, rels, true))],
                            };
                            json!({"type": t, "content": content})
                        })
                        .collect();
                    json!({"type": "tableRow", "content": cells})
                })
                .collect();
            json!({"type": "table", "content": rows})
        }
        9 => match target(r, rels) {
            Some((to, v)) => {
                json!({"type": "relationship", "attrs": {"relationTo": to, "value": v}})
            }
            None => para(inline(r, rels, false)),
        },
        // A paragraph that is only hard breaks: an empty line in an editor.
        10 => para((0..1 + r.n(2)).map(|_| br()).collect()),
        11 => upload(r, at, depth).unwrap_or_else(|| para(inline(r, rels, true))),
        _ => match at {
            In::Root if r.n(2) == 0 => {
                let mut fields = Map::new();
                fields.insert("url".into(), format!("u{}", val(r)).into());
                if r.n(2) == 0 {
                    fields.insert(
                        "start".into(),
                        [json!(30), json!(-2), json!(1.5), json!(0)][r.n(4)].clone(),
                    );
                }
                if r.n(2) == 0 {
                    fields.insert("autoplay".into(), json!(r.n(2) == 0));
                }
                if r.n(2) == 0 {
                    let s = val(r);
                    let meta = [
                        json!(s),
                        json!({"k": s, "n": [1, null]}),
                        json!(7),
                        json!({"type": "doc", "content": []}),
                    ];
                    fields.insert("meta".into(), meta[r.n(4)].clone());
                }
                json!({"type": "block", "attrs": {"blockType": "video", "fields": fields}})
            }
            In::Root => {
                let mut fields = Map::new();
                if r.n(2) == 0 {
                    fields.insert("kind".into(), val(r).into());
                }
                if r.n(5) != 0 {
                    fields.insert(
                        "body".into(),
                        json!({"type": "doc", "content": blocks(r, In::Callout, depth + 1, 3)}),
                    );
                }
                json!({"type": "block", "attrs": {"blockType": "callout", "fields": fields}})
            }
            In::Callout => {
                let mut fields = Map::new();
                if r.n(2) == 0 {
                    fields.insert("tone".into(), val(r).into());
                }
                fields.insert(
                    "text".into(),
                    json!({"type": "doc", "content": blocks(r, In::Aside, depth + 1, 3)}),
                );
                json!({"type": "block", "attrs": {"blockType": "aside", "fields": fields}})
            }
            In::Aside => para(inline(r, rels, true)),
        },
    }
}

/// A bullet, ordered or task list, its items' first blocks often empty or a list.
fn list(r: &mut Rng, at: In, depth: usize) -> Value {
    let rels = at.rels();
    // Bullets twice as often: only they can stack into `- - -` (W1-R43).
    let kind = r.pick(&["bulletList", "bulletList", "orderedList", "taskList"]);
    let items: Vec<Value> = (0..1 + r.n(3))
        .map(|_| {
            // Lists opening with a list nest empty items onto one line (W1-R43).
            let mut content = vec![match r.n(4) {
                0 if r.n(2) == 0 => block(r, at, depth + 1),
                0 => empty(),
                1 if depth < 4 => list(r, at, depth + 1),
                _ => para(inline(r, rels, true)),
            }];
            if r.n(3) == 0 {
                content.push(block(r, at, depth + 1));
            }
            match kind {
                "taskList" => json!({"type": "taskItem", "attrs": {"checked": r.n(2) == 0}, "content": content}),
                _ => json!({"type": "listItem", "content": content}),
            }
        })
        .collect();
    let mut n = json!({"type": kind, "content": items});
    if kind == "orderedList" && r.n(3) == 0 {
        // Up to the cap, where the last number is still nine digits (W1-R41).
        let start = match r.n(4) {
            0 => MAX_START - r.n(3) as u64,
            1 => r.n(MAX_START as usize + 1) as u64,
            _ => r.n(4) as u64,
        };
        n["attrs"] = json!({ "start": start });
    }
    n
}

/// Drops the upload nodes the fuzz's context can't read (`FILES[1]`), as the writer
/// leaves them out (R24): applied before `markdown_normal`. In a cell one becomes a node
/// that says nothing instead, so a cell it shared with a readable file still reads as
/// text, not as that file alone (R39, #325).
fn strip_unreadable(v: &mut Value) {
    let unreadable = |n: &Value| n["type"] == "upload" && n["attrs"]["value"] != FILES[0];
    let Value::Object(o) = v else {
        if let Value::Array(a) = v {
            a.retain(|n| !unreadable(n));
            a.iter_mut().for_each(strip_unreadable);
        }
        return;
    };
    if matches!(
        o.get("type").and_then(Value::as_str),
        Some("tableCell" | "tableHeader")
    ) && let Some(Value::Array(content)) = o.get_mut("content")
    {
        for n in content.iter_mut().filter(|n| unreadable(n)) {
            *n = json!({"type": "relationship"});
        }
    }
    o.values_mut().for_each(strip_unreadable);
}

/// Runs `cases` documents from `make` through Markdown and back, and fails with the first
/// few that don't come back as `markdown_normal` says they should.
fn run(seed: u64, cases: usize, make: impl Fn(&mut Rng, usize) -> Value) {
    let kind: FieldKind = field().kind;
    let ctx = CTX;
    let mut r = Rng(seed);
    let mut failures = Vec::new();
    for case in 0..cases {
        let doc = make(&mut r, case);
        let markdown = to_markdown(&doc, &kind, &ctx);
        let back = read_back(&markdown, &kind);
        let mut want = doc.clone();
        strip_unreadable(&mut want);
        let want = markdown_normal(&want, &ctx);
        match &back {
            Ok(got) if *got == want => {}
            Ok(got) => {
                let (at, how) = first_difference(&want, got);
                failures.push(format!("{}: {how}\n{markdown:?}", at.join(".")));
            }
            Err(e) => failures.push(format!("{e:?}\n{markdown:?}")),
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {cases} failed; first:\n{}",
        failures.len(),
        failures
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n")
    );
}

/// `markdown` as `from_markdown` reads it, each slug reference named by its ID in `DOCS`
/// (`?` for none).
pub(super) fn read_back(markdown: &str, kind: &FieldKind) -> Result<Value, Vec<FieldError>> {
    let mut back = from_markdown(markdown, kind)?;
    slug_refs_mut(&mut back, kind, &mut |_, link| {
        let slug = link.remove("slug").unwrap();
        link.remove("line");
        let to = link["relationTo"].as_str().unwrap();
        let id = id_of(to, slug.as_str().unwrap()).unwrap_or_else(|| "?".into());
        link.insert("value".into(), id.into());
    });
    Ok(back)
}

/// Inline text in every context a line of it can sit in, beside break-only paragraphs.
#[test]
fn markdown_fuzz_round_trips() {
    run(0x9e37_79b9_7f4a_7c15, 15_000, |r, case| {
        let content = inline(r, In::Root.rels(), true);
        let mut paras = vec![para(content.clone())];
        if r.n(3) == 0 {
            paras.insert(r.n(2), para(vec![br()]));
        }
        let body = |paras: Vec<Value>| json!({"type": "doc", "content": paras});
        let wrapped = match case % 6 {
            0 => paras,
            1 => vec![json!({"type": "heading", "attrs": {"level": 2}, "content": content})],
            2 => vec![json!({"type": "blockquote", "content": paras})],
            3 => vec![
                json!({"type": "orderedList", "content": [{"type": "listItem", "content": paras}]}),
            ],
            4 => vec![
                json!({"type": "table", "content": [{"type": "tableRow", "content": [
                    {"type": "tableHeader", "content": [para(content)]}
                ]}]}),
            ],
            _ => {
                // A callout's text may only link to posts.
                let mut paras = paras;
                for p in &mut paras {
                    strip_links(p);
                }
                vec![
                    json!({"type": "block", "attrs": {"blockType": "callout", "fields": {"body": body(paras)}}}),
                ]
            }
        };
        body(wrapped)
    });
}

/// Drops doc links to anything but posts from `v`'s marks.
fn strip_links(v: &mut Value) {
    if let Some(Value::Array(content)) = v.get_mut("content") {
        for n in content {
            if let Some(Value::Array(marks)) = n.get_mut("marks") {
                marks.retain(|m| {
                    m.pointer("/attrs/doc/relationTo")
                        .is_none_or(|t| t == "posts")
                });
                if marks.is_empty() {
                    n.as_object_mut().unwrap().remove("marks");
                }
            }
        }
    }
}

/// Whole documents: lists, task lists and nesting, quotes, tables, code, directives with
/// hostile attributes, references, doc links and break-only paragraphs.
#[test]
fn markdown_block_fuzz_round_trips() {
    run(
        0x5dee_ce66_d1ce_4e5b,
        2_500,
        |r, _| json!({"type": "doc", "content": blocks(r, In::Root, 0, 4)}),
    );
}

/// Untrusted Markdown built around images and file directives: refused or read, never a
/// panic, and anything read holds upload nodes only where an image or directive named a
/// `media:` file. Read for content push, the same, with a local file only where an image is.
#[test]
fn markdown_image_input_fuzz() {
    const PARTS: &[&str] = &[
        "![",
        "![x](media:",
        "](",
        ")",
        "media:",
        "media:media/",
        "media:posts/",
        "0199d5c4-0000-7000-8000-0000000000d1",
        "nope",
        "/",
        "./a.png",
        "https://x.y/a.png",
        "x",
        " ",
        "\n",
        "\n\n",
        "[",
        "]",
        "*",
        "**",
        "> ",
        "- ",
        "1. ",
        "| a |\n| --- |\n| ",
        " |",
        "`",
        "<u>",
        "</u>",
        " \"t\"",
        "<",
        ">",
        "#",
        "\\",
        "::",
        ":::callout\n",
        "\n:::",
        "::media:",
        ":::media:media/",
        "{caption=\"c\"}",
        "{note=\"x\"}",
        "{n=\"1\"}",
        // Upload nodes written by hand, naming a local file, in a block's rich text: at the
        // top of its text and inside a block in it.
        r#"::callout{body="{\"type\":\"doc\",\"content\":[{\"type\":\"upload\",\"attrs\":{\"relationTo\":\"media\",\"value\":\"0199d5c4-0000-7000-8000-0000000000d1\",\"path\":\"./a.png\"}}]}"}"#,
        r#"::callout{body="{\"type\":\"doc\",\"content\":[{\"type\":\"block\",\"attrs\":{\"blockType\":\"aside\",\"fields\":{\"text\":{\"type\":\"doc\",\"content\":[{\"type\":\"upload\",\"attrs\":{\"path\":\"./a.png\",\"alt\":\"\",\"line\":1}}]}}}}]}"}"#,
    ];
    let kind = field().kind;
    let mut r = Rng(0x2545_f491_4f6c_dd1d);
    let mut written = 0;
    for _ in 0..20_000 {
        let src: String = (0..1 + r.n(12)).map(|_| r.pick(PARTS)).collect();
        // Content push's reading: a local file per image at most, and where the server's
        // reads, the same document.
        let with_files = from_markdown_with_files(&src, &kind);
        if let Ok(doc) = &with_files {
            let mut local = 0;
            local_files_mut(&mut doc.clone(), &kind, &mut |_, _| local += 1);
            // An image, or a `::media:` directive naming a path.
            let named = src.matches("![").count() + src.matches("::media:").count();
            assert!(local <= named, "{src:?} read as {doc}");
        }
        written += usize::from(with_files.as_ref().is_err_and(|e| {
            e.iter()
                .any(|e| e.message.contains("upload node naming a local file"))
        }));
        let Ok(doc) = from_markdown(&src, &kind) else {
            continue;
        };
        assert_eq!(with_files.as_ref(), Ok(&doc), "{src:?}");
        let mut found = 0;
        super::each_node(&doc, &mut |n| found += usize::from(n["type"] == "upload"));
        // `:::media:` holds a `::media:`, so each directive counts once.
        let named = src.matches("](media:").count() + src.matches("::media:").count();
        assert!(found <= named, "{src:?} read as {doc}");
    }
    assert!(written > 0, "no written local file was read");
}

/// Normalising twice changes nothing: the block fuzz's first 500 documents.
#[test]
fn markdown_normal_is_idempotent() {
    let ctx = CTX;
    let mut r = Rng(0x5dee_ce66_d1ce_4e5b);
    for _ in 0..500 {
        let doc = json!({"type": "doc", "content": blocks(&mut r, In::Root, 0, 4)});
        let once = markdown_normal(&doc, &ctx);
        let twice = markdown_normal(&once, &ctx);
        let (at, how) = first_difference(&once, &twice);
        assert_eq!(once, twice, "{}: {how}", at.join("."));
    }
}
