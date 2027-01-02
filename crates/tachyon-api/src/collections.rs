//! `/api/admin/collections`: changing schemas takes the Schemas ability, as does reading
//! them whole. Anyone else signed in, or a key without the admin scope, reads each schema
//! as they can read its documents (see `shown`).
//!
//! A change or preview too big to finish inside its request (over `[jobs] schema_inline_rows`) runs on a
//! job worker instead: the route answers 202 with the job, which `GET /api/admin/jobs/{id}`
//! reports on until it holds what the route would have answered.

use std::collections::HashMap;

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use tachyon_core::access;
use tachyon_core::auth::Action;
use tachyon_core::diff::Renames;
use tachyon_core::{
    CollectionKind, CollectionSchema, Field, FieldError, SchemaError, built_in_fields_json,
    check_status_referrers, check_upload_referrers, explain_parse_error,
};
use tachyon_db::collections::{self, Collection, DeleteError};
use tachyon_db::indexes::{BUSY, reconcile_indexes, reconcile_indexes_by};
use tachyon_db::jobs::{self, Job, NewJob};
use tachyon_db::schema_change::{self, ChangeError, Prebuilt, Save};
use tachyon_db::{DbError, End, in_tx};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::access::Access;
use crate::auth::authorize;
use crate::auth::principal::Principal;
use crate::documents::json_body;
use crate::jobs::{Code, JobError, LEASE, keep_leased};
use crate::schemas::Indexing;
use crate::{ApiError, AppState, UploadLimits};
use tachyon_media::storage::check_prefix;

/// The most rows (documents, trashed ones included, and their versions) a schema change or
/// preview scans inside its request; a bigger one runs on a job worker. The default for
/// `[jobs] schema_inline_rows`.
pub(crate) const INLINE_ROWS: i64 = 2_000;

/// The jobs a change and a preview too big for their request become.
pub(crate) const SCHEMA_CHANGE: &str = "schema_change";
pub(crate) const SCHEMA_PREVIEW: &str = "schema_preview";
/// A new collection whose indexes take too long to build inside its request.
pub(crate) const SCHEMA_CREATE: &str = "schema_create";
/// A collection or global whose delete scans too many rows for its request.
pub(crate) const SCHEMA_DELETE: &str = "schema_delete";

/// A schema as the routes answer it, beside what's worked out on read and never stored or
/// taken back: `builtin`, for the system's own collections, and `dataOnly`, the fields only
/// stored data has (see `CollectionSchema::data_only`). Its `labels`, and its block types',
/// are always there, made from the slug where the schema has none, so every client names
/// them alike.
fn to_json(c: &Collection) -> Value {
    entry_json(c, &c.schema.data_only())
}

fn entry_json(c: &Collection, data_only: &[Field]) -> Value {
    let mut schema = c.schema.clone();
    schema.fill_labels();
    let schema = schema.to_compact_json();
    json!({
        "id": c.id,
        "schemaVersion": c.schema_version,
        "schema": schema,
        "builtin": c.is_folders() || c.schema.slug == tachyon_db::auth::USERS,
        "dataOnly": built_in_fields_json(data_only),
    })
}

/// Answers `e` at its place in the schema sent (`fields.1.fields.0.maxLength`), or at no
/// path when it's about another schema or has no place.
fn schema_error(e: SchemaError) -> ApiError {
    // Each `At` its own path.
    if let SchemaError::Several(all) = e {
        let errors = all.into_iter().map(|e| match e {
            SchemaError::At { path, message } => FieldError { path, message },
            e => FieldError {
                path: e.path().unwrap_or_default().to_owned(),
                message: e.into_unlocated().to_string(),
            },
        });
        return ApiError::Validation(errors.collect());
    }
    let (place, e) = match e {
        SchemaError::Located { path, source } => (Some(path), source.into_unlocated()),
        e => (None, e),
    };
    match e {
        SchemaError::Referenced(m) => return ApiError::Conflict(m).coded("referenced"),
        // About the owner's own `folders`, which no schema refers to.
        SchemaError::FoldersTaken(m) => return ApiError::Conflict(m),
        _ => {}
    }
    let breaks = matches!(e, SchemaError::Breaks(_));
    let refused = ApiError::Validation(vec![match e {
        SchemaError::At { path, message } => FieldError {
            path: place.unwrap_or(path),
            message,
        },
        // Its message starts with the option's path (`url: ...`); a prefix with a space is
        // a sentence, not a path.
        // shortcut: assumes no author-typed key sits in the prefix; locate an error at its
        // source (as header names are) when one does.
        SchemaError::InvalidOption(message) => FieldError {
            path: place.unwrap_or_else(|| {
                message
                    .split_once(": ")
                    .map(|(p, _)| p)
                    .filter(|p| !p.contains(' '))
                    .unwrap_or_default()
                    .to_owned()
            }),
            message,
        },
        e => FieldError {
            path: place.unwrap_or_default(),
            message: e.to_string(),
        },
    }]);
    match breaks {
        true => refused.coded("referenced"),
        false => refused,
    }
}

/// Parses a schema, refusing unknown keys. Check it with `saved`, once its shared blocks are
/// in place.
fn parse_schema(value: &Value) -> Result<CollectionSchema, ApiError> {
    CollectionSchema::check_option_types(value).map_err(schema_error)?;
    let mut schema = CollectionSchema::deserialize(value)
        .map_err(|e| ApiError::BadRequest(explain_parse_error(value, &e)))?;
    schema.reject_unknown_options(value).map_err(schema_error)?;
    // Labels the slug makes anyway, as every answer fills them in, aren't stored: a schema
    // sent back as read is no change, and an export keeps what its author wrote.
    schema.drop_derived_labels();
    Ok(schema)
}

/// Every schema as it would be with `schema` saved (see `Schemas::with_saved`), after
/// checking `schema` with its shared blocks in place, since a select or condition may
/// reach into one. Unknown keys were refused first: a typo such as `nmae` should be named,
/// not reported as a bad name. `at` is the route's slug of the stored schema it changes,
/// `None` when `schema` is to be created.
fn saved(
    state: &AppState,
    schema: &CollectionSchema,
    at: Option<&str>,
    renames: &Renames,
) -> Result<Vec<CollectionSchema>, ApiError> {
    let new = at.is_none();
    // Folders can't be on while the slug is taken by a collection or global of the owner's.
    if schema.folders
        && state
            .schemas
            .get(tachyon_db::folders::FOLDERS)
            .is_some_and(|c| !c.is_folders())
    {
        return Err(ApiError::Conflict(tachyon_db::folders::TAKEN.into()));
    }
    // A new `folders` is the owner's own (see `tachyon_db::folders::give_way_in`).
    let builtin = !new
        && state
            .schemas
            .get(&schema.slug)
            .is_some_and(|c| c.is_folders());
    // Slug and block rules first, so a bad slug isn't reported as a missing reference.
    if schema.block_refs().is_empty() {
        schema.check_as(builtin).map_err(schema_error)?;
    }
    let world = state.schemas.with_saved(schema).map_err(schema_error)?;
    world[0].check_as(builtin).map_err(schema_error)?;
    // By the route's slug, not the body's, so a body naming another collection can't
    // borrow its value. From the cache, for an early answer: the change compares with its
    // locked row again (`Save::allow_skip_safe_fetch`), which is what counts.
    let stored = at.and_then(|slug| state.schemas.get(slug));
    world[0]
        .check_slug_sources(stored.as_ref().map(|c| &c.schema.0), renames)
        .map_err(schema_error)?;
    check_upload(
        &state.media.limits(),
        schema,
        stored.as_ref().map(|c| &c.schema.0),
    )
    .map_err(|e| ApiError::Validation(vec![e]))?;
    Ok(world)
}

pub use tachyon_core::uploads::SKIP_REFUSED;

/// The parts of `upload` that depend on this server: the storage it names, `skipSafeFetch`,
/// `staticDir` and the pixel cap. `stored` is the schema as saved, if it is. The error is at
/// its path, such as `upload.storage`. The schema routes and `tachyon schema apply` both run it.
pub fn check_upload(
    limits: &UploadLimits,
    schema: &CollectionSchema,
    stored: Option<&CollectionSchema>,
) -> Result<(), FieldError> {
    let Some(u) = &schema.upload else {
        return Ok(());
    };
    let refuse = |path: &str, message: String| {
        Err(FieldError {
            path: path.into(),
            message,
        })
    };
    match limits.storages.get(&u.storage) {
        None => {
            let names: Vec<&str> = limits.storages.keys().map(String::as_str).collect();
            return refuse(
                "upload.storage",
                format!(
                    "no storage named `{}` is configured; this server has {}",
                    u.storage,
                    names.join(", ")
                ),
            );
        }
        Some(&local) if u.disable_local_storage && local => {
            return refuse(
                "upload.storage",
                format!(
                    "disableLocalStorage is set, but `{}` is local storage; name a bucket",
                    u.storage
                ),
            );
        }
        Some(_) => {}
    }
    // A new or changed value is refused; the stored one, sent back unchanged, passes so a
    // save of other settings still works. It stays inert: the fetch ignores it unless the
    // host allows it (`SafeFetch::allowing_skip`), which is the guard that counts.
    let unchanged = stored
        .and_then(|s| s.upload.as_ref())
        .is_some_and(|s| s.skip_safe_fetch == u.skip_safe_fetch);
    if u.skip_safe_fetch.is_set() && !limits.allow_skip_safe_fetch && !unchanged {
        return refuse("upload.skipSafeFetch", SKIP_REFUSED.into());
    }
    // The same rule every storage key follows, so a saved staticDir can't fail every upload.
    if let Some(dir) = &u.static_dir
        && let Err(message) = check_prefix(dir)
    {
        return refuse("upload.staticDir", message);
    }
    // Client uploads wait there, and are swept from there.
    if let Some(dir) = &u.static_dir
        && dir.split('/').next() == Some(tachyon_media::storage::STAGING)
    {
        return refuse(
            "upload.staticDir",
            format!(
                "`{dir}` begins with `{}`, where client uploads wait to be checked; pick another name",
                tachyon_media::storage::STAGING
            ),
        );
    }
    let limit = u
        .constructor_options
        .as_ref()
        .and_then(|c| c.limit_input_pixels);
    if let Some(limit) = limit.filter(|&l| l > limits.max_pixels) {
        return refuse(
            "upload.constructorOptions.limitInputPixels",
            format!(
                "{limit} is above this server's limit of {} (`[uploads] max_pixels`)",
                limits.max_pixels
            ),
        );
    }
    Ok(())
}

/// Runs a schema save, and the reconcile after it, on a task of its own holding `room`
/// (see `Schemas::write`): a request cut short leaves both running, and the room taken,
/// until they're done.
async fn in_room<T: Send + 'static>(
    room: tokio::sync::OwnedSemaphorePermit,
    work: impl Future<Output = Result<T, ApiError>> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::spawn(async move {
        let _room = room;
        work.await
    })
    .await
    .unwrap_or_else(|e| match e.try_into_panic() {
        Ok(panic) => std::panic::resume_unwind(panic),
        // Only a runtime shutting down cancels it.
        Err(_) => Err(ApiError::Internal(
            "the schema change was stopped as the server shut down".into(),
        )),
    })
}

/// Logged here so the cause survives even if the reload after it fails too.
fn log_index_failure(indexed: &Result<(), tachyon_db::DbError>, slug: &str) {
    if let Err(error) = indexed {
        tracing::warn!(%error, collection = slug, "couldn't build indexes; startup will retry");
    }
}

/// How long a committed change waits its turn to build indexes before leaving them to the
/// background: another build may run for minutes, and the change is saved already.
const INDEX_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Builds the indexes a committed change to `id` asks for, answering whether any are still
/// to come. Past `INDEX_WAIT`, or at once if `id` is queued already, `Indexing` takes over;
/// a failed build is logged and left for the next reconcile. Lists are right without them,
/// only slower.
async fn index_after_change(
    pool: &sqlx::PgPool,
    indexing: &std::sync::Arc<Indexing>,
    id: Uuid,
    slug: &str,
) -> bool {
    if indexing.has(id) {
        indexing.later(id);
        return true;
    }
    let until = Some(tokio::time::Instant::now() + INDEX_WAIT);
    match reconcile_indexes_by(pool, id, until).await {
        Ok(()) => false,
        Err(DbError::Refused(m)) if m == BUSY => {
            indexing.later(id);
            true
        }
        indexed => {
            log_index_failure(&indexed, slug);
            true
        }
    }
}

/// `entry` saying its indexes are still to come, when they are.
fn with_indexes_pending(mut entry: Value, pending: bool) -> Value {
    if pending {
        entry["indexesPending"] = json!(true);
    }
    entry
}

/// Upload settings that say where and how files are stored, which only those who may change
/// schemas are shown.
const STORAGE_INTERNALS: &[&str] = &[
    "storage",
    "staticDir",
    "disableLocalStorage",
    "skipSafeFetch",
    "constructorOptions",
    "modifyResponseHeaders",
];

/// A schema as `shown` gives it, with its `dataOnly` fields.
type Shown = (Collection, Vec<Field>);

/// The schemas a caller without the Schemas ability is shown: each collection and global
/// they can read, pruned to the fields they can read and without its access rules, and the
/// shared blocks those still reach, pruned the same way, each with its `dataOnly` fields
/// pruned as well. `None` when they may see them all.
fn shown(
    principal: &Principal,
    access: &Access,
    all: &[Collection],
) -> Result<Option<Vec<Shown>>, ApiError> {
    if matches!(principal, Principal::Anonymous) {
        return Err(ApiError::Unauthorized("Sign in first.".into()));
    }
    if authorize(principal, Action::Schemas, "").is_ok() {
        return Ok(None);
    }
    let caller = access.caller();
    let lookup = |slug: &str| access.lookup(slug);
    let show = |c: &Collection| {
        let shown = Collection {
            schema: sqlx::types::Json(access::shown_schema(&c.schema, &caller, &lookup)),
            ..c.clone()
        };
        (shown, access::shown_data_only(&c.schema, &caller, &lookup))
    };
    let mut out: Vec<Shown> = all
        .iter()
        .filter(|c| c.schema.kind != CollectionKind::Block)
        .filter(|c| access.permits_any(Action::Read, c))
        .map(show)
        .collect();
    let mut i = 0;
    while i < out.len() {
        for slug in out[i].0.schema.block_refs() {
            let block = all
                .iter()
                .find(|b| b.schema.slug == slug && b.schema.kind == CollectionKind::Block);
            if let Some(b) = block
                && !out.iter().any(|(o, _)| o.schema.slug == slug)
            {
                out.push(show(b));
            }
        }
        i += 1;
    }
    out.sort_by(|(a, _), (b, _)| a.schema.slug.cmp(&b.schema.slug));
    Ok(Some(out))
}

/// `entry` with its schema's pending job, if it has one, so the builder can hold the schema
/// read-only until the job ends. Only Schemas holders get it: the job is an Admin's change.
fn with_pending(
    mut entry: Value,
    slug: &str,
    pending: &HashMap<String, jobs::PendingSchemaJob>,
) -> Value {
    if let Some(s) = pending.get(slug) {
        entry["pendingJob"] = json!({
            "id": s.id,
            "kind": s.kind,
            "state": s.state,
            "runAt": s.run_at.format(&Rfc3339).ok(),
        });
    }
    entry
}

/// `to_json` for a schema `shown` gave.
fn shown_json((c, data_only): &Shown) -> Value {
    let mut v = entry_json(c, data_only);
    if let Some(Value::Object(upload)) = v["schema"].get_mut("upload") {
        upload.retain(|k, _| !STORAGE_INTERNALS.contains(&k.as_str()));
    }
    v
}

pub async fn list(
    State(state): State<AppState>,
    principal: Principal,
    access: Access,
) -> Result<Json<Value>, ApiError> {
    let all = collections::list(&state.pool).await?;
    let docs: Vec<Value> = match shown(&principal, &access, &all)? {
        None => {
            let pending = jobs::pending_schema_jobs(&state.pool).await?;
            all.iter()
                .map(|c| with_pending(to_json(c), &c.schema.slug, &pending))
                .collect()
        }
        Some(shown) => shown.iter().map(shown_json).collect(),
    };
    let mut out = json!({ "docs": docs });
    // So the Trash can say when its documents go for good.
    if state.trash_empty_after_days > 0 {
        out["trashEmptyAfterDays"] = json!(state.trash_empty_after_days);
    }
    Ok(Json(out))
}

/// The storage names and upload limits the builder offers, for callers who change schemas.
/// Names and limits only: nothing of a storage's adapter, keys or URLs.
pub async fn upload_limits(
    State(state): State<AppState>,
    principal: Principal,
) -> Result<Json<Value>, ApiError> {
    authorize(&principal, Action::Schemas, "")?;
    let limits = state.media.limits();
    let storages: Vec<Value> = limits
        .storages
        .iter()
        .map(|(name, local)| json!({ "name": name, "local": local }))
        .collect();
    Ok(Json(json!({
        "storages": storages,
        "maxFileSize": state.media.max_file_size,
        "maxPixels": limits.max_pixels,
    })))
}

pub async fn create(
    State(state): State<AppState>,
    principal: Principal,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Response, ApiError> {
    authorize(&principal, Action::Schemas, "")?;
    let body = json_body(body)?;
    let schema = parse_schema(&body)?;
    check_create(&state, &schema).await?;
    let inline = schema_change::create_inline(&state.pool, &schema, state.inline_rows).await?;
    let req = ChangeRequest {
        schema: body,
        renames: Renames::new(),
        confirm: false,
        schema_version: None,
    };
    let queued = queue(
        &state,
        &principal,
        SCHEMA_CREATE,
        &schema.slug,
        &req,
        inline,
    )
    .await?;
    if let Some(queued) = queued {
        return Ok(queued);
    }
    let room = state.schemas.write().await?;
    let (pool, new) = (state.pool.clone(), schema.clone());
    let indexing = state.schemas.indexing.clone();
    let allow_skip_safe_fetch = state.media.allow_skip_safe_fetch;
    let (created, pending) = in_room(room, async move {
        let save = Save {
            slug: &new.slug,
            schema: &new,
            renames: &Renames::new(),
            new: true,
            version: None,
            allow_skip_safe_fetch,
        };
        let created = schema_change::apply_all(&pool, &[save], true)
            .await
            .map_err(change_error)?
            .remove(0)
            .collection;
        // The schema is saved either way, so it's served even while its indexes aren't.
        let pending = index_after_change(&pool, &indexing, created.id, &new.slug).await;
        Ok((created, pending))
    })
    .await?;
    state.schemas.reload(&state.pool).await?;
    let entry = with_indexes_pending(to_json(&created), pending);
    Ok((StatusCode::CREATED, Json(entry)).into_response())
}

/// What the create route checks before making `schema`, which its job checks again.
async fn check_create(state: &AppState, schema: &CollectionSchema) -> Result<(), ApiError> {
    if schema.slug == tachyon_db::auth::USERS {
        // Taken like any stored slug, so a client says it the same way.
        return Err(ApiError::Conflict(
            "users is built in; change its fields with PUT /api/admin/collections/users".into(),
        )
        .coded("taken"));
    }
    // Before any job is queued, which would build its indexes only to find the slug taken.
    // Unused built-in folders give way to a `folders` of the owner's own, which the change
    // decides under its lock.
    match collections::get_by_slug(&state.pool, &schema.slug).await {
        Ok(c) if c.is_folders() => {}
        Ok(_) => {
            let taken = DbError::Conflict(format!("collection `{}`", schema.slug));
            return Err(ApiError::from(taken).coded("taken"));
        }
        Err(DbError::NotFound) => {}
        Err(e) => return Err(e.into()),
    }
    let world = saved(state, schema, None, &Renames::new())?;
    for target in world[0].relation_targets() {
        let ok = (target == schema.slug && schema.kind != CollectionKind::Block)
            || world
                .iter()
                .any(|c| c.slug == target && c.kind == CollectionKind::Collection);
        if !ok {
            return Err(schema_error(
                SchemaError::InvalidChange(format!(
                    "relationTo `{target}` doesn't match an existing collection"
                ))
                .at(world[0].relation_target_path(target).unwrap_or_default()),
            ));
        }
    }
    check_virtuals(&world)?;
    check_rules(state, &world).await
}

pub async fn get_one(
    State(state): State<AppState>,
    principal: Principal,
    access: Access,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<Value>, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    // As stored, shared blocks included and references kept.
    let all = collections::list(&state.pool).await?;
    let found = |all: &[Collection]| {
        all.iter()
            .find(|c| c.schema.slug == slug)
            .ok_or(ApiError::NotFound)
            .cloned()
    };
    Ok(Json(match shown(&principal, &access, &all)? {
        None => {
            let pending = jobs::pending_schema_jobs(&state.pool).await?;
            with_pending(to_json(&found(&all)?), &slug, &pending)
        }
        Some(shown) => {
            let entry = shown.into_iter().find(|(c, _)| c.schema.slug == slug);
            shown_json(&entry.ok_or(ApiError::NotFound)?)
        }
    }))
}

#[derive(Deserialize, Serialize)]
pub struct DeleteParams {
    /// The version the caller last read; a delete of one that's moved on is refused.
    #[serde(
        default,
        rename = "schemaVersion",
        skip_serializing_if = "Option::is_none"
    )]
    schema_version: Option<i32>,
    /// Goes ahead though the collection or global holds documents, versions or files.
    #[serde(default)]
    confirm: bool,
}

/// Deletes a shared block that no schema names, or a collection or global no other schema
/// depends on, with everything it holds (see `collections::delete_collection`). One too big
/// for its request is checked, then queued as a `schema_delete` job.
pub async fn delete(
    State(state): State<AppState>,
    principal: Principal,
    path: Result<Path<String>, PathRejection>,
    query: Result<Query<DeleteParams>, QueryRejection>,
) -> Result<Response, ApiError> {
    authorize(&principal, Action::Schemas, "")?;
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    let Query(params) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let c = collections::get_by_slug(&state.pool, &slug).await?;
    if c.schema.kind == CollectionKind::Block {
        collections::delete_block(&state.pool, &slug, params.schema_version).await?;
        state.schemas.reload(&state.pool).await?;
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    // Each file is an object to queue for deletion, so files count toward the job too.
    let inline = schema_change::inline(&state.pool, &slug, None, state.inline_rows).await?
        && collections::delete_counts(&state.pool, &slug).await?.files <= state.inline_rows;
    if !inline {
        collections::check_delete(&state.pool, &slug, params.schema_version, params.confirm)
            .await
            .map_err(|e| delete_error(&slug, e))?;
    }
    if let Some(queued) = queue(&state, &principal, SCHEMA_DELETE, &slug, &params, inline).await? {
        return Ok(queued);
    }
    let room = state.schemas.write().await?;
    let (pool, at) = (state.pool.clone(), slug.clone());
    in_room(room, async move {
        collections::delete_collection(&pool, &at, params.schema_version, params.confirm)
            .await
            .map_err(|e| delete_error(&at, e))
    })
    .await?;
    tidy_after_delete(&state, &slug).await;
    state.schemas.reload(&state.pool).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Drops the indexes a deleted collection had; logged, as startup drops them again.
async fn tidy_after_delete(state: &AppState, slug: &str) {
    if let Err(error) = tachyon_db::indexes::drop_orphans(&state.pool).await {
        tracing::warn!(%error, collection = slug, "couldn't drop a deleted collection's indexes; startup will retry");
    }
}

/// What a refused delete of `slug` answers.
fn delete_error(slug: &str, e: DeleteError) -> ApiError {
    match e {
        DeleteError::Referenced(referrers) => {
            let why: Vec<String> = referrers
                .iter()
                .map(|r| match (&r.path, &r.message) {
                    (p, _) if !p.is_empty() => format!("{}.{p} links here", r.slug),
                    (_, Some(m)) if r.broken => format!("{} is already broken: {m}", r.slug),
                    (_, _) if r.broken => format!("{} is already broken", r.slug),
                    _ => match &r.place {
                        Some(place) => format!("{} links here through {place}", r.slug),
                        None => format!("{} links here", r.slug),
                    },
                })
                .collect();
            ApiError::Coded {
                code: "referenced",
                extra: Some(("referrers", json!(referrers))),
                inner: Box::new(ApiError::Conflict(format!(
                    "{slug} can't be deleted while other schemas depend on it: {}. Change those first.",
                    why.join("; ")
                ))),
            }
        }
        DeleteError::NeedsConfirmation {
            counts,
            widened,
            widened_in_trash,
        } => {
            let n = |n: i64, one: &str, many: &str| match n {
                1 => format!("1 {one}"),
                n => format!("{n} {many}"),
            };
            let folders = match widened.len() as i64 {
                0 => String::new(),
                k => format!(
                    ", and {} then hold any collection",
                    n(k, "folder will", "folders will")
                ),
            };
            let detail = format!(
                "Deleting {slug} removes {}, {} and {}{folders}. Send it again with confirm=true to go ahead.",
                n(counts.documents + counts.trashed, "document", "documents"),
                n(counts.versions, "version", "versions"),
                n(counts.files, "file", "files"),
            );
            let mut preview = json!(counts);
            preview["referrers"] = json!([]);
            preview["foldersWidened"] = json!(widened);
            preview["foldersWidenedInTrash"] = json!(widened_in_trash);
            ApiError::Coded {
                code: "confirm",
                extra: Some(("preview", preview)),
                inner: Box::new(ApiError::Conflict(detail)),
            }
        }
        DeleteError::Stale(label) => DbError::Stale { label }.into(),
        DeleteError::Builtin => {
            ApiError::Conflict(format!("{slug} is built in and can't be deleted."))
        }
        DeleteError::Db(e) => e.into(),
    }
}

/// What deleting the collection or global `slug` would remove, and every schema that still
/// depends on it (see `tachyon_core::referrers`). A shared block's delete has no preview.
pub async fn delete_preview(
    State(state): State<AppState>,
    principal: Principal,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<Value>, ApiError> {
    authorize(&principal, Action::Schemas, "")?;
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    let c = collections::get_by_slug(&state.pool, &slug).await?;
    if c.schema.kind == CollectionKind::Block {
        return Err(ApiError::NotFound);
    }
    if c.is_folders() || slug == tachyon_db::auth::USERS {
        return Err(ApiError::Conflict(format!(
            "{slug} is built in and can't be deleted."
        )));
    }
    let counts = collections::delete_counts(&state.pool, &slug).await?;
    let mut conn = state.pool.acquire().await.map_err(DbError::from)?;
    let referrers = collections::referrers_in(&mut conn, &slug).await?;
    let widened = tachyon_db::folders::widened_by(&mut conn, &slug, false).await?;
    // Apart, and needing no confirm: restoring one is when it would hold anything.
    let in_trash = tachyon_db::folders::widened_by(&mut conn, &slug, true).await?;
    let mut out = json!(counts);
    out["referrers"] = json!(referrers);
    out["foldersWidened"] = json!(widened);
    out["foldersWidenedInTrash"] = json!(in_trash);
    Ok(Json(out))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ChangeRequest {
    schema: Value,
    #[serde(default)]
    renames: Renames,
    #[serde(default)]
    confirm: bool,
    /// The version the caller last read; a change to one that's moved on is refused. Left
    /// out of a job's payload when absent, so a worker from before it can still read one.
    #[serde(
        default,
        rename = "schemaVersion",
        skip_serializing_if = "Option::is_none"
    )]
    schema_version: Option<i32>,
}

/// A schema in `world` (see `Schemas::with_saved`) by slug.
fn find<'w>(world: &'w [CollectionSchema]) -> impl Fn(&str) -> Option<&'w CollectionSchema> {
    move |slug| world.iter().find(|c| c.slug == slug)
}

/// Every virtual field of the saved schema, `world[0]`, must read a field its targets have,
/// every join a field that links here, and every upload field a collection that holds files.
fn check_virtuals(world: &[CollectionSchema]) -> Result<(), ApiError> {
    let lookup = find(world);
    world[0]
        .check_virtual_targets(&lookup)
        .and_then(|()| world[0].check_join_targets(&lookup))
        .and_then(|()| world[0].check_link_targets(&lookup))
        .map_err(schema_error)
}

/// A change must not break the virtual or join fields other collections read from it, such
/// as a join on a relationship this change removes, or on a field of a shared block.
fn check_dependents(world: &[CollectionSchema]) -> Result<(), ApiError> {
    let lookup = find(world);
    for other in &world[1..] {
        other
            .check_virtual_targets(&lookup)
            .and_then(|()| other.check_join_targets(&lookup))
            .and_then(|()| other.check_link_targets(&lookup))
            .map_err(|e| {
                schema_error(SchemaError::Breaks(format!(
                    "this change would break {}: {e}",
                    other.slug
                )))
            })?;
    }
    Ok(())
}

/// Every collection's access rules must hold with `schema` saved: its own, and the others',
/// which may filter through it or, when it's `users`, read its fields as `$user` values.
/// A role deleted after this check is caught where the schema is stored, under the lock
/// role deletes share (`tachyon_db::auth::check_rule_roles`).
// NOTE: a rule stored before these checks existed, which they'd now refuse, blocks
// saving every other collection until it's fixed. Fine before the first release, since no
// deployment holds rules yet; add a migration that reports them if that changes.
async fn check_rules(state: &AppState, world: &[CollectionSchema]) -> Result<(), ApiError> {
    let roles = tachyon_db::auth::roles_list(&state.pool).await?;
    let roles: Vec<&str> = roles.iter().map(|r| r.slug.as_str()).collect();
    let lookup = |slug: &str| find(world)(slug).cloned();
    let users = lookup(tachyon_db::auth::USERS)
        .map(|u| u.fields)
        .unwrap_or_default();
    access::check_rules(&world[0], &users, &roles, &lookup).map_err(schema_error)?;
    for other in &world[1..] {
        access::check_rules(other, &users, &roles, &lookup).map_err(|e| {
            schema_error(SchemaError::Breaks(format!(
                "this change would break {}: {e}",
                other.slug
            )))
        })?;
    }
    Ok(())
}

fn change_request(
    path: Result<Path<String>, PathRejection>,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<(String, ChangeRequest, CollectionSchema), ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    let req: ChangeRequest = serde_json::from_value(json_body(body)?)
        .map_err(|e| ApiError::BadRequest(e.to_string()))?;
    let schema = changed_schema(&req)?;
    Ok((slug, req, schema))
}

/// A change's schema, its admin options following its renames before it's checked: a
/// renamed field they still name by its old name is named by its new one.
fn changed_schema(req: &ChangeRequest) -> Result<CollectionSchema, ApiError> {
    let mut schema = parse_schema(&req.schema)?;
    schema.rename_admin_names(&req.renames);
    Ok(schema)
}

/// Refuses a change sent against a version that's no longer stored, before any other check
/// and before it can be queued. The change checks again under its lock, which is what
/// counts; this only answers early, from the database rather than the cache.
async fn check_version(state: &AppState, slug: &str, version: Option<i32>) -> Result<(), ApiError> {
    let Some(version) = version else {
        return Ok(());
    };
    match collections::get_by_slug(&state.pool, slug).await {
        Ok(c) if c.schema_version != version => Err(DbError::Stale {
            label: schema_change::label_of(&c.schema),
        }
        .into()),
        // A missing schema is the change's to report.
        Ok(_) | Err(DbError::NotFound) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn change_error(e: ChangeError) -> ApiError {
    match e {
        ChangeError::NotFound => ApiError::NotFound,
        ChangeError::Invalid(e) => schema_error(e),
        ChangeError::Duplicates(p) => ApiError::Validation(
            p.duplicates
                .iter()
                .map(|f| FieldError {
                    path: f.clone(),
                    message: "has duplicate values; make them unique first".into(),
                })
                .collect(),
        )
        .coded("duplicates"),
        ChangeError::NeedsConfirmation(p) => ApiError::NeedsConfirmation {
            detail: p.confirmation_scope().what(),
            preview: json!(*p),
        },
        ChangeError::PendingDrafts(message) => ApiError::Conflict(message).coded("drafts"),
        ChangeError::NameClashes(names) => {
            let names: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
            ApiError::Conflict(format!(
                "upload.filenameCompoundIndex: with this change, documents would share the file names {}; replace or delete the files that share each name first",
                names.join(", ")
            ))
        }
        // Only a create meets a taken slug.
        ChangeError::Db(e @ DbError::Conflict(_)) => ApiError::from(e).coded("taken"),
        ChangeError::Stale { label } => DbError::Stale { label }.into(),
        ChangeError::Db(e) => e.into(),
    }
}

pub async fn preview(
    State(state): State<AppState>,
    principal: Principal,
    path: Result<Path<String>, PathRejection>,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Response, ApiError> {
    authorize(&principal, Action::Schemas, "")?;
    let (slug, req, schema) = change_request(path, body)?;
    check_version(&state, &slug, req.schema_version).await?;
    let world = saved(&state, &schema, Some(&slug), &req.renames)?;
    check_virtuals(&world)?;
    check_upload_referrers(&world[0], &world[1..]).map_err(schema_error)?;
    check_status_referrers(&world[0], &world[1..]).map_err(schema_error)?;
    check_dependents(&world)?;
    check_rules(&state, &world).await?;
    let inline = schema_change::inline(&state.pool, &slug, None, state.inline_rows).await?;
    if let Some(queued) = queue(&state, &principal, SCHEMA_PREVIEW, &slug, &req, inline).await? {
        return Ok(queued);
    }
    let save = Save {
        slug: &slug,
        schema: &schema,
        renames: &req.renames,
        new: false,
        version: req.schema_version,
        allow_skip_safe_fetch: state.media.allow_skip_safe_fetch,
    };
    let p = schema_change::preview_all(&state.pool, &[save])
        .await
        .map_err(change_error)?
        .remove(0)
        .preview;
    Ok(Json(json!(p)).into_response())
}

pub async fn update(
    State(state): State<AppState>,
    principal: Principal,
    path: Result<Path<String>, PathRejection>,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Response, ApiError> {
    authorize(&principal, Action::Schemas, "")?;
    let (slug, req, schema) = change_request(path, body)?;
    check_version(&state, &slug, req.schema_version).await?;
    let world = saved(&state, &schema, Some(&slug), &req.renames)?;
    check_virtuals(&world)?;
    check_upload_referrers(&world[0], &world[1..]).map_err(schema_error)?;
    check_status_referrers(&world[0], &world[1..]).map_err(schema_error)?;
    check_dependents(&world)?;
    check_rules(&state, &world).await?;
    let inline =
        schema_change::inline(&state.pool, &slug, Some(&schema), state.inline_rows).await?;
    if let Some(queued) = queue(&state, &principal, SCHEMA_CHANGE, &slug, &req, inline).await? {
        return Ok(queued);
    }
    let room = state.schemas.write().await?;
    let indexing = state.schemas.indexing.clone();
    let (pool, at, new, renames, version) = (
        state.pool.clone(),
        slug.clone(),
        schema.clone(),
        req.renames.clone(),
        req.schema_version,
    );
    let allow_skip_safe_fetch = state.media.allow_skip_safe_fetch;
    let (c, p, pending) = in_room(room, async move {
        let save = Save {
            slug: &at,
            schema: &new,
            renames: &renames,
            new: false,
            version,
            allow_skip_safe_fetch,
        };
        let o = schema_change::apply_all(&pool, &[save], req.confirm)
            .await
            .map_err(change_error)?
            .remove(0);
        let (c, p) = (o.collection, o.preview);
        let pending = index_after_change(&pool, &indexing, c.id, &at).await;
        Ok((c, p, pending))
    })
    .await?;
    state.schemas.reload(&state.pool).await?;
    let collection = with_indexes_pending(to_json(&c), pending);
    Ok(Json(json!({ "collection": collection, "preview": p })).into_response())
}

/// Queues a change, preview or create too big to run inside its request (not `inline`, see
/// `schema_change::inline`) as a `kind` job, and answers 202 with it; `None` when it's
/// small enough to run here. A schema has one such job at a time. A second is a 409, never a
/// replacement: dropping an admin's change unseen is worse than asking them to wait.
async fn queue(
    state: &AppState,
    principal: &Principal,
    kind: &str,
    slug: &str,
    req: &impl Serialize,
    inline: bool,
) -> Result<Option<Response>, ApiError> {
    let key = format!("schema:{slug}");
    if inline {
        // Small enough to run here, but not ahead of a change already waiting (Ruling P1-3).
        return match jobs::pending_key(&state.pool, &key).await? {
            Some(id) => Err(already_queued(slug, id)),
            None => Ok(None),
        };
    }
    let job = NewJob {
        kind,
        document_id: None,
        collection_id: None,
        payload: json!({ "slug": slug, "request": req }),
        run_at: OffsetDateTime::now_utc(),
        dedupe_key: Some(key.clone()),
        created_by: principal.identity().map(|i| i.user_id),
        key_id: match principal {
            Principal::Key { key, .. } => Some(*key),
            _ => None,
        },
        max_attempts: None,
    };
    let mut conn = state.pool.acquire().await.map_err(DbError::from)?;
    let id = match jobs::add(&mut conn, &job).await {
        Ok(id) => id,
        Err(DbError::UniqueViolation(c)) if c == "jobs_one_pending" => {
            return Err(match jobs::pending_key(&state.pool, &key).await? {
                Some(id) => already_queued(slug, id),
                None => {
                    ApiError::Conflict(format!("a change to `{slug}` just finished; try again"))
                }
            });
        }
        Err(e) => return Err(e.into()),
    };
    let status = jobs::status(&state.pool, id)
        .await?
        .ok_or_else(|| ApiError::Internal(format!("job {id} went missing")))?;
    let location = format!("/api/admin/jobs/{id}");
    let body = json!({ "job": job_json(&status)? });
    Ok(Some(
        (
            StatusCode::ACCEPTED,
            [(header::LOCATION, location)],
            Json(body),
        )
            .into_response(),
    ))
}

fn already_queued(slug: &str, job: Uuid) -> ApiError {
    ApiError::Coded {
        code: "queued",
        extra: Some(("job", json!(job))),
        inner: Box::new(ApiError::Conflict(format!(
            "a change to `{slug}` is already queued; wait for job {job}"
        ))),
    }
}

/// A job as its route shows it. One that failed with no answer kept, such as one whose
/// lease ran out on its last attempt, still gets one, so a client never sees a failure it
/// can't read.
pub(crate) fn job_json(s: &jobs::Status) -> Result<Value, ApiError> {
    let at = |t: OffsetDateTime| {
        t.format(&Rfc3339)
            .map_err(|e| ApiError::Internal(e.to_string()))
    };
    Ok(json!({
        "id": s.id,
        "kind": s.kind,
        "state": s.state,
        "attempts": s.attempts,
        "runAt": at(s.run_at)?,
        "finishedAt": s.finished_at.map(at).transpose()?,
        "result": match (&s.result, s.state.as_str()) {
            (None, "failed") => {
                let detail = match s.attempts >= s.max_attempts {
                    true => "the job ran out of attempts; queue the change again",
                    false => "the job couldn't run; queue the change again",
                };
                json!({ "status": 500, "problem": {
                    "type": "about:blank",
                    "title": "Internal server error",
                    "status": 500,
                    "detail": detail,
                }})
            }
            (result, _) => json!(result),
        },
    }))
}

/// A fault worth running again: ours, or the database's, a deadlock or serialization
/// failure included, which `ApiError` reports as a 409 asking to try again.
fn fault(e: &ApiError) -> bool {
    match e {
        ApiError::Internal(_) => true,
        ApiError::Conflict(d) => d == crate::error::TRY_AGAIN,
        _ => false,
    }
}

/// Why a run failed. A database fault (`retry`) runs again while attempts last; anything
/// else ends the job with what the route would have answered: its status and problem,
/// without a request ID, there being no request.
fn failed(job: &Job, e: ApiError, retry: bool) -> JobError {
    failed_as(job, Code::of(&e), e, retry)
}

/// `failed`, recorded as `code`.
fn failed_as(job: &Job, code: Code, e: ApiError, retry: bool) -> JobError {
    let e = crate::jobs::capped(e);
    let error = format!("{e:?}");
    if retry && job.attempts < job.max_attempts {
        return JobError::retry(code, error);
    }
    JobError::failed(code, error, crate::jobs::failed_answer(e))
}

/// Runs a queued schema change or preview as whoever queued it is now, making every check
/// the route made again, against the schemas as they are now. A long handler (see
/// `crate::jobs`): it keeps its lease while it works and marks itself done in the change's
/// own transaction, so a run that lost the job can't commit it. Its result is the route's
/// 200 body.
pub(crate) async fn run_job(state: &AppState, job: &Job) -> Result<(), JobError> {
    // On a task of its own, as `schema_change` runs a route's change: a worker stopped
    // mid-commit can't leave it committed with its indexes given back.
    let (state, job) = (state.clone(), job.clone());
    tokio::spawn(async move { run_job_in(&state, &job).await })
        .await
        .unwrap_or_else(|e| match e.try_into_panic() {
            Ok(panic) => std::panic::resume_unwind(panic),
            Err(_) => Err(JobError::retry(
                Code::Fault,
                "stopped as the server shut down",
            )),
        })
}

async fn run_job_in(state: &AppState, job: &Job) -> Result<(), JobError> {
    if job.kind == SCHEMA_DELETE {
        return run_delete(state, job).await;
    }
    let (Some(slug), Ok(req)) = (
        job.payload["slug"].as_str(),
        ChangeRequest::deserialize(&job.payload["request"]),
    ) else {
        return Err(JobError::permanent(
            Code::Fault,
            "the job's payload isn't a schema change",
        ));
    };
    let leased = keep_leased(state, job, LEASE).await?;
    // Already taken over: the checks below could only fail into a fenced `fail`.
    if leased.lost() {
        return Ok(());
    }
    let api = |e: ApiError| {
        let retry = fault(&e);
        failed(job, e, retry)
    };
    let change = |e: ChangeError| {
        // A slug taken meanwhile stays taken: running again would only rebuild the indexes.
        let retry = matches!(e, ChangeError::Db(ref d) if !matches!(d, DbError::Conflict(_)));
        failed(job, change_error(e), retry)
    };
    let db = |e: DbError| failed(job, e.into(), true);
    may_still_change_schemas(state, job).await?;
    let schema = changed_schema(&req).map_err(api)?;
    let creating = job.kind == SCHEMA_CREATE;
    if creating {
        check_create(state, &schema).await.map_err(api)?;
    } else {
        let world = saved(state, &schema, Some(slug), &req.renames).map_err(api)?;
        check_virtuals(&world).map_err(api)?;
        check_dependents(&world).map_err(api)?;
        check_rules(state, &world).await.map_err(api)?;
    }

    // A run that lost the job stops (see `crate::jobs`): the run that took it is the one
    // that counts, and this one couldn't complete anyway.
    if leased.lost() {
        return Ok(());
    }
    // A change's unique indexes are built before its transaction, and dropped unless it
    // commits (see `schema_change::prebuild`).
    let built = match job.kind == SCHEMA_PREVIEW {
        true => Prebuilt::default(),
        false => {
            let save = Save {
                slug,
                schema: &schema,
                renames: &req.renames,
                new: creating,
                version: req.schema_version,
                allow_skip_safe_fetch: state.media.allow_skip_safe_fetch,
            };
            schema_change::prebuild(&state.pool, &[save])
                .await
                .map_err(db)?
        }
    };
    let mut committing = false;
    let committed = async {
        let preview = match job.kind == SCHEMA_PREVIEW {
            false => None,
            true => {
                let save = Save {
                    slug,
                    schema: &schema,
                    renames: &req.renames,
                    new: false,
                    version: req.schema_version,
                    allow_skip_safe_fetch: state.media.allow_skip_safe_fetch,
                };
                let p = schema_change::preview_all(&state.pool, &[save])
                    .await
                    .map_err(change)?
                    .remove(0)
                    .preview;
                if leased.lost() {
                    return Ok(None);
                }
                Some(json!(p))
            }
        };
        in_tx(&state.pool, async |tx: &mut PgConnection| {
            let (result, changed) = if let Some(p) = preview {
                (p, None)
            } else {
                let save = Save {
                    slug,
                    schema: &schema,
                    renames: &req.renames,
                    new: creating,
                    version: (!creating).then_some(req.schema_version).flatten(),
                    allow_skip_safe_fetch: state.media.allow_skip_safe_fetch,
                };
                let o = schema_change::apply_all_in(tx, &[save], req.confirm || creating, &built)
                    .await
                    .map_err(change)?
                    .remove(0);
                let c = o.collection;
                let result = match creating {
                    true => to_json(&c),
                    false => json!({ "collection": to_json(&c), "preview": o.preview }),
                };
                (result, Some(c.id))
            };
            drop(leased);
            if !jobs::complete_with(tx, job, Some(&result))
                .await
                .map_err(db)?
            {
                // Another worker took the job over, and its run is the one that counts. Rolled
                // back now, not when the connection is next used, so the takeover's wait on
                // these locks ends here.
                return Ok(End::Rollback(None));
            }
            // From here only the commit can fail, and it may have committed all the same.
            committing = true;
            Ok(End::Commit(Some(changed)))
        })
        .await
        .map_err(|e: TxError| e.or(db))
    }
    .await;
    let changed = match committed {
        Ok(Some(changed)) => {
            built.keep();
            changed
        }
        Ok(None) => {
            built.discard().await;
            return Ok(());
        }
        // It may have committed all the same, its answer lost with the connection.
        Err(e) if committing => {
            built.settle(&state.pool).await;
            return Err(e);
        }
        Err(e) => {
            built.discard().await;
            return Err(e);
        }
    };
    if let Some(id) = changed {
        // As the route does, though the change is saved and its result kept already.
        let indexed = reconcile_indexes(&state.pool, id).await;
        log_index_failure(&indexed, slug);
        if let Err(error) = state.schemas.reload(&state.pool).await {
            tracing::warn!(
                ?error,
                collection = slug,
                "couldn't reload schemas after a change"
            );
        }
    }
    Ok(())
}

/// A run's own error, or the database's as its transaction began or ended, which the run
/// maps as it maps its other database errors.
enum TxError {
    Job(JobError),
    Db(DbError),
}

impl From<JobError> for TxError {
    fn from(e: JobError) -> Self {
        Self::Job(e)
    }
}

impl From<DbError> for TxError {
    fn from(e: DbError) -> Self {
        Self::Db(e)
    }
}

impl TxError {
    fn or(self, db: impl FnOnce(DbError) -> JobError) -> JobError {
        match self {
            Self::Job(e) => e,
            Self::Db(e) => db(e),
        }
    }
}

/// Fails `job` unless whoever queued it may still change schemas.
async fn may_still_change_schemas(state: &AppState, job: &Job) -> Result<(), JobError> {
    let api = |e: ApiError| {
        let retry = fault(&e);
        failed(job, e, retry)
    };
    let user = job
        .created_by
        .ok_or_else(|| JobError::permanent(Code::NotScheduledByAnyone, "nobody queued it"))?;
    let principal = Principal::for_job(state, user, job.key_id)
        .await
        .map_err(api)?
        .ok_or_else(|| {
            let why = "whoever queued this change was removed, or the API key they used was revoked or has expired";
            failed_as(job, Code::SchedulerRemoved, ApiError::Forbidden(why.into()), false)
        })?;
    authorize(&principal, Action::Schemas, "").map_err(api)?;
    Ok(())
}

/// Runs a queued delete as whoever queued it is now, its checks made again under the lock,
/// completing the job in the delete's own transaction, as `run_job_in` runs a change.
async fn run_delete(state: &AppState, job: &Job) -> Result<(), JobError> {
    let (Some(slug), Ok(params)) = (
        job.payload["slug"].as_str(),
        DeleteParams::deserialize(&job.payload["request"]),
    ) else {
        return Err(JobError::permanent(
            Code::Fault,
            "the job's payload isn't a schema delete",
        ));
    };
    let leased = keep_leased(state, job, LEASE).await?;
    if leased.lost() {
        return Ok(());
    }
    may_still_change_schemas(state, job).await?;
    let refused = |e: DeleteError| {
        let e = delete_error(slug, e);
        let retry = fault(&e);
        failed(job, e, retry)
    };
    let db = |e: DbError| failed(job, e.into(), true);
    let done = in_tx(&state.pool, async |tx: &mut PgConnection| {
        collections::delete_collection_in(tx, slug, params.schema_version, params.confirm)
            .await
            .map_err(refused)?;
        drop(leased);
        if !jobs::complete_in(tx, job)
            .await
            .map_err(|e| failed(job, e.into(), true))?
        {
            // Taken over: that run is the one that counts.
            return Ok(End::Rollback(false));
        }
        Ok(End::Commit(true))
    })
    .await
    .map_err(|e: TxError| e.or(db))?;
    if !done {
        return Ok(());
    }
    tidy_after_delete(state, slug).await;
    if let Err(error) = state.schemas.reload(&state.pool).await {
        tracing::warn!(
            ?error,
            collection = slug,
            "couldn't reload schemas after a delete"
        );
    }
    Ok(())
}

#[cfg(test)]
#[allow(
    clippy::disallowed_methods,
    reason = "tests hold transactions open on purpose"
)]
mod tests {
    use std::time::Duration;

    use axum::body::Body;
    use axum::http::Request;
    use sqlx::PgPool;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
    use tower::ServiceExt;

    use super::*;
    use crate::schemas::Schemas;

    /// A job's payload written by this server is read by an older worker mid-upgrade, whose
    /// `ChangeRequest` refuses fields it doesn't know.
    #[test]
    fn a_change_without_a_version_is_queued_without_one() {
        let req = ChangeRequest {
            schema: json!({"slug": "posts"}),
            renames: Renames::new(),
            confirm: false,
            schema_version: None,
        };
        let payload = serde_json::to_value(&req).unwrap();
        assert!(payload.get("schemaVersion").is_none(), "{payload}");
        let req = ChangeRequest {
            schema_version: Some(3),
            ..req
        };
        assert_eq!(serde_json::to_value(&req).unwrap()["schemaVersion"], 3);
    }

    /// An Admin, `posts` with a title, and a queued rename of it to `headline`.
    async fn queued(pool: &PgPool) -> (AppState, Uuid) {
        let app = crate::router(pool.clone()).await.unwrap();
        // The router's startup build, finished: one still running when a test holds a row
        // waits that transaction out, and `waiting` would count it as a run.
        tachyon_db::indexes::ensure_time_indexes(pool)
            .await
            .unwrap();
        let token = crate::auth::setup_token::replace(pool).await.unwrap();
        let setup = json!({"email": "a@example.com", "name": "A",
                           "password": "a long enough passphrase", "token": token});
        let res = app
            .oneshot(
                Request::post("/api/setup")
                    .header("content-type", "application/json")
                    .body(Body::from(setup.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CREATED);
        let user: Uuid = sqlx::query_scalar("SELECT user_id FROM accounts")
            .fetch_one(pool)
            .await
            .unwrap();
        let posts: CollectionSchema = serde_json::from_value(
            json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]}),
        )
        .unwrap();
        schema_change::create(pool, &posts).await.unwrap();
        let state = AppState {
            limits: Default::default(),
            pool: pool.clone(),
            schemas: std::sync::Arc::new(Schemas::load(pool).await.unwrap()),
            auth: std::sync::Arc::new(crate::auth::AuthState::new(Default::default()).unwrap()),
            inline_rows: INLINE_ROWS,
            media: Default::default(),
            live_preview: Default::default(),
            fetch: tachyon_media::fetch::SafeFetch::new(std::time::Duration::from_secs(1)).unwrap(),
            allow_id_on_create: false,
            trash_empty_after_days: 0,
            import: Default::default(),
            imports: Default::default(),
            export: Default::default(),
            streams: crate::export::Streams::new(1),
            admin: crate::admin::AdminState::unbuilt(),
        };
        let request = json!({
            "schema": {"slug": "posts", "fields": [{"name": "headline", "type": "text"}]},
            "renames": {"title": "headline"},
        });
        let new = NewJob {
            kind: SCHEMA_CHANGE,
            document_id: None,
            collection_id: None,
            payload: json!({"slug": "posts", "request": request}),
            run_at: sqlx::query_scalar("SELECT now()")
                .fetch_one(pool)
                .await
                .unwrap(),
            dedupe_key: Some("schema:posts".into()),
            created_by: Some(user),
            key_id: None,
            max_attempts: None,
        };
        let id = jobs::add(&mut pool.acquire().await.unwrap(), &new)
            .await
            .unwrap();
        (state, id)
    }

    async fn version(pool: &PgPool) -> i32 {
        sqlx::query_scalar("SELECT schema_version FROM collections WHERE schema->>'slug' = 'posts'")
            .fetch_one(pool)
            .await
            .unwrap()
    }

    /// Ends job `id`'s lease now, as if its worker had stalled past it.
    async fn expire(pool: &PgPool, id: Uuid) {
        sqlx::query("UPDATE jobs SET locked_until = now() - interval '1 second' WHERE id = $1")
            .bind(id)
            .execute(pool)
            .await
            .unwrap();
    }

    /// Waits until a session of this database waits on a lock in `statement`. Only that
    /// one: the router's index builds wait on a test's open transaction too.
    async fn waiting(pool: &PgPool, statement: &str) {
        for _ in 0..200 {
            let waiting: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                 WHERE datname = current_database() AND wait_event_type = 'Lock'
                   AND query = $1)",
            )
            .bind(statement)
            .fetch_one(pool)
            .await
            .unwrap();
            if waiting {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("nothing waited on a lock in `{statement}`");
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_run_that_lost_its_job_cant_commit_the_change(pool: PgPool) {
        let (state, id) = queued(&pool).await;
        // Worker A claims, then stalls past its lease; worker B takes the job over.
        let a = jobs::claim(&pool, LEASE, &jobs::Retention::default())
            .await
            .unwrap()
            .unwrap();
        expire(&pool, id).await;
        let b = jobs::claim(&pool, LEASE, &jobs::Retention::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!((b.id, a.attempts, b.attempts), (id, 1, 2));

        // A runs first, and changes nothing.
        assert!(run_job(&state, &a).await.is_ok());
        assert_eq!(version(&pool).await, 1, "A's change rolled back");
        assert!(run_job(&state, &b).await.is_ok());
        assert_eq!(version(&pool).await, 2, "B's change went in");
        let done = jobs::status(&pool, id).await.unwrap().unwrap();
        assert_eq!((done.state.as_str(), done.attempts), ("done", 2));
        assert_eq!(done.result.unwrap()["collection"]["schemaVersion"], 2);
        // Run again, A changes nothing more.
        let _ = run_job(&state, &a).await;
        assert_eq!(version(&pool).await, 2, "the change went in once");
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_deadlock_while_checking_runs_again(pool: PgPool) {
        sqlx::raw_sql("CREATE TABLE t (id int PRIMARY KEY); INSERT INTO t VALUES (1), (2)")
            .execute(&pool)
            .await
            .unwrap();
        let lock = |id: i32| sqlx::query("SELECT id FROM t WHERE id = $1 FOR UPDATE").bind(id);
        let (mut a, mut b) = (pool.begin().await.unwrap(), pool.begin().await.unwrap());
        lock(1).execute(&mut *a).await.unwrap();
        lock(2).execute(&mut *b).await.unwrap();
        let (x, y) = tokio::join!(lock(2).execute(&mut *a), lock(1).execute(&mut *b));
        let deadlock = ApiError::from(DbError::from(x.err().or(y.err()).unwrap()));
        assert!(fault(&deadlock), "{deadlock:?}");
        assert!(fault(&ApiError::Internal("down".into())));
        assert!(!fault(&ApiError::Conflict("`posts` already exists".into())));
        assert!(!fault(&ApiError::Forbidden("no".into())));
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_run_that_lost_its_lease_stops_before_the_work(pool: PgPool) {
        let (state, id) = queued(&pool).await;
        let a = jobs::claim(&pool, LEASE, &jobs::Retention::default())
            .await
            .unwrap()
            .unwrap();
        expire(&pool, id).await;
        let b = jobs::claim(&pool, LEASE, &jobs::Retention::default())
            .await
            .unwrap()
            .unwrap();
        // Every schema save waits on this lock, so a run that starts the change hangs here.
        let mut held = pool.begin().await.unwrap();
        sqlx::query("SELECT pg_advisory_xact_lock(7311002)")
            .execute(&mut *held)
            .await
            .unwrap();
        let stale = tokio::time::timeout(Duration::from_secs(5), run_job(&state, &a)).await;
        assert!(
            matches!(stale, Ok(Ok(()))),
            "A stopped without waiting: {stale:?}"
        );
        held.rollback().await.unwrap();
        assert_eq!(version(&pool).await, 1);
        assert!(run_job(&state, &b).await.is_ok());
        assert_eq!(version(&pool).await, 2);
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_takeover_waits_for_the_stale_run_and_commits_once(
        opts: PgPoolOptions,
        connect: PgConnectOptions,
    ) {
        // Each run holds a connection for its heartbeats and one for its change.
        let pool = opts
            .max_connections(10)
            .connect_with(connect)
            .await
            .unwrap();
        let (state, id) = queued(&pool).await;
        let a = jobs::claim(&pool, LEASE, &jobs::Retention::default())
            .await
            .unwrap()
            .unwrap();
        // Hold the collection's row, so A stops midway with its transaction open.
        let mut held = pool.begin().await.unwrap();
        sqlx::query("SELECT id FROM collections WHERE schema->>'slug' = 'posts' FOR UPDATE")
            .execute(&mut *held)
            .await
            .unwrap();
        let run_a = {
            let (state, a) = (state.clone(), a.clone());
            tokio::spawn(async move { run_job(&state, &a).await })
        };
        waiting(&pool, "SELECT id FROM collections WHERE id = $1 FOR UPDATE").await;

        // A's lease runs out mid-run; B takes the job over and waits on A's locks.
        expire(&pool, id).await;
        let b = jobs::claim(&pool, LEASE, &jobs::Retention::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!((a.attempts, b.attempts), (1, 2));
        let run_b = {
            let state = state.clone();
            tokio::spawn(async move { run_job(&state, &b).await })
        };
        waiting(&pool, "SELECT pg_advisory_xact_lock(7311002)").await;

        held.rollback().await.unwrap();
        let ran_a = run_a.await.unwrap();
        assert!(ran_a.is_ok(), "A loses at the fence: {ran_a:?}");
        assert!(run_b.await.unwrap().is_ok());
        assert_eq!(version(&pool).await, 2, "the change went in once");
        let done = jobs::status(&pool, id).await.unwrap().unwrap();
        assert_eq!((done.state.as_str(), done.attempts), ("done", 2));
    }

    #[test]
    fn the_folders_slug_clash_has_no_code() {
        let e = schema_error(SchemaError::FoldersTaken(tachyon_db::folders::TAKEN.into()));
        let (status, body) = e.problem();
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["detail"], tachyon_db::folders::TAKEN);
        assert!(body.get("code").is_none(), "{body}");
    }

    #[test]
    fn a_slug_taken_inside_the_change_says_taken() {
        let e = change_error(ChangeError::Db(DbError::Conflict("collection `x`".into())));
        let (status, body) = e.problem();
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["code"], "taken");
        assert_eq!(body["detail"], "collection `x` already exists");
    }

    #[test]
    fn a_failed_job_keeps_a_coded_refusal_capped() {
        let max = tachyon_core::validate::MAX_ERRORS;
        let errors = (0..max + 50)
            .map(|i| FieldError {
                path: format!("f{i}"),
                message: "has duplicate values; make them unique first".into(),
            })
            .collect();
        let job = Job {
            id: Uuid::nil(),
            kind: SCHEMA_CHANGE.into(),
            document_id: None,
            collection_id: None,
            payload: json!({}),
            attempts: 1,
            max_attempts: 1,
            created_by: None,
            key_id: None,
            run_at: OffsetDateTime::UNIX_EPOCH,
        };
        let e = ApiError::Validation(errors).coded("duplicates");
        let JobError::Failed { error, result, .. } = failed(&job, e, false) else {
            panic!("not failed");
        };
        assert_eq!(result["problem"]["code"], "duplicates");
        assert_eq!(
            result["problem"]["errors"].as_array().unwrap().len(),
            max + 1
        );
        // What's logged and kept is capped as the answer is.
        assert!(!error.contains(&format!("f{}", max + 49)), "{error}");
    }
}
