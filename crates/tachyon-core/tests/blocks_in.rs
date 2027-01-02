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

// ---------------------------------------------------------------------------------------
// Review fixes

fn para(s: &str) -> Value {
    json!({"type": "paragraph", "content": [{"type": "text", "text": s}]})
}

#[test]
fn blocks_inside_a_quote_are_mapped_not_dropped() {
    let src = "<!-- wp:quote --><blockquote class=\"wp-block-quote\"><!-- wp:paragraph --><p>q</p>\
        <!-- /wp:paragraph --><!-- wp:block {\"ref\":30} /--><!-- wp:latest-posts /-->\
        <!-- wp:jetpack/slideshow {\"ids\":[1,2]} /--><!-- wp:image {\"id\":50} --><figure>\
        <img src=\"x.jpg\"/></figure><!-- /wp:image --></blockquote><!-- /wp:quote -->";
    let (doc, losses, summary) = convert(src);
    let quote = &doc["content"][0];
    assert_eq!(quote["type"], "blockquote");
    let kids = quote["content"].as_array().unwrap();
    assert_eq!(kids[0], para("q"));
    assert_eq!(kids[1]["content"][1]["text"], "Subscribe");
    assert_eq!(kids[2], raw("<!-- wp:latest-posts /-->"));
    assert_eq!(
        kids[3],
        raw("<!-- wp:jetpack/slideshow {\"ids\":[1,2]} /-->")
    );
    // The image by its block's ID, though its markup names none.
    assert_eq!(kids[4]["type"], "upload");
    assert_eq!(losses.get("block:core/latest-posts"), 1);
    assert_eq!(losses.get("block:jetpack/slideshow"), 1);
    assert_eq!(losses.get("shared-block"), 1);
    assert_eq!(summary.seen["core/latest-posts"], (1, 1));
    assert_eq!(summary.seen["jetpack/slideshow"], (1, 1));
}

#[test]
fn blocks_inside_a_list_that_arent_html_come_after_it() {
    let (doc, losses, summary) = convert(
        "<!-- wp:list --><ul><!-- wp:list-item --><li>a<!-- wp:latest-posts /--></li>\
         <!-- /wp:list-item --></ul><!-- /wp:list -->",
    );
    assert_eq!(doc["content"][0]["type"], "bulletList");
    assert_eq!(doc["content"][1], raw("<!-- wp:latest-posts /-->"));
    assert_eq!(losses.get("block:core/latest-posts"), 1);
    assert_eq!(summary.seen["core/latest-posts"], (1, 1));
}

#[test]
fn a_button_keeps_only_its_text_and_counts_the_rest() {
    let button = |inner: &str| {
        format!(
            "<!-- wp:buttons --><div class=\"wp-block-buttons\"><!-- wp:button -->\
             <div class=\"wp-block-button\">{inner}</div><!-- /wp:button --></div><!-- /wp:buttons -->"
        )
    };
    let (doc, losses, _) = convert(&button(
        "<a class=\"wp-block-button__link\" href=\"https://x.test/\"><strong>Buy</strong> now\
         <img src=\"https://x.test/i.png\"></a>",
    ));
    assert_eq!(
        doc["content"][0]["attrs"]["fields"]["buttons"],
        json!([{"text": "Buy now", "url": "https://x.test/"}])
    );
    assert_eq!(losses.get("text-format:core/button"), 1);
    assert_eq!(losses.get("content:core/button"), 1);
    assert_eq!(losses.get("element:img"), 0);
    assert_eq!(losses.get("image-link:core/button"), 0);
    let (doc, losses, _) = convert(&button("<a><img src=\"https://x.test/i.png\"></a>"));
    assert!(doc["content"].as_array().unwrap().is_empty());
    assert_eq!(losses.get("empty:core/button"), 1);
    let (_, losses, _) = convert(&button("<a href=\"/a\">a</a> <a href=\"/b\">b</a>"));
    assert_eq!(losses.get("extra-link:core/button"), 1);
    // A link to one of the site's pages can't be a document in a URL field: counted.
    let (doc, losses, _) = convert(&button(
        "<a href=\"https://old.example.com/hello-world/\">Home</a>",
    ));
    assert_eq!(
        doc["content"][0]["attrs"]["fields"]["buttons"][0]["url"],
        "https://old.example.com/hello-world/"
    );
    assert_eq!(losses.get("internal-link"), 1);
}

#[test]
fn a_caption_keeps_only_its_text_and_counts_the_rest() {
    let (doc, losses, _) = convert(
        "<!-- wp:embed {\"url\":\"https://vimeo.com/1\"} --><figure><div>https://vimeo.com/1</div>\
         <figcaption>A <img src=\"x.png\"> film</figcaption></figure><!-- /wp:embed -->",
    );
    assert_eq!(doc["content"][0]["attrs"]["fields"]["caption"], "A film");
    assert_eq!(losses.get("content:core/embed"), 1);
}

#[test]
fn markup_between_columns_in_galleries_and_covers_stays() {
    let (doc, _, _) = convert(
        "<!-- wp:columns --><div class=\"wp-block-columns\"><p>Between</p><!-- wp:column -->\
         <div class=\"wp-block-column\"><p>a</p></div><!-- /wp:column --></div><!-- /wp:columns -->",
    );
    let rows = &doc["content"][0]["attrs"]["fields"]["columns"];
    assert_eq!(rows[0]["content"]["content"][0], para("Between"));
    assert_eq!(rows[1]["content"]["content"][0], para("a"));
    let (doc, _, _) = convert(
        "<!-- wp:gallery --><figure class=\"wp-block-gallery\"><p>Also</p><!-- wp:image {\"id\":50} -->\
         <figure><img src=\"a\"></figure><!-- /wp:image --><figcaption>Cap</figcaption></figure>\
         <!-- /wp:gallery -->",
    );
    assert_eq!(doc["content"][0]["attrs"]["fields"]["caption"], "Cap");
    assert_eq!(doc["content"][1], para("Also"));
    assert_eq!(doc["content"].as_array().unwrap().len(), 2);
    let (doc, _, _) = convert(
        "<!-- wp:cover {\"url\":\"x.jpg\"} --><div class=\"wp-block-cover\"><span aria-hidden=\"true\" \
         class=\"wp-block-cover__background has-background-dim\"></span><img class=\"wp-block-cover__image-background \
         wp-image-50\" src=\"x.jpg\"/><p>Said</p><div class=\"wp-block-cover__inner-container\">\
         <!-- wp:paragraph --><p>In</p><!-- /wp:paragraph --></div></div><!-- /wp:cover -->",
    );
    assert_eq!(doc["content"], json!([para("Said"), para("In")]));
}

#[test]
fn internal_links_a_field_cant_hold_are_counted() {
    let kind = field(json!({"relationTo": ["media"]}));
    let (doc, losses, _) = convert_for(
        "<p><a href=\"https://old.example.com/hello-world/\">home</a></p>",
        &kind,
    );
    assert_eq!(
        doc["content"][0]["content"][0]["marks"][0]["attrs"]["href"],
        "https://old.example.com/hello-world/"
    );
    assert_eq!(losses.get("internal-link"), 1);
}

#[test]
fn a_shared_block_is_asked_for_once() {
    use std::cell::Cell;
    let calls = Cell::new(0);
    let big = format!("<p>{}</p>", "x".repeat(1_900_000));
    let reusable = |id: u64| {
        calls.set(calls.get() + 1);
        match id {
            5 => Some(big.clone()),
            30 => Some("<p>small</p>".to_owned()),
            _ => None,
        }
    };
    let kind = full();
    let ctx = HtmlCtx {
        kind: &kind,
        images: &|_| None,
        internal: &|_| None,
    };
    let body = "<!-- wp:block {\"ref\":5} /-->".repeat(1_000);
    let (_, losses, _) = from_blocks(&body, &ctx, &reusable);
    assert_eq!(calls.get(), 1);
    assert_eq!(losses.get("shared-block"), 1);
    assert_eq!(losses.get("too-large:core/block"), 999);
    calls.set(0);
    let body = "<!-- wp:block {\"ref\":30} /--><!-- wp:block {\"ref\":30} /--><!-- wp:block {\"ref\":9} /-->\
        <!-- wp:block {\"ref\":9} /-->";
    let (doc, _, _) = from_blocks(body, &ctx, &reusable);
    assert_eq!(calls.get(), 2);
    assert_eq!(doc["content"][1], para("small"));
}

#[test]
fn what_an_author_wrote_in_block_markup_is_counted() {
    let (_, losses, _) = convert(
        "<!-- wp:paragraph {\"className\":\"mine\"} --><p class=\"mine has-text-color\" \
         style=\"color:red\"><a href=\"https://x.test/\" rel=\"nofollow sponsored\" title=\"t\">a</a> \
         <span class=\"hl\" style=\"color:blue\">b</span></p><!-- /wp:paragraph -->",
    );
    // The paragraph's own class and style are its attributes, counted once.
    assert_eq!(losses.get("class:core/paragraph"), 1);
    // The link's rel and title, and the span's class and style, are the author's; so
    // is the paragraph's style, which no attribute of the block explains.
    assert_eq!(losses.get("attribute"), 2);
    assert_eq!(losses.get("class"), 1);
    assert_eq!(losses.get("style"), 2);
    // A new tab's rel is what the editor writes for `target`.
    let (_, losses, _) = convert(
        "<!-- wp:paragraph --><p><a href=\"/x\" target=\"_blank\" rel=\"noreferrer noopener\">a</a></p>\
         <!-- /wp:paragraph -->",
    );
    assert_eq!(losses.get("attribute"), 0);
}

#[test]
fn urls_that_could_break_out_of_an_attribute_are_encoded() {
    let (doc, _, _) = convert(
        "<!-- wp:embed {\"url\":\"https://x.test/\\\"><script>alert(1)</script>\"} --><figure></figure>\
         <!-- /wp:embed -->",
    );
    assert_eq!(
        doc["content"][0]["attrs"]["fields"]["url"],
        "https://x.test/%22%3E%3Cscript%3Ealert(1)%3C/script%3E"
    );
    let (doc, _, _) = convert("<p><a href=\"https://x.test/a'b&quot;c\">x</a></p>");
    assert_eq!(
        doc["content"][0]["content"][0]["marks"][0]["attrs"]["href"],
        "https://x.test/a%27b%22c"
    );
}

#[test]
fn a_block_kept_as_markup_counts_only_why() {
    let kind = field(json!({"blocks": standard_blocks(false)}));
    let (_, losses, _) = convert_for(
        "<!-- wp:columns {\"align\":\"wide\"} --><div><!-- wp:column --><div><!-- wp:jetpack/x /-->\
         </div><!-- /wp:column --></div><!-- /wp:columns -->",
        &kind,
    );
    assert_eq!(losses.get("kept:core/columns"), 1);
    assert_eq!(losses.get("alignment:core/columns"), 0);
    assert_eq!(losses.get("block:jetpack/x"), 0);
    let (_, losses, summary) = convert(
        "<!-- wp:gallery {\"columns\":3} --><figure><!-- wp:image --><figure><img src=\"a\"></figure>\
         <!-- /wp:image --></figure><!-- /wp:gallery -->",
    );
    assert_eq!(losses.get("kept:core/gallery"), 1);
    assert_eq!(losses.get("columns:core/gallery"), 0);
    assert_eq!(summary.seen["core/gallery"], (1, 1));
}

#[test]
fn a_child_that_wont_fit_is_kept_alone() {
    let mut blocks = standard_blocks(false);
    blocks[1]["fields"][2]["maxLength"] = json!(5);
    let kind = field(json!({"blocks": blocks}));
    let (doc, losses, _) = convert_for(
        "<!-- wp:group --><div><!-- wp:paragraph --><p>kept</p><!-- /wp:paragraph -->\
         <!-- wp:embed {\"url\":\"https://vimeo.com/1\"} --><figure><figcaption>far too long</figcaption>\
         </figure><!-- /wp:embed --></div><!-- /wp:group -->",
        &kind,
    );
    assert_eq!(doc["content"][0], para("kept"));
    assert!(
        doc["content"][1]["attrs"]["fields"]["code"]
            .as_str()
            .unwrap()
            .starts_with("<!-- wp:embed")
    );
    assert_eq!(losses.get("unfit:core/embed"), 1);
    assert_eq!(losses.get("unfit:core/group"), 0);
}

// ---------------------------------------------------------------------------------------
// The outer element's exemption

#[test]
fn only_the_markup_that_opens_a_block_is_its_outer_element() {
    let (_, losses, _) = convert(
        "<!-- wp:group --><div class=\"wp-block-group\"><!-- wp:paragraph --><p>a</p>\
         <!-- /wp:paragraph --><p style=\"color:red\" class=\"is-author wp-x\">stray</p></div>\
         <!-- /wp:group -->",
    );
    assert_eq!(losses.get("style"), 1);
    assert_eq!(losses.get("class"), 1);
    let (_, losses, _) = convert(
        "<!-- wp:quote --><blockquote class=\"wp-block-quote\"><!-- wp:paragraph --><p>q</p>\
         <!-- /wp:paragraph --><cite style=\"color:red\">Me</cite></blockquote><!-- /wp:quote -->",
    );
    assert_eq!(losses.get("style"), 1);
}

#[test]
fn an_outer_style_no_attribute_explains_is_counted() {
    let (_, losses, _) = convert(
        "<!-- wp:paragraph --><p style=\"color:red;font-size:40px\">x</p><!-- /wp:paragraph -->",
    );
    assert_eq!(losses.get("style"), 1);
    // Explained by its attributes, it's counted once, from them.
    let (_, losses, _) = convert(
        "<!-- wp:paragraph {\"style\":{\"color\":{\"text\":\"red\"}}} --><p style=\"color:red\">x</p>\
         <!-- /wp:paragraph -->",
    );
    assert_eq!(losses.get("style"), 0);
    assert_eq!(losses.get("colour:core/paragraph"), 1);
    let (_, losses, _) = convert(
        "<!-- wp:group {\"style\":{\"background\":{\"backgroundImage\":{\"url\":\"https://x.test/a.jpg\"}}}} -->\
         <div class=\"wp-block-group\" style=\"background-image:url('https://x.test/a.jpg')\">\
         <!-- wp:paragraph --><p>a</p><!-- /wp:paragraph --></div><!-- /wp:group -->",
    );
    assert_eq!(losses.get("background:core/group"), 1);
    let (_, losses, _) = convert(
        "<!-- wp:paragraph {\"style\":{\"elements\":{\"link\":{\"color\":{\"text\":\"red\"}}}}} -->\
         <p class=\"has-link-color\">a</p><!-- /wp:paragraph -->",
    );
    assert_eq!(losses.get("colour:core/paragraph"), 1);
    let (_, losses, _) = convert(
        "<!-- wp:paragraph {\"style\":{\"madeUp\":{\"x\":1}}} --><p>a</p><!-- /wp:paragraph -->",
    );
    assert_eq!(losses.get("style:core/paragraph"), 1);
}

#[test]
fn editor_class_prefixes_are_only_skipped_on_the_outer_element() {
    let (_, losses, _) = convert(
        "<!-- wp:paragraph --><p class=\"has-text-align-center\">a <strong class=\"has-red\">c</strong> \
         <em class=\"alignme\">d</em> <a class=\"wp-block-button__link wp-element-button\" href=\"/x\">e</a> \
         <mark class=\"has-inline-color\">f</mark></p><!-- /wp:paragraph -->",
    );
    assert_eq!(losses.get("class"), 2);
}

#[test]
fn an_anchor_is_counted_once() {
    let (_, losses, _) = convert(
        "<!-- wp:heading {\"anchor\":\"top\"} --><h2 class=\"wp-block-heading\" id=\"top\">T</h2>\
         <!-- /wp:heading -->",
    );
    assert_eq!(losses.get("anchor:core/heading"), 1);
    assert_eq!(losses.get("attribute"), 0);
}

#[test]
fn markup_between_columns_becoming_a_column_is_counted() {
    let (doc, losses, _) = convert(
        "<!-- wp:columns --><div class=\"wp-block-columns\"><!-- wp:column --><div class=\"wp-block-column\">\
         <p>a</p></div><!-- /wp:column --><p>between</p><!-- wp:column --><div class=\"wp-block-column\">\
         <p>b</p></div><!-- /wp:column --></div><!-- /wp:columns -->",
    );
    assert_eq!(
        doc["content"][0]["attrs"]["fields"]["columns"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(losses.get("layout:core/columns"), 1);
}

#[test]
fn an_internal_link_is_found_by_the_href_as_written() {
    let kind = full();
    let internal = |h: &str| {
        (h == "https://old.example.com/it's/").then(|| LinkRef::Doc {
            collection: "posts".into(),
            id: Uuid::parse_str(POST).unwrap(),
        })
    };
    let ctx = HtmlCtx {
        kind: &kind,
        images: &|_| None,
        internal: &internal,
    };
    let (doc, _, _) = from_blocks(
        "<p><a href=\"https://old.example.com/it's/\">a</a></p>",
        &ctx,
        &reusable,
    );
    assert_eq!(
        doc["content"][0]["content"][0]["marks"][0]["attrs"]["doc"]["value"],
        POST
    );
}
