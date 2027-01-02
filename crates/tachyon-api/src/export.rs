//! Export (S4): a collection's documents as its list reads them, page after page, written as
//! CSV, JSON or NDJSON, streamed to the caller (`GET /api/{collection}/export`) or, for a
//! big one, to a transfer file an export job makes (`POST /api/{collection}/export`).
//!
//! Nothing is read any other way than the list reads it: the caller's read rule and key
//! scope, field read rules, drafts rights and `select` shape every page, so an export holds
//! what the list would show the same caller and nothing more.
#![cfg_attr(not(test), expect(dead_code, reason = "the export routes write it"))]

use std::borrow::Cow;
use std::sync::Arc;

use serde_json::{Map, Value};
use tachyon_core::select::Select;
use tachyon_core::{Field, FieldKind};
use tachyon_db::collections::Collection;

/// A text cell as a spreadsheet may open it safely (#238): one starting `=`, `+`, `-`, `@`,
/// tab or carriage return, which a spreadsheet would run as a formula, gets a leading `'`;
/// so does one already starting `'` and one of those, so an import that strips one `'`
/// gets back exactly what was exported [M18]. Numbers aren't text cells: `-5` stays.
pub(crate) fn escape_cell(s: &str) -> Cow<'_, str> {
    let trigger = |c: Option<char>| matches!(c, Some('=' | '+' | '-' | '@' | '\t' | '\r'));
    let mut chars = s.chars();
    let first = chars.next();
    if trigger(first) || (first == Some('\'') && trigger(chars.next())) {
        Cow::Owned(format!("'{s}"))
    } else {
        Cow::Borrowed(s)
    }
}

/// How a column's values become cells.
#[derive(Debug, Clone)]
enum Kind {
    /// Text, or what's shown as text: escaped.
    Plain,
    /// A number field's number, never escaped, so `-5` stays a number.
    Number,
    Boolean,
    /// Lists, rows, points and JSON: JSON, or with `lists=text` a list's values as text.
    List,
    Json,
    /// A relationship or upload: its id, or a populated document's title, from `targets`.
    Link(Vec<Arc<Collection>>),
    /// An upload's populated file URL.
    Url,
}

#[derive(Debug, Clone)]
pub(crate) struct Column {
    pub name: String,
    path: Vec<String>,
    kind: Kind,
}

/// A CSV export's columns, in schema order.
#[derive(Debug, Clone)]
pub(crate) struct Columns(pub Vec<Column>);

/// What every document carries besides its fields, after them; `id` goes first.
const BUILT_INS: &[&str] = &["createdAt", "updatedAt", "publishedAt", "status"];

/// The columns a CSV of `c` has for a caller who reads `visible` (its data fields as they
/// may read them): `id`, then each field in schema order with groups as dotted columns
/// (`seo.title`), then the built-in dates and status; only what `select` keeps. Join fields
/// have none: they list other documents. An upload field read at `depth` 1 or more gets a
/// `{name}.url` column too, holding the populated file's URL.
pub(crate) fn columns(
    c: &Collection,
    visible: &[Field],
    select: Option<&Select>,
    depth: u8,
    schemas: &dyn Fn(&str) -> Option<Arc<Collection>>,
) -> Columns {
    let keeps = |path: &str| select.is_none_or(|s| s.keeps(path));
    let mut out = vec![Column {
        name: "id".into(),
        path: vec!["id".into()],
        kind: Kind::Plain,
    }];
    fields_into(&mut out, visible, &[], depth, schemas, &keeps);
    for name in BUILT_INS {
        let named = out.iter().any(|col| col.name == *name);
        let drafts_only = *name == "publishedAt" && !c.schema.drafts();
        if !named && !drafts_only && keeps(name) {
            out.push(Column {
                name: (*name).into(),
                path: vec![(*name).into()],
                kind: Kind::Plain,
            });
        }
    }
    Columns(out)
}

fn fields_into(
    out: &mut Vec<Column>,
    fields: &[Field],
    prefix: &[String],
    depth: u8,
    schemas: &dyn Fn(&str) -> Option<Arc<Collection>>,
    keeps: &dyn Fn(&str) -> bool,
) {
    for f in tachyon_core::data_fields(fields).iter() {
        let mut path = prefix.to_vec();
        path.push(f.name.clone());
        let name = path.join(".");
        if !keeps(&name) {
            continue;
        }
        let kind = match &f.kind {
            FieldKind::Join { .. } => continue,
            FieldKind::Group { fields } => {
                fields_into(out, fields, &path, depth, schemas, keeps);
                continue;
            }
            FieldKind::Number { has_many, .. } => match has_many {
                true => Kind::List,
                false => Kind::Number,
            },
            FieldKind::Text { has_many: true, .. }
            | FieldKind::Select { multiple: true, .. }
            | FieldKind::Point
            | FieldKind::Array { .. }
            | FieldKind::Blocks { .. } => Kind::List,
            FieldKind::Boolean => Kind::Boolean,
            FieldKind::Json => Kind::Json,
            FieldKind::Relationship { relation_to, .. } | FieldKind::Upload { relation_to, .. } => {
                let targets = relation_to
                    .targets()
                    .iter()
                    .filter_map(|t| schemas(t))
                    .collect();
                Kind::Link(targets)
            }
            _ => Kind::Plain,
        };
        let url = matches!(f.kind, FieldKind::Upload { .. }) && depth > 0;
        out.push(Column { name, path, kind });
        if url {
            let mut path = path_of(out);
            let name = format!("{}.url", path.join("."));
            path.push("url".into());
            out.push(Column {
                name,
                path,
                kind: Kind::Url,
            });
        }
    }
}

fn path_of(out: &[Column]) -> Vec<String> {
    out.last().map(|c| c.path.clone()).unwrap_or_default()
}

impl Columns {
    /// The header row.
    pub(crate) fn header(&self) -> Vec<String> {
        self.0
            .iter()
            .map(|c| escape_cell(&c.name).into_owned())
            .collect()
    }
}

/// `doc`, as the list answered it, as one CSV row of `cols`: every text cell through
/// `escape_cell`; with `lists_text`, a list's plain values joined by `, `.
pub(crate) fn cells(cols: &Columns, doc: &Value, lists_text: bool) -> Vec<String> {
    cols.0
        .iter()
        .map(|col| {
            // A `.url` column reads the upload's value, not a key of the document.
            let at = match col.kind {
                Kind::Url => value_at(doc, &col.path[..col.path.len() - 1]),
                _ => value_at(doc, &col.path),
            };
            match at {
                None | Some(Value::Null) => String::new(),
                Some(v) => cell(&col.kind, v, lists_text),
            }
        })
        .collect()
}

fn value_at<'v>(doc: &'v Value, path: &[String]) -> Option<&'v Value> {
    path.iter().try_fold(doc, |v, k| v.get(k))
}

fn cell(kind: &Kind, v: &Value, lists_text: bool) -> String {
    let text = |v: &Value| match v {
        Value::String(s) => escape_cell(s).into_owned(),
        v => escape_cell(&v.to_string()).into_owned(),
    };
    match (kind, v) {
        (Kind::Number, Value::Number(n)) => n.to_string(),
        (Kind::Boolean, Value::Bool(b)) => b.to_string(),
        (Kind::List, Value::Array(items)) => list(items, lists_text),
        (Kind::Link(targets), Value::Array(items)) => {
            let items: Vec<Value> = items.iter().map(|v| link(targets, v)).collect();
            list(&items, lists_text)
        }
        (Kind::Link(targets), v) => text(&link(targets, v)),
        (Kind::Url, Value::Array(items)) => {
            let urls: Vec<Value> = items.iter().filter_map(url).collect();
            list(&urls, lists_text)
        }
        (Kind::Url, v) => url(v).map(|u| text(&u)).unwrap_or_default(),
        (Kind::Json | Kind::List, v) => escape_cell(&v.to_string()).into_owned(),
        (_, v) => text(v),
    }
}

/// A list as a cell: JSON, or with `text` its values joined by `, ` (a row or other object
/// still as JSON).
fn list(items: &[Value], text: bool) -> String {
    let out = match text {
        false => Value::Array(items.to_vec()).to_string(),
        true => items
            .iter()
            .map(|v| match v {
                Value::String(s) => s.clone(),
                v => v.to_string(),
            })
            .collect::<Vec<_>>()
            .join(", "),
    };
    escape_cell(&out).into_owned()
}

/// A link as the list answered it, for a cell: an id stays an id; a populated document is
/// its title (its id when it has none the caller reads); a link to one of several
/// collections not populated stays `{relationTo, value}`, which says where it goes.
fn link(targets: &[Arc<Collection>], v: &Value) -> Value {
    let titled = |to: Option<&str>, doc: &Map<String, Value>| {
        let target = match to {
            Some(to) => targets.iter().find(|t| t.schema.slug == to),
            None => targets.first(),
        };
        target
            .and_then(|t| t.schema.title_of(doc))
            .map(Value::from)
            .or_else(|| doc.get("id").cloned())
            .unwrap_or(Value::Null)
    };
    match v {
        Value::Object(o) if o.contains_key("relationTo") => match o.get("value") {
            Some(Value::Object(doc)) => titled(o.get("relationTo").and_then(Value::as_str), doc),
            _ => v.clone(),
        },
        Value::Object(doc) => titled(None, doc),
        v => v.clone(),
    }
}

/// A populated upload's file URL.
fn url(v: &Value) -> Option<Value> {
    let doc = match v {
        Value::Object(o) if o.contains_key("relationTo") => o.get("value")?,
        v => v,
    };
    doc.get("url").filter(|u| u.is_string()).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sqlx::types::Json as Stored;
    use time::OffsetDateTime;
    use uuid::Uuid;

    fn collection(schema: Value) -> Arc<Collection> {
        Arc::new(Collection {
            id: Uuid::now_v7(),
            schema: Stored(serde_json::from_value(schema).expect("a schema")),
            schema_version: 1,
            created_at: OffsetDateTime::now_utc(),
            updated_at: OffsetDateTime::now_utc(),
            builtin: false,
        })
    }

    fn products() -> Arc<Collection> {
        collection(json!({"slug": "products", "fields": [
            {"name": "title", "type": "text"},
            {"name": "price", "type": "number"},
            {"name": "seo", "type": "group", "fields": [
                {"name": "title", "type": "text"},
                {"name": "meta", "type": "group", "fields": [{"name": "robots", "type": "text"}]}
            ]},
            {"name": "tags", "type": "text", "hasMany": true},
            {"name": "body", "type": "richText"},
            {"name": "brand", "type": "relationship", "relationTo": "brands"},
            {"name": "cover", "type": "upload", "relationTo": "media"},
            {"name": "sold", "type": "join", "collection": "orders", "on": "product"}
        ]}))
    }

    fn brands() -> Arc<Collection> {
        collection(json!({"slug": "brands", "fields": [{"name": "name", "type": "text"}]}))
    }

    fn cols(c: &Collection, select: Option<&Select>, depth: u8) -> Columns {
        let b = brands();
        let lookup = move |slug: &str| (slug == "brands").then(|| b.clone());
        columns(c, c.schema.data(), select, depth, &lookup)
    }

    fn names(cols: &Columns) -> Vec<&str> {
        cols.0.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn a_negative_number_is_not_escaped() {
        let c = products();
        let cols = cols(&c, None, 0);
        let doc = json!({"id": "x", "title": "-5", "price": -5});
        let row = cells(&cols, &doc, false);
        assert_eq!(row[1], "'-5", "a text cell is escaped");
        assert_eq!(row[2], "-5", "a number isn't");
        let doc = json!({"tags": ["=a", "b"]});
        let row = cells(&cols, &doc, true);
        assert_eq!(
            row[names(&cols).iter().position(|n| *n == "tags").unwrap()],
            "'=a, b"
        );
    }

    #[test]
    fn groups_become_dotted_columns_in_schema_order() {
        let c = products();
        assert_eq!(
            names(&cols(&c, None, 0)),
            [
                "id",
                "title",
                "price",
                "seo.title",
                "seo.meta.robots",
                "tags",
                "body",
                "brand",
                "cover",
                "createdAt",
                "updatedAt",
                "status"
            ],
            "no join column; no publishedAt without drafts"
        );
        assert_eq!(cols(&c, None, 0).header()[3], "seo.title", "the header row");
        let doc = json!({"seo": {"title": "@home", "meta": {"robots": "noindex"}}});
        let row = cells(&cols(&c, None, 0), &doc, false);
        assert_eq!((row[3].as_str(), row[4].as_str()), ("'@home", "noindex"));
        // Read at depth 1, an upload has its URL beside its id.
        let cols = cols(&c, None, 1);
        let at = names(&cols).iter().position(|n| *n == "cover.url").unwrap();
        assert_eq!(names(&cols)[at - 1], "cover");
        let doc = json!({"cover": {"id": "m1", "url": "/api/media/file/a.png"},
                         "brand": {"id": "b1", "name": "Acme"}});
        let row = cells(&cols, &doc, false);
        assert_eq!(
            row[at - 1],
            "m1",
            "a populated upload without a title is its id"
        );
        assert_eq!(row[at], "/api/media/file/a.png");
        let brand = names(&cols).iter().position(|n| *n == "brand").unwrap();
        assert_eq!(row[brand], "Acme", "a populated link is its title");
        // `select` keeps its columns and `id`.
        let select = Select::Include(tachyon_core::select::Tree(
            [("seo".to_owned(), None)].into_iter().collect(),
        ));
        assert_eq!(
            names(&self::cols(&c, Some(&select), 0)),
            ["id", "seo.title", "seo.meta.robots"]
        );
    }

    #[test]
    fn rich_text_cells_follow_the_option() {
        let c = products();
        let cols = cols(&c, None, 0);
        let at = names(&cols).iter().position(|n| *n == "body").unwrap();
        let doc = json!({"type": "doc", "content": [{"type": "paragraph", "content": [
            {"type": "text", "text": "=sum"}]}]});
        // JSON by default: the document, whole, to read back.
        let row = cells(&cols, &json!({"body": doc}), false);
        assert_eq!(serde_json::from_str::<Value>(&row[at]).unwrap(), doc);
        // Markdown or text: the list renders it, and the cell is text like any other.
        let row = cells(&cols, &json!({"body": "=sum"}), false);
        assert_eq!(row[at], "'=sum");
    }

    #[test]
    fn links_to_several_collections_say_where_they_go() {
        let c = collection(json!({"slug": "notes", "fields": [
            {"name": "about", "type": "relationship", "relationTo": ["brands", "media"]},
            {"name": "many", "type": "relationship", "relationTo": "brands", "hasMany": true}
        ]}));
        let cols = cols(&c, None, 0);
        let doc = json!({"about": {"relationTo": "brands", "value": "b1"}, "many": ["b1", "b2"]});
        let row = cells(&cols, &doc, false);
        assert_eq!(
            serde_json::from_str::<Value>(&row[1]).unwrap(),
            json!({"relationTo": "brands", "value": "b1"})
        );
        assert_eq!(row[2], r#"["b1","b2"]"#);
        let row = cells(&cols, &doc, true);
        assert_eq!(row[2], "b1, b2");
    }

    #[test]
    fn escape_cell_rules() {
        for (cell, want) in [
            ("=x", "'=x"),
            ("+x", "'+x"),
            ("-x", "'-x"),
            ("@x", "'@x"),
            ("\tx", "'\tx"),
            ("\rx", "'\rx"),
            ("'=x", "''=x"),
            ("'x", "'x"),
            ("x", "x"),
            ("", ""),
            ("a=b", "a=b"),
        ] {
            assert_eq!(escape_cell(cell), want, "{cell:?}");
        }
    }
}
