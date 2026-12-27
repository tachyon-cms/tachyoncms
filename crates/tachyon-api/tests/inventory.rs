//! The route table against the live router and the source, and `security/routes.md`
//! against the table.

mod common;
#[path = "common/needs.rs"]
mod needs;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use axum::http::{Method, StatusCode};
use sqlx::PgPool;
use tachyon_api::{LimitRule, LimitsConfig, Options, RouteInfo, Who, parse_rate, route_table};

use needs::{Site, call, concrete, request};

const REGENERATE: &str = "TACHYON_WRITE_INVENTORY=1 SQLX_OFFLINE=true cargo test -p tachyon-api --test inventory security_routes_md_matches_the_table";

fn is_write(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

/// Every row is matched by the live router at its path and method, and its limit column
/// is the rule of the router it sits in: `None` exactly when it's outside the session
/// layer (`routes::tag` never sees it), and behind it, the rule `limits::guard` applies.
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
        assert_ne!(row.who, Who::Host, "{} {} is served", row.method, row.path);
        let uri = concrete(row.path);
        let res = call(&app, request(row.method.clone(), &uri, row.sample.body)).await;
        let what = format!("{} {} ({uri}): {}", row.method, row.path, res.status());
        let tagged = res.extensions().get::<RouteInfo>();
        if row.limit == LimitRule::None {
            assert_eq!(tagged, None, "{what}: behind the session layer");
            assert!(
                !matches!(
                    res.status(),
                    StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
                ),
                "{what}"
            );
            continue;
        }
        // Tagged only when the router matched this path and method to this row.
        assert_eq!(tagged, Some(row), "{what}");
        let rules: &[LimitRule] = if is_write(&row.method) && row.path.starts_with("/api/") {
            &[LimitRule::AnonymousWrites, LimitRule::Exempt]
        } else {
            &[LimitRule::CredentialOnly]
        };
        assert!(rules.contains(&row.limit), "{what}: {:?}", row.limit);
    }
    // `Routes::service` mounts the probes for the methods it records only.
    for path in ["/healthz", "/readyz"] {
        let res = call(&app, request(Method::POST, path, None)).await;
        assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED, "POST {path}");
    }
}

/// S6 as corrected on 12-26: the preview and live-preview routes are counted, so only
/// login, logout and setup are exempt. Proved on a router whose write limit is 1 a minute,
/// with a write that has no row still counted.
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
    // A write the route doesn't answer has no row, so no exemption: it's counted.
    let put = || request(Method::PUT, "/api/auth/login", Some("{}"));
    assert_eq!(call(&app, put()).await.status(), 405);
    assert_eq!(call(&app, put()).await.status(), 429);
}

/// The source text of the crates that build the served router, `tachyon-api` and the
/// `tachyon` binary, by path from `crates/`, with each inline `#[cfg(test)] mod … { … }` cut
/// off (they sit at the end of their files).
fn sources() -> Vec<(String, String)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    for krate in ["tachyon-api", "tachyon"] {
        walk(&crates.join(krate).join("src"), &mut files);
    }
    files.sort();
    files
        .into_iter()
        .map(|path| {
            let text = std::fs::read_to_string(&path).unwrap();
            let lines: Vec<&str> = text.lines().collect();
            let end = (1..lines.len())
                .find(|&i| {
                    lines[i - 1].trim() == "#[cfg(test)]"
                        && lines[i].starts_with("mod ")
                        && lines[i].trim_end().ends_with('{')
                })
                .map_or(lines.len(), |i| i - 1);
            let rel = path
                .strip_prefix(&crates)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            (rel, lines[..end].join("\n"))
        })
        .collect()
}

/// The calls that add a route or a handler to an axum router, as methods or, like
/// `Router::route(r, …)`, as paths.
const ROUTER_CALLS: [&str; 14] = [
    ".route(",
    ".route_service(",
    ".nest(",
    ".nest_service(",
    ".merge(",
    ".fallback(",
    ".fallback_service(",
    "::route(",
    "::route_service(",
    "::nest(",
    "::nest_service(",
    "::merge(",
    "::fallback(",
    "::fallback_service(",
];

/// The name of the function `line` declares, if it declares one.
fn declared_fn(line: &str) -> Option<&str> {
    let mut words = line.split_whitespace();
    while let Some(word) = words.next() {
        if word == "fn" {
            let name = words.next()?;
            return name.split(['(', '<']).next();
        }
    }
    None
}

/// Each (file, enclosing function, call) in `text` that adds to a router.
fn router_calls(file: &str, text: &str) -> Vec<(String, String, &'static str)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    for (n, line) in lines.iter().enumerate() {
        if line.trim_start().starts_with("//") {
            continue;
        }
        for call in ROUTER_CALLS {
            for _ in line.matches(call) {
                let function = lines[..=n]
                    .iter()
                    .rev()
                    .find_map(|l| declared_fn(l))
                    .unwrap_or("(top level)");
                found.push((file.to_owned(), function.to_owned(), call));
            }
        }
    }
    found
}

/// Every router call allowed outside a test: (file, function, call, how many, why it adds no
/// route without a row).
const ALLOWED: &[(&str, &str, &str, usize, &str)] = &[
    (
        "tachyon-api/src/routes.rs",
        "add",
        ".route(",
        1,
        "the builder: records the row it routes",
    ),
    (
        "tachyon-api/src/routes.rs",
        "service",
        ".route(",
        1,
        "the builder: mounts a service for the methods it records",
    ),
    (
        "tachyon-api/src/routes.rs",
        "merge",
        ".merge(",
        1,
        "the builder: merges a router with its rows",
    ),
    (
        "tachyon-api/src/lib.rs",
        "api_routes",
        ".merge(",
        1,
        "`Routes::merge` of `auth::routes`, built by `Routes`",
    ),
    (
        "tachyon-api/src/lib.rs",
        "router_with",
        ".merge(",
        2,
        "`admin::routes` (rows from `admin::file_routes`) and `routes::probe_routes`, both built by `Routes`",
    ),
    (
        "tachyon-api/src/lib.rs",
        "layers",
        ".fallback(",
        1,
        "the 404 for an unmatched path, not a route",
    ),
    (
        "tachyon-api/src/health.rs",
        "router",
        ".route(",
        2,
        "the probes' own router, mounted whole by `routes::probe_routes` at the same two paths",
    ),
    (
        "tachyon-api/src/startup.rs",
        "router",
        ".fallback(",
        1,
        "the startup router's 503, which serves only while migrating (named in routes.md)",
    ),
    (
        "tachyon-api/src/startup.rs",
        "router",
        ".fallback_service(",
        1,
        "the startup router, which hands over to the built app once ready",
    ),
    (
        "tachyon/src/config.rs",
        "load",
        ".merge(",
        3,
        "figment's config layers, not a router",
    ),
    (
        "tachyon/src/content/uploads.rs",
        "send",
        "::route(",
        2,
        "the content client's `push::route`, which names an API path to call, not a router",
    ),
];

/// A route added anywhere but through `routes::Routes` would have no row: every router call
/// in the crate's source is one of `ALLOWED`, as many times as it says.
#[test]
fn every_route_is_added_through_the_builder() {
    let mut found: BTreeMap<(String, String, &str), usize> = BTreeMap::new();
    for (file, text) in sources() {
        for key in router_calls(&file, &text) {
            *found.entry(key).or_default() += 1;
        }
    }
    let allowed: BTreeMap<(String, String, &str), usize> = ALLOWED
        .iter()
        .map(|&(f, func, call, n, _)| ((f.to_owned(), func.to_owned(), call), n))
        .collect();
    let report = |m: &BTreeMap<(String, String, &str), usize>| {
        m.iter()
            .map(|((f, func, call), n)| format!("  {f}  {func}  {call}  x{n}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(
        found == allowed,
        "a router call outside `routes::Routes` adds a route the route table doesn't list. \
         Add the route with `Routes::add` or `Routes::service`, or, if it adds no route, \
         list it in ALLOWED with why.\nfound:\n{}\nallowed:\n{}",
        report(&found),
        report(&allowed)
    );
}

#[test]
fn the_router_call_scan_sees_what_it_should() {
    assert!(sources().iter().any(|(f, _)| f == "tachyon/src/main.rs"));
    assert_eq!(
        router_calls("f.rs", "fn c() {\n    Router::merge(r, x);\n}\n"),
        [("f.rs".into(), "c".into(), "::merge(")]
    );
    let text = "fn a() {\n    Router::new().route(\"/x\", get(h)).merge(b());\n}\n#[cfg(test)]\nfn b() {\n    // .route(\n    r.fallback(f)\n}\n";
    assert_eq!(
        router_calls("f.rs", text),
        [
            ("f.rs".into(), "a".into(), ".route("),
            ("f.rs".into(), "a".into(), ".merge("),
            ("f.rs".into(), "b".into(), ".fallback("),
        ]
    );
    assert!(
        sources()
            .iter()
            .any(|(f, t)| f == "tachyon-api/src/lib.rs" && !t.contains("mod tests {"))
    );
}

/// Answers a sample may get besides success, each with why it's right.
const DOCUMENTED: &[(&str, &str, u16, &str)] = &[
    (
        "GET",
        "/",
        307,
        "sends the browser to the admin app at /admin/",
    ),
    (
        "GET",
        "/admin",
        307,
        "sends the browser to the admin app at /admin/",
    ),
    (
        "GET",
        "/admin/",
        503,
        "a build without the admin app serves its placeholder page",
    ),
    (
        "GET",
        "/admin/{*path}",
        503,
        "a build without the admin app serves its placeholder page",
    ),
];

/// B6a: every row's sample, sent with its needs made first, gets past validation when sent
/// as the Admin (anonymously for `Public` rows): a success, or an answer `DOCUMENTED` for
/// that row. Narrower callers, with fixtures of their own, are step 21's matrix.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn every_sample_gets_past_validation(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let options = needs::sample_options(dir.path());
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    let table = route_table();
    let row = |m: Method, p: &str| table.iter().find(|r| r.method == m && r.path == p).unwrap();
    // Setup first, from its own sample: every other sample needs its Admin.
    let setup = row(Method::POST, "/api/setup");
    let mut site = Site {
        app,
        pool,
        admin: String::new(),
    };
    let (status, json) = site
        .send(&setup.method, setup.path, setup.sample.body, None)
        .await;
    assert_eq!(status, 201, "setup: {json}");
    site.admin = site.login().await;
    // Logout ends its session and the password change the Admin's password: last.
    let last = [
        row(Method::POST, "/api/auth/logout"),
        row(Method::POST, "/api/auth/password"),
    ];
    let order = table
        .iter()
        .filter(|r| r.path != "/api/setup" || r.method != Method::POST)
        .filter(|r| !last.contains(r))
        .chain(last);
    let mut wrong = Vec::new();
    for (n, r) in order.enumerate() {
        let made = site.make(n, r.sample.needs).await;
        let mut uri = made.fill(r.path, r.path);
        if let Some(query) = r.sample.query {
            uri = format!("{uri}?{}", made.fill(r.path, query));
        }
        let body = r.sample.body.map(|b| made.fill(r.path, b));
        let cookie = match r.who {
            Who::Public => None,
            _ if r.path == "/api/auth/logout" => Some(site.login().await),
            _ => Some(site.admin.clone()),
        };
        let (status, json) = site
            .send(&r.method, &uri, body.as_deref(), cookie.as_deref())
            .await;
        let documented = DOCUMENTED
            .iter()
            .any(|&(m, p, s, _)| r.method == m && r.path == p && status == s);
        if !(status.is_success() || documented) {
            wrong.push(format!(
                "  {} {} ({uri}): {status} {json}",
                r.method, r.path
            ));
        }
    }
    assert!(
        wrong.is_empty(),
        "samples that don't get through:\n{}",
        wrong.join("\n")
    );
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
    out += "While it migrates at startup, the server answers every other path with a 503 from \
            a separate router (`startup::Switch`); it holds no routes of its own, so it isn't \
            listed.\n\n\
            - **Who** is the identity gate the handler enforces, exactly. It names the \
            identity only: on a route with a collection or global in its path, that one's \
            access rules also apply after it (read, drafts, or the right to share), as on \
            the `/preview`, share and live-preview rows.\n  \
            - `Public`: no identity checked.\n  \
            - `Rules`: the collection's access rules decide, anonymous callers included; a \
            read or share token also reaches the read of its one document or global.\n  \
            - `SignedIn`: anyone but anonymous: a session or an API key with any scopes.\n  \
            - `Session`: a signed-in session only; API keys and preview tokens are refused.\n  \
            - `SessionOrAdminKey`: a session, or an API key with the `admin` scope.\n  \
            - `OwnOrUsers`: a session or `admin`-scoped key acting on its own account; \
            another account needs the Users ability.\n  \
            - `SessionOrShareOrAdminKey`: a session, an API key with the `admin` scope, or \
            an API key with a `share` scope (for that collection on a document's or global's \
            share routes, or any on `/api/auth/shares`).\n  \
            - `SessionOrPopulate`: a session, or a live-preview token for this document or \
            global.\n  \
            - `Users`, `Schemas`: that ability, through a session or an API key with the \
            `admin` scope.\n  \
            - `UsersOrSchemas`: either ability; with Schemas alone, only schema jobs.\n\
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

/// With `TACHYON_WRITE_INVENTORY` set this only writes the file, and says so; it compares
/// only without it, so the check can't pass by comparing the file with itself. CI never
/// sets it.
#[test]
fn security_routes_md_matches_the_table() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../security/routes.md");
    let want = markdown(&route_table());
    if std::env::var_os("TACHYON_WRITE_INVENTORY").is_some() {
        std::fs::create_dir_all(Path::new(path).parent().unwrap()).unwrap();
        std::fs::write(path, &want).unwrap();
        println!(
            "wrote security/routes.md; run the test again without TACHYON_WRITE_INVENTORY to check it"
        );
        return;
    }
    let have = std::fs::read_to_string(path).unwrap_or_default();
    assert!(
        have == want,
        "security/routes.md doesn't match the route table; from the repository root, run\n\n    {REGENERATE}\n"
    );
}
