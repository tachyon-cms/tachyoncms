//! The authorization matrix (G4 item 1, every route), session and key lifecycle (item 4)
//! and cross-site rules (item 5). Driven by the route table: who
//! may call a route is its `Who`, never a list kept here.

mod common;
#[path = "common/needs.rs"]
mod needs;
#[path = "common/principals.rs"]
mod principals;
#[path = "common/ruled.rs"]
mod ruled;

use std::time::Instant;

use axum::http::{HeaderValue, Method};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{AuthConfig, AuthState, LimitRule, Need, Who, route_table};

use needs::{PASSWORD, call, concrete, request_from};
use principals::{
    ANONYMOUS_MAY, Area, P, POSTS, SUCCESS, World, anonymous_may, answer, area, cookie,
    decided_by_rules, expected, holds_document_value, lists_user, reads_document, world,
};

/// What a password change or the recovery sets.
const NEW_PASSWORD: &str = "another horse battery";

/// Every row of `area`, sent as every principal with its needs made for that principal,
/// answers what `expected` reads off the row's `Who` and its collection's rules. Each
/// (route, principal) that doesn't is one line of the failure. Where a 200 could still
/// leak, its body is checked too; a refusal must carry no document value at all.
async fn matrix(pool: PgPool, of: Area) {
    let started = Instant::now();
    let mut world = world(pool).await;
    let rows: Vec<_> = route_table()
        .into_iter()
        .filter(|r| area(r) == of)
        .collect();
    let principals = P::all();
    let mut wrong = Vec::new();
    for row in &rows {
        for p in &principals {
            let want = expected(row, p);
            let (made, uri, body) = world.prepare(row, *p).await;
            let collection = made
                .collection
                .as_deref()
                .or(made.global.as_deref())
                .unwrap_or(POSTS);
            let res = world
                .send_as(*p, collection, row.method.clone(), &uri, body.as_deref())
                .await;
            let line =
                |what: String| format!("  {} {} as {p:?} ({uri}): {what}", row.method, row.path);
            // The backstop needs no expectation: a 2xx to a caller with no live credential
            // is wrong on any row not listed as open, even where `expected` agrees.
            if p.unauthenticated() && res.status.is_success() && !anonymous_may(row) {
                wrong.push(line(format!(
                    "a caller with no live credential got {} (not in ANONYMOUS_MAY) {}",
                    res.status, res.json
                )));
            }
            if res.status.as_u16() != want {
                wrong.push(line(format!(
                    "expected {want}, got {} {}",
                    res.status, res.json
                )));
            } else if res.status.is_client_error() && holds_document_value(&res.json) {
                wrong.push(line(format!("a refusal carries a document: {}", res.json)));
            } else if row.path == "/api/users/access" && want == 200 {
                // A 200 can still leak: the body answers for the user only when it may.
                let user = made.user.as_deref().unwrap();
                let fine = match lists_user(p) {
                    true => res
                        .json
                        .as_object()
                        .is_some_and(|m| m.len() == 1 && m.contains_key(user)),
                    false => res.json == json!({}),
                };
                if !fine {
                    wrong.push(line(format!(
                        "{} the user, got {}",
                        match lists_user(p) {
                            true => "should answer for just",
                            false => "should answer {} for",
                        },
                        res.json
                    )));
                }
            } else if row.path == "/api/{collection}/access" && want == 200 {
                // Listed only when the caller may read it in some copy.
                let doc = made.document.as_deref().unwrap();
                let listed = res.json.as_object().map(|m| m.keys().collect::<Vec<_>>());
                let fine = match reads_document(row, p) {
                    true => listed == Some(vec![&doc.to_owned()]),
                    false => listed == Some(vec![]),
                };
                if !fine {
                    let should = match reads_document(row, p) {
                        true => "should list just",
                        false => "should leave out",
                    };
                    wrong.push(line(format!("{should} the document, got {}", res.json)));
                }
            }
            if row.path == "/api/auth/password" {
                world.restore().await;
            }
        }
    }
    eprintln!(
        "matrix ({of:?}): {} routes x {} principals = {} requests in {:?}",
        rows.len(),
        principals.len(),
        rows.len() * principals.len(),
        started.elapsed()
    );
    assert!(
        wrong.is_empty(),
        "{} of {} answers aren't what the table says:\n{}",
        wrong.len(),
        rows.len() * principals.len(),
        wrong.join("\n")
    );
}

/// The routes under `/api/auth`, `/api/setup`, `/api/users` and `/api/access`.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn auth_routes_answer_each_principal_as_the_table_says(pool: PgPool) {
    matrix(pool, Area::Auth).await;
}

/// A collection's document routes, the batch publish and the upload instructions, on
/// fixtures with no access rules: the role defaults and a key's scope decide.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn content_routes_answer_each_principal_as_the_table_says(pool: PgPool) {
    matrix(pool, Area::Content).await;
}

/// A global's routes, on globals with no access rules.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn global_routes_answer_each_principal_as_the_table_says(pool: PgPool) {
    matrix(pool, Area::Global).await;
}

/// Schemas, jobs, upload limits, roles, the admin app's files and the probes.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn admin_routes_answer_each_principal_as_the_table_says(pool: PgPool) {
    matrix(pool, Area::Admin).await;
}

/// The ruled world (`ruled`'s comment) as each of `principals`, one after another on the
/// same fixtures: what one does (empty the trash, publish with a `publish` key) the next
/// reads afresh, as each reads its own `GET`s first.
async fn ruled_pass(pool: PgPool, principals: &[P]) {
    let started = Instant::now();
    let world = world(pool).await;
    let r = ruled::ruled(&world).await;
    let mut wrong = Vec::new();
    for p in principals {
        wrong.extend(ruled::run(&world, &r, *p).await);
    }
    eprintln!(
        "ruled pass {principals:?}: {} documents in {:?}",
        r.docs.len(),
        started.elapsed()
    );
    assert!(
        wrong.is_empty(),
        "{} answers reach past what the caller reads:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// Signed out, and a stale cookie: the public reads only.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn ruled_rows_reach_nothing_hidden_signed_out(pool: PgPool) {
    ruled_pass(pool, &[P::Anonymous, P::ExpiredSession]).await;
}

/// A Viewer, and an Author with their own documents and another Author's.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn ruled_rows_reach_nothing_hidden_as_viewer_and_author(pool: PgPool) {
    ruled_pass(pool, &[P::Viewer, P::AuthorOwn]).await;
}

/// An Editor, whom the filter and the Admin-only rules still hold, and the Admin.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn ruled_rows_reach_nothing_hidden_as_editor_and_admin(pool: PgPool) {
    ruled_pass(pool, &[P::Editor, P::Admin]).await;
}

/// An Admin's `*:read` key, and an Editor's `admin` key (its owner's rules still apply).
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn ruled_rows_reach_nothing_hidden_by_read_and_editor_keys(pool: PgPool) {
    ruled_pass(pool, &[P::Key("*:read"), P::EditorAdminKey]).await;
}

/// A Viewer's and an Author's `*:write` keys: the scope never widens the owner.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn ruled_rows_reach_nothing_hidden_by_non_admin_write_keys(pool: PgPool) {
    ruled_pass(
        pool,
        &[
            P::UserKey("viewer", "*:write"),
            P::UserKey("author", "*:write"),
        ],
    )
    .await;
}

/// An Author's `*:share` key, then an Admin's `*:publish` key, which publishes what it
/// can't read (its owner's rights) and shows no more than the `id`.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn ruled_rows_reach_nothing_hidden_by_share_and_publish_keys(pool: PgPool) {
    ruled_pass(
        pool,
        &[P::UserKey("author", "*:share"), P::Key("*:publish")],
    )
    .await;
}

/// One check of `rules_decide_what_each_principal_reads`: a request, and what the caller
/// should get.
struct Check {
    method: Method,
    uri: String,
    body: Option<&'static str>,
    /// The collection a key's `{collection}` scope names.
    collection: &'static str,
    status: u16,
    /// On a 200: the documents it should show, by ID, exactly (a list or access report),
    /// or the one document a read gives.
    shows: Vec<String>,
}

/// Collections with rules of their own, read and written as every principal: a filter
/// that lets everyone read public documents and some roles all of them, drafts for some
/// roles only, a field hidden from all but those roles, a write limited by role, and a
/// collection only signed-in callers read. Each 200 shows exactly the documents the rules
/// let the caller read, and the hidden field only where they may read it. Expectations
/// are read off the rules as written here, as `tachyon_core::access::Rule` documents them:
/// a role rule, a filter, `signedIn`; an Admin passes every rule (`Caller::admin`); a
/// key's scope only narrows its owner's role.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn rules_decide_what_each_principal_reads(pool: PgPool) {
    use principals::{Act, scope_allows, to_rules};
    let world = world(pool).await;
    let ruled = json!({"slug": "ruled", "versions": {"drafts": true},
    "fields": [{"name": "title", "type": "text"}, {"name": "audience", "type": "text"},
               {"name": "secret", "type": "text",
                "access": {"read": {"role": ["editor", "admin"]}}}],
    "access": {
        "read": {"or": [{"role": ["author", "editor", "admin"]},
                        {"audience": {"equals": "public"}}]},
        "readDrafts": {"role": ["editor", "admin"]},
        "update": {"role": ["editor", "admin"]},
    }});
    let members = json!({"slug": "members", "fields": [{"name": "title", "type": "text"}],
                         "access": {"read": {"signedIn": true}}});
    for schema in [ruled, members] {
        world
            .site
            .ok(Method::POST, "/api/admin/collections", schema)
            .await;
    }
    let made = async |audience: &str, publish: bool| {
        let body = json!({"title": audience, "audience": audience, "secret": "the secret"});
        let id = world.site.id(Method::POST, "/api/ruled", body).await;
        if publish {
            let at = format!("/api/ruled/{id}/publish");
            world.site.ok(Method::POST, &at, Value::Null).await;
        }
        id
    };
    let (public, member, draft) = (
        made("public", true).await,
        made("members", true).await,
        made("public", false).await,
    );
    let m1 = world
        .site
        .id(Method::POST, "/api/members", json!({"title": "m1"}))
        .await;

    let mut wrong = Vec::new();
    for p in P::all() {
        let Some((role, scope)) = to_rules(&p) else {
            // Refused before any rule: a token is for one other document, a revoked key
            // is no credential.
            let status = if p == P::RevokedKey { 401 } else { 404 };
            for uri in ["/api/ruled", "/api/members"] {
                let res = world.send_as(p, "ruled", Method::GET, uri, None).await;
                if res.status != status {
                    wrong.push(format!(
                        "  GET {uri} as {p:?}: expected {status}, got {}",
                        res.status
                    ));
                }
            }
            continue;
        };
        let scoped = |a| scope.is_none_or(|s| scope_allows(s, a));
        let refuse = if role.is_none() { 401 } else { 403 };
        let admin = role == Some("admin");
        // The read rule's role branch, the Admin passing every rule.
        let reads_all = admin || matches!(role, Some("author" | "editor"));
        let editor = admin || role == Some("editor");
        let (reads_drafts, sees_secret, updates) = (editor, editor, editor);
        let unless = |pass: bool, otherwise: u16| if pass { 200 } else { otherwise };
        let mut readable = vec![public.clone()];
        if reads_all {
            readable.push(member.clone());
        }
        let checks = [
            // The list shows what's published that the filter lets them read.
            Check {
                method: Method::GET,
                uri: "/api/ruled".into(),
                body: None,
                collection: "ruled",
                status: unless(scoped(Act::Read), 403),
                shows: readable.clone(),
            },
            // A document the filter keeps from them is one that isn't there.
            Check {
                method: Method::GET,
                uri: format!("/api/ruled/{member}"),
                body: None,
                collection: "ruled",
                status: if !scoped(Act::Read) {
                    403
                } else {
                    unless(reads_all, 404)
                },
                shows: vec![member.clone()],
            },
            // Drafts only for the roles `readDrafts` names, and a key's scope for them.
            Check {
                method: Method::GET,
                uri: format!("/api/ruled/{draft}?draft=true"),
                body: None,
                collection: "ruled",
                status: if !scoped(Act::Read) {
                    403
                } else {
                    unless(reads_drafts && scoped(Act::ReadDrafts), refuse)
                },
                shows: vec![draft.clone()],
            },
            // Each document they may read in some copy, the draft only with its rights.
            Check {
                method: Method::GET,
                uri: format!("/api/ruled/access?ids={public},{member},{draft}"),
                body: None,
                collection: "ruled",
                // A 404 only when every answer is false (`access::many_report`): reading,
                // creating (role defaults, Author up), or publishing (Editor up; a key's
                // owner's rights).
                status: unless(
                    scoped(Act::Read)
                        || (scoped(Act::Create) && role.is_some_and(|r| r != "viewer"))
                        || (scoped(Act::Publish) && editor),
                    404,
                ),
                shows: match scoped(Act::Read) {
                    false => vec![],
                    true if reads_drafts && scoped(Act::ReadDrafts) => {
                        let mut all = readable.clone();
                        all.push(draft.clone());
                        all
                    }
                    true => readable.clone(),
                },
            },
            // The update rule names roles, so an Author can't change even what they read.
            Check {
                method: Method::PATCH,
                uri: format!("/api/ruled/{public}"),
                body: Some(r#"{"title": "changed"}"#),
                collection: "ruled",
                status: if !scoped(Act::Update) {
                    403
                } else {
                    unless(updates && scoped(Act::ReadDrafts), refuse)
                },
                shows: vec![public.clone()],
            },
            // Signed in reads; signed out, there's nothing to list.
            Check {
                method: Method::GET,
                uri: "/api/members".into(),
                body: None,
                collection: "members",
                status: if !scoped(Act::Read) {
                    403
                } else {
                    unless(role.is_some(), 401)
                },
                shows: vec![m1.clone()],
            },
            Check {
                method: Method::GET,
                uri: format!("/api/members/{m1}"),
                body: None,
                collection: "members",
                status: if !scoped(Act::Read) {
                    403
                } else {
                    unless(role.is_some(), 404)
                },
                shows: vec![m1.clone()],
            },
        ];
        for c in checks {
            let res = world
                .send_as(p, c.collection, c.method.clone(), &c.uri, c.body)
                .await;
            let line = |what: String| format!("  {} {} as {p:?}: {what}", c.method, c.uri);
            if res.status != c.status {
                wrong.push(line(format!(
                    "expected {}, got {} {}",
                    c.status, res.status, res.json
                )));
                continue;
            }
            if !res.status.is_success() {
                if holds_document_value(&res.json) || res.json.to_string().contains("the secret") {
                    wrong.push(line(format!("a refusal carries a document: {}", res.json)));
                }
                continue;
            }
            // The documents shown, by ID: a list's, an access report's keys, or the one.
            let docs: Vec<&Value> = match res.json["docs"].as_array() {
                Some(docs) => docs.iter().collect(),
                None if c.uri.contains("/access?") => vec![],
                None => vec![&res.json],
            };
            let mut shown: Vec<String> = match c.uri.contains("/access?") {
                true => res.json.as_object().unwrap().keys().cloned().collect(),
                false => docs
                    .iter()
                    .map(|d| d["id"].as_str().unwrap_or("").to_owned())
                    .collect(),
            };
            let mut want = c.shows.clone();
            shown.sort();
            want.sort();
            if shown != want {
                wrong.push(line(format!("should show {want:?}, showed {shown:?}")));
            }
            // Only `ruled` has the hidden field.
            for d in docs.into_iter().filter(|_| c.collection == "ruled") {
                if d.get("secret").is_some() != sees_secret {
                    let should = if sees_secret {
                        "should show"
                    } else {
                        "shouldn't show"
                    };
                    wrong.push(line(format!("{should} the hidden field: {d}")));
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// (token kind, minted on, method, uri, body, share header, expected status)
type TokenCase<'a> = (&'a str, &'a str, Method, String, Option<&'a str>, bool, u16);

/// A preview token or share link reaches only the one document (or global) it was minted
/// for, and only by the one route and parameters its kind allows: a `read` token or a
/// share link (with its header) the document's `GET` with `draft` and `depth`, a
/// `populate` token its live preview. Tokens are minted fresh for each use.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn tokens_reach_only_their_document(pool: PgPool) {
    use axum::http::Method as M;
    let world = world(pool).await;
    let made = world
        .site
        .make(9001, &[Need::Document, Need::PreviewUrl])
        .await;
    let c = made.collection.unwrap();
    let mine = made.document.unwrap();
    let other = world
        .site
        .id(M::POST, &format!("/api/{c}"), json!({"title": "other"}))
        .await;
    let g = world
        .site
        .make(9002, &[Need::Global, Need::PreviewUrl])
        .await;
    let g = g.global.unwrap();
    let g2 = world.site.make(9003, &[Need::Global]).await.global.unwrap();
    let minter = cookie(&world.session(world.ids["minter"]).await.1);
    // A fresh token of `kind` on `at`'s preview route: `read`, `populate` or `share`.
    let mint = async |at: &str, kind: &str| -> String {
        let (uri, body, pick): (String, _, fn(&Value) -> &Value) = match kind {
            "read" => (
                format!("{at}/preview"),
                json!({"previewToken": true}),
                |j| &j["previewToken"]["token"],
            ),
            "populate" => (
                format!("{at}/preview"),
                json!({}),
                |j| &j["livePreview"]["token"],
            ),
            _ => (format!("{at}/share"), json!({}), |j| &j["token"]),
        };
        let res = world.as_cookie(&minter, M::POST, &uri, Some(body)).await;
        assert!(
            res.status.is_success(),
            "{kind} on {at}: {} {}",
            res.status,
            res.json
        );
        pick(&res.json).as_str().unwrap().to_owned()
    };
    let doc = format!("/api/{c}/{mine}");
    let global = format!("/api/globals/{g}");
    let live = Some(r#"{"data": {"title": "live"}}"#);
    let cases: Vec<TokenCase> = vec![
        (
            "read",
            &doc,
            M::GET,
            format!("{doc}?draft=true"),
            None,
            false,
            200,
        ),
        (
            "read",
            &doc,
            M::GET,
            format!("{doc}?draft=true&depth=1"),
            None,
            false,
            200,
        ),
        ("read", &doc, M::GET, doc.clone(), None, false, 404),
        (
            "read",
            &doc,
            M::GET,
            format!("/api/{c}/{other}?draft=true"),
            None,
            false,
            404,
        ),
        ("read", &doc, M::GET, format!("/api/{c}"), None, false, 404),
        (
            "read",
            &doc,
            M::GET,
            format!("{doc}?draft=true&select=title"),
            None,
            false,
            404,
        ),
        (
            "read",
            &doc,
            M::GET,
            format!("{doc}/versions"),
            None,
            false,
            404,
        ),
        (
            "read",
            &doc,
            M::GET,
            format!("{doc}/access"),
            None,
            false,
            404,
        ),
        (
            "read",
            &doc,
            M::PATCH,
            doc.clone(),
            Some(r#"{"title": "x"}"#),
            false,
            404,
        ),
        ("read", &doc, M::DELETE, doc.clone(), None, false, 404),
        (
            "read",
            &doc,
            M::POST,
            format!("{doc}/live-preview"),
            live,
            false,
            404,
        ),
        (
            "read",
            &doc,
            M::GET,
            format!("{global}?draft=true"),
            None,
            false,
            404,
        ),
        (
            "share",
            &doc,
            M::GET,
            format!("{doc}?draft=true"),
            None,
            true,
            200,
        ),
        (
            "share",
            &doc,
            M::GET,
            format!("{doc}?draft=true"),
            None,
            false,
            404,
        ),
        (
            "share",
            &doc,
            M::GET,
            format!("/api/{c}/{other}?draft=true"),
            None,
            true,
            404,
        ),
        (
            "share",
            &doc,
            M::GET,
            format!("{doc}/versions"),
            None,
            true,
            404,
        ),
        (
            "share",
            &doc,
            M::POST,
            format!("{doc}/live-preview"),
            live,
            true,
            404,
        ),
        (
            "populate",
            &doc,
            M::POST,
            format!("{doc}/live-preview"),
            live,
            false,
            200,
        ),
        (
            "populate",
            &doc,
            M::POST,
            format!("/api/{c}/{other}/live-preview"),
            live,
            false,
            404,
        ),
        (
            "populate",
            &doc,
            M::POST,
            format!("{doc}/live-preview?depth=1"),
            live,
            false,
            404,
        ),
        (
            "populate",
            &doc,
            M::GET,
            format!("{doc}?draft=true"),
            None,
            false,
            404,
        ),
        (
            "populate",
            &doc,
            M::POST,
            format!("{global}/live-preview"),
            live,
            false,
            404,
        ),
        (
            "read",
            &global,
            M::GET,
            format!("{global}?draft=true"),
            None,
            false,
            200,
        ),
        (
            "read",
            &global,
            M::GET,
            format!("/api/globals/{g2}"),
            None,
            false,
            404,
        ),
        (
            "read",
            &global,
            M::GET,
            format!("{global}/versions"),
            None,
            false,
            404,
        ),
        (
            "read",
            &global,
            M::GET,
            format!("{doc}?draft=true"),
            None,
            false,
            404,
        ),
        (
            "share",
            &global,
            M::GET,
            format!("{global}?draft=true"),
            None,
            true,
            200,
        ),
        (
            "share",
            &global,
            M::GET,
            format!("/api/globals/{g2}"),
            None,
            true,
            404,
        ),
        (
            "populate",
            &global,
            M::POST,
            format!("{global}/live-preview"),
            live,
            false,
            200,
        ),
        (
            "populate",
            &global,
            M::POST,
            format!("{doc}/live-preview"),
            live,
            false,
            404,
        ),
    ];
    let mut wrong = Vec::new();
    for (kind, at, method, uri, body, header, want) in cases {
        let token = mint(at, kind).await;
        let mut req = request_from("198.51.100.7".parse().unwrap(), method.clone(), &uri, body);
        let value = HeaderValue::from_str(&format!("Bearer {token}")).unwrap();
        req.headers_mut().insert("authorization", value);
        if header {
            req.headers_mut()
                .insert("tachyon-share", HeaderValue::from_static("1"));
        }
        let res = answer(call(&world.site.app, req).await).await;
        let what = format!("  {kind} token on {at}: {method} {uri} (header {header})");
        if res.status != want {
            wrong.push(format!(
                "{what}: expected {want}, got {} {}",
                res.status, res.json
            ));
        } else if want == 404 && holds_document_value(&res.json) {
            wrong.push(format!(
                "{what}: a refusal carries a document: {}",
                res.json
            ));
        } else if want == 200 && at == doc && res.json["id"] != json!(mine) {
            wrong.push(format!("{what}: showed another document: {}", res.json));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// Every row of the table has what the matrix needs: its sample's needs are ones the world
/// makes, for a principal's own fixtures and another's, filling every placeholder; and every
/// row has its answer in `SUCCESS`, exactly once, which names no row that's gone.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_route_without_a_matrix_row_fails(pool: PgPool) {
    let world = world(pool).await;
    let table = route_table();
    const PLACEHOLDERS: [&str; 8] = [
        "{collection}",
        "{slug}",
        "{id}",
        "{vid}",
        "{share}",
        "{filename}",
        "{*path}",
        "{soon}",
    ];
    for row in &table {
        assert_ne!(row.who, Who::Host, "{} {} is served", row.method, row.path);
        for p in [P::Admin, P::AuthorOwn, P::AuthorOther] {
            let (_, uri, body) = world.prepare(row, p).await;
            let left = |text: &str| PLACEHOLDERS.iter().find(|ph| text.contains(*ph)).copied();
            let what = format!("{} {} for {p:?}", row.method, row.path);
            assert_eq!(left(&uri), None, "{what}: {uri}");
            assert_eq!(body.as_deref().and_then(left), None, "{what}: {body:?}");
        }
        let rows = SUCCESS
            .iter()
            .filter(|(m, path, _)| row.method == *m && row.path == *path)
            .count();
        assert_eq!(rows, 1, "{} {} in SUCCESS", row.method, row.path);
        // A row its rules decide has them written (`expected` panics where not), for
        // every principal, or it's expected to let everyone in (Fable review C1).
        if decided_by_rules(row) {
            for p in P::all() {
                expected(row, &p);
            }
        }
    }
    for (method, path, _) in SUCCESS
        .iter()
        .map(|(m, p, s)| (m, p, s))
        .chain(ANONYMOUS_MAY.iter().map(|(m, p, _)| (m, p, &0)))
    {
        assert!(
            table.iter().any(|r| r.method == *method && r.path == *path),
            "SUCCESS or ANONYMOUS_MAY names {method} {path}, which isn't a row"
        );
    }
}

/// `/api/auth/me` as the browser holding `cookie`: its status.
async fn me_by_cookie(world: &World, cookie: &str) -> u16 {
    world
        .as_cookie(cookie, Method::GET, "/api/auth/me", None)
        .await
        .status
        .as_u16()
}

/// `uri` with `token` as the bearer: its status.
async fn by_bearer(world: &World, token: &str, uri: &str) -> u16 {
    world
        .as_bearer(token, Method::GET, uri)
        .await
        .status
        .as_u16()
}

/// A logout ends the session it's sent with, as a cookie or a bearer token, and no other.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn logout_ends_the_session(pool: PgPool) {
    let world = world(pool).await;
    let editor = world.ids["editor"];
    let (_, bearer) = world.session(editor).await;
    let browser = cookie(&world.session(editor).await.1);
    let (_, other) = world.session(editor).await;

    let res = world
        .as_cookie(&browser, Method::POST, "/api/auth/logout", None)
        .await;
    assert_eq!(res.status, 204, "{}", res.json);
    let cleared = res.headers["set-cookie"].to_str().unwrap();
    assert!(cleared.contains("Max-Age=0"), "{cleared}");
    // A stale cookie reads as signed out.
    assert_eq!(me_by_cookie(&world, &browser).await, 401);

    let res = world
        .as_bearer(&bearer, Method::POST, "/api/auth/logout")
        .await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_eq!(by_bearer(&world, &bearer, "/api/auth/me").await, 401);
    assert_eq!(by_bearer(&world, &other, "/api/auth/me").await, 200);
}

/// A user's other sessions and keys, each working first.
struct Holdings {
    current: String,
    other: String,
    key: String,
}

async fn holdings(world: &World, user: uuid::Uuid) -> Holdings {
    let h = Holdings {
        current: cookie(&world.session(user).await.1),
        other: world.session(user).await.1,
        key: world.key(user, &[format!("{POSTS}:read")]).await.1,
    };
    assert_eq!(me_by_cookie(world, &h.current).await, 200);
    assert_eq!(by_bearer(world, &h.other, "/api/auth/me").await, 200);
    assert_eq!(by_bearer(world, &h.key, "/api/access").await, 200);
    h
}

/// Signing in as `email` with `password`: its status. One Argon2 check.
async fn login(world: &World, email: &str, password: &str) -> u16 {
    let body = json!({"email": email, "password": password}).to_string();
    let req = request_from(
        "198.51.100.1".parse().unwrap(),
        Method::POST,
        "/api/auth/login",
        Some(&body),
    );
    call(&world.site.app, req).await.status().as_u16()
}

/// A password change ends every other session and revokes every key, and keeps the session
/// it was made from; the old password no longer signs in.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_password_change_ends_other_sessions(pool: PgPool) {
    let world = world(pool).await;
    let h = holdings(&world, world.ids["editor"]).await;
    let body = json!({"current": PASSWORD, "new": NEW_PASSWORD});
    let res = world
        .as_cookie(&h.current, Method::POST, "/api/auth/password", Some(body))
        .await;
    assert_eq!(res.status, 204, "{}", res.json);
    assert_eq!(me_by_cookie(&world, &h.current).await, 200);
    assert_eq!(by_bearer(&world, &h.other, "/api/auth/me").await, 401);
    assert_eq!(by_bearer(&world, &h.key, "/api/access").await, 401);
    assert_eq!(login(&world, "editor@example.com", PASSWORD).await, 401);
    assert_eq!(login(&world, "editor@example.com", NEW_PASSWORD).await, 200);
}

/// `tachyon users set-password` (`users_cmd::set_password`), through the change it makes
/// (`auth::host_set_password`), minus its prompt: every session ends. Its keys still work,
/// as the command tells the host. The command itself, end to end, is
/// `crates/tachyon/tests/users.rs`'s `set_password_ends_every_session`.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_recovery_cli_ends_every_session(pool: PgPool) {
    use tachyon_db::auth;
    let world = world(pool.clone()).await;
    let id = world.ids["editor"];
    let h = holdings(&world, id).await;
    let hash = AuthState::new(AuthConfig::default())
        .unwrap()
        .checked_hash(NEW_PASSWORD, "editor@example.com")
        .await
        .unwrap();
    let reset = auth::host_set_password(&pool, id, &hash, json!({}))
        .await
        .unwrap();
    // `holdings` made a cookie and a bearer session, and one key.
    assert_eq!((reset.sessions, reset.keys), (2, 1), "{reset:?}");
    assert_eq!(me_by_cookie(&world, &h.current).await, 401);
    assert_eq!(by_bearer(&world, &h.other, "/api/auth/me").await, 401);
    assert_eq!(by_bearer(&world, &h.key, "/api/access").await, 200);
    assert_eq!(login(&world, "editor@example.com", NEW_PASSWORD).await, 200);
}

/// A role change reaches a live session and the user's keys on their next request: up to
/// Admin, the Users routes open; down to Viewer, they close again, keys included.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_role_change_applies_on_the_next_request(pool: PgPool) {
    let world = world(pool).await;
    let id = world.ids["editor"];
    let (_, session) = world.session(id).await;
    let set = async |role: &str| {
        let body = json!({ "role": role });
        world
            .site
            .ok(Method::PATCH, &format!("/api/users/{id}"), body)
            .await;
    };
    // An `admin` key, made through the keys route while they're an Admin.
    set("admin").await;
    let body = json!({"name": "site", "scopes": ["admin"]});
    let browser = cookie(&world.session(id).await.1);
    let made = world
        .as_cookie(&browser, Method::POST, "/api/auth/keys", Some(body))
        .await;
    assert_eq!(made.status, 201, "{}", made.json);
    let key = made.json["key"].as_str().unwrap().to_owned();
    set("editor").await;
    let users = "/api/users";
    let both = async |want: u16| {
        assert_eq!(by_bearer(&world, &session, users).await, want, "session");
        assert_eq!(by_bearer(&world, &key, users).await, want, "key");
    };
    both(403).await;
    set("admin").await;
    both(200).await;
    set("viewer").await;
    both(403).await;
    let res = world.as_bearer(&session, Method::GET, "/api/auth/me").await;
    assert_eq!(res.json["role"], "viewer", "{}", res.json);
}

/// Deleting a user stops their sessions, cookie or bearer, their keys and their share
/// links on the next request.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_deleted_users_session_and_keys_stop_at_once(pool: PgPool) {
    let world = world(pool).await;
    let id = world.ids["editor"];
    let h = holdings(&world, id).await;
    let doc = &world.doc;
    let res = world
        .as_cookie(
            &h.current,
            Method::POST,
            &format!("/api/posts/{doc}/share"),
            None,
        )
        .await;
    assert_eq!(res.status, 201, "{}", res.json);
    let link = res.json["token"].as_str().unwrap().to_owned();
    let read = format!("/api/posts/{doc}?draft=true");
    let shared = async || {
        let mut req = request_from("198.51.100.2".parse().unwrap(), Method::GET, &read, None);
        let headers = req.headers_mut();
        let bearer = HeaderValue::from_str(&format!("Bearer {link}")).unwrap();
        headers.insert("authorization", bearer);
        headers.insert("tachyon-share", HeaderValue::from_static("1"));
        answer(call(&world.site.app, req).await)
            .await
            .status
            .as_u16()
    };
    assert_eq!(shared().await, 200);

    let (status, json) = world
        .site
        .send(
            &Method::DELETE,
            &format!("/api/users/{id}"),
            None,
            Some(&world.site.admin),
        )
        .await;
    assert_eq!(status, 204, "{json}");
    assert_eq!(me_by_cookie(&world, &h.current).await, 401);
    assert_eq!(by_bearer(&world, &h.other, "/api/auth/me").await, 401);
    assert_eq!(by_bearer(&world, &h.key, "/api/access").await, 401);
    assert_eq!(shared().await, 401);
}

/// The session, key and share routes under `/api/auth` reach only the caller's own: an
/// Admin, by session or `admin` key, ending someone else's gets the 404 of one that isn't
/// there (`auth::revoke_session`, `revoke_api_key`, `revoke_share` all match on the
/// caller's user), and theirs keep working. An Admin ends another's sessions and keys by
/// changing their password instead (`users::update`).
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_admin_ends_only_their_own_sessions_keys_and_links(pool: PgPool) {
    let world = world(pool).await;
    let editor = world.ids["editor"];
    let (session, token) = world.session(editor).await;
    let (key, secret) = world.key(editor, &[format!("{POSTS}:read")]).await;
    let browser = cookie(&world.session(editor).await.1);
    let doc = &world.doc;
    let minted = world
        .as_cookie(
            &browser,
            Method::POST,
            &format!("/api/posts/{doc}/share"),
            None,
        )
        .await;
    assert_eq!(minted.status, 201, "{}", minted.json);
    let share = minted.json["id"].as_str().unwrap().to_owned();
    let theirs = |what: &str| match what {
        "session" => format!("/api/auth/sessions/{session}"),
        "key" => format!("/api/auth/keys/{key}"),
        _ => format!("/api/auth/shares/{share}"),
    };
    let admin = world.ids["admin"];
    let admin_key = world.key(admin, &["admin".to_owned()]).await.1;
    for what in ["session", "key", "share"] {
        let browser = cookie(&world.session(admin).await.1);
        let res = world
            .as_cookie(&browser, Method::DELETE, &theirs(what), None)
            .await;
        assert_eq!(res.status, 404, "Admin session, {what}: {}", res.json);
        let res = world
            .as_bearer(&admin_key, Method::DELETE, &theirs(what))
            .await;
        // Keys are managed from a session only.
        let want = if what == "key" { 403 } else { 404 };
        assert_eq!(res.status, want, "admin key, {what}: {}", res.json);
    }
    let res = world
        .as_bearer(&admin_key, Method::DELETE, "/api/auth/shares")
        .await;
    assert_eq!(res.json, json!({"revoked": 0}), "{}", res.status);
    assert_eq!(by_bearer(&world, &token, "/api/auth/me").await, 200);
    assert_eq!(by_bearer(&world, &secret, "/api/access").await, 200);
    let listed = world
        .as_cookie(&browser, Method::GET, "/api/auth/shares", None)
        .await;
    let ids: Vec<&str> = listed.json["docs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["id"].as_str())
        .collect();
    assert_eq!(ids, [share.as_str()], "{}", listed.json);
}

/// No key makes or rotates a key, whatever its scope, `admin` included; and a session
/// whose role can't manage users can't make an `admin` key.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_key_cant_create_a_wider_key(pool: PgPool) {
    let world = world(pool).await;
    let admin = world.ids["admin"];
    for scope in principals::KEY_SCOPES {
        let scope = principals::key_scopes(scope, POSTS);
        let (id, key) = world.key(admin, &scope).await;
        for scopes in [json!(["admin"]), json!(scope)] {
            let body = json!({"name": "wider", "scopes": scopes}).to_string();
            let mut req = request_from(
                "198.51.100.3".parse().unwrap(),
                Method::POST,
                "/api/auth/keys",
                Some(&body),
            );
            let bearer = HeaderValue::from_str(&format!("Bearer {key}")).unwrap();
            req.headers_mut().insert("authorization", bearer);
            let res = answer(call(&world.site.app, req).await).await;
            assert_eq!(res.status, 403, "{scope:?} makes {scopes}: {}", res.json);
        }
        let rotate = format!("/api/auth/keys/{id}/rotate");
        let res = world.as_bearer(&key, Method::POST, &rotate).await;
        assert_eq!(res.status, 403, "{scope:?} rotates itself: {}", res.json);
    }
    let body = json!({"name": "wider", "scopes": ["admin"]});
    for (name, want) in [
        ("viewer", 403),
        ("author", 403),
        ("editor", 403),
        ("admin", 201),
    ] {
        let browser = cookie(&world.session(world.ids[name]).await.1);
        let res = world
            .as_cookie(&browser, Method::POST, "/api/auth/keys", Some(body.clone()))
            .await;
        assert_eq!(res.status, want, "{name}: {}", res.json);
    }
}

/// Every write a cookie can make (from the table: an unsafe method on a route behind the
/// session layer whose `Who` isn't `Public`) is refused as cross-site with a foreign
/// `Origin`, a `null` one, or none; with our own it isn't.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn every_cookie_write_refuses_a_foreign_or_missing_origin(pool: PgPool) {
    let world = world(pool).await;
    let rows: Vec<_> = route_table()
        .into_iter()
        .filter(|r| !r.method.is_safe() && r.who != Who::Public && r.limit != LimitRule::None)
        .collect();
    assert!(rows.len() > 50, "{} writes", rows.len());
    let admin = world.ids["admin"];
    let mut wrong = Vec::new();
    for row in &rows {
        let uri = concrete(row.path);
        for origin in [
            Some("https://evil.example"),
            Some("null"),
            None,
            Some(common::ORIGIN),
        ] {
            // A session of its own, as a refusal that failed open could end one.
            let browser = cookie(&world.session(admin).await.1);
            let mut req = request_from(
                "198.51.100.4".parse().unwrap(),
                row.method.clone(),
                &uri,
                row.sample.body,
            );
            req.headers_mut().insert("cookie", browser.parse().unwrap());
            if let Some(origin) = origin {
                req.headers_mut()
                    .insert("origin", HeaderValue::from_str(origin).unwrap());
            }
            let res = answer(call(&world.site.app, req).await).await;
            let refused = res.status == 403 && res.json["code"] == "origin";
            if refused != (origin != Some(common::ORIGIN)) {
                wrong.push(format!(
                    "  {} {} with Origin {origin:?}: {} {}",
                    row.method, row.path, res.status, res.json
                ));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "cross-site answers:\n{}",
        wrong.join("\n")
    );
}

/// No route but the two live preview routes sends a CORS header, to the site's origin or
/// any other, on its own method or a preflight; those two name the site's origin alone,
/// never with credentials.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn only_the_preview_routes_send_cors_headers(pool: PgPool) {
    const SITE: &str = "https://site.example";
    const LIVE: [&str; 2] = [
        "/api/{collection}/{id}/live-preview",
        "/api/globals/{slug}/live-preview",
    ];
    let world = world(pool).await;
    let table = route_table();
    assert!(
        LIVE.iter().all(|l| table.iter().any(|r| r.path == *l)),
        "both live preview routes are in the table"
    );
    let mut wrong = Vec::new();
    for row in &table {
        let uri = concrete(row.path);
        for method in [row.method.clone(), Method::OPTIONS] {
            for origin in [SITE, "https://evil.example"] {
                let mut req = request_from(
                    "198.51.100.5".parse().unwrap(),
                    method.clone(),
                    &uri,
                    row.sample.body.filter(|_| method != Method::OPTIONS),
                );
                let headers = req.headers_mut();
                headers.insert("origin", HeaderValue::from_static(origin));
                if method == Method::OPTIONS {
                    headers.insert(
                        "access-control-request-method",
                        HeaderValue::from_static("POST"),
                    );
                }
                let res = answer(call(&world.site.app, req).await).await;
                let cors: Vec<String> = res
                    .headers
                    .keys()
                    .map(|k| k.as_str().to_owned())
                    .filter(|k| k.starts_with("access-control-"))
                    .collect();
                let allowed = LIVE.contains(&row.path) && origin == SITE;
                let names_site = res
                    .headers
                    .get("access-control-allow-origin")
                    .is_some_and(|v| v == SITE);
                let ok = match allowed {
                    true => names_site && !cors.iter().any(|k| k.ends_with("allow-credentials")),
                    false => cors.is_empty(),
                };
                if !ok {
                    wrong.push(format!(
                        "  {method} {} (row {}) from {origin}: {} {cors:?}",
                        row.path, row.method, res.status
                    ));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "CORS answers:\n{}", wrong.join("\n"));
}
