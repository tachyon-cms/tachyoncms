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
/// paragraph, code blocks end lines with `\n`, `start: 1` and empty `fields` go, as do
/// spans of 1, a null `colwidth` or `language`, a false or null `newTab` and empty
/// `attrs`, a task item's missing `checked` is false, a table's first row is its header,
/// and empty paragraphs go wherever a sibling sits beside them, a quote or item keeping one if that's all it holds (R39, R41). An upload
/// node alone in a cell loses its fields (R39); among other blocks it's its text in `ctx`.
/// An upload the caller can't read (R24) is kept as a block, and alone in a cell, less
/// its fields; among other blocks in a cell it's dropped, `ctx` giving it no text.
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
    if matches!(kind.as_str(), "tableCell" | "tableHeader")
        && let Some([only]) = o["content"].as_array().map(Vec::as_slice)
        && only["type"] == "upload"
    {
        let mut only = only.clone();
        only["attrs"].as_object_mut().unwrap().remove("fields");
        o.insert("content".into(), json!([only]));
    } else if matches!(kind.as_str(), "tableCell" | "tableHeader") {
        let line = cell_inline(&o["content"], ctx);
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
    for (_, x) in o.iter_mut() {
        *x = markdown_normal(x, ctx);
    }
    if o.get("fields")
        .is_some_and(|f| f.as_object().is_some_and(Map::is_empty))
    {
        o.remove("fields");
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
            for cell in row["content"].as_array_mut().into_iter().flatten() {
                cell["type"] = t.into();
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
        match out.last_mut() {
            Some(last)
                if last["type"] == "text"
                    && node["type"] == "text"
                    && last.get("marks") == node.get("marks") =>
            {
                let joined = format!(
                    "{}{}",
                    last["text"].as_str().unwrap(),
                    node["text"].as_str().unwrap()
                );
                last["text"] = joined.into();
            }
            _ => out.push(node),
        }
    }
    out
}
