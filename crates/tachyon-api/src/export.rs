//! Export (S4): a collection's documents as its list reads them, page after page, written as
//! CSV, JSON or NDJSON, streamed to the caller (`GET /api/{collection}/export`) or, for a
//! big one, to a transfer file an export job makes (`POST /api/{collection}/export`).
//!
//! Nothing is read any other way than the list reads it: the caller's read rule and key
//! scope, field read rules, drafts rights and `select` shape every page, so an export holds
//! what the list would show the same caller and nothing more.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::rejection::PathRejection;
use axum::extract::{Extension, Path, RawQuery, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt as _;
use serde_json::{Map, Value};
use tachyon_core::auth::Action;
use tachyon_core::select::Select;
use tachyon_core::uploads::content_disposition;
use tachyon_core::{Field, FieldKind};
use tachyon_db::collections::Collection;
use uuid::Uuid;

use crate::access::{Access, Reach};
use crate::auth::principal::Principal;
use crate::params::{EXPORT_PAGE, Export, ExportFormat, ListParams, export_params};
use crate::{ApiError, AppState, Deadline};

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

/// Pages an export fails at, by collection, for tests: the export reads `n` pages, then
/// the next read fails as a database would.
static FAIL_AT: LazyLock<Mutex<HashMap<Uuid, usize>>> = LazyLock::new(Mutex::default);

/// Holds the next export of collection `id` before it reads its second page, or the next
/// after that, until `resume`.
#[doc(hidden)]
pub fn pause_next_export_page(id: Uuid) -> Arc<crate::documents::Pause> {
    crate::documents::pause_next("export", id)
}

/// Makes the next export of collection `id` fail once it has read `pages` pages, as a
/// lost database connection would: for tests of what a client gets then.
#[doc(hidden)]
pub fn fail_export_after(id: Uuid, pages: usize) {
    FAIL_AT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, pages);
}

fn fails_now(id: Uuid, read: usize) -> bool {
    let mut at = FAIL_AT.lock().unwrap_or_else(|e| e.into_inner());
    match at.get(&id) {
        Some(n) if *n == read => {
            at.remove(&id);
            true
        }
        _ => false,
    }
}

/// An export under way: what it reads next, and what it has written.
pub(crate) struct Pages {
    state: AppState,
    c: Arc<Collection>,
    p: ListParams,
    export: Export,
    columns: Option<Columns>,
    /// Where the next page starts when the list pages by number (a sort by `near`).
    offset: i64,
    sent: i64,
    read: usize,
    started: bool,
    done: bool,
}

impl Pages {
    /// An export of `c` read with `p` and written as `export` says, its columns judged by
    /// `access`.
    pub(crate) fn new(
        state: &AppState,
        c: Arc<Collection>,
        p: ListParams,
        export: Export,
        access: &Access,
    ) -> Self {
        let columns = (export.format == ExportFormat::Csv).then(|| {
            let visible = access.readable_fields(&c);
            let lookup = |slug: &str| access.schemas().get(slug);
            columns(&c, &visible, p.select.as_ref(), p.depth, &lookup)
        });
        let offset = export.offset;
        Self {
            state: state.clone(),
            c,
            p,
            export,
            columns,
            offset,
            sent: 0,
            read: 0,
            started: false,
            done: false,
        }
    }

    /// The next bytes of the export, read as `access` may read the list now; `None` once
    /// it's all written. The first holds the start (a CSV's byte order mark and header,
    /// JSON's `[`), the last the end (JSON's `]`).
    pub(crate) async fn next(&mut self, access: &Access) -> Result<Option<Bytes>, ApiError> {
        if self.done {
            return Ok(None);
        }
        let mut out: Vec<u8> = Vec::new();
        let json = self.export.format == ExportFormat::Json;
        if !self.started {
            self.started = true;
            match (&self.columns, json) {
                (Some(cols), _) => {
                    out.extend_from_slice("\u{feff}".as_bytes());
                    csv_row(&mut out, &cols.header())?;
                }
                (None, true) => out.push(b'['),
                (None, false) => {}
            }
        }
        let left = self.export.limit.map(|l| l - self.sent);
        let (docs, more) = match left {
            Some(n) if n <= 0 => (Vec::new(), false),
            _ => self.page(access, left).await?,
        };
        for doc in &docs {
            match &self.columns {
                Some(cols) => csv_row(&mut out, &cells(cols, doc, self.export.lists_text))?,
                None => {
                    if json && self.sent > 0 {
                        out.push(b',');
                    }
                    serde_json::to_writer(&mut out, doc)
                        .map_err(|e| ApiError::Internal(e.to_string()))?;
                    if !json {
                        out.push(b'\n');
                    }
                }
            }
            self.sent += 1;
        }
        if !more {
            self.done = true;
            if json {
                out.push(b']');
            }
        }
        Ok(Some(Bytes::from(out)))
    }

    /// The next page's documents, at most `left`, and whether another follows.
    async fn page(
        &mut self,
        access: &Access,
        left: Option<i64>,
    ) -> Result<(Vec<Value>, bool), ApiError> {
        self.read += 1;
        if self.read > 1 {
            crate::documents::paused("export", self.c.id).await;
        }
        if fails_now(self.c.id, self.read - 1) {
            return Err(ApiError::Unavailable("the database went away".into()));
        }
        let Json(mut body) =
            crate::documents::list_page(&self.state, access, self.c.clone(), &self.p, self.offset)
                .await?;
        let mut docs = match body.get_mut("docs").map(Value::take) {
            Some(Value::Array(docs)) => docs,
            _ => Vec::new(),
        };
        let mut more = body["hasNextPage"] == true && !docs.is_empty();
        if let Some(n) = left.and_then(|n| usize::try_from(n).ok())
            && docs.len() >= n
        {
            docs.truncate(n);
            more = false;
        }
        match body.get("nextCursor").and_then(Value::as_str) {
            Some(next) if more => {
                let cursor = tachyon_core::query::Cursor::decode(next)
                    .ok_or_else(|| ApiError::Internal("a list's cursor didn't read back".into()))?;
                self.p.after = Some(cursor);
                self.offset = 0;
            }
            // A list paged by number (a sort by `near`) has no cursor.
            _ => self.offset += EXPORT_PAGE,
        }
        Ok((docs, more))
    }
}

fn csv_row(out: &mut Vec<u8>, cells: &[String]) -> Result<(), ApiError> {
    let mut w = csv::WriterBuilder::new()
        .terminator(csv::Terminator::CRLF)
        .from_writer(Vec::new());
    w.write_record(cells)
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    let bytes = w
        .into_inner()
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    out.extend_from_slice(&bytes);
    Ok(())
}

/// The content type and file extension of an export's format.
fn media_type(format: ExportFormat) -> (&'static str, &'static str) {
    match format {
        ExportFormat::Csv => ("text/csv; charset=utf-8", "csv"),
        ExportFormat::Json => ("application/json", "json"),
        ExportFormat::Ndjson => ("application/x-ndjson", "ndjson"),
    }
}

/// A query string as `parse_query` nests it.
fn query_of(raw: Option<&str>) -> Result<Map<String, Value>, ApiError> {
    tachyon_core::query::parse_query(raw.unwrap_or_default()).map_err(ApiError::BadRequest)
}

/// `GET /api/{collection}/export?format&where&sort&select&draft&depth&limit&page&richText&lists`:
/// the documents the list would answer the caller, every page of them, as CSV (with a byte
/// order mark), a JSON array or NDJSON, streamed. A read that fails part-way, or runs past
/// the request's time limit, cuts the answer off without its end, so no client takes part
/// of an export for all of it [M18]; use `POST` for a big one.
pub async fn get(
    State(state): State<AppState>,
    access: Access,
    path: Result<Path<String>, PathRejection>,
    deadline: Option<Extension<Deadline>>,
    RawQuery(raw): RawQuery,
) -> Result<Response, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    // As a list: a key's 403 before an unknown slug's 404.
    access.scope(Action::Read, &slug)?;
    let c = crate::documents::collection(&state, &slug)?;
    stream(&state, access, c, raw, deadline).await
}

/// `GET /api/users/export`: the user profiles the users list answers, exported as any
/// collection is, for whoever may list users; accounts, their emails and credentials are
/// never in it.
pub async fn users(
    State(state): State<AppState>,
    principal: Principal,
    deadline: Option<Extension<Deadline>>,
    RawQuery(raw): RawQuery,
) -> Result<Response, ApiError> {
    crate::auth::authorize(&principal, Action::Users, tachyon_db::auth::USERS)?;
    let users = crate::documents::any_collection(&state, tachyon_db::auth::USERS)?;
    let access = Access::new(&state, principal, Reach::From(&users)).await?;
    stream(&state, access, users, raw, deadline).await
}

async fn stream(
    state: &AppState,
    access: Access,
    c: Arc<Collection>,
    raw: Option<String>,
    deadline: Option<Extension<Deadline>>,
) -> Result<Response, ApiError> {
    access.permit(Action::Read, &c)?;
    let (p, export) = export_params(query_of(raw.as_deref())?, &c, &access)?;
    let (kind, ext) = media_type(export.format);
    let name = format!("{}.{ext}", c.schema.slug);
    let mut pages = Pages::new(state, c, p, export, &access);
    // The first page before the answer starts, so a refusal is a problem, not a cut-off.
    // Every page as one list request reads it: one `Access`, its drafts choice made once.
    let first = pages.next(&access).await?;
    let until = deadline.map(|Extension(Deadline(at))| at);
    let rest =
        futures_util::stream::try_unfold((pages, access), move |(mut pages, access)| async move {
            if until.is_some_and(|at| tokio::time::Instant::now() >= at) {
                return Err(std::io::Error::other(
                    "the export ran past the request's time limit; export it with POST",
                ));
            }
            match pages.next(&access).await {
                Ok(Some(bytes)) => Ok(Some((bytes, (pages, access)))),
                Ok(None) => Ok(None),
                Err(e) => Err(std::io::Error::other(format!("{e:?}"))),
            }
        });
    let body = futures_util::stream::iter(first.map(Ok)).chain(rest);
    Ok((
        [
            (CONTENT_TYPE, kind.to_owned()),
            (
                CONTENT_DISPOSITION,
                content_disposition("attachment", &name),
            ),
            (CACHE_CONTROL, "private, no-store".to_owned()),
        ],
        Body::from_stream(body),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sqlx::types::Json as Stored;
    use time::OffsetDateTime;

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
