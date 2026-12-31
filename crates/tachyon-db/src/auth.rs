//! Accounts, sessions, API keys and roles. Users are documents in the `users` collection;
//! everything here is the credential side, which no document code path ever reads.

use std::collections::HashMap;
use std::time::Duration;

use serde_json::{Value, json};
use sqlx::types::Json;
use sqlx::{PgConnection, PgPool};
use tachyon_core::CollectionSchema;
use tachyon_core::auth::Abilities;
use time::OffsetDateTime;
use uuid::Uuid;

use crate::collections::{self, Collection};
use crate::{DEFAULT_TENANT, DbError, End, in_tx};

/// The slug of the system collection admin users live in.
pub const USERS: &str = "users";

/// Keys a user's account holds, which their profile can't use as field names.
pub const ACCOUNT_KEYS: &[&str] = &["email", "role", "password", "currentPassword"];

/// The password hash of a deleted user's account. It isn't a PHC string, so no password
/// check accepts it.
pub const DELETED_HASH: &str = "!deleted";

/// The users collection keeps a text `name` (setup and sign-in fill it), no profile field
/// may take a name its account uses, and it has no collection rules, which its fixed read
/// model wouldn't enforce.
pub fn check_users_schema(schema: &CollectionSchema) -> Result<(), tachyon_core::SchemaError> {
    use tachyon_core::{FieldKind, SchemaError};
    if schema.slug != USERS {
        return Ok(());
    }
    if schema
        .access
        .as_ref()
        .is_some_and(|a| *a != tachyon_core::access::CollectionAccess::default())
    {
        return Err(SchemaError::InvalidOption(
            "access: rules on users aren't enforced yet, so they can't be saved; rules on its fields are".into(),
        ));
    }
    if schema.versions.is_some() {
        return Err(SchemaError::InvalidOption(
            "versions: accounts change through their own routes, so users can't have versions or drafts".into(),
        ));
    }
    if let Some(f) = schema
        .data()
        .iter()
        .find(|f| ACCOUNT_KEYS.contains(&f.name.as_str()))
    {
        return Err(SchemaError::InvalidField {
            field: f.name.clone(),
            message: "users keep email, role and password in their account, so a field can't use that name".into(),
        }
        .at(schema.field_path(&f.name).unwrap_or_default()));
    }
    let named = schema.data().iter().any(|f| {
        f.name == "name"
            && f.virtual_path.is_none()
            && matches!(
                f.kind,
                FieldKind::Text {
                    has_many: false,
                    ..
                }
            )
    });
    if !named {
        return Err(SchemaError::InvalidField {
            field: "name".into(),
            message: "users need a text field called name, which setup and sign-in fill".into(),
        }
        .at("fields"));
    }
    Ok(())
}

/// Session lifetimes and lockout rules, from configuration.
#[derive(Debug, Clone)]
pub struct Limits {
    pub idle: Duration,
    pub absolute: Duration,
    pub attempts: i32,
    pub window: Duration,
    pub lockout: Duration,
}

pub struct NewAccount<'a> {
    pub email: &'a str,
    pub name: &'a str,
    pub password_hash: &'a str,
    pub role: &'a str,
}

#[derive(Debug, Clone)]
pub struct Account {
    pub user_id: Uuid,
    pub email: String,
    pub role: String,
    pub password_hash: String,
    /// Moved by every password change, and only by one: a rehash at today's cost leaves it.
    pub password_changed_at: OffsetDateTime,
}

/// Who a session or key belongs to, and what their role lets them do.
#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    pub user_id: Uuid,
    pub role: String,
    pub abilities: Abilities,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub id: Uuid,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub last_seen_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    pub expires_at: OffsetDateTime,
    pub user_agent: Option<String>,
    pub ip: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiKeyInfo {
    pub id: Uuid,
    pub name: String,
    pub prefix: String,
    pub scopes: Vec<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub expires_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339::option")]
    pub last_used_at: Option<OffsetDateTime>,
    #[serde(with = "time::serde::rfc3339")]
    pub created_at: OffsetDateTime,
}

/// A key found by its prefix: the hash to check the secret against, and its scopes.
#[derive(Debug, Clone)]
pub struct KeyRow {
    pub id: Uuid,
    pub secret_hash: Vec<u8>,
    pub scopes: Vec<String>,
}

/// What a preview token reaches: `scope` on one document. A global's `document_id` is its
/// collection's ID. A share link minted through a key carries the key and its scopes as
/// they are now; any other token has neither.
#[derive(Debug, Clone)]
pub struct PreviewToken {
    pub scope: PreviewScope,
    pub collection_id: Uuid,
    pub document_id: Uuid,
    pub api_key_id: Option<Uuid>,
    pub key_scopes: Option<Vec<String>>,
}

/// A preview token's kind: `read`, the site's GETs of the document; `populate`, live
/// preview of it; `share`, a link to its draft for someone with no account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewScope {
    Read,
    Populate,
    Share,
}

impl PreviewScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Populate => "populate",
            Self::Share => "share",
        }
    }

    /// The scope stored as `s`; none for any other, which the token then can't be used as.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "read" => Some(Self::Read),
            "populate" => Some(Self::Populate),
            "share" => Some(Self::Share),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Role {
    pub slug: String,
    pub name: String,
    pub builtin: bool,
    pub abilities: Abilities,
}

fn secs(d: Duration) -> f64 {
    d.as_secs_f64()
}

fn abilities(v: Value) -> Result<Abilities, DbError> {
    serde_json::from_value(v).map_err(|e| DbError::Sqlx(sqlx::Error::Decode(Box::new(e))))
}

/// The `users` collection, created the first time it's needed.
pub async fn ensure_users_collection(pool: &PgPool) -> Result<Collection, DbError> {
    match collections::get_by_slug(pool, USERS).await {
        Ok(c) => return Ok(c),
        Err(DbError::NotFound) => {}
        Err(e) => return Err(e),
    }
    let schema: CollectionSchema = serde_json::from_value(json!({
        "slug": USERS,
        "fields": [{"name": "name", "type": "text", "required": true}]
    }))
    .expect("the users schema is valid");
    match collections::create(pool, &schema).await {
        Ok(c) => Ok(c),
        // Another server got there first.
        Err(DbError::Conflict(_)) => collections::get_by_slug(pool, USERS).await,
        Err(e) => Err(e),
    }
}

/// Takes the one lock every setup attempt and token change shares, held to the end of `tx`,
/// then answers whether setup has run (`has_accounts`), as of after the lock.
async fn lock_setup(tx: &mut PgConnection) -> Result<bool, DbError> {
    // An arbitrary constant.
    sqlx::query!("SELECT pg_advisory_xact_lock(7311001)")
        .fetch_one(&mut *tx)
        .await?;
    has_accounts(&mut *tx).await
}

/// Stores `hash` as the setup token, unless one is stored already or setup has run: true when
/// this call stored it. Servers starting together store one between them, and one starting
/// while a setup commits waits for it on the setup lock, then stores nothing.
pub async fn insert_setup_token(pool: &PgPool, hash: &[u8]) -> Result<bool, DbError> {
    in_tx(pool, async |tx| {
        if lock_setup(tx).await? {
            return Ok(End::Commit(false));
        }
        let done = sqlx::query!(
            "INSERT INTO setup_tokens (hash) VALUES ($1) ON CONFLICT (id) DO NOTHING",
            hash,
        )
        .execute(&mut *tx)
        .await?;
        Ok(End::Commit(done.rows_affected() == 1))
    })
    .await
}

/// Stores `hash` as the setup token in place of any other; refused with `Conflict` once an
/// account exists.
pub async fn replace_setup_token(pool: &PgPool, hash: &[u8]) -> Result<(), DbError> {
    in_tx(pool, async |tx| {
        if lock_setup(tx).await? {
            return Err(DbError::Conflict("an account".into()));
        }
        sqlx::query!(
            r#"INSERT INTO setup_tokens (hash) VALUES ($1)
               ON CONFLICT (id) DO UPDATE SET hash = EXCLUDED.hash, created_at = now()"#,
            hash,
        )
        .execute(&mut *tx)
        .await?;
        Ok(End::Commit(()))
    })
    .await
}

/// The stored setup token's hash, if there is one.
pub async fn setup_token_hash(pool: &PgPool) -> Result<Option<Vec<u8>>, DbError> {
    Ok(
        sqlx::query_scalar!("SELECT hash FROM setup_tokens WHERE id = 1")
            .fetch_optional(pool)
            .await?,
    )
}

/// Whether setup has run: any account row, a deleted user's too. The one test of it, for
/// the setup route and its GET, the token's insert and replacement, and the setup lock.
/// A deleted user keeps their (wiped) row, so deleting every user doesn't reopen setup.
pub async fn has_accounts(db: impl sqlx::PgExecutor<'_>) -> Result<bool, DbError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM accounts WHERE tenant_id = $1) AS "any!""#,
        DEFAULT_TENANT,
    )
    .fetch_one(db)
    .await?)
}

/// Creates a user document and its account together. With `setup`, the setup token's hash,
/// only while no account exists and that token is stored: concurrent setups are serialised by
/// a lock, so exactly one wins, and it deletes the token.
pub async fn create_account(
    pool: &PgPool,
    users: &Collection,
    new: &NewAccount<'_>,
    setup: Option<&[u8]>,
) -> Result<Uuid, DbError> {
    // The profile holds a name when the users collection has that field.
    let profile = if users.schema.data().iter().any(|f| f.name == "name") {
        json!({ "name": new.name })
    } else {
        json!({})
    };
    let profile =
        crate::documents::Prepared::plain(profile.as_object().cloned().unwrap_or_default());
    create_account_with(pool, users, new, &profile, setup, None).await
}

/// `create_account` with a validated profile document (and the links it holds), recording
/// `actor` as its creator (or the new user themselves).
pub async fn create_account_with(
    pool: &PgPool,
    users: &Collection,
    new: &NewAccount<'_>,
    profile: &crate::documents::Prepared,
    setup: Option<&[u8]>,
    actor: Option<Uuid>,
) -> Result<Uuid, DbError> {
    in_tx(pool, async |tx| {
        let id = create_account_in(tx, users, new, profile, setup, actor, None).await?;
        Ok(End::Commit(id))
    })
    .await
}

/// `create_account_with` in the caller's transaction, which it leaves open, so the caller
/// can check what the profile links to before committing. `sent` is a client's id for the
/// user, refused with `IdTaken` when it's taken (`claim_client_id_in`).
pub async fn create_account_in(
    tx: &mut PgConnection,
    users: &Collection,
    new: &NewAccount<'_>,
    profile: &crate::documents::Prepared,
    setup: Option<&[u8]>,
    actor: Option<Uuid>,
    sent: Option<Uuid>,
) -> Result<Uuid, DbError> {
    if let Some(token_hash) = setup {
        if lock_setup(&mut *tx).await? {
            return Err(DbError::Conflict("an account".into()));
        }
        // The caller checked the token already; this catches one replaced since.
        let taken = sqlx::query!("DELETE FROM setup_tokens WHERE hash = $1", token_hash)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if taken == 0 {
            return Err(DbError::SetupToken);
        }
    }
    if let Some(id) = sent {
        crate::documents::check_client_id_in(&mut *tx, id).await?;
    }
    let id = sent.unwrap_or_else(Uuid::now_v7);
    let creator = actor.unwrap_or(id);
    sqlx::query!(
        r#"INSERT INTO documents (id, tenant_id, collection_id, status, published, published_at, created_by, updated_by)
           VALUES ($1, $2, $3, 'published', $4, now(), $5, $5)"#,
        id,
        DEFAULT_TENANT,
        users.id,
        sqlx::types::Json(&profile.data) as _,
        creator,
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| crate::documents::clash_is_taken(crate::map_unique(e)))?;
    if sent.is_some() {
        crate::documents::claim_client_id_in(&mut *tx, id).await?;
    }
    crate::documents::sync_relations(
        &mut *tx,
        id,
        crate::documents::DocCopy::Published,
        &profile.relations,
    )
    .await?;
    // A new account filed in a folder is a filing.
    if users.schema.folders && profile.data.get("folder").is_some_and(|f| !f.is_null()) {
        crate::folders::check_filed_in(&mut *tx, id, crate::documents::DocCopy::Published).await?;
    }
    sqlx::query!(
        "INSERT INTO accounts (user_id, tenant_id, email, password_hash, role) VALUES ($1, $2, $3, $4, $5)",
        id,
        DEFAULT_TENANT,
        new.email.to_lowercase(),
        new.password_hash,
        new.role,
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(ref db) if db.is_unique_violation() => {
            DbError::Conflict("an account with this email".into())
        }
        sqlx::Error::Database(ref db) if db.is_foreign_key_violation() => DbError::NotFound,
        e => e.into(),
    })?;
    Ok(id)
}

/// A live user's account by email, whatever its case.
pub async fn account_by_email(pool: &PgPool, email: &str) -> Result<Option<Account>, DbError> {
    Ok(sqlx::query_as!(
        Account,
        r#"SELECT a.user_id, a.email, a.role, a.password_hash, a.password_changed_at
           FROM accounts a JOIN documents d ON d.id = a.user_id
           WHERE a.tenant_id = $1 AND lower(a.email) = lower($2) AND d.deleted_at IS NULL"#,
        DEFAULT_TENANT,
        email,
    )
    .fetch_optional(pool)
    .await?)
}

pub async fn account(pool: &PgPool, user_id: Uuid) -> Result<Option<Account>, DbError> {
    Ok(sqlx::query_as!(
        Account,
        r#"SELECT a.user_id, a.email, a.role, a.password_hash, a.password_changed_at
           FROM accounts a JOIN documents d ON d.id = a.user_id
           WHERE a.tenant_id = $1 AND a.user_id = $2 AND d.deleted_at IS NULL"#,
        DEFAULT_TENANT,
        user_id,
    )
    .fetch_optional(pool)
    .await?)
}

/// The email and role of each of `ids` that has an account, for showing users in a list.
pub async fn emails_and_roles(
    pool: &PgPool,
    ids: &[Uuid],
) -> Result<Vec<(Uuid, String, String)>, DbError> {
    Ok(sqlx::query!(
        r#"SELECT a.user_id, a.email, a.role
           FROM accounts a JOIN documents d ON d.id = a.user_id AND d.deleted_at IS NULL
           WHERE a.tenant_id = $1 AND a.user_id = ANY($2)"#,
        DEFAULT_TENANT,
        ids,
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|r| (r.user_id, r.email, r.role))
    .collect())
}

/// The name of each of `ids` that is a user, and whether the account is a deleted
/// tombstone, for saying who made something. An empty name is `None`.
pub async fn user_names(
    pool: &PgPool,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, (Option<String>, bool)>, DbError> {
    Ok(sqlx::query!(
        r#"SELECT id, NULLIF(published ->> 'name', '') AS name,
                  deleted_at IS NOT NULL AS "gone!"
           FROM documents
           WHERE tenant_id = $1 AND id = ANY($2)
             AND collection_id = (SELECT id FROM collections WHERE tenant_id = $1 AND slug = $3)"#,
        DEFAULT_TENANT,
        ids,
        USERS,
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|r| (r.id, (r.name, r.gone)))
    .collect())
}

/// What counting a password attempt found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attempt {
    /// Counted: check the password, and if it's right, hand this to `reset_failures`.
    Counted(Counted),
    /// The account is locked, for this client or for everyone. Not to be checked, and
    /// counted only toward the client's total, as an unknown email is, so the client's
    /// 429 comes no sooner or later for an email that has an account.
    Locked,
    /// This client failed on too many accounts; it may try again after this many seconds.
    /// Neither counted nor to be checked.
    ClientLocked(u64),
}

/// Where a counted attempt landed: the window its client's and its account's totals were
/// in, so taking it back never takes a failure from a later window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counted {
    client_since: OffsetDateTime,
    /// `None` for an unknown email, which has no account total.
    account_since: Option<OffsetDateTime>,
}

/// The rows an attempt by `client` on `user_id` counts in, each with the failures that
/// lock it: the client on every account (nil user), the account from every client (empty
/// client), then the account from this client. Every attempt takes them in this order,
/// which is also their primary key's, so two attempts can't deadlock.
fn failure_rows(user_id: Option<Uuid>, client: &str, limits: &Limits) -> Vec<(Uuid, String, i32)> {
    let mut rows = vec![(
        Uuid::nil(),
        client.to_owned(),
        limits.attempts.saturating_mul(20),
    )];
    if let Some(id) = user_id {
        rows.push((id, String::new(), limits.attempts.saturating_mul(10)));
        rows.push((id, client.to_owned(), limits.attempts));
    }
    rows
}

/// Counts a password attempt by `client` (an IPv4 address or IPv6 /64, never empty) before
/// it's checked, so parallel tries can't all get a check in before the first failure lands.
/// Within the window, `limits.attempts` failures lock the account for that client, ten
/// times as many from every client lock it for everyone, and twenty times as many from one
/// client on any accounts lock that client out, each until `limits.lockout` has passed. An
/// unknown email (`None`) and an attempt on a locked account count only toward the
/// client's. A client with a live session on the account (by its recorded address, matched
/// as `client` is) isn't held back by the lock for everyone. The attempt that reaches a
/// limit is still checked, and a right password takes its count back (`reset_failures`).
pub async fn count_attempt(
    pool: &PgPool,
    user_id: Option<Uuid>,
    client: &str,
    limits: &Limits,
) -> Result<Attempt, DbError> {
    let rows = failure_rows(user_id, client, limits);
    let users: Vec<Uuid> = rows.iter().map(|r| r.0).collect();
    let clients: Vec<String> = rows.iter().map(|r| r.1.clone()).collect();
    let ceilings: Vec<i32> = rows.iter().map(|r| r.2).collect();
    in_tx(pool, async |tx| {
        // Takes each row in order, made if it's new, so concurrent attempts queue on them and
        // each sees the last's counts. An attempt the client is locked out of rolls back, so
        // it isn't counted anywhere.
        let found = sqlx::query!(
            r#"INSERT INTO login_failures AS f (user_id, client)
           SELECT user_id, client FROM unnest($1::uuid[], $2::text[])
                  WITH ORDINALITY AS t(user_id, client, n)
           ORDER BY n
           ON CONFLICT (user_id, client) DO UPDATE SET failures = f.failures
           RETURNING f.user_id, f.client,
                     COALESCE(f.locked_until > now(), false) AS "locked!",
                     ceil(extract(epoch FROM f.locked_until - now()))::bigint AS wait,
                     -- Whether this client has a live session on the account: one it got
                     -- with the right password, from the same address (or IPv6 /64).
                     COALESCE(f.client = '' AND EXISTS (
                       SELECT 1 FROM sessions s
                       WHERE s.user_id = f.user_id AND s.ip IS NOT NULL
                         AND s.expires_at > now()
                         AND s.last_seen_at > now() - make_interval(secs => $4)
                         AND s.ip <<= $3::text::cidr), false) AS "signed_in!""#,
            &users,
            &clients,
            client,
            secs(limits.idle),
        )
        .fetch_all(&mut *tx)
        .await?;
        if let Some(row) = found.iter().find(|r| r.locked && r.user_id.is_nil()) {
            let wait = row.wait.unwrap_or(1).max(1);
            return Ok(End::Rollback(Attempt::ClientLocked(wait as u64)));
        }
        // The account locked for everyone doesn't hold back a client the owner is signed in
        // from: that's how ten addresses would otherwise lock the owner out everywhere. Its
        // own failures still lock it, and it isn't counted on the locked total.
        let passed = |user: Uuid, client: &str| {
            found
                .iter()
                .any(|r| r.user_id == user && r.client == client && r.locked && r.signed_in)
        };
        let locked = found
            .iter()
            .any(|r| r.locked && !passed(r.user_id, &r.client));
        // Locked for the account: only the client's row, the first, is counted.
        let keep: Vec<usize> = (0..rows.len())
            .filter(|&i| i == 0 || (!locked && !passed(users[i], &clients[i])))
            .collect();
        let users: Vec<Uuid> = keep.iter().map(|&i| users[i]).collect();
        let ceilings: Vec<i32> = keep.iter().map(|&i| ceilings[i]).collect();
        let clients: Vec<String> = keep.iter().map(|&i| clients[i].clone()).collect();
        let counted = sqlx::query!(
            r#"UPDATE login_failures AS f SET
             failures = CASE WHEN f.first_failure_at > now() - make_interval(secs => $4)
                             THEN f.failures + 1 ELSE 1 END,
             first_failure_at = CASE WHEN f.first_failure_at > now() - make_interval(secs => $4)
                                     THEN f.first_failure_at ELSE now() END,
             locked_until = CASE WHEN (CASE WHEN f.first_failure_at > now() - make_interval(secs => $4)
                                            THEN f.failures + 1 ELSE 1 END) >= t.ceiling
                                 THEN now() + make_interval(secs => $5) ELSE f.locked_until END
           FROM unnest($1::uuid[], $2::text[], $3::int[]) AS t(user_id, client, ceiling)
           WHERE f.user_id = t.user_id AND f.client = t.client
           RETURNING f.user_id, f.client, f.first_failure_at"#,
            &users,
            &clients,
            &ceilings,
            secs(limits.window),
            secs(limits.lockout),
        )
        .fetch_all(&mut *tx)
        .await?;
        if locked {
            return Ok(End::Commit(Attempt::Locked));
        }
        let since = |user: Uuid, client: &str| {
            counted
                .iter()
                .find(|r| r.user_id == user && r.client == client)
                .map(|r| r.first_failure_at)
        };
        Ok(End::Commit(Attempt::Counted(Counted {
            client_since: since(Uuid::nil(), client).expect("the client's row is counted"),
            account_since: user_id.and_then(|id| since(id, "")),
        })))
    })
    .await
}

/// Deletes failure counts whose window and lock have both passed, `DEAD_SESSIONS_PER_RUN`
/// at a time until none are left: anyone can make them, from as many addresses as they
/// have, so a run has to keep up. Returns how many went.
pub async fn delete_old_failures(pool: &PgPool, limits: &Limits) -> Result<u64, DbError> {
    let mut gone = 0;
    loop {
        // A row an attempt holds is passed over, never waited on: the attempt takes its
        // rows in key order and this doesn't, so waiting could deadlock with it. The
        // condition again outside the limit keeps a row counted again meanwhile.
        let done = sqlx::query!(
            r#"DELETE FROM login_failures
               WHERE (user_id, client) IN (
                       SELECT user_id, client FROM login_failures
                       WHERE first_failure_at <= now() - make_interval(secs => $1)
                         AND (locked_until IS NULL OR locked_until <= now())
                       LIMIT $2
                       FOR UPDATE SKIP LOCKED)
                 AND first_failure_at <= now() - make_interval(secs => $1)
                 AND (locked_until IS NULL OR locked_until <= now())"#,
            secs(limits.window),
            DEAD_SESSIONS_PER_RUN,
        )
        .execute(pool)
        .await?
        .rows_affected();
        gone += done;
        if done < DEAD_SESSIONS_PER_RUN as u64 {
            return Ok(gone);
        }
    }
}

/// After a right password: takes the attempt's count back off the client's and the
/// account's totals, lifting a lock it set, and clears the account's failures from
/// `client`. Only failures count toward the totals, so a busy office behind one address
/// signing in all day is never locked out. A total whose window has rolled over since
/// `counted` is left alone: the attempt's count went with the old window.
pub async fn reset_failures(
    pool: &PgPool,
    user_id: Uuid,
    client: &str,
    limits: &Limits,
    counted: Counted,
) -> Result<(), DbError> {
    let [all, account, pair] = <[_; 3]>::try_from(failure_rows(Some(user_id), client, limits))
        .expect("three rows for an account");
    let windows = [Some(counted.client_since), counted.account_since];
    // One row a statement, outside a transaction, so this never holds a row while it waits
    // for another.
    for ((user_id, client, ceiling), since) in [all, account].into_iter().zip(windows) {
        let Some(since) = since else { continue };
        sqlx::query!(
            r#"UPDATE login_failures SET
                 failures = GREATEST(failures - 1, 0),
                 locked_until = CASE WHEN failures - 1 < $3 THEN NULL ELSE locked_until END
               WHERE user_id = $1 AND client = $2 AND first_failure_at = $4"#,
            user_id,
            client,
            ceiling,
            since,
        )
        .execute(pool)
        .await?;
    }
    sqlx::query!(
        "DELETE FROM login_failures WHERE user_id = $1 AND client = $2",
        pair.0,
        pair.1,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Deletes every failure count of account `user_id`: from each client and from everywhere,
/// so no lock of either kind is left on it. The counts of each client on every account (the
/// nil user's rows) stay: they're about whoever tried from there, not this account. Taken in
/// key order, as `count_attempt` takes them, so the two can't deadlock. Whether any of
/// them was a lock still in force, rather than only counting failures.
pub async fn clear_account_failures(
    db: impl sqlx::PgExecutor<'_>,
    user_id: Uuid,
) -> Result<bool, DbError> {
    Ok(sqlx::query_scalar!(
        r#"WITH gone AS (
             DELETE FROM login_failures WHERE (user_id, client) IN (
               SELECT user_id, client FROM login_failures
               WHERE user_id = $1 AND user_id <> '00000000-0000-0000-0000-000000000000'
               ORDER BY client FOR UPDATE)
             RETURNING locked_until)
           SELECT COALESCE(bool_or(locked_until > now()), false) AS "locked!" FROM gone"#,
        user_id,
    )
    .fetch_one(db)
    .await?)
}

/// How an account is locked out right now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LockState {
    /// Locked for every client (but those it's signed in from) until then.
    pub everyone_until: Option<OffsetDateTime>,
    /// Clients (an IPv4 address or IPv6 /64 each) it's locked for.
    pub addresses: i64,
}

/// A live user's account, as `list_accounts` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRow {
    pub user_id: Uuid,
    pub email: String,
    pub role: String,
    pub lock: LockState,
}

/// Every live user's account, or only those with `role`, by email, each with how it's
/// locked out right now.
pub async fn list_accounts(pool: &PgPool, role: Option<&str>) -> Result<Vec<AccountRow>, DbError> {
    Ok(sqlx::query!(
        r#"SELECT a.user_id, a.email, a.role, l.everyone_until, l.addresses AS "addresses!"
           FROM accounts a JOIN documents d ON d.id = a.user_id AND d.deleted_at IS NULL
           CROSS JOIN LATERAL (
             SELECT max(f.locked_until) FILTER (WHERE f.client = '') AS everyone_until,
                    count(*) FILTER (WHERE f.client <> '') AS addresses
             FROM login_failures f
             WHERE f.user_id = a.user_id AND f.locked_until > now()) l
           WHERE a.tenant_id = $1 AND ($2::text IS NULL OR a.role = $2)
           ORDER BY a.email"#,
        DEFAULT_TENANT,
        role,
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|r| AccountRow {
        user_id: r.user_id,
        email: r.email,
        role: r.role,
        lock: LockState {
            everyone_until: r.everyone_until,
            addresses: r.addresses,
        },
    })
    .collect())
}

/// What `host_set_password` did: sessions ended, whether a lockout was cleared, and the
/// API keys that were live: revoked, unless the host kept them.
#[derive(Debug)]
pub struct HostReset {
    pub sessions: u64,
    pub was_locked: bool,
    pub keys: i64,
}

/// `tachyon users set-password`'s change, in one transaction: `hash` becomes `user_id`'s
/// password, their lockout clears, every session of theirs ends and, unless `keep_keys`,
/// every API key, with the host's audit row (`user.password_set`, carrying `detail` and
/// `keys_revoked`).
pub async fn host_set_password(
    pool: &PgPool,
    user_id: Uuid,
    hash: &str,
    keep_keys: bool,
    mut detail: serde_json::Map<String, Value>,
) -> Result<HostReset, DbError> {
    in_tx(pool, async |tx| {
        lock_live_user(tx, user_id).await?;
        set_password(&mut *tx, user_id, hash).await?;
        let was_locked = clear_account_failures(&mut *tx, user_id).await?;
        let sessions = revoke_all_sessions(&mut *tx, user_id).await?;
        let keys = live_key_count(&mut *tx, user_id).await?;
        if !keep_keys {
            revoke_api_keys(&mut *tx, user_id).await?;
        }
        detail.insert(
            "keys_revoked".into(),
            (if keep_keys { 0 } else { keys }).into(),
        );
        let entry = crate::audit::Entry {
            actor: crate::audit::Actor::Host,
            action: "user.password_set",
            subject: Some(("user", user_id)),
            client: None,
            detail: Value::Object(detail),
        };
        crate::audit::write(tx, &entry).await?;
        Ok(End::Commit(HostReset {
            sessions,
            was_locked,
            keys,
        }))
    })
    .await
}

/// API keys of `user_id`'s that still work: not revoked, not expired.
pub async fn live_key_count(db: impl sqlx::PgExecutor<'_>, user_id: Uuid) -> Result<i64, DbError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM api_keys
           WHERE user_id = $1 AND revoked_at IS NULL
             AND (expires_at IS NULL OR expires_at > now())"#,
        user_id,
    )
    .fetch_one(db)
    .await?)
}

pub async fn set_password(
    db: impl sqlx::PgExecutor<'_>,
    user_id: Uuid,
    hash: &str,
) -> Result<(), DbError> {
    sqlx::query!(
        // Strictly later than the last change, even within one clock tick, so a session
        // started against the old password can always tell.
        "UPDATE accounts SET password_hash = $2,
           password_changed_at = greatest(now(), password_changed_at + interval '1 microsecond')
         WHERE user_id = $1",
        user_id,
        hash,
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Stores `new`, the same password hashed at today's cost, only while the account's hash is
/// still `old`: a password change committed since wins. Not a change, so nothing else moves.
/// Whether it was stored.
pub async fn replace_hash(
    pool: &PgPool,
    user_id: Uuid,
    old: &str,
    new: &str,
) -> Result<bool, DbError> {
    let done = sqlx::query!(
        "UPDATE accounts SET password_hash = $3 WHERE user_id = $1 AND password_hash = $2",
        user_id,
        old,
        new,
    )
    .execute(pool)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// Locks live user `user_id`'s profile document until `conn`'s transaction ends, or
/// `NotFound` once it's deleted. Taken before any write to their account: a delete locks the
/// document and then the account, so the same order can neither deadlock with one nor land
/// after it on the wiped login. Key-share, so it blocks only a delete, not a save.
pub async fn lock_live_user(conn: &mut PgConnection, user_id: Uuid) -> Result<(), DbError> {
    sqlx::query_scalar!(
        r#"SELECT 1 AS "one!" FROM documents
           WHERE tenant_id = $1 AND id = $2 AND deleted_at IS NULL
           FOR KEY SHARE"#,
        DEFAULT_TENANT,
        user_id,
    )
    .fetch_optional(conn)
    .await?
    .ok_or(DbError::NotFound)?;
    Ok(())
}

/// Changes a user's email and deletes their share links, as a new email ends their other
/// sessions: whoever had the account before mustn't keep a way to show its drafts.
pub async fn set_email(conn: &mut PgConnection, user_id: Uuid, email: &str) -> Result<(), DbError> {
    sqlx::query!(
        "UPDATE accounts SET email = $2 WHERE user_id = $1",
        user_id,
        email.to_lowercase(),
    )
    .execute(&mut *conn)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(ref db) if db.is_unique_violation() => {
            DbError::Conflict("an account with this email".into())
        }
        e => e.into(),
    })?;
    delete_user_shares(conn, user_id).await
}

/// Deletes every share link `user_id` minted. Its own statement after the change to their
/// account row, so it sees a mint that committed while that change waited on the lock.
async fn delete_user_shares(conn: &mut PgConnection, user_id: Uuid) -> Result<(), DbError> {
    sqlx::query!(
        "DELETE FROM preview_tokens WHERE user_id = $1 AND scope = 'share'",
        user_id
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Starts a session, only while the account's password is still the one just checked, read
/// with `password_changed_at`: a change committed since then (which ends every session)
/// wins, and `NotFound` says so. A rehash at today's cost isn't a change and doesn't count.
/// The account row is share-locked, so a change mid-way waits or is seen.
pub async fn create_session(
    pool: &PgPool,
    user_id: Uuid,
    password_changed_at: OffsetDateTime,
    token_hash: &[u8],
    limits: &Limits,
    user_agent: Option<&str>,
    ip: Option<&str>,
) -> Result<Uuid, DbError> {
    let id = Uuid::now_v7();
    let user_agent = user_agent.map(|ua| ua.chars().take(256).collect::<String>());
    let made = sqlx::query!(
        r#"INSERT INTO sessions (id, tenant_id, user_id, token_hash, expires_at, user_agent, ip)
           SELECT $1, $2, user_id, $4, now() + make_interval(secs => $5), $6, $7::text::inet
           FROM accounts WHERE tenant_id = $2 AND user_id = $3 AND password_changed_at = $8
           FOR SHARE"#,
        id,
        DEFAULT_TENANT,
        user_id,
        token_hash,
        secs(limits.absolute),
        user_agent,
        ip,
        password_changed_at,
    )
    .execute(pool)
    .await?;
    if made.rows_affected() == 0 {
        return Err(DbError::NotFound);
    }
    Ok(id)
}

/// A live, unexpired session by its token's hash, and who it belongs to. Notes the use at
/// most once a minute, which is what the idle timeout counts from.
pub async fn session_by_hash(
    pool: &PgPool,
    token_hash: &[u8],
    limits: &Limits,
) -> Result<Option<(Uuid, Identity)>, DbError> {
    let Some(row) = sqlx::query!(
        r#"SELECT s.id, s.user_id, a.role, r.abilities,
                  (s.last_seen_at < now() - interval '1 minute') AS "stale!"
           FROM sessions s
           JOIN accounts a ON a.user_id = s.user_id
           JOIN roles r ON r.tenant_id = a.tenant_id AND r.slug = a.role
           JOIN documents d ON d.id = s.user_id AND d.deleted_at IS NULL
           WHERE s.token_hash = $1 AND s.tenant_id = $2 AND s.expires_at > now()
             AND s.last_seen_at > now() - make_interval(secs => $3)"#,
        token_hash,
        DEFAULT_TENANT,
        secs(limits.idle),
    )
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    if row.stale {
        sqlx::query!(
            "UPDATE sessions SET last_seen_at = now() WHERE id = $1",
            row.id
        )
        .execute(pool)
        .await?;
    }
    let identity = Identity {
        user_id: row.user_id,
        role: row.role,
        abilities: abilities(row.abilities)?,
    };
    Ok(Some((row.id, identity)))
}

/// Ends one of a user's sessions. False when it isn't theirs or doesn't exist.
pub async fn revoke_session(pool: &PgPool, user_id: Uuid, id: Uuid) -> Result<bool, DbError> {
    let done = sqlx::query!(
        "DELETE FROM sessions WHERE id = $1 AND user_id = $2",
        id,
        user_id
    )
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Ends every session of a user except `keep`.
pub async fn revoke_other_sessions(
    db: impl sqlx::PgExecutor<'_>,
    user_id: Uuid,
    keep: Option<Uuid>,
) -> Result<(), DbError> {
    sqlx::query!(
        "DELETE FROM sessions WHERE user_id = $1 AND ($2::uuid IS NULL OR id <> $2)",
        user_id,
        keep,
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Ends every session of a user. Returns how many.
pub async fn revoke_all_sessions(
    db: impl sqlx::PgExecutor<'_>,
    user_id: Uuid,
) -> Result<u64, DbError> {
    Ok(
        sqlx::query!("DELETE FROM sessions WHERE user_id = $1", user_id)
            .execute(db)
            .await?
            .rows_affected(),
    )
}

/// Revokes every API key of a user, and deletes their preview tokens.
pub async fn revoke_api_keys(db: impl sqlx::PgExecutor<'_>, user_id: Uuid) -> Result<(), DbError> {
    sqlx::query!(
        r#"WITH tokens AS (DELETE FROM preview_tokens WHERE user_id = $1)
           UPDATE api_keys SET revoked_at = now() WHERE user_id = $1 AND revoked_at IS NULL"#,
        user_id,
    )
    .execute(db)
    .await?;
    Ok(())
}

/// The most ended sessions one `delete_dead_sessions` removes, so a backlog clears over a
/// few runs instead of in one long delete.
pub const DEAD_SESSIONS_PER_RUN: i64 = 10_000;

/// Deletes sessions that can no longer work: past their end, or idle too long. Returns how
/// many went.
pub async fn delete_dead_sessions(pool: &PgPool, limits: &Limits) -> Result<u64, DbError> {
    let done = sqlx::query!(
        r#"DELETE FROM sessions WHERE id IN (
             SELECT id FROM sessions
             WHERE expires_at <= now() OR last_seen_at <= now() - make_interval(secs => $1)
             LIMIT $2)"#,
        secs(limits.idle),
        DEAD_SESSIONS_PER_RUN,
    )
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}

/// Deletes preview tokens past their end, `DEAD_SESSIONS_PER_RUN` at a time until none
/// are left, since minting them is cheap enough to outpace one batch an hour. Returns how
/// many went.
pub async fn delete_expired_preview_tokens(pool: &PgPool) -> Result<u64, DbError> {
    let mut gone = 0;
    loop {
        // A row a mint holds is passed over, never waited on: the mint takes its session's
        // rows in index order and this doesn't, so waiting could deadlock with it.
        let done = sqlx::query!(
            r#"DELETE FROM preview_tokens
               WHERE id IN (
                       SELECT id FROM preview_tokens WHERE expires_at <= now() LIMIT $1
                       FOR UPDATE SKIP LOCKED)
                 AND expires_at <= now()"#,
            DEAD_SESSIONS_PER_RUN,
        )
        .execute(pool)
        .await?
        .rows_affected();
        gone += done;
        if done < DEAD_SESSIONS_PER_RUN as u64 {
            return Ok(gone);
        }
    }
}

/// A user's sessions that still work: not past their end, and not idle too long.
pub async fn list_sessions(
    pool: &PgPool,
    user_id: Uuid,
    limits: &Limits,
) -> Result<Vec<SessionInfo>, DbError> {
    Ok(sqlx::query_as!(
        SessionInfo,
        r#"SELECT id, created_at, last_seen_at, expires_at, user_agent, host(ip) AS ip
           FROM sessions WHERE user_id = $1 AND expires_at > now()
             AND last_seen_at > now() - make_interval(secs => $2)
           ORDER BY last_seen_at DESC"#,
        user_id,
        secs(limits.idle),
    )
    .fetch_all(pool)
    .await?)
}

/// Locks the Admin accounts and refuses a change that would leave none: `new_role` is the
/// role `user_id` is moving to, or `None` when the account is going away.
pub(crate) async fn guard_last_admin(
    conn: &mut PgConnection,
    user_id: Uuid,
    new_role: Option<&str>,
) -> Result<(), DbError> {
    let admins = sqlx::query_scalar!(
        r#"SELECT a.user_id FROM accounts a JOIN documents d ON d.id = a.user_id
           WHERE a.tenant_id = $1 AND a.role = 'admin' AND d.deleted_at IS NULL
           FOR UPDATE OF a"#,
        DEFAULT_TENANT,
    )
    .fetch_all(&mut *conn)
    .await?;
    let leaving = admins.contains(&user_id) && new_role != Some("admin");
    if leaving && admins.len() <= 1 {
        return Err(DbError::Refused(
            "This is the last Admin. Make someone else an Admin first.".into(),
        ));
    }
    Ok(())
}

/// When the document being deleted is a user: keeps the last Admin, wipes their login, and
/// ends their sessions and API keys. Runs inside the delete's transaction. Other documents
/// pass straight through.
pub(crate) async fn before_removing(conn: &mut PgConnection, id: Uuid) -> Result<(), DbError> {
    let is_account = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM accounts WHERE user_id = $1) AS "is!""#,
        id,
    )
    .fetch_one(&mut *conn)
    .await?;
    if !is_account {
        return Ok(());
    }
    guard_last_admin(conn, id, None).await?;
    wipe_login(conn, id).await?;
    sqlx::query!("DELETE FROM sessions WHERE user_id = $1", id)
        .execute(&mut *conn)
        .await?;
    revoke_api_keys(&mut *conn, id).await
}

/// Frees a deleted user's email for a new account and leaves a hash no password matches.
/// Nothing keeps the old ones, so a restore must ask for both again.
async fn wipe_login(conn: &mut PgConnection, user_id: Uuid) -> Result<(), DbError> {
    sqlx::query!(
        // The hash's time moves as a change's does, so a sign-in that checked the password
        // just before starts no session.
        "UPDATE accounts SET email = 'deleted:' || user_id, password_hash = $2,
           password_changed_at = greatest(now(), password_changed_at + interval '1 microsecond')
         WHERE user_id = $1",
        user_id,
        DELETED_HASH,
    )
    .execute(conn)
    .await?;
    Ok(())
}

/// Wipes the logins of users an older server deleted and left alone. It runs the
/// migration's own statement, whose `!deleted` literal a test in `tests/auth.rs` checks
/// against [`DELETED_HASH`]. Returns how many were wiped.
pub async fn wipe_deleted_logins(db: impl sqlx::PgExecutor<'_>) -> Result<u64, DbError> {
    Ok(sqlx::raw_sql(include_str!(
        "../migrations/20261223000000_deleted_logins.sql"
    ))
    .execute(db)
    .await?
    .rows_affected())
}

/// The role of account `user_id`, its row locked until `conn`'s transaction ends, so the
/// role judged is the one the transaction's changes land on.
pub async fn role_locked(conn: &mut PgConnection, user_id: Uuid) -> Result<String, DbError> {
    sqlx::query_scalar!(
        "SELECT role FROM accounts WHERE tenant_id = $1 AND user_id = $2 FOR UPDATE",
        DEFAULT_TENANT,
        user_id,
    )
    .fetch_optional(conn)
    .await?
    .ok_or(DbError::NotFound)
}

/// Changes a user's role, never leaving the install without an Admin, and deletes their
/// share links when the role differs, so no link reads with rights its minter didn't
/// share it under. Run it in a transaction, so the check and the change hold together.
pub async fn set_role(conn: &mut PgConnection, user_id: Uuid, role: &str) -> Result<(), DbError> {
    guard_last_admin(&mut *conn, user_id, Some(role)).await?;
    let old = role_locked(&mut *conn, user_id).await?;
    let done = sqlx::query!(
        "UPDATE accounts SET role = $2 WHERE user_id = $1",
        user_id,
        role
    )
    .execute(&mut *conn)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(ref db) if db.is_foreign_key_violation() => DbError::NotFound,
        e => e.into(),
    })?;
    if done.rows_affected() == 0 {
        return Err(DbError::NotFound);
    }
    if old != role {
        delete_user_shares(conn, user_id).await?;
    }
    Ok(())
}

pub async fn count_admins(pool: &PgPool) -> Result<i64, DbError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM accounts a JOIN documents d ON d.id = a.user_id
           WHERE a.tenant_id = $1 AND a.role = 'admin' AND d.deleted_at IS NULL"#,
        DEFAULT_TENANT,
    )
    .fetch_one(pool)
    .await?)
}

pub async fn roles_list(pool: &PgPool) -> Result<Vec<Role>, DbError> {
    sqlx::query!(
        "SELECT slug, name, builtin, abilities FROM roles WHERE tenant_id = $1 ORDER BY builtin DESC, slug",
        DEFAULT_TENANT,
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|r| {
        Ok(Role {
            slug: r.slug,
            name: r.name,
            builtin: r.builtin,
            abilities: abilities(r.abilities)?,
        })
    })
    .collect()
}

/// How many live accounts hold each role, by slug. Roles nobody holds are absent. Deleted
/// users don't count, as in `guard_last_admin` and `role_delete`.
pub async fn role_holders(pool: &PgPool) -> Result<HashMap<String, i64>, DbError> {
    Ok(sqlx::query!(
        r#"SELECT a.role, count(*) AS "holders!" FROM accounts a JOIN documents d ON d.id = a.user_id
           WHERE a.tenant_id = $1 AND d.deleted_at IS NULL GROUP BY a.role"#,
        DEFAULT_TENANT,
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|r| (r.role, r.holders))
    .collect())
}

/// Adds a custom role. A slug that's taken, by a built-in role or a custom one, is a
/// conflict: a create never changes a role that exists.
pub async fn role_create(
    pool: &PgPool,
    slug: &str,
    name: &str,
    abilities: &Abilities,
) -> Result<(), DbError> {
    let value = serde_json::to_value(abilities).expect("abilities serialize");
    let done = sqlx::query!(
        r#"INSERT INTO roles (tenant_id, slug, name, abilities) VALUES ($1, $2, $3, $4)
           ON CONFLICT (tenant_id, slug) DO NOTHING"#,
        DEFAULT_TENANT,
        slug,
        name,
        value,
    )
    .execute(pool)
    .await?;
    if done.rows_affected() == 0 {
        return Err(DbError::Conflict(format!("role `{slug}`")));
    }
    Ok(())
}

/// Locks the custom role `slug` for a change the caller judged against `checked`, its
/// abilities when the caller looked. Missing is not found, built in is refused, and abilities
/// changed since then are stale: the caller's judgement no longer holds.
async fn lock_custom_role(
    conn: &mut PgConnection,
    slug: &str,
    checked: &Abilities,
) -> Result<(), DbError> {
    let row = sqlx::query!(
        "SELECT builtin, abilities FROM roles WHERE tenant_id = $1 AND slug = $2 FOR UPDATE",
        DEFAULT_TENANT,
        slug,
    )
    .fetch_optional(conn)
    .await?
    .ok_or(DbError::NotFound)?;
    if row.builtin {
        return Err(DbError::Refused(format!(
            "`{slug}` is a built-in role and can't be changed or removed."
        )));
    }
    if abilities(row.abilities)? != *checked {
        return Err(DbError::Stale {
            label: format!("The role `{slug}`"),
        });
    }
    Ok(())
}

/// Changes a custom role whose abilities are still `checked`. Built-in roles can't be
/// changed, and a role that's gone, even one deleted since the caller looked, stays gone.
pub async fn role_update(
    pool: &PgPool,
    slug: &str,
    name: &str,
    abilities: &Abilities,
    checked: &Abilities,
) -> Result<(), DbError> {
    let value = serde_json::to_value(abilities).expect("abilities serialize");
    in_tx(pool, async |tx| {
        lock_custom_role(tx, slug, checked).await?;
        sqlx::query!(
            "UPDATE roles SET name = $3, abilities = $4 WHERE tenant_id = $1 AND slug = $2",
            DEFAULT_TENANT,
            slug,
            name,
            value,
        )
        .execute(&mut *tx)
        .await?;
        Ok(End::Commit(()))
    })
    .await
}

/// Taken inside the transaction by a role delete, and by a schema save from its role check to
/// its commit, so a stored rule can never name a role that's gone.
pub(crate) async fn lock_rule_roles(conn: &mut PgConnection) -> Result<(), DbError> {
    // An arbitrary constant: the one lock every role delete and rule save shares.
    sqlx::query!("SELECT pg_advisory_xact_lock(7311002)")
        .fetch_one(conn)
        .await?;
    Ok(())
}

/// Refuses `schema` if a role its rules name doesn't exist. Run it in the transaction that
/// stores the schema: it holds the role lock until that commits. The full rule check runs
/// before the save; this catches a role deleted in between.
pub(crate) async fn check_rule_roles(
    conn: &mut PgConnection,
    schema: &CollectionSchema,
) -> Result<(), DbError> {
    let named = tachyon_core::access::named_roles(schema);
    if named.is_empty() {
        return Ok(());
    }
    lock_rule_roles(&mut *conn).await?;
    let roles = sqlx::query_scalar!(
        "SELECT slug FROM roles WHERE tenant_id = $1",
        DEFAULT_TENANT
    )
    .fetch_all(&mut *conn)
    .await?;
    match named.into_iter().find(|r| !roles.contains(r)) {
        Some(r) => Err(DbError::Refused(format!(
            "access rules name the role `{r}`, which doesn't exist"
        ))),
        None => Ok(()),
    }
}

/// The slug of the first schema whose access rules name `role`, if any does.
pub async fn rules_naming(
    db: impl sqlx::PgExecutor<'_>,
    role: &str,
) -> Result<Option<String>, DbError> {
    let schemas = sqlx::query_scalar!(
        r#"SELECT schema AS "schema: Json<CollectionSchema>" FROM collections
           WHERE tenant_id = $1 ORDER BY slug"#,
        DEFAULT_TENANT,
    )
    .fetch_all(db)
    .await?;
    Ok(schemas
        .into_iter()
        .find(|s| tachyon_core::access::named_roles(s).contains(role))
        .map(|s| s.0.slug))
}

/// Removes a custom role whose abilities are still `checked`, that no live user has and no
/// access rule names.
pub async fn role_delete(pool: &PgPool, slug: &str, checked: &Abilities) -> Result<(), DbError> {
    in_tx(pool, async |tx| {
        lock_rule_roles(tx).await?;
        lock_custom_role(tx, slug, checked).await?;
        let used = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM accounts a JOIN documents d ON d.id = a.user_id
                              WHERE a.tenant_id = $1 AND a.role = $2 AND d.deleted_at IS NULL)
               AS "used!""#,
            DEFAULT_TENANT,
            slug,
        )
        .fetch_one(&mut *tx)
        .await?;
        if used {
            return Err(DbError::Refused(format!(
                "Some users have the role `{slug}`. Give them another role first."
            )));
        }
        if let Some(s) = rules_naming(&mut *tx, slug).await? {
            return Err(DbError::Refused(format!(
                "access rules in {s} name the role `{slug}`; change them first"
            )));
        }
        // Deleted accounts keep their row, and `accounts.role` references `roles`.
        sqlx::query!(
            "UPDATE accounts a SET role = 'viewer' FROM documents d
             WHERE d.id = a.user_id AND d.deleted_at IS NOT NULL
               AND a.tenant_id = $1 AND a.role = $2",
            DEFAULT_TENANT,
            slug
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "DELETE FROM roles WHERE tenant_id = $1 AND slug = $2",
            DEFAULT_TENANT,
            slug
        )
        .execute(&mut *tx)
        .await?;
        Ok(End::Commit(()))
    })
    .await
}

pub async fn role_abilities(pool: &PgPool, slug: &str) -> Result<Option<Abilities>, DbError> {
    sqlx::query_scalar!(
        "SELECT abilities FROM roles WHERE tenant_id = $1 AND slug = $2",
        DEFAULT_TENANT,
        slug,
    )
    .fetch_optional(pool)
    .await?
    .map(abilities)
    .transpose()
}

pub async fn create_api_key(
    pool: &PgPool,
    user_id: Uuid,
    name: &str,
    prefix: &str,
    secret_hash: &[u8],
    scopes: &[String],
    expires_at: Option<OffsetDateTime>,
) -> Result<ApiKeyInfo, DbError> {
    sqlx::query_as!(
        ApiKeyInfo,
        r#"INSERT INTO api_keys (id, tenant_id, user_id, name, prefix, secret_hash, scopes, expires_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
           RETURNING id, name, prefix, scopes, expires_at, last_used_at, created_at"#,
        Uuid::now_v7(),
        DEFAULT_TENANT,
        user_id,
        name,
        prefix,
        secret_hash,
        scopes,
        expires_at,
    )
    .fetch_one(pool)
    .await
    .map_err(crate::map_unique)
}

/// A live key by its public prefix: not revoked, not expired, its owner still a user.
pub async fn api_key_by_prefix(
    pool: &PgPool,
    prefix: &str,
) -> Result<Option<(KeyRow, Identity)>, DbError> {
    let Some(row) = sqlx::query!(
        r#"SELECT k.id, k.secret_hash, k.scopes, k.user_id, a.role, r.abilities
           FROM api_keys k
           JOIN accounts a ON a.user_id = k.user_id
           JOIN roles r ON r.tenant_id = a.tenant_id AND r.slug = a.role
           JOIN documents d ON d.id = k.user_id AND d.deleted_at IS NULL
           WHERE k.prefix = $1 AND k.tenant_id = $2 AND k.revoked_at IS NULL
             AND (k.expires_at IS NULL OR k.expires_at > now())"#,
        prefix,
        DEFAULT_TENANT,
    )
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    let key = KeyRow {
        id: row.id,
        secret_hash: row.secret_hash,
        scopes: row.scopes,
    };
    let identity = Identity {
        user_id: row.user_id,
        role: row.role,
        abilities: abilities(row.abilities)?,
    };
    Ok(Some((key, identity)))
}

/// A live key by its ID, as `api_key_by_prefix` finds one, when it's `user_id`'s: for
/// acting later on what the key asked for, such as a scheduled publish.
pub async fn api_key_by_id(
    pool: &PgPool,
    id: Uuid,
    user_id: Uuid,
) -> Result<Option<(KeyRow, Identity)>, DbError> {
    let Some(row) = sqlx::query!(
        r#"SELECT k.id, k.secret_hash, k.scopes, k.user_id, a.role, r.abilities
           FROM api_keys k
           JOIN accounts a ON a.user_id = k.user_id
           JOIN roles r ON r.tenant_id = a.tenant_id AND r.slug = a.role
           JOIN documents d ON d.id = k.user_id AND d.deleted_at IS NULL
           WHERE k.id = $1 AND k.user_id = $2 AND k.tenant_id = $3 AND k.revoked_at IS NULL
             AND (k.expires_at IS NULL OR k.expires_at > now())"#,
        id,
        user_id,
        DEFAULT_TENANT,
    )
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    let key = KeyRow {
        id: row.id,
        secret_hash: row.secret_hash,
        scopes: row.scopes,
    };
    let identity = Identity {
        user_id: row.user_id,
        role: row.role,
        abilities: abilities(row.abilities)?,
    };
    Ok(Some((key, identity)))
}

/// Mints a preview token for session `session_id` of `user_id`, lasting `ttl`, and
/// deletes the session's expired ones and all but its newest 200, so a session holds no
/// more than it can use. Returns when it ends; `NotFound` when the session ended first.
#[allow(clippy::too_many_arguments)]
pub async fn create_preview_token(
    pool: &PgPool,
    session_id: Uuid,
    user_id: Uuid,
    scope: PreviewScope,
    collection_id: Uuid,
    document_id: Uuid,
    prefix: &str,
    token_hash: &[u8],
    ttl: Duration,
) -> Result<OffsetDateTime, DbError> {
    sqlx::query_scalar!(
        r#"WITH expired AS (
             DELETE FROM preview_tokens
             WHERE session_id = $3
               AND (expires_at <= now()
                    OR id IN (SELECT id FROM preview_tokens WHERE session_id = $3
                              ORDER BY id DESC OFFSET 199)))
           INSERT INTO preview_tokens
             (id, tenant_id, session_id, user_id, scope, collection_id, document_id, prefix,
              token_hash, expires_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, now() + make_interval(secs => $10))
           RETURNING expires_at"#,
        Uuid::now_v7(),
        DEFAULT_TENANT,
        session_id,
        user_id,
        scope.as_str(),
        collection_id,
        document_id,
        prefix,
        token_hash,
        secs(ttl),
    )
    .fetch_one(pool)
    .await
    .map_err(|e| match e {
        sqlx::Error::Database(ref db)
            if db.constraint() == Some("preview_tokens_session_id_fkey") =>
        {
            DbError::NotFound
        }
        e => crate::map_unique(e),
    })
}

/// Live share links one user may hold at once.
pub const MAX_SHARES: i64 = 200;

/// What a share link is minted through: the minter's session, or one of their API keys.
#[derive(Debug, Clone, Copy)]
pub enum ShareVia {
    Session(Uuid),
    Key(Uuid),
}

/// A share link to mint: `user_id`, who the request resolved as `role`, shares document
/// `document_id` of `collection_id` for `expires_in`.
pub struct NewShare<'a> {
    pub user_id: Uuid,
    pub role: &'a str,
    pub via: ShareVia,
    pub collection_id: Uuid,
    pub document_id: Uuid,
    pub prefix: &'a str,
    pub token_hash: &'a [u8],
    pub expires_in: Duration,
    pub note: Option<&'a str>,
}

/// How a share mint went: made, with its ID and end; `Stale`, the minter's role, session
/// or key changed; `Gone`, the document isn't there; `Full`, `MAX_SHARES` live links.
#[derive(Debug)]
pub enum Minted {
    Made {
        id: Uuid,
        expires_at: OffsetDateTime,
    },
    Stale,
    Gone,
    Full,
}

/// Mints a share link in one transaction of separate statements, so each check reads a
/// fresh snapshot: lock the minter's account (and key), re-check their role and session
/// or key, then insert only while the document is live and the cap isn't reached. What
/// ends a link (a role or password change, a key revoke, a trash) either commits first
/// and refuses this mint, or waits for it and then deletes its row. A link minted through
/// a key ends no later than the key. A prefix clash is `UniqueViolation`.
pub async fn create_share_link(
    pool: &PgPool,
    new: &NewShare<'_>,
    limits: &Limits,
) -> Result<Minted, DbError> {
    let (session, key) = match new.via {
        ShareVia::Session(s) => (Some(s), None),
        ShareVia::Key(k) => (None, Some(k)),
    };
    in_tx(pool, async |tx| {
        let locked = sqlx::query_scalar!(
            r#"SELECT 1 AS "one!" FROM accounts WHERE tenant_id = $1 AND user_id = $2 FOR SHARE"#,
            DEFAULT_TENANT,
            new.user_id,
        )
        .fetch_optional(&mut *tx)
        .await?;
        if locked.is_none() {
            return Ok(End::Rollback(Minted::Stale));
        }
        if let Some(key) = key {
            let locked = sqlx::query_scalar!(
                r#"SELECT 1 AS "one!" FROM api_keys WHERE id = $1 AND user_id = $2 FOR SHARE"#,
                key,
                new.user_id,
            )
            .fetch_optional(&mut *tx)
            .await?;
            if locked.is_none() {
                return Ok(End::Rollback(Minted::Stale));
            }
        }
        // The collection's row before its document, the order every write and a collection's
        // delete take them; a collection deleted meanwhile leaves no document to share.
        let collection = sqlx::query_scalar!(
            r#"SELECT 1 AS "one!" FROM collections WHERE tenant_id = $1 AND id = $2 FOR KEY SHARE"#,
            DEFAULT_TENANT,
            new.collection_id,
        )
        .fetch_optional(&mut *tx)
        .await?;
        if collection.is_none() {
            return Ok(End::Rollback(Minted::Gone));
        }
        let live = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM accounts
                          WHERE tenant_id = $1 AND user_id = $2 AND role = $3)
              AND (EXISTS (SELECT 1 FROM sessions
                           WHERE id = $4 AND user_id = $2 AND tenant_id = $1
                             AND expires_at > now()
                             AND last_seen_at > now() - make_interval(secs => $6))
                   OR EXISTS (SELECT 1 FROM api_keys
                              WHERE id = $5 AND user_id = $2 AND tenant_id = $1
                                AND revoked_at IS NULL
                                AND (expires_at IS NULL OR expires_at > now()))) AS "live!""#,
            DEFAULT_TENANT,
            new.user_id,
            new.role,
            session,
            key,
            secs(limits.idle),
        )
        .fetch_one(&mut *tx)
        .await?;
        if !live {
            return Ok(End::Rollback(Minted::Stale));
        }
        let id = Uuid::now_v7();
        // shortcut: concurrent mints by one user can overrun MAX_SHARES by their concurrency; take a per-user advisory lock if that ever matters.
        // The collection's row is held above, so the document's lock and the insert's foreign
        // key check below come after it, in every write's order.
        let row = sqlx::query!(
            r#"WITH doc AS (
             SELECT d.id FROM documents d
             WHERE d.tenant_id = $2 AND d.collection_id = $5 AND d.id = $6
               AND d.deleted_at IS NULL
             FOR SHARE OF d),
           live AS (
             SELECT count(*) AS n FROM preview_tokens
             WHERE user_id = $3 AND scope = 'share' AND expires_at > now()),
           made AS (
             INSERT INTO preview_tokens
               (id, tenant_id, session_id, user_id, api_key_id, scope, collection_id,
                document_id, prefix, token_hash, note, expires_at)
             SELECT $1, $2, NULL, $3, $4, 'share', $5, $6, $7, $8, $9,
                    LEAST(now() + make_interval(secs => $10),
                          (SELECT expires_at FROM api_keys WHERE id = $4))
             FROM doc, live WHERE live.n < $11
             RETURNING expires_at)
           SELECT EXISTS (SELECT 1 FROM doc) AS "doc!",
                  (SELECT expires_at FROM made) AS "expires_at?""#,
            id,
            DEFAULT_TENANT,
            new.user_id,
            key,
            new.collection_id,
            new.document_id,
            new.prefix,
            new.token_hash,
            new.note,
            secs(new.expires_in),
            MAX_SHARES,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(crate::map_unique)?;
        let minted = match (row.doc, row.expires_at) {
            (_, Some(expires_at)) => Minted::Made { id, expires_at },
            (false, None) => Minted::Gone,
            (true, None) => Minted::Full,
        };
        Ok(End::Commit(minted))
    })
    .await
}

/// A live preview token by its prefix: unexpired, and its session live as
/// `session_by_hash` judges one, without noting the use. With the hash to check its
/// secret against, and who minted it.
pub async fn preview_token_by_prefix(
    pool: &PgPool,
    prefix: &str,
    limits: &Limits,
) -> Result<Option<(PreviewToken, Vec<u8>, Identity)>, DbError> {
    let Some(row) = sqlx::query!(
        r#"SELECT t.scope, t.collection_id, t.document_id, t.token_hash, s.user_id,
                  a.role, r.abilities
           FROM preview_tokens t
           JOIN sessions s ON s.id = t.session_id AND s.user_id = t.user_id
           JOIN accounts a ON a.user_id = s.user_id
           JOIN roles r ON r.tenant_id = a.tenant_id AND r.slug = a.role
           JOIN documents d ON d.id = s.user_id AND d.deleted_at IS NULL
           WHERE t.prefix = $1 AND t.tenant_id = $2 AND t.scope <> 'share'
             AND t.expires_at > now() AND s.tenant_id = $2 AND s.expires_at > now()
             AND s.last_seen_at > now() - make_interval(secs => $3)"#,
        prefix,
        DEFAULT_TENANT,
        secs(limits.idle),
    )
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    // A scope this build doesn't know grants nothing.
    let Some(scope) = PreviewScope::parse(&row.scope) else {
        return Ok(None);
    };
    let token = PreviewToken {
        scope,
        collection_id: row.collection_id,
        document_id: row.document_id,
        api_key_id: None,
        key_scopes: None,
    };
    let identity = Identity {
        user_id: row.user_id,
        role: row.role,
        abilities: abilities(row.abilities)?,
    };
    Ok(Some((token, row.token_hash, identity)))
}

/// A live share link by its prefix: unexpired, its minter's account and the shared
/// document live, and the key it was minted through, if any, unrevoked and unexpired.
/// With the hash to check its secret against, and who minted it.
pub async fn share_link_by_prefix(
    pool: &PgPool,
    prefix: &str,
) -> Result<Option<(PreviewToken, Vec<u8>, Identity)>, DbError> {
    let Some(row) = sqlx::query!(
        r#"SELECT t.collection_id, t.document_id, t.token_hash, t.user_id, t.api_key_id,
                  k.scopes AS "key_scopes?", a.role, r.abilities
           FROM preview_tokens t
           JOIN accounts a ON a.tenant_id = t.tenant_id AND a.user_id = t.user_id
           JOIN roles r ON r.tenant_id = a.tenant_id AND r.slug = a.role
           JOIN documents u ON u.id = t.user_id AND u.deleted_at IS NULL
           JOIN documents d ON d.id = t.document_id AND d.collection_id = t.collection_id
                           AND d.deleted_at IS NULL
           LEFT JOIN api_keys k ON k.id = t.api_key_id AND k.user_id = t.user_id
           WHERE t.prefix = $1 AND t.tenant_id = $2 AND t.scope = 'share'
             AND t.expires_at > now()
             AND (t.api_key_id IS NULL
                  OR (k.id IS NOT NULL AND k.revoked_at IS NULL
                      AND (k.expires_at IS NULL OR k.expires_at > now())))"#,
        prefix,
        DEFAULT_TENANT,
    )
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    let token = PreviewToken {
        scope: PreviewScope::Share,
        collection_id: row.collection_id,
        document_id: row.document_id,
        api_key_id: row.api_key_id,
        key_scopes: row.key_scopes,
    };
    let identity = Identity {
        user_id: row.user_id,
        role: row.role,
        abilities: abilities(row.abilities)?,
    };
    Ok(Some((token, row.token_hash, identity)))
}

/// A live user's identity: their role as it is now, and what it lets them do.
pub async fn identity(pool: &PgPool, user_id: Uuid) -> Result<Option<Identity>, DbError> {
    let Some(row) = sqlx::query!(
        r#"SELECT a.role, r.abilities
           FROM accounts a
           JOIN roles r ON r.tenant_id = a.tenant_id AND r.slug = a.role
           JOIN documents d ON d.id = a.user_id AND d.deleted_at IS NULL
           WHERE a.user_id = $1 AND a.tenant_id = $2"#,
        user_id,
        DEFAULT_TENANT,
    )
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    Ok(Some(Identity {
        user_id,
        role: row.role,
        abilities: abilities(row.abilities)?,
    }))
}

/// Notes a key's use, at most once a minute.
pub async fn touch_api_key(pool: &PgPool, id: Uuid) -> Result<(), DbError> {
    sqlx::query!(
        r#"UPDATE api_keys SET last_used_at = now()
           WHERE id = $1 AND (last_used_at IS NULL OR last_used_at < now() - interval '1 minute')"#,
        id,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Revokes key `id` of `user_id` and deletes the share links minted through it. `false`
/// when it isn't theirs or is already revoked.
pub async fn revoke_api_key(pool: &PgPool, user_id: Uuid, id: Uuid) -> Result<bool, DbError> {
    in_tx(pool, async |tx| {
        let done = revoke_api_key_in(tx, user_id, id).await?;
        Ok(End::Commit(done))
    })
    .await
}

/// `revoke_api_key` inside the caller's transaction.
pub async fn revoke_api_key_in(
    conn: &mut PgConnection,
    user_id: Uuid,
    id: Uuid,
) -> Result<bool, DbError> {
    let done = sqlx::query!(
        "UPDATE api_keys SET revoked_at = now() WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL",
        id,
        user_id,
    )
    .execute(&mut *conn)
    .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    delete_key_shares(conn, id).await?;
    Ok(true)
}

/// Deletes the share links minted through key `id`. Its own statement after the key's
/// `UPDATE`, so it sees a mint that committed while that `UPDATE` waited on its lock.
async fn delete_key_shares(conn: &mut PgConnection, id: Uuid) -> Result<(), DbError> {
    sqlx::query!("DELETE FROM preview_tokens WHERE api_key_id = $1", id)
        .execute(conn)
        .await?;
    Ok(())
}

/// One share link as a list shows it: never its token or hash.
#[derive(Debug, Clone)]
pub struct ShareInfo {
    pub id: Uuid,
    pub prefix: String,
    pub user_id: Uuid,
    /// Minted through an API key.
    pub via_key: bool,
    pub created_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
    pub note: Option<String>,
    /// The collection's slug.
    pub collection: String,
    pub document_id: Uuid,
}

/// Which share links a call reaches. No variant matches every row, so no call can reach
/// the whole tenant's.
#[derive(Debug, Clone, Copy)]
pub enum Shares<'a> {
    /// Document `document_id` of `collection_id`'s; only `minted_by`'s when set.
    Of {
        collection_id: Uuid,
        document_id: Uuid,
        minted_by: Option<Uuid>,
    },
    /// `user_id`'s, only on collections whose slug is in `collections` when set.
    By {
        user_id: Uuid,
        collections: Option<&'a [String]>,
    },
}

/// A page of the live share links `of` reaches, newest first, and how many in all.
pub async fn list_shares(
    pool: &PgPool,
    of: &Shares<'_>,
    limit: i64,
    offset: i64,
) -> Result<(Vec<ShareInfo>, i64), DbError> {
    Ok(match *of {
        Shares::Of {
            collection_id,
            document_id,
            minted_by,
        } => {
            // The list's and the count's WHEREs must change together.
            let page = sqlx::query_as!(
                ShareInfo,
                r#"SELECT t.id, t.prefix, t.user_id, t.api_key_id IS NOT NULL AS "via_key!",
                          t.created_at, t.expires_at, t.note, c.slug AS collection,
                          t.document_id
                   FROM preview_tokens t JOIN collections c ON c.id = t.collection_id
                   WHERE t.tenant_id = $1 AND t.scope = 'share' AND t.expires_at > now()
                     AND t.collection_id = $2 AND t.document_id = $3
                     AND ($4::uuid IS NULL OR t.user_id = $4)
                   ORDER BY t.created_at DESC, t.id DESC LIMIT $5 OFFSET $6"#,
                DEFAULT_TENANT,
                collection_id,
                document_id,
                minted_by,
                limit,
                offset,
            )
            .fetch_all(pool)
            .await?;
            let total = sqlx::query_scalar!(
                r#"SELECT count(*) AS "n!" FROM preview_tokens t
                   WHERE t.tenant_id = $1 AND t.scope = 'share' AND t.expires_at > now()
                     AND t.collection_id = $2 AND t.document_id = $3
                     AND ($4::uuid IS NULL OR t.user_id = $4)"#,
                DEFAULT_TENANT,
                collection_id,
                document_id,
                minted_by,
            )
            .fetch_one(pool)
            .await?;
            (page, total)
        }
        Shares::By {
            user_id,
            collections,
        } => {
            // The list's and the count's WHEREs must change together.
            let page = sqlx::query_as!(
                ShareInfo,
                r#"SELECT t.id, t.prefix, t.user_id, t.api_key_id IS NOT NULL AS "via_key!",
                          t.created_at, t.expires_at, t.note, c.slug AS collection,
                          t.document_id
                   FROM preview_tokens t JOIN collections c ON c.id = t.collection_id
                   WHERE t.tenant_id = $1 AND t.scope = 'share' AND t.expires_at > now()
                     AND c.tenant_id = $1 AND t.user_id = $2
                     AND ($3::text[] IS NULL OR c.slug = ANY($3))
                   ORDER BY t.created_at DESC, t.id DESC LIMIT $4 OFFSET $5"#,
                DEFAULT_TENANT,
                user_id,
                collections,
                limit,
                offset,
            )
            .fetch_all(pool)
            .await?;
            let total = sqlx::query_scalar!(
                r#"SELECT count(*) AS "n!"
                   FROM preview_tokens t JOIN collections c ON c.id = t.collection_id
                   WHERE t.tenant_id = $1 AND t.scope = 'share' AND t.expires_at > now()
                     AND c.tenant_id = $1 AND t.user_id = $2
                     AND ($3::text[] IS NULL OR c.slug = ANY($3))"#,
                DEFAULT_TENANT,
                user_id,
                collections,
            )
            .fetch_one(pool)
            .await?;
            (page, total)
        }
    })
}

/// Revokes the share links `of` reaches, live or expired, and returns how many went.
pub async fn revoke_shares(pool: &PgPool, of: &Shares<'_>) -> Result<u64, DbError> {
    let done = match *of {
        Shares::Of {
            collection_id,
            document_id,
            minted_by,
        } => {
            sqlx::query!(
                "DELETE FROM preview_tokens t
                 WHERE t.tenant_id = $1 AND t.scope = 'share'
                   AND t.collection_id = $2 AND t.document_id = $3
                   AND ($4::uuid IS NULL OR t.user_id = $4)",
                DEFAULT_TENANT,
                collection_id,
                document_id,
                minted_by,
            )
            .execute(pool)
            .await?
        }
        Shares::By {
            user_id,
            collections,
        } => {
            sqlx::query!(
                "DELETE FROM preview_tokens t USING collections c
                 WHERE c.id = t.collection_id AND t.tenant_id = $1 AND t.scope = 'share'
                   AND c.tenant_id = $1 AND t.user_id = $2
                     AND ($3::text[] IS NULL OR c.slug = ANY($3))",
                DEFAULT_TENANT,
                user_id,
                collections,
            )
            .execute(pool)
            .await?
        }
    };
    Ok(done.rows_affected())
}

/// Revokes share link `id` only when `of` reaches it; `false` when nothing matched.
pub async fn revoke_share(pool: &PgPool, id: Uuid, of: &Shares<'_>) -> Result<bool, DbError> {
    let done = match *of {
        Shares::Of {
            collection_id,
            document_id,
            minted_by,
        } => {
            sqlx::query!(
                "DELETE FROM preview_tokens t
                 WHERE t.id = $1 AND t.tenant_id = $2 AND t.scope = 'share'
                   AND t.collection_id = $3 AND t.document_id = $4
                   AND ($5::uuid IS NULL OR t.user_id = $5)",
                id,
                DEFAULT_TENANT,
                collection_id,
                document_id,
                minted_by,
            )
            .execute(pool)
            .await?
        }
        Shares::By {
            user_id,
            collections,
        } => {
            sqlx::query!(
                "DELETE FROM preview_tokens t USING collections c
                 WHERE t.id = $1 AND c.id = t.collection_id AND c.tenant_id = $2 AND t.tenant_id = $2
                   AND t.scope = 'share' AND t.user_id = $3
                   AND ($4::text[] IS NULL OR c.slug = ANY($4))",
                id,
                DEFAULT_TENANT,
                user_id,
                collections,
            )
            .execute(pool)
            .await?
        }
    };
    Ok(done.rows_affected() > 0)
}

pub async fn list_api_keys(pool: &PgPool, user_id: Uuid) -> Result<Vec<ApiKeyInfo>, DbError> {
    Ok(sqlx::query_as!(
        ApiKeyInfo,
        r#"SELECT id, name, prefix, scopes, expires_at, last_used_at, created_at
           FROM api_keys WHERE user_id = $1 AND revoked_at IS NULL ORDER BY created_at DESC"#,
        user_id,
    )
    .fetch_all(pool)
    .await?)
}

/// Replaces a key's secret: a new key with the same name, scopes and expiry, and the old one
/// revoked, together, with the share links minted through the old one deleted. `None`
/// when the key isn't the user's or is already revoked.
pub async fn rotate_api_key(
    pool: &PgPool,
    user_id: Uuid,
    id: Uuid,
    prefix: &str,
    secret_hash: &[u8],
) -> Result<Option<ApiKeyInfo>, DbError> {
    in_tx(pool, async |tx| {
        let Some(old) = sqlx::query!(
            r#"UPDATE api_keys SET revoked_at = now()
           WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL
           RETURNING name, scopes, expires_at"#,
            id,
            user_id,
        )
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(End::Rollback(None));
        };
        delete_key_shares(tx, id).await?;
        let new = sqlx::query_as!(
            ApiKeyInfo,
            r#"INSERT INTO api_keys (id, tenant_id, user_id, name, prefix, secret_hash, scopes, expires_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
           RETURNING id, name, prefix, scopes, expires_at, last_used_at, created_at"#,
            Uuid::now_v7(),
            DEFAULT_TENANT,
            user_id,
            old.name,
            prefix,
            secret_hash,
            &old.scopes,
            old.expires_at,
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(crate::map_unique)?;
        Ok(End::Commit(Some(new)))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn users_refuse_versions() {
        let users = |versions: Value| -> CollectionSchema {
            serde_json::from_value(json!({"slug": "users", "versions": versions,
                "fields": [{"name": "name", "type": "text"}]}))
            .unwrap()
        };
        assert_eq!(check_users_schema(&users(Value::Null)), Ok(()));
        assert_eq!(
            check_users_schema(&users(json!({"drafts": true})))
                .unwrap_err()
                .to_string(),
            "versions: accounts change through their own routes, so users can't have versions or drafts"
        );
    }

    #[test]
    fn users_schema_errors_are_located() {
        let users = |fields: Value| -> CollectionSchema {
            serde_json::from_value(json!({"slug": "users", "fields": fields})).unwrap()
        };
        let e = check_users_schema(&users(json!([
            {"name": "name", "type": "text"},
            {"type": "row", "fields": [{"name": "role", "type": "text"}]}
        ])))
        .unwrap_err();
        assert_eq!(
            e.to_string(),
            "field `role`: users keep email, role and password in their account, so a field can't use that name"
        );
        assert_eq!(e.path(), Some("fields.1.fields.0"));
        let e = check_users_schema(&users(json!([]))).unwrap_err();
        assert_eq!(
            e.to_string(),
            "field `name`: users need a text field called name, which setup and sign-in fill"
        );
        assert_eq!(e.path(), Some("fields"));
    }
}
