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
/// `an upload you can't read` or `a difference`, at the first node that differs; for a
/// text, which merges with its neighbours on the way back, at the text carrying it. An upload
/// you can't read is found in `doc` itself, at its own path: among other blocks in a cell
/// both normal forms leave it out. Markdown that doesn't read back says so, with its first
/// error. What's found in `doc` comes first, whatever follows it: the first upload you
/// can't read, then the first reshaped cell, and only then the first node that differs.
///
/// A table cell the writer reshapes is found in `doc` too, as `a difference` at the cell,
/// since the normal form reshapes it the same way: a cell holding anything but paragraphs,
/// bar a lone upload with no fields; and a cell whose type isn't its row's, the first row
/// all `tableHeader` and the rest `tableCell` (W1-R37, R39). A block node's `id` is
/// ignored, as the file has none (D6). What is tolerated as lost: empty paragraphs, several
/// paragraphs in a cell becoming one joined by hard breaks, `\r\n` in code blocks, and
/// the code mark on a line break in code text (W1-R28, R39, R41).
pub fn markdown_round_trip_loss(
    doc: &Value,
    kind: &FieldKind,
    ctx: &RenderCtx,
    id_of: &dyn Fn(&str, &str) -> Option<String>,
) -> Option<String> {
    let mut src = doc.clone();
    let (mut unreadable, mut reshaped) = (None, None);
    each_node_at(&mut src, kind, "", &mut |path, node| {
        let t = node.get("type").and_then(Value::as_str).map(str::to_owned);
        let t = t.as_deref();
        if t == Some("block")
            && let Some(Value::Object(attrs)) = node.get_mut("attrs")
        {
            attrs.remove("id");
        }
        if unreadable.is_none()
            && t == Some("upload")
            && upload_of(&Value::Object(node.clone()), ctx).is_none()
        {
            unreadable = Some(path.to_owned());
        }
        if reshaped.is_none() && t == Some("table") {
            reshaped = reshaped_cell(node).map(|at| match path {
                "" => at,
                path => format!("{path}.{at}"),
            });
        }
    });
    if let Some(path) = unreadable {
        return Some(format!("an upload you can't read at {}", shown(&path)));
    }
    if let Some(path) = reshaped {
        return Some(format!("a difference at {path}"));
    }
    let doc = &src;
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
    let found = named(&want, kind, ctx).into_iter().find(|(path, _)| {
        scope.is_empty() || *path == scope || path.starts_with(&format!("{scope}."))
    });
    // A text's loss is named where its mark is, not at the first text that differs.
    let (what, at) = match found {
        Some((path, what)) if text => (what, path),
        Some((_, what)) => (what, at.join(".")),
        None => ("a difference", at.join(".")),
    };
    Some(format!("{what} at {}", shown(&at)))
}

/// The first cell of `table` the writer reshapes, as its path from the table: one holding
/// anything but paragraphs, bar a lone upload with no fields, or not of its row's type.
fn reshaped_cell(table: &Map<String, Value>) -> Option<String> {
    let rows = table.get("content").and_then(Value::as_array)?;
    for (i, row) in rows.iter().enumerate() {
        let cells = row.get("content").and_then(Value::as_array);
        for (j, cell) in cells.into_iter().flatten().enumerate() {
            let content = cell.get("content").and_then(Value::as_array);
            let content = content.map_or(&[][..], Vec::as_slice);
            let bare = |n: &Value| {
                n.pointer("/attrs/fields")
                    .is_none_or(|f| f.is_null() || f.as_object().is_some_and(Map::is_empty))
            };
            let kept = match content {
                [only] if only["type"] == "upload" => bare(only),
                blocks => blocks.iter().all(|b| b["type"] == "paragraph"),
            };
            let own = if i == 0 { "tableHeader" } else { "tableCell" };
            if !kept || cell["type"] != own {
                return Some(format!("content.{i}.content.{j}"));
            }
        }
    }
    None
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

    /// A paragraph holding `t` alone.
    fn plain(t: &str) -> Value {
        para(json!([{"type": "text", "text": t}]))
    }

    /// A cell of type `t` holding `content`, with `attrs` unless they're null.
    fn cell(t: &str, attrs: Value, content: Value) -> Value {
        let mut c = json!({"type": t, "content": content});
        if !attrs.is_null() {
            c["attrs"] = attrs;
        }
        c
    }

    /// A table of these rows of cells.
    fn table(rows: Value) -> Value {
        let rows: Vec<Value> = rows
            .as_array()
            .unwrap()
            .iter()
            .map(|cells| json!({"type": "tableRow", "content": cells}))
            .collect();
        json!({"type": "table", "content": rows})
    }

    /// A one-cell table whose header holds `content`.
    fn header_holding(content: Value) -> Value {
        json!([table(json!([[cell("tableHeader", Value::Null, content)]]))])
    }

    fn link(attrs: Value) -> Value {
        json!([{"type": "link", "attrs": attrs}])
    }

    fn upload(file: &str) -> Value {
        json!({"type": "upload", "attrs": {"relationTo": "media", "value": file}})
    }

    const CELL: Option<&str> = Some("a difference at content.0.content.0.content.0");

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
        let table = |attrs: Value| {
            json!([table(json!([
                [cell("tableHeader", Value::Null, json!([plain("h")]))],
                [cell("tableCell", attrs, json!([plain("c")]))]
            ]))])
        };
        let task = |attrs: Value| {
            let mut item = json!({"type": "taskItem", "content": [plain("t")]});
            if !attrs.is_null() {
                item["attrs"] = attrs;
            }
            json!([{"type": "taskList", "content": [item]}])
        };
        let callout = json!({"type": "block", "attrs": {"blockType": "callout", "fields": null}});
        let mut file = upload(FILES[0]);
        file["attrs"]["fields"] = Value::Null;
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
            json!([{"type": "codeBlock", "attrs": {"language": null},
                "content": [{"type": "text", "text": "x"}]}]),
            task(Value::Null),
            task(json!({})),
            task(json!({"checked": false})),
            task(json!({"checked": true})),
            json!([para(json!([marked("a", json!([]))]))]),
            json!([callout]),
            json!([file]),
        ] {
            assert_eq!(loss(content.clone()), None, "{content}");
        }
        // A document with no `content` reads back with none.
        let doc = json!({"type": "doc"});
        assert_eq!(
            markdown_round_trip_loss(&doc, &field().kind, &CTX, &id_of),
            None
        );
    }

    /// The server gives each block node an ID, which Markdown doesn't write (D6).
    #[test]
    fn a_block_id_is_lossless() {
        let id = "0199d5c4-0000-7000-8000-0000000000e1";
        let aside = json!({"type": "block", "attrs": {"id": id, "blockType": "aside",
            "fields": {"text": {"type": "doc", "content": [plain("a")]}}}});
        let callout = json!({"type": "block", "attrs": {"id": id, "blockType": "callout",
            "fields": {"body": {"type": "doc", "content": [aside]}}}});
        let video = json!({"type": "block", "attrs": {"id": id, "blockType": "video",
            "fields": {"url": "u"}}});
        assert_eq!(loss(json!([callout, video])), None);
    }

    /// A column width is the editor's own, and Markdown has none.
    #[test]
    fn a_column_width_is_a_difference() {
        let content = json!([plain("c")]);
        let t = table(json!([[cell(
            "tableHeader",
            json!({"colwidth": [120]}),
            content
        )]]));
        assert_eq!(loss(json!([t])), CELL.map(Into::into));
    }

    /// A cell is one line of Markdown, which a relationship node's directive can't sit in.
    #[test]
    fn a_relationship_in_a_cell_is_a_difference() {
        let rel = json!({"type": "relationship",
            "attrs": {"relationTo": "posts", "value": DOCS[0].1}});
        assert_eq!(loss(header_holding(json!([rel]))), CELL.map(Into::into));
    }

    /// A list in a cell reads back as its text.
    #[test]
    fn a_list_in_a_cell_is_a_difference() {
        let list = json!({"type": "bulletList",
            "content": [{"type": "listItem", "content": [plain("a")]}]});
        assert_eq!(loss(header_holding(json!([list]))), CELL.map(Into::into));
        for block in [
            json!({"type": "blockquote", "content": [plain("a")]}),
            json!({"type": "codeBlock", "content": [{"type": "text", "text": "a"}]}),
            json!({"type": "horizontalRule"}),
            json!({"type": "block", "attrs": {"blockType": "video", "fields": {"url": "u"}}}),
        ] {
            assert_eq!(
                loss(header_holding(json!([block]))),
                CELL.map(Into::into),
                "{block}"
            );
        }
    }

    /// A heading in a cell reads back as a paragraph.
    #[test]
    fn a_heading_in_a_cell_is_a_difference() {
        let heading = json!({"type": "heading", "attrs": {"level": 2},
            "content": [{"type": "text", "text": "a"}]});
        assert_eq!(loss(header_holding(json!([heading]))), CELL.map(Into::into));
    }

    /// A cell holding only a file holds its image, but not its fields.
    #[test]
    fn an_upload_with_fields_in_a_cell_is_a_difference() {
        let mut file = upload(FILES[0]);
        file["attrs"]["fields"] = json!({"caption": "c"});
        assert_eq!(loss(header_holding(json!([file]))), CELL.map(Into::into));
        let mut bare = upload(FILES[0]);
        bare["attrs"]["fields"] = json!({});
        assert_eq!(loss(header_holding(json!([bare]))), None);
    }

    /// A file among other blocks in a cell reads back as its alt text.
    #[test]
    fn a_paragraph_and_an_upload_in_a_cell_is_a_difference() {
        let content = json!([plain("a"), upload(FILES[0])]);
        assert_eq!(loss(header_holding(content)), CELL.map(Into::into));
    }

    /// A table's first row is its header, and only that row (W1-R39).
    #[test]
    fn a_header_cell_below_the_first_row_is_a_difference() {
        let c = |t: &str| cell(t, Value::Null, json!([plain("c")]));
        assert_eq!(
            loss(json!([table(json!([
                [c("tableHeader")],
                [c("tableHeader")]
            ]))])),
            Some("a difference at content.0.content.1.content.0".into())
        );
        assert_eq!(
            loss(json!([table(json!([[c("tableCell")], [c("tableCell")]]))])),
            CELL.map(Into::into)
        );
        // Several paragraphs in a cell are one line, which is tolerated.
        let two = cell("tableCell", Value::Null, json!([plain("a"), plain("b")]));
        assert_eq!(
            loss(json!([table(json!([[c("tableHeader")], [two]]))])),
            None
        );
    }

    #[test]
    fn a_superscript_is_named() {
        assert_eq!(
            loss(json!([
                plain("x"),
                para(json!([marked("2", json!([{"type": "superscript"}]))]))
            ])),
            Some("a superscript at content.1.content.0".into())
        );
    }

    /// A marked text merges with its neighbour on the way back: the mark is still named,
    /// at the text that carries it.
    #[test]
    fn a_subscript_beside_text_is_named() {
        assert_eq!(
            loss(json!([para(json!([
                {"type": "text", "text": "H"},
                marked("2", json!([{"type": "subscript"}])),
                {"type": "text", "text": "O"}
            ]))])),
            Some("a subscript at content.0.content.1".into())
        );
    }

    #[test]
    fn a_cell_span_is_named() {
        let c = |t: &str, attrs: Value| cell(t, attrs, json!([plain("c")]));
        let t = table(json!([
            [c("tableHeader", json!({"colspan": 2}))],
            [c("tableCell", json!({})), c("tableCell", json!({}))]
        ]));
        assert_eq!(
            loss(json!([t])),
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
        let no_such = "0199d5c4-0000-7000-8000-00000000ffff";
        let l = link(json!({"doc": {"relationTo": "posts", "value": no_such}}));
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
            loss(json!([plain("a"), upload(FILES[1])])),
            Some("an upload you can't read at content.1".into())
        );
    }

    /// The writer leaves an unreadable upload out of a cell; the source still names it.
    #[test]
    fn an_upload_you_cant_read_among_blocks_in_a_cell_is_named() {
        assert_eq!(
            loss(header_holding(json!([plain("a"), upload(FILES[1])]))),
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
