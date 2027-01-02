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
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE, LOCATION};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt as _;
use serde_json::{Map, Value, json};
use sha2::Digest as _;
use sqlx::PgConnection;
use tachyon_core::auth::Action;
use tachyon_core::select::Select;
use tachyon_core::uploads::content_disposition;
use tachyon_core::{Field, FieldKind};
use tachyon_db::collections::Collection;
use tachyon_db::jobs::{self as db_jobs, Job, NewJob};
use tachyon_db::transfers::{self, NewTransfer};
use tachyon_db::{DEFAULT_TENANT, End, in_tx};
use time::OffsetDateTime;
use tokio::io::AsyncWriteExt as _;
use uuid::Uuid;

use crate::access::{Access, Reach};
use crate::auth::client::Client;
use crate::auth::principal::Principal;
use crate::jobs::{Code, JobError, LEASE, keep_leased};
use crate::params::{EXPORT_PAGE, Export, ExportFormat, ListParams, export_params};
use crate::{ApiError, AppState, Deadline};

/// A text cell as a spreadsheet may open it safely (#238): one starting `=`, `+`, `-`, `@`,
/// tab or carriage return, which a spreadsheet would run as a formula, gets a leading `'`;
/// so does one starting any number of `'` and then one of those, so an import that strips
/// one `'` from such a cell gets back exactly what was exported [M18]. Numbers aren't text
/// cells: `-5` stays.
pub(crate) fn escape_cell(s: &str) -> Cow<'_, str> {
    match formula_like(s) {
        true => Cow::Owned(format!("'{s}")),
        false => Cow::Borrowed(s),
    }
}

/// Whether `s` is any number of `'`, then a formula trigger: what `escape_cell` quotes, and
/// an import's `unescape` unquotes once.
pub(crate) fn formula_like(s: &str) -> bool {
    s.trim_start_matches('\'')
        .starts_with(['=', '+', '-', '@', '\t', '\r'])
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
    /// A relationship or upload: its id (with `relationTo` for a link to one of several
    /// collections), populated or not, so the column imports back as the same link.
    Link,
    /// Beside a link read at depth 1 or more: a populated document's title, from `targets`.
    Title(Vec<Arc<Collection>>),
    /// Beside an upload read at depth 1 or more: its populated file URL.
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
            FieldKind::Relationship { .. } | FieldKind::Upload { .. } => Kind::Link,
            _ => Kind::Plain,
        };
        let beside = |what: &str, kind: Kind| {
            let mut at = path.clone();
            at.push(what.into());
            Column {
                name: format!("{name}.{what}"),
                path: at,
                kind,
            }
        };
        let mut extra = Vec::new();
        if let (Some(link), true) = (f.kind.link(), depth > 0) {
            let targets = link
                .relation_to
                .targets()
                .iter()
                .filter_map(|t| schemas(t))
                .collect();
            extra.push(beside("title", Kind::Title(targets)));
            if matches!(f.kind, FieldKind::Upload { .. }) {
                extra.push(beside("url", Kind::Url));
            }
        }
        out.push(Column { name, path, kind });
        out.extend(extra);
    }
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
            // A `.title` or `.url` column reads the link's value, not a key of the document.
            let at = match col.kind {
                Kind::Title(_) | Kind::Url => value_at(doc, &col.path[..col.path.len() - 1]),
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
        (Kind::Link, Value::Array(items)) => {
            let items: Vec<Value> = items.iter().map(link).collect();
            list(&items, lists_text)
        }
        (Kind::Link, v) => text(&link(v)),
        (Kind::Title(targets), Value::Array(items)) => {
            // One slot per link, empty where there's no title to read, so the titles line
            // up with the ids beside them.
            let titles: Vec<Value> = items
                .iter()
                .map(|v| title(targets, v).unwrap_or(Value::Null))
                .collect();
            list(&titles, lists_text)
        }
        (Kind::Title(targets), v) => title(targets, v).map(|t| text(&t)).unwrap_or_default(),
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
                Value::Null => String::new(),
                v => v.to_string(),
            })
            .collect::<Vec<_>>()
            .join(", "),
    };
    escape_cell(&out).into_owned()
}

/// A link as the list answered it, as its column holds it: its id, populated or not; a
/// link to one of several collections as `{relationTo, value}` with the id as `value`,
/// which says where it goes.
fn link(v: &Value) -> Value {
    let id = |v: &Value| match v {
        Value::Object(doc) => doc.get("id").cloned().unwrap_or(Value::Null),
        v => v.clone(),
    };
    match v {
        Value::Object(o) if o.contains_key("relationTo") => {
            json!({"relationTo": o.get("relationTo"), "value": o.get("value").map(id)})
        }
        v => id(v),
    }
}

/// A populated link's title: its target's first text field, as the caller reads it; none
/// for a link that isn't populated, or whose title they can't read.
fn title(targets: &[Arc<Collection>], v: &Value) -> Option<Value> {
    let (to, doc) = match v {
        Value::Object(o) if o.contains_key("relationTo") => (
            o.get("relationTo").and_then(Value::as_str),
            o.get("value")?.as_object()?,
        ),
        Value::Object(doc) => (None, doc),
        _ => return None,
    };
    let target = match to {
        Some(to) => targets.iter().find(|t| t.schema.slug == to),
        None => targets.first(),
    }?;
    target.schema.title_of(doc).map(Value::from)
}

/// A populated upload's file URL.
fn url(v: &Value) -> Option<Value> {
    let doc = match v {
        Value::Object(o) if o.contains_key("relationTo") => o.get("value")?,
        v => v,
    };
    doc.get("url").filter(|u| u.is_string()).cloned()
}

/// Whether `c`'s schema lets anyone export it (S10): a 403 saying so when it doesn't.
pub(crate) fn allowed(c: &Collection) -> Result<(), ApiError> {
    match c.schema.export {
        true => Ok(()),
        false => Err(ApiError::Forbidden(
            "This collection doesn't allow export.".into(),
        )),
    }
}

/// Whether the caller may export `c`: read some of it, a key's `read` scope included, and
/// the collection allows export. What `/api/access` answers as `export`.
pub(crate) fn may_export(access: &Access, c: &Collection) -> bool {
    c.schema.export
        && access.scope(Action::Read, &c.schema.slug).is_ok()
        && access.permits_any(Action::Read, c)
}

/// A digest of everything that decides what `access` reads in an export: who the caller
/// is to the rules (account, role and its abilities, Admin or not, the profile values rules
/// read) and their key's scopes, and every collection by id and schema version, which holds
/// all its read rules, field rules and link targets. The rules are worked out from these
/// alone, so two digests match only when the same export would read the same; the digest
/// is of those inputs, not the filters made from them, whose order isn't fixed. By
/// design, any schema change in any collection, or a change to a profile value of theirs a
/// rule reads, moves it and makes every file made before stale: a false alarm costs an
/// export made again, where a miss would hand out what's no longer theirs.
pub(crate) fn rights(access: &Access) -> Vec<u8> {
    let mut h = sha2::Sha256::new();
    let mut part = |s: String| {
        h.update((s.len() as u64).to_le_bytes());
        h.update(s.as_bytes());
    };
    let caller = access.caller();
    part("export rights 1".into());
    part(format!("{:?}", access.identity()));
    part(format!(
        "{:?} {:?} {:?} {:?}",
        caller.signed_in, caller.admin, caller.role, caller.user
    ));
    part(format!("{:?}", access.key_scopes()));
    let mut all: Vec<(Uuid, i32)> = access
        .schemas()
        .all()
        .iter()
        .map(|c| (c.id, c.schema_version))
        .collect();
    all.sort();
    part(format!("{all:?}"));
    h.finalize().to_vec()
}

/// 409 `stale`: what made an export's file no longer holds.
fn stale() -> ApiError {
    ApiError::Conflict("Access changed since this export was made; export again.".into())
        .coded("stale")
}

/// Whether export `t` of `c` may be served to `downloader` now: they may export `c`
/// themselves, and its maker, as their account, key and rights are now, would read what
/// the file holds, judged by `rights` against the digest it was made with. 409 `stale`
/// otherwise, the maker gone included; whoever downloads, an Admin too, is judged so.
pub(crate) async fn still_fresh(
    state: &AppState,
    t: &tachyon_db::transfers::Transfer,
    c: &Collection,
    downloader: &Access,
) -> Result<(), ApiError> {
    if !may_export(downloader, c) {
        return Err(downloader.refuse());
    }
    let Some(made) = transfers::rights(&state.pool, t.id).await? else {
        return Err(stale());
    };
    let Some(maker) = Principal::for_job(state, t.created_by, t.key_id).await? else {
        return Err(stale());
    };
    let maker = Access::new(state, maker, Reach::From(c)).await?;
    let options = match t.options.clone() {
        Some(Value::Object(o)) => o,
        _ => return Err(stale()),
    };
    if !may_export(&maker, c) || export_params(options, c, &maker).is_err() {
        return Err(stale());
    }
    match rights(&maker) == made {
        true => Ok(()),
        false => Err(stale()),
    }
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

/// The exports streamed at once: at most so many on this server (`[export] max_streams`),
/// of which signed-out callers take at most half (at least 1), so signed-in ones always
/// have room, and `[export] per_caller` for any one caller. A stream holds its place until
/// its body ends or its client goes, not only until its answer starts.
#[derive(Clone)]
pub(crate) struct Streams {
    all: Arc<tokio::sync::Semaphore>,
    signed_out: Arc<tokio::sync::Semaphore>,
    by: Arc<Mutex<HashMap<String, usize>>>,
}

/// One stream's place, given back as it drops.
pub(crate) struct Stream {
    _all: tokio::sync::OwnedSemaphorePermit,
    _signed_out: Option<tokio::sync::OwnedSemaphorePermit>,
    by: Arc<Mutex<HashMap<String, usize>>>,
    who: String,
}

impl Drop for Stream {
    fn drop(&mut self) {
        let mut by = self.by.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = by.get_mut(&self.who) {
            *n -= 1;
            if *n == 0 {
                by.remove(&self.who);
            }
        }
    }
}

impl Streams {
    pub(crate) fn new(most: usize) -> Self {
        Self {
            all: Arc::new(tokio::sync::Semaphore::new(most.max(1))),
            signed_out: Arc::new(tokio::sync::Semaphore::new((most / 2).max(1))),
            by: Arc::default(),
        }
    }

    /// A place for one more stream by `who`, signed out or not: 503 when the server
    /// streams as many as it takes (or, signed out, as many signed-out ones as it takes),
    /// 429 when `who` already streams `per_caller`, each with `Retry-After`.
    fn take(&self, who: String, signed_out: bool, per_caller: usize) -> Result<Stream, ApiError> {
        let busy = || {
            ApiError::Busy {
            detail: "This server is streaming as many exports as it takes; try again shortly, or export with POST.".into(),
            retry_after: 5,
        }
        };
        let outside = match signed_out {
            true => Some(
                self.signed_out
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| busy())?,
            ),
            false => None,
        };
        let all = self.all.clone().try_acquire_owned().map_err(|_| busy())?;
        let mut by = self.by.lock().unwrap_or_else(|e| e.into_inner());
        let n = by.entry(who.clone()).or_default();
        if *n >= per_caller {
            return Err(ApiError::TooManyRequests {
                detail: format!(
                    "You're streaming {per_caller} exports already; wait for one to end."
                ),
                retry_after: 5,
            });
        }
        *n += 1;
        Ok(Stream {
            _all: all,
            _signed_out: outside,
            by: self.by.clone(),
            who,
        })
    }
}

/// Who a stream counts against: its key, its account, or a signed-out caller's address as
/// the rate limits bucket it (an IPv6 address by its /64), so one client can't step past
/// `per_caller` by changing addresses within its own network; and whether it's signed out.
fn caller_of(access: &Access, client: &Client) -> (String, bool) {
    match (access.key_id(), access.identity()) {
        (Some(key), _) => (format!("key:{key}"), false),
        (None, Some(who)) => (format!("user:{}", who.user_id), false),
        (None, None) => (format!("client:{}", client.key), true),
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

    /// The rows written so far.
    pub(crate) fn sent(&self) -> i64 {
        self.sent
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
        // Rules are read from `self.c`: one changed since the first page (a field's read
        // rule, the collection's) would go on being read under the old ones.
        match self.state.schemas.get_by_id(self.c.id) {
            Some(now) if now.schema_version == self.c.schema_version => {}
            _ => return Err(changed_during()),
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

/// An export whose collection changed after its first page: it stops rather than read on
/// under the rules it started with.
fn changed_during() -> ApiError {
    ApiError::Conflict("The collection changed during the export; export again.".into())
        .coded("changed")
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

fn format_str(format: ExportFormat) -> &'static str {
    media_type(format).1
}

/// A query string as `parse_query` nests it.
fn query_of(raw: Option<&str>) -> Result<Map<String, Value>, ApiError> {
    tachyon_core::query::parse_query(raw.unwrap_or_default()).map_err(ApiError::BadRequest)
}

/// `GET /api/{collection}/export?format&where&sort&select&draft&depth&limit&page&richText&lists`:
/// the documents the list would answer the caller, every page of them, as CSV (with a byte
/// order mark), a JSON array or NDJSON, streamed. A read that fails part-way, or runs past
/// the request's time limit, cuts the answer off without its end, so no client takes part
/// of an export for all of it [M18]; use `POST` for a big one. CSV and NDJSON have no end
/// marker of their own: a client tells a cut-off one only by the transport's error, the
/// chunked body's missing last chunk. A JSON array also ends with `]`.
pub async fn get(
    State(state): State<AppState>,
    access: Access,
    client: Client,
    path: Result<Path<String>, PathRejection>,
    deadline: Option<Extension<Deadline>>,
    RawQuery(raw): RawQuery,
) -> Result<Response, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    // As a list: a key's 403 before an unknown slug's 404.
    access.scope(Action::Read, &slug)?;
    let c = crate::documents::collection(&state, &slug)?;
    allowed(&c)?;
    stream(&state, access, &client, c, raw, deadline).await
}

/// `GET /api/users/export`: the user profiles the users list answers, exported as any
/// collection is, for whoever may list users; accounts, their emails and credentials are
/// never in it.
pub async fn users(
    State(state): State<AppState>,
    principal: Principal,
    client: Client,
    deadline: Option<Extension<Deadline>>,
    RawQuery(raw): RawQuery,
) -> Result<Response, ApiError> {
    crate::auth::authorize(&principal, Action::Users, tachyon_db::auth::USERS)?;
    let users = crate::documents::any_collection(&state, tachyon_db::auth::USERS)?;
    allowed(&users)?;
    let access = Access::new(&state, principal, Reach::From(&users)).await?;
    stream(&state, access, &client, users, raw, deadline).await
}

async fn stream(
    state: &AppState,
    access: Access,
    client: &Client,
    c: Arc<Collection>,
    raw: Option<String>,
    deadline: Option<Extension<Deadline>>,
) -> Result<Response, ApiError> {
    access.permit(Action::Read, &c)?;
    let params = query_of(raw.as_deref())?;
    let (p, export) = export_params(params.clone(), &c, &access)?;
    let (kind, ext) = media_type(export.format);
    let name = format!("{}.{ext}", c.schema.slug);
    // Held in the body's stream, so it's let go as the body ends or its client goes.
    let (who, signed_out) = caller_of(&access, client);
    let place = state
        .streams
        .take(who, signed_out, state.export.per_caller)?;
    audit_stream(
        state,
        &access,
        client,
        &c,
        format_str(export.format),
        params,
    )
    .await?;
    let mut pages = Pages::new(state, c, p, export, &access);
    // The first page before the answer starts, so a refusal is a problem, not a cut-off.
    // Every page as one list request reads it: one `Access`, its drafts choice made once.
    let first = pages.next(&access).await?;
    let until = deadline.map(|Extension(Deadline(at))| at);
    let rest = futures_util::stream::try_unfold(
        (pages, access, place),
        move |(mut pages, access, place)| async move {
            if until.is_some_and(|at| tokio::time::Instant::now() >= at) {
                return Err(std::io::Error::other(
                    "the export ran past the request's time limit; export it with POST",
                ));
            }
            match pages.next(&access).await {
                Ok(Some(bytes)) => Ok(Some((bytes, (pages, access, place)))),
                Ok(None) => Ok(None),
                Err(e) => Err(std::io::Error::other(format!("{e:?}"))),
            }
        },
    );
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

/// Records a signed-in caller's streamed export, as `export.stream`: the collection, the
/// format and the parameters they sent, never a cell. A signed-out one reads only what's
/// public, and isn't recorded, so visitors can't fill the log.
async fn audit_stream(
    state: &AppState,
    access: &Access,
    client: &Client,
    c: &Collection,
    format: &str,
    params: Map<String, Value>,
) -> Result<(), ApiError> {
    let actor = match (access.key_id(), access.identity()) {
        (Some(key), _) => tachyon_db::audit::Actor::Key(key),
        (None, Some(who)) => tachyon_db::audit::Actor::User(who.user_id),
        (None, None) => return Ok(()),
    };
    let entry = tachyon_db::audit::Entry {
        actor,
        action: "export.stream",
        subject: Some(("collection", c.id)),
        client: Some(client.ip).filter(|ip| !ip.is_unspecified()),
        detail: json!({"collection": c.schema.slug, "format": format, "params": params}),
    };
    in_tx::<_, ApiError>(&state.pool, async |tx: &mut PgConnection| {
        tachyon_db::audit::write(tx, &entry).await?;
        Ok(End::Commit(()))
    })
    .await
}

/// The most an export job's parameters may hold: they're kept with its transfer.
const PARAMS_LIMIT: usize = 64 * 1024;

/// The job kind that writes an export's file.
pub(crate) const KIND: &str = "export";

/// An export's parameters sent as JSON, as a query string's `parse_query` nests them: every
/// number and `true`/`false` as the text a query would carry.
fn as_query(v: Value) -> Value {
    match v {
        Value::Object(o) => Value::Object(o.into_iter().map(|(k, v)| (k, as_query(v))).collect()),
        Value::Array(a) => Value::Array(a.into_iter().map(as_query).collect()),
        Value::Number(n) => Value::String(n.to_string()),
        Value::Bool(b) => Value::String(b.to_string()),
        v => v,
    }
}

/// `POST /api/{collection}/export` with `GET`'s parameters as a JSON object: checked as
/// `GET` checks them, then written to a transfer file by a job, as the caller and their
/// key may read the list page by page as it runs, and kept `[export] keep_days`, to
/// download from `GET /api/admin/transfers/{id}/file`. Answers 202 `{transfer}` with
/// `Location`; `counts.rows` says how many rows it wrote once it's done.
pub async fn post(
    State(state): State<AppState>,
    principal: Principal,
    client: Client,
    path: Result<Path<String>, PathRejection>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    let Some(created_by) = principal.identity().map(|i| i.user_id) else {
        return Err(ApiError::Unauthorized("Sign in first.".into()));
    };
    let actor = crate::jobs_api::actor(&principal)?;
    // A key's 403 before an unknown slug's 404, as `GET` and the list answer.
    Access::new(&state, principal.clone(), Reach::Nothing)
        .await?
        .scope(Action::Read, &slug)?;
    let c = crate::documents::collection(&state, &slug)?;
    let access = Access::new(&state, principal, Reach::From(&c)).await?;
    allowed(&c)?;
    access.permit(Action::Read, &c)?;
    if body.len() > PARAMS_LIMIT {
        return Err(ApiError::BodyTooLarge(format!(
            "An export's parameters are at most {PARAMS_LIMIT} bytes."
        )));
    }
    let options = match body.trim_ascii().is_empty() {
        true => json!({}),
        false => serde_json::from_slice::<Value>(&body)
            .map_err(|e| ApiError::BadRequest(format!("The body isn't JSON: {e}")))?,
    };
    let Value::Object(options) = as_query(options) else {
        return Err(ApiError::BadRequest(
            "Send the export's parameters as a JSON object.".into(),
        ));
    };
    // Kept as JSON, which Postgres refuses with a NUL in it.
    if crate::import::read::has_nul(&Value::Object(options.clone())) {
        return Err(ApiError::BadRequest(
            "The parameters hold a NUL character.".into(),
        ));
    }
    let (_, export) = export_params(options.clone(), &c, &access)?;
    crate::transfers::storage(&state)?;
    let most = i64::try_from(state.export.per_caller).unwrap_or(i64::MAX);
    let id = Uuid::now_v7();
    let key = format!("_transfers/{DEFAULT_TENANT}/{id}");
    let (_, ext) = media_type(export.format);
    let filename = format!("{slug}.{ext}");
    let new = NewTransfer {
        id,
        kind: "export",
        format: format_str(export.format),
        collection_id: Some(c.id),
        storage: state.import.storage_name(),
        key: &key,
        filename: &filename,
        size: 0,
        sha256: &[],
        created_by,
        key_id: access.key_id(),
    };
    let key_id = access.key_id();
    let options = Value::Object(options);
    // Counted, recorded, started and queued in one transaction, under a lock on the
    // creator's exports: two at once can't both pass the count, and one that fails leaves
    // no record behind to count against them.
    in_tx::<_, ApiError>(&state.pool, async |tx: &mut PgConnection| {
        if transfers::exports_under_way_in(tx, created_by).await? >= most {
            return Err(ApiError::TooManyRequests {
                detail: format!(
                    "You have {most} exports waiting or running already; wait for one to finish."
                ),
                retry_after: 30,
            });
        }
        transfers::insert(&mut *tx, &new).await?;
        if !transfers::begin_export_in(tx, id, &options).await? {
            return Err(ApiError::Internal("a new export wouldn't start".into()));
        }
        let t = transfers::get(&mut *tx, id)
            .await?
            .ok_or_else(|| ApiError::Internal("a new export went".into()))?;
        let job = NewJob {
            kind: KIND,
            document_id: None,
            collection_id: None,
            payload: json!({"transfer": id}),
            run_at: OffsetDateTime::now_utc(),
            dedupe_key: Some(format!("transfer:{id}")),
            created_by: Some(created_by),
            key_id,
            max_attempts: None,
        };
        let job = db_jobs::enqueue(tx, &job).await?;
        transfers::set_job_in(tx, id, job).await?;
        crate::transfers::audited(tx, actor, &client, "transfer.export", &t).await?;
        Ok(End::Commit(()))
    })
    .await?;
    let (status, Json(answer)) = crate::transfers::accepted(&state, &access, id).await?;
    let location = format!("/api/admin/transfers/{id}");
    Ok((status, [(LOCATION, location)], Json(answer)).into_response())
}

/// The export job: takes its transfer over and writes its file page by page, the
/// exporter's account, key and rights read again before each page, as an import's are
/// before each batch [M16], and its fence checked with each, so a cancel stops it. A run
/// that can't go on fails its transfer, saying why.
pub(crate) async fn run(state: &AppState, job: &Job) -> Result<(), JobError> {
    let id = job
        .payload
        .get("transfer")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<Uuid>().ok())
        .ok_or_else(|| JobError::permanent(Code::Invalid, "the job names no transfer"))?;
    // Imports' one slot, before its lease or transfer is touched: bulk work takes one
    // worker at a time, so publishes and media jobs always have the rest [M6].
    let Ok(_turn) = state.imports.0.clone().try_acquire_owned() else {
        return Err(JobError::Postpone {
            after: crate::import::WAIT_TURN,
        });
    };
    let leased = keep_leased(state, job, LEASE).await?;
    if leased.lost() {
        return Ok(());
    }
    if let Some(attempt) = transfers::take_over(&state.pool, id, "running").await? {
        let keep_days = i32::try_from(state.export.keep_days).unwrap_or(i32::MAX);
        if let Err(why) = write(state, id, attempt, &leased).await? {
            let plan = json!({"error": {"message": why, "line": null}});
            transfers::finish(
                &state.pool,
                id,
                attempt,
                "running",
                "failed",
                Some(&plan),
                keep_days,
            )
            .await?;
        }
    }
    drop(leased);
    in_tx::<_, JobError>(&state.pool, async |tx| {
        db_jobs::complete_in(tx, job).await?;
        Ok(End::Commit(()))
    })
    .await
}

/// Why an export fails, when its maker is gone or may no longer export.
const GONE: &str = "The account or key that made this export is gone.";

/// Writes transfer `id`'s export as run `attempt`, stores it and ends the transfer done;
/// the inner `Err` is why it can't, for the transfer to fail with. Stops, writing nothing
/// more, once its fence is lost (cancelled, or another run took it over).
async fn write(
    state: &AppState,
    id: Uuid,
    attempt: i32,
    leased: &crate::jobs::Leased,
) -> Result<Result<(), String>, JobError> {
    let fault = |e: ApiError| JobError::retry(Code::Fault, format!("{e:?}"));
    let Some(t) = transfers::get(&state.pool, id).await? else {
        return Ok(Ok(()));
    };
    let Some(c) = t.collection_id.and_then(|c| state.schemas.get_by_id(c)) else {
        return Ok(Err("The collection this exports is gone.".into()));
    };
    let options = match t.options.clone() {
        Some(Value::Object(o)) => o,
        _ => return Ok(Err("The export's parameters can't be read.".into())),
    };
    let storage = state.media.storages.get(&t.storage).ok_or_else(|| {
        JobError::permanent(
            Code::Storage,
            format!("storage `{}` isn't configured", t.storage),
        )
    })?;
    let spool = tachyon_media::spool_in(&state.media.temp_dir)
        .map_err(|e| JobError::retry(Code::Storage, format!("can't spool an export: {e}")))?;
    let mut out = tokio::fs::File::from_std(
        spool
            .reopen()
            .map_err(|e| JobError::retry(Code::Storage, e.to_string()))?,
    );
    let mut hash = sha2::Sha256::new();
    let mut size = 0u64;
    let mut pages: Option<Pages> = None;
    // What the first page was read with: every page must be read with the same.
    let mut made_with: Option<Vec<u8>> = None;
    loop {
        if leased.lost() {
            return Ok(Ok(()));
        }
        // The exporter as they are now [M16].
        let Some(who) = Principal::for_job(state, t.created_by, t.key_id)
            .await
            .map_err(fault)?
        else {
            return Ok(Err(GONE.into()));
        };
        let access = Access::new(state, who, Reach::From(&c))
            .await
            .map_err(fault)?;
        let Some(c) = state.schemas.get_by_id(c.id) else {
            return Ok(Err("The collection this exports is gone.".into()));
        };
        if !c.schema.export {
            return Ok(Err("This collection doesn't allow export any more.".into()));
        }
        if !may_export(&access, &c) {
            return Ok(Err(format!(
                "The account or key that made this export may no longer read {}.",
                c.schema.slug
            )));
        }
        let mut p = match export_params(options.clone(), &c, &access) {
            Ok((p, export)) => (p, export),
            Err(e) => return Ok(Err(problem_text(e))),
        };
        let now = rights(&access);
        match &made_with {
            None => made_with = Some(now),
            Some(first) if *first == now => {}
            Some(_) => {
                return Ok(Err("Access changed during the export; export again.".into()));
            }
        }
        let pages = match &mut pages {
            Some(pages) => {
                // Read as the caller's rights read now, from where it got to.
                pages.renew(&mut p.0);
                pages
            }
            None => pages.insert(Pages::new(state, c.clone(), p.0, p.1, &access)),
        };
        let bytes = match pages.next(&access).await {
            Ok(Some(bytes)) => bytes,
            Ok(None) => break,
            // A fault is worth another try; anything else is why the export can't go on.
            Err(e @ (ApiError::Internal(_) | ApiError::Unavailable(_) | ApiError::Busy { .. })) => {
                return Err(fault(e));
            }
            Err(e) => return Ok(Err(problem_text(e))),
        };
        hash.update(&bytes);
        size += bytes.len() as u64;
        let cap = state.import.max_file_size;
        if size > cap {
            return Ok(Err(format!(
                "This export is larger than {cap} bytes; narrow it with `where` or `limit`."
            )));
        }
        out.write_all(&bytes)
            .await
            .map_err(|e| JobError::retry(Code::Storage, format!("can't spool an export: {e}")))?;
        let progress = json!({"phase": "write", "read": pages.sent()});
        let fenced = in_tx::<_, JobError>(&state.pool, async |tx: &mut PgConnection| {
            let none = json!({});
            let fenced = transfers::fence_in(tx, id, attempt, &progress, &none);
            Ok(End::Commit(fenced.await?))
        })
        .await?;
        if !fenced {
            return Ok(Ok(()));
        }
    }
    out.flush()
        .await
        .map_err(|e| JobError::retry(Code::Storage, format!("can't spool an export: {e}")))?;
    let rows = pages.as_ref().map_or(0, Pages::sent);
    let (kind, _) = media_type(match t.format.as_str() {
        "json" => ExportFormat::Json,
        "ndjson" => ExportFormat::Ndjson,
        _ => ExportFormat::Csv,
    });
    storage
        .put_file(&t.key, spool.path(), kind)
        .await
        .map_err(|e| JobError::retry(Code::Storage, format!("can't store an export: {e}")))?;
    let keep_days = i32::try_from(state.export.keep_days).unwrap_or(i32::MAX);
    let size = i64::try_from(size).unwrap_or(i64::MAX);
    let sha256 = hash.finalize().to_vec();
    let counts = json!({"rows": rows});
    let made = transfers::Made {
        size,
        sha256: &sha256,
        counts: &counts,
        rights: made_with.as_deref().unwrap_or_default(),
    };
    if !transfers::finish_export(&state.pool, id, attempt, &made, keep_days).await? {
        // Cancelled as it ended: its file goes with it.
        if let Err(e) = storage.delete(&t.key).await {
            tracing::warn!(transfer = %id, "an export cancelled as it ended left its file for the sweep: {e}");
        }
    }
    Ok(Ok(()))
}

impl Pages {
    /// Takes `p`, read again as the exporter's rights read now, keeping where the export
    /// got to.
    fn renew(&mut self, p: &mut ListParams) {
        std::mem::swap(&mut self.p, p);
        self.p.after = p.after.take();
    }
}

fn problem_text(e: ApiError) -> String {
    let (_, p) = e.problem();
    p.get("detail")
        .and_then(Value::as_str)
        .unwrap_or("The export can't go on.")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::types::Json as Stored;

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

    /// Every cell of up to six characters drawn from quotes, triggers and plain text reads
    /// back, through an import's `unescape`, as it was before `escape_cell`.
    #[test]
    fn escape_and_unescape_are_inverses() {
        let alphabet = ['\'', '=', '+', '-', '@', '\t', '\r', 'x'];
        let mut cells = vec![String::new()];
        for _ in 0..6 {
            let longer: Vec<String> = cells
                .iter()
                .flat_map(|c| alphabet.iter().map(move |a| format!("{c}{a}")))
                .collect();
            cells.extend(longer);
        }
        cells.sort();
        cells.dedup();
        for cell in &cells {
            let escaped = escape_cell(cell);
            assert_eq!(
                crate::import::map::unescape(&escaped),
                cell,
                "{cell:?} as {escaped:?}"
            );
            let trigger = cell
                .trim_start_matches('\'')
                .starts_with(['=', '+', '-', '@', '\t', '\r']);
            assert_eq!(escaped.len() > cell.len(), trigger, "{cell:?}");
        }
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
        assert_eq!(names(&cols)[at - 2], "cover");
        let doc = json!({"cover": {"id": "m1", "url": "/api/media/file/a.png"},
                         "brand": {"id": "b1", "name": "=Acme"}});
        let row = cells(&cols, &doc, false);
        assert_eq!(row[at - 2], "m1", "a populated upload is still its id");
        assert_eq!(row[at - 1], "", "no title it can read");
        assert_eq!(row[at], "/api/media/file/a.png");
        let brand = names(&cols).iter().position(|n| *n == "brand").unwrap();
        assert_eq!(names(&cols)[brand + 1], "brand.title");
        assert_eq!(row[brand], "b1", "a populated link is still its id");
        assert_eq!(row[brand + 1], "'=Acme", "its title beside it, escaped");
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
            ("''=x", "'''=x"),
            ("'''-x", "''''-x"),
            ("''x", "''x"),
            ("'x", "'x"),
            ("x", "x"),
            ("", ""),
            ("a=b", "a=b"),
        ] {
            assert_eq!(escape_cell(cell), want, "{cell:?}");
        }
    }
}
