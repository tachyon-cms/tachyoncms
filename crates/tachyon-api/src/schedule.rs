//! Scheduled publishing: `PUT`, `GET` and `DELETE /api/{collection}/{id}/schedule` and
//! `/api/globals/{slug}/schedule`, and the `publish` and `unpublish` jobs they queue.
//!
//! A scheduled publish ships the draft as it was when it was scheduled, held as a `draft`
//! version, so edits made since wait for the next publish. A job acts as whoever scheduled
//! it is when it runs: their role then, and their key's scopes then. One they can no longer
//! publish with fails, and nothing is published. Publishing by hand cancels a scheduled
//! publish, and unpublishing by hand cancels both.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use serde_json::{Value, json};
use sqlx::PgConnection;
use tachyon_core::FieldError;
use tachyon_core::auth::Action;
use tachyon_core::validate::Mode;
use tachyon_core::validate::validate_document_as;
use tachyon_db::collections::Collection;
use tachyon_db::documents::{self, FileChange, Prepared};
use tachyon_db::jobs::{self, Job, NewJob};
use tachyon_db::versions::{self, record_version};
use tachyon_db::{DbError, DocCopy, End, in_tx};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::access::{Access, Reach};
use crate::auth::principal::Principal;
use crate::documents::{Pause, json_body, pause_next, paused, unique_error};
use crate::jobs::{Code, JobError};
use crate::locks::{named, refuse_if_held};
use crate::params::{lock_check, no_params};
use crate::populate::{link_targets, prepare, published_links};
use crate::versions::{Doc, DocPath, GlobalPath, in_collection, of_global};
use crate::{ApiError, AppState};

pub(crate) const PUBLISH: &str = "publish";
pub(crate) const UNPUBLISH: &str = "unpublish";

/// What a job is for, so a new one replaces it: `publish:<document id>`.
pub(crate) fn dedupe_key(kind: &str, id: Uuid) -> String {
    format!("{kind}:{id}")
}

/// One side of a schedule as sent: left out leaves it, `null` cancels it, a time sets it.
type Side = Option<Option<OffsetDateTime>>;

/// The body of a `PUT`: `publishAt` and `unpublishAt`, each an RFC 3339 time within the
/// next 10 years, `null`, or left out.
fn sides(body: &Value) -> Result<(Side, Side), ApiError> {
    const BAD: &str = "must be an RFC 3339 date and time, or null";
    let Value::Object(body) = body else {
        return Err(ApiError::BadRequest(
            "send an object with publishAt, unpublishAt or both".into(),
        ));
    };
    if let Some(k) = body
        .keys()
        .find(|k| *k != "publishAt" && *k != "unpublishAt")
    {
        return Err(ApiError::BadRequest(format!(
            "unknown key `{k}`; use publishAt or unpublishAt"
        )));
    }
    let now = OffsetDateTime::now_utc();
    // Only 29 February has no date 10 years on; the day before it does.
    let latest = now
        .replace_year(now.year() + 10)
        .unwrap_or(now + time::Duration::days(3652));
    let mut errors = Vec::new();
    let mut side = |key: &str| -> Side {
        let mut refuse = |message: &str| {
            errors.push(FieldError {
                path: key.into(),
                message: message.into(),
            });
            None
        };
        match body.get(key)? {
            Value::Null => Some(None),
            Value::String(s) => match OffsetDateTime::parse(s, &Rfc3339) {
                Ok(t) if t <= now => refuse("must be in the future"),
                Ok(t) if t > latest => refuse("must be at most 10 years from now"),
                Ok(t) => Some(Some(t)),
                Err(_) => refuse(BAD),
            },
            _ => refuse(BAD),
        }
    };
    let publish = side("publishAt");
    let unpublish = side("unpublishAt");
    match errors.is_empty() {
        true => Ok((publish, unpublish)),
        false => Err(ApiError::Validation(errors)),
    }
}

/// Refuses an unpublish due no later than the publish, the sides sent judged with those
/// stored: it would run first, find nothing live, and leave the publish up for ever.
async fn in_order(
    tx: &mut PgConnection,
    id: Uuid,
    (publish, unpublish): (Side, Side),
) -> Result<(), ApiError> {
    let (mut publish_at, mut unpublish_at) = (None, None);
    for job in jobs::pending(&mut *tx, id).await? {
        match job.kind.as_str() {
            PUBLISH => publish_at = Some(job.run_at),
            UNPUBLISH => unpublish_at = Some(job.run_at),
            _ => {}
        }
    }
    match (
        publish.unwrap_or(publish_at),
        unpublish.unwrap_or(unpublish_at),
    ) {
        // Named by the side sent, or by the unpublish when both were.
        (Some(p), Some(u)) if u <= p => Err(ApiError::Validation(vec![match unpublish {
            None => FieldError {
                path: "publishAt".into(),
                message: "must be before unpublishAt".into(),
            },
            Some(_) => FieldError {
                path: "unpublishAt".into(),
                message: "must be after publishAt".into(),
            },
        }])),
        _ => Ok(()),
    }
}

/// The document's pending publish and unpublish times, or nulls.
async fn pending(state: &AppState, id: Uuid) -> Result<Value, ApiError> {
    let mut out = json!({ "publishAt": null, "unpublishAt": null });
    for job in jobs::pending(&state.pool, id).await? {
        let key = match job.kind.as_str() {
            PUBLISH => "publishAt",
            UNPUBLISH => "unpublishAt",
            _ => continue,
        };
        let at = job
            .run_at
            .format(&Rfc3339)
            .map_err(|e| ApiError::Internal(e.to_string()))?;
        out[key] = at.into();
    }
    Ok(out)
}

/// Replaces the pending job of `kind` with one at `job`'s time and payload, or cancels it.
async fn set(
    tx: &mut PgConnection,
    access: &Access,
    d: &Doc,
    kind: &str,
    job: Option<(OffsetDateTime, Value)>,
) -> Result<(), ApiError> {
    let key = dedupe_key(kind, d.id);
    let Some((run_at, payload)) = job else {
        jobs::cancel(tx, &key).await?;
        return Ok(());
    };
    let job = NewJob {
        kind,
        document_id: Some(d.id),
        collection_id: Some(d.c.id),
        payload,
        run_at,
        dedupe_key: Some(key),
        created_by: access.user_id(),
        key_id: access.key_id(),
        max_attempts: None,
    };
    match jobs::enqueue(tx, &job).await {
        Ok(_) => Ok(()),
        // Only when more callers than enqueue retries for schedule this at once.
        Err(DbError::UniqueViolation(c)) if c == "jobs_one_pending" => Err(ApiError::Conflict(
            "the schedule changed at the same time; try again".into(),
        )),
        Err(e) => Err(e.into()),
    }
}

/// The schedule, to a caller who may read the draft; only the ID to one who can't, such
/// as a publish-only key (Ruling T5-2).
async fn respond(state: &AppState, access: &Access, d: &Doc) -> Result<Json<Value>, ApiError> {
    if !access
        .can_read(&state.pool, &d.c, d.id, DocCopy::Draft)
        .await?
    {
        return Ok(Json(json!({ "id": d.id })));
    }
    Ok(Json(pending(state, d.id).await?))
}

/// Sets either side or both, as `publish` and `unpublish` would be checked now. A publish
/// takes its snapshot of the draft now, which must pass full validation.
async fn put_schedule(
    state: &AppState,
    access: &Access,
    d: Doc,
    raw: Option<String>,
    body: Result<Json<Value>, JsonRejection>,
    headers: &HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let c = &d.c;
    // A collection's handler checked it before reading the ID.
    if d.global() {
        access.scope(Action::Publish, &c.schema.slug)?;
    }
    // After the scope, so a key without it hears 403 whatever header it sent.
    let check = lock_check(headers)?;
    no_params(raw.as_deref())?;
    // Rights before the body, so a caller who may not schedule hears that first.
    let guard = access.publish_guard(&state.pool, None, c, d.id).await?;
    let (publish, unpublish) = sides(&json_body(body)?)?;
    let targets = link_targets(None, state, c).await?;
    let done = in_tx::<_, ApiError>(&state.pool, async |tx: &mut PgConnection| {
        // Locked as a publish locks it, so the rights are judged on the draft snapshotted, and
        // a trash waits for this to commit, then cancels what it queued.
        let draft = documents::lock_in(
            tx,
            c.id,
            c.schema_version,
            d.id,
            DocCopy::Draft,
            guard.filter.as_ref(),
            guard.owner,
        )
        .await?;
        refuse_if_held(tx, check.as_ref(), &d).await?;
        in_order(tx, d.id, (publish, unpublish)).await?;
        if let Some(at) = publish {
            let job = match at {
                None => None,
                Some(at) => {
                    access
                        .validate(c, Mode::Full, &json!({}), Some(&draft))
                        .map_err(ApiError::Validation)
                        .and_then(|data| prepare(&targets, c, data, Some(&draft)))
                        .map_err(|e| access.hide(c, e, Some(&draft)))?;
                    let version =
                        record_version(tx, d.id, c, DocCopy::Draft, &draft, access.user_id())
                            .await?;
                    Some((at, json!({ "version": version })))
                }
            };
            set(tx, access, &d, PUBLISH, job).await?;
        }
        if let Some(at) = unpublish {
            set(tx, access, &d, UNPUBLISH, at.map(|at| (at, json!({})))).await?;
        }
        Ok(End::Commit(()))
    })
    .await;
    named(state, access, &d, done).await?;
    respond(state, access, &d).await
}

/// What's scheduled, for a caller who may read the draft.
async fn get_schedule(
    state: &AppState,
    access: &Access,
    d: Doc,
    raw: Option<String>,
) -> Result<Json<Value>, ApiError> {
    let c = &d.c;
    if d.global() {
        access.scope(Action::ReadDrafts, &c.schema.slug)?;
    }
    no_params(raw.as_deref())?;
    access.copy_for(c, true)?;
    if !access
        .can_read(&state.pool, c, d.id, DocCopy::Draft)
        .await?
    {
        // A global's existence isn't secret, so one a rule limits is refused, saved or not,
        // as its history is; only a never-saved one nothing limits is missing.
        let limited = access.readable_of(c).is_some_and(|r| r.filter.is_some());
        let known = d.global()
            && (limited
                || documents::get(&state.pool, c.id, d.id, DocCopy::Draft)
                    .await
                    .is_ok());
        return Err(match known {
            true => access.refuse(),
            false => ApiError::NotFound,
        });
    }
    Ok(Json(pending(state, d.id).await?))
}

/// Cancels both sides.
async fn delete_schedule(
    state: &AppState,
    access: &Access,
    d: Doc,
    raw: Option<String>,
    headers: &HeaderMap,
) -> Result<StatusCode, ApiError> {
    let c = &d.c;
    if d.global() {
        access.scope(Action::Publish, &c.schema.slug)?;
    }
    // After the scope, so a key without it hears 403 whatever header it sent.
    let check = lock_check(headers)?;
    no_params(raw.as_deref())?;
    let guard = access.publish_guard(&state.pool, None, c, d.id).await?;
    let done = in_tx::<_, ApiError>(&state.pool, async |tx: &mut PgConnection| {
        documents::lock_in(
            tx,
            c.id,
            c.schema_version,
            d.id,
            DocCopy::Draft,
            guard.filter.as_ref(),
            guard.owner,
        )
        .await?;
        refuse_if_held(tx, check.as_ref(), &d).await?;
        for kind in [PUBLISH, UNPUBLISH] {
            set(tx, access, &d, kind, None).await?;
        }
        Ok(End::Commit(()))
    })
    .await;
    named(state, access, &d, done).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Why a run failed, from an API error: only a fault of ours, or of the database, or a
/// schema change, is worth running again. A refusal (`Invalid`, `Refused`) ends the job with
/// what the route would have answered, its status and problem, as a failed collection job
/// keeps it; anything else ends it with its code alone.
fn why(e: ApiError) -> JobError {
    let code = match &e {
        ApiError::NotFound => Code::DocumentDeleted,
        e => Code::of(e),
    };
    let e = crate::jobs::capped(e);
    let error = words(&e);
    match code {
        Code::Fault | Code::SchemaChanged => JobError::retry(code, error),
        Code::Invalid | Code::Refused => {
            JobError::failed(code, error, crate::jobs::failed_answer(e))
        }
        code => JobError::permanent(code, error),
    }
}

/// What a failed run is logged as: `e`'s words, for operators. `e` is capped already.
fn words(e: &ApiError) -> String {
    match e {
        // The code is for clients; the log keeps the words.
        ApiError::Coded { inner, .. } => words(inner),
        ApiError::Internal(cause) => cause.clone(),
        ApiError::Validation(errors) => errors
            .iter()
            .map(|e| format!("{}: {}", e.path, e.message))
            .collect::<Vec<_>>()
            .join("; "),
        ApiError::NotFound => "document deleted".into(),
        ApiError::Unique(constraint) => format!("a value must be unique ({constraint})"),
        ApiError::SchemaChanged(_) => crate::error::SCHEMA_CHANGED.into(),
        ApiError::Forbidden(d)
        | ApiError::Unauthorized(d)
        | ApiError::BadRequest(d)
        | ApiError::Conflict(d) => d.clone(),
        other => format!("{other:?}"),
    }
}

/// `why`, for a database error: a schema change or a database fault runs again.
fn db(e: DbError) -> JobError {
    match e {
        DbError::SchemaChanged(_) => JobError::retry(Code::SchemaChanged, e.to_string()),
        DbError::Sqlx(_) => JobError::retry(Code::Fault, e.to_string()),
        e => why(e.into()),
    }
}

/// `db`, for what publishing ran into: a unique clash says which field.
fn published(c: &Collection, e: DbError) -> JobError {
    match e {
        DbError::UniqueViolation(_) => why(unique_error(c, e.into())),
        e => db(e),
    }
}

/// Why the scheduler's rights refuse the run now. The run has seen the document is there,
/// so a 404 means they can no longer read it.
fn refused(e: ApiError) -> JobError {
    let e = match e {
        ApiError::NotFound => ApiError::Forbidden("they can no longer read it".into()),
        e => e,
    };
    match why(e) {
        JobError::Failed {
            code,
            error,
            result,
        } => JobError::failed(
            code,
            format!("whoever scheduled it can't publish it now: {error}"),
            result,
        ),
        retry => retry,
    }
}

/// The snapshot a publish job ships, fully validated. Its links are checked as a publish
/// checks the draft's, in the job's transaction (`published_links`).
async fn snapshot(
    state: &AppState,
    c: &Collection,
    id: Uuid,
    job: &Job,
) -> Result<Prepared, JobError> {
    let version = job
        .payload
        .get("version")
        .and_then(Value::as_str)
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| JobError::permanent(Code::Fault, "the job names no version"))?;
    let v = match versions::get(&state.pool, id, version).await {
        Ok(v) => v,
        Err(DbError::NotFound) => {
            return Err(JobError::permanent(
                Code::DocumentDeleted,
                "the scheduled version is gone",
            ));
        }
        Err(e) => return Err(db(e)),
    };
    let data = v.data.unwrap_or_default();
    let targets = link_targets(None, state, c).await.map_err(why)?;
    // Published as a publish now would publish it: what the snapshot carries is spared.
    let anyone = |_: &str, _: &serde_json::Map<String, Value>| true;
    let fields = c.schema.data();
    let mut prepared = validate_document_as(Mode::Full, fields, &json!({}), Some(&data), &anyone)
        .map_err(ApiError::Validation)
        .and_then(|prepared| prepare(&targets, c, prepared, Some(&data)))
        .map_err(why)?;
    // What's published is the snapshot, its stored file included.
    prepared.file = v.file_id.map_or(FileChange::Clear, FileChange::Set);
    Ok(prepared)
}

/// Runs a `publish` or `unpublish` job, as whoever scheduled it is now, in one transaction
/// with `complete_in`.
pub(crate) async fn run(state: &AppState, job: &Job) -> Result<(), JobError> {
    let gone = || JobError::permanent(Code::DocumentDeleted, "document deleted");
    let (Some(id), Some(collection)) = (job.document_id, job.collection_id) else {
        return Err(JobError::permanent(
            Code::Fault,
            "the job names no document",
        ));
    };
    // Deleting a collection deletes its jobs, so this one's is still loading.
    let c = state.schemas.get_by_id(collection).ok_or_else(|| {
        JobError::retry(
            Code::SchemaChanged,
            "its collection isn't loaded on this server yet",
        )
    })?;
    let user = job
        .created_by
        .ok_or_else(|| JobError::permanent(Code::NotScheduledByAnyone, "nobody scheduled it"))?;
    let principal = Principal::for_job(state, user, job.key_id)
        .await
        .map_err(why)?
        .ok_or_else(|| {
            JobError::permanent(
                Code::SchedulerRemoved,
                match job.key_id {
                    Some(_) => "the API key that scheduled it was revoked or has expired, or its owner was removed",
                    None => "the user who scheduled it was removed",
                },
            )
        })?;
    let access = Access::new(state, principal, Reach::From(&c))
        .await
        .map_err(why)?;
    match documents::get(&state.pool, c.id, id, DocCopy::Draft).await {
        Ok(_) => {}
        Err(DbError::NotFound) => return Err(gone()),
        Err(e) => return Err(db(e)),
    }
    access
        .scope(Action::Publish, &c.schema.slug)
        .map_err(refused)?;
    let guard = access
        .publish_guard(&state.pool, None, &c, id)
        .await
        .map_err(refused)?;
    let publish = match job.kind == PUBLISH {
        true => Some(snapshot(state, &c, id, job).await?),
        false => None,
    };
    paused("scheduled", id).await;
    in_tx(&state.pool, async |tx: &mut PgConnection| {
        documents::lock_in(
            tx,
            c.id,
            c.schema_version,
            id,
            DocCopy::Draft,
            guard.filter.as_ref(),
            guard.owner,
        )
        .await
        .map_err(|e| match e {
            DbError::NotFound => gone(),
            DbError::Forbidden => JobError::permanent(
                Code::Refused,
                "whoever scheduled it can't publish it now: an access rule refuses it",
            ),
            e => db(e),
        })?;
        // After the document's lock, which every write takes first, and before the work: from
        // here no other worker can take the job over.
        if !jobs::complete_in(tx, job).await.map_err(db)? {
            return Ok(End::Rollback(()));
        }
        if let Some(p) = &publish {
            published_links(tx, state, &access, &c, p)
                .await
                .map_err(why)?;
        }
        match &publish {
            Some(p) => documents::publish_in(tx, &c, id, Some(p), Some(user))
                .await
                .map(drop)
                .map_err(|e| published(&c, e))?,
            // Nothing live is what it's for, so it's done; the refusal comes before any write.
            None => match documents::unpublish_in(tx, &c, id, Some(user)).await {
                Ok(_) | Err(DbError::Refused(_)) => {}
                Err(e) => return Err(db(e)),
            },
        }
        Ok(End::Commit(()))
    })
    .await
}

/// Pauses the next scheduled publish or unpublish of document `id` once its job is claimed
/// and before it locks the document, as `pause_next_publish` does a publish.
#[doc(hidden)]
pub fn pause_next_scheduled(id: Uuid) -> Arc<Pause> {
    pause_next("scheduled", id)
}

type Body = Result<Json<Value>, JsonRejection>;

pub async fn put(
    State(state): State<AppState>,
    access: Access,
    path: DocPath,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    let d = in_collection(&state, &access, Action::Publish, &slug, &id)?;
    put_schedule(&state, &access, d, raw, body, &headers).await
}

pub async fn get(
    State(state): State<AppState>,
    access: Access,
    path: DocPath,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    let d = in_collection(&state, &access, Action::ReadDrafts, &slug, &id)?;
    get_schedule(&state, &access, d, raw).await
}

pub async fn delete(
    State(state): State<AppState>,
    access: Access,
    path: DocPath,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    let d = in_collection(&state, &access, Action::Publish, &slug, &id)?;
    delete_schedule(&state, &access, d, raw, &headers).await
}

pub async fn put_global(
    State(state): State<AppState>,
    access: Access,
    path: GlobalPath,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Value>, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    let d = of_global(&state, slug)?;
    put_schedule(&state, &access, d, raw, body, &headers).await
}

pub async fn get_global(
    State(state): State<AppState>,
    access: Access,
    path: GlobalPath,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    get_schedule(&state, &access, of_global(&state, slug)?, raw).await
}

pub async fn delete_global(
    State(state): State<AppState>,
    access: Access,
    path: GlobalPath,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    let d = of_global(&state, slug)?;
    delete_schedule(&state, &access, d, raw, &headers).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The code and kept result of a run that ended for good.
    fn failed(e: JobError) -> (Code, String, Value) {
        match e {
            JobError::Failed {
                code,
                error,
                result,
            } => (code, error, result),
            e => panic!("not failed: {e:?}"),
        }
    }

    #[test]
    fn a_validation_refusal_keeps_its_problem() {
        let e = ApiError::Validation(vec![FieldError {
            path: "slug".into(),
            message: "is required".into(),
        }]);
        let (code, error, result) = failed(why(e));
        assert_eq!(code, Code::Invalid);
        assert_eq!(error, "slug: is required");
        assert_eq!(result["status"], 422);
        assert_eq!(result["problem"]["status"], 422);
        assert_eq!(
            result["problem"]["errors"],
            json!([{"path": "slug", "message": "is required"}])
        );
        // There was no request.
        assert!(result["problem"].get("requestId").is_none(), "{result}");
    }

    #[test]
    fn a_long_list_of_errors_is_kept_capped() {
        let errors = (0..5_000)
            .map(|i| tachyon_core::FieldError {
                path: format!("links.{i}"),
                message: "doesn't match any document in the related collection".into(),
            })
            .collect();
        let (_, why, result) = failed(why(ApiError::Validation(errors)));
        let max = tachyon_core::validate::MAX_ERRORS;
        assert_eq!(why.matches("; ").count(), max);
        assert!(why.ends_with(": and more errors, not listed"), "{why}");
        assert_eq!(
            result["problem"]["errors"].as_array().unwrap().len(),
            max + 1
        );
    }

    #[test]
    fn a_rights_refusal_is_refused() {
        let (code, error, result) = failed(refused(ApiError::NotFound));
        assert_eq!(code, Code::Refused);
        assert!(error.contains("can no longer read it"), "{error}");
        assert_eq!(result["status"], 403);
        assert_eq!(result["problem"]["status"], 403);
        let (code, _, result) = failed(refused(ApiError::Forbidden("no".into())));
        assert_eq!(code, Code::Refused);
        assert_eq!(result["problem"]["detail"], "no");
    }

    #[test]
    fn database_faults_and_schema_changes_run_again() {
        for e in [
            DbError::SchemaChanged(tachyon_db::SchemaAt {
                collection: Uuid::nil(),
                version: 1,
            }),
            DbError::Sqlx(sqlx::Error::PoolTimedOut),
        ] {
            assert!(matches!(db(e), JobError::Retry { .. }));
        }
        for e in [
            ApiError::Internal("boom".into()),
            ApiError::Conflict(crate::error::TRY_AGAIN.into()),
        ] {
            assert!(matches!(
                why(e),
                JobError::Retry {
                    code: Code::Fault,
                    ..
                }
            ));
        }
        let (code, error, result) = failed(db(DbError::Refused("`x` isn't published".into())));
        assert_eq!(code, Code::Refused);
        assert_eq!(error, "`x` isn't published");
        assert_eq!(result["status"], 409);
    }

    #[test]
    fn a_schema_change_runs_again() {
        assert!(matches!(
            why(ApiError::SchemaChanged(tachyon_db::SchemaAt {
                collection: Uuid::nil(),
                version: 1,
            })),
            JobError::Retry {
                code: Code::SchemaChanged,
                ..
            }
        ));
    }

    #[test]
    fn only_a_refusal_keeps_a_problem() {
        let busy = ApiError::Busy {
            detail: "busy".into(),
            retry_after: 1,
        };
        for (e, want) in [
            (ApiError::NotFound, Code::DocumentDeleted),
            (busy, Code::Busy),
        ] {
            assert!(
                matches!(why(e), JobError::Permanent { code, .. } if code == want),
                "{want:?}"
            );
        }
    }

    #[test]
    fn a_coded_refusal_keeps_its_words() {
        let e = DbError::Stale {
            label: "Post".into(),
        };
        let (_, error, result) = failed(db(e));
        assert_eq!(
            error,
            "Post changed since you opened it. Reload it and try again."
        );
        assert_eq!(result["problem"]["code"], "stale");
        assert!(matches!(
            why(ApiError::Internal("boom".into()).coded("x")),
            JobError::Retry { error: d, .. } if d == "boom"
        ));
    }

    #[test]
    fn a_unique_clash_names_its_field() {
        use tachyon_core::query::{ValueKind, value_kind};
        use tachyon_db::indexes::{IndexKind, index_name};

        let schema: tachyon_core::CollectionSchema = serde_json::from_value(json!({
            "slug": "posts",
            "fields": [{"name": "slug", "type": "text", "unique": true}],
        }))
        .unwrap();
        let c = Collection {
            id: Uuid::now_v7(),
            schema: sqlx::types::Json(schema),
            schema_version: 1,
            created_at: OffsetDateTime::now_utc(),
            updated_at: OffsetDateTime::now_utc(),
            builtin: false,
        };
        let kind = value_kind(&c.schema.data()[0].kind).unwrap();
        assert_eq!(kind, ValueKind::Text);
        let constraint = index_name(c.id, "slug", IndexKind::Unique, kind);
        let (code, error, result) = failed(published(&c, DbError::UniqueViolation(constraint)));
        assert_eq!(code, Code::Invalid);
        assert_eq!(
            error,
            "slug: must be unique; another document already uses this value"
        );
        let errors = &result["problem"]["errors"];
        assert_eq!(errors[0]["path"], "slug");
        assert!(
            errors[0]["message"]
                .as_str()
                .unwrap()
                .starts_with("must be unique"),
            "{result}"
        );
        assert!(matches!(
            published(&c, DbError::Sqlx(sqlx::Error::PoolTimedOut)),
            JobError::Retry { .. }
        ));
        assert!(matches!(
            published(
                &c,
                DbError::SchemaChanged(tachyon_db::SchemaAt {
                    collection: Uuid::nil(),
                    version: 1,
                })
            ),
            JobError::Retry { .. }
        ));
    }
}
