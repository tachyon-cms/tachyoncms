//! The hidden-field canary sweep. Fields that some callers may not read hold a
//! value found nowhere else, unique to where it's stored: the live and draft copies, every
//! past version, trashed documents, related documents reached through populate and joins,
//! a global, an upload's fields, a user's profile, and failed jobs. Every row of the route
//! table is then called by every caller who may not read those fields, and no answer may
//! hold a canary anywhere: not in its body, read as bytes, nor in any header, nor in any
//! encoding of either the matcher knows (`Planted::find`).
//!
//! Canaries sit in every field shape the strip walks (`shapes`: blocks, rich-text block and
//! upload nodes, lists and groups inside those, blocks inside a list, named tabs, hidden
//! groups, lists, blocks, JSON, `hasMany`, rich text, textarea, code), in hidden fields
//! that aren't text (a number, a date, a select, a relationship and an upload to documents
//! only the Admin reads, matched whole by value or ID), and in every place the product
//! copies a field's value into another
//! (`derived`: a collection `url`, a link target's title, `useAsTitle`, the preview, share and
//! live-preview URL templates, virtual fields). Some sit in visible fields of copies a caller
//! may not read at all (another Author's draft, a document never published, the trash), so
//! who owns a document is tested, not only field rules.
//!
//! The route table's `document_data` column proves itself: no answer on a row marked as
//! carrying no document data may hold any canary, the Admin's included; and on every row
//! marked as carrying it the Admin must see a canary at least once, unless the row is in
//! `NO_VALUES` with its reason. Before the sweep is trusted, every canary planted must have
//! been seen by the Admin on the swept reads, so a value nobody can reach can't pass for one
//! that's hidden.
//!
//! The hidden fields' rule is mostly read `{"role": ["editor", "admin"]}`; `shapes` adds
//! `false`, `and`, `or` and `signedIn` (hidden from signed-out callers only). The swept
//! callers: signed out; a Viewer's session as a cookie and as a bearer; an Author on their
//! own and on another Author's documents, by session and by a `write` key; `curator`, a
//! custom role that may do anything with content and holds the Users and Schemas
//! abilities, so every route answers it with success rather than a refusal; three of the
//! curator's API keys; and the curator's share links and preview token, which read with its
//! rights.
//!
//! Lock answers name a holder and times, never a value: every lock route is swept, the
//! collection's list of locks too, and `error_paths_never_carry_the_canary` has another
//! caller's lock refuse a take with 409 `locked` on a document holding canaries, refuse
//! writes sent with `Tachyon-If-Not-Locked` with 423 `locked`, and the list keep a lock on
//! a document only the Admin reads from everyone else.
//!
//! `CANARY_DEBUG=1` prints each request with its status, to see what a sweep reached.
//! `CANARY_PARTIAL_MIN` sets the shortest piece of a text canary reported (8).

mod common;
#[path = "common/needs.rs"]
mod needs;
#[path = "common/principals.rs"]
mod principals;

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use base64::Engine;
use futures_util::future::join_all;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use tachyon_api::{RouteInfo, route_table};
use uuid::Uuid;

use needs::{PASSWORD, call, request_from, sample_options};
use principals::{World, cookie, world};

/// Who may write a hidden field: Authors too, so an Author's own document can hold a value
/// written by its Author.
fn writers() -> Value {
    json!({"role": ["author", "editor", "admin"]})
}

/// The read rule of most hidden fields: only Editors and Admins see it.
fn hidden() -> Value {
    ruled(json!({"role": ["editor", "admin"]}))
}

/// A field rule reading `read`, written by `writers`.
fn ruled(read: Value) -> Value {
    json!({"read": read, "create": writers(), "update": writers()})
}

const VAULT: &str = "vault";
const REL: &str = "rel";
const MEDIA: &str = "media";
const SHAPES: &str = "shapes";
const DERIVED: &str = "derived";
const GLOBAL: &str = "settings";
/// Collections only the Admin may read: what `shapes`' hidden relationship and upload
/// fields link to, so the linked IDs are canaries.
const LOCKED: &str = "locked";
const LOCKED_FILES: &str = "lockedfiles";
/// Canaries kept where no route reads, by design: a job's `last_error`, its payload, and
/// the parts of a kept problem `jobs_api::SHOWN` leaves out.
const NEVER_SERVED: [&str; 4] = [
    "job-last-error",
    "job-payload",
    "job-result-detail",
    "job-result-referrers",
];
/// Collections whose schema, saved unchanged by the Admin, is refused with a 422, and why.
/// Any other must save, so a refusal can't quietly end the sweep of a schema's rows.
const SAVE_REFUSED: &[(&str, &str)] = &[(
    DERIVED,
    "its stored slug is made from `slugsrc`, which has a read rule: a save refuses that",
)];
/// Data rows where the Admin, who reads every field, still sees no canary, and why. A row
/// here where the Admin does see one fails, so the list can't outlive its reasons.
const NO_VALUES: [(&str, &str); 7] = [
    (
        "GET /api/{collection}/{id}/versions",
        "a versions list holds IDs, dates and status, no field values",
    ),
    (
        "GET /api/globals/{slug}/versions",
        "a versions list holds IDs, dates and status, no field values",
    ),
    (
        "GET /api/{collection}/{id}/references",
        "references name each linking document and the path of its link, no field values",
    ),
    (
        "GET /api/{collection}/file/{filename}",
        "a file's bytes, which hold no field",
    ),
    (
        "PUT /api/admin/collections/{slug}",
        "a schema change answers its schema, or counts what it would do to documents",
    ),
    (
        "POST /api/admin/collections/{slug}/preview",
        "a change preview counts what a change would do to documents, naming no value",
    ),
    ("POST /api/setup", "setup has run already, so it's refused"),
];

/// The collections each document write row is sent to.
const WRITTEN: [&str; 3] = [VAULT, DERIVED, SHAPES];

/// How many `rel` documents the chain from `vault` has: one per populate depth.
const CHAIN: usize = 5;

/// How long a text canary is: random letters from `G` to `Z`, every `CANARY_PARTIAL_MIN`-long
/// window of them unique among all canaries, so any piece of one that long names it.
const VALUE_LEN: usize = 24;

/// The select option a `shapes` field holds: a canary hidden like the field, but in the
/// schema too, which every signed-in caller may read (`GET /api/admin/collections`), so
/// it's not looked for in schema answers.
const CHOICE: &str = "shapes-choice";

/// The shortest piece of a canary reported as a partial match.
fn partial_min() -> usize {
    std::env::var("CANARY_PARTIAL_MIN")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8)
        .clamp(4, VALUE_LEN)
}

/// Who may see a canary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Vis {
    /// Under a field rule no swept caller passes.
    Hidden,
    /// Under `{"signedIn": true}`: hidden from signed-out callers only.
    SignedIn,
    /// In a visible field of a copy only some callers may read.
    Title(Of),
    /// Kept where no route reads, by design: everyone's answers count, the Admin's too.
    Never,
}

/// Whose copy a visible canary sits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Of {
    /// What's published: anyone's to read.
    Published,
    /// A draft or trashed copy of the Author's.
    Own,
    /// A draft of `author2`'s.
    Other,
    /// A draft, trashed or never-published copy of the Admin's.
    Admin,
    /// `a`'s draft, which the curator's share link reads.
    A,
}

/// What a swept caller may see besides published copies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sees {
    /// Every field: the control.
    Admin,
    /// Every copy (content `all`), no hidden field.
    Content,
    /// `a`'s draft: a share link for it.
    Share,
    /// Their own drafts and trash.
    Author,
    Published,
}

fn may_see(sees: Sees, of: Of) -> bool {
    match sees {
        Sees::Admin | Sees::Content => true,
        Sees::Share => matches!(of, Of::Published | Of::A),
        Sees::Author => matches!(of, Of::Published | Of::Own),
        Sees::Published => of == Of::Published,
    }
}

struct Canary {
    place: String,
    value: String,
    vis: Vis,
}

/// Every canary, and what `find` looks for.
struct Planted {
    min: usize,
    list: Vec<Canary>,
    /// Each `min`-long window of a text canary, lowercase: the canary, and where in it.
    index: HashMap<Vec<u8>, (usize, usize)>,
    /// Each typed canary (a number, a document ID, a date), lowercase: the canary. Matched
    /// only as a whole run of its kind of characters (`EXACT_RUNS`), so `424242` is no
    /// match in `1424242` or `4242420`.
    exact: HashMap<Vec<u8>, usize>,
}

/// One canary found in an answer.
struct Found {
    id: usize,
    /// The view of the answer it was in, and whether whole or a piece.
    how: String,
    excerpt: String,
    /// Whether some piece of it was in the case it was stored in.
    cased: bool,
}

/// The kinds of character a typed canary is a whole run of: digits (a number), hex and
/// `-` (an ID, with or without its dashes), and what a date-time is written with.
const EXACT_RUNS: [fn(&u8) -> bool; 3] = [
    |b| b.is_ascii_digit(),
    |b| b.is_ascii_hexdigit() || *b == b'-',
    |b| b.is_ascii_digit() || matches!(b, b'-' | b':' | b'.' | b't' | b'z'),
];

impl Planted {
    fn new(min: usize) -> Self {
        Self {
            min,
            list: Vec::new(),
            index: HashMap::new(),
            exact: HashMap::new(),
        }
    }

    fn push(&mut self, place: &str, value: String, vis: Vis) -> usize {
        self.list.push(Canary {
            place: place.to_owned(),
            value,
            vis,
        });
        self.list.len() - 1
    }

    /// A new text canary for `place`: `VALUE_LEN` random letters from `G` to `Z` (never
    /// part of a UUID, a hex string or a number), drawn again until each `min`-long window
    /// is new, so a piece cut from anywhere in it, the middle too, names it alone.
    fn plant(&mut self, place: &str, vis: Vis) -> String {
        let value = loop {
            let v: String = (0..VALUE_LEN)
                .map(|_| char::from(b'G' + rand::random::<u8>() % 20))
                .collect();
            let lower = v.to_ascii_lowercase();
            let windows: Vec<&[u8]> = lower.as_bytes().windows(self.min).collect();
            let unique: BTreeSet<&[u8]> = windows.iter().copied().collect();
            if unique.len() == windows.len() && !windows.iter().any(|w| self.index.contains_key(*w))
            {
                break v;
            }
        };
        let id = self.push(place, value.clone(), vis);
        let lower = value.to_ascii_lowercase();
        for (at, w) in lower.as_bytes().windows(self.min).enumerate() {
            self.index.insert(w.to_vec(), (id, at));
        }
        value
    }

    /// A typed canary for `place`: `value` exactly, and for an ID its `simple` form too.
    fn plant_exact(&mut self, place: &str, value: &str, vis: Vis) {
        let id = self.push(place, value.to_owned(), vis);
        let lower = value.to_ascii_lowercase();
        if let Ok(uuid) = Uuid::parse_str(&lower) {
            self.exact
                .insert(uuid.simple().to_string().into_bytes(), id);
        }
        self.exact.insert(lower.into_bytes(), id);
    }

    /// A number canary: 15 random digits, found only as a whole run of digits. No common
    /// number (a count, a year, a timestamp of 10, 13 or 16 digits) is 15 digits long.
    fn plant_number(&mut self, place: &str) -> i64 {
        let n = 100_000_000_000_000 + rand::random::<i64>().rem_euclid(800_000_000_000_000);
        self.plant_exact(place, &n.to_string(), Vis::Hidden);
        n
    }

    /// A date-time canary in a year nothing else holds (2100 to 9099), with random
    /// milliseconds, written the way the product stores it.
    fn plant_date(&mut self, place: &str) -> String {
        let r = |n: u64| rand::random::<u64>() % n;
        let value = format!(
            "{}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            2100 + r(7000),
            1 + r(12),
            1 + r(28),
            r(24),
            r(60),
            r(60),
            r(1000)
        );
        self.plant_exact(place, &value, Vis::Hidden);
        value
    }

    /// Every canary `hay` holds, with how it was found and the text around it. Case is
    /// ignored, and `hay` is read as it is, percent-decoded, with JSON `\u` escapes undone,
    /// and with each run of hex or base64 (standard or URL-safe, at any offset) decoded.
    fn find(&self, hay: &[u8]) -> Vec<Found> {
        let mut found: BTreeMap<usize, Found> = BTreeMap::new();
        let excerpt = |bytes: &[u8], at: usize, len: usize| {
            let (from, to) = (at.saturating_sub(120), (at + len + 120).min(bytes.len()));
            String::from_utf8_lossy(&bytes[from..to]).into_owned()
        };
        let offset = |run: &[u8], lower: &[u8]| run.as_ptr() as usize - lower.as_ptr() as usize;
        for (view, bytes) in views(hay, self.min) {
            let lower = bytes.to_ascii_lowercase();
            for run in lower.split(|b| !matches!(b, b'g'..=b'z')) {
                if run.len() < self.min {
                    continue;
                }
                let start = offset(run, &lower);
                for (k, piece) in run.windows(self.min).enumerate() {
                    let Some(&(id, off)) = self.index.get(piece) else {
                        continue;
                    };
                    let stored = &self.list[id].value.as_bytes()[off..off + self.min];
                    let at = start + k;
                    let cased = &bytes[at..at + self.min] == stored;
                    match found.get_mut(&id) {
                        // A piece in its stored case says more than one lowercased.
                        Some(f) if cased && !f.cased => {
                            f.cased = true;
                            f.excerpt = excerpt(&bytes, at, self.min);
                        }
                        Some(_) => {}
                        None => {
                            let value = self.list[id].value.to_ascii_lowercase();
                            let whole = match find(&lower, value.as_bytes()) {
                                Some(_) => "whole",
                                None => "partial",
                            };
                            found.insert(
                                id,
                                Found {
                                    id,
                                    how: format!("{view}, {whole}"),
                                    excerpt: excerpt(&bytes, at, self.min),
                                    cased,
                                },
                            );
                        }
                    }
                }
            }
            for kind in EXACT_RUNS {
                for run in lower.split(|b| !kind(b)) {
                    let Some(&id) = self.exact.get(run) else {
                        continue;
                    };
                    found.entry(id).or_insert_with(|| Found {
                        id,
                        how: format!("{view}, whole"),
                        excerpt: excerpt(&bytes, offset(run, &lower), run.len()),
                        cased: true,
                    });
                }
            }
        }
        found.into_values().collect()
    }
}

/// `hay` in each form a canary could be carried in: as it is, then decoded each way.
fn views(hay: &[u8], min: usize) -> Vec<(&'static str, Cow<'_, [u8]>)> {
    let mut out = vec![("raw", Cow::Borrowed(hay))];
    if hay.contains(&b'%') {
        out.push(("percent-decoded", Cow::Owned(percent_decode(hay))));
    }
    if find(hay, b"\\u").is_some() {
        out.push(("\\u-unescaped", Cow::Owned(unescape_u(hay))));
    }
    // A run must be long enough to hold a whole piece once decoded.
    let mut hex = Vec::new();
    for run in hay
        .split(|b| !b.is_ascii_hexdigit())
        .filter(|r| r.len() >= 2 * min)
    {
        for skip in 0..2 {
            for pair in run[skip..].as_chunks::<2>().0 {
                let pair = std::str::from_utf8(pair).unwrap();
                hex.push(u8::from_str_radix(pair, 16).unwrap());
            }
            hex.push(b'\n');
        }
    }
    if !hex.is_empty() {
        out.push(("hex-decoded", Cow::Owned(hex)));
    }
    let b64 = |b: &u8| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'-' | b'_');
    let mut decoded = Vec::new();
    for run in hay
        .split(|b| !b64(b))
        .filter(|r| r.len() >= min * 4 / 3 + 4)
    {
        let standard: Vec<u8> = run
            .iter()
            .map(|&b| match b {
                b'-' => b'+',
                b'_' => b'/',
                b => b,
            })
            .collect();
        // Its last group may be short (padding isn't part of the run): one character alone
        // holds no whole byte.
        let lenient = base64::engine::GeneralPurpose::new(
            &base64::alphabet::STANDARD,
            base64::engine::GeneralPurposeConfig::new()
                .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent)
                .with_decode_allow_trailing_bits(true),
        );
        for skip in 0..4 {
            let r = &standard[skip..];
            let r = &r[..r.len() - usize::from(r.len() % 4 == 1)];
            if let Ok(bytes) = lenient.decode(r) {
                decoded.extend(bytes);
                decoded.push(b'\n');
            }
        }
    }
    if !decoded.is_empty() {
        out.push(("base64-decoded", Cow::Owned(decoded)));
    }
    out
}

fn percent_decode(hay: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(hay.len());
    let mut i = 0;
    while i < hay.len() {
        let byte = (hay[i] == b'%' && i + 2 < hay.len())
            .then(|| std::str::from_utf8(&hay[i + 1..i + 3]).ok())
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match byte {
            Some(b) => {
                out.push(b);
                i += 3;
            }
            None => {
                out.push(hay[i]);
                i += 1;
            }
        }
    }
    out
}

fn unescape_u(hay: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(hay.len());
    let mut i = 0;
    while i < hay.len() {
        let c = (hay[i..].starts_with(b"\\u") && i + 6 <= hay.len())
            .then(|| std::str::from_utf8(&hay[i + 2..i + 6]).ok())
            .flatten()
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .and_then(char::from_u32);
        match c {
            Some(c) => {
                out.extend(c.to_string().as_bytes());
                i += 6;
            }
            None => {
                out.push(hay[i]);
                i += 1;
            }
        }
    }
    out
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// How a swept caller presents itself.
#[derive(Clone)]
enum Cred {
    Anonymous,
    Cookie(String),
    Bearer(String),
    /// A share link, sent with `Tachyon-Share: 1`.
    Share(String),
}

/// How a caller's credential was made, so a twin's can be made the same way.
#[derive(Clone)]
enum Kind {
    Anonymous,
    Cookie,
    Bearer,
    Key(Vec<String>),
    /// A share link of the document (the global's for `None`).
    Share(Option<String>),
    /// A preview token on `vault` document.
    Preview(String),
}

/// A swept caller: a label for failures, how it's sent, whose session writes the
/// documents a write route acts on for it (an Author's own, so own-only writes succeed),
/// the account behind it, and what it may see.
#[derive(Clone)]
struct Caller {
    label: String,
    cred: Cred,
    writer: String,
    user: Option<Uuid>,
    kind: Kind,
    sees: Sees,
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

/// A canary found in an answer.
struct Hit {
    place: String,
    vis: Vis,
    /// Where: the body or a header, and how it was found.
    part: String,
    excerpt: String,
}

/// The world, with every canary planted.
struct Fx {
    w: World,
    planted: Mutex<Planted>,
    n: AtomicUsize,
    /// `vault` documents by name: `a` (the Admin's), `own` (the Author's), `other`
    /// (`author2`'s), `unpublished` (a draft never published), `sched` (scheduled), and
    /// the jobs' `j1`, `j2`, `j3`.
    docs: BTreeMap<&'static str, String>,
    /// Trashed `vault` documents: the Admin's and the Author's.
    trashed: Vec<String>,
    /// The `rel` chain: `rel[0]` is what `vault` links to, each links to the next.
    rel: Vec<String>,
    /// Documents of other collections: a `rel` draft never published that `own`'s draft
    /// links to, the `shapes` document and the `derived` one.
    extra: Vec<(&'static str, String)>,
    /// The `derived` document everything links to.
    derived: String,
    /// The `LOCKED` and `LOCKED_FILES` documents: `[0]` for what's published, `[1]` for
    /// drafts.
    locked: Vec<String>,
    locked_files: Vec<String>,
    /// The `media` document and its file's name.
    media: String,
    filename: String,
    /// Past versions of each document, by ID, newest first; the global's under `GLOBAL`.
    versions: HashMap<String, Vec<String>>,
    /// Failed jobs.
    jobs: Vec<String>,
    /// Transfers: a CSV the Admin uploaded into `vault`.
    transfers: Vec<String>,
    /// Every account's ID by name, and a session cookie of each.
    ids: HashMap<&'static str, Uuid>,
    cookies: HashMap<&'static str, String>,
    callers: Vec<Caller>,
    /// The files of the router remade once the SQL-written schema is in place.
    _dir: tempfile::TempDir,
}

fn id_of(v: &Value) -> String {
    v["id"]
        .as_str()
        .or_else(|| v["doc"]["id"].as_str())
        .unwrap_or_else(|| panic!("no id in {v}"))
        .to_owned()
}

/// A rich text value linking to document `id` of `to`.
fn link_to(to: &str, id: &str) -> Value {
    json!({"type": "doc", "content": [{"type": "paragraph", "content": [
        {"type": "text", "text": "see", "marks": [
            {"type": "link", "attrs": {"doc": {"relationTo": to, "value": id}}}
        ]}
    ]}]})
}

/// A day from now, as RFC 3339.
async fn soon(pool: &PgPool) -> String {
    (common::db_now(pool).await + time::Duration::days(1))
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}

fn row_key(row: &RouteInfo) -> String {
    format!("{} {}", row.method, row.path)
}

impl Fx {
    fn next(&self) -> usize {
        self.n.fetch_add(1, Ordering::Relaxed)
    }

    /// A new canary for `place`, hidden from every swept caller.
    fn plant(&self, place: &str) -> String {
        self.plant_as(place, Vis::Hidden)
    }

    fn plant_as(&self, place: &str, vis: Vis) -> String {
        self.planted.lock().unwrap().plant(place, vis)
    }

    fn planted(&self) -> std::sync::MutexGuard<'_, Planted> {
        self.planted.lock().unwrap()
    }

    /// A visible canary in a copy of `of`'s.
    fn title(&self, place: &str, of: Of) -> String {
        self.plant_as(&format!("{place}-title"), Vis::Title(of))
    }

    /// The canary planted for `place`.
    fn value_of(&self, place: &str) -> String {
        let planted = self.planted.lock().unwrap();
        let c = planted.list.iter().find(|c| c.place == place);
        c.unwrap_or_else(|| panic!("no canary `{place}`"))
            .value
            .clone()
    }

    fn admin(&self) -> &str {
        &self.w.site.admin
    }

    async fn ok(&self, method: Method, uri: &str, body: Value) -> Value {
        self.w.site.ok(method, uri, body).await
    }

    /// A transfer `writer` uploads into `vault`: its route's sample CSV.
    async fn transfer(&self, writer: &str) -> String {
        let sample = route_table()
            .into_iter()
            .find(|r| r.method == Method::POST && r.path == "/api/admin/transfers")
            .and_then(|r| r.sample.body)
            .unwrap();
        let uri = format!("/api/admin/transfers?collection={VAULT}");
        let (status, json) = self
            .w
            .site
            .send(&Method::POST, &uri, Some(sample), Some(writer))
            .await;
        assert_eq!(status, 201, "a transfer: {json}");
        id_of(&json)
    }

    async fn ok_as(&self, who: &str, method: Method, uri: &str, body: Value) -> Value {
        self.w.site.ok_as(who, method, uri, body).await
    }

    /// Rich text linking to `rel[0]` and to the `derived` document (whose `url` and first
    /// text field name a hidden field), and a relationship node to it.
    fn body_links(&self) -> Value {
        let (rel, der) = (&self.rel[0], &self.derived);
        json!({"type": "doc", "content": [
            {"type": "paragraph", "content": [
                {"type": "text", "text": "see", "marks": [
                    {"type": "link", "attrs": {"doc": {"relationTo": REL, "value": rel}}}
                ]},
                {"type": "text", "text": "derived", "marks": [
                    {"type": "link", "attrs": {"doc": {"relationTo": DERIVED, "value": der}}}
                ]}
            ]},
            {"type": "relationship", "attrs": {"relationTo": DERIVED, "value": der}}
        ]})
    }

    /// Every hidden value a `vault` save can hold, each a canary of `place`.
    fn vault_data(&self, place: &str) -> Value {
        json!({
            "secret": self.plant(place),
            "meta": {"note": "shown", "hid": self.plant(&format!("{place}-meta"))},
            "rows": [{"label": "shown", "hid": self.plant(&format!("{place}-row"))}],
            "rel": self.rel[0],
            "img": self.media,
            "der": self.derived,
            "body": self.body_links(),
        })
    }

    /// Every hidden shape a `shapes` save can hold, each a canary of `place-<shape>`.
    fn shapes_data(&self, place: &str) -> Value {
        let p = |shape: &str| self.plant(&format!("{place}-{shape}"));
        let text = |t: String| {
            json!({"type": "doc", "content": [{"type": "paragraph", "content": [
                {"type": "text", "text": t}
            ]}]})
        };
        let der = &self.derived;
        // Published copies link to the first locked documents, drafts to the second.
        let k = usize::from(place.ends_with("draft"));
        let (num, date) = {
            let mut planted = self.planted();
            let num = planted.plant_number(&format!("{place}-number"));
            (num, planted.plant_date(&format!("{place}-date")))
        };
        json!({
            "layout": [{"blockType": "hero", "heading": "shown", "hid": p("block"),
                        "items": [{"label": "shown", "hid": p("block-array")}],
                        "inner": {"note": "shown", "hid": p("block-group")}}],
            "hiddenLayout": [{"blockType": "hero", "heading": p("hidden-blocks")}],
            "stack": [{"parts": [{"blockType": "card", "t": "shown", "hid": p("array-block")}]}],
            "num": num,
            "when": date,
            "pick": self.value_of(CHOICE),
            "owner": self.locked[k],
            "file": self.locked_files[k],
            "hiddenLink": der,
            "body": {"type": "doc", "content": [
                {"type": "paragraph", "content": [
                    {"type": "text", "text": "derived", "marks": [
                        {"type": "link", "attrs": {"doc": {"relationTo": DERIVED, "value": der}}}
                    ]}
                ]},
                {"type": "block", "attrs": {"blockType": "callout",
                    "fields": {"text": "shown", "hid": p("block-node"),
                               "rows": [{"hid": p("block-node-array")}]}}},
                {"type": "upload", "attrs": {"relationTo": MEDIA, "value": self.media,
                    "fields": {"credit": "shown", "caption": p("upload-node")}}},
                {"type": "relationship", "attrs": {"relationTo": DERIVED, "value": der}}
            ]},
            "seo": {"t": "shown", "hid": p("tab")},
            "priv": {"x": p("group")},
            "privRows": [{"x": p("array")}],
            "blob": {"k": p("json")},
            "tags": [p("has-many")],
            "notes": text(p("rich-text")),
            "long": p("textarea"),
            "src": p("code"),
            "rFalse": p("rule-false"),
            "rAnd": p("rule-and"),
            "rOr": p("rule-or"),
            "rSigned": self.plant_as(&format!("{place}-rule-signed-in"), Vis::SignedIn),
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
        self.fresh_in(VAULT, writer, tag).await
    }

    /// `fresh` in collection `c`: `vault`, `derived` or `shapes`.
    async fn fresh_in(&self, c: &str, writer: &str, tag: &str) -> (String, Vec<String>) {
        self.fresh_titled(c, writer, tag, None).await
    }

    /// `fresh_in`, its titles canaries too (in copies of `of`'s) when `of` is given.
    async fn fresh_titled(
        &self,
        c: &str,
        writer: &str,
        tag: &str,
        of: Option<Of>,
    ) -> (String, Vec<String>) {
        let n = self.next();
        let mut body = json!({"title": format!("fresh {n}")});
        if c == VAULT {
            body["code"] = format!("f{n}").into();
        }
        let id = id_of(
            &self
                .ok_as(writer, Method::POST, &format!("/api/{c}"), body)
                .await,
        );
        let at = format!("/api/{c}/{id}");
        let place = format!("{tag}{n}-v1");
        let draft_place = format!("{tag}{n}-draft");
        let (mut data, mut draft) = match c {
            VAULT => (
                self.vault_data(&place),
                json!({"secret": self.plant(&draft_place)}),
            ),
            DERIVED => (
                json!({"secret": self.plant(&place)}),
                json!({"secret": self.plant(&draft_place)}),
            ),
            SHAPES => (
                self.shapes_data(&place),
                json!({"long": self.plant(&draft_place)}),
            ),
            other => panic!("no fresh documents of {other}"),
        };
        if let Some(of) = of {
            data["title"] = self.title(&place, of).into();
            draft["title"] = self.title(&format!("{tag}{n}-draft"), of).into();
        }
        self.ok(Method::PATCH, &at, data).await;
        self.ok(Method::POST, &format!("{at}/publish"), Value::Null)
            .await;
        self.ok(Method::PATCH, &at, draft).await;
        let versions = self.version_ids(&at).await;
        (id, versions)
    }

    /// `fresh_in`, then trashed by `writer`.
    async fn fresh_trashed(&self, c: &str, writer: &str, tag: &str) -> String {
        self.fresh_trashed_with_versions(c, writer, tag, None)
            .await
            .0
    }

    /// `fresh_titled`, then trashed by `writer`, with the versions it had.
    async fn fresh_trashed_with_versions(
        &self,
        c: &str,
        writer: &str,
        tag: &str,
        of: Option<Of>,
    ) -> (String, Vec<String>) {
        let (id, versions) = self.fresh_titled(c, writer, tag, of).await;
        let (status, json) = self
            .w
            .site
            .send(
                &Method::DELETE,
                &format!("/api/{c}/{id}"),
                None,
                Some(writer),
            )
            .await;
        assert_eq!(status, 204, "trash {id}: {json}");
        (id, versions)
    }

    /// A new `rel` document of `writer`'s holding a canary, trashed.
    async fn fresh_rel_trashed(&self, writer: &str) {
        let n = self.next();
        let body = json!({"title": "gone", "secret": self.plant(&format!("rel-gone{n}"))});
        let id = id_of(&self.ok_as(writer, Method::POST, "/api/rel", body).await);
        let at = format!("/api/rel/{id}");
        let (status, json) = self
            .w
            .site
            .send(&Method::DELETE, &at, None, Some(writer))
            .await;
        assert_eq!(status, 204, "trash {at}: {json}");
    }

    /// A collection of its own with a hidden field and a published document holding a
    /// canary there: its slug.
    async fn throwaway_collection(&self) -> String {
        let slug = format!("gone{}", self.next());
        self.ok(
            Method::POST,
            "/api/admin/collections",
            json!({"slug": slug, "versions": {"drafts": true}, "fields": [
                {"name": "title", "type": "text"},
                {"name": "secret", "type": "text", "access": hidden()}
            ]}),
        )
        .await;
        let body = json!({"title": "gone", "secret": self.plant(&format!("{slug}-doc"))});
        let id = id_of(&self.ok(Method::POST, &format!("/api/{slug}"), body).await);
        self.ok(
            Method::POST,
            &format!("/api/{slug}/{id}/publish"),
            Value::Null,
        )
        .await;
        slug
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

    /// The account behind `caller` (the Admin's for a signed-out one).
    fn user_of(&self, caller: &Caller) -> Uuid {
        caller.user.unwrap_or(self.ids["admin"])
    }

    /// A caller like `c` on an account of its own with the same role (a pin of its own
    /// planted), its credential made the same way: for rows that end what they're sent
    /// with, so `c` itself keeps working.
    async fn twin(&self, c: &Caller) -> Caller {
        let Some(user) = c.user else {
            return c.clone();
        };
        let n = self.next();
        let role: String = sqlx::query_scalar("SELECT role FROM accounts WHERE user_id = $1")
            .bind(user)
            .fetch_one(self.w.pool())
            .await
            .unwrap();
        let id = self.w.account(&format!("twin{n}@example.com"), &role).await;
        let pin = self.plant(&format!("user-twin{n}"));
        self.ok(
            Method::PATCH,
            &format!("/api/users/{id}"),
            json!({"pin": pin}),
        )
        .await;
        let session = || async { self.w.session(id).await.1 };
        let cred = match &c.kind {
            Kind::Anonymous => Cred::Anonymous,
            Kind::Cookie => Cred::Cookie(cookie(&session().await)),
            Kind::Bearer => Cred::Bearer(session().await),
            Kind::Key(scopes) => Cred::Bearer(self.w.key(id, scopes).await.1),
            Kind::Share(doc) => {
                let slug = if doc.is_some() { VAULT } else { GLOBAL };
                Cred::Share(self.w.share_token(id, slug, doc.as_deref()).await.1)
            }
            Kind::Preview(doc) => {
                let browser = cookie(&session().await);
                Cred::Bearer(preview_token(self, &browser, doc).await)
            }
        };
        Caller {
            label: format!("twin of {}", c.label),
            cred,
            writer: c.writer.clone(),
            user: Some(id),
            kind: c.kind.clone(),
            // Not the owner of the Author's documents.
            sees: match c.sees {
                Sees::Author => Sees::Published,
                s => s,
            },
        }
    }

    /// A client address of its own for each request, so no per-address limit decides an
    /// answer.
    fn peer(&self) -> IpAddr {
        let n = self.next();
        IpAddr::V4(Ipv4Addr::new(
            198,
            19,
            (n / 250 % 256) as u8,
            (n % 250) as u8 + 1,
        ))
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

    /// Every canary `raw` holds, in its body or any header.
    fn leaks(&self, raw: &Raw) -> Vec<Hit> {
        let planted = self.planted.lock().unwrap();
        let mut out = Vec::new();
        let mut scan = |part: &str, hay: &[u8]| {
            for f in planted.find(hay) {
                let c = &planted.list[f.id];
                out.push(Hit {
                    place: c.place.clone(),
                    vis: c.vis,
                    part: format!("{part} ({})", f.how),
                    excerpt: f.excerpt,
                });
            }
        };
        scan("body", &raw.bytes);
        for (name, v) in &raw.headers {
            scan(&format!("header {name}"), v.as_bytes());
        }
        out
    }

    /// Sends, and records each canary in the answer: a failure of `caller` when it may not
    /// see it, or when the row (`log.row`) is marked as carrying no document data at all.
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
        // The Admin's successes prove nothing about what swept callers reach.
        if (raw.status.is_success() || raw.status.is_redirection()) && caller.sees != Sees::Admin {
            log.succeeded.insert(line.clone());
        }
        for hit in self.leaks(&raw) {
            // A select's options are its schema, served to whoever may read schemas.
            if hit.place == CHOICE && uri.starts_with("/api/admin/collections") {
                continue;
            }
            let at = format!(
                "{line} as {} -> {}: the canary of `{}` is in the {}: ...{}...",
                caller.label, raw.status, hit.place, hit.part, hit.excerpt
            );
            if let Some((row, docs)) = &log.row {
                if caller.sees == Sees::Admin {
                    let seen = log.admin_seen.entry(row.clone()).or_default();
                    seen.insert(hit.place.clone());
                }
                if !docs {
                    log.failures.push(format!(
                        "{at}\n    ({row} is marked as carrying no document data: mark it \
                         `.docs()` in the route table)"
                    ));
                    continue;
                }
            }
            let admin = caller.sees == Sees::Admin;
            let leak = match hit.vis {
                Vis::Never => true,
                _ if admin => false,
                Vis::Hidden => true,
                Vis::SignedIn => matches!(caller.cred, Cred::Anonymous),
                Vis::Title(of) => !may_see(caller.sees, of),
            };
            if leak {
                log.failures.push(at);
            } else {
                log.seen.insert((caller.label.clone(), hit.place.clone()));
            }
        }
        raw
    }
}

/// What a sweep sent and what it found.
#[derive(Default)]
struct Log {
    sent: usize,
    /// Each request that succeeded, as `METHOD URI`.
    succeeded: BTreeSet<String>,
    failures: Vec<String>,
    /// Each canary a caller saw that it may see, as (caller, place).
    seen: BTreeSet<(String, String)>,
    /// The row being swept, and whether it's marked as carrying document data.
    row: Option<(String, bool)>,
    /// Each canary the Admin saw, by row.
    admin_seen: BTreeMap<String, BTreeSet<String>>,
}

impl Log {
    fn assert_clean(&self, what: &str) {
        assert!(
            self.failures.is_empty(),
            "{what}: {} answers carried a canary their caller may not see:\n{}",
            self.failures.len(),
            self.failures.join("\n")
        );
    }

    /// An empty log for one caller's share of the row being swept.
    fn fork(&self) -> Log {
        Log {
            row: self.row.clone(),
            ..Log::default()
        }
    }

    fn merge(&mut self, other: Log) {
        self.sent += other.sent;
        self.succeeded.extend(other.succeeded);
        self.failures.extend(other.failures);
        self.seen.extend(other.seen);
        for (row, places) in other.admin_seen {
            self.admin_seen.entry(row).or_default().extend(places);
        }
    }

    /// Whether `label` saw the canary of `place`.
    fn saw(&self, label: &str, place: &str) -> bool {
        self.seen.contains(&(label.to_owned(), place.to_owned()))
    }
}

/// A `read` preview token on `vault` document `doc`, minted as the browser holding
/// `browser`.
async fn preview_token(fx: &Fx, browser: &str, doc: &str) -> String {
    fx.ok_as(
        browser,
        Method::POST,
        &format!("/api/vault/{doc}/preview"),
        json!({"previewToken": true}),
    )
    .await["previewToken"]["token"]
        .as_str()
        .unwrap_or_else(|| panic!("no preview token on {doc}"))
        .to_owned()
}

/// Waits for the API to serve `slug`'s schema with a field `name`, after a write by SQL.
async fn wait_for_field(fx: &Fx, slug: &str, name: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let got = fx
            .ok(
                Method::GET,
                &format!("/api/admin/collections/{slug}"),
                Value::Null,
            )
            .await;
        let fields = got["schema"]["fields"].as_array().cloned();
        if fields.into_iter().flatten().any(|f| f["name"] == name) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{slug} never served `{name}`: {got}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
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
        // Every place a value is copied out of a field names `secret`, its first text
        // field: the `url` a link renders, a link target's title, the jobs' `useAsTitle`,
        // and the preview, share and live-preview templates.
        json!({"slug": DERIVED, "versions": {"drafts": true}, "url": "/x/{secret}",
               "admin": {"useAsTitle": "secret",
                         "preview": {"url": "/p/{secret}", "shareUrl": "/s/{secret}?t={token}"},
                         "livePreview": {"url": "/l/{secret}"}},
               "fields": [
            {"name": "secret", "type": "text", "access": hidden()},
            {"name": "title", "type": "text"},
            {"name": "slugsrc", "type": "text", "access": hidden()}
        ]}),
    ];
    // `rel`'s join names `vault`, so `vault` comes between: made first without the join.
    site.ok(Method::POST, "/api/admin/collections", schemas[0].clone())
        .await;
    let mut rel_first = schemas[1].clone();
    rel_first["fields"].as_array_mut().unwrap().pop();
    site.ok(Method::POST, "/api/admin/collections", rel_first)
        .await;
    site.ok(Method::POST, "/api/admin/collections", schemas[2].clone())
        .await;
    // The preview URL names no hidden field, so the curator's preview token can be
    // minted; the share and live-preview URLs do.
    site.ok(
        Method::POST,
        "/api/admin/collections",
        json!({"slug": VAULT, "versions": {"drafts": true},
               "admin": {"useAsTitle": "secret",
                         "preview": {"url": "/p/{id}", "shareUrl": "/s/{secret}?t={token}"},
                         "livePreview": {"url": "/l/{id}/{secret}"}},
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
            {"name": "der", "type": "relationship", "relationTo": DERIVED},
            {"name": "body", "type": "richText", "relationTo": [REL, DERIVED]},
            {"name": "derSecret", "type": "text", "virtual": "der.secret"}
        ]}),
    )
    .await;
    site.ok(
        Method::PUT,
        &format!("/api/admin/collections/{REL}"),
        json!({"schema": schemas[1]}),
    )
    .await;
    let h = hidden();
    // Only the Admin reads these, so a hidden link to one is a canary by its ID.
    let admin_only = json!({"read": {"role": ["admin"]}});
    site.ok(
        Method::POST,
        "/api/admin/collections",
        json!({"slug": LOCKED, "access": admin_only, "fields": [
            {"name": "title", "type": "text"}]}),
    )
    .await;
    site.ok(
        Method::POST,
        "/api/admin/collections",
        json!({"slug": LOCKED_FILES, "upload": true, "access": admin_only, "fields": [
            {"name": "alt", "type": "text"}]}),
    )
    .await;
    // Planted before `shapes` is made: a select's option is in its schema.
    let mut planted = Planted::new(partial_min());
    let choice = planted.plant(CHOICE, Vis::Hidden);
    site.ok(
        Method::POST,
        "/api/admin/collections",
        json!({"slug": SHAPES, "versions": {"drafts": true}, "fields": [
            {"name": "title", "type": "text"},
            // Lists and groups inside a block, and a block inside a list.
            {"name": "layout", "type": "blocks", "blocks": [{"slug": "hero", "fields": [
                {"name": "heading", "type": "text"},
                {"name": "hid", "type": "text", "access": h},
                {"name": "items", "type": "array", "fields": [
                    {"name": "label", "type": "text"},
                    {"name": "hid", "type": "text", "access": h}]},
                {"name": "inner", "type": "group", "fields": [
                    {"name": "note", "type": "text"},
                    {"name": "hid", "type": "text", "access": h}]}]}]},
            {"name": "stack", "type": "array", "fields": [
                {"name": "parts", "type": "blocks", "blocks": [{"slug": "card", "fields": [
                    {"name": "t", "type": "text"},
                    {"name": "hid", "type": "text", "access": h}]}]}]},
            // Hidden values that aren't text.
            {"name": "num", "type": "number", "access": h},
            {"name": "when", "type": "date", "access": h},
            {"name": "pick", "type": "select", "options": ["shown", choice], "access": h},
            {"name": "owner", "type": "relationship", "relationTo": LOCKED, "access": h},
            {"name": "file", "type": "upload", "relationTo": LOCKED_FILES, "access": h},
            // A hidden link to a document everyone reads: `references` must not name it.
            {"name": "hiddenLink", "type": "relationship", "relationTo": DERIVED, "access": h},
            {"name": "hiddenLayout", "type": "blocks", "access": h, "blocks": [
                {"slug": "hero", "fields": [{"name": "heading", "type": "text"}]}]},
            {"name": "body", "type": "richText", "relationTo": [MEDIA, DERIVED],
             "blocks": [{"slug": "callout", "fields": [
                {"name": "text", "type": "text"},
                {"name": "hid", "type": "text", "access": h},
                {"name": "rows", "type": "array", "fields": [
                    {"name": "hid", "type": "text", "access": h}]}]}],
             "upload": {"collections": {MEDIA: {"fields": [
                {"name": "credit", "type": "text"},
                {"name": "caption", "type": "text", "access": h}]}}}},
            {"type": "tabs", "tabs": [{"name": "seo", "label": "SEO", "fields": [
                {"name": "t", "type": "text"},
                {"name": "hid", "type": "text", "access": h}]}]},
            {"name": "priv", "type": "group", "access": h, "fields": [
                {"name": "x", "type": "text"}]},
            {"name": "privRows", "type": "array", "access": h, "fields": [
                {"name": "x", "type": "text"}]},
            {"name": "blob", "type": "json", "access": h},
            {"name": "tags", "type": "text", "hasMany": true, "access": h},
            {"name": "notes", "type": "richText", "access": h},
            {"name": "long", "type": "textarea", "access": h},
            {"name": "src", "type": "code", "access": h},
            // The other rule forms a field may use.
            {"name": "rFalse", "type": "text", "access": ruled(json!(false))},
            {"name": "rAnd", "type": "text", "access": ruled(json!({"and": [
                {"signedIn": true}, {"role": ["editor", "admin"]}]}))},
            {"name": "rOr", "type": "text", "access": ruled(json!({"or": [
                {"role": ["editor"]}, {"role": ["admin"]}]}))},
            {"name": "rSigned", "type": "text", "access": ruled(json!({"signedIn": true}))}
        ]}),
    )
    .await;
    site.ok(
        Method::POST,
        "/api/admin/collections",
        json!({"slug": GLOBAL, "kind": "global", "versions": {"drafts": true},
               "admin": {"preview": {"url": "/p/{secret}", "shareUrl": "/s/{secret}?t={token}"},
                         "livePreview": {"url": "/l/{secret}"}},
               "fields": [
            {"name": "title", "type": "text"},
            {"name": "secret", "type": "text", "access": hidden()},
            {"name": "rel", "type": "relationship", "relationTo": REL}
        ]}),
    )
    .await;

    // A slug made from a hidden field: written by SQL, since a schema save refuses it. A
    // stored one still loads, and must make no slug from that field: `slugsrc` is a
    // hidden canary, found lowercased too, so a slug that copied it would fail the sweep.
    sqlx::query(
        "UPDATE collections
         SET schema = jsonb_set(schema, '{fields}', (schema -> 'fields') || $2::jsonb),
             schema_version = schema_version + 1, updated_at = now()
         WHERE slug = $1",
    )
    .bind(DERIVED)
    .bind(json!([{"name": "slug", "type": "slug", "from": "slugsrc"}]))
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("SELECT pg_notify('tachyon_schema', $1)")
        .bind(DERIVED)
        .execute(&pool)
        .await
        .unwrap();

    let mut fx = Fx {
        w,
        planted: Mutex::new(planted),
        n: AtomicUsize::new(0),
        docs: BTreeMap::new(),
        trashed: Vec::new(),
        rel: Vec::new(),
        extra: Vec::new(),
        derived: String::new(),
        locked: Vec::new(),
        locked_files: Vec::new(),
        media: String::new(),
        filename: String::new(),
        versions: HashMap::new(),
        jobs: Vec::new(),
        transfers: Vec::new(),
        ids,
        cookies,
        callers: Vec::new(),
        _dir: tempfile::tempdir().unwrap(),
    };
    wait_for_field(&fx, DERIVED, "slug").await;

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

    let admin = fx.w.site.admin.clone();
    let transfer = fx.transfer(&admin).await;
    fx.transfers.push(transfer);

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

    // What `shapes`' hidden links point at: their IDs, titles and file names are canaries.
    for k in 0..2 {
        let body = json!({"title": fx.plant(&format!("locked{k}-title"))});
        let id = id_of(&fx.ok(Method::POST, &format!("/api/{LOCKED}"), body).await);
        fx.planted()
            .plant_exact(&format!("locked{k}-id"), &id, Vis::Hidden);
        fx.locked.push(id);
        let name = format!("{}.png", fx.plant(&format!("locked-file{k}-name")));
        let payload = json!({"alt": fx.plant(&format!("locked-file{k}-alt"))});
        let res = common::upload(
            &fx.w.site.signed_in(),
            "POST",
            &format!("/api/{LOCKED_FILES}"),
            Some(&common::png(2, 2)),
            &name,
            Some(&payload),
        )
        .await;
        assert!(res.status.is_success(), "upload: {}", res.json);
        let id = id_of(&res.json);
        fx.planted()
            .plant_exact(&format!("locked-file{k}-id"), &id, Vis::Hidden);
        fx.locked_files.push(id);
    }

    // The derived document: published, then a newer draft. Its slug's `from` is the
    // hidden `slugsrc`, which it must not copy.
    let body = json!({"secret": fx.plant("derived-v1"),
                      "title": fx.title("derived-v1", Of::Published),
                      "slugsrc": fx.plant("derived-slugsrc")});
    let id = id_of(&fx.ok(Method::POST, "/api/derived", body).await);
    let at = format!("/api/derived/{id}");
    fx.ok(Method::POST, &format!("{at}/publish"), Value::Null)
        .await;
    let draft = json!({"secret": fx.plant("derived-draft"),
                       "title": fx.title("derived-draft", Of::Admin)});
    fx.ok(Method::PATCH, &at, draft).await;
    fx.versions.insert(id.clone(), fx.version_ids(&at).await);
    fx.extra.push((DERIVED, id.clone()));
    fx.derived = id;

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
    // A `rel` draft never published (a published copy can't link to it), which `own`'s
    // draft links to.
    let body = json!({"title": fx.title("rel-draft-only", Of::Admin),
                      "secret": fx.plant("rel-draft-only")});
    let rel_draft = id_of(&fx.ok(Method::POST, "/api/rel", body).await);
    let at = format!("/api/rel/{rel_draft}");
    fx.versions
        .insert(rel_draft.clone(), fx.version_ids(&at).await);
    fx.extra.push((REL, rel_draft.clone()));

    // `a`, the Admin's: three saves, two published, each a version. What's published
    // last has a canary title, and so does the draft (its share link's to read).
    let body = json!({"title": "A", "code": "a"});
    let a = id_of(&fx.ok(Method::POST, "/api/vault", body).await);
    let at = format!("/api/vault/{a}");
    for (save, publish) in [("a-save1", true), ("a-save2", true), ("a-draft", false)] {
        let mut data = fx.vault_data(save);
        match save {
            "a-save2" => data["title"] = fx.title(save, Of::Published).into(),
            "a-draft" => data["title"] = fx.title(save, Of::A).into(),
            _ => {}
        }
        fx.ok(Method::PATCH, &at, data).await;
        if publish {
            fx.ok(Method::POST, &format!("{at}/publish"), Value::Null)
                .await;
        }
    }
    fx.docs.insert("a", a);

    // `own`, the Author's, its canaries written by the Admin; `other`, `author2`'s, its
    // first canary written by `author2` as it's made (a field Authors may write but not
    // read). Each published, then a newer draft whose title only its owner may read.
    let author = fx.cookies["author"].clone();
    let body = json!({"title": "Own", "code": "own"});
    let own = id_of(&fx.ok_as(&author, Method::POST, "/api/vault", body).await);
    let author2 = fx.cookies["author2"].clone();
    let body = json!({"title": "Other", "code": "other",
                      "secret": fx.plant("author2-wrote")});
    let made = fx.ok_as(&author2, Method::POST, "/api/vault", body).await;
    let other = id_of(&made);
    for (name, id, of) in [("own", &own, Of::Own), ("other", &other, Of::Other)] {
        let at = format!("/api/vault/{id}");
        let mut data = fx.vault_data(&format!("{name}-v1"));
        data["title"] = fx.title(&format!("{name}-v1"), Of::Published).into();
        fx.ok(Method::PATCH, &at, data).await;
        fx.ok(Method::POST, &format!("{at}/publish"), Value::Null)
            .await;
        // The Author's draft links to the Admin's `rel` draft, which the Author can't read.
        let draft = json!({"secret": fx.plant(&format!("{name}-draft")),
                           "title": fx.title(&format!("{name}-draft"), of),
                           "rel": rel_draft});
        fx.ok(Method::PATCH, &at, draft).await;
    }
    fx.docs.insert("own", own);
    fx.docs.insert("other", other);

    // Never published.
    let mut body = fx.vault_data("unpublished");
    body["title"] = fx.title("unpublished", Of::Admin).into();
    body["code"] = "unpublished".into();
    let id = id_of(&fx.ok(Method::POST, "/api/vault", body).await);
    fx.docs.insert("unpublished", id);

    // Trashed: the Admin's, and the Author's (which they may see in the trash).
    let admin = fx.admin().to_owned();
    for (writer, tag, of) in [
        (&admin, "trashed", Of::Admin),
        (&author, "trashed-own", Of::Own),
    ] {
        let (id, versions) = fx
            .fresh_trashed_with_versions(VAULT, writer, tag, Some(of))
            .await;
        fx.versions.insert(id.clone(), versions);
        fx.trashed.push(id);
    }

    // The global: published, then a newer draft.
    let versions = fx.reseed_global("global").await;
    fx.versions.insert(GLOBAL.to_owned(), versions);

    // Every shape: published, then a newer draft.
    let mut body = fx.shapes_data("shape-v1");
    body["title"] = fx.title("shape-v1", Of::Published).into();
    let id = id_of(&fx.ok(Method::POST, "/api/shapes", body).await);
    let at = format!("/api/shapes/{id}");
    fx.ok(Method::POST, &format!("{at}/publish"), Value::Null)
        .await;
    let mut draft = fx.shapes_data("shape-draft");
    draft["title"] = fx.title("shape-draft", Of::Admin).into();
    fx.ok(Method::PATCH, &at, draft).await;
    fx.versions.insert(id.clone(), fx.version_ids(&at).await);
    fx.extra.push((SHAPES, id));

    fail_jobs(&mut fx).await;

    // Scheduled to publish tomorrow.
    let (sched, _) = fx.fresh(&admin, "sched").await;
    let body = json!({"publishAt": soon(fx.w.pool()).await});
    fx.ok(Method::PUT, &format!("/api/vault/{sched}/schedule"), body)
        .await;
    fx.docs.insert("sched", sched);

    for (_, id) in fx.docs.clone() {
        let versions = fx.version_ids(&format!("/api/vault/{id}")).await;
        fx.versions.insert(id, versions);
    }

    // The swept callers.
    let curator = fx.ids["curator"];
    let collections = [VAULT, REL, MEDIA, SHAPES, DERIVED, GLOBAL];
    let scoped = |suffix: &str| -> Vec<String> {
        collections
            .iter()
            .map(|c| format!("{c}:{suffix}"))
            .collect()
    };
    let curator_cookie = fx.cookies["curator"].clone();
    let a = fx.docs["a"].clone();
    let mint = async |uri: String| {
        fx.ok_as(
            &curator_cookie,
            Method::POST,
            &uri,
            json!({"expiresIn": 604_800}),
        )
        .await["token"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let share = mint(format!("/api/vault/{a}/share")).await;
    let global_share = mint(format!("/api/globals/{GLOBAL}/share")).await;
    let preview = preview_token(&fx, &curator_cookie, &a).await;
    let viewer_bearer = fx.w.session(fx.ids["viewer"]).await.1;
    let author_bearer = fx.w.session(fx.ids["author"]).await.1;
    let mut keys = Vec::new();
    for scopes in [
        vec!["admin".to_owned()],
        scoped("read:drafts"),
        scoped("write"),
    ] {
        let label = format!("CuratorKey({})", scopes[0].trim_start_matches("vault:"));
        let key = fx.w.key(curator, &scopes).await.1;
        keys.push((label, key, scopes));
    }
    let author_scopes = scoped("write");
    let author_key = fx.w.key(fx.ids["author"], &author_scopes).await.1;
    let (viewer, author_id) = (Some(fx.ids["viewer"]), Some(fx.ids["author"]));
    let by = |label: &str, cred: Cred, writer: &str, user, kind, sees| Caller {
        label: label.to_owned(),
        cred,
        writer: writer.to_owned(),
        user,
        kind,
        sees,
    };
    use {Kind as K, Sees as S};
    let mut callers = vec![
        by(
            "Anonymous",
            Cred::Anonymous,
            &admin,
            None,
            K::Anonymous,
            S::Published,
        ),
        by(
            "Viewer",
            Cred::Cookie(fx.cookies["viewer"].clone()),
            &admin,
            viewer,
            K::Cookie,
            S::Published,
        ),
        by(
            "Bearer(viewer)",
            Cred::Bearer(viewer_bearer),
            &admin,
            viewer,
            K::Bearer,
            S::Published,
        ),
        by(
            "Author",
            Cred::Cookie(author.clone()),
            &author,
            author_id,
            K::Cookie,
            S::Author,
        ),
        by(
            "Bearer(author)",
            Cred::Bearer(author_bearer),
            &author,
            author_id,
            K::Bearer,
            S::Author,
        ),
        by(
            "AuthorKey(write)",
            Cred::Bearer(author_key),
            &author,
            author_id,
            K::Key(author_scopes),
            S::Author,
        ),
        by(
            "Curator",
            Cred::Cookie(curator_cookie.clone()),
            &admin,
            Some(curator),
            K::Cookie,
            S::Content,
        ),
    ];
    for (label, key, scopes) in keys {
        callers.push(by(
            &label,
            Cred::Bearer(key),
            &admin,
            Some(curator),
            K::Key(scopes),
            S::Content,
        ));
    }
    callers.extend([
        by(
            "CuratorShareLink(a)",
            Cred::Share(share),
            &admin,
            Some(curator),
            K::Share(Some(a.clone())),
            S::Share,
        ),
        by(
            "CuratorShareLink(global)",
            Cred::Share(global_share),
            &admin,
            Some(curator),
            K::Share(None),
            S::Published,
        ),
        // A preview token reads what its document links to as the minter would, drafts
        // included; a share link reads only its own document's draft (D9).
        by(
            "CuratorPreviewToken(a)",
            Cred::Bearer(preview),
            &admin,
            Some(curator),
            K::Preview(a),
            S::Content,
        ),
    ]);
    fx.callers = callers;
    // An export the Admin's job wrote: every canary of `vault` the Admin reads, in a file
    // only the Admin may download.
    let export = exported(
        &fx,
        &fx.w.site.admin.clone(),
        json!({"format": "json", "draft": true, "depth": 2}),
    )
    .await;
    fx.transfers.push(export);
    // And the curator's, for its callers to download (the sweep's proof it read answers).
    let curator = fx.cookies["curator"].clone();
    let export = exported(&fx, &curator, json!({"format": "csv", "draft": true})).await;
    fx.transfers.push(export);
    fx
}

/// An export of `vault` that `writer` asks for with `params`, its job run to the end: the
/// transfer's id.
async fn exported(fx: &Fx, writer: &str, params: Value) -> String {
    let uri = format!("/api/{VAULT}/export");
    let body = params.to_string();
    let (status, json) =
        fx.w.site
            .send(&Method::POST, &uri, Some(&body), Some(writer))
            .await;
    assert_eq!(status, 202, "an export: {json}");
    let id = json["transfer"]["id"].as_str().unwrap().to_owned();
    until_state(fx, &id, "export", "done").await;
    id
}

/// Makes `fx.docs` `j1`, `j2` and `j3`, and two failed publish jobs with canaries in them:
/// one whose scheduled snapshot's hidden `secret` stopped being text, and one whose hidden,
/// unique `secret` clashes when it runs (both `invalid` problems on a hidden path). Each
/// job's `last_error`, payload, and the parts of its kept problem no one is shown then hold
/// canaries of `NEVER_SERVED`, read back to be sure they're there.
async fn fail_jobs(fx: &mut Fx) {
    let pool = fx.w.pool().clone();
    let soon = soon(&pool).await;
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
    // A pool of its own, closed below: a router's workers run until their pool closes, not
    // until the router drops, and one left on the fixtures' pool would go on claiming every
    // job the tests queue after, in a temp dir deleted with `dir`.
    let connect = (*pool.connect_options()).clone();
    let worker_pool = PgPoolOptions::new()
        .max_connections(10)
        .connect_with(connect)
        .await
        .unwrap();
    let worker = tachyon_api::router_with(worker_pool.clone(), options)
        .await
        .unwrap();
    // Polled to a deadline a loaded machine won't meet by accident.
    let deadline = Instant::now() + Duration::from_secs(60);
    let failed = loop {
        let failed = sqlx::query_as::<_, (Uuid, String)>(
            "SELECT id, state FROM jobs WHERE document_id = ANY($1)",
        )
        .bind(&mine)
        .fetch_all(&pool)
        .await
        .unwrap();
        let done = failed.len() == 2 && failed.iter().all(|(_, state)| state == "failed");
        if done || Instant::now() > deadline {
            break failed;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    drop(worker);
    worker_pool.close().await;
    assert!(
        failed.len() == 2 && failed.iter().all(|(_, state)| state == "failed"),
        "the jobs never failed: {failed:?}"
    );
    fx.jobs = failed.iter().map(|(id, ..)| id.to_string()).collect();
    // What a unique-violation `DbError` would leave there (a Postgres detail line holding
    // the value), a value in the payload, and values in the kept problem's `detail` and
    // `referrers`: kept for operators, never served.
    let [error, payload, detail, referrer] =
        NEVER_SERVED.map(|place| fx.plant_as(place, Vis::Never));
    sqlx::query(
        "UPDATE jobs SET last_error = coalesce(last_error, '') || ' ' || $2,
             payload = payload || jsonb_build_object('note', $3::text),
             result = jsonb_set(jsonb_set(result, '{problem,detail}', to_jsonb($4::text)),
                                '{problem,referrers}', jsonb_build_array($5::text))
         WHERE id::text = ANY($1)",
    )
    .bind(&fx.jobs)
    .bind(format!("DETAIL: Key (secret)=({error}) already exists."))
    .bind(&payload)
    .bind(&detail)
    .bind(&referrer)
    .execute(&pool)
    .await
    .unwrap();
    let stored: Vec<(String, Value, Value)> =
        sqlx::query_as("SELECT last_error, payload, result FROM jobs WHERE id::text = ANY($1)")
            .bind(&fx.jobs)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(stored.len(), 2);
    for (last_error, payload_now, result) in &stored {
        assert!(last_error.contains(&error), "{last_error}");
        assert_eq!(payload_now["note"], json!(payload), "{payload_now}");
        assert_eq!(result["problem"]["detail"], json!(detail), "{result}");
        assert_eq!(
            result["problem"]["referrers"],
            json!([referrer]),
            "{result}"
        );
    }
    for (k, v) in [("j1", j1), ("j2", j2), ("j3", j3)] {
        fx.docs.insert(k, v);
    }
}

/// Every document a read row is sent for: `vault`'s, the trashed ones, the chain, the
/// others, and the upload.
fn all_docs(fx: &Fx) -> Vec<(&'static str, String)> {
    fx.docs
        .values()
        .map(|id| (VAULT, id.clone()))
        .chain(fx.trashed.iter().map(|id| (VAULT, id.clone())))
        .chain(fx.rel.iter().map(|id| (REL, id.clone())))
        .chain(fx.extra.iter().cloned())
        .chain([(MEDIA, fx.media.clone())])
        .collect()
}

/// The swept requests for a read row: (URI, body).
fn reads(fx: &Fx, row: &RouteInfo) -> Vec<(String, Option<String>)> {
    let get = |uris: Vec<String>| uris.into_iter().map(|u| (u, None)).collect();
    let docs = all_docs(fx);
    let doc_queries = [
        "",
        "draft=true",
        "depth=0",
        "depth=5&draft=true",
        "format=html&draft=true",
        "format=markdown",
        "format=text&draft=true",
        // A `select` that succeeds and shapes the answer.
        "select[title]=true&select[meta]=true&select[rows]=true&select[layout]=true&draft=true",
    ];
    let list_queries = [
        "",
        "draft=true",
        "depth=0",
        "depth=5&draft=true",
        "format=html",
        "format=text&draft=true",
        "limit=1",
        // A `nextCursor` holding the first page's last title.
        "sort=title&limit=1&draft=true",
        "select[title]=true&draft=true",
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
    let versioned = |id: &str| fx.versions.get(id).cloned().unwrap_or_default();
    let one = |uri: &str| get(vec![uri.to_owned()]);
    let (a, own) = (&fx.docs["a"], &fx.docs["own"]);
    match row.path {
        "/api/{collection}" => {
            let mut uris: Vec<String> = [VAULT, REL, MEDIA, SHAPES, DERIVED, "users"]
                .iter()
                .flat_map(|c| with(&format!("/api/{c}"), &list_queries))
                .collect();
            // Two canary titles, a page of one: the cursor holds one of them.
            let other = &fx.docs["other"];
            uris.push(format!(
                "/api/vault?where[id][in]={own},{other}&sort=title&limit=1"
            ));
            get(uris)
        }
        // An export reads as the list does: every field shape, populated and not, as each
        // format writes it.
        "/api/{collection}/export" => get([VAULT, REL, MEDIA, SHAPES, DERIVED]
            .iter()
            .flat_map(|c| {
                with(
                    &format!("/api/{c}/export"),
                    &[
                        "",
                        "format=json",
                        "format=ndjson&draft=true",
                        "depth=2&draft=true",
                        "depth=1&lists=text",
                        "richText=markdown&format=json&depth=2",
                        "richText=text&draft=true",
                        "select[title]=true&draft=true",
                    ],
                )
            })
            .collect()),
        "/api/users/export" => get(with("/api/users/export", &["", "format=json&depth=2"])),
        "/api/{collection}/trash" => get([VAULT, REL, MEDIA]
            .iter()
            .flat_map(|c| {
                with(
                    &format!("/api/{c}/trash"),
                    &["", "sort=deletedAt", "limit=1"],
                )
            })
            .collect()),
        "/api/{collection}/trash/{id}" => get(fx
            .trashed
            .iter()
            .flat_map(|id| with(&format!("/api/vault/trash/{id}"), &["", "select=title"]))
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
                versioned(id)
                    .into_iter()
                    .map(move |v| format!("/api/{c}/{id}/versions/{v}"))
            })
            .collect()),
        "/api/{collection}/{id}/diff" => get(docs
            .iter()
            .flat_map(|(c, id)| {
                let vs = versioned(id);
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
        "/api/{collection}/{id}/access" => get(docs
            .iter()
            .map(|(c, id)| format!("/api/{c}/{id}/access"))
            .collect()),
        "/api/{collection}/locks" => get([VAULT, REL, MEDIA, SHAPES, DERIVED, LOCKED]
            .iter()
            .map(|c| format!("/api/{c}/locks"))
            .collect()),
        "/api/{collection}/{id}/lock" => get(docs
            .iter()
            .map(|(c, id)| format!("/api/{c}/{id}/lock"))
            .collect()),
        "/api/{collection}/access" => {
            let vault: Vec<&str> = fx.docs.values().map(String::as_str).collect();
            let mut uris = vec![format!("/api/vault/access?ids={}", vault.join(","))];
            uris.extend(
                fx.extra
                    .iter()
                    .map(|(c, id)| format!("/api/{c}/access?ids={id}")),
            );
            get(uris)
        }
        "/api/{collection}/{id}/share" => get([(VAULT, a), (VAULT, own), (DERIVED, &fx.derived)]
            .iter()
            .map(|(c, id)| format!("/api/{c}/{id}/share"))
            .collect()),
        "/api/{collection}/{id}/schedule" => get([&fx.docs["sched"], a]
            .iter()
            .map(|id| format!("/api/vault/{id}/schedule"))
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
        "/api/globals/{slug}/versions/{vid}" => get(versioned(GLOBAL)
            .iter()
            .map(|v| format!("/api/globals/{GLOBAL}/versions/{v}"))
            .collect()),
        "/api/globals/{slug}/diff" => get(versioned(GLOBAL)
            .iter()
            .flat_map(|v| {
                ["draft", "published"]
                    .map(|to| format!("/api/globals/{GLOBAL}/diff?from={v}&to={to}"))
            })
            .collect()),
        "/api/globals/{slug}/access"
        | "/api/globals/{slug}/lock"
        | "/api/globals/{slug}/share"
        | "/api/globals/{slug}/schedule" => one(&row.path.replace("{slug}", GLOBAL)),
        "/api/admin/collections/{slug}" => {
            get([VAULT, REL, MEDIA, SHAPES, DERIVED, GLOBAL, "users"]
                .iter()
                .map(|s| format!("/api/admin/collections/{s}"))
                .collect())
        }
        "/api/admin/jobs" => get(with(
            "/api/admin/jobs",
            &["", "state=failed", "kind=publish"],
        )),
        "/api/admin/jobs/{id}" => get(fx
            .jobs
            .iter()
            .map(|j| format!("/api/admin/jobs/{j}"))
            .collect()),
        "/api/users" => get(with("/api/users", &["", "depth=5", "limit=100"])),
        "/api/admin/transfers" => get(with(
            "/api/admin/transfers",
            &["", "collection=vault", "kind=import&limit=1"],
        )),
        "/api/admin/transfers/{id}"
        | "/api/admin/transfers/{id}/rows"
        | "/api/admin/transfers/{id}/report.csv"
        | "/api/admin/transfers/{id}/file" => get(fx
            .transfers
            .iter()
            .map(|t| row.path.replace("{id}", t))
            .collect()),
        "/api/users/{id}" => get(fx
            .ids
            .values()
            .map(|id| format!("/api/users/{id}"))
            .collect()),
        "/api/users/access" => {
            let ids: Vec<String> = fx.ids.values().map(Uuid::to_string).collect();
            one(&format!("/api/users/access?ids={}", ids.join(",")))
        }
        "/admin/{*path}" => one("/admin/index.html"),
        "/api/auth/me"
        | "/api/setup"
        | "/api/auth/sessions"
        | "/api/auth/keys"
        | "/api/auth/shares"
        | "/api/admin/roles"
        | "/api/admin/collections"
        | "/api/admin/uploads"
        | "/api/access"
        | "/"
        | "/admin"
        | "/admin/"
        | "/healthz"
        | "/readyz" => one(row.path),
        other => panic!(
            "{} {other}: a route the canary sweep doesn't call",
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
        json!({"data": {"title": "hi", "rel": rel, "img": fx.media, "der": fx.derived,
                        "body": fx.body_links(), "meta": {"note": "x"}}, "depth": depth})
    };
    // An Author works on their own document; everyone else on the Admin's.
    let mine = match caller.sees {
        Sees::Author => &fx.docs["own"],
        _ => &fx.docs["a"],
    };
    let user = fx.user_of(caller);
    let n = fx.next();
    let role = json!({"name": "Writer", "abilities": {"content": "own", "schemas": false,
                                                      "users": false}});
    let new_role = async || {
        let slug = format!("writer{n}");
        let mut body = role.clone();
        body["slug"] = slug.clone().into();
        fx.ok(Method::POST, "/api/admin/roles", body).await;
        slug
    };
    let schedule = async |id: &str| {
        let body = json!({"publishAt": soon(fx.w.pool()).await});
        fx.ok(Method::PUT, &format!("/api/vault/{id}/schedule"), body)
            .await;
    };
    match (row.method.as_str(), row.path) {
        ("POST", "/api/{collection}") => {
            let vault = json!({"title": "new", "code": format!("new{n}"), "rel": rel,
                               "img": fx.media, "der": fx.derived, "body": fx.body_links()});
            send("/api/vault", vault, log).await;
            send("/api/rel", json!({"title": "new", "next": rel}), log).await;
            send(&format!("/api/{MEDIA}"), json!({"alt": "x"}), log).await;
            send("/api/shapes", json!({"title": "new"}), log).await;
            send("/api/derived", json!({"title": "new"}), log).await;
        }
        // Document writes go to `derived` and `shapes` too, whose copies feed a `url`, a
        // title, templates and every shape: a value a write answer derives from what it
        // just saved is searched there.
        ("PATCH", "/api/{collection}/{id}") => {
            for c in WRITTEN {
                let (id, _) = fx.fresh_in(c, w, "patched").await;
                let mut body = json!({"title": "edited"});
                if c == VAULT {
                    body["rel"] = rel.as_str().into();
                }
                send(&format!("/api/{c}/{id}"), body, log).await;
            }
            send(&format!("/api/{REL}/{rel}"), json!({"title": "rel 1"}), log).await;
        }
        ("POST", "/api/{collection}/{id}/publish") => {
            for c in WRITTEN {
                let (id, _) = fx.fresh_in(c, w, "publish").await;
                send(&format!("/api/{c}/{id}/publish"), Value::Null, log).await;
            }
        }
        ("POST", "/api/{collection}/{id}/unpublish") => {
            for c in WRITTEN {
                let (id, _) = fx.fresh_in(c, w, "unpublish").await;
                send(&format!("/api/{c}/{id}/unpublish"), Value::Null, log).await;
            }
        }
        ("POST", "/api/{collection}/{id}/versions/{vid}/restore") => {
            for c in WRITTEN {
                let (id, versions) = fx.fresh_in(c, w, "restore").await;
                for v in versions {
                    let uri = format!("/api/{c}/{id}/versions/{v}/restore");
                    send(&uri, Value::Null, log).await;
                }
            }
        }
        ("POST", "/api/{collection}/trash/{id}/restore") => {
            for c in WRITTEN {
                let id = fx.fresh_trashed(c, w, "untrash").await;
                send(&format!("/api/{c}/trash/{id}/restore"), Value::Null, log).await;
                // Back from the trash: both copies, the published one unread since its
                // trashing.
                for q in ["", "?draft=true"] {
                    let uri = format!("/api/{c}/{id}{q}");
                    fx.check(caller, Method::GET, &uri, None, &[], log).await;
                }
            }
        }
        ("POST", "/api/{collection}/{id}/live-preview") => {
            for depth in [0, 1, 2, 5] {
                send(&format!("/api/vault/{mine}/live-preview"), live(depth), log).await;
            }
        }
        ("POST", "/api/{collection}/{id}/preview") => {
            for (c, id) in [(VAULT, mine), (DERIVED, &fx.derived)] {
                for body in [json!({}), json!({"previewToken": true})] {
                    send(&format!("/api/{c}/{id}/preview"), body, log).await;
                }
            }
        }
        ("POST", "/api/{collection}/{id}/share") => {
            for (c, id) in [(VAULT, mine), (DERIVED, &fx.derived)] {
                let body = json!({"expiresIn": 3600});
                send(&format!("/api/{c}/{id}/share"), body, log).await;
            }
        }
        ("DELETE", "/api/{collection}/{id}/share") => {
            let (id, _) = fx.fresh(w, "unshared").await;
            fx.w.share(user, VAULT, Some(&id)).await;
            send(&format!("/api/vault/{id}/share"), Value::Null, log).await;
        }
        ("DELETE", "/api/{collection}/{id}/share/{share}") => {
            let (id, _) = fx.fresh(w, "unshared-one").await;
            let share = fx.w.share(user, VAULT, Some(&id)).await;
            let uri = format!("/api/vault/{id}/share/{share}");
            send(&uri, Value::Null, log).await;
        }
        ("DELETE", "/api/{collection}/{id}") => {
            let (id, _) = fx.fresh(w, "deleted").await;
            send(&format!("/api/vault/{id}"), Value::Null, log).await;
        }
        ("PUT", "/api/{collection}/{id}/schedule") => {
            for c in WRITTEN {
                let (id, _) = fx.fresh_in(c, w, "scheduled").await;
                let body = json!({"publishAt": soon(fx.w.pool()).await});
                send(&format!("/api/{c}/{id}/schedule"), body, log).await;
            }
        }
        ("DELETE", "/api/{collection}/{id}/schedule") => {
            let (id, _) = fx.fresh(w, "unscheduled").await;
            schedule(&id).await;
            send(&format!("/api/vault/{id}/schedule"), Value::Null, log).await;
        }
        ("POST", "/api/publish-batch") => {
            let mut documents = Vec::new();
            for c in WRITTEN {
                let (id, _) = fx.fresh_in(c, w, "batch").await;
                documents.push(json!({"collection": c, "id": id}));
            }
            send("/api/publish-batch", json!({"documents": documents}), log).await;
        }
        ("POST", "/api/upload-instructions") => {
            let body = json!({"collectionSlug": MEDIA, "filename": "a.png",
                              "mimeType": "image/png", "filesize": 1});
            send("/api/upload-instructions", body, log).await;
        }
        ("POST", "/api/{collection}/upload-instructions") => {
            let body = json!({"filename": "a.png", "mimeType": "image/png", "filesize": 1});
            send(&format!("/api/{MEDIA}/upload-instructions"), body, log).await;
        }
        ("DELETE", "/api/{collection}/trash") => {
            // `rel`'s trash, so the trashed `vault` documents stay for the next caller.
            fx.fresh_rel_trashed(w).await;
            send("/api/rel/trash", Value::Null, log).await;
        }
        ("DELETE", "/api/{collection}/trash/{id}") => {
            let id = fx.fresh_trashed(VAULT, w, "purged").await;
            send(&format!("/api/vault/trash/{id}"), Value::Null, log).await;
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
        ("POST", "/api/globals/{slug}/preview") => {
            for body in [json!({}), json!({"previewToken": true})] {
                send(&format!("/api/globals/{GLOBAL}/preview"), body, log).await;
            }
        }
        ("POST", "/api/globals/{slug}/share") => {
            let body = json!({"expiresIn": 3600});
            send(&format!("/api/globals/{GLOBAL}/share"), body, log).await;
        }
        ("DELETE", "/api/globals/{slug}/share") => {
            // Ends every link of the caller's on the global: a twin's, so the curator's
            // global link keeps working.
            let twin = fx.twin(caller).await;
            fx.w.share(fx.user_of(&twin), GLOBAL, None).await;
            let uri = format!("/api/globals/{GLOBAL}/share");
            fx.check(&twin, m.clone(), &uri, None, &[], log).await;
        }
        ("DELETE", "/api/globals/{slug}/share/{share}") => {
            let share = fx.w.share(user, GLOBAL, None).await;
            let uri = format!("/api/globals/{GLOBAL}/share/{share}");
            send(&uri, Value::Null, log).await;
        }
        ("PUT", "/api/globals/{slug}/schedule") => {
            let body = json!({"publishAt": soon(fx.w.pool()).await});
            send(&format!("/api/globals/{GLOBAL}/schedule"), body, log).await;
        }
        ("DELETE", "/api/globals/{slug}/schedule") => {
            let body = json!({"publishAt": soon(fx.w.pool()).await});
            let at = format!("/api/globals/{GLOBAL}/schedule");
            fx.ok(Method::PUT, &at, body).await;
            send(&at, Value::Null, log).await;
        }
        // A take of the caller's own, then one refused because the Admin holds the lock:
        // the 409 names the holder, and only the holder.
        ("POST", "/api/{collection}/{id}/lock") => {
            for c in WRITTEN {
                let (id, _) = fx.fresh_in(c, w, "lock-own").await;
                send(&format!("/api/{c}/{id}/lock"), Value::Null, log).await;
                let (id, _) = fx.fresh_in(c, w, "lock-held").await;
                let at = format!("/api/{c}/{id}/lock");
                fx.ok(Method::POST, &at, Value::Null).await;
                send(&at, Value::Null, log).await;
            }
        }
        ("DELETE", "/api/{collection}/{id}/lock") => {
            let (id, _) = fx.fresh(w, "unlocked").await;
            let at = format!("/api/vault/{id}/lock");
            let took = fx.check(caller, Method::POST, &at, None, &[], log).await;
            let token = took.json()["lockToken"].as_str().unwrap_or("").to_owned();
            let sent = [("tachyon-lock-token", token.as_str())];
            fx.check(caller, m.clone(), &at, None, &sent, log).await;
        }
        // Callers share the global's lock, so each gives back what it takes: its own, then
        // the Admin's, which refuses the caller's take with the holder named.
        ("POST" | "DELETE", "/api/globals/{slug}/lock") => {
            let at = format!("/api/globals/{GLOBAL}/lock");
            let release = async |who: &Caller, took: Raw, log: &mut Log| {
                let token = took.json()["lockToken"].as_str().unwrap_or("").to_owned();
                let sent = [("tachyon-lock-token", token.as_str())];
                fx.check(who, Method::DELETE, &at, None, &sent, log).await;
            };
            let took = fx.check(caller, Method::POST, &at, None, &[], log).await;
            release(caller, took, log).await;
            if row.method == Method::POST {
                let admin = admin_caller(fx);
                let held = fx.check(&admin, Method::POST, &at, None, &[], log).await;
                assert_eq!(held.status, 200, "{:?}", held.json());
                send(&at, Value::Null, log).await;
                release(&admin, held, log).await;
            }
        }
        ("DELETE", "/api/auth/shares") => {
            let twin = fx.twin(caller).await;
            fx.w.share(fx.user_of(&twin), VAULT, Some(mine)).await;
            fx.check(&twin, m.clone(), "/api/auth/shares", None, &[], log)
                .await;
        }
        ("DELETE", "/api/auth/shares/{share}") => {
            let share = fx.w.share(user, VAULT, Some(mine)).await;
            send(&format!("/api/auth/shares/{share}"), Value::Null, log).await;
        }
        ("DELETE", "/api/admin/transfers/{id}") => {
            let t = fx.transfer(w).await;
            send(&format!("/api/admin/transfers/{t}"), Value::Null, log).await;
        }
        // A dry run and a run of the Admin's transfer: each answers only the transfer, and
        // to anyone else it's missing. No worker runs them.
        ("POST", "/api/admin/transfers/{id}/dry-run") => {
            for t in &fx.transfers {
                let body = json!({"collection": VAULT, "mode": "create"});
                send(&format!("/api/admin/transfers/{t}/dry-run"), body, log).await;
            }
        }
        (
            "POST",
            "/api/admin/transfers/{id}/run"
            | "/api/admin/transfers/{id}/cancel"
            | "/api/admin/transfers/{id}/resume"
            | "/api/admin/transfers/{id}/undo",
        ) => {
            let action = row.path.rsplit('/').next().unwrap();
            for t in &fx.transfers {
                send(
                    &format!("/api/admin/transfers/{t}/{action}"),
                    Value::Null,
                    log,
                )
                .await;
            }
        }
        // A one-shot dry run into a collection every caller may read: it answers the
        // transfer it made, and no worker runs it.
        ("POST", "/api/{collection}/import") => {
            let uri = format!("/api/{VAULT}/import?dryRun=true");
            fx.check(caller, m.clone(), &uri, row.sample.body, &[], log)
                .await;
        }
        // An export job of a collection every caller may read: it answers the transfer it
        // made, and no worker runs it (`an_export_file_holds_only_what_its_maker_reads`
        // reads the files such jobs write).
        ("POST", "/api/{collection}/export") => {
            let uri = format!("/api/{VAULT}/export");
            fx.check(caller, m.clone(), &uri, row.sample.body, &[], log)
                .await;
        }
        // A CSV upload into a collection every caller may read: its preview is the file.
        ("POST", "/api/admin/transfers") => {
            let uri = format!("/api/admin/transfers?collection={VAULT}");
            fx.check(caller, m.clone(), &uri, row.sample.body, &[], log)
                .await;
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
            schedule(&id).await;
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
            let body = json!({"email": format!("new{n}@example.com"), "name": "New",
                              "password": PASSWORD, "role": "viewer",
                              "pin": fx.plant(&format!("user-new{n}"))});
            send("/api/users", body, log).await;
            // Without the pin, which only its readers may write: a success for the Curator.
            let body = json!({"email": format!("new{n}b@example.com"), "name": "New",
                              "password": PASSWORD, "role": "viewer"});
            send("/api/users", body, log).await;
        }
        ("PATCH", "/api/users/{id}") => {
            for name in ["viewer", "author", "curator", "admin"] {
                let uri = format!("/api/users/{}", fx.ids[name]);
                send(&uri, json!({"name": name}), log).await;
            }
        }
        ("DELETE", "/api/users/{id}") => {
            let id =
                fx.w.account(&format!("gone{n}@example.com"), "viewer")
                    .await;
            let pin = fx.plant(&format!("user-gone{n}"));
            let at = format!("/api/users/{id}");
            fx.ok(Method::PATCH, &at, json!({"pin": pin})).await;
            send(&at, Value::Null, log).await;
        }
        ("POST", "/api/setup") => {
            let body = json!({"email": "late@example.com", "name": "Late", "password": PASSWORD});
            send("/api/setup", body, log).await;
        }
        ("POST", "/api/auth/login") => {
            // The control logs in as an Editor, who reads their own pin; no swept caller
            // can, whoever sends the request.
            let mut emails = vec![
                "viewer@example.com",
                "author@example.com",
                "curator@example.com",
            ];
            if caller.sees == Sees::Admin {
                emails.push("editor@example.com");
            }
            for email in emails {
                let body = json!({"email": email, "password": PASSWORD});
                send("/api/auth/login", body, log).await;
            }
        }
        ("POST", "/api/auth/logout") => {
            let twin = fx.twin(caller).await;
            fx.check(&twin, m.clone(), "/api/auth/logout", None, &[], log)
                .await;
        }
        ("POST", "/api/auth/password") => {
            let twin = fx.twin(caller).await;
            let body = json!({"current": PASSWORD, "new": "another horse battery"}).to_string();
            let uri = "/api/auth/password";
            fx.check(&twin, m.clone(), uri, Some(&body), &[], log).await;
        }
        ("DELETE", "/api/auth/sessions/{id}") => {
            let (session, _) = fx.w.session(user).await;
            send(&format!("/api/auth/sessions/{session}"), Value::Null, log).await;
        }
        ("POST", "/api/auth/keys") => {
            let body = json!({"name": "site", "scopes": [format!("{VAULT}:read")]});
            send("/api/auth/keys", body, log).await;
        }
        ("DELETE", "/api/auth/keys/{id}") | ("POST", "/api/auth/keys/{id}/rotate") => {
            let (key, _) = fx.w.key(user, &[format!("{VAULT}:read")]).await;
            send(
                &row.path.replace("{id}", &key.to_string()),
                Value::Null,
                log,
            )
            .await;
        }
        ("POST", "/api/admin/roles") => {
            let mut body = role.clone();
            body["slug"] = format!("role{n}").into();
            send("/api/admin/roles", body, log).await;
        }
        ("PUT", "/api/admin/roles/{slug}") => {
            let slug = new_role().await;
            send(&format!("/api/admin/roles/{slug}"), role.clone(), log).await;
        }
        ("DELETE", "/api/admin/roles/{slug}") => {
            let slug = new_role().await;
            send(&format!("/api/admin/roles/{slug}"), Value::Null, log).await;
        }
        ("POST", "/api/admin/collections") => {
            let body = json!({"slug": format!("made{n}"), "fields": [
                {"name": "title", "type": "text"},
                {"name": "secret", "type": "text", "access": hidden()}
            ]});
            send("/api/admin/collections", body, log).await;
        }
        ("DELETE", "/api/admin/collections/{slug}") => {
            let slug = fx.throwaway_collection().await;
            send(&format!("/api/admin/collections/{slug}"), Value::Null, log).await;
        }
        ("POST", "/api/admin/collections/{slug}/delete-preview") => {
            for slug in [VAULT, DERIVED, SHAPES] {
                let uri = format!("/api/admin/collections/{slug}/delete-preview");
                send(&uri, Value::Null, log).await;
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
            for slug in [VAULT, REL, MEDIA, SHAPES, DERIVED, "users"] {
                let got = fx
                    .ok(
                        Method::GET,
                        &format!("/api/admin/collections/{slug}"),
                        Value::Null,
                    )
                    .await;
                let uri = format!("/api/admin/collections/{slug}{suffix}");
                // Saved as it is, a success, or the sweep would reach no further into this
                // schema without anything failing.
                let body = json!({"schema": got["schema"]}).to_string();
                let raw = fx
                    .check(caller, m.clone(), &uri, Some(&body), &[], log)
                    .await;
                if caller.sees == Sees::Admin {
                    match SAVE_REFUSED.iter().find(|(c, _)| *c == slug) {
                        Some((_, why)) => assert_eq!(raw.status, 422, "{uri}: {why}"),
                        None => assert!(
                            raw.status.is_success(),
                            "{} {uri} unchanged: {} {:?}",
                            row.method,
                            raw.status,
                            raw.json()
                        ),
                    }
                }
                let mut schema = got["schema"].clone();
                narrow(&mut schema["fields"]);
                send(&uri, json!({"schema": schema}), log).await;
            }
        }
        (method, path) => panic!("{method} {path}: a route the canary sweep doesn't call"),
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

/// Every row of the route table, as each of `callers`: reads first, writes on fixtures of
/// their own, schema changes last. A route the sweep has no requests for panics, so a new
/// one can't be left out.
async fn sweep(fx: &Fx, callers: &[Caller], log: &mut Log) {
    let (read_rows, writes): (Vec<_>, Vec<_>) = route_table()
        .into_iter()
        .partition(|r| matches!(r.method, Method::GET | Method::HEAD));
    for row in &read_rows {
        log.row = Some((row_key(row), row.document_data));
        let requests = reads(fx, row);
        let (requests, method) = (&requests, &row.method);
        let file = row.path == "/api/{collection}/file/{filename}";
        let logs = join_all(callers.iter().map(|caller| {
            let mut log = log.fork();
            async move {
                for (uri, body) in requests {
                    let body = body.as_deref();
                    fx.check(caller, method.clone(), uri, body, &[], &mut log)
                        .await;
                }
                // The same as `HEAD`, and a file in pieces.
                let (first, _) = &requests[0];
                if *method == Method::GET {
                    fx.check(caller, Method::HEAD, first, None, &[], &mut log)
                        .await;
                }
                for range in ["bytes=0-15", "bytes=-8"].iter().filter(|_| file) {
                    let extra = [("range", *range)];
                    fx.check(caller, Method::GET, first, None, &extra, &mut log)
                        .await;
                }
                log
            }
        }))
        .await;
        logs.into_iter().for_each(|l| log.merge(l));
    }
    let (schema, writes): (Vec<_>, Vec<_>) = writes.into_iter().partition(changes_schema);
    for row in writes.iter().chain(&schema) {
        log.row = Some((row_key(row), row.document_data));
        if one_at_a_time(row) {
            for caller in callers {
                write(fx, row, caller, log).await;
            }
            continue;
        }
        let logs = join_all(callers.iter().map(|caller| {
            let mut log = log.fork();
            async move {
                write(fx, row, caller, &mut log).await;
                log
            }
        }))
        .await;
        logs.into_iter().for_each(|l| log.merge(l));
    }
    log.row = None;
}

/// Whether a write row works on what every caller shares (the schemas, the global, the
/// failed jobs, the accounts), so callers take turns at it; on any other, each caller has fixtures of
/// its own, and they all go at once.
fn one_at_a_time(row: &RouteInfo) -> bool {
    [
        "/api/admin/collections/",
        "/api/globals/",
        "/api/admin/jobs/",
        "/api/users/{id}",
    ]
    .iter()
    .any(|p| row.path.starts_with(p))
}

/// The Admin, who reads every hidden field.
fn admin_caller(fx: &Fx) -> Caller {
    Caller {
        label: "Admin".into(),
        cred: Cred::Cookie(fx.w.site.admin.clone()),
        writer: fx.w.site.admin.clone(),
        user: Some(fx.ids["admin"]),
        kind: Kind::Cookie,
        sees: Sees::Admin,
    }
}

/// Sends `uri` as the Admin: each canary the answer holds, with where it was found.
async fn admin_hits(fx: &Fx, method: Method, uri: &str) -> Vec<Hit> {
    let raw = fx
        .send(&admin_caller(fx).cred, method, uri, None, &[])
        .await;
    assert!(
        raw.status.is_success(),
        "{uri}: {} {:?}",
        raw.status,
        raw.json()
    );
    fx.leaks(&raw)
}

/// Sends `uri` as the Admin: every canary the answer holds.
async fn admin_sees(fx: &Fx, method: Method, uri: &str) -> BTreeSet<String> {
    admin_hits(fx, method, uri)
        .await
        .into_iter()
        .map(|hit| hit.place)
        .collect()
}

/// Every canary in the versions of `vault` document `id`, as the Admin reads them.
async fn admin_sees_versions(fx: &Fx, id: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    for v in &fx.versions[id] {
        let uri = format!("/api/vault/{id}/versions/{v}");
        seen.extend(admin_sees(fx, Method::GET, &uri).await);
    }
    seen
}

/// `requests` as each of `callers`, all callers at once.
async fn each(
    fx: &Fx,
    callers: &[Caller],
    requests: &[(Method, String, Option<Value>)],
    log: &mut Log,
) {
    let logs = join_all(callers.iter().map(|caller| {
        let mut log = log.fork();
        async move {
            for (method, uri, body) in requests {
                let body = body.as_ref().map(Value::to_string);
                fx.check(caller, method.clone(), uri, body.as_deref(), &[], &mut log)
                    .await;
            }
            log
        }
    }))
    .await;
    logs.into_iter().for_each(|l| log.merge(l));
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

/// The swept callers, a group to each test that sweeps every row, so the groups run at
/// once: signed out, the Viewer and the curator's links; the curator and its keys, with
/// the Admin as the control; and the Authors.
const VIEWERS: [&str; 6] = [
    "Anonymous",
    "Viewer",
    "Bearer(viewer)",
    "CuratorShareLink(a)",
    "CuratorShareLink(global)",
    "CuratorPreviewToken(a)",
];
const CURATORS: [&str; 4] = [
    "Curator",
    "CuratorKey(admin)",
    "CuratorKey(read:drafts)",
    "CuratorKey(write)",
];
const AUTHORS: [&str; 3] = ["Author", "Bearer(author)", "AuthorKey(write)"];

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_viewer_never_sees_the_canary_on_any_data_route(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let started = Instant::now();
    let fx = fixtures(common::heavy(opts, connect).await).await;
    let built = started.elapsed();
    let mut log = Log::default();
    sweep(&fx, &pick(&fx, &VIEWERS), &mut log).await;
    log.assert_clean("the sweep");

    // Ownership was tested, not only field rules: the Viewer read published titles, the
    // curator's share link `a`'s draft title, and none of them a draft title not theirs
    // (`check` fails those).
    assert!(
        log.saw("Viewer", "other-v1-title"),
        "Viewer never read a title"
    );
    assert!(log.saw("CuratorShareLink(a)", "a-draft-title"));

    // A share link the Admin mints reads with the Admin's rights: its holder is shown the
    // hidden fields of that one draft. Pinned, so a change either way is a decision.
    let a = fx.docs["a"].clone();
    let minted = fx
        .ok(
            Method::POST,
            &format!("/api/vault/{a}/share"),
            json!({"expiresIn": 3600}),
        )
        .await;
    let link = Cred::Share(minted["token"].as_str().unwrap().to_owned());
    let raw = fx
        .send(
            &link,
            Method::GET,
            &format!("/api/vault/{a}?draft=true"),
            None,
            &[],
        )
        .await;
    assert_eq!(raw.status, 200, "{:?}", raw.json());
    let shown: BTreeSet<String> = fx.leaks(&raw).into_iter().map(|h| h.place).collect();
    assert!(shown.contains("a-draft"), "{shown:?}");

    // `references` holds paths, not values, so the sweep can't see a hidden link named
    // there: `shapes`' hidden `hiddenLink` points at the derived document, and only the
    // Admin is told of it. The Viewer still sees the links it may read.
    let refs = format!("/api/{DERIVED}/{}/references", fx.derived);
    // Every page's paths as `caller`, or as the Admin, and the last page's status.
    let paths = async |caller: Option<&Caller>, log: &mut Log| {
        let mut out = Vec::new();
        for page in 1.. {
            let uri = format!("{refs}?limit=100&page={page}");
            let raw = match caller {
                Some(c) => fx.check(c, Method::GET, &uri, None, &[], log).await,
                None => {
                    let admin = admin_caller(&fx).cred;
                    fx.send(&admin, Method::GET, &uri, None, &[]).await
                }
            };
            let body = raw.json();
            if !raw.status.is_success() {
                return (raw.status, out);
            }
            let docs = body["docs"].as_array().unwrap();
            out.extend(docs.iter().map(|r| r["path"].as_str().unwrap().to_owned()));
            if body["hasNextPage"] != true {
                return (raw.status, out);
            }
        }
        unreachable!()
    };
    let (status, named) = paths(None, &mut log).await;
    assert_eq!(status, 200);
    assert!(
        named.iter().any(|p| p.contains("hiddenLink")),
        "the Admin reads the hidden link: {named:?}"
    );
    for caller in pick(&fx, &VIEWERS) {
        let (status, named) = paths(Some(&caller), &mut log).await;
        assert!(
            !named.iter().any(|p| p.contains("hiddenLink")),
            "{}: references name a hidden field: {named:?}",
            caller.label
        );
        if caller.label == "Viewer" {
            assert_eq!(status, 200);
            assert!(!named.is_empty(), "the Viewer reads no link at all");
        }
    }

    // ETags: a hash over a body holding the hidden field would tell a Viewer it changed.
    // Document routes send none; a file's is over its ID, name and stored object.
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
    // Only the hidden fields change, everywhere the Viewer reads; `a`'s draft title is put
    // back first, so publishing doesn't show it.
    let at = format!("/api/vault/{a}");
    let body = json!({"secret": fx.plant("etag-a"), "title": fx.value_of("a-save2-title")});
    fx.ok(Method::PATCH, &at, body).await;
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
    report("viewers", &fx, &log, built, started);
    fx.w.pool().close().await;
}

fn report(what: &str, fx: &Fx, log: &Log, built: Duration, started: Instant) {
    eprintln!(
        "canary sweep, {what}: {} requests, {} canaries, fixtures {:.1}s, total {:.1}s",
        log.sent,
        fx.planted().list.len(),
        built.as_secs_f64(),
        started.elapsed().as_secs_f64()
    );
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_curator_never_sees_the_canary_on_any_data_route(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let started = Instant::now();
    let fx = fixtures(common::heavy(opts, connect).await).await;
    let built = started.elapsed();
    // Each swept caller is in one group.
    let mut grouped: Vec<&str> = VIEWERS
        .iter()
        .chain(&CURATORS)
        .chain(&AUTHORS)
        .copied()
        .collect();
    let mut all: Vec<&str> = fx.callers.iter().map(|c| c.label.as_str()).collect();
    grouped.sort_unstable();
    all.sort_unstable();
    assert_eq!(grouped, all, "a swept caller in no group, or in two");
    let before: Vec<(String, Vis)> = {
        let planted = fx.planted.lock().unwrap();
        planted
            .list
            .iter()
            .map(|c| (c.place.clone(), c.vis))
            .collect()
    };

    // Every row as the curator and its keys, and as the Admin, the control.
    let mut log = Log::default();
    let mut callers = pick(&fx, &CURATORS);
    callers.push(admin_caller(&fx));
    sweep(&fx, &callers, &mut log).await;
    log.assert_clean("the sweep");

    // Every canary planted before the sweep, the Admin saw on its reads, so none passes
    // for hidden by being out of reach.
    let reads: BTreeSet<String> = route_table()
        .iter()
        .filter(|r| r.method == Method::GET)
        .map(row_key)
        .collect();
    let seen: BTreeSet<&String> = log
        .admin_seen
        .iter()
        .filter(|(row, _)| reads.contains(*row))
        .flat_map(|(_, places)| places)
        .collect();
    let unseen: Vec<&String> = before
        .iter()
        .filter(|(place, _)| !seen.contains(place))
        // A trashed document's published copy: no read serves it (the trash shows the
        // draft, and its versions are gone with it) until it's restored, which the sweep's
        // restores do, and read back, on documents of their own.
        .filter(|(place, _)| !(place.starts_with("trashed") && place.contains("-v1")))
        .filter(|(_, vis)| *vis != Vis::Never)
        .map(|(place, _)| place)
        .collect();
    assert!(
        unseen.is_empty(),
        "planted, but even the Admin never sees them on the swept reads: {unseen:?}"
    );

    // Each data row showed the Admin a canary, or says why it can't.
    let exempt: BTreeMap<&str, &str> = NO_VALUES.into_iter().collect();
    let data: BTreeSet<String> = route_table()
        .iter()
        .filter(|r| r.document_data)
        .map(row_key)
        .collect();
    for row in exempt.keys() {
        assert!(data.contains(*row), "NO_VALUES names {row}, not a data row");
    }
    let blind: Vec<&String> = data
        .iter()
        .filter(|row| !log.admin_seen.contains_key(*row) && !exempt.contains_key(row.as_str()))
        .collect();
    assert!(
        blind.is_empty(),
        "data rows where the Admin never saw a canary, so the sweep proves nothing there \
         (plant one it can carry, or add the row to NO_VALUES with why): {blind:?}"
    );
    let stale: Vec<(&&str, &BTreeSet<String>)> = exempt
        .keys()
        .filter_map(|row| Some((row, log.admin_seen.get(*row)?)))
        .collect();
    assert!(
        stale.is_empty(),
        "rows in NO_VALUES where the Admin does see a canary: take them out: {stale:?}"
    );

    // Not vacuous: every data row succeeded for one of the curator's callers (it may do
    // anything with content), so success answers were searched, not only refusals.
    let mut reached = BTreeSet::new();
    for line in &log.succeeded {
        let (method, uri) = line.split_once(' ').unwrap();
        for row in &data {
            let (m, path) = row.split_once(' ').unwrap();
            if m == method && matches_path(path, uri) {
                reached.insert(row.clone());
            }
        }
    }
    let missed: Vec<_> = data
        .difference(&reached)
        .filter(|r| *r != "POST /api/setup")
        .collect();
    assert!(
        missed.is_empty(),
        "no caller ever got a success from: {missed:?}"
    );

    // The Curator reads every copy: another Author's draft title too.
    assert!(log.saw("Curator", "other-draft-title"));

    // The typed canaries are found as what they are: the Admin's `shapes` answers hold the
    // number, the date, the choice and the linked IDs, and, populated, the linked
    // documents' titles and file names.
    let shapes = &fx.extra.iter().find(|(c, _)| *c == SHAPES).unwrap().1;
    for (q, want) in [
        (
            "depth=0",
            &[
                "shape-v1-number",
                "shape-v1-date",
                CHOICE,
                "locked0-id",
                "locked-file0-id",
            ][..],
        ),
        (
            "depth=1",
            &["locked0-title", "locked-file0-name", "locked-file0-alt"][..],
        ),
        (
            "depth=0&draft=true",
            &[
                "shape-draft-number",
                "shape-draft-date",
                "locked1-id",
                "locked-file1-id",
            ][..],
        ),
    ] {
        let seen = admin_sees(&fx, Method::GET, &format!("/api/{SHAPES}/{shapes}?{q}")).await;
        for place in want {
            assert!(seen.contains(*place), "?{q}: {place} not in {seen:?}");
        }
    }

    // Document writes reached `derived` and `shapes` for swept callers, not only `vault`.
    for c in WRITTEN {
        for (method, end) in [
            ("PATCH", ""),
            ("POST", "/publish"),
            ("POST", "/unpublish"),
            ("PUT", "/schedule"),
        ] {
            let prefix = format!("{method} /api/{c}/");
            assert!(
                log.succeeded
                    .iter()
                    .any(|l| l.starts_with(&prefix) && l.ends_with(end) && !l.contains("/trash")),
                "no swept caller's `{prefix}…{end}` succeeded"
            );
        }
    }

    // A `nextCursor` is hex: the Admin's holds a canary title, and the matcher reads it.
    let (own, other) = (&fx.docs["own"], &fx.docs["other"]);
    let uri = format!("/api/vault?where[id][in]={own},{other}&sort=title&limit=1");
    let raw = fx
        .send(&admin_caller(&fx).cred, Method::GET, &uri, None, &[])
        .await;
    let cursor = raw.json()["nextCursor"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    {
        let planted = fx.planted.lock().unwrap();
        let found = planted.find(cursor.as_bytes());
        assert!(
            found.iter().any(|f| {
                matches!(planted.list[f.id].vis, Vis::Title(_)) && f.how == "hex-decoded, whole"
            }),
            "the cursor's title wasn't read: {cursor:?} {:?}",
            found.iter().map(|f| &f.how).collect::<Vec<_>>()
        );
    }

    log.assert_clean("the controls");
    report("curators", &fx, &log, built, started);
    fx.w.pool().close().await;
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
async fn error_paths_never_carry_the_canary(opts: PgPoolOptions, connect: PgConnectOptions) {
    let fx = fixtures(common::heavy(opts, connect).await).await;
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
        let theirs = fx.value_of("other-draft");
        // Unique among drafts isn't checked: published a copy, a clash.
        let published = fx.value_of("a-save2");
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
            json!({"body": link_to(REL, &nothing)}),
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
            // Sorted on a page of one, the cursor would carry the hidden value.
            "/api/vault?sort=secret&limit=1&draft=true".to_owned(),
            "/api/vault?sort=-secret&limit=1".to_owned(),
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

    // A lock on a document only the Admin may read: its ID is a canary, so the list of
    // `locked`'s locks may not name it to anyone else.
    let hidden = format!("/api/{LOCKED}/{}/lock", fx.locked[0]);
    expect(
        &admin_caller(&fx),
        Method::POST,
        &hidden,
        Value::Null,
        &[],
        &[200],
        &mut log,
    )
    .await;
    for caller in &callers {
        let uri = format!("/api/{LOCKED}/locks");
        fx.check(caller, Method::GET, &uri, None, &[], &mut log)
            .await;
    }

    // Another caller's lock on a document with canaries: a take is refused with 409
    // `locked`, naming the holder, and reading the lock names them too. Neither answer
    // carries a value of the document's, to anyone who may edit it or anyone refused.
    let admin = admin_caller(&fx);
    let global = format!("/api/globals/{GLOBAL}/lock");
    for caller in &callers {
        let refused = caller.label == "Viewer";
        let writer = match caller.label.contains("uthor") {
            true => caller.writer.as_str(),
            false => fx.admin(),
        };
        let (id, _) = fx.fresh(writer, "lock-other").await;
        let at = format!("/api/vault/{id}/lock");
        let mut held = Vec::new();
        for uri in [&at, &global] {
            held.push(
                expect(
                    &admin,
                    Method::POST,
                    uri,
                    Value::Null,
                    &[],
                    &[200],
                    &mut log,
                )
                .await,
            );
            // An Author may not change the global.
            let refused = refused || (uri == &global && caller.label.contains("uthor"));
            let (take, read): (&[u16], &[u16]) = match refused {
                true => (&[401, 403, 404], &[401, 403, 404]),
                false => (&[409], &[200]),
            };
            let raw = expect(caller, Method::POST, uri, Value::Null, &[], take, &mut log).await;
            let got = expect(caller, Method::GET, uri, Value::Null, &[], read, &mut log).await;
            if !refused {
                let admin_id = json!(fx.ids["admin"]);
                assert_eq!(raw.json()["code"], "locked", "{uri}: {:?}", raw.json());
                assert_eq!(raw.json()["lockedBy"]["id"], admin_id, "{:?}", raw.json());
                assert_eq!(got.json()["lockedBy"]["id"], admin_id, "{:?}", got.json());
            }
        }
        // The collection's list names the same holder, keyed by the document's ID.
        let (want, read): (&[u16], _) = match refused {
            true => (&[401, 403, 404], false),
            false => (&[200], true),
        };
        let list = expect(
            caller,
            Method::GET,
            "/api/vault/locks",
            Value::Null,
            &[],
            want,
            &mut log,
        )
        .await;
        if read {
            let by = &list.json()["locks"][&id]["lockedBy"]["id"];
            assert_eq!(by, &json!(fx.ids["admin"]), "{:?}", list.json());
        }
        // Writes sent with `Tachyon-If-Not-Locked`: the 423 names the holder, and only to
        // who may change the document. Nothing is written, so the fixtures stand.
        let check = [("tachyon-if-not-locked", "true")];
        let doc = format!("/api/vault/{id}");
        let entries = json!({"documents": [{"collection": VAULT, "id": id}]});
        let key = caller.label.contains("Key");
        for (method, uri, body, global, publish) in [
            (
                Method::PATCH,
                doc.clone(),
                json!({"title": "late"}),
                false,
                false,
            ),
            (
                Method::POST,
                format!("{doc}/publish"),
                Value::Null,
                false,
                true,
            ),
            (Method::DELETE, doc.clone(), Value::Null, false, false),
            (
                Method::POST,
                "/api/publish-batch".into(),
                entries,
                false,
                true,
            ),
            (
                Method::PATCH,
                format!("/api/globals/{GLOBAL}"),
                json!({"title": "late"}),
                true,
                false,
            ),
            (
                Method::POST,
                format!("/api/globals/{GLOBAL}/publish"),
                Value::Null,
                true,
                true,
            ),
        ] {
            // A `write` key and an Author may not publish, nor an Author change the global.
            let author = caller.label.contains("uthor");
            let no = refused || (publish && (key || author)) || (global && author);
            let want: &[u16] = if no { &[401, 403, 404] } else { &[423] };
            let raw = expect(caller, method.clone(), &uri, body, &check, want, &mut log).await;
            if !no {
                let by = &raw.json()["lockedBy"]["id"];
                assert_eq!(
                    by,
                    &json!(fx.ids["admin"]),
                    "{method} {uri}: {:?}",
                    raw.json()
                );
            }
        }
        // The global's lock given back, for the next caller.
        let token = held[1].json()["lockToken"].as_str().unwrap().to_owned();
        let sent = [("tachyon-lock-token", token.as_str())];
        expect(
            &admin,
            Method::DELETE,
            &global,
            Value::Null,
            &sent,
            &[204],
            &mut log,
        )
        .await;
    }

    // Job errors (S8): the problem is filtered for a viewer who can't read the field, and
    // `last_error` (which may hold a Postgres detail with the value) is never shown, to
    // anyone, the Admin included.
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
                assert_eq!(error["problem"]["hiddenErrors"], true, "{error}");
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
    fx.w.pool().close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn versions_diffs_trash_and_history_never_carry_it(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = fixtures(common::heavy(opts, connect).await).await;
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
    docs.extend(
        fx.extra
            .iter()
            .map(|(c, id)| (format!("/api/{c}/{id}"), id.clone())),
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
        requests.push(get(format!("/api/vault/trash/{id}")));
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
        let gone = fx
            .fresh_trashed(VAULT, &caller.writer, "history-trash")
            .await;
        let uri = format!("/api/vault/trash/{gone}/restore");
        fx.check(caller, Method::POST, &uri, None, &[], &mut log)
            .await;
        // Back from the trash: both copies, the published one unread since its trashing.
        for q in ["", "?draft=true", "?depth=2"] {
            let uri = format!("/api/vault/{gone}{q}");
            fx.check(caller, Method::GET, &uri, None, &[], &mut log)
                .await;
        }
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
    let seen = admin_sees(&fx, Method::GET, "/api/vault/trash").await;
    assert!(seen.iter().any(|p| p.starts_with("trashed")), "{seen:?}");
    log.assert_clean("versions, diffs, trash and history");
    fx.w.pool().close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn every_populate_and_join_depth_hides_it(opts: PgPoolOptions, connect: PgConnectOptions) {
    let fx = fixtures(common::heavy(opts, connect).await).await;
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
                    json!({"title": "hi", "rel": r1, "img": fx.media, "der": fx.derived,
                           "body": fx.body_links()}),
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
        let seen = admin_sees(&fx, Method::GET, &format!("/api/vault/{a}?depth={depth}")).await;
        for k in 1..=CHAIN {
            let place = format!("rel{k}-published");
            assert_eq!(
                seen.contains(&place),
                k <= depth,
                "depth {depth}, {place}: {seen:?}"
            );
        }
    }
    let seen = admin_sees(&fx, Method::GET, &format!("/api/rel/{r1}?depth=1")).await;
    assert!(
        seen.contains("a-save2"),
        "the join shows `a` to the Admin: {seen:?}"
    );
    log.assert_clean("populate and joins");
    fx.w.pool().close().await;
}

#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_author_never_sees_another_authors_canary(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = fixtures(common::heavy(opts, connect).await).await;
    let mut log = Log::default();
    let authors = pick(&fx, &AUTHORS);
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
    // Ownership, not only field rules: each Author read its own draft's title (and
    // `check` failed any of `author2`'s draft or the Admin's).
    for author in &authors {
        assert!(
            log.saw(&author.label, "own-draft-title"),
            "{} never read its own draft's title",
            author.label
        );
    }
    log.assert_clean("an Author's view");
    fx.w.pool().close().await;
}

#[test]
fn the_matcher_finds_a_canary_however_its_carried() {
    let mut planted = Planted::new(8);
    let value = planted.plant("x", Vis::Hidden);
    let other = planted.plant("y", Vis::Hidden);
    let number = planted.plant_number("n").to_string();
    let id = Uuid::now_v7();
    planted.plant_exact("id", &id.to_string(), Vis::Hidden);
    let date = planted.plant_date("d");
    // Each canary found in `hay`, by place, with how.
    let all = |hay: &[u8]| -> Vec<(String, String, bool)> {
        planted
            .find(hay)
            .into_iter()
            .map(|f| (planted.list[f.id].place.clone(), f.how, f.cased))
            .collect()
    };
    let how = |hay: &[u8]| -> Option<String> {
        let found = all(hay);
        assert!(
            found.iter().all(|(place, ..)| place == "x"),
            "only `x` is in {:?}: {found:?}",
            String::from_utf8_lossy(hay)
        );
        found.into_iter().next().map(|(_, how, _)| how)
    };
    let found = |hay: String, want: &str| {
        let got = how(hay.as_bytes());
        assert!(
            got.as_deref().is_some_and(|g| g.starts_with(want)),
            "{hay:?}: wanted {want}, got {got:?}"
        );
    };
    let hex = |s: &str| -> String { s.bytes().map(|b| format!("{b:02x}")).collect() };

    found(format!(r#"{{"secret":"{value}"}}"#), "raw, whole");
    found(value.to_lowercase(), "raw, whole");
    let mangled = format!("{}_{}", &value[..11], &value[12..]).to_lowercase();
    found(mangled, "raw, partial");
    for pad in ["", "a", "ab"] {
        for engine in [
            base64::engine::general_purpose::STANDARD,
            base64::engine::general_purpose::URL_SAFE_NO_PAD,
        ] {
            let encoded = engine.encode(format!("{pad}{value}"));
            found(format!("tcl_{encoded}"), "base64-decoded, whole");
        }
    }
    // The list cursor: hex of `[sort value, id, sort]`, as `Cursor::encode` writes it.
    let cursor = json!([value, Uuid::now_v7(), "secret"]).to_string();
    found(
        format!(r#"{{"nextCursor":"{}"}}"#, hex(&cursor)),
        "hex-decoded, whole",
    );
    found(
        hex(&format!("a{value}")).to_uppercase(),
        "hex-decoded, whole",
    );
    let percent: String = value.bytes().map(|b| format!("%{b:02X}")).collect();
    found(format!("/s/{percent}?t=x"), "percent-decoded, whole");
    let escaped: String = value
        .chars()
        .map(|c| format!("\\u{:04x}", c as u32))
        .collect();
    found(format!(r#"{{"t":"{escaped}"}}"#), "\\u-unescaped, whole");
    // Cut short at either end, or a piece from anywhere, the middle too.
    found(value[..12].to_owned(), "raw, partial");
    found(value[value.len() - 9..].to_owned(), "raw, partial");
    for at in 0..=VALUE_LEN - 8 {
        found(format!("<b>{}</b>", &value[at..at + 8]), "raw, partial");
    }
    // In the case it was stored in, or lowercased like a slug.
    let cased = |hay: &str| all(hay.as_bytes()).first().is_some_and(|(_, _, c)| *c);
    assert!(cased(&value) && cased(&value[5..15]));
    assert!(!cased(&value.to_lowercase()) && !cased(&value[5..15].to_lowercase()));

    // Typed canaries, whole and only whole.
    let typed = |hay: String, want: Option<&str>| {
        let got: Vec<String> = all(hay.as_bytes()).into_iter().map(|(p, ..)| p).collect();
        assert_eq!(got.first().map(String::as_str), want, "{hay:?}: {got:?}");
    };
    typed(format!(r#"{{"n":{number}}}"#), Some("n"));
    typed(format!(r#"{{"n":{number}.0,"m":7}}"#), Some("n"));
    typed(format!("/api/x?where[n][equals]={number}"), Some("n"));
    typed(
        hex(&json!([number.parse::<i64>().unwrap(), "n"]).to_string()),
        Some("n"),
    );
    typed(format!("1{number} {number}1 {}", &number[1..]), None);
    typed(format!(r#"{{"owner":"{id}"}}"#), Some("id"));
    typed(
        format!("/api/locked/{}", id.to_string().to_uppercase()),
        Some("id"),
    );
    typed(format!("tcl_{}", id.simple()), Some("id"));
    typed(hex(&json!({"owner": id}).to_string()), Some("id"));
    typed(id.to_string()[..30].to_owned(), None);
    typed(format!(r#"{{"when":"{date}"}}"#), Some("d"));
    typed(date[..10].to_owned(), None);

    // Nothing in what an answer is made of reads as a canary.
    let mut noise = String::new();
    for _ in 0..50 {
        let id = Uuid::now_v7();
        noise.push_str(&format!(
            "{id} {} {} tcl_{} ",
            hex(&id.to_string()),
            id.simple(),
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(id.as_bytes())
        ));
    }
    noise.push_str(
        r#"{"docs":[],"hasNextPage":false,"totalDocs":0,"page":1,"limit":10,
            "createdAt":"2026-12-27T20:21:00.000Z","n":1766866860123,"m":424242} %zz \uzzzz"#,
    );
    assert_eq!(all(noise.as_bytes()), []);
    assert_eq!(
        how(&value.as_bytes()[..7]),
        None,
        "shorter than the least piece"
    );
    assert!(all(other.as_bytes()).iter().all(|(place, ..)| place == "y"));
}

/// A transfer carries its creator's data: its file, its name and its ledger (a row's source
/// key and message quote the file). With canaries in each, the Admin's transfer is read by
/// every swept caller on every route that shows any of it, and the list: only the Admin,
/// its creator, sees them; everyone else is refused or finds it missing, and never sees
/// one. Steps 7 and 8 revisit this when row messages quote cells and exports carry
/// documents.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn a_transfer_shows_its_data_to_its_creator_alone(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = fixtures(common::heavy(opts, connect).await).await;
    let (file, name) = (fx.plant("transfer-file"), fx.plant("transfer-name"));
    let (key, message) = (fx.plant("transfer-key"), fx.plant("transfer-message"));
    let csv = format!("title\r\n{file}\r\n");
    let body = format!(
        "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}.csv\"\r\n\r\n{csv}\r\n--b--\r\n"
    );
    let uri = format!("/api/admin/transfers?collection={VAULT}");
    let admin = fx.w.site.admin.clone();
    let (status, json) =
        fx.w.site
            .send(&Method::POST, &uri, Some(&body), Some(&admin))
            .await;
    assert_eq!(status, 201, "{json}");
    let id = id_of(&json);
    let row = tachyon_db::transfers::LedgerRow {
        phase: "write".into(),
        seq: 0,
        line: Some(2),
        source_key: Some(key),
        outcome: "failed".into(),
        collection_id: None,
        document_id: None,
        notes: Some(json!([{"path": "title", "message": message, "code": "x"}])),
    };
    let mut conn = fx.w.pool().acquire().await.unwrap();
    tachyon_db::transfers::insert_rows_in(&mut conn, id.parse().unwrap(), "dry", &[row])
        .await
        .unwrap();
    drop(conn);

    // A real dry run whose cell the import quotes in a row message: the Admin's file,
    // under the same rule as the rest of its transfer.
    let cell = fx.plant("transfer-cell");
    let csv = format!("title,n\r\nok,{cell}\r\n");
    let body = format!(
        "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"n.csv\"\r\n\r\n{csv}\r\n--b--\r\n"
    );
    let (status, json) =
        fx.w.site
            .send(&Method::POST, &uri, Some(&body), Some(&admin))
            .await;
    assert_eq!(status, 201, "{json}");
    let quoted = id_of(&json);
    let options = json!({"collection": VAULT, "mode": "create"}).to_string();
    let dry = format!("/api/admin/transfers/{quoted}/dry-run");
    let (status, json) =
        fx.w.site
            .send(&Method::POST, &dry, Some(&options), Some(&admin))
            .await;
    assert_eq!(status, 202, "{json}");
    reviewed(&fx, &quoted).await;

    let mut labels: Vec<&str> = VIEWERS.to_vec();
    labels.extend(CURATORS);
    labels.extend(AUTHORS);
    let mut callers = pick(&fx, &labels);
    callers.push(admin_caller(&fx));
    let mut uris = Vec::new();
    for t in [&id, &quoted] {
        let at = format!("/api/admin/transfers/{t}");
        uris.extend([
            at.clone(),
            format!("{at}/rows"),
            format!("{at}/report.csv"),
            format!("{at}/file"),
        ]);
    }
    let mut log = Log::default();
    for caller in &callers {
        let admin = caller.sees == Sees::Admin;
        for uri in &uris {
            let raw = fx
                .check(caller, Method::GET, uri, None, &[], &mut log)
                .await;
            let want: &[u16] = if admin { &[200] } else { &[401, 403, 404] };
            assert!(
                want.contains(&raw.status.as_u16()),
                "GET {uri} as {}: {}",
                caller.label,
                raw.status
            );
        }
        let raw = fx
            .check(
                caller,
                Method::GET,
                "/api/admin/transfers",
                None,
                &[],
                &mut log,
            )
            .await;
        let listed = raw.json()["docs"]
            .as_array()
            .is_some_and(|d| d.iter().any(|t| t["id"] == id.as_str()));
        assert_eq!(listed, admin, "the list as {}", caller.label);
    }
    log.assert_clean("a transfer's data");
    for place in [
        "transfer-file",
        "transfer-name",
        "transfer-key",
        "transfer-message",
        "transfer-cell",
    ] {
        assert!(log.saw("Admin", place), "the Admin never saw {place}");
    }

    // A field its importer can't read: a cell of it that can't be read as its type is
    // never quoted back, to the importer or anyone.
    let schema = json!({"slug": "ledgered", "fields": [
        {"name": "title", "type": "text"},
        {"name": "cost", "type": "number", "access": hidden()}]});
    fx.ok(Method::POST, "/api/admin/collections", schema).await;
    let secret = "notanumber-kept-from-the-author";
    let csv = format!("title,cost\r\nok,{secret}\r\n");
    let body = format!(
        "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"c.csv\"\r\n\r\n{csv}\r\n--b--\r\n"
    );
    let author = fx.cookies["author"].clone();
    let (status, json) =
        fx.w.site
            .send(
                &Method::POST,
                "/api/admin/transfers?collection=ledgered",
                Some(&body),
                Some(&author),
            )
            .await;
    assert_eq!(status, 201, "{json}");
    let theirs = id_of(&json);
    let options = json!({"collection": "ledgered", "mode": "create"}).to_string();
    let dry = format!("/api/admin/transfers/{theirs}/dry-run");
    let (status, json) =
        fx.w.site
            .send(&Method::POST, &dry, Some(&options), Some(&author))
            .await;
    assert_eq!(status, 202, "{json}");
    reviewed(&fx, &theirs).await;
    let rows = format!("/api/admin/transfers/{theirs}/rows");
    for who in [&author, &admin] {
        let (status, json) = fx.w.site.send(&Method::GET, &rows, None, Some(who)).await;
        assert_eq!(status, 200, "{json}");
        assert_eq!(json["docs"][0]["outcome"], "failed", "{json}");
        assert_eq!(json["docs"][0]["notes"][0]["path"], "cost", "{json}");
        assert!(
            !json.to_string().contains(secret),
            "the cell was quoted: {json}"
        );
    }
}

/// Runs what's due on a worker over `fx`'s files until transfer `id`'s dry run is done.
async fn reviewed(fx: &Fx, id: &str) {
    until_state(fx, id, "import", "reviewed").await;
}

/// Runs `kind` jobs on a worker over `fx`'s files until transfer `id` is in `want`.
async fn until_state(fx: &Fx, id: &str, kind: &str, want: &str) {
    until_all(fx, &[id.to_owned()], kind, want).await;
}

/// Runs `kind` jobs on one worker over `fx`'s files until every transfer of `ids` is in
/// `want`. The worker has a pool of its own, closed once they're there, so it runs nothing
/// after: the sweep counts on no worker running what it queues. The pool has room for the
/// worker beside what every router starts with (its schema listener, index heal, sweeps),
/// so a job never waits on a connection they hold.
async fn until_all(fx: &Fx, ids: &[String], kind: &str, want: &str) {
    let mut options = sample_options(fx.w.dir.path());
    options.jobs.workers = 1;
    let connect = (*fx.w.pool().connect_options()).clone();
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .connect_with(connect)
        .await
        .unwrap();
    let _worker = tachyon_api::router_with(pool.clone(), options)
        .await
        .unwrap();
    let ids: Vec<Uuid> = ids.iter().map(|id| id.parse().unwrap()).collect();
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        sqlx::query("UPDATE jobs SET run_at = now() WHERE kind = $1 AND state = 'queued'")
            .bind(kind)
            .execute(fx.w.pool())
            .await
            .unwrap();
        let states: Vec<(Uuid, String, Option<String>)> =
            sqlx::query_as("SELECT id, state, plan->>'error' FROM transfers WHERE id = ANY($1)")
                .bind(&ids)
                .fetch_all(fx.w.pool())
                .await
                .unwrap();
        let behind: Vec<_> = states.iter().filter(|(_, s, _)| s != want).collect();
        if states.len() == ids.len() && behind.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "transfers never got to {want}: {behind:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    pool.close().await;
}

/// An export job writes what its maker may read, as they read it when it runs, into a file
/// only they (and Admins) download. Each caller who may read `vault` exports it in every
/// format, drafts and links included, and reads back the file: none holds a canary they
/// may not see, and the Admin's holds what it reads.
#[sqlx::test(migrator = "tachyon_db::MIGRATOR")]
async fn an_export_file_holds_only_what_its_maker_reads(
    opts: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fx = fixtures(common::heavy(opts, connect).await).await;
    let mut labels: Vec<&str> = vec!["Viewer", "Bearer(viewer)"];
    labels.extend(CURATORS);
    labels.extend(AUTHORS);
    let mut callers = pick(&fx, &labels);
    callers.push(admin_caller(&fx));
    let mut log = Log::default();
    let uri = format!("/api/{VAULT}/export");
    // Every caller's exports asked for first, then run by one worker, as a server would.
    let mut made = Vec::new();
    for caller in &callers {
        for params in [
            json!({"format": "csv", "draft": true, "depth": 2}),
            json!({"format": "json", "draft": true, "depth": 2, "richText": "markdown"}),
            json!({"format": "ndjson", "depth": 1, "lists": "text"}),
        ] {
            let body = params.to_string();
            let raw = fx
                .check(caller, Method::POST, &uri, Some(&body), &[], &mut log)
                .await;
            // A read-only key may read, but not make a transfer that writes a file.
            if raw.status != StatusCode::ACCEPTED {
                assert!(
                    [401, 403].contains(&raw.status.as_u16()),
                    "POST {uri} as {}: {}",
                    caller.label,
                    raw.status
                );
                continue;
            }
            made.push((
                caller,
                raw.json()["transfer"]["id"].as_str().unwrap().to_owned(),
            ));
        }
    }
    let ids: Vec<String> = made.iter().map(|(_, id)| id.clone()).collect();
    let started = Instant::now();
    until_all(&fx, &ids, "export", "done").await;
    // Small exports of a few documents each: a worker gets through them in moments.
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "{} exports took {:?}",
        ids.len(),
        started.elapsed()
    );
    for (caller, id) in &made {
        let file = format!("/api/admin/transfers/{id}/file");
        let raw = fx
            .check(caller, Method::GET, &file, None, &[], &mut log)
            .await;
        assert_eq!(raw.status, 200, "GET {file} as {}", caller.label);
    }
    log.assert_clean("an export's file");
    let admin_saw = log.seen.iter().filter(|(who, _)| who == "Admin").count();
    assert!(
        admin_saw > 10,
        "the Admin's exports hold the canaries it reads: {admin_saw}"
    );
}
