//! The trash: `GET /api/{collection}/trash`, `GET /api/{collection}/trash/{id}`,
//! `POST /api/{collection}/trash/{id}/restore`, `DELETE /api/{collection}/trash/{id}`
//! and `DELETE /api/{collection}/trash`.
//!
//! Everything here takes the `delete` right, judged as a delete judges it, and an own-only
//! right reaches only what the caller created (`Access::trash_readable`). A trashed
//! document they can't reach is a 404. Globals have no trash, and neither has `users` yet:
//! restoring an account must bring back what deleting it ended (M3b-2).

use std::collections::HashSet;
use std::ops::ControlFlow;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgConnection;
use tachyon_core::auth::Action;
use tachyon_core::query::{Cond, Filter, Op, Operand, Readable, Scalar, Target};
use tachyon_core::select::Select;
use tachyon_db::audit::{self, Actor, Entry};
use tachyon_db::collections::Collection;
use tachyon_db::documents::{self, Document, Prepared, copy_errors};
use tachyon_db::query::{self, ListQuery};
use tachyon_db::versions::record_version;
use tachyon_db::{DbError, DocCopy, End, in_tx, roll_back};
use uuid::Uuid;

use crate::access::Access;
use crate::documents::{collection, mode_for, parse_id, respond, shaped, unique_error};
use crate::params::{no_params, trash_one_params, trash_params};
use crate::populate::{
    Sent, Vouched, check_links, filtered_links, link_targets, prepare, to_value, unseen_fields,
    vouched_links,
};
use crate::{ApiError, AppState};

/// A page of the trashed documents of a collection the caller may delete, most recently
/// deleted first unless sorted (`deletedAt` too), each with `deletedAt`. Links stay IDs.
pub async fn list(
    State(state): State<AppState>,
    access: Access,
    path: Result<Path<String>, PathRejection>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    // Checked again later; here so a key's 403 comes before an unknown slug's 404.
    access.scope(Action::Delete, &slug)?;
    let c = collection(&state, &slug)?;
    // A collection they can't read at all is refused as a plain list refuses it (Ruling T8-3).
    access.permit(Action::Read, &c)?;
    let read = access.trash_readable(&c)?;
    let p = trash_params(raw.as_deref(), &c, &access)?;
    let page = p.page.unwrap_or(1);
    let offset = (page - 1)
        .checked_mul(p.limit)
        .ok_or_else(|| ApiError::BadRequest("page is too large".into()))?;
    let q = ListQuery {
        filter: p.filter.as_ref(),
        sort: p.sort.as_ref(),
        limit: p.limit,
        offset,
        after: None,
        count: p.count,
        read: &read,
    };
    let found = query::list_trash(&state.pool, c.id, &q, p.oldest_first).await?;
    let docs = rows(&state, &access, &c, &found.docs, p.select.as_ref()).await?;
    let mut body = json!({
        "docs": docs,
        "limit": p.limit,
        "page": page,
        "hasNextPage": found.has_more,
    });
    if let Some(total) = found.total {
        body["totalDocs"] = total.into();
    }
    Ok(Json(body))
}

/// One trashed document, as `list` shows its row, by the same checks and the same read: a
/// document they can't reach, or one that isn't in the trash, is a 404.
pub async fn get_one(
    State(state): State<AppState>,
    access: Access,
    path: Result<Path<(String, String)>, PathRejection>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    access.scope(Action::Delete, &slug)?;
    let c = collection(&state, &slug)?;
    access.permit(Action::Read, &c)?;
    let read = access.trash_readable(&c)?;
    let id = parse_id(&id)?;
    let p = trash_one_params(raw.as_deref(), &c, &access)?;
    let only = Filter::Cond(Cond {
        target: Target::Id,
        op: Op::Equals,
        value: Operand::One(Scalar::Text(id.to_string())),
    });
    let q = ListQuery {
        filter: Some(&only),
        sort: None,
        limit: 1,
        offset: 0,
        after: None,
        count: false,
        read: &read,
    };
    let found = query::list_trash(&state.pool, c.id, &q, false).await?;
    if found.docs.is_empty() {
        return Err(ApiError::NotFound);
    }
    let mut docs = rows(&state, &access, &c, &found.docs, p.select.as_ref()).await?;
    Ok(Json(docs.remove(0)))
}

/// Trashed documents as the trash shows them: stripped to what the caller may read, with
/// file URLs filled (so the trash can show what each file was; the route serves a trashed
/// one to nobody), then cut to `select`.
async fn rows(
    state: &AppState,
    access: &Access,
    c: &Arc<Collection>,
    docs: &[Document],
    select: Option<&Select>,
) -> Result<Vec<Value>, ApiError> {
    let mut docs = docs
        .iter()
        .map(|d| {
            let mut v = to_value(d)?;
            access.strip(c, &mut v);
            Ok((v, c.clone()))
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    crate::files::fill_urls(state, access, &mut docs).await?;
    Ok(docs.into_iter().map(|(v, _)| shaped(v, select)).collect())
}

/// Takes a document out of the trash once each copy still validates against the current
/// schema (422), links only to documents that are there and the caller may read (422 at
/// the link; a link in a field the caller can't see stays as it was), and clashes with no live document's unique value (422 at the field, Ruling
/// T5-1). With drafts, each error says which copy it's about, and both copies are checked
/// (Ruling T8-2). It's a write (Ruling T8-1): `updatedAt` moves, and a copy validation
/// changed is recorded as a version of its kind. Answers with the document as a write
/// answers.
pub async fn restore(
    State(state): State<AppState>,
    access: Access,
    path: Result<Path<(String, String)>, PathRejection>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    // Checked again later; here so a key's 403 comes before a malformed ID's 404.
    access.scope(Action::Delete, &slug)?;
    let id = parse_id(&id)?;
    let c = collection(&state, &slug)?;
    let read = access.trash_readable(&c)?;
    no_params(raw.as_deref())?;
    let targets = link_targets(None, &state, &c).await?;
    // Links are checked outside the transaction, as an update checks them, then held to
    // what was checked once the document is locked.
    let mut conn = state.pool.acquire().await.map_err(DbError::from)?;
    let stored = stored_in(&mut conn, &access, &c, &read, &targets, id, false).await?;
    drop(conn);
    let mut vouched = Vouched::new();
    let mut errors = Errors::default();
    // A link in a field the caller can't see comes back as it was, as an update keeps
    // what it can't see: judging it would tell them what the field holds.
    for (copy, p, _) in &stored {
        match check_links(None, &state, &access, &c, p, &unseen_fields(&access, &c, p)).await {
            Ok(v) => vouched.extend(v),
            Err(e) => errors.add(&c, *copy, e)?,
        }
    }
    errors.check()?;
    // A restore that renames a file's sizes is rolled back, their objects copied to the new
    // names with nothing locked, and tried again, until it commits with every name it
    // renames already copied.
    let mut copied = crate::media_jobs::Copied::default();
    // A round whose names are the last round's, its new renames only sizes a job filled
    // meanwhile, is progress: it's bounded on its own, by `SIZE_ROUNDS`.
    let (mut tries, mut size_rounds, mut last_names) = (0, 0, None);
    while tries < crate::media_jobs::RESTORE_TRIES && size_rounds < crate::media_jobs::SIZE_ROUNDS {
        let round = in_tx::<_, ApiError>(&state.pool, async |tx| {
            // A folder comes back where it was, which must still fit: those above may have
            // moved down meanwhile. The tree lock comes before any row's.
            let folder = c.is_folders();
            if folder {
                crate::folders::lock(tx).await?;
            }
            let locked = stored_in(tx, &access, &c, &read, &targets, id, true).await?;
            for (copy, p, _) in &locked {
                let unseen = unseen_fields(&access, &c, p);
                if let Err(e) = vouched_links(&access, &c, p, &unseen, &vouched) {
                    errors.add(&c, *copy, e)?;
                } else if let Err(e) = filtered_links(
                    tx,
                    &state,
                    &access,
                    &c,
                    &p.data,
                    Sent::All,
                    &unseen,
                    access.linked(),
                )
                .await
                {
                    errors.add(&c, *copy, e)?;
                }
            }
            errors.check()?;
            let by = access.user_id();
            let copies: Vec<_> = locked.iter().map(|(c, p, _)| (*c, p.clone())).collect();
            let (doc, renamed) = documents::restore_in(tx, &c, id, &copies, by)
                .await
                .map_err(|e| {
                    let e = match e {
                        // Only published copies are unique.
                        DbError::UniqueViolation(_) => match unique_error(&c, e.into()) {
                            ApiError::Validation(v) => {
                                ApiError::Validation(copy_errors(&c, DocCopy::Published, v))
                            }
                            e => e,
                        },
                        e => e.into(),
                    };
                    access.hide(&c, e, None)
                })?;
            if folder {
                crate::folders::check_place(tx, id).await?;
            }
            if !copied.covers(&renamed) {
                return Ok(End::Rollback(ControlFlow::Continue(renamed)));
            }
            if c.schema.versioned() {
                for (copy, p, changed) in &locked {
                    if *changed {
                        record_version(tx, id, &c, *copy, &p.data, by).await?;
                    }
                }
            }
            // The old names' objects go once the new names are seen.
            crate::media_jobs::forget_old_in(tx, &renamed).await?;
            // A failed commit leaves the copies to the cleanup queued before they were made.
            Ok(End::Commit(ControlFlow::Break(doc)))
        })
        .await?;
        let renamed = match round {
            ControlFlow::Break(doc) => {
                return respond(&state, &access, c, &doc, read.copy, 1).await;
            }
            ControlFlow::Continue(renamed) => renamed,
        };
        let names: Vec<(Uuid, String)> = renamed
            .iter()
            .map(|r| (r.file, r.filename.clone()))
            .collect();
        if last_names.as_ref() == Some(&names) {
            size_rounds += 1;
        } else {
            tries += 1;
        }
        last_names = Some(names);
        copied.copy(&state, &renamed).await?;
    }
    Err(ApiError::Conflict(
        "its files were renamed while it was being restored; try again".into(),
    ))
}

/// Each copy's 422 errors, gathered so a restore reports both copies at once.
#[derive(Default)]
struct Errors(Vec<tachyon_core::FieldError>);

impl Errors {
    /// Keeps `e`'s field errors about `copy` of a document of `c`; any other error stops.
    fn add(&mut self, c: &Collection, copy: DocCopy, e: ApiError) -> Result<(), ApiError> {
        match e {
            ApiError::Validation(v) => {
                self.0.extend(copy_errors(c, copy, v));
                Ok(())
            }
            e => Err(e),
        }
    }

    fn check(&mut self) -> Result<(), ApiError> {
        match self.0.is_empty() {
            true => Ok(()),
            false => Err(ApiError::Validation(std::mem::take(&mut self.0))),
        }
    }
}

type Targets = crate::populate::LinkTargets;

/// Trashed document `id` of `c`, each copy it has validated against the current schema
/// (the draft as a draft save, the published copy in full) and ready to write, with
/// whether validation changed it: a 404 when `read` doesn't reach it. With `lock`, inside
/// the caller's transaction, it's locked; otherwise it's only read.
async fn stored_in(
    conn: &mut PgConnection,
    access: &Access,
    c: &Collection,
    read: &Readable,
    targets: &Targets,
    id: Uuid,
    lock: bool,
) -> Result<Vec<(DocCopy, Prepared, bool)>, ApiError> {
    let reached = match lock {
        true => !query::lock_trash_in(conn, c.id, c.schema_version, read, Some(id))
            .await?
            .is_empty(),
        false => query::in_trash(conn, c.id, read, id).await?,
    };
    if !reached {
        return Err(ApiError::NotFound);
    }
    let (draft, published) = documents::trashed_in(conn, c.id, id).await?;
    let mut out = Vec::new();
    let mut errors = Errors::default();
    for (copy, data) in [(DocCopy::Draft, draft), (DocCopy::Published, published)] {
        let Some(data) = data else { continue };
        match access
            .validate(c, mode_for(copy), &json!({}), Some(&data))
            .map_err(ApiError::Validation)
            .and_then(|valid| prepare(targets, c, valid, Some(&data)))
        {
            Ok(p) => {
                let changed = p.data != data;
                out.push((copy, p, changed));
            }
            Err(e) => errors.add(c, copy, access.hide(c, e, Some(&data)))?,
        }
    }
    errors.check()?;
    Ok(out)
}

/// Deletes a trashed document for good, with its versions and jobs.
pub async fn purge(
    State(state): State<AppState>,
    access: Access,
    path: Result<Path<(String, String)>, PathRejection>,
    RawQuery(raw): RawQuery,
) -> Result<StatusCode, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    // Checked again later; here so a key's 403 comes before a malformed ID's 404.
    access.scope(Action::Delete, &slug)?;
    let id = parse_id(&id)?;
    let c = collection(&state, &slug)?;
    let read = access.trash_readable(&c)?;
    no_params(raw.as_deref())?;
    match purge_where(&state, &c, &read, Some(id)).await? {
        0 => Err(ApiError::NotFound),
        _ => Ok(StatusCode::NO_CONTENT),
    }
}

/// Empties the trash of what the caller may delete, and says how many went.
pub async fn empty(
    State(state): State<AppState>,
    access: Access,
    path: Result<Path<String>, PathRejection>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    // Checked again later; here so a key's 403 comes before an unknown slug's 404.
    access.scope(Action::Delete, &slug)?;
    let c = collection(&state, &slug)?;
    let read = access.trash_readable(&c)?;
    no_params(raw.as_deref())?;
    // shortcut: one transaction locks and purges the whole trash at once (ids bound as one
    // array); fine for thousands, batch it (and report progress) past ~50k trashed rows.
    let deleted = purge_where(&state, &c, &read, None).await?;
    Ok(Json(json!({ "deleted": deleted })))
}

/// Purges the trashed documents of `c` that `read` reaches (only `id` among them, when
/// given), locked in one transaction so none can be restored meanwhile.
async fn purge_where(
    state: &AppState,
    c: &Collection,
    read: &Readable,
    id: Option<Uuid>,
) -> Result<u64, ApiError> {
    in_tx(&state.pool, async |tx| {
        let ids = query::lock_trash_in(tx, c.id, c.schema_version, read, id).await?;
        let deleted = documents::purge_in(tx, c.id, &ids).await?;
        if let Some(id) = id {
            crate::documents::paused("purge", id).await;
        }
        Ok(End::Commit(deleted))
    })
    .await
}

/// How many trashed documents one transaction of the system sweep purges.
const AUTO_PURGE_BATCH: i64 = 100;

/// Purges, for good, every trashed document that went to the trash more than `days` days
/// ago, whoever deleted it, as the Trash's own purge does, in batches of
/// `AUTO_PURGE_BATCH`, each with one audit row. A document another links to is kept and
/// logged, and the rest go on. A collection that fails is logged and passed over until the
/// next sweep. Returns how many went. `users` has no trash.
pub(crate) async fn auto_purge(state: &AppState, days: i32) -> u64 {
    let mut total = 0;
    for c in state.schemas.all() {
        if c.schema.slug == tachyon_db::auth::USERS {
            continue;
        }
        match auto_purge_collection(state, &c, days).await {
            Ok(n) => total += n,
            Err(DbError::Sqlx(sqlx::Error::Database(db))) if db.is_foreign_key_violation() => {
                let constraint = db.constraint().unwrap_or_default();
                tracing::warn!(error = %db, constraint, collection = %c.schema.slug, "couldn't empty the trash of a collection: a row still refers to a document in it; the next sweep tries in an hour");
            }
            Err(error) => {
                tracing::error!(%error, collection = %c.schema.slug, "couldn't empty the trash of a collection; the next sweep tries in an hour");
            }
        }
    }
    total
}

async fn auto_purge_collection(
    state: &AppState,
    c: &Collection,
    days: i32,
) -> Result<u64, DbError> {
    // Passed over by every later batch, so they never hold up the rest.
    let mut kept = HashSet::new();
    let mut total = 0;
    loop {
        let batch = in_tx::<_, DbError>(&state.pool, async |tx: &mut PgConnection| {
            let skip: Vec<Uuid> = kept.iter().copied().collect();
            let ids =
                query::lock_old_trash_in(tx, c.id, c.schema_version, days, AUTO_PURGE_BATCH, &skip)
                    .await?;
            if ids.is_empty() {
                return Ok(End::Commit(None));
            }
            let count = purge_each_kept(tx, c, &ids, &mut kept).await?;
            if count > 0 {
                let entry = Entry {
                    actor: Actor::System,
                    action: "trash.auto_purged",
                    subject: Some(("collection", c.id)),
                    client: None,
                    detail: json!({ "count": count }),
                };
                audit::write(tx, &entry).await?;
            }
            Ok(End::Commit(Some(count)))
        })
        .await?;
        match batch {
            Some(n) => total += n,
            None => return Ok(total),
        }
    }
}

/// Purges trashed documents `ids` of `c`, locked by the caller: all at once, or, when
/// another document links to one, one at a time, adding each refused one to `kept`.
async fn purge_each_kept(
    tx: &mut PgConnection,
    c: &Collection,
    ids: &[Uuid],
    kept: &mut HashSet<Uuid>,
) -> Result<u64, DbError> {
    match purge_saved(tx, c.id, ids).await {
        Err(e) if referred_to(&e) => {}
        done => return done,
    }
    let mut count = 0;
    for &id in ids {
        match purge_saved(tx, c.id, &[id]).await {
            Ok(n) => count += n,
            Err(e) if referred_to(&e) => {
                tracing::warn!(error = %e, collection = %c.schema.slug, document = %id, "kept a document past the trash's limit: another document still links to it");
                kept.insert(id);
            }
            Err(e) => return Err(e),
        }
    }
    Ok(count)
}

/// `documents::purge_in` in a savepoint, so a refusal leaves the caller's transaction open.
async fn purge_saved(
    conn: &mut PgConnection,
    collection_id: Uuid,
    ids: &[Uuid],
) -> Result<u64, DbError> {
    #[expect(
        clippy::disallowed_methods,
        reason = "a savepoint in the caller's transaction, ended on every way out"
    )]
    let mut sp = sqlx::Connection::begin(&mut *conn).await?;
    match documents::purge_in(&mut sp, collection_id, ids).await {
        Ok(n) => {
            sp.commit().await?;
            Ok(n)
        }
        Err(e) => Err(roll_back(sp, e).await),
    }
}

/// Whether a purge was refused because another document still links to it. Any other
/// foreign key is a fault, which fails the batch.
fn referred_to(e: &DbError) -> bool {
    matches!(e, DbError::Sqlx(sqlx::Error::Database(db))
        if db.constraint() == Some("relations_to_doc_fkey"))
}

/// Holds the next purge of document `id` open after its delete, before it commits, as
/// `pause_next_update` holds an update.
#[doc(hidden)]
pub fn pause_next_purge(id: Uuid) -> std::sync::Arc<crate::documents::Pause> {
    crate::documents::pause_next("purge", id)
}
