use std::borrow::{Borrow, Cow};
use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Keys the API adds to every document, so top-level fields can't use them.
pub const RESERVED_FIELD_NAMES: &[&str] = &["id", "createdAt", "updatedAt", "status"];
/// Reserved too on collections with drafts, whose documents report when they were published.
pub const DRAFTS_RESERVED_FIELD_NAME: &str = "publishedAt";

/// Paths under `/api` that belong to the server rather than to a collection.
pub const RESERVED_SLUGS: &[&str] = &[
    "access",
    "admin",
    "auth",
    "blocks",
    "globals",
    "search",
    "graphql",
    "plugins",
    "setup",
    "upload-instructions",
    "publish-batch",
];

/// The slug of the system collection folders live in. Not reserved: it's made at startup,
/// and gives way to a collection of the owner's own only while unused
/// (`tachyon_db::folders::give_way_in`).
pub const FOLDERS: &str = "folders";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CollectionSchema {
    pub slug: String,
    #[serde(default)]
    pub kind: CollectionKind,
    pub fields: Vec<Field>,
    /// What other collections get when they populate a link to this one, as a `select`.
    #[serde(default, rename = "defaultPopulate")]
    pub default_populate: Option<Map<String, Value>>,
    /// Who may read, create, update and delete its documents; see `access`.
    #[serde(default)]
    pub access: Option<crate::access::CollectionAccess>,
    /// What editors call one document or row, and several.
    #[serde(default)]
    pub labels: Option<Labels>,
    /// Where a document lives on the site, such as `/blog/{slug}`: what an internal link in
    /// rendered rich text points at. `{field}` is a top-level text or slug field's value.
    #[serde(default)]
    pub url: Option<String>,
    /// Keep past versions of each document, and with `drafts`, a working copy apart from
    /// the published one. `true` turns it on with the defaults.
    #[serde(default, deserialize_with = "versions_flag")]
    pub versions: Option<Versions>,
    /// The collection holds files: `true` with the defaults, or upload options. See `uploads`.
    #[serde(default, with = "upload_flag", skip_serializing_if = "Option::is_none")]
    pub upload: Option<crate::uploads::Upload>,
    /// Documents can be filed in folders.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub folders: bool,
    /// Whether an editor opening a document holds a lock on it; see `LockDocuments`.
    #[serde(
        default,
        rename = "lockDocuments",
        with = "lock_flag",
        skip_serializing_if = "LockDocuments::is_default"
    )]
    pub lock_documents: LockDocuments,
    /// Where the admin previews a document on the site; see `CollectionAdmin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin: Option<CollectionAdmin>,
    /// Whether rows may be imported into it (S10); on unless turned off, never for users
    /// (`allows_import`).
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub import: bool,
    /// Whether its documents may be exported (S10); on unless turned off.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub export: bool,
    /// `data()`'s answer, worked out on first use. Schemas are built once and read many
    /// times; change `fields` only on a schema whose `data()` hasn't been asked for.
    #[serde(skip)]
    data: OnceLock<Vec<Field>>,
}

fn yes() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

impl PartialEq for CollectionSchema {
    fn eq(&self, other: &Self) -> bool {
        (
            &self.slug,
            self.kind,
            &self.fields,
            &self.default_populate,
            &self.access,
            &self.labels,
            &self.url,
            &self.versions,
            &self.upload,
            self.folders,
            self.lock_documents,
            &self.admin,
        ) == (
            &other.slug,
            other.kind,
            &other.fields,
            &other.default_populate,
            &other.access,
            &other.labels,
            &other.url,
            &other.versions,
            &other.upload,
            other.folders,
            other.lock_documents,
            &other.admin,
        ) && (self.import, self.export) == (other.import, other.export)
    }
}

/// `admin` on a collection or global: how the admin lists and shows its documents, and
/// where it shows one on the site. Each `url` is a path such as `/blog/{slug}`, joined to
/// `[live_preview] site_url` from the server's config, so one schema serves every
/// environment. None of it changes what the API does.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionAdmin {
    /// The page a "Preview" button opens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<Preview>,
    /// The page shown beside the editor as it changes, at each breakpoint's size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_preview: Option<LivePreview>,
    /// The top-level field whose value names a document in lists and titles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_as_title: Option<String>,
    /// The list's columns: top-level field names, `id`, `createdAt`, `updatedAt` or `status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_columns: Option<Vec<String>>,
    /// The top-level text fields the list's search box looks in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list_searchable_fields: Option<Vec<String>>,
    /// The sidebar heading it's listed under.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// A line shown under its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Left out of the sidebar, though still reachable by URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    /// No link to a document's API URL on its edit screen.
    #[serde(
        default,
        rename = "hideAPIURL",
        skip_serializing_if = "Option::is_none"
    )]
    pub hide_api_url: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pagination: Option<Pagination>,
}

/// How many documents a list page shows, and the choices offered; each 1-100.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pagination {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<Vec<u32>>,
}

/// What `admin.defaultColumns` may name besides the fields: what every document has.
pub(crate) const DOCUMENT_COLUMNS: &[&str] = &["id", "createdAt", "updatedAt", "status"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub url: String,
    /// The page a share link opens: the only template that takes `{token}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_url: Option<String>,
}

/// Either key may be left to `[live_preview]`'s defaults, which the schema's win over.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LivePreview {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breakpoints: Option<Vec<Breakpoint>>,
}

/// A size the live preview can be shown at, in pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Breakpoint {
    pub name: String,
    pub label: String,
    pub width: u32,
    pub height: u32,
}

/// Each limit is 1-100, and the default one of the choices when both are given.
fn check_pagination(p: &Pagination) -> Result<(), SchemaError> {
    let at = |path: String| {
        Err(SchemaError::At {
            path,
            message: "must be from 1 to 100".into(),
        })
    };
    for (i, limit) in p.limits.iter().flatten().enumerate() {
        if !(1..=100).contains(limit) {
            return at(format!("admin.pagination.limits.{i}"));
        }
    }
    if let Some(d) = p.default_limit {
        if !(1..=100).contains(&d) {
            return at("admin.pagination.defaultLimit".into());
        }
        if let Some(limits) = &p.limits
            && !limits.contains(&d)
        {
            return Err(SchemaError::At {
                path: "admin.pagination.defaultLimit".into(),
                message: format!("{d} must be one of limits"),
            });
        }
    }
    Ok(())
}

/// Why a live preview URL can't take `{token}`.
pub const LIVE_PREVIEW_TOKEN: &str =
    "`{token}` goes only in shareUrl; live preview gets its token by postMessage";

/// Why a preview URL can't take `{token}`.
const PREVIEW_TOKEN: &str =
    "Preview hands its token to the site by postMessage; `{token}` goes only in shareUrl";

/// Placeholders every preview template takes, besides its fields'.
const PREVIEW_PLACEHOLDERS: &[&str] = &["id", "collection", "locale"];

/// Checks a preview template: a path (`/...`) whose every `{` closes on a placeholder
/// `field` accepts or one of `PREVIEW_PLACEHOLDERS`, or `{token}` where `token_refused` is
/// `None`: only a share URL's. Elsewhere `{token}` is refused with `token_refused`, as
/// Preview and live preview hand their token by message, never in their URL.
pub fn check_preview_url(
    template: &str,
    token_refused: Option<&str>,
    field: impl Fn(&str) -> bool,
) -> Result<(), String> {
    let mut wrong = None;
    let filled = fill_url(template, |name| {
        let known = PREVIEW_PLACEHOLDERS.contains(&name)
            || (name == "token" && token_refused.is_none())
            || (name != "token" && field(name));
        if wrong.is_none() && !known {
            wrong = Some(name.to_owned());
        }
        Some("x".into())
    });
    if filled.is_none() {
        return Err("a `{` is never closed".into());
    }
    match wrong.as_deref() {
        Some("token") => return Err(token_refused.unwrap_or_default().into()),
        Some(name) => {
            return Err(format!(
                "`{{{name}}}` must be {{id}}, {{collection}}, {{locale}} or a top-level text or slug field"
            ));
        }
        None => {}
    }
    // Joined to the site URL, so it's a path on that site: never `//host`.
    if !template.starts_with('/') || template.starts_with("//") {
        return Err("must be a path starting with /, such as /blog/{slug}".into());
    }
    if !crate::richtext::safe_href(template) {
        return Err("can't hold spaces, control characters or `\\`".into());
    }
    // `..` would climb out of the site's own path; `{locale}` fills empty for now.
    if has_dot_segment(&template.replace("{locale}", "")) {
        return Err("can't have `.` or `..` segments".into());
    }
    Ok(())
}

/// Whether `url`'s path has a `.` or `..` segment; browsers read `%2e` as `.` too, in
/// either case.
fn has_dot_segment(url: &str) -> bool {
    url.split(['?', '#'])
        .next()
        .unwrap_or_default()
        .split('/')
        .map(|seg| seg.to_ascii_lowercase().replace("%2e", "."))
        .any(|seg| seg == "." || seg == "..")
}

/// Checks live preview breakpoints: 1 to 20, names unique, sizes 1 to 10000.
pub fn check_breakpoints(breakpoints: &[Breakpoint]) -> Result<(), String> {
    if !(1..=20).contains(&breakpoints.len()) {
        return Err("give 1 to 20 breakpoints".into());
    }
    for (i, b) in breakpoints.iter().enumerate() {
        if b.name.is_empty() || b.label.is_empty() {
            return Err(format!("breakpoint {i} needs a name and a label"));
        }
        if breakpoints[..i].iter().any(|o| o.name == b.name) {
            return Err(format!("`{}` names more than one breakpoint", b.name));
        }
        if !(1..=10_000).contains(&b.width) || !(1..=10_000).contains(&b.height) {
            return Err(format!(
                "`{}`: width and height are 1 to 10000 pixels",
                b.name
            ));
        }
    }
    Ok(())
}

/// The `folder` field `folders: true` adds: a link to one folder.
fn folder_field() -> Field {
    serde_json::from_value(serde_json::json!({
        "name": "folder", "type": "relationship", "relationTo": FOLDERS
    }))
    .expect("the folder field is valid")
}

/// `upload` as a flag or as options. Options equal to the defaults are written back as
/// `true`, which means the same.
mod upload_flag {
    use crate::uploads::Upload;
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
    use serde_json::Value;

    pub fn serialize<S: Serializer>(u: &Option<Upload>, s: S) -> Result<S::Ok, S::Error> {
        match u {
            None => s.serialize_bool(false),
            Some(u) if *u == Upload::default() => s.serialize_bool(true),
            Some(u) => u.serialize(s),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Upload>, D::Error> {
        match Value::deserialize(d)? {
            Value::Null | Value::Bool(false) => Ok(None),
            Value::Bool(true) => Ok(Some(Upload::default())),
            v @ Value::Object(_) => Upload::deserialize(v).map(Some).map_err(D::Error::custom),
            _ => Err(D::Error::custom(
                "upload is true, false or an object of upload options",
            )),
        }
    }
}

/// `versions` on a collection or global: `{"drafts": true, "maxVersions": 100}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Versions {
    /// `true`, `false` or `{"autosave": {"interval": 2000}}`; written back the same way.
    #[serde(default, with = "drafts_flag")]
    pub drafts: Option<Drafts>,
    /// How many versions each document keeps, oldest dropped first; 0 keeps every one.
    #[serde(default = "default_max_versions")]
    pub max_versions: u32,
}

fn default_max_versions() -> u32 {
    100
}

/// `versions` as a flag or as options. `true` is written back as `{"drafts": false,
/// "maxVersions": 100}`, which means the same.
fn versions_flag<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Versions>, D::Error> {
    match Value::deserialize(d)? {
        Value::Null | Value::Bool(false) => Ok(None),
        Value::Bool(true) => Ok(Some(Versions {
            drafts: None,
            max_versions: default_max_versions(),
        })),
        v @ Value::Object(_) => Versions::deserialize(v)
            .map(Some)
            .map_err(serde::de::Error::custom),
        _ => Err(serde::de::Error::custom(VERSIONS_SHAPE)),
    }
}

const AUTOSAVE_INTERVAL: &str =
    "versions.drafts.autosave.interval: must be from 100 to 600000 milliseconds";

const VERSIONS_SHAPE: &str =
    "versions: must be true, false or {\"drafts\": true, \"maxVersions\": 100}";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Drafts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autosave: Option<Autosave>,
}

/// How often the admin saves a draft while someone types.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Autosave {
    /// Milliseconds, 100 to 600000.
    pub interval: u32,
}

/// How long a document stays locked to the editor who opened it, unless the schema says.
pub const LOCK_SECONDS: u32 = 300;

const LOCK_DURATION: &str = "lockDocuments.duration: must be from 60 to 86400 seconds";

/// `lockDocuments` on a collection or global: on with the default duration when absent
/// or `true`, `false` for off, or `{"duration": 600}` seconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LockDocuments {
    #[default]
    Default,
    Off,
    For(u32),
}

impl LockDocuments {
    fn is_default(&self) -> bool {
        *self == Self::Default
    }
}

mod lock_flag {
    use super::LockDocuments;
    use serde::{Deserialize, Deserializer, Serializer, de::Error, ser::SerializeMap};
    use serde_json::Value;

    pub fn serialize<S: Serializer>(l: &LockDocuments, s: S) -> Result<S::Ok, S::Error> {
        match l {
            LockDocuments::Off | LockDocuments::Default => {
                s.serialize_bool(*l == LockDocuments::Default)
            }
            LockDocuments::For(n) => {
                let mut m = s.serialize_map(Some(1))?;
                m.serialize_entry("duration", n)?;
                m.end()
            }
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<LockDocuments, D::Error> {
        match Value::deserialize(d)? {
            Value::Null | Value::Bool(true) => Ok(LockDocuments::Default),
            Value::Bool(false) => Ok(LockDocuments::Off),
            // A missing or oversized duration reads as out of range, which `check` refuses
            // at `lockDocuments.duration`.
            Value::Object(o) => Ok(LockDocuments::For(
                o.get("duration")
                    .and_then(Value::as_u64)
                    .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX)),
            )),
            _ => Err(D::Error::custom(
                "lockDocuments is true, false or {\"duration\": 300}",
            )),
        }
    }
}

/// `drafts` as a flag, or as options that mean on.
mod drafts_flag {
    use super::Drafts;
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
    use serde_json::Value;

    pub fn serialize<S: Serializer>(d: &Option<Drafts>, s: S) -> Result<S::Ok, S::Error> {
        match d {
            None => s.serialize_bool(false),
            Some(Drafts { autosave: None }) => s.serialize_bool(true),
            Some(d) => d.serialize(s),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Drafts>, D::Error> {
        match Value::deserialize(d)? {
            Value::Null | Value::Bool(false) => Ok(None),
            Value::Bool(true) => Ok(Some(Drafts::default())),
            v @ Value::Object(_) => Drafts::deserialize(v).map(Some).map_err(D::Error::custom),
            _ => Err(D::Error::custom(
                "drafts is true, false or {\"autosave\": {\"interval\": 2000}}",
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CollectionKind {
    #[default]
    Collection,
    Global,
    /// A block type that `blocks` fields share by naming it: `{"blockRef": "cta"}`. It has
    /// no documents of its own.
    Block,
}

impl CollectionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Collection => "collection",
            Self::Global => "global",
            Self::Block => "block",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Field {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub default: Option<Value>,
    /// No two live documents in the collection may share this value.
    #[serde(default)]
    pub unique: bool,
    /// Index this field so filters and sorts on it stay fast.
    #[serde(default)]
    pub filterable: bool,
    #[serde(default, deserialize_with = "null_as_default")]
    pub admin: Admin,
    /// Read through a relationship instead of stored, such as `author.name`.
    #[serde(default, rename = "virtual")]
    pub virtual_path: Option<String>,
    /// Filled on read by the server, such as an upload's `url`: never stored, and dropped
    /// from what a write sends. Only built-in fields are; a schema can't ask for it.
    #[serde(skip)]
    pub computed: bool,
    /// The conditions of the layouts `data_fields` dissolved this field out of: it shows
    /// only where they hold too.
    #[serde(skip)]
    pub conditions: Vec<Condition>,
    /// Who may read and write this field; see `access`.
    #[serde(default)]
    pub access: Option<crate::access::FieldAccess>,
    #[serde(flatten)]
    pub kind: FieldKind,
}

/// A join's `where`: an object of conditions, or nothing.
fn object_or_none<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Map<String, Value>>, D::Error> {
    match Value::deserialize(d)? {
        Value::Null => Ok(None),
        Value::Object(o) => Ok(Some(o)),
        _ => Err(serde::de::Error::custom(
            "where must be an object like {\"draft\": {\"equals\": \"false\"}}",
        )),
    }
}

/// A relationship or upload field's `filterOptions`: an object of conditions, or nothing.
fn filter_or_none<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Map<String, Value>>, D::Error> {
    match Value::deserialize(d)? {
        Value::Null => Ok(None),
        Value::Object(o) => Ok(Some(o)),
        _ => Err(serde::de::Error::custom(
            "filterOptions must be an object of conditions, like {\"category\": {\"equals\": \"news\"}}",
        )),
    }
}

/// `null` reads as the default, like a missing key.
fn null_as_default<'de, D: serde::Deserializer<'de>, T: Default + Deserialize<'de>>(
    d: D,
) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// How the admin shows a field. Presentation only: the API stores these but never enforces them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Admin {
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub placeholder: Option<String>,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub position: Position,
    /// Such as `50%` or `240px`.
    #[serde(default)]
    pub width: Option<String>,
    /// Show the field only when another field matches.
    #[serde(default)]
    pub condition: Option<Condition>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Position {
    #[default]
    Main,
    Sidebar,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Condition {
    /// Dotted path from the top of the document, such as `kind` or `seo.enabled`.
    pub field: String,
    #[serde(flatten)]
    pub test: ConditionTest,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConditionTest {
    Equals(Value),
    NotEquals(Value),
    In(Vec<Value>),
    Exists(bool),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum FieldKind {
    Text {
        #[serde(default)]
        min_length: Option<usize>,
        #[serde(default)]
        max_length: Option<usize>,
        /// Store a list of values instead of one.
        #[serde(default)]
        has_many: bool,
        #[serde(default)]
        min_rows: Option<usize>,
        #[serde(default)]
        max_rows: Option<usize>,
    },
    Textarea {
        #[serde(default)]
        min_length: Option<usize>,
        #[serde(default)]
        max_length: Option<usize>,
    },
    Number {
        #[serde(default)]
        min: Option<f64>,
        #[serde(default)]
        max: Option<f64>,
        #[serde(default)]
        integer: bool,
        /// Store a list of values instead of one.
        #[serde(default)]
        has_many: bool,
        #[serde(default)]
        min_rows: Option<usize>,
        #[serde(default)]
        max_rows: Option<usize>,
    },
    #[serde(alias = "checkbox")]
    Boolean,
    Date {
        #[serde(default)]
        date_only: bool,
    },
    Email,
    Url,
    Select {
        options: Vec<SelectOption>,
        #[serde(default)]
        multiple: bool,
    },
    Radio {
        options: Vec<SelectOption>,
    },
    Code {
        /// For the admin's editor highlighting, such as `rust` or `html`.
        #[serde(default)]
        language: Option<String>,
    },
    /// A location, stored as `[longitude, latitude]`.
    Point,
    Slug {
        /// A text field to generate the slug from when none is given.
        #[serde(default)]
        from: Option<String>,
    },
    Relationship {
        relation_to: RelationTo,
        #[serde(default)]
        has_many: bool,
        #[serde(default)]
        min_rows: Option<usize>,
        #[serde(default)]
        max_rows: Option<usize>,
        /// A `where` each linked document must match, checked at write.
        #[serde(default, deserialize_with = "filter_or_none")]
        filter_options: Option<Map<String, Value>>,
        /// Populate through this field at most this deep, whatever `depth` asks for.
        #[serde(default)]
        max_depth: Option<u8>,
    },
    /// A relationship whose targets are upload collections.
    Upload {
        relation_to: RelationTo,
        #[serde(default)]
        has_many: bool,
        #[serde(default)]
        min_rows: Option<usize>,
        #[serde(default)]
        max_rows: Option<usize>,
        /// A `where` each linked document must match, checked at write.
        #[serde(default, deserialize_with = "filter_or_none")]
        filter_options: Option<Map<String, Value>>,
        /// For the admin only: whether to show a preview of the file.
        #[serde(default)]
        display_preview: Option<bool>,
        /// Populate through this field at most this deep, whatever `depth` asks for.
        #[serde(default)]
        max_depth: Option<u8>,
    },
    Json,
    /// The documents of `collection` whose `on` relationship links here. Read, not stored.
    Join {
        collection: String,
        on: String,
        /// Always applied, on top of any filter a request adds.
        #[serde(default, deserialize_with = "object_or_none")]
        r#where: Option<Map<String, Value>>,
        #[serde(default)]
        default_limit: Option<u8>,
        #[serde(default)]
        default_sort: Option<String>,
    },
    Group {
        fields: Vec<Field>,
    },
    Array {
        fields: Vec<Field>,
        #[serde(default)]
        min_rows: Option<usize>,
        #[serde(default)]
        max_rows: Option<usize>,
    },
    /// An ordered list of rows, each one of several named field sets. A row is stored as
    /// `{"id": "<uuid>", "blockType": "<slug>", ...that block's fields}`.
    Blocks {
        blocks: Vec<BlockSource>,
        #[serde(default)]
        min_rows: Option<u32>,
        #[serde(default)]
        max_rows: Option<u32>,
    },
    /// Formatted text, stored as a tree of nodes (`{"type": "doc", "content": [...]}`); see
    /// `richtext`.
    RichText {
        /// What editors may use; `None` is everything.
        #[serde(default)]
        features: Option<Vec<crate::richtext::Feature>>,
        /// Collections that links and relationship nodes may point at.
        #[serde(default)]
        relation_to: Vec<String>,
        /// Block types the text may hold as block nodes, inline or shared, like `blocks`.
        #[serde(default)]
        blocks: Vec<BlockSource>,
        /// The upload collections whose files the text may hold as upload nodes, and the
        /// fields each node carries: `{"collections": {"media": {"fields": [...]}}}`.
        #[serde(default)]
        upload: Option<RichUpload>,
    },
    /// Puts its fields side by side in the admin. No effect on data.
    Row {
        fields: Vec<Field>,
    },
    /// A titled section the editor can fold away (titled by the field's `label`). No effect
    /// on data.
    Collapsible {
        #[serde(default)]
        initially_collapsed: bool,
        fields: Vec<Field>,
    },
    /// Tabs in the admin. A tab with a `name` nests its fields like a group; one without
    /// a name has no effect on data.
    Tabs {
        tabs: Vec<Tab>,
    },
}

/// A choice in a `select` or `radio`: a bare value, or a label shown to editors plus the
/// stored value.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum SelectOption {
    Value(String),
    Labeled { label: String, value: String },
}

impl<'de> Deserialize<'de> for SelectOption {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = |v: Option<&Value>| v.and_then(Value::as_str).map(str::to_owned);
        match Value::deserialize(d)? {
            Value::String(value) => Ok(Self::Value(value)),
            // Extra keys are left for `reject_unknown_options`, which names them.
            Value::Object(o) => match (text(o.get("label")), text(o.get("value"))) {
                (Some(label), Some(value)) => Ok(Self::Labeled { label, value }),
                _ => Err(serde::de::Error::custom(OPTION_SHAPE)),
            },
            _ => Err(serde::de::Error::custom(OPTION_SHAPE)),
        }
    }
}

const OPTION_SHAPE: &str = "each option must be text, or {\"label\": \"…\", \"value\": \"…\"}";

impl SelectOption {
    pub fn value(&self) -> &str {
        match self {
            Self::Value(v) | Self::Labeled { value: v, .. } => v,
        }
    }
}

/// A schema that depends on one about to be deleted.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Referrer {
    pub slug: String,
    /// The data path of the field naming it (`items.x`); empty when it's named indirectly.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// Where the check that fails without it sits in the schema's JSON (`fields.1.where`,
    /// `access.read`), when it's named indirectly.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    /// What that check says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The check fails with it present too: the schema was broken before the delete.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub broken: bool,
}

/// Who depends on `slug`, sorted: each other schema's `references_to(slug)` by data path,
/// then each other collection or global not listed yet whose virtual, join, link or access
/// rule checks fail without `slug`, at the failing option's place. One already broken for
/// another reason is listed too, marked `broken`: the delete runs the checks a change runs,
/// and fails closed as a save does. Shared blocks are skipped there, since the schemas
/// placing them are checked expanded. Roles aren't checked: a delete doesn't change them.
/// Shared by the delete's preview and the delete itself, which runs it under the lock.
pub fn referrers(world: &[CollectionSchema], slug: &str) -> Vec<Referrer> {
    let rest: Vec<&CollectionSchema> = world.iter().filter(|s| s.slug != slug).collect();
    let mut out: Vec<Referrer> = rest
        .iter()
        .flat_map(|s| {
            s.references_to(slug).into_iter().map(|path| Referrer {
                slug: s.slug.clone(),
                path,
                place: None,
                message: None,
                broken: false,
            })
        })
        .collect();
    let roles: std::collections::BTreeSet<String> =
        world.iter().flat_map(crate::access::named_roles).collect();
    let roles: Vec<&str> = roles.iter().map(String::as_str).collect();
    let check = |s: &CollectionSchema, world: &[&CollectionSchema]| {
        let lookup = |x: &str| world.iter().find(|c| c.slug == x).map(|c| (*c).clone());
        let users = lookup("users").map(|u| u.fields).unwrap_or_default();
        s.check_virtual_targets(lookup)
            .and_then(|()| s.check_join_targets(lookup))
            .and_then(|()| s.check_link_targets(lookup))
            .and_then(|()| crate::access::check_rules(s, &users, &roles, &lookup))
    };
    let all: Vec<&CollectionSchema> = world.iter().collect();
    for s in &rest {
        if s.kind == CollectionKind::Block || out.iter().any(|r| r.slug == s.slug) {
            continue;
        }
        if let Err(e) = check(s, &rest) {
            let place = place_of(&e);
            out.push(Referrer {
                slug: s.slug.clone(),
                path: String::new(),
                place: (!place.is_empty()).then_some(place),
                message: Some(e.into_unlocated().to_string()),
                broken: check(s, &all).is_err(),
            });
        }
    }
    out.sort_unstable();
    out
}

/// Where `e` sits in its schema's JSON: its location, or the option path a collection rule's
/// message starts with (`access.read: ...`), or "" when it has neither.
fn place_of(e: &SchemaError) -> String {
    match e {
        SchemaError::Located { path, .. } | SchemaError::At { path, .. } => path.clone(),
        SchemaError::InvalidOption(m) => m
            .split_once(": ")
            .map(|(p, _)| p)
            .filter(|p| !p.contains(' '))
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    }
}

/// Refuses `changed` holding no files while upload fields in `others` point at it,
/// naming them. Its own fields are left to `check_link_targets`.
pub fn check_upload_referrers<'a>(
    changed: &CollectionSchema,
    others: impl IntoIterator<Item = &'a CollectionSchema>,
) -> Result<(), SchemaError> {
    if changed.upload.is_some() {
        return Ok(());
    }
    let mut referrers = Vec::new();
    for other in others.into_iter().filter(|o| o.slug != changed.slug) {
        for (path, f) in other.upload_links() {
            if f.kind.upload_targets().contains(&changed.slug.as_str()) {
                referrers.push(format!("{}.{path}", other.slug));
            }
        }
    }
    if referrers.is_empty() {
        return Ok(());
    }
    // Collections come in no set order; the message shouldn't change with it.
    referrers.sort_unstable();
    Err(SchemaError::Referenced(format!(
        "{} can't stop holding files while these upload fields point at it: {}; change them first",
        changed.slug,
        referrers.join(", ")
    )))
}

/// Refuses `changed` without drafts while another collection's join `where` or
/// `filterOptions` filters it on `_status`, naming them. Its own fields are left to
/// `check_join_targets` and `check_link_targets`.
pub fn check_status_referrers<'a>(
    changed: &CollectionSchema,
    others: impl IntoIterator<Item = &'a CollectionSchema>,
) -> Result<(), SchemaError> {
    if changed.drafts() {
        return Ok(());
    }
    let slug = changed.slug.as_str();
    let mut referrers = Vec::new();
    for other in others.into_iter().filter(|o| o.slug != slug) {
        for j in other.join_fields() {
            if j.collection == slug && j.r#where.as_ref().is_some_and(names_status) {
                referrers.push(format!("{}.{}", other.slug, j.path));
            }
        }
        let filtered = |k: &FieldKind| k.link().is_some_and(|l| l.filter_options.is_some());
        for (path, f) in other.fields_where(&filtered) {
            let link = f.kind.link().expect("kept for its link");
            if link.relation_to.allows(slug) && link.filter_options.is_some_and(names_status) {
                referrers.push(format!("{}.{path}", other.slug));
            }
        }
    }
    if referrers.is_empty() {
        return Ok(());
    }
    // Collections come in no set order; the message shouldn't change with it.
    referrers.sort_unstable();
    Err(SchemaError::Breaks(format!(
        "{slug} can't turn drafts off while these filters use `_status` on it: {}; change them first",
        referrers.join(", ")
    )))
}

/// Whether a stored `where` names `_status`, at its top or inside `and`/`or`, the only
/// places the parser takes it.
fn names_status(group: &Map<String, Value>) -> bool {
    group.iter().any(|(k, v)| match k.as_str() {
        "_status" => true,
        "and" | "or" => match v {
            Value::Array(items) => items.iter().filter_map(Value::as_object).any(names_status),
            Value::Object(m) => m.values().filter_map(Value::as_object).any(names_status),
            _ => false,
        },
        _ => false,
    })
}

/// A `relationship` or `upload` field's link options; see `FieldKind::link`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Link<'a> {
    pub relation_to: &'a RelationTo,
    pub has_many: bool,
    pub min_rows: Option<usize>,
    pub max_rows: Option<usize>,
    /// A `where` each linked document must match, checked at write.
    pub filter_options: Option<&'a Map<String, Value>>,
    pub max_depth: Option<u8>,
}

/// Which collections a relationship may link to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RelationTo {
    One(String),
    Many(Vec<String>),
}

impl RelationTo {
    pub fn targets(&self) -> Vec<&str> {
        match self {
            Self::One(s) => vec![s.as_str()],
            Self::Many(list) => list.iter().map(String::as_str).collect(),
        }
    }

    /// Several possible targets, so each stored link names its collection.
    pub fn is_polymorphic(&self) -> bool {
        matches!(self, Self::Many(_))
    }

    pub fn allows(&self, slug: &str) -> bool {
        self.targets().contains(&slug)
    }
}

impl std::fmt::Display for RelationTo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.targets().join(", "))
    }
}

/// One kind of row in a `blocks` field.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockDef {
    pub slug: String,
    #[serde(default)]
    pub labels: Option<Labels>,
    pub fields: Vec<Field>,
    /// Expanded from a shared block (`expand`): its fields aren't in this schema's JSON, so
    /// an error inside it is located at the reference.
    #[serde(skip)]
    pub(crate) shared: bool,
}

// `shared` says where an error is located, not what the schema is.
impl PartialEq for BlockDef {
    fn eq(&self, other: &Self) -> bool {
        (&self.slug, &self.labels, &self.fields) == (&other.slug, &other.labels, &other.fields)
    }
}

/// What editors call one row of a block, and several.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Labels {
    pub singular: String,
    pub plural: String,
}

impl BlockDef {
    /// What editors call one row of it and several: `labels`, else made from the slug, as
    /// is a blank one.
    pub fn labels_or_default(&self) -> Labels {
        or_made(self.labels.as_ref(), || labels_from(&self.slug))
    }
}

/// The labels written, with a missing or blank one (empty, or only spaces) swapped for the
/// one `made` gives.
fn or_made(written: Option<&Labels>, made: impl FnOnce() -> Labels) -> Labels {
    let blank = |w: &String| w.trim().is_empty();
    match written {
        Some(w) if !blank(&w.singular) && !blank(&w.plural) => w.clone(),
        Some(w) => {
            let m = made();
            Labels {
                singular: if blank(&w.singular) {
                    m.singular
                } else {
                    w.singular.clone()
                },
                plural: if blank(&w.plural) {
                    m.plural
                } else {
                    w.plural.clone()
                },
            }
        }
        None => made(),
    }
}

/// The field has a read rule some callers may fail; `true` lets everyone read.
pub(crate) fn read_ruled(f: &Field) -> bool {
    f.access
        .as_ref()
        .and_then(|a| a.read.as_ref())
        .is_some_and(|r| *r != crate::access::Rule::Bool(true))
}

/// Labels made from a block type's slug, which names one row: the slug as words, and that
/// made plural (`hero` reads "Hero" and "Heroes", `features` stays "Features").
fn labels_from(slug: &str) -> Labels {
    Labels {
        singular: humanise(slug),
        plural: inflect(slug, Number::Plural),
    }
}

/// Words that inflecting gets wrong, kept as they are either way.
const KEEP: &[&str] = &[
    "analytics",
    "aws",
    "basis",
    "chaos",
    "cms",
    "css",
    "data",
    "devops",
    "dns",
    "electronics",
    "feedback",
    "gps",
    "info",
    "ios",
    "is",
    "its",
    "js",
    "logistics",
    "mathematics",
    "metadata",
    "ops",
    "os",
    "physics",
    "pos",
    "rss",
    "sms",
    "species",
    "this",
    "us",
];

/// Words that inflecting gets wrong, as (singular, plural): spelling alone can't tell
/// `caches` from `beaches`, whose singular drops the "e".
const PAIRS: &[(&str, &str)] = &[
    ("axis", "axes"),
    ("bias", "biases"),
    ("cache", "caches"),
    ("domino", "dominoes"),
    ("excuse", "excuses"),
    ("headache", "headaches"),
    ("lens", "lenses"),
    ("niche", "niches"),
    ("oasis", "oases"),
    ("selfie", "selfies"),
    ("virus", "viruses"),
    ("zero", "zeroes"),
];

#[derive(Clone, Copy)]
enum Number {
    Singular,
    Plural,
}

/// A slug as words with its last word made singular or plural: `blog_posts` reads "Blog
/// post", `site_news` stays "Site news". A trailing number is left as it is, so `hero_2`
/// reads "Heroes 2". A word inflected to nothing stays as it is.
fn inflect(slug: &str, to: Number) -> String {
    let mut words = slug_words(slug);
    let last = words
        .iter_mut()
        .rev()
        .find(|w| !w.bytes().all(|b| b.is_ascii_digit()));
    if let Some(last) = last.filter(|w| !KEEP.contains(&w.as_str())) {
        let pair = PAIRS
            .iter()
            .find(|(one, many)| [*one, *many].contains(&last.as_str()));
        let made = match (to, pair) {
            (Number::Singular, Some((one, _))) => (*one).to_owned(),
            (Number::Plural, Some((_, many))) => (*many).to_owned(),
            (Number::Singular, None) => pluralizer::pluralize(last, 1, false),
            (Number::Plural, None) => pluralizer::pluralize(last, 2, false),
        };
        if !made.is_empty() {
            *last = made;
        }
    }
    capitalise(&words.join(" "))
}

/// A slug's words, lowercase: `blog__posts_` has "blog" and "posts".
fn slug_words(slug: &str) -> Vec<String> {
    slug.split('_')
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// A slug as words, as the admin shows it: `blog_posts` reads "Blog posts".
fn humanise(slug: &str) -> String {
    capitalise(&slug_words(slug).join(" "))
}

fn capitalise(words: &str) -> String {
    let mut chars = words.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// A block type offered by a `blocks` field: defined in place, or a shared block named by
/// slug (`{"blockRef": "cta"}`). The API's schema cache swaps each reference for its
/// definition (`expand`), so code past it sees only definitions.
#[derive(Debug, Clone, PartialEq)]
pub enum BlockSource {
    Inline(BlockDef),
    Ref(String),
}

impl BlockSource {
    pub fn slug(&self) -> &str {
        match self {
            Self::Inline(b) => &b.slug,
            Self::Ref(slug) => slug,
        }
    }

    /// The definition. A reference left unexpanded has none, so every reader treats its
    /// rows as a type the schema doesn't know: refused on write, cut down on read.
    pub fn def(&self) -> Option<&BlockDef> {
        match self {
            Self::Inline(b) => Some(b),
            Self::Ref(_) => None,
        }
    }

    pub fn def_mut(&mut self) -> Option<&mut BlockDef> {
        match self {
            Self::Inline(b) => Some(b),
            Self::Ref(_) => None,
        }
    }
}

impl Serialize for BlockSource {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Inline(b) => b.serialize(s),
            Self::Ref(slug) => serde_json::json!({ "blockRef": slug }).serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for BlockSource {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(d)?;
        // Extra keys beside `blockRef` are left for `reject_unknown_options`, which names them.
        match v.get("blockRef") {
            Some(Value::String(slug)) => Ok(Self::Ref(slug.clone())),
            Some(_) => Err(serde::de::Error::custom(
                "blockRef must be a shared block's slug",
            )),
            None => BlockDef::deserialize(v)
                .map(Self::Inline)
                .map_err(serde::de::Error::custom),
        }
    }
}

/// A rich text field's upload nodes, by the collection they hold a file from. Each named
/// collection must be one of the field's `relationTo` and hold files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RichUpload {
    pub collections: BTreeMap<String, UploadNodeFields>,
}

/// The fields an upload node of one collection carries beside its file, such as a caption.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UploadNodeFields {
    #[serde(default)]
    pub fields: Vec<Field>,
}

/// Where the fields of an upload node of `collection` sit in a schema position
/// (`RelationRef::field`): `@` can't start a field name or a block slug, so this never
/// names a block type's fields.
pub(crate) fn upload_node_key(collection: &str) -> String {
    format!("@{collection}")
}

/// Keys every block row carries besides its block's fields.
pub const BLOCK_ROW_KEYS: &[&str] = &["id", "blockType"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tab {
    #[serde(default)]
    pub name: Option<String>,
    pub label: String,
    pub fields: Vec<Field>,
}

/// The fields as stored data sees them: rows, collapsibles and unnamed tabs dissolve into
/// their parent, and named tabs become groups. Applies at every level. Borrows when there's
/// no layout to dissolve, so calling it on fields that are already data costs nothing.
pub fn data_fields(fields: &[Field]) -> Cow<'_, [Field]> {
    fn has_layout(fields: &[Field]) -> bool {
        fields.iter().any(|f| match &f.kind {
            FieldKind::Group { fields } | FieldKind::Array { fields, .. } => has_layout(fields),
            FieldKind::Blocks { .. } | FieldKind::RichText { .. } => f
                .kind
                .node_types()
                .iter()
                .any(|(_, _, fields)| has_layout(fields)),
            kind => kind.is_layout(),
        })
    }
    if has_layout(fields) {
        Cow::Owned(flatten(fields))
    } else {
        Cow::Borrowed(fields)
    }
}

fn flatten(fields: &[Field]) -> Vec<Field> {
    let mut out = Vec::new();
    for f in fields {
        match &f.kind {
            FieldKind::Row { fields } | FieldKind::Collapsible { fields, .. } => {
                out.extend(flatten(fields).into_iter().map(|inner| dissolved(f, inner)))
            }
            FieldKind::Tabs { tabs } => {
                for tab in tabs {
                    match &tab.name {
                        Some(name) => {
                            out.push(dissolved(f, tab_group(name, tab, flatten(&tab.fields))))
                        }
                        None => {
                            out.extend(flatten(&tab.fields).into_iter().map(|i| dissolved(f, i)))
                        }
                    }
                }
            }
            FieldKind::Group { fields } => out.push(Field {
                kind: FieldKind::Group {
                    fields: flatten(fields),
                },
                ..f.clone()
            }),
            FieldKind::Array {
                fields,
                min_rows,
                max_rows,
            } => out.push(Field {
                kind: FieldKind::Array {
                    fields: flatten(fields),
                    min_rows: *min_rows,
                    max_rows: *max_rows,
                },
                ..f.clone()
            }),
            FieldKind::Blocks { .. } | FieldKind::RichText { .. } => {
                let mut f = f.clone();
                for (_, fields) in f.kind.node_types_mut() {
                    *fields = flatten(fields);
                }
                out.push(f)
            }
            _ => out.push(f.clone()),
        }
    }
    out
}

/// `inner`, dissolved out of `layout`: it shows only where `layout` does.
fn dissolved(layout: &Field, mut inner: Field) -> Field {
    inner.conditions.extend(layout.admin.condition.clone());
    inner
}

/// A named tab as the group of `fields` it holds data as.
fn tab_group(name: &str, tab: &Tab, fields: Vec<Field>) -> Field {
    Field {
        name: name.to_owned(),
        label: Some(tab.label.clone()),
        required: false,
        default: None,
        unique: false,
        filterable: false,
        admin: Admin::default(),
        virtual_path: None,
        computed: false,
        conditions: Vec::new(),
        access: None,
        kind: FieldKind::Group { fields },
    }
}

/// The data fields `data_fields` gives for `fields`, one level deep, each with its place in
/// the schema's JSON (`loc` is the list's own): `fields.2.fields.1` inside the row at
/// `fields.2`. A named tab is a group at its tab (`fields.4.tabs.1`) whose fields are still
/// laid out, so each level is located as it's reached.
fn located_data<'a>(fields: &'a [Field], loc: &str) -> Vec<(Cow<'a, Field>, String)> {
    let mut out = Vec::new();
    for (i, f) in fields.iter().enumerate() {
        let here = format!("{loc}.{i}");
        match &f.kind {
            FieldKind::Row { fields } | FieldKind::Collapsible { fields, .. } => {
                out.extend(located_data(fields, &format!("{here}.fields")))
            }
            FieldKind::Tabs { tabs } => {
                for (t, tab) in tabs.iter().enumerate() {
                    let at = format!("{here}.tabs.{t}");
                    match &tab.name {
                        Some(name) => {
                            out.push((Cow::Owned(tab_group(name, tab, tab.fields.clone())), at))
                        }
                        None => out.extend(located_data(&tab.fields, &format!("{at}.fields"))),
                    }
                }
            }
            _ => out.push((Cow::Borrowed(f), here)),
        }
    }
    out
}

/// Every data field at any depth with its place in the schema's JSON and its data path as
/// `upload_links` gives it (through groups, lists, block types and upload nodes, as
/// `body.@media.alt`). Inside a shared block every field's place is the reference
/// (`fields.1.blocks.1`), marked `true`, since its fields aren't in the JSON.
/// A field, its place in the schema's JSON, its data path, and whether it's inside a
/// shared block (so its place is the reference).
type Located<'a> = (&'a Field, String, String, bool);

fn located_paths<'a>(fields: &'a [Field], loc: &str, prefix: &str, out: &mut Vec<Located<'a>>) {
    for (i, f) in fields.iter().enumerate() {
        let here = format!("{loc}.{i}");
        match &f.kind {
            FieldKind::Row { fields } | FieldKind::Collapsible { fields, .. } => {
                located_paths(fields, &format!("{here}.fields"), prefix, out)
            }
            FieldKind::Tabs { tabs } => {
                for (t, tab) in tabs.iter().enumerate() {
                    let prefix = match &tab.name {
                        Some(name) => join(prefix, name),
                        None => prefix.to_owned(),
                    };
                    located_paths(
                        &tab.fields,
                        &format!("{here}.tabs.{t}.fields"),
                        &prefix,
                        out,
                    );
                }
            }
            kind => {
                let path = join(prefix, &f.name);
                out.push((f, here.clone(), path.clone(), false));
                match kind {
                    FieldKind::Group { fields } | FieldKind::Array { fields, .. } => {
                        located_paths(fields, &format!("{here}.fields"), &path, out)
                    }
                    FieldKind::Blocks { blocks, .. } | FieldKind::RichText { blocks, .. } => {
                        for (b, block) in blocks.iter().enumerate() {
                            let Some(block) = block.def() else { continue };
                            let start = out.len();
                            located_paths(
                                &block.fields,
                                &format!("{here}.blocks.{b}.fields"),
                                &join(&path, &block.slug),
                                out,
                            );
                            if block.shared {
                                for (_, loc, _, shared) in &mut out[start..] {
                                    (*loc, *shared) = (format!("{here}.blocks.{b}"), true);
                                }
                            }
                        }
                    }
                    _ => {}
                }
                if let FieldKind::RichText {
                    upload: Some(u), ..
                } = kind
                {
                    for (c, node) in &u.collections {
                        located_paths(
                            &node.fields,
                            &format!("{here}.upload.collections.{c}.fields"),
                            &join(&path, &upload_node_key(c)),
                            out,
                        );
                    }
                }
            }
        }
    }
}

/// Built-in fields (see `CollectionSchema::data_only`) as a schema's JSON has fields, each
/// marked `builtin`, and `computed` when the server fills it on read, which `serde` skips.
pub fn built_in_fields_json(fields: &[Field]) -> Value {
    fn mark(fields: &[Field], json: &mut Value) {
        let Value::Array(json) = json else { return };
        for (f, v) in fields.iter().zip(json) {
            v["builtin"] = Value::Bool(true);
            if f.computed {
                v["computed"] = Value::Bool(true);
            }
            if let FieldKind::Group { fields } | FieldKind::Array { fields, .. } = &f.kind
                && let Some(inner) = v.get_mut("fields")
            {
                mark(fields, inner);
            }
        }
    }
    let mut json = serde_json::to_value(fields).expect("fields always serialize");
    compact_fields(&mut json);
    mark(fields, &mut json);
    json
}

/// Drops keys that hold their default from a serialized field list: `null`, `false`, an
/// empty `name`, admin options left as they were. `default` values and options are data,
/// so they're kept whole.
fn compact_fields(fields: &mut Value) {
    let Value::Array(fields) = fields else { return };
    for field in fields {
        let Value::Object(f) = field else { continue };
        f.retain(|key, v| match key.as_str() {
            "default" | "options" => !v.is_null(),
            // Off overrides the collection's own setting, so it isn't a default.
            "displayPreview" => !v.is_null(),
            // A rich text field's: nothing to link to, no block types.
            "relationTo" | "blocks" => v.as_array().is_none_or(|a| !a.is_empty()),
            "name" => v.as_str().is_some_and(|n| !n.is_empty()),
            _ => !v.is_null() && *v != Value::Bool(false),
        });
        if let Some(Value::Object(admin)) = f.get_mut("admin") {
            admin.retain(|key, v| {
                !v.is_null() && *v != Value::Bool(false) && !(key == "position" && v == "main")
            });
            if admin.is_empty() {
                f.remove("admin");
            }
        }
        if let Some(inner) = f.get_mut("fields") {
            compact_fields(inner);
        }
        if let Some(Value::Object(nodes)) =
            f.get_mut("upload").and_then(|u| u.get_mut("collections"))
        {
            for inner in nodes.values_mut().filter_map(|n| n.get_mut("fields")) {
                compact_fields(inner);
            }
        }
        for key in ["tabs", "blocks"] {
            if let Some(Value::Array(parts)) = f.get_mut(key) {
                for part in parts {
                    if let Value::Object(t) = part {
                        t.retain(|_, v| !v.is_null());
                        if let Some(inner) = t.get_mut("fields") {
                            compact_fields(inner);
                        }
                    }
                }
            }
        }
    }
}

/// Admin options any field can carry, data or layout. `root` is the data shape; `inside`
/// holds the data paths the field itself covers, which its condition can't depend on;
/// `within` the block types it sits in (see `field_steps`).
fn check_admin(
    admin: &Admin,
    root: &[Field],
    inside: &[String],
    layout: bool,
    within: Within,
) -> Result<(), String> {
    if let Some(condition) = &admin.condition {
        let target = &condition.field;
        let Some(steps) = field_steps(root, target, "", within) else {
            return Err(format!(
                "admin.condition refers to `{target}`, which isn't a field"
            ));
        };
        let f = *steps.last().expect("a path has at least one step");
        // A field inside a list exists once per row, so only fields in that same row can
        // depend on it.
        let mut reach = String::new();
        for (step, segment) in steps.iter().zip(target.split('.')) {
            reach = join(&reach, segment);
            if matches!(
                step.kind,
                FieldKind::Array { .. } | FieldKind::Blocks { .. } | FieldKind::RichText { .. }
            ) && reach != *target
                && !inside.iter().any(|p| p.starts_with(&format!("{reach}.")))
            {
                return Err(format!(
                    "admin.condition can't reach into the list `{reach}` from outside it"
                ));
            }
        }
        if inside
            .iter()
            .any(|p| target == p || target.starts_with(&format!("{p}.")))
        {
            return Err(if layout {
                "admin.condition can't depend on a field inside it".into()
            } else {
                "admin.condition can't depend on the field itself".into()
            });
        }
        match (&f.kind, &condition.test) {
            (FieldKind::Group { .. }, _) => {
                return Err(format!(
                    "admin.condition must point at a field with a value, not the group `{target}`"
                ));
            }
            (
                FieldKind::Array { .. } | FieldKind::Blocks { .. } | FieldKind::RichText { .. },
                ConditionTest::Exists(_),
            ) => {}
            (
                FieldKind::Array { .. } | FieldKind::Blocks { .. } | FieldKind::RichText { .. },
                _,
            ) => {
                return Err(format!(
                    "admin.condition on the {} `{target}` can only test exists",
                    f.kind.name()
                ));
            }
            _ => {}
        }
    }
    if let Some(width) = &admin.width
        && !is_size(width)
    {
        return Err("admin.width must be a size like 50% or 240px".into());
    }
    Ok(())
}

/// A positive width in pixels, or a percentage up to 100.
fn is_size(width: &str) -> bool {
    let (number, max) = if let Some(n) = width.strip_suffix('%') {
        (n, 100.0)
    } else if let Some(n) = width.strip_suffix("px") {
        (n, f64::MAX)
    } else {
        return false;
    };
    // Digits with an optional fraction, like CSS writes them: no signs, exponents or bare dots.
    let (whole, fraction) = number.split_once('.').unwrap_or((number, "0"));
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    digits(whole) && digits(fraction) && number.parse::<f64>().is_ok_and(|v| v > 0.0 && v <= max)
}

/// A virtual field's own rules. Whether its targets have the field is `check_virtual_targets`.
fn check_virtual(f: &Field, path: &str, root: &[Field], in_list: bool) -> Result<(), String> {
    if in_list {
        return Err("virtual fields can't be inside a list yet".into());
    }
    if matches!(f.kind, FieldKind::Slug { .. }) {
        return Err("slug fields can't be virtual; a slug is stored so it can stay unique".into());
    }
    if matches!(
        f.kind,
        FieldKind::Group { .. }
            | FieldKind::Array { .. }
            | FieldKind::Blocks { .. }
            | FieldKind::RichText { .. }
            | FieldKind::Relationship { .. }
            | FieldKind::Upload { .. }
            | FieldKind::Join { .. }
    ) || f.kind.is_layout()
    {
        return Err(format!(
            "{} fields can't be virtual; a virtual field holds one value",
            f.kind.name()
        ));
    }
    if f.required || f.unique || f.filterable || f.default.is_some() {
        return Err(
            "virtual fields can't be required, unique, filterable or have a default".into(),
        );
    }
    if split_virtual(root, path).is_none() {
        return Err("virtual must name a relationship field, then a field in the linked document, like author.name".into());
    }
    Ok(())
}

/// Splits `meta.editor.name` into the relationship field (`meta.editor`, through groups) and
/// the path inside the linked document (`name`).
fn split_virtual<'a>(root: &'a [Field], path: &str) -> Option<(&'a Field, String, String)> {
    let segments: Vec<&str> = path.split('.').collect();
    let mut current = root;
    for (i, segment) in segments.iter().enumerate() {
        let f = current.iter().find(|f| f.name == *segment)?;
        match &f.kind {
            FieldKind::Group { fields } => current = fields,
            kind if kind.link().is_some() && i + 1 < segments.len() => {
                return Some((f, segments[..=i].join("."), segments[i + 1..].join(".")));
            }
            _ => return None,
        }
    }
    None
}

enum ReadError {
    Missing,
    InList,
}

/// The field a virtual reads, through groups only: a value inside a list has no one place.
fn read_field<'a>(fields: &'a [Field], path: &str) -> Result<&'a Field, ReadError> {
    let mut current = fields;
    let mut segments = path.split('.').peekable();
    while let Some(segment) = segments.next() {
        let f = current
            .iter()
            .find(|f| f.name == segment)
            .ok_or(ReadError::Missing)?;
        if segments.peek().is_none() {
            return Ok(f);
        }
        current = match &f.kind {
            FieldKind::Group { fields } => fields,
            FieldKind::Array { .. } | FieldKind::Blocks { .. } | FieldKind::RichText { .. } => {
                return Err(ReadError::InList);
            }
            _ => return Err(ReadError::Missing),
        };
    }
    Err(ReadError::Missing)
}

/// Joins page by their own sort, so a filter whose results only make sense nearest-first
/// doesn't fit them yet.
pub const NEAR_IN_JOIN: &str =
    "joins can't be ordered by distance yet, so `near` isn't allowed in their where";

/// A join field: the documents of `collection` whose `on` relationship links here.
#[derive(Debug, Clone, PartialEq)]
pub struct JoinField {
    /// Where the value goes, such as `posts` or `meta.posts`.
    pub path: String,
    pub name: String,
    pub collection: String,
    pub on: String,
    pub r#where: Option<Map<String, Value>>,
    pub limit: u8,
    pub sort: Option<String>,
}

/// A field whose value is read through a relationship.
#[derive(Debug, Clone, PartialEq)]
pub struct VirtualField {
    /// Where the value goes, such as `authorName` or `meta.editorNames`.
    pub path: String,
    /// The relationship field it reads through, such as `author`.
    pub link: String,
    /// The field in the linked document, such as `name` or `profile.city`.
    pub read: String,
    /// The link holds a list, so the value is a list too.
    pub many: bool,
}

/// Rules for layout fields themselves, on the raw tree. Data rules run on `data_fields`.
/// `loc` is where these fields sit in the JSON (`fields.0.fields`), which names a layout
/// field in errors since it has no name; `prefix` is their data path.
fn check_layout(
    fields: &[Field],
    root: &[Field],
    loc: &str,
    prefix: &str,
    within: Within,
) -> Result<(), SchemaError> {
    for (i, f) in fields.iter().enumerate() {
        let here = format!("{loc}.{i}");
        if f.kind.is_layout() {
            let invalid = |message: String| {
                SchemaError::InvalidField {
                    field: here.clone(),
                    message,
                }
                .at(here.as_str())
            };
            let inside: Vec<String> = data_fields(std::slice::from_ref(f))
                .iter()
                .map(|d| join(prefix, &d.name))
                .collect();
            check_admin(&f.admin, root, &inside, true, within).map_err(invalid)?;
            let kind = f.kind.name();
            if !f.name.is_empty() {
                return Err(invalid(format!("{kind} fields don't take a name")));
            }
            if f.required || f.default.is_some() || f.unique || f.filterable {
                return Err(invalid(format!(
                    "{kind} fields can't be required, unique, filterable or have a default"
                )));
            }
            match &f.kind {
                FieldKind::Collapsible { .. }
                    if f.label.as_deref().is_none_or(|l| l.trim().is_empty()) =>
                {
                    return Err(invalid("collapsible fields need a label".into()));
                }
                FieldKind::Row { .. } | FieldKind::Tabs { .. } if f.label.is_some() => {
                    return Err(invalid(format!("{kind} fields don't take a label")));
                }
                FieldKind::Tabs { tabs } if tabs.is_empty() => {
                    return Err(invalid("tabs needs at least one tab".into()));
                }
                FieldKind::Tabs { tabs } if tabs.iter().any(|t| t.label.trim().is_empty()) => {
                    return Err(invalid("every tab needs a label".into()));
                }
                _ => {}
            }
        }
        match &f.kind {
            FieldKind::Row { fields } | FieldKind::Collapsible { fields, .. } => {
                check_layout(fields, root, &format!("{here}.fields"), prefix, within)?
            }
            FieldKind::Group { fields } | FieldKind::Array { fields, .. } => check_layout(
                fields,
                root,
                &format!("{here}.fields"),
                &join(prefix, &f.name),
                within,
            )?,
            FieldKind::Blocks { blocks, .. } | FieldKind::RichText { blocks, .. } => {
                let path = join(prefix, &f.name);
                for (b, block) in blocks.iter().enumerate() {
                    let Some(block) = block.def() else { continue };
                    check_layout(
                        &block.fields,
                        root,
                        &format!("{here}.blocks.{b}.fields"),
                        &path,
                        &enter(within, &path, &block.slug),
                    )
                    .map_err(|e| shared_at(e, block, &format!("{here}.blocks.{b}")))?;
                }
                if let FieldKind::RichText {
                    upload: Some(u), ..
                } = &f.kind
                {
                    for (c, node) in &u.collections {
                        check_layout(
                            &node.fields,
                            root,
                            &format!("{here}.upload.collections.{c}.fields"),
                            &path,
                            &enter(within, &path, &upload_node_key(c)),
                        )?;
                    }
                }
            }
            FieldKind::Tabs { tabs } => {
                for (t, tab) in tabs.iter().enumerate() {
                    let prefix = match &tab.name {
                        Some(name) => join(prefix, name),
                        None => prefix.to_owned(),
                    };
                    check_layout(
                        &tab.fields,
                        root,
                        &format!("{here}.tabs.{t}.fields"),
                        &prefix,
                        within,
                    )?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}.{name}")
    }
}

/// `template` with each `{name}` replaced by `value(name)`; `None` if any gives none, or a
/// `{` is never closed.
fn fill_url(template: &str, mut value: impl FnMut(&str) -> Option<String>) -> Option<String> {
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let close = open + rest[open..].find('}')?;
        out.push_str(&value(&rest[open + 1..close])?);
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// Every byte but letters, digits and `-._~` as `%XX`, so a value stays one path segment.
fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Turns a failure to read a schema into a message naming the field at fault, such as
/// "field `seo.kind`: each option must be text…". Falls back to serde's own message.
pub fn explain_parse_error(raw: &Value, e: &serde_json::Error) -> String {
    fn locate(fields: Option<&Value>, loc: &str, names: &str) -> Option<String> {
        let Some(Value::Array(items)) = fields else {
            return None;
        };
        for (i, item) in items.iter().enumerate() {
            let here = format!("{loc}.{i}");
            let name = item.get("name").and_then(Value::as_str).unwrap_or_default();
            let label = if name.is_empty() {
                here.clone()
            } else {
                join(names, name)
            };
            // Children first, so the deepest field at fault is named.
            let inner_names = if name.is_empty() { names } else { &label };
            if let Some(found) = locate(item.get("fields"), &format!("{here}.fields"), inner_names)
            {
                return Some(found);
            }
            if let Some(Value::Array(blocks)) = item.get("blocks") {
                for (b, block) in blocks.iter().enumerate() {
                    if let Some(found) = locate(
                        block.get("fields"),
                        &format!("{here}.blocks.{b}.fields"),
                        inner_names,
                    ) {
                        return Some(found);
                    }
                }
            }
            if let Some(Value::Array(tabs)) = item.get("tabs") {
                for (t, tab) in tabs.iter().enumerate() {
                    let tab_names = match tab.get("name").and_then(Value::as_str) {
                        Some(n) => join(names, n),
                        None => names.to_owned(),
                    };
                    if let Some(found) = locate(
                        tab.get("fields"),
                        &format!("{here}.tabs.{t}.fields"),
                        &tab_names,
                    ) {
                        return Some(found);
                    }
                }
            }
            if let Err(e) = Field::deserialize(item) {
                return Some(format!("field `{label}`: {e}"));
            }
        }
        None
    }
    /// The collection's own `access`, by the rule at fault.
    fn locate_access(raw: &Value) -> Option<String> {
        let access = raw.get("access")?;
        for (action, rule) in access.as_object().into_iter().flatten() {
            if let Err(e) = crate::access::parse_rule(rule) {
                return Some(format!("access.{action}: {e}"));
            }
        }
        crate::access::CollectionAccess::deserialize(access)
            .err()
            .map(|e| format!("access: {e}"))
    }
    locate(raw.get("fields"), "fields", "")
        .or_else(|| locate_access(raw))
        .unwrap_or_else(|| e.to_string())
}

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum SchemaError {
    #[error(
        "collection slug `{0}` must start with a lowercase letter and use only lowercase letters, digits and underscores (64 at most)"
    )]
    InvalidSlug(String),
    #[error("collection slug `{0}` is reserved")]
    ReservedSlug(String),
    #[error(
        "field name `{0}` must start with a letter and use only letters, digits and underscores (64 at most)"
    )]
    InvalidFieldName(String),
    #[error("field name `{0}` is reserved")]
    ReservedFieldName(String),
    #[error("field `{0}` is defined more than once")]
    DuplicateField(String),
    #[error("field `{field}`: {message}")]
    InvalidField { field: String, message: String },
    #[error("{0}")]
    InvalidChange(String),
    #[error("field `{field}`: unknown option `{option}`")]
    UnknownOption { field: String, option: String },
    #[error("{0}")]
    InvalidOption(String),
    /// The change would leave other collections pointing at it wrongly, such as upload
    /// fields at a collection that no longer holds files. A conflict, not a bad request.
    #[error("{0}")]
    Referenced(String),
    /// Folders turned on while a collection of the owner's has the slug `folders`. A
    /// conflict, but not with other schemas' references.
    #[error("{0}")]
    FoldersTaken(String),
    /// The change would break another schema that reads from it, such as a join on a field
    /// it removes or a filter on its `_status`; says which and how.
    #[error("{0}")]
    Breaks(String),
    /// A problem at a path in the schema, such as `fields.0.relationTo`.
    #[error("{path}: {message}")]
    At { path: String, message: String },
    /// Several problems, each `At` its path, refused together.
    #[error("{}", .0.iter().map(ToString::to_string).collect::<Vec<_>>().join("; "))]
    Several(Vec<SchemaError>),
    /// `source`, about the part of the schema at `path` (`fields.1.fields.0.maxLength`), so
    /// an editor can show it there. It reads as `source` does.
    // Raw, so thiserror doesn't take it as the cause: a chain would say it twice.
    #[error("{}", .r#source)]
    Located {
        path: String,
        r#source: Box<SchemaError>,
    },
}

impl SchemaError {
    /// The error without its place in the schema.
    pub fn into_unlocated(self) -> SchemaError {
        match self {
            Self::Located { source, .. } => source.into_unlocated(),
            e => e,
        }
    }

    /// Its place, located or `At` one.
    fn path_or_at(&self) -> Option<&str> {
        match self {
            Self::At { path, .. } => Some(path),
            e => e.path(),
        }
    }

    /// Where in the schema's JSON it is (`fields.1.fields.0`), if known.
    pub fn path(&self) -> Option<&str> {
        match self {
            Self::Located { path, .. } => Some(path),
            _ => None,
        }
    }

    /// This error at `path`, unless it's already located or `path` is empty (a built-in
    /// field, which has no place in the schema).
    pub fn at(self, path: impl Into<String>) -> SchemaError {
        let path = path.into();
        match self {
            Self::Located { .. } => self,
            _ if path.is_empty() => self,
            e => Self::Located {
                path,
                source: Box::new(e),
            },
        }
    }
}

/// `e`, found inside `block`, at `reference` (`fields.1.blocks.1`) if `block` is a shared
/// one: its fields aren't in the schema's JSON.
pub(crate) fn shared_at(e: SchemaError, block: &BlockDef, reference: &str) -> SchemaError {
    match block.shared {
        true => e.into_unlocated().at(reference),
        false => e,
    }
}

impl FieldKind {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Text { .. } => "text",
            Self::Textarea { .. } => "textarea",
            Self::Number { .. } => "number",
            Self::Boolean => "boolean",
            Self::Date { .. } => "date",
            Self::Email => "email",
            Self::Url => "url",
            Self::Select { .. } => "select",
            Self::Radio { .. } => "radio",
            Self::Code { .. } => "code",
            Self::Point => "point",
            Self::Slug { .. } => "slug",
            Self::Relationship { .. } => "relationship",
            Self::Upload { .. } => "upload",
            Self::Json => "json",
            Self::Join { .. } => "join",
            Self::Group { .. } => "group",
            Self::Array { .. } => "array",
            Self::Blocks { .. } => "blocks",
            Self::RichText { .. } => "richText",
            Self::Row { .. } => "row",
            Self::Collapsible { .. } => "collapsible",
            Self::Tabs { .. } => "tabs",
        }
    }

    /// Where a `relationship` or `upload` field links, read the same way for both.
    pub fn link(&self) -> Option<Link<'_>> {
        match self {
            Self::Relationship {
                relation_to,
                has_many,
                min_rows,
                max_rows,
                filter_options,
                max_depth,
            }
            | Self::Upload {
                relation_to,
                has_many,
                min_rows,
                max_rows,
                filter_options,
                max_depth,
                ..
            } => Some(Link {
                relation_to,
                has_many: *has_many,
                min_rows: *min_rows,
                max_rows: *max_rows,
                filter_options: filter_options.as_ref(),
                max_depth: *max_depth,
            }),
            _ => None,
        }
    }

    /// The block type a `blocks` field's row, or a rich text block node, names in its
    /// `blockType`.
    pub fn block(&self, slug: &str) -> Option<&BlockDef> {
        self.block_sources()
            .iter()
            .filter_map(BlockSource::def)
            .find(|b| b.slug == slug)
    }

    /// What a rich text upload node from `collection` carries; `None` when this isn't a
    /// rich text field that may hold that collection's files.
    pub fn upload_node(&self, collection: &str) -> Option<&UploadNodeFields> {
        match self {
            Self::RichText {
                upload: Some(u), ..
            } => u.collections.get(collection),
            _ => None,
        }
    }

    /// The kinds of row or node that hold fields of their own, each with whether it's an
    /// upload node and its key: a `blocks` or rich text field's block types by slug, then a
    /// rich text field's upload nodes by `upload_node_key` (`@media`). A shared block not
    /// expanded has none.
    pub fn node_types(&self) -> Vec<(bool, Cow<'_, str>, &[Field])> {
        let blocks = self
            .block_sources()
            .iter()
            .filter_map(BlockSource::def)
            .map(|b| (false, Cow::Borrowed(b.slug.as_str()), b.fields.as_slice()));
        let uploads = match self {
            Self::RichText {
                upload: Some(u), ..
            } => Some(u.collections.iter()),
            _ => None,
        };
        let uploads = uploads
            .into_iter()
            .flatten()
            .map(|(c, n)| (true, Cow::Owned(upload_node_key(c)), n.fields.as_slice()));
        blocks.chain(uploads).collect()
    }

    /// `node_types`, to change.
    pub fn node_types_mut(&mut self) -> Vec<(String, &mut Vec<Field>)> {
        match self {
            Self::Blocks { blocks, .. } => blocks
                .iter_mut()
                .filter_map(BlockSource::def_mut)
                .map(|b| (b.slug.clone(), &mut b.fields))
                .collect(),
            Self::RichText { blocks, upload, .. } => {
                let blocks = blocks
                    .iter_mut()
                    .filter_map(BlockSource::def_mut)
                    .map(|b| (b.slug.clone(), &mut b.fields));
                let uploads = upload.iter_mut().flat_map(|u| {
                    u.collections
                        .iter_mut()
                        .map(|(c, n)| (upload_node_key(c), &mut n.fields))
                });
                blocks.chain(uploads).collect()
            }
            _ => Vec::new(),
        }
    }

    /// The fields of the node type `key` names, as `node_types` keys them, among the upload
    /// nodes if `upload` and the block types if not. The node's kind decides, never its key.
    pub fn node_type(&self, upload: bool, key: &str) -> Option<&[Field]> {
        match upload {
            true => key
                .strip_prefix('@')
                .and_then(|c| self.upload_node(c))
                .map(|n| n.fields.as_slice()),
            false => self.block(key).map(|b| b.fields.as_slice()),
        }
    }

    /// The node type a schema path's segment `key` names (`layout.hero`, `body.@media`), with
    /// whether it's an upload node. The schema's own keys decide, since no block slug can be
    /// an upload node's key.
    pub fn node_type_at(&self, key: &str) -> Option<(bool, &[Field])> {
        [false, true]
            .into_iter()
            .find_map(|upload| self.node_type(upload, key).map(|f| (upload, f)))
    }

    /// The collections this field links to as upload links: an upload field's targets, or
    /// the collections a rich text field's upload nodes hold files from.
    pub fn upload_targets(&self) -> Vec<&str> {
        match self {
            Self::Upload { relation_to, .. } => relation_to.targets(),
            Self::RichText {
                upload: Some(u), ..
            } => u.collections.keys().map(String::as_str).collect(),
            _ => Vec::new(),
        }
    }

    /// The block types a `blocks` or `richText` field offers; none for other kinds.
    pub fn block_sources(&self) -> &[BlockSource] {
        match self {
            Self::Blocks { blocks, .. } | Self::RichText { blocks, .. } => blocks,
            _ => &[],
        }
    }

    pub fn is_layout(&self) -> bool {
        matches!(
            self,
            Self::Row { .. } | Self::Collapsible { .. } | Self::Tabs { .. }
        )
    }

    /// A single comparable value, so it can carry a B-tree index.
    pub fn is_indexable(&self) -> bool {
        match self {
            Self::Select { multiple, .. } => !multiple,
            Self::Relationship { .. } | Self::Upload { .. } => {
                let l = self.link().expect("a link field");
                !l.has_many && !l.relation_to.is_polymorphic()
            }
            Self::Text { has_many, .. } | Self::Number { has_many, .. } => !has_many,
            Self::Json
            | Self::Join { .. }
            | Self::Group { .. }
            | Self::Array { .. }
            | Self::Blocks { .. }
            | Self::RichText { .. }
            | Self::Row { .. }
            | Self::Collapsible { .. }
            | Self::Tabs { .. }
            | Self::Point => false,
            _ => true,
        }
    }
}

/// The default that names whoever creates the document, filled in by the server.
pub const CALLER_DEFAULT: &str = "$user.id";

impl Field {
    pub fn is_unique(&self) -> bool {
        self.unique || matches!(self.kind, FieldKind::Slug { .. })
    }

    /// Whether the server fills this field with whoever creates the document: a
    /// relationship to one user whose default is `$user.id`. Only that shape, so a schema
    /// stored before the option, with the string as some other field's literal default,
    /// keeps storing the string.
    pub fn defaults_to_caller(&self) -> bool {
        self.default.as_ref().and_then(Value::as_str) == Some(CALLER_DEFAULT)
            && matches!(
                &self.kind,
                FieldKind::Relationship { relation_to: RelationTo::One(to), has_many: false, .. }
                    if to == "users"
            )
    }
}

/// Why a `$user.id` field can't take `filterOptions`.
const CALLER_FILTER: &str = "default: `$user.id` can't take filterOptions: the server fills in whoever creates the document, so a filter is never checked against what's sent and could refuse the creator";

/// Whether `field`, a field's JSON as given or as serialized, sets `filterOptions`.
fn has_filter(field: &Value) -> bool {
    field.get("filterOptions").is_some_and(|v| !v.is_null())
}

/// Why `f`, whose default is the string `$user.id`, can't take it; `top_level` says where
/// it sits.
fn check_caller_default(f: &Field, top_level: bool) -> Result<(), String> {
    if has_filter(&serde_json::to_value(f).expect("fields always serialize")) {
        return Err(CALLER_FILTER.into());
    }
    if let FieldKind::Relationship {
        relation_to: RelationTo::Many(to),
        has_many: false,
        ..
    } = &f.kind
        && to.len() == 1
        && to[0] == "users"
    {
        return Err(format!(
            "default: `{CALLER_DEFAULT}` needs \"relationTo\": \"users\", the string, not a list: a list stores which collection each link is in"
        ));
    }
    if !f.defaults_to_caller() || !top_level {
        return Err(format!(
            "default: `{CALLER_DEFAULT}` names whoever creates the document, so it fits only a top-level relationship to users holding one user"
        ));
    }
    // Without both, the client could name someone else, on create or later.
    let Some((Some(create), Some(update))) = f
        .access
        .as_ref()
        .map(|a| (a.create.as_ref(), a.update.as_ref()))
    else {
        return Err(format!(
            "default: `{CALLER_DEFAULT}` needs access.create and access.update on the field, saying who else may set it (false: only Admins)"
        ));
    };
    for (action, rule) in [("create", create), ("update", update)] {
        if rule.admits_anyone() {
            return Err(format!(
                "default: `{CALLER_DEFAULT}` can't stand with access.{action} letting in anyone signed in or out, who could then name someone else; name roles, or false for only Admins"
            ));
        }
    }
    Ok(())
}

impl CollectionSchema {
    /// What editors call one document and several: `labels`, else made from the slug. A
    /// collection's slug names many, so it's the plural as words, and the singular is that
    /// made singular (`notes` reads "Note", `news` stays "News"). A global names one thing,
    /// so its slug as words is both. A shared block is named as a block type in a field is.
    /// A blank label counts as missing. Labels written equal to these are dropped on save,
    /// so they follow any later change to how labels are made.
    pub fn labels_or_default(&self) -> Labels {
        or_made(self.labels.as_ref(), || self.made_labels())
    }

    /// The labels the slug makes, whatever `labels` says.
    fn made_labels(&self) -> Labels {
        let words = humanise(&self.slug);
        match self.kind {
            CollectionKind::Collection => Labels {
                singular: inflect(&self.slug, Number::Singular),
                plural: words,
            },
            CollectionKind::Global => Labels {
                singular: words.clone(),
                plural: words,
            },
            CollectionKind::Block => labels_from(&self.slug),
        }
    }

    /// Every missing label filled in, this schema's and its block types': what the API
    /// answers, so each client names things alike.
    pub fn fill_labels(&mut self) {
        self.labels = Some(self.labels_or_default());
        self.each_block_def(&mut |b| b.labels = Some(b.labels_or_default()));
    }

    /// Every label left out that only says what `fill_labels` would: what's stored, so a
    /// schema sent back as read is no change.
    pub fn drop_derived_labels(&mut self) {
        fn drop(written: &mut Option<Labels>, made: Labels) {
            if or_made(written.as_ref(), || made.clone()) == made {
                *written = None;
            }
        }
        let made = self.made_labels();
        drop(&mut self.labels, made);
        self.each_block_def(&mut |b| drop(&mut b.labels, labels_from(&b.slug)));
    }

    /// The schema with `drop_derived_labels` applied: two that name everything alike are
    /// equal in this form, however their labels were written.
    pub fn canonical(&self) -> Self {
        let mut s = self.clone();
        s.drop_derived_labels();
        s
    }

    /// Calls `f` on every block type defined in place, at any depth.
    fn each_block_def(&mut self, f: &mut dyn FnMut(&mut BlockDef)) {
        visit_fields(&mut self.fields, "", "", "fields", &mut |field, _, _, _| {
            if let FieldKind::Blocks { blocks, .. } | FieldKind::RichText { blocks, .. } =
                &mut field.kind
            {
                blocks
                    .iter_mut()
                    .filter_map(BlockSource::def_mut)
                    .for_each(&mut *f);
            }
            Ok(())
        })
        .expect("the visit never fails");
    }

    /// Documents keep a draft apart from their published copy.
    pub fn drafts(&self) -> bool {
        self.versions.as_ref().is_some_and(|v| v.drafts.is_some())
    }

    /// Documents keep past versions.
    pub fn versioned(&self) -> bool {
        self.versions.is_some()
    }

    /// The upload options, when the collection holds files.
    pub fn uploads(&self) -> Option<&crate::uploads::Upload> {
        self.upload.as_ref()
    }

    /// The data shape (see `data_fields`), with the built-in upload fields when the
    /// collection holds files, worked out once per schema.
    pub fn data(&self) -> &[Field] {
        self.data.get_or_init(|| {
            let data = data_fields(&self.fields);
            let mut out = match &self.upload {
                Some(u) => crate::uploads::upload_fields(u, &data),
                None => data.into_owned(),
            };
            if self.folders {
                crate::uploads::merge_built_ins(&mut out, vec![folder_field()]);
            }
            out
        })
    }

    /// The fields only `data()` has, such as an upload's built-ins and `folder`: worked out
    /// from the options on read, never stored.
    pub fn data_only(&self) -> Vec<Field> {
        let own = data_fields(&self.fields);
        let own = |name: &str| own.iter().any(|f| f.name == name);
        self.data()
            .iter()
            .filter(|f| !own(&f.name))
            .cloned()
            .collect()
    }

    /// Whether rows may be imported into it: `import` is on, and it isn't users, whose
    /// accounts an import can't make (S10).
    pub fn allows_import(&self) -> bool {
        self.import && self.slug != "users"
    }

    /// Users, folders (the built-in one when `builtin`) and shared blocks don't lock.
    fn never_locks(&self, builtin: bool) -> bool {
        self.slug == "users"
            || (builtin && self.slug == FOLDERS)
            || self.kind == CollectionKind::Block
    }

    /// Seconds a document stays locked to whoever opened it; none when it never locks.
    /// Users, folders and shared blocks don't lock.
    pub fn lock_seconds(&self) -> Option<u32> {
        if self.never_locks(true) {
            return None;
        }
        match self.lock_documents {
            LockDocuments::Default => Some(LOCK_SECONDS),
            LockDocuments::Off => None,
            LockDocuments::For(n) => Some(n),
        }
    }

    /// This schema with other fields, such as only those a caller may read.
    pub fn with_fields(&self, fields: Vec<Field>) -> Self {
        Self {
            slug: self.slug.clone(),
            kind: self.kind,
            fields,
            default_populate: self.default_populate.clone(),
            access: self.access.clone(),
            labels: self.labels.clone(),
            url: self.url.clone(),
            versions: self.versions.clone(),
            upload: self.upload.clone(),
            folders: self.folders,
            lock_documents: self.lock_documents,
            admin: self.admin.clone(),
            import: self.import,
            export: self.export,
            data: OnceLock::new(),
        }
    }

    /// This schema with `data` as its data fields as they are, such as only those a caller
    /// may read: built-in fields `data` leaves out stay out.
    pub fn with_data(&self, data: Vec<Field>) -> Self {
        let s = self.with_fields(data.clone());
        s.data.set(data).expect("a new schema has no data yet");
        s
    }

    /// Every join field, with how to find its documents.
    pub fn join_fields(&self) -> Vec<JoinField> {
        fn walk(fields: &[Field], prefix: &str, out: &mut Vec<JoinField>) {
            for f in fields {
                let path = join(prefix, &f.name);
                match &f.kind {
                    FieldKind::Join {
                        collection,
                        on,
                        r#where,
                        default_limit,
                        default_sort,
                    } => out.push(JoinField {
                        path,
                        name: f.name.clone(),
                        collection: collection.clone(),
                        on: on.clone(),
                        r#where: r#where.clone(),
                        limit: default_limit.unwrap_or(10),
                        sort: default_sort.clone(),
                    }),
                    FieldKind::Group { fields } => walk(fields, &path, out),
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        walk(self.data(), "", &mut out);
        out
    }

    /// Checks each join's collection exists, its `on` field links here, and its default
    /// filter and sort fit that collection. `lookup` finds other collections.
    pub fn check_join_targets<S: std::borrow::Borrow<CollectionSchema>>(
        &self,
        lookup: impl Fn(&str) -> Option<S>,
    ) -> Result<(), SchemaError> {
        for j in self.join_fields() {
            // At the option it's about, such as `fields.2.on`.
            let at = |option: &str| {
                let name = j.name.clone();
                let path = self.option_place(&j.path, option);
                move |message: String| {
                    SchemaError::InvalidField {
                        field: name.clone(),
                        message,
                    }
                    .at(path.as_str())
                }
            };
            let invalid = at("collection");
            let found = if j.collection == self.slug {
                None
            } else {
                lookup(&j.collection)
            };
            let target: &CollectionSchema = match &found {
                Some(s) => s.borrow(),
                None if j.collection == self.slug => self,
                None => {
                    return Err(invalid(format!(
                        "collection `{}` doesn't exist",
                        j.collection
                    )));
                }
            };
            if target.kind != CollectionKind::Collection {
                return Err(invalid(format!(
                    "collection `{}` doesn't exist",
                    j.collection
                )));
            }
            let slug = &j.collection;
            let invalid = at("on");
            // Inside blocks, several block types may have the path: any one linking here will do.
            let found = fields_at(target.data(), &j.on);
            let links_here = |f: &&Field| {
                f.kind
                    .link()
                    .is_some_and(|l| l.relation_to.allows(&self.slug))
            };
            let Some(on) = found
                .iter()
                .copied()
                .find(links_here)
                .or(found.first().copied())
            else {
                return Err(invalid(format!("{slug} has no field `{}`", j.on)));
            };
            let Some(Link { relation_to, .. }) = on.kind.link() else {
                return Err(invalid(format!(
                    "{slug}.{} isn't a relationship field",
                    j.on
                )));
            };
            if !relation_to.allows(&self.slug) {
                return Err(invalid(format!(
                    "{slug}.{} links to {relation_to}, not {}",
                    j.on, self.slug
                )));
            }
            if let Some(w) = &j.r#where {
                let invalid = at("where");
                // Globals can't be linked to, so a filter never reaches one.
                let reach = |slug: &str| {
                    if slug == self.slug {
                        Some(self.clone())
                    } else {
                        lookup(slug)
                            .map(|s| s.borrow().clone())
                            .filter(|s| s.kind == CollectionKind::Collection)
                    }
                };
                let filter = crate::query::parse_filter_with(
                    target.data(),
                    &Value::Object(w.clone()),
                    &reach,
                )
                .map_err(|e| invalid(e.to_string()))?;
                if filter.near().is_some() {
                    return Err(invalid(NEAR_IN_JOIN.into()));
                }
                crate::query::check_status(&filter, target).map_err(invalid)?;
            }
            if let Some(sort) = &j.sort {
                crate::query::parse_sort(target.data(), sort)
                    .map_err(|e| at("defaultSort")(e.to_string()))?;
            }
        }
        Ok(())
    }

    /// Every virtual field, with where it reads from.
    pub fn virtual_fields(&self) -> Vec<VirtualField> {
        fn walk(fields: &[Field], root: &[Field], prefix: &str, out: &mut Vec<VirtualField>) {
            for f in fields {
                let path = join(prefix, &f.name);
                if let Some(v) = &f.virtual_path
                    && let Some((link, link_path, read)) = split_virtual(root, v)
                {
                    out.push(VirtualField {
                        path,
                        link: link_path,
                        read,
                        many: link.kind.link().is_some_and(|l| l.has_many),
                    });
                } else if let FieldKind::Group { fields } = &f.kind {
                    walk(fields, root, &path, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(self.data(), self.data(), "", &mut out);
        out
    }

    /// Checks every collection a virtual field can read from has the field it names, of the
    /// same type. `lookup` finds other collections; this one is found by itself.
    pub fn check_virtual_targets<S: std::borrow::Borrow<CollectionSchema>>(
        &self,
        lookup: impl Fn(&str) -> Option<S>,
    ) -> Result<(), SchemaError> {
        for v in self.virtual_fields() {
            let field = find_field(self.data(), &v.path).expect("virtual_fields found it");
            let place = self.option_place(&v.path, "virtual");
            let invalid = |message: String| {
                SchemaError::InvalidField {
                    field: field.name.clone(),
                    message,
                }
                .at(place.as_str())
            };
            let Some(Link { relation_to, .. }) =
                find_field(self.data(), &v.link).and_then(|f| f.kind.link())
            else {
                continue;
            };
            for slug in relation_to.targets() {
                let found = if slug == self.slug {
                    None
                } else {
                    lookup(slug)
                };
                let target: &CollectionSchema = match &found {
                    Some(s) => s.borrow(),
                    None if slug == self.slug => self,
                    None => continue,
                };
                let read = read_field(target.data(), &v.read).map_err(|e| {
                    invalid(match e {
                        ReadError::Missing => format!("{slug} has no field `{}` to read", v.read),
                        ReadError::InList => {
                            format!("{slug}.{} is inside a list, so it can't be read", v.read)
                        }
                    })
                })?;
                if read.virtual_path.is_some() {
                    return Err(invalid(format!(
                        "{slug}.{} is itself virtual; read the field it reads",
                        v.read
                    )));
                }
                if !crate::diff::same_type(&read.kind, &field.kind) {
                    let list_of = match &read.kind {
                        FieldKind::Text { has_many: true, .. } => Some("text"),
                        FieldKind::Number { has_many: true, .. } => Some("numbers"),
                        FieldKind::Select { multiple: true, .. } => Some("select values"),
                        _ => None,
                    };
                    return Err(invalid(match list_of {
                        Some(what) => format!(
                            "{slug}.{} is a list of {what}, which a {} field can't hold",
                            v.read,
                            field.kind.name()
                        ),
                        None => format!(
                            "{slug}.{} is a {} field, but {} is a {} field",
                            v.read,
                            read.kind.name(),
                            field.name,
                            field.kind.name()
                        ),
                    }));
                }
            }
        }
        Ok(())
    }

    /// The schema as JSON without options left at their defaults: what people read and
    /// keep in files. Parses back to an equal schema.
    pub fn to_compact_json(&self) -> Value {
        let mut v = serde_json::to_value(self).expect("schemas always serialize");
        if let Some(fields) = v.get_mut("fields") {
            compact_fields(fields);
        }
        if let Value::Object(top) = &mut v {
            top.retain(|_, value| !value.is_null());
        }
        v
    }

    /// Every collection slug a relationship field points at, nested ones included.
    pub fn relation_targets(&self) -> Vec<&str> {
        fn walk<'a>(fields: &'a [Field], out: &mut Vec<&'a str>) {
            for f in fields {
                match &f.kind {
                    FieldKind::Relationship { relation_to, .. }
                    | FieldKind::Upload { relation_to, .. } => out.extend(relation_to.targets()),
                    FieldKind::Group { fields }
                    | FieldKind::Array { fields, .. }
                    | FieldKind::Row { fields }
                    | FieldKind::Collapsible { fields, .. } => walk(fields, out),
                    FieldKind::Tabs { tabs } => {
                        for tab in tabs {
                            walk(&tab.fields, out);
                        }
                    }
                    FieldKind::Blocks { blocks, .. } => {
                        for block in blocks.iter().filter_map(BlockSource::def) {
                            walk(&block.fields, out);
                        }
                    }
                    FieldKind::RichText {
                        relation_to,
                        blocks,
                        upload,
                        ..
                    } => {
                        out.extend(relation_to.iter().map(String::as_str));
                        for block in blocks.iter().filter_map(BlockSource::def) {
                            walk(&block.fields, out);
                        }
                        for node in upload.iter().flat_map(|u| u.collections.values()) {
                            walk(&node.fields, out);
                        }
                    }
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.fields, &mut out);
        if self.folders {
            out.push(FOLDERS);
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The data path of every field naming `slug`: a relationship, upload or rich text
    /// `relationTo`, a rich text upload node, a join's `collection`, and a virtual field
    /// whose link can reach it. Sorted, each once.
    pub fn references_to(&self, slug: &str) -> Vec<String> {
        let names = |k: &FieldKind| match k {
            FieldKind::Join { collection, .. } => collection == slug,
            FieldKind::RichText { relation_to, .. } => {
                relation_to.iter().any(|t| t == slug) || k.upload_targets().contains(&slug)
            }
            k => k
                .link()
                .is_some_and(|l| l.relation_to.targets().contains(&slug)),
        };
        let mut out: Vec<String> = self
            .fields_where(&names)
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        out.extend(
            self.virtual_fields()
                .into_iter()
                .filter(|v| find_field(self.data(), &v.link).is_some_and(|f| names(&f.kind)))
                .map(|v| v.path),
        );
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Every upload field, and every rich text field with upload nodes, with its data path
    /// (through groups, lists, block types and upload nodes, as `body.@media`).
    pub fn upload_links(&self) -> Vec<(String, &Field)> {
        self.fields_where(&|k| !k.upload_targets().is_empty())
    }

    /// Every relationship or upload field's `filterOptions`, with the field's data path.
    pub fn link_filters(&self) -> Vec<(String, &Map<String, Value>)> {
        self.fields_where(&|k| k.link().is_some_and(|l| l.filter_options.is_some()))
            .into_iter()
            .filter_map(|(path, f)| Some((path, f.kind.link()?.filter_options?)))
            .collect()
    }

    /// The relationship or upload field at the data path `path`, as `link_filters` names
    /// it (`rows.author`, `layout.gallery.file`), after the fields holding it, outermost
    /// first: the field is last.
    pub fn link_field(&self, path: &str) -> Option<Vec<&Field>> {
        let all = self.fields_where(&|_| true);
        let field = all
            .iter()
            .find(|(p, f)| p == path && f.kind.link().is_some())?
            .1;
        let mut chain: Vec<&Field> = all
            .iter()
            .filter(|(p, _)| {
                path.strip_prefix(p.as_str())
                    .is_some_and(|r| r.starts_with('.'))
            })
            .map(|(_, f)| *f)
            .collect();
        chain.push(field);
        Some(chain)
    }

    /// Every field `keep` takes, with its data path, walked as `upload_links` walks.
    fn fields_where(&self, keep: &dyn Fn(&FieldKind) -> bool) -> Vec<(String, &Field)> {
        fn walk<'a>(
            fields: &'a [Field],
            prefix: &str,
            keep: &dyn Fn(&FieldKind) -> bool,
            out: &mut Vec<(String, &'a Field)>,
        ) {
            for f in fields {
                let path = join(prefix, &f.name);
                if keep(&f.kind) {
                    out.push((path.clone(), f));
                }
                match &f.kind {
                    FieldKind::Group { fields } | FieldKind::Array { fields, .. } => {
                        walk(fields, &path, keep, out)
                    }
                    FieldKind::Blocks { blocks, .. } | FieldKind::RichText { blocks, .. } => {
                        for b in blocks.iter().filter_map(BlockSource::def) {
                            walk(&b.fields, &join(&path, &b.slug), keep, out);
                        }
                    }
                    _ => {}
                }
                if let FieldKind::RichText {
                    upload: Some(u), ..
                } = &f.kind
                {
                    for (slug, node) in &u.collections {
                        walk(
                            &node.fields,
                            &join(&path, &upload_node_key(slug)),
                            keep,
                            out,
                        );
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(self.data(), "", keep, &mut out);
        out
    }

    /// Checks every upload field's targets hold files, and every relationship or upload
    /// field's `filterOptions` fit each of its targets. `lookup` finds other collections;
    /// a target it can't find is left to the check that every target exists.
    pub fn check_link_targets<S: Borrow<CollectionSchema>>(
        &self,
        lookup: impl Fn(&str) -> Option<S>,
    ) -> Result<(), SchemaError> {
        let checked = |k: &FieldKind| {
            !k.upload_targets().is_empty() || k.link().is_some_and(|l| l.filter_options.is_some())
        };
        for (path, f) in self.fields_where(&checked) {
            let (option, what) = match &f.kind {
                FieldKind::Upload { .. } => ("relationTo", "an upload field links"),
                _ => ("upload.collections", "upload nodes link"),
            };
            let filter_options = f.kind.link().and_then(|l| l.filter_options);
            let uploads = f.kind.upload_targets();
            let targets = f
                .kind
                .link()
                .map_or(uploads.clone(), |l| l.relation_to.targets());
            for slug in targets {
                let found = if slug == self.slug {
                    None
                } else {
                    lookup(slug)
                };
                let target: &CollectionSchema = match &found {
                    Some(s) => s.borrow(),
                    None if slug == self.slug => self,
                    None => continue,
                };
                // The message names the field by its data path, as it always has; the error
                // is located by its place in the schema.
                if target.upload.is_none() && uploads.contains(&slug) {
                    return Err(SchemaError::At {
                        path: format!("fields.{path}.{option}"),
                        message: format!(
                            "`{slug}` doesn't hold files; {what} only to collections with upload on"
                        ),
                    }
                    .at(self.option_place(&path, option)));
                }
                let Some(w) = filter_options else { continue };
                let reach = |slug: &str| {
                    if slug == self.slug {
                        Some(self.clone())
                    } else {
                        lookup(slug)
                            .map(|s| s.borrow().clone())
                            .filter(|s| s.kind == CollectionKind::Collection)
                    }
                };
                let at = |message: String| {
                    SchemaError::At {
                        path: format!("fields.{path}.filterOptions"),
                        message: format!("in {slug}: {message}"),
                    }
                    .at(self.option_place(&path, "filterOptions"))
                };
                let filter = crate::query::parse_filter_with(
                    target.data(),
                    &Value::Object(w.clone()),
                    &reach,
                )
                .map_err(|e| at(e.to_string()))?;
                crate::query::check_status(&filter, target).map_err(at)?;
            }
        }
        Ok(())
    }

    /// Where the field at a data path (as `upload_links` gives it, or a top-level name) sits
    /// in this schema's JSON, such as `fields.1.fields.0`; the first, if several do. `None`
    /// for a built-in field the schema doesn't list.
    pub fn field_path(&self, data_path: &str) -> Option<String> {
        let mut all = Vec::new();
        located_paths(&self.fields, "fields", "", &mut all);
        all.into_iter()
            .find(|(_, _, p, _)| p == data_path)
            .map(|(_, loc, _, _)| loc)
    }

    /// `field_path`, or "" (no place) for a built-in field.
    fn place(&self, data_path: &str) -> String {
        self.field_path(data_path).unwrap_or_default()
    }

    /// Where the option `option` of the field at `data_path` sits (`fields.0.relationTo`):
    /// the shared block's reference for a field inside one, "" for a built-in field.
    fn option_place(&self, data_path: &str, option: &str) -> String {
        let mut all = Vec::new();
        located_paths(&self.fields, "fields", "", &mut all);
        match all.into_iter().find(|(_, _, p, _)| p == data_path) {
            Some((_, loc, _, true)) => loc,
            Some((_, loc, _, false)) => format!("{loc}.{option}"),
            None => String::new(),
        }
    }

    /// Where the first field naming `target` in its `relationTo` sits, as
    /// `fields.0.relationTo`, or `folders` for the folder field that option builds in.
    pub fn relation_target_path(&self, target: &str) -> Option<String> {
        let mut all = Vec::new();
        located_paths(&self.fields, "fields", "", &mut all);
        all.into_iter()
            .find(|(f, _, _, _)| match &f.kind {
                FieldKind::RichText { relation_to, .. } => relation_to.iter().any(|t| t == target),
                kind => kind
                    .link()
                    .is_some_and(|l| l.relation_to.targets().contains(&target)),
            })
            .map(|(_, loc, _, shared)| match shared {
                true => loc,
                false => format!("{loc}.relationTo"),
            })
            .or_else(|| (self.folders && target == FOLDERS).then(|| "folders".into()))
    }

    /// `data`, the top level of `self.data()`, as `check_fields` takes it: each field the
    /// schema lists at its place, built-ins with none. One the schema lists but `data`
    /// changed (an upload built-in it gave a label) is checked as `data` has it.
    fn located<'a>(&'a self, data: &'a [Field]) -> Vec<(Cow<'a, Field>, String)> {
        let own = located_data(&self.fields, "fields");
        data.iter()
            .enumerate()
            .map(|(i, d)| match own.get(i) {
                Some((f, loc)) if data_fields(std::slice::from_ref(f.as_ref()))[0] == *d => {
                    (f.clone(), loc.clone())
                }
                Some((f, loc)) if f.name == d.name => (Cow::Borrowed(d), loc.clone()),
                _ => (Cow::Borrowed(d), String::new()),
            })
            .collect()
    }

    /// Checks the schema is usable before it's stored.
    pub fn check(&self) -> Result<(), SchemaError> {
        self.check_as(false)
    }

    /// `check`, for the system's own folders collection when `builtin`: not for one of
    /// the same slug its owner made before folders were built in.
    ///
    /// The rules, in the order they run, each refusal located where it applies (see
    /// `SchemaError::path`), which an editor checking the same rules mirrors:
    /// - the slug isn't reserved and is an identifier (at `slug`);
    /// - `upload`: only on a collection other than users; no field takes `uploadEdits` or
    ///   retypes a built-in upload field (at the field); then the upload options;
    /// - `folders`: only on a collection (at `folders`), not on folders itself; a `folder`
    ///   field stays a stored relationship (at the field);
    /// - `url` only on a collection;
    /// - with drafts, no field is called `publishedAt` (at the field);
    /// - a shared block takes no `admin`, `versions`, `access` or `defaultPopulate`;
    /// - layout fields' own rules (`check_layout`, at the layout field);
    /// - every data field's rules (`check_fields`, at the field or its option);
    /// - no `$user.id` default on a global or users, and no join on a global (at the field);
    /// - `defaultPopulate` not on a global, and naming fields there are;
    /// - the `url` template, `admin` options and the autosave interval.
    ///
    /// Rules that read other collections are `check_join_targets`,
    /// `check_virtual_targets` and `check_link_targets`; unknown keys are
    /// `reject_unknown_options`.
    pub fn check_as(&self, builtin: bool) -> Result<(), SchemaError> {
        // Reserved first: `upload-instructions` isn't a valid slug either, but reserved says why.
        if RESERVED_SLUGS.contains(&self.slug.as_str()) {
            return Err(SchemaError::ReservedSlug(self.slug.clone()).at("slug"));
        }
        if !is_identifier(&self.slug, false) {
            return Err(SchemaError::InvalidSlug(self.slug.clone()).at("slug"));
        }
        if let Some(u) = &self.upload {
            self.check_upload(u)?;
        }
        if self.folders {
            self.check_folders()?;
        }
        match self.lock_documents {
            LockDocuments::Default => {}
            _ if self.never_locks(builtin) => {
                return Err(SchemaError::InvalidOption(
                    "lockDocuments: users, folders and shared blocks don't lock documents".into(),
                )
                .at("lockDocuments"));
            }
            LockDocuments::For(n) if !(60..=86_400).contains(&n) => {
                return Err(
                    SchemaError::InvalidOption(LOCK_DURATION.into()).at("lockDocuments.duration")
                );
            }
            _ => {}
        }
        if self.url.is_some() && self.kind != CollectionKind::Collection {
            return Err(SchemaError::InvalidOption(
                "url: only collections have pages of their own".into(),
            ));
        }
        let data = self.data();
        if self.drafts()
            && let Some(f) = data.iter().find(|f| f.name == DRAFTS_RESERVED_FIELD_NAME)
        {
            return Err(SchemaError::ReservedFieldName(f.name.clone()).at(self.place(&f.name)));
        }
        if self.kind == CollectionKind::Block {
            if self.admin.is_some() {
                return Err(SchemaError::InvalidOption(
                    "admin: a shared block has no documents to preview".into(),
                ));
            }
            if self.versions.is_some() {
                return Err(SchemaError::InvalidOption(
                    "versions: a shared block has no documents, so it has no versions".into(),
                ));
            }
            if self.access.is_some() {
                return Err(SchemaError::InvalidOption(
                    "access: a shared block has no documents, so it takes no access rules; put rules on its fields".into(),
                ));
            }
            if self.default_populate.is_some() {
                return Err(SchemaError::InvalidOption(
                    "defaultPopulate: a shared block is never populated, so it can't have one"
                        .into(),
                ));
            }
            check_layout(&self.fields, data, "fields", "", &[])?;
            return check_fields(&self.located(data), Level::BlockRow, data, "", true, &[]);
        }
        check_layout(&self.fields, data, "fields", "", &[])?;
        // The system folders list the collections filed in them, which may be none yet.
        let listed;
        let data = match data
            .iter()
            .position(|f| builtin && self.slug == FOLDERS && f.name == "collections")
        {
            Some(i) if matches!(&data[i].kind, FieldKind::Select { options, .. } if options.is_empty()) =>
            {
                let mut with = data.to_vec();
                if let FieldKind::Select { options, .. } = &mut with[i].kind {
                    options.push(SelectOption::Value(FOLDERS.into()));
                }
                listed = with;
                &listed[..]
            }
            _ => data,
        };
        check_fields(&self.located(data), Level::Top, data, "", false, &[])?;
        // Neither is created through the content API, which is what fills it.
        if (self.kind == CollectionKind::Global || self.slug == "users")
            && let Some(f) = data.iter().find(|f| f.defaults_to_caller())
        {
            return Err(SchemaError::InvalidField {
                field: f.name.clone(),
                message: format!(
                    "default: `{CALLER_DEFAULT}` names whoever creates the document, so it fits only a collection's own documents, not a global's or a user's"
                ),
            }
            .at(self.place(&f.name)));
        }
        if self.kind == CollectionKind::Global
            && let Some(j) = self.join_fields().first()
        {
            return Err(SchemaError::InvalidField {
                field: j.name.clone(),
                message: "globals can't have join fields, since nothing links to a global".into(),
            }
            .at(self.place(&j.path)));
        }
        if self.default_populate.is_some() && self.kind == CollectionKind::Global {
            return Err(SchemaError::InvalidOption(
                "defaultPopulate: globals are never populated, so they can't have one".into(),
            ));
        }
        if let Some(dp) = &self.default_populate {
            crate::select::parse_select(
                data,
                self.drafts(),
                &Value::Object(dp.clone()),
                "defaultPopulate",
            )
            .map_err(|e| {
                SchemaError::InvalidOption(e.to_string()).at(populate_place(&e.param, dp))
            })?;
        }
        if let Some(url) = &self.url {
            self.check_url(url)?;
        }
        if let Some(admin) = &self.admin {
            self.check_admin(admin)?;
        }
        if let Some(Drafts { autosave: Some(a) }) =
            self.versions.as_ref().and_then(|v| v.drafts.as_ref())
            && !(100..=600_000).contains(&a.interval)
        {
            return Err(SchemaError::InvalidOption(AUTOSAVE_INTERVAL.into()));
        }
        Ok(())
    }

    fn check_folders(&self) -> Result<(), SchemaError> {
        if self.kind != CollectionKind::Collection {
            return Err(SchemaError::UnknownOption {
                field: String::new(),
                option: "folders".into(),
            }
            .at("folders"));
        }
        if self.slug == FOLDERS {
            return Err(SchemaError::InvalidOption(
                "folders: folders nest through their own folder field, so they can't be filed in folders".into(),
            ));
        }
        if let Some(f) = data_fields(&self.fields).iter().find(|f| {
            f.name == "folder" && (f.kind.name() != "relationship" || f.virtual_path.is_some())
        }) {
            return Err(SchemaError::InvalidField {
                field: f.name.clone(),
                message: "is built in to collections with folders as a relationship to folders; it can take a label, admin options and access rules, not another type".into(),
            }
            .at(self.place(&f.name)));
        }
        Ok(())
    }

    fn check_upload(&self, u: &crate::uploads::Upload) -> Result<(), SchemaError> {
        let bad = |m: &str| Err(SchemaError::InvalidOption(format!("upload: {m}")));
        match self.kind {
            CollectionKind::Block => return bad("a shared block has no documents to hold files"),
            CollectionKind::Global => return bad("only collections can hold files"),
            CollectionKind::Collection if self.slug == "users" => {
                return bad("users can't hold files; make an upload collection and link to it");
            }
            CollectionKind::Collection => {}
        }
        for f in data_fields(&self.fields).iter() {
            // A write's `uploadEdits` edits the file, so no field can take it.
            if f.name == crate::uploads::UPLOAD_EDITS {
                return Err(SchemaError::ReservedFieldName(f.name.clone()).at(self.place(&f.name)));
            }
            if let Some(kind) = crate::uploads::built_in_kind(u, &f.name)
                && (f.kind.name() != kind || f.virtual_path.is_some())
            {
                return Err(SchemaError::InvalidField {
                    field: f.name.clone(),
                    message: format!(
                        "is built in to upload collections as a {kind} field; it can take a label, admin options and access rules, not another type"
                    ),
                }
                .at(self.place(&f.name)));
            }
        }
        crate::uploads::check(u, self.data()).map_err(SchemaError::InvalidOption)?;
        crate::uploads::check_headers(u)
    }

    fn check_url(&self, url: &str) -> Result<(), SchemaError> {
        let bad = |m: String| Err(SchemaError::InvalidOption(format!("url: {m}")));
        let mut unknown = None;
        let filled = fill_url(url, |name| {
            if self.url_field(name).is_none() {
                unknown.get_or_insert_with(|| name.to_owned());
            }
            Some("x".into())
        });
        if let Some(name) = unknown {
            let virtual_field = self
                .data()
                .iter()
                .any(|f| f.name == name && (f.virtual_path.is_some() || f.computed));
            return bad(match virtual_field {
                true => format!("`{{{name}}}` is virtual; a url needs a stored text or slug field"),
                false => format!("`{{{name}}}` must name a top-level text or slug field"),
            });
        }
        let Some(filled) = filled else {
            return bad("a `{` is never closed".into());
        };
        let page = ["http://", "https://", "/", "#"].iter().any(|p| {
            filled
                .get(..p.len())
                .is_some_and(|h| h.eq_ignore_ascii_case(p))
        });
        if !page || !crate::richtext::safe_href(&filled) {
            return bad("must start with http://, https://, / or #".into());
        }
        // Every link would be dropped at read time; say so now instead.
        if has_dot_segment(&filled) {
            return bad("can't have `.` or `..` segments".into());
        }
        Ok(())
    }

    fn check_admin(&self, admin: &CollectionAdmin) -> Result<(), SchemaError> {
        let bad = |path: &str, m: String| SchemaError::InvalidOption(format!("{path}: {m}"));
        let field = |name: &str| self.url_field(name).is_some();
        // `token_refused` is why `url` can't take `{token}`, `None` where it can.
        let check = |url: &str, path: &str, token_refused: Option<&str>| {
            check_preview_url(url, token_refused, field).map_err(|m| bad(path, m))?;
            // `{collection}` and `{locale}` mean the same everywhere, so a field can't take
            // their place.
            for name in ["collection", "locale"] {
                if url.contains(&format!("{{{name}}}"))
                    && self.data().iter().any(|f| f.name == name)
                {
                    return Err(bad(
                        path,
                        format!(
                            "`{{{name}}}` is reserved for the {name} the preview is for, so it can't name the field `{name}`; rename the field to use it"
                        ),
                    ));
                }
            }
            Ok(())
        };
        if let Some(p) = &admin.preview {
            check(&p.url, "admin.preview.url", Some(PREVIEW_TOKEN))?;
            if let Some(share) = &p.share_url {
                check(share, "admin.preview.shareUrl", None)?;
            }
        }
        if let Some(l) = &admin.live_preview {
            if let Some(url) = &l.url {
                check(url, "admin.livePreview.url", Some(LIVE_PREVIEW_TOKEN))?;
            }
            if let Some(b) = &l.breakpoints {
                check_breakpoints(b).map_err(|m| bad("admin.livePreview.breakpoints", m))?;
            }
        }
        for (key, text, max) in [
            ("group", &admin.group, 100),
            ("description", &admin.description, 500),
        ] {
            let Some(text) = text else { continue };
            let wrong = if text.trim().is_empty() {
                Some("can't be empty".to_owned())
            } else if text.chars().any(char::is_control) {
                Some("can't hold control characters".to_owned())
            } else if text.chars().count() > max {
                Some(format!("must be {max} characters at most"))
            } else {
                None
            };
            if let Some(message) = wrong {
                return Err(SchemaError::At {
                    path: format!("admin.{key}"),
                    message,
                });
            }
        }
        self.check_admin_names(admin)?;
        if let Some(p) = &admin.pagination {
            check_pagination(p)?;
        }
        Ok(())
    }

    /// The fields `useAsTitle`, `defaultColumns` and `listSearchableFields` name exist at
    /// the top level, of a kind each can show.
    fn check_admin_names(&self, admin: &CollectionAdmin) -> Result<(), SchemaError> {
        let at = |path: String, message: String| Err(SchemaError::At { path, message });
        let top = |name: &str| self.data().iter().find(|f| f.name == name);
        if let Some(name) = &admin.use_as_title {
            // A list of values reads badly as a title.
            let titled = top(name).is_some_and(|f| {
                !matches!(
                    f.kind,
                    FieldKind::Text { has_many: true, .. }
                        | FieldKind::Number { has_many: true, .. }
                        | FieldKind::Select { multiple: true, .. }
                ) && (f.virtual_path.is_some()
                    || matches!(
                        f.kind,
                        FieldKind::Text { .. }
                            | FieldKind::Textarea { .. }
                            | FieldKind::Email
                            | FieldKind::Slug { .. }
                            | FieldKind::Number { .. }
                            | FieldKind::Date { .. }
                            | FieldKind::Select { .. }
                    ))
            });
            // Through a hasMany link a virtual holds one value per linked document. Its
            // other segments are groups, and what it reads must match its own kind.
            let through_many = self
                .virtual_fields()
                .iter()
                .any(|v| v.path == *name && v.many);
            if !titled || through_many {
                return at(
                    "admin.useAsTitle".into(),
                    format!(
                        "`{name}` must be a top-level text, textarea, email, slug, number, date, select or virtual field holding one value"
                    ),
                );
            }
        }
        for (key, names) in [
            ("defaultColumns", &admin.default_columns),
            ("listSearchableFields", &admin.list_searchable_fields),
        ] {
            let names = names.as_deref().unwrap_or_default();
            if let Some(i) = (1..names.len()).find(|&i| names[..i].contains(&names[i])) {
                return at(
                    format!("admin.{key}.{i}"),
                    format!("`{}` is listed more than once", names[i]),
                );
            }
        }
        for (i, name) in admin.default_columns.iter().flatten().enumerate() {
            if !DOCUMENT_COLUMNS.contains(&name.as_str()) && top(name).is_none() {
                return at(
                    format!("admin.defaultColumns.{i}"),
                    format!(
                        "`{name}` must be a top-level field, id, createdAt, updatedAt or status"
                    ),
                );
            }
        }
        for (i, name) in admin.list_searchable_fields.iter().flatten().enumerate() {
            // Searched with `like`, which only a stored text value takes.
            let searchable = top(name).is_some_and(|f| {
                f.virtual_path.is_none()
                    && !f.computed
                    && matches!(
                        f.kind,
                        FieldKind::Text {
                            has_many: false,
                            ..
                        } | FieldKind::Textarea { .. }
                            | FieldKind::Email
                            | FieldKind::Url
                            | FieldKind::Code { .. }
                            | FieldKind::Slug { .. }
                    )
            });
            if !searchable {
                return at(
                    format!("admin.listSearchableFields.{i}"),
                    format!(
                        "`{name}` must be a stored top-level text, textarea, email, url, code or slug field"
                    ),
                );
            }
        }
        Ok(())
    }

    /// Points `useAsTitle`, `defaultColumns` and `listSearchableFields` at top-level
    /// fields' new names, so a rename doesn't leave them naming a field that's gone. Only
    /// names this schema lacks move: with renames `{b: c, a: b}`, a key still naming `b`
    /// stays `b`, which is now the old `a`.
    pub fn rename_admin_names(&mut self, renames: &crate::diff::Renames) {
        // Only names this schema lacks: one it has was written for it already, which a
        // swap would otherwise flip back.
        let have: HashSet<String> = self.data().iter().map(|f| f.name.clone()).collect();
        let Some(admin) = &mut self.admin else { return };
        // Nested paths have a `.`, which no name these keys hold has.
        let rename = |name: &mut String| {
            if !have.contains(name.as_str())
                && let Some(to) = renames.get(name.as_str())
            {
                name.clone_from(to);
            }
        };
        admin.use_as_title.iter_mut().for_each(rename);
        admin
            .default_columns
            .iter_mut()
            .flatten()
            .chain(admin.list_searchable_fields.iter_mut().flatten())
            .for_each(rename);
    }

    /// `template`, a preview URL path, filled for document `id` from `doc`: `{id}`,
    /// `{collection}` (this slug), `{locale}` (empty until localization), `{token}` or a
    /// stored top-level text or slug field, percent-encoded. `None` when a placeholder has
    /// no value, as a field this collection lacks or the caller can't read has none, or
    /// when the filled path has a `.` or `..` segment, which would climb out of the site's
    /// path.
    pub fn preview_path(
        &self,
        template: &str,
        id: &str,
        doc: &Map<String, Value>,
        token: Option<&str>,
    ) -> Option<String> {
        fill_url(template, |name| match name {
            "id" => Some(percent_encode(id)),
            "token" => token.map(percent_encode),
            "collection" => Some(percent_encode(&self.slug)),
            "locale" => Some(String::new()),
            _ => {
                self.url_field(name)?;
                let value = doc.get(name)?.as_str().filter(|v| !v.is_empty())?;
                Some(percent_encode(value))
            }
        })
        .filter(|path| !has_dot_segment(path))
    }

    /// The stored top-level text or slug field `name`, which a `url` placeholder may name.
    /// Virtual fields aren't stored, so a rendered link would never have their value.
    fn url_field(&self, name: &str) -> Option<&Field> {
        self.data().iter().find(|f| {
            f.name == name
                && f.virtual_path.is_none()
                && !f.computed
                && matches!(f.kind, FieldKind::Text { .. } | FieldKind::Slug { .. })
        })
    }

    /// Whether each placeholder in `url` names a field `link_url` fills from.
    pub(crate) fn url_names_only_url_fields(&self, url: &str) -> bool {
        fill_url(url, |name| self.url_field(name).map(|_| String::new())).is_some()
    }

    /// Where `doc`, one of this collection's documents, lives: `url` with each placeholder
    /// filled from it, percent-encoded. `None` when there's no `url`, or a placeholder's
    /// field is empty or missing, as a field the caller can't read is, or when the filled
    /// URL has a `.` or `..` segment, which would send the link up a level.
    pub fn link_url(&self, doc: &Map<String, Value>) -> Option<String> {
        fill_url(self.url.as_deref()?, |name| {
            self.url_field(name)?;
            let value = doc.get(name)?.as_str().filter(|v| !v.is_empty())?;
            Some(percent_encode(value))
        })
        // The scheme and host check as segments too; a host of `.` or `..` is no link either.
        .filter(|url| !has_dot_segment(url))
    }

    /// The text that names `doc`: its first stored top-level text field.
    pub fn title_of<'d>(&self, doc: &'d Map<String, Value>) -> Option<&'d str> {
        let f = self.data().iter().find(|f| {
            f.virtual_path.is_none() && !f.computed && matches!(f.kind, FieldKind::Text { .. })
        })?;
        doc.get(&f.name)?.as_str()
    }

    /// `doc`'s slug: its first top-level slug field.
    pub fn slug_of<'d>(&self, doc: &'d Map<String, Value>) -> Option<&'d str> {
        doc.get(&self.slug_field()?.name)?.as_str()
    }

    /// The field a document's slug is in: its first top-level slug field.
    pub fn slug_field(&self) -> Option<&Field> {
        self.data()
            .iter()
            .find(|f| matches!(f.kind, FieldKind::Slug { .. }))
    }

    /// Each slug made `from` a field with a read rule, as (slug, from): a write copies the
    /// source's value into the slug, which shows it to everyone who reads the slug. A
    /// source is a top-level field, so no group, array or block around it holds a rule.
    pub fn slugs_from_ruled_fields(&self) -> Vec<(&str, &str)> {
        let data = self.data();
        data.iter()
            .filter_map(|f| match &f.kind {
                FieldKind::Slug { from: Some(from) } => Some((f.name.as_str(), from.as_str())),
                _ => None,
            })
            .filter(|(_, from)| data.iter().any(|s| &s.name == from && read_ruled(s)))
            .collect()
    }

    /// Refuses each slug made from a field with a read rule (`slugs_from_ruled_fields`),
    /// at the slug's `from`; or at the field's `access.read` when the change adds that rule
    /// to the field the slug was made from `before`, the schema as stored, `renames` applied.
    pub fn check_slug_sources(
        &self,
        before: Option<&CollectionSchema>,
        renames: &crate::diff::Renames,
    ) -> Result<(), SchemaError> {
        let located = self.located(self.data());
        let loc = |name: &str| {
            located
                .iter()
                .find(|(f, _)| f.name == name)
                .map(|(_, loc)| loc.clone())
                .unwrap_or_default()
        };
        let mut refused: Vec<SchemaError> = Vec::new();
        for (slug, from) in self.slugs_from_ruled_fields() {
            let message = format!(
                "This slug can't be made from {from}, which some people can't read: its value would show in the slug."
            );
            let rule_added = before.is_some_and(|b| {
                let (old_slug, old_from) = (
                    crate::diff::old_path(renames, slug),
                    crate::diff::old_path(renames, from),
                );
                let data = b.data();
                let was_made_from = data.iter().any(|f| {
                    f.name == old_slug
                        && matches!(&f.kind, FieldKind::Slug { from: Some(was) } if *was == old_from)
                });
                was_made_from && data.iter().any(|s| s.name == old_from && !read_ruled(s))
            });
            // A built-in source has no place in the schema's JSON to point at.
            let path = match (rule_added, loc(from)) {
                (true, at) if !at.is_empty() => format!("{at}.access.read"),
                _ => format!("{}.from", loc(slug)),
            };
            if !refused
                .iter()
                .any(|e| e.path_or_at() == Some(path.as_str()))
            {
                refused.push(SchemaError::At { path, message });
            }
        }
        match refused.len() {
            0 => Ok(()),
            1 => Err(refused.remove(0)),
            _ => Err(SchemaError::Several(refused)),
        }
    }

    /// The read-ruled fields that slugs were made from `before` (the schema as stored) and
    /// that had no read rule there, by their name now, each with the slug it fed, by its
    /// stored name: documents keep slugs copied from them once the rule is in place.
    pub fn ruled_slug_sources(
        &self,
        before: &CollectionSchema,
        renames: &crate::diff::Renames,
    ) -> Vec<(String, String)> {
        let old = before.data();
        self.data()
            .iter()
            .filter(|f| read_ruled(f))
            .filter_map(|f| {
                let was = crate::diff::old_path(renames, &f.name);
                old.iter().find(|o| o.name == was && !read_ruled(o))?;
                let slug = old.iter().find(
                    |o| matches!(&o.kind, FieldKind::Slug { from: Some(from) } if *from == was),
                )?;
                Some((f.name.clone(), slug.name.clone()))
            })
            .collect()
    }

    /// The shared blocks this schema's `blocks` fields name directly, each once, in schema
    /// order. Those name others in turn; `expand_placed` follows them.
    pub fn block_refs(&self) -> Vec<String> {
        // NOTE: walks a copy so one walker serves reading and rewriting; schemas are
        // small and this runs per save and per cache reload.
        let mut fields = self.fields.clone();
        let mut out: Vec<String> = Vec::new();
        visit_fields(&mut fields, "", "", "fields", &mut |f, _, _, _| {
            if let FieldKind::Blocks { blocks, .. } | FieldKind::RichText { blocks, .. } = &f.kind {
                for b in blocks {
                    if let BlockSource::Ref(slug) = b
                        && !out.contains(slug)
                    {
                        out.push(slug.clone());
                    }
                }
            }
            Ok(())
        })
        .expect("this visit never fails");
        out
    }

    /// This schema with every shared block reference replaced by the block's definition,
    /// which `lookup` finds, at any depth. See `expand_placed`.
    pub fn expand<S: Borrow<CollectionSchema>>(
        &self,
        lookup: impl Fn(&str) -> Option<S>,
    ) -> Result<CollectionSchema, SchemaError> {
        self.expand_placed(lookup).map(|(schema, _)| schema)
    }

    /// `expand`, with where each shared block went: the schema-change path of the blocks
    /// field naming it (`layout`, or `layout.section.items` through another shared block)
    /// and its slug. Refused: a reference to anything but a shared block, shared blocks
    /// naming each other in a loop, and nesting deeper than `MAX_BLOCK_NESTING`.
    ///
    /// A shared block's conditions name fields from the block's own top (`style`); placed,
    /// they're prefixed with the data path of the blocks field (`layout.style`), the form
    /// inline blocks use, so the expanded schema reads like an inline one.
    pub fn expand_placed<S: Borrow<CollectionSchema>>(
        &self,
        lookup: impl Fn(&str) -> Option<S>,
    ) -> Result<(CollectionSchema, Vec<(String, String)>), SchemaError> {
        let mut fields = self.fields.clone();
        let mut placed = Vec::new();
        // A shared block starts its own chain, so naming itself is a loop.
        let mut chain = if self.kind == CollectionKind::Block {
            vec![self.slug.clone()]
        } else {
            Vec::new()
        };
        expand_fields(&mut fields, "", &lookup, &mut chain, &mut placed)?;
        Ok((self.with_fields(fields), placed))
    }

    /// Refuses option values of a type parsing would reject with a bare serde message, so
    /// they're named like any other bad option, by path (`versions.maxVersions`). Run it
    /// before parsing `input`; unknown keys are left to `reject_unknown_options`.
    pub fn check_option_types(input: &Value) -> Result<(), SchemaError> {
        let bad = |m: &str| Err(SchemaError::InvalidOption(m.into()));
        for option in ["import", "export"] {
            if input.get(option).is_some_and(|v| !v.is_boolean()) {
                return Err(
                    SchemaError::InvalidOption(format!("{option}: must be true or false"))
                        .at(option),
                );
            }
        }
        if input.get("slug").and_then(Value::as_str) == Some("users")
            && input.get("import") == Some(&Value::Bool(true))
        {
            return Err(
                SchemaError::InvalidOption("users: import can't be turned on".into()).at("import"),
            );
        }
        if let Some(u) = input.get("upload") {
            crate::uploads::check_raw(u).map_err(|m| {
                // A header's error starts with its name, the author's own text, so it's
                // located at the option rather than read back out of the message.
                let headers = m.starts_with(crate::uploads::HEADERS);
                let e = SchemaError::InvalidOption(m);
                if headers {
                    e.at(crate::uploads::HEADERS)
                } else {
                    e
                }
            })?;
        }
        let versions = match input.get("versions") {
            None | Some(Value::Null | Value::Bool(_)) => return Ok(()),
            Some(Value::Object(v)) => v,
            Some(_) => return bad(VERSIONS_SHAPE),
        };
        if let Some(max) = versions.get("maxVersions")
            && !max.as_u64().is_some_and(|n| u32::try_from(n).is_ok())
        {
            return bad("versions.maxVersions: must be a whole number, 0 to keep every version");
        }
        let drafts = match versions.get("drafts") {
            None | Some(Value::Null | Value::Bool(_)) => return Ok(()),
            Some(Value::Object(d)) => d,
            Some(_) => {
                return bad(
                    "versions.drafts: must be true, false or {\"autosave\": {\"interval\": 2000}}",
                );
            }
        };
        match drafts.get("autosave") {
            None | Some(Value::Null) => Ok(()),
            Some(Value::Object(a))
                if a.get("interval")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| u32::try_from(n).is_ok()) =>
            {
                Ok(())
            }
            Some(Value::Object(_)) => bad(AUTOSAVE_INTERVAL),
            Some(_) => bad("versions.drafts.autosave: must be {\"interval\": 2000}"),
        }
    }

    /// Rejects keys in the original JSON that parsing would silently drop, such as a
    /// misspelt `maxLenght`. Every option this model understands survives a round trip,
    /// so anything missing after re-serialising is unknown.
    pub fn reject_unknown_options(&self, input: &Value) -> Result<(), SchemaError> {
        let mut known = serde_json::to_value(self).expect("schemas always serialize");
        // Written only when on, but `false` is a known value too.
        known["upload"] = match &self.upload {
            Some(u) => serde_json::to_value(u).expect("upload options always serialize"),
            None => Value::Bool(false),
        };
        known["folders"] = Value::Bool(self.folders);
        // Left out when on, but `true` is a known value too.
        known["import"] = Value::Bool(self.import);
        known["export"] = Value::Bool(self.export);
        // Left out when default, but `true` and `null` are known values too.
        if self.lock_documents == LockDocuments::Default {
            known["lockDocuments"] = Value::Null;
        }
        // Left out when unset, but `null` is a known value too.
        let mut admin = serde_json::to_value(&self.admin).expect("admin always serializes");
        if let Value::Object(a) = &mut admin {
            for key in [
                "preview",
                "livePreview",
                "useAsTitle",
                "defaultColumns",
                "listSearchableFields",
                "group",
                "description",
                "hidden",
                "hideAPIURL",
                "pagination",
            ] {
                a.entry(key).or_insert(Value::Null);
            }
            if let Some(Value::Object(p)) = a.get_mut("pagination") {
                for key in ["defaultLimit", "limits"] {
                    p.entry(key).or_insert(Value::Null);
                }
            }
            if let Some(Value::Object(p)) = a.get_mut("preview") {
                p.entry("shareUrl").or_insert(Value::Null);
            }
            if let Some(Value::Object(l)) = a.get_mut("livePreview") {
                for key in ["url", "breakpoints"] {
                    l.entry(key).or_insert(Value::Null);
                }
            }
        }
        known["admin"] = admin;
        unknown_key(input, &known, "", "")?;
        for option in ["versions", "upload", "admin", "lockDocuments"] {
            if let Some(v) = input.get(option) {
                unknown_deep(v, &known[option], option)?;
            }
        }
        unknown_in_fields(&self.fields, input.get("fields"), "fields")
    }
}

/// Refuses a key of `input` that `known` lacks, located at the key: `{loc}.{key}`, or the
/// key alone at the top.
fn unknown_key(input: &Value, known: &Value, field: &str, loc: &str) -> Result<(), SchemaError> {
    if let (Value::Object(input), Value::Object(known)) = (input, known)
        && let Some(option) = input.keys().find(|k| !known.contains_key(*k))
    {
        let path = match loc {
            "" => option.clone(),
            loc => format!("{loc}.{option}"),
        };
        return Err(SchemaError::UnknownOption {
            field: field.into(),
            option: option.clone(),
        }
        .at(path));
    }
    Ok(())
}

/// `defaultPopulate[seo][title]`, a select error's parameter, as the schema path
/// `defaultPopulate.seo.title`. The option alone when any key sent (`dp`, at any depth)
/// holds a bracket or a dot: `{"a][b": true}` reads back as two keys, so no split is sure.
fn populate_place(param: &str, dp: &serde_json::Map<String, Value>) -> String {
    fn plain(m: &serde_json::Map<String, Value>) -> bool {
        m.iter().all(|(k, v)| {
            !k.is_empty() && !k.contains(['[', ']', '.']) && v.as_object().is_none_or(plain)
        })
    }
    match param
        .strip_prefix("defaultPopulate[")
        .and_then(|r| r.strip_suffix(']'))
    {
        Some(keys) if plain(dp) => format!("defaultPopulate.{}", keys.replace("][", ".")),
        _ => "defaultPopulate".into(),
    }
}

/// `unknown_key` at every depth of a collection option such as `versions`, named by its
/// `path`. Where `known` holds a flag for an object given as input (`"drafts": true` for
/// `{}`), that object's keys are all unknown.
fn unknown_deep(input: &Value, known: &Value, path: &str) -> Result<(), SchemaError> {
    if let (Value::Array(input), Value::Array(known)) = (input, known) {
        for (i, (v, k)) in input.iter().zip(known).enumerate() {
            unknown_deep(v, k, &format!("{path}.{i}"))?;
        }
        return Ok(());
    }
    let Value::Object(input) = input else {
        return Ok(());
    };
    for (k, v) in input {
        let Some(known) = known.get(k) else {
            return Err(
                SchemaError::InvalidOption(format!("{path}: unknown option `{k}`"))
                    .at(format!("{path}.{k}")),
            );
        };
        unknown_deep(v, known, &format!("{path}.{k}"))?;
    }
    Ok(())
}

fn unknown_in_fields(
    fields: &[Field],
    input: Option<&Value>,
    loc: &str,
) -> Result<(), SchemaError> {
    let Some(Value::Array(raw)) = input else {
        return Ok(());
    };
    for (i, (f, raw)) in fields.iter().zip(raw).enumerate() {
        let here = format!("{loc}.{i}");
        // Layout fields have no name, so they're named by where they sit.
        let label = if f.name.is_empty() {
            here.clone()
        } else {
            f.name.clone()
        };
        // Named for what it is, not as an unknown option, wherever the field type drops it.
        if raw.get("default").and_then(Value::as_str) == Some(CALLER_DEFAULT) && has_filter(raw) {
            return Err(SchemaError::InvalidField {
                field: label,
                message: CALLER_FILTER.into(),
            }
            .at(here));
        }
        let known = serde_json::to_value(f).expect("fields always serialize");
        unknown_key(raw, &known, &label, &here)?;
        // Nested objects that parsing could also drop keys from: admin, its condition
        // (which holds exactly one test), and labelled options.
        let mut nested = vec![
            ("admin".to_owned(), raw.get("admin"), known.get("admin")),
            (
                "admin.condition".to_owned(),
                raw.pointer("/admin/condition"),
                known.pointer("/admin/condition"),
            ),
        ];
        if let (Some(Value::Array(raw_options)), Some(Value::Array(known_options))) =
            (raw.get("options"), known.get("options"))
        {
            for (i, (r, k)) in raw_options.iter().zip(known_options).enumerate() {
                nested.push((format!("options.{i}"), Some(r), Some(k)));
            }
        }
        for (prefix, raw_part, known_part) in nested {
            if let (Some(Value::Object(r)), Some(Value::Object(k))) = (raw_part, known_part)
                && let Some(option) = r.keys().find(|key| !k.contains_key(*key))
            {
                let option = format!("{prefix}.{option}");
                let path = format!("{here}.{option}");
                return Err(SchemaError::UnknownOption {
                    field: label.clone(),
                    option,
                }
                .at(path));
            }
        }
        match &f.kind {
            FieldKind::Group { fields }
            | FieldKind::Array { fields, .. }
            | FieldKind::Row { fields }
            | FieldKind::Collapsible { fields, .. } => {
                unknown_in_fields(fields, raw.get("fields"), &format!("{here}.fields"))?
            }
            FieldKind::Blocks { blocks, .. } | FieldKind::RichText { blocks, .. } => {
                if let (Some(Value::Array(raw_blocks)), Some(Value::Array(known_blocks))) =
                    (raw.get("blocks"), known.get("blocks"))
                {
                    for (b, ((block, raw_block), known_block)) in
                        blocks.iter().zip(raw_blocks).zip(known_blocks).enumerate()
                    {
                        for (part, r, k) in [
                            ("", Some(raw_block), Some(known_block)),
                            (
                                "labels.",
                                raw_block.get("labels"),
                                known_block.get("labels"),
                            ),
                        ] {
                            if let (Some(Value::Object(r)), Some(Value::Object(k))) = (r, k)
                                && let Some(option) = r.keys().find(|key| !k.contains_key(*key))
                            {
                                let option = format!("blocks.{b}.{part}{option}");
                                let path = format!("{here}.{option}");
                                return Err(SchemaError::UnknownOption {
                                    field: label.clone(),
                                    option,
                                }
                                .at(path));
                            }
                        }
                        if let Some(block) = block.def() {
                            unknown_in_fields(
                                &block.fields,
                                raw_block.get("fields"),
                                &format!("{here}.blocks.{b}.fields"),
                            )?;
                        }
                    }
                }
                if let FieldKind::RichText {
                    upload: Some(u), ..
                } = &f.kind
                {
                    for (slug, node) in &u.collections {
                        unknown_in_fields(
                            &node.fields,
                            raw.pointer(&format!("/upload/collections/{slug}/fields")),
                            &format!("{here}.upload.collections.{slug}.fields"),
                        )?;
                    }
                }
            }
            FieldKind::Tabs { tabs } => {
                if let (Some(Value::Array(raw_tabs)), Some(Value::Array(known_tabs))) =
                    (raw.get("tabs"), known.get("tabs"))
                {
                    for (t, ((tab, raw_tab), known_tab)) in
                        tabs.iter().zip(raw_tabs).zip(known_tabs).enumerate()
                    {
                        if let (Value::Object(r), Value::Object(k)) = (raw_tab, known_tab)
                            && let Some(option) = r.keys().find(|key| !k.contains_key(*key))
                        {
                            let option = format!("tabs.{t}.{option}");
                            let path = format!("{here}.{option}");
                            return Err(SchemaError::UnknownOption {
                                field: label.clone(),
                                option,
                            }
                            .at(path));
                        }
                        unknown_in_fields(
                            &tab.fields,
                            raw_tab.get("fields"),
                            &format!("{here}.tabs.{t}.fields"),
                        )?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// How deep shared blocks may name each other: a page's `section` naming a `cta` is 2.
pub const MAX_BLOCK_NESTING: usize = 8;

/// The one walk over a raw field tree. Calls `visit` on every field at any depth (inside
/// groups, lists, layout fields, inline block types, not references, and rich text's upload
/// nodes) with the data path
/// of the list it sits in (`layout`, block types not named) and its schema-change path
/// (`layout.hero`, see `diff::Renames`), and its place in the schema's JSON under `loc`
/// (`fields.1.blocks.0.fields.2`). `visit` runs before a field's insides are walked, so it
/// may replace them.
type Visit<'v> = dyn FnMut(&mut Field, &str, &str, &str) -> Result<(), SchemaError> + 'v;

fn visit_fields(
    fields: &mut [Field],
    data: &str,
    change: &str,
    loc: &str,
    visit: &mut Visit,
) -> Result<(), SchemaError> {
    for (i, f) in fields.iter_mut().enumerate() {
        let here = format!("{loc}.{i}");
        visit(f, data, change, &here)?;
        let (inner_data, inner_change) = (join(data, &f.name), join(change, &f.name));
        let inside = format!("{here}.fields");
        match &mut f.kind {
            FieldKind::Group { fields } | FieldKind::Array { fields, .. } => {
                visit_fields(fields, &inner_data, &inner_change, &inside, visit)?
            }
            FieldKind::Row { fields } | FieldKind::Collapsible { fields, .. } => {
                visit_fields(fields, data, change, &inside, visit)?
            }
            FieldKind::Tabs { tabs } => {
                for (t, tab) in tabs.iter_mut().enumerate() {
                    let (d, c) = match &tab.name {
                        Some(name) => (join(data, name), join(change, name)),
                        None => (data.to_owned(), change.to_owned()),
                    };
                    let loc = format!("{here}.tabs.{t}.fields");
                    visit_fields(&mut tab.fields, &d, &c, &loc, visit)?;
                }
            }
            FieldKind::Blocks { blocks, .. } | FieldKind::RichText { blocks, .. } => {
                for (b, block) in blocks.iter_mut().enumerate() {
                    let Some(def) = block.def_mut() else { continue };
                    let c = join(&inner_change, &def.slug);
                    let loc = format!("{here}.blocks.{b}.fields");
                    visit_fields(&mut def.fields, &inner_data, &c, &loc, visit)?;
                }
                if let FieldKind::RichText {
                    upload: Some(u), ..
                } = &mut f.kind
                {
                    for (key, node) in u.collections.iter_mut() {
                        let c = join(&inner_change, &upload_node_key(key));
                        let loc = format!("{here}.upload.collections.{key}.fields");
                        visit_fields(&mut node.fields, &inner_data, &c, &loc, visit)?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Replaces each reference in `fields` (under schema-change path `change`) with its
/// definition, expanded in turn. `chain` holds the shared blocks being expanded, outermost
/// first. A refusal is located at the outermost reference (`fields.1.blocks.1`), the only
/// one in the JSON being saved.
fn expand_fields<S: Borrow<CollectionSchema>>(
    fields: &mut [Field],
    change: &str,
    lookup: &impl Fn(&str) -> Option<S>,
    chain: &mut Vec<String>,
    placed: &mut Vec<(String, String)>,
) -> Result<(), SchemaError> {
    visit_fields(
        fields,
        "",
        change,
        "fields",
        &mut |f, data, change, here| {
            let (data, change) = (join(data, &f.name), join(change, &f.name));
            let name = f.name.clone();
            let (FieldKind::Blocks { blocks, .. } | FieldKind::RichText { blocks, .. }) =
                &mut f.kind
            else {
                return Ok(());
            };
            for (i, b) in blocks.iter_mut().enumerate() {
                let BlockSource::Ref(slug) = b else { continue };
                let slug = slug.clone();
                let reference = format!("{here}.blocks.{i}");
                let invalid = |message: String| {
                    SchemaError::InvalidField {
                        field: name.clone(),
                        message,
                    }
                    .at(reference.as_str())
                };
                let path = |chain: &[String]| {
                    let mut all = chain.to_vec();
                    all.push(slug.clone());
                    all.join(" → ")
                };
                if let Some(start) = chain.iter().position(|c| *c == slug) {
                    return Err(invalid(format!(
                        "shared blocks can't name each other in a loop: {}",
                        path(&chain[start..])
                    )));
                }
                if chain.len() >= MAX_BLOCK_NESTING {
                    return Err(invalid(format!(
                        "shared blocks can nest at most {MAX_BLOCK_NESTING} deep: {}",
                        path(chain)
                    )));
                }
                let found = lookup(&slug)
                    .filter(|s| s.borrow().kind == CollectionKind::Block)
                    .ok_or_else(|| {
                        invalid(format!("blockRef `{slug}` doesn't match a shared block"))
                    })?;
                let found = found.borrow();
                let mut inner = found.fields.clone();
                chain.push(slug.clone());
                expand_fields(&mut inner, &join(&change, &slug), lookup, chain, placed)
                    .map_err(|e| e.into_unlocated().at(reference.as_str()))?;
                chain.pop();
                visit_fields(&mut inner, "", "", "fields", &mut |f, _, _, _| {
                    if let Some(c) = &mut f.admin.condition {
                        c.field = join(&data, &c.field);
                    }
                    Ok(())
                })?;
                placed.push((change.clone(), slug.clone()));
                *b = BlockSource::Inline(BlockDef {
                    slug,
                    labels: found.labels.clone(),
                    fields: inner,
                    shared: true,
                });
            }
            Ok(())
        },
    )
}

/// The block types a field sits in: each enclosing `blocks` field's data path, with the
/// slug of the block type around it.
type Within<'a> = &'a [(String, String)];

/// `within` one level deeper: inside block type `slug` of the blocks field at `path`.
fn enter(within: Within, path: &str, slug: &str) -> Vec<(String, String)> {
    let mut out = within.to_vec();
    out.push((path.to_owned(), slug.to_owned()));
    out
}

/// The field at a dotted path, looking through groups, arrays and blocks. A path into
/// blocks doesn't name the block type (`layout.heading`), so it finds the first block
/// type, in schema order, that has the whole rest of the path.
pub(crate) fn find_field<'a>(fields: &'a [Field], path: &str) -> Option<&'a Field> {
    field_steps(fields, path, "", &[]).and_then(|steps| steps.last().copied())
}

/// Every field at a dotted path: one, or one per block type that has the path, in schema
/// order.
fn fields_at<'a>(fields: &'a [Field], path: &str) -> Vec<&'a Field> {
    let (head, rest) = path
        .split_once('.')
        .map_or((path, None), |(h, r)| (h, Some(r)));
    let Some(f) = fields.iter().find(|f| f.name == head) else {
        return Vec::new();
    };
    match (&f.kind, rest) {
        (_, None) => vec![f],
        (FieldKind::Group { fields } | FieldKind::Array { fields, .. }, Some(rest)) => {
            fields_at(fields, rest)
        }
        (FieldKind::Blocks { .. } | FieldKind::RichText { .. }, Some(rest)) => f
            .kind
            .node_types()
            .into_iter()
            .flat_map(|(_, _, fields)| fields_at(fields, rest))
            .collect(),
        _ => Vec::new(),
    }
}

/// Every field along `path` (under `prefix`), outermost first. Inside a blocks field listed
/// in `within` only that block type is searched, so a field inside a block sees its own
/// block type and what's above it; elsewhere every block type is.
fn field_steps<'a>(
    fields: &'a [Field],
    path: &str,
    prefix: &str,
    within: Within,
) -> Option<Vec<&'a Field>> {
    let (head, rest) = path
        .split_once('.')
        .map_or((path, None), |(h, r)| (h, Some(r)));
    let f = fields.iter().find(|f| f.name == head)?;
    let Some(rest) = rest else {
        return Some(vec![f]);
    };
    let here = join(prefix, head);
    let mut steps = match &f.kind {
        FieldKind::Group { fields } | FieldKind::Array { fields, .. } => {
            field_steps(fields, rest, &here, within)?
        }
        FieldKind::Blocks { .. } | FieldKind::RichText { .. } => {
            let only = within.iter().find(|(p, _)| *p == here).map(|(_, s)| s);
            f.kind
                .node_types()
                .into_iter()
                .filter(|(_, key, _)| only.is_none_or(|k| k == key))
                .find_map(|(_, _, fields)| field_steps(fields, rest, &here, within))?
        }
        _ => return None,
    };
    steps.insert(0, f);
    Some(steps)
}

pub fn is_identifier(s: &str, allow_upper: bool) -> bool {
    let ok = |c: char| c.is_ascii_lowercase() || (allow_upper && c.is_ascii_uppercase());
    let mut chars = s.chars();
    s.len() <= 64
        && chars.next().is_some_and(ok)
        && chars.all(|c| ok(c) || c.is_ascii_digit() || c == '_')
}

/// Where a list of fields sits, for the names it can't use.
#[derive(Clone, Copy, PartialEq)]
enum Level {
    Top,
    Nested,
    BlockRow,
}

/// The data rules, on `fields` as `located_data` gives them: an error about a field is
/// located at its place, or at its option for a pair out of order (`.maxLength`).
fn check_fields(
    fields: &[(Cow<'_, Field>, String)],
    level: Level,
    root: &[Field],
    prefix: &str,
    in_list: bool,
    within: Within,
) -> Result<(), SchemaError> {
    let mut seen = HashSet::new();
    for (f, loc) in fields {
        check_field(
            f, loc, fields, &mut seen, level, root, prefix, in_list, within,
        )
        .map_err(|e| e.at(loc.as_str()))?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn check_field<'f>(
    f: &'f Field,
    loc: &str,
    fields: &[(Cow<'_, Field>, String)],
    seen: &mut HashSet<&'f str>,
    level: Level,
    root: &[Field],
    prefix: &str,
    in_list: bool,
    within: Within,
) -> Result<(), SchemaError> {
    let top_level = level == Level::Top;
    if !is_identifier(&f.name, true) {
        return Err(SchemaError::InvalidFieldName(f.name.clone()));
    }
    let reserved = match level {
        Level::Top => RESERVED_FIELD_NAMES,
        Level::Nested => &[],
        Level::BlockRow => BLOCK_ROW_KEYS,
    };
    if reserved.contains(&f.name.as_str()) {
        return Err(SchemaError::ReservedFieldName(f.name.clone()));
    }
    if !seen.insert(f.name.as_str()) {
        return Err(SchemaError::DuplicateField(f.name.clone()));
    }
    let invalid = |message: String| SchemaError::InvalidField {
        field: f.name.clone(),
        message,
    };
    // A min greater than its max, at the max.
    let pair = |max: &str, message: &str| invalid(message.into()).at(format!("{loc}.{max}"));
    let indexed = f.unique || f.filterable || matches!(f.kind, FieldKind::Slug { .. });
    if indexed && !top_level {
        return Err(invalid(
            "unique, filterable and slug fields must be at the top level".into(),
        ));
    }
    if (f.unique || f.filterable) && !f.kind.is_indexable() {
        let what = match &f.kind {
            kind if kind.link().is_some_and(|l| l.relation_to.is_polymorphic()) => {
                format!("{} fields with several targets", f.kind.name())
            }
            FieldKind::Select { .. } => "select fields with multiple values".to_owned(),
            FieldKind::Relationship { .. }
            | FieldKind::Upload { .. }
            | FieldKind::Text { .. }
            | FieldKind::Number { .. } => {
                format!("{} fields with multiple values", f.kind.name())
            }
            _ => format!("{} fields", f.kind.name()),
        };
        return Err(invalid(format!("{what} can't be unique or filterable")));
    }
    match &f.kind {
        FieldKind::Text {
            min_length: Some(a),
            max_length: Some(b),
            ..
        } if a > b => {
            return Err(pair("maxLength", "minLength is greater than maxLength"));
        }
        FieldKind::Number {
            min: Some(a),
            max: Some(b),
            ..
        } if a > b => {
            return Err(pair("max", "min is greater than max"));
        }
        FieldKind::Text {
            has_many,
            min_rows,
            max_rows,
            ..
        }
        | FieldKind::Number {
            has_many,
            min_rows,
            max_rows,
            ..
        } if (min_rows.is_some() || max_rows.is_some())
            && (!has_many || min_rows > max_rows && max_rows.is_some()) =>
        {
            return Err(if *has_many {
                pair("maxRows", "minRows is greater than maxRows")
            } else {
                invalid("minRows and maxRows only apply with hasMany".into())
            });
        }
        FieldKind::Select { options, .. } | FieldKind::Radio { options } => {
            if options.is_empty() {
                return Err(invalid(format!(
                    "{} needs at least one option",
                    f.kind.name()
                )));
            }
            let mut values = HashSet::new();
            if let Some(dup) = options
                .iter()
                .map(SelectOption::value)
                .find(|v| !values.insert(*v))
            {
                return Err(invalid(format!(
                    "option values must be unique; `{dup}` appears twice"
                )));
            }
        }
        FieldKind::Textarea {
            min_length: Some(a),
            max_length: Some(b),
        } if a > b => {
            return Err(pair("maxLength", "minLength is greater than maxLength"));
        }
        FieldKind::Array {
            min_rows: Some(a),
            max_rows: Some(b),
            ..
        } if a > b => {
            return Err(pair("maxRows", "minRows is greater than maxRows"));
        }
        FieldKind::Blocks {
            min_rows: Some(a),
            max_rows: Some(b),
            ..
        } if a > b => {
            return Err(pair("maxRows", "minRows is greater than maxRows"));
        }
        FieldKind::Slug { from: Some(source) }
            if fields
                .iter()
                .any(|(s, _)| &s.name == source && s.virtual_path.is_some()) =>
        {
            return Err(invalid(format!(
                "from can't name `{source}`, a virtual field: it holds no stored value to make a slug from"
            )));
        }
        FieldKind::Slug { from: Some(source) }
            if !fields.iter().any(|(s, _)| {
                &s.name == source
                    && matches!(
                        s.kind,
                        FieldKind::Text {
                            has_many: false,
                            ..
                        }
                    )
            }) =>
        {
            return Err(invalid(format!(
                "from must name a top-level text field, not `{source}`"
            )));
        }
        kind if kind.link().is_some_and(|l| {
            (l.min_rows.is_some() || l.max_rows.is_some())
                && (!l.has_many || l.min_rows > l.max_rows && l.max_rows.is_some())
        }) =>
        {
            return Err(if kind.link().is_some_and(|l| l.has_many) {
                pair("maxRows", "minRows is greater than maxRows")
            } else {
                invalid("minRows and maxRows only apply with hasMany".into())
            });
        }
        kind if kind.link().and_then(|l| l.max_depth).is_some_and(|d| d > 5) => {
            return Err(invalid("maxDepth can be at most 5".into()));
        }
        FieldKind::Relationship { relation_to, .. } | FieldKind::Upload { relation_to, .. } => {
            let targets = relation_to.targets();
            if targets.is_empty() {
                return Err(invalid("relationTo needs at least one collection".into()));
            }
            let mut seen = HashSet::new();
            for t in targets {
                if !is_identifier(t, false) {
                    return Err(invalid(format!(
                        "relationTo `{t}` isn't a valid collection slug"
                    )));
                }
                if !seen.insert(t) {
                    return Err(invalid(format!("relationTo lists `{t}` twice")));
                }
            }
        }
        FieldKind::Group { fields } => check_fields(
            &located_data(fields, &format!("{loc}.fields")),
            Level::Nested,
            root,
            &join(prefix, &f.name),
            in_list,
            within,
        )?,
        FieldKind::Array { fields, .. } => check_fields(
            &located_data(fields, &format!("{loc}.fields")),
            Level::Nested,
            root,
            &join(prefix, &f.name),
            true,
            within,
        )?,
        FieldKind::Blocks { blocks, .. } if blocks.is_empty() => {
            return Err(invalid("blocks needs at least one block type".into()));
        }
        FieldKind::RichText {
            features,
            relation_to,
            blocks,
            upload,
        } => {
            if let Some(features) = features {
                let mut seen = HashSet::new();
                if let Some(twice) = features.iter().find(|f| !seen.insert(**f)) {
                    let name = serde_json::to_value(twice).expect("features serialize");
                    return Err(invalid(format!(
                        "features lists `{}` twice",
                        name.as_str().unwrap_or_default()
                    )));
                }
                // Settings no editor could use are refused rather than left to puzzle.
                use crate::richtext::Feature as F;
                if !blocks.is_empty() && !features.contains(&F::Block) {
                    return Err(invalid(
                        "blocks needs `block` in features, or no features list".into(),
                    ));
                }
                if upload.is_some() && !features.contains(&F::Upload) {
                    return Err(invalid(
                        "upload needs `upload` in features, or no features list".into(),
                    ));
                }
                if !relation_to.is_empty()
                    && !features
                        .iter()
                        .any(|f| matches!(f, F::Link | F::Relationship | F::Upload))
                {
                    return Err(invalid(
                            "relationTo needs `link`, `relationship` or `upload` in features, or no features list"
                                .into(),
                        ));
                }
            }
            let mut seen = HashSet::new();
            for t in relation_to {
                if !is_identifier(t, false) {
                    return Err(invalid(format!(
                        "relationTo `{t}` isn't a valid collection slug"
                    )));
                }
                if !seen.insert(t) {
                    return Err(invalid(format!("relationTo lists `{t}` twice")));
                }
            }
            if let Some(u) = upload {
                if u.collections.is_empty() {
                    return Err(invalid(
                        "upload.collections needs at least one collection".into(),
                    ));
                }
                for (slug, node) in &u.collections {
                    if !relation_to.contains(slug) {
                        return Err(invalid(format!(
                            "upload.collections names `{slug}`, which relationTo doesn't list"
                        )));
                    }
                    // As a block node's fields: named by the field's path, inside
                    // the node's type.
                    let path = join(prefix, &f.name);
                    let within = enter(within, &path, &upload_node_key(slug));
                    check_fields(
                        &located_data(
                            &node.fields,
                            &format!("{loc}.upload.collections.{slug}.fields"),
                        ),
                        Level::Nested,
                        root,
                        &path,
                        true,
                        &within,
                    )?;
                }
            }
        }
        _ => {}
    }
    // A block node in rich text holds its fields as a block row does.
    let blocks = f.kind.block_sources();
    if !blocks.is_empty() {
        let mut slugs = HashSet::new();
        for (b, block) in blocks.iter().enumerate() {
            let slug = block.slug();
            if !is_identifier(slug, false) {
                return Err(invalid(format!(
                    "block slug `{slug}` must start with a lowercase letter and use only lowercase letters, digits and underscores (64 at most)"
                )));
            }
            if !slugs.insert(slug) {
                return Err(invalid(format!("block `{slug}` is defined more than once")));
            }
            // A shared block was checked when it was saved; `expand` checks it fits.
            let Some(block) = block.def() else { continue };
            let path = join(prefix, &f.name);
            check_fields(
                &located_data(&block.fields, &format!("{loc}.blocks.{b}.fields")),
                Level::BlockRow,
                root,
                &path,
                true,
                &enter(within, &path, &block.slug),
            )
            .map_err(|e| shared_at(e, block, &format!("{loc}.blocks.{b}")))?;
        }
    }
    if let FieldKind::Join {
        collection,
        on,
        default_limit,
        ..
    } = &f.kind
    {
        if in_list {
            return Err(invalid("join fields can't be inside a list".into()));
        }
        if f.required || f.unique || f.filterable || f.default.is_some() || f.virtual_path.is_some()
        {
            return Err(invalid(
                "join fields can't be required, unique, filterable, virtual or have a default"
                    .into(),
            ));
        }
        if default_limit.is_some_and(|l| !(1..=100).contains(&l)) {
            return Err(invalid("defaultLimit must be between 1 and 100".into()));
        }
        if !is_identifier(collection, false) {
            return Err(invalid(format!(
                "collection `{collection}` isn't a valid collection slug"
            )));
        }
        if !on.split('.').all(|s| is_identifier(s, true)) {
            return Err(invalid(format!(
                "on `{on}` must be a field path like category or links.target"
            )));
        }
    }
    if let Some(path) = &f.virtual_path {
        check_virtual(f, path, root, in_list).map_err(invalid)?;
    }
    check_admin(&f.admin, root, &[join(prefix, &f.name)], false, within).map_err(invalid)?;
    if f.default.as_ref().and_then(Value::as_str) == Some(CALLER_DEFAULT) {
        check_caller_default(f, top_level).map_err(invalid)?;
    } else if let Some(default) = &f.default {
        let mut errors = crate::validate::Errors::all();
        // A default is checked against the field's data shape, its layout dissolved.
        let flat = data_fields(std::slice::from_ref(f));
        crate::validate::check_value(
            &flat[0],
            default,
            &f.name,
            &mut errors,
            None,
            crate::validate::Mode::Full,
        );
        if let Some(e) = errors.iter().next() {
            return Err(invalid(format!("default: {}", e.message)));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::richtext::Feature;
    use serde_json::{Value, json};

    fn schema(v: Value) -> CollectionSchema {
        serde_json::from_value(v).expect("schema JSON should parse")
    }

    type Row = (String, String, String, bool);

    /// Each referrer as `(slug, path, place, broken)`.
    fn rows(found: &[Referrer]) -> Vec<Row> {
        found
            .iter()
            .map(|r| {
                let place = r.place.clone().unwrap_or_default();
                (r.slug.clone(), r.path.clone(), place, r.broken)
            })
            .collect()
    }

    fn direct(slug: &str, path: &str) -> Row {
        (slug.to_owned(), path.to_owned(), String::new(), false)
    }

    fn indirect(slug: &str, place: &str, broken: bool) -> Row {
        (slug.to_owned(), String::new(), place.to_owned(), broken)
    }

    /// Rich text upload nodes and links inside groups are found by their data paths, and a
    /// schema that's already broken is listed too: it would block the delete as it blocks
    /// every save, so the delete fails closed.
    #[test]
    fn referrers_list_direct_links_and_every_broken_schema() {
        let world = [
            schema(json!({"slug": "media", "upload": true, "fields": []})),
            schema(json!({"slug": "posts", "fields": [
                {"name": "meta", "type": "group", "fields": [
                    {"name": "image", "type": "upload", "relationTo": "media"}
                ]},
                {"name": "body", "type": "richText", "upload": {"collections": {"media": {}}}}
            ]})),
            schema(json!({"slug": "stale", "fields": [
                {"name": "ghosts", "type": "join", "collection": "ghosts", "on": "x"}
            ]})),
        ];
        let found = referrers(&world, "media");
        assert_eq!(
            rows(&found),
            [
                direct("posts", "body"),
                direct("posts", "meta.image"),
                indirect("stale", "fields.0.collection", true)
            ]
        );
        assert_eq!(found[0].message, None);
        assert_eq!(
            found[2].message.as_deref(),
            Some("field `ghosts`: collection `ghosts` doesn't exist")
        );
        assert_eq!(
            serde_json::to_value(&found).unwrap(),
            json!([
                {"slug": "posts", "path": "body"},
                {"slug": "posts", "path": "meta.image"},
                {"slug": "stale", "place": "fields.0.collection",
                 "message": "field `ghosts`: collection `ghosts` doesn't exist", "broken": true}
            ])
        );
    }

    /// A schema broken for another reason and through the deleted one is still listed.
    #[test]
    fn a_schema_broken_twice_is_listed() {
        let world = [
            schema(json!({"slug": "products", "fields": [{"name": "title", "type": "text"}]})),
            schema(json!({"slug": "posts", "fields": [
                {"name": "product", "type": "relationship", "relationTo": "products"},
                {"name": "review", "type": "relationship", "relationTo": "reviews"}
            ]})),
            schema(json!({"slug": "reviews", "fields": [
                {"name": "ghosts", "type": "join", "collection": "ghosts", "on": "x"},
                {"name": "posts", "type": "join", "collection": "posts", "on": "review",
                 "where": {"product.title": {"equals": "x"}}}
            ]})),
        ];
        let found = referrers(&world, "products");
        assert!(found.iter().any(|r| r.slug == "reviews"), "{found:?}");
    }

    /// Each way a schema can name another, direct or through a filter, is found.
    #[test]
    fn referrers_find_every_kind_of_reference() {
        let world = [
            schema(json!({"slug": "products", "fields": [{"name": "title", "type": "text"}]})),
            schema(json!({"slug": "notes", "fields": [
                {"name": "body", "type": "richText", "relationTo": ["products"]},
                {"name": "either", "type": "relationship", "relationTo": ["notes", "products"]},
                {"name": "items", "type": "array", "fields": [
                    {"name": "x", "type": "relationship", "relationTo": "products"}
                ]},
                {"name": "layout", "type": "blocks", "blocks": [
                    {"slug": "hero", "fields": [
                        {"name": "x", "type": "relationship", "relationTo": "products"}
                    ]}
                ]},
                {"name": "links", "type": "join", "collection": "products", "on": "note"}
            ]})),
            schema(json!({"slug": "posts", "fields": [
                {"name": "product", "type": "relationship", "relationTo": "products"},
                {"name": "productTitle", "type": "text", "virtual": "product.title"}
            ]})),
            schema(
                json!({"slug": "ruled", "access": {"read": {"post.product.title": "x"}},
                "fields": [{"name": "post", "type": "relationship", "relationTo": "posts"}]}),
            ),
            schema(json!({"slug": "picky", "fields": [
                {"name": "post", "type": "relationship", "relationTo": "posts",
                 "filterOptions": {"product.title": {"equals": "x"}}}
            ]})),
        ];
        assert_eq!(
            rows(&referrers(&world, "products")),
            [
                direct("notes", "body"),
                direct("notes", "either"),
                direct("notes", "items.x"),
                direct("notes", "layout.hero.x"),
                direct("notes", "links"),
                indirect("picky", "fields.0.filterOptions", false),
                direct("posts", "product"),
                direct("posts", "productTitle"),
                indirect("ruled", "access.read", false),
            ]
        );
    }

    /// A shared block is checked where it's placed, so one that fails the checks on its own
    /// doesn't block deleting a collection it has nothing to do with.
    #[test]
    fn a_broken_shared_block_doesnt_block_an_unrelated_delete() {
        let world = [
            schema(json!({"slug": "products", "fields": [{"name": "title", "type": "text"}]})),
            schema(json!({"slug": "cta", "kind": "block", "fields": [
                {"name": "ghosts", "type": "join", "collection": "ghosts", "on": "x"}
            ]})),
        ];
        assert_eq!(referrers(&world, "products"), []);
    }

    /// A field inside a placed shared block is found at its path through the block.
    #[test]
    fn references_reach_into_placed_shared_blocks() {
        let cta = schema(json!({"slug": "cta", "kind": "block", "fields": [
            {"name": "x", "type": "relationship", "relationTo": "products"}
        ]}));
        let page = schema(json!({"slug": "pages", "fields": [
            {"name": "layout", "type": "blocks", "blocks": [{"blockRef": "cta"}]}
        ]}));
        let placed = page.expand(|s: &str| (s == "cta").then_some(&cta)).unwrap();
        assert_eq!(placed.references_to("products"), ["layout.cta.x"]);
    }

    /// A field type that holds `filterOptions` can't pair it with `$user.id`, whichever
    /// kind of link it is.
    #[test]
    fn a_caller_default_refuses_filter_options() {
        let f: Field = serde_json::from_value(json!({
            "name": "author", "type": "upload", "relationTo": "media", "default": "$user.id",
            "filterOptions": {"mimeType": {"like": "image"}}
        }))
        .unwrap();
        assert_eq!(check_caller_default(&f, true), Err(CALLER_FILTER.into()));
        let raw = json!({"slug": "notes", "fields": [{
            "name": "author", "type": "relationship", "relationTo": "users",
            "default": "$user.id", "filterOptions": {"role": {"equals": "author"}}
        }]});
        assert_eq!(
            schema(raw.clone())
                .reject_unknown_options(&raw)
                .map_err(SchemaError::into_unlocated),
            Err(SchemaError::InvalidField {
                field: "author".into(),
                message: CALLER_FILTER.into()
            })
        );
    }

    #[test]
    fn parses_and_round_trips() {
        let s = schema(json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text", "required": true, "maxLength": 120},
            {"name": "tags", "type": "select", "options": ["news", "guides"], "multiple": true},
            {"name": "seo", "type": "group", "fields": [{"name": "description", "type": "textarea"}]}
        ]}));
        assert_eq!(s.kind, CollectionKind::Collection);
        assert_eq!(
            s.fields[0].kind,
            FieldKind::Text {
                min_length: None,
                max_length: Some(120),
                has_many: false,
                min_rows: None,
                max_rows: None,
            }
        );
        assert!(s.fields[0].required);
        assert_eq!(s.check(), Ok(()));
        let again: CollectionSchema =
            serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
        assert_eq!(again, s);
    }

    #[test]
    fn shared_blocks_nest_with_labels_and_conditions() {
        let block = |slug: &str, fields: Value| {
            schema(json!({"slug": slug, "kind": "block", "fields": fields}))
        };
        // Labels survive a round trip; conditions name the block's own fields.
        let cta = schema(json!({"slug": "cta", "kind": "block",
        "labels": {"singular": "Call", "plural": "Calls"},
        "fields": [
            {"name": "style", "type": "select", "options": ["link", "button"]},
            {"name": "url", "type": "text", "admin": {"condition": {"field": "style", "equals": "link"}}}
        ]}));
        assert_eq!(cta.check(), Ok(()));
        assert_eq!(
            cta.to_compact_json()["labels"],
            json!({"singular": "Call", "plural": "Calls"})
        );
        let section = block(
            "section",
            json!([{"name": "items", "type": "blocks", "blocks": [{"blockRef": "cta"}]}]),
        );
        let page = schema(json!({"slug": "pages", "fields": [
            {"name": "layout", "type": "blocks", "blocks": [{"blockRef": "section"}]}
        ]}));
        let all = [cta.clone(), section.clone(), page.clone()];
        let find = |slug: &str| all.iter().find(|s| s.slug == slug);
        let (expanded, placed) = page.expand_placed(find).unwrap();
        assert_eq!(
            placed,
            [
                ("layout.section.items".to_owned(), "cta".to_owned()),
                ("layout".to_owned(), "section".to_owned())
            ]
        );
        let inner = expanded.data()[0].kind.block("section").unwrap().fields[0]
            .kind
            .block("cta")
            .unwrap();
        assert_eq!(inner.labels.as_ref().unwrap().singular, "Call");
        assert_eq!(
            inner.fields[1].admin.condition.as_ref().unwrap().field,
            "layout.items.style"
        );
        assert_eq!(expanded.check(), Ok(()));
        // The expanded block checks too, conditions and all.
        assert_eq!(section.expand(find).unwrap().check(), Ok(()));

        // A loop is refused, naming it.
        let looped = block(
            "cta",
            json!([{"name": "more", "type": "blocks", "blocks": [{"blockRef": "section"}]}]),
        );
        let with_loop = [looped.clone(), section.clone()];
        let find = |slug: &str| with_loop.iter().find(|s| s.slug == slug);
        assert_eq!(
            looped.expand(find).unwrap_err().to_string(),
            "field `items`: shared blocks can't name each other in a loop: cta → section → cta"
        );
        assert_eq!(
            page.expand(find).unwrap_err().to_string(),
            "field `more`: shared blocks can't name each other in a loop: section → cta → section"
        );
        // So is nesting deeper than eight.
        let chain: Vec<CollectionSchema> = (0..10)
            .map(|i| {
                block(
                    &format!("b{i}"),
                    json!([{"name": "l", "type": "blocks", "blocks": [{"blockRef": format!("b{}", i + 1)}]}]),
                )
            })
            .chain([block("b10", json!([]))])
            .collect();
        let find = |slug: &str| chain.iter().find(|s| s.slug == slug);
        assert!(chain[3].expand(find).is_ok());
        assert_eq!(
            chain[0].expand(find).unwrap_err().to_string(),
            "field `l`: shared blocks can nest at most 8 deep: b0 → b1 → b2 → b3 → b4 → b5 → b6 → b7 → b8"
        );
    }

    #[test]
    fn rich_text_parses_and_checks() {
        let pages = schema(json!({"slug": "pages", "fields": [
            {"name": "body", "type": "richText",
             "features": ["bold", "link", "relationship", "block", "table"],
             "relationTo": ["posts"],
             "blocks": [
                {"blockRef": "cta"},
                {"slug": "quote", "fields": [
                    {"type": "row", "fields": [{"name": "text", "type": "text"}]},
                    {"name": "by", "type": "relationship", "relationTo": "authors"},
                    {"name": "style", "type": "select", "options": ["a", "b"]},
                    {"name": "note", "type": "text",
                     "admin": {"condition": {"field": "body.style", "equals": "a"}}},
                    {"name": "tags", "type": "blocks", "blocks": [{"blockRef": "badge"}]}
                ]}
             ]},
            {"name": "plain", "type": "richText"}
        ]}));
        assert_eq!(pages.check(), Ok(()));
        // Round trips, compactly: an unset feature list or empty targets aren't written.
        let compact = pages.to_compact_json();
        assert_eq!(
            compact["fields"][1],
            json!({"name": "plain", "type": "richText"})
        );
        assert_eq!(schema(compact.clone()), pages);
        assert_eq!(pages.reject_unknown_options(&compact), Ok(()));
        let FieldKind::RichText { features, .. } = &pages.fields[0].kind else {
            panic!("a rich text field");
        };
        assert_eq!(
            features.as_deref(),
            Some(
                &[
                    Feature::Bold,
                    Feature::Link,
                    Feature::Relationship,
                    Feature::Block,
                    Feature::Table
                ][..]
            )
        );
        // Layout inside a block type dissolves; targets include links and block fields.
        let quote = pages.data()[0].kind.block("quote").unwrap();
        assert_eq!(quote.fields[0].name, "text");
        assert_eq!(pages.relation_targets(), ["authors", "posts"]);

        // Shared blocks named in rich text are found, expanded and placed like any others.
        // Including those inside an inline block type in the text.
        assert_eq!(pages.block_refs(), ["cta", "badge"]);
        let cta = schema(json!({"slug": "cta", "kind": "block", "fields": [
            {"name": "label", "type": "text"},
            {"name": "kind", "type": "select", "options": ["x"]},
            {"name": "url", "type": "text", "admin": {"condition": {"field": "kind", "exists": true}}},
            {"name": "more", "type": "richText", "blocks": [{"blockRef": "badge"}]}
        ]}));
        let badge = schema(json!({"slug": "badge", "kind": "block", "fields": [
            {"name": "n", "type": "number"}
        ]}));
        assert_eq!(cta.block_refs(), ["badge"]);
        let all = [cta.clone(), badge.clone()];
        let find = |slug: &str| all.iter().find(|s| s.slug == slug);
        let (expanded, placed) = pages.expand_placed(find).unwrap();
        assert_eq!(
            placed,
            [
                ("body.cta.more".to_owned(), "badge".to_owned()),
                ("body".to_owned(), "cta".to_owned()),
                ("body.quote.tags".to_owned(), "badge".to_owned())
            ]
        );
        assert!(expanded.block_refs().is_empty());
        assert_eq!(expanded.check(), Ok(()));
        let placed_cta = expanded.data()[0].kind.block("cta").unwrap();
        assert_eq!(
            placed_cta.fields[2].admin.condition.as_ref().unwrap().field,
            "body.kind"
        );
        assert!(placed_cta.fields[3].kind.block("badge").is_some());
        // A loop through rich text is still a loop.
        let looped = schema(json!({"slug": "badge", "kind": "block", "fields": [
            {"name": "back", "type": "richText", "blocks": [{"blockRef": "cta"}]}
        ]}));
        let with_loop = [cta.clone(), looped];
        let find = |slug: &str| with_loop.iter().find(|s| s.slug == slug);
        assert!(
            pages
                .expand(find)
                .unwrap_err()
                .to_string()
                .contains("in a loop: cta → badge → cta")
        );

        for (field, message) in [
            (
                json!({"name": "b", "type": "richText", "features": ["bold", "bold"]}),
                "field `b`: features lists `bold` twice",
            ),
            // Settings the feature list leaves no way to use.
            (
                json!({"name": "b", "type": "richText", "features": ["bold"], "blocks": [
                    {"slug": "q", "fields": []}
                ]}),
                "field `b`: blocks needs `block` in features, or no features list",
            ),
            (
                json!({"name": "b", "type": "richText", "features": ["bold"], "relationTo": ["posts"]}),
                "field `b`: relationTo needs `link`, `relationship` or `upload` in features, or no features list",
            ),
            (
                json!({"name": "b", "type": "richText", "relationTo": ["Posts"]}),
                "field `b`: relationTo `Posts` isn't a valid collection slug",
            ),
            (
                json!({"name": "b", "type": "richText", "relationTo": ["posts", "posts"]}),
                "field `b`: relationTo lists `posts` twice",
            ),
            (
                json!({"name": "b", "type": "richText", "blocks": [
                    {"slug": "q", "fields": []}, {"slug": "q", "fields": []}
                ]}),
                "field `b`: block `q` is defined more than once",
            ),
            (
                json!({"name": "b", "type": "richText", "blocks": [
                    {"slug": "q", "fields": [{"name": "t", "type": "text", "unique": true}]}
                ]}),
                "field `t`: unique, filterable and slug fields must be at the top level",
            ),
            (
                json!({"name": "b", "type": "richText", "unique": true}),
                "field `b`: richText fields can't be unique or filterable",
            ),
            (
                json!({"name": "b", "type": "richText", "virtual": "x.y"}),
                "field `b`: richText fields can't be virtual; a virtual field holds one value",
            ),
            (
                json!({"name": "b", "type": "richText", "default": {"type": "doc", "content": [{"type": "video"}]}}),
                "field `b`: default: unknown node type `video`",
            ),
            (
                json!({"name": "b", "type": "richText", "admin": {"condition": {"field": "t", "equals": 1}}}),
                "field `b`: admin.condition refers to `t`, which isn't a field",
            ),
        ] {
            let s = schema(json!({"slug": "p", "fields": [field]}));
            assert_eq!(s.check().unwrap_err().to_string(), message);
        }
        // A condition on rich text can only ask whether it has a value, and a field outside
        // can't reach into its block nodes.
        let conditioned = |test: Value, on: &str| {
            let mut condition = json!({ "field": on });
            condition
                .as_object_mut()
                .unwrap()
                .extend(test.as_object().unwrap().clone());
            schema(json!({"slug": "p", "fields": [
                {"name": "b", "type": "richText", "blocks": [
                    {"slug": "q", "fields": [{"name": "t", "type": "text"}]}
                ]},
                {"name": "x", "type": "text", "admin": {"condition": condition}}
            ]}))
            .check()
            .map_err(|e| e.to_string())
        };
        assert_eq!(conditioned(json!({"exists": true}), "b"), Ok(()));
        assert_eq!(
            conditioned(json!({"equals": 1}), "b"),
            Err("field `x`: admin.condition on the richText `b` can only test exists".into())
        );
        assert_eq!(
            conditioned(json!({"exists": true}), "b.t"),
            Err("field `x`: admin.condition can't reach into the list `b` from outside it".into())
        );
        assert!(
            explain_parse_error(
                &json!({"fields": [{"name": "b", "type": "richText", "features": ["blink"]}]}),
                &serde_json::from_value::<CollectionSchema>(
                    json!({"slug": "p", "fields": [{"name": "b", "type": "richText", "features": ["blink"]}]})
                )
                .unwrap_err()
            )
            .starts_with("field `b`: unknown variant `blink`")
        );
    }

    #[test]
    fn rich_text_upload_nodes_parse_and_check() {
        let pages = schema(json!({"slug": "pages", "fields": [
            {"name": "body", "type": "richText", "features": ["bold", "upload"],
             "relationTo": ["media", "docs"],
             "upload": {"collections": {
                "media": {"fields": [
                    {"name": "caption", "type": "text", "required": true},
                    {"name": "credit", "type": "relationship", "relationTo": "authors"},
                    {"name": "more", "type": "upload", "relationTo": "docs"}
                ]},
                "docs": {}
             }}}
        ]}));
        assert_eq!(pages.check(), Ok(()));
        let compact = pages.to_compact_json();
        assert_eq!(schema(compact.clone()), pages);
        assert_eq!(pages.reject_unknown_options(&compact), Ok(()));
        assert_eq!(
            compact["fields"][0]["upload"]["collections"]["media"]["fields"][0],
            json!({"name": "caption", "type": "text", "required": true})
        );
        // Node fields' links are targets, and their upload fields upload links.
        assert_eq!(pages.relation_targets(), ["authors", "docs", "media"]);
        let links: Vec<String> = pages.upload_links().into_iter().map(|(p, _)| p).collect();
        assert_eq!(links, ["body", "body.@media.more"]);

        // Every collection upload nodes name must hold files, and stay holding them.
        let media = schema(json!({"slug": "media", "upload": true, "fields": []}));
        let docs = schema(json!({"slug": "docs", "upload": true, "fields": []}));
        let plain = schema(json!({"slug": "docs", "fields": []}));
        let world = [media.clone(), docs.clone()];
        assert_eq!(
            pages.check_link_targets(|s: &str| world.iter().find(|c| c.slug == s)),
            Ok(())
        );
        let world = [media.clone(), plain.clone()];
        assert_eq!(
            pages
                .check_link_targets(|s: &str| world.iter().find(|c| c.slug == s))
                .unwrap_err()
                .to_string(),
            SchemaError::At {
                path: "fields.body.upload.collections".into(),
                message: "`docs` doesn't hold files; upload nodes link only to collections with upload on"
                    .into(),
            }
            .to_string()
        );
        assert!(
            check_upload_referrers(&plain, [&pages])
                .unwrap_err()
                .to_string()
                .contains("pages.body, pages.body.@media.more")
        );

        let field = |upload: Value| json!({"name": "b", "type": "richText", "relationTo": ["media"], "upload": upload});
        let node = |fields: Value| field(json!({"collections": {"media": {"fields": fields}}}));
        for (f, message) in [
            (
                field(json!({"collections": {"posts": {}}})),
                "field `b`: upload.collections names `posts`, which relationTo doesn't list",
            ),
            (
                field(json!({"collections": {}})),
                "field `b`: upload.collections needs at least one collection",
            ),
            (
                json!({"name": "b", "type": "richText", "features": ["bold", "link"],
                    "relationTo": ["media"], "upload": {"collections": {"media": {}}}}),
                "field `b`: upload needs `upload` in features, or no features list",
            ),
            (
                node(json!([{"name": "Bad name", "type": "text"}])),
                "field name `Bad name` must start with a letter and use only letters, digits and underscores (64 at most)",
            ),
            (
                node(json!([{"name": "t", "type": "text", "unique": true}])),
                "field `t`: unique, filterable and slug fields must be at the top level",
            ),
            (
                node(json!([{"name": "t", "type": "text", "default": 3}])),
                "field `t`: default: expected text",
            ),
            // Checked as a block node's fields are: a condition sees its own node's type,
            // and a virtual field sits in a list.
            (
                node(json!([{"name": "g", "type": "group", "fields": [
                    {"name": "t", "type": "text", "admin": {"condition": {"field": "x", "exists": true}}}
                ]}])),
                "field `t`: admin.condition refers to `x`, which isn't a field",
            ),
            (
                json!({"name": "b", "type": "richText", "relationTo": ["media"],
                "blocks": [{"slug": "quote", "fields": [{"name": "q", "type": "text"}]}],
                "upload": {"collections": {"media": {"fields": [
                    {"name": "t", "type": "text", "admin": {"condition": {"field": "b.q", "exists": true}}}
                ]}}}}),
                "field `t`: admin.condition refers to `b.q`, which isn't a field",
            ),
            (
                node(
                    json!([{"type": "row", "fields": [{"name": "t", "type": "text", "label": " "}]},
                    {"type": "collapsible", "fields": []}]),
                ),
                "field `fields.0.upload.collections.media.fields.1`: collapsible fields need a label",
            ),
            (
                node(json!([{"name": "t", "type": "text", "virtual": "x.y"}])),
                "field `t`: virtual fields can't be inside a list yet",
            ),
        ] {
            let s = schema(json!({"slug": "p", "fields": [f]}));
            assert_eq!(s.check().unwrap_err().to_string(), message);
        }
        // What block nodes' fields hold, upload nodes' do: field rules, conditions on their
        // own node's fields, layout fields, and shared blocks.
        let rich = schema(json!({"slug": "p", "fields": [node(json!([
            {"name": "caption", "type": "text", "access": {"read": {"roles": ["editor"]}}},
            {"type": "row", "fields": [
                {"name": "credit", "type": "text", "admin": {"condition": {"field": "b.caption", "exists": true}}}
            ]},
            {"name": "layout", "type": "blocks", "blocks": [{"blockRef": "cta"}]}
        ]))]}));
        assert_eq!(rich.check(), Ok(()));
        assert_eq!(rich.block_refs(), ["cta"]);
        let cta = schema(json!({"slug": "cta", "kind": "block", "fields": [
            {"name": "label", "type": "text", "admin": {"condition": {"field": "style", "exists": true}}},
            {"name": "style", "type": "text"}
        ]}));
        let (expanded, placed) = rich
            .expand_placed(|s: &str| (s == "cta").then(|| cta.clone()))
            .unwrap();
        assert_eq!(placed, [("b.@media.layout".to_owned(), "cta".to_owned())]);
        let data = expanded.data();
        let fields = &data[0].kind.node_type(true, "@media").unwrap();
        // The row dissolves; the shared block is in place, its condition named from the top.
        assert_eq!(
            fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            ["caption", "credit", "layout"]
        );
        let label = &fields[2].kind.block("cta").unwrap().fields[0];
        assert_eq!(
            label.admin.condition.as_ref().unwrap().field,
            "b.layout.style"
        );
        // Unknown options are named, inside the nodes' fields too.
        for (raw, option) in [
            (
                field(json!({"collections": {"media": {}}, "extra": 1})),
                None,
            ),
            (
                field(json!({"collections": {"media": {"fieldz": []}}})),
                None,
            ),
            (
                node(json!([{"name": "t", "type": "text", "maxLenght": 3}])),
                Some("maxLenght"),
            ),
        ] {
            let raw = json!({"slug": "p", "fields": [raw]});
            match option {
                None => assert!(serde_json::from_value::<CollectionSchema>(raw).is_err()),
                Some(option) => {
                    let parsed = schema(raw.clone());
                    assert_eq!(
                        parsed
                            .reject_unknown_options(&raw)
                            .map_err(SchemaError::into_unlocated),
                        Err(SchemaError::UnknownOption {
                            field: "t".into(),
                            option: option.into()
                        })
                    );
                }
            }
        }
    }

    #[test]
    fn shared_blocks_check_and_expand() {
        let cta = schema(json!({"slug": "cta", "kind": "block", "fields": [
            {"name": "label", "type": "text", "required": true}
        ]}));
        assert_eq!(cta.check(), Ok(()));
        let pages = schema(json!({"slug": "pages", "fields": [
            {"name": "layout", "type": "blocks", "blocks": [
                {"blockRef": "cta"}, {"slug": "quote", "fields": [{"name": "text", "type": "text"}]}
            ]},
            {"type": "tabs", "tabs": [{"label": "More", "fields": [
                {"name": "more", "type": "blocks", "blocks": [{"blockRef": "cta"}, {"blockRef": "hero"}]}
            ]}]}
        ]}));
        assert_eq!(pages.block_refs(), ["cta", "hero"]);
        // The reference survives a round trip.
        assert_eq!(
            pages.to_compact_json()["fields"][0]["blocks"][0],
            json!({"blockRef": "cta"})
        );
        let lookup = |slug: &str| (slug == "cta").then(|| cta.clone());
        assert_eq!(
            pages.expand(lookup).unwrap_err().to_string(),
            "field `more`: blockRef `hero` doesn't match a shared block"
        );
        let hero = schema(json!({"slug": "hero", "kind": "block", "fields": []}));
        let posts = schema(json!({"slug": "posts", "fields": []}));
        let found = |slug: &str| match slug {
            "cta" => Some(cta.clone()),
            "hero" => Some(hero.clone()),
            _ => Some(posts.clone()),
        };
        let (expanded, placed) = pages.expand_placed(found).unwrap();
        let placed: Vec<(&str, &str)> = placed
            .iter()
            .map(|(p, s)| (p.as_str(), s.as_str()))
            .collect();
        assert_eq!(
            placed,
            [("layout", "cta"), ("more", "cta"), ("more", "hero")]
        );
        assert!(expanded.block_refs().is_empty());
        assert_eq!(expanded.check(), Ok(()));
        let layout = &expanded.data()[0].kind;
        assert!(layout.block("cta").unwrap().fields[0].required);
        assert!(layout.block("quote").is_some());
        // Only shared blocks can be named.
        let mut wrong = pages.clone();
        wrong.fields.truncate(1);
        if let FieldKind::Blocks { blocks, .. } = &mut wrong.fields[0].kind {
            blocks[0] = BlockSource::Ref("posts".into());
        }
        assert!(wrong.expand(found).is_err());
        // A reference and an inline block can't share a slug.
        let twice = schema(
            json!({"slug": "p", "fields": [{"name": "l", "type": "blocks", "blocks": [
                {"blockRef": "cta"}, {"slug": "cta", "fields": []}
            ]}]}),
        );
        assert!(twice.check().is_err());

        for (bad, message) in [
            (
                json!({"slug": "b", "kind": "block", "access": {"read": true}, "fields": []}),
                "access: a shared block has no documents, so it takes no access rules; put rules on its fields",
            ),
            (
                json!({"slug": "b", "kind": "block", "fields": [{"name": "id", "type": "text"}]}),
                "field name `id` is reserved",
            ),
            (
                json!({"slug": "b", "kind": "block", "fields": [{"name": "t", "type": "text", "unique": true}]}),
                "field `t`: unique, filterable and slug fields must be at the top level",
            ),
            (
                json!({"slug": "blocks", "kind": "block", "fields": []}),
                "collection slug `blocks` is reserved",
            ),
            (
                json!({"slug": "media", "upload": true, "fields": [{"name": "uploadEdits", "type": "json"}]}),
                "field name `uploadEdits` is reserved",
            ),
        ] {
            assert_eq!(schema(bad).check().unwrap_err().to_string(), message);
        }
        // Only an upload collection reads `uploadEdits` from a write.
        let plain = json!({"slug": "posts", "fields": [{"name": "uploadEdits", "type": "json"}]});
        assert_eq!(schema(plain).check(), Ok(()));
        let extra = json!({"slug": "p", "fields": [{"name": "l", "type": "blocks", "blocks": [
            {"blockRef": "cta", "slug": "x"}
        ]}]});
        assert_eq!(
            schema(extra.clone())
                .reject_unknown_options(&extra)
                .unwrap_err()
                .to_string(),
            "field `l`: unknown option `blocks.0.slug`"
        );
    }

    #[test]
    fn rejects_bad_slugs() {
        let long = "a".repeat(65);
        for slug in ["Posts", "1posts", "", "my-posts", long.as_str()] {
            let s = schema(json!({"slug": slug, "fields": []}));
            assert_eq!(
                s.check().map_err(SchemaError::into_unlocated),
                Err(SchemaError::InvalidSlug(slug.to_owned())),
                "{slug}"
            );
        }
    }

    #[test]
    fn rejects_reserved_slug() {
        let s = schema(json!({"slug": "admin", "fields": []}));
        assert_eq!(
            s.check().map_err(SchemaError::into_unlocated),
            Err(SchemaError::ReservedSlug("admin".into()))
        );
        // `/api/access` answers what the caller may do, for collections and globals alike.
        for kind in ["collection", "global"] {
            let s = schema(json!({"slug": "access", "kind": kind, "fields": []}));
            assert_eq!(
                s.check().map_err(SchemaError::into_unlocated),
                Err(SchemaError::ReservedSlug("access".into()))
            );
        }
    }

    #[test]
    fn reserved_field_names_only_apply_at_top_level() {
        let top = schema(json!({"slug": "posts", "fields": [{"name": "id", "type": "text"}]}));
        assert_eq!(
            top.check().map_err(SchemaError::into_unlocated),
            Err(SchemaError::ReservedFieldName("id".into()))
        );
        let nested = schema(json!({"slug": "posts", "fields": [
            {"name": "meta", "type": "group", "fields": [{"name": "id", "type": "text"}]}
        ]}));
        assert_eq!(nested.check(), Ok(()));
    }

    #[test]
    fn lock_documents_reads_every_form() {
        let lock = |extra: Value| {
            let mut v = json!({"slug": "posts", "fields": []});
            if !extra.is_null() {
                v["lockDocuments"] = extra;
            }
            schema(v).lock_seconds()
        };
        assert_eq!(lock(Value::Null), Some(300));
        assert_eq!(lock(json!(true)), Some(300));
        assert_eq!(lock(json!(false)), None);
        assert_eq!(lock(json!({"duration": 600})), Some(600));
    }

    #[test]
    fn a_global_takes_lock_documents() {
        let g = schema(json!({"slug": "site", "kind": "global", "fields": [],
            "lockDocuments": {"duration": 120}}));
        assert!(g.check().is_ok());
        assert_eq!(g.lock_seconds(), Some(120));
        assert_eq!(
            schema(json!({"slug": "site", "kind": "global", "fields": []})).lock_seconds(),
            Some(300)
        );
    }

    #[test]
    fn lock_documents_round_trips_compactly() {
        let at = |l: LockDocuments| {
            let mut s = schema(json!({"slug": "posts", "fields": []}));
            s.lock_documents = l;
            let v = serde_json::to_value(&s).unwrap();
            assert_eq!(schema(v.clone()), s);
            v.get("lockDocuments").cloned()
        };
        assert_eq!(at(LockDocuments::Default), None);
        assert_eq!(at(LockDocuments::Off), Some(json!(false)));
        assert_eq!(at(LockDocuments::For(600)), Some(json!({"duration": 600})));
        let input = json!({"slug": "posts", "fields": [], "lockDocuments": true});
        assert!(schema(input.clone()).reject_unknown_options(&input).is_ok());
        let input =
            json!({"slug": "posts", "fields": [], "lockDocuments": {"duration": 90, "x": 1}});
        assert_eq!(
            schema(input.clone())
                .reject_unknown_options(&input)
                .unwrap_err(),
            SchemaError::InvalidOption("lockDocuments: unknown option `x`".into())
                .at("lockDocuments.x")
        );
    }

    #[test]
    fn lock_documents_duration_bounds() {
        for n in [59, 86_401] {
            let s =
                schema(json!({"slug": "posts", "fields": [], "lockDocuments": {"duration": n}}));
            assert_eq!(
                s.check().unwrap_err().to_string(),
                "lockDocuments.duration: must be from 60 to 86400 seconds"
            );
        }
        for n in [60, 86_400] {
            let s =
                schema(json!({"slug": "posts", "fields": [], "lockDocuments": {"duration": n}}));
            assert_eq!(s.check(), Ok(()));
        }
    }

    #[test]
    fn users_folders_and_blocks_refuse_lock_documents() {
        for (slug, kind) in [
            ("users", "collection"),
            ("folders", "collection"),
            ("hero", "block"),
        ] {
            for lock in [json!(false), json!({"duration": 600})] {
                let s = schema(
                    json!({"slug": slug, "kind": kind, "fields": [], "lockDocuments": lock}),
                );
                assert_eq!(
                    s.check_as(true).unwrap_err(),
                    SchemaError::InvalidOption(
                        "lockDocuments: users, folders and shared blocks don't lock documents"
                            .into()
                    )
                    .at("lockDocuments"),
                    "{slug} {lock}"
                );
                assert_eq!(s.lock_seconds(), None);
            }
        }
    }

    #[test]
    fn a_missing_or_odd_duration_is_refused_at_the_duration() {
        for lock in [
            json!({}),
            json!({"duration": "5"}),
            json!({"duration": 99999999999u64}),
        ] {
            let s = schema(json!({"slug": "posts", "fields": [], "lockDocuments": lock}));
            assert_eq!(
                s.check().unwrap_err(),
                SchemaError::InvalidOption(
                    "lockDocuments.duration: must be from 60 to 86400 seconds".into()
                )
                .at("lockDocuments.duration"),
                "{lock}"
            );
        }
    }

    #[test]
    fn published_at_is_reserved_with_drafts() {
        // Only documents with drafts report a publish time beside their fields.
        let fields = json!([{"name": "publishedAt", "type": "date"}]);
        let plain = schema(json!({"slug": "posts", "fields": fields}));
        assert_eq!(plain.check(), Ok(()));
        let drafts =
            schema(json!({"slug": "posts", "versions": {"drafts": true}, "fields": fields}));
        assert_eq!(
            drafts.check().map_err(SchemaError::into_unlocated),
            Err(SchemaError::ReservedFieldName("publishedAt".into()))
        );
        let nested = schema(
            json!({"slug": "posts", "versions": {"drafts": true}, "fields": [
                {"name": "meta", "type": "group", "fields": fields}
            ]}),
        );
        assert_eq!(nested.check(), Ok(()));
    }

    #[test]
    fn rejects_bad_and_duplicate_field_names() {
        let bad =
            schema(json!({"slug": "posts", "fields": [{"name": "my-title", "type": "text"}]}));
        assert_eq!(
            bad.check().map_err(SchemaError::into_unlocated),
            Err(SchemaError::InvalidFieldName("my-title".into()))
        );
        let dup = schema(json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text"}, {"name": "title", "type": "textarea"}
        ]}));
        assert_eq!(
            dup.check().map_err(SchemaError::into_unlocated),
            Err(SchemaError::DuplicateField("title".into()))
        );
    }

    #[test]
    fn rejects_unknown_options() {
        let input = json!({"slug": "posts", "fields": [
            {"name": "seo", "type": "group", "fields": [{"name": "t", "type": "text", "maxLenght": 3}]}
        ]});
        let s = schema(input.clone());
        assert_eq!(
            s.reject_unknown_options(&input)
                .map_err(SchemaError::into_unlocated),
            Err(SchemaError::UnknownOption {
                field: "t".into(),
                option: "maxLenght".into()
            })
        );
        let top = json!({"slug": "posts", "lables": {}, "fields": []});
        assert_eq!(
            schema(top.clone())
                .reject_unknown_options(&top)
                .map_err(SchemaError::into_unlocated),
            Err(SchemaError::UnknownOption {
                field: String::new(),
                option: "lables".into()
            })
        );
        let fine =
            json!({"slug": "posts", "fields": [{"name": "t", "type": "text", "maxLength": 3}]});
        assert_eq!(schema(fine.clone()).reject_unknown_options(&fine), Ok(()));
    }

    #[test]
    fn rejects_inconsistent_field_options() {
        let cases = [
            (
                json!({"name": "t", "type": "text", "minLength": 5, "maxLength": 2}),
                "minLength is greater than maxLength",
            ),
            (
                json!({"name": "n", "type": "number", "min": 10, "max": 1}),
                "min is greater than max",
            ),
            (
                json!({"name": "s", "type": "select", "options": []}),
                "select needs at least one option",
            ),
            (
                json!({"name": "a", "type": "array", "fields": [], "minRows": 3, "maxRows": 1}),
                "minRows is greater than maxRows",
            ),
            (
                json!({"name": "n", "type": "number", "default": "ten"}),
                "default: expected a number",
            ),
        ];
        for (field, message) in cases {
            let name = field["name"].as_str().unwrap().to_owned();
            let s = schema(json!({"slug": "posts", "fields": [field]}));
            assert_eq!(
                s.check().map_err(SchemaError::into_unlocated),
                Err(SchemaError::InvalidField {
                    field: name,
                    message: message.into()
                })
            );
        }
    }

    #[test]
    fn parses_slug_relationship_and_index_flags() {
        let input = json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text", "filterable": true},
            {"name": "slug", "type": "slug", "from": "title"},
            {"name": "author", "type": "relationship", "relationTo": "authors"},
            {"name": "related", "type": "relationship", "relationTo": "posts", "hasMany": true},
            {"name": "meta", "type": "group", "fields": [
                {"name": "editor", "type": "relationship", "relationTo": "authors"}
            ]}
        ]});
        let s = schema(input.clone());
        assert_eq!(s.check(), Ok(()));
        assert_eq!(s.reject_unknown_options(&input), Ok(()));
        assert!(s.fields[0].filterable);
        assert!(s.fields[1].is_unique(), "slugs are always unique");
        assert_eq!(
            s.fields[2].kind,
            FieldKind::Relationship {
                relation_to: RelationTo::One("authors".into()),
                has_many: false,
                min_rows: None,
                max_rows: None,
                filter_options: None,
                max_depth: None,
            }
        );
        assert_eq!(s.relation_targets(), ["authors", "posts"]);
    }

    #[test]
    fn index_flags_need_a_top_level_scalar() {
        let cases = [
            (
                json!({"name": "data", "type": "json", "unique": true}),
                "json fields can't be unique or filterable",
            ),
            (
                json!({"name": "tags", "type": "select", "options": ["a"], "multiple": true, "filterable": true}),
                "select fields with multiple values can't be unique or filterable",
            ),
        ];
        for (field, message) in cases {
            let name = field["name"].as_str().unwrap().to_owned();
            let s = schema(json!({"slug": "posts", "fields": [field]}));
            assert_eq!(
                s.check().map_err(SchemaError::into_unlocated),
                Err(SchemaError::InvalidField {
                    field: name,
                    message: message.into()
                })
            );
        }
        let nested = schema(json!({"slug": "posts", "fields": [
            {"name": "seo", "type": "group", "fields": [{"name": "t", "type": "text", "unique": true}]}
        ]}));
        assert_eq!(
            nested.check().map_err(SchemaError::into_unlocated),
            Err(SchemaError::InvalidField {
                field: "t".into(),
                message: "unique, filterable and slug fields must be at the top level".into(),
            })
        );
    }

    #[test]
    fn slug_and_relationship_options_are_checked() {
        let bad_from = schema(
            json!({"slug": "posts", "fields": [{"name": "slug", "type": "slug", "from": "nope"}]}),
        );
        assert_eq!(
            bad_from.check().map_err(SchemaError::into_unlocated),
            Err(SchemaError::InvalidField {
                field: "slug".into(),
                message: "from must name a top-level text field, not `nope`".into(),
            })
        );
        let bad_target = schema(json!({"slug": "posts", "fields": [
            {"name": "author", "type": "relationship", "relationTo": "Authors!"}
        ]}));
        assert_eq!(
            bad_target.check().map_err(SchemaError::into_unlocated),
            Err(SchemaError::InvalidField {
                field: "author".into(),
                message: "relationTo `Authors!` isn't a valid collection slug".into(),
            })
        );
    }
    #[test]
    fn admin_options_round_trip_and_are_checked() {
        let input = json!({"slug": "posts", "fields": [
            {"name": "kind", "type": "select", "options": ["article", "video"]},
            {"name": "videoUrl", "type": "url", "admin": {
                "description": "Paste the YouTube link",
                "position": "sidebar",
                "width": "50%",
                "condition": {"field": "kind", "equals": "video"}
            }}
        ]});
        let s = schema(input.clone());
        assert_eq!(s.check(), Ok(()));
        assert_eq!(s.reject_unknown_options(&input), Ok(()));
        let admin = &s.fields[1].admin;
        assert_eq!(admin.position, Position::Sidebar);
        assert_eq!(
            admin.condition,
            Some(Condition {
                field: "kind".into(),
                test: ConditionTest::Equals(json!("video"))
            })
        );
        assert_eq!(s.fields[0].admin, Admin::default(), "admin is optional");

        let typo = json!({"slug": "posts", "fields": [{"name": "t", "type": "text", "admin": {"descripton": "x"}}]});
        assert_eq!(
            schema(typo.clone())
                .reject_unknown_options(&typo)
                .map_err(SchemaError::into_unlocated),
            Err(SchemaError::UnknownOption {
                field: "t".into(),
                option: "admin.descripton".into()
            })
        );

        let dangling = schema(json!({"slug": "posts", "fields": [
            {"name": "t", "type": "text", "admin": {"condition": {"field": "nope", "exists": true}}}
        ]}));
        assert_eq!(
            dangling.check().map_err(SchemaError::into_unlocated),
            Err(SchemaError::InvalidField {
                field: "t".into(),
                message: "admin.condition refers to `nope`, which isn't a field".into()
            })
        );
        let bad_width = schema(json!({"slug": "posts", "fields": [
            {"name": "t", "type": "text", "admin": {"width": "half"}}
        ]}));
        assert_eq!(
            bad_width.check().map_err(SchemaError::into_unlocated),
            Err(SchemaError::InvalidField {
                field: "t".into(),
                message: "admin.width must be a size like 50% or 240px".into()
            })
        );
    }
    #[test]
    fn labelled_options_radio_checkbox_and_code_parse() {
        let input = json!({"slug": "posts", "fields": [
            {"name": "stage", "type": "select", "options": ["draft", {"label": "Ready to go", "value": "ready"}]},
            {"name": "size", "type": "radio", "options": [{"label": "Small", "value": "s"}, {"label": "Large", "value": "l"}]},
            {"name": "featured", "type": "checkbox"},
            {"name": "snippet", "type": "code", "language": "rust"},
            {"name": "intro", "type": "textarea", "minLength": 10}
        ]});
        let s = schema(input.clone());
        assert_eq!(s.check(), Ok(()));
        assert_eq!(
            s.fields[2].kind,
            FieldKind::Boolean,
            "checkbox is stored as boolean"
        );
        assert_eq!(
            s.fields[3].kind,
            FieldKind::Code {
                language: Some("rust".into())
            }
        );
        let FieldKind::Select { options, .. } = &s.fields[0].kind else {
            panic!()
        };
        assert_eq!(
            options.iter().map(SelectOption::value).collect::<Vec<_>>(),
            ["draft", "ready"]
        );

        let dup = schema(
            json!({"slug": "posts", "fields": [{"name": "r", "type": "radio", "options": ["a", {"label": "A", "value": "a"}]}]}),
        );
        assert_eq!(
            dup.check().map_err(SchemaError::into_unlocated),
            Err(SchemaError::InvalidField {
                field: "r".into(),
                message: "option values must be unique; `a` appears twice".into()
            })
        );
    }
    #[test]
    fn has_many_fields_cant_be_indexed() {
        let s = schema(
            json!({"slug": "posts", "fields": [{"name": "tags", "type": "text", "hasMany": true, "filterable": true}]}),
        );
        assert_eq!(
            s.check().map_err(SchemaError::into_unlocated),
            Err(SchemaError::InvalidField {
                field: "tags".into(),
                message: "text fields with multiple values can't be unique or filterable".into()
            })
        );
    }

    #[test]
    fn stray_keys_in_conditions_and_options_are_rejected() {
        let cases = [
            (
                json!({"name": "t", "type": "text", "admin": {"condition": {"field": "t", "equals": "a", "bogus": 1}}}),
                "admin.condition.bogus",
            ),
            (
                json!({"name": "t", "type": "text", "admin": {"condition": {"field": "t", "equals": "a", "in": ["b"]}}}),
                "admin.condition.in",
            ),
            (
                json!({"name": "c", "type": "select", "options": [{"label": "A", "value": "a", "color": "red"}]}),
                "options.0.color",
            ),
        ];
        for (field, option) in cases {
            let name = field["name"].as_str().unwrap().to_owned();
            let input = json!({"slug": "posts", "fields": [field]});
            assert_eq!(
                schema(input.clone())
                    .reject_unknown_options(&input)
                    .map_err(SchemaError::into_unlocated),
                Err(SchemaError::UnknownOption {
                    field: name,
                    option: option.into()
                })
            );
        }
    }

    #[test]
    fn row_limits_need_has_many_and_must_be_ordered() {
        for (field, message) in [
            (
                json!({"name": "t", "type": "text", "hasMany": true, "minRows": 3, "maxRows": 1}),
                "minRows is greater than maxRows",
            ),
            (
                json!({"name": "t", "type": "number", "minRows": 2}),
                "minRows and maxRows only apply with hasMany",
            ),
            (
                json!({"name": "t", "type": "relationship", "relationTo": "posts", "maxRows": 2}),
                "minRows and maxRows only apply with hasMany",
            ),
            (
                json!({"name": "t", "type": "relationship", "relationTo": ["posts", "pages"],
                       "hasMany": true, "minRows": 3, "maxRows": 2}),
                "minRows is greater than maxRows",
            ),
        ] {
            let s = schema(json!({"slug": "posts", "fields": [field]}));
            assert_eq!(
                s.check().map_err(SchemaError::into_unlocated),
                Err(SchemaError::InvalidField {
                    field: "t".into(),
                    message: message.into()
                })
            );
        }
        let slug_from_list = schema(json!({"slug": "posts", "fields": [
            {"name": "tags", "type": "text", "hasMany": true},
            {"name": "slug", "type": "slug", "from": "tags"}
        ]}));
        assert_eq!(
            slug_from_list.check().map_err(SchemaError::into_unlocated),
            Err(SchemaError::InvalidField {
                field: "slug".into(),
                message: "from must name a top-level text field, not `tags`".into()
            })
        );
    }
    fn layout_schema() -> Value {
        json!({"slug": "posts", "fields": [
            {"type": "row", "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug", "from": "title"}
            ]},
            {"type": "tabs", "tabs": [
                {"label": "Content", "fields": [{"name": "body", "type": "textarea"}]},
                {"name": "meta", "label": "Meta", "fields": [
                    {"type": "collapsible", "label": "SEO", "fields": [{"name": "title", "type": "text"}]}
                ]}
            ]}
        ]})
    }

    #[test]
    fn layout_dissolves_into_the_data_shape() {
        let input = layout_schema();
        let s = schema(input.clone());
        assert_eq!(s.check(), Ok(()));
        assert_eq!(s.reject_unknown_options(&input), Ok(()));
        let data: Vec<(String, &'static str)> = data_fields(&s.fields)
            .iter()
            .map(|f| (f.name.clone(), f.kind.name()))
            .collect();
        assert_eq!(
            data,
            [
                ("title".into(), "text"),
                ("slug".into(), "slug"),
                ("body".into(), "textarea"),
                ("meta".into(), "group")
            ]
        );
        let meta = &data_fields(&s.fields)[3];
        let FieldKind::Group { fields } = &meta.kind else {
            panic!()
        };
        assert_eq!(
            fields[0].name, "title",
            "named tabs nest their fields; collapsibles inside them dissolve"
        );
    }

    #[test]
    fn layout_rules_are_checked() {
        let cases = [
            (
                json!([{"type": "row", "name": "r", "fields": []}]),
                "fields.0",
                "row fields don't take a name",
            ),
            (
                json!([{"type": "row", "required": true, "fields": []}]),
                "fields.0",
                "row fields can't be required, unique, filterable or have a default",
            ),
            (
                json!([{"type": "tabs", "tabs": []}]),
                "fields.0",
                "tabs needs at least one tab",
            ),
            (
                json!([{"type": "tabs", "tabs": [{"label": "", "fields": []}]}]),
                "fields.0",
                "every tab needs a label",
            ),
            (
                json!([{"type": "row", "label": "R", "fields": []}]),
                "fields.0",
                "row fields don't take a label",
            ),
            (
                json!([{"type": "tabs", "label": "T", "tabs": [{"label": "A", "fields": []}]}]),
                "fields.0",
                "tabs fields don't take a label",
            ),
            (
                json!([{"name": "seo", "type": "group", "fields": [
                    {"name": "title", "type": "text"},
                    {"type": "collapsible", "label": "More", "fields": [
                        {"type": "row", "name": "oops", "fields": []}
                    ]}
                ]}]),
                "fields.0.fields.1.fields.0",
                "row fields don't take a name",
            ),
            (
                json!([{"type": "tabs", "tabs": [{"label": "A", "fields": [
                    {"type": "row", "unique": true, "fields": []}
                ]}]}]),
                "fields.0.tabs.0.fields.0",
                "row fields can't be required, unique, filterable or have a default",
            ),
        ];
        for (fields, field, message) in cases {
            let s = schema(json!({"slug": "posts", "fields": fields}));
            assert_eq!(
                s.check().map_err(SchemaError::into_unlocated),
                Err(SchemaError::InvalidField {
                    field: field.into(),
                    message: message.into()
                }),
                "{message}"
            );
        }
        let clash = schema(json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text"},
            {"type": "row", "fields": [{"name": "title", "type": "text"}]}
        ]}));
        assert_eq!(
            clash.check().map_err(SchemaError::into_unlocated),
            Err(SchemaError::DuplicateField("title".into()))
        );
        let same_name_in_named_tabs = schema(
            json!({"slug": "posts", "fields": [{"type": "tabs", "tabs": [
                {"name": "a", "label": "A", "fields": [{"name": "title", "type": "text"}]},
                {"name": "b", "label": "B", "fields": [{"name": "title", "type": "text"}]}
            ]}]}),
        );
        assert_eq!(same_name_in_named_tabs.check(), Ok(()));
    }

    #[test]
    fn unknown_keys_inside_layout_are_rejected() {
        let cases = [
            (
                json!({"type": "row", "fields": [{"name": "t", "type": "text", "maxLenght": 3}]}),
                "t",
                "maxLenght",
            ),
            (
                json!({"type": "tabs", "tabs": [{"label": "A", "fields": [], "icon": "x"}]}),
                "fields.0",
                "tabs.0.icon",
            ),
            (
                json!({"type": "tabs", "tabs": [{"label": "A", "fields": [{"name": "t", "type": "text", "bogus": 1}]}]}),
                "t",
                "bogus",
            ),
        ];
        for (field, name, option) in cases {
            let input = json!({"slug": "posts", "fields": [field]});
            assert_eq!(
                schema(input.clone())
                    .reject_unknown_options(&input)
                    .map_err(SchemaError::into_unlocated),
                Err(SchemaError::UnknownOption {
                    field: name.into(),
                    option: option.into()
                })
            );
        }
    }

    #[test]
    fn admin_options_on_layout_fields_are_checked() {
        for (field, message) in [
            (
                json!({"type": "row", "admin": {"condition": {"field": "nope", "equals": 1}}, "fields": []}),
                "admin.condition refers to `nope`, which isn't a field",
            ),
            (
                json!({"type": "collapsible", "label": "C", "admin": {"width": "banana"}, "fields": []}),
                "admin.width must be a size like 50% or 240px",
            ),
        ] {
            let s = schema(json!({"slug": "posts", "fields": [field]}));
            assert_eq!(
                s.check().map_err(SchemaError::into_unlocated),
                Err(SchemaError::InvalidField {
                    field: "fields.0".into(),
                    message: message.into()
                })
            );
        }
        let ok = schema(json!({"slug": "posts", "fields": [
            {"name": "kind", "type": "text"},
            {"type": "row", "admin": {"condition": {"field": "kind", "equals": "video"}}, "fields": []}
        ]}));
        assert_eq!(ok.check(), Ok(()));
    }
    #[test]
    fn polymorphic_relationships_parse_and_are_checked() {
        let s = schema(json!({"slug": "menus", "fields": [
            {"name": "link", "type": "relationship", "relationTo": ["posts", "pages"]},
            {"name": "author", "type": "relationship", "relationTo": "authors"}
        ]}));
        assert_eq!(s.check(), Ok(()));
        assert_eq!(s.relation_targets(), ["authors", "pages", "posts"]);
        let FieldKind::Relationship { relation_to, .. } = &s.fields[0].kind else {
            panic!()
        };
        assert!(
            relation_to.is_polymorphic()
                && relation_to.allows("pages")
                && !relation_to.allows("authors")
        );

        for (rel, message) in [
            (json!([]), "relationTo needs at least one collection"),
            (json!(["posts", "posts"]), "relationTo lists `posts` twice"),
        ] {
            let bad = schema(
                json!({"slug": "menus", "fields": [{"name": "link", "type": "relationship", "relationTo": rel}]}),
            );
            assert_eq!(
                bad.check().map_err(SchemaError::into_unlocated),
                Err(SchemaError::InvalidField {
                    field: "link".into(),
                    message: message.into()
                })
            );
        }
        let indexed = schema(json!({"slug": "menus", "fields": [
            {"name": "link", "type": "relationship", "relationTo": ["posts", "pages"], "filterable": true}
        ]}));
        assert_eq!(
            indexed.check().map_err(SchemaError::into_unlocated),
            Err(SchemaError::InvalidField {
                field: "link".into(),
                message: "relationship fields with several targets can't be unique or filterable"
                    .into()
            })
        );
    }

    fn check_err(fields: Value) -> String {
        match schema(json!({"slug": "posts", "fields": fields})).check() {
            Err(e) => e.to_string(),
            Ok(()) => "ok".into(),
        }
    }

    #[test]
    fn option_shape_errors_name_the_field() {
        let message =
            "field `kind`: each option must be text, or {\"label\": \"…\", \"value\": \"…\"}";
        for options in [
            json!([1]),
            json!([{"value": "a"}]),
            json!([{"label": "A", "value": 2}]),
        ] {
            let raw = json!({"slug": "posts", "fields": [
                {"name": "title", "type": "text"},
                {"name": "seo", "type": "group", "fields": [{"name": "kind", "type": "select", "options": options}]}
            ]});
            let e = CollectionSchema::deserialize(&raw).unwrap_err();
            assert_eq!(
                explain_parse_error(&raw, &e),
                message.replace("`kind`", "`seo.kind`")
            );
        }
        let raw = json!({"slug": "posts", "fields": [
            {"type": "row", "fields": [{"name": "kind", "type": "radio", "options": [true]}]}
        ]});
        let e = CollectionSchema::deserialize(&raw).unwrap_err();
        assert_eq!(explain_parse_error(&raw, &e), message);
        let raw = json!({"slug": "posts", "fields": [{"name": "x", "type": "bogus"}]});
        let e = CollectionSchema::deserialize(&raw).unwrap_err();
        assert!(explain_parse_error(&raw, &e).starts_with("field `x`: unknown variant `bogus`"));
        let raw = json!({"slug": "posts", "fields": [{"type": "row", "fields": "nope"}]});
        let e = CollectionSchema::deserialize(&raw).unwrap_err();
        assert!(explain_parse_error(&raw, &e).starts_with("field `fields.0`: "));
    }

    #[test]
    fn admin_null_means_defaults() {
        let input =
            json!({"slug": "posts", "fields": [{"name": "t", "type": "text", "admin": null}]});
        let s = schema(input.clone());
        assert_eq!(s.fields[0].admin, Admin::default());
        assert_eq!(s.reject_unknown_options(&input), Ok(()));
    }

    #[test]
    fn width_must_be_a_real_size() {
        for (width, ok) in [
            ("50%", true),
            ("240px", true),
            ("33.3%", true),
            ("100%", true),
            ("half%", false),
            ("0px", false),
            ("150%", false),
            ("-5%", false),
            ("%", false),
            ("NaNpx", false),
            ("infpx", false),
            ("50.px", false),
            ("1e2px", false),
            ("+50%", false),
            (".5%", false),
            ("12.5px", true),
        ] {
            let result =
                check_err(json!([{"name": "t", "type": "text", "admin": {"width": width}}]));
            assert_eq!(result == "ok", ok, "{width}: {result}");
        }
    }

    #[test]
    fn conditions_cant_point_at_themselves_or_groups() {
        let cases = [
            (
                json!([{"name": "t", "type": "text", "admin": {"condition": {"field": "t", "exists": true}}}]),
                "field `t`: admin.condition can't depend on the field itself",
            ),
            (
                json!([{"name": "seo", "type": "group", "admin": {"condition": {"field": "seo.on", "equals": true}},
                        "fields": [{"name": "on", "type": "boolean"}]}]),
                "field `seo`: admin.condition can't depend on the field itself",
            ),
            (
                json!([{"name": "seo", "type": "group", "fields": [{"name": "on", "type": "boolean"}]},
                       {"name": "t", "type": "text", "admin": {"condition": {"field": "seo", "exists": true}}}]),
                "field `t`: admin.condition must point at a field with a value, not the group `seo`",
            ),
            (
                json!([{"name": "links", "type": "array", "fields": [{"name": "url", "type": "url"}]},
                       {"name": "t", "type": "text", "admin": {"condition": {"field": "links", "equals": 1}}}]),
                "field `t`: admin.condition on the array `links` can only test exists",
            ),
            (
                json!([{"type": "row", "admin": {"condition": {"field": "a", "exists": true}},
                        "fields": [{"name": "a", "type": "text"}]}]),
                "field `fields.0`: admin.condition can't depend on a field inside it",
            ),
            (
                json!([{"name": "links", "type": "array", "fields": [{"name": "url", "type": "url"}]},
                       {"name": "t", "type": "text", "admin": {"condition": {"field": "links.url", "exists": true}}}]),
                "field `t`: admin.condition can't reach into the list `links` from outside it",
            ),
        ];
        for (fields, message) in cases {
            assert_eq!(check_err(fields), message);
        }
        assert_eq!(
            check_err(json!([
                {"name": "links", "type": "array", "fields": [{"name": "url", "type": "url"}]},
                {"name": "t", "type": "text", "admin": {"condition": {"field": "links", "exists": true}}},
                {"name": "seo", "type": "group", "fields": [
                    {"name": "on", "type": "boolean"},
                    {"name": "title", "type": "text", "admin": {"condition": {"field": "seo.on", "equals": true}}}
                ]},
                {"name": "rows", "type": "array", "fields": [
                    {"name": "kind", "type": "text"},
                    {"name": "extra", "type": "text", "admin": {"condition": {"field": "rows.kind", "equals": "x"}}}
                ]}
            ])),
            "ok"
        );
    }

    #[test]
    fn data_fields_borrow_when_nothing_dissolves() {
        let plain = schema(json!({"slug": "posts", "fields": [
            {"name": "seo", "type": "group", "fields": [{"name": "title", "type": "text"}]}
        ]}));
        assert!(matches!(
            data_fields(&plain.fields),
            std::borrow::Cow::Borrowed(_)
        ));
        let nested_row = schema(json!({"slug": "posts", "fields": [
            {"name": "seo", "type": "group", "fields": [
                {"type": "row", "fields": [{"name": "title", "type": "text"}]}
            ]}
        ]}));
        let flat = data_fields(&nested_row.fields);
        assert!(matches!(flat, std::borrow::Cow::Owned(_)));
        assert!(matches!(data_fields(&flat), std::borrow::Cow::Borrowed(_)));
    }

    #[test]
    fn a_schemas_data_shape_is_worked_out_once() {
        let s = schema(json!({"slug": "posts", "fields": [
            {"type": "row", "fields": [{"name": "title", "type": "text"}]}
        ]}));
        assert!(std::ptr::eq(s.data(), s.data()));
        assert_eq!(s.data()[0].name, "title");
        assert_eq!(s, s.clone(), "the cache doesn't affect equality");
        let fresh = schema(json!({"slug": "posts", "fields": [
            {"type": "row", "fields": [{"name": "title", "type": "text"}]}
        ]}));
        assert_eq!(s, fresh);
    }

    #[test]
    fn compact_json_drops_defaults_and_round_trips() {
        let input = json!({"slug": "posts", "fields": [
            {"type": "row", "fields": [
                {"name": "title", "type": "text", "required": true, "maxLength": 80},
                {"name": "kind", "type": "select", "options": ["a", {"label": "B", "value": "b"}]}
            ]},
            {"name": "body", "type": "textarea", "admin": {"description": "Main text"}},
            {"name": "meta", "type": "json", "default": {"x": null, "y": false}}
        ]});
        let s = schema(input);
        let compact = s.to_compact_json();
        assert_eq!(
            compact,
            json!({"slug": "posts", "kind": "collection", "fields": [
                {"type": "row", "fields": [
                    {"name": "title", "type": "text", "required": true, "maxLength": 80},
                    {"name": "kind", "type": "select", "options": ["a", {"label": "B", "value": "b"}]}
                ]},
                {"name": "body", "type": "textarea", "admin": {"description": "Main text"}},
                {"name": "meta", "type": "json", "default": {"x": null, "y": false}}
            ]})
        );
        assert_eq!(schema(compact.clone()), s);
        assert_eq!(s.reject_unknown_options(&compact), Ok(()));
    }

    #[test]
    fn compact_json_keeps_a_preview_turned_off() {
        // `false` overrides the upload collection's own `displayPreview`, so it isn't the
        // default the compact form leaves out.
        let s = schema(json!({"slug": "posts", "fields": [
            {"name": "cover", "type": "upload", "relationTo": "media", "displayPreview": false}
        ]}));
        let compact = s.to_compact_json();
        assert_eq!(compact["fields"][0]["displayPreview"], json!(false));
        assert_eq!(schema(compact), s);
    }

    #[test]
    fn default_populate_is_checked_and_round_trips() {
        let input = json!({"slug": "authors", "defaultPopulate": {"name": true, "id": true},
                           "fields": [{"name": "name", "type": "text"}, {"name": "bio", "type": "textarea"}]});
        let s = schema(input.clone());
        assert_eq!(s.check(), Ok(()));
        assert_eq!(s.reject_unknown_options(&input), Ok(()));
        assert_eq!(
            s.to_compact_json()["defaultPopulate"],
            json!({"name": true, "id": true})
        );
        let bad = schema(json!({"slug": "authors", "defaultPopulate": {"nope": true},
                                "fields": [{"name": "name", "type": "text"}]}));
        assert_eq!(
            bad.check().unwrap_err().to_string(),
            "defaultPopulate[nope]: unknown field"
        );
        let plain = schema(json!({"slug": "authors", "fields": []}));
        assert!(plain.to_compact_json().get("defaultPopulate").is_none());
    }

    #[test]
    fn preview_templates_are_checked_and_filled() {
        let bp = json!([{"name": "mobile", "label": "Mobile", "width": 375, "height": 667}]);
        let with = |admin: Value| {
            json!({"slug": "posts", "admin": admin, "fields": [
                {"name": "title", "type": "text"},
                {"name": "slug", "type": "slug", "from": "title"},
                {"name": "n", "type": "number"}
            ]})
        };
        let input = with(
            json!({"preview": {"url": "/p/{slug}?c={collection}&l={locale}"},
                                "livePreview": {"url": "/{id}", "breakpoints": bp}}),
        );
        let posts = schema(input.clone());
        assert_eq!(posts.check(), Ok(()));
        assert_eq!(posts.reject_unknown_options(&input), Ok(()));
        // Admin is compared, or a change to it would save as no change.
        assert_ne!(posts, schema(with(json!({"preview": {"url": "/other"}}))));
        assert_eq!(posts, schema(input.clone()));

        let doc = |v: Value| v.as_object().unwrap().clone();
        let d = doc(json!({"slug": "a/b", "title": "T"}));
        let preview = &posts.admin.as_ref().unwrap().preview.as_ref().unwrap().url;
        assert_eq!(
            posts.preview_path(preview, "1", &d, None).as_deref(),
            Some("/p/a%2Fb?c=posts&l=")
        );
        assert_eq!(
            posts.preview_path("/{id}", "x y", &d, None).as_deref(),
            Some("/x%20y")
        );
        // No value, or a field this collection lacks (a server-wide default may name
        // one), gives no URL.
        assert_eq!(
            posts.preview_path(preview, "1", &doc(json!({})), None),
            None
        );
        assert_eq!(posts.preview_path("/{nope}", "1", &d, None), None);
        assert_eq!(
            posts.preview_path("/{n}", "1", &doc(json!({"n": 1})), None),
            None
        );
        // A value next to a dot, or to another placeholder, fills as it is...
        let d = doc(json!({"slug": "a", "title": "b"}));
        for (template, filled) in [
            ("/p/{slug}.html", "/p/a.html"),
            ("/p/.{slug}", "/p/.a"),
            ("/{slug}{title}", "/ab"),
            ("/p/%2e{slug}", "/p/%2ea"),
        ] {
            assert_eq!(
                posts.preview_path(template, "1", &d, None).as_deref(),
                Some(filled)
            );
        }
        // ...but never as a `.` or `..` segment, which would climb out of the site's path.
        let dots = doc(json!({"slug": ".", "title": "."}));
        for (template, d) in [
            ("/p/{slug}", &dots),
            ("/p/{slug}.", &dots),
            ("/p/.{slug}", &dots),
            ("/{slug}{title}", &dots),
            ("/p/%2e{slug}", &dots),
            ("/p/%2{slug}", &doc(json!({"slug": "e."}))),
            ("/p/{slug}/x", &doc(json!({"slug": ".."}))),
        ] {
            assert_eq!(
                posts.preview_path(template, "1", d, None),
                None,
                "{template}"
            );
        }

        // `{token}` goes only in shareUrl, which fills with the token given, and gives no
        // URL without one.
        let bad = |admin: Value| schema(with(admin)).check().unwrap_err().to_string();
        assert_eq!(
            bad(json!({"preview": {"url": "/p?token={token}"}})),
            "admin.preview.url: Preview hands its token to the site by postMessage; `{token}` goes only in shareUrl"
        );
        assert_eq!(
            bad(json!({"livePreview": {"url": "/p/{token}"}})),
            "admin.livePreview.url: `{token}` goes only in shareUrl; live preview gets its token by postMessage"
        );
        let shared = schema(with(json!({"preview": {"url": "/p/{slug}",
                                                    "shareUrl": "/blog/{slug}?id={id}#token={token}"}})));
        assert_eq!(shared.check(), Ok(()));
        assert_eq!(
            shared.reject_unknown_options(&with(json!({"preview": {"url": "/p",
                       "shareUrl": "/s#token={token}"}}))),
            Ok(())
        );
        // shareUrl gets every other check preview.url gets.
        assert_eq!(
            bad(json!({"preview": {"url": "/p", "shareUrl": "/s/{nope}#token={token}"}})),
            "admin.preview.shareUrl: `{nope}` must be {id}, {collection}, {locale} or a top-level text or slug field"
        );
        assert!(
            bad(json!({"preview": {"url": "/p", "shareUrl": "https://x/{token}"}}))
                .starts_with("admin.preview.shareUrl: must be a path")
        );
        assert!(
            bad(json!({"preview": {"url": "/p", "shareUrl": "/a/../{token}"}}))
                .starts_with("admin.preview.shareUrl: can't have")
        );
        // A changed shareUrl is a change.
        assert_ne!(
            shared,
            schema(with(json!({"preview": {"url": "/p/{slug}"}})))
        );
        let share_url = shared.admin.as_ref().unwrap().preview.as_ref().unwrap();
        let share_url = share_url.share_url.as_deref().unwrap();
        assert_eq!(
            shared
                .preview_path(share_url, "1", &d, Some("tcl_a_b"))
                .as_deref(),
            Some("/blog/a?id=1#token=tcl_a_b")
        );
        assert_eq!(shared.preview_path(share_url, "1", &d, None), None);

        let lp = |url: &str| json!({"livePreview": {"url": url}});
        for (admin, message) in [
            (
                lp("/p/{nope}"),
                "admin.livePreview.url: `{nope}` must be {id}, {collection}, {locale} or a top-level text or slug field",
            ),
            (
                lp("/p/{n}"),
                "admin.livePreview.url: `{n}` must be {id}, {collection}, {locale} or a top-level text or slug field",
            ),
            (
                lp("/p/{slug"),
                "admin.livePreview.url: a `{` is never closed",
            ),
            (
                lp("https://evil.example/{slug}"),
                "admin.livePreview.url: must be a path starting with /, such as /blog/{slug}",
            ),
            (
                lp("//evil.example"),
                "admin.livePreview.url: must be a path starting with /, such as /blog/{slug}",
            ),
            (
                lp("{slug}"),
                "admin.livePreview.url: must be a path starting with /, such as /blog/{slug}",
            ),
            (
                json!({"livePreview": {"breakpoints": []}}),
                "admin.livePreview.breakpoints: give 1 to 20 breakpoints",
            ),
            (
                json!({"livePreview": {"breakpoints": vec![bp[0].clone(); 21]}}),
                "admin.livePreview.breakpoints: give 1 to 20 breakpoints",
            ),
            (
                json!({"livePreview": {"breakpoints": [bp[0], bp[0]]}}),
                "admin.livePreview.breakpoints: `mobile` names more than one breakpoint",
            ),
            (
                json!({"livePreview": {"breakpoints": [{"name": "m", "label": "M", "width": 0, "height": 1}]}}),
                "admin.livePreview.breakpoints: `m`: width and height are 1 to 10000 pixels",
            ),
            (
                json!({"livePreview": {"breakpoints": [{"name": "m", "label": "M", "width": 1, "height": 10_001}]}}),
                "admin.livePreview.breakpoints: `m`: width and height are 1 to 10000 pixels",
            ),
            (
                json!({"livePreview": {"breakpoints": [{"name": "m", "label": "", "width": 1, "height": 1}]}}),
                "admin.livePreview.breakpoints: breakpoint 0 needs a name and a label",
            ),
        ]
        .into_iter()
        .chain(
            ["/a b", "/a\tb", "/a\u{7f}", "/a\\b"]
                .map(|u| (lp(u), "admin.livePreview.url: can't hold spaces, control characters or `\\`")),
        )
        .chain(
            ["/.", "/a/../b", "/%2e%2E/b", "/.%2E", "/{locale}../x", "/./b?x=1"]
                .map(|u| (lp(u), "admin.livePreview.url: can't have `.` or `..` segments")),
        ) {
            assert_eq!(bad(admin.clone()), message, "{admin}");
        }
        // A dot inside a segment, or after `?`, is just a character.
        let fine = schema(with(lp("/a.b/..c?u=../x")));
        assert_eq!(fine.check(), Ok(()));
        // A value of `.` or `..` can't become a dot segment either: encoded as `%2E`, a
        // browser still reads it as one, so there's no URL. `...` is just a name.
        for (v, out) in [(".", None), ("..", None), ("...", Some("/p/..."))] {
            assert_eq!(
                posts
                    .preview_path("/p/{slug}", "1", &doc(json!({"slug": v})), None)
                    .as_deref(),
                out
            );
        }

        // `{collection}` and `{locale}` can't stand for a field of that name, in either
        // preview template.
        for name in ["collection", "locale"] {
            for (key, path) in [
                ("url", "admin.preview.url"),
                ("shareUrl", "admin.preview.shareUrl"),
            ] {
                let mut preview = json!({"url": "/p"});
                preview[key] = format!("/{{{name}}}").into();
                let s = schema(json!({"slug": "posts", "admin": {"preview": preview},
                    "fields": [{"name": name, "type": "text"}]}));
                assert_eq!(
                    s.check().unwrap_err().to_string(),
                    format!(
                        "{path}: `{{{name}}}` is reserved for the {name} the preview is for, so it can't name the field `{name}`; rename the field to use it"
                    )
                );
            }
        }

        // Unset keys are left out, and an explicit `null` is still known.
        let input = with(json!({"preview": null, "livePreview": {"url": null, "breakpoints": bp}}));
        let s = schema(input.clone());
        assert_eq!(s.reject_unknown_options(&input), Ok(()));
        assert_eq!(
            serde_json::to_value(&s).unwrap()["admin"],
            json!({"livePreview": {"breakpoints": bp}})
        );
        let input = with(json!({"livePreview": null}));
        assert_eq!(schema(input.clone()).reject_unknown_options(&input), Ok(()));
        // 20 breakpoints and the size limits are fine.
        let twenty: Vec<Value> = (0..20)
            .map(|i| json!({"name": format!("b{i}"), "label": "B", "width": 10_000, "height": 1}))
            .collect();
        assert_eq!(
            schema(with(json!({"livePreview": {"breakpoints": twenty}}))).check(),
            Ok(())
        );

        // Unknown keys are refused at every depth of admin.
        for (admin, message) in [
            (json!({"previews": {}}), "admin: unknown option `previews`"),
            (
                json!({"preview": {"url": "/", "x": 1}}),
                "admin.preview: unknown option `x`",
            ),
            (
                json!({"livePreview": {"url": "/", "zoom": 1}}),
                "admin.livePreview: unknown option `zoom`",
            ),
        ] {
            let input = with(admin);
            let s = schema(input.clone());
            assert_eq!(
                s.reject_unknown_options(&input).unwrap_err().to_string(),
                message
            );
        }
        let input = with(json!({"livePreview": {"breakpoints": [
            {"name": "m", "label": "M", "width": 1, "height": 1, "x": 1}
        ]}}));
        assert!(serde_json::from_value::<CollectionSchema>(input).is_err());
        // A shared block has nothing to preview; a global does.
        let block = schema(json!({"slug": "hero", "kind": "block", "admin": {}, "fields": []}));
        assert_eq!(
            block.check().unwrap_err().to_string(),
            "admin: a shared block has no documents to preview"
        );
        let global = schema(json!({"slug": "footer", "kind": "global",
            "admin": {"livePreview": {"url": "/{collection}/{title}"}},
            "fields": [{"name": "title", "type": "text"}]}));
        assert_eq!(global.check(), Ok(()));
    }

    #[test]
    fn url_is_checked_and_filled_from_the_document() {
        let input = json!({"slug": "posts", "url": "/blog/{slug}?t={title}", "fields": [
            {"name": "title", "type": "text"},
            {"name": "slug", "type": "slug", "from": "title"},
            {"name": "n", "type": "number"},
            {"name": "meta", "type": "group", "fields": [{"name": "deep", "type": "text"}]}
        ]});
        let posts = schema(input.clone());
        assert_eq!(posts.check(), Ok(()));
        assert_eq!(posts.reject_unknown_options(&input), Ok(()));
        assert_eq!(posts.to_compact_json()["url"], "/blog/{slug}?t={title}");
        let doc = |v: Value| v.as_object().unwrap().clone();
        let d = doc(json!({"title": "A b/c?&\"<", "slug": "a-b", "n": 1}));
        assert_eq!(
            posts.link_url(&d).as_deref(),
            Some("/blog/a-b?t=A%20b%2Fc%3F%26%22%3C")
        );
        assert_eq!(posts.title_of(&d), Some("A b/c?&\"<"));
        assert_eq!(posts.slug_of(&d), Some("a-b"));
        // A placeholder with nothing behind it, such as a field the caller can't read,
        // gives no URL at all.
        for missing in [json!({"slug": "a-b"}), json!({"slug": "a-b", "title": ""})] {
            assert_eq!(posts.link_url(&doc(missing)), None);
        }
        assert_eq!(posts.title_of(&doc(json!({"slug": "a"}))), None);
        let plain = schema(json!({"slug": "posts", "fields": [{"name": "title", "type": "text"}]}));
        assert_eq!(plain.link_url(&d), None);
        // A virtual field is never stored, so it can't fill a URL or be the title.
        let read_through = schema(json!({"slug": "posts", "fields": [
            {"name": "author", "type": "relationship", "relationTo": "authors"},
            {"name": "authorName", "type": "text", "virtual": "author.name"},
            {"name": "title", "type": "text"}
        ]}));
        let hi = doc(json!({"authorName": "Ann", "title": "Hi"}));
        assert_eq!(read_through.title_of(&hi), Some("Hi"));
        assert!(plain.to_compact_json().get("url").is_none());

        for (url, kind, message) in [
            (
                "/blog/{nope}",
                "collection",
                "url: `{nope}` must name a top-level text or slug field",
            ),
            (
                "/blog/{n}",
                "collection",
                "url: `{n}` must name a top-level text or slug field",
            ),
            (
                "/blog/{meta.deep}",
                "collection",
                "url: `{meta.deep}` must name a top-level text or slug field",
            ),
            ("/blog/{slug", "collection", "url: a `{` is never closed"),
            (
                "javascript:{slug}",
                "collection",
                "url: must start with http://, https://, / or #",
            ),
            (
                "{slug}",
                "collection",
                "url: must start with http://, https://, / or #",
            ),
            (
                "//evil.example/{slug}",
                "collection",
                "url: must start with http://, https://, / or #",
            ),
            (
                "mailto:{slug}",
                "collection",
                "url: must start with http://, https://, / or #",
            ),
            (
                "/x",
                "global",
                "url: only collections have pages of their own",
            ),
            (
                "/x",
                "block",
                "url: only collections have pages of their own",
            ),
            (
                "/a/{authorName}",
                "collection",
                "url: `{authorName}` is virtual; a url needs a stored text or slug field",
            ),
            (
                "/blog/../{slug}",
                "collection",
                "url: can't have `.` or `..` segments",
            ),
            (
                "/./x/{slug}",
                "collection",
                "url: can't have `.` or `..` segments",
            ),
            (
                "/a/%2E/{slug}",
                "collection",
                "url: can't have `.` or `..` segments",
            ),
            (
                "https://h/../{slug}",
                "collection",
                "url: can't have `.` or `..` segments",
            ),
            (
                "https://../{slug}",
                "collection",
                "url: can't have `.` or `..` segments",
            ),
        ] {
            let s = schema(
                json!({"slug": "posts", "kind": kind, "url": url, "fields": [
                    {"name": "slug", "type": "slug"}, {"name": "n", "type": "number"},
                    {"name": "author", "type": "relationship", "relationTo": "authors"},
                    {"name": "authorName", "type": "text", "virtual": "author.name"},
                    {"name": "meta", "type": "group", "fields": [{"name": "deep", "type": "text"}]}
                ]}),
            );
            assert_eq!(s.check().unwrap_err().to_string(), message, "{url}");
        }
        // Dots in a query, a fragment or next to a placeholder never move the path.
        for url in [
            "/blog/{slug}",
            "/...",
            "/blog?p=..",
            "#..",
            "/a?x=../{slug}",
            "#../{slug}",
            "/{slug}..",
        ] {
            let s = schema(json!({"slug": "posts", "url": url,
                "fields": [{"name": "slug", "type": "slug"}]}));
            assert_eq!(s.check(), Ok(()), "{url}");
        }
    }

    #[test]
    fn admin_permalink_fixtures_match_link_url() {
        // The admin fills the permalink line itself, so it must give the link this does.
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../admin/src/lib/edit/fixtures/permalink.json"
        );
        let text = std::fs::read_to_string(path).expect("the admin's permalink fixtures");
        let fixtures: Vec<Value> = serde_json::from_str(&text).unwrap();
        assert!(!fixtures.is_empty());
        for f in fixtures {
            let mut input = json!({"slug": "posts", "url": f["url"], "fields": f["fields"]});
            if let Some(upload) = f.get("upload") {
                input["upload"] = upload.clone();
            }
            let posts = schema(input);
            // The built-ins an upload adds, as the admin is given them (S2), so its side
            // fills from the same fields.
            if f.get("upload").is_some() {
                assert_eq!(
                    built_in_fields_json(&posts.data_only()),
                    f["dataOnly"],
                    "{}",
                    f["name"]
                );
            }
            // A template naming a field that can't fill it is refused when the schema is
            // saved; the admin can still meet one only as no link at all.
            if posts.check().is_err() {
                assert_eq!(f["expected"], Value::Null, "{}", f["name"]);
            }
            assert_eq!(
                posts
                    .link_url(f["values"].as_object().unwrap())
                    .map(Value::from)
                    .unwrap_or(Value::Null),
                f["expected"],
                "{}",
                f["name"]
            );
        }
    }

    #[test]
    fn a_dot_segment_value_gives_no_link() {
        let doc = |title: &str| json!({"title": title}).as_object().unwrap().clone();
        for base in ["/blog/", "https://www.example.com/blog/"] {
            let posts = |tail: &str| {
                schema(json!({"slug": "posts", "url": format!("{base}{tail}"),
                    "fields": [{"name": "title", "type": "text"}]}))
            };
            // `.` or `..` would send the link up to the section or the site root.
            for (tail, title) in [
                ("{title}", "."),
                ("{title}", ".."),
                ("%2e{title}", "."),
                ("{title}%2E", "."),
                ("{title}/x", ".."),
            ] {
                assert_eq!(
                    posts(tail).link_url(&doc(title)),
                    None,
                    "{base}{tail} {title}"
                );
            }
            // A dot inside a name, or a `%` the value spells out, is just a character.
            for (title, out) in [("...", "..."), (".a", ".a"), ("%2e.", "%252e.")] {
                assert_eq!(
                    posts("{title}").link_url(&doc(title)),
                    Some(format!("{base}{out}")),
                    "{title}"
                );
            }
        }
        // Only the path counts: a query or fragment keeps its link, a bare `..` host doesn't.
        let posts = |url: &str| {
            schema(json!({"slug": "posts", "url": url,
                "fields": [{"name": "title", "type": "text"}]}))
        };
        for (url, out) in [
            ("/blog?p={title}", Some("/blog?p=..")),
            ("#{title}", Some("#..")),
            ("https://{title}/x", None),
        ] {
            assert_eq!(posts(url).link_url(&doc("..")).as_deref(), out, "{url}");
        }
    }

    fn blocks_schema() -> Value {
        json!({"slug": "pages", "fields": [
            {"name": "title", "type": "text"},
            {"name": "layout", "type": "blocks", "minRows": 1, "maxRows": 3, "blocks": [
                {"slug": "hero", "labels": {"singular": "Hero", "plural": "Heroes"}, "fields": [
                    {"name": "heading", "type": "text", "required": true},
                    {"type": "row", "fields": [
                        {"name": "tagline", "type": "text",
                         "admin": {"condition": {"field": "layout.heading", "exists": true}}},
                        {"name": "dark", "type": "boolean", "default": false}
                    ]}
                ]},
                {"slug": "quote", "fields": [
                    {"name": "text", "type": "textarea"},
                    {"name": "author", "type": "relationship", "relationTo": "authors"}
                ]}
            ]}
        ]})
    }

    #[test]
    fn blocks_parse_and_check() {
        let input = blocks_schema();
        let s = schema(input.clone());
        assert_eq!(s.check(), Ok(()));
        assert_eq!(s.reject_unknown_options(&input), Ok(()));
        assert_eq!(schema(s.to_compact_json()), s, "compact JSON round trips");
        assert_eq!(s.relation_targets(), ["authors"]);

        // Layout inside a block dissolves, block by block.
        let layout = &s.data()[1];
        let hero = layout.kind.block("hero").expect("hero is a block");
        let names: Vec<&str> = hero.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["heading", "tagline", "dark"]);
        assert_eq!(
            hero.labels,
            Some(Labels {
                singular: "Hero".into(),
                plural: "Heroes".into()
            })
        );
        assert!(layout.kind.block("nope").is_none());
        assert_eq!(
            find_field(s.data(), "layout.author").map(|f| f.kind.name()),
            Some("relationship")
        );

        let with_layout = |blocks: Value| {
            let mut v = blocks_schema();
            v["fields"][1]["blocks"] = blocks;
            check_err(v["fields"].clone())
        };
        let cases = [
            (
                json!([{"slug": "hero", "fields": []}, {"slug": "hero", "fields": []}]),
                "field `layout`: block `hero` is defined more than once",
            ),
            (
                json!([{"slug": "hero", "fields": [{"name": "blockType", "type": "text"}]}]),
                "field name `blockType` is reserved",
            ),
            (
                json!([{"slug": "hero", "fields": [{"name": "id", "type": "text"}]}]),
                "field name `id` is reserved",
            ),
            (
                json!([{"slug": "Hero!", "fields": []}]),
                "field `layout`: block slug `Hero!` must start with a lowercase letter and use only lowercase letters, digits and underscores (64 at most)",
            ),
            (
                json!([]),
                "field `layout`: blocks needs at least one block type",
            ),
            (
                json!([{"slug": "hero", "fields": [
                    {"name": "t", "type": "text"}, {"name": "t", "type": "text"}
                ]}]),
                "field `t` is defined more than once",
            ),
            (
                json!([{"slug": "hero", "fields": [{"name": "t", "type": "text", "unique": true}]}]),
                "field `t`: unique, filterable and slug fields must be at the top level",
            ),
            (
                json!([{"slug": "hero", "fields": [
                    {"name": "a", "type": "text"},
                    {"type": "row", "name": "oops", "fields": []}
                ]}]),
                "field `fields.1.blocks.0.fields.1`: row fields don't take a name",
            ),
        ];
        for (blocks, message) in cases {
            assert_eq!(with_layout(blocks), message);
        }
        // The same name in two block types is fine: they never share a row.
        assert_eq!(
            with_layout(json!([
                {"slug": "a", "fields": [{"name": "t", "type": "text"}]},
                {"slug": "b", "fields": [{"name": "t", "type": "number"}]}
            ])),
            "ok"
        );

        let mut rows = blocks_schema();
        rows["fields"][1]["minRows"] = json!(4);
        assert_eq!(
            check_err(rows["fields"].clone()),
            "field `layout`: minRows is greater than maxRows"
        );
        let mut outside = blocks_schema();
        outside["fields"][0]["admin"] =
            json!({"condition": {"field": "layout.heading", "exists": true}});
        assert_eq!(
            check_err(outside["fields"].clone()),
            "field `title`: admin.condition can't reach into the list `layout` from outside it"
        );
        // A condition inside a block sees its own block type and what's above it, never
        // another block type's fields.
        let mut other_type = blocks_schema();
        other_type["fields"][1]["blocks"][0]["fields"][0]["admin"] =
            json!({"condition": {"field": "layout.text", "exists": true}});
        assert_eq!(
            check_err(other_type["fields"].clone()),
            "field `heading`: admin.condition refers to `layout.text`, which isn't a field"
        );
        let mut above = blocks_schema();
        above["fields"][1]["blocks"][1]["fields"][0]["admin"] =
            json!({"condition": {"field": "title", "equals": "x"}});
        assert_eq!(check_err(above["fields"].clone()), "ok");
        // Across block types, a path finds the first type that has all of it.
        let shared = schema(
            json!({"slug": "pages", "fields": [{"name": "layout", "type": "blocks", "blocks": [
                {"slug": "a", "fields": [{"name": "cta", "type": "text"}]},
                {"slug": "b", "fields": [{"name": "cta", "type": "group", "fields": [{"name": "label", "type": "text"}]}]}
            ]}]}),
        );
        assert_eq!(
            find_field(shared.data(), "layout.cta.label").map(|f| f.kind.name()),
            Some("text")
        );

        for (raw, field, option) in [
            (
                json!({"slug": "hero", "icon": "x", "fields": []}),
                "layout",
                "blocks.0.icon",
            ),
            (
                json!({"slug": "hero", "labels": {"singular": "H", "plural": "Hs", "x": 1}, "fields": []}),
                "layout",
                "blocks.0.labels.x",
            ),
            (
                json!({"slug": "hero", "fields": [{"name": "t", "type": "text", "maxLenght": 3}]}),
                "t",
                "maxLenght",
            ),
        ] {
            let mut input = blocks_schema();
            input["fields"][1]["blocks"] = json!([raw]);
            assert_eq!(
                schema(input.clone())
                    .reject_unknown_options(&input)
                    .map_err(SchemaError::into_unlocated),
                Err(SchemaError::UnknownOption {
                    field: field.into(),
                    option: option.into()
                })
            );
        }
        let raw = json!({"slug": "pages", "fields": [{"name": "layout", "type": "blocks", "blocks": [
            {"slug": "hero", "fields": [{"name": "kind", "type": "select", "options": [1]}]}
        ]}]});
        let e = CollectionSchema::deserialize(&raw).unwrap_err();
        assert!(
            explain_parse_error(&raw, &e).starts_with("field `layout.kind`: "),
            "{}",
            explain_parse_error(&raw, &e)
        );
    }

    #[test]
    fn max_depth_is_checked_and_parsed() {
        let s = schema(json!({"slug": "posts", "fields": [
            {"name": "author", "type": "relationship", "relationTo": "authors", "maxDepth": 1}
        ]}));
        assert_eq!(s.check(), Ok(()));
        let FieldKind::Relationship { max_depth, .. } = &s.fields[0].kind else {
            panic!()
        };
        assert_eq!(*max_depth, Some(1));
        let deep = schema(json!({"slug": "posts", "fields": [
            {"name": "author", "type": "relationship", "relationTo": "authors", "maxDepth": 6}
        ]}));
        assert_eq!(
            deep.check().unwrap_err().to_string(),
            "field `author`: maxDepth can be at most 5"
        );
    }

    #[test]
    fn upload_fields_link_like_relationships() {
        let s = schema(json!({"slug": "posts", "fields": [
            {"name": "cover", "type": "upload", "relationTo": "media", "maxDepth": 1,
             "filterOptions": {"mimeType": {"like": "image"}}, "displayPreview": true},
            {"name": "files", "type": "upload", "relationTo": ["media", "downloads"],
             "hasMany": true, "minRows": 1, "maxRows": 2}
        ]}));
        assert_eq!(s.check(), Ok(()));
        let cover = s.fields[0].kind.link().unwrap();
        assert_eq!(cover.relation_to, &RelationTo::One("media".into()));
        assert_eq!((cover.has_many, cover.max_depth), (false, Some(1)));
        assert!(s.fields[1].kind.link().unwrap().has_many);
        assert_eq!(s.fields[0].kind.name(), "upload");
        assert_eq!(s.relation_targets(), ["downloads", "media"]);
        assert!(FieldKind::Json.link().is_none());
        // Round trips through stored JSON, admin-only options included.
        let back: CollectionSchema = serde_json::from_value(s.to_compact_json()).unwrap();
        assert_eq!(back.fields, s.fields);

        let refused = |field: Value| {
            schema(json!({"slug": "posts", "fields": [field]}))
                .check()
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            refused(json!({"name": "c", "type": "upload", "relationTo": "media", "maxRows": 2})),
            "field `c`: minRows and maxRows only apply with hasMany"
        );
        assert_eq!(
            refused(
                json!({"name": "c", "type": "upload", "relationTo": "media", "hasMany": true,
                           "minRows": 3, "maxRows": 2})
            ),
            "field `c`: minRows is greater than maxRows"
        );
        assert_eq!(
            refused(json!({"name": "c", "type": "upload", "relationTo": "media", "maxDepth": 6})),
            "field `c`: maxDepth can be at most 5"
        );
        assert_eq!(
            refused(json!({"name": "c", "type": "upload", "relationTo": ["media", "media"]})),
            "field `c`: relationTo lists `media` twice"
        );
        let raw = json!({"slug": "posts", "fields": [
            {"name": "c", "type": "upload", "relationTo": "media", "filterOptions": "image"}
        ]});
        let e = serde_json::from_value::<CollectionSchema>(raw.clone()).unwrap_err();
        assert_eq!(
            explain_parse_error(&raw, &e),
            "field `c`: filterOptions must be an object of conditions, like {\"category\": {\"equals\": \"news\"}}"
        );
    }

    #[test]
    fn turning_upload_off_is_refused_while_upload_fields_point_here() {
        let off = schema(json!({"slug": "media", "fields": []}));
        let posts = schema(json!({"slug": "posts", "fields": [
            {"name": "g", "type": "group", "fields": [
                {"name": "cover", "type": "upload", "relationTo": ["media", "files"]}
            ]}
        ]}));
        let tags = schema(json!({"slug": "tags", "fields": [
            {"name": "m", "type": "relationship", "relationTo": "media"}
        ]}));
        assert_eq!(
            check_upload_referrers(&off, [&posts, &tags, &off]),
            Err(SchemaError::Referenced(
                "media can't stop holding files while these upload fields point at it: posts.g.cover; change them first".into()
            ))
        );
        assert_eq!(check_upload_referrers(&off, [&tags]), Ok(()));
        let on = schema(json!({"slug": "media", "upload": true, "fields": []}));
        assert_eq!(check_upload_referrers(&on, [&posts]), Ok(()));
    }

    #[test]
    fn turning_drafts_off_is_refused_while_filters_use_status_on_it() {
        let off = schema(json!({"slug": "posts", "fields": [
            {"name": "category", "type": "relationship", "relationTo": "categories"}
        ]}));
        let on = schema(
            json!({"slug": "posts", "versions": {"drafts": true}, "fields": [
                {"name": "category", "type": "relationship", "relationTo": "categories"}
            ]}),
        );
        let status = json!({"or": [{"_status": {"equals": "published"}}]});
        let categories = schema(json!({"slug": "categories", "fields": [
            {"name": "g", "type": "group", "fields": [
                {"name": "posts", "type": "join", "collection": "posts", "on": "category",
                 "where": status}
            ]}
        ]}));
        let picks = schema(json!({"slug": "picks", "fields": [
            {"name": "post", "type": "relationship", "relationTo": ["posts", "pages"],
             "filterOptions": status}
        ]}));
        let plain = schema(json!({"slug": "plain", "fields": [
            {"name": "post", "type": "relationship", "relationTo": "posts",
             "filterOptions": {"category": {"exists": true}}}
        ]}));
        assert_eq!(
            check_status_referrers(&off, [&categories, &picks, &plain, &off]),
            Err(SchemaError::Breaks(
                "posts can't turn drafts off while these filters use `_status` on it: categories.g.posts, picks.post; change them first".into()
            ))
        );
        assert_eq!(check_status_referrers(&off, [&plain]), Ok(()));
        assert_eq!(check_status_referrers(&on, [&categories, &picks]), Ok(()));
    }

    #[test]
    fn referrers_are_named_in_order_whatever_order_they_come_in() {
        let media = schema(json!({"slug": "media", "fields": []}));
        let cover = |slug: &str| {
            schema(json!({"slug": slug, "fields": [
                {"name": "cover", "type": "upload", "relationTo": "media"}
            ]}))
        };
        let (a, b) = (cover("apples"), cover("pears"));
        assert_eq!(
            check_upload_referrers(&media, [&b, &a]),
            Err(SchemaError::Referenced(
                "media can't stop holding files while these upload fields point at it: apples.cover, pears.cover; change them first".into()
            ))
        );
        let posts = schema(json!({"slug": "posts", "fields": []}));
        let pick = |slug: &str| {
            schema(json!({"slug": slug, "fields": [
                {"name": "post", "type": "relationship", "relationTo": "posts",
                 "filterOptions": {"_status": {"equals": "published"}}}
            ]}))
        };
        let (a, b) = (pick("apples"), pick("pears"));
        assert_eq!(
            check_status_referrers(&posts, [&b, &a]),
            Err(SchemaError::Breaks(
                "posts can't turn drafts off while these filters use `_status` on it: apples.post, pears.post; change them first".into()
            ))
        );
    }

    #[test]
    fn upload_targets_must_hold_files_and_fit_the_filter() {
        let media = schema(json!({"slug": "media", "upload": true, "fields": []}));
        let tags = schema(json!({"slug": "tags", "fields": []}));
        let lookup = |slug: &str| [&media, &tags].into_iter().find(|s| s.slug == slug);
        let with = |field: Value| schema(json!({"slug": "posts", "fields": [field]}));
        let at = |s: CollectionSchema| match s.check_link_targets(lookup) {
            Err(e @ SchemaError::Located { .. }) => match e.into_unlocated() {
                SchemaError::At { path, message } => (path, message),
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        };
        assert_eq!(
            with(json!({"name": "c", "type": "upload", "relationTo": "media",
                        "filterOptions": {"mimeType": {"like": "image"}}}))
            .check_link_targets(lookup),
            Ok(())
        );
        let (path, message) = at(with(
            json!({"name": "c", "type": "upload", "relationTo": ["media", "tags"]}),
        ));
        assert_eq!(path, "fields.c.relationTo");
        assert!(message.contains("`tags`"), "{message}");
        let (path, message) = at(with(json!({"name": "g", "type": "group", "fields": [
            {"name": "c", "type": "upload", "relationTo": "media", "filterOptions": {"nope": {"equals": "x"}}}
        ]})));
        assert_eq!(path, "fields.g.c.filterOptions");
        assert!(message.starts_with("in media: "), "{message}");
        // An upload collection may link to itself.
        let own = schema(json!({"slug": "media", "upload": true, "fields": [
            {"name": "poster", "type": "upload", "relationTo": "media"}
        ]}));
        assert_eq!(own.check_link_targets(lookup), Ok(()));
    }

    #[test]
    fn relationship_filter_options_fit_every_target() {
        let tags = schema(json!({"slug": "tags", "fields": [{"name": "name", "type": "text"}]}));
        let pages = schema(json!({"slug": "pages", "fields": []}));
        let lookup = |slug: &str| [&tags, &pages].into_iter().find(|s| s.slug == slug);
        let with = |to: Value, filter: Value| {
            schema(
                json!({"slug": "posts", "fields": [{"name": "l", "type": "relationship",
                "relationTo": to, "hasMany": true, "minRows": 1, "maxRows": 2,
                "filterOptions": filter}]}),
            )
        };
        let fits = with(json!("tags"), json!({"name": {"like": "a"}}));
        assert_eq!(fits.check(), Ok(()));
        // No files needed: only an upload field's targets must hold them.
        assert_eq!(fits.check_link_targets(lookup), Ok(()));
        // Checked against each target of a polymorphic link.
        let s = with(json!(["tags", "pages"]), json!({"name": {"like": "a"}}));
        assert_eq!(
            s.check_link_targets(lookup)
                .map_err(SchemaError::into_unlocated),
            Err(SchemaError::At {
                path: "fields.l.filterOptions".into(),
                message: "in pages: where[name][like]: unknown field `name`".into(),
            })
        );
        let wire = serde_json::to_value(&fits).unwrap();
        assert_eq!(
            wire["fields"][0]["filterOptions"],
            json!({"name": {"like": "a"}})
        );
        assert_eq!(
            (
                wire["fields"][0]["minRows"].clone(),
                wire["fields"][0]["maxRows"].clone()
            ),
            (json!(1), json!(2))
        );
        assert_eq!(schema(wire), fits);
        let bad: Result<CollectionSchema, _> = serde_json::from_value(json!({"slug": "posts",
            "fields": [{"name": "l", "type": "relationship", "relationTo": "tags", "filterOptions": 1}]}));
        assert!(
            bad.unwrap_err()
                .to_string()
                .contains("filterOptions must be an object of conditions, like {\"category\"")
        );
    }

    #[test]
    fn versions_option_parses_and_round_trips() {
        let on = json!({"slug": "posts", "versions": {"drafts": true}, "fields": []});
        let s = schema(on.clone());
        assert_eq!(
            s.versions,
            Some(Versions {
                drafts: Some(Drafts { autosave: None }),
                max_versions: 100
            })
        );
        assert!(s.drafts() && s.versioned());
        assert_eq!(s.check(), Ok(()));
        assert_eq!(s.reject_unknown_options(&on), Ok(()));
        assert_eq!(
            serde_json::to_value(&s).unwrap()["versions"]["drafts"],
            json!(true)
        );

        let auto = json!({"slug": "posts", "fields": [], "versions":
            {"drafts": {"autosave": {"interval": 2000}}, "maxVersions": 0}});
        let s = schema(auto.clone());
        assert_eq!(
            s.versions,
            Some(Versions {
                drafts: Some(Drafts {
                    autosave: Some(Autosave { interval: 2000 })
                }),
                max_versions: 0
            })
        );
        assert_eq!(s.check(), Ok(()));
        assert_eq!(s.reject_unknown_options(&auto), Ok(()));
        for ok in [
            &on,
            &auto,
            &json!({"versions": true}),
            &json!({"versions": null}),
        ] {
            assert_eq!(CollectionSchema::check_option_types(ok), Ok(()), "{ok}");
        }
        let again: CollectionSchema =
            serde_json::from_value(serde_json::to_value(&s).unwrap()).unwrap();
        assert_eq!(again, s);
        assert_eq!(schema(s.to_compact_json()), s);

        let plain = schema(json!({"slug": "posts", "versions": {"drafts": false}, "fields": []}));
        assert!(plain.versioned() && !plain.drafts());
        assert!(!schema(json!({"slug": "posts", "fields": []})).versioned());
        assert_ne!(plain, schema(json!({"slug": "posts", "fields": []})));

        for interval in [99, 600_001] {
            let bad = schema(json!({"slug": "posts", "fields": [], "versions":
                {"drafts": {"autosave": {"interval": interval}}}}));
            assert_eq!(
                bad.check().unwrap_err().to_string(),
                "versions.drafts.autosave.interval: must be from 100 to 600000 milliseconds"
            );
        }
        for (input, field, option) in [
            (
                json!({"drafts": true, "maxVersion": 5}),
                "versions",
                "maxVersion",
            ),
            (
                json!({"drafts": {"autosav": {}}}),
                "versions.drafts",
                "autosav",
            ),
            (
                json!({"drafts": {"autosave": {"interval": 500, "x": 1}}}),
                "versions.drafts.autosave",
                "x",
            ),
        ] {
            let input = json!({"slug": "posts", "fields": [], "versions": input});
            assert_eq!(
                schema(input.clone())
                    .reject_unknown_options(&input)
                    .unwrap_err()
                    .to_string(),
                format!("{field}: unknown option `{option}`")
            );
        }
        // A null is skipped only where the key is known.
        let typo =
            json!({"slug": "posts", "fields": [], "versions": {"drafts": true, "typo": null}});
        assert_eq!(
            schema(typo.clone())
                .reject_unknown_options(&typo)
                .unwrap_err()
                .to_string(),
            "versions: unknown option `typo`"
        );
        let null = json!({"slug": "posts", "fields": [], "versions": {"drafts": null}});
        assert_eq!(schema(null.clone()).reject_unknown_options(&null), Ok(()));

        // `true` is versions with the defaults, `false` none.
        let on = json!({"slug": "posts", "fields": [], "versions": true});
        let s = schema(on.clone());
        assert_eq!(
            s.versions,
            Some(Versions {
                drafts: None,
                max_versions: 100
            })
        );
        assert_eq!(s.reject_unknown_options(&on), Ok(()));
        assert_eq!(schema(serde_json::to_value(&s).unwrap()), s);
        let off = json!({"slug": "posts", "fields": [], "versions": false});
        let s = schema(off.clone());
        assert!(!s.versioned());
        assert_eq!(s.reject_unknown_options(&off), Ok(()));
        assert_eq!(schema(serde_json::to_value(&s).unwrap()), s);
    }

    #[test]
    fn import_and_export_default_on_and_round_trip_compactly() {
        let plain = json!({"slug": "posts", "fields": []});
        let s = schema(plain.clone());
        assert!(s.import && s.export && s.allows_import());
        let compact = s.to_compact_json();
        assert!(compact.get("import").is_none() && compact.get("export").is_none());
        for on in [true, false] {
            let sent = json!({"slug": "posts", "fields": [], "import": on, "export": on});
            let s = schema(sent.clone());
            assert_eq!((s.import, s.export, s.allows_import()), (on, on, on));
            assert_eq!(s.reject_unknown_options(&sent), Ok(()));
            assert_eq!(CollectionSchema::check_option_types(&sent), Ok(()));
            assert_eq!(schema(s.to_compact_json()), s);
            assert_eq!(s.to_compact_json().get("import").is_some(), !on);
        }
        let off = schema(json!({"slug": "posts", "fields": [], "export": false}));
        assert_ne!(off, s, "the options count in a schema's equality");
        let bad = json!({"slug": "posts", "fields": [], "export": "no"});
        let e = CollectionSchema::check_option_types(&bad).unwrap_err();
        assert_eq!(e.path(), Some("export"));
        assert_eq!(e.to_string(), "export: must be true or false");
    }

    #[test]
    fn users_import_cannot_be_turned_on() {
        let users = schema(json!({"slug": "users", "fields": []}));
        assert!(!users.allows_import(), "users never import");
        assert!(users.export, "users export as their list reads them");
        let on = json!({"slug": "users", "fields": [], "import": true});
        let e = CollectionSchema::check_option_types(&on).unwrap_err();
        assert_eq!(e.to_string(), "users: import can't be turned on");
        assert_eq!(e.path(), Some("import"));
        let off = json!({"slug": "users", "fields": [], "import": false});
        assert_eq!(CollectionSchema::check_option_types(&off), Ok(()));
    }

    #[test]
    fn upload_option_parses_and_round_trips() {
        use crate::uploads::{
            Fit, ImageFormat, PasteUrl, Position as Crop, SkipSafeFetch, Upload, UrlPattern,
        };
        let on = json!({"slug": "media", "upload": true, "fields": []});
        let s = schema(on.clone());
        assert_eq!(s.uploads(), Some(&Upload::default()));
        assert_eq!(s.reject_unknown_options(&on), Ok(()));
        assert_eq!(CollectionSchema::check_option_types(&on), Ok(()));
        assert_eq!(s.check(), Ok(()));
        assert_eq!(serde_json::to_value(&s).unwrap()["upload"], json!(true));
        assert_eq!(s.to_compact_json()["upload"], json!(true));
        assert_eq!(schema(s.to_compact_json()), s);
        // Off is written back as nothing.
        let plain = schema(json!({"slug": "posts", "upload": false, "fields": []}));
        assert_eq!(plain.uploads(), None);
        let compact = plain.to_compact_json();
        assert!(compact.get("upload").is_none() && compact.get("folders").is_none());
        assert_ne!(plain, s);

        let every = json!({"slug": "media", "folders": true, "fields": [
            {"name": "alt", "type": "text"}
        ], "upload": {
            "storage": "s3", "mimeTypes": ["image/*", "application/pdf"],
            "filesizeLimit": 5_000_000,
            "imageSizes": [
                {"name": "thumbnail", "width": 400, "height": 300, "fit": "inside",
                 "position": "center", "withoutEnlargement": true,
                 "formatOptions": {"format": "webp", "options": {"quality": 80}},
                 "crop": "left top"},
                {"name": "card", "width": 768}
            ],
            "adminThumbnail": "thumbnail", "crop": false, "focalPoint": false,
            "formatOptions": {"format": "jpg", "options": {"quality": 90, "progressive": true}},
            "resizeOptions": {"width": 2000, "fit": "contain", "position": "north"},
            "trimOptions": {"background": "#fff", "threshold": 10},
            "withMetadata": true,
            "constructorOptions": {"limitInputPixels": 1_000_000, "failOn": "error"},
            "staticDir": "media", "disableLocalStorage": true,
            "filesRequiredOnCreate": false, "filenameCompoundIndex": ["filename", "alt"],
            "pasteURL": {"allowList": [{"protocol": "https", "hostname": "example.com",
                "port": "443", "pathname": "/img/*", "search": ""}]},
            "skipSafeFetch": [{"hostname": "localhost"}],
            "allowRestrictedFileTypes": true, "bulkUpload": true, "displayPreview": true,
            "hideFileInputOnCreate": true, "hideRemoveFile": true, "cacheTags": true,
            "modifyResponseHeaders": {"X-Robots-Tag": "noindex"}
        }});
        assert_eq!(CollectionSchema::check_option_types(&every), Ok(()));
        let s = schema(every.clone());
        assert_eq!(s.reject_unknown_options(&every), Ok(()));
        assert_eq!(s.check(), Ok(()));
        assert!(s.folders);
        let u = s.uploads().unwrap();
        assert_eq!(u.storage, "s3");
        assert_eq!(u.image_sizes[0].fit, Fit::Inside);
        assert_eq!(u.image_sizes[0].position, Some(Crop::Centre));
        assert_eq!(u.image_sizes[1].position, None);
        assert_eq!(u.image_sizes[0].crop, Some(Crop::LeftTop));
        assert_eq!(u.image_sizes[1].fit, Fit::Cover);
        assert_eq!(u.format_options.as_ref().unwrap().format, ImageFormat::Jpeg);
        assert_eq!(u.resize_options.as_ref().unwrap().position, Crop::Top);
        assert_eq!(
            u.skip_safe_fetch,
            SkipSafeFetch::AllowList(vec![UrlPattern {
                protocol: None,
                hostname: "localhost".into(),
                port: None,
                pathname: None,
                search: None,
            }])
        );
        assert!(matches!(&u.paste_url, PasteUrl::AllowList(l) if l[0].hostname == "example.com"));
        let again = schema(s.to_compact_json());
        assert_eq!(again, s);
        assert_eq!(again.reject_unknown_options(&s.to_compact_json()), Ok(()));

        let off = schema(json!({"slug": "media", "upload": {"pasteURL": false}, "fields": []}));
        assert_eq!(off.uploads().unwrap().paste_url, PasteUrl::Off);
        assert_eq!(off.to_compact_json()["upload"]["pasteURL"], json!(false));
        assert_eq!(schema(off.to_compact_json()), off);

        // Unknown keys are named by their path, at any depth.
        for (upload, want) in [
            (json!({"sizesx": []}), "upload: unknown option `sizesx`"),
            (
                json!({"imageSizes": [{"name": "t", "width": 1, "kernel": "x"}]}),
                "upload.imageSizes.0: unknown option `kernel`",
            ),
            (
                json!({"constructorOptions": {"sequentialRead": true}}),
                "upload.constructorOptions: unknown option `sequentialRead`",
            ),
            (
                json!({"pasteURL": {"allowList": [{"hostname": "a.com", "x": 1}]}}),
                "upload.pasteURL.allowList.0: unknown option `x`",
            ),
        ] {
            let input = json!({"slug": "media", "fields": [], "upload": upload});
            assert_eq!(
                CollectionSchema::check_option_types(&input),
                Ok(()),
                "{input}"
            );
            assert_eq!(
                schema(input.clone())
                    .reject_unknown_options(&input)
                    .unwrap_err()
                    .to_string(),
                want
            );
        }
        // Sharp-only values and bad shapes are refused by path, before parsing.
        for (upload, want) in [
            (
                json!({"constructorOptions": {"limitInputPixels": false}}),
                "upload.constructorOptions.limitInputPixels: ",
            ),
            (
                json!({"imageSizes": [{"name": "t", "width": 1, "position": "attention"}]}),
                "upload.imageSizes.0.position: `attention`",
            ),
            (
                json!({"resizeOptions": {"position": "entropy"}}),
                "upload.resizeOptions.position: ",
            ),
            (
                json!({"imageSizes": [{"name": "t", "fit": "squash"}]}),
                "upload.imageSizes.0.fit: unknown value `squash`",
            ),
            (
                json!({"imageSizes": [{"width": 1}]}),
                "upload.imageSizes.0.name: is required",
            ),
            (
                json!({"formatOptions": {"format": "bmp"}}),
                "upload.formatOptions.format: unknown value `bmp`",
            ),
            (
                json!({"formatOptions": {"format": "png", "options": {"quality": 300}}}),
                "upload.formatOptions.options.quality: ",
            ),
            (json!({"filesizeLimit": -1}), "upload.filesizeLimit: "),
            (json!({"crop": "yes"}), "upload.crop: "),
            (
                json!({"constructorOptions": {"failOn": "never"}}),
                "upload.constructorOptions.failOn: unknown value `never`",
            ),
            (
                json!({"constructorOptions": {"limitInputPixels": 0}}),
                "upload.constructorOptions.limitInputPixels: 0 ",
            ),
            (
                json!({"constructorOptions": {"limitInputPixels": true}}),
                "upload.constructorOptions.limitInputPixels: `true`",
            ),
            (
                json!({"pasteURL": "yes"}),
                "upload.pasteURL: must be true, false or",
            ),
            (
                json!({"pasteURL": {"allowList": [{"port": "1"}]}}),
                "upload.pasteURL.allowList.0.hostname: is required",
            ),
            (
                json!({"pasteURL": {"allowList": "a.com"}}),
                "upload.pasteURL.allowList: ",
            ),
            (
                json!({"skipSafeFetch": "x"}),
                "upload.skipSafeFetch: must be true, false or a list",
            ),
            (
                json!({"skipSafeFetch": [{"hostname": 1}]}),
                "upload.skipSafeFetch.0.hostname: ",
            ),
            (
                json!({"pasteURL": {"allowList": [{"hostname": "exa mple.com"}]}}),
                "upload.pasteURL.allowList.0.hostname: `exa mple.com` isn't a hostname",
            ),
            (
                json!({"skipSafeFetch": [{"hostname": "*.a/b"}]}),
                "upload.skipSafeFetch.0.hostname: `*.a/b` isn't a hostname",
            ),
            (
                json!({"skipSafeFetch": [{"hostname": "[::1"}]}),
                "upload.skipSafeFetch.0.hostname: `[::1` isn't a hostname",
            ),
            (
                json!({"pasteURL": {"allowList": [{"hostname": "*.10.0.0.1"}]}}),
                "upload.pasteURL.allowList.0.hostname: `*.10.0.0.1` puts a wildcard before an IP address, which can never match",
            ),
            (
                json!({"skipSafeFetch": [{"hostname": "**.[::1]"}]}),
                "upload.skipSafeFetch.0.hostname: `**.[::1]` puts a wildcard before an IP address, which can never match",
            ),
            (
                json!({"pasteURL": {"allowList": [{"hostname": "*"}]}}),
                "upload.pasteURL.allowList.0.hostname: `*` is a wildcard without a domain, which can never match",
            ),
            (
                json!({"skipSafeFetch": [{"hostname": "**"}]}),
                "upload.skipSafeFetch.0.hostname: `**` is a wildcard without a domain, which can never match",
            ),
            (
                json!({"skipSafeFetch": [{"hostname": "*.*.example.com"}]}),
                "upload.skipSafeFetch.0.hostname: `*.*.example.com` is a wildcard without a domain, which can never match",
            ),
            (
                json!({"modifyResponseHeaders": {"X-A": 1}}),
                "upload.modifyResponseHeaders.X-A: ",
            ),
            (json!("yes"), "upload: must be true, false or an object"),
        ] {
            let input = json!({"slug": "media", "fields": [], "upload": upload});
            let err = CollectionSchema::check_option_types(&input)
                .unwrap_err()
                .to_string();
            assert!(err.starts_with(want), "{err}");
            for internal in ["Shape", "untagged", "variant", "u32", "u64", "u8"] {
                assert!(!err.contains(internal), "{err}");
            }
        }

        // Rules `check` applies.
        let refused = |v: Value| schema(v).check().unwrap_err().to_string();
        for (v, want) in [
            (
                json!({"slug": "site", "kind": "global", "upload": true, "fields": []}),
                "upload: only collections",
            ),
            (
                json!({"slug": "cta", "kind": "block", "upload": true, "fields": []}),
                "upload: a shared block",
            ),
            (
                json!({"slug": "users", "upload": true, "fields": []}),
                "upload: users can't",
            ),
            (
                json!({"slug": "media", "upload": {"imageSizes": [{"name": "a", "width": 1}, {"name": "a", "height": 1}]}, "fields": []}),
                "upload.imageSizes.1.name: `a` is used by another size",
            ),
            (
                json!({"slug": "media", "upload": {"imageSizes": [{"name": "a-b", "width": 1}]}, "fields": []}),
                "upload.imageSizes.0.name: `a-b` must start",
            ),
            (
                json!({"slug": "media", "upload": {"imageSizes": [{"name": "a"}]}, "fields": []}),
                "upload.imageSizes.0: needs a width",
            ),
            (
                json!({"slug": "media", "upload": {"imageSizes": [{"name": "a", "width": 0, "height": 10}]}, "fields": []}),
                "upload.imageSizes.0.width: must be at least 1",
            ),
            (
                json!({"slug": "media", "upload": {"imageSizes": [{"name": "a", "height": 0}]}, "fields": []}),
                "upload.imageSizes.0.height: must be at least 1",
            ),
            (
                json!({"slug": "media", "upload": {"adminThumbnail": "thumb"}, "fields": []}),
                "upload.adminThumbnail: `thumb`",
            ),
            (
                json!({"slug": "media", "upload": {"filenameCompoundIndex": ["url"]}, "fields": []}),
                "upload.filenameCompoundIndex.0: `url`",
            ),
            (
                json!({"slug": "media", "upload": {"modifyResponseHeaders": {"Content-Type": "text/html"}}, "fields": []}),
                "upload.modifyResponseHeaders.Content-Type: the server sets",
            ),
            (
                json!({"slug": "media", "upload": {"modifyResponseHeaders": {"SET-COOKIE": "a=b"}}, "fields": []}),
                "upload.modifyResponseHeaders.SET-COOKIE: the server sets",
            ),
            (
                json!({"slug": "media", "upload": {"modifyResponseHeaders": {"X-A": "a\r\nSet-Cookie: b"}}, "fields": []}),
                "upload.modifyResponseHeaders.X-A: a header value",
            ),
            (
                json!({"slug": "media", "upload": {"modifyResponseHeaders": {"X A": "a"}}, "fields": []}),
                "upload.modifyResponseHeaders.X A: isn't a valid header name",
            ),
        ] {
            let err = refused(v);
            assert!(err.starts_with(want), "{err}");
        }
    }

    #[test]
    fn built_in_fields_merge_and_cant_be_retyped() {
        let s = schema(json!({"slug": "media",
        "upload": {"imageSizes": [{"name": "thumbnail", "width": 400}]},
        "fields": [
            {"name": "alt", "type": "text", "required": true},
            {"type": "row", "fields": [
                {"name": "filename", "type": "text", "label": "File name", "maxLength": 3}
            ]}
        ]}));
        assert_eq!(s.check(), Ok(()));
        let names: Vec<&str> = s.data().iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "alt",
                "filename",
                "mimeType",
                "filesize",
                "width",
                "height",
                "focalX",
                "focalY",
                "url",
                "thumbnailURL",
                "sizes",
                "blurhash",
                "sha256",
                "storedSha256",
                "hashSkipped"
            ]
        );
        let filename = &s.data()[1];
        assert_eq!(filename.label.as_deref(), Some("File name"));
        assert_eq!(filename.kind.name(), "text");
        assert!(filename.admin.read_only && !filename.computed);
        // The built-in's own options win: a filename isn't cut to 3 characters.
        assert!(matches!(
            filename.kind,
            FieldKind::Text {
                max_length: None,
                ..
            }
        ));
        let at = |path: &str| find_field(s.data(), path).unwrap_or_else(|| panic!("{path}"));
        assert!(at("url").computed && at("thumbnailURL").computed);
        assert!(at("sizes.thumbnail.url").computed);
        assert!(at("sizes.thumbnail.formats.webp.url").computed);
        assert!(!at("sizes.thumbnail.formats.avif.filesize").computed);
        assert_eq!(at("focalX").default, Some(json!(50)));
        assert!(matches!(
            at("focalY").kind,
            FieldKind::Number {
                min: Some(0.0),
                max: Some(100.0),
                ..
            }
        ));
        // Readable data that leaves a built-in out keeps it out.
        let cut: Vec<Field> = s
            .data()
            .iter()
            .filter(|f| f.name != "filename")
            .cloned()
            .collect();
        assert!(s.with_data(cut).data().iter().all(|f| f.name != "filename"));

        // Computed values are dropped from a write, at any depth, and never filtered on.
        let stored = crate::validate_document(
            s.data(),
            &json!({
                "alt": "A cat", "url": "/x", "thumbnailURL": "/y", "filename": "cat.png",
                "sizes": {"thumbnail": {"url": "/z", "width": 400,
                    "formats": {"webp": {"url": "/w", "width": 400}}}}
            }),
            None,
        )
        .unwrap();
        assert_eq!(
            Value::Object(stored),
            json!({
                "alt": "A cat", "filename": "cat.png", "focalX": 50, "focalY": 50,
                "sizes": {"thumbnail": {"width": 400, "formats": {"webp": {"width": 400}}}}
            })
        );
        let migrated = crate::diff::migrate_document(
            s.data(),
            &Default::default(),
            json!({"alt": "a", "url": "/x"}).as_object().unwrap(),
        );
        assert!(!migrated.contains_key("url"));
        for path in ["url", "sizes.thumbnail.url"] {
            let filter = crate::query::parse_filter(s.data(), &json!({path: {"equals": "/x"}}));
            assert!(
                filter
                    .unwrap_err()
                    .to_string()
                    .contains("worked out when it's read"),
                "{path}"
            );
            assert!(crate::query::parse_sort(s.data(), path).is_err(), "{path}");
        }
        // A PATCH never stores them either: not in a whole `sizes` group the document
        // didn't have, nor merged into one it did.
        let existing = crate::validate_document(s.data(), &json!({"alt": "A cat"}), None).unwrap();
        let patch = json!({"url": "/x", "thumbnailURL": "/y", "sizes": {"thumbnail": {
            "url": "/z", "width": 400, "formats": {"avif": {"url": "/a", "width": 400}}}}});
        let want = json!({"alt": "A cat", "focalX": 50, "focalY": 50, "sizes": {"thumbnail": {
            "width": 400, "formats": {"avif": {"width": 400}}}}});
        let patched = crate::validate_document(s.data(), &patch, Some(&existing)).unwrap();
        assert_eq!(Value::Object(patched.clone()), want);
        assert_eq!(
            Value::Object(crate::merged(s.data(), &patch, Some(&existing))),
            want
        );
        let again = crate::validate_document(s.data(), &patch, Some(&patched)).unwrap();
        assert_eq!(Value::Object(again), want);
        // A read's own values sent back unchanged still save.
        let mut round_trip = want.clone();
        round_trip["url"] = json!("/media/file/cat.png");
        round_trip["sizes"]["thumbnail"]["url"] = json!("/media/file/cat-400x300.png");
        let saved = crate::validate_document(s.data(), &round_trip, Some(&patched)).unwrap();
        assert_eq!(Value::Object(saved), want);
        // A `url` placed first still isn't the title: it isn't stored.
        let url_first = schema(json!({"slug": "media", "upload": true, "fields": [
            {"name": "url", "type": "text", "label": "Link"}]}));
        assert!(url_first.data()[0].computed);
        assert_eq!(
            url_first.title_of(
                json!({"url": "/x", "filename": "a.png"})
                    .as_object()
                    .unwrap()
            ),
            Some("a.png")
        );

        // A built-in field keeps its type.
        for f in [
            json!({"name": "filename", "type": "number"}),
            json!({"name": "sizes", "type": "json"}),
            json!({"name": "url", "type": "text", "virtual": "author.name"}),
        ] {
            let name = f["name"].as_str().unwrap().to_owned();
            let err = schema(json!({"slug": "media", "upload": true, "fields": [f]}))
                .check()
                .unwrap_err()
                .into_unlocated();
            assert!(
                matches!(&err, SchemaError::InvalidField { field, message }
                if *field == name && message.contains("built in to upload collections")),
                "{err}"
            );
        }
        // Without `upload`, those names are a collection's own.
        assert_eq!(
            schema(json!({"slug": "posts", "fields": [
            {"name": "filename", "type": "number"}]}))
            .check(),
            Ok(())
        );
    }

    #[test]
    fn reserved_slugs_moved() {
        assert_eq!(
            schema(json!({"slug": "media", "fields": []})).check(),
            Ok(())
        );
        assert_eq!(
            schema(json!({"slug": "upload-instructions", "fields": []}))
                .check()
                .map_err(SchemaError::into_unlocated),
            Err(SchemaError::ReservedSlug("upload-instructions".into()))
        );
        assert!(!RESERVED_SLUGS.contains(&"folders"));
    }

    #[test]
    fn folders_add_a_folder_field() {
        // Any collection, upload or not, users too, gets a `folder` link to the folders.
        for on in [
            json!({"slug": "posts", "folders": true, "fields": [{"name": "title", "type": "text"}]}),
            json!({"slug": "media", "folders": true, "upload": true, "fields": []}),
            json!({"slug": "users", "folders": true, "fields": [{"name": "name", "type": "text"}]}),
        ] {
            let s = schema(on);
            assert_eq!(s.check(), Ok(()), "{}", s.slug);
            let folder = s.data().iter().find(|f| f.name == "folder").unwrap();
            let link = folder.kind.link().expect("a relationship");
            assert!(!link.has_many && link.relation_to.targets() == [FOLDERS]);
            assert!(s.relation_targets().contains(&FOLDERS));
        }
        let off = schema(json!({"slug": "posts", "fields": []}));
        assert!(off.data().iter().all(|f| f.name != "folder"));
        // A field of its own called `folder` keeps its label, not its type.
        let labelled = schema(json!({"slug": "posts", "folders": true, "fields": [
            {"name": "folder", "type": "relationship", "relationTo": "folders", "label": "Where"}]}));
        assert_eq!(labelled.check(), Ok(()));
        let f = labelled.data().iter().find(|f| f.name == "folder").unwrap();
        assert_eq!(f.label.as_deref(), Some("Where"));
        assert_eq!(labelled.data().len(), 1);
        let retyped = schema(json!({"slug": "posts", "folders": true, "fields": [
            {"name": "folder", "type": "text"}]}));
        assert!(
            matches!(retyped.check().map_err(SchemaError::into_unlocated), Err(SchemaError::InvalidField { ref field, .. }) if field == "folder"),
            "{:?}",
            retyped.check()
        );
        // Globals and shared blocks hold no documents to file, and folders nest by `folder`.
        for kind in ["global", "block"] {
            let s = schema(
                json!({"slug": "site", "kind": kind, "folders": true, "fields": [
                {"name": "title", "type": "text"}]}),
            );
            assert_eq!(
                s.check().map_err(SchemaError::into_unlocated),
                Err(SchemaError::UnknownOption {
                    field: String::new(),
                    option: "folders".into()
                })
            );
        }
        let own = schema(json!({"slug": FOLDERS, "folders": true, "fields": [
            {"name": "name", "type": "text"}]}));
        assert!(matches!(own.check(), Err(SchemaError::InvalidOption(_))));
        // The system folders' `collections` may list none yet; any other select needs one.
        let system = schema(json!({"slug": FOLDERS, "fields": [
            {"name": "name", "type": "text"},
            {"name": "collections", "type": "select", "options": [], "multiple": true}]}));
        assert_eq!(system.check_as(true), Ok(()));
        // One its owner made before folders were built in is checked like any other.
        assert!(system.check().is_err());
        let other = schema(json!({"slug": "posts", "fields": [
            {"name": "collections", "type": "select", "options": [], "multiple": true}]}));
        assert!(other.check().is_err());
    }

    fn path_of(e: SchemaError) -> String {
        match e {
            SchemaError::At { path, .. } => path,
            other => panic!("expected a path, got {other}"),
        }
    }

    fn posts_with(admin: Value) -> CollectionSchema {
        schema(json!({"slug": "posts", "admin": admin, "fields": [
            {"name": "title", "type": "text"},
            {"name": "count", "type": "number"},
            {"name": "seo", "type": "group", "fields": [{"name": "title", "type": "text"}]},
            {"name": "author", "type": "relationship", "relationTo": "users"},
            {"name": "authorName", "type": "text", "virtual": "author.email"},
            {"name": "tags", "type": "text", "hasMany": true},
            {"name": "scores", "type": "number", "hasMany": true},
            {"name": "topics", "type": "select", "options": ["a"], "multiple": true},
            {"name": "editors", "type": "relationship", "relationTo": "users", "hasMany": true},
            {"name": "editorName", "type": "text", "virtual": "editors.email"},
            {"name": "meta", "type": "group", "fields": [
                {"name": "owner", "type": "relationship", "relationTo": "users"},
                {"name": "owners", "type": "relationship", "relationTo": "users", "hasMany": true},
            ]},
            {"name": "ownerName", "type": "text", "virtual": "meta.owner.email"},
            {"name": "ownersName", "type": "text", "virtual": "meta.owners.email"},
        ]}))
    }

    #[test]
    fn collections_and_globals_take_labels() {
        let labels = json!({"singular": "Post", "plural": "Posts"});
        for kind in ["collection", "global"] {
            let s = schema(json!({"slug": "posts", "kind": kind, "labels": labels, "fields": []}));
            assert_eq!(s.check(), Ok(()));
            assert_eq!(s.to_compact_json()["labels"], labels);
        }
    }

    #[test]
    fn block_types_without_labels_are_named_from_the_slug() {
        let written = json!({"slug": "pages", "fields": [
            {"name": "layout", "type": "blocks", "blocks": [
                {"slug": "hero", "fields": [
                    {"name": "inner", "type": "blocks", "blocks": [{"slug": "quote", "fields": []}]}
                ]},
                {"slug": "cta", "labels": {"singular": "Call", "plural": "Calls"}, "fields": []},
                {"blockRef": "shared"}
            ]},
            {"name": "body", "type": "richText", "blocks": [{"slug": "aside", "fields": []}]}
        ]});
        let mut s = schema(written.clone());
        s.fill_labels();
        let v = s.to_compact_json();
        let labels = |b: &Value| b["labels"].clone();
        let layout = &v["fields"][0]["blocks"];
        assert_eq!(v["labels"], json!({"singular": "Page", "plural": "Pages"}));
        assert_eq!(
            labels(&layout[0]),
            json!({"singular": "Hero", "plural": "Heroes"})
        );
        assert_eq!(
            labels(&layout[0]["fields"][0]["blocks"][0]),
            json!({"singular": "Quote", "plural": "Quotes"})
        );
        assert_eq!(
            labels(&layout[1]),
            json!({"singular": "Call", "plural": "Calls"})
        );
        assert_eq!(layout[2], json!({"blockRef": "shared"}));
        assert_eq!(
            labels(&v["fields"][1]["blocks"][0]),
            json!({"singular": "Aside", "plural": "Asides"})
        );
        // Dropped again, only the labels written are left.
        let mut back = schema(v);
        back.drop_derived_labels();
        assert_eq!(back, schema(written));
    }

    /// Every label the slug makes, pinned: a change to the rules, or to `pluralizer`, shows
    /// up here first, and has to be meant.
    #[test]
    fn missing_labels_come_from_the_slug() {
        let golden = [
            // (slug, kind, singular, plural)
            ("notes", "collection", "Note", "Notes"),
            ("blog_posts", "collection", "Blog post", "Blog posts"),
            ("categories", "collection", "Category", "Categories"),
            ("people", "collection", "Person", "People"),
            ("news", "collection", "News", "News"),
            ("status", "collection", "Status", "Status"),
            ("site_news", "collection", "Site news", "Site news"),
            (
                "product_series",
                "collection",
                "Product series",
                "Product series",
            ),
            ("data", "collection", "Data", "Data"),
            ("metadata", "collection", "Metadata", "Metadata"),
            ("sms", "collection", "Sms", "Sms"),
            ("lens", "collection", "Lens", "Lens"),
            ("species", "collection", "Species", "Species"),
            ("ios", "collection", "Ios", "Ios"),
            ("os", "collection", "Os", "Os"),
            ("axes", "collection", "Axis", "Axes"),
            ("s", "collection", "S", "S"),
            ("a", "collection", "A", "A"),
            ("h1", "collection", "H1", "H1"),
            ("blog__posts", "collection", "Blog post", "Blog posts"),
            ("notes_", "collection", "Note", "Notes"),
            ("site_settings", "global", "Site settings", "Site settings"),
            ("hero", "block", "Hero", "Heroes"),
            ("features", "block", "Features", "Features"),
            ("stats", "block", "Stats", "Stats"),
            ("columns", "block", "Columns", "Columns"),
            ("related_posts", "block", "Related posts", "Related posts"),
            ("faq", "block", "Faq", "Faqs"),
            ("cta", "block", "Cta", "Ctas"),
            ("x", "block", "X", "Xes"),
            ("h1", "block", "H1", "H1s"),
            ("data", "block", "Data", "Data"),
            ("axis", "block", "Axis", "Axes"),
            ("caches", "collection", "Cache", "Caches"),
            ("niches", "collection", "Niche", "Niches"),
            ("headaches", "collection", "Headache", "Headaches"),
            ("excuses", "collection", "Excuse", "Excuses"),
            ("lenses", "collection", "Lens", "Lenses"),
            ("biases", "collection", "Bias", "Biases"),
            ("bias", "collection", "Bias", "Bias"),
            ("chaos", "collection", "Chaos", "Chaos"),
            ("oases", "collection", "Oasis", "Oases"),
            ("oasis", "collection", "Oasis", "Oasis"),
            ("js", "collection", "Js", "Js"),
            ("cms", "collection", "Cms", "Cms"),
            ("aws", "collection", "Aws", "Aws"),
            ("dns", "collection", "Dns", "Dns"),
            ("gps", "collection", "Gps", "Gps"),
            ("pos", "collection", "Pos", "Pos"),
            ("ops", "collection", "Ops", "Ops"),
            ("devops", "collection", "Devops", "Devops"),
            ("about_us", "collection", "About us", "About us"),
            ("logistics", "collection", "Logistics", "Logistics"),
            ("electronics", "collection", "Electronics", "Electronics"),
            ("mathematics", "collection", "Mathematics", "Mathematics"),
            ("selfies", "collection", "Selfie", "Selfies"),
            ("zeroes", "collection", "Zero", "Zeroes"),
            ("zeros", "collection", "Zero", "Zeros"),
            ("dominoes", "collection", "Domino", "Dominoes"),
            ("viruses", "collection", "Virus", "Viruses"),
            ("css", "collection", "Css", "Css"),
            ("rss", "collection", "Rss", "Rss"),
            ("posts_2", "collection", "Post 2", "Posts 2"),
            ("2", "collection", "2", "2"),
            ("cache", "block", "Cache", "Caches"),
            ("niche", "block", "Niche", "Niches"),
            ("headache", "block", "Headache", "Headaches"),
            ("excuse", "block", "Excuse", "Excuses"),
            ("lens", "block", "Lens", "Lenses"),
            ("bias", "block", "Bias", "Biases"),
            ("chaos", "block", "Chaos", "Chaos"),
            ("oasis", "block", "Oasis", "Oases"),
            ("js", "block", "Js", "Js"),
            ("cms", "block", "Cms", "Cms"),
            ("us", "block", "Us", "Us"),
            ("logistics", "block", "Logistics", "Logistics"),
            ("selfie", "block", "Selfie", "Selfies"),
            ("zero", "block", "Zero", "Zeroes"),
            ("domino", "block", "Domino", "Dominoes"),
            ("virus", "block", "Virus", "Viruses"),
            ("this", "block", "This", "This"),
            ("is", "block", "Is", "Is"),
            ("its", "block", "Its", "Its"),
            ("css", "block", "Css", "Css"),
            ("rss", "block", "Rss", "Rss"),
            ("hero_2", "block", "Hero 2", "Heroes 2"),
            ("2", "block", "2", "2"),
        ];
        for (slug, kind, singular, plural) in golden {
            let l = schema(json!({"slug": slug, "kind": kind, "fields": []})).labels_or_default();
            assert_eq!(
                (l.singular.as_str(), l.plural.as_str()),
                (singular, plural),
                "{kind} {slug}"
            );
        }
        // Labels written in the schema win, and stay all the compact JSON holds.
        let s = schema(
            json!({"slug": "library", "labels": {"singular": "File", "plural": "Library"}, "fields": []}),
        );
        assert_eq!(
            s.labels_or_default(),
            Labels {
                singular: "File".into(),
                plural: "Library".into()
            }
        );
        assert!(
            schema(json!({"slug": "notes", "fields": []}))
                .to_compact_json()
                .get("labels")
                .is_none()
        );
    }

    #[test]
    fn blank_labels_count_as_missing() {
        let blank = json!({"singular": " ", "plural": ""});
        let notes = schema(json!({"slug": "notes", "labels": blank, "fields": []}));
        assert_eq!(
            notes.labels_or_default(),
            Labels {
                singular: "Note".into(),
                plural: "Notes".into()
            }
        );
        // Stored blank, it's no change from the schema as read.
        assert_eq!(
            notes.canonical(),
            schema(json!({"slug": "notes", "fields": []}))
        );
        // One blank: the other, written, stays.
        let half = schema(json!({
            "slug": "notes", "labels": {"singular": "Memo", "plural": ""}, "fields": [],
        }));
        assert_eq!(
            half.labels_or_default(),
            Labels {
                singular: "Memo".into(),
                plural: "Notes".into()
            }
        );
        let block: BlockDef = serde_json::from_value(
            json!({"slug": "hero", "labels": {"singular": "", "plural": "\t"}, "fields": []}),
        )
        .unwrap();
        assert_eq!(
            block.labels_or_default(),
            Labels {
                singular: "Hero".into(),
                plural: "Heroes".into()
            }
        );
    }

    #[test]
    fn admin_options_round_trip_through_compact_json() {
        let admin = json!({
            "useAsTitle": "title", "defaultColumns": ["title", "count", "status", "updatedAt"],
            "listSearchableFields": ["title"], "group": "Blog", "description": "Articles",
            "hidden": true, "hideAPIURL": true,
            "pagination": {"defaultLimit": 20, "limits": [10, 20, 50]},
        });
        let s = posts_with(admin.clone());
        assert_eq!(s.check(), Ok(()));
        let out = s.to_compact_json();
        assert_eq!(out["admin"], admin);
        assert_eq!(schema(out), s);
        // Stored schemas from before keep loading.
        assert_eq!(posts_with(json!({})).check(), Ok(()));
    }

    #[test]
    fn admin_names_must_name_top_level_fields() {
        for (admin, path) in [
            (json!({"useAsTitle": "missing"}), "admin.useAsTitle"),
            (json!({"useAsTitle": "seo"}), "admin.useAsTitle"),
            (json!({"useAsTitle": "author"}), "admin.useAsTitle"),
            (
                json!({"defaultColumns": ["title", "seo.title"]}),
                "admin.defaultColumns.1",
            ),
            (
                json!({"listSearchableFields": ["count"]}),
                "admin.listSearchableFields.0",
            ),
            (
                json!({"listSearchableFields": ["authorName"]}),
                "admin.listSearchableFields.0",
            ),
            (json!({"useAsTitle": "tags"}), "admin.useAsTitle"),
            (json!({"useAsTitle": "scores"}), "admin.useAsTitle"),
            (json!({"useAsTitle": "topics"}), "admin.useAsTitle"),
            (json!({"useAsTitle": "editorName"}), "admin.useAsTitle"),
            (json!({"useAsTitle": "ownersName"}), "admin.useAsTitle"),
            (
                json!({"defaultColumns": ["title", "id", "title"]}),
                "admin.defaultColumns.2",
            ),
            (
                json!({"listSearchableFields": ["title", "title"]}),
                "admin.listSearchableFields.1",
            ),
            (json!({"group": ""}), "admin.group"),
            (json!({"group": "  "}), "admin.group"),
            (json!({"group": "Blog\n"}), "admin.group"),
            (json!({"group": "g".repeat(101)}), "admin.group"),
            (json!({"description": " \t"}), "admin.description"),
            (json!({"description": "a\u{7}b"}), "admin.description"),
            (json!({"description": "d".repeat(501)}), "admin.description"),
        ] {
            let e = posts_with(admin.clone()).check().unwrap_err();
            assert_eq!(path_of(e), path, "{admin}");
        }
        for admin in [
            json!({"useAsTitle": "title"}),
            json!({"useAsTitle": "count"}),
            json!({"useAsTitle": "authorName"}),
            json!({"useAsTitle": "ownerName"}),
            json!({"defaultColumns": ["status"]}),
            json!({"defaultColumns": ["id", "createdAt", "updatedAt", "seo", "author"]}),
            json!({"listSearchableFields": ["title"]}),
            json!({"group": "é".repeat(100), "description": "d".repeat(500)}),
        ] {
            assert_eq!(posts_with(admin.clone()).check(), Ok(()), "{admin}");
        }
    }

    #[test]
    fn pagination_limits_are_checked() {
        let with = |p: Value| posts_with(json!({"pagination": p})).check();
        for (p, path) in [
            (json!({"limits": [0]}), "admin.pagination.limits.0"),
            (json!({"limits": [10, 101]}), "admin.pagination.limits.1"),
            (json!({"defaultLimit": 0}), "admin.pagination.defaultLimit"),
            (
                json!({"defaultLimit": 25, "limits": [10, 20]}),
                "admin.pagination.defaultLimit",
            ),
            (
                json!({"defaultLimit": 10, "limits": []}),
                "admin.pagination.defaultLimit",
            ),
        ] {
            assert_eq!(path_of(with(p.clone()).unwrap_err()), path, "{p}");
        }
        assert_eq!(with(json!({"defaultLimit": 100})), Ok(()));
        assert_eq!(
            with(json!({"defaultLimit": 20, "limits": [1, 20, 100]})),
            Ok(())
        );
    }

    #[test]
    fn a_changed_admin_option_isnt_no_change() {
        let a = posts_with(json!({"description": "Articles"}));
        let b = posts_with(json!({"description": "Stories"}));
        assert_ne!(a, b);
        assert_eq!(a, posts_with(json!({"description": "Articles"})));
    }

    #[test]
    fn renames_follow_into_admin_names() {
        // The new schema, whose admin keys still name the old field.
        let mut s = schema(json!({"slug": "posts", "fields": [
            {"name": "headline", "type": "text"}, {"name": "count", "type": "number"},
        ], "admin": {
            "useAsTitle": "title", "defaultColumns": ["title", "count"],
            "listSearchableFields": ["title"],
        }}));
        let renames: crate::diff::Renames = [
            ("title".to_owned(), "headline".to_owned()),
            ("seo.title".to_owned(), "metaTitle".to_owned()),
        ]
        .into();
        s.rename_admin_names(&renames);
        let admin = s.admin.unwrap();
        assert_eq!(admin.use_as_title.as_deref(), Some("headline"));
        assert_eq!(admin.default_columns.unwrap(), ["headline", "count"]);
        assert_eq!(admin.list_searchable_fields.unwrap(), ["headline"]);
    }

    #[test]
    fn a_swap_named_as_saved_isnt_flipped_back() {
        let admin = json!({
            "useAsTitle": "b", "defaultColumns": ["b", "a"], "listSearchableFields": ["a"],
        });
        let mut s = schema(json!({"slug": "posts", "admin": admin, "fields": [
            {"name": "a", "type": "text"}, {"name": "b", "type": "text"},
        ]}));
        let renames: crate::diff::Renames = [
            ("a".to_owned(), "b".to_owned()),
            ("b".to_owned(), "a".to_owned()),
        ]
        .into();
        s.rename_admin_names(&renames);
        assert_eq!(s.to_compact_json()["admin"], admin);
    }

    #[test]
    fn admin_option_keys_may_be_null() {
        let input = json!({"slug": "posts", "fields": [], "admin": {
            "useAsTitle": null, "defaultColumns": null, "listSearchableFields": null,
            "group": null, "description": null, "hidden": null, "hideAPIURL": null,
            "pagination": null,
        }});
        let s = schema(input.clone());
        assert_eq!(s.reject_unknown_options(&input), Ok(()));
        let input = json!({"slug": "posts", "fields": [], "admin": {
            "pagination": {"defaultLimit": null, "limits": null}}});
        assert_eq!(schema(input.clone()).reject_unknown_options(&input), Ok(()));
        let input = json!({"slug": "posts", "fields": [], "admin": {
            "pagination": {"default": 10}}});
        assert!(
            schema(input.clone())
                .reject_unknown_options(&input)
                .is_err()
        );
    }

    fn place_of(e: SchemaError) -> String {
        e.path()
            .unwrap_or_else(|| panic!("no path on {e:?}"))
            .to_owned()
    }

    #[test]
    fn located_errors_display_as_before() {
        let inner = SchemaError::InvalidField {
            field: "subtitle".into(),
            message: "minLength is greater than maxLength".into(),
        };
        let e = SchemaError::Located {
            path: "fields.3".into(),
            source: Box::new(SchemaError::InvalidField {
                field: "subtitle".into(),
                message: "minLength is greater than maxLength".into(),
            }),
        };
        assert_eq!(
            e.to_string(),
            "field `subtitle`: minLength is greater than maxLength"
        );
        assert_eq!(e.path(), Some("fields.3"));
        // Not a cause of itself, so a chain of errors doesn't say it twice.
        assert!(std::error::Error::source(&e).is_none());
        assert_eq!(e.into_unlocated(), inner);
        assert_eq!(SchemaError::InvalidSlug("Bad".into()).path(), None);
    }

    #[test]
    fn a_field_inside_a_row_is_located_by_its_place_in_the_row() {
        let s = schema(json!({"slug": "posts", "fields": [
            {"name": "title", "type": "text"},
            {"type": "row", "fields": [
                {"name": "a", "type": "text"},
                {"name": "b", "type": "text", "minLength": 5, "maxLength": 2}
            ]}
        ]}));
        let e = s.check().unwrap_err();
        assert_eq!(
            e.to_string(),
            "field `b`: minLength is greater than maxLength"
        );
        assert_eq!(e.path(), Some("fields.1.fields.1.maxLength"));
        // An unnamed tab's fields sit at its place; a named tab's inside it, as a group's.
        let s = schema(json!({"slug": "posts", "fields": [
            {"type": "tabs", "tabs": [
                {"label": "One", "fields": [{"name": "a", "type": "text"}]},
                {"label": "Two", "fields": [{"name": "n", "type": "number", "min": 3, "max": 1}]}
            ]}
        ]}));
        assert_eq!(
            place_of(s.check().unwrap_err()),
            "fields.0.tabs.1.fields.0.max"
        );
        let s = schema(json!({"slug": "posts", "fields": [
            {"type": "tabs", "tabs": [
                {"label": "Meta", "name": "meta", "fields": [
                    {"type": "row", "fields": [{"name": "1x", "type": "text"}]}
                ]}
            ]}
        ]}));
        assert_eq!(
            place_of(s.check().unwrap_err()),
            "fields.0.tabs.0.fields.0.fields.0"
        );
        let s = schema(json!({"slug": "posts", "fields": [
            {"name": "g", "type": "group", "fields": [
                {"name": "list", "type": "array", "minRows": 3, "maxRows": 1, "fields": [
                    {"name": "x", "type": "text"}
                ]}
            ]}
        ]}));
        assert_eq!(
            place_of(s.check().unwrap_err()),
            "fields.0.fields.0.maxRows"
        );
        // A layout field's own rule, at the layout field.
        let s = schema(json!({"slug": "posts", "fields": [
            {"name": "t", "type": "text"},
            {"type": "row", "label": "No", "fields": []}
        ]}));
        let e = s.check().unwrap_err();
        assert_eq!(
            e.to_string(),
            "field `fields.1`: row fields don't take a label"
        );
        assert_eq!(e.path(), Some("fields.1"));
    }

    #[test]
    fn block_type_and_upload_node_fields_are_located() {
        let s = schema(json!({"slug": "pages", "fields": [
            {"name": "layout", "type": "blocks", "blocks": [
                {"slug": "hero", "fields": [{"name": "title", "type": "text"}]},
                {"slug": "cta", "fields": [{"name": "id", "type": "text"}]}
            ]}
        ]}));
        let e = s.check().unwrap_err();
        assert_eq!(e.to_string(), "field name `id` is reserved");
        assert_eq!(e.path(), Some("fields.0.blocks.1.fields.0"));
        let s = schema(json!({"slug": "pages", "fields": [
            {"name": "body", "type": "richText", "relationTo": ["media"], "upload": {
                "collections": {"media": {"fields": [
                    {"name": "caption", "type": "text", "unique": true}
                ]}}
            }}
        ]}));
        assert_eq!(
            place_of(s.check().unwrap_err()),
            "fields.0.upload.collections.media.fields.0"
        );
    }

    #[test]
    fn a_duplicate_is_located_at_its_second_place() {
        let s = schema(json!({"slug": "posts", "fields": [
            {"name": "a", "type": "text"},
            {"name": "b", "type": "text"},
            {"name": "a", "type": "text"}
        ]}));
        let e = s.check().unwrap_err();
        assert_eq!(e.path(), Some("fields.2"));
        assert_eq!(e.into_unlocated(), SchemaError::DuplicateField("a".into()));
    }

    #[test]
    fn an_unknown_option_is_located_at_the_option() {
        let input = json!({"slug": "posts", "fields": [
            {"name": "t", "type": "text"},
            {"name": "x", "type": "text", "nmae": 1}
        ]});
        let e = schema(input.clone())
            .reject_unknown_options(&input)
            .unwrap_err();
        assert_eq!(e.to_string(), "field `x`: unknown option `nmae`");
        assert_eq!(e.path(), Some("fields.1.nmae"));
        let input = json!({"slug": "posts", "fields": [], "colour": "red"});
        let e = schema(input.clone())
            .reject_unknown_options(&input)
            .unwrap_err();
        assert_eq!(e.path(), Some("colour"));
        let global =
            schema(json!({"slug": "site", "kind": "global", "folders": true, "fields": []}));
        let e = global.check().unwrap_err();
        assert_eq!(e.to_string(), "field ``: unknown option `folders`");
        assert_eq!(e.path(), Some("folders"));
    }

    #[test]
    fn slug_errors_are_located_at_slug() {
        for slug in ["Bad", "blocks"] {
            let e = schema(json!({"slug": slug, "fields": []}))
                .check()
                .unwrap_err();
            assert_eq!(e.path(), Some("slug"), "{slug}");
        }
        let e = schema(json!({"slug": "Bad", "fields": []}))
            .check()
            .unwrap_err();
        assert_eq!(e.into_unlocated(), SchemaError::InvalidSlug("Bad".into()));
    }

    #[test]
    fn check_as_and_upload_field_errors_are_located() {
        let s = schema(
            json!({"slug": "posts", "versions": {"drafts": true}, "fields": [
                {"name": "t", "type": "text"},
                {"type": "row", "fields": [{"name": "publishedAt", "type": "date"}]}
            ]}),
        );
        let e = s.check().unwrap_err();
        assert_eq!(e.to_string(), "field name `publishedAt` is reserved");
        assert_eq!(e.path(), Some("fields.1.fields.0"));
        let s = schema(json!({"slug": "site", "kind": "global", "fields": [
            {"name": "t", "type": "text"},
            {"name": "meta", "type": "group", "fields": [
                {"name": "posts", "type": "join", "collection": "posts", "on": "site"}
            ]}
        ]}));
        assert_eq!(place_of(s.check().unwrap_err()), "fields.1.fields.0");
        let s = schema(json!({"slug": "media", "upload": true, "fields": [
            {"name": "alt", "type": "text"},
            {"name": "filesize", "type": "text"}
        ]}));
        let e = s.check().unwrap_err();
        assert!(
            e.to_string().contains("is built in to upload collections"),
            "{e}"
        );
        assert_eq!(e.path(), Some("fields.1"));
    }

    #[test]
    fn link_target_errors_use_index_paths() {
        let pages = schema(json!({"slug": "pages", "fields": [
            {"name": "t", "type": "text"},
            {"name": "g", "type": "group", "fields": [
                {"name": "cover", "type": "upload", "relationTo": "docs"}
            ]}
        ]}));
        let plain = schema(json!({"slug": "docs", "fields": []}));
        let e = pages
            .check_link_targets(|s: &str| (s == "docs").then_some(&plain))
            .unwrap_err();
        assert_eq!(e.path(), Some("fields.1.fields.0.relationTo"));
        // World checks of the saved schema: joins and virtual fields, at their option.
        let posts = schema(json!({"slug": "posts", "fields": [
            {"name": "t", "type": "text"},
            {"type": "row", "fields": [
                {"name": "related", "type": "join", "collection": "nope", "on": "post"}
            ]}
        ]}));
        let none = |_: &str| None::<CollectionSchema>;
        assert_eq!(
            place_of(posts.check_join_targets(none).unwrap_err()),
            "fields.1.fields.0.collection"
        );
        let posts = schema(json!({"slug": "posts", "fields": [
            {"name": "related", "type": "join", "collection": "posts", "on": "nothing"}
        ]}));
        assert_eq!(
            place_of(posts.check_join_targets(none).unwrap_err()),
            "fields.0.on"
        );
        let posts = schema(json!({"slug": "posts", "fields": [
            {"name": "author", "type": "relationship", "relationTo": "posts"},
            {"type": "row", "fields": [
                {"name": "authorName", "type": "text", "virtual": "author.missing"}
            ]}
        ]}));
        assert_eq!(
            place_of(posts.check_virtual_targets(none).unwrap_err()),
            "fields.1.fields.0.virtual"
        );
        assert_eq!(
            posts.relation_target_path("posts").as_deref(),
            Some("fields.0.relationTo")
        );
    }

    /// A page whose `layout` (at `fields.1`) offers an inline `hero` and the shared `cta`.
    fn page_with_cta(cta_fields: Value) -> (CollectionSchema, Vec<CollectionSchema>) {
        let page = schema(json!({"slug": "pages", "fields": [
            {"name": "title", "type": "text"},
            {"name": "layout", "type": "blocks", "blocks": [
                {"slug": "hero", "fields": [{"name": "h", "type": "text"}]},
                {"blockRef": "cta"}
            ]}
        ]}));
        let world = vec![
            schema(json!({"slug": "cta", "kind": "block", "fields": cta_fields})),
            schema(json!({"slug": "docs", "fields": []})),
        ];
        (page, world)
    }

    #[test]
    fn errors_inside_a_shared_block_land_on_its_reference() {
        let (page, world) =
            page_with_cta(json!([{"name": "cover", "type": "upload", "relationTo": "docs"}]));
        let lookup = |s: &str| world.iter().find(|c| c.slug == s);
        let page = page.expand(lookup).unwrap();
        let e = page.check_link_targets(lookup).unwrap_err();
        assert_eq!(e.path(), Some("fields.1.blocks.1"));
        assert_eq!(
            e.to_string(),
            "fields.layout.cta.cover.relationTo: `docs` doesn't hold files; an upload field links only to collections with upload on"
        );
        assert_eq!(
            page.relation_target_path("docs").as_deref(),
            Some("fields.1.blocks.1")
        );
        let (page, world) =
            page_with_cta(json!([{"name": "n", "type": "number", "min": 3, "max": 1}]));
        let page = page
            .expand(|s: &str| world.iter().find(|c| c.slug == s))
            .unwrap();
        let e = page.check().unwrap_err();
        assert_eq!(e.to_string(), "field `n`: min is greater than max");
        assert_eq!(e.path(), Some("fields.1.blocks.1"));
    }

    #[test]
    fn a_bad_shared_block_reference_is_located_at_the_outermost_one() {
        let (page, _) = page_with_cta(json!([]));
        let none = |_: &str| None::<CollectionSchema>;
        let e = page.expand(none).unwrap_err();
        assert_eq!(
            e.to_string(),
            "field `layout`: blockRef `cta` doesn't match a shared block"
        );
        assert_eq!(e.path(), Some("fields.1.blocks.1"));
        // cta → other → cta.
        let (page, _) = page_with_cta(json!([]));
        let world = [
            schema(json!({"slug": "cta", "kind": "block", "fields": [
                {"name": "inner", "type": "blocks", "blocks": [{"blockRef": "other"}]}
            ]})),
            schema(json!({"slug": "other", "kind": "block", "fields": [
                {"name": "back", "type": "blocks", "blocks": [{"blockRef": "cta"}]}
            ]})),
        ];
        let e = page
            .expand(|s: &str| world.iter().find(|c| c.slug == s))
            .unwrap_err();
        assert!(
            e.to_string().contains("in a loop: cta → other → cta"),
            "{e}"
        );
        assert_eq!(e.path(), Some("fields.1.blocks.1"));
        // cta → b1 → … → b8, one too deep.
        let mut world = vec![schema(json!({"slug": "cta", "kind": "block", "fields": [
            {"name": "inner", "type": "blocks", "blocks": [{"blockRef": "b1"}]}
        ]}))];
        for i in 1..=MAX_BLOCK_NESTING {
            world.push(schema(json!({"slug": format!("b{i}"), "kind": "block", "fields": [
                {"name": "inner", "type": "blocks", "blocks": [{"blockRef": format!("b{}", i + 1)}]}
            ]})));
        }
        let e = page
            .expand(|s: &str| world.iter().find(|c| c.slug == s))
            .unwrap_err();
        assert!(e.to_string().contains("can nest at most"), "{e}");
        assert_eq!(e.path(), Some("fields.1.blocks.1"));
    }

    #[test]
    fn nested_unknown_options_are_located_at_the_option() {
        let at = |field: Value| {
            let input = json!({"slug": "posts", "fields": [field]});
            schema(input.clone())
                .reject_unknown_options(&input)
                .unwrap_err()
                .path()
                .map(str::to_owned)
        };
        assert_eq!(
            at(json!({"name": "t", "type": "text", "admin": {"condition": {"field": "t", "equals": "a", "bogus": 1}}})).as_deref(),
            Some("fields.0.admin.condition.bogus")
        );
        assert_eq!(
            at(json!({"name": "layout", "type": "blocks", "blocks": [
                {"slug": "hero", "icon": "x", "fields": []}
            ]}))
            .as_deref(),
            Some("fields.0.blocks.0.icon")
        );
        assert_eq!(
            at(json!({"type": "tabs", "tabs": [
                {"label": "A", "fields": []},
                {"label": "B", "fields": [{"name": "x", "type": "text", "nmae": 1}]}
            ]}))
            .as_deref(),
            Some("fields.0.tabs.1.fields.0.nmae")
        );
        assert_eq!(
            at(json!({"name": "body", "type": "richText", "relationTo": ["media"], "upload": {
                "collections": {"media": {"fields": [{"name": "alt", "type": "text", "nmae": 1}]}}
            }}))
            .as_deref(),
            Some("fields.0.upload.collections.media.fields.0.nmae")
        );
    }
}
