//! `POST /api/{collection}/{id}/preview` and `/api/globals/{slug}/preview`: where the admin
//! shows a document on the site, from the schema's `admin` and `[live_preview]`.

use axum::Json;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::HeaderValue;
use axum::http::header::CACHE_CONTROL;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tachyon_core::auth::Action;
use tachyon_core::{Breakpoint, CollectionKind, LivePreview};
use tachyon_db::collections::Collection;

use crate::access::Access;
use crate::auth::principal::Principal;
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

/// Only someone signed in, as themselves, may ask: a key is narrowed by its scopes, which
/// a preview must not outgrow.
fn signed_in(principal: &Principal) -> Result<(), ApiError> {
    match principal {
        Principal::User { .. } => Ok(()),
        Principal::Anonymous => Err(ApiError::Unauthorized("Sign in first.".into())),
        Principal::Key { .. } => Err(ApiError::Forbidden(
            "Previews are for signed-in users, not API keys.".into(),
        )),
    }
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

/// The answer for document `id` of `c`, as the caller reads it (`doc`).
fn answer(
    state: &AppState,
    site: &str,
    c: &Collection,
    id: &str,
    doc: &Map<String, Value>,
) -> Response {
    let lp = &state.live_preview;
    let schema = &c.schema;
    let fill = |t: &str| {
        schema
            .preview_path(t, id, doc)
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
    let body = json!({
        "preview": admin.and_then(|a| a.preview.as_ref()).and_then(|p| fill(&p.url)),
        "livePreview": live.map(|l| json!({
            "url": l.url.as_deref().and_then(fill),
            "breakpoints": l.breakpoints.unwrap_or_default(),
        })),
    });
    let mut response = Json(body).into_response();
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

/// Filled from the draft the caller may read (what's published, without drafts); a
/// document they can't read is a 404, as its `GET` gives.
pub async fn document(
    State(state): State<AppState>,
    principal: Principal,
    access: Access,
    path: Result<Path<(String, String)>, PathRejection>,
    RawQuery(raw): RawQuery,
) -> Result<Response, ApiError> {
    signed_in(&principal)?;
    no_params(raw.as_deref())?;
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    let id = parse_id(&id)?;
    let c = collection(&state, &slug)?;
    drafts(&access, &c)?;
    let doc = access.read_one(&state.pool, &c, id).await?;
    let mut value = to_value(&doc)?;
    access.strip(&c, &mut value);
    let doc = value.as_object().cloned().unwrap_or_default();
    let site = site_url(&state)?;
    Ok(answer(&state, site, &c, &id.to_string(), &doc))
}

/// A global's, filled from its draft (or what's published) as the caller reads it.
pub async fn global(
    State(state): State<AppState>,
    principal: Principal,
    access: Access,
    path: Result<Path<String>, PathRejection>,
    RawQuery(raw): RawQuery,
) -> Result<Response, ApiError> {
    signed_in(&principal)?;
    no_params(raw.as_deref())?;
    let c = crate::globals::global(&state, path)?;
    access.permit(Action::Read, &c)?;
    drafts(&access, &c)?;
    let mut value = crate::globals::read(&state, &access, &c).await?;
    access.strip(&c, &mut value);
    let doc = value.as_object().cloned().unwrap_or_default();
    let site = site_url(&state)?;
    Ok(answer(&state, site, &c, &c.id.to_string(), &doc))
}
