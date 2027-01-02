//! An import's options (S3), where each source column goes, and how a source row becomes
//! the JSON body the write core takes.
#![cfg_attr(not(test), expect(dead_code, reason = "the import job reads it"))]

use std::collections::BTreeMap;

use jiff::tz::{AmbiguousOffset, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tachyon_core::{Field, FieldError, FieldKind, data_fields};
use tachyon_db::collections::Collection;

use crate::import::read::{RowCells, SourceRow};

/// What an import does with each row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mode {
    /// Always creates; a clash on a unique field is the row's error.
    Create,
    /// Finds the document by `matchField` and patches it; no match is the row's error.
    Update,
    /// Either, by whether `matchField` finds a document.
    Upsert,
}

/// What an upsert does with a row that finds its document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum OnExisting {
    Update,
    /// Leaves it as it is: the row is `skipped`.
    Skip,
}

/// An import's options, as `POST …/dry-run` takes them and the transfer keeps them. A run
/// is refused unless its options are the dry run's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Options {
    pub collection: String,
    pub mode: Mode,
    #[serde(default)]
    pub match_field: Option<String>,
    /// Source column to field path; `null` ignores the column.
    #[serde(default)]
    pub map: BTreeMap<String, Option<String>>,
    /// Publishes rows whose `_status` is `published`, where the importer may publish.
    #[serde(default)]
    pub publish: bool,
    /// All or nothing: one transaction for the whole import.
    #[serde(default)]
    pub atomic: bool,
    /// A CSV's delimiter: `,` (the default), `;` or tab.
    #[serde(default)]
    pub delimiter: Option<char>,
    #[serde(default)]
    pub on_existing: Option<OnExisting>,
    /// The IANA zone an offsetless time is read in; UTC when not given.
    #[serde(default)]
    pub time_zone: Option<String>,
}

/// A row note's code for a time read in the import's time zone, which the plan counts.
pub(crate) const OFFSETLESS: &str = "offsetless";
/// A row note's code for a JSON key the mapping never saw, which is skipped.
pub(crate) const UNMAPPED: &str = "unmapped";
/// A row note's code for a time in an hour the clocks repeat, read as the first of the two.
pub(crate) const EARLIER: &str = "earlier";
/// A row note's code for a CSV row that runs over more than `MULTILINE_NOTE_LINES` lines:
/// a quote left open that took the lines after it in, likely, or a very long quoted cell.
/// Rows over fewer lines (an address, a paragraph or two) are only counted in the plan.
pub(crate) const MULTILINE: &str = "multiline";
pub(crate) const MULTILINE_NOTE_LINES: u32 = 20;

const NUL_CELL: &str = "This cell holds a NUL character, which can't be stored.";

/// The column an import matches on when it's `id`, and the column a row's status is in.
pub(crate) const ID: &str = "id";
pub(crate) const STATUS: &str = "_status";

/// Where a column goes: a field at a dotted path (`seo.title`), or one of the import's own
/// columns, `id` and `_status`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FieldPath(pub Vec<String>, Target);

#[derive(Debug, Clone, PartialEq)]
enum Target {
    Field(Box<Field>),
    Id,
    Status,
}

impl FieldPath {
    pub(crate) fn dotted(&self) -> String {
        self.0.join(".")
    }
}

/// What the plan tells about the whole file, such as columns it skips.
pub(crate) type PlanNote = String;

/// What a row's conversion tells without failing it, such as a time read in the zone.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RowNote {
    pub code: &'static str,
    pub message: String,
}

/// Each source column and where it goes (`None`: nowhere), in the source's order.
#[derive(Debug, Clone)]
pub(crate) struct Mapping {
    pub columns: Vec<(String, Option<FieldPath>)>,
    pub notes: Vec<PlanNote>,
}

/// Fields a source can't set: the server sets them. An upload's file fields included, and
/// its focal point: moving it edits the image, which needs its file made outside any
/// transaction, so an import leaves it to the admin (and a re-imported export, which has
/// the column, still goes through).
fn server_set(c: &Collection, name: &str) -> bool {
    let file = ["focalX", "focalY", tachyon_core::uploads::UPLOAD_EDITS];
    let upload = c.schema.upload.is_some()
        && (tachyon_core::uploads::SERVER_SET.contains(&name) || file.contains(&name));
    upload || matches!(name, "createdAt" | "updatedAt" | "status")
}

/// Whether a field holds data a write sends: not a join, virtual or computed field.
fn stored(f: &Field) -> bool {
    f.virtual_path.is_none() && !f.computed && !matches!(f.kind, FieldKind::Join { .. })
}

/// The field at dotted `path` among `fields`, descending into groups, and its canonical
/// path. `loose` reads names without ASCII case and takes a top-level field's label too.
fn resolve(fields: &[Field], path: &str, loose: bool) -> Option<(Field, Vec<String>)> {
    let segments: Vec<&str> = path.split('.').map(str::trim).collect();
    let same = |a: &str, b: &str| match loose {
        true => a.eq_ignore_ascii_case(b),
        false => a == b,
    };
    let mut fields: Vec<Field> = data_fields(fields).into_owned();
    let mut out = Vec::new();
    for (i, seg) in segments.iter().enumerate() {
        let by_label = |f: &&Field| {
            loose && segments.len() == 1 && f.label.as_deref().is_some_and(|l| same(l.trim(), seg))
        };
        let f = fields
            .iter()
            .find(|f| same(&f.name, seg))
            .or_else(|| fields.iter().find(by_label))?
            .clone();
        out.push(f.name.clone());
        if i + 1 == segments.len() {
            return Some((f, out));
        }
        fields = match &f.kind {
            FieldKind::Group { fields } => data_fields(fields).into_owned(),
            _ => return None,
        };
    }
    None
}

fn plan_error(column: &str, message: String) -> FieldError {
    FieldError {
        path: column.to_owned(),
        message,
    }
}

/// Where each of `columns` goes in `c`: `map` first (a column mapped to `null` is
/// ignored), then a field whose name or label is the column's, without ASCII case, or a
/// dotted group path. Server-set fields are ignored with one note, except `id`, which is
/// kept to match on (and written on create only with `allow_id`). A target that isn't a
/// field, or two columns going to one field, is a plan error.
pub(crate) fn mapping(
    c: &Collection,
    columns: &[String],
    map: &BTreeMap<String, Option<String>>,
    allow_id: bool,
) -> Result<Mapping, Vec<FieldError>> {
    let slug = &c.schema.slug;
    let data = c.schema.data();
    let (mut out, mut errors) = (Vec::new(), Vec::new());
    let (mut server, mut unmatched, mut matched) = (Vec::new(), Vec::new(), Vec::new());
    for column in columns {
        let explicit = map.get(column);
        let wanted = match explicit {
            Some(None) => {
                out.push((column.clone(), None));
                continue;
            }
            Some(Some(target)) => target.trim(),
            None => column.trim(),
        };
        if wanted.eq_ignore_ascii_case(ID) {
            out.push((column.clone(), Some(FieldPath(vec![ID.into()], Target::Id))));
            continue;
        }
        if wanted.eq_ignore_ascii_case(STATUS) {
            out.push((
                column.clone(),
                Some(FieldPath(vec![STATUS.into()], Target::Status)),
            ));
            continue;
        }
        let found = resolve(data, wanted, false).or_else(|| resolve(data, wanted, true));
        let refused = |why: &str| format!("Field \"{wanted}\" {why}, so no column can go to it.");
        match (found, explicit.is_some()) {
            (Some((f, path)), explicit) if server_set(c, &path[0]) || !stored(&f) => {
                match explicit {
                    true if stored(&f) => {
                        errors.push(plan_error(column, refused("is set by the server")))
                    }
                    true => errors.push(plan_error(column, refused("isn't stored"))),
                    false => server.push(column.clone()),
                }
                out.push((column.clone(), None));
            }
            (Some((f, path)), explicit) => {
                let dotted = path.join(".");
                if !explicit && dotted != *column {
                    matched.push(format!("{column} → {dotted}"));
                }
                out.push((
                    column.clone(),
                    Some(FieldPath(path, Target::Field(Box::new(f)))),
                ));
            }
            (None, true) => {
                errors.push(plan_error(
                    column,
                    format!("There's no field \"{wanted}\" in {slug}."),
                ));
                out.push((column.clone(), None));
            }
            (None, false) => {
                unmatched.push(column.clone());
                out.push((column.clone(), None));
            }
        }
    }
    for (i, (column, path)) in out.iter().enumerate() {
        let Some(path) = path else { continue };
        if let Some((first, _)) = out[..i]
            .iter()
            .find(|(_, p)| p.as_ref().is_some_and(|p| p.0 == path.0))
        {
            let dotted = path.dotted();
            errors.push(plan_error(
                column,
                format!("Columns \"{first}\" and \"{column}\" both go to {dotted}."),
            ));
        }
    }
    // A map naming a column the file doesn't have maps nothing: judged with the wrong
    // delimiter, say, every cell would go nowhere and each row write an empty document.
    for column in map.keys().filter(|k| !columns.contains(k)) {
        errors.push(plan_error(
            column,
            format!("Column \"{column}\" isn't in this file's header."),
        ));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let list = |v: &[String]| v.join(", ");
    let mut notes = Vec::new();
    if !matched.is_empty() {
        notes.push(format!("Matched by name or label: {}.", list(&matched)));
    }
    if !server.is_empty() {
        notes.push(format!(
            "Columns the server sets are ignored: {}.",
            list(&server)
        ));
    }
    if !unmatched.is_empty() {
        notes.push(format!(
            "Columns that match no field are skipped: {}.",
            list(&unmatched)
        ));
    }
    if !allow_id
        && out
            .iter()
            .any(|(_, p)| p.as_ref().is_some_and(|p| p.1 == Target::Id))
    {
        notes.push("Column \"id\" only finds documents; a new one gets an id of its own.".into());
    }
    Ok(Mapping {
        columns: out,
        notes,
    })
}

/// The most of a cell a message quotes.
const QUOTED: usize = 60;

fn quoted(cell: &str) -> String {
    let mut out: String = cell.chars().take(QUOTED).collect();
    if out.len() < cell.len() {
        out.push('…');
    }
    format!("\"{out}\"")
}

/// A CSV cell as it was before export escaped it [M18]: one leading `'` goes only before
/// a formula trigger, or before another `'` and a trigger.
fn unescape(cell: &str) -> &str {
    let trigger = |c: Option<char>| matches!(c, Some('=' | '+' | '-' | '@' | '\t' | '\r'));
    let Some(rest) = cell.strip_prefix('\'') else {
        return cell;
    };
    let mut chars = rest.chars();
    let first = chars.next();
    match trigger(first) || (first == Some('\'') && trigger(chars.next())) {
        true => rest,
        false => cell,
    }
}

/// Whether a field takes a JSON value from a CSV cell: lists, rows, points and JSON, and a
/// link to one of several collections, which says which as `{relationTo, value}`.
fn takes_json(kind: &FieldKind) -> bool {
    match kind {
        FieldKind::Text { has_many, .. } | FieldKind::Number { has_many, .. } => *has_many,
        FieldKind::Select { multiple, .. } => *multiple,
        FieldKind::Relationship {
            has_many,
            relation_to,
            ..
        }
        | FieldKind::Upload {
            has_many,
            relation_to,
            ..
        } => *has_many || relation_to.targets().len() > 1,
        FieldKind::Array { .. }
        | FieldKind::Blocks { .. }
        | FieldKind::Json
        | FieldKind::Point
        | FieldKind::Group { .. } => true,
        _ => false,
    }
}

fn number(cell: &str) -> Result<Value, String> {
    let t = cell.trim();
    let plain = t
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E'));
    match t.parse::<f64>() {
        Ok(n) if plain && n.is_finite() => Ok(match n.fract() == 0.0 && n.abs() < 9e15 {
            #[expect(clippy::cast_possible_truncation, reason = "a whole number under 2^53")]
            true => json!(n as i64),
            false => json!(n),
        }),
        _ => Err(format!(
            "{} isn't a number; write it with a point for decimals and no thousands separators, like 1234.50.",
            quoted(cell)
        )),
    }
}

fn boolean(cell: &str) -> Result<Value, String> {
    match cell.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "1" => Ok(Value::Bool(true)),
        "false" | "no" | "0" => Ok(Value::Bool(false)),
        _ => Err(format!(
            "{} isn't true or false; use true, false, yes, no, 1 or 0.",
            quoted(cell)
        )),
    }
}

/// A date-time as the server stores it: one with an offset as that instant in UTC; one
/// without read in `tz` (noted), refused in an hour the clocks skip and read as the first
/// of the two in an hour they repeat (noted). A date-only field's cell is kept as sent.
fn date(
    cell: &str,
    date_only: bool,
    tz: &TimeZone,
    notes: &mut Vec<RowNote>,
) -> Result<Value, String> {
    let t = cell.trim();
    if date_only {
        return Ok(Value::String(t.to_owned()));
    }
    if let Ok(ts) = t.parse::<jiff::Timestamp>() {
        return Ok(Value::String(ts.to_string()));
    }
    let civil = t
        .parse::<jiff::civil::DateTime>()
        .or_else(|_| t.parse::<jiff::civil::Date>().map(|d| d.at(0, 0, 0, 0)))
        .map_err(|_| {
            format!(
                "{} isn't a date and time; use ISO 8601, like 2026-10-12T09:30:00Z.",
                quoted(cell)
            )
        })?;
    let zone = tz.iana_name().unwrap_or("UTC");
    let ambiguous = tz.to_ambiguous_timestamp(civil);
    let ts = match ambiguous.offset() {
        AmbiguousOffset::Gap { .. } => {
            return Err(format!(
                "{} never happened in {zone}: the clocks skipped that hour.",
                quoted(cell)
            ));
        }
        AmbiguousOffset::Fold { .. } => {
            notes.push(RowNote {
                code: EARLIER,
                message: format!(
                    "{} happened twice in {zone}; the first of the two is kept.",
                    quoted(cell)
                ),
            });
            ambiguous.earlier()
        }
        AmbiguousOffset::Unambiguous { .. } => ambiguous.compatible(),
    }
    .map_err(|e| format!("{} can't be stored: {e}", quoted(cell)))?;
    notes.push(RowNote {
        code: OFFSETLESS,
        message: format!("{} has no offset; read in {zone}.", quoted(cell)),
    });
    Ok(Value::String(ts.to_string()))
}

/// Rich text from a cell: the JSON document it holds, else Markdown.
fn rich_text(cell: &str) -> Value {
    match serde_json::from_str::<Value>(cell) {
        Ok(doc @ Value::Object(_)) if doc.get("type").and_then(Value::as_str) == Some("doc") => doc,
        _ => json!({"format": "markdown", "value": cell}),
    }
}

/// A CSV cell as field `f`'s value; `None` for an empty cell, which writes nothing.
fn from_cell(
    f: &Field,
    cell: &str,
    tz: &TimeZone,
    notes: &mut Vec<RowNote>,
) -> Result<Option<Value>, String> {
    if cell.is_empty() {
        return Ok(None);
    }
    let cell = unescape(cell);
    if takes_json(&f.kind) {
        return serde_json::from_str(cell).map(Some).map_err(|_| {
            format!(
                "{} isn't JSON; this column takes a JSON value.",
                quoted(cell)
            )
        });
    }
    Ok(Some(match &f.kind {
        FieldKind::Number { .. } => number(cell)?,
        FieldKind::Boolean => boolean(cell)?,
        FieldKind::Date { date_only } => date(cell, *date_only, tz, notes)?,
        FieldKind::RichText { .. } => rich_text(cell),
        // Text of every kind, a choice, and a link's id or slug, resolved later.
        _ => Value::String(cell.to_owned()),
    }))
}

/// A JSON row's value as field `f`'s: as it is, but a date-time read as a CSV cell's is,
/// and rich text sent as a string read as Markdown. A `null` is written, so it clears the
/// field, where an empty CSV cell writes nothing: CSV can't tell empty from absent.
fn from_json(
    f: &Field,
    v: &Value,
    tz: &TimeZone,
    notes: &mut Vec<RowNote>,
) -> Result<Value, String> {
    match (&f.kind, v) {
        (FieldKind::Date { date_only }, Value::String(s)) => date(s, *date_only, tz, notes),
        (FieldKind::RichText { .. }, Value::String(s)) => {
            Ok(json!({"format": "markdown", "value": s}))
        }
        _ => Ok(v.clone()),
    }
}

fn put(body: &mut Map<String, Value>, path: &[String], v: Value) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let mut at = body;
    for p in parents {
        let slot = at
            .entry(p.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if !slot.is_object() {
            *slot = Value::Object(Map::new());
        }
        let Value::Object(next) = slot else { return };
        at = next;
    }
    at.insert(last.clone(), v);
}

/// Source row `row` as the JSON body of a write, with its notes: each mapped
/// column's value at its field path, `id` and `_status` kept for the import to take out.
/// Offsetless times are read in `tz`. Every cell that can't be read is an error whose path
/// is the source column, not the field.
pub(crate) fn row_input(
    m: &Mapping,
    row: &SourceRow,
    tz: &TimeZone,
) -> Result<(Value, Vec<RowNote>), Vec<FieldError>> {
    let (mut body, mut notes, mut errors) = (Map::new(), Vec::new(), Vec::new());
    let mut take =
        |column: &str, path: &FieldPath, value: Result<Option<Value>, String>| match value {
            Ok(Some(v)) => put(&mut body, &path.0, v),
            Ok(None) => {}
            Err(message) => errors.push(plan_error(column, message)),
        };
    match &row.cells {
        RowCells::Bad(message) => {
            return Err(vec![plan_error("", message.clone())]);
        }
        RowCells::Csv(cells) => {
            if row.last_line - row.line >= MULTILINE_NOTE_LINES {
                notes.push(RowNote {
                    code: MULTILINE,
                    message: format!(
                        "This row runs over lines {} to {}; if it shouldn't, a quote in it isn't closed.",
                        row.line, row.last_line
                    ),
                });
            }
            for (column, path) in &m.columns {
                let Some(path) = path else { continue };
                let Some((_, cell)) = cells.iter().find(|(h, _)| h == column) else {
                    continue;
                };
                // Postgres stores no NUL: this cell would fail every write carrying it.
                if cell.contains('\0') {
                    take(column, path, Err(NUL_CELL.into()));
                    continue;
                }
                let value = match &path.1 {
                    Target::Field(f) => from_cell(f, cell, tz, &mut notes),
                    Target::Id | Target::Status => {
                        Ok((!cell.is_empty()).then(|| Value::String(cell.clone())))
                    }
                };
                take(column, path, value);
            }
        }
        RowCells::Json(cells) => {
            // Columns are the keys of the first 100 objects: a key first seen later is
            // skipped, and told, never dropped unseen.
            for key in cells
                .keys()
                .filter(|k| !m.columns.iter().any(|(c, _)| c == *k))
            {
                notes.push(RowNote {
                    code: UNMAPPED,
                    message: format!(
                        "Key \"{key}\" isn't in the file's first 100 rows, so it goes nowhere."
                    ),
                });
            }
            for (column, path) in &m.columns {
                let Some(path) = path else { continue };
                let Some(v) = cells.get(column) else { continue };
                let value = match &path.1 {
                    Target::Field(f) => from_json(f, v, tz, &mut notes).map(Some),
                    Target::Id | Target::Status => Ok(Some(v.clone())),
                };
                take(column, path, value);
            }
        }
    }
    match errors.is_empty() {
        true => Ok((Value::Object(body), notes)),
        false => Err(errors),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use sqlx::types::Json;
    use time::OffsetDateTime;
    use uuid::Uuid;

    use super::*;
    use crate::import::read::{RowCells, SourceRow};

    fn collection(fields: Value) -> Collection {
        collection_with(json!({"slug": "products", "fields": fields}))
    }

    fn collection_with(schema: Value) -> Collection {
        let schema = serde_json::from_value(schema).expect("a schema");
        Collection {
            id: Uuid::now_v7(),
            schema: Json(schema),
            schema_version: 1,
            created_at: OffsetDateTime::now_utc(),
            updated_at: OffsetDateTime::now_utc(),
            builtin: false,
        }
    }

    fn products() -> Collection {
        collection(json!([
            {"name": "title", "type": "text", "label": "Product name"},
            {"name": "sku", "type": "text", "unique": true},
            {"name": "price", "type": "number", "label": "Price"},
            {"name": "inStock", "type": "checkbox"},
            {"name": "launch", "type": "date"},
            {"name": "body", "type": "richText"},
            {"name": "tags", "type": "text", "hasMany": true},
            {"name": "seo", "type": "group", "fields": [{"name": "title", "type": "text"}]},
        ]))
    }

    fn cols(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| (*s).to_owned()).collect()
    }

    fn csv_row(pairs: &[(&str, &str)]) -> SourceRow {
        SourceRow {
            seq: 1,
            line: 2,
            last_line: 2,
            size: 0,
            cells: RowCells::Csv(
                pairs
                    .iter()
                    .map(|(h, c)| ((*h).into(), (*c).into()))
                    .collect(),
            ),
        }
    }

    fn input(
        c: &Collection,
        pairs: &[(&str, &str)],
    ) -> Result<(Value, Vec<RowNote>), Vec<FieldError>> {
        input_in(c, pairs, jiff::tz::TimeZone::UTC)
    }

    fn input_in(
        c: &Collection,
        pairs: &[(&str, &str)],
        tz: jiff::tz::TimeZone,
    ) -> Result<(Value, Vec<RowNote>), Vec<FieldError>> {
        let names: Vec<&str> = pairs.iter().map(|(h, _)| *h).collect();
        let m = mapping(c, &cols(&names), &BTreeMap::new(), false).expect("a mapping");
        row_input(&m, &csv_row(pairs), &tz)
    }

    fn target(m: &Mapping, column: &str) -> Option<String> {
        m.columns
            .iter()
            .find(|(c, _)| c == column)
            .and_then(|(_, p)| p.as_ref())
            .map(|p| p.0.join("."))
    }

    #[test]
    fn columns_map_by_name_or_label_case_insensitively() {
        let c = products();
        let map = BTreeMap::from([
            ("Cost".to_owned(), Some("price".to_owned())),
            ("Junk".to_owned(), None),
        ]);
        let m = mapping(
            &c,
            &cols(&[
                "PRODUCT NAME",
                "Sku",
                "Cost",
                "Junk",
                "Seo.Title",
                "Nothing",
            ]),
            &map,
            false,
        )
        .unwrap();
        assert_eq!(target(&m, "PRODUCT NAME").as_deref(), Some("title"));
        assert_eq!(target(&m, "Sku").as_deref(), Some("sku"));
        assert_eq!(target(&m, "Cost").as_deref(), Some("price"));
        assert_eq!(target(&m, "Junk"), None);
        assert_eq!(target(&m, "Seo.Title").as_deref(), Some("seo.title"));
        assert_eq!(target(&m, "Nothing"), None);
        assert!(
            m.notes.iter().any(|n| n.contains("Nothing")),
            "{:?}",
            m.notes
        );
        let wrong = BTreeMap::from([("Cost".to_owned(), Some("cost".to_owned()))]);
        let errors = mapping(&c, &cols(&["Cost"]), &wrong, false).unwrap_err();
        assert_eq!(errors[0].path, "Cost");
        let twice = mapping(
            &c,
            &cols(&["title", "Product name"]),
            &BTreeMap::new(),
            false,
        )
        .unwrap_err();
        assert!(twice[0].message.contains("title"), "{twice:?}");
    }

    #[test]
    fn server_set_columns_are_ignored_with_one_note() {
        let c = products();
        let m = mapping(
            &c,
            &cols(&["id", "createdAt", "updatedAt", "title"]),
            &BTreeMap::new(),
            false,
        )
        .unwrap();
        assert_eq!(target(&m, "id").as_deref(), Some("id"));
        assert_eq!(target(&m, "createdAt"), None);
        assert_eq!(target(&m, "updatedAt"), None);
        let notes: Vec<&String> = m.notes.iter().filter(|n| n.contains("createdAt")).collect();
        assert_eq!(notes.len(), 1, "{:?}", m.notes);
        assert!(notes[0].contains("updatedAt"));
        let (body, _) = row_input(
            &m,
            &csv_row(&[("id", "x"), ("createdAt", "y"), ("title", "t")]),
            &jiff::tz::TimeZone::UTC,
        )
        .unwrap();
        assert_eq!(
            body,
            json!({"id": "x", "title": "t"}),
            "id stays for the match, nothing else server-set"
        );
    }

    #[test]
    fn an_image_edit_column_is_ignored_with_a_note() {
        let media = collection_with(
            json!({"slug": "media", "upload": {"focalPoint": true}, "fields": [{"name": "alt", "type": "text"}]}),
        );
        let m = mapping(
            &media,
            &cols(&["id", "alt", "focalX", "focalY", "filename"]),
            &BTreeMap::new(),
            false,
        )
        .unwrap();
        for c in ["focalX", "focalY", "filename"] {
            assert_eq!(target(&m, c), None, "{c}");
        }
        assert!(
            m.notes
                .iter()
                .any(|n| n.contains("focalX") && n.contains("filename")),
            "{:?}",
            m.notes
        );
        let map = BTreeMap::from([("x".to_owned(), Some("focalX".to_owned()))]);
        assert!(mapping(&media, &cols(&["x"]), &map, false).is_err());
    }

    #[test]
    fn a_comma_decimal_is_a_row_error_naming_the_column() {
        let c = products();
        let errors = input(&c, &[("Price", "1.234,50")]).unwrap_err();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].path, "Price");
        assert!(errors[0].message.contains("1.234,50"), "{errors:?}");
        let (body, _) = input(&c, &[("Price", "1234.50")]).unwrap();
        assert_eq!(body, json!({"price": 1234.5}));
        let (body, _) = input(&c, &[("Price", "12")]).unwrap();
        assert_eq!(body, json!({"price": 12}));
        assert!(input(&c, &[("Price", "NaN")]).is_err());
        assert!(input(&c, &[("inStock", "maybe")]).is_err());
        assert_eq!(
            input(&c, &[("inStock", "Yes")]).unwrap().0,
            json!({"inStock": true})
        );
        assert_eq!(
            input(&c, &[("inStock", "0")]).unwrap().0,
            json!({"inStock": false})
        );
    }

    #[test]
    fn an_offsetless_date_reads_in_the_time_zone() {
        let c = products();
        let berlin = jiff::tz::TimeZone::get("Europe/Berlin").unwrap();
        let errors = input_in(&c, &[("launch", "2026-03-29 02:30")], berlin.clone()).unwrap_err();
        assert_eq!(errors[0].path, "launch");
        let (body, notes) =
            input_in(&c, &[("launch", "2026-03-29 12:30")], berlin.clone()).unwrap();
        assert_eq!(body, json!({"launch": "2026-03-29T10:30:00Z"}));
        assert!(notes.iter().any(|n| n.code == OFFSETLESS));
        // In the hour that repeats, the first of the two.
        let (body, notes) =
            input_in(&c, &[("launch", "2026-10-25T02:30:00")], berlin.clone()).unwrap();
        assert_eq!(body, json!({"launch": "2026-10-25T00:30:00Z"}));
        assert!(notes.iter().any(|n| n.code == "earlier"), "{notes:?}");
        let (body, notes) =
            input_in(&c, &[("launch", "2026-03-29T02:30:00+02:00")], berlin).unwrap();
        assert_eq!(body, json!({"launch": "2026-03-29T00:30:00Z"}));
        assert!(notes.is_empty());
    }

    #[test]
    fn rich_text_takes_json_or_markdown() {
        let c = products();
        let doc = r#"{"type":"doc","content":[]}"#;
        assert_eq!(
            input(&c, &[("body", doc)]).unwrap().0,
            json!({"body": {"type": "doc", "content": []}})
        );
        assert_eq!(
            input(&c, &[("body", "# Hi")]).unwrap().0,
            json!({"body": {"format": "markdown", "value": "# Hi"}})
        );
        assert_eq!(
            input(&c, &[("body", r#"{"type":"para"}"#)]).unwrap().0,
            json!({"body": {"format": "markdown", "value": "{\"type\":\"para\"}"}})
        );
    }

    #[test]
    fn a_quote_prefix_is_stripped_only_before_a_trigger() {
        let c = products();
        for (cell, stored) in [
            ("'=x", "=x"),
            ("''=x", "'=x"),
            ("'hello", "'hello"),
            ("'-5", "-5"),
            ("=x", "=x"),
        ] {
            assert_eq!(
                input(&c, &[("title", cell)]).unwrap().0,
                json!({"title": stored}),
                "{cell}"
            );
        }
    }

    #[test]
    fn group_and_json_cells_land_at_their_paths() {
        let c = products();
        let (body, _) = input(
            &c,
            &[
                ("seo.title", "Hi"),
                ("tags", r#"["a","b"]"#),
                ("title", "t"),
            ],
        )
        .unwrap();
        assert_eq!(
            body,
            json!({"seo": {"title": "Hi"}, "tags": ["a", "b"], "title": "t"})
        );
        let errors = input(&c, &[("tags", "a,b")]).unwrap_err();
        assert_eq!(errors[0].path, "tags");
        // An empty cell writes nothing.
        assert_eq!(
            input(&c, &[("title", ""), ("price", "")]).unwrap().0,
            json!({})
        );
        // JSON rows keep their native values.
        let m = mapping(
            &c,
            &cols(&["price", "tags", "seo"]),
            &BTreeMap::new(),
            false,
        )
        .unwrap();
        let row = SourceRow {
            seq: 1,
            line: 1,
            last_line: 1,
            size: 0,
            cells: RowCells::Json(
                json!({"price": 3.5, "tags": ["x"], "seo": {"title": "s"}})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        };
        let (body, _) = row_input(&m, &row, &jiff::tz::TimeZone::UTC).unwrap();
        assert_eq!(
            body,
            json!({"price": 3.5, "tags": ["x"], "seo": {"title": "s"}})
        );
    }

    #[test]
    fn a_json_key_the_mapping_never_saw_is_told_not_dropped() {
        let c = products();
        let m = mapping(&c, &cols(&["title"]), &BTreeMap::new(), false).unwrap();
        let row = SourceRow {
            seq: 101,
            line: 101,
            last_line: 101,
            size: 0,
            cells: RowCells::Json(
                json!({"title": "t", "price": 2})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        };
        let (body, notes) = row_input(&m, &row, &jiff::tz::TimeZone::UTC).unwrap();
        assert_eq!(body, json!({"title": "t"}));
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(notes[0].code, UNMAPPED);
        assert!(notes[0].message.contains("\"price\""), "{notes:?}");
    }

    #[test]
    fn a_row_over_several_lines_has_a_note_saying_so() {
        let c = products();
        let m = mapping(&c, &cols(&["title"]), &BTreeMap::new(), false).unwrap();
        let mut row = csv_row(&[("title", "a\nb\nc")]);
        row.last_line = 4;
        let (_, notes) = row_input(&m, &row, &jiff::tz::TimeZone::UTC).unwrap();
        assert!(
            notes.is_empty(),
            "a few lines is an address, say: {notes:?}"
        );
        row.last_line = 2 + MULTILINE_NOTE_LINES;
        let (_, notes) = row_input(&m, &row, &jiff::tz::TimeZone::UTC).unwrap();
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(notes[0].code, MULTILINE);
        assert!(notes[0].message.contains("lines 2 to 22"), "{notes:?}");
        let (_, notes) =
            row_input(&m, &csv_row(&[("title", "a")]), &jiff::tz::TimeZone::UTC).unwrap();
        assert!(notes.is_empty(), "one line, no note: {notes:?}");
    }

    #[test]
    fn a_nul_refuses_a_row_only_in_a_mapped_cell() {
        let c = products();
        let skip = BTreeMap::from([("extra".to_owned(), None)]);
        let m = mapping(&c, &cols(&["title", "extra"]), &skip, false).unwrap();
        let ok = csv_row(&[("title", "t"), ("extra", "a\0b")]);
        let (body, _) = row_input(&m, &ok, &jiff::tz::TimeZone::UTC).unwrap();
        assert_eq!(
            body,
            json!({"title": "t"}),
            "the unmapped cell is never written"
        );
        let bad = csv_row(&[("title", "t\0"), ("extra", "x")]);
        let errors = row_input(&m, &bad, &jiff::tz::TimeZone::UTC).unwrap_err();
        assert_eq!(errors[0].path, "title");
        assert!(errors[0].message.contains("NUL"), "{errors:?}");
        assert!(!errors[0].message.contains('\0'), "{errors:?}");
    }

    #[test]
    fn a_mapped_column_the_file_lacks_is_a_plan_error() {
        let c = products();
        let map = BTreeMap::from([("price".to_owned(), Some("price".to_owned()))]);
        let errors = mapping(&c, &cols(&["title;price"]), &map, false).unwrap_err();
        assert_eq!(errors[0].path, "price");
        assert!(
            errors[0].message.contains("isn't in this file"),
            "{errors:?}"
        );
    }

    #[test]
    fn options_refuse_unknown_keys() {
        let ok: Options = serde_json::from_value(
            json!({"collection": "products", "mode": "upsert", "matchField": "sku"}),
        )
        .unwrap();
        assert_eq!(ok.mode, Mode::Upsert);
        assert!(
            serde_json::from_value::<Options>(
                json!({"collection": "p", "mode": "create", "bogus": 1})
            )
            .is_err()
        );
    }
}
