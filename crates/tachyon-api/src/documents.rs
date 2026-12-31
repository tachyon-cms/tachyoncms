//! `/api/{collection}` and `/api/{collection}/{id}`.

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, RawQuery, Request, State};
use axum::http::{HeaderMap, StatusCode};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use tachyon_core::access::{Caller, field_allows};
use tachyon_core::auth::Action;
use tachyon_core::query::ValueKind;
use tachyon_core::select::{Select, project};
use tachyon_core::validate::{Mode, fill_caller};
use tachyon_core::{CollectionKind, Field, FieldError, adopt_ids, merged};
use tachyon_db::DocCopy;
use tachyon_db::collections::Collection;
use tachyon_db::documents::{self, Document, FileChange, Reference};
use tachyon_db::indexes::{IndexKind, index_name};
use tachyon_db::jobs;
use tachyon_db::query::{self, ListQuery, Readable, get_many_readable};
use tachyon_db::versions::record_version;
use tachyon_db::{DbError, End, in_tx};
use uuid::Uuid;

use crate::access::Access;
use crate::folders;
use crate::joins::fill_joins;
use crate::locks;
use crate::media_jobs::queue_sizes;
use crate::params::{
    Format, Joins, ReadParams, UpdateParams, create_params, if_updated_at, list_params, lock_check,
    move_params, no_params, page_params, read_params, update_params,
};
use crate::populate::{
    Budget, Held, Sent, Shapes, check_links, fill_virtuals, filtered_links, from_markdown,
    link_ids, link_targets, or_smaller, populate, prepare, prepare_kept, to_value, vouched_links,
};
use crate::uploads::{
    UploadBody, edit_of, edited, file_limit, file_writes, focal_moved, focal_of, or_give_up,
    persist, require_file, scope_of, server_fields, settle_server_set, take_edits,
    taken_or_abandoned, with_fields,
};
use crate::versions::Doc;
use crate::{ApiError, AppState};

/// A collection (not a global) by slug, from the in-memory cache.
pub(crate) fn collection(state: &AppState, slug: &str) -> Result<Arc<Collection>, ApiError> {
    // Users have their own routes, which check who's asking and keep accounts apart. This is
    // decided on the slug the route resolved to, not the path, so `/api/%75sers` can't slip
    // past them.
    if slug == tachyon_db::auth::USERS {
        return Err(ApiError::NotFound);
    }
    any_collection(state, slug)
}

/// A collection by slug, including `users`: only for code that has already decided the
/// caller may reach it.
pub(crate) fn any_collection(state: &AppState, slug: &str) -> Result<Arc<Collection>, ApiError> {
    state
        .schemas
        .get(slug)
        .filter(|c| c.schema.kind == CollectionKind::Collection)
        .ok_or(ApiError::NotFound)
}

/// Every kind of value an index name can carry. The match stops compiling when a kind is
/// added, so none is missed.
fn value_kinds() -> [ValueKind; 8] {
    use ValueKind::*;
    let all = [Text, Number, Boolean, Date, List, LinkList, Point, RichText];
    for kind in all {
        match kind {
            Text | Number | Boolean | Date | List | LinkList | Point | RichText => {}
        }
    }
    all
}

/// Turns a unique-index rejection into a field error, when the index belongs to one of `c`'s fields.
pub(crate) fn unique_error(c: &Collection, e: ApiError) -> ApiError {
    let fields = c.schema.data();
    // Any field, not only the unique ones, and as any kind of value: a change making one
    // unique builds its index before it commits, so a write under the old schema can meet
    // it, even one for a field the change renames onto this one's name and retypes.
    if let ApiError::Unique(constraint) = &e
        && let Some(f) = fields.iter().find(|f| {
            value_kinds()
                .iter()
                .any(|v| index_name(c.id, &f.name, IndexKind::Unique, *v) == *constraint)
        })
    {
        return ApiError::Validation(vec![FieldError {
            path: f.name.clone(),
            message: "must be unique; another document already uses this value".into(),
        }]);
    }
    e
}

/// How strictly a save to `copy` is validated: a draft may leave out what's required.
pub(crate) fn mode_for(copy: DocCopy) -> Mode {
    match copy {
        DocCopy::Draft => Mode::Draft,
        DocCopy::Published => Mode::Full,
    }
}

/// Records `doc`, just saved to `copy` of `c`, as a version when `c` keeps them, unless
/// it's an autosave.
pub(crate) async fn record(
    tx: &mut sqlx::PgConnection,
    c: &Collection,
    doc: &Document,
    copy: DocCopy,
    by: Option<Uuid>,
    autosave: bool,
) -> Result<(), ApiError> {
    if c.schema.versioned() && !autosave {
        record_version(tx, doc.id, c, copy, &doc.data.0, by).await?;
    }
    Ok(())
}

/// A malformed ID can't match any document, so it's a 404 rather than a 400.
pub(crate) fn parse_id(id: &str) -> Result<Uuid, ApiError> {
    id.parse().map_err(|_| ApiError::NotFound)
}

/// The most a JSON body, or a multipart upload's `_data`, may hold.
pub(crate) const JSON_LIMIT: usize = 10 * 1024 * 1024;

pub(crate) fn json_body(body: Result<Json<Value>, JsonRejection>) -> Result<Value, ApiError> {
    body.map(|Json(v)| v).map_err(|e| {
        if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
            ApiError::BodyTooLarge(format!(
                "the request body is over {JSON_LIMIT} bytes (10 MiB)"
            ))
        } else {
            ApiError::BadRequest(e.body_text())
        }
    })
}

pub async fn list(
    State(state): State<AppState>,
    access: Access,
    path: Result<Path<String>, PathRejection>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    // Checked again in `list_in`; here so a key's 403 comes before an unknown slug's 404.
    access.scope(Action::Read, &slug)?;
    let c = collection(&state, &slug)?;
    list_in(&state, &access, c, raw).await
}

/// A page of the documents of `c` the caller may read, shaped and populated as the query
/// asks. Refused when they may read none of them.
pub(crate) async fn list_in(
    state: &AppState,
    access: &Access,
    c: Arc<Collection>,
    raw: Option<String>,
) -> Result<Json<Value>, ApiError> {
    access.permit(Action::Read, &c)?;
    let p = list_params(raw.as_deref(), &c, access)?;
    let read = access.listed_of(&c).ok_or_else(|| access.refuse())?;
    let linked = match &p.linked_from {
        Some(from) => crate::populate::linked_from(state, access, &c, from).await?,
        None => None,
    };
    let filter = match (p.filter.clone(), linked) {
        (Some(a), Some(b)) => Some(tachyon_core::query::Filter::All(vec![a, b])),
        (a, b) => a.or(b),
    };
    let page = p.page.unwrap_or(1);
    let offset = (page - 1)
        .checked_mul(p.limit)
        .ok_or_else(|| ApiError::BadRequest("page is too large".into()))?;
    let q = ListQuery {
        filter: filter.as_ref(),
        sort: p.sort.as_ref(),
        limit: p.limit,
        offset: if p.after.is_some() { 0 } else { offset },
        after: p.after.as_ref(),
        count: p.count,
        read: &read,
    };
    let found = query::list(&state.pool, c.id, &q).await?;
    let mut docs = found
        .docs
        .iter()
        .map(|d| {
            let mut v = to_value(d)?;
            access.strip(&c, &mut v);
            Ok((v, c.clone()))
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    let budget = Budget::new();
    fill_virtuals(state, access, &mut docs, p.select.as_ref(), &budget).await?;
    fill_joins(
        state,
        access,
        &mut docs,
        p.select.as_ref(),
        &p.joins,
        p.depth,
        &p.populate,
        p.format,
        &budget,
    )
    .await?;
    let docs = (docs.into_iter().zip(&found.docs))
        .map(|((v, c), d)| {
            let mut v = shaped(v, p.select.as_ref());
            // After `select`, which never names it. A get of its draft is a 404 to this
            // caller already: this says nothing more.
            if found.fallback.contains(&d.id) {
                v["_draftHidden"] = true.into();
            }
            (v, c)
        })
        .collect();
    let mut docs = populate(state, access, docs, p.depth, &p.populate, p.format, &budget).await?;
    // Not on a fallback row: its draft is what the caller can't read.
    let ids: Vec<Uuid> = (found.docs.iter())
        .map(|d| d.id)
        .filter(|id| !found.fallback.contains(id))
        .collect();
    let mut times = scheduled(state, access, &c, &ids).await?;
    for (v, d) in docs.iter_mut().zip(&found.docs) {
        if let Some(t) = times.remove(&d.id) {
            v["_scheduled"] = t;
        }
    }
    let mut body = json!({ "docs": docs, "limit": p.limit });
    if p.after.is_none() {
        body["page"] = page.into();
    }
    body["hasNextPage"] = found.has_more.into();
    if let Some(next) = found.next {
        body["nextCursor"] = next.encode().into();
    }
    if let Some(total) = found.total {
        body["totalDocs"] = total.into();
    }
    Ok(Json(body))
}

/// `_scheduled` for each of `ids` (of `c`) with a pending publish or unpublish whose draft
/// the caller may read, as the schedule's own GET answers it but for its nulls (S27). Added
/// after `select` and `populate`, so neither hides it and no linked document gets it. One
/// query for the times and one for which drafts are readable, per page.
async fn scheduled(
    state: &AppState,
    access: &Access,
    c: &Collection,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Value>, ApiError> {
    if ids.is_empty() || access.draft_read(c).is_none() {
        return Ok(HashMap::new());
    }
    let times = jobs::pending_times(&state.pool, ids).await?;
    if times.is_empty() {
        return Ok(HashMap::new());
    }
    let pending: Vec<Uuid> = times.keys().copied().collect();
    let readable = access.draft_readable_ids(&state.pool, c, &pending).await?;
    let time = |t: OffsetDateTime| {
        t.format(&Rfc3339)
            .map(Value::from)
            .map_err(|e| ApiError::Internal(e.to_string()))
    };
    (times.into_iter())
        .filter(|(id, _)| readable.contains(id))
        .map(|(id, (publish, unpublish))| {
            let mut out = Map::new();
            if let Some(t) = publish {
                out.insert("publishAt".into(), time(t)?);
            }
            if let Some(t) = unpublish {
                out.insert("unpublishAt".into(), time(t)?);
            }
            Ok((id, Value::Object(out)))
        })
        .collect()
}

/// `value` cut down to what `select` asks for.
pub(crate) fn shaped(mut value: Value, select: Option<&Select>) -> Value {
    if let (Some(select), Value::Object(doc)) = (select, &mut value) {
        project(select, doc);
    }
    value
}

/// The document just written, as the `copy` written, in JSON with its relationships
/// populated to `depth` as far as the caller may read them; only its ID when they can't
/// read that copy.
pub(crate) async fn respond(
    state: &AppState,
    access: &Access,
    c: Arc<Collection>,
    doc: &Document,
    copy: DocCopy,
    depth: u8,
) -> Result<Json<Value>, ApiError> {
    if !access.can_read(&state.pool, &c, doc.id, copy).await? {
        return Ok(Json(json!({ "id": doc.id })));
    }
    let mut value = to_value(doc)?;
    access.strip(&c, &mut value);
    // Saved already: an answer over the budget comes back as a `depth=0` read shows it,
    // links and join fields as IDs, or failing that (its virtual fields alone are over)
    // as stored.
    let answer = |depth| {
        let mut items = vec![(value.clone(), c.clone())];
        async move {
            let budget = Budget::new();
            fill_virtuals(state, access, &mut items, None, &budget).await?;
            fill_joins(
                state,
                access,
                &mut items,
                None,
                &Joins::all(),
                depth,
                &Shapes::new(),
                Format::Json,
                &budget,
            )
            .await?;
            let shapes = Shapes::new();
            let docs = populate(state, access, items, depth, &shapes, Format::Json, &budget);
            Ok(docs.await?.remove(0))
        }
    };
    // As stored, its own file URLs filled: they come from its own fields, not copied in.
    let saved = async {
        let mut items = [(value.clone(), c.clone())];
        crate::files::fill_urls(state, access, &mut items).await?;
        let [(saved, _)] = items;
        Ok(saved)
    };
    Ok(Json(or_smaller(answer, depth, saved).await?))
}

pub async fn create(
    State(state): State<AppState>,
    access: Access,
    path: Result<Path<String>, PathRejection>,
    RawQuery(raw): RawQuery,
    req: Request,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    let c = collection(&state, &slug)?;
    access.scope(Action::Create, &c.schema.slug)?;
    if !access.may_create(&c) {
        return Err(access.refuse());
    }
    let wait = create_params(raw.as_deref())?;
    let deadline = deadline(&req);
    let copy = access.write_copy(&c)?;
    // Read only now, so a caller who may not create never gets a byte spooled.
    let body = UploadBody::read(req, file_limit(&state, &c), &state.media.temp_dir).await?;
    let (body, file) = match body {
        UploadBody::Json(v) => (v, None),
        UploadBody::Upload { payload, file } => (payload, Some(file)),
    };
    let mut body = body;
    let sent = sent_id(&state, &mut body)?;
    let hide = |e, body: &Value| access.hide(&c, e, Some(&merged(c.schema.data(), body, None)));
    let mut body = settle_server_set(&c, &body, None).map_err(|e| hide(e, &body))?;
    folders::normalise(&c, &mut body);
    let moves = folders::moves(&c, &body);
    require_file(&c, file.is_some())?;
    from_markdown(&state, &access, &c, &mut body, None).await?;
    access.writes(&c, &body, Action::Create, None)?;
    // Only once the client's own fields pass, so a `$user.id` field is never theirs to send.
    fill_caller(c.schema.data(), &mut body, access.user_id());
    if file.is_some() {
        unknown_first(&access, &c, &body, None)?;
    }
    let targets = link_targets(&state, &c).await?;
    // Checked as the document will be, with the server-set fields `fields` (the file's).
    let judge = |fields: Option<&Map<String, Value>>| {
        // The file is written too: field rules on what it sets apply to it.
        access.writes(&c, &file_writes(fields, None), Action::Create, None)?;
        let input = with_fields(&body, fields);
        access
            .validate(&c, mode_for(copy), &input, None)
            .map_err(ApiError::Validation)
            .and_then(|data| prepare(&targets, &c, data, None))
            .map_err(|e| hide(e, &input))
    };
    // A URL is fetched only for a write that could pass: judged first without what its file
    // sets, which no other field's rules depend on, and again with it below.
    // So a paste faulty both in its file and elsewhere is told the other fault first.
    if let Some(f) = &file
        && f.pasted(c.schema.upload.as_ref())?
    {
        // Every file sets these, whatever its bytes: their field rules refuse it unfetched.
        let sets = json!({"filename": "", "mimeType": "", "filesize": 0});
        access.writes(&c, &sets, Action::Create, None)?;
        check_links(&state, &access, &c, &judge(None)?, &Held::new()).await?;
    }
    // Decoded only once the write is allowed.
    let checked = match (&c.schema.upload, file) {
        (Some(u), Some(file)) => Some((u, file.checked(&state, &access, &c, u, None).await?)),
        _ => None,
    };
    // A file a client put in storage, claimed above, is given up if the write is refused.
    let claimed = checked.as_ref().and_then(|(_, f)| f.claimed());
    let written = async {
        // Judged with what the file sets before anything is stored.
        let would = checked.as_ref().map(|(u, f)| server_fields(u, f, &f.name));
        let mut prepared = judge(would.as_ref())?;
        check_links(&state, &access, &c, &prepared, &Held::new()).await?;
        // A taken id is refused before a file is stored for it; checked again below.
        if let Some(id) = sent
            && checked.is_some()
        {
            let mut conn = state.pool.acquire().await.map_err(DbError::from)?;
            documents::check_client_id_in(&mut conn, id).await?;
        }
        let stored = match &checked {
            Some((u, f)) => {
                let (scope, focal) = (scope_of(u, &prepared.data), focal_of(&prepared.data));
                Some(persist(&state, &c, u, f, &scope, focal, None).await?)
            }
            None => None,
        };
        if let Some(s) = &stored {
            prepared.data.extend(s.fields.clone());
            prepared.file = FileChange::Set(s.file.id);
        }
        let by = access.actor(Action::Create, &c).map(|a| a.id);
        taken_or_abandoned(
            &state,
            stored.as_ref(),
            in_tx(&state.pool, async |tx| {
                if moves {
                    folders::lock(tx).await?;
                }
                if let Some(id) = sent {
                    documents::check_client_id_in(tx, id).await?;
                    paused("create", id).await;
                }
                let doc =
                    documents::insert_in(tx, c.id, c.schema_version, sent, copy, &prepared, by)
                        .await
                        .map_err(documents::clash_is_taken)
                        .map_err(|e| access.hide(&c, unique_error(&c, e.into()), None))?;
                if let Some(id) = sent {
                    documents::claim_client_id_in(tx, id).await?;
                }
                if moves {
                    folders::check_place(tx, doc.id).await?;
                }
                folders::check_filed(tx, &c, doc.id, copy, None, doc.data.0.get("folder")).await?;
                filtered_links(
                    tx,
                    &state,
                    &access,
                    &c,
                    &doc.data.0,
                    Sent::All,
                    &Held::new(),
                    access.linked(),
                )
                .await?;
                record(tx, &c, &doc, copy, by, false).await?;
                let sizes = match &stored {
                    Some(s) => queue_sizes(tx, &c, s.file.id).await?,
                    None => None,
                };
                Ok(End::Commit((doc, sizes)))
            }),
        )
        .await
    }
    .await;
    let (doc, sizes) = or_give_up(&state, claimed, written).await?;
    let doc = waited(&state, &c, doc, copy, sizes.filter(|_| wait), deadline).await;
    Ok((
        StatusCode::CREATED,
        respond(&state, &access, c, &doc, copy, 1).await?,
    ))
}

/// What ends a `?wait`: its own cap (`Deadline`, the normal limit for a signed-out
/// caller), or the request's live limit if that's earlier. It never is today; it's read
/// so a change that lowers the limit again still ends the wait in time. Read when the wait
/// starts.
struct WaitEnd {
    cap: Option<tokio::time::Instant>,
    limit: Option<crate::Limit>,
}

impl WaitEnd {
    fn now(&self) -> Option<tokio::time::Instant> {
        let limit = self.limit.as_ref().map(crate::Limit::at);
        match (self.cap, limit) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// When the wait gives up: a second before `now`, or 29 s from now without a limit (a
    /// router built without one).
    fn ends(&self) -> tokio::time::Instant {
        let at = self
            .now()
            .unwrap_or_else(|| tokio::time::Instant::now() + std::time::Duration::from_secs(30));
        at - std::time::Duration::from_secs(1)
    }
}

/// When a `?wait` on `req` must end, if a time limit is set on it.
fn deadline(req: &Request) -> WaitEnd {
    WaitEnd {
        cap: req.extensions().get::<crate::Deadline>().map(|d| d.0),
        limit: req.extensions().get::<crate::Limit>().cloned(),
    }
}

/// `doc` read again once its file's sizes job `sizes` has finished, or once `deadline`, as
/// it stands when the wait starts, is a second away, whichever comes first (call 5); `doc`
/// itself with no job to wait for.
/// Polled, so it works whichever server runs the job.
async fn waited(
    state: &AppState,
    c: &Collection,
    doc: Document,
    copy: DocCopy,
    sizes: Option<Uuid>,
    deadline: WaitEnd,
) -> Document {
    const EVERY: std::time::Duration = std::time::Duration::from_millis(200);
    let Some(job) = sizes else { return doc };
    let until = Some(deadline.ends());
    loop {
        match jobs::status(&state.pool, job).await {
            Ok(Some(s)) if !matches!(s.state.as_str(), "queued" | "running") => break,
            Ok(Some(_)) => {}
            // Gone, or unreadable: there's nothing more to wait for.
            Ok(None) | Err(_) => break,
        }
        let next = tokio::time::Instant::now() + EVERY;
        if until.is_some_and(|u| next > u) {
            break;
        }
        tokio::time::sleep(EVERY).await;
    }
    documents::get(&state.pool, c.id, doc.id, copy)
        .await
        .unwrap_or(doc)
}

pub async fn get(
    State(state): State<AppState>,
    access: Access,
    path: Result<Path<(String, String)>, PathRejection>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    // Checked again later; here so a key's 403 comes before a malformed ID's 404.
    access.scope(Action::Read, &slug)?;
    let id = parse_id(&id)?;
    let c = collection(&state, &slug)?;
    let p = read_params(raw.as_deref(), &c, &access)?;
    if access.is_share() {
        access.still_shares(&state.pool, &c, id).await?;
    }
    let doc = access.read_one(&state.pool, &c, id).await?;
    Ok(Json(read_shaped(&state, &access, c, &doc, &p).await?))
}

/// `doc` of `c` as a single read gives it: what the caller can't read stripped, then
/// joined, cut down and populated as `p` asks.
pub(crate) async fn read_shaped(
    state: &AppState,
    access: &Access,
    c: Arc<Collection>,
    doc: &Document,
    p: &ReadParams,
) -> Result<Value, ApiError> {
    let mut value = to_value(doc)?;
    access.strip(&c, &mut value);
    let mut items = vec![(value, c)];
    let budget = Budget::new();
    fill_virtuals(state, access, &mut items, p.select.as_ref(), &budget).await?;
    fill_joins(
        state,
        access,
        &mut items,
        p.select.as_ref(),
        &p.joins,
        p.depth,
        &p.populate,
        p.format,
        &budget,
    )
    .await?;
    let (value, c) = items.remove(0);
    let value = shaped(value, p.select.as_ref());
    let times = scheduled(state, access, &c, &[doc.id]).await?;
    let mut value = populate(
        state,
        access,
        vec![(value, c)],
        p.depth,
        &p.populate,
        p.format,
        &budget,
    )
    .await?
    .remove(0);
    if let Some(t) = times.into_values().next() {
        value["_scheduled"] = t;
    }
    Ok(value)
}

/// The `id` a create sent, taken out of `body`: kept only with `allow_id_on_create` on, and
/// then it must be a UUID (`null` is none). Off, it's dropped unread, well-formed or not.
/// `id` is a reserved field name, so it's never a field of the collection.
pub(crate) fn sent_id(state: &AppState, body: &mut Value) -> Result<Option<Uuid>, ApiError> {
    let sent = body.as_object_mut().and_then(|b| b.remove("id"));
    match sent {
        Some(v) if state.allow_id_on_create && !v.is_null() => v
            .as_str()
            .and_then(|s| Uuid::try_parse(s).ok())
            .map(Some)
            .ok_or_else(|| {
                ApiError::Validation(vec![FieldError {
                    path: "id".into(),
                    message: "expected a UUID".into(),
                }])
            }),
        _ => Ok(None),
    }
}

/// What a read gives beside the fields, taken out of `sent`, so a read written back unchanged
/// saves. `id` must be `id`, the document's, and `createdAt` must be `created`, its creation
/// time, compared as an ID and as a time to the millisecond, however they're written; anything
/// else is a 422. `created` is `None` for a global: it's named by its slug, and comparing would
/// tell a caller who can't read it when it was saved, so its `createdAt` is only checked for
/// shape. `updatedAt`, `status` and `publishedAt` can change between a client's read and its
/// write, so they're dropped, but only when they have the shape a read gives them: a 422
/// otherwise, so a PATCH that means to publish is told it doesn't. A field of `c` by one of
/// those names is a field, unless `caller` may neither read nor change it: that one is
/// answered as if it weren't there, so nothing says it is.
pub(crate) fn read_back(
    c: &Collection,
    sent: &mut Value,
    id: Uuid,
    created: Option<OffsetDateTime>,
    caller: &Caller,
) -> Result<(), ApiError> {
    let Value::Object(fields) = sent else {
        return Ok(());
    };
    let hidden = |f: &Field| {
        !field_allows(f, Action::Read, caller) && !field_allows(f, Action::Update, caller)
    };
    let built_in = |k: &&str| c.schema.data().iter().all(|f| f.name != *k || hidden(f));
    let time = |v: &Value| {
        let t = OffsetDateTime::parse(v.as_str()?, &Rfc3339).ok()?;
        t.replace_nanosecond(t.nanosecond() / 1_000_000 * 1_000_000)
            .ok()
    };
    let ms = |t: OffsetDateTime| {
        t.replace_nanosecond(t.nanosecond() / 1_000_000 * 1_000_000)
            .ok()
    };
    let date = "expected a date and time, as a read gives it";
    let check = |k: &str, v: &Value| -> Option<String> {
        let ok = match k {
            "id" => v.as_str().and_then(|s| Uuid::try_parse(s).ok()) == Some(id),
            "createdAt" => match created {
                Some(created) => time(v).is_some_and(|t| Some(t) == ms(created)),
                None => time(v).is_some(),
            },
            // Every status a document can hold (the `documents.status` check constraint).
            "status" => matches!(v.as_str(), Some("draft" | "published" | "scheduled")),
            _ => v.is_null() || time(v).is_some(),
        };
        let publish = match c.schema.kind {
            CollectionKind::Global => format!("/api/globals/{}/publish", c.schema.slug),
            _ => format!("/api/{}/{{id}}/publish", c.schema.slug),
        };
        (!ok).then(|| match k {
            "id" => "set by the server".to_owned(),
            "createdAt" if created.is_some() => "set by the server".to_owned(),
            "status" => format!(
                "expected draft, published or scheduled, as a read gives it; PATCH doesn't \
                 change it, publish with POST {publish}"
            ),
            _ => date.to_owned(),
        })
    };
    let keys = ["id", "createdAt", "updatedAt", "status", "publishedAt"];
    let errors: Vec<FieldError> = keys
        .into_iter()
        .filter(built_in)
        .filter_map(|k| {
            let message = check(k, fields.get(k)?)?;
            Some(FieldError {
                path: k.into(),
                message,
            })
        })
        .collect();
    if !errors.is_empty() {
        return Err(ApiError::Validation(errors));
    }
    for k in keys.into_iter().filter(built_in) {
        fields.remove(k);
    }
    Ok(())
}

/// The copy an update (or a delete: `action`) of document `id` of `c` writes, the guard it
/// runs under and who it runs as, or the refusal it gets. The update rule and ownership are
/// judged on the stored document before a byte of the body is read, so a refused caller
/// never has a file spooled or stored; the lock judges again. Upload instructions for a
/// replacement ask the same, and the document's access answer asks it of both actions.
pub(crate) async fn may_change(
    state: &AppState,
    access: &Access,
    action: Action,
    c: &Collection,
    id: Uuid,
) -> Result<
    (
        DocCopy,
        Option<tachyon_core::query::Filter>,
        Option<documents::Actor>,
    ),
    ApiError,
> {
    let copy = access.write_copy(c)?;
    let guard = access.write_guard(&state.pool, action, c, id).await?;
    let actor = access.actor(action, c);
    // The update rule and ownership, judged on the stored document before a byte of the
    // body is read, so a refused caller never has a file spooled or
    // stored. The lock judges again.
    let own = actor.filter(|a| a.own_only).map(|a| a.id);
    if guard.is_some() || own.is_some() {
        let may = Readable {
            filter: guard.clone(),
            copy,
            owner: own,
            otherwise: None,
        };
        let one = HashMap::from([(c.id, may)]);
        if get_many_readable(&state.pool, &[id], &one)
            .await?
            .is_empty()
        {
            return Err(match (own, &guard) {
                // With ownership-only access, the guard is just the read filter already checked by write_guard.
                (Some(_), _) => DbError::NotOwner,
                _ => DbError::Forbidden,
            }
            .into());
        }
    }
    Ok((copy, guard, actor))
}

pub async fn update(
    State(state): State<AppState>,
    access: Access,
    path: Result<Path<(String, String)>, PathRejection>,
    RawQuery(raw): RawQuery,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    // Checked again later; here so a key's 403 comes before a malformed ID's 404.
    access.scope(Action::Update, &slug)?;
    let id = parse_id(&id)?;
    let c = collection(&state, &slug)?;
    access.may_write(Action::Update, &c)?;
    let UpdateParams {
        autosave,
        wait,
        skip_unchanged,
    } = update_params(raw.as_deref(), &c)?;
    let seen = if_updated_at(req.headers())?;
    let check = lock_check(req.headers())?;
    let d = Doc { c: c.clone(), id };
    let deadline = deadline(&req);
    let (copy, guard, actor) = may_change(&state, &access, Action::Update, &c, id).await?;
    // Read only now, so a caller who may not change this document never gets a byte spooled.
    let body = UploadBody::read(req, file_limit(&state, &c), &state.media.temp_dir).await?;
    let (mut sent, file) = match body {
        UploadBody::Json(v) => (v, None),
        UploadBody::Upload { payload, file } => (payload, Some(file)),
    };
    let edits = take_edits(&c, &mut sent, file.is_some())?;
    folders::normalise(&c, &mut sent);
    let moves = folders::moves(&c, &sent);
    // Which fields the patch writes depends on the block rows it replaces, so it's checked
    // against the stored document, then again against the locked one. `write_guard` has
    // seen the caller may read this copy of it.
    let stored = documents::get(&state.pool, c.id, id, copy).await?;
    read_back(&c, &mut sent, id, Some(stored.created_at), &access.caller())?;
    let stored = stored.data.0;
    paused("update", id).await;
    // Server-set fields are only compared, here and again against the locked document, and
    // never written from the patch: the stored ones, or the new file's, stay.
    let settle = |current: &Map<String, Value>| {
        settle_server_set(&c, &sent, Some(current))
            .map_err(|e| access.hide(&c, e, Some(&merged(c.schema.data(), &sent, Some(current)))))
    };
    let mut patch = settle(&stored)?;
    // The focal point an edit ends at is written into the patch, for the field rules and
    // validation to judge like any other value.
    let edit = edit_of(&c, edits, &mut patch, &stored, file.is_some())
        .map_err(|e| access.hide(&c, e, Some(&merged(c.schema.data(), &sent, Some(&stored)))))?;
    // What the caller can't read of the texts their Markdown replaces stays: field rules
    // judge the rest, and it goes back in once the write validates.
    let unseen = from_markdown(&state, &access, &c, &mut patch, Some(&stored)).await?;
    access.writes(&c, &patch, Action::Update, Some(&unseen.seen(&c, &stored)))?;
    if file.is_some() || edit.is_some() {
        unknown_first(&access, &c, &patch, Some(&stored))?;
    }
    let targets = link_targets(&state, &c).await?;
    // A file part or an image edit is always written, and so is a field the caller can't
    // read: a no-op would tell them whether what they sent is what's stored.
    let skip = skip_unchanged && file.is_none() && edit.is_none() && access.reads_all(&c, &patch);
    // Validated with the server-set fields the file brings; those are written in after, as
    // they are, `null`s included.
    let apply = |current: &Map<String, Value>, fields: Option<&Map<String, Value>>| {
        settle(current)?;
        access.writes(&c, &patch, Action::Update, Some(&unseen.seen(&c, current)))?;
        // A new file writes what it sets: the field rules judge what changes. The dry run
        // judges the name as sent, this run the one `reserve` numbered, which only it knows;
        // a refusal here gives up what was stored.
        // Its sets include taking away the stored file's `hashSkipped`, as a restore's do:
        // every server-set field a new file changes is a write the field rules judge.
        let sets = fields.map(|f| {
            let mut sets = f.clone();
            sets.entry("hashSkipped").or_insert(Value::Null);
            sets
        });
        let file = file_writes(sets.as_ref(), Some(current));
        access.writes(&c, &file, Action::Update, Some(current))?;
        let mut input = with_fields(&patch, fields);
        // Block rows and nodes sent without ids take the stored ones, so a list sent back
        // as it was compares as unchanged.
        if skip && let Value::Object(input) = &mut input {
            adopt_ids(c.schema.data(), input, current);
        }
        // Put back after validation, so an error's path is the same whether or not the
        // text held anything the caller can't read.
        let (mut next, own) = access
            .validate(&c, mode_for(copy), &input, Some(current))
            .map_err(ApiError::Validation)
            .and_then(|data| prepare_kept(&targets, &c, data, &unseen, Some(current)))
            .map_err(|e| {
                let doc = merged(c.schema.data(), &input, Some(current));
                access.hide(&c, e, Some(&doc))
            })?;
        if let Some(fields) = fields {
            // A new file is hashed, or skipped anew: the old file's mark goes with it,
            // judged above.
            next.data.remove("hashSkipped");
            next.data.extend(fields.clone());
        }
        Ok::<_, ApiError>((next, own))
    };
    // A URL is fetched only for a write that could pass: judged first without what its file
    // sets, which no other field's rules depend on, and again with it below.
    // So a paste faulty both in its file and elsewhere is told the other fault first. The
    // rules on what the file sets wait for it: only what differs from the stored file counts.
    if let Some(f) = &file
        && f.pasted(c.schema.upload.as_ref())?
    {
        let (dry, own) = apply(&stored, None)?;
        let own = own.as_ref().unwrap_or(&dry);
        check_links(&state, &access, &c, own, &link_ids(&c, &stored)).await?;
    }
    // Decoded only once the write is allowed. An edit makes its new file as a replacement
    // would arrive, and goes the same way from here.
    let checked = match (&c.schema.upload, file, &edit) {
        (Some(u), Some(file), _) => {
            Some((u, file.checked(&state, &access, &c, u, Some(id)).await?))
        }
        (Some(u), None, Some(e)) => edited(&state, &c, u, id, copy, e, deadline.limit.as_ref())
            .await?
            .map(|f| (u, f)),
        _ => None,
    };
    // A file a client put in storage, claimed above, is given up if the write is refused.
    let claimed = checked.as_ref().and_then(|(_, f)| f.claimed());
    let written = async {
        let would = checked.as_ref().map(|(u, f)| server_fields(u, f, &f.name));
        // Links the patch adds are checked against the stored document, then again against the
        // locked one, in case it changed in between.
        let (dry, own) = apply(&stored, would.as_ref())?;
        let own = own.as_ref().unwrap_or(&dry);
        let vouched = check_links(&state, &access, &c, own, &link_ids(&c, &stored)).await?;
        let saved = match &checked {
            Some((u, f)) => {
                let (scope, focal) = (scope_of(u, &dry.data), focal_of(&dry.data));
                Some(persist(&state, &c, u, f, &scope, focal, Some(id)).await?)
            }
            None => None,
        };
        taken_or_abandoned(
            &state,
            saved.as_ref(),
            in_tx(&state.pool, async |tx| {
                if moves {
                    folders::lock(tx).await?;
                }
                // The locked copy's folder, so only a change of it is judged.
                let mut filed_before = None;
                // The locked copy, when the write would change nothing.
                let mut unchanged = None;
                // The links the locked copy holds: what `filtered_links` keeps is what's
                // there under the lock, not what was read before it.
                let mut held = Held::new();
                // A copy not there is the update's to answer; any other failure, at once.
                let stale = match stale_in(tx, &c, id, copy, seen).await {
                    Err(ApiError::NotFound) => false,
                    stale => stale?,
                };
                let doc = documents::update_in(
                    tx,
                    c.id,
                    c.schema_version,
                    id,
                    copy,
                    actor,
                    guard.as_ref(),
                    |current| {
                        // Told only once the write's own checks pass, so it says nothing of a
                        // document the caller may not change.
                        if stale {
                            return Err(ApiError::Stale);
                        }
                        filed_before = current.get("folder").cloned();
                        let (mut next, own) = apply(current, saved.as_ref().map(|s| &s.fields))?;
                        let own = own.as_ref().unwrap_or(&next);
                        held = link_ids(&c, current);
                        vouched_links(&access, &c, own, &held, &vouched)?;
                        // Judged under the lock, on what would be stored: validated, with what
                        // the caller can't read put back, so it neither hides nor fakes a change.
                        if skip && next.data == *current {
                            unchanged = Some(next.data);
                            return Err(ApiError::Unchanged);
                        }
                        let from = checked.as_ref().and_then(|(_, f)| f.edits);
                        next.file = match (&saved, from) {
                            (Some(s), Some(from)) => {
                                focal_moved(&c, &patch, &stored, current)?;
                                FileChange::Edit {
                                    from,
                                    to: s.file.id,
                                }
                            }
                            (Some(s), None) => FileChange::Set(s.file.id),
                            (None, _) => {
                                focal_moved(&c, &patch, &stored, current)?;
                                FileChange::Keep
                            }
                        };
                        Ok(next)
                    },
                )
                .await;
                // After the row lock `update_in` took, and only once its checks pass [B9]: a
                // write that would change nothing is refused too.
                if doc.is_ok() || unchanged.is_some() {
                    locks::refuse_if_held(tx, check.as_ref(), &d).await?;
                }
                // A body is valid or not whatever the parameter says: the links the write would
                // check after it are checked before it's given up.
                if let Some(current) = &unchanged {
                    let sent = Sent::Keys(&sent);
                    let read = access.linked();
                    filtered_links(tx, &state, &access, &c, current, sent, &held, read).await?;
                }
                let doc = doc.map_err(|e| access.hide(&c, unique_error(&c, e), None))?;
                if moves {
                    folders::check_place(tx, id).await?;
                }
                let after = doc.data.0.get("folder");
                folders::check_filed(tx, &c, id, copy, filed_before.as_ref(), after).await?;
                let data = &doc.data.0;
                filtered_links(
                    tx,
                    &state,
                    &access,
                    &c,
                    data,
                    Sent::Keys(&sent),
                    &held,
                    access.linked(),
                )
                .await?;
                record(tx, &c, &doc, copy, actor.map(|a| a.id), autosave).await?;
                let sizes = match &saved {
                    Some(s) => queue_sizes(tx, &c, s.file.id).await?,
                    None => None,
                };
                Ok(End::Commit((doc, sizes)))
            }),
        )
        .await
    }
    .await;
    let written = or_give_up(&state, claimed, written).await;
    let (doc, sizes) = match locks::named(&state, &access, &d, written).await {
        // Nothing was written: the answer is the stored copy, as an update's would be. A
        // fresh read, so it shows any write that landed since the rollback.
        Err(ApiError::Unchanged) => (documents::get(&state.pool, c.id, id, copy).await?, None),
        r => r?,
    };
    let doc = waited(&state, &c, doc, copy, sizes.filter(|_| wait), deadline).await;
    respond(&state, &access, c, &doc, copy, 1).await
}

/// Whether `copy` of document `id` changed since `seen`, the `updatedAt` a client last
/// saw, locking it in `tx` first so nothing can change it before the write that follows.
/// Compared to the millisecond, as `read_back` compares times a client sends back. A copy
/// not there is `NotFound`, for the caller's own checks to judge.
pub(crate) async fn stale_in(
    tx: &mut sqlx::PgConnection,
    c: &Collection,
    id: Uuid,
    copy: DocCopy,
    seen: Option<OffsetDateTime>,
) -> Result<bool, ApiError> {
    let Some(seen) = seen else {
        return Ok(false);
    };
    let ms = |t: OffsetDateTime| t.unix_timestamp_nanos() / 1_000_000;
    let (_, at, ..) =
        documents::lock_with_time_in(tx, c.id, c.schema_version, id, copy, None, None).await?;
    Ok(ms(at) != ms(seen))
}

/// Writes to pause, by kind and document, once each: how a test puts another write between
/// an update's or a publish's read of its document and its lock. `ARMED` keeps the lookup
/// off every write.
static PAUSES: std::sync::Mutex<Vec<(&str, Uuid, Arc<Pause>)>> = std::sync::Mutex::new(Vec::new());
static ARMED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// A write held before it locks its document, until `resume`.
#[doc(hidden)]
#[derive(Default)]
pub struct Pause {
    reached: tokio::sync::Notify,
    go: tokio::sync::Notify,
}

impl Pause {
    /// Waits until the write has reached its pause.
    pub async fn reached(&self) {
        self.reached.notified().await;
    }

    pub fn resume(&self) {
        self.go.notify_one();
    }
}

/// Pauses the next update of document `id`, just after it reads the stored document and
/// before anything that follows: its checks, its file's work and its lock.
#[doc(hidden)]
pub fn pause_next_update(id: Uuid) -> Arc<Pause> {
    pause_next("update", id)
}

/// Pauses the next create that sends `id`, just after its check that the id is free and
/// before its insert.
#[doc(hidden)]
pub fn pause_next_create(id: Uuid) -> Arc<Pause> {
    pause_next("create", id)
}

/// Pauses the next `kind` write of document `id` where it calls `paused`.
pub(crate) fn pause_next(kind: &'static str, id: Uuid) -> Arc<Pause> {
    let pause = Arc::new(Pause::default());
    PAUSES.lock().unwrap().push((kind, id, pause.clone()));
    ARMED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    pause
}

pub(crate) async fn paused(kind: &str, id: Uuid) {
    if ARMED.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        return;
    }
    let found = {
        let mut all = PAUSES.lock().unwrap();
        let at = all.iter().position(|(k, doc, _)| *k == kind && *doc == id);
        at.map(|i| all.remove(i).2)
    };
    if let Some(p) = found {
        ARMED.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        p.reached.notify_one();
        p.go.notified().await;
    }
}

pub async fn delete(
    State(state): State<AppState>,
    access: Access,
    path: Result<Path<(String, String)>, PathRejection>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    // Checked again later; here so a key's 403 comes before a malformed ID's 404.
    access.scope(Action::Delete, &slug)?;
    let id = parse_id(&id)?;
    let c = collection(&state, &slug)?;
    access.may_write(Action::Delete, &c)?;
    let moving = match c.is_folders() {
        true => move_params(raw.as_deref())?,
        false => no_params(raw.as_deref()).map(|()| None)?,
    };
    let check = lock_check(&headers)?;
    let copy = access.write_copy(&c)?;
    let guard = access
        .write_guard(&state.pool, Action::Delete, &c, id)
        .await?;
    let actor = access.actor(Action::Delete, &c);
    // Folders never lock, so only the trash checks the header.
    match moving {
        Some(to) => {
            folders::delete_moving(&state, &access, &c, id, to, actor, guard.as_ref(), copy)
                .await?;
        }
        None => {
            let d = Doc { c: c.clone(), id };
            let trashed = in_tx::<_, ApiError>(&state.pool, async |tx| {
                // The documents row, then its lock [B9]: read before `delete_in` drops it.
                if check.is_some() {
                    documents::lock_for_delete_in(tx, c.id, id).await?;
                }
                let held = locks::holder(tx, check.as_ref(), &d).await?;
                // The trash drops the document's lock too. Its own refusals come first, so a
                // caller it refuses never learns who holds the lock.
                documents::delete_in(tx, c.id, id, actor, guard.as_ref(), copy)
                    .await
                    .map_err(|e| delete_error(&access, e))?;
                match held {
                    Some(user) => Err(ApiError::Held(user)),
                    None => Ok(End::Commit(())),
                }
            })
            .await;
            locks::named(&state, &access, &d, trashed).await?;
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

/// A 422 for a key in `input` naming no field, given before a file is looked at: `writes`
/// refuses a hidden key there, judged as unknown, so a key that is unknown answers alike.
fn unknown_first(
    access: &Access,
    c: &Collection,
    input: &Value,
    existing: Option<&Map<String, Value>>,
) -> Result<(), ApiError> {
    // Validated as `writes` validates it.
    let mode = match c.schema.drafts() {
        true => Mode::Draft,
        false => Mode::Full,
    };
    match access.validate(c, mode, input, existing) {
        Err(errors)
            if errors
                .iter()
                .any(|e| e.message.starts_with("unknown field")) =>
        {
            let doc = merged(c.schema.data(), input, existing);
            Err(access.hide(c, ApiError::Validation(errors), Some(&doc)))
        }
        _ => Ok(()),
    }
}

/// A delete's refusal: how many link here would count documents the caller may not be
/// able to see.
pub(crate) fn delete_error(access: &Access, e: DbError) -> ApiError {
    match e {
        DbError::Referenced(_) if !access.unscoped_admin() => {
            ApiError::Conflict("Other documents link to this one; remove those links first".into())
                .coded("linked")
        }
        e => e.into(),
    }
}

/// A page of the documents that link to this one, among those the caller may read.
pub async fn references(
    State(state): State<AppState>,
    access: Access,
    path: Result<Path<(String, String)>, PathRejection>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    // Checked again later; here so a key's 403 comes before a malformed ID's 404.
    access.scope(Action::Read, &slug)?;
    let id = parse_id(&id)?;
    let c = collection(&state, &slug)?;
    if !access.sees(&state.pool, &c, id).await? {
        return Err(ApiError::NotFound);
    }
    let (limit, page) = page_params(raw.as_deref())?;
    // Each link is seen only by who may read the copy holding it: a draft's, by who may
    // read that draft.
    let [published, drafts] = [false, true].map(|drafts| {
        let mut read = access.readable_with_globals(drafts);
        read.retain(|_, r| (r.copy == DocCopy::Draft) == drafts);
        read
    });
    let read = query::LinkReads {
        published: &published,
        drafts: &drafts,
    };
    let offset = (page - 1).saturating_mul(limit);
    // A link held in a field the caller can't read isn't theirs to see either. Admins
    // read every field, and see every link, so they can always tell what blocks a delete.
    let judge = |slug: &str, shape: &str| {
        let from = state.schemas.get(slug);
        hidden_prefix(shape, |p| {
            from.as_ref().is_some_and(|from| access.reads(from, p))
        })
    };
    let judge: Option<&Judge> = match access.caller().admin {
        true => None,
        false => Some(&judge),
    };
    let mut tx = query::snapshot(&state.pool).await?;
    let read = visible_references(&mut tx, id, &read, judge, limit, offset).await;
    // Ended now: an open snapshot holds up any index build until it's gone.
    let (docs, more) = tachyon_db::roll_back(tx, read).await?;
    Ok(Json(json!({
        "docs": docs,
        "limit": limit,
        "page": page,
        "hasNextPage": more,
    })))
}

/// What hides a link at a path shape (`query::path_shape`) of a collection, by slug: the
/// start of the shape to leave out, with all inside it, or `None` when the caller may
/// read it.
type Judge<'a> = dyn Fn(&str, &str) -> Option<String> + Sync + 'a;

/// The most links a references scan reads at once.
const BATCH: i64 = 500;

/// A page of the links to `id` the caller may see, read through one snapshot (`conn`).
/// With a `judge`, the links are scanned in order, in batches, each judged here; what it
/// hides is left out of the batches after, so a hidden field costs its links once. The
/// scan stops at the page's end: it reads the links up to there, a batch at a time.
async fn visible_references(
    conn: &mut sqlx::PgConnection,
    id: Uuid,
    read: &query::LinkReads<'_>,
    judge: Option<&Judge<'_>>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<Reference>, bool), DbError> {
    let mut hidden = Vec::new();
    let Some(judge) = judge else {
        return query::references_readable(conn, id, read, &hidden, limit, offset).await;
    };
    let end = offset.saturating_add(limit);
    let (mut seen, mut docs, mut last) = (0, Vec::new(), None);
    // From just what the page needs, doubling while links turn out hidden.
    let mut batch = end.saturating_add(1).min(BATCH);
    loop {
        let rows =
            query::references_after(&mut *conn, id, read, &hidden, last.as_ref(), batch).await?;
        let done = (rows.len() as i64) < batch;
        last = rows.last().cloned().or(last);
        for r in rows {
            if let Some(out) = judge(&r.collection, &query::path_shape(&r.path)) {
                let out = (r.collection, out);
                if !hidden.contains(&out) {
                    hidden.push(out);
                }
                continue;
            }
            if seen == end {
                return Ok((docs, true));
            }
            if seen >= offset {
                docs.push(r);
            }
            seen += 1;
        }
        if done {
            return Ok((docs, false));
        }
        batch = batch.saturating_mul(2).min(BATCH);
    }
}

/// The shortest start of `shape` that `reads` refuses, which hides everything inside it
/// too; `None` when `reads` allows the whole of it.
fn hidden_prefix(shape: &str, reads: impl Fn(&str) -> bool) -> Option<String> {
    if reads(shape) {
        return None;
    }
    let ends = shape.match_indices('.').map(|(i, _)| i);
    ends.chain([shape.len()])
        .map(|end| &shape[..end])
        .find(|start| !reads(start))
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tachyon_db::documents::{Prepared, Relation};
    use tokio::time::Instant;

    /// Ann, and a note linking to her at each of `paths`; how everyone reads both.
    async fn linked(pool: &sqlx::PgPool, paths: &[&str]) -> (Uuid, HashMap<Uuid, Readable>) {
        let mut read = HashMap::new();
        let mut ids = Vec::new();
        for slug in ["authors", "notes"] {
            let schema = serde_json::from_value(json!({"slug": slug, "fields": []})).unwrap();
            let c = tachyon_db::collections::create(pool, &schema)
                .await
                .unwrap();
            read.insert(c.id, Readable::published(None));
            ids.push(c.id);
        }
        let ann = documents::insert(pool, ids[0], 1, None, &Prepared::plain(Map::new()))
            .await
            .unwrap()
            .id;
        let relations = paths
            .iter()
            .map(|p| Relation {
                path: (*p).into(),
                at: (*p).into(),
                field: (*p).into(),
                collection_id: ids[0],
                id: ann,
            })
            .collect();
        let note = Prepared {
            relations,
            ..Prepared::plain(Map::new())
        };
        documents::insert(pool, ids[1], 1, None, &note)
            .await
            .unwrap();
        (ann, read)
    }

    /// Every page of the links to `ann` at `limit`, through `judge`: each page but the last
    /// is full and says another follows.
    async fn every_page(
        pool: &sqlx::PgPool,
        ann: Uuid,
        read: &query::LinkReads<'_>,
        judge: Option<&Judge<'_>>,
        limit: i64,
    ) -> Vec<String> {
        let mut out = Vec::new();
        for page in 0.. {
            let mut tx = query::snapshot(pool).await.unwrap();
            let (docs, more) = visible_references(&mut tx, ann, read, judge, limit, page * limit)
                .await
                .unwrap();
            out.extend(docs.iter().map(|r| r.path.clone()));
            if !more {
                assert!(docs.len() as i64 <= limit);
                return out;
            }
            assert_eq!(docs.len() as i64, limit, "page {page} is short");
        }
        unreachable!()
    }

    /// Links in a hidden rich text node field sit at every depth, each its own hidden start;
    /// paging past dozens of them, one link a page, stays exact.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn pages_stay_exact_past_hidden_links_at_every_depth(pool: sqlx::PgPool) {
        let mut paths = Vec::new();
        for i in 10..40 {
            let depth = ".content.0".repeat(i % 7);
            paths.push(format!("f{i}{depth}.attrs.fields.credit"));
            if i % 3 == 0 {
                paths.push(format!("f{i}.ok"));
            }
        }
        let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
        let (ann, published) = linked(&pool, &paths).await;
        let drafts = HashMap::new();
        let read = query::LinkReads {
            published: &published,
            drafts: &drafts,
        };
        let judge = |_: &str, shape: &str| hidden_prefix(shape, |p| !p.ends_with(".credit"));
        let every = every_page(&pool, ann, &read, None, 100).await;
        assert_eq!(every.len(), 40);
        let readable: Vec<String> = every
            .into_iter()
            .filter(|p| !p.ends_with(".credit"))
            .collect();
        assert_eq!(readable.len(), 10);
        for limit in [1, 2, 3, 7] {
            assert_eq!(
                every_page(&pool, ann, &read, Some(&judge), limit).await,
                readable,
                "{limit}"
            );
        }
    }

    /// The scan reads what the page needs, a batch at a time: a first page reads a couple of
    /// links however many hidden ones follow, and a later one past them all is handed back
    /// none of them once the first shows what hides them.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_scan_reads_in_bounded_batches(pool: sqlx::PgPool) {
        let (ann, published) = linked(&pool, &["secret"]).await;
        // Fifteen hundred more hidden links, older, and two readable ones, newer.
        for (ids, path) in [
            (
                "('00000000-0000-7000-8000-' || lpad(n::text, 12, '0'))",
                "secret",
            ),
            (
                "('ffffffff-ffff-7fff-bfff-' || lpad(n::text, 12, '0'))",
                "open",
            ),
        ] {
            let count = if path == "open" { 2 } else { 1500 };
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "WITH made AS (
                   INSERT INTO documents
                   SELECT (jsonb_populate_record(d, jsonb_build_object('id', {ids}::uuid))).*
                   FROM documents d, generate_series(1, $2) n
                   WHERE d.id = (SELECT from_doc FROM relations WHERE to_doc = $1 LIMIT 1)
                   RETURNING id, tenant_id)
                 INSERT INTO relations (tenant_id, from_doc, field_path, to_doc, copy)
                 SELECT tenant_id, id, '{path}', $1, 'published' FROM made"
            )))
            .bind(ann)
            .bind(count)
            .execute(&pool)
            .await
            .unwrap();
        }
        sqlx::query("ANALYZE relations, documents")
            .execute(&pool)
            .await
            .unwrap();
        let drafts = HashMap::new();
        let read = query::LinkReads {
            published: &published,
            drafts: &drafts,
        };
        let judged = std::sync::atomic::AtomicUsize::new(0);
        let judge = |_: &str, shape: &str| {
            judged.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            hidden_prefix(shape, |p| p != "secret")
        };
        let mut tx = query::snapshot(&pool).await.unwrap();
        let (docs, more) = visible_references(&mut tx, ann, &read, Some(&judge), 1, 0)
            .await
            .unwrap();
        assert_eq!(docs.len(), 1);
        assert!(more);
        let (scanned, fetched): (i64, i64) = sqlx::query_as(
            "SELECT seq_tup_read, idx_tup_fetch FROM pg_stat_xact_user_tables
             WHERE relname = 'relations'",
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert!(
            fetched > 0 && scanned + fetched < 100,
            "read {scanned} + {fetched} links"
        );
        assert_eq!(judged.swap(0, std::sync::atomic::Ordering::Relaxed), 2);

        let (docs, more) = visible_references(&mut tx, ann, &read, Some(&judge), 1, 1)
            .await
            .unwrap();
        assert_eq!(docs.len(), 1);
        assert!(!more);
        let judged = judged.into_inner();
        assert!(judged < 10, "judged {judged} links");
    }

    /// Each batch picks up where the last ended, so a deep page reads its links once,
    /// not again from the top for every batch.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_deep_page_reads_each_link_once(pool: sqlx::PgPool) {
        let (ann, published) = linked(&pool, &["open"]).await;
        sqlx::query(
            "WITH made AS (
               INSERT INTO documents
               SELECT (jsonb_populate_record(d, jsonb_build_object('id',
                 ('00000000-0000-7000-8000-' || lpad(n::text, 12, '0'))::uuid))).*
               FROM documents d, generate_series(1, 3000) n
               WHERE d.id = (SELECT from_doc FROM relations WHERE to_doc = $1 LIMIT 1)
               RETURNING id, tenant_id)
             INSERT INTO relations (tenant_id, from_doc, field_path, to_doc, copy)
             SELECT tenant_id, id, 'open', $1, 'published' FROM made",
        )
        .bind(ann)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("ANALYZE relations, documents")
            .execute(&pool)
            .await
            .unwrap();
        let drafts = HashMap::new();
        let read = query::LinkReads {
            published: &published,
            drafts: &drafts,
        };
        let judge = |_: &str, _: &str| None;
        let (offset, limit) = (2990, 1);
        let mut tx = query::snapshot(&pool).await.unwrap();
        let (docs, more) = visible_references(&mut tx, ann, &read, Some(&judge), limit, offset)
            .await
            .unwrap();
        assert_eq!(docs.len(), 1);
        assert!(more);
        let (scanned, fetched): (i64, i64) = sqlx::query_as(
            "SELECT seq_tup_read, idx_tup_fetch FROM pg_stat_xact_user_tables
             WHERE relname = 'relations'",
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let end = (offset + limit) as f64;
        assert!(
            ((scanned + fetched) as f64) < 2.5 * end,
            "read {scanned} + {fetched} links for a page ending at {end}"
        );
    }

    /// One hidden rich text field holds links at many depths, each a shape of its own;
    /// hiding the field hides them all at once, so the scan judges few of them.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_hidden_field_hides_every_shape_inside_it(pool: sqlx::PgPool) {
        let deep: Vec<String> = (1..=40)
            .map(|depth| format!("body{}.attrs.doc.value", ".content.0".repeat(depth)))
            .collect();
        let mut paths: Vec<&str> = deep.iter().map(String::as_str).collect();
        paths.push("open");
        let (ann, published) = linked(&pool, &paths).await;
        let drafts = HashMap::new();
        let read = query::LinkReads {
            published: &published,
            drafts: &drafts,
        };
        let judged = std::sync::atomic::AtomicUsize::new(0);
        let judge = |_: &str, shape: &str| {
            judged.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            hidden_prefix(shape, |p| p != "body" && !p.starts_with("body."))
        };
        let mut tx = query::snapshot(&pool).await.unwrap();
        let (docs, more) = visible_references(&mut tx, ann, &read, Some(&judge), 3, 0)
            .await
            .unwrap();
        assert_eq!(
            docs.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(),
            ["open"]
        );
        assert!(!more);
        let judged = judged.into_inner();
        assert!(judged < 10, "judged {judged} shapes");
    }

    /// What's inside a hidden field is matched by a LIKE pattern; a `_` or `%` in its name
    /// matches only itself.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_hidden_field_hides_only_what_its_name_says(pool: sqlx::PgPool) {
        let (ann, published) = linked(&pool, &["a_b.x", "a%.x", "aXb.x", "aYZ.x"]).await;
        let drafts = HashMap::new();
        let read = query::LinkReads {
            published: &published,
            drafts: &drafts,
        };
        let judge = |_: &str, shape: &str| {
            hidden_prefix(shape, |p| !p.starts_with("a_b") && !p.starts_with("a%"))
        };
        let mut tx = query::snapshot(&pool).await.unwrap();
        let (docs, _) = visible_references(&mut tx, ann, &read, Some(&judge), 10, 0)
            .await
            .unwrap();
        assert_eq!(
            docs.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(),
            ["aXb.x", "aYZ.x"]
        );
    }

    #[test]
    fn a_hidden_prefix_is_the_shortest_start_refused() {
        let reads = |p: &str| !p.starts_with("a.b");
        assert_eq!(hidden_prefix("a.b.c.d", reads).as_deref(), Some("a.b"));
        assert_eq!(hidden_prefix("a.bc", reads).as_deref(), Some("a.bc"));
        assert_eq!(hidden_prefix("a.c", reads), None);
        assert_eq!(hidden_prefix("gone", |_| false).as_deref(), Some("gone"));
    }

    fn schema(kind: &str) -> Collection {
        let schema = serde_json::from_value(json!({"slug": "site", "kind": kind, "fields": []}))
            .expect("a schema");
        Collection {
            id: Uuid::now_v7(),
            schema: sqlx::types::Json(schema),
            schema_version: 1,
            created_at: OffsetDateTime::now_utc(),
            updated_at: OffsetDateTime::now_utc(),
            builtin: false,
        }
    }

    /// Every status a document can hold reads back, and one it can't is told where publishing
    /// is, by the collection's kind.
    #[test]
    fn read_back_takes_every_status_a_document_holds() {
        let caller = Caller::default();
        for kind in ["collection", "global"] {
            let c = schema(kind);
            for status in ["draft", "published", "scheduled"] {
                let mut sent = json!({ "status": status });
                read_back(&c, &mut sent, c.id, None, &caller).expect(status);
                assert_eq!(sent, json!({}), "{kind}: {status}");
            }
            let mut sent = json!({"status": "live"});
            let Err(ApiError::Validation(errors)) = read_back(&c, &mut sent, c.id, None, &caller)
            else {
                panic!("{kind}: live is not a status");
            };
            let route = match kind {
                "global" => "/api/globals/site/publish",
                _ => "/api/site/{id}/publish",
            };
            assert!(errors[0].message.ends_with(route), "{}", errors[0].message);
        }
    }

    /// A live limit lowered below the wait's cap still ends the wait, a second before it.
    #[tokio::test]
    async fn a_lowered_limit_ends_the_wait() {
        let now = Instant::now();
        let limits = crate::TimeLimits {
            normal: Duration::from_secs(30),
            uploads: Duration::from_secs(600),
        };
        let limit = crate::Limit::new(now, now + limits.uploads, limits);
        let end = WaitEnd {
            cap: Some(now + Duration::from_secs(600)),
            limit: Some(limit.clone()),
        };
        assert_eq!(
            end.ends(),
            now + Duration::from_secs(599),
            "the cap, less a second"
        );
        limit.set(now + Duration::from_secs(20));
        assert_eq!(
            end.ends(),
            now + Duration::from_secs(19),
            "the live limit, less a second"
        );
    }
}
