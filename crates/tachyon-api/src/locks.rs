//! Who is editing a document: `POST`, `GET` and `DELETE` on `/api/{collection}/{id}/lock`
//! and `/api/globals/{slug}/lock`, and `GET /api/{collection}/locks` for a whole
//! list. A lock belongs to one take and its token, which the
//! taker keeps and sends back to renew or release it; only the token's hash is stored.
//!
//! Every route needs the right to change the document, so a caller who may only read it
//! never learns who is editing. They touch only `doc_locks`, never the document's row: a take
//! and a release give up with a 503 after `busy_wait`'s 2 s on a lock row, and `GET` is a
//! plain read that never waits.
//!
//! So a take checks the document outside its transaction, and one that races the document's
//! trash, purge or collection delete can leave a row behind. No sweeper removes it, and none
//! is needed: it lapses within one duration, names a document ID that is never used again,
//! and a global made again under the same slug is at worst locked until it lapses.

use std::collections::HashMap;

use axum::Json;
use axum::body::Bytes;
use axum::extract::Path;
use axum::extract::State;
use axum::http::header::CACHE_CONTROL;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::PgConnection;
use subtle::ConstantTimeEq;
use tachyon_core::auth::Action;
use tachyon_db::locks::{self, LockKey, LockRow};
use tachyon_db::query::{Readable, get_many_readable};
use tachyon_db::{DbError, End, documents, in_tx};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::access::Access;
use crate::auth::{new_lock_token, token_hash};
use crate::documents::{collection, may_change};
use crate::names::{Named, names};
use crate::params::LockCheck;
use crate::versions::{Doc, DocPath, GlobalPath, in_collection, of_global};
use crate::{ApiError, AppState};

/// The header a take's token comes back in, on `GET`, `DELETE` and writes.
const TOKEN_HEADER: &str = "tachyon-lock-token";

/// What `d`'s lock row is keyed by.
pub(crate) fn lock_key(d: &Doc) -> LockKey<'_> {
    match d.global() {
        true => LockKey::Global(&d.c.schema.slug),
        false => LockKey::Doc {
            collection: &d.c.schema.slug,
            id: d.id,
        },
    }
}

/// The hash of the request's `Tachyon-Lock-Token`, if it sent one.
pub(crate) fn lock_token(headers: &HeaderMap) -> Option<[u8; 32]> {
    let token = headers.get(TOKEN_HEADER)?.to_str().ok()?;
    Some(token_hash(token))
}

/// Whether `sent` is the hash `stored` holds, compared in constant time as API keys are.
fn same(sent: Option<&[u8; 32]>, stored: Option<&[u8]>) -> bool {
    match (sent, stored) {
        (Some(sent), Some(stored)) => bool::from(sent.as_slice().ct_eq(stored)),
        _ => false,
    }
}

/// Who holds `row` against `check`: its user when it is live and not the sent token's take
/// (P27). One rule for every write that checks, a batch's too.
pub(crate) fn held_by(row: Option<&LockRow>, check: &LockCheck) -> Option<Uuid> {
    row.filter(|r| r.live && !same(check.token.as_ref(), Some(&r.token_hash)))
        .map(|r| r.user_id)
}

/// Who holds `d`'s lock against `check`, read `FOR SHARE` in the write's transaction, which
/// has locked the document's row first [B9]. None without a check or with locking off, so
/// a row left from before locking went off counts for nothing.
pub(crate) async fn holder(
    tx: &mut PgConnection,
    check: Option<&LockCheck>,
    d: &Doc,
) -> Result<Option<Uuid>, ApiError> {
    let Some(check) = check else {
        return Ok(None);
    };
    if d.c.schema.lock_seconds().is_none() {
        return Ok(None);
    }
    let row = locks::row_for_share(tx, &lock_key(d)).await?;
    Ok(held_by(row.as_ref(), check))
}

/// Refuses a write with `check` while someone else holds `d`'s lock, with `Held`. Called in
/// the write's transaction after its documents row lock, so the refusal rolls it back; the
/// handler names the holder with `named` once the transaction is over.
pub(crate) async fn refuse_if_held(
    tx: &mut PgConnection,
    check: Option<&LockCheck>,
    d: &Doc,
) -> Result<(), ApiError> {
    match holder(tx, check, d).await? {
        Some(user) => Err(ApiError::Held(user)),
        None => Ok(()),
    }
}

/// `r`, with a `Held` refusal turned into its 423. The holder is named only to a caller who
/// may change `d` as the lock routes judge it [B1]; anyone else hears "Someone else". Run
/// after the write's transaction, so no row lock waits on these reads.
pub(crate) async fn named<T>(
    state: &AppState,
    access: &Access,
    d: &Doc,
    r: Result<T, ApiError>,
) -> Result<T, ApiError> {
    let Err(ApiError::Held(user)) = r else {
        return r;
    };
    let by = match locking(state, access, d).await {
        Ok(_) => who(state, access, user).await?,
        Err(_) => Value::Null,
    };
    Err(ApiError::locked(by))
}

/// A batch's `HeldIn` as its 423: one entry per held document, in list order, each naming
/// its holder only to a caller who may change that document [B1], with one names read for
/// them all; the top-level `lockedBy` is the first entry's. Run after the transaction.
pub(crate) async fn named_entries(
    state: &AppState,
    access: &Access,
    held: &[(usize, &Doc, Uuid)],
) -> Result<ApiError, ApiError> {
    let mut may = Vec::with_capacity(held.len());
    for (_, d, _) in held {
        may.push(locking(state, access, d).await.is_ok());
    }
    let users: Vec<Uuid> = held
        .iter()
        .zip(&may)
        .filter(|(_, may)| **may)
        .map(|((_, _, user), _)| *user)
        .collect();
    let found = names(state, access, &users).await?;
    let entries: Vec<Value> = held
        .iter()
        .zip(&may)
        .map(|((i, d, user), may)| {
            let by = match may {
                true => by(*user, &found),
                false => Value::Null,
            };
            json!({"index": i, "collection": d.c.schema.slug, "id": d.id, "lockedBy": by})
        })
        .collect();
    let first = entries
        .first()
        .map_or(Value::Null, |e| e["lockedBy"].clone());
    let mut e = ApiError::locked(first);
    if let ApiError::Lock { extra, .. } = &mut e {
        extra.insert("entries".into(), entries.into());
    }
    Ok(e)
}

/// The caller's ID and how long `d`'s lock lasts, once they may change `d`: an update right
/// on it (and, with a filter or own-only right, on this document as it stands), a user
/// behind them, and locking on. A document that isn't there, or is in the trash, is a 404.
async fn locking(state: &AppState, access: &Access, d: &Doc) -> Result<(Uuid, u32), ApiError> {
    if d.global() {
        access.scope(Action::UpdateGlobal, &d.c.schema.slug)?;
        // A filtered rule must match the stored global, as an update's guard judges it; a
        // global never saved matches none, and is refused as its update refuses it.
        if let Some(filter) = access.global_guard(&d.c)? {
            let copy = access.write_copy(&d.c)?;
            let may = Readable {
                filter: Some(filter),
                copy,
                owner: None,
                otherwise: None,
            };
            let one = HashMap::from([(d.c.id, may)]);
            if get_many_readable(&state.pool, &[d.id], &one)
                .await?
                .is_empty()
            {
                return Err(DbError::Forbidden.into());
            }
        }
    } else {
        // `write_guard`, then the update rule and ownership on the stored document, as an
        // update judges them before it reads a body. Plain reads: never a row lock.
        let (copy, _, _) = may_change(None, state, access, Action::Update, &d.c, d.id).await?;
        documents::get(&state.pool, d.c.id, d.id, copy).await?;
    }
    let user = access.user_id().ok_or_else(|| access.refuse())?;
    let seconds =
        d.c.schema
            .lock_seconds()
            .ok_or_else(|| ApiError::NotFound.coded("locking_off"))?;
    Ok((user, seconds))
}

/// A lock route's database error: a lock row held past `busy_wait`'s limit is worth asking
/// again in a second.
fn busy(e: DbError) -> ApiError {
    match locks::is_lock_timeout(&e) {
        true => busy_now(),
        false => e.into(),
    }
}

/// 503 `busy`, worth asking again in a second.
fn busy_now() -> ApiError {
    ApiError::Busy {
        detail: "Someone else is changing this lock; try again.".into(),
        retry_after: 1,
    }
    .coded("busy")
}

fn rfc3339(at: OffsetDateTime) -> Value {
    // An `OffsetDateTime` from Postgres always formats.
    at.format(&Rfc3339).map_or(Value::Null, Value::String)
}

/// `{id, name}` for `user`, by name only [B1]: a deleted user's name still shows.
async fn who(state: &AppState, access: &Access, user: Uuid) -> Result<Value, ApiError> {
    Ok(by(user, &names(state, access, &[user]).await?))
}

/// `{id, name}` for `user`, named from `found`, a `names` read.
fn by(user: Uuid, found: &HashMap<Uuid, Named>) -> Value {
    json!({"id": user, "name": found.get(&user).and_then(|n| n.name.clone())})
}

/// What a take may send. No body at all is `{}`.
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Take {
    lock_token: Option<String>,
    #[serde(default)]
    take_over: bool,
}

impl Take {
    fn read(body: &[u8]) -> Result<Self, ApiError> {
        if body.trim_ascii().is_empty() {
            return Ok(Self::default());
        }
        serde_json::from_slice(body).map_err(|e| ApiError::BadRequest(format!("body: {e}")))
    }
}

/// How a take came out.
enum Took {
    /// Taken or renewed: the take's token and when it lapses.
    Held(String, OffsetDateTime),
    /// Someone's live take, not this one.
    Locked(LockRow),
    /// The sent token's take was taken over by this row's.
    Taken(LockRow),
    /// Lost to another take twice running.
    Raced,
}

/// Takes, renews or takes over `d`'s lock, deciding on its row held `FOR UPDATE`.
async fn take_lock(
    state: &AppState,
    access: &Access,
    d: Doc,
    body: Bytes,
) -> Result<Response, ApiError> {
    let (user, seconds) = locking(state, access, &d).await?;
    let body = Take::read(&body)?;
    let key = lock_key(&d);
    let sent = body.lock_token.as_deref().map(token_hash);
    let took = in_tx::<_, DbError>(&state.pool, async |tx| {
        locks::busy_wait(tx).await?;
        // A put loses only to a row that came or changed after the read (a racing first
        // take [P19], or a row released and taken again): read it again and decide again,
        // so a takeover takes over the winner. Twice lost is a busy row, not a missing one.
        let mut took = Took::Raced;
        for _ in 0..2 {
            let row = locks::row_for_update(tx, &key).await?;
            let from = match row.filter(|r| r.live) {
                None => None,
                Some(r) if same(sent.as_ref(), Some(&r.token_hash)) => {
                    let until = locks::renew(tx, &key, seconds).await?;
                    // `sent` is only `Some` with a token.
                    took = Took::Held(body.lock_token.clone().unwrap_or_default(), until);
                    break;
                }
                Some(r) if body.take_over => Some(r.token_hash),
                // Only a sent token learns it was taken over [P20].
                Some(r) if same(sent.as_ref(), r.taken_from_token_hash.as_deref()) => {
                    took = Took::Taken(r);
                    break;
                }
                Some(r) => {
                    took = Took::Locked(r);
                    break;
                }
            };
            let token = new_lock_token();
            let hash = token_hash(&token);
            if let Some(until) = locks::put(tx, &key, user, &hash, seconds, from.as_deref()).await?
            {
                took = Took::Held(token, until);
                break;
            }
        }
        Ok(End::Commit(took))
    })
    .await
    .map_err(busy)?;
    match took {
        // The token is a secret: never kept by a cache, as an API key's answer isn't.
        Took::Held(token, until) => Ok((
            [(CACHE_CONTROL, "no-store")],
            Json(json!({"lockToken": token, "until": rfc3339(until)})),
        )
            .into_response()),
        Took::Raced => Err(busy_now()),
        Took::Locked(r) => {
            let by = who(state, access, r.user_id).await?;
            let name = by["name"].as_str().unwrap_or("Someone");
            let mut extra = Map::new();
            extra.insert("since".into(), rfc3339(r.taken_at));
            extra.insert("lastActive".into(), rfc3339(r.renewed_at));
            let detail = format!("{name} is editing this.");
            extra.insert("lockedBy".into(), by);
            Err(ApiError::Lock {
                status: StatusCode::CONFLICT,
                code: "locked",
                detail,
                extra,
            })
        }
        Took::Taken(r) => {
            let by = who(state, access, r.user_id).await?;
            let name = by["name"].as_str().unwrap_or("Someone");
            let detail = format!("{name} took over editing this.");
            let mut extra = Map::new();
            extra.insert("takenBy".into(), by);
            Err(ApiError::Lock {
                status: StatusCode::CONFLICT,
                code: "lock_taken",
                detail,
                extra,
            })
        }
    }
}

/// Who holds `d`'s live lock, until when, and whether it is the sent token's take.
async fn get_lock(
    state: &AppState,
    access: &Access,
    d: Doc,
    headers: &HeaderMap,
) -> Result<Json<Value>, ApiError> {
    locking(state, access, &d).await?;
    let key = lock_key(&d);
    // A plain read: it decides nothing, so it neither waits on a take nor makes one wait.
    let row = locks::row(&state.pool, &key).await?;
    Ok(Json(match row.filter(|r| r.live) {
        None => json!({"lockedBy": null, "until": null, "yours": false}),
        Some(r) => json!({
            "lockedBy": who(state, access, r.user_id).await?,
            "until": rfc3339(r.expires_at),
            "yours": same(lock_token(headers).as_ref(), Some(&r.token_hash)),
        }),
    }))
}

/// Frees `d`'s lock if it is still the sent token's take [B2]; otherwise changes nothing.
async fn release_lock(
    state: &AppState,
    access: &Access,
    d: Doc,
    headers: &HeaderMap,
) -> Result<StatusCode, ApiError> {
    locking(state, access, &d).await?;
    if let Some(sent) = lock_token(headers) {
        let key = lock_key(&d);
        in_tx::<_, DbError>(&state.pool, async |tx| {
            locks::busy_wait(tx).await?;
            locks::release(tx, &key, &sent).await?;
            Ok(End::Commit(()))
        })
        .await
        .map_err(busy)?;
    }
    Ok(StatusCode::NO_CONTENT)
}

fn doc(state: &AppState, access: &Access, path: DocPath) -> Result<Doc, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    in_collection(state, access, Action::Update, &slug, &id)
}

fn global(state: &AppState, path: GlobalPath) -> Result<Doc, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    of_global(state, slug)
}

pub async fn take(
    State(state): State<AppState>,
    access: Access,
    path: DocPath,
    body: Bytes,
) -> Result<Response, ApiError> {
    let d = doc(&state, &access, path)?;
    take_lock(&state, &access, d, body).await
}

pub async fn get(
    State(state): State<AppState>,
    access: Access,
    path: DocPath,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let d = doc(&state, &access, path)?;
    get_lock(&state, &access, d, &headers).await
}

pub async fn release(
    State(state): State<AppState>,
    access: Access,
    path: DocPath,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let d = doc(&state, &access, path)?;
    release_lock(&state, &access, d, &headers).await
}

pub async fn take_global(
    State(state): State<AppState>,
    access: Access,
    path: GlobalPath,
    body: Bytes,
) -> Result<Response, ApiError> {
    let d = global(&state, path)?;
    take_lock(&state, &access, d, body).await
}

pub async fn get_global(
    State(state): State<AppState>,
    access: Access,
    path: GlobalPath,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let d = global(&state, path)?;
    get_lock(&state, &access, d, &headers).await
}

pub async fn release_global(
    State(state): State<AppState>,
    access: Access,
    path: GlobalPath,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let d = global(&state, path)?;
    release_lock(&state, &access, d, &headers).await
}

/// The most locks `list` answers: more than any list page shows.
// shortcut: the cap applies before the update-rights filter, so a caller with narrow rights
// on a collection with over 1,000 live locks can miss some; filter in SQL when that happens.
const LIST_LIMIT: i64 = 1000;

/// `GET /api/{collection}/locks`: who holds each live lock in the collection, for the
/// documents among them the caller may update [B1]. Never a token, never an email.
pub async fn list(
    State(state): State<AppState>,
    access: Access,
    Path(slug): Path<String>,
) -> Result<Json<Value>, ApiError> {
    access.scope(Action::Update, &slug)?;
    let c = collection(&state, &slug)?;
    access.may_write(Action::Update, &c)?;
    access.user_id().ok_or_else(|| access.refuse())?;
    c.schema
        .lock_seconds()
        .ok_or_else(|| ApiError::NotFound.coded("locking_off"))?;
    let rows = locks::live_in(&state.pool, &slug, LIST_LIMIT).await?;
    let ids: Vec<Uuid> = rows.iter().filter_map(|r| r.doc_id).collect();
    let may = access.updatable_ids(&state.pool, &c, &ids).await?;
    let rows: Vec<(Uuid, LockRow)> = rows
        .into_iter()
        .filter_map(|r| Some((r.doc_id.filter(|id| may.contains(id))?, r)))
        .collect();
    let users: Vec<Uuid> = rows.iter().map(|(_, r)| r.user_id).collect();
    let named = names(&state, &access, &users).await?;
    let mut out = Map::new();
    for (id, r) in rows {
        let name = named.get(&r.user_id).and_then(|n| n.name.clone());
        out.insert(
            id.to_string(),
            json!({"lockedBy": {"id": r.user_id, "name": name}, "until": rfc3339(r.expires_at)}),
        );
    }
    Ok(Json(json!({"locks": out})))
}
