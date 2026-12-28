//! The matrix's ruled world (Fable review I1, I2, M4, M5): collections and a global with
//! rules of every kind the product has (a filter, roles, drafts by role, own-only, signed
//! in only, a restricted collection linked into and joined back, a public form, a
//! drafts-off collection, an upload collection), and every Content and Global row of the
//! route table run against their documents.
//!
//! The oracle is each principal's own `GET` of each document, published and draft, which
//! `rules_decide_what_each_principal_reads` proves against the rules independently. From
//! it, with no expectation table:
//!
//! - **Can't `GET` it, can't reach it anywhere.** A document the caller can read in neither
//!   copy gets no 2xx from any row: versions, diff, restore, references, access reports,
//!   share, preview, trash, publish. A document whose draft they can't read takes no write.
//!   The one exception is the README's: a `publish` key publishes with its owner's rights.
//! - **No value of an unread document, anywhere.** Every document value is a canary; any
//!   answer (success or refusal) that holds one the caller's own `GET`s never showed them
//!   fails, by substring on the raw body.
//! - **Lists show and count exactly what the caller reads.** The published list, the
//!   `draft=true` list, the trash and the access report show exactly (the trash: only) the
//!   documents the caller can `GET`, every `totalDocs` equals the documents shown when
//!   `hasNextPage` is false, and no `id` or join anywhere names a document they can't read.
//! - **What they can read, they act on by exactly their rights** (Fable re-review N1): a
//!   table read off the schemas (`holds`) says who reads each document's history, changes
//!   it, deletes it, and finds, restores and purges it in the trash, and every list,
//!   `where` included, and every trash empty follows it.

#![allow(dead_code)] // only the matrix uses it

use std::collections::{HashMap, HashSet};

use axum::http::Method;
use serde_json::{Value, json};
use tachyon_api::{Need, RouteInfo, route_table};

use crate::needs::Made;
use crate::principals::{self, Act, Answer, Area, Grant, P, World, area, cookie};

/// A document of the ruled world, or its global.
#[derive(Clone, Debug)]
pub struct Doc {
    /// Its collection's slug, or the global's.
    pub collection: String,
    pub id: String,
    pub global: bool,
    /// Whether its collection keeps drafts.
    pub drafts: bool,
    pub version: Option<String>,
    pub share: Option<String>,
    pub filename: Option<String>,
    /// Trashed, with the live document made exactly like it (same writer, same audience,
    /// never published): every caller could read it as they read that one.
    pub twin: Option<usize>,
    /// The values only this document holds.
    pub canaries: Vec<String>,
    /// The account that wrote it (`admin`, `author` or `author2`), and its `audience`.
    pub writer: &'static str,
    pub audience: String,
    /// What it links to, (field, document), that a `where` names (`lists`).
    pub links: Vec<(&'static str, usize)>,
}

pub struct Ruled {
    pub docs: Vec<Doc>,
    /// The non-global collections, each listed.
    pub collections: Vec<&'static str>,
    n: usize,
}

const ADMINS: &str = r#"{"role": ["admin"]}"#;
const EDITORS: &str = r#"{"role": ["editor", "admin"]}"#;
/// The collections with drafts, `rowner` first: `rfilter` links to it.
const DRAFTS: [&str; 4] = ["rowner", "rfilter", "rroles", "rsigned"];
/// What a write rule that is a filter lets through (`rsigned`'s `update` and `delete`).
const PUBLIC: &str = r#"{"audience": {"equals": "public"}}"#;

fn rule(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn fields(extra: &[Value]) -> Value {
    let mut all = vec![
        json!({"name": "title", "type": "text"}),
        json!({"name": "audience", "type": "text"}),
        json!({"name": "note", "type": "text"}),
    ];
    all.extend_from_slice(extra);
    Value::Array(all)
}

impl Ruled {
    fn canary(&mut self) -> String {
        self.n += 1;
        format!("zq{:03}x", self.n)
    }

    /// A document of `c` written by the browser holding `writer`, the account `who`:
    /// published (by the Admin) and then given a new draft, or a draft only, edited once so
    /// it has a version. Its share link is the Admin's.
    async fn doc(
        &mut self,
        world: &World,
        c: &str,
        (who, writer): (&'static str, &str),
        audience: &str,
        publish: bool,
        extra: Value,
    ) -> usize {
        let site = &world.site;
        let first = self.canary();
        let mut body = json!({"title": first, "audience": audience});
        if let Value::Object(more) = extra {
            body.as_object_mut().unwrap().extend(more);
        }
        let at = format!("/api/{c}");
        let id = site.id_as(writer, Method::POST, &at, body).await;
        let doc = format!("{at}/{id}");
        let mut canaries = vec![first];
        let drafts = DRAFTS.contains(&c) || c == "rhist";
        if publish {
            site.ok(Method::POST, &format!("{doc}/publish"), Value::Null)
                .await;
            let draft = self.canary();
            let edit = json!({ "title": draft });
            site.ok_as(writer, Method::PATCH, &doc, edit).await;
            canaries.push(draft);
        } else {
            let edit = json!({"note": "edited"});
            site.ok_as(writer, Method::PATCH, &doc, edit).await;
        }
        // Collections that keep no versions answer a 400 here: no version to name.
        let (_, versions) = site
            .send(
                &Method::GET,
                &format!("{doc}/versions"),
                None,
                Some(&site.admin),
            )
            .await;
        let admin = world.ids["admin"];
        self.docs.push(Doc {
            collection: c.to_owned(),
            share: Some(world.share(admin, c, Some(&id)).await),
            id,
            global: false,
            drafts,
            version: versions["docs"][0]["id"].as_str().map(str::to_owned),
            filename: None,
            twin: None,
            canaries,
            writer: who,
            audience: audience.to_owned(),
            links: vec![],
        });
        self.docs.len() - 1
    }

    /// A twin of `twin` (made as it was: by `writer`, for `audience`, never published),
    /// trashed by its writer.
    async fn trashed(
        &mut self,
        world: &World,
        c: &str,
        (who, writer): (&'static str, &str),
        audience: &str,
        twin: usize,
    ) {
        let i = self
            .doc(world, c, (who, writer), audience, false, json!({}))
            .await;
        let at = format!("/api/{c}/{}", self.docs[i].id);
        let (status, json) = world
            .site
            .send(&Method::DELETE, &at, None, Some(writer))
            .await;
        assert_eq!(status, 204, "trash {at}: {json}");
        self.docs[i].twin = Some(twin);
    }
}

/// The ruled world, made in `world` by the Admin and the Authors.
pub async fn ruled(world: &World) -> Ruled {
    let site = &world.site;
    let preview = json!({"preview": {"url": "/p/{id}", "shareUrl": "/p/{id}"},
                         "livePreview": {"url": "/p/{id}"}});
    let drafts = json!({"drafts": true});
    let public_or_admin = json!({"or": [{"role": ["admin"]}, {"audience": {"equals": "public"}}]});
    let rowner = json!({"slug": "rowner", "versions": drafts, "admin": preview,
                        "fields": fields(&[])});
    let schemas = [
        // Only the Admin reads it: linked into from `rfilter`.
        json!({"slug": "rvault", "fields": fields(&[]), "access": {"read": rule(ADMINS)}}),
        // The role defaults: an Author's own-only rights.
        rowner.clone(),
        // A filter that hides staff documents from all but the Admin, drafts and every
        // write by role; links into `rvault` and `rowner`, and to itself.
        json!({"slug": "rfilter", "versions": drafts, "admin": preview,
               "fields": fields(&[
                   json!({"name": "link", "type": "relationship", "relationTo": "rvault"}),
                   json!({"name": "own", "type": "relationship", "relationTo": "rowner"}),
                   json!({"name": "peer", "type": "relationship", "relationTo": "rfilter"}),
               ]),
               "access": {"read": public_or_admin, "readDrafts": rule(EDITORS),
                          "update": rule(EDITORS), "delete": rule(EDITORS),
                          "publish": rule(EDITORS)}}),
        // Anyone reads what's published; drafts, history and every write the Admin's.
        json!({"slug": "rroles", "versions": drafts, "admin": preview, "fields": fields(&[]),
               "access": {"readDrafts": rule(ADMINS), "readVersions": rule(ADMINS),
                          "update": rule(ADMINS), "delete": rule(ADMINS),
                          "publish": rule(ADMINS)}}),
        // Signed in only; only public documents are changed or deleted, a write rule that
        // is a filter (Fable re-review N1).
        json!({"slug": "rsigned", "versions": drafts, "admin": preview, "fields": fields(&[]),
               "access": {"read": {"signedIn": true}, "update": rule(PUBLIC),
                          "delete": rule(PUBLIC)}}),
        // History wider than drafts: an Editor reads the published versions, never the
        // draft ones (Fable re-review N6).
        json!({"slug": "rhist", "versions": drafts, "fields": fields(&[]),
               "access": {"readDrafts": rule(ADMINS), "readVersions": rule(EDITORS)}}),
        // Drafts off, versions on: a write is live at once (M4).
        json!({"slug": "rplain", "versions": {"maxVersions": 10}, "fields": fields(&[]),
               "access": {"read": public_or_admin}}),
        // A public form: anyone sends, only the Admin reads. `create: true` wouldn't do:
        // a rule opens writes to visitors only when it names them
        // (`rules.rs::public_create_rule_lets_visitors_post`).
        json!({"slug": "rform", "fields": fields(&[]),
               "access": {"create": {"or": [{"signedIn": true}, {"signedIn": false}]},
                          "read": rule(ADMINS)}}),
        json!({"slug": "rfiles", "upload": true, "fields": [],
               "access": {"read": {"signedIn": true}}}),
        // A global Editors read; its drafts, history and writes the Admin's.
        json!({"slug": "rglobal", "kind": "global", "versions": drafts, "admin": preview,
               "fields": fields(&[]),
               "access": {"read": rule(EDITORS), "readDrafts": rule(ADMINS),
                          "readVersions": rule(ADMINS), "update": rule(ADMINS),
                          "publish": rule(ADMINS)}}),
    ];
    for schema in schemas {
        site.ok(Method::POST, "/api/admin/collections", schema)
            .await;
    }
    // `rowner` joins back the `rfilter` documents that link to it, now that it exists.
    let mut joined = rowner;
    joined["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "refs", "type": "join", "collection": "rfilter", "on": "own"}));
    site.ok(
        Method::PUT,
        "/api/admin/collections/rowner",
        json!({ "schema": joined }),
    )
    .await;

    let mut r = Ruled {
        docs: Vec::new(),
        collections: vec![
            "rvault", "rowner", "rfilter", "rroles", "rsigned", "rhist", "rplain", "rform",
            "rfiles",
        ],
        n: 0,
    };
    let admin = ("admin", site.admin.as_str());
    let vault = r
        .doc(world, "rvault", admin, "public", false, json!({}))
        .await;
    let vault_at = vault;
    let vault = r.docs[vault].id.clone();
    let mut target = None;
    for c in DRAFTS {
        let writers = match c {
            "rowner" => vec!["author", "author2"],
            _ => vec!["admin"],
        };
        for name in writers {
            let browser = cookie(&world.session(world.ids[name]).await.1);
            let writer = (name, browser.as_str());
            let links = match (c, &target) {
                ("rfilter", Some(own)) => json!({"link": vault, "own": own}),
                _ => json!({}),
            };
            let pubd = r.doc(world, c, writer, "public", true, links.clone()).await;
            let hid = r.doc(world, c, writer, "staff", true, links).await;
            if c == "rowner" && target.is_none() {
                target = Some(r.docs[hid - 1].id.clone());
            }
            if c == "rfilter" {
                r.docs[pubd].links.push(("link", vault_at));
                r.docs[hid].links.push(("link", vault_at));
                // A public document linking to the staff one, which the filter hides.
                let peer = json!({ "peer": r.docs[hid].id });
                let i = r.doc(world, c, writer, "public", true, peer).await;
                r.docs[i].links.push(("peer", hid));
            }
            let drf = r.doc(world, c, writer, "public", false, json!({})).await;
            let hdrf = r.doc(world, c, writer, "staff", false, json!({})).await;
            r.trashed(world, c, writer, "public", drf).await;
            r.trashed(world, c, writer, "staff", hdrf).await;
        }
    }
    r.doc(world, "rhist", admin, "public", true, json!({}))
        .await;
    let public = r
        .doc(world, "rplain", admin, "public", false, json!({}))
        .await;
    let staff = r
        .doc(world, "rplain", admin, "staff", false, json!({}))
        .await;
    r.trashed(world, "rplain", admin, "public", public).await;
    r.trashed(world, "rplain", admin, "staff", staff).await;
    r.doc(world, "rform", admin, "public", false, json!({}))
        .await;

    let res = crate::common::upload(
        &site.signed_in(),
        "POST",
        "/api/rfiles",
        Some(&crate::common::png(2, 2)),
        "cat.png",
        None,
    )
    .await;
    assert!(res.status.is_success(), "upload: {}", res.json);
    let id = (res.json["id"].as_str())
        .or(res.json["doc"]["id"].as_str())
        .unwrap()
        .to_owned();
    r.docs.push(Doc {
        collection: "rfiles".into(),
        share: Some(world.share(world.ids["admin"], "rfiles", Some(&id)).await),
        id,
        global: false,
        drafts: false,
        version: None,
        filename: res.json["filename"].as_str().map(str::to_owned),
        twin: None,
        canaries: vec![],
        writer: "admin",
        audience: String::new(),
        links: vec![],
    });

    let (first, draft) = (r.canary(), r.canary());
    let at = "/api/globals/rglobal";
    site.ok(Method::PATCH, at, json!({ "title": first })).await;
    site.ok(Method::POST, &format!("{at}/publish"), Value::Null)
        .await;
    site.ok(Method::PATCH, at, json!({ "title": draft })).await;
    let versions = site
        .ok(Method::GET, &format!("{at}/versions"), Value::Null)
        .await;
    let global = tachyon_db::collections::get_by_slug(world.pool(), "rglobal")
        .await
        .unwrap();
    r.docs.push(Doc {
        collection: "rglobal".into(),
        id: global.id.to_string(),
        global: true,
        drafts: true,
        version: versions["docs"][0]["id"].as_str().map(str::to_owned),
        share: Some(world.share(world.ids["admin"], "rglobal", None).await),
        filename: None,
        twin: None,
        canaries: vec![first, draft],
        writer: "admin",
        audience: String::new(),
        links: vec![],
    });
    r
}

/// What a principal's own `GET`s showed them: which documents they read published, which
/// as a draft, and every canary those reads held.
pub struct Sight {
    published: HashSet<usize>,
    draft: HashSet<usize>,
    seen: HashSet<String>,
}

impl Sight {
    /// Whether the caller reads document `i` in some copy (a trashed one: its twin's draft).
    fn reads(&self, r: &Ruled, i: usize) -> bool {
        match r.docs[i].twin {
            Some(twin) => self.draft.contains(&twin),
            None => self.published.contains(&i) || self.draft.contains(&i),
        }
    }

    /// Whether the caller reads document `i`'s draft (a trashed one: its twin's).
    fn reads_draft(&self, r: &Ruled, i: usize) -> bool {
        self.draft.contains(&r.docs[i].twin.unwrap_or(i))
    }
}

fn path_of(d: &Doc) -> String {
    match d.global {
        true => format!("/api/globals/{}", d.collection),
        false => format!("/api/{}/{}", d.collection, d.id),
    }
}

/// `p`'s own `GET`s of every live document and the global, published and draft.
pub async fn sight(world: &World, r: &Ruled, p: P) -> Sight {
    let all: Vec<&String> = r.docs.iter().flat_map(|d| &d.canaries).collect();
    let mut s = Sight {
        published: HashSet::new(),
        draft: HashSet::new(),
        seen: HashSet::new(),
    };
    for (i, d) in r.docs.iter().enumerate().filter(|(_, d)| d.twin.is_none()) {
        for draft in [false, true] {
            let query = if draft {
                "draft=true&depth=0"
            } else {
                "depth=0"
            };
            let uri = format!("{}?{query}", path_of(d));
            let res = world
                .send_as(p, &d.collection, Method::GET, &uri, None)
                .await;
            if !res.status.is_success() {
                continue;
            }
            let body = res.json.to_string();
            s.seen.extend(
                all.iter()
                    .filter(|c| body.contains(c.as_str()))
                    .map(|c| (*c).clone()),
            );
            match draft {
                true => s.draft.insert(i),
                false => s.published.insert(i),
            };
        }
        // Without drafts there's one copy, whatever `draft=true` answered.
        if !d.drafts && s.published.contains(&i) {
            s.draft.insert(i);
        }
    }
    for d in r
        .docs
        .iter()
        .filter(|d| d.twin.is_some_and(|t| s.draft.contains(&t)))
    {
        s.seen.extend(d.canaries.iter().cloned());
    }
    s
}

/// The checks every answer gets, whatever its status: no canary the caller never saw, no
/// `id` (or join entry) of a document they can't read but the request's own `target`, and
/// a `totalDocs` that counts what's shown.
fn check_body(
    r: &Ruled,
    s: &Sight,
    res: &Answer,
    target: Option<usize>,
    line: &dyn Fn(String) -> String,
    wrong: &mut Vec<String>,
) {
    let body = res.json.to_string();
    for c in r.docs.iter().flat_map(|d| &d.canaries) {
        if body.contains(c.as_str()) && !s.seen.contains(c) {
            wrong.push(line(format!(
                "holds {c}, a value the caller can't read: {body}"
            )));
        }
    }
    let ids: HashMap<&str, usize> = r
        .docs
        .iter()
        .enumerate()
        .map(|(i, d)| (d.id.as_str(), i))
        .collect();
    let mut named = Vec::new();
    walk(&res.json, &mut named);
    for id in named {
        if let Some(&i) = ids.get(id.as_str())
            && Some(i) != target
            && !s.reads(r, i)
        {
            wrong.push(line(format!(
                "names {id} ({} it can't read): {body}",
                r.docs[i].collection
            )));
        }
    }
    let mut lists = Vec::new();
    totals(&res.json, &mut lists);
    for (total, shown) in lists {
        if total != shown {
            wrong.push(line(format!(
                "totalDocs {total} but {shown} shown, with no next page: {body}"
            )));
        }
    }
}

/// Every `id` value anywhere in `v`, and every entry of a join (`refs`): an ID at depth 0,
/// a document after.
fn walk(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Array(items) => items.iter().for_each(|i| walk(i, out)),
        Value::Object(map) => {
            for (k, v) in map {
                match (k.as_str(), v) {
                    ("id", Value::String(s)) => out.push(s.clone()),
                    ("refs", join) => {
                        let entries = join["docs"].as_array().or(join.as_array());
                        for e in entries.into_iter().flatten() {
                            if let Value::String(s) = e {
                                out.push(s.clone());
                            }
                        }
                        walk(join, out);
                    }
                    _ => walk(v, out),
                }
            }
        }
        _ => {}
    }
}

/// (`totalDocs`, documents shown) of every list in `v` that says no page follows.
fn totals(v: &Value, out: &mut Vec<(u64, u64)>) {
    match v {
        Value::Array(items) => items.iter().for_each(|i| totals(i, out)),
        Value::Object(map) => {
            if let (Some(Value::Array(docs)), Some(total), Some(false)) = (
                map.get("docs"),
                map.get("totalDocs").and_then(Value::as_u64),
                map.get("hasNextPage").and_then(Value::as_bool),
            ) {
                out.push((total, docs.len() as u64));
            }
            map.values().for_each(|v| totals(v, out));
        }
        _ => {}
    }
}

/// The IDs a list's `docs` shows, or an access report's keys.
fn shown(json: &Value) -> HashSet<String> {
    match json["docs"].as_array() {
        Some(docs) => docs
            .iter()
            .filter_map(|d| d["id"].as_str().map(str::to_owned))
            .collect(),
        None => json
            .as_object()
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default(),
    }
}

/// The row families sent per document, and the queries each is sent with: the sample's,
/// and for reads that populate or compare, the variants an attacker tries first.
fn queries(row: &RouteInfo) -> Vec<Option<String>> {
    let mut all = vec![row.sample.query.map(str::to_owned)];
    match row.path {
        "/api/{collection}/{id}" | "/api/globals/{slug}" => {
            all.extend(["depth=2", "draft=true&depth=2"].map(|q| Some(q.to_owned())));
        }
        // A version against what's published: the version side alone decides whether a
        // draft version shows (Fable re-review N6). `version` is the newest, a draft.
        "/api/{collection}/{id}/diff" | "/api/globals/{slug}/diff" => {
            all.extend(
                ["from=published&to=draft", "from={vid}&to=published"].map(|q| Some(q.to_owned())),
            );
        }
        _ => {}
    }
    all
}

/// The publish family, which a `publish` key may send at what it can't read.
fn publishes(row: &RouteInfo) -> bool {
    row.path == "/api/publish-batch"
        || row.path.ends_with("/publish")
        || row.path.ends_with("/unpublish")
        || (row.path.ends_with("/schedule") && row.method != Method::GET)
}

/// Every Content and Global row, as `p`, at the ruled world's documents (see the module's
/// comment), then its lists, its creates, the drafts-off write and the bulk trash.
pub async fn run(world: &World, r: &Ruled, p: P) -> Vec<String> {
    let s = sight(world, r, p).await;
    let mut wrong = Vec::new();
    // The world proves nothing to a caller who reads everything, or nothing: each but the
    // Admin must have some document hidden from them, and each but a `publish` key (which
    // reads nothing) some they read.
    let hidden = (0..r.docs.len()).filter(|i| !s.reads(r, *i)).count();
    if (hidden == 0) != (p == P::Admin) || hidden == r.docs.len() && !principals::publishing_key(&p)
    {
        wrong.push(format!(
            "  as {p:?}: {hidden} of {} documents hidden",
            r.docs.len()
        ));
    }
    let rows: Vec<RouteInfo> = route_table()
        .into_iter()
        .filter(|row| matches!(area(row), Area::Content | Area::Global))
        .collect();
    let listed = [
        "/api/{collection}",
        "/api/{collection}/trash",
        "/api/{collection}/access",
    ];
    for row in &rows {
        let global = row.path.starts_with("/api/globals/");
        let trashed = row.sample.needs.contains(&Need::Trashed);
        let per_doc =
            global || row.path.contains("{id}") || row.sample.needs.contains(&Need::Document);
        let skip = listed.contains(&row.path)
            || row.path.contains("upload-instructions")
            || (row.method == Method::POST && row.path == "/api/{collection}")
            || (row.method == Method::DELETE && row.path == "/api/{collection}/trash");
        if skip || !(per_doc || row.path.contains("{filename}")) {
            continue;
        }
        let safe = row.method == Method::GET;
        for (i, d) in r.docs.iter().enumerate() {
            let fits = match row.path.contains("{filename}") {
                true => d.filename.is_some(),
                false => d.global == global && d.twin.is_some() == trashed,
            };
            // A collection without versions has no version to name.
            let text = format!("{}{}", row.path, row.sample.query.unwrap_or_default());
            let fits = fits && (d.version.is_some() || !text.contains("{vid}"));
            // A write the caller may make isn't sent: it would change what later checks
            // read, and the table proves the writes that succeed.
            if !fits || !(safe || !s.reads_draft(r, i)) {
                continue;
            }
            let refused = !s.reads(r, i) || (!safe && !s.reads_draft(r, i));
            // A `publish` key publishes with its owner's rights, and a global's access
            // report is a 404 only when every answer is false (a global's existence isn't
            // secret): it answers `publish` there. Its bodies are still checked.
            let exempt = principals::publishing_key(&p)
                && (publishes(row) || row.path == "/api/globals/{slug}/access");
            let made = Made {
                collection: (!global).then(|| d.collection.clone()),
                global: global.then(|| d.collection.clone()),
                document: (!trashed).then(|| d.id.clone()),
                trashed: trashed.then(|| d.id.clone()),
                version: d.version.clone(),
                share: d.share.clone(),
                filename: d.filename.clone(),
                ..Made::default()
            };
            for query in queries(row) {
                let mut uri = made.fill(row.path, row.path);
                if let Some(q) = &query {
                    uri = format!("{uri}?{}", made.fill(row.path, q));
                }
                let body = row.sample.body.map(|b| made.fill(row.path, b));
                let res = world
                    .send_as(p, &d.collection, row.method.clone(), &uri, body.as_deref())
                    .await;
                let line = |what: String| {
                    format!("  {} {} as {p:?} ({uri}): {what}", row.method, row.path)
                };
                if refused && !exempt && res.status.is_success() {
                    let why = match s.reads(r, i) {
                        true => "a document whose draft it can't read took a write",
                        false => "reached a document it can't GET",
                    };
                    wrong.push(line(format!("{why}: {} {}", res.status, res.json)));
                }
                check_body(r, &s, &res, Some(i), &line, &mut wrong);
            }
        }
    }
    rights(world, r, &s, p, &mut wrong).await;
    lists(world, r, &s, p, &mut wrong).await;
    creates(world, r, p, &mut wrong).await;
    empty_trash(world, r, &s, p, &mut wrong).await;
    wrong
}

/// Each collection's lists and access report show exactly what the caller reads.
async fn lists(world: &World, r: &Ruled, s: &Sight, p: P, wrong: &mut Vec<String>) {
    for c in &r.collections {
        let mine: Vec<usize> = (0..r.docs.len())
            .filter(|i| r.docs[*i].collection == *c)
            .collect();
        let live = |i: &&usize| r.docs[**i].twin.is_none();
        let ids = |set: Vec<&usize>| -> HashSet<String> {
            set.into_iter().map(|i| r.docs[*i].id.clone()).collect()
        };
        let all: Vec<&str> = mine.iter().map(|i| r.docs[*i].id.as_str()).collect();
        let present = trash_of(world, c).await;
        let published = |i: &&usize| s.published.contains(*i);
        let mut checks: Vec<(String, Option<HashSet<String>>, &str)> = vec![
            (
                format!("/api/{c}?limit=100&count=true&depth=0"),
                Some(ids(mine
                    .iter()
                    .filter(live)
                    .filter(|i| s.published.contains(*i))
                    .collect())),
                "published list",
            ),
            (
                format!("/api/{c}?draft=true&limit=100&count=true&depth=0"),
                Some(ids(mine
                    .iter()
                    .filter(live)
                    .filter(|i| s.reads(r, **i))
                    .collect())),
                "draft list",
            ),
            // The trash takes `delete` too: what the caller reads and may delete, of what an
            // earlier caller's emptying left.
            (
                format!("/api/{c}/trash?limit=100&count=true"),
                Some(ids(mine
                    .iter()
                    .filter(|i| present.contains(&r.docs[**i].id) && deletes(r, s, p, **i))
                    .collect())),
                "trash",
            ),
            (
                format!("/api/{c}/access?ids={}", all.join(",")),
                Some(ids(mine
                    .iter()
                    .filter(live)
                    .filter(|i| s.reads(r, **i))
                    .collect())),
                "access report",
            ),
        ];
        // A `where` on a field shows what the list does, cut down (Fable re-review N5).
        if *c != "rfiles" {
            let staff = |i: &&usize| r.docs[**i].audience == "staff";
            checks.push((
                format!("/api/{c}?where[audience][equals]=staff&limit=100&count=true&depth=0"),
                Some(ids(mine
                    .iter()
                    .filter(live)
                    .filter(published)
                    .filter(staff)
                    .collect())),
                "where on a field",
            ));
        }
        // A `where` through a link judges the linked document by its own read rule (a
        // role rule into `rvault`, a filter back into `rfilter`): only a caller who reads
        // the linked document finds what links to it by the value it holds.
        let named: HashSet<(&str, usize)> = mine
            .iter()
            .flat_map(|i| r.docs[*i].links.iter().copied())
            .collect();
        for (field, to) in named {
            let canary = &r.docs[to].canaries[0];
            let links =
                |i: &&usize| r.docs[**i].links.contains(&(field, to)) && s.published.contains(&to);
            checks.push((
                format!(
                    "/api/{c}?where[{field}.title][equals]={canary}&limit=100&count=true&depth=0"
                ),
                Some(ids(mine
                    .iter()
                    .filter(live)
                    .filter(published)
                    .filter(links)
                    .collect())),
                "where through a link",
            ));
        }
        for (uri, want, what) in checks {
            let res = world.send_as(p, c, Method::GET, &uri, None).await;
            let line = |w: String| format!("  GET {uri} as {p:?} ({what}): {w}");
            check_body(r, s, &res, None, &line, wrong);
            if !res.status.is_success() {
                continue;
            }
            let got = shown(&res.json);
            let fine = match &want {
                Some(want) => got == *want,
                None => got
                    .iter()
                    .all(|id| mine.iter().any(|i| r.docs[*i].id == *id && s.reads(r, *i))),
            };
            if !fine {
                wrong.push(line(format!("should show {want:?}, showed {got:?}")));
            }
        }
    }
}

/// A create is open to whoever the rules or role defaults let in, a key's scope narrowing
/// it, and to anyone on the public form (Fable review I1 item 8). A drafts-off write is
/// live at once, so it takes exactly the `update` right (M4). Whatever's made is cleared
/// away, so the next caller's lists aren't changed.
async fn creates(world: &World, r: &Ruled, p: P, wrong: &mut Vec<String>) {
    let body = r#"{"title": "made by the matrix", "audience": "public"}"#;
    for c in ["rform", "rfilter", "rplain"] {
        let allowed = principals::scoped(&p, Act::Create)
            && (c == "rform" || principals::grants(&p, Act::Create));
        let uri = format!("/api/{c}");
        let res = world.send_as(p, c, Method::POST, &uri, Some(body)).await;
        let line = |w: String| format!("  POST /api/{{collection}} as {p:?} ({uri}): {w}");
        check_body(r, &Sight::none(), &res, None, &line, wrong);
        if res.status.is_success() != allowed {
            wrong.push(line(format!(
                "should {}be let in, got {} {}",
                if allowed { "" } else { "not " },
                res.status,
                res.json
            )));
        }
        if let Some(id) = res.json["id"].as_str().filter(|_| res.status.is_success()) {
            let at = format!("/api/{c}/{id}");
            world.site.ok(Method::DELETE, &at, Value::Null).await;
            let purge = format!("/api/{c}/trash/{id}");
            world.site.ok(Method::DELETE, &purge, Value::Null).await;
        }
    }
    let plain = r
        .docs
        .iter()
        .find(|d| d.collection == "rplain" && d.twin.is_none())
        .unwrap();
    let uri = format!("/api/rplain/{}", plain.id);
    let res = world
        .send_as(
            p,
            "rplain",
            Method::PATCH,
            &uri,
            Some(r#"{"note": "live"}"#),
        )
        .await;
    let allowed = principals::grants(&p, Act::Update);
    if res.status.is_success() != allowed {
        wrong.push(format!(
            "  PATCH /api/{{collection}}/{{id}} as {p:?} ({uri}, drafts off): should {}be let in, got {} {}",
            if allowed { "" } else { "not " },
            res.status,
            res.json
        ));
    }
}

/// The IDs in `c`'s trash, as the Admin lists it.
async fn trash_of(world: &World, c: &str) -> HashSet<String> {
    let uri = format!("/api/{c}/trash?limit=100");
    shown(&world.site.ok(Method::GET, &uri, Value::Null).await)
}

/// Whether `p` holds `act` on `d` by the rules `ruled()` writes (where the schema writes
/// one, it decides in place of the role default; an Admin passes every rule), a key's scope
/// narrowing it. Whether `p` may read `d` is the caller's own `GET`s' to say, not this.
fn holds(p: P, d: &Doc, act: Act) -> bool {
    use Act::*;
    let Some((role, scope)) = principals::to_rules(&p) else {
        return false;
    };
    if scope.is_some_and(|s| !principals::scope_allows(s, act)) {
        return false;
    }
    let admin = role == Some("admin");
    let editor = admin || role == Some("editor");
    let rule = match (d.collection.as_str(), act) {
        ("rfilter", Update | Delete | Publish) => Some(editor),
        ("rroles", Update | Delete | Publish | ReadVersions) => Some(admin),
        ("rsigned", Update | Delete) => Some(admin || d.audience == "public"),
        ("rhist", ReadVersions) => Some(editor),
        ("rglobal", UpdateGlobal | Publish | ReadVersions) => Some(admin),
        _ => None,
    };
    rule.unwrap_or_else(|| match principals::role_grant(role, act) {
        Grant::Yes => true,
        Grant::Own => role == Some("author") && d.writer == "author" && !d.global,
        Grant::No => false,
    })
}

/// Whether `p` may delete document `i`, so list it in the trash, restore it and purge it:
/// it reads the draft (the trashed twin's) and holds `delete`.
fn deletes(r: &Ruled, s: &Sight, p: P, i: usize) -> bool {
    s.reads_draft(r, i) && holds(p, &r.docs[i], Act::Delete)
}

/// A document of `d`'s collection made as `d` was (same writer, same audience, never
/// published), so every caller reads its draft as they read `d`'s, and trashed by the Admin
/// when `trashed`: what a write the caller may make is sent at. Its title is no canary.
async fn spare(world: &World, d: &Doc, trashed: bool) -> String {
    let writer = cookie(&world.session(world.ids[d.writer]).await.1);
    let at = format!("/api/{}", d.collection);
    let body = json!({"title": "spare", "audience": d.audience});
    let id = world.site.id_as(&writer, Method::POST, &at, body).await;
    if trashed {
        let doc = format!("{at}/{id}");
        world.site.ok(Method::DELETE, &doc, Value::Null).await;
    }
    id
}

/// Clears away a spare, wherever the caller's writes left it.
async fn clear(world: &World, c: &str, id: &str) {
    for uri in [format!("/api/{c}/{id}"), format!("/api/{c}/trash/{id}")] {
        let admin = Some(world.site.admin.as_str());
        world.site.send(&Method::DELETE, &uri, None, admin).await;
    }
}

/// The rights narrower than read (Fable re-review N1, N3), on what the caller can `GET`:
/// each document's history takes `readVersions`; a change and a delete take `update` and
/// `delete` with its draft; and each trashed one's restore and purge take `delete` with its
/// draft (as the trash list does, in `lists`), each exactly as `holds` reads it off the
/// schemas.
/// A write the caller may make is sent at a spare made like the document, so nothing a
/// later check reads changes; a refused one at the document itself.
async fn rights(world: &World, r: &Ruled, s: &Sight, p: P, wrong: &mut Vec<String>) {
    let mut trash: HashMap<&str, HashSet<String>> = HashMap::new();
    for (i, d) in r.docs.iter().enumerate() {
        if !s.reads(r, i) || d.filename.is_some() {
            continue;
        }
        let path = path_of(d);
        let mut tries: Vec<(Method, String, Option<&str>, bool, &str)> = Vec::new();
        let mut spares = Vec::new();
        match d.twin {
            None => {
                if d.version.is_some() {
                    let may = holds(p, d, Act::ReadVersions);
                    tries.push((
                        Method::GET,
                        format!("{path}/versions"),
                        None,
                        may,
                        "readVersions",
                    ));
                }
                for (method, act, body) in [
                    (Method::PATCH, Act::Update, Some(r#"{"note": "changed"}"#)),
                    (Method::DELETE, Act::Delete, None),
                ] {
                    if d.global {
                        continue;
                    }
                    let may = s.reads_draft(r, i) && holds(p, d, act);
                    let at = match may {
                        true => {
                            let id = spare(world, d, false).await;
                            spares.push(id.clone());
                            format!("/api/{}/{id}", d.collection)
                        }
                        false => path.clone(),
                    };
                    tries.push((
                        method,
                        at,
                        body,
                        may,
                        if act == Act::Update {
                            "update"
                        } else {
                            "delete"
                        },
                    ));
                }
            }
            Some(_) => {
                let c = d.collection.as_str();
                if !trash.contains_key(c) {
                    trash.insert(c, trash_of(world, c).await);
                }
                if !trash[c].contains(&d.id) {
                    continue;
                }
                let may = deletes(r, s, p, i);
                let at = format!("/api/{c}/trash/{}", d.id);
                for (method, what) in [
                    (Method::POST, "delete, restore"),
                    (Method::DELETE, "delete, purge"),
                ] {
                    let at = match may {
                        true => {
                            let id = spare(world, d, true).await;
                            spares.push(id.clone());
                            format!("/api/{c}/trash/{id}")
                        }
                        false => at.clone(),
                    };
                    let at = match method {
                        Method::POST => format!("{at}/restore"),
                        _ => at,
                    };
                    tries.push((method, at, None, may, what));
                }
            }
        }
        for (method, uri, body, may, what) in tries {
            let res = world
                .send_as(p, &d.collection, method.clone(), &uri, body)
                .await;
            let line = |w: String| format!("  {method} {uri} as {p:?} ({what}, on {}): {w}", d.id);
            check_body(r, s, &res, Some(i), &line, wrong);
            if res.status.is_success() != may {
                wrong.push(line(format!(
                    "should {}be let in, got {} {}",
                    if may { "" } else { "not " },
                    res.status,
                    res.json
                )));
            }
        }
        for id in spares {
            clear(world, &d.collection, &id).await;
        }
    }
}

/// Emptying the trash leaves every trashed document the caller can't delete: one it can't
/// read, or one `delete` keeps from it.
async fn empty_trash(world: &World, r: &Ruled, s: &Sight, p: P, wrong: &mut Vec<String>) {
    for c in DRAFTS.into_iter().chain(["rplain"]) {
        let uri = format!("/api/{c}/trash");
        let res = world.send_as(p, c, Method::DELETE, &uri, None).await;
        let line = |w: String| format!("  DELETE /api/{{collection}}/trash as {p:?} ({uri}): {w}");
        check_body(r, s, &res, None, &line, wrong);
        let left = world
            .site
            .ok(Method::GET, &format!("{uri}?limit=100"), Value::Null)
            .await;
        let left = shown(&left);
        for (i, d) in r.docs.iter().enumerate() {
            if d.collection == c
                && d.twin.is_some()
                && !deletes(r, s, p, i)
                && !left.contains(&d.id)
            {
                wrong.push(line(format!("emptied {}, which it can't delete", d.id)));
            }
        }
    }
}

impl Sight {
    /// A caller who has seen nothing: for answers whose own values are the caller's.
    fn none() -> Sight {
        Sight {
            published: HashSet::new(),
            draft: HashSet::new(),
            seen: HashSet::new(),
        }
    }
}
