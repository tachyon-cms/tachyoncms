//! Query parameters for listing and reading documents.

use std::collections::HashMap;

use axum::http::HeaderMap;
use serde_json::{Map, Value};
use tachyon_core::query::{
    Cursor, Filter, Sort, Target, check_status, parse_filter_with, parse_query, parse_sort,
};
use tachyon_core::schema::NEAR_IN_JOIN;
use tachyon_core::select::{Select, parse_select};
use tachyon_core::{CollectionKind, Field};
use tachyon_db::collections::Collection;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::ApiError;
use crate::access::Access;
use crate::populate::Shapes;

const DEFAULT_LIMIT: i64 = 10;
const MAX_LIMIT: i64 = 100;
pub(crate) const DEFAULT_DEPTH: u8 = 1;
pub(crate) const MAX_DEPTH: u8 = 5;

pub(crate) struct ListParams {
    pub limit: i64,
    pub page: Option<i64>,
    pub after: Option<Cursor>,
    pub count: bool,
    pub depth: u8,
    pub filter: Option<Filter>,
    pub sort: Option<Sort>,
    pub select: Option<Select>,
    pub populate: Shapes,
    pub joins: Joins,
    pub format: Format,
    /// The trash only: least recently deleted first (`sort=deletedAt`).
    pub oldest_first: bool,
    /// `linkedFrom`, as sent: the link field whose `filterOptions` narrows the list.
    pub linked_from: Option<String>,
}

/// How a single read is shaped.
pub(crate) struct ReadParams {
    pub depth: u8,
    pub select: Option<Select>,
    pub populate: Shapes,
    pub joins: Joins,
    pub format: Format,
}

/// `format=`: how rich text fields come back. JSON as stored, or rendered to a string.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    Json,
    Html,
    Markdown,
    Text,
}

/// `joins=false`, or per join field: `joins[posts][limit]=5` and the like.
pub(crate) enum Joins {
    Off,
    On(HashMap<String, JoinRequest>),
}

impl Joins {
    pub fn all() -> Self {
        Joins::On(HashMap::new())
    }
}

#[derive(Default, Clone)]
pub(crate) struct JoinRequest {
    pub limit: Option<i64>,
    pub page: Option<i64>,
    pub sort: Option<Sort>,
    pub filter: Option<Filter>,
    pub count: bool,
}

fn bad(message: impl Into<String>) -> ApiError {
    ApiError::BadRequest(message.into())
}

fn params(raw: Option<&str>, allowed: &[&str]) -> Result<Map<String, Value>, ApiError> {
    let params = parse_query(raw.unwrap_or_default()).map_err(bad)?;
    if let Some(unknown) = params.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(bad(format!("unknown query parameter `{unknown}`")));
    }
    Ok(params)
}

fn single<'a>(params: &'a Map<String, Value>, name: &str) -> Result<Option<&'a str>, ApiError> {
    match params.get(name) {
        None => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(bad(format!("{name} must be a single value"))),
    }
}

/// A `true`/`false` parameter, false when absent.
fn flag(params: &Map<String, Value>, name: &str) -> Result<bool, ApiError> {
    match single(params, name)? {
        None | Some("false") => Ok(false),
        Some("true") => Ok(true),
        Some(_) => Err(bad(format!("{name} must be true or false"))),
    }
}

/// `draft=true`: read `c`'s drafts. Worked out before anything that reaches through links,
/// since it decides which copy of each linked collection they read.
fn draft(params: &Map<String, Value>, c: &Collection, access: &Access) -> Result<(), ApiError> {
    let draft = flag(params, "draft").map_err(|_| bad("`draft` must be true or false"))?;
    access.copy_for(c, draft).map(|_| ())
}

/// Whether `raw` asks to wait (`wait=true`), read as every other flag is. Malformed or
/// absent is no.
pub(crate) fn wants_wait(raw: Option<&str>) -> bool {
    parse_query(raw.unwrap_or_default())
        .ok()
        .is_some_and(|p| flag(&p, "wait").unwrap_or(false))
}

/// A file read's `?id`, the document holding it, taken only where `filenameCompoundIndex`
/// lets documents share a name, and its `?draft`: prefer a draft's file of that name. Not
/// refused for a caller who can't read drafts, who gets what they'd get without it, so it
/// can't tell them whether a draft holds the name; where there are no drafts, the 400 a
/// document read gives.
pub(crate) fn file_params(
    raw: Option<&str>,
    c: &Collection,
) -> Result<(Option<uuid::Uuid>, bool), ApiError> {
    let shared = c
        .schema
        .upload
        .as_ref()
        .is_some_and(|u| u.filename_compound_index.is_some());
    let allowed: &[&str] = if shared { &["draft", "id"] } else { &["draft"] };
    let params = params(raw, allowed)?;
    let draft = flag(&params, "draft").map_err(|_| bad("`draft` must be true or false"))?;
    let id = single(&params, "id")?
        .map(|id| uuid::Uuid::try_parse(id).map_err(|_| bad("`id` must be a document ID")))
        .transpose()?;
    if draft && !c.schema.drafts() {
        return Err(bad(format!("`draft`: `{}` has no drafts", c.schema.slug)));
    }
    Ok((id, draft))
}

/// `?wait=true` on a create, the only parameter it takes: answer once the file's sizes
/// are made, or the request's time is nearly up.
pub(crate) fn create_params(raw: Option<&str>) -> Result<bool, ApiError> {
    let params = params(raw, &["wait"])?;
    flag(&params, "wait").map_err(|_| bad("`wait` must be true or false"))
}

/// Refuses any query parameter, for a write that takes none.
pub(crate) fn no_params(raw: Option<&str>) -> Result<(), ApiError> {
    params(raw, &[]).map(|_| ())
}

/// `?moveContentsTo` for deleting a folder: `root`, another folder's ID, or `None`
/// without it. Inner `None` is the root.
pub(crate) fn move_params(raw: Option<&str>) -> Result<Option<Option<Uuid>>, ApiError> {
    let params = params(raw, &["moveContentsTo"])?;
    Ok(match single(&params, "moveContentsTo")? {
        None => None,
        Some("root") => Some(None),
        Some(id) => Some(Some(id.parse().map_err(|_| {
            ApiError::Validation(vec![tachyon_core::FieldError {
                path: "moveContentsTo".into(),
                message: "must be root or a folder's ID".into(),
            }])
        })?)),
    })
}

/// `?limit&page` for a list without filters.
pub(crate) fn page_params(raw: Option<&str>) -> Result<(i64, i64), ApiError> {
    page_of(&params(raw, &["limit", "page"])?)
}

/// `?limit&page&count` for a document's versions: `(limit, page, count)`.
pub(crate) fn version_page_params(raw: Option<&str>) -> Result<(i64, i64, bool), ApiError> {
    let params = params(raw, &["limit", "page", "count"])?;
    let (limit, page) = page_of(&params)?;
    Ok((limit, page, flag(&params, "count")?))
}

/// `limit` (clamped) and `page` out of already-checked `params`.
fn page_of(params: &Map<String, Value>) -> Result<(i64, i64), ApiError> {
    let limit = number(params, "limit")?.unwrap_or(DEFAULT_LIMIT);
    if limit < 1 {
        return Err(bad("limit must be at least 1"));
    }
    let page = number(params, "page")?.unwrap_or(1);
    if page < 1 {
        return Err(bad("page must be at least 1"));
    }
    Ok((limit.min(MAX_LIMIT), page))
}

/// The jobs list's `?state&kind&since&until&after&page&limit`. `limit` is 20 unless given,
/// at most 100, and `0` asks only for the count.
pub(crate) fn job_params(raw: Option<&str>) -> Result<tachyon_db::jobs::ListFilter, ApiError> {
    let params = params(
        raw,
        &["state", "kind", "since", "until", "after", "page", "limit"],
    )?;
    let state = single(&params, "state")?.map(str::to_owned);
    if let Some(s) = &state
        && !tachyon_db::jobs::STATES.contains(&s.as_str())
    {
        return Err(bad(
            "state must be one of queued, running, done, failed and cancelled",
        ));
    }
    let time = |name: &str| {
        single(&params, name)?
            .map(|s| {
                OffsetDateTime::parse(s, &Rfc3339)
                    .map_err(|_| bad(format!("{name} must be an RFC 3339 time")))
            })
            .transpose()
    };
    let after = single(&params, "after")?
        .map(|s| Uuid::try_parse(s).map_err(|_| bad("after must be a job ID")))
        .transpose()?;
    let limit = number(&params, "limit")?.unwrap_or(20);
    if limit < 0 {
        return Err(bad("limit must be at least 0"));
    }
    let limit = limit.min(MAX_LIMIT);
    let page = number(&params, "page")?.unwrap_or(1);
    if page < 1 || (page - 1).checked_mul(limit).is_none() {
        return Err(bad("page must be at least 1, and not too large"));
    }
    Ok(tachyon_db::jobs::ListFilter {
        state,
        kind: single(&params, "kind")?.map(str::to_owned),
        since: time("since")?,
        until: time("until")?,
        after,
        page,
        limit,
    })
}

/// `?limit&page` for a list of share links: `(limit, page, offset)`. Never clamped: a
/// `limit` past 200 is refused, as is a `page` whose offset overflows.
pub(crate) fn share_page(raw: Option<&str>) -> Result<(i64, i64, i64), ApiError> {
    let params = params(raw, &["limit", "page"])?;
    // Only a number as it prints: `parse` alone takes `+5` and `007`.
    let whole = |name: &str| {
        single(&params, name)?
            .map(|s| {
                s.parse::<i64>()
                    .ok()
                    .filter(|n| n.to_string() == s)
                    .ok_or_else(|| bad(format!("{name} must be a whole number")))
            })
            .transpose()
    };
    let limit = whole("limit")?.unwrap_or(100);
    if !(1..=200).contains(&limit) {
        return Err(bad("limit must be between 1 and 200"));
    }
    let page = whole("page")?.unwrap_or(1);
    if page < 1 {
        return Err(bad("page must be at least 1"));
    }
    let offset = (page - 1)
        .checked_mul(limit)
        .ok_or_else(|| bad("page is too large"))?;
    Ok((limit, page, offset))
}

/// `?from&to` for a diff, both required.
pub(crate) fn diff_params(raw: Option<&str>) -> Result<(String, String), ApiError> {
    let params = params(raw, &["from", "to"])?;
    let side = |name: &str| {
        single(&params, name)?.map(str::to_owned).ok_or_else(|| {
            bad(format!(
                "`{name}` is required: a version ID, `draft` or `published`"
            ))
        })
    };
    Ok((side("from")?, side("to")?))
}

/// A collection PATCH's parameters. `autosave`: save the draft without recording a
/// version, for a collection that turns autosave on. `wait`: see `create_params`.
/// `skip_unchanged`: a write that changes nothing writes nothing and records no version.
pub(crate) struct UpdateParams {
    pub autosave: bool,
    pub wait: bool,
    pub skip_unchanged: bool,
}

/// An update's `?autosave`, `?wait` and `?skipUnchanged`, each true or false.
pub(crate) fn update_params(raw: Option<&str>, c: &Collection) -> Result<UpdateParams, ApiError> {
    let params = params(raw, &["autosave", "wait", "skipUnchanged"])?;
    let wait = flag(&params, "wait").map_err(|_| bad("`wait` must be true or false"))?;
    Ok(UpdateParams {
        autosave: autosave(&params, c)?,
        wait,
        skip_unchanged: skip_unchanged(&params)?,
    })
}

/// A PATCH's `Tachyon-If-Updated-At`: the `updatedAt` the client last saw, which the copy
/// it writes must still have. A header, because a PATCH body drops `updatedAt` so a read
/// can be written back.
pub(crate) fn if_updated_at(headers: &HeaderMap) -> Result<Option<OffsetDateTime>, ApiError> {
    headers
        .get("tachyon-if-updated-at")
        .map(|v| {
            v.to_str()
                .ok()
                .and_then(|v| OffsetDateTime::parse(v, &Rfc3339).ok())
                .ok_or_else(|| bad("`Tachyon-If-Updated-At` must be an RFC 3339 date-time"))
        })
        .transpose()
}

/// What a write's `Tachyon-If-Not-Locked: true` asks: refuse while someone else's take holds
/// the lock. `token` is the hash of the request's `Tachyon-Lock-Token`, whose take may write.
#[derive(Clone)]
pub(crate) struct LockCheck {
    pub token: Option<[u8; 32]>,
}

/// A write's `Tachyon-If-Not-Locked`: none without it, a check with `true` in any case.
pub(crate) fn lock_check(headers: &HeaderMap) -> Result<Option<LockCheck>, ApiError> {
    let Some(v) = headers.get("tachyon-if-not-locked") else {
        return Ok(None);
    };
    if !v.as_bytes().eq_ignore_ascii_case(b"true") {
        return Err(bad("`Tachyon-If-Not-Locked` must be true"));
    }
    Ok(Some(LockCheck {
        token: crate::locks::lock_token(headers),
    }))
}

/// A global PATCH's `?autosave` and `?skipUnchanged`, as `update_params` reads them.
pub(crate) fn global_update_params(
    raw: Option<&str>,
    c: &Collection,
) -> Result<(bool, bool), ApiError> {
    let params = params(raw, &["autosave", "skipUnchanged"])?;
    Ok((autosave(&params, c)?, skip_unchanged(&params)?))
}

fn skip_unchanged(params: &Map<String, Value>) -> Result<bool, ApiError> {
    flag(params, "skipUnchanged").map_err(|_| bad("`skipUnchanged` must be true or false"))
}

fn autosave(params: &Map<String, Value>, c: &Collection) -> Result<bool, ApiError> {
    let autosave = flag(params, "autosave").map_err(|_| bad("`autosave` must be true or false"))?;
    let on = c
        .schema
        .versions
        .as_ref()
        .and_then(|v| v.drafts.as_ref())
        .is_some_and(|d| d.autosave.is_some());
    if autosave && !on {
        return Err(bad(format!(
            "`autosave`: `{}` doesn't autosave",
            c.schema.slug
        )));
    }
    Ok(autosave)
}

fn number(params: &Map<String, Value>, name: &str) -> Result<Option<i64>, ApiError> {
    single(params, name)?
        .map(|s| {
            s.parse::<i64>()
                .map_err(|_| bad(format!("{name} must be a whole number")))
        })
        .transpose()
}

/// `select`, with `fields` the caller can read: a hidden one is an unknown field.
fn select(
    params: &Map<String, Value>,
    fields: &[Field],
    drafts: bool,
) -> Result<Option<Select>, ApiError> {
    params
        .get("select")
        .map(|s| parse_select(fields, drafts, s, "select"))
        .transpose()
        .map_err(|e| bad(e.to_string()))
}

/// `populate[authors][name]=true`: a `select` for each collection's populated documents.
/// Parsed with only what the caller can read, so a collection or field hidden from them is
/// answered as one that doesn't exist.
fn populate(params: &Map<String, Value>, access: &Access) -> Result<Shapes, ApiError> {
    let Some(input) = params.get("populate") else {
        return Ok(Shapes::new());
    };
    let shape = || bad("populate: expected populate[collection][field]=true");
    let Value::Object(by_slug) = input else {
        return Err(shape());
    };
    let mut out = Shapes::new();
    for (slug, tree) in by_slug {
        let c = access
            .schemas()
            .get(slug)
            .filter(|c| c.schema.kind == CollectionKind::Collection)
            .filter(|c| access.linked_of(c).is_some())
            .ok_or_else(|| bad(format!("populate[{slug}]: no such collection")))?;
        if !tree.is_object() {
            return Err(bad(format!(
                "populate[{slug}]: expected populate[{slug}][field]=true"
            )));
        }
        let select = parse_select(
            &access.readable_fields(&c),
            c.schema.drafts(),
            tree,
            &format!("populate[{slug}]"),
        )
        .map_err(|e| bad(e.to_string()))?;
        out.insert(slug.clone(), select);
    }
    Ok(out)
}

fn joins(params: &Map<String, Value>, c: &Collection, access: &Access) -> Result<Joins, ApiError> {
    let schemas = access.schemas();
    let by_name = match params.get("joins") {
        None => return Ok(Joins::all()),
        Some(Value::String(s)) if s == "false" => return Ok(Joins::Off),
        Some(Value::Object(by_name)) => by_name,
        Some(_) => return Err(bad("joins: use joins=false, or joins[field][option]")),
    };
    // A join field they can't read is one that isn't there.
    let fields: Vec<_> = c
        .schema
        .join_fields()
        .into_iter()
        .filter(|j| access.reads(c, &j.path))
        .collect();
    // A join inside a group can be named `joins[meta.recent]` or `joins[meta][recent]`.
    fn named<'a>(
        prefix: &str,
        obj: &'a Map<String, Value>,
        paths: &[String],
        out: &mut Vec<(String, &'a Value)>,
    ) -> Result<(), ApiError> {
        for (key, value) in obj {
            let path = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            if paths.contains(&path) {
                out.push((path, value));
            } else if let Value::Object(inner) = value
                && paths.iter().any(|p| p.starts_with(&format!("{path}.")))
            {
                named(&path, inner, paths, out)?;
            } else {
                return Err(bad(format!("joins[{path}]: no such join field")));
            }
        }
        Ok(())
    }
    let paths: Vec<String> = fields.iter().map(|j| j.path.clone()).collect();
    let mut requested = Vec::new();
    named("", by_name, &paths, &mut requested)?;
    let mut out = HashMap::new();
    for (name, options) in requested {
        let here = format!("joins[{name}]");
        let j = fields
            .iter()
            .find(|j| j.path == name)
            .expect("named only returns join paths");
        let Value::Object(options) = options else {
            return Err(bad(format!("{here}: expected {here}[option]=value")));
        };
        // The joined collection's fields the caller can read, for its sort and filter. A join
        // whose collection has gone, or that they can't read, comes back empty, so its
        // options name no field.
        let target = schemas
            .get(&j.collection)
            .filter(|t| access.linked_of(t).is_some());
        let visible = target.as_deref().map(|t| access.readable_fields(t));
        let seen: &[Field] = visible.as_deref().unwrap_or_default();
        let mut req = JoinRequest::default();
        for (option, value) in options {
            let param = format!("{here}[{option}]");
            let text = || {
                value
                    .as_str()
                    .ok_or_else(|| bad(format!("{param}: must be a single value")))
            };
            let whole = || {
                text()?
                    .parse::<i64>()
                    .map_err(|_| bad(format!("{param}: must be a whole number")))
            };
            match option.as_str() {
                "limit" => {
                    let limit = whole()?;
                    if !(1..=MAX_LIMIT).contains(&limit) {
                        return Err(bad(format!("{param}: must be between 1 and {MAX_LIMIT}")));
                    }
                    req.limit = Some(limit);
                }
                "page" => {
                    let page = whole()?;
                    if page < 1 {
                        return Err(bad(format!("{param}: must be at least 1")));
                    }
                    req.page = Some(page);
                }
                "count" => {
                    req.count = match text()? {
                        "true" => true,
                        "false" => false,
                        _ => return Err(bad(format!("{param}: must be true or false"))),
                    }
                }
                "sort" => {
                    let text = text()?;
                    req.sort = Some(
                        parse_sort(seen, text)
                            .map_err(|e| bad(format!("{param}: {}", e.message)))?,
                    );
                }
                "where" => {
                    // `where[title][equals]` from the parser becomes `joins[posts][where][title][equals]`.
                    let lookup = |slug: &str| access.lookup(slug);
                    let filter = parse_filter_with(seen, value, &lookup).map_err(|e| {
                        let rest = e.param.strip_prefix("where").unwrap_or(&e.param);
                        let hint = e.message.replace("where[", &format!("{param}["));
                        bad(format!("{param}{rest}: {hint}"))
                    })?;
                    if filter.near().is_some() {
                        return Err(bad(format!("{param}: {NEAR_IN_JOIN}")));
                    }
                    // A target the caller can't see stays unnamed; its join comes back empty.
                    if let Some(t) = &target {
                        check_status(&filter, &t.schema)
                            .map_err(|m| bad(format!("{param}: {m}")))?;
                    }
                    req.filter = Some(access.guard(filter));
                }
                _ => {
                    return Err(bad(format!(
                        "{param}: unknown option; use limit, page, sort, where or count"
                    )));
                }
            }
        }
        out.insert(name, req);
    }
    Ok(Joins::On(out))
}

fn format(params: &Map<String, Value>) -> Result<Format, ApiError> {
    Ok(match single(params, "format")? {
        None | Some("json") => Format::Json,
        Some("html") => Format::Html,
        Some("markdown") => Format::Markdown,
        Some("text") => Format::Text,
        Some(_) => return Err(bad("format must be json, html, markdown or text")),
    })
}

fn depth(params: &Map<String, Value>) -> Result<u8, ApiError> {
    match single(params, "depth")? {
        None => Ok(DEFAULT_DEPTH),
        Some(s) => s
            .parse::<u8>()
            .ok()
            .filter(|d| *d <= MAX_DEPTH)
            .ok_or_else(|| bad("depth must be between 0 and 5")),
    }
}

/// The parameters of a list. Filters that reach through relationships are guarded by the
/// linked collections' read rules for the caller.
pub(crate) fn list_params(
    raw: Option<&str>,
    c: &Collection,
    access: &Access,
) -> Result<ListParams, ApiError> {
    list_params_of(
        raw,
        c,
        access,
        &[
            "limit",
            "page",
            "after",
            "count",
            "depth",
            "where",
            "sort",
            "select",
            "populate",
            "joins",
            "format",
            "draft",
            "linkedFrom",
        ],
        false,
    )
}

/// `list_params` for the trash, which reads at depth 0 and pages by number:
/// `limit`, `page`, `count`, `where`, `sort` (by `deletedAt` too) and `select` only.
pub(crate) fn trash_params(
    raw: Option<&str>,
    c: &Collection,
    access: &Access,
) -> Result<ListParams, ApiError> {
    list_params_of(
        raw,
        c,
        access,
        &["limit", "page", "count", "where", "sort", "select"],
        true,
    )
}

/// The parameters of one trashed document: `select` only, as the trash list's rows take it.
pub(crate) fn trash_one_params(
    raw: Option<&str>,
    c: &Collection,
    access: &Access,
) -> Result<ListParams, ApiError> {
    list_params_of(raw, c, access, &["select"], true)
}

/// `list_params`, taking only the parameters in `allowed`, and with `trash` sorting by
/// `deletedAt` too.
fn list_params_of(
    raw: Option<&str>,
    c: &Collection,
    access: &Access,
    allowed: &[&str],
    trash: bool,
) -> Result<ListParams, ApiError> {
    list_params_from(params(raw, allowed)?, c, access, trash)
}

/// How an export (S4) writes what it reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExportFormat {
    Csv,
    Json,
    Ndjson,
}

/// An export's own parameters, beside the list's.
pub(crate) struct Export {
    pub format: ExportFormat,
    /// `lists=text`: lists as plain text, not JSON, in a CSV.
    pub lists_text: bool,
    /// The most rows it writes; all of them when `None`.
    pub limit: Option<i64>,
    /// Where it starts: the rows before `(page - 1) * limit` are skipped.
    pub offset: i64,
}

/// What an export reads at a time: a list's largest page.
pub(crate) const EXPORT_PAGE: i64 = MAX_LIMIT;

/// The parameters of an export (S4), `params` as `parse_query` nests a query: the list's
/// `where`, `sort`, `select` and `draft`, read as a list reads them, and its own `format`
/// (`csv`, `json` or `ndjson`), `richText` (`json`, `markdown` or `text`), `lists` (`json`
/// or `text`), `depth` (0 unless given, at most 2), `limit` (every row unless given) and
/// `page` (which needs `limit`). The list's parameters come back set to read it a page at a
/// time, from the start, with no join fields in a CSV.
pub(crate) fn export_params(
    mut params: Map<String, Value>,
    c: &Collection,
    access: &Access,
) -> Result<(ListParams, Export), ApiError> {
    const OWN: &[&str] = &["format", "richText", "lists", "depth", "limit", "page"];
    const LIST: &[&str] = &["where", "sort", "select", "draft"];
    if let Some(unknown) = params
        .keys()
        .find(|k| !OWN.contains(&k.as_str()) && !LIST.contains(&k.as_str()))
    {
        return Err(bad(format!("unknown query parameter `{unknown}`")));
    }
    let format = match single(&params, "format")? {
        None | Some("csv") => ExportFormat::Csv,
        Some("json") => ExportFormat::Json,
        Some("ndjson") => ExportFormat::Ndjson,
        Some(_) => return Err(bad("format must be csv, json or ndjson")),
    };
    let rich = match single(&params, "richText")? {
        None | Some("json") => Format::Json,
        Some("markdown") => Format::Markdown,
        Some("text") => Format::Text,
        Some(_) => return Err(bad("richText must be json, markdown or text")),
    };
    let lists_text = match single(&params, "lists")? {
        None | Some("json") => false,
        Some("text") => true,
        Some(_) => return Err(bad("lists must be json or text")),
    };
    let depth = match single(&params, "depth")? {
        None => 0,
        Some(s) => s
            .parse::<u8>()
            .ok()
            .filter(|d| *d <= 2)
            .ok_or_else(|| bad("depth must be 0, 1 or 2"))?,
    };
    let limit = number(&params, "limit")?;
    if limit.is_some_and(|l| l < 1) {
        return Err(bad("limit must be at least 1"));
    }
    let page = number(&params, "page")?;
    let offset = match (page, limit) {
        (None, _) => 0,
        (Some(p), _) if p < 1 => return Err(bad("page must be at least 1")),
        (Some(_), None) => return Err(bad("page needs a limit")),
        (Some(p), Some(l)) => (p - 1)
            .checked_mul(l)
            .ok_or_else(|| bad("page is too large"))?,
    };
    for k in OWN {
        params.remove(*k);
    }
    let mut p = list_params_from(params, c, access, false)?;
    p.depth = depth;
    p.format = rich;
    p.limit = EXPORT_PAGE;
    if format == ExportFormat::Csv {
        p.joins = Joins::Off;
    }
    let export = Export {
        format,
        lists_text,
        limit,
        offset,
    };
    Ok((p, export))
}

/// `list_params_of` on parameters already checked against what the route takes.
fn list_params_from(
    params: Map<String, Value>,
    c: &Collection,
    access: &Access,
    trash: bool,
) -> Result<ListParams, ApiError> {
    draft(&params, c, access)?;

    let limit = number(&params, "limit")?.unwrap_or(DEFAULT_LIMIT);
    if limit < 1 {
        return Err(bad("limit must be at least 1"));
    }
    let page = number(&params, "page")?;
    if page.is_some_and(|p| p < 1) {
        return Err(bad("page must be at least 1"));
    }
    let count = flag(&params, "count")?;
    // Filters and sorts, here and in joins, are parsed with only what the caller can read:
    // a hidden field is an unknown one, whatever else is wrong with it.
    let visible = access.readable_fields(c);
    let filter = params
        .get("where")
        .map(|w| {
            parse_filter_with(&visible, w, &|slug: &str| access.lookup(slug))
                .map_err(|e| bad(e.to_string()))
        })
        .transpose()?;
    if let Some(f) = &filter {
        check_status(f, &c.schema).map_err(bad)?;
    }
    let filter = filter.map(|f| access.guard(f));
    let (sort, oldest_first) = match single(&params, "sort")? {
        Some("deletedAt") if trash => (None, true),
        Some("-deletedAt") if trash => (None, false),
        Some(s @ ("_publishAt" | "-_publishAt")) if !trash => {
            let Some(read) = access.draft_read(c) else {
                return Err(bad(
                    "sorting by `_publishAt` needs permission to read drafts",
                ));
            };
            // Every draft theirs to read: no row's pending publish needs hiding (P17).
            let draft = (read.filter.is_some() || read.owner.is_some()).then(|| Box::new(read));
            let sort = Sort {
                target: Target::PublishAt { draft },
                descending: s.starts_with('-'),
                indexed: false,
            };
            (Some(sort), false)
        }
        sort => (
            sort.map(|s| parse_sort(&visible, s).map_err(|e| bad(e.to_string())))
                .transpose()?,
            false,
        ),
    };
    let after = single(&params, "after")?
        .map(|s| Cursor::decode(s).ok_or_else(|| bad("after isn't a valid cursor")))
        .transpose()?;
    if let Some(cursor) = &after {
        if page.is_some() {
            return Err(bad("use either page or after, not both"));
        }
        if sort
            .as_ref()
            .is_some_and(|s| matches!(s.target, Target::PublishAt { .. }))
        {
            return Err(bad(
                "sorting by `_publishAt` pages by number only; use page, not after",
            ));
        }
        if !cursor.fits(sort.as_ref()) {
            return Err(bad("after doesn't match this sort; start again without it"));
        }
    }
    Ok(ListParams {
        limit: limit.min(MAX_LIMIT),
        page,
        after,
        count,
        depth: depth(&params)?,
        select: select(&params, &visible, c.schema.drafts())?,
        populate: populate(&params, access)?,
        joins: joins(&params, c, access)?,
        format: format(&params)?,
        filter,
        sort,
        oldest_first,
        linked_from: single(&params, "linkedFrom")?.map(str::to_owned),
    })
}

pub(crate) fn read_params(
    raw: Option<&str>,
    c: &Collection,
    access: &Access,
) -> Result<ReadParams, ApiError> {
    let params = params(
        raw,
        &["depth", "select", "populate", "joins", "format", "draft"],
    )?;
    draft(&params, c, access)?;
    // A share link populates one level, whatever it asks: one template serves both tokens.
    let most = if access.is_share() { 1 } else { MAX_DEPTH };
    Ok(ReadParams {
        depth: depth(&params)?.min(most),
        select: select(&params, &access.readable_fields(c), c.schema.drafts())?,
        populate: populate(&params, access)?,
        // A preview token's read fills no joins: they'd show documents beyond its one.
        joins: if access.is_preview() {
            Joins::Off
        } else {
            joins(&params, c, access)?
        },
        format: format(&params)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_page_is_in_range_or_refused() {
        assert_eq!(share_page(None).unwrap(), (100, 1, 0));
        assert_eq!(share_page(Some("limit=200&page=3")).unwrap(), (200, 3, 400));
        assert_eq!(share_page(Some("limit=1")).unwrap(), (1, 1, 0));
        for (q, msg) in [
            ("limit=0", "limit must be between 1 and 200"),
            ("limit=-1", "limit must be between 1 and 200"),
            ("limit=201", "limit must be between 1 and 200"),
            ("page=0", "page must be at least 1"),
            ("page=9223372036854775807", "page is too large"),
        ] {
            match share_page(Some(q)) {
                Err(ApiError::BadRequest(m)) => assert_eq!(m, msg, "{q}"),
                other => panic!("{q}: {other:?}"),
            }
        }
        for q in [
            "limit=1.5",
            "limit=%2B5",
            "limit=007",
            "page=02",
            "limit=",
            "limit=1&limit=2",
            "page=x",
            "depth=1",
        ] {
            assert!(
                matches!(share_page(Some(q)), Err(ApiError::BadRequest(_))),
                "{q}"
            );
        }
    }
}
