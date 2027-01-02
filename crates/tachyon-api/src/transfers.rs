//! Transfers (S2): a source file uploaded for import, or a file an export made, with its
//! record and ledger (`tachyon_db::transfers`), under `/api/admin/transfers`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::rejection::QueryRejection;
use axum::extract::{Path, Query, Request, State};
use axum::http::StatusCode;
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use futures_util::StreamExt as _;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use tachyon_core::FieldError;
use tachyon_core::auth::Action;
use tachyon_core::uploads::content_disposition;
use tachyon_db::audit::{self, Actor, Entry};
use tachyon_db::transfers::{self, LedgerRow, ListFilter, NewTransfer, Transfer};
use tachyon_db::{DEFAULT_TENANT, End, in_tx};
use tachyon_media::storage::{Storage, Storages};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::access::{Access, Reach};
use crate::auth::client::Client;
use crate::auth::principal::Principal;
use crate::export::escape_cell;
use crate::import::map::{Options, mapping};
use crate::import::plan::check_options;
use crate::import::read::{self, Format};
use crate::import::{self, Pass};
use crate::names::{Named, names};
use crate::uploads::{Incoming, UploadBody};
use crate::{ApiError, AppState, ImportConfig};
use tachyon_db::collections::Collection;

/// Refuses `[import]` settings the server can't serve: a `batch_rows` outside 50 to 500,
/// or a `storage` that isn't configured.
pub(crate) fn check_config(c: &ImportConfig, storages: &Storages) -> Result<(), String> {
    if !ImportConfig::BATCH_ROWS.contains(&c.batch_rows) {
        return Err(format!(
            "import.batch_rows is {}; it has to be 50 to 500",
            c.batch_rows
        ));
    }
    let Some(storage) = storages.get(c.storage_name()) else {
        return Err(format!(
            "import.storage is `{}`, which isn't a configured storage",
            c.storage_name()
        ));
    };
    if storage.config().public_url.is_some() {
        tracing::warn!(
            storage = c.storage_name(),
            "uploads for import will be refused with 503: their storage has a public_url, so its files are public; set [import] storage to one without"
        );
    }
    Ok(())
}

/// `POST /api/admin/transfers` query: the collection a CSV or JSON file goes into, none
/// for a WordPress export, and `kind`, which is `import` when sent.
#[derive(Debug, Deserialize)]
pub struct UploadQuery {
    collection: Option<String>,
    kind: Option<String>,
}

/// `POST /api/admin/transfers`: a source file, as a multipart `file` part, stored for an
/// import into `collection`. Rights are checked before a byte is spooled: `create` on the
/// collection, or an Admin (unscoped) for a WordPress export. The body may run to `[import]
/// max_file_size` and the uploads time limit. Answers 201 `{id, format, size, preview}`.
pub async fn upload(
    State(state): State<AppState>,
    principal: Principal,
    query: Result<Query<UploadQuery>, QueryRejection>,
    req: Request,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let Some(identity) = principal.identity() else {
        return Err(ApiError::Unauthorized("Sign in first.".into()));
    };
    let created_by = identity.user_id;
    let Query(q) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    if q.kind.as_deref().is_some_and(|k| k != "import") {
        return Err(ApiError::BadRequest(
            "`kind` is `import`; an export is made by its collection's export route".into(),
        ));
    }
    let c = match &q.collection {
        Some(slug) => Some(crate::documents::collection(&state, slug)?),
        None => None,
    };
    let reach = c.as_deref().map_or(Reach::Nothing, Reach::From);
    let access = Access::new(&state, principal, reach).await?;
    match &c {
        Some(c) => {
            if !import::may_import(&access, c, None) {
                return Err(access.refuse());
            }
            import::allowed(c)?;
        }
        None if !access.unscoped_admin() => {
            return Err(ApiError::Forbidden(
                "Only an Admin can import a WordPress export.".into(),
            ));
        }
        None => {}
    }
    storage(&state)?;
    let cap = state.import.max_file_size;
    let body = UploadBody::read(req, Some(cap), &state.media.temp_dir)
        .await
        .map_err(|e| match e {
            ApiError::BodyTooLarge(_) => {
                ApiError::BodyTooLarge(format!("This file is larger than {cap} bytes."))
            }
            e => e,
        })?;
    let UploadBody::Upload {
        file: Incoming::Spooled(spool),
        ..
    } = body
    else {
        return Err(ApiError::BadRequest(
            "Send the file as a multipart `file` part.".into(),
        ));
    };
    let (path, head, into) = (
        spool.file.path().to_owned(),
        spool.head.clone(),
        c.is_some(),
    );
    let inspected = tokio::task::spawn_blocking(move || {
        let (format, gzip) = read::sniff(&head)?;
        let refuse = |message: &str| {
            Err(ApiError::Validation(vec![FieldError {
                path: "file".into(),
                message: message.into(),
            }]))
        };
        match (format, into) {
            (Format::Wxr, _) => return refuse("WordPress import isn't available yet."),
            (_, false) => return refuse("Choose a collection to import a CSV or JSON file into."),
            _ => {}
        }
        if gzip {
            read::check_gzip(&path, cap)?;
        }
        Ok::<_, ApiError>((format, read::preview(&path, format, gzip, None)?))
    });
    let (format, preview) = inspected
        .await
        .map_err(|e| ApiError::Internal(format!("a preview failed: {e}")))??;
    let into = c.as_ref().map(|c| c.id);
    let id = keep_file(&state, &spool, format, into, created_by, access.key_id()).await?;
    let size = spool.len;
    let answer = json!({"id": id, "format": format.as_str(), "size": size, "preview": preview});
    Ok((StatusCode::CREATED, Json(answer)))
}

/// Records spooled file `spool` as an import transfer of `format` into collection `into`,
/// made by `created_by` with key `key_id`, and stores it: its id. Recorded before it's
/// stored, expiring in an hour, so a request cut off in between leaves a record the next
/// sweep after that deletes, file and all, where the other way round would leave a file
/// nothing names; kept `keep_days` once stored.
async fn keep_file(
    state: &AppState,
    spool: &tachyon_media::fetch::Spool,
    format: Format,
    into: Option<Uuid>,
    created_by: Uuid,
    key_id: Option<Uuid>,
) -> Result<Uuid, ApiError> {
    let storage = storage(state)?;
    let id = Uuid::now_v7();
    let key = format!("_transfers/{DEFAULT_TENANT}/{id}");
    let sha256 = spool
        .sha256
        .as_deref()
        .and_then(|h| hex::decode(h).ok())
        .unwrap_or_default();
    let new = NewTransfer {
        id,
        kind: "import",
        format: format.as_str(),
        collection_id: into,
        storage: state.import.storage_name(),
        key: &key,
        filename: spool.name.as_str(),
        size: i64::try_from(spool.len).unwrap_or(i64::MAX),
        sha256: &sha256,
        created_by,
        key_id,
    };
    transfers::insert(&state.pool, &new).await?;
    if let Err(e) = storage
        .put_file(&key, spool.file.path(), "application/octet-stream")
        .await
    {
        if let Err(error) = remove(state, id).await {
            tracing::warn!(?error, transfer = %id, "couldn't delete a transfer whose file wasn't stored; the sweep will");
        }
        return Err(ApiError::Unavailable(format!(
            "can't store a transfer: {e}"
        )));
    }
    let keep_days = i32::try_from(state.import.keep_days).unwrap_or(i32::MAX);
    transfers::keep(&state.pool, id, keep_days).await?;
    Ok(id)
}

/// The storage transfer files go to, refused when browsers can read it straight from the
/// bucket (`public_url`): a transfer file is read only through these routes.
pub(crate) fn storage(state: &AppState) -> Result<Arc<Storage>, ApiError> {
    let name = state.import.storage_name();
    let storage = state
        .media
        .storages
        .get(name)
        .ok_or_else(|| ApiError::Internal(format!("storage `{name}` isn't configured")))?;
    if storage.config().public_url.is_some() {
        return Err(ApiError::Unavailable(format!(
            "Imports can't be kept in storage `{name}`: it has a public_url, so its files are public. Set [import] storage to one without."
        )));
    }
    Ok(storage.clone())
}

/// Transfer `id`, if the caller may see it, with the caller's `Access` judged against its
/// collection: an Admin, whose key needs its scope on the transfer's collection (`write`
/// for an import, `read` for an export, `admin` for one with no collection, or whose
/// collection is gone) [M16]; or its creator while they may still do what made it, as
/// their role and key say now: `create` on the collection for an import, `read` for an
/// export. To anyone else it's missing, as one that isn't there.
async fn visible(
    state: &AppState,
    principal: Principal,
    id: &str,
) -> Result<(Transfer, Access), ApiError> {
    let Some(user) = principal.identity().map(|i| i.user_id) else {
        return Err(ApiError::Unauthorized("Sign in first.".into()));
    };
    let id: Uuid = id.parse().map_err(|_| ApiError::NotFound)?;
    let t = transfers::get(&state.pool, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let c = t.collection_id.and_then(|id| state.schemas.get_by_id(id));
    let reach = c.as_deref().map_or(Reach::Nothing, Reach::From);
    let access = Access::new(state, principal, reach).await?;
    let admin = access.caller().admin && key_reaches(&access, &t, c.as_deref());
    let creator = t.created_by == user && c.is_some_and(|c| still_may(&access, &t, &c));
    match admin || creator {
        true => Ok((t, access)),
        false => Err(ApiError::NotFound),
    }
}

/// Whether a key's scopes reach transfer `t` of collection `c` (see `visible`); anyone
/// else's do.
fn key_reaches(access: &Access, t: &Transfer, c: Option<&Collection>) -> bool {
    match c {
        Some(c) if t.kind == "import" => {
            import::key_may_import(access, &c.schema.slug, import::mode_of(t))
        }
        Some(c) => access.scope(action_of(&t.kind), &c.schema.slug).is_ok(),
        None => access.scope(Action::Schemas, "").is_ok(),
    }
}

/// What making a transfer of `kind` takes on its collection.
fn action_of(kind: &str) -> Action {
    match kind {
        "export" => Action::Read,
        _ => Action::Create,
    }
}

/// Whether the caller may still do on `c` what transfer `t` does: import in its mode
/// (`import::may_import`), or read some of it for an export, a key's scope included.
fn still_may(access: &Access, t: &Transfer, c: &Collection) -> bool {
    match action_of(&t.kind) {
        Action::Create => import::may_import(access, c, import::mode_of(t)),
        action => access.permits_any(action, c),
    }
}

/// A transfer as the routes answer it, `names` naming its creator.
fn transfer_json(state: &AppState, t: &Transfer, names: &HashMap<Uuid, Named>) -> Value {
    let at = |t: Option<OffsetDateTime>| t.and_then(|t| t.format(&Rfc3339).ok());
    let collection = t
        .collection_id
        .and_then(|id| state.schemas.get_by_id(id))
        .map(|c| c.schema.slug.clone());
    let mut progress = match &t.progress {
        Value::Object(p) => p.clone(),
        _ => Map::new(),
    };
    progress.insert("size".into(), t.size.into());
    json!({
        "id": t.id,
        "kind": t.kind,
        "format": t.format,
        "collection": collection,
        "state": t.state,
        "filename": t.filename,
        "size": t.size,
        "options": t.options,
        "plan": t.plan,
        "counts": t.counts,
        "progress": progress,
        "createdBy": t.created_by,
        "createdByName": names.get(&t.created_by).and_then(|n| n.name.clone()),
        "createdAt": at(Some(t.created_at)),
        "startedAt": at(t.started_at),
        "finishedAt": at(t.finished_at),
        "expiresAt": at(t.expires_at),
    })
}

fn page_of(page: Option<i64>, limit: Option<i64>, most: i64) -> Result<(i64, i64), ApiError> {
    let page = page.unwrap_or(1);
    let limit = limit.unwrap_or(most);
    if page < 1 {
        return Err(ApiError::BadRequest("`page` starts at 1".into()));
    }
    if !(1..=most).contains(&limit) {
        return Err(ApiError::BadRequest(format!("`limit` is 1 to {most}")));
    }
    Ok((page, limit))
}

#[derive(Debug, Deserialize)]
pub struct ListQuery {
    kind: Option<String>,
    state: Option<String>,
    collection: Option<String>,
    page: Option<i64>,
    limit: Option<i64>,
}

/// `GET /api/admin/transfers?kind&state&collection&page&limit`: the caller's transfers,
/// newest first (an Admin's: everyone's), each with its creator's name; a key's only where
/// its scopes reach (`visible`).
pub async fn list(
    State(state): State<AppState>,
    principal: Principal,
    query: Result<Query<ListQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Some(user) = principal.identity().map(|i| i.user_id) else {
        return Err(ApiError::Unauthorized("Sign in first.".into()));
    };
    let Query(q) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let (page, limit) = page_of(q.page, q.limit, 100)?;
    one_of("kind", q.kind.as_deref(), &["import", "export"])?;
    one_of("state", q.state.as_deref(), STATES)?;
    let access = Access::new(&state, principal, Reach::EveryRule).await?;
    let admin = access.caller().admin;
    let all = state.schemas.all();
    // Where the caller's transfers stay theirs to see (`visible`).
    let reached = |action: Action| -> Vec<Uuid> {
        all.iter()
            .filter(|c| match (admin, action) {
                (true, _) => access.scope(action, &c.schema.slug).is_ok(),
                (false, Action::Create) => access.may_create(c),
                (false, Action::Update) => {
                    access.allows(Action::Update, c) != tachyon_core::access::Compiled::Deny
                }
                (false, _) => access.permits_any(action, c),
            })
            .map(|c| c.id)
            .collect()
    };
    let filter = ListFilter {
        created_by: (!admin).then_some(user),
        kind: q.kind,
        state: q.state,
        // One that doesn't exist matches nothing.
        collection_id: q
            .collection
            .map(|slug| state.schemas.get(&slug).map_or(Uuid::nil(), |c| c.id)),
        scoped: !admin || access.scope(Action::Schemas, "").is_err(),
        // Each import judged by its own mode, as `visible` judges it.
        imports: reached(Action::Create),
        import_updates: reached(Action::Update),
        exports: reached(Action::Read),
    };
    let (rows, total) = transfers::list(&state.pool, &filter, page, limit).await?;
    let creators: Vec<Uuid> = rows.iter().map(|t| t.created_by).collect();
    let names = names(&state, &access, &creators).await?;
    let docs: Vec<Value> = rows
        .iter()
        .map(|t| transfer_json(&state, t, &names))
        .collect();
    let more = (page - 1) * limit + (rows.len() as i64) < total;
    Ok(Json(json!({
        "docs": docs,
        "totalDocs": total,
        "page": page,
        "limit": limit,
        "hasNextPage": more,
    })))
}

/// `GET /api/admin/transfers/{id}`.
pub async fn get_one(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (t, access) = visible(&state, principal, &id).await?;
    let names = names(&state, &access, &[t.created_by]).await?;
    Ok(Json(transfer_json(&state, &t, &names)))
}

#[derive(Debug, Deserialize)]
pub struct RowsQuery {
    outcome: Option<String>,
    pass: Option<String>,
    page: Option<i64>,
    limit: Option<i64>,
}

/// The pass a transfer's rows are read from unless `pass` names one: its dry run's until it
/// runs for real.
fn pass_of(t: &Transfer, pass: Option<String>) -> Result<String, ApiError> {
    match pass.as_deref() {
        Some("dry" | "real") => Ok(pass.unwrap_or_default()),
        Some(_) => Err(ApiError::BadRequest("`pass` is `dry` or `real`".into())),
        None if matches!(t.state.as_str(), "uploaded" | "dry_running" | "reviewed") => {
            Ok("dry".into())
        }
        None => Ok("real".into()),
    }
}

/// A transfer's states, and a ledger row's outcomes, as the database holds them.
const STATES: &[&str] = &[
    "uploaded",
    "dry_running",
    "reviewed",
    "running",
    "paused",
    "done",
    "failed",
    "cancelled",
];
const OUTCOMES: &[&str] = &[
    "created",
    "updated",
    "unchanged",
    "kept",
    "skipped",
    "failed",
    "would_create",
    "would_update",
];

/// 400 unless `value`, when sent, is one of `allowed`: a filter only ever names one, and
/// anything else (a NUL included, which Postgres refuses) is the caller's mistake.
fn one_of(name: &str, value: Option<&str>, allowed: &[&str]) -> Result<(), ApiError> {
    match value {
        Some(v) if !allowed.contains(&v) => Err(ApiError::BadRequest(format!(
            "`{name}` is one of {}",
            allowed.join(", ")
        ))),
        _ => Ok(()),
    }
}

/// The most of a message a report carries: a cell value quoted in it is cut to this.
const MESSAGE_CHARS: usize = 200;

fn cut(s: &str) -> String {
    s.chars().take(MESSAGE_CHARS).collect()
}

/// A ledger row's notes with each message cut to `MESSAGE_CHARS`.
fn notes_cut(notes: &Option<Value>) -> Option<Value> {
    let mut notes = notes.clone()?;
    for note in notes.as_array_mut().into_iter().flatten() {
        if let Some(Value::String(m)) = note.get_mut("message") {
            *m = cut(m);
        }
    }
    Some(notes)
}

/// `GET /api/admin/transfers/{id}/rows?outcome&pass&page&limit`: ledger rows in source
/// order, at most 100 a page.
pub async fn rows(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<String>,
    query: Result<Query<RowsQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let (t, _) = visible(&state, principal, &id).await?;
    let Query(q) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let (page, limit) = page_of(q.page, q.limit, 100)?;
    let pass = pass_of(&t, q.pass)?;
    one_of("outcome", q.outcome.as_deref(), OUTCOMES)?;
    let (rows, total) =
        transfers::rows(&state.pool, t.id, &pass, q.outcome.as_deref(), page, limit).await?;
    let docs: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "phase": r.phase,
                "seq": r.seq,
                "line": r.line,
                "key": r.source_key.as_deref().map(cut),
                "outcome": r.outcome,
                "collection": r.collection_id
                    .and_then(|id| state.schemas.get_by_id(id))
                    .map(|c| c.schema.slug.clone()),
                "document": r.document_id,
                "notes": notes_cut(&r.notes),
            })
        })
        .collect();
    let more = (page - 1) * limit + (rows.len() as i64) < total;
    Ok(Json(json!({
        "docs": docs,
        "totalDocs": total,
        "page": page,
        "limit": limit,
        "hasNextPage": more,
    })))
}

/// Ledger rows a report reads at a time.
const REPORT_PAGE: i64 = 1_000;

/// `rows` as report lines: `line,key,outcome,document,field,message`, one per error a row
/// has (one with no field and message when it has none), every text through
/// `escape_cell` so a spreadsheet runs none as a formula.
fn report_lines(rows: &[LedgerRow]) -> Result<Vec<u8>, csv::Error> {
    let mut out = csv::Writer::from_writer(Vec::new());
    for r in rows {
        let (line, document) = (
            r.line.map(|l| l.to_string()).unwrap_or_default(),
            r.document_id.map(|d| d.to_string()).unwrap_or_default(),
        );
        let key = cut(r.source_key.as_deref().unwrap_or_default());
        let errors: Vec<(String, String)> = r
            .notes
            .as_ref()
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|n| {
                let message = n.get("message")?.as_str()?;
                let path = n.get("path").and_then(Value::as_str).unwrap_or_default();
                Some((path.to_owned(), cut(message)))
            })
            .collect();
        let errors = match errors.is_empty() {
            true => vec![(String::new(), String::new())],
            false => errors,
        };
        for (field, message) in &errors {
            out.write_record([
                line.as_str(),
                &escape_cell(&key),
                &escape_cell(&r.outcome),
                &document,
                &escape_cell(field),
                &escape_cell(message),
            ])?;
        }
    }
    out.into_inner().map_err(|e| e.into_error().into())
}

/// `GET /api/admin/transfers/{id}/report.csv?outcome&pass`: the ledger as CSV, streamed a
/// page at a time. A read that fails midway cuts the answer off, so a partial report never
/// passes for a whole one.
pub async fn report(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<String>,
    query: Result<Query<RowsQuery>, QueryRejection>,
) -> Result<Response, ApiError> {
    let (t, _) = visible(&state, principal, &id).await?;
    let Query(q) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let pass = pass_of(&t, q.pass)?;
    one_of("outcome", q.outcome.as_deref(), OUTCOMES)?;
    let header = Bytes::from_static(b"line,key,outcome,document,field,message\r\n");
    // The cursor is the last row sent, `(seq, phase)`; `None` once the ledger's read.
    let start: Option<Option<(i32, String)>> = Some(None);
    let pages = futures_util::stream::try_unfold(start, move |cursor| {
        let (state, pass, outcome) = (state.clone(), pass.clone(), q.outcome.clone());
        async move {
            let Some(after) = cursor else {
                return Ok(None);
            };
            let after = after.as_ref().map(|(seq, phase)| (*seq, phase.as_str()));
            let rows = transfers::rows_after(
                &state.pool,
                t.id,
                &pass,
                outcome.as_deref(),
                after,
                REPORT_PAGE,
            )
            .await
            .map_err(std::io::Error::other)?;
            let next = match rows.last() {
                Some(r) if rows.len() as i64 == REPORT_PAGE => Some(Some((r.seq, r.phase.clone()))),
                _ => None,
            };
            let bytes = report_lines(&rows).map_err(std::io::Error::other)?;
            Ok::<_, std::io::Error>(Some((Bytes::from(bytes), next)))
        }
    });
    let body = futures_util::stream::once(async { Ok(header) }).chain(pages);
    let name = format!("{}-report.csv", t.id);
    Ok((
        [
            (CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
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

/// `GET /api/admin/transfers/{id}/file`: the stored file, as a download; an export's only
/// while its collection allows export.
pub async fn file(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let (t, access) = visible(&state, principal, &id).await?;
    // An export's file holds the collection's documents: none leaves once it's turned
    // off, or its collection is gone, nor before its run is done (what's stored may be an
    // earlier attempt's).
    if t.kind == "export" {
        let Some(c) = t.collection_id.and_then(|c| state.schemas.get_by_id(c)) else {
            return Err(
                ApiError::Conflict("The collection this exported is gone.".into()).coded("gone"),
            );
        };
        crate::export::allowed(&c)?;
        if t.state != "done" {
            return Err(ApiError::Conflict("This export isn't done yet.".into()).coded("not_done"));
        }
        crate::export::still_fresh(&state, &t, &c, &access).await?;
    }
    let storage = state.media.storages.get(&t.storage).ok_or_else(|| {
        ApiError::Unavailable(format!("storage `{}` isn't configured", t.storage))
    })?;
    let got = match storage.get_range(&t.key, None).await {
        Ok(got) => got,
        Err(e) if e.is_not_found() => return Err(ApiError::NotFound),
        Err(e) => return Err(ApiError::Unavailable(format!("can't read a transfer: {e}"))),
    };
    Ok((
        [
            (CONTENT_TYPE, "application/octet-stream".to_owned()),
            (
                CONTENT_DISPOSITION,
                content_disposition("attachment", &t.filename),
            ),
            (CACHE_CONTROL, "private, no-store".to_owned()),
            (CONTENT_LENGTH, t.size.to_string()),
        ],
        Body::from_stream(got.into_stream()),
    )
        .into_response())
}

/// `DELETE /api/admin/transfers/{id}`: the transfer, its ledger and its files. One running
/// (or dry-running) is a 409 `running`: cancel it first.
pub async fn delete(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let (t, _) = visible(&state, principal, &id).await?;
    match remove(&state, t.id).await? {
        true => Ok(StatusCode::NO_CONTENT),
        false => Err(running()),
    }
}

/// 409 `changed`: what a run would do is no longer what its dry run checked.
fn changed(message: &str) -> ApiError {
    ApiError::Conflict(message.into()).coded("changed")
}

/// `POST /api/admin/transfers/{id}/dry-run` with the import's options: checks them against
/// the collection and the file's columns, keeps them, and queues the dry run, whose batches
/// write through the write core as the transfer's creator and always roll back [M16].
/// Answers 202 `{transfer}`.
pub async fn dry_run(
    State(state): State<AppState>,
    principal: Principal,
    client: Client,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let caller = principal.identity().map(|i| i.user_id);
    let actor = crate::jobs_api::actor(&principal);
    let (t, access) = visible(&state, principal, &id).await?;
    let actor = actor?;
    import_only(&t)?;
    if t.kind != "import" || t.format == Format::Wxr.as_str() {
        return Err(ApiError::BadRequest(
            "Only a CSV or JSON import has a dry run here.".into(),
        ));
    }
    let mut options = options_of(serde_json::from_slice(&body), None)?;
    let c = crate::documents::collection(&state, &options.collection)?;
    if !import::may_import(&access, &c, Some(options.mode)) {
        return Err(access.refuse());
    }
    import::allowed(&c)?;
    if t.collection_id != Some(c.id) {
        return Err(ApiError::Validation(vec![FieldError {
            path: "collection".into(),
            message: "This file was uploaded for another collection.".into(),
        }]));
    }
    let columns;
    (columns, options.delimiter) = import::stored_columns(&state, &t, options.delimiter).await?;
    let (stored, plan) = judge(&state, &c, &options, &columns)?;
    let by = caller.unwrap_or(t.created_by);
    let key = access.key_id();
    let started = in_tx::<_, ApiError>(&state.pool, async |tx: &mut PgConnection| {
        if !transfers::begin_dry_in(tx, t.id, &stored, &plan).await? {
            return Ok(End::Rollback(false));
        }
        import::queue(tx, &t, Pass::Dry, by, key).await?;
        audited(tx, actor, &client, "transfer.dry_run", &t).await?;
        Ok(End::Commit(true))
    })
    .await?;
    if !started {
        if transfers::undoing(&state.pool, t.id).await? {
            return Err(undoing());
        }
        return Err(match t.state.as_str() {
            "running" | "dry_running" => running(),
            _ => ApiError::Conflict("This import has run; resume it instead.".into()).coded("ran"),
        });
    }
    accepted(&state, &access, t.id).await
}

/// An import's options from a body: 400 when they can't be read, hold a NUL character, or
/// name a delimiter that isn't `,`, `;` or tab. `collection` is `into`'s when they leave it out.
fn options_of(
    body: Result<Value, serde_json::Error>,
    into: Option<&str>,
) -> Result<Options, ApiError> {
    let bad = |e: String| ApiError::BadRequest(format!("The options can't be read: {e}"));
    let mut body = body.map_err(|e| bad(e.to_string()))?;
    // Options are stored as JSON, which Postgres refuses with a NUL in it.
    if read::has_nul(&body) {
        return Err(bad("they hold a NUL character".into()));
    }
    if let (Some(slug), Value::Object(o)) = (into, &mut body) {
        o.entry("collection").or_insert_with(|| slug.into());
    }
    let options: Options = serde_json::from_value(body).map_err(|e| bad(e.to_string()))?;
    if options
        .delimiter
        .is_some_and(|d| !matches!(d, ',' | ';' | '\t'))
    {
        return Err(ApiError::BadRequest(
            "`delimiter` is `,`, `;` or a tab.".into(),
        ));
    }
    Ok(options)
}

/// Judges `options` against collection `c` and a file's `columns` (422 with what's wrong),
/// and answers them as a transfer keeps them, with the plan a run is judged against.
fn judge(
    state: &AppState,
    c: &Collection,
    options: &Options,
    columns: &[String],
) -> Result<(Value, Value), ApiError> {
    check_options(c, options).map_err(ApiError::Validation)?;
    let m = mapping(c, columns, &options.map, state.allow_id_on_create)
        .map_err(ApiError::Validation)?;
    if let Some(f) = &options.match_field
        && !m
            .columns
            .iter()
            .any(|(_, p)| p.as_ref().is_some_and(|p| p.dotted() == *f))
    {
        return Err(ApiError::Validation(vec![FieldError {
            path: "matchField".into(),
            message: format!("No column goes to {f}, so rows can't be matched."),
        }]));
    }
    let stored = serde_json::to_value(options).map_err(|e| ApiError::Internal(e.to_string()))?;
    // Where each column goes, for a paused run's resume to be judged against, whether or
    // not a dry run came first.
    let mut plan = import::schema_versions(c);
    plan["columns"] = json!(import::mapped(&m));
    Ok((stored, plan))
}

/// `POST /api/{collection}/import` query.
#[derive(Debug, Deserialize)]
pub struct ImportQuery {
    #[serde(rename = "dryRun")]
    dry_run: Option<bool>,
}

/// `POST /api/{collection}/import` (#239), the one-shot form: a multipart `file` with its
/// options in `_data`, or JSON `{rows: [...], options}` up to `JSON_LIMIT`. Checked as a dry
/// run's options are, it makes a transfer and queues its real run, or only its dry run with
/// `?dryRun=true`, as the same engine runs any import, and waits up to 10 s. One of at most
/// `inline_rows` rows that finished answers 200 `{transfer, counts, problems}`; anything
/// else 202 `{transfer}` with `Location` [M16].
pub async fn import_rows(
    State(state): State<AppState>,
    principal: Principal,
    Path(slug): Path<String>,
    query: Result<Query<ImportQuery>, QueryRejection>,
    req: Request,
) -> Result<Response, ApiError> {
    let Some(created_by) = principal.identity().map(|i| i.user_id) else {
        return Err(ApiError::Unauthorized("Sign in first.".into()));
    };
    let Query(q) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let dry = q.dry_run.unwrap_or(false);
    let c = crate::documents::collection(&state, &slug)?;
    let access = Access::new(&state, principal, Reach::From(&c)).await?;
    if !import::may_import(&access, &c, None) {
        return Err(access.refuse());
    }
    import::allowed(&c)?;
    storage(&state)?;
    let (spool, options) = match crate::uploads::is_multipart(req.headers()) {
        true => {
            let cap = state.import.max_file_size;
            match UploadBody::read(req, Some(cap), &state.media.temp_dir).await? {
                UploadBody::Upload {
                    file: Incoming::Spooled(spool),
                    payload,
                } => (spool, payload),
                _ => {
                    return Err(ApiError::BadRequest(
                        "Send the file as a multipart `file` part, its options as `_data`.".into(),
                    ));
                }
            }
        }
        false => rows_spool(&state, req).await?,
    };
    let mut options = options_of(Ok(options), Some(&slug))?;
    if !import::may_import(&access, &c, Some(options.mode)) {
        return Err(access.refuse());
    }
    if options.collection != slug {
        return Err(ApiError::Validation(vec![FieldError {
            path: "collection".into(),
            message: format!("These rows go into {slug}."),
        }]));
    }
    let (path, head, cap) = (
        spool.file.path().to_owned(),
        spool.head.clone(),
        state.import.max_file_size,
    );
    let asked = read::delimiter_byte(options.delimiter);
    let (format, (columns, delimiter)) = tokio::task::spawn_blocking(move || {
        let (format, gzip) = read::sniff(&head)?;
        if format == Format::Wxr {
            return Err(ApiError::Validation(vec![FieldError {
                path: "file".into(),
                message: "A WordPress export is imported from Tools, not into a collection.".into(),
            }]));
        }
        if gzip {
            read::check_gzip(&path, cap)?;
        }
        let preview = read::preview(&path, format, gzip, asked)?;
        Ok::<_, ApiError>((format, read::columns_in(&preview)))
    })
    .await
    .map_err(|e| ApiError::Internal(format!("a preview failed: {e}")))??;
    options.delimiter = delimiter;
    let (stored, plan) = judge(&state, &c, &options, &columns)?;
    let key = access.key_id();
    let id = keep_file(&state, &spool, format, Some(c.id), created_by, key).await?;
    let t = transfers::get(&state.pool, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let pass = match dry {
        true => Pass::Dry,
        false => Pass::Real,
    };
    let started = in_tx::<_, ApiError>(&state.pool, async |tx: &mut PgConnection| {
        let begun = match pass {
            Pass::Dry => transfers::begin_dry_in(tx, id, &stored, &plan).await?,
            Pass::Real => transfers::begin_direct_in(tx, id, &stored, &plan).await?,
        };
        if begun {
            import::queue(tx, &t, pass, created_by, key).await?;
        }
        Ok(End::Commit(begun))
    })
    .await?;
    if !started {
        return Err(ApiError::Internal("a new transfer wouldn't start".into()));
    }
    let deadline = tokio::time::Instant::now() + state.import.one_shot_wait;
    let t = loop {
        let t = transfers::get(&state.pool, id)
            .await?
            .ok_or(ApiError::NotFound)?;
        let running = matches!(t.state.as_str(), "running" | "dry_running");
        if !running || tokio::time::Instant::now() >= deadline {
            break t;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let names = names(&state, &access, &[t.created_by]).await?;
    let transfer = transfer_json(&state, &t, &names);
    let read = t.progress.get("read").and_then(Value::as_u64).unwrap_or(0);
    let inline = u64::try_from(state.import.inline_rows).unwrap_or(u64::MAX);
    let finished = matches!(t.state.as_str(), "done" | "reviewed");
    if !finished || read > inline {
        let location = format!("/api/admin/transfers/{id}");
        return Ok((
            StatusCode::ACCEPTED,
            [(axum::http::header::LOCATION, location)],
            Json(json!({"transfer": transfer})),
        )
            .into_response());
    }
    let counts = match pass {
        Pass::Dry => t.plan.as_ref().map_or(Value::Null, |p| p["counts"].clone()),
        Pass::Real => t.counts.clone(),
    };
    let limit = i64::try_from(state.import.inline_rows.max(1)).unwrap_or(i64::MAX);
    let (failed, _) =
        transfers::rows(&state.pool, id, pass.as_str(), Some("failed"), 1, limit).await?;
    let problems: Vec<Value> = failed
        .iter()
        .map(|r| {
            json!({"line": r.line, "key": r.source_key.as_deref().map(cut), "notes": notes_cut(&r.notes)})
        })
        .collect();
    Ok(Json(json!({"transfer": transfer, "counts": counts, "problems": problems})).into_response())
}

/// A JSON body's `rows`, spooled as a JSON array file, and its `options` (`{}` without).
async fn rows_spool(
    state: &AppState,
    req: Request,
) -> Result<(tachyon_media::fetch::Spool, Value), ApiError> {
    let limit = crate::documents::JSON_LIMIT;
    let bytes = axum::body::to_bytes(req.into_body(), limit)
        .await
        .map_err(|_| {
            ApiError::BodyTooLarge(format!(
                "A JSON import is at most {limit} bytes; upload a file instead."
            ))
        })?;
    let mut body: Value = serde_json::from_slice(&bytes)
        .map_err(|e| ApiError::BadRequest(format!("The body isn't JSON: {e}")))?;
    let Some(rows) = body
        .get_mut("rows")
        .map(Value::take)
        .filter(Value::is_array)
    else {
        return Err(ApiError::Validation(vec![FieldError {
            path: "rows".into(),
            message: "Send the rows as a JSON array.".into(),
        }]));
    };
    let options = body
        .get_mut("options")
        .map(Value::take)
        .unwrap_or_else(|| json!({}));
    let bytes = serde_json::to_vec(&rows).map_err(|e| ApiError::Internal(e.to_string()))?;
    let dir = state.media.temp_dir.clone();
    let spool = tokio::task::spawn_blocking(move || {
        let mut file = tachyon_media::spool_in(&dir)?;
        std::io::Write::write_all(&mut file, &bytes)?;
        Ok::<_, std::io::Error>(tachyon_media::fetch::Spool {
            len: bytes.len() as u64,
            head: bytes[..bytes.len().min(tachyon_media::fetch::HEAD)].to_vec(),
            name: "rows.json".into(),
            sha256: Some(tachyon_media::sha256_hex(&bytes)),
            file,
        })
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?
    .map_err(|e| ApiError::Internal(format!("can't spool an import: {e}")))?;
    Ok((spool, options))
}

/// 202 `{transfer}` with transfer `id` as it is now.
pub(crate) async fn accepted(
    state: &AppState,
    access: &Access,
    id: Uuid,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let t = transfers::get(&state.pool, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let names = names(state, access, &[t.created_by]).await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"transfer": transfer_json(state, &t, &names)})),
    ))
}

/// `POST /api/admin/transfers/{id}/run`: runs the reviewed dry run's options for real. A
/// body, if sent, must be those options. 409 `changed` when they differ, when the
/// collection's schema changed since the dry run, or when no finished dry run stands (one
/// cancelled, say): dry-run again [M5, M16]. Answers 202 `{transfer}`.
pub async fn run(
    State(state): State<AppState>,
    principal: Principal,
    client: Client,
    Path(id): Path<String>,
    body: Bytes,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let caller = principal.identity().map(|i| i.user_id);
    let actor = crate::jobs_api::actor(&principal);
    let (t, access) = visible(&state, principal, &id).await?;
    let actor = actor?;
    import_only(&t)?;
    let stored: Option<Options> = t
        .options
        .clone()
        .and_then(|o| serde_json::from_value(o).ok());
    if !body.trim_ascii().is_empty() {
        let mut sent: Options = serde_json::from_slice(&body)
            .map_err(|e| ApiError::BadRequest(format!("The options can't be read: {e}")))?;
        // No delimiter sent is the one the dry run read the file with.
        if sent.delimiter.is_none() {
            sent.delimiter = stored.as_ref().and_then(|o| o.delimiter);
        }
        if stored.as_ref() != Some(&sent) {
            return Err(changed(
                "These aren't the options the dry run checked. Dry-run again.",
            ));
        }
    }
    match t.state.as_str() {
        "reviewed" => {}
        "running" | "dry_running" => return Err(running()),
        "done" => return Err(ApiError::Conflict("This import is done.".into()).coded("done")),
        _ if t.progress.get("pass").and_then(Value::as_str) == Some("real") => {
            return Err(
                ApiError::Conflict("This import has run; resume it instead.".into()).coded("ran"),
            );
        }
        _ => {
            return Err(changed(
                "There's no finished dry run to run. Dry-run again.",
            ));
        }
    }
    let c = t.collection_id.and_then(|id| state.schemas.get_by_id(id));
    if let Some(c) = &c {
        import::allowed(c)?;
    }
    let plan = t.plan.clone().unwrap_or_default();
    if c.as_deref()
        .is_none_or(|c| import::schema_changed(c, &plan))
    {
        return Err(changed(
            "The collection changed since the dry run. Dry-run again.",
        ));
    }
    let by = caller.unwrap_or(t.created_by);
    let key = access.key_id();
    let started = in_tx::<_, ApiError>(&state.pool, async |tx: &mut PgConnection| {
        if !transfers::begin_real_in(tx, t.id).await? {
            return Ok(End::Rollback(false));
        }
        import::queue(tx, &t, Pass::Real, by, key).await?;
        audited(tx, actor, &client, "transfer.run", &t).await?;
        Ok(End::Commit(true))
    })
    .await?;
    if !started {
        if transfers::undoing(&state.pool, t.id).await? {
            return Err(undoing());
        }
        return Err(changed(
            "There's no finished dry run to run. Dry-run again.",
        ));
    }
    accepted(&state, &access, t.id).await
}

/// `POST /api/admin/transfers/{id}/cancel`: stops a running import (or dry run) after the
/// batch it's writing, which commits; a cancelled dry run's ledger goes, so it must be run
/// again before a run. Takes the transfer's row lock alone, waiting out that batch.
pub async fn cancel(
    State(state): State<AppState>,
    principal: Principal,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let (t, access) = visible(&state, principal, &id).await?;
    let keep_days = match t.kind.as_str() {
        "export" => state.export.keep_days,
        _ => state.import.keep_days,
    };
    let keep_days = i32::try_from(keep_days).unwrap_or(i32::MAX);
    let cancelled = in_tx::<_, ApiError>(&state.pool, async |tx: &mut PgConnection| {
        Ok(End::Commit(
            transfers::cancel_in(tx, t.id, keep_days).await?,
        ))
    })
    .await?;
    if cancelled.is_none() {
        return Err(ApiError::Conflict("This transfer isn't running.".into()).coded("not_running"));
    }
    let (_, Json(body)) = accepted(&state, &access, t.id).await?;
    Ok(Json(body))
}

/// `POST /api/admin/transfers/{id}/resume`: runs a real run that failed, was cancelled or
/// paused again, each phase from its cursor, so nothing is written twice. A paused run
/// checks its mapping against the collection as it is now: if it still fits, it goes on;
/// if not, it fails, 409 `changed`: dry-run again [R5]. Answers 202 `{transfer}`.
pub async fn resume(
    State(state): State<AppState>,
    principal: Principal,
    client: Client,
    Path(id): Path<String>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let caller = principal.identity().map(|i| i.user_id);
    let actor = crate::jobs_api::actor(&principal);
    let (t, access) = visible(&state, principal, &id).await?;
    let actor = actor?;
    import_only(&t)?;
    let real = t.progress.get("pass").and_then(Value::as_str) == Some("real");
    match t.state.as_str() {
        "running" | "dry_running" => return Err(running()),
        "failed" | "cancelled" | "paused" if real => {}
        _ => {
            return Err(
                ApiError::Conflict("Only a real run that stopped can resume.".into())
                    .coded("not_stopped"),
            );
        }
    }
    if let Some(c) = t.collection_id.and_then(|id| state.schemas.get_by_id(id)) {
        import::allowed(&c)?;
    }
    let options: Option<Options> = t
        .options
        .clone()
        .and_then(|o| serde_json::from_value(o).ok());
    // An all-or-nothing run that stopped wrote nothing, so there's nothing to go on from.
    if options.as_ref().is_some_and(|o| o.atomic) {
        return Err(ApiError::Conflict(
            "An all-or-nothing import that stopped wrote nothing; upload the file again to import it."
                .into(),
        )
        .coded("atomic"));
    }
    let mut plan = None;
    if t.state == "paused" {
        let c = t.collection_id.and_then(|id| state.schemas.get_by_id(id));
        let before = t.plan.clone().unwrap_or_default();
        let fits = match (&options, &c) {
            (Some(o), Some(c)) => {
                let (columns, _) = import::stored_columns(&state, &t, o.delimiter).await?;
                mapping(c, &columns, &o.map, state.allow_id_on_create)
                    .is_ok_and(|m| json!(import::mapped(&m)) == before["columns"])
            }
            _ => false,
        };
        match (fits, c) {
            (true, Some(c)) => {
                let mut renewed = before.clone();
                renewed["schemaVersions"] = import::schema_versions(&c)["schemaVersions"].clone();
                plan = Some(renewed);
            }
            _ => {
                let message = "The collection changed during the import. Dry-run again.";
                let mut failed = before;
                failed["error"] = json!({"message": message, "line": null});
                let keep_days = i32::try_from(state.import.keep_days).unwrap_or(i32::MAX);
                transfers::finish(
                    &state.pool,
                    t.id,
                    t.attempt,
                    "paused",
                    "failed",
                    Some(&failed),
                    keep_days,
                )
                .await?;
                return Err(changed(message));
            }
        }
    }
    let by = caller.unwrap_or(t.created_by);
    let key = access.key_id();
    let resumed = in_tx::<_, ApiError>(&state.pool, async |tx: &mut PgConnection| {
        if !transfers::resume_in(tx, t.id, plan.as_ref()).await? {
            return Ok(End::Rollback(false));
        }
        import::queue(tx, &t, Pass::Real, by, key).await?;
        audited(tx, actor, &client, "transfer.resume", &t).await?;
        Ok(End::Commit(true))
    })
    .await?;
    if !resumed {
        if transfers::undoing(&state.pool, t.id).await? {
            return Err(undoing());
        }
        return Err(running());
    }
    accepted(&state, &access, t.id).await
}

/// `POST /api/admin/transfers/{id}/undo` query.
#[derive(Debug, Deserialize)]
pub struct UndoQuery {
    force: Option<bool>,
}

/// `POST /api/admin/transfers/{id}/undo`: moves every document this import created to the
/// Trash, one by one, as the caller may delete each [A8]; updates stay (each has a version
/// to restore). One changed since the import wrote it is refused, "changed since the
/// import", unless `?force=true`: someone's later work isn't trashed unasked. Answers
/// `{trashed, refused: [{id, title, message}]}`, a title only where the caller may read it.
/// One already gone counts as neither. Each document is locked before it's judged, and
/// while undo runs it holds the transfer (`undo_until`): a run, dry run, resume or second
/// undo meanwhile is 409 `undoing`. It's recorded (`transfer.undo`) as it starts. A request
/// cut off mid-way lets the transfer go as it's dropped, or, should that fail, a minute
/// after its last page.
/// shortcut: a very large import's undo can run past the request's time limit; trashing is
/// idempotent, so sending it again goes on. Move it to a job if that's reported.
pub async fn undo(
    State(state): State<AppState>,
    principal: Principal,
    client: Client,
    Path(id): Path<String>,
    query: Result<Query<UndoQuery>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(q) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let force = q.force.unwrap_or(false);
    let actor = crate::jobs_api::actor(&principal);
    let (t, access) = visible(&state, principal, &id).await?;
    let actor = actor?;
    import_only(&t)?;
    // Held while it trashes, so no run or resume writes under it [S5].
    if let Some(now) = transfers::undo_begin(&state.pool, t.id).await? {
        return Err(match now.as_str() {
            "running" | "dry_running" => running(),
            _ => undoing(),
        });
    }
    let hold = UndoHold {
        pool: state.pool.clone(),
        id: Some(t.id),
    };
    // On record before the first document goes, so an undo cut off half-way is too.
    in_tx::<_, ApiError>(&state.pool, async |tx: &mut PgConnection| {
        audited(tx, actor, &client, "transfer.undo", &t).await?;
        Ok(End::Commit(()))
    })
    .await?;
    let undone = undo_all(&state, &t, &access, force).await;
    hold.end().await?;
    let (trashed, refused) = undone?;
    let mut titles: HashMap<Uuid, Value> = HashMap::new();
    for (c, doc, _) in &refused {
        if let Some(read) = access.title_readable(c) {
            let read = HashMap::from([(c.id, read)]);
            let docs = tachyon_db::query::get_many_readable(&state.pool, &[*doc], &read).await?;
            for (_, d) in docs {
                if let Some(title) = crate::jobs_api::title(&access, c, &d) {
                    titles.insert(d.id, title);
                }
            }
        }
    }
    let refused: Vec<Value> = refused
        .iter()
        .map(|(_, doc, message)| json!({"id": doc, "title": titles.get(doc), "message": message}))
        .collect();
    Ok(Json(json!({"trashed": trashed, "refused": refused})))
}

/// An undo's hold on its transfer: let go by `end`, or, when the request is dropped first
/// (past its time limit, or its client gone), by a task of its own, so the transfer isn't
/// held until `undo_until` passes.
struct UndoHold {
    pool: sqlx::PgPool,
    id: Option<Uuid>,
}

impl UndoHold {
    async fn end(mut self) -> Result<(), ApiError> {
        match self.id.take() {
            Some(id) => Ok(transfers::undo_end(&self.pool, id).await?),
            None => Ok(()),
        }
    }
}

impl Drop for UndoHold {
    fn drop(&mut self) {
        let (Some(id), Ok(rt)) = (self.id.take(), tokio::runtime::Handle::try_current()) else {
            return;
        };
        let pool = self.pool.clone();
        rt.spawn(async move {
            if let Err(e) = transfers::undo_end(&pool, id).await {
                tracing::warn!(transfer = %id, "an undo cut off couldn't let its transfer go: {e}");
            }
        });
    }
}

/// Undo's work, while it holds transfer `t`: each created document trashed, or why not.
async fn undo_all(
    state: &AppState,
    t: &Transfer,
    access: &Access,
    force: bool,
) -> Result<(u64, Vec<(Arc<Collection>, Uuid, String)>), ApiError> {
    let mut trashed = 0u64;
    let mut refused: Vec<(Arc<Collection>, Uuid, String)> = Vec::new();
    let mut after: Option<(i32, String)> = None;
    loop {
        transfers::undo_renew(&state.pool, t.id).await?;
        let page = transfers::rows_after(
            &state.pool,
            t.id,
            "real",
            Some("created"),
            after.as_ref().map(|(s, p)| (*s, p.as_str())),
            REPORT_PAGE,
        )
        .await?;
        for r in &page {
            let (Some(cid), Some(doc)) = (r.collection_id, r.document_id) else {
                continue;
            };
            let Some(c) = state.schemas.get_by_id(cid) else {
                continue;
            };
            let a = access.fresh();
            let ctx = crate::write::WriteCtx { state, access: &a };
            let check = crate::params::LockCheck { token: None };
            let done = in_tx::<_, ApiError>(&state.pool, async |tx: &mut PgConnection| {
                if !force {
                    // Locked before it's judged, so no save lands between the two [S4].
                    tachyon_db::documents::lock_for_delete_in(tx, c.id, doc).await?;
                    // The import's own write time, not the transfer's end: a paused one
                    // has none, and a later edit made mid-import counts too.
                    let written = transfers::written_at_in(tx, t.id, "real", &r.phase, r.seq)
                        .await?
                        .or(t.finished_at);
                    let copy = a.write_copy(&c)?;
                    let now = tachyon_db::documents::get(&mut *tx, c.id, doc, copy).await?;
                    match written {
                        Some(w) if now.updated_at <= w => {}
                        Some(_) => {
                            return Err(ApiError::Conflict(
                                "This document changed since the import; undo with force to trash it anyway."
                                    .into(),
                            )
                            .coded("changed"));
                        }
                        None => {
                            return Err(ApiError::Conflict(
                                "When the import wrote this document isn't known; undo with force to trash it anyway."
                                    .into(),
                            )
                            .coded("changed"));
                        }
                    }
                }
                crate::documents::paused("undo", doc).await;
                crate::write::trash_in(tx, &ctx, &c, doc, Some(&check)).await?;
                Ok(End::Commit(()))
            })
            .await;
            let d = crate::versions::Doc {
                c: c.clone(),
                id: doc,
            };
            match crate::locks::named(state, &a, &d, done).await {
                Ok(()) => trashed += 1,
                Err(ApiError::NotFound) => {}
                Err(e) => {
                    let (_, problem) = e.problem();
                    let message = problem["detail"]
                        .as_str()
                        .unwrap_or("This document can't be moved to the Trash.");
                    refused.push((c.clone(), doc, message.to_owned()));
                }
            }
        }
        match page.last() {
            Some(r) if page.len() as i64 == REPORT_PAGE => after = Some((r.seq, r.phase.clone())),
            _ => return Ok((trashed, refused)),
        }
    }
}

/// 400 unless transfer `t` is an import: an export is made once, by its own route, and
/// has nothing to dry-run, run, resume or undo.
fn import_only(t: &Transfer) -> Result<(), ApiError> {
    match t.kind.as_str() {
        "import" => Ok(()),
        _ => Err(ApiError::BadRequest(
            "An export doesn't run, resume or undo; export again instead.".into(),
        )),
    }
}

fn undoing() -> ApiError {
    ApiError::Conflict("An undo of this import is running; wait for it to end.".into())
        .coded("undoing")
}

/// Records `action` on transfer `t` by `actor` from `client`, in `tx`: who started a pass
/// or an undo, which needn't be who made the transfer, whose rights it runs with.
pub(crate) async fn audited(
    tx: &mut PgConnection,
    actor: Actor,
    client: &Client,
    action: &str,
    t: &Transfer,
) -> Result<(), ApiError> {
    let entry = Entry {
        actor,
        action,
        subject: Some(("transfer", t.id)),
        client: Some(client.ip).filter(|ip| !ip.is_unspecified()),
        detail: json!({"kind": t.kind, "collection": t.collection_id, "createdBy": t.created_by}),
    };
    audit::write(tx, &entry).await?;
    Ok(())
}

fn running() -> ApiError {
    ApiError::Conflict("This transfer is running; cancel it first.".into()).coded("running")
}

/// The longest one storage delete may hold the transfer's row.
const DELETE_TIMEOUT: Duration = Duration::from_secs(30);

/// Deletes transfer `id`, its ledger and its files, the record only once its files are
/// gone: the row stays locked while they're deleted, and a storage that fails rolls it back,
/// so no file outlives its record. False when it's running (or dry-running); true when
/// it's gone, already gone included. A file on a storage no longer configured is left, and
/// said.
pub(crate) async fn remove(state: &AppState, id: Uuid) -> Result<bool, ApiError> {
    in_tx::<_, ApiError>(&state.pool, async |tx: &mut PgConnection| {
        let mut keys = transfers::media_keys_in(tx, id).await?;
        let Some(t) = transfers::delete_in(tx, id).await? else {
            let exists = transfers::get(&mut *tx, id).await?.is_some();
            return Ok(End::Rollback(!exists));
        };
        keys.push((t.storage.clone(), t.key.clone()));
        for (name, key) in &keys {
            let Some(storage) = state.media.storages.get(name) else {
                tracing::warn!(storage = %name, key, "a transfer's file is on a storage that's no longer configured; it's left there");
                continue;
            };
            match tokio::time::timeout(DELETE_TIMEOUT, storage.delete(key)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    return Err(ApiError::Unavailable(format!("can't delete a transfer's file: {e}")));
                }
                Err(_) => {
                    return Err(ApiError::Unavailable("deleting a transfer's file timed out".into()));
                }
            }
        }
        Ok(End::Commit(true))
    })
    .await
}

/// Transfers one sweep run deletes at most; the next run, an hour on, takes the rest.
const SWEPT_PER_RUN: i64 = 100;

/// Deletes up to `SWEPT_PER_RUN` transfers past `expires_at`, with their ledgers and
/// files, as `remove` does: on the hourly cleanup sweep, as the Trash's limit is. One that
/// fails is logged and tried again next run. Returns how many went.
pub(crate) async fn sweep(state: &AppState) -> usize {
    let keep_days = i32::try_from(state.import.keep_days).unwrap_or(i32::MAX);
    let export_keep_days = i32::try_from(state.export.keep_days).unwrap_or(i32::MAX);
    match transfers::recover_stuck(&state.pool, keep_days, export_keep_days).await {
        Ok(0) => {}
        Ok(n) => tracing::warn!(
            n,
            "failed transfers left running by a run that stopped; each can resume"
        ),
        Err(error) => tracing::error!(%error, "couldn't look for transfers left running"),
    }
    let expired = match transfers::expired(&state.pool, SWEPT_PER_RUN).await {
        Ok(expired) => expired,
        Err(error) => {
            tracing::error!(%error, "couldn't list expired transfers; the next sweep tries in an hour");
            return 0;
        }
    };
    let mut gone = 0;
    for t in expired {
        match remove(state, t.id).await {
            Ok(true) => gone += 1,
            // Started running since it was listed: it expires again once it finishes.
            Ok(false) => {}
            Err(error) => {
                tracing::error!(?error, transfer = %t.id, "couldn't delete an expired transfer; the next sweep tries in an hour");
            }
        }
    }
    gone
}
