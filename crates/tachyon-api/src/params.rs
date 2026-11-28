//! Query parameters for listing and reading documents.

use std::collections::HashMap;

use serde_json::{Map, Value};
use tachyon_core::query::{
    Cursor, Filter, FilterError, Sort, parse_filter_with, parse_query, parse_sort,
};
use tachyon_core::schema::NEAR_IN_JOIN;
use tachyon_core::select::{Select, parse_select};
use tachyon_core::{CollectionKind, Field};
use tachyon_db::collections::Collection;
use uuid::Uuid;

use crate::ApiError;
use crate::access::Access;
use crate::populate::Shapes;

const DEFAULT_LIMIT: i64 = 10;
const MAX_LIMIT: i64 = 100;
const DEFAULT_DEPTH: u8 = 1;
const MAX_DEPTH: u8 = 5;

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

/// Why a filter or sort didn't parse.
enum Unparsed {
    /// It names a field the caller can't read.
    Hidden(FilterError),
    Bad(FilterError),
}

/// Parses a filter or sort with only the fields the caller can read (`parse(true)`). When
/// that fails but the whole schema doesn't, or fails differently, the parameter names a
/// field they can't read: refused, whatever else is wrong with it, so nothing about its
/// values (not even its type) can be learned.
fn readable<T>(parse: impl Fn(bool) -> Result<T, FilterError>) -> Result<T, Unparsed> {
    let visible = match parse(true) {
        Ok(v) => return Ok(v),
        Err(e) => e,
    };
    match parse(false) {
        Err(full) if full == visible => Err(Unparsed::Bad(full)),
        _ => Err(Unparsed::Hidden(visible)),
    }
}

fn hidden(param: &str) -> ApiError {
    ApiError::Forbidden(format!(
        "{param}: you can't filter or sort by a field you can't read"
    ))
}

impl From<Unparsed> for ApiError {
    fn from(e: Unparsed) -> Self {
        match e {
            Unparsed::Hidden(e) => hidden(&e.param),
            Unparsed::Bad(e) => bad(e.to_string()),
        }
    }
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

/// `?limit&page` for a list without filters, such as a document's versions.
pub(crate) fn page_params(raw: Option<&str>) -> Result<(i64, i64), ApiError> {
    let params = params(raw, &["limit", "page"])?;
    let limit = number(&params, "limit")?.unwrap_or(DEFAULT_LIMIT);
    if limit < 1 {
        return Err(bad("limit must be at least 1"));
    }
    let page = number(&params, "page")?.unwrap_or(1);
    if page < 1 {
        return Err(bad("page must be at least 1"));
    }
    Ok((limit.min(MAX_LIMIT), page))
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

/// `PATCH ?autosave=true`: save the draft without recording a version, for a collection
/// that turns autosave on.
/// An update's `?autosave` and `?wait` (see `create_params`).
pub(crate) fn update_params(raw: Option<&str>, c: &Collection) -> Result<(bool, bool), ApiError> {
    let params = params(raw, &["autosave", "wait"])?;
    let wait = flag(&params, "wait").map_err(|_| bad("`wait` must be true or false"))?;
    Ok((autosave(&params, c)?, wait))
}

pub(crate) fn autosave_param(raw: Option<&str>, c: &Collection) -> Result<bool, ApiError> {
    autosave(&params(raw, &["autosave"])?, c)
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
    let fields = c.schema.join_fields();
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
        // The joined collection's fields, for its sort and filter. A join whose collection
        // has gone comes back empty, so its options only need to be well formed.
        let target = schemas.get(&j.collection);
        let all: &[Field] = target.as_deref().map_or(&[], |t| t.schema.data());
        let visible = target.as_deref().map(|t| access.readable_fields(t));
        let seen: &[Field] = visible.as_deref().unwrap_or_default();
        let fields = |visible: bool| if visible { seen } else { all };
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
                        readable(|visible| parse_sort(fields(visible), text)).map_err(
                            |e| match e {
                                Unparsed::Hidden(_) => hidden(&param),
                                Unparsed::Bad(e) => bad(format!("{param}: {}", e.message)),
                            },
                        )?,
                    );
                }
                "where" => {
                    // `where[title][equals]` from the parser becomes `joins[posts][where][title][equals]`.
                    let lookup = |slug: &str| schemas.lookup(slug);
                    let visible_lookup = |slug: &str| access.lookup(slug);
                    let filter = readable(|visible| match visible {
                        true => parse_filter_with(fields(true), value, &visible_lookup),
                        false => parse_filter_with(fields(false), value, &lookup),
                    })
                    .map_err(|e| {
                        let named = |e: &FilterError| {
                            let rest = e.param.strip_prefix("where").unwrap_or(&e.param);
                            format!("{param}{rest}")
                        };
                        match e {
                            Unparsed::Hidden(e) => hidden(&named(&e)),
                            Unparsed::Bad(e) => {
                                let hint = e.message.replace("where[", &format!("{param}["));
                                bad(format!("{}: {hint}", named(&e)))
                            }
                        }
                    })?;
                    if filter.near().is_some() {
                        return Err(bad(format!("{param}: {NEAR_IN_JOIN}")));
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

/// The parameters of a read that takes only `format`, such as a single user's.
pub(crate) fn format_param(raw: Option<&str>) -> Result<Format, ApiError> {
    format(&params(raw, &["format"])?)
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
            "limit", "page", "after", "count", "depth", "where", "sort", "select", "populate",
            "joins", "format", "draft",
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

/// `list_params`, taking only the parameters in `allowed`, and with `trash` sorting by
/// `deletedAt` too.
fn list_params_of(
    raw: Option<&str>,
    c: &Collection,
    access: &Access,
    allowed: &[&str],
    trash: bool,
) -> Result<ListParams, ApiError> {
    let schemas = access.schemas();
    let params = params(raw, allowed)?;
    draft(&params, c, access)?;
    let fields = c.schema.data();

    let limit = number(&params, "limit")?.unwrap_or(DEFAULT_LIMIT);
    if limit < 1 {
        return Err(bad("limit must be at least 1"));
    }
    let page = number(&params, "page")?;
    if page.is_some_and(|p| p < 1) {
        return Err(bad("page must be at least 1"));
    }
    let count = flag(&params, "count")?;
    let visible = access.readable_fields(c);
    let filter = params
        .get("where")
        .map(|w| {
            readable(|v| match v {
                true => parse_filter_with(&visible, w, &|slug: &str| access.lookup(slug)),
                false => parse_filter_with(fields, w, &|slug: &str| schemas.lookup(slug)),
            })
        })
        .transpose()?
        .map(|f| access.guard(f));
    let (sort, oldest_first) = match single(&params, "sort")? {
        Some("deletedAt") if trash => (None, true),
        Some("-deletedAt") if trash => (None, false),
        sort => (
            sort.map(|s| readable(|v| parse_sort(if v { &visible } else { fields }, s)))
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
        let fits = match &sort {
            Some(s) => cursor.fits(&s.target),
            None => cursor.value.is_none(),
        };
        if !fits {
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
    Ok(ReadParams {
        depth: depth(&params)?,
        select: select(&params, &access.readable_fields(c), c.schema.drafts())?,
        populate: populate(&params, access)?,
        joins: joins(&params, c, access)?,
        format: format(&params)?,
    })
}
