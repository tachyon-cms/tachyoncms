//! Block markup to rich text (S6). The block comment parser first: the tree it reads from
//! a body, what it does with markup it can't trust, and the text between blocks. Then the
//! mapping: each `blocks_in/*.html` body converts to the document, losses and summary in
//! the `.json` beside it, one for each row of S6's table. `BLESS=1` rewrites the `.json`
//! files from what the conversion gives.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tachyon_core::richtext::blocks_in::{
    BlockSummary, Chunk, MAX_ATTRS_JSON, WpBlock, from_blocks, parse_blocks,
};
use tachyon_core::richtext::{HtmlCtx, ImgRef, LinkRef, Losses, validate};
use tachyon_core::schema::{Field, FieldKind};
use uuid::Uuid;

fn block(chunk: &Chunk) -> &WpBlock {
    match chunk {
        Chunk::Block(b) => b,
        Chunk::Html(h) => panic!("expected a block, got {h:?}"),
    }
}

fn html(chunk: &Chunk) -> &str {
    match chunk {
        Chunk::Html(h) => h,
        Chunk::Block(b) => panic!("expected markup, got {}", b.name),
    }
}

#[test]
fn nested_and_self_closing_blocks_parse() {
    let src = "<!-- wp:columns -->\n<div><!-- wp:column {\"width\":\"33%\"} -->\n<p>a</p>\n\
        <!-- /wp:column --></div>\n<!-- /wp:columns -->\n\n<!-- wp:block {\"ref\":30} /-->";
    let (chunks, losses) = parse_blocks(src);
    assert!(losses.is_empty(), "{losses:?}");
    let blocks: Vec<&WpBlock> = chunks
        .iter()
        .filter_map(|c| match c {
            Chunk::Block(b) => Some(b),
            Chunk::Html(h) => {
                assert!(h.trim().is_empty(), "{h:?}");
                None
            }
        })
        .collect();
    assert_eq!(blocks.len(), 2);
    let columns = blocks[0];
    assert_eq!(columns.name, "core/columns");
    assert!(columns.attrs.is_empty());
    assert_eq!(&src[columns.span.clone()][..19], "<!-- wp:columns -->");
    assert!(src[columns.span.clone()].ends_with("<!-- /wp:columns -->"));
    assert_eq!(html(&columns.inner[0]), "\n<div>");
    let column = block(&columns.inner[1]);
    assert_eq!(column.name, "core/column");
    assert_eq!(column.attrs["width"], json!("33%"));
    assert_eq!(html(&column.inner[0]), "\n<p>a</p>\n");
    assert_eq!(html(&columns.inner[2]), "</div>\n");
    let shared = blocks[1];
    assert_eq!(shared.name, "core/block");
    assert_eq!(shared.attrs["ref"], json!(30));
    assert!(shared.inner.is_empty());
    assert_eq!(&src[shared.span.clone()], "<!-- wp:block {\"ref\":30} /-->");
}

#[test]
fn a_bare_name_means_core() {
    let (chunks, _) = parse_blocks(
        "<!-- wp:paragraph --><p>x</p><!-- /wp:paragraph -->\
         <!-- wp:jetpack/slideshow /-->",
    );
    assert_eq!(block(&chunks[0]).name, "core/paragraph");
    assert_eq!(block(&chunks[1]).name, "jetpack/slideshow");
}

#[test]
fn oversized_attributes_fall_back() {
    let big = format!(
        "<!-- wp:paragraph {{\"x\":\"{}\"}} --><p>x</p><!-- /wp:paragraph -->",
        "a".repeat(MAX_ATTRS_JSON)
    );
    let (chunks, losses) = parse_blocks(&big);
    assert_eq!(chunks.len(), 1);
    let b = block(&chunks[0]);
    assert!(b.whole, "kept as its markup");
    assert!(b.attrs.is_empty());
    assert_eq!(&big[b.span.clone()], big);
    assert_eq!(losses.get("attributes-too-large:core/paragraph"), 1);
    // Attributes that aren't a JSON object are dropped, the block kept.
    let (chunks, losses) =
        parse_blocks("<!-- wp:paragraph {\"a\":} --><p>x</p><!-- /wp:paragraph -->");
    let b = block(&chunks[0]);
    assert!(!b.whole && b.attrs.is_empty());
    assert_eq!(losses.get("bad-attributes:core/paragraph"), 1);
}

#[test]
fn classic_text_between_blocks_is_kept_in_order() {
    let src = "Before.\n<!-- wp:separator --><hr/><!-- /wp:separator -->\nBetween <!--more--> \
        text.\n<!-- wp:spacer /-->After.";
    let (chunks, losses) = parse_blocks(src);
    assert!(losses.is_empty());
    assert_eq!(html(&chunks[0]), "Before.\n");
    assert_eq!(block(&chunks[1]).name, "core/separator");
    assert_eq!(html(&chunks[2]), "\nBetween <!--more--> text.\n");
    assert_eq!(block(&chunks[3]).name, "core/spacer");
    assert_eq!(html(&chunks[4]), "After.");
    assert_eq!(chunks.len(), 5);
}

#[test]
fn comments_that_arent_delimiters_stay_markup() {
    for src in [
        "<!--wp:paragraph --><p>x</p>",           // no space after `<!--`
        "<!-- wp:paragraph--><p>x</p>",           // no space before `-->`
        "<!-- wp:Paragraph --><p>x</p>",          // names are lower case
        "<!-- wp:paragraph {\"a\":1}--><p>x</p>", // `}` must be followed by a space
        "<!-- wp:paragraph junk --><p>x</p>",
        "<!-- wp:paragraph {\"a\":1}",
        "<!-- wp:",
    ] {
        let (chunks, losses) = parse_blocks(src);
        assert_eq!(chunks.len(), 1, "{src}");
        assert_eq!(html(&chunks[0]), src);
        assert!(losses.is_empty(), "{src}");
    }
}

#[test]
fn unclosed_blocks_close_at_their_parents_end() {
    let src = "<!-- wp:group --><!-- wp:paragraph --><p>a</p><!-- /wp:group -->\
        <!-- wp:quote --><p>b</p>";
    let (chunks, losses) = parse_blocks(src);
    assert_eq!(losses.get("unclosed-block"), 2);
    let group = block(&chunks[0]);
    assert_eq!(group.name, "core/group");
    let p = block(&group.inner[0]);
    assert_eq!(p.name, "core/paragraph");
    assert_eq!(html(&p.inner[0]), "<p>a</p>");
    let quote = block(&chunks[1]);
    assert_eq!(quote.name, "core/quote");
    assert_eq!(html(&quote.inner[0]), "<p>b</p>");
    assert_eq!(quote.span.end, src.len());
    // A closer nothing opened is dropped.
    let (chunks, losses) = parse_blocks("a<!-- /wp:paragraph -->b");
    assert_eq!(losses.get("unopened-block:core/paragraph"), 1);
    assert_eq!(chunks.len(), 2);
}

#[test]
fn blocks_past_the_depth_limit_are_kept_whole() {
    let n = 40;
    let mut src = String::new();
    for _ in 0..n {
        src.push_str("<!-- wp:group -->");
    }
    src.push_str("<p>deep</p>");
    for _ in 0..n {
        src.push_str("<!-- /wp:group -->");
    }
    let (chunks, losses) = parse_blocks(&src);
    assert_eq!(losses.get("too-deep"), 1);
    let mut b = block(&chunks[0]);
    let mut depth = 1;
    while !b.whole {
        b = block(&b.inner[0]);
        depth += 1;
    }
    assert_eq!(depth, 33);
    assert!(b.inner.is_empty());
    assert!(src[b.span.clone()].starts_with("<!-- wp:group --><!-- wp:group -->"));
}

// ---------------------------------------------------------------------------------------
// The mapping

const POST: &str = "0199d5c4-0000-7000-8000-0000000000a1";

/// The five blocks an import adds to a field (S6), `columns` holding rich text that takes
/// the other four.
fn standard_blocks(nested: bool) -> Value {
    let mut blocks = json!([
        {"slug": "html", "fields": [{"name": "code", "type": "code", "language": "html"}]},
        {"slug": "embed", "fields": [
            {"name": "url", "type": "text"}, {"name": "provider", "type": "text"},
            {"name": "caption", "type": "text"}]},
        {"slug": "gallery", "fields": [
            {"name": "images", "type": "upload", "relationTo": "media", "hasMany": true},
            {"name": "caption", "type": "text"}]},
        {"slug": "buttons", "fields": [{"name": "buttons", "type": "array", "fields": [
            {"name": "text", "type": "text"}, {"name": "url", "type": "text"},
            {"name": "newTab", "type": "checkbox"}]}]}
    ]);
    if nested {
        blocks.as_array_mut().unwrap().push(json!(
            {"slug": "columns", "fields": [{"name": "columns", "type": "array", "fields": [
                {"name": "width", "type": "text"},
                {"name": "content", "type": "richText", "relationTo": ["posts", "media"],
                 "blocks": standard_blocks(false),
                 "upload": {"collections": {"media": {}}}}]}]}
        ));
    }
    blocks
}

/// A field with every feature and the standard blocks, links to posts and files from
/// `media`, with `extra` laid over its definition.
fn field(extra: Value) -> FieldKind {
    let mut def = json!({"name": "body", "type": "richText", "relationTo": ["posts", "media"],
        "blocks": standard_blocks(true),
        "upload": {"collections": {"media": {}}}});
    for (k, v) in extra.as_object().unwrap() {
        def[k] = v.clone();
    }
    serde_json::from_value::<Field>(def).unwrap().kind
}

fn full() -> FieldKind {
    field(json!({}))
}

fn media(n: u64) -> Uuid {
    Uuid::parse_str(&format!("0199d5c4-0000-7000-8000-{n:012x}")).unwrap()
}

/// The shared blocks of the fixture: 30 is a paragraph, 31 holds itself, 32 holds 31.
fn reusable(id: u64) -> Option<String> {
    match id {
        30 => Some(
            "<!-- wp:paragraph -->\n<p>Like this? <strong>Subscribe</strong> for more.</p>\n\
             <!-- /wp:paragraph -->"
                .into(),
        ),
        31 => Some("<!-- wp:block {\"ref\":31} /-->".into()),
        32 => Some("<p>Outer</p><!-- wp:block {\"ref\":31} /-->".into()),
        _ => None,
    }
}

/// Attachments 50, 51 and 52 were brought in; so was the post at `/hello-world/`.
fn convert_for(content: &str, kind: &FieldKind) -> (Value, Losses, BlockSummary) {
    let images = |img: &ImgRef| {
        let id = img.id.or_else(|| {
            img.class?
                .split_whitespace()
                .find_map(|c| c.strip_prefix("wp-image-")?.parse().ok())
        })?;
        (50..=52).contains(&id).then(|| LinkRef::Doc {
            collection: "media".into(),
            id: media(id),
        })
    };
    let internal = |href: &str| {
        href.ends_with("example.com/hello-world/")
            .then(|| LinkRef::Doc {
                collection: "posts".into(),
                id: Uuid::parse_str(POST).unwrap(),
            })
    };
    let ctx = HtmlCtx {
        kind,
        images: &images,
        internal: &internal,
    };
    from_blocks(content, &ctx, &reusable)
}

fn convert(content: &str) -> (Value, Losses, BlockSummary) {
    convert_for(content, &full())
}

/// What a conversion gives, as a golden holds it.
fn shown((doc, losses, summary): (Value, Losses, BlockSummary)) -> Value {
    let losses: serde_json::Map<String, Value> = losses
        .iter()
        .map(|(k, n)| (k.to_owned(), n.into()))
        .collect();
    let seen: serde_json::Map<String, Value> = summary
        .seen
        .iter()
        .map(|(k, (n, raw))| (k.clone(), json!([n, raw])))
        .collect();
    json!({"doc": doc, "losses": losses, "seen": seen})
}

fn goldens() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/blocks_in");
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "html"))
        .collect();
    files.sort();
    assert!(files.len() >= 13, "a golden for each row of S6's table");
    files
}

fn raw(markup: &str) -> Value {
    json!({"type": "block", "attrs": {"blockType": "html", "fields": {"code": markup}}})
}

#[test]
fn every_table_row_maps_as_the_spec_says() {
    let bless = std::env::var_os("BLESS").is_some();
    for html in goldens() {
        let got = shown(convert(&std::fs::read_to_string(&html).unwrap()));
        assert_eq!(
            validate(&got["doc"], &full(), "body"),
            Ok(()),
            "{}",
            html.display()
        );
        assert!(got["losses"].get("invalid").is_none(), "{}", html.display());
        let golden = html.with_extension("json");
        if bless {
            let text = serde_json::to_string_pretty(&got).unwrap() + "\n";
            std::fs::write(&golden, text).unwrap();
            continue;
        }
        let want: Value = serde_json::from_str(&std::fs::read_to_string(&golden).unwrap())
            .unwrap_or_else(|e| panic!("{}: {e}", golden.display()));
        assert_eq!(got, want, "{}", html.display());
    }
}

#[test]
fn columns_nest_rich_text() {
    let (doc, losses, summary) = convert(
        "<!-- wp:columns {\"verticalAlignment\":\"center\"} -->\n<div class=\"wp-block-columns\">\
         <!-- wp:column {\"width\":\"33.33%\"} -->\n<div class=\"wp-block-column\">\
         <!-- wp:paragraph --><p>Left</p><!-- /wp:paragraph --></div>\n<!-- /wp:column -->\n\n\
         <!-- wp:column --><div class=\"wp-block-column\"><!-- wp:html --><b>Right</b>\
         <!-- /wp:html --></div><!-- /wp:column --></div>\n<!-- /wp:columns -->",
    );
    let p = |s: &str| {
        json!({"type": "doc", "content": [
        {"type": "paragraph", "content": [{"type": "text", "text": s}]}]})
    };
    assert_eq!(
        doc["content"],
        json!([{"type": "block", "attrs": {"blockType": "columns", "fields": {"columns": [
            {"width": "33.33%", "content": p("Left")},
            {"content": {"type": "doc", "content": [raw("<b>Right</b>")]}}
        ]}}}])
    );
    assert_eq!(losses.get("vertical-alignment:core/columns"), 1);
    assert_eq!(summary.seen["core/columns"], (1, 0));
    assert_eq!(summary.seen["core/column"], (2, 0));
    assert_eq!(summary.seen["core/html"], (1, 1));
}

#[test]
fn third_party_blocks_keep_their_markup() {
    let src = "<!-- wp:jetpack/slideshow {\"ids\":[1,2]} -->\n<div class=\"wp-block-jetpack-slideshow\">\
        </div>\n<!-- /wp:jetpack/slideshow -->";
    let (doc, losses, summary) = convert(&format!("<p>a</p>\n{src}"));
    assert_eq!(doc["content"][1], raw(src));
    assert_eq!(losses.get("block:jetpack/slideshow"), 1);
    assert_eq!(summary.seen["jetpack/slideshow"], (1, 1));
    // Without an `html` block, the markup is shown as code.
    let kind = field(json!({"blocks": []}));
    let (doc, losses, _) = convert_for(src, &kind);
    assert_eq!(doc["content"][0]["type"], "codeBlock");
    assert_eq!(losses.get("no-html-block"), 1);
    assert_eq!(validate(&doc, &kind, "body"), Ok(()));
}

#[test]
fn shared_blocks_are_inlined_once_and_loops_cut() {
    let (doc, losses, summary) = convert("<!-- wp:block {\"ref\":30} /-->");
    assert_eq!(doc["content"][0]["type"], "paragraph");
    assert_eq!(losses.get("shared-block"), 1);
    assert_eq!(summary.seen["core/block"], (1, 0));
    assert_eq!(summary.seen["core/paragraph"], (1, 0));
    let (doc, losses, _) = convert("<!-- wp:block {\"ref\":32} /-->");
    assert_eq!(doc["content"][0]["type"], "paragraph");
    assert_eq!(doc["content"][1], raw("<!-- wp:block {\"ref\":31} /-->"));
    assert_eq!(losses.get("shared-block-loop"), 1);
    let (doc, losses, _) = convert("<!-- wp:block {\"ref\":99} /-->");
    assert_eq!(doc["content"][0], raw("<!-- wp:block {\"ref\":99} /-->"));
    assert_eq!(losses.get("shared-block-missing"), 1);
}

#[test]
fn every_output_validates_for_its_field() {
    let kinds = [
        full(),
        field(json!({"features": [], "blocks": [], "upload": null})),
        field(json!({"features": ["bold", "italic", "link", "bulletList", "codeBlock"]})),
        field(json!({"blocks": standard_blocks(false)})),
    ];
    for html in goldens() {
        let src = std::fs::read_to_string(&html).unwrap();
        for kind in &kinds {
            let (doc, losses, _) = convert_for(&src, kind);
            assert_eq!(validate(&doc, kind, "body"), Ok(()), "{}", html.display());
            assert_eq!(losses.get("invalid"), 0, "{}", html.display());
        }
    }
}

/// The block post of the WXR fixture, `Every block in the harbour`, as it stands in the
/// file, and the shared block it refers to.
fn fixture_post() -> (String, String) {
    let xml = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../tachyon-import/tests/fixtures/small.xml"),
    )
    .unwrap();
    let body_of = |title: &str| {
        let item = &xml[xml.find(&format!("<title><![CDATA[{title}]]>")).unwrap()..];
        let start = item.find("<content:encoded><![CDATA[").unwrap() + 26;
        let end = item[start..].find("]]></content:encoded>").unwrap();
        item[start..start + end].to_owned()
    };
    (
        body_of("Every block in the harbour"),
        body_of("Newsletter nudge"),
    )
}

#[test]
fn the_fixture_block_post_validates() {
    let (post, shared) = fixture_post();
    let kind = full();
    let images = |img: &ImgRef| {
        (img.id.is_some_and(|id| (50..=52).contains(&id))).then(|| LinkRef::Doc {
            collection: "media".into(),
            id: media(img.id.unwrap()),
        })
    };
    let ctx = HtmlCtx {
        kind: &kind,
        images: &images,
        internal: &|_| None,
    };
    let reusable = |id: u64| (id == 30).then(|| shared.clone());
    let (doc, losses, summary) = from_blocks(&post, &ctx, &reusable);
    assert_eq!(validate(&doc, &kind, "body"), Ok(()));
    assert_eq!(losses.get("invalid"), 0);
    assert_eq!(losses.get("too-large"), 0);
    // Only the raw HTML block and the blocks with no node are kept as markup.
    let raw: Vec<&String> = summary
        .seen
        .iter()
        .filter(|(_, (_, raw))| *raw > 0)
        .map(|(k, _)| k)
        .collect();
    assert_eq!(
        raw,
        ["core/html", "core/latest-posts", "jetpack/slideshow"],
        "{:?}",
        summary.seen
    );
    for name in [
        "core/paragraph",
        "core/heading",
        "core/list",
        "core/list-item",
        "core/quote",
        "core/pullquote",
        "core/code",
        "core/preformatted",
        "core/table",
        "core/separator",
        "core/verse",
        "core/image",
        "core/gallery",
        "core/embed",
        "core/buttons",
        "core/button",
        "core/columns",
        "core/column",
        "core/group",
        "core/cover",
        "core/media-text",
        "core/html",
        "core/shortcode",
        "core/block",
        "core/more",
        "core/nextpage",
        "core/spacer",
    ] {
        assert!(summary.seen.contains_key(name), "{name} not seen");
    }
    assert_eq!(losses.get("shared-block"), 1);
    // The classic text between blocks is there, in order.
    let text = doc.to_string();
    let a = text.find("Pulled out.").unwrap();
    let b = text
        .find("Some classic text sitting between blocks.")
        .unwrap();
    let c = text.find("fn main() {}").unwrap();
    assert!(a < b && b < c);
}
