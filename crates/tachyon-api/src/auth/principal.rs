//! Who is asking: an API key, a session (bearer or cookie), a preview token, or nobody.

use axum::extract::{FromRequestParts, MatchedPath, RawPathParams, Request, State};
use axum::http::header::{AUTHORIZATION, CACHE_CONTROL, COOKIE, ORIGIN};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use subtle::ConstantTimeEq;
use tachyon_core::CollectionKind;
use tachyon_core::auth::{Scope, parse_scopes};
use tachyon_core::query::parse_query;
use tachyon_db::auth::{self, Identity, PreviewScope, PreviewToken};
use uuid::Uuid;

use super::token_hash;
use crate::{ApiError, AppState};

/// The session cookie. `__Host-` makes browsers insist on `Secure`, `Path=/` and no `Domain`.
pub(crate) const SESSION_COOKIE: &str = "__Host-tachyon_session";

#[derive(Debug, Clone)]
pub(crate) enum Principal {
    Anonymous,
    /// Signed in with a session, sent as a cookie (`cookie: true`) or a bearer token.
    User {
        identity: Identity,
        session: Uuid,
        cookie: bool,
    },
    /// An API key acting for its owner, narrowed by its scopes.
    Key {
        identity: Identity,
        /// The key's ID, so a job it schedules acts as the key does when it runs.
        key: Uuid,
        scopes: Vec<Scope>,
    },
    /// A preview token, reaching one document with its minter's rights as they are now.
    /// `resolve` lets it through only to what its scope allows.
    Preview {
        identity: Identity,
        token: PreviewToken,
        /// A key-minted link's key scopes as they are now, narrowing it as they narrow
        /// the key; `None` for a session's token.
        scopes: Option<Vec<Scope>>,
    },
}

impl Principal {
    pub(crate) fn identity(&self) -> Option<&Identity> {
        match self {
            Self::Anonymous => None,
            Self::User { identity, .. }
            | Self::Key { identity, .. }
            | Self::Preview { identity, .. } => Some(identity),
        }
    }

    /// Someone acting as themselves: a signed-in session, or an API key with the `admin`
    /// scope. Other keys are limited to the collections their scopes name, so they can't
    /// see schemas, roles, accounts or sessions.
    pub(crate) fn require(&self) -> Result<&Identity, ApiError> {
        match self {
            Self::User { identity, .. } => Ok(identity),
            Self::Key {
                identity, scopes, ..
            } if scopes.contains(&Scope::Admin) => Ok(identity),
            Self::Key { .. } => Err(ApiError::Forbidden(
                "This API key can't do that; it needs the admin scope.".into(),
            )),
            Self::Preview { .. } => Err(preview_refused()),
            Self::Anonymous => Err(ApiError::Unauthorized("Sign in first.".into())),
        }
    }

    /// The key scopes that narrow this caller: a key's, or a key-minted link's.
    pub(crate) fn scopes(&self) -> Option<&[Scope]> {
        match self {
            Self::Key { scopes, .. } => Some(scopes),
            Self::Preview { scopes, .. } => scopes.as_deref(),
            Self::User { .. } | Self::Anonymous => None,
        }
    }

    /// Whether this caller may mint, list and revoke share links for `collection`: a
    /// session, or a key with `share` there (or everywhere) or `admin`. Never an `Action`,
    /// so a `write` scope doesn't grant it.
    pub(crate) fn may_share(&self, collection: &str) -> bool {
        match self {
            Self::User { .. } => true,
            Self::Key { scopes, .. } => scopes.iter().any(|s| match s {
                Scope::Share(c) => c == collection || c == "*",
                Scope::Admin => true,
                _ => false,
            }),
            Self::Preview { .. } | Self::Anonymous => false,
        }
    }

    /// The collections this caller may share in, as `may_share` judges them: `None` for
    /// every one, else those a key's `share` scopes name (none for anyone else).
    pub(crate) fn share_slugs(&self) -> Option<Vec<String>> {
        match self {
            Self::User { .. } => None,
            Self::Key { scopes, .. } => {
                let mut slugs = Vec::new();
                for s in scopes {
                    match s {
                        Scope::Admin => return None,
                        Scope::Share(c) if c == "*" => return None,
                        Scope::Share(c) => slugs.push(c.clone()),
                        _ => {}
                    }
                }
                Some(slugs)
            }
            Self::Preview { .. } | Self::Anonymous => Some(Vec::new()),
        }
    }
}

impl Principal {
    /// Who scheduled a job, as they are now: user `user`, or their key `key` with its
    /// scopes today. `None` when the user was deleted, or the key revoked or expired. A
    /// user acts as a session would, with no session behind it: only a job's own checks
    /// see this principal, and no route reads its session.
    pub(crate) async fn for_job(
        state: &AppState,
        user: Uuid,
        key: Option<Uuid>,
    ) -> Result<Option<Principal>, ApiError> {
        let Some(key) = key else {
            return Ok(auth::identity(&state.pool, user)
                .await?
                .map(|identity| Principal::User {
                    identity,
                    session: Uuid::nil(),
                    cookie: false,
                }));
        };
        let Some((row, identity)) = auth::api_key_by_id(&state.pool, key, user).await? else {
            return Ok(None);
        };
        // As `key` does: scopes were checked when the key was made.
        let scopes = parse_scopes(&row.scopes)
            .map_err(|e| ApiError::Internal(format!("key {key} has bad scopes: {e:?}")))?;
        Ok(Some(Principal::Key {
            identity,
            key: row.id,
            scopes,
        }))
    }
}

impl<S: Send + Sync> FromRequestParts<S> for Principal {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Ok(parts
            .extensions
            .get::<Principal>()
            .cloned()
            .unwrap_or(Principal::Anonymous))
    }
}

/// Middleware: works out the principal once per request. Login itself needs no origin check:
/// it takes JSON, which a cross-site form can't send and a cross-site fetch can't send
/// without a CORS preflight this API never answers. Credentials that are present but
/// don't work are a 401, never a quiet fall back to anonymous, so a broken client finds out.
pub(crate) async fn resolve(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    let state = &state;
    let presented = Presented::of(req.headers());
    let hash = presented.hash();
    // Until a credential has verified on this server, it's no one, and needs a slot to be
    // looked up (S7 amendment).
    let admitted = if matches!(presented, Presented::Nothing) {
        None
    } else {
        let (parts, body) = req.into_parts();
        let admitted = crate::limits::before_lookup(state, &parts, hash.as_ref());
        req = Request::from_parts(parts, body);
        match admitted {
            crate::limits::Lookup::Go(admitted) => admitted,
            crate::limits::Lookup::Answered(answer) => return answer,
        }
    };
    let p = match principal(state, &presented).await {
        Ok(p) => p,
        // A credential presented that didn't work counts against the client [M2], holding
        // its slot until it's answered.
        Err(e @ ApiError::Unauthorized(_)) if req.headers().contains_key(AUTHORIZATION) => {
            if let Some(hash) = &hash {
                state.limits.forget(hash);
            }
            let (parts, _) = req.into_parts();
            let answer = crate::limits::credential_failed(state, &parts, e).await;
            return crate::limits::held(answer, admitted);
        }
        Err(e) => return e.into_response(),
    };
    // Only a lookup that found someone proves a credential; a stale cookie is forgotten.
    if let Some(hash) = hash {
        if p.identity().is_some() {
            state.limits.prove(hash);
        } else {
            state.limits.forget(&hash);
        }
    }
    // Looked up, the slot goes back: someone now, or anonymous (a stale cookie), whom
    // `guard` gives an anonymous slot.
    drop(admitted);
    // A browser sends cookies with requests other sites start, so a cookie-signed write must
    // also come from one of ours. Bearer tokens and keys aren't sent automatically.
    if matches!(p, Principal::User { cookie: true, .. })
        && !req.method().is_safe()
        && !same_site(state, req.headers())
    {
        return ApiError::CrossSite.into_response();
    }
    if let Principal::Preview { token, .. } = &p {
        let (mut parts, body) = req.into_parts();
        if !preview_allows(state, token, &mut parts).await {
            return preview_refused().into_response();
        }
        req = Request::from_parts(parts, body);
    }
    let signed_in = p.identity().is_some();
    req.extensions_mut().insert(p);
    let mut response = next.run(req).await;
    // What a signed-in caller sees is theirs alone, so no cache keeps it, unless the
    // handler said otherwise (a file does).
    if signed_in && !response.headers().contains_key(CACHE_CONTROL) {
        response
            .headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    response
}

/// A preview token off its allowlist gets the 404 a missing document gets, so a holder
/// can't tell a wrong route from no such document.
pub(crate) fn preview_refused() -> ApiError {
    ApiError::NotFound
}

/// Whether the request carries exactly one `Tachyon-Share` header and its value is exactly
/// `1`, as a share link's must: a site's draft-mode trade never sends it, so a share token
/// it's handed fails closed.
pub(crate) fn share_header_ok(headers: &HeaderMap) -> bool {
    let mut values = headers.get_all("tachyon-share").iter();
    values.next().is_some_and(|v| v.as_bytes() == b"1") && values.next().is_none()
}

/// Whether a preview token may make this request, deny by default: a `read` token may
/// `GET` its own document or global with `draft` and `depth` and no other parameter, as
/// may a `share` token whose request has `share_header_ok`'s header; a `populate` token
/// may `POST` to its own document's or global's live preview, with no parameter at all.
async fn preview_allows(state: &AppState, token: &PreviewToken, parts: &mut Parts) -> bool {
    // Both handlers run `still_shares` for a share token; a route added here needs it too.
    const READS: [&str; 2] = ["/api/{collection}/{id}", "/api/globals/{slug}"];
    let (method, [one, global], allowed): (_, _, &[&str]) = match token.scope {
        PreviewScope::Read => (Method::GET, READS, &["draft", "depth"]),
        PreviewScope::Share if share_header_ok(&parts.headers) => {
            (Method::GET, READS, &["draft", "depth"])
        }
        PreviewScope::Share => return false,
        PreviewScope::Populate => (Method::POST, crate::preview::LIVE_ROUTES, &[]),
    };
    if parts.method != method {
        return false;
    }
    let (kind, slug_param) = match parts
        .extensions
        .get::<MatchedPath>()
        .map(MatchedPath::as_str)
    {
        Some(p) if p == one => (CollectionKind::Collection, "collection"),
        Some(p) if p == global => (CollectionKind::Global, "slug"),
        _ => return false,
    };
    let Ok(params) = RawPathParams::from_request_parts(parts, state).await else {
        return false;
    };
    let param = |name: &str| params.iter().find(|(k, _)| *k == name).map(|(_, v)| v);
    let held = || param(slug_param).and_then(|slug| state.schemas.get(slug));
    let mut found = held();
    // Its collection may have been made on another server this one's listener hasn't
    // heard from yet. Asked only for a verified token's own collection, so a made-up
    // token or slug can't buy a query.
    if found.is_none() && state.schemas.get_by_id(token.collection_id).is_none() {
        if let Err(error) = state.schemas.catch_up(&state.pool).await {
            tracing::warn!(%error, "couldn't catch up on a schema change");
        }
        found = held();
    }
    let Some(c) = found else {
        return false;
    };
    // Only the ID as it was minted: no other spelling of it is a way in.
    let id_ok = match kind {
        CollectionKind::Global => c.id == token.document_id,
        _ => param("id").is_some_and(|id| *id == token.document_id.to_string()),
    };
    // Read as the route reads them, so an encoded name can't slip past.
    let params_ok = parse_query(parts.uri.query().unwrap_or_default()).is_ok_and(|q| {
        q.iter()
            .all(|(k, v)| allowed.contains(&k.as_str()) && v.is_string())
    });
    c.schema.kind == kind && c.id == token.collection_id && id_ok && params_ok
}

/// Whether `Origin` is the configured public URL or one of the allowed origins.
fn same_site(state: &AppState, headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(ORIGIN).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    // A browser's Origin is always http(s) here; anything else isn't parsed at all.
    if !(origin.starts_with("https://") || origin.starts_with("http://")) {
        return false;
    }
    let config = &state.auth.config;
    let Some(origin) = origin_of(origin) else {
        return false;
    };
    std::iter::once(&config.public_url)
        .chain(&config.allowed_origins)
        .any(|o| origin_of(o).as_deref() == Some(origin.as_str()))
}

/// `url`'s origin (scheme, host, port), as the Origin check compares it: a public URL with
/// a path still matches, and its path and userinfo never show.
pub(crate) fn origin_of(url: &str) -> Option<String> {
    url::Url::parse(url)
        .ok()
        .map(|u| u.origin().ascii_serialization())
}

/// What a request presents to be known by, read once, so admission and the lookup can't
/// disagree: the `Authorization` header if there is one, else the session cookie.
enum Presented {
    Nothing,
    /// An `Authorization` that isn't a bearer token, or isn't UTF-8.
    Unreadable,
    /// A bearer token, trimmed.
    Bearer(String),
    Cookie(String),
}

impl Presented {
    fn of(headers: &HeaderMap) -> Self {
        let Some(value) = headers.get(AUTHORIZATION) else {
            return session_cookie(headers).map_or(Self::Nothing, Self::Cookie);
        };
        // The scheme is case-insensitive (RFC 9110), the token isn't.
        value
            .to_str()
            .ok()
            .and_then(|v| {
                let (scheme, rest) = v.split_at_checked(7)?;
                scheme.eq_ignore_ascii_case("bearer ").then_some(rest)
            })
            .map_or(Self::Unreadable, |t| Self::Bearer(t.trim().to_owned()))
    }

    /// What the proven set knows it by; `None` for a value that can't be a credential.
    fn hash(&self) -> Option<[u8; 32]> {
        match self {
            Self::Bearer(token) | Self::Cookie(token) => Some(token_hash(token)),
            Self::Nothing | Self::Unreadable => None,
        }
    }
}

async fn principal(state: &AppState, presented: &Presented) -> Result<Principal, ApiError> {
    let limits = state.auth.config.limits();
    let malformed = || {
        ApiError::Unauthorized(
            "Use Authorization: Bearer followed by an API key or a session token.".into(),
        )
    };
    let token = match presented {
        Presented::Nothing => return Ok(Principal::Anonymous),
        Presented::Unreadable => return Err(malformed()),
        Presented::Bearer(token) => token.as_str(),
        // An expired or revoked cookie just means signed out: browsers send stale cookies.
        Presented::Cookie(token) => {
            return Ok(
                match auth::session_by_hash(&state.pool, &token_hash(token), &limits).await? {
                    Some((session, identity)) => Principal::User {
                        identity,
                        session,
                        cookie: true,
                    },
                    None => Principal::Anonymous,
                },
            );
        }
    };
    if let Some(rest) = token.strip_prefix("tcy_") {
        return key(state, rest).await;
    }
    if let Some(rest) = token.strip_prefix("tcp_") {
        return preview_token(state, rest, &limits).await;
    }
    if let Some(rest) = token.strip_prefix("tcl_") {
        return share_link(state, rest).await;
    }
    if token.starts_with("tcs_") {
        let (session, identity) = auth::session_by_hash(&state.pool, &token_hash(token), &limits)
            .await?
            .ok_or_else(|| {
                ApiError::Unauthorized("This session has ended. Sign in again.".into())
            })?;
        return Ok(Principal::User {
            identity,
            session,
            cookie: false,
        });
    }
    Err(malformed())
}

/// `tcy_<prefix>_<secret>`: found by its prefix, checked by its secret's hash.
async fn key(state: &AppState, rest: &str) -> Result<Principal, ApiError> {
    let refused = || {
        ApiError::Unauthorized("This API key isn't valid, or has expired or been revoked.".into())
    };
    let (prefix, secret) = rest.split_once('_').ok_or_else(refused)?;
    let (row, identity) = auth::api_key_by_prefix(&state.pool, prefix)
        .await?
        .ok_or_else(refused)?;
    if !bool::from(token_hash(secret).as_slice().ct_eq(&row.secret_hash)) {
        return Err(refused());
    }
    auth::touch_api_key(&state.pool, row.id).await?;
    // Scopes were checked when the key was made, so this only fails on a hand-edited row.
    let scopes = parse_scopes(&row.scopes).map_err(|_| refused())?;
    Ok(Principal::Key {
        identity,
        key: row.id,
        scopes,
    })
}

/// `tcp_<prefix>_<secret>`, checked as a key is. Using one never keeps its session alive.
async fn preview_token(
    state: &AppState,
    rest: &str,
    limits: &auth::Limits,
) -> Result<Principal, ApiError> {
    let (prefix, secret) = rest.split_once('_').ok_or_else(dead_token)?;
    let found = auth::preview_token_by_prefix(&state.pool, prefix, limits).await?;
    checked_preview(found, secret)
}

/// `tcl_<prefix>_<secret>`, a share link, checked as a preview token is. Its lookup takes
/// only `share` rows and `preview_token`'s none, so neither prefix passes for the other.
async fn share_link(state: &AppState, rest: &str) -> Result<Principal, ApiError> {
    let (prefix, secret) = rest.split_once('_').ok_or_else(dead_token)?;
    let found = auth::share_link_by_prefix(&state.pool, prefix).await?;
    checked_preview(found, secret)
}

fn dead_token() -> ApiError {
    ApiError::Unauthorized("This preview token isn't valid, or has expired.".into())
}

/// The preview principal for a row `found` by prefix, once `secret` matches its hash.
fn checked_preview(
    found: Option<(PreviewToken, Vec<u8>, Identity)>,
    secret: &str,
) -> Result<Principal, ApiError> {
    let (token, hash, identity) = found.ok_or_else(dead_token)?;
    if !bool::from(token_hash(secret).as_slice().ct_eq(&hash)) {
        return Err(dead_token());
    }
    // As `key` does: a bad stored scope only comes from a hand-edited row.
    let scopes = token
        .key_scopes
        .as_deref()
        .map(parse_scopes)
        .transpose()
        .map_err(|_| dead_token())?;
    Ok(Principal::Preview {
        identity,
        token,
        scopes,
    })
}

fn session_cookie(headers: &HeaderMap) -> Option<String> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(name, _)| *name == SESSION_COOKIE)
        .map(|(_, value)| value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tachyon_core::auth::builtin_roles;

    fn identity() -> Identity {
        Identity {
            user_id: Uuid::now_v7(),
            role: "admin".into(),
            abilities: builtin_roles()
                .into_iter()
                .find(|r| r.0 == "admin")
                .unwrap()
                .2,
        }
    }

    fn key(scopes: &[&str]) -> Principal {
        Principal::Key {
            identity: identity(),
            key: Uuid::now_v7(),
            scopes: parse_scopes(&scopes.iter().map(|s| s.to_string()).collect::<Vec<_>>())
                .unwrap(),
        }
    }

    fn session() -> Principal {
        Principal::User {
            identity: identity(),
            session: Uuid::now_v7(),
            cookie: false,
        }
    }

    fn preview() -> Principal {
        Principal::Preview {
            identity: identity(),
            token: PreviewToken {
                scope: PreviewScope::Read,
                collection_id: Uuid::now_v7(),
                document_id: Uuid::now_v7(),
                api_key_id: None,
                key_scopes: None,
            },
            scopes: None,
        }
    }

    #[test]
    fn only_a_session_or_a_share_or_admin_key_may_share() {
        let (session, preview) = (session(), preview());
        assert!(session.may_share("posts"));
        for scopes in [["posts:share"], ["*:share"], ["admin"]] {
            assert!(key(&scopes).may_share("posts"), "{scopes:?}");
        }
        for scopes in [["posts:write"], ["posts:read:drafts"], ["pages:share"]] {
            assert!(!key(&scopes).may_share("posts"), "{scopes:?}");
        }
        assert!(!preview.may_share("posts"));
        assert!(!Principal::Anonymous.may_share("posts"));
    }

    #[test]
    fn share_slugs_agrees_with_may_share() {
        let some = |s: &[&str]| Some(s.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        for (principal, want) in [
            (session(), None),
            (
                key(&["posts:share", "pages:share"]),
                some(&["posts", "pages"]),
            ),
            (key(&["*:share"]), None),
            (key(&["admin"]), None),
            (key(&["posts:write"]), some(&[])),
            (preview(), some(&[])),
            (Principal::Anonymous, some(&[])),
        ] {
            let slugs = principal.share_slugs();
            assert_eq!(slugs, want, "{principal:?}");
            for c in ["posts", "pages", "notes"] {
                assert_eq!(
                    principal.may_share(c),
                    slugs.as_ref().is_none_or(|s| s.iter().any(|s| s == c)),
                    "{principal:?} {c}"
                );
            }
        }
    }

    /// xorshift64: the same cases every run.
    struct Rng(u64);

    impl Rng {
        fn n(&mut self, m: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % m as u64) as usize
        }
    }

    /// `"1 "` is refused here, though hyper trims a value's spaces off the wire, so a
    /// real request sending it arrives as `1` and passes: this checks the bytes we're
    /// handed, not what a client typed.
    const SHARE_VALUES: &[&str] = &[
        "1", "0", "", "true", "01", "1 ", "1,1", "1, 1", "\u{31}", "\u{ff11}",
    ];

    /// A value from `SHARE_VALUES`, or random bytes a header value may hold.
    fn share_value(r: &mut Rng) -> HeaderValue {
        if r.n(4) != 0 {
            return HeaderValue::from_str(SHARE_VALUES[r.n(SHARE_VALUES.len())]).unwrap();
        }
        loop {
            let bytes: Vec<u8> = (0..r.n(4)).map(|_| r.n(256) as u8).collect();
            if let Ok(v) = HeaderValue::from_bytes(&bytes) {
                return v;
            }
        }
    }

    #[test]
    fn only_one_share_header_of_exactly_1_lets_a_link_in() {
        let mut r = Rng(0x5A4E_0001_7AC4_1E55);
        let mut seen = [0usize; 2];
        for _ in 0..2000 {
            let mut headers = HeaderMap::new();
            // Other headers around it, which never count.
            if r.n(2) == 0 {
                headers.append("tachyon-shared", HeaderValue::from_static("1"));
            }
            let values: Vec<HeaderValue> = (0..r.n(4)).map(|_| share_value(&mut r)).collect();
            for v in &values {
                headers.append("tachyon-share", v.clone());
            }
            let want = values.len() == 1 && values[0].as_bytes() == b"1";
            seen[usize::from(want)] += 1;
            assert_eq!(share_header_ok(&headers), want, "{values:?}");
        }
        assert!(
            seen.iter().all(|n| *n > 50),
            "both answers are tried: {seen:?}"
        );
    }
}
