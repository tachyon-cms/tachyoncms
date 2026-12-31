//! A TachyonCMS server in this process, on a `sqlx::test` database, for the client
//! commands' tests. Integration tests take it with `mod support;`; the binary's own tests
//! with `#[path = "../../tests/support/mod.rs"]`. Callers pass
//! `#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]`.
#![allow(dead_code)] // each test uses a different subset of these helpers

use reqwest::Method;
use serde_json::{Value, json};
use sqlx::PgPool;

pub const PASSWORD: &str = "a long enough passphrase";

/// The server's first Admin, signed in with a bearer session.
pub struct Admin {
    pub base: String,
    http: reqwest::Client,
    /// The server's own pool.
    pool: PgPool,
    /// `close` ran, or there's nothing to close.
    closed: bool,
}

/// Forgetting `close` would leave the test database to race its drop, so it fails the test.
impl Drop for Admin {
    fn drop(&mut self) {
        if !self.closed && !std::thread::panicking() {
            panic!("end the test with admin.close().await, so its database can be dropped");
        }
    }
}

impl Admin {
    /// Closes the server's pool, so `sqlx::test` can drop the test database. Call it last.
    pub async fn close(mut self) {
        self.pool.close().await;
        self.closed = true;
    }

    /// `method` on `path` (like `/api/posts`) with `body` as JSON: the status and the JSON
    /// answer (null when empty).
    pub async fn send(&self, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut req = self.http.request(method, format!("{}{path}", self.base));
        if let Some(body) = body {
            req = req.json(&body);
        }
        let res = req.send().await.unwrap();
        let status = res.status().as_u16();
        let bytes = res.bytes().await.unwrap();
        let json = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, json)
    }
}

/// The API on `pool`, migrated, served on a free loopback port until the test ends, and
/// set up with its first Admin.
pub async fn serve(pool: PgPool) -> (u16, Admin) {
    serve_with(pool, tachyon_api::Options::default()).await
}

/// [`serve`], with `options`.
pub async fn serve_with(pool: PgPool, options: tachyon_api::Options) -> (u16, Admin) {
    // `sqlx::test` pools share one 20-connection cap across every test running at once, and
    // each server's background work holds some, so a request could wait past its timeout.
    // So the server gets its own pool. A test closes it with `Admin::close`; one that
    // panics first has it closed when sqlx closes the test's pool.
    let own = sqlx::postgres::PgPoolOptions::new()
        .max_connections(8)
        .idle_timeout(std::time::Duration::from_secs(1))
        .connect_with((*pool.connect_options()).clone())
        .await
        .unwrap();
    let closing = own.clone();
    tokio::spawn(async move {
        pool.close_event().await;
        closing.close().await;
    });
    let pool = own;
    tachyon_db::MIGRATOR.run(&pool).await.unwrap();
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    // The peer's address, as `tachyon serve` gives it.
    let app = app.into_make_service_with_connect_info::<std::net::SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let base = format!("http://127.0.0.1:{port}");
    let anon = Admin {
        base: base.clone(),
        http: reqwest::Client::builder().no_proxy().build().unwrap(),
        pool: pool.clone(),
        closed: true,
    };
    let (email, password) = ("admin@example.com", PASSWORD);
    let token = tachyon_api::auth::setup_token::replace(&pool)
        .await
        .unwrap();
    let setup = json!({"email": email, "name": "Ada", "password": password, "token": token});
    let (status, res) = anon.send(Method::POST, "/api/setup", Some(setup)).await;
    assert_eq!(status, 201, "setup: {res}");
    let login = json!({"email": email, "password": password, "bearer": true});
    let (status, res) = anon
        .send(Method::POST, "/api/auth/login", Some(login))
        .await;
    assert_eq!(status, 200, "login: {res}");
    let bearer = format!("Bearer {}", res["token"].as_str().unwrap());
    let headers = reqwest::header::HeaderMap::from_iter([(
        reqwest::header::AUTHORIZATION,
        bearer.parse().unwrap(),
    )]);
    let http = reqwest::Client::builder()
        .no_proxy()
        .default_headers(headers)
        .build()
        .unwrap();
    (
        port,
        Admin {
            base,
            http,
            pool,
            closed: false,
        },
    )
}

/// A new API key of `admin`'s with `scopes` (like `posts:read:drafts`): its secret.
pub async fn key(admin: &Admin, scopes: &[&str]) -> String {
    let owned: Vec<String> = scopes.iter().map(|s| (*s).to_owned()).collect();
    if let Err(e) = tachyon_core::auth::parse_scopes(&owned) {
        panic!("{e}");
    }
    let body = json!({"name": "push", "scopes": scopes});
    let (status, res) = admin.send(Method::POST, "/api/auth/keys", Some(body)).await;
    assert_eq!(status, 201, "key {scopes:?}: {res}");
    res["key"].as_str().unwrap().to_owned()
}

/// A key with `scopes` of a new user with `role` (`editor`, `author`, `viewer`), whom
/// collection access rules bind, as they never bind an Admin: its secret.
pub async fn user_key(admin: &Admin, role: &str, scopes: &[&str]) -> String {
    let email = format!("{role}@example.com");
    let user = json!({"email": email, "name": role, "password": PASSWORD, "role": role});
    let (status, res) = admin.send(Method::POST, "/api/users", Some(user)).await;
    assert_eq!(status, 201, "user {role}: {res}");
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let login = json!({"email": email, "password": PASSWORD, "bearer": true});
    let res: Value = (http
        .post(format!("{}/api/auth/login", admin.base))
        .json(&login))
    .send()
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    let token = res["token"]
        .as_str()
        .unwrap_or_else(|| panic!("login: {res}"));
    let body = json!({"name": "push", "scopes": scopes});
    let res: Value = (http.post(format!("{}/api/auth/keys", admin.base)))
        .bearer_auth(token)
        .json(&body)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    res["key"]
        .as_str()
        .unwrap_or_else(|| panic!("key: {res}"))
        .to_owned()
}

/// Creates the collection or global `schema` describes, or changes it to `schema` when its
/// slug exists, confirming whatever the change asks to confirm.
pub async fn apply_schema(admin: &Admin, schema: Value) {
    let slug = schema["slug"].as_str().unwrap().to_owned();
    let at = format!("/api/admin/collections/{slug}");
    let (ok, res) = match admin.send(Method::GET, &at, None).await.0 {
        404 => {
            let (status, res) = admin
                .send(Method::POST, "/api/admin/collections", Some(schema))
                .await;
            (status == 201, res)
        }
        _ => {
            let change = json!({"schema": schema, "confirm": true});
            let (status, res) = admin.send(Method::PUT, &at, Some(change)).await;
            (status == 200, res)
        }
    };
    assert!(ok, "schema {slug}: {res}");
}
