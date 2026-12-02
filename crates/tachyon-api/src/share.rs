//! `POST /api/{collection}/{id}/share` and `/api/globals/{slug}/share`: a share link, which
//! shows one draft to someone without an account. `DELETE` on them revokes.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use tachyon_core::auth::Action;
use tachyon_db::auth::{self, Identity, MAX_SHARES, Minted, NewShare, ShareVia};
use tachyon_db::collections::Collection;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::access::Access;
use crate::auth::principal::{Principal, preview_refused};
use crate::documents::{collection, parse_id};
use crate::params::no_params;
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

/// The bidi controls a note refuses beside `char::is_control`'s C0 and C1: shown to other
/// people in lists, a note mustn't reorder the text around it.
const BIDI: [char; 11] = [
    '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}',
    '\u{2067}', '\u{2068}', '\u{2069}',
];

/// The body: nothing, or `{"expiresIn": seconds, "note": text}`, either left out. Read by
/// hand, never coerced: `expiresIn` must be a JSON integer (`1e3` and `1000.0` are floats).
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
                            && !n.chars().any(|c| c.is_control() || BIDI.contains(&c))
                    })
                    .ok_or_else(|| {
                        bad("note can be at most 200 characters, with no control or bidi characters.")
                    })?;
                ask.note = Some(note.to_owned());
            }
            _ => {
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
    let limits = &state.auth.config.limits();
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
    let doc = doc.as_object().cloned().unwrap_or_default();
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
    let expires_at = expires_at
        .format(&Rfc3339)
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    let body = json!({
        "id": share, "url": url, "token": token, "expiresAt": expires_at, "note": ask.note,
    });
    Ok((StatusCode::CREATED, no_store(body)).into_response())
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
    let caller = minter(&principal, &slug)?;
    no_params(raw.as_deref())?;
    let ask = ask(&body)?;
    let id = parse_id(&id)?;
    let (c, doc) = document(&state, &access, &slug, id).await?;
    access.share_right(&state.pool, &c, id).await?;
    mint(&state, &access, caller, &c, id, doc, ask).await
}

/// Collection `slug` and the draft of its document `id`, as the share routes reach them:
/// the auth collection, folders and a draft the caller can't read are 404s.
async fn document(
    state: &AppState,
    access: &Access,
    slug: &str,
    id: Uuid,
) -> Result<(Arc<Collection>, Value), ApiError> {
    let c = collection(state, slug)?;
    if c.is_folders() {
        return Err(ApiError::NotFound);
    }
    drafted(&c)?;
    // A draft they can't read is as missing as a document they can't.
    match access.copy_for(&c, true) {
        Err(ApiError::Forbidden(_)) => return Err(ApiError::NotFound),
        copy => copy?,
    };
    let doc = access.read_one(&state.pool, &c, id).await?;
    Ok((c, to_value(&doc)?))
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
    let (c, doc) = global(&state, &access, slug).await?;
    access.share_right(&state.pool, &c, c.id).await?;
    mint(&state, &access, caller, &c, c.id, doc, ask).await
}

/// Global `slug` and its draft, as the share routes reach them.
async fn global(
    state: &AppState,
    access: &Access,
    slug: String,
) -> Result<(Arc<Collection>, Value), ApiError> {
    let c = crate::globals::global(state, Ok(Path(slug)))?;
    drafted(&c)?;
    // A global's existence isn't secret: refusals stay 403s.
    access.permit(Action::Read, &c)?;
    access.copy_for(&c, true)?;
    let doc = crate::globals::read(state, access, &c).await?;
    Ok((c, doc))
}

/// Revokes the share links of document `id` of `c` (whose draft the caller has read) that
/// the caller may reach: `share` alone, 204 or a 404, or all of them, `{"revoked": n}`. A
/// key reaches only its owner's; a session with the right to share the document, every
/// one; any other session, its own (D11).
async fn revoke(
    state: &AppState,
    access: &Access,
    (identity, via): (&Identity, ShareVia),
    c: &Collection,
    id: Uuid,
    share: Option<Uuid>,
) -> Result<Response, ApiError> {
    let minted_by = match via {
        ShareVia::Key(_) => Some(identity.user_id),
        ShareVia::Session(_) => match access.share_right(&state.pool, c, id).await {
            Ok(()) => None,
            Err(ApiError::Forbidden(_)) => Some(identity.user_id),
            Err(e) => return Err(e),
        },
    };
    let Some(share) = share else {
        let n = auth::revoke_shares(&state.pool, c.id, id, minted_by).await?;
        return Ok(Json(json!({ "revoked": n })).into_response());
    };
    match auth::revoke_share(&state.pool, share, c.id, id, minted_by).await? {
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
    let caller = minter(&principal, &slug)?;
    no_params(raw.as_deref())?;
    let id = parse_id(&id)?;
    let (c, _) = document(&state, &access, &slug, id).await?;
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
    let caller = minter(&principal, &slug)?;
    no_params(raw.as_deref())?;
    let (id, share) = (parse_id(&id)?, parse_id(&share)?);
    let (c, _) = document(&state, &access, &slug, id).await?;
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
    let (c, _) = global(&state, &access, slug).await?;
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
    let (c, _) = global(&state, &access, slug).await?;
    revoke(&state, &access, caller, &c, c.id, Some(share)).await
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

    /// The spec's bidi controls, listed apart from the parser's so the two are checked
    /// against each other.
    const BIDI_SENT: [char; 11] = [
        '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}',
        '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}',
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
            6 => (rng.pick(&["null", "true", "[]", "{}"]).into(), None),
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

    /// A random char: plain, accented, emoji, a control (C0, DEL, C1), a bidi control, or
    /// one JSON escapes.
    fn char_of(rng: &mut Rng) -> char {
        match rng.n(10) {
            0..=2 => char::from(b'a' + rng.n(26) as u8),
            3 => 'é',
            4 => '🙂',
            5 => ['"', '\\', ' ', '/'][rng.n(4)],
            6 => char::from(rng.n(0x20) as u8),
            7 => ['\u{7f}', char::from_u32(0x80 + rng.n(0x20) as u32).unwrap()][rng.n(2)],
            8 => BIDI_SENT[rng.n(BIDI_SENT.len())],
            _ => '中',
        }
    }

    /// A `note` value as JSON text, and the note when it's valid.
    fn note(rng: &mut Rng) -> (String, Option<String>) {
        if rng.n(8) == 0 {
            return (rng.pick(&["null", "3", "[]", "{}", "true"]).into(), None);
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
            && !s.chars().any(|c| c.is_control() || BIDI_SENT.contains(&c));
        (serde_json::to_string(&s).unwrap(), ok.then_some(s))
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
                        want.note = sent;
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
}
