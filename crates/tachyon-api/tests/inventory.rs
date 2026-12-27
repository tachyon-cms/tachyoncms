//! The route table against the live router, and `security/routes.md` against the table.

mod common;

use std::collections::BTreeSet;
use std::net::SocketAddr;

use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, Response, StatusCode};
use sqlx::PgPool;
use tachyon_api::{LimitRule, LimitsConfig, Options, RouteInfo, Who, parse_rate, route_table};
use tower::ServiceExt;

const ID: &str = "0190f5d2-0000-7000-8000-000000000001";

const REGENERATE: &str = "TACHYON_WRITE_INVENTORY=1 SQLX_OFFLINE=true cargo test -p tachyon-api --test inventory security_routes_md_matches_the_table";

/// `path` with each parameter filled with a value the router matches.
fn concrete(path: &str) -> String {
    path.replace("{collection}", "posts")
        .replace("{slug}", "posts")
        .replace("{filename}", "a.png")
        .replace("{*path}", "x")
        .replace("{id}", ID)
        .replace("{vid}", ID)
        .replace("{share}", ID)
}

/// A request from one address, as the server sees a socket's peer.
fn request(method: Method, uri: &str, body: Option<&str>) -> Request<Body> {
    let peer = SocketAddr::new("203.0.113.9".parse().unwrap(), 40_000);
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .extension(axum::extract::ConnectInfo(peer));
    if body.is_some() {
        req = req.header("content-type", "application/json");
    }
    req.body(body.map_or_else(Body::empty, |b| Body::from(b.to_owned())))
        .unwrap()
}

async fn call(app: &Router, req: Request<Body>) -> Response<Body> {
    app.clone().oneshot(req).await.unwrap()
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn every_route_answers_as_routed(pool: PgPool) {
    let app = tachyon_api::router_with(pool, Options::default())
        .await
        .unwrap();
    let table = route_table();
    let mut seen = BTreeSet::new();
    for row in &table {
        assert!(
            seen.insert((row.method.to_string(), row.path)),
            "{} {} is in the table twice",
            row.method,
            row.path
        );
        let uri = concrete(row.path);
        let res = call(&app, request(row.method.clone(), &uri, row.sample.body)).await;
        let what = format!("{} {} ({uri}): {}", row.method, row.path, res.status());
        match row.limit {
            // Outside the session layer, so nothing tags it: not the fallback is enough.
            LimitRule::None => assert!(
                !matches!(
                    res.status(),
                    StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
                ),
                "{what}"
            ),
            // Tagged only when the router matched this path and method to this row.
            _ => assert_eq!(res.extensions().get::<RouteInfo>(), Some(row), "{what}"),
        }
    }
}

/// The per-address rule each row claims is the one `limits::guard` applies: a write under
/// `/api/` is counted unless exempt, a read there only for a bad credential, and nothing
/// outside the session layer.
#[test]
fn the_limit_column_matches_what_the_guard_counts() {
    for row in route_table() {
        let write = matches!(
            row.method,
            Method::POST | Method::PUT | Method::PATCH | Method::DELETE
        );
        let allowed: &[LimitRule] = match (row.path.starts_with("/api/"), write) {
            (true, true) => &[LimitRule::AnonymousWrites, LimitRule::Exempt],
            (true, false) => &[LimitRule::CredentialOnly],
            (false, _) => &[LimitRule::None],
        };
        assert!(
            allowed.contains(&row.limit),
            "{} {}: {:?}",
            row.method,
            row.path,
            row.limit
        );
        assert_ne!(row.who, Who::Host, "{} {} is served", row.method, row.path);
    }
}

/// S6 as corrected on 12-26: the preview and live-preview routes are counted, so only
/// login, logout and setup are exempt. Proved on a router whose write limit is 1 a minute.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_exemptions_are_the_spec_list(pool: PgPool) {
    let exempt: BTreeSet<(String, &str)> = route_table()
        .into_iter()
        .filter(|r| r.limit == LimitRule::Exempt)
        .map(|r| (r.method.to_string(), r.path))
        .collect();
    let spec: BTreeSet<(String, &str)> = [
        ("POST", "/api/auth/login"),
        ("POST", "/api/auth/logout"),
        ("POST", "/api/setup"),
    ]
    .into_iter()
    .map(|(m, p)| (m.to_owned(), p))
    .collect();
    assert_eq!(exempt, spec);

    let options = Options {
        limits: LimitsConfig {
            anonymous_writes: parse_rate("1/min").unwrap(),
            ..LimitsConfig::default()
        },
        ..Options::default()
    };
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    for (method, path) in &spec {
        let row = route_table()
            .into_iter()
            .find(|r| r.method == method.as_str() && r.path == *path)
            .unwrap();
        for _ in 0..3 {
            let req = request(Method::POST, path, row.sample.body);
            let res = call(&app, req).await;
            assert_ne!(res.status(), StatusCode::TOO_MANY_REQUESTS, "{path}");
        }
    }
    let counted: i64 =
        sqlx::query_scalar("SELECT count(*) FROM rate_counts WHERE rule = 'anonymous_writes'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(counted, 0);
    // The limit is live on this router: a write that isn't exempt is refused the second time.
    let write = || request(Method::POST, "/api/posts", Some(r#"{"title": "hi"}"#));
    assert_ne!(call(&app, write()).await.status(), 429);
    assert_eq!(call(&app, write()).await.status(), 429);
}

/// The Markdown `security/routes.md` holds for `table`.
fn markdown(table: &[RouteInfo]) -> String {
    let mut out = String::from(
        "# Route inventory\n\n\
         Every route the server answers, generated from the route table in \
         `crates/tachyon-api/src/routes.rs`. Don't edit this file: change the table, then \
         regenerate it with\n\n",
    );
    out += &format!("```sh\n{REGENERATE}\n```\n\n");
    out += "- **Who** is what the handler enforces. `Public` needs no identity. `Rules` \
            leaves it to the collection's access rules, so an anonymous caller may get \
            through. `SignedIn` needs an identity, and the handler may narrow it further, \
            such as to a session. `Users` and `Schemas` need that ability.\n\
            - **Limit** is the per-address rate rule. `AnonymousWrites`: counted by \
            `anonymous_writes` when the caller isn't signed in. `Exempt`: a write \
            `anonymous_writes` never counts. `CredentialOnly`: only `credential_failures` \
            can refuse it. `None`: outside the session layer, so no rate rule sees it. \
            Every route but `/healthz` and `/readyz` also takes an in-flight slot, and \
            any route behind the session layer counts a credential that doesn't resolve.\n\
            - **Document data** says whether a response can carry document content.\n\
            - **Needs** is what must exist before a sample request gets past validation.\n\
            - Every `GET` route also answers `HEAD`.\n\n\
            | Method | Path | Who | Limit | Document data | Needs |\n\
            |---|---|---|---|---|---|\n";
    for r in table {
        let needs: Vec<String> = r.sample.needs.iter().map(|n| format!("{n:?}")).collect();
        out += &format!(
            "| {} | `{}` | {:?} | {:?} | {} | {} |\n",
            r.method,
            r.path,
            r.who,
            r.limit,
            if r.document_data { "yes" } else { "no" },
            needs.join(", "),
        );
    }
    out
}

#[test]
fn security_routes_md_matches_the_table() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../security/routes.md");
    let want = markdown(&route_table());
    if std::env::var_os("TACHYON_WRITE_INVENTORY").is_some() {
        std::fs::create_dir_all(std::path::Path::new(path).parent().unwrap()).unwrap();
        std::fs::write(path, &want).unwrap();
    }
    let have = std::fs::read_to_string(path).unwrap_or_default();
    assert!(
        have == want,
        "security/routes.md doesn't match the route table; from the repository root, run\n\n    {REGENERATE}\n"
    );
}
