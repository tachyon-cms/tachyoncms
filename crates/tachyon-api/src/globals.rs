//! `/api/globals/{slug}`: singletons such as site settings. A global's single document uses
//! the collection's own ID, so there can only ever be one.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, RawQuery, State};
use axum::http::HeaderMap;
use serde_json::{Map, Value};
use tachyon_core::auth::Action;
use tachyon_core::validate::adopt_ids;
use tachyon_core::{CollectionKind, defaults, merged};
use tachyon_db::DocCopy;
use tachyon_db::collections::Collection;
use tachyon_db::documents::{self, Document};
use tachyon_db::query::get_many_readable;
use tachyon_db::{DbError, End, in_tx};

use crate::access::Access;
use crate::documents::{json_body, mode_for, read_back, record, shaped, stale_in, unique_error};
use crate::locks::{named, refuse_if_held};
use crate::params::{Format, global_update_params, if_updated_at, lock_check, read_params};
use crate::populate::{
    Budget, Held, Sent, Shapes, check_links, fill_virtuals, filtered_links, from_markdown,
    link_ids, link_targets, or_smaller, populate, prepare_kept, to_value, vouched_links,
};
use crate::versions::Doc;
use crate::{ApiError, AppState};

pub(crate) fn global(
    state: &AppState,
    path: Result<Path<String>, PathRejection>,
) -> Result<Arc<Collection>, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    state
        .schemas
        .get(&slug)
        .filter(|c| c.schema.kind == CollectionKind::Global)
        .ok_or(ApiError::NotFound)
}

pub(crate) async fn respond(
    state: &AppState,
    access: &Access,
    c: Arc<Collection>,
    doc: &Document,
    copy: DocCopy,
    depth: u8,
) -> Result<Json<Value>, ApiError> {
    // Only its ID when the caller can't read what they just wrote.
    if !access.can_read(&state.pool, &c, doc.id, copy).await? {
        return Ok(Json(serde_json::json!({ "id": doc.id })));
    }
    let mut value = to_value(doc)?;
    access.strip(&c, &mut value);
    // Saved already: an answer over the budget comes back as a `depth=0` read shows it,
    // links as IDs, or failing that (its virtual fields alone are over) as stored.
    let answer = |depth| {
        let mut items = vec![(value.clone(), c.clone())];
        async move {
            let budget = Budget::new();
            fill_virtuals(state, access, &mut items, None, &budget).await?;
            let shapes = Shapes::new();
            let docs = populate(state, access, items, depth, &shapes, Format::Json, &budget);
            Ok(docs.await?.remove(0))
        }
    };
    Ok(Json(
        or_smaller(answer, depth, async { Ok(value.clone()) }).await?,
    ))
}

/// A global's read rule judges its stored document, in the copy read. One that hasn't been
/// saved yet (or, with drafts, published) shows its defaults, unless the rule is a filter:
/// there's nothing yet for it to match.
pub(crate) async fn read(
    state: &AppState,
    access: &Access,
    c: &Collection,
) -> Result<Value, ApiError> {
    let read = access.readable_of(c).ok_or_else(|| access.refuse())?;
    Ok(match (&read.filter, read.owner) {
        (None, None) => match documents::get(&state.pool, c.id, c.id, read.copy).await {
            Ok(doc) => to_value(&doc)?,
            Err(DbError::NotFound) => Value::Object(defaults(c.schema.data())),
            Err(e) => return Err(e.into()),
        },
        _ => {
            let one = HashMap::from([(c.id, read)]);
            let (_, doc) = get_many_readable(&state.pool, &[c.id], &one)
                .await?
                .pop()
                .ok_or(ApiError::NotFound)?;
            to_value(&doc)?
        }
    })
}

/// `GET /api/globals/{slug}`, read as `read` says.
pub async fn get(
    State(state): State<AppState>,
    access: Access,
    path: Result<Path<String>, PathRejection>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let c = global(&state, path)?;
    access.permit(Action::Read, &c)?;
    let p = read_params(raw.as_deref(), &c, &access)?;
    if access.is_share() {
        access.still_shares(&state.pool, &c, c.id).await?;
    }
    let mut value = read(&state, &access, &c).await?;
    access.strip(&c, &mut value);
    let mut items = vec![(value, c)];
    let budget = Budget::new();
    fill_virtuals(&state, &access, &mut items, p.select.as_ref(), &budget).await?;
    let (value, c) = items.remove(0);
    let value = shaped(value, p.select.as_ref());
    Ok(Json(
        populate(
            &state,
            &access,
            vec![(value, c)],
            p.depth,
            &p.populate,
            p.format,
            &budget,
        )
        .await?
        .remove(0),
    ))
}

/// Changing a global needs its update rule (or the role default) and its read rule. When
/// either is a filter, the stored document must match it, checked under the row lock, and a
/// global that hasn't been saved yet can't be created this way.
pub async fn update(
    State(state): State<AppState>,
    access: Access,
    path: Result<Path<String>, PathRejection>,
    RawQuery(raw): RawQuery,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let c = global(&state, path)?;
    access.scope(Action::UpdateGlobal, &c.schema.slug)?;
    let guard = access.global_guard(&c)?;
    let (autosave, skip) = global_update_params(raw.as_deref(), &c)?;
    let seen = if_updated_at(&headers)?;
    let check = lock_check(&headers)?;
    let d = Doc {
        c: c.clone(),
        id: c.id,
    };
    let copy = access.write_copy(&c)?;
    let who = access.actor(Action::UpdateGlobal, &c);
    let by = who.map(|a| a.id);
    let mut patch = json_body(body)?;
    let stored = match documents::get(&state.pool, c.id, c.id, copy).await {
        Ok(doc) => Some(doc.data.0),
        Err(DbError::NotFound) => None,
        Err(e) => return Err(e.into()),
    };
    // A global's ID is its collection's, saved or not, and its `createdAt` isn't compared:
    // a hidden global and one never saved answer the same.
    read_back(&c, &mut patch, c.id, None, &access.caller())?;
    let unseen = from_markdown(None, &state, &access, &c, &mut patch, stored.as_ref()).await?;
    // A field the caller can't read is always written: a no-op would tell them whether what
    // they sent is what's stored.
    let skip = skip && access.reads_all(&c, &patch);
    let targets = link_targets(None, &state, &c).await?;
    // Which fields the patch writes depends on the block rows it replaces, so it's checked
    // against what's stored (nothing, before the first save) each time it's applied.
    let nothing = Map::new();
    let apply = |current: Option<&Map<String, Value>>| {
        let seen = unseen.seen(&c, current.unwrap_or(&nothing));
        access.writes(&c, &patch, Action::UpdateGlobal, Some(&seen))?;
        // Block rows and nodes sent without ids take the stored ones, so a list sent back
        // as it was compares as unchanged. Copied only then.
        let mut input = Cow::Borrowed(&patch);
        if skip
            && let Some(current) = current
            && let Value::Object(sent) = input.to_mut()
        {
            adopt_ids(c.schema.data(), sent, current);
        }
        access
            .validate(&c, mode_for(copy), &input, current)
            .map_err(ApiError::Validation)
            .and_then(|data| prepare_kept(&targets, &c, data, &unseen, current))
            .map_err(|e| access.hide(&c, e, Some(&merged(c.schema.data(), &input, current))))
    };
    let before = |current: Option<&Map<String, Value>>| {
        current.map_or_else(Held::new, |data| link_ids(&c, data))
    };
    // Links the patch adds are checked against the stored document (or none), then again
    // against the one the write locks.
    let (dry, own) = apply(stored.as_ref())?;
    let own = own.as_ref().unwrap_or(&dry);
    let vouched = check_links(None, &state, &access, &c, own, &before(stored.as_ref())).await?;
    // How an update round ended: what's left after its transaction decides the answer.
    enum Round {
        Saved(Document),
        Unchanged,
        Missing,
    }
    // Two first saves can race; the loser's insert hits the primary key and retries as an update.
    for _ in 0..2 {
        let round = in_tx(&state.pool, async |tx| {
            // The locked copy, when the write would change nothing.
            let mut unchanged = None;
            // The links the locked copy holds, for `filtered_links` to keep.
            let mut held = Held::new();
            let stale = match stale_in(tx, &c, c.id, copy, seen).await {
                // Never saved: no time the client saw can match, and the guard judges as below.
                Err(ApiError::NotFound) if guard.is_none() => return Err(ApiError::Stale),
                Err(ApiError::NotFound) => false,
                stale => stale?,
            };
            let updated = documents::update_in(
                tx,
                c.id,
                c.schema_version,
                c.id,
                copy,
                who,
                guard.as_ref(),
                |current| {
                    // Told only once the write's own checks pass, as for a collection.
                    if stale {
                        return Err(ApiError::Stale);
                    }
                    let (next, own) = apply(Some(current))?;
                    let own = own.as_ref().unwrap_or(&next);
                    held = before(Some(current));
                    vouched_links(&access, &c, own, &held, &vouched)?;
                    // Judged under the lock, on what would be stored. A global never saved
                    // isn't here: its first save always writes.
                    if skip && next.data == *current {
                        unchanged = Some(next.data);
                        return Err(ApiError::Unchanged);
                    }
                    Ok(next)
                },
            )
            .await;
            match updated {
                Ok(doc) => {
                    // After the row lock `update_in` took, and only once its checks pass [B9].
                    refuse_if_held(tx, check.as_ref(), &d).await?;
                    let sent = Sent::Keys(&patch);
                    let read = access.linked();
                    filtered_links(tx, &state, &access, &c, &doc.data.0, sent, &held, read).await?;
                    record(tx, &c, &doc, copy, by, autosave).await?;
                    Ok(End::Commit(Round::Saved(doc)))
                }
                // Nothing was written: answer with a fresh read of the stored copy, once the
                // links a write would check pass, so the body is valid or not either way.
                Err(ApiError::Unchanged) => {
                    // A write that would change nothing is refused too.
                    refuse_if_held(tx, check.as_ref(), &d).await?;
                    if let Some(current) = &unchanged {
                        let sent = Sent::Keys(&patch);
                        let read = access.linked();
                        filtered_links(tx, &state, &access, &c, current, sent, &held, read).await?;
                    }
                    Ok(End::Rollback(Round::Unchanged))
                }
                Err(ApiError::NotFound) if guard.is_some() => Err(DbError::Forbidden.into()),
                Err(ApiError::NotFound) => Ok(End::Rollback(Round::Missing)),
                Err(e) => Err(access.hide(&c, unique_error(&c, e), None)),
            }
        })
        .await;
        let round = named(&state, &access, &d, round).await?;
        match round {
            Round::Saved(doc) => return respond(&state, &access, c.clone(), &doc, copy, 1).await,
            Round::Unchanged => {
                let doc = documents::get(&state.pool, c.id, c.id, copy).await?;
                return respond(&state, &access, c.clone(), &doc, copy, 1).await;
            }
            Round::Missing => {}
        }
        let (next, own) = apply(None)?;
        let own = own.as_ref().unwrap_or(&next);
        vouched_links(&access, &c, own, &Held::new(), &vouched)?;
        let inserted = in_tx(&state.pool, async |tx| {
            match documents::insert_in(tx, c.id, c.schema_version, Some(c.id), copy, &next, by)
                .await
            {
                Ok(doc) => {
                    // A first save holds its new row until commit: a racing one waits on it.
                    refuse_if_held(tx, check.as_ref(), &d).await?;
                    let sent = Sent::Keys(&patch);
                    let read = access.linked();
                    filtered_links(
                        tx,
                        &state,
                        &access,
                        &c,
                        &doc.data.0,
                        sent,
                        &Held::new(),
                        read,
                    )
                    .await?;
                    record(tx, &c, &doc, copy, by, autosave).await?;
                    Ok(End::Commit(Some(doc)))
                }
                Err(DbError::UniqueViolation(ref name)) if name == "documents_pkey" => {
                    Ok(End::Rollback(None))
                }
                Err(e) => Err(access.hide(&c, unique_error(&c, e.into()), None)),
            }
        })
        .await;
        let inserted = named(&state, &access, &d, inserted).await?;
        if let Some(doc) = inserted {
            return respond(&state, &access, c.clone(), &doc, copy, 1).await;
        }
    }
    Err(ApiError::Internal(
        "global kept changing during save".into(),
    ))
}
