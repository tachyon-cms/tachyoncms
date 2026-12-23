//! Writes to the folders collection: where a folder sits, and deleting one with its
//! contents moved (`?moveContentsTo`). Who may read a folder is `Access::folder_reads`.

use std::collections::HashMap;

use axum::body::{Body, HttpBody};
use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use sqlx::PgConnection;
use tachyon_core::access::Compiled;
use tachyon_core::auth::Action;
use tachyon_core::query::Filter;
use tachyon_core::{FieldError, FieldKind, merged};
use tachyon_db::DocCopy;
use tachyon_db::auth::USERS;
use tachyon_db::collections::Collection;
use tachyon_db::documents::{self, Actor};
use tachyon_db::folders::{self, Content};
use tachyon_db::{End, in_tx};
use uuid::Uuid;

use crate::access::{Access, both};
use crate::documents::{JSON_LIMIT, delete_error, mode_for};
use crate::error::SchemaChangedIn;
use crate::populate::{link_targets, prepare};
use crate::{ApiError, AppState};

/// Whether a write of `body` to `c` may move a folder, so must be checked under the lock.
pub(crate) fn moves(c: &Collection, body: &Value) -> bool {
    c.is_folders() && body.get("folder").is_some()
}

/// An empty `collections` is stored as none: both mean any collection with folders, and
/// the read filter can only tell a missing value apart.
pub(crate) fn normalise(c: &Collection, body: &mut Value) {
    if c.is_folders() && body.get("collections") == Some(&json!([])) {
        body["collections"] = Value::Null;
    }
}

/// Takes the lock every change of where folders sit takes, before the write.
pub(crate) async fn lock(tx: &mut PgConnection) -> Result<(), ApiError> {
    Ok(folders::lock_tree_in(tx).await?)
}

/// Refuses folder `id`, as just written in `tx`, inside itself or too deep.
pub(crate) async fn check_place(tx: &mut PgConnection, id: Uuid) -> Result<(), ApiError> {
    Ok(folders::check_place_in(tx, id).await?)
}

fn bad_move(message: &str) -> ApiError {
    ApiError::Validation(vec![FieldError {
        path: "moveContentsTo".into(),
        message: message.into(),
    }])
}

/// Judges a write of `copy` of document `id` of `c` that moved it from folder `before` to
/// `after` (the stored values, `None` for none): filed into a folder that lists others but
/// not `c`, it's refused. Unchanged, it isn't judged, so a folder whose list narrowed keeps
/// what's already in it editable.
pub(crate) async fn check_filed(
    tx: &mut PgConnection,
    c: &Collection,
    id: Uuid,
    copy: DocCopy,
    before: Option<&Value>,
    after: Option<&Value>,
) -> Result<(), ApiError> {
    let after = after.filter(|v| !v.is_null());
    if !c.schema.folders || c.is_folders() || after.is_none() || before == after {
        return Ok(());
    }
    Ok(folders::check_filed_in(tx, id, copy).await?)
}

/// Deletes folder `id` of `c` (under `guard`, judging `copy`), first moving what files into
/// it, documents and folders, in the trash or not, to `to` (`None`: the root). One
/// transaction, on one connection: any refusal or failure leaves everything as it was.
/// Each moved copy is an update, judged by its collection's rules and the `folder` field's,
/// and a live copy with drafts beside it by the right to publish too; versions aren't
/// touched.
// shortcut: one guard check and update per document, all under the tree lock; move a
// folder of many thousands on the jobs worker, in batches, when that's needed.
#[allow(clippy::too_many_arguments)] // the delete's, plus where to
pub(crate) async fn delete_moving(
    state: &AppState,
    access: &Access,
    c: &Collection,
    id: Uuid,
    to: Option<Uuid>,
    actor: Option<Actor>,
    guard: Option<&Filter>,
    copy: DocCopy,
) -> Result<(), ApiError> {
    // A folder the caller can't read is told apart from none no more than elsewhere.
    if let Some(t) = to
        && access.read_one(&state.pool, c, t).await.is_err()
    {
        return Err(bad_move("doesn't match any folder"));
    }
    // What each collection with a `folder` may link to, worked out before the lock.
    let mut targets = HashMap::new();
    for dc in state.schemas.all() {
        if dc.schema.folders || dc.is_folders() {
            targets.insert(dc.id, link_targets(state, &dc).await?);
        }
    }
    in_tx::<_, ApiError>(&state.pool, async |tx| {
        lock(tx).await?;
        if let Some(t) = to
            && folders::ancestors_in(tx, t).await?.contains(&id)
        {
            return Err(bad_move(
                "can't be the folder being deleted or one inside it",
            ));
        }
        for item in folders::contents_in(tx, id).await? {
            let (dc, links) = match (
                state.schemas.get_by_id(item.collection_id),
                targets.get(&item.collection_id),
            ) {
                (Some(dc), Some(links)) => (dc, links),
                _ => return Err(ApiError::Conflict(crate::error::TRY_AGAIN.into())),
            };
            move_one(tx, access, &dc, links, &item, to)
                .await
                .map_err(|e| match e {
                    // Hidden from them is still a document they may not change.
                    ApiError::NotFound => access.refuse(),
                    // Named by the document that can't move, at the parameter that moved it.
                    ApiError::Validation(errors) => ApiError::Validation(
                        errors
                            .into_iter()
                            .map(|f| FieldError {
                                path: "moveContentsTo".into(),
                                message: format!(
                                    "{} {} can't be moved: {}{}",
                                    dc.schema.slug,
                                    item.id,
                                    match f.path.is_empty() {
                                        true => String::new(),
                                        false => format!("{} ", f.path),
                                    },
                                    f.message
                                ),
                            })
                            .collect(),
                    ),
                    e => e,
                })?;
        }
        documents::delete_in(tx, c.id, id, actor, guard, copy)
            .await
            .map_err(|e| delete_error(access, e))?;
        Ok(End::Commit(()))
    })
    .await
}

/// Rewrites `item`'s copy, of a document of `dc`, to sit in `to`, as an update by the
/// caller, on `tx` alone.
async fn move_one(
    tx: &mut PgConnection,
    access: &Access,
    dc: &Collection,
    targets: &crate::populate::LinkTargets,
    item: &Content,
    to: Option<Uuid>,
) -> Result<(), ApiError> {
    // Accounts change through their own routes, which only those who manage users pass.
    let (actor, mut guard) = if dc.schema.slug == USERS {
        if !access.manages_users() {
            return Err(access.refuse());
        }
        (None, None)
    } else {
        // Judged on the locked row: the read and update rules, and the creator where
        // either right is the caller's own documents only.
        let (read, write) = access.guard_rules(Action::Update, dc)?;
        let mut own = read.owner.is_some();
        let mut guard = both(read.filter, write);
        // Everything in the trash takes `delete` too (plan call 9).
        if item.trashed {
            let trash = access.trash_rules(dc)?;
            own |= trash.owner.is_some();
            guard = both(guard, trash.filter);
        }
        let actor = access.actor(Action::Update, dc).map(|a| Actor {
            own_only: a.own_only || own,
            ..a
        });
        (actor, guard)
    };
    // A live copy with a draft beside it changes only by publishing.
    if item.copy == DocCopy::Published && dc.schema.drafts() {
        match access.allows(Action::Publish, dc) {
            Compiled::Deny => return Err(access.refuse()),
            Compiled::Allow => {}
            Compiled::Filter(f) => guard = both(guard, Some(f)),
        }
    }
    // Each copy holding the link is its own item, and `update_any_in` judges the guard on
    // that copy as it's stored: the live rewrite by the live copy, the draft's by the draft.
    // Both run in the move's transaction, so either refusing moves nothing.
    let patch = json!({ "folder": to });
    let doc = documents::update_any_in(
        tx,
        dc.id,
        dc.schema_version,
        item.id,
        item.copy,
        item.trashed,
        actor,
        guard.as_ref(),
        |current| {
            access.writes(dc, &patch, Action::Update, Some(current))?;
            access
                .validate(dc, mode_for(item.copy), &patch, Some(current))
                .map_err(ApiError::Validation)
                .and_then(|data| prepare(targets, dc, data, Some(current)))
                .map_err(|e| {
                    let doc = merged(dc.schema.data(), &patch, Some(current));
                    access.hide(dc, e, Some(&doc))
                })
        },
    )
    .await?;
    // A folder takes what's inside it along, which must still fit; a move is a filing.
    if dc.is_folders() {
        check_place(tx, item.id).await?;
    }
    check_filed(tx, dc, item.id, item.copy, None, doc.data.0.get("folder")).await
}

/// How many times a write to the folders runs again when their schema moved under it.
const RETRIES: usize = 3;

/// Runs a write under `/api/folders` again, with this server's schemas reloaded first, when
/// it failed only because the folders' schema changed: another server adding or deleting a
/// collection rewrites their `collections` options, which the writer never sees and can't
/// act on. The write is judged again in full against the reloaded schema, so fields the
/// owner added to the folders still apply. Any other collection's change stays a 409, as
/// does a body of unknown size or over the JSON limit, which isn't held to send twice.
/// A write naming a collection the cached options lack reloads first, once, likewise.
pub(crate) async fn retry_stale(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let ours = req
        .uri()
        .path()
        .strip_prefix("/api/folders")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    let small = req
        .body()
        .size_hint()
        .exact()
        .is_some_and(|n| n <= JSON_LIMIT as u64);
    if !ours || !small || req.method().is_safe() {
        return next.run(req).await;
    }
    let (parts, body) = req.into_parts();
    let body = match axum::body::to_bytes(body, JSON_LIMIT).await {
        Ok(body) => body,
        Err(_) => {
            return ApiError::BadRequest("couldn't read the request body".into()).into_response();
        }
    };
    // A collection added elsewhere, named before this server's reload: caught up first, so
    // only a slug that's truly unknown is refused. Only when the stored folders are newer,
    // so an unknown slug on a current server costs one read, not a reload.
    if let Some(c) = names_unknown(&state, &body) {
        let behind = match tachyon_db::collections::version(&state.pool, c.id).await {
            Ok(v) => v.is_some_and(|v| v > c.schema_version),
            Err(e) => return ApiError::from(e).into_response(),
        };
        if behind && let Err(e) = state.schemas.reload(&state.pool).await {
            return ApiError::from(e).into_response();
        }
    }
    let again = || Request::from_parts(parts.clone(), Body::from(body.clone()));
    for _ in 0..RETRIES {
        let res = next.clone().run(again()).await;
        let stale = res
            .extensions()
            .get::<SchemaChangedIn>()
            .is_some_and(|c| state.schemas.get_by_id(c.0).is_some_and(|c| c.is_folders()));
        if !stale {
            return res;
        }
        if let Err(e) = state.schemas.reload(&state.pool).await {
            return ApiError::from(e).into_response();
        }
    }
    next.run(again()).await
}

/// The cached folders collection, when `body`, a write to the folders, names a collection
/// its `collections` options don't list.
fn names_unknown(state: &AppState, body: &[u8]) -> Option<std::sync::Arc<Collection>> {
    let body = serde_json::from_slice::<Value>(body).ok()?;
    let named = body.get("collections")?.as_array()?;
    let c = state
        .schemas
        .get(folders::FOLDERS)
        .filter(|c| c.is_folders())?;
    let options = c.schema.fields.iter().find_map(|f| match &f.kind {
        FieldKind::Select { options, .. } if f.name == "collections" => Some(options),
        _ => None,
    })?;
    named
        .iter()
        .filter_map(Value::as_str)
        .any(|slug| !options.iter().any(|o| o.value() == slug))
        .then_some(c)
}
