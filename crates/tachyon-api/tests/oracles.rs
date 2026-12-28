//! Oracles (G4 item 3): a caller who can't read a field must not learn its value another
//! way, by filtering on it, sorting by it, counting, paging, a cursor or the shape of an
//! error.
//!
//! The documented behaviour (`access-rules.md`, "Field rules") is refusal: `where`, `sort`,
//! `select`, `populate` and `joins` naming a field the caller can't read are the `400` a
//! field that doesn't exist gets. So every probe here asserts two things for each caller
//! the field is hidden from:
//!
//! - the answer is the same whatever value the probe guesses, byte for byte once the
//!   request ID is gone, and it's a `400` on the main list;
//! - it is the answer for a field that isn't there, once each names its own field.
//!
//! And one control per probe: the Admin, who reads every field, gets different answers for
//! the two guesses, so the probe would tell them apart if the field leaked. Callers the
//! rule lets read the field (an Editor, or anyone signed in for `spot`) get a `200`.
//!
//! Fields are hidden by four rule forms (a role list, `false`, `signedIn`, `or`), at the
//! top level, in groups, arrays, blocks, named tabs, two groups down, behind a hidden group
//! or array, in a linked collection, a users profile, a hidden link and a virtual field.
//! Each `where` probe runs on the list, the draft list, the trash and a join's `where`.
//!
//! Then the flip: every hidden value is swapped between documents (links, lists and
//! profiles too), and every answer a blind caller can get must stay the same, counts,
//! pages, cursors, joins, references and access reports included. The one thing that
//! moves is `updatedAt`, pinned in `a_hidden_only_change_moves_only_updated_at` as a
//! known oracle (the 24.1 report says why it's accepted).
//!
//! Unique clashes are the documented leak (`security-model.md`) and aren't re-tested.

mod common;

use axum::Router;
use common::{Res, admin_app, app_as, send};
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_core::query::{Cursor, Scalar};

/// Hidden from everyone but Editors and Admins, as a role list.
const ED: &str = r#"{"read": {"role": ["editor", "admin"]}}"#;
/// Hidden from everyone but Admins.
const NOBODY: &str = r#"{"read": false}"#;
/// Hidden only from signed-out callers.
const SIGNED: &str = r#"{"read": {"signedIn": true}}"#;
/// Hidden from everyone but Editors and Admins, through `or`.
const EITHER: &str = r#"{"read": {"or": [{"role": "editor"}, {"role": "admin"}]}}"#;

fn rule(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

/// The callers, by name. `anon` is signed out.
const CALLERS: [&str; 5] = ["admin", "editor", "author", "viewer", "anon"];

/// Who a rule hides a field from.
fn blind(rule: &str) -> &'static [&'static str] {
    match rule {
        ED | EITHER => &["author", "viewer", "anon"],
        NOBODY => &["editor", "author", "viewer", "anon"],
        SIGNED => &["anon"],
        _ => unreachable!("an unknown rule"),
    }
}

struct World {
    apps: Vec<(&'static str, Router)>,
    ann: String,
    bob: String,
    admin_id: String,
    /// Alpha, Beta, Gamma: Admin's, published. Gamma holds no hidden value.
    posts: [String; 3],
    /// The Author's, trashed.
    trashed: String,
}

impl World {
    fn app(&self, name: &str) -> &Router {
        &self.apps.iter().find(|(n, _)| *n == name).unwrap().1
    }
}

async fn ok(app: &Router, method: &str, uri: &str, body: Value) -> Value {
    let body = (!body.is_null()).then(|| body.to_string());
    let res = send(app, method, uri, body.as_deref()).await;
    assert!(res.status.is_success(), "{method} {uri}: {}", res.json);
    res.json
}

async fn get(app: &Router, uri: &str) -> Res {
    send(app, "GET", uri, None).await
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_owned()
}

/// A rich text value.
fn text(words: &str) -> Value {
    json!({"type": "doc", "content": [{"type": "paragraph", "content": [
        {"type": "text", "text": words}]}]})
}

async fn world(pool: PgPool) -> World {
    let admin = admin_app(pool.clone()).await;
    let (ed, nobody, signed, either) = (rule(ED), rule(NOBODY), rule(SIGNED), rule(EITHER));
    ok(
        &admin,
        "PUT",
        "/api/admin/collections/users",
        json!({"schema": {"slug": "users", "fields": [
            {"name": "name", "type": "text", "required": true},
            {"name": "pay", "type": "number", "access": ed}
        ]}}),
    )
    .await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        json!({"slug": "people", "access": {"read": true}, "fields": [
            {"name": "name", "type": "text"},
            {"name": "salary", "type": "number", "access": ed},
            {"name": "contact", "type": "group", "fields": [
                {"name": "email", "type": "text"},
                {"name": "phone", "type": "text", "access": ed}
            ]}
        ]}),
    )
    .await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        json!({"slug": "posts", "versions": {"drafts": true}, "access": {"read": true}, "fields": [
            {"name": "title", "type": "text"},
            {"name": "kind", "type": "text"},
            {"name": "secret", "type": "text", "access": ed},
            {"name": "rank", "type": "number", "access": ed},
            {"name": "flag", "type": "checkbox", "access": nobody},
            {"name": "when", "type": "date", "access": either},
            {"name": "spot", "type": "point", "access": signed},
            {"name": "tags", "type": "text", "hasMany": true, "access": ed},
            {"name": "body", "type": "richText", "access": ed},
            {"name": "category", "type": "select", "options": ["alef", "bet"], "access": ed},
            {"name": "mail", "type": "email", "access": nobody},
            {"name": "meta", "type": "group", "fields": [
                {"name": "topic", "type": "text"},
                {"name": "memo", "type": "text", "access": ed}
            ]},
            {"name": "priv", "type": "group", "access": ed, "fields": [
                {"name": "privx", "type": "text"}
            ]},
            {"name": "rows", "type": "array", "fields": [
                {"name": "label", "type": "text"},
                {"name": "rowcode", "type": "text", "access": either}
            ]},
            {"name": "privRows", "type": "array", "access": ed, "fields": [
                {"name": "privrow", "type": "text"}
            ]},
            {"name": "layout", "type": "blocks", "blocks": [{"slug": "hero", "fields": [
                {"name": "heading", "type": "text"},
                {"name": "blockhid", "type": "text", "access": ed}
            ]}]},
            {"type": "tabs", "tabs": [{"name": "seo", "label": "SEO", "fields": [
                {"name": "summary", "type": "text"},
                {"name": "tabhid", "type": "text", "access": ed}
            ]}]},
            {"name": "deep", "type": "group", "fields": [
                {"name": "inner", "type": "group", "fields": [
                    {"name": "deepx", "type": "text", "access": ed},
                    {"name": "shown", "type": "text"}
                ]}
            ]},
            {"name": "author", "type": "relationship", "relationTo": "people"},
            {"name": "hiddenAuthor", "type": "relationship", "relationTo": "people", "access": ed},
            {"name": "hiddenMany", "type": "relationship", "relationTo": "people", "hasMany": true, "access": ed},
            {"name": "owner", "type": "relationship", "relationTo": "users"},
            {"name": "authorSalary", "type": "number", "virtual": "author.salary"},
            {"name": "hiddenName", "type": "text", "virtual": "hiddenAuthor.name"}
        ]}),
    )
    .await;
    // Joins back from people, one through a hidden link, one ranked by a hidden field.
    ok(
        &admin,
        "PUT",
        "/api/admin/collections/people",
        json!({"schema": {"slug": "people", "access": {"read": true}, "fields": [
            {"name": "name", "type": "text"},
            {"name": "salary", "type": "number", "access": ed},
            {"name": "contact", "type": "group", "fields": [
                {"name": "email", "type": "text"},
                {"name": "phone", "type": "text", "access": ed}
            ]},
            {"name": "posts", "type": "join", "collection": "posts", "on": "author", "defaultSort": "rank"},
            {"name": "hiddenPosts", "type": "join", "collection": "posts", "on": "hiddenAuthor"}
        ]}}),
    )
    .await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        json!({"slug": "site", "kind": "global", "access": {"read": true}, "fields": [
            {"name": "name", "type": "text"},
            {"name": "apiKey", "type": "text", "access": ed}
        ]}),
    )
    .await;

    let me = ok(&admin, "GET", "/api/auth/me", Value::Null).await;
    let admin_id = me["user"]["id"]
        .as_str()
        .or(me["id"].as_str())
        .unwrap()
        .to_owned();
    ok(
        &admin,
        "PATCH",
        &format!("/api/users/{admin_id}"),
        json!({"pay": 100}),
    )
    .await;
    let person = |name: &str, salary: i64, phone: &str| json!({"name": name, "salary": salary, "contact": {"email": "e@x.io", "phone": phone}});
    let ann = id(&ok(&admin, "POST", "/api/people", person("Ann", 100, "555")).await);
    let bob = id(&ok(&admin, "POST", "/api/people", person("Bob", 10, "111")).await);
    ok(
        &admin,
        "PATCH",
        "/api/globals/site",
        json!({"name": "Site", "apiKey": "key-one"}),
    )
    .await;

    let mut posts = Vec::new();
    for i in 0..3 {
        let (title, author) = [("Alpha", &ann), ("Beta", &bob), ("Gamma", &ann)][i];
        let mut body = json!({
            "title": title, "kind": "post", "meta": {"topic": "t"},
            "rows": [{"label": "l"}], "layout": [{"blockType": "hero", "heading": "h"}],
            "seo": {"summary": "s"}, "deep": {"inner": {"shown": "v"}},
            "author": author,
        });
        if i == 0 {
            body["owner"] = admin_id.clone().into();
        }
        merge(&mut body, &hidden(i, &ann, &bob));
        let p = id(&ok(&admin, "POST", "/api/posts", body).await);
        ok(
            &admin,
            "POST",
            &format!("/api/posts/{p}/publish"),
            Value::Null,
        )
        .await;
        posts.push(p);
    }

    let mut apps = vec![("admin", admin.clone())];
    for role in ["editor", "author", "viewer"] {
        let app = app_as(&pool, &format!("{role}@example.com"), role).await;
        apps.push((role, app));
    }
    apps.push(("anon", tachyon_api::router(pool.clone()).await.unwrap()));

    // The Author's own post, with a hidden value the Admin set, in the trash.
    let author = &apps.iter().find(|(n, _)| *n == "author").unwrap().1;
    let trashed = id(&ok(
        author,
        "POST",
        "/api/posts",
        json!({"title": "Delta", "kind": "post"}),
    )
    .await);
    ok(
        &admin,
        "PATCH",
        &format!("/api/posts/{trashed}"),
        json!({"secret": "sone", "rank": 1}),
    )
    .await;
    ok(
        author,
        "DELETE",
        &format!("/api/posts/{trashed}"),
        Value::Null,
    )
    .await;

    World {
        apps,
        ann,
        bob,
        admin_id,
        posts: posts.try_into().unwrap(),
        trashed,
    }
}

/// The hidden values of post `i`: Alpha's, Beta's, and Gamma's (none).
fn hidden(i: usize, ann: &str, bob: &str) -> Value {
    match i {
        0 => json!({
            "secret": "sone", "rank": 1, "flag": true, "when": "2026-01-01T00:00:00Z",
            "spot": [10, 10], "tags": ["red"], "body": text("hi"), "category": "alef",
            "mail": "one@x.io", "meta": {"memo": "mone"}, "priv": {"privx": "pone"},
            "rows": [{"rowcode": "cone"}], "privRows": [{"privrow": "rone"}],
            "layout": [{"blockhid": "bone"}], "seo": {"tabhid": "tone"},
            "deep": {"inner": {"deepx": "done"}}, "hiddenAuthor": ann, "hiddenMany": [ann],
        }),
        1 => json!({
            "secret": "stwo", "rank": 2, "flag": false, "when": "2026-06-01T00:00:00Z",
            "spot": [-50, -50], "tags": ["blue"], "body": null, "category": "bet",
            "mail": "two@x.io", "meta": {"memo": "mtwo"}, "priv": {"privx": "ptwo"},
            "rows": [{"rowcode": "ctwo"}], "privRows": [{"privrow": "rtwo"}],
            "layout": [{"blockhid": "btwo"}], "seo": {"tabhid": "ttwo"},
            "deep": {"inner": {"deepx": "dtwo"}}, "hiddenAuthor": bob, "hiddenMany": [bob],
        }),
        _ => json!({
            "secret": null, "rank": null, "flag": null, "when": null, "spot": null,
            "tags": [], "body": null, "category": null, "mail": null, "meta": {"memo": null},
            "priv": {"privx": null}, "rows": [{"rowcode": null}], "privRows": [],
            "layout": [{"blockhid": null}], "seo": {"tabhid": null},
            "deep": {"inner": {"deepx": null}}, "hiddenAuthor": null, "hiddenMany": [],
        }),
    }
}

/// Every hidden text value, as a cursor or body might spell it.
const HIDDEN_TEXT: [&str; 21] = [
    "sone", "stwo", "mone", "mtwo", "pone", "ptwo", "cone", "ctwo", "rone", "rtwo", "bone", "btwo",
    "tone", "ttwo", "done", "dtwo", "one@x.io", "two@x.io", "alef", "key-one", "key-two",
];

/// `patch` laid over `target`: objects key by key, a list of objects row by row when both
/// have as many rows, anything else replaced.
fn merge(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(t), Value::Object(p)) => {
            for (k, v) in p {
                merge(t.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (Value::Array(t), Value::Array(p))
            if t.len() == p.len() && p.iter().all(Value::is_object) =>
        {
            for (t, p) in t.iter_mut().zip(p) {
                merge(t, p);
            }
        }
        (t, p) => *t = p.clone(),
    }
}

/// `res` as compared: status and body, without the request ID.
fn shown(res: &Res) -> String {
    let mut json = res.json.clone();
    if let Some(o) = json.as_object_mut() {
        o.remove("requestId");
    }
    format!("{} {json}", res.status)
}

/// `shown(res)` with the path it was asked about (dotted or in brackets), and its hidden
/// segment on its own (in backticks or brackets), replaced by `FIELD`. A segment that differs from
/// the missing path's must be the last, or the one marked in `cond`.
fn named(res: &Res, path: &str, seg: &str) -> String {
    let brackets: String = path.split('.').map(|s| format!("[{s}]")).collect();
    shown(res)
        .replace(&brackets, "[FIELD]")
        .replace(path, "FIELD")
        .replace(&format!("`{seg}`"), "`FIELD`")
        .replace(&format!("[{seg}]"), "[FIELD]")
}

/// A field name that isn't anywhere in the schemas.
const NOPE: &str = "nope";

/// One `where` condition on a hidden path: two guesses the Admin tells apart.
struct Cond {
    /// The path, and the same path with the hidden segment swapped for `NOPE`.
    path: String,
    missing: String,
    /// The hidden segment.
    hidden: String,
    op: &'static str,
    a: String,
    b: String,
    rule: &'static str,
}

fn cond(path: &str, op: &'static str, a: &str, b: &str, rule: &'static str) -> Cond {
    // The hidden segment is the last one unless it's marked with `!`.
    let segs: Vec<&str> = path.split('.').collect();
    let at = segs
        .iter()
        .position(|s| s.ends_with('!'))
        .unwrap_or(segs.len() - 1);
    let clean: Vec<&str> = segs.iter().map(|s| s.trim_end_matches('!')).collect();
    let mut missing = clean.clone();
    missing[at] = NOPE;
    Cond {
        path: clean.join("."),
        missing: missing.join("."),
        hidden: clean[at].to_owned(),
        op,
        a: a.to_owned(),
        b: b.to_owned(),
        rule,
    }
}

fn conds(w: &World) -> Vec<Cond> {
    let (ann, bob) = (w.ann.as_str(), w.bob.as_str());
    let mut out = Vec::new();
    for (op, a, b) in [
        ("equals", "sone", "zz"),
        ("not_equals", "sone", "zz"),
        ("in", "sone,stwo", "zz"),
        ("not_in", "sone", "zz"),
        ("like", "s", "zz"),
        ("exists", "true", "false"),
    ] {
        out.push(cond("secret", op, a, b, ED));
    }
    for (op, a, b) in [
        ("equals", "1", "9"),
        ("not_equals", "1", "9"),
        ("in", "1,2", "9"),
        ("not_in", "1", "9"),
        ("gt", "1", "9"),
        ("gte", "2", "9"),
        ("lt", "2", "0"),
        ("lte", "1", "0"),
        ("exists", "true", "false"),
    ] {
        out.push(cond("rank", op, a, b, ED));
    }
    for (op, a, b) in [
        ("equals", "2026-01-01T00:00:00Z", "2020-01-01T00:00:00Z"),
        ("gt", "2026-03-01T00:00:00Z", "2030-01-01T00:00:00Z"),
        ("lte", "2026-03-01T00:00:00Z", "2020-01-01T00:00:00Z"),
        ("in", "2026-01-01T00:00:00Z", "2020-01-01T00:00:00Z"),
        ("exists", "true", "false"),
    ] {
        out.push(cond("when", op, a, b, EITHER));
    }
    for (op, a, b) in [
        ("equals", "true", "false"),
        ("not_equals", "true", "false"),
        ("exists", "true", "false"),
    ] {
        out.push(cond("flag", op, a, b, NOBODY));
    }
    out.push(cond(
        "spot",
        "near",
        "10,10,100000",
        "100,80,100000",
        SIGNED,
    ));
    out.push(cond("spot", "exists", "true", "false", SIGNED));
    out.push(cond("tags", "contains", "red", "zz", ED));
    out.push(cond("tags", "exists", "true", "false", ED));
    out.push(cond("body", "exists", "true", "false", ED));
    out.push(cond("category", "equals", "alef", "bet", ED));
    out.push(cond("category", "in", "alef", "bet", ED));
    out.push(cond("category", "like", "alef", "bet", ED));
    out.push(cond("mail", "equals", "one@x.io", "zz@x.io", NOBODY));
    out.push(cond("mail", "like", "one", "zz", NOBODY));
    for (op, a, b) in [
        ("equals", "mone", "zz"),
        ("like", "mo", "zz"),
        ("exists", "true", "false"),
    ] {
        out.push(cond("meta.memo", op, a, b, ED));
        out.push(cond(
            "rows.rowcode",
            op,
            a.replace('m', "c").as_str(),
            b,
            EITHER,
        ));
    }
    out.push(cond("priv!.privx", "equals", "pone", "zz", ED));
    out.push(cond("priv!.privx", "like", "p", "zz", ED));
    out.push(cond("privRows!.privrow", "equals", "rone", "zz", ED));
    out.push(cond("layout.blockhid", "equals", "bone", "zz", ED));
    out.push(cond("layout.blockhid", "like", "b", "zz", ED));
    out.push(cond("seo.tabhid", "equals", "tone", "zz", ED));
    out.push(cond("deep.inner.deepx", "equals", "done", "zz", ED));
    out.push(cond("author.salary", "gt", "50", "500", ED));
    out.push(cond("author.salary", "equals", "100", "5", ED));
    out.push(cond("author.salary", "exists", "true", "false", ED));
    out.push(cond("author.contact.phone", "equals", "555", "zz", ED));
    out.push(cond("owner.pay", "gt", "50", "500", ED));
    out.push(cond("hiddenAuthor", "equals", ann, bob, ED));
    out.push(cond("hiddenAuthor", "in", ann, bob, ED));
    out.push(cond("hiddenAuthor", "exists", "true", "false", ED));
    out.push(cond("hiddenAuthor!.name", "equals", "Ann", "Bob", ED));
    out.push(cond("hiddenAuthor!.salary", "gt", "50", "500", ED));
    out.push(cond("hiddenMany", "contains", ann, bob, ED));
    out.push(cond("hiddenMany", "exists", "true", "false", ED));
    out.push(cond("authorSalary", "equals", "100", "10", ED));
    out.push(cond("authorSalary", "gt", "50", "500", ED));
    out.push(cond("hiddenName", "equals", "Ann", "Bob", ED));
    out
}

/// The `where` fragments a condition is sent as: plain, nested object form, inside `or` and
/// inside `and` within `or`.
fn shapes(path: &str, op: &str, v: &str) -> Vec<String> {
    let brackets: String = path.split('.').map(|s| format!("[{s}]")).collect();
    vec![
        format!("[{path}][{op}]={v}"),
        format!("{brackets}[{op}]={v}"),
        format!("[or][0][title][equals]=Alpha&{{P}}[or][1][{path}][{op}]={v}"),
        format!("[or][0][and][0][{path}][{op}]={v}&{{P}}[or][0][and][1][kind][equals]=post"),
    ]
}

/// Where a `where` goes: the list, the draft list, the trash, and a join's `where`.
const PLACES: [&str; 4] = [
    "/api/posts?where",
    "/api/posts?draft=true&where",
    "/api/posts/trash?where",
    "/api/people?joins[posts][where]",
];

fn place(prefix: &str, frag: &str) -> String {
    let p = prefix.rsplit_once(['?', '&']).map_or(prefix, |(_, p)| p);
    format!("{prefix}{}", frag.replace("{P}", p))
}

/// Asserts the answers to `hidden(a)` and `hidden(b)` are the same for every caller in
/// `blind`, and are the answer to `missing`; on the main list, a `400`. Returns what the
/// Admin got for the two guesses.
async fn same_for_the_blind(
    w: &World,
    blind: &[&str],
    hidden: [&str; 2],
    missing: &str,
    names: [&str; 2],
    segs: [&str; 2],
    main: bool,
) {
    for who in blind {
        let app = w.app(who);
        let (a, b, m) = (
            get(app, hidden[0]).await,
            get(app, hidden[1]).await,
            get(app, missing).await,
        );
        assert_eq!(
            shown(&a),
            shown(&b),
            "{who}: {} vs {}",
            hidden[0],
            hidden[1]
        );
        assert_eq!(
            named(&a, names[0], segs[0]),
            named(&m, names[1], segs[1]),
            "{who}: {} vs {missing}",
            hidden[0]
        );
        if main {
            assert_eq!(a.status, 400, "{who}: {}: {}", hidden[0], a.json);
        }
    }
}

/// The Admin's answers to two guesses must differ, or the probe proves nothing.
async fn admin_tells_apart(w: &World, a: &str, b: &str) {
    let admin = w.app("admin");
    let (x, y) = (get(admin, a).await, get(admin, b).await);
    assert_eq!(x.status, 200, "admin: {a}: {}", x.json);
    assert_eq!(y.status, 200, "admin: {b}: {}", y.json);
    assert_ne!(
        (&x.json["docs"], &x.json["totalDocs"]),
        (&y.json["docs"], &y.json["totalDocs"]),
        "admin can't tell {a} from {b}: the probe is vacuous"
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn filters_on_a_hidden_field_are_refused_or_ignored(pool: PgPool) {
    let w = world(pool).await;
    let mut sent = 0;
    for c in conds(&w) {
        let blind = blind(c.rule);
        for prefix in PLACES {
            let main = prefix == PLACES[0];
            let frags = |path: &str, v: &str| shapes(path, c.op, v);
            let (fa, fb, fm) = (
                frags(&c.path, &c.a),
                frags(&c.path, &c.b),
                frags(&c.missing, &c.a),
            );
            for i in 0..fa.len() {
                let (ha, hb, m) = (
                    place(prefix, &fa[i]),
                    place(prefix, &fb[i]),
                    place(prefix, &fm[i]),
                );
                same_for_the_blind(
                    &w,
                    blind,
                    [&ha, &hb],
                    &m,
                    [&c.path, &c.missing],
                    [&c.hidden, NOPE],
                    main,
                )
                .await;
                sent += blind.len() * 3;
                if main && i == 0 {
                    let count = |u: &str| format!("{u}&count=true");
                    admin_tells_apart(&w, &count(&ha), &count(&hb)).await;
                    // Whoever the rule lets read the field filters on it.
                    for who in CALLERS.iter().filter(|n| !blind.contains(n)) {
                        let res = get(w.app(who), &ha).await;
                        assert_eq!(res.status, 200, "{who}: {ha}: {}", res.json);
                    }
                }
            }
        }
    }
    // Not a `where`, but a filter all the same: links from a field they can't write.
    for field in ["hiddenAuthor", "hiddenMany"] {
        let h = format!("/api/people?linkedFrom=posts.{field}");
        let m = format!("/api/people?linkedFrom=posts.{NOPE}");
        same_for_the_blind(
            &w,
            blind(ED),
            [&h, &h],
            &m,
            [field, NOPE],
            [field, NOPE],
            false,
        )
        .await;
        assert_eq!(get(w.app("author"), &h).await.status, 400, "{h}");
        assert_eq!(get(w.app("editor"), &h).await.status, 200, "{h}");
    }
    assert!(sent > 2000, "only {sent} requests");
}

/// One sort on a hidden path, and whether the Admin can sort by it (a list, a point, a
/// virtual or a path through a link can't be sorted by anyone).
struct SortBy {
    path: &'static str,
    missing: &'static str,
    seg: &'static str,
    rule: &'static str,
    sortable: bool,
}

const SORTS: [SortBy; 17] = [
    SortBy {
        path: "secret",
        missing: "nope",
        seg: "secret",
        rule: ED,
        sortable: true,
    },
    SortBy {
        path: "rank",
        missing: "nope",
        seg: "rank",
        rule: ED,
        sortable: true,
    },
    SortBy {
        path: "when",
        missing: "nope",
        seg: "when",
        rule: EITHER,
        sortable: true,
    },
    SortBy {
        path: "flag",
        missing: "nope",
        seg: "flag",
        rule: NOBODY,
        sortable: true,
    },
    SortBy {
        path: "category",
        missing: "nope",
        seg: "category",
        rule: ED,
        sortable: true,
    },
    SortBy {
        path: "mail",
        missing: "nope",
        seg: "mail",
        rule: NOBODY,
        sortable: true,
    },
    SortBy {
        path: "meta.memo",
        missing: "meta.nope",
        seg: "memo",
        rule: ED,
        sortable: true,
    },
    SortBy {
        path: "priv.privx",
        missing: "nope.privx",
        seg: "priv",
        rule: ED,
        sortable: true,
    },
    SortBy {
        path: "seo.tabhid",
        missing: "seo.nope",
        seg: "tabhid",
        rule: ED,
        sortable: true,
    },
    SortBy {
        path: "deep.inner.deepx",
        missing: "deep.inner.nope",
        seg: "deepx",
        rule: ED,
        sortable: true,
    },
    SortBy {
        path: "hiddenAuthor",
        missing: "nope",
        seg: "hiddenAuthor",
        rule: ED,
        sortable: true,
    },
    SortBy {
        path: "author.salary",
        missing: "author.nope",
        seg: "salary",
        rule: ED,
        sortable: false,
    },
    SortBy {
        path: "authorSalary",
        missing: "nope",
        seg: "authorSalary",
        rule: ED,
        sortable: false,
    },
    SortBy {
        path: "hiddenName",
        missing: "nope",
        seg: "hiddenName",
        rule: ED,
        sortable: false,
    },
    SortBy {
        path: "spot",
        missing: "nope",
        seg: "spot",
        rule: SIGNED,
        sortable: false,
    },
    SortBy {
        path: "tags",
        missing: "nope",
        seg: "tags",
        rule: ED,
        sortable: false,
    },
    SortBy {
        path: "rows.rowcode",
        missing: "rows.nope",
        seg: "rowcode",
        rule: EITHER,
        sortable: false,
    },
];

fn ids(res: &Res) -> Vec<String> {
    assert_eq!(res.status, 200, "{}", res.json);
    res.json["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(id)
        .collect()
}

/// The cursor's JSON, as anyone holding it can read it.
fn decoded(cursor: &str) -> String {
    String::from_utf8(hex::decode(cursor).expect("a hex cursor")).expect("a text cursor")
}

fn forged(value: Scalar, id: &str, sort: &str) -> String {
    Cursor {
        value: Some(value),
        id: id.parse().unwrap(),
        sort: Some(sort.to_owned()),
    }
    .encode()
}

/// The lists a blind caller pages through by cursor, sorted by what they can read.
const PAGED: [&str; 6] = [
    "/api/posts?limit=1",
    "/api/posts?sort=title&limit=1",
    "/api/posts?sort=-kind&limit=1",
    "/api/posts?sort=createdAt&limit=1",
    "/api/posts?sort=meta.topic&limit=1",
    "/api/people?sort=-name&limit=1",
];

/// The ids of every page of `first`, followed by cursor, after checking each cursor holds
/// no hidden value.
async fn paged(app: &Router, who: &str, first: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut url = first.to_owned();
    for _ in 0..10 {
        let res = get(app, &url).await;
        out.extend(ids(&res));
        let Some(next) = res.json["nextCursor"].as_str() else {
            return out;
        };
        let text = decoded(next).to_lowercase();
        for v in HIDDEN_TEXT {
            assert!(
                !text.contains(v),
                "{who}: {url}: the cursor {text} holds {v}"
            );
        }
        url = format!("{first}&after={next}");
    }
    panic!("{who}: {first} never ended");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn sorting_on_a_hidden_field_reveals_no_order(pool: PgPool) {
    let w = world(pool).await;
    let p1 = w.posts[0].clone();
    for s in &SORTS {
        let blind = blind(s.rule);
        let urls = |f: &str| {
            [
                format!("/api/posts?sort={f}"),
                format!("/api/posts?sort=-{f}"),
                format!("/api/posts?sort={f}&limit=1"),
                format!("/api/posts?draft=true&sort={f}"),
                format!("/api/posts/trash?sort={f}"),
                format!("/api/people?joins[posts][sort]={f}"),
                format!("/api/people?joins[posts][sort]=-{f}&joins[posts][limit]=1"),
            ]
        };
        for (i, (h, m)) in urls(s.path).iter().zip(urls(s.missing)).enumerate() {
            let main = i < 3;
            same_for_the_blind(
                &w,
                blind,
                [h, h],
                &m,
                [s.path, s.missing],
                [s.seg, NOPE],
                main,
            )
            .await;
        }
        // A cursor naming the hidden sort, whatever value it carries, is one naming nothing.
        for sort in ["", "&sort=title", "&sort={key}"] {
            let c = |v: &str, key: &str| {
                let cursor = forged(Scalar::Text(v.into()), &p1, key);
                format!("/api/posts?after={cursor}{}", sort.replace("{key}", key))
            };
            let (a, b, m) = (c("sone", s.path), c("zz", s.path), c("sone", s.missing));
            same_for_the_blind(
                &w,
                blind,
                [&a, &b],
                &m,
                [s.path, s.missing],
                [s.seg, NOPE],
                false,
            )
            .await;
        }
        if s.sortable {
            let admin = w.app("admin");
            let up = ids(&get(admin, &format!("/api/posts?sort={}", s.path)).await);
            let down = ids(&get(admin, &format!("/api/posts?sort=-{}", s.path)).await);
            assert_ne!(up, down, "admin: sorting by {} is vacuous", s.path);
            for who in CALLERS.iter().filter(|n| !blind.contains(n)) {
                let res = get(w.app(who), &format!("/api/posts?sort={}", s.path)).await;
                assert_eq!(res.status, 200, "{who}: sort={}: {}", s.path, res.json);
            }
        }
    }
    // A join's default sort by a hidden field is the usual order to those it's hidden from.
    let joined = |res: &Res| -> Vec<String> {
        let ann = res.json["docs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["name"] == "Ann")
            .unwrap()
            .clone();
        ann["posts"]["docs"]
            .as_array()
            .unwrap()
            .iter()
            .map(id)
            .collect()
    };
    // Cursors carry no hidden value, and paging finds what one page does, before and after
    // every hidden value moves.
    let mut before = Vec::new();
    for (who, app) in w.apps.iter().filter(|(n, _)| *n != "admin") {
        for first in PAGED {
            let all = ids(&get(app, &first.replace("limit=1", "limit=50")).await);
            let pages = paged(app, who, first).await;
            assert_eq!(pages, all, "{who}: {first}");
            before.push(pages);
        }
        before.push(joined(&get(app, "/api/people?sort=name").await));
    }
    flip(&w).await;
    let mut after = Vec::new();
    for (who, app) in w.apps.iter().filter(|(n, _)| *n != "admin") {
        for first in PAGED {
            after.push(paged(app, who, first).await);
        }
        after.push(joined(&get(app, "/api/people?sort=name").await));
    }
    // Editors read `rank`, so their join order may follow it; everyone else's mustn't.
    let blind_rows = |v: &[Vec<String>]| v[PAGED.len() + 1..].to_vec();
    assert_eq!(
        blind_rows(&before),
        blind_rows(&after),
        "an order followed a hidden value"
    );
    assert_eq!(
        before[..PAGED.len()],
        after[..PAGED.len()],
        "editor: an order followed a hidden value"
    );
    // And the Admin sees the flip, so it happened.
    let admin = w.app("admin");
    let ranked = ids(&get(admin, "/api/posts?sort=rank").await);
    assert_eq!(ranked[0], w.posts[2], "the flip didn't move rank");
}

/// Every hidden value moves to another document: Alpha takes Beta's, Beta takes Gamma's
/// (none) and Gamma takes Alpha's; Ann and Bob swap salaries and phones, the Admin's pay
/// and the site's key change. All published.
async fn flip(w: &World) {
    let admin = w.app("admin");
    for (i, p) in w.posts.iter().enumerate() {
        let next = hidden((i + 1) % 3, &w.ann, &w.bob);
        let mut doc = ok(
            admin,
            "GET",
            &format!("/api/posts/{p}?draft=true&depth=0"),
            Value::Null,
        )
        .await;
        merge(&mut doc, &next);
        let body: serde_json::Map<String, Value> = next
            .as_object()
            .unwrap()
            .keys()
            .map(|k| (k.clone(), doc[k].clone()))
            .collect();
        ok(
            admin,
            "PATCH",
            &format!("/api/posts/{p}"),
            Value::Object(body),
        )
        .await;
        ok(
            admin,
            "POST",
            &format!("/api/posts/{p}/publish"),
            Value::Null,
        )
        .await;
    }
    for (p, salary, phone) in [(&w.ann, 10, "111"), (&w.bob, 100, "555")] {
        let body = json!({"salary": salary, "contact": {"email": "e@x.io", "phone": phone}});
        ok(admin, "PATCH", &format!("/api/people/{p}"), body).await;
    }
    let me = format!("/api/users/{}", w.admin_id);
    ok(admin, "PATCH", &me, json!({"pay": 5})).await;
    ok(
        admin,
        "PATCH",
        "/api/globals/site",
        json!({"apiKey": "key-two"}),
    )
    .await;
}

/// Everything a caller can ask that holds a count, a page, an order or a document: lists
/// with counts, pages, cursors, formats, depths, joins and populates; each document, its
/// references and access report; the access summary and the global.
fn battery(w: &World) -> Vec<String> {
    let [p1, p2, p3] = &w.posts;
    let (ann, bob) = (&w.ann, &w.bob);
    let mut out: Vec<String> = [
        "/api/posts",
        "/api/posts?count=true",
        "/api/posts?limit=1&count=true",
        "/api/posts?limit=1&page=2&count=true",
        "/api/posts?limit=1&page=3&count=true",
        "/api/posts?limit=2",
        "/api/posts?sort=kind&limit=2&count=true",
        "/api/posts?sort=-kind",
        "/api/posts?sort=title",
        "/api/posts?sort=meta.topic&count=true",
        "/api/posts?sort=createdAt",
        "/api/posts?where[title][like]=a&count=true",
        "/api/posts?where[author.name][equals]=Ann&count=true",
        "/api/posts?where[kind][equals]=post&sort=kind&limit=1",
        "/api/posts?where[or][0][title][equals]=Alpha&where[or][1][author.name][equals]=Bob&count=true",
        "/api/posts?depth=0",
        "/api/posts?depth=2",
        "/api/posts?format=html",
        "/api/posts?format=markdown",
        "/api/posts?format=text",
        "/api/posts?draft=true&count=true",
        "/api/posts/trash?count=true",
        "/api/posts?select[title]=true&select[meta]=true&select[rows]=true",
        "/api/posts?populate[people][name]=true",
        "/api/posts?joins=false",
        "/api/people?count=true",
        "/api/people?sort=name&count=true",
        "/api/people?where[name][like]=n&count=true",
        "/api/people?joins[posts][count]=true&joins[hiddenPosts][count]=true",
        "/api/people?joins[posts][limit]=1&joins[posts][count]=true",
        "/api/people?depth=0",
        "/api/access",
        "/api/globals/site",
        "/api/globals/site?depth=0",
        "/api/globals/site/access",
        "/api/auth/me",
    ]
    .map(str::to_owned)
    .to_vec();
    for p in [p1, p2, p3, &w.trashed] {
        out.push(format!("/api/posts/{p}"));
        out.push(format!("/api/posts/{p}?depth=2&format=html"));
        out.push(format!("/api/posts/{p}?draft=true"));
        out.push(format!("/api/posts/{p}/access"));
        out.push(format!("/api/posts/{p}/versions"));
    }
    out.push(format!(
        "/api/posts/access?ids={p1},{p2},{p3},{}",
        w.trashed
    ));
    out.push(format!("/api/users/access?ids={}", w.admin_id));
    for p in [ann, bob] {
        out.push(format!("/api/people/{p}"));
        out.push(format!("/api/people/{p}?joins[hiddenPosts][count]=true"));
        out.push(format!("/api/people/{p}/references"));
        out.push(format!("/api/people/{p}/references?limit=1"));
        out.push(format!("/api/people/{p}/access"));
        out.push(format!(
            "/api/posts?linkedFrom=people.nope&where[author][equals]={p}"
        ));
    }
    out
}

/// `value` without what may move: `updatedAt` and `publishedAt` at any depth (finding O1),
/// and `drop`'s keys.
fn settled(value: &mut Value, drop: &[&str]) {
    match value {
        Value::Object(o) => {
            o.remove("updatedAt");
            o.remove("publishedAt");
            o.remove("requestId");
            for k in drop {
                o.remove(*k);
            }
            o.values_mut().for_each(|v| settled(v, drop));
        }
        Value::Array(a) => a.iter_mut().for_each(|v| settled(v, drop)),
        _ => {}
    }
}

/// The battery's answers for `who`, settled.
async fn answers(w: &World, who: &str) -> Vec<(String, String)> {
    // `spot` is hidden from signed-out callers only; everyone else may see it move.
    let drop: &[&str] = if who == "anon" { &[] } else { &["spot"] };
    let mut out = Vec::new();
    for url in battery(w) {
        let res = get(w.app(who), &url).await;
        let mut json = res.json.clone();
        settled(&mut json, drop);
        out.push((url, format!("{} {json}", res.status)));
    }
    out
}

/// Who no flipped value but `spot` is shown to.
const FLIP_BLIND: [&str; 3] = ["author", "viewer", "anon"];

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn counts_dont_change_with_a_hidden_filter(pool: PgPool) {
    let w = world(pool).await;
    let mut before = Vec::new();
    for who in FLIP_BLIND {
        before.push(answers(&w, who).await);
    }
    // The battery must reach data, or it compares refusals.
    let viewer = &before[1];
    let served = viewer.iter().filter(|(_, a)| a.starts_with("200")).count();
    assert!(
        served > 40,
        "only {served} of the viewer's answers were 200"
    );
    let admin_before = answers(&w, "admin").await;
    flip(&w).await;
    for (i, who) in FLIP_BLIND.iter().enumerate() {
        let after = answers(&w, who).await;
        for ((url, a), (_, b)) in before[i].iter().zip(&after) {
            assert_eq!(a, b, "{who}: {url} changed with only hidden values");
        }
    }
    // The Admin's answers do change, so the battery would see a leak.
    let admin_after = answers(&w, "admin").await;
    let moved = admin_before
        .iter()
        .zip(&admin_after)
        .filter(|(a, b)| a != b)
        .count();
    assert!(moved > 30, "only {moved} of the Admin's answers changed");
    // A hidden filter is refused before anything is counted, whatever it would match.
    for who in FLIP_BLIND {
        let app = w.app(who);
        for v in ["stwo", "zz"] {
            let res = get(
                app,
                &format!("/api/posts?where[secret][equals]={v}&count=true"),
            )
            .await;
            assert_eq!(res.status, 400, "{who}: {}", res.json);
            assert!(res.json.get("totalDocs").is_none(), "{who}: {}", res.json);
        }
    }
}

/// Each document's `updatedAt` and `publishedAt` as `who` reads them, and its `createdAt`.
async fn stamps(w: &World, who: &str) -> Vec<(String, Value, Value)> {
    let mut urls: Vec<String> = w.posts.iter().map(|p| format!("/api/posts/{p}")).collect();
    urls.push(format!("/api/people/{}", w.ann));
    urls.push("/api/globals/site".into());
    let mut out = Vec::new();
    for url in urls {
        let res = get(w.app(who), &url).await;
        assert_eq!(res.status, 200, "{who}: {url}: {}", res.json);
        let moving = json!([res.json["updatedAt"], res.json["publishedAt"]]);
        out.push((url, moving, res.json["createdAt"].clone()));
    }
    out
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_hidden_only_change_moves_only_updated_at(pool: PgPool) {
    let w = world(pool).await;
    let admin = w.app("admin");
    let mut before = Vec::new();
    for who in FLIP_BLIND {
        before.push(stamps(&w, who).await);
    }
    // A draft holding only a hidden change moves nothing in the published copy.
    let p1 = &w.posts[0];
    ok(
        admin,
        "PATCH",
        &format!("/api/posts/{p1}"),
        json!({"secret": "sthree"}),
    )
    .await;
    for (i, who) in FLIP_BLIND.iter().enumerate() {
        assert_eq!(
            stamps(&w, who).await[0],
            before[i][0],
            "{who}: an unpublished draft"
        );
    }
    flip(&w).await;
    // Known oracle (24.1 report, finding O1): the published copy's `updatedAt` and
    // `publishedAt`, and `updatedAt` in a collection without drafts and in a global, move
    // on a change to hidden fields alone. A blind caller learns that something they can't
    // see changed, and when; never what: every other answer stays the same
    // (`counts_dont_change_with_a_hidden_filter`).
    for (i, who) in FLIP_BLIND.iter().enumerate() {
        let after = stamps(&w, who).await;
        for ((url, was, born), (_, now, born_now)) in before[i].iter().zip(&after) {
            assert_ne!(
                was[0], now[0],
                "{who}: {url}: updatedAt stayed; update finding O1"
            );
            if url.starts_with("/api/posts/") {
                assert_ne!(
                    was[1], now[1],
                    "{who}: {url}: publishedAt stayed; update O1"
                );
            }
            assert_eq!(born, born_now, "{who}: {url}: createdAt moved");
        }
    }
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn selecting_or_populating_a_hidden_field_is_refused_like_a_missing_one(pool: PgPool) {
    let w = world(pool).await;
    let p1 = &w.posts[0];
    let ann = &w.ann;
    // (path, the same with its hidden segment swapped, the segment, rule)
    let selects = [
        ("secret", "nope", "secret", ED),
        ("rank", "nope", "rank", ED),
        ("flag", "nope", "flag", NOBODY),
        ("when", "nope", "when", EITHER),
        ("spot", "nope", "spot", SIGNED),
        ("tags", "nope", "tags", ED),
        ("body", "nope", "body", ED),
        ("mail", "nope", "mail", NOBODY),
        ("meta.memo", "meta.nope", "memo", ED),
        ("priv", "nope", "priv", ED),
        ("priv.privx", "nope.privx", "priv", ED),
        ("rows.rowcode", "rows.nope", "rowcode", EITHER),
        ("privRows", "nope", "privRows", ED),
        ("layout.blockhid", "layout.nope", "blockhid", ED),
        ("seo.tabhid", "seo.nope", "tabhid", ED),
        ("deep.inner.deepx", "deep.inner.nope", "deepx", ED),
        ("hiddenAuthor", "nope", "hiddenAuthor", ED),
        ("hiddenMany", "nope", "hiddenMany", ED),
        ("authorSalary", "nope", "authorSalary", ED),
        ("hiddenName", "nope", "hiddenName", ED),
    ];
    let bracket = |p: &str| -> String { p.split('.').map(|s| format!("[{s}]")).collect() };
    for (path, missing, seg, rule) in selects {
        let blind = blind(rule);
        let urls = |f: &str| {
            [
                format!("/api/posts?select{}=true", bracket(f)),
                format!("/api/posts?select[{f}]=true"),
                format!("/api/posts?select[title]=true&select{}=true", bracket(f)),
                format!("/api/posts/{p1}?select{}=true", bracket(f)),
                format!("/api/posts?draft=true&select{}=true", bracket(f)),
                format!("/api/posts/trash?select{}=true", bracket(f)),
            ]
        };
        for (i, (h, m)) in urls(path).iter().zip(urls(missing)).enumerate() {
            same_for_the_blind(&w, blind, [h, h], &m, [path, missing], [seg, NOPE], i < 4).await;
        }
        let top = path.split('.').next().unwrap();
        for who in CALLERS.iter().filter(|n| !blind.contains(n)) {
            let res = get(w.app(who), &urls(path)[3]).await;
            assert_eq!(res.status, 200, "{who}: {path}: {}", res.json);
            if *who == "admin" {
                assert!(
                    res.json.get(top).is_some(),
                    "admin: select {path}: {}",
                    res.json
                );
            }
        }
    }
    // Populated and joined documents: the linked collection's hidden fields.
    let populates = [
        ("people", "salary", "nope", "salary"),
        ("people", "contact.phone", "contact.nope", "phone"),
        ("users", "pay", "nope", "pay"),
        ("posts", "secret", "nope", "secret"),
        ("posts", "meta.memo", "meta.nope", "memo"),
    ];
    for (c, path, missing, seg) in populates {
        let urls = |f: &str| {
            let sel = format!("populate[{c}]{}=true", bracket(f));
            [
                format!("/api/posts?{sel}"),
                format!("/api/posts?depth=2&{sel}"),
                format!("/api/posts/{p1}?{sel}"),
                format!("/api/people?{sel}"),
                format!("/api/people/{ann}?{sel}"),
                format!("/api/globals/site?{sel}"),
            ]
        };
        for (h, m) in urls(path).iter().zip(urls(missing)) {
            same_for_the_blind(
                &w,
                blind(ED),
                [h, h],
                &m,
                [path, missing],
                [seg, NOPE],
                true,
            )
            .await;
        }
        let res = get(w.app("admin"), &urls(path)[2]).await;
        assert_eq!(res.status, 200, "admin: populate {c} {path}: {}", res.json);
    }
    // A global's hidden field.
    let (h, m) = (
        "/api/globals/site?select[apiKey]=true",
        "/api/globals/site?select[nope]=true",
    );
    same_for_the_blind(
        &w,
        blind(ED),
        [h, h],
        m,
        ["apiKey", NOPE],
        ["apiKey", NOPE],
        true,
    )
    .await;
    let res = get(w.app("admin"), h).await;
    assert_eq!(res.json["apiKey"], "key-one", "{}", res.json);
}
