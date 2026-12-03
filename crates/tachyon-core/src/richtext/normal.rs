//! Markdown's normal form: rich text as a Markdown round trip gives it back, once what
//! Markdown can't say is normalised the documented way (W1-R28, R34, R37, R39, R41).

use serde_json::{Map, Value, json};

use super::{RenderCtx, to_text};

pub(super) fn br() -> Value {
    json!({"type": "hardBreak"})
}

pub(super) fn para(content: Vec<Value>) -> Value {
    json!({"type": "paragraph", "content": content})
}

/// An empty paragraph: an empty line in an editor, or a container's only block.
pub(super) fn empty() -> Value {
    json!({"type": "paragraph"})
}

/// The reader's mark order (W1-R37).
pub(super) const ORDER: [&str; 6] = ["bold", "italic", "underline", "strike", "link", "code"];

/// `v` as Markdown gives it back: a line break in code text loses the code mark (R28);
/// same-marked neighbours merge (R34); marks in one order (R37); a table cell is one
/// paragraph, code blocks end lines with `\n`, `start: 1` and empty or null `fields` go,
/// as do empty `marks`, spans of 1, a null `colwidth` or `language`, a false or null
/// `newTab` and empty `attrs`, a document's missing `content` is empty, a task item's
/// missing `checked` is false, a table's first row is its header, and empty paragraphs go
/// wherever a sibling sits beside them, a quote or item keeping one if that's all it holds
/// (R39, R41). An upload node alone in a cell loses its fields (R39); among other blocks
/// it's its text in `ctx`.
/// An upload the caller can't read (R24) is kept as a block, and alone in a cell, less
/// its fields; among other blocks in a cell it's dropped, `ctx` giving it no text. Any
/// JSON is taken, malformed nodes kept as they are; a json field's data in a block node
/// is normalised as rich text too, as nothing here tells it apart.
pub fn markdown_normal(v: &Value, ctx: &RenderCtx) -> Value {
    let Value::Object(o) = v else {
        return match v {
            Value::Array(a) => Value::Array(a.iter().map(|x| markdown_normal(x, ctx)).collect()),
            v => v.clone(),
        };
    };
    let mut o = o.clone();
    let kind = o
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let cell = matches!(kind.as_str(), "tableCell" | "tableHeader");
    let lone = match o
        .get("content")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
    {
        Some([only]) if only["type"] == "upload" => Some(only.clone()),
        _ => None,
    };
    if cell && let Some(mut only) = lone {
        if let Some(Value::Object(a)) = only.get_mut("attrs") {
            a.remove("fields");
        }
        o.insert("content".into(), json!([only]));
    } else if cell {
        let line = cell_inline(o.get("content").unwrap_or(&Value::Null), ctx);
        let p = match line.is_empty() {
            true => json!({"type": "paragraph"}),
            false => para(line),
        };
        o.insert("content".into(), json!([p]));
    }
    if kind == "codeBlock"
        && let Some(Value::String(t)) = o.get_mut("content").and_then(|c| c.pointer_mut("/0/text"))
    {
        *t = t.replace("\r\n", "\n").replace('\r', "\n");
    }
    // Absent, null or empty say the same (M1): a document's content reads back as `[]`.
    if kind == "doc" && !o.contains_key("content") {
        o.insert("content".into(), json!([]));
    }
    for (_, x) in o.iter_mut() {
        *x = markdown_normal(x, ctx);
    }
    if o.get("fields")
        .is_some_and(|f| f.is_null() || f.as_object().is_some_and(Map::is_empty))
    {
        o.remove("fields");
    }
    if o.get("marks")
        .is_some_and(|m| m.as_array().is_some_and(Vec::is_empty))
    {
        o.remove("marks");
    }
    if kind == "taskItem" {
        // An item with no `checked` reads back unchecked (W1-R42).
        let checked = o.get("attrs").and_then(|a| a.get("checked")) == Some(&json!(true));
        match o.get_mut("attrs") {
            Some(Value::Object(a)) => drop(a.insert("checked".into(), checked.into())),
            _ => drop(o.insert("attrs".into(), json!({ "checked": checked }))),
        }
    }
    if let Some(Value::Object(a)) = o.get_mut("attrs") {
        // What's stored as sent but says only what Markdown reads back anyway.
        a.retain(|k, v| !match (kind.as_str(), k.as_str()) {
            ("orderedList", "start") => *v == json!(1),
            ("tableCell" | "tableHeader", "colspan" | "rowspan") => *v == json!(1),
            ("tableCell" | "tableHeader", "colwidth") | ("codeBlock", "language") => v.is_null(),
            ("link", "newTab") => v.is_null() || *v == json!(false),
            _ => false,
        });
        if a.is_empty() {
            o.remove("attrs");
        }
    }
    if kind == "table"
        && let Some(Value::Array(rows)) = o.get_mut("content")
    {
        for (i, row) in rows.iter_mut().enumerate() {
            let t = if i == 0 { "tableHeader" } else { "tableCell" };
            let cells = row.get_mut("content").and_then(Value::as_array_mut);
            for cell in cells.into_iter().flatten().filter_map(Value::as_object_mut) {
                cell.insert("type".into(), t.into());
            }
        }
    }
    if matches!(
        kind.as_str(),
        "doc" | "blockquote" | "listItem" | "taskItem"
    ) && let Some(Value::Array(content)) = o.get_mut("content")
    {
        content.retain(|b| *b != empty() && *b != json!({"type": "paragraph", "content": []}));
        if content.is_empty() && kind != "doc" {
            content.push(empty());
        }
    }
    if kind != "codeBlock"
        && let Some(Value::Array(content)) = o.get("content").cloned()
    {
        o.insert("content".into(), Value::Array(merged(content)));
    }
    Value::Object(o)
}

/// A cell's blocks as one line of inline nodes, as Markdown writes a cell (R37, R39).
fn cell_inline(content: &Value, ctx: &RenderCtx) -> Vec<Value> {
    let mut out = Vec::new();
    let mut first = true;
    for block in content.as_array().into_iter().flatten() {
        let line: Vec<Value> = match block["type"].as_str() {
            Some("paragraph" | "heading") => block
                .get("content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .cloned()
                .collect(),
            t => {
                let text = to_text(&json!({"type": "doc", "content": [block]}), ctx);
                // A node that says nothing takes no line (#325).
                if text.is_empty() && matches!(t, Some("relationship" | "upload")) {
                    continue;
                }
                vec![json!({"type": "text", "text": text})]
            }
        };
        if !first {
            out.push(br());
        }
        first = false;
        out.extend(line);
    }
    out.retain(|n| n["type"] != "text" || n["text"] != "");
    out
}

/// Inline nodes split where code text breaks a line, marks in order, neighbours merged.
fn merged(content: Vec<Value>) -> Vec<Value> {
    let mut split = Vec::new();
    for node in content {
        let code = node
            .get("marks")
            .and_then(Value::as_array)
            .is_some_and(|m| m.iter().any(|m| m["type"] == "code"));
        let text = node
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if !code || !text.contains(['\n', '\r']) {
            split.push(node);
            continue;
        }
        let mut run = String::new();
        let flush = |run: &mut String, split: &mut Vec<Value>| {
            if !run.is_empty() {
                let mut n = node.clone();
                n["text"] = std::mem::take(run).into();
                split.push(n);
            }
        };
        for ch in text.chars() {
            if ch == '\n' || ch == '\r' {
                flush(&mut run, &mut split);
                let mut n = node.clone();
                n["text"] = ch.to_string().into();
                let marks: Vec<Value> = n["marks"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|m| m["type"] != "code")
                    .cloned()
                    .collect();
                match marks.is_empty() {
                    true => drop(n.as_object_mut().unwrap().remove("marks")),
                    false => n["marks"] = marks.into(),
                }
                split.push(n);
            } else {
                run.push(ch);
            }
        }
        flush(&mut run, &mut split);
    }
    let mut out: Vec<Value> = Vec::new();
    for mut node in split {
        if let Some(Value::Array(m)) = node.get_mut("marks") {
            m.sort_by_key(|m| ORDER.iter().position(|o| m["type"] == *o));
        }
        // A text with no string `text` is malformed, and kept as it is.
        let joined = out
            .last()
            .filter(|last| {
                last["type"] == "text"
                    && node["type"] == "text"
                    && last.get("marks") == node.get("marks")
            })
            .and_then(|last| {
                Some(format!(
                    "{}{}",
                    last["text"].as_str()?,
                    node["text"].as_str()?
                ))
            });
        match (joined, out.last_mut()) {
            (Some(joined), Some(last)) => last["text"] = joined.into(),
            _ => out.push(node),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::markdown_normal;
    use crate::richtext::markdown_fuzz::CTX;

    /// It's public, so it takes any JSON without panicking.
    #[test]
    fn markdown_normal_takes_any_json() {
        let code = json!([{"type": "code"}, 5]);
        for v in [
            json!({"type": "tableCell"}),
            json!({"type": "tableHeader", "content": 5}),
            json!({"type": "tableCell", "content": [1, "x", null]}),
            json!({"type": "tableCell", "content": [{"type": "upload", "attrs": 5}]}),
            json!({"type": "tableCell", "content": [{"type": "upload"}]}),
            json!({"type": "table", "content": [1]}),
            json!({"type": "table", "content": [{"type": "tableRow", "content": [1]}]}),
            json!({"type": "table", "content": [{"type": "tableRow", "content": 1}]}),
            json!({"type": "text"}),
            json!({"type": "paragraph", "content": [{"type": "text"}, {"type": "text"}]}),
            json!({"type": "paragraph", "content": [
                {"type": "text", "text": 1}, {"type": "text", "text": "a"}]}),
            json!({"type": "paragraph", "content": [
                {"type": "text", "text": "a\nb", "marks": code}]}),
            json!({"type": "text", "text": "x", "marks": 5}),
            json!({"type": "doc", "content": "x"}),
            json!({"type": "doc", "content": [5, null, [], {}]}),
            json!({"type": "codeBlock", "content": [5]}),
            json!({"type": "taskItem", "attrs": 5}),
            json!({"type": 5, "attrs": [], "fields": 5}),
            json!(5),
            json!(null),
            json!("x"),
            json!([]),
        ] {
            let shown = v.to_string();
            let ok = std::panic::catch_unwind(|| markdown_normal(&v, &CTX)).is_ok();
            assert!(ok, "panicked on {shown}");
        }
    }
}
