//! `/api/setup` and `/api/auth/*`: the first Admin, signing in and out, sessions, passwords.

use axum::Json;
use axum::Router;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, State};
use axum::http::header::{CACHE_CONTROL, SET_COOKIE, USER_AGENT};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use tachyon_core::access::{Caller, strip_unreadable};
use tachyon_core::{FieldError, is_email};
use tachyon_db::DocCopy;
use tachyon_db::auth::{self, Attempt, NewAccount};
use tachyon_db::documents;
use tachyon_db::{DbError, End, in_tx};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use super::client::Client;
use super::principal::{Principal, SESSION_COOKIE};
use super::{new_session_token, token_hash};
use crate::access::{caller_of, signed_in_as};
use crate::documents::json_body;
use crate::populate::to_value;
use crate::routes::{RouteInfo, Routes};
use crate::{ApiError, AppState};

/// These routes, each with its row in the route table.
pub(crate) fn routes() -> (Router<AppState>, Vec<RouteInfo>) {
    use crate::routes::{Info, Need::*, Who};
    use Method as M;
    const SIGN_IN: &str = r#"{"email": "ada@example.com", "password": "correct horse battery"}"#;
    Routes::new()
        .add(M::GET, "/api/setup", setup_needed, Info::read(Who::Public))
        .add(M::POST, "/api/setup", setup, Info::exempt(Who::Public).docs().body(r#"{"email": "ada@example.com", "name": "Ada", "password": "correct horse battery"}"#))
        .add(M::POST, "/api/auth/login", login, Info::exempt(Who::Public).docs().body(SIGN_IN))
        .add(M::POST, "/api/auth/logout", logout, Info::exempt(Who::Session))
        .add(M::GET, "/api/auth/me", me, Info::read(Who::SessionOrAdminKey).docs())
        .add(M::GET, "/api/auth/sessions", sessions, Info::read(Who::SessionOrAdminKey))
        .add(M::DELETE, "/api/auth/sessions/{id}", end_session, Info::write(Who::SessionOrAdminKey).needs(&[Session]))
        .add(M::POST, "/api/auth/password", change_password, Info::write(Who::Session).body(r#"{"current": "correct horse battery", "new": "another horse battery"}"#))
        .add(M::GET, "/api/auth/keys", super::keys::list, Info::read(Who::Session))
        .add(M::POST, "/api/auth/keys", super::keys::create, Info::write(Who::Session).needs(&[Collection]).body(r#"{"name": "site", "scopes": ["{collection}:read"]}"#))
        .add(M::DELETE, "/api/auth/keys/{id}", super::keys::revoke, Info::write(Who::Session).needs(&[Key]))
        .add(M::POST, "/api/auth/keys/{id}/rotate", super::keys::rotate, Info::write(Who::Session).needs(&[Key]))
        .add(M::GET, "/api/users", super::users::list, Info::read(Who::Users).docs())
        .add(M::POST, "/api/users", super::users::create, Info::write(Who::Users).docs().body(r#"{"email": "ed@example.com", "name": "Ed", "password": "correct horse battery", "role": "editor"}"#))
        // Before `/api/users/{id}`'s fallback could read "access" as an id.
        .add(M::GET, "/api/users/export", crate::export::users, Info::read(Who::Users).docs())
        .add(M::GET, "/api/users/access", crate::access::users_report, Info::read(Who::Rules).needs(&[User]).query("ids={id}"))
        .add(M::GET, "/api/users/{id}", super::users::get, Info::read(Who::OwnOrUsers).docs().needs(&[User]))
        .add(M::PATCH, "/api/users/{id}", super::users::update, Info::write(Who::OwnOrUsers).docs().needs(&[User]).body(r#"{"name": "Ed"}"#))
        .add(M::DELETE, "/api/users/{id}", super::users::delete, Info::write(Who::Users).needs(&[User]))
        .add(M::GET, "/api/admin/roles", super::roles::list, Info::read(Who::SessionOrAdminKey))
        .add(M::POST, "/api/admin/roles", super::roles::create, Info::write(Who::Users).body(r#"{"slug": "writer", "name": "Writer", "abilities": {"content": "own", "schemas": false, "users": false}}"#))
        .add(M::PUT, "/api/admin/roles/{slug}", super::roles::update, Info::write(Who::Users).needs(&[Role]).body(r#"{"name": "Writer", "abilities": {"content": "own", "schemas": false, "users": false}}"#))
        .add(M::DELETE, "/api/admin/roles/{slug}", super::roles::delete, Info::write(Who::Users).needs(&[Role]))
        .finish()
}

fn parse<T: for<'de> Deserialize<'de>>(
    body: Result<Json<Value>, JsonRejection>,
) -> Result<T, ApiError> {
    serde_json::from_value(json_body(body)?).map_err(|e| ApiError::BadRequest(e.to_string()))
}

fn field(path: &str, message: &str) -> FieldError {
    FieldError {
        path: path.into(),
        message: message.into(),
    }
}

/// A new password must pass `check_password` for the account's `email`, and not be known
/// from a breach (`AuthState::refusal`).
pub(crate) async fn check_new_password(
    state: &AppState,
    path: &str,
    password: &str,
    email: &str,
) -> Result<(), ApiError> {
    match state.auth.refusal(password, email).await {
        Some(message) => Err(ApiError::Validation(vec![field(path, message)])),
        None => Ok(()),
    }
}

/// A user as the API shows `caller` them: their profile document, without the fields the
/// caller can't read, plus email and role, never the hash.
pub(crate) async fn user_json(
    state: &AppState,
    user_id: Uuid,
    caller: &Caller<'_>,
) -> Result<Value, ApiError> {
    let account = auth::account(&state.pool, user_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let users = auth::ensure_users_collection(&state.pool).await?;
    let doc = documents::get(&state.pool, users.id, user_id, DocCopy::Published).await?;
    let mut value = to_value(&doc)?;
    if let Value::Object(profile) = &mut value {
        strip_unreadable(users.schema.data(), profile, caller);
    }
    value["email"] = account.email.into();
    value["role"] = account.role.into();
    Ok(value)
}

async fn setup_needed(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    // The admin names this address when a write is refused as cross-site, before sign-in.
    Ok(Json(json!({
        "needed": !auth::has_accounts(&state.pool).await?,
        "publicUrl": super::principal::origin_of(&state.auth.config.public_url),
        "tokenRequired": true,
    })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupRequest {
    email: String,
    name: String,
    password: String,
    /// The setup token from the server's log or `tachyon setup-token`. Missing is refused as
    /// wrong is. No `Debug` on this struct, so it can't reach a log.
    #[serde(default)]
    token: String,
    /// Ignored, as a create's `id` is with `allow_id_on_create` off: setup never takes one.
    #[serde(default, rename = "id")]
    _id: Option<serde::de::IgnoredAny>,
}

async fn setup(
    State(state): State<AppState>,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let req: SetupRequest = parse(body)?;
    // Refuse early when setup has run, then a wrong token, before anything costs time or
    // calls out: the breach check, and hashing.
    if auth::has_accounts(&state.pool).await? {
        return Err(setup_done());
    }
    let stored = auth::setup_token_hash(&state.pool).await?;
    let token_hash = match &stored {
        Some(hash) if super::setup_token::matches(&req.token, hash) => hash.as_slice(),
        // A setup that won since the check above took its token with it.
        _ if auth::has_accounts(&state.pool).await? => return Err(setup_done()),
        _ => return Err(ApiError::setup_token()),
    };
    let email = req.email.trim();
    let mut errors = Vec::new();
    if !is_email(email) {
        errors.push(field("email", "expected an email address"));
    }
    if req.name.trim().is_empty() {
        errors.push(field("name", "is required"));
    }
    if !errors.is_empty() {
        return Err(ApiError::Validation(errors));
    }
    check_new_password(&state, "password", &req.password, email).await?;
    let hash = state.auth.hasher.hash(&req.password).await?;
    let users = auth::ensure_users_collection(&state.pool).await?;
    state.schemas.reload(&state.pool).await?;
    let new = NewAccount {
        email,
        name: req.name.trim(),
        password_hash: &hash,
        role: "admin",
    };
    let id = match auth::create_account(&state.pool, &users, &new, Some(token_hash)).await {
        Ok(id) => id,
        Err(DbError::Conflict(_)) => return Err(setup_done()),
        Err(e) => return Err(e.into()),
    };
    Ok((
        StatusCode::CREATED,
        Json(user_json(&state, id, &signed_in_as("admin")).await?),
    ))
}

fn setup_done() -> ApiError {
    ApiError::Conflict("Setup has already been done. Sign in instead.".into()).coded("setup_done")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LoginRequest {
    email: String,
    password: String,
    /// Also return the session token, for front ends that send `Authorization: Bearer`.
    #[serde(default)]
    bearer: bool,
}

fn wrong() -> ApiError {
    ApiError::Unauthorized("Email or password is wrong.".into())
}

/// Whether `password` is `account`'s, counted against its lockout like a login. False when
/// it's wrong or the account is locked; a locked account isn't checked, but spends a
/// check's time, so the answer takes as long either way. A 429 when `client` failed on too
/// many accounts.
pub(crate) async fn check_attempt(
    state: &AppState,
    account: &auth::Account,
    client: &Client,
    password: &str,
) -> Result<bool, ApiError> {
    let hasher = &state.auth.hasher;
    let limits = state.auth.config.limits();
    // The turn first, so an attempt turned away busy (429) isn't counted; each counted
    // attempt is still counted on its own before its check.
    let turn = hasher.turn().await?;
    // Held across the count on purpose: nothing holds a connection or transaction while
    // it waits for a turn, so the two can't deadlock.
    let counted = match auth::count_attempt(
        &state.pool,
        Some(account.user_id),
        &client.key,
        &limits,
    )
    .await?
    {
        Attempt::Counted(counted) => counted,
        Attempt::Locked => {
            hasher.dummy_in(turn).await;
            return Ok(false);
        }
        Attempt::ClientLocked(wait) => return Err(client_locked(wait)),
    };
    if !hasher
        .verify_in(turn, password, &account.password_hash)
        .await
    {
        return Ok(false);
    }
    auth::reset_failures(&state.pool, account.user_id, &client.key, &limits, counted).await?;
    Ok(true)
}

/// The same whichever account was tried, so it tells nobody anything about accounts.
fn client_locked(retry_after: u64) -> ApiError {
    ApiError::TooManyRequests {
        detail: "Too many wrong passwords from your network. Try again later.".into(),
        retry_after,
    }
}

fn session_cookie(token: &str, max_age: u64) -> HeaderValue {
    HeaderValue::from_str(&format!(
        "{SESSION_COOKIE}={token}; HttpOnly; Secure; SameSite=Strict; Path=/; Max-Age={max_age}"
    ))
    .expect("tokens are base64url")
}

async fn login(
    State(state): State<AppState>,
    client: Client,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Response, ApiError> {
    let req: LoginRequest = parse(body)?;
    let limits = state.auth.config.limits();
    // Every refusal takes about the same time and says the same thing, so nobody can learn
    // which emails have accounts or which accounts are locked.
    let Some(account) = auth::account_by_email(&state.pool, req.email.trim()).await? else {
        // The turn, the count (only the client's) and a check, as a known email costs.
        let turn = state.auth.hasher.turn().await?;
        if let Attempt::ClientLocked(wait) =
            auth::count_attempt(&state.pool, None, &client.key, &limits).await?
        {
            return Err(client_locked(wait));
        }
        state.auth.hasher.dummy_in(turn).await;
        return Err(wrong());
    };
    if !check_attempt(&state, &account, &client, &req.password).await? {
        return Err(wrong());
    }

    let token = new_session_token();
    let user_agent = headers.get(USER_AGENT).and_then(|v| v.to_str().ok());
    match auth::create_session(
        &state.pool,
        account.user_id,
        account.password_changed_at,
        &token_hash(&token),
        &limits,
        user_agent,
        Some(&client.ip.to_string()),
    )
    .await
    {
        // The password changed after it was checked: the old one no longer signs in. A
        // rehash by a login beside this one isn't a change.
        Err(tachyon_db::DbError::NotFound) => return Err(wrong()),
        r => r?,
    };
    // Made at an older Argon2 cost: redone at today's, so its checks cost what an unknown
    // email's dummy does. Until its first sign-in, a wrong password on it still costs the old.
    if state.auth.hasher.outdated(&account.password_hash) {
        rehash(&state, &account, &req.password).await;
    }
    let expires = OffsetDateTime::now_utc() + limits.absolute;
    let mut body = json!({
        "user": user_json(&state, account.user_id, &signed_in_as(&account.role)).await?,
        "exp": expires.format(&Rfc3339).map_err(|e| ApiError::Internal(e.to_string()))?,
    });
    if req.bearer {
        body["token"] = token.clone().into();
    }
    let mut response = Json(body).into_response();
    response.headers_mut().insert(
        SET_COOKIE,
        session_cookie(&token, limits.absolute.as_secs()),
    );
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

/// Hashes `password`, just checked against `account`'s hash, at today's cost and stores it.
/// Best-effort: a busy hasher or a failed store leaves the old hash, tried again next time.
async fn rehash(state: &AppState, account: &auth::Account, password: &str) {
    let stored = match state.auth.hasher.hash(password).await {
        Ok(hash) => auth::replace_hash(&state.pool, account.user_id, &account.password_hash, &hash)
            .await
            .map_err(ApiError::from),
        Err(e) => Err(e),
    };
    if let Err(error) = stored {
        tracing::warn!(?error, "couldn't rehash a password at today's cost");
    }
}

async fn logout(State(state): State<AppState>, principal: Principal) -> Result<Response, ApiError> {
    let Principal::User {
        identity, session, ..
    } = &principal
    else {
        // As the other session-only routes refuse: a key is someone, just not a session.
        return Err(match principal {
            Principal::Anonymous => ApiError::Unauthorized("Sign in first.".into()),
            Principal::Preview { .. } => super::principal::preview_refused(),
            Principal::Key { .. } | Principal::User { .. } => ApiError::Forbidden(
                "Sign out from a signed-in session, not with an API key.".into(),
            ),
        });
    };
    auth::revoke_session(&state.pool, identity.user_id, *session).await?;
    let mut response = StatusCode::NO_CONTENT.into_response();
    response
        .headers_mut()
        .insert(SET_COOKIE, session_cookie("", 0));
    Ok(response)
}

async fn me(State(state): State<AppState>, principal: Principal) -> Result<Json<Value>, ApiError> {
    let identity = principal.require()?;
    let mut value = user_json(&state, identity.user_id, &caller_of(&principal)).await?;
    // Only here: the admin compares them to notice a change to the caller's own role.
    value["abilities"] = json!(identity.abilities);
    Ok(Json(value))
}

async fn sessions(
    State(state): State<AppState>,
    principal: Principal,
) -> Result<Json<Value>, ApiError> {
    let identity = principal.require()?;
    let current = match &principal {
        Principal::User { session, .. } => Some(*session),
        _ => None,
    };
    let docs: Vec<Value> =
        auth::list_sessions(&state.pool, identity.user_id, &state.auth.config.limits())
            .await?
            .into_iter()
            .map(|s| {
                let mut v = json!(s);
                v["current"] = (Some(s.id) == current).into();
                v
            })
            .collect();
    Ok(Json(json!({ "docs": docs })))
}

async fn end_session(
    State(state): State<AppState>,
    principal: Principal,
    path: Result<Path<String>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let identity = principal.require()?;
    let Path(id) = path.map_err(|_| ApiError::NotFound)?;
    let id: Uuid = id.parse().map_err(|_| ApiError::NotFound)?;
    if auth::revoke_session(&state.pool, identity.user_id, id).await? {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotFound)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordChange {
    current: String,
    new: String,
}

/// Changing a password ends every other session and revokes every API key, so a stolen one
/// stops working.
async fn change_password(
    State(state): State<AppState>,
    principal: Principal,
    client: Client,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<StatusCode, ApiError> {
    let Principal::User {
        identity, session, ..
    } = &principal
    else {
        return Err(match principal {
            Principal::Anonymous => ApiError::Unauthorized("Sign in first.".into()),
            _ => ApiError::Forbidden(
                "Change a password from a signed-in session, not with an API key.".into(),
            ),
        });
    };
    let req: PasswordChange = parse(body)?;
    let account = auth::account(&state.pool, identity.user_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if !check_attempt(&state, &account, &client, &req.current).await? {
        return Err(
            ApiError::Forbidden("Your current password is wrong.".into()).coded("current_password"),
        );
    }
    check_new_password(&state, "new", &req.new, &account.email).await?;
    let hash = state.auth.hasher.hash(&req.new).await?;
    // Together, so a new password never stands with the old sessions or keys still live.
    // Their profile first, as a delete locks it: a delete mid-way wins, and no hash lands
    // on the wiped login.
    in_tx::<_, ApiError>(&state.pool, async |tx| {
        auth::lock_live_user(tx, identity.user_id).await?;
        auth::set_password(&mut *tx, identity.user_id, &hash).await?;
        auth::revoke_other_sessions(&mut *tx, identity.user_id, Some(*session)).await?;
        auth::revoke_api_keys(&mut *tx, identity.user_id).await?;
        Ok(End::Commit(()))
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    async fn state(pool: &sqlx::PgPool) -> AppState {
        AppState {
            limits: Default::default(),
            pool: pool.clone(),
            schemas: Arc::new(crate::schemas::Schemas::load(pool).await.unwrap()),
            auth: Arc::new(crate::auth::AuthState::new(Default::default()).unwrap()),
            inline_rows: crate::collections::INLINE_ROWS,
            media: Default::default(),
            live_preview: Default::default(),
            fetch: tachyon_media::fetch::SafeFetch::new(std::time::Duration::from_secs(1)).unwrap(),
            allow_id_on_create: false,
            trash_empty_after_days: 0,
            import: Default::default(),
            imports: Default::default(),
            export: Default::default(),
            streams: crate::export::Streams::new(1),
            admin: crate::admin::AdminState::unbuilt(),
        }
    }

    /// Signs in as a client at one address: whether it was let in, and the Argon2 runs it
    /// took. A refusal must be the one every refusal is.
    async fn tried(state: &AppState, email: &str, password: &str) -> (bool, usize) {
        let checks = || {
            state
                .auth
                .hasher
                .checks
                .load(std::sync::atomic::Ordering::Relaxed)
        };
        let ip: std::net::IpAddr = "203.0.113.1".parse().unwrap();
        let client = Client {
            key: ip.to_string(),
            ip,
            peer_trusted: false,
        };
        let body = json!({"email": email, "password": password});
        let before = checks();
        let res = login(
            State(state.clone()),
            client,
            HeaderMap::new(),
            Ok(Json(body)),
        )
        .await;
        if let Err(e) = &res {
            assert!(
                matches!(e, ApiError::Unauthorized(m) if m == "Email or password is wrong."),
                "{email}: {e:?}"
            );
        }
        (res.is_ok(), checks() - before)
    }

    async fn account_with(pool: &sqlx::PgPool, email: &str, password_hash: &str) {
        let users = auth::ensure_users_collection(pool).await.unwrap();
        let new = NewAccount {
            email,
            name: "A",
            password_hash,
            role: "editor",
        };
        auth::create_account(pool, &users, &new, None)
            .await
            .unwrap();
    }

    /// Every login pays for exactly one Argon2 run, never a hash on top: a wrong or right
    /// password a real check, an unknown email and a locked account a dummy one, which
    /// costs what a real one does (`the_dummy_hash_costs_what_a_real_one_does`). So none
    /// answers sooner than another and tells which emails have accounts. Counted, not
    /// timed, so a busy machine can't sway it. The one exception, a hash made at an older
    /// cost, is `an_old_cost_hash_is_redone_at_its_first_sign_in`.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn every_login_runs_one_argon2_check(pool: sqlx::PgPool) {
        let state = state(&pool).await;
        let hash = state
            .auth
            .hasher
            .hash("the right passphrase")
            .await
            .unwrap();
        for email in ["a@example.com", "b@example.com"] {
            account_with(&pool, email, &hash).await;
        }
        let tried = async |email: &str, password: &str| tried(&state, email, password).await;
        assert_eq!(
            tried("b@example.com", "the right passphrase").await,
            (true, 1)
        );
        assert_eq!(
            tried("nobody@example.com", "the right passphrase").await,
            (false, 1)
        );
        // The default lockout is five wrong passwords; the right one is refused after them.
        for _ in 0..5 {
            assert_eq!(
                tried("a@example.com", "not the passphrase").await,
                (false, 1)
            );
        }
        assert_eq!(
            tried("a@example.com", "the right passphrase").await,
            (false, 1),
            "locked"
        );
    }

    /// A hash made before the cost was raised is redone at today's cost when the right
    /// password signs in, and only then: a wrong one leaves it as it was.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn an_old_cost_hash_is_redone_at_its_first_sign_in(pool: sqlx::PgPool) {
        let state = state(&pool).await;
        let hasher = &state.auth.hasher;
        let old = super::super::password::Hasher::new(1024)
            .unwrap()
            .hash("the right passphrase")
            .await
            .unwrap();
        assert!(hasher.outdated(&old));
        account_with(&pool, "a@example.com", &old).await;
        let stored = async || {
            auth::account_by_email(&pool, "a@example.com")
                .await
                .unwrap()
                .unwrap()
                .password_hash
        };

        assert_eq!(
            tried(&state, "a@example.com", "not the passphrase").await,
            (false, 1)
        );
        assert_eq!(stored().await, old, "a wrong password rehashes nothing");

        // A second login read the old hash and checked it before the first rehashed it.
        let beside = auth::account_by_email(&pool, "a@example.com")
            .await
            .unwrap()
            .unwrap();
        let before = hasher.checks.load(std::sync::atomic::Ordering::Relaxed);
        let ip: std::net::IpAddr = "203.0.113.1".parse().unwrap();
        let client = Client {
            key: ip.to_string(),
            ip,
            peer_trusted: false,
        };
        let body =
            json!({"email": "a@example.com", "password": "the right passphrase", "bearer": true});
        let res = login(
            State(state.clone()),
            client,
            HeaderMap::new(),
            Ok(Json(body)),
        )
        .await
        .unwrap();
        assert_eq!(
            hasher.checks.load(std::sync::atomic::Ordering::Relaxed) - before,
            2,
            "the check, and the hash at today's cost"
        );
        let body = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let token: Value = serde_json::from_slice(&body).unwrap();
        let token = token["token"].as_str().unwrap();
        let new = stored().await;
        assert_ne!(new, old);
        let limits = state.auth.config.limits();
        assert!(
            auth::session_by_hash(&pool, &token_hash(token), &limits)
                .await
                .unwrap()
                .is_some(),
            "the session started on the old hash outlives its rehash"
        );
        // Its session starts after the rehash, which isn't a password change.
        auth::create_session(
            &pool,
            beside.user_id,
            beside.password_changed_at,
            b"beside",
            &limits,
            None,
            None,
        )
        .await
        .unwrap();
        assert!(!hasher.outdated(&new), "{new}");
        assert!(hasher.verify("the right passphrase", &new).await.unwrap());
        assert_eq!(
            tried(&state, "a@example.com", "the right passphrase").await,
            (true, 1),
            "then one check, like any other"
        );

        // A password changed between the check and the store wins.
        let user_id = auth::account_by_email(&pool, "a@example.com")
            .await
            .unwrap()
            .unwrap()
            .user_id;
        assert!(
            !auth::replace_hash(&pool, user_id, &old, "a stale rehash")
                .await
                .unwrap()
        );
        assert_eq!(stored().await, new);
    }

    /// A rehash that can't be done leaves the old hash for next time, and never fails the
    /// login it's part of: it has nothing to return.
    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn a_rehash_that_fails_leaves_the_old_hash(pool: sqlx::PgPool) {
        let state = state(&pool).await;
        let old = super::super::password::Hasher::new(1024)
            .unwrap()
            .hash("the right passphrase")
            .await
            .unwrap();
        account_with(&pool, "a@example.com", &old).await;
        let account = auth::account_by_email(&pool, "a@example.com")
            .await
            .unwrap()
            .unwrap();

        // The hasher busy: every turn taken, so the rehash is turned away.
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        let mut held = Vec::new();
        for _ in 0..cores {
            held.push(state.auth.hasher.turn().await.unwrap());
        }
        rehash(&state, &account, "the right passphrase").await;
        drop(held);

        // The store failing: a database that can't be reached.
        let unreachable = AppState {
            pool: sqlx::postgres::PgPoolOptions::new()
                .acquire_timeout(std::time::Duration::from_millis(500))
                .connect_lazy("postgres://nobody@127.0.0.1:9/nothing")
                .unwrap(),
            ..state.clone()
        };
        rehash(&unreachable, &account, "the right passphrase").await;

        let stored = auth::account_by_email(&pool, "a@example.com")
            .await
            .unwrap()
            .unwrap()
            .password_hash;
        assert_eq!(stored, old);
        assert_eq!(
            tried(&state, "a@example.com", "the right passphrase").await,
            (true, 2),
            "the next sign-in still gets in, and tries again"
        );
    }

    #[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
    async fn an_attempt_turned_away_busy_isnt_counted(pool: sqlx::PgPool) {
        let users = auth::ensure_users_collection(&pool).await.unwrap();
        let new = NewAccount {
            email: "a@example.com",
            name: "A",
            password_hash: "not a hash",
            role: "editor",
        };
        auth::create_account(&pool, &users, &new, None)
            .await
            .unwrap();
        let state = state(&pool).await;
        // Every turn taken, as by a flood of other checks.
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        let mut held = Vec::new();
        for _ in 0..cores {
            held.push(state.auth.hasher.turn().await.unwrap());
        }
        let account = auth::account_by_email(&pool, "a@example.com")
            .await
            .unwrap()
            .unwrap();
        for _ in 0..2 {
            let ip: std::net::IpAddr = "203.0.113.1".parse().unwrap();
            let client = Client {
                key: ip.to_string(),
                ip,
                peer_trusted: false,
            };
            let busy = check_attempt(&state, &account, &client, "a guess").await;
            assert!(matches!(busy, Err(ApiError::TooManyRequests { .. })));
        }
        let counted: i64 = sqlx::query_scalar("SELECT count(*) FROM login_failures")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(counted, 0);
    }
}
