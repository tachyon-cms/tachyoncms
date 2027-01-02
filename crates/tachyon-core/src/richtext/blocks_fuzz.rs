//! Seeded fuzz for block markup to rich text (S6): random block trees over random HTML,
//! the goldens and the WXR fixture's block post mutated, and hostile bodies at the size
//! limit. Each conversion must end, inside a bound, in a document that passes validation
//! for its field, with every link, embed and button one a browser can only follow to a
//! web page, however deep in block fields it sits.

use std::time::Duration;

use serde_json::{Value, json};

use super::blocks_in::{MAX_ATTRS_JSON, MAX_BLOCK_DEPTH, MAX_BLOCKS, from_blocks, parse_blocks};
use super::html_fuzz::{assert_safe, field, random_html};
use super::html_in::{HtmlCtx, ImgRef, MAX_HTML};
use super::markdown_fuzz::Rng;
use super::{LinkRef, safe_href};
use crate::schema::FieldKind;

/// The most CPU time one hostile body may take in a debug build.
const BOUND: Duration = Duration::from_secs(30);

/// The five standard blocks; `columns` holds rich text that takes the other four.
fn standard(nested: bool) -> Value {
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
                 "blocks": standard(false), "upload": {"collections": {"media": {}}}}]}]}
        ));
    }
    blocks
}

/// The standard blocks; none at all; marks and code blocks only; and no `columns`.
fn kinds() -> Vec<FieldKind> {
    vec![
        field(json!({"blocks": standard(true)})),
        field(json!({"features": [], "blocks": [], "upload": null})),
        field(
            json!({"features": ["bold", "italic", "link", "bulletList", "codeBlock"],
            "blocks": []}),
        ),
        field(json!({"blocks": standard(false)})),
    ]
}

/// Shared blocks: 1 holds a paragraph, 2 holds itself, 3 holds 1 many times over, 4 is
/// just under the size limit, and 5 holds 4 twice.
fn reusable(id: u64) -> Option<String> {
    match id {
        1 => Some("<!-- wp:paragraph --><p>shared</p><!-- /wp:paragraph -->".into()),
        2 => Some("<!-- wp:block {\"ref\":2} /-->".into()),
        3 => Some("<!-- wp:block {\"ref\":1} /-->".repeat(2_000)),
        4 => Some("<!-- wp:paragraph --><p>x</p><!-- /wp:paragraph -->".repeat(MAX_HTML / 60)),
        5 => Some("<!-- wp:block {\"ref\":4} /--><!-- wp:block {\"ref\":4} /-->".into()),
        _ => None,
    }
}

/// Every href, embed URL and button URL in `v`, block fields included, is a safe one.
fn all_safe(v: &Value, head: &str) {
    match v {
        Value::Object(o) => {
            if o.get("type") == Some(&json!("link"))
                && let Some(href) = o.get("attrs").and_then(|a| a.get("href"))
            {
                assert!(href.as_str().is_some_and(safe_href), "{href} from {head}");
            }
            if let Some(Value::Object(f)) = o.get("attrs").and_then(|a| a.get("fields")) {
                if o["attrs"]["blockType"] == "embed" {
                    let url = f["url"].as_str().unwrap_or("");
                    assert!(
                        safe_href(url) && url.to_ascii_lowercase().starts_with("http"),
                        "{url} from {head}"
                    );
                }
                for row in f
                    .get("buttons")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if let Some(url) = row.get("url") {
                        assert!(url.as_str().is_some_and(safe_href), "{url} from {head}");
                    }
                }
            }
            o.values().for_each(|v| all_safe(v, head));
        }
        Value::Array(a) => a.iter().for_each(|v| all_safe(v, head)),
        _ => {}
    }
}

fn check(content: &str, kind: &FieldKind) {
    let images = |img: &ImgRef| {
        (img.id.is_some_and(|id| id == 7 || id == 50)
            || img.class.is_some_and(|c| c.contains("wp-image-7")))
        .then(|| LinkRef::Doc {
            collection: "media".into(),
            id: "0199d5c4-0000-7000-8000-000000000007".parse().unwrap(),
        })
    };
    let internal = |href: &str| {
        href.contains("hello-world").then(|| LinkRef::Doc {
            collection: "posts".into(),
            id: "0199d5c4-0000-7000-8000-0000000000a1".parse().unwrap(),
        })
    };
    let ctx = HtmlCtx {
        kind,
        images: &images,
        internal: &internal,
    };
    let (doc, losses, _) = from_blocks(content, &ctx, &reusable);
    assert_safe(&doc, &losses, kind, content);
    let head = content.chars().take(300).collect::<String>();
    all_safe(&doc, &head);
    // Nothing with text in it goes missing unsaid: a block that gave no node counted a
    // loss, or held no text.
    let silent = super::blocks_in::SILENT.with(|s| std::mem::take(&mut *s.borrow_mut()));
    if losses.get("too-large") == 0 {
        for markup in silent {
            let text = visible(&markup);
            assert!(
                text.is_empty(),
                "{markup:?} vanished with {text:?} in it, from {head}"
            );
        }
    }
}

/// The text of `markup` outside its tags and comments, blanks and `&nbsp;` left out;
/// nothing when its tags can't be told apart without a parser (a `<` inside a tag, a
/// tag or comment never ended), as a mutated body's often can't.
fn visible(markup: &str) -> String {
    #[derive(PartialEq)]
    enum S {
        Text,
        Tag(Option<char>),
        Comment,
    }
    let markup = markup.replace("&nbsp;", " ");
    let mut out = String::new();
    let mut s = S::Text;
    let mut i = 0;
    let b = markup.as_str();
    while let Some(c) = b[i..].chars().next() {
        let rest = &b[i..];
        i += c.len_utf8();
        s = match (s, c) {
            (S::Text, '<') if rest.starts_with("<!--") => {
                i += 3;
                S::Comment
            }
            (S::Text, '<') => S::Tag(None),
            (S::Text, c) => {
                if !c.is_whitespace() && c != '\u{a0}' {
                    out.push(c);
                }
                S::Text
            }
            (S::Comment, _) if rest.starts_with("-->") => {
                i += 2;
                S::Text
            }
            (S::Comment, _) => S::Comment,
            (S::Tag(_), '<') => return String::new(),
            (S::Tag(Some(q)), c) if c == q => S::Tag(None),
            (S::Tag(Some(q)), _) => S::Tag(Some(q)),
            (S::Tag(None), '"' | '\'') => S::Tag(Some(c)),
            (S::Tag(None), '>') => S::Text,
            (S::Tag(None), _) => S::Tag(None),
        };
    }
    match s {
        S::Text => out,
        _ => String::new(),
    }
}

const NAMES: &[&str] = &[
    "paragraph",
    "heading",
    "list",
    "list-item",
    "quote",
    "pullquote",
    "code",
    "preformatted",
    "table",
    "separator",
    "verse",
    "image",
    "gallery",
    "embed",
    "core-embed/youtube",
    "buttons",
    "button",
    "columns",
    "column",
    "group",
    "cover",
    "media-text",
    "row",
    "stack",
    "html",
    "shortcode",
    "block",
    "more",
    "nextpage",
    "spacer",
    "latest-posts",
    "jetpack/slideshow",
    "core/paragraph",
];
const ATTRS: &[&str] = &[
    "",
    "{\"id\":7}",
    "{\"id\":50,\"sizeSlug\":\"large\",\"align\":\"wide\"}",
    "{\"ids\":[7,50,7,99]}",
    "{\"ids\":\"x\"}",
    "{\"url\":\"https://vimeo.com/1\",\"providerNameSlug\":\"vimeo\"}",
    "{\"url\":\"javascript:alert(1)\"}",
    "{\"url\":\" JaVaScRiPt:x\"}",
    "{\"url\":\"https://x.example/\\u0000\"}",
    "{\"providerNameSlug\":\"<script>\"}",
    "{\"width\":\"33%\"}",
    "{\"width\":66.6}",
    "{\"width\":\"\\u0000\"}",
    "{\"width\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"}",
    "{\"ref\":1}",
    "{\"ref\":2}",
    "{\"ref\":3}",
    "{\"ref\":5}",
    "{\"ref\":-1}",
    "{\"ref\":\"1\"}",
    "{\"mediaId\":7,\"mediaPosition\":\"right\"}",
    "{\"className\":\"is-style-outline custom wp-embed-aspect-16-9\"}",
    "{\"style\":{\"color\":{\"text\":\"red\"},\"typography\":{}}}",
    "{\"dropCap\":true,\"textColor\":\"x\",\"fontSize\":\"l\"}",
    "{\"layout\":{\"type\":\"flex\"}}",
    "{\"level\":9}",
    "{\"a\":",
    "{\"a\":\"-->\"}",
    "[1,2]",
    "{}",
];
const HTML: &[&str] = &[
    "<p>text</p>",
    "<figure><img src=\"x\" class=\"wp-image-7\" alt=\"a\"><figcaption>cap <em>x</em></figcaption></figure>",
    "<figcaption>only</figcaption>",
    "<a href=\"https://example.com/\" target=\"_blank\">go</a>",
    "<a href=\"javascript:alert(1)\">bad</a>",
    "<pre class=\"wp-block-verse\">a\n  b\n\nc</pre>",
    "<pre>",
    "</pre>",
    "<ul><li>x</li></ul>",
    "<blockquote>",
    "</blockquote>",
    "<div>",
    "</div>",
    "<table><tr><td>a</td></tr></table>",
    "[gallery ids=\"7\"]",
    "[embed]https://youtu.be/x[/embed]",
    "\n",
    "\n\n",
    " ",
    "\0",
    "<!--",
    "-->",
    "<!--more-->",
    "<!-- wp:",
    "<!-- /wp:",
    "}",
    "/",
    "https://vimeo.com/2",
];

/// A random body of about `size` pieces: block comments opened, closed and self-closed
/// in any order, with random attributes, around HTML pieces and random HTML.
fn random_blocks(rng: &mut Rng, size: usize) -> String {
    let mut out = String::new();
    let mut open: Vec<&str> = Vec::new();
    for _ in 0..size {
        match rng.n(12) {
            0..=2 => {
                let name = rng.pick(NAMES);
                let attrs = rng.pick(ATTRS);
                out.push_str(&format!(
                    "<!-- wp:{name} {attrs}{}-->",
                    if attrs.is_empty() { "" } else { " " }
                ));
                open.push(name);
            }
            3..=4 => {
                if let Some(name) = open.pop() {
                    out.push_str(&format!("<!-- /wp:{name} -->"));
                }
            }
            5 => out.push_str(&format!("<!-- /wp:{} -->", rng.pick(NAMES))),
            6 => {
                let attrs = rng.pick(ATTRS);
                let sp = if attrs.is_empty() { "" } else { " " };
                out.push_str(&format!("<!-- wp:{} {attrs}{sp}/-->", rng.pick(NAMES)));
            }
            7 => {
                let n = 1 + rng.n(4);
                out.push_str(&random_html(rng, n));
            }
            _ => out.push_str(rng.pick(HTML)),
        }
    }
    while rng.n(3) != 0
        && let Some(name) = open.pop()
    {
        out.push_str(&format!("<!-- /wp:{name} -->"));
    }
    out
}

#[test]
fn random_block_bodies_convert_to_valid_rich_text() {
    let kinds = kinds();
    let mut rng = Rng(0x5eed_626c_6f63);
    for case in 0..3_000 {
        let size = 1 + rng.n(50);
        let body = random_blocks(&mut rng, size);
        check(&body, &kinds[case % kinds.len()]);
    }
}

/// The goldens and the fixture's block post, mutated: bytes flipped, cut short, spliced.
#[test]
fn mutated_block_bodies_convert_to_valid_rich_text() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/blocks_in");
    let mut bodies: Vec<Vec<u8>> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "html"))
        .map(|p| std::fs::read(p).unwrap())
        .collect();
    bodies.sort();
    assert!(bodies.len() >= 13);
    let xml = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../tachyon-import/tests/fixtures/small.xml"
    ))
    .unwrap();
    let post = &xml[xml.find("Every block in the harbour").unwrap()..];
    let post = &post[post.find("<![CDATA[<!-- wp:").unwrap() + 9..];
    bodies.push(post.as_bytes()[..post.find("]]>").unwrap()].to_vec());
    let kinds = kinds();
    let mut rng = Rng(0x6d75_7462_6c6b);
    for case in 0..2_000 {
        let mut bytes = bodies[rng.n(bodies.len())].clone();
        for _ in 0..1 + rng.n(8) {
            let at = rng.n(bytes.len().max(1));
            match rng.n(4) {
                0 => bytes[at] ^= 1 << rng.n(8),
                1 => bytes.truncate(at),
                2 => bytes.insert(at, b"<>{}/\"'-!\n"[rng.n(10)]),
                _ => {
                    let other = &bodies[rng.n(bodies.len())];
                    let from = rng.n(other.len());
                    let piece = other[from..(from + rng.n(300)).min(other.len())].to_vec();
                    bytes.splice(at..at, piece);
                }
            }
            if bytes.is_empty() {
                break;
            }
        }
        check(&String::from_utf8_lossy(&bytes), &kinds[case % kinds.len()]);
    }
}

/// `unit` repeated to just under the size limit.
fn fill(unit: &str) -> String {
    unit.repeat((MAX_HTML - 64) / unit.len())
}

/// Bodies that could make the parser or the mapping do quadratic work, nest past a
/// stack, or grow without bound: each ends inside `BOUND`, as valid rich text.
#[test]
fn hostile_block_bodies_stay_bounded() {
    let nested =
        |open: &str, close: &str, n: usize, inner: &str| open.repeat(n) + inner + &close.repeat(n);
    let big_attrs = format!(
        "<!-- wp:paragraph {{\"x\":\"{}\"}} --><p>x</p><!-- /wp:paragraph -->",
        "a".repeat(MAX_ATTRS_JSON - 16)
    );
    let cases: Vec<(&str, String)> = vec![
        ("openers", fill("<!-- wp:group -->")),
        (
            "openers of many names",
            (0..150_000)
                .map(|i| format!("<!-- wp:a{i} -->"))
                .collect::<String>()[..MAX_HTML - 64]
                .to_owned(),
        ),
        (
            "openers then stray closers",
            fill("<!-- wp:group -->")[..MAX_HTML / 2].to_owned()
                + &fill("<!-- /wp:quote -->")[..MAX_HTML / 2 - 64],
        ),
        ("openers then one closer each way", {
            let mut s = fill("<!-- wp:group --><!-- wp:quote -->")[..MAX_HTML / 2].to_owned();
            s.push_str(&fill("<!-- /wp:group -->")[..MAX_HTML / 2 - 64]);
            s
        }),
        ("stray closers", fill("<!-- /wp:group -->")),
        ("openers without an end", fill("<!-- wp:paragraph ")),
        (
            "openers with attributes without an end",
            fill("<!-- wp:paragraph {\"a\":1} "),
        ),
        (
            "attributes never closed",
            format!("<!-- wp:paragraph {{\"a\":\"{}", "x".repeat(MAX_HTML - 64)),
        ),
        ("comment starts", fill("<!--")),
        ("comment starts with a name", fill("<!-- wp:a")),
        ("self-closing blocks", fill("<!-- wp:spacer /-->")),
        (
            "self-closing blocks with text",
            fill("<!-- wp:spacer /-->x"),
        ),
        (
            "paragraph blocks",
            fill("<!-- wp:paragraph --><p>x</p><!-- /wp:paragraph -->"),
        ),
        (
            "images",
            fill(
                "<!-- wp:image {\"id\":7} --><figure><img src=\"x\" class=\"wp-image-7\"></figure><!-- /wp:image -->",
            ),
        ),
        (
            "galleries of images",
            fill(
                "<!-- wp:gallery --><!-- wp:image {\"id\":7} /--><!-- wp:image {\"id\":50} /--><!-- /wp:gallery -->",
            ),
        ),
        (
            "a gallery of many ids",
            format!(
                "<!-- wp:gallery {{\"ids\":[{}7]}} /-->",
                "7,".repeat(MAX_ATTRS_JSON / 2 - 16)
            ),
        ),
        (
            "embeds",
            fill(
                "<!-- wp:embed {\"url\":\"https://vimeo.com/1\"} --><figure><figcaption>c</figcaption></figure><!-- /wp:embed -->",
            ),
        ),
        (
            "buttons",
            fill(
                "<!-- wp:buttons --><!-- wp:button --><a href=\"/x\">b</a><!-- /wp:button --><!-- /wp:buttons -->",
            ),
        ),
        (
            "many buttons in one",
            format!(
                "<!-- wp:buttons -->{}<!-- /wp:buttons -->",
                fill("<!-- wp:button --><a href=\"/x\">b</a><!-- /wp:button -->")[..MAX_HTML - 128]
                    .to_owned()
            ),
        ),
        (
            "columns",
            fill(
                "<!-- wp:columns --><!-- wp:column --><p>x</p><!-- /wp:column --><!-- /wp:columns -->",
            ),
        ),
        (
            "nested columns",
            nested(
                "<!-- wp:columns --><!-- wp:column -->",
                "<!-- /wp:column --><!-- /wp:columns -->",
                MAX_BLOCK_DEPTH,
                "<p>deep</p>",
            ),
        ),
        (
            "nested groups",
            nested(
                "<!-- wp:group -->",
                "<!-- /wp:group -->",
                MAX_BLOCK_DEPTH + 8,
                "<p>deep</p>",
            ),
        ),
        (
            "nested quotes",
            nested(
                "<!-- wp:quote --><blockquote>",
                "</blockquote><!-- /wp:quote -->",
                MAX_BLOCK_DEPTH,
                "<p>deep</p>",
            ),
        ),
        (
            "nested lists",
            nested(
                "<!-- wp:list --><ul><li>",
                "</li></ul><!-- /wp:list -->",
                MAX_BLOCK_DEPTH,
                "x",
            ),
        ),
        (
            "verse lines",
            format!(
                "<!-- wp:verse --><pre>{}</pre><!-- /wp:verse -->",
                fill("a\n")
            ),
        ),
        (
            "html blocks",
            fill("<!-- wp:html --><b>x</b><!-- /wp:html -->"),
        ),
        (
            "third-party blocks",
            fill("<!-- wp:x/y --><div></div><!-- /wp:x/y -->"),
        ),
        ("shared blocks", fill("<!-- wp:block {\"ref\":1} /-->")),
        (
            "shared blocks of shared blocks",
            fill("<!-- wp:block {\"ref\":3} /-->"),
        ),
        (
            "large shared blocks",
            fill("<!-- wp:block {\"ref\":5} /-->"),
        ),
        ("a shared loop", fill("<!-- wp:block {\"ref\":2} /-->")),
        // Under the block limit, so each is inlined until the shared budget runs out.
        (
            "shared blocks of shared blocks, under the block limit",
            "<!-- wp:block {\"ref\":3} /-->".repeat(MAX_BLOCKS - 10),
        ),
        (
            "large shared blocks, under the block limit",
            "<!-- wp:block {\"ref\":5} /-->".repeat(MAX_BLOCKS - 10),
        ),
        (
            "columns nested past the text's depth",
            nested(
                "<!-- wp:columns --><!-- wp:column -->",
                "<!-- /wp:column --><!-- /wp:columns -->",
                MAX_BLOCK_DEPTH / 2 - 1,
                "<p>deep</p>",
            ),
        ),
        ("large attributes", fill(&big_attrs)),
        (
            "bad attributes",
            fill("<!-- wp:paragraph {\"a\":} --><p>x</p><!-- /wp:paragraph -->"),
        ),
        (
            "deep attributes",
            format!(
                "<!-- wp:paragraph {}{} --><p>x</p><!-- /wp:paragraph -->",
                "{\"a\":".repeat(20_000),
                "}".repeat(20_000)
            ),
        ),
        (
            "covers",
            fill(
                "<!-- wp:cover {\"url\":\"x\"} --><img src=\"x\"><!-- wp:paragraph --><p>x</p><!-- /wp:paragraph --><!-- /wp:cover -->",
            ),
        ),
        (
            "classic text between blocks",
            fill("a\n\n<!-- wp:separator /-->"),
        ),
    ];
    let kinds = kinds();
    for (name, body) in &cases {
        assert!(body.len() <= MAX_HTML, "{name}: {}", body.len());
        let start = crate::cpu_time();
        check(body, &kinds[0]);
        let took = crate::cpu_time() - start;
        eprintln!("{name}: {took:?}");
        assert!(took < BOUND, "{name} took {took:?}");
        let start = crate::cpu_time();
        let _ = parse_blocks(body);
        assert!(crate::cpu_time() - start < BOUND, "{name}: parse");
    }
    check(&"x".repeat(MAX_HTML + 1), &kinds[0]);
}
