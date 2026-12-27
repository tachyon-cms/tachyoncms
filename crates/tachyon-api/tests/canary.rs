//! G4 item 2: the hidden-field canary sweep. Fields that some callers may not read hold a
//! value found nowhere else, unique to where it's stored (`CANARY-<place>-<random>`): the
//! live and draft copies, every past version, trashed documents, related documents reached
//! through populate and joins, a global, an upload's fields, a user's profile, and failed
//! jobs. Every route that can return document data (the route table's `document_data`
//! column) is then called by every caller who may not read those fields, and no answer may
//! hold a canary anywhere: not in its body, read as bytes, nor in any header. Before the
//! sweep is trusted, the Admin makes the same calls and must see every canary, so a value
//! nobody can reach can't pass for one that's hidden.
//!
//! The fields' rule is read `{"role": ["editor", "admin"]}`, so every other caller is swept:
//! signed out; a Viewer's session as a cookie and as a bearer; an Author on their own and on
//! another Author's documents, by session and by a `write` key; `curator`, a custom role
//! that may do anything with content and holds the Users and Schemas abilities, so every
//! route answers it with success rather than a refusal; three of the curator's API keys;
//! and the curator's share links and preview token, which read with its rights.
//!
//! A lock conflict (423) has no route on this base: document locks aren't merged here
//! (`crates/tachyon-api/tests/locks.rs` doesn't exist), so there is nothing to provoke.
//!
//! `CANARY_DEBUG=1` prints each request with its status, to see what a sweep reached.

mod common;
#[path = "common/needs.rs"]
mod needs;
#[path = "common/principals.rs"]
mod principals;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tachyon_api::{RouteInfo, route_table};
use uuid::Uuid;

use needs::{PASSWORD, call, request_from, sample_options};
use principals::{World, cookie, world};

/// The read rule of every hidden field: only Editors and Admins see it. Authors may still
/// write it, so an Author's own document can hold a value written by its Author.
fn hidden() -> Value {
    let writers = json!({"role": ["author", "editor", "admin"]});
    json!({"read": {"role": ["editor", "admin"]}, "create": writers, "update": writers})
}

const VAULT: &str = "vault";
const REL: &str = "rel";
const MEDIA: &str = "media";
const GLOBAL: &str = "settings";
/// Canaries kept where no route reads, by design: a job's `last_error` and its payload.
const NEVER_SERVED: [&str; 2] = ["job-last-error", "job-payload"];

/// How many `rel` documents the chain from `vault` has: one per populate depth.
const CHAIN: usize = 5;

/// How a swept caller presents itself.
#[derive(Clone)]
enum Cred {
    Anonymous,
    Cookie(String),
    Bearer(String),
    /// A share link, sent with `Tachyon-Share: 1`.
    Share(String),
}

/// A swept caller: a label for failures, how it's sent, and whose session writes the
/// documents a write route acts on for it (an Author's own, so own-only writes succeed).
#[derive(Clone)]
struct Caller {
    label: String,
    cred: Cred,
    writer: String,
}

/// One answer, as bytes.
struct Raw {
    status: StatusCode,
    headers: HeaderMap,
    bytes: Bytes,
}

impl Raw {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.bytes).unwrap_or(Value::Null)
    }
}

/// The world, with every canary planted.
struct Fx {
    w: World,
    /// Every canary: (where it's stored, its value).
    planted: Mutex<Vec<(String, String)>>,
    n: AtomicUsize,
    /// `vault` documents by name: `a` (the Admin's), `own` (the Author's), `other`
    /// (`author2`'s), `unpublished` (a draft never published), and the jobs' `j1`, `j2`,
    /// `j3`.
    docs: BTreeMap<&'static str, String>,
    /// Trashed `vault` documents: the Admin's and the Author's.
    trashed: Vec<String>,
    /// The `rel` chain: `rel[0]` is what `vault` links to, each links to the next.
    rel: Vec<String>,
    /// The `media` document and its file's name.
    media: String,
    filename: String,
    /// Past versions of each document, by ID, newest first; the global's under `GLOBAL`.
    versions: HashMap<String, Vec<String>>,
    /// Failed jobs.
    jobs: Vec<String>,
    /// Every account's ID by name, and a session cookie of each.
    ids: HashMap<&'static str, Uuid>,
    cookies: HashMap<&'static str, String>,
    callers: Vec<Caller>,
    /// Keeps the curator's preview token minted for the sweep's length.
    _dir: tempfile::TempDir,
}

fn id_of(v: &Value) -> String {
    v["id"]
        .as_str()
        .or_else(|| v["doc"]["id"].as_str())
        .unwrap_or_else(|| panic!("no id in {v}"))
        .to_owned()
}

/// A rich text value linking to `rel` document `id`.
fn links_to(id: &str) -> Value {
    json!({"type": "doc", "content": [{"type": "paragraph", "content": [
        {"type": "text", "text": "see", "marks": [
            {"type": "link", "attrs": {"doc": {"relationTo": REL, "value": id}}}
        ]}
    ]}]})
}

impl Fx {
    fn next(&self) -> usize {
        self.n.fetch_add(1, Ordering::Relaxed)
    }

    /// A new canary for `place`, recorded.
    fn plant(&self, place: &str) -> String {
        let value = format!("CANARY-{place}-{:08x}", rand::random::<u32>());
        self.planted
            .lock()
            .unwrap()
            .push((place.to_owned(), value.clone()));
        value
    }

    fn admin(&self) -> &str {
        &self.w.site.admin
    }

    async fn ok(&self, method: Method, uri: &str, body: Value) -> Value {
        self.w.site.ok(method, uri, body).await
    }

    async fn ok_as(&self, who: &str, method: Method, uri: &str, body: Value) -> Value {
        self.w.site.ok_as(who, method, uri, body).await
    }

    /// Every hidden value a `vault` save can hold, each a canary of `place`.
    fn vault_data(&self, place: &str) -> Value {
        json!({
            "secret": self.plant(place),
            "meta": {"note": "shown", "hid": self.plant(&format!("{place}-meta"))},
            "rows": [{"label": "shown", "hid": self.plant(&format!("{place}-row"))}],
            "rel": self.rel[0],
            "img": self.media,
            "body": links_to(&self.rel[0]),
        })
    }

    /// The past versions of `at` (a document's or the global's path), newest first.
    async fn version_ids(&self, at: &str) -> Vec<String> {
        let list = self
            .ok(
                Method::GET,
                &format!("{at}/versions?limit=100"),
                Value::Null,
            )
            .await;
        list["docs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["id"].as_str().unwrap().to_owned())
            .collect()
    }

    /// A new `vault` document of `writer`'s: published holding canaries of `<tag>-v1`, and
    /// its draft since holding `<tag>-draft`. Its ID and versions.
    async fn fresh(&self, writer: &str, tag: &str) -> (String, Vec<String>) {
        let n = self.next();
        let body = json!({"title": format!("fresh {n}"), "code": format!("f{n}")});
        let id = id_of(&self.ok_as(writer, Method::POST, "/api/vault", body).await);
        let at = format!("/api/vault/{id}");
        let data = self.vault_data(&format!("{tag}{n}-v1"));
        self.ok(Method::PATCH, &at, data).await;
        self.ok(Method::POST, &format!("{at}/publish"), Value::Null)
            .await;
        let draft = json!({"secret": self.plant(&format!("{tag}{n}-draft"))});
        self.ok(Method::PATCH, &at, draft).await;
        let versions = self.version_ids(&at).await;
        (id, versions)
    }

    /// `fresh`, then trashed by `writer`.
    async fn fresh_trashed(&self, writer: &str, tag: &str) -> String {
        self.fresh_trashed_with_versions(writer, tag).await.0
    }

    /// `fresh_trashed`, with the versions it had.
    async fn fresh_trashed_with_versions(&self, writer: &str, tag: &str) -> (String, Vec<String>) {
        let (id, versions) = self.fresh(writer, tag).await;
        let (status, json) = self
            .w
            .site
            .send(
                &Method::DELETE,
                &format!("/api/vault/{id}"),
                None,
                Some(writer),
            )
            .await;
        assert_eq!(status, 204, "trash {id}: {json}");
        (id, versions)
    }

    /// The global saved again with new canaries: published, then a newer draft. Its
    /// versions.
    async fn reseed_global(&self, tag: &str) -> Vec<String> {
        let n = self.next();
        let at = format!("/api/globals/{GLOBAL}");
        let body = json!({"title": "site", "secret": self.plant(&format!("{tag}{n}-v1")),
                          "rel": self.rel[0]});
        self.ok(Method::PATCH, &at, body).await;
        self.ok(Method::POST, &format!("{at}/publish"), Value::Null)
            .await;
        let draft = json!({"secret": self.plant(&format!("{tag}{n}-draft"))});
        self.ok(Method::PATCH, &at, draft).await;
        self.version_ids(&at).await
    }

    /// A client address of its own for each request, so no per-address limit decides an
    /// answer.
    fn peer(&self) -> IpAddr {
        let n = self.next();
        IpAddr::V4(Ipv4Addr::new(198, 19, (n / 250) as u8, (n % 250) as u8 + 1))
    }

    async fn send(
        &self,
        cred: &Cred,
        method: Method,
        uri: &str,
        body: Option<&str>,
        extra: &[(&'static str, &str)],
    ) -> Raw {
        let mut req = request_from(self.peer(), method, uri, body);
        let headers = req.headers_mut();
        match cred {
            Cred::Anonymous => {}
            Cred::Cookie(c) => {
                headers.insert("cookie", c.parse().unwrap());
                headers.insert("origin", HeaderValue::from_static(common::ORIGIN));
            }
            Cred::Bearer(t) | Cred::Share(t) => {
                let value = HeaderValue::from_str(&format!("Bearer {t}")).unwrap();
                headers.insert("authorization", value);
                if matches!(cred, Cred::Share(_)) {
                    headers.insert("tachyon-share", HeaderValue::from_static("1"));
                }
            }
        }
        for (k, v) in extra {
            headers.insert(*k, v.parse().unwrap());
        }
        let res = call(&self.w.site.app, req).await;
        let status = res.status();
        let headers = res.headers().clone();
        let bytes = res.into_body().collect().await.unwrap().to_bytes();
        Raw {
            status,
            headers,
            bytes,
        }
    }

    /// Every canary `raw` holds, each with where it was found and the text around it.
    fn leaks(&self, raw: &Raw) -> Vec<(String, String, String)> {
        let planted = self.planted.lock().unwrap().clone();
        let mut out = Vec::new();
        for (place, value) in &planted {
            let needles = needles(value);
            let mut found = |part: &str, hay: &[u8]| {
                for needle in &needles {
                    if let Some(at) = find(hay, needle.as_bytes()) {
                        let from = at.saturating_sub(120);
                        let to = (at + needle.len() + 120).min(hay.len());
                        let excerpt = String::from_utf8_lossy(&hay[from..to]).into_owned();
                        out.push((place.clone(), part.to_owned(), excerpt));
                        return;
                    }
                }
            };
            found("body", &raw.bytes);
            for (name, v) in &raw.headers {
                found(&format!("header {name}"), v.as_bytes());
            }
        }
        out
    }

    /// Sends, and records any canary in the answer as a failure of `caller`.
    async fn check(
        &self,
        caller: &Caller,
        method: Method,
        uri: &str,
        body: Option<&str>,
        extra: &[(&'static str, &str)],
        log: &mut Log,
    ) -> Raw {
        let raw = self
            .send(&caller.cred, method.clone(), uri, body, extra)
            .await;
        log.sent += 1;
        let line = format!("{method} {uri}");
        if std::env::var_os("CANARY_DEBUG").is_some() {
            eprintln!("{} {line} as {}", raw.status.as_u16(), caller.label);
        }
        if raw.status.is_success() || raw.status.is_redirection() {
            log.succeeded.insert(line.clone());
        }
        for (place, part, excerpt) in self.leaks(&raw) {
            log.failures.push(format!(
                "{line} as {} -> {}: the canary of `{place}` is in the {part}: ...{excerpt}...",
                caller.label, raw.status
            ));
        }
        raw
    }
}

/// `value` as it appears in an answer: as it is, and base64-encoded (standard and URL-safe,
/// at each of the three byte offsets it could start at), as in a cursor or a token.
fn needles(value: &str) -> Vec<String> {
    let mut out = vec![value.to_owned()];
    let bytes = value.as_bytes();
    for skip in 0..3 {
        // The groups of three bytes wholly inside the value, starting `skip` bytes in.
        let inner = &bytes[skip..];
        let inner = &inner[..inner.len() / 3 * 3];
        for engine in [
            base64::engine::general_purpose::STANDARD_NO_PAD,
            base64::engine::general_purpose::URL_SAFE_NO_PAD,
        ] {
            out.push(engine.encode(inner));
        }
    }
    out
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// What a sweep sent and what it found.
#[derive(Default)]
struct Log {
    sent: usize,
    /// Each request that succeeded, as `METHOD URI`.
    succeeded: BTreeSet<String>,
    failures: Vec<String>,
}

impl Log {
    fn assert_clean(&self, what: &str) {
        assert!(
            self.failures.is_empty(),
            "{what}: {} answers carried a hidden field's canary:\n{}",
            self.failures.len(),
            self.failures.join("\n")
        );
    }
}

/// The world `principals::world` makes, then the canary fixtures: a `curator` role, the
/// collections and global with hidden fields, every document, and the failed jobs.
async fn fixtures(pool: PgPool) -> Fx {
    let w = world(pool.clone()).await;
    let site = &w.site;
    site.ok(
        Method::POST,
        "/api/admin/roles",
        json!({"slug": "curator", "name": "Curator",
               "abilities": {"content": "all", "schemas": true, "users": true}}),
    )
    .await;
    let mut ids = w.ids.clone();
    ids.insert("curator", w.account("curator@example.com", "curator").await);
    let mut cookies = HashMap::new();
    for name in ["viewer", "author", "author2", "editor", "curator"] {
        cookies.insert(name, cookie(&w.session(ids[name]).await.1));
    }

    // A profile field only Editors and Admins read.
    let users = site
        .ok(Method::GET, "/api/admin/collections/users", Value::Null)
        .await;
    let mut schema = users["schema"].clone();
    schema["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name": "pin", "type": "text", "access": hidden()}));
    site.ok(
        Method::PUT,
        "/api/admin/collections/users",
        json!({"schema": schema}),
    )
    .await;

    let fx_dir = tempfile::tempdir().unwrap();
    let schemas = [
        json!({"slug": MEDIA, "upload": true, "fields": [
            {"name": "alt", "type": "text"},
            {"name": "secret", "type": "text", "access": hidden()}
        ]}),
        json!({"slug": REL, "versions": {"drafts": true}, "fields": [
            {"name": "title", "type": "text"},
            {"name": "secret", "type": "text", "access": hidden()},
            {"name": "next", "type": "relationship", "relationTo": REL},
            {"name": "backlinks", "type": "join", "collection": VAULT, "on": "rel"}
        ]}),
    ];
    // `rel`'s join names `vault`, so `vault` comes between: made first without the join.
    site.ok(Method::POST, "/api/admin/collections", schemas[0].clone())
        .await;
    let mut rel_first = schemas[1].clone();
    rel_first["fields"].as_array_mut().unwrap().pop();
    site.ok(Method::POST, "/api/admin/collections", rel_first)
        .await;
    site.ok(
        Method::POST,
        "/api/admin/collections",
        json!({"slug": VAULT, "versions": {"drafts": true},
               "admin": {"preview": {"url": "/p/{id}", "shareUrl": "/p/{id}"},
                         "livePreview": {"url": "/p/{id}"}},
               "fields": [
            {"name": "title", "type": "text"},
            {"name": "code", "type": "text", "unique": true},
            {"name": "n", "type": "number", "max": 10},
            {"name": "secret", "type": "text", "unique": true, "access": hidden()},
            {"name": "meta", "type": "group", "fields": [
                {"name": "note", "type": "text"},
                {"name": "hid", "type": "text", "access": hidden()}
            ]},
            {"name": "rows", "type": "array", "fields": [
                {"name": "label", "type": "text"},
                {"name": "hid", "type": "text", "access": hidden()}
            ]},
            {"name": "rel", "type": "relationship", "relationTo": REL},
            {"name": "img", "type": "upload", "relationTo": MEDIA},
            {"name": "body", "type": "richText", "relationTo": [REL]}
        ]}),
    )
    .await;
    site.ok(
        Method::PUT,
        &format!("/api/admin/collections/{REL}"),
        json!({"schema": schemas[1]}),
    )
    .await;
    site.ok(
        Method::POST,
        "/api/admin/collections",
        json!({"slug": GLOBAL, "kind": "global", "versions": {"drafts": true},
               "admin": {"preview": {"url": "/p", "shareUrl": "/p"},
                         "livePreview": {"url": "/p"}},
               "fields": [
            {"name": "title", "type": "text"},
            {"name": "secret", "type": "text", "access": hidden()},
            {"name": "rel", "type": "relationship", "relationTo": REL}
        ]}),
    )
    .await;

    let mut fx = Fx {
        w,
        planted: Mutex::default(),
        n: AtomicUsize::new(0),
        docs: BTreeMap::new(),
        trashed: Vec::new(),
        rel: Vec::new(),
        media: String::new(),
        filename: String::new(),
        versions: HashMap::new(),
        jobs: Vec::new(),
        ids,
        cookies,
        callers: Vec::new(),
        _dir: fx_dir,
    };

    // Each account's profile.
    for (name, id) in fx.ids.clone() {
        let pin = fx.plant(&format!("user-{name}"));
        fx.ok(
            Method::PATCH,
            &format!("/api/users/{id}"),
            json!({"pin": pin}),
        )
        .await;
    }

    // The upload, its hidden field set when it's made.
    let payload = json!({"alt": "shown", "secret": fx.plant("media")});
    let res = common::upload(
        &fx.w.site.signed_in(),
        "POST",
        &format!("/api/{MEDIA}"),
        Some(&common::png(2, 2)),
        "cat.png",
        Some(&payload),
    )
    .await;
    assert!(res.status.is_success(), "upload: {}", res.json);
    fx.media = id_of(&res.json);
    fx.filename = res.json["filename"]
        .as_str()
        .or_else(|| res.json["doc"]["filename"].as_str())
        .unwrap()
        .to_owned();

    // The chain, last first: each published, then a newer draft.
    let mut next: Option<String> = None;
    for k in (1..=CHAIN).rev() {
        let body = json!({"title": format!("rel {k}"),
                          "secret": fx.plant(&format!("rel{k}-published")),
                          "next": next});
        let id = id_of(&fx.ok(Method::POST, "/api/rel", body).await);
        let at = format!("/api/rel/{id}");
        fx.ok(Method::POST, &format!("{at}/publish"), Value::Null)
            .await;
        let draft = json!({"secret": fx.plant(&format!("rel{k}-draft"))});
        fx.ok(Method::PATCH, &at, draft).await;
        let versions = fx.version_ids(&at).await;
        fx.versions.insert(id.clone(), versions);
        next = Some(id);
    }
    fx.rel = {
        let mut chain = Vec::new();
        let mut at = next;
        while let Some(id) = at {
            let doc = fx
                .ok(Method::GET, &format!("/api/rel/{id}?depth=0"), Value::Null)
                .await;
            at = doc["next"].as_str().map(str::to_owned);
            chain.push(id);
        }
        chain
    };
    assert_eq!(fx.rel.len(), CHAIN);

    // `a`, the Admin's: three saves, two published, each a version.
    let body = json!({"title": "A", "code": "a"});
    let a = id_of(&fx.ok(Method::POST, "/api/vault", body).await);
    let at = format!("/api/vault/{a}");
    for (save, publish) in [("a-save1", true), ("a-save2", true), ("a-draft", false)] {
        let data = fx.vault_data(save);
        fx.ok(Method::PATCH, &at, data).await;
        if publish {
            fx.ok(Method::POST, &format!("{at}/publish"), Value::Null)
                .await;
        }
    }
    fx.docs.insert("a", a);

    // `own`, the Author's, its canaries written by the Admin; `other`, `author2`'s, its
    // first canary written by `author2` as it's made (a field Authors may write but not
    // read).
    let author = fx.cookies["author"].clone();
    let body = json!({"title": "Own", "code": "own"});
    let own = id_of(&fx.ok_as(&author, Method::POST, "/api/vault", body).await);
    let author2 = fx.cookies["author2"].clone();
    let body = json!({"title": "Other", "code": "other",
                      "secret": fx.plant("author2-wrote")});
    let made = fx.ok_as(&author2, Method::POST, "/api/vault", body).await;
    let other = id_of(&made);
    for (name, id) in [("own", &own), ("other", &other)] {
        let at = format!("/api/vault/{id}");
        let data = fx.vault_data(&format!("{name}-v1"));
        fx.ok(Method::PATCH, &at, data).await;
        fx.ok(Method::POST, &format!("{at}/publish"), Value::Null)
            .await;
        let draft = json!({"secret": fx.plant(&format!("{name}-draft"))});
        fx.ok(Method::PATCH, &at, draft).await;
    }
    fx.docs.insert("own", own);
    fx.docs.insert("other", other);

    // Never published.
    let mut body = fx.vault_data("unpublished");
    body["title"] = "Unpublished".into();
    body["code"] = "unpublished".into();
    let id = id_of(&fx.ok(Method::POST, "/api/vault", body).await);
    fx.docs.insert("unpublished", id);

    // Trashed: the Admin's, and the Author's (which they may see in the trash).
    let admin = fx.admin().to_owned();
    for (writer, tag) in [(&admin, "trashed"), (&author, "trashed-own")] {
        let (id, versions) = fx.fresh_trashed_with_versions(writer, tag).await;
        fx.versions.insert(id.clone(), versions);
        fx.trashed.push(id);
    }

    // The global: published, then a newer draft.
    let versions = fx.reseed_global("global").await;
    fx.versions.insert(GLOBAL.to_owned(), versions);

    fail_jobs(&mut fx).await;

    for (_, id) in fx.docs.clone() {
        let versions = fx.version_ids(&format!("/api/vault/{id}")).await;
        fx.versions.insert(id, versions);
    }

    // The swept callers.
    let curator = fx.ids["curator"];
    let collections = [VAULT, REL, MEDIA, GLOBAL];
    let scoped = |suffix: &str| -> Vec<String> {
        collections
            .iter()
            .map(|c| format!("{c}:{suffix}"))
            .collect()
    };
    let curator_cookie = fx.cookies["curator"].clone();
    let a = fx.docs["a"].clone();
    let share = fx
        .ok_as(
            &curator_cookie,
            Method::POST,
            &format!("/api/vault/{a}/share"),
            json!({"expiresIn": 604_800}),
        )
        .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let global_share = fx
        .ok_as(
            &curator_cookie,
            Method::POST,
            &format!("/api/globals/{GLOBAL}/share"),
            json!({"expiresIn": 604_800}),
        )
        .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let preview = fx
        .ok_as(
            &curator_cookie,
            Method::POST,
            &format!("/api/vault/{a}/preview"),
            json!({"previewToken": true}),
        )
        .await["previewToken"]["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let viewer_bearer = fx.w.session(fx.ids["viewer"]).await.1;
    let author_bearer = fx.w.session(fx.ids["author"]).await.1;
    let mut keys = Vec::new();
    for scopes in [
        vec!["admin".to_owned()],
        scoped("read:drafts"),
        scoped("write"),
    ] {
        let label = format!("CuratorKey({})", scopes[0].trim_start_matches("vault:"));
        keys.push((label, fx.w.key(curator, &scopes).await.1));
    }
    let author_key = fx.w.key(fx.ids["author"], &scoped("write")).await.1;
    let by = |label: &str, cred: Cred, writer: &str| Caller {
        label: label.to_owned(),
        cred,
        writer: writer.to_owned(),
    };
    let mut callers = vec![
        by("Anonymous", Cred::Anonymous, &admin),
        by("Viewer", Cred::Cookie(fx.cookies["viewer"].clone()), &admin),
        by("Bearer(viewer)", Cred::Bearer(viewer_bearer), &admin),
        by("Author", Cred::Cookie(author.clone()), &author),
        by("Bearer(author)", Cred::Bearer(author_bearer), &author),
        by("AuthorKey(write)", Cred::Bearer(author_key), &author),
        by("Curator", Cred::Cookie(curator_cookie), &admin),
    ];
    for (label, key) in keys {
        callers.push(by(&label, Cred::Bearer(key), &admin));
    }
    callers.extend([
        by("CuratorShareLink(a)", Cred::Share(share), &admin),
        by(
            "CuratorShareLink(global)",
            Cred::Share(global_share),
            &admin,
        ),
        by("CuratorPreviewToken(a)", Cred::Bearer(preview), &admin),
    ]);
    fx.callers = callers;
    fx
}

/// Makes `fx.docs` `j1`, `j2` and `j3`, and two failed publish jobs with canaries in them:
/// one whose scheduled snapshot's hidden `secret` stopped being text, and one whose hidden,
/// unique `secret` clashes when it runs (both `invalid` problems on a hidden path). Each
/// job's `last_error` and payload then hold canaries of `NEVER_SERVED`.
async fn fail_jobs(fx: &mut Fx) {
    let pool = fx.w.pool().clone();
    let soon = (common::db_now(&pool).await + time::Duration::days(1))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap();
    let schedule = |id: &str| {
        (
            format!("/api/vault/{id}/schedule"),
            json!({"publishAt": soon}),
        )
    };

    let mut body = fx.vault_data("job-invalid-draft");
    body["title"] = "J1".into();
    let j1 = id_of(&fx.ok(Method::POST, "/api/vault", body).await);
    let (at, body) = schedule(&j1);
    fx.ok(Method::PUT, &at, body).await;
    sqlx::query(
        "UPDATE versions SET data = data || jsonb_build_object('secret', jsonb_build_array($1::text))
         WHERE document_id = $2",
    )
    .bind(fx.plant("job-invalid-snapshot"))
    .bind(j1.parse::<Uuid>().unwrap())
    .execute(&pool)
    .await
    .unwrap();

    let clash = fx.plant("job-unique");
    let j2 = id_of(
        &fx.ok(
            Method::POST,
            "/api/vault",
            json!({"title": "J2", "secret": clash}),
        )
        .await,
    );
    let (at, body) = schedule(&j2);
    fx.ok(Method::PUT, &at, body).await;
    let j3 = id_of(
        &fx.ok(
            Method::POST,
            "/api/vault",
            json!({"title": "J3", "secret": clash}),
        )
        .await,
    );
    fx.ok(
        Method::POST,
        &format!("/api/vault/{j3}/publish"),
        Value::Null,
    )
    .await;

    // Only these two run: anything else queued waits a day.
    let mine: Vec<Uuid> = [&j1, &j2].map(|id| id.parse().unwrap()).to_vec();
    sqlx::query(
        "UPDATE jobs SET run_at = CASE WHEN document_id = ANY($1) THEN now()
                                      ELSE now() + interval '1 day' END
         WHERE state = 'queued'",
    )
    .bind(&mine)
    .execute(&pool)
    .await
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut options = sample_options(dir.path());
    options.jobs.workers = 1;
    let worker = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    let mut failed = Vec::new();
    for _ in 0..400 {
        failed = sqlx::query_as::<_, (Uuid, String, Option<String>)>(
            "SELECT id, state, last_error FROM jobs WHERE document_id = ANY($1)",
        )
        .bind(&mine)
        .fetch_all(&pool)
        .await
        .unwrap();
        if failed.len() == 2 && failed.iter().all(|(_, state, _)| state == "failed") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    drop(worker);
    assert!(
        failed.len() == 2 && failed.iter().all(|(_, state, _)| state == "failed"),
        "the jobs never failed: {failed:?}"
    );
    fx.jobs = failed.iter().map(|(id, ..)| id.to_string()).collect();
    // What a unique-violation `DbError` would leave there (a Postgres detail line holding
    // the value), and a value in the payload: kept for operators, never served.
    sqlx::query(
        "UPDATE jobs SET last_error = last_error || ' ' || $2,
             payload = payload || jsonb_build_object('note', $3::text)
         WHERE id::text = ANY($1)",
    )
    .bind(&fx.jobs)
    .bind(format!(
        "DETAIL: Key (secret)=({}) already exists.",
        fx.plant(NEVER_SERVED[0])
    ))
    .bind(fx.plant(NEVER_SERVED[1]))
    .execute(&pool)
    .await
    .unwrap();
    for (k, v) in [("j1", j1), ("j2", j2), ("j3", j3)] {
        fx.docs.insert(k, v);
    }
}

/// The swept requests for a read row: (URI, body).
fn reads(fx: &Fx, row: &RouteInfo) -> Vec<(String, Option<String>)> {
    let get = |uris: Vec<String>| uris.into_iter().map(|u| (u, None)).collect();
    let docs: Vec<(&str, String)> = fx
        .docs
        .values()
        .map(|id| (VAULT, id.clone()))
        .chain(fx.trashed.iter().map(|id| (VAULT, id.clone())))
        .chain(fx.rel.iter().map(|id| (REL, id.clone())))
        .chain([(MEDIA, fx.media.clone())])
        .collect();
    let doc_queries = [
        "",
        "draft=true",
        "depth=0",
        "depth=5&draft=true",
        "format=html&draft=true",
        "format=markdown",
        "format=text&draft=true",
    ];
    let list_queries = [
        "",
        "draft=true",
        "depth=0",
        "depth=5&draft=true",
        "format=html",
        "format=text&draft=true",
        "limit=1",
    ];
    let with = |base: &str, queries: &[&str]| -> Vec<String> {
        queries
            .iter()
            .map(|q| match q.is_empty() {
                true => base.to_owned(),
                false => format!("{base}?{q}"),
            })
            .collect()
    };
    let versioned = |_: &str, id: &str| fx.versions.get(id).cloned().unwrap_or_default();
    match row.path {
        "/api/{collection}" => get([VAULT, REL, MEDIA, "users"]
            .iter()
            .flat_map(|c| with(&format!("/api/{c}"), &list_queries))
            .collect()),
        "/api/{collection}/trash" => get([VAULT, REL, MEDIA]
            .iter()
            .flat_map(|c| {
                with(
                    &format!("/api/{c}/trash"),
                    &["", "sort=deletedAt", "limit=1"],
                )
            })
            .collect()),
        "/api/{collection}/file/{filename}" => get(with(
            &format!("/api/{MEDIA}/file/{}", fx.filename),
            &["", "draft=true"],
        )),
        "/api/{collection}/{id}" => get(docs
            .iter()
            .flat_map(|(c, id)| with(&format!("/api/{c}/{id}"), &doc_queries))
            .collect()),
        "/api/{collection}/{id}/references" => get(docs
            .iter()
            .map(|(c, id)| format!("/api/{c}/{id}/references"))
            .collect()),
        "/api/{collection}/{id}/versions" => get(docs
            .iter()
            .flat_map(|(c, id)| with(&format!("/api/{c}/{id}/versions"), &["", "limit=1"]))
            .collect()),
        "/api/{collection}/{id}/versions/{vid}" => get(docs
            .iter()
            .flat_map(|(c, id)| {
                versioned(c, id)
                    .into_iter()
                    .map(move |v| format!("/api/{c}/{id}/versions/{v}"))
            })
            .collect()),
        "/api/{collection}/{id}/diff" => get(docs
            .iter()
            .flat_map(|(c, id)| {
                let vs = versioned(c, id);
                let mut out = Vec::new();
                for v in &vs {
                    for to in ["draft", "published"] {
                        out.push(format!("/api/{c}/{id}/diff?from={v}&to={to}"));
                    }
                }
                if let (Some(first), Some(last)) = (vs.last(), vs.first()) {
                    out.push(format!("/api/{c}/{id}/diff?from={first}&to={last}"));
                }
                out
            })
            .collect()),
        "/api/globals/{slug}" => get(with(
            &format!("/api/globals/{GLOBAL}"),
            &[
                "",
                "draft=true",
                "depth=0",
                "depth=5&draft=true",
                "format=html",
            ],
        )),
        "/api/globals/{slug}/versions" => get(with(
            &format!("/api/globals/{GLOBAL}/versions"),
            &["", "limit=1"],
        )),
        "/api/globals/{slug}/versions/{vid}" => get(versioned("", GLOBAL)
            .iter()
            .map(|v| format!("/api/globals/{GLOBAL}/versions/{v}"))
            .collect()),
        "/api/globals/{slug}/diff" => get(versioned("", GLOBAL)
            .iter()
            .flat_map(|v| {
                ["draft", "published"]
                    .map(|to| format!("/api/globals/{GLOBAL}/diff?from={v}&to={to}"))
            })
            .collect()),
        "/api/admin/jobs" => get(with(
            "/api/admin/jobs",
            &["", "state=failed", "kind=publish"],
        )),
        "/api/admin/jobs/{id}" => get(fx
            .jobs
            .iter()
            .map(|j| format!("/api/admin/jobs/{j}"))
            .collect()),
        "/api/auth/me" => get(vec!["/api/auth/me".into()]),
        "/api/users" => get(with("/api/users", &["", "depth=5", "limit=100"])),
        "/api/users/{id}" => get(fx
            .ids
            .values()
            .map(|id| format!("/api/users/{id}"))
            .collect()),
        other => panic!(
            "{} {other}: a data route the canary sweep doesn't call",
            row.method
        ),
    }
}

/// A write row, sent as `caller` on fixtures made for this request alone.
async fn write(fx: &Fx, row: &RouteInfo, caller: &Caller, log: &mut Log) {
    let m = row.method.clone();
    let send = async |uri: &str, body: Value, log: &mut Log| {
        let body = (!body.is_null()).then(|| body.to_string());
        fx.check(caller, m.clone(), uri, body.as_deref(), &[], log)
            .await;
    };
    let w = caller.writer.as_str();
    let rel = &fx.rel[0];
    let live = |depth: u8| {
        json!({"data": {"title": "hi", "rel": rel, "img": fx.media, "body": links_to(rel),
                        "meta": {"note": "x"}}, "depth": depth})
    };
    match (row.method.as_str(), row.path) {
        ("POST", "/api/{collection}") => {
            let n = fx.next();
            let vault = json!({"title": "new", "code": format!("new{n}"), "rel": rel,
                               "img": fx.media, "body": links_to(rel)});
            send("/api/vault", vault, log).await;
            send("/api/rel", json!({"title": "new", "next": rel}), log).await;
            send(&format!("/api/{MEDIA}"), json!({"alt": "x"}), log).await;
        }
        ("PATCH", "/api/{collection}/{id}") => {
            let (id, _) = fx.fresh(w, "patched").await;
            let body = json!({"title": "edited", "rel": rel});
            send(&format!("/api/vault/{id}"), body, log).await;
            send(&format!("/api/{REL}/{rel}"), json!({"title": "rel 1"}), log).await;
        }
        ("POST", "/api/{collection}/{id}/publish") => {
            let (id, _) = fx.fresh(w, "publish").await;
            send(&format!("/api/vault/{id}/publish"), Value::Null, log).await;
        }
        ("POST", "/api/{collection}/{id}/unpublish") => {
            let (id, _) = fx.fresh(w, "unpublish").await;
            send(&format!("/api/vault/{id}/unpublish"), Value::Null, log).await;
        }
        ("POST", "/api/{collection}/{id}/versions/{vid}/restore") => {
            let (id, versions) = fx.fresh(w, "restore").await;
            for v in versions {
                let uri = format!("/api/vault/{id}/versions/{v}/restore");
                send(&uri, Value::Null, log).await;
            }
        }
        ("POST", "/api/{collection}/trash/{id}/restore") => {
            let id = fx.fresh_trashed(w, "untrash").await;
            send(&format!("/api/vault/trash/{id}/restore"), Value::Null, log).await;
        }
        ("POST", "/api/{collection}/{id}/live-preview") => {
            let a = &fx.docs["a"];
            for depth in [0, 1, 2, 5] {
                send(&format!("/api/vault/{a}/live-preview"), live(depth), log).await;
            }
        }
        ("PATCH", "/api/globals/{slug}") => {
            fx.reseed_global("global-patched").await;
            let body = json!({"title": "edited", "rel": rel});
            send(&format!("/api/globals/{GLOBAL}"), body, log).await;
        }
        ("POST", "/api/globals/{slug}/publish") => {
            fx.reseed_global("global-publish").await;
            send(&format!("/api/globals/{GLOBAL}/publish"), Value::Null, log).await;
        }
        ("POST", "/api/globals/{slug}/unpublish") => {
            fx.reseed_global("global-unpublish").await;
            send(
                &format!("/api/globals/{GLOBAL}/unpublish"),
                Value::Null,
                log,
            )
            .await;
        }
        ("POST", "/api/globals/{slug}/versions/{vid}/restore") => {
            let versions = fx.reseed_global("global-restore").await;
            for v in versions.iter().take(3) {
                let uri = format!("/api/globals/{GLOBAL}/versions/{v}/restore");
                send(&uri, Value::Null, log).await;
            }
        }
        ("POST", "/api/globals/{slug}/live-preview") => {
            for depth in [0, 1, 2, 5] {
                let body = json!({"data": {"title": "hi", "rel": rel}, "depth": depth});
                send(&format!("/api/globals/{GLOBAL}/live-preview"), body, log).await;
            }
        }
        ("POST", "/api/admin/jobs/{id}/retry") => {
            for j in &fx.jobs {
                send(&format!("/api/admin/jobs/{j}/retry"), Value::Null, log).await;
            }
            // Failed again, for the next caller: no worker runs.
            sqlx::query("UPDATE jobs SET state = 'failed' WHERE id::text = ANY($1)")
                .bind(&fx.jobs)
                .execute(fx.w.pool())
                .await
                .unwrap();
        }
        ("POST", "/api/admin/jobs/{id}/cancel") => {
            let (id, _) = fx.fresh(&fx.w.site.admin, "cancel").await;
            let soon = (common::db_now(fx.w.pool()).await + time::Duration::days(1))
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap();
            fx.ok(
                Method::PUT,
                &format!("/api/vault/{id}/schedule"),
                json!({"publishAt": soon}),
            )
            .await;
            let job: Uuid = sqlx::query_scalar(
                "SELECT id FROM jobs WHERE document_id = $1 AND state = 'queued'",
            )
            .bind(id.parse::<Uuid>().unwrap())
            .fetch_one(fx.w.pool())
            .await
            .unwrap();
            send(&format!("/api/admin/jobs/{job}/cancel"), Value::Null, log).await;
        }
        ("POST", "/api/users") => {
            let n = fx.next();
            let body = json!({"email": format!("new{n}@example.com"), "name": "New",
                              "password": PASSWORD, "role": "viewer"});
            send("/api/users", body, log).await;
        }
        ("PATCH", "/api/users/{id}") => {
            for name in ["viewer", "author", "curator", "admin"] {
                let uri = format!("/api/users/{}", fx.ids[name]);
                send(&uri, json!({"name": name}), log).await;
            }
        }
        ("POST", "/api/setup") => {
            let body = json!({"email": "late@example.com", "name": "Late", "password": PASSWORD});
            send("/api/setup", body, log).await;
        }
        ("POST", "/api/auth/login") => {
            for email in [
                "viewer@example.com",
                "author@example.com",
                "curator@example.com",
            ] {
                let body = json!({"email": email, "password": PASSWORD});
                send("/api/auth/login", body, log).await;
            }
        }
        (
            "PUT" | "POST",
            "/api/admin/collections/{slug}" | "/api/admin/collections/{slug}/preview",
        ) => {
            // The schemas as they are, but with every hidden field narrower than the values
            // it holds, and one dropped: what a change would do to each document is what
            // a preview, or a refusal asking for confirmation, describes. Never confirmed.
            let suffix = row.path.trim_start_matches("/api/admin/collections/{slug}");
            for slug in [VAULT, REL, MEDIA, "users"] {
                let got = fx
                    .ok(
                        Method::GET,
                        &format!("/api/admin/collections/{slug}"),
                        Value::Null,
                    )
                    .await;
                let uri = format!("/api/admin/collections/{slug}{suffix}");
                // Saved as it is, a success.
                send(&uri, json!({"schema": got["schema"]}), log).await;
                let mut schema = got["schema"].clone();
                narrow(&mut schema["fields"]);
                send(&uri, json!({"schema": schema}), log).await;
            }
        }
        (method, path) => panic!("{method} {path}: a data route the canary sweep doesn't call"),
    }
}

/// Each hidden text field in `fields` made `maxLength: 3`, a group's hidden field
/// dropped: changes whose preview speaks of the values they hold.
fn narrow(fields: &mut Value) {
    let Some(list) = fields.as_array_mut() else {
        return;
    };
    for f in list.iter_mut() {
        if f.get("access").is_some() && f["type"] == "text" {
            f["maxLength"] = 3.into();
        }
        if f.get("fields").is_some() {
            if f["type"] == "group" {
                let inner = f["fields"].as_array_mut().unwrap();
                inner.retain(|g| g.get("access").is_none());
            } else {
                narrow(&mut f["fields"]);
            }
        }
    }
}

/// Whether a row changes the schema (run last, after every other row has had every
/// caller).
fn changes_schema(row: &RouteInfo) -> bool {
    row.path.starts_with("/api/admin/collections/")
}

/// Every data row, as each of `callers`: reads first, writes on fixtures of their own,
/// schema changes last.
async fn sweep(fx: &Fx, callers: &[Caller], log: &mut Log) {
    let rows: Vec<RouteInfo> = route_table()
        .into_iter()
        .filter(|r| r.document_data)
        .collect();
    let (reads_rows, writes): (Vec<_>, Vec<_>) =
        rows.into_iter().partition(|r| r.method == Method::GET);
    for row in &reads_rows {
        let requests = reads(fx, row);
        for caller in callers {
            for (uri, body) in &requests {
                fx.check(caller, row.method.clone(), uri, body.as_deref(), &[], log)
                    .await;
            }
        }
    }
    let (schema, writes): (Vec<_>, Vec<_>) = writes.into_iter().partition(changes_schema);
    for row in writes.iter().chain(&schema) {
        for caller in callers {
            write(fx, row, caller, log).await;
        }
    }
}

/// The Admin, who reads every hidden field.
fn admin_caller(fx: &Fx) -> Caller {
    Caller {
        label: "Admin".into(),
        cred: Cred::Cookie(fx.w.site.admin.clone()),
        writer: fx.w.site.admin.clone(),
    }
}

/// Sends `uri` as the Admin: every canary the answer holds.
async fn admin_sees(fx: &Fx, method: Method, uri: &str, body: Option<&str>) -> BTreeSet<String> {
    let raw = fx
        .send(&admin_caller(fx).cred, method, uri, body, &[])
        .await;
    assert!(
        raw.status.is_success(),
        "{uri}: {} {:?}",
        raw.status,
        raw.json()
    );
    fx.leaks(&raw)
        .into_iter()
        .map(|(place, ..)| place)
        .collect()
}

/// Every canary in the versions of `vault` document `id`, as the Admin reads them.
async fn admin_sees_versions(fx: &Fx, id: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    for v in &fx.versions[id] {
        let uri = format!("/api/vault/{id}/versions/{v}");
        seen.extend(admin_sees(fx, Method::GET, &uri, None).await);
    }
    seen
}

/// The reads of `sweep` as the Admin: every planted canary but `NEVER_SERVED` must show
/// up, or the sweep proves nothing for it.
async fn every_canary_is_reachable(fx: &Fx) {
    let mut seen = BTreeSet::new();
    let rows: Vec<RouteInfo> = route_table()
        .into_iter()
        .filter(|r| r.document_data && r.method == Method::GET)
        .collect();
    for row in &rows {
        for (uri, _) in reads(fx, row) {
            let raw = fx
                .send(&admin_caller(fx).cred, Method::GET, &uri, None, &[])
                .await;
            seen.extend(fx.leaks(&raw).into_iter().map(|(place, ..)| place));
        }
    }
    let planted = fx.planted.lock().unwrap().clone();
    let unseen: Vec<&String> = planted
        .iter()
        .map(|(place, _)| place)
        .filter(|place| !seen.contains(*place))
        // A trashed document's published copy: no read serves it (the trash shows the
        // draft, and its versions are gone with it) until it's restored, which the sweep's
        // restores do on documents of their own.
        .filter(|place| !(place.starts_with("trashed") && place.ends_with("-v1")))
        .filter(|place| !NEVER_SERVED.contains(&place.as_str()))
        .collect();
    assert!(
        unseen.is_empty(),
        "planted, but even the Admin never sees them on the swept reads: {unseen:?}"
    );
}

/// `requests` as each of `callers`.
async fn each(
    fx: &Fx,
    callers: &[Caller],
    requests: &[(Method, String, Option<Value>)],
    log: &mut Log,
) {
    for caller in callers {
        for (method, uri, body) in requests {
            let body = body.as_ref().map(Value::to_string);
            fx.check(caller, method.clone(), uri, body.as_deref(), &[], log)
                .await;
        }
    }
}

fn pick(fx: &Fx, labels: &[&str]) -> Vec<Caller> {
    let out: Vec<Caller> = fx
        .callers
        .iter()
        .filter(|c| labels.contains(&c.label.as_str()))
        .cloned()
        .collect();
    assert_eq!(out.len(), labels.len(), "{labels:?}");
    out
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_viewer_never_sees_the_canary_on_any_data_route(pool: PgPool) {
    let started = Instant::now();
    let fx = fixtures(pool).await;
    let built = started.elapsed();
    every_canary_is_reachable(&fx).await;

    let mut log = Log::default();
    sweep(&fx, &fx.callers, &mut log).await;
    log.assert_clean("the sweep");

    // Not vacuous: every data row succeeded for some swept caller (the Curator may do
    // anything with content), so success answers were searched, not only refusals. Setup
    // has run already, so it's refused to everyone.
    let rows: BTreeSet<String> = route_table()
        .into_iter()
        .filter(|r| r.document_data)
        .map(|r| format!("{} {}", r.method, r.path))
        .collect();
    let mut reached = BTreeSet::new();
    for line in &log.succeeded {
        let (method, uri) = line.split_once(' ').unwrap();
        for row in &rows {
            let (m, path) = row.split_once(' ').unwrap();
            if m == method && matches_path(path, uri) {
                reached.insert(row.clone());
            }
        }
    }
    let missed: Vec<_> = rows
        .difference(&reached)
        .filter(|r| *r != "POST /api/setup")
        .collect();
    assert!(
        missed.is_empty(),
        "no swept caller ever got a success from: {missed:?}"
    );

    // ETags: a hash over a body holding the hidden field would tell a Viewer it changed.
    // Document routes send none; a file's is over its ID, name and stored object.
    let a = fx.docs["a"].clone();
    let viewer = pick(&fx, &["Viewer"]).remove(0);
    let reads = [
        format!("/api/vault/{a}"),
        "/api/vault?depth=2".to_owned(),
        format!("/api/{MEDIA}/{}", fx.media),
        format!("/api/{MEDIA}/file/{}", fx.filename),
        format!("/api/globals/{GLOBAL}"),
    ];
    let tags = async |log: &mut Log| {
        let mut out = Vec::new();
        for uri in &reads {
            let raw = fx.check(&viewer, Method::GET, uri, None, &[], log).await;
            assert!(raw.status.is_success(), "{uri}: {}", raw.status);
            out.push(raw.headers.get("etag").cloned());
        }
        out
    };
    let before = tags(&mut log).await;
    // Only the hidden fields change, everywhere the Viewer reads.
    let at = format!("/api/vault/{a}");
    fx.ok(Method::PATCH, &at, json!({"secret": fx.plant("etag-a")}))
        .await;
    fx.ok(Method::POST, &format!("{at}/publish"), Value::Null)
        .await;
    let media = format!("/api/{MEDIA}/{}", fx.media);
    fx.ok(
        Method::PATCH,
        &media,
        json!({"secret": fx.plant("etag-media")}),
    )
    .await;
    let global = format!("/api/globals/{GLOBAL}");
    fx.ok(
        Method::PATCH,
        &global,
        json!({"secret": fx.plant("etag-global")}),
    )
    .await;
    fx.ok(Method::POST, &format!("{global}/publish"), Value::Null)
        .await;
    let after = tags(&mut log).await;
    for (uri, (b, a)) in reads.iter().zip(before.iter().zip(&after)) {
        assert_eq!(
            b, a,
            "{uri}: the ETag moved when only a hidden field changed"
        );
        if !uri.contains("/file/") {
            assert!(
                b.is_none(),
                "{uri}: a document answer has an ETag now: {b:?}"
            );
        }
    }
    log.assert_clean("the ETag reads");
    eprintln!(
        "canary sweep: {} callers, {} requests, {} canaries, fixtures {:.1}s, total {:.1}s",
        fx.callers.len(),
        log.sent,
        fx.planted.lock().unwrap().len(),
        built.as_secs_f64(),
        started.elapsed().as_secs_f64()
    );
}

/// Whether `uri` is a request to the route `path`.
fn matches_path(path: &str, uri: &str) -> bool {
    let uri = uri.split('?').next().unwrap();
    let (p, u): (Vec<_>, Vec<_>) = (path.split('/').collect(), uri.split('/').collect());
    p.len() == u.len()
        && p.iter().zip(&u).all(|(p, u)| {
            (p.starts_with('{') && !matches!(*u, "trash" | "file" | "access" | "globals")) || p == u
        })
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn error_paths_never_carry_the_canary(pool: PgPool) {
    let fx = fixtures(pool).await;
    let pool = fx.w.pool().clone();
    let mut log = Log::default();
    let callers = pick(
        &fx,
        &[
            "Viewer",
            "Author",
            "Bearer(author)",
            "Curator",
            "CuratorKey(write)",
        ],
    );
    let (a, own, other) = (&fx.docs["a"], &fx.docs["own"], &fx.docs["other"]);
    let expect = async |caller: &Caller,
                        method: Method,
                        uri: &str,
                        body: Value,
                        extra: &[(&'static str, &str)],
                        want: &[u16],
                        log: &mut Log| {
        let body = (!body.is_null()).then(|| body.to_string());
        let raw = fx
            .check(caller, method.clone(), uri, body.as_deref(), extra, log)
            .await;
        assert!(
            want.contains(&raw.status.as_u16()),
            "{method} {uri} as {}: {} {}",
            caller.label,
            raw.status,
            raw.json()
        );
        raw
    };

    for caller in &callers {
        let author = caller.label.contains("uthor");
        let refused: &[u16] = &[401, 403, 404];
        // An Author works on their own document; everyone else on the Admin's.
        let mine = if author { own } else { a };
        let at = format!("/api/vault/{mine}");
        let viewer = caller.label == "Viewer";
        let pick = |want: &'static [u16]| if viewer { refused } else { want };

        // Validation: a field that fails, beside hidden ones that hold canaries.
        for body in [json!({"n": 99}), json!({"title": 5})] {
            expect(
                caller,
                Method::PATCH,
                &at,
                body,
                &[],
                pick(&[422]),
                &mut log,
            )
            .await;
        }
        // A group or list holding a hidden field: the Curator isn't among the hidden
        // field's writers, so a list (written whole) is refused it; a group merges.
        let want = pick(if author { &[422] } else { &[403, 422] });
        for body in [
            json!({"rows": [{"label": 7}]}),
            json!({"meta": {"note": ["x"]}}),
        ] {
            expect(caller, Method::PATCH, &at, body, &[], want, &mut log).await;
        }
        // Unique: a visible value someone else's document holds, and the hidden one.
        // A draft isn't held to unique values, its publish is: the Author's draft takes the
        // clash (and is put back), and anyone who may publish is refused it.
        let n = fx.next();
        let clash = json!({"code": "a"});
        if author {
            expect(caller, Method::PATCH, &at, clash, &[], &[200], &mut log).await;
            let back = json!({"code": "own"});
            expect(caller, Method::PATCH, &at, back, &[], &[200], &mut log).await;
        } else {
            let (id, _) = fx.fresh(&fx.w.site.admin, "clash").await;
            let fresh = format!("/api/vault/{id}");
            expect(
                caller,
                Method::PATCH,
                &fresh,
                clash,
                &[],
                pick(&[200]),
                &mut log,
            )
            .await;
            let publish = format!("{fresh}/publish");
            // A `write` key may not publish.
            let key = caller.label.contains("Key");
            let want = pick(if key { &[403] } else { &[409, 422] });
            expect(
                caller,
                Method::POST,
                &publish,
                Value::Null,
                &[],
                want,
                &mut log,
            )
            .await;
        }
        let theirs = fx
            .planted
            .lock()
            .unwrap()
            .iter()
            .find(|(p, _)| p == "other-draft")
            .unwrap()
            .1
            .clone();
        // Unique among drafts isn't checked: published a copy, a clash.
        let published = fx
            .planted
            .lock()
            .unwrap()
            .iter()
            .find(|(p, _)| p == "a-save2")
            .unwrap()
            .1
            .clone();
        for value in [published, theirs] {
            let body = json!({"title": "dup", "code": format!("dup{n}"), "secret": value});
            let raw = fx
                .check(
                    caller,
                    Method::POST,
                    "/api/vault",
                    Some(&body.to_string()),
                    &[],
                    &mut log,
                )
                .await;
            // Whatever it answers (a draft isn't checked for clashes), it says nothing
            // more; a created document is put back.
            if raw.status.is_success() {
                let id = id_of(&raw.json());
                fx.ok(Method::DELETE, &format!("/api/vault/{id}"), Value::Null)
                    .await;
            }
        }
        // Links: to nothing, and to a trashed document.
        let nothing = Uuid::now_v7().to_string();
        for body in [
            json!({"rel": nothing}),
            json!({"img": nothing}),
            json!({"rel": fx.trashed[0]}),
            json!({"body": links_to(&nothing)}),
        ] {
            expect(
                caller,
                Method::PATCH,
                &at,
                body,
                &[],
                pick(&[422]),
                &mut log,
            )
            .await;
        }
        // Stale: a copy saved since the one the client saw.
        let stale = [("tachyon-if-updated-at", "2000-01-01T00:00:00Z")];
        let body = json!({"title": "late"});
        expect(
            caller,
            Method::PATCH,
            &at,
            body,
            &stale,
            pick(&[409]),
            &mut log,
        )
        .await;
        // Bad requests and missing documents.
        for uri in [
            format!("{at}?depth=6"),
            format!("{at}?select[secret]=true&draft=true"),
            format!("{at}?populate[rel][secret]=true&draft=true"),
            format!("{at}?nope=1"),
            "/api/vault?where[secret][equals]=x".to_owned(),
            "/api/vault?sort=secret".to_owned(),
            format!("/api/vault/{other}/versions/{}", Uuid::now_v7()),
            format!("/api/vault/{other}/diff?from=nope&to=draft"),
        ] {
            fx.check(caller, Method::GET, &uri, None, &[], &mut log)
                .await;
        }
    }

    // A publish refused by the draft's own hidden value, which no longer fits its field;
    // and a delete refused because a document with canaries links to it.
    let curator = pick(&fx, &["Curator"]).remove(0);
    let (bad, _) = fx.fresh(&fx.w.site.admin, "invalid-draft").await;
    sqlx::query(
        "UPDATE documents SET draft = draft || jsonb_build_object('secret', jsonb_build_array($1::text))
         WHERE id = $2",
    )
    .bind(fx.plant("invalid-stored"))
    .bind(bad.parse::<Uuid>().unwrap())
    .execute(&pool)
    .await
    .unwrap();
    let at = format!("/api/vault/{bad}");
    let raw = expect(
        &curator,
        Method::POST,
        &format!("{at}/publish"),
        Value::Null,
        &[],
        &[422],
        &mut log,
    )
    .await;
    assert!(
        !String::from_utf8_lossy(&raw.bytes).contains("secret"),
        "the refusal names a field the Curator can't read: {:?}",
        raw.json()
    );
    expect(
        &curator,
        Method::PATCH,
        &at,
        json!({"title": "x"}),
        &[],
        &[200, 422],
        &mut log,
    )
    .await;
    let n = fx.next();
    let target = id_of(
        &fx.ok(
            Method::POST,
            "/api/rel",
            json!({"title": "gone", "secret": fx.plant(&format!("rel-trashed{n}"))}),
        )
        .await,
    );
    fx.ok(
        Method::POST,
        &format!("/api/rel/{target}/publish"),
        Value::Null,
    )
    .await;
    let (linked, _) = fx.fresh(&fx.w.site.admin, "links-gone").await;
    let at = format!("/api/vault/{linked}");
    fx.ok(Method::PATCH, &at, json!({"rel": target})).await;
    fx.ok(Method::POST, &format!("{at}/publish"), Value::Null)
        .await;
    // Deleting a linked document is refused, naming who links to it.
    let gone = format!("/api/rel/{target}");
    for caller in &callers {
        let raw = fx
            .check(caller, Method::DELETE, &gone, None, &[], &mut log)
            .await;
        let want: &[u16] = match caller.label.as_str() {
            "Curator" | "CuratorKey(write)" => &[409],
            _ => &[401, 403, 404],
        };
        assert!(
            want.contains(&raw.status.as_u16()),
            "DELETE {gone} as {}: {} {:?}",
            caller.label,
            raw.status,
            raw.json()
        );
        fx.check(
            caller,
            Method::GET,
            &format!("{gone}/references"),
            None,
            &[],
            &mut log,
        )
        .await;
        fx.check(
            caller,
            Method::GET,
            &format!("{at}?draft=true&depth=2"),
            None,
            &[],
            &mut log,
        )
        .await;
    }

    // Job errors (S8): the problem is filtered for a viewer who can't read the field, and
    // `last_error` (which may hold a Postgres detail with the value) is never shown, to
    // anyone, the Admin included.
    let admin = admin_caller(&fx);
    for caller in [&curator, &admin] {
        let list = fx
            .check(
                caller,
                Method::GET,
                "/api/admin/jobs?state=failed",
                None,
                &[],
                &mut log,
            )
            .await;
        assert_eq!(list.status, 200, "{}", caller.label);
        for job in &fx.jobs {
            let one = fx
                .check(
                    caller,
                    Method::GET,
                    &format!("/api/admin/jobs/{job}"),
                    None,
                    &[],
                    &mut log,
                )
                .await;
            assert_eq!(one.status, 200, "{}: {:?}", caller.label, one.json());
            let error = &one.json()["error"];
            assert!(error["code"].is_string(), "{error}");
            // Both fail on the hidden `secret`: a snapshot that isn't text, and a clash.
            assert_eq!(error["code"], "invalid", "{error}");
            if caller.label == "Curator" {
                assert_eq!(error["problem"]["hiddenErrors"], 1, "{error}");
                assert_eq!(error["problem"]["errors"], json!([]), "{error}");
                assert!(!error.to_string().contains("secret"), "{error}");
            }
            let raw = fx
                .check(
                    caller,
                    Method::GET,
                    &format!("/api/admin/jobs/{job}"),
                    None,
                    &[],
                    &mut log,
                )
                .await;
            assert!(!String::from_utf8_lossy(&raw.bytes).contains("last_error"));
        }
    }
    // Admins pass every field rule; the job answers still mustn't carry a value, so the
    // Admin's answers above count as leaks too.
    log.assert_clean("the error paths");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn versions_diffs_trash_and_history_never_carry_it(pool: PgPool) {
    let fx = fixtures(pool).await;
    let mut log = Log::default();
    let callers = pick(
        &fx,
        &[
            "Anonymous",
            "Viewer",
            "Author",
            "AuthorKey(write)",
            "Curator",
            "CuratorKey(admin)",
            "CuratorKey(read:drafts)",
            "CuratorShareLink(a)",
            "CuratorPreviewToken(a)",
        ],
    );
    let mut requests = Vec::new();
    let get = |uri: String| (Method::GET, uri, None);
    // Every pair of versions, both ways, and each against both copies.
    let mut docs: Vec<(String, String)> = fx
        .docs
        .values()
        .map(|id| (format!("/api/vault/{id}"), id.clone()))
        .collect();
    docs.extend(
        fx.rel
            .iter()
            .map(|id| (format!("/api/rel/{id}"), id.clone())),
    );
    docs.push((format!("/api/globals/{GLOBAL}"), GLOBAL.to_owned()));
    for (at, id) in &docs {
        let vs = &fx.versions[id];
        assert!(!vs.is_empty(), "{at} has no versions");
        for q in ["", "?limit=1", "?limit=1&page=2", "?limit=100"] {
            requests.push(get(format!("{at}/versions{q}")));
        }
        for v in vs {
            requests.push(get(format!("{at}/versions/{v}")));
            for to in vs.iter().map(String::as_str).chain(["draft", "published"]) {
                requests.push(get(format!("{at}/diff?from={v}&to={to}")));
            }
        }
        for (from, to) in [("draft", "published"), ("published", "draft")] {
            requests.push(get(format!("{at}/diff?from={from}&to={to}")));
        }
    }
    for c in [VAULT, REL, MEDIA] {
        for q in ["", "?sort=deletedAt", "?sort=-deletedAt", "?limit=1&page=2"] {
            requests.push(get(format!("/api/{c}/trash{q}")));
        }
    }
    for id in &fx.trashed {
        for q in ["", "?draft=true", "?trashed=true"] {
            requests.push(get(format!("/api/vault/{id}{q}")));
        }
        requests.push(get(format!("/api/vault/{id}/versions")));
        for v in fx.versions.get(id).into_iter().flatten() {
            requests.push(get(format!("/api/vault/{id}/versions/{v}")));
        }
    }
    each(&fx, &callers, &requests, &mut log).await;

    // Writes into history: restoring each version, and from the trash, on fixtures each
    // caller has alone.
    for caller in &callers {
        let (id, versions) = fx.fresh(&caller.writer, "history").await;
        for v in &versions {
            let uri = format!("/api/vault/{id}/versions/{v}/restore");
            fx.check(caller, Method::POST, &uri, None, &[], &mut log)
                .await;
            let uri = format!("/api/vault/{id}/diff?from={v}&to=draft");
            fx.check(caller, Method::GET, &uri, None, &[], &mut log)
                .await;
        }
        let gone = fx.fresh_trashed(&caller.writer, "history-trash").await;
        let uri = format!("/api/vault/trash/{gone}/restore");
        fx.check(caller, Method::POST, &uri, None, &[], &mut log)
            .await;
        fx.check(
            caller,
            Method::DELETE,
            &format!("/api/vault/{id}"),
            None,
            &[],
            &mut log,
        )
        .await;
        fx.check(caller, Method::GET, "/api/vault/trash", None, &[], &mut log)
            .await;
    }

    // The Curator did reach them: versions and trash answered it.
    let curator = pick(&fx, &["Curator"]).remove(0);
    let a = &fx.docs["a"];
    for uri in [
        format!("/api/vault/{a}/versions"),
        format!("/api/vault/{a}/versions/{}", fx.versions[a][0]),
        "/api/vault/trash".to_owned(),
    ] {
        let raw = fx
            .check(&curator, Method::GET, &uri, None, &[], &mut log)
            .await;
        assert_eq!(raw.status, 200, "{uri}: {:?}", raw.json());
    }
    // And the Admin sees what was hidden from it.
    let seen = admin_sees_versions(&fx, a).await;
    assert!(seen.contains("a-save1"), "{seen:?}");
    let seen = admin_sees(&fx, Method::GET, "/api/vault/trash", None).await;
    assert!(seen.iter().any(|p| p.starts_with("trashed")), "{seen:?}");
    log.assert_clean("versions, diffs, trash and history");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn every_populate_and_join_depth_hides_it(pool: PgPool) {
    let fx = fixtures(pool).await;
    let mut log = Log::default();
    let callers = pick(
        &fx,
        &[
            "Anonymous",
            "Viewer",
            "Author",
            "Curator",
            "CuratorKey(read:drafts)",
            "CuratorShareLink(a)",
            "CuratorPreviewToken(a)",
            "CuratorShareLink(global)",
        ],
    );
    let a = &fx.docs["a"];
    let r1 = &fx.rel[0];
    let mut uris = Vec::new();
    for depth in 0..=5 {
        for draft in ["", "&draft=true"] {
            for extra in [
                "",
                "&joins=false",
                "&format=html",
                "&format=markdown",
                "&format=text",
                "&populate[rel][secret]=true",
                "&populate[media][secret]=true",
                "&populate[rel][title]=true",
                "&joins[backlinks][limit]=100",
            ] {
                let q = format!("depth={depth}{draft}{extra}");
                for at in [
                    format!("/api/vault/{a}"),
                    "/api/vault".to_owned(),
                    format!("/api/rel/{r1}"),
                    "/api/rel".to_owned(),
                    format!("/api/{MEDIA}/{}", fx.media),
                    format!("/api/globals/{GLOBAL}"),
                ] {
                    uris.push(format!("{at}?{q}"));
                }
            }
        }
    }
    let requests: Vec<_> = uris.into_iter().map(|u| (Method::GET, u, None)).collect();
    each(&fx, &callers, &requests, &mut log).await;

    // Live preview fills in links from what's sent, at each depth.
    let live_callers = pick(&fx, &["Viewer", "Author", "Curator"]);
    for caller in &live_callers {
        for depth in 0..=5 {
            for (uri, data) in [
                (
                    format!("/api/vault/{a}/live-preview"),
                    json!({"title": "hi", "rel": r1, "img": fx.media, "body": links_to(r1)}),
                ),
                (
                    format!("/api/globals/{GLOBAL}/live-preview"),
                    json!({"title": "hi", "rel": r1}),
                ),
            ] {
                let body = json!({"data": data, "depth": depth}).to_string();
                fx.check(caller, Method::POST, &uri, Some(&body), &[], &mut log)
                    .await;
            }
        }
    }

    // It reached them: the Curator's depth 5 holds the whole chain's titles, and the
    // Admin sees each link's canary exactly from its depth on.
    let curator = pick(&fx, &["Curator"]).remove(0);
    let raw = fx
        .check(
            &curator,
            Method::GET,
            &format!("/api/vault/{a}?depth=5"),
            None,
            &[],
            &mut log,
        )
        .await;
    let body = String::from_utf8_lossy(&raw.bytes).into_owned();
    for k in 1..=CHAIN {
        assert!(
            body.contains(&format!("rel {k}")),
            "depth 5 misses rel {k}: {body}"
        );
    }
    for depth in 0..=CHAIN {
        let seen = admin_sees(
            &fx,
            Method::GET,
            &format!("/api/vault/{a}?depth={depth}"),
            None,
        )
        .await;
        for k in 1..=CHAIN {
            let place = format!("rel{k}-published");
            assert_eq!(
                seen.contains(&place),
                k <= depth,
                "depth {depth}, {place}: {seen:?}"
            );
        }
    }
    let seen = admin_sees(&fx, Method::GET, &format!("/api/rel/{r1}?depth=1"), None).await;
    assert!(
        seen.contains("a-save2"),
        "the join shows `a` to the Admin: {seen:?}"
    );
    log.assert_clean("populate and joins");
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_author_never_sees_another_authors_canary(pool: PgPool) {
    let fx = fixtures(pool).await;
    let mut log = Log::default();
    let authors = pick(&fx, &["Author", "Bearer(author)", "AuthorKey(write)"]);
    sweep(&fx, &authors, &mut log).await;

    // What the Author may do on its own document and on `author2`'s, in every copy.
    let (own, other) = (&fx.docs["own"], &fx.docs["other"]);
    let mut requests = Vec::new();
    for id in [own, other] {
        let at = format!("/api/vault/{id}");
        for q in [
            "",
            "?draft=true",
            "?depth=5&draft=true",
            "?format=html&draft=true",
        ] {
            requests.push((Method::GET, format!("{at}{q}"), None));
        }
        requests.push((Method::GET, format!("{at}/versions"), None));
        for v in &fx.versions[id] {
            requests.push((Method::GET, format!("{at}/versions/{v}"), None));
            requests.push((Method::GET, format!("{at}/diff?from={v}&to=draft"), None));
        }
        requests.push((Method::GET, format!("{at}/references"), None));
        requests.push((Method::PATCH, at.clone(), Some(json!({"title": "mine?"}))));
    }
    for q in [
        "",
        "?draft=true",
        "?depth=5&draft=true",
        "?where[title][equals]=Other&draft=true",
    ] {
        requests.push((Method::GET, format!("/api/vault{q}"), None));
    }
    requests.push((Method::GET, "/api/vault/trash".into(), None));
    each(&fx, &authors, &requests, &mut log).await;

    // The Author reached its own: drafts and versions answered it.
    let author = &authors[0];
    for uri in [
        format!("/api/vault/{own}?draft=true"),
        format!("/api/vault/{own}/versions"),
        format!("/api/vault/{other}"),
    ] {
        let raw = fx
            .check(author, Method::GET, &uri, None, &[], &mut log)
            .await;
        assert_eq!(raw.status, 200, "{uri}: {:?}", raw.json());
    }
    let seen = admin_sees_versions(&fx, other).await;
    assert!(seen.contains("author2-wrote"), "{seen:?}");
    log.assert_clean("an Author's view");
}

#[test]
fn needles_find_a_canary_in_base64_at_any_offset() {
    let value = "CANARY-x-0123abcd";
    for pad in ["", "a", "ab"] {
        for engine in [
            base64::engine::general_purpose::STANDARD,
            base64::engine::general_purpose::URL_SAFE_NO_PAD,
        ] {
            let encoded = engine.encode(format!("{pad}{value}"));
            assert!(
                needles(value).iter().any(|n| encoded.contains(n.as_str())),
                "{pad:?}: {encoded}"
            );
        }
    }
}
