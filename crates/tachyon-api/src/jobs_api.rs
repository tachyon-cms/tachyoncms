//! The jobs routes: what whoever manages users may see of the jobs queue.

use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, RawQuery, State};
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use tachyon_core::access::path_readable;
use tachyon_core::auth::Action;
use tachyon_db::audit::{self, Actor, Entry};
use tachyon_db::auth::emails_and_roles;
use tachyon_db::collections::{self, Collection};
use tachyon_db::documents::{self, Document};
use tachyon_db::jobs::{self, JobRow, Requeue};
use tachyon_db::query::{get_many_readable, readable_ids};
use tachyon_db::{DbError, DocCopy, End, in_tx};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::access::{Access, Reach};
use crate::auth::authorize;
use crate::auth::client::Client;
use crate::auth::principal::Principal;
use crate::collections::{SCHEMA_CHANGE, SCHEMA_CREATE, SCHEMA_DELETE, SCHEMA_PREVIEW, job_json};
use crate::jobs::Code;
use crate::params::job_params;
use crate::{ApiError, AppState};

/// The keys of a kept problem anyone shown the job may see: the rest (`detail`, `preview`,
/// `referrers` and the like) can carry values no field rule checks here.
const SHOWN: [&str; 4] = ["type", "title", "status", "code"];

/// What `viewer` may see of a job's failure: `None` without a code, else the code, and for
/// a refusal (`invalid`, `refused`) of a job on `c` the problem kept in `result`, cut down
/// to `SHOWN` and its `errors`. An error about a field of `c` they can't read through every
/// field on its way, or one `c` doesn't have, is left out, and `hiddenErrors: true` says
/// some were, uncounted, as a refused publish says it (`OutsideFields`); one with no path is
/// left out unflagged. A job on no collection shows its code alone. `last_error` is free
/// text for operators: never pass it.
///
/// `c` comes only from the job's `collection_id`, and only when `viewer` can read the job's
/// document (`ReadDrafts` and its row rule): for one they can't read, or one trashed or
/// deleted, pass `None`.
pub(crate) fn error_json(
    code: Option<&str>,
    result: Option<&Value>,
    viewer: &Access,
    c: Option<&Collection>,
) -> Option<Value> {
    let code = code?;
    let mut out = json!({ "code": code });
    let refusal = [Code::Invalid, Code::Refused]
        .map(Code::as_str)
        .contains(&code);
    let (true, Some(c), Some(kept)) = (
        refusal,
        c,
        result
            .and_then(|r| r.get("problem"))
            .and_then(Value::as_object),
    ) else {
        return Some(out);
    };
    let mut problem: Map<String, Value> = SHOWN
        .iter()
        .filter_map(|&k| Some((k.to_owned(), kept.get(k)?.clone())))
        .collect();
    if let Some(errors) = kept.get("errors").and_then(Value::as_array) {
        let caller = viewer.caller();
        let mut hidden = false;
        let shown: Vec<Value> = errors
            .iter()
            .filter(|e| match e.get("path").and_then(Value::as_str) {
                None | Some("") => false,
                Some(path) if path_readable(c.schema.data(), path, &caller) => true,
                Some(_) => {
                    hidden = true;
                    false
                }
            })
            .cloned()
            .collect();
        problem.insert("errors".into(), shown.into());
        if hidden {
            problem.insert("hiddenErrors".into(), true.into());
        }
    }
    out["problem"] = problem.into();
    Some(out)
}

/// `GET /api/admin/jobs`: a page of jobs, for whoever manages users (the roles routes'
/// check), filtered by `job_params`. `limit=0` answers only `totalDocs`.
pub async fn list(
    State(state): State<AppState>,
    principal: Principal,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    authorize(&principal, Action::Users, "users")?;
    let filter = job_params(raw.as_deref())?;
    let (rows, total) = jobs::list(&state.pool, &filter).await?;
    if filter.limit == 0 {
        return Ok(Json(json!({ "totalDocs": total })));
    }
    let more = (filter.page - 1) * filter.limit + (rows.len() as i64) < total;
    let docs = rows_json(&state, principal, &rows).await?;
    Ok(Json(json!({
        "docs": docs,
        "totalDocs": total,
        "page": filter.page,
        "limit": filter.limit,
        "hasNextPage": more,
    })))
}

/// `GET /api/admin/jobs/{id}`: a schema job, as its builder polls it, for whoever may change
/// schemas (an Admin too); any job as the list shows it, for whoever manages users. Anything
/// else is missing.
pub async fn get_one(
    State(state): State<AppState>,
    principal: Principal,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<Value>, ApiError> {
    let schemas = authorize(&principal, Action::Schemas, "").is_ok();
    if !schemas {
        authorize(&principal, Action::Users, "users")?;
    }
    let Path(id) = path.map_err(|_| ApiError::NotFound)?;
    let id: Uuid = id.parse().map_err(|_| ApiError::NotFound)?;
    let row = jobs::row(&state.pool, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let schema_kind =
        [SCHEMA_CHANGE, SCHEMA_PREVIEW, SCHEMA_CREATE, SCHEMA_DELETE].contains(&row.kind.as_str());
    if schemas && schema_kind {
        let status = jobs::status(&state.pool, id)
            .await?
            .ok_or(ApiError::NotFound)?;
        return Ok(Json(job_json(&status)?));
    }
    if authorize(&principal, Action::Users, "users").is_err() {
        return Err(ApiError::NotFound);
    }
    let mut docs = rows_json(&state, principal, std::slice::from_ref(&row)).await?;
    Ok(Json(docs.pop().unwrap_or_default()))
}

/// `POST /api/admin/jobs/{id}/retry`: queues a failed job again, for whoever manages users,
/// once the checks its kind needs find the world hasn't moved on since it failed. The
/// checks, the requeue and its audit row are one transaction under the job's row lock, so
/// two retries at once requeue it once. It still runs as whoever queued it.
pub async fn retry(
    State(state): State<AppState>,
    principal: Principal,
    client: Client,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<Value>, ApiError> {
    authorize(&principal, Action::Users, "users")?;
    let Path(id) = path.map_err(|_| ApiError::NotFound)?;
    let id: Uuid = id.parse().map_err(|_| ApiError::NotFound)?;
    let actor = actor(&principal)?;
    let refused = |code: &'static str, why: &str| -> Result<End<JobRow>, ApiError> {
        Err(ApiError::Conflict(why.into()).coded(code))
    };
    // A document job's document is locked before the job, the order a running publish
    // takes them, so no edit commits between the check and the requeue.
    let peek = jobs::row(&state.pool, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let document = match (policy(&peek.kind, peek.max_attempts).0, peek.collection_id) {
        (RetryPolicy::CheckedDocument, Some(c)) => peek.document_id.map(|d| (c, d)),
        _ => None,
    };
    let row = in_tx(&state.pool, async |tx: &mut PgConnection| {
        // False when the document, or its collection's schema, moved on: trashed, deleted,
        // or changed under the version cached here.
        let mut locked = true;
        if let Some((cid, doc)) = document {
            locked = match state.schemas.get_by_id(cid) {
                None => false,
                Some(c) => {
                    match documents::lock_in(
                        tx,
                        c.id,
                        c.schema_version,
                        doc,
                        DocCopy::Draft,
                        None,
                        None,
                    )
                    .await
                    {
                        Ok(_) => true,
                        Err(DbError::NotFound | DbError::SchemaChanged(_)) => false,
                        Err(e) => return Err(e.into()),
                    }
                }
            };
        }
        let row = jobs::row_locked(tx, id).await?.ok_or(ApiError::NotFound)?;
        if row.state != "failed" {
            return refused("not_failed", "only a failed job can be retried");
        }
        let changed = "it's out of date: what it works on changed since it failed";
        match policy(&row.kind, row.max_attempts).0 {
            RetryPolicy::Never => return refused("not_retryable", "this job can't be retried"),
            RetryPolicy::Plain => {}
            RetryPolicy::CheckedDocument => {
                if !locked || jobs::changed_since(tx, id).await? {
                    return refused("changed_since", changed);
                }
            }
            RetryPolicy::CheckedSchema => {
                let payload = jobs::payload(tx, id).await?.unwrap_or_default();
                let (Some(slug), Some(version)) = (
                    payload["slug"].as_str(),
                    payload["request"]["schemaVersion"].as_i64(),
                ) else {
                    return refused(
                        "not_retryable",
                        "it names no schema version to check, so it can't be retried",
                    );
                };
                match collections::get_by_slug(&mut *tx, slug).await {
                    Ok(c) if i64::from(c.schema_version) == version => {}
                    Ok(_) | Err(DbError::NotFound) => return refused("changed_since", changed),
                    Err(e) => return Err(e.into()),
                }
            }
        }
        match jobs::requeue_failed(tx, id).await? {
            Requeue::Done => {}
            Requeue::NotFailed => {
                return refused("not_failed", "only a failed job can be retried");
            }
            Requeue::NewerPending => {
                return refused("newer_pending", "a newer job for the same thing is pending");
            }
        }
        audited(tx, actor, &client, "job.retried", &row).await?;
        Ok(End::Commit(row))
    })
    .await?;
    answer(&state, principal, row.id).await
}

/// `POST /api/admin/jobs/{id}/cancel`: cancels a queued job, for whoever manages users, when
/// its kind may be cancelled. A scheduled publish or unpublish is cancelled under its
/// document's write lock, taken before the job's as a running publish takes them, and
/// leaves the document's other scheduled job be. The cancel and its audit row are one
/// transaction.
pub async fn cancel(
    State(state): State<AppState>,
    principal: Principal,
    client: Client,
    path: Result<Path<String>, PathRejection>,
) -> Result<Json<Value>, ApiError> {
    authorize(&principal, Action::Users, "users")?;
    let Path(id) = path.map_err(|_| ApiError::NotFound)?;
    let id: Uuid = id.parse().map_err(|_| ApiError::NotFound)?;
    let actor = actor(&principal)?;
    let refused = |code: &'static str, why: &str| -> Result<End<JobRow>, ApiError> {
        Err(ApiError::Conflict(why.into()).coded(code))
    };
    let running = "Can't stop a running job.";
    let peek = jobs::row(&state.pool, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let document = match (policy(&peek.kind, peek.max_attempts).1, peek.collection_id) {
        (CancelPolicy::DocumentSchedule, Some(c)) => peek.document_id.map(|d| (c, d)),
        _ => None,
    };
    let row = in_tx(&state.pool, async |tx: &mut PgConnection| {
        if let Some((cid, doc)) = document
            && let Some(c) = state.schemas.get_by_id(cid)
        {
            // A document trashed, deleted or under another schema since has no write to
            // wait for, and its job is still worth cancelling.
            match documents::lock_in(tx, c.id, c.schema_version, doc, DocCopy::Draft, None, None)
                .await
            {
                Ok(_) | Err(DbError::NotFound | DbError::SchemaChanged(_)) => {}
                Err(e) => return Err(e.into()),
            }
        }
        let row = jobs::row_locked(tx, id).await?.ok_or(ApiError::NotFound)?;
        match row.state.as_str() {
            "running" => return refused("running", running),
            "queued" => {}
            _ => return refused("not_queued", "only a queued job can be cancelled"),
        }
        if policy(&row.kind, row.max_attempts).1 == CancelPolicy::Never {
            return refused("not_cancellable", "this job can't be cancelled");
        }
        // Under the job's row lock a claim, which skips locked rows, can't take it now;
        // should one have, it's running.
        if !jobs::cancel_queued_by_id(tx, id).await? {
            return refused("running", running);
        }
        audited(tx, actor, &client, "job.cancelled", &row).await?;
        Ok(End::Commit(row))
    })
    .await?;
    answer(&state, principal, row.id).await
}

/// Who `principal`, authorized, is in the audit log.
pub(crate) fn actor(principal: &Principal) -> Result<Actor, ApiError> {
    Ok(match principal {
        Principal::Key { key, .. } => Actor::Key(*key),
        p => Actor::User(
            p.identity()
                .ok_or_else(|| ApiError::Internal("an authorized caller with no identity".into()))?
                .user_id,
        ),
    })
}

/// Records `action` on job `row` by `actor` from `client`, in `tx`.
async fn audited(
    tx: &mut PgConnection,
    actor: Actor,
    client: &Client,
    action: &str,
    row: &JobRow,
) -> Result<(), ApiError> {
    let entry = Entry {
        actor,
        action,
        subject: Some(("job", row.id)),
        // The placeholder of a server without connect info is no one's address.
        client: Some(client.ip).filter(|ip| !ip.is_unspecified()),
        detail: json!({ "kind": row.kind }),
    };
    audit::write(tx, &entry).await?;
    Ok(())
}

/// Job `id` as `principal` is shown it, read again after the change committed.
async fn answer(state: &AppState, principal: Principal, id: Uuid) -> Result<Json<Value>, ApiError> {
    let row = jobs::row(&state.pool, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let mut docs = rows_json(state, principal, std::slice::from_ref(&row)).await?;
    Ok(Json(docs.pop().unwrap_or_default()))
}

/// `rows` as `principal` is shown them: each document's title as they read it, and the
/// job's kept problem only when they may read the draft it works on, a read or two per
/// collection.
async fn rows_json(
    state: &AppState,
    principal: Principal,
    rows: &[JobRow],
) -> Result<Vec<Value>, ApiError> {
    let viewer = Access::new(state, principal, Reach::Everything).await?;
    let mut by_collection: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for r in rows {
        if let (Some(c), Some(d)) = (r.collection_id, r.document_id) {
            by_collection.entry(c).or_default().push(d);
        }
    }
    let mut collections = HashMap::new();
    // Each document as they read it, for its title: its draft where they may read that,
    // else what's published.
    let mut titled: HashMap<Uuid, Document> = HashMap::new();
    // The documents whose copy a job works on, the draft where there are drafts, they may
    // read.
    let mut readable: HashSet<Uuid> = HashSet::new();
    for (cid, ids) in by_collection {
        let Some(c) = state.schemas.get_by_id(cid) else {
            continue;
        };
        if let Some(read) = viewer.title_readable(&c) {
            let read = HashMap::from([(c.id, read)]);
            let docs = get_many_readable(&state.pool, &ids, &read).await?;
            // Without drafts both reads are of the published copy: the first settles it.
            if !c.schema.drafts() {
                readable.extend(docs.iter().map(|(_, d)| d.id));
            }
            titled.extend(docs.into_iter().map(|(_, d)| (d.id, d)));
        }
        if c.schema.drafts()
            && let Some(read) = viewer.job_readable(&c)
        {
            let read = HashMap::from([(c.id, read)]);
            readable.extend(readable_ids(&state.pool, &ids, &read).await?);
        }
        collections.insert(cid, c);
    }
    let users: Vec<Uuid> = rows.iter().filter_map(|r| r.created_by).collect();
    let emails: HashMap<Uuid, String> = emails_and_roles(&state.pool, &users)
        .await?
        .into_iter()
        .map(|(id, email, _)| (id, email))
        .collect();
    let at = |t: OffsetDateTime| {
        t.format(&Rfc3339)
            .map_err(|e| ApiError::Internal(e.to_string()))
    };
    rows.iter()
        .map(|r| {
            let (retry, cancel) = policy(&r.kind, r.max_attempts);
            let c = r.collection_id.and_then(|id| collections.get(&id));
            // Only a document they can read lends its collection to the problem's check.
            let shown = c
                .filter(|_| r.document_id.is_some_and(|id| readable.contains(&id)))
                .map(|c| &**c);
            let document = match (c, r.document_id) {
                (Some(c), Some(id)) => json!({
                    "collection": c.schema.slug,
                    "id": id,
                    "title": titled.get(&id).and_then(|d| title(&viewer, c, d)),
                }),
                _ => Value::Null,
            };
            let created_by = r.created_by.and_then(|id| {
                emails
                    .get(&id)
                    .map(|email| json!({ "id": id, "email": email }))
            });
            Ok(json!({
                "id": r.id,
                "kind": r.kind,
                "state": r.state,
                "attempts": r.attempts,
                "maxAttempts": r.max_attempts,
                "runAt": at(r.run_at)?,
                "createdAt": at(r.created_at)?,
                "finishedAt": r.finished_at.map(at).transpose()?,
                "document": document,
                "createdBy": created_by,
                "error": error_json(r.error_code.as_deref(), r.result.as_ref(), &viewer, shown),
                "canRetry": r.state == "failed" && retry != RetryPolicy::Never,
                "canCancel": r.state == "queued" && cancel != CancelPolicy::Never,
            }))
        })
        .collect()
}

/// What a retry must check before it re-queues a failed job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RetryPolicy {
    Plain,
    CheckedDocument,
    CheckedSchema,
    Never,
}

/// What a cancel must do for a queued job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CancelPolicy {
    DocumentSchedule,
    Plain,
    Never,
}

/// Which jobs are safe to run again or cancel. `i32::MAX` attempts marks the cleanup
/// sweep's endless job, which is never retried whatever its kind says.
pub(crate) fn policy(kind: &str, max_attempts: i32) -> (RetryPolicy, CancelPolicy) {
    use CancelPolicy as C;
    use RetryPolicy as R;
    if max_attempts == i32::MAX {
        return (R::Never, C::Never);
    }
    match kind {
        "file_cleanup" | "file_cleanup_sweep" | "image_sizes" | "regenerate_sizes"
        | "file_attributes" | "hash_files" => (R::Plain, C::Never),
        "publish" | "unpublish" => (R::CheckedDocument, C::DocumentSchedule),
        SCHEMA_CHANGE | SCHEMA_CREATE | SCHEMA_DELETE => (R::CheckedSchema, C::Never),
        SCHEMA_PREVIEW => (R::Never, C::Plain),
        _ => (R::Never, C::Never),
    }
}

/// `doc`'s title as `viewer` may read it: its `admin.useAsTitle` field, else a `title` or
/// `name` one, when that's a non-empty string or a number.
pub(crate) fn title(viewer: &Access, c: &Collection, doc: &Document) -> Option<Value> {
    let named = c.schema.admin.as_ref().and_then(|a| a.use_as_title.clone());
    let names = match &named {
        Some(n) => vec![n.as_str()],
        None => vec!["title", "name"],
    };
    names
        .into_iter()
        .filter(|n| viewer.reads(c, n))
        .filter_map(|n| doc.data.get(n))
        .find(|v| v.is_number() || v.as_str().is_some_and(|s| !s.trim().is_empty()))
        .cloned()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sqlx::PgPool;
    use tachyon_core::auth::{Abilities, Content};
    use tachyon_db::auth::{Identity, NewAccount, create_account, ensure_users_collection};
    use tachyon_db::documents::{self, Prepared};
    use tachyon_db::jobs::{self, NewJob};
    use tachyon_db::versions::record_version;
    use tachyon_db::{DocCopy, collections};
    use uuid::Uuid;

    use super::*;
    use crate::AppState;
    use crate::access::Reach;
    use crate::auth::principal::Principal;
    use crate::jobs::{LEASE, RunningJobs};
    use crate::schemas::Schemas;

    #[test]
    fn the_policy_matches_the_spec_table() {
        use CancelPolicy as C;
        use RetryPolicy as R;
        let n = jobs::DEFAULT_ATTEMPTS;
        for k in [
            "file_cleanup",
            "image_sizes",
            "regenerate_sizes",
            "file_attributes",
            "hash_files",
        ] {
            assert_eq!(policy(k, n), (R::Plain, C::Never), "{k}");
        }
        assert_eq!(
            policy("publish", n),
            (R::CheckedDocument, C::DocumentSchedule)
        );
        assert_eq!(
            policy("unpublish", n),
            (R::CheckedDocument, C::DocumentSchedule)
        );
        for k in ["schema_change", "schema_create", "schema_delete"] {
            assert_eq!(policy(k, n), (R::CheckedSchema, C::Never), "{k}");
        }
        assert_eq!(policy("schema_preview", n), (R::Never, C::Plain));
        assert_eq!(policy("made_up_kind", n), (R::Never, C::Never));
        // The sweep is created with i32::MAX attempts, so it never retries.
        assert_eq!(policy("file_cleanup_sweep", i32::MAX).0, R::Never);
        assert_eq!(policy("file_cleanup_sweep", n).0, R::Plain);
        assert_eq!(policy("image_sizes", i32::MAX).0, R::Never);
    }

    fn app_state(pool: &PgPool, schemas: Schemas) -> AppState {
        AppState {
            limits: Default::default(),
            pool: pool.clone(),
            schemas: Arc::new(schemas),
            auth: Arc::new(crate::auth::AuthState::new(Default::default()).unwrap()),
            inline_rows: crate::collections::INLINE_ROWS,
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
        }
    }

    /// `role`, signed in, managing users as an Admin does.
    async fn viewer(state: &AppState, c: &Collection, role: &str) -> Access {
        let principal = Principal::User {
            identity: Identity {
                user_id: Uuid::now_v7(),
                role: role.into(),
                abilities: Abilities {
                    content: Content::All,
                    schemas: true,
                    users: true,
                },
            },
            session: Uuid::now_v7(),
            cookie: false,
        };
        Access::new(state, principal, Reach::From(c)).await.unwrap()
    }

    /// A `posts` collection whose `secret` only editors read, and an editor's scheduled
    /// publish of it that failed on `secret`'s validation, run to its end: the state, and
    /// the job's id.
    async fn failed_publish(pool: &PgPool) -> (AppState, Uuid) {
        let users = ensure_users_collection(pool).await.unwrap();
        let new = NewAccount {
            email: "ed@example.com",
            name: "Ed",
            password_hash: "x",
            role: "editor",
        };
        let ed = create_account(pool, &users, &new, None).await.unwrap();
        let posts = json!({"slug": "posts", "versions": {"drafts": true}, "fields": [
            {"name": "title", "type": "text"},
            {"name": "secret", "type": "text", "access": {"read": {"role": "editor"}}}
        ]});
        collections::create(pool, &serde_json::from_value(posts).unwrap())
            .await
            .unwrap();
        let state = app_state(pool, Schemas::load(pool).await.unwrap());
        let c = state.schemas.get("posts").unwrap();
        let mut conn = pool.acquire().await.unwrap();
        let data = json!({"title": "Hi", "secret": "s"});
        let data = data.as_object().unwrap();
        let doc = documents::insert_in(
            &mut conn,
            c.id,
            c.schema_version,
            None,
            DocCopy::Draft,
            &Prepared::plain(data.clone()),
            Some(ed),
        )
        .await
        .unwrap();
        // A snapshot whose `secret` stopped being text, as no write since could leave it.
        let bad = json!({"title": "Hi", "secret": ["s"]});
        let version = record_version(
            &mut conn,
            doc.id,
            &c,
            DocCopy::Draft,
            bad.as_object().unwrap(),
            Some(ed),
        )
        .await
        .unwrap();
        let now = sqlx::query_scalar("SELECT now()")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        let job = NewJob {
            kind: "publish",
            document_id: Some(doc.id),
            collection_id: Some(c.id),
            payload: json!({"version": version.to_string()}),
            run_at: now,
            dedupe_key: None,
            created_by: Some(ed),
            key_id: None,
            max_attempts: Some(1),
        };
        let id = jobs::enqueue(&mut conn, &job).await.unwrap();
        let claimed = jobs::claim(pool, LEASE, &jobs::Retention::default())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(claimed.id, id);
        crate::jobs::run(&state, &RunningJobs::default(), claimed).await;
        (state, id)
    }

    async fn stored(pool: &PgPool, id: Uuid) -> (Option<String>, Option<Value>) {
        sqlx::query_as("SELECT error_code, result FROM jobs WHERE id = $1")
            .bind(id)
            .fetch_one(pool)
            .await
            .unwrap()
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_hidden_fields_error_is_dropped_and_flagged(pool: PgPool) {
        let (state, id) = failed_publish(&pool).await;
        let c = state.schemas.get("posts").unwrap();
        let (code, result) = stored(&pool, id).await;
        assert_eq!(code.as_deref(), Some("invalid"));
        let error = |viewer: &Access| {
            error_json(code.as_deref(), result.as_ref(), viewer, Some(&*c)).unwrap()
        };

        let manager = error(&viewer(&state, &c, "manager").await);
        assert_eq!(manager["code"], "invalid", "{manager}");
        assert_eq!(manager["problem"]["hiddenErrors"], true, "{manager}");
        assert_eq!(manager["problem"]["errors"], json!([]), "{manager}");
        assert_eq!(manager["problem"]["status"], 422, "{manager}");
        assert!(!manager.to_string().contains("secret"), "{manager}");

        let editor = error(&viewer(&state, &c, "editor").await);
        assert_eq!(editor["problem"]["errors"][0]["path"], "secret", "{editor}");
        assert!(editor["problem"].get("hiddenErrors").is_none(), "{editor}");
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn last_error_never_reaches_error_json(pool: PgPool) {
        const CANARY: &str = "canary-91b2";
        let (state, id) = failed_publish(&pool).await;
        let c = state.schemas.get("posts").unwrap();
        sqlx::query("UPDATE jobs SET last_error = $2 WHERE id = $1")
            .bind(id)
            .bind(CANARY)
            .execute(&pool)
            .await
            .unwrap();
        let (code, result) = stored(&pool, id).await;
        for role in ["manager", "editor"] {
            let viewer = viewer(&state, &c, role).await;
            for c in [Some(&*c), None] {
                let out = error_json(code.as_deref(), result.as_ref(), &viewer, c).unwrap();
                assert!(!out.to_string().contains(CANARY), "{out}");
            }
        }
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn only_a_refusal_on_a_collection_shows_its_problem(pool: PgPool) {
        let posts = json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text"},
            {"name": "seo", "type": "group", "fields": [
                {"name": "hidden", "type": "text", "access": {"read": false}},
                {"name": "shown", "type": "text"}
            ]},
            {"name": "rows", "type": "array", "fields": [
                {"name": "hidden", "type": "text", "access": {"read": false}},
                {"name": "shown", "type": "text"}
            ]},
            {"name": "locked", "type": "group", "access": {"read": false}, "fields": [
                {"name": "inner", "type": "text"}
            ]}
        ]});
        collections::create(&pool, &serde_json::from_value(posts).unwrap())
            .await
            .unwrap();
        let state = app_state(&pool, Schemas::load(&pool).await.unwrap());
        let c = state.schemas.get("posts").unwrap();
        let viewer = viewer(&state, &c, "manager").await;
        let error = |path: Value| json!({"path": path, "message": "is required"});
        let result = json!({"status": 422, "problem": {
            "title": "Validation failed", "status": 422, "detail": "d", "type": "t",
            "code": "invalid",
            "errors": [
                error(json!("title")),
                error(json!("seo.shown")),
                error(json!("rows.0.shown")),
                error(json!("seo.hidden")),
                error(json!("rows.0.hidden")),
                error(json!("locked.inner")),
                error(json!("nowhere")),
                error(json!("")),
                error(Value::Null),
            ]
        }});

        let out = error_json(Some("invalid"), Some(&result), &viewer, Some(&*c)).unwrap();
        let problem = &out["problem"];
        let paths: Vec<&str> = problem["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths, ["title", "seo.shown", "rows.0.shown"], "{out}");
        // The two with no path are left out, but only fields they can't read are flagged,
        // and four say no more than one would.
        assert_eq!(problem["hiddenErrors"], true, "{out}");
        for key in ["title", "status", "type", "code"] {
            assert_eq!(problem[key], result["problem"][key], "{key}");
        }

        let none_hidden = json!({"status": 403, "problem": {"status": 403, "errors": [
            error(json!("title")), error(json!("")), error(Value::Null)
        ]}});
        let out = error_json(Some("refused"), Some(&none_hidden), &viewer, Some(&*c)).unwrap();
        assert_eq!(
            out,
            json!({"code": "refused", "problem": {"status": 403, "errors": [error(json!("title"))]}}),
            "no hiddenErrors for errors with no path"
        );

        assert_eq!(
            error_json(Some("invalid"), Some(&result), &viewer, None),
            Some(json!({"code": "invalid"})),
            "a job on no collection"
        );
        assert_eq!(
            error_json(Some("fault"), Some(&result), &viewer, Some(&*c)),
            Some(json!({"code": "fault"})),
            "not a refusal"
        );
        assert_eq!(error_json(None, Some(&result), &viewer, Some(&*c)), None);
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_kept_problem_shows_only_the_keys_a_viewer_may_see(pool: PgPool) {
        const CANARY: &str = "canary-5d1e";
        let posts = json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]});
        collections::create(&pool, &serde_json::from_value(posts).unwrap())
            .await
            .unwrap();
        let state = app_state(&pool, Schemas::load(&pool).await.unwrap());
        let c = state.schemas.get("posts").unwrap();
        let viewer = viewer(&state, &c, "manager").await;
        let result = json!({"status": 409, "problem": {
            "type": "t", "title": "Conflict", "status": 409, "code": "linked",
            "detail": CANARY, "preview": {"title": CANARY}, "referrers": [CANARY],
            "fields": [CANARY], "documents": [CANARY], "requestId": CANARY,
        }});
        for code in ["refused", "invalid"] {
            let out = error_json(Some(code), Some(&result), &viewer, Some(&*c)).unwrap();
            assert_eq!(
                out,
                json!({"code": code, "problem":
                    {"type": "t", "title": "Conflict", "status": 409, "code": "linked"}}),
            );
            assert!(!out.to_string().contains(CANARY), "{out}");
        }
    }
}
