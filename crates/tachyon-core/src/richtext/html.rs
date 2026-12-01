//! Rich text as HTML: escaped, with heading anchors and links that can only go somewhere safe.

use std::fmt::Write;

use serde_json::Value;

use super::{RenderCtx, attr, children, code_language, field_text, heading_ids, kind, safe_href};

/// `doc` as HTML. Text and attribute values are escaped, every `href` is checked again as
/// it's written (stored data can outlive a rule), and an internal link the context can't
/// give a URL for is its text alone. Block nodes are `<div data-block="…">` with their
/// fields as `data-*` attributes; relationship nodes are `<div data-relationship>` around
/// the linked document's title; upload nodes are an `<img>`, in a `<picture>` when its
/// sizes come in other types, or a link to the file, with their fields as `data-*`.
pub fn to_html(doc: &Value, ctx: &RenderCtx) -> String {
    let mut out = String::new();
    let mut ids = heading_ids(doc).into_iter();
    for node in children(doc) {
        node_html(node, ctx, &mut ids, &mut out);
    }
    out
}

/// What `esc` writes in place of `c`, if anything.
fn entity(c: char) -> Option<&'static str> {
    match c {
        '&' => Some("&amp;"),
        '<' => Some("&lt;"),
        '>' => Some("&gt;"),
        '"' => Some("&quot;"),
        '\'' => Some("&#39;"),
        _ => None,
    }
}

/// `s` safe to put in text or a quoted attribute.
fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match entity(c) {
            Some(e) => out.push_str(e),
            None => out.push(c),
        }
    }
    out
}

/// How many bytes HTML writes for `s`, escaped, without writing it.
pub fn html_len(s: &str) -> usize {
    s.chars()
        .map(|c| entity(c).map_or(c.len_utf8(), str::len))
        .sum()
}

/// `fieldName` as `data-field-name`; `None` for a name that isn't plain letters, digits
/// and underscores, which a valid schema never has.
fn data_name(name: &str) -> Option<String> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let mut out = String::from("data-");
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
    }
    Some(out)
}

fn node_html(
    node: &Value,
    ctx: &RenderCtx,
    ids: &mut impl Iterator<Item = String>,
    out: &mut String,
) {
    let inner = |ids: &mut _, out: &mut String| {
        for child in children(node) {
            node_html(child, ctx, ids, out);
        }
    };
    let wrap = |tag: &str, ids: &mut _, out: &mut String| {
        let _ = write!(out, "<{tag}>");
        inner(ids, out);
        let _ = write!(out, "</{tag}>");
    };
    let number = |name| attr(node, name).and_then(Value::as_u64);
    match kind(node) {
        "text" => text_html(node, ctx, out),
        "paragraph" => wrap("p", ids, out),
        "heading" => {
            let level = number("level").unwrap_or(1).clamp(1, 6);
            let id = ids.next().unwrap_or_default();
            let _ = write!(out, "<h{level} id=\"{}\">", esc(&id));
            inner(ids, out);
            let _ = write!(out, "</h{level}>");
        }
        "bulletList" => wrap("ul", ids, out),
        "orderedList" => match number("start").filter(|&s| s != 1) {
            Some(start) => {
                let _ = write!(out, "<ol start=\"{start}\">");
                inner(ids, out);
                out.push_str("</ol>");
            }
            None => wrap("ol", ids, out),
        },
        "listItem" => wrap("li", ids, out),
        "taskList" => {
            out.push_str("<ul data-task-list>");
            inner(ids, out);
            out.push_str("</ul>");
        }
        "taskItem" => {
            let checked = attr(node, "checked") == Some(&Value::Bool(true));
            let _ = write!(out, "<li data-checked=\"{checked}\">");
            inner(ids, out);
            out.push_str("</li>");
        }
        "blockquote" => wrap("blockquote", ids, out),
        "horizontalRule" => out.push_str("<hr>"),
        "hardBreak" => out.push_str("<br>"),
        "codeBlock" => {
            match code_language(node) {
                Some(lang) => {
                    let _ = write!(out, "<pre><code class=\"language-{}\">", esc(lang));
                }
                None => out.push_str("<pre><code>"),
            }
            for child in children(node) {
                out.push_str(&esc(child
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("")));
            }
            out.push_str("</code></pre>");
        }
        "table" => wrap("table", ids, out),
        "tableRow" => wrap("tr", ids, out),
        cell @ ("tableCell" | "tableHeader") => {
            let tag = if cell == "tableCell" { "td" } else { "th" };
            out.push('<');
            out.push_str(tag);
            for span in ["colspan", "rowspan"] {
                if let Some(n) = number(span).filter(|&n| n > 1) {
                    let _ = write!(out, " {span}=\"{n}\"");
                }
            }
            out.push('>');
            inner(ids, out);
            let _ = write!(out, "</{tag}>");
        }
        "relationship" => {
            let to = attr(node, "relationTo").and_then(Value::as_str);
            let value = attr(node, "value");
            if let Some(title) = to.zip(value).and_then(|(to, v)| (ctx.title)(to, v)) {
                let _ = write!(out, "<div data-relationship>{}</div>", esc(&title));
            }
        }
        "block" => {
            let block_type = attr(node, "blockType").and_then(Value::as_str);
            let _ = write!(out, "<div data-block=\"{}\"", esc(block_type.unwrap_or("")));
            data_fields(node, out);
            out.push_str("></div>");
        }
        "upload" => upload_html(node, ctx, out),
        // Validation lets nothing else in; anything else is left out rather than guessed at.
        _ => {}
    }
}

/// A node's own fields as `data-*` attributes.
fn data_fields(node: &Value, out: &mut String) {
    let fields = attr(node, "fields").and_then(Value::as_object);
    for (name, value) in fields.into_iter().flatten() {
        if let (Some(name), Some(text)) = (data_name(name), field_text(value)) {
            let _ = write!(out, " {name}=\"{}\"", esc(&text));
        }
    }
}

/// An upload node: an image as `<img>` with its sizes in its own type as `srcset`, inside
/// a `<picture>` with a `<source>` per other type its sizes are made in; a TIFF, BMP or
/// icon as its widest PNG size; any other file, or one of those with no size, as a link
/// to it by its name. The node's fields are `data-*` attributes on the outermost
/// element. One the caller can't read, or whose URL fails the scheme check, is left out
/// (W1-R24).
fn upload_html(node: &Value, ctx: &RenderCtx, out: &mut String) {
    let Some(file) = super::upload_of(node, ctx).filter(|f| safe_href(&f.url)) else {
        return;
    };
    // An image a browser can't show is its widest size, made as PNG; with none, a link.
    let src = match super::shown(&file.mime_type) {
        true => Some(&file.url),
        false => file
            .srcset
            .last()
            .map(|(url, _)| url)
            .filter(|u| safe_href(u)),
    };
    let Some(src) = src.filter(|_| file.mime_type.starts_with("image/")) else {
        let _ = write!(out, "<a href=\"{}\"", esc(&file.url));
        data_fields(node, out);
        let _ = write!(out, ">{}</a>", esc(&file.filename));
        return;
    };
    // A comma or space would split a candidate in two.
    let srcset = |set: &[(String, u32)]| {
        let set: Vec<String> = set
            .iter()
            .filter(|(url, _)| safe_href(url) && !url.contains(','))
            .map(|(url, w)| format!("{url} {w}w"))
            .collect();
        let sizes = file
            .width
            .map(|w| format!(" sizes=\"(max-width: {w}px) 100vw, {w}px\""))
            .unwrap_or_default();
        (!set.is_empty()).then(|| format!(" srcset=\"{}\"{sizes}", esc(&set.join(", "))))
    };
    let sources: Vec<(&String, String)> = file
        .sources
        .iter()
        .filter_map(|(t, set)| Some((t, srcset(set)?)))
        .collect();
    let picture = !sources.is_empty();
    if picture {
        out.push_str("<picture");
        data_fields(node, out);
        out.push('>');
        for (t, set) in sources {
            let _ = write!(out, "<source type=\"{}\"{set}>", esc(t));
        }
    }
    let _ = write!(out, "<img src=\"{}\"", esc(src));
    for (name, n) in [("width", file.width), ("height", file.height)] {
        if let Some(n) = n {
            let _ = write!(out, " {name}=\"{n}\"");
        }
    }
    // Always there: with no alt text, `alt=""` is better than a screen reader's file name.
    let _ = write!(out, " alt=\"{}\"", esc(file.alt.as_deref().unwrap_or("")));
    out.push_str(&srcset(&file.srcset).unwrap_or_default());
    if picture {
        out.push_str("></picture>");
    } else {
        data_fields(node, out);
        out.push('>');
    }
}

/// A text node inside its marks, the first mark outermost.
fn text_html(node: &Value, ctx: &RenderCtx, out: &mut String) {
    let marks = node.get("marks").and_then(Value::as_array);
    let mut close = Vec::new();
    for mark in marks.into_iter().flatten() {
        let tag = match mark.get("type").and_then(Value::as_str) {
            Some("bold") => "strong",
            Some("italic") => "em",
            Some("underline") => "u",
            Some("strike") => "s",
            Some("subscript") => "sub",
            Some("superscript") => "sup",
            Some("code") => "code",
            Some("link") => {
                let Some(href) = link_href(mark, ctx) else {
                    continue;
                };
                let _ = write!(out, "<a href=\"{}\"", esc(&href));
                if mark.pointer("/attrs/newTab") == Some(&Value::Bool(true)) {
                    out.push_str(" target=\"_blank\" rel=\"noopener noreferrer\"");
                }
                out.push('>');
                close.push("a");
                continue;
            }
            _ => continue,
        };
        let _ = write!(out, "<{tag}>");
        close.push(tag);
    }
    out.push_str(&esc(node.get("text").and_then(Value::as_str).unwrap_or("")));
    for tag in close.into_iter().rev() {
        let _ = write!(out, "</{tag}>");
    }
}

/// Where a link mark goes, if it may go anywhere: its `href`, or its document's URL, and
/// either one only if it passes the scheme check (W1-R21).
fn link_href(mark: &Value, ctx: &RenderCtx) -> Option<String> {
    let attrs = mark.get("attrs")?;
    let href = match (attrs.get("href"), attrs.get("doc")) {
        (Some(Value::String(href)), _) => href.clone(),
        (_, Some(doc)) => {
            let to = doc.get("relationTo")?.as_str()?;
            (ctx.link_url)(to, doc.get("value")?)?
        }
        _ => return None,
    };
    safe_href(&href).then_some(href)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{A1, M1, M2, P1, P2, doc, full, linked, media_file, para, text};
    use super::*;
    use serde_json::json;

    /// Post `P1` lives at `/blog/hello`; post `P2`'s URL is hostile. Author `A1` is
    /// "Ann <b>". Media `M1` is an image and `M2` a PDF (`media_file`). Nothing else is
    /// readable.
    fn ctx_for(test: impl FnOnce(&RenderCtx)) {
        let link_url = |to: &str, v: &Value| match (to, v.as_str()?) {
            ("posts", P1) => Some("/blog/hello".to_owned()),
            ("posts", P2) => Some("JavaScript:alert(1)".to_owned()),
            _ => None,
        };
        let title = |to: &str, v: &Value| {
            (to == "authors" && v.as_str()? == A1).then(|| "Ann <b>".to_owned())
        };
        let slug = |_: &str, _: &Value| None;
        test(&RenderCtx {
            link_url: &link_url,
            title: &title,
            slug: &slug,
            upload: &media_file,
        })
    }

    const TAGS: &[&str] = &[
        "p",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "ul",
        "ol",
        "li",
        "blockquote",
        "hr",
        "br",
        "pre",
        "code",
        "table",
        "tr",
        "td",
        "th",
        "div",
        "strong",
        "em",
        "u",
        "s",
        "sub",
        "sup",
        "a",
        "img",
        "picture",
        "source",
    ];

    /// Fails unless `html` is inert: no `<script` or `javascript:` anywhere; only the tags
    /// the renderer writes; each attribute a plain name (never `on…`), bare or with a
    /// double-quoted value holding no `<`; and no raw `<` or `>` in text.
    fn assert_inert(html: &str) {
        let lower = html.to_ascii_lowercase();
        assert!(!lower.contains("<script"), "{html}");
        assert!(!lower.contains("javascript:"), "{html}");
        let mut rest = html;
        while let Some(open) = rest.find('<') {
            assert!(!rest[..open].contains('>'), "a raw > in text: {html}");
            let close = open + rest[open..].find('>').expect("an unclosed tag");
            let tag = &rest[open + 1..close];
            let (name, mut attrs) = tag.split_once(' ').unwrap_or((tag, ""));
            let name = name.strip_prefix('/').unwrap_or(name);
            assert!(TAGS.contains(&name), "tag `{name}` in {html}");
            while !attrs.is_empty() {
                let end = attrs.find(['=', ' ']).unwrap_or(attrs.len());
                let key = &attrs[..end];
                assert!(
                    !key.is_empty()
                        && key
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                        && !key.starts_with("on"),
                    "attribute `{key}` in {html}"
                );
                attrs = &attrs[end..];
                if let Some(value) = attrs.strip_prefix("=\"") {
                    let quote = value.find('"').expect("an unclosed attribute");
                    assert!(
                        !value[..quote].contains('<'),
                        "a raw < in an attribute: {html}"
                    );
                    attrs = &value[quote + 1..];
                }
                attrs = attrs.strip_prefix(' ').unwrap_or(attrs);
            }
            rest = &rest[close + 1..];
        }
        assert!(!rest.contains('>'), "a raw > in text: {html}");
    }

    #[test]
    fn html_len_is_what_esc_writes() {
        for s in [
            "",
            "plain",
            "&<>\"'",
            "é \"quoted\" & <b>",
            &"\"".repeat(1000),
        ] {
            assert_eq!(html_len(s), esc(s).len(), "{s}");
        }
    }

    #[test]
    fn html_output_is_inert() {
        let evil = "\"><img src=x onerror=alert(1)><script>alert(1)</script>";
        let corpus = [
            doc(json!([para(json!([text(evil)]))])),
            doc(json!([{"type": "heading", "attrs": {"level": 1}, "content": [text(evil)]}])),
            // A language that would break out of the class attribute, as stored before a
            // rule, and code that tries to close its element.
            doc(
                json!([{"type": "codeBlock", "attrs": {"language": "x\" onmouseover=\"alert(1)"},
                "content": [text("</code></pre><script>alert(1)</script>")]}]),
            ),
            doc(json!([para(json!([
                linked(json!({"href": "JaVaScRiPt:alert(1)"})),
                linked(json!({"href": "java\tscript:alert(1)"})),
                linked(json!({"href": " javascript:alert(1)"})),
                linked(json!({"href": "&#106;avascript:alert(1)"})),
                linked(json!({"href": "javascript&colon;alert(1)"})),
                linked(json!({"href": "//evil.example"})),
                linked(json!({"href": "data:text/html,<script>alert(1)</script>"})),
                linked(json!({"href": "vbscript:msgbox(1)"})),
                linked(json!({"href": "https://ok.example/?q=\"><script>alert(1)</script>"})),
                linked(json!({"href": ["javascript:alert(1)"]})),
                linked(json!({"doc": {"relationTo": "posts", "value": P2}, "newTab": true})),
                {"type": "text", "text": evil, "marks": [{"type": "link", "attrs": {"href": "/a", "onclick": "x"}}]}
            ]))])),
            doc(json!([{"type": "relationship", "attrs": {"relationTo": "authors", "value": A1}}])),
            doc(
                json!([{"type": "block", "attrs": {"blockType": "x\" onclick=\"alert(1)", "fields": {
                    "label": evil, "onclick": "alert(1)", "count": 3, "on": true,
                    "nested": {"html": "<script>alert(1)</script>"}, "bad name\" onclick": "y"
                }}}]),
            ),
            doc(
                json!([{"type": "orderedList", "attrs": {"start": "1\" onclick=\"x"},
                "content": [{"type": "listItem", "content": [para(json!([text(evil)]))]}]}]),
            ),
            doc(json!([{"type": "script", "content": [text("alert(1)")]}])),
            full(),
        ];
        ctx_for(|ctx| {
            for d in &corpus {
                assert_inert(&to_html(d, ctx));
            }
            // Refused hrefs leave the text alone, without a link.
            let links = to_html(&corpus[3], ctx);
            assert_eq!(links.matches("<a ").count(), 2, "{links}");
            assert!(links.contains("<a href=\"https://ok.example/?q=&quot;&gt;&lt;script&gt;alert(1)&lt;/script&gt;\">x</a>"), "{links}");
            assert!(links.contains("<a href=\"/a\">&quot;&gt;"), "{links}");
            // The checker itself catches what it's there to catch.
            for bad in [
                "<p onclick=\"x\">a</p>",
                "<p>a<b</p>",
                "<a href=\"javascript:x\">a</a>",
                "<img src=x>",
                "<div data-x=\"<\"></div>",
                "<p>a>b</p>",
            ] {
                assert!(
                    std::panic::catch_unwind(|| assert_inert(bad)).is_err(),
                    "{bad}"
                );
            }
        });
    }

    #[test]
    fn upload_nodes_show_what_a_browser_can() {
        // A TIFF shows as its widest PNG size, with the PNG sizes as its srcset; with no
        // size it's a link to the file, never an image a browser can't show.
        let tiff = |sizes: Vec<(String, u32)>| {
            move |_: &str, _: &Value| {
                Some(super::super::UploadView {
                    url: "/api/media/file/a.tif".into(),
                    width: Some(800),
                    height: Some(600),
                    alt: None,
                    mime_type: "image/tiff".into(),
                    filename: "a.tif".into(),
                    srcset: sizes.clone(),
                    sources: Vec::new(),
                })
            }
        };
        let none = |_: &str, _: &Value| None;
        let html = |upload: &dyn Fn(&str, &Value) -> Option<super::super::UploadView>| {
            let node = json!({"type": "upload", "attrs": {"relationTo": "media", "value": M1,
                "fields": {"caption": "c"}}});
            to_html(
                &doc(json!([node])),
                &RenderCtx {
                    link_url: &none,
                    title: &none,
                    slug: &none,
                    upload,
                },
            )
        };
        let sized = tiff(vec![
            ("/api/media/file/a-100.png".into(), 100),
            ("/api/media/file/a-400.png".into(), 400),
        ]);
        assert_eq!(
            html(&sized),
            concat!(
                "<img src=\"/api/media/file/a-400.png\" width=\"800\" height=\"600\" alt=\"\" ",
                "srcset=\"/api/media/file/a-100.png 100w, /api/media/file/a-400.png 400w\" ",
                "sizes=\"(max-width: 800px) 100vw, 800px\" data-caption=\"c\">"
            )
        );
        assert_eq!(
            html(&tiff(Vec::new())),
            "<a href=\"/api/media/file/a.tif\" data-caption=\"c\">a.tif</a>"
        );
        // One whose only size fails the scheme check is a link too.
        assert_eq!(
            html(&tiff(vec![("javascript:alert(1)".into(), 4)])),
            "<a href=\"/api/media/file/a.tif\" data-caption=\"c\">a.tif</a>"
        );
    }

    #[test]
    fn upload_node_fields_are_data_attributes() {
        ctx_for(|ctx| {
            // The node's own fields are `data-*` attributes, as a block node's are, on the
            // outermost element.
            let with = |id: &str| {
                json!({"type": "upload", "attrs": {"relationTo": "media", "value": id,
                    "fields": {"caption": "A \"b\" <c>", "credit": A1, "count": 3,
                        "none": null, "bad name\" onclick": "y"}}})
            };
            let html = to_html(&doc(json!([with(M1), with(M2)])), ctx);
            assert_inert(&html);
            let data = concat!(
                " data-caption=\"A &quot;b&quot; &lt;c&gt;\" data-count=\"3\"",
                " data-credit=\"0199d5c4-0000-7000-8000-0000000000b1\""
            );
            assert!(
                html.starts_with(&format!("<picture{data}><source ")),
                "{html}"
            );
            assert_eq!(html.matches("data-caption").count(), 2, "{html}");
            assert!(
                html.ends_with(&format!(
                    "<a href=\"/api/media/file/terms.pdf\"{data}>terms.pdf</a>"
                )),
                "{html}"
            );
        });
    }

    #[test]
    fn upload_node_renders() {
        let node =
            |id: &str| json!({"type": "upload", "attrs": {"relationTo": "media", "value": id}});
        let u = "https://cms.example/api/media/file";
        ctx_for(|ctx| {
            // An image with its sizes; a PDF as a link; a file the caller can't read, and one
            // named by a collection it isn't in, not at all (W1-R24).
            let d = doc(json!([
                node(M1),
                node(M2),
                node(P1),
                {"type": "upload", "attrs": {"relationTo": "posts", "value": M1}}
            ]));
            assert_eq!(
                to_html(&d, ctx),
                format!(
                    concat!(
                        // One source per other type, the best first; the original's type
                        // in the image itself. No srcset repeats a width.
                        "<picture>",
                        "<source type=\"image/avif\" ",
                        "srcset=\"{u}/a-400x300.avif 400w\" ",
                        "sizes=\"(max-width: 800px) 100vw, 800px\">",
                        "<source type=\"image/webp\" ",
                        "srcset=\"{u}/a-40x30.webp 40w, {u}/a-400x300.webp 400w\" ",
                        "sizes=\"(max-width: 800px) 100vw, 800px\">",
                        "<img src=\"{u}/a.png\" width=\"800\" height=\"600\" alt=\"Cover\" ",
                        "srcset=\"{u}/a-400x300.png 400w, {u}/a.png 800w\" ",
                        "sizes=\"(max-width: 800px) 100vw, 800px\">",
                        "</picture>",
                        "<a href=\"/api/media/file/terms.pdf\">terms.pdf</a>"
                    ),
                    u = u
                )
            );
            let none = |_: &str, _: &Value| None;
            let text = |d: &Value| {
                crate::richtext::to_text(
                    d,
                    &RenderCtx {
                        link_url: &none,
                        title: &none,
                        slug: &none,
                        upload: &media_file,
                    },
                )
            };
            assert_eq!(text(&doc(json!([node(M1)]))), "Cover");
            assert_eq!(text(&doc(json!([node(M2), node(P1)]))), "terms.pdf");
        });
        // What the file says is escaped, and a URL that fails the scheme check isn't shown.
        let evil = "\"><script>alert(1)</script>";
        let file = |to: &str, _: &Value| {
            Some(super::super::UploadView {
                url: format!("/a.png?{evil}"),
                width: None,
                height: None,
                alt: Some(evil.into()),
                mime_type: if to == "media" {
                    "image/png"
                } else {
                    "text/html"
                }
                .into(),
                filename: evil.into(),
                srcset: vec![
                    ("javascript:alert(1)".into(), 1),
                    ("/a,b.png".into(), 2),
                    (format!("/c.png?{evil}"), 3),
                ],
                sources: vec![
                    (evil.into(), vec![("/d.webp".into(), 4)]),
                    ("image/avif".into(), vec![("javascript:alert(1)".into(), 5)]),
                ],
            })
        };
        let bad = |_: &str, _: &Value| {
            Some(super::super::UploadView {
                url: "JavaScript:alert(1)".into(),
                width: None,
                height: None,
                alt: None,
                mime_type: "image/png".into(),
                filename: "x".into(),
                srcset: Vec::new(),
                sources: Vec::new(),
            })
        };
        let none = |_: &str, _: &Value| None;
        let d = doc(
            json!([node(M1), {"type": "upload", "attrs": {"relationTo": "pages", "value": M1}}]),
        );
        let html = to_html(
            &d,
            &RenderCtx {
                link_url: &none,
                title: &none,
                slug: &none,
                upload: &file,
            },
        );
        assert_inert(&html);
        assert_eq!(
            html,
            concat!(
                // A source with no candidate left isn't written.
                "<picture><source type=\"&quot;&gt;&lt;script&gt;alert(1)&lt;/script&gt;\" ",
                "srcset=\"/d.webp 4w\">",
                "<img src=\"/a.png?&quot;&gt;&lt;script&gt;alert(1)&lt;/script&gt;\" ",
                "alt=\"&quot;&gt;&lt;script&gt;alert(1)&lt;/script&gt;\" ",
                "srcset=\"/c.png?&quot;&gt;&lt;script&gt;alert(1)&lt;/script&gt; 3w\"></picture>",
                "<a href=\"/a.png?&quot;&gt;&lt;script&gt;alert(1)&lt;/script&gt;\">",
                "&quot;&gt;&lt;script&gt;alert(1)&lt;/script&gt;</a>"
            )
        );
        let html = to_html(
            &doc(json!([node(M1)])),
            &RenderCtx {
                link_url: &none,
                title: &none,
                slug: &none,
                upload: &bad,
            },
        );
        assert_eq!(html, "");
    }

    #[test]
    fn html_renders_every_node() {
        ctx_for(|ctx| {
            assert_eq!(
                to_html(&full(), ctx),
                concat!(
                    "<h2 id=\"h-title\">Title</h2>",
                    "<p><strong>b</strong><em><u><s>i</s></u></em><sub>s</sub><sup><code>S</code></sup><br>",
                    "<a href=\"https://example.com/a?b=c#d\">x</a>",
                    "<a href=\"http://example.com\">x</a>",
                    "<a href=\"mailto:ann@example.com\">x</a>",
                    "<a href=\"tel:+441234567890\">x</a>",
                    "<a href=\"/about\">x</a>",
                    "<a href=\"#top\">x</a>",
                    "<a href=\"/blog/hello\">x</a>",
                    "<a href=\"/new\" target=\"_blank\" rel=\"noopener noreferrer\">x</a>",
                    "<a href=\"/blog/hello\">x</a>",
                    "<a href=\"/same\">x</a></p>",
                    "<p></p>",
                    "<ul><li><p>one</p><ol start=\"3\"><li><p>three</p></li></ol></li></ul>",
                    "<ol><li><p></p></li></ol>",
                    "<ul data-task-list><li data-checked=\"true\"><p>done</p></li>",
                    "<li data-checked=\"false\"><p>to do</p></li></ul>",
                    "<blockquote><p>quoted</p></blockquote>",
                    "<hr>",
                    "<pre><code class=\"language-c++\">int main() {}</code></pre>",
                    "<pre><code></code></pre>",
                    "<table><tr><th colspan=\"2\"><p>c</p></th></tr>",
                    "<tr><td><p>c</p></td><td rowspan=\"2\"><p>c</p></td></tr>",
                    "<tr><td><p>c</p></td></tr></table>",
                    "<div data-relationship>Ann &lt;b&gt;</div>",
                    "<div data-block=\"cta\" data-author=\"0199d5c4-0000-7000-8000-0000000000b2\" ",
                    "data-label=\"Go\" data-meta=\"{&quot;editor&quot;:&quot;0199d5c4-0000-7000-8000-0000000000b1&quot;}\"></div>",
                    "<div data-block=\"cta\" data-label=\"New\"></div>",
                )
            );
            // Unique heading anchors; a camelCase field is a dashed data attribute.
            let d = doc(json!([
                {"type": "heading", "attrs": {"level": 1}, "content": [text("Intro")]},
                {"type": "heading", "attrs": {"level": 7}, "content": [text("Intro")]},
                {"type": "block", "attrs": {"blockType": "cta", "fields": {"ctaLabel": "Go", "gone": null}}},
                // A language stored before the rule can't pick extra classes.
                {"type": "codeBlock", "attrs": {"language": "x y"}, "content": [text("a")]}
            ]));
            assert_eq!(
                to_html(&d, ctx),
                concat!(
                    "<h1 id=\"h-intro\">Intro</h1><h6 id=\"h-intro-2\">Intro</h6>",
                    "<div data-block=\"cta\" data-cta-label=\"Go\"></div>",
                    "<pre><code>a</code></pre>"
                )
            );
        });
    }
}
