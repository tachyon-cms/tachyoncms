//! Seeded fuzz for classic HTML to rich text (S5): random bodies, mutated goldens and
//! hostile bodies at the size limit. Each conversion must end, inside a bound, in a
//! document that passes validation for its field (never the `invalid` stand-in, which
//! would mean the reader built a shape it shouldn't), with every link and embed one a
//! browser can only follow to a web page.

use std::time::Duration;

use serde_json::{Value, json};

use super::html_in::{HtmlCtx, ImgRef, MAX_HTML, from_html, max_attrs, parsed_max_attrs};
use super::markdown_fuzz::Rng;
use super::{LinkRef, each_node, safe_href, validate};
use crate::schema::{Field, FieldKind};

/// The most CPU time one hostile body may take in a debug build. An idle laptop takes
/// under 2s for the slowest.
const BOUND: Duration = Duration::from_secs(30);

pub(super) fn field(extra: Value) -> FieldKind {
    let mut def = json!({"name": "body", "type": "richText", "relationTo": ["posts", "media"],
        "blocks": [
            {"slug": "html", "fields": [{"name": "code", "type": "code", "language": "html"}]},
            {"slug": "embed", "fields": [
                {"name": "url", "type": "text"}, {"name": "provider", "type": "text"}]},
            {"slug": "gallery", "fields": [
                {"name": "images", "type": "upload", "relationTo": "media", "hasMany": true}]}
        ],
        "upload": {"collections": {"media": {}}}});
    for (k, v) in extra.as_object().unwrap() {
        def[k] = v.clone();
    }
    serde_json::from_value::<Field>(def).unwrap().kind
}

/// Every feature; none at all; and marks, lists and code blocks without blocks.
fn kinds() -> Vec<FieldKind> {
    vec![
        field(json!({})),
        field(json!({"features": [], "blocks": [], "upload": null})),
        field(
            json!({"features": ["bold", "italic", "link", "bulletList", "codeBlock", "table"],
            "blocks": []}),
        ),
    ]
}

/// Converts `html` for `kind` and checks what comes out.
fn check(html: &str, kind: &FieldKind) {
    let images = |img: &ImgRef| {
        (img.id == Some(7) || img.class.is_some_and(|c| c.contains("wp-image-7"))).then(|| {
            LinkRef::Doc {
                collection: "media".into(),
                id: "0199d5c4-0000-7000-8000-000000000007".parse().unwrap(),
            }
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
    let (doc, losses) = from_html(html, &ctx);
    assert_safe(&doc, &losses, kind, html);
}

/// What a conversion of `html` must give: a document that validates for `kind`, never
/// the `invalid` stand-in, with every link and embed one a browser can only follow to a
/// web page.
pub(super) fn assert_safe(doc: &Value, losses: &super::Losses, kind: &FieldKind, html: &str) {
    let head = || html.chars().take(300).collect::<String>();
    assert_eq!(validate(doc, kind, "body"), Ok(()), "{}", head());
    assert_eq!(losses.get("invalid"), 0, "{}", head());
    each_node(doc, &mut |n| {
        for mark in n
            .get("marks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(href) = mark.pointer("/attrs/href") {
                assert!(
                    href.as_str().is_some_and(safe_href),
                    "{href} from {}",
                    head()
                );
            }
        }
        if n.pointer("/attrs/blockType") == Some(&json!("embed")) {
            let url = n
                .pointer("/attrs/fields/url")
                .and_then(Value::as_str)
                .unwrap();
            assert!(
                safe_href(url) && url.to_ascii_lowercase().starts_with("http"),
                "{url} from {}",
                head()
            );
        }
    });
}

const TAGS: &[&str] = &[
    "p",
    "h1",
    "h3",
    "h6",
    "strong",
    "b",
    "em",
    "i",
    "u",
    "s",
    "del",
    "sub",
    "sup",
    "code",
    "kbd",
    "a",
    "ul",
    "ol",
    "li",
    "blockquote",
    "pre",
    "table",
    "thead",
    "tbody",
    "tr",
    "td",
    "th",
    "caption",
    "span",
    "font",
    "mark",
    "div",
    "figure",
    "figcaption",
    "iframe",
    "script",
    "style",
    "form",
    "select",
    "option",
    "textarea",
    "video",
    "svg",
    "math",
    "template",
    "noscript",
    "title",
    "plaintext",
    "xmp",
    "dl",
    "dd",
    "button",
    "object",
    "marquee",
    "nobr",
    "tcy-embed",
    "tcy-gallery",
    "tcy-caption",
];
const VOIDS: &[&str] = &["br", "hr", "img", "input", "wbr", "col", "embed"];
const ATTRS: &[&str] = &[
    r#"href="https://example.com/a""#,
    r#"href="javascript:alert(1)""#,
    r#"href=" JaVaScRiPt:alert(1)""#,
    r#"href="java&#x09;script:x""#,
    r#"href="data:text/html;base64,PHNjcmlwdD4=""#,
    r#"href="vbscript:x""#,
    r#"href="//evil.example""#,
    r#"href="/\evil.example""#,
    r#"href="https://old.example.com/hello-world/""#,
    r#"href="mailto:a@example.com""#,
    r#"target="_blank""#,
    r#"style="background:url(javascript:alert(1))""#,
    r#"class="wp-image-7 language-rust""#,
    r#"class="language-a b""#,
    r#"onclick="alert(1)""#,
    r#"onerror=alert(1)"#,
    r#"src="x" "#,
    r#"src="data:image/png;base64,AAAA""#,
    r#"colspan="3""#,
    r#"rowspan="0""#,
    r#"rowspan="9999999999999999999999""#,
    r#"colspan="-1""#,
    r#"start="999999999""#,
    r#"start="4""#,
    r#"url="https://vimeo.com/1""#,
    r#"url="javascript:alert(1)""#,
    r#"ids="7,8,x,9""#,
    r#"title="never closed"#,
    r#"a='b"#,
];
const TEXTS: &[&str] = &[
    "plain",
    " ",
    "\n",
    "\n\n",
    "\r\n",
    "\t",
    "\0",
    "é ü 漢字 🎉",
    "&amp;",
    "&amp;amp;",
    "&#8217;",
    "&#0;",
    "&#x110000;",
    "&nbsp;",
    "&notin;",
    "&unknown;",
    "<",
    ">",
    "]]>",
    "<!--",
    "-->",
    "<!-- comment -->",
    "<!DOCTYPE html>",
    "<?php echo 1; ?>",
    "[caption]",
    "[/caption]",
    "[gallery ids=\"7\"]",
    "[embed]https://youtu.be/x[/embed]",
    "[embed]",
    "[contact-form-7 id=\"1\"]",
    "[[escaped]]",
    "https://www.youtube.com/watch?v=x",
    "\nhttps://vimeo.com/2\n",
    "<![CDATA[x]]>",
];

/// A random body of about `size` pieces: tags opened and closed in any order, voids,
/// attributes, text, entities and shortcodes.
pub(super) fn random_html(rng: &mut Rng, size: usize) -> String {
    let mut out = String::new();
    let mut open: Vec<&str> = Vec::new();
    for _ in 0..size {
        match rng.n(10) {
            0..=2 => {
                let tag = rng.pick(TAGS);
                out.push('<');
                out.push_str(tag);
                for _ in 0..rng.n(3) {
                    out.push(' ');
                    out.push_str(rng.pick(ATTRS));
                }
                out.push('>');
                open.push(tag);
            }
            3 => {
                if let Some(tag) = open.pop() {
                    out.push_str(&format!("</{tag}>"));
                }
            }
            4 => out.push_str(&format!("</{}>", rng.pick(TAGS))),
            5 => {
                out.push('<');
                out.push_str(rng.pick(VOIDS));
                if rng.n(2) == 0 {
                    out.push(' ');
                    out.push_str(rng.pick(ATTRS));
                }
                out.push_str(if rng.n(2) == 0 { ">" } else { " />" });
            }
            _ => out.push_str(rng.pick(TEXTS)),
        }
    }
    out
}

#[test]
fn random_bodies_convert_to_valid_rich_text() {
    let kinds = kinds();
    let mut rng = Rng(0x5eed_4854_4d4c);
    for case in 0..3_000 {
        let size = 1 + rng.n(60);
        let html = random_html(&mut rng, size);
        check(&html, &kinds[case % kinds.len()]);
    }
}

/// The goldens, mutated: bytes flipped, cut short, spliced into each other.
#[test]
fn mutated_goldens_convert_to_valid_rich_text() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/html_in");
    let mut goldens: Vec<Vec<u8>> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "html"))
        .map(|p| std::fs::read(p).unwrap())
        .collect();
    goldens.sort();
    assert!(goldens.len() >= 8);
    let kinds = kinds();
    let mut rng = Rng(0x6d75_7461_7465);
    for case in 0..3_000 {
        let mut bytes = goldens[rng.n(goldens.len())].clone();
        for _ in 0..1 + rng.n(8) {
            let at = rng.n(bytes.len().max(1));
            match rng.n(4) {
                0 => bytes[at] ^= 1 << rng.n(8),
                1 => bytes.truncate(at),
                2 => bytes.insert(at, b"<>[]/\"'=&\n"[rng.n(10)]),
                _ => {
                    let other = &goldens[rng.n(goldens.len())];
                    let from = rng.n(other.len());
                    let piece = other[from..(from + rng.n(200)).min(other.len())].to_vec();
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

/// `n` copies of what `unit` makes of each number.
fn numbered(n: usize, unit: impl Fn(usize) -> String) -> String {
    let mut out = String::new();
    for i in 0..n {
        let piece = unit(i);
        if out.len() + piece.len() > MAX_HTML - 64 {
            break;
        }
        out.push_str(&piece);
    }
    out
}

/// Bodies that once made, or could make, a reader do quadratic work or nest past its
/// stack: each ends inside `BOUND`, as valid rich text (kept whole or not).
#[test]
fn hostile_bodies_stay_bounded() {
    let half = |a: &str, b: &str| {
        let mut s = a.repeat(MAX_HTML / 2 / a.len());
        s.push_str(&b.repeat((MAX_HTML / 2 - 64) / b.len()));
        s
    };
    let cases: Vec<(&str, String)> = vec![
        ("nested divs", fill("<div>")),
        ("nested blockquotes", fill("<blockquote>")),
        ("nested lists", fill("<ul><li>")),
        ("nested tables", fill("<table><tr><td>")),
        ("nested spans", fill("<span>")),
        ("nested links", fill("<a href=\"/x\">x")),
        ("divs then stray ends", half("<div>", "</p>")),
        ("divs then stray formatting ends", half("<div>", "</b>")),
        ("formatting then stray div ends", half("<b>", "</div>")),
        (
            "distinct formatting elements",
            numbered(usize::MAX, |i| format!("<b id={i}>x")),
        ),
        (
            "formatting elements left open in divs",
            numbered(usize::MAX, |i| format!("<div><b id={i}></div>")),
        ),
        (
            "formatting elements kept past table cells",
            numbered(usize::MAX, |i| {
                format!("<div><b id={i}></div><table><td></b></table>")
            })[..MAX_HTML / 2]
                .to_owned()
                + &fill("</i>")[..MAX_HTML / 4],
        ),
        ("ignored ends inside tables", fill("<div><table></div>")),
        ("misnested formatting", fill("<b><i></b></i>")),
        (
            "font and italic",
            numbered(usize::MAX, |i| format!("<font size={i}><i>x")),
        ),
        ("flat paragraphs", fill("<p>x</p>")),
        ("empty paragraphs", fill("<p></p>")),
        ("breaks", fill("<br>")),
        ("line ends", fill("a\n")),
        ("blank lines", fill("a\n\n")),
        ("spaces", fill(" ")),
        ("entities", fill("&amp;")),
        ("astral entities", fill("&#x1F600;")),
        ("bad entities", fill("&#x110000;&#0;&bogus")),
        (
            "one huge attribute",
            format!("<a href=\"{}\">x</a>", "a".repeat(MAX_HTML - 64)),
        ),
        (
            "many attributes",
            format!("<p {}>x</p>", numbered(usize::MAX, |i| format!("a{i}=1 "))),
        ),
        (
            "many attributes on formatting elements",
            numbered(usize::MAX, |i| {
                format!(
                    "<b {}>",
                    (0..60).map(|k| format!("a{k}={i} ")).collect::<String>()
                )
            }),
        ),
        (
            "duplicate attributes",
            format!("<p {}>x</p>", "a=1 ".repeat((MAX_HTML - 64) / 4)),
        ),
        ("shortcode openings", fill("[a ")),
        ("captions without a close", fill("[caption x]")),
        ("embeds without a close", fill("[embed]x")),
        ("galleries", fill("[gallery ids=\"7,7,7,7,7,7\"]")),
        (
            "a huge gallery",
            format!("[gallery ids=\"{}\"]", "7,".repeat((MAX_HTML - 64) / 2)),
        ),
        ("escaped shortcodes", fill("[[x]]")),
        ("brackets", fill("[")),
        ("comments", fill("<!--x-->")),
        (
            "an unclosed comment",
            format!("<!--{}", "x".repeat(MAX_HTML - 64)),
        ),
        (
            "raw text",
            format!("<script>{}", "<div>".repeat((MAX_HTML - 64) / 5)),
        ),
        ("svg", fill("<svg><g>")),
        ("templates", fill("<template>")),
        ("selects", fill("<select><option>")),
        ("cells", fill("<td>")),
        (
            "rowspans",
            fill("<table><tr><td rowspan=1000>x</td></tr></table>"),
        ),
        ("lone urls", fill("https://youtu.be/x\n")),
        (
            "attributes on an end tag",
            format!("</p {}>", numbered(usize::MAX, |i| format!("a{i} "))),
        ),
        (
            "attributes glued by quotes",
            format!(
                "<p x=\"\"{}>",
                numbered(usize::MAX, |i| format!("a{i}=\"\""))
            ),
        ),
        (
            "attributes glued by quotes on an end tag",
            format!(
                "</p x=\"\"{}>",
                numbered(usize::MAX, |i| format!("a{i}=\"\""))
            ),
        ),
        (
            "a quote in a tag name",
            format!("<p=\" {}>", numbered(usize::MAX, |i| format!("a{i} "))),
        ),
        (
            "a quote in an unquoted value",
            format!("<p x=y=\" {}>", numbered(usize::MAX, |i| format!("a{i} "))),
        ),
        (
            "a quote the tokenizer reads in a comment",
            format!(
                "<!-- <p x=\" --><p {}>\"",
                numbered(usize::MAX, |i| format!("a{i} "))
            ),
        ),
        (
            "a quote the tokenizer reads in a script",
            format!(
                "<script><p x=\"</script><p {}>\"",
                numbered(usize::MAX, |i| format!("a{i} "))
            ),
        ),
        ("nulls", fill("\0")),
        ("carriage returns", fill("\r")),
    ];
    let kinds = kinds();
    for (name, html) in &cases {
        assert!(html.len() <= MAX_HTML, "{name}: {}", html.len());
        let start = crate::cpu_time();
        check(html, &kinds[0]);
        let took = crate::cpu_time() - start;
        eprintln!("{name}: {took:?}");
        assert!(took < BOUND, "{name} took {took:?}");
    }
    // Past the size limit, and a bit past it in characters that take several bytes.
    check(&"x".repeat(MAX_HTML + 1), &kinds[0]);
    check(&"é".repeat(MAX_HTML / 2 + 1), &kinds[1]);
}

/// Random tags dense in what attribute parsing turns on (quotes, `=`, `/`, spaces, `<`,
/// comments, scripts): the pre-scan never counts fewer attributes on a tag than the
/// parser gives its element, so the tokenizer never meets a tag the scan let past.
#[test]
fn the_attribute_scan_never_counts_fewer_than_the_parser() {
    const BITS: &[&str] = &[
        "<p",
        "<b",
        "</p",
        "</",
        "<",
        ">",
        "/",
        "/>",
        " ",
        "\n",
        "=",
        "\"",
        "'",
        "a",
        "b",
        "c",
        "d",
        "ab",
        "=\"x\"",
        "='y'",
        "=z",
        "<!--",
        "-->",
        "<!",
        "<?",
        "<script>",
        "</script>",
        "<style>",
        "</style>",
        "<svg>",
        "<textarea>",
        "</textarea>",
        "<![CDATA[",
        "]]>",
        "<html",
        "<body",
    ];
    let mut rng = Rng(0x6174_7472_7363);
    for _ in 0..20_000 {
        let html: String = (0..1 + rng.n(40)).map(|_| rng.pick(BITS)).collect();
        let scanned = max_attrs(&html);
        if let Some(parsed) = parsed_max_attrs(&html) {
            assert!(scanned >= parsed, "{scanned} < {parsed} in {html:?}");
        }
    }
}
