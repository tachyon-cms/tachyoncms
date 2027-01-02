//! Block markup to rich text (S6). The block comment parser first: the tree it reads from
//! a body, what it does with markup it can't trust, and the text between blocks.

use serde_json::json;
use tachyon_core::richtext::blocks_in::{Chunk, MAX_ATTRS_JSON, WpBlock, parse_blocks};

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
