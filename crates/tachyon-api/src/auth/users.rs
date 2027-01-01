//! `/api/users`: admin users. Profiles are documents in the `users` collection; email, role
//! and password live in their accounts and are changed here, never as document fields.

use std::collections::HashMap;

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use serde_json::{Map, Value};
use tachyon_core::access::{Caller, field_allows, lets_through_as_far};
use tachyon_core::auth::{Abilities, Action, Decision, check_password};
use tachyon_core::validate::Mode;
use tachyon_core::{FieldError, is_email, merged};
use tachyon_db::auth::{self, NewAccount};
use tachyon_db::documents::{self, Actor};
use tachyon_db::{DocCopy, End, in_tx};
use uuid::Uuid;

use super::client::Client;
use super::principal::Principal;
use super::routes::{check_attempt, check_new_password, user_json};
use super::{actor, authorize};
use crate::access::{Access, Reach, caller_of, hide_errors, refuse_fields, validate_as};
use crate::documents::{
    any_collection, delete_error, json_body, read_shaped, stale_in, unique_error,
};
use crate::params::{if_updated_at, read_params};
use crate::populate::{
    Held, Sent, Unseen, check_links, filtered_links, from_markdown, link_ids, link_targets,
    prepare, prepare_kept, vouched_links,
};
use crate::{ApiError, AppState};

pub(crate) use tachyon_db::auth::ACCOUNT_KEYS;

fn field(path: &str, message: &str) -> FieldError {
    FieldError {
        path: path.into(),
        message: message.into(),
    }
}

type Object = Map<String, Value>;

/// Splits a request body into account keys and the profile document.
fn split(body: Value) -> Result<(Object, Object), ApiError> {
    let Value::Object(mut profile) = body else {
        return Err(ApiError::Validation(vec![field(
            "",
            "expected a JSON object",
        )]));
    };
    let mut account = Map::new();
    for key in ACCOUNT_KEYS {
        if let Some(v) = profile.remove(*key) {
            account.insert((*key).to_owned(), v);
        }
    }
    Ok((account, profile))
}

fn text<'a>(account: &'a Map<String, Value>, key: &str) -> Result<Option<&'a str>, ApiError> {
    match account.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(ApiError::Validation(vec![field(key, "expected text")])),
    }
}

pub(crate) fn manages_users(principal: &Principal) -> bool {
    authorize(principal, Action::Users, "users").is_ok()
}

/// Whether the caller acts as an Admin, not just someone who manages users.
fn is_admin(principal: &Principal) -> bool {
    principal.identity().is_some_and(|i| i.role == "admin")
}

/// Whether `role`, and every account holding it, is within the caller's reach: always for
/// an Admin; for anyone else, when it isn't `admin`, they hold all it can do, and it's their
/// own role or every access rule lets their own role through at least as far. Abilities
/// don't show what a rule naming a role (or reading `$user.role`) opens to it. `mine` is
/// the caller's profile, from `my_profile`, as the other reach checks take it.
async fn within_reach(
    state: &AppState,
    principal: &Principal,
    role: &str,
    mine: &Map<String, Value>,
) -> Result<bool, ApiError> {
    if is_admin(principal) {
        return Ok(true);
    }
    let me = principal.require()?;
    if role == "admin" {
        return Ok(false);
    }
    let Some(abilities) = auth::role_abilities(&state.pool, role).await? else {
        return Ok(false);
    };
    if !me.abilities.covers(&abilities) {
        return Ok(false);
    }
    if role == me.role {
        return Ok(true);
    }
    // The caller as they are, profile and all, and as if they held `role`: a rule reading
    // `$user.role` sees each one's own.
    let as_user = |role: &str| {
        let mut u = mine.clone();
        u.insert("id".into(), me.user_id.to_string().into());
        u.insert("role".into(), role.into());
        u
    };
    let (my_user, their_user) = (as_user(&me.role), as_user(role));
    let mine = Caller {
        signed_in: true,
        admin: false,
        role: Some(&me.role),
        user: Some(&my_user),
    };
    let theirs = Caller {
        role: Some(role),
        user: Some(&their_user),
        ..mine
    };
    let lookup = |slug: &str| state.schemas.lookup(slug);
    // Collections and globals with their shared blocks filled in: every rule there is.
    Ok(state
        .schemas
        .all()
        .iter()
        .all(|c| lets_through_as_far(&c.schema, &mine, &theirs, &lookup)))
}

/// An account out of the caller's reach is an Admin's to change or delete: otherwise a new
/// password or email for it would be a way into it. Out of reach is a role out of reach
/// (`within_reach`), or a profile holding a rule-trusted value the caller's doesn't.
async fn guard_account(
    state: &AppState,
    principal: &Principal,
    account: &auth::Account,
    mine: &Map<String, Value>,
) -> Result<(), ApiError> {
    if is_admin(principal) {
        return Ok(());
    }
    let users = any_collection(state, auth::USERS)?;
    let theirs = profile_of(state, users.id, account.user_id).await?;
    guard_target(
        state,
        principal,
        account.user_id,
        &account.role,
        &theirs,
        mine,
    )
    .await
}

/// `guard_account` again inside `tx`, on the target's profile row and then its account
/// row, locked until the write commits: a role or team changed since the first look is
/// what's judged, so a reset can't race an Admin moving them out of reach.
async fn guard_locked(
    tx: &mut sqlx::PgConnection,
    state: &AppState,
    principal: &Principal,
    users: &tachyon_db::collections::Collection,
    id: Uuid,
    mine: &Map<String, Value>,
) -> Result<(), ApiError> {
    if is_admin(principal) {
        return Ok(());
    }
    let theirs = documents::lock_in(
        &mut *tx,
        users.id,
        users.schema_version,
        id,
        DocCopy::Published,
        None,
        None,
    )
    .await?;
    let role = auth::role_locked(&mut *tx, id).await?;
    guard_target(state, principal, id, &role, &theirs, mine).await
}

/// Refuses a caller who isn't an Admin an account (`user_id`, holding `role` and profile
/// `theirs`) out of their reach.
async fn guard_target(
    state: &AppState,
    principal: &Principal,
    user_id: Uuid,
    role: &str,
    theirs: &Map<String, Value>,
    mine: &Map<String, Value>,
) -> Result<(), ApiError> {
    let refused = || {
        ApiError::Forbidden(
            "Only an Admin can change or delete an account able to do more than yours.".into(),
        )
    };
    if !within_reach(state, principal, role, mine).await? {
        return Err(refused());
    }
    if is_admin(principal) {
        return Ok(());
    }
    let me = principal.require()?;
    let users = any_collection(state, auth::USERS)?;
    let trusted = rule_fields(&state.schemas, &users, &caller_of(principal));
    if trusted.is_empty() || user_id == me.user_id {
        return Ok(());
    }
    let null = Value::Null;
    if trusted
        .iter()
        .any(|name| !held(mine, name, theirs.get(name).unwrap_or(&null)))
    {
        return Err(refused());
    }
    Ok(())
}

/// Refuses a caller who isn't an Admin handing out what they don't hold themselves: the
/// admin role, or a role able to do more than theirs.
pub(crate) fn may_grant(
    principal: &Principal,
    role: &str,
    abilities: &Abilities,
) -> Result<(), ApiError> {
    let me = principal.require()?;
    if is_admin(principal) || (role != "admin" && me.abilities.covers(abilities)) {
        Ok(())
    } else {
        Err(ApiError::Forbidden(
            "Only an Admin can give out abilities you don't have yourself.".into(),
        ))
    }
}

/// Refuses a caller who isn't an Admin giving `account` (`None` for a new one) `role`:
/// one able to do more than theirs, any change to their own, or one access rules let
/// further than their own (`within_reach`).
async fn may_assign(
    state: &AppState,
    principal: &Principal,
    account: Option<&auth::Account>,
    role: &str,
    mine: &Map<String, Value>,
) -> Result<(), ApiError> {
    may_grant(principal, role, &known_role(state, role).await?)?;
    if is_admin(principal) {
        return Ok(());
    }
    let me = principal.require()?;
    if account.is_some_and(|a| a.user_id == me.user_id && a.role != role) {
        return Err(ApiError::Forbidden(
            "Only an Admin can change your own role.".into(),
        ));
    }
    // What `may_grant` lets through is out of reach only for a rule letting it further.
    if !within_reach(state, principal, role, mine).await? {
        return Err(ApiError::Forbidden(
            "Only an Admin can give out a role access rules let further than yours.".into(),
        ));
    }
    Ok(())
}

/// The profile fields an access rule reads as `$user.<name>`, other than those whose own
/// update rule lets `caller` change them (the schema author's choice): only an Admin sets
/// them freely (`refuse_rule_fields`) or reaches accounts holding any value (`guard_account`).
pub(crate) fn rule_fields(
    schemas: &crate::schemas::Schemas,
    users: &tachyon_db::collections::Collection,
    caller: &Caller,
) -> Vec<String> {
    let read = crate::access::profile_fields(schemas);
    users
        .schema
        .data()
        .iter()
        .filter(|f| read.contains(&f.name))
        .filter(|f| {
            let own_rule = f.access.as_ref().is_some_and(|a| a.update.is_some());
            !own_rule || !field_allows(f, Action::Update, caller)
        })
        .map(|f| f.name.clone())
        .collect()
}

/// The caller's stored profile, loaded once per request for the reach checks: empty for an
/// Admin, who passes them all, and when no rule reads a profile field.
async fn my_profile(
    state: &AppState,
    principal: &Principal,
) -> Result<Map<String, Value>, ApiError> {
    let Some(me) = principal.identity() else {
        return Ok(Map::new());
    };
    if is_admin(principal) || crate::access::profile_fields(&state.schemas).is_empty() {
        return Ok(Map::new());
    }
    let users = any_collection(state, auth::USERS)?;
    profile_of(state, users.id, me.user_id).await
}

/// The stored profile of user `id`, empty when there's none.
async fn profile_of(
    state: &AppState,
    users: Uuid,
    id: Uuid,
) -> Result<Map<String, Value>, ApiError> {
    match documents::get(&state.pool, users, id, DocCopy::Published).await {
        Ok(doc) => Ok(doc.data.0),
        Err(tachyon_db::DbError::NotFound) => Ok(Map::new()),
        Err(e) => Err(e.into()),
    }
}

/// Whether `value` for the rule-trusted field `name` is nothing (as a rule reads `null`,
/// `""` and `[]`), or exactly what `mine` (the caller's profile) holds. A list goes whole:
/// a shorter one can let more in, as a `not_in` rule does.
fn held(mine: &Map<String, Value>, name: &str, value: &Value) -> bool {
    let nothing = match value {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    };
    nothing || mine.get(name) == Some(value)
}

/// Refuses someone who isn't an Admin setting a profile field an access rule reads as
/// `$user.<name>` (the rule trusts it) to anything but what their own profile holds, or
/// nothing: a team lead may add people to their own team, never to another. A field whose
/// own update rule allows the caller (`refuse_fields` has checked it) is the schema
/// author's choice to let them.
async fn refuse_rule_fields(
    state: &AppState,
    principal: &Principal,
    users: &tachyon_db::collections::Collection,
    profile: &Value,
    mine: &Map<String, Value>,
) -> Result<(), ApiError> {
    if is_admin(principal) {
        return Ok(());
    }
    let sent: Vec<String> = rule_fields(&state.schemas, users, &caller_of(principal))
        .into_iter()
        .filter(|name| profile.get(name).is_some())
        .collect();
    if sent.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = sent
        .into_iter()
        .filter(|name| !held(mine, name, &profile[name]))
        .map(|name| format!("`{name}`"))
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    Err(ApiError::Forbidden(format!(
        "You don't have permission to write {}.",
        names.join(", ")
    )))
}

/// What these routes let the caller change, for `/api/access`: anything when they manage
/// users, otherwise only their own account (when acting as themselves), never create or
/// delete. Reading profiles is answered like content: they show wherever linked.
pub(crate) fn account_answers(principal: &Principal) -> Value {
    let all = manages_users(principal);
    let own: Value = match (all, principal.require()) {
        (true, _) => true.into(),
        (false, Ok(_)) => "conditional".into(),
        (false, Err(_)) => false.into(),
    };
    serde_json::json!({"create": all, "update": own, "delete": all})
}

/// Admins may act on anyone; everyone else only on themselves.
pub(crate) fn self_or_admin(principal: &Principal, id: Uuid) -> Result<(), ApiError> {
    let me = principal.require()?;
    if me.user_id == id || manages_users(principal) {
        Ok(())
    } else {
        Err(ApiError::Forbidden(
            "You can only see and change your own account.".into(),
        ))
    }
}

/// Adds each user's email and role to their profile documents.
async fn with_accounts(state: &AppState, docs: &mut [Value]) -> Result<(), ApiError> {
    let ids: Vec<Uuid> = docs
        .iter()
        .filter_map(|d| d.get("id")?.as_str()?.parse().ok())
        .collect();
    let found: HashMap<Uuid, (String, String)> = auth::emails_and_roles(&state.pool, &ids)
        .await?
        .into_iter()
        .map(|(id, email, role)| (id, (email, role)))
        .collect();
    for doc in docs {
        let id = doc
            .get("id")
            .and_then(Value::as_str)
            .and_then(|s| s.parse().ok());
        if let Some((email, role)) = id.and_then(|id: Uuid| found.get(&id)) {
            doc["email"] = email.clone().into();
            doc["role"] = role.clone().into();
        }
    }
    Ok(())
}

pub(crate) async fn list(
    State(state): State<AppState>,
    principal: Principal,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    // Only those who manage users list them: profiles read like content through links,
    // but the directory of accounts isn't content.
    authorize(&principal, Action::Users, "users")?;
    let users = any_collection(&state, auth::USERS)?;
    let access = Access::new(&state, principal, Reach::From(&users)).await?;
    let Json(mut body) = crate::documents::list_in(&state, &access, users, raw).await?;
    if let Some(Value::Array(docs)) = body.get_mut("docs") {
        with_accounts(&state, docs).await?;
    }
    Ok(Json(body))
}

/// A user's account and profile, read as the list reads each one: `depth`, `select`,
/// `format` and the rest of a single read's parameters apply as for any other document,
/// and so does the collection's read rule. Your own account you may always read.
pub(crate) async fn get(
    State(state): State<AppState>,
    principal: Principal,
    path: Result<Path<String>, PathRejection>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>, ApiError> {
    let id = user_id(path)?;
    self_or_admin(&principal, id)?;
    let own = principal.require()?.user_id == id;
    let users = any_collection(&state, auth::USERS)?;
    let access = Access::new(&state, principal, Reach::From(&users)).await?;
    if !own {
        access.permit(Action::Read, &users)?;
    }
    let p = read_params(raw.as_deref(), &users, &access)?;
    let account = auth::account(&state.pool, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let doc = if own {
        documents::get(&state.pool, users.id, id, DocCopy::Published).await?
    } else {
        access.read_one(&state.pool, &users, id).await?
    };
    let mut value = read_shaped(&state, &access, users, &doc, &p).await?;
    value["email"] = account.email.into();
    value["role"] = account.role.into();
    Ok(Json(value))
}

fn user_id(path: Result<Path<String>, PathRejection>) -> Result<Uuid, ApiError> {
    let Path(id) = path.map_err(|_| ApiError::NotFound)?;
    id.parse().map_err(|_| ApiError::NotFound)
}

/// What a role that exists may do, or a field error naming it.
async fn known_role(state: &AppState, role: &str) -> Result<Abilities, ApiError> {
    auth::role_abilities(&state.pool, role)
        .await?
        .ok_or_else(|| {
            ApiError::Validation(vec![field("role", &format!("there's no role `{role}`"))])
        })
}

pub(crate) async fn create(
    State(state): State<AppState>,
    principal: Principal,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let decision = authorize(&principal, Action::Users, "users")?;
    let mine = my_profile(&state, &principal).await?;
    let mut body = json_body(body)?;
    // A malformed id is told with the other field errors, below.
    let sent = crate::documents::sent_id(&state, &mut body);
    let (account, profile) = split(body)?;
    let email = text(&account, "email")?
        .unwrap_or_default()
        .trim()
        .to_owned();
    let password = text(&account, "password")?.unwrap_or_default().to_owned();
    let role = text(&account, "role")?.unwrap_or("viewer").to_owned();
    let mut errors = Vec::new();
    let sent = match sent {
        Ok(sent) => sent,
        Err(ApiError::Validation(more)) => {
            errors.extend(more);
            None
        }
        Err(e) => return Err(e),
    };
    if !is_email(&email) {
        errors.push(field("email", "expected an email address"));
    }
    if let Err(m) = check_password(&password, &email) {
        errors.push(field("password", m));
    }
    let users = any_collection(&state, auth::USERS)?;
    let caller = caller_of(&principal);
    let mut profile = Value::Object(profile);
    let access = Access::new(&state, principal.clone(), Reach::From(&users)).await?;
    let data = match from_markdown(None, &state, &access, &users, &mut profile, None).await {
        Err(ApiError::Validation(more)) => Err(more),
        Err(e) => return Err(e),
        // A new account replaces nothing, so nothing is unseen.
        Ok(_) => {
            refuse_fields(&users, &profile, Action::Create, &caller, None, Mode::Full)?;
            validate_as(&users, Mode::Full, &profile, None, &caller)
        }
    };
    if let Err(more) = &data {
        errors.extend(more.iter().cloned());
    }
    if !errors.is_empty() {
        let doc = merged(users.schema.data(), &profile, None);
        return Err(hide_errors(
            &users,
            ApiError::Validation(errors),
            &caller,
            Some(&doc),
        ));
    }
    // Judged on the profile as it'll be stored, defaults filled in: a default is handed
    // out as much as a value sent.
    if let Ok(doc) = &data {
        refuse_rule_fields(
            &state,
            &principal,
            &users,
            &Value::Object(doc.clone()),
            &mine,
        )
        .await?;
    }
    may_assign(&state, &principal, None, &role, &mine).await?;
    check_new_password(&state, "password", &password, &email).await?;
    let targets = link_targets(None, &state, &users).await?;
    let prepared = data
        .map_err(ApiError::Validation)
        .and_then(|data| prepare(&targets, &users, data, None))
        .map_err(|e| {
            let doc = merged(users.schema.data(), &profile, None);
            hide_errors(&users, e, &caller, Some(&doc))
        })?;
    // Links the profile holds must point at documents the caller can read and fit each
    // field's `filterOptions`, as a document's do.
    check_links(None, &state, &access, &users, &prepared, &Held::new()).await?;
    let hash = state.auth.hasher.hash(&password).await?;
    let new = NewAccount {
        email: &email,
        name: "",
        password_hash: &hash,
        role: &role,
    };
    let id = in_tx::<_, ApiError>(&state.pool, async |tx| {
        let id = auth::create_account_in(
            tx,
            &users,
            &new,
            &prepared,
            None,
            actor(&principal, decision).map(|a| a.id),
            sent,
        )
        .await
        .map_err(|e| match e {
            // Only the accounts row's email can clash this way.
            tachyon_db::DbError::Conflict(_) => ApiError::from(e).coded("email_taken"),
            e => hide_errors(&users, unique_error(&users, e.into()), &caller, None),
        })?;
        filtered_links(
            tx,
            &state,
            &access,
            &users,
            &prepared.data,
            Sent::All,
            &Held::new(),
            access.linked(),
        )
        .await?;
        Ok(End::Commit(id))
    })
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(user_json(&state, id, &caller_of(&principal)).await?),
    ))
}

pub(crate) async fn update(
    State(state): State<AppState>,
    principal: Principal,
    client: Client,
    path: Result<Path<String>, PathRejection>,
    headers: HeaderMap,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let id = user_id(path)?;
    self_or_admin(&principal, id)?;
    let seen = if_updated_at(&headers)?;
    let mine = my_profile(&state, &principal).await?;
    let admin = manages_users(&principal);
    let (account, profile) = split(json_body(body)?)?;
    let users = any_collection(&state, auth::USERS)?;
    let mut profile = Value::Object(profile);
    let caller = caller_of(&principal);
    // Which fields the patch writes depends on the block rows it replaces, so it's checked
    // against the stored profile, then again against the locked one.
    let (stored, unseen) = if profile.as_object().is_some_and(|p| !p.is_empty()) {
        let stored = documents::get(&state.pool, users.id, id, DocCopy::Published)
            .await?
            .data
            .0;
        let access = Access::new(&state, principal.clone(), Reach::From(&users)).await?;
        let unseen =
            from_markdown(None, &state, &access, &users, &mut profile, Some(&stored)).await?;
        refuse_fields(
            &users,
            &profile,
            Action::Update,
            &caller,
            Some(&unseen.seen(&users, &stored)),
            Mode::Full,
        )?;
        refuse_rule_fields(&state, &principal, &users, &profile, &mine).await?;
        (Some(stored), unseen)
    } else {
        (None, Unseen::default())
    };
    let current = auth::account(&state.pool, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    guard_account(&state, &principal, &current, &mine).await?;

    // Everything is checked before anything is written, then written in one transaction,
    // so a refused part leaves the whole account as it was.
    let role = text(&account, "role")?;
    if let Some(role) = role {
        if !admin {
            return Err(ApiError::Forbidden(
                "Only an Admin can change a role.".into(),
            ));
        }
        may_assign(&state, &principal, Some(&current), role, &mine).await?;
    }
    let email = text(&account, "email")?.map(str::trim);
    if let Some(email) = email {
        if !is_email(email) {
            return Err(ApiError::Validation(vec![field(
                "email",
                "expected an email address",
            )]));
        }
        if !admin {
            // Taking over an account starts with changing its email, so prove it's yours.
            let given = text(&account, "currentPassword")?;
            let confirmed = match given {
                Some(p) => check_attempt(&state, &current, &client, p).await?,
                None => false,
            };
            if !confirmed {
                return Err(ApiError::Forbidden(
                    "Confirm your current password (currentPassword) to change your email.".into(),
                )
                .coded("current_password"));
            }
            // The same rule `check_password` keeps, from the email's side.
            if given.is_some_and(|p| p.to_lowercase() == email.to_lowercase()) {
                return Err(ApiError::Validation(vec![field(
                    "email",
                    "a password can't be the account's email",
                )]));
            }
        }
    }
    let password_hash = match text(&account, "password")? {
        None => None,
        Some(password) => {
            if !admin {
                return Err(ApiError::Forbidden(
                    "Change your own password with POST /api/auth/password.".into(),
                ));
            }
            check_new_password(
                &state,
                "password",
                password,
                email.unwrap_or(&current.email),
            )
            .await?;
            let hash = state.auth.hasher.hash(password).await?;
            Some(hash)
        }
    };
    // An account-only change (role, email, password) leaves the profile alone.
    let profile_write = if let Some(stored) = stored {
        let targets = link_targets(None, &state, &users).await?;
        let (users, patch, caller, unseen) = (&users, &profile, &caller, &unseen);
        let apply = move |current: &Map<String, Value>| {
            refuse_fields(
                users,
                patch,
                Action::Update,
                caller,
                Some(&unseen.seen(users, current)),
                Mode::Full,
            )?;
            validate_as(users, Mode::Full, patch, Some(current), caller)
                .map_err(ApiError::Validation)
                .and_then(|data| prepare_kept(&targets, users, data, unseen, Some(current)))
                .map_err(|e| {
                    let doc = merged(users.schema.data(), patch, Some(current));
                    hide_errors(users, e, caller, Some(&doc))
                })
        };
        // Links the profile gains must point at documents the caller can read (all of
        // them, for an Admin editing someone else's).
        let access = Access::new(&state, principal.clone(), Reach::From(users)).await?;
        let (next, own) = apply(&stored)?;
        let own = own.as_ref().unwrap_or(&next);
        let vouched =
            check_links(None, &state, &access, users, own, &link_ids(users, &stored)).await?;
        Some((apply, vouched, access))
    } else {
        None
    };

    // The profile's row first, then the account's: the order a delete locks them in. Taken
    // for every caller, so an Admin's account-only change waits for a delete and then finds
    // no one, rather than landing on the wiped login or deadlocking with it.
    in_tx::<_, ApiError>(&state.pool, async |tx| {
        auth::lock_live_user(tx, id).await?;
        guard_locked(tx, &state, &principal, &users, id, &mine).await?;
        // Judged once the caller is known to reach this account, so it tells no one else a
        // thing. The profile's time is the account's `updatedAt`.
        match stale_in(tx, &users, id, DocCopy::Published, seen).await {
            Ok(false) => {}
            // No profile to hold a time: nothing the client saw can match.
            Ok(true) | Err(ApiError::NotFound) => return Err(ApiError::Stale),
            Err(e) => return Err(e),
        }
        if let Some((apply, vouched, access)) = &profile_write {
            let who = principal.identity().map(|i| Actor {
                id: i.user_id,
                own_only: false,
            });
            let mut filed_before = None;
            // The links the locked profile holds, for `filtered_links` to keep.
            let mut kept = Held::new();
            let doc = documents::update_in(
                tx,
                users.id,
                users.schema_version,
                id,
                DocCopy::Published,
                who,
                None,
                |current| {
                    filed_before = current.get("folder").cloned();
                    let (next, own) = apply(current)?;
                    let own = own.as_ref().unwrap_or(&next);
                    kept = link_ids(&users, current);
                    vouched_links(access, &users, own, &kept, vouched)?;
                    Ok(next)
                },
            )
            .await
            .map_err(|e| hide_errors(&users, unique_error(&users, e), &caller, None))?;
            let after = doc.data.0.get("folder");
            crate::folders::check_filed(
                tx,
                &users,
                id,
                DocCopy::Published,
                filed_before.as_ref(),
                after,
            )
            .await?;
            let sent = Sent::Keys(&profile);
            filtered_links(
                tx,
                &state,
                access,
                &users,
                &doc.data.0,
                sent,
                &kept,
                access.linked(),
            )
            .await?;
        }
        if let Some(role) = role {
            auth::set_role(tx, id, role).await?;
        }
        // A new email or password ends every other session of theirs; an Admin changing their
        // own keeps this one.
        let keep = match &principal {
            Principal::User {
                identity, session, ..
            } if identity.user_id == id => Some(*session),
            _ => None,
        };
        if let Some(email) = email {
            // A 409 here does tell the caller that another account has this address; only one
            // who has confirmed their own password (or an Admin) gets this far.
            auth::set_email(tx, id, email).await.map_err(|e| match e {
                tachyon_db::DbError::Conflict(_) => {
                    ApiError::Conflict("That email can't be used. Choose another.".into())
                        .coded("email_taken")
                }
                e => e.into(),
            })?;
            auth::revoke_other_sessions(&mut *tx, id, keep).await?;
        }
        if let Some(hash) = &password_hash {
            auth::set_password(&mut *tx, id, hash).await?;
            // Its keys are revoked too.
            auth::revoke_other_sessions(&mut *tx, id, keep).await?;
            auth::revoke_api_keys(&mut *tx, id).await?;
        }
        // The account's fields live outside the profile, so the profile's time is moved for
        // them too: the `updatedAt` every read gives then covers the whole account.
        if profile_write.is_none() && (role.is_some() || email.is_some() || password_hash.is_some())
        {
            documents::touch_in(tx, users.id, id).await?;
        }
        Ok(End::Commit(()))
    })
    .await?;
    Ok(Json(user_json(&state, id, &caller_of(&principal)).await?))
}

pub(crate) async fn delete(
    State(state): State<AppState>,
    principal: Principal,
    path: Result<Path<String>, PathRejection>,
) -> Result<StatusCode, ApiError> {
    let id = user_id(path)?;
    authorize(&principal, Action::Users, "users")?;
    let mine = my_profile(&state, &principal).await?;
    let account = auth::account(&state.pool, id).await?;
    if let Some(account) = &account {
        guard_account(&state, &principal, account, &mine).await?;
    }
    let users = any_collection(&state, auth::USERS)?;
    let who = actor(&principal, Decision::Allow);
    let access = Access::new(&state, principal.clone(), Reach::From(&users)).await?;
    in_tx::<_, ApiError>(&state.pool, async |tx| {
        if account.is_some() {
            guard_locked(tx, &state, &principal, &users, id, &mine).await?;
        }
        documents::delete_in(tx, users.id, id, who, None, DocCopy::Published)
            .await
            .map_err(|e| delete_error(&access, e))?;
        Ok(End::Commit(()))
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
