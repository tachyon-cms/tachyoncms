//! `POST /api/{collection}/{id}/share` and `/api/globals/{slug}/share`: a share link, which
//! shows one draft to someone without an account. `GET` on them lists the live ones, and
//! `DELETE` revokes. `/api/auth/shares` lists and revokes the caller's own, across documents.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};
use tachyon_core::auth::Action;
use tachyon_db::auth::{self, Identity, MAX_SHARES, Minted, NewShare, ShareInfo, ShareVia};
use tachyon_db::collections::Collection;
use tachyon_db::query::get_many_readable;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::access::{Access, Reach};
use crate::auth::principal::{Principal, preview_refused};
use crate::documents::{any_collection, collection, parse_id};
use crate::params::{no_params, share_page};
use crate::populate::to_value;
use crate::preview::{no_store, site_url, with_fresh_secret};
use crate::{ApiError, AppState};

/// What a share body asks for: how long the link lasts, and a note to tell it apart.
#[derive(Debug, PartialEq)]
struct ShareAsk {
    expires_in: Duration,
    note: Option<String>,
}

/// How long a link lasts unless asked: long enough to send and open, short enough that one
/// sent to the wrong person is soon useless.
const DEFAULT_EXPIRES_IN: u64 = 15 * 60;
/// A week: the longest review a link is for.
const MAX_EXPIRES_IN: u64 = 7 * 24 * 60 * 60;
const MAX_NOTE: usize = 200;

/// What a note refuses beside `char::is_control`'s C0 and C1: shown to other people in
/// lists, a note mustn't reorder the text around it (the bidi controls, U+061C among them)
/// or break its line (U+2028, U+2029).
const REFUSED: [char; 14] = [
    '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}',
    '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{2028}', '\u{2029}',
];

/// The body: nothing, or `{"expiresIn": seconds, "note": text}`, either left out or
/// `null`. Read by hand, never coerced: `expiresIn` must be a JSON integer (`1e3` and
/// `1000.0` are floats).
fn ask(body: &[u8]) -> Result<ShareAsk, ApiError> {
    let mut ask = ShareAsk {
        expires_in: Duration::from_secs(DEFAULT_EXPIRES_IN),
        note: None,
    };
    if body.is_empty() {
        return Ok(ask);
    }
    let bad = |m: &str| ApiError::BadRequest(m.into());
    let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(body) else {
        return Err(bad("The body must be a JSON object."));
    };
    for (key, value) in body {
        match key.as_str() {
            "expiresIn" | "note" if value.is_null() => {}
            "expiresIn" => {
                let secs = value
                    .as_u64()
                    .filter(|s| (60..=MAX_EXPIRES_IN).contains(s))
                    .ok_or_else(|| bad("expiresIn can be 60 to 604800 seconds (7 days)."))?;
                ask.expires_in = Duration::from_secs(secs);
            }
            "note" => {
                let note = value
                    .as_str()
                    .filter(|n| {
                        n.chars().count() <= MAX_NOTE
                            && !n.chars().any(|c| c.is_control() || REFUSED.contains(&c))
                    })
                    .ok_or_else(|| {
                        bad("note can be at most 200 characters, with no control or bidi characters.")
                    })?;
                ask.note = Some(note.to_owned());
            }
            _ => {
                // Echoed, so cut short: the body is the caller's, and so is its length.
                let key: String = key.chars().take(40).collect();
                return Err(bad(&format!(
                    "`{key}` isn't asked here; send expiresIn and note."
                )));
            }
        }
    }
    Ok(ask)
}

/// Who mints, and through what. Refused before anything about the request is read: a
/// key needs the `share` scope for `slug`, whatever else it may do there.
fn minter<'p>(principal: &'p Principal, slug: &str) -> Result<(&'p Identity, ShareVia), ApiError> {
    match principal {
        Principal::User {
            identity, session, ..
        } => Ok((identity, ShareVia::Session(*session))),
        Principal::Key { identity, key, .. } if principal.may_share(slug) => {
            Ok((identity, ShareVia::Key(*key)))
        }
        Principal::Key { .. } => Err(ApiError::Forbidden(format!(
            "This API key can't share `{slug}`; it needs the {slug}:share scope."
        ))),
        Principal::Preview { .. } => Err(preview_refused()),
        Principal::Anonymous => Err(ApiError::Unauthorized("Sign in first.".into())),
    }
}

/// Refuses `c` when it has no drafts: what's published is already on the site.
fn drafted(c: &Collection) -> Result<(), ApiError> {
    match c.schema.drafts() {
        true => Ok(()),
        false => Err(ApiError::BadRequest(format!(
            "`{}` has no drafts, so there's nothing to share before publishing.",
            c.schema.slug
        ))),
    }
}

/// Mints a share link of document `id` of `c`, whose draft the caller reads as `doc`, and
/// answers with it: 201, its URL filled from `admin.preview.shareUrl` when that has a
/// `{token}` (else `null`), never `preview.url`, which leads where tokens may be traded.
async fn mint(
    state: &AppState,
    access: &Access,
    (identity, via): (&Identity, ShareVia),
    c: &Collection,
    id: Uuid,
    mut doc: Value,
    ask: ShareAsk,
) -> Result<Response, ApiError> {
    let site = site_url(state)?;
    access.strip(c, &mut doc);
    let limits = state.auth.config.limits();
    let limits = &limits;
    let note = ask.note.as_deref();
    let (minted, secret) = with_fresh_secret(|prefix, hash| async move {
        let new = NewShare {
            user_id: identity.user_id,
            role: &identity.role,
            via,
            collection_id: c.id,
            document_id: id,
            prefix: &prefix,
            token_hash: &hash,
            expires_in: ask.expires_in,
            note,
        };
        Ok(auth::create_share_link(&state.pool, &new, limits).await?)
    })
    .await?;
    let (share, expires_at) = match minted {
        Minted::Made { id, expires_at } => (id, expires_at),
        Minted::Stale => return Err(ApiError::Unauthorized("Sign in again.".into())),
        Minted::Gone => return Err(ApiError::NotFound),
        Minted::Full => {
            return Err(ApiError::Conflict(format!(
                "You have {MAX_SHARES} live share links; revoke some first."
            )));
        }
    };
    let token = format!("tcl_{secret}");
    let doc = match doc {
        Value::Object(doc) => doc,
        _ => Map::new(),
    };
    let url = c
        .schema
        .admin
        .as_ref()
        .and_then(|a| a.preview.as_ref())
        .and_then(|p| p.share_url.as_deref())
        .filter(|t| t.contains("{token}"))
        .and_then(|t| {
            c.schema
                .preview_path(t, &id.to_string(), &doc, Some(&token))
        })
        .map(|p| format!("{site}{p}"));
    let expires_at = rfc3339(expires_at)?;
    let body = json!({
        "id": share, "url": url, "token": token, "expiresAt": expires_at, "note": ask.note,
    });
    Ok((StatusCode::CREATED, no_store(body)).into_response())
}

fn rfc3339(t: OffsetDateTime) -> Result<String, ApiError> {
    t.format(&Rfc3339)
        .map_err(|e| ApiError::Internal(e.to_string()))
}

/// `POST /api/{collection}/{id}/share`. The auth collection and folders have none.
pub async fn mint_document(
    State(state): State<AppState>,
    principal: Principal,
    access: Access,
    path: Result<Path<(String, String)>, PathRejection>,
    RawQuery(raw): RawQuery,
    body: Bytes,
) -> Result<Response, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    let c = shareable(&state, &slug)?;
    let caller = minter(&principal, &slug)?;
    no_params(raw.as_deref())?;
    let ask = ask(&body)?;
    let id = parse_id(&id)?;
    drafted(&c)?;
    let doc = document(&state, &access, &c, id).await?;
    access.share_right(&state.pool, &c, id).await?;
    mint(&state, &access, caller, &c, id, doc, ask).await
}

/// Collection `slug`, if it has share routes: the auth collection and folders are 404s to
/// everyone, before who's asking is looked at, since nobody could share there.
fn shareable(state: &AppState, slug: &str) -> Result<Arc<Collection>, ApiError> {
    let c = collection(state, slug)?;
    match c.is_folders() {
        true => Err(ApiError::NotFound),
        false => Ok(c),
    }
}

/// Document `id` of `c` as the share routes reach it: its draft, or what's published when
/// `c` has no drafts (now; its links may be older). One the caller can't read is a 404.
async fn document(
    state: &AppState,
    access: &Access,
    c: &Collection,
    id: Uuid,
) -> Result<Value, ApiError> {
    // A draft they can't read is as missing as a document they can't.
    match access.copy_for(c, c.schema.drafts()) {
        Err(ApiError::Forbidden(_)) => return Err(ApiError::NotFound),
        copy => copy?,
    };
    let doc = access.read_one(&state.pool, c, id).await?;
    to_value(&doc)
}

/// `POST /api/globals/{slug}/share`: a global's draft, which is a 404 until it's saved.
pub async fn mint_global(
    State(state): State<AppState>,
    principal: Principal,
    access: Access,
    path: Result<Path<String>, PathRejection>,
    RawQuery(raw): RawQuery,
    body: Bytes,
) -> Result<Response, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    let caller = minter(&principal, &slug)?;
    no_params(raw.as_deref())?;
    let ask = ask(&body)?;
    let c = crate::globals::global(&state, Ok(Path(slug)))?;
    drafted(&c)?;
    let doc = global(&state, &access, &c).await?;
    access.share_right(&state.pool, &c, c.id).await?;
    mint(&state, &access, caller, &c, c.id, doc, ask).await
}

/// Global `c` as the share routes reach it: its draft, or what's published when it has
/// no drafts.
async fn global(state: &AppState, access: &Access, c: &Collection) -> Result<Value, ApiError> {
    // A global's existence isn't secret: refusals stay 403s.
    access.permit(Action::Read, c)?;
    access.copy_for(c, c.schema.drafts())?;
    crate::globals::read(state, access, c).await
}

/// Whose share links of document `id` of `c` (which the caller has read) the caller may
/// reach: `None` every one, `Some(user)` only theirs. A key reaches only its owner's; a
/// session with the right to share the document, every one; any other session, its own
/// (D11). Where drafts are off nobody may share, so a session reaches its own, and an
/// Admin's every one: links minted before then stay revocable.
async fn reach(
    state: &AppState,
    access: &Access,
    (identity, via): (&Identity, ShareVia),
    c: &Collection,
    id: Uuid,
) -> Result<Option<Uuid>, ApiError> {
    let own = Some(identity.user_id);
    Ok(match via {
        ShareVia::Key(_) => own,
        ShareVia::Session(_) if !c.schema.drafts() => own.filter(|_| !access.unscoped_admin()),
        ShareVia::Session(_) => match access.share_right(&state.pool, c, id).await {
            Ok(()) => None,
            Err(ApiError::Forbidden(_)) => own,
            Err(e) => return Err(e),
        },
    })
}

/// Revokes the share links of document `id` of `c` (which the caller has read) that the
/// caller may `reach`: `share` alone, 204 or a 404, or all of them, `{"revoked": n}`.
async fn revoke(
    state: &AppState,
    access: &Access,
    caller: (&Identity, ShareVia),
    c: &Collection,
    id: Uuid,
    share: Option<Uuid>,
) -> Result<Response, ApiError> {
    let of = auth::Shares::Of {
        collection_id: c.id,
        document_id: id,
        minted_by: reach(state, access, caller, c, id).await?,
    };
    let Some(share) = share else {
        let n = auth::revoke_shares(&state.pool, &of).await?;
        return Ok(Json(json!({ "revoked": n })).into_response());
    };
    match auth::revoke_share(&state.pool, share, &of).await? {
        true => Ok(StatusCode::NO_CONTENT.into_response()),
        false => Err(ApiError::NotFound),
    }
}

/// `DELETE /api/{collection}/{id}/share`: every link on the document the caller may reach.
pub async fn revoke_document(
    State(state): State<AppState>,
    principal: Principal,
    access: Access,
    path: Result<Path<(String, String)>, PathRejection>,
    RawQuery(raw): RawQuery,
) -> Result<Response, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    let c = shareable(&state, &slug)?;
    let caller = minter(&principal, &slug)?;
    no_params(raw.as_deref())?;
    let id = parse_id(&id)?;
    document(&state, &access, &c, id).await?;
    revoke(&state, &access, caller, &c, id, None).await
}

/// `DELETE /api/{collection}/{id}/share/{shareId}`: one link, which must be this
/// document's and one the caller may reach, else 404.
pub async fn revoke_document_one(
    State(state): State<AppState>,
    principal: Principal,
    access: Access,
    path: Result<Path<(String, String, String)>, PathRejection>,
    RawQuery(raw): RawQuery,
) -> Result<Response, ApiError> {
    let Path((slug, id, share)) = path.map_err(|_| ApiError::NotFound)?;
    let c = shareable(&state, &slug)?;
    let caller = minter(&principal, &slug)?;
    no_params(raw.as_deref())?;
    let (id, share) = (parse_id(&id)?, parse_id(&share)?);
    document(&state, &access, &c, id).await?;
    revoke(&state, &access, caller, &c, id, Some(share)).await
}

/// `DELETE /api/globals/{slug}/share`.
pub async fn revoke_global(
    State(state): State<AppState>,
    principal: Principal,
    access: Access,
    path: Result<Path<String>, PathRejection>,
    RawQuery(raw): RawQuery,
) -> Result<Response, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    let caller = minter(&principal, &slug)?;
    no_params(raw.as_deref())?;
    let c = crate::globals::global(&state, Ok(Path(slug)))?;
    global(&state, &access, &c).await?;
    revoke(&state, &access, caller, &c, c.id, None).await
}

/// `DELETE /api/globals/{slug}/share/{shareId}`.
pub async fn revoke_global_one(
    State(state): State<AppState>,
    principal: Principal,
    access: Access,
    path: Result<Path<(String, String)>, PathRejection>,
    RawQuery(raw): RawQuery,
) -> Result<Response, ApiError> {
    let Path((slug, share)) = path.map_err(|_| ApiError::NotFound)?;
    let caller = minter(&principal, &slug)?;
    no_params(raw.as_deref())?;
    let share = parse_id(&share)?;
    let c = crate::globals::global(&state, Ok(Path(slug)))?;
    global(&state, &access, &c).await?;
    revoke(&state, &access, caller, &c, c.id, Some(share)).await
}

/// The emails of the users `ids` the caller could read at `/api/users/{id}`: their own when
/// they act as themselves, and, for someone who manages users, each profile their read
/// of `users` admits (settled gap 1). Reading profiles through links doesn't count.
async fn emails(
    state: &AppState,
    principal: &Principal,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, String>, ApiError> {
    let Ok(me) = principal.require() else {
        return Ok(HashMap::new());
    };
    let mut readable: Vec<Uuid> = ids.iter().copied().filter(|&u| u == me.user_id).collect();
    if crate::auth::users::manages_users(principal) {
        let users = any_collection(state, auth::USERS)?;
        let access = Access::new(state, principal.clone(), Reach::From(&users)).await?;
        if let Some(read) = access.readable_of(&users) {
            let read = HashMap::from([(users.id, read)]);
            let docs = get_many_readable(&state.pool, ids, &read).await?;
            readable.extend(docs.into_iter().map(|(_, d)| d.id));
        }
    }
    // A user manager's own id can come both ways.
    readable.sort_unstable();
    readable.dedup();
    Ok(auth::emails_and_roles(&state.pool, &readable)
        .await?
        .into_iter()
        .map(|(id, email, _)| (id, email))
        .collect())
}

/// A page of share links as the list routes answer it, `collection` and `document` on each
/// row only when `mine` (`/api/auth/shares`). Never the token or its hash.
async fn listed(
    state: &AppState,
    principal: &Principal,
    (docs, total): (Vec<ShareInfo>, i64),
    (limit, page): (i64, i64),
    mine: bool,
) -> Result<Json<Value>, ApiError> {
    let mut minters: Vec<Uuid> = docs.iter().map(|d| d.user_id).collect();
    minters.sort_unstable();
    minters.dedup();
    let emails = emails(state, principal, &minters).await?;
    let docs = docs
        .into_iter()
        .map(|d| {
            let created_by = match emails.get(&d.user_id) {
                Some(email) => json!({ "id": d.user_id, "email": email }),
                None => json!({ "id": d.user_id }),
            };
            let mut row = json!({
                "id": d.id, "prefix": d.prefix, "createdBy": created_by,
                "createdAt": rfc3339(d.created_at)?, "expiresAt": rfc3339(d.expires_at)?,
                "note": d.note, "viaKey": d.via_key,
            });
            if mine {
                row["collection"] = d.collection.into();
                row["document"] = d.document_id.to_string().into();
            }
            Ok(row)
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    Ok(Json(
        json!({ "docs": docs, "totalDocs": total, "limit": limit, "page": page }),
    ))
}

/// The live share links of document `id` of `c` (which the caller has read) that the
/// caller may `reach`, a page of them.
async fn list(
    state: &AppState,
    access: &Access,
    principal: &Principal,
    caller: (&Identity, ShareVia),
    c: &Collection,
    id: Uuid,
    (limit, page, offset): (i64, i64, i64),
) -> Result<Json<Value>, ApiError> {
    let of = auth::Shares::Of {
        collection_id: c.id,
        document_id: id,
        minted_by: reach(state, access, caller, c, id).await?,
    };
    let found = auth::list_shares(&state.pool, &of, limit, offset).await?;
    listed(state, principal, found, (limit, page), false).await
}

/// `GET /api/{collection}/{id}/share`: the document's live links the caller may revoke.
pub async fn list_document(
    State(state): State<AppState>,
    principal: Principal,
    access: Access,
    path: Result<Path<(String, String)>, PathRejection>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    let c = shareable(&state, &slug)?;
    let caller = minter(&principal, &slug)?;
    let paged = share_page(raw.as_deref())?;
    let id = parse_id(&id)?;
    document(&state, &access, &c, id).await?;
    list(&state, &access, &principal, caller, &c, id, paged).await
}

/// `GET /api/globals/{slug}/share`.
pub async fn list_global(
    State(state): State<AppState>,
    principal: Principal,
    access: Access,
    path: Result<Path<String>, PathRejection>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let Path(slug) = path.map_err(|_| ApiError::NotFound)?;
    let caller = minter(&principal, &slug)?;
    let paged = share_page(raw.as_deref())?;
    let c = crate::globals::global(&state, Ok(Path(slug)))?;
    global(&state, &access, &c).await?;
    list(&state, &access, &principal, caller, &c, c.id, paged).await
}

/// Whose links `/api/auth/shares` reaches: the caller's own, on the collections it may
/// share (`None`, every one). A key with no `share` scope is refused.
fn sharer(principal: &Principal) -> Result<(&Identity, Option<Vec<String>>), ApiError> {
    match principal {
        Principal::User { identity, .. } => Ok((identity, None)),
        Principal::Key { identity, .. } => match principal.share_slugs() {
            Some(slugs) if slugs.is_empty() => Err(ApiError::Forbidden(
                "This API key can't share; it needs a share scope, like posts:share.".into(),
            )),
            slugs => Ok((identity, slugs)),
        },
        Principal::Preview { .. } => Err(preview_refused()),
        Principal::Anonymous => Err(ApiError::Unauthorized("Sign in first.".into())),
    }
}

/// `GET /api/auth/shares`: a page of the caller's own live links, across documents.
pub async fn list_mine(
    State(state): State<AppState>,
    principal: Principal,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let (identity, slugs) = sharer(&principal)?;
    let (limit, page, offset) = share_page(raw.as_deref())?;
    let by = auth::Shares::By {
        user_id: identity.user_id,
        collections: slugs.as_deref(),
    };
    let found = auth::list_shares(&state.pool, &by, limit, offset).await?;
    listed(&state, &principal, found, (limit, page), true).await
}

/// `DELETE /api/auth/shares`: every one of the caller's own links, `{"revoked": n}`.
pub async fn revoke_mine(
    State(state): State<AppState>,
    principal: Principal,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let (identity, slugs) = sharer(&principal)?;
    no_params(raw.as_deref())?;
    let by = auth::Shares::By {
        user_id: identity.user_id,
        collections: slugs.as_deref(),
    };
    let n = auth::revoke_shares(&state.pool, &by).await?;
    Ok(Json(json!({ "revoked": n })))
}

/// `DELETE /api/auth/shares/{shareId}`: one of the caller's own links, else 404.
pub async fn revoke_mine_one(
    State(state): State<AppState>,
    principal: Principal,
    path: Result<Path<String>, PathRejection>,
    RawQuery(raw): RawQuery,
) -> Result<StatusCode, ApiError> {
    let (identity, slugs) = sharer(&principal)?;
    no_params(raw.as_deref())?;
    let Path(share) = path.map_err(|_| ApiError::NotFound)?;
    let share = parse_id(&share)?;
    let by = auth::Shares::By {
        user_id: identity.user_id,
        collections: slugs.as_deref(),
    };
    match auth::revoke_share(&state.pool, share, &by).await? {
        true => Ok(StatusCode::NO_CONTENT),
        false => Err(ApiError::NotFound),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// xorshift64: the same cases every run.
    struct Rng(u64);

    impl Rng {
        fn n(&mut self, m: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % m as u64) as usize
        }

        fn pick<'a>(&mut self, xs: &[&'a str]) -> &'a str {
            xs[self.n(xs.len())]
        }
    }

    /// The bidi controls and line breaks a note refuses, listed apart from the parser's so
    /// the two are checked against each other.
    const REFUSED_SENT: [char; 14] = [
        '\u{061C}', '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}',
        '\u{202E}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{2028}', '\u{2029}',
    ];

    /// An `expiresIn` value as JSON text, and the seconds it asks for when it's valid.
    fn expires_in(rng: &mut Rng) -> (String, Option<u64>) {
        let digits = |rng: &mut Rng, len: usize| -> String {
            (0..len)
                .map(|_| char::from(b'0' + rng.n(10) as u8))
                .collect()
        };
        match rng.n(9) {
            0 | 1 => {
                let n = rng.n(700_000) as u64;
                (n.to_string(), (60..=604_800).contains(&n).then_some(n))
            }
            2 => (format!("-{}", rng.n(1_000_000)), None),
            3 => (format!("{}.{}", rng.n(700_000), rng.n(10)), None),
            4 => (
                rng.pick(&["1e3", "1E3", "9e2", "1000.0", "6e1"]).into(),
                None,
            ),
            5 => (format!("\"{}\"", rng.n(700_000)), None),
            // `null` is left out: the default.
            6 => match rng.pick(&["null", "true", "[]", "{}"]) {
                "null" => ("null".into(), Some(DEFAULT_EXPIRES_IN)),
                other => (other.into(), None),
            },
            // Past u64, or far past the cap: never coerced into range.
            7 => {
                let len = 19 + rng.n(30);
                (format!("1{}", digits(rng, len)), None)
            }
            // A leading zero isn't JSON; a run that is reads as its value.
            _ => {
                let len = 1 + rng.n(25);
                let d = digits(rng, len);
                let secs = (d.len() == 1 || !d.starts_with('0'))
                    .then(|| d.parse::<u64>().ok())
                    .flatten()
                    .filter(|n| (60..=604_800).contains(n));
                (d, secs)
            }
        }
    }

    /// A random char: plain, accented, emoji, a control (C0, DEL, C1), a bidi control or
    /// line break, or one JSON escapes.
    fn char_of(rng: &mut Rng) -> char {
        match rng.n(10) {
            0..=2 => char::from(b'a' + rng.n(26) as u8),
            3 => 'é',
            4 => '🙂',
            5 => ['"', '\\', ' ', '/'][rng.n(4)],
            6 => char::from(rng.n(0x20) as u8),
            7 => ['\u{7f}', char::from_u32(0x80 + rng.n(0x20) as u32).unwrap()][rng.n(2)],
            8 => REFUSED_SENT[rng.n(REFUSED_SENT.len())],
            _ => '中',
        }
    }

    /// A `note` value as JSON text, and when it's valid, the note it sets (`null` sets
    /// none).
    fn note(rng: &mut Rng) -> (String, Option<Option<String>>) {
        if rng.n(8) == 0 {
            return match rng.pick(&["null", "3", "[]", "{}", "true"]) {
                "null" => ("null".into(), Some(None)),
                other => (other.into(), None),
            };
        }
        // Mostly plain, so the valid side is well covered.
        let len = rng.n(261);
        let plain = rng.n(2) == 0;
        let s: String = (0..len)
            .map(|_| match plain {
                true => ['a', 'é', '🙂', ' '][rng.n(4)],
                false => char_of(rng),
            })
            .collect();
        let ok = s.chars().count() <= 200
            && !s
                .chars()
                .any(|c| c.is_control() || REFUSED_SENT.contains(&c));
        (serde_json::to_string(&s).unwrap(), ok.then_some(Some(s)))
    }

    #[test]
    fn an_unknown_key_is_echoed_cut_short() {
        let body = format!("{{\"{}\": 1}}", "k".repeat(10_000));
        let Err(ApiError::BadRequest(m)) = ask(body.as_bytes()) else {
            panic!("refused");
        };
        let key = "k".repeat(40);
        assert_eq!(
            m,
            format!("`{key}` isn't asked here; send expiresIn and note.")
        );
    }

    #[test]
    fn a_share_body_is_read_exactly_or_refused() {
        let mut rng = Rng(0x5eed_5a4e_2026_1202);
        let mut oks = 0;
        for case in 0..2000 {
            let mut ok = true;
            let mut want = ShareAsk {
                expires_in: Duration::from_secs(900),
                note: None,
            };
            let body = match rng.n(20) {
                0 => String::new(),
                1 => {
                    ok = false;
                    rng.pick(&["[]", "null", "900", "\"x\"", "{", "{\"expiresIn\": }"])
                        .into()
                }
                _ => {
                    let mut parts = Vec::new();
                    if rng.n(3) > 0 {
                        let (text, secs) = expires_in(&mut rng);
                        ok &= secs.is_some();
                        want.expires_in = Duration::from_secs(secs.unwrap_or(0));
                        parts.push(format!("\"expiresIn\": {text}"));
                    }
                    if rng.n(3) > 0 {
                        let (text, sent) = note(&mut rng);
                        ok &= sent.is_some();
                        want.note = sent.flatten();
                        parts.push(format!("\"note\": {text}"));
                    }
                    if rng.n(6) == 0 {
                        ok = false;
                        let key = rng.pick(&["rotate", "expires_in", "Note", "x", "", "url"]);
                        parts.push(format!("\"{key}\": 1"));
                    }
                    if rng.n(2) == 0 {
                        parts.reverse();
                    }
                    format!("{{{}}}", parts.join(", "))
                }
            };
            let got = ask(body.as_bytes());
            match (ok, got) {
                (true, Ok(got)) => {
                    assert_eq!(got, want, "case {case}: {body}");
                    oks += 1;
                }
                (false, Err(ApiError::BadRequest(_))) => {}
                (_, got) => panic!("case {case}: {body}: {got:?}"),
            }
        }
        assert!(oks > 200, "only {oks} bodies were valid");
    }

    #[test]
    fn each_refused_note_character_is_refused_alone() {
        let note = |n: String| ask(serde_json::json!({ "note": n }).to_string().as_bytes());
        let controls = ('\0'..='\u{1f}')
            .chain(['\u{7f}'])
            .chain('\u{80}'..='\u{9f}');
        for c in REFUSED_SENT.into_iter().chain(controls) {
            for n in [format!("a{c}b"), c.to_string()] {
                assert!(
                    matches!(note(n), Err(ApiError::BadRequest(_))),
                    "U+{:04X}",
                    c as u32
                );
            }
        }
        // Their neighbours pass.
        for c in [
            '\u{061B}', '\u{200D}', '\u{202F}', '\u{2027}', '\u{2070}', '\u{a0}',
        ] {
            let n = format!("a{c}b");
            assert_eq!(note(n.clone()).unwrap().note, Some(n), "U+{:04X}", c as u32);
        }
    }
}
