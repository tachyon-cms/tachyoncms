//! The authorization matrix's callers (G4 item 1): each principal, the world that makes
//! them, and what each should get from a route, read off the route table's `Who`.
//!
//! Every request gets credentials of its own, made for it, so no row can spend another's:
//! a logout, a password change or a revoke only ever ends what its own request was given.
//! Fixtures a row needs are made fresh for it too (`needs::Site::make`), and those that
//! belong to someone (a session, a key, a share link, a user to act on) belong to the
//! principal's own account, except for `AuthorOther`, whose belong to another Author.

#![allow(dead_code)] // the matrix uses all of it, other binaries none

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::http::{HeaderValue, Method, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sha2::Digest;
use sqlx::PgPool;
use tachyon_api::{LimitRule, Need, RouteInfo, Who};
use tachyon_db::auth::{self, Limits, Minted, NewAccount, NewShare, ShareVia};
use time::OffsetDateTime;
use uuid::Uuid;

use crate::common::ORIGIN;
use crate::needs::{EMAIL, Made, Site, call, request_from, sample_options};

/// A caller of the matrix, with how it presents itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum P {
    /// No credentials at all.
    Anonymous,
    /// A session of a Viewer, as a browser sends it: the cookie and our own `Origin`.
    /// Acts on its own account on a user's row.
    Viewer,
    /// An Author's session, acting on what's theirs (their own account on a user's row).
    AuthorOwn,
    /// The same Author's session, acting on what's another Author's.
    AuthorOther,
    /// An Editor's session, acting on its own account on a user's row.
    Editor,
    /// An Admin's session (the setup account), acting on another user on a user's row.
    Admin,
    /// A session of this role (`viewer`, `author`, `editor`, `admin`) sent as a `tcs_`
    /// bearer token, as a front end does: no cookie, no `Origin`. Acts on another user on a
    /// user's row, so with the cookie forms both sides of `OwnOrUsers` are tried per role.
    Bearer(&'static str),
    /// An API key of the Admin with this one scope, `{collection}` filled with the row's
    /// collection (`posts` when the row makes none), sent as a bearer token. Owned by an
    /// Admin, so only the scope narrows it.
    Key(&'static str),
    /// An `admin`-scoped key of an Editor (`keyowner`), made through the keys route while
    /// they were an Admin: the scope reaches `Users` routes, the owner's role doesn't.
    EditorAdminKey,
    /// A share link to a draft, minted by an Editor, sent with its `Tachyon-Share: 1`.
    ShareLink,
    /// A `read` preview token, minted by an Editor for this request alone (they last
    /// five minutes).
    PreviewToken,
    /// An Admin's session past its end, sent as a browser would: a stale cookie.
    ExpiredSession,
    /// An Admin's `admin` key, revoked, sent as a bearer token.
    RevokedKey,
    /// The cookie of a session of an Admin since deleted.
    DeletedUser,
}

/// The roles whose sessions are also sent as bearer tokens.
pub const BEARER_ROLES: [&str; 4] = ["viewer", "author", "editor", "admin"];

/// Every scope a key can have, each a principal of its own.
pub const KEY_SCOPES: [&str; 6] = [
    "admin",
    "{collection}:read",
    "{collection}:read:drafts",
    "{collection}:write",
    "{collection}:publish",
    "{collection}:share",
];

impl P {
    /// Every principal, in the order the matrix tries them.
    pub fn all() -> Vec<P> {
        let mut all = vec![
            P::Anonymous,
            P::Viewer,
            P::AuthorOwn,
            P::AuthorOther,
            P::Editor,
            P::Admin,
        ];
        all.extend(BEARER_ROLES.map(P::Bearer));
        all.extend(KEY_SCOPES.map(P::Key));
        all.extend([
            P::EditorAdminKey,
            P::ShareLink,
            P::PreviewToken,
            P::ExpiredSession,
            P::RevokedKey,
            P::DeletedUser,
        ]);
        all
    }

    /// The account a session principal signs in as.
    fn account(self) -> Option<&'static str> {
        match self {
            P::Viewer => Some("viewer"),
            P::AuthorOwn | P::AuthorOther => Some("author"),
            P::Editor => Some("editor"),
            P::Admin => Some("admin"),
            P::Bearer(role) => Some(role),
            _ => None,
        }
    }

    /// Whether it acts on its own account on a user's row (`Need::User`).
    pub fn own_account(self) -> bool {
        matches!(self, P::Viewer | P::AuthorOwn | P::Editor)
    }

    /// Whose the fixtures a row makes for this principal are.
    fn owner(self) -> &'static str {
        match self {
            P::AuthorOther => "author2",
            P::EditorAdminKey => "keyowner",
            p => p.account().unwrap_or("admin"),
        }
    }
}

/// The world's accounts, by name: their emails are `<name>@example.com`, except the Admin's,
/// which is the setup sample's. `minter` mints the share link and the preview token;
/// no principal acts as it, so nothing a row does ends them.
/// `keyowner` owns `EditorAdminKey`.
const ACCOUNTS: [(&str, &str); 6] = [
    ("viewer", "viewer"),
    ("author", "author"),
    ("author2", "author"),
    ("editor", "editor"),
    ("minter", "editor"),
    ("keyowner", "editor"),
];

/// The world's collection: drafts, a text `title`, and preview URLs, so a share link and a
/// preview token can be minted on its document.
pub const POSTS: &str = "posts";

pub struct World {
    pub site: Site,
    /// Each account's ID by name, `admin` included.
    pub ids: HashMap<&'static str, Uuid>,
    /// A document of `posts`, saved as a draft.
    pub doc: String,
    /// Every account's password hash, the setup sample's password.
    hash: String,
    limits: Limits,
    share_link: String,
    editor_admin_key: String,
    expired_cookie: String,
    revoked_key: String,
    deleted_cookie: String,
    /// Counts requests and fixtures, for fresh names and client addresses.
    n: AtomicUsize,
    _dir: tempfile::TempDir,
}

fn sha256(s: &str) -> [u8; 32] {
    sha2::Sha256::digest(s.as_bytes()).into()
}

/// A random token body, as the server draws them.
fn secret() -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

fn prefix() -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    rand::random::<[u8; 8]>()
        .iter()
        .map(|b| ALPHABET[usize::from(*b) % ALPHABET.len()] as char)
        .collect()
}

/// The session cookie for `token`.
pub fn cookie(token: &str) -> String {
    format!("__Host-tachyon_session={token}")
}

/// One answer: its status and JSON.
pub struct Answer {
    pub status: StatusCode,
    pub headers: axum::http::HeaderMap,
    pub json: Value,
}

/// The world every principal lives in, on a router with `needs::sample_options`.
pub async fn world(pool: PgPool) -> World {
    let dir = tempfile::tempdir().unwrap();
    let app = tachyon_api::router_with(pool.clone(), sample_options(dir.path()))
        .await
        .unwrap();
    let defaults = tachyon_api::AuthConfig::default();
    let limits = Limits {
        idle: defaults.session_idle,
        absolute: defaults.session_absolute,
        attempts: defaults.lockout_attempts,
        window: defaults.lockout_window,
        lockout: defaults.lockout_duration,
    };
    let site = Site {
        app,
        pool: pool.clone(),
        admin: String::new(),
    };
    let setup = tachyon_api::route_table()
        .into_iter()
        .find(|r| r.method == Method::POST && r.path == "/api/setup")
        .unwrap();
    let (status, json) = site
        .send(&setup.method, setup.path, setup.sample.body, None)
        .await;
    assert_eq!(status, 201, "setup: {json}");
    let admin = Uuid::parse_str(json["id"].as_str().unwrap()).unwrap();
    let hash: String = sqlx::query_scalar("SELECT password_hash FROM accounts WHERE email = $1")
        .bind(EMAIL)
        .fetch_one(&pool)
        .await
        .unwrap();
    let mut world = World {
        site,
        ids: HashMap::from([("admin", admin)]),
        doc: String::new(),
        hash,
        limits,
        share_link: String::new(),
        editor_admin_key: String::new(),
        expired_cookie: String::new(),
        revoked_key: String::new(),
        deleted_cookie: String::new(),
        n: AtomicUsize::new(0),
        _dir: dir,
    };
    world.site.admin = cookie(&world.session(admin).await.1);
    for (name, role) in ACCOUNTS {
        let id = world.account(&format!("{name}@example.com"), role).await;
        world.ids.insert(name, id);
    }
    let schema = json!({"slug": POSTS, "versions": {"drafts": true},
                        "fields": [{"name": "title", "type": "text"}],
                        "admin": {"preview": {"url": "/p/{id}", "shareUrl": "/p/{id}"}}});
    world
        .site
        .ok(Method::POST, "/api/admin/collections", schema)
        .await;
    world.doc = world
        .site
        .id(Method::POST, "/api/posts", json!({"title": "hi"}))
        .await;

    // The minter's share link, and a preview token like those `send_as` mints, each
    // shown to work before the matrix leans on its refusals.
    let minter = cookie(&world.session(world.ids["minter"]).await.1);
    let doc = world.doc.clone();
    let minted = world
        .as_cookie(
            &minter,
            Method::POST,
            &format!("/api/posts/{doc}/share"),
            // The longest a link may last: the default 15 minutes is a clock a slow
            // matrix could run into, and minting one per request would meet the cap.
            Some(json!({"expiresIn": 604_800})),
        )
        .await;
    assert_eq!(minted.status, 201, "share link: {}", minted.json);
    world.share_link = minted.json["token"].as_str().unwrap().to_owned();
    let read = format!("/api/posts/{doc}?draft=true");
    for p in [P::ShareLink, P::PreviewToken] {
        let res = world.send_as(p, POSTS, Method::GET, &read, None).await;
        assert_eq!(res.status, 200, "{p:?} reads its document: {}", res.json);
    }

    // `keyowner`'s `admin` key, made through the keys route while they're an Admin, then
    // left with an Editor's role: it still works, but no longer reaches the Users routes.
    let owner = world.ids["keyowner"];
    let role = |role: &str| json!({ "role": role });
    let at = format!("/api/users/{owner}");
    world.site.ok(Method::PATCH, &at, role("admin")).await;
    let browser = cookie(&world.session(owner).await.1);
    let body = json!({"name": "site", "scopes": ["admin"]});
    let made = world
        .as_cookie(&browser, Method::POST, "/api/auth/keys", Some(body))
        .await;
    assert_eq!(made.status, 201, "keyowner's key: {}", made.json);
    world.editor_admin_key = made.json["key"].as_str().unwrap().to_owned();
    world.site.ok(Method::PATCH, &at, role("editor")).await;
    let key = world.editor_admin_key.clone();
    assert_eq!(
        world
            .as_bearer(&key, Method::GET, "/api/auth/me")
            .await
            .status,
        200
    );
    assert_eq!(
        world
            .as_bearer(&key, Method::GET, "/api/users")
            .await
            .status,
        403
    );

    // The dead principals, each alive first.
    let me = "/api/auth/me";
    let (expired, token) = world.session(admin).await;
    world.expired_cookie = cookie(&token);
    let res = world
        .send_as(P::ExpiredSession, POSTS, Method::GET, me, None)
        .await;
    assert_eq!(res.status, 200, "before it expires: {}", res.json);
    sqlx::query("UPDATE sessions SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(expired)
        .execute(&pool)
        .await
        .unwrap();
    // The matrix sends it as a cookie, read as signed out; as a bearer it's refused.
    let res = world.as_bearer(&token, Method::GET, me).await;
    assert_eq!(res.status, 401, "expired, as a bearer: {}", res.json);

    let (key, token) = world.key(admin, &["admin".to_owned()]).await;
    world.revoked_key = token;
    let res = world
        .send_as(P::RevokedKey, POSTS, Method::GET, me, None)
        .await;
    assert_eq!(res.status, 200, "before it's revoked: {}", res.json);
    let revoke = format!("/api/auth/keys/{key}");
    let (status, json) = world
        .site
        .send(&Method::DELETE, &revoke, None, Some(&world.site.admin))
        .await;
    assert_eq!(status, 204, "revoke: {json}");

    let gone = world.account("gone@example.com", "admin").await;
    world.deleted_cookie = cookie(&world.session(gone).await.1);
    let res = world
        .send_as(P::DeletedUser, POSTS, Method::GET, me, None)
        .await;
    assert_eq!(res.status, 200, "before the delete: {}", res.json);
    let (status, json) = world
        .site
        .send(
            &Method::DELETE,
            &format!("/api/users/{gone}"),
            None,
            Some(&world.site.admin),
        )
        .await;
    assert_eq!(status, 204, "delete: {json}");
    world
}

impl World {
    pub fn pool(&self) -> &PgPool {
        &self.site.pool
    }

    fn next(&self) -> usize {
        self.n.fetch_add(1, Ordering::Relaxed)
    }

    /// A client address of its own for each request, so no per-address limit one row runs
    /// into decides another's answer.
    fn peer(&self) -> IpAddr {
        let n = self.next();
        IpAddr::V4(Ipv4Addr::new(198, 18, (n / 250) as u8, (n % 250) as u8 + 1))
    }

    /// A new account with `role` and the setup sample's password, made as `common::add_user`
    /// does: no Argon2 run.
    pub async fn account(&self, email: &str, role: &str) -> Uuid {
        let users = auth::ensure_users_collection(self.pool()).await.unwrap();
        let new = NewAccount {
            email,
            name: role,
            password_hash: &self.hash,
            role,
        };
        auth::create_account(self.pool(), &users, &new, false)
            .await
            .unwrap()
    }

    /// A new session of `user`, made as login makes one but without its Argon2 check: its
    /// ID and token.
    pub async fn session(&self, user: Uuid) -> (Uuid, String) {
        let token = format!("tcs_{}", secret());
        let changed: OffsetDateTime =
            sqlx::query_scalar("SELECT password_changed_at FROM accounts WHERE user_id = $1")
                .bind(user)
                .fetch_one(self.pool())
                .await
                .unwrap();
        let id = auth::create_session(
            self.pool(),
            user,
            changed,
            &sha256(&token),
            &self.limits,
            None,
            None,
        )
        .await
        .unwrap();
        (id, token)
    }

    /// A new API key of `user` with `scopes`, as the keys route makes one: its ID and the
    /// key to send.
    pub async fn key(&self, user: Uuid, scopes: &[String]) -> (Uuid, String) {
        let (prefix, secret) = (prefix(), secret());
        let info = auth::create_api_key(
            self.pool(),
            user,
            "matrix",
            &prefix,
            &sha256(&secret),
            scopes,
            None,
        )
        .await
        .unwrap();
        (info.id, format!("tcy_{prefix}_{secret}"))
    }

    /// A share link of `owner`'s, minted through a session of theirs, to document `doc` of
    /// `slug` (the global itself when `doc` is `None`): its ID.
    async fn share(&self, owner: Uuid, slug: &str, doc: Option<&str>) -> String {
        let c = tachyon_db::collections::get_by_slug(self.pool(), slug)
            .await
            .unwrap();
        let role: String = sqlx::query_scalar("SELECT role FROM accounts WHERE user_id = $1")
            .bind(owner)
            .fetch_one(self.pool())
            .await
            .unwrap();
        let (session, _) = self.session(owner).await;
        let new = NewShare {
            user_id: owner,
            role: &role,
            via: ShareVia::Session(session),
            collection_id: c.id,
            document_id: doc.map_or(c.id, |d| d.parse().unwrap()),
            prefix: &prefix(),
            token_hash: &sha256(&secret()),
            expires_in: std::time::Duration::from_secs(3600),
            note: None,
        };
        match auth::create_share_link(self.pool(), &new, &self.limits)
            .await
            .unwrap()
        {
            Minted::Made { id, .. } => id.to_string(),
            other => panic!("share of {slug}: {other:?}"),
        }
    }

    /// What `row`'s sample needs, made fresh for `p` (see the module's comment), and its
    /// URI and body filled in.
    pub async fn prepare(&self, row: &RouteInfo, p: P) -> (Made, String, Option<String>) {
        let n = self.next();
        let has = |need| row.sample.needs.contains(&need);
        let owned = [Need::Session, Need::Key, Need::Share, Need::User];
        let mut shared: Vec<Need> = row
            .sample
            .needs
            .iter()
            .copied()
            .filter(|need| !owned.contains(need))
            .collect();
        // A share link needs something to share: a document, unless it's a global's.
        if has(Need::Share) && !has(Need::Global) && !has(Need::Document) {
            shared.push(Need::Document);
        }
        let mut made = self.site.make(n, &shared).await;
        let owner = self.ids[p.owner()];
        if has(Need::Session) {
            made.session = Some(self.session(owner).await.0.to_string());
        }
        if has(Need::Key) {
            let scopes = [format!("{POSTS}:read")];
            made.key = Some(self.key(owner, &scopes).await.0.to_string());
        }
        if has(Need::Share) {
            let (slug, doc) = match &made.global {
                Some(g) => (g.clone(), None),
                None => (made.collection.clone().unwrap(), made.document.clone()),
            };
            made.share = Some(self.share(owner, &slug, doc.as_deref()).await);
        }
        if has(Need::User) {
            let user = match p {
                p if p.own_account() => self.ids[p.account().unwrap()],
                _ => self.account(&format!("u{n}@example.com"), "editor").await,
            };
            made.user = Some(user.to_string());
        }
        let mut uri = made.fill(row.path, row.path);
        if let Some(query) = row.sample.query {
            uri = format!("{uri}?{}", made.fill(row.path, query));
        }
        let mut body = row.sample.body.map(|b| made.fill(row.path, b));
        // The create's sample names one email; each create here gets its own.
        if row.path == "/api/users" && row.method == Method::POST {
            body = body.map(|b| b.replace("ed@example.com", &format!("ed{n}@example.com")));
        }
        (made, uri, body)
    }

    /// Sends `method uri` with `body` as `p`, credentials made for this request alone.
    /// `collection` fills a key's `{collection}` scope.
    pub async fn send_as(
        &self,
        p: P,
        collection: &str,
        method: Method,
        uri: &str,
        body: Option<&str>,
    ) -> Answer {
        let mut req = request_from(self.peer(), method, uri, body);
        let mut bearer = None;
        let mut browser = None;
        match p {
            P::Anonymous => {}
            P::Viewer | P::AuthorOwn | P::AuthorOther | P::Editor | P::Admin => {
                let id = self.ids[p.account().unwrap()];
                browser = Some(cookie(&self.session(id).await.1));
            }
            // No `Origin`: a bearer token is never held to it.
            P::Bearer(role) => bearer = Some(self.session(self.ids[role]).await.1),
            P::Key(scope) => {
                let scopes = [scope.replace("{collection}", collection)];
                bearer = Some(self.key(self.ids["admin"], &scopes).await.1);
            }
            P::EditorAdminKey => bearer = Some(self.editor_admin_key.clone()),
            P::ShareLink => {
                bearer = Some(self.share_link.clone());
                req.headers_mut()
                    .insert("tachyon-share", HeaderValue::from_static("1"));
            }
            P::PreviewToken => bearer = Some(self.preview_token().await),
            P::ExpiredSession => browser = Some(self.expired_cookie.clone()),
            P::RevokedKey => bearer = Some(self.revoked_key.clone()),
            P::DeletedUser => browser = Some(self.deleted_cookie.clone()),
        }
        let headers = req.headers_mut();
        if let Some(token) = bearer {
            let value = HeaderValue::from_str(&format!("Bearer {token}")).unwrap();
            headers.insert("authorization", value);
        }
        if let Some(cookie) = browser {
            headers.insert("cookie", cookie.parse().unwrap());
            headers.insert("origin", HeaderValue::from_static(ORIGIN));
        }
        answer(call(&self.site.app, req).await).await
    }

    /// A fresh `read` preview token on `doc`, minted by `minter` through a session of its
    /// own (a token lasts five minutes, longer than no slow matrix should be trusted to run).
    async fn preview_token(&self) -> String {
        let minter = cookie(&self.session(self.ids["minter"]).await.1);
        let minted = self
            .as_cookie(
                &minter,
                Method::POST,
                &format!("/api/posts/{}/preview", self.doc),
                Some(json!({"previewToken": true})),
            )
            .await;
        assert_eq!(minted.status, 200, "preview token: {}", minted.json);
        minted.json["previewToken"]["token"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// Sends as the browser holding `cookie`.
    pub async fn as_cookie(
        &self,
        cookie: &str,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> Answer {
        let body = body.map(|b| b.to_string());
        let mut req = request_from(self.peer(), method, uri, body.as_deref());
        req.headers_mut().insert("cookie", cookie.parse().unwrap());
        req.headers_mut()
            .insert("origin", HeaderValue::from_static(ORIGIN));
        answer(call(&self.site.app, req).await).await
    }

    /// Sends with `token` as the bearer.
    pub async fn as_bearer(&self, token: &str, method: Method, uri: &str) -> Answer {
        let mut req = request_from(self.peer(), method, uri, None);
        let value = HeaderValue::from_str(&format!("Bearer {token}")).unwrap();
        req.headers_mut().insert("authorization", value);
        answer(call(&self.site.app, req).await).await
    }

    /// Puts back what a row may have changed that the next one relies on: every account's
    /// password (after a password change), and the Admin's cookie `Site` sends (which that
    /// change ends).
    pub async fn restore(&mut self) {
        sqlx::query("UPDATE accounts SET password_hash = $1")
            .bind(&self.hash)
            .execute(self.pool())
            .await
            .unwrap();
        self.site.admin = cookie(&self.session(self.ids["admin"]).await.1);
    }
}

pub async fn answer(res: axum::http::Response<axum::body::Body>) -> Answer {
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    Answer {
        status,
        headers,
        json: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

/// What a caller is, as far as `Who` asks.
enum Caller {
    /// Nobody: anonymous, or a cookie whose session is over (read as signed out).
    Nobody,
    /// A session of this role, as a cookie or a bearer.
    Session(&'static str),
    /// A key with this scope, whose owner holds this role.
    Key(&'static str, &'static str),
}

impl Caller {
    fn of(p: P) -> Option<Caller> {
        Some(match p {
            P::Anonymous | P::ExpiredSession | P::DeletedUser => Caller::Nobody,
            P::Key(scope) => Caller::Key(scope, "admin"),
            P::EditorAdminKey => Caller::Key("admin", "editor"),
            P::Viewer => Caller::Session("viewer"),
            P::AuthorOwn | P::AuthorOther => Caller::Session("author"),
            P::Editor => Caller::Session("editor"),
            P::Admin => Caller::Session("admin"),
            P::Bearer(role) => Caller::Session(role),
            P::ShareLink | P::PreviewToken | P::RevokedKey => return None,
        })
    }

    /// `pick` of the abilities this caller acts with: a session's role's, or for a key
    /// with the `admin` scope its owner's role's (`decide`: the scope only narrows).
    fn has(&self, pick: fn((bool, bool)) -> bool) -> Result<(), u16> {
        match self {
            Caller::Nobody => Err(401),
            Caller::Session(role) | Caller::Key("admin", role) if pick(abilities(role)) => Ok(()),
            _ => Err(403),
        }
    }
}

/// What `role` may do beyond content: (Users, Schemas). Only the built-in Admin has either.
fn abilities(role: &str) -> (bool, bool) {
    (role == "admin", role == "admin")
}

/// The routes a preview token may reach at all (`principal::preview_allows`): a read
/// token's, and a share link's with its header, which is all the matrix sends.
const PREVIEW_READS: [&str; 2] = ["/api/{collection}/{id}", "/api/globals/{slug}"];

/// What `p` should get from `info`'s sample, its needs made for `p`:
///
/// - Outside the session layer (`LimitRule::None`) no credential is read: the route's
///   own answer, for everyone.
/// - A credential sent as a bearer that doesn't resolve is a 401 on every other route
///   (`principal::resolve`), and a preview token or share link off its allowlist the 404
///   a missing document gets.
/// - Then `Who`: 401 with no identity, 403 with one lacking the right, else the route's
///   answer. A stale cookie is no identity. A session's form (cookie or bearer) never
///   changes the answer: only `resolve`'s `Origin` check reads it, and the matrix sends
///   cookies with our `Origin`.
/// - Past the gate, a fixture that isn't the caller's (`AuthorOther`'s session, key or
///   share link) is a 404, as one that isn't there.
pub fn expected(info: &RouteInfo, p: &P) -> u16 {
    if info.limit == LimitRule::None {
        return success(info);
    }
    let Some(caller) = Caller::of(*p) else {
        if *p == P::RevokedKey {
            return 401;
        }
        if info.method == Method::GET && PREVIEW_READS.contains(&info.path) {
            panic!(
                "{} {}: step 22 reads Rules rows off the world's collections",
                info.method, info.path
            );
        }
        return 404;
    };
    let gate: Result<(), u16> = match info.who {
        Who::Public => Ok(()),
        Who::Rules => return rules(info, &caller),
        Who::SignedIn => match caller {
            Caller::Nobody => Err(401),
            _ => Ok(()),
        },
        Who::Session => match caller {
            Caller::Nobody => Err(401),
            Caller::Session(_) => Ok(()),
            Caller::Key(..) => Err(403),
        },
        Who::SessionOrAdminKey => match caller {
            Caller::Nobody => Err(401),
            Caller::Session(_) | Caller::Key("admin", _) => Ok(()),
            Caller::Key(..) => Err(403),
        },
        Who::OwnOrUsers => match caller {
            Caller::Nobody => Err(401),
            Caller::Key(scope, _) if scope != "admin" => Err(403),
            // Acting on their own account, or with the Users ability.
            _ if p.own_account() => Ok(()),
            _ => caller.has(|(users, _)| users),
        },
        Who::SessionOrShareOrAdminKey => match caller {
            Caller::Nobody => Err(401),
            // A share scope is filled with the row's collection, so it's the right one.
            Caller::Session(_) | Caller::Key("admin" | "{collection}:share", _) => Ok(()),
            Caller::Key(..) => Err(403),
        },
        Who::SessionOrPopulate => match caller {
            Caller::Nobody => Err(401),
            Caller::Session(_) => Ok(()),
            Caller::Key(..) => Err(403),
        },
        Who::Users => caller.has(|(users, _)| users),
        Who::Schemas => caller.has(|(_, schemas)| schemas),
        Who::UsersOrSchemas => caller.has(|(users, schemas)| users || schemas),
        Who::Host => panic!("{} {} is never served", info.method, info.path),
    };
    if let Err(status) = gate {
        return status;
    }
    let theirs = [Need::Session, Need::Key, Need::Share];
    if *p == P::AuthorOther && info.sample.needs.iter().any(|n| theirs.contains(n)) {
        return 404;
    }
    success(info)
}

/// `Rules` rows: the rules of the collection the route reads decide.
fn rules(info: &RouteInfo, caller: &Caller) -> u16 {
    match info.path {
        // What the caller may do, signed out included, is always an answer.
        "/api/access" => 200,
        // A 404 only when the caller may do nothing at all with users
        // (`access::many_report`). Everyone may read profiles by role, as content
        // (`Access::allows_in`), so only a key's scopes take that away, and only `admin`
        // stretches to `users`. Which ids it then answers is narrower: `lists_user`.
        "/api/users/access" => match caller {
            Caller::Key(scope, _) if *scope != "admin" => 404,
            _ => 200,
        },
        path => panic!(
            "{} {path}: step 22 reads Rules rows off the world's collections",
            info.method
        ),
    }
}

/// Whether `GET /api/users/access?ids=<the row's user>` answers for that user, when it's a
/// 200 (`Access::visible`): only for one's own account (as a session or an `admin` key),
/// or anyone's with the Users ability (`users::self_or_admin`). Everyone else gets `{}`.
pub fn lists_user(p: &P) -> bool {
    p.own_account()
        || Caller::of(*p).is_some_and(|c| match c {
            Caller::Key(scope, _) if scope != "admin" => false,
            c => c.has(|(users, _)| users).is_ok(),
        })
}

/// The routes the matrix covers so far (step 21): the auth area.
pub fn in_auth_area(info: &RouteInfo) -> bool {
    ["/api/auth", "/api/setup", "/api/users", "/api/access"]
        .iter()
        .any(|area| info.path == *area || info.path.starts_with(&format!("{area}/")))
}

/// What each covered row answers a caller it lets through, its needs made: a route's
/// success, or the answer its state makes it.
pub const SUCCESS: &[(&str, &str, u16)] = &[
    ("GET", "/api/setup", 200),
    // The world has its Admin, so setup is done: the 409 it gives anyone it lets through.
    ("POST", "/api/setup", 409),
    ("POST", "/api/auth/login", 200),
    ("POST", "/api/auth/logout", 204),
    ("GET", "/api/auth/me", 200),
    ("GET", "/api/auth/sessions", 200),
    ("DELETE", "/api/auth/sessions/{id}", 204),
    ("POST", "/api/auth/password", 204),
    ("GET", "/api/auth/keys", 200),
    ("POST", "/api/auth/keys", 201),
    ("DELETE", "/api/auth/keys/{id}", 204),
    ("POST", "/api/auth/keys/{id}/rotate", 201),
    ("GET", "/api/users", 200),
    ("POST", "/api/users", 201),
    ("GET", "/api/users/access", 200),
    ("GET", "/api/users/{id}", 200),
    ("PATCH", "/api/users/{id}", 200),
    ("DELETE", "/api/users/{id}", 204),
    ("GET", "/api/access", 200),
    ("GET", "/api/auth/shares", 200),
    ("DELETE", "/api/auth/shares", 200),
    ("DELETE", "/api/auth/shares/{share}", 204),
];

fn success(info: &RouteInfo) -> u16 {
    SUCCESS
        .iter()
        .find(|(m, path, _)| info.method == *m && info.path == *path)
        .map(|(_, _, status)| *status)
        .unwrap_or_else(|| {
            panic!(
                "{} {}: no success in SUCCESS (step 22)",
                info.method, info.path
            )
        })
}
