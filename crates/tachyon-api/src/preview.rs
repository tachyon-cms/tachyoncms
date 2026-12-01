//! `POST /api/{collection}/{id}/preview` and `/api/globals/{slug}/preview`: where the admin
//! shows a document on the site, from the schema's `admin` and `[live_preview]`.

use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::HeaderValue;
use axum::http::header::CACHE_CONTROL;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tachyon_core::auth::Action;
use tachyon_core::{Breakpoint, CollectionKind, LivePreview};
use tachyon_db::auth::{self, PreviewScope};
use tachyon_db::collections::Collection;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::access::Access;
use crate::auth::keys::new_secret;
use crate::auth::principal::{Principal, preview_refused};
use crate::auth::token_hash;
use crate::documents::{collection, parse_id};
use crate::params::no_params;
use crate::populate::to_value;
use crate::schemas::Schemas;
use crate::{ApiError, AppState};

/// `[live_preview]`: the site previews open on, and live preview defaults for the
/// collections and globals listed. A schema's own `admin.livePreview` wins key by key.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LivePreviewConfig {
    /// Such as `https://www.example.com`, optionally with a path; each template is
    /// appended to it. Without it, previews are refused.
    pub site_url: Option<String>,
    pub url: Option<String>,
    pub breakpoints: Option<Vec<Breakpoint>>,
    pub collections: Vec<String>,
    pub globals: Vec<String>,
}

/// Warns of each collection or global `[live_preview]` lists that doesn't exist. Not an
/// error: one can be made or deleted while the server runs.
pub(crate) fn warn_unknown(config: &LivePreviewConfig, schemas: &Schemas) {
    for (slugs, kind) in [
        (&config.collections, CollectionKind::Collection),
        (&config.globals, CollectionKind::Global),
    ] {
        for slug in slugs {
            if !schemas.get(slug).is_some_and(|c| c.schema.kind == kind) {
                let kind = kind.as_str();
                tracing::warn!(
                    "[live_preview] lists `{slug}`, which isn't a {kind}; its defaults apply once it is"
                );
            }
        }
    }
}

/// How long a `read` token lasts: long enough for the site to trade it for its own
/// draft-mode cookie, short enough that one left in history or a log is soon useless.
const READ_TTL: Duration = Duration::from_secs(5 * 60);
/// How long live preview's token lasts; the admin asks for a fresh one before then.
const POPULATE_TTL: Duration = Duration::from_secs(10 * 60);

/// Only someone signed in, as themselves, may ask: a key is narrowed by its scopes, which
/// a preview must not outgrow. Their user and session, which the tokens are bound to.
fn signed_in(principal: &Principal) -> Result<(Uuid, Uuid), ApiError> {
    match principal {
        Principal::User {
            identity, session, ..
        } => Ok((identity.user_id, *session)),
        Principal::Anonymous => Err(ApiError::Unauthorized("Sign in first.".into())),
        Principal::Key { .. } => Err(ApiError::Forbidden(
            "Previews are for signed-in users, not API keys.".into(),
        )),
        Principal::Preview { .. } => Err(preview_refused()),
    }
}

/// The body: nothing, or `{"rotate": true}` for only a fresh live preview token.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    #[serde(default)]
    rotate: bool,
}

fn ask(body: &[u8]) -> Result<Ask, ApiError> {
    if body.is_empty() {
        return Ok(Ask::default());
    }
    serde_json::from_slice(body).map_err(|e| ApiError::BadRequest(e.to_string()))
}

/// Mints a `scope` token for document `id` of `c`, bound to `session` of `user`: the
/// token, and when it ends.
async fn mint(
    state: &AppState,
    (user, session): (Uuid, Uuid),
    scope: PreviewScope,
    c: &Collection,
    id: Uuid,
) -> Result<(String, String), ApiError> {
    let ttl = match scope {
        PreviewScope::Read => READ_TTL,
        PreviewScope::Populate => POPULATE_TTL,
    };
    // A prefix collision is very unlikely (36^8), but a fresh draw is cheaper than a 500.
    for _ in 0..3 {
        let (prefix, secret) = new_secret();
        match auth::create_preview_token(
            &state.pool,
            session,
            user,
            scope,
            c.id,
            id,
            &prefix,
            &token_hash(&secret),
            ttl,
        )
        .await
        {
            Ok(expires) => {
                let expires = expires
                    .format(&Rfc3339)
                    .map_err(|e| ApiError::Internal(e.to_string()))?;
                return Ok((format!("tcp_{prefix}_{secret}"), expires));
            }
            Err(tachyon_db::DbError::UniqueViolation(_)) => continue,
            // Signed out mid-request: the answer any request on an ended session gets.
            Err(tachyon_db::DbError::NotFound) => {
                return Err(ApiError::Unauthorized(
                    "This session has ended. Sign in again.".into(),
                ));
            }
            Err(e) => return Err(e.into()),
        }
    }
    Err(ApiError::Internal(
        "couldn't draw a unique token prefix".into(),
    ))
}

fn site_url(state: &AppState) -> Result<&str, ApiError> {
    state
        .live_preview
        .site_url
        .as_deref()
        .map(|s| s.trim_end_matches('/'))
        .ok_or_else(|| ApiError::Conflict("Set [live_preview] site_url to preview.".into()))
}

/// Makes the request read `c`'s drafts, when it has them; refused, in this route's words,
/// when the caller may not read them.
fn drafts(access: &Access, c: &Collection) -> Result<(), ApiError> {
    match access.copy_for(c, c.schema.drafts()) {
        Err(ApiError::Forbidden(_)) => Err(ApiError::Forbidden(format!(
            "You don't have permission to preview the drafts of `{}`.",
            c.schema.slug
        ))),
        other => other.map(|_| ()),
    }
}

/// The answer for document `id` of `c`, as the caller reads it (`doc`), with a token for
/// each URL that needs one: a `read` token for `{token}` in the preview's, and a
/// `populate` token for the live preview's. With `rotate`, only a fresh `populate` token.
async fn answer(
    state: &AppState,
    caller: (Uuid, Uuid),
    site: &str,
    c: &Collection,
    id: Uuid,
    doc: &Map<String, Value>,
    rotate: bool,
) -> Result<Response, ApiError> {
    let lp = &state.live_preview;
    let schema = &c.schema;
    let id_text = id.to_string();
    let fill = |t: &str, token: Option<&str>| {
        schema
            .preview_path(t, &id_text, doc, token)
            .map(|p| format!("{site}{p}"))
    };
    let admin = schema.admin.as_ref();
    let listed = match schema.kind {
        CollectionKind::Global => &lp.globals,
        _ => &lp.collections,
    }
    .contains(&schema.slug);
    let own = admin.and_then(|a| a.live_preview.clone());
    let root = listed.then(|| LivePreview {
        url: lp.url.clone(),
        breakpoints: lp.breakpoints.clone(),
    });
    let live = match (own, root) {
        (Some(o), Some(r)) => Some(LivePreview {
            url: o.url.or(r.url),
            breakpoints: o.breakpoints.or(r.breakpoints),
        }),
        (o, r) => o.or(r),
    }
    .filter(|l| l.url.is_some() || l.breakpoints.is_some());
    // A token is minted only when there's a URL to use it with.
    let live_url = live
        .as_ref()
        .and_then(|l| l.url.as_deref())
        .and_then(|t| fill(t, None));
    let token = match live_url {
        Some(_) => Some(mint(state, caller, PreviewScope::Populate, c, id).await?),
        None => None,
    };
    let body = if rotate {
        json!({ "livePreview": token.map(|(t, e)| json!({"token": t, "expiresAt": e})) })
    } else {
        let preview = match admin.and_then(|a| a.preview.as_ref()) {
            // Filled with a stand-in first, so no token is minted for a URL that isn't.
            Some(p) if p.url.contains("{token}") && fill(&p.url, Some("tcp")).is_some() => {
                let (t, _) = mint(state, caller, PreviewScope::Read, c, id).await?;
                fill(&p.url, Some(&t))
            }
            Some(p) => fill(&p.url, None),
            None => None,
        };
        let (token, expires) = token.unzip();
        json!({
            "preview": preview,
            "livePreview": live.map(|l| json!({
                "url": live_url,
                "breakpoints": l.breakpoints.unwrap_or_default(),
                "token": token,
                "expiresAt": expires,
            })),
        })
    };
    let mut response = Json(body).into_response();
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

/// Filled from the draft the caller may read (what's published, without drafts); a
/// document they can't read is a 404, as its `GET` gives.
pub async fn document(
    State(state): State<AppState>,
    principal: Principal,
    access: Access,
    path: Result<Path<(String, String)>, PathRejection>,
    RawQuery(raw): RawQuery,
    body: Bytes,
) -> Result<Response, ApiError> {
    let caller = signed_in(&principal)?;
    no_params(raw.as_deref())?;
    let ask = ask(&body)?;
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    let id = parse_id(&id)?;
    let c = collection(&state, &slug)?;
    drafts(&access, &c)?;
    let doc = access.read_one(&state.pool, &c, id).await?;
    let mut value = to_value(&doc)?;
    access.strip(&c, &mut value);
    let doc = value.as_object().cloned().unwrap_or_default();
    let site = site_url(&state)?;
    answer(&state, caller, site, &c, id, &doc, ask.rotate).await
}

/// A global's, filled from its draft (or what's published) as the caller reads it.
pub async fn global(
    State(state): State<AppState>,
    principal: Principal,
    access: Access,
    path: Result<Path<String>, PathRejection>,
    RawQuery(raw): RawQuery,
    body: Bytes,
) -> Result<Response, ApiError> {
    let caller = signed_in(&principal)?;
    no_params(raw.as_deref())?;
    let ask = ask(&body)?;
    let c = crate::globals::global(&state, path)?;
    access.permit(Action::Read, &c)?;
    drafts(&access, &c)?;
    let mut value = crate::globals::read(&state, &access, &c).await?;
    access.strip(&c, &mut value);
    let doc = value.as_object().cloned().unwrap_or_default();
    let site = site_url(&state)?;
    answer(&state, caller, site, &c, c.id, &doc, ask.rotate).await
}
