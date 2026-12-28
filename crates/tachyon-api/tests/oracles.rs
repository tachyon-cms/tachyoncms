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
//! The callers are the five sessions, a custom role with the Users ability, and API keys of
//! several scopes held by the Author, the Viewer and the Editor; a share link's holder has
//! only its one read to ask with.
//!
//! Then the flip: every hidden value moves between documents (links, lists and profiles
//! too), and how many there are changes, so a count over hidden values would move. Every
//! answer a blind caller can get must stay the same, headers included, counts, pages,
//! cursors, joins, references and access reports too. The one thing that moves is
//! `updatedAt`, pinned in `a_hidden_only_change_moves_only_updated_at` as a known oracle
//! (threat model A24).
//!
//! And the absent world: the same documents in a schema without the hidden fields. A blind
//! caller's answers there must be the answers here, so a hidden field is one that isn't
//! there for answers as well as refusals.
//!
//! Writes get the same treatment through twins, two documents alike in all a caller can
//! read: the same requests, every write route, must answer the same for both.
//!
//! Unique clashes (A18) and a refused delete's `linked` (A25) are the documented one-bit
//! channels; the second is pinned here as it is.

mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderValue, Request};
use common::{Res, admin_app, app_as, send, with_key};
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tachyon_api::{LivePreviewConfig, Options};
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

/// The signed-in callers and the signed-out one (`anon`), by name. `manager` holds a
/// custom role that reads content and has the Users ability.
const CALLERS: [&str; 6] = ["admin", "editor", "author", "viewer", "anon", "manager"];

/// The API keys: the name each is asked by, whose it is, and its scopes.
const KEYS: [(&str, &str, &[&str]); 7] = [
    ("author key posts:read", "author", &["posts:read"]),
    ("author key *:read", "author", &["*:read"]),
    (
        "author key posts:read:drafts",
        "author",
        &["posts:read:drafts"],
    ),
    ("author key posts:write", "author", &["posts:write"]),
    ("author key posts:share", "author", &["posts:share"]),
    ("viewer key *:read", "viewer", &["*:read"]),
    ("editor key *:write", "editor", &["*:write"]),
];

/// Who a rule hides a field from: the sessions, and the keys they hold.
fn blind(rule: &str) -> Vec<&'static str> {
    let owners: &[&str] = match rule {
        ED | EITHER => &["author", "viewer", "anon", "manager"],
        NOBODY => &["editor", "author", "viewer", "anon", "manager"],
        SIGNED => &["anon"],
        _ => unreachable!("an unknown rule"),
    };
    let mut out = owners.to_vec();
    out.extend(
        (KEYS.iter())
            .filter(|(_, o, _)| owners.contains(o))
            .map(|k| k.0),
    );
    out
}

struct World {
    apps: Vec<(&'static str, Router)>,
    ann: String,
    bob: String,
    admin_id: String,
    /// Alpha, Beta, Gamma: Admin's, published. Gamma holds no hidden value.
    posts: [String; 3],
    /// The Author's, trashed, and its one version.
    trashed: String,
    trashed_version: String,
    /// Who reaches which list (`posts`, `people`, `users`, `globals`): there a hidden
    /// `where`, `sort` or `select` must be the `400`.
    reaches: Vec<(&'static str, &'static str)>,
    /// A share link of Alpha's draft, minted by the Editor, with its header.
    share: Router,
}

impl World {
    fn app(&self, name: &str) -> &Router {
        &self.apps.iter().find(|(n, _)| *n == name).unwrap().1
    }

    /// Whether `who` reaches the list `uri` asks.
    fn reaches(&self, who: &str, uri: &str) -> bool {
        let list = uri
            .trim_start_matches("/api/")
            .split(['/', '?'])
            .next()
            .unwrap();
        self.reaches.contains(&(who, list))
    }
}

/// Whether a world's schemas hold the hidden fields, or are built without them.
#[derive(Clone, Copy, PartialEq)]
enum Fields {
    All,
    Absent,
}

/// `schema` without its hidden fields: every field with a read rule but `SIGNED`'s, the
/// virtuals and the join that go through them, and a join's hidden default sort.
fn absent(schema: Value) -> Value {
    match schema {
        Value::Object(mut o) => {
            o.remove("defaultSort");
            for v in o.values_mut() {
                *v = absent(v.take());
            }
            Value::Object(o)
        }
        Value::Array(a) => Value::Array(
            a.into_iter()
                .filter(|f| {
                    let ruled = f["access"]["read"].is_object() || f["access"]["read"] == false;
                    let through = ["authorSalary", "hiddenName", "hiddenPosts"];
                    let signed = f["access"] == rule(SIGNED);
                    !(ruled && !signed) && !through.contains(&f["name"].as_str().unwrap_or(""))
                })
                .map(absent)
                .collect(),
        ),
        v => v,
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
    world_of(pool, Fields::All).await
}

/// The world: its schemas with the hidden fields, or (`Fields::Absent`) without them and
/// so without their values, the rest the same.
async fn world_of(pool: PgPool, fields: Fields) -> World {
    let admin = admin_app(pool.clone()).await;
    let (ed, nobody, signed, either) = (rule(ED), rule(NOBODY), rule(SIGNED), rule(EITHER));
    let all = fields == Fields::All;
    let schema = |v: Value| if all { v } else { absent(v) };
    let values = |v: Value| if all { v } else { json!({"spot": v["spot"]}) };
    // A field a caller writes but can't read, for the write probes.
    let wo = json!({"read": {"role": ["editor", "admin"]}, "update": true});
    ok(
        &admin,
        "PUT",
        "/api/admin/collections/users",
        schema(json!({"schema": {"slug": "users", "fields": [
            {"name": "name", "type": "text", "required": true},
            {"name": "pay", "type": "number", "access": ed}
        ]}})),
    )
    .await;
    ok(
        &admin,
        "POST",
        "/api/admin/roles",
        json!({"slug": "manager", "name": "Manager",
            "abilities": {"content": "read", "schemas": false, "users": true}}),
    )
    .await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        schema(
            json!({"slug": "people", "access": {"read": true}, "fields": [
                {"name": "name", "type": "text"},
                {"name": "salary", "type": "number", "access": ed},
                {"name": "contact", "type": "group", "fields": [
                    {"name": "email", "type": "text"},
                    {"name": "phone", "type": "text", "access": ed}
                ]}
            ]}),
        ),
    )
    .await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        schema(json!({"slug": "posts", "versions": {"drafts": true}, "access": {"read": true},
            "admin": {"preview": {"url": "/p/{id}", "shareUrl": "/p/{id}#token={token}"}}, "fields": [
            {"name": "title", "type": "text"},
            {"name": "kind", "type": "text"},
            {"name": "wo", "type": "text", "access": wo},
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
        ]})),
    )
    .await;
    // Joins back from people, one through a hidden link, one ranked by a hidden field.
    ok(
        &admin,
        "PUT",
        "/api/admin/collections/people",
        schema(json!({"schema": {"slug": "people", "access": {"read": true}, "fields": [
            {"name": "name", "type": "text"},
            {"name": "salary", "type": "number", "access": ed},
            {"name": "contact", "type": "group", "fields": [
                {"name": "email", "type": "text"},
                {"name": "phone", "type": "text", "access": ed}
            ]},
            {"name": "posts", "type": "join", "collection": "posts", "on": "author", "defaultSort": "rank"},
            {"name": "hiddenPosts", "type": "join", "collection": "posts", "on": "hiddenAuthor"}
        ]}})),
    )
    .await;
    ok(
        &admin,
        "POST",
        "/api/admin/collections",
        schema(json!({"slug": "site", "kind": "global",
            "access": {"read": true, "update": {"role": ["editor", "admin"]}}, "fields": [
            {"name": "name", "type": "text"},
            {"name": "apiKey", "type": "text", "access": ed},
            {"name": "gwo", "type": "text", "access": {"read": false, "update": true}}
        ]})),
    )
    .await;

    let me = ok(&admin, "GET", "/api/auth/me", Value::Null).await;
    let admin_id = me["user"]["id"]
        .as_str()
        .or(me["id"].as_str())
        .unwrap()
        .to_owned();
    if all {
        ok(
            &admin,
            "PATCH",
            &format!("/api/users/{admin_id}"),
            json!({"pay": 100}),
        )
        .await;
    }
    let person = |name: &str, salary: i64, phone: &str| {
        let mut p = json!({"name": name, "contact": {"email": "e@x.io"}});
        if all {
            merge(
                &mut p,
                &json!({"salary": salary, "contact": {"phone": phone}}),
            );
        }
        p
    };
    let ann = id(&ok(&admin, "POST", "/api/people", person("Ann", 100, "555")).await);
    let bob = id(&ok(&admin, "POST", "/api/people", person("Bob", 10, "111")).await);
    let site = match all {
        true => json!({"name": "Site", "apiKey": "key-one"}),
        false => json!({"name": "Site"}),
    };
    ok(&admin, "PATCH", "/api/globals/site", site).await;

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
        merge(&mut body, &values(hidden(i, &ann, &bob)));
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
    for role in ["editor", "author", "viewer", "manager"] {
        let app = app_as(&pool, &format!("{role}@example.com"), role).await;
        apps.push((role, app));
    }
    let anon = tachyon_api::router(pool.clone()).await.unwrap();
    apps.push(("anon", anon.clone()));
    for (name, owner, scopes) in KEYS {
        let holder = &apps.iter().find(|(n, _)| *n == owner).unwrap().1;
        let made = ok(
            holder,
            "POST",
            "/api/auth/keys",
            json!({"name": name, "scopes": scopes}),
        )
        .await;
        apps.push((name, with_key(anon.clone(), made["key"].as_str().unwrap())));
    }
    // A share link needs a site to preview on.
    let options = Options {
        live_preview: LivePreviewConfig {
            site_url: Some("https://site.example/".into()),
            ..LivePreviewConfig::default()
        },
        ..Options::default()
    };
    let previewing = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    let editor = common::signed_in(previewing.clone(), "editor@example.com").await;
    let minted = ok(
        &editor,
        "POST",
        &format!("/api/posts/{}/share", posts[0]),
        Value::Null,
    )
    .await;
    let share = shared(previewing, minted["token"].as_str().unwrap());

    // The Author's own post, with a hidden value the Admin set, in the trash.
    let author = &apps.iter().find(|(n, _)| *n == "author").unwrap().1;
    let trashed = id(&ok(
        author,
        "POST",
        "/api/posts",
        json!({"title": "Delta", "kind": "post"}),
    )
    .await);
    // Without the hidden fields, the Admin's save changes nothing, but is a save all the same.
    let set = match all {
        true => json!({"secret": "sone", "rank": 1}),
        false => json!({"kind": "post"}),
    };
    ok(&admin, "PATCH", &format!("/api/posts/{trashed}"), set).await;
    let versions = ok(
        &admin,
        "GET",
        &format!("/api/posts/{trashed}/versions"),
        Value::Null,
    )
    .await;
    let trashed_version = id(&versions["docs"][0]);
    ok(
        author,
        "DELETE",
        &format!("/api/posts/{trashed}"),
        Value::Null,
    )
    .await;

    let mut reaches = Vec::new();
    for (name, app) in &apps {
        for list in ["posts", "people", "users", "globals"] {
            let uri = match list {
                "globals" => "/api/globals/site".to_owned(),
                l => format!("/api/{l}"),
            };
            if get(app, &uri).await.status == 200 {
                reaches.push((*name, list));
            }
        }
    }
    assert!(reaches.contains(&("manager", "users")), "{reaches:?}");
    for who in [
        "author",
        "viewer",
        "anon",
        "manager",
        "author key posts:read",
        "viewer key *:read",
    ] {
        assert!(
            reaches.contains(&(who, "posts")),
            "{who} can't list posts: {reaches:?}"
        );
    }

    World {
        apps,
        ann,
        bob,
        admin_id,
        posts: posts.try_into().unwrap(),
        trashed,
        trashed_version,
        reaches,
        share,
    }
}

/// `app` as a share link's holder: its token as the bearer, and the header it needs.
fn shared(app: Router, token: &str) -> Router {
    with_key(app, token).layer(axum::middleware::map_request(
        |mut req: Request<Body>| async move {
            let one = HeaderValue::from_static("1");
            req.headers_mut().insert("tachyon-share", one);
            req
        },
    ))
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

/// Headers that differ from one request to the next whatever is asked.
const VOLATILE: [&str; 2] = ["date", "x-request-id"];

/// Every header of `res` but the volatile ones and `skip`, sorted, one per line.
fn headers(res: &Res, skip: &[&str]) -> String {
    let mut out: Vec<String> = (res.headers.iter())
        .filter(|(k, _)| !VOLATILE.contains(&k.as_str()) && !skip.contains(&k.as_str()))
        .map(|(k, v)| format!("{k}: {}", String::from_utf8_lossy(v.as_bytes())))
        .collect();
    out.sort();
    out.join("\n")
}

/// `res` as compared: status, body without the request ID, and headers.
fn shown(res: &Res) -> String {
    shown_but(res, &[])
}

fn shown_but(res: &Res, skip: &[&str]) -> String {
    let mut json = res.json.clone();
    if let Some(o) = json.as_object_mut() {
        o.remove("requestId");
    }
    format!("{} {json}\n{}", res.status, headers(res, skip))
}

/// `shown(res)` with the path it was asked about (dotted or in brackets), and its hidden
/// segment on its own (in backticks or brackets), replaced by `FIELD`. A segment that differs from
/// the missing path's must be the last, or the one marked in `cond`. Its length goes too:
/// the names differ in theirs.
fn named(res: &Res, path: &str, seg: &str) -> String {
    let brackets: String = path.split('.').map(|s| format!("[{s}]")).collect();
    shown_but(res, &["content-length"])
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
        ("not_equals", "2026-01-01T00:00:00Z", "2020-01-01T00:00:00Z"),
        ("gt", "2026-03-01T00:00:00Z", "2030-01-01T00:00:00Z"),
        ("gte", "2026-06-01T00:00:00Z", "2030-01-01T00:00:00Z"),
        ("lt", "2026-03-01T00:00:00Z", "2020-01-01T00:00:00Z"),
        ("lte", "2026-03-01T00:00:00Z", "2020-01-01T00:00:00Z"),
        ("in", "2026-01-01T00:00:00Z", "2020-01-01T00:00:00Z"),
        ("not_in", "2026-01-01T00:00:00Z", "2020-01-01T00:00:00Z"),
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
        if main && w.reaches(who, hidden[0]) {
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
async fn filters_on_a_hidden_field_are_refused_or_ignored(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let w = world(common::heavy(opts, connect).await).await;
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
                    &blind,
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
            &blind(ED),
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
    // A profile field hidden from a role that reaches the users list.
    let manager = ["manager"];
    for (op, a, b) in [
        ("gt", "50", "500"),
        ("equals", "100", "5"),
        ("exists", "true", "false"),
    ] {
        let at = |f: &str, v: &str| format!("/api/users?where[{f}][{op}]={v}");
        let (ha, hb, m) = (at("pay", a), at("pay", b), at(NOPE, a));
        same_for_the_blind(
            &w,
            &manager,
            [&ha, &hb],
            &m,
            ["pay", NOPE],
            ["pay", NOPE],
            true,
        )
        .await;
        admin_tells_apart(&w, &ha, &hb).await;
    }
    for at in [
        "/api/users?sort={}",
        "/api/users?sort=-{}",
        "/api/users?select[{}]=true",
    ] {
        let (h, m) = (at.replace("{}", "pay"), at.replace("{}", NOPE));
        same_for_the_blind(
            &w,
            &manager,
            [&h, &h],
            &m,
            ["pay", NOPE],
            ["pay", NOPE],
            true,
        )
        .await;
    }
    let me = format!("/api/users/{}?select[pay]=true", w.admin_id);
    assert_eq!(get(w.app("admin"), &me).await.json["pay"], 100);
    let res = get(w.app("manager"), &format!("/api/users/{}", w.admin_id)).await;
    assert_eq!(res.status, 200, "manager: {}", res.json);
    assert!(res.json.get("pay").is_none(), "manager: {}", res.json);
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

/// Two cursor values for a sort on `path`, as text, and as the field's own type where it
/// has one: a number, a date or a boolean.
fn guesses(path: &str) -> Vec<(Scalar, Scalar)> {
    let text = |v: &str| Scalar::Text(v.into());
    let mut out = vec![(text("sone"), text("zz"))];
    match path {
        "rank" | "author.salary" | "authorSalary" => {
            out.push((Scalar::Number(1.into()), Scalar::Number(9.into())));
        }
        "when" => out.push((text("2026-01-01T00:00:00Z"), text("2020-01-01T00:00:00Z"))),
        "flag" => out.push((Scalar::Bool(true), Scalar::Bool(false))),
        _ => {}
    }
    out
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
async fn sorting_on_a_hidden_field_reveals_no_order(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let w = world(common::heavy(opts, connect).await).await;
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
                &blind,
                [h, h],
                &m,
                [s.path, s.missing],
                [s.seg, NOPE],
                main,
            )
            .await;
        }
        // A cursor naming the hidden sort, whatever value it carries, is one naming nothing:
        // a text, and a value of the field's own type.
        for (va, vb) in guesses(s.path) {
            for sort in ["", "&sort=title", "&sort={key}"] {
                let c = |v: &Scalar, key: &str| {
                    let cursor = forged(v.clone(), &p1, key);
                    format!("/api/posts?after={cursor}{}", sort.replace("{key}", key))
                };
                let (a, b, m) = (c(&va, s.path), c(&vb, s.path), c(&va, s.missing));
                same_for_the_blind(
                    &w,
                    &blind,
                    [&a, &b],
                    &m,
                    [s.path, s.missing],
                    [s.seg, NOPE],
                    false,
                )
                .await;
            }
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
    let orders = async |check: bool| {
        let mut out = Vec::new();
        for (who, app) in w.apps.iter().filter(|(n, _)| *n != "admin") {
            let mut rows = Vec::new();
            for first in PAGED {
                // A key scoped to posts can't list people: that answer must hold still too.
                let one = get(app, &first.replace("limit=1", "limit=50")).await;
                if one.status != 200 {
                    rows.push(vec![shown(&one)]);
                    continue;
                }
                let pages = paged(app, who, first).await;
                if check {
                    assert_eq!(pages, ids(&one), "{who}: {first}");
                }
                rows.push(pages);
            }
            let people = get(app, "/api/people?sort=name").await;
            rows.push(match people.status.as_u16() {
                200 => joined(&people),
                _ => vec![shown(&people)],
            });
            out.push((*who, rows));
        }
        out
    };
    let before = orders(true).await;
    flip(&w).await;
    let after = orders(false).await;
    // Editors read `rank`, so their join order may follow it; everyone else's mustn't.
    for ((who, was), (_, now)) in before.iter().zip(&after) {
        let n = match blind(ED).contains(who) {
            true => was.len(),
            false => PAGED.len(),
        };
        assert_eq!(
            was[..n],
            now[..n],
            "{who}: an order followed a hidden value"
        );
    }
    // And the Admin sees the flip, so it happened.
    let admin = w.app("admin");
    let ranked = ids(&get(admin, "/api/posts?sort=rank").await);
    assert_eq!(ranked[0], w.posts[2], "the flip didn't move rank");
}

/// Every hidden value moves, and how many there are changes: Alpha and Beta lose theirs,
/// Gamma takes Alpha's with its `hiddenMany` link moved to Bob. So documents holding a
/// hidden value go from two to one, and Ann's and Bob's hidden links each from two to one.
/// Ann and Bob swap salaries and Bob loses his phone; the Admin's pay and the site's key
/// change. All published.
async fn flip(w: &World) {
    let (ann, bob) = (&w.ann, &w.bob);
    let mut gamma = hidden(0, ann, bob);
    gamma["hiddenMany"] = json!([bob]);
    for (i, next) in [hidden(2, ann, bob), hidden(2, ann, bob), gamma]
        .into_iter()
        .enumerate()
    {
        set_hidden(w, i, &next).await;
    }
    let admin = w.app("admin");
    for (p, salary, phone) in [
        (&w.ann, json!(10), json!("111")),
        (&w.bob, json!(100), Value::Null),
    ] {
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

/// The two fields hidden even from Editors move, and how many hold them: Alpha loses both,
/// Gamma takes `flag` and a new `mail`. Two hold a `mail` before, one after.
async fn flip_nobody(w: &World) {
    let none = json!({"flag": null, "mail": null});
    set_hidden(w, 0, &none).await;
    set_hidden(w, 2, &json!({"flag": true, "mail": "three@x.io"})).await;
}

/// `next` laid over post `i`'s draft, by the Admin, and published.
async fn set_hidden(w: &World, i: usize, next: &Value) {
    let admin = w.app("admin");
    let p = &w.posts[i];
    let mut doc = ok(
        admin,
        "GET",
        &format!("/api/posts/{p}?draft=true&depth=0"),
        Value::Null,
    )
    .await;
    merge(&mut doc, next);
    let body: serde_json::Map<String, Value> = (next.as_object().unwrap().keys())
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

/// Everything a caller can ask that holds a count, a page, an order or a document: lists
/// with counts, pages, cursors, formats, depths, joins and populates; each document, its
/// diff, versions, schedule, references and access report; the access summary, the users
/// list and the global.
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
        "/api/users",
        "/api/users?count=true&sort=email",
    ]
    .map(str::to_owned)
    .to_vec();
    for p in [p1, p2, p3, &w.trashed] {
        out.push(format!("/api/posts/{p}"));
        out.push(format!("/api/posts/{p}?depth=2&format=html"));
        out.push(format!("/api/posts/{p}?draft=true"));
        out.push(format!("/api/posts/{p}/access"));
        out.push(format!("/api/posts/{p}/versions"));
        out.push(format!("/api/posts/{p}/diff?from=published&to=draft"));
        out.push(format!("/api/posts/{p}/schedule"));
    }
    let (t, v) = (&w.trashed, &w.trashed_version);
    out.push(format!("/api/posts/{t}/versions/{v}"));
    out.push(format!("/api/posts/{t}/diff?from={v}&to=draft"));
    out.push(format!("/api/users/{}", w.admin_id));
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

/// The battery's answers for `who`, settled, with their headers. The length is left out:
/// the body is compared without what may move.
async fn answers(w: &World, who: &str) -> Vec<(String, String)> {
    // `spot` is hidden from signed-out callers only; everyone else may see it move.
    let drop: &[&str] = if who == "anon" { &[] } else { &["spot"] };
    let mut out = Vec::new();
    for url in battery(w) {
        let res = get(w.app(who), &url).await;
        let mut json = res.json.clone();
        settled(&mut json, drop);
        let headers = headers(&res, &["content-length"]);
        out.push((url, format!("{} {json}\n{headers}", res.status)));
    }
    out
}

/// Who no flipped value but `spot` is shown to: those `ED` hides fields from.
fn flip_blind() -> Vec<&'static str> {
    blind(ED)
}

/// Those blind only to the two fields no one but an Admin reads.
const EDITORS: [&str; 2] = ["editor", "editor key *:write"];

/// What a share link's holder reads: the draft it shares, as it may ask for it.
fn shared_reads(w: &World) -> Vec<String> {
    let p = &w.posts[0];
    ["", "?draft=true", "?depth=0", "?draft=true&depth=2"]
        .map(|q| format!("/api/posts/{p}{q}"))
        .to_vec()
}

async fn shared_answers(w: &World) -> Vec<String> {
    let mut out = Vec::new();
    for url in shared_reads(w) {
        let res = get(&w.share, &url).await;
        assert_eq!(res.status, 200, "share link: {url}: {}", res.json);
        let mut json = res.json.clone();
        settled(&mut json, &["spot"]);
        out.push(format!(
            "{url}: {json}\n{}",
            headers(&res, &["content-length"])
        ));
    }
    out
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn counts_dont_change_with_a_hidden_filter(opts: PgPoolOptions, connect: PgConnectOptions) {
    let w = world(common::heavy(opts, connect).await).await;
    let mut before = Vec::new();
    for who in flip_blind() {
        before.push(answers(&w, who).await);
    }
    // The battery must reach data, or it compares refusals.
    for who in ["viewer", "viewer key *:read", "author key posts:read"] {
        let i = flip_blind().iter().position(|n| *n == who).unwrap();
        let served = before[i]
            .iter()
            .filter(|(_, a)| a.starts_with("200"))
            .count();
        assert!(served > 25, "only {served} of {who}'s answers were 200");
    }
    let admin_before = answers(&w, "admin").await;

    // Editors first: a flip of what only an Admin reads. Their `/versions` lists show a
    // new save by the Admin (A24: who saved, and when).
    let mut editors = Vec::new();
    for who in EDITORS {
        editors.push(answers(&w, who).await);
    }
    let share_before = shared_answers(&w).await;
    flip_nobody(&w).await;
    // A share link reads with its minter's field rules (the Editor's), and asks nothing else.
    assert_eq!(
        share_before,
        shared_answers(&w).await,
        "share link: a read changed with only hidden values"
    );
    for (who, was) in EDITORS.iter().zip(&editors) {
        let now = answers(&w, who).await;
        for ((url, a), (_, b)) in was.iter().zip(&now) {
            if !url.ends_with("/versions") {
                assert_eq!(a, b, "{who}: {url} changed with only hidden values");
            }
        }
    }

    flip(&w).await;
    for (i, who) in flip_blind().iter().enumerate() {
        let after = answers(&w, who).await;
        for ((url, a), (_, b)) in before[i].iter().zip(&after) {
            assert_eq!(a, b, "{who}: {url} changed with only hidden values");
        }
    }
    let p = &w.posts[0];
    for q in [
        "select[secret]=true",
        "select[nope]=true",
        "where[secret][equals]=sone",
        "where[nope][equals]=sone",
        "populate[people][salary]=true",
        "sort=secret",
    ] {
        let res = get(&w.share, &format!("/api/posts/{p}?{q}")).await;
        assert_eq!(res.status, 404, "share link: ?{q}: {}", res.json);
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
    for who in flip_blind()
        .into_iter()
        .filter(|n| w.reaches(n, "/api/posts"))
    {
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

/// `texts` with each UUID and each time replaced by the order it first appears in, so two
/// transcripts compare by which values repeat (a time that didn't move, an ID seen before),
/// not by what they are.
fn norm(texts: &[String]) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    let mut at = |tok: &str| match seen.iter().position(|s| s == tok) {
        Some(n) => n,
        None => {
            seen.push(tok.to_owned());
            seen.len() - 1
        }
    };
    texts
        .iter()
        .map(|t| {
            let mut out = String::new();
            let mut i = 0;
            while i < t.len() {
                if let Some(len) = token(&t[i..]) {
                    out.push_str(&format!("<{}>", at(&t[i..i + len])));
                    i += len;
                } else {
                    let c = t[i..].chars().next().unwrap();
                    out.push(c);
                    i += c.len_utf8();
                }
            }
            out
        })
        .collect()
}

/// The length of the UUID or RFC 3339 time `s` starts with, if it does.
fn token(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    if b.len() >= 36
        && s.is_char_boundary(36)
        && b[8] == b'-'
        && uuid::Uuid::try_parse(&s[..36]).is_ok()
    {
        return Some(36);
    }
    let digits =
        |r: std::ops::Range<usize>| b.get(r).is_some_and(|d| d.iter().all(u8::is_ascii_digit));
    if digits(0..4)
        && b.get(4) == Some(&b'-')
        && digits(5..7)
        && b.get(10) == Some(&b'T')
        && digits(11..13)
    {
        let end = s
            .find(|c: char| !(c.is_ascii_digit() || "-:T.Z+".contains(c)))
            .unwrap_or(s.len());
        return Some(end);
    }
    None
}

/// `value` with every cursor read out, so its IDs can be put in order like any other.
fn decursor(value: &mut Value) {
    match value {
        Value::Object(o) => {
            for (k, v) in o.iter_mut() {
                match (k.as_str(), v.as_str()) {
                    ("nextCursor" | "prevCursor", Some(c)) => *v = decoded(c).into(),
                    _ => decursor(v),
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(decursor),
        _ => {}
    }
}

/// What a join through a hidden link shows a caller blind to it: there, but empty, where
/// without the field it isn't there at all. The same whatever the link holds (the flip
/// pins that), so it tells nothing; the battery's question that names it is left out.
const ONLY_WITH_THE_FIELD: [&str; 1] = ["hiddenPosts"];

/// Access report entries that are there only with the hidden fields, each the same
/// whatever the hidden fields hold (the flip pins that), so they tell the schema, never a
/// value: the two virtuals through a hidden path have no rule of their own, so they're
/// named (their values never are); `wo` is named to those who may write it; and a list or
/// block type holding a field the caller can't write is locked for them in the collection's
/// report (`update: false`, `lockedBlocks`), which a document's report settles (A26).
const REPORTED: [&str; 3] = ["authorSalary", "hiddenName", "wo"];
const LOCKED: [&str; 4] = ["layout", "layout.heading", "rows", "rows.label"];

/// `value`, an access report, without the entries `REPORTED` and `LOCKED` name.
fn unreported(value: &mut Value) {
    match value {
        Value::Object(o) => {
            if let Some(Value::Object(fields)) = o.get_mut("fields") {
                for f in REPORTED {
                    fields.remove(f);
                }
                for f in LOCKED {
                    if let Some(Value::Object(f)) = fields.get_mut(f) {
                        f.remove("update");
                        f.remove("lockedBlocks");
                    }
                }
            }
            o.values_mut().for_each(unreported);
        }
        Value::Array(a) => a.iter_mut().for_each(unreported),
        _ => {}
    }
}

/// The battery as `who` sees it, normalized, the requests naming a hidden join left out.
async fn seen(w: &World, who: &str) -> Vec<(String, String)> {
    let mut urls = Vec::new();
    let mut texts = Vec::new();
    for url in battery(w) {
        if ONLY_WITH_THE_FIELD.iter().any(|f| url.contains(f)) {
            continue;
        }
        let res = get(w.app(who), &url).await;
        let mut json = res.json.clone();
        settled(&mut json, &ONLY_WITH_THE_FIELD);
        decursor(&mut json);
        if url.contains("access") {
            unreported(&mut json);
        }
        texts.push(format!(
            "{} {json}\n{}",
            res.status,
            headers(&res, &["content-length"])
        ));
        urls.push(url);
    }
    // The URL's IDs are put in order first, as a caller would meet them.
    let mut all: Vec<String> = urls.clone();
    all.extend(texts);
    let n = urls.len();
    let normed = norm(&all);
    (normed[..n].iter().cloned())
        .zip(normed[n..].iter().cloned())
        .collect()
}

/// A hidden field is one that isn't there: every answer a blind caller gets equals the
/// answer in a world whose schemas don't have it, the same documents and visible values in
/// the same order. Built in a second database beside the test's.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_blind_caller_sees_the_world_without_the_hidden_fields(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let pool = common::heavy(opts.clone(), connect.clone()).await;
    let name = format!("oracles_absent_{}", std::process::id());
    let ddl = |sql: String| sqlx::query(sqlx::AssertSqlSafe(sql));
    ddl(format!("DROP DATABASE IF EXISTS {name}"))
        .execute(&pool)
        .await
        .unwrap();
    ddl(format!("CREATE DATABASE {name}"))
        .execute(&pool)
        .await
        .unwrap();
    let other = common::heavy(opts, connect.database(&name)).await;
    tachyon_db::MIGRATOR.run(&other).await.unwrap();
    let here = world(pool.clone()).await;
    let there = world_of(other.clone(), Fields::Absent).await;
    // The signed-out caller reads `spot` in neither world.
    let mut checked = 0;
    for who in flip_blind() {
        let (a, b) = (seen(&here, who).await, seen(&there, who).await);
        assert_eq!(a.len(), b.len());
        for ((url, x), (_, y)) in a.iter().zip(&b) {
            assert_eq!(
                x, y,
                "{who}: {url} differs from the world without the hidden fields"
            );
            checked += 1;
        }
    }
    assert!(checked > 500, "only {checked} answers compared");
    other.close().await;
    ddl(format!("DROP DATABASE {name} WITH (FORCE)"))
        .execute(&pool)
        .await
        .unwrap();
}

/// One request of a write transcript: method, URI (`{id}` is the twin's), body.
type Step = (&'static str, &'static str, Value);

/// `steps` sent by `who` on the document `id`, answers and headers normalized together
/// (`norm`), so a time that didn't move shows as one seen before. A `{v}` in a URI is the
/// ID of the document's newest version, read by the caller just before.
async fn transcript(w: &World, who: &str, base: &str, id: &str, steps: &[Step]) -> Vec<String> {
    let app = w.app(who);
    let mut out = Vec::new();
    for (method, uri, body) in steps {
        let mut uri = uri.replace("{base}", base).replace("{id}", id);
        if uri.contains("{v}") {
            let list = get(app, &format!("{base}/{id}/versions")).await;
            uri = uri.replace("{v}", list.json["docs"][0]["id"].as_str().unwrap_or("none"));
        }
        let body = match body {
            Value::Null => None,
            b => Some(b.to_string().replace("{id}", id)),
        };
        let res = send(app, method, &uri, body.as_deref()).await;
        out.push(format!(
            "{method} {uri} -> {}",
            shown_but(&res, &["content-length"])
        ));
    }
    norm(&out)
}

/// Asserts `who`'s transcript of `steps` is the same on each twin.
async fn twins_alike(w: &World, who: &str, base: &str, twins: &[&str], what: &str, steps: &[Step]) {
    let first = transcript(w, who, base, twins[0], steps).await;
    for twin in &twins[1..] {
        let other = transcript(w, who, base, twin, steps).await;
        for (a, b) in first.iter().zip(&other) {
            assert_eq!(a, b, "{who}: {what}: twins answered apart");
        }
        assert_eq!(first.len(), other.len());
    }
}

/// An Author's post, `title` "Twin", saved once more by the Admin with `hidden`, or with
/// nothing new when it's empty, so every twin has the same saves; published when `live`.
async fn twin(w: &World, owner: &str, hidden: Value, live: bool) -> String {
    let admin = w.app("admin");
    let made = ok(
        w.app(owner),
        "POST",
        "/api/posts",
        json!({"title": "Twin", "kind": "post"}),
    )
    .await;
    let p = id(&made);
    let set = match hidden.as_object().is_some_and(|o| !o.is_empty()) {
        true => hidden,
        false => json!({"kind": "post"}),
    };
    ok(admin, "PATCH", &format!("/api/posts/{p}"), set).await;
    if live {
        ok(
            admin,
            "POST",
            &format!("/api/posts/{p}/publish"),
            Value::Null,
        )
        .await;
    }
    p
}

/// A write never tells a caller something about a field they can't read: twins that differ
/// only there answer every write alike (`skipUnchanged`, publish, `onlyFields`, unpublish,
/// schedule, restore, trash, delete and batch publish), and a write naming a hidden field
/// is the one naming a missing field.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn writes_dont_confirm_a_hidden_value(opts: PgPoolOptions, connect: PgConnectOptions) {
    let pool = common::heavy(opts, connect).await;
    let mut w = world(pool.clone()).await;
    let posts = "/api/posts";
    // A custom role that changes any document and reads no ruled field: `scribe` is in no
    // field's role list, so it writes `wo` blind, as the Author does, and every hidden field
    // is hidden from it.
    ok(
        w.app("admin"),
        "POST",
        "/api/admin/roles",
        json!({"slug": "scribe", "name": "Scribe",
            "abilities": {"content": "all", "schemas": false, "users": false}}),
    )
    .await;
    let scribe = app_as(&pool, "scribe@example.com", "scribe").await;
    w.apps.push(("scribe", scribe));

    // `skipUnchanged` on a field the Author writes but can't read: a right guess saves like
    // a wrong one (documents.rs, `reads_all` in `update`).
    let right = twin(&w, "author", json!({"wo": "right"}), false).await;
    let wrong = twin(&w, "author", json!({"wo": "wrong"}), false).await;
    let guess: &[Step] = &[
        ("GET", "{base}/{id}?draft=true", Value::Null),
        (
            "PATCH",
            "{base}/{id}?skipUnchanged=true",
            json!({"wo": "right"}),
        ),
        ("GET", "{base}/{id}?draft=true", Value::Null),
        (
            "PATCH",
            "{base}/{id}?skipUnchanged=true",
            json!({"title": "Twin", "wo": "right"}),
        ),
        ("GET", "{base}/{id}/versions", Value::Null),
    ];
    for who in ["author", "author key posts:write", "scribe"] {
        twins_alike(
            &w,
            who,
            posts,
            &[&right, &wrong],
            "skipUnchanged on a write-only field",
            guess,
        )
        .await;
    }

    // Naming a field they can't read is naming one that isn't there, in a PATCH and a POST.
    for (who, field) in [
        ("author", "secret"),
        ("author", "priv"),
        ("editor", "flag"),
        ("author key posts:write", "secret"),
        ("scribe", "secret"),
        ("scribe", "flag"),
    ] {
        let app = w.app(who);
        for (method, uri) in [
            ("PATCH", format!("{posts}/{right}")),
            ("POST", posts.to_owned()),
        ] {
            let send_as = async |f: &str| {
                send(
                    app,
                    method,
                    &uri,
                    Some(&json!({"title": "T", f: "x"}).to_string()),
                )
                .await
            };
            let (h, m) = (send_as(field).await, send_as(NOPE).await);
            assert_eq!(h.status, 422, "{who}: {method} {field}: {}", h.json);
            assert_eq!(
                named(&h, field, field),
                named(&m, NOPE, NOPE),
                "{who}: {method} naming {field}"
            );
        }
    }

    // A publish with `skipUnchanged` by a caller blind to a field never skips, so a draft
    // whose only change is hidden publishes like one with none (versions.rs, `reads_whole`).
    let mut held = Vec::new();
    for change in [
        json!({}),
        json!({"flag": false}),
        json!({"mail": "z@x.io", "flag": false}),
    ] {
        let p = twin(
            &w,
            "author",
            json!({"flag": true, "mail": "one@x.io"}),
            true,
        )
        .await;
        let set = match change.as_object().unwrap().is_empty() {
            true => json!({"kind": "post"}),
            false => change,
        };
        ok(w.app("admin"), "PATCH", &format!("{posts}/{p}"), set).await;
        held.push(p);
    }
    let held: Vec<&str> = held.iter().map(String::as_str).collect();
    let skip: &[Step] = &[
        ("GET", "{base}/{id}?draft=true", Value::Null),
        ("GET", "{base}/{id}", Value::Null),
        (
            "POST",
            "{base}/{id}/publish",
            json!({"skipUnchanged": true}),
        ),
        ("GET", "{base}/{id}", Value::Null),
    ];
    twins_alike(
        &w,
        "editor",
        posts,
        &held,
        "publish with skipUnchanged",
        skip,
    )
    .await;

    // `onlyFields`: however many hidden fields changed, and whichever are named, the refusal
    // is the same; beside a readable change, the same as with none (versions.rs, `outside`).
    let mut drafts = Vec::new();
    for change in [
        json!({"flag": false}),
        json!({"mail": "z@x.io"}),
        json!({"flag": false, "mail": "z@x.io"}),
    ] {
        let p = twin(
            &w,
            "author",
            json!({"flag": true, "mail": "one@x.io"}),
            true,
        )
        .await;
        ok(w.app("admin"), "PATCH", &format!("{posts}/{p}"), change).await;
        drafts.push(p);
    }
    let drafts: Vec<&str> = drafts.iter().map(String::as_str).collect();
    let only: &[Step] = &[
        (
            "POST",
            "{base}/{id}/publish",
            json!({"onlyFields": ["title"]}),
        ),
        (
            "POST",
            "{base}/{id}/publish",
            json!({"onlyFields": ["title", "flag"]}),
        ),
        (
            "POST",
            "{base}/{id}/publish",
            json!({"onlyFields": ["title", "mail", "flag"]}),
        ),
        (
            "POST",
            "{base}/{id}/publish",
            json!({"onlyFields": ["title", "nope"]}),
        ),
        (
            "POST",
            "/api/publish-batch",
            json!({"documents": [{"collection": "posts", "id": "{id}", "onlyFields": ["title"]}]}),
        ),
        ("GET", "{base}/{id}", Value::Null),
    ];
    twins_alike(
        &w,
        "editor",
        posts,
        &drafts,
        "publish with onlyFields",
        only,
    )
    .await;
    let mut beside = Vec::new();
    for change in [
        json!({}),
        json!({"flag": false}),
        json!({"flag": false, "mail": "z@x.io"}),
    ] {
        let p = twin(
            &w,
            "author",
            json!({"flag": true, "mail": "one@x.io"}),
            true,
        )
        .await;
        let mut set = json!({"kind": "note"});
        merge(&mut set, &change);
        ok(w.app("admin"), "PATCH", &format!("{posts}/{p}"), set).await;
        beside.push(p);
    }
    let beside: Vec<&str> = beside.iter().map(String::as_str).collect();
    twins_alike(
        &w,
        "editor",
        posts,
        &beside,
        "onlyFields beside a readable change",
        only,
    )
    .await;

    // Everything else a document's owner does to it, on twins that differ in every hidden
    // value; and an Editor's, on twins that differ in what Editors can't read.
    // Rows and blocks are left out (a hidden value in a new row would add the row), and so
    // is `spot`, which the Author reads. A group written at all shows as `{}`, whatever
    // its hidden subfields hold, so the bare twin's groups are written empty.
    let mut every = hidden(0, &w.ann, &w.bob);
    every
        .as_object_mut()
        .unwrap()
        .retain(|k, _| !["rows", "layout", "spot"].contains(&k.as_str()));
    let full = twin(&w, "author", every, true).await;
    let groups = json!({"meta": {}, "seo": {}, "deep": {"inner": {}}});
    let bare = twin(&w, "author", groups, true).await;
    let flagged = twin(
        &w,
        "author",
        json!({"flag": true, "mail": "one@x.io"}),
        true,
    )
    .await;
    let plain = twin(&w, "author", json!({}), true).await;
    let life: &[Step] = &[
        ("GET", "{base}/{id}?draft=true", Value::Null),
        (
            "POST",
            "{base}/{id}/publish",
            json!({"skipUnchanged": true}),
        ),
        ("POST", "{base}/{id}/unpublish", Value::Null),
        (
            "PUT",
            "{base}/{id}/schedule",
            json!({"publishAt": "2099-01-01T00:00:00Z"}),
        ),
        ("GET", "{base}/{id}/schedule", Value::Null),
        ("DELETE", "{base}/{id}/schedule", Value::Null),
        ("PATCH", "{base}/{id}", json!({"title": "Twin 2"})),
        ("GET", "{base}/{id}/versions", Value::Null),
        (
            "GET",
            "{base}/{id}/diff?from=published&to=draft",
            Value::Null,
        ),
        ("POST", "{base}/{id}/versions/{v}/restore", Value::Null),
        (
            "POST",
            "/api/publish-batch",
            json!({"documents": [{"collection": "posts", "id": "{id}"}]}),
        ),
        ("GET", "{base}/{id}/references", Value::Null),
        ("GET", "{base}/{id}/access", Value::Null),
        ("DELETE", "{base}/{id}", Value::Null),
        ("GET", "{base}/trash?where[id][equals]={id}", Value::Null),
        ("POST", "{base}/trash/{id}/restore", Value::Null),
        ("GET", "{base}/{id}?draft=true", Value::Null),
    ];
    for who in ["author", "author key posts:write", "scribe"] {
        twins_alike(&w, who, posts, &[&full, &bare], "a document's life", life).await;
    }
    twins_alike(
        &w,
        "editor",
        posts,
        &[&flagged, &plain],
        "a document's life",
        life,
    )
    .await;

    // A delete refused for links: `linked`, and nothing about how many or where, though one
    // link is hidden from them and two are (A25: the bit itself is accepted).
    let admin = w.app("admin");
    let mut linked = Vec::new();
    for n in 0..3 {
        let person = id(&ok(
            w.app("author"),
            "POST",
            "/api/people",
            json!({"name": "Twin"}),
        )
        .await);
        for i in 0..n {
            let field = ["hiddenAuthor", "hiddenMany"][i];
            let value = if i == 0 {
                json!(person)
            } else {
                json!([person])
            };
            ok(admin, "POST", posts, json!({"title": "Link", field: value})).await;
        }
        linked.push(person);
    }
    let gone = send(
        w.app("author"),
        "DELETE",
        &format!("/api/people/{}", linked[0]),
        None,
    )
    .await;
    assert_eq!(
        gone.status, 204,
        "author: an unlinked delete: {}",
        gone.json
    );
    let back = format!("/api/people/trash/{}/restore", linked[0]);
    assert_eq!(send(w.app("author"), "POST", &back, None).await.status, 200);
    let delete: &[Step] = &[
        ("DELETE", "{base}/{id}", Value::Null),
        ("GET", "{base}/{id}/references", Value::Null),
        ("GET", "{base}/{id}", Value::Null),
    ];
    let twins: Vec<&str> = linked[1..].iter().map(String::as_str).collect();
    twins_alike(
        &w,
        "author",
        "/api/people",
        &twins,
        "a delete refused for hidden links",
        delete,
    )
    .await;
    let refused = send(
        w.app("author"),
        "DELETE",
        &format!("/api/people/{}", linked[1]),
        None,
    )
    .await;
    assert_eq!(refused.status, 409, "{}", refused.json);
    assert_eq!(refused.json["code"], "linked", "{}", refused.json);

    // A global: a right guess at a field the Editor writes but can't read saves like a
    // wrong one (globals.rs).
    let site = "/api/globals/site";
    let editor = w.app("editor");
    for guess in ["right", "wrong"] {
        ok(admin, "PATCH", site, json!({"gwo": "right"})).await;
        let was = ok(editor, "GET", site, Value::Null).await;
        let now = ok(
            editor,
            "PATCH",
            &format!("{site}?skipUnchanged=true"),
            json!({"gwo": guess}),
        )
        .await;
        assert_ne!(
            was["updatedAt"], now["updatedAt"],
            "editor: a {guess} guess at gwo skipped"
        );
        let (mut was, mut now) = (was, now);
        settled(&mut was, &[]);
        settled(&mut now, &[]);
        assert_eq!(was, now, "editor: a {guess} guess at gwo");
    }
}

/// Who the timestamps are read as.
const STAMPED: [&str; 3] = ["author", "viewer", "anon"];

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
async fn a_hidden_only_change_moves_only_updated_at(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let w = world(common::heavy(opts, connect).await).await;
    let admin = w.app("admin");
    let mut before = Vec::new();
    for who in STAMPED {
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
    for (i, who) in STAMPED.iter().enumerate() {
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
    for (i, who) in STAMPED.iter().enumerate() {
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
async fn selecting_or_populating_a_hidden_field_is_refused_like_a_missing_one(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let w = world(common::heavy(opts, connect).await).await;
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
            same_for_the_blind(&w, &blind, [h, h], &m, [path, missing], [seg, NOPE], i < 4).await;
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
                &blind(ED),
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
        &blind(ED),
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
