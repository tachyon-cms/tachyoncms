//! Classic HTML to rich text (S5). Each `html_in/*.html` body converts to the document and
//! losses in the `.json` beside it, and every document passes the validation a saved body
//! does. `BLESS=1` rewrites the `.json` files from what the conversion gives.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tachyon_core::richtext::html_in::MAX_HTML;
use tachyon_core::richtext::{HtmlCtx, ImgRef, LinkRef, Losses, from_html, validate};
use tachyon_core::schema::{Field, FieldKind};
use uuid::Uuid;

const POST: &str = "0199d5c4-0000-7000-8000-0000000000a1";

/// A field with every feature, the `html`, `embed` and `gallery` blocks, links to posts
/// and files from `media`.
fn full() -> FieldKind {
    field(json!({}))
}

/// `full`, with `extra` laid over its definition.
fn field(extra: Value) -> FieldKind {
    let mut def = json!({"name": "body", "type": "richText", "relationTo": ["posts", "media"],
        "blocks": [
            {"slug": "html", "fields": [{"name": "code", "type": "code", "language": "html"}]},
            {"slug": "embed", "fields": [
                {"name": "url", "type": "text"}, {"name": "provider", "type": "text"},
                {"name": "caption", "type": "text"}]},
            {"slug": "gallery", "fields": [
                {"name": "images", "type": "upload", "relationTo": "media", "hasMany": true},
                {"name": "caption", "type": "text"}]}
        ],
        "upload": {"collections": {"media": {}}}});
    for (k, v) in extra.as_object().unwrap() {
        def[k] = v.clone();
    }
    serde_json::from_value::<Field>(def).unwrap().kind
}

fn media(n: u64) -> Uuid {
    Uuid::parse_str(&format!("0199d5c4-0000-7000-8000-{n:012x}")).unwrap()
}

/// Attachments 7 and 8 were brought in; so was the post at `/hello-world/`.
fn convert_for(html: &str, kind: &FieldKind) -> (Value, Losses) {
    let images = |img: &ImgRef| {
        let id = img.id.or_else(|| {
            img.class?
                .split_whitespace()
                .find_map(|c| c.strip_prefix("wp-image-")?.parse().ok())
        })?;
        (id == 7 || id == 8).then(|| LinkRef::Doc {
            collection: "media".into(),
            id: media(id),
        })
    };
    let internal = |href: &str| {
        href.ends_with("old.example.com/hello-world/")
            .then(|| LinkRef::Doc {
                collection: "posts".into(),
                id: Uuid::parse_str(POST).unwrap(),
            })
    };
    from_html(
        html,
        &HtmlCtx {
            kind,
            images: &images,
            internal: &internal,
        },
    )
}

fn convert(html: &str) -> (Value, Losses) {
    convert_for(html, &full())
}

/// What a conversion gives, as a golden holds it.
fn shown((doc, losses): (Value, Losses)) -> Value {
    let losses: serde_json::Map<String, Value> = losses
        .iter()
        .map(|(k, n)| (k.to_owned(), n.into()))
        .collect();
    json!({"doc": doc, "losses": losses})
}

fn goldens() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/html_in");
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "html"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "the goldens are missing");
    files
}

fn paragraph(content: Value) -> Value {
    json!({"type": "paragraph", "content": content})
}

fn text(s: &str) -> Value {
    json!({"type": "text", "text": s})
}

fn raw(markup: &str) -> Value {
    json!({"type": "block", "attrs": {"blockType": "html", "fields": {"code": markup}}})
}

#[test]
fn wpautop_matches_wordpress() {
    let (doc, losses) = convert("a\n\nb\nc");
    assert_eq!(
        doc["content"],
        json!([
            paragraph(json!([text("a")])),
            paragraph(json!([text("b"), {"type": "hardBreak"}, text("c")]))
        ])
    );
    assert!(losses.is_empty(), "{losses:?}");

    // Inside <pre> nothing is split or joined.
    let (doc, _) = convert("<pre>x\n\ny\n  z</pre>");
    assert_eq!(
        doc["content"],
        json!([{"type": "codeBlock", "content": [text("x\n\ny\n  z")]}])
    );

    // A line end beside a <br> is the same break, and block tags need none.
    let (doc, _) = convert("a<br />\nb\n<p>c</p>\n<p>d</p>");
    assert_eq!(
        doc["content"],
        json!([
            paragraph(json!([text("a"), {"type": "hardBreak"}, text("b")])),
            paragraph(json!([text("c")])),
            paragraph(json!([text("d")]))
        ])
    );
}

#[test]
fn mapped_elements_match_their_goldens() {
    let bless = std::env::var_os("BLESS").is_some();
    for html in goldens() {
        let got = shown(convert(&std::fs::read_to_string(&html).unwrap()));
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
fn every_output_validates_for_its_field() {
    let kinds = [
        full(),
        // Nothing but paragraphs and plain text.
        field(json!({"features": [], "blocks": [], "upload": null})),
        // Marks and lists, no blocks: what has no node falls back to a code block.
        field(json!({"features": ["bold", "italic", "link", "bulletList", "codeBlock"]})),
    ];
    for html in goldens() {
        let body = std::fs::read_to_string(&html).unwrap();
        for kind in &kinds {
            let (doc, losses) = convert_for(&body, kind);
            assert_eq!(
                validate(&doc, kind, "body"),
                Ok(()),
                "{}: {doc}",
                html.display()
            );
            assert_eq!(losses.get("invalid"), 0, "{}", html.display());
        }
    }
}

#[test]
fn unsafe_links_are_dropped_and_counted() {
    let (doc, losses) = convert(concat!(
        r#"<a href="javascript:alert(1)">a</a> <a href=" JAVASCRIPT:alert(1)">b</a> "#,
        r#"<a href="vbscript:x">c</a> <a href="data:text/html,x">d</a> "#,
        r#"<a href="java&#9;script:x">e</a> <a href="//evil.example">f</a>"#
    ));
    assert_eq!(losses.get("unsafe-link"), 6, "{losses:?}");
    assert_eq!(
        doc["content"],
        json!([paragraph(json!([text("a b c d e f")]))])
    );

    let (doc, losses) = convert(r#"<a href="HTTPS://Example.com/x" target="_blank">x</a>"#);
    assert_eq!(
        doc["content"][0]["content"][0]["marks"],
        json!([{"type": "link", "attrs": {"href": "https://Example.com/x", "newTab": true}}])
    );
    assert!(losses.is_empty());

    let (doc, _) = convert(r#"<a href="https://old.example.com/hello-world/">x</a>"#);
    assert_eq!(
        doc["content"][0]["content"][0]["marks"],
        json!([{"type": "link", "attrs": {"doc": {"relationTo": "posts", "value": POST}}}])
    );
}

#[test]
fn iframes_and_scripts_are_kept_as_html_blocks() {
    let (doc, losses) = convert(concat!(
        "<p>before</p>",
        r#"<iframe src="https://example.com/x"></iframe>"#,
        r#"<script>if (a < b) alert("x")</script>"#,
        r#"<form><input name="q"></form>"#,
    ));
    assert_eq!(
        doc["content"],
        json!([
            paragraph(json!([text("before")])),
            raw(r#"<iframe src="https://example.com/x"></iframe>"#),
            raw(r#"<script>if (a < b) alert("x")</script>"#),
            raw(r#"<form><input name="q"></form>"#),
        ])
    );
    assert_eq!(losses.get("element:iframe"), 1);
    assert_eq!(losses.get("element:script"), 1);
    assert_eq!(losses.get("element:form"), 1);

    // Inline, it splits the paragraph rather than sitting in it.
    let (doc, _) = convert("a <video src=x></video> b");
    assert_eq!(
        doc["content"],
        json!([
            paragraph(json!([text("a")])),
            raw(r#"<video src="x"></video>"#),
            paragraph(json!([text("b")]))
        ])
    );
}

#[test]
fn styles_and_spans_are_dropped_and_counted() {
    let (doc, losses) = convert(concat!(
        r#"<p style="color:red" class="x">a <span style="b">b</span> "#,
        r#"<font color="red">c</font> <mark>d</mark></p>"#
    ));
    assert_eq!(doc["content"], json!([paragraph(json!([text("a b c d")]))]));
    assert_eq!(losses.get("style"), 2);
    assert_eq!(losses.get("class"), 1);
    assert_eq!(losses.get("unwrapped:span"), 1);
    assert_eq!(losses.get("unwrapped:font"), 1);
    assert_eq!(losses.get("unwrapped:mark"), 1);
}

#[test]
fn a_huge_body_is_one_html_block() {
    let body = "<p>x</p>".repeat(MAX_HTML / 8 + 1);
    let (doc, losses) = convert(&body);
    assert_eq!(doc["content"], json!([raw(&body)]));
    assert_eq!(losses.get("too-large"), 1);

    // Under the byte cap but past the node limit.
    let body = "x<br>".repeat(60_000);
    let (doc, losses) = convert(&body);
    assert_eq!(doc["content"], json!([raw(&body)]));
    assert_eq!(losses.get("too-large"), 1);
}

#[test]
fn caption_gallery_and_embed_shortcodes() {
    let (doc, losses) = convert(concat!(
        r#"[caption id="attachment_7" width="300"]<img src="a.jpg" class="wp-image-7"> Sunset[/caption]"#,
        "\n\n[gallery ids=\"7, 8,9\"]\n\n",
        "[embed]https://vimeo.com/1[/embed]\n\n",
        "https://youtu.be/x\n\n",
        "before\nhttps://www.youtube.com/watch?v=y\nafter",
    ));
    let embed = |url: &str, p: &str| json!({"type": "block", "attrs": {"blockType": "embed", "fields": {"url": url, "provider": p}}});
    assert_eq!(
        doc["content"],
        json!([
            {"type": "upload", "attrs": {"relationTo": "media", "value": media(7).to_string()}},
            paragraph(json!([text("Sunset")])),
            {"type": "block", "attrs": {"blockType": "gallery", "fields": {"images": [
                media(7).to_string(), media(8).to_string()]}}},
            embed("https://vimeo.com/1", "vimeo"),
            embed("https://youtu.be/x", "youtube"),
            paragraph(json!([text("before")])),
            embed("https://www.youtube.com/watch?v=y", "youtube"),
            paragraph(json!([text("after")])),
        ])
    );
    // Attachment 9 wasn't brought in.
    assert_eq!(losses.get("gallery-image"), 1, "{losses:?}");

    // A field without the blocks keeps the shortcodes as text, counted.
    let plain = field(json!({"blocks": []}));
    let (doc, losses) = convert_for(
        "[gallery ids=\"7\"]\n\n[embed]https://vimeo.com/1[/embed]",
        &plain,
    );
    assert_eq!(
        doc["content"],
        json!([
            paragraph(json!([text("[gallery ids=\"7\"]")])),
            paragraph(json!([text("[embed]https://vimeo.com/1[/embed]")]))
        ])
    );
    assert_eq!(losses.get("shortcode:gallery"), 1);
    assert_eq!(losses.get("shortcode:embed"), 1);

    // An embed of a script URL is never a block.
    let (doc, losses) = convert("[embed]javascript:alert(1)[/embed]");
    assert_eq!(
        doc["content"],
        json!([paragraph(json!([text(
            "[embed]javascript:alert(1)[/embed]"
        )]))])
    );
    assert_eq!(losses.get("unsafe-link"), 1);
}

#[test]
fn unknown_shortcodes_stay_as_text_counted_by_name() {
    let (doc, losses) = convert(concat!(
        "[contact-form-7 id=\"1\"]\n\n",
        "[contact-form-7 id=\"2\"/]\n\n",
        "[x]y[/x] [[escaped]] [1] [ not one]",
    ));
    assert_eq!(losses.get("shortcode:contact-form-7"), 2, "{losses:?}");
    assert_eq!(losses.get("shortcode:x"), 1);
    assert_eq!(losses.iter().count(), 2, "{losses:?}");
    assert_eq!(
        doc["content"][2],
        paragraph(json!([text("[x]y[/x] [escaped] [1] [ not one]")]))
    );
}

#[test]
fn headings_become_paragraphs_and_missing_features_fall_back() {
    // Rich text fields turn headings on or off as a whole; there are no levels to drop to.
    let kind = field(json!({"features": ["bold", "block"]}));
    let (doc, losses) = convert_for(
        concat!(
            "<h1>Title</h1><table><tr><td>a</td></tr></table>",
            "<ul><li>one</li><li><em>two</em></li></ul><pre>code</pre><hr>",
            "<blockquote>quote</blockquote>a<br>b",
        ),
        &kind,
    );
    assert_eq!(validate(&doc, &kind, "body"), Ok(()));
    assert_eq!(
        doc["content"],
        json!([
            paragraph(json!([text("Title")])),
            raw("<table><tbody><tr><td>a</td></tr></tbody></table>"),
            paragraph(json!([text("one")])),
            paragraph(json!([text("two")])),
            paragraph(json!([text("code")])),
            paragraph(json!([text("quote")])),
            paragraph(json!([text("a b")])),
        ])
    );
    for kind in [
        "feature:heading",
        "feature:table",
        "feature:bulletList",
        "feature:italic",
        "feature:codeBlock",
        "feature:horizontalRule",
        "feature:blockquote",
        "feature:hardBreak",
    ] {
        assert_eq!(losses.get(kind), 1, "{kind}: {losses:?}");
    }

    // Without an `html` block, markup with no node is a code block, else text.
    let code = field(json!({"blocks": []}));
    let (doc, losses) = convert_for("<iframe src=\"x\"></iframe>", &code);
    assert_eq!(
        doc["content"],
        json!([{"type": "codeBlock", "attrs": {"language": "html"},
            "content": [text("<iframe src=\"x\"></iframe>")]}])
    );
    assert_eq!(losses.get("no-html-block"), 1);
    let bare = field(json!({"features": [], "blocks": []}));
    let (doc, _) = convert_for("<iframe src=\"x\"></iframe>", &bare);
    assert_eq!(
        doc["content"],
        json!([paragraph(json!([text("<iframe src=\"x\"></iframe>")]))])
    );
}

#[test]
fn spaces_at_line_ends_go_with_the_break() {
    let (doc, _) = convert("a \n  b<br> c\n\n<p>&nbsp;</p>");
    assert_eq!(
        doc["content"],
        json!([paragraph(
            json!([text("a"), {"type": "hardBreak"}, text("b"), {"type": "hardBreak"}, text("c")])
        )])
    );
    // An unclosed quote runs to the end of the body, as the tokenizer reads it.
    let (doc, _) = convert("<a href=\"x");
    assert_eq!(validate(&doc, &full(), "body"), Ok(()));
}

fn gallery(ids: &[u64]) -> Value {
    let ids: Vec<String> = ids.iter().map(|n| media(*n).to_string()).collect();
    json!({"type": "block", "attrs": {"blockType": "gallery", "fields": {"images": ids}}})
}

#[test]
fn a_gallery_holds_only_its_collections_files_once() {
    // Attachment 8 is matched to a post, not a file: it can't go in a gallery of media.
    let images = |img: &ImgRef| {
        let collection = match img.id? {
            7 => "media",
            8 => "posts",
            _ => return None,
        };
        Some(LinkRef::Doc {
            collection: collection.into(),
            id: media(img.id?),
        })
    };
    let kind = full();
    let ctx = HtmlCtx {
        kind: &kind,
        images: &images,
        internal: &|_| None,
    };
    let (doc, losses) = from_html("[gallery ids=\"7,8,7,7\"]", &ctx);
    assert_eq!(doc["content"], json!([gallery(&[7])]));
    assert_eq!(losses.get("gallery-image"), 1, "{losses:?}");

    // Repeated, a gallery can't grow a body past the node limit.
    let one = format!("[gallery ids=\"{}\"]\n", vec!["7"; 1_000].join(","));
    let (doc, _) = convert(&one);
    assert_eq!(doc["content"], json!([gallery(&[7])]));
    let many = format!(
        "[gallery ids=\"{}\"]\n",
        (0..1_000).map(|_| "7,8").collect::<Vec<_>>().join(",")
    );
    let body = many.repeat(30_000 / 2 + 1);
    let body = &body[..body.len().min(tachyon_core::richtext::html_in::MAX_HTML)];
    let (doc, _) = convert(body);
    let images: usize = doc["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|n| n.pointer("/attrs/fields/images").and_then(Value::as_array))
        .map(Vec::len)
        .sum();
    assert!(images <= 50_000, "{images} images");
}

#[test]
fn dropped_attributes_are_counted() {
    let (_, losses) = convert(concat!(
        r#"<table><tr><td style="x" class="y">a</td></tr></table>"#,
        r#"<ul><li style="x">b</li></ul><p onclick="x" id="y">c</p>"#,
        r#"<a href="/x" rel="nofollow" title="t">d</a>"#,
    ));
    assert_eq!(losses.get("style"), 2, "{losses:?}");
    assert_eq!(losses.get("class"), 1, "{losses:?}");
    assert_eq!(losses.get("attribute"), 4, "{losses:?}");
}

#[test]
fn a_table_kept_as_markup_loses_only_its_shape() {
    let (doc, losses) = convert(
        r#"<table style="x"><tr><td><span>a</span></td></tr><tr><td>b</td><td>c</td></tr></table>"#,
    );
    assert_eq!(doc["content"][0]["attrs"]["blockType"], "html");
    assert_eq!(losses.iter().collect::<Vec<_>>(), vec![("table-shape", 1)]);
}

#[test]
fn shortcodes_in_a_caption_are_read_and_more_is_marked() {
    let (doc, losses) = convert(
        "[caption][embed]https://vimeo.com/1[/embed] Then [caption] and [x][/caption]\n\nA<!--more-->B<!-- note -->",
    );
    assert_eq!(losses.get("shortcode:caption"), 1, "{losses:?}");
    assert_eq!(losses.get("shortcode:x"), 1, "{losses:?}");
    assert_eq!(losses.get("more"), 1, "{losses:?}");
    assert_eq!(losses.get("comment"), 1, "{losses:?}");
    assert_eq!(doc["content"][0]["attrs"]["blockType"], "embed");
}

#[test]
fn the_size_cap_holds_after_shortcodes_grow() {
    // Each `"` in an embed's URL is six bytes as an attribute, twice over.
    let unit = "[embed]https://vimeo.com/\"\"\"\"\"\"\"\"[/embed]\n";
    let body = unit.repeat(tachyon_core::richtext::html_in::MAX_HTML / unit.len());
    let (doc, losses) = convert(&body);
    assert_eq!(losses.get("too-large"), 1, "{losses:?}");
    assert_eq!(validate(&doc, &full(), "body"), Ok(()));
}

/// What a comment hides inside a list or a table goes with it, counted, never unsaid.
#[test]
fn comments_in_lists_and_tables_are_counted() {
    let (_, losses) = convert("<ul><!-- x --><li>a</li></ul>");
    assert_eq!(losses.get("comment"), 1);
    let (_, losses) =
        convert("<table><!-- x --><tbody><!-- y --><tr><!-- z --><td>a</td></tr></tbody></table>");
    assert_eq!(losses.get("comment"), 3);
}
