//! The authorization matrix (every route as every principal), session and key lifecycle,
//! and cross-site rules. Driven by the route table: who may call a route is its `Who`,
//! never a list kept here.
//!
//! The twelve heavy tests (the six table tests and the six ruled passes) connect their own
//! pool (`common::heavy`, after `src/jobs.rs`), off the semaphore sqlx's test pools borrow
//! from, with a 120-second acquire timeout: four long tests on the shared pools left every
//! test starting behind them 30 seconds to connect, then `PoolTimedOut`, whatever the
//! load. None is retried: a failure is always an answer. Run locally beside other builds,
//! cap the threads anyway: `cargo test -p tachyon-api --test authz_matrix -- --test-threads=4`.

mod common;
#[path = "common/needs.rs"]
mod needs;
#[path = "common/principals.rs"]
mod principals;
#[path = "common/ruled.rs"]
mod ruled;

use std::collections::HashMap;
use std::time::Instant;

use axum::http::{HeaderValue, Method};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tachyon_api::{AuthConfig, AuthState, LimitRule, Need, RouteInfo, Who, route_table};

use needs::{Made, PASSWORD, call, concrete, request_from};
use principals::{
    ANONYMOUS_MAY, Area, P, POSTS, SUCCESS, World, anonymous_may, answer, area, cookie,
    decided_by_rules, expected, holds_document_value, lists_user, reads_document, world,
};

/// What a password change or the recovery sets.
const NEW_PASSWORD: &str = "another horse battery";

/// Every row of `area` (the `part`th of every `of` rows, so an area can run as parallel
/// tests), sent as every principal with its needs made for that principal, answers what
/// `expected` reads off the row's `Who` and its collection's rules. Each (route,
/// principal) that doesn't is one line of the failure. Where a 200 could still leak, its
/// body is checked too, and no answer may carry a document value the caller can't read.
/// Then each row's input variants (`variants`), and the invariants across principals
/// (`invariants`).
async fn matrix(pool: PgPool, of: Area, (part, parts): (usize, usize)) {
    let started = Instant::now();
    let mut world = world(pool.clone()).await;
    let rows: Vec<_> = route_table()
        .into_iter()
        .filter(|r| area(r) == of)
        .enumerate()
        .filter(|(i, _)| i % parts == part)
        .map(|(_, r)| r)
        .collect();
    let principals = P::all();
    let extra = extra(&world).await;
    let mut answers = HashMap::new();
    let mut sent = 0;
    let mut wrong = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        for p in &principals {
            let want = expected(row, p);
            let (made, uri, body) = world.prepare(row, *p).await;
            let res = world
                .send_made(*p, &made, row.method.clone(), &uri, body.as_deref())
                .await;
            sent += 1;
            answers.insert((i, *p), res.status.as_u16());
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
            } else if res.status.is_success()
                && !reads_document(row, p)
                && holds_document_value(&res.json)
            {
                wrong.push(line(format!(
                    "a success carries a document it can't read: {}",
                    res.json
                )));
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
            sent += variants(
                &world,
                &extra,
                row,
                *p,
                &made,
                res.status.is_success(),
                &mut wrong,
            )
            .await;
        }
    }
    invariants(&rows, &answers, &mut wrong);
    eprintln!(
        "matrix ({of:?} {}/{parts}): {} routes x {} principals, {sent} requests in {:?}",
        part + 1,
        rows.len(),
        principals.len(),
        started.elapsed()
    );
    assert!(
        wrong.is_empty(),
        "{} of {sent} answers aren't what the table says:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    pool.close().await;
}

/// What the variants swap in: another collection's document (with a version, a share link
/// and a trashed one), another global's version and link, and a collection without drafts.
struct Extra {
    sibling: Made,
    global: Made,
    plain: &'static str,
}

async fn extra(world: &World) -> Extra {
    let sibling = [
        Need::Document,
        Need::Version,
        Need::Published,
        Need::Trashed,
        Need::Share,
    ];
    let plain = "plain";
    let schema = json!({"slug": plain, "fields": [{"name": "title", "type": "text"}]});
    world
        .site
        .ok(Method::POST, "/api/admin/collections", schema)
        .await;
    Extra {
        sibling: world.site.make(90_001, &sibling).await,
        global: world
            .site
            .make(90_002, &[Need::Global, Need::Version, Need::Share])
            .await,
        plain,
    }
}

/// Paths a generic row would share with `users`'s own routes if its collection were
/// `users`: those go to the users routes, not to the row.
const USERS_ROUTES: [(&str, &str); 7] = [
    ("GET", "/api/{collection}"),
    ("GET", "/api/{collection}/export"),
    ("POST", "/api/{collection}"),
    ("GET", "/api/{collection}/access"),
    ("GET", "/api/{collection}/{id}"),
    ("PATCH", "/api/{collection}/{id}"),
    ("DELETE", "/api/{collection}/{id}"),
];

/// A variant: what it changes, its inputs, its query and body (the sample's where `None`),
/// and what it should get.
type Variant = (&'static str, Made, Option<String>, Option<String>, Want);

/// What a variant should get.
enum Want {
    /// No 2xx, for anyone: the input names something the row doesn't reach.
    Never,
    /// A 2xx exactly when this says so.
    Allowed(bool),
}

/// A row's second samples, where the decision depends on the input: kept
/// here beside the matrix rather than in the route table, whose one sample per row is what
/// the inventory sends and `routes.md` documents. Where `p` got a 2xx from the row's own
/// sample, the same request with another collection's document ID (with its version and
/// link) under this collection's path, another document's version or link, or `users` as
/// the collection must get none. For every `p`: `diff` between what's published and the
/// draft, a batch publish naming another collection, an own-account `role` change, and a
/// create, change and delete on a collection without drafts (M4), each with its own
/// expectation. Returns how many requests it sent.
async fn variants(
    world: &World,
    extra: &Extra,
    row: &RouteInfo,
    p: P,
    made: &Made,
    main_ok: bool,
    wrong: &mut Vec<String>,
) -> usize {
    use principals::{Act, may_act, promotes};
    let global = row.path.starts_with("/api/globals/");
    let content = matches!(area(row), Area::Content | Area::Global);
    let text = format!(
        "{}?{}{}",
        row.path,
        row.sample.query.unwrap_or_default(),
        row.sample.body.unwrap_or_default()
    );
    let sib = match global {
        true => &extra.global,
        false => &extra.sibling,
    };
    let copy = |m: &Made| Made {
        collection: m.collection.clone(),
        global: m.global.clone(),
        document: m.document.clone(),
        version: m.version.clone(),
        trashed: m.trashed.clone(),
        filename: m.filename.clone(),
        share: m.share.clone(),
        job: m.job.clone(),
        session: m.session.clone(),
        key: m.key.clone(),
        user: m.user.clone(),
        role: m.role.clone(),
        transfer: m.transfer.clone(),
    };
    let mut tries: Vec<Variant> = Vec::new();
    if main_ok && content && text.contains("{id}") && row.path.contains("{id}")
        || main_ok && row.path == "/api/publish-batch"
    {
        let mut m = copy(made);
        match made.trashed {
            Some(_) => m.trashed = sib.trashed.clone(),
            None => m.document = sib.document.clone(),
        }
        m.version = sib.version.clone();
        m.share = sib.share.clone();
        tries.push(("another collection's document", m, None, None, Want::Never));
    }
    if main_ok && content && text.contains("{vid}") {
        let mut m = copy(made);
        m.version = sib.version.clone();
        tries.push(("another document's version", m, None, None, Want::Never));
    }
    if main_ok && content && row.path.contains("{share}") {
        let mut m = copy(made);
        m.share = sib.share.clone();
        tries.push(("another document's share link", m, None, None, Want::Never));
    }
    let users_route = USERS_ROUTES.contains(&(row.method.as_str(), row.path));
    if main_ok && content && !users_route {
        let mut m = copy(made);
        match global {
            true if row.path.contains("{slug}") => m.global = Some("users".into()),
            false if row.path.contains("{collection}") => m.collection = Some("users".into()),
            _ => {}
        }
        if m.collection != made.collection || m.global != made.global {
            tries.push(("`users` as the collection", m, None, None, Want::Never));
        }
    }
    if row.path.ends_with("/diff") {
        // What's published against the draft: `read` and `readDrafts`, no history
        // (README line 483: `read:drafts` covers "the diff between it and what's
        // published").
        let at = match (&made.global, &made.document) {
            (Some(g), _) => format!("/api/globals/{g}/publish"),
            (None, Some(d)) => format!("/api/{}/{d}/publish", made.collection.as_ref().unwrap()),
            _ => unreachable!(),
        };
        world.site.ok(Method::POST, &at, Value::Null).await;
        let allowed =
            may_act(&p, Act::Read, global, true) && may_act(&p, Act::ReadDrafts, global, true);
        let query = Some("from=published&to=draft".to_owned());
        tries.push((
            "published to draft",
            copy(made),
            query,
            None,
            Want::Allowed(allowed),
        ));
    }
    if row.path == "/api/publish-batch" {
        // Each entry is judged in its own collection: a key scoped to this one can't
        // publish in another.
        let c = extra.sibling.collection.as_ref().unwrap();
        let d = extra.sibling.document.as_ref().unwrap();
        let body = json!({"documents": [{"collection": c, "id": d}]}).to_string();
        let allowed = may_act(&p, Act::Publish, false, false);
        tries.push((
            "a batch naming another collection",
            copy(made),
            None,
            Some(body),
            Want::Allowed(allowed),
        ));
    }
    if row.method == Method::PATCH && row.path == "/api/users/{id}" {
        let body = json!({"role": "admin"}).to_string();
        tries.push((
            "`role: admin`",
            copy(made),
            None,
            Some(body),
            Want::Allowed(promotes(&p)),
        ));
        // An email or a password. Whoever changes someone else's
        // account manages users, and needs no password of theirs; the account's own holder
        // confirms a new email with `currentPassword`, and changes their password only by
        // `POST /api/auth/password`, with it or without.
        let user: uuid::Uuid = made.user.as_deref().unwrap().parse().unwrap();
        let email: String = sqlx::query_scalar("SELECT email FROM accounts WHERE user_id = $1")
            .bind(user)
            .fetch_one(world.pool())
            .await
            .unwrap();
        let manages = main_ok && !p.own_account();
        for (what, body, allowed) in [
            // Their own email again, so the account the next rows sign in to is unchanged.
            (
                "`email` with `currentPassword`",
                json!({"email": email, "currentPassword": PASSWORD}),
                main_ok,
            ),
            (
                "`email` without `currentPassword`",
                json!({"email": format!("moved-{user}@example.com")}),
                manages,
            ),
            ("`password`", json!({"password": NEW_PASSWORD}), manages),
            (
                "`password` with `currentPassword`",
                json!({"password": NEW_PASSWORD, "currentPassword": PASSWORD}),
                manages,
            ),
        ] {
            let body = Some(body.to_string());
            tries.push((what, copy(made), None, body, Want::Allowed(allowed)));
        }
    }
    let mut sent = 0;
    for (what, m, query, body, want) in tries {
        let mut uri = m.fill(row.path, row.path);
        let query = query.or(row.sample.query.map(|q| m.fill(row.path, q)));
        if let Some(q) = query {
            uri = format!("{uri}?{q}");
        }
        let body = body.or(row.sample.body.map(|b| m.fill(row.path, b)));
        // A token is still minted for the row's own document: the variant's is another's.
        let res = world
            .send_made(p, made, row.method.clone(), &uri, body.as_deref())
            .await;
        sent += 1;
        check_variant(row, p, what, &uri, &res, want, wrong);
    }
    // A collection without drafts: a write is live at once, and takes exactly its right.
    let act = match (row.method.as_str(), row.path) {
        ("POST", "/api/{collection}") => Some(Act::Create),
        ("PATCH", "/api/{collection}/{id}") => Some(Act::Update),
        ("DELETE", "/api/{collection}/{id}") => Some(Act::Delete),
        _ => None,
    };
    if let Some(act) = act {
        let at = format!("/api/{}", extra.plain);
        let uri = match act {
            Act::Create => at,
            _ => {
                let writer = cookie(&world.session(world.ids[p_writer(p)]).await.1);
                let body = json!({"title": needs::DOC_VALUES[0]});
                let id = world.site.id_as(&writer, Method::POST, &at, body).await;
                format!("{at}/{id}")
            }
        };
        let res = world
            .send_as(p, extra.plain, row.method.clone(), &uri, row.sample.body)
            .await;
        sent += 1;
        let allowed = may_act(&p, act, false, true);
        check_variant(
            row,
            p,
            "drafts off",
            &uri,
            &res,
            Want::Allowed(allowed),
            wrong,
        );
    }
    if row.method == Method::DELETE && row.path == "/api/{collection}/{id}" {
        sent += plain_trash(world, extra, row, p, wrong).await;
    }
    sent
}

/// The trash of a collection without drafts, where no
/// own-only `readDrafts` narrows it: a document its writer trashed is found, restored and
/// purged, one at a time or by emptying the trash, exactly by `delete` (an own-only one on
/// what `p` wrote, so never `AuthorOther`). Returns how many requests it sent.
async fn plain_trash(
    world: &World,
    extra: &Extra,
    row: &RouteInfo,
    p: P,
    wrong: &mut Vec<String>,
) -> usize {
    use principals::{Act, may_act};
    let at = format!("/api/{}", extra.plain);
    let writer = cookie(&world.session(world.ids[p_writer(p)]).await.1);
    let trashed = async || {
        let body = json!({"title": needs::DOC_VALUES[0]});
        let id = world.site.id_as(&writer, Method::POST, &at, body).await;
        let doc = format!("{at}/{id}");
        let (status, json) = world
            .site
            .send(&Method::DELETE, &doc, None, Some(&writer))
            .await;
        assert_eq!(status, 204, "trash {doc}: {json}");
        id
    };
    let allowed = may_act(&p, Act::Delete, false, true);
    let mut sent = 0;
    let id = trashed().await;
    let list = format!("{at}/trash?limit=100");
    let res = world
        .send_as(p, extra.plain, Method::GET, &list, None)
        .await;
    sent += 1;
    if res.status.is_success() && res.json.to_string().contains(&id) != allowed {
        wrong.push(format!(
            "  {} {} as {p:?} ({list}, drafts off, the trash): should {}list it, got {}",
            row.method,
            row.path,
            if allowed { "" } else { "not " },
            res.json
        ));
    }
    let one = format!("{at}/trash/{id}");
    for (method, uri) in [
        (Method::POST, format!("{one}/restore")),
        (Method::DELETE, one.clone()),
    ] {
        let res = world
            .send_as(p, extra.plain, method.clone(), &uri, None)
            .await;
        sent += 1;
        let what = format!("drafts off, {method} in the trash");
        check_variant(row, p, &what, &uri, &res, Want::Allowed(allowed), wrong);
        if method == Method::POST && res.status.is_success() {
            let doc = format!("{at}/{id}");
            world
                .site
                .send(&Method::DELETE, &doc, None, Some(&writer))
                .await;
        }
    }
    // Emptying the trash purges it exactly when a purge of it would.
    let other = trashed().await;
    let uri = format!("{at}/trash");
    let res = world
        .send_as(p, extra.plain, Method::DELETE, &uri, None)
        .await;
    sent += 1;
    let left = world
        .site
        .ok(Method::GET, &format!("{uri}?limit=100"), Value::Null)
        .await;
    let gone = !left.to_string().contains(&other);
    if gone != allowed || (!res.status.is_success() && holds_document_value(&res.json)) {
        wrong.push(format!(
            "  {} {} as {p:?} ({uri}, drafts off, emptying the trash): {} {}, and it {} purged",
            row.method,
            row.path,
            res.status,
            res.json,
            if gone { "was" } else { "wasn't" }
        ));
    }
    for id in [id, other] {
        let purge = format!("{at}/trash/{id}");
        let admin = Some(world.site.admin.as_str());
        world.site.send(&Method::DELETE, &purge, None, admin).await;
    }
    sent
}

/// Who writes `p`'s documents (`P::doc_writer`, for the variants' own fixtures).
fn p_writer(p: P) -> &'static str {
    match p {
        P::AuthorOwn | P::UserKey("author", _) => "author",
        P::AuthorOther => "author2",
        _ => "admin",
    }
}

fn check_variant(
    row: &RouteInfo,
    p: P,
    what: &str,
    uri: &str,
    res: &principals::Answer,
    want: Want,
    wrong: &mut Vec<String>,
) {
    let line = |w: String| {
        format!(
            "  {} {} as {p:?} ({uri}, {what}): {w}",
            row.method, row.path
        )
    };
    let ok = res.status.is_success();
    match want {
        Want::Never if ok => wrong.push(line(format!(
            "should be refused, got {} {}",
            res.status, res.json
        ))),
        Want::Allowed(allowed) if ok != allowed => wrong.push(line(format!(
            "should {}be let in, got {} {}",
            if allowed { "" } else { "not " },
            res.status,
            res.json
        ))),
        _ if !ok && holds_document_value(&res.json) => {
            wrong.push(line(format!("a refusal carries a document: {}", res.json)))
        }
        _ => {}
    }
}

/// Invariants across the matrix's own answers, which need no expectation table and none of
/// the product's comments, on each row:
///
/// - A key never gets a 2xx its owner's session doesn't: a scope only narrows (README line
///   483). An Admin's keys against an Admin's bearer session, a Viewer's and an Editor's
///   against theirs, an Author's (on their own documents) against `AuthorOwn`.
/// - No role gets a 2xx the next role up doesn't, on the same fixtures: signed out, then
///   Viewer, Author, Editor and Admin, each a bearer session acting on the Admin's documents
///   and another user's account (README lines 163-172 and 473-477: each role does what the
///   one below does and more).
/// - A stale cookie (expired, or of a deleted user) answers exactly as no cookie at all.
fn invariants(rows: &[RouteInfo], answers: &HashMap<(usize, P), u16>, wrong: &mut Vec<String>) {
    let ok = |i: usize, p: P| (200..300).contains(&answers[&(i, p)]);
    let ladder = [
        P::Anonymous,
        P::Bearer("viewer"),
        P::Bearer("author"),
        P::Bearer("editor"),
        P::Bearer("admin"),
    ];
    for (i, row) in rows.iter().enumerate() {
        let line = |w: String| format!("  {} {}: {w}", row.method, row.path);
        for p in P::all() {
            let owner = match p {
                P::Key(_) => P::Bearer("admin"),
                P::UserKey("viewer", _) => P::Bearer("viewer"),
                P::UserKey("author", _) => P::AuthorOwn,
                P::EditorAdminKey => P::Bearer("editor"),
                _ => continue,
            };
            if ok(i, p) && !ok(i, owner) {
                wrong.push(line(format!(
                    "{p:?} got {}, its owner's session {owner:?} {}",
                    answers[&(i, p)],
                    answers[&(i, owner)]
                )));
            }
        }
        for step in ladder.windows(2) {
            if ok(i, step[0]) && !ok(i, step[1]) {
                wrong.push(line(format!(
                    "{:?} got {}, the role above, {:?}, {}",
                    step[0],
                    answers[&(i, step[0])],
                    step[1],
                    answers[&(i, step[1])]
                )));
            }
        }
        for stale in [P::ExpiredSession, P::DeletedUser] {
            if answers[&(i, stale)] != answers[&(i, P::Anonymous)] {
                wrong.push(line(format!(
                    "{stale:?} got {}, signed out {}",
                    answers[&(i, stale)],
                    answers[&(i, P::Anonymous)]
                )));
            }
        }
    }
}

/// The routes under `/api/auth`, `/api/setup`, `/api/users` and `/api/access`.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn auth_routes_answer_each_principal_as_the_table_says(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    matrix(common::heavy(opts, connect).await, Area::Auth, (0, 1)).await;
}

/// A collection's document routes, the batch publish and the upload instructions, on
/// fixtures with no access rules: the role defaults and a key's scope decide.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn content_routes_answer_each_principal_as_the_table_says(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    matrix(common::heavy(opts, connect).await, Area::Content, (0, 2)).await;
}

/// The other half of the Content rows, in parallel with the first.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn more_content_routes_answer_each_principal_as_the_table_says(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    matrix(common::heavy(opts, connect).await, Area::Content, (1, 2)).await;
}

/// A global's routes, on globals with no access rules.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn global_routes_answer_each_principal_as_the_table_says(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    matrix(common::heavy(opts, connect).await, Area::Global, (0, 2)).await;
}

/// The other half of the Global rows.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn more_global_routes_answer_each_principal_as_the_table_says(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    matrix(common::heavy(opts, connect).await, Area::Global, (1, 2)).await;
}

/// Schemas, jobs, upload limits, roles, the admin app's files and the probes.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn admin_routes_answer_each_principal_as_the_table_says(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    matrix(common::heavy(opts, connect).await, Area::Admin, (0, 1)).await;
}

/// The ruled world (`ruled`'s comment) as each of `principals`, one after another on the
/// same fixtures: what one does (empty the trash, publish with a `publish` key) the next
/// reads afresh, as each reads its own `GET`s first.
async fn ruled_pass(pool: PgPool, principals: &[P]) {
    let started = Instant::now();
    let world = world(pool.clone()).await;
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
    pool.close().await;
}

/// Signed out, and a stale cookie: the public reads only.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn ruled_rows_reach_nothing_hidden_signed_out(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    ruled_pass(
        common::heavy(opts, connect).await,
        &[P::Anonymous, P::ExpiredSession],
    )
    .await;
}

/// A Viewer, and an Author with their own documents and another Author's.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn ruled_rows_reach_nothing_hidden_as_viewer_and_author(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    ruled_pass(
        common::heavy(opts, connect).await,
        &[P::Viewer, P::AuthorOwn],
    )
    .await;
}

/// An Editor, whom the filter and the Admin-only rules still hold, and the Admin.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn ruled_rows_reach_nothing_hidden_as_editor_and_admin(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    ruled_pass(common::heavy(opts, connect).await, &[P::Editor, P::Admin]).await;
}

/// An Admin's `*:read` key, and an Editor's `admin` key (its owner's rules still apply).
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn ruled_rows_reach_nothing_hidden_by_read_and_editor_keys(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    ruled_pass(
        common::heavy(opts, connect).await,
        &[P::Key("*:read"), P::EditorAdminKey],
    )
    .await;
}

/// A Viewer's and an Author's `*:write` keys: the scope never widens the owner.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn ruled_rows_reach_nothing_hidden_by_non_admin_write_keys(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    ruled_pass(
        common::heavy(opts, connect).await,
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
async fn ruled_rows_reach_nothing_hidden_by_share_and_publish_keys(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    ruled_pass(
        common::heavy(opts, connect).await,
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
            // Refused before any rule: a token is for one other document, a revoked or
            // dead credential is none.
            let status = if matches!(p, P::RevokedKey | P::Dead(_)) {
                401
            } else {
                404
            };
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

/// (token kind, method, uri, body, share header, values it mustn't show)
type LinkedCase<'a> = (
    &'a str,
    Method,
    String,
    Option<&'a str>,
    bool,
    &'a [&'a str],
);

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
    // A document that links to a draft never published and to a document only an Admin
    // reads: a share link shows what it links to as published, so
    // never that draft (README, "Share links"), and no token shows what its minter, an
    // Editor, can't read.
    let tdraft = json!({"slug": "tdraft", "versions": {"drafts": true},
                        "fields": [{"name": "title", "type": "text"}]});
    let tvault = json!({"slug": "tvault", "fields": [{"name": "title", "type": "text"}],
                        "access": {"read": {"role": ["admin"]}}});
    let tlinks = json!({"slug": "tlinks", "versions": {"drafts": true},
        "admin": {"preview": {"url": "/p/{id}", "shareUrl": "/p/{id}"},
                  "livePreview": {"url": "/p/{id}"}},
        "fields": [{"name": "title", "type": "text"},
                   {"name": "draft", "type": "relationship", "relationTo": "tdraft"},
                   {"name": "vault", "type": "relationship", "relationTo": "tvault"}]});
    for schema in [tdraft, tvault, tlinks] {
        world
            .site
            .ok(M::POST, "/api/admin/collections", schema)
            .await;
    }
    let (draft_value, vault_value) = ("zqlinkeddraft", "zqlinkedvault");
    let linked_draft = world
        .site
        .id(M::POST, "/api/tdraft", json!({ "title": draft_value }))
        .await;
    let vault = world
        .site
        .id(M::POST, "/api/tvault", json!({ "title": vault_value }))
        .await;
    let links = json!({"title": "links", "draft": linked_draft, "vault": vault});
    let linker = world.site.id(M::POST, "/api/tlinks", links.clone()).await;
    let at = format!("/api/tlinks/{linker}");
    let live_links = json!({ "data": links }).to_string();
    let linked: [LinkedCase; 4] = [
        (
            "share",
            M::GET,
            format!("{at}?draft=true&depth=1"),
            None,
            true,
            &[draft_value, vault_value],
        ),
        (
            "read",
            M::GET,
            format!("{at}?draft=true&depth=1"),
            None,
            false,
            &[vault_value],
        ),
        (
            "read",
            M::GET,
            format!("{at}?draft=true&depth=2"),
            None,
            false,
            &[vault_value],
        ),
        (
            "populate",
            M::POST,
            format!("{at}/live-preview"),
            Some(&live_links),
            false,
            &[vault_value],
        ),
    ];
    for (kind, method, uri, body, header, hidden) in linked {
        let token = mint(&at, kind).await;
        let mut req = request_from("198.51.100.8".parse().unwrap(), method.clone(), &uri, body);
        let value = HeaderValue::from_str(&format!("Bearer {token}")).unwrap();
        req.headers_mut().insert("authorization", value);
        if header {
            req.headers_mut()
                .insert("tachyon-share", HeaderValue::from_static("1"));
        }
        let res = answer(call(&world.site.app, req).await).await;
        let what = format!("  {kind} token on {at}: {method} {uri} (header {header})");
        let text = res.json.to_string();
        if res.status != 200 {
            wrong.push(format!("{what}: expected 200, got {} {text}", res.status));
        }
        for value in hidden.iter().filter(|v| text.contains(*v)) {
            wrong.push(format!(
                "{what}: holds {value}, which it mustn't show: {text}"
            ));
        }
    }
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
        // every principal, or it's expected to let everyone in.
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
/// (`auth::host_set_password`), minus its prompt: every session and key ends. The command
/// itself, end to end, is `crates/tachyon/tests/users.rs`'s `set_password_ends_every_session`
/// and `set_password_revokes_the_keys`; `--keep-keys` is `set_password_keep_keys_leaves_them_working`.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn the_recovery_cli_ends_every_session_and_key(pool: PgPool) {
    use tachyon_db::auth;
    let world = world(pool.clone()).await;
    let id = world.ids["editor"];
    let h = holdings(&world, id).await;
    let hash = AuthState::new(AuthConfig::default())
        .unwrap()
        .checked_hash(NEW_PASSWORD, "editor@example.com")
        .await
        .unwrap();
    let reset = auth::host_set_password(&pool, id, &hash, false, Default::default())
        .await
        .unwrap();
    // `holdings` made a cookie and a bearer session, and one key.
    assert_eq!((reset.sessions, reset.keys), (2, 1), "{reset:?}");
    assert_eq!(me_by_cookie(&world, &h.current).await, 401);
    assert_eq!(by_bearer(&world, &h.other, "/api/auth/me").await, 401);
    assert_eq!(by_bearer(&world, &h.key, "/api/access").await, 401);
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
            // Our host on another port or scheme is another origin.
            Some("http://localhost:3001"),
            Some("https://localhost:3000"),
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

/// Login takes JSON only, so a cross-site form can't sign a browser in to the attacker's
/// account: the right email and password as a form or plain text are refused, and no cookie
/// is set.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn login_refuses_a_body_that_isnt_json(pool: PgPool) {
    let world = world(pool).await;
    let json = json!({"email": "editor@example.com", "password": PASSWORD}).to_string();
    let form = format!(
        "email=editor%40example.com&password={}",
        PASSWORD.replace(' ', "+")
    );
    for (kind, body) in [
        ("application/x-www-form-urlencoded", form.as_str()),
        ("text/plain", json.as_str()),
        ("multipart/form-data; boundary=x", json.as_str()),
    ] {
        let mut req = request_from(
            "198.51.100.6".parse().unwrap(),
            Method::POST,
            "/api/auth/login",
            Some(body),
        );
        req.headers_mut()
            .insert("content-type", HeaderValue::from_static(kind));
        let res = answer(call(&world.site.app, req).await).await;
        assert!(
            res.status.is_client_error() && res.status != 429,
            "{kind}: {} {}",
            res.status,
            res.json
        );
        assert!(
            !res.headers.contains_key("set-cookie"),
            "{kind} set a cookie"
        );
    }
    // The same account signs in with JSON, so the refusals were the body's kind.
    assert_eq!(login(&world, "editor@example.com", PASSWORD).await, 200);
}
