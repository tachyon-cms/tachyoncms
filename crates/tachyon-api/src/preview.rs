//! `POST /api/{collection}/{id}/preview` and `/api/globals/{slug}/preview`: where the admin
//! shows a document on the site, from the schema's `admin` and `[live_preview]`.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::body::Bytes;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{MatchedPath, Path, RawQuery, Request, State};
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN,
    ACCESS_CONTROL_EXPOSE_HEADERS, ACCESS_CONTROL_MAX_AGE, CACHE_CONTROL, ORIGIN, VARY,
};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tachyon_core::access::unwritable;
use tachyon_core::auth::Action;
use tachyon_core::uploads::SERVER_SET;
use tachyon_core::validate::{Mode, validate_document_as};
use tachyon_core::{Breakpoint, CollectionKind, CollectionSchema, LivePreview};
use tachyon_db::DbError;
use tachyon_db::auth::{self, PreviewScope};
use tachyon_db::collections::Collection;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::access::Access;
use crate::auth::keys::new_secret;
use crate::auth::principal::{Principal, preview_refused};
use crate::auth::token_hash;
use crate::documents::{collection, json_body, parse_id};
use crate::joins::fill_joins;
use crate::params::{DEFAULT_DEPTH, Format, Joins, MAX_DEPTH, no_params};
use crate::populate::{
    Budget, Sent, Shapes, check_links, fill_virtuals, filtered_links_with, link_ids, link_targets,
    populate, prepare, to_value,
};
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

/// One warning per collection or global whose `admin.preview.url` still has `{token}`,
/// saved before it was refused: it loads, and fills nothing.
pub(crate) fn token_warnings<'a>(
    schemas: impl IntoIterator<Item = &'a CollectionSchema>,
) -> Vec<String> {
    schemas
        .into_iter()
        .filter(|s| {
            s.admin
                .as_ref()
                .and_then(|a| a.preview.as_ref())
                .is_some_and(|p| p.url.contains("{token}"))
        })
        .map(|s| {
            format!(
                "`{}`: admin.preview.url has {{token}}, which no longer fills; Preview hands its token by postMessage",
                s.slug
            )
        })
        .collect()
}

/// The body: nothing, `{"rotate": true}` for only a fresh live preview token, or
/// `{"previewToken": true}` for a `read` token too, which the admin hands the site.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Ask {
    #[serde(default)]
    rotate: bool,
    #[serde(default)]
    preview_token: bool,
}

fn ask(body: &[u8]) -> Result<Ask, ApiError> {
    if body.is_empty() {
        return Ok(Ask::default());
    }
    let ask: Ask = serde_json::from_slice(body).map_err(|e| ApiError::BadRequest(e.to_string()))?;
    if ask.rotate && ask.preview_token {
        return Err(ApiError::BadRequest(
            "rotate and previewToken can't be asked together.".into(),
        ));
    }
    Ok(ask)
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
        // Share links have no session, so this session-bound mint never makes one.
        PreviewScope::Share => {
            return Err(ApiError::Internal(
                "a share link isn't minted for a session".into(),
            ));
        }
    };
    let (expires, token) = with_fresh_secret(|prefix, hash| async move {
        let made = auth::create_preview_token(
            &state.pool,
            session,
            user,
            scope,
            c.id,
            id,
            &prefix,
            &hash,
            ttl,
        )
        .await;
        made.map_err(|e| match e {
            // Signed out mid-request: the answer any request on an ended session gets.
            DbError::NotFound => {
                ApiError::Unauthorized("This session has ended. Sign in again.".into())
            }
            e => e.into(),
        })
    })
    .await?;
    let expires = expires
        .format(&Rfc3339)
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    Ok((format!("tcp_{token}"), expires))
}

/// Stores a token through `insert`, handed a fresh prefix and the hash of a fresh secret:
/// what it made, and `<prefix>_<secret>` to follow the token's own prefix. A prefix
/// collision is very unlikely (36^8), but a fresh draw is cheaper than a 500, so a clash
/// draws again, up to 3 times.
pub(crate) async fn with_fresh_secret<T, Fut>(
    mut insert: impl FnMut(String, [u8; 32]) -> Fut,
) -> Result<(T, String), ApiError>
where
    Fut: Future<Output = Result<T, ApiError>>,
{
    for _ in 0..3 {
        let (prefix, secret) = new_secret();
        match insert(prefix.clone(), token_hash(&secret)).await {
            Err(ApiError::Unique(_)) => continue,
            made => return made.map(|t| (t, format!("{prefix}_{secret}"))),
        }
    }
    Err(ApiError::Internal(
        "couldn't draw a unique token prefix".into(),
    ))
}

/// The site previews open on, without a trailing `/`; a 409 without one.
pub(crate) fn site_url(state: &AppState) -> Result<&str, ApiError> {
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

/// The answer for document `id` of `c`, as the caller reads it (`doc`), with a `populate`
/// token for the live preview's URL. With `rotate`, only a fresh `populate` token; with
/// `preview_token`, only the preview's URL and a `read` token for it.
async fn answer(
    state: &AppState,
    caller: (Uuid, Uuid),
    site: &str,
    c: &Collection,
    id: Uuid,
    doc: &Map<String, Value>,
    ask: Ask,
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
    // A stored `{token}` (saved before it was refused) fills nothing: no token goes in a URL.
    // A rotate answers no preview URL, so none is filled.
    let preview = admin
        .and_then(|a| a.preview.as_ref())
        .filter(|_| !ask.rotate)
        .and_then(|p| fill(&p.url, None));
    if ask.preview_token {
        // A token is minted only when there's a URL to use it with.
        let token = match preview {
            Some(_) => {
                let (t, e) = mint(state, caller, PreviewScope::Read, c, id).await?;
                Some(json!({"token": t, "expiresAt": e}))
            }
            None => None,
        };
        return Ok(no_store(
            json!({ "preview": preview, "previewToken": token }),
        ));
    }
    let live_url = live
        .as_ref()
        .and_then(|l| l.url.as_deref())
        .and_then(|t| fill(t, None));
    let token = match live_url {
        Some(_) => Some(mint(state, caller, PreviewScope::Populate, c, id).await?),
        None => None,
    };
    let body = if ask.rotate {
        json!({ "livePreview": token.map(|(t, e)| json!({"token": t, "expiresAt": e})) })
    } else {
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
    Ok(no_store(body))
}

pub(crate) fn no_store(body: Value) -> Response {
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
    answer(&state, caller, site, &c, id, &doc, ask).await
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
    answer(&state, caller, site, &c, c.id, &doc, ask).await
}

/// The live preview routes: the only ones a browser may call from another origin.
pub(crate) const LIVE_ROUTES: [&str; 2] = [
    "/api/{collection}/{id}/live-preview",
    "/api/globals/{slug}/live-preview",
];

/// `site_url`'s origin, as a browser sends it in `Origin`: the one origin live preview
/// answers across origins. `None` without a site.
pub(crate) fn site_origin(config: &LivePreviewConfig) -> Option<HeaderValue> {
    let origin = url::Url::parse(config.site_url.as_deref()?).ok()?.origin();
    if !origin.is_tuple() {
        return None;
    }
    HeaderValue::from_str(&origin.ascii_serialization()).ok()
}

/// Middleware: CORS on the live preview routes, for the site's origin alone. Its preflight
/// is answered here, before anyone is asked for credentials, and every answer it gets,
/// errors included, names it: no credentials ride on a cross-origin call, so there's
/// nothing to expose. Never `Allow-Credentials`. Every other route is left alone.
pub(crate) async fn cors(
    State(site): State<Option<HeaderValue>>,
    req: Request,
    next: Next,
) -> Response {
    let live = req
        .extensions()
        .get::<MatchedPath>()
        .is_some_and(|p| LIVE_ROUTES.contains(&p.as_str()));
    if !live {
        return next.run(req).await;
    }
    cors_any(State(site), req, next).await
}

/// `cors` for any route: the startup answer has no matched route to ask.
pub(crate) async fn cors_any(
    State(site): State<Option<HeaderValue>>,
    req: Request,
    next: Next,
) -> Response {
    let allowed = site.filter(|s| req.headers().get(ORIGIN) == Some(s));
    let mut response = match &allowed {
        // `Access-Control-Request-Method` isn't checked: the answer grants only POST, and a
        // refusal would show in the browser as a CORS failure, not as what went wrong.
        Some(_) if req.method() == Method::OPTIONS => {
            let mut response = StatusCode::NO_CONTENT.into_response();
            let headers = response.headers_mut();
            headers.insert(
                ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("POST"),
            );
            headers.insert(
                ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static("authorization, content-type"),
            );
            headers.insert(ACCESS_CONTROL_MAX_AGE, HeaderValue::from_static("600"));
            response
        }
        _ => next.run(req).await,
    };
    let headers = response.headers_mut();
    headers.append(VARY, HeaderValue::from_static("origin"));
    if let Some(origin) = allowed {
        headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        // So the site's script can read how long a 429 or a 503 (a full cap's, or a server
        // still starting) asks it to wait.
        headers.insert(
            ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static("retry-after"),
        );
    }
    response
}

/// A live preview's body: the form's unsaved `data`, and how deep to populate.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Unsaved {
    data: Map<String, Value>,
    depth: Option<u8>,
}

fn unsaved(body: Result<Json<Value>, JsonRejection>) -> Result<(Map<String, Value>, u8), ApiError> {
    let body: Unsaved = serde_json::from_value(json_body(body)?)
        .map_err(|e| ApiError::BadRequest(e.to_string()))?;
    match body.depth.unwrap_or(DEFAULT_DEPTH) {
        depth if depth <= MAX_DEPTH => Ok((body.data, depth)),
        _ => Err(ApiError::BadRequest("depth must be between 0 and 5".into())),
    }
}

/// Who may live preview: someone signed in, as `document` asks, or a `populate` token,
/// which `resolve` lets reach only its own target's route.
fn live_caller(principal: &Principal) -> Result<(), ApiError> {
    match principal {
        Principal::Preview { .. } => Ok(()),
        p => signed_in(p).map(|_| ()),
    }
}

/// The most links a live preview's `data` may add. Each one populates its own copy of what
/// it links to, so a few thousand to one big document would make an answer of gigabytes.
const MAX_LINKS: usize = 1000;

/// `data` over `doc`, the copy read, field by field at the top level, as far as it holds
/// up. A key stays when it names a field `c` stores, other than an upload's server-set
/// fields and focal point; the caller may change that field (a save would refuse it
/// otherwise); the write validator takes its value as sent; its links are ones a save
/// would take; and the links kept so far, with its own, are no more than `MAX_LINKS`.
/// Anything else is dropped, never coerced, and the stored value stays. `null` clears, as
/// in a write.
async fn overlay(
    state: &AppState,
    access: &Access,
    c: &Collection,
    mut sent: Map<String, Value>,
    doc: &mut Map<String, Value>,
) -> Result<(), ApiError> {
    let fields = c.schema.data();
    let upload_built_in = |k: &str| {
        c.schema.upload.is_some() && (SERVER_SET.contains(&k) || k == "focalX" || k == "focalY")
    };
    sent.retain(|k, _| !upload_built_in(k) && fields.iter().any(|f| f.name == *k && !f.computed));
    let action = match c.schema.kind {
        CollectionKind::Global => Action::UpdateGlobal,
        _ => Action::Update,
    };
    for path in unwritable(fields, &sent, action, &access.caller(), Some(doc)) {
        sent.remove(path.split('.').next().unwrap_or_default());
    }
    // Each key judged alone, over nothing, so its errors are its own and the cost is
    // linear in what's sent.
    let nothing = Map::new();
    let targets = link_targets(None, state, c).await?;
    let (mut keys, mut next, mut links) = (Vec::new(), Map::new(), 0);
    for (k, v) in sent {
        let one = Value::Object(Map::from_iter([(k.clone(), v)]));
        let Ok(mut checked) =
            validate_document_as(Mode::Draft, fields, &one, Some(&nothing), &|_, _| true)
        else {
            continue;
        };
        let one = Map::from_iter(checked.remove(&k).map(|v| (k.clone(), v)));
        let Ok(p) = prepare(&targets, c, one, Some(doc)) else {
            continue;
        };
        if links + p.relations.len() > MAX_LINKS {
            continue;
        }
        links += p.relations.len();
        next.extend(p.data);
        keys.push(k);
    }
    // The links as a save judges them: to a document the caller may read, in the
    // collection the field names, matching its `filterOptions`. Each key with one that
    // isn't is dropped. With no more than `MAX_LINKS`, every error is listed.
    let prepared = prepare(&targets, c, next, Some(doc))?;
    let refused = |r: Result<(), ApiError>| match r {
        Err(ApiError::Validation(errors)) => Ok(errors),
        r => r.map(|_| Vec::new()),
    };
    let before = link_ids(c, doc);
    let vouched = check_links(None, state, access, c, &prepared, &before).await;
    let mut errors = refused(vouched.map(|_| ()))?;
    let mut conn = state.pool.acquire().await.map_err(DbError::from)?;
    let data = &prepared.data;
    errors.extend(refused(
        filtered_links_with(
            &mut conn,
            state,
            access,
            c,
            data,
            Sent::All,
            &before,
            access.linked(),
            false,
        )
        .await,
    )?);
    for e in errors {
        keys.retain(|k| *k != e.path.split('.').next().unwrap_or_default());
    }
    for k in keys {
        match prepared.data.get(&k) {
            Some(v) => doc.insert(k, v.clone()),
            None => doc.remove(&k),
        };
    }
    Ok(())
}

/// `value`, the stored copy with the unsaved data over it, through the read pipeline: the
/// caller's field rules, then links populated to `depth` as they read them, in the copy
/// the request reads. Join fields are filled only for `joins`.
async fn read_through(
    state: &AppState,
    access: &Access,
    c: Arc<Collection>,
    mut value: Value,
    depth: u8,
    joins: bool,
) -> Result<Json<Value>, ApiError> {
    access.strip(&c, &mut value);
    let mut items = vec![(value, c)];
    let budget = Budget::new();
    fill_virtuals(state, access, &mut items, None, &budget).await?;
    // A preview token's answer fills no joins, as its read's doesn't: they'd show
    // documents beyond its one.
    let joins = match joins && !access.is_preview() {
        true => Joins::all(),
        false => Joins::Off,
    };
    fill_joins(
        state,
        access,
        &mut items,
        None,
        &joins,
        depth,
        &Shapes::new(),
        Format::Json,
        &budget,
    )
    .await?;
    let shapes = Shapes::new();
    let docs = populate(state, access, items, depth, &shapes, Format::Json, &budget);
    Ok(Json(docs.await?.remove(0)))
}

/// `POST /api/{collection}/{id}/live-preview`: the document as the site would show it
/// with the form's unsaved `data`, read as its `GET ?draft=true` is. Nothing is stored.
pub async fn live_document(
    State(state): State<AppState>,
    principal: Principal,
    access: Access,
    path: Result<Path<(String, String)>, PathRejection>,
    RawQuery(raw): RawQuery,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    live_caller(&principal)?;
    no_params(raw.as_deref())?;
    let (data, depth) = unsaved(body)?;
    let Path((slug, id)) = path.map_err(|_| ApiError::NotFound)?;
    let id = parse_id(&id)?;
    let c = collection(&state, &slug)?;
    drafts(&access, &c)?;
    let doc = access.read_one(&state.pool, &c, id).await?;
    site_url(&state)?;
    let mut value = to_value(&doc)?;
    if let Value::Object(doc) = &mut value {
        overlay(&state, &access, &c, data, doc).await?;
    }
    read_through(&state, &access, c, value, depth, true).await
}

/// `POST /api/globals/{slug}/live-preview`: a global's, as `live_document`. A global's
/// read fills no joins, so neither does this.
pub async fn live_global(
    State(state): State<AppState>,
    principal: Principal,
    access: Access,
    path: Result<Path<String>, PathRejection>,
    RawQuery(raw): RawQuery,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    live_caller(&principal)?;
    no_params(raw.as_deref())?;
    let (data, depth) = unsaved(body)?;
    let c = crate::globals::global(&state, path)?;
    access.permit(Action::Read, &c)?;
    drafts(&access, &c)?;
    let mut value = crate::globals::read(&state, &access, &c).await?;
    site_url(&state)?;
    if let Value::Object(doc) = &mut value {
        overlay(&state, &access, &c, data, doc).await?;
    }
    read_through(&state, &access, c, value, depth, false).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema(slug: &str, preview: Value) -> CollectionSchema {
        serde_json::from_value(json!({"slug": slug, "admin": {"preview": preview},
                                      "fields": [{"name": "path", "type": "text"}]}))
        .unwrap()
    }

    #[test]
    fn only_a_token_in_the_preview_url_is_warned_about() {
        let schemas = [
            schema("posts", json!({"url": "/p?token={token}"})),
            schema(
                "pages",
                json!({"url": "/p", "shareUrl": "/s?token={token}"}),
            ),
        ];
        assert_eq!(
            token_warnings(&schemas),
            [
                "`posts`: admin.preview.url has {token}, which no longer fills; \
              Preview hands its token by postMessage"
            ]
        );
    }
}
