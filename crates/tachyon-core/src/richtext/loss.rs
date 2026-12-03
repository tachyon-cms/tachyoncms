//! Whether writing rich text as Markdown and reading it back would lose part of it, and
//! if so what and where (D10, M13).

use serde_json::{Map, Value};

use super::markdown_in::each_node_at;
use super::{RenderCtx, from_markdown, markdown_normal, slug_refs_mut, to_markdown, upload_of};
use crate::schema::FieldKind;

/// Whether `doc`, rich text of the field `kind`, would lose anything written as Markdown
/// with `ctx` and read back: `None` if not. Each slug reference read back is named by
/// `id_of(collection, slug)`, and both sides are compared in `markdown_normal` form.
/// Otherwise what's lost and where, as `a superscript at content.3`: `a superscript`,
/// `a subscript`, `a cell span`, `a link's newTab`, `a link to a document with no slug`,
/// `an upload you can't read` or `a difference`, at the first node that differs. An upload
/// you can't read is found in `doc` itself, at its own path: among other blocks in a cell
/// both normal forms leave it out. Markdown that doesn't read back says so, with its first
/// error.
pub fn markdown_round_trip_loss(
    doc: &Value,
    kind: &FieldKind,
    ctx: &RenderCtx,
    id_of: &dyn Fn(&str, &str) -> Option<String>,
) -> Option<String> {
    let mut unreadable = None;
    each_node_at(&mut doc.clone(), kind, "", &mut |path, node| {
        if unreadable.is_none()
            && node.get("type").and_then(Value::as_str) == Some("upload")
            && upload_of(&Value::Object(node.clone()), ctx).is_none()
        {
            unreadable = Some(path.to_owned());
        }
    });
    if let Some(path) = unreadable {
        return Some(format!("an upload you can't read at {}", shown(&path)));
    }
    let mut back = match from_markdown(&to_markdown(doc, kind, ctx), kind) {
        Ok(back) => back,
        Err(errors) => {
            let first = errors.first().map_or_else(String::new, |e| match &*e.path {
                "" => e.message.clone(),
                at => format!("{at}: {}", e.message),
            });
            return Some(format!("Markdown that doesn't read back: {first}"));
        }
    };
    slug_refs_mut(&mut back, kind, &mut |_, link| {
        link.remove("line");
        let to = link.get("relationTo").and_then(Value::as_str).unwrap_or("");
        let slug = link.get("slug").and_then(Value::as_str).unwrap_or("");
        let id = id_of(to, slug).map_or(Value::Null, Value::String);
        link.remove("slug");
        link.insert("value".into(), id);
    });
    let (want, got) = (markdown_normal(doc, ctx), markdown_normal(&back, ctx));
    if want == got {
        return None;
    }
    let (mut at, _) = first_difference(&want, &got);
    // The node it's in: the deepest `content.<n>` on the way.
    let node = (1..at.len())
        .rev()
        .find(|&i| at[i - 1] == "content" && at[i].parse::<usize>().is_ok())
        .map_or(0, |i| i + 1);
    at.truncate(node);
    // Texts merge with their neighbours on the way back, so any text's loss in the same
    // paragraph may be what differs.
    let text = [&want, &got]
        .iter()
        .any(|v| node_at(v, &at).is_some_and(|n| n["type"] == "text"));
    let scope = at[..at.len() - if text { 2 } else { 0 }].join(".");
    let what = named(&want, kind, ctx)
        .into_iter()
        .find(|(path, _)| {
            scope.is_empty() || *path == scope || path.starts_with(&format!("{scope}."))
        })
        .map_or("a difference", |(_, what)| what);
    Some(format!("{what} at {}", shown(&at.join("."))))
}

/// A path as the reason shows it: the root is the document.
fn shown(path: &str) -> &str {
    match path {
        "" => "the document",
        path => path,
    }
}

/// The value at `path` in `v`, if there's one.
fn node_at<'v>(v: &'v Value, path: &[String]) -> Option<&'v Value> {
    path.iter().try_fold(v, |v, key| match v {
        Value::Object(o) => o.get(key),
        Value::Array(a) => a.get(key.parse::<usize>().ok()?),
        _ => None,
    })
}

/// Each node of `doc` holding what Markdown can't say, with its path and what that is,
/// in document order.
fn named(doc: &Value, kind: &FieldKind, ctx: &RenderCtx) -> Vec<(String, &'static str)> {
    let no_slug = |link: &Map<String, Value>| {
        let to = link.get("relationTo").and_then(Value::as_str);
        to.zip(link.get("value"))
            .is_none_or(|(to, v)| (ctx.slug)(to, v).is_none())
    };
    let mut found = Vec::new();
    each_node_at(&mut doc.clone(), kind, "", &mut |path, node| {
        let mut name = |what| found.push((path.to_owned(), what));
        for mark in node
            .get("marks")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            match mark["type"].as_str() {
                Some("superscript") => name("a superscript"),
                Some("subscript") => name("a subscript"),
                Some("link") if mark.pointer("/attrs/newTab") == Some(&Value::Bool(true)) => {
                    name("a link's newTab")
                }
                _ => {}
            }
            if let Some(Value::Object(link)) = mark.pointer("/attrs/doc")
                && no_slug(link)
            {
                name("a link to a document with no slug");
            }
        }
        let span = |k: &str| {
            node.get("attrs")
                .and_then(|a| a.get(k))
                .and_then(Value::as_u64)
        };
        match node.get("type").and_then(Value::as_str) {
            Some("tableCell" | "tableHeader")
                if [span("colspan"), span("rowspan")]
                    .iter()
                    .any(|n| n.is_some_and(|n| n > 1)) =>
            {
                name("a cell span")
            }
            Some("relationship")
                if node
                    .get("attrs")
                    .and_then(Value::as_object)
                    .is_none_or(no_slug) =>
            {
                name("a link to a document with no slug")
            }
            _ => {}
        }
    });
    found
}

/// Where `want` and `got` first differ, as the keys and indexes down to it, and how. Of
/// lists that agree as far as the shorter goes, it's the first item only one has.
pub(super) fn first_difference(want: &Value, got: &Value) -> (Vec<String>, String) {
    fn at(path: &[String], key: impl ToString) -> Vec<String> {
        let mut path = path.to_vec();
        path.push(key.to_string());
        path
    }
    fn walk(want: &Value, got: &Value, path: Vec<String>) -> (Vec<String>, String) {
        match (want, got) {
            (Value::Object(w), Value::Object(g)) => {
                match w.keys().chain(g.keys()).find(|k| w.get(*k) != g.get(*k)) {
                    Some(k) => match (w.get(k), g.get(k)) {
                        (Some(w), Some(g)) => walk(w, g, at(&path, k)),
                        (w, g) => (at(&path, k), format!("want {w:?}, got {g:?}")),
                    },
                    None => (path, "no difference".into()),
                }
            }
            (Value::Array(w), Value::Array(g)) => match w.iter().zip(g).position(|(w, g)| w != g) {
                Some(i) => walk(&w[i], &g[i], at(&path, i)),
                None => {
                    let how = format!("want {} items, got {}", w.len(), g.len());
                    (at(&path, w.len().min(g.len())), how)
                }
            },
            _ => (path, format!("want {want}, got {got}")),
        }
    }
    walk(want, got, Vec::new())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::markdown_round_trip_loss;
    use crate::richtext::markdown_fuzz::{CTX, DOCS, FILES, field, id_of};

    fn loss(content: Value) -> Option<String> {
        let doc = json!({"type": "doc", "content": content});
        markdown_round_trip_loss(&doc, &field().kind, &CTX, &id_of)
    }

    fn marked(text: &str, marks: Value) -> Value {
        json!({"type": "text", "text": text, "marks": marks})
    }

    fn para(content: Value) -> Value {
        json!({"type": "paragraph", "content": content})
    }

    fn link(attrs: Value) -> Value {
        json!([{"type": "link", "attrs": attrs}])
    }

    fn upload(file: &str) -> Value {
        json!({"type": "upload", "attrs": {"relationTo": "media", "value": file}})
    }

    #[test]
    fn plain_text_is_lossless() {
        let doc_link = link(json!({"doc": {"relationTo": "posts", "value": DOCS[0].1}}));
        assert_eq!(
            loss(json!([
                para(json!([{"type": "text", "text": "a *b* "}, marked("c", doc_link)])),
                upload(FILES[0]),
            ])),
            None
        );
    }

    /// Attributes stored as sent that say only what Markdown reads back anyway.
    #[test]
    fn defaults_are_lossless() {
        let text = |t: &str| para(json!([{"type": "text", "text": t}]));
        let cell =
            |attrs: Value| json!({"type": "tableCell", "attrs": attrs, "content": [text("c")]});
        let table = |attrs: Value| {
            json!([{"type": "table", "content": [
                {"type": "tableRow", "content": [{"type": "tableHeader", "content": [text("h")]}]},
                {"type": "tableRow", "content": [cell(attrs)]}
            ]}])
        };
        let task = |attrs: Value| {
            let mut item = json!({"type": "taskItem", "content": [text("t")]});
            if !attrs.is_null() {
                item["attrs"] = attrs;
            }
            json!([{"type": "taskList", "content": [item]}])
        };
        for content in [
            table(json!({"colspan": 1})),
            table(json!({"rowspan": 1})),
            table(json!({"colwidth": null})),
            table(json!({"colspan": 1, "rowspan": 1, "colwidth": null})),
            table(json!({})),
            json!([para(json!([marked(
                "a",
                link(json!({"href": "/a", "newTab": false}))
            )]))]),
            json!([para(json!([marked(
                "a",
                link(json!({"href": "/a", "newTab": null}))
            )]))]),
            json!([{"type": "codeBlock", "attrs": {"language": null}, "content": [{"type": "text", "text": "x"}]}]),
            task(Value::Null),
            task(json!({})),
            task(json!({"checked": false})),
            task(json!({"checked": true})),
        ] {
            assert_eq!(loss(content.clone()), None, "{content}");
        }
    }

    /// A column width is the editor's own, and Markdown has none.
    #[test]
    fn a_column_width_is_a_difference() {
        let cell = |t: &str, attrs: Value| json!({"type": t, "attrs": attrs, "content": [para(json!([{"type": "text", "text": "c"}]))]});
        let table = json!({"type": "table", "content": [{"type": "tableRow", "content": [
            cell("tableHeader", json!({"colwidth": [120]}))
        ]}]});
        assert_eq!(
            loss(json!([table])),
            Some("a difference at content.0.content.0.content.0".into())
        );
    }

    #[test]
    fn a_superscript_is_named() {
        let p = para(json!([{"type": "text", "text": "x"}]));
        assert_eq!(
            loss(json!([
                p,
                para(json!([marked("2", json!([{"type": "superscript"}]))]))
            ])),
            Some("a superscript at content.1.content.0".into())
        );
    }

    /// A marked text merges with its neighbour on the way back: the mark is still named,
    /// at the first text that differs.
    #[test]
    fn a_subscript_beside_text_is_named() {
        assert_eq!(
            loss(json!([para(json!([
                {"type": "text", "text": "H"},
                marked("2", json!([{"type": "subscript"}])),
                {"type": "text", "text": "O"}
            ]))])),
            Some("a subscript at content.0.content.0".into())
        );
    }

    #[test]
    fn a_cell_span_is_named() {
        let cell = |t: &str, attrs: Value| json!({"type": t, "attrs": attrs, "content": [para(json!([{"type": "text", "text": "c"}]))]});
        let table = json!({"type": "table", "content": [
            {"type": "tableRow", "content": [cell("tableHeader", json!({"colspan": 2}))]},
            {"type": "tableRow", "content": [cell("tableCell", json!({})), cell("tableCell", json!({}))]}
        ]});
        assert_eq!(
            loss(json!([table])),
            Some("a cell span at content.0.content.0.content.0".into())
        );
    }

    #[test]
    fn a_new_tab_is_named() {
        let l = link(json!({"href": "/a", "newTab": true}));
        assert_eq!(
            loss(json!([para(json!([marked("a", l)]))])),
            Some("a link's newTab at content.0.content.0".into())
        );
    }

    #[test]
    fn a_link_to_a_document_with_no_slug_is_named() {
        let l = link(
            json!({"doc": {"relationTo": "posts", "value": "0199d5c4-0000-7000-8000-00000000ffff"}}),
        );
        assert_eq!(
            loss(json!([para(json!([marked("a", l)]))])),
            Some("a link to a document with no slug at content.0.content.0".into())
        );
    }

    /// A slug that reads back as no document is a difference, though the link was written.
    #[test]
    fn a_slug_that_names_no_document_is_a_difference() {
        let l = link(json!({"doc": {"relationTo": "posts", "value": DOCS[0].1}}));
        let doc = json!({"type": "doc", "content": [para(json!([marked("a", l)]))]});
        assert_eq!(
            markdown_round_trip_loss(&doc, &field().kind, &CTX, &|_, _| None),
            Some("a difference at content.0.content.0".into())
        );
    }

    #[test]
    fn an_upload_you_cant_read_is_named() {
        assert_eq!(
            loss(json!([
                para(json!([{"type": "text", "text": "a"}])),
                upload(FILES[1])
            ])),
            Some("an upload you can't read at content.1".into())
        );
    }

    /// Among other blocks in a cell, the normal form drops an unreadable upload as the
    /// writer does, so both sides agree; the source still names it.
    #[test]
    fn an_upload_you_cant_read_among_blocks_in_a_cell_is_named() {
        let cell = |t: &str, content: Value| json!({"type": t, "content": content});
        let table = json!({"type": "table", "content": [{"type": "tableRow", "content": [
            cell("tableHeader", json!([para(json!([{"type": "text", "text": "a"}])), upload(FILES[1])]))
        ]}]});
        assert_eq!(
            loss(json!([table])),
            Some("an upload you can't read at content.0.content.0.content.0.content.1".into())
        );
    }

    #[test]
    fn markdown_that_doesnt_read_back_says_why() {
        let block = json!({"type": "block", "attrs": {"blockType": "nope", "fields": {}}});
        let got = loss(json!([block])).unwrap();
        assert!(
            got.starts_with("Markdown that doesn't read back: "),
            "{got}"
        );
    }
}
