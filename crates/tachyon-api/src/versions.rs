//! Publishing and history: `/api/{collection}/{id}/publish`, `…/unpublish`, `…/versions`,
//! `…/versions/{vid}`, `…/versions/{vid}/restore` and `…/diff`, and the same for globals
//! under `/api/globals/{slug}/…`. Versions are read at depth 0: links stay IDs.

use std::collections::HashSet;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, RawQuery, State};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tachyon_core::CollectionKind;
use tachyon_core::auth::Action;
use tachyon_core::history::diff_documents;
use tachyon_core::publish::changes;
use tachyon_core::uploads::SERVER_SET;
use tachyon_core::validate::Mode;
use tachyon_db::DbError;
use tachyon_db::DocCopy;
use tachyon_db::collections::Collection;
use tachyon_db::documents::{self, Document, FileChange, Prepared};
use tachyon_db::{files, versions};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::access::Access;
use crate::documents::{
    Pause, collection, mode_for, parse_id, pause_next, paused, record, unique_error,
};
use crate::files::{direct_urls, fill_upload_urls};
use crate::globals::global;
use crate::params::{diff_params, no_params, page_params};
use crate::populate::{
    Sent, check_links, filtered_links, link_ids, link_targets, prepare, published_links,
    vouched_links,
};
use crate::uploads::{file_writes, keep_server_set};
use crate::{ApiError, AppState};

/// The document a route names: one of a collection, or a global's own.
pub(crate) struct Doc {
    pub(crate) c: Arc<Collection>,
    pub(crate) id: Uuid,
}

impl Doc {
    pub(crate) fn global(&self) -> bool {
        self.c.schema.kind == CollectionKind::Global
    }

    /// What changing it is called: a global is only ever updated as a whole.
    fn update(&self) -> Action {
        match self.global() {
            true => Action::UpdateGlobal,
            false => Action::Update,
        }
    }
}

/// A collection's document, with a key's 403 for `action` coming before a bad ID's 404.
pub(crate) fn in_collection(
    state: &AppState,
    access: &Access,
    action: Action,
    slug: &str,
    id: &str,
) -> Result<Doc, ApiError> {
    access.scope(action, slug)?;
    let id = parse_id(id)?;
    Ok(Doc {
        c: collection(state, slug)?,
        id,
    })
}

/// A global's document.
pub(crate) fn of_global(state: &AppState, slug: String) -> Result<Doc, ApiError> {
    let c = global(state, Ok(Path(slug)))?;
    Ok(Doc { id: c.id, c })
}

/// The document just written, as `copy`, the way a save answers.
async fn answer(
    state: &AppState,
    access: &Access,
    d: &Doc,
    doc: &Document,
    copy: DocCopy,
) -> Result<Json<Value>, ApiError> {
    match d.global() {
        true => crate::globals::respond(state, access, d.c.clone(), doc, copy, 1).await,
        false => crate::documents::respond(state, access, d.c.clone(), doc, copy, 1).await,
    }
}

/// The most names `onlyFields` may hold.
const MAX_ONLY_FIELDS: usize = 1000;

/// What a publish may ask for: that the draft is still the one read at `updatedAt`, that
/// it changes nothing outside `onlyFields`, and that a draft equal to the published copy
/// is left as it is.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PublishBody {
    updated_at: Option<String>,
    only_fields: Option<Vec<String>>,
    #[serde(default)]
    skip_unchanged: bool,
}

impl PublishBody {
    /// No body at all (or only whitespace) is none of it, as before there was one.
    fn read(body: &[u8]) -> Result<Self, ApiError> {
        if body.trim_ascii().is_empty() {
            return Ok(Self::default());
        }
        let body: Self =
            serde_json::from_slice(body).map_err(|e| ApiError::BadRequest(format!("body: {e}")))?;
        if body
            .only_fields
            .as_ref()
            .is_some_and(|f| f.len() > MAX_ONLY_FIELDS)
        {
            return Err(ApiError::BadRequest(format!(
                "onlyFields can name at most {MAX_ONLY_FIELDS} fields"
            )));
        }
        Ok(body)
    }

    fn updated_at(&self) -> Result<Option<OffsetDateTime>, ApiError> {
        self.updated_at
            .as_deref()
            .map(|at| OffsetDateTime::parse(at, &Rfc3339))
            .transpose()
            .map_err(|_| ApiError::BadRequest("`updatedAt` must be an RFC 3339 date-time".into()))
    }
}

/// Publishes the draft: it must pass full validation, and link only to documents that are
/// published and that the caller may read.
async fn publish_doc(
    state: &AppState,
    access: &Access,
    d: Doc,
    raw: Option<String>,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let c = &d.c;
    // A collection's handler checked it before reading the ID.
    if d.global() {
        access.scope(Action::Publish, &c.schema.slug)?;
    }
    no_params(raw.as_deref())?;
    let guard = access.publish_guard(&state.pool, c, d.id).await?;
    let targets = link_targets(state, c).await?;
    // Read now, not under the lock; refused only once the lock says they may publish it,
    // so whoever may not is refused whatever they sent.
    let body = PublishBody::read(&body).and_then(|b| Ok((b.updated_at()?, b)));
    paused("publish", d.id).await;
    let mut tx = state.pool.begin().await.map_err(DbError::from)?;
    let (draft, updated_at, created_by, other_file) = documents::lock_with_time_in(
        &mut tx,
        c.id,
        c.schema_version,
        d.id,
        DocCopy::Draft,
        guard.filter.as_ref(),
        guard.owner,
    )
    .await?;
    let (at, body) = body?;
    if at.is_some_and(|at| at != updated_at) {
        return Err(ApiError::Stale);
    }
    if body.skip_unchanged || body.only_fields.is_some() {
        let published = match documents::get(&mut *tx, c.id, d.id, DocCopy::Published).await {
            Ok(doc) => Some(doc),
            Err(DbError::NotFound) => None,
            Err(e) => return Err(e.into()),
        };
        let fields = c.schema.data();
        let copy = published.as_ref().map(|p| &p.data.0);
        let mut differ = changes(fields, &draft, copy, created_by);
        // A new file can look the same as the live one, down to its name and length.
        if other_file && copy.is_some() {
            for f in SERVER_SET {
                if !differ.iter().any(|d| d == f) {
                    differ.push(f.to_string());
                }
            }
        }
        // Skipping for a caller who can't read every field would tell them whether a
        // hidden one matches the live copy, so for them it always publishes.
        if body.skip_unchanged
            && fields.iter().all(|f| access.reads_whole(c, &f.name))
            && let Some(p) = &published
            && differ.is_empty()
        {
            tx.rollback().await.map_err(DbError::from)?;
            return answer(state, access, &d, p, DocCopy::Published).await;
        }
        if let Some(only) = &body.only_fields {
            let only: HashSet<&str> = only.iter().map(String::as_str).collect();
            let changed = outside_paths(fields, "", differ, &draft, copy, &only);
            // A field the caller can't read, or that holds one, blocks even when named, so
            // naming hidden fields can't find out which of them changed.
            let (fields, hidden): (Vec<_>, Vec<_>) = changed
                .into_iter()
                .map(|(f, named)| (access.reads_whole(c, &f), named, f))
                .filter(|(read, named, _)| !read || !named)
                .partition(|(read, _, _)| *read);
            if !fields.is_empty() || !hidden.is_empty() {
                let fields = fields.into_iter().map(|(_, _, f)| f).collect();
                let hidden = hidden.len();
                return Err(ApiError::OutsideFields { fields, hidden });
            }
        }
    }
    let prepared = access
        .validate(c, Mode::Full, &json!({}), Some(&draft))
        .map_err(ApiError::Validation)
        .and_then(|data| prepare(&targets, c, data, Some(&draft)))
        .map_err(|e| access.hide(c, e, Some(&draft)))?;
    published_links(&mut tx, state, access, c, &prepared)
        .await
        .map_err(|e| access.hide(c, e, Some(&draft)))?;
    let doc = documents::publish_in(&mut tx, c, d.id, Some(&prepared), access.user_id())
        .await
        .map_err(|e| access.hide(c, unique_error(c, e.into()), None))?;
    tx.commit().await.map_err(DbError::from)?;
    answer(state, access, &d, &doc, DocCopy::Published).await
}

/// The paths under `prefix` whose change publishing would ship, each with whether `only`
/// names it. `differ` are the changed fields of `fields`, judged against `published`. A
/// group `only` names part of (`seo.title`) is judged by its subfields; any other changed
/// field is one path, the whole of it.
fn outside_paths(
    fields: &[tachyon_core::Field],
    prefix: &str,
    differ: Vec<String>,
    draft: &Map<String, Value>,
    published: Option<&Map<String, Value>>,
    only: &HashSet<&str>,
) -> Vec<(String, bool)> {
    let fields = tachyon_core::schema::data_fields(fields);
    let mut out = vec![];
    for name in differ {
        let path = format!("{prefix}{name}");
        let below = format!("{path}.");
        let group = fields
            .iter()
            .find(|f| f.name == name)
            .and_then(|f| match &f.kind {
                tachyon_core::FieldKind::Group { fields } => Some(fields),
                _ => None,
            });
        let partly = !only.contains(path.as_str()) && only.iter().any(|o| o.starts_with(&below));
        if let (Some(subfields), true) = (group, partly) {
            let empty = Map::new();
            let draft = draft
                .get(&name)
                .and_then(Value::as_object)
                .unwrap_or(&empty);
            let published = published.and_then(|p| p.get(&name)?.as_object());
            let differ = changes(subfields, draft, published, None);
            let inner = outside_paths(subfields, &below, differ, draft, published, only);
            // Judged differently from the whole and found nothing: the whole still counts.
            if !inner.is_empty() {
                out.extend(inner);
                continue;
            }
        }
        let named = only.contains(path.as_str());
        out.push((path, named));
    }
    out
}

/// Pauses the next publish of document `id` before it locks the draft, as
/// `pause_next_update` does an update.
#[doc(hidden)]
pub fn pause_next_publish(id: Uuid) -> Arc<Pause> {
    pause_next("publish", id)
}

/// Takes the published copy down; the draft stays.
async fn unpublish_doc(
    state: &AppState,
    access: &Access,
    d: Doc,
    raw: Option<String>,
) -> Result<Json<Value>, ApiError> {
    let c = &d.c;
    // A collection's handler checked it before reading the ID.
    if d.global() {
        access.scope(Action::Publish, &c.schema.slug)?;
    }
    no_params(raw.as_deref())?;
    let guard = access.publish_guard(&state.pool, c, d.id).await?;
    // The answer is the draft, its links read as a draft's are.
    let copy = access.write_copy(c)?;
    let mut tx = state.pool.begin().await.map_err(DbError::from)?;
    documents::lock_in(
        &mut tx,
        c.id,
        c.schema_version,
        d.id,
        DocCopy::Draft,
        guard.filter.as_ref(),
        guard.owner,
    )
    .await?;
    let doc = documents::unpublish_in(&mut tx, c, d.id, access.user_id()).await?;
    tx.commit().await.map_err(DbError::from)?;
    answer(state, access, &d, &doc, copy).await
}

/// A page of versions, newest first, without their data.
async fn list_versions(
    state: &AppState,
    access: &Access,
    d: Doc,
    raw: Option<String>,
) -> Result<Json<Value>, ApiError> {
    let drafts = access.versions_of(&state.pool, &d.c, d.id).await?;
    let (limit, page) = page_params(raw.as_deref())?;
    let offset = (page - 1)
        .checked_mul(limit)
        .ok_or_else(|| ApiError::BadRequest("page is too large".into()))?;
    let mut docs = versions::list(&state.pool, d.id, drafts, limit + 1, offset).await?;
    let more = docs.len() as i64 > limit;
    docs.truncate(limit as usize);
    Ok(Json(json!({
        "docs": docs,
        "limit": limit,
        "page": page,
        "hasNextPage": more,
    })))
}

/// Version `vid` of the document, as stored: a 404 when it was a draft and `drafts` (from
/// `versions_of`) says the caller can't read those.
async fn stored_version(
    state: &AppState,
    d: &Doc,
    vid: &str,
    drafts: bool,
) -> Result<versions::Version, ApiError> {
    let vid = parse_id(vid)?;
    let v = versions::get(&state.pool, d.id, vid).await?;
    match v.kind == DocCopy::Draft.as_str() && !drafts {
        true => Err(ApiError::NotFound),
        false => Ok(v),
    }
}

/// `stored_version`, without the fields the caller can't read.
async fn version(
    state: &AppState,
    access: &Access,
    d: &Doc,
    vid: &str,
    drafts: bool,
) -> Result<versions::Version, ApiError> {
    let mut v = stored_version(state, d, vid, drafts).await?;
    if let Some(data) = v.data.take() {
        let mut data = stripped(access, &d.c, data);
        // A bucket link only while the document still holds the version's file; an old one
        // links to the route, which serves a version-only file to nobody.
        let key = match (v.file_id, direct_urls(state, access, &d.c)) {
            (Some(file), true) => {
                let key = files::get(&state.pool, file).await?.key;
                let now = files::published_keys(&state.pool, &[d.id]).await?;
                now.get(&d.id).is_some_and(|k| *k == key).then_some(key)
            }
            _ => None,
        };
        fill_upload_urls(state, access, &d.c, d.id, &mut data, key.as_deref());
        v.data = Some(data);
    }
    Ok(v)
}

fn stripped(access: &Access, c: &Collection, data: Map<String, Value>) -> Map<String, Value> {
    let mut value = Value::Object(data);
    access.strip(c, &mut value);
    match value {
        Value::Object(data) => data,
        _ => Map::new(),
    }
}

async fn get_version(
    state: &AppState,
    access: &Access,
    d: Doc,
    vid: String,
    raw: Option<String>,
) -> Result<Json<Value>, ApiError> {
    let drafts = access.versions_of(&state.pool, &d.c, d.id).await?;
    no_params(raw.as_deref())?;
    Ok(Json(json!(version(state, access, &d, &vid, drafts).await?)))
}

/// What a restore of `version` writes over `current`: the version's value of each field
/// the caller may write with `action` (its absence too), and the current value of each
/// they may not.
fn restored(
    access: &Access,
    c: &Collection,
    action: Action,
    version: &Map<String, Value>,
    current: &Map<String, Value>,
) -> Map<String, Value> {
    let mut out = Map::new();
    for f in c.schema.data() {
        let theirs = version.get(&f.name);
        let sent = json!({ &f.name: theirs.cloned().unwrap_or(Value::Null) });
        let keep = match access.writes(c, &sent, action, Some(current)) {
            Ok(()) => theirs,
            Err(_) => current.get(&f.name),
        };
        if let Some(v) = keep {
            out.insert(f.name.clone(), v.clone());
        }
    }
    out
}

/// Writes a version back: into the draft with drafts (checked as a draft save is), else
/// into what's published. It never publishes.
async fn restore_version(
    state: &AppState,
    access: &Access,
    d: Doc,
    vid: String,
    raw: Option<String>,
) -> Result<Json<Value>, ApiError> {
    let c = &d.c;
    let action = d.update();
    access.scope(action, &c.schema.slug)?;
    if !d.global() {
        access.may_write(action, c)?;
    }
    no_params(raw.as_deref())?;
    let drafts = access.versions_of(&state.pool, c, d.id).await?;
    let v = stored_version(state, &d, &vid, drafts).await?;
    // The copy gets the version's stored file back too.
    let file = v.file_id.map_or(FileChange::Clear, FileChange::Set);
    let data = v.data.unwrap_or_default();
    let copy = access.write_copy(c)?;
    let guard = match d.global() {
        true => access.global_guard(c)?,
        false => access.write_guard(&state.pool, action, c, d.id).await?,
    };
    // As an update checks it: against the stored copy, then again against the locked one.
    let stored = documents::get(&state.pool, c.id, d.id, copy).await?.data.0;
    let targets = link_targets(state, c).await?;
    let apply = |current: &Map<String, Value>, data: &Map<String, Value>| {
        // The version's file writes back what it sets, so the field rules judge what that
        // changes, as they judge a replacement's.
        if c.schema.upload.is_some() {
            let sets: Map<String, Value> = SERVER_SET
                .iter()
                .map(|k| ((*k).into(), data.get(*k).cloned().unwrap_or(Value::Null)))
                .collect();
            let file = file_writes(Some(&sets), Some(current));
            access.writes(c, &file, action, Some(current))?;
        }
        let next = restored(access, c, action, data, current);
        // Replaces the copy whole: what the version lacks, the copy loses. Text it shares
        // with the copy, unchanged, is carried over as a write that doesn't send it is.
        access
            .validate_restore(c, mode_for(copy), &Value::Object(next.clone()), current)
            .map_err(ApiError::Validation)
            .and_then(|data| prepare(&targets, c, data, Some(current)))
            .map(|mut p| {
                // The version's file comes back, so what describes it does too, as stored.
                keep_server_set(c, data, &mut p.data);
                Prepared { file, ..p }
            })
            .map_err(|e| access.hide(c, e, Some(&next)))
    };
    let vouched = check_links(
        state,
        access,
        c,
        &apply(&stored, &data)?,
        &link_ids(c, &stored),
    )
    .await?;
    let actor = access.actor(action, c);
    // The version's file comes back under a free name, as a trash restore's does: a write
    // that renames its sizes is rolled back, their objects copied with nothing locked, and
    // tried again.
    let mut copied = crate::media_jobs::Copied::default();
    for _ in 0..crate::media_jobs::RESTORE_TRIES {
        let mut tx = state.pool.begin().await.map_err(DbError::from)?;
        let data = match v.file_id.filter(|_| c.schema.upload.is_some()) {
            Some(file) => {
                // The hash walk may have hashed the file since `data` was read: its hashes
                // come from the file row, read under the locks the write takes, in its
                // order (the document, then its old and new files together in ID order), so
                // the walk can't land in between.
                documents::lock_in(
                    &mut tx,
                    c.id,
                    c.schema_version,
                    d.id,
                    copy,
                    guard.as_ref(),
                    None,
                )
                .await
                .map_err(|e| access.hide(c, e.into(), None))?;
                let held = documents::file_of(&mut *tx, c.id, d.id, copy).await?;
                files::lock_in(&mut tx, &[held, Some(file)]).await?;
                let row = files::get(&mut *tx, file).await?;
                let mut data = data.clone();
                // From the locked row, not the version read before the lock: a hash or a
                // skip landing in between is kept.
                let skipped = row.stored_sha256.is_none() && row.hash_skipped_at.is_some();
                if row.stored_sha256.is_some() {
                    data.insert("sha256".into(), row.sha256.into());
                    data.insert("storedSha256".into(), row.stored_sha256.into());
                }
                match skipped {
                    true => data.insert("hashSkipped".into(), true.into()),
                    false => data.remove("hashSkipped"),
                };
                data
            }
            None => data.clone(),
        };
        let mut doc = documents::update_in(
            &mut tx,
            c.id,
            c.schema_version,
            d.id,
            copy,
            actor,
            guard.as_ref(),
            |current| {
                let next = apply(current, &data)?;
                vouched_links(access, c, &next, &link_ids(c, current), &vouched)?;
                Ok(next)
            },
        )
        .await
        .map_err(|e| access.hide(c, unique_error(c, e), None))?;
        let renamed = files::renumber_in(&mut tx, d.id).await?;
        if !copied.covers(&renamed) {
            drop(tx);
            copied.copy(state, &renamed).await?;
            continue;
        }
        if !renamed.is_empty() {
            doc = documents::get(&mut *tx, c.id, d.id, copy).await?;
        }
        filtered_links(
            &mut tx,
            state,
            access,
            c,
            &doc.data.0,
            Sent::All,
            access.linked(),
        )
        .await?;
        record(&mut tx, c, &doc, copy, actor.map(|a| a.id), false).await?;
        crate::media_jobs::forget_old_in(&mut tx, &renamed).await?;
        tx.commit().await.map_err(DbError::from)?;
        return answer(state, access, &d, &doc, copy).await;
    }
    Err(ApiError::Conflict(
        "its file was renamed while the version was being restored; try again".into(),
    ))
}

/// One side of a diff, without the fields the caller can't read: a version (which needs
/// `readVersions`), `draft` (`readDrafts`) or `published` (`read`). Refused or missing is
/// a 404.
async fn side(
    state: &AppState,
    access: &Access,
    d: &Doc,
    which: &str,
) -> Result<Map<String, Value>, ApiError> {
    let copy = match which {
        "draft" if !d.c.schema.drafts() => {
            return Err(ApiError::BadRequest(format!(
                "`draft`: `{}` has no drafts",
                d.c.schema.slug
            )));
        }
        "draft" => DocCopy::Draft,
        "published" => DocCopy::Published,
        vid => {
            let drafts = access.versions_of(&state.pool, &d.c, d.id).await?;
            return Ok(version(state, access, d, vid, drafts)
                .await?
                .data
                .unwrap_or_default());
        }
    };
    let doc = access
        .read_copy(&state.pool, &d.c, d.id, copy)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(stripped(access, &d.c, doc.data.0))
}

async fn diff_doc(
    state: &AppState,
    access: &Access,
    d: Doc,
    raw: Option<String>,
) -> Result<Json<Value>, ApiError> {
    let (from, to) = diff_params(raw.as_deref())?;
    let before = side(state, access, &d, &from).await?;
    let after = side(state, access, &d, &to).await?;
    let changes = diff_documents(d.c.schema.data(), &before, &after);
    Ok(Json(json!({ "from": from, "to": to, "changes": changes })))
}

pub(crate) type DocPath = Result<Path<(String, String)>, PathRejection>;
type VersionPath = Result<Path<(String, String, String)>, PathRejection>;
pub(crate) type GlobalPath = Result<Path<String>, PathRejection>;
type GlobalVersionPath = Result<Path<(String, String)>, PathRejection>;

pub async fn publish(
    State(state): State<AppState>,
    access: Access,
    path: DocPath,
    RawQuery(raw): RawQuery,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    let d = in_collection(&state, &access, Action::Publish, &slug, &id)?;
    publish_doc(&state, &access, d, raw, body).await
}

pub async fn unpublish(
    State(state): State<AppState>,
    access: Access,
    path: DocPath,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    let d = in_collection(&state, &access, Action::Publish, &slug, &id)?;
    unpublish_doc(&state, &access, d, raw).await
}

pub async fn list(
    State(state): State<AppState>,
    access: Access,
    path: DocPath,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    let d = in_collection(&state, &access, Action::ReadVersions, &slug, &id)?;
    list_versions(&state, &access, d, raw).await
}

pub async fn get(
    State(state): State<AppState>,
    access: Access,
    path: VersionPath,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id, vid)) = path.map_err(|_| ApiError::NotFound)?;
    let d = in_collection(&state, &access, Action::ReadVersions, &slug, &id)?;
    get_version(&state, &access, d, vid, raw).await
}

pub async fn restore(
    State(state): State<AppState>,
    access: Access,
    path: VersionPath,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id, vid)) = path.map_err(|_| ApiError::NotFound)?;
    let d = in_collection(&state, &access, Action::Update, &slug, &id)?;
    restore_version(&state, &access, d, vid, raw).await
}

pub async fn diff(
    State(state): State<AppState>,
    access: Access,
    path: DocPath,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    // Each side checks its own right; reading is the least any of them needs.
    let d = in_collection(&state, &access, Action::Read, &slug, &id)?;
    diff_doc(&state, &access, d, raw).await
}

pub async fn publish_global(
    State(state): State<AppState>,
    access: Access,
    path: GlobalPath,
    RawQuery(raw): RawQuery,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    publish_doc(&state, &access, of_global(&state, slug)?, raw, body).await
}

pub async fn unpublish_global(
    State(state): State<AppState>,
    access: Access,
    path: GlobalPath,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    unpublish_doc(&state, &access, of_global(&state, slug)?, raw).await
}

pub async fn list_global(
    State(state): State<AppState>,
    access: Access,
    path: GlobalPath,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    list_versions(&state, &access, of_global(&state, slug)?, raw).await
}

pub async fn get_global(
    State(state): State<AppState>,
    access: Access,
    path: GlobalVersionPath,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, vid)) = path.map_err(|_| ApiError::NotFound)?;
    get_version(&state, &access, of_global(&state, slug)?, vid, raw).await
}

pub async fn restore_global(
    State(state): State<AppState>,
    access: Access,
    path: GlobalVersionPath,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, vid)) = path.map_err(|_| ApiError::NotFound)?;
    restore_version(&state, &access, of_global(&state, slug)?, vid, raw).await
}

pub async fn diff_global(
    State(state): State<AppState>,
    access: Access,
    path: GlobalPath,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    diff_doc(&state, &access, of_global(&state, slug)?, raw).await
}
