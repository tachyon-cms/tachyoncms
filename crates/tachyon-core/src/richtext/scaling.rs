//! Scaling guard (W1-R46): every render and parse path, on the worst shapes known, at the
//! node limit. Each run stays inside a generous debug bound of CPU time, and the loops that
//! once went quadratic count their steps. Steps, not timing ratios, are the growth check: a
//! ratio flakes on a loaded machine (W1-R47).

use std::cell::Cell;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{Value, json};

use super::html_in::MAX_HTML;
use super::{
    HtmlCtx, MAX_DEPTH, MAX_NODES, RenderCtx, UploadView, from_html, from_markdown,
    from_markdown_with_files, restore_unseen, to_html, to_markdown, to_text, validate,
};
use crate::schema::{Field, FieldKind};

thread_local!(pub(super) static STEPS: Cell<usize> = const { Cell::new(0) });

/// The most CPU time one run may take, in a debug build: a guard against a hang, which
/// other work on the machine doesn't add to. It's no growth check: the step counts are, and
/// they only see loops that call `step()` or `steps()` (W1-R47). A new loop over nodes,
/// marks, lines or text must call one, or this bound is all that stands between it and
/// quadratic work. The slowest path takes about 2s on an idle laptop.
const BOUND: Duration = Duration::from_secs(60);

/// A field that turns every feature on, links to posts, offers a `cta` block and holds
/// files from `media`.
fn kind() -> FieldKind {
    let f: Field = serde_json::from_value(json!({"name": "body", "type": "richText",
        "relationTo": ["posts", "media"],
        "blocks": [{"slug": "cta", "fields": [{"name": "label", "type": "text"}]}],
        "upload": {"collections": {"media": {"fields": [{"name": "caption", "type": "text"}]}}}}))
    .unwrap();
    f.kind
}

fn doc(content: Vec<Value>) -> Value {
    json!({"type": "doc", "content": content})
}

fn text(s: &str, marks: Value) -> Value {
    json!({"type": "text", "text": s, "marks": marks})
}

/// `n` nodes of headings with the same text.
fn same_headings(n: usize) -> Value {
    let h =
        json!({"type": "heading", "attrs": {"level": 2}, "content": [text("Intro", json!([]))]});
    doc(vec![h; n / 2])
}

/// `n` empty headings: two bytes each in Markdown.
fn empty_headings(n: usize) -> Value {
    doc(vec![json!({"type": "heading", "attrs": {"level": 1}}); n])
}

/// One paragraph of one-character texts, each under different marks from the last.
fn marked_runs(n: usize) -> Value {
    let marks = [
        json!([{"type": "bold"}]),
        json!([{"type": "italic"}]),
        json!([{"type": "code"}]),
        json!([{"type": "link", "attrs": {"href": "/a"}}]),
        json!([{"type": "strike"}]),
        json!([{"type": "bold"}, {"type": "italic"}]),
        json!([{"type": "underline"}]),
        json!([{"type": "link", "attrs": {"href": "/b"}}]),
    ];
    let texts = ["a", ".", "é", "_"];
    let content: Vec<Value> = (0..n - 1)
        .map(|i| text(texts[i % texts.len()], marks[i % marks.len()].clone()))
        .collect();
    doc(vec![json!({"type": "paragraph", "content": content})])
}

/// Blockquotes nested to the depth limit around paragraphs of text.
fn deep(n: usize) -> Value {
    let p = json!({"type": "paragraph", "content": [text("deep", json!([]))]});
    let mut node = json!({"type": "blockquote", "content": vec![p; (n - MAX_DEPTH) / 2]});
    for _ in 0..MAX_DEPTH - 3 {
        node = json!({"type": "blockquote", "content": [node]});
    }
    doc(vec![node])
}

/// `n` block nodes, each with an ID and a field.
fn blocks(n: usize) -> Value {
    doc((0..n)
        .map(|i| {
            let id = format!("0199d5c4-0000-7000-8000-{i:012x}");
            json!({"type": "block", "attrs": {"blockType": "cta", "id": id, "fields": {"label": "Go"}}})
        })
        .collect())
}

/// `n` upload nodes, each with a caption.
fn uploads(n: usize) -> Value {
    doc((0..n)
        .map(|i| {
            let id = format!("0199d5c4-0000-7000-8000-{i:012x}");
            json!({"type": "upload", "attrs": {"relationTo": "media", "value": id, "fields": {"caption": "C"}}})
        })
        .collect())
}

/// One paragraph of touching links, alternating between two places.
fn links(n: usize) -> Value {
    let content: Vec<Value> = (0..n - 1)
        .map(|i| {
            let href = ["https://example.com/a", "/b"][i % 2];
            text("x", json!([{"type": "link", "attrs": {"href": href}}]))
        })
        .collect();
    doc(vec![json!({"type": "paragraph", "content": content})])
}

/// One paragraph of text and hard breaks, one after the other.
fn breaks(n: usize) -> Value {
    let content: Vec<Value> = (0..n - 1)
        .map(|i| match i % 2 {
            0 => text("a", json!([])),
            _ => json!({"type": "hardBreak"}),
        })
        .collect();
    doc(vec![json!({"type": "paragraph", "content": content})])
}

/// One paragraph of non-ASCII text, bold and plain in turn: every run needs a flank fix.
fn flanked(n: usize) -> Value {
    let content: Vec<Value> = (0..n - 1)
        .map(|i| match i % 2 {
            0 => text("é", json!([{"type": "bold"}])),
            _ => text("é", json!([])),
        })
        .collect();
    doc(vec![json!({"type": "paragraph", "content": content})])
}

type Shape = fn(usize) -> Value;

const SHAPES: &[(&str, Shape)] = &[
    ("same-text headings", same_headings),
    ("empty headings", empty_headings),
    ("marked runs", marked_runs),
    ("deep nesting", deep),
    ("block nodes", blocks),
    ("upload nodes", uploads),
    ("links", links),
    ("hard breaks", breaks),
    ("flank fixes", flanked),
];

/// Each shape at the node limit.
fn corpus() -> &'static [(&'static str, Value)] {
    static CORPUS: OnceLock<Vec<(&str, Value)>> = OnceLock::new();
    CORPUS.get_or_init(|| {
        SHAPES
            .iter()
            .map(|(name, shape)| (*name, shape(MAX_NODES)))
            .collect()
    })
}

/// Every upload node's file is a readable image with two sizes, so each renders in full.
fn render<T>(f: impl FnOnce(&RenderCtx) -> T) -> T {
    let none = |_: &str, _: &Value| None;
    let file = |_: &str, _: &Value| {
        Some(UploadView {
            url: "/api/media/file/a.png".into(),
            width: Some(800),
            height: Some(600),
            alt: Some("A *cover* [x]".into()),
            mime_type: "image/png".into(),
            filename: "a.png".into(),
            srcset: vec![("/api/media/file/a-400x300.png".into(), 400)],
            sources: vec![(
                "image/webp".into(),
                vec![("/api/media/file/a-400x300.webp".into(), 400)],
            )],
        })
    };
    f(&RenderCtx {
        link_url: &none,
        title: &none,
        slug: &none,
        upload: &file,
    })
}

/// The CPU time `op` takes on `input`, the best of `runs`, and the steps it counts a run.
fn measure<T>(input: &T, op: &impl Fn(&T), runs: usize) -> (Duration, usize) {
    STEPS.with(|s| s.set(0));
    let mut best = Duration::MAX;
    for _ in 0..runs {
        let start = crate::cpu_time();
        op(input);
        best = best.min(crate::cpu_time() - start);
    }
    (best, STEPS.with(Cell::get) / runs)
}

/// Runs `op` on each shape's `input`, made from the full shape: inside `BOUND`, and at most
/// 8 counted steps a node.
fn guard<T>(path: &str, input: impl Fn(&Value) -> T, op: impl Fn(&T)) {
    for ((name, full), (_, shape)) in corpus().iter().zip(SHAPES) {
        let full = input(full);
        op(&full); // warm-up: first-touch allocation isn't the path's own cost
        let (t_full, steps) = measure(&full, &op, 3);
        eprintln!("{path} on {name}: {t_full:?} (steps: {steps})");
        // Steps first: they're the guard a machine's speed can't sway (W1-R47).
        assert!(
            steps <= 8 * MAX_NODES,
            "{path} on {name} took {steps} steps for {MAX_NODES} nodes"
        );
        // And they grow with the input: twice the nodes, about twice the steps.
        let (_, half) = measure(&input(&shape(MAX_NODES / 2)), &op, 1);
        assert!(
            steps <= 2 * half + 64,
            "{path} on {name} took {half} steps at half size, {steps} at full"
        );
        assert!(t_full < BOUND, "{path} on {name} took {t_full:?}");
    }
}

#[test]
fn the_shapes_are_legal_and_at_the_limit() {
    let count = |v: &Value| {
        let mut n = 0;
        super::each_node(v, &mut |_| n += 1);
        n - 1
    };
    for (name, full) in corpus() {
        assert!(validate(full, &kind(), "body").is_ok(), "{name}");
        let n = count(full);
        assert!(
            n > MAX_NODES * 99 / 100 && n <= MAX_NODES,
            "{name}: {n} nodes"
        );
    }
}

#[test]
fn html_scales_with_its_input() {
    guard(
        "to_html",
        |v| v.clone(),
        |v| {
            render(|ctx| to_html(v, ctx));
        },
    );
}

#[test]
fn markdown_scales_with_its_input() {
    let kind = kind();
    guard(
        "to_markdown",
        |v| v.clone(),
        |v| {
            render(|ctx| to_markdown(v, &kind, ctx));
        },
    );
}

#[test]
fn text_scales_with_its_input() {
    guard(
        "to_text",
        |v| v.clone(),
        |v| {
            render(|ctx| to_text(v, ctx));
        },
    );
}

#[test]
fn validation_scales_with_its_input() {
    let kind = kind();
    guard(
        "validate",
        |v| v.clone(),
        |v| {
            assert!(validate(v, &kind, "body").is_ok());
        },
    );
}

/// From each shape's own Markdown, cut at a line end to the 1 MiB Markdown may be at most
/// so the parser does the whole job rather than refusing it.
#[test]
fn markdown_input_scales_with_its_input() {
    let kind = kind();
    let fit = |v: &Value| {
        let md = render(|ctx| to_markdown(v, &kind, ctx));
        let most = 1 << 20;
        match md.len() <= most {
            true => md,
            false => md[..md.as_bytes()[..most]
                .iter()
                .rposition(|&b| b == b'\n')
                .unwrap()]
                .to_owned(),
        }
    };
    guard("from_markdown", fit, |md| {
        assert!(from_markdown(md, &kind).is_ok());
    });
    guard("from_markdown_with_files", fit, |md| {
        assert!(from_markdown_with_files(md, &kind).is_ok());
    });
}

/// From each shape's own HTML, cut at a tag's start to the 2 MiB a body may be at most,
/// so the reader does the whole job rather than keeping the body whole.
#[test]
fn from_html_scales_linearly() {
    let kind = kind();
    let fit = |v: &Value| {
        let html = render(|ctx| to_html(v, ctx));
        match html.len() <= MAX_HTML {
            true => html,
            false => html[..html.as_bytes()[..MAX_HTML]
                .iter()
                .rposition(|&b| b == b'<')
                .unwrap()]
                .to_owned(),
        }
    };
    let ctx = HtmlCtx {
        kind: &kind,
        images: &|_| None,
        internal: &|_| None,
    };
    guard("from_html", fit, |html| {
        let (doc, losses) = from_html(html, &ctx);
        assert_eq!(losses.get("invalid"), 0);
        assert!(validate(&doc, &kind, "body").is_ok());
    });
}

/// A Markdown write's restore looks for each hidden link's text near where it was, so a line
/// of many hidden links sent back as one long line costs the links, not links times the line.
#[test]
fn hidden_links_go_back_without_scanning_the_whole_line() {
    let kind = kind();
    let hidden = json!([{"type": "link", "attrs": {"doc":
        {"relationTo": "posts", "value": "0199d5c4-0000-7000-8000-0000000000a2"}}}]);
    let n = 20_000;
    let old = doc(vec![
        json!({"type": "paragraph", "content": vec![text("q", hidden); n]}),
    ]);
    let line = "z".repeat(1 << 20);
    let new = doc(vec![
        json!({"type": "paragraph", "content": [text(&line, json!([]))]}),
    ]);
    let none = |_: &str, _: &Value| false;
    let (took, steps) = measure(
        &new,
        &|new: &Value| {
            let mut new = new.clone();
            render(|ctx| restore_unseen(&old, &mut new, &kind, ctx, &none));
        },
        1,
    );
    eprintln!("restore_unseen on {n} hidden links: {took:?} (steps: {steps})");
    // Three windows a link at most, each a few steps.
    assert!(steps <= 12 * n, "{steps} steps for {n} links");
    assert!(took < BOUND, "took {took:?}");
}

/// Block bodies of the shapes whose reading could go quadratic (S6), at `n` blocks and
/// half that: twice the blocks, about twice the steps, inside `BOUND`.
#[test]
fn from_blocks_scales_linearly() {
    use super::blocks_in::{MAX_BLOCK_DEPTH, from_blocks};
    let std_blocks = json!([
        {"slug": "html", "fields": [{"name": "code", "type": "code", "language": "html"}]},
        {"slug": "columns", "fields": [{"name": "columns", "type": "array", "fields": [
            {"name": "width", "type": "text"},
            {"name": "content", "type": "richText", "relationTo": ["posts"],
             "blocks": [{"slug": "html", "fields": [{"name": "code", "type": "code"}]}]}]}]}
    ]);
    let kind = serde_json::from_value::<Field>(json!({"name": "body", "type": "richText",
        "relationTo": ["posts"], "blocks": std_blocks}))
    .unwrap()
    .kind;
    let ctx = HtmlCtx {
        kind: &kind,
        images: &|_| None,
        internal: &|_| None,
    };
    let reusable = |id: u64| {
        (id == 1).then(|| "<!-- wp:paragraph --><p>s</p><!-- /wp:paragraph -->".to_owned())
    };
    type Body = fn(usize) -> String;
    let shapes: &[(&str, Body)] = &[
        ("nested groups", |n| {
            let deep = MAX_BLOCK_DEPTH + 1;
            let one = "<!-- wp:group -->".repeat(deep)
                + "<!-- wp:paragraph --><p>x</p><!-- /wp:paragraph -->"
                + &"<!-- /wp:group -->".repeat(deep);
            one.repeat(n / (deep + 1))
        }),
        ("columns", |n| {
            "<!-- wp:columns --><!-- wp:column --><!-- wp:paragraph --><p>x</p>\
             <!-- /wp:paragraph --><!-- /wp:column --><!-- /wp:columns -->"
                .repeat(n / 3)
        }),
        ("quotes", |n| {
            "<!-- wp:quote --><blockquote><!-- wp:paragraph --><p>x</p><!-- /wp:paragraph -->\
             </blockquote><!-- /wp:quote -->"
                .repeat(n / 2)
        }),
        ("shared refs", |n| {
            "<!-- wp:block {\"ref\":1} /-->".repeat(n)
        }),
        ("stray closers", |n| {
            "<!-- wp:group -->".repeat(n / 2) + &"<!-- /wp:quote -->".repeat(n / 2)
        }),
    ];
    for (name, shape) in shapes {
        let n = 20_000;
        let op = |body: &String| {
            let (doc, losses, _) = from_blocks(body, &ctx, &reusable);
            assert_eq!(losses.get("invalid"), 0, "{name}");
            assert_eq!(losses.get("too-large"), 0, "{name}");
            assert!(validate(&doc, &kind, "body").is_ok(), "{name}");
        };
        let full = shape(n);
        let (took, steps) = measure(&full, &op, 1);
        let (_, half) = measure(&shape(n / 2), &op, 1);
        eprintln!("from_blocks on {name}: {took:?} (steps: {steps}, half: {half})");
        assert!(
            steps <= 2 * half + 64,
            "{name}: {half} steps at half size, {steps} at full"
        );
        assert!(
            steps <= 64 * full.len(),
            "{name}: {steps} steps for {} bytes",
            full.len()
        );
        assert!(took < BOUND, "{name} took {took:?}");
    }
}
