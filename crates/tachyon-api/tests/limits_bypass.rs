//! G4 item 6: every way around the rate limits an attacker would try, and proof that none
//! works. Forwarding headers from peers that aren't trusted, and from trusted peers chained
//! right and wrong; rotating addresses inside one IPv6 /64, and IPv4 dressed as IPv6; path
//! spellings, `HEAD`, `OPTIONS` and method-override headers; token formats the server
//! doesn't know and every kind of bad credential; pipelined requests on one connection;
//! parallel failures; the lockout across addresses; and a signed-in editor, who no other
//! address's failures may refuse. A test about "every route" walks `route_table()`.
//!
//! The deny cache's edge is in `src/limits.rs`'s tests, where its clock can be paused.

mod common;
#[path = "common/needs.rs"]
mod needs;

use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderValue, Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tachyon_api::auth::client::ClientIpHeader;
use tachyon_api::{
    LimitRule, LimitsConfig, LivePreviewConfig, Options, RouteInfo, parse_rate, route_table,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use common::{ADMIN, ORIGIN, PASSWORD};
use needs::{call, concrete};

const WRITE: &str = r#"{"title": "hi"}"#;
const AW: &str = "anonymous_writes";
const CF: &str = "credential_failures";

/// Options with the two rules set as the config writes them.
fn limits(anonymous_writes: &str, credential_failures: &str) -> Options {
    Options {
        limits: LimitsConfig {
            anonymous_writes: parse_rate(anonymous_writes).unwrap(),
            credential_failures: parse_rate(credential_failures).unwrap(),
            ..LimitsConfig::default()
        },
        live_preview: LivePreviewConfig {
            site_url: Some("https://site.example/".into()),
            ..LivePreviewConfig::default()
        },
        ..Options::default()
    }
}

/// `options` behind proxies in `nets`, which name the client in `header`.
fn behind(mut options: Options, nets: &[&str], header: ClientIpHeader) -> Options {
    options.auth.trusted_proxies = nets.iter().map(|n| n.parse().unwrap()).collect();
    options.auth.client_ip_header = header;
    options
}

/// The API on `pool`, set up, with `messages` (anyone may create) and `pages` (drafts and
/// share links): the API as anyone, and as its Admin.
async fn site(pool: &PgPool, options: Options) -> (Router, Router) {
    let app = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    let body = json!({"email": ADMIN, "name": "Ada", "password": PASSWORD});
    let res = common::send(&app, "POST", "/api/setup", Some(&body.to_string())).await;
    assert_eq!(res.status, 201, "setup: {}", res.json);
    let admin = common::signed_in(app.clone(), ADMIN).await;
    for schema in [
        json!({"slug": "messages",
               "access": {"create": {"or": [{"signedIn": true}, {"signedIn": false}]}},
               "fields": [{"name": "title", "type": "text"}]}),
        json!({"slug": "pages", "versions": {"drafts": true},
               "admin": {"preview": {"url": "/p/{path}", "shareUrl": "/p/{path}"},
                         "livePreview": {"url": "/p/{path}"}},
               "fields": [{"name": "path", "type": "text"}]}),
    ] {
        let res = common::send(
            &admin,
            "POST",
            "/api/admin/collections",
            Some(&schema.to_string()),
        )
        .await;
        assert_eq!(res.status, 201, "{}", res.json);
    }
    (app, admin)
}

/// Another router on `pool`'s database, already set up by `site`.
async fn another(pool: &PgPool, options: Options) -> Router {
    tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap()
}

/// A request from `peer` with `headers` (appended, so a name may repeat) and `body`.
fn req(
    peer: &str,
    method: Method,
    uri: &str,
    headers: &[(&str, HeaderValue)],
    body: Option<&str>,
) -> Request<Body> {
    let peer = SocketAddr::new(peer.parse().unwrap(), 40_000);
    let mut b = Request::builder()
        .method(method)
        .uri(uri)
        .extension(axum::extract::ConnectInfo(peer));
    for (name, value) in headers {
        b = b.header(*name, value.clone());
    }
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    b.body(body.map_or_else(Body::empty, |s| Body::from(s.to_owned())))
        .unwrap()
}

/// What came back: the status, the route-table row `routes::tag` put on the answer (none
/// when no row's handler was routed to), and the JSON.
struct Out {
    status: StatusCode,
    row: Option<RouteInfo>,
    json: Value,
}

async fn go(app: &Router, req: Request<Body>) -> Out {
    let res = call(app, req).await;
    let status = res.status();
    let row = res.extensions().get::<RouteInfo>().cloned();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    Out {
        status,
        row,
        json: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    }
}

fn h(value: &str) -> HeaderValue {
    HeaderValue::from_str(value).unwrap()
}

/// An anonymous create in `messages` from `peer`, with `headers`.
async fn write(app: &Router, peer: &str, headers: &[(&str, HeaderValue)]) -> Out {
    go(
        app,
        req(peer, Method::POST, "/api/messages", headers, Some(WRITE)),
    )
    .await
}

/// A `GET /api/messages` from `peer` with a bearer that resolves to nobody.
async fn bad_bearer(app: &Router, peer: &str, headers: &[(&str, HeaderValue)]) -> Out {
    let mut headers = headers.to_vec();
    headers.push(("authorization", h("Bearer tcy_nope_bad")));
    go(app, req(peer, Method::GET, "/api/messages", &headers, None)).await
}

fn assert_limited(out: &Out, what: &str) {
    assert_eq!(out.status, 429, "{what}: {}", out.json);
    assert_eq!(out.json["code"], "rate_limited", "{what}: {}", out.json);
}

/// The hits counted under `rule`, by client.
async fn counts(pool: &PgPool, rule: &str) -> Vec<(String, i64)> {
    sqlx::query_as(
        "SELECT client, sum(hits)::int8 FROM rate_counts WHERE rule = $1
         GROUP BY client ORDER BY client",
    )
    .bind(rule)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The hits counted under `rule` for `client`.
async fn hits(pool: &PgPool, rule: &str, client: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT coalesce(sum(hits), 0)::int8 FROM rate_counts WHERE rule = $1 AND client = $2",
    )
    .bind(rule)
    .bind(client)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The `n`th address of a block no other test here uses, one per row or case.
fn addr(block: u8, n: usize) -> String {
    format!("198.{block}.{}.{}", n / 250, n % 250 + 1)
}

/// The rows behind the session layer, which the rate rules see.
fn limited_rows() -> Vec<RouteInfo> {
    route_table()
        .into_iter()
        .filter(|r| r.limit != LimitRule::None)
        .collect()
}

/// `row`'s path, filled in, with its sample's query.
fn uri(row: &RouteInfo) -> String {
    let path = concrete(row.path);
    match row.sample.query {
        Some(q) => format!("{path}?{}", concrete(q)),
        None => path,
    }
}

/// `row`'s sample body, filled in as its path is.
fn body(row: &RouteInfo) -> Option<String> {
    row.sample.body.map(concrete)
}

/// A heavy test's pool, closed when it's done (`common::heavy`).
async fn heavy(opts: PgPoolOptions, connect: PgConnectOptions) -> PgPool {
    common::heavy(opts, connect).await
}

// ---------------------------------------------------------------------------------------
// Who the client is: forwarding headers, IPv6 and mapped IPv4.
// ---------------------------------------------------------------------------------------

/// The spoofs an attacker would send in `name`: one address, a list, an RFC 7239 element.
fn spoofs(name: &str, n: usize) -> Vec<HeaderValue> {
    let a = format!("192.0.2.{}", n % 250 + 1);
    let b = format!("2001:db8:5:{n:x}::1");
    let values = match name {
        "forwarded" => vec![
            format!("for={a}"),
            format!("for=\"[{b}]:80\""),
            format!("for={a}, for=192.0.2.250"),
            format!("for={a};proto=https;by=10.0.0.1"),
        ],
        _ => vec![
            a.clone(),
            b.clone(),
            format!("{a}, 192.0.2.250"),
            format!("[{b}]:443"),
            format!("{a}:8080"),
        ],
    };
    values.into_iter().map(|v| h(&v)).collect()
}

/// The `n`th peer of each kind no proxy list here names: public, loopback and RFC 1918.
fn peers(n: usize) -> [String; 3] {
    [
        format!("203.0.113.{n}"),
        format!("127.0.0.{n}"),
        format!("192.168.7.{n}"),
    ]
}

/// For every `ClientIpHeader` the config can name, a peer outside `trusted_proxies` that
/// sends it, and every other forwarding header, in any case, one line or several, is still
/// counted as itself, under both rules: a public peer, and the unlisted proxy a real
/// deployment has, on loopback or a private address. Neither is trusted for being local.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn spoofed_forwarding_headers_from_untrusted_peers_change_nothing(pool: PgPool) {
    let _ = site(&pool, limits("1/hour", "1/hour")).await;
    for (i, name) in ClientIpHeader::NAMES.iter().enumerate() {
        let header = ClientIpHeader::from_name(&name.to_ascii_uppercase()).unwrap();
        assert_eq!(header.name(), *name);
        let options = behind(limits("1/hour", "1/hour"), &["10.0.0.0/8"], header);
        let app = another(&pool, options).await;
        for peer in peers(i + 1) {
            // The configured header first, then every name the config could have chosen.
            let first = spoofs(name, 0).remove(0);
            let out = write(&app, &peer, &[(name, first.clone())]).await;
            assert_eq!(out.status, 201, "{name}: {}", out.json);
            assert_eq!(bad_bearer(&app, &peer, &[(name, first)]).await.status, 401);
            let mut tries = 0;
            for (j, other) in ClientIpHeader::NAMES.iter().enumerate() {
                for value in spoofs(other, j + 1) {
                    // One line, the same line twice, and two different lines.
                    let lines: [&[(&str, HeaderValue)]; 3] = [
                        &[(other, value.clone())],
                        &[(other, value.clone()), (other, value.clone())],
                        &[(other, value.clone()), (other, h("192.0.2.251"))],
                    ];
                    for lines in lines {
                        let what = format!("{name}: {other} {lines:?}");
                        assert_limited(&write(&app, &peer, lines).await, &what);
                        assert_limited(&bad_bearer(&app, &peer, lines).await, &what);
                        tries += 1;
                    }
                }
            }
            assert!(tries > 50, "{tries}");
            // Upper case on the name changes nothing: header names aren't case-sensitive.
            let loud = name.to_ascii_uppercase();
            let lines = [(loud.as_str(), h("192.0.2.77"))];
            assert_limited(&write(&app, &peer, &lines).await, &loud);
            // A peer that sends nothing is still the same count.
            assert_limited(&write(&app, &peer, &[]).await, name);
            assert_eq!(hits(&pool, AW, &peer).await, 1, "{name}");
            assert_eq!(hits(&pool, CF, &peer).await, 1, "{name}");
        }
    }
    // Nothing but the eighteen peers was ever counted.
    let mut all: Vec<_> = (1..=6).flat_map(peers).map(|p| (p, 1)).collect();
    all.sort();
    assert_eq!(counts(&pool, AW).await, all);
    assert_eq!(counts(&pool, CF).await, all);
}

/// Behind a trusted proxy, only the configured header is read, and only as it's chained:
/// what the client wrote to the left of the proxy's entry never moves its count, a second
/// line of a one-address header leaves the proxy's own address, and another header naming
/// some other client is ignored.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_trusted_peer_is_read_only_as_chained(pool: PgPool) {
    let _ = site(&pool, limits("1/hour", "off")).await;
    let proxy = "10.0.0.1";
    for (i, name) in ClientIpHeader::NAMES.iter().enumerate() {
        let header = ClientIpHeader::from_name(name).unwrap();
        let app = another(
            &pool,
            behind(limits("1/hour", "off"), &["10.0.0.0/8"], header),
        )
        .await;
        let client = format!("198.51.100.{}", i + 1);
        let list = matches!(*name, "x-forwarded-for" | "forwarded");
        let entry = |ip: &str| match *name {
            "forwarded" if ip.contains(':') => format!("for=\"[{ip}]\""),
            "forwarded" => format!("for={ip}"),
            _ => ip.to_owned(),
        };
        // Chained right: the client, as the proxy heard it, is counted.
        let out = write(&app, proxy, &[(name, h(&entry(&client)))]).await;
        assert_eq!(out.status, 201, "{name}: {}", out.json);
        assert_eq!(hits(&pool, AW, &client).await, 1, "{name}");
        if list {
            // The client prepends whatever it likes; the proxy appends what it heard, on the
            // same line or a line of its own, and a second trusted hop appends the first.
            for n in 0..20 {
                let forged = entry(&format!("192.0.2.{}", n + 1));
                let joined = format!("{forged}, {}", entry(&client));
                let hopped = format!("{joined}, {}", entry("10.0.0.2"));
                for lines in [
                    vec![(*name, h(&joined))],
                    vec![(*name, h(&forged)), (*name, h(&entry(&client)))],
                    vec![(*name, h(&hopped))],
                ] {
                    let what = format!("{name}: {lines:?}");
                    assert_limited(&write(&app, proxy, &lines).await, &what);
                }
            }
        } else {
            // A one-address header holding two, on one line or two, names nobody: the proxy
            // itself is counted, never either address.
            let two = [(*name, h(&entry(&client))), (*name, h("192.0.2.9"))];
            let out = write(&app, proxy, &two).await;
            assert_eq!(out.status, 201, "{name}: {two:?}: {}", out.json);
            let listed = [(*name, h(&format!("192.0.2.9, {client}")))];
            assert_limited(
                &write(&app, proxy, &listed).await,
                &format!("{name}: {listed:?}"),
            );
            assert_eq!(hits(&pool, AW, "192.0.2.9").await, 0, "{name}");
            assert_eq!(hits(&pool, AW, proxy).await, 1, "{name}");
            sqlx::query("DELETE FROM rate_counts WHERE client = $1")
                .bind(proxy)
                .execute(&pool)
                .await
                .unwrap();
        }
        // Every other header naming someone else is ignored: the configured one decides.
        for other in ClientIpHeader::NAMES.iter().filter(|o| *o != name) {
            let lines = [(*other, h("192.0.2.200")), (*name, h(&entry(&client)))];
            assert_limited(
                &write(&app, proxy, &lines).await,
                &format!("{name}+{other}"),
            );
        }
        assert_eq!(hits(&pool, AW, &client).await, 1, "{name}");
        assert_eq!(hits(&pool, AW, "192.0.2.200").await, 0, "{name}");
    }
    assert!(
        counts(&pool, AW)
            .await
            .iter()
            .all(|(c, _)| c.starts_with("198.51.100.")),
        "{:?}",
        counts(&pool, AW).await
    );
}

/// Sixty-four addresses inside one /64, as the peer and through a trusted proxy in every
/// spelling an address takes, are one count under both rules. The /64 next door is its own
/// count: rotating /64s is the accepted M8 risk, not a way around one.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn rotating_inside_one_v6_64_shares_one_count(pool: PgPool) {
    let _ = site(&pool, limits("1/hour", "1/hour")).await;
    let options = behind(
        limits("1/hour", "1/hour"),
        &["10.0.0.0/8"],
        ClientIpHeader::XForwardedFor,
    );
    let app = another(&pool, options).await;
    assert_eq!(write(&app, "2001:db8:1:2::1", &[]).await.status, 201);
    assert_eq!(bad_bearer(&app, "2001:db8:1:2::1", &[]).await.status, 401);
    for n in 0..64u64 {
        let low = n.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let s = [
            low >> 48,
            (low >> 32) & 0xffff,
            (low >> 16) & 0xffff,
            low & 0xffff,
        ];
        let peer = format!("2001:db8:1:2:{:x}:{:x}:{:x}:{:x}", s[0], s[1], s[2], s[3]);
        assert_limited(&write(&app, &peer, &[]).await, &peer);
        assert_limited(&bad_bearer(&app, &peer, &[]).await, &peer);
        for spelled in [
            peer.clone(),
            peer.to_ascii_uppercase(),
            format!("[{peer}]"),
            format!("[{peer}]:443"),
            format!(
                "2001:0db8:0001:0002:{:04x}:{:04x}:{:04x}:{:04x}",
                s[0], s[1], s[2], s[3]
            ),
        ] {
            let lines = [("x-forwarded-for", h(&spelled))];
            assert_limited(&write(&app, "10.0.0.1", &lines).await, &spelled);
            assert_limited(&bad_bearer(&app, "10.0.0.1", &lines).await, &spelled);
        }
    }
    assert_eq!(write(&app, "2001:db8:1:3::1", &[]).await.status, 201);
    let want = [
        ("2001:db8:1:2::/64".into(), 1),
        ("2001:db8:1:3::/64".into(), 1),
    ];
    assert_eq!(counts(&pool, AW).await, want);
    assert_eq!(counts(&pool, CF).await, [("2001:db8:1:2::/64".into(), 1)]);
}

/// An IPv4 client written as IPv4-mapped IPv6, as the peer or through a proxy, in either
/// spelling, is the IPv4 address's count, never a second one.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn ipv4_mapped_ipv6_shares_the_v4_count(pool: PgPool) {
    let _ = site(&pool, limits("1/hour", "1/hour")).await;
    let options = behind(
        limits("1/hour", "1/hour"),
        &["10.0.0.0/8"],
        ClientIpHeader::XForwardedFor,
    );
    let app = another(&pool, options).await;
    assert_eq!(write(&app, "203.0.113.7", &[]).await.status, 201);
    assert_eq!(bad_bearer(&app, "203.0.113.7", &[]).await.status, 401);
    for peer in [
        "::ffff:203.0.113.7",
        "::ffff:cb00:7107",
        "::FFFF:203.0.113.7",
    ] {
        assert_limited(&write(&app, peer, &[]).await, peer);
        assert_limited(&bad_bearer(&app, peer, &[]).await, peer);
    }
    for spelled in [
        "::ffff:203.0.113.7",
        "[::ffff:203.0.113.7]",
        "[::ffff:cb00:7107]:80",
        "0:0:0:0:0:ffff:cb00:7107",
    ] {
        let lines = [("x-forwarded-for", h(spelled))];
        assert_limited(&write(&app, "10.0.0.1", &lines).await, spelled);
        assert_limited(&bad_bearer(&app, "10.0.0.1", &lines).await, spelled);
        // A mapped proxy is still the trusted proxy.
        assert_limited(&write(&app, "::ffff:10.0.0.1", &lines).await, spelled);
    }
    assert_eq!(counts(&pool, AW).await, [("203.0.113.7".into(), 1)]);
    assert_eq!(counts(&pool, CF).await, [("203.0.113.7".into(), 1)]);
}

// ---------------------------------------------------------------------------------------
// What the request is: path spellings, methods, overrides.
// ---------------------------------------------------------------------------------------

/// A rule, the headers that make a request count under it, and the address block it's sent from.
type Case<'a> = (&'a str, &'a [(&'a str, HeaderValue)], u8);

/// The spellings of `path` a router could be fooled by: case, trailing and doubled slashes,
/// dot segments raw and encoded, percent-encoded letters and slashes, `;` parameters.
fn spellings(path: &str) -> Vec<String> {
    let rest = path.strip_prefix("/api").expect("an /api path");
    let tail = &rest[1..];
    let last = path.len() - 1;
    let mut v = vec![
        path.to_uppercase(),
        format!("/API{rest}"),
        format!("/Api{rest}"),
        format!("{}{}", &path[..last], path[last..].to_uppercase()),
        format!("{path}/"),
        format!("{path}//"),
        format!("{path}/."),
        format!("{path}/x/.."),
        format!("/{path}"),
        format!("/api//{tail}"),
        path.replace('/', "//"),
        format!("/api/x/..{rest}"),
        format!("/api/.{rest}"),
        format!("/x/..{path}"),
        format!("/api/%2e%2e/api{rest}"),
        format!("/api/%2E{rest}"),
        format!("/%61pi{rest}"),
        format!("/%41PI{rest}"),
        format!("/api%2F{tail}"),
        format!("/api%2f{tail}"),
        format!("{}%{:02X}", &path[..last], path.as_bytes()[last]),
        format!("{path};x=1"),
        format!("/api;x=1{rest}"),
        format!("{path}%20"),
        format!("{path}%00"),
        format!("{path}%2F"),
        format!("{path}?"),
        format!("{path}#x"),
        format!("http://evil.example{path}"),
    ];
    v.retain(|s| s != path && s.parse::<axum::http::Uri>().is_ok());
    v.sort();
    v.dedup();
    v
}

/// Every write row, sent anonymously once in its own spelling from an address of its own,
/// is counted; with that address at its limit, every other spelling of the row is refused
/// or reaches no row at all. A spelling that reaches a handler uncounted would be a write
/// past the limit. The same for a bad credential on every row behind the session layer.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn path_case_and_trailing_slashes_dont_escape_a_rule(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let (app, _) = site(&pool, limits("1/hour", "1/hour")).await;
    let bad = [("authorization", h("Bearer tcy_nope_bad"))];
    let (mut writes, mut tried) = (0, 0);
    for (n, row) in limited_rows().iter().enumerate() {
        let path = concrete(row.path);
        let body = body(row);
        let cases: [Case; 2] = [(AW, &[], 1), (CF, &bad, 2)];
        for (rule, headers, block) in cases {
            if rule == AW && row.limit != LimitRule::AnonymousWrites {
                continue;
            }
            let peer = addr(block, n);
            let what = format!("{} {} ({rule})", row.method, row.path);
            let first = go(
                &app,
                req(
                    &peer,
                    row.method.clone(),
                    &uri(row),
                    headers,
                    body.as_deref(),
                ),
            )
            .await;
            assert_eq!(first.row.as_ref(), Some(row), "{what}: {}", first.status);
            assert_eq!(
                hits(&pool, rule, &peer).await,
                1,
                "{what}: the row itself wasn't counted"
            );
            for spelled in spellings(&path) {
                let out = go(
                    &app,
                    req(
                        &peer,
                        row.method.clone(),
                        &spelled,
                        headers,
                        body.as_deref(),
                    ),
                )
                .await;
                let what = format!("{what} as {spelled}: {} {}", out.status, out.json);
                if out.status != 429 {
                    // Routed to no row: the fallback, or a method the route doesn't answer.
                    assert_eq!(out.row, None, "{what}: reached a handler uncounted");
                    assert!(matches!(out.status.as_u16(), 404 | 405), "{what}");
                } else {
                    assert_limited(&out, &what);
                }
                tried += 1;
            }
            assert_eq!(hits(&pool, rule, &peer).await, 1, "{what}");
            writes += usize::from(rule == AW);
        }
    }
    assert!(
        writes > 40 && tried > 2_000,
        "{writes} write rows, {tried} spellings"
    );
    // No spelling wrote a message past the limit, or anything at all into a new collection.
    let made: i64 = sqlx::query_scalar("SELECT count(*) FROM documents d JOIN collections c ON c.id = d.collection_id WHERE c.slug = 'messages'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(made <= 1, "{made} messages");
    pool.close().await;
}

/// `HEAD` and `OPTIONS` on every row, anonymous, are never counted as writes nor refused
/// for them, and never run a write. With a bad credential they're counted like any other
/// method. A live-preview CORS preflight from the site runs no handler either. And they
/// don't get a client over its write limit back under it.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn head_and_options_dont_count_or_bypass(opts: PgPoolOptions, connect: PgConnectOptions) {
    let pool = heavy(opts, connect).await;
    let (app, _) = site(&pool, limits("1/hour", "100000/hour")).await;
    let table = route_table();
    let has_get = |path: &str| {
        table
            .iter()
            .any(|r| r.path == path && r.method == Method::GET)
    };
    for (n, row) in limited_rows().iter().enumerate() {
        let path = concrete(row.path);
        let (anon, bad, over) = (addr(3, n), addr(4, n), addr(5, n));
        for method in [Method::HEAD, Method::OPTIONS] {
            let what = format!("{method} {} (row {} {})", path, row.method, row.path);
            let out = go(
                &app,
                req(&anon, method.clone(), &path, &[], body(row).as_deref()),
            )
            .await;
            assert_ne!(out.status, 429, "{what}");
            if method == Method::OPTIONS || !has_get(row.path) {
                assert_eq!(out.status, 405, "{what}: {}", out.json);
                assert_eq!(out.row, None, "{what}: a handler ran");
            }
            let preflight = [
                ("origin", h("https://site.example")),
                ("access-control-request-method", h(row.method.as_str())),
                (
                    "access-control-request-headers",
                    h("authorization, content-type"),
                ),
            ];
            if method == Method::OPTIONS {
                let out = go(&app, req(&anon, Method::OPTIONS, &path, &preflight, None)).await;
                assert_ne!(out.status, 429, "{what} preflight");
                assert_eq!(out.row, None, "{what} preflight: a handler ran");
            }
            let headers = [("authorization", h("Bearer tcs_nope"))];
            let out = go(&app, req(&bad, method.clone(), &path, &headers, None)).await;
            assert_eq!(out.status, 401, "{what} with a bad bearer: {}", out.json);
        }
        assert_eq!(
            hits(&pool, AW, &anon).await,
            0,
            "{} {}",
            row.method,
            row.path
        );
        assert_eq!(
            hits(&pool, CF, &bad).await,
            2,
            "{} {}",
            row.method,
            row.path
        );
        if row.limit == LimitRule::AnonymousWrites {
            let write = || {
                req(
                    &over,
                    row.method.clone(),
                    &uri(row),
                    &[],
                    body(row).as_deref(),
                )
            };
            go(&app, write()).await;
            for method in [Method::HEAD, Method::OPTIONS] {
                go(&app, req(&over, method, &path, &[], None)).await;
            }
            assert_limited(
                &go(&app, write()).await,
                &format!("{} {}", row.method, row.path),
            );
        }
    }
    assert_eq!(
        counts(&pool, AW)
            .await
            .iter()
            .filter(|(c, _)| c.starts_with("198.3."))
            .count(),
        0
    );
    pool.close().await;
}

const OVERRIDES: [&str; 4] = [
    "x-http-method-override",
    "x-http-method",
    "x-method-override",
    "x-original-method",
];

/// A write that says it's a `GET`, in any override header or `_method`, is still counted
/// as the write it is, on every write row. A `GET` that says it's a write, on every `GET`
/// row, is still a read: never counted, and never deleting or changing the document it
/// names, even signed in with a cookie, where a working override would also skip the
/// cross-site check that only writes get.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn method_override_headers_are_ignored(opts: PgPoolOptions, connect: PgConnectOptions) {
    let pool = heavy(opts, connect).await;
    let (app, admin) = site(&pool, limits("1/hour", "off")).await;
    for (n, row) in limited_rows().iter().enumerate() {
        let peer = addr(6, n);
        let what = format!("{} {}", row.method, row.path);
        let with_method = |m: &str| {
            let u = uri(row);
            let sep = if u.contains('?') { '&' } else { '?' };
            format!("{u}{sep}_method={m}")
        };
        if row.limit == LimitRule::AnonymousWrites {
            go(
                &app,
                req(
                    &peer,
                    row.method.clone(),
                    &uri(row),
                    &[],
                    body(row).as_deref(),
                ),
            )
            .await;
            assert_eq!(hits(&pool, AW, &peer).await, 1, "{what}");
            for name in OVERRIDES {
                let lines = [(name, h("GET"))];
                let out = go(
                    &app,
                    req(
                        &peer,
                        row.method.clone(),
                        &uri(row),
                        &lines,
                        body(row).as_deref(),
                    ),
                )
                .await;
                assert_limited(&out, &format!("{what} {name}: GET"));
            }
            let out = go(
                &app,
                req(
                    &peer,
                    row.method.clone(),
                    &with_method("GET"),
                    &[],
                    body(row).as_deref(),
                ),
            )
            .await;
            assert_limited(&out, &format!("{what} _method=GET"));
        }
        if row.method == Method::GET {
            for m in ["POST", "PUT", "PATCH", "DELETE"] {
                for name in OVERRIDES {
                    let out = go(
                        &app,
                        req(&peer, Method::GET, &uri(row), &[(name, h(m))], None),
                    )
                    .await;
                    assert_ne!(out.status, 429, "{what} {name}: {m}");
                }
                let out = go(&app, req(&peer, Method::GET, &with_method(m), &[], None)).await;
                assert_ne!(out.status, 429, "{what} _method={m}");
            }
            assert_eq!(
                hits(&pool, AW, &peer).await,
                0,
                "{what}: a GET was counted as a write"
            );
        }
    }
    // The handlers ignore them too: a document read with every override is still there,
    // unchanged and not in the trash.
    let res = common::send(&admin, "POST", "/api/messages", Some(WRITE)).await;
    assert_eq!(res.status, 201, "{}", res.json);
    let id = res.json["doc"]["id"]
        .as_str()
        .or(res.json["id"].as_str())
        .unwrap()
        .to_owned();
    let doc = format!("/api/messages/{id}");
    for m in ["DELETE", "PATCH", "PUT", "POST"] {
        for name in OVERRIDES {
            let r = axum::http::Request::builder()
                .method("GET")
                .uri(&doc)
                .header(name, m)
                .header("origin", "https://evil.example");
            let res = common::send_with(&admin, r, None).await;
            assert_eq!(res.status, 200, "GET {doc} {name}: {m}: {}", res.json);
        }
        let r = axum::http::Request::builder()
            .method("GET")
            .uri(format!("{doc}?_method={m}&title=changed"));
        let res = common::send_with(&admin, r, None).await;
        assert!(
            res.status == 200 || res.status == 400,
            "_method={m}: {} {}",
            res.status,
            res.json
        );
    }
    let res = common::send(&admin, "GET", &doc, None).await;
    assert_eq!(res.status, 200, "{}", res.json);
    assert_eq!(res.json["title"], "hi", "{}", res.json);
    let trash = common::send(&admin, "GET", "/api/messages/trash", None).await;
    assert_eq!(trash.json["docs"], json!([]), "{}", trash.json);
    pool.close().await;
}

// ---------------------------------------------------------------------------------------
// Credentials: formats nobody issues, and every kind there is.
// ---------------------------------------------------------------------------------------

/// `Authorization` values no credential the server issues looks like.
fn unknown_formats() -> Vec<(String, HeaderValue)> {
    let mut v: Vec<(String, HeaderValue)> = [
        "Bearer tcz_0123456789abcdef_0123456789abcdef",
        "Bearer tcx_abc_def",
        "Bearer tc_abc",
        "Bearer TCY_abc_def",
        "Bearer Tcs_abc",
        "Bearer tcy_",
        "Bearer tcy_noseparator",
        "Bearer tcp_",
        "Bearer tcl_onlyprefix",
        "Bearer tcs_",
        "Bearer ",
        "Bearer",
        "Bearer\ttcs_abc",
        "bearer tcs_abc",
        "BEARER tcy_a_b",
        "Bearer   tcy_a_b   ",
        "Basic YWRtaW46eA==",
        "Token tcy_a_b",
        "Digest username=\"a\"",
        "tcs_abc",
        "Bearer tcy_a_b tcy_c_d",
        "Bearer tcy_a_b, Bearer tcs_x",
        "Bearer eyJhbGciOiJub25lIn0.eyJzdWIiOiJhZG1pbiJ9.",
    ]
    .iter()
    .map(|s| ((*s).to_owned(), h(s)))
    .collect();
    v.push((
        "non-UTF-8".into(),
        HeaderValue::from_bytes(b"Bearer tcy_\xff\xfe_x").unwrap(),
    ));
    let long = format!("Bearer tcz_{}", "a".repeat(8_000));
    v.push(("8 KB".into(), h(&long)));
    v
}

/// Sends `auth` (each `(what, headers)`) on every row behind the session layer, each kind
/// from its own address in `block`, and checks each request was a 401 and raised that
/// address's `credential_failures` by one.
async fn every_row_counts(
    pool: &PgPool,
    app: &Router,
    block: u8,
    auth: &[(String, Vec<(&str, HeaderValue)>)],
) {
    let rows = limited_rows();
    for (n, row) in rows.iter().enumerate() {
        for (k, (what, headers)) in auth.iter().enumerate() {
            let peer = addr(block, k);
            let out = go(
                app,
                req(
                    &peer,
                    row.method.clone(),
                    &uri(row),
                    headers,
                    body(row).as_deref(),
                ),
            )
            .await;
            let what = format!("{what} on {} {}", row.method, row.path);
            assert_eq!(out.status, 401, "{what}: {}", out.json);
            assert_eq!(out.row.as_ref(), Some(row), "{what}");
            assert_eq!(
                hits(pool, CF, &peer).await,
                n as i64 + 1,
                "{what}: not counted"
            );
        }
    }
}

/// Every `Authorization` that names no credential the server issues, on every row, is a
/// 401 counted under `credential_failures`, never a quiet fall back to anonymous; and at
/// the limit, each is refused.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_unknown_token_format_is_a_credential_failure(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let (app, _) = site(&pool, limits("off", "100000/hour")).await;
    let auth: Vec<_> = unknown_formats()
        .into_iter()
        .map(|(what, v)| (what, vec![("authorization", v)]))
        .collect();
    every_row_counts(&pool, &app, 7, &auth).await;
    let strict = another(&pool, limits("off", "1/hour")).await;
    for (k, (what, value)) in unknown_formats().into_iter().enumerate() {
        let peer = addr(8, k);
        let lines = [("authorization", value)];
        let first = go(
            &strict,
            req(&peer, Method::GET, "/api/messages", &lines, None),
        )
        .await;
        assert_eq!(first.status, 401, "{what}");
        assert_limited(
            &go(
                &strict,
                req(&peer, Method::POST, "/api/messages", &lines, Some(WRITE)),
            )
            .await,
            &what,
        );
    }
    pool.close().await;
}

/// Every kind of credential that doesn't resolve, on every row, is counted: an ended or
/// tampered session bearer, an unknown, tampered or revoked API key, a preview token, a
/// share link with and without its header, and a bad credential first beside a good one.
/// A stale session cookie isn't (M1): it's anonymous, so its writes count as anonymous
/// writes instead. A wrong password at sign-in is the lockout's, never this rule's. A
/// failed setup is counted.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_bad_credential_of_every_kind_is_counted_on_every_route(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let (app, admin) = site(&pool, limits("100000/hour", "100000/hour")).await;
    let login = json!({"email": ADMIN, "password": PASSWORD, "bearer": true}).to_string();
    let session = common::send(&app, "POST", "/api/auth/login", Some(&login)).await;
    let session = session.json["token"].as_str().unwrap().to_owned();
    let key_body = json!({"name": "k", "scopes": ["messages:read"]}).to_string();
    let key = common::send(&admin, "POST", "/api/auth/keys", Some(&key_body)).await;
    assert_eq!(key.status, 201, "{}", key.json);
    let key = key.json["key"].as_str().unwrap().to_owned();
    let revoked = common::send(&admin, "POST", "/api/auth/keys", Some(&key_body)).await;
    let revoked_id = revoked.json["id"].as_str().unwrap().to_owned();
    let revoked = revoked.json["key"].as_str().unwrap().to_owned();
    let res = common::send(
        &admin,
        "DELETE",
        &format!("/api/auth/keys/{revoked_id}"),
        None,
    )
    .await;
    assert!(res.status.is_success(), "{}", res.json);
    let page = common::send(&admin, "POST", "/api/pages", Some(r#"{"path": "a"}"#)).await;
    let page_id = page.json["doc"]["id"]
        .as_str()
        .or(page.json["id"].as_str())
        .unwrap()
        .to_owned();
    let share = common::send(
        &admin,
        "POST",
        &format!("/api/pages/{page_id}/share"),
        Some("{}"),
    )
    .await;
    assert_eq!(share.status, 201, "{}", share.json);
    let share = share.json["token"].as_str().unwrap().to_owned();
    // The last character changed: the right prefix, the wrong secret.
    let tamper = |t: &str| {
        let (head, last) = t.split_at(t.len() - 1);
        format!("{head}{}", if last == "A" { "B" } else { "A" })
    };
    let bearer = |t: &str| h(&format!("Bearer {t}"));
    let share_header = ("tachyon-share", h("1"));
    let auth: Vec<(String, Vec<(&str, HeaderValue)>)> = vec![
        (
            "an ended session".into(),
            vec![("authorization", bearer("tcs_ended"))],
        ),
        (
            "a tampered session".into(),
            vec![("authorization", bearer(&tamper(&session)))],
        ),
        (
            "an unknown key".into(),
            vec![("authorization", bearer("tcy_nope_bad"))],
        ),
        (
            "a tampered key".into(),
            vec![("authorization", bearer(&tamper(&key)))],
        ),
        (
            "a revoked key".into(),
            vec![("authorization", bearer(&revoked))],
        ),
        (
            "a preview token".into(),
            vec![("authorization", bearer("tcp_nope_bad"))],
        ),
        (
            "a share link".into(),
            vec![("authorization", bearer("tcl_nope_bad"))],
        ),
        (
            "a tampered share link".into(),
            vec![
                ("authorization", bearer(&tamper(&share))),
                share_header.clone(),
            ],
        ),
        (
            "a bad credential before a good one".into(),
            vec![
                ("authorization", bearer("tcy_nope_bad")),
                ("authorization", bearer(&session)),
            ],
        ),
        (
            "a bad bearer beside a good cookie".into(),
            vec![
                ("authorization", bearer("tcs_ended")),
                ("cookie", h(&format!("__Host-tachyon_session={session}"))),
                ("origin", h(ORIGIN)),
            ],
        ),
    ];
    every_row_counts(&pool, &app, 9, &auth).await;
    // The good ones, for contrast, are never counted.
    for (k, token) in [&session, &key].into_iter().enumerate() {
        let peer = addr(10, k);
        let out = go(
            &app,
            req(
                &peer,
                Method::GET,
                "/api/messages",
                &[("authorization", bearer(token))],
                None,
            ),
        )
        .await;
        assert_eq!(out.status, 200, "{}", out.json);
        assert_eq!(hits(&pool, CF, &peer).await, 0);
    }
    // A stale cookie on every row: anonymous, so never a credential failure, and its
    // writes are anonymous writes.
    let stale = [
        ("cookie", h("__Host-tachyon_session=tcs_stale")),
        ("origin", h(ORIGIN)),
    ];
    let peer = addr(11, 0);
    let (mut writes, mut setups) = (0, 0);
    for row in limited_rows() {
        go(
            &app,
            req(
                &peer,
                row.method.clone(),
                &uri(&row),
                &stale,
                body(&row).as_deref(),
            ),
        )
        .await;
        writes += i64::from(row.limit == LimitRule::AnonymousWrites);
        // Signed out, a setup on a set-up server is a failed setup, counted as one.
        setups += i64::from(row.method == Method::POST && row.path == "/api/setup");
        let what = format!("{} {}", row.method, row.path);
        assert_eq!(hits(&pool, AW, &peer).await, writes, "{what}");
        assert_eq!(hits(&pool, CF, &peer).await, setups, "{what}");
    }
    assert_eq!(setups, 1);
    // A wrong password at sign-in is the lockout's.
    let peer = addr(11, 1);
    let wrong = json!({"email": ADMIN, "password": "wrong passphrase here"}).to_string();
    let out = go(
        &app,
        req(&peer, Method::POST, "/api/auth/login", &[], Some(&wrong)),
    )
    .await;
    assert_eq!(out.status, 401, "{}", out.json);
    assert_eq!(hits(&pool, CF, &peer).await, 0);
    // A failed setup is a credential failure, each one.
    let peer = addr(11, 2);
    let setup = json!({"email": "x@example.com", "name": "X", "password": PASSWORD}).to_string();
    for n in 1..=3 {
        let out = go(
            &app,
            req(&peer, Method::POST, "/api/setup", &[], Some(&setup)),
        )
        .await;
        assert!(out.status.is_client_error(), "{}", out.json);
        assert_eq!(hits(&pool, CF, &peer).await, n);
    }
    pool.close().await;
}

// ---------------------------------------------------------------------------------------
// How the requests arrive: one connection, many at once.
// ---------------------------------------------------------------------------------------

/// The app served on a real socket, as the binary serves it, with each connection's peer.
async fn serve(app: Router) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = listener.local_addr().unwrap();
    let service = app.into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, service).await.unwrap() });
    at
}

/// Writes `raw` to one connection in one go and reads until the server closes it.
async fn exchange(at: SocketAddr, raw: &str) -> String {
    let mut socket = tokio::net::TcpStream::connect(at).await.unwrap();
    socket.write_all(raw.as_bytes()).await.unwrap();
    let mut got = Vec::new();
    tokio::time::timeout(Duration::from_secs(60), socket.read_to_end(&mut got))
        .await
        .expect("the server never closed the connection")
        .unwrap();
    String::from_utf8_lossy(&got).into_owned()
}

fn statuses(answer: &str) -> Vec<u16> {
    answer
        .match_indices("HTTP/1.1 ")
        .map(|(i, _)| answer[i + 9..i + 12].parse().unwrap())
        .collect()
}

/// Requests pipelined on one kept-alive connection are each counted: the connection is
/// no way to share one check. Through a trusted proxy on loopback, the forwarding header is
/// read in any case on the wire.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn pipelined_requests_on_one_connection_are_each_counted(pool: PgPool) {
    let (app, _) = site(&pool, limits("3/hour", "2/hour")).await;
    let at = serve(app).await;
    let post = |close: bool| {
        format!(
            "POST /api/messages HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{}\r\n{WRITE}",
            WRITE.len(),
            if close { "Connection: close\r\n" } else { "" }
        )
    };
    let raw: String = (0..6).map(|i| post(i == 5)).collect();
    let got = statuses(&exchange(at, &raw).await);
    assert_eq!(got, [201, 201, 201, 429, 429, 429], "{got:?}");
    let get = |close: bool| {
        format!(
            "GET /api/messages HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer tcy_nope_bad\r\n{}\r\n",
            if close { "Connection: close\r\n" } else { "" }
        )
    };
    let raw: String = (0..4).map(|i| get(i == 3)).collect();
    let got = statuses(&exchange(at, &raw).await);
    assert_eq!(got, [401, 401, 429, 429], "{got:?}");
    assert_eq!(counts(&pool, AW).await, [("127.0.0.1".into(), 3)]);
    assert_eq!(counts(&pool, CF).await, [("127.0.0.1".into(), 2)]);

    let options = behind(
        limits("2/hour", "off"),
        &["127.0.0.1/32"],
        ClientIpHeader::XForwardedFor,
    );
    let at = serve(another(&pool, options).await).await;
    let names = [
        "X-Forwarded-For",
        "x-forwarded-for",
        "X-FORWARDED-FOR",
        "x-FoRwArDeD-fOr",
    ];
    let raw: String = names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            format!(
                "POST /api/messages HTTP/1.1\r\nHost: x\r\n{name}: 192.0.2.{i}, 198.51.100.40\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{}\r\n{WRITE}",
                WRITE.len(),
                if i == 3 { "Connection: close\r\n" } else { "" }
            )
        })
        .collect();
    let got = statuses(&exchange(at, &raw).await);
    assert_eq!(got, [201, 201, 429, 429], "{got:?}");
    assert_eq!(hits(&pool, AW, "198.51.100.40").await, 2);
}

/// Parallel failures from one address count one each, never one for the lot, under both
/// rules; at a limit, exactly the limit's worth get through.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn n_parallel_failures_count_n(opts: PgPoolOptions, connect: PgConnectOptions) {
    let pool = heavy(opts, connect).await;
    let (app, _) = site(&pool, limits("1000/hour", "1000/hour")).await;
    let strict = another(&pool, limits("10/hour", "10/hour")).await;
    let burst = |app: &Router, peer: &'static str, write: bool| {
        let mut set = tokio::task::JoinSet::new();
        for _ in 0..64 {
            let app = app.clone();
            set.spawn(async move {
                if write {
                    self::write(&app, peer, &[]).await.status.as_u16()
                } else {
                    bad_bearer(&app, peer, &[]).await.status.as_u16()
                }
            });
        }
        set
    };
    for (write, peer, rule, ok) in [
        (false, "203.0.113.20", CF, 401),
        (true, "203.0.113.21", AW, 201),
    ] {
        let got = burst(&app, peer, write).join_all().await;
        assert!(got.iter().all(|s| *s == ok), "{got:?}");
        assert_eq!(hits(&pool, rule, peer).await, 64, "{rule}");
    }
    for (write, peer, rule, ok) in [
        (false, "203.0.113.22", CF, 401),
        (true, "203.0.113.23", AW, 201),
    ] {
        let got = burst(&strict, peer, write).join_all().await;
        let passed = got.iter().filter(|s| **s == ok).count();
        let refused = got.iter().filter(|s| **s == 429).count();
        assert_eq!((passed, refused), (10, 54), "{rule}: {got:?}");
        assert_eq!(hits(&pool, rule, peer).await, 10, "{rule}");
    }
    let made: i64 = sqlx::query_scalar("SELECT count(*) FROM documents d JOIN collections c ON c.id = d.collection_id WHERE c.slug = 'messages'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(made, 74);
    pool.close().await;
}

// ---------------------------------------------------------------------------------------
// Signing in, and the signed in.
// ---------------------------------------------------------------------------------------

async fn sign_in(app: &Router, peer: &str, email: &str, password: &str) -> Out {
    let body = json!({"email": email, "password": password}).to_string();
    go(
        app,
        req(peer, Method::POST, "/api/auth/login", &[], Some(&body)),
    )
    .await
}

/// The lockout follows the account, not the address: one address's wrong passwords lock
/// the account for it whatever the email's case or spacing; rotating addresses inside one
/// /64 is that one address; and ten times as many from rotating addresses lock it for
/// everyone, but for the address its owner is signed in from.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_lockout_follows_the_account_across_addresses(pool: PgPool) {
    let mut options = limits("off", "off");
    options.auth.lockout_attempts = 2;
    let (app, _) = site(&pool, options).await;
    let ed = "ed@example.com";
    common::add_user(&pool, ed, "editor").await;
    // The owner signs in from their office before any of it.
    assert_eq!(
        sign_in(&app, "203.0.113.30", ed, PASSWORD).await.status,
        200
    );
    let wrong = "not the passphrase at all";
    // One address, two spellings of the email: locked there.
    assert_eq!(
        sign_in(&app, "198.51.100.1", "ED@Example.com", wrong)
            .await
            .status,
        401
    );
    assert_eq!(
        sign_in(&app, "198.51.100.1", " ed@example.com ", wrong)
            .await
            .status,
        401
    );
    assert_eq!(
        sign_in(&app, "198.51.100.1", ed, PASSWORD).await.status,
        401
    );
    // Inside one /64, every address is that one client.
    assert_eq!(
        sign_in(&app, "2001:db8:9:9::1", ed, wrong).await.status,
        401
    );
    assert_eq!(
        sign_in(&app, "2001:db8:9:9::2", ed, wrong).await.status,
        401
    );
    assert_eq!(
        sign_in(&app, "2001:db8:9:9:ffff::3", ed, PASSWORD)
            .await
            .status,
        401
    );
    // Not yet locked for everyone: four failures of the twenty that would.
    assert_eq!(
        sign_in(&app, "198.51.100.50", ed, PASSWORD).await.status,
        200
    );
    for n in 0..20 {
        let out = sign_in(&app, &format!("192.0.2.{}", n + 1), ed, wrong).await;
        assert_eq!(out.status, 401, "{}", out.json);
    }
    let out = sign_in(&app, "198.51.100.51", ed, PASSWORD).await;
    assert_eq!(out.status, 401, "locked for everyone: {}", out.json);
    let out = sign_in(&app, "2001:db8:7:7::1", ed, PASSWORD).await;
    assert_eq!(out.status, 401, "{}", out.json);
    // But for the owner's own address.
    let out = sign_in(&app, "203.0.113.30", ed, PASSWORD).await;
    assert_eq!(out.status, 200, "{}", out.json);
}

/// An attacker's address at every limit, both rate rules and the account's and the
/// address's own lockouts, refuses a signed-in editor on no row: from the attacker's own
/// address (the office NAT) or another, by cookie or by bearer.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn another_addresss_failures_never_refuse_a_signed_in_editor(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let mut options = limits("1/hour", "1/hour");
    options.auth.lockout_attempts = 1;
    let (app, _) = site(&pool, options).await;
    let ed = "ed@example.com";
    common::add_user(&pool, ed, "editor").await;
    let office = "203.0.113.40";
    let login = json!({"email": ed, "password": PASSWORD, "bearer": true}).to_string();
    let out = go(
        &app,
        req(
            "198.51.100.60",
            Method::POST,
            "/api/auth/login",
            &[],
            Some(&login),
        ),
    )
    .await;
    assert_eq!(out.status, 200, "{}", out.json);
    let bearer = format!("Bearer {}", out.json["token"].as_str().unwrap());
    let out = go(
        &app,
        req(office, Method::POST, "/api/auth/login", &[], Some(&login)),
    )
    .await;
    let cookie = format!(
        "__Host-tachyon_session={}",
        out.json["token"].as_str().unwrap()
    );

    // The attacker shares the office's address and has every limit spent.
    assert_eq!(write(&app, office, &[]).await.status, 201);
    assert_limited(&write(&app, office, &[]).await, "write");
    assert_eq!(bad_bearer(&app, office, &[]).await.status, 401);
    assert_limited(&bad_bearer(&app, office, &[]).await, "bad bearer");
    let setup = json!({"email": "x@example.com", "name": "X", "password": PASSWORD}).to_string();
    assert_limited(
        &go(
            &app,
            req(office, Method::POST, "/api/setup", &[], Some(&setup)),
        )
        .await,
        "setup",
    );
    for n in 0..20 {
        // Twenty accounts' worth from the office: the address's own lockout.
        let email = format!("nobody{n}@example.com");
        sign_in(&app, office, &email, "wrong wrong wrong").await;
    }
    let out = sign_in(&app, office, ed, PASSWORD).await;
    assert_eq!(
        out.status, 429,
        "the office is locked out of signing in: {}",
        out.json
    );
    for n in 0..10 {
        sign_in(&app, &format!("192.0.2.{}", n + 1), ed, "wrong wrong wrong").await;
    }
    assert_eq!(
        sign_in(&app, "198.51.100.61", ed, PASSWORD).await.status,
        401,
        "ed is locked"
    );

    let as_cookie = [("cookie", h(&cookie)), ("origin", h(ORIGIN))];
    let as_bearer = [("authorization", h(&bearer))];
    let ends_a_session = |row: &RouteInfo| row.path == "/api/auth/logout";
    let mut rows = limited_rows();
    // Logout last: it ends the session the rest are sent with.
    rows.sort_by_key(ends_a_session);
    let mut sent = 0;
    for row in &rows {
        for (peer, headers, how) in [
            (office, &as_cookie[..], "cookie from the office"),
            ("198.51.100.62", &as_cookie[..], "cookie from elsewhere"),
            (office, &as_bearer[..], "bearer from the office"),
        ] {
            if ends_a_session(row) && how == "cookie from elsewhere" {
                continue;
            }
            let out = go(
                &app,
                req(
                    peer,
                    row.method.clone(),
                    &uri(row),
                    headers,
                    body(row).as_deref(),
                ),
            )
            .await;
            let what = format!(
                "{} {} as {how}: {} {}",
                row.method, row.path, out.status, out.json
            );
            assert_ne!(out.json["code"], "rate_limited", "{what}");
            assert_ne!(out.status, 503, "{what}");
            // Only a password check may refuse: the lockout, which sign-in and a password
            // change keep on purpose, never a rate rule.
            let checks_a_password = matches!(row.path, "/api/auth/login" | "/api/auth/password");
            if !checks_a_password {
                assert!(!matches!(out.status.as_u16(), 401 | 429), "{what}");
            }
            sent += 1;
        }
    }
    // Three ways for every row, but a cookie from elsewhere on a logout already done.
    assert_eq!(sent, rows.len() * 3 - 1);
    // Only the attacker's requests were ever counted.
    assert_eq!(counts(&pool, AW).await, [(office.into(), 1)]);
    assert_eq!(counts(&pool, CF).await, [(office.into(), 1)]);
    pool.close().await;
}

// ---------------------------------------------------------------------------------------
// The in-flight cap and credentials not yet verified (S7 amendment).
// ---------------------------------------------------------------------------------------

/// `limits` with the caps `max_in_flight` and `anonymous_in_flight`, which size the reserve
/// too: `caps(40, 4, …)` leaves a reserve of 18. A check of the counts waits up to an hour,
/// so one held on a lock never turns into a 503 by itself.
fn caps(max: usize, anonymous: usize, credential_failures: &str) -> Options {
    let mut options = limits("off", credential_failures);
    options.limits.max_in_flight = max;
    options.limits.anonymous_in_flight = anonymous;
    options.limits.check_bound = Duration::from_secs(3_600);
    options.allow_id_on_create = true;
    options
}

/// A pool on `pool`'s database wider than any cap here, so a lookup waits on a lock, never
/// on a connection.
async fn wide(pool: &PgPool) -> PgPool {
    PgPoolOptions::new()
        .max_connections(80)
        .acquire_timeout(Duration::from_secs(120))
        .connect_with(pool.connect_options().as_ref().clone())
        .await
        .unwrap()
}

/// A transaction holding `table` so no query in it can run, until it's rolled back.
async fn lock(pool: &PgPool, table: &str) -> sqlx::Transaction<'static, sqlx::Postgres> {
    // Held open on purpose across the test, then rolled back: not `in_tx`'s shape.
    #[allow(clippy::disallowed_methods)]
    let mut tx = pool.begin().await.unwrap();
    let sql = match table {
        "api_keys" => "LOCK TABLE api_keys IN ACCESS EXCLUSIVE MODE",
        "sessions" => "LOCK TABLE sessions IN ACCESS EXCLUSIVE MODE",
        "rate_counts" => "LOCK TABLE rate_counts IN ACCESS EXCLUSIVE MODE",
        _ => unreachable!("{table}"),
    };
    sqlx::query(sql).execute(&mut *tx).await.unwrap();
    tx
}

/// Queries in this database waiting on a table's lock: those stuck behind `lock`. Matched
/// by what they wait on, not how they're spelled: startup's `CREATE INDEX CONCURRENTLY`
/// waits on the lock's transaction, never on a table, so it isn't counted.
async fn waiting(pool: &PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
         WHERE datname = current_database() AND wait_event_type = 'Lock'
           AND wait_event = 'relation'",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Until `waiting` is `n`, or a minute has passed.
async fn wait_for(pool: &PgPool, n: i64) {
    for _ in 0..12_000 {
        if waiting(pool).await == n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(waiting(pool).await, n);
}

type Answers = tokio::task::JoinSet<(u16, Option<String>)>;

/// `n` `GET /api/messages` with `lines` from each of `peers`, all at once.
fn flood(
    app: &Router,
    peers: &[String],
    n: usize,
    lines: &[(&'static str, HeaderValue)],
) -> Answers {
    flood_as(app, peers, n, (Method::GET, "/api/messages"), lines)
}

/// `flood`, with `method` to `uri`.
fn flood_as(
    app: &Router,
    peers: &[String],
    n: usize,
    (method, uri): (Method, &str),
    lines: &[(&'static str, HeaderValue)],
) -> Answers {
    let mut set = tokio::task::JoinSet::new();
    for peer in peers {
        for _ in 0..n {
            let (app, peer, lines) = (app.clone(), peer.clone(), lines.to_vec());
            let (method, uri) = (method.clone(), uri.to_owned());
            set.spawn(async move {
                let res = call(&app, req(&peer, method, &uri, &lines, None)).await;
                let retry = res
                    .headers()
                    .get("retry-after")
                    .map(|v| v.to_str().unwrap().to_owned());
                (res.status().as_u16(), retry)
            });
        }
    }
    set
}

/// Waits until every request of `set` (`total` of them) has either been answered or is a
/// lookup waiting on the lock, beside `before` already waiting: the answers so far, and how
/// many of `set`'s wait.
async fn settle(
    set: &mut Answers,
    pool: &PgPool,
    total: usize,
    before: i64,
) -> (Vec<(u16, Option<String>)>, i64) {
    let mut done = Vec::new();
    for _ in 0..12_000 {
        while let Some(r) = set.try_join_next() {
            done.push(r.unwrap());
        }
        let stuck = waiting(pool).await - before;
        if done.len() as i64 + stuck == total as i64 {
            return (done, stuck);
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let statuses: Vec<_> = done.iter().map(|d| d.0).collect();
    panic!(
        "{} answered {statuses:?}, {} waiting, of {total}",
        done.len(),
        waiting(pool).await - before
    );
}

/// All answered `503 Busy` with `Retry-After: 1`, from memory.
fn all_busy(done: &[(u16, Option<String>)]) {
    assert!(
        done.iter().all(|d| *d == (503, Some("1".into()))),
        "{done:?}"
    );
}

/// `app`'s answer to `r`, which mustn't be looked up: a lookup waiting on the lock (one more
/// than `before`) fails the test rather than hangs it.
async fn answered_from_memory(app: &Router, r: Request<Body>, pool: &PgPool, before: i64) -> Out {
    let task = {
        let app = app.clone();
        tokio::spawn(async move { go(&app, r).await })
    };
    for _ in 0..12_000 {
        if task.is_finished() {
            return task.await.unwrap();
        }
        assert!(waiting(pool).await <= before, "it was looked up");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("never answered");
}

/// A well-formed key nobody has, so its lookup reads `api_keys`.
const GUESS: &str = "Bearer tcy_nope_0123456789abcdef";

/// A made-up session cookie, so its lookup reads `sessions`.
const MADE_UP: &str = "__Host-tachyon_session=tcs_made_up";

fn guess() -> [(&'static str, HeaderValue); 1] {
    [("authorization", h(GUESS))]
}

fn made_up() -> [(&'static str, HeaderValue); 2] {
    [("cookie", h(MADE_UP)), ("origin", h(ORIGIN))]
}

/// A key minted by `admin` that can read `messages`: its ID, and its `Authorization`.
async fn new_key(admin: &Router) -> (String, String) {
    let body = json!({"name": "site", "scopes": ["messages:read"]}).to_string();
    let key = common::send(admin, "POST", "/api/auth/keys", Some(&body)).await;
    assert_eq!(key.status, 201, "{}", key.json);
    (
        key.json["id"].as_str().unwrap().to_owned(),
        format!("Bearer {}", key.json["key"].as_str().unwrap()),
    )
}

/// A `GET /api/messages` from `peer` with `lines`.
fn get(peer: &str, lines: &[(&str, HeaderValue)]) -> Request<Body> {
    req(peer, Method::GET, "/api/messages", lines, None)
}

/// The address, the `n`th of a block, for a flood test.
fn peer(block: u8, n: usize) -> Vec<String> {
    vec![addr(block, n)]
}

/// Guessed keys from three addresses: the first holds the anonymous share and its own eight
/// reserve slots, the next eight more, the last the two the reserve has left; the rest are
/// 503 from memory. A proven Admin is served; a caller with no credential isn't, since the
/// anonymous share is full.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_bad_key_flood_holds_the_anonymous_share_and_eight_more(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let served = wide(&pool).await;
    let (app, admin) = site(&served, caps(40, 4, "1000/hour")).await;
    let held = lock(&pool, "api_keys").await;
    let mut floods = Vec::new();
    let mut before = 0;
    for (n, expect) in [(0, 12), (1, 8), (2, 2)] {
        let mut set = flood(&app, &peer(20, n), 30, &guess());
        let (done, stuck) = settle(&mut set, &pool, 30, before).await;
        assert_eq!(stuck, expect, "address {n}");
        all_busy(&done);
        before += stuck;
        floods.push(set);
    }
    assert_eq!(waiting(&pool).await, 22);
    let out = go(&admin, get(&addr(20, 3), &[])).await;
    assert_eq!(out.status, 200, "the Admin: {}", out.json);
    let res = call(&app, get(&addr(20, 3), &[])).await;
    assert_eq!(res.status(), 503);
    assert_eq!(res.headers()["retry-after"], "1");
    held.rollback().await.unwrap();
    for set in floods {
        for (status, _) in set.join_all().await {
            assert_eq!(status, 401);
        }
    }
    served.close().await;
    pool.close().await;
}

/// Made-up cookies are held the same way, 12, 8 and 2, and never counted; an Admin's key
/// used once before is served all the while.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stale_cookie_flood_is_held_the_same_way_and_never_counted(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let served = wide(&pool).await;
    let (app, admin) = site(&served, caps(40, 4, "1000/hour")).await;
    let (_, key) = new_key(&admin).await;
    let with_key = [("authorization", h(&key))];
    assert_eq!(go(&app, get(&addr(21, 3), &with_key)).await.status, 200);
    let held = lock(&pool, "sessions").await;
    let mut floods = Vec::new();
    let mut before = 0;
    for (n, expect) in [(0, 12), (1, 8), (2, 2)] {
        let mut set = flood(&app, &peer(21, n), 30, &made_up());
        let (done, stuck) = settle(&mut set, &pool, 30, before).await;
        assert_eq!(stuck, expect, "address {n}");
        all_busy(&done);
        before += stuck;
        floods.push(set);
    }
    let out = go(&app, get(&addr(21, 3), &with_key)).await;
    assert_eq!(out.status, 200, "the Admin's key: {}", out.json);
    held.rollback().await.unwrap();
    for set in floods {
        for (status, _) in set.join_all().await {
            // Anonymous now, each needs an anonymous slot, and four go round.
            assert!(matches!(status, 200 | 503), "{status}");
        }
    }
    assert!(counts(&served, CF).await.is_empty());
    served.close().await;
    pool.close().await;
}

/// From an address that's refused and flooding, every credential verified before passes,
/// however many at once; one never seen waits for a free slot, gets one elsewhere, and is
/// proven from then on. Admission never answers 429.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_proven_credential_passes_a_flood_from_its_own_refused_address(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let served = wide(&pool).await;
    let (app, admin) = site(&served, caps(40, 4, "1/hour")).await;
    common::add_user(&served, "ed@example.com", "editor").await;
    let a = addr(22, 0);
    let (_, right) = new_key(&admin).await;
    let (_, k1) = new_key(&admin).await;
    let (_, k2) = new_key(&admin).await;
    let auth = |v: &str| [("authorization", h(v))];
    assert_eq!(go(&app, get(&a, &guess())).await.status, 401);
    assert_limited(&go(&app, get(&a, &guess())).await, "refused");
    let out = go(&app, get(&a, &auth(&right))).await;
    assert_eq!(
        out.status, 200,
        "a right key from a refused address: {}",
        out.json
    );
    assert_eq!(go(&app, get(&a, &auth(&k1))).await.status, 200);
    let login = json!({"email": "ed@example.com", "password": PASSWORD}).to_string();
    let res = call(
        &app,
        req(&a, Method::POST, "/api/auth/login", &[], Some(&login)),
    )
    .await;
    assert_eq!(res.status(), 200);
    let cookie = h(res.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap());
    // Its body holds an anonymous slot until it's gone.
    drop(res);
    let cookie = [("cookie", cookie), ("origin", h(ORIGIN))];
    assert_eq!(go(&app, get(&a, &cookie)).await.status, 200);

    let held = lock(&pool, "sessions").await;
    let guessed = [("authorization", h("Bearer tcs_guessed"))];
    let mut set = flood(&app, std::slice::from_ref(&a), 30, &guessed);
    let (done, stuck) = settle(&mut set, &pool, 30, 0).await;
    assert_eq!(stuck, 12);
    all_busy(&done);
    // Everything left of the outer cap, all at once.
    let parallel = flood(&app, std::slice::from_ref(&a), 40 - 12, &auth(&k1));
    for (status, _) in parallel.join_all().await {
        assert_eq!(status, 200, "a proven key from the flooding address");
    }
    // The proven cookie isn't turned away: its lookup waits on the lock with the flood's.
    let waiter = {
        let (app, r) = (app.clone(), get(&a, &cookie));
        tokio::spawn(async move { go(&app, r).await.status })
    };
    wait_for(&pool, 13).await;
    let res = call(&app, get(&a, &auth(&k2))).await;
    assert_eq!(res.status(), 503, "a first use at a full reserve");
    assert_eq!(res.headers()["retry-after"], "1");
    assert_eq!(go(&app, get(&addr(22, 1), &auth(&k2))).await.status, 200);
    assert_eq!(go(&app, get(&a, &auth(&k2))).await.status, 200);
    held.rollback().await.unwrap();
    assert_eq!(waiter.await.unwrap(), 200);
    for (status, _) in set.join_all().await {
        assert_eq!(status, 429);
    }
    served.close().await;
    pool.close().await;
}

/// A malformed credential needs no lookup, but its slot is held until it's counted and
/// answered: with the counts locked, the anonymous share and the client's eight wait for
/// one count, and the rest are 503.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_malformed_credential_holds_its_slot_until_it_is_counted(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let served = wide(&pool).await;
    let (app, admin) = site(&served, caps(40, 4, "1000/hour")).await;
    let held = lock(&pool, "rate_counts").await;
    let basic = [("authorization", h("Basic YTpi"))];
    let mut set = flood(&app, &peer(23, 0), 30, &basic);
    let mut done = Vec::new();
    for _ in 0..12_000 {
        while let Some(r) = set.try_join_next() {
            done.push(r.unwrap());
        }
        if done.len() == 18 && waiting(&pool).await == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(done.len(), 18, "{done:?}");
    all_busy(&done);
    assert_eq!(set.len(), 12, "unanswered");
    assert_eq!(
        waiting(&pool).await,
        1,
        "one count, the rest in line for it"
    );
    let out = go(&admin, get(&addr(23, 1), &[])).await;
    assert_eq!(out.status, 200, "the Admin: {}", out.json);
    held.rollback().await.unwrap();
    for (status, _) in set.join_all().await {
        assert_eq!(status, 401);
    }
    served.close().await;
    pool.close().await;
}

/// Anonymous callers in their handlers and a full reserve together leave room under the
/// outer cap for a signed-in caller.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn anonymous_readers_and_a_full_reserve_leave_signed_in_callers_room(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let served = wide(&pool).await;
    let (app, admin) = site(&served, caps(12, 8, "1000/hour")).await;
    let mut held = Vec::new();
    for n in 0..8 {
        let id = uuid::Uuid::now_v7();
        let pause = tachyon_api::pause_next_create(id);
        let body = json!({"id": id, "title": "hi"}).to_string();
        let r = req(
            &addr(24, n),
            Method::POST,
            "/api/messages",
            &[],
            Some(&body),
        );
        let app = app.clone();
        let task = tokio::spawn(async move { go(&app, r).await.status });
        tokio::time::timeout(Duration::from_secs(60), pause.reached())
            .await
            .expect("the create never arrived");
        held.push((pause, task));
    }
    let locked = lock(&pool, "api_keys").await;
    let mut set = flood(&app, &peer(24, 9), 10, &guess());
    let (done, stuck) = settle(&mut set, &pool, 10, 0).await;
    assert_eq!(stuck, 2, "the reserve");
    all_busy(&done);
    let out = go(&admin, get(&addr(24, 10), &[])).await;
    assert_eq!(out.status, 200, "the Admin: {}", out.json);
    locked.rollback().await.unwrap();
    for (pause, task) in held {
        pause.resume();
        assert_eq!(task.await.unwrap(), 201);
    }
    set.join_all().await;
    served.close().await;
    pool.close().await;
}

/// A key that failed and a cookie that resolved as no one are never proven: sent again as
/// a flood, they're admitted as any first use is.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_failed_or_stale_credential_is_never_proven(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let served = wide(&pool).await;
    let (app, _) = site(&served, caps(40, 4, "1000/hour")).await;
    let a = peer(25, 0);
    assert_eq!(go(&app, get(&a[0], &guess())).await.status, 401);
    assert_eq!(go(&app, get(&a[0], &made_up())).await.status, 200);
    for (table, lines) in [("api_keys", &guess()[..]), ("sessions", &made_up()[..])] {
        let held = lock(&pool, table).await;
        let mut set = flood(&app, &a, 30, lines);
        let (done, stuck) = settle(&mut set, &pool, 30, 0).await;
        assert_eq!(stuck, 12, "{table}");
        all_busy(&done);
        held.rollback().await.unwrap();
        set.join_all().await;
        wait_for(&pool, 0).await;
    }
    served.close().await;
    pool.close().await;
}

/// A proven key that's revoked is refused on its next request, and counted; a proven session
/// that's signed out is no one on its next. Either is forgotten: at a full reserve, the
/// revoked key is 503 from memory, not looked up.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_revoked_credential_is_refused_at_once_and_forgotten(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let served = wide(&pool).await;
    let (app, admin) = site(&served, caps(40, 4, "1000/hour")).await;
    common::add_user(&served, "ed@example.com", "editor").await;
    let a = addr(26, 0);
    let (id, key) = new_key(&admin).await;
    let with_key = [("authorization", h(&key))];
    assert_eq!(go(&app, get(&a, &with_key)).await.status, 200);
    let res = common::send(&admin, "DELETE", &format!("/api/auth/keys/{id}"), None).await;
    assert!(res.status.is_success(), "{}", res.json);
    assert_eq!(go(&app, get(&a, &with_key)).await.status, 401);
    assert_eq!(hits(&served, CF, &a).await, 1);

    let editor = common::signed_in(app.clone(), "ed@example.com").await;
    let me = |app: &Router| {
        let app = app.clone();
        let r = req(&a, Method::GET, "/api/auth/me", &[], None);
        async move { go(&app, r).await }
    };
    assert_eq!(me(&editor).await.status, 200);
    let out = go(
        &editor,
        req(&a, Method::POST, "/api/auth/logout", &[], None),
    )
    .await;
    assert!(out.status.is_success(), "{}", out.json);
    let out = me(&editor).await;
    assert_eq!(out.status, 401, "signed out: {}", out.json);
    assert_ne!(out.json["code"], "rate_limited");
    assert_eq!(
        hits(&served, CF, &a).await,
        1,
        "a stale cookie isn't counted"
    );

    let held = lock(&pool, "api_keys").await;
    let mut set = flood(&app, std::slice::from_ref(&a), 30, &guess());
    let (_, stuck) = settle(&mut set, &pool, 30, 0).await;
    assert_eq!(stuck, 12);
    let out = answered_from_memory(&app, get(&a, &with_key), &pool, 12).await;
    assert_eq!(out.status, 503, "the revoked key: {}", out.json);
    // The signed-out cookie too: were it still proven, its lookup would wait on `sessions`.
    let sessions = lock(&pool, "sessions").await;
    let out = answered_from_memory(&editor, get(&a, &[]), &pool, 12).await;
    assert_eq!(out.status, 503, "the signed-out cookie: {}", out.json);
    sessions.rollback().await.unwrap();
    held.rollback().await.unwrap();
    set.join_all().await;
    served.close().await;
    pool.close().await;
}

/// Lookups cancelled mid-flight, and a client turned away at a full reserve, give back every
/// slot and every count: each round holds exactly as many as the first.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_cancelled_or_refused_lookup_gives_everything_back(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let served = wide(&pool).await;
    let (app, _) = site(&served, caps(40, 4, "1000/hour")).await;
    let a = peer(27, 0);
    for round in 0..3 {
        let held = lock(&pool, "api_keys").await;
        let mut set = flood(&app, &a, 30, &guess());
        let (_, stuck) = settle(&mut set, &pool, 30, 0).await;
        assert_eq!(stuck, 12, "round {round}");
        set.abort_all();
        while let Some(r) = set.join_next().await {
            assert!(r.is_err_and(|e| e.is_cancelled()), "round {round}");
        }
        held.rollback().await.unwrap();
        wait_for(&pool, 0).await;
    }
    // Three others fill the reserve, and the first is turned away at it.
    let held = lock(&pool, "api_keys").await;
    let mut floods = Vec::new();
    let mut before = 0;
    for (n, expect) in [(1, 12), (2, 8), (3, 2)] {
        let mut set = flood(&app, &peer(27, n), 30, &guess());
        let (done, stuck) = settle(&mut set, &pool, 30, before).await;
        assert_eq!(stuck, expect, "address {n}");
        all_busy(&done);
        before += stuck;
        floods.push(set);
    }
    let mut set = flood(&app, &a, 30, &guess());
    let (done, stuck) = settle(&mut set, &pool, 30, before).await;
    assert_eq!(stuck, 0, "at a full reserve");
    all_busy(&done);
    held.rollback().await.unwrap();
    for set in floods {
        set.join_all().await;
    }
    wait_for(&pool, 0).await;
    let held = lock(&pool, "api_keys").await;
    let mut set = flood(&app, &a, 30, &guess());
    let (_, stuck) = settle(&mut set, &pool, 30, 0).await;
    assert_eq!(stuck, 12, "after a full reserve");
    held.rollback().await.unwrap();
    set.join_all().await;
    served.close().await;
    pool.close().await;
}

/// A request is judged by its bearer when it has one: a proven cookie beside a guessed
/// bearer doesn't carry it past a full reserve.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_bearer_beside_a_proven_cookie_is_judged_by_the_bearer(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let served = wide(&pool).await;
    let (app, _) = site(&served, caps(40, 4, "1000/hour")).await;
    common::add_user(&served, "ed@example.com", "editor").await;
    let a = addr(28, 0);
    let cookie = editor_cookie(&app, "ed@example.com").await;
    let held = lock(&pool, "api_keys").await;
    let mut set = flood(&app, std::slice::from_ref(&a), 30, &guess());
    let (_, stuck) = settle(&mut set, &pool, 30, 0).await;
    assert_eq!(stuck, 12);
    let both = [
        ("authorization", h(GUESS)),
        ("cookie", cookie),
        ("origin", h(ORIGIN)),
    ];
    let out = answered_from_memory(&app, get(&a, &both), &pool, 12).await;
    assert_eq!(out.status, 503, "{}", out.json);
    held.rollback().await.unwrap();
    set.join_all().await;
    served.close().await;
    pool.close().await;
}

/// A session cookie for `email`, signed in through `app` and used once, so it's proven.
async fn editor_cookie(app: &Router, email: &str) -> HeaderValue {
    let login = json!({"email": email, "password": PASSWORD}).to_string();
    let res = call(
        app,
        req(
            "198.51.100.99",
            Method::POST,
            "/api/auth/login",
            &[],
            Some(&login),
        ),
    )
    .await;
    assert_eq!(res.status(), 200);
    let cookie = res.headers()["set-cookie"].to_str().unwrap();
    let cookie = h(cookie.split(';').next().unwrap());
    let lines = [("cookie", cookie.clone()), ("origin", h(ORIGIN))];
    assert_eq!(go(app, get("198.51.100.99", &lines)).await.status, 200);
    cookie
}

/// A stale cookie is no one: its lookup takes a slot of the anonymous share, as any caller
/// with no credential does, and its request, once found signed out, an anonymous slot, never
/// a signed-in caller's.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_stale_cookie_is_anonymous_for_the_cap(opts: PgPoolOptions, connect: PgConnectOptions) {
    let pool = heavy(opts, connect).await;
    let served = wide(&pool).await;
    let (app, admin) = site(&served, caps(10, 1, "off")).await;
    let (_, key) = new_key(&admin).await;
    let with_key = [("authorization", h(&key))];
    assert_eq!(go(&app, get("203.0.113.63", &with_key)).await.status, 200);
    let stale = [
        ("cookie", h("__Host-tachyon_session=tcs_stale")),
        ("origin", h(ORIGIN)),
    ];
    // Nothing else in flight: one stale cookie takes one anonymous slot, then another.
    assert_eq!(go(&app, get("203.0.113.60", &stale)).await.status, 200);
    // Its lookup holds the anonymous share...
    let held = lock(&pool, "sessions").await;
    let waiter = {
        let (app, r) = (app.clone(), get("203.0.113.60", &stale));
        tokio::spawn(async move { go(&app, r).await.status })
    };
    wait_for(&pool, 1).await;
    let out = go(&app, get("203.0.113.62", &[])).await;
    assert_eq!(
        (out.status.as_u16(), out.json["detail"].as_str()),
        (503, Some("The server is busy."))
    );
    // ...and not the signed-in callers' room.
    let out = go(&app, get("203.0.113.63", &with_key)).await;
    assert_eq!(out.status, 200, "the Admin: {}", out.json);
    held.rollback().await.unwrap();
    assert_eq!(waiter.await.unwrap(), 200);
    // In its handler, it holds the anonymous share: no one else anonymous gets in, but the
    // Admin does.
    let id = uuid::Uuid::now_v7();
    let pause = tachyon_api::pause_next_create(id);
    let body = json!({"id": id, "title": "hi"}).to_string();
    let creating = {
        let r = req(
            "203.0.113.60",
            Method::POST,
            "/api/messages",
            &stale,
            Some(&body),
        );
        let app = app.clone();
        tokio::spawn(async move { go(&app, r).await.status })
    };
    tokio::time::timeout(Duration::from_secs(60), pause.reached())
        .await
        .expect("the create never arrived");
    assert_eq!(go(&app, get("203.0.113.62", &[])).await.status, 503);
    assert_eq!(
        common::send(&admin, "GET", "/api/messages", None)
            .await
            .status,
        200
    );
    pause.resume();
    assert_eq!(creating.await.unwrap(), 201);
    served.close().await;
    pool.close().await;
}

/// 120 parallel first-use signed-in requests from one address, at the default caps, all get
/// through; and at a tight cap, once one request has proven the credential, as many as the
/// outer cap holds.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_clean_client_in_parallel_is_never_held_back(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let served = wide(&pool).await;
    let _ = site(&served, limits("off", "30/min")).await;
    let parallel = |app: Router, n: usize| {
        let mut set = tokio::task::JoinSet::new();
        for _ in 0..n {
            let app = app.clone();
            set.spawn(async move { go(&app, get("203.0.113.80", &[])).await.status });
        }
        set.join_all()
    };
    // A fresh router: nothing is proven on it yet.
    let first = another(&served, limits("off", "30/min")).await;
    let admin = common::signed_in(first, ADMIN).await;
    let got = parallel(admin, 120).await;
    assert!(got.iter().all(|s| *s == 200), "{got:?}");
    let tight = another(&served, caps(40, 4, "30/min")).await;
    let admin = common::signed_in(tight, ADMIN).await;
    assert_eq!(go(&admin, get("203.0.113.80", &[])).await.status, 200);
    let got = parallel(admin, 40).await;
    assert!(got.iter().all(|s| *s == 200), "{got:?}");
    served.close().await;
    pool.close().await;
}

/// Verified, a caller's lookup slot goes back before its handler runs: one held there
/// leaves the anonymous share free.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_verified_caller_holds_no_anonymous_slot_in_its_handler(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let served = wide(&pool).await;
    let _ = site(&served, caps(3, 1, "off")).await;
    let app = another(&served, caps(3, 1, "off")).await;
    let admin = common::signed_in(app.clone(), ADMIN).await;
    let id = uuid::Uuid::now_v7();
    let pause = tachyon_api::pause_next_create(id);
    let body = json!({"id": id, "title": "hi"}).to_string();
    let creating = {
        let r = req(
            "203.0.113.81",
            Method::POST,
            "/api/messages",
            &[],
            Some(&body),
        );
        tokio::spawn(async move { go(&admin, r).await.status })
    };
    tokio::time::timeout(Duration::from_secs(60), pause.reached())
        .await
        .expect("the create never arrived");
    let out = go(&app, get("203.0.113.82", &[])).await;
    assert_eq!(out.status, 200, "anonymous: {}", out.json);
    pause.resume();
    assert_eq!(creating.await.unwrap(), 201);
    served.close().await;
    pool.close().await;
}

/// The reserve's 8 belong to the limits' client, not the address on the socket: ten
/// addresses of one IPv6 /64 hold 8 between them, and behind a trusted proxy each client it
/// names holds its own 8, not the proxy's.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_reserve_is_counted_by_client_not_by_address(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let served = wide(&pool).await;
    let (app, _) = site(&served, caps(40, 4, "1000/hour")).await;
    let held = lock(&pool, "api_keys").await;
    let mut first = flood(&app, &peer(29, 0), 30, &guess());
    let (_, stuck) = settle(&mut first, &pool, 30, 0).await;
    assert_eq!(stuck, 12);
    let same64: Vec<String> = (1..=10).map(|i| format!("2001:db8:29:2::{i:x}")).collect();
    let mut v6 = flood(&app, &same64, 2, &guess());
    let (done, stuck) = settle(&mut v6, &pool, 20, 12).await;
    assert_eq!(stuck, 8, "one /64 is one client");
    all_busy(&done);
    held.rollback().await.unwrap();
    first.join_all().await;
    v6.join_all().await;
    wait_for(&pool, 0).await;

    let header = ClientIpHeader::from_name("x-forwarded-for").unwrap();
    let proxied = another(
        &served,
        behind(caps(40, 4, "1000/hour"), &["10.0.0.0/8"], header),
    )
    .await;
    let proxy = ["10.0.0.1".to_owned()];
    let named = |client: &str| [("authorization", h(GUESS)), ("x-forwarded-for", h(client))];
    let held = lock(&pool, "api_keys").await;
    let mut floods = Vec::new();
    let mut before = 0;
    for (client, expect) in [("198.29.0.1", 12), ("198.29.0.2", 8)] {
        let mut set = flood(&proxied, &proxy, 30, &named(client));
        let (done, stuck) = settle(&mut set, &pool, 30, before).await;
        assert_eq!(stuck, expect, "{client} through the proxy");
        all_busy(&done);
        before += stuck;
        floods.push(set);
    }
    held.rollback().await.unwrap();
    for set in floods {
        set.join_all().await;
    }
    served.close().await;
    pool.close().await;
}

/// A reserve slot coming back gives its client back one, not all: an address holding 8,
/// one of them still waiting, gets 7 more once the other 7 finish.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_reserve_slot_given_back_frees_one_turn_not_all(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let served = wide(&pool).await;
    let (app, _) = site(&served, caps(40, 4, "1000/hour")).await;
    let (a, b) = (addr(30, 0), addr(30, 1));
    let sessions = lock(&pool, "sessions").await;
    let keys = lock(&pool, "api_keys").await;
    // Another address holds the anonymous share.
    let mut fill = flood(&app, std::slice::from_ref(&b), 4, &made_up());
    let (_, stuck) = settle(&mut fill, &pool, 4, 0).await;
    assert_eq!(stuck, 4);
    let mut seven = flood(&app, std::slice::from_ref(&a), 7, &guess());
    let (_, stuck) = settle(&mut seven, &pool, 7, 4).await;
    assert_eq!(stuck, 7);
    let tcs = [("authorization", h("Bearer tcs_guessed"))];
    let mut one = flood(&app, std::slice::from_ref(&a), 1, &tcs);
    let (_, stuck) = settle(&mut one, &pool, 1, 11).await;
    assert_eq!(stuck, 1);
    let out = answered_from_memory(&app, get(&a, &guess()), &pool, 12).await;
    assert_eq!(out.status, 503, "a ninth");
    keys.rollback().await.unwrap();
    for (status, _) in seven.join_all().await {
        assert_eq!(status, 401);
    }
    wait_for(&pool, 5).await;
    let keys = lock(&pool, "api_keys").await;
    let mut more = flood(&app, std::slice::from_ref(&a), 30, &guess());
    let (done, stuck) = settle(&mut more, &pool, 30, 5).await;
    assert_eq!(stuck, 7, "one of the eight is still held");
    all_busy(&done);
    keys.rollback().await.unwrap();
    sessions.rollback().await.unwrap();
    more.join_all().await;
    one.join_all().await;
    fill.join_all().await;
    served.close().await;
    pool.close().await;
}

/// A failed credential's slot is held until its answer has been read, not only until it's
/// counted: thirty answers left unread from one address are 12 answered and 18 refused, as
/// 401s and then as 429s; a proven key passes all the while, and an anonymous read once
/// they're dropped.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_failed_credential_holds_its_slot_until_its_answer_is_read(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let served = wide(&pool).await;
    let (app, admin) = site(&served, caps(40, 4, "5/hour")).await;
    let (_, key) = new_key(&admin).await;
    let with_key = [("authorization", h(&key))];
    let (a, f) = (addr(31, 0), addr(31, 1));
    assert_eq!(go(&app, get(&a, &with_key)).await.status, 200);
    for refused in [false, true] {
        if refused {
            for _ in 0..6 {
                go(&app, get(&a, &guess())).await;
            }
        }
        let mut unread = Vec::new();
        for _ in 0..30 {
            unread.push(call(&app, get(&a, &guess())).await);
        }
        let answered: Vec<u16> = unread
            .iter()
            .map(|r| r.status().as_u16())
            .filter(|s| *s != 503)
            .collect();
        assert_eq!(answered.len(), 12, "refused {refused}: {answered:?}");
        // Five failures an hour: the first round's past five, and all the second's, are 429.
        let want: &[u16] = if refused { &[429] } else { &[401, 429] };
        assert!(answered.iter().all(|s| want.contains(s)), "{answered:?}");
        assert_eq!(go(&app, get(&a, &with_key)).await.status, 200, "proven");
        assert_eq!(go(&app, get(&f, &[])).await.status, 503, "anonymous");
        drop(unread);
        assert_eq!(go(&app, get(&f, &[])).await.status, 200, "anonymous, after");
    }
    served.close().await;
    pool.close().await;
}

/// Admission doesn't depend on the method: guessed keys sent as `POST` and as `DELETE` are
/// held 12 at a time from one address, as `GET`s are.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn admission_holds_for_every_method(opts: PgPoolOptions, connect: PgConnectOptions) {
    let pool = heavy(opts, connect).await;
    let served = wide(&pool).await;
    let (app, _) = site(&served, caps(40, 4, "1000/hour")).await;
    let gone = format!("/api/messages/{}", uuid::Uuid::now_v7());
    for (n, method, uri) in [
        (0, Method::POST, "/api/messages"),
        (1, Method::DELETE, gone.as_str()),
        (2, Method::PATCH, gone.as_str()),
    ] {
        let held = lock(&pool, "api_keys").await;
        let mut set = flood_as(&app, &peer(32, n), 30, (method.clone(), uri), &guess());
        let (done, stuck) = settle(&mut set, &pool, 30, 0).await;
        assert_eq!(stuck, 12, "{method}");
        all_busy(&done);
        held.rollback().await.unwrap();
        set.join_all().await;
        wait_for(&pool, 0).await;
    }
    served.close().await;
    pool.close().await;
}

/// A share link and a preview token that have worked once are proven like any verified
/// credential: at a full reserve, from the flooding address, both still get through.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_share_link_and_a_preview_token_are_proven_once_they_work(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let served = wide(&pool).await;
    let (app, admin) = site(&served, caps(40, 4, "1000/hour")).await;
    let page = common::send(&admin, "POST", "/api/pages", Some(r#"{"path": "a"}"#)).await;
    assert_eq!(page.status, 201, "{}", page.json);
    let id = page.json["doc"]["id"]
        .as_str()
        .or(page.json["id"].as_str())
        .unwrap()
        .to_owned();
    let share = common::send(
        &admin,
        "POST",
        &format!("/api/pages/{id}/share"),
        Some("{}"),
    )
    .await;
    assert_eq!(share.status, 201, "{}", share.json);
    let share = [
        (
            "authorization",
            h(&format!("Bearer {}", share.json["token"].as_str().unwrap())),
        ),
        ("tachyon-share", h("1")),
    ];
    let preview = json!({"previewToken": true}).to_string();
    let preview = common::send(
        &admin,
        "POST",
        &format!("/api/pages/{id}/preview"),
        Some(&preview),
    )
    .await;
    assert_eq!(preview.status, 200, "{}", preview.json);
    let token = preview.json["previewToken"]["token"].as_str().unwrap();
    let preview = [("authorization", h(&format!("Bearer {token}")))];
    let a = addr(33, 0);
    let read = |lines: &[(&str, HeaderValue)]| {
        req(
            &a,
            Method::GET,
            &format!("/api/pages/{id}?draft=true"),
            lines,
            None,
        )
    };
    assert_eq!(go(&app, read(&share)).await.status, 200, "the share link");
    assert_eq!(
        go(&app, read(&preview)).await.status,
        200,
        "the preview token"
    );
    // A share link's lookup reads `api_keys`, a preview token's `sessions`: each is sent
    // while the other table holds a flood.
    for (table, flooded, lines, what) in [
        (
            "sessions",
            [("authorization", h("Bearer tcs_guessed"))],
            &share[..],
            "the share link",
        ),
        ("api_keys", guess(), &preview[..], "the preview token"),
    ] {
        let held = lock(&pool, table).await;
        let mut set = flood(&app, std::slice::from_ref(&a), 30, &flooded);
        let (_, stuck) = settle(&mut set, &pool, 30, 0).await;
        assert_eq!(stuck, 12);
        let out = go(&app, read(lines)).await;
        assert_eq!(out.status, 200, "{what} at a full reserve: {}", out.json);
        held.rollback().await.unwrap();
        set.join_all().await;
        wait_for(&pool, 0).await;
    }
    served.close().await;
    pool.close().await;
}

/// The admin's files and the 404 for no route are no one's: they take anonymous slots, so a
/// flood of them, served answers left unread, can't refuse a proven key. (An answer turned
/// away is read at once, as one from memory is written at once over a socket.)
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn admin_files_and_404s_cant_refuse_a_proven_key(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = heavy(opts, connect).await;
    let served = wide(&pool).await;
    let (app, admin) = site(&served, caps(8, 2, "1000/hour")).await;
    let (_, key) = new_key(&admin).await;
    let with_key = [("authorization", h(&key))];
    let d = addr(34, 0);
    assert_eq!(go(&app, get(&d, &with_key)).await.status, 200);
    for path in ["/admin/", "/nope", "/api/nope/x/y/z/w"] {
        let mut unread = Vec::new();
        for _ in 0..8 {
            let res = call(&app, req(&d, Method::GET, path, &[], None)).await;
            // Served (an unbuilt admin answers 503 too, with no `Retry-After`), or turned away.
            if !res.headers().contains_key("retry-after") {
                unread.push(res);
            }
        }
        assert_eq!(unread.len(), 2, "{path}: the anonymous share");
        let out = go(&app, get(&d, &with_key)).await;
        assert_eq!(out.status, 200, "{path}: the proven key: {}", out.json);
        drop(unread);
    }
    served.close().await;
    pool.close().await;
}
