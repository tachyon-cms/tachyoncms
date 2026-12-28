//! The authorization matrix's callers (G4 item 1): each principal, the world that makes
//! them, and what each should get from a route, read off the route table's `Who`.
//!
//! Every request gets credentials of its own, made for it, so no row can spend another's:
//! a logout, a password change or a revoke only ever ends what its own request was given.
//! Fixtures a request needs are made fresh for it too (`needs::Site::make_as`), in the
//! row's one collection or global; those that belong to someone (a session, a key, a share
//! link, a user to act on) belong to the principal's own account, except for
//! `AuthorOther`, whose belong to another Author. Documents are an Author's own for
//! `AuthorOwn`, another Author's for `AuthorOther`, and the Admin's for everyone else.

#![allow(dead_code)] // the matrix uses all of it, other binaries none

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Mutex;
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
use crate::needs::{EMAIL, Made, Schemas, Site, call, request_from, sample_options};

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
    /// An API key of the Admin with these scopes (space-separated), `{collection}` filled
    /// with the row's collection or global (`posts` when the row makes neither), sent as a
    /// bearer token. Owned by an Admin, so only the scope narrows it.
    Key(&'static str),
    /// An API key of this account (`viewer` or `author`, see `USER_KEYS`) with this scope,
    /// sent as a bearer token: its owner's role still bounds it, so a scope can't widen it
    /// (Fable review I3). An Author's acts on the Author's own documents.
    UserKey(&'static str, &'static str),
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

/// Every scope an Admin's key can have, each a principal of its own; each verb again for a
/// collection that isn't the row's (`elsewhere`, which needn't exist), as a key's scopes
/// reach only what they name; `*`, which names every collection; and a key with two scopes,
/// which may do what either does.
pub const KEY_SCOPES: [&str; 13] = [
    "admin",
    "{collection}:read",
    "{collection}:read:drafts",
    "{collection}:write",
    "{collection}:publish",
    "{collection}:share",
    "elsewhere:read",
    "elsewhere:read:drafts",
    "elsewhere:write",
    "elsewhere:publish",
    "elsewhere:share",
    "*:read",
    "{collection}:read:drafts {collection}:publish",
];

/// Keys of non-Admins, (owner, scope), every content scope: a Viewer's and an Author's.
pub const USER_KEYS: [(&str, &str); 8] = [
    ("viewer", "{collection}:write"),
    ("viewer", "{collection}:publish"),
    ("viewer", "{collection}:read:drafts"),
    ("viewer", "{collection}:share"),
    ("author", "{collection}:write"),
    ("author", "{collection}:publish"),
    ("author", "{collection}:read:drafts"),
    ("author", "{collection}:share"),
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
        all.extend(USER_KEYS.map(|(owner, scope)| P::UserKey(owner, scope)));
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

    /// Whether the documents a row makes for it are its own (an Author's own-only rights
    /// reach them).
    pub fn owns_docs(self) -> bool {
        self.doc_writer() == "author"
    }

    /// Whether it holds no live credential: signed out, a stale cookie, a dead token.
    pub fn unauthenticated(self) -> bool {
        matches!(
            self,
            P::Anonymous | P::ExpiredSession | P::DeletedUser | P::RevokedKey
        )
    }

    /// Who writes the documents a row makes for this principal: an Author's own, another
    /// Author's, else the Admin's (so a bearer Author's are someone else's too).
    fn doc_writer(self) -> &'static str {
        match self {
            P::AuthorOwn | P::UserKey("author", _) => "author",
            P::AuthorOther => "author2",
            _ => "admin",
        }
    }

    /// Whose the fixtures a row makes for this principal are.
    fn owner(self) -> &'static str {
        match self {
            P::AuthorOther => "author2",
            P::EditorAdminKey => "keyowner",
            P::UserKey(owner, _) => owner,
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
    /// The collection and global each row's requests make their documents in, by row.
    schemas: Mutex<HashMap<String, Schemas>>,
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
        schemas: Mutex::default(),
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
    pub async fn share(&self, owner: Uuid, slug: &str, doc: Option<&str>) -> String {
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
        let writer = cookie(&self.session(self.ids[p.doc_writer()]).await.1);
        // Each request of a row makes its documents in the row's one collection or global:
        // a schema made per request would cost most of the matrix's time. Not on a
        // schema's own rows, which change or delete it.
        let key = format!("{} {}", row.method, row.path);
        let reuse = match row.path.starts_with("/api/admin/collections/") {
            true => Schemas::default(),
            false => self
                .schemas
                .lock()
                .unwrap()
                .get(&key)
                .cloned()
                .unwrap_or_default(),
        };
        let mut made = self.site.make_as(n, &shared, &writer, reuse).await;
        self.schemas.lock().unwrap().insert(
            key,
            Schemas {
                collection: made.collection.clone(),
                global: made.global.clone(),
            },
        );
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
        // A create's sample names one email or slug; each create here gets its own, so
        // the second caller let through isn't told it's taken.
        let unique = match (row.method.as_str(), row.path) {
            ("POST", "/api/users") => Some(("ed@example.com", format!("ed{n}@example.com"))),
            ("POST", "/api/admin/collections") => Some((r#""made""#, format!(r#""made{n}""#))),
            ("POST", "/api/admin/roles") => Some((r#""writer""#, format!(r#""writer{n}""#))),
            _ => None,
        };
        if let Some((one, own)) = unique {
            body = body.map(|b| b.replace(one, &own));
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
                let scopes = key_scopes(scope, collection);
                bearer = Some(self.key(self.ids["admin"], &scopes).await.1);
            }
            P::UserKey(owner, scope) => {
                let scopes = key_scopes(scope, collection);
                bearer = Some(self.key(self.ids[owner], &scopes).await.1);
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

/// A key principal's scopes, `{collection}` filled with `collection`.
pub fn key_scopes(scope: &str, collection: &str) -> Vec<String> {
    scope
        .split_whitespace()
        .map(|s| s.replace("{collection}", collection))
        .collect()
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

/// What a caller is, as far as `Who` and the content rules ask.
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
            P::UserKey(owner, scope) => Caller::Key(scope, owner),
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

    /// The refusal that says why: sign in first, or not allowed.
    fn refuse(&self) -> u16 {
        match self {
            Caller::Nobody => 401,
            _ => 403,
        }
    }

    /// Whether a key's scope covers `act` on the row's collection or global; anyone
    /// else's credential has no scope to narrow it.
    fn scoped(&self, act: Act) -> bool {
        match self {
            Caller::Key(scope, _) => scope_allows(scope, act),
            _ => true,
        }
    }

    /// What the role defaults say to `act`: signed out's, a session's role's, or a key's
    /// owner's, whatever its scope.
    fn by_role(&self, act: Act) -> Grant {
        match self {
            Caller::Nobody => role_grant(None, act),
            Caller::Session(role) | Caller::Key(_, role) => role_grant(Some(role), act),
        }
    }

    /// `by_role`, narrowed by a key's scope.
    fn grant(&self, act: Act) -> Grant {
        match self.scoped(act) {
            true => self.by_role(act),
            false => Grant::No,
        }
    }
}

/// What `role` may do beyond content: (Users, Schemas). Only the built-in Admin has either.
fn abilities(role: &str) -> (bool, bool) {
    (role == "admin", role == "admin")
}

/// Something a content route does (`tachyon_core::auth::Action`, content only).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Read,
    Create,
    Update,
    Delete,
    UpdateGlobal,
    ReadDrafts,
    ReadVersions,
    Publish,
}

/// A role default's answer: yes, only on documents the caller created, or no.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Grant {
    Yes,
    Own,
    No,
}

/// The defaults a collection or global with no `access` rules goes by, as
/// `tachyon_core::auth::Content` documents them on the built-in roles: anyone may read, signed
/// out included; a Viewer only reads; an Author creates, and changes, deletes and reads the
/// drafts and history of only what they created, and never publishes or changes a global;
/// an Editor and an Admin do everything.
fn role_grant(role: Option<&str>, act: Act) -> Grant {
    use Act::*;
    match (role, act) {
        (_, Read) => Grant::Yes,
        (None | Some("viewer"), _) => Grant::No,
        (Some("author"), Create) => Grant::Yes,
        (Some("author"), Update | Delete | ReadDrafts | ReadVersions) => Grant::Own,
        (Some("author"), UpdateGlobal | Publish) => Grant::No,
        (Some("editor" | "admin"), _) => Grant::Yes,
        (Some(role), _) => panic!("no defaults for role {role}"),
    }
}

/// What a key's scope lets it do on the row's collection or global, as `Scope`'s docs say:
/// `read` reads; `read:drafts` reads drafts too; `write` creates, changes and deletes,
/// reading drafts and versions too, but never publishes; `publish` publishes and nothing
/// else; `share` reads drafts and shares; `admin` anything. A scope naming another
/// collection reaches nothing here.
/// `*` covers every collection, the row's included. A key with several scopes may do what
/// any one of them does.
pub fn scope_allows(scope: &str, act: Act) -> bool {
    use Act::*;
    scope.split_whitespace().any(|one| {
        let one = match one.strip_prefix("*:") {
            Some(verb) => format!("{{collection}}:{verb}"),
            None => one.to_owned(),
        };
        match one.as_str() {
            "admin" => true,
            "{collection}:read" => act == Read,
            "{collection}:read:drafts" | "{collection}:share" => matches!(act, Read | ReadDrafts),
            "{collection}:write" => act != Publish,
            "{collection}:publish" => act == Publish,
            s if s.starts_with("elsewhere:") => false,
            s => panic!("no scope {s}"),
        }
    })
}

/// What `p` should get from `info`'s sample, its needs made for `p`:
///
/// - Outside the session layer (`LimitRule::None`) no credential is read: the route's
///   own answer, for everyone.
/// - A credential sent as a bearer that doesn't resolve is a 401 on every other route
///   (`principal::resolve`), and a preview token or share link off its allowlist the 404
///   a missing document gets. Every row works on fixtures of its own, never the one
///   document a token is for, so that's every row (their own document is
///   `tokens_reach_only_their_document`).
/// - Then `Who`: 401 with no identity, 403 with one lacking the right, else the route's
///   answer. A stale cookie is no identity. A session's form (cookie or bearer) never
///   changes the answer: only `resolve`'s `Origin` check reads it, and the matrix sends
///   cookies with our `Origin`.
/// - Then, on a route with a collection or global in its path, that one's rules
///   (`content`): the row's fixtures have no `access` rules, so the role defaults decide,
///   narrowed by a key's scope.
/// - Past the gate, a fixture that isn't the caller's (`AuthorOther`'s session, key or
///   share link) is a 404, as one that isn't there.
pub fn expected(info: &RouteInfo, p: &P) -> u16 {
    if info.limit == LimitRule::None {
        return success(info);
    }
    let Some(caller) = Caller::of(*p) else {
        return match p {
            P::RevokedKey => 401,
            _ => 404,
        };
    };
    let gate: Result<(), u16> = match info.who {
        Who::Public => Ok(()),
        Who::Rules => Ok(()),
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
            Caller::Session(_) | Caller::Key("admin", _) => Ok(()),
            // For the row's collection on a document's or global's routes; any on
            // `/api/auth/shares`.
            Caller::Key("{collection}:share", _) => Ok(()),
            Caller::Key(scope, _)
                if scope.ends_with(":share") && info.path.starts_with("/api/auth/shares") =>
            {
                Ok(())
            }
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
    if let Some(status) = content(info, p, &caller) {
        return status;
    }
    let theirs = [Need::Session, Need::Key, Need::Share];
    if *p == P::AuthorOther && info.sample.needs.iter().any(|n| theirs.contains(n)) {
        return 404;
    }
    success(info)
}

/// What a route's collection or global decides once `Who` has let `caller` through, or
/// `None` where it decides nothing. Each answer is the handler's documented order of
/// checks, read against the role defaults (`role_grant`) and a key's scope
/// (`scope_allows`):
///
/// - A key's scope is checked first, before anything about the document: its 403.
/// - A refusal for the whole collection or global says why: 401 signed out, else 403.
/// - A document the caller can't read, in the copy the route works on, is a 404, as one
///   that isn't there. A document's draft they can't read, when they can read what's
///   published, is theirs to know about: a 403. A global's existence isn't secret, so its
///   refusals stay 401 or 403.
/// - An own-only right reaches only what the caller created: here, only `AuthorOwn`'s
///   documents. Nobody created a global, so it reaches no global.
/// - Publishing and sharing read the draft with the owner's rights, not a key's: its
///   scope only gates the route (Ruling T1-2, D11).
fn content(info: &RouteInfo, p: &P, caller: &Caller) -> Option<u16> {
    use Act::*;
    let global = info.path.starts_with("/api/globals/");
    let published = info.sample.needs.contains(&Need::Published);
    let own = p.owns_docs() && !global;
    let refuse = caller.refuse();
    let scoped = |a| caller.scoped(a);
    let reach = |g: Grant| match g {
        Grant::Yes => true,
        Grant::Own => !global,
        Grant::No => false,
    };
    // `a` on some document of the collection (own-only counts), or on the global.
    let coll = |a| reach(caller.grant(a));
    // `a` on this document.
    let may = |a| match caller.grant(a) {
        Grant::Yes => true,
        Grant::Own => own,
        Grant::No => false,
    };
    let owner_may = |a| match caller.by_role(a) {
        Grant::Yes => true,
        Grant::Own => own,
        Grant::No => false,
    };
    let draft = may(Read) && may(ReadDrafts);
    let sees = draft || (published && may(Read));
    // This document's draft can't be read: a 404, or a 403 when what's published can be.
    let unseen = || match published && may(Read) {
        true => refuse,
        false => 404,
    };
    let ok = success(info);
    let publish = || {
        if !scoped(Publish) {
            403
        } else if caller.grant(Publish) != Grant::Yes {
            refuse
        } else if !(owner_may(Read) && owner_may(ReadDrafts)) {
            unseen()
        } else {
            ok
        }
    };
    // An update or delete: refused for the whole collection first, then this document.
    let write = |a| {
        if !scoped(a) {
            403
        } else if !coll(a) || !coll(ReadDrafts) {
            refuse
        } else if !(may(a) && draft) {
            unseen()
        } else {
            ok
        }
    };
    // Past versions (`versions_of`): refused and missing are both a 404 for a document,
    // a refusal for a global.
    let versions = || {
        if !scoped(ReadVersions) {
            403
        } else if !coll(Read) || !coll(ReadVersions) {
            if global { refuse } else { 404 }
        } else if !(sees && may(ReadVersions)) {
            404
        } else {
            ok
        }
    };
    // Anything at all: `/api/access` leaves out a collection whose answers are all false.
    let anything = [
        Read,
        Create,
        Update,
        Delete,
        ReadDrafts,
        ReadVersions,
        Publish,
    ]
    .into_iter()
    .any(coll);
    let doc_id = info.path.contains("{id}");
    Some(match (info.method.as_str(), info.path) {
        ("GET", "/api/access") => 200,
        // A 404 only when the caller may do nothing at all with users
        // (`access::many_report`). Everyone may read profiles by role, as content
        // (`Access::allows_in`), so only a key's scopes take that away: only `admin` and a
        // `*` scope cover `users` (README, "Who can do what": a key needs a scope that
        // covers `users`). Which ids it then answers is narrower: `lists_user`.
        ("GET", "/api/users/access") => match caller {
            Caller::Key(scope, _) if !covers_users(scope) => 404,
            _ => 200,
        },
        // A key reaches only the links of collections its scopes may share in.
        ("DELETE", "/api/auth/shares/{share}") => match caller {
            Caller::Key("elsewhere:share", _) => 404,
            _ => return None,
        },
        // A schema shown only where the caller may read something (`collections::shown`).
        ("GET", "/api/admin/collections/{slug}") => match coll(Read) {
            true => ok,
            false => 404,
        },

        ("GET", "/api/{collection}") | ("GET", "/api/globals/{slug}") => match coll(Read) {
            true => ok,
            false => refuse,
        },
        ("POST", "/api/{collection}") => match caller.grant(Create) {
            Grant::Yes => ok,
            _ => refuse,
        },
        ("POST", "/api/upload-instructions" | "/api/{collection}/upload-instructions") => {
            match (caller, caller.grant(Create)) {
                // Instructions are for someone signed in, whatever the rules say.
                (Caller::Nobody, _) => 401,
                (_, Grant::Yes) => ok,
                _ => 403,
            }
        }
        ("POST", "/api/publish-batch")
        | ("POST", "/api/{collection}/{id}/publish" | "/api/{collection}/{id}/unpublish")
        | ("POST", "/api/globals/{slug}/publish" | "/api/globals/{slug}/unpublish")
        | ("PUT" | "DELETE", "/api/{collection}/{id}/schedule" | "/api/globals/{slug}/schedule") => {
            publish()
        }
        // The trash takes `delete` for everything, and the draft a delete judges.
        (_, "/api/{collection}/trash" | "/api/{collection}/trash/{id}")
        | ("POST", "/api/{collection}/trash/{id}/restore") => {
            if !scoped(Delete) {
                403
            } else if !coll(Delete) || !coll(ReadDrafts) {
                refuse
            } else if doc_id && !(may(Delete) && may(ReadDrafts)) {
                404
            } else {
                ok
            }
        }
        ("GET", "/api/{collection}/access" | "/api/globals/{slug}/access") => match anything {
            true => ok,
            false => 404,
        },
        ("GET", "/api/{collection}/file/{filename}") => {
            if !scoped(Read) {
                403
            } else if !coll(Read) {
                refuse
            } else {
                ok
            }
        }
        ("GET", "/api/{collection}/{id}") | ("GET", "/api/{collection}/{id}/schedule") => {
            let act = match info.path.ends_with("/schedule") {
                true => ReadDrafts,
                false => Read,
            };
            if !scoped(act) {
                403
            } else if !coll(ReadDrafts) {
                refuse
            } else if !draft {
                404
            } else {
                ok
            }
        }
        ("PATCH", "/api/{collection}/{id}") => write(Update),
        ("DELETE", "/api/{collection}/{id}") => write(Delete),
        // Its access answer, for a document the caller can't read in either copy, is the
        // 404 of one that isn't there, a key's scope included.
        ("GET", "/api/{collection}/{id}/access") => match sees {
            true => ok,
            false => 404,
        },
        ("GET", "/api/{collection}/{id}/references") => {
            if !scoped(Read) {
                403
            } else if !sees {
                404
            } else {
                ok
            }
        }
        ("GET", "/api/{collection}/{id}/versions" | "/api/{collection}/{id}/versions/{vid}")
        | ("GET", "/api/globals/{slug}/versions" | "/api/globals/{slug}/versions/{vid}") => {
            versions()
        }
        ("GET", "/api/{collection}/{id}/diff" | "/api/globals/{slug}/diff") => {
            if !scoped(Read) {
                403
            } else {
                versions()
            }
        }
        ("POST", "/api/{collection}/{id}/versions/{vid}/restore") => {
            if !scoped(Update) {
                403
            } else if !coll(Update) || !coll(ReadDrafts) {
                refuse
            } else if versions() != ok {
                versions()
            } else if !(may(Update) && draft) {
                unseen()
            } else {
                ok
            }
        }
        ("POST", "/api/globals/{slug}/versions/{vid}/restore") => {
            if !scoped(UpdateGlobal) {
                403
            } else if versions() != ok {
                versions()
            } else if !coll(UpdateGlobal) || !coll(ReadDrafts) {
                refuse
            } else {
                ok
            }
        }
        ("PATCH", "/api/globals/{slug}") => {
            if !scoped(UpdateGlobal) {
                403
            } else if !coll(UpdateGlobal) || !coll(ReadDrafts) {
                refuse
            } else {
                ok
            }
        }
        ("GET", "/api/globals/{slug}/schedule") => {
            if !scoped(ReadDrafts) {
                403
            } else if !coll(ReadDrafts) {
                refuse
            } else {
                ok
            }
        }
        // A preview or live preview reads the draft as the caller may: refused for the
        // whole collection or global with a 403, a document they can't read a 404.
        ("POST", "/api/{collection}/{id}/preview" | "/api/{collection}/{id}/live-preview")
        | ("POST", "/api/globals/{slug}/preview" | "/api/globals/{slug}/live-preview") => {
            if !coll(Read) {
                refuse
            } else if !coll(ReadDrafts) {
                403
            } else if !draft {
                404
            } else {
                ok
            }
        }
        // A document's share routes read its draft as the caller may, and one they can't
        // is as missing as one that isn't there; a global's stay refusals. Minting also
        // takes the right to publish it, with the owner's rights.
        (m, "/api/{collection}/{id}/share" | "/api/{collection}/{id}/share/{share}")
        | (m, "/api/globals/{slug}/share" | "/api/globals/{slug}/share/{share}") => {
            if !draft {
                if global { refuse } else { 404 }
            } else if m == "POST" && !owner_may(Publish) {
                403
            } else {
                ok
            }
        }
        // A route whose collection or global decides must have its rules written above:
        // `Who::Rules` names no identity, so falling through would expect every caller,
        // signed out included, to succeed (Fable review C1).
        _ if decided_by_rules(info) => panic!(
            "{} {}: no rules written for this route in `principals::content`",
            info.method, info.path
        ),
        _ => return None,
    })
}

/// Whether a route's answer turns on a collection's or global's rules: its `Who` says so,
/// or its path names one. Each such row needs its own arm in `content`.
pub fn decided_by_rules(info: &RouteInfo) -> bool {
    info.who == Who::Rules
        || info.path.contains("{collection}")
        || info.path.starts_with("/api/globals/")
}

/// The only rows anyone without a live credential (signed out, a stale cookie, a dead
/// token) may get a 2xx from, each with why. Every other 2xx such a caller gets fails the
/// matrix, whatever `expected` says: a new row is open to visitors only once it's added
/// here by hand, which is the review the route deserves (Fable review C1).
pub const ANONYMOUS_MAY: &[(&str, &str, &str)] = &[
    (
        "GET",
        "/api/setup",
        "says whether setup is done, before any account exists",
    ),
    (
        "POST",
        "/api/auth/login",
        "signing in is how a visitor stops being one",
    ),
    (
        "GET",
        "/api/access",
        "what a visitor may do: the README's public answer",
    ),
    (
        "GET",
        "/api/users/access",
        "profiles read as content; `{}` to a visitor (body checked)",
    ),
    (
        "GET",
        "/api/{collection}",
        "anyone may read unless a rule says otherwise",
    ),
    (
        "GET",
        "/api/{collection}/{id}",
        "anyone may read unless a rule says otherwise",
    ),
    (
        "GET",
        "/api/{collection}/{id}/references",
        "a readable document's public links",
    ),
    (
        "GET",
        "/api/{collection}/{id}/access",
        "a visitor's own answer on a readable document",
    ),
    (
        "GET",
        "/api/{collection}/access",
        "a visitor's own answers, listing only what they read",
    ),
    (
        "GET",
        "/api/{collection}/file/{filename}",
        "a readable document's file",
    ),
    (
        "POST",
        "/api/{collection}",
        "a `create` rule may open a collection to visitors (a form)",
    ),
    (
        "GET",
        "/api/globals/{slug}",
        "anyone may read unless a rule says otherwise",
    ),
    (
        "GET",
        "/api/globals/{slug}/access",
        "a visitor's own answer on a global",
    ),
    ("GET", "/healthz", "probe, outside the session layer"),
    ("HEAD", "/healthz", "probe, outside the session layer"),
    ("GET", "/readyz", "probe, outside the session layer"),
    ("HEAD", "/readyz", "probe, outside the session layer"),
];

/// Whether `ANONYMOUS_MAY` lets a caller without a live credential have a 2xx from `info`.
pub fn anonymous_may(info: &RouteInfo) -> bool {
    ANONYMOUS_MAY
        .iter()
        .any(|(m, path, _)| info.method == *m && info.path == *path)
}

/// Whether a key's scopes name `users`: `admin`, or one for every collection (`*`).
fn covers_users(scope: &str) -> bool {
    scope
        .split_whitespace()
        .any(|s| s == "admin" || s.starts_with("*:"))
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

/// Which of the matrix's tests a row belongs to: each row is in exactly one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Area {
    /// `/api/auth`, `/api/setup`, `/api/users`, `/api/access`.
    Auth,
    /// A collection's documents: `/api/{collection}/...`, the batch publish and the
    /// upload instructions.
    Content,
    /// `/api/globals/...`.
    Global,
    /// Everything else: schemas, jobs, upload limits, roles, the admin app's files and the
    /// probes.
    Admin,
}

pub fn area(info: &RouteInfo) -> Area {
    let under = |area: &str| info.path == area || info.path.starts_with(&format!("{area}/"));
    if ["/api/auth", "/api/setup", "/api/users", "/api/access"]
        .into_iter()
        .any(under)
    {
        Area::Auth
    } else if under("/api/globals") {
        Area::Global
    } else if under("/api/{collection}")
        || ["/api/publish-batch", "/api/upload-instructions"].contains(&info.path)
    {
        Area::Content
    } else {
        Area::Admin
    }
}

/// Who `p` is to a collection's rules, once `resolve` has let it through: the role they
/// read (signed out is none; a key's is its owner's) and a key's one scope. `None` for a
/// principal refused before any rule is read: a token off its document, a revoked key.
pub fn to_rules(p: &P) -> Option<(Option<&'static str>, Option<&'static str>)> {
    Some(match Caller::of(*p)? {
        Caller::Nobody => (None, None),
        Caller::Session(role) => (Some(role), None),
        Caller::Key(scope, role) => (Some(role), Some(scope)),
    })
}

/// Whether the role defaults, narrowed by a key's scope, let `p` do `act` on any document
/// of a collection with no rule for it, someone else's included (an own-only right is no).
pub fn grants(p: &P, act: Act) -> bool {
    Caller::of(*p).is_some_and(|c| c.grant(act) == Grant::Yes)
}

/// Whether `p`'s key scope (if it has one) covers `act`; any other live credential has no
/// scope to narrow it. A token or a dead key covers nothing.
pub fn scoped(p: &P, act: Act) -> bool {
    Caller::of(*p).is_some_and(|c| c.scoped(act))
}

/// Whether `p` presents a key whose scopes may publish without `admin`: such a key judges
/// what it publishes with its owner's rights, so it publishes what it can't read
/// (README: "It checks what it publishes with its owner's rights, and its answers hold
/// only the document's `id`").
pub fn publishing_key(p: &P) -> bool {
    match p {
        P::Key(scope) | P::UserKey(_, scope) => {
            scope.split_whitespace().any(|s| s.ends_with(":publish"))
        }
        _ => false,
    }
}

/// Whether `p` may read the row's document in some copy, as `/api/{collection}/access`
/// lists it: its draft (the read and `readDrafts` defaults, an own-only one on
/// `AuthorOwn`'s alone), or what's published where it is.
pub fn reads_document(info: &RouteInfo, p: &P) -> bool {
    let Some(caller) = Caller::of(*p) else {
        return false;
    };
    let may = |a| match caller.grant(a) {
        Grant::Yes => true,
        Grant::Own => p.owns_docs(),
        Grant::No => false,
    };
    let published = info.sample.needs.contains(&Need::Published);
    may(Act::Read) && (may(Act::ReadDrafts) || published)
}

/// Whether `json` holds, anywhere, a value the rows' documents are written with
/// (`needs::Site::make`): a refusal must carry none.
pub fn holds_document_value(json: &Value) -> bool {
    match json {
        Value::String(s) => ["hi", "edited", "gone"].contains(&s.as_str()),
        Value::Array(items) => items.iter().any(holds_document_value),
        Value::Object(map) => map.values().any(holds_document_value),
        _ => false,
    }
}

/// What each row answers a caller it lets through, its needs made: a route's success, or
/// the answer its state makes it.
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
    ("GET", "/api/admin/collections", 200),
    ("POST", "/api/admin/collections", 201),
    ("GET", "/api/admin/collections/{slug}", 200),
    ("PUT", "/api/admin/collections/{slug}", 200),
    ("DELETE", "/api/admin/collections/{slug}", 204),
    ("POST", "/api/admin/collections/{slug}/preview", 200),
    ("POST", "/api/admin/collections/{slug}/delete-preview", 200),
    ("GET", "/api/admin/jobs", 200),
    ("GET", "/api/admin/jobs/{id}", 200),
    ("POST", "/api/admin/jobs/{id}/retry", 200),
    ("POST", "/api/admin/jobs/{id}/cancel", 200),
    ("GET", "/api/admin/uploads", 200),
    ("GET", "/api/globals/{slug}", 200),
    ("PATCH", "/api/globals/{slug}", 200),
    ("POST", "/api/globals/{slug}/publish", 200),
    ("POST", "/api/globals/{slug}/unpublish", 200),
    ("GET", "/api/globals/{slug}/versions", 200),
    ("GET", "/api/globals/{slug}/versions/{vid}", 200),
    ("POST", "/api/globals/{slug}/versions/{vid}/restore", 200),
    ("GET", "/api/globals/{slug}/diff", 200),
    ("GET", "/api/globals/{slug}/access", 200),
    ("POST", "/api/globals/{slug}/preview", 200),
    ("POST", "/api/globals/{slug}/share", 201),
    ("DELETE", "/api/globals/{slug}/share", 200),
    ("GET", "/api/globals/{slug}/share", 200),
    ("DELETE", "/api/globals/{slug}/share/{share}", 204),
    ("POST", "/api/globals/{slug}/live-preview", 200),
    ("PUT", "/api/globals/{slug}/schedule", 200),
    ("GET", "/api/globals/{slug}/schedule", 200),
    ("DELETE", "/api/globals/{slug}/schedule", 204),
    ("GET", "/api/{collection}", 200),
    ("POST", "/api/{collection}", 201),
    ("POST", "/api/publish-batch", 200),
    ("POST", "/api/upload-instructions", 200),
    ("POST", "/api/{collection}/upload-instructions", 200),
    ("GET", "/api/{collection}/trash", 200),
    ("DELETE", "/api/{collection}/trash", 200),
    ("DELETE", "/api/{collection}/trash/{id}", 204),
    ("GET", "/api/{collection}/access", 200),
    ("GET", "/api/{collection}/file/{filename}", 200),
    ("POST", "/api/{collection}/trash/{id}/restore", 200),
    ("GET", "/api/{collection}/{id}", 200),
    ("PATCH", "/api/{collection}/{id}", 200),
    ("DELETE", "/api/{collection}/{id}", 204),
    ("GET", "/api/{collection}/{id}/references", 200),
    ("POST", "/api/{collection}/{id}/publish", 200),
    ("POST", "/api/{collection}/{id}/unpublish", 200),
    ("GET", "/api/{collection}/{id}/versions", 200),
    ("GET", "/api/{collection}/{id}/versions/{vid}", 200),
    ("POST", "/api/{collection}/{id}/versions/{vid}/restore", 200),
    ("GET", "/api/{collection}/{id}/diff", 200),
    ("GET", "/api/{collection}/{id}/access", 200),
    ("POST", "/api/{collection}/{id}/preview", 200),
    ("POST", "/api/{collection}/{id}/share", 201),
    ("DELETE", "/api/{collection}/{id}/share", 200),
    ("GET", "/api/{collection}/{id}/share", 200),
    ("DELETE", "/api/{collection}/{id}/share/{share}", 204),
    ("POST", "/api/{collection}/{id}/live-preview", 200),
    ("PUT", "/api/{collection}/{id}/schedule", 200),
    ("GET", "/api/{collection}/{id}/schedule", 200),
    ("DELETE", "/api/{collection}/{id}/schedule", 204),
    ("GET", "/api/admin/roles", 200),
    ("POST", "/api/admin/roles", 201),
    ("PUT", "/api/admin/roles/{slug}", 200),
    ("DELETE", "/api/admin/roles/{slug}", 204),
    // To the admin app.
    ("GET", "/", 307),
    ("GET", "/admin", 307),
    // The tests' server has no admin build to serve, whoever asks.
    ("GET", "/admin/", 503),
    ("GET", "/admin/{*path}", 503),
    ("GET", "/healthz", 200),
    ("HEAD", "/healthz", 200),
    ("GET", "/readyz", 200),
    ("HEAD", "/readyz", 200),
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
